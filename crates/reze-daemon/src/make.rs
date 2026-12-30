//! `reze make`: a short .rz script in, a finished .glb out.

mod checked;
mod sheets;
mod still;
#[path = "speed_budget.rs"]
mod speed_budget;
#[path = "speed_cost.rs"]
mod speed_cost;

use std::{collections::BTreeMap, fs, path::Path, time::Instant};

use reze_scene::{disk_cache, SceneStore};
use reze_ops::GeomOp;
use reze_script::{places, Compiled, Share};
use reze_types::MeshData;
use serde_json::{json, Value};

type Given<'a> = (&'a [(String, String)], &'a Path, (Share, bool, bool));

const HELP: &str = "\
reze make FILE.rz -o OUT.glb     build a script (the language: reze guide)
  -o, --out FILE.glb             write the model (or .usda for film, .stl or .3mf for printing)
  --emit FILE.jsonl              write the commands for 'reze run-script' (.glb outputs only;
                                 without -o they export FILE.glb beside the script)
  --set NAME=VALUE               replace the 'let' of that name; may be repeated
  --max-triangles N              pick the finest curves that keep N triangles
  --pieces                       every piece named with name() as its own node (part_bolt_0)
  --share off|auto|all           equal solids as one mesh (docs/massive.md, also for what follows)
  --share-plan                   predict geometry bytes and draw calls as JSON, then stop
  --instancing --quantize --compress --optimize --lods N    smaller or faster files
  --no-cache, --cache DIR        where finished shapes are kept
  --textures 512|1k|2k|4k|8k     cap drafts or generate 4K / 8K masters
  --texture-budget-mb N          fit generated RGBA8 maps with mipmaps into N MiB
  --share-paint                  share paint across worn parts at baked texel density
  --no-check, --tol, --gap       the check of moving parts (docs/motion.md)
  --sheet PICTURE.png            one round of work: draft textures, the check and a sheet of pictures, then a short
                                 answer: what changed in size, new and cleared findings since the last round (kept in
                                 OUT.glb.round.json). --views 35:20,215:20 and --zoom PART choose what is drawn
  --card NAME                    for --sheet, part of a GPU's name or software for CPU Vulkan (slow)
  --times                        show how long the steps take
  -h, --help                     this text
Prints the triangle counts as JSON. Remarks go to stderr as 'FILE.rz: line N: ...'.";

