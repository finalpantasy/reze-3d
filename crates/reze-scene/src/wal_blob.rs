//! Immutable encoded-byte sidecars for WAL references. No source paths in references.
//! Requires trusted, exclusively administered local WAL parent/directory. Detects
//! static symlinks and ordinary replacement; not a hostile same-user fs sandbox.
//! Unix supports directory synchronization. Windows process-kill support is a disabled-by-default
//! candidate for local fixed NTFS only; it is not power-loss durability.
use reze_types::{RezeError, RezeResult};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub const MAX_BLOB_BYTES: u64 = 512 * 1024 * 1024;
static TEMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlobKind {
    RawGlb,
    ImportedPng,
    ImportedJpeg,
    SceneFrame,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlobRef {
    pub sha256: String,
    pub len: u64,
    pub kind: BlobKind,
}
#[cfg(not(all(windows, feature = "wal-windows-ntfs-process-kill")))]
#[derive(Debug, Clone)]
pub struct BlobStore {
    root: PathBuf,
    identity: Metadata,
}
fn named(what: &str, path: &Path, error: impl std::fmt::Display) -> RezeError {
    RezeError::io(format!("WAL blob {what} '{}': {error}", path.display()))
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn is_digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn same_identity(a: &Metadata, b: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev() && a.ino() == b.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        false
    }
}
fn sync_dir(path: &Path) -> RezeResult<()> {
    #[cfg(unix)]
    {
        File::open(path).and_then(|f| f.sync_all())
            .map_err(|e| named("directory sync", path, e))
    }
    #[cfg(windows)]
    { Err(named("Windows process-kill unsupported", path, "durable imported WAL blobs disabled pending owner Windows NTFS process-kill acceptance")) }
    #[cfg(not(any(unix, windows)))]
    { Err(named("directory sync", path, "unsupported durable directory synchronization on this platform")) }
}
/// Test-only process crash barrier. Default production builds cannot activate it.
#[cfg(feature="wal-test-barrier")]
pub fn wal_blob_test_boundary(stage: &str) {
    use std::{env, process, thread, time::Duration};
    if env::var("REZE_WAL_TEST_BOUNDARY").ok().as_deref() != Some(stage) { return; }
    let target = env::var("REZE_WAL_TEST_BOUNDARY_N").ok().and_then(|n| n.parse::<u64>().ok()).unwrap_or(1);
    static OCCURRENCE: AtomicU64 = AtomicU64::new(0);
    if OCCURRENCE.fetch_add(1, Ordering::Relaxed) + 1 != target { return; }
    let (Some(ready), Some(release)) = (env::var_os("REZE_WAL_TEST_BOUNDARY_READY"), env::var_os("REZE_WAL_TEST_BOUNDARY_RELEASE")) else { return; };
    let ready = PathBuf::from(ready);
    let release = PathBuf::from(release);
    let temp = ready.with_extension(format!("tmp-{}", process::id()));
    let marker = serde_json::json!({"stage": stage, "pid": process::id()});
    if let Err(e) = fs::write(&temp, marker.to_string()).and_then(|_| fs::rename(&temp, &ready)) {
        eprintln!("WAL test boundary marker failed: {e}");
        let _ = fs::remove_file(temp);
        return;
    }
    while !release.exists() { thread::sleep(Duration::from_millis(10)); }
}

struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) { let _ = fs::remove_file(&self.0); }
}

#[cfg(not(all(windows, feature = "wal-windows-ntfs-process-kill")))]
impl BlobStore {
    /// WAL parent must already exist (WalWriter creates it). Blob directory
    /// is a sibling derived only from the WAL basename, never from a frame.
    pub fn beside_wal(wal: &Path) -> RezeResult<Self> {
        let name = wal.file_name().ok_or_else(|| named("invalid WAL path", wal, "missing basename"))?;
        let parent = wal.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let parent = fs::canonicalize(parent).map_err(|e| named("WAL parent", parent, e))?;
        // Fail before creating sidecars if the platform cannot prove directory durability.
        sync_dir(&parent)?;
        let mut dirname = name.to_os_string();
        dirname.push(".blobs");
        let root = parent.join(dirname);
        match fs::create_dir(&root) {
            Ok(()) => {},
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {},
            Err(e) => return Err(named("create directory", &root, e)),
        }
        let identity = fs::symlink_metadata(&root).map_err(|e| named("directory", &root, e))?;
        if !identity.is_dir() || identity.file_type().is_symlink() {
            return Err(named("directory", &root, "expected a real non-symlink directory"));
        }
        if fs::canonicalize(&root).map_err(|e| named("directory", &root, e))? != root {
            return Err(named("directory", &root, "canonical containment mismatch"));
        }
        sync_dir(&root)?;
        sync_dir(&parent)?;
        Ok(Self { root, identity })
    }

