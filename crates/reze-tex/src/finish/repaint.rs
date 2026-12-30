//! Save the expensive, color-independent part of a paint bake. The tile is
//! still sampled after changing its pigment. Mixing happens in the same order
//! and precision as the full shader, including grime's dependence on luminance.
use super::{lerp, lerp3, scale, sm, to_u8, V};
use crate::MeshBakeOptions;
use reze_types::TextureRecipe;

/// Storage belongs to the caller. A missing or rejected block always falls
/// back to shading that block on the CPU.
pub trait PaintCache: Sync {
    /// An optional index hint. False skips all reads on a first bake.
    fn has_blocks(&self, _count: u32) -> bool { true }
    fn read(&self, block: u32) -> Option<Vec<u8>>;
    fn write(&self, block: u32, bytes: &[u8]);
    fn reserve(&self, _bytes: usize) -> Option<crate::pages::Reservation<'_>> {
        Some(crate::pages::Reservation::default())
    }
    /// Exactly one outcome per covered block, even when storage is full.
    fn missed(&self) {}
    fn reused(&self) {}
}

/// Full hits skip prepare. Still build and validate the masks once,
/// just as prepare does on misses. Paint replay excludes external data.
pub(super) fn check_masks(
    mesh: &reze_types::MeshData, size: u32, layers: &[super::Layer],
) -> reze_types::RezeResult<()> {
    let mut px = None;
    for coat in layers.iter().filter_map(|l| l.coat.as_deref()) {
        let px = *px.get_or_insert_with(|| crate::mask::texel(mesh, size));
        crate::mask::Field::new(&coat.mask, coat.frame.as_ref(), mesh, px)?;
    }
    Ok(())
}

/// Only plain paint reaches the replay path. Its pigment depends on
/// the cloud lattice, never the height grain, normals or material maps.
pub(super) fn color(tile: u32, base: &TextureRecipe) -> Vec<u8> {
    use rayon::prelude::*;
    use crate::mat;

    let TextureRecipe::Mat { colors, repeat, seed, .. } = base else { unreachable!() };
    let ctx = super::context(tile, mat::info("paint").unwrap(), colors, *repeat, *seed);
    let side = tile as usize;
    let freq = ctx.n(0.25) as usize;
    let cloud = (freq <= 128).then(|| crate::noise::Fbm::<4>::new(side, freq, ctx.seed.wrapping_add(2)));
    let mut color = vec![0; side * side * 3];
    color.par_chunks_mut(side * 3).enumerate().for_each(|(y, row)| {
        for (x, rgb) in row.chunks_exact_mut(3).enumerate() {
            let value = match &cloud {
                Some(grid) => grid.at(x, y),
                None => ctx.f(x as f32 / side as f32, y as f32 / side as f32, 0.25, 4, 2),
            };
            rgb.copy_from_slice(&mat::paint(ctx.a, 0.0, value).c.map(to_u8));
        }
    });
    color
}

const MAX_LAYERS: usize = 16;

/// Worst case per covered texel. Vary stores one float, rust blends twice,
/// the other supported layers store at most four floats. Include opcodes.
pub(super) fn stride(layers: &[super::Layer]) -> usize {
    7 + layers.iter().map(|l| match (l.coat.is_some(), l.kind.as_str()) {
        (false, "vary") => 5,
        (false, "rust") => 34,
        _ => 17,
    }).sum::<usize>()
}

// Font data is external to the recipe. Avoid carrying lettering into a
// different paint job, including lettering under a composite mask.
pub(super) fn has_letters(mask: &reze_types::mask::Mask) -> bool {
    use reze_types::mask::Mask::*;
    match mask {
        Letters { .. } => true,
        Spots { of, .. } | Chips { of, .. } | Not(of) | Times(_, of) => has_letters(of),
        Any(parts) | Both(parts) => parts.iter().any(has_letters),
        _ => false,
    }
}