pub fn cmd_make(args: &[String]) -> i32 {
    match make(args) {
        Ok((done, clean)) => {
            println!("{done}");
            // a graphics card was used: the usual way out waits seconds for its driver
            if args.iter().any(|a| a == "--sheet") {
                return reze_view::shot::leave(!clean as i32);
            }
            !clean as i32
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// Prints and keeps how long each step took and the most memory used so far.
struct Clock {
    on: bool,
    step: Instant,
    seen: serde_json::Map<String, Value>,
    still: Option<still::Still>,
}
impl Clock {
    fn off() -> Clock {
        Clock { on: false, step: Instant::now(), seen: Default::default(), still: None }
    }
    fn lap(&mut self, name: &str, note: &str) {
        let ms = self.step.elapsed().as_secs_f64() * 1e3;
        self.step = Instant::now();
        if let Some(still) = &self.still {
            still.after(name);
        }
        if self.on {
            let gb = crate::bench::peak_bytes() as f64 / (1u64 << 30) as f64;
            eprintln!("{ms:8.1} ms  {gb:5.2} GB  {name}{note}");
            self.seen.insert(name.into(), json!({"ms": (ms * 10.0).round() / 10.0, "peak_gb": (gb * 1000.0).round() / 1000.0}));
        }
    }
}

fn products_clash(a: &Path, b: &Path) -> bool {
    // Existing hard links and new names under equivalent folders both matter.
    if reze_files::file_identity(a).is_some_and(|id| Some(id) == reze_files::file_identity(b)) {
        return true;
    }
    // Exporters may create missing folders. Resolve links before ".." and
    // continue through new folders even if canonicalize cannot see them yet.
    // A file cannot also be a folder needed to reach the other output.
    let route = |p: &Path| {
        let mut names = Vec::new();
        let mut full = std::path::PathBuf::new();
        // Windows drops ".." from an absolute path, and with it a new
        // folder the exporter would still create. Keep every step.
        for part in std::env::current_dir().map_or_else(|_| p.to_owned(), |here| here.join(p)).components() {
            if part == std::path::Component::ParentDir {
                full.pop();
            } else {
                full.push(part);
                if let Ok(real) = full.canonicalize() {
                    full = real;
                }
            }
            names.push(full.clone());
        }
        (full, names)
    };
    let (left, to_left) = route(a);
    let (right, to_right) = route(b);
    let same = |a: &Path, b: &Path| a == b || cfg!(windows) && a.as_os_str().eq_ignore_ascii_case(b.as_os_str());
    to_left.iter().any(|p| same(p, &right)) || to_right.iter().any(|p| same(p, &left))
}

/// Keep only the old command file beside the new one. The GLB can be much
/// larger, so leave it untouched until the last fallible rename.
fn publish_commands(path: &Path, staged: reze_files::Out, place: reze_files::Out) -> Result<(), String> {
    let fail = |e| format!("failed writing '{}': {e}", path.display());
    let backup = match fs::metadata(path) {
        Ok(m) if m.is_file() => {
            let old = reze_files::Out::new(path).map_err(fail)?;
            fs::copy(path, old.path()).map_err(fail)?;
            Some(old)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(fail(e)),
        // Devices have no previous file to restore or remove.
        Ok(_) => {
            staged.done().map_err(fail)?;
            return place.done().map_err(|e| e.to_string());
        }
    };
    staged.done().map_err(fail)?;
    if let Err(e) = place.done() {
        let restored = match backup {
            Some(old) => old.done(),
            None => fs::remove_file(path),
        };
        if let Err(why) = restored {
            return Err(format!("{e}. Could not restore '{}': {why}", path.display()));
        }
        return Err(e.to_string());
    }
    Ok(())
}

pub(super) fn make(args: &[String]) -> Result<(String, bool), String> {
    let (mut script, mut out, mut emit, mut settings) = (None, None, None, Vec::new());
    let mut textures = None;
    let (mut sheet, mut views, mut zoom, mut card) = (None, None, None, None);
    let mut apart = false;
    let mut texture_budget = None;
    let (mut times, mut cache, mut folder, mut lods) = (false, true, None, 1usize);
    let (mut share, mut optimize, mut atlas) = (Share::Auto, false, None);
    let mut share_plan = false;
    let mut explicit_share = false;
    let mut share_paint = false;
    let mut pack = reze_export::Options::default();
    let mut target = None;
    let (mut check, mut options) = (true, reze_check::Options::default());
    let start = Instant::now();
    let mut args = args.iter();
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "-o" | "--out" => out = Some(value()?),
            "--emit" => emit = Some(value()?),
            "-h" | "--help" => return Ok((HELP.into(), true)),
            "--max-triangles" => {
                let n = value()?;
                let n = n.parse::<usize>().ok().filter(|n| *n > 0);
                target = Some(n.ok_or("--max-triangles needs a whole number, such as 40000")?);
            }
            "--sheet" => sheet = Some(value()?.clone()),
            "--views" => views = Some(value()?.clone()),
            "--zoom" => zoom = Some(value()?.clone()),
            "--card" => card = Some(value()?.clone()),
            "--times" => times = true,
            "--pieces" => apart = true,
            "--texture-budget-mb" => {
                let n = value()?.parse::<u64>().ok().filter(|n| *n > 0);
                texture_budget = Some(n.and_then(|n| n.checked_mul(1 << 20))
                    .ok_or("--texture-budget-mb needs a positive whole number of MiB, such as 64")?);
            }
            "--textures" => {
                textures = Some(match value()?.as_str() {
                    "512" => 512,
                    "1k" => 1024,
                    "2k" => 2048,
                    "4k" => 4096,
                    "8k" => 8192,
                    v => return Err(format!("--textures takes 512, 1k, 2k, 4k or 8k, not '{v}'")),
                })
            }
            "--atlas" => atlas = Some(value()?.parse::<u32>().map_err(|_| "--atlas needs a sheet size such as 2048")?),
            "--no-cache" => cache = false,
            "--no-check" => check = false,
            "--tol" | "--gap" => {
                crate::check::options(a, value()?, &mut options)?;
            }
            "--cache" => folder = Some(value()?.into()),
            "--instancing" => pack.instancing = true,
            "--share-plan" => share_plan = true,
            "--share-paint" => share_paint = true,
            "--quantize" => pack.quantize = true,
            "--compress" => pack.compress = true,
            "--optimize" => optimize = true,
            "--share" => {
                explicit_share = true;
                share = match value()?.as_str() {
                    "off" => Share::Off,
                    "auto" => Share::Auto,
                    "all" => Share::All,
                    v => return Err(format!("--share takes off, auto or all, not '{v}'")),
                }
            }
            "--lods" => {
                let v = value()?;
                lods = v.parse().ok().filter(|n| (1..=8).contains(n)).ok_or(format!(
                    "--lods takes the number of detail levels, 1 to 8 (4 is usual), not '{v}'"
                ))?;
            }
            "--set" => {
                let v = value()?;
                let (name, v) = v
                    .split_once('=')
                    .ok_or(format!("--set needs name=value, not '{v}'"))?;
                settings.push((name.to_string(), v.to_string()));
            }
            _ if a.starts_with('-') => return Err(format!("unknown make option: {a}")),
            _ if script.is_none() => script = Some(a),
            _ => return Err("make takes one script".into()),
        }
    }
    let script = script.ok_or("make needs a script: reze make FILE.rz -o OUT.glb")?;
    reze_files::used(script);
    if let Some(p) = out {
        // first, so that naming the script itself is told as what it is
        reze_files::check(p).map_err(|e| e.to_string())?;
        let out_path = Path::new(p);
        if reze_export::is_usd_path(out_path) {
            if emit.is_some() {
                return Err(format!(
                    "--emit writes commands that export a .glb, so it cannot be combined with USD output '{p}'"
                ));
            }
            if !reze_export::is_usda_path(out_path) {
                return Err(format!(
                    "make writes .glb or ASCII .usda outputs, not '{p}'"
                ));
            }
        } else if reze_io::is_print(out_path) {
            if emit.is_some() || optimize || lods > 1 || pack.compress || pack.quantize || pack.instancing {
                return Err(format!(
                    "'{p}' is for a 3D printer: --emit, --optimize, --lods, --quantize, --compress and --instancing are for .glb files only"
                ));
            }
        } else if !out_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("glb")) {
            return Err(format!(
                "make writes .glb, .usda, .stl and .3mf files, not '{p}'. For .fbx: make a .glb, then reze convert IN.glb -o OUT.fbx"
            ));
        }
    }
    if sheet.is_none() && (views.is_some() || zoom.is_some()) {
        return Err("--views and --zoom say what the picture of --sheet PICTURE.png shows; add it, or use reze shot".into());
    }
    if sheet.is_none() && card.is_some() {
        return Err("--card selects a device to draw --sheet PICTURE.png. Add --sheet or use reze shot".into());
    }
    let round = sheet.map(|file| crate::round::Sheet { file, views, zoom, card });
    if let Some(r) = &round {
        if !out.is_some_and(|p| p.to_ascii_lowercase().ends_with(".glb")) {
            return Err("--sheet draws the model it wrote: add -o OUT.glb".into());
        }
        if !check {
            return Err("--sheet tells what the check found, so it cannot go with --no-check".into());
        }
        if !r.file.to_ascii_lowercase().ends_with(".png") {
            return Err(format!("--sheet writes a .png, not '{}'", r.file));
        }
        // The generated history is a product too. A linked history must
        // never turn a freshly written GLB into JSON.
        let model = out.unwrap();
        let history = crate::round::file(model);
        let products = [model, &r.file, &history];
        for (i, path) in products.iter().enumerate() {
            let path = Path::new(path);
            if let Some(other) = products[..i].iter().find(|other| products_clash(path, Path::new(other))) {
                return Err(format!("--sheet needs distinct files for '{}' and '{other}'", path.display()));
            }
            if emit.is_some_and(|log| products_clash(path, Path::new(log))) {
                return Err(format!("--emit must be a different file from '{}'", path.display()));
            }
            match path.metadata() {
                Ok(m) if m.is_dir() => return Err(format!("--sheet: '{}' is a directory", path.display())),
                Err(e) if e.kind() != std::io::ErrorKind::NotFound || path.is_symlink() => {
                    return Err(format!("--sheet: '{}': {e}", path.display()));
                }
                _ => {}
            }
        }
        // a round is a draft
        if texture_budget.is_none() {
            textures = textures.or(Some(1024));
        }
    }
    for p in [out, emit, round.as_ref().map(|r| &r.file)].into_iter().flatten() {
        reze_files::check(p).map_err(|e| e.to_string())?;
    }
    let source = fs::read_to_string(script).map_err(|e| format!("failed reading '{script}': {e}"))?;
    let mut clock = Clock { on: times, step: start, seen: Default::default(), still: Some(still::Still::start()) };
    if cache && !share_plan {
        // before the script is read, since a script that measures shapes builds them right away
        let folder = folder.or_else(disk_cache::default_folder);
        disk_cache::set(folder.and_then(|f: std::path::PathBuf| {
            // A single 4K albedo/normal/ORM set can exceed 64 MiB. Give large
            // models room: the folder has room for eight packs this large.
            let limits = disk_cache::Limits { entry: 256 << 20, pack: 1 << 30, ..Default::default() };
            disk_cache::DiskCache::open(&f, Path::new(script), limits)
        }));
        clock.lap("cache", if disk_cache::looks().is_some() { " opened" } else { " not used: another build of this script is running, or its folder can not be written" });
    }
    let dir = Path::new(script).parent().unwrap_or(Path::new("."));
    if atlas.is_some() {
        share = Share::Off;
    }
    let given = (&settings[..], dir, (share, pack.instancing, apart));
    let mut made = reze_script::compile_given(&source, given)
        .map_err(|e| format!("{script}: {e}"))?;
    if share_plan {
        return Ok((made.sharing.report().to_string(), true));
    }
    if let Some(size) = atlas {
        made.plan["atlas"]["size"] = json!(size);
    }
    if let Some(first) = made.models.first() {
        // A command log cannot replay placed models. Refuse before creating
        // or replacing it, including when --emit is the only requested file.
        if emit.is_some() {
            return Err(format!("{script}: line {}: model(..) goes into .glb files only, without --emit", first.line));
        }
        let own = [
            ("--optimize", optimize), ("--compress", pack.compress), ("--quantize", pack.quantize), ("--lods", lods > 1), ("--instancing", pack.instancing),
            ("--atlas", atlas.is_some()), ("--share-paint", share_paint), ("--max-triangles", target.or(made.max_triangles).is_some()),
        ];
        let whole = crate::scene_models::whole(&made.models);
        if let Some((option, _)) = own.iter().find(|o| o.1) {
            return Err(format!("{script}: line {}: {option} would reach only the scene's own shapes, not its {whole}; use it when you make each model by itself", first.line));
        }
        if textures.is_some() {
            eprintln!("--textures reaches only the scene's own looks, not the pictures inside its {whole}");
        }
    }
    let mut store = SceneStore::new();
    if let Some(target) = target.or(made.max_triangles) {
        made = fitted(&source, given, made, target, &mut store);
        store.state.triangle_limit = Some(target);
        clock.lap("target", " of triangles");
    }
    let cost = &made.sharing;
    if share == Share::All && !cost.worthwhile() {
        let note = format!(
            "--share all saves little here: estimated {} to {} draws, {} to {} geometry bytes. --share auto or --instancing draws faster",
            cost.joined_draws, cost.draws, cost.joined_geometry_bytes, cost.geometry_bytes
        );
        made.notes.push(note);
    }
    let mut plan = reze_atlas::Plan::from_json(&made.plan);
    if let Some(px) = textures {
        reze_tex::set_texture_size(&mut made.commands, px);
        if let Some(a) = plan.atlas.as_mut() {
            a.cap(px as u32);
        }
    }
    if let Some(limit) = texture_budget {
        if let Some(edge @ (4096 | 8192)) = textures {
            return Err(format!("choose --texture-budget-mb for automatic sizes or --textures {}k for fixed masters", edge / 1024));
        }
        speed_budget::fit(&mut made, &mut store, &mut plan, limit).map_err(|e| format!("{script}: {e}"))?;
    }
    let mut commands = if let Some(p) = emit {
        let glb = out.cloned().unwrap_or_else(|| {
            Path::new(script).with_extension("glb").to_string_lossy().replace('\\', "/")
        });
        let target = Path::new(p);
        if round.is_none() && products_clash(target, Path::new(&glb)) {
            return Err(format!("--emit '{p}' must be a different file from the model and sheet"));
        }
        if target.is_dir() {
            return Err(format!("--emit '{p}' is a directory"));
        }
        // Check the script's inputs before spending time on geometry and bakes.
        let staged = reze_files::Out::new(p).map_err(|e| format!("failed writing '{p}': {e}"))?;
        Some((p, glb, staged))
    } else {
        None
    };
    // A generated grid can be megabytes of JSON. Defer its wire text until
    // explicitly requested or needed to report a command failure.
    let lines = std::cell::OnceCell::new();
    let text = || lines.get_or_init(|| made.commands.iter().map(Value::to_string).collect::<Vec<_>>());
    let raw = if emit.is_none() { reze_script::RawMeshes::new(&made.commands, &made.known) } else { None };
    clock.lap("read", &format!(" the script, {} commands", made.commands.len()));
    let mut notes = std::mem::take(&mut made.notes);
    let done = if let Some(raw) = raw {
        clock.lap("shapes", " already supplied as meshes");
        clock.lap("bakes", ", none");
        raw.build(&mut store)
    } else {
        None
    };
    let done = match done {
        Some(done) => Ok(collect_notes(done, &made, &mut notes)),
        None => execute(&mut store, &made, text(), &mut notes, &mut clock, true),
    };
    let marks = std::cell::OnceCell::new();
    let marked = |i: usize| {
        let all: &Vec<Value> = marks.get_or_init(|| reze_script::marked(&source, given, made.detail));
        all.get(i).cloned().unwrap_or_default()
    };
    let (mut said, mut remarks): (Vec<String>, Vec<String>) = Default::default();
    for n in &notes {
        // `#7 text` is about command 7
        let text = match n.strip_prefix('#').and_then(|n| n.split_once(' ')) {
            Some((i, w)) => {
                let i = i.parse().unwrap_or(usize::MAX);
                step_note(w.trim_start_matches("CutWarning: "), made.lines.get(i).copied().unwrap_or(0), &marked(i))
            }
            None => n.clone(),
        };
        // one remark for a bevel, though it may be clamped differently on each solid
        let start = text.split(" clamped to").next().and_then(|t| t.split(" near (").next()).unwrap_or_default().to_string();
        if said.contains(&start) {
            continue;
        }
        said.push(start);
        remarks.push(text);
    }
    let remarks = reze_script::brief(remarks);
    for text in &remarks {
        eprintln!("{script}: {text}");
    }
    if let Err((i, why)) = done.clone() {
        let c = made.commands.get(i).cloned().unwrap_or_default();
        let whole = why.starts_with("nothing is left");
        let fault = (c["op"] == "create_mesh" && !whole).then(|| places::fault(&marked(i)["recipe"], &fails)).flatten();
        let (line, why) = match fault {
            Some((place, inner)) if place.line > 0 => (place.line, with_file(inner, [&place])),
            _ => (made.lines.get(i).copied().unwrap_or(0), why),
        };
        let at = if line > 0 { format!("line {line}: ") } else { String::new() };
        let (op, id) = (c["op"].as_str().unwrap_or("export_glb"), c["id"].as_str().unwrap_or_default());
        return match part_of(&made.commands, op, id) {
            Some(p) => Err(format!("{script}: {at}{op} {id} (part '{p}'): {why}")),
            None => Err(format!("{script}: {at}{op} {id}: {why}")),
        };
    }
    // A failed build must not replace a working replay. Save only the command
    // list that actually ran, after any empty shapes were taken out.
    if let Some((p, glb, staged)) = &commands {
        // Without -o only the replay will export the model. Refuse a
        // destination that would make that last command fail on this build.
        if out.is_none() {
            let target = Path::new(glb);
            reze_files::check(target).map_err(|e| format!("--emit: {e}"))?;
            if target.is_dir() || target.is_symlink() && !target.exists() {
                return Err(format!("--emit cannot export '{glb}'. Give a different model name with -o"));
            }
        }
        let ran = done.as_ref().ok().and_then(Option::as_ref).unwrap_or_else(|| text());
        let text = format!("{}\n{}\n", ran.join("\n"), json!({"op": "export_glb", "path": glb}));
        // A bake can discover more inputs. Check before publishing the GLB too.
        reze_files::check(p).and_then(|_| reze_files::write(staged.path(), text))
            .map_err(|e| format!("failed writing '{p}': {e}"))?;
    }
    let notes = made.motion.take();
    clock.lap("scene", "");
    let mut stats = serde_json::to_value(store.stats()).unwrap_or_default();
    if let Some(path) = out {
        stats["out"] = json!(path);
    }
    if let Some(path) = emit {
        stats["emit"] = json!(path);
    }
    if made.sharing.shared_groups + made.sharing.joined_groups > 0 {
        stats["sharing"] = made.sharing.report();
    }
    let finished = if plan.is_empty() && !share_paint {
        // glTF cannot specify a maximum sampler LOD. Never pack adjacent
        // materials unless the consuming renderer implements this contract.
        let compact = std::env::var("REZE_COMPACT").as_deref() == Ok("box-mip1")
            && !explicit_share && !apart && emit.is_none() && round.is_none()
            && textures.is_none() && texture_budget.is_none() && !pack.instancing
            && !pack.quantize && !pack.compress && !optimize && lods == 1
            && out.is_some_and(|p| p.to_ascii_lowercase().ends_with(".glb"))
            && !store.state.has_shape_keys();
        if compact {
            let result = reze_atlas::compact_box_mip1(&store.state.as_export_view(), &plan,
                &made.commands, disk_cache::bake_pages().as_deref());
            clock.lap("compact", " export maps");
            result.map(|(model, report)| {
                eprintln!("Experimental compact GLB requires box mips, max LOD 1 and no anisotropy in the renderer");
                stats["compact"] = report;
                model
            })
        } else { None }
    } else {
        if store.state.has_shape_keys() {
            return Err(format!("{script}: atlas, bake_from, tint_* and --share-paint can't work on a model with shape keys yet"));
        }
        let mut original = store.state.as_export_view();
        let mut model = reze_atlas::Model::new(&original);
        if !plan.is_empty() {
            // Placements restored by the finished-sheet cache must inherit
            // the same material overrides as a newly painted model.
            let promoted = model.prepare_paint(&plan);
            let normalized;
            if promoted != 0 {
                normalized = model.nodes.clone();
                original.nodes = normalized.iter().collect();
            }
            made.plan["sheet_revision"] = json!(4);
            let (mut report, reused) = if reze_atlas::visibility_trial(&plan) {
                reze_atlas::finish(&mut model, &plan).map(|report| (report, false))
            } else {
                plan.patch_cache = Some(Box::new(reze_scene::disk_cache::bake_pages));
                sheets::finish(&mut model, &original, &made.plan, &plan)
            }.map_err(|e| format!("{script}: {e}"))?;
            // Keep the atlas description identical on a whole-sheet replay.
            // Only report the work actually done by this invocation.
            for name in ["painted_patches", "projection_texels"] {
                if let Some(counts) = report.as_object_mut().and_then(|r| r.remove(name)) {
                    if !reused { stats[name] = counts; }
                }
            }
            stats["atlas_reused"] = json!(reused);
            if promoted != 0 { stats["atlas_paint_meshes"] = json!(promoted); }
            for n in ["left_out", "resampled", "resampled_paint", "over_count"].iter().filter_map(|k| report[*k].as_str()) {
                eprintln!("{n}");
            }
            clock.lap("atlas", if reused { " reused finished sheets" } else { " baking and colors" });
            stats["atlas"] = report;
        }
        if share_paint {
            stats["paint"] = reze_atlas::share_paint(&mut model, &made.commands).map_err(|e| format!("{script}: {e}"))?;
            clock.lap("paint", " shared wear maps");
        }
        Some(model)
    };
    let render = match &finished {
        Some(m) => reze_atlas::Model::stats(&m.view()),
        None => reze_atlas::Model::stats(&store.state.as_export_view()),
    };
    if let Some(model) = &finished {
        stats["materials"] = render["materials"].clone();
        stats["meshes"] = json!(model.meshes.len());
        stats["nodes"] = json!(model.nodes.len());
        stats["total_triangles"] = json!(model
            .nodes
            .iter()
            .filter_map(|n| n.mesh_id.as_ref())
            .filter_map(|id| model.meshes.iter().find(|m| &m.id == id))
            .map(|m| m.data.indices.len())
            .sum::<usize>());
    }
    if let Some(limit) = texture_budget {
        // Finishing can add atlas sheets alongside looks that keep their own maps.
        let bytes = render["texture_bytes_rgba8"].as_u64().ok_or("missing texture memory count")?;
        if bytes > limit {
            return Err(format!(
                "{script}: finished maps need {bytes} bytes, over the {limit} byte budget. Raise --texture-budget-mb or reduce the atlas"
            ));
        }
        stats["generated_texture_bytes_rgba8"] = json!(bytes);
        stats["texture_budget_mb"] = json!(limit >> 20);
    }
    stats["render"] = render;
    if !remarks.is_empty() {
        stats["warnings"] = json!(remarks);
    }
    if !made.printed.is_empty() {
        stats["print"] = json!(made.printed);
    }
    let stood = crate::scene_models::stood(&store, &made.models).map_err(|e| format!("{script}: {e}"))?;
    if !stood.is_empty() {
        let more = |key: &str, n: usize| json!(stats[key].as_u64().unwrap_or(0) + n as u64);
        let (triangles, nodes) = (stood.iter().map(|s| s.triangles).sum(), stood.iter().map(|s| s.nodes).sum());
        let meshes = stood.iter().filter(|s| s.first).map(|s| s.meshes).sum();
        (stats["total_triangles"], stats["nodes"], stats["meshes"]) = (more("total_triangles", triangles), more("nodes", nodes), more("meshes", meshes));
    }
    let mut clean = true;
    let mut told = String::new();
    let mut history = None;
    if let Some(p) = out {
        let failed = |e: String| format!("failed on '{p}': {e}");
        let mut check_input = None;
        let mut plain_on_disk = false;
        let usd = reze_export::is_usda_path(Path::new(p));
        if !made.models.is_empty() && (usd || reze_io::is_print(Path::new(p))) {
            return Err(format!("{script}: line {}: model(..) goes into .glb files only, without --emit", made.models[0].line));
        }
        if usd {
            if optimize || lods > 1 || pack.compress || pack.quantize {
                return Err("--optimize, --lods, --quantize and --compress are for .glb files only".into());
            }
            let mut view = finished.as_ref().map_or_else(|| store.state.as_export_view(), |m| m.view());
            let laid = reze_scene::laying::Layings::of(&store.state).all(&view);
            reze_scene::laying::show(&mut view, &laid);
            let r = reze_export::export_usda_file(&view, Path::new(p), &Default::default()).map_err(|e| failed(e.to_string()))?;
            stats["usda_bytes"] = json!(r.bytes_written);
            if !r.left_out.is_empty() {
                eprintln!("{p}: {}", r.left_out.join("; "));
                stats["left_out"] = json!(r.left_out);
            }
            clock.lap("write", "");
        } else {
        // the old file stays until the new one has everything in it
        let place = reze_files::Out::new(p).map_err(|e| failed(e.to_string()))?;
        let print = reze_io::is_print(Path::new(p));
        let plan = SavePlan {
            pack,
            optimize: optimize || pack.compress,
            lods,
            notes: notes.as_ref(),
            check: check && !print,
            stream_plain: made.models.is_empty(),
        };
        let saved = save(&store, finished.as_ref(), place.path(), plan, &mut clock)
            .map_err(|e| format!("{script}: {}", e.replace(&*place.path().to_string_lossy(), p)))?;
        check_input = saved.plain;
        plain_on_disk = saved.plain_on_disk;
        stats["glb_bytes"] = json!(saved.size);
        stats["total_triangles"] = json!(stats["total_triangles"].as_u64().unwrap_or(0) + saved.more as u64);
        if !made.models.is_empty() {
            let own = fs::read(place.path()).map_err(|e| failed(e.to_string()))?;
            let mut name = place.path().as_os_str().to_owned();
            name.push(".whole");
            let whole = std::path::PathBuf::from(name);
            let joined = fs::File::create(&whole).map_err(|e| e.to_string()).and_then(|f| {
                let mut f = std::io::BufWriter::with_capacity(1 << 20, f);
                let done = crate::scene_models::join(&own, &made.models, &mut f)?;
                std::io::Write::flush(&mut f).map_err(|e| e.to_string())?;
                Ok(done)
            });
            let joined = joined.and_then(|d| fs::rename(&whole, place.path()).map(|_| d).map_err(|e| e.to_string()));
            let _ = fs::remove_file(&whole);
            let (bytes, files) = joined.map_err(|e| format!("{script}: {e}"))?;
            stats["glb_bytes"] = json!(bytes);
            stats["models"] = json!({"files": files, "copies": made.models.len()});
            clock.lap("models", " put in their places");
        }
        // Inspect the completed JSON and image headers before committing the output.
        // Imported images count toward resident cost, outside the generated map budget.
        // Placed models are only in the joined file on disk.
        match &check_input {
            Some(bytes) if made.models.is_empty() => speed_cost::inspect(&mut std::io::Cursor::new(bytes), &mut stats["render"]),
            _ => speed_cost::measure(place.path(), &mut stats["render"]),
        }.map_err(&failed)?;
        stats["materials"] = stats["render"]["materials"].clone();
        if print {
            // both beside the finished file, on the same drive
            let beside = |kind: &str| {
                let mut name = place.path().as_os_str().to_owned();
                name.push(format!(".{kind}"));
                std::path::PathBuf::from(name)
            };
            let (glb, print) = (beside("glb"), beside(&p[p.len() - 3..]));
            let written = fs::rename(place.path(), &glb)
                .map_err(|e| e.to_string())
                .and_then(|_| reze_io::convert(&glb, &print, Default::default()))
                .and_then(|m| fs::rename(&print, place.path()).map(|_| m.warnings).map_err(|e| e.to_string()));
            let _ = fs::remove_file(&glb);
            let _ = fs::remove_file(&print);
            let told = written.map_err(|e| failed(e.replace(&*glb.to_string_lossy(), p)))?;
            eprintln!("{p}: {}", told.join("; "));
            stats["for_print"] = json!(told);
            if let Some(s) = stats.as_object_mut() {
                s.remove("glb_bytes");
            }
            stats["bytes"] = json!(fs::metadata(place.path()).map(|m| m.len()).unwrap_or(0));
        }
        if let Some(r) = &round {
            // Geometry and paint may have discovered more input files.
            for path in [&r.file, &crate::round::file(p)] {
                reze_files::check(path).map_err(|e| e.to_string())?;
            }
        }
        if let Some((path, _, staged)) = commands.take() {
            publish_commands(Path::new(path), staged, place).map_err(failed)?;
        } else {
            place.done().map_err(|e| failed(e.to_string()))?;
        }
        clock.lap("output", " costs and finishing");
        }
        let unseen = check && !made.models.is_empty();
        if unseen {
            let line = format!("NOT CHECKED: {}; run reze check on each model by itself. Only the scene's own shapes were checked:", crate::scene_models::whole(&made.models));
            if round.is_some() { told = line + "\n" } else { eprintln!("{line}") }
        }
        let own = made.models.is_empty() || store.state.nodes.values().any(|n| n.mesh_id.is_some());
        if check && !own {
            told += "the scene has none\n";
            if round.is_none() { eprint!("{told}") }
            stats["check"] = json!({});
        } else if check {
            enum PlainBytes {
                Owned(Vec<u8>),
                Mapped(reze_io::Mmap),
            }
            impl std::ops::Deref for PlainBytes {
                type Target = [u8];
                fn deref(&self) -> &[u8] {
                    match self {
                        PlainBytes::Owned(v) => v,
                        PlainBytes::Mapped(m) => m,
                    }
                }
            }
            // The checker always sees the unpacked model, even with a different delivery format.
            let plain = match check_input {
                Some(bytes) => PlainBytes::Owned(bytes),
                None if plain_on_disk => match reze_io::map_readonly(Path::new(p)) {
                    Ok(mapped) => PlainBytes::Mapped(mapped),
                    Err(_) => {
                        let bytes = crate::check::plain(&store, notes.as_ref())?;
                        clock.lap("check_input", " separate plain model");
                        PlainBytes::Owned(bytes)
                    }
                },
                None => {
                    let bytes = crate::check::plain(&store, notes.as_ref())?;
                    clock.lap("check_input", " separate plain model");
                    PlainBytes::Owned(bytes)
                }
            };
            if round.is_some() {
                let mut r = reze_check::check(&plain, &options).map_err(|e| format!("{script}: {e}"))?;
                reze_mcp::name_cuts(&source, (&settings, dir, (Share::Off, false, false)), made.detail, &mut r.findings);
                let (summary, pending) = crate::round::told(p, &store, &r)?;
                told += &summary;
                history = Some(pending);
                clean = r.errors() == 0;
                stats["check"] = json!({"errors": r.errors(), "warnings": r.findings.len() - r.errors(), "ms": r.ms.round()});
                r.count_not_proven(&mut stats["check"]);
                if let Some(first) = r.findings.iter().min_by_key(|f| f.warning) {
                    stats["check"]["first"] = first.json();
                }
            } else {
                clean = checked::run(&plain, &options, &mut stats).map_err(|e| format!("{script}: {e}"))?;
            }
            if !clean && round.is_none() {
                eprintln!("the file was written, but it has the errors above; fix them or use --no-check");
            }
            clock.lap("check", " for crossings");
        }
        if unseen {
            stats["check"]["models_not_checked"] = json!(made.models.len());
        }
    }
    if let Some((p, _, staged)) = commands {
        staged.done().map_err(|e| format!("failed writing '{p}': {e}"))?;
    }
    if let Some(h) = dark_glow(&made.commands) {
        eprintln!("{h}");
    }
    if let (Some(p), Some(h), None) = (out, stats["glb_bytes"].as_u64().and_then(heavy), &round) {
        eprintln!("{}", h.replace("OUT", p));
    }
    let nodes = store.state.nodes.values().filter_map(|n| {
        let mesh = n.mesh_id.as_deref()?;
        let count = store.state.meshes.get(mesh)?.data.indices.len();
        Some((n.parent.as_deref().unwrap_or(&n.id), mesh, count))
    });
    // x y z in meters, at rest
    let (size, span) = reze_mcp::measure::extent_text_with(&store, &stood.iter().map(|s| (s.lo, s.hi)).collect::<Vec<_>>());
    clock.lap("bounds", " of the scene");
    // `# expect` measures the store, where placed models are not
    let mut expect = reze_mcp::expect::report(&source, &store);
    let blind = !made.models.is_empty() && expect.take().is_some();
    clock.lap("expect", " script assertions");
    if let Some(e) = &expect {
        if round.is_some() {
            told += &format!("{}\n", e.text);
        } else {
            eprintln!("{}", e.text);
        }
        clean &= e.failed == 0;
        stats["expect"] = json!({"of": e.total, "failed": e.failed});
    }
    let brief = if blind { "NOT CHECKED (# expect lines can't see placed models yet)".into() } else { reze_mcp::expect::verdict(expect.as_ref()) };
    eprintln!("brief: {brief}");
    stats["brief"] = json!(brief);
    stats["size"] = json!(size);
    stats["span"] = json!(span);
    stats["heaviest"] = json!(heaviest(nodes.chain(stood.iter().map(|s| (s.called.as_str(), "", s.triangles)))));
    stats["lights"] = json!(made.commands.iter().filter(|c| c["op"] == "attach_light").count() + stood.iter().map(|s| s.lamps).sum::<usize>());
    let sets = stats["render"]["texture_sets"].as_u64().unwrap_or(0);
    stats["texture_sets"] = json!(sets);
    stats["texture_memory_mb"] = stats["render"]["texture_mb_rgba8"].clone();
    if sets > 0 {
        let selected = made.commands.iter().any(|c| c["size"] == 8192
            && matches!(c["op"].as_str(), Some("create_texture" | "bake_mesh_textures")));
        let detail = match textures {
            Some(8192) => "8k masters",
            Some(4096) => "4k masters",
            _ if selected => "selected 8k",
            _ => "draft textures",
        };
        stats["textures"] = json!(detail);
        if selected || matches!(textures, Some(4096 | 8192)) {
            let small = reze_tex::small_pictures(&made.commands);
            if !small.is_empty() {
                stats["stretched_pictures"] = json!(small);
            }
        }
    }
    clock.lap("report", " build summary");
    let looks = disk_cache::looks();
    kept(looks.as_deref().unwrap_or_default(), looks.is_some(), times, &mut stats);
    if let Some((reused, eligible)) = disk_cache::paint_blocks() {
        stats["paint_blocks"] = json!({"reused": reused, "eligible": eligible});
    }
    disk_cache::set(None);
    if times {
        clock.lap("tidy", " the cache");
        let work = reze_types::spent::so_far();
        let text: Vec<String> = work.iter().map(|(k, ms)| format!("{k} {ms:.0}")).collect();
        eprintln!("ms of work, side by side work added up: {}", text.join(", "));
        clock.seen.insert("work_ms".into(), work.iter().map(|(k, ms)| (k.to_string(), json!(ms.round()))).collect::<serde_json::Map<_, _>>().into());
        clock.seen.insert("total".into(), json!({"ms": start.elapsed().as_secs_f64() * 1e3}));
        stats["times"] = Value::Object(clock.seen);
    }
    let mut answer = stats.to_string();
    if let (Some(r), Some(p)) = (&round, out) {
        let views = r.draw(p).map_err(|e| format!("'{p}' is written and checked, but not drawn: {e}\n{told}"))?;
        if let Some(history) = history {
            history.done().map_err(|e| format!("cannot write '{}': {e}", crate::round::file(p)))?;
        }
        let (triangles, mb) = (&stats["total_triangles"], stats["glb_bytes"].as_f64().unwrap_or(0.0) / 1e6);
        let maps = match textures.filter(|_| sets > 0) {
            Some(px) if px < 1024 => format!(", {px} textures"),
            Some(px) => format!(", {}k textures", px / 1024),
            None => String::new(),
        };
        answer = format!("{p}: size x y z {size} m, {triangles} triangles, {mb:.1} MB{maps}, {:.1} s\n{told}picture: {} ({views} views)", start.elapsed().as_secs_f64(), r.file);
    }
    // The program ends here; handing gigabytes back piece by piece only costs time.
    std::mem::forget((store, made, lines));
    Ok((answer, clean))
}

/// An empty scene that keeps the shapes already built.
fn next_store(store: &mut SceneStore) {
    let mut next = SceneStore::new();
    next.keep_warm(Some(store));
    *store = next;
}

/// `made`, or a coarser version that keeps a target of triangles. `store` ends empty, with warm caches.
fn fitted(source: &str, given: Given, made: Compiled, target: usize, store: &mut SceneStore) -> Compiled {
    let made = reze_script::budget::fit(source, given, made, target, |c| {
        next_store(store);
        // paint never changes the number of triangles, so it is not laid on for a try
        let painted = c.commands.clone();
        crate::bare::bare(&mut c.commands);
        let lines: Vec<String> = c.commands.iter().map(Value::to_string).collect();
        let built = execute(store, c, &lines, &mut Vec::new(), &mut Clock::off(), true).is_ok();
        c.commands = painted;
        built.then_some(store.stats().total_triangles as usize)
    });
    next_store(store);
    made
}

/// Compiles a script and builds it in a new scene, at the detail its `max_triangles` asks for.
/// An error starts with the line. A scene with placed models is refused: they are not in the store, so a
/// command that knows nothing of them would leave them out.
pub fn built(source: &str, settings: &[(String, String)], dir: &Path) -> Result<(SceneStore, Compiled), String> {
    built_with(source, settings, dir, false, SceneStore::new(), false)
}

/// The same for commands that look after `Compiled::models` themselves.
pub fn built_beside(source: &str, settings: &[(String, String)], dir: &Path) -> Result<(SceneStore, Compiled), String> {
    built_with(source, settings, dir, false, SceneStore::new(), true)
}

/// The same without making the textures, for commands that only look at shapes; see [`crate::bare`].
pub fn shapes(source: &str, settings: &[(String, String)], dir: &Path) -> Result<(SceneStore, Compiled), String> {
    built_with(source, settings, dir, true, SceneStore::new(), false)
}

/// Build in an empty scene. A caller trying variants may warm the shape caches first.
pub(super) fn built_with(
    source: &str, settings: &[(String, String)], dir: &Path, bare: bool, mut store: SceneStore, beside: bool,
) -> Result<(SceneStore, Compiled), String> {
    let mut made = reze_script::compile_in(source, settings, dir)?;
    if !beside {
        crate::scene_models::stop(&made.models)?;
    }
    if let Some(target) = made.max_triangles {
        made = fitted(source, (settings, dir, (Share::Off, false, false)), made, target, &mut store);
        store.state.triangle_limit = Some(target);
    }
    if bare {
        crate::bare::bare(&mut made.commands);
    }
    let lines: Vec<String> = made.commands.iter().map(Value::to_string).collect();
    let mut notes = Vec::new();
    execute(&mut store, &made, &lines, &mut notes, &mut Clock::off(), false).map_err(|(i, why)| {
        let c = &made.commands[i];
        let op = c["op"].as_str().unwrap_or("?");
        let id = c["id"].as_str().unwrap_or_default();
        match part_of(&made.commands, op, id) {
            Some(p) => format!("line {}: {op} {id} (part '{p}'): {why}", made.lines[i]),
            None => format!("line {}: {op} {id}: {why}", made.lines[i]),
        }
    })?;
    for w in notes.iter().filter_map(|n| n.split_once("CutWarning: ")) {
        eprintln!("{}", w.1);
    }
    Ok((store, made))
}

/// Runs the commands. Gives the ones that really ran, if a shape had to be left out. An error gives the
/// number of the command.
fn execute(
    store: &mut SceneStore,
    made: &Compiled,
    lines: &[String],
    notes: &mut Vec<String>,
    clock: &mut Clock,
    disposable: bool,
) -> Result<Option<Vec<String>>, (usize, String)> {
    use rayon::prelude::*;

    // Keep the JSON round trip: numbers must agree with a replay of --emit. A
    // failed parse retains its slot and goes through the normal diagnostic path.
    let parsed: Vec<Value> = lines.par_iter().map(|s| serde_json::from_str(s).unwrap_or(Value::Null)).collect();
    let tiles = reze_tex::tiles::Shared::new();
    store.prepare_ahead_values(&parsed, &made.known);
    clock.lap("shapes", " and their UVs, plain textures");
    store.prepare_bake_values(&parsed);
    drop(tiles);
    clock.lap("bakes", ", looks laid onto shapes");
    // Only a disposable make invocation may omit edit history. A rejected
    // declaration list falls back to the original wire interpreter, including
    // diagnostics and rewriting references to shapes cut away completely.
    let built = if disposable && made.models.is_empty() && !parsed.iter().any(crate::wal_frame::is_reserved_frame) {
        store.try_build_declarations(&parsed)
    } else {
        None
    };
    drop(parsed);
    let done = match built {
        Some(done) => done,
        None => reze_scene::nothing::run_beside(store, &made.commands, lines, !made.models.is_empty(), |s, l| crate::execute_wire_line(s, &mut None, l, None))?,
    };
    Ok(collect_notes(done, made, notes))
}

fn collect_notes(done: reze_scene::nothing::Done, made: &Compiled, notes: &mut Vec<String>) -> Option<Vec<String>> {
    // a commit repeats the warnings of its commands
    for (i, w) in done.said.iter().filter(|(i, _)| made.commands[*i]["op"] != "commit") {
        let note = format!("#{i} {w}");
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
    done.instead
}

/// What came from the disk cache and what had to be made, and why.
fn kept(looks: &[disk_cache::Look], on: bool, times: bool, stats: &mut Value) {
    let mut kinds: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
    for l in looks {
        *kinds.entry(l.kind).or_default().entry(l.why.unwrap_or("found")).or_default() += 1;
    }
    let found = looks.iter().filter(|l| l.why.is_none()).count();
    stats["cache_hits"] = json!(found);
    stats["cache_misses"] = json!(looks.len() - found);
    stats["cache"] = if on { json!(kinds) } else { json!("off") };
    if !times {
        return;
    }
    let made: Vec<_> = looks.iter().filter(|l| !l.name.is_empty()).filter_map(|l| Some((l, l.why?))).collect();
    for (l, why) in &made {
        eprintln!("{:8.1} ms  made {} {}: {why}", l.ms, l.kind, l.name);
    }
    stats["made"] = made.iter().map(|(l, why)| json!({"kind": l.kind, "name": l.name, "why": why, "ms": l.ms.round()})).collect();
}

/// What is wrong with a recipe, marks and all.
fn fails(recipe: &Value) -> Option<String> {
    let mut recipe = recipe.clone();
    places::strip(&mut recipe);
    let op: GeomOp = match serde_json::from_value(recipe) {
        Ok(op) => op,
        Err(e) => return Some(e.to_string()),
    };
    reze_geom::eval_geom_op(&op, true).err().map(|e| e.message)
}

/// `text`, with the lines inside used files that it is about, unless it names one itself.
fn with_file<'a>(text: String, places: impl IntoIterator<Item = &'a places::Place>) -> String {
    let mut from: Vec<&str> = places.into_iter().filter_map(|p| p.from.as_deref()).filter(|f| !text.contains(f)).collect();
    from.sort_unstable();
    from.dedup();
    // an edit step has its own line in the text
    if from.is_empty() || (text.starts_with("line ") && text.contains(" of ")) { text } else { format!("{text} ({})", from.join(", ")) }
}

fn step_note(warning: &str, line: usize, command: &Value) -> String {
    let text = warning.trim_start_matches("BevelWarning: ").trim_start_matches("BendWarning: ");
    let rounded = warning.starts_with("BevelWarning: ");
    let width = text.split_whitespace().find_map(|w| w.parse::<f64>().ok()).filter(|_| rounded);
    let mut found = width.map(|w| places::bevels(&command["recipe"], w / 1e3)).unwrap_or_default();
    if found.is_empty() {
        // other steps are only named when a single one can be meant
        let by = |v: &Value| {
            let op = v["op"].as_str().unwrap_or_default();
            match warning.split_whitespace().next().unwrap_or_default().trim_end_matches(':') {
                "BevelWarning" => ["rim_bevel", "corner_radius", "corner_fillet"].iter().any(|k| !v[k].is_null()) || op == "bevel",
                "BendWarning" => op == "formula_warp",
                word => op == word,
            }
        };
        found = places::made_by(&command["recipe"], &by);
        found.truncate(if found.len() == 1 { 1 } else { 0 });
    }
    found.retain(|p| p.line > 0);
    let mut lines: Vec<String> = found.iter().map(|p| p.line.to_string()).collect();
    lines.dedup();
    let text = with_file(text.to_string(), &found);
    match lines.len() {
        0 if line > 0 => format!("line {line}: {text}"),
        0 => text,
        1 => format!("line {}: {text}", lines[0]),
        _ => format!("lines {}: {text}", lines.join(", ")),
    }
}

/// Something glows and nothing in the file sheds light: say how a real lamp is written.
fn dark_glow(commands: &[Value]) -> Option<String> {
    fn glows(v: &Value) -> bool {
        match v {
            Value::Object(o) => o.iter().any(|(k, v)| match k.as_str() {
                "emissive_strength" => v.as_f64() > Some(1.0),
                "emissive" => v.as_array().is_some_and(|c| c.iter().any(|x| x.as_f64() > Some(0.0))),
                _ => glows(v),
            }),
            Value::Array(a) => a.iter().any(glows),
            _ => false,
        }
    }
    let lit = commands.iter().any(|c| c["op"] == "attach_light");
    (!lit && commands.iter().any(glows)).then(|| {
        "hint: neon and glow shine themselves but light nothing around them. A real lamp: `+ bulb(\"#ffd9a0\", 800, range: 6m)` or `spot_light(..)`, see `reze guide light`".into()
    })
}

/// Where the triangles are: up to four lines, largest first, each at least a tenth of the model.
/// Copies such as bolt_1 to bolt_8 count together.
fn heaviest<'a>(nodes: impl Iterator<Item = (&'a str, &'a str, usize)>) -> Vec<String> {
    let mut seen: BTreeMap<(String, String), (usize, usize)> = BTreeMap::new();
    for (part, mesh, count) in nodes {
        let base = part.trim_end_matches(|c: char| c.is_ascii_digit());
        let base = if base.len() < part.len() { base.trim_end_matches('_') } else { part };
        // meshes are called part_material_details
        let look = mesh.strip_prefix(base).unwrap_or("").trim_start_matches(|c: char| c == '_' || c.is_ascii_digit()).split('_').next().unwrap_or("");
        let e = seen.entry((base.to_string(), look.to_string())).or_default();
        *e = (e.0 + count, e.1 + 1);
    }
    let total: usize = seen.values().map(|e| e.0).sum();
    let mut all: Vec<_> = seen.into_iter().filter(|(_, e)| e.0 * 10 >= total.max(1)).collect();
    all.sort_by_key(|(_, e)| std::cmp::Reverse(e.0));
    all.truncate(4);
    all.into_iter()
        .map(|((part, look), (count, copies))| {
            let look = if look.is_empty() { String::new() } else { format!(" ({look})") };
            let copies = if copies > 1 { format!(" in {copies} pieces") } else { String::new() };
            format!("{part}{look}: {count}{copies}")
        })
        .collect()
}

