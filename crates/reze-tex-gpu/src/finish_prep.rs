//! Compiles `TextureRecipe::Finish` (including all 9 layer kinds, stamps, scans, water shores,
//! and all 16 `Mask` variants + `Coat` sub-looks) and legacy `MeshBakeOptions` into flat GPU
//! storage arrays.

use crate::bvh_uv::{build_flat_bvh, v_add, v_cross, v_dot, v_norm, v_scale, v_sub, FlatBvh, GpuBvhNode, GpuBvhTri};
use crate::tile_codec::TileAtlas;
use bytemuck::{Pod, Zeroable};
use rayon::prelude::*;
use reze_tex::mat::{self, Ctx};
use reze_tex::noise::splitmix64;
use reze_tex::picture::Picture;
use reze_tex::recipes::{try_generate_raw_maps, RawMaps};
use reze_types::finish::{Layer, Mark};
use reze_types::mask::{Coat, Mask, Path, Target, Tris};
use reze_types::{DecalSpec, MeshData, RezeError, RezeResult, TextureRecipe};
use std::collections::{BTreeMap, HashMap};

type V = [f32; 3];

const FAR: f32 = 1e9;
const WATERS: [&str; 3] = ["lake", "river", "puddle"];
const SHORE_GRID: usize = 384;

// Mask RPN VM opcodes
pub const OP_ALL: u32 = 0;
pub const OP_RAMP: u32 = 1;
pub const OP_FACING: u32 = 2;
pub const OP_IN_BOX: u32 = 3;
pub const OP_IN_BALL: u32 = 4;
pub const OP_POINT: u32 = 5;
pub const OP_PART: u32 = 6;
pub const OP_LINES: u32 = 7;
pub const OP_CURVED: u32 = 8;
pub const OP_NOISE: u32 = 9;
pub const OP_STRIPE: u32 = 10;
pub const OP_STREAKS: u32 = 11;
pub const OP_SPOTS: u32 = 12;
pub const OP_LETTERS: u32 = 13;
pub const OP_NOT: u32 = 14;
pub const OP_TIMES: u32 = 15;
pub const OP_ANY2: u32 = 16;
pub const OP_BOTH2: u32 = 17;
pub const OP_ZERO: u32 = 18;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct ShadeUniforms {
    pub tile_rect: [u32; 4],
    pub mode_cfg: [u32; 4],
    pub lo_diag: [f32; 4],
    pub hi_ao: [f32; 4],
    pub rust_a: [f32; 4],
    pub rust_b: [f32; 4],
    pub legacy_a: [f32; 4],
    pub legacy_b: [f32; 4],
    pub seed_bvh: [u32; 4],
    pub pack_a: [u32; 4],
    pub pack_b: [u32; 4],
    pub pack_c: [u32; 4],
}

pub struct PreparedBakeJob {
    pub uniforms: ShadeUniforms,
    pub tile_atlas: TileAtlas,
    pub extra_bvh_nodes: Vec<GpuBvhNode>,
    pub extra_bvh_tris: Vec<GpuBvhTri>,
    pub scene_pack: Vec<u32>,
    pub pictures: Vec<u32>,
    pub is_finish: bool,
}

impl PreparedBakeJob {
    pub fn static_gpu_bytes(&self) -> usize {
        self.tile_atlas.byte_len()
            + self.extra_bvh_nodes.len() * std::mem::size_of::<GpuBvhNode>()
            + self.extra_bvh_tris.len() * std::mem::size_of::<GpuBvhTri>()
            + (self.scene_pack.len() + self.pictures.len()) * 4
    }
}

#[inline]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn along(a: V, b: V) -> f32 {
    let d = v_sub(b, a);
    v_dot(d, d).sqrt()
}

fn noise3(p: V, seed: u64) -> f32 {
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

fn fbm3(p: V, m: f32, oct: u32, seed: u64) -> f32 {
    let (mut sum, mut all, mut amp, mut freq) = (0.0, 0.0, 1.0, 1.0 / m);
    for o in 0..oct {
        sum += noise3(v_scale(p, freq), seed.wrapping_add(o as u64 * 101)) * amp;
        all += amp;
        amp *= 0.55;
        freq *= 2.03;
    }
    sum / all
}

fn painted_metal(base: &TextureRecipe) -> bool {
    reze_tex::painted_metal(base)
}

#[test]
fn wear_sets_the_metal_substrate_flag_only_for_painted_metal() {
    let painted = |name: &str| {
        let base = serde_json::json!({"kind":"mat", "name":name, "repeat":0.4});
        painted_metal(&serde_json::from_value(base).unwrap())
    };
    for name in ["paint", "lacquer", "enamel_paint", "powder_coat", "dyed_enamel_paint", "dyed_powder_coat"] {
        assert!(painted(name), "{name}");
    }
    for name in ["dyed_cloth", "dyed_tire_rubber", "glazed_tile"] {
        assert!(!painted(name), "{name}");
    }
}

fn texel_m_of_mesh(mesh: &MeshData, size: u32) -> f32 {
    let (mut real, mut flat) = (0.0f64, 0.0f64);
    for t in &mesh.indices {
        let [a, b, c] = t.map(|i| mesh.positions[i as usize]);
        let x = v_cross(v_sub(b, a), v_sub(c, a));
        real += v_dot(x, x).sqrt() as f64;
        if mesh.uvs.len() == mesh.positions.len() {
            let [ua, ub, uc] = t.map(|i| mesh.uvs[i as usize]);
            flat += ((ub[0] - ua[0]) * (uc[1] - ua[1]) - (uc[0] - ua[0]) * (ub[1] - ua[1])).abs()
                as f64;
        }
    }
    let all = (real / if flat > 0.0 { flat } else { 1.0 }).sqrt() / size.max(1) as f64;
    if all.is_finite() && all > 0.0 {
        all as f32
    } else {
        1e-3
    }
}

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
        v_norm(v_cross(v_sub(b, a), v_sub(c, a)))
    };
    let (mut out, mut inner) = (Vec::new(), Vec::new());
    for w in edges.chunk_by(|a, b| a.0 == b.0) {
        if w.len() != 2 {
            continue;
        }
        let (t0, k0) = (w[0].1, w[0].2 as usize);
        let t1 = w[1].1;
        let (n0, n1) = (normal(t0), normal(t1));
        if v_dot(n0, n1) > 0.966 {
            continue;
        }
        let tri = mesh.indices[t0 as usize];
        let (a, b) = (pos(tri[k0]), pos(tri[(k0 + 1) % 3]));
        let other = mesh.indices[t1 as usize].map(pos);
        let far = other
            .iter()
            .map(|&p| v_dot(n0, v_sub(p, a)))
            .fold(0.0f32, |m, d| if d.abs() > m.abs() { d } else { m });
        if far < 0.0 {
            out.push((a, b));
        } else {
            inner.push((a, b));
        }
    }
    (out, inner)
}

fn lettering(text: &str, height: f32) -> RezeResult<(Picture, f32, f32)> {
    let line = reze_text::line(text, height, 8).map_err(RezeError::texture)?;
    let (w_m, h_m) = (line.width + height * 0.3, height * 1.8);
    let ppm = (512.0 / height).min(4096.0 / w_m);
    let (w, h) = (
        (w_m * ppm).ceil().max(1.0) as usize,
        (h_m * ppm).ceil().max(1.0) as usize,
    );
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

struct StampData {
    n: V,
    right: V,
    up: V,
    mid: [f32; 2],
    w: f32,
    h: f32,
    pic_off: u32,
    pic_w: u32,
    pic_h: u32,
    color: Option<V>,
    alpha_only: bool,
}

fn build_stamp(m: &Mark, pictures: &mut Vec<u32>) -> RezeResult<StampData> {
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
    let (picture, w, h, alpha_only) = match (&m.text, &m.image) {
        (Some(t), _) => {
            let (p, w, h) = lettering(t, m.size_m)?;
            (p, w, h, true)
        }
        (None, Some(path)) => {
            let p = Picture::load(path)?;
            let h = m.size_m * p.h as f32 / p.w as f32;
            (p, m.size_m, h, false)
        }
        _ => return Err(RezeError::invalid("a mark needs text or image")),
    };
    let pic_off = pictures.len() as u32;
    if alpha_only {
        // Pack 4 alpha-only texels per u32 (saves 4x VRAM on high-res text stamps).
        for chunk in picture.rgba.chunks(4) {
            let mut w32 = 0u32;
            for (i, px) in chunk.iter().enumerate() {
                w32 |= (px[3] as u32) << (i * 8);
            }
            pictures.push(w32);
        }
    } else {
        pictures.extend(picture.rgba.iter().map(|px| u32::from_le_bytes(*px)));
    }
    Ok(StampData {
        n,
        right,
        up,
        mid: [m.x_m, m.y_m],
        w,
        h,
        pic_off,
        pic_w: picture.w as u32,
        pic_h: picture.h as u32,
        color: m.color,
        alpha_only,
    })
}

struct ShoreData {
    lo: [f32; 2],
    step: [f32; 2],
    far: Vec<f32>,
    flow: u32,
}

fn build_shore(mesh: &MeshData) -> ShoreData {
    let (lo, hi) = mesh.bounds();
    let size = [(hi[0] - lo[0]).max(1e-3), (hi[2] - lo[2]).max(1e-3)];
    let weld = |p: V| [0, 1, 2].map(|k| (p[k] * 20_000.0).round() as i64);
    let mut edges: HashMap<_, (u32, [[f32; 2]; 2])> = HashMap::new();
    for tri in &mesh.indices {
        let [a, b, c] = tri.map(|v| mesh.positions[v as usize]);
        let (e, f) = (v_sub(b, a), v_sub(c, a));
        let n = v_cross(e, f);
        let len = v_dot(n, n).sqrt();
        if len <= 0.0 || n[1] / len < 0.7 {
            continue;
        }
        for (p, q) in [(a, b), (b, c), (c, a)] {
            let (i, j) = (weld(p), weld(q));
            let id = if i < j { (i, j) } else { (j, i) };
            edges
                .entry(id)
                .or_insert((0, [[p[0], p[2]], [q[0], q[2]]]))
                .0 += 1;
        }
    }
    let line: Vec<[[f32; 2]; 2]> = edges.into_values().filter(|e| e.0 == 1).map(|e| e.1).collect();
    let step = [
        size[0] / (SHORE_GRID - 1) as f32,
        size[1] / (SHORE_GRID - 1) as f32,
    ];
    let lo2 = [lo[0], lo[2]];
    let far = (0..SHORE_GRID * SHORE_GRID)
        .into_par_iter()
        .map(|i| {
            let p = [
                lo2[0] + (i % SHORE_GRID) as f32 * step[0],
                lo2[1] + (i / SHORE_GRID) as f32 * step[1],
            ];
            let mut best = f32::MAX;
            for [a, b] in &line {
                let d = [b[0] - a[0], b[1] - a[1]];
                let t = (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1])
                    / (d[0] * d[0] + d[1] * d[1]).max(1e-20))
                .clamp(0.0, 1.0);
                let off = [p[0] - a[0] - d[0] * t, p[1] - a[1] - d[1] * t];
                best = best.min(off[0] * off[0] + off[1] * off[1]);
            }
            if best == f32::MAX {
                size[0].min(size[1])
            } else {
                best.sqrt()
            }
        })
        .collect();
    ShoreData {
        lo: lo2,
        step,
        far,
        flow: u32::from(size[1] > size[0]),
    }
}

