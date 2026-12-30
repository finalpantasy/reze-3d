//! Scenes of finished models: the .rz ones built once and kept, all put into the written file, and the script's
//! `film` lines handed to `reze film`.

use std::collections::{hash_map::Entry, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use glam::{DMat4, DQuat, DVec3};
use reze_mcp::measure::boxes_text;
use reze_scene::SceneStore;
use reze_script::ModelAt;
use serde_json::{json, Value};

pub fn start() {
    let _ = reze_script::MODEL_BUILDER.set(kept);
}

pub fn join(glb: &[u8], models: &[ModelAt], out: &mut impl Write) -> Result<(u64, usize), String> {
    let all: Vec<_> = models.iter().map(|m| reze_export::models::Placed { node: m.node.clone(), file: m.file.clone(), line: m.line }).collect();
    reze_export::models::join(glb, &all, out)
}

/// Prefer the short name. When two files share it, show the path from the
/// script, or the first node if the same relative path meant different files.
fn labels(models: &[ModelAt]) -> HashMap<&Path, &str> {
    let mut unique = HashMap::new();
    for m in models {
        let file = Some(m.file.as_path());
        for name in [m.called.as_str(), m.asked.as_str()] {
            let owner = unique.entry(name).or_insert(file);
            if *owner != file { *owner = None; }
        }
    }
    let mut names = HashMap::new();
    for m in models {
        names.entry(m.file.as_path()).or_insert_with(|| {
            if unique[m.called.as_str()].is_some() { m.called.as_str() }
            else if unique[m.asked.as_str()].is_some() { m.asked.as_str() }
            else { m.node.as_str() }
        });
    }
    names
}

/// How many of each file, in the order of the script: `6 placed models (post, 5 x stool)`.
pub fn whole(models: &[ModelAt]) -> String {
    let labels = labels(models);
    let mut order = HashMap::new();
    let mut names: Vec<(&str, usize)> = Vec::new();
    for m in models {
        let file = m.file.as_path();
        let at = order.entry(file).or_insert_with(|| {
            names.push((labels[file], 0));
            names.len() - 1
        });
        names[*at].1 += 1;
    }
    let list: Vec<String> = names.iter().map(|(n, k)| if *k == 1 { n.to_string() } else { format!("{k} x {n}") }).collect();
    format!("{} placed model{} ({})", models.len(), if models.len() == 1 { "" } else { "s" }, list.join(", "))
}

/// The error of a command that would leave placed models out.
pub fn stop(models: &[ModelAt]) -> Result<(), String> {
    let Some(first) = models.first() else { return Ok(()) };
    let job = std::env::args().skip(1).find(|a| !a.starts_with('-')).unwrap_or_default();
    let mut files: Vec<&str> = Vec::new();
    models.iter().for_each(|m| if !files.contains(&m.asked.as_str()) { files.push(&m.asked) });
    Err(format!("line {}: reze {job} can't handle the {} of this scene yet, so it stopped\n  try: run it on each model by itself: {}", first.line, whole(models), files.join(", ")))
}

/// What the header of a model's file tells about one copy of it.
pub struct Stood {
    pub called: String,
    model: usize,
    /// The first copy of its file.
    pub first: bool,
    pub triangles: usize,
    pub meshes: usize,
    pub nodes: usize,
    pub lamps: usize,
    /// Its box in the scene; for a turned one a box around its turned box.
    pub lo: [f64; 3],
    pub hi: [f64; 3],
    exact: bool,
    /// The size of the model itself.
    own: DVec3,
}

/// The turned boxes and triangles of the nodes from `i` down.
#[derive(Default)]
struct Walk {
    boxes: Vec<(DMat4, DVec3, DVec3)>,
    triangles: usize,
    lamps: usize,
}

fn local(n: &Value) -> DMat4 {
    let read = |key: &str, k: usize| n[key][k].as_f64();
    if n["matrix"].is_array() {
        return DMat4::from_cols_array(&std::array::from_fn(|k| read("matrix", k).unwrap_or(0.0)));
    }
    let three = |key: &str, or: f64| DVec3::from(std::array::from_fn::<f64, 3, _>(|k| read(key, k).unwrap_or(or)));
    let q = DQuat::from_array(std::array::from_fn(|k| read("rotation", k).unwrap_or(if k == 3 { 1.0 } else { 0.0 })));
    DMat4::from_scale_rotation_translation(three("scale", 1.0), q.normalize(), three("translation", 0.0))
}

impl Walk {
    fn down(&mut self, j: &Value, i: usize, above: DMat4, deep: usize) -> Result<(), String> {
        let n = &j["nodes"][i];
        if deep > 256 {
            return Err("its nodes go in a circle".into());
        }
        if n["extensions"]["EXT_mesh_gpu_instancing"].is_object() {
            return Err("it was written with --instancing, which hides its size from the scene; make it again without".into());
        }
        let m = above * local(n);
        self.lamps += n["extensions"]["KHR_lights_punctual"].is_object() as usize;
        let shapes = n["mesh"].as_u64().map(|k| &j["meshes"][k as usize]["primitives"]);
        for p in shapes.and_then(Value::as_array).into_iter().flatten() {
            let points = &j["accessors"][p["attributes"]["POSITION"].as_u64().ok_or("a shape has no points")? as usize];
            // whole numbers that stand for -1..1
            let by = match (points["normalized"] == true, points["componentType"].as_u64()) {
                (true, Some(5120)) => 127.0,
                (true, Some(5121)) => 255.0,
                (true, Some(5122)) => 32767.0,
                (true, Some(5123)) => 65535.0,
                _ => 1.0,
            };
            let end = |key: &str| -> Result<DVec3, String> {
                let at = |k: usize| points[key][k].as_f64().ok_or("the file does not say how big its shapes are");
                let p = DVec3::new(at(0)?, at(1)?, at(2)?) / by;
                // glTF maps both -128 and -127 to -1 for normalized bytes,
                // likewise -32768 and -32767 for shorts. Keep raw values exact.
                Ok(if by == 1.0 { p } else { p.max(DVec3::NEG_ONE) })
            };
            self.boxes.push((m, end("min")?, end("max")?));
            let corners = p["indices"].as_u64().map_or(points, |k| &j["accessors"][k as usize])["count"].as_u64().unwrap_or(0) as usize;
            self.triangles += match p["mode"].as_u64().unwrap_or(4) {
                4 => corners / 3,
                5 | 6 => corners.saturating_sub(2),
                _ => 0,
            };
        }
        for c in n["children"].as_array().into_iter().flatten().filter_map(Value::as_u64) {
            self.down(j, c as usize, m, deep + 1)?;
        }
        Ok(())
    }

    fn around(&self, place: DMat4) -> (DVec3, DVec3) {
        let none = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        self.boxes.iter().fold(none, |b, (m, lo, hi)| {
            let placed = place * *m;
            (0..8).fold(b, |b, k| {
                let p = DVec3::new(if k & 1 == 0 { lo.x } else { hi.x }, if k & 2 == 0 { lo.y } else { hi.y }, if k & 4 == 0 { lo.z } else { hi.z });
                let p = placed.transform_point3(p);
                (b.0.min(p), b.1.max(p))
            })
        })
    }

    fn exact(&self, place: DMat4) -> bool {
        self.boxes.iter().all(|(m, ..)| {
            let m = place * *m;
            [m.x_axis, m.y_axis, m.z_axis].iter().all(|c| c.truncate().to_array().iter().filter(|x| x.abs() > 1e-9).count() <= 1)
        })
    }
}

/// Header geometry shared by all copies of one file. Keep the separate
/// primitive boxes, since rotating their union can add empty space.
struct Geometry {
    walk: Walk,
    lo: DVec3,
    hi: DVec3,
    aligned: bool,
    meshes: usize,
    nodes: usize,
}

impl Geometry {
    fn read(path: &Path) -> Result<Self, String> {
        let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let j = reze_export::models::head(&mut file)?.0;
        let all = |key: &str| j[key].as_array().map_or(0, Vec::len);
        let roots: Vec<u64> = match j["scenes"][j["scene"].as_u64().unwrap_or(0) as usize]["nodes"].as_array() {
            Some(a) => a.iter().filter_map(Value::as_u64).collect(),
            None => {
                let below: std::collections::HashSet<u64> = j["nodes"].as_array().into_iter().flatten()
                    .flat_map(|n| n["children"].as_array().into_iter().flatten().filter_map(Value::as_u64)).collect();
                (0..all("nodes") as u64).filter(|i| !below.contains(i)).collect()
            }
        };
        let mut walk = Walk::default();
        for r in roots {
            walk.down(&j, r as usize, DMat4::IDENTITY, 0)?;
        }
        let (lo, hi) = walk.around(DMat4::IDENTITY);
        let aligned = walk.exact(DMat4::IDENTITY);
        Ok(Self { walk, lo, hi, aligned, meshes: all("meshes"), nodes: all("nodes") })
    }

    fn placed(&self, place: DMat4) -> (DVec3, DVec3, bool) {
        let shift = place.w_axis.truncate();
        if place == DMat4::from_translation(shift) {
            return (self.lo + shift, self.hi + shift, self.aligned);
        }
        let (lo, hi) = self.walk.around(place);
        (lo, hi, self.walk.exact(place))
    }
}

/// Size and triangles of every placed model, from the file headers; no shape is opened.
pub fn stood(store: &SceneStore, models: &[ModelAt]) -> Result<Vec<Stood>, String> {
    let mut seen = HashMap::new();
    let labels = labels(models);
    models.iter().enumerate().map(|(model, m)| {
        let fail = |e: String| format!("line {}: model '{}': {e}", m.line, m.asked);
        let (geometry, first) = match seen.entry(m.file.as_path()) {
            Entry::Vacant(slot) => (slot.insert(Geometry::read(&m.file).map_err(fail)?), true),
            Entry::Occupied(slot) => (slot.into_mut(), false),
        };
        let place = reze_mcp::measure::world(store, &m.node);
        let (lo, hi, exact) = geometry.placed(place);
        Ok(Stood {
            called: labels[m.file.as_path()].into(), model, first, triangles: geometry.walk.triangles,
            meshes: geometry.meshes, nodes: geometry.nodes, lamps: geometry.walk.lamps,
            lo: lo.into(), hi: hi.into(), exact, own: (geometry.hi - geometry.lo).max(DVec3::ZERO),
        })
    }).collect()
}

/// `reze measure` of a scene with placed models.
pub fn measure(store: &SceneStore, models: &[ModelAt], ask: &Value) -> Result<String, String> {
    if ask["gap"].is_array() || ask["at"].is_array() {
        return Err(format!("line {}: --gap and --at can't look into the {} of this scene yet; measure without them, or each model by itself", models[0].line, whole(models)));
    }
    let mut all = stood(store, models)?;
    let part = ask["part"].as_str();
    if let Some(p) = part {
        all.retain(|s| {
            let m = &models[s.model];
            s.called == p || m.called == p || m.node == p || m.node.strip_prefix(p).is_some_and(|r| r.starts_with(&format!("_{}_", m.called)))
        });
        if all.is_empty() {
            return reze_mcp::measure::measure(store, ask);
        }
    }
    let boxes = |of: &[&Stood]| of.iter().map(|s| (s.lo, s.hi)).collect::<Vec<_>>();
    let mut out = Vec::new();
    if part.is_none() {
        out.push(format!("whole: {}", boxes_text(Some(store), &boxes(&all.iter().collect::<Vec<_>>()))));
    }
    let mut order = HashMap::new();
    let mut groups: Vec<Vec<&Stood>> = Vec::new();
    for s in &all {
        let at = order.entry(models[s.model].file.as_path()).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[*at].push(s);
    }
    for of in groups {
        let name = &of[0].called;
        let size = of[0].own.to_array().map(|x| format!("{}", (x * 1e4).round() / 1e4)).join(" ");
        let copies = if of.len() > 1 { format!("{} copies of a model {size}, together ", of.len()) } else { String::new() };
        let turned = if of.iter().all(|s| s.exact) { "" } else { "; turned, so the real size may be a little less" };
        out.push(format!("{name}: {copies}{}; {} triangles{turned}", boxes_text(None, &boxes(&of)), of.iter().map(|s| s.triangles).sum::<usize>()));
    }
    // the scene's own shapes, if there are any
    if let Ok(own) = reze_mcp::measure::measure(store, ask) {
        out.extend(own.lines().skip(part.is_none() as usize).map(String::from));
    }
    Ok(out.join("\n"))
}

fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// This very program: another build of it may make another model.
fn program() -> Result<(PathBuf, String), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let digest = reze_files::digest(&exe).map_err(|e| e.to_string())?;
    Ok((exe, hex(&digest)))
}