/// The only ignored input is the base pigment. Use these options with the
/// ordinary mesh bake key, in a separate namespace from finished pictures.
pub fn paint_shape(opts: &MeshBakeOptions) -> Option<MeshBakeOptions> {
    let TextureRecipe::Finish { base, layers, marks, .. } = &opts.base_recipe else { return None };
    let TextureRecipe::Mat { name, colors, path, .. } = base.as_ref() else { return None };
    if !matches!(name.as_str(), "paint" | "lacquer") || colors.len() != 1 || path.is_some() || !marks.is_empty()
        || layers.len() > MAX_LAYERS || opts.size > 2048
        || !layers.iter().any(|l| l.coat.is_none() && matches!(l.kind.as_str(), "wear" | "grime" | "rust" | "dirt")) {
        return None;
    }
    for layer in layers {
        if let Some(coat) = &layer.coat {
            // A mask revealing another paint can be replayed as a blend.
            // A mask on an effect would also need the value before the effect.
            if has_letters(&coat.mask)
                || !matches!(coat.look.as_deref(), Some(TextureRecipe::Mat { name, path: None, .. }) if name == "paint") {
                return None;
            }
        } else if !matches!(layer.kind.as_str(), "wear" | "vary" | "dirt" | "rust" | "dust")
            && !(layer.kind == "grime" && layer.color.is_none()) {
            return None;
        }
    }
    let mut shape = opts.clone();
    let TextureRecipe::Finish { base, .. } = &mut shape.base_recipe else { return None };
    let TextureRecipe::Mat { colors, .. } = base.as_mut() else { return None };
    colors[0] = [0.0; 3];
    Some(shape)
}

// No record for a layer that has zero influence. Each covered texel ends
// with its six unchanged tangent-space normal and material bytes.
const END: u8 = 0;
const VARY: u8 = 1;
const BLEND: u8 = 2;
const CHIP: u8 = 3;
const GRIME: u8 = 4;
// Omit only bytes known exactly, never round a shader input. A gain around
// one starts with 0x3f. Most paint has normal.z = 255 and metal = 0.
const SMALL_VARY: u8 = 5;
const PAINT_END: u8 = 6;
const DEEP: u8 = 8;
const RUSTY: u8 = 16;

#[derive(Default)]
pub(super) struct Record<'a>(pub Option<&'a mut Vec<u8>>);

fn vary(c: V, gain: f32) -> V {
    c.map(|x| (x * gain).min(1.0))
}

fn chip(c: V, under: V, k: f32) -> V {
    // The edge of a paint chip throws a thin shadow.
    scale(lerp3(c, under, k), 1.0 - 0.3 * sm(0.0, 0.5, k) * (1.0 - sm(0.5, 1.0, k)))
}

fn grime(c: V, film: f32, deep: f32, fine: f32, rusty: f32, color: Option<V>) -> V {
    let dark = color.unwrap_or([0.15, 0.13, 0.11]);
    let pale = color.map_or(lerp3([0.33, 0.29, 0.23], [0.43, 0.30, 0.19], rusty), |c| c.map(|x| x * 0.75 + 0.12));
    // Dust shows most on black, least on white. Recompute this after dyeing.
    let light = (c[0] * 0.3 + c[1] * 0.59 + c[2] * 0.11).clamp(0.0, 1.0);
    let stained = [0, 1, 2].map(|k| c[k] * lerp(1.0, pale[k] * 1.6, film.min(1.0)));
    let c = lerp3(stained, scale(pale, 0.8 + 0.4 * fine), film * lerp(0.95, 0.35, light));
    lerp3(c, scale(dark, 0.75 + 0.5 * fine), deep * 0.88)
}

impl Record<'_> {
    pub fn vary(&mut self, c: V, gain: f32) -> V {
        if let Some(out) = &mut self.0 {
            let bytes = gain.to_le_bytes();
            if bytes[3] == 0x3f {
                out.push(SMALL_VARY);
                out.extend_from_slice(&bytes[..3]);
            } else {
                out.push(VARY);
                out.extend_from_slice(&bytes);
            }
        }
        vary(c, gain)
    }

    fn blend(&mut self, kind: u8, target: V, k: f32) {
        if k != 0.0 {
            if let Some(out) = &mut self.0 {
                out.push(kind);
                for x in target.into_iter().chain([k]) {
                    out.extend_from_slice(&x.to_le_bytes());
                }
            }
        }
    }

    pub fn mix(&mut self, c: V, target: V, k: f32) -> V {
        self.blend(BLEND, target, k);
        lerp3(c, target, k)
    }

    pub fn chip(&mut self, c: V, under: V, k: f32) -> V {
        self.blend(CHIP, under, k);
        chip(c, under, k)
    }

    pub fn grime(&mut self, c: V, film: f32, deep: f32, fine: f32, rusty: f32, color: Option<V>) -> V {
        if let Some(out) = &mut self.0 {
            out.push(GRIME | if deep != 0.0 { DEEP } else { 0 } | if rusty != 0.0 { RUSTY } else { 0 });
            out.extend_from_slice(&film.to_le_bytes());
            out.extend_from_slice(&fine.to_le_bytes());
            if deep != 0.0 { out.extend_from_slice(&deep.to_le_bytes()); }
            if rusty != 0.0 { out.extend_from_slice(&rusty.to_le_bytes()); }
        }
        grime(c, film, deep, fine, rusty, color)
    }

    pub fn finish(&mut self, pixel: &[u8; 9]) {
        if let Some(out) = &mut self.0 {
            if pixel[5] == 255 && pixel[8] == 0 {
                out.extend_from_slice(&[PAINT_END, pixel[3], pixel[4], pixel[6], pixel[7]]);
            } else {
                out.push(END);
                out.extend_from_slice(&pixel[3..]);
            }
        }
    }
}