// ---- CPU Body helper for mask preprocessing (`stripe`, `streaks`, `spots`, `sharp`, `bend`) ----

struct CpuHit {
    at: V,
    n: V,
}

struct CpuBodyNode {
    lo: V,
    hi: V,
    from: u32,
    count: u32,
}

struct CpuBody {
    p: Vec<V>,
    n: Vec<V>,
    t: Vec<[u32; 3]>,
    nodes: Vec<CpuBodyNode>,
}

fn place(m: &[f32; 12], p: V) -> V {
    [0, 1, 2].map(|r| m[r * 4] * p[0] + m[r * 4 + 1] * p[1] + m[r * 4 + 2] * p[2] + m[r * 4 + 3])
}

fn turn(m: &[f32; 12], n: V) -> V {
    let row = |r: usize| [m[r * 4], m[r * 4 + 1], m[r * 4 + 2]];
    let (a, b, c) = (row(0), row(1), row(2));
    let co = [v_cross(b, c), v_cross(c, a), v_cross(a, b)];
    let flip = if v_dot(a, co[0]) < 0.0 { -1.0 } else { 1.0 };
    v_norm([
        v_dot(co[0], n) * flip,
        v_dot(co[1], n) * flip,
        v_dot(co[2], n) * flip,
    ])
}

fn closest_tri(p: V, [a, b, c]: [V; 3]) -> V {
    let (ab, ac, ap) = (v_sub(b, a), v_sub(c, a), v_sub(p, a));
    let (d1, d2) = (v_dot(ab, ap), v_dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = v_sub(p, b);
    let (d3, d4) = (v_dot(ab, bp), v_dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return v_add(a, v_scale(ab, d1 / (d1 - d3).max(1e-30)));
    }
    let cp = v_sub(p, c);
    let (d5, d6) = (v_dot(ab, cp), v_dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return v_add(a, v_scale(ac, d2 / (d2 - d6).max(1e-30)));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return v_add(
            b,
            v_scale(v_sub(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6)).max(1e-30)),
        );
    }
    let k = 1.0 / (va + vb + vc).max(1e-30);
    v_add(a, v_add(v_scale(ab, vb * k), v_scale(ac, vc * k)))
}

impl CpuBody {
    fn new(mesh: &MeshData, frame: Option<&[f32; 12]>) -> Self {
        let (p, n) = match frame {
            Some(m) => (
                mesh.positions.iter().map(|&q| place(m, q)).collect(),
                mesh.normals.iter().map(|&q| turn(m, q)).collect(),
            ),
            None => (mesh.positions.clone(), mesh.normals.clone()),
        };
        Self::build(p, n, mesh.indices.clone())
    }

    fn build(p: Vec<V>, n: Vec<V>, mut t: Vec<[u32; 3]>) -> Self {
        t.retain(|tri| {
            let [a, b, c] = tri.map(|i| p[i as usize]);
            let x = v_cross(v_sub(b, a), v_sub(c, a));
            v_dot(x, x) > 0.0
        });
        let mut nodes = Vec::new();
        if !t.is_empty() {
            nodes.push(CpuBodyNode {
                lo: [0.0; 3],
                hi: [0.0; 3],
                from: 0,
                count: 0,
            });
            Self::split(&mut nodes, 0, &mut t, 0, &p);
        }
        Self { p, n, t, nodes }
    }

    fn split(nodes: &mut Vec<CpuBodyNode>, at: usize, t: &mut [[u32; 3]], base: u32, p: &[V]) {
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        let (mut clo, mut chi) = ([f32::MAX; 3], [f32::MIN; 3]);
        let mid = |tri: &[u32; 3], k: usize| tri.iter().map(|&i| p[i as usize][k]).sum::<f32>();
        for v in t.iter() {
            for k in 0..3 {
                for &i in v {
                    lo[k] = lo[k].min(p[i as usize][k]);
                    hi[k] = hi[k].max(p[i as usize][k]);
                }
                clo[k] = clo[k].min(mid(v, k));
                chi[k] = chi[k].max(mid(v, k));
            }
        }
        nodes[at] = CpuBodyNode {
            lo,
            hi,
            from: base,
            count: t.len() as u32,
        };
        if t.len() <= 6 {
            return;
        }
        let k = (0..3)
            .max_by(|&a, &b| (chi[a] - clo[a]).total_cmp(&(chi[b] - clo[b])))
            .unwrap_or(0);
        let half = t.len() / 2;
        t.select_nth_unstable_by(half, |a, b| mid(a, k).total_cmp(&mid(b, k)));
        let kids = nodes.len();
        for _ in 0..2 {
            nodes.push(CpuBodyNode {
                lo,
                hi,
                from: 0,
                count: 0,
            });
        }
        nodes[at].from = kids as u32;
        nodes[at].count = 0;
        let (a, b) = t.split_at_mut(half);
        Self::split(nodes, kids, a, base, p);
        Self::split(nodes, kids + 1, b, base + half as u32, p);
    }

    fn corners(&self, ti: usize) -> [V; 3] {
        self.t[ti].map(|i| self.p[i as usize])
    }

    fn share(&self, ti: usize, at: V) -> (f32, f32) {
        let [a, b, c] = self.corners(ti);
        let x = v_cross(v_sub(b, a), v_sub(c, a));
        let k = 1.0 / v_dot(x, x).max(1e-30);
        (
            v_dot(v_cross(v_sub(at, a), v_sub(c, a)), x) * k,
            v_dot(v_cross(v_sub(b, a), v_sub(at, a)), x) * k,
        )
    }

    fn normal(&self, ti: usize, at: V) -> V {
        if self.n.is_empty() {
            let [a, b, c] = self.corners(ti);
            return v_norm(v_cross(v_sub(b, a), v_sub(c, a)));
        }
        let (wb, wc) = self.share(ti, at);
        let n = self.t[ti].map(|i| self.n[i as usize]);
        v_norm(v_add(
            v_scale(n[0], 1.0 - wb - wc),
            v_add(v_scale(n[1], wb), v_scale(n[2], wc)),
        ))
    }

