//! Output files that never replace what they were made from.
//!
//! Everything that reads a file says so with [`used`], and everything that writes one goes through
//! [`Out`] or [`write`]. A command turns the check on with [`guard`]. From then on, an output that
//! is one of the files read is refused, whatever name it goes by: another case, `..`, a hard link
//! or a linked folder. Outputs are written beside their place and swapped in when complete.

use same_file::Handle;
use sha2::{Digest as _, Sha256};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs::File;
use std::io::{Error, ErrorKind, Result, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// SHA-256 of what a file holds.
pub type Digest = [u8; 32];

/// The files read by a piece of work, each with what it held; None if it could not be read.
pub type Read = BTreeMap<PathBuf, Option<Digest>>;

/// Digests taken since [`new_build`], with the length and time of change they were taken at.
static KNOWN: Mutex<Option<HashMap<PathBuf, (u64, SystemTime, Digest)>>> = Mutex::new(None);

/// The build under way and the files it read so far.
static LOG: Mutex<Option<(u64, Read)>> = Mutex::new(None);

thread_local! {
    static NOTED: RefCell<Option<Read>> = const { RefCell::new(None) };
    /// The last build this thread started; 0 for one that helps whoever asks.
    static BUILD: Cell<u64> = const { Cell::new(0) };
}

/// Forgets what files held. Every build starts with this: a file can be replaced without its length
/// or time of change telling, so no digest is trusted from one build to the next.
pub fn new_build() {
    KNOWN.lock().unwrap_or_else(|e| e.into_inner()).take();
}

/// SHA-256 of a file, read once in a build. A file changed in the last seconds may still be being
/// written: it is read every time.
pub fn digest(path: &Path) -> Result<Digest> {
    let about = std::fs::metadata(path)?;
    let (len, time) = (about.len(), about.modified()?);
    let known = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((l, t, digest)) = known().as_ref().and_then(|k| k.get(path)) {
        if (*l, *t) == (len, time) {
            return Ok(*digest);
        }
    }
    let digest = fresh_digest(path)?;
    if time.elapsed().is_ok_and(|age| age > Duration::from_secs(3)) {
        known().get_or_insert_default().insert(path.to_path_buf(), (len, time, digest));
    }
    Ok(digest)
}

/// Read the file even when its length and modification time are unchanged.
/// Use for outputs that another program can replace between calls.
pub fn fresh_digest(path: &Path) -> Result<Digest> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut part = vec![0u8; 1 << 16];
    loop {
        match std::io::Read::read(&mut file, &mut part) {
            Ok(0) => break,
            Ok(n) => hash.update(&part[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(hash.finalize().into())
}

/// Hash the same bytes a consumer is about to inspect or draw.
pub fn digest_bytes(bytes: &[u8]) -> Digest {
    Sha256::digest(bytes).into()
}

/// Keeps the files this build reads from now on, until [`take_log`]: those read on this thread and
/// on every thread that never started a build, as its helpers are. Only a thread known to belong to
/// another build is left out, so a new kind of helper can not be missed.
pub fn start_log() {
    static COUNT: AtomicU64 = AtomicU64::new(1);
    let build = COUNT.fetch_add(1, Ordering::Relaxed);
    BUILD.with(|b| b.set(build));
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some((build, Read::new()));
}

/// Lets this thread help any build again. For a thread of a shared pool that started one itself.
pub fn help_any() {
    BUILD.with(|b| b.set(0));
}

pub fn take_log() -> Read {
    LOG.lock().unwrap_or_else(|e| e.into_inner()).take().map_or_else(Read::new, |(_, read)| read)
}

/// What `work` gives, and the files it read on this thread.
pub fn noting<T>(work: impl FnOnce() -> T) -> (T, Read) {
    let outer = NOTED.with(|n| n.replace(Some(Read::new())));
    let made = work();
    let read = NOTED.with(|n| n.replace(outer)).unwrap_or_default();
    if !read.is_empty() {
        NOTED.with(|n| {
            if let Some(parent) = n.borrow_mut().as_mut() {
                for (path, held) in &read {
                    parent.entry(path.clone()).or_insert(*held);
                }
            }
        });
    }
    (made, read)
}

/// True while every one of `files` holds what it held: all are read again.
pub fn unchanged(files: &Read) -> bool {
    new_build();
    files.iter().all(|(path, held)| digest(path).ok() == *held)
}

#[derive(Default)]
struct Seen {
    read: HashSet<PathBuf>,
    /// Made by this process, so free to replace even when read back.
    made: HashSet<PathBuf>,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

fn seen<T>(f: impl FnOnce(&mut Seen) -> T) -> Option<T> {
    SEEN.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(f)
}

/// Starts the check. For a command that runs once; a server that edits files in turn leaves it off.
pub fn guard() {
    SEEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Seen::default);
}

/// Notes a file that is read. Say so before reading it: what it holds now is what gets noted.
pub fn used(path: impl AsRef<Path>) {
    let mine = BUILD.with(Cell::get);
    let ours = |build: u64| mine == 0 || mine == build;
    let logging = LOG.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|(build, _)| ours(*build));
    let noting = NOTED.with(|n| n.borrow().is_some());
    if logging || noting {
        let full = std::path::absolute(path.as_ref()).unwrap_or_else(|_| path.as_ref().to_path_buf());
        let held = digest(&full).ok();
        NOTED.with(|n| n.borrow_mut().as_mut().map(|r| r.entry(full.clone()).or_insert(held).is_some()));
        if let Some((_, log)) = LOG.lock().unwrap_or_else(|e| e.into_inner()).as_mut().filter(|(build, _)| ours(*build)) {
            log.entry(full).or_insert(held);
        }
    }
    if seen(|_| ()).is_some() {
        if let Ok(full) = path.as_ref().canonicalize() {
            seen(|s| s.read.insert(full));
        }
    }
}

/// Existing files can share their contents through a hard link. Compare these
/// handles only during a single operation, releasing them before any writes.
pub fn file_identity(path: &Path) -> Option<impl PartialEq> {
    if !path.is_file() { return None; }
    Handle::from_path(path).ok()
}

// On Unix, opening an output for reading can block on a FIFO or fail on
// a write-only file. Metadata follows symlinks and identifies hard links.
fn checked_identity(path: &Path) -> Result<impl PartialEq> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = path.metadata()?;
        Ok((m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    Handle::from_path(path)
}

/// An error when `out` is one of the files read so far.
pub fn check(out: impl AsRef<Path>) -> Result<()> {
    // An editing server tracks its inputs separately. Opening an output
    // just to compare identities can even block on a pipe with no writer.
    if seen(|s| s.read.is_empty()).unwrap_or(true) {
        return Ok(());
    }
    let out = out.as_ref();
    // a file that is not there yet cannot be one of them
    let (Ok(full), Ok(this)) = (out.canonicalize(), checked_identity(out)) else { return Ok(()) };
    let hit = seen(|s| {
        if s.made.contains(&full) {
            return None;
        }
        s.read.iter().find(|p| checked_identity(p).is_ok_and(|h| h == this)).cloned()
    });
    match hit.flatten() {
        Some(_) => Err(Error::new(
            ErrorKind::InvalidInput,
            format!("'{}' is a file this is made from, and writing it would destroy it; give the output another name", out.display()),
        )),
        None => Ok(()),
    }
}

/// An output on its way: write to [`Out::path`], then [`Out::done`]. Dropped before that, it leaves
/// the old file as it was.
#[derive(Debug)]
pub struct Out {
    temp: PathBuf,
    to: PathBuf,
}

impl Out {
    /// Reserve a sibling before giving its path to a streaming writer.
    /// Open the existing path for writing.
    pub fn new(to: impl AsRef<Path>) -> Result<Out> {
        let to = to.as_ref();
        let (out, _) = Self::reserve(to).or_else(|e| {
            // Some exporters create the destination folder on first write.
            // Reserving the file now means we must do that a little earlier.
            let Some(dir) = to.parent().filter(|p| !p.as_os_str().is_empty()) else { return Err(e) };
            if e.kind() != ErrorKind::NotFound {
                return Err(e);
            }
            std::fs::create_dir_all(dir)?;
            Self::reserve(to)
        })?;
        Ok(out)
    }

    fn reserve(to: &Path) -> Result<(Out, Option<File>)> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        check(to)?;
        // a linked file is replaced where it really is
        let link = to.symlink_metadata().is_ok_and(|m| m.is_symlink());
        let to = if link { to.canonicalize()? } else { to.to_path_buf() };
        let device = to.metadata().is_ok_and(|m| !m.is_file() && !m.is_dir())
            || cfg!(windows) && to.as_os_str().eq_ignore_ascii_case("nul");
        if device {
            return Ok((Out { temp: to.clone(), to }, None));
        }
        if to.metadata().is_ok_and(|m| m.is_dir()) {
            return Err(Error::new(ErrorKind::InvalidInput, format!("'{}' is a directory", to.display())));
        }
        // Windows cannot rename over a read-only file. Refuse while staging, before
        // any other file of the same set has been replaced.
        if cfg!(windows) && to.metadata().is_ok_and(|m| m.is_file() && m.permissions().readonly()) {
            return Err(Error::new(ErrorKind::PermissionDenied, format!("'{}' is read-only", to.display())));
        }
        let file_name = to.file_name().ok_or_else(|| Error::new(ErrorKind::InvalidInput, "not a file name"))?;
        loop {
            let mut name = OsString::from(".");
            name.push(file_name);
            name.push(format!(".{}.{}.tmp", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
            let temp = to.with_file_name(name);
            // A previous process with this PID can have left files or links.
            // Never truncate them or let Drop remove a path we did not create.
            match File::create_new(&temp) {
                Ok(file) => return Ok((Out { temp, to }, Some(file))),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    /// Where to write until it is done.
    pub fn path(&self) -> &Path {
        &self.temp
    }

    /// Puts the finished file in its place.
    pub fn done(self) -> Result<()> {
        if self.temp == self.to {
            return Ok(());
        }
        // more files may have been read since
        check(&self.to)?;
        // a program reading the old file can block this for a moment
        let mut tries = 0;
        while let Err(e) = std::fs::rename(&self.temp, &self.to) {
            tries += 1;
            if tries > 100 || e.kind() != ErrorKind::PermissionDenied && e.raw_os_error() != Some(32) || self.to.is_dir() {
                return Err(e);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if let Ok(full) = self.to.canonicalize() {
            seen(|s| s.made.insert(full));
        }
        Ok(())
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        if self.temp != self.to {
            let _ = std::fs::remove_file(&self.temp);
        }
    }
}

/// Writes a whole file: the old one stays until the new one is complete and on the disk.
pub fn write(to: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    staged(to, bytes)?.done()
}

/// Write and sync a regular file without replacing the previous version
/// until [`Out::done`]. A device receives its bytes immediately.
pub fn staged(to: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<Out> {
    fill(to.as_ref(), |f| f.write_all(bytes.as_ref()))
}

fn fill(to: &Path, put: impl FnOnce(&mut File) -> Result<()>) -> Result<Out> {
    let (out, file) = Out::reserve(to)?;
    let mut f = match file {
        Some(file) => file,
        None => File::create(out.path())?, // device
    };
    put(&mut f)?;
    // else a power cut after the swap can leave an empty file under the good name
    if out.temp != out.to {
        f.sync_all()?;
    }
    drop(f);
    Ok(out)
}

/// Where things made once are kept: REZE_CACHE_DIR, or the cache folder of this user.
pub fn cache_folder() -> Option<PathBuf> {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    var("REZE_CACHE_DIR")
        .or_else(|| var("LOCALAPPDATA").map(|p| p.join("reze").join("cache")))
        .or_else(|| var("XDG_CACHE_HOME").map(|p| p.join("reze")))
        .or_else(|| var("HOME").map(|p| p.join(".cache").join("reze")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_disk_keeps_the_old_file() {
        let dir = std::env::temp_dir().join(format!("reze-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let to = dir.join("scene.json");
        write(&to, "old").unwrap();
        let e = fill(&to, |f| {
            f.write_all(b"half of the new")?;
            // A large set_len can succeed as a sparse file. Fail after a real
            // partial write, independently of file system and free space.
            Err(std::io::ErrorKind::StorageFull.into())
        })
        .unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::StorageFull);
        assert_eq!(std::fs::read(&to).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "a temporary file was left");
        write(&to, "new").unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
        std::fs::remove_file(&to).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn a_staged_file_waits_until_publication() {
        let dir = std::env::temp_dir().join(format!("reze-files-stage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let to = dir.join("scene.json");
        write(&to, "old").unwrap();
        let pending = staged(&to, "discard").unwrap();
        assert_eq!(std::fs::read(pending.path()).unwrap(), b"discard");
        assert_eq!(std::fs::read(&to).unwrap(), b"old");
        drop(pending);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(std::fs::read(&to).unwrap(), b"old");
        staged(&to, "new").unwrap().done().unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
        std::fs::remove_file(&to).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn nested_noting_propagates_reads_to_outer() {
        let dir = std::env::temp_dir().join(format!("reze-files-nest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("asset.bin");
        write(&file, b"version-1").unwrap();
        let (_, outer_read) = noting(|| {
            let ((), inner_read) = noting(|| used(&file));
            assert!(inner_read.contains_key(&file), "inner noting lost file read");
        });
        std::fs::remove_file(&file).unwrap();
        std::fs::remove_dir(&dir).unwrap();
        assert!(
            outer_read.contains_key(&file),
            "outer noting lost nested file read (causes empty SHA-256 stamp)"
        );
    }
}
