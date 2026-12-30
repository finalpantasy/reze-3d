//! The current script and its built scene, kept warm between calls.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use reze_protocol::{parse_wire_request, Response};
use reze_scene::{disk_cache, SceneStore};
use reze_script::Share;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;

use crate::history::{Export, History};
use crate::picture::{self, View};
use crate::publish::{protect_inputs, Failure, Follow};
use crate::several::output_key;
use crate::tools::Answer;
use crate::whose::{whose, Spot};

#[derive(Default)]
pub struct Server {
    pub(crate) source: Option<String>,
    pub(crate) settings: Vec<(String, String)>,
    pub(crate) out: Option<PathBuf>,
    /// Pixels of every texture, when `make` was given a size. Edits are drafts again.
    pub(crate) textures: Option<u64>,
    /// Where `use "file.rz"` looks: the script's folder, or the current one.
    pub(crate) dir: PathBuf,
    pub(crate) history: History,
    /// The last scene that built, which `look` and `measure` read.
    store: Option<SceneStore>,
    /// The request that built it, and the answer given.
    built: Option<Built>,
    /// Recent reference views and the model last judged for each.
    pub(crate) compared: crate::program::Comparisons,
    /// The models that go by a name.
    pub(crate) several: crate::several::Several,
}

struct Built {
    source: String,
    saved: Option<PathBuf>,
    dir: PathBuf,
    settings: Vec<(String, String)>,
    out: PathBuf,
    textures: Option<u64>,
    report: String,
    /// Failed and total script expectations in the report.
    expectations: Option<(usize, usize)>,
    /// None until looked for.
    problems: Option<Vec<String>>,
    /// Only a complete, clean pair of checks on the last export can be reused.
    clean: Option<CheckKey>,
    /// What `reze check` says: crossings, loose parts, joints.
    touching: TouchingReport,
    /// The fineness that kept the triangle target.
    detail: Option<f64>,
    warnings: Vec<String>,
    png: Option<Vec<u8>>,
    /// Compressed sheets only, scoped to this exact build.
    previews: Previews,
    shapes: crate::changes::Shapes,
}

#[derive(PartialEq)]
struct QuickView {
    views: String,
    part: Option<String>,
    clip: Option<String>,
    time: u64,
    size: u32,
}

impl QuickView {
    fn key(views: &str, part: Option<&str>, clip: Option<&str>, time: f64, size: u32) -> Option<Self> {
        if views.len() + part.map_or(0, str::len) + clip.map_or(0, str::len) > 1024 {
            return None;
        }
        Some(Self { views: views.into(), part: part.map(str::to_owned), clip: clip.map(str::to_owned), time: time.to_bits(), size })
    }
}

struct CachedPreview {
    key: QuickView,
    png: Vec<u8>,
    plain: Option<String>,
}

#[derive(Default)]
struct Previews(Vec<CachedPreview>);

impl Previews {
    const BYTES: usize = 2 * 1024 * 1024;
    const COUNT: usize = 6;

    fn remember(&mut self, key: QuickView, png: &[u8], plain: Option<&str>) {
        self.0.retain(|old| old.key != key);
        if png.len() > Self::BYTES || plain.is_some_and(|s| s.len() > 1024) {
            return;
        }
        while self.0.len() >= Self::COUNT || png.len() + self.0.iter().map(|p| p.png.len()).sum::<usize>() > Self::BYTES {
            self.0.remove(0);
        }
        self.0.push(CachedPreview { key, png: png.to_vec(), plain: plain.map(str::to_owned) });
    }

    fn find(&mut self, key: &QuickView, ready: impl FnOnce() -> Result<(), String>) -> Option<&CachedPreview> {
        let pos = self.0.iter().position(|p| &p.key == key)?;
        // Retry a failed driver on every request. Only the very same failure
        // permits reusing a CPU image, including its warning. Failed model
        // loads and draw errors still go through the renderer again.
        if let Some(why) = &self.0[pos].plain {
            if ready().err().map(picture::fallback).as_ref() != Some(why) {
                return None;
            }
        }
        self.0[pos..].rotate_left(1);
        self.0.last()
    }
}

impl Export {
    fn output_error(&self, why: impl std::fmt::Display) -> String {
        format!("Export '{}' is unavailable ({why}). Call make to rebuild it or choose another out.", self.out.display())
    }

    fn file_size(&self) -> Result<Option<u64>, String> {
        match fs::metadata(&self.out) {
            Ok(m) if m.is_file() => Ok(Some(m.len())),
            Ok(_) => Err(self.output_error("not a regular file")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(self.output_error(e)),
        }
    }

    // Stream warm exports; holding another copy can cost hundreds of MB.
    fn intact(&self) -> Result<bool, String> {
        if self.file_size()? != Some(self.len) {
            return Ok(false);
        }
        let actual = reze_files::fresh_digest(&self.out).map_err(|e| self.output_error(e))?;
        Ok(self.digest == actual)
    }

    fn verified_if_present(&self) -> Result<Option<&Path>, String> {
        if self.intact()? {
            Ok(Some(&self.out))
        } else if self.file_size()?.is_some() {
            Err(self.output_error("changed outside Reze"))
        } else {
            Ok(None)
        }
    }

    fn verified_file(&self) -> Result<&Path, String> {
        self.verified_if_present()?.ok_or_else(|| self.output_error("missing"))
    }

    /// For a caller about to draw, keep the verified bytes. An explicit make
    /// rebuilds on a mismatch; a read-only request reports it instead.
    fn matching_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        if self.file_size()? != Some(self.len) {
            return Ok(None);
        }
        let bytes = fs::read(&self.out).map_err(|e| self.output_error(e))?;
        Ok((reze_files::digest_bytes(&bytes) == self.digest).then_some(bytes))
    }

    fn verified_bytes(&self) -> Result<Vec<u8>, String> {
        self.matching_bytes()?.ok_or_else(|| {
            self.output_error(if self.out.exists() { "changed outside Reze" } else { "missing" })
        })
    }
}

impl picture::Preview for &Export {
    fn bytes(self) -> Result<Vec<u8>, String> { self.verified_bytes() }
    fn verify(self) -> Result<(), String> { self.verified_file().map(|_| ()) }
}

enum TouchingReport {
    /// Complete checks whose only messages describe detached geometry.
    Loose { key: CheckKey, found: Vec<String>, total: usize },
    Findings { found: Vec<String>, total: usize, allowed: Vec<String>, skipped: Vec<String> },
    NotChecked(String),
}

impl TouchingReport {
    fn text(&self, all: bool) -> String {
        match self {
            Self::Loose { found, .. } => listed_mode("crossing or loose", found, all),
            Self::Findings { found, allowed, skipped, .. } => {
                let mut text = listed_mode("crossing or loose", found, all);
                if !allowed.is_empty() {
                    text += &listed_mode("allowed contacts, not checked", allowed, all);
                }
                if !skipped.is_empty() {
                    text += &listed_mode("not checked", skipped, all);
                }
                text
            }
            Self::NotChecked(e) => format!("crossing or loose: not checked: {e}\n"),
        }
    }
}

impl Built {
    /// Keep every kind of finding visible. Full diagnostics remain available
    /// through check and in an ordinary rebuild of this same cached export.
    fn brief(&self, action: &str, reply: crate::Reply) -> String {
        let mut notes = Vec::new();
        if let Some((failed, total)) = self.expectations.filter(|(failed, _)| *failed > 0) {
            notes.push(format!("{failed}/{total} expectations failed"));
        }
        if !self.warnings.is_empty() {
            notes.push(format!("warnings {}", self.warnings.len()));
        }
        let mut touching = |total: usize| if total > 0 {
            notes.push(if reply == crate::Reply::Author {
                format!("{total} findings")
            } else {
                format!("crossing or loose {total}")
            });
        };
        match &self.touching {
            TouchingReport::Loose { total, .. } => touching(*total),
            TouchingReport::Findings { total, allowed, skipped, .. } => {
                touching(*total);
                if !allowed.is_empty() { notes.push(format!("allowed contacts not checked {}", allowed.len())); }
                if !skipped.is_empty() { notes.push(format!("not checked {}", skipped.len())); }
            }
            TouchingReport::NotChecked(_) => notes.push("crossing or loose not checked".into()),
        }
        match &self.problems {
            Some(items) if !items.is_empty() => notes.push(format!("problems {}", items.len())),
            Some(_) => (),
            None => notes.push("problems not checked".into()),
        }
        if reply == crate::Reply::Author {
            let status = if action == "unchanged" { "unchanged" } else { "ok" };
            return if notes.is_empty() { status.into() } else { format!("{status}; {}", notes.join("; ")) };
        }
        let mut text = format!("{action} {}", self.out.display());
        if !notes.is_empty() {
            text += &format!("; {}; call check", notes.join("; "));
        }
        text.push('\n');
        text
    }
}

fn settings_of(v: &Value) -> Result<Vec<(String, String)>, String> {
    match v {
        Value::Null => Ok(Vec::new()),
        Value::Object(m) => Ok(m
            .iter()
            .map(|(k, v)| {
                let v = v.as_str().map_or_else(|| v.to_string(), str::to_string);
                (k.clone(), v)
            })
            .collect()),
        _ => Err("set must be an object such as {\"height\": \"1.2m\"}".into()),
    }
}