    fn seek(&self, p: V, far: f32, like: Option<V>) -> Option<(V, usize, f32)> {
        let (mut best, mut hit) = (far * far, None);
        let mut stack = Vec::with_capacity(64);
        if !self.nodes.is_empty() {
            stack.push(0u32);
        }
        let gap = |n: &CpuBodyNode| {
            (0..3)
                .map(|k| (n.lo[k] - p[k]).max(p[k] - n.hi[k]).max(0.0).powi(2))
                .sum::<f32>()
        };
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i as usize];
            if gap(n) > best {
                continue;
            }
            if n.count == 0 {
                let (a, b) = (n.from, n.from + 1);
                let swap = gap(&self.nodes[a as usize]) < gap(&self.nodes[b as usize]);
                stack.extend(if swap { [b, a] } else { [a, b] });
                continue;
            }
            for ti in n.from as usize..(n.from + n.count) as usize {
                let v = self.corners(ti);
                if like.is_some_and(|l| {
                    v_dot(v_norm(v_cross(v_sub(v[1], v[0]), v_sub(v[2], v[0]))), l) < 0.0
                }) {
                    continue;
                }
                let q = closest_tri(p, v);
                let d = v_sub(p, q);
                let d2 = v_dot(d, d);
                if d2 <= best {
                    best = d2;
                    hit = Some((q, ti));
                }
            }
        }
        hit.map(|(at, ti)| (at, ti, best.sqrt()))
    }

    fn nearest(&self, p: V, far: f32, like: Option<V>) -> Option<CpuHit> {
        self.seek(p, far, like).map(|(at, ti, _)| CpuHit {
            at,
            n: self.normal(ti, at),
        })
    }

    fn holds(&self, p: V) -> bool {
        let d = v_norm([0.5773, 0.7071, 0.4082]);
        let mut hits = 0;
        let mut stack = Vec::with_capacity(64);
        if !self.nodes.is_empty() {
            stack.push(0u32);
        }
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i as usize];
            let (mut near, mut far) = (0.0f32, f32::MAX);
            for k in 0..3 {
                near = near.max((n.lo[k] - p[k]) / d[k]);
                far = far.min((n.hi[k] - p[k]) / d[k]);
            }
            if near > far + 1e-6 {
                continue;
            }
            if n.count == 0 {
                stack.extend([n.from, n.from + 1]);
                continue;
            }
            for ti in n.from as usize..(n.from + n.count) as usize {
                let [a, b, c] = self.corners(ti);
                let (e1, e2, s) = (v_sub(b, a), v_sub(c, a), v_sub(p, a));
                let h = v_cross(d, e2);
                let det = v_dot(e1, h);
                if det == 0.0 {
                    continue;
                }
                let (u, q) = (v_dot(s, h) / det, v_cross(s, e1));
                let v = v_dot(d, q) / det;
                if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && v_dot(e2, q) / det > 0.0 {
                    hits += 1;
                }
            }
        }
        hits % 2 == 1
    }

    fn areas(&self) -> Vec<f32> {
        (0..self.t.len())
            .map(|ti| {
                let [a, b, c] = self.corners(ti);
                let x = v_cross(v_sub(b, a), v_sub(c, a));
                v_dot(x, x).sqrt() / 2.0
            })
            .collect()
    }

    fn strew(&self, count: usize, seed: u64) -> Vec<(V, V)> {
        let mut sum = 0.0f64;
        let ends: Vec<f64> = self
            .areas()
            .iter()
            .map(|a| {
                sum += *a as f64;
                sum
            })
            .collect();
        if sum <= 0.0 {
            return Vec::new();
        }
        let rnd = |i: usize, k: u64| {
            (splitmix64(seed ^ (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (k << 56)) >> 11)
                as f64
                / (1u64 << 53) as f64
        };
        (0..count)
            .map(|i| {
                let x = (i as f64 + rnd(i, 1)) / count as f64 * sum;
                let ti = ends.partition_point(|e| *e < x).min(ends.len() - 1);
                let (r, s) = (rnd(i, 2).sqrt() as f32, rnd(i, 3) as f32);
                let [a, b, c] = self.corners(ti);
                let at = v_add(
                    v_scale(a, 1.0 - r),
                    v_add(v_scale(b, r * (1.0 - s)), v_scale(c, r * s)),
                );
                (at, self.normal(ti, at))
            })
            .collect()
    }

    fn sharp(&self) -> (Vec<[V; 3]>, Vec<[V; 3]>) {
        let size = self.nodes.first().map_or(1.0, |n| {
            let d = v_sub(n.hi, n.lo);
            v_dot(d, d).sqrt()
        });
        let key = |i: u32| {
            self.p[i as usize].map(|x| (x / (size * 1e-5).max(1e-7)).round() as i64)
        };
        let mut seen: BTreeMap<[[i64; 3]; 2], (usize, usize, u32)> = BTreeMap::new();
        for (ti, v) in self.t.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (key(v[k]), key(v[(k + 1) % 3]));
                if a != b {
                    let e = seen
                        .entry(if a < b { [a, b] } else { [b, a] })
                        .or_insert((ti, ti, 0));
                    e.1 = ti;
                    e.2 += 1;
                }
            }
        }
        let flat = |ti: usize| {
            let [a, b, c] = self.corners(ti);
            v_norm(v_cross(v_sub(b, a), v_sub(c, a)))
        };
        let (mut out, mut inner) = (Vec::new(), Vec::new());
        for (e, (s, t, cnt)) in seen {
            let (ns, nt) = (flat(s), flat(t));
            if cnt != 2 || s == t || v_dot(ns, nt) > 0.94 {
                continue;
            }
            let Some(k) = (0..3).find(|&k| {
                let (a, b) = (key(self.t[s][k]), key(self.t[s][(k + 1) % 3]));
                [a, b] == e || [b, a] == e
            }) else {
                continue;
            };
            let v = self.corners(s);
            let (a, b) = (v[k], v[(k + 1) % 3]);
            let far = self
                .corners(t)
                .iter()
                .map(|&p| v_dot(ns, v_sub(p, a)))
                .fold(0.0f32, |m, d| if d.abs() > m.abs() { d } else { m });
            if far < 0.0 { &mut out } else { &mut inner }.push([a, b, v_norm(v_add(ns, nt))]);
        }
        (out, inner)
    }

    fn bend(&self) -> Vec<f32> {
        let mut ids: HashMap<[i64; 3], usize> = HashMap::new();
        let weld: Vec<usize> = self
            .p
            .iter()
            .map(|p| {
                let next = ids.len();
                *ids.entry(p.map(|x| (x * 1e6).round() as i64)).or_insert(next)
            })
            .collect();
        let n = ids.len();
        let mut normal = vec![[0.0f32; 3]; n];
        for (ti, v) in self.t.iter().enumerate() {
            let [a, b, c] = self.corners(ti);
            let x = v_cross(v_sub(b, a), v_sub(c, a));
            for &i in v {
                normal[weld[i as usize]] = v_add(normal[weld[i as usize]], x);
            }
        }
        let normal: Vec<V> = normal.into_iter().map(v_norm).collect();
        let mut bend = vec![(0.0f32, 0.0f32); n];
        for v in &self.t {
            for k in 0..3 {
                let (i, j) = (v[k] as usize, v[(k + 1) % 3] as usize);
                let d = v_sub(self.p[j], self.p[i]);
                let l = v_dot(d, d);
                if l > 0.0 {
                    let c = v_dot(v_sub(normal[weld[j]], normal[weld[i]]), d) / l;
                    for w in [weld[i], weld[j]] {
                        bend[w].0 += c;
                        bend[w].1 += 1.0;
                    }
                }
            }
        }
        let mut b: Vec<f32> = bend.iter().map(|(s, c)| s / c.max(1.0)).collect();
        for _ in 0..2 {
            let mut near = vec![(0.0f32, 0.0f32); n];
            for v in &self.t {
                for k in 0..3 {
                    let (i, j) = (weld[v[k] as usize], weld[v[(k + 1) % 3] as usize]);
                    near[i].0 += b[j];
                    near[i].1 += 1.0;
                    near[j].0 += b[i];
                    near[j].1 += 1.0;
                }
            }
            b = b
                .iter()
                .zip(&near)
                .map(|(bv, (s, c))| if *c > 0.0 { 0.5 * bv + 0.5 * s / c } else { *bv })
                .collect();
        }
        weld.iter().map(|&w| b[w]).collect()
    }
}

#[derive(Clone)]
struct MaskSeg {
    a: V,
    b: V,
    n: V,
    s: [f32; 2],
    w: [f32; 2],
    end: [bool; 2],
}

#[derive(Clone)]
struct MaskSpot {
    at: V,
    n: V,
    r: f32,
}

enum RawGrid {
    SimpleEdge {
        cell: f32,
        cells: HashMap<[i32; 3], Vec<u32>>,
        edges: Vec<(V, V)>,
    },
    Segs {
        cell: f32,
        cells: HashMap<[i32; 3], Vec<u32>>,
        segs: Vec<MaskSeg>,
    },
    Spots {
        cell: f32,
        cells: HashMap<[i32; 3], Vec<u32>>,
        spots: Vec<MaskSpot>,
    },
}

fn build_edge_cells(edges: &[(V, V)], reach: f32) -> HashMap<[i32; 3], Vec<u32>> {
    let mut grid: HashMap<[i32; 3], Vec<u32>> = HashMap::new();
    let cell = reach.max(1e-6);
    for (i, &(a, b)) in edges.iter().enumerate() {
        let d = v_sub(b, a);
        let steps = (v_dot(d, d).sqrt() / (cell * 0.5)).ceil().clamp(1.0, 4000.0) as usize;
        for k in 0..=steps {
            let p = v_add(a, v_scale(d, k as f32 / steps as f32));
            let list = grid.entry(p.map(|x| (x / cell).floor() as i32)).or_default();
            if list.last() != Some(&(i as u32)) {
                list.push(i as u32);
            }
        }
    }
    grid
}

fn build_seg_cells(segs: &[MaskSeg], reach: f32) -> HashMap<[i32; 3], Vec<u32>> {
    let mut grid: HashMap<[i32; 3], Vec<u32>> = HashMap::new();
    let cell = reach.max(1e-6);
    for (i, s) in segs.iter().enumerate() {
        let steps = (along(s.a, s.b) / (cell * 0.5)).ceil().clamp(1.0, 4000.0) as usize;
        for k in 0..=steps {
            let p = v_add(s.a, v_scale(v_sub(s.b, s.a), k as f32 / steps as f32));
            let list = grid.entry(p.map(|x| (x / cell).floor() as i32)).or_default();
            if list.last() != Some(&(i as u32)) {
                list.push(i as u32);
            }
        }
    }
    grid
}

fn curve_points(p: &[V], step: f32) -> Vec<V> {
    let mut out = Vec::new();
    for i in 0..p.len() - 1 {
        let (a, b) = (p[i], p[i + 1]);
        let l = along(a, b);
        let slope = |q: V, m: V, r: V| {
            let (x, y) = (along(q, m).max(1e-9), along(m, r).max(1e-9));
            v_scale(
                v_add(v_scale(v_sub(m, q), y / x), v_scale(v_sub(r, m), x / y)),
                1.0 / (x + y),
            )
        };
        let da = if i > 0 {
            slope(p[i - 1], a, b)
        } else {
            v_scale(v_sub(b, a), 1.0 / l.max(1e-9))
        };
        let db = if i + 2 < p.len() {
            slope(a, b, p[i + 2])
        } else {
            v_scale(v_sub(b, a), 1.0 / l.max(1e-9))
        };
        let n = (l / step).ceil().clamp(1.0, 20_000.0) as usize;
        for k in 0..n {
            let t = k as f32 / n as f32;
            let (t2, t3) = (t * t, t * t * t);
            let h = [
                2.0 * t3 - 3.0 * t2 + 1.0,
                t3 - 2.0 * t2 + t,
                3.0 * t2 - 2.0 * t3,
                t3 - t2,
            ];
            out.push(v_add(
                v_add(v_scale(a, h[0]), v_scale(da, h[1] * l)),
                v_add(v_scale(b, h[2]), v_scale(db, h[3] * l)),
            ));
        }
    }
    out.push(p[p.len() - 1]);
    out
}

fn drape(
    body: &CpuBody,
    from: (V, V),
    to: (V, V),
    step: f32,
    deep: u32,
    out: &mut Vec<(V, V)>,
) {
    let l = along(from.0, to.0);
    if l > step && deep < 16 {
        let mid = v_scale(v_add(from.0, to.0), 0.5);
        let like = v_add(from.1, to.1);
        let like = (v_dot(like, like) > 0.05).then(|| v_norm(like));
        if let Some(h) = body
            .nearest(mid, FAR, like)
            .or_else(|| body.nearest(mid, FAR, None))
        {
            if along(h.at, from.0) < l * 0.98 && along(h.at, to.0) < l * 0.98 {
                drape(body, from, (h.at, h.n), step, deep + 1, out);
                drape(body, (h.at, h.n), to, step, deep + 1, out);
                return;
            }
        }
    }
    out.push(to);
}

