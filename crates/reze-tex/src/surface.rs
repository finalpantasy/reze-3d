//! Building surfaces (`{"kind":"surface"}`): brick, planks, wood, stone, concrete, checker,
//! plaster and roof tile. One repeat covers `scale` metres (default 1, which matches the default
//! box UVs of one unit per metre), features keep their real size, and every feature count is a
//! whole number per repeat, so the maps tile without seams.
//!
//! Texel space: `u` runs along courses, boards and grain; `v` runs up a box-projected wall.

use crate::noise::{hash2_u32, tile_aniso_fbm, tile_fbm};
use reze_types::SurfacePattern;
use std::f32::consts::TAU;

/// One sample: how far from `color_a` toward `color_b`, per-channel brightness, height in
/// `[0, 1]` (1 = proudest) and roughness.
pub(crate) struct Texel {
    pub mix: f32,
    pub light: [f32; 3],
    pub height: f32,
    pub rough: f32,
}

pub(crate) struct Surface {
    pattern: SurfacePattern,
    /// Metres covered by one repeat.
    scale: f32,
    /// Metres between two neighbouring texels, for anti-aliased edges.
    px: f32,
    seed: u64,
}

pub(crate) fn default_colors(p: SurfacePattern) -> ([f32; 3], [f32; 3]) {
    use SurfacePattern::*;
    match p {
        Brick => ([0.62, 0.29, 0.21], [0.73, 0.70, 0.64]),
        Planks => ([0.64, 0.46, 0.28], [0.34, 0.21, 0.12]),
        Wood => ([0.70, 0.50, 0.30], [0.40, 0.23, 0.12]),
        Stone => ([0.55, 0.52, 0.46], [0.74, 0.71, 0.63]),
        Concrete => ([0.64, 0.63, 0.60], [0.44, 0.43, 0.41]),
        Checker => ([0.86, 0.85, 0.81], [0.14, 0.14, 0.15]),
        Plaster => ([0.87, 0.83, 0.74], [0.71, 0.66, 0.57]),
        RoofTile => ([0.66, 0.31, 0.19], [0.34, 0.19, 0.14]),
    }
}

