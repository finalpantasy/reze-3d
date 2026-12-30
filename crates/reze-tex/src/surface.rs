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
        let nail_d = nail_x.hypot(nail_y);
        let nail = 1.0 - smooth(0.0035 - self.px, 0.0035 + self.px, nail_d);
        let tone = 0.80 + 0.36 * id(7) + (self.fbm(u, v, 6.0, 3, 8) - 0.5) * 0.18;
        let light = tone * (1.0 - 0.45 * dark) * (1.0 - 0.6 * nail) * (0.35 + 0.65 * face);
        let warm = (id(8) - 0.5) * 0.10;
        let mut height = face * (0.66 + 0.22 * smooth(0.002, 0.008, edge) - t * 0.10 + (id(9) - 0.5) * 0.2);
        let mut rough = 0.62 + t * 0.18 + (1.0 - face) * 0.3 - dark * 0.15 + (id(10) - 0.5) * 0.16;
        // A driven head sits just below the board shoulder, with a shallow
        // crown rather than wood grain running through its face. Keep the
        // old painted footprint, and don't invent relief when underresolved.
        let head_mask = nail * face;
        if self.px < 0.0035 && head_mask > 0.0 {
            let crest = 0.88 + (id(9) - 0.5) * 0.2;
            let head = crest - 0.075 + 0.05 * (1.0 - smooth(0.0, 0.0035, nail_d));
            height += (head - height) * head_mask;
            rough += (0.45 - rough) * head_mask;
        }
        Texel {
            mix: (t * 0.85 + dark * 0.9 + (1.0 - face) * 0.8).min(1.0),
            light: [light * (1.0 + warm * 0.4), light, light * (1.0 - warm)],
            height,
            rough,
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
        // Keep the established 1024px mortar relief at higher sampling
        // densities, but never widen the shoulder beyond the joint itself:
        // the center must remain common mortar when the nearest stone changes.
        // Color and roughness retain their original pixel-AA edge.
        let shoulder_px = (self.scale / 1024.0).min(0.0075);
        let height_face = if self.px < shoulder_px {
            smooth(0.0075 - shoulder_px, 0.0075 + shoulder_px, edge)
        } else {
            face
        };
        let id = |k| self.rnd(bi, bj, nx, ny, k);
        let rock = self.fbm(u, v, 22.0, 4, 3);
        let grain = self.fbm(u, v, 90.0, 2, 4);
        let tone = 0.74 + 0.46 * id(15) + (rock - 0.5) * 0.55 + (grain - 0.5) * 0.30;
        let warm = (id(16) - 0.5) * 0.18;
        let sand = 0.94 + (grain - 0.5) * 0.45;
        let pick = |f: f32, m: f32| m + (f - m) * face;
        let pick_height = |f: f32, m: f32| m + (f - m) * height_face;
        Texel {
            mix: 1.0 - face,
            light: [
                pick(tone * (1.0 + warm * 0.5), sand),
                pick(tone, sand),
                pick(tone * (1.0 - warm), sand),
            ],
            height: pick_height(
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
        let mut pore_height = 0.0f32;
        if self.rnd(i, j, n, n, 4) > 0.86 {
            let cell = self.scale / n as f32;
            let r = (0.0012 + 0.0042 * self.rnd(i, j, n, n, 5).powi(2)).min(cell * 0.3);
            let rx = self.rnd(i, j, n, n, 6);
            let ry = self.rnd(i, j, n, n, 7);
            // Keep the original subtractions for the pixel-AA color mask.
            let dx = (x - x.floor() - 0.35 - 0.3 * rx) * cell;
            let dy = (y - y.floor() - 0.35 - 0.3 * ry) * cell;
            let distance = dx.hypot(dy);
            pore = 1.0 - smooth(r - self.px, r + self.px, distance);
            // A height shoulder belongs to the pore, not to a pixel.
            // Limit widening to the radius and remaining cell clearance,
            // so a new shoulder never reaches into a neighboring cell.
            let cx = 0.35 + 0.3 * rx;
            let cy = 0.35 + 0.3 * ry;
            let clearance = (cx.min(1.0 - cx).min(cy.min(1.0 - cy)) * cell - r).max(0.0);
            let shoulder_px = (self.scale / 1024.0).min(r).min(clearance);
            pore_height = if self.px < shoulder_px {
                1.0 - smooth(r - shoulder_px, r + shoulder_px, distance)
            } else {
                pore
            };
        }
        let panels = self.count(1.2) as f32;
        let seam_d = wrap(v * panels).abs() * self.scale / panels;
        let seam = 1.0 - smooth(0.001, 0.0045, seam_d);
        let tie_d = [0.25, 0.75]
            .iter()
            .map(|&tu| (wrap(u * panels - tu) * self.scale / panels).hypot(wrap(v * panels - 0.5) * self.scale / panels))
            .fold(f32::MAX, f32::min);
        let tie = 1.0 - smooth(0.014 - self.px, 0.014 + self.px, tie_d);
        let tie_shoulder_px = (self.scale / 1024.0).min(0.014);
        let tie_height = if self.px < tie_shoulder_px {
            1.0 - smooth(0.014 - tie_shoulder_px, 0.014 + tie_shoulder_px, tie_d)
        } else {
            tie
        };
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
                - 0.55 * pore_height
                - 0.7 * tie_height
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
        // Preserve the calibrated grout relief at denser sampling without
        // extending the shoulder past the joint center on wide repeats.
        // The existing color and roughness edge remains pixel-antialiased.
        let shoulder_px = (self.scale / 1024.0).min(0.0022);
        let height_face = if self.px < shoulder_px {
            smooth(0.0022 - shoulder_px, 0.0022 + shoulder_px, d)
        } else {
            face
        };
        let odd = (i + j).rem_euclid(2) as f32;
        let id = self.rnd(i, j, n, n, 1);
        let cloud = self.fbm(u, v, 9.0, 4, 2);
        let speck = self.fbm(u, v, 110.0, 2, 3);
        let tone = 0.95 + (id - 0.5) * 0.12 + (cloud - 0.5) * 0.14 + (speck - 0.5) * 0.10;
        Texel {
            // Grout sits between the two square colours.
            mix: 0.45 + (odd - 0.45) * face,
            light: [1.0 + (tone - 1.0) * face - 0.12 * (1.0 - face); 3],
            height: height_face * (0.75 + 0.2 * smooth(0.002, 0.007, d)) + (speck - 0.5) * 0.04,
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
    // The stock wood-only height and gloss under a nail head; coordinates
    // and grain follow the authored Planks recipe but exclude nail relief.
    fn plank_wood_baseline(s: &Surface, u: f32, v: f32) -> (f32, f32, f32) {
        let n = s.count(0.14);
        let y = v * n as f32;
        let row = y.floor() as i32;
        let b = y - y.floor();
        let w = s.scale / n as f32;
        let id = |k| s.rnd(0, row, 1, n, k);
        let joint = id(1);
        let along = wrap(u - joint) * s.scale;
        let edge = (b.min(1.0 - b) * w).min(along.abs());
        let face = s.face(edge, 0.0022);
        let shift = id(5);
        let knot = (id(2) > 0.55)
            .then(|| (joint + shift + 0.25 + 0.5 * id(3), (b - 0.3 - 0.4 * id(4)) * w));
        let k = 37 * row.rem_euclid(n) as u64;
        let (t, dark) = s.grain(u + shift, v, b * w, id(6) * 5.0, knot, k);
        let nail_d = (along.abs() - 0.022).abs().hypot(((b - 0.5).abs() - 0.27).abs() * w);
        (
            face * (0.66 + 0.22 * smooth(0.002, 0.008, edge) - t * 0.10 + (id(9) - 0.5) * 0.2),
            0.62 + t * 0.18 + (1.0 - face) * 0.3 - dark * 0.15 + (id(10) - 0.5) * 0.16,
            nail_d,
        )
    }

    #[test]
    fn plank_nail_heads_interrupt_wood_grain_and_gloss() {
        let s = Surface::new(Planks, 1.0, 4096, 5);
        let n = s.count(0.14);
        let joint = s.rnd(0, 0, 1, n, 1);
        let mut moved = 0;
        let mut max_height_shift = 0.0f32;
        let mut max_gloss_shift = 0.0f32;
        for du in [-0.022f32, 0.022] {
            for b in [0.23f32, 0.77] {
                let u = ((joint + du).rem_euclid(1.0) * 4096.0).round() / 4096.0;
                let v = (b / n as f32 * 4096.0).round() / 4096.0;
                let (h, r, d) = plank_wood_baseline(&s, u, v);
                assert!(d < 0.00018, "nearest actual 4K texel missed head {d}");
                let nail = s.texel(u, v);
                max_height_shift = max_height_shift.max((nail.height - h).abs());
                max_gloss_shift = max_gloss_shift.max((nail.rough - r).abs());
                if (nail.rough - 0.45).abs() < 1e-6 && nail.rough < r - 0.05 {
                    moved += 1;
                }
                for off in [-0.001f32, 0.001] {
                    let uu = (u + off).rem_euclid(1.0);
                    let (_, _, d) = plank_wood_baseline(&s, uu, v);
                    assert!(d < 0.0035 - s.px);
                    assert!((s.texel(uu, v).rough - 0.45).abs() < 1e-6);
                }
                // The head must not repaint the rest of the board's relief.
                for off in [-0.006f32, 0.006] {
                    let uu = (u + off).rem_euclid(1.0);
                    let (h, r, d) = plank_wood_baseline(&s, uu, v);
                    assert!(d > 0.0035 + s.px);
                    let outside = s.texel(uu, v);
                    assert_eq!(outside.height.to_bits(), h.to_bits());
                    assert_eq!(outside.rough.to_bits(), r.to_bits());
                }
            }
        }
        eprintln!("4K plank nails: {moved}/4 heads change height and roughness; largest shifts = {max_height_shift:.7}, {max_gloss_shift:.7}");
        assert_eq!(moved, 4, "all nail faces should have gloss independent of wood grain");
        assert!(max_height_shift > 0.01, "the relief must not be wood grain");
    }
}

// Owner may append this independent legacy baseline test to surface.rs.
// No full texture allocation; samples actual continuous texel function.
#[cfg(test)]
mod stone_shoulder_tests {
    use super::*;

    // Exact pre-fix stone recipe, returning independent physical joint distance.
    // Keep this test-only copy isolated: it protects old channels and low-res
    // behavior while the production height blend is allowed to change at 4K.
    fn legacy_stone(s: &Surface, u:f32, v:f32) -> (Texel,f32) {
        let (nx,ny)=(s.count(0.27),s.count(0.17));
        let (w,h)=(s.scale/nx as f32,s.scale/ny as f32);
        let wu=u+(s.fbm(u,v,11.0,3,1)-0.5)*0.045/s.scale;
        let wv=v+(s.fbm(u,v,11.0,3,2)-0.5)*0.045/s.scale;
        let (x,y)=(wu*nx as f32,wv*ny as f32);
        let (i,j)=(x.floor() as i32,y.floor() as i32);
        let point=|ci:i32,cj:i32| {
            let odd=0.5*cj.rem_euclid(ny).rem_euclid(2) as f32;
            let sx=ci as f32+odd+0.15+0.7*s.rnd(ci,cj,nx,ny,13);
            let sy=cj as f32+0.3+0.4*s.rnd(ci,cj,nx,ny,14);
            ((sx-x)*w,(sy-y)*h)
        };
        let mut best=(f32::MAX,0.0,0.0,i,j);
        for cj in j-2..=j+2 {for ci in i-2..=i+2 {
            let (dx,dy)=point(ci,cj);let d=dx*dx+dy*dy;
            if d<best.0 {best=(d,dx,dy,ci,cj);}
        }}
        let (_,ax,ay,bi,bj)=best;
        let mut edge=f32::MAX;
        for cj in bj-2..=bj+2 {for ci in bi-2..=bi+2 {
            if (ci,cj)==(bi,bj) {continue;}
            let (dx,dy)=point(ci,cj);let (ex,ey)=(dx-ax,dy-ay);
            let len=ex.hypot(ey).max(1e-6);
            edge=edge.min(((ax+dx)*ex+(ay+dy)*ey)/(2.0*len));
        }}
        let face=s.face(edge,0.0075);
        let id=|k|s.rnd(bi,bj,nx,ny,k);
        let rock=s.fbm(u,v,22.0,4,3);
        let grain=s.fbm(u,v,90.0,2,4);
        let tone=0.74+0.46*id(15)+(rock-0.5)*0.55+(grain-0.5)*0.30;
        let warm=(id(16)-0.5)*0.18;
        let sand=0.94+(grain-0.5)*0.45;
        let pick=|f:f32,m:f32|m+(f-m)*face;
        (Texel {
            mix:1.0-face,
            light:[pick(tone*(1.0+warm*0.5),sand),pick(tone,sand),pick(tone*(1.0-warm),sand)],
            height:pick(0.40+0.30*smooth(0.006,0.040,edge)+(rock-0.5)*0.75+(id(17)-0.5)*0.2,0.10+grain*0.18),
            rough:pick(0.78+(rock-0.5)*0.4+(id(18)-0.5)*0.16,0.93),
        },edge)
    }

    fn same_nonheight(a:&Texel,b:&Texel) {
        assert_eq!(a.mix.to_bits(),b.mix.to_bits());
        assert_eq!(a.light.map(f32::to_bits),b.light.map(f32::to_bits));
        assert_eq!(a.rough.to_bits(),b.rough.to_bits());
    }

    #[test]
    fn stone_mortar_height_is_not_changed_by_denser_sampling() {
        let mut worst=0.0f32;
        for scale in [0.5,1.0,1.7,3.0] {
            let coarse=Surface::new(SurfacePattern::Stone,scale,256,7);
            let low=Surface::new(SurfacePattern::Stone,scale,1024,7);
            let med=Surface::new(SurfacePattern::Stone,scale,2048,7);
            let high=Surface::new(SurfacePattern::Stone,scale,4096,7);
            let mut shoulders=0usize;
            let mut varied_stock=[0usize;2];
            let mut local_worst=0.0f32;
            // Stone mortar is warped Voronoi, not brick's horizontal lines.
            // Scan actual joint crossings on eight deterministic continuous
            // lines; inspect dense samples only where a shoulder exists.
            for line in 0..8 {
                let v=((line*263+113)%2048) as f32/2048.0;
                for x in 0..2048 {
                    let u=x as f32/2048.0;
                    let (legacy_low,d)=legacy_stone(&low,u,v);
                    let shoulder=(d-0.0075).abs()<=low.px;
                    if !shoulder && x%97!=0 {continue;}
                    let a=low.texel(u,v);
                    same_nonheight(&a,&legacy_low);
                    assert_eq!(a.height.to_bits(),legacy_low.height.to_bits(),"1024 legacy height changed");
                    let c=coarse.texel(u,v);
                    let (legacy_coarse,_)=legacy_stone(&coarse,u,v);
                    same_nonheight(&c,&legacy_coarse);
                    assert_eq!(c.height.to_bits(),legacy_coarse.height.to_bits(),"256 legacy height changed");
                    if shoulder { shoulders+=1; }
                    for (i,s) in [&med,&high].into_iter().enumerate() {
                        let tex=s.texel(u,v);
                        let (legacy,_)=legacy_stone(s,u,v);
                        same_nonheight(&tex,&legacy);
                        if shoulder && (legacy.height-legacy_low.height).abs()>1e-4 { varied_stock[i]+=1; }
                        if !shoulder {assert_eq!(tex.height.to_bits(),legacy.height.to_bits(),"non-shoulder height changed");}
                        // Compare identical continuous UV, not neighboring
                        // raster pixels at different image resolutions.
                        local_worst=local_worst.max((tex.height-a.height).abs());
                    }
                }
            }
            eprintln!("stone scale={scale}: actual shoulder samples {shoulders}, stock resolution changes {varied_stock:?}, max 1024→higher height delta {local_worst:.8}");
            assert!(shoulders>0 && varied_stock.into_iter().all(|n|n>0),"fixture must exercise actual mortar at both higher resolutions");
            worst=worst.max(local_worst);
        }
        assert!(worst<1e-6,"physical stone shoulder profile changes with texture resolution: {worst}");
    }

    #[test]
    fn high_resolution_stone_height_stays_periodic() {
        for scale in [1.0,1.7,3.0] {
            let s=Surface::new(SurfacePattern::Stone,scale,4096,7);
            for i in 0..400 {
                let u=((i*37)%512) as f32/512.0+1.0/1024.0;
                let v=((i*91)%512) as f32/512.0+1.0/1024.0;
                let h=s.texel(u,v).height;
                assert!((h-s.texel(u+1.0,v).height).abs()<0.02);
                assert!((h-s.texel(u,v+1.0).height).abs()<0.02);
            }
        }
    }
    #[test]
    fn native_four_k_stone_normals_keep_the_calibrated_mortar_relief() {
        use reze_types::TextureRecipe;
        use sha2::{Digest,Sha256};
        const SIZE:usize=4096;
        const CROP:usize=384;
        let recipe=TextureRecipe::Surface {pattern:SurfacePattern::Stone,color_a:None,color_b:None,scale:Some(1.0),normal_strength:None,seed:7};
        let low=Surface::new(SurfacePattern::Stone,1.0,1024,7);
        let high=Surface::new(SurfacePattern::Stone,1.0,SIZE as u32,7);
        // Choose the actual stone mortar area most affected in the stock
        // recipe, not a guessed horizontal joint.
        let mut best=(0.0f32,0usize,0usize);
        for y in (0..SIZE).step_by(61) {
            for x in (0..SIZE).step_by(7) {
                let u=x as f32/SIZE as f32; let v=y as f32/SIZE as f32;
                let (a,_)=legacy_stone(&low,u,v);
                let (b,_)=legacy_stone(&high,u,v);
                let d=(a.height-b.height).abs();
                if d>best.0 {best=(d,x,y);}
            }
        }
        assert!(best.0>0.03,"fixture must select a real sharp stock shoulder");
        let (x0,y0)=((best.1+SIZE-CROP/2)%SIZE,(best.2+SIZE-CROP/2)%SIZE);
        let side=CROP+2;
        let mut heights=Vec::with_capacity(side*side);
        for y in 0..side {for x in 0..side {
            let xn=(x0+x+SIZE-1)%SIZE;let yn=(y0+y+SIZE-1)%SIZE;
            heights.push(legacy_stone(&low,xn as f32/SIZE as f32,yn as f32/SIZE as f32).0.height.clamp(0.0,1.0));
        }}
        let strength=crate::surface::relief_m(SurfacePattern::Stone)*SIZE as f32/8.0;
        let reference=crate::noise::height_to_normals(&heights,side as u32,strength);
        // Full real raster at each declared resolution. Hash untouched
        // channels and compare actual native normal bytes to reference.
        let mut mismatch=0usize;let mut peak=0u8;
        for size in [256,1024,SIZE as u32] {
            let maps=crate::recipes::generate_raw_maps(size,&recipe);
            let mut rm=Sha256::new();
            for p in maps.orm_rgb.chunks_exact(3) {rm.update(&p[1..3]);}
            eprintln!("stone {size} albedo={:x} normal={:x} orm={:x} roughmetal={:x}",Sha256::digest(&maps.albedo_rgb),Sha256::digest(&maps.normal_rgb),Sha256::digest(&maps.orm_rgb),rm.finalize());
            if size as usize!=SIZE {continue;}
            for y in 0..CROP {for x in 0..CROP {
                let at=(((y0+y)%SIZE)*SIZE+(x0+x)%SIZE)*3;
                let want=((y+1)*side+x+1)*3;
                let dif=(0..3).map(|i|maps.normal_rgb[at+i].abs_diff(reference[want+i])).max().unwrap();
                if dif!=0 {mismatch+=1;}
                peak=peak.max(dif);
            }}

        }
        eprintln!("actual full 4096 native raster, crop origin [{x0},{y0}] {CROP}x{CROP}, reference max stock height drift={}, differing normal texels={mismatch}, max channel delta={peak}",best.0);
        assert_eq!(mismatch,0,"native normal output does not preserve 1024-calibrated continuous height profile");
    }
    #[test]
    fn dense_stone_mortar_keeps_a_common_floor_even_for_wide_repeats() {
        // At a Voronoi boundary the winning stone can change on either side.
        // A wide 1024 reference shoulder must not introduce its per-stone id
        // into that shared mortar, even when a repeat covers many metres.
        for scale in [7.68,10.0,20.0] {
            let high=Surface::new(SurfacePattern::Stone,scale,4096,7);
            let mut count=0usize;
            let mut worst=0.0f32;
            for y in (0..4096).step_by(31) {
                for x in (0..4096).step_by(7) {
                    let u=x as f32/4096.0;let v=y as f32/4096.0;
                    let (_,edge)=legacy_stone(&high,u,v);
                    if edge.abs()>0.00001 {continue;}
                    count+=1;
                    let mortar=0.10+high.fbm(u,v,90.0,2,4)*0.18;
                    worst=worst.max((high.texel(u,v).height-mortar).abs());
                }
            }
            eprintln!("wide stone repeat {scale}m: {count} real near-boundary samples, max mortar height error {worst}");
            assert!(count>0,"must sample real nearest stone junctions");
            assert!(worst<1e-5,"stone-specific height leaks into common mortar at scale={scale}: {worst}");
        }
    }
}

// Append only in owner-approved Checker height lane; no production changes here.
#[cfg(test)]
mod checker_shoulder_tests {
    use super::*;

    // Exact stock checker recipe; only the production height blend changes.
    fn legacy_checker(s:&Surface,u:f32,v:f32)->Texel {
        let n=s.even_count(0.25);
        let (x,y)=(u*n as f32,v*n as f32);
        let (i,j)=(x.floor() as i32,y.floor() as i32);
        let (a,b)=(x-x.floor(),y-y.floor());
        let w=s.scale/n as f32;
        let d=a.min(1.0-a).min(b.min(1.0-b))*w;
        let face=s.face(d,0.0022);
        let odd=(i+j).rem_euclid(2) as f32;
        let id=s.rnd(i,j,n,n,1);
        let cloud=s.fbm(u,v,9.0,4,2);
        let speck=s.fbm(u,v,110.0,2,3);
        let tone=0.95+(id-0.5)*0.12+(cloud-0.5)*0.14+(speck-0.5)*0.10;
        Texel {
            mix:0.45+(odd-0.45)*face,
            light:[1.0+(tone-1.0)*face-0.12*(1.0-face);3],
            height:face*(0.75+0.2*smooth(0.002,0.007,d))+(speck-0.5)*0.04,
            rough:0.93+(0.36+(cloud-0.5)*0.3+(id-0.5)*0.12-0.93)*face,
        }
    }
    fn same_nonheight(a:&Texel,b:&Texel) {
        assert_eq!(a.mix.to_bits(),b.mix.to_bits());
        assert_eq!(a.light.map(f32::to_bits),b.light.map(f32::to_bits));
        assert_eq!(a.rough.to_bits(),b.rough.to_bits());
    }
    #[test]
    fn checker_relief_keeps_its_common_uv_profile_at_higher_resolutions() {
        let mut worst=0.0f32;
        for scale in [0.5,1.0,1.7,2.0] {
            let low=Surface::new(SurfacePattern::Checker,scale,1024,7);
            let coarse=Surface::new(SurfacePattern::Checker,scale,256,7);
            let n=low.even_count(0.25);
            for size in [2048,4096] {
                let high=Surface::new(SurfacePattern::Checker,scale,size,7);
                let mut stock_delta=0.0f32;
                let mut actual_delta=0.0f32;
                for col in 0..n.min(4) {
                    let u=(col as f32+0.5)/n as f32;
                    // Cross the straight, actually emitted grout joint at v=0;
                    // binary-grid continuous UVs are the same at every density.
                    for j in 0..=(0.012/scale*16384.0) as usize {
                        let v=j as f32/16384.0;
                        let legacy_low=legacy_checker(&low,u,v);
                        let legacy_high=legacy_checker(&high,u,v);
                        let legacy_coarse=legacy_checker(&coarse,u,v);
                        let a=low.texel(u,v);let b=high.texel(u,v);let c=coarse.texel(u,v);
                        same_nonheight(&a,&legacy_low);same_nonheight(&b,&legacy_high);same_nonheight(&c,&legacy_coarse);
                        assert_eq!(a.height.to_bits(),legacy_low.height.to_bits());
                        assert_eq!(c.height.to_bits(),legacy_coarse.height.to_bits());
                        stock_delta=stock_delta.max((legacy_low.height-legacy_high.height).abs());
                        actual_delta=actual_delta.max((a.height-b.height).abs());
                    }
                }
                eprintln!("checker {scale}m {size}: stock common-UV drift {stock_delta:.8}, actual {actual_delta:.8}");
                assert!(stock_delta>0.01,"fixture must cross the stock shrinking shoulder");
                worst=worst.max(actual_delta);
            }
        }
        assert!(worst<1e-6,"checker common-UV physical height changes with texture resolution: {worst}");
    }

    #[test]
    fn wide_checker_repeat_preserves_common_grout_and_legacy_coarse_samples() {
        for scale in [3.0,5.0,8.0,10.0,20.0] {
            let coarse=Surface::new(SurfacePattern::Checker,scale,256,7);
            let low=Surface::new(SurfacePattern::Checker,scale,1024,7);
            let high=Surface::new(SurfacePattern::Checker,scale,4096,7);
            let mut reference=Surface::new(SurfacePattern::Checker,scale,4096,7);
            if high.px<0.0022 {reference.px=0.0022;}
            let n=high.even_count(0.25);
            let mut worst=0.0f32;
            let mut stock_delta=0.0f32;
            for col in 0..n.min(4) {
                let u=(col as f32+0.5)/n as f32;
                if high.px<0.0022 {
                    let grout=(high.fbm(u,0.0,110.0,2,3)-0.5)*0.04;
                    // At the exact common grout center, even 8m repeats may
                    // not import raised stone/tile height from a wide shoulder.
                    assert_eq!(high.texel(u,0.0).height.to_bits(),grout.to_bits());
                }
                for j in 0..=512 {
                    let v=j as f32/524288.0; // dense common UV through shoulder
                    for s in [&coarse,&low] {
                        let a=s.texel(u,v);let stock=legacy_checker(s,u,v);
                        same_nonheight(&a,&stock);assert_eq!(a.height.to_bits(),stock.height.to_bits());
                    }
                    let a=high.texel(u,v);let stock=legacy_checker(&high,u,v);
                    same_nonheight(&a,&stock);
                    let target=legacy_checker(&reference,u,v);
                    worst=worst.max((a.height-target.height).abs());
                    stock_delta=stock_delta.max((stock.height-target.height).abs());
                }
            }
            eprintln!("checker wide {scale}m: stock target drift {stock_delta:.8}, actual {worst:.8}");
            if high.px<0.0022 {assert!(stock_delta>0.001,"fixture must cross a widened capped shoulder");}
            assert!(worst<1e-6,"checker cap/mortar behavior differs from expected at {scale}m: {worst}");
        }
    }

    #[test]
    fn native_four_k_checker_normals_match_the_calibrated_grout_reference() {
        use reze_types::TextureRecipe;
        use sha2::{Digest,Sha256};
        const SIZE:usize=4096;
        const CROP:usize=192;
        let recipe=TextureRecipe::Surface { pattern:SurfacePattern::Checker,color_a:None,color_b:None,scale:Some(1.0),normal_strength:None,seed:7 };
        let low=Surface::new(SurfacePattern::Checker,1.0,1024,7);
        // Center in one actual square along a straight horizontal mortar
        // boundary; avoid tile intersections and exercise the repeat seam.
        let (x0,y0)=(512-CROP/2,SIZE-CROP/2);
        let side=CROP+2;
        let mut heights=Vec::with_capacity(side*side);
        for y in 0..side {for x in 0..side {
            let px=(x0+x+SIZE-1)%SIZE;let py=(y0+y+SIZE-1)%SIZE;
            heights.push(legacy_checker(&low,px as f32/SIZE as f32,py as f32/SIZE as f32).height.clamp(0.0,1.0));
        }}
        let strength=crate::surface::relief_m(SurfacePattern::Checker)*SIZE as f32/8.0;
        let reference=crate::noise::height_to_normals(&heights,side as u32,strength);
        let mut mismatch=0usize;let mut peak=0u8;
        for size in [256,1024,SIZE as u32] {
            let maps=crate::recipes::generate_raw_maps(size,&recipe);
            let mut rm=Sha256::new();
            for p in maps.orm_rgb.chunks_exact(3){rm.update(&p[1..3]);}
            eprintln!("checker {size} albedo={:x} normal={:x} orm={:x} roughmetal={:x}",Sha256::digest(&maps.albedo_rgb),Sha256::digest(&maps.normal_rgb),Sha256::digest(&maps.orm_rgb),rm.finalize());
            if size as usize!=SIZE {continue;}
            for y in 0..CROP {for x in 0..CROP {
                let at=(((y0+y)%SIZE)*SIZE+(x0+x)%SIZE)*3;
                let want=((y+1)*side+x+1)*3;
                let d=(0..3).map(|i| maps.normal_rgb[at+i].abs_diff(reference[want+i])).max().unwrap();
                if d!=0 {mismatch+=1;} peak=peak.max(d);
            }}
        }
        eprintln!("actual native 4K checker crop ({x0},{y0}) {CROP}x{CROP}: differing normals {mismatch}, max byte {peak}");
        assert_eq!(mismatch,0,"native checker normals do not match the established physical shoulder");
    }

    #[test]
    fn native_checker_height_stays_periodic() {
        for scale in [1.0,1.7,3.0,8.0,20.0] {
            let s=Surface::new(SurfacePattern::Checker,scale,4096,7);
            for i in 0..400 {
                let u=((i*37)%512) as f32/512.0+1.0/1024.0;
                let v=((i*91)%512) as f32/512.0+1.0/1024.0;
                let a=s.texel(u,v).height;
                assert!((a-s.texel(u+1.0,v).height).abs()<0.02);
                assert!((a-s.texel(u,v+1.0).height).abs()<0.02);
            }
        }
    }
}

// Test-only draft for the owner-approved Concrete height lane.
#[cfg(test)]
mod concrete_shoulder_tests {
    use super::*;

    #[derive(Clone,Copy)]
    struct PoreProbe { center:[f32;2], radius:f32, clearance:f32 }

    // Exact stock pore placement, plus its safe radial margin to cell edges.
    fn pore_probe(s:&Surface,i:i32,j:i32)->Option<PoreProbe> {
        let n=s.f(36.0) as i32;
        if s.rnd(i,j,n,n,4)<=0.86 {return None;}
        let cell=s.scale/n as f32;
        let radius=(0.0012+0.0042*s.rnd(i,j,n,n,5).powi(2)).min(cell*0.3);
        let cx=0.35+0.3*s.rnd(i,j,n,n,6);
        let cy=0.35+0.3*s.rnd(i,j,n,n,7);
        let clearance=(cx.min(1.0-cx).min(cy.min(1.0-cy))*cell-radius).max(0.0);
        Some(PoreProbe {center:[(i as f32+cx)/n as f32,(j as f32+cy)/n as f32],radius,clearance})
    }

    // Stock channels, with optional independent expected physical height
    // blend. The latter preserves each old pixel footprint unless a safe
    // 1024-reference shoulder is wider. Wide or tiny pores never bleed into
    // adjacent cells or lose a fully formed center due to the new blend.
    fn reference_concrete(s:&Surface,u:f32,v:f32,calibrated:bool)->Texel {
        let cloud=s.fbm(u,v,3.0,5,1);
        let mottle=s.fbm(u,v,16.0,3,2);
        let pour=(s.fbm(u,v,0.8,3,9)-0.5)*0.18*(s.scale-1.0).clamp(0.0,1.0);
        let sand=s.fbm(u,v,120.0,2,3);
        let n=s.f(36.0) as i32;
        let (x,y)=(u*n as f32,v*n as f32);
        let (i,j)=(x.floor() as i32,y.floor() as i32);
        let mut pore=0.0f32;
        let mut pore_h=0.0f32;
        if s.rnd(i,j,n,n,4)>0.86 {
            let cell=s.scale/n as f32;
            let r=(0.0012+0.0042*s.rnd(i,j,n,n,5).powi(2)).min(cell*0.3);
            let dx=(x-x.floor()-0.35-0.3*s.rnd(i,j,n,n,6))*cell;
            let dy=(y-y.floor()-0.35-0.3*s.rnd(i,j,n,n,7))*cell;
            let d=dx.hypot(dy);
            pore=1.0-smooth(r-s.px,r+s.px,d);
            pore_h=pore;
            if calibrated {
                let geom=pore_probe(s,i,j).unwrap();
                let shoulder=(s.scale/1024.0).min(r).min(geom.clearance);
                if s.px<shoulder {pore_h=1.0-smooth(r-shoulder,r+shoulder,d);}
            }
        }
        let panels=s.count(1.2) as f32;
        let seam_d=wrap(v*panels).abs()*s.scale/panels;
        let seam=1.0-smooth(0.001,0.0045,seam_d);
        let tie_d=[0.25,0.75].iter().map(|&tu| (wrap(u*panels-tu)*s.scale/panels).hypot(wrap(v*panels-0.5)*s.scale/panels)).fold(f32::MAX,f32::min);
        let tie=1.0-smooth(0.014-s.px,0.014+s.px,tie_d);
        let mut tie_h=tie;
        if calibrated {
            let shoulder=(s.scale/1024.0).min(0.014);
            if s.px<shoulder {tie_h=1.0-smooth(0.014-shoulder,0.014+shoulder,tie_d);}
        }
        let ring=(1.0-smooth(0.001,0.006,(tie_d-0.019).abs()))*0.5;
        let mix=(smooth(0.35,0.72,cloud)*0.55+(mottle-0.5)*0.5).clamp(0.0,1.0);
        let light=(1.0+pour+(sand-0.5)*0.22)*(1.0-0.38*pore)*(1.0-0.45*tie)*(1.0-0.22*seam)*(1.0-0.12*ring);
        Texel {
            mix, light:[light;3],
            height:0.72+(cloud-0.5)*0.2+(sand-0.5)*0.14-0.55*pore_h-0.7*tie_h-0.4*seam,
            rough:0.76+(cloud-0.5)*0.5+(sand-0.5)*0.15+0.15*pore,
        }
    }

    fn same_nonheight(a:&Texel,b:&Texel) {
        assert_eq!(a.mix.to_bits(),b.mix.to_bits());
        assert_eq!(a.light.map(f32::to_bits),b.light.map(f32::to_bits));
        assert_eq!(a.rough.to_bits(),b.rough.to_bits());
    }

    #[test]
    fn concrete_ties_and_actual_air_pores_keep_safe_height_footprints() {
        let mut worst=0.0f32;
        let mut observed_radius_cap=false;
        let mut observed_clearance_cap=false;
        for scale in [0.1,0.5,1.0,1.7,3.0,10.0,20.0] {
            let sample=Surface::new(SurfacePattern::Concrete,scale,4096,7);
            let panels=sample.count(1.2) as f32;
            let n=sample.f(36.0) as i32;
            let mut points=Vec::<(f32,f32)>::new();
            // Actual analytic form-tie center and radial shoulder; center and
            // outside samples also protect the separate form seam/ring.
            for i in 0..=256 {
                let r=0.026*i as f32/256.0;
                for sign in [-1.0f32,1.0] {points.push((0.25/panels+sign*r/scale,0.5/panels));}
            }
            // Choose real hash-derived pores in the repeat. Include a tiny
            // pore and, where present, a pore whose safe margin is tighter
            // than its radius. Do not guess a random circle from an image.
            let mut pores=Vec::new();
            let mut small=None::<PoreProbe>;
            let mut margin=None::<PoreProbe>;
            for j in 0..n {for i in 0..n {
                if let Some(p)=pore_probe(&sample,i,j) {
                    if pores.len()<4 {pores.push(p);}
                    if small.is_none() || p.radius<small.unwrap().radius {small=Some(p);}
                    if margin.is_none() || p.clearance/p.radius<margin.unwrap().clearance/margin.unwrap().radius {margin=Some(p);}
                }
            }}
            pores.push(small.expect("seed fixture must have an active pore"));
            pores.push(margin.unwrap());
            for p in pores {
                observed_radius_cap|=sample.px<p.radius && p.radius<sample.scale/1024.0 && p.radius<=p.clearance && sample.px<p.radius;
                observed_clearance_cap|=sample.px<p.clearance && p.clearance<sample.scale/1024.0 && p.clearance<p.radius && sample.px<p.clearance;
                for i in 0..=128 {
                    let r=(p.radius+p.clearance+0.0005)*i as f32/128.0;
                    for sign in [-1.0f32,1.0] {
                        points.push((p.center[0]+sign*r/scale,p.center[1]));
                        points.push((p.center[0],p.center[1]+sign*r/scale));
                    }
                }
            }
            let mut delta=0.0f32;
            let mut stock_drift=0.0f32;
            for size in [256,1024,2048,4096] {
                let s=Surface::new(SurfacePattern::Concrete,scale,size,7);
                for &(u,v) in &points {
                    // Sample on the actual periodic tile, including a probe
                    // that reaches across a neighboring cell boundary.
                    let (u,v)=(u.rem_euclid(1.0),v.rem_euclid(1.0));
                    let actual=s.texel(u,v);
                    let stock=reference_concrete(&s,u,v,false);
                    let target=reference_concrete(&s,u,v,true);
                    same_nonheight(&actual,&stock);
                    if size<=1024 {assert_eq!(actual.height.to_bits(),stock.height.to_bits());}
                    delta=delta.max((actual.height-target.height).abs());
                    stock_drift=stock_drift.max((stock.height-target.height).abs());
                }
            }
            eprintln!("concrete {scale}m: old vs safe-height drift {stock_drift:.8}, actual {delta:.8}");
            if scale<=3.0 {assert!(stock_drift>0.001,"fixture must cross a real widening shoulder");}
            worst=worst.max(delta);
        }
        assert!(observed_radius_cap&&observed_clearance_cap,"include real radius- and cell-margin-limited pores");
        assert!(worst<2e-6,"concrete relief differs from safe physical shoulder: {worst}");
    }

    #[test]
    fn native_four_k_concrete_normals_match_safe_form_tie_and_pore_reference() {
        use reze_types::TextureRecipe;
        use sha2::{Digest,Sha256};
        const SIZE:usize=4096;
        const CROP:usize=192;
        let recipe=TextureRecipe::Surface {pattern:SurfacePattern::Concrete,color_a:None,color_b:None,scale:Some(1.0),normal_strength:None,seed:7};
        let high=Surface::new(SurfacePattern::Concrete,1.0,SIZE as u32,7);
        let n=high.f(36.0) as i32;
        let pore=(0..n).flat_map(|j|(0..n).map(move|i|(i,j))).filter_map(|(i,j)|pore_probe(&high,i,j))
            .find(|p| p.center[0]>0.1&&p.center[0]<0.9&&p.center[1]>0.12&&p.center[1]<0.4).expect("find real interior pore");
        // The tie-hole center is exactly (0.25,0.5) at scale=1. Use a
        // separate real hash-derived pore crop away from the panel tie.
        let centers=[(SIZE/4,SIZE/2),((pore.center[0]*SIZE as f32).round() as usize,(pore.center[1]*SIZE as f32).round() as usize)];
        let side=CROP+2;
        let strength=crate::surface::relief_m(SurfacePattern::Concrete)*SIZE as f32/8.0;
        let mut refs=Vec::new();
        for (cx,cy) in centers {
            let (x0,y0)=((cx+SIZE-CROP/2)%SIZE,(cy+SIZE-CROP/2)%SIZE);
            let mut h=Vec::with_capacity(side*side);
            for y in 0..side {for x in 0..side {
                let px=(x0+x+SIZE-1)%SIZE;let py=(y0+y+SIZE-1)%SIZE;
                h.push(reference_concrete(&high,px as f32/SIZE as f32,py as f32/SIZE as f32,true).height.clamp(0.0,1.0));
            }}
            refs.push((x0,y0,crate::noise::height_to_normals(&h,side as u32,strength)));
        }
        let mut mismatch=0usize;
        let mut peak=0u8;
        for size in [256,1024,SIZE as u32] {
            let maps=crate::recipes::generate_raw_maps(size,&recipe);
            let mut rm=Sha256::new();for p in maps.orm_rgb.chunks_exact(3){rm.update(&p[1..3]);}
            eprintln!("concrete {size} albedo={:x} normal={:x} orm={:x} roughmetal={:x}",Sha256::digest(&maps.albedo_rgb),Sha256::digest(&maps.normal_rgb),Sha256::digest(&maps.orm_rgb),rm.finalize());
            if size as usize!=SIZE {continue;}
            for (name,(x0,y0,reference)) in ["tie","pore"].into_iter().zip(&refs) {
                let mut local=0usize;
                for y in 0..CROP {for x in 0..CROP {
                    let at=(((y0+y)%SIZE)*SIZE+(x0+x)%SIZE)*3;
                    let want=((y+1)*side+x+1)*3;
                    let d=(0..3).map(|i|maps.normal_rgb[at+i].abs_diff(reference[want+i])).max().unwrap();
                    if d!=0 {local+=1;}peak=peak.max(d);
                }}
                eprintln!("actual native4K concrete {name} crop ({x0},{y0}): differing normal texels {local}");
                mismatch+=local;
            }
        }
        eprintln!("actual native4K concrete tie+pore mismatches {mismatch}, max channel delta {peak}");
        assert_eq!(mismatch,0,"native concrete normals do not match safe calibrated physical relief");
    }

    #[test]
    fn concrete_dense_relief_preserves_periodicity() {
        for scale in [0.1,1.0,1.7,3.0,10.0,20.0] {
            let s=Surface::new(SurfacePattern::Concrete,scale,4096,7);
            for i in 0..400 {
                let u=((i*37)%512) as f32/512.0+1.0/1024.0;
                let v=((i*91)%512) as f32/512.0+1.0/1024.0;
                let a=s.texel(u,v).height;
                assert!((a-s.texel(u+1.0,v).height).abs()<0.02);
                assert!((a-s.texel(u,v+1.0).height).abs()<0.02);
            }
        }
    }
}