fn build_stripe_segs(
    body: &CpuBody,
    width: f32,
    path: &Path,
    soft: f32,
    taper: f32,
) -> (Vec<MaskSeg>, f32) {
    let half = width / 2.0;
    let mut seg = Vec::new();
    match path {
        Path::Points(p) if p.len() <= 1 => {}
        Path::Points(p) => {
            let step = (width * 0.5).clamp(0.0005, 0.02);
            let drawn = if p.len() > 2 {
                curve_points(p, 0.02f32.max(width * 0.5))
            } else {
                p.clone()
            };
            let mut on: Vec<(V, V)> = Vec::new();
            for q in drawn {
                let Some(h) = body.nearest(q, FAR, None) else {
                    continue;
                };
                match on.last() {
                    None => on.push((h.at, h.n)),
                    Some(&last) if along(last.0, h.at) > 1e-6 => {
                        drape(body, last, (h.at, h.n), step, 0, &mut on)
                    }
                    _ => {}
                }
            }
            let mut s = vec![0.0f32];
            for w in on.windows(2) {
                s.push(s[s.len() - 1] + along(w[0].0, w[1].0));
            }
            let all = s[s.len() - 1].max(1e-9);
            let wide = |sv: f32| {
                if taper <= 0.0 {
                    half
                } else {
                    half * (sv.min(1.0 - sv) / (taper * 0.5)).clamp(0.0, 1.0).sqrt()
                }
            };
            let last = on.len().saturating_sub(2);
            for (i, w) in on.windows(2).enumerate() {
                let e = [s[i] / all, s[i + 1] / all];
                seg.push(MaskSeg {
                    a: w[0].0,
                    b: w[1].0,
                    n: v_norm(v_add(w[0].1, w[1].1)),
                    s: e,
                    w: e.map(wide),
                    end: [i == 0, i == last],
                });
            }
        }
        Path::Level { dir, at } => {
            for ti in 0..body.t.len() {
                let v = body.corners(ti);
                let d = v.map(|p| {
                    let d = v_dot(p, *dir) - at;
                    if d == 0.0 { 1e-7 } else { d }
                });
                let mut cut = Vec::with_capacity(2);
                for k in 0..3 {
                    let j = (k + 1) % 3;
                    if (d[k] > 0.0) != (d[j] > 0.0) {
                        cut.push(v_add(v[k], v_scale(v_sub(v[j], v[k]), d[k] / (d[k] - d[j]))));
                    }
                }
                if let [a, b] = cut[..] {
                    let n = v_norm(v_cross(v_sub(v[1], v[0]), v_sub(v[2], v[0])));
                    seg.push(MaskSeg {
                        a,
                        b,
                        n,
                        s: [0.5; 2],
                        w: [half; 2],
                        end: [false; 2],
                    });
                }
            }
        }
    }
    (seg, (half * 1.6 + soft).max(1e-6))
}

fn build_streak_segs(
    body: &CpuBody,
    from: &[V],
    length: f32,
    width: f32,
    seed: u64,
) -> (Vec<MaskSeg>, f32) {
    let runs: Vec<(usize, u32)> = (0..from.len())
        .flat_map(|i| (0..5).map(move |k| (i, k)))
        .collect();
    let seg: Vec<MaskSeg> = runs
        .into_par_iter()
        .flat_map_iter(|(i, k)| {
            let rnd = |j: u64| {
                let h = splitmix64(seed ^ (i as u64) << 20 ^ (k as u64) << 8 ^ j);
                (h >> 40) as f32 / 16_777_216.0
            };
            let mut out = Vec::new();
            let Some(start) = body.nearest(from[i], FAR, None) else {
                return out;
            };
            let film = k == 0;
            let side = v_norm(v_cross(start.n, [0.0, 1.0, 0.0]));
            let off = if film {
                0.0
            } else {
                (k as f32 - 2.5 + (rnd(1) - 0.5) * 0.9) * width * 0.24
            };
            let long = length
                * if film {
                    0.55 + 0.3 * rnd(2)
                } else {
                    0.3 + 0.7 * rnd(2).powf(0.7)
                };
            let half = width * if film { 0.42 } else { 0.05 + 0.10 * rnd(3) };
            let Some(mut at) = body.nearest(v_add(start.at, v_scale(side, off)), FAR, Some(start.n))
            else {
                return out;
            };
            let ds = (length / 60.0).clamp(0.001, 0.03);
            let mut gone = 0.0;
            while gone < long {
                let fall = v_add([0.0, -1.0, 0.0], v_scale(at.n, at.n[1]));
                let steep = v_dot(fall, fall).sqrt();
                if steep < 0.12 || gone > long {
                    break;
                }
                let way = v_scale(fall, 1.0 / steep);
                let sway = (fbm3([gone, i as f32, k as f32 * 7.0], length * 0.16, 2, seed + 5)
                    - 0.5)
                    * 0.35;
                let way = v_norm(v_add(way, v_scale(v_cross(at.n, way), sway)));
                let Some(next) = body.nearest(v_add(at.at, v_scale(way, ds)), FAR, None) else {
                    break;
                };
                let hidden = |h: &CpuHit| body.holds(v_add(h.at, v_scale(h.n, 5e-4)));
                if along(next.at, at.at) < ds * 0.3
                    || next.at[1] > at.at[1]
                    || v_dot(next.n, at.n) < 0.5
                    || hidden(&next)
                {
                    let below = (1..=8).filter_map(|j| {
                        let h = body.nearest(
                            v_add(at.at, [0.0, -ds * j as f32, 0.0]),
                            ds * 4.0,
                            Some(start.n),
                        )?;
                        (h.at[1] < at.at[1] - ds * 0.4
                            && v_dot(h.n, start.n) > 0.5
                            && !hidden(&h))
                        .then_some(h)
                    });
                    let Some(h) = { below }.next() else {
                        break;
                    };
                    gone += along(h.at, at.at);
                    at = h;
                    continue;
                }
                let s = [gone / long, ((gone + ds) / long).min(1.0)];
                let w = s.map(|sv| half * if film { 1.0 - 0.45 * sv } else { 1.0 - 0.6 * sv });
                out.push(MaskSeg {
                    a: at.at,
                    b: next.at,
                    n: at.n,
                    s,
                    w,
                    end: [false; 2],
                });
                gone += ds;
                at = next;
            }
            if let Some(last) = out.last().map(|s| s.s[1]).filter(|l| *l < 0.97) {
                let keep = 0.75;
                for g in &mut out {
                    g.s = g.s.map(|sv| sv / last * keep);
                }
            }
            if film {
                for g in &mut out {
                    g.s = g.s.map(|sv| sv + 2.0);
                }
            }
            out
        })
        .collect();
    let reach = seg.iter().map(|s| s.w[0]).fold(1e-4, f32::max);
    (seg, (reach * 1.6).max(1e-6))
}

struct LettersBlock {
    at: V,
    dir: V,
    right: V,
    up: V,
    deep: f32,
    bar: f32,
    glyphs: Vec<GlyphPack>,
}

struct GlyphPack {
    lo: [f32; 2],
    hi: [f32; 2],
    segs: Vec<[f32; 4]>,
    bars: Vec<[f32; 3]>,
}

struct MaskDesc {
    frame: Option<[f32; 12]>,
    px: f32,
    code: Vec<u32>,
}

struct LayerDesc {
    kind: u32,
    amount: f32,
    color: Option<V>,
    has_coat: bool,
    level: bool,
    mask_id: u32,
    look_scene_id: u32,
    depth_m: f32,
    px: f32,
    coat_marks: u32,
}

struct SceneRecord {
    tile_id: u32,
    repeat: f32,
    plain_paint: bool,
    scanned: bool,
    has_shore: bool,
    layers: Vec<LayerDesc>,
    stamps: Vec<StampData>,
    out_grid_id: u32,
    in_grid_id: u32,
    rust_octaves: u32,
    shore: Option<ShoreData>,
    first_look_coat_marks: u32,
    last_look_layer_idx: u32,
}

struct PackBuilder<'a> {
    mesh: &'a MeshData,
    size: u32,
    diag: f32,
    main_node_count: u32,
    main_tri_count: u32,
    tiles: Vec<(u32, RawMaps)>,
    tile_cache: HashMap<(u32, String), u32>,
    scenes: Vec<SceneRecord>,
    grids: Vec<RawGrid>,
    masks: Vec<MaskDesc>,
    letters: Vec<LettersBlock>,
    points: Vec<V>,
    extra_bvh_nodes: Vec<GpuBvhNode>,
    extra_bvh_tris: Vec<GpuBvhTri>,
    pictures: Vec<u32>,
}

impl<'a> PackBuilder<'a> {
    fn add_bvh(&mut self, bvh: FlatBvh) -> (u32, u32) {
        let root_node = self.main_node_count + self.extra_bvh_nodes.len() as u32;
        let tri_base = self.main_tri_count + self.extra_bvh_tris.len() as u32;
        let has_tris = u32::from(!(bvh.nodes.len() == 1 && (bvh.nodes[0].hi_b[3].to_bits() & !crate::bvh_uv::BVH_LEAF_BIT) == 0));
        for mut node in bvh.nodes {
            let b_bits = node.hi_b[3].to_bits();
            if (b_bits & crate::bvh_uv::BVH_LEAF_BIT) != 0 {
                let start = node.lo_a[3].to_bits() + tri_base;
                node.lo_a[3] = f32::from_bits(start);
            } else {
                node.lo_a[3] = f32::from_bits(node.lo_a[3].to_bits() + root_node);
                node.hi_b[3] = f32::from_bits(b_bits + root_node);
            }
            self.extra_bvh_nodes.push(node);
        }
        self.extra_bvh_tris.extend(bvh.tris);
        (root_node, has_tris)
    }