fn reads(note: &Path, program: &str) -> Option<reze_files::Read> {
    let v: Value = serde_json::from_slice(&std::fs::read(note).ok()?).ok()?;
    if v["program"] != program {
        return None;
    }
    v["read"].as_object()?.iter().map(|(path, held)| {
        let held = match held.as_str() {
            None => None,
            Some(h) => {
                let bytes = (0..32).map(|i| u8::from_str_radix(h.get(i * 2..i * 2 + 2)?, 16).ok()).collect::<Option<Vec<u8>>>()?;
                Some(bytes.try_into().ok()?)
            }
        };
        Some((PathBuf::from(path), held))
    }).collect()
}

/// The scripts now being built, from the scene down: a model may not contain itself.
const INSIDE: &str = "REZE_MODELS_INSIDE";

/// Held while a model is built, so commands side by side build it once. The system lets go of it when the program ends.
fn alone(lock: &Path) -> Result<std::fs::File, String> {
    let file = std::fs::File::options().create(true).truncate(false).write(true).open(lock).map_err(|e| format!("{}: {e}", lock.display()))?;
    let start = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::Error(e)) => return Err(format!("{}: {e}", lock.display())),
            // two models that contain each other, begun by two commands, would wait for good
            Err(_) if start.elapsed().as_secs() > 1800 => return Err("another command has been building this model for 30 minutes".into()),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
}