/// A file too big to hand on: say how to make it smaller. It is nearly always the pictures.
fn heavy(bytes: u64) -> Option<String> {
    (bytes > 12_000_000).then(|| format!("hint: the file is {} MB, nearly always the textures. Smaller: make with `--textures 1k` (or 512 for a small prop), or `reze pack-ktx2 OUT small.glb --format etc1s`, see `reze guide export`", bytes / 1_000_000))
}

/// How many triangles laying adds, counted for every node that wears one of the meshes.
fn extra(view: &reze_types::ExportSceneView<'_>, laid: &reze_scene::laying::Laid) -> usize {
    let used = view.nodes.iter().filter_map(|n| n.mesh_id.as_ref());
    used.filter_map(|id| {
        let plain = view.meshes.iter().find(|m| m.id == id)?;
        Some(laid.get(id)?.indices.len().saturating_sub(plain.data.indices.len()))
    })
    .sum()
}

struct SavePlan<'a> {
    pack: reze_export::Options<'a>,
    optimize: bool,
    lods: usize,
    notes: Option<&'a Value>,
    check: bool,
    stream_plain: bool,
}

struct Saved {
    size: usize,
    more: usize,
    // Present only when the file is exactly the input to the checker and kept in memory.
    plain: Option<Vec<u8>>,
    plain_on_disk: bool,
}

