//! More than one model at a time. One server answers every helper of a chat, so each names its own
//! model and nobody changes another's. Without a name there is one current model, as ever.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

use serde_json::Value;

use crate::session::Server;

/// Built scenes kept in memory beside the current one; older ones are built again when asked for.
const WARM: usize = 4;

/// Names kept at all.
const KEPT: usize = 32;

/// The selected model will be last until the tool returns, even on a panic.
pub(crate) struct Selection {
    previous: Option<(usize, bool)>,
}

#[derive(Default)]
pub(crate) struct Several {
    /// What this model is called; empty for the one without a name.
    pub(crate) name: String,
    /// Kept without having been asked for by name.
    aside: bool,
    /// The named ones, last used at the end.
    others: Vec<Server>,
    /// Shared by this server's models so ownership checks and writes agree.
    outputs: Arc<OnceLock<PathBuf>>,
}

fn stem(p: &Path) -> String {
    p.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned())
}

// A parent may be created later by folder_for. Resolve existing links before
// walking back over "..", even for a path such as "new-folder/../same.glb".
pub(crate) fn output_key(path: &Path) -> PathBuf {
    if let Ok(full) = path.canonicalize() {
        return full;
    }
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut full = PathBuf::new();
    for part in absolute.components() {
        if part == Component::ParentDir {
            if let Ok(real) = full.canonicalize() {
                full = real;
            }
            full.pop();
        } else {
            full.push(part.as_os_str());
        }
    }
    // Both destinations can be new. Resolve linked folders even when the
    // files (and possibly the last few folders) do not exist yet.
    for prefix in full.ancestors() {
        if let (Ok(real), Ok(rest)) = (prefix.canonicalize(), full.strip_prefix(prefix)) {
            return real.join(rest);
        }
    }
    full
}

/// The ship child calls this with the real files its profile generated.
/// Check the whole set before staging any output, including the manifest.
pub fn check_ship_outputs(protected: &[String], outputs: impl Iterator<Item = PathBuf>) -> Result<(), String> {
    if protected.is_empty() {
        return Ok(());
    }
    if let Some(path) = conflict(protected.iter().map(Path::new), outputs) {
        return Err(format!("{} is a model, a followed script or a build input. Choose another output folder", path.display()));
    }
    Ok(())
}

// Hold handles to the outputs, not to every texture or imported part in the session.
fn conflict<'a>(inputs: impl Iterator<Item = &'a Path>, outputs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    let files: Vec<_> = outputs.map(|p| (output_key(&p), reze_files::file_identity(&p), p)).collect();
    if files.is_empty() {
        return None;
    }
    let linked = files.iter().any(|(_, id, _)| id.is_some());
    for input in inputs {
        let key = output_key(input);
        let handle = if linked { reze_files::file_identity(input) } else { None };
        if let Some((_, _, path)) = files.iter().find(|(k, id, _)| *k == key || (id.is_some() && *id == handle)) {
            return Some(path.clone());
        }
    }
    None
}

impl Server {
    /// Warming the selected scene can discover different dependencies after
    /// the session-wide check, for example if a used script has changed.
    pub(crate) fn protect_refreshed(&self, tool: &str, args: &Value) -> Result<(), String> {
        if self.history.reads.is_empty() {
            return Ok(());
        }
        let files = self.side_files(tool, args)?;
        if let Some(path) = conflict(self.history.reads.keys().map(PathBuf::as_path), files.into_iter()) {
            return Err(format!("{} is a build input. Choose a different output", path.display()));
        }
        Ok(())
    }

    pub(crate) fn default_out(&self, name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        // A host can embed several independent MCP servers in one process.
        // Include the time to keep a recycled PID away from previous exports.
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = self.several.outputs.get_or_init(|| {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
            std::env::temp_dir().join(format!("reze-mcp-{}-{stamp}-{id}", std::process::id()))
        });
        let name = if name.is_empty() { "model" } else { name };
        dir.join(format!("{name}.glb"))
    }

    fn say(&self) -> String {
        let all: Vec<&str> = self.several.others.iter().map(|s| s.several.name.as_str()).collect();
        if all.is_empty() { "none yet".into() } else { all.join(", ") }
    }

    pub(crate) fn select(&mut self, tool: &str, args: &Value, pending: &mut Option<Selection>) -> Result<&mut Server, String> {
        let name = args["model"].as_str().unwrap_or_default().trim();
        if name.is_empty() || tool == "excerpt" {
            return self.of(tool, args);
        }
        let previous = self.several.others.iter().enumerate()
            .find(|(_, s)| s.several.name == name).map(|(i, s)| (i, s.several.aside));
        let selected = self.of(tool, args)?;
        if !selected.several.name.is_empty() {
            *pending = Some(Selection { previous });
        }
        Ok(selected)
    }

    /// Select tentatively. Do not evict a model before the tool has run.
    pub(crate) fn of(&mut self, tool: &str, args: &Value) -> Result<&mut Server, String> {
        let name = args["model"].as_str().unwrap_or_default().trim();
        let starts = tool == "make" && !(args["script"].is_null() && args["file"].is_null());
        if name.is_empty() {
            return Ok(self);
        }
        if name.len() > 60 || !name.chars().all(|c| c.is_alphanumeric() || "-_. ".contains(c)) {
            return Err(format!("model '{name}': use a short name of letters, digits, - and _"));
        }
        let at = self.several.others.iter().position(|s| s.several.name == name);
        // Reading source must not claim an auto-retained output or evict a warm model.
        if tool == "excerpt" {
            let i = at.ok_or_else(|| format!("there is no model '{name}' (have: {})", self.say()))?;
            return Ok(&mut self.several.others[i]);
        }
        let one = match at {
            Some(i) => self.several.others.remove(i),
            None if starts => {
                let mut new = Server::default();
                new.several.name = name.into();
                new.several.outputs = self.several.outputs.clone();
                new
            }
            None if tool != "measure" || !args["picture"].is_string() => {
                return Err(format!("there is no model '{name}' (have: {}). Start it with make: script or file, and model", self.say()));
            }
            // a picture is measured before there is a model
            None => return Ok(self),
        };
        let others = &mut self.several.others;
        others.push(one);
        Ok(others.last_mut().unwrap())
    }