/// The .glb of a finished .rz, made in a process of its own when it, a file it reads or this program is new.
fn kept(script: &Path) -> Result<PathBuf, String> {
    let (exe, program) = program()?;
    let folder = reze_files::cache_folder().unwrap_or_else(std::env::temp_dir).join("models");
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let name = hex(&reze_files::digest_bytes(script.to_string_lossy().as_bytes())[..8]);
    let stem = script.file_stem().unwrap_or_default().to_string_lossy();
    let (glb, note) = (folder.join(format!("{stem}_{name}.glb")), folder.join(format!("{stem}_{name}.json")));
    // each file it read is hashed again, without forgetting what the running build knows
    let same = |r: &reze_files::Read| r.iter().all(|(p, held)| reze_files::fresh_digest(p).ok() == *held);
    // What the model was read from is an input of this command too, so no output may replace it,
    // also when the model comes from the cache or was built by the other process.
    let inputs = |r: &reze_files::Read| r.keys().for_each(reze_files::used);
    let ready = || reads(&note, &program).filter(|r| glb.is_file() && same(r));
    if let Some(read) = ready() {
        inputs(&read);
        return Ok(glb);
    }
    let mut inside = std::env::var(INSIDE).unwrap_or_default();
    // the name of its file, as one script can be written as several paths
    let this = std::fs::canonicalize(script).unwrap_or_else(|_| script.into()).to_string_lossy().into_owned();
    if inside.lines().any(|l| l == this) {
        return Err("this model contains itself".into());
    }
    inside.push_str(&this);
    inside.push('\n');
    let _alone = alone(&folder.join(format!("{stem}_{name}.lock")))?;
    // another command may have built it while this one waited
    if let Some(read) = ready() {
        inputs(&read);
        return Ok(glb);
    }
    eprintln!("building the model {}", script.display());
    let out = Command::new(exe).arg("model-for-scene").args([script, &glb, &note]).arg(&program).env(INSIDE, inside).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        let said: Vec<&str> = said.lines().filter(|l| !l.starts_with("still working")).collect();
        return Err(said[said.len().saturating_sub(12)..].join("\n"));
    }
    inputs(&reads(&note, &program).ok_or_else(|| format!("{}: the list of files it was made from is missing", script.display()))?);
    Ok(glb)
}