/// Triangles up to which `make` also looks for problems in the file. On a truck of 518,000 that is lost in
/// the time of the build.
const CHECKED_BY_MAKE: usize = 2_000_000;

/// Bytes from which `make` says how to get a smaller file.
const BIG: u64 = 20_000_000;

/// What the engine finds wrong with the written file. The one place to plug in a better checker.
fn problems(glb: &[u8]) -> Vec<String> {
    let receipt = reze_qa::verify_glb_without_uv(glb);
    let mut out: Vec<String> = Vec::new();
    for f in receipt.findings {
        let quiet = matches!(f.severity, reze_qa::Severity::Info) || f.code == "NO_INTENT_SPEC"
            // the validator does not read shape key tracks, which are plain glTF
            || (f.code == "ANIM_UNSUPPORTED_PATH" && f.message.contains("'weights'"));
        if !quiet {
            out.push(format!("{} {}: {}", f.code, f.subject, f.message));
        }
    }
    out
}

/// The default check options never change during an MCP session. Keep the same
/// geometry, motion and shading inputs as CLI make, including the entire binary
/// chunk. A pair of hashes avoids copying the embedded images into another GLB.
#[derive(Clone, Copy, PartialEq, Eq)]
struct CheckKey {
    header: reze_files::Digest,
    binary: reze_files::Digest,
}

impl CheckKey {
    fn of(glb: &[u8]) -> Option<Self> {
        let (header, binary) = reze_check::check_inputs(glb)?;
        Some(Self {
            header: reze_files::digest_bytes(&serde_json::to_vec(&header).ok()?),
            binary: reze_files::digest_bytes(binary),
        })
    }
}

/// Repainted exports can have the same check inputs. QA reads material names
/// for diagnostics and the contact checker can quote source lines. Never replay
/// those messages, incomplete checks, exceptions or permissions from a prior edit.
fn verify(
    glb: &[u8],
    triangles: usize,
    previous: Option<&Built>,
    named: &dyn Fn(&mut [reze_check::Finding]),
) -> (TouchingReport, Option<Vec<String>>, Option<CheckKey>) {
    let check_qa = triangles <= CHECKED_BY_MAKE;
    let key = if check_qa { CheckKey::of(glb) } else { None };
    if let (Some( key), Some(previous)) = ( key, previous) {
        if previous.clean == Some(key) {
            let clean = TouchingReport::Findings { found: vec![], total: 0, allowed: vec![], skipped: vec![] };
            return (clean, Some(vec![]), Some( key));
        }
        if let TouchingReport::Loose { key: saved, found, total } = &previous.touching {
            if *saved == key {
                return (TouchingReport::Loose { key, found: found.clone(), total: *total }, Some(vec![]), None);
            }
        }
    }
    let qa = check_qa.then(|| problems(glb));
    let report = match reze_check::check_counted(glb, &Default::default()) {
        Ok((mut r, total)) => {
            named(&mut r.findings);
            // Loose warnings depend only on geometry and node names in CheckKey.
            // They never receive source lines from name_cuts. Keep the warnings,
            // including the checker's count of additional loose pieces.
            if let Some(key) = key.filter(|_| qa.as_ref().is_some_and(Vec::is_empty)
                && r.allowed.is_empty() && r.skipped.is_empty() && r.depths.is_empty()
                && !r.findings.is_empty()
                && r.findings.iter().all(|f| f.warning && f.kind == "loose" && f.clip.is_none()))
            {
                let found = r.findings.iter().map(reze_check::Finding::text).collect();
                return (TouchingReport::Loose { key, found, total }, qa, None);
            }
            // The checker's findings carry their own severity. Don't parse its
            // display text (which capitalizes ERROR and limits the shown list).
            // Show errors first, then what is not proven, so the compact MCP list cannot hide them behind warnings.
            r.findings.sort_by_key(|f| (f.warning, f.kind != "unproven"));
            let found: Vec<String> = r.findings.iter()
                .map(|f| f.text())
                .collect();
            TouchingReport::Findings { found, total, allowed: r.allowed, skipped: r.skipped }
        }
        Err(e) => TouchingReport::NotChecked(e),
    };
    let clean = matches!(&report, TouchingReport::Findings { found, allowed, skipped, .. }
        if found.is_empty() && allowed.is_empty() && skipped.is_empty())
        && qa.as_ref().is_some_and(Vec::is_empty);
    (report, qa, key.filter(|_| clean))
}

/// Surfaces of the written file that lie in the same place and flicker as the camera moves.
/// `whose` names what in the script made the faces at some spots.
fn flicker(glb: &[u8], whose: &dyn Fn(&[Spot], f32) -> Vec<Vec<String>>, all: bool) -> String {
    let m = match reze_eyes::scene::from_bytes(glb) {
        Ok(m) => m,
        Err(e) => return format!("flicker: not checked: {e}\n"),
    };
    let mut found = reze_eyes::look::same_place(&m);
    found.retain(|i| i.weight >= reze_eyes::look::SERIOUS);
    if found.is_empty() {
        return listed_mode("flicker", &[], all);
    }
    // Keep the same bound on expensive source attribution for every page.
    let omitted = found.len().saturating_sub(200);
    found.truncate(200);
    let of = |p: u32| {
        let p = &m.pieces[p as usize];
        (m.parts[p.part as usize].name.clone(), m.mats[p.mat as usize].name.clone())
    };
    let spots: Vec<Spot> = found.iter().map(|i| Spot { at: i.at, dir: i.dir, of: i.pieces.iter().map(|p| of(*p)).collect() }).collect();
    // the same two pieces, or the same part where no line is known, are one thing to mend
    let mut lines: Vec<(String, String, usize)> = Vec::new();
    for (i, names) in found.into_iter().zip(whose(&spots, (m.size * 2e-4).max(2e-4))) {
        let key = if names.is_empty() { i.part } else { names.join(" and ") };
        match lines.iter_mut().find(|l| l.0 == key) {
            Some(l) => l.2 += 1,
            None => {
                let text = match &names[..] {
                    [] => i.text,
                    [one] => format!("both in {one}: {}", i.text),
                    _ => format!("{key}: {}", i.text),
                };
                lines.push((key, text, 0));
            }
        }
    }
    let lines: Vec<String> = lines.into_iter().map(|(_, t, n)| if n > 0 { format!("{t}; and {n} more like it") } else { t }).collect();
    let mut text = listed_mode("flicker", &lines, all);
    if all && omitted > 0 {
        text += &format!("  {omitted} additional flicker spots beyond the first 200 were not traced\n");
    }
    text + "  move one of the two 2 mm, or cut it away where the other one is\n"
}

fn listed(title: &str, items: &[String]) -> String {
    listed_limit(title, items, 8)
}

fn listed_all(title: &str, items: &[String]) -> String {
    listed_limit(title, items, items.len())
}

fn listed_mode(title: &str, items: &[String], all: bool) -> String {
    if all { listed_all(title, items) } else { listed(title, items) }
}

fn listed_limit(title: &str, items: &[String], limit: usize) -> String {
    if items.is_empty() {
        return format!("{title}: none\n");
    }
    let mut text = format!("{title} ({}):\n", items.len());
    for i in items.iter().take(limit) {
        text += &format!("  {i}\n");
    }
    if items.len() > limit {
        text += &format!("  ... and {} more\n", items.len() - limit);
    }
    text
}

/// The script line that made the mesh or node `id`, for errors the engine raises while building.
fn line_of(source: &str, id: &str) -> String {
    let all = reze_script::split::statements(source);
    let part = all
        .iter()
        .find(|s| s.kind == "part" && id.starts_with(&format!("{}_", s.name)))
        .or_else(|| all.iter().find(|s| s.kind == "show"));
    part.map_or_else(String::new, |s| {
        let text = source.lines().nth(s.line - 1).unwrap_or_default().trim();
        format!("line {}: {text}\n", s.line)
    })
}

/// True when a `use` line of `source` names a file on disk rather than a built-in.
fn reads_files(source: &str, dir: &Path) -> bool {
    reze_script::split::statements(source)
        .iter()
        .filter(|s| s.kind == "use")
        .filter_map(|s| source[s.start..s.end].split('"').nth(1))
        .any(|p| dir.join(p).is_file() || dir.join(format!("{p}.rz")).is_file())
}

/// The active cache and file log are process-wide. Hold the same guard from
/// before installing the pack through closing it, including on early errors.
struct Cache<'a> {
    _exclusive: std::sync::MutexGuard<'static, ()>,
    /// While set, the file log is on: a build that fails leaves what it read here.
    failed: Option<&'a mut reze_files::Read>,
}

impl<'a> Cache<'a> {
    fn exclusive() -> std::sync::MutexGuard<'static, ()> {
        static ACTIVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn open(dir: &Path) -> Self {
        let exclusive = Self::exclusive();
        let script = dir.join("mcp-session.rz");
        disk_cache::set(disk_cache::default_folder().and_then(|f| disk_cache::DiskCache::open(&f, &script, Default::default())));
        Self { _exclusive: exclusive, failed: None }
    }

    fn for_build(dir: &Path, failed: &'a mut reze_files::Read) -> Self {
        let mut cache = Self::open(dir);
        reze_files::start_log();
        cache.failed = Some(failed);
        cache
    }

