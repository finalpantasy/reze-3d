//! Maps for named materials, and the bake that lays wear, dirt, rust, water, lettering and
//! pictures onto one unwrapped mesh.

use crate::mat::{self, Ctx, Px};
use crate::noise::{height_to_normals, splitmix64};
use crate::picture::Picture;
use crate::tiles::{Normals, Surface, Tile};
use crate::recipes::{compute_stats, generate_raw_maps, RawMaps};
use crate::to_u8;
use rayon::prelude::*;
use crate::mask::Field;
use reze_types::spent::{on, Work};
use reze_types::finish::{Layer, Mark};
use reze_types::mask::Coat;
use reze_types::{MeshData, RezeError, RezeResult, TextureRecipe};
use crate::mask::SegmentGrid;
use std::sync::Arc;

pub(crate) mod repaint;
pub mod pigments;
mod around;
mod film;
mod raster;
mod strips;
mod effects;
mod grain;
mod worn;
mod weather;
pub(crate) fn has_worn(recipe: &TextureRecipe) -> bool {
    match recipe {
        TextureRecipe::Finish { base, layers, .. } => {
            has_worn(base) || layers.iter().any(|l| {
                l.kind == "worn" || l.coat.as_ref().and_then(|c| c.look.as_deref()).is_some_and(has_worn)
            })
        }
        TextureRecipe::Composite { base, .. } => has_worn(base),
        _ => false,
    }
}
mod edge_cells;
mod fields;
mod image;
use fields::{At, Projection};
use repaint::Record;

/// Fresh orange at the faint edge of a run, dark brown where it is thick.
fn mix_rust(k: f32) -> V {
    lerp3([0.62, 0.36, 0.17], [0.33, 0.16, 0.07], k)
}
pub(crate) fn sm(e0: f32, e1: f32, x: f32) -> f32 {
    if !x.is_finite() || !e0.is_finite() || !e1.is_finite() {
        return 0.0;
    }
    let span = e1 - e0;
    if span.abs() <= 1e-12 {
        return if x >= e0 { 1.0 } else { 0.0 };
    }
    let t = ((x - e0) / span).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|k| lerp(a[k], b[k], t))
}
pub(crate) type V = [f32; 3];
pub(crate) fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub(crate) fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub(crate) fn scale(a: V, s: f32) -> V {
    a.map(|x| x * s)
}
pub(crate) fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(crate) fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub(crate) fn norm(a: V) -> V {
    let l = dot(a, a).sqrt();
    if l > 1e-20 {
        scale(a, 1.0 / l)
    } else {
        [0.0, 1.0, 0.0]
    }
}

fn adjust(p: &mut mat::Px, rough: Option<f32>, metal: Option<f32>) {
    if let Some(r) = rough {
        p.r = r + (p.r - 0.55) * 0.4;
    }
    if let Some(m) = metal {
        p.m = m;
    }
}

fn context(size: u32, info: &mat::Info, colors: &[V], repeat: f32, seed: u64) -> Ctx {
    let repeat = if repeat.is_finite() { repeat.clamp(0.005, 50.0) } else { info.repeat };
    Ctx {
        a: colors.first().copied().unwrap_or(mat::rgb(info.a)),
        b: colors.get(1).copied().unwrap_or(mat::rgb(info.b)),
        repeat,
        seed,
        texel_m: repeat / size.max(1) as f32,
    }
}

/// The maps of one tile of a `mat` recipe.
pub(crate) fn mat_maps(size: u32, recipe: &TextureRecipe) -> RawMaps {
    mat_maps_steep(size, recipe, 1.0)
}

/// The same with its slopes `steep` times what they are, for relief too fine for 8 bits.
pub(crate) fn mat_maps_steep(size: u32, recipe: &TextureRecipe, steep: f32) -> RawMaps {
    let TextureRecipe::Mat { name, colors, repeat, rough, metal, path, seed, .. } = recipe else {
        return generate_raw_maps(size, recipe);
    };
    if name.starts_with("decal_") {
        return crate::decals::generate_decal_maps(
            size,
            name,
            path.as_deref().unwrap_or(""),
            colors,
            *seed,
        );
    }
    if name.starts_with("relief_") {
        return crate::relief::generate_relief_maps(
            size,
            name,
            path.as_deref().unwrap_or(""),
            colors,
            *seed,
        );
    }
    if let Some(inner) = name.strip_prefix("tint_") {
        let mut plain = recipe.clone();
        if let TextureRecipe::Mat { name, .. } = &mut plain {
            *name = inner.to_string();
        }
        return greyed(mat_maps_steep(size, &plain, steep));
    }
    if let Some(inner) = name.strip_prefix("dyed_") {
        // Quantize the grey values exactly as a separate tint tile would.
        // Each of the 256 possible bytes has one final color and gloss, so
        // the two tint passes can write the final pixels and collect stats once.
        let mut plain = recipe.clone();
        if let TextureRecipe::Mat { name, colors, rough, metal, .. } = &mut plain {
            *name = inner.to_string();
            colors.clear();
            (*rough, *metal) = (None, None);
        }
        let dye = colors.first().copied().unwrap_or([1.0; 3]);
        let flat = crate::mat_vehicle::flat(inner);
        let rgb: [[u8; 3]; 256] = std::array::from_fn(|i| {
            let light = if flat { 1.0 } else { crate::noise::srgb_to_linear(i as f32 / 255.0) };
            dye.map(|d| to_u8(crate::noise::linear_to_srgb(light * d)))
        });
        let by = |v: u8, k: Option<f32>| (v as f32 * k.unwrap_or(1.0)).round().clamp(0.0, 255.0) as u8;
        let gloss: [u8; 256] = std::array::from_fn(|i| by(i as u8, *rough));
        let metal = by(255, *metal);
        return tint_maps(mat_maps(size, &plain), |g| rgb[g as usize], |r| (gloss[r as usize], metal));
    }
    let s = size as usize;
    let info = mat::info(name).unwrap_or(&mat::ALL[mat::ALL.len() - 3]);
    let ctx = context(size, info, colors, *repeat, *seed);
    // A missing picture shows as magenta; the script checks the file before it gets here.
    let picture = (name == "image").then(|| {
        Picture::load(path.as_deref().unwrap_or("")).ok().map(|p| image::prepare(p, s))
    });
    // Plain paint samples the same six lattices across the tile. Bound their
    // size even for extreme user repeats and leave tiny previews on the scalar path.
    let (grain, cloud) = (ctx.n(0.004) as usize, ctx.n(0.25) as usize);
    let paint = (matches!(info.name, "paint" | "lacquer") && s >= 128 && grain <= s.min(512) && cloud <= 128).then(|| (
        crate::noise::Fbm::<2>::new(s, grain, ctx.seed.wrapping_add(1)),
        crate::noise::Fbm::<4>::new(s, cloud, ctx.seed.wrapping_add(2)),
    ));
    let sample = |i: usize, a: &mut [u8], o: &mut [u8]| {
        let (x, y) = (i % s, i / s);
        let mut p = match &picture {
            Some(Some((p, tall))) => {
                // When each row of a repeat aligns, the center tap is the
                // source pixel itself. Otherwise interpolate between centers.
                let tall = *tall;
                let color = if p.w == s && p.h * tall as usize == s {
                    let [r, g, b, _] = p.rgba[(y % p.h) * s + x];
                    [r, g, b].map(|x| x as f32 / 255.0)
                } else {
                    let u = (x as f32 + 0.5) / s as f32;
                    let v = (y as f32 + 0.5) / s as f32;
                    let [r, g, b, _] = p.sample(u, v * tall);
                    [r, g, b]
                };
                Px { c: color, h: 0.5, r: 0.6, m: 0.0 }
            }
            Some(None) => Px { c: [1.0, 0.0, 1.0], h: 0.5, r: 0.5, m: 0.0 },
            None => match &paint {
                Some((_, cloud)) if info.name == "lacquer" => mat::paint(ctx.a, 0.5, cloud.at(x, y)),
                Some((grain, cloud)) => mat::paint(ctx.a, grain.at(x, y), cloud.at(x, y)),
                None => mat::texel(info.name, &ctx, x as f32 / s as f32, y as f32 / s as f32),
            },
        };
        adjust(&mut p, *rough, *metal);
        a.copy_from_slice(&p.c.map(to_u8));
        o.copy_from_slice(&[255, to_u8(p.r.clamp(0.03, 0.98)), to_u8(p.m)]);
        p.h.clamp(0.0, 1.0)
    };
    let mut albedo_rgb = vec![0u8; s * s * 3];
    let mut orm_rgb = vec![0u8; s * s * 3];
    let colors = (albedo_rgb.par_chunks_mut(3), orm_rgb.par_chunks_mut(3)).into_par_iter();
    // A zero-relief material has no height shading and a single tangent
    // normal, even when its color and roughness vary at full resolution.
    let height = if info.relief == 0.0 {
        colors.with_min_len(s).enumerate().for_each(|(i, (a, o))| {
            sample(i, a, o);
        });
        None
    } else {
        let mut height = vec![0.0; s * s];
        height.par_iter_mut().zip(colors).with_min_len(s).enumerate().for_each(|(i, (z, (a, o)))| {
            *z = sample(i, a, o);
        });
        Some(height)
    };
    drop(picture);
    drop(paint);
    let normal_rgb = if let Some(height) = height {
        shade_hollows(&mut orm_rgb, &height, s, info);
        let strength = info.relief * steep * size as f32 / (8.0 * ctx.repeat);
        height_to_normals(&height, size, strength)
    } else {
        vec![[128, 128, 255]; s * s].into_flattened()
    };
    let stats = compute_stats(&albedo_rgb, &normal_rgb, &orm_rgb);
    RawMaps { albedo_rgb, normal_rgb, orm_rgb, stats }
}

fn shade_hollows(orm_rgb: &mut [u8], height: &[f32], s: usize, info: &mat::Info) {
    // Heights run 0 to 1 whatever they stand for: a film of paint must not be shaded like gravel.
    // None up to 0.2 mm, all of it from 0.5 mm (leather, wood pores).
    let deep = ((info.relief - 0.0002) / 0.0003).clamp(0.0, 1.0);
    if deep == 0.0 { return; }
    // A small blur of the height tells hollows from tops.
    let step = if crate::mat_vehicle::fine(info.name) { 2 } else { (s / 128).max(1) as i64 };
    let neighbors: Vec<_> = (0..s).map(|i| {
        [-2, 2, -1, 1].map(|d| (i as i64 + d * step).rem_euclid(s as i64) as usize)
    }).collect();
    orm_rgb.par_chunks_mut(3 * s).enumerate().for_each(|(y, row)| {
        let [above2, below2, above, below] = neighbors[y].map(|k| k * s);
        for (x, o) in row.chunks_exact_mut(3).enumerate() {
            let [left2, right2, left, right] = neighbors[x];
            // Keep the summation order. Border samples wrap to the opposite edge.
            let mut around = 0.0;
            for i in [y*s + left2, y*s + right2, above2 + x, below2 + x,
                above + left, below + right, below + left, above + right] {
                around += height[i];
            }
            o[0] = to_u8((1.0 - (around / 8.0 - height[y * s + x]).max(0.0) * 1.1 * deep).clamp(0.4, 1.0));
        }
    });
}

/// A grey set any paint colour can tint: brightness around 0.9, roughness around 0.75, metal 1,
/// so the material factors give the colour, the gloss and whether it is metal.
fn greyed(raw: RawMaps) -> RawMaps {
    tint_maps(raw, |g| [g; 3], |r| (r, 255))
}

