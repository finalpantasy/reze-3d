//! One picture of a material for all that is painted with it. Every coat of a look and every shape
//! that wears it can read the same tile. Limit the raw pictures retained between bakes.

use crate::recipes::{try_generate_raw_maps, RawMaps};
use reze_types::{RezeResult, TextureRecipe};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

struct Slot<T> {
    ready: OnceLock<Arc<T>>,
    maker: Mutex<()>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self { ready: OnceLock::new(), maker: Mutex::new(()) }
    }
}

impl<T> Slot<T> {
    fn idle(self: &Arc<Self>) -> bool {
        // With no outstanding claim, an empty slot is a failed attempt.
        Arc::strong_count(self) == 1 && self.ready.get().is_none_or(|m| Arc::strong_count(m) == 1)
    }

    fn get(&self, make: impl FnOnce() -> Arc<T>) -> Arc<T> {
        let Ok(raw) = self.try_get(|| Ok::<_, std::convert::Infallible>(make()));
        raw
    }

    fn try_get<E>(&self, make: impl FnOnce() -> Result<Arc<T>, E>) -> Result<Arc<T>, E> {
        if let Some(raw) = self.ready.get() { return Ok(raw.clone()); }
        // Only external callers can wait for a producer that uses Rayon.
        // Publish AFTER make returns, so a pool thread can never block in
        // OnceLock::set behind an initializer that needs that thread.
        let _guard = rayon::current_thread_index().is_none()
            .then(|| self.maker.lock().unwrap_or_else(|e| e.into_inner()));
        if let Some(raw) = self.ready.get() { return Ok(raw.clone()); }
        let raw = make()?;
        Ok(self.ready.get_or_init(|| raw).clone())
    }
}

/// A mesh bake samples the image but never reads the standalone map statistics.
pub(crate) struct Tile {
    pub albedo_rgb: Vec<u8>,
    pub surface: Surface,
}

pub(crate) enum Surface {
    Maps { normal: Vec<u8>, orm: Vec<u8> },
    Coating { normal: Normals, ao: u8, metal: u8, rough: Vec<u8> },
}

pub(crate) enum Normals {
    Flat([u8; 3]),
    Indexed { rgb: Box<[[u8; 3]; 256]>, indices: Vec<u8> },
}

impl Normals {
    fn compact(map: &[u8]) -> Option<Self> {
        let first: [u8; 3] = map.get(..3)?.try_into().ok()?;
        if map.chunks_exact(3).all(|p| p == first) {
            return Some(Self::Flat(first));
        }
        // Typical enamel normals span only a few adjacent bytes in X and Y.
        // Use their low bits as a table address, never as the normal itself.
        // Any collision, including a different Z, keeps the original RGB map.
        let mut rgb = Box::new([[0; 3]; 256]);
        let mut used = [false; 256];
        let mut indices = Vec::new();
        indices.try_reserve_exact(map.len() / 3).ok()?;
        for p in map.chunks_exact(3) {
            let index = (p[0] << 4) | (p[1] & 15);
            let i = index as usize;
            if used[i] && p != rgb[i] { return None; }
            used[i] = true;
            rgb[i].copy_from_slice(p);
            indices.push(index);
        }
        Some(Self::Indexed { rgb, indices })
    }
}

impl From<RawMaps> for Tile {
    fn from(raw: RawMaps) -> Self {
        let RawMaps { albedo_rgb, normal_rgb, orm_rgb, .. } = raw;
        // Keep texture in the paint and roughness at full resolution. A
        // single change in occlusion or metal preserves the full maps.
        let coating = orm_rgb.chunks_exact(3).next().and_then(|first| {
            let (ao, metal) = (first[0], first[2]);
            if !orm_rgb.chunks_exact(3).all(|p| p[0] == ao && p[2] == metal) {
                return None;
            }
            let normal = Normals::compact(&normal_rgb)?;
            let rough = orm_rgb.chunks_exact(3).map(|p| p[1]).collect();
            Some(Surface::Coating { normal, ao, metal, rough })
        });
        let surface = coating.unwrap_or(Surface::Maps { normal: normal_rgb, orm: orm_rgb });
        Self { albedo_rgb, surface }
    }
}

enum Picture {
    Maps(Arc<Slot<Tile>>),
    Pigment(Arc<Slot<Vec<u8>>>),
}

impl Picture {
    fn idle(&self) -> bool {
        match self {
            Self::Maps(slot) => slot.idle(),
            Self::Pigment(slot) => slot.idle(),
        }
    }
}

struct Entry {
    key: [u8; 32],
    picture: Picture,
    bytes: usize,
}

const LIMIT: usize = 256 << 20;

#[derive(Default)]
struct Tiles {
    users: usize,
    made: VecDeque<Entry>,
    bytes: usize,
}

impl Tiles {
    fn request(&mut self, key: [u8; 32], size: u32, limit: usize) -> Option<Arc<Slot<Tile>>> {
        match self.reserve(key, size, limit, false)? {
            Picture::Maps(slot) => Some(slot.clone()),
            Picture::Pigment(_) => None,
        }
    }

