mod shape_pack;
pub use shape_pack::pack_shapes;
mod spare;
mod strips;
pub use spare::HALF_SLOT;

use glam::{DVec3, Vec2};
pub mod charts;

use reze_id::{RezeError, RezeResult};
use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::OnceLock;

#[derive(Default)]
struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ (b as u64)).wrapping_mul(0x517cc1b727220a95);
        }
    }
    #[inline]
    fn write_i64(&mut self, i: i64) {
        self.0 = (self.0.rotate_left(5) ^ (i as u64)).wrapping_mul(0x517cc1b727220a95);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517cc1b727220a95);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

type FastHashMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;

#[derive(Debug, Clone, PartialEq)]
pub struct UvUnwrapConfig {
    pub angle_threshold_deg: f32,
    pub tex_size: u32,
    pub padding_px: u32,
    pub target_texels_per_m: Option<f32>,
}

impl Default for UvUnwrapConfig {
    fn default() -> Self {
        Self {
            angle_threshold_deg: 45.0,
            tex_size: 1024,
            padding_px: 4,
            target_texels_per_m: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UvChartStats {
    pub chart_count: usize,
    pub coverage: f32,
    pub padding_px: u32,
    pub min_density_px_per_m: f32,
    pub median_density_px_per_m: f32,
    pub overlap_detected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct QuantPos([i64; 3]);

#[inline]
fn quant_pos(p: [f32; 3], origin: DVec3, inv_eps: f64) -> QuantPos {
    QuantPos([
        ((p[0] as f64 - origin.x) * inv_eps).round() as i64,
        ((p[1] as f64 - origin.y) * inv_eps).round() as i64,
        ((p[2] as f64 - origin.z) * inv_eps).round() as i64,
    ])
}

#[inline]
fn norm_f32(v: f32) -> f32 {
    if v == 0.0 || !v.is_finite() {
        0.0
    } else {
        v
    }
}

#[inline]
fn ordered_edge(a: usize, b: usize) -> (usize, usize) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Which islands may get half the texels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Halve {
    /// Those no eye can reach. Only for a mesh whose faces all hide what is behind them.
    pub hidden: bool,
    /// Those whose faces all carry [`HALF_SLOT`], set by the maker.
    pub marked: bool,
}

/// What [`unwrap_and_pack_halving`] gives.
pub struct Unwrapped {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<[u32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    /// With [`HALF_SLOT`] on the faces of half islands, when there are any.
    pub mat_slots: Vec<u16>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub stats: UvChartStats,
    /// Points that were one before a long island was cut, in groups: shade each group alike.
    pub seams: Vec<Vec<u32>>,
}

/// Charts longer than this many times their width are laid with the long side along u.
const STRIP_ASPECT: f64 = 2.0;

#[derive(Clone)]
struct ChartProjection {
    follow_u: bool,
    /// Gets half the texels of the others.
    half: bool,
    tri_indices: Vec<usize>,
    /// Local vertex indices `[0..orig_verts.len()]` per triangle in `tri_indices`
    local_tris: Vec<[u32; 3]>,
    /// Unique original vertex indices belonging to this chart (sorted deterministically)
    orig_verts: Vec<u32>,
    /// 2D local coordinates in meters relative to (0, 0), rotated to tightest bounding box
    local_uv_m: Vec<[f64; 2]>,
    width_m: f64,
    height_m: f64,
    world_area_m2: f64,
}

#[derive(Clone, Copy)]
struct PlacedBox {
    x: f64,
    y: f64,
    rw: f64,
    rh: f64,
}

struct PackScratch {
    order: Vec<(i32, i32, usize)>,
    skyline: Vec<(i32, i32, i32)>,
    next_skyline: Vec<(i32, i32, i32)>,
}

impl PackScratch {
    fn with_capacity(n_charts: usize) -> Self {
        Self {
            order: Vec::with_capacity(n_charts),
            skyline: Vec::with_capacity(64),
            next_skyline: Vec::with_capacity(64),
        }
    }
}

#[inline]
fn push_coalesced(dst: &mut Vec<(i32, i32, i32)>, seg: (i32, i32, i32)) {
    if seg.2 <= 0 {
        return;
    }
    if let Some(last) = dst.last_mut() {
        if last.1 == seg.1 && last.0 + last.2 == seg.0 {
            last.2 += seg.2;
            return;
        }
    }
    dst.push(seg);
}

fn skyline_pack_core(
    charts: &[ChartProjection],
    tex_size: i32,
    pad_px: i32,
    scale_px_per_m: f64,
    scratch: &mut PackScratch,
    mut placed_out: Option<&mut Vec<PlacedBox>>,
) -> bool {
    if !scale_px_per_m.is_finite() || scale_px_per_m < 0.0 || tex_size <= 0 || pad_px < 0 {
        return false;
    }
    scratch.order.clear();
    for (i, c) in charts.iter().enumerate() {
        let rw = (c.width_m * scale_px_per_m).max(1.0);
        let rh = (c.height_m * scale_px_per_m).max(1.0);
        if !rw.is_finite() || !rh.is_finite() || rw > tex_size as f64 || rh > tex_size as f64 {
            return false;
        }
        let Some(bw) = (rw.ceil() as i32).checked_add(2 * pad_px) else {
            return false;
        };
        let Some(bh) = (rh.ceil() as i32).checked_add(2 * pad_px) else {
            return false;
        };
        if bw > tex_size || bh > tex_size {
            return false;
        }
        scratch.order.push((bh, bw, i));
    }

    // Deterministic sort: tallest first, then widest, then chart index
    scratch
        .order
        .sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)).then_with(|| a.2.cmp(&b.2)));

    // Skyline segments: (x, y, width) covering [0, tex_size]
    scratch.skyline.clear();
    scratch.skyline.push((0, 0, tex_size));
    if let Some(ref mut placed) = placed_out {
        placed.clear();
        placed.resize(
            charts.len(),
            PlacedBox {
                x: 0.0,
                y: 0.0,
                rw: 1.0,
                rh: 1.0,
            },
        );
    }

    for &(bh, bw, ci) in &scratch.order {
        let mut best_y = i32::MAX;
        let mut best_x = i32::MAX;
        let mut best_idx = None;
        let sky = &scratch.skyline;
        let sky_len = sky.len();

        for i in 0..sky_len {
            let sx = sky[i].0;
            if sx + bw > tex_size {
                break;
            }
            if sky[i].1 >= best_y || sky[i].1 + bh > tex_size {
                continue;
            }
            // Compute max y across skyline segments overlapped by [sx, sx + bw)
            let mut y_max = sky[i].1;
            let mut rem = bw - sky[i].2;
            let mut k = i + 1;
            let mut viable = true;
            while rem > 0 {
                if k >= sky_len {
                    viable = false;
                    break;
                }
                y_max = y_max.max(sky[k].1);
                if y_max >= best_y || y_max + bh > tex_size {
                    viable = false;
                    break;
                }
                rem -= sky[k].2;
                k += 1;
            }
            if !viable {
                continue;
            }
            best_y = y_max;
            best_x = sx;
            best_idx = Some(i);
        }

        let Some(idx) = best_idx else {
            return false;
        };
        let new_top = best_y + bh;
        if let Some(ref mut placed) = placed_out {
            let c = &charts[ci];
            let rw = (c.width_m * scale_px_per_m).max(1.0);
            let rh = (c.height_m * scale_px_per_m).max(1.0);
            placed[ci] = PlacedBox {
                x: best_x as f64,
                y: best_y as f64,
                rw,
                rh,
            };
        }

        // Update skyline in reusable buffer with inline coalescing
        scratch.next_skyline.clear();
        let span_end = best_x + bw;
        let mut inserted = false;
        for (si, &(sx, sy, sw)) in scratch.skyline.iter().enumerate() {
            let seg_end = sx + sw;
            if seg_end <= best_x || sx >= span_end {
                if si == idx && !inserted {
                    push_coalesced(&mut scratch.next_skyline, (best_x, new_top, bw));
                    inserted = true;
                }
                push_coalesced(&mut scratch.next_skyline, (sx, sy, sw));
            } else {
                if sx < best_x {
                    push_coalesced(&mut scratch.next_skyline, (sx, sy, best_x - sx));
                }
                if !inserted {
                    push_coalesced(&mut scratch.next_skyline, (best_x, new_top, bw));
                    inserted = true;
                }
                if seg_end > span_end {
                    push_coalesced(&mut scratch.next_skyline, (span_end, sy, seg_end - span_end));
                }
            }
        }
        if !inserted {
            push_coalesced(&mut scratch.next_skyline, (best_x, new_top, bw));
        }
        std::mem::swap(&mut scratch.skyline, &mut scratch.next_skyline);
    }

    true
}

fn angle_sweep_table() -> &'static [(f64, f64, f64); 18] {
    static TABLE: OnceLock<[(f64, f64, f64); 18]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut out = [(0.0f64, 0.0f64, 0.0f64); 18];
        for (step, slot) in out.iter_mut().enumerate() {
            let ang = (step as f64) * (std::f64::consts::FRAC_PI_2 / 18.0);
            let (s, c) = ang.sin_cos();
            *slot = (ang, s, c);
        }
        out
    })
}