fn tint_maps(mut raw: RawMaps, color: impl Fn(u8) -> [u8; 3], finish: impl Fn(u8) -> (u8, u8)) -> RawMaps {
    // Summing millions of normalized samples in f32 can stop counting them
    // altogether. Accumulate byte values exactly, including the 3:6:1 weights.
    let n = (raw.albedo_rgb.len() / 3).max(1) as f64;
    let lum = |p: &[u8]| 3 * u64::from(p[0]) + 6 * u64::from(p[1]) + u64::from(p[2]);
    let light = raw.albedo_rgb.chunks_exact(3).map(lum).sum::<u64>();
    let rough = raw.orm_rgb.chunks_exact(3).map(|p| u64::from(p[1])).sum::<u64>();
    let mean = (light as f64 / n) as f32;
    let rough = (rough as f64 / n) as f32;
    let gain = 0.9 / mean.max(0.02 * 10.0 * 255.0);
    for p in raw.albedo_rgb.chunks_exact_mut(3) {
        let g = to_u8(lum(p) as f32 * gain);
        p.copy_from_slice(&color(g));
    }
    for p in raw.orm_rgb.chunks_exact_mut(3) {
        let r = to_u8(0.75 + (p[1] as f32 - rough) / 255.0);
        (p[1], p[2]) = finish(r);
    }
    raw.stats = compute_stats(&raw.albedo_rgb, &raw.normal_rgb, &raw.orm_rgb);
    raw
}

/// Coats may contain either a complete finish or a plain tile.
fn parts(recipe: &TextureRecipe) -> (&TextureRecipe, &[Layer], &[Mark]) {
    match recipe {
        TextureRecipe::Finish { base, layers, marks, .. } => (base, layers, marks),
        base => (base, &[], &[]),
    }
}

pub(crate) fn noise3(p: V, seed: u64) -> f32 {
    let f = p.map(f32::floor);
    let t = [0, 1, 2].map(|k| {
        let t = p[k] - f[k];
        t * t * (3.0 - 2.0 * t)
    });
    let at = |dx: i64, dy: i64, dz: i64| {
        let k = seed
            ^ ((f[0] as i64 + dx) as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93)
            ^ ((f[1] as i64 + dy) as u64).wrapping_mul(0xA5A3_564E_27F8_862D)
            ^ ((f[2] as i64 + dz) as u64).wrapping_mul(0x9E6C_63D0_876A_68E5);
        (splitmix64(k) >> 40) as f32 / 16_777_216.0
    };
    let x = |dy, dz| lerp(at(0, dy, dz), at(1, dy, dz), t[0]);
    lerp(lerp(x(0, 0), x(1, 0), t[1]), lerp(x(0, 1), x(1, 1), t[1]), t[2])
}

/// Noise with features about `m` metres across, 0..1.
pub(crate) fn fbm3(p: V, m: f32, oct: u32, seed: u64) -> f32 {
    let (mut sum, mut all, mut amp, mut freq) = (0.0, 0.0, 1.0, 1.0 / m);
    for o in 0..oct {
        sum += noise3(scale(p, freq), seed.wrapping_add(o as u64 * 101)) * amp;
        all += amp;
        amp *= 0.55;
        freq *= 2.03;
    }
    sum / all
}

// Start, direction and squared length do not change between texels.
type Segment = (V, V, f32);

/// Sharp edges of a mesh, filed in a grid so the nearest one is quick to find.
struct Edges {
    cell: f32,
    seg: Vec<Segment>,
    grid: edge_cells::Lookup,
}

impl Edges {
    fn new(lines: Vec<(V, V)>, reach: f32) -> Edges {
        let seg: Vec<_> = lines.iter().map(|&(a, b)| {
            let d = sub(b, a);
            (a, d, dot(d, d).max(1e-20))
        }).collect();
        let grid = edge_cells::Lookup::new(&lines, reach, &seg);
        Edges { cell: reach, seg, grid }
    }

    /// 1 on an edge, falling to 0 at the reach.
    fn near(&self, p: V) -> f32 {
        if self.seg.is_empty() {
            return 0.0;
        }
        let best = self.grid.nearest_sq(p, self.cell * self.cell, |i| {
            let (a, d, len2) = self.seg[i];
            let t = (dot(sub(p, a), d) / len2).clamp(0.0, 1.0);
            let off = sub(p, add(a, scale(d, t)));
            dot(off, off)
        });
        1.0 - best.sqrt() / self.cell
    }
}

/// Convex and concave sharp edges (more than 15 degrees between the faces).
fn sharp_edges(mesh: &MeshData, eps: f32) -> (Vec<(V, V)>, Vec<(V, V)>) {
    let key = |p: V| p.map(|x| (x / eps).round() as i64);
    let mut edges: Vec<([[i64; 3]; 2], u32, u8)> = Vec::with_capacity(mesh.indices.len() * 3);
    let pos = |v: u32| mesh.positions[v as usize];
    for (ti, tri) in mesh.indices.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (key(pos(tri[k])), key(pos(tri[(k + 1) % 3])));
            if a != b {
                edges.push((if a < b { [a, b] } else { [b, a] }, ti as u32, k as u8));
            }
        }
    }
    edges.sort_unstable();
    let normal = |t: u32| {
        let [a, b, c] = mesh.indices[t as usize].map(pos);
        norm(cross(sub(b, a), sub(c, a)))
    };
    let (mut out, mut inner) = (Vec::new(), Vec::new());
    for w in edges.chunk_by(|a, b| a.0 == b.0) {
        if w.len() != 2 {
            continue;
        }
        let (t0, k0) = (w[0].1, w[0].2 as usize);
        let t1 = w[1].1;
        let (n0, n1) = (normal(t0), normal(t1));
        if dot(n0, n1) > 0.966 {
            continue;
        }
        let tri = mesh.indices[t0 as usize];
        let (a, b) = (pos(tri[k0]), pos(tri[(k0 + 1) % 3]));
        // The far corner of the other face lies below this face at a convex edge.
        let other = mesh.indices[t1 as usize].map(pos);
        let far = other.iter().map(|&p| dot(n0, sub(p, a))).fold(0.0f32, |m, d| {
            if d.abs() > m.abs() {
                d
            } else {
                m
            }
        });
        if far < 0.0 {
            out.push((a, b));
        } else {
            inner.push((a, b));
        }
    }
    (out, inner)
}

/// A flat picture of lettering or an image, `w` by `h` metres.
struct Stamp {
    n: V,
    right: V,
    up: V,
    mid: [f32; 2],
    w: f32,
    h: f32,
    picture: Picture,
    color: Option<V>,
}

fn lettering(text: &str, height: f32) -> RezeResult<(Picture, f32, f32)> {
    let line = reze_text::line(text, height, 8).map_err(RezeError::texture)?;
    let (w_m, h_m) = (line.width + height * 0.3, height * 1.8);
    let ppm = (512.0 / height).min(4096.0 / w_m);
    let (w, h) = ((w_m * ppm).ceil().max(1.0) as usize, (h_m * ppm).ceil().max(1.0) as usize);
    let mut cover = vec![0.0f32; w * h];
    cover.par_chunks_mut(w).enumerate().for_each(|(row, out)| {
        for sub_row in 0..4 {
            let y = h_m / 2.0 - (row as f32 + (sub_row as f32 + 0.5) / 4.0) / h as f32 * h_m;
            for g in &line.glyphs {
                let mut xs = Vec::new();
                for c in &g.contours {
                    let mut a = c[c.len() - 1];
                    for &b in c {
                        if (a[1] > y) != (b[1] > y) {
                            xs.push(a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0]));
                        }
                        a = b;
                    }
                }
                xs.sort_by(f32::total_cmp);
                for span in xs.chunks_exact(2) {
                    let px = |x: f32| ((x / w_m + 0.5) * w as f32).clamp(0.0, w as f32);
                    let (from, to) = (px(span[0]), px(span[1]));
                    for i in from as usize..(to.ceil() as usize).min(w) {
                        let part = (to.min(i as f32 + 1.0) - from.max(i as f32)).max(0.0);
                        out[i] += part / 4.0;
                    }
                }
            }
        }
    });
    let rgba = cover.iter().map(|&c| [255, 255, 255, to_u8(c)]).collect();
    Ok((Picture { w, h, rgba }, w_m, h_m))
}

fn stamp(m: &Mark) -> RezeResult<Stamp> {
    if !m.size_m.is_finite() || m.size_m <= 0.0 {
        return Err(RezeError::invalid("a mark needs a size above zero"));
    }
    let (n, right, up): (V, V, V) = match m.side.as_str() {
        "front" => ([0., 0., 1.], [1., 0., 0.], [0., 1., 0.]),
        "back" => ([0., 0., -1.], [-1., 0., 0.], [0., 1., 0.]),
        "right" => ([1., 0., 0.], [0., 0., -1.], [0., 1., 0.]),
        "left" => ([-1., 0., 0.], [0., 0., 1.], [0., 1., 0.]),
        "top" => ([0., 1., 0.], [1., 0., 0.], [0., 0., -1.]),
        "bottom" => ([0., -1., 0.], [1., 0., 0.], [0., 0., 1.]),
        s => {
            return Err(RezeError::invalid(format!(
                "side \"{s}\": use front, back, left, right, top or bottom"
            )))
        }
    };
    let (picture, w, h) = match (&m.text, &m.image) {
        (Some(t), _) => lettering(t, m.size_m)?,
        (None, Some(path)) => {
            let p = Picture::load(path)?;
            if p.w == 0 || p.h == 0 {
                return Err(RezeError::invalid("mark image has zero width or height"));
            }
            let h = m.size_m * p.h as f32 / p.w as f32;
            (p, m.size_m, h)
        }
        _ => return Err(RezeError::invalid("a mark needs text or image")),
    };
    Ok(Stamp { n, right, up, mid: [m.x_m, m.y_m], w: w.max(1e-6), h: h.max(1e-6), picture, color: m.color })
}

#[derive(Clone)]
struct Point {
    c: V,
    r: f32,
    m: f32,
    ao: f32,
    /// World normal.
    n: V,
    /// For worn paint: how far it is gone here, and how far it has lifted beside a break.
    edge: [f32; 2],
}

struct Scene<'a> {
    tile: Arc<Tile>,
    tile_size: usize,
    repeat: f32,
    lo: V,
    hi: V,
    out: Edges,
    inner: Edges,
    layers: &'a [Layer],
    stamps: Vec<Stamp>,
    rust: Ctx,
    plain_paint: bool,
    /// The base is lacquer, which dries level.
    lacquer: bool,
    /// Nothing but paint: no layers or marks on it.
    plain: bool,
    shore: Option<crate::water::Shore>,
    /// The base is a photo scan.
    scanned: bool,
    /// For each layer held to a mask: where it goes and the look it lays on.
    coats: Vec<Option<Masked<'a>>>,
    /// How boxed in a point is, for grime and unmasked shading.
    hidden: Option<crate::hidden::Hidden>,
    /// What stands out and gets knocked; only made for worn paint.
    worn: Option<worn::Worn>,
}

struct Masked<'a> {
    field: Field,
    look: Option<Arc<Scene<'a>>>,
    depth: f32,
    px: f32,
    /// Marks under this coat.
    marks: usize,
    /// The mask is lettering, which worn paint goes easy on.
    letters: bool,
}