    /// Called only under the exclusive WAL writer lock, after complete replay succeeds.
    /// Never create a directory to clean, recurse, follow links, or touch unknown files.
    pub fn cleanup_existing(wal: &Path, live: &BTreeSet<String>) -> RezeResult<()> {
        let name = wal.file_name().ok_or_else(|| named("invalid WAL path", wal, "missing basename"))?;
        let parent = wal.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let mut dirname = name.to_os_string();
        dirname.push(".blobs");
        let candidate = parent.join(dirname);
        match fs::symlink_metadata(&candidate) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(named("cleanup metadata", &candidate, e)),
            Ok(_) => {}
        }
        let store = Self::beside_wal(wal)?;
        let mut removed = false;
        for entry in fs::read_dir(&store.root).map_err(|e| named("cleanup directory", &store.root, e))? {
            let entry = entry.map_err(|e| named("cleanup entry", &store.root, e))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue; };
            if live.contains(name) { continue; }
            let temp = name.strip_prefix(".tmp-").and_then(|s| s.split_once('-')).is_some_and(|(pid, id)| {
                !pid.is_empty() && !id.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()) && id.bytes().all(|b| b.is_ascii_digit())
            });
            let digest = is_digest(name);
            if !temp && !digest { continue; }
            let path = entry.path();
            store.check_root()?;
            let initial = fs::symlink_metadata(&path).map_err(|e| named("cleanup metadata", &path, e))?;
            if !initial.is_file() || initial.file_type().is_symlink() { continue; }
            // Don't delete arbitrary/corrupted files that merely look like digest names.
            // Stream verification without allocating the file or passing a possibly forged ref.
            if digest {
                if initial.len() == 0 || initial.len() > MAX_BLOB_BYTES { continue; }
                let reference = BlobRef { sha256: name.into(), len: initial.len(), kind: BlobKind::RawGlb };
                if store.verify_existing(&reference, &path).is_err() { continue; }
            }
            store.check_root()?;
            let current = fs::symlink_metadata(&path).map_err(|e| named("cleanup metadata", &path, e))?;
            if !current.is_file() || current.file_type().is_symlink() || !same_identity(&initial, &current) || initial.len() != current.len() {
                return Err(named("cleanup identity changed", &path, "file changed during cleanup"));
            }
            fs::remove_file(&path).map_err(|e| named("cleanup remove", &path, e))?;
            removed = true;
        }
        if removed { sync_dir(&store.root)?; }
        Ok(())
    }

    fn check_root(&self) -> RezeResult<()> {
        let m = fs::symlink_metadata(&self.root).map_err(|e| named("directory", &self.root, e))?;
        if !m.is_dir() || m.file_type().is_symlink() || !same_identity(&self.identity, &m)
            || fs::canonicalize(&self.root).map_err(|e| named("directory", &self.root, e))? != self.root {
            return Err(named("directory", &self.root, "identity or containment changed"));
        }
        Ok(())
    }
    fn path(&self, r: &BlobRef) -> RezeResult<PathBuf> {
        if !is_digest(&r.sha256) || r.len == 0 || r.len > MAX_BLOB_BYTES {
            return Err(RezeError::io(format!("WAL blob reference '{}' invalid SHA-256 or length {}", r.sha256, r.len)));
        }
        self.check_root()?;
        Ok(self.root.join(&r.sha256))
    }
    fn open_checked(&self, r: &BlobRef, p: &Path) -> RezeResult<File> {
        let m = fs::symlink_metadata(p).map_err(|e| named("missing or inaccessible", p, e))?;
        if !m.is_file() || m.file_type().is_symlink() || m.len() != r.len {
            return Err(named("integrity", p, "expected regular non-symlink file of declared length"));
        }
        let f = File::open(p).map_err(|e| named("open", p, e))?;
        let opened = f.metadata().map_err(|e| named("metadata", p, e))?;
        if !opened.is_file() || !same_identity(&m, &opened) || opened.len() != r.len {
            return Err(named("integrity", p, "file identity/length changed while opening"));
        }
        Ok(f)
    }
    fn verify_finish(&self, r: &BlobRef, p: &Path, f: &File, bytes: &[u8]) -> RezeResult<()> {
        let current = fs::symlink_metadata(p).map_err(|e| named("metadata", p, e))?;
        let opened = f.metadata().map_err(|e| named("metadata", p, e))?;
        self.check_root()?;
        if !current.is_file() || current.file_type().is_symlink() || !same_identity(&current, &opened)
            || current.len() != r.len || bytes.len() as u64 != r.len || hash(bytes) != r.sha256 {
            return Err(named("integrity", p, "SHA-256, length or identity mismatch"));
        }
        Ok(())
    }
    /// Exact encoded bytes, checked against every reference before hydration.
    pub fn load(&self, r: &BlobRef) -> RezeResult<Vec<u8>> {
        let p = self.path(r)?;
        let mut f = self.open_checked(r, &p)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(r.len as usize).map_err(|e| named("allocation", &p, e))?;
        bytes.resize(r.len as usize, 0);
        f.read_exact(&mut bytes).map_err(|e| named("read", &p, e))?;
        let mut extra = [0u8; 1];
        if f.read(&mut extra).map_err(|e| named("read", &p, e))? != 0 {
            return Err(named("integrity", &p, "length increased while loading"));
        }
        self.verify_finish(r, &p, &f, &bytes)?;
        Ok(bytes)
    }
    /// Put captured bytes without changing an existing good or bad digest path.
    /// Caller may commit reference only after this succeeds.
    pub fn put(&self, kind: BlobKind, bytes: &[u8]) -> RezeResult<BlobRef> {
        if bytes.is_empty() || bytes.len() as u64 > MAX_BLOB_BYTES {
            return Err(RezeError::io("WAL blob empty or exceeds 512 MiB"));
        }
        let r = BlobRef { sha256: hash(bytes), len: bytes.len() as u64, kind };
        let p = self.path(&r)?;
        match fs::symlink_metadata(&p) {
            Ok(_) => { self.verify_existing(&r, &p)?; return Ok(r); }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {},
            Err(e) => return Err(named("metadata", &p, e)),
        }
        let (mut f, temp) = loop {
            let n = TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let t = self.root.join(format!(".tmp-{}-{n}", std::process::id()));
            match OpenOptions::new().write(true).create_new(true).open(&t) {
                Ok(f) => break (f, TempFile(t)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(named("create temporary", &t, e)),
            }
        };
        f.write_all(bytes).and_then(|_| f.flush()).and_then(|_| f.sync_all())
            .map_err(|e| named("write/sync", &temp.0, e))?;
        self.check_root()?;
        #[cfg(feature="wal-test-barrier")]
        wal_blob_test_boundary("before_blob_publish");
        match fs::hard_link(&temp.0, &p) {
            Ok(()) => {},
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                self.verify_existing(&r, &p)?;
            }
            Err(e) => return Err(named("publish no-clobber", &p, e)),
        }
        // Remove staging name before syncing the published directory entry.
        fs::remove_file(&temp.0).map_err(|e| named("remove temporary", &temp.0, e))?;
        drop(temp);
        self.check_root()?;
        sync_dir(&self.root)?;
        #[cfg(feature="wal-test-barrier")]
        wal_blob_test_boundary("after_blob_publish");
        Ok(r)
    }
    fn verify_existing(&self, r: &BlobRef, p: &Path) -> RezeResult<()> {
        let mut f = self.open_checked(r, p)?;
        // Stream the verification rather than allocate another full encoded image.
        let mut h = Sha256::new();
        let mut n = 0u64;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let got = f.read(&mut buf).map_err(|e| named("read", p, e))?;
            if got == 0 { break; }
            n += got as u64;
            if n > r.len { return Err(named("integrity", p, "length increased")); }
            h.update(&buf[..got]);
        }
        let current = fs::symlink_metadata(p).map_err(|e| named("metadata", p, e))?;
        let opened = f.metadata().map_err(|e| named("metadata", p, e))?;
        self.check_root()?;
        if current.file_type().is_symlink() || !current.is_file() || !same_identity(&current, &opened)
            || current.len() != r.len || n != r.len || format!("{:x}",h.finalize()) != r.sha256 {
            return Err(named("integrity", p, "SHA-256, length or identity mismatch"));
        }
        // Another writer may have linked but not synced its directory yet.
        f.sync_all().map_err(|e| named("sync existing", p, e))?;
        sync_dir(&self.root)
    }
}
#[cfg(all(test, unix))]
#[path="wal_blob_tests.rs"]
mod tests;

#[cfg(all(windows, feature = "wal-windows-ntfs-process-kill"))]
#[path = "wal_blob_windows.rs"]
mod windows_impl;
#[cfg(all(windows, feature = "wal-windows-ntfs-process-kill"))]
pub use windows_impl::BlobStore;