fn save(
    store: &SceneStore,
    finished: Option<&reze_atlas::Model>,
    path: &Path,
    plan: SavePlan<'_>,
    clock: &mut Clock,
) -> Result<Saved, String> {
    use rayon::prelude::*;
    let SavePlan { pack, optimize, lods, notes, check, stream_plain } = plan;
    if store.state.has_shape_keys() && (optimize || lods > 1 || pack.quantize || pack.compress) {
        return Err("this model has shape keys, which need every vertex as it is. Leave out --quantize, --compress, --optimize and --lods".into());
    }
    let mut view = finished.map_or_else(|| store.state.as_export_view(), |m| m.view());
    let mut better: BTreeMap<String, (Option<MeshData>, Vec<MeshData>)> = BTreeMap::new();
    if optimize || lods > 1 {
        better = view
            .meshes
            .par_iter()
            .with_max_len(1)
            .map(|m| {
                let fail = |e| format!("mesh {}: {e}", m.id);
                let best = if optimize {
                    Some(reze_geom::detail::optimize(m.data).map_err(fail)?)
                } else {
                    None
                };
                let levels = if lods > 1 {
                    reze_geom::detail::levels(best.as_ref().unwrap_or(m.data), lods - 1).map_err(fail)?
                } else {
                    Vec::new()
                };
                Ok((m.id.to_string(), (best, levels)))
            })
            .collect::<Result<_, String>>()?;
        clock.lap("detail", " levels and triangle order");
    }
    let mut levels = BTreeMap::new();
    for (id, (_, l)) in &mut better {
        if !l.is_empty() {
            levels.insert(id.clone(), std::mem::take(l));
        }
    }
    for m in &mut view.meshes {
        if let Some((Some(best), _)) = better.get(m.id) {
            m.data = best;
        }
    }
    // brick courses go on now, on the lighter levels too
    let layings = reze_scene::laying::Layings::of(&store.state);
    let laid = layings.all(&view);
    let more = extra(&view, &laid);
    reze_scene::laying::show(&mut view, &laid);
    for (id, l) in levels.iter_mut().filter(|(id, _)| laid.contains_key(*id)) {
        for mesh in l {
            *mesh = layings.lay(id, mesh).unwrap_or_else(|| std::mem::take(mesh));
        }
    }
    if !laid.is_empty() {
        clock.lap("courses", " of brick");
    }
    let pack = reze_export::Options { lods: (lods > 1).then_some(&levels), ..pack };
    let mut glb = reze_export::layout_glb(&view, true, Default::default(), None, &pack).map_err(|e| e.to_string())?;
    let extras = store.state.has_glb_extras();
    if let Some(n) = notes.filter(|_| !extras) {
        glb.patch_json(|json| reze_check::attach_json(json, n))?;
    }
    clock.lap("layout", " of the file");
    // Stream directly to disk whenever possible; plain checked builds without
    // extra post-export morph/clip edits can be memory-mapped for validation
    // without allocating a second copy of large PNG payloads in memory.
    let plain = check && finished.is_none() && laid.is_empty() && !optimize
        && lods == 1 && !pack.instancing && !pack.quantize && !pack.compress
        && !extras;
    let failed = |e: std::io::Error| format!("failed writing '{}': {e}", path.display());
    let saved = if plain && !stream_plain {
        reze_export::reject_usd_glb_target(path).map_err(|e| e.message)?;
        let bytes = glb.to_vec();
        drop(glb);
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(dir).map_err(failed)?;
        }
        reze_files::write(path, &bytes).map_err(failed)?;
        Saved { size: bytes.len(), more, plain: Some(bytes), plain_on_disk: false }
    } else if plain {
        let size = store.state.write_glb(glb, path)
            .map_err(|e| format!("failed writing '{}': {}", path.display(), e.message))?;
        Saved { size, more, plain: None, plain_on_disk: true }
    } else {
        // Stream large unchecked builds. Finished geometry may differ from
        // the original model and still needs an independent checker export.
        let mut size = store.state.write_glb(glb, path)
            .map_err(|e| format!("failed writing '{}': {}", path.display(), e.message))?;
        if extras {
            if let Some(n) = notes {
                let bytes = fs::read(path).map_err(failed)?;
                let bytes = reze_check::attach(&bytes, n)?;
                size = bytes.len();
                fs::write(path, bytes).map_err(failed)?;
            }
        }
        Saved { size, more, plain: None, plain_on_disk: false }
    };
    clock.lap("write", "");
    Ok(saved)
}

