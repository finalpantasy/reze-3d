//! Finished shapes and textures on disk, so a script that is built again after a small change only
//! makes what changed.
//!
//! One pack file per script. It starts with the engine it belongs to and then holds records:
//! key (32 bytes), length (8), checksum (8), content. A pack from another engine, a cut off tail or
//! a damaged record is ignored and made again. Nothing here can fail a build.
//!
//! Keys name content, not scripts, so what a script's own pack lacks is taken from the other packs
//! of the folder: a copied or renamed script finds what was made before. Only the owner of a pack
//! writes to it or cuts it; the others read and check every record they take.

pub mod results;

use reze_geom::memo::{Key, Store};
use reze_ops::GeomOp;
use reze_tex::MeshBakeOptions;
use reze_tex::pages::Reservation;
use reze_types::{GeneratedTextureMaps, MeshData, RezeResult, TextureDef};
use sha2::{Digest, Sha256};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

const MAGIC: &[u8; 8] = b"REZEPCK1";
const START: u64 = 40;
const RECORD: u64 = 48;
const EXTENSION: &str = "rezepack";

// Large sets keep the metadata and three content keys in albedo, normal,
// ORM order. Small sets stay inline to avoid three extra reads per hit.
const MAP_KEYS: &[u8; 8] = b"RZPNGS01";
const SHARE_FROM: usize = 64 << 10;

fn image_key(bytes: &[u8]) -> Key {
    Sha256::new().chain_update(b"map-png").chain_update(bytes).finalize().into()
}

/// Size limits in bytes.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub entry: u64,
    pub pack: u64,
    pub folder: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Limits { entry: 64 << 20, pack: 256 << 20, folder: 8 << 30 }
    }
}

struct Pack {
    file: File,
    at: HashMap<Key, (u64, u64, u64)>,
    used: HashSet<Key>,
    end: u64,
    written: u64,
    /// What each named picture was made from last time, and what became of it.
    before: Names,
    now: Names,
    looks: Vec<Look>,
    // Replayed and requested blocks, separate from whole-map hits.
    paint_blocks: (usize, usize),
}

type Names = BTreeMap<String, (Key, Kept)>;

/// What became of something offered to the pack.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
enum Kept {
    Yes,
    TooLarge,
    /// The pack is full.
    No,
}

/// One thing asked of the cache.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// "shape", "map" or "bake".
    pub kind: &'static str,
    /// Shapes have none: one mesh is made of many.
    pub name: String,
    /// Why it had to be made; None when it was found.
    pub why: Option<&'static str>,
    pub ms: f64,
}

/// The packs of other scripts, open for reading.
#[derive(Default)]
struct Others {
    files: Vec<File>,
    /// Which file, then as in `Pack::at`.
    at: HashMap<Key, (usize, u64, u64, u64)>,
}

pub struct DiskCache {
    pack: Mutex<Pack>,
    /// Looked through when something is first missing.
    others: OnceLock<Mutex<Others>>,
    // Optional, local data. It must never displace a finished map, a shape
    // or another script's pack. Only open it when a bake needs it.
    pages: OnceLock<Option<Box<DiskCache>>>,
    reserved: std::sync::atomic::AtomicU64,
    engine: Key,
    path: PathBuf,
    limits: Limits,
}

static CURRENT: RwLock<Option<Arc<DiskCache>>> = RwLock::new(None);

/// Where packs go: REZE_CACHE_DIR, or the cache folder of this user.
pub use reze_files::cache_folder as default_folder;

/// The build that made a pack, and the fonts it had: another may shape things differently.
fn engine() -> Key {
    let mut h = Sha256::new();
    h.update(env!("CARGO_PKG_VERSION"));
    h.update(reze_tex::fonts_mark());
    if let Some(m) = std::env::current_exe().ok().and_then(|p| fs::metadata(p).ok()) {
        h.update(m.len().to_le_bytes());
        if let Some(t) = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {
            h.update(t.as_nanos().to_le_bytes());
        }
    }
    h.finalize().into()
}