    fn pigment(&mut self, key: [u8; 32], size: u32, limit: usize) -> Option<Arc<Slot<Vec<u8>>>> {
        match self.reserve(key, size, limit, true)? {
            Picture::Pigment(slot) => Some(slot.clone()),
            Picture::Maps(_) => None,
        }
    }

    fn reserve(&mut self, key: [u8; 32], size: u32, limit: usize, pigment: bool) -> Option<&Picture> {
        // Replays use only albedo. Keep both kinds on the same LRU and
        // never supply a pigment tile to a bake that also needs depth.
        if let Some(i) = self.made.iter().position(|e| {
            e.key == key && matches!(e.picture, Picture::Pigment(_)) == pigment
        }) {
            let e = self.made.remove(i)?;
            self.made.push_back(e);
            return Some(&self.made.back()?.picture);
        }
        // Count the full allocation even if the finished tile compresses.
        let bytes = (size as usize).checked_pow(2)?.checked_mul(if pigment { 3 } else { 9 })?;
        let room = limit.checked_sub(bytes)?;
        while self.bytes > room {
            // Reserve pending tiles too. If all are in use, make this one
            // privately. Never wait for another bake to free a slot.
            let i = self.made.iter().position(|e| e.picture.idle())?;
            self.bytes -= self.made.remove(i)?.bytes;
        }
        let picture = if pigment {
            Picture::Pigment(Arc::default())
        } else {
            Picture::Maps(Arc::default())
        };
        self.made.push_back(Entry { key, picture, bytes });
        self.bytes += bytes;
        Some(&self.made.back()?.picture)
    }
}

static TILES: Mutex<Option<Tiles>> = Mutex::new(None);

fn tiles() -> MutexGuard<'static, Option<Tiles>> {
    TILES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Share recently used tiles until the last handle is dropped.
pub struct Shared(());

impl Shared {
    pub fn new() -> Shared {
        tiles().get_or_insert_default().users += 1;
        Shared(())
    }
}

impl Default for Shared {
    fn default() -> Self {
        Shared::new()
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let mut all = tiles();
        if let Some(t) = all.as_mut() {
            t.users -= 1;
            if t.users == 0 {
                *all = None;
            }
        }
    }
}

fn key(size: u32, recipe: &TextureRecipe) -> Option<[u8; 32]> {
    let mut h = Sha256::new();
    h.update(size.to_le_bytes());
    h.update(recipe.canonical_bytes());
    // the files as they are now: one may change while a session runs
    crate::hash_sources(recipe, &mut h).ok()?;
    Some(h.finalize().into())
}

/// While decoding a requested scan for the first time, keep the full
/// tile for the upcoming bake. Skip this when nobody will hold the
/// result, or the ordinary tile budget has no free slot.
pub(crate) fn prime_scan(size: u32, base: &TextureRecipe, fits: &crate::scan::Fits) {
    let Some(key) = key(size, base) else { return };
    let slot = tiles().as_mut().and_then(|t| t.request(key, size, LIMIT));
    if let Some(slot) = slot {
        // Priming is optional. Leave the slot empty if the tile failed,
        // so the real bake can retry and report its own error.
        let _ = slot.try_get(|| crate::scan::maps_with(size, base, Some(fits)).map(|raw| Arc::new(raw.into())));
    }
}

pub(crate) fn tile(size: u32, recipe: &TextureRecipe) -> RezeResult<Arc<Tile>> {
    let make = || try_generate_raw_maps(size, recipe).map(|raw| Arc::new(raw.into()));
    let Some(key) = key(size, recipe) else { return make() };
    let slot = tiles().as_mut().and_then(|t| t.request(key, size, LIMIT));
    slot.map_or_else(make, |slot| slot.try_get(make))
}