/// Depth in metres of height 0..1.
pub(crate) fn relief_m(p: SurfacePattern) -> f32 {
    use SurfacePattern::*;
    match p {
        Brick => 0.008,
        Planks => 0.004,
        Wood => 0.002,
        Stone => 0.016,
        Concrete => 0.004,
        Checker => 0.0015,
        Plaster => 0.004,
        RoofTile => 0.035,
    }
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Shortest signed distance between two positions on the unit circle.
fn wrap(d: f32) -> f32 {
    d - d.round()
}

impl Surface {
    pub(crate) fn new(pattern: SurfacePattern, scale: f32, size: u32, seed: u64) -> Self {
        Self {
            pattern,
            scale,
            px: scale / size.max(1) as f32,
            seed,
        }
    }

    /// Whole number of features of nominal size `metres` in one repeat.
    fn count(&self, metres: f32) -> i32 {
        (self.scale / metres).round().max(1.0) as i32
    }

    fn even_count(&self, metres: f32) -> i32 {
        ((self.scale / metres / 2.0).round().max(1.0) as i32) * 2
    }

    /// Noise frequency per repeat for `per_m` cells per metre.
    fn f(&self, per_m: f32) -> u32 {
        (self.scale * per_m).round().max(1.0) as u32
    }

    fn fbm(&self, u: f32, v: f32, per_m: f32, octaves: u32, k: u64) -> f32 {
        tile_fbm(u, v, self.f(per_m), octaves, self.seed.wrapping_add(k))
    }

    fn streak(&self, u: f32, v: f32, along: f32, across: f32, k: u64) -> f32 {
        let s = self.seed.wrapping_add(k);
        tile_aniso_fbm(u, v, self.f(along), self.f(across), 3, s)
    }

    fn rnd(&self, i: i32, j: i32, ni: i32, nj: i32, k: u64) -> f32 {
        hash2_u32(i, j, ni, nj, self.seed.wrapping_add(k.wrapping_mul(0x9E37_79B9)))
    }

    /// 0 inside the joint, 1 on the face, for a joint of half width `half` metres.
    fn face(&self, edge_dist: f32, half: f32) -> f32 {
        smooth(half - self.px, half + self.px, edge_dist)
    }

    pub(crate) fn texel(&self, u: f32, v: f32) -> Texel {
        use SurfacePattern::*;
        match self.pattern {
            Brick => self.brick(u, v),
            Planks => self.planks(u, v),
            Wood => self.wood(u, v),
            Stone => self.stone(u, v),
            Concrete => self.concrete(u, v),
            Checker => self.checker(u, v),
            Plaster => self.plaster(u, v),
            RoofTile => self.roof_tile(u, v),
        }
    }

    fn brick(&self, u: f32, v: f32) -> Texel {
        let (cols, rows) = (self.count(0.225), self.even_count(0.075));
        let y = v * rows as f32;
        let row = y.floor() as i32;
        let x = u * cols as f32 + 0.5 * row.rem_euclid(2) as f32;
        let col = x.floor() as i32;
        let (a, b) = (x - x.floor(), y - y.floor());
        let (w, h) = (self.scale / cols as f32, self.scale / rows as f32);
        let ragged = (self.fbm(u, v, 45.0, 3, 1) - 0.5) * 0.007;
        let d = (a.min(1.0 - a) * w).min(b.min(1.0 - b) * h) + ragged;
        let face = self.face(d, 0.0055);
        let id = |k| self.rnd(col, row, cols, rows, k);
        let grain = self.fbm(u, v, 70.0, 3, 2);
        let blotch = self.fbm(u, v, 14.0, 3, 3);
        let burnt = if id(11) > 0.82 { 0.22 } else { 0.0 };
        let pit = smooth(0.70, 0.80, self.fbm(u, v, 110.0, 2, 4));
        let tone = (0.80 + 0.38 * id(9) - burnt + (blotch - 0.5) * 0.40 + (grain - 0.5) * 0.30)
            * (1.0 - 0.18 * pit);
        let warm = (id(10) - 0.5) * 0.12;
        let sand = 0.92 + (grain - 0.5) * 0.45;
        let pick = |f: f32, m: f32| m + (f - m) * face;
        Texel {
            mix: 1.0 - face,
            light: [
                pick(tone * (1.0 + warm * 0.5), sand),
                pick(tone, sand),
                pick(tone * (1.0 - warm), sand),
            ],
            height: pick(
                0.62 + 0.22 * smooth(0.004, 0.012, d) + (grain - 0.5) * 0.22 + (id(12) - 0.5) * 0.16
                    - 0.2 * pit,
                0.12 + grain * 0.16,
            ),
            rough: pick(0.80 + (blotch - 0.5) * 0.3 - burnt * 0.5, 0.94 + (grain - 0.5) * 0.1),
        }
    }

    /// Grain lines along `u`; `across` is metres across the grain and `phase` shifts the lines.
    /// `knot` is (position along `u`, metres across from its centre). Returns (darkness, knot).
    #[allow(clippy::too_many_arguments)]
    fn grain(
        &self,
        u: f32,
        v: f32,
        across: f32,
        phase: f32,
        knot: Option<(f32, f32)>,
        k: u64,
    ) -> (f32, f32) {
        let warp = self.streak(u, v, 2.0, 9.0, k + 1) - 0.5;
        let (mut bend, mut dark) = (0.0, 0.0);
        if let Some((ku, dy)) = knot {
            let dx = wrap(u - ku) * self.scale;
            let r = (dx / 0.026).hypot(dy / 0.011);
            // Lines part around the knot; smooth through its centre line.
            bend = 1.6 * (-r * r / 7.0).exp() * (dy / 0.006).tanh();
            dark = 1.0 - smooth(0.6, 1.25, r);
        }
        let ring = ((across * 55.0 + warp * 7.0 + phase + bend) * TAU).sin() * 0.5 + 0.5;
        let fine = self.streak(u, v, 5.0, 220.0, k + 2);
        let broad = self.streak(u, v, 1.5, 24.0, k + 3);
        let t = ring.powi(4) * (0.25 + 0.75 * broad) + (fine - 0.5) * 0.85 + (broad - 0.5) * 0.5;
        (t.clamp(0.0, 1.0), dark)
    }

    fn planks(&self, u: f32, v: f32) -> Texel {
        let n = self.count(0.14);
        let y = v * n as f32;
        let row = y.floor() as i32;
        let b = y - y.floor();
        let w = self.scale / n as f32;
        let id = |k| self.rnd(0, row, 1, n, k);
        let joint = id(1);
        let along = wrap(u - joint) * self.scale;
        let edge = (b.min(1.0 - b) * w).min(along.abs());
        let face = self.face(edge, 0.0022);
        // Each board takes its own stretch of grain.
        let shift = id(5);
        let knot = (id(2) > 0.55)
            .then(|| (joint + shift + 0.25 + 0.5 * id(3), (b - 0.3 - 0.4 * id(4)) * w));
        let k = 37 * row.rem_euclid(n) as u64;
        let (t, dark) = self.grain(u + shift, v, b * w, id(6) * 5.0, knot, k);
        // Nail heads either side of the butt joint.
        let nail_x = (along.abs() - 0.022).abs();
        let nail_y = ((b - 0.5).abs() - 0.27).abs() * w;
        let nail = 1.0 - smooth(0.0035 - self.px, 0.0035 + self.px, nail_x.hypot(nail_y));
        let tone = 0.80 + 0.36 * id(7) + (self.fbm(u, v, 6.0, 3, 8) - 0.5) * 0.18;
        let light = tone * (1.0 - 0.45 * dark) * (1.0 - 0.6 * nail) * (0.35 + 0.65 * face);
        let warm = (id(8) - 0.5) * 0.10;
        Texel {
            mix: (t * 0.85 + dark * 0.9 + (1.0 - face) * 0.8).min(1.0),
            light: [light * (1.0 + warm * 0.4), light, light * (1.0 - warm)],
            height: face * (0.66 + 0.22 * smooth(0.002, 0.008, edge) - t * 0.10 + (id(9) - 0.5) * 0.2),
            rough: 0.62 + t * 0.18 + (1.0 - face) * 0.3 - dark * 0.15 + (id(10) - 0.5) * 0.16,
        }
    }

    fn wood(&self, u: f32, v: f32) -> Texel {
        // two knots to a square metre, wherever they fall
        let bands = self.even_count(0.5);
        let knot = (0..bands)
            .map(|i| {
                let ku = self.rnd(i, 1, bands, 2, 20);
                let kv = (i as f32 + 0.4 + 0.3 * self.rnd(i, 1, bands, 2, 21)) / bands as f32;
                (ku, wrap(v - kv) * self.scale)
            })
            .min_by(|a, b| a.1.abs().total_cmp(&b.1.abs()));
        // Whole rings per repeat, so the grain closes on itself.
        let rings = (55.0 * self.scale).round().max(1.0);
        // broad swirls move the rings so no stripe runs straight across a wide board
        let swirl = (self.fbm(u, v, 1.3, 2, 42) - 0.5) * 2.0 * (self.scale - 1.0).clamp(0.0, 1.0);
        let (t, dark) = self.grain(u, v, v * rings / 55.0 + swirl * 0.045, 0.0, knot, 30);
        // gentler on wide boards, where this noise would read as a grid
        let uneven = if self.scale > 1.5 { 0.14 } else { 0.30 };
        let tone = 0.98 + (self.fbm(u, v, 3.0, 3, 40) - 0.5) * uneven;
        let light = tone * (1.0 - 0.45 * dark);
        Texel {
            mix: (t + dark * 0.9).min(1.0),
            light: [light; 3],
            height: 0.6 - t * 0.35 - dark * 0.2,
            rough: 0.48 + t * 0.30 + (self.fbm(u, v, 12.0, 3, 41) - 0.5) * 0.25,
        }
    }

    fn stone(&self, u: f32, v: f32) -> Texel {
        let (nx, ny) = (self.count(0.27), self.count(0.17));
        let (w, h) = (self.scale / nx as f32, self.scale / ny as f32);
        let wu = u + (self.fbm(u, v, 11.0, 3, 1) - 0.5) * 0.045 / self.scale;
        let wv = v + (self.fbm(u, v, 11.0, 3, 2) - 0.5) * 0.045 / self.scale;
        let (x, y) = (wu * nx as f32, wv * ny as f32);
        let (i, j) = (x.floor() as i32, y.floor() as i32);
        // Offset to a cell's seed point, in metres.
        let point = |ci: i32, cj: i32| {
            let odd = 0.5 * cj.rem_euclid(ny).rem_euclid(2) as f32;
            let sx = ci as f32 + odd + 0.15 + 0.7 * self.rnd(ci, cj, nx, ny, 13);
            let sy = cj as f32 + 0.3 + 0.4 * self.rnd(ci, cj, nx, ny, 14);
            ((sx - x) * w, (sy - y) * h)
        };
        let mut best = (f32::MAX, 0.0, 0.0, i, j);
        for cj in j - 2..=j + 2 {
            for ci in i - 2..=i + 2 {
                let (dx, dy) = point(ci, cj);
                let d = dx * dx + dy * dy;
                if d < best.0 {
                    best = (d, dx, dy, ci, cj);
                }
            }
        }
        let (_, ax, ay, bi, bj) = best;
        let mut edge = f32::MAX;
        for cj in bj - 2..=bj + 2 {
            for ci in bi - 2..=bi + 2 {
                if (ci, cj) == (bi, bj) {
                    continue;
                }
                let (dx, dy) = point(ci, cj);
                let (ex, ey) = (dx - ax, dy - ay);
                let len = ex.hypot(ey).max(1e-6);
                edge = edge.min(((ax + dx) * ex + (ay + dy) * ey) / (2.0 * len));
            }
        }
        let face = self.face(edge, 0.0075);
        let id = |k| self.rnd(bi, bj, nx, ny, k);
        let rock = self.fbm(u, v, 22.0, 4, 3);
        let grain = self.fbm(u, v, 90.0, 2, 4);
        let tone = 0.74 + 0.46 * id(15) + (rock - 0.5) * 0.55 + (grain - 0.5) * 0.30;
        let warm = (id(16) - 0.5) * 0.18;
        let sand = 0.94 + (grain - 0.5) * 0.45;
        let pick = |f: f32, m: f32| m + (f - m) * face;
        Texel {
            mix: 1.0 - face,
            light: [
                pick(tone * (1.0 + warm * 0.5), sand),
                pick(tone, sand),
                pick(tone * (1.0 - warm), sand),
            ],
            height: pick(
                0.40 + 0.30 * smooth(0.006, 0.040, edge) + (rock - 0.5) * 0.75 + (id(17) - 0.5) * 0.2,
                0.10 + grain * 0.18,
            ),
            rough: pick(0.78 + (rock - 0.5) * 0.4 + (id(18) - 0.5) * 0.16, 0.93),
        }
    }

    /// Cast concrete: cloudy patches, air holes, one formwork seam and two tie holes per repeat.
    fn concrete(&self, u: f32, v: f32) -> Texel {
        let cloud = self.fbm(u, v, 3.0, 5, 1);
        let mottle = self.fbm(u, v, 16.0, 3, 2);
        // each metre or so of formwork was poured a little darker or lighter
        let pour = (self.fbm(u, v, 0.8, 3, 9) - 0.5) * 0.18 * (self.scale - 1.0).clamp(0.0, 1.0);
        let sand = self.fbm(u, v, 120.0, 2, 3);
        let n = self.f(36.0) as i32;
        let (x, y) = (u * n as f32, v * n as f32);
        let (i, j) = (x.floor() as i32, y.floor() as i32);
        let mut pore = 0.0f32;
        if self.rnd(i, j, n, n, 4) > 0.86 {
            let cell = self.scale / n as f32;
            let r = (0.0012 + 0.0042 * self.rnd(i, j, n, n, 5).powi(2)).min(cell * 0.3);
            let dx = (x - x.floor() - 0.35 - 0.3 * self.rnd(i, j, n, n, 6)) * cell;
            let dy = (y - y.floor() - 0.35 - 0.3 * self.rnd(i, j, n, n, 7)) * cell;
            pore = 1.0 - smooth(r - self.px, r + self.px, dx.hypot(dy));
        }
        let panels = self.count(1.2) as f32;
        let seam_d = wrap(v * panels).abs() * self.scale / panels;
        let seam = 1.0 - smooth(0.001, 0.0045, seam_d);
        let tie_d = [0.25, 0.75]
            .iter()
            .map(|&tu| (wrap(u * panels - tu) * self.scale / panels).hypot(wrap(v * panels - 0.5) * self.scale / panels))
            .fold(f32::MAX, f32::min);
        let tie = 1.0 - smooth(0.014 - self.px, 0.014 + self.px, tie_d);
        let ring = (1.0 - smooth(0.001, 0.006, (tie_d - 0.019).abs())) * 0.5;
        let mix = (smooth(0.35, 0.72, cloud) * 0.55 + (mottle - 0.5) * 0.5).clamp(0.0, 1.0);
        let light = (1.0 + pour + (sand - 0.5) * 0.22)
            * (1.0 - 0.38 * pore)
            * (1.0 - 0.45 * tie)
            * (1.0 - 0.22 * seam)
            * (1.0 - 0.12 * ring);
        Texel {
            mix,
            light: [light; 3],
            height: 0.72 + (cloud - 0.5) * 0.2 + (sand - 0.5) * 0.14
                - 0.55 * pore
                - 0.7 * tie
                - 0.4 * seam,
            rough: 0.76 + (cloud - 0.5) * 0.5 + (sand - 0.5) * 0.15 + 0.15 * pore,
        }
    }

    fn checker(&self, u: f32, v: f32) -> Texel {
        let n = self.even_count(0.25);
        let (x, y) = (u * n as f32, v * n as f32);
        let (i, j) = (x.floor() as i32, y.floor() as i32);
        let (a, b) = (x - x.floor(), y - y.floor());
        let w = self.scale / n as f32;
        let d = a.min(1.0 - a).min(b.min(1.0 - b)) * w;
        let face = self.face(d, 0.0022);
        let odd = (i + j).rem_euclid(2) as f32;
        let id = self.rnd(i, j, n, n, 1);
        let cloud = self.fbm(u, v, 9.0, 4, 2);
        let speck = self.fbm(u, v, 110.0, 2, 3);
        let tone = 0.95 + (id - 0.5) * 0.12 + (cloud - 0.5) * 0.14 + (speck - 0.5) * 0.10;
        Texel {
            // Grout sits between the two square colours.
            mix: 0.45 + (odd - 0.45) * face,
            light: [1.0 + (tone - 1.0) * face - 0.12 * (1.0 - face); 3],
            height: face * (0.75 + 0.2 * smooth(0.002, 0.007, d)) + (speck - 0.5) * 0.04,
            rough: 0.93 + (0.36 + (cloud - 0.5) * 0.3 + (id - 0.5) * 0.12 - 0.93) * face,
        }
    }

    fn plaster(&self, u: f32, v: f32) -> Texel {
        let trowel = self.fbm(u, v, 5.0, 4, 1);
        let lumps = self.fbm(u, v, 30.0, 3, 2);
        let sand = self.fbm(u, v, 140.0, 2, 3);
        let stain = self.fbm(u, v, 2.0, 5, 4);
        // Ridges left by the trowel.
        let drag = self.fbm(u, v, 7.0, 3, 5) - 0.5;
        let stroke = 1.0 - smooth(0.0, 0.07, drag.abs());
        let light = 1.0 + (sand - 0.5) * 0.14 + (lumps - 0.5) * 0.10 + (trowel - 0.5) * 0.08 + 0.035 * stroke;
        Texel {
            mix: smooth(0.45, 0.80, stain) * 0.55,
            light: [light; 3],
            height: 0.5 + (trowel - 0.5) * 0.7 + (lumps - 0.5) * 0.45 + (sand - 0.5) * 0.3 + 0.22 * stroke,
            rough: 0.86 + (trowel - 0.5) * 0.4 + (sand - 0.5) * 0.15,
        }
    }

    /// Clay pantiles: rolls run up the slope, and each course's wavy lower edge (low `v`) lies
    /// over the course below.
    fn roof_tile(&self, u: f32, v: f32) -> Texel {
        // box UVs run v downward; the tile is drawn with low v at the bottom
        let v = 1.0 - v;
        let (cols, rows) = (self.count(0.2), self.count(0.27));
        let x = u * cols as f32;
        let col = x.floor() as i32;
        let a = x - x.floor();
        // 1 on the crown of the roll, 0 in the channel between two tiles.
        let roll = 0.5 - 0.5 * (a * TAU).cos();
        let y = v * rows as f32 + 0.14 * roll;
        let row = y.floor() as i32;
        let b = y - y.floor();
        let id = |k| self.rnd(col, row, cols, rows, k);
        let joint = self.face(a.min(1.0 - a) * self.scale / cols as f32, 0.002);
        let grain = self.fbm(u, v, 80.0, 3, 1);
        let moss = smooth(0.55, 0.78, self.fbm(u, v, 7.0, 4, 2));
        // Shade under the lower edge of the course above.
        let shade = smooth(0.76, 0.99, b);
        let lip = smooth(0.0, 0.05, b);
        let light = (0.84 + 0.34 * id(3) + (grain - 0.5) * 0.35)
            * (0.72 + 0.34 * roll)
            * (1.0 - 0.50 * shade)
            * (0.65 + 0.35 * joint)
            * (0.80 + 0.20 * lip);
        Texel {
            mix: (moss * 0.45 + (id(4) - 0.6).max(0.0) + shade * 0.2).min(1.0),
            light: [light; 3],
            height: 0.30 * (1.0 - b) + 0.55 * roll + (grain - 0.5) * 0.06 + (id(5) - 0.5) * 0.06
                - 0.08 * (1.0 - joint)
                + 0.1,
            rough: 0.68 + (grain - 0.5) * 0.3 + moss * 0.25 + (id(6) - 0.5) * 0.16,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SurfacePattern::*;

    #[test]
    fn every_surface_repeats_exactly() {
        for p in [Brick, Planks, Wood, Stone, Concrete, Checker, Plaster, RoofTile] {
            for scale in [1.0, 1.7] {
                let s = Surface::new(p, scale, 256, 5);
                for i in 0..400 {
                    // Positions exact in binary, so adding 1 loses nothing.
                    let u = ((i * 37) % 512) as f32 / 512.0 + 1.0 / 1024.0;
                    let v = ((i * 91) % 512) as f32 / 512.0 + 1.0 / 1024.0;
                    let a = s.texel(u, v);
                    for b in [s.texel(u + 1.0, v), s.texel(u, v + 1.0)] {
                        assert!((a.mix - b.mix).abs() < 0.02, "{p:?} mix at {u},{v}");
                        assert!((a.height - b.height).abs() < 0.02, "{p:?} height at {u},{v}");
                        assert!((a.light[1] - b.light[1]).abs() < 0.02, "{p:?} light at {u},{v}");
                    }
                }
            }
        }
    }
}
