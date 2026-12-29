//! Undo, several edits in one call, and the script file that an open viewer follows.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::session::Server;
use crate::tools::Answer;

/// Writes `bytes` to `path` via a sibling temporary file + atomic rename so watchers never see a truncated file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("can't write '{}': {e}", path.display());
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(fail)?;
    }
    // Keep the same input-file protection and rename behavior as Glb::write.
    let file = reze_files::Out::new(path).map_err(fail)?;
    fs::write(file.path(), bytes).map_err(fail)?;
    file.done().map_err(fail)
}

/// How many earlier scripts `undo` can go back to.
const KEPT: usize = 32;

/// A script that built, with what is needed to build it again.
#[derive(Clone, PartialEq)]
pub(crate) struct Kept {
    source: String,
    settings: Vec<(String, String)>,
    out: Option<PathBuf>,
    dir: PathBuf,
    script_file: Option<PathBuf>,
}

/// The last successful export survives scene cooling and automatic retention.
#[derive(Clone)]
pub(crate) struct Export {
    pub(crate) out: PathBuf,
    pub(crate) len: u64,
    /// The bytes checked after any joint notes were attached.
    pub(crate) digest: reze_files::Digest,
}

#[derive(Default, Clone)]
pub(crate) struct History {
    pub(crate) export: Option<Export>,
    past: Vec<Kept>,
    now: Option<Kept>,
    /// The file `save` named; it is rewritten after every change that builds.
    pub(crate) live: Option<PathBuf>,
    /// The live file of the last successful build. A broken replacement has
    /// no active destination, but undo can resume the previous one.
    pub(crate) kept_live: Option<PathBuf>,
}

/// The statements to change: `edits`, or the single `name` and `code`.
fn changes(args: &Value) -> Result<Vec<(&str, &str)>, String> {
    let list: Vec<&Value> = match args["edits"].as_array() {
        Some(l) => l.iter().collect(),
        None => vec![args],
    };
    let read: Vec<(&str, &str)> = list.iter().filter_map(|v| Some((v["name"].as_str()?, v["code"].as_str()?))).collect();
    if list.is_empty() || read.len() != list.len() {
        return Err("edit needs 'name' and 'code', or 'edits': [{\"name\": .., \"code\": ..}], or 'undo': 1".into());
    }
    Ok(read)
}

impl History {
    /// True once something built.
    pub(crate) fn any(&self) -> bool {
        self.now.is_some()
    }
}

impl Server {
    /// A failed replacement may still be editable. Only a model that actually
    /// built belongs in the retained list under its previous file name.
    pub(crate) fn current_was_kept(&self) -> bool {
        self.history.now.as_ref().is_some_and(|k| {
            Some(&k.source) == self.source.as_ref() && k.settings == self.settings
                && k.out == self.out && k.dir == self.dir && self.history.live == self.history.kept_live
        })
    }

    /// Called after every build that worked.
    pub(crate) fn keep(&mut self) -> Result<(), String> {
        let Some(source) = self.source.clone() else { return Ok(()) };
        let new = Kept { source, settings: self.settings.clone(), out: self.out.clone(), dir: self.dir.clone(), script_file: self.script_file.clone() };
        // A followed script has already been committed with its GLB.
        if let Some(old) = self.history.now.replace(new) {
            if self.history.now.as_ref() != Some(&old) {
                self.history.past.push(old);
                if self.history.past.len() > KEPT {
                    self.history.past.remove(0);
                }
            }
        }
        self.history.kept_live = self.history.live.clone();
        Ok(())
    }

    /// Resolve the destination before switching models or changing any history.
    fn undo_target(&self, steps: usize) -> Result<(usize, &Kept), String> {
        // a script or setting that was kept though it does not build is one step on top of the last good one
        let broken = self.history.any() && !self.current_was_kept();
        let can = self.history.past.len() + usize::from(broken);
        if steps == 0 || steps > can {
            return Err(format!("undo can go back {can} steps"));
        }
        let back = steps - usize::from(broken);
        let target = if back == 0 {
            self.history.now.as_ref()
        } else {
            self.history.past.get(self.history.past.len() - back)
        };
        Ok((back, target.ok_or("nothing to undo")?))
    }

    /// A failed replacement can point at a new destination while look
    /// still shows the previous export, particularly on a named model.
    pub(crate) fn prior_output(&self) -> Option<PathBuf> {
        let last = self.history.now.as_ref()?;
        if last.out == self.out {
            return None;
        }
        Some(last.out.clone().unwrap_or_else(|| Self::default_out(&self.several.name)))
    }