    pub(crate) fn finish_selection(&mut self, selected: Selection, error: Option<&mut String>) {
        let others = &mut self.several.others;
        if let Some(error) = error {
            let len = others.len();
            let last = others.last_mut().unwrap();
            if let Some((i, aside)) = selected.previous {
                // A cold read may have built and claimed its output before a
                // later check failed. Keep that claim but restore its position.
                if aside && last.scene().is_err() {
                    last.several.aside = true;
                }
                if i < len.saturating_sub(WARM) {
                    last.cool();
                }
                others[i..].rotate_right(1);
                return;
            }
            // An optional pack can fail after a successful first build.
            if !last.history.any() {
                if last.source.is_some() && len <= KEPT {
                    // A syntax error is still editable when there is room.
                    others.rotate_right(1);
                } else {
                    if last.source.is_some() {
                        error.push_str("\nThe model list is full. This draft was not kept. Retry make with the corrected script.");
                    }
                    others.pop();
                }
                return;
            }
        }
        if others.len() > KEPT {
            // Prefer an automatic backup over a model the caller explicitly named.
            let oldest = others.iter().position(|s| s.several.aside).unwrap_or(0);
            others.remove(oldest);
        }
        let cold = others.len().saturating_sub(WARM);
        others[..cold].iter_mut().for_each(Server::cool);
    }

    /// A retained model only owns a file after it has successfully built there.
    pub(crate) fn claim_output(&mut self) {
        self.several.aside = false;
        // A successful repair via edit writes the target just like make.
        // Only now does the auto-retained model at that path become obsolete.
        if self.several.name.is_empty() && self.several.others.iter().any(|s| s.several.aside) {
            let replaced = output_key(&self.out_path());
            self.several.others.retain(|s| !s.several.aside || output_key(&s.out_path()) != replaced);
        }
    }

    /// Files an inspection can write or remove even though no model output
    /// was requested. Resolve these before choosing a model or starting a child.
    fn side_files(&self, tool: &str, args: &Value) -> Result<Vec<PathBuf>, String> {
        match tool {
            "look" => Ok(args["out"].as_str().map(|p| output_key(Path::new(p))).into_iter().collect()),
            "compare" => {
                let out = self.folder(args, "compare")?;
                let mut files = Vec::new();
                if crate::program::publishes_comparison(args) {
                    // The parent writes compared.glb after the child returns.
                    // Reserve all outputs before the first diagnostic is drawn.
                    let inputs: Vec<_> = ["picture", "mask", "camera"].into_iter()
                        .filter_map(|key| args[key].as_str()).map(Path::new)
                        .map(|p| (output_key(p), reze_files::file_identity(p))).collect();
                    for name in ["compared.glb", "side.png", "object.png", "overlay.png", "difference.png", "report.json", "report.txt"] {
                        let path = out.join(name);
                        if path.is_dir() {
                            return Err(format!("{} is a directory. Choose another output folder", path.display()));
                        }
                        let key = output_key(&path);
                        let handle = reze_files::file_identity(&path);
                        if inputs.iter().any(|(p, id)| *p == key || (id.is_some() && *id == handle)) {
                            return Err(format!("{} is an input to this comparison. Choose another output folder", path.display()));
                        }
                        files.push(key);
                    }
                }
                if args["outline"].as_str().is_some_and(|s| !s.is_empty()) {
                    files.push(output_key(&out.join("mask.png")));
                }
                Ok(files)
            }
            "measure" if args["picture"].is_string() && (args["axes"].is_string() || args["view"].is_string()) => {
                let out = self.folder(args, "camera")?;
                Ok(["overlay.png", "report.json"].map(|p| output_key(&out.join(p))).into())
            }
            "check" if args["closer"] == true => {
                let out = self.folder(args, "look")?;
                Ok(reze_eyes::look::output_names().map(|p| output_key(&out.join(p))).collect())
            }
            "vary" => {
                // Match vary::expand_grid. A failed cell deletes its old GLB
                // when another cell succeeds. Reserve every cell before running.
                let Some(axes) = args["set"].as_object().filter(|m| !m.is_empty()) else { return Ok(Vec::new()) };
                let mut count = 1;
                let mut sides = Vec::new();
                for values in axes.values() {
                    let n = values.as_array().map_or(0, Vec::len);
                    if n == 0 || n > 16 / count {
                        return Ok(Vec::new());
                    }
                    count *= n;
                    if n > 1 { sides.push(n); }
                }
                let cols = match sides.as_slice() {
                    [_, across] => *across,
                    [_] if count <= 4 => count,
                    _ => (count as f64).sqrt().ceil() as usize,
                };
                let out = self.folder(args, "variants")?;
                let mut files = vec![output_key(&out.join("variants.json")), output_key(&out.join("contact_sheet.png"))];
                for i in 0..count {
                    let row = (b'A' + (i / cols) as u8) as char;
                    files.push(output_key(&out.join(format!("{row}{}.glb", i % cols + 1))));
                }
                Ok(files)
            }
            _ => Ok(Vec::new()),
        }
    }

    /// A failed build can suspend both the last good export and its script.
    /// Inspections protect these too, while explicit model changes may reuse them.
    fn reserved(&self, inspect: bool) -> impl Iterator<Item = PathBuf> {
        let active = std::iter::once(self.out_path()).chain(self.history.live.clone());
        let prior = if inspect {
            self.prior_output().into_iter().chain(self.history.inputs().cloned()).collect()
        } else {
            Vec::new()
        };
        let suspended = self.history.kept_live.as_ref().filter(|_| inspect && self.history.live.is_none());
        let inactive = prior.into_iter().chain(suspended.cloned());
        active.chain(inactive)
    }