fn check(bytes: &[u8]) -> u64 {
    let mut h = 0x9e37_79b9_7f4a_7c15u64 ^ bytes.len() as u64;
    let mut words = bytes.chunks_exact(8);
    for w in &mut words {
        h = (h ^ u64::from_le_bytes(w.try_into().unwrap_or_default())).wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 32;
    }
    for b in words.remainder() {
        h = (h ^ *b as u64).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

impl DiskCache {
    /// The pack of `script`. None when another process is using it or the folder cannot be written.
    pub fn open(folder: &Path, script: &Path, limits: Limits) -> Option<DiskCache> {
        fs::create_dir_all(folder).ok()?;
        let full = fs::canonicalize(script).unwrap_or_else(|_| script.to_path_buf());
        let name: String =
            Sha256::digest(full.to_string_lossy().as_bytes()).iter().take(12).map(|b| format!("{b:02x}")).collect();
        let path = folder.join(format!("{name}.{EXTENSION}"));
        let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path).ok()?;
        file.try_lock().ok()?;
        let engine = engine();
        let size = file.metadata().ok()?.len();
        let mut head = [0u8; START as usize];
        let ours = file.read_exact(&mut head).is_ok() && head[..8] == *MAGIC && head[8..] == engine;
        let mut pack = Pack {
            file,
            at: HashMap::new(),
            used: HashSet::new(),
            end: START,
            written: 0,
            before: Names::new(),
            now: Names::new(),
            looks: Vec::new(),
            paint_blocks: (0, 0),
        };
        if ours {
            pack.index(size).ok()?;
        } else {
            pack.file.set_len(0).ok()?;
            pack.file.seek(SeekFrom::Start(0)).ok()?;
            pack.file.write_all(MAGIC).ok()?;
            pack.file.write_all(&engine).ok()?;
        }
        let cache = DiskCache {
            pack: Mutex::new(pack), others: OnceLock::new(), pages: OnceLock::new(),
            reserved: 0.into(), engine, path, limits,
        };
        // only its own: the names of another script say nothing about why this one makes things
        // The diagnostic index is written against the pack limit, independently of entries.
        let names = cache.read_own(&names_key(), limits.pack).and_then(|b| serde_json::from_slice(&b).ok());
        cache.lock().before = names.unwrap_or_default();
        Some(cache)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Pack> {
        self.pack.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// From this script's pack, or from another one; this one then keeps it too.
    fn read(&self, key: &Key) -> Option<Vec<u8>> {
        self.read_own(key, self.limits.entry).or_else(|| {
            let bytes = self.borrow(key)?;
            self.write(*key, &bytes);
            Some(bytes)
        })
    }

    fn neighbors(&self) -> std::sync::MutexGuard<'_, Others> {
        self.others.get_or_init(|| Mutex::new(Others::open(&self.path, &self.engine)))
            .lock().unwrap_or_else(|e| e.into_inner())
    }

    fn borrow(&self, key: &Key) -> Option<Vec<u8>> {
        let mut others = self.neighbors();
        let (file, at, len, sum) = *others.at.get(key)?;
        if len > self.limits.entry {
            return None;
        }
        // its owner may have moved or cut it since: only the checked content counts
        content(others.files.get_mut(file)?, at, len, sum)
    }

    fn read_own(&self, key: &Key, limit: u64) -> Option<Vec<u8>> {
        let mut pack = self.lock();
        let (at, len, sum) = *pack.at.get(key)?;
        // Limits may have changed since the record was written.
        if len > limit {
            return None;
        }
        if let Some(bytes) = content(&mut pack.file, at, len, sum) {
            pack.used.insert(*key);
            return Some(bytes);
        }
        pack.at.remove(key);
        None
    }

    fn write(&self, key: Key, bytes: &[u8]) -> Kept {
        self.write_record(key, bytes, false)
    }

    fn write_record(&self, key: Key, bytes: &[u8], replace: bool) -> Kept {
        self.write_records([(key, bytes)], replace)
    }

    // Fit the missing records as a group before writing any of them. A map
    // description goes last, so an interrupted tail never publishes a new
    // description before its images. Do the checksumming outside the lock.
    fn write_records<const N: usize>(&self, records: [(Key, &[u8]); N], replace: bool) -> Kept {
        if records.iter().any(|(_, bytes)| bytes.len() as u64 > self.limits.entry) {
            return Kept::TooLarge;
        }
        let sums = records.map(|(_, bytes)| check(bytes));
        let mut pack = self.lock();
        let mut missing = [false; N];
        let mut size = 0;
        for (i, (key, bytes)) in records.iter().enumerate() {
            if records[..i].iter().any(|(seen, _)| seen == key) { continue; }
            if !replace && pack.at.get(key).is_some_and(|&(_, len, sum)| len == bytes.len() as u64 && sum == sums[i]) {
                continue;
            }
            missing[i] = true;
            size += RECORD + bytes.len() as u64;
        }
        if START + pack.written + size > self.limits.pack {
            return Kept::No;
        }
        let mut offset = pack.end;
        for (i, (key, bytes)) in records.iter().enumerate() {
            if !missing[i] { continue; }
            if pack.append(key, sums[i], bytes).is_err() {
                pack.end = offset;
                let _ = pack.file.set_len(offset);
                return Kept::No;
            }
            pack.end += RECORD + bytes.len() as u64;
        }
        for (i, (key, bytes)) in records.into_iter().enumerate() {
            // Even a pre-existing image must survive the next squeeze.
            pack.used.insert(key);
            if missing[i] {
                let len = bytes.len() as u64;
                pack.at.insert(key, (offset + RECORD, len, sums[i]));
                offset += RECORD + len;
            }
        }
        pack.written += size;
        Kept::Yes
    }

    fn maps(&self, key: &Key) -> Option<GeneratedTextureMaps> {
        let mut borrowed = false;
        let mut read = |k: &Key| self.read_own(k, self.limits.entry).or_else(|| {
            borrowed = true;
            self.borrow(k)
        });
        let bytes = read(key)?;
        let mut maps: GeneratedTextureMaps;
        if let Some(mut from) = bytes.strip_prefix(MAP_KEYS) {
            let mut next = || {
                let (key, rest) = from.split_first_chunk::<32>()?;
                from = rest;
                read(key)
            };
            let (albedo, normal, orm) = (next()?, next()?, next()?);
            maps = serde_json::from_slice(from).ok()?;
            maps.albedo_png = albedo;
            maps.normal_png = normal;
            maps.orm_png = orm;
        } else {
            let mut from = &bytes[..];
            maps = serde_json::from_slice(&bytes_of(&mut from)?).ok()?;
            maps.albedo_png = bytes_of(&mut from)?;
            maps.normal_png = bytes_of(&mut from)?;
            maps.orm_png = bytes_of(&mut from)?;
        }
        // Keep a borrowed set only after every record passed its checksum.
        if borrowed { self.keep_maps(*key, &maps); }
        Some(maps)
    }

    fn keep_maps(&self, key: Key, maps: &GeneratedTextureMaps) -> Kept {
        let bare = GeneratedTextureMaps {
            size: maps.size,
            albedo_png: Vec::new(),
            normal_png: Vec::new(),
            orm_png: Vec::new(),
            content_hash: maps.content_hash.clone(),
            stats: maps.stats.clone(),
        };
        let Ok(bare) = serde_json::to_vec(&bare) else { return Kept::No };
        let len = 4 * 8 + bare.len() + maps.albedo_png.len() + maps.normal_png.len() + maps.orm_png.len();
        // The entry budget still applies to a complete set, even if it
        // happens to share all three images with a different recipe.
        if len as u64 > self.limits.entry { return Kept::TooLarge; }
        if len >= SHARE_FROM {
            let planes = [&maps.albedo_png, &maps.normal_png, &maps.orm_png];
            let [albedo, normal, orm] = planes.map(|png| image_key(png));
            let mut record = Vec::with_capacity(MAP_KEYS.len() + 3 * 32 + bare.len());
            record.extend_from_slice(MAP_KEYS);
            for k in [albedo, normal, orm] { record.extend_from_slice(&k); }
            record.extend_from_slice(&bare);
            return self.write_records([
                (albedo, &maps.albedo_png),
                (normal, &maps.normal_png),
                (orm, &maps.orm_png),
                (key, &record),
            ], false);
        }
        let mut out = Vec::with_capacity(len);
        for part in [&bare, &maps.albedo_png, &maps.normal_png, &maps.orm_png] {
            out.extend_from_slice(&(part.len() as u64).to_le_bytes());
            out.extend_from_slice(part);
        }
        self.write(key, &out)
    }

    /// The pictures under `key`, made if they are not there.
    fn picture(
        &self,
        kind: &'static str,
        name: &str,
        key: Key,
        make: impl FnOnce() -> RezeResult<GeneratedTextureMaps>,
    ) -> RezeResult<GeneratedTextureMaps> {
        let start = Instant::now();
        let full = format!("{kind} {name}");
        let found = self.maps(&key);
        let why = found.is_none().then(|| match self.lock().before.get(&full) {
            None => "new",
            Some((old, _)) if *old != key => "changed",
            Some((_, Kept::TooLarge)) => "too large",
            Some(_) => "not kept",
        });
        let (maps, kept) = match found {
            Some(maps) => (maps, Kept::Yes),
            None => {
                let maps = make()?;
                let kept = self.keep_maps(key, &maps);
                (maps, kept)
            }
        };
        let mut pack = self.lock();
        pack.now.insert(full, (key, kept));
        pack.looks.push(Look { kind, name: name.into(), why, ms: ms(start.elapsed()) });
        Ok(maps)
    }

    /// Keeps the pack and the folder within their limits. Call once, after the build.
    pub fn close(&self) {
        self.finish_pack(self.limits.pack);
        let Some(folder) = self.path.parent() else { return };
        let room = trim(folder, self.limits.folder, Some(&self.path));
        let pages = self.pages.get().and_then(Option::as_deref);
        if let Some(pages) = pages {
            pages.finish_pack(pages.limits.pack.min(room));
        }
        trim(&folder.join("bake-pages"), room, pages.map(|p| p.path.as_path()));
    }

    fn finish_pack(&self, limit: u64) {
        let names = names_key();
        let mut pack = self.lock();
        if limit < START {
            let _ = pack.file.set_len(0);
            return;
        }
        if pack.end > limit {
            let mut keep: Vec<(Key, (u64, u64, u64))> =
                pack.at.iter().filter(|(k, _)| pack.used.contains(*k) && **k != names).map(|(k, v)| (*k, *v)).collect();
            keep.sort_by_key(|(_, (at, ..))| *at);
            if pack.squeeze(&keep, limit).is_err() {
                let _ = pack.file.set_len(0);
                return;
            }
        }
        if !pack.now.is_empty() && (pack.now != pack.before || !pack.at.contains_key(&names)) {
            let end = pack.end;
            // Ordinary records have priority over the diagnostic index.
            let kept = serde_json::to_vec(&pack.now).is_ok_and(|b| {
                end + RECORD + b.len() as u64 <= limit && pack.append(&names, check(&b), &b).is_ok()
            });
            if !kept {
                let _ = pack.file.set_len(end);
            }
        }
        // the folder loses the pack that was used longest ago, and reading leaves no mark of its own
        let _ = pack.file.set_modified(SystemTime::now());
    }

    fn pages(&self) -> Option<&Self> {
        self.pages.get_or_init(|| {
            let pack = (self.limits.pack / 4 * 3).min(self.limits.folder);
            if pack <= START + RECORD { return None; }
            let folder = self.path.parent()?.join("bake-pages");
            let limits = Limits { pack, entry: self.limits.entry.min(16 << 20), ..self.limits };
            Self::open(&folder, &self.path, limits).map(Box::new)
        }).as_deref()
    }
}

// Charge ordinary files first. Process the optional directory even when
// this run used only ordinary files and left less room for old pages.
fn trim(folder: &Path, limit: u64, active: Option<&Path>) -> u64 {
    let packs = packs_in(folder);
    let mut total: u64 = packs.iter().map(|p| p.2).sum();
    for (_, path, len) in packs {
        if total <= limit { break; }
        if Some(path.as_path()) != active && remove_idle(&path) {
            total -= len;
        }
    }
    limit.saturating_sub(total)
}

/// Finds the records of a pack without reading what is in them; gives where they end.
fn records(file: &mut File, size: u64, mut found: impl FnMut(Key, u64, u64, u64)) -> io::Result<u64> {
    let mut at = START;
    while at + RECORD <= size {
        let mut head = [0u8; RECORD as usize];
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut head)?;
        let word = |k: usize| u64::from_le_bytes(head[k..k + 8].try_into().unwrap_or_default());
        let (len, sum) = (word(32), word(40));
        let Some(next) = (at + RECORD).checked_add(len).filter(|n| *n <= size) else { break };
        let mut key = [0u8; 32];
        key.copy_from_slice(&head[..32]);
        found(key, at + RECORD, len, sum);
        at = next;
    }
    Ok(at)
}

/// What a record holds, if it is all there and whole.
fn content(file: &mut File, at: u64, len: u64, sum: u64) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(usize::try_from(len).ok()?).ok()?;
    file.take(len).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 == len && check(&bytes) == sum).then_some(bytes)
}