/// `reze model-for-scene SCRIPT OUT.glb NOTE.json PROGRAM`: what [`kept`] runs.
pub fn cmd_build(args: &[String]) -> i32 {
    let [script, glb, note, program] = args else {
        eprintln!("reze runs this by itself for model(\"..rz\")");
        return 2;
    };
    let _ = std::fs::remove_file(note);
    reze_files::start_log();
    reze_files::used(script);
    let code = crate::make::cmd_make(&[script, "-o", glb, "--no-check"].map(String::from));
    let read: serde_json::Map<String, Value> = reze_files::take_log().into_iter()
        .map(|(p, held)| (p.to_string_lossy().into_owned(), held.map_or(Value::Null, |d| hex(&d).into()))).collect();
    if code == 0 {
        if let Err(e) = reze_files::write(note, json!({"program": program, "read": read}).to_string()) {
            eprintln!("{note}: {e}");
            return 1;
        }
    }
    code
}

/// Splits a `film` line at its spaces; a value with spaces stands in quotes.
fn words(line: &str) -> Vec<String> {
    let (mut all, mut word, mut quoted, mut open) = (Vec::new(), String::new(), false, false);
    for c in line.chars() {
        match c {
            '"' => (quoted, open) = (!quoted, true),
            c if c.is_whitespace() && !quoted => {
                if open { all.push(std::mem::take(&mut word)); }
                open = false;
            }
            c => { word.push(c); open = true; }
        }
    }
    if open { all.push(word); }
    all
}