    /// The ship child learns the exact output names only after applying the
    /// profile and building the levels. Give it the whole session's reservations.
    pub(crate) fn ship_paths(&self) -> Vec<PathBuf> {
        std::iter::once(self).chain(&self.several.others)
            .filter(|s| s.source.is_some())
            .flat_map(|s| s.reserved(true))
            .collect()
    }

    fn protect_inspection(&self, tool: &str, files: &[PathBuf]) -> Result<(), String> {
        if files.is_empty() {
            return Ok(());
        }
        // Out follows links. Reject a shared or missing target before any
        // earlier image or cell changes, or vary removes the failed cell.
        let mut existing = Vec::new();
        for (i, path) in files.iter().enumerate() {
            if files[..i].contains(path) {
                return Err(format!("two {tool} outputs use '{}'. Choose another output folder", path.display()));
            }
            if let Some(id) = reze_files::file_identity(path) {
                existing.push(id);
            } else if let Ok(meta) = path.symlink_metadata() {
                if meta.is_symlink() {
                    return Err(format!("cannot follow output link '{}'. Choose another output folder", path.display()));
                }
                if meta.is_dir() {
                    return Err(format!("{} is a directory. Choose another output folder", path.display()));
                }
            }
        }
        for reserved in self.ship_paths() {
            let alias = !existing.is_empty() && reze_files::file_identity(&reserved).is_some_and(|id| existing.contains(&id));
            if files.contains(&output_key(&reserved)) || alias {
                let hint = match tool {
                    "look" => "Save the preview to another PNG file",
                    "check" => "Use another model output or save path before checking closer",
                    _ => "Choose another output folder",
                };
                return Err(format!("{} is a model, a followed script or a build input. {hint}", reserved.display()));
            }
        }
        Ok(())
    }

    /// The unnamed model lives on the root server, outside the named model list.
    pub(crate) fn taken(&self, tool: &str, args: &Value) -> Result<(), String> {
        if matches!(tool, "guide" | "examples" | "excerpt") {
            return Ok(());
        }
        let name = args["model"].as_str().unwrap_or_default().trim();
        let current = if name.is_empty() {
            Some(self)
        } else {
            self.several.others.iter().find(|s| s.several.name == name)
        };
        // Picture measurements work without a model. Like of(), use the
        // unnamed server for their default folder if the name is new.
        if tool == "measure" && args["picture"].is_string() {
            let files = current.unwrap_or(self).side_files(tool, args)?;
            return self.protect_inspection(tool, &files);
        }
        // Even a read can rebuild a cold scene, so check before switching models.
        let mut followed = current.and_then(|s| s.history.live.as_deref());
        let to = match (tool, args["undo"].as_u64(), current) {
            ("make", _, _) => args["out"].as_str().map(PathBuf::from)
                .or_else(|| args["file"].as_str().map(|f| PathBuf::from(f).with_extension("glb")))
                .or_else(|| args["script"].as_str().map(|_| self.default_out(name))),
            ("edit", Some(steps), Some(s)) => {
                let (out, live) = s.undo_paths(steps as usize)?;
                followed = live;
                Some(out)
            }
            _ => None,
        };
        let Some(to) = to.or_else(|| current.filter(|s| s.source.is_some()).map(Self::out_path)) else { return Ok(()) };
        if tool == "make" && to.extension().is_some_and(|e| !e.eq_ignore_ascii_case("glb")) {
            return Err(format!("out is a .glb, not '{}'. For a 3D printer give small a .stl or .3mf path", to.display()));
        }
        // keep() follows the same script file through rebuilds, edits and undo.
        // A new script or file retires it, and an explicit save replaces it.
        let new_source = tool == "make" && (args["script"].is_string() || args["file"].is_string());
        let save = match args["save"].as_str() {
            Some(path) => Some(Path::new(path)),
            None if new_source => None,
            None => followed,
        };
        // Check all destinations before even creating the primary output's folder.
        let mut outputs = vec![("out", to.as_path(), output_key(&to))];
        for (field, path) in [("save", save), ("small", args["small"].as_str().map(Path::new))] {
            let Some(path) = path else { continue };
            let key = output_key(path);
            if let Some((other, _, _)) = outputs.iter().find(|(_, _, k)| *k == key) {
                return Err(if *other == "out" {
                    format!("{field} must be another file than the model itself")
                } else {
                    "save and small must be different files".into()
                });
            }
            outputs.push((field, path, key));
        }
        let side_files = current.map(|s| s.side_files(tool, args)).transpose()?.unwrap_or_default();
        self.protect_inspection(tool, &side_files)?;
        for s in std::iter::once(self).chain(&self.several.others) {
            if s.source.is_none() || s.several.aside || s.several.name == name {
                continue;
            }
            for reserved in s.reserved(false) {
                let key = output_key(&reserved);
                if let Some((_, path, _)) = outputs.iter().find(|(_, _, k)| *k == key) {
                    if s.several.name.is_empty() {
                        return Err(format!("{} belongs to the unnamed model. Omit model to change it, or write another file", path.display()));
                    }
                    return Err(format!("{} belongs to model '{}'. Name that model to change it, or write another file", path.display(), s.several.name));
                }
            }
        }
        // A secondary export never takes ownership of an earlier model.
        // Check this before replacing the source or retaining a backup.
        if let Some((_, small, _)) = outputs.iter().find(|(field, _, _)| *field == "small") {
            let files = self.ship_paths();
            if conflict(files.iter().map(PathBuf::as_path), std::iter::once(small.to_path_buf())).is_some() {
                return Err(format!("small '{}' would overwrite an input or model file. Choose another small path", small.display()));
            }
        }
        if matches!(tool, "make" | "edit") {
            // A model can keep publishing its own part even when another
            // model imports it. New destinations must not claim peer inputs.
            let new_files = outputs.iter().filter_map(|(field, path, key)| {
                let owned = match *field {
                    "out" => current.and_then(|s| s.history.export.as_ref()).map(|e| e.out.as_path()),
                    "save" => current.and_then(|s| s.history.live.as_deref()),
                    _ => return None,
                };
                if owned.is_some_and(|p| p == *path || output_key(p) == *key) {
                    return None;
                }
                Some(path.to_path_buf())
            });
            let inputs = std::iter::once(self).chain(&self.several.others)
                .filter(|s| s.source.is_some() && s.several.name != name)
                .flat_map(|s| s.history.inputs()).map(PathBuf::as_path);
            if let Some(path) = conflict(inputs, new_files) {
                return Err(format!("{} would overwrite an input to another model. Choose a different output", path.display()));
            }
        }
        // A secondary export never takes ownership of an earlier model.
        // Check this before replacing the source or retaining a backup.
        if let Some((_, small, _)) = outputs.iter().find(|(field, _, _)| *field == "small") {
            let files = self.ship_paths();
            if conflict(files.iter().map(PathBuf::as_path), std::iter::once(small.to_path_buf())).is_some() {
                return Err(format!("small '{}' would overwrite an input or model file. Choose another small path", small.display()));
            }
        }
        if tool == "make" || (tool == "edit" && args["undo"].is_u64()) {
            // A model can keep publishing its own part even when another
            // model imports it. New destinations must not claim peer inputs.
            let new_files = outputs.iter().filter_map(|(field, path, key)| {
                let owned = match *field {
                    "out" => current.and_then(|s| s.history.export.as_ref()).map(|e| e.out.as_path()),
                    "save" => current.and_then(|s| s.history.live.as_deref()),
                    _ => return None,
                };
                if owned.is_some_and(|p| p == *path || output_key(p) == *key) {
                    return None;
                }
                Some(path.to_path_buf())
            });
            let inputs = std::iter::once(self).chain(&self.several.others)
                .filter(|s| s.source.is_some() && s.several.name != name)
                .flat_map(|s| s.history.inputs()).map(PathBuf::as_path);
            if let Some(path) = conflict(inputs, new_files) {
                return Err(format!("{} would overwrite an input to another model. Choose a different output", path.display()));
            }
        }
        Ok(())
    }

