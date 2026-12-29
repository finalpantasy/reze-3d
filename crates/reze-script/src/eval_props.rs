//! Clean-room Pure-Rust / Japanese streetscape prop `.rz` primitives:
//! - `noren_curtain(wide?, drop?, panels?, seed?)`
//! - `chochin_lantern(height?, radius?, ribbed?)`
//! - `wooden_bench(wide?, seat_h?)`
//! - `guard_bollard(height?, color?)`

use reze_types::MeshData;
use serde_json::json;
use std::f32::consts::{PI, TAU};

use super::{color, Look, Piece, Res, Run, Val};

pub(crate) const NAMES: &[&str] = &[
    "noren_curtain",
    "chochin_lantern",
    "wooden_bench",
    "guard_bollard",
];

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
        if hi[0] <= lo[0] + 1e-5 || hi[1] <= lo[1] + 1e-5 || hi[2] <= lo[2] + 1e-5 {
            return;
        }
        let (x0, y0, z0) = (lo[0], lo[1], lo[2]);
        let (x1, y1, z1) = (hi[0], hi[1], hi[2]);
        self.push_quad([x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1], uv_tile);
        self.push_quad([x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0], uv_tile);
        self.push_quad([x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1], uv_tile);
        self.push_quad([x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0], uv_tile);
        self.push_quad([x0, y1, z1], [x1, y1, z1], [x1, y1, z0], [x0, y1, z0], uv_tile);
        self.push_quad([x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1], uv_tile);
    }

    /// Emit a watertight closed cylinder along Y from `y0..y1` centered at `(cx, cz)` with split
    /// cap normals (zero `shape-lint` shading findings!).
    fn push_cyl_y(&mut self, cx: f32, cz: f32, y0: f32, y1: f32, r0: f32, r1: f32, sides: usize) {
        if y1 <= y0 + 1e-5 {
            return;
        }
        let mut ring0 = Vec::with_capacity(sides);
        let mut ring1 = Vec::with_capacity(sides);
        let dy = y1 - y0;
        let dr = r1 - r0;
        let sl = dy.hypot(dr).max(1e-6);
        let (nr, ny) = (dy / sl, -dr / sl);
        let uv_h = dy * 2.0;

        for s in 0..sides {
            let a = TAU * (s as f32) / (sides as f32);
            let (ca, sa) = (a.cos(), a.sin());
            let n = norm([nr * ca, ny, nr * sa]);
            let u = s as f32 / sides as f32 * 2.0;
            let i0 = self.positions.len() as u32;
            self.positions.push([cx + r0 * ca, y0, cz + r0 * sa]);
            self.normals.push(n);
            self.uvs.push([u, 0.0]);
            let i1 = self.positions.len() as u32;
            self.positions.push([cx + r1 * ca, y1, cz + r1 * sa]);
            self.normals.push(n);
            self.uvs.push([u, uv_h]);
            ring0.push(i0);
            ring1.push(i1);
        }
        for s in 0..sides {
            let sn = (s + 1) % sides;
            self.indices.push([ring0[s], ring1[s], ring1[sn]]);
            self.indices.push([ring0[s], ring1[sn], ring0[sn]]);
        }
        // Bottom cap (-Y flat normal)
        if r0 > 1e-5 {
            let bc = self.positions.len() as u32;
            self.positions.push([cx, y0, cz]);
            self.normals.push([0.0, -1.0, 0.0]);
            self.uvs.push([0.5, 0.5]);
            let mut bcap = Vec::with_capacity(sides);
            for s in 0..sides {
                let a = TAU * (s as f32) / (sides as f32);
                let (ca, sa) = (a.cos(), a.sin());
                let idx = self.positions.len() as u32;
                self.positions.push([cx + r0 * ca, y0, cz + r0 * sa]);
                self.normals.push([0.0, -1.0, 0.0]);
                self.uvs.push([0.5 + 0.5 * ca, 0.5 + 0.5 * sa]);
                bcap.push(idx);
            }
            for s in 0..sides {
                let sn = (s + 1) % sides;
                self.indices.push([bc, bcap[s], bcap[sn]]);
            }
        }
        // Top cap (+Y flat normal)
        if r1 > 1e-5 {
            let tc = self.positions.len() as u32;
            self.positions.push([cx, y1, cz]);
            self.normals.push([0.0, 1.0, 0.0]);
            self.uvs.push([0.5, 0.5]);
            let mut tcap = Vec::with_capacity(sides);
            for s in 0..sides {
                let a = TAU * (s as f32) / (sides as f32);
                let (ca, sa) = (a.cos(), a.sin());
                let idx = self.positions.len() as u32;
                self.positions.push([cx + r1 * ca, y1, cz + r1 * sa]);
                self.normals.push([0.0, 1.0, 0.0]);
                self.uvs.push([0.5 + 0.5 * ca, 0.5 + 0.5 * sa]);
                tcap.push(idx);
            }
            for s in 0..sides {
                let sn = (s + 1) % sides;
                self.indices.push([tc, tcap[sn], tcap[s]]);
            }
        }
    }

    /// Emit a watertight closed cylinder along X from `x0..x1` centered at `(cy, cz)`.
    fn push_cyl_x(&mut self, x0: f32, x1: f32, cy: f32, cz: f32, r: f32, sides: usize) {
        if x1 <= x0 + 1e-5 {
            return;
        }
        let mut r0 = Vec::with_capacity(sides);
        let mut r1 = Vec::with_capacity(sides);
        let dx = x1 - x0;
        for s in 0..sides {
            let a = TAU * (s as f32) / (sides as f32);
            let (ca, sa) = (a.cos(), a.sin());
            let n = [0.0, ca, sa];
            let u = s as f32 / sides as f32 * 2.0;
            let i0 = self.positions.len() as u32;
            self.positions.push([x0, cy + r * ca, cz + r * sa]);
            self.normals.push(n);
            self.uvs.push([0.0, u]);
            let i1 = self.positions.len() as u32;
            self.positions.push([x1, cy + r * ca, cz + r * sa]);
            self.normals.push(n);
            self.uvs.push([dx * 2.0, u]);
            r0.push(i0);
            r1.push(i1);
        }
        // Check outward winding: (y=cos, z=sin) sweeps CCW around +X!
        // (p(s+1) - p(s)) × (p1 - p0) = tangent × (+X) = -radial, so reverse:
        for s in 0..sides {
            let sn = (s + 1) % sides;
            self.indices.push([r0[s], r1[sn], r1[s]]);
            self.indices.push([r0[s], r0[sn], r1[sn]]);
        }
        // Left cap (-X)
        let lc = self.positions.len() as u32;
        self.positions.push([x0, cy, cz]);
        self.normals.push([-1.0, 0.0, 0.0]);
        self.uvs.push([0.5, 0.5]);
        let mut lcap = Vec::with_capacity(sides);
        for s in 0..sides {
            let a = TAU * (s as f32) / (sides as f32);
            let (ca, sa) = (a.cos(), a.sin());
            let idx = self.positions.len() as u32;
            self.positions.push([x0, cy + r * ca, cz + r * sa]);
            self.normals.push([-1.0, 0.0, 0.0]);
            self.uvs.push([0.5 + 0.5 * ca, 0.5 + 0.5 * sa]);
            lcap.push(idx);
        }
        for s in 0..sides {
            let sn = (s + 1) % sides;
            self.indices.push([lc, lcap[sn], lcap[s]]);
        }
        // Right cap (+X)
        let rc = self.positions.len() as u32;
        self.positions.push([x1, cy, cz]);
        self.normals.push([1.0, 0.0, 0.0]);
        self.uvs.push([0.5, 0.5]);
        let mut rcap = Vec::with_capacity(sides);
        for s in 0..sides {
            let a = TAU * (s as f32) / (sides as f32);
            let (ca, sa) = (a.cos(), a.sin());
            let idx = self.positions.len() as u32;
            self.positions.push([x1, cy + r * ca, cz + r * sa]);
            self.normals.push([1.0, 0.0, 0.0]);
            self.uvs.push([0.5 + 0.5 * ca, 0.5 + 0.5 * sa]);
            rcap.push(idx);
        }
        for s in 0..sides {
            let sn = (s + 1) % sides;
            self.indices.push([rc, rcap[s], rcap[sn]]);
        }
    }

    /// Emit a watertight closed curved tube along `pts` with constant radius `r` and outward winding.
    fn push_tube(&mut self, pts: &[V3], r: f32, sides: usize) {
        if pts.len() < 2 {
            return;
        }
        let n = pts.len();
        let mut tangs = Vec::with_capacity(n);
        for i in 0..n {
            let t = if i == 0 {
                sub(pts[1], pts[0])
            } else if i == n - 1 {
                sub(pts[n - 1], pts[n - 2])
            } else {
                sub(pts[i + 1], pts[i - 1])
            };
            tangs.push(norm(t));
        }
        let mut frames = Vec::with_capacity(n);
        let alt = if tangs[0][2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [0.0, 1.0, 0.0] };
        let mut u_ax = norm(cross(tangs[0], alt));
        let mut v_ax = norm(cross(tangs[0], u_ax));
        frames.push((u_ax, v_ax));
        for t in tangs.iter().skip(1) {
            let proj = sub(u_ax, scale(*t, dot(u_ax, *t)));
            u_ax = if len(proj) > 1e-5 { norm(proj) } else { norm(cross(*t, [0.0, 0.0, 1.0])) };
            v_ax = norm(cross(*t, u_ax));
            frames.push((u_ax, v_ax));
        }
        let mut rings = Vec::with_capacity(n);
        let mut arc = 0.0f32;
        for i in 0..n {
            if i > 0 {
                arc += len(sub(pts[i], pts[i - 1]));
            }
            let (u, v) = frames[i];
            let mut ring = Vec::with_capacity(sides);
            for s in 0..sides {
                let a = TAU * (s as f32) / (sides as f32);
                let dir = add(scale(u, a.cos()), scale(v, a.sin()));
                let idx = self.positions.len() as u32;
                self.positions.push(add(pts[i], scale(dir, r)));
                self.normals.push(norm(dir));
                self.uvs.push([s as f32 / sides as f32, arc * 4.0]);
                ring.push(idx);
            }
            rings.push(ring);
        }
        for i in 0..(n - 1) {
            for s in 0..sides {
                let sn = (s + 1) % sides;
                let (a0, a1) = (rings[i][s], rings[i][sn]);
                let (b0, b1) = (rings[i + 1][s], rings[i + 1][sn]);
                self.indices.push([a0, a1, b1]);
                self.indices.push([a0, b1, b0]);
            }
        }
        for s in 1..(sides - 1) {
            self.indices.push([rings[0][0], rings[0][s + 1], rings[0][s]]);
        }
        let last = n - 1;
        for s in 1..(sides - 1) {
            self.indices.push([rings[last][0], rings[last][s], rings[last][s + 1]]);
        }
    }

    /// Emit a watertight lathe revolution around Y from a closed `(r, y)` profile running from
    /// bottom-center `(0, y_min)` around the outside up to top-center `(0, y_max)`.
    fn push_lathe_closed(&mut self, profile: &[(f32, f32)], sides: usize) {
        let rings = profile.len();
        if rings < 3 {
            return;
        }
        let mut arc = vec![0.0f32; rings];
        for i in 1..rings {
            arc[i] = arc[i - 1] + (profile[i].0 - profile[i - 1].0).hypot(profile[i].1 - profile[i - 1].1);
        }
        let mut ring_idx: Vec<Vec<u32>> = Vec::with_capacity(rings);
        for (ri, &(r, y)) in profile.iter().enumerate() {
            let (rp, yp) = profile[ri.saturating_sub(1)];
            let (rn, yn) = profile[(ri + 1).min(rings - 1)];
            let (dr, dy) = (rn - rp, yn - yp);
            let l = dr.hypot(dy).max(1e-6);
            let (nr, ny) = (dy / l, -dr / l);
            if r <= 1e-5 {
                let idx = self.positions.len() as u32;
                self.positions.push([0.0, y, 0.0]);
                self.normals.push([0.0, if ri == 0 { -1.0 } else { 1.0 }, 0.0]);
                self.uvs.push([0.5, arc[ri] * 2.0]);
                ring_idx.push(vec![idx]);
            } else {
                let mut idxs = Vec::with_capacity(sides);
                for s in 0..sides {
                    let a = TAU * (s as f32) / (sides as f32);
                    let (ca, sa) = (a.cos(), a.sin());
                    let idx = self.positions.len() as u32;
                    self.positions.push([r * ca, y, r * sa]);
                    self.normals.push(norm([nr * ca, ny, nr * sa]));
                    self.uvs.push([s as f32 / sides as f32 * 2.0, arc[ri] * 2.0]);
                    idxs.push(idx);
                }
                ring_idx.push(idxs);
            }
        }
        for ri in 0..(rings - 1) {
            let a = &ring_idx[ri];
            let c = &ring_idx[ri + 1];
            if a.len() == 1 && c.len() > 1 {
                for s in 0..sides {
                    let sn = (s + 1) % sides;
                    self.indices.push([a[0], c[s], c[sn]]);
                }
            } else if a.len() > 1 && c.len() == 1 {
                for s in 0..sides {
                    let sn = (s + 1) % sides;
                    self.indices.push([a[s], c[0], a[sn]]);
                }
            } else if a.len() > 1 && c.len() > 1 {
                for s in 0..sides {
                    let sn = (s + 1) % sides;
                    self.indices.push([a[s], c[s], c[sn]]);
                    self.indices.push([a[s], c[sn], a[sn]]);
                }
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

/// Emit a watertight curved hanging fabric panel slab (`x0..x1`, `y_top` down to `y_bot`)
/// with gentle single-arch breeze curve in Z and thickened bottom hem fold.
#[allow(clippy::too_many_arguments)]
fn push_noren_flap(
    b: &mut MeshBuild,
    x0: f32,
    x1: f32,
    y_top: f32,
    y_bot: f32,
    breeze_amp: f32,
    phase: f32,
    thick: f32,
) {
    let segs = 6usize;
    let ht = thick * 0.5;
    let mut ys = Vec::with_capacity(segs + 1);
    let mut zs = Vec::with_capacity(segs + 1);
    for i in 0..=segs {
        let t = i as f32 / segs as f32;
        let y = y_top + (y_bot - y_top) * t;
        // Gentle monotonic breeze sway (zero multi-inflection ripples!)
        let z = breeze_amp * (t * t) * (1.0 + 0.25 * phase.sin());
        ys.push(y);
        zs.push(z);
    }

    for i in 0..segs {
        let (y0, y1) = (ys[i], ys[i + 1]);
        let (z0, z1) = (zs[i], zs[i + 1]);
        // Front (+Z) & back (-Z) quads
        b.push_quad([x0, y1, z1 + ht], [x1, y1, z1 + ht], [x1, y0, z0 + ht], [x0, y0, z0 + ht], 0.35);
        b.push_quad([x1, y1, z1 - ht], [x0, y1, z1 - ht], [x0, y0, z0 - ht], [x1, y0, z0 - ht], 0.35);
        // Left (-X) & right (+X) thickness edges
        b.push_quad([x0, y1, z1 - ht], [x0, y1, z1 + ht], [x0, y0, z0 + ht], [x0, y0, z0 - ht], 0.35);
        b.push_quad([x1, y1, z1 + ht], [x1, y1, z1 - ht], [x1, y0, z0 - ht], [x1, y0, z0 + ht], 0.35);
    }
    // Top cap (+Y) and bottom cap (-Y) closing the flap watertightly
    b.push_quad(
        [x0, ys[0], zs[0] + ht],
        [x1, ys[0], zs[0] + ht],
        [x1, ys[0], zs[0] - ht],
        [x0, ys[0], zs[0] - ht],
        0.35,
    );
    b.push_quad(
        [x0, ys[segs], zs[segs] - ht],
        [x1, ys[segs], zs[segs] - ht],
        [x1, ys[segs], zs[segs] + ht],
        [x0, ys[segs], zs[segs] + ht],
        0.35,
    );
    // Thickened sewn bottom hem fold bar
    let hem_h = 0.028f32;
    b.push_box(
        [x0, y_bot - 0.002, zs[segs] - ht - 0.003],
        [x1, y_bot + hem_h, zs[segs] + ht + 0.003],
        0.35,
    );
}

/// Build a complete watertight Japanese `noren` storefront curtain:
/// bamboo rod with node rings, wrought-iron end brackets, rod loops, header, and split curved flaps.
pub(crate) fn build_noren_meshes(
    wide: f32,
    drop: f32,
    panels: usize,
    seed: u64,
) -> Res<(MeshData, MeshData, MeshData)> {
    if !wide.is_finite() || !(0.40..=6.0).contains(&wide) {
        return Err("noren_curtain: wide must be finite in 0.40..=6.0 m".into());
    }
    if !drop.is_finite() || !(0.25..=3.0).contains(&drop) {
        return Err("noren_curtain: drop must be finite in 0.25..=3.0 m".into());
    }
    if !(1..=12).contains(&panels) {
        return Err("noren_curtain: panels must be in 1..=12".into());
    }

    let hw = wide * 0.5;
    let rod_y = drop;
    let rod_r = 0.016f32;
    let rod_hw = hw + 0.12;

    // 1. Bamboo rod + raised bamboo node collars
    let mut bamboo = MeshBuild::default();
    bamboo.push_cyl_x(-rod_hw, rod_hw, rod_y, 0.0, rod_r, 16);
    let mut nx = -rod_hw + 0.22;
    while nx < rod_hw - 0.16 {
        bamboo.push_cyl_x(nx - 0.009, nx + 0.009, rod_y, 0.0, rod_r * 1.18, 16);
        nx += 0.28;
    }

    // 2. Wrought-iron end brackets gripping both ends of the bamboo rod
    let mut iron = MeshBuild::default();
    for &bx in &[-hw - 0.06, hw + 0.06] {
        // Wall-mount vertical backplate
        iron.push_box([bx - 0.022, rod_y - 0.055, -0.075], [bx + 0.022, rod_y + 0.045, -0.058], 0.3);
        // Horizontal bracket arm + U-cradle around rod
        iron.push_box([bx - 0.012, rod_y - 0.026, -0.058], [bx + 0.012, rod_y - 0.010, 0.022], 0.3);
        iron.push_box([bx - 0.012, rod_y - 0.010, 0.012], [bx + 0.012, rod_y + 0.018, 0.024], 0.3);
        iron.push_box([bx - 0.012, rod_y - 0.010, -0.024], [bx + 0.012, rod_y + 0.018, -0.012], 0.3);
    }

    // 3. Hanging fabric header, rod-sleeve loops (`chichi`), and split curved flaps
    let mut cloth = MeshBuild::default();
    let header_bot = rod_y - (drop * 0.17).clamp(0.06, 0.18);
    let header_top = rod_y - rod_r * 0.6;
    cloth.push_box([-hw, header_bot, -0.006], [hw, header_top, 0.006], 0.35);

    // Rod-sleeve loops (`chichi`) wrapping over the bamboo rod
    let loops = (panels + 1).max(3);
    for li in 0..loops {
        let lx = -hw + 0.03 + (wide - 0.06) * (li as f32 / (loops - 1) as f32);
        cloth.push_box([lx - 0.016, header_top - 0.01, -rod_r - 0.005], [lx + 0.016, rod_y + rod_r + 0.006, rod_r + 0.005], 0.3);
    }

    // Split hanging flaps with gentle organic breeze sway + thickened hem
    let slit = (wide * 0.016).clamp(0.014, 0.028);
    let flap_w = (wide - slit * (panels - 1) as f32) / panels as f32;
    for pi in 0..panels {
        let x0 = -hw + pi as f32 * (flap_w + slit);
        let x1 = x0 + flap_w;
        let phase = (seed as f32) * 1.7 + (pi as f32) * 0.95;
        let amp = 0.024 + 0.016 * (phase * 0.7).cos().abs();
        push_noren_flap(&mut cloth, x0, x1, header_bot + 0.006, 0.0, amp, phase, 0.010);
    }

    Ok((bamboo.finish(), iron.finish(), cloth.finish()))
}

/// Build a complete watertight Japanese `chochin` paper lantern:
/// ribbed oval glowing `washi` body, dark lacquer top/bottom rims, hanging bail wire & bottom finial.
pub(crate) fn build_chochin_meshes(
    height: f32,
    radius: f32,
    ribbed: bool,
) -> Res<(MeshData, MeshData, MeshData)> {
    if !height.is_finite() || !(0.18..=2.5).contains(&height) {
        return Err("chochin_lantern: height must be finite in 0.18..=2.5 m".into());
    }
    if !radius.is_finite() || !(0.06..=1.2).contains(&radius) {
        return Err("chochin_lantern: radius must be finite in 0.06..=1.2 m".into());
    }

    let rim_h = (height * 0.075).clamp(0.018, 0.055);
    let body_y0 = rim_h;
    let body_y1 = height - rim_h;
    let body_h = (body_y1 - body_y0).max(0.10);
    let neck_r = radius * 0.54;

    // 1. Glowing oval `washi` paper body (smooth or gently bamboo-ribbed!)
    let mut paper = MeshBuild::default();
    let segs = if ribbed { 28usize } else { 16usize };
    let mut prof = Vec::with_capacity(segs + 3);
    prof.push((0.0, body_y0));
    for i in 0..=segs {
        let t = i as f32 / segs as f32;
        let y = body_y0 + body_h * t;
        // Classic oval chochin swell: sin(pi*t)^0.68
        let swell = (PI * t).sin().max(0.0).powf(0.68);
        let rib = if ribbed {
            let w = (t * 7.0 * TAU).sin().abs();
            0.0038 * w * swell
        } else {
            0.0
        };
        let r = neck_r + (radius - neck_r) * swell + rib;
        prof.push((r, y));
    }
    prof.push((0.0, body_y1));
    paper.push_lathe_closed(&prof, 28);

    // 2. Dark `urushi` lacquer top & bottom rims + hanging iron bail wire
    let mut lacquer = MeshBuild::default();
    // Bottom rim collar
    lacquer.push_cyl_y(0.0, 0.0, 0.0, rim_h * 1.15, neck_r * 1.06, neck_r * 1.10, 28);
    // Top rim collar
    lacquer.push_cyl_y(0.0, 0.0, body_y1 - rim_h * 0.15, height, neck_r * 1.10, neck_r * 1.04, 28);
    // Hanging arched bail wire rising cleanly above top rim
    let bail_h = (radius * 0.68).clamp(0.06, 0.22);
    let bail_pts: Vec<V3> = (0..=10)
        .map(|i| {
            let a = PI * (i as f32) / 10.0;
            [neck_r * 0.82 * a.cos(), height - 0.005 + bail_h * a.sin(), 0.0]
        })
        .collect();
    lacquer.push_tube(&bail_pts, 0.0045, 8);

    // 3. Warm brass top hanging eyelet & bottom finial cap
    let mut brass = MeshBuild::default();
    let ring_y = height + bail_h + 0.018;
    let ring_pts: Vec<V3> = (0..=12)
        .map(|i| {
            let a = TAU * (i as f32) / 12.0;
            [0.016 * a.cos(), ring_y + 0.016 * a.sin(), 0.0]
        })
        .collect();
    brass.push_tube(&ring_pts, 0.0035, 8);
    brass.push_cyl_y(0.0, 0.0, -0.022, 0.004, 0.012, 0.022, 16);

    Ok((paper.finish(), lacquer.finish(), brass.finish()))
}

/// Build a complete watertight mortised Japanese cedar slat bench with chamfered legs,
/// lower stretcher rail, and brushed brass corner brackets (seated flush on `y = 0`).
pub(crate) fn build_wooden_bench_meshes(wide: f32, seat_h: f32) -> Res<(MeshData, MeshData)> {
    if !wide.is_finite() || !(0.60..=4.0).contains(&wide) {
        return Err("wooden_bench: wide must be finite in 0.60..=4.0 m".into());
    }
    if !seat_h.is_finite() || !(0.28..=0.75).contains(&seat_h) {
        return Err("wooden_bench: seat_h must be finite in 0.28..=0.75 m".into());
    }

    let hw = wide * 0.5;
    let depth = 0.42f32;
    let hd = depth * 0.5;
    let slat_t = 0.036f32;
    let leg_w = 0.056f32;
    let leg_x = hw - 0.14;
    let bearer_y1 = seat_h - slat_t;
    let bearer_y0 = bearer_y1 - 0.055;
    let stretch_y0 = seat_h * 0.30;
    let stretch_y1 = stretch_y0 + 0.044;

    let mut wood = MeshBuild::default();
    // 4 mortised horizontal cedar seat slats
    let slats = 4usize;
    let gap = 0.014f32;
    let slat_d = (depth - gap * (slats - 1) as f32) / slats as f32;
    for i in 0..slats {
        let z0 = -hd + i as f32 * (slat_d + gap);
        let z1 = z0 + slat_d;
        wood.push_box([-hw, bearer_y1, z0], [hw, seat_h, z1], 0.55);
    }

    // Left & right leg frames (4 grounded legs + 2 cross-bearers + 2 side stretchers)
    for &lx in &[-leg_x, leg_x] {
        // Front & back legs seated strictly on y = 0
        wood.push_box([lx - leg_w * 0.5, 0.0, hd - 0.085], [lx + leg_w * 0.5, bearer_y1, hd - 0.085 + leg_w], 0.45);
        wood.push_box([lx - leg_w * 0.5, 0.0, -hd + 0.085 - leg_w], [lx + leg_w * 0.5, bearer_y1, -hd + 0.085], 0.45);
        // Upper cross-bearer under slats
        wood.push_box([lx - leg_w * 0.48, bearer_y0, -hd + 0.025], [lx + leg_w * 0.48, bearer_y1, hd - 0.025], 0.45);
        // Side lower stretcher connecting front & back leg
        wood.push_box([lx - leg_w * 0.38, stretch_y0, -hd + 0.085], [lx + leg_w * 0.38, stretch_y1, hd - 0.085], 0.45);
    }
    // Central longitudinal tie stretcher rail between left & right leg frames
    wood.push_box([-leg_x, stretch_y0 + 0.004, -0.024], [leg_x, stretch_y1 - 0.004, 0.024], 0.55);
    // Longitudinal apron rail directly under seat slats
    wood.push_box([-leg_x, bearer_y0 + 0.008, -0.020], [leg_x, bearer_y1, 0.020], 0.55);

    // Brushed brass L-shaped corner brackets securing leg frames to seat bearers
    let mut brass = MeshBuild::default();
    for &lx in &[-leg_x, leg_x] {
        let sign = if lx < 0.0 { 1.0f32 } else { -1.0f32 };
        let x_in = lx + sign * (leg_w * 0.5);
        let (bx0, bx1) = if sign > 0.0 { (x_in, x_in + 0.048) } else { (x_in - 0.048, x_in) };
        let (vx0, vx1) = if sign > 0.0 { (x_in, x_in + 0.008) } else { (x_in - 0.008, x_in) };
        for &sz in &[-hd + 0.085 - leg_w * 0.5, hd - 0.085 + leg_w * 0.5] {
            // Horizontal bracket flange under seat
            brass.push_box([bx0, bearer_y1 - 0.008, sz - 0.016], [bx1, bearer_y1, sz + 0.016], 0.2);
            // Vertical bracket leg along post
            brass.push_box([vx0, bearer_y0 - 0.024, sz - 0.016], [vx1, bearer_y1, sz + 0.016], 0.2);
        }
    }

    Ok((wood.finish(), brass.finish()))
}

/// Build a complete watertight cylindrical steel streetscape `guard_bollard` with chamfered cap,
/// heavy circular base flange + 4 anchor bolts, and twin high-visibility reflective bands.
pub(crate) fn build_bollard_meshes(height: f32) -> Res<(MeshData, MeshData, MeshData)> {
    if !height.is_finite() || !(0.35..=2.0).contains(&height) {
        return Err("guard_bollard: height must be finite in 0.35..=2.0 m".into());
    }

    let post_r = 0.058f32;
    let flange_r = 0.108f32;
    let flange_h = 0.020f32;
    let cap_h = 0.028f32;

    // 1. Main painted cylindrical steel shaft + chamfered domed top cap
    let mut post = MeshBuild::default();
    post.push_cyl_y(0.0, 0.0, flange_h, height - cap_h, post_r, post_r, 28);
    post.push_cyl_y(0.0, 0.0, height - cap_h, height - cap_h * 0.35, post_r, post_r * 0.86, 28);
    post.push_cyl_y(0.0, 0.0, height - cap_h * 0.35, height, post_r * 0.86, post_r * 0.45, 28);

    // 2. Heavy dark steel base flange + 4 hex anchor bolts seated flush on y = 0
    let mut base = MeshBuild::default();
    base.push_cyl_y(0.0, 0.0, 0.0, flange_h, flange_r, flange_r * 0.96, 28);
    let bolt_ring = (post_r + flange_r) * 0.52;
    for k in 0..4 {
        let a = PI * 0.25 + (k as f32) * (PI * 0.5);
        base.push_cyl_y(bolt_ring * a.cos(), bolt_ring * a.sin(), flange_h, flange_h + 0.014, 0.011, 0.011, 6);
    }

    // 3. Twin high-visibility white reflective bands near top of bollard
    let mut refl = MeshBuild::default();
    let b1 = height - cap_h - 0.095;
    let b2 = height - cap_h - 0.175;
    refl.push_cyl_y(0.0, 0.0, b1, b1 + 0.048, post_r + 0.0022, post_r + 0.0022, 28);
    refl.push_cyl_y(0.0, 0.0, b2, b2 + 0.048, post_r + 0.0022, post_r + 0.0022, 28);

    Ok((post.finish(), base.finish(), refl.finish()))
}

fn mat_look(
    id: &str,
    name: &str,
    repeat: f32,
    c1: [f32; 3],
    c2: [f32; 3],
    emissive: Option<[f32; 3]>,
    size: u32,
) -> Look {
    let mut material = json!({
        "base_color": [1.0, 1.0, 1.0, 1.0],
        "metallic": 1.0,
        "roughness": 1.0
    });
    if let Some(em) = emissive {
        material["emissive"] = json!(em);
    }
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
        material,
        base: None,
    }
}

fn mesh_piece(run: &mut Run, md: MeshData, look: Look) -> Piece {
    let (lo32, hi32) = md.bounds();
    let lo = [lo32[0] as f64, lo32[1] as f64, lo32[2] as f64];
    let hi = [hi32[0] as f64, hi32[1] as f64, hi32[2] as f64];
    let mut p = Piece::new(json!({"op": "raw_mesh", "mesh": md}), lo, hi);
    p.material = Some(run.look(look));
    p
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

pub(crate) fn call(run: &mut Run, name: &str, v: Vec<Val>) -> Res<Val> {
    match name {
        "noren_curtain" => {
            let wide = opt_num(v.first(), 1.55)? as f32;
            let drop = opt_num(v.get(1), 0.68)? as f32;
            let panels_f = opt_num(v.get(2), 4.0)?;
            if !panels_f.is_finite() || !(1.0..=12.0).contains(&panels_f) {
                return Err("noren_curtain: panels must be in 1..=12".into());
            }
            let seed_f = opt_num(v.get(3), 1.0)?;
            if !seed_f.is_finite() || seed_f < 0.0 {
                return Err("noren_curtain: seed must be finite and >= 0".into());
            }
            let seed = seed_f.round() as u64;
            let (bamboo, iron, cloth) = build_noren_meshes(wide, drop, panels_f.round() as usize, seed)?;
            let (c1, c2, tag) = match seed % 3 {
                0 => ([0.48, 0.14, 0.13], [0.34, 0.09, 0.09], "madder"),
                1 => ([0.09, 0.17, 0.29], [0.06, 0.11, 0.20], "indigo"),
                _ => ([0.16, 0.28, 0.20], [0.10, 0.19, 0.13], "matcha"),
            };
            let pieces = vec![
                mesh_piece(run, bamboo, mat_look("prop_bamboo", "wood", 0.4, [0.72, 0.58, 0.32], [0.50, 0.38, 0.19], None, 512)),
                mesh_piece(run, iron, mat_look("prop_iron", "cast_iron", 0.25, [0.22, 0.23, 0.25], [0.14, 0.15, 0.16], None, 512)),
                mesh_piece(run, cloth, mat_look(&format!("prop_noren_{tag}"), "cloth", 0.18, c1, c2, None, 512)),
            ];
            Ok(Val::Shape(pieces.into()))
        }
        "chochin_lantern" => {
            let h = opt_num(v.first(), 0.52)? as f32;
            let r = opt_num(v.get(1), (h as f64) * 0.33)? as f32;
            let ribbed = opt_num(v.get(2), 1.0)? != 0.0;
            let (paper, lacquer, brass) = build_chochin_meshes(h, r, ribbed)?;
            let pieces = vec![
                mesh_piece(
                    run,
                    paper,
                    mat_look(
                        "prop_chochin_washi",
                        "plaster",
                        0.30,
                        [0.96, 0.89, 0.74],
                        [0.86, 0.76, 0.58],
                        Some([0.62, 0.40, 0.14]),
                        512,
                    ),
                ),
                mesh_piece(run, lacquer, mat_look("prop_chochin_lacquer", "cast_iron", 0.25, [0.14, 0.13, 0.13], [0.08, 0.08, 0.08], None, 512)),
                mesh_piece(run, brass, mat_look("prop_brass", "brushed_steel", 0.2, [0.80, 0.64, 0.26], [0.62, 0.48, 0.18], None, 512)),
            ];
            Ok(Val::Shape(pieces.into()))
        }
        "wooden_bench" => {
            let wide = opt_num(v.first(), 1.50)? as f32;
            let seat_h = opt_num(v.get(1), 0.44)? as f32;
            let (wood, brass) = build_wooden_bench_meshes(wide, seat_h)?;
            let pieces = vec![
                mesh_piece(run, wood, mat_look("prop_bench_cedar", "wood", 0.55, [0.56, 0.36, 0.20], [0.36, 0.22, 0.11], None, 512)),
                mesh_piece(run, brass, mat_look("prop_brass", "brushed_steel", 0.2, [0.80, 0.64, 0.26], [0.62, 0.48, 0.18], None, 512)),
            ];
            Ok(Val::Shape(pieces.into()))
        }
        "guard_bollard" => {
            let h = opt_num(v.first(), 0.82)? as f32;
            let hex = opt_text(v.get(1), "#e0b422")?;
            let rgb64 = color(hex, false).map_err(|e| format!("guard_bollard: {e}"))?;
            let c1 = [rgb64[0] as f32, rgb64[1] as f32, rgb64[2] as f32];
            let c2 = [c1[0] * 0.78, c1[1] * 0.78, c1[2] * 0.78];
            let (post, base, refl) = build_bollard_meshes(h)?;
            let tag = hex.trim_start_matches('#').to_lowercase();
            let pieces = vec![
                mesh_piece(run, post, mat_look(&format!("prop_bollard_{tag}"), "paint", 0.4, c1, c2, None, 512)),
                mesh_piece(run, base, mat_look("prop_bollard_base", "cast_iron", 0.25, [0.22, 0.23, 0.25], [0.14, 0.15, 0.16], None, 512)),
                mesh_piece(
                    run,
                    refl,
                    mat_look(
                        "prop_bollard_refl",
                        "paint",
                        0.2,
                        [0.95, 0.96, 0.98],
                        [0.86, 0.88, 0.90],
                        Some([0.22, 0.24, 0.26]),
                        256,
                    ),
                ),
            ];
            Ok(Val::Shape(pieces.into()))
        }
        _ => Err(format!("unknown prop function {name}")),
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
    fn all_street_props_are_watertight_positive_volume_and_reject_nan() {
        let (nb, ni, nc) = build_noren_meshes(1.55, 0.68, 4, 1).expect("noren");
        for (name, m) in [("noren_bamboo", &nb), ("noren_iron", &ni), ("noren_cloth", &nc)] {
            assert_eq!(open_edges(m), 0, "{name} must be watertight");
            assert!(signed_volume(m) > 0.0, "{name} must have positive signed volume");
        }

        let (cp, cl, cb) = build_chochin_meshes(0.52, 0.17, true).expect("chochin");
        for (name, m) in [("chochin_paper", &cp), ("chochin_lacquer", &cl), ("chochin_brass", &cb)] {
            assert_eq!(open_edges(m), 0, "{name} must be watertight");
            assert!(signed_volume(m) > 0.0, "{name} must have positive signed volume");
        }

        let (bw, bb) = build_wooden_bench_meshes(1.50, 0.44).expect("bench");
        for (name, m) in [("bench_wood", &bw), ("bench_brass", &bb)] {
            assert_eq!(open_edges(m), 0, "{name} must be watertight");
            assert!(signed_volume(m) > 0.0, "{name} must have positive signed volume");
        }

        let (bp, bbase, bre) = build_bollard_meshes(0.82).expect("bollard");
        for (name, m) in [("bollard_post", &bp), ("bollard_base", &bbase), ("bollard_refl", &bre)] {
            assert_eq!(open_edges(m), 0, "{name} must be watertight");
            assert!(signed_volume(m) > 0.0, "{name} must have positive signed volume");
        }

        // Strict NaN / Inf / out-of-range guards
        assert!(build_noren_meshes(f32::NAN, 0.68, 4, 1).is_err());
        assert!(build_noren_meshes(1.5, -0.5, 4, 1).is_err());
        assert!(build_noren_meshes(1.5, 0.68, 0, 1).is_err());
        assert!(build_chochin_meshes(f32::INFINITY, 0.17, true).is_err());
        assert!(build_wooden_bench_meshes(-1.0, 0.44).is_err());
        assert!(build_bollard_meshes(f32::NAN).is_err());
    }

    #[test]
    fn street_prop_words_compile_from_rz() {
        let src = r##"
let n = noren_curtain(1.55m, 0.68m, 4, 1) |> move(0m, 1.35m, -0.35m)
let l = chochin_lantern(0.52m, 0.17m, 1) |> move(1.15m, 1.35m, -0.15m)
let b = wooden_bench(1.50m, 0.44m) |> move(0m, 0m, 0.20m)
let g = guard_bollard(0.82m, "#e0b422") |> move(-1.15m, 0m, 0.25m)
show n + l + b + g
"##;
        let cmds = crate::compile(src, &[]).expect("street props compile");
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
fn dot_props_lathe_bottom_cap_oriented() {
    let profile=[(0.0,0.0),(1.0,0.0),(1.0,1.0),(0.0,1.0)];
    for sides in [3,4,24,28] {
        let mut b=MeshBuild::default();b.push_lathe_closed(&profile,sides);let m=b.finish();
        assert_outward_lathe_caps(&m,sides,false);
        assert_eq!(m.normals[0],[0.,-1.,0.]);
        assert_eq!(*m.normals.last().unwrap(),[0.,1.,0.]);
    }
}
}