/// The packs of a folder, the one used longest ago first.
fn packs_in(folder: &Path) -> Vec<(Option<SystemTime>, PathBuf, u64)> {
    let Ok(files) = fs::read_dir(folder) else { return Vec::new() };
    let mut packs: Vec<_> = files
        .flatten()
        .filter(|f| f.path().extension().is_some_and(|e| e == EXTENSION))
        .filter_map(|f| f.metadata().ok().map(|m| (m.modified().ok(), f.path(), m.len())))
        .collect();
    packs.sort();
    packs
}

/// Removes a pack unless a build holds it.
fn remove_idle(path: &Path) -> bool {
    let Ok(file) = OpenOptions::new().read(true).write(true).open(path) else { return false };
    file.try_lock().is_ok() && fs::remove_file(path).is_ok()
}

impl Others {
    /// Every pack of this engine beside `own`, newest first. No lock is taken, so their owners are
    /// never turned away; where a lock also bars reading (Windows), a pack in use is passed over.
    fn open(own: &Path, engine: &Key) -> Others {
        let mut others = Others::default();
        let packs = own.parent().map(packs_in).unwrap_or_default();
        for (_, path, _) in packs.into_iter().rev().filter(|p| p.1 != own) {
            let Ok(mut file) = File::open(path) else { continue };
            let Ok(size) = file.metadata().map(|m| m.len()) else { continue };
            let mut head = [0u8; START as usize];
            if file.read_exact(&mut head).is_err() || head[..8] != *MAGIC || head[8..] != *engine {
                continue;
            }
            let (number, at) = (others.files.len(), &mut others.at);
            // what was found before a read failed is still good
            let _ = records(&mut file, size, |key, from, len, sum| {
                at.entry(key).or_insert((number, from, len, sum));
            });
            others.files.push(file);
        }
        others
    }
}