fn convex_hull_2d(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut sorted = pts.to_vec();
    sorted.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1])));
    sorted.dedup();
    if sorted.len() <= 3 {
        return sorted;
    }
    #[inline]
    fn cross(o: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
        (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
    }
    let mut lower = Vec::with_capacity(sorted.len() / 2 + 2);
    for &p in &sorted {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper = Vec::with_capacity(sorted.len() / 2 + 2);
    for &p in sorted.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0.0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend_from_slice(&upper);
    lower
}

fn find_optimal_2d_angle(pts: &[[f64; 2]]) -> f64 {
    if pts.len() < 2 {
        return 0.0;
    }
    let mut mean = [0.0f64; 2];
    for p in pts {
        mean[0] += p[0];
        mean[1] += p[1];
    }
    let inv_n = 1.0 / pts.len() as f64;
    mean[0] *= inv_n;
    mean[1] *= inv_n;

    let mut cxx = 0.0f64;
    let mut cyy = 0.0f64;
    let mut cxy = 0.0f64;
    for p in pts {
        let dx = p[0] - mean[0];
        let dy = p[1] - mean[1];
        cxx += dx * dx;
        cyy += dy * dy;
        cxy += dx * dy;
    }
    let pca_angle = 0.5 * (2.0 * cxy).atan2(cxx - cyy);

    let hull;
    let eval_pts: &[[f64; 2]] = if pts.len() > 48 {
        hull = convex_hull_2d(pts);
        if hull.is_empty() { pts } else { &hull }
    } else {
        pts
    };

    // Evaluate PCA angle + discrete 5-degree sweep in [0, pi/2) to minimize 2D AABB area
    let mut best_angle = pca_angle;
    let mut best_area = f64::INFINITY;
    let mut best_w = f64::INFINITY;

    #[inline]
    fn eval_sc(pts: &[[f64; 2]], s: f64, c: f64) -> (f64, f64, f64) {
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for p in pts {
            let rx = c * p[0] + s * p[1];
            let ry = -s * p[0] + c * p[1];
            min_x = min_x.min(rx);
            max_x = max_x.max(rx);
            min_y = min_y.min(ry);
            max_y = max_y.max(ry);
        }
        let w = (max_x - min_x).max(1e-6);
        let h = (max_y - min_y).max(1e-6);
        (w * h, w, h)
    }

    for &(ang, s, c) in angle_sweep_table() {
        let (area, w, _h) = eval_sc(eval_pts, s, c);
        if area < best_area - 1e-12 || ((area - best_area).abs() <= 1e-12 && w < best_w) {
            best_area = area;
            best_w = w;
            best_angle = ang;
        }
    }
    for cand in [pca_angle, pca_angle + std::f64::consts::FRAC_PI_2] {
        let (s, c) = cand.sin_cos();
        let (area, w, _h) = eval_sc(eval_pts, s, c);
        if area < best_area - 1e-12 || ((area - best_area).abs() <= 1e-12 && w < best_w) {
            best_area = area;
            best_w = w;
            best_angle = cand;
        }
    }

    best_angle
}

#[allow(clippy::type_complexity)]
pub fn unwrap_and_pack_mesh(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    indices: &[[u32; 3]],
    mat_slots: &[u16],
    joints: &[[u16; 4]],
    weights: &[[f32; 4]],
    cfg: &UvUnwrapConfig,
) -> RezeResult<(
    Vec<[f32; 3]>,
    Vec<[f32; 3]>,
    Vec<[u32; 3]>,
    Vec<[f32; 2]>,
    Vec<u16>,
    Vec<[u16; 4]>,
    Vec<[f32; 4]>,
    UvChartStats,
)> {
    // no new points: the triangles stay the ones given
    let r = unwrap(positions, normals, indices, mat_slots, joints, weights, cfg, Halve::default(), false)?;
    Ok((r.positions, r.normals, r.indices, r.uvs, r.mat_slots, r.joints, r.weights, r.stats))
}

/// [`unwrap_and_pack_mesh`], with more texels where they are seen: half density for the islands `halve`
/// names, and a strip so long that it alone sets the scale is cut across. A cut adds points on old
/// edges and triangles with them, only when `may_cut` and never on a skinned mesh. Islands of full density never get fewer
/// pixels per metre than without; when nothing is gained the layout is the same.
#[allow(clippy::too_many_arguments)]
pub fn unwrap_and_pack_halving(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    indices: &[[u32; 3]],
    mat_slots: &[u16],
    joints: &[[u16; 4]],
    weights: &[[f32; 4]],
    cfg: &UvUnwrapConfig,
    halve: Halve,
    may_cut: bool,
) -> RezeResult<Unwrapped> {
    unwrap(positions, normals, indices, mat_slots, joints, weights, cfg, halve, may_cut && joints.is_empty())
}

#[allow(clippy::too_many_arguments)]
fn unwrap(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    indices: &[[u32; 3]],
    mat_slots: &[u16],
    joints: &[[u16; 4]],
    weights: &[[f32; 4]],
    cfg: &UvUnwrapConfig,
    halve: Halve,
    may_cut: bool,
) -> RezeResult<Unwrapped> {
    if !cfg.angle_threshold_deg.is_finite()
        || cfg.tex_size == 0
        || cfg.tex_size > (i32::MAX as u32) / 4
        || cfg.padding_px > (i32::MAX as u32) / 4
    {
        return Err(RezeError::invalid("invalid UV unwrap configuration"));
    }
    if let Some(target) = cfg.target_texels_per_m {
        if !target.is_finite() || target <= 0.0 {
            return Err(RezeError::invalid("target_texels_per_m must be finite and > 0"));
        }
    }
    if normals.len() != positions.len() {
        return Err(RezeError::geom("normals len != positions len"));
    }
    if !mat_slots.is_empty() && mat_slots.len() != indices.len() {
        return Err(RezeError::geom("mat_slots len != indices len"));
    }
    let has_skin = !joints.is_empty() || !weights.is_empty();
    if has_skin && (joints.len() != positions.len() || weights.len() != positions.len()) {
        return Err(RezeError::geom("joints/weights len != positions len"));
    }
    for (i, p) in positions.iter().enumerate() {
        if !p.iter().all(|v| v.is_finite()) {
            return Err(RezeError::geom(format!("non-finite position at vertex {i}")));
        }
    }
    for (i, n) in normals.iter().enumerate() {
        if !n.iter().all(|v| v.is_finite()) {
            return Err(RezeError::geom(format!("non-finite normal at vertex {i}")));
        }
    }
    if indices.len() >= (1usize << 30) {
        return Err(RezeError::geom("triangle count exceeds UV unwrapper index limit"));
    }
    for (ti, tri) in indices.iter().enumerate() {
        for &vi in tri {
            if vi as usize >= positions.len() {
                return Err(RezeError::geom(format!(
                    "triangle {ti} index {vi} out of bounds ({})",
                    positions.len()
                )));
            }
        }
    }

    if indices.is_empty() || positions.is_empty() {
        return Ok(Unwrapped {
            positions: positions.to_vec(),
            normals: normals.to_vec(),
            indices: indices.to_vec(),
            uvs: vec![[0.0, 0.0]; positions.len()],
            mat_slots: mat_slots.to_vec(),
            joints: joints.to_vec(),
            weights: weights.to_vec(),
            seams: Vec::new(),
            stats: UvChartStats {
                chart_count: 0,
                coverage: 0.0,
                padding_px: cfg.padding_px.max(4),
                min_density_px_per_m: 0.0,
                median_density_px_per_m: 0.0,
                overlap_detected: false,
            },
        });
    }

    // 1. Compute bounds & weld vertices for topological adjacency (in f64 to avoid huge-coord overflow)
    let mut bmin = DVec3::splat(f64::INFINITY);
    let mut bmax = DVec3::splat(f64::NEG_INFINITY);
    for p in positions {
        let v = DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64);
        bmin = bmin.min(v);
        bmax = bmax.max(v);
    }
    let diag = (bmax - bmin).length().max(1e-4);
    let inv_eps = (1e5 / diag).clamp(1e-10, 1e6);

    let mut q_to_wv: FastHashMap<QuantPos, usize> =
        HashMap::with_capacity_and_hasher(positions.len(), BuildHasherDefault::default());
    let mut vert_to_wv: Vec<usize> = Vec::with_capacity(positions.len());
    let mut next_wv = 0usize;
    for &p in positions {
        let qp = quant_pos(p, bmin, inv_eps);
        let wv = *q_to_wv.entry(qp).or_insert_with(|| {
            let id = next_wv;
            next_wv += 1;
            id
        });
        vert_to_wv.push(wv);
    }

    // 2. Per-triangle face normals & areas + flat sorted edge adjacency (zero per-edge Vec allocs)
    let num_tris = indices.len();
    let mut tri_area_n: Vec<DVec3> = Vec::with_capacity(num_tris);
    let mut tri_unit_n: Vec<DVec3> = Vec::with_capacity(num_tris);
    let mut tri_area = Vec::with_capacity(num_tris);
    let mut tri_degen = vec![false; num_tris];
    let mut any_degen = false;
    let mut half_edges: Vec<(u64, u32)> = Vec::with_capacity(num_tris * 3);

    for (ti, tri) in indices.iter().enumerate() {
        let pa = positions[tri[0] as usize];
        let pb = positions[tri[1] as usize];
        let pc = positions[tri[2] as usize];
        let a = DVec3::new(pa[0] as f64, pa[1] as f64, pa[2] as f64);
        let b = DVec3::new(pb[0] as f64, pb[1] as f64, pb[2] as f64);
        let c = DVec3::new(pc[0] as f64, pc[1] as f64, pc[2] as f64);
        let cross = (b - a).cross(c - a);
        let len = cross.length();
        if !len.is_finite() || len < 1e-10 {
            tri_area_n.push(DVec3::Y * 1e-10);
            tri_unit_n.push(DVec3::Y);
            tri_area.push(0.0);
            tri_degen[ti] = true;
            any_degen = true;
        } else {
            tri_area_n.push(cross);
            tri_unit_n.push(cross / len);
            tri_area.push(0.5 * len);
        }

        let wvs = [
            vert_to_wv[tri[0] as usize],
            vert_to_wv[tri[1] as usize],
            vert_to_wv[tri[2] as usize],
        ];
        for k in 0..3 {
            let u = wvs[k];
            let v = wvs[(k + 1) % 3];
            if u != v {
                let (lo, hi) = ordered_edge(u, v);
                let key = ((lo as u64) << 32) | (hi as u64);
                half_edges.push((key, ((ti as u32) << 2) | (k as u32)));
            }
        }
    }

    // Build manifold adjacency list (strictly 2 non-degenerate tris sharing an edge)
    half_edges.sort_unstable_by_key(|e| e.0);
    let mut tri_adj: Vec<[Option<usize>; 3]> = vec![[None; 3]; num_tris];
    let mut ei = 0usize;
    while ei < half_edges.len() {
        let key = half_edges[ei].0;
        let mut ej = ei + 1;
        while ej < half_edges.len() && half_edges[ej].0 == key {
            ej += 1;
        }
        if ej - ei == 2 {
            let p0 = half_edges[ei].1;
            let p1 = half_edges[ei + 1].1;
            let ti0 = (p0 >> 2) as usize;
            let k0 = (p0 & 3) as usize;
            let ti1 = (p1 >> 2) as usize;
            let k1 = (p1 & 3) as usize;
            if !tri_degen[ti0] && !tri_degen[ti1] {
                tri_adj[ti0][k0] = Some(ti1);
                tri_adj[ti1][k1] = Some(ti0);
            }
        }
        ei = ej;
    }

    // 3. Angle-clustered planar chart segmentation
    let angle_deg = (cfg.angle_threshold_deg as f64).clamp(15.0, 85.0);
    let cos_adj = angle_deg.to_radians().cos();
    let cone_deg = (angle_deg * 1.35).clamp(angle_deg, 89.0);
    let cos_cone = cone_deg.to_radians().cos();

    let half_face = |ti: usize| halve.marked && mat_slots.get(ti).is_some_and(|s| s & HALF_SLOT != 0);
    let mut tri_chart = vec![usize::MAX; num_tris];
    // Reserve only a fully verified sweep wall. Caps still use ordinary planar charts.
    let mut charts = if any_degen {
        Vec::new()
    } else {
        strips::project(positions, indices, &vert_to_wv, next_wv, &tri_unit_n, &tri_adj)
            .unwrap_or_default()
    };
    for wall in &charts {
        for &ti in &wall.tri_indices {
            tri_chart[ti] = usize::MAX - 1;
        }
    }
    let mut charts_tris: Vec<Vec<usize>> = Vec::new();
    let mut queue = VecDeque::new();

    for seed in 0..num_tris {
        if tri_degen[seed] || tri_chart[seed] != usize::MAX {
            continue;
        }
        let cid = charts_tris.len();
        tri_chart[seed] = cid;
        let n_seed = tri_unit_n[seed];
        let mut mean_n = tri_area_n[seed];
        let mut members = vec![seed];
        queue.push_back(seed);

        while let Some(cur) = queue.pop_front() {
            let n_cur = tri_unit_n[cur];
            let n_mean_unit = mean_n.normalize_or_zero();
            for &nb_opt in &tri_adj[cur] {
                let Some(nb) = nb_opt else { continue };
                if tri_chart[nb] != usize::MAX || half_face(nb) != half_face(seed) {
                    continue;
                }
                let n_nb = tri_unit_n[nb];
                if n_cur.dot(n_nb) >= cos_adj
                    && n_seed.dot(n_nb) >= cos_cone
                    && n_mean_unit.dot(n_nb) >= cos_cone
                {
                    tri_chart[nb] = cid;
                    mean_n += tri_area_n[nb];
                    members.push(nb);
                    queue.push_back(nb);
                }
            }
        }
        charts_tris.push(members);
    }

    // Guard against normal drift within a chart: split out any non-degenerate triangles
    // whose normal faces <= cos(85 deg) relative to the chart's final area-weighted normal,
    // preventing inverted/folded 2D UV triangles inside the same chart.
    let min_proj_dot = 85.0_f64.to_radians().cos();
    let mut split_needed = false;
    for members in &charts_tris {
        let mut sum_n = DVec3::ZERO;
        for &ti in members {
            if !tri_degen[ti] {
                sum_n += tri_area_n[ti];
            }
        }
        let n_unit = sum_n.normalize_or_zero();
        if n_unit.length_squared() > 0.5 {
            for &ti in members {
                if !tri_degen[ti] && tri_unit_n[ti].dot(n_unit) < min_proj_dot {
                    tri_chart[ti] = usize::MAX;
                    split_needed = true;
                }
            }
        }
    }
    if split_needed {
        for members in &mut charts_tris {
            members.retain(|&ti| tri_chart[ti] != usize::MAX);
        }
        charts_tris.retain(|m| !m.is_empty());
        for (cid, members) in charts_tris.iter().enumerate() {
            for &ti in members {
                tri_chart[ti] = cid;
            }
        }
        for seed in 0..num_tris {
            if tri_degen[seed] || tri_chart[seed] != usize::MAX {
                continue;
            }
            let cid = charts_tris.len();
            tri_chart[seed] = cid;
            let n_seed = tri_unit_n[seed];
            let mut mean_n = tri_area_n[seed];
            let mut members = vec![seed];
            queue.push_back(seed);
            while let Some(cur) = queue.pop_front() {
                let n_cur = tri_unit_n[cur];
                let n_mean_unit = mean_n.normalize_or_zero();
                for &nb_opt in &tri_adj[cur] {
                    let Some(nb) = nb_opt else { continue };
                    if tri_chart[nb] != usize::MAX || half_face(nb) != half_face(seed) {
                        continue;
                    }
                    let n_nb = tri_unit_n[nb];
                    if n_cur.dot(n_nb) >= cos_adj
                        && n_seed.dot(n_nb) >= min_proj_dot.max(cos_cone)
                        && n_mean_unit.dot(n_nb) >= min_proj_dot.max(cos_cone)
                    {
                        tri_chart[nb] = cid;
                        mean_n += tri_area_n[nb];
                        members.push(nb);
                        queue.push_back(nb);
                    }
                }
            }
            charts_tris.push(members);
        }
    }

    // Attach degenerate triangles lazily only when degenerate triangles exist
    if any_degen {
        let mut wv_tris: Vec<Vec<usize>> = vec![Vec::new(); next_wv];
        for (ti, tri) in indices.iter().enumerate() {
            for &vi in tri {
                wv_tris[vert_to_wv[vi as usize]].push(ti);
            }
        }
        for ti in 0..num_tris {
            if tri_chart[ti] != usize::MAX {
                continue;
            }
            let mut assigned = None;
            for &vi in &indices[ti] {
                let wv = vert_to_wv[vi as usize];
                for &nb in &wv_tris[wv] {
                    if tri_chart[nb] != usize::MAX {
                        assigned = Some(tri_chart[nb]);
                        break;
                    }
                }
                if assigned.is_some() {
                    break;
                }
            }
            if let Some(cid) = assigned {
                tri_chart[ti] = cid;
                charts_tris[cid].push(ti);
            } else {
                let cid = charts_tris.len();
                tri_chart[ti] = cid;
                charts_tris.push(vec![ti]);
            }
        }
    }

    // 4. Project each chart to 2D via area-weighted normal + tightest bounding rectangle
    charts.reserve(charts_tris.len());
    let mut vert_stamp = vec![u32::MAX; positions.len()];
    let mut vert_local = vec![0u32; positions.len()];
    let mut pts_2d_scratch: Vec<[f64; 2]> = Vec::new();
    for (chart_idx, mut tri_list) in charts_tris.into_iter().enumerate() {
        let stamp = chart_idx as u32;
        tri_list.sort_unstable();
        let mut sum_n = DVec3::ZERO;
        let mut world_area = 0.0f64;
        let mut orig_verts = Vec::new();
        let mut local_tris = Vec::with_capacity(tri_list.len());

        for &ti in &tri_list {
            if !tri_degen[ti] {
                sum_n += tri_area_n[ti];
                world_area += tri_area[ti];
            }
            let tri = indices[ti];
            let mut ltri = [0u32; 3];
            for m in 0..3 {
                let vi = tri[m];
                let vu = vi as usize;
                if vert_stamp[vu] != stamp {
                    vert_stamp[vu] = stamp;
                    let local_i = orig_verts.len() as u32;
                    vert_local[vu] = local_i;
                    orig_verts.push(vi);
                    ltri[m] = local_i;
                } else {
                    ltri[m] = vert_local[vu];
                }
            }
            local_tris.push(ltri);
        }

        let n_unit = if sum_n.length_squared() > 1e-12 {
            sum_n.normalize()
        } else {
            DVec3::Y
        };
        let ref_axis = if n_unit.x.abs() < 0.8 { DVec3::X } else { DVec3::Y };
        let u_axis = ref_axis.cross(n_unit).normalize();
        let v_axis = n_unit.cross(u_axis).normalize();

        pts_2d_scratch.clear();
        pts_2d_scratch.reserve(orig_verts.len());
        for &vi in &orig_verts {
            let pa = positions[vi as usize];
            let p = DVec3::new(pa[0] as f64, pa[1] as f64, pa[2] as f64);
            pts_2d_scratch.push([p.dot(u_axis), p.dot(v_axis)]);
        }

        let ang = find_optimal_2d_angle(&pts_2d_scratch);
        let (sin_a, cos_a) = ang.sin_cos();
        let mut rot_pts = Vec::with_capacity(pts_2d_scratch.len());
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;

        for p in &pts_2d_scratch {
            let rx = cos_a * p[0] + sin_a * p[1];
            let ry = -sin_a * p[0] + cos_a * p[1];
            min_x = min_x.min(rx);
            max_x = max_x.max(rx);
            min_y = min_y.min(ry);
            max_y = max_y.max(ry);
            rot_pts.push([rx, ry]);
        }

        let mut w_m = (max_x - min_x).max(1e-6);
        let mut h_m = (max_y - min_y).max(1e-6);
        for p in &mut rot_pts {
            p[0] -= min_x;
            p[1] -= min_y;
        }
        // Grain recipes (brushed metal, etc.) run along u. A strip-shaped chart must lie along
        // u too, or the grain crosses the part. A quarter turn, so the chart is not mirrored.
        if h_m > w_m * STRIP_ASPECT {
            for p in &mut rot_pts {
                *p = [p[1], w_m - p[0]];
            }
            std::mem::swap(&mut w_m, &mut h_m);
        }

        charts.push(ChartProjection {
            follow_u: false,
            half: false,
            tri_indices: tri_list,
            local_tris,
            orig_verts,
            local_uv_m: rot_pts,
            width_m: w_m,
            height_m: h_m,
            world_area_m2: world_area,
        });
    }

    for c in &mut charts {
        c.half = !c.tri_indices.is_empty() && c.tri_indices.iter().all(|&ti| half_face(ti));
    }
    let tex_size = cfg.tex_size.max(32);
    let mut mesh = spare::Mesh {
        positions: positions.into(),
        normals: normals.into(),
        indices: indices.into(),
        slots: mat_slots.into(),
        welded: vert_to_wv,
        next_welded: next_wv,
        seam: Default::default(),
    };
    let packed = spread(&mut mesh, &mut charts, tex_size, cfg.padding_px, halve, may_cut && !any_degen);
    let Packed { scale: final_scale, boxes: placed_boxes, pad: final_pad, active_pad, shaped } = packed;
    let (positions, normals, indices) = (&mesh.positions[..], &mesh.normals[..], &mesh.indices[..]);
    let num_tris = indices.len();

    // 6. Emit split vertices & packed UVs (pre-sized buffers)
    let total_out_verts: usize = charts.iter().map(|c| c.orig_verts.len()).sum();
    let mut out_positions = Vec::with_capacity(total_out_verts);
    let mut out_normals = Vec::with_capacity(total_out_verts);
    let mut out_uvs = Vec::with_capacity(total_out_verts);
    let mut out_joints = Vec::with_capacity(if has_skin { total_out_verts } else { 0 });
    let mut out_weights = Vec::with_capacity(if has_skin { total_out_verts } else { 0 });
    let mut out_indices = vec![[0u32; 3]; num_tris];
    let mut out_mat_slots = if mesh.slots.is_empty() {
        vec![0; num_tris]
    } else {
        mesh.slots.to_vec()
    };
    // what bakes into these islands has to know their texels are larger
    if charts.iter().any(|c| c.half) {
        out_mat_slots.iter_mut().for_each(|s| *s &= !HALF_SLOT);
        for &ti in charts.iter().filter(|c| c.half).flat_map(|c| &c.tri_indices) {
            out_mat_slots[ti] |= HALF_SLOT;
        }
    }
    let mut seams: std::collections::BTreeMap<u32, Vec<u32>> = Default::default();

    let tex_f = tex_size as f64;
    let pad_f = final_pad as f64;
    let margin_uv = (pad_f / tex_f).clamp(0.0, 0.45);

    for (ci, c) in charts.iter().enumerate() {
        let base_v = out_positions.len() as u32;
        let pb = placed_boxes[ci];

        let final_scale = final_scale * if c.half { HALF } else { 1.0 };
        // If chart is sub-pixel degenerate (< 1px), map its local coords inside [0, 1] px span
        let sx = if c.width_m * final_scale < 1e-6 {
            0.0
        } else {
            final_scale
        };
        let sy = if c.height_m * final_scale < 1e-6 {
            0.0
        } else {
            final_scale
        };

        for (li, &vi) in c.orig_verts.iter().enumerate() {
            let p = positions[vi as usize];
            let n = normals[vi as usize];
            if mesh.seam.contains(&vi) {
                seams.entry(vi).or_default().push(out_positions.len() as u32);
            }
            out_positions.push([norm_f32(p[0]), norm_f32(p[1]), norm_f32(p[2])]);
            out_normals.push([norm_f32(n[0]), norm_f32(n[1]), norm_f32(n[2])]);
            if has_skin {
                out_joints.push(joints[vi as usize]);
                out_weights.push(weights[vi as usize]);
            }
            // a shaped place already scales what it is given
            let lxy = c.local_uv_m[li];
            let lxy = if c.half && shaped.is_some() { lxy.map(|x| x * HALF) } else { lxy };
            let (u, v) = if let Some((_, places)) = &shaped {
                let q = places[ci].apply(Vec2::new(lxy[0] as f32, lxy[1] as f32));
                let span = 1.0 - 2.0 * margin_uv;
                ((margin_uv + q.x as f64 * span) as f32, (margin_uv + q.y as f64 * span) as f32)
            } else {
                let px_x = pb.x + pad_f + (lxy[0] * sx).min(pb.rw);
                let px_y = pb.y + pad_f + (lxy[1] * sy).min(pb.rh);
                (
                    (px_x / tex_f).clamp(margin_uv, 1.0 - margin_uv) as f32,
                    (px_y / tex_f).clamp(margin_uv, 1.0 - margin_uv) as f32,
                )
            };
            out_uvs.push([norm_f32(u), norm_f32(v)]);
        }

        for (&ti, &lt) in c.tri_indices.iter().zip(c.local_tris.iter()) {
            out_indices[ti] = [base_v + lt[0], base_v + lt[1], base_v + lt[2]];
        }
    }

    // 7. Compute deterministic UvChartStats
    let mut uv_tri_area_px2_total = 0.0f64;
    let mut densities: Vec<f32> = Vec::with_capacity(charts.len());
    for c in &charts {
        let mut uv_area_uv2 = 0.0f64;
        for &ti in &c.tri_indices {
            let tri = out_indices[ti];
            let a = Vec2::from_array(out_uvs[tri[0] as usize]);
            let b = Vec2::from_array(out_uvs[tri[1] as usize]);
            let d = Vec2::from_array(out_uvs[tri[2] as usize]);
            let area2 = ((b - a).perp_dot(d - a)).abs() as f64;
            uv_area_uv2 += 0.5 * area2;
        }
        uv_tri_area_px2_total += uv_area_uv2;
        if c.world_area_m2 > 1e-10 {
            let px_area = uv_area_uv2 * tex_f * tex_f;
            let dens = (px_area / c.world_area_m2).sqrt() as f32;
            if dens.is_finite() {
                densities.push(dens);
            }
        } else {
            densities.push((final_scale * if c.half { HALF } else { 1.0 }) as f32);
        }
    }
    densities.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let min_density = densities.first().copied().unwrap_or(final_scale as f32);
    let median_density = if densities.is_empty() {
        final_scale as f32
    } else {
        densities[densities.len() / 2]
    };

    // Check box disjointness via O(N log N) sweep-and-prune on x0
    let mut overlap_detected = false;
    // Shaped islands may share a box; the packer never gives a cell to two of them.
    let mut box_bounds: Vec<(f64, f64, f64, f64)> = placed_boxes
        .iter()
        .take(if shaped.is_some() { 0 } else { usize::MAX })
        .map(|b| {
            let x0 = b.x + pad_f;
            let y0 = b.y + pad_f;
            (x0, x0 + b.rw, y0, y0 + b.rh)
        })
        .collect();
    box_bounds.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    'chk: for i in 0..box_bounds.len() {
        let (ax0, ax1, ay0, ay1) = box_bounds[i];
        let x_limit = ax1 - 1e-6;
        for j in (i + 1)..box_bounds.len() {
            let (bx0, bx1, by0, by1) = box_bounds[j];
            if bx0 >= x_limit {
                break;
            }
            if ax0 < bx1 - 1e-6 && ay0 < by1 - 1e-6 && ay1 > by0 + 1e-6 {
                overlap_detected = true;
                break 'chk;
            }
        }
    }

    let stats = UvChartStats {
        chart_count: charts.len(),
        coverage: uv_tri_area_px2_total.clamp(0.0, 1.0) as f32,
        padding_px: active_pad,
        min_density_px_per_m: min_density,
        median_density_px_per_m: median_density,
        overlap_detected,
    };

    Ok(Unwrapped {
        positions: out_positions,
        normals: out_normals,
        indices: out_indices,
        uvs: out_uvs,
        mat_slots: out_mat_slots,
        joints: out_joints,
        weights: out_weights,
        stats,
        seams: seams.into_values().filter(|g| g.len() > 1).collect(),
    })
}