    fn finish(mut self) -> reze_files::Read {
        self.failed = None;
        reze_files::take_log()
    }
}

impl Drop for Cache<'_> {
    fn drop(&mut self) {
        if let Some(failed) = self.failed.as_mut() {
            failed.extend(reze_files::take_log());
        }
        // a thread of the shared pool works for other builds next
        if rayon::current_thread_index().is_some() {
            reze_files::help_any();
        }
        disk_cache::set(None);
    }
}

impl Server {
    /// Lets go of the built scene; the script stays.
    pub(crate) fn cool(&mut self) {
        (self.store, self.built) = (None, None);
    }

    /// A read-only request may need to rebuild a cold or stale scene.
    /// Check the previous export first so this cannot overwrite a replacement.
    fn verify_previous(&self) -> Result<(), String> {
        // A failed make can leave a valid, editable script pointed at a
        // different file. Reads cannot publish to a destination we never built.
        let out = self.out_path();
        let previous = self.history.export.as_ref().filter(|e| e.out == out)
            .ok_or_else(|| format!("No current export at '{}'. Call make to build it.", out.display()))?;
        previous.verified_file()?;
        Ok(())
    }

    /// Builds a script again whose scene was let go.
    pub(crate) fn warm(&mut self) -> Result<(), String> {
        if self.store.is_none() && self.history.any() {
            self.verify_previous()?;
            self.build(false)?;
        }
        Ok(())
    }

    pub(crate) fn built_shapes(&self) -> Option<&crate::changes::Shapes> {
        self.built.as_ref().map(|b| &b.shapes)
    }

    pub(crate) fn scene(&self) -> Result<&SceneStore, String> {
        self.store.as_ref().ok_or_else(|| "nothing is built yet; call make with a script".into())
    }

    #[cfg(test)]
    pub(crate) fn make(&mut self, args: &Value) -> Result<Answer, String> {
        self.make_with(args, crate::Reply::Full)
    }

    pub(crate) fn make_with(&mut self, args: &Value, reply: crate::Reply) -> Result<Answer, String> {
        let mut previous = None;
        let mut result = self.try_make(args, &mut previous, reply);
        // This applies to named replacements and same-output drafts too,
        // even though neither takes an automatic backup.
        if result.is_err() && (args["script"].is_string() || args["file"].is_string()) && !self.current_was_kept() {
            self.history.live = None;
        }
        if let Some(old) = previous {
            if self.out == old.out {
                // A failed save rolled the source and output back together.
                self.compared = old.compared;
            } else if result.is_err() && !self.current_was_kept()
                && self.built.as_ref().is_some_and(|b| b.out == self.out_path())
            {
                // On servers that publish a followed file in keep(), the GLB
                // could finish before the script write failed. Discard that scene.
                self.cool();
                self.restore_previous(old);
            } else {
                let note = self.retain_previous(old, result.is_ok(), reply.short());
                match &mut result {
                    Ok(answer) => answer.text += &note,
                    Err(error) => {
                        error.push('\n');
                        error.push_str(note.trim_end());
                    }
                }
            }
        }
        result
    }

    /// An explicit destination change can use the exact bytes already checked
    /// by make. Keep the ordinary build for any source, parameter, save,
    /// texture, preview or packing request.
    fn republish(&mut self, args: &Value, reply: crate::Reply) -> Result<Option<Answer>, String> {
        let Some(name) = args["out"].as_str() else { return Ok(None) };
        if args["picture"].as_bool().unwrap_or(!reply.short())
            || !args.as_object().is_some_and(|m| m.keys().all(|k| matches!(k.as_str(), "out" | "picture" | "model")))
            || self.history.live.is_some() || self.textures.is_some() || !self.current_was_kept()
        {
            return Ok(None);
        }
        let out = PathBuf::from(name);
        let current = self.out_path();
        let Some(b) = self.built.as_mut() else { return Ok(None) };
        if b.out == out || b.out != current || b.saved.is_some() || b.textures.is_some()
            || Some(&b.source) != self.source.as_ref() || b.settings != self.settings || b.dir != self.dir
            || !out.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("glb"))
            || reze_export::reject_usd_glb_target(&out).is_err()
            || reads_files(&b.source, &b.dir) || !reze_files::unchanged(&self.history.reads)
        {
            return Ok(None);
        }
        protect_inputs(self.history.inputs().map(PathBuf::as_path), &out, None, None)?;
        let Some(export) = self.history.export.as_mut().filter(|e| e.out == b.out) else { return Ok(None) };
        let Some(tail) = b.report.strip_prefix(b.out.to_string_lossy().as_ref()) else { return Ok(None) };
        let Ok(Some(bytes)) = export.matching_bytes() else { return Ok(None) };
        let report = format!("{}{tail}", out.display());
        folder_for(&out)?;
        reze_files::write(&out, bytes).map_err(|e| Failure::Save(format!("'{}': {e}", out.display())))?;