impl Pack {
    /// Finds the records, and cuts off a tail that is not whole.
    fn index(&mut self, size: u64) -> io::Result<()> {
        let at = &mut self.at;
        self.end = records(&mut self.file, size, |key, from, len, sum| {
            at.insert(key, (from, len, sum));
        })?;
        self.file.set_len(self.end)
    }

    fn append(&mut self, key: &Key, sum: u64, bytes: &[u8]) -> io::Result<()> {
        let mut head = [0u8; RECORD as usize];
        head[..32].copy_from_slice(key);
        head[32..40].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
        head[40..].copy_from_slice(&sum.to_le_bytes());
        self.file.seek(SeekFrom::Start(self.end))?;
        self.file.write_all(&head)?;
        self.file.write_all(bytes)
    }

    /// Moves the records in `keep` (in file order) to the front and drops the rest.
    fn squeeze(&mut self, keep: &[(Key, (u64, u64, u64))], limit: u64) -> io::Result<()> {
        self.end = START;
        self.at.clear();
        for (key, (at, len, sum)) in keep {
            if self.end + RECORD + len > limit {
                break;
            }
            let mut bytes = vec![0u8; *len as usize];
            self.file.seek(SeekFrom::Start(*at))?;
            self.file.read_exact(&mut bytes)?;
            self.append(key, *sum, &bytes)?;
            self.at.insert(*key, (self.end + RECORD, *len, *sum));
            self.end += RECORD + len;
        }
        self.file.set_len(self.end)
    }
}

fn names_key() -> Key {
    Sha256::digest(b"names").into()
}

fn ms(took: Duration) -> f64 {
    took.as_secs_f64() * 1e3
}

fn texture_key(def: &TextureDef) -> Option<Key> {
    let mut h = Sha256::new();
    h.update(b"texture");
    h.update(reze_tex::recipe_content_hash(def).ok()?);
    reze_tex::hash_sources(&def.recipe, &mut h).ok()?;
    Some(h.finalize().into())
}

/// Names a bake by all that shows in its pixels: the shape with its normals and UVs, the look with
/// its layers and marks, the size, the seed and every file these read. The program and the fonts
/// are in the head of the pack. None if a file can not be read; the bake then says so itself.
pub(crate) fn bake_key(mesh: &MeshData, opts: &MeshBakeOptions) -> Option<Key> {
    let mut h = Sha256::new();
    h.update(b"bake");
    for n in [mesh.positions.len(), mesh.normals.len(), mesh.uvs.len(), mesh.indices.len()] {
        h.update((n as u64).to_le_bytes());
    }
    h.update(reze_tex::bake_mesh_content_hash(mesh, opts).ok()?);
    reze_tex::hash_sources(&opts.base_recipe, &mut h).ok()?;
    Some(h.finalize().into())
}

fn bytes_of(from: &mut &[u8]) -> Option<Vec<u8>> {
    let (len, rest) = from.split_first_chunk::<8>()?;
    let (part, rest) = rest.split_at_checked(usize::try_from(u64::from_le_bytes(*len)).ok()?)?;
    *from = rest;
    Some(part.to_vec())
}

// ---------- meshes as bytes ----------

trait Word: Copy {
    const SIZE: usize;
    fn put(self, to: &mut [u8]);
    fn take(from: &[u8]) -> Self;
}
macro_rules! word {
    ($($t:ty),*) => {$(impl Word for $t {
        const SIZE: usize = size_of::<$t>();
        fn put(self, to: &mut [u8]) { to.copy_from_slice(&self.to_le_bytes()) }
        fn take(from: &[u8]) -> Self { <$t>::from_le_bytes(from.try_into().unwrap_or_default()) }
    })*};
}
word!(f32, u32, u16);
impl<T: Word + Default, const N: usize> Word for [T; N] {
    const SIZE: usize = T::SIZE * N;
    fn put(self, to: &mut [u8]) {
        to.chunks_exact_mut(T::SIZE).zip(self).for_each(|(t, v)| v.put(t));
    }
    fn take(from: &[u8]) -> Self {
        let mut out = [T::default(); N];
        out.iter_mut().zip(from.chunks_exact(T::SIZE)).for_each(|(o, b)| *o = T::take(b));
        out
    }
}

fn put<T: Word>(out: &mut Vec<u8>, v: &[T]) {
    out.extend_from_slice(&(v.len() as u64).to_le_bytes());
    let at = out.len();
    out.resize(at + v.len() * T::SIZE, 0);
    out[at..].chunks_exact_mut(T::SIZE).zip(v).for_each(|(t, v)| v.put(t));
}

fn take<T: Word>(from: &mut &[u8]) -> Option<Vec<T>> {
    let (len, rest) = from.split_first_chunk::<8>()?;
    let size = usize::try_from(u64::from_le_bytes(*len)).ok()?.checked_mul(T::SIZE)?;
    let (part, rest) = rest.split_at_checked(size)?;
    *from = rest;
    Some(part.chunks_exact(T::SIZE).map(T::take).collect())
}

fn mesh_bytes(m: &MeshData, notes: &[String]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(m.positions.len() * 32 + m.indices.len() * 14 + 128);
    m.validate_uv1().ok()?;
    out.push(m.closed as u8 | if m.uvs1.is_empty(){0}else{2});
    put(&mut out, &m.positions);
    put(&mut out, &m.normals);
    put(&mut out, &m.uvs);
    put(&mut out, &m.indices);
    put(&mut out, &m.mat_slots);
    put(&mut out, &m.tangents);
    put(&mut out, &m.joints);
    put(&mut out, &m.weights);
    put(&mut out, &m.colors);
    if !m.uvs1.is_empty(){put(&mut out,&m.uvs1);}
    out.extend(serde_json::to_vec(notes).ok()?);
    Some(out)
}