/// The density of a half island against the rest.
const HALF: f64 = 0.5;
/// A layout must gain this much in scale to take the place of the plain one.
const PAYS: f64 = 1.02;
/// One round of cuts must gain this much.
const CUT_PAYS: f64 = 1.12;

struct Packed {
    /// Pixels per metre of a full island.
    scale: f64,
    boxes: Vec<PlacedBox>,
    pad: u32,
    active_pad: u32,
    shaped: Option<(f64, Vec<shape_pack::Place>)>,
}

/// The layout of the islands: the plain one, or one with half islands and cuts where that gives the
/// full islands more pixels per metre.
fn spread(
    mesh: &mut spare::Mesh,
    charts: &mut Vec<ChartProjection>,
    tex_size: u32,
    padding_px: u32,
    halve: Halve,
    may_cut: bool,
) -> Packed {
    let marked: Vec<bool> = charts.iter().map(|c| c.half).collect();
    charts.iter_mut().for_each(|c| c.half = false);
    let plain = pack_charts(charts, tex_size, padding_px);
    // the fallback grid gives each island its own scale: leave it alone
    if plain.pad == 0 {
        return plain;
    }
    let extent = |c: &ChartProjection| c.width_m.max(c.height_m) * if c.half { HALF } else { 1.0 };
    let spans = |charts: &[ChartProjection], p: &Packed| {
        charts.iter().filter(|c| spare::strip(c)).map(extent).fold(0.0, f64::max) * p.scale >= 0.85 * (tex_size - 2 * p.pad) as f64
    };
    if !halve.hidden && !halve.marked && !(may_cut && spans(charts, &plain)) {
        return plain;
    }
    let walls = (halve.hidden || may_cut).then(|| spare::Walls::new(&mesh.positions, &mesh.indices));
    let (was_mesh, was_charts) = (mesh.clone(), charts.clone());
    let unseen = match &walls {
        Some(w) if halve.hidden => spare::hidden_islands(mesh, w, charts),
        _ => vec![false; charts.len()],
    };
    for (c, (m, u)) in charts.iter_mut().zip(marked.iter().zip(unseen)) {
        c.half = *m || u;
    }
    let halved = charts.iter().any(|c| c.half) && !charts.iter().all(|c| c.half);
    if !halved {
        charts.iter_mut().for_each(|c| c.half = false);
    }
    let mut best = if halved {
        pack_charts(charts, tex_size, padding_px)
    } else {
        pack_charts(&was_charts, tex_size, padding_px)
    };
    if let Some(walls) = walls.as_ref().filter(|_| may_cut) {
        for _ in 0..3 {
            if best.pad == 0 || !spans(charts, &best) {
                break;
            }
            let (kept_mesh, kept_charts) = (mesh.clone(), charts.clone());
            let next = spare::cut_long(mesh, walls, charts).then(|| pack_charts(charts, tex_size, padding_px));
            match next {
                Some(p) if p.scale >= best.scale * CUT_PAYS => best = p,
                _ => {
                    (*mesh, *charts) = (kept_mesh, kept_charts);
                    break;
                }
            }
        }
    }
    if best.pad > 0 && best.scale >= plain.scale * PAYS {
        return best;
    }
    (*mesh, *charts) = (was_mesh, was_charts);
    charts.iter_mut().for_each(|c| c.half = false);
    plain
}

