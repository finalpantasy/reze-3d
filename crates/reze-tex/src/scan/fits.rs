//! Reuse fitted channels while making several tints of one scan. A preview
//! samples the original decoded pixels, never a previously downsampled tile.
//! Entries live only for this group of pictures, independent of the disk cache.

use super::{fit_into, Path, Plane};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Hash, Eq, PartialEq)]
struct Key {
    image: [u8; 32],
    channels: usize,
    copies: [u32; 2],
    size: usize,
}

#[derive(Default)]
struct Saved {
    planes: HashMap<Key, Arc<Vec<f32>>>,
    bytes: usize,
}

/// Bounded, uncolored samples for a group of textures from the same source.
/// The hint only controls which sizes to save. All lookups depend on the
/// bytes actually read, even when a file changes within the group.
pub struct Fits {
    sizes: Vec<usize>,
    preview: Option<(String, u32)>,
    saved: Mutex<Saved>,
}

const LIMIT: usize = 48 << 20;

impl Fits {
    pub fn new(sizes: impl IntoIterator<Item = u32>) -> Self {
        let mut counts = [0u32; 5];
        let mut max = 0;
        for s in sizes {
            if !crate::valid_texture_size(s) { continue; }
            max = max.max(s);
            if s <= 1024 { counts[(s.trailing_zeros() - 6) as usize] += 1; }
        }
        let sizes = counts.into_iter().enumerate().filter_map(|(i, n)| {
            let size = 64u32 << i;
            (n > 1 || (n == 1 && size <= 128 && size < max)).then_some(size as usize)
        }).collect();
        Self { sizes, preview: None, saved: Mutex::default() }
    }

    /// The named preview also feeds a mesh bake. Only an actual miss on
    /// the preview will decode the bake tile and prepare its smaller fits.
    pub fn with_bake(mut self, id: &str, size: u32) -> Self {
        if size.is_power_of_two() && (512..=2048).contains(&size) {
            self.preview = Some((id.to_owned(), size));
        }
        self
    }

    pub(crate) fn prime(&self, id: &str, base: &reze_types::TextureRecipe) {
        if let Some((preview, size)) = &self.preview {
            if id == preview { crate::tiles::prime_scan(*size, base, self); }
        }
    }

    fn get(&self, key: Key) -> Option<Arc<Vec<f32>>> {
        self.saved.lock().unwrap_or_else(|e| e.into_inner()).planes.get(&key).cloned()
    }

    fn keep(&self, key: Key, a: Arc<Vec<f32>>, limit: usize) {
        let bytes = a.capacity() * size_of::<f32>();
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        if bytes <= limit.saturating_sub(saved.bytes) && !saved.planes.contains_key(&key) {
            saved.bytes += bytes;
            saved.planes.insert(key, a);
        }
    }

    fn sample<const N: usize>(
        &self, data: &[u8], path: &Path, size: usize, ru: f32, rv: f32,
    ) -> Option<Source<N>> {
        let key = Key {
            image: Sha256::digest(data).into(), channels: N,
            copies: [ru.to_bits(), rv.to_bits()], size,
        };
        if let Some(v) = self.get(key) { return Some(Source::Fitted(v)); }
        let plane = Plane::decode::<N>(data, path)?;
        for &small in &self.sizes {
            if small >= size || (small > 128 && self.preview.is_none()) { continue; }
            let thumb = Key { size: small, ..key };
            if self.get(thumb).is_none() {
                let v = plane.fit::<N>(small, ru, rv).into_flattened();
                self.keep(thumb, Arc::new(v), LIMIT);
            }
        }
        if self.sizes.contains(&size) {
            let v = Arc::new(plane.fit::<N>(size, ru, rv).into_flattened());
            drop(plane);
            self.keep(key, v.clone(), LIMIT);
            Some(Source::Fitted(v))
        } else {
            Some(Source::Original(plane))
        }
    }
}

// A retained fit can be borrowed through both passes of a tint. Keep
// uncached planes unexpanded so other maps can still pack as they sample.
enum Source<const N: usize> {
    Fitted(Arc<Vec<f32>>),
    Original(Plane),
}

impl<const N: usize> Source<N> {
    fn packed<T: Send>(
        &self, size: usize, ru: f32, rv: f32, pack: impl Fn([f32; N]) -> T + Send + Sync,
    ) -> Vec<T> {
        match self {
            Self::Fitted(v) => v.as_chunks::<N>().0.par_iter().copied().map(pack).collect(),
            Self::Original(Plane::Gray(p)) => fit_into(p, size, ru, rv, pack),
            Self::Original(Plane::Rgb(p)) => fit_into(p, size, ru, rv, pack),
            Self::Original(Plane::Rgba(p)) => fit_into(p, size, ru, rv, pack),
        }
    }
}

pub(super) struct Tile<'a> {
    pub size: usize,
    pub ru: f32,
    pub rv: f32,
    pub shared: Option<&'a Fits>,
}