    fn compile_scene(
        &mut self,
        recipe: &TextureRecipe,
        layers: &[Layer],
        marks: &[Mark],
        allow_look_coats: bool,
    ) -> RezeResult<u32> {
        // The scale belongs to the projection. Keep sharing the same source pixels.
        let base = match recipe {
            TextureRecipe::Finish { base, .. } => base.as_ref(),
            _ => recipe,
        };
        for l in layers {
            if !["wear", "dirt", "dust", "rust", "wet", "vary"].contains(&l.kind.as_str())
                && !WATERS.contains(&l.kind.as_str())
                && l.coat.as_ref().is_none_or(|c| c.look.is_none())
            {
                return Err(RezeError::invalid(format!(
                    "layer \"{}\": use wear, dirt, dust, rust or wet",
                    l.kind
                )));
            }
        }

        let scene_id = self.scenes.len() as u32;
        self.scenes.push(SceneRecord {
            tile_id: 0,
            repeat: 1.0,
            plain_paint: false,
            scanned: false,
            has_shore: false,
            layers: Vec::new(),
            stamps: Vec::new(),
            out_grid_id: u32::MAX,
            in_grid_id: u32::MAX,
            rust_octaves: 1,
            shore: None,
            first_look_coat_marks: 0,
            last_look_layer_idx: u32::MAX,
        });

        let tile_size = if !allow_look_coats && self.size > 2048 {
            // Secondary coat tiles above 2048 are capped to 1024 BC4x4 by TileAtlas::build anyway;
            // synthesize them directly at 1024 instead of generating 4K and downsampling twice.
            1024
        } else {
            self.size.clamp(512, 4096)
        };
        let cache_key = (tile_size, serde_json::to_string(base).unwrap_or_default());
        let tile_id = if let Some(&id) = self.tile_cache.get(&cache_key) {
            id
        } else {
            let tile_raw = try_generate_raw_maps(tile_size, base)?;
            let id = self.tiles.len() as u32;
            self.tiles.push((tile_size, tile_raw));
            self.tile_cache.insert(cache_key, id);
            id
        };

        let (out_grid_id, in_grid_id) = if layers.is_empty() {
            (u32::MAX, u32::MAX)
        } else {
            let reach = (self.diag * 0.025).clamp(0.003, 0.03);
            let (out_e, in_e) = sharp_edges(self.mesh, (self.diag * 1e-5).max(1e-6));
            let og = if out_e.is_empty() {
                u32::MAX
            } else {
                let id = self.grids.len() as u32;
                let cells = build_edge_cells(&out_e, reach);
                self.grids.push(RawGrid::SimpleEdge {
                    cell: reach,
                    cells,
                    edges: out_e,
                });
                id
            };
            let ig = if in_e.is_empty() {
                u32::MAX
            } else {
                let id = self.grids.len() as u32;
                let cells = build_edge_cells(&in_e, reach * 2.0);
                self.grids.push(RawGrid::SimpleEdge {
                    cell: reach * 2.0,
                    cells,
                    edges: in_e,
                });
                id
            };
            (og, ig)
        };

        let mut stamps = Vec::with_capacity(marks.len());
        for m in marks {
            stamps.push(build_stamp(m, &mut self.pictures)?);
        }

        let has_shore = layers.iter().any(|l| WATERS.contains(&l.kind.as_str()));
        let shore = has_shore.then(|| build_shore(self.mesh));

        let rust_texel_m = self.diag * 2.0 / self.size.max(1) as f32;
        let rust_octaves = (0.0016 / (2.0 * rust_texel_m.max(1e-6)))
            .log2()
            .floor()
            .clamp(0.0, 6.0) as u32
            + 1;

        let mesh_px = texel_m_of_mesh(self.mesh, self.size);
        let mut layer_descs = Vec::with_capacity(layers.len());
        let mut first_look_marks: Option<u32> = None;
        let mut last_look_idx: u32 = u32::MAX;

        for (li, l) in layers.iter().enumerate() {
            let kind = match l.kind.as_str() {
                "wear" => 0,
                "dirt" => 1,
                "rust" => 2,
                "dust" => 3,
                "vary" => 4,
                "wet" => 5,
                "lake" => 6,
                "river" => 7,
                "puddle" => 8,
                _ => 9,
            };
            let most = if WATERS.contains(&l.kind.as_str()) {
                100.0
            } else {
                1.0
            };
            let amount = if l.amount.is_finite() {
                l.amount.clamp(0.0, most)
            } else {
                0.0
            };

            if let Some(c) = l.coat.as_deref() {
                let (mask_id, scaled_px) = self.compile_coat_mask(c, mesh_px)?;
                let look_scene_id = match c.look.as_deref() {
                    Some(look_rec) if allow_look_coats => {
                        let sid = match look_rec {
                            TextureRecipe::Finish { layers, marks, .. } => {
                                self.compile_scene(look_rec, layers, marks, false)?
                            }
                            other => self.compile_scene(other, &[], &[], false)?,
                        };
                        let cm = (c.marks as u32).min(stamps.len() as u32);
                        if first_look_marks.is_none() {
                            first_look_marks = Some(cm);
                        }
                        last_look_idx = li as u32;
                        sid
                    }
                    Some(other) => self.compile_scene(other, &[], &[], false)?,
                    None => u32::MAX,
                };
                layer_descs.push(LayerDesc {
                    kind,
                    amount,
                    color: l.color,
                    has_coat: true,
                    level: reze_tex::bake::level_coat(base, c.look.as_deref()),
                    mask_id,
                    look_scene_id,
                    depth_m: c.depth_m,
                    px: mesh_px,
                    coat_marks: c.marks as u32,
                });
                let _ = scaled_px;
            } else {
                layer_descs.push(LayerDesc {
                    kind,
                    amount,
                    color: l.color,
                    has_coat: false,
                    level: false,
                    mask_id: u32::MAX,
                    look_scene_id: u32::MAX,
                    depth_m: 0.0,
                    px: mesh_px,
                    coat_marks: 0,
                });
            }
        }

        self.scenes[scene_id as usize] = SceneRecord {
            tile_id,
            repeat: recipe.tile_repeat_m(),
            plain_paint: painted_metal(base),
            scanned: matches!(base, TextureRecipe::Mat { name, .. } if name == "scan"),
            has_shore,
            layers: layer_descs,
            first_look_coat_marks: first_look_marks.unwrap_or(stamps.len() as u32),
            last_look_layer_idx: last_look_idx,
            stamps,
            out_grid_id,
            in_grid_id,
            rust_octaves,
            shore,
        };
        Ok(scene_id)
    }

    fn compile_coat_mask(&mut self, coat: &Coat, mesh_px: f32) -> RezeResult<(u32, f32)> {
        let body = CpuBody::new(self.mesh, coat.frame.as_ref());
        let scale_f = coat.frame.as_ref().map_or(1.0, |m| {
            let col = |j: usize| [m[j], m[4 + j], m[8 + j]];
            v_dot(v_cross(col(0), col(1)), col(2)).abs().cbrt()
        });
        let px = mesh_px * scale_f;
        let mut code = Vec::new();
        self.emit_mask_rpn(&coat.mask, &body, coat.frame.as_ref(), px, &mut code)?;
        let mask_id = self.masks.len() as u32;
        self.masks.push(MaskDesc {
            frame: coat.frame,
            px,
            code,
        });
        Ok((mask_id, px))
    }