/// Packs the islands as they are, a half one at half its size.
fn pack_charts(charts: &[ChartProjection], tex_size: u32, padding_px: u32) -> Packed {
    let small: Vec<ChartProjection>;
    let charts = if charts.iter().any(|c| c.half) {
        small = charts
            .iter()
            .map(|c| {
                let mut c = c.clone();
                if c.half {
                    c.local_uv_m.iter_mut().for_each(|p| *p = p.map(|x| x * HALF));
                    c.width_m *= HALF;
                    c.height_m *= HALF;
                }
                c
            })
            .collect();
        &small[..]
    } else {
        charts
    };
    // 5. Gutter-padded Skyline Bottom-Left Atlas Packing
    // Padding: 8 px for each 2048 px of the longer side, at least 4 px
    let min_intake_pad = ((tex_size as u64 * 8).div_ceil(2048) as u32).max(4);
    let req_pad_px = padding_px.max(min_intake_pad);
    let mut active_pad = req_pad_px;

    let mut total_box_area_m2 = 0.0f64;
    let mut max_extent_m = 1e-6f64;
    for c in charts {
        total_box_area_m2 += c.width_m * c.height_m;
        max_extent_m = max_extent_m.max(c.width_m).max(c.height_m);
    }

    let mut chosen_pack: Option<(f64, Vec<PlacedBox>, u32)> = None;
    let mut scratch = PackScratch::with_capacity(charts.len());
    let candidate_pads = [active_pad, active_pad.min(4), 2, 1];
    'pad_loop: for &cand_pad in &candidate_pads {
        if cand_pad.saturating_mul(2) >= tex_size {
            continue;
        }
        let usable = (tex_size - 2 * cand_pad) as f64;
        let hi_area = ((tex_size as f64 * tex_size as f64) / total_box_area_m2.max(1e-12)).sqrt();
        let hi_dim = usable / max_extent_m;
        let mut s_hi = hi_area.min(hi_dim) * 1.05;
        let mut s_lo = 0.0f64;

        // Verify minimal scale = 0 fits at this padding
        if !skyline_pack_core(charts, tex_size as i32, cand_pad as i32, 0.0, &mut scratch, None) {
            continue;
        }
        // Tighten upper bound if needed
        while s_hi < 1e7
            && skyline_pack_core(charts, tex_size as i32, cand_pad as i32, s_hi, &mut scratch, None)
        {
            s_lo = s_hi;
            s_hi *= 1.5;
        }
        for _ in 0..26 {
            let mid = 0.5 * (s_lo + s_hi);
            if skyline_pack_core(charts, tex_size as i32, cand_pad as i32, mid, &mut scratch, None)
            {
                s_lo = mid;
            } else {
                s_hi = mid;
            }
        }
        let mut placed = Vec::with_capacity(charts.len());
        if skyline_pack_core(
            &charts,
            tex_size as i32,
            cand_pad as i32,
            s_lo,
            &mut scratch,
            Some(&mut placed),
        ) {
            active_pad = cand_pad;
            chosen_pack = Some((s_lo, placed, cand_pad));
            break 'pad_loop;
        }
    }

    // Extreme fallback: grid cells if thousands of tiny charts exceed tex_size at 1px padding
    let (final_scale, placed_boxes, final_pad) = if let Some(ok) = chosen_pack {
        ok
    } else {
        let cols = (charts.len() as f64).sqrt().ceil().max(1.0) as usize;
        let rows = charts.len().div_ceil(cols).max(1);
        let cell_w = tex_size as f64 / cols as f64;
        let cell_h = tex_size as f64 / rows as f64;
        let inner_w = cell_w * 0.78;
        let inner_h = cell_h * 0.78;
        let gutter_x = 0.5 * (cell_w - inner_w);
        let gutter_y = 0.5 * (cell_h - inner_h);
        let mut boxes = Vec::with_capacity(charts.len());
        let mut min_s = f64::INFINITY;
        for (i, c) in charts.iter().enumerate() {
            let s = (inner_w / c.width_m).min(inner_h / c.height_m);
            min_s = min_s.min(s);
            let col = i % cols;
            let row = i / cols;
            boxes.push(PlacedBox {
                x: col as f64 * cell_w + gutter_x,
                y: row as f64 * cell_h + gutter_y,
                rw: c.width_m * s,
                rh: c.height_m * s,
            });
        }
        (min_s.max(1e-12), boxes, 0)
    };

    // Real outlines instead of boxes, when there are few enough islands: kept only when it
    // gives more texels than the skyline did at the same gap.
    let shaped = if charts.len() <= SHAPE_PACK_MAX && final_pad > 0 {
        shape_layout(charts, tex_size, final_pad).filter(|s| s.0 > final_scale)
    } else {
        None
    };

    let shaped_scale = shaped.as_ref().map(|s| s.0);
    Packed { scale: shaped_scale.unwrap_or(final_scale), boxes: placed_boxes, pad: final_pad, active_pad, shaped }
}