    /// An active follow continues through undo. A suspended one resumes only
    /// when returning to the same output and source directory.
    fn undo_live(&self, target: &Kept) -> Option<&Path> {
        self.history.live.as_deref().or_else(|| {
            let latest = self.history.now.as_ref()?;
            self.history.kept_live.as_deref().filter(|_| latest.out == target.out && latest.dir == target.dir)
        })
    }

    pub(crate) fn undo_paths(&self, steps: usize) -> Result<(PathBuf, Option<&Path>), String> {
        let (_, target) = self.undo_target(steps)?;
        let out = target.out.clone().unwrap_or_else(|| Self::default_out(&self.several.name));
        Ok((out, self.undo_live(target)))
    }

    fn undo(&mut self, steps: usize, picture: bool) -> Result<Answer, String> {
        let (back, target) = self.undo_target(steps)?;
        let live = self.undo_live(target);
        if let (None, Some(path), Some(latest)) = (&self.history.live, live, &self.history.now) {
            // The file was released while the draft was being repaired. Do not
            // silently replace a new file or recreate one the user removed.
            let unchanged = fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == latest.source.len() as u64)
                && fs::read(path).is_ok_and(|bytes| bytes.as_slice() == latest.source.as_bytes());
            if !unchanged {
                return Err(format!("Cannot resume '{}': the followed script changed or is missing. Restore it and retry undo, or use make with a different save.", path.display()));
            }
        }
        let live = live.map(Path::to_path_buf);
        let saved_past = self.history.past.clone();
        let saved_now = self.history.now.clone();
        let saved_state = (self.source.clone(), self.settings.clone(), self.out.clone(), self.dir.clone());
        let saved_script_file = self.script_file.clone();
        if back > 0 {
            self.history.past.truncate(self.history.past.len() + 1 - back);
            self.history.now = self.history.past.pop();
        }
        // keep() will install the rebuilt target. A live save may turn a
        // template with settings into different text for that same target.
        // Do not push the unrevised template back onto the undo stack.
        let Some(k) = self.history.now.take() else {
            (self.history.past, self.history.now) = (saved_past, saved_now);
            return Err("nothing to undo".into());
        };
        (self.source, self.settings, self.out, self.dir) = (Some(k.source), k.settings, k.out, k.dir);
        self.script_file = k.script_file;
        let saved_live = std::mem::replace(&mut self.history.live, live);
        let textures = self.textures.take();
        match self.build(picture) {
            Ok(mut a) => {
                a.text = format!("went back {steps}\n{}", a.text);
                Ok(a)
            }
            Err(e) => {
                (self.history.past, self.history.now) = (saved_past, saved_now);
                (self.source, self.settings, self.out, self.dir) = saved_state;
                self.script_file = saved_script_file;
                self.history.live = saved_live;
                self.textures = textures;
                Err(e.into())
            }
        }
    }

    pub(crate) fn edit(&mut self, args: &Value) -> Result<Answer, String> {
        let picture = args["picture"].as_bool().unwrap_or(true);
        if let Some(n) = args["undo"].as_u64() {
            return self.undo(n as usize, picture);
        }
        let list = changes(args)?;
        let old = self.source.clone().ok_or("nothing to edit yet; call make with a script")?;
        let mut new = old.clone();
        let mut settings = self.settings.clone();
        for (i, (name, code)) in list.iter().enumerate() {
            let (text, changed) = reze_script::split::replace_with_setting(&new, name, code).map_err(|e| {
                if list.len() == 1 { e } else { format!("edit {} ('{name}'): {e}\nNothing was changed.", i + 1) }
            })?;
            if let Some(key) = changed {
                settings.retain(|(name, _)| name != &key);
            }
            new = text;
        }
        // an edit that breaks a working script is not kept
        let was_good = self.history.now.as_ref().is_some_and(|k| k.source == old);
        let settings = std::mem::replace(&mut self.settings, settings);
        self.source = Some(new);
        let textures = self.textures.take();
        self.build(picture).map_err(|e| {
            let e = String::from(e);
            if was_good {
                self.settings = settings;
                self.textures = textures;
                self.source = Some(old);
                format!("{e}\nThe edit was not kept; the script is as before.")
            } else {
                format!("{e}\nThe edit was kept; fix the rest with more edits.")
            }
        })
    }
}
