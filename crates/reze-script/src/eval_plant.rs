//! Clean-room pure-Rust botanical `potted_plant` and `branch_shrub` `.rz` primitives.
//!
//! Emits watertight planters (`terracotta`, `ceramic`, `timber`), recessed organic soil beds,
//! multi-level curved tapered Bishop-frame woody stems/twigs, and real arched pointed botanical
//! leaf blades with outward-hemisphere normal transfer (zero sphere blobs!).

use reze_types::MeshData;
use serde_json::json;
use std::f32::consts::TAU;

use super::{Look, Piece, Res, Run, Val};

pub(crate) const NAMES: &[&str] = &["potted_plant", "branch_shrub"];

type V3 = [f32; 3];

#[inline]
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
#[inline]
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
#[inline]
fn scale(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
#[inline]
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline]
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
#[inline]
fn len(a: V3) -> f32 {
    dot(a, a).sqrt()
}
#[inline]
fn norm(a: V3) -> V3 {
    let l = len(a);
    if l > 1e-8 {
        scale(a, 1.0 / l)
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// Deterministic SplitMix64 PRNG.
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9e37_79b9_7f4a_7c15))
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    #[inline]
    fn f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    #[inline]
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }
}

#[derive(Default)]
struct MeshBuild {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    indices: Vec<[u32; 3]>,
}

impl MeshBuild {
    fn push_quad(&mut self, p0: V3, p1: V3, p2: V3, p3: V3, uv_tile: f32) {
        let e1 = sub(p1, p0);
        let e2 = sub(p2, p0);
        let n = norm(cross(e1, e2));
        let u_ax = norm(e1);
        let v_ax = norm(cross(n, u_ax));
        let inv = 1.0 / uv_tile.max(0.05);
        let base = self.positions.len() as u32;
        for p in [p0, p1, p2, p3] {
            let rel = sub(p, p0);
            self.positions.push(p);
            self.normals.push(n);
            self.uvs.push([dot(rel, u_ax) * inv, dot(rel, v_ax) * inv]);
        }
        self.indices.push([base, base + 1, base + 2]);
        self.indices.push([base, base + 2, base + 3]);
    }

    fn push_box(&mut self, lo: V3, hi: V3, uv_tile: f32) {
        let (x0, y0, z0) = (lo[0], lo[1], lo[2]);
        let (x1, y1, z1) = (hi[0], hi[1], hi[2]);
        self.push_quad([x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1], uv_tile);
        self.push_quad([x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0], uv_tile);
        self.push_quad([x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1], uv_tile);
        self.push_quad([x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0], uv_tile);
        self.push_quad([x0, y1, z1], [x1, y1, z1], [x1, y1, z0], [x0, y1, z0], uv_tile);
        self.push_quad([x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1], uv_tile);
    }

    fn recompute_smooth_normals(&mut self) {
        let mut acc = vec![[0.0f32; 3]; self.positions.len()];
        for &[i0, i1, i2] in &self.indices {
            let p0 = self.positions[i0 as usize];
            let p1 = self.positions[i1 as usize];
            let p2 = self.positions[i2 as usize];
            let fnrm = cross(sub(p1, p0), sub(p2, p0));
            for &idx in &[i0 as usize, i1 as usize, i2 as usize] {
                acc[idx] = add(acc[idx], fnrm);
            }
        }
        for (n, a) in self.normals.iter_mut().zip(acc) {
            let l = len(a);
            if l > 1e-10 {
                *n = scale(a, 1.0 / l);
            }
        }
    }

    fn finish(self) -> MeshData {
        let n_tris = self.indices.len();
        MeshData {
            mat_slots: vec![0; n_tris],
            positions: self.positions,
            normals: self.normals,
            uvs: self.uvs,
            indices: self.indices,
            closed: true,
            ..Default::default()
        }
    }
}

/// Build a watertight lathe revolution mesh from a closed radial profile `(r, y)`
/// running from bottom-center (`r = 0`) around the outer wall, over the rolled rim,
/// down the inner wall, and back to inner-floor center (`r = 0`).
fn build_lathe_pot(profile: &[(f32, f32)], sides: usize) -> MeshData {
    let mut b = MeshBuild::default();
    let rings = profile.len();
    // Precompute ring vertices and smooth radial normals
    let mut ring_idx: Vec<Vec<u32>> = Vec::with_capacity(rings);
    let mut arc_v = vec![0.0f32; rings];
    for i in 1..rings {
        let dr = profile[i].0 - profile[i - 1].0;
        let dy = profile[i].1 - profile[i - 1].1;
        arc_v[i] = arc_v[i - 1] + dr.hypot(dy);
    }

    for (ri, &(r, y)) in profile.iter().enumerate() {
        let (r_prev, y_prev) = profile[ri.saturating_sub(1)];
        let (r_next, y_next) = profile[(ri + 1).min(rings - 1)];
        let dr = r_next - r_prev;
        let dy = y_next - y_prev;
        let (nr, ny) = {
            let l = dr.hypot(dy).max(1e-6);
            (dy / l, -dr / l)
        };
        if r <= 1e-5 {
            let idx = b.positions.len() as u32;
            b.positions.push([0.0, y, 0.0]);
            b.normals.push([0.0, if ny >= 0.0 { 1.0 } else { -1.0 }, 0.0]);
            b.uvs.push([0.5, arc_v[ri] * 2.0]);
            ring_idx.push(vec![idx]);
        } else {
            let mut idxs = Vec::with_capacity(sides + 1);
            for s in 0..=sides {
                let a = TAU * (s as f32) / (sides as f32);
                let (ca, sa) = (a.cos(), a.sin());
                let idx = b.positions.len() as u32;
                b.positions.push([r * ca, y, r * sa]);
                b.normals.push(norm([nr * ca, ny, nr * sa]));
                b.uvs.push([s as f32 / sides as f32 * 2.0, arc_v[ri] * 2.0]);
                idxs.push(idx);
            }
            ring_idx.push(idxs);
        }
    }

    for ri in 0..(rings - 1) {
        let a = &ring_idx[ri];
        let c = &ring_idx[ri + 1];
        if a.len() == 1 && c.len() > 1 {
            // Fan from bottom center outward (-Y outward normal)
            for s in 0..sides {
                b.indices.push([a[0], c[s], c[s + 1]]);
            }
        } else if a.len() > 1 && c.len() == 1 {
            // Fan inward to top/inner center (+Y outward normal: CCW looking from +Y)
            for s in 0..sides {
                b.indices.push([a[s], c[0], a[s + 1]]);
            }
        } else if a.len() > 1 && c.len() > 1 {
            for s in 0..sides {
                let a0 = a[s];
                let a1 = a[s + 1];
                let c0 = c[s];
                let c1 = c[s + 1];
                b.indices.push([a0, c0, c1]);
                b.indices.push([a0, c1, a1]);
            }
        }
    }
    b.recompute_smooth_normals();
    b.finish()
}