/// The shapes of a script file, with the shapes kept from earlier builds.
pub fn build(script: &str, settings: &[(String, String)]) -> Result<(SceneStore, Compiled), String> {
    build_with_source(script, settings).map(|(store, made, _)| (store, made))
}

/// The same for commands that look after `Compiled::models` themselves.
pub(super) fn build_beside(script: &str) -> Result<(SceneStore, Compiled), String> {
    built_file(script, &[], true).map(|(store, made, _)| (store, made))
}

/// Keep the exact script used to build the shapes for source locations and expectations.
pub(super) fn build_with_source(script: &str, settings: &[(String, String)]) -> Result<(SceneStore, Compiled, String), String> {
    built_file(script, settings, false)
}

fn built_file(script: &str, settings: &[(String, String)], beside: bool) -> Result<(SceneStore, Compiled, String), String> {
    let source = fs::read_to_string(script).map_err(|e| format!("failed reading '{script}': {e}"))?;
    let dir = Path::new(script).parent().unwrap_or(Path::new("."));
    // a pack of its own: one shared with `make` would lose the textures of that build. Both read what the other kept.
    let pack = format!("{script}.shapes");
    disk_cache::set(disk_cache::default_folder().and_then(|f| disk_cache::DiskCache::open(&f, Path::new(&pack), Default::default())));
    let made = built_with(&source, settings, dir, true, SceneStore::new(), beside);
    disk_cache::set(None);
    let (store, made) = made.map_err(|e| format!("{script}: {e}"))?;
    Ok((store, made, source))
}