    fn emit_mask_rpn(
        &mut self,
        mask: &Mask,
        body: &CpuBody,
        frame: Option<&[f32; 12]>,
        px: f32,
        code: &mut Vec<u32>,
    ) -> RezeResult<()> {
        let bad = |what: &str| Err(RezeError::invalid(format!("mask: {what}")));
        let cap = |x: f32| if x.is_finite() { x } else { 0.0 };

        match mask {
            Mask::All => {
                code.push(OP_ALL);
            }
            Mask::Ramp { dir, from, to } => {
                let d = v_norm(*dir);
                code.extend([
                    OP_RAMP,
                    d[0].to_bits(),
                    d[1].to_bits(),
                    d[2].to_bits(),
                    cap(*from).to_bits(),
                    cap(*to).to_bits(),
                ]);
            }
            Mask::Facing { dir, angle } => {
                let d = v_norm(*dir);
                code.extend([
                    OP_FACING,
                    d[0].to_bits(),
                    d[1].to_bits(),
                    d[2].to_bits(),
                    angle.to_bits(),
                ]);
            }
            Mask::InBox { min, max } => {
                code.extend([
                    OP_IN_BOX,
                    min[0].to_bits(),
                    min[1].to_bits(),
                    min[2].to_bits(),
                    max[0].to_bits(),
                    max[1].to_bits(),
                    max[2].to_bits(),
                ]);
            }
            Mask::InBall { at, r } => {
                code.extend([
                    OP_IN_BALL,
                    at[0].to_bits(),
                    at[1].to_bits(),
                    at[2].to_bits(),
                    r.to_bits(),
                ]);
            }
            Mask::Near { reach, .. } if !(*reach > 0.0) => {
                return bad("near needs a reach above zero");
            }
            Mask::Near { to, reach } => match to {
                Target::Points(pts) => {
                    if pts.is_empty() {
                        code.push(OP_ZERO);
                    } else {
                        let off = self.points.len() as u32;
                        self.points.extend_from_slice(pts);
                        code.extend([OP_POINT, off, pts.len() as u32, reach.to_bits()]);
                    }
                }
                Target::Part(Tris { p, t }) => {
                    let bvh = build_flat_bvh(p, t, None);
                    let (root_node, has_tris) = self.add_bvh(bvh);
                    code.extend([OP_PART, root_node, has_tris, reach.to_bits()]);
                }
                Target::Edges | Target::Hollows => {
                    let (out, inner) = body.sharp();
                    let list = if *to == Target::Edges { out } else { inner };
                    let segs: Vec<MaskSeg> = list
                        .into_iter()
                        .map(|[a, b, n]| MaskSeg {
                            a,
                            b,
                            n,
                            s: [0.5; 2],
                            w: [0.0; 2],
                            end: [false; 2],
                        })
                        .collect();
                    if segs.is_empty() {
                        code.push(OP_ZERO);
                    } else {
                        let gid = self.grids.len() as u32;
                        let cells = build_seg_cells(&segs, *reach);
                        self.grids.push(RawGrid::Segs {
                            cell: *reach,
                            cells,
                            segs,
                        });
                        code.extend([OP_LINES, gid, reach.to_bits()]);
                    }
                }
            },
            Mask::Curved { radius } if *radius == 0.0 => {
                return bad("curved needs a radius");
            }
            Mask::Curved { radius } => {
                let bend = body.bend();
                let bvh = build_flat_bvh(&body.p, &body.t, Some(&bend));
                let (root_node, has_tris) = self.add_bvh(bvh);
                code.extend([OP_CURVED, root_node, has_tris, radius.to_bits()]);
            }
            Mask::Noise { size, .. } if !(*size > 0.0) => {
                return bad("noise needs a size above zero");
            }
            Mask::Noise {
                size,
                share,
                soft,
                seed,
            } => {
                let mut v: Vec<f32> = (0..4096)
                    .map(|i| {
                        let r = |k: u64| {
                            (splitmix64(i * 3 + k) >> 40) as f32 / 16_777_216.0 * size * 400.0
                        };
                        fbm3([r(0), r(1), r(2)], *size, 4, *seed as u64)
                    })
                    .collect();
                v.sort_by(f32::total_cmp);
                let level = v[((1.0 - share.clamp(0.0, 1.0)) * 4095.0) as usize];
                let level = if *share <= 0.0 {
                    2.0
                } else if *share >= 1.0 {
                    -1.0
                } else {
                    level
                };
                let s64 = *seed as u64;
                code.extend([
                    OP_NOISE,
                    size.to_bits(),
                    level.to_bits(),
                    soft.to_bits(),
                    s64 as u32,
                    (s64 >> 32) as u32,
                ]);
            }
            Mask::Stripe { width, .. } if !(*width > 0.0) => {
                return bad("a stripe needs a width above zero");
            }
            Mask::Stripe {
                width,
                path,
                soft,
                taper,
                rough,
            } => {
                let (segs, reach) = build_stripe_segs(body, *width, path, *soft, *taper);
                if segs.is_empty() {
                    code.push(OP_ZERO);
                } else {
                    let gid = self.grids.len() as u32;
                    let cells = build_seg_cells(&segs, reach);
                    self.grids.push(RawGrid::Segs {
                        cell: reach,
                        cells,
                        segs,
                    });
                    code.extend([
                        OP_STRIPE,
                        gid,
                        soft.to_bits(),
                        rough.to_bits(),
                        width.to_bits(),
                    ]);
                }
            }
            Mask::Streaks { length, width, .. } if !(*length > 0.0 && *width > 0.0) => {
                return bad("streaks need a length and a width above zero");
            }
            Mask::Streaks {
                from,
                length,
                width,
                seed,
            } => {
                let (segs, reach) = build_streak_segs(body, from, *length, *width, *seed as u64);
                if segs.is_empty() {
                    code.push(OP_ZERO);
                } else {
                    let gid = self.grids.len() as u32;
                    let cells = build_seg_cells(&segs, reach);
                    self.grids.push(RawGrid::Segs {
                        cell: reach,
                        cells,
                        segs,
                    });
                    let s64 = *seed as u64;
                    code.extend([
                        OP_STREAKS,
                        gid,
                        width.to_bits(),
                        s64 as u32,
                        (s64 >> 32) as u32,
                    ]);
                }
            }
            Mask::Chips { .. } => return bad("chips are painted by the processor"),
            Mask::Picture { .. } => return bad("pictures are painted by the processor"),
            Mask::Spots { size, gap, .. } if !(*size > 0.0 && *gap > 0.0) => {
                return bad("spots need a size and a gap above zero");
            }
            Mask::Spots {
                size,
                gap,
                of,
                least,
                seed,
            } => {
                // Delegate spot filtering to `reze_tex::mask::Field` on the candidate points so
                // sub-mask `of` matches CPU 100% identically during preprocessing.
                let area: f64 = body.areas().iter().map(|a| *a as f64).sum();
                let want = area / (*gap as f64 * *gap as f64);
                if want > 400_000.0 {
                    return Err(RezeError::invalid(format!(
                        "spots: a gap of {} mm puts about {:.0} spots on this surface; use a larger gap, or noise() for speckle",
                        gap * 1000.0,
                        want
                    )));
                }
                let of_field = reze_tex::mask::Field::new(
                    of,
                    None,
                    &MeshData {
                        positions: body.p.clone(),
                        normals: body.n.clone(),
                        indices: body.t.clone(),
                        ..MeshData::default()
                    },
                    px,
                )?;
                let _ = frame;
                let s64 = *seed as u64;
                let gap_cell = gap.max(1e-6);
                let mut taken: HashMap<[i32; 3], Vec<usize>> = HashMap::new();
                let mut kept: Vec<(V, V)> = Vec::new();
                let tries = body.strew((want * 6.0).ceil() as usize + 8, s64);
                let mut order: Vec<usize> = (0..tries.len()).collect();
                order.sort_by_key(|&i| splitmix64(s64 ^ 0xABCD ^ (i as u64) << 1));
                for idx in order {
                    let (p, n) = tries[idx];
                    let ck = p.map(|x| (x / gap_cell).floor() as i32);
                    let mut free = true;
                    for dz in -1..=1 {
                        for dy in -1..=1 {
                            for dx in -1..=1 {
                                if let Some(list) = taken.get(&[ck[0] + dx, ck[1] + dy, ck[2] + dz]) {
                                    for &j in list {
                                        if along(kept[j].0, p) < *gap && v_dot(kept[j].1, n) >= -0.3 {
                                            free = false;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if free {
                        taken.entry(ck).or_default().push(kept.len());
                        kept.push((p, n));
                    }
                }
                let spot_cell = (size * 0.5 * 1.9).max(1e-6);
                let mut spot_cells: HashMap<[i32; 3], Vec<u32>> = HashMap::new();
                let mut spots = Vec::new();
                for (i, (p, n)) in kept.into_iter().enumerate() {
                    let w = of_field.at(p, n);
                    let rnd = |j: u64| {
                        (splitmix64(s64 ^ 0x51 ^ (i as u64) << 8 ^ j) >> 40) as f32 / 16_777_216.0
                    };
                    if rnd(1) >= w {
                        continue;
                    }
                    let r = 0.5 * (*least + (*size - *least) * w) * (0.7 + 0.6 * rnd(2));
                    let ck = p.map(|x| (x / spot_cell).floor() as i32);
                    let list = spot_cells.entry(ck).or_default();
                    let sid = spots.len() as u32;
                    if list.last() != Some(&sid) {
                        list.push(sid);
                    }
                    spots.push(MaskSpot { at: p, n, r });
                }
                if spots.is_empty() {
                    code.push(OP_ZERO);
                } else {
                    let gid = self.grids.len() as u32;
                    self.grids.push(RawGrid::Spots {
                        cell: spot_cell,
                        cells: spot_cells,
                        spots,
                    });
                    code.extend([OP_SPOTS, gid, s64 as u32, (s64 >> 32) as u32]);
                }
            }
            Mask::Letters {
                text,
                height,
                at,
                dir,
                up,
                stencil,
            } => {
                let d_norm = v_norm(*dir);
                let right = v_norm(v_cross(*up, d_norm));
                let up_ortho = v_cross(d_norm, right);
                let line = reze_text::line(text, *height, 10).map_err(RezeError::texture)?;
                let mut glyphs = Vec::with_capacity(line.glyphs.len());
                let mut max_hi_x = 0.0f32;
                for g in line.glyphs {
                    let mut b = [[f32::MAX; 2], [f32::MIN; 2]];
                    let mut segs = Vec::new();
                    for c in &g.contours {
                        for p in c {
                            b[0][0] = b[0][0].min(p[0]);
                            b[0][1] = b[0][1].min(p[1]);
                            b[1][0] = b[1][0].max(p[0]);
                            b[1][1] = b[1][1].max(p[1]);
                        }
                        let mut a = c[c.len() - 1];
                        for &pt in c {
                            segs.push([a[0], a[1], pt[0], pt[1]]);
                            a = pt;
                        }
                    }
                    max_hi_x = max_hi_x.max(b[1][0]);
                    let mut bars = Vec::new();
                    if *stencil {
                        let deep = reze_text::depths(&g.contours);
                        for (c, _) in g.contours.iter().zip(&deep).filter(|(_, dp)| **dp % 2 == 1) {
                            let range = |k: usize| {
                                c.iter().fold((f32::MAX, f32::MIN), |r, pt| {
                                    (r.0.min(pt[k]), r.1.max(pt[k]))
                                })
                            };
                            let (xr, yr) = (range(0), range(1));
                            bars.push([
                                (xr.0 + xr.1) / 2.0,
                                yr.0 - height * 0.27,
                                yr.1 + height * 0.27,
                            ]);
                        }
                    }
                    glyphs.push(GlyphPack {
                        lo: b[0],
                        hi: b[1],
                        segs,
                        bars,
                    });
                }
                let wide = max_hi_x * 2.0;
                let lid = self.letters.len() as u32;
                self.letters.push(LettersBlock {
                    at: *at,
                    dir: d_norm,
                    right,
                    up: up_ortho,
                    deep: wide.max(*height) * 0.6,
                    bar: *height * 0.045,
                    glyphs,
                });
                code.extend([OP_LETTERS, lid]);
            }
            Mask::Any(v) => {
                if v.is_empty() {
                    code.push(OP_ZERO);
                } else {
                    self.emit_mask_rpn(&v[0], body, frame, px, code)?;
                    for child in &v[1..] {
                        self.emit_mask_rpn(child, body, frame, px, code)?;
                        code.push(OP_ANY2);
                    }
                }
            }
            Mask::Both(v) => {
                if v.is_empty() {
                    code.push(OP_ALL);
                } else {
                    self.emit_mask_rpn(&v[0], body, frame, px, code)?;
                    for child in &v[1..] {
                        self.emit_mask_rpn(child, body, frame, px, code)?;
                        code.push(OP_BOTH2);
                    }
                }
            }
            Mask::Not(m) => {
                self.emit_mask_rpn(m, body, frame, px, code)?;
                code.push(OP_NOT);
            }
            Mask::Times(f, m) => {
                self.emit_mask_rpn(m, body, frame, px, code)?;
                code.extend([OP_TIMES, f.to_bits()]);
            }
        }
        Ok(())
    }
}

fn serialize_spatial_table(
    cells: &HashMap<[i32; 3], Vec<u32>>,
    pack: &mut Vec<u32>,
) -> (u32, u32, u32) {
    let slots = (cells.len() * 2).next_power_of_two().max(4);
    let slot_mask = (slots - 1) as u32;
    let mut table = vec![[0u32, 0, 0, u32::MAX]; slots];
    let mut lists = Vec::new();
    for (&c, ids) in cells {
        let k = c.map(|x| x as u32);
        let mut h = k[0].wrapping_mul(73_856_093)
            ^ k[1].wrapping_mul(19_349_663)
            ^ k[2].wrapping_mul(83_492_791);
        h = (h ^ (h >> 15)) & slot_mask;
        while table[h as usize][3] != u32::MAX {
            h = (h + 1) & slot_mask;
        }
        table[h as usize] = [k[0], k[1], k[2], lists.len() as u32];
        lists.push(ids.len() as u32);
        lists.extend_from_slice(ids);
    }
    let table_off = pack.len() as u32;
    for entry in &table {
        pack.extend_from_slice(entry);
    }
    let list_off = pack.len() as u32;
    pack.extend_from_slice(&lists);
    (slot_mask, table_off, list_off)
}

#[allow(clippy::too_many_arguments)]
pub fn prepare_finish_job(
    mesh: &MeshData,
    lo: V,
    hi: V,
    diag: f32,
    main_node_count: u32,
    main_tri_count: u32,
    size: u32,
    recipe: &TextureRecipe,
    layers: &[Layer],
    marks: &[Mark],
    seed: u64,
    stamp_bvh_occlusion: bool,
    supersample_coverage: bool,
    raycast_ao_strength: f32,
    ao_rays: u32,
) -> RezeResult<PreparedBakeJob> {
    let mut builder = PackBuilder {
        mesh,
        size,
        diag,
        main_node_count,
        main_tri_count,
        tiles: Vec::new(),
        tile_cache: HashMap::new(),
        scenes: Vec::new(),
        grids: Vec::new(),
        masks: Vec::new(),
        letters: Vec::new(),
        points: Vec::new(),
        extra_bvh_nodes: Vec::new(),
        extra_bvh_tris: Vec::new(),
        pictures: Vec::new(),
    };

    builder.compile_scene(recipe, layers, marks, true)?;

    let tile_atlas = TileAtlas::build(&builder.tiles);
    let mut pack = Vec::new();

    // 1. tile_descs (`4 words` each)
    let tile_descs_off = pack.len() as u32;
    for td in &tile_atlas.descs {
        pack.extend([td.word_offset, td.size, td.format, td.blocks_x]);
    }

    // 2. Reserve scenes (`16 words` each), layers (`12 words` each), stamps (`20 words` each)
    let scenes_off = pack.len() as u32;
    let total_scenes = builder.scenes.len();
    pack.resize(pack.len() + total_scenes * 16, 0);

    let layers_off = pack.len() as u32;
    let mut cur_layer_idx = 0u32;
    let mut cur_stamp_idx = 0u32;
    let mut scene_spans = Vec::with_capacity(total_scenes);
    for sc in &builder.scenes {
        let l0 = cur_layer_idx;
        let lc = sc.layers.len() as u32;
        cur_layer_idx += lc;
        let s0 = cur_stamp_idx;
        let scnt = sc.stamps.len() as u32;
        cur_stamp_idx += scnt;
        scene_spans.push((l0, lc, s0, scnt));
        for l in &sc.layers {
            let c = l.color.unwrap_or([0.0; 3]);
            pack.extend([
                l.kind,
                l.amount.to_bits(),
                u32::from(l.color.is_some()),
                c[0].to_bits(),
                c[1].to_bits(),
                c[2].to_bits(),
                // Word 6 stays nonzero for every coat. Bit 1 keeps the underlying normal.
                u32::from(l.has_coat) | (u32::from(l.level) << 1),
                l.mask_id,
                l.look_scene_id,
                l.depth_m.to_bits(),
                l.px.to_bits(),
                l.coat_marks,
            ]);
        }
    }

    let stamps_off = pack.len() as u32;
    for sc in &builder.scenes {
        for st in &sc.stamps {
            let c = st.color.unwrap_or([0.0; 3]);
            pack.extend([
                st.n[0].to_bits(),
                st.n[1].to_bits(),
                st.n[2].to_bits(),
                st.right[0].to_bits(),
                st.right[1].to_bits(),
                st.right[2].to_bits(),
                st.up[0].to_bits(),
                st.up[1].to_bits(),
                st.up[2].to_bits(),
                st.mid[0].to_bits(),
                st.mid[1].to_bits(),
                st.w.to_bits(),
                st.h.to_bits(),
                st.pic_off,
                st.pic_w,
                st.pic_h,
                u32::from(st.color.is_some()) | (u32::from(st.alpha_only) << 1),
                c[0].to_bits(),
                c[1].to_bits(),
                c[2].to_bits(),
            ]);
        }
    }

    // 3. Shore block (at most one root shore needed for mesh)
    let shore_off = pack.len() as u32;
    let mut shore_lo = [0.0f32; 2];
    let mut shore_flow = 0u32;
    if let Some(sh) = builder.scenes.iter().find_map(|s| s.shore.as_ref()) {
        shore_lo = sh.lo;
        shore_flow = sh.flow;
        pack.push(sh.step[0].to_bits());
        pack.push(sh.step[1].to_bits());
        pack.extend(sh.far.iter().map(|f| f.to_bits()));
    } else {
        pack.extend([1.0f32.to_bits(), 1.0f32.to_bits(), 0]);
    }

    // Fill reserved scene headers (`16 words` each)
    for (si, sc) in builder.scenes.iter().enumerate() {
        let (l0, lc, s0, scnt) = scene_spans[si];
        let flags = u32::from(sc.plain_paint)
            | (u32::from(sc.scanned) << 1)
            | (u32::from(sc.has_shore) << 2);
        let base_w = scenes_off as usize + si * 16;
        let hdr = [
            sc.tile_id,
            sc.repeat.to_bits(),
            flags,
            l0,
            lc,
            s0,
            scnt,
            sc.out_grid_id,
            sc.in_grid_id,
            sc.rust_octaves,
            shore_flow,
            sc.first_look_coat_marks,
            sc.last_look_layer_idx,
            shore_lo[0].to_bits(),
            shore_lo[1].to_bits(),
            0,
        ];
        pack[base_w..base_w + 16].copy_from_slice(&hdr);
    }

    // 4. Spatial grids (`8 words` header per grid, then payload)
    let grids_off = pack.len() as u32;
    let num_grids = builder.grids.len();
    pack.resize(pack.len() + num_grids * 8, 0);
    for (gi, g) in builder.grids.iter().enumerate() {
        let hdr_at = grids_off as usize + gi * 8;
        match g {
            RawGrid::SimpleEdge { cell, cells, edges } => {
                let (slot_mask, table_off, list_off) = serialize_spatial_table(cells, &mut pack);
                let item_off = pack.len() as u32;
                for &(a, b) in edges {
                    let d = v_sub(b, a);
                    let d2 = v_dot(d, d).max(1e-20);
                    pack.extend(
                        [a[0], a[1], a[2], d[0], d[1], d[2], d2].map(f32::to_bits),
                    );
                }
                pack[hdr_at..hdr_at + 8].copy_from_slice(&[
                    cell.to_bits(),
                    slot_mask,
                    table_off,
                    list_off,
                    item_off,
                    7,
                    edges.len() as u32,
                    0,
                ]);
            }
            RawGrid::Segs { cell, cells, segs } => {
                let (slot_mask, table_off, list_off) = serialize_spatial_table(cells, &mut pack);
                let item_off = pack.len() as u32;
                for sg in segs {
                    let d = v_sub(sg.b, sg.a);
                    let d2 = v_dot(d, d).max(1e-20);
                    let end_flags = u32::from(sg.end[0]) | (u32::from(sg.end[1]) << 1);
                    pack.extend([
                        sg.a[0].to_bits(),
                        sg.a[1].to_bits(),
                        sg.a[2].to_bits(),
                        d[0].to_bits(),
                        d[1].to_bits(),
                        d[2].to_bits(),
                        sg.n[0].to_bits(),
                        sg.n[1].to_bits(),
                        sg.n[2].to_bits(),
                        sg.s[0].to_bits(),
                        sg.s[1].to_bits(),
                        sg.w[0].to_bits(),
                        sg.w[1].to_bits(),
                        end_flags,
                        d2.to_bits(),
                    ]);
                }
                pack[hdr_at..hdr_at + 8].copy_from_slice(&[
                    cell.to_bits(),
                    slot_mask,
                    table_off,
                    list_off,
                    item_off,
                    15,
                    segs.len() as u32,
                    1,
                ]);
            }
            RawGrid::Spots { cell, cells, spots } => {
                let (slot_mask, table_off, list_off) = serialize_spatial_table(cells, &mut pack);
                let item_off = pack.len() as u32;
                for sp in spots {
                    pack.extend(
                        [
                            sp.at[0], sp.at[1], sp.at[2], sp.n[0], sp.n[1], sp.n[2], sp.r,
                        ]
                        .map(f32::to_bits),
                    );
                }
                pack[hdr_at..hdr_at + 8].copy_from_slice(&[
                    cell.to_bits(),
                    slot_mask,
                    table_off,
                    list_off,
                    item_off,
                    7,
                    spots.len() as u32,
                    2,
                ]);
            }
        }
    }

    // 5. Letters (`16 words` header per LettersBlock + glyph descriptors + segments + bars)
    let letters_off = pack.len() as u32;
    let num_letters = builder.letters.len();
    pack.resize(pack.len() + num_letters * 16, 0);
    for (li, lb) in builder.letters.iter().enumerate() {
        let glyphs_off = pack.len() as u32;
        pack.resize(pack.len() + lb.glyphs.len() * 8, 0);
        for (gi, gl) in lb.glyphs.iter().enumerate() {
            let seg_off = pack.len() as u32;
            for s in &gl.segs {
                pack.extend(s.map(f32::to_bits));
            }
            let bar_off = pack.len() as u32;
            for b in &gl.bars {
                pack.extend(b.map(f32::to_bits));
            }
            let gh = glyphs_off as usize + gi * 8;
            pack[gh..gh + 8].copy_from_slice(&[
                gl.lo[0].to_bits(),
                gl.lo[1].to_bits(),
                gl.hi[0].to_bits(),
                gl.hi[1].to_bits(),
                seg_off,
                gl.segs.len() as u32,
                bar_off,
                gl.bars.len() as u32,
            ]);
        }
        let lh = letters_off as usize + li * 16;
        pack[lh..lh + 16].copy_from_slice(&[
            lb.at[0].to_bits(),
            lb.at[1].to_bits(),
            lb.at[2].to_bits(),
            lb.dir[0].to_bits(),
            lb.dir[1].to_bits(),
            lb.dir[2].to_bits(),
            lb.right[0].to_bits(),
            lb.right[1].to_bits(),
            lb.right[2].to_bits(),
            lb.up[0].to_bits(),
            lb.up[1].to_bits(),
            lb.up[2].to_bits(),
            lb.deep.to_bits(),
            lb.bar.to_bits(),
            lb.glyphs.len() as u32,
            glyphs_off,
        ]);
    }

    // 6. Points (`3 words` per 3D point for `Mask::Near(Target::Points)`)
    let points_off = pack.len() as u32;
    for pt in &builder.points {
        pack.extend(pt.map(f32::to_bits));
    }

    // 7. Masks (`16 words` header per mask + RPN `mask_code`)
    let masks_off = pack.len() as u32;
    let num_masks = builder.masks.len();
    pack.resize(pack.len() + num_masks * 16, 0);
    let mask_code_off = pack.len() as u32;
    for (mi, md) in builder.masks.iter().enumerate() {
        let code_start = pack.len() as u32;
        pack.extend_from_slice(&md.code);
        let code_end = pack.len() as u32;
        let fr = md.frame.unwrap_or([
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
        ]);
        let mh = masks_off as usize + mi * 16;
        pack[mh] = u32::from(md.frame.is_some());
        for k in 0..12 {
            pack[mh + 1 + k] = fr[k].to_bits();
        }
        pack[mh + 13] = md.px.to_bits();
        pack[mh + 14] = code_start;
        pack[mh + 15] = code_end;
    }

    if pack.len() < 16 {
        pack.resize(16, 0);
    }
    if builder.pictures.is_empty() {
        builder.pictures.push(0);
    }

    let rust_ctx = Ctx {
        a: mat::rgb(0x9a5326),
        b: mat::rgb(0x45220f),
        repeat: 0.4,
        seed,
        texel_m: diag * 2.0 / size.max(1) as f32,
    };
    let flags = u32::from(stamp_bvh_occlusion) | (u32::from(supersample_coverage) << 1);

    let uniforms = ShadeUniforms {
        tile_rect: [0, 0, size, 0],
        mode_cfg: [16, 0, flags, ao_rays],
        lo_diag: [lo[0], lo[1], lo[2], diag],
        hi_ao: [hi[0], hi[1], hi[2], raycast_ao_strength],
        rust_a: [rust_ctx.a[0], rust_ctx.a[1], rust_ctx.a[2], rust_ctx.repeat],
        rust_b: [rust_ctx.b[0], rust_ctx.b[1], rust_ctx.b[2], lo[1]],
        legacy_a: [0.0; 4],
        legacy_b: [0.0; 4],
        seed_bvh: [seed as u32, (seed >> 32) as u32, 0, u32::from(main_tri_count > 0)],
        pack_a: [tile_descs_off, scenes_off, layers_off, stamps_off],
        pack_b: [grids_off, masks_off, mask_code_off, letters_off],
        pack_c: [points_off, shore_off, 0, 0],
    };

    Ok(PreparedBakeJob {
        uniforms,
        tile_atlas,
        extra_bvh_nodes: builder.extra_bvh_nodes,
        extra_bvh_tris: builder.extra_bvh_tris,
        scene_pack: pack,
        pictures: builder.pictures,
        is_finish: true,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn prepare_legacy_job(
    lo: V,
    hi: V,
    diag: f32,
    main_tri_count: u32,
    size: u32,
    base_recipe: &TextureRecipe,
    edge_wear: f32,
    cavity_ao: f32,
    height_weathering: f32,
    ground_y: Option<f32>,
    mud_color: V,
    decals: &[DecalSpec],
    seed: u64,
    ao_rays: u32,
) -> RezeResult<PreparedBakeJob> {
    let base_raw = try_generate_raw_maps(size, base_recipe)?;
    let tile_atlas = TileAtlas::build(&[(size, base_raw)]);
    let mut pack = Vec::new();
    let tile_descs_off = 0u32;
    for td in &tile_atlas.descs {
        pack.extend([td.word_offset, td.size, td.format, td.blocks_x]);
    }
    let decals_off = pack.len() as u32;
    let _ = decals; // Decals applied cleanly post-readback via reze_tex::composite::apply_decals if non-empty.
    pack.resize(pack.len().max(16), 0);

    let gy = ground_y
        .filter(|v| v.is_finite())
        .unwrap_or(lo[1])
        .clamp(-1e4, 1e4);
    let span_y = (hi[1] - lo[1]).max(diag * 0.1).max(1e-4);
    let dust_band = span_y * 0.42;
    let sanitize = |v: f32, fb: f32, mn: f32, mx: f32| {
        if v.is_finite() {
            v.clamp(mn, mx)
        } else {
            fb
        }
    };
    let mud = [
        sanitize(mud_color[0], 0.34, 0.0, 1.0),
        sanitize(mud_color[1], 0.28, 0.0, 1.0),
        sanitize(mud_color[2], 0.21, 0.0, 1.0),
    ];

    let uniforms = ShadeUniforms {
        tile_rect: [0, 0, size, 0],
        mode_cfg: [16, 1, 0, ao_rays.max(16)],
        lo_diag: [lo[0], lo[1], lo[2], diag],
        hi_ao: [hi[0], hi[1], hi[2], sanitize(cavity_ao, 0.55, 0.0, 1.0)],
        rust_a: [0.0; 4],
        rust_b: [0.0, 0.0, 0.0, gy],
        legacy_a: [
            mud[0],
            mud[1],
            mud[2],
            sanitize(height_weathering, 0.35, 0.0, 1.0),
        ],
        legacy_b: [
            sanitize(edge_wear, 0.45, 0.0, 1.0),
            sanitize(cavity_ao, 0.55, 0.0, 1.0),
            dust_band,
            0.0,
        ],
        seed_bvh: [seed as u32, (seed >> 32) as u32, 0, u32::from(main_tri_count > 0)],
        pack_a: [tile_descs_off, 0, 0, 0],
        pack_b: [0; 4],
        pack_c: [0, 0, decals_off, 0],
    };

    Ok(PreparedBakeJob {
        uniforms,
        tile_atlas,
        extra_bvh_nodes: Vec::new(),
        extra_bvh_tris: Vec::new(),
        scene_pack: pack,
        pictures: vec![0],
        is_finish: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn different_coat_repeats_share_the_same_gpu_tile() {
        let mesh = MeshData {
            positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            indices: vec![[0, 1, 2]],
            normals: vec![[0., 0., 1.]; 3],
            uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
            ..Default::default()
        };
        let recipe = serde_json::from_value(json!({
            "kind":"finish", "repeat_m":0.2, "base":{"kind":"woven_fabric"},
            "layers":[{"kind":"coat","coat":{
                "mask":{"ramp":{"dir":[0,1,0],"from":0.2,"to":0.4}},
                "look":{"kind":"finish", "repeat_m":0.02, "base":{"kind":"woven_fabric"}}
            }}]
        })).unwrap();
        let TextureRecipe::Finish { layers, marks, .. } = &recipe else { unreachable!() };
        let job = prepare_finish_job(
            &mesh, [0.; 3], [1., 1., 0.], 2.0, 0, 1, 128, &recipe,
            layers, marks, 1, false, false, 0.0, 0,
        ).unwrap();
        // Each packed scene starts with the atlas tile ID and repeat in metres.
        let start = job.uniforms.pack_a[1] as usize;
        let scenes = &job.scene_pack[start..];
        assert_eq!(scenes[0], scenes[16]);
        assert_eq!(f32::from_bits(scenes[1]), 0.2);
        assert_eq!(f32::from_bits(scenes[17]), 0.02);
    }
}

#[cfg(test)]
#[test]
fn gpu_preparation_rejects_damaged_scan_maps() {
    let root = std::env::temp_dir().join(format!("reze-gpu-scan-{}", std::process::id()));
    let paint = root.join("paint");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&paint).unwrap();
    std::fs::write(paint.join("damaged.jpg"), [0xff, 0xd8, 0xff, 0xd9]).unwrap();
    let manifest = serde_json::json!({
        "materials":[{"name":"paint","size_m":[1,1],"px":64,"maps":{"normal":"damaged.jpg"}}]
    });
    std::fs::write(root.join("manifest.json"), manifest.to_string()).unwrap();
    let recipe: TextureRecipe = serde_json::from_value(serde_json::json!({
        "kind":"mat","name":"scan","path":paint.to_string_lossy().replace('\\', "/"),"repeat":1.0
    })).unwrap();
    let mesh = MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        normals: vec![[0., 0., 1.]; 3],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
        indices: vec![[0, 1, 2]],
        ..Default::default()
    };
    let legacy = prepare_legacy_job(
        [0.; 3], [1.; 3], 1.4, 1, 64, &recipe, 0., 0., 0., None, [0.; 3], &[], 0, 0,
    );
    let finish = prepare_finish_job(
        &mesh, [0.; 3], [1.; 3], 1.4, 1, 1, 64, &recipe, &[], &[], 0, false, false, 0., 0,
    );
    std::fs::remove_dir_all(root).unwrap();
    for job in [legacy, finish] {
        let err = job.err().expect("accepted a damaged scan");
        assert!(err.to_string().contains("damaged.jpg"), "{err}");
    }
}