    /// Stage the old unnamed model without removing any prior models.
    pub(crate) fn stage_previous(&mut self, out: &Path) -> Option<Server> {
        if !self.several.name.is_empty() || !self.current_was_kept() {
            return None;
        }
        let old = self.out.clone().filter(|o| output_key(o) != output_key(out))?;
        let name = stem(&old);
        if name.is_empty() {
            return None;
        }
        let mut kept = Server::default();
        kept.textures = self.textures;
        (kept.source, kept.settings) = (self.source.clone(), self.settings.clone());
        (kept.out, kept.dir, kept.history) = (Some(old), self.dir.clone(), self.history.clone());
        kept.compared = std::mem::take(&mut self.compared);
        kept.several.name = name;
        kept.several.aside = true;
        kept.several.outputs = self.several.outputs.clone();
        Some(kept)
    }

    pub(crate) fn restore_previous(&mut self, old: Server) {
        (self.source, self.settings, self.dir, self.out) = (old.source, old.settings, old.dir, old.out);
        (self.history, self.compared, self.textures) = (old.history, old.compared, old.textures);
    }

    /// A successful replacement may retire an older automatic backup. A failed
    /// request must not take any existing slot, even if the old name matches.
    pub(crate) fn retain_previous(&mut self, kept: Server, success: bool, short: bool) -> String {
        let draft = !success && !self.current_was_kept();
        let name = kept.several.name.clone();
        let others = &mut self.several.others;
        let same = others.iter().position(|s| s.several.name == name);
        if same.is_some() || others.len() >= KEPT {
            let slot = same.or_else(|| others.iter().position(|s| s.several.aside));
            if let Some(i) = slot.filter(|&i| success && others[i].several.aside) {
                others.remove(i);
            } else {
                let why = if same.is_some() { format!("Model '{name}' already exists.") } else { "The model list is full.".into() };
                if draft {
                    self.restore_previous(kept);
                    return format!("{why} The draft was not kept. The previous model is still current.\n");
                }
                // A pack can fail after the primary output has already committed.
                return format!("{why} The previous model was not retained as '{name}'.\n");
            }
        }
        others.push(kept);
        if success && short { return format!("\nKept model '{name}'."); }
        format!("The model before this one is kept as model '{name}'. Working on several at once? Give each its own model name in every call.\n")
    }

    /// Shutdown skips large scene destructors. Explicitly release disk-backed
    /// comparisons, including the ones that belong to retained models.
    pub(crate) fn clear_comparisons(&mut self) {
        self.compared = Default::default();
        for other in &mut self.several.others {
            other.clear_comparisons();
        }
    }