fn part_of<'a>(commands: &'a [Value], op: &str, id: &str) -> Option<&'a str> {
    if op == "create_mesh" && !id.is_empty() {
        commands
            .iter()
            .find(|c| c["op"] == "create_node" && c["mesh_id"].as_str() == Some(id))
            .and_then(|c| c["parent"].as_str().or(c["id"].as_str()))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{dark_glow, heaviest, part_of, publish_commands};
    use std::fs;
    use serde_json::json;

    #[test]
    fn part_of_resolves_create_node_for_mesh() {
        let cmds = [
            json!({"op": "create_mesh", "id": "m1"}),
            json!({"op": "create_node", "id": "main_gear", "mesh_id": "m1"}),
        ];
        assert_eq!(part_of(&cmds, "create_mesh", "m1"), Some("main_gear"));
        assert_eq!(part_of(&cmds, "create_mesh", "m2"), None);
        assert_eq!(part_of(&cmds, "create_node", "m1"), None);
    }

    #[test]
    fn glow_and_neon_both_say_they_light_nothing() {
        let look = |m| json!({"op": "create_material", "material": m});
        let glow = look(json!({"emissive": [1.0, 0.4, 0.0]}));
        assert!(dark_glow(&[glow.clone()]).is_some());
        assert!(dark_glow(&[look(json!({"emissive": [0.1, 0.1, 0.1], "emissive_strength": 6.0}))]).is_some());
        assert!(dark_glow(&[look(json!({"emissive": [0.0, 0.0, 0.0], "emissive_strength": 1.0}))]).is_none());
        assert!(dark_glow(&[glow, json!({"op": "attach_light"})]).is_none());
    }

    #[test]
    fn heaviest_names_part_look_and_copies() {
        let nodes = [
            ("street", "street_rubber_222", 22_000),
            ("bolt_1", "bolt_1_steel", 3_000),
            ("bolt_2", "bolt_1_steel", 3_000),
            ("walls", "walls_brick_9", 5_000),
            ("sign", "sign_paint", 12),
        ];
        assert_eq!(heaviest(nodes.into_iter()), ["street (rubber): 22000", "bolt (steel): 6000 in 2 pieces", "walls (brick): 5000"]);
        assert!(heaviest(std::iter::empty()).is_empty());
    }

    #[test]
    fn a_failed_publish_restores_the_previous_pair() {
        let d = std::env::temp_dir().join(format!("reze-make-pair-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let model = d.join("panel.glb");
        let log = d.join("panel.jsonl");
        for had_log in [false, true] {
            for lose_model in [true, false] {
                fs::write(&model, b"prior model").unwrap();
                if had_log {
                    fs::write(&log, b"prior commands").unwrap();
                }
                let place = reze_files::Out::new(&model).unwrap();
                let commands = reze_files::Out::new(&log).unwrap();
                fs::write(place.path(), b"new model").unwrap();
                fs::write(commands.path(), b"new commands").unwrap();
                // Either rename can fail independently after staging.
                fs::remove_file(if lose_model { place.path() } else { commands.path() }).unwrap();
                assert!(publish_commands(&log, commands, place).is_err());
                assert_eq!(fs::read(&model).unwrap(), b"prior model");
                if had_log {
                    assert_eq!(fs::read(&log).unwrap(), b"prior commands");
                } else {
                    assert!(!log.exists());
                }
                assert_eq!(fs::read_dir(&d).unwrap().count(), 1 + usize::from(had_log));
            }
        }
        fs::remove_dir_all(&d).unwrap();
    }
}