fn float(cursor: &mut &[u8]) -> Option<f32> {
    let (x, rest) = cursor.split_first_chunk::<4>()?;
    *cursor = rest;
    let x = f32::from_le_bytes(*x);
    x.is_finite().then_some(x)
}

pub(super) fn replay(cursor: &mut &[u8], mut c: V) -> Option<[u8; 9]> {
    // Rust is the only layer with two blends (a streak and a patch).
    for _ in 0..=2 * MAX_LAYERS {
        let (&op, rest) = cursor.split_first()?;
        *cursor = rest;
        match op {
            END | PAINT_END => {
                let [x, y, z, ao, r, m] = if op == PAINT_END {
                    let (&[x, y, ao, r], rest) = cursor.split_first_chunk::<4>()?;
                    *cursor = rest;
                    [x, y, 255, ao, r, 0]
                } else {
                    let (last, rest) = cursor.split_first_chunk::<6>()?;
                    *cursor = rest;
                    *last
                };
                let [red, green, blue] = c.map(to_u8);
                return Some([red, green, blue, x, y, z, ao, r, m]);
            }
            VARY => c = vary(c, float(cursor)?),
            SMALL_VARY => {
                let (&[a, b, d], rest) = cursor.split_first_chunk::<3>()?;
                *cursor = rest;
                c = vary(c, f32::from_le_bytes([a, b, d, 0x3f]));
            }
            BLEND | CHIP => {
                let target = [float(cursor)?, float(cursor)?, float(cursor)?];
                let k = float(cursor)?;
                c = if op == CHIP { chip(c, target, k) } else { lerp3(c, target, k) };
            }
            op if op & !(DEEP | RUSTY) == GRIME => {
                let film = float(cursor)?;
                let fine = float(cursor)?;
                let deep = if op & DEEP != 0 { float(cursor)? } else { 0.0 };
                let rusty = if op & RUSTY != 0 { float(cursor)? } else { 0.0 };
                c = grime(c, film, deep, fine, rusty, None);
            }
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bake::bake_with_paint_cache, bake_mesh_content_hash, bake_mesh_textures};
    use reze_types::MeshData;
    use serde_json::json;
    use std::{collections::BTreeMap, sync::{Mutex, atomic::{AtomicUsize, Ordering::Relaxed}}};

    #[derive(Default)]
    struct Blocks {
        entries: Mutex<BTreeMap<u32, Vec<u8>>>,
        hits: AtomicUsize,
        writes: AtomicUsize,
        misses: AtomicUsize,
    }

    impl PaintCache for Blocks {
        fn read(&self, block: u32) -> Option<Vec<u8>> {
            self.entries.lock().unwrap().get(&block).cloned()
        }
        fn write(&self, block: u32, bytes: &[u8]) {
            self.writes.fetch_add(1, Relaxed);
            self.entries.lock().unwrap().insert(block, bytes.to_vec());
        }
        fn missed(&self) { self.misses.fetch_add(1, Relaxed); }
        fn reused(&self) { self.hits.fetch_add(1, Relaxed); }
    }

    fn panel() -> MeshData {
        MeshData {
            positions: vec![[0., 0., 0.], [0.5, 0., 0.], [0.5, 0.75, 0.], [0., 0.75, 0.25]],
            normals: vec![[0., 0., 1.], [0.6, 0., 0.8], [0., 0.8, 0.6], [0., -0.6, 0.8]],
            uvs: vec![[0.05, 0.11], [0.91, 0.08], [0.92, 0.94], [0.13, 0.8]],
            indices: vec![[0, 1, 2], [2, 3, 0]],
            ..Default::default()
        }
    }

    fn finish(pigment: V) -> MeshBakeOptions {
        let base_recipe = serde_json::from_value(json!({
            "kind":"finish", "base":{"kind":"mat", "name":"paint", "colors":[pigment], "repeat":0.5},
            "layers":[
                {"kind":"vary","amount":0.8}, {"kind":"wear","amount":0.45},
                {"kind":"grime","amount":0.42},
                {"kind":"coat","coat":{
                    "mask":{"ramp":{"dir":[0,1,0],"from":0.2,"to":0.4}}, "depth_m":0.001,
                    "look":{"kind":"mat","name":"paint","colors":[[0.08,0.1,0.05]],"repeat":0.4}
                }},
                {"kind":"dirt","amount":0.7}, {"kind":"rust","amount":0.28},
                {"kind":"dust","amount":0.5}, {"kind":"wear","color":[0.8,0.7,0.6]}
            ]
        })).unwrap();
        MeshBakeOptions { base_recipe, size: 256, ..Default::default() }
    }

    #[test]
    fn pigment_only_tiles_equal_full_maps_at_grid_and_scalar_repeats() {
        for (repeat, seed) in [(0.005, 1u64), (0.75, 80), (2.25, u64::MAX), (50., u64::MAX - 1)] {
            let base = serde_json::from_value(json!({
                "kind":"mat", "name":"paint", "colors":[[0.173, 0.921, 0.48]], "repeat":repeat, "seed":seed,
                "metal":0.55, "rough":0.28
            })).unwrap();
            let tile = 512;
            assert_eq!(color(tile, &base),
                super::super::mat_maps(tile, &base).albedo_rgb);
        }
    }

    #[test]
    fn a_hit_does_not_bypass_mask_validation() {
        let mesh = panel();
        let cache = Blocks::default();
        let mut opts = finish([0.5; 3]);
        bake_with_paint_cache(&mesh, &opts, Some(&cache)).unwrap();
        let TextureRecipe::Finish { layers, .. } = &mut opts.base_recipe else { unreachable!() };
        layers[3].coat.as_mut().unwrap().mask = reze_types::mask::Mask::Curved { radius: 0.0 };
        assert!(paint_shape(&opts).is_some());
        let err = bake_with_paint_cache(&mesh, &opts, Some(&cache)).err().unwrap();
        let full = bake_mesh_textures(&mesh, &opts).err().unwrap();
        assert!(err.to_string().contains("curved needs a radius"));
        assert_eq!(err.to_string(), full.to_string());
        assert_eq!(cache.hits.load(Relaxed), 0);
    }

    #[test]
    fn replay_matches_a_full_bake_including_edges_masks_and_dark_grime() {
        let mesh = panel();
        let cache = Blocks::default();
        let yellow = finish([0.89, 0.66, 0.06]);
        let first = bake_with_paint_cache(&mesh, &yellow, Some(&cache)).unwrap();
        assert!(first == bake_mesh_textures(&mesh, &yellow).unwrap());
        let blocks = cache.writes.load(Relaxed);
        assert!(blocks > 1);
        assert_eq!(cache.hits.load(Relaxed), 0);
        assert_eq!(cache.misses.swap(0, Relaxed), blocks);
        for pigment in [[0.0; 3], [1.0; 3], [0.23, 0.63, 0.98]] {
            let changed = finish(pigment);
            let full = bake_mesh_textures(&mesh, &changed).unwrap();
            let saved = bake_with_paint_cache(&mesh, &changed, Some(&cache)).unwrap();
            assert!(saved == full);
            assert!(saved.albedo_png != first.albedo_png);
            assert!(saved.normal_png == first.normal_png && saved.orm_png == first.orm_png);
            assert_ne!(saved.content_hash, first.content_hash);
            assert_eq!(cache.hits.swap(0, Relaxed), blocks);
            assert_eq!(cache.misses.swap(0, Relaxed), 0);
            assert_eq!(cache.writes.load(Relaxed), blocks);
        }

        // Partial decode must not leak old texels. Rebuild only the bad block.
        let blue = finish([0.2, 0.4, 0.95]);
        let full = bake_mesh_textures(&mesh, &blue).unwrap();
        for fault in 0..4 {
            {
                let mut entries = cache.entries.lock().unwrap();
                let bytes = entries.values_mut().next().unwrap();
                match fault {
                    0 => bytes.truncate(bytes.len() / 2),
                    1 => bytes[0] = 255,
                    2 => bytes.push(0),
                    _ => {
                        bytes[0] = VARY;
                        bytes[1..5].copy_from_slice(&f32::NAN.to_le_bytes());
                    }
                }
            }
            let repaired = bake_with_paint_cache(&mesh, &blue, Some(&cache)).unwrap();
            assert!(repaired == full);
            assert_eq!(cache.hits.swap(0, Relaxed), blocks - 1);
            assert_eq!(cache.misses.swap(0, Relaxed), 1);
        }
        assert_eq!(cache.writes.load(Relaxed), blocks + 4);
    }

    #[test]
    fn compact_bytes_are_lossless_and_decoding_is_bounded() {
        let c = [0.1, 0.8, 0.52];
        for gain in [0.0, 0.499, 0.99, 1.01, 2.1] {
            for (z, m) in [(255, 0), (254, 0), (255, 1), (10, 254)] {
                let mut bytes = Vec::new();
                let mut record = Record(Some(&mut bytes));
                let [r, g, b] = record.vary(c, gain).map(to_u8);
                let expected = [r, g, b, 130, 128, z, 241, 118, m];
                record.finish(&expected);
                for cut in 0..bytes.len() {
                    assert_eq!(replay(&mut &bytes[..cut], c), None);
                }
                let mut cursor = bytes.as_slice();
                assert_eq!(replay(&mut cursor, c), Some(expected));
                assert!(cursor.is_empty());
            }
        }
        let mut bytes = [SMALL_VARY, 0, 0, 128].repeat(2 * MAX_LAYERS + 1);
        bytes.extend_from_slice(&[END; 7]);
        assert_eq!(replay(&mut bytes.as_slice(), c), None);
        assert!(replay(&mut &bytes[4..], c).is_some());
    }

    #[test]
    fn only_the_base_pigment_is_neutral() {
        let mesh = panel();
        let original = finish([0.1; 3]);
        let key = |m: &MeshData, opts: &MeshBakeOptions| {
            bake_mesh_content_hash(m, &paint_shape(opts).unwrap()).unwrap()
        };
        let first = key(&mesh, &original);
        assert_eq!(first, key(&mesh, &finish([0.7; 3])));
        let mut other = mesh.clone();
        other.positions[1][0] += 0.01;
        assert_ne!(first, key(&other, &original));
        other = mesh.clone();
        other.uvs[1][0] += 0.01;
        assert_ne!(first, key(&other, &original));
        for change in 0..7 {
            let mut opts = original.clone();
            let TextureRecipe::Finish { base, repeat_m, layers, .. } = &mut opts.base_recipe else { unreachable!() };
            let TextureRecipe::Mat { rough, .. } = base.as_mut() else { unreachable!() };
            match change {
                0 => opts.seed += 1,
                1 => opts.size *= 2,
                2 => *rough = Some(0.2),
                3 => layers[2].amount *= 0.5,
                4 => layers[3].coat.as_mut().unwrap().mask = reze_types::mask::Mask::All,
                5 => *repeat_m = Some(0.2),
                _ => layers.swap(0, 1),
            }
            assert_ne!(first, key(&mesh, &opts));
        }
    }

    #[test]
    fn unsupported_looks_keep_the_regular_path() {
        for change in 0..8 {
            let mut opts = finish([0.8; 3]);
            let TextureRecipe::Finish { base, layers, marks, .. } = &mut opts.base_recipe else { unreachable!() };
            let TextureRecipe::Mat { name, path, colors, .. } = base.as_mut() else { unreachable!() };
            match change {
                0 => *name = "scan".into(),
                1 => *path = Some("picture.png".into()),
                2 => colors.push([0.2; 3]),
                3 => layers[0].kind = "wet".into(),
                4 => layers[2].color = Some([0.3; 3]),
                5 => layers[3].coat.as_mut().unwrap().look = None,
                6 => {
                    use reze_types::mask::Mask::*;
                    let label = Letters { text: "12".into(), height: 0.02, at: [0.; 3], dir: [0., 0., 1.],
                        up: [0., 1., 0.], stencil: false };
                    layers[3].coat.as_mut().unwrap().mask = Any(vec![All, Not(Box::new(label))]);
                }
                _ => marks.push(serde_json::from_value(json!({"text":"12","size_m":0.01})).unwrap()),
            }
            assert!(paint_shape(&opts).is_none());
        }
    }
}