impl Tile<'_> {
    fn source<const N: usize>(&self, path: &Path) -> Option<Source<N>> {
        if let Some(group) = self.shared.filter(|f| !f.sizes.is_empty()) {
            reze_files::used(path);
            let bytes = std::fs::read(path).ok()?;
            group.sample(&bytes, path, self.size, self.ru, self.rv)
        } else {
            Some(Source::Original(Plane::load::<N>(path)?))
        }
    }

    pub fn read<const N: usize, T: Send>(
        &self, path: &Path, pack: impl Fn([f32; N]) -> T + Send + Sync,
    ) -> Option<Vec<T>> {
        Some(self.source::<N>(path)?.packed(self.size, self.ru, self.rv, pack))
    }

    pub fn tinted(&self, path: Option<&Path>, tint: [f32; 3]) -> Option<Vec<u8>> {
        let paint = |pixels: &[[f32; 3]]| {
            super::tinted(pixels, tint, |c| c.map(super::to_u8)).into_flattened()
        };
        let pixels = match path {
            Some(path) => match self.source::<3>(path)? {
                Source::Fitted(v) => return Some(paint(v.as_chunks::<3>().0)),
                Source::Original(p) => p.fit(self.size, self.ru, self.rv),
            },
            None => vec![[0.5; 3]; self.size * self.size],
        };
        Some(paint(&pixels))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::picture::encode_jpeg;

    #[test]
    fn tint_borrows_unmodified_colors_on_miss_and_hit() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!("reze_scan_tint_{}.jpg", std::process::id()));
        let rgb: Vec<_> = (0..128 * 128 * 3).map(|i| (i * 37 + i / 7) as u8).collect();
        let data = encode_jpeg(128, 128, &rgb).unwrap();
        std::fs::File::create_new(&path).unwrap().write_all(&data).unwrap();
        let fits = Fits::new([64, 64]);
        let plain = Tile { size: 64, ru: 1.0, rv: 1.0, shared: None };
        let tile = Tile { shared: Some(&fits), ..plain };
        let original = plain.read::<3, _>(&path, |c| c).unwrap();
        let a = [0.3, 0.2, 0.7];
        for tint in [a, [0.0; 3], [0.75; 3], [1.0, 0.5, 0.1], a] {
            let want = plain.tinted(Some(&path), tint);
            assert_eq!(tile.tinted(Some(&path), tint), want);
            assert_eq!(tile.read::<3, _>(&path, |c| c).unwrap(), original);
        }
        std::fs::remove_file(&path).unwrap();
        assert_eq!(fits.saved.lock().unwrap().bytes, 64 * 64 * 3 * size_of::<f32>());
        let grey = tile.tinted(None, a).unwrap();
        assert_eq!(grey.len(), 64 * 64 * 3);
        assert!(tile.tinted(Some(&path), a).is_none());
        assert!(grey.chunks_exact(3).all(|p| p == [77, 51, 179]));
    }

    #[test]
    fn same_source_tints_and_previews_use_original_samples() {
        let fits = Fits::new([128, 64, 128, 2048, 0, 77, 4097]);
        assert_eq!(fits.sizes, [64, 128]);
        let path = Path::new("same-name.jpg");
        for offset in [3, 7] {
            let rgb: Vec<_> = (0..281 * 271 * 3).map(|i| (i * 137 + i / 7 + offset) as u8).collect();
            let data = encode_jpeg(281, 271, &rgb).unwrap();
            let original = Plane::decode::<3>(&data, path).unwrap();
            for (ru, rv) in [(1.0, 1.0), (1.0, 2.0), (2.0, 1.0)] {
                for side in [128, 128, 64] {
                    let got = fits.sample::<3>(&data, path, side, ru, rv).unwrap()
                        .packed(side, ru, rv, |c| c.map(f32::to_bits));
                    let want = original.fit::<3>(side, ru, rv);
                    assert_eq!(got.len(), want.len());
                    assert!(got.iter().zip(&want).all(|(a, b)| *a == b.map(f32::to_bits)));
                    let red = fits.sample::<1>(&data, path, side, ru, rv).unwrap()
                        .packed(side, ru, rv, |[r]| r);
                    assert_eq!(red.len(), want.len());
                    assert!(red.iter().zip(&want).all(|(a, b)| a.to_bits() == b[0].to_bits()));
                }
            }
        }
        let exact = 2 * 3 * (128 * 128 + 64 * 64) * 4 * size_of::<f32>();
        let saved = fits.saved.lock().unwrap();
        assert_eq!(saved.planes.len(), 24);
        assert_eq!(saved.bytes, exact);
    }

    #[test]
    fn a_bake_decode_supplies_preview_and_tint_sizes_from_the_original() {
        let rgb: Vec<_> = (0..525 * 517 * 3).map(|i| (i * 37 + i / 7) as u8).collect();
        let data = encode_jpeg(525, 517, &rgb).unwrap();
        let path = Path::new("base.jpg");
        let original = Plane::decode::<3>(&data, path).unwrap();
        let fits = Fits::new([512, 256, 256, 64]).with_bake("preview", 512);
        let bits = |c: [f32; 3]| c.map(f32::to_bits);
        for size in [512, 256, 64] {
            let got = fits.sample::<3>(&data, path, size, 1.0, 2.0).unwrap().packed(size, 1.0, 2.0, bits);
            let want = original.fit::<3>(size, 1.0, 2.0);
            assert!(got.iter().copied().eq(want.into_iter().map(bits)));
            let mut saved: Vec<_> = fits.saved.lock().unwrap().planes.keys().map(|k| k.size).collect();
            saved.sort_unstable();
            assert_eq!(saved, [64, 256]);
        }
        assert!(Fits::new([64]).with_bake("huge", 4096).preview.is_none());
    }

    #[test]
    fn group_retains_only_bounded_sizes_and_accounts_for_capacity() {
        let fits = Fits::new([64, 1024, 2048, 2048, 4096, 4096]);
        assert_eq!(fits.sizes, [64]);
        let key = Key { image: [0; 32], channels: 1, copies: [0; 2], size: 64 };
        fits.keep(key, Arc::new(Vec::with_capacity(65)), 256);
        assert!(fits.get(key).is_none());
        fits.keep(key, Arc::new(vec![0.0; 64]), 256);
        let other = Key { image: [1; 32], ..key };
        fits.keep(other, Arc::new(vec![0.0; 1]), 256);
        assert!(fits.get(key).is_some());
        assert!(fits.get(other).is_none());
        assert_eq!(fits.saved.lock().unwrap().bytes, 256);
    }
}
