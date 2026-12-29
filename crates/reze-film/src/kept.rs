//! Programs the driver has made from the shader, and skies, on disk, so that only the first start waits for them.
//!
//! One file for each card, driver, shader (or sky) and build of this program. It holds a mark, what it belongs to, a digest
//! and the data itself. The driver trusts what it is given, so a file that is foreign, cut off or changed is
//! ignored and made again. Nothing here can fail a picture.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const MAGIC: &[u8; 8] = b"REZEPRG1";
const START: usize = 72;
const EXTENSION: &str = "rezeprog";
/// Older files than the newest few belong to builds and drivers that are gone.
const FILES: usize = 6;

type Key = [u8; 32];

pub struct Kept { file: PathBuf, key: Key, had: Option<Key>, extension: &'static str, files: usize }

/// What the programs were made from.
pub fn key(card: &str, driver: &str, shader: &str) -> Key {
    let mut h = Sha256::new();
    for part in [card, driver, shader, env!("CARGO_PKG_VERSION")] { h.update((part.len() as u64).to_le_bytes()); h.update(part); }
    if let Some(m) = std::env::current_exe().ok().and_then(|p| std::fs::metadata(p).ok()) {
        h.update(m.len().to_le_bytes());
        if let Some(t) = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) { h.update(t.as_nanos().to_le_bytes()); }
    }
    h.finalize().into()
}

impl Kept {
    /// The place for `key` in `folder`, and what is there if it is whole.
    pub fn open(folder: &Path, card: &str, key: Key) -> (Kept, Option<Vec<u8>>) { Kept::open_as(folder, card, key, EXTENSION, FILES) }

    /// The same for files of another kind, of which the newest `files` stay.
    pub fn open_as(folder: &Path, card: &str, key: Key, extension: &'static str, files: usize) -> (Kept, Option<Vec<u8>>) {
        let name: String = key.iter().take(8).map(|b| format!("{b:02x}")).collect();
        let file = folder.join(format!("{card}_{name}.{extension}"));
        let found = std::fs::read(&file).ok().and_then(|mut all| {
            if all.len() <= START || all[..8] != *MAGIC || all[8..40] != key { return None; }
            let sum: Key = Sha256::digest(&all[START..]).into();
            // A hit already has a verified payload digest; retain it for save.
            (all[40..START] == sum).then(|| (all.split_off(START), sum))
        });
        let (data, had) = found.map_or((None, None), |(data, sum)| (Some(data), Some(sum)));
        (Kept { file, key, had, extension, files }, data)
    }