struct Sampler<'a> {
    tile_size: usize,
    repeat: f32,
    albedo: &'a [u8],
    surface: Option<&'a Surface>,
}

impl Sampler<'_> {
    /// The three maps are registered, so find their four sample locations once.
    fn tap<const FULL: bool>(&self, u: f32, v: f32) -> [V; 3] {
        let s = self.tile_size;
        let axis = |x: f32| {
            let x = (x - x.floor()) * s as f32 - 0.5;
            let low = x.floor();
            let i = if low < 0.0 { s - 1 } else { low as usize };
            (i, if i + 1 == s { 0 } else { i + 1 }, x - low)
        };
        let (x0, x1, tx) = axis(u);
        let (y0, y1, ty) = axis(v);
        let pixels = [y0 * s + x0, y0 * s + x1, y1 * s + x0, y1 * s + x1];
        let (a, b, c, d) = ((y0 * s + x0) * 3, (y0 * s + x1) * 3, (y1 * s + x0) * 3, (y1 * s + x1) * 3);
        // A multiplication by the reciprocal differs by one ulp for some
        // bytes. Tabulate the 256 divisions used by the reference sampler.
        const UNIT: [f32; 256] = {
            let mut v = [0.; 256];
            let mut i = 0;
            while i < v.len() {
                v[i] = i as f32 / 255.;
                i += 1;
            }
            v
        };
        let sample = |map: &[u8]| {
            // Interpolate the four registered RGB taps directly. Avoid
            // rebuilding a temporary array of references for every channel.
            let filter = |a: &[u8; 3], b: &[u8; 3], c: &[u8; 3], d: &[u8; 3]| {
                let channel = |k: usize| {
                    let top = lerp(UNIT[a[k] as usize], UNIT[b[k] as usize], tx);
                    let bottom = lerp(UNIT[c[k] as usize], UNIT[d[k] as usize], tx);
                    lerp(top, bottom, ty)
                };
                [channel(0), channel(1), channel(2)]
            };
            let rgb = |i: usize| <&[u8; 3]>::try_from(&map[i..i + 3]).unwrap();
            filter(rgb(a), rgb(b), rgb(c), rgb(d))
        };
        let color = sample(self.albedo);
        if !FULL {
            // Repaint pages already contain the finished normal and ORM.
            return [color, [0.0; 3], [0.0; 3]];
        }
        match self.surface.expect("full samples include surface data") {
            Surface::Maps { normal, orm } => [color, sample(orm), sample(normal)],
            Surface::Coating { normal, ao, metal, rough } => {
                let [a, b, c, d] = pixels.map(|i| UNIT[rough[i] as usize]);
                let r = lerp(lerp(a, b, tx), lerp(c, d, tx), ty);
                let orm = [UNIT[*ao as usize], r, UNIT[*metal as usize]];
                let n = match normal {
                    Normals::Flat(p) => p.map(|v| UNIT[v as usize]),
                    Normals::Indexed { rgb, indices } => {
                        let texels = pixels.map(|i| rgb[indices[i] as usize]);
                        [0, 1, 2].map(|k| {
                            let [a, b, c, d] = texels.map(|p| UNIT[p[k] as usize]);
                            lerp(lerp(a, b, tx), lerp(c, d, tx), ty)
                        })
                    }
                };
                [color, orm, n]
            }
        }
    }

    /// The tiled base wrapped round the point from the three directions.
    #[inline]
    fn base<const FULL: bool>(&self, p: V, n: V) -> (V, V, V) {
        let mut w = n.map(|x| x.abs().powi(8));
        let total: f32 = w.iter().sum::<f32>().max(1e-9);
        w = scale(w, 1.0 / total);
        let (mut c, mut orm, mut bend) = ([0.0; 3], [0.0; 3], [0.0; 3]);
        for axis in 0..3 {
            if w[axis] < 0.01 {
                continue;
            }
            let s = if n[axis] < 0.0 { -1.0 } else { 1.0 };
            let (t, up): (V, V) = match axis {
                0 => ([0., 0., -s], [0., 1., 0.]),
                1 => ([1., 0., 0.], [0., 0., -s]),
                _ => ([s, 0., 0.], [0., 1., 0.]),
            };
            // A border texel can extrapolate past the range of f32. In that
            // case even a zero dot-product coefficient affects the result.
            let (u, v) = if p.iter().all(|x| x.is_finite()) {
                match axis {
                    0 => (-s * p[2], -p[1]),
                    1 => (p[0], s * p[2]),
                    _ => (s * p[0], -p[1]),
                }
            } else {
                (dot(p, t), -dot(p, up))
            };
            let (u, v) = (u / self.repeat, v / self.repeat);
            let [color, material, normal] = self.tap::<FULL>(u, v);
            c = add(c, scale(color, w[axis]));
            if !FULL { continue; }
            orm = add(orm, scale(material, w[axis]));
            let tn = normal.map(|x| x * 2.0 - 1.0);
            let z = tn[2].max(0.2);
            bend = add(bend, scale(add(scale(t, tn[0] / z), scale(up, tn[1] / z)), w[axis]));
        }
        (c, orm, bend)
    }
}

