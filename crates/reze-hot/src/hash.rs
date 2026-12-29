use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub fn sha256_file_opt(path: &Path) -> Result<String, String> {
    if !path.exists() {
        return Ok("MISSING".to_string());
    }
    let bytes =
        fs::read(path).map_err(|e| format!("failed reading '{}': {e}", path.display()))?;
    Ok(sha256_bytes(&bytes))
}

fn walk_dir_hashes(
    root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| format!("failed reading dir '{}': {e}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("dir entry error in '{}': {e}", dir.display()))?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let p = entry.path();
        if p.is_dir() {
            walk_dir_hashes(root, &p, out)?;
        } else if p.is_file() {
            let rel = p
                .strip_prefix(root)
                .map_err(|e| format!("strip_prefix failed: {e}"))?;
            let key = rel.to_string_lossy().replace('\\', "/");
            out.insert(key, sha256_file_opt(&p)?);
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn collect_tracked_hashes(proto_dir: &Path) -> Result<BTreeMap<String, String>, String> {
    collect_tracked_hashes_for_crate(proto_dir, "reze-kernel-cdylib")
}

pub fn collect_tracked_hashes_for_crate(
    proto_dir: &Path,
    crate_name: &str,
) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    let crate_cargo = format!("crates/{crate_name}/Cargo.toml");
    let mut single_files = vec![
        "Cargo.toml".to_string(),
        "Cargo.lock".to_string(),
        ".cargo/config.toml".to_string(),
        crate_cargo,
    ];
    if crate_name == "reze-kernel-cdylib" {
        single_files.push("crates/reze-kernel-abi/Cargo.toml".to_string());
    }
    for rel in single_files {
        let p = proto_dir.join(&rel);
        map.insert(rel, sha256_file_opt(&p)?);
    }
    if crate_name == "reze-kernel-cdylib" {
        let abi_src = proto_dir.join("crates/reze-kernel-abi/src");
        walk_dir_hashes(proto_dir, &abi_src, &mut map)?;
    }
    Ok(map)
}

pub fn diff_hashes(
    expected: &BTreeMap<String, String>,
    actual: &BTreeMap<String, String>,
) -> Option<String> {
    for (k, ev) in expected {
        match actual.get(k) {
            None => return Some(format!("tracked_file_removed:{k}")),
            Some(av) if av != ev => return Some(format!("hash_mismatch:{k}")),
            _ => {}
        }
    }
    for k in actual.keys() {
        if !expected.contains_key(k) {
            return Some(format!("tracked_file_added:{k}"));
        }
    }
    None
}

pub struct FileRestoreGuard {
    pub path: PathBuf,
    orig_bytes: Vec<u8>,
    pub orig_sha256: String,
    restored: bool,
}

impl FileRestoreGuard {
    pub fn new(path: PathBuf) -> Result<Self, String> {
        let orig_bytes = fs::read(&path)
            .map_err(|e| format!("failed reading '{}' for guard: {e}", path.display()))?;
        let orig_sha256 = sha256_bytes(&orig_bytes);
        Ok(Self {
            path,
            orig_bytes,
            orig_sha256,
            restored: false,
        })
    }

    pub fn orig_text(&self) -> Result<String, String> {
        String::from_utf8(self.orig_bytes.clone())
            .map_err(|e| format!("non-utf8 '{}': {e}", self.path.display()))
    }

    pub fn write_str(&self, content: &str) -> Result<(), String> {
        fs::write(&self.path, content.as_bytes())
            .map_err(|e| format!("failed writing '{}': {e}", self.path.display()))
    }

    pub fn restore(mut self) -> Result<(), String> {
        self.restore_inner()?;
        self.restored = true;
        Ok(())
    }

    fn restore_inner(&self) -> Result<(), String> {
        fs::write(&self.path, &self.orig_bytes)
            .map_err(|e| format!("failed restoring '{}': {e}", self.path.display()))?;
        let after = sha256_file_opt(&self.path)?;
        if after != self.orig_sha256 {
            return Err(format!(
                "CRITICAL SHA-256 mismatch restoring '{}': expected {}, got {}",
                self.path.display(),
                self.orig_sha256,
                after
            ));
        }
        Ok(())
    }
}

impl Drop for FileRestoreGuard {
    fn drop(&mut self) {
        if !self.restored {
            if let Err(e) = self.restore_inner() {
                eprintln!("{e}");
            }
        }
    }
}