    /// Which other models have the statement an edit did not find.
    pub(crate) fn elsewhere(&self, args: &Value) -> Option<String> {
        let name = args["name"].as_str().filter(|_| args["model"].is_null())?;
        let has = |s: &Server| s.source.as_deref().is_some_and(|t| reze_script::split::statements(t).iter().any(|x| x.name == name));
        if has(self) {
            return None;
        }
        let found = self.several.others.iter().find(|s| has(s))?;
        Some(format!("\nThe current model is {}. Model '{1}' has '{name}': pass model '{1}' to change that one.", self.out_path().display(), found.several.name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn independent_servers_keep_their_own_default_exports() {
        for name in ["", "lamp"] {
            let mut a = Server::default();
            let mut b = Server::default();
            let run = |s: &mut Server, script: &str| {
                let args = json!({"script":script, "model":name, "picture":false});
                let result = s.call("make", &args).unwrap();
                assert_eq!(result["isError"], false, "{result}");
                s.of("look", &args).unwrap().out_path()
            };
            let one = run(&mut a, "show box(1m,1m,1m)");
            assert_eq!(one, a.default_out(name));
            let bytes = std::fs::read(&one).unwrap();
            let two = run(&mut b, "show box(2m,1m,1m)");
            assert!(std::fs::read(&one).unwrap() == bytes, "another server replaced {}", one.display());
            assert_ne!(one, two);
            let other = json!({"model":"other", "script":"show box(4m,1m,1m)", "out":one});
            assert!(a.taken("make", &other).is_err());
            assert_eq!(run(&mut a, "show box(3m,1m,1m)"), one);
            assert!(std::fs::read(&one).unwrap() != bytes);
            let args = json!({"model":name, "undo":1, "picture":false});
            let result = a.call("edit", &args).unwrap();
            assert_eq!(result["isError"], false, "{result}");
            assert!(std::fs::read(&one).unwrap() == bytes);
            let second = std::fs::read(&two).unwrap();
            assert!(bytes != second);
            for file in [one, two] {
                std::fs::remove_file(&file).unwrap();
                let _ = std::fs::remove_dir(file.parent().unwrap());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn new_outputs_under_a_linked_folder_are_the_same_target() {
        let dir = std::env::temp_dir().join(format!("reze-output-link-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::os::unix::fs::symlink(&dir, dir.join("alias")).unwrap();
        let server = Server::default();
        let args = json!({"script":"show box(1m,1m,1m)", "out":dir.join("new/file.glb"), "save":dir.join("alias/new/file.glb")});
        let result = server.taken("make", &args);
        std::fs::remove_file(dir.join("alias")).unwrap();
        std::fs::remove_dir(dir).unwrap();
        assert!(result.is_err());
    }

    #[test]
    fn failed_named_lookup_does_not_reserve_the_unnamed_output() {
        let mut server = Server::default();
        // Both names default to model.glb. The unreadable script leaves no source.
        let bad = json!({"model": "model", "file": std::env::temp_dir(), "picture": false});
        assert_eq!(server.call("make", &bad).unwrap()["isError"], true);
        assert!(server.taken("make", &json!({"script": "show box(1m,1m,1m)"})).is_ok());
    }

    #[test]
    fn new_source_or_redirected_save_releases_the_previous_live_path() {
        let mut server = Server::default();
        server.source = Some("show box(1m,1m,1m)".into());
        server.history.live = Some("followed.glb".into());
        assert!(server.taken("make", &json!({"out":"followed.glb"})).is_err());
        assert!(server.taken("make", &json!({"small":"followed.glb"})).is_err());
        assert!(server.taken("make", &json!({"out":"followed.glb", "save":"moved.rz"})).is_ok());
        assert!(server.taken("make", &json!({"out":"followed.glb", "script":"show box(2m,1m,1m)"})).is_ok());
        assert!(server.taken("make", &json!({"file":"followed.rz"})).is_ok());
    }

    #[test]
    fn ownership_includes_implicit_paths_and_cold_models() {
        let mut server = Server::default();
        let implicit = json!({"model": "model", "script": "show box(1m,1m,1m)"});
        // An unused root does not reserve a temporary file. A live one does.
        assert!(server.taken("make", &implicit).is_ok());
        server.source = Some("show box(1m,1m,1m)".into());
        assert!(server.taken("make", &implicit).is_err());
        server.out = Some("one.glb".into());
        assert!(server.taken("make", &json!({"model": "peer", "file": "one.rz"})).is_err());
        let mut cold = Server::default();
        cold.several.name = "peer".into();
        cold.out = Some("two.glb".into());
        cold.source = server.source.clone();
        cold.cool();
        server.several.others.push(cold);
        assert!(server.taken("make", &json!({"file": "two.rz"})).is_err());
        assert!(server.taken("make", &json!({"model": "peer", "file": "two.rz"})).is_ok());
    }

    #[test]
    fn flow_excerpt_reads_named_source_without_claiming_or_reordering_it() {
        let mut server = Server::default();
        server.source = Some("current".into());
        for name in ["first", "second"] {
            let mut saved = Server::default();
            saved.several.name = name.into();
            saved.several.aside = true;
            saved.source = Some(format!("source for {name}"));
            server.several.others.push(saved);
        }
        let response = server.call("excerpt", &json!({"model": "first"})).unwrap();
        assert_eq!(response["isError"], false, "{response}");
        assert!(response["content"][0]["text"].as_str().unwrap().contains("source for first"));
        assert_eq!(server.several.others[0].several.name, "first");
        assert!(server.several.others[0].several.aside);
        assert_eq!(server.call("excerpt", &json!({"model":"missing"})).unwrap()["isError"], true);
    }

    #[test]
    fn unreadable_named_make_preserves_the_oldest_owner_and_no_phantom_name() {
        let mut server = Server::default();
        for i in 0..KEPT {
            let mut model = Server::default();
            model.several.name = format!("part{i}");
            model.source = Some(format!("let n = {i}"));
            model.out = Some(format!("part{i}.glb").into());
            model.keep().unwrap();
            server.several.others.push(model);
        }
        let before = server.say();
        for name in ["unknown", "part0"] {
            let bad = json!({"model": name, "file": std::env::temp_dir(), "picture": false});
            let result = server.call("make", &bad).unwrap();
            assert_eq!(result["isError"], true, "{result}");
            assert!(result["content"][0]["text"].as_str().unwrap().contains("can't read"), "{result}");
            assert_eq!(server.say(), before);
        }
        assert_eq!(server.call("excerpt", &json!({"model":"part0"})).unwrap()["isError"], false);
        assert_eq!(server.call("excerpt", &json!({"model":"unknown"})).unwrap()["isError"], true);
        assert!(server.taken("make", &json!({"model":"other", "out":"part0.glb"})).is_err());
        let bad = json!({"model":"draft", "script":"show box(not_a_length,1m,1m)", "picture":false});
        let result = server.call("make", &bad).unwrap();
        assert_eq!(result["isError"], true, "{result}");
        assert!(result["content"][0]["text"].as_str().unwrap().contains("draft was not kept"), "{result}");
        assert_eq!(server.say(), before);
    }

    #[test]
    fn failed_named_request_keeps_warm_scenes_and_repairable_drafts() {
        let mut server = Server::default();
        let dir = std::env::temp_dir().join(format!("reze-warm-{}", std::process::id()));
        let good = json!({"model":"first", "script":"show box(1m,1m,1m)", "out":dir.join("first.glb"), "picture":false});
        let made = server.call("make", &good).unwrap();
        assert_eq!(made["isError"], false, "{made}");
        for i in 1..WARM {
            let mut model = Server::default();
            model.several.name = format!("part{i}");
            model.source = Some("show box(1m,1m,1m)".into());
            server.several.others.push(model);
        }
        let bad = json!({"model":"draft", "script":"let w = missing\nshow box(w,1m,1m)", "out":dir.join("draft.glb"), "picture":false});
        let failure = server.call("make", &bad).unwrap();
        assert_eq!(failure["isError"], true, "{failure}");
        assert!(failure["content"][0]["text"].as_str().unwrap().contains("missing"), "{failure}");
        assert_eq!(server.several.others[0].several.name, "draft");
        assert!(server.several.others[1].scene().is_ok());
        let edit = server.call("edit", &json!({"model":"draft", "name":"w", "code":"1m", "picture":false})).unwrap();
        assert_eq!(edit["isError"], false, "{edit}");
        assert_eq!(server.several.others[0].several.name, "first");
        assert!(server.several.others[0].scene().is_err());
        assert_eq!(server.several.others.last().unwrap().several.name, "draft");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_picture_measurement_can_run_before_a_named_model_exists() {
        let mut server = Server::default();
        let args = json!({"model":"unknown", "picture":"reference.png"});
        let response = server.call("compare", &args).unwrap();
        assert_eq!(response["isError"], true, "{response}");
        assert!(response["content"][0]["text"].as_str().unwrap().contains("no model 'unknown'"), "{response}");
        assert!(server.of("measure", &args).is_ok());
        assert!(server.several.others.is_empty());
    }

    fn request(server: &mut Server, tool: &str, mut args: Value, failed: bool) -> String {
        if matches!(tool, "make" | "edit") {
            args["picture"] = json!(false);
        }
        let response = server.call(tool, &args).unwrap();
        assert_eq!(response["isError"], failed, "{response}");
        let text = response["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains("the engine failed"), "{text}");
        text.into()
    }

    fn box_script(w: &str) -> String {
        format!("let w = {w}\nshow box(w, 20cm, 20cm)")
    }

    fn retained_and_live(case: &str) -> (Server, PathBuf) {
        let mut server = Server::default();
        let dir = std::env::temp_dir().join(format!("reze-aside-{case}-{}", std::process::id()));
        request(&mut server, "make", json!({"script":box_script("1m"), "out":dir.join("one.glb")}), false);
        request(&mut server, "make", json!({
            "script":box_script("2m"), "out":dir.join("two.glb"), "save":dir.join("two.rz")
        }), false);
        request(&mut server, "edit", json!({"name":"w", "code":"2.5m"}), false);
        request(&mut server, "make", json!({
            "model":"peer", "script":box_script("3m"), "out":dir.join("peer.glb")
        }), false);
        assert_eq!(server.say(), "one, peer");
        (server, dir)
    }

    #[test]
    fn failed_unnamed_save_does_not_replace_a_retained_model_or_duplicate_the_live_one() {
        let (mut server, dir) = retained_and_live("save");
        // A directory cannot be replaced by the requested script.
        let why = request(&mut server, "make", json!({
            "script":box_script("4m"), "out":dir.join("one.glb"), "save":dir
        }), true);
        assert!(why.contains("can't write") || why.contains("could not save"), "{why}");
        assert_eq!(server.say(), "one, peer");
        assert_eq!(server.out_path(), dir.join("two.glb"));
        assert!(request(&mut server, "excerpt", json!({"model":"one"}), false).contains("w = 1m"));
        assert!(request(&mut server, "excerpt", json!({}), false).contains("w = 2.5m"));
        request(&mut server, "edit", json!({"name":"w", "code":"2.75m"}), false);
        assert!(std::fs::read_to_string(dir.join("two.rz")).unwrap().contains("w = 2.75m"));
        request(&mut server, "make", json!({"script":box_script("4m"), "out":dir.join("one.glb")}), false);
        assert_eq!(server.say(), "peer, two");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_a_successful_repair_retires_the_old_output_and_keeps_the_other_models_history() {
        let (mut server, dir) = retained_and_live("repair");
        let one = dir.join("one.glb");
        let before = std::fs::read(&one).unwrap();
        let live = dir.join("two.rz");
        let why = request(&mut server, "make", json!({"script":box_script("bad_width"), "out":one}), true);
        assert!(why.contains("bad_width"), "{why}");
        assert_eq!(server.say(), "one, peer, two");
        assert!(server.history.live.is_none());
        assert_eq!(server.several.others.last().unwrap().history.live.as_ref(), Some(&live));
        assert!(request(&mut server, "excerpt", json!({"model":"two"}), false).contains("w = 2.5m"));
        let why = request(&mut server, "edit", json!({"name":"w", "code":"bad_again"}), true);
        assert!(why.contains("bad_again"), "{why}");
        assert_eq!(server.say(), "one, peer, two");
        assert!(request(&mut server, "excerpt", json!({"model":"one"}), false).contains("w = 1m"));
        assert_eq!(std::fs::read(&one).unwrap(), before);
        request(&mut server, "edit", json!({"name":"w", "code":"4m"}), false);
        assert_eq!(server.say(), "peer, two");
        let repaired = std::fs::read(&one).unwrap();
        assert_ne!(repaired, before);
        assert!(std::fs::read_to_string(&live).unwrap().contains("w = 2.5m"));
        request(&mut server, "edit", json!({"model":"two", "undo":1}), false);
        assert!(std::fs::read_to_string(&live).unwrap().contains("w = 2m"));
        assert_eq!(std::fs::read(&one).unwrap(), repaired);
        assert!(request(&mut server, "excerpt", json!({"model":"peer"}), false).contains("w = 3m"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn fill_names(server: &mut Server) {
        let others = &mut server.several.others;
        for i in others.len()..KEPT {
            let mut model = Server::default();
            model.several.name = format!("held{i}");
            model.source = Some(box_script("5m"));
            model.out = Some(format!("held{i}.glb").into());
            model.keep().unwrap();
            others.push(model);
        }
    }

    #[test]
    fn failed_replacement_at_capacity_keeps_all_names_and_the_live_model() {
        let (mut server, dir) = retained_and_live("full");
        fill_names(&mut server);
        let before = server.say();
        let one = dir.join("one.glb");
        let original = std::fs::read(&one).unwrap();
        let why = request(&mut server, "make", json!({"script":box_script("bad_width"), "out":one}), true);
        assert!(why.contains("bad_width") && why.contains("draft was not kept"), "{why}");
        assert_eq!(server.say(), before);
        assert_eq!(server.several.others.len(), KEPT);
        assert_eq!(server.out_path(), dir.join("two.glb"));
        assert!(server.scene().is_ok());
        request(&mut server, "edit", json!({"name":"w", "code":"2.75m"}), false);
        assert!(std::fs::read_to_string(dir.join("two.rz")).unwrap().contains("w = 2.75m"));
        assert_eq!(std::fs::read(&one).unwrap(), original);

        // Replacing the retained file successfully frees exactly its own slot.
        request(&mut server, "make", json!({"script":box_script("4m"), "out":one}), false);
        assert_eq!(server.several.others.len(), KEPT);
        assert_eq!(server.say(), format!("{}, two", before.strip_prefix("one, ").unwrap()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn retention_prefers_automatic_slots_and_never_displaces_an_explicit_name() {
        let mut server = Server::default();
        fill_names(&mut server);
        let backup = |name: &str| {
            let mut old = Server::default();
            old.several.name = name.into();
            old.several.aside = true;
            old
        };
        let full = server.say();
        let note = server.retain_previous(backup("old"), true, false);
        assert!(note.contains("not retained"), "{note}");
        assert_eq!(server.say(), full);
        server.several.others[1].several.aside = true;
        let note = server.retain_previous(backup("held0"), true, false);
        assert!(note.contains("already exists"), "{note}");
        assert_eq!(server.say(), full);
        server.retain_previous(backup("old"), true, false);
        assert_eq!(server.several.others.len(), KEPT);
        assert_eq!(server.say(), format!("{}, old", full.replacen("held1, ", "", 1)));

        // An explicitly named addition also takes the automatic slot first.
        let mut new = Server::default();
        new.several.name = "manual".into();
        server.several.others.push(new);
        server.finish_selection(Selection { previous: None }, None);
        assert_eq!(server.several.others.len(), KEPT);
        assert_eq!(server.say(), format!("{}, manual", full.replacen("held1, ", "", 1)));
    }

    #[test]
    fn undo_of_a_broken_replacement_resumes_the_last_followed_script() {
        for (model, same) in [("", true), ("", false), ("named", false)] {
            let dir = std::env::temp_dir().join(format!("reze-follow-{model}-{same}-{}", std::process::id()));
            let mut s = Server::default();
            let live = dir.join("chosen.rz");
            let out = dir.join("chosen.glb");
            let next = if same { out.clone() } else { dir.join("draft.glb") };
            request(&mut s, "make", json!({"model":model, "script":box_script("1m"), "save":live, "out":out}), false);
            let bad = request(&mut s, "make", json!({"model":model, "script":box_script("bad_width"), "out":next}), true);
            assert!(bad.contains("bad_width"), "{bad}");
            // The old script is detached until undo. A PNG cannot take its place.
            let why = s.taken("look", &json!({"model":model, "out":live})).unwrap_err();
            assert!(why.contains("followed script"), "{why}");
            request(&mut s, "edit", json!({"model":model, "undo":1}), false);
            request(&mut s, "edit", json!({"model":model, "name":"w", "code":"2m"}), false);
            assert!(std::fs::read_to_string(&live).unwrap().contains("w = 2m"));
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn undo_checks_a_suspended_save_against_every_owner_and_can_retry() {
        let (mut s, dir) = retained_and_live("follow-owner");
        let live = dir.join("two.rz");
        let draft = dir.join("draft.glb");
        let original = std::fs::read_to_string(&live).unwrap();
        request(&mut s, "make", json!({"script":box_script("bad_width"), "out":draft}), true);
        assert!(s.history.live.is_none());
        // Another explicit model now owns that path, even though its bytes match.
        request(&mut s, "make", json!({"model":"peer", "script":original, "out":dir.join("peer.glb"), "save":live}), false);
        assert!(s.taken("look", &json!({"model":"peer", "out":dir.join("preview.png")})).is_ok());
        let why = request(&mut s, "edit", json!({"undo":1}), true);
        assert!(why.contains("belongs to model 'peer'"), "{why}");
        assert_eq!(s.out_path(), draft);
        assert_eq!(std::fs::read_to_string(&live).unwrap(), original);
        request(&mut s, "make", json!({"model":"peer", "save":dir.join("peer.rz")}), false);
        request(&mut s, "edit", json!({"undo":1}), false);
        assert_eq!(s.history.live.as_ref(), Some(&live));
        request(&mut s, "edit", json!({"name":"w", "code":"3m"}), false);
        assert!(std::fs::read_to_string(&live).unwrap().contains("w = 3m"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_or_edited_follow_is_not_recreated_and_repair_does_not_rearm_it() {
        let (mut s, dir) = retained_and_live("follow-external");
        let live = dir.join("two.rz");
        let original = std::fs::read(&live).unwrap();
        let previous = std::fs::read(dir.join("two.glb")).unwrap();
        let draft = dir.join("draft.glb");
        request(&mut s, "make", json!({"script":box_script("bad_width"), "out":draft}), true);
        std::fs::remove_file(&live).unwrap();
        let why = request(&mut s, "edit", json!({"undo":1}), true);
        assert!(why.contains("missing") && !live.exists(), "{why}");
        let changed = box_script("9.5m");
        assert_eq!(original.len(), changed.len());
        std::fs::write(&live, &changed).unwrap();
        let why = request(&mut s, "edit", json!({"undo":1}), true);
        assert!(why.contains("changed") && s.history.live.is_none(), "{why}");
        assert_eq!(std::fs::read(dir.join("two.glb")).unwrap(), previous);
        assert_eq!(std::fs::read_to_string(&live).unwrap(), changed);
        std::fs::write(&live, &original).unwrap();
        request(&mut s, "edit", json!({"undo":1}), false);
        assert_eq!(s.history.live.as_ref(), Some(&live));

        // A successful repair starts a different model and ends the old follow.
        request(&mut s, "make", json!({"script":box_script("bad_width"), "out":draft}), true);
        request(&mut s, "edit", json!({"name":"w", "code":"4m"}), false);
        assert!(s.history.live.is_none());
        assert_eq!(std::fs::read(&live).unwrap(), original);
        std::fs::write(&live, &changed).unwrap();
        request(&mut s, "edit", json!({"undo":1}), false);
        assert!(s.history.live.is_none());
        assert_eq!(std::fs::read_to_string(&live).unwrap(), changed);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn blocked_rebuild_keeps_the_draft_and_its_multi_step_undo() {
        let (mut s, dir) = retained_and_live("follow-obstructed");
        let live = dir.join("two.rz");
        let out = dir.join("two.glb");
        let draft = dir.join("draft.glb");
        request(&mut s, "make", json!({"script":box_script("bad_width"), "out":draft}), true);
        s.cool();
        std::fs::rename(&out, dir.join("before.glb")).unwrap();
        std::fs::create_dir(&out).unwrap();
        request(&mut s, "edit", json!({"undo":2}), true);
        assert!(s.history.live.is_none());
        assert_eq!(s.out_path(), draft);
        assert!(std::fs::read_to_string(&live).unwrap().contains("w = 2.5m"));
        std::fs::remove_dir(&out).unwrap();
        std::fs::rename(dir.join("before.glb"), &out).unwrap();
        request(&mut s, "edit", json!({"undo":2}), false);
        assert_eq!(s.history.live.as_ref(), Some(&live));
        assert!(std::fs::read_to_string(&live).unwrap().contains("w = 2m"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn varying_cannot_overwrite_or_delete_a_working_model_in_the_sheet_folder() {
        let mut server = Server::default();
        let dir = std::env::temp_dir().join(format!("reze-vary-owners-{}", std::process::id()));
        let sheet = dir.join("desk-variants");
        let picked = sheet.join("A2.glb");
        request(&mut server, "make", json!({"model":"pick", "script":box_script("3m"), "out":picked}), false);
        request(&mut server, "make", json!({"model":"desk", "script":box_script("1m"), "out":dir.join("desk.glb")}), false);
        let before = std::fs::read(&picked).unwrap();
        // A2 would be overwritten on success and removed if only A1 builds.
        for value in ["2m", "bad_width"] {
            let why = request(&mut server, "vary", json!({"model":"desk","set":{"w":["1m",value]}}), true);
            assert!(why.contains("A2.glb") && why.contains("another output folder"), "{why}");
            assert_eq!(std::fs::read(&picked).unwrap(), before);
            assert!(!sheet.join("A1.glb").exists());
        }
        // Unrelated files in the same folder must still be allowed.
        assert!(server.taken("vary", &json!({"model":"desk","set":{"w":["2m"]}})).is_ok());
        assert!(server.taken("vary", &json!({"model":"desk","set":{"w":["1m","2m"]},"out":dir.join("other")})).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn compare_protects_a_retained_glb_and_look_protects_the_last_good_named_export() {
        let mut server = Server::default();
        let dir = std::env::temp_dir().join(format!("reze-side-owners-{}", std::process::id()));
        let old = dir.join("compared.glb");
        let named = dir.join("chair.glb");
        request(&mut server, "make", json!({"script":box_script("1m"), "out":old}), false);
        request(&mut server, "make", json!({"script":box_script("2m"), "out":dir.join("desk.glb")}), false);
        request(&mut server, "make", json!({"model":"chair", "script":box_script("3m"), "out":named}), false);
        let before = std::fs::read(&old).unwrap();
        let why = request(&mut server, "compare", json!({
            "model":"chair", "picture":"ref.png", "out":dir.join("unused/..")
        }), true);
        assert!(why.contains("compared.glb") && why.contains("another output folder"), "{why}");
        assert_eq!(std::fs::read(&old).unwrap(), before);
        assert!(!dir.join("unused").exists());
        let before = std::fs::read(&named).unwrap();
        request(&mut server, "make", json!({"model":"chair", "script":box_script("bad_width"), "out":dir.join("draft.glb")}), true);
        for model in ["chair", ""] {
            let why = request(&mut server, "look", json!({"model":model, "out":named}), true);
            assert!(why.contains("another PNG file"), "{why}");
        }
        assert_eq!(std::fs::read(&named).unwrap(), before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn hard_linked_preview_or_sheet_paths_cannot_truncate_another_model() {
        let (mut s, dir) = retained_and_live("linked-side-files");
        let out = dir.join("peer.glb");
        let live = dir.join("two.rz");
        std::fs::hard_link(&out, dir.join("preview.png")).unwrap();
        std::fs::hard_link(&live, dir.join("B3.glb")).unwrap();
        let before = (std::fs::read(&out).unwrap(), std::fs::read(&live).unwrap());
        let why = request(&mut s, "look", json!({"out":dir.join("preview.png")}), true);
        assert!(why.contains("another PNG file"), "{why}");
        let axes = json!({"h":["1m","2m"],"w":["1m","2m","3m"]});
        let why = s.taken("vary", &json!({"out":dir,"set":axes})).unwrap_err();
        assert!(why.contains("two.rz") && why.contains("another output folder"), "{why}");
        assert_eq!((std::fs::read(&out).unwrap(), std::fs::read(&live).unwrap()), before);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