fn mesh_from(bytes: &[u8]) -> Option<(MeshData, Vec<String>)> {
    let (closed, mut from) = bytes.split_first()?;
    let f = &mut from;
    if *closed>3{return None;}
    let m = MeshData {
        closed: *closed & 1 != 0,
        positions: take(f)?,
        normals: take(f)?,
        uvs: take(f)?,
        indices: take(f)?,
        mat_slots: take(f)?,
        tangents: take(f)?,
        joints: take(f)?,
        weights: take(f)?,
        colors: take(f)?,
        uvs1: if *closed & 2!=0 {take(f)?}else{Vec::new()},
    };
    m.validate_uv1().ok()?;
    Some((m, serde_json::from_slice(from).ok()?))
}

/// Hashes JSON as it is written.
struct Hashing(Sha256);
impl Write for Hashing {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.update(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Store for DiskCache {
    fn key(&self, op: &GeomOp) -> Option<Key> {
        let mut h = io::BufWriter::new(Hashing(Sha256::new()));
        serde_json::to_writer(&mut h, op).ok()?;
        Some(h.into_inner().ok()?.0.finalize().into())
    }
    fn get(&self, key: &Key) -> Option<(MeshData, Vec<String>)> {
        let start = Instant::now();
        let found = mesh_from(&self.read(key)?)?;
        self.lock().looks.push(Look { kind: "shape", name: String::new(), why: None, ms: ms(start.elapsed()) });
        Some(found)
    }
    fn put(&self, key: Key, mesh: &MeshData, notes: &[String], took: Duration) {
        // Reading back costs about 1 ms for 2 MB. Anything made faster than that is not kept.
        let size = mesh.positions.len() * 32 + mesh.indices.len() * 14 + mesh.uvs1.len()*8;
        if took < Duration::from_micros(200) + Duration::from_nanos(size as u64 / 2) {
            return;
        }
        let kept = if size as u64 > self.limits.entry { Kept::TooLarge } else { mesh_bytes(mesh, notes).map_or(Kept::No, |b| self.write(key, &b)) };
        let why = match kept {
            Kept::Yes => "new",
            Kept::TooLarge => "too large",
            Kept::No => "not kept",
        };
        self.lock().looks.push(Look { kind: "shape", name: String::new(), why: Some(why), ms: ms(took) });
    }
}

/// Uses `cache` for every shape and texture from now on; None stops that.
pub fn set(cache: Option<DiskCache>) {
    let cache = cache.map(Arc::new);
    reze_geom::memo::set_store(cache.clone().map(|c| c as Arc<dyn Store>));
    let old = std::mem::replace(&mut *CURRENT.write().unwrap_or_else(|e| e.into_inner()), cache);
    if let Some(old) = old {
        old.close();
    }
}

fn current() -> Option<Arc<DiskCache>> {
    CURRENT.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// What was asked of the cache in use, pictures by name; None without a cache.
pub fn looks() -> Option<Vec<Look>> {
    let mut all = current()?.lock().looks.clone();
    all.sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    Some(all)
}

pub(crate) fn texture(def: &TextureDef, fits: Option<&reze_tex::scan::Fits>) -> RezeResult<GeneratedTextureMaps> {
    texture_with(def, || reze_tex::generate_with_fits(def, fits))
}

/// A scheduling hint only. A candidate in either index goes through the
/// ordinary single-map checksum, repair and diagnostic path.
pub(crate) fn missing_texture(def: &TextureDef) -> bool {
    current().is_none_or(|c| c.missing_texture(def))
}

impl DiskCache {
    fn missing_texture(&self, def: &TextureDef) -> bool {
        let Some(key) = texture_key(def) else { return false };
        if self.lock().at.contains_key(&key) { return false; }
        !self.neighbors().at.contains_key(&key)
    }
}

pub(crate) fn texture_with(
    def: &TextureDef,
    make: impl FnOnce() -> RezeResult<GeneratedTextureMaps>,
) -> RezeResult<GeneratedTextureMaps> {
    match (current(), texture_key(def)) {
        (Some(c), Some(key)) => c.picture("map", &def.id, key, make),
        _ => make(),
    }
}

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Paint<'a> {
    pages: &'a DiskCache,
    shape: Key,
    reused: AtomicUsize,
    requested: AtomicUsize,
}

impl<'a> Paint<'a> {
    fn new(pages: &'a DiskCache, shape: Key) -> Self {
        Self { pages, shape, reused: 0.into(), requested: 0.into() }
    }
    fn key(&self, block: u32) -> Key {
        Sha256::new().chain_update(b"paint-shading-1").chain_update(self.shape)
            .chain_update(block.to_le_bytes()).finalize().into()
    }
}

impl DiskCache {
    fn read_page(&self, key: &Key) -> Option<Vec<u8>> {
        self.read_own(key, self.limits.entry)
    }

    // A decoder may reject an intact but invalid payload. Replace that
    // record too, so a later edit does not need to repair it again.
    fn write_page(&self, key: Key, bytes: &[u8]) -> Kept {
        self.write_record(key, bytes, true)
    }

    fn reserve_page(&self, bytes: usize) -> Option<Reservation<'_>> {
        let len = bytes as u64;
        if len > self.limits.entry { return None; }
        let pack = self.lock();
        let available = self.limits.pack.checked_sub(START + pack.written)?;
        Reservation::take(&self.reserved, len.checked_add(RECORD)?, available.min(64 << 20))
    }

    fn paint(&self, mesh: &MeshData, opts: &MeshBakeOptions) -> RezeResult<GeneratedTextureMaps> {
        let shape = reze_tex::paint_shape(opts).and_then(|neutral| bake_key(mesh, &neutral));
        let Some((shape, pages)) = shape.and_then(|s| Some((s, self.pages()?))) else {
            return reze_tex::bake_mesh_textures(mesh, opts);
        };
        let paint = Paint::new(pages, shape);
        let maps = reze_tex::bake::bake_with_paint_cache(mesh, opts, Some(&paint))?;
        let mut pack = self.lock();
        pack.paint_blocks.0 += paint.reused.into_inner();
        pack.paint_blocks.1 += paint.requested.into_inner();
        Ok(maps)
    }
}

impl reze_tex::PaintCache for Paint<'_> {
    fn has_blocks(&self, count: u32) -> bool {
        let pages = self.pages.lock();
        !pages.at.is_empty() && (0..count).any(|i| pages.at.contains_key(&self.key(i)))
    }
    fn read(&self, block: u32) -> Option<Vec<u8>> {
        self.pages.read_page(&self.key(block))
    }
    fn missed(&self) {
        self.requested.fetch_add(1, Relaxed);
    }
    fn reused(&self) {
        self.requested.fetch_add(1, Relaxed);
        self.reused.fetch_add(1, Relaxed);
    }
    fn write(&self, block: u32, bytes: &[u8]) {
        self.pages.write_page(self.key(block), bytes);
    }
    fn reserve(&self, bytes: usize) -> Option<Reservation<'_>> {
        self.pages.reserve_page(bytes)
    }
}

