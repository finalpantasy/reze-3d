//! Which looks go on which sheet, and painting the sheets.

use crate::bvh::{Hit, Tree};
use crate::mesh::{d3, hidden, tangents};
use crate::{AtlasOptions, Mesh, Model, Plan};
use glam::{DVec2, DVec3};
use rayon::prelude::*;
use reze_types::{AlphaMode, GeneratedTextureMaps, MatId, MaterialDef, MeshData, TextureStats};
use reze_uv::charts::{charts, pack, quality, Chart, ChartOptions, Spot};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

mod card;
mod layout;
mod patches;
mod projection;
pub(crate) use layout::fit as fit_budget;
use projection::{Page, Surface, RAYS};
use reze_tex::pages::BakePages;

pub(super) struct Image {
    pub(super) w: u32,
    pub(super) h: u32,
    pub(super) size: u32,
    pub(super) rgb: Vec<u8>,
}

impl Image {
    pub(super) fn decode(png: &[u8]) -> Result<Image, String> {
        let bad = |e: png::DecodingError| format!("atlas: a texture could not be read: {e}");
        let mut d = png::Decoder::new(std::io::Cursor::new(png));
        d.set_transformations(png::Transformations::normalize_to_color8());
        let mut r = d.read_info().map_err(bad)?;
        let mut buf = vec![0; r.output_buffer_size().ok_or("atlas: texture too large")?];
        let info = r.next_frame(&mut buf).map_err(bad)?;
        if info.width == 0 || info.height == 0 {
            return Err("atlas: texture has zero width or height".into());
        }
        let step = info.color_type.samples();
        let rgb = buf[..info.buffer_size()]
            .chunks_exact(step)
            .flat_map(|p| if step < 3 { [p[0]; 3] } else { [p[0], p[1], p[2]] })
            .collect();
        Ok(Image { w: info.width, h: info.height, size: info.width.max(info.height), rgb })
    }