        // Publish first. On failure the scene, current path and undo stack
        // still describe the previous successful output.
        b.report = report;
        b.out = out.clone();
        let formatted = || format!("reused export\n{}changed: no part's geometry", b.report);
        let text = if reply.short() { b.brief("wrote", reply) } else { formatted() };
        export.out = out.clone();
        self.out = Some(out);
        self.history.draft_inputs.clear();
        self.keep()?;
        self.claim_output();
        Ok(Some(Answer::from(text)))
    }

    fn try_make(&mut self, args: &Value, previous: &mut Option<Server>, reply: crate::Reply) -> Result<Answer, String> {
        if let Some(answer) = self.republish(args, reply)? { return Ok(answer); }
        let file = args["file"].as_str();
        let source = match (args["script"].as_str(), file) {
            (Some(s), _) => Some(s.to_string()),
            (None, Some(f)) => {
                Some(fs::read_to_string(f).map_err(|e| format!("can't read '{f}': {e}"))?)
            }
            (None, None) => None,
        };
        let settings = settings_of(&args["set"])?;
        let textures = match args["textures"].as_str() {
            None => None,
            Some("512") => Some(512),
            Some("1k") => Some(1024),
            Some("2k") => Some(2048),
            Some("4k") => Some(4096),
            Some("8k") => Some(8192),
            Some(v) => return Err(format!("textures is 512, 1k, 2k, 4k or 8k, not '{v}'")),
        };
        let small = args["small"].as_str().map(PathBuf::from);
        let had_new_source = source.is_some();
        let prev_settings = self.settings.clone();
        let prev_out = self.out.clone();
        let prev_live = self.history.live.clone();
        // A script that fails to compile stays editable. On a save failure
        // restore the working script before rearming its previous destination.
        let mut prior = None;
        if let Some(s) = source {
            let to = args["out"].as_str().map(PathBuf::from).or_else(|| file.map(|f| PathBuf::from(f).with_extension("glb")));
            // without a file it goes to the temporary folder, and the one before is replaced all the same
            *previous = self.stage_previous(&to.unwrap_or_default());
            // a new script starts with its own parameters and file name
            self.out = file.map(|f| PathBuf::from(f).with_extension("glb"));
            prior = Some((self.source.take(), std::mem::take(&mut self.dir), self.history.template.take()));
            self.history.template = file.map(PathBuf::from);
            self.dir = file.and_then(|f| Some(PathBuf::from(f).parent()?.into())).unwrap_or_default();
            self.source = Some(s);
            self.settings = settings;
            self.history.live = None;
        } else if args["replace_set"].as_bool().unwrap_or(false) {
            self.settings = settings;
        } else {
            for (k, v) in settings {
                self.settings.retain(|(n, _)| *n != k);
                self.settings.push((k, v));
            }
        }
        if let Some(o) = args["out"].as_str() {
            self.out = Some(o.into());
        }
        if self.source.is_none() {
            self.settings = prev_settings;
            self.out = prev_out;
            self.history.live = prev_live;
            return Err("make needs 'script' (.rz text) or 'file'".into());
        }
        if let Some(p) = args["save"].as_str() {
            self.history.live = Some(p.into());
        }
        // make(file: F, save: F) reloads an outside edit: what was read is what gets replaced.
        self.history.reloaded = file.zip(args["save"].as_str())
            .filter(|(f, s)| args["script"].is_null() && output_key(Path::new(f)) == output_key(Path::new(s)))
            .and(self.source.as_deref())
            .map(|read| reze_files::digest_bytes(read.as_bytes()));
        let prev_textures = std::mem::replace(&mut self.textures, textures);
        // a new folder is made at once: found out only when writing, the whole build was for nothing
        let ready = [Some(self.out_path()), small.clone()].iter().flatten().try_for_each(|p| folder_for(p));
        let ready = ready.map_err(|e| if self.history.live.is_some() { Failure::Save(e) } else { Failure::Build(e) });
        let prev_inputs = std::mem::take(&mut self.history.draft_inputs);
        let built = ready.and_then(|()| self.build_with_small(args["picture"].as_bool().unwrap_or(!reply.short()), small.as_deref(), reply));
        self.history.reloaded = None;
        match built {
            Ok(answer) => Ok(answer),
            Err(e) => {
                // Never leave a broken `save` target armed or poison an existing script's `set` parameters.
                if !had_new_source || matches!(&e, Failure::Save(_) | Failure::Input(_)) {
                    self.history.live = prev_live;
                    let changed_settings = self.settings != prev_settings;
                    if let Some((source, dir, template)) = prior {
                        self.history.template = template;
                        self.source = source;
                        self.dir = dir;
                    }
                    self.settings = prev_settings;
                    self.out = prev_out;
                    self.textures = prev_textures;
                    if had_new_source || (changed_settings && self.current_was_kept()) {
                        self.history.draft_inputs = prev_inputs;
                    } else {
                        // A retry may reach new imports even if its settings
                        // are rolled back and the same broken draft stays.
                        self.history.draft_inputs.extend(prev_inputs);
                    }
                } else {
                    // The broken replacement stays editable. Fixing it must
                    // not write to a previous model's followed script.
                    self.history.live = None;
                }
                Err(e.into())
            }
        }
    }

    /// The written file of the current script. A script that does not build has none.
    pub(crate) fn built_file(&mut self) -> Result<&Path, String> {
        let source = self.source.clone().ok_or("nothing is built yet; call make with a script")?;
        self.verify_previous()?;
        let current = self.built.as_ref().filter(|b| b.out == self.out_path());
        let now = current.is_some_and(|b| b.source == source && b.settings == self.settings
            && b.textures == self.textures && reze_files::unchanged(&self.history.reads));
        if !now {
            self.build(false)?;
        }
        self.built.as_ref().map(|b| b.out.as_path()).ok_or_else(|| "nothing is built yet".into())
    }

    /// The built model in a line: its file, size and parts.
    pub(crate) fn what(&self) -> String {
        self.built.as_ref().map_or_else(String::new, |b| b.report.lines().take(3).collect::<Vec<_>>().join("; "))
    }

    pub(crate) fn out_path(&self) -> PathBuf {
        self.out.clone().unwrap_or_else(|| self.default_out(&self.several.name))
    }

    pub(crate) fn build(&mut self, want_picture: bool) -> Result<Answer, Failure> {
        self.build_with_small(want_picture, None, crate::Reply::Full)
    }

    pub(crate) fn build_with_small(&mut self, want_picture: bool, small: Option<&Path>, reply: crate::Reply) -> Result<Answer, Failure> {
        let mut files = reze_files::Read::new();
        let answer = self.build_once(want_picture, small, &mut files, reply).inspect_err(|_| {
            // Only reserve existing imports. Artists may still need to
            // create missing files before retrying this draft.
            self.history.draft_inputs.extend(files.into_iter().filter_map(|(path, digest)| digest.map(|_| path)));
        })?;
        self.history.draft_inputs.clear();
        self.keep()?;
        self.claim_output();
        Ok(answer)
    }

    fn build_once(&mut self, want_picture: bool, small: Option<&Path>, files: &mut reze_files::Read, reply: crate::Reply) -> Result<Answer, Failure> {
        let start = Instant::now();
        let mut source = self.source.clone().unwrap_or_default();
        let out = self.out_path();
        // Always tell the client where an automatically named file went.
        let reply = if self.out.is_none() && reply == crate::Reply::Author { crate::Reply::Compact } else { reply };
        // An explicit save can follow the input script. A binary destination
        // must never replace it, including on a warm build, edit or undo.
        // The followed save file counts too: it is protected by file identity.
        protect_inputs(self.history.template.iter().chain(&self.history.live).map(PathBuf::as_path), &out, None, small)?;
        // a file an earlier build read holds something else now, or is gone
        let stale = self.built.is_some() && !reze_files::unchanged(&self.history.reads);
        if let Some(b) = self.built.as_mut().filter(|_| !stale) {
            let same = b.source == source && b.settings == self.settings && b.textures == self.textures && b.out == out
                && b.dir == self.dir && b.saved == self.history.live
                && b.saved.as_ref().is_none_or(|p| fs::read_to_string(p).ok().as_deref() == Some(source.as_str()));
            // a script that reads other .rz files is compiled again: they may have changed on disk
            if same && !reads_files(&source, &self.dir) {
                protect_inputs(self.history.reads.keys().map(PathBuf::as_path), &out, self.history.live.as_deref(), small)?;
                let current = match &self.history.export {
                    Some(export) if want_picture && b.png.is_none() => match export.matching_bytes()? {
                        Some(bytes) => {
                            b.png = self.store.as_ref().map(|s| picture::overview(s, bytes)).transpose()?;
                            true
                        }
                        None => false,
                    },
                    Some(export) => export.intact()?,
                    None => false,
                };
                if current {
                    let mut text = if reply.short() { b.brief("unchanged", reply) } else { format!("unchanged, {:.1} ms\n{}", ms(start), b.report) };
                    if let Some(small) = small {
                        let out_file = reze_files::Out::new(small).map_err(|e| Failure::Save(format!("'{}': {e}", small.display())))?;
                        let staged = crate::program::stage_small(&out, &out, small, out_file).map_err(Failure::Save)?;
                        text += &staged.commit().map_err(Failure::Save)?;
                    }
                    return Ok(Answer { text, png: if want_picture { b.png.clone() } else { None } });
                }
            }
        }
        // shapes and textures of earlier runs, kept on disk as `reze make` keeps them
        let cache = Cache::for_build(&self.dir, files);
        let mut made = reze_script::compile_shared_in(&source, &self.settings, &self.dir, Share::Auto, false)?;
        if let Some(m) = made.models.first() {
            return Err(format!("line {}: a scene with model(..) is written by the command reze make SCENE.rz -o SCENE.glb and drawn by reze film SCENE.rz, not by this tool", m.line).into());
        }
        // Keep the in-memory script, excerpts, edits and undo on the same
        // verified source. An edit must not be masked by a previous override.
        let pair = if let Some(save) = &self.history.live {
            let given = (&self.settings[..], &*self.dir, (Share::Auto, false, false));
            source = reze_script::materialize(&source, given, save, &made).map_err(Failure::Save)?;
            Some(Follow::prepare(&out, save, &source, self.history.followed_revision())?)
        } else {
            None
        };
        let settings = if pair.is_some() { &[][..] } else { &self.settings[..] };
        // Imports may be discovered while building geometry. Always export to
        // a sibling temporary file until the complete read log is available.
        let model = reze_files::Out::new(&out).map_err(|e| Failure::Save(format!("'{}': {e}", out.display())))?;
        let small_out = small.map(|p| reze_files::Out::new(p).map_err(|e| Failure::Save(format!("'{}': {e}", p.display())))).transpose()?;
        let artifact = model.path().to_path_buf();
        let mut store = SceneStore::new();
        // what is warm in memory may come from the files as they were
        store.keep_warm(self.store.as_mut().filter(|_| !stale));
        if let Some(target) = made.max_triangles {
            let given = (settings, &*self.dir, (Share::Auto, false, false));
            made = reze_script::budget::fit(&source, given, made, target, |c| {
                let mut next = SceneStore::new();
                next.keep_warm(Some(&mut store));
                // paint never changes the number of triangles, so it is not laid on for a try
                let mut commands = c.commands.clone();
                reze_scene::bare::bare(&mut commands);
                let built = apply(&mut next, &source, &commands, &c.known).is_ok();
                let n = next.stats().total_triangles as usize;
                store = next;
                built.then_some(n)
            });
            let mut next = SceneStore::new();
            next.keep_warm(Some(&mut store));
            store = next;
            store.state.triangle_limit = Some(target);
        }
        if let Some(px) = self.textures {
            reze_tex::set_texture_size(&mut made.commands, px);
        }
        let detail = made.detail;
        let lights = made.commands.iter().filter(|c| c["op"] == "attach_light").count();
        let done = run(&mut store, &source, made, &out, &artifact);
        let (warnings, glb) = match done {
            Ok(w) => w,
            Err(e) => {
                // the last good scene stays, with the caches back
                match &mut self.store {
                    Some(old) => old.keep_warm(Some(&mut store)),
                    None => self.store = None,
                }
                return Err(e.into());
            }
        };
        let (built, reused) = store.shape_counts();
        let stats = store.stats();
        let previous = self.built.as_ref().filter(|_| !stale);
        let (touching, found, clean) = verify(&glb, stats.total_triangles as usize, previous, &|f| {
            crate::whose::name_cuts(&source, (settings, &self.dir, (Share::Off, false, false)), detail, f)
        });
        let touching_text = touching.text(false);
        let digest = reze_files::digest_bytes(&glb);
        let size_bytes = glb.len() as u64;
        let png = if want_picture {
            Some(picture::overview(&store, glb)?)
        } else {
            drop(glb);
            None
        };
        // Expectations can ask for surface distances. A normal build only
        // needs the size, names and edit signatures of the indexed geometry.
        let (shapes, measured) = if crate::expect::has_expectations(&source) {
            let parts = crate::measure::parts(&store);
            (crate::changes::shapes_from_parts(&parts), crate::expect::report_parts(&source, &parts))
        } else {
            (crate::changes::shapes(&store), None)
        };
        let (size, names) = crate::measure::shape_summary(&shapes);
        let expectations = measured.as_ref().map(|r| (r.failed, r.total));
        let measured = measured.map_or_else(String::new, |e| format!("{}\n", e.text));
        let report = format!(
            "{} ({} kB)\nsize x y z: {size} m\ntriangles: {}; parts: {}{}{}{}\n{measured}{}{}{}{}",
            out.display(),
            size_bytes.div_ceil(1024),
            stats.total_triangles,
            names,
            if stats.clips > 0 {
                let clips: Vec<&str> = store.state.clips.values().map(|c| c.id.as_str()).collect();
                format!("; clips: {}", clips.join(", "))
            } else {
                String::new()
            },
            if lights > 0 { format!("; lights: {lights}") } else { String::new() },
            self.textures.map_or_else(String::new, |px| if px < 1024 { format!("; textures: {px}") } else { format!("; textures: {}k", px / 1024) }),
            if size_bytes > BIG {
                format!("big file ({} MB), nearly always the textures: when done, make with small writes a packed copy to hand over\n", size_bytes / 1_000_000)
            } else {
                String::new()
            },
            listed("warnings", &warnings),
            &touching_text,
            match &found {
                Some(f) => listed("problems", f),
                None => "problems: not checked on a model this big; call check\n".into(),
            },
        );
        let mut text = String::new();
        if !reply.short() {
            text = format!("built in {:.0} ms ({built} shapes made, {reused} reused)\n{report}", ms(start));
            // against another model altogether there is nothing to say
            if let Some(b) = self.built.as_ref().filter(|b| b.shapes.keys().any(|n| shapes.contains_key(n))) {
                text = format!("{text}{}{}", if text.ends_with('\n') { "" } else { "\n" }, crate::changes::between(&b.shapes, &shapes));
            }
        }
        let read = cache.finish();
        *files = read;
        if let Ok(path) = std::path::absolute(&artifact) {
            files.remove(&path);
        }
        if let Err(e) = protect_inputs(files.keys().map(PathBuf::as_path), &out, self.history.live.as_deref(), small) {
            if let Some(old) = self.store.as_mut().filter(|_| !stale) {
                old.keep_warm(Some(&mut store));
            }
            return Err(e);
        }
        let staged_small = match (small, small_out) {
            (Some(small), Some(out_file)) => match crate::program::stage_small(&artifact, &out, small, out_file) {
                Ok(staged) => Some(staged),
                Err(e) => {
                    if let Some(old) = self.store.as_mut().filter(|_| !stale) {
                        old.keep_warm(Some(&mut store));
                    }
                    return Err(Failure::Save(e));
                }
            },
            _ => None,
        };
        let committed = if let Some(pair) = pair {
            pair.commit(model).map(|()| true)
        } else {
            model.done().map(|()| false).map_err(|e| Failure::Save(format!("'{}': {e}", out.display())))
        };
        let clear_settings = match committed {
            Ok(clear) => clear,
            Err(e) => {
                if let Some(old) = self.store.as_mut().filter(|_| !stale) {
                    old.keep_warm(Some(&mut store));
                }
                return Err(e);
            }
        };
        if let Some(staged_small) = staged_small {
            text += &staged_small.commit().map_err(Failure::Save)?;
        }
        if clear_settings {
            self.source = Some(source.clone());
            self.settings.clear();
        }
        self.store = Some(store);
        self.history.reads = std::mem::take(files);
        let built = Built {
            shapes,
            source,
            saved: self.history.live.clone(),
            dir: self.dir.clone(),
            settings: self.settings.clone(),
            out: out.clone(),
            textures: self.textures,
            report,
            expectations,
            problems: found,
            clean,
            touching,
            detail,
            warnings,
            png: png.clone(),
            previews: Previews::default(),
        };
        if reply.short() { text = built.brief("wrote", reply); }
        self.built = Some(built);
        self.history.export = Some(Export { out, digest, len: size_bytes });
        Ok(Answer { text, png })
    }

    pub(crate) fn check(&mut self) -> Result<String, String> {
        self.check_report(false)
    }

    pub(crate) fn check_all(&mut self) -> Result<String, String> {
        self.check_report(true)
    }

    fn check_report(&mut self, all: bool) -> Result<String, String> {
        let source = self.source.clone().ok_or("nothing to check yet; call make with a script")?;
        // the shapes `make` left on disk
        let cache = Cache::open(&self.dir);
        match &self.built {
            Some(b) if b.out == self.out_path() && b.source == source && b.settings == self.settings && b.textures == self.textures && reze_files::unchanged(&self.history.reads) => {
                // read once: the marks name what flickers; only a script with mistakes is read again, to list them
                let commands = reze_script::marked(&source, (&self.settings, &self.dir, (Share::Off, false, false)), b.detail);
                if commands.is_empty() {
                    reze_script::compile_in(&source, &self.settings, &self.dir)?;
                }
                let glb = self.history.export.as_ref().ok_or("nothing exported yet; call make")?.verified_bytes()?;
                let found = b.problems.clone().unwrap_or_else(|| problems(&glb));
                let measured = self.store.as_ref().and_then(|s| crate::expect::report(&source, s)).map_or_else(String::new, |e| format!("{}\n", e.text));
                let text = measured
                    + &listed_mode("warnings", &b.warnings, all)
                    + &b.touching.text(all)
                    + &flicker(&glb, &|s, near| whose(&source, &commands, &self.dir, s, near), all)
                    + &listed_mode("problems", &found, all);
                if let Some(b) = &mut self.built {
                    b.problems = Some(found);
                }
                Ok(text)
            }
            _ => {
                reze_script::compile_in(&source, &self.settings, &self.dir)?;
                // The rebuild and the refreshed report each open their own pack.
                // Release this probe's process guard and file lock first.
                drop(cache);
                self.verify_previous()?;
                self.build(false)?;
                self.check_report(all)
            }
        }
    }

    pub(crate) fn look(&mut self, args: &Value) -> Result<Answer, String> {
        self.protect_refreshed("look", args)?;
        let store = self.scene()?;
        let list = args["views"].as_str().unwrap_or("iso");
        let mut views = list.split(',').map(View::parse).collect::<Result<Vec<_>, _>>()?;
        if views.len() > 6 {
            return Err("look takes up to 6 views at a time".into());
        }
        let size = args["size"].as_u64().unwrap_or(if views.len() == 1 { 640 } else { 400 });
        let size = size.clamp(128, 1280) as u32;
        let clip = args["clip"].as_str();
        let time = args["time"].as_f64().unwrap_or(0.0);
        if let Some(c) = clip {
            if !store.state.clips.values().any(|d| d.id == c) {
                let have: Vec<&str> = store.state.clips.values().map(|d| d.id.as_str()).collect();
                return Err(format!("there is no clip '{c}' (have: {})", have.join(", ")));
            }
        }
        // the file of the model shown: after a script that failed, still the last good one
        // Quick views can pack the warm scene in memory when its GLB is missing.
        // Never draw an external replacement. Film still needs a verified file.
        let export = self.history.export.as_ref();
        let file = match export {
            Some(e) if e.file_size()?.is_some() => Some(e),
            _ => None,
        };
        let missing = export.filter(|_| file.is_none()).map(|e| e.output_error("missing"));
        let light = args["light"].as_str().unwrap_or("quick");
        let key = if light == "quick" && file.is_some() {
            QuickView::key(list, args["part"].as_str(), clip, time, size)
        } else {
            None
        };
        if let (Some(export), Some(want), Some(built)) = (file, &key, self.built.as_mut()) {
            if let Some(hit) = built.previews.find(want, reze_view::tiles::ready) {
                // Even a cache hit must detect a same-size replacement.
                export.verified_file()?;
                return Self::look_answer(args, list, hit.png.clone(), None, hit.plain.clone());
            }
        }
        // A hit also avoids walking all the selected triangles for their bounds.
        let store = self.scene()?;
        let mut zoom = None;
        if let Some(part) = args["part"].as_str() {
            let (focus, is_part) = crate::measure::focus_for_look(store, part, self.built_shapes())?;
            views.iter_mut().for_each(|v| v.focus = Some(focus));
            // the film finds parts by name; anything else goes to it as a place
            let ([x, y, z], r) = focus;
            zoom = Some(if is_part { part.to_string() } else { format!("{x},{y},{z},{r}") });
        }
        let lamps = store.state.attached.values().filter(|a| matches!(a, reze_types::Attachment::Light(l) if l.kind != "directional")).count();
        let (png, plain) = match (light, file) {
            ("quick", _) => {
                // Only a named part follows the clip. Mesh and material regions stay explicit.
                let part = zoom.as_deref().filter(|p| clip.is_some() && Some(*p) == args["part"].as_str());
                picture::picture(store, file, &views, part, clip, time, size)?
            }
            ("evening", _) if lamps == 0 => return Err("this model has no lamps to light it: add bulb(..) or spot_light(..), see guide light. light 'real' shows it in a studio".into()),
            ("real" | "evening", Some(f)) => {
                let (png, notes) = picture::real(f.verified_file()?, &views, zoom.as_deref(), clip, time, size, light == "evening")?;
                (png, Some(format!("light: {light}, lamps lit: {lamps}{}", notes.iter().map(|n| format!("\n{n}")).collect::<String>())))
            }
            ("real" | "evening", None) => return Err(missing.unwrap_or_else(|| "No export yet. Call make.".into())),
            _ => return Err(format!("light is quick, real or evening, not '{light}'")),
        };
        if let (Some(built), Some(key)) = (self.built.as_mut(), key) {
            built.previews.remember(key, &png, plain.as_deref());
        }
        Self::look_answer(args, list, png, missing, plain)
    }

    fn look_answer(args: &Value, list: &str, png: Vec<u8>, missing: Option<String>, plain: Option<String>) -> Result<Answer, String> {
        let names: Vec<&str> = list.split(',').map(str::trim).collect();
        let mut text = format!("views, left to right then down: {}", names.join(", "));
        if let Some(why) = missing {
            text += &format!("\nPreview from memory. {why}");
        }
        if let Some(why) = plain {
            text += &format!("\n{why}");
        }
        if let Some(o) = args["out"].as_str() {
            folder_for(Path::new(o))?;
            reze_files::write(o, &png).map_err(|e| format!("can't write '{o}': {e}"))?;
            text += &format!("\nsaved as {o}");
        }
        Ok(Answer { text, png: Some(png) })
    }
}