impl Scene<'_> {
    #[inline]
    fn sampler(&self) -> Sampler<'_> {
        Sampler {
            tile_size: self.tile_size, repeat: self.repeat, albedo: &self.tile.albedo_rgb,
            surface: Some(&self.tile.surface),
        }
    }

    fn shade(&self, p: V, n: V) -> Point {
        self.shade_with(At::single(p), n, &mut Record::default())
    }

    fn shade_with(&self, at: At<'_>, n: V, record: &mut Record<'_>) -> Point {
        let p = at.p;
        let (c, orm, bend) = self.sampler().base::<true>(p, n);
        let mut q = Point { c, ao: orm[0], r: orm[1], m: orm[2], n: norm(add(n, bend)), edge: [0.0; 2] };
        // marks made after a coat lie on top of it
        let last = self.coats.iter().rposition(|c| c.as_ref().is_some_and(|c| c.look.is_some()));
        let first = self.coats.iter().flatten().find(|c| c.look.is_some());
        let mut inked = first.map_or(self.stamps.len(), |c| c.marks.min(self.stamps.len()));
        self.ink(&mut q, p, n, 0..inked);
        if self.layers.is_empty() {
            return q;
        }
        // A narrow mask can leave most of a part bare. Look up each edge
        // distance at most once and only for an effect that reaches it.
        let edge = std::cell::LazyCell::new(|| self.out.near(p).max(0.0));
        let hollow = std::cell::LazyCell::new(|| self.inner.near(p).max(0.0));
        let h_span = self.hi[1] - self.lo[1];
        let low = if h_span > 1e-4 {
            1.0 - ((p[1] - self.lo[1]) / h_span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut printed = 0.0f32;
        for (i, l) in self.layers.iter().enumerate() {
            let coat = self.coats[i].as_ref();
            if let Some(c) = coat.filter(|c| c.look.is_some()) {
                self.ink(&mut q, p, n, inked..c.marks.clamp(inked, self.stamps.len()));
                inked = inked.max(c.marks.min(self.stamps.len()));
                if c.letters && self.worn.is_some() {
                    printed = printed.max(c.field.at(p, n));
                }                let k = c.field.at(p, n);
                if k > 0.0 {
                    q = self.masked((c, k), q.clone(), q, p, n, record);
                }
                if last == Some(i) {
                    self.ink(&mut q, p, n, inked..self.stamps.len());
                }
                continue;
            }
            // the amount of open water is its depth in tens of metres
            let most = if WATERS.contains(&l.kind.as_str()) { 100.0 } else { 1.0 };
            let a = if l.amount.is_finite() { l.amount.clamp(0.0, most) } else { 0.0 };
            let seed = fields::seed(i);
            if a == 0.0 {
                continue;
            }
            if l.kind == "worn" {
                // here the mask does not fade the layer: it says how much each place is used,
                // from none over the usual half to the most
                let k = coat.map_or(0.5, |c| c.field.at(p, n));
                // the number of the copy, so that two alike are not worn alike
                let seed = seed + coat.map_or(0, |c| c.marks as u64) * 1_000_003;
                let takes = worn::Use::takes(q.c, q.r, q.m, printed);
                let joint = sm(0.12, 0.48, self.hidden.as_ref().map_or(0.0, |h| h.at(p, n)));
                if let Some(u) = self.worn.as_ref().filter(|_| k > 0.004 && takes > 0.01)
                    .and_then(|w| w.at(at, n, a, a * takes, (k * 2.0).min(1.0), (k * 2.0 - 1.0).max(0.0), joint, seed))
                {
                    // steel under paint and under coats on bare metal; anything else is the same all through
                    let steel = self.painted() || orm[2] > 0.5;
                    let under = l.color.or_else(|| (!steel).then(|| q.c.map(|x| (x * 1.12 + 0.07).min(1.0))));
                    (q.c, q.r, q.m) = u.show(q.c, q.r, q.m, under, at.field(0.004, 2, seed + 4));
                    q.n = norm(add(q.n, u.lean));
                    q.edge = if u.gone >= q.edge[0] { [u.gone, u.lift] } else { q.edge };
                }
                continue;
            }
            // Evaluate an effect's mask before running noise, rust and
            // occlusion. Keep every positive weight, including soft edges.
            let before = if let Some(c) = coat {
                let k = c.field.at(p, n);
                if k == 0.0 { continue; }
                Some(((c, k), q.clone()))
            } else {
                None
            };
            match l.kind.as_str() {
                "wear" => {
                    let edge = *edge;
                    let solid = !self.painted() && q.m < 0.5 && l.color.is_none() && self.scanned;
                    let k = effects::wear(at, edge, a, seed, solid);
                    if k > 0.0 {
                        let metal_under = l.color.is_none() && q.m < 0.5 && self.painted();
                        let under = l.color.unwrap_or(if metal_under || q.m >= 0.5 {
                            // rubbed edges shine, chips further in have dulled
                            lerp3([0.40, 0.385, 0.37], [0.64, 0.645, 0.655], sm(0.75, 1.0, edge))
                        } else {
                            q.c.map(|x| (x * if solid { 1.12 } else { 1.25 } + if solid { 0.035 } else { 0.14 }).min(1.0))
                        });
                        let grain = 0.85 + 0.3 * at.field(0.004, 2, seed + 4);
                        q.c = record.chip(q.c, under.map(|x| x * grain), k);
                        if metal_under || q.m >= 0.5 {
                            q.m = lerp(q.m, 1.0, k);
                            q.r = lerp(q.r, 0.34, k);
                        } else {
                            q.r = lerp(q.r, 0.75, k);
                        }
                    }
                }
                "dirt" => {
                    let hollow = *hollow;
                    let (k, fine) = effects::dirt(at, n, hollow, low, q.ao, self.scanned, a, seed);
                    if k > 0.0 {
                        let col = l.color.unwrap_or([0.27, 0.2, 0.13]);
                        let dirt_c = scale(col, 0.7 + 0.6 * fine);
                        if self.scanned {
                            // Stain/darken the scanned surface rather than replacing its pattern with flat brown.
                            let stained = [0, 1, 2].map(|c| q.c[c] * lerp(1.0, (dirt_c[c] * 2.2).min(0.95), k));
                            q.c = lerp3(stained, dirt_c, k * 0.25);
                        } else {
                            q.c = record.mix(q.c, dirt_c, k);
                        }
                        q.r = lerp(q.r, 0.95, k);
                        q.m = lerp(q.m, 0.0, k);
                    }
                    q.ao *= 1.0 - 0.3 * hollow * a;
                }
                "grime" => {
                    let hollow = *hollow;
                    let hid = self.hidden.as_ref().map_or(0.0, |h| h.at(p, n));
                    let cloud = at.field(0.13, 5, seed);
                    let mottle = at.field(0.018, 4, seed + 1);
                    let fine = at.field(0.004, 2, seed + 2);
                    // rain draws the film into thin uneven runs on what stands up
                    let upright = 1.0 - sm(0.45, 0.8, n[1].abs());
                    let run = if upright == 0.0 { 0.0 } else {
                        let column = at.project(Projection::Run(0.07), 0.009, 3, seed + 3);
                        let line = sm(0.5, 0.72, column);
                        if line == 0.0 { 0.0 } else {
                            line * sm(0.38, 0.62, at.project(Projection::Run(0.4), 0.07, 3, seed + 4)) * upright
                        }
                    };
                    // a thin film nearly everywhere, never even
                    let film = a * (0.2 + 0.6 * sm(0.25, 0.85, cloud * 0.65 + mottle * 0.35) + 0.35 * run);
                    // thick and dark where hands, brushes and rain don't reach
                    let deep = sm(0.24 - 0.2 * a, 0.52 - 0.2 * a, hid * (1.0 + (cloud - 0.5) * 1.2 + (mottle - 0.5) * 1.6) + hollow * 0.2);
                    let deep = deep * (0.45 + 0.55 * a.sqrt());
                    // the film is road dust here and rust dust there
                    let rusty = sm(0.5, 0.66, at.field(0.19, 3, seed + 5));
                    // Bare metal stays metal under a thin film; an even dull coat over it reads as
                    // concrete. Chips through paint keep the film they always had.
                    let bare = sm(0.3, 0.8, orm[2].min(q.m));
                    q.c = record.grime(q.c, film * lerp(1.0, 0.3, bare), deep, fine, rusty, l.color);
                    let k = (film * lerp(0.6, 0.35, bare) + deep).min(1.0);
                    q.r = lerp(q.r, 0.82 + 0.1 * (fine - 0.5), k);
                    q.m = lerp(q.m, 0.0, (film * lerp(0.4, 0.05, bare) + deep).min(1.0));
                }
                // Only the picture for ambient light: no color, gloss or relief.
                "shade" => {
                    // a mask says where; without one it is where parts box each other in
                    let k = if coat.is_some() { 1.0 } else {
                        sm(0.12, 0.7, self.hidden.as_ref().map_or(0.0, |h| h.at(p, n)))
                    };
                    q.ao *= 1.0 - a * k;
                }
                "rust" => {
                    let edge = *edge;
                    let hollow = *hollow;
                    let big = at.field(0.11, 5, seed);
                    let fine = at.field(0.01, 4, seed + 1);
                    let v = edge * 0.3 + hollow * 0.45 + low.powi(2) * 0.25
                        + (big - 0.5) * 2.2
                        + (fine - 0.5) * 1.1;
                    let k = sm(0.62 - 0.62 * a, 0.68 - 0.62 * a, v);
                    // thin brown runs that start under an edge or a rusty spot and fade downward
                    let stain = if k == 1.0 { 0.0 } else {
                        effects::run_down(&self.out, at, n, a, seed, self.hi[1]) * (1.0 - k)
                    };
                    q.c = record.mix(q.c, mix_rust(stain), (stain * 1.1).min(0.88));
                    q.r = lerp(q.r, 0.72, stain);
                    q.m = lerp(q.m, 0.0, stain);
                    if k > 0.0 {
                        let ax = if n[0].abs() > n[2].abs() { p[2] } else { p[0] };
                        let by = if n[1].abs() > 0.7 { p[2] } else { p[1] };
                        let t = mat::texel("rust", &self.rust, ax / self.rust.repeat, by / self.rust.repeat);
                        q.c = record.mix(q.c, l.color.map_or(t.c, |c| scale(c, 0.6 + 0.8 * t.h)), k);
                        q.r = lerp(q.r, t.r, k);
                        q.m = lerp(q.m, 0.0, k);
                        let e = 0.0015;
                        let g = [0, 1, 2].map(|j| {
                            let mut o = p;
                            o[j] += e;
                            fbm3(o, 0.01, 4, seed + 1) - fine
                        });
                        let g = sub(g, scale(n, dot(g, n)));
                        q.n = norm(sub(q.n, scale(g, 2.2 * k)));
                    }
                }
                "dust" => {
                    let hollow = *hollow;
                    // settles on what faces up: tops, ledges, the upper side of every bump
                    let up = sm(0.55, 0.92, n[1]);
                    let soft = at.field(0.09, 4, seed) - 0.5;
                    let fine = at.field(0.0025, 2, seed + 1);
                    let ledge = q.n[1].max(0.0) * (1.0 - up);
                    let v = up * 1.05 + ledge * 1.4 + (1.0 - q.ao) * (0.5 + up) + hollow * 0.3 + soft * 0.7;
                    let k = sm(0.75 - 0.65 * a, 1.45 - 0.65 * a, v) * (0.5 + 0.5 * sm(0.25, 0.7, fine)) * 0.9;
                    let col = l.color.unwrap_or([0.64, 0.59, 0.51]);
                    q.c = record.mix(q.c, scale(col, 0.85 + 0.3 * fine), k);
                    q.r = lerp(q.r, 0.97, k);
                    q.m = lerp(q.m, 0.0, k);
                }
                "lake" | "river" | "puddle" => {
                    if let (Some(shore), true) = (&self.shore, n[1] > 0.7) {
                        // the amount carries the depth, in tens of metres
                        let w = shore.shade(&l.kind, p, a * 10.0, l.color, seed);
                        q.c = w.color.map(|x| x.clamp(0.0, 1.0));
                        q.r = w.rough;
                        q.m = 0.0;
                        q.ao = 1.0;
                        q.n = norm(w.normal);
                    }
                }
                "vary" => {
                    let big = at.field(0.22, 4, seed) - 0.5;
                    let small = at.field(0.035, 3, seed + 1) - 0.5;
                    q.r = (q.r + a * (big * 0.55 + small * 0.25)).clamp(0.04, 1.0);
                    q.c = record.vary(q.c, 1.0 + a * (big * 0.16 + small * 0.08));
                }
                "wet" => {
                    let pool = sm(0.52, 0.62, at.field(0.2, 4, seed) + n[1].max(0.0) * 0.08 + low * 0.08);
                    let k = a * (0.55 + 0.45 * pool);
                    q.c = scale(q.c, 1.0 - 0.55 * k);
                    q.r = lerp(q.r, 0.04, a * (0.75 + 0.25 * pool));
                    q.n = norm(lerp3(q.n, n, a * pool * 0.9));
                }
                _ => {}
            }
            if let Some((c, before)) = before {
                q = self.masked(c, before, q, p, n, record);
            }
        }
        q
    }

    /// Lays lettering and pictures on a point.
    fn ink(&self, q: &mut Point, p: V, n: V, which: std::ops::Range<usize>) {
        let mid = scale(add(self.lo, self.hi), 0.5);
        for s in &self.stamps[which] {
            let facing = dot(n, s.n);
            if facing < 0.35 {
                continue;
            }
            let d = sub(p, mid);
            let u = (dot(d, s.right) - s.mid[0]) / s.w + 0.5;
            let v = 0.5 - (dot(d, s.up) - s.mid[1]) / s.h;
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                continue;
            }
            let t = s.picture.sample(u, v);
            let a = t[3] * sm(0.35, 0.55, facing);
            let ink = match s.color {
                Some(k) => k,
                None => [t[0], t[1], t[2]],
            };
            q.c = lerp3(q.c, ink, a);
            q.r = lerp(q.r, 0.45, a);
            q.m = lerp(q.m, 0.0, a);
        }
    }

    /// The point after a layer, taken back to `before` where the mask leaves it bare.
    fn masked(&self, (coat, k): (&Masked, f32), before: Point, q: Point, p: V, n: V, record: &mut Record<'_>) -> Point {
        let on = match &coat.look {
            Some(look) => look.shade(p, n),
            None => q,
        };
        // paint on a lacquer lies as level as the lacquer does; a depth or a rust brings its own relief
        let level = self.lacquer && coat.look.as_ref().is_some_and(|l| l.plain);
        let mut out = Point {
            c: record.mix(before.c, on.c, k),
            r: lerp(before.r, on.r, k),
            m: lerp(before.m, on.m, k),
            ao: lerp(before.ao, on.ao, k),
            n: if level { before.n } else { norm(lerp3(before.n, on.n, k)) },
            edge: [lerp(before.edge[0], on.edge[0], k), lerp(before.edge[1], on.edge[1], k)],
        };
        if coat.depth != 0.0 {
            // the step at the edge of the coat catches the light
            let t = norm(cross(n, if n[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] }));
            for t in [t, cross(n, t)] {
                let o = scale(t, coat.px);
                let rise = (coat.field.at(add(p, o), n) - coat.field.at(sub(p, o), n)) * coat.depth / (2.0 * coat.px);
                out.n = sub(out.n, scale(t, rise.clamp(-1.2, 1.2)));
            }
            out.n = norm(out.n);
        }
        out
    }


    /// Whether chips through the paint should expose metal.
    fn painted(&self) -> bool {
        self.plain_paint
    }
}

/// Layers that turn the upward faces of a shape into open water.
const WATERS: [&str; 3] = ["lake", "river", "puddle"];

fn named(base: &TextureRecipe, what: &str) -> bool {
    matches!(base, TextureRecipe::Mat { name, .. } if name == what)
}

fn enamel_or_powder(name: &str) -> bool {
    matches!(name.strip_prefix("dyed_").unwrap_or(name), "enamel_paint" | "powder_coat")
}

fn painted_scan(name: &str) -> bool {
    name.contains("paint") && (name.contains("metal") || name.contains("shutter"))
}

/// A coat of paint over metal, so wear goes through to bare steel.
/// Inspect the scan name alone, even when the script supplied a full path.
/// This is also the substrate flag passed to the GPU.
pub fn painted_metal(base: &TextureRecipe) -> bool {
    let TextureRecipe::Mat { name, path, .. } = base else { return false };
    matches!(name.as_str(), "paint" | "lacquer" | "cracked_paint" | "dyed_cracked_paint")
        || enamel_or_powder(name)
        || (name == "scan" && path.as_deref().and_then(|p| p.rsplit('/').next()).is_some_and(painted_scan))
}

/// Only invalidate a historical bake when uncolored wear may have used the
/// old substrate flag. The GPU used to include directory names in scan names.
pub(crate) fn changed_wear(recipe: &TextureRecipe) -> bool {
    let TextureRecipe::Finish { base, layers, .. } = recipe else { return false };
    let changed = match base.as_ref() {
        TextureRecipe::Mat { name, path, .. } if name == "scan" =>
            path.as_deref().is_some_and(painted_scan) && !painted_metal(base),
        TextureRecipe::Mat { name, .. } => enamel_or_powder(name),
        _ => false,
    };
    layers.iter().any(|l| {
        (changed && l.kind == "wear" && l.color.is_none())
            || l.coat.as_ref().and_then(|c| c.look.as_deref()).is_some_and(changed_wear)
    })
}

/// Only active rust layers need a new bake after the runoff change.
pub(crate) fn rust_runs(recipe: &TextureRecipe) -> bool {
    let TextureRecipe::Finish { layers, .. } = recipe else { return false };
    layers.iter().any(|layer| {
        if let Some(look) = layer.coat.as_ref().and_then(|coat| coat.look.as_deref()) {
            return rust_runs(look);
        }
        layer.kind == "rust" && layer.amount.is_finite() && layer.amount > 0.0
    })
}