/// The options of the script in front of those typed, which win. Also the options and the line of each.
fn with_script(args: &[String], source: &str, dir: &Path) -> Result<(Vec<String>, Vec<(usize, String)>), String> {
    let typed = |o: &str| args.iter().any(|a| a == o);
    let (mut all, mut from) = (Vec::new(), Vec::new());
    for (line, told) in reze_script::film_lines(source)? {
        let w = words(&told);
        let mut i = 0;
        while i < w.len() {
            let next = (i + 1..w.len()).find(|k| w[*k].starts_with("--")).unwrap_or(w.len());
            let (name, mut group) = (w[i].clone(), w[i..next].to_vec());
            i = next;
            if ["--out", "--help"].contains(&name.as_str()) {
                return Err(format!("line {line}: {name} is typed on the command line, not written in the scene"));
            }
            // another camera or light on the command line takes the place of the whole one written here
            let other = |now: &str, old: &[&str]| typed(now) && old.contains(&name.as_str());
            if other("--camera", &["--eye", "--look"]) || other("--env", &["--sun", "--turn", "--haze", "--clouds"]) {
                continue;
            }
            // files are looked for beside the script
            if let ("--env" | "--job", Some(v)) = (name.as_str(), group.get_mut(1)) {
                if !["sky", "studio"].contains(&v.as_str()) {
                    *v = dir.join(&*v).to_string_lossy().into_owned();
                }
            }
            all.extend(group);
            from.push((line, name));
        }
    }
    all.extend(args.iter().cloned());
    Ok((all, from))
}

pub fn film(args: &[String], compile: fn(&Path) -> Result<Vec<u8>, String>) -> i32 {
    let script = args.iter().find(|a| a.to_ascii_lowercase().ends_with(".rz")).map(Path::new);
    let source = script.and_then(|s| std::fs::read_to_string(s).ok());
    let (Some(script), Some(source)) = (script, source) else { return reze_film::cmd_film(args, compile) };
    if args.iter().any(|a| a == "--help" || a == "-h") {
        return reze_film::cmd_film(args, compile);
    }
    let dir = script.parent().unwrap_or(Path::new("."));
    let (all, from) = match with_script(args, &source, dir) {
        Ok(x) => x,
        Err(e) => { eprintln!("{}: {e}", script.display()); return 1; }
    };
    if from.is_empty() {
        return reze_film::cmd_film(args, compile);
    }
    match reze_film::film_told(&[all], compile) {
        Ok(told) => { told.iter().for_each(|j| println!("{j}")); 0 }
        Err(e) => {
            // say which line of the scene an option came from
            let named = |o: &str| e.split(|c: char| c.is_whitespace() || ":;,'".contains(c)).any(|w| w == o);
            let line = from.iter().rev().find(|(_, o)| named(o) && !args.contains(o));
            match line {
                Some((n, _)) => eprintln!("{}: line {n}: {e}", script.display()),
                None => eprintln!("{e}"),
            }
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_normalized_bounds_include_the_most_negative_position() {
        for (kind, normalized, low, high, first, last) in [
            (5120, true, -128, 127, -1.0, 1.0),
            (5122, true, -32768, 32767, -1.0, 1.0),
            (5121, true, 0, 255, 0.0, 1.0),
            (5123, true, 0, 65535, 0.0, 1.0),
            (5120, false, -128, 127, -128.0, 127.0),
            (5126, false, -3, 2, -3.0, 2.0),
        ] {
            let j = json!({
                "nodes": [{"mesh": 0}],
                "meshes": [{"primitives": [{"attributes": {"POSITION": 0}}]}],
                "accessors": [{"componentType": kind, "normalized": normalized, "count": 3,
                    "min": [low, low, high], "max": [high, low, high]}]
            });
            let mut walk = Walk::default();
            walk.down(&j, 0, DMat4::IDENTITY, 0).unwrap();
            assert_eq!(
                walk.around(DMat4::IDENTITY),
                (DVec3::new(first, first, last), DVec3::new(last, first, last)),
                "{kind} normalized={normalized}"
            );
        }
    }

    #[test]
    fn film_lines_go_first_and_typed_options_win() {
        let text = "show box(1m,1m,1m)\nfilm --eye -4,1,9 --look 0,1,0 # near the door\nfilm --env \"my dusk.hdr\" --turn 20\n";
        let typed = ["s.rz", "--out", "p.png", "--camera", "30:5"].map(String::from);
        let (all, from) = with_script(&typed, text, Path::new("d")).unwrap();
        let hdr = Path::new("d").join("my dusk.hdr").to_string_lossy().into_owned();
        assert_eq!(all[..4], ["--env", hdr.as_str(), "--turn", "20"].map(String::from));
        assert_eq!(all[4..], typed);
        assert_eq!(from[0], (3, "--env".to_string()));
        assert!(with_script(&typed, "film --out x.png", Path::new("")).unwrap_err().starts_with("line 1:"));
    }
}