/// Replayed and requested paint blocks, excluding hits on whole maps.
pub fn paint_blocks() -> Option<(usize, usize)> {
    let counts = current()?.lock().paint_blocks;
    (counts.1 > 0).then_some(counts)
}

/// Optional projection data stays in the same bounded secondary pack as paint.
pub fn bake_pages() -> Option<Arc<dyn reze_tex::pages::BakePages>> {
    let cache = current()?;
    cache.pages()?;
    Some(cache)
}

impl reze_tex::pages::BakePages for DiskCache {
    fn read(&self, key: &Key) -> Option<Vec<u8>> {
        self.pages()?.read_page(key)
    }
    fn write(&self, key: Key, data: &[u8]) {
        if let Some(pages) = self.pages() { pages.write_page(key, data); }
    }
    fn reserve(&self, bytes: usize) -> Option<Reservation<'_>> {
        self.pages()?.reserve_page(bytes)
    }
}

pub(crate) fn bake(name: &str, key: Option<Key>, mesh: &MeshData, opts: &MeshBakeOptions) -> RezeResult<GeneratedTextureMaps> {
    let make = || reze_tex::bake_mesh_textures(mesh, opts);
    match (current(), key) {
        (Some(c), Some(key)) => c.picture("bake", name, key, || c.paint(mesh, opts)),
        _ => make(),
    }
}

#[cfg(test)]
mod uv1_cache_tests {
    use super::*;
    #[test]
    fn optional_uv1_cache_payload_preserves_legacy_empty_encoding(){
        let mut m=MeshData::default();m.positions=vec![[0.,0.,0.]];m.uvs=vec![[0.2,0.3]];m.normals=vec![[0.,1.,0.]];
        let notes=vec!["fixture".to_string()];
        let legacy=mesh_bytes(&m,&notes).unwrap();
        assert_eq!(legacy[0],0);
        assert_eq!(mesh_from(&legacy).unwrap(),(m.clone(),notes.clone()));
        m.uvs1=vec![[0.4,0.8]];let data=mesh_bytes(&m,&notes).unwrap();
        assert_eq!(data[0],2);assert_eq!(data.len(),legacy.len()+16);
        assert_eq!(mesh_from(&data).unwrap(),(m.clone(),notes));
        m.uvs1.push([0.,0.]);assert!(mesh_bytes(&m,&[]).is_none());
    }
}

#[cfg(test)]
mod picture_tests {
    use super::*;

