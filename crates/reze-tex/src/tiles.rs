//! One picture of a material for all that is painted with it. Every coat of a look and every shape
//! that wears it can read the same tile. Limit the raw pictures retained between bakes.

use crate::recipes::{generate_raw_maps, RawMaps};
use reze_types::TextureRecipe;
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
        Arc::strong_count(self) == 1 && self.ready.get().is_some_and(|m| Arc::strong_count(m) == 1)
    }

    fn get(&self, make: impl FnOnce() -> Arc<T>) -> Arc<T> {
        if let Some(raw) = self.ready.get() { return raw.clone(); }
        // Only external callers can wait for a producer that uses Rayon.
        // Publish AFTER make returns, so a pool thread can never block in
        // OnceLock::set behind an initializer that needs that thread.
        let _guard = rayon::current_thread_index().is_none()
            .then(|| self.maker.lock().unwrap_or_else(|e| e.into_inner()));
        if let Some(raw) = self.ready.get() { return raw.clone(); }
        let raw = make();
        self.ready.get_or_init(|| raw).clone()
    }
}

enum Picture {
    Maps(Arc<Slot<RawMaps>>),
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
    fn request(&mut self, key: [u8; 32], size: u32, limit: usize) -> Option<Arc<Slot<RawMaps>>> {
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
        slot.get(|| Arc::new(crate::scan::maps_with(size, base, Some(fits))));
    }
}

pub(crate) fn tile(size: u32, recipe: &TextureRecipe) -> Arc<RawMaps> {
    let make = || Arc::new(generate_raw_maps(size, recipe));
    let Some(key) = key(size, recipe) else { return make() };
    let slot = tiles().as_mut().and_then(|t| t.request(key, size, LIMIT));
    slot.map_or_else(make, |slot| slot.get(make))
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

    #[test]
    fn budget_counts_pending_and_pinned_maps_and_replaces_the_oldest_idle_tile() {
        let look: TextureRecipe = serde_json::from_value(serde_json::json!({
            "kind":"mat", "name":"paint", "repeat":1.0, "colors":[[0.5, 0.2, 0.1]]
        })).unwrap();
        let make = || Arc::new(generate_raw_maps(64, &look));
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
        let (a, b) = (tile(64, &look(0.5)), tile(64, &look(0.5)));
        assert!(Arc::ptr_eq(&a, &b));
        assert!(a.albedo_rgb == alone.albedo_rgb && a.normal_rgb == alone.normal_rgb && a.orm_rgb == alone.orm_rgb);
        // another color or size is another tile
        assert!(tile(64, &look(0.6)).albedo_rgb != a.albedo_rgb);
        assert_eq!(tile(128, &look(0.5)).albedo_rgb.len(), 4 * a.albedo_rgb.len());
        drop(shared);
    }
}