pub(crate) fn pigment(size: u32, recipe: &TextureRecipe, generate: impl Fn() -> Vec<u8>) -> Arc<Vec<u8>> {
    let make = || Arc::new(generate());
    let Some(key) = key(size, recipe) else { return make() };
    let slot = tiles().as_mut().and_then(|t| t.pigment(key, size, LIMIT));
    match slot {
        Some(slot) => slot.get(make),
        None => make(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::generate_raw_maps;

    #[test]
    fn budget_counts_pending_and_pinned_maps_and_replaces_the_oldest_idle_tile() {
        let look: TextureRecipe = serde_json::from_value(serde_json::json!({
            "kind":"mat", "name":"paint", "repeat":1.0, "colors":[[0.5, 0.2, 0.1]]
        })).unwrap();
        let make = || Arc::new(generate_raw_maps(64, &look).into());
        let mut t = Tiles::default();
        let limit = 2 * 64 * 64 * 9;
        let a = t.request([1; 32], 64, limit).unwrap();
        let b = t.request([2; 32], 64, limit).unwrap();
        assert!(t.request([3; 32], 64, limit).is_none());
        assert!(t.request([4; 32], u32::MAX, limit).is_none());
        assert_eq!(t.bytes, limit);
        let pinned = a.get(make);
        drop(a);
        assert!(t.request([3; 32], 64, limit).is_none());
        drop(b.get(make));
        drop(b);
        drop(pinned);
        let a = t.request([1; 32], 64, limit).unwrap();
        drop(a.get(|| panic!("lost the first tile")));
        drop(a);
        drop(t.request([3; 32], 64, limit).unwrap());
        assert_eq!(t.bytes, limit);
        assert_eq!(t.made.iter().map(|e| e.key[0]).collect::<Vec<_>>(), [1, 3]);
    }

    #[test]
    fn failed_tile_retries_and_releases_reserved_space() {
        let mut t = Tiles::default();
        let limit = 64 * 64 * 9;
        let slot = t.request([1; 32], 64, limit).unwrap();
        assert!(slot.try_get(|| Err("incomplete file")).is_err());
        assert!(slot.try_get(|| Err("second attempt")).is_err());
        assert!(t.request([2; 32], 64, limit).is_none());
        drop(slot);
        assert!(t.request([2; 32], 64, limit).is_some());
        assert_eq!(t.bytes, limit);
    }

    #[test]
    fn pigment_and_full_tiles_share_the_limit_but_never_the_slot() {
        let mut t = Tiles::default();
        let limit = 64 * 64 * 12;
        let full = t.request([1; 32], 64, limit).unwrap();
        let rgb = t.pigment([1; 32], 64, limit).unwrap();
        assert_eq!(t.bytes, limit);
        assert!(Arc::ptr_eq(&full, &t.request([1; 32], 64, limit).unwrap()));
        assert!(Arc::ptr_eq(&rgb, &t.pigment([1; 32], 64, limit).unwrap()));
        let pinned = rgb.get(|| Arc::new(vec![3; 64 * 64 * 3]));
        drop(rgb);
        assert!(t.pigment([2; 32], 64, limit).is_none());
        drop(pinned);
        assert!(t.pigment([2; 32], 64, limit).is_some());
        assert_eq!(t.bytes, limit);
        assert!(Arc::ptr_eq(&full, &t.request([1; 32], 64, limit).unwrap()));
    }

    #[test]
    fn concurrent_pigments_only_share_a_matching_tile() {
        let look = |repeat: f32, seed: u64| -> TextureRecipe {
            serde_json::from_value(serde_json::json!({
                "kind":"mat", "name":"paint", "colors":[[0.11, 0.22, 0.33]], "repeat":repeat, "seed":seed
            })).unwrap()
        };
        let _shared = Shared::new();
        let count = std::sync::atomic::AtomicUsize::new(0);
        let sample = || pigment(64, &look(0.83, 71), || {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            vec![173; 64 * 64 * 3]
        });
        let (a, b) = std::thread::scope(|s| {
            let first = s.spawn(sample);
            let second = s.spawn(sample);
            (first.join().unwrap(), second.join().unwrap())
        });
        assert_eq!(count.into_inner(), 1);
        assert!(Arc::ptr_eq(&a, &b));
        for (n, base) in [(64, look(0.81, 71)), (64, look(0.83, 72)), (32, look(0.83, 71))] {
            assert_eq!(pigment(n, &base, || vec![60; (3 * n * n) as usize])[0], 60);
        }
    }

    #[test]
    fn pool_can_publish_even_with_an_external_producer() {
        let slot = Slot::default();
        let _producer = slot.maker.lock().unwrap();
        let look: TextureRecipe = serde_json::from_value(serde_json::json!({
            "kind":"mat", "name":"paint", "repeat":1.0, "colors":[[0.5, 0.2, 0.1]]
        })).unwrap();
        let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
        let result = pool.install(|| slot.get(|| Arc::new(generate_raw_maps(64, &look))));
        assert!(Arc::ptr_eq(&result, &slot.get(|| panic!("duplicate"))));
    }

    #[test]
    fn a_tile_is_made_once_and_is_the_one_made_alone() {
        let look = |hex: f32| -> TextureRecipe {
            serde_json::from_value(serde_json::json!({"kind": "mat", "name": "paint", "repeat": 1.0, "colors": [[hex, 0.2, 0.1]]})).unwrap()
        };
        let alone = generate_raw_maps(64, &look(0.5));
        let shared = Shared::new();
        let (a, b) = (tile(64, &look(0.5)).unwrap(), tile(64, &look(0.5)).unwrap());
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(a.albedo_rgb, alone.albedo_rgb);
        let Surface::Coating { normal, ao, metal, rough } = &a.surface else { panic!("expected paint") };
        for (i, &r) in rough.iter().enumerate() {
            let n = match normal {
                Normals::Flat(p) => *p,
                Normals::Indexed { rgb, indices } => rgb[indices[i] as usize],
            };
            assert_eq!(n, alone.normal_rgb[3*i..3*i + 3]);
            assert_eq!([*ao, r, *metal], alone.orm_rgb[3*i..3*i + 3]);
        }
        // another color or size is another tile
        assert!(tile(64, &look(0.6)).unwrap().albedo_rgb != a.albedo_rgb);
        assert_eq!(tile(128, &look(0.5)).unwrap().albedo_rgb.len(), 4 * a.albedo_rgb.len());
        drop(shared);
    }
}