    fn maps(bytes: usize) -> GeneratedTextureMaps {
        GeneratedTextureMaps {
            size: 64,
            albedo_png: vec![1; bytes],
            normal_png: vec![2; 9],
            orm_png: vec![3; 9],
            content_hash: "x;tint=1".into(),
            stats: Default::default(),
        }
    }

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("reze-pictures-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_pigment_edit_keeps_one_copy_of_the_unchanged_images() {
        let d = folder("pigment");
        let n = 256 * 1024;
        let mut red = maps(n);
        red.normal_png = vec![2; n];
        red.orm_png = vec![3; n];
        let mut gold = red.clone();
        gold.albedo_png[n - 1] = 4;
        gold.content_hash = "gold".into();
        // Space for the four distinct images and their metadata, not six images.
        let limits = Limits { entry: 4 * n as u64, pack: 4 * n as u64 + 4096, folder: 8 << 20 };
        let open = |script: &str| DiskCache::open(&d, script.as_ref(), limits).unwrap();
        let c = open("shelf.rz");
        assert_eq!(c.keep_maps([1; 32], &red), Kept::Yes);
        assert_eq!(c.keep_maps([2; 32], &gold), Kept::Yes);
        assert_eq!(c.lock().at.len(), 6); // four images and two descriptions
        c.close();
        assert!(c.lock().file.metadata().unwrap().len() <= limits.pack);
        drop(c);
        for name in ["shelf.rz", "copy.rz"] {
            let cache = open(name);
            assert_eq!(cache.maps(&[1; 32]), Some(red.clone()));
            assert_eq!(cache.maps(&[2; 32]), Some(gold.clone()));
            cache.close();
            assert!(cache.lock().file.metadata().unwrap().len() <= limits.pack);
        }
        // A copied script now has a complete set, even without the source pack.
        let source = open("shelf.rz").path;
        fs::remove_file(source).unwrap();
        let copy = open("copy.rz");
        assert_eq!(copy.maps(&[2; 32]), Some(gold));
        assert_eq!(copy.maps(&[1; 32]), Some(red));
        drop(copy);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn damaged_shared_image_is_a_miss_until_repaired() {
        let d = folder("plane-repair");
        let open = || DiskCache::open(&d, "a.rz".as_ref(), Limits::default()).unwrap();
        let c = open();
        let a = maps(SHARE_FROM);
        let mut b = a.clone();
        b.albedo_png[0] += 1;
        let unrelated = maps(100);
        assert_eq!(c.keep_maps([1; 32], &a), Kept::Yes);
        assert_eq!(c.keep_maps([2; 32], &b), Kept::Yes);
        assert_eq!(c.keep_maps([3; 32], &unrelated), Kept::Yes);
        {
            let mut p = c.lock();
            let (at, ..) = p.at[&image_key(&a.normal_png)];
            p.file.seek(SeekFrom::Start(at)).unwrap();
            p.file.write_all(&[255]).unwrap();
        }
        drop(c);
        let c = open();
        assert!(c.maps(&[1; 32]).is_none());
        assert!(c.maps(&[2; 32]).is_none());
        assert_eq!(c.maps(&[3; 32]), Some(unrelated));
        assert_eq!(c.keep_maps([1; 32], &a), Kept::Yes);
        drop(c);
        let c = open();
        assert_eq!(c.maps(&[1; 32]), Some(a));
        assert_eq!(c.maps(&[2; 32]), Some(b));
        drop(c);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn shared_images_respect_both_limits_and_survive_compaction() {
        let d = folder("plane-limits");
        let n = SHARE_FROM;
        let mut a = maps(n);
        a.orm_png = a.normal_png.clone();
        let open = |entry, pack| DiskCache::open(&d, "a.rz".as_ref(), Limits {
            entry, pack, folder: 1 << 20,
        }).unwrap();
        let cap = n as u64 + 4096;
        for (entry, pack, why) in [(n as u64, cap, Kept::TooLarge), (cap, n as u64, Kept::No)] {
            let c = open(entry, pack);
            assert_eq!(c.keep_maps([1; 32], &a), why);
            assert_eq!(c.lock().file.metadata().unwrap().len(), START);
        }
        let c = open(cap, cap);
        assert_eq!(c.keep_maps([1; 32], &a), Kept::Yes);
        assert_eq!(c.lock().at.len(), 3); // two distinct images
        drop(c);
        let mut b = a.clone();
        b.albedo_png[n - 1] = 9;
        let c = open(cap, cap);
        // The unchanged image needs to survive even if the old set was never read.
        assert_eq!(c.keep_maps([2; 32], &b), Kept::Yes);
        assert!(c.lock().end > cap);
        c.close();
        drop(c);
        let c = open(cap, cap);
        assert!(c.lock().end <= cap);
        assert!(c.maps(&[1; 32]).is_none());
        assert_eq!(c.maps(&[2; 32]), Some(b));
        let end = c.lock().end;
        c.lock().file.set_len(end - 1).unwrap();
        drop(c);
        let c = open(cap, cap);
        assert!(c.maps(&[2; 32]).is_none());
        assert_eq!(c.keep_maps([1; 32], &a), Kept::Yes);
        assert_eq!(c.maps(&[1; 32]), Some(a));
        drop(c);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn paint_reopens_and_damage_only_rebakes_its_own_page() {
        use reze_tex::PaintCache;
        let d = folder("repaint");
        let open = || DiskCache::open(&d, "a.rz".as_ref(), Limits::default()).unwrap();
        let mesh = MeshData {
            positions: vec![[0., 0., 0.], [0.5, 0., 0.], [0., 0.75, 0.]],
            normals: vec![[0., 0., 1.]; 3],
            uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
            indices: vec![[0, 1, 2]],
            ..Default::default()
        };
        let opts = |color: f32| MeshBakeOptions {
            base_recipe: serde_json::from_value(serde_json::json!({
                "kind":"finish", "base":{"kind":"mat", "name":"paint", "colors":[[color,0.5,0.1]], "repeat":0.5},
                "layers":[{"kind":"vary","amount":0.8}, {"kind":"grime","amount":0.5}]
            })).unwrap(),
            size: 256,
            ..Default::default()
        };
        let old = opts(0.1);
        let new = opts(0.9);
        let shape = bake_key(&mesh, &reze_tex::paint_shape(&old).unwrap()).unwrap();
        let c = open();
        let first = c.paint(&mesh, &old).unwrap();
        let (reused, eligible) = c.lock().paint_blocks;
        assert!(eligible > 2 && reused == 0);
        let pages = c.pages().unwrap();
        let paint = Paint::new(pages, shape);
        let (one, two) = (paint.key(1), paint.key(2));
        let at = pages.lock().at[&one].0;
        c.close();
        drop(c);

        let c = open();
        let pages = c.pages().unwrap();
        {
            let mut pack = pages.lock();
            pack.file.seek(SeekFrom::Start(at)).unwrap();
            pack.file.write_all(&[255; 8]).unwrap();
        }
        // The other record has a good checksum but an unknown opcode.
        assert_eq!(pages.write_page(two, &[255]), Kept::Yes);
        let bad = pages.lock().at[&two].0;
        let saved = c.paint(&mesh, &new).unwrap();
        assert!(saved.albedo_png != first.albedo_png);
        assert!(saved == reze_tex::bake_mesh_textures(&mesh, &new).unwrap());
        assert_eq!(c.lock().paint_blocks, (eligible - 2, eligible));
        assert!(pages.lock().at[&one].0 > at);
        assert!(pages.lock().at[&two].0 > bad);
        c.close();
        drop(c);

        let c = open();
        assert!(c.paint(&mesh, &old).unwrap() == first);
        assert_eq!(c.lock().paint_blocks, (eligible, eligible));
        assert_eq!(c.pages().unwrap().lock().written, 0);
        c.pages().unwrap().lock().at.remove(&one).unwrap();
        assert!(c.paint(&mesh, &new).unwrap() == saved);
        assert_eq!(c.lock().paint_blocks, (2 * eligible - 1, 2 * eligible));
        drop(c);
        let other = DiskCache::open(&d, "other.rz".as_ref(), Limits::default()).unwrap();
        assert!(Paint::new(other.pages().unwrap(), shape).read(1).is_none());
        drop(other);
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn optional_page_admission_counts_headers_and_other_workers() {
        let d = folder("admission");
        let limits = Limits { entry: 10_000, pack: 12_000, folder: 16_000 };
        let c = DiskCache::open(&d, "a.rz".as_ref(), limits).unwrap();
        let p = c.pages().unwrap();
        assert!(p.reserve_page(10_001).is_none());
        assert_eq!(p.write_page([1; 32], &[1; 4_000]), Kept::Yes);
        assert_eq!(p.write_page([2; 32], &[2; 4_000]), Kept::Yes);
        assert!(p.reserve_page(1_000).is_none());
        let remaining = (p.limits.pack - START - p.lock().written - RECORD) as usize;
        let held = p.reserve_page(remaining).unwrap();
        assert!(p.reserve_page(1).is_none());
        drop(held);
        assert!(p.reserve_page(remaining).is_some());
        assert!(p.reserve_page(remaining + 1).is_none());
        assert_eq!(p.write_page([1; 32], &[3; 1_000]), Kept::No);
        assert_eq!(p.write_page([1; 32], &[4; 10_001]), Kept::TooLarge);
        assert_eq!(p.read_page(&[1; 32]).unwrap(), vec![1; 4_000]);
        c.close();
        drop(c);
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn the_name_index_cannot_overrun_a_full_pack() {
        let d = folder("index-cap");
        let limits = Limits { entry: 4096, pack: 2048, folder: 8192 };
        let open = || DiskCache::open(&d, "a.rz".as_ref(), limits).unwrap();
        let c = open();
        let name = "overlong".repeat(256);
        let saved = c.picture("map", &name, [1; 32], || Ok(maps(600))).unwrap();
        c.close();
        assert!(c.lock().file.metadata().unwrap().len() <= limits.pack);
        drop(c);
        let c = open();
        assert_eq!(c.maps(&[1; 32]).unwrap(), saved);
        drop(c);
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn optional_pages_never_displace_maps_or_their_index() {
        let d = folder("optional");
        let limits = Limits { entry: 10_000, pack: 12_000, folder: 16_000 };
        let open = |name: &str| DiskCache::open(&d, Path::new(name), limits).unwrap();
        let c = open("neighbor.rz");
        let lamp = c.picture("bake", "lamp", [4; 32], || Ok(maps(5_000))).unwrap();
        c.close();
        drop(c);
        let c = open("a.rz");
        let post = c.picture("map", "post", [5; 32], || Ok(maps(4_000))).unwrap();
        c.close();
        drop(c);

        // This build leaves the previous map unopened and fills its own
        // optional pack. Even under folder pressure, both ordinary files win.
        let c = open("a.rz");
        let pages = c.pages().unwrap();
        assert_eq!(pages.write_page([9; 32], &[9; 10_001]), Kept::TooLarge);
        assert_eq!(pages.write_page([1; 32], &[1; 4_000]), Kept::Yes);
        assert_eq!(pages.write_page([2; 32], &[2; 4_000]), Kept::Yes);
        assert_eq!(pages.write_page([3; 32], &[3; 1_000]), Kept::No);
        c.close();
        drop(c);
        let disk_usage = || packs_in(&d).into_iter().chain(packs_in(&d.join("bake-pages"))).map(|p| p.2).sum::<u64>();
        assert!(disk_usage() <= limits.folder);
        let c = open("a.rz");
        assert_eq!(c.lock().before["map post"].1, Kept::Yes);
        assert_eq!(c.maps(&[5; 32]).unwrap(), post);
        assert_eq!(c.pages().unwrap().read_page(&[1; 32]).unwrap(), vec![1; 4_000]);
        assert!(c.pages().unwrap().read_page(&[2; 32]).is_none());
        drop(c);
        let neighbor = open("neighbor.rz");
        assert_eq!(neighbor.lock().before["bake lamp"].1, Kept::Yes);
        assert_eq!(neighbor.maps(&[4; 32]).unwrap(), lamp);
        // Ordinary growth also trims idle pages when no repaint runs.
        assert_eq!(neighbor.write([6; 32], &[6; 4_000]), Kept::Yes);
        neighbor.close();
        drop(neighbor);
        assert!(disk_usage() <= limits.folder);
        assert!(packs_in(&d.join("bake-pages")).is_empty());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn only_grains_absent_from_both_indexes_should_join_a_batch() {
        let d = folder("grains");
        let open = |name: &str| DiskCache::open(&d, name.as_ref(), Limits::default()).unwrap();
        let grain = |green: f32| TextureDef {
            id: "plank".into(), size: 64, recipe: serde_json::from_value(serde_json::json!({
                "kind": "mat", "name": "wood", "repeat": 0.4,
                "colors": [[0.7, green, 0.25]], "seed": 7,
            })).unwrap(),
        };
        let old = grain(0.2);
        let edit = grain(0.3);
        let first = open("plain.rz");
        assert!(first.missing_texture(&old));
        first.picture("map", &old.id, texture_key(&old).unwrap(), || Ok(maps(64))).unwrap();
        assert!(!first.missing_texture(&old));
        first.close();
        drop(first);
        for name in ["plain.rz", "copy.rz"] {
            let cache = open(name);
            assert!(!cache.missing_texture(&old), "{name} must reuse the stored color");
            assert!(cache.missing_texture(&edit), "{name} must generate the edit");
            cache.close();
        }
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn every_picture_that_is_made_says_why() {
        let d = folder("why");
        let limits = Limits { entry: 10_000, pack: 12_000, folder: 1 << 20 };
        let run = |asks: &[(&str, u8, usize)]| -> Vec<Option<&'static str>> {
            let c = DiskCache::open(&d, "a.rz".as_ref(), limits).unwrap();
            for (name, key, bytes) in asks {
                assert_eq!(c.picture("bake", name, [*key; 32], || Ok(maps(*bytes))).unwrap(), maps(*bytes));
            }
            c.close();
            let looks = c.lock().looks.iter().map(|l| l.why).collect();
            looks
        };
        // the third finds the pack full, the fourth is too large for any pack
        let asks = [("a", 1, 5000), ("b", 2, 5000), ("c", 3, 5000), ("d", 4, 20_000)];
        assert_eq!(run(&asks), [Some("new"); 4]);
        assert_eq!(run(&asks), [None, None, Some("not kept"), Some("too large")]);
        assert_eq!(run(&[("a", 9, 100), ("b", 2, 5000)]), [Some("changed"), None]);
        // another script finds them; what it must make is new to it, not changed
        let c = DiskCache::open(&d, "z.rz".as_ref(), limits).unwrap();
        for (name, key) in [("b", 2), ("a", 8)] {
            c.picture("bake", name, [key; 32], || Ok(maps(100))).unwrap();
        }
        let why: Vec<_> = c.lock().looks.iter().map(|l| l.why).collect();
        assert_eq!(why, [None, Some("new")]);
        c.close();
        drop(c);
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn a_pack_that_is_only_read_counts_as_used() {
        let d = folder("used");
        let limits = Limits { entry: 10_000, pack: 12_000, folder: 14_000 };
        let ask = |script: &str| {
            let c = DiskCache::open(&d, script.as_ref(), limits).unwrap();
            // each script has its own picture, or one would take the other's
            c.picture("bake", "a", [script.as_bytes()[0]; 32], || Ok(maps(5000))).unwrap();
            c.close();
            let found = c.lock().looks[0].why.is_none();
            // clocks of file systems may be coarse
            std::thread::sleep(Duration::from_millis(30));
            found
        };
        assert!(!ask("a.rz") && !ask("b.rz"));
        assert!(ask("a.rz"));
        assert!(!ask("c.rz"));
        assert!(ask("a.rz"), "the pack in daily use went before the idle one");
        let _ = fs::remove_dir_all(d);
    }
}
