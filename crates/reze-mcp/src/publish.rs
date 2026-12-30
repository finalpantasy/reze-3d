//! Stage the editable source and its GLB beside their final paths.
//! No full-size copy of the previous GLB is needed.

use reze_files::Out;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub(crate) enum Failure {
    Build(String),
    Input(String),
    Save(String),
}

impl From<String> for Failure {
    fn from(reason: String) -> Self {
        Self::Build(reason)
    }
}

impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Build(reason) | Failure::Input(reason) => reason,
            Failure::Save(reason) => format!("could not save the variant: {reason}"),
        }
    }
}

/// Check all destinations together, before publishing even the primary model.
/// Keep only destination handles open. A build may have read many files.
pub(crate) fn protect_inputs<'a>(
    read: impl IntoIterator<Item = &'a Path>,
    out: &Path,
    save: Option<&Path>,
    small: Option<&Path>,
) -> Result<(), Failure> {
    let mut inputs = read.into_iter().peekable();
    if inputs.peek().is_none() {
        return Ok(());
    }
    let outputs: Vec<_> = [("out", Some(out)), ("save", save), ("small", small)]
        .into_iter()
        .filter_map(|(name, p)| p.map(|path| (name, path, crate::several::output_key(path), reze_files::file_identity(path))))
        .collect();
    let need_id = outputs.iter().any(|(_, _, _, id)| id.is_some());
    for input in inputs {
        let key = crate::several::output_key(input);
        let handle = if need_id { reze_files::file_identity(input) } else { None };
        if let Some((field, path, _, _)) = outputs.iter().find(|(_, _, output, id)| {
            *output == key || (id.is_some() && *id == handle)
        }) {
            return Err(Failure::Input(format!(
                "{field} '{}' would overwrite an input to this build ('{}'). Choose another {field} path.",
                path.display(), input.display()
            )));
        }
    }
    Ok(())
}

pub(crate) struct Follow {
    script: Option<Out>,
    backup: Option<Out>,
    save: PathBuf,
    before: Option<reze_files::Digest>,
}

fn stage(path: &Path, data: &[u8]) -> io::Result<Out> {
    let file = Out::new(path)?;
    fs::write(file.path(), data)?;
    Ok(file)
}

fn changed(save: &Path) -> Failure {
    Failure::Save(format!(
        "the followed script '{}' changed outside Reze or is missing. Load it with make(file, save) or choose a different save.",
        save.display()
    ))
}

impl Follow {
    pub(crate) fn prepare(out: &Path, save: &Path, source: &str, expected: Option<reze_files::Digest>) -> Result<Self, Failure> {
        let fail = |e: io::Error| Failure::Save(format!("'{}': {e}", save.display()));
        if let Some(parent) = save.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(fail)?;
        }
        // Resolve aliases after creating both folders, even for brand new files.
        let entry = |p: &Path| p.canonicalize().ok().or_else(|| {
            let parent = p.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            Some(parent.canonicalize().ok()?.join(p.file_name()?))
        });
        if entry(out) == entry(save) {
            return Err(Failure::Save("save must be another file than the model itself".into()));
        }
        for path in [out, save] {
            if path.exists() && !path.is_file() {
                return Err(Failure::Save(format!("'{}' is not a regular file", path.display())));
            }
        }
        let previous = match fs::read(save) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(fail(e)),
        };
        let before = previous.as_deref().map(reze_files::digest_bytes);
        let mut pair = Self { script: None, backup: None, save: save.to_owned(), before };
        if previous.as_deref() != Some(source.as_bytes()) {
            // Reloading the file with make(file, save) needs no write. An
            // implicit rebuild must never replace edits made in another app.
            if expected.is_some() && expected != before {
                return Err(changed(save));
            }
            pair.script = Some(stage(save, source.as_bytes()).map_err(fail)?);
            pair.backup = previous.as_deref().map(|b| stage(save, b)).transpose().map_err(fail)?;
        }
        Ok(pair)
    }

    pub(crate) fn commit(self, model: Out) -> Result<(), Failure> {
        // A long build may have raced an editor since preparation. Check
        // before the first rename, including a first save to a new path.
        let same = match self.before {
            Some(digest) => reze_files::fresh_digest(&self.save).ok() == Some(digest),
            None => fs::symlink_metadata(&self.save).is_err_and(|e| e.kind() == ErrorKind::NotFound),
        };
        if !same {
            return Err(changed(&self.save));
        }
        let changed = self.script.is_some();
        if let Some(script) = self.script {
            script.done().map_err(|e| Failure::Save(format!("'{}': {e}", self.save.display())))?;
        }
        // The final rename is the only remaining fallible operation. Restore
        // the previous script on failure, or remove a newly introduced one.
        if let Err(e) = model.done() {
            if changed {
                let restored = match self.backup {
                    Some(old) => old.done(),
                    None => fs::remove_file(&self.save),
                };
                if let Err(why) = restored {
                    return Err(Failure::Save(format!("GLB: {e}. Could not restore '{}': {why}", self.save.display())));
                }
            }
            return Err(Failure::Save(format!("GLB: {e}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_rename_restores_only_the_files_that_existed() {
        let dir = std::env::temp_dir().join(format!("reze-publish-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let out = dir.join("model.glb");
        let save = dir.join("model.rz");
        fs::write(&out, b"old model").unwrap();
        for had_script in [false, true] {
            if had_script {
                fs::write(&save, b"old script").unwrap();
            }
            // Remove the reserved GLB. Its rename must fail after the
            // new script has been installed, even on a writable filesystem.
            let pair = Follow::prepare(&out, &save, "new script", None).unwrap();
            let model = Out::new(&out).unwrap();
            fs::remove_file(model.path()).unwrap();
            assert!(pair.commit(model).is_err());
            assert_eq!(fs::read(&out).unwrap(), b"old model");
            assert_eq!(save.exists(), had_script);
            if had_script {
                assert_eq!(fs::read(&save).unwrap(), b"old script");
            }
        }
        // A failed first rename leaves the old GLB untouched too.
        let pair = Follow::prepare(&out, &save, "new script", None).unwrap();
        let model = Out::new(&out).unwrap();
        fs::write(model.path(), b"new model").unwrap();
        fs::remove_file(pair.script.as_ref().unwrap().path()).unwrap();
        assert!(pair.commit(model).is_err());
        assert_eq!(fs::read(&out).unwrap(), b"old model");
        assert_eq!(fs::read(&save).unwrap(), b"old script");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_file(save).unwrap();
        fs::remove_file(out).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn changes_during_a_build_abort_before_publishing_either_file() {
        let dir = std::env::temp_dir().join(format!("reze-follow-race-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let out = dir.join("model.glb");
        let save = dir.join("model.rz");
        fs::write(&out, b"first model").unwrap();
        for previous in [None, Some("first"), Some("agent")] {
            if let Some(previous) = previous {
                fs::write(&save, previous).unwrap();
            }
            let pair = Follow::prepare(&out, &save, "agent", None).unwrap();
            let model = Out::new(&out).unwrap();
            fs::write(model.path(), b"second model").unwrap();
            fs::write(&save, b"human").unwrap();
            assert!(pair.commit(model).is_err());
            assert_eq!(fs::read(&out).unwrap(), b"first model");
            assert_eq!(fs::read(&save).unwrap(), b"human");
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