/// Everything the points of one mesh need to know about their look.
fn prepare<'a>(
    mesh: &MeshData,
    size: u32,
    recipe: &'a TextureRecipe,
    seed: u64,
) -> RezeResult<Scene<'a>> {
    let (base, layers, marks) = parts(recipe);
    for l in layers {
        if !["wear", "worn", "dirt", "grime", "dust", "rust", "wet", "shade", "vary"].contains(&l.kind.as_str()) && !WATERS.contains(&l.kind.as_str()) && l.coat.as_ref().is_none_or(|c| c.look.is_none()) {
            return Err(RezeError::invalid(format!("layer \"{}\": use wear, worn, dirt, grime, dust, rust, wet or shade", l.kind)));
        }
    }
    let (lo, hi) = mesh.bounds();
    let diag = dot(sub(hi, lo), sub(hi, lo)).sqrt().max(1e-3);
    let reach = (diag * 0.025).clamp(0.003, 0.03);
    let needs = |kinds: &[&str]| layers.iter().any(|l| {
        l.coat.as_ref().is_none_or(|c| c.look.is_none()) && kinds.contains(&l.kind.as_str())
    });
    let outer = needs(&["wear", "rust"]);
    let hollows = needs(&["dirt", "grime", "dust", "rust"]);
    let (out, inner) = if outer || hollows {
        let (out, inner) = sharp_edges(mesh, (diag * 1e-5).max(1e-6));
        (if outer { out } else { Vec::new() }, if hollows { inner } else { Vec::new() })
    } else {
        (Vec::new(), Vec::new())
    };
    let tile_size = size.clamp(512, crate::MAX_TEXTURE_SIZE);
    // Coats on this one mesh have the same scale, seed and frame of reference.
    // Prepare each distinct look once, keeping a separate field for each mask.
    let mut looks = Vec::new();
    let coats: Vec<Option<Masked>> = layers.iter()
        .map(|l| l.coat.as_deref().map(|c| coat(mesh, size, c, seed, &mut looks)).transpose())
        .collect::<RezeResult<_>>()?;
    let worn = layers.iter().any(|l| l.kind == "worn").then(|| {
        let mut w = worn::Worn::new(mesh, crate::mask::texel(mesh, size));
        w.texels(mesh, size);
        for (i, l) in layers.iter().enumerate().filter(|(_, l)| l.kind == "worn" && l.amount.is_finite()) {
            // the amount and the number of the copy, as the bake will ask for them
            let a = l.amount.clamp(0.0, 1.0);
            if a > 0.0 {
                w.plan(a, fields::seed(i) + coats[i].as_ref().map_or(0, |c: &Masked| c.marks as u64) * 1_000_003);
            }
        }
        w
    });
    Ok(Scene {
        tile: crate::tiles::tile(tile_size, base)?,
        tile_size: tile_size as usize,
        repeat: recipe.tile_repeat_m(),
        lo,
        hi,
        out: Edges::new(out, reach),
        inner: Edges::new(inner, reach * 2.0),
        layers,
        stamps: marks.iter().map(stamp).collect::<RezeResult<_>>()?,
        rust: Ctx { a: mat::rgb(0x9a5326), b: mat::rgb(0x45220f), repeat: 0.4, seed, texel_m: diag * 2.0 / size as f32 },
        plain_paint: painted_metal(base),
        lacquer: named(base, "lacquer"),
        plain: layers.is_empty() && marks.is_empty() && (named(base, "paint") || named(base, "lacquer")),
        shore: layers.iter().any(|l| WATERS.contains(&l.kind.as_str())).then(|| crate::water::Shore::new(mesh)),
        scanned: matches!(base, TextureRecipe::Mat { name, .. } if name == "scan"),
        coats,
        hidden: if layers.iter().any(|l| l.kind == "grime" || l.kind == "worn" || (l.kind == "shade" && l.coat.is_none())) {
            crate::hidden::Hidden::for_mesh(mesh)
        } else {
            None
        },
        worn,
    })
}

fn coat<'a>(
    mesh: &MeshData, size: u32, c: &'a Coat, seed: u64,
    looks: &mut Vec<(&'a TextureRecipe, Arc<Scene<'a>>)>,
) -> RezeResult<Masked<'a>> {
    let px = crate::mask::texel(mesh, size);
    let look = c.look.as_deref().map(|recipe| -> RezeResult<_> {
        if let Some((_, prepared)) = looks.iter().find(|(key, _)| *key == recipe) {
            return Ok(Arc::clone(prepared));
        }
        let prepared = Arc::new(prepare(mesh, size, recipe, seed)?);
        looks.push((recipe, Arc::clone(&prepared)));
        Ok(prepared)
    }).transpose()?;
    Ok(Masked { field: Field::new(&c.mask, c.frame.as_ref(), mesh, px)?, look, depth: c.depth_m, px, marks: c.marks, letters: repaint::has_letters(&c.mask) })
}

/// Fill six texels beyond UV islands. Only the previous ring can reach new
/// pixels. Visit its destinations in order so ties still take the source on
/// the left first, then the right, above and below, as in a full image sweep.
fn grow_islands(covered: &mut [bool], s: usize, mut copy: impl FnMut(usize, usize)) {
    let neighbors = |i: usize| {
        let x = if s.is_power_of_two() { i & (s - 1) } else { i % s };
        [
            (x + 1 < s).then_some(i + 1),
            (x > 0).then_some(i.wrapping_sub(1)),
            (i + s < s * s).then_some(i + s),
            (i >= s).then_some(i.wrapping_sub(s)),
        ]
    };
    // Avoid testing the four neighbors of each interior texel in turn.
    // A row outside the image cannot expose an edge.
    let mut ring: Vec<u32> = covered.par_chunks_exact(s).enumerate().flat_map_iter(|(y, row)| {
        let start = y * s;
        let up = &covered[start.saturating_sub(s)..][..s];
        let down = &covered[(start + s).min(covered.len() - s)..][..s];
        row.chunks(32).enumerate().flat_map(move |(k, part)| {
            let a = k * 32;
            let b = a + part.len();
            let full = part == [true; 32] && up[a..b] == [true; 32] && down[a..b] == [true; 32]
                && (a == 0 || row[a - 1]) && (b == s || row[b]);
            let end = if full || part == [false; 32] { a } else { b };
            (a..end).filter_map(move |x| {
                let edge = row[x] && (!(up[x] & down[x]) ||
                    (x > 0 && !row[x - 1]) || (x + 1 < s && !row[x + 1]));
                edge.then_some((start + x) as u32)
            })
        })
    }).collect();
    let mut next = Vec::new();
    for _ in 0..6 {
        if ring.is_empty() {
            break;
        }
        next.clear();
        for dir in 0..4 {
            for &pixel in &ring {
                let i = pixel as usize;
                if let Some(j) = neighbors(i)[dir] {
                    if !covered[j] {
                        copy(i, j);
                        covered[j] = true;
                        next.push(j as u32);
                    }
                }
            }
        }
        std::mem::swap(&mut ring, &mut next);
    }
}