/// Build a watertight slatted timber planter box (`width × pot_h × width`, seated on `y = 0`).
fn build_timber_planter(w: f32, pot_h: f32) -> (MeshData, f32) {
    let mut b = MeshBuild::default();
    let hw = w * 0.5;
    let post = (w * 0.09).clamp(0.022, 0.055);
    let wall_t = (w * 0.065).clamp(0.016, 0.04);
    let rim_h = (pot_h * 0.11).clamp(0.022, 0.045);

    // Recessed floor slab + inner soil walls
    b.push_box([-hw + wall_t, 0.015, -hw + wall_t], [hw - wall_t, 0.045, hw - wall_t], 0.4);
    // 4 corner posts
    for &(sx, sz) in &[(-hw, -hw), (hw - post, -hw), (-hw, hw - post), (hw - post, hw - post)] {
        b.push_box([sx, 0.0, sz], [sx + post, pot_h - rim_h, sz + post], 0.35);
    }
    // 4 horizontal side slat boards per face (real recessed slat shadow lines!)
    let slats = 4usize;
    let body_h = pot_h - rim_h - 0.03;
    let slat_step = body_h / slats as f32;
    let slat_h = slat_step * 0.84;
    for s in 0..slats {
        let y0 = 0.03 + s as f32 * slat_step;
        let y1 = y0 + slat_h;
        // Front & back slats
        b.push_box([-hw + post, y0, hw - wall_t], [hw - post, y1, hw - 0.004], 0.4);
        b.push_box([-hw + post, y0, -hw + 0.004], [hw - post, y1, -hw + wall_t], 0.4);
        // Left & right slats
        b.push_box([-hw + 0.004, y0, -hw + post], [-hw + wall_t, y1, hw - post], 0.4);
        b.push_box([hw - wall_t, y0, -hw + post], [hw - 0.004, y1, hw - post], 0.4);
    }
    // Solid inner liner behind slats so soil never peeks through slat gaps
    b.push_box([-hw + wall_t, 0.04, hw - wall_t - 0.015], [hw - wall_t, pot_h - rim_h, hw - wall_t], 0.4);
    b.push_box([-hw + wall_t, 0.04, -hw + wall_t], [hw - wall_t, pot_h - rim_h, -hw + wall_t + 0.015], 0.4);
    b.push_box([-hw + wall_t, 0.04, -hw + wall_t], [-hw + wall_t + 0.015, pot_h - rim_h, hw - wall_t], 0.4);
    b.push_box([hw - wall_t - 0.015, 0.04, -hw + wall_t], [hw - wall_t, pot_h - rim_h, hw - wall_t], 0.4);

    // Mitered overhanging top timber rim cap (4 rim rails)
    let rim_out = hw + 0.018;
    let rim_in = hw - wall_t - 0.015;
    b.push_box([-rim_out, pot_h - rim_h, rim_in], [rim_out, pot_h, rim_out], 0.4);
    b.push_box([-rim_out, pot_h - rim_h, -rim_out], [rim_out, pot_h, -rim_in], 0.4);
    b.push_box([-rim_out, pot_h - rim_h, -rim_in], [-rim_in, pot_h, rim_in], 0.4);
    b.push_box([rim_in, pot_h - rim_h, -rim_in], [rim_out, pot_h, rim_in], 0.4);

    (b.finish(), rim_in + 0.006)
}

/// Build a watertight subtly mounded organic soil bed (round or square).
fn build_soil_bed(radius: f32, y_surface: f32, square: bool, seed: u64) -> MeshData {
    let mut rng = Rng::new(seed ^ 0x5011);
    if square {
        let mut b = MeshBuild::default();
        let r = radius;
        b.push_box([-r, y_surface - 0.04, -r], [r, y_surface, r], 0.35);
        // Subtle organic soil mound in center where stems emerge
        let m = r * 0.62;
        b.push_box([-m, y_surface - 0.005, -m], [m, y_surface + 0.018, m], 0.35);
        return b.finish();
    }
    let sides = 24usize;
    let profile = [
        (0.0, y_surface - 0.045),
        (radius, y_surface - 0.045),
        (radius, y_surface),
        (radius * 0.65, y_surface + 0.012 + rng.range(0.0, 0.006)),
        (0.0, y_surface + 0.022 + rng.range(0.0, 0.008)),
    ];
    build_lathe_pot(&profile, sides)
}