    /// Writes `data` unless it is what was read. Of several programs doing so at once, the last one's file stays, whole.
    pub fn save(&mut self, data: &[u8]) {
        let sum: Key = Sha256::digest(data).into();
        if data.is_empty() || self.had == Some(sum) { return; }
        let Some(folder) = self.file.parent() else { return };
        let all = [&MAGIC[..], &self.key, &sum, data].concat();
        if std::fs::create_dir_all(folder).is_err() || reze_files::write(&self.file, all).is_err() { return; }
        self.had = Some(sum);
        let mut old: Vec<_> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|f| (f.metadata().and_then(|m| m.modified()).ok(), f.path()))
            .filter(|(_, p)| *p != self.file && p.extension().is_some_and(|e| e == self.extension)).collect();
        old.sort();
        let extra = (old.len() + 1).saturating_sub(self.files);
        for (_, p) in old.drain(..extra) { let _ = std::fs::remove_file(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Folder { let d = std::env::temp_dir().join(format!("reze-kept-{name}-{}", std::process::id())); let _ = std::fs::remove_dir_all(&d); Folder(d) }
    }
    impl Drop for Folder { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

    #[test]
    fn gives_back_what_was_saved_and_nothing_damaged_or_foreign() {
        let d = Folder::new("damage");
        let (mut k, none) = Kept::open(&d.0, "card", [1; 32]);
        assert_eq!(none, None);
        k.save(b"programs");
        let read = |key| Kept::open(&d.0, "card", key).1;
        assert_eq!(read([1; 32]).as_deref(), Some(&b"programs"[..]));
        let good = std::fs::read(&k.file).unwrap();
        for at in 0..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 1;
            std::fs::write(&k.file, bad).unwrap();
            assert_eq!(read([1; 32]), None, "byte {at} changed");
            std::fs::write(&k.file, &good[..at]).unwrap();
            assert_eq!(read([1; 32]), None, "cut to {at}");
        }
        // Another key's file under this name.
        let mut other = [1; 32];
        other[31] = 2;
        std::fs::write(&k.file, &good).unwrap();
        assert_eq!(read(other), None);
        // A damaged file is replaced.
        std::fs::write(&k.file, b"junk").unwrap();
        Kept::open(&d.0, "card", [1; 32]).0.save(b"programs");
        assert_eq!(std::fs::read(&k.file).unwrap(), good);
    }

    #[test]
    fn verified_digest_is_kept_only_for_a_valid_hit() {
        let d = Folder::new("verified-digest");
        let key = [9; 32];
        let ext = "rezesky";
        let (mut first, none) = Kept::open_as(&d.0, "sky", key, ext, 4);
        assert!(none.is_none() && first.had.is_none());
        let original = b"first picture";
        first.save(original);
        let digest: Key = Sha256::digest(original).into();
        let expected = [&MAGIC[..], &key, &digest, original].concat();
        assert_eq!(std::fs::read(&first.file).unwrap(), expected);

        let (mut hit, data) = Kept::open_as(&d.0, "sky", key, ext, 4);
        let data = data.unwrap();
        assert_eq!(data.as_slice(), &original[..]);
        assert_eq!(hit.had, Some(digest));

        // Unchanged data is still a no-op even if another writer replaced the file
        // in the meantime. Saving data different from what this handle read still writes.
        let (mut other, _) = Kept::open_as(&d.0, "sky", key, ext, 4);
        other.save(b"other picture");
        let other_file = std::fs::read(&hit.file).unwrap();
        hit.save(&data);
        assert_eq!(std::fs::read(&hit.file).unwrap(), other_file);
        let changed = b"changed picture";
        hit.save(changed);
        let changed_digest: Key = Sha256::digest(changed).into();
        let expected = [&MAGIC[..], &key, &changed_digest, changed].concat();
        assert_eq!(std::fs::read(&hit.file).unwrap(), expected);
        assert_eq!(hit.had, Some(changed_digest));

        // A foreign full key with the same filename prefix, or a false digest,
        // must never populate had and suppress a later rebuild of the cache file.
        let mut foreign = key;
        foreign[31] ^= 1;
        let (wrong_key, none) = Kept::open_as(&d.0, "sky", foreign, ext, 4);
        assert_eq!(wrong_key.file, hit.file);
        assert!(none.is_none() && wrong_key.had.is_none());
        let mut bad = expected.clone();
        bad[40] ^= 1;
        std::fs::write(&hit.file, bad).unwrap();
        let (mut damaged, none) = Kept::open_as(&d.0, "sky", key, ext, 4);
        assert!(none.is_none() && damaged.had.is_none());
        damaged.save(changed);
        assert_eq!(std::fs::read(&hit.file).unwrap(), expected);
    }

    #[test]
    fn the_key_tells_cards_drivers_and_shaders_apart() {
        let all = [key("a", "b", "c"), key("a", "b", "d"), key("a", "x", "c"), key("x", "b", "c"), key("ab", "", "c")];
        for (i, a) in all.iter().enumerate() { for b in &all[i + 1..] { assert_ne!(a, b); } }
        assert_eq!(all[0], key("a", "b", "c"));
    }

    #[test]
    fn old_files_go() {
        let d = Folder::new("old");
        for i in 0..FILES as u8 + 4 { Kept::open(&d.0, "card", [i; 32]).0.save(&[i]); }
        assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), FILES);
        assert!(Kept::open(&d.0, "card", [FILES as u8 + 3; 32]).1.is_some(), "the newest stays");
    }

    const CHILD: &str = "REZE_KEPT_TEST_FOLDER";

    /// Runs as the other program in the test below; alone it does nothing.
    #[test]
    fn other_program() {
        let Some(d) = std::env::var_os(CHILD) else { return };
        let mine = std::process::id().to_le_bytes().repeat(50_000);
        for _ in 0..25 {
            let (mut k, found) = Kept::open(Path::new(&d), "card", [7; 32]);
            if let Some(f) = found { assert!(f.len() == mine.len() && f.chunks(4).all(|c| c == &f[..4]), "a mixed file was taken"); }
            k.save(&mine);
        }
    }

    #[test]
    fn two_programs_at_once_leave_a_whole_file() {
        let d = Folder::new("two");
        let run = || std::process::Command::new(std::env::current_exe().unwrap()).args(["kept::tests::other_program", "--exact"]).env(CHILD, &d.0).stdout(std::process::Stdio::null()).spawn().unwrap();
        let both = [run(), run()];
        for mut p in both { assert!(p.wait().unwrap().success()); }
        assert!(Kept::open(&d.0, "card", [7; 32]).1.is_some());
        assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 1, "a temporary file was left");
    }
}