pub(crate) fn bake(
    mesh: &MeshData,
    size: u32,
    recipe: &TextureRecipe,
    seed: u64,
    cache: Option<&dyn repaint::PaintCache>,
) -> RezeResult<RawMaps> {
    let (base, layers, _) = parts(recipe);
    if mesh.uvs.len() != mesh.positions.len() {
        return Err(RezeError::texture("this mesh has no UVs to bake into; unwrap it first"));
    }
    let _tiles = crate::tiles::Shared::new();
    let side = size as usize;
    let mut partial = None;
    let location = |&(ti, b1, b2, _): &raster::Hit| {
        let tri = *mesh.indices.get(ti as usize)?;
        let bary = [1.0 - b1 - b2, b1, b2];
        let blend = |values: &[V]| {
            (0..3).fold([0.0; 3], |acc, k| add(acc, scale(values[tri[k] as usize], bary[k])))
        };
        Some((ti, blend(&mesh.positions), norm(blend(&mesh.normals))))
    };

    // Never initialize a parallel shader from behind a lock in the pool.
    // An empty page index goes straight to the usual single raster pass.
    if let Some(store) = cache.filter(|c| c.has_blocks(strips::count(side))) {
        let mut output = on(Work::Bake, || strips::Output::new(mesh, side, false));
        let tile = size.clamp(512, crate::MAX_TEXTURE_SIZE);
        let color = on(Work::Maps, || crate::tiles::pigment(tile, base, || repaint::color(tile, base)));
        let sample = Sampler {
            tile_size: tile as usize, repeat: recipe.tile_repeat_m(), albedo: &color, surface: None,
        };
        let reused = on(Work::Bake, || output.visit(mesh, |block, hits, strip| {
            let Some(bytes) = store.read(block) else { return false };
            let mut cursor = bytes.as_slice();
            for (i, hit) in hits.iter().enumerate() {
                if let Some((_, p, n)) = location(hit) {
                    let Some(value) = repaint::replay(&mut cursor, sample.base::<false>(p, n).0) else { return false };
                    strip.write(i, value);
                }
            }
            cursor.is_empty()
        }));
        drop(color);
        if output.complete() {
            on(Work::Maps, || repaint::check_masks(mesh, size, layers))?;
            for _ in 0..reused { store.reused(); }
            return Ok(on(Work::Bake, || output.finish()));
        }
        // Don't retain any of the output through prepare if every read failed.
        if reused != 0 { partial = Some((output, store, reused)); }
    }

    let scene = on(Work::Maps, || prepare(mesh, size, recipe, seed))?;
    let start = std::time::Instant::now();
    let mut output = if let Some((output, store, reused)) = partial {
        for _ in 0..reused { store.reused(); }
        output
    } else {
        strips::Output::new(mesh, side, scene.worn.is_some() || layers.iter().any(|l| l.coat.as_ref().and_then(|c| c.look.as_deref()).is_some_and(has_worn)))
    };

    let frames: Vec<(V, V)> = mesh
        .indices
        .par_iter()
        .map(|tri| {
            let [a, b, c] = tri.map(|v| mesh.positions[v as usize]);
            let [ta, tb, tc] = tri.map(|v| mesh.uvs[v as usize]);
            let (e1, e2) = (sub(b, a), sub(c, a));
            let (d1, d2) = ([tb[0] - ta[0], tb[1] - ta[1]], [tc[0] - ta[0], tc[1] - ta[1]]);
            let det = d1[0] * d2[1] - d2[0] * d1[1];
            let f = if det.abs() > 1e-12 { det.signum() } else { 1.0 };
            let du = scale(sub(scale(e1, d2[1]), scale(e2, d1[1])), f);
            let dv = scale(sub(scale(e2, d1[0]), scale(e1, d2[0])), f);
            (norm(du), norm(scale(dv, -1.0)))
        })
        .collect();

    let kernel = if layers.iter().any(|l| matches!(l.kind.as_str(),
        "wear" | "worn" | "dirt" | "grime" | "rust" | "dust" | "vary" | "wet")) {
        fields::kernel()
    } else { None };
    let texel = |ti: u32, q: &Point| {
        let half = mesh.mat_slots.get(ti as usize).is_some_and(|s| s & worn::HALF_SLOT != 0);
        [to_u8(q.edge[0]), to_u8(q.edge[1]), 1 + u8::from(half)]
    };

    // A failed decode may have made partial writes. Revisit every covered
    // texel of each outstanding band, even if its coverage bit is already set.
    output.visit(mesh, |block, hits, strip| {
        let mut bytes = Vec::new();
        let writer = cache.and_then(|store| {
            store.missed();
            let covered = hits.iter().filter(|h| h.0 != u32::MAX).count();
            let max = covered * repaint::stride(layers);
            let space = store.reserve(max)?;
            bytes.try_reserve_exact(max).ok()?;
            Some((store, space))
        });
        let mut record = Record(writer.as_ref().map(|_| &mut bytes));
        let points = hits.iter().enumerate().filter_map(|(i, hit)| {
            let (ti, p, n) = location(hit)?;
            Some((i, ti, p, n))
        });
        fields::visit(kernel, points, |i, ti, at, n| {
            let q = scene.shade_with(at, n, &mut record);
            let (t, up) = frames[ti as usize];
            let t = norm(sub(t, scale(n, dot(t, n))));
            let mut up2 = cross(n, t);
            if dot(up2, up) < 0.0 {
                up2 = scale(up2, -1.0);
            }
            let tn = norm([dot(q.n, t), dot(q.n, up2), dot(q.n, n).max(0.3)]);
            let c = q.c.map(to_u8);
            let nb = tn.map(|x| to_u8(x * 0.5 + 0.5));
            let value = [c[0], c[1], c[2], nb[0], nb[1], nb[2], to_u8(q.ao), to_u8(q.r.clamp(0.03, 1.0)), to_u8(q.m)];
            record.finish(&value);
            strip.write(i, value);
            if !strip.edge.is_empty() {
                strip.edge[i] = texel(ti, &q);
            }
        });
        if let Some((store, _space)) = writer { store.write(block, &bytes); }
        true
    });
    if !output.edge.is_empty() {
        // the mask just past each island's edge, so that both sides of a seam blur the same thing
        around::fill(mesh, side, &mut output.edge, film::MARGIN as f32, |hits, edge| {
            let points = hits.iter().enumerate().filter_map(|(i, hit)| {
                let (ti, p, n) = location(hit)?;
                Some((i, ti, p, n))
            });
            fields::visit(kernel, points, |i, ti, at, n| {
                let mut at = at;
                at.mask_only = true;
                edge[i] = texel(ti, &scene.shade_with(at, n, &mut Record::default()));
            });
        });
        let px = scene.worn.as_ref().map_or_else(|| [crate::mask::texel(mesh, size); 2], |w| w.sizes());
        let capped = output.film(px);
        if std::env::var_os("REZE_FILM_STATS").is_some() {
            eprintln!("film: texel {:.3} mm (half density {:.3}), {capped} texels at the slope cap", px[0] * 1000.0, px[1] * 1000.0);
        }
    }
    drop(frames);
    drop(scene);
    let result = output.finish();
    reze_types::spent::add(Work::Bake, start.elapsed());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeating_a_tint_tile_keeps_its_brightness_and_roughness() {
        fn tile(side: usize) -> RawMaps {
            let repeat = side * side / 2;
            greyed(RawMaps {
                albedo_rgb: [60, 70, 100, 72, 84, 120].repeat(repeat),
                normal_rgb: [128, 128, 255].repeat(2 * repeat),
                orm_rgb: [255, 224, 0, 180, 224, 0].repeat(repeat),
                stats: Default::default(),
            })
        }

        let small = tile(64);
        let large = tile(1024);
        // The two colors are in a 5:6 ratio. Both are below the white clip.
        let expected = [209, 209, 209, 250, 250, 250];
        for tile in [&small, &large] {
            assert_eq!(&tile.albedo_rgb[..6], &expected);
            assert_eq!(&tile.orm_rgb[..6], &[255, 191, 255, 180, 191, 255]);
            assert_eq!(tile.stats.roughness_mean, 191.0 / 255.0);
        }
    }

    #[test]
    fn baking_a_dye_matches_the_quantized_grey_set_and_material_factors() {
        for (name, color, rough, metal) in [
            ("paint", [0.01f32, 0.57, 1.0], Some(0.0f32), Some(1.0f32)),
            ("wood", [0.0, 0.31, 0.07], None, Some(0.0)),
            ("enamel_paint", [0.17, 0.93, 0.04], Some(0.55), Some(0.4)),
            ("tire_rubber", [1.0; 3], Some(0.85), None),
        ] {
            let tint = serde_json::from_value(serde_json::json!({
                "kind": "mat", "name": format!("tint_{name}"), "repeat": 0.4, "seed": 21,
            })).unwrap();
            let dyed = serde_json::from_value(serde_json::json!({
                "kind": "mat", "name": format!("dyed_{name}"), "repeat": 0.4, "seed": 21,
                "colors": [color], "rough": rough, "metal": metal,
            })).unwrap();
            let mut reference = mat_maps(65, &tint);
            for p in reference.albedo_rgb.chunks_exact_mut(3) {
                for (v, dye) in p.iter_mut().zip(color) {
                    let g = if crate::mat_vehicle::flat(name) { 1.0 } else { crate::noise::srgb_to_linear(*v as f32 / 255.0) };
                    *v = to_u8(crate::noise::linear_to_srgb(g * dye));
                }
            }
            for p in reference.orm_rgb.chunks_exact_mut(3) {
                p[1] = (p[1] as f32 * rough.unwrap_or(1.0)).round() as u8;
                p[2] = (p[2] as f32 * metal.unwrap_or(1.0)).round() as u8;
            }
            let actual = mat_maps(65, &dyed);
            assert_eq!(reference.albedo_rgb, actual.albedo_rgb, "{name}");
            assert_eq!(reference.normal_rgb, actual.normal_rgb, "{name}");
            assert_eq!(reference.orm_rgb, actual.orm_rgb, "{name}");
            assert_eq!(actual.stats, compute_stats(&reference.albedo_rgb, &reference.normal_rgb, &reference.orm_rgb));
        }
    }

    #[test]
    fn tint_keeps_the_dark_floor_and_the_roughness_contrast() {
        let tile = greyed(RawMaps {
            albedo_rgb: vec![0, 0, 0, 2, 2, 2],
            normal_rgb: vec![120, 131, 233, 115, 122, 244],
            orm_rgb: vec![90, 128, 0, 60, 192, 0],
            stats: Default::default(),
        });
        assert_eq!(tile.albedo_rgb, [0, 0, 0, 90, 90, 90]);
        assert_eq!(tile.orm_rgb, [90, 159, 255, 60, 223, 255]);
        assert_eq!(tile.normal_rgb, [120, 131, 233, 115, 122, 244]);
    }

    fn image_tile(w: u32, h: u32, pixels: &[u8], side: u32) -> RawMaps {
        let path = std::env::temp_dir().join(format!("reze-tile-{}-{w}x{h}-{side}.png", std::process::id()));
        {
            let mut enc = png::Encoder::new(std::fs::File::create(&path).unwrap(), w, h);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(pixels).unwrap();
        }
        let recipe = serde_json::from_value(serde_json::json!({
            "kind":"mat", "name":"image", "path":path, "repeat":1.0, "rough":0.48, "metal":0.2,
        })).unwrap();
        let tile = mat_maps(side, &recipe);
        std::fs::remove_file(path).unwrap();
        tile
    }

    #[test]
    fn image_tile_keeps_native_texels_and_vertical_repeats() {
        let rgb = [228, 28, 0, 28, 228, 255, 17, 67, 146, 0, 253, 42];
        let tile = image_tile(2, 2, &rgb, 2);
        assert_eq!(tile.albedo_rgb, rgb);
        assert_eq!(tile.orm_rgb, [255, 128, 51].repeat(4));
        assert_eq!(tile.normal_rgb, [128, 128, 255].repeat(4));
        assert_eq!(image_tile(2, 1, &rgb[..6], 2).albedo_rgb, rgb[..6].repeat(2));
    }

    #[test]
    fn image_tile_reduction_keeps_one_texel_threads_at_every_phase() {
        // Four bands of identical thread count with four positions in each
        // output pixel. A center tap would alternate solid black and grey.
        let threads: Vec<u8> = (0..16).flat_map(|y| {
            (0..16).flat_map(move |x| [if x % 4 == y / 4 { 255 } else { 0 }; 3])
        }).collect();
        let tile = image_tile(16, 16, &threads, 4);
        // One quarter white in linear light.
        assert_eq!(tile.albedo_rgb, [137; 48]);
        assert_eq!(tile.orm_rgb, [255, 128, 51].repeat(16));
        assert_eq!(tile.normal_rgb, [128, 128, 255].repeat(16));
    }

    #[test]
    fn image_tile_reduction_weights_partial_texels_and_repeats_rows() {
        let mut stripe = [0u8; 13 * 3];
        stripe[3 * 3] = 255;
        // Pixel 3 contributes one quarter to the first 3.25-pixel footprint
        // and three quarters to the next. A one-row source repeats vertically.
        let red = |n: f32| to_u8(crate::noise::linear_to_srgb(n / 13.0));
        let row = [red(1.), 0, 0, red(3.), 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(image_tile(13, 1, &stripe, 4).albedo_rgb, row.repeat(4));
        let col: Vec<u8> = row.chunks_exact(3).flat_map(|p| p.repeat(4)).collect();
        assert_eq!(image_tile(1, 13, &stripe, 4).albedo_rgb, col);
        let woven: Vec<u8> = (0..8).flat_map(|y| [if y == 0 { 255 } else { 0 }; 16 * 3]).collect();
        let expected = [[137; 12], [0; 12]].concat().repeat(2);
        assert_eq!(image_tile(16, 8, &woven, 4).albedo_rgb, expected);
    }

    #[test]
    fn image_tile_resizes_around_pixel_centers_and_wraps_at_edges() {
        // Bilinear samples a quarter texel to each side of both source centers.
        let rgb = [0, 0, 0, 200, 0, 0, 0, 160, 0, 200, 160, 0];
        let tile = image_tile(2, 2, &rgb, 4);
        for (i, pixel) in tile.albedo_rgb.chunks_exact(3).enumerate() {
            assert_eq!(pixel, [[50, 50, 150, 150][i % 4], [40, 40, 120, 120][i / 4], 0]);
        }
        // The center of each 2x2 footprint averages its own four pixels.
        let ramp: Vec<_> = (0..16).flat_map(|x| [x * 10, 0, 0]).collect();
        assert_eq!(image_tile(4, 4, &ramp, 2).albedo_rgb, [25,0,0, 45,0,0, 105,0,0, 125,0,0]);
    }

    #[test]
    fn project_folder_cannot_turn_a_brick_scan_into_painted_metal() {
        for (path, metal, changed) in [
            ("/paint/metal/scans/brick", false, true),
            ("C:/paint/scans/shutter", false, true),
            ("/ordinary/scans/paintedmetal", true, false),
            ("paintedshutter", true, false),
            ("brick", false, false),
        ] {
            let base = serde_json::json!({"kind":"mat","name":"scan","path":path,"repeat":0.4});
            assert_eq!(painted_metal(&serde_json::from_value(base.clone()).unwrap()), metal);
            let mut recipe = serde_json::json!({
                "kind":"finish", "base":base, "layers":[{"kind":"wear","amount":0.5}]
            });
            let stale = |v| changed_wear(&serde_json::from_value(v).unwrap());
            assert_eq!(stale(recipe.clone()), changed, "{path}");
            recipe["layers"][0]["color"] = serde_json::json!([0.2, 0.3, 0.4]);
            assert!(!stale(recipe), "{path}");
        }
    }

    #[test]
    fn byte_maps_match_the_material_and_wrapped_height_reference() {
        // Independent fixtures for the relief rule: no shading at 0.2 mm,
        // one third at 0.3 mm, full strength from 0.5 mm. Fine grain always
        // samples two pixels away, even on a small tile.
        for (name, side, repeat, seed, step, weight) in [
            ("paint", 64usize, 0.75f32, 18u64, 1i64, 0.0f32),
            ("paint", 256, 0.75, 18, 2, 0.0),
            ("lacquer", 64, 0.75, 18, 1, 0.0),
            ("lacquer", 257, 0.853, 18, 2, 0.0),
            ("clear_glass", 67, 0.75, 18, 1, 0.0),
            ("paint", 257, 0.853, u64::MAX, 2, 0.0),
            ("paint", 129, 50.0, u64::MAX - 1, 1, 0.0),
            ("paint", 131, 0.005, 1, 1, 0.0),
            ("molded_plastic", 67, 0.75, 18, 2, 0.0),
            ("skin", 67, 0.75, 18, 1, (0.00022 - 0.0002) / 0.0003),
            ("tire_rubber", 67, 0.75, 18, 2, 1.0 / 3.0),
            ("wood", 71, 0.75, 18, 1, 1.0),
            ("wood", 256, 0.75, 18, 2, 1.0),
        ] {
            let recipe: TextureRecipe = serde_json::from_value(serde_json::json!({
                "kind":"mat", "name":name, "colors":[[0.17, 0.51, 0.9], [0.2, 0.1, 0.1]],
                "seed":seed, "repeat":repeat, "rough":0.37, "metal":0.43,
            })).unwrap();
            let raw = mat_maps(side as u32, &recipe);
            if name == "skin" {
                assert!(raw.orm_rgb.chunks_exact(3).any(|o| o[0] < 255), "just above the relief cutoff");
            }
            let info = mat::info(name).unwrap();
            let ctx = Ctx { a:[0.17, 0.51, 0.9], b:[0.2, 0.1, 0.1], repeat,
                seed, texel_m:repeat / side as f32 };
            let texels: Vec<_> = (0..side * side).map(|i|
                mat::texel(info.name, &ctx, (i % side) as f32 / side as f32, (i / side) as f32 / side as f32)
            ).collect();
            let height: Vec<_> = texels.iter().map(|p| p.h.clamp(0.0, 1.0)).collect();
            let byte = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
            for (i, p) in texels.iter().enumerate() {
                let mut around = 0.0;
                for (dx, dy) in [(-2, 0), (2, 0), (0, -2), (0, 2), (-1, -1), (1, 1), (-1, 1), (1, -1)] {
                    let x = ((i % side) as i64 + dx * step).rem_euclid(side as i64);
                    let y = ((i / side) as i64 + dy * step).rem_euclid(side as i64);
                    around += height[y as usize * side + x as usize];
                }
                let ao = (1.0 - (around / 8.0 - height[i]).max(0.0) * 1.1 * weight).clamp(0.4, 1.0);
                let rough = (0.37 + (p.r - 0.55) * 0.4).clamp(0.03, 0.98);
                assert_eq!(&raw.albedo_rgb[i*3..][..3], &p.c.map(byte));
                assert_eq!(&raw.orm_rgb[i*3..][..3], &[byte(ao), byte(rough), byte(0.43)], "{name} side {side} pixel {i}");
            }
            let strength = info.relief * side as f32 / (8.0 * ctx.repeat);
            assert_eq!(raw.normal_rgb, height_to_normals(&height, side as u32, strength));
        }
    }

    #[test]
    fn growth_matches_six_synchronous_sweeps_including_ties_and_borders() {
        for (s, stride) in [
            (1, 1), (3, 2), (6, 5), (17, 31), (19, 361), (31, 7),
            (32, 1), (33, 43), (63, 117), (64, 32), (65, 71), (99, 205),
        ] {
            let mut actual: Vec<_> = (0..s * s)
                .map(|i| (i % stride == 0).then_some([i as u8; 9]))
                .collect();
            let mut expected = actual.clone();
            for _ in 0..6 {
                let before = expected.clone();
                for (i, t) in expected.iter_mut().enumerate().filter(|(_, p)| p.is_none()) {
                    let (x, y) = (i % s, i / s);
                    *t = [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)]
                        .into_iter()
                        .filter(|&(a, b)| a < s && b < s)
                        .find_map(|(a, b)| before[b * s + a]);
                }
            }
            let mut covered = actual.iter().map(Option::is_some).collect::<Vec<_>>();
            grow_islands(&mut covered, s, |i, j| actual[j] = actual[i]);
            assert!(covered.iter().zip(&expected).all(|(&got, t)| got == t.is_some()));
            assert_eq!(actual, expected, "side {s}, stride {stride}");
        }
    }

    #[test]
    fn all_map_channels_match_centered_bilinear_filtering() {
        for s in [1usize, 5, 16] {
            let pattern = |m: usize| (0..s * s * 3).map(|i| (m * i + 17) as u8).collect::<Vec<_>>();
            let (c, o, n) = (pattern(37), pattern(83), pattern(167));
            let surface = Surface::Maps { normal: n.clone(), orm: o.clone() };
            let sampler = Sampler { tile_size: s, repeat: 1.0, albedo: &c, surface: Some(&surface) };
            // Include the last column, last row, both seams and every channel.
            for y in 0..s {
                for x in 0..s {
                    for (tx, ty) in [(0.0, 0.0), (0.125, 0.25), (0.375, 0.375)] {
                        let uv = |i: usize, t: f32| (i as f32 + 0.5 + t) / s as f32;
                        let (u, v) = (uv(x, tx), uv(y, ty));
                        let ref_map = |data: &[u8]| {
                            let at = |i: usize, j: usize, k: usize| {
                                data[((j % s) * s + i % s) * 3 + k] as f32 / 255.
                            };
                            let a = u * s as f32 - 0.5 - x as f32;
                            let b = v * s as f32 - 0.5 - y as f32;
                            [0, 1, 2].map(|k| {
                                let row = |j| lerp(at(x, j, k), at(x + 1, j, k), a);
                                lerp(row(y), row(y + 1), b).to_bits()
                            })
                        };
                        let expected = [ref_map(&c), ref_map(&o), ref_map(&n)];
                        let full = sampler.tap::<true>(u, v);
                        assert_eq!(full.map(|rgb| rgb.map(f32::to_bits)), expected, "{s} {u} {v}");
                        assert_eq!(sampler.tap::<false>(u, v), [full[0], [0.; 3], [0.; 3]]);
                    }
                }
            }
        }
    }

    #[test]
    fn all_three_maps_wrap_at_the_same_seam() {
        let mut tile = brick_scan_tile(16);
        for (i, x) in tile.normal_rgb.iter_mut().enumerate() {
            *x = (i * 17) as u8;
        }
        let scene = test_scene(&tile, &[]);
        for u in [-2.0f32, -0.01, 0.0, 0.125, 0.99, 1.0, 3.25] {
            for v in [-0.5f32, 0.0, 0.2, 1.0, 2.15] {
                let expected = [&tile.albedo_rgb, &tile.orm_rgb, &tile.normal_rgb].map(|map| {
                    let x = u.rem_euclid(1.0) * 16.0 - 0.5;
                    let y = v.rem_euclid(1.0) * 16.0 - 0.5;
                    let (tx, ty) = (x - x.floor(), y - y.floor());
                    [0, 1, 2].map(|k| {
                        let at = |dx: i32, dy: i32| {
                            let i = (x.floor() as i32 + dx).rem_euclid(16) as usize;
                            let j = (y.floor() as i32 + dy).rem_euclid(16) as usize;
                            map[(j * 16 + i) * 3 + k] as f32 / 255.0
                        };
                        lerp(lerp(at(0, 0), at(1, 0), tx), lerp(at(0, 1), at(1, 1), tx), ty)
                    })
                });
                assert_eq!(scene.sampler().tap::<true>(u, v), expected);
                assert_eq!(scene.sampler().tap::<false>(u, v)[0], expected[0]);
                let p = [u, v, u - v];
                for n in [[1., 0., 0.], [-0.5, 0.5, 0.5], [0.7, -0.61, 0.4]] {
                    assert_eq!(scene.sampler().base::<false>(p, n).0, scene.sampler().base::<true>(p, n).0);
                }
            }
        }
    }

    #[test]
    fn level_tiles_keep_every_roughness_texel_and_all_wrapped_samples() {
        let maps = || {
            let mut m = brick_scan_tile(7);
            for (i, p) in m.orm_rgb.chunks_exact_mut(3).enumerate() {
                p.copy_from_slice(&[235, (31 * i) as u8, 97]);
            }
            for p in m.normal_rgb.chunks_exact_mut(3) { p.copy_from_slice(&[127, 129, 254]); }
            m
        };
        let tile = Tile::from(maps());
        let Surface::Coating { normal: Normals::Flat(_), rough, .. } = &tile.surface else { panic!("constant planes retained") };
        assert_eq!(rough.len(), 49);
        let full = maps();
        let surface = Surface::Maps { normal: full.normal_rgb, orm: full.orm_rgb };
        let linear = Sampler { tile_size: 7, repeat: 0.5, albedo: &tile.albedo_rgb, surface: Some(&surface) };
        let compact = Sampler { surface: Some(&tile.surface), ..linear };
        for i in -30..=30 {
            let (u, v) = (i as f32 / 14., i as f32 / 23.);
            assert_eq!(compact.tap::<true>(u, v), linear.tap::<true>(u, v));
        }
        for i in 0..3 {
            let mut map = maps();
            let channel = match i {
                0 => map.normal_rgb.last_mut().unwrap(),
                1 => &mut map.orm_rgb[48 * 3],
                _ => map.orm_rgb.last_mut().unwrap(),
            };
            *channel -= 1;
            assert!(matches!(Tile::from(map).surface, Surface::Maps { .. }));
        }
    }

    #[test]
    fn indexed_normals_sample_exactly_and_collisions_keep_the_full_maps() {
        let maps = || {
            let mut m = brick_scan_tile(16);
            for (i, p) in m.normal_rgb.chunks_exact_mut(3).enumerate() {
                p.copy_from_slice(&[120 + (i / 16) as u8, 120 + (i % 16) as u8, 254 + (i & 1) as u8]);
            }
            for p in m.orm_rgb.chunks_exact_mut(3) { p[0] = 255; p[2] = 1; }
            m
        };
        let tile = Tile::from(maps());
        let Surface::Coating { normal: Normals::Indexed { indices, .. }, .. } = &tile.surface
            else { panic!("expected indexed normals") };
        assert_eq!(indices.len(), 256);
        let full = maps();
        let surface = Surface::Maps { normal: full.normal_rgb, orm: full.orm_rgb };
        let linear = Sampler { tile_size: 16, repeat: 1., albedo: &tile.albedo_rgb, surface: Some(&surface) };
        let indexed = Sampler { surface: Some(&tile.surface), ..linear };
        for i in -255..=255 {
            let (u, v) = (i as f32 / 129., i as f32 / 93.);
            assert_eq!(indexed.tap::<true>(u, v), linear.tap::<true>(u, v));
        }
        for p in [[136, 120, 254], [120, 136, 254], [120, 120, 255]] {
            let mut map = maps();
            map.normal_rgb[255 * 3..].copy_from_slice(&p);
            assert!(matches!(Tile::from(map).surface, Surface::Maps { .. }));
        }
    }

    #[test]
    fn projection_matches_wrapped_coordinates_at_texel_and_tile_boundaries() {
        for side in [1usize, 7, 32] {
            let mut tile = brick_scan_tile(side);
            for (i, x) in tile.albedo_rgb.iter_mut().enumerate() { *x = (i * 139) as u8; }
            let surface = Surface::Maps { normal: tile.normal_rgb, orm: tile.orm_rgb };
            let sampler = Sampler {
                tile_size: side, repeat: 0.75, albedo: &tile.albedo_rgb, surface: Some(&surface),
            };
            let half = 0.5 / side as f32;
            for x in [-16_777_216.0, -1.0, -half, -0.0, half, 1.0 - half, 1.0, 1_000_000.25] {
                for u in [x.next_down(), x, x.next_up()] {
                    let p = [u, -u * 0.5, u * 1.5];
                    for (n, t, up) in [
                        ([1., 0., 0.], [0., 0., -1.], [0., 1., 0.]),
                        ([-1., 0., 0.], [0., 0., 1.], [0., 1., 0.]),
                        ([0., 1., 0.], [1., 0., 0.], [0., 0., -1.]),
                        ([0., -1., 0.], [1., 0., 0.], [0., 0., 1.]),
                        ([0., 0., 1.], [1., 0., 0.], [0., 1., 0.]),
                        ([0., 0., -1.], [-1., 0., 0.], [0., 1., 0.]),
                    ] {
                        let uv = [dot(p, t), -dot(p, up)].map(|x| (x / sampler.repeat).rem_euclid(1.0));
                        let [a, b] = uv.map(|x| x * side as f32 - 0.5);
                        let (tx, ty) = (a - a.floor(), b - b.floor());
                        let expected = [0, 1, 2].map(|k| {
                            let at = |x: i32, y: i32| {
                                let i = (a.floor() as i32 + x).rem_euclid(side as i32) as usize;
                                let j = (b.floor() as i32 + y).rem_euclid(side as i32) as usize;
                                tile.albedo_rgb[(j * side + i) * 3 + k] as f32 / 255.
                            };
                            lerp(lerp(at(0, 0), at(1, 0), tx), lerp(at(0, 1), at(1, 1), tx), ty)
                        });
                        for color in [sampler.base::<true>(p, n).0, sampler.base::<false>(p, n).0] {
                            assert_eq!(color.map(f32::to_bits), expected.map(f32::to_bits), "{p:?} {n:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn border_extrapolation_preserves_nonfinite_projection_on_both_paint_paths() {
        let tile = brick_scan_tile(7);
        let scene = test_scene(&tile, &[]);
        let sampler = scene.sampler();
        for axis in 0..3 {
            let mut vertex = [0.25, 0.5, 0.75];
            vertex[axis] = f32::MAX;
            // A triangle corner with a weight just over 1 in the seam border.
            let p = add(scale(vertex, 1.01), scale([0.0; 3], -0.01));
            assert!(p[axis].is_infinite());
            let mut n = [0.0; 3];
            n[axis] = 1.0;
            let t = [[0., 0., -1.], [1., 0., 0.], [1., 0., 0.]][axis];
            let up = [[0., 1., 0.], [0., 0., -1.], [0., 1., 0.]][axis];
            let expected = sampler.tap::<true>(dot(p, t) / sampler.repeat, -dot(p, up) / sampler.repeat);
            assert!(expected[0].iter().all(|c| c.is_nan()));
            let (color, orm, _) = sampler.base::<true>(p, n);
            for value in [color, orm, sampler.base::<false>(p, n).0] {
                assert!(value.iter().all(|c| c.is_nan()), "axis {axis}: {value:?}");
            }
        }
    }

    fn brick_scan_tile(size: usize) -> RawMaps {
        let mut albedo_rgb = vec![0u8; size * size * 3];
        let mut normal_rgb = vec![0u8; size * size * 3];
        let mut orm_rgb = vec![0u8; size * size * 3];
        for y in 0..size {
            for x in 0..size {
                let i = (y * size + x) * 3;
                // Left half of tile = red brick face, right half = recessed mortar joint.
                let is_mortar = x >= size / 2;
                let col = if is_mortar { [174u8, 168, 158] } else { [140u8, 61, 46] };
                let ao = if is_mortar { 96u8 } else { 184u8 };
                albedo_rgb[i..i + 3].copy_from_slice(&col);
                normal_rgb[i..i + 3].copy_from_slice(&[128, 128, 255]);
                orm_rgb[i..i + 3].copy_from_slice(&[ao, 210, 0]);
            }
        }
        let stats = compute_stats(&albedo_rgb, &normal_rgb, &orm_rgb);
        RawMaps { albedo_rgb, normal_rgb, orm_rgb, stats }
    }

    fn test_scene<'a>(tile: &RawMaps, ls: &'a [Layer]) -> Scene<'a> {
        Scene {
            worn: None,
            coats: ls.iter().map(|_| None).collect(),
            hidden: None,
            tile: std::sync::Arc::new(RawMaps {
                albedo_rgb: tile.albedo_rgb.clone(),
                normal_rgb: tile.normal_rgb.clone(),
                orm_rgb: tile.orm_rgb.clone(),
                stats: tile.stats.clone(),
            }.into()),
            tile_size: 16,
            repeat: 1.0,
            lo: [0.0, 0.0, 0.0],
            hi: [6.0, 3.0, 0.3],
            out: Edges::new(Vec::new(), 0.02),
            inner: Edges::new(Vec::new(), 0.04),
            layers: ls,
            stamps: Vec::new(),
            rust: Ctx { a: mat::rgb(0x9a5326), b: mat::rgb(0x45220f), repeat: 0.4, seed: 1, texel_m: 0.01 },
            plain_paint: false,
            lacquer: false,
            plain: false,
            shore: None,
            scanned: true,
        }
    }

    #[test]
    fn a_masked_effect_only_shades_covered_points() {
        // Vary always records its gain when it runs, even on uniform paint.
        let tile = brick_scan_tile(16);
        let layer: Layer = serde_json::from_value(serde_json::json!({
            "kind":"vary", "amount":0.9,
            "coat":{"mask":{"ramp":{"dir":[1.0,0.0,0.0],"from":0.0,"to":1.0}}}
        })).unwrap();
        let layers = [layer];
        let bare = test_scene(&tile, &[]);
        let effect = test_scene(&tile, &layers);
        let mut masked = test_scene(&tile, &layers);
        let mask = &layers[0].coat.as_ref().unwrap().mask;
        masked.coats[0] = Some(Masked {
            field: Field::new(mask, None, &MeshData::default(), 0.001).unwrap(),
            look: None, depth: 0.0, px: 0.001, marks: 0, letters: false,
        });
        let n = [0., 0., 1.];
        for (x, weight) in [(-0.1, 0.0), (0.0, 0.0), (0.5, 0.5), (1.0, 1.0)] {
            let p = [x, 0.25, 0.0];
            let (a, b) = (bare.shade(p, n), effect.shade(p, n));
            let mut ops = Vec::new();
            let q = masked.shade_with(At::single(p), n, &mut Record(Some(&mut ops)));
            assert_eq!(ops.is_empty(), weight == 0.0, "wasted shading at x={x}");
            assert_eq!(q.c, lerp3(a.c, b.c, weight));
            assert_eq!(q.r, lerp(a.r, b.r, weight));
            if weight == 0.0 {
                assert_eq!((q.n, q.ao, q.m), (a.n, a.ao, a.m));
            }
        }
    }

    #[test]
    fn packet_shading_preserves_every_channel_and_replay_order() {
        let tile = brick_scan_tile(16);
        let layers: Vec<_> = ["vary", "dirt", "wear", "grime", "rust", "dust", "wet", "wear", "vary"]
            .iter().enumerate().map(|(i, &name)| Layer {
                kind: name.into(), amount: 0.27 + (i % 4) as f32 * 0.21, color: None, coat: None,
            }).collect();
        let mut scene = test_scene(&tile, &layers);
        scene.out = Edges::new(vec![([-1.0, 0.01, 0.0], [2.0, 0.01, 0.0])], 0.04);
        for scanned in [false, true] {
            scene.scanned = scanned;
            scene.plain_paint = !scanned;
            let render = |kernel, count| {
                let mut pixels = Vec::new();
                let mut bytes = Vec::new();
                let mut record = Record(Some(&mut bytes));
                let points = (0..count).map(|i| {
                    let x = (i % 23) as f32 * 0.093 - 0.4;
                    let y = (i / 23) as f32 * 0.111 - 0.1;
                    (i * 3, i as u32 % 7, [x, y, 0.005], norm([x, y, 0.25]))
                });
                fields::visit(kernel, points, |i, tri, at, n| {
                    let q = scene.shade_with(at, n, &mut record);
                    pixels.push((i, tri, q.c.map(f32::to_bits), q.n.map(f32::to_bits),
                        [q.r, q.m, q.ao].map(f32::to_bits)));
                    record.finish(&[i as u8; 9]);
                });
                (pixels, bytes)
            };
            for n in [0, 1, 15, 16, 17, 33, 529] {
                let scalar = render(None, n);
                let wide = render(Some(fields::kernel().unwrap_or(fields::fbm_any)), n);
                assert_eq!(scalar.0, wide.0, "scan={scanned}, points={n}");
                assert!(scalar.1 == wide.1, "record, scan={scanned}, points={n}");
            }
        }
    }

    #[test]
    fn dirt_over_scanned_brick_preserves_brick_mortar_contrast() {
        let tile = brick_scan_tile(16);
        let layers = [Layer { kind: "dirt".to_string(), amount: 0.35, color: None, coat: None }];
        let clean = test_scene(&tile, &[]);
        let dirty = test_scene(&tile, &layers);
        let n = [0.0, 0.0, 1.0];

        // Sample across the lower wall (where dirt is strongest) on brick (x = k + 0.25) vs mortar (x = k + 0.75).
        let mut clean_diff = 0.0f32;
        let mut dirty_diff = 0.0f32;
        let mut clean_lum = 0.0f32;
        let mut dirty_lum = 0.0f32;
        let samples = 12;
        for s in 0..samples {
            let x_base = (s % 6) as f32;
            let y = 0.15 + (s / 6) as f32 * 0.35;
            let p_brick = [x_base + 0.25, y, 0.3];
            let p_mortar = [x_base + 0.75, y, 0.3];

            let cb = clean.shade(p_brick, n).c;
            let cm = clean.shade(p_mortar, n).c;
            let db = dirty.shade(p_brick, n).c;
            let dm = dirty.shade(p_mortar, n).c;

            let dist = |a: V, b: V| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
            let luma = |c: V| c[0] * 0.3 + c[1] * 0.6 + c[2] * 0.1;
            clean_diff += dist(cb, cm);
            dirty_diff += dist(db, dm);
            clean_lum += luma(cb) + luma(cm);
            dirty_lum += luma(db) + luma(dm);
        }

        // Dirt must visibly darken the lower wall,
        assert!(dirty_lum < clean_lum * 0.96, "dirt should darken the wall: clean={clean_lum} dirty={dirty_lum}");
        // but must NOT wipe out the brick-vs-mortar pattern by replacing both with flat brown.
        assert!(
            dirty_diff >= clean_diff * 0.50,
            "dirt over scanned brick erased brick/mortar contrast: clean_diff={clean_diff:.3} dirty_diff={dirty_diff:.3}"
        );
    }
}