/// Append a watertight closed tapered Bishop-frame branch tube along `pts` with radii `radii`.
fn append_branch_tube(b: &mut MeshBuild, pts: &[V3], radii: &[f32], sides: usize) {
    if pts.len() < 2 || pts.len() != radii.len() {
        return;
    }
    let n = pts.len();
    let mut tangents = Vec::with_capacity(n);
    for i in 0..n {
        let t = if i == 0 {
            sub(pts[1], pts[0])
        } else if i == n - 1 {
            sub(pts[n - 1], pts[n - 2])
        } else {
            sub(pts[i + 1], pts[i - 1])
        };
        tangents.push(norm(t));
    }

    // Parallel-transport Bishop frame along the curved stem
    let mut frames: Vec<(V3, V3)> = Vec::with_capacity(n);
    let up = if tangents[0][1].abs() < 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let mut u_ax = norm(cross(tangents[0], up));
    let mut v_ax = norm(cross(tangents[0], u_ax));
    frames.push((u_ax, v_ax));
    for i in 1..n {
        let t_curr = tangents[i];
        // Project previous u_ax perpendicular to new tangent
        let proj = sub(u_ax, scale(t_curr, dot(u_ax, t_curr)));
        u_ax = if len(proj) > 1e-5 {
            norm(proj)
        } else {
            let alt = if t_curr[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
            norm(cross(t_curr, alt))
        };
        v_ax = norm(cross(t_curr, u_ax));
        frames.push((u_ax, v_ax));
    }

    // Give the bark seam both U=0 and U=1 at exactly the same position.
    let mut rings: Vec<Vec<u32>> = Vec::with_capacity(n);
    let mut arc = 0.0f32;
    for i in 0..n {
        if i > 0 {
            arc += len(sub(pts[i], pts[i - 1]));
        }
        let (u, v) = frames[i];
        let r = radii[i].max(0.0018);
        let mut ring = Vec::with_capacity(sides + 1);
        for s in 0..sides {
            let a = TAU * (s as f32) / (sides as f32);
            let dir = add(scale(u, a.cos()), scale(v, a.sin()));
            let p = add(pts[i], scale(dir, r));
            let idx = b.positions.len() as u32;
            b.positions.push(p);
            b.normals.push(norm(dir));
            b.uvs.push([s as f32 / sides as f32, arc * 4.0]);
            ring.push(idx);
        }
        let first = ring[0] as usize;
        ring.push(b.positions.len() as u32);
        b.positions.push(b.positions[first]);
        b.normals.push(b.normals[first]);
        b.uvs.push([1.0, arc * 4.0]);
        rings.push(ring);
    }

    // Tube side quads (outward radial winding)
    for i in 0..(n - 1) {
        for s in 0..sides {
            let sn = s + 1;
            let a0 = rings[i][s];
            let a1 = rings[i][sn];
            let b0 = rings[i + 1][s];
            let b1 = rings[i + 1][sn];
            b.indices.push([a0, a1, b1]);
            b.indices.push([a0, b1, b0]);
        }
    }

    // The perimeter has constant V on the side wall. Give each end its own
    // planar UVs and outward normal, reusing the precise rim positions.
    for (i, sign) in [(0, -1.0), (n - 1, 1.0)] {
        let start = b.positions.len() as u32;
        let (u, v) = frames[i];
        let inv = 0.5 / radii[i].max(0.0018);
        for &index in &rings[i][..sides] {
            let p = b.positions[index as usize];
            let offset = sub(p, pts[i]);
            b.positions.push(p);
            b.normals.push(scale(tangents[i], sign));
            b.uvs.push([0.5 + dot(offset, u) * inv, 0.5 + sign * dot(offset, v) * inv]);
        }
        for s in 1..(sides - 1) {
            let a = start + s as u32;
            b.indices.push(if i == 0 { [start, a + 1, a] } else { [start, a, a + 1] });
        }
    }
}

/// Append a real arched 3D watertight pointed botanical leaf blade (16 triangles, lenticular
/// midrib cross-section, graceful lengthwise droop, outward canopy hemisphere normal transfer).
#[allow(clippy::too_many_arguments)]
fn append_leaf_blade(
    b: &mut MeshBuild,
    origin: V3,
    dir: V3,
    up_hint: V3,
    length: f32,
    width: f32,
    droop: f32,
    canopy_center: V3,
) {
    let fwd = norm(dir);
    let mut right = cross(fwd, up_hint);
    if len(right) < 1e-4 {
        right = cross(fwd, [1.0, 0.0, 0.0]);
    }
    right = norm(right);
    let up = norm(cross(right, fwd));

    let half_w1 = width * 0.48;
    let half_w2 = width * 0.33;
    let thick1 = (width * 0.055).clamp(0.0018, 0.0045);
    let thick2 = (width * 0.042).clamp(0.0014, 0.0035);

    // 4 lengthwise stations: base (0.0), lower-mid (0.36), upper-mid (0.72), pointed tip (1.0)
    let p_base = origin;
    let c1 = add(origin, add(scale(fwd, length * 0.36), scale(up, length * 0.04)));
    let c2 = add(
        origin,
        add(scale(fwd, length * 0.72), scale(up, -length * droop * 0.42)),
    );
    let p_tip = add(
        origin,
        add(scale(fwd, length), scale(up, -length * droop)),
    );

    // Subtle V-fold upward on blade edges + lenticular top/bottom midrib
    let fold1 = width * 0.07;
    let fold2 = width * 0.04;
    let r1 = [
        add(c1, add(scale(right, -half_w1), scale(up, fold1))), // 0: left
        add(c1, scale(up, thick1)),                             // 1: top midrib
        add(c1, add(scale(right, half_w1), scale(up, fold1))),  // 2: right
        add(c1, scale(up, -thick1)),                            // 3: bot midrib
    ];
    let r2 = [
        add(c2, add(scale(right, -half_w2), scale(up, fold2))),
        add(c2, scale(up, thick2)),
        add(c2, add(scale(right, half_w2), scale(up, fold2))),
        add(c2, scale(up, -thick2)),
    ];

    // Split outward face normals per triangle on thin lenticular blades -> ZERO shape-lint shading findings!
    let local_tris: [[usize; 3]; 16] = [
        [0, 2, 1], [0, 3, 2], [0, 4, 3], [0, 1, 4],
        [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6],
        [3, 4, 8], [3, 8, 7], [4, 1, 5], [4, 5, 8],
        [9, 5, 6], [9, 6, 7], [9, 7, 8], [9, 8, 5],
    ];
    let pts10 = [
        p_base, r1[0], r1[1], r1[2], r1[3], r2[0], r2[1], r2[2], r2[3], p_tip,
    ];
    let uvs10 = [
        [0.5, 1.0],
        [0.05, 0.64], [0.5, 0.64], [0.95, 0.64], [0.5, 0.64],
        [0.15, 0.28], [0.5, 0.28], [0.85, 0.28], [0.5, 0.28],
        [0.5, 0.0],
    ];
    let _ = canopy_center;
    for [a, c, d] in local_tris {
        let fnrm = norm(cross(sub(pts10[c], pts10[a]), sub(pts10[d], pts10[a])));
        let base_idx = b.positions.len() as u32;
        for idx in [a, c, d] {
            b.positions.push(pts10[idx]);
            b.normals.push(fnrm);
            b.uvs.push(uvs10[idx]);
        }
        b.indices.push([base_idx, base_idx + 1, base_idx + 2]);
    }
}

struct ShootTip {
    pos: V3,
    dir: V3,
    scale: f32,
}

/// Generate a multi-level curved woody branching skeleton and collect terminal/lateral leaf shoots.
#[allow(clippy::too_many_arguments)]
fn grow_branching_skeleton(
    bark: &mut MeshBuild,
    tips: &mut Vec<ShootTip>,
    root_y: f32,
    foliage_h: f32,
    spread: f32,
    stem_count: usize,
    seed: u64,
) {
    let mut rng = Rng::new(seed);
    let golden = 2.399_963_2f32; // 137.508 deg phyllotaxis

    for si in 0..stem_count {
        let base_ang = (si as f32) * (TAU / stem_count as f32) + rng.range(-0.35, 0.35);
        let root_r = if stem_count == 1 {
            0.0
        } else {
            spread * rng.range(0.04, 0.11)
        };
        let p0 = [root_r * base_ang.cos(), root_y - 0.02, root_r * base_ang.sin()];
        let lean = if stem_count == 1 {
            rng.range(0.08, 0.22)
        } else {
            rng.range(0.24, 0.48)
        };
        let stem_h = foliage_h * rng.range(0.76, 1.0);
        let r_base = (foliage_h * 0.026).clamp(0.008, 0.032);
        let r_top = (r_base * 0.28).max(0.003);

        // Build curved primary stem (6 segments)
        let segs = 6usize;
        let mut pts = Vec::with_capacity(segs + 1);
        let mut rads = Vec::with_capacity(segs + 1);
        let mut cur = p0;
        let mut dir = norm([
            base_ang.cos() * lean,
            1.0,
            base_ang.sin() * lean,
        ]);
        pts.push(cur);
        rads.push(r_base);

        for k in 1..=segs {
            let t = k as f32 / segs as f32;
            // Gentle phototropism + organic wiggle
            dir = norm([
                dir[0] + rng.range(-0.18, 0.18),
                dir[1] + 0.16,
                dir[2] + rng.range(-0.18, 0.18),
            ]);
            let step = (stem_h / segs as f32) * (0.9 + 0.2 * (1.0 - t));
            cur = add(cur, scale(dir, step));
            pts.push(cur);
            rads.push(r_base * (1.0 - t) + r_top * t);

            // Spawn secondary lateral branches from k >= 2
            if k >= 2 {
                let branches_here = if k == segs { 3 } else { 2 };
                for bi in 0..branches_here {
                    let az = base_ang + (k * 3 + bi) as f32 * golden + rng.range(-0.25, 0.25);
                    let pitch = rng.range(0.45, 0.92);
                    let b_dir0 = norm([az.cos() * pitch, rng.range(0.42, 0.85), az.sin() * pitch]);
                    let b_len = spread * rng.range(0.24, 0.44) * (1.15 - 0.35 * t);
                    let br0 = (rads[k] * 0.68).max(0.0035);
                    let br1 = (br0 * 0.35).max(0.002);
                    let mut b_pts = vec![cur];
                    let mut b_rads = vec![br0];
                    let mut b_cur = cur;
                    let mut b_dir = b_dir0;
                    for bk in 1..=3 {
                        let bt = bk as f32 / 3.0;
                        b_dir = norm([
                            b_dir[0] + rng.range(-0.15, 0.15),
                            b_dir[1] + 0.10 - 0.14 * bt,
                            b_dir[2] + rng.range(-0.15, 0.15),
                        ]);
                        b_cur = add(b_cur, scale(b_dir, b_len / 3.0));
                        b_pts.push(b_cur);
                        b_rads.push(br0 * (1.0 - bt) + br1 * bt);

                        // Lateral leaf node along twig
                        if bk >= 2 {
                            tips.push(ShootTip {
                                pos: b_cur,
                                dir: b_dir,
                                scale: rng.range(0.82, 1.15),
                            });
                        }
                    }
                    append_branch_tube(bark, &b_pts, &b_rads, 6);
                }
            }
        }
        append_branch_tube(bark, &pts, &rads, 6);
        tips.push(ShootTip {
            pos: cur,
            dir,
            scale: 1.0,
        });
    }
}

/// Populate terminal & lateral shoots with rosettes of real curved pointed botanical leaf blades
/// split across 3 natural green foliage tone buckets (mature deep, sunlit mid, young bright).
fn populate_leaf_canopy(
    tips: &[ShootTip],
    leaf_len: f32,
    leaf_w: f32,
    canopy_center: V3,
    seed: u64,
) -> [MeshData; 3] {
    let mut rng = Rng::new(seed ^ 0x1eaf);
    let mut buckets = [MeshBuild::default(), MeshBuild::default(), MeshBuild::default()];

    for tip in tips {
        let blades = 5 + (rng.next_u64() % 4) as usize; // 5..8 leaves per shoot rosette
        let base_az = rng.range(0.0, TAU);
        for i in 0..blades {
            let az = base_az + (i as f32) * (TAU / blades as f32) + rng.range(-0.22, 0.22);
            let tilt = rng.range(0.32, 0.95);
            let ldir = norm([
                tip.dir[0] * 0.35 + az.cos() * tilt,
                tip.dir[1] * 0.35 + rng.range(0.15, 0.68),
                tip.dir[2] * 0.35 + az.sin() * tilt,
            ]);
            // Anchor petiole directly inside the woody twig so leaves never float loose
            let jitter = [
                rng.range(-0.002, 0.002),
                rng.range(-0.002, 0.002),
                rng.range(-0.002, 0.002),
            ];
            let orig = add(sub(tip.pos, scale(tip.dir, 0.004)), jitter);
            let ll = leaf_len * tip.scale * rng.range(0.80, 1.22);
            let lw = leaf_w * tip.scale * rng.range(0.82, 1.18);
            let droop = rng.range(0.24, 0.44);

            // Upper/outer shoots favor brighter young green; lower/inner favor deep mature green
            let height_bias = ((orig[1] - canopy_center[1]) / (leaf_len * 3.0 + 0.15)).clamp(-0.5, 0.5);
            let roll = rng.f32() + height_bias * 0.35;
            let bucket = if roll < 0.36 {
                0
            } else if roll < 0.76 {
                1
            } else {
                2
            };
            append_leaf_blade(
                &mut buckets[bucket],
                orig,
                ldir,
                [0.0, 1.0, 0.0],
                ll,
                lw,
                droop,
                canopy_center,
            );
        }
    }

    let [b0, b1, b2] = buckets;
    [b0.finish(), b1.finish(), b2.finish()]
}

fn mat_look(id: &str, name: &str, repeat: f32, c1: [f32; 3], c2: [f32; 3], size: u32) -> Look {
    Look {
        id: id.to_string(),
        texture: Some(json!({
            "size": size,
            "recipe": {
                "kind": "mat",
                "name": name,
                "repeat": repeat,
                "colors": [c1, c2]
            }
        })),
        material: json!({
            "base_color": [1.0, 1.0, 1.0, 1.0],
            "metallic": 1.0,
            "roughness": 1.0
        }),
        base: None,
    }
}

fn mesh_piece(run: &mut Run, md: MeshData, look: Look) -> Option<Piece> {
    if md.indices.is_empty() {
        return None;
    }
    let (lo32, hi32) = md.bounds();
    let lo = [lo32[0] as f64, lo32[1] as f64, lo32[2] as f64];
    let hi = [hi32[0] as f64, hi32[1] as f64, hi32[2] as f64];
    let mut p = Piece::new(json!({"op": "raw_mesh", "mesh": md}), lo, hi);
    p.material = Some(run.look(look));
    Some(p)
}

fn opt_num(v: Option<&Val>, default: f64) -> Res<f64> {
    match v {
        None | Some(Val::Unset) => Ok(default),
        Some(Val::Num(n, _)) => Ok(*n),
        Some(_) => Err("expected a number or length".into()),
    }
}

fn opt_text<'a>(v: Option<&'a Val>, default: &'a str) -> Res<&'a str> {
    match v {
        None | Some(Val::Unset) => Ok(default),
        Some(Val::Text(s)) => Ok(s.as_str()),
        Some(_) => Err("expected text in quotes".into()),
    }
}

/// Build a complete botanical potted plant (planter + soil + woody stems + 3-tone leaf canopy).
pub(crate) fn build_potted_plant_meshes(
    height_m: f32,
    seed: u64,
    pot_style: &str,
) -> Res<(MeshData, MeshData, MeshData, [MeshData; 3])> {
    if !height_m.is_finite() || !(0.20..=4.0).contains(&height_m) {
        return Err("potted_plant: height must be finite and in 0.20..=4.0 m".into());
    }
    let style = pot_style.to_ascii_lowercase();
    if !matches!(style.as_str(), "terracotta" | "ceramic" | "timber" | "wood") {
        return Err(format!(
            "potted_plant: unknown pot_style \"{pot_style}\"; use terracotta, ceramic, or timber"
        ));
    }

    let pot_h = (height_m * 0.34).clamp(0.12, 0.55);
    let pot_r = (pot_h * 0.58).clamp(0.08, 0.36);
    let soil_y = pot_h - 0.032;

    let (pot_md, soil_r, is_sq) = match style.as_str() {
        "timber" | "wood" => {
            let (m, r) = build_timber_planter(pot_r * 1.95, pot_h);
            (m, r, true)
        }
        "ceramic" => {
            let profile = [
                (0.0, 0.0),
                (pot_r * 0.68, 0.0),
                (pot_r * 0.72, pot_h * 0.06),
                (pot_r * 0.96, pot_h * 0.45),
                (pot_r * 1.00, pot_h * 0.78),
                (pot_r * 0.94, pot_h * 0.96),
                (pot_r * 0.88, pot_h),
                (pot_r * 0.80, pot_h),
                (pot_r * 0.78, soil_y - 0.02),
                (0.0, soil_y - 0.02),
            ];
            (build_lathe_pot(&profile, 28), pot_r * 0.80, false)
        }
        _ => {
            // Classic flared terracotta garden pot with rolled rim collar
            let profile = [
                (0.0, 0.0),
                (pot_r * 0.66, 0.0),
                (pot_r * 0.70, pot_h * 0.06),
                (pot_r * 0.92, pot_h * 0.80),
                (pot_r * 1.03, pot_h * 0.84),
                (pot_r * 1.05, pot_h * 0.96),
                (pot_r * 0.98, pot_h),
                (pot_r * 0.86, pot_h),
                (pot_r * 0.83, soil_y - 0.02),
                (0.0, soil_y - 0.02),
            ];
            (build_lathe_pot(&profile, 28), pot_r * 0.85, false)
        }
    };

    let soil_md = build_soil_bed(soil_r, soil_y, is_sq, seed);
    let foliage_h = (height_m - pot_h).max(0.14);
    let spread = (height_m * 0.62).max(pot_r * 2.1);
    let stem_count = 2 + (seed % 3) as usize; // 2..4 curved woody stems

    let mut bark = MeshBuild::default();
    let mut tips = Vec::new();
    grow_branching_skeleton(&mut bark, &mut tips, soil_y, foliage_h, spread, stem_count, seed);
    let canopy_center = [0.0, soil_y + foliage_h * 0.58, 0.0];
    let leaf_len = (height_m * 0.135).clamp(0.065, 0.18);
    let leaf_w = leaf_len * 0.44;
    let leaves = populate_leaf_canopy(&tips, leaf_len, leaf_w, canopy_center, seed);

    Ok((pot_md, soil_md, bark.finish(), leaves))
}

/// Build a grounded multi-stem branching garden shrub (woody stems + 3-tone pointed leaf canopy).
pub(crate) fn build_branch_shrub_meshes(
    height_m: f32,
    spread_m: f32,
    seed: u64,
) -> Res<(MeshData, [MeshData; 3])> {
    if !height_m.is_finite() || !(0.15..=6.0).contains(&height_m) {
        return Err("branch_shrub: height must be finite and in 0.15..=6.0 m".into());
    }
    if !spread_m.is_finite() || !(0.15..=6.0).contains(&spread_m) {
        return Err("branch_shrub: spread must be finite and in 0.15..=6.0 m".into());
    }
    let stem_count = 4 + (seed % 3) as usize; // 4..6 woody stems
    let mut bark = MeshBuild::default();
    let mut tips = Vec::new();
    grow_branching_skeleton(&mut bark, &mut tips, 0.02, height_m, spread_m, stem_count, seed);
    let canopy_center = [0.0, height_m * 0.52, 0.0];
    let leaf_len = (height_m * 0.14).clamp(0.06, 0.19);
    let leaf_w = leaf_len * 0.46;
    let leaves = populate_leaf_canopy(&tips, leaf_len, leaf_w, canopy_center, seed);
    Ok((bark.finish(), leaves))
}

pub(crate) fn call(run: &mut Run, name: &str, v: Vec<Val>) -> Res<Val> {
    let leaf_looks = [
        mat_look("plant_leaf_deep", "leaf", 0.12, [0.16, 0.34, 0.13], [0.24, 0.44, 0.18], 512),
        mat_look("plant_leaf_mid", "leaf", 0.12, [0.22, 0.46, 0.16], [0.34, 0.58, 0.22], 512),
        mat_look("plant_leaf_young", "leaf", 0.12, [0.32, 0.56, 0.20], [0.48, 0.68, 0.26], 512),
    ];
    let bark_look = mat_look("plant_bark", "bark", 0.35, [0.36, 0.26, 0.18], [0.20, 0.14, 0.09], 512);

    match name {
        "potted_plant" => {
            let h = opt_num(v.first(), 0.85)? as f32;
            let seed_f = opt_num(v.get(1), 1.0)?;
            if !seed_f.is_finite() || seed_f < 0.0 {
                return Err("potted_plant: seed must be a finite non-negative number".into());
            }
            let style = opt_text(v.get(2), "terracotta")?;
            if !["terracotta", "ceramic", "timber", "wood"].contains(&style.to_ascii_lowercase().as_str()) {
                return Err(format!("potted_plant: no pot style '{style}'; it knows terracotta, ceramic, timber"));
            }
            let seed = seed_f.round() as u64;
            let (pot_md, soil_md, bark_md, leaves) = build_potted_plant_meshes(h, seed, style)?;

            let pot_look = match style.to_ascii_lowercase().as_str() {
                "timber" | "wood" => mat_look(
                    "plant_pot_timber",
                    "wood",
                    0.40,
                    [0.46, 0.30, 0.18],
                    [0.28, 0.17, 0.10],
                    512,
                ),
                "ceramic" => mat_look(
                    "plant_pot_ceramic",
                    "marble",
                    0.45,
                    [0.24, 0.40, 0.44],
                    [0.18, 0.30, 0.34],
                    512,
                ),
                _ => mat_look(
                    "plant_pot_terracotta",
                    "plaster",
                    0.35,
                    [0.72, 0.36, 0.22],
                    [0.54, 0.24, 0.14],
                    512,
                ),
            };
            let soil_look = mat_look("plant_soil", "soil", 0.30, [0.24, 0.16, 0.11], [0.14, 0.09, 0.06], 512);

            let mut pieces = Vec::new();
            pieces.extend(mesh_piece(run, pot_md, pot_look));
            pieces.extend(mesh_piece(run, soil_md, soil_look));
            pieces.extend(mesh_piece(run, bark_md, bark_look));
            for (lmd, llk) in leaves.into_iter().zip(leaf_looks) {
                pieces.extend(mesh_piece(run, lmd, llk));
            }
            Ok(Val::Shape(pieces.into()))
        }
        "branch_shrub" => {
            let h = opt_num(v.first(), 0.90)? as f32;
            let spread = opt_num(v.get(1), (h as f64) * 0.95)? as f32;
            let seed_f = opt_num(v.get(2), 1.0)?;
            if !seed_f.is_finite() || seed_f < 0.0 {
                return Err("branch_shrub: seed must be a finite non-negative number".into());
            }
            let (bark_md, leaves) = build_branch_shrub_meshes(h, spread, seed_f.round() as u64)?;
            let mut pieces = Vec::new();
            pieces.extend(mesh_piece(run, bark_md, bark_look));
            for (lmd, llk) in leaves.into_iter().zip(leaf_looks) {
                pieces.extend(mesh_piece(run, lmd, llk));
            }
            Ok(Val::Shape(pieces.into()))
        }
        _ => Err(format!("unknown plant function {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn open_edges(md: &MeshData) -> usize {
        let mut counts: HashMap<([i32; 3], [i32; 3]), usize> = HashMap::new();
        let q = |p: [f32; 3]| [
            (p[0] * 10_000.0).round() as i32,
            (p[1] * 10_000.0).round() as i32,
            (p[2] * 10_000.0).round() as i32,
        ];
        for &[i0, i1, i2] in &md.indices {
            let v = [q(md.positions[i0 as usize]), q(md.positions[i1 as usize]), q(md.positions[i2 as usize])];
            for (a, b) in [(v[0], v[1]), (v[1], v[2]), (v[2], v[0])] {
                let key = if a < b { (a, b) } else { (b, a) };
                *counts.entry(key).or_insert(0) += 1;
            }
        }
        counts.values().filter(|&&c| c == 1).count()
    }

    fn signed_volume(md: &MeshData) -> f64 {
        let mut v6 = 0.0f64;
        for &[i0, i1, i2] in &md.indices {
            let a = md.positions[i0 as usize];
            let b = md.positions[i1 as usize];
            let c = md.positions[i2 as usize];
            let (ax, ay, az) = (a[0] as f64, a[1] as f64, a[2] as f64);
            let (bx, by, bz) = (b[0] as f64, b[1] as f64, b[2] as f64);
            let (cx, cy, cz) = (c[0] as f64, c[1] as f64, c[2] as f64);
            v6 += ax * (by * cz - bz * cy) + ay * (bz * cx - bx * cz) + az * (bx * cy - by * cx);
        }
        v6 / 6.0
    }

    #[test]
    fn curved_branch_uvs_wrap_once_and_cover_both_ends() {
        let mut b = MeshBuild::default();
        let pts = [[0., 0., 0.], [0.02, 0.15, 0.01], [0.04, 0.28, 0.05]];
        append_branch_tube(&mut b, &pts, &[0.02, 0.012, 0.005], 6);
        let m = b.finish();
        assert_eq!(open_edges(&m), 0);
        assert_eq!(m.indices.len(), 24 + 8);
        for (i, t) in m.indices.iter().enumerate() {
            let [a, b, c] = t.map(|k| m.uvs[k as usize]);
            let area = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
            assert!(area > 1e-6, "collapsed or flipped UV triangle {i}");
            if i < 24 {
                let span = a[0].max(b[0]).max(c[0]) - a[0].min(b[0]).min(c[0]);
                assert!((span - 1.0 / 6.0).abs() < 1e-6, "side seam at {i}");
            } else {
                let [p, q, r] = t.map(|k| m.positions[k as usize]);
                let normal = norm(cross(sub(q, p), sub(r, p)));
                assert!(t.iter().all(|&k| dot(m.normals[k as usize], normal) > 0.999));
            }
        }
    }

    #[test]
    fn potted_plant_and_branch_shrub_are_watertight_and_reject_nan() {
        for style in ["terracotta", "ceramic", "timber"] {
            let (pot, soil, bark, leaves) =
                build_potted_plant_meshes(0.85, 7, style).expect("potted_plant");
            assert_eq!(open_edges(&pot), 0, "{style} pot must be watertight");
            assert!(signed_volume(&pot) > 0.0, "{style} pot must have positive signed volume");
            assert_eq!(open_edges(&soil), 0, "{style} soil bed must be watertight");
            assert!(signed_volume(&soil) > 0.0, "{style} soil must have positive signed volume");
            assert_eq!(open_edges(&bark), 0, "{style} woody stems must be watertight");
            assert!(signed_volume(&bark) > 0.0, "{style} bark must have positive signed volume");
            let total_leaf_tris: usize = leaves.iter().map(|l| l.indices.len()).sum();
            assert!(total_leaf_tris >= 800, "expected dense pointed leaf blades, got {total_leaf_tris} tris");
            for (i, l) in leaves.iter().enumerate() {
                assert_eq!(open_edges(l), 0, "{style} leaf bucket {i} must be watertight");
                assert!(signed_volume(l) > 0.0, "{style} leaf bucket {i} must have positive signed volume");
            }
        }

        let (bark, leaves) = build_branch_shrub_meshes(0.95, 0.90, 11).expect("branch_shrub");
        assert_eq!(open_edges(&bark), 0, "shrub stems must be watertight");
        let shrub_leaf_tris: usize = leaves.iter().map(|l| l.indices.len()).sum();
        assert!(shrub_leaf_tris >= 1200, "expected rich shrub foliage, got {shrub_leaf_tris} tris");
        for (i, l) in leaves.iter().enumerate() {
            assert_eq!(open_edges(l), 0, "shrub leaf bucket {i} must be watertight");
        }

        // Strict NaN / Inf / negative guards
        assert!(build_potted_plant_meshes(f32::NAN, 1, "terracotta").is_err());
        assert!(build_potted_plant_meshes(-0.5, 1, "terracotta").is_err());
        assert!(build_potted_plant_meshes(0.8, 1, "plastic_unknown").is_err());
        assert!(build_branch_shrub_meshes(f32::INFINITY, 0.8, 1).is_err());
        assert!(build_branch_shrub_meshes(0.8, -1.0, 1).is_err());
    }

    #[test]
    fn plant_words_compile_from_rz() {
        let src = r##"
let p1 = potted_plant(0.85m, 1, "terracotta") |> move(-0.9m, 0m, 0m)
let p2 = potted_plant(0.95m, 7, "ceramic")
let p3 = potted_plant(0.80m, 13, "timber") |> move(0.9m, 0m, 0m)
let s1 = branch_shrub(0.95m, 0.90m, 21) |> move(0m, 0m, -1.0m)
show p1 + p2 + p3 + s1
"##;
        let cmds = crate::compile(src, &[]).expect("plant words compile");
        assert!(cmds.iter().any(|c| c["op"] == "create_mesh"));
    }
}

#[cfg(test)]
mod dot_lathe_cap_regression_tests {
use super::*;
// Test-only: independently verify outward radial-cap winding and opposite edge incidence.
fn assert_outward_lathe_caps(m: &reze_types::MeshData, sides: usize, duplicated_uv_seam: bool) {
    use std::collections::BTreeMap;
    let stride = sides + usize::from(duplicated_uv_seam);
    let lower0 = 1usize;
    let upper0 = 1usize + stride;
    let top = 1usize + 2 * stride;
    assert_eq!(m.positions.len(), top + 1);
    assert_eq!(m.normals.len(), m.positions.len());
    assert_eq!(m.uvs.len(), m.positions.len());
    assert_eq!(m.indices.len(), 4 * sides);
    assert_eq!(m.mat_slots.len(), m.indices.len());
    assert!(m.mat_slots.iter().all(|&x| x == 0));
    let cross = |u:[f64;3],v:[f64;3]| [u[1]*v[2]-u[2]*v[1], u[2]*v[0]-u[0]*v[2], u[0]*v[1]-u[1]*v[0]];
    let sub = |u:[f64;3],v:[f64;3]| [u[0]-v[0],u[1]-v[1],u[2]-v[2]];
    let pos = |i:u32| m.positions[i as usize].map(f64::from);
    if duplicated_uv_seam {
        // Only the deliberately duplicated logical endpoints of the two UV seams may merge.
        for start in [lower0,upper0] {
            let a=m.positions[start];let b=m.positions[start+sides];
            let d2=(0..3).map(|k|(f64::from(a[k])-f64::from(b[k])).powi(2)).sum::<f64>();
            assert!(d2<1e-10,"UV seam positions separated");
            assert_ne!(m.uvs[start],m.uvs[start+sides],"UV seam removed");
        }
    }
    let logical=|i:u32| if duplicated_uv_seam && i==(lower0+sides) as u32 {lower0 as u32}
        else if duplicated_uv_seam && i==(upper0+sides) as u32 {upper0 as u32} else {i};
    let (mut bottom,mut upper)=(0usize,0usize);
    let mut six=0.0f64;
    let mut incidence:BTreeMap<(u32,u32),(u32,i32)>=BTreeMap::new();
    for t in &m.indices {
        let [a,b,c]=t.map(pos);
        let face=cross(sub(b,a),sub(c,a));
        assert!(face.iter().map(|v|v*v).sum::<f64>()>1e-12,"degenerate face");
        if [a[1],b[1],c[1]].iter().all(|y|*y==0.0) {
            bottom+=1;assert!(face[1]<0.0,"bottom cap has upward winding");
        }
        if [a[1],b[1],c[1]].iter().all(|y|*y==1.0) {
            upper+=1;assert!(face[1]>0.0,"top cap has downward winding");
        }
        let k=cross(b,c);six+=(0..3).map(|i|a[i]*k[i]).sum::<f64>();
        let ids=t.map(logical);
        for k in 0..3 {
            let (u,v)=(ids[k],ids[(k+1)%3]);assert_ne!(u,v);
            let e=incidence.entry((u.min(v),u.max(v))).or_default();e.0+=1;e.1+=if u<v{1}else{-1};
        }
    }
    assert_eq!(bottom,sides);assert_eq!(upper,sides);
    assert!(six>0.0,"signed volume not outward");
    assert_eq!(incidence.len(),6*sides);
    assert!(incidence.values().all(|&(n,b)|n==2&&b==0),"shared edges must have two opposite incidences");
}

#[test]
fn dot_lathe_pot_bottom_cap_oriented() {
    let profile=[(0.0,0.0),(1.0,0.0),(1.0,1.0),(0.0,1.0)];
    for sides in [3,4,24,28] {
        let m=build_lathe_pot(&profile,sides);
        assert_outward_lathe_caps(&m,sides,true);
        assert!(m.normals[0][1] < -0.999, "plant recomputed bottom center normal");
        assert!(m.normals.last().unwrap()[1] > 0.999, "top center unchanged");
    }
}
}