/// Makes the folder a file goes into.
fn folder_for(file: &Path) -> Result<(), String> {
    match file.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(p) => fs::create_dir_all(p).map_err(|e| format!("can't make the folder '{}': {e}. A script given is kept: call make again with only another out", p.display())),
        None => Ok(()),
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

fn run(
    store: &mut SceneStore,
    source: &str,
    made: reze_script::Compiled,
    destination: &Path,
    artifact: &Path,
) -> Result<(Vec<String>, Vec<u8>), String> {
    let refused = |why: String| format!("{}the engine refused export_glb : {why}", line_of(source, ""));
    if made.commands.is_empty() {
        return Err(refused("the model is empty, so no file is written".into()));
    }
    let mut warnings = apply(store, source, &made.commands, &made.known)?;
    drop((made.commands, made.known));
    // The wire export streams to disk and returns a SHA-256 that make never
    // uses. We already need the entire GLB for checks, identity and previews.
    // Finish it once, including rig data and joint notes, before publishing.
    reze_export::reject_usd_glb_target(destination).map_err(|e| refused(e.message))?;
    let extras = store.state.has_glb_extras();
    let glb = if !extras {
        let laid = store.state.laid();
        let mut laid_glb = reze_export::layout_glb(
            &store.state.laid_view(&laid),
            true,
            Default::default(),
            None,
            &Default::default(),
        )
        .map_err(|e| refused(e.message))?;
        if let Some(notes) = &made.motion {
            laid_glb.patch_json(|json| reze_check::attach_json(json, notes))?;
        }
        laid_glb.to_vec()
    } else {
        let bytes = {
            let laid = store.state.laid();
            reze_export::export_glb_bytes(&store.state.laid_view(&laid), true)
                .map_err(|e| refused(e.message))?
        };
        let bytes = store.state.finish_glb(bytes).map_err(|e| refused(e.message))?;
        match &made.motion {
            Some(notes) => reze_check::attach(&bytes, notes)?,
            None => bytes,
        }
    };
    // The private file reserved by build_once. Its public rename follows the
    // final checks on all inputs.
    std::fs::write(artifact, &glb).map_err(|e| refused(e.to_string()))?;
    warnings.extend(store.glow_warnings().into_iter().map(|w| format!(": {w}")));
    let warnings = reze_script::brief(made.notes.into_iter().chain(warnings).collect());
    Ok((warnings, glb))
}

fn apply(
    store: &mut SceneStore,
    source: &str,
    commands: &[Value],
    known: &reze_script::Known,
) -> Result<Vec<String>, String> {
    // Edit history restores the script, so a fresh build can omit the wire
    // log. Keep a trailing export on the regular path for its diagnostics.
    let count = commands.len() - usize::from(commands.last().is_some_and(|c| {
        c["op"] == "export_glb" && c.get("reze_wal_version").is_none()
    }));
    let (declarations, export) = commands.split_at(count);
    if let Some(done) = reze_script::RawMeshes::new(declarations, known).and_then(|raw| raw.build(store)) {
        let mut warnings: Vec<_> = done.said.into_iter().map(|(i, w)| {
            let id = commands[i]["id"].as_str().unwrap_or_default();
            format!("{id}: {w}")
        }).collect();
        if let Some(export) = export.first() {
            // nothing::run expects an entire script and would reject a
            // standalone export because the slice contains no shapes.
            let refused = |why: String| format!("{}the engine refused export_glb : {why}", line_of(source, ""));
            let request = parse_wire_request(&export.to_string()).map_err(|e| refused(e.message))?;
            let response = store.apply_wire(request);
            if !response.ok {
                return Err(refused(response.message.unwrap_or_else(|| "unknown error".into())));
            }
            warnings.extend(response.warnings.into_iter().map(|w| format!(": {w}")));
        }
        return Ok(warnings);
    }
    apply_wire_commands(store, source, commands, known)
}

fn apply_wire_commands(
    store: &mut SceneStore,
    source: &str,
    commands: &[Value],
    known: &reze_script::Known,
) -> Result<Vec<String>, String> {
    let lines: Vec<String> = commands.iter().map(Value::to_string).collect();
    // Use the wire numbers the ordinary interpreter would see. A parse
    // failure retains its slot and forces the diagnostic path below.
    use rayon::prelude::*;
    let parsed: Vec<Value> = lines.par_iter().map(|line| serde_json::from_str(line).unwrap_or(Value::Null)).collect();
    store.prepare_ahead_values(&parsed, known);
    store.prepare_bake_values(&parsed);
    let id = |i: usize| commands[i]["id"].as_str().unwrap_or_default();
    let apply = |s: &mut SceneStore, line: &str| match parse_wire_request(line) {
        Ok(parsed) => s.apply_wire(parsed),
        Err(e) => Response::err(s.state.rev, None, e.code, e.message, false),
    };
    // Every build starts with a fresh store. MCP undo restores the script
    // and runs it again (history.rs). No reader uses a scene operation log.
    // Keep export on its ordinary wire path, including errors and warnings.
    let count = parsed.len() - usize::from(parsed.last().is_some_and(|c| c["op"] == "export_glb"));
    let built = if parsed.iter().any(|c| c.get("reze_wal_version").is_some()) {
        None
    } else {
        store.try_build_declarations(&parsed[..count])
    };
    drop(parsed);
    let done = match (built, lines.get(count)) {
        (Some(mut done), Some(export)) => {
            let response = apply(store, export);
            if response.ok {
                done.said.extend(response.warnings.into_iter().map(|w| (count, w)));
                Ok(done)
            } else {
                Err((count, response.message.unwrap_or_else(|| "unknown error".into())))
            }
        }
        (Some(done), None) => Ok(done),
        (None, _) => reze_scene::nothing::run(store, commands, &lines, apply),
    }.map_err(|(i, why)| {
        let op = commands[i]["op"].as_str().unwrap_or("?");
        format!("{}the engine refused {op} {}: {why}", line_of(source, id(i)), id(i))
    })?;
    Ok(done.said.into_iter().map(|(i, w)| format!("{}: {w}", id(i))).collect())
}

#[cfg(test)]
mod script_assembly_tests {
    use super::*;

    #[test]
    fn script_history_restores_saved_material_and_dimensions_without_scene_undo() {
        let dir = std::env::temp_dir().join(format!("reze-history-build-{}", std::process::id()));
        let (out, save) = (dir.join("model.glb"), dir.join("model.rz"));
        let mut server = Server::default();
        let source = "let tint = \"#bc4122\"\nlet width = 1m\nshow box(width,2m,1m) |> paint(tint)\n";
        server.make(&json!({"script":source,"out":out,"save":save,"picture":false})).unwrap();
        let first = (fs::read(&out).unwrap(), fs::read(&save).unwrap());
        assert!(server.scene().unwrap().op_log().is_empty());
        let size = json!({"name":"width","code":"2m","picture":false});
        let finish = json!({"name":"tint","code":"\"#113399\"","picture":false});
        server.edit(&size).unwrap();
        let second = fs::read(&out).unwrap();
        server.edit(&finish).unwrap();
        let third = fs::read(&out).unwrap();
        assert_ne!(first.0, second);
        assert_ne!(second, third);
        assert!(server.scene().unwrap().op_log().is_empty());

        let error = server.edit(&json!({"name":"width","code":"missing()","picture":false}));
        assert!(error.err().unwrap().contains("not kept"));
        assert_eq!(fs::read(&out).unwrap(), third);
        server.edit(&json!({"undo":1,"picture":false})).unwrap();
        assert_eq!(fs::read(&out).unwrap(), second);
        server.edit(&json!({"undo":1,"picture":false})).unwrap();
        assert_eq!(fs::read(&out).unwrap(), first.0);
        assert_eq!(fs::read(&save).unwrap(), first.1);
        server.edit(&size).unwrap();
        server.edit(&finish).unwrap();
        assert_eq!(fs::read(&out).unwrap(), third);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cut_fallback_keeps_warning_and_does_not_export_an_empty_scene() {
        let dir = std::env::temp_dir().join(format!("reze-fallback-build-{}", std::process::id()));
        let out = dir.join("model.glb");
        let mut server = Server::default();
        let cut = "part pin = box(10cm,10cm,10cm) - box(20cm,20cm,20cm)";
        let source = format!("show box(1m,1m,1m)\n{cut}");
        let answer = server.make(&json!({"script":source,"out":out,"picture":false})).unwrap();
        assert!(answer.text.contains("nothing is left of pin"), "{}", answer.text);
        let kept = fs::read(&out).unwrap();
        let error = server.make(&json!({"script":cut,"out":out,"picture":false})).err().unwrap();
        assert!(error.contains("nothing is left of the whole model"), "{error}");
        assert_eq!(fs::read(&out).unwrap(), kept);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod report_tests {
    use super::{listed, listed_mode, TouchingReport};

    #[test]
    fn flow_default_list_stays_compact_and_page_list_keeps_every_item() {
        let items: Vec<String> = (1..=12).map(|n| format!("finding {n}")).collect();
        let compact = listed("warnings", &items);
        let complete = listed_mode("warnings", &items, true);

        assert!(compact.starts_with("warnings (12):\n"));
        assert!(compact.contains("finding 8\n"));
        assert!(!compact.contains("finding 9\n"));
        assert!(compact.contains("... and 4 more\n"));
        assert!(complete.starts_with("warnings (12):\n"));
        assert!(complete.contains("finding 9\n"));
        assert!(complete.contains("finding 12\n"));
        assert!(!complete.contains("... and"));
    }

    #[test]
    fn flow_touching_report_expands_cached_sections_only_when_requested() {
        let found: Vec<String> = (1..=10).map(|n| format!("loose {n}")).collect();
        let report = TouchingReport::Findings {
            total: found.len(), found,
            allowed: vec!["allowed one".into(), "allowed two".into()],
            skipped: vec!["skipped one".into(), "skipped two".into()],
        };

        let compact = report.text(false);
        assert!(compact.contains("... and 2 more\n"));
        assert!(compact.contains("allowed contacts, not checked (2):\n  allowed one\n  allowed two\n"));
        assert!(compact.contains("not checked (2):\n  skipped one\n  skipped two\n"));
        let complete = report.text(true);
        assert!(complete.contains("loose 10\n"));
        assert!(!complete.contains("... and"));
    }
}

#[cfg(test)]
mod raw_mesh_tests {
    use super::*;

    #[test]
    fn generated_mesh_build_matches_wire_warnings_export_and_reuse() {
        // Compiling height_grid records its CSV in any active build's process-wide
        // input log: Cache::open below keeps this direct compiler call out of parallel MCP builds,
        // and takes the build lock, so it must be taken only once.
        let dir = std::env::temp_dir().join(format!("reze-raw-grid-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("grid.csv"), "0 3 2\n1 0 4\n0 1 2\n").unwrap();
        // Held while this thread reads: the list of files a build read also takes the reads of any thread
        // that started no build, so a build under way beside this test would answer for grid.csv.
        let _alone = Cache::open(&dir);
        disk_cache::set(None);
        let source = r##"show height_grid("grid.csv", 2m, 34cm) |> move(2mm, 0m, 0m) |> paint("#826522")"##;
        let made = reze_script::compile_in(source, &[], &dir).unwrap();
        let mut first = SceneStore::new();
        first.keep_warm(None);
        let warnings = apply(&mut first, source, &made.commands, &made.known).unwrap();
        assert!(first.op_log().is_empty());
        assert_eq!(first.shape_counts(), (1, 0));

        let out = dir.join("grid.glb");
        let mut commands = made.commands;
        commands.push(json!({"op":"export_glb","path":out}));
        let mut next = SceneStore::new();
        next.keep_warm(Some(&mut first));
        let repeated = apply(&mut next, source, &commands, &made.known).unwrap();
        assert_eq!(next.shape_counts(), (0, 1));
        assert_eq!(warnings, repeated);
        let bytes = fs::read(&out).unwrap();
        fs::remove_file(&out).unwrap();

        let mut ordinary = SceneStore::new();
        let replay = apply_wire_commands(&mut ordinary, source, &commands, &made.known).unwrap();
        assert_eq!(replay, repeated);
        assert_eq!(next.stats(), ordinary.stats());
        assert!(fs::read(&out).unwrap() == bytes);
        commands.pop();
        commands.push(json!({"op":"create_node","id":"bad","mesh_id":"missing"}));
        let bad = apply(&mut SceneStore::new(), source, &commands, &made.known).unwrap_err();
        let expected = apply_wire_commands(&mut SceneStore::new(), source, &commands, &made.known).unwrap_err();
        assert_eq!(bad, expected);
        assert!(bad.contains("line 1:") && bad.contains("create_node bad"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn raw_merges_allow_placement_but_exclude_files_textures_and_reserved_frames() {
        let known = reze_script::Known::default();
        let mesh = json!({"op":"raw_mesh","mesh":{}});
        let mut commands = vec![json!({"op":"create_mesh","recipe":{"op":"merge","ops":[mesh,mesh]}})];
        assert!(reze_script::RawMeshes::new(&commands, &known).is_some());
        commands.push(json!({"op":"create_texture","id":"color"}));
        assert!(reze_script::RawMeshes::new(&commands, &known).is_none());
        commands.pop();
        commands[0]["reze_wal_version"] = json!(1);
        assert!(reze_script::RawMeshes::new(&commands, &known).is_none());
        commands[0].as_object_mut().unwrap().remove("reze_wal_version");
        commands[0]["recipe"]["ops"][0] = json!({"op":"transform","inner":mesh,"translation":[0.002,0,0]});
        assert!(reze_script::RawMeshes::new(&commands, &known).is_some());
        commands[0]["recipe"]["ops"][0]["inner"] = json!({"op":"file","path":"other.glb"});
        assert!(reze_script::RawMeshes::new(&commands, &known).is_none());
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    #[test]
    fn preview_key_separates_camera_part_clip_time_and_size() {
        let key = QuickView::key("front", Some("lid"), Some("open"), 0.5, 128);
        assert!(key.is_some());
        for other in [
            QuickView::key("back", Some("lid"), Some("open"), 0.5, 128),
            QuickView::key("front", Some("rim"), Some("open"), 0.5, 128),
            QuickView::key("front", Some("lid"), Some("close"), 0.5, 128),
            QuickView::key("front", Some("lid"), Some("open"), 0.6, 128),
            QuickView::key("front", Some("lid"), Some("open"), 0.5, 256),
        ] {
            assert!(key != other);
        }
        assert!(QuickView::key(&"x".repeat(1025), None, None, 0.0, 128).is_none());
    }

    #[test]
    fn alternating_previews_respect_recency_and_total_bytes() {
        let key = |n| QuickView::key("front", None, None, 0.0, n).unwrap();
        let mut cache = Previews::default();
        let gpu = || panic!("cached GPU sheets need no new device");
        for n in 0..Previews::COUNT {
            cache.remember(key(n as u32), &[n as u8], None);
        }
        assert_eq!(cache.find(&key(0), gpu).unwrap().png, [0]);
        cache.remember(key(100), &[100], None);
        assert!(cache.find(&key(1), gpu).is_none());
        assert_eq!(cache.find(&key(0), gpu).unwrap().png, [0]);

        // There is one memory allowance for all views, even large sheets.
        cache.remember(key(200), &vec![7; Previews::BYTES], None);
        assert_eq!(cache.0.len(), 1);
        cache.remember(key(201), &[9], None);
        assert!(cache.find(&key(200), gpu).is_none());
        cache.remember(key(201), &vec![1; Previews::BYTES + 1], None);
        assert!(cache.0.is_empty());
    }

    #[test]
    fn cpu_preview_retries_the_driver_and_keeps_the_warning() {
        let key = || QuickView::key("right", Some("door"), Some("open"), 0.5, 128).unwrap();
        let mut cache = Previews::default();
        let note = Some(picture::fallback("no card".into()));
        cache.remember(key(), &[1], note.as_deref());
        assert_eq!(cache.find(&key(), || Err("no card".into())).unwrap().plain, note);
        assert!(cache.find(&key(), || Err("another error".into())).is_none());
        assert!(cache.find(&key(), || Ok(())).is_none());
        cache.remember(key(), &[2], None);
        assert_eq!(cache.0.len(), 1);
        assert_eq!(cache.find(&key(), || panic!()).unwrap().png, [2]);
    }

    #[test]
    fn cached_preview_still_checks_the_file_and_writes_each_requested_destination() {
        let dir = std::env::temp_dir().join(format!("reze-preview-{}", std::process::id()));
        let out = dir.join("model.glb");
        let mut server = Server::default();
        let make = json!({"script":"show box(1m, 1m, 1m)", "out":out, "picture":false});
        server.make(&make).unwrap();
        // Seed a cache hit even on a machine without a graphics adapter.
        let key = QuickView::key("front", None, None, 0.0, 128).unwrap();
        let png = picture::encode(&[17, 33, 66, 255], 1, 1).unwrap();
        server.built.as_mut().unwrap().previews.remember(key, &png, None);
        let ask = |file: &str| json!({"views":"front", "size":128, "out":dir.join(file)});
        for file in ["one.png", "two.png"] {
            let answer = server.look(&ask(file)).unwrap();
            assert_eq!(answer.png.as_ref(), Some(&png));
            assert_eq!(fs::read(dir.join(file)).unwrap(), png);
        }
        let mut changed = fs::read(&out).unwrap();
        changed[0] ^= 1;
        fs::write(&out, changed).unwrap();
        let why = server.look(&ask("blocked.png")).err().unwrap();
        assert!(why.contains("changed outside Reze"), "{why}");
        assert!(!dir.join("blocked.png").exists());
        // A new angle has no cache entry and also checks the file before
        // returning an image, even if only the CPU path is available.
        let why = server.look(&json!({"views":"right", "size":128})).err().unwrap();
        assert!(why.contains("changed outside Reze"), "{why}");
        assert!(!server.make(&make).unwrap().text.starts_with("unchanged"));
        assert!(server.built.as_ref().unwrap().previews.0.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn first_overview_and_identity_use_the_export_with_joint_notes() {
        let dir = std::env::temp_dir().join(format!("reze-first-preview-{}", std::process::id()));
        let out = dir.join("model.glb");
        let mut server = Server::default();
        let script = "show box(1m,1m,1m)\npart slider at (0m,0m,0m) on body slide x -1m..1m = box(20cm,20cm,20cm) |> move(1m,0m,0m)";
        let first = server.make(&json!({"script":script, "out":out, "picture":true})).unwrap();
        let bytes = fs::read(&out).unwrap();
        assert!(bytes.windows(b"reze_motion".len()).any(|key| key == b"reze_motion"));
        let saved = server.history.export.as_ref().unwrap();
        assert_eq!(saved.len, bytes.len() as u64);
        assert_eq!(saved.digest, reze_files::digest_bytes(&bytes));
        let files = &server.history.reads;
        assert!(files.is_empty(), "unexpected inputs for two boxes: {:?}", files.keys());
        assert!(first.png.is_some());
        let again = server.make(&json!({"picture":true})).unwrap();
        assert!(again.text.starts_with("unchanged"));
        assert_eq!(again.png, first.png);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_late_overview_reads_the_current_export_then_reuses_the_png() {
        let dir = std::env::temp_dir().join(format!("reze-late-preview-{}", std::process::id()));
        let mut server = Server::default();
        let out = dir.join("model.glb");
        server.make(&json!({"script":"show box(1m,1m,1m)", "out":out, "picture":false})).unwrap();
        let first = server.make(&json!({"picture":true})).unwrap();
        assert!(first.text.starts_with("unchanged") && first.png.is_some());
        assert!(server.make(&json!({"picture":false})).unwrap().png.is_none());
        assert_eq!(server.make(&json!({"picture":true})).unwrap().png, first.png);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod verification_tests {
    use super::*;

    #[test]
    fn repaint_reuses_clean_checks_but_remeasures_the_current_brief() {
        let dir = std::env::temp_dir().join(format!("reze-repaint-{}", std::process::id()));
        let out = dir.join("model.glb");
        let mut server = Server::default();
        let script = "let tint = \"#d66522\"\nlet side = 1m\nshow box(side,1m,1m) |> paint(tint)\n# expect body: size x 1m";
        server.make(&json!({"script":script, "out":out, "picture":false})).unwrap();
        let first = fs::read(&out).unwrap();
        let key = server.built.as_ref().unwrap().clean;
        assert!(key.is_some());

        server.edit(&json!({"name":"tint","code":"\"#265385\"","picture":false})).unwrap();
        let paint = fs::read(&out).unwrap();
        assert_ne!(first, paint);
        assert!(server.built.as_ref().unwrap().clean == key);
        assert_eq!(server.history.export.as_ref().unwrap().digest, reze_files::digest_bytes(&paint));
        let (_, qa, again) = verify(&paint, 12, server.built.as_ref(), &|_| panic!("clean repaint reran contact checks"));
        assert!(again == key && qa == Some(vec![]));

        let changed = script.replace("#d66522", "#265385").replace("size x 1m", "size x 2m");
        let answer = server.make(&json!({"script":changed, "out":out, "picture":false})).unwrap();
        assert!(answer.text.contains("expect: 0 of 1"), "{}", answer.text);
        let answer = server.edit(&json!({"name":"side","code":"2m","picture":false})).unwrap();
        assert!(answer.text.contains("expect: 1 of 1"), "{}", answer.text);
        assert!(server.built.as_ref().unwrap().clean != key);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn repaint_preserves_geometry_only_loose_warnings_and_rechecks_edits() {
        let dir = std::env::temp_dir().join(format!("reze-loose-repaint-{}", std::process::id()));
        let out = dir.join("model.glb");
        let mut server = Server::default();
        let script = "let tint = \"#864731\"\nlet width = 30cm\nshow for i in 0..16: box(width,20cm,24mm) |> move(i*36cm,0m,0m) |> paint(tint)";
        server.make(&json!({"script":script, "out":out, "picture":false})).unwrap();
        let old = fs::read(&out).unwrap();
        let original = server.built.as_ref().unwrap().touching.text(true);
        assert!(original.contains("warning loose") && original.contains("more loose pieces"), "{original}");
        server.edit(&json!({"name":"tint","code":"\"#26769d\"","picture":false})).unwrap();
        let paint = fs::read(&out).unwrap();
        assert_ne!(old, paint);
        assert_eq!(server.built.as_ref().unwrap().touching.text(true), original);

        let previous = server.built.as_ref().unwrap();
        let (report, qa, clean) = verify(&old, 192, Some(previous), &|_| panic!("unchanged loose geometry was checked again"));
        assert_eq!(report.text(true), original);
        assert!(qa == Some(vec![]) && clean.is_none());
        server.edit(&json!({"name":"width","code":"32cm","picture":false})).unwrap();
        let changed = server.built.as_ref().unwrap().touching.text(true);
        assert_ne!(changed, original);
        assert!(changed.contains("320 x 200 x 24 mm"), "{changed}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_skipped_and_incomplete_checks_cannot_seed_reuse() {
        let dir = std::env::temp_dir().join(format!("reze-recheck-{}", std::process::id()));
        let out = dir.join("model.glb");
        let mut server = Server::default();
        let script = "show box(1m,1m,1m) + (box(1m,1m,1m) |> move(2m,0m,0m))";
        let answer = server.make(&json!({"script":script, "out":out, "picture":false})).unwrap();
        assert!(answer.text.contains("loose ("), "{}", answer.text);
        assert!(server.built.as_ref().unwrap().clean.is_none());

        server.make(&json!({"script":"show box(1m,1m,1m)", "out":out, "picture":false})).unwrap();
        let key = server.built.as_ref().unwrap().clean;
        assert!(key.is_some());
        let bytes = fs::read(&out).unwrap();
        let (_, qa, large) = verify(&bytes, CHECKED_BY_MAKE + 1, server.built.as_ref(), &|_| {});
        assert!(qa.is_none() && large.is_none());
        let (bad, _, malformed) = verify(&bytes[..20], 12, server.built.as_ref(), &|_| {});
        assert!(matches!(bad, TouchingReport::NotChecked(_)) && malformed.is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod session_export_tests {
    use super::*;

    #[test]
    fn published_bytes_match_the_wire_export_with_motion_and_shape_keys() {
        let dir = std::env::temp_dir().join(format!("reze-live-export-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (out, reference) = (dir.join("live.glb"), dir.join("wire.glb"));
        for script in [
            "show box(50cm,1m,20cm)",
            "show box(1m,1m,1m)\npart slider at (0m,0m,0m) on body slide x -1m..1m = box(20cm,20cm,20cm) |> move(1m,0m,0m)",
            "show box(1m,1m,1m,3)\nskeleton a { chain b 3 = [0m,0m,40cm] [0m,0m,-40cm] }\nwarp swell(a) = [x*(1+a), y, z]\nmorph fat = swell(0.2)\nclip widen 1s = key(fat, to: 1)",
        ] {
            let mut store = SceneStore::new();
            let made = reze_script::compile_shared_in(script, &[], &dir, Share::Auto, false).unwrap();
            let notes = made.motion.clone();
            let (_, glb) = run(&mut store, script, made, &out, &out).unwrap();
            let export = json!({"op":"export_glb", "path":reference});
            let response = store.apply_wire(parse_wire_request(&export.to_string()).unwrap());
            assert!(response.ok, "{:?}", response.message);
            let mut expected = fs::read(&reference).unwrap();
            if let Some(notes) = notes {
                expected = reze_check::attach(&expected, &notes).unwrap();
            }
            assert!(expected == glb, "wire export differs for {script}");
            assert!(glb == fs::read(&out).unwrap());
            if script.contains("morph") {
                assert!(glb.windows(7).any(|w| w == b"targets"));
                assert!(glb.windows(5).any(|w| w == b"widen"));
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_staged_save_still_rejects_a_usd_destination() {
        let dir = std::env::temp_dir().join(format!("reze-live-no-usd-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (out, save) = (dir.join("live.usda"), dir.join("source.rz"));
        fs::write(&out, "old model").unwrap();
        fs::write(&save, "old script").unwrap();
        let mut server = Server::default();
        let why = server.make(&json!({
            "script":"show box(1m,1m,1m)", "out":out, "save":save, "picture":false
        })).err().unwrap();
        assert!(why.to_ascii_lowercase().contains("usd"), "{why}");
        assert_eq!(fs::read_to_string(&out).unwrap(), "old model");
        assert_eq!(fs::read_to_string(&save).unwrap(), "old script");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }
}
