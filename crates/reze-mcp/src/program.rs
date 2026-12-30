//! The tools that are whole `reze` commands: variation sheets, comparing with a picture, game
//! files, and the careful eye. They run this same program, so an AI gets exactly what the command
//! line gives, and a crash in one of them cannot take the session down.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use reze_eyes::image::Img;
use serde_json::Value;

use crate::session::Server;
use crate::tools::Answer;

/// Longer than this and the command is ended: the session must keep answering.
const LIMIT: Duration = Duration::from_secs(900);

/// Keep ownership checks in sync with the files the compare command creates.
pub(crate) fn publishes_comparison(args: &Value) -> bool {
    args["compact"] != true || args["out"].is_string()
}

struct Done {
    code: i32,
    out: String,
    err: String,
}

fn command(args: &[String], dir: &Path) -> Result<Done, String> {
    command_with_input(args, dir, None)
}

fn command_with_input(args: &[String], dir: &Path, input: Option<Vec<u8>>) -> Result<Done, String> {
    let exe = std::env::current_exe().map_err(|e| format!("can't find the reze program: {e}"))?;
    run(Command::new(exe).args(args), dir, LIMIT, input)
}

fn run(program: &mut Command, dir: &Path, limit: Duration, input: Option<Vec<u8>>) -> Result<Done, String> {
    if !dir.as_os_str().is_empty() {
        program.current_dir(dir);
    }
    // stdin is ours: the client's next messages wait there
    let mut child = program
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("can't start reze: {e}"))?;
    let send = child.stdin.take().zip(input).map(|(mut pipe, bytes)| {
        std::thread::spawn(move || pipe.write_all(&bytes))
    });
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut bytes);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let out = read(child.stdout.take().map(|p| Box::new(p) as _));
    let err = read(child.stderr.take().map(|p| Box::new(p) as _));
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            let err = err.join().unwrap_or_default();
            let last = err.lines().rev().find_map(|l| l.strip_prefix(STILL)?.split_once(": "));
            let last = last.map(|(_, step)| format!(" while {step}")).unwrap_or_default();
            return Err(format!("stopped after {} s{last}; use a smaller model or fewer variants", limit.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    if let Some(send) = send {
        let sent = send.join();
        if status.success() {
            sent.map_err(|_| "could not send protected files")?.map_err(|e| e.to_string())?;
        }
    }
    Ok(Done {
        code: status.code().unwrap_or(-1),
        out: out.join().unwrap_or_default(),
        err: said(&err.join().unwrap_or_default()),
    })
}

/// How the lines start that a long build prints while it works.
const STILL: &str = "still working after ";

/// The messages without those lines.
fn said(err: &str) -> String {
    err.split_inclusive('\n').filter(|l| !l.starts_with(STILL)).collect()
}

impl Done {
    fn why(&self) -> String {
        let text = if self.err.trim().is_empty() { &self.out } else { &self.err };
        text.trim().to_string()
    }
}

/// Paths from the client count from the server's folder; the command may run in another one.
fn full(p: &Path) -> Result<PathBuf, String> {
    std::path::absolute(p).map_err(|e| format!("'{}': {e}", p.display()))
}

fn words(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// A text option of the tool, passed on as `--name value`.
fn pass(args: &Value, names: &[&str], into: &mut Vec<String>) -> Result<(), String> {
    for n in names {
        match &args[*n] {
            Value::Null => {}
            Value::String(s) => into.extend([format!("--{n}"), s.clone()]),
            _ => return Err(format!("{n} must be text")),
        }
    }
    Ok(())
}

/// A file that is gone again when this is dropped.
struct Brief(PathBuf);

impl Brief {
    /// Own a path only after creating it exclusively. A stopped job can
    /// leave files beside a script, and process IDs can be reused.
    fn create(dir: &Path, prefix: &str, ext: &str) -> std::io::Result<(Self, fs::File)> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut open = fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("{prefix}-{}-{id}.{ext}", std::process::id()));
            match open.open(&path) {
                Ok(file) => return Ok((Self(path), file)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for Brief {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// The same view and calibration only make sense against the same input bytes.
/// Keep arguments separate so paths and annotations cannot run into each other.
#[derive(PartialEq)]
struct Question {
    folder: PathBuf,
    options: Vec<String>,
    outline: String,
    inputs: Vec<reze_files::Digest>,
}

impl Question {
    fn read(out: &Path, options: &[String], outline: &str) -> Result<Self, String> {
        reze_files::new_build();
        let mut inputs = Vec::new();
        let mut options = options.to_vec();
        for option in options.chunks_exact_mut(2) {
            if matches!(option[0].as_str(), "--ref" | "--mask" | "--camera") {
                inputs.push(reze_files::digest(Path::new(&option[1]))
                    .map_err(|e| format!("can't read '{}': {e}", option[1]))?);
            }
            // The staged outline mask has a fresh path each time. Its bytes
            // and public destination identify the view across edits.
            if option[0] == "--mask" && !outline.is_empty() {
                option[1] = words(&out.join("mask.png"));
            }
        }
        Ok(Self { folder: out.into(), options, outline: outline.into(), inputs })
    }
}

/// One private copy per distinct revision. The public compared.glb is an output
/// the next view (or another model) may replace, never a trusted input.
struct Revision {
    file: Brief,
    digest: reze_files::Digest,
}

impl Revision {
    fn intact(&self) -> bool {
        reze_files::digest(&self.file.0).ok() == Some(self.digest)
    }
}

const VIEWS_KEPT: usize = 8;

#[derive(Default)]
pub(crate) struct Comparisons(Vec<(Question, std::sync::Arc<Revision>)>);

impl Comparisons {
    fn previous(&self, query: &Question) -> Option<&Path> {
        self.0.iter().find(|(q, rev)| q == query && rev.intact()).map(|(_, rev)| rev.file.0.as_path())
    }

    fn snapshot(&self, glb: &Path) -> Result<std::sync::Arc<Revision>, String> {
        let fail = |e| format!("can't keep a copy of '{}': {e}", glb.display());
        let digest = reze_files::digest(glb).map_err(fail)?;
        if let Some((_, rev)) = self.0.iter().find(|(_, r)| r.digest == digest && r.intact()) {
            return Ok(rev.clone());
        }
        let mut input = fs::File::open(glb).map_err(fail)?;
        let (file, mut output) = Brief::create(&std::env::temp_dir(), "reze-compare", "glb").map_err(fail)?;
        let copied = std::io::copy(&mut input, &mut output);
        drop(output);
        copied.map_err(fail)?;
        let rev = Revision { file, digest };
        if !rev.intact() {
            return Err("the model changed during comparison; try again".into());
        }
        Ok(std::sync::Arc::new(rev))
    }

    fn record(&mut self, query: Question, revision: std::sync::Arc<Revision>, unsure: bool) {
        // The first unsolved attempt can still be judged through a later camera.
        // Never displace an existing baseline when a new solve fails.
        if unsure && self.previous(&query).is_some() {
            return;
        }
        self.0.retain(|(q, _)| *q != query);
        if self.0.len() == VIEWS_KEPT {
            self.0.remove(0);
        }
        self.0.push((query, revision));
    }
}

/// Other files in the same folder. Keep the same alphabetical sample
/// regardless of directory order, without listing an entire asset library.
fn other_files(dir: &Path, shipped: &[String]) -> Vec<String> {
    const SHOW: usize = 8;
    let Ok(dir) = dir.canonicalize() else { return Vec::new() };
    let products: Vec<_> = shipped.iter().map(|name| crate::several::output_key(&dir.join(name))).collect();
    let mut names = std::collections::BinaryHeap::new();
    let mut count = 0;
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if products.contains(&path) || !entry.file_type().is_ok_and(|t| t.is_file() || t.is_symlink() && path.is_file()) {
            continue;
        }
        count += 1;
        names.push(entry.file_name());
        if names.len() > SHOW {
            names.pop();
        }
    }
    let mut names: Vec<_> = names.into_sorted_vec().into_iter().map(|n| n.to_string_lossy().into_owned()).collect();
    if count > SHOW {
        names.push(format!("and {} more", count - SHOW));
    }
    names
}

/// Points "x,y; x,y; .." around the object, as a white shape on black of the picture's size.
fn outlined(picture: &Path, points: &str) -> Result<Img, String> {
    let form = "outline needs 3 or more picture points around the object: \"x,y; x,y; x,y\"";
    let at = |p: &str| p.split_once(',').and_then(|(x, y)| Some([x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?]));
    let points = points.split(';').filter(|p| !p.trim().is_empty()).map(at).collect::<Option<Vec<_>>>();
    let points = points.filter(|p| p.len() > 2 && p.iter().flatten().all(|v| v.is_finite())).ok_or(form)?;
    let Img { w, h, .. } = reze_eyes::image::load(picture)?;
    let mut mask = Img::new(w, h, [0, 0, 0, 255]);
    for y in 0..h {
        let row = y as f32 + 0.5;
        let mut cuts: Vec<f32> = (0..points.len())
            .filter_map(|i| {
                let (a, b) = (points[i], points[(i + 1) % points.len()]);
                ((a[1] <= row) != (b[1] <= row)).then(|| a[0] + (row - a[1]) / (b[1] - a[1]) * (b[0] - a[0]))
            })
            .collect();
        cuts.sort_by(f32::total_cmp);
        for c in cuts.chunks_exact(2) {
            let [from, to] = [c[0], c[1]].map(|x| (x.round().max(0.0) as usize).min(w));
            mask.px[y * w + from..y * w + to].fill([255; 4]);
        }
    }
    Ok(mask)
}

/// Keep one reason per missed brief or incomplete check. Full details stay in variants.json.
fn variant_checks(v: &Value) -> String {
    let geometry = match (v["check_errors"].as_u64(), v["check_warnings"].as_u64()) {
        (Some(0), Some(0)) if v["check_clean"] == true => "geometry check clean".into(),
        (Some(e), Some(w)) => format!("geometry: {e} errors, {w} warnings"),
        _ => "geometry: NOT CHECKED".into(),
    };
    let brief = v["brief"].as_str().unwrap_or("NOT CHECKED");
    let mut text = format!("{geometry}; brief: {brief}");
    // The first line of the expectation report repeats the count in the verdict.
    if let Some(why) = v["expect"]["text"].as_str().and_then(|s| s.lines().nth(1)) {
        text += &format!("\n    {}", why.trim());
    }
    if let Some(skipped) = v["not_checked"].as_array().filter(|items| !items.is_empty()) {
        text += &format!("\n    not checked ({}): {}", skipped.len(), skipped[0].as_str().unwrap_or("?"));
    }
    text
}

pub(crate) struct StagedSmall {
    out: reze_files::Out,
    target: PathBuf,
    note: String,
}

impl StagedSmall {
    pub(crate) fn commit(self) -> Result<String, String> {
        self.out.done().map_err(|e| format!("can't write '{}': {e}", self.target.display()))?;
        Ok(self.note)
    }
}

/// Stage a copy of the built file with its textures packed small, or for a 3D printer, for `make` with `small`.
pub(crate) fn stage_small(
    glb_path: &Path,
    destination_out: &Path,
    small: &Path,
    out_file: reze_files::Out,
) -> Result<StagedSmall, String> {
    let glb = full(glb_path)?;
    let dest = full(destination_out)?;
    if full(small).is_ok_and(|s| s == dest) {
        return Err("small must be another file than the model itself".into());
    }
    let (_tmp_in_guard, actual_glb) = if glb.extension().is_some_and(|e| e.eq_ignore_ascii_case("glb")) {
        (None, glb)
    } else {
        let in_dir = glb.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        let (tmp_in, file) = Brief::create(in_dir, ".reze-small-in", "glb")
            .or_else(|_| Brief::create(&std::env::temp_dir(), "reze-small-in", "glb"))
            .map_err(|e| format!("can't stage '{}': {e}", small.display()))?;
        drop(file);
        fs::copy(&glb, &tmp_in.0).map_err(|e| format!("can't stage '{}': {e}", small.display()))?;
        let path = tmp_in.0.clone();
        (Some(tmp_in), path)
    };
    let is_device = out_file.path() == small;
    let stage_dir = if is_device {
        std::env::temp_dir()
    } else {
        out_file.path().parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new(".")).to_path_buf()
    };
    let ext = small.extension().and_then(|e| e.to_str()).filter(|e| !e.is_empty()).unwrap_or("glb");
    let (tmp_out, file) = Brief::create(&stage_dir, ".reze-small-out", ext)
        .map_err(|e| format!("can't write '{}': {e}", small.display()))?;
    drop(file);
    let print = small.extension().is_some_and(|e| e.eq_ignore_ascii_case("stl") || e.eq_ignore_ascii_case("3mf"));
    let note = if print {
        let done = command(&["convert".into(), words(&actual_glb), "-o".into(), words(&tmp_out.0)], Path::new(""))?;
        if done.code != 0 {
            return Err(done.why().replace(&words(&tmp_out.0), &words(small)));
        }
        let told: Value = serde_json::from_str(done.out.trim()).unwrap_or_default();
        let told: Vec<&str> = told["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        format!("for a 3D printer: {}; {}\n", small.display(), told.join("; "))
    } else {
        let done = command(&["pack-ktx2".into(), words(&actual_glb), words(&tmp_out.0), "--format".into(), "etc1s".into()], Path::new(""))?;
        if done.code != 0 {
            return Err(done.why().replace(&words(&tmp_out.0), &words(small)));
        }
        let bytes = fs::metadata(&tmp_out.0).map_err(|e| format!("can't read '{}': {e}", small.display()))?.len();
        format!("small copy: {} ({} kB), textures packed as KTX2 ETC1S\n", small.display(), bytes.div_ceil(1024))
    };
    if is_device {
        fs::copy(&tmp_out.0, out_file.path()).map_err(|e| format!("can't write '{}': {e}", small.display()))?;
    } else {
        fs::rename(&tmp_out.0, out_file.path()).map_err(|e| format!("can't write '{}': {e}", small.display()))?;
    }
    Ok(StagedSmall { out: out_file, target: small.to_path_buf(), note })
}

impl Server {
    /// A folder beside the model, or the one asked for.
    pub(crate) fn folder(&self, args: &Value, ending: &str) -> Result<PathBuf, String> {
        if let Some(o) = args["out"].as_str() {
            return full(Path::new(o));
        }
        let glb = full(&self.out_path())?;
        let stem = glb.file_stem().map_or_else(|| "model".into(), |s| s.to_string_lossy());
        Ok(glb.with_file_name(format!("{stem}-{ending}")))
    }

    pub(crate) fn vary(&mut self, args: &Value) -> Result<Answer, String> {
        let source = self.source.clone().ok_or("nothing to vary yet; call make with a script")?;
        let asked = args["set"].as_object().filter(|m| !m.is_empty());
        let asked = asked.ok_or("vary needs set: {\"height\": [\"1m\", \"1.2m\"]}, up to 16 combinations")?;
        let names: Vec<String> = reze_script::split::statements(&source)
            .iter()
            .filter(|s| s.kind == "let")
            .map(|s| s.name.to_string())
            .collect();
        let mut sets: Vec<(String, Vec<String>)> = Vec::new();
        for (name, values) in asked {
            if !names.contains(name) {
                return Err(format!("the script has no `let {name}`, so nothing would change (have: {})", names.join(", ")));
            }
            let values = values.as_array().filter(|v| !v.is_empty()).ok_or(format!("{name} needs a list of values"))?;
            sets.push((name.clone(), values.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), Into::into)).collect()));
        }
        // what the session has set stays set, unless it is what varies
        for (name, value) in &self.settings {
            if !asked.contains_key(name) {
                sets.push((name.clone(), vec![value.clone()]));
            }
        }
        let out = self.folder(args, "variants")?;
        // Keep the script beside the original so relative assets resolve.
        let (script, mut file) = Brief::create(&self.dir, ".reze-vary", "rz")
            .map_err(|e| format!("can't create a variation script in '{}': {e}", self.dir.display()))?;
        let written = file.write_all(source.as_bytes());
        drop(file);
        written.map_err(|e| format!("can't write '{}': {e}", script.0.display()))?;
        let mut line = vec!["vary".into(), words(&full(&script.0)?), "--out".into(), words(&out)];
        if let Some(v) = args["view"].as_str() {
            let (yaw, pitch) = crate::picture::View::parse(v)?.angles();
            line.extend(["--yaw".into(), yaw.to_string(), "--pitch".into(), pitch.to_string()]);
        }
        for (name, values) in &sets {
            if let Some(v) = values.iter().find(|v| v.contains(',')) {
                return Err(format!("{name}: a value with a comma can't be varied ({v})"));
            }
            line.extend(["--set".into(), format!("{name}={}", values.join(","))]);
        }
        let done = command(&line, &self.dir)?;
        if done.code != 0 {
            return Err(done.why());
        }
        let read = |n: &str| fs::read(out.join(n)).map_err(|e| format!("can't read '{}': {e}", out.join(n).display()));
        let list: Value = serde_json::from_slice(&read("variants.json")?).map_err(|e| e.to_string())?;
        let mut text = format!(
            "{} (one scale for all; each model beside it as ID.glb)\nTo keep one: make with set and its values.\n",
            out.join("contact_sheet.png").display()
        );
        for v in list["variants"].as_array().into_iter().flatten() {
            let set: Vec<String> = v["params"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| p[0].as_str().is_some_and(|n| asked.contains_key(n)))
                .map(|p| format!("{}={}", p[0].as_str().unwrap_or("?"), p[1].as_str().unwrap_or("?")))
                .collect();
            if let Some(why) = v["failed"].as_str() {
                text += &format!("{}: {}; not built: {}\n", v["id"].as_str().unwrap_or("?"), set.join(", "), why.trim());
                continue;
            }
            let b = &v["bounds_m"];
            text += &format!(
                "{}: {}; {} x {} x {} m; {} triangles; {}\n",
                v["id"].as_str().unwrap_or("?"),
                set.join(", "),
                b[0], b[1], b[2], v["triangles"],
                variant_checks(v),
            );
            for p in v["problems"].as_array().into_iter().flatten().filter_map(Value::as_str).take(3) {
                text += &format!("    {p}\n");
            }
        }
        Ok(Answer { text, png: Some(read("contact_sheet.png")?) })
    }

    pub(crate) fn compare(&mut self, args: &Value) -> Result<Answer, String> {
        let picture = args["picture"].as_str().ok_or("compare needs 'picture', the path of a photo or drawing")?;
        let picture = full(Path::new(picture))?;
        let glb = full(self.built_file()?)?;
        self.protect_refreshed("compare", args)?;
        let out = self.folder(args, "compare")?;
        let mut line = vec!["compare".into(), words(&glb), "--ref".into(), words(&picture)];
        pass(args, &["view", "size", "pairs", "lens"], &mut line)?;
        if let Some(m) = args["mask"].as_str() {
            line.extend(["--mask".into(), words(&full(Path::new(m))?)]);
        }
        if let Some(c) = args["camera"].as_str() {
            line.extend(["--camera".into(), words(&full(Path::new(c))?)]);
        }
        let around = args["outline"].as_str().unwrap_or_default();
        let mut staged_mask = None;
        if !around.is_empty() {
            if !args["mask"].is_null() {
                return Err("give mask or outline, not both".into());
            }
            let path = out.join("mask.png");
            // The mask is written in this process, before the child can guard
            // its inputs. Protect both the reference and the fixed camera.
            if let Some(target) = reze_files::file_identity(&path) {
                let camera = args["camera"].as_str().map(Path::new);
                if std::iter::once(picture.as_path()).chain(camera)
                    .any(|p| reze_files::file_identity(p).is_some_and(|id| id == target))
                {
                    return Err(format!("{} is an input to this comparison. Choose another output folder", path.display()));
                }
            }
            let mask = outlined(&picture, around)?;
            fs::create_dir_all(&out).map_err(|e| format!("can't make '{}': {e}", out.display()))?;
            // A missing calibration or rejected view must not replace the
            // outline used by the previous successful comparison.
            if path.is_dir() {
                return Err(format!("{} is a directory. Choose another output folder", path.display()));
            }
            let staged = reze_files::Out::new(&path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
            mask.save(staged.path())?;
            line.extend(["--mask".into(), words(staged.path())]);
            staged_mask = Some(staged);
        }
        let question = Question::read(&out, &line[2..], around)?;
        let revision = self.compared.snapshot(&glb)?;
        // Compare exactly the bytes retained, even if the live file is replaced.
        line[1] = words(&revision.file.0);
        if let Some(before) = self.compared.previous(&question) {
            line.extend(["--before".into(), words(before)]);
        }
        // Presentation never changes the comparison key. With no explicit
        // output folder, compact calls skip all diagnostic renders and exports.
        let compact = args["compact"] == true;
        let publish = publishes_comparison(args);
        if compact {
            line.push("--compact".into());
        }
        // The child publishes diagnostics. Stage the matching public model
        // first, so a failed copy cannot leave them beside an older model.
        let last = out.join("compared.glb");
        let fail = |e| format!("can't keep '{}': {e}", last.display());
        let staged_model = if publish {
            line.extend(["-o".into(), words(&out)]);
            fs::create_dir_all(&out).map_err(fail)?;
            let public = reze_files::Out::new(&last).map_err(fail)?;
            fs::copy(&revision.file.0, public.path()).map_err(fail)?;
            Some(public)
        } else {
            None
        };
        let done = command(&line, Path::new(""))?;
        // no camera, no numbers: an answer too, with what it took for the object
        let unsure = done.code == 1 && done.err.trim().is_empty();
        // the command's own words, and what to give here instead of a mask
        let hint = |t: String| {
            let more = if around.is_empty() && t.contains("--mask") { "\nInstead of a mask you can give outline: points around the object." } else { "" };
            // arguments have no dashes here
            ["view", "size", "lens", "pairs", "mask", "camera", "origin"].iter().fold(t, |t, n| t.replace(&format!("--{n}"), n)) + more
        };
        if done.code != 0 && !unsure {
            return Err(hint(done.why()));
        }
        let answer = if compact {
            Answer::from(done.out.trim().to_string())
        } else {
            let shown = out.join(if unsure { "object.png" } else { "side.png" });
            let png = fs::read(&shown).map_err(|e| format!("can't read '{}': {e}", shown.display()))?;
            Answer { text: hint(done.out), png: Some(png) }
        };
        if let Some(public) = staged_model {
            public.done().map_err(fail)?;
        }
        if let Some(mask) = staged_mask {
            mask.done().map_err(|e| format!("cannot publish mask.png: {e}"))?;
        }
        self.compared.record(question, revision, unsure);
        Ok(answer)
    }

    /// `measure` with a picture: real sizes in a photo or drawing, from one that is known.
    pub(crate) fn measure_picture(&mut self, args: &Value) -> Result<Answer, String> {
        let picture = args["picture"].as_str().ok_or("picture must be the path of a photo or drawing")?;
        let angled = !(args["axes"].is_null() && args["view"].is_null());
        for (n, form) in [("known", "\"x,y x,y = 7m\", two picture points and their real distance"), ("points", "\"width: x,y x,y; height: x,y x,y\"")] {
            if (n == "known" || !angled) && args[n].as_str().is_none_or(|t| t.trim().is_empty()) {
                return Err(format!("measuring in a picture needs {n}: {form}"));
            }
        }
        let picture = full(Path::new(picture))?;
        let mut line = vec!["measure-ref".into(), words(&picture)];
        const NAMES: [&str; 7] = ["known", "points", "plane", "axes", "view", "origin", "seen"];
        pass(args, &NAMES, &mut line)?;
        let out = if angled { Some(self.folder(args, "camera")?) } else { None };
        if let Some(out) = &out {
            line.extend(["-o".into(), words(out)]);
        }
        let done = command(&line, Path::new(""))?;
        let plain = |t: String| ["camera", "pairs", "lens"].iter().chain(&NAMES).fold(t, |t, n| t.replace(&format!("--{n}"), n));
        if done.code != 0 {
            return Err(plain(done.why()));
        }
        if let Some(out) = out {
            let seen = reze_eyes::image::load(&out.join("overlay.png"))?.shrink(1280).0;
            let text = plain(done.out) + "The picture shows the axes (x red, y green, z blue), the known length (yellow) and what was measured (numbered)\n";
            return Ok(Answer { text, png: Some(crate::picture::encode(seen.px.as_flattened(), seen.w, seen.h)?) });
        }
        let mut img = reze_eyes::image::load(&picture)?;
        let text = format!("{}picture: {} x {} pixels; the lines show where the points are (yellow = known)\n", plain(done.out), img.w, img.h);
        let thick = (img.w.max(img.h) as f32 / 600.0).max(1.0);
        for (what, color) in [("plane", [80, 200, 90]), ("points", [230, 40, 200]), ("known", [255, 210, 0])] {
            for (n, one) in args[what].as_str().unwrap_or_default().split(';').enumerate() {
                let ends: Vec<_> = one.split([' ', '=']).filter_map(|w| reze_eyes::measure::point(w).ok()).collect();
                let closed = if what == "plane" { ends.first() } else { None };
                for (a, b) in ends.iter().zip(ends.iter().skip(1).chain(closed)) {
                    img.line(*a, *b, thick, color);
                }
                if let (true, [a, b, ..]) = (what == "points", &ends[..]) {
                    let mid = (*a + *b) / 2.0;
                    img.badge(mid.x, mid.y, n + 1, color);
                }
            }
        }
        let small = img.shrink(1280).0;
        Ok(Answer { text, png: Some(crate::picture::encode(small.px.as_flattened(), small.w, small.h)?) })
    }

    pub(crate) fn ship(&mut self, args: &Value, protected: &[PathBuf]) -> Result<Answer, String> {
        let profile = args["for"].as_str().ok_or("ship needs 'for': engine-a, engine-b, a profile's name or the path of a .toml")?;
        let glb = full(self.built_file()?)?;
        // built_file refreshed the scene. The GLB passed to the child has no script comments.
        let source = self.source.as_deref().ok_or("no script to ship")?;
        let measured = crate::expect::report(source, self.scene()?);
        let out = self.folder(args, "game")?;
        let mut line = vec!["ship".into(), "--mcp-files".into(), words(&glb), "--for".into(), profile.into(), "-o".into(), words(&out)];
        pass(args, &["kind", "name"], &mut line)?;
        // A scene with many imported textures can exceed command-line limits.
        // Include inputs discovered when built_file refreshed the selected model.
        let paths = protected.iter().chain(self.history.inputs())
            .map(|p| full(p)).collect::<Result<std::collections::BTreeSet<_>, _>>()?;
        let input = serde_json::to_vec(&paths).map_err(|e| format!("cannot protect build inputs: {e}"))?;
        line.push("--protect-stdin".into());
        let done = command_with_input(&line, Path::new(""), Some(input))?;
        // the files are there, but must not be taken for finished
        let head = match done.code {
            0 => "",
            1 => "NOT READY: a rule fails. The files were written.\n",
            _ => return Err(done.why()),
        };
        let (list, report) = done.out.split_once('\n').ok_or("ship did not list its files")?;
        let mut new: Vec<String> = serde_json::from_str(list).map_err(|e| format!("cannot read ship file list: {e}"))?;
        new.sort_unstable();
        let old = other_files(&out, &new);
        let notice = crate::expect::notice(measured.as_ref());
        let bare = format!("{}\n", crate::expect::notice(None));
        let profile = report.strip_prefix(&bare).unwrap_or(report);
        let mut text = format!("{head}{notice}\nshipped: {}\n{profile}files in {}: {}\n", self.what(), out.display(), new.join(", "));
        if !old.is_empty() {
            text += &format!("there from before, not part of this: {}\n", old.join(", "));
        }
        Ok(text.into())
    }

    /// `check` with `closer`: also what a careful eye finds, with a close-up of the worst.
    pub(crate) fn check_closer(&mut self) -> Result<Answer, String> {
        self.check_closer_report(false)
    }

    pub(crate) fn check_closer_all(&mut self) -> Result<Answer, String> {
        self.check_closer_report(true)
    }

    fn check_closer_report(&mut self, all: bool) -> Result<Answer, String> {
        let text = if all { self.check_all()? } else { self.check()? };
        let glb = full(self.built_file()?)?;
        self.protect_refreshed("check", &serde_json::json!({"closer": true}))?;
        let out = self.folder(&Value::Null, "look")?;
        let done = command(&["look-check".into(), words(&glb), "-o".into(), words(&out)], Path::new(""))?;
        // 3 = something serious was found, which is an answer
        if done.code != 0 && done.code != 3 {
            return Err(format!("{text}\nthe closer look failed: {}", done.why()));
        }
        let found: Value = fs::read(out.join("look.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let png = found["found"][0]["picture"].as_str().and_then(|p| fs::read(p).ok());
        Ok(Answer { text: format!("{text}closer look:\n{}", done.out), png })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variant_reports_skipped_checks_separately_from_a_passing_brief() {
        let row = serde_json::json!({
            "check_clean": false, "check_errors": 0, "check_warnings": 0,
            "not_checked": ["skin contacts", "hidden surface"], "brief": "1/1 expect pass"
        });
        let text = variant_checks(&row);
        assert!(text.contains("brief: 1/1 expect pass") && text.contains("not checked (2): skin contacts"));
        assert!(!text.contains("clean") && !text.contains("hidden surface"));
        assert_eq!(variant_checks(&Value::Null), "geometry: NOT CHECKED; brief: NOT CHECKED");
    }

    #[test]
    #[cfg(windows)]
    fn a_command_that_hangs_is_ended() {
        let start = Instant::now();
        let mut hang = Command::new("ping");
        hang.args(["-n", "30", "127.0.0.1"]);
        let e = run(&mut hang, Path::new(""), Duration::from_millis(300), None).err().expect("it was stopped");
        assert!(e.contains("stopped after"), "{e}");
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn comparison_views_keep_separate_revisions_and_drop_unused_copies() {
        let mut views = Comparisons::default();
        let query = |view: &str| Question::read(Path::new("out"), &["--view".into(), view.into()], "").unwrap();
        let first = views.snapshot(Path::new("Cargo.toml")).unwrap();
        let first_path = first.file.0.clone();
        views.record(query("front"), first, true);
        let same = views.snapshot(Path::new("Cargo.toml")).unwrap();
        assert_eq!(same.file.0, first_path);
        views.record(query("side"), same, false);
        let next = views.snapshot(Path::new("src/lib.rs")).unwrap();
        let next_path = next.file.0.clone();
        views.record(query("front"), next.clone(), false);
        assert_eq!(views.previous(&query("front")), Some(next_path.as_path()));
        assert_eq!(views.previous(&query("side")), Some(first_path.as_path()));
        assert!(Comparisons::default().previous(&query("front")).is_none());
        // A failed solve must not replace the usable side view.
        views.record(query("side"), next.clone(), true);
        assert_eq!(views.previous(&query("side")), Some(first_path.as_path()));
        for i in 0..VIEWS_KEPT - 1 {
            views.record(query(&i.to_string()), next.clone(), false);
        }
        assert_eq!(views.0.len(), VIEWS_KEPT);
        assert!(views.previous(&query("side")).is_none());
        assert!(!first_path.exists());
        fs::remove_file(&next_path).unwrap();
        assert!(views.previous(&query("front")).is_none());
    }

    #[test]
    fn comparison_question_tracks_file_contents_and_camera_options() {
        let views = Comparisons::default();
        let input = views.snapshot(Path::new("Cargo.toml")).unwrap();
        let path = &input.file.0;
        for option in ["--ref", "--mask", "--camera"] {
            let key = |lens: &str, outline: &str| {
                Question::read(Path::new("views"), &[option.into(), words(path), "--lens".into(), lens.into()], outline).unwrap()
            };
            fs::write(path, b"first").unwrap();
            let initial = key("auto", "");
            assert!(initial != key("drawing", ""));
            assert!(initial != key("auto", "0,0;10,0;10,10"));
            fs::write(path, b"other").unwrap();
            assert!(initial != key("auto", ""));
        }
    }

    #[test]
    fn shutdown_releases_current_and_retained_comparisons() {
        let mut server = Server::default();
        let record = |s: &mut Server, path: &str| {
            let query = Question::read(Path::new("out"), &[], "").unwrap();
            let revision = s.compared.snapshot(Path::new(path)).unwrap();
            let copy = revision.file.0.clone();
            s.compared.record(query, revision, false);
            copy
        };
        let root = record(&mut server, "Cargo.toml");
        let args = serde_json::json!({"model":"truck", "script":"show box(1m,1m,1m)"});
        let named = record(server.of("make", &args).unwrap(), "src/lib.rs");
        assert!(root.is_file() && named.is_file());
        server.clear_comparisons();
        assert!(!root.exists() && !named.exists());
    }

    #[test]
    fn lines_about_progress_are_left_out() {
        let err = "still working after 5 s: baking textures\nline 3: no such shape\nstill working after 10 s: baking textures\n";
        assert_eq!(said(err), "line 3: no such shape\n");
    }
}