/// Above this the outlines cost more time than they are worth.
const SHAPE_PACK_MAX: usize = 4000;

/// Scale in pixels per metre and one place per chart, islands `2 * pad` pixels apart.
fn shape_layout(charts: &[ChartProjection], tex_size: u32, pad: u32) -> Option<(f64, Vec<shape_pack::Place>)> {
    let span = 1.0 - 2.0 * pad as f64 / tex_size as f64;
    let tris: Vec<Vec<[Vec2; 3]>> = charts
        .iter()
        .map(|c| {
            let at = |i: u32| {
                let p = c.local_uv_m[i as usize];
                Vec2::new(p[0] as f32, p[1] as f32)
            };
            c.local_tris.iter().map(|t| [at(t[0]), at(t[1]), at(t[2])]).collect()
        })
        .collect();
    let along_u: Vec<bool> = charts.iter().map(|c| c.follow_u || c.width_m > c.height_m * STRIP_ASPECT).collect();
    let options = shape_pack::Options {
        turn: shape_pack::Turn::Cardinal,
        margin: (2.0 * pad as f64 / tex_size as f64 / span) as f32,
        // finer grids gain a little coverage and cost many times the time
        cells: if charts.len() <= 1500 { 768 } else { 512 },
        ..Default::default()
    };
    let places = shape_pack::pack(&tris, &along_u, &options);
    let scale = places.first()?.scale as f64 * span * tex_size as f64;
    (scale.is_finite() && scale > 0.0).then_some((scale, places))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_cube() -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[u32; 3]>) {
        // 24 split vertices or 8 shared vertices — test 8 shared vertices!
        let pos = vec![
            [-0.5, -0.5, -0.5],
            [0.5, -0.5, -0.5],
            [0.5, 0.5, -0.5],
            [-0.5, 0.5, -0.5],
            [-0.5, -0.5, 0.5],
            [0.5, -0.5, 0.5],
            [0.5, 0.5, 0.5],
            [-0.5, 0.5, 0.5],
        ];
        let nrm: Vec<[f32; 3]> = pos
            .iter()
            .map(|p| glam::Vec3::from_array(*p).normalize().to_array())
            .collect();
        let idx = vec![
            [0, 3, 2],
            [0, 2, 1], // -Z
            [4, 5, 6],
            [4, 6, 7], // +Z
            [0, 1, 5],
            [0, 5, 4], // -Y
            [2, 3, 7],
            [2, 7, 6], // +Y
            [0, 4, 7],
            [0, 7, 3], // -X
            [1, 2, 6],
            [1, 6, 5], // +X
        ];
        (pos, nrm, idx)
    }

    #[test]
    fn cube_segments_into_6_charts_with_gutter_padding_and_no_overlap() {
        let (pos, nrm, idx) = make_cube();
        let mat_slots = vec![2u16; idx.len()];
        let joints: Vec<[u16; 4]> = (0..pos.len()).map(|i| [i as u16, 0, 0, 0]).collect();
        let weights = vec![[1.0f32, 0.0, 0.0, 0.0]; pos.len()];

        let cfg = UvUnwrapConfig {
            angle_threshold_deg: 45.0,
            tex_size: 1024,
            padding_px: 4,
            target_texels_per_m: None,
        };
        let (op, on, oi, ouv, oms, oj, ow, stats) =
            unwrap_and_pack_mesh(&pos, &nrm, &idx, &mat_slots, &joints, &weights, &cfg).unwrap();

        assert_eq!(stats.chart_count, 6);
        assert!(!stats.overlap_detected);
        assert!(stats.padding_px >= 4);
        assert!(stats.coverage > 0.4, "coverage={}", stats.coverage);
        assert_eq!(oi.len(), idx.len());
        assert_eq!(oms, mat_slots);
        assert_eq!(op.len(), 24); // 6 faces * 4 corners
        assert_eq!(on.len(), 24);
        assert_eq!(ouv.len(), 24);
        assert_eq!(oj.len(), 24);
        assert_eq!(ow.len(), 24);

        let margin = 4.0 / 1024.0 - 1e-6;
        for uv in &ouv {
            assert!(uv[0] >= margin && uv[0] <= 1.0 - margin);
            assert!(uv[1] >= margin && uv[1] <= 1.0 - margin);
        }

        // Deterministic repeat
        let res2 = unwrap_and_pack_mesh(&pos, &nrm, &idx, &mat_slots, &joints, &weights, &cfg).unwrap();
        assert_eq!(ouv, res2.3);
    }

    #[test]
    fn guards_degenerate_triangles_and_non_manifold_edges() {
        // Two valid triangles + 1 zero-area triangle + non-manifold 3-way edge
        let pos = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, -1.0, 0.0],
            [0.5, 0.0, 0.0], // collinear on edge 0-1
        ];
        let nrm = vec![[0.0, 0.0, 1.0]; 6];
        let idx = vec![
            [0, 1, 2],
            [0, 1, 3],
            [0, 1, 4], // 3 triangles sharing edge (0, 1) -> non-manifold!
            [0, 1, 5], // degenerate zero-area triangle!
        ];
        let cfg = UvUnwrapConfig::default();
        let (_op, _on, _oi, ouv, _oms, _oj, _ow, stats) =
            unwrap_and_pack_mesh(&pos, &nrm, &idx, &[], &[], &[], &cfg).unwrap();
        assert!(!stats.overlap_detected);
        for uv in &ouv {
            assert!(uv[0].is_finite() && uv[1].is_finite());
        }
    }

    #[test]
    fn rejects_non_finite_normals_and_positions() {
        let pos = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let bad_nrm = vec![[0.0, 0.0, 1.0], [f32::NAN, 0.0, 1.0], [0.0, 0.0, 1.0]];
        let idx = vec![[0, 1, 2]];
        let cfg = UvUnwrapConfig::default();
        let err = unwrap_and_pack_mesh(&pos, &bad_nrm, &idx, &[], &[], &[], &cfg).unwrap_err();
        assert!(err.message.contains("non-finite normal"), "got: {}", err.message);
    }
}