    /// Bilinear, repeating; values 0..1.
    fn at(&self, u: f64, v: f64) -> DVec3 {
        let u = if u.is_finite() { u } else { 0.0 };
        let v = if v.is_finite() { v } else { 0.0 };
        let (sw, sh) = (self.w as i64, self.h as i64);
        let (x, y) = (u * sw as f64 - 0.5, v * sh as f64 - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let px = |dx: i64, dy: i64| {
            let i = ((y0 as i64 + dy).rem_euclid(sh) * sw + (x0 as i64 + dx).rem_euclid(sw)) as usize * 3;
            DVec3::new(self.rgb[i] as f64, self.rgb[i + 1] as f64, self.rgb[i + 2] as f64) / 255.0
        };
        px(0, 0).lerp(px(1, 0), fx).lerp(px(0, 1).lerp(px(1, 1), fx), fy)
    }
}

#[inline]
fn uv_at(d: &MeshData, k: usize) -> DVec2 {
    d.uvs
        .get(k)
        .copied()
        .map(|u| {
            DVec2::new(
                if u[0].is_finite() { u[0] as f64 } else { 0.0 },
                if u[1].is_finite() { u[1] as f64 } else { 0.0 },
            )
        })
        .unwrap_or(DVec2::ZERO)
}

#[inline]
fn normal_at(d: &MeshData, k: usize, fallback: DVec3) -> DVec3 {
    d.normals
        .get(k)
        .copied()
        .map(d3)
        .filter(|v| v.is_finite())
        .and_then(|v| v.try_normalize())
        .unwrap_or(fallback)
}

struct Maps {
    albedo: Image,
    normal: Image,
    orm: Image,
    /// The color is the look's own; the picture only stands in for it.
    plain: bool,
    /// Roughness and metal of the picture are scaled by the look's.
    scaled: bool,
}

/// What a made texture says about itself after its hash, such as `;flat=1`.
fn says(t: &GeneratedTextureMaps, key: &str) -> bool {
    t.content_hash.split(';').skip(1).filter_map(|p| p.split_once('=')).any(|(k, v)| k == key && v.parse::<f64>().is_ok_and(|v| v != 0.0))
}

fn linear(c: f64) -> f64 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// A sampled picture as the exporter would show it on this look.
fn on_look(maps: &Maps, look: Option<&MaterialDef>, mut t: Texel) -> Texel {
    let Some(m) = look else { return t };
    let base = DVec3::new(m.base_color[0] as f64, m.base_color[1] as f64, m.base_color[2] as f64);
    let own = if maps.plain { DVec3::ONE } else { DVec3::from_array(t.color.to_array().map(linear)) };
    if maps.plain || base != DVec3::ONE {
        t.color = DVec3::from_array((own * base).to_array().map(srgb));
    }
    if maps.scaled {
        t.orm *= DVec3::new(1.0, m.roughness as f64, m.metallic as f64);
    }
    t
}

fn srgb(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// One surface point: color as stored (sRGB), normal in scene space, then ambient, rough, metal.
struct Texel {
    color: DVec3,
    normal: DVec3,
    orm: DVec3,
}

struct High {
    tree: Tree,
    /// Normals, uvs, tangents and material of every triangle.
    tris: Vec<([DVec3; 3], [DVec2; 3], [(DVec3, f64); 3], usize)>,
    looks: Vec<Option<MaterialDef>>,
    cage: f64,
}

struct Source {
    mesh: usize,
    look: Option<MaterialDef>,
    /// Fallback tangents for the original UVs, empty when borrowing the mesh's frame.
    old: Vec<[f32; 4]>,
    bake: Option<usize>,
    charts: Vec<Chart>,
    /// Vertex indices of every chart corner.
    corners: Vec<Vec<[u32; 3]>>,
    /// Detail wanted as a share of the settable density.
    want: f64,
    /// A photo scan: its texels set the detail, not the settable density.
    scan: bool,
}

/// Decodes a source look at a uv and turns its normal into scene space.
fn sample(maps: &Maps, uv: DVec2, n: DVec3, t: DVec3, w: f64, spread: DVec2, steps: u32) -> Texel {
    let mut sum = [DVec3::ZERO; 3];
    for i in 0..steps {
        for j in 0..steps {
            let at = uv + spread * (DVec2::new(i as f64 + 0.5, j as f64 + 0.5) / steps as f64 - 0.5);
            sum[0] += maps.albedo.at(at.x, at.y);
            sum[1] += maps.normal.at(at.x, at.y) * 2.0 - 1.0;
            sum[2] += maps.orm.at(at.x, at.y);
        }
    }
    let k = 1.0 / (steps * steps) as f64;
    let t = (t - n * n.dot(t)).normalize_or(n.any_orthonormal_vector());
    let b = n.cross(t) * w;
    let local = sum[1] * k;
    Texel { color: sum[0] * k, normal: (t * local.x + b * local.y + n * local.z).normalize_or(n), orm: sum[2] * k }
}

fn flat(m: Option<&MaterialDef>, n: DVec3) -> Texel {
    let (c, rough, metal) = m.map_or(([0.33f32; 4], 0.7, 0.0), |m| (m.base_color, m.roughness, m.metallic));
    Texel {
        color: DVec3::new(srgb(c[0] as f64), srgb(c[1] as f64), srgb(c[2] as f64)),
        normal: n,
        orm: DVec3::new(1.0, rough as f64, metal as f64),
    }
}

/// Sheets hold color, relief, roughness and metal. A look that needs more keeps its own material.
pub(super) fn eligible(m: Option<&MaterialDef>, maps: Option<&GeneratedTextureMaps>) -> bool {
    // Only flat color and the roughness/metal multipliers are consumed by
    // on_look. Even a zero specular factor or normal scale is significant.
    m.is_none_or(|m| matches!(m.alpha_mode, AlphaMode::Opaque) && m.emissive == [0.0; 3])
        && maps.is_none_or(|t| t.content_hash.split(';').skip(1).all(|p| {
            p.is_empty() || matches!(p.split_once('='), Some(("flat" | "tint", _)))
        }))
}

// A normal map is relative to the frame it was baked in. Reconstructing
// from UVs can change both the tangent direction and the bitangent sign.
fn fallback_tangents(d: &MeshData) -> Vec<[f32; 4]> {
    if crate::mesh::has_tangent_frame(d) { Vec::new() } else { tangents(d) }
}

fn source_frame<'a>(d: &'a MeshData, fallback: &'a [[f32; 4]]) -> &'a [[f32; 4]] {
    if fallback.is_empty() { &d.tangents } else { fallback }
}

fn build_high(model: &Model, meshes: &[&Mesh], cage: f64, low: &[&MeshData]) -> Result<High, String> {
    let (mut geo, mut tris, mut looks) = (Vec::new(), Vec::new(), Vec::new());
    for m in meshes {
        let d = &m.data;
        let fallback = fallback_tangents(d);
        let tg = source_frame(d, &fallback);
        let look = model.material(m.material.as_deref()).cloned();
        for t in &d.indices {
            let i = t.map(|x| x as usize);
            if i.iter().any(|&k| k >= d.positions.len()) {
                continue;
            }
            let p = i.map(|k| d3(d.positions[k]));
            let face_n = (p[1] - p[0]).cross(p[2] - p[0]).try_normalize().unwrap_or(DVec3::Y);
            geo.push(p);
            tris.push((
                i.map(|k| normal_at(d, k, face_n)),
                i.map(|k| uv_at(d, k)),
                i.map(|k| (DVec3::new(tg[k][0] as f64, tg[k][1] as f64, tg[k][2] as f64), tg[k][3] as f64)),
                looks.len(),
            ));
        }
        looks.push(look);
    }
    if geo.is_empty() {
        return Err("bake_from: the detailed shape is empty".into());
    }
    // rays start far enough out to clear whatever stands proud of the light shape
    let under = Tree::new(low.iter().flat_map(|d| d.indices.iter().map(|t| t.map(|i| d3(d.positions[i as usize])))).collect());
    let far = geo.par_iter().flatten().map(|p| under.nearest(*p).map_or(0.0, |h| h.t)).reduce(|| 0.0, f64::max);
    let cage = if cage > 0.0 { cage } else { far * 1.1 + 0.005 };
    let tree = Tree::new(geo);
    Ok(High { tree, tris, looks, cage })
}

impl High {
    /// The surface a light-shape point stands for. A ray that misses takes the nearest point, so
    /// there are no holes at corners.
    fn project(&self, p: DVec3, smooth: DVec3) -> Option<(Surface, DVec3, DVec3)> {
        let mut best: Option<(f64, Hit)> = None;
        let origin = p + smooth * self.cage;
        self.tree.ray(origin, -smooth, self.cage * 2.0, |h| {
            let t = &self.tris[h.tri as usize];
            let facing = (t.0[0] + t.0[1] + t.0[2]).dot(smooth) > 0.0;
            // the outermost surface the ray meets is the one that is seen
            let off = h.t;
            if facing && best.is_none_or(|b| off < b.0) {
                best = Some((off, h));
            }
            self.cage * 2.0
        });
        let h = best.map(|b| b.1).or_else(|| self.tree.nearest(p))?;
        let hit = Surface { tri: h.tri, u: h.u, v: h.v, blocked: 0 };
        let n = self.normal(hit).unwrap_or(smooth);
        let point = if best.is_some() { origin - smooth * h.t } else { p };
        Some((hit, n, point))
    }

    fn normal(&self, hit: Surface) -> Option<DVec3> {
        let t = &self.tris[hit.tri as usize];
        let w = hit.weights();
        (t.0[0] * w[0] + t.0[1] * w[1] + t.0[2] * w[2]).try_normalize()
    }

    fn at(&self, p: DVec3, aim: impl FnOnce() -> DVec3, maps: &HashMap<String, Maps>, turn: f64,
          page: &mut Page<'_>, batch: Option<(&mut card::Batch, usize)>) -> Texel {
        if let Some(hit) = page.next() {
            return self.shade(hit, self.normal(hit).unwrap_or_else(aim), maps);
        }
        let smooth = aim();
        let Some((mut hit, n, point)) = self.project(p, smooth) else { return flat(None, smooth) };
        if let Some((batch, slot)) = batch {
            let texel = self.shade(hit, n, maps);
            batch.push(slot, hit, texel.orm.x, reze_tex_gpu::AoSample {
                p: point.to_array(), n: n.to_array(), reach: projection::reach(self.cage), turn,
            });
            return texel;
        }
        hit.blocked = card::cpu(self, point, n, turn);
        page.record(hit);
        self.shade(hit, n, maps)
    }

    fn shade(&self, hit: Surface, n: DVec3, maps: &HashMap<String, Maps>) -> Texel {
        let t = &self.tris[hit.tri as usize];
        let w = hit.weights();
        let look = self.looks[t.3].as_ref();
        let mut out = match look.and_then(|m| m.texture_id.as_ref()).and_then(|id| maps.get(id)) {
            Some(src) => {
                let uv = t.1[0] * w[0] + t.1[1] * w[1] + t.1[2] * w[2];
                let tangent = t.2[0].0 * w[0] + t.2[1].0 * w[1] + t.2[2].0 * w[2];
                on_look(src, look, sample(src, uv, n, tangent, t.2[0].1, DVec2::ZERO, 1))
            }
            None => flat(look, n),
        };
        out.orm.x = card::ambient(out.orm.x, hit.blocked);
        out
    }
}

/// Normals averaged over all corners at one place, for rays that cannot split at hard edges.
fn smooth_normals(d: &MeshData) -> Vec<DVec3> {
    let key = |p: [f32; 3]| p.map(|x| (x as f64 * 1e5).round() as i64);
    let mut sum: HashMap<[i64; 3], DVec3> = HashMap::new();
    for t in &d.indices {
        let p = t.map(|i| d3(d.positions[i as usize]));
        let n = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
        for k in 0..3 {
            let a = (p[(k + 1) % 3] - p[k]).angle_between(p[(k + 2) % 3] - p[k]);
            if a.is_finite() {
                *sum.entry(key(d.positions[t[k] as usize])).or_default() += n * a;
            }
        }
    }
    d.positions
        .iter()
        .enumerate()
        .map(|(k, p)| sum.get(&key(*p)).and_then(|s| s.try_normalize()).unwrap_or_else(|| normal_at(d, k, DVec3::Y)))
        .collect()
}

/// Edges where a light shape bends.
fn hard_edges(d: &MeshData) -> Vec<[DVec3; 2]> {
    let key = |p: [f32; 3]| p.map(|x| (x as f64 * 1e5).round() as i64);
    let mut faces: BTreeMap<([i64; 3], [i64; 3]), ([DVec3; 2], DVec3, bool)> = BTreeMap::new();
    for t in &d.indices {
        let p = t.map(|i| d3(d.positions[i as usize]));
        let n = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
        for k in 0..3 {
            let (a, b) = (key(d.positions[t[k] as usize]), key(d.positions[t[(k + 1) % 3] as usize]));
            let e = faces.entry((a.min(b), a.max(b))).or_insert(([p[k], p[(k + 1) % 3]], n, false));
            e.2 |= e.1.dot(n) < 0.999;
        }
    }
    faces.into_values().filter(|e| e.2).map(|e| e.0).collect()
}

/// The ray direction: straight out of the face, turning into the averaged normal only near a hard
/// edge, so detail on flat faces is not skewed and corners still have no gaps.
fn aim(p: DVec3, own: DVec3, smooth: DVec3, edges: &[[DVec3; 2]], width: f64) -> DVec3 {
    let near = edges
        .iter()
        .map(|[a, b]| {
            let e = *b - *a;
            (*a + e * ((p - *a).dot(e) / e.length_squared().max(1e-18)).clamp(0.0, 1.0)).distance_squared(p)
        })
        .fold(f64::INFINITY, f64::min)
        .sqrt();
    smooth.lerp(own, (near / width.max(1e-9)).clamp(0.0, 1.0)).normalize_or(smooth)
}

/// A chart's box on a sheet, in pixels, and the chart whose pixels it uses.
#[derive(Clone, Copy)]
struct Item {
    source: usize,
    chart: usize,
    same: Option<(usize, bool)>,
}

/// Charts with the same outline and look (maybe mirrored) may use one set of pixels.
fn shape_key(s: &Source, c: &Chart, mirrored: bool) -> Vec<i64> {
    let mut tris: Vec<[[i64; 2]; 3]> = c
        .uv
        .iter()
        .map(|t| {
            let mut t = t.map(|p| {
                let u = if mirrored { c.size[0] - p[0] } else { p[0] };
                [(u * 500.0).round() as i64, (p[1] * 500.0).round() as i64]
            });
            t.sort_unstable();
            t
        })
        .collect();
    tris.sort_unstable();
    let look = s.look.as_ref().map_or(0, |m| m.id.bytes().fold(7i64, |h, b| h.wrapping_mul(131) ^ b as i64));
    let mut key = vec![look, s.bake.map_or(-1, |b| b as i64)];
    key.extend(tris.iter().flatten().flatten());
    key
}

fn boxes(sources: &[Source], items: &[Item], px_per_m: f64, size: u32, pad: u32) -> Vec<[u32; 2]> {
    let most = size.saturating_sub(2 * pad).max(4);
    items
        .iter()
        .map(|i| {
            let s = &sources[i.source];
            let c = &s.charts[i.chart];
            c.size.map(|x| {
                let raw = if x.is_finite() && x > 0.0 { (x * px_per_m * s.want).ceil() + 1.0 } else { 2.0 };
                raw.clamp(2.0, most as f64) as u32
            })
        })
        .collect()
}

fn too_long(sources: &[Source], items: &[Item], px_per_m: f64, size: u32, pad: u32) -> bool {
    items.iter().any(|i| {
        let s = &sources[i.source];
        let squeeze = if s.want < 1.0 && s.look.as_ref().is_none_or(|m| m.texture_id.is_none()) { 8.0 } else { 2.0 };
        s.charts[i.chart].size[0] * px_per_m * s.want + 1.0 > size.saturating_sub(2 * pad) as f64 * squeeze
    })
}

struct Patch {
    x0: usize,
    y0: usize,
    color: Vec<[u8; 3]>,
    normal: Vec<[u8; 3]>,
    orm: Vec<[u8; 3]>,
    used: Vec<bool>,
    w: usize,
}

fn byte(v: DVec3) -> [u8; 3] {
    [v.x, v.y, v.z].map(|c| (if c.is_finite() { c.clamp(0.0, 1.0) } else { 0.0 } * 255.0).round() as u8)
}

// A moving part can still address an earlier atlas. Keep those bindings
// intact. The suffix is distinct from every generated surface suffix.
fn free_id(id: String, taken: impl Fn(&str) -> bool) -> String {
    if !taken(&id) { return id; }
    let mut n = 2;
    loop {
        let name = format!("{id}_v{n}");
        if !taken(&name) { return name; }
        n += 1;
    }
}

pub(crate) fn build(model: &mut Model, high_meshes: &BTreeMap<String, Mesh>, plan: &Plan, o: &AtlasOptions, cache: Option<&dyn BakePages>) -> Result<Value, String> {
    let trial = crate::visibility_trial(plan);
    let cache = if trial { None } else { cache };
    let clock = std::time::Instant::now();
    let lap = |what: &str| {
        if std::env::var_os("REZE_ATLAS_TIMES").is_some() {
            eprintln!("{:8.1} ms  atlas: {what}", clock.elapsed().as_secs_f64() * 1e3);
        }
    };
    let layout::Layout { mut sources, items, shared, repeat, spots, size, density, px, sheets, kept, scans_tiling, painted_scans } =
        layout::layout(model, high_meshes, plan, o, lap)?;
    lap("packed");
    // One ordinary source has no unchanged neighbors when it is edited.
    // Its finished sheet already covers replay. Avoid opening another pack.
    let patch_store = if trial || (sources.len() <= 1 && plan.bakes.is_empty()) {
        None
    } else {
        plan.patch_cache.as_ref().and_then(|open| open())
    };
    // Tiling, animated and unused maps never need to be decoded here.
    let wanted: std::collections::HashSet<&str> = sources.iter()
        .filter(|s| s.bake.is_none()).filter_map(|s| s.look.as_ref()?.texture_id.as_deref())
        .chain(high_meshes.values().filter_map(|m| model.material(m.material.as_deref())?.texture_id.as_deref()))
        .collect();
    let mut decoded: HashMap<String, Maps> = HashMap::new();
    let mut images = HashMap::new();
    for (id, t) in model.textures.iter().filter(|t| wanted.contains(t.0.as_str())) {
        if patch_store.is_some() { images.insert(id.as_str(), patches::maps(t)); }
        decoded.insert(id.clone(), Maps { albedo: Image::decode(&t.albedo_png)?, normal: Image::decode(&t.normal_png)?, orm: Image::decode(&t.orm_png)?, plain: says(t, "flat"), scaled: says(t, "tint") });
    }
    sources.par_iter_mut().filter(|s| s.bake.is_none() && s.look.as_ref().is_some_and(|m| m.texture_id.is_some()))
        .for_each(|s| s.old = fallback_tangents(&model.meshes[s.mesh].data));
    // detailed shapes to bake from
    let mut highs = Vec::new();
    let mut cards = Vec::new();
    let mut shapes = HashMap::new();
    let counts = projection::Counts::default();
    for b in &plan.bakes {
        let meshes: Vec<&Mesh> = b.high.iter().filter_map(|id| high_meshes.get(id)).collect();
        let low: Vec<&MeshData> = sources.iter().filter(|s| s.bake == Some(highs.len())).map(|s| &model.meshes[s.mesh].data).collect();
        let high = build_high(model, &meshes, b.cage, &low)?;
        if cache.is_some() || patch_store.is_some() {
            let key = projection::high(&meshes, high.cage);
            for s in sources.iter().filter(|s| s.bake == Some(highs.len())) {
                shapes.insert(s.mesh, projection::low(&key, &model.meshes[s.mesh].data));
            }
        }
        cards.push(card::Card::candidate(meshes, high.tris.len()));
        highs.push(high);
    }
    let soft: HashMap<usize, Vec<DVec3>> = sources.iter().filter(|s| s.bake.is_some()).map(|s| (s.mesh, smooth_normals(&model.meshes[s.mesh].data))).collect();

    let edges: HashMap<usize, Vec<[DVec3; 2]>> = sources.iter().filter(|s| s.bake.is_some()).map(|s| (s.mesh, hard_edges(&model.meshes[s.mesh].data))).collect();

    // Use the same clipped scale for placement, actual occupied area
    // and density warnings. The requested scale can exceed either edge.
    let scale = |s: &Source, item: usize, c: &Chart| {
        [0, 1].map(|axis| {
            let span = (px[item][axis] - 1) as f64;
            (density * s.want).min(span / c.size[axis].max(1e-9))
        })
    };
    // Keep the chart in pixel space until writing the final UV. Adding and
    // subtracting the sheet origin loses low bits on fractional corners.
    let corner = |s: &Source, item: usize, c: &Chart, p: [f64; 2], mirror: bool| -> DVec2 {
        let [fx, fy] = scale(s, item, c);
        let bh = px[item][1];
        let u = if mirror { c.size[0] - p[0] } else { p[0] };
        let q = DVec2::new(u * fx + 0.5, p[1] * fy + 0.5);
        if spots[item].turned { DVec2::new(bh as f64 - q.y, q.x) } else { q }
    };

    // new meshes: one vertex for each (old vertex, uv)
    let mut chart_items: HashMap<(usize, usize), (usize, bool)> = HashMap::new();
    for (n, i) in items.iter().enumerate() {
        chart_items.insert((i.source, i.chart), (n, false));
    }
    for i in &shared {
        let (k, mirror) = i.same.unwrap_or_default();
        chart_items.insert((i.source, i.chart), (k, mirror));
    }
    let (mut seam, mut stretch, mut worst, mut total_area) = (0.0, 0.0, 0.0f64, 0.0);
    let mut new_meshes = Vec::new();
    let mut turned: Vec<Vec<Vec<[[f32; 4]; 3]>>> = Vec::new();
    for (si, s) in sources.iter().enumerate() {
        let d = &model.meshes[s.mesh].data;
        let q = quality(&d.positions, &d.indices, &s.charts);
        let a: f64 = s.charts.iter().map(|c| c.size[0] * c.size[1]).sum::<f64>();
        seam += q.seam_m;
        stretch += q.stretch_mean * a;
        total_area += a;
        worst = worst.max(q.stretch_p99);
        let mut per_sheet: BTreeMap<u32, (MeshData, HashMap<(u32, u32, u32), u32>)> = BTreeMap::new();
        for (ci, c) in s.charts.iter().enumerate() {
            let (n, mirror) = chart_items[&(si, ci)];
            let (out, ids) = per_sheet.entry(spots[n].sheet).or_default();
            for (t, uv) in s.corners[ci].iter().zip(&c.uv) {
                let tri = [0, 1, 2].map(|k| {
                    let origin = DVec2::new(spots[n].x as f64, spots[n].y as f64);
                    let at = (corner(s, n, c, uv[k], mirror) + origin) / size as f64;
                    let at = [at.x as f32, at.y as f32];
                    let old = t[k] as usize;
                    *ids.entry((t[k], at[0].to_bits(), at[1].to_bits())).or_insert_with(|| {
                        out.positions.push(d.positions[old]);
                        let nr = normal_at(d, old, DVec3::Y);
                        out.normals.push([nr.x as f32, nr.y as f32, nr.z as f32]);
                        out.uvs.push(at);
                        if !d.colors.is_empty() {
                            out.colors.push(d.colors[old]);
                        }
                        if !d.uvs1.is_empty() {
                            out.uvs1.push(d.uvs1[old]);
                        }
                        if !d.joints.is_empty() {
                            out.joints.push(d.joints[old]);
                            out.weights.push(d.weights[old]);
                        }
                        out.positions.len() as u32 - 1
                    })
                });
                out.indices.push(tri);
            }
        }
        for (data, _) in per_sheet.values_mut() {
            data.closed = false;
            data.tangents = tangents(data);
        }
        // the tangents each corner ended up with, for painting
        let mut at: BTreeMap<u32, usize> = BTreeMap::new();
        turned.push(
            s.charts
                .iter()
                .enumerate()
                .map(|(ci, c)| {
                    let sheet = spots[chart_items[&(si, ci)].0].sheet;
                    let data = &per_sheet[&sheet].0;
                    let next = at.entry(sheet).or_default();
                    (0..c.tris.len())
                        .map(|_| {
                            *next += 1;
                            data.indices[*next - 1].map(|v| data.tangents[v as usize])
                        })
                        .collect()
                })
                .collect(),
        );
        for (sheet, (data, _)) in per_sheet {
            new_meshes.push((si, sheet, data));
        }
    }

    lap("new meshes");
    let painted = patch_store.as_deref().map(|pages| patches::Painted::new(
        pages, model, &sources, &highs, &shapes, &images, &repeat, density, o.pad,
    ));
    let gutter_lo = (o.pad / 2) as usize;
    let gutter_hi = (o.pad - o.pad / 2) as usize;
    let patches: Vec<(usize, Patch)> = (0..items.len())
        .into_par_iter()
        .map(|n| {
            let item = items[n];
            let s = &sources[item.source];
            let c = &s.charts[item.chart];
            let d = &model.meshes[s.mesh].data;
            let old = source_frame(d, &s.old);
            let [mut w, mut h] = px[n].map(|x| x as usize);
            if spots[n].turned {
                (w, h) = (h, w);
            }
            let (x0, y0) = (spots[n].x as usize - gutter_lo, spots[n].y as usize - gutter_lo);
            let (w, h) = (
                (w + gutter_lo + gutter_hi).min((size as usize).saturating_sub(x0)),
                (h + gutter_lo + gutter_hi).min((size as usize).saturating_sub(y0)),
            );
            let local = |t: &[[f64; 2]; 3]| t.map(|p| corner(s, n, c, p, false) + DVec2::splat(gutter_lo as f64));
            let record = painted.as_ref().and_then(|memo| {
                let key = memo.chart(item.source, w, h, &s.corners[item.chart],
                    c.uv.iter().map(local), &turned[item.source][item.chart])?;
                Some((memo, key))
            });
            if let Some((memo, key)) = record {
                if let Some(patch) = memo.read(&key, x0, y0, w, h) {
                    return (spots[n].sheet as usize, patch);
                }
            }
            // the nearest triangle for every pixel that touches the chart: 0 inside, else distance
            let mut own: Vec<(f64, usize, [f64; 3])> = vec![(f64::INFINITY, 0, [0.0; 3]); w * h];
            let mut chart = cache.and_then(|_| shapes.get(&s.mesh))
                .map(|key| projection::chart(key, size, w, h, &s.corners[item.chart]));
            for (ti, q) in c.uv.iter().map(local).enumerate() {
                if let Some(key) = &mut chart {
                    // Hash the actual projected coordinates, including all
                    // rounding from rotation, density and local padding.
                    for v in q { key.add(v.x.to_le_bytes()); key.add(v.y.to_le_bytes()); }
                }
                let det = (q[1] - q[0]).perp_dot(q[2] - q[0]);
                if !det.is_finite() || det.abs() < 1e-12 {
                    continue;
                }
                let lo = (q[0].min(q[1]).min(q[2]) - 1.0).max(DVec2::ZERO);
                let hi = q[0].max(q[1]).max(q[2]) + 1.0;
                for y in lo.y as usize..(hi.y.ceil() as usize).min(h) {
                    for x in lo.x as usize..(hi.x.ceil() as usize).min(w) {
                        let p = DVec2::new(x as f64 + 0.5, y as f64 + 0.5);
                        let b1 = (p - q[0]).perp_dot(q[2] - q[0]) / det;
                        let b2 = (q[1] - q[0]).perp_dot(p - q[0]) / det;
                        let mut b = [1.0 - b1 - b2, b1, b2];
                        let mut dist = 0.0;
                        if b.iter().any(|&x| x < -1e-9) {
                            let near = [0, 1, 2]
                                .map(|k| {
                                    let (a, e) = (q[k], q[(k + 1) % 3] - q[k]);
                                    a + e * ((p - a).dot(e) / e.length_squared().max(1e-12)).clamp(0.0, 1.0)
                                })
                                .into_iter()
                                .min_by(|a, b| a.distance_squared(p).total_cmp(&b.distance_squared(p)))
                                .unwrap_or(p);
                            dist = near.distance(p);
                            if dist > 1.0 {
                                continue;
                            }
                            b = b.map(|x| x.max(0.0));
                            let sum = b[0] + b[1] + b[2];
                            b = b.map(|x| x / sum);
                        }
                        if dist < own[y * w + x].0 {
                            own[y * w + x] = (dist, ti, b);
                        }
                    }
                }
            }
            let tex = s.look.as_ref().and_then(|m| m.texture_id.as_ref()).and_then(|id| decoded.get(id).map(|d| (d, repeat[id])));
            let mut patch = Patch { x0, y0, color: vec![[0; 3]; w * h], normal: vec![[0; 3]; w * h], orm: vec![[0; 3]; w * h], used: vec![false; w * h], w };
            let color = |i: usize, &(dist, ti, b): &(f64, usize, [f64; 3]), page: &mut Page<'_>, batch: Option<(&mut card::Batch, usize)>| {
                if !dist.is_finite() {
                    return None;
                }
                let vi = s.corners[item.chart][ti].map(|x| x as usize);
                let tri_p = vi.map(|k| d3(d.positions[k]));
                let face_n = (tri_p[1] - tri_p[0]).cross(tri_p[2] - tri_p[0]).try_normalize().unwrap_or(DVec3::Y);
                let mix3 = |f: &dyn Fn(usize) -> DVec3| f(vi[0]) * b[0] + f(vi[1]) * b[1] + f(vi[2]) * b[2];
                let p = mix3(&|k| d3(d.positions[k]));
                let nr = mix3(&|k| normal_at(d, k, face_n)).normalize_or(face_n);
                let texel = if let Some(bake) = s.bake {
                    let smooth = || {
                        let average = mix3(&|k| soft[&s.mesh][k]).normalize_or(nr);
                        aim(p, nr, average, &edges[&s.mesh], highs[bake].cage)
                    };
                    let turn = (i.wrapping_mul(2654435761) % 6283) as f64 / 1000.0;
                    highs[bake].at(p, smooth, &decoded, turn, page, batch)
                } else if let Some((maps, rep)) = tex {
                    let uv0 = uv_at(d, vi[0]);
                    let uv1 = uv_at(d, vi[1]);
                    let uv2 = uv_at(d, vi[2]);
                    let uv = uv0 * b[0] + uv1 * b[1] + uv2 * b[2];
                    let t = mix3(&|k| DVec3::new(old[k][0] as f64, old[k][1] as f64, old[k][2] as f64));
                    // source pixels under one atlas pixel
                    let spread = 1.0 / (density * s.want * rep).max(1e-6);
                    // The inverse of the source density can round slightly
                    // above one. Avoid a second blur at native resolution.
                    let steps = (spread * maps.albedo.size as f64 - 1e-9).ceil().clamp(1.0, 4.0) as u32;
                    on_look(maps, s.look.as_ref(), sample(maps, uv, nr, t, old[vi[0]][3] as f64, DVec2::splat(spread), steps))
                } else {
                    flat(s.look.as_ref(), nr)
                };
                // into the finished mesh's own tangent frame
                let n3 = texel.normal;
                let tg = &turned[item.source][item.chart][ti];
                let t = DVec3::from_array([0, 1, 2].map(|k| (tg[0][k] * b[0] as f32 + tg[1][k] * b[1] as f32 + tg[2][k] * b[2] as f32) as f64));
                let t = (t - nr * nr.dot(t)).normalize_or(nr.any_orthonormal_vector());
                let bi = nr.cross(t) * tg[0][3] as f64;
                let normal = byte(DVec3::new(n3.dot(t), n3.dot(bi), n3.dot(nr)).normalize_or(DVec3::Z) * 0.5 + 0.5);
                Some([byte(texel.color), normal, byte(texel.orm)])
            };
            let gpu = s.bake.and_then(|i| cards[i].as_ref().map(|card| (card, &highs[i])));
            let grain = if chart.is_some() { (own.len() / 64).clamp(512, 8192) } else if gpu.is_some() { 8192 } else { 512 };
            let mut texels = vec![None; own.len()];
            texels.par_chunks_mut(grain).zip(own.par_chunks(grain)).enumerate().for_each(|(block, (out, samples))| {
                let first = block * grain;
                let mut page = match (cache, chart.as_ref(), s.bake) {
                    (Some(store), Some(key), Some(bake)) => {
                        let count = samples.iter().filter(|s| s.0.is_finite()).count();
                        Page::open(store, key, first, count, highs[bake].tris.len(), &counts)
                    }
                    _ => Page::Off,
                };
                let mut batch = card::Batch::default();
                let defer = gpu.is_some() && !matches!(page, Page::Read(_));
                for (offset, (dst, sample)) in out.iter_mut().zip(samples).enumerate() {
                    *dst = color(first + offset, sample, &mut page, defer.then_some((&mut batch, offset)));
                }
                if let Some((card, high)) = gpu {
                    batch.finish(card, high, out, &mut page);
                }
                page.finish();
            });
            drop(own);
            for (i, texel) in texels.into_iter().enumerate() {
                if let Some([color, normal, orm]) = texel {
                    (patch.color[i], patch.normal[i], patch.orm[i], patch.used[i]) = (color, normal, orm, true);
                }
            }
            // spread the edge pixels into the padding
            let dilate_steps = if w * h <= 144 { 12 } else { gutter_lo.max(gutter_hi) + 1 };
            for _ in 0..dilate_steps {
                let before = patch.used.clone();
                for y in 0..h {
                    for x in 0..w {
                        let i = y * w + x;
                        if before[i] {
                            continue;
                        }
                        let near = [(x > 0).then(|| i - 1), (x + 1 < w).then_some(i + 1), (y > 0).then(|| i - w), (y + 1 < h).then_some(i + w)];
                        if let Some(&j) = near.iter().flatten().find(|&&j| before[j]) {
                            patch.color[i] = patch.color[j];
                            patch.normal[i] = patch.normal[j];
                            patch.orm[i] = patch.orm[j];
                            patch.used[i] = true;
                        }
                    }
                }
            }
            if let Some((memo, key)) = record { memo.write(key, &patch); }
            (spots[n].sheet as usize, patch)
        })
        .collect();

    for card in cards.iter().flatten() { card.report(); }
    drop(cards);
    lap("painted");
    let sz = size as usize;
    let cells = sz * sz;
    let mut pages = vec![(vec![128u8; cells * 3], [128u8, 128, 255].repeat(cells), [255u8, 180, 0].repeat(cells)); sheets];
    let mut page_used = vec![vec![false; cells]; sheets];
    for (sheet, p) in &patches {
        let (x0, y0) = (p.x0, p.y0);
        for (i, _) in p.used.iter().enumerate().filter(|u| *u.1) {
            let (x, y) = (x0 + i % p.w, y0 + i / p.w);
            if x < sz && y < sz {
                let cell = y * sz + x;
                debug_assert!(!page_used[*sheet][cell], "atlas patches overlap at {x},{y}");
                let k = cell * 3;
                pages[*sheet].0[k..k + 3].copy_from_slice(&p.color[i]);
                pages[*sheet].1[k..k + 3].copy_from_slice(&p.normal[i]);
                pages[*sheet].2[k..k + 3].copy_from_slice(&p.orm[i]);
                page_used[*sheet][cell] = true;
            }
        }
    }
    if o.pad > 0 && gutter_lo == 0 {
        for (sheet, used) in page_used.iter_mut().enumerate() {
            let before = used.clone();
            let page = &mut pages[sheet];
            for y in 0..sz {
                for x in 0..sz {
                    let i = y * sz + x;
                    if before[i] {
                        continue;
                    }
                    let near = [
                        (x > 0).then(|| i - 1),
                        (x + 1 < sz).then_some(i + 1),
                        (y > 0).then(|| i - sz),
                        (y + 1 < sz).then_some(i + sz),
                    ];
                    if let Some(&j) = near.iter().flatten().find(|&&j| before[j]) {
                        let (ki, kj) = (i * 3, j * 3);
                        page.0.copy_within(kj..kj + 3, ki);
                        page.1.copy_within(kj..kj + 3, ki);
                        page.2.copy_within(kj..kj + 3, ki);
                        used[i] = true;
                    }
                }
            }
        }
    }

    // materials: one per sheet and surface kind
    let reserved: std::collections::HashSet<_> = model.materials.iter().map(|(_, m)| m.id.as_str())
        .filter(|id| id.starts_with("atlas")).collect();
    let texture_ids: Vec<_> = (0..sheets)
        .map(|k| free_id(format!("atlas{k}"), |id| model.textures.contains_key(id)))
        .collect();
    let mut made: BTreeMap<String, MaterialDef> = BTreeMap::new();
    let mut coats = Vec::new();
    let mut surfaces = HashMap::new();
    let mut first_of: HashMap<usize, usize> = HashMap::new();
    let mut extra: Vec<(usize, Mesh)> = Vec::new();
    let mut next_handle = model.meshes.iter().map(|m| m.handle.0).max().unwrap_or(0) + 1;
    let default_look = MaterialDef::default();
    for (si, sheet, data) in new_meshes {
        let i = sources[si].mesh;
        let look = sources[si].look.as_ref().unwrap_or(&default_look);
        let mut id = format!("atlas{sheet}");
        if let Some(c) = &look.clearcoat {
            // two lacquers of different depth or gloss stay two materials
            let n = coats.iter().position(|k| k == c).unwrap_or_else(|| {
                coats.push(*c);
                coats.len() - 1
            });
            id += "_lacquer";
            if n > 0 {
                id += &(n + 1).to_string();
            }
        }
        if look.double_sided {
            id += "_2side";
        }
        // A bake_from target can glow or blend even though ordinary charts
        // cannot. These properties belong to the low mesh, not the RGB maps.
        let opaque = matches!(look.alpha_mode, AlphaMode::Opaque);
        let alpha = if opaque { 1.0 } else { look.base_color[3] };
        if !opaque || look.emissive != [0.0; 3] {
            // First occurrence fixes the slot name. Equal zeros share a key.
            let bits = |v: f32| if v == 0.0 { 0 } else { v.to_bits() };
            let mode = match look.alpha_mode {
                AlphaMode::Opaque => (0, 0),
                AlphaMode::Blend => (1, 0),
                AlphaMode::Mask { cutoff } => (2, bits(cutoff)),
            };
            let factors = (mode, bits(alpha), look.emissive.map(bits));
            let next = surfaces.len() + 1;
            let slot = surfaces.entry(factors).or_insert(next);
            id += &format!("_surface{slot}");
        }
        let id = made.entry(id).or_insert_with_key(|key| MaterialDef {
            id: free_id(key.clone(), |id| reserved.contains(id)),
            base_color: [1.0, 1.0, 1.0, alpha],
            metallic: 1.0,
            roughness: 1.0,
            emissive: look.emissive,
            alpha_mode: look.alpha_mode,
            clearcoat: look.clearcoat,
            double_sided: look.double_sided,
            texture_id: Some(texture_ids[sheet as usize].clone()),
            imported: None,
        }).id.clone();
        if first_of.contains_key(&i) {
            let mut m = model.meshes[i].clone();
            m.id = format!("{}_s{sheet}", model.meshes[i].id);
            m.handle.0 = next_handle;
            next_handle += 1;
            m.material = Some(id);
            m.data = data;
            extra.push((i, m));
        } else {
            first_of.insert(i, 0);
            model.meshes[i].material = Some(id);
            model.meshes[i].data = data;
        }
    }
    let mut next_node = model.nodes.iter().map(|n| n.handle.0).max().unwrap_or(0) + 1;
    for (i, m) in extra {
        let from = model.meshes[i].id.clone();
        let added: Vec<_> = model
            .nodes
            .iter()
            .filter(|n| n.mesh_id.as_ref() == Some(&from))
            .map(|n| {
                let mut n = n.clone();
                n.id = format!("{}_{}", n.id, m.id);
                n.handle.0 = next_node;
                next_node += 1;
                n.mesh_id = Some(m.id.clone());
                n
            })
            .collect();
        model.nodes.extend(added);
        model.meshes.push(m);
    }
    let mut next_mat = model.materials.iter().map(|m| m.0 .0).max().unwrap_or(0) + 1;
    for (_, m) in made {
        model.materials.push((MatId(next_mat), m));
        next_mat += 1;
    }
    for (k, (a, n, orm)) in pages.into_iter().enumerate() {
        let png = |d: &[u8]| reze_tex::png_enc::encode_rgb8_png(size, d).map_err(|e| format!("atlas: {e}"));
        let ((a, n), orm) = rayon::join(|| rayon::join(|| png(&a), || png(&n)), || png(&orm));
        let stats = TextureStats { roughness_mean: 0.0, roughness_std: 0.0, metallic_mid_share: 0.0, metal_linear_luminance: 0.0, ao_mean: 1.0, ao_std: 0.0, normal_b_mean: 1.0 };
        model.textures.insert(
            texture_ids[k].clone(),
            GeneratedTextureMaps { size, albedo_png: a?, normal_png: n?, orm_png: orm?, content_hash: texture_ids[k].clone(), stats },
        );
    }
    lap("encoded");
    let filled: f64 = items
        .iter().enumerate()
        .map(|(n, i)| {
            let s = &sources[i.source];
            let c = &s.charts[i.chart];
            let [fx, fy] = scale(s, n, c);
            c.uv.iter()
                .map(|t| (DVec2::from(t[1]) - DVec2::from(t[0])).perp_dot(DVec2::from(t[2]) - DVec2::from(t[0])).abs() * 0.5)
                .sum::<f64>()
                * fx * fy
        })
        .sum();
    let charts: usize = sources.iter().map(|s| s.charts.len()).sum();
    let r = |x: f64| (x * 1000.0).round() / 1000.0;
    let mut report = json!({
        "sheets": sheets, "sheet_size": size, "px_per_m": density.round(), "charts": charts,
        "shared_charts": shared.len(), "tiling_looks_kept": kept.len(),
        "fill_percent": (filled / (cells * sheets.max(1)) as f64 * 1000.0).round() / 10.0,
        "stretch_mean": r(stretch / f64::max(total_area, 1e-12)), "stretch_p99_worst_mesh": r(worst),
        "seam_m": seam.round(), "scans_tiling": scans_tiling,
    });
    if let Some(memo) = painted {
        let eligible = memo.counts.eligible.into_inner();
        report["painted_patches"] = json!({"eligible":eligible, "reused":memo.counts.reused.into_inner()});
    }
    let eligible = counts.eligible.into_inner();
    if eligible > 0 {
        report["projection_texels"] = json!({"eligible":eligible, "reused":counts.reused.into_inner()});
    }
    // how much of a scan's own detail survived: painted ones, and ones baked from
    let mut kept_share = if painted_scans { density / o.density } else { 1.0 };
    for m in high_meshes.values() {
        let Some(look) = model.material(m.material.as_deref()).filter(|l| plan.scans.contains(&l.id)) else { continue };
        let Some(size) = look.texture_id.as_ref().and_then(|id| decoded.get(id)).map(|d| d.albedo.size) else { continue };
        let (mut solid, mut flat) = (0.0, 0.0);
        for t in &m.data.indices {
            if t.iter().any(|&i| i as usize >= m.data.positions.len()) {
                continue;
            }
            let [a, b, c] = t.map(|i| d3(m.data.positions[i as usize]));
            let [p, q, r] = t.map(|i| uv_at(&m.data, i as usize));
            solid += (b - a).cross(c - a).length();
            flat += (q - p).perp_dot(r - p).abs();
        }
        if solid > 0.0 && flat > 0.0 {
            kept_share = kept_share.min(density * (solid / flat).sqrt() / size as f64);
        }
    }
    if kept_share < 0.999 {
        report["resampled"] = json!(format!("atlas: scans painted at {}% of their own texel density; a larger atlas density or size keeps more", (kept_share * 100.0).round()));
    }
    // The requested density can be lower than that of a finished look
    // even when every chart fits. Count axes clipped to the sheet edge too.
    let mut paint_share = 1.0_f64;
    for (n, item) in items.iter().enumerate() {
        let s = &sources[item.source];
        if s.scan || s.bake.is_some() { continue; }
        let Some(id) = s.look.as_ref().and_then(|m| m.texture_id.as_ref()) else { continue };
        let Some(maps) = decoded.get(id) else { continue };
        let native = maps.albedo.size as f64 / repeat[id].max(1e-6);
        let [fx, fy] = scale(s, n, &s.charts[item.chart]);
        paint_share = paint_share.min(fx.min(fy) / native);
    }
    if paint_share < 0.999 {
        let percent = (paint_share * 100.0).floor();
        report["paint_density_percent"] = json!(percent as u32);
        report["resampled_paint"] = json!(format!(
            "atlas: some paint is at {percent}% of its source texel density. Increase the atlas density or size to keep fine detail"
        ));
    }
    let sets = sheets + kept.len();
    if sets > o.count as usize {
        report["over_count"] = json!(format!("atlas: {sets} texture sets, over the asked {}: scans keep their own texel density", o.count));
    }
    Ok(report)
}


