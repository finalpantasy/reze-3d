//! Open water on a flat shape: colour by depth (from the distance to the shore), small ripples
//! and foam. Everything is worked out in metres, so no pattern repeats.

use crate::finish::{fbm3, noise3};
use rayon::prelude::*;
use reze_types::MeshData;
use std::collections::HashMap;

const GRID: usize = 384;

/// Distance to the outline of the upward faces, on a grid over the ground plane.
pub(crate) struct Shore {
    lo: [f32; 2],
    step: [f32; 2],
    far: Vec<f32>,
    /// The longer side of the water: rivers run along it (0 = x, 1 = z).
    flow: usize,
}

pub(crate) struct Water {
    pub(crate) color: [f32; 3],
    pub(crate) rough: f32,
    pub(crate) normal: [f32; 3],
}

impl Shore {
    pub(crate) fn new(mesh: &MeshData) -> Shore {
        let (lo, hi) = mesh.bounds();
        let size = [(hi[0] - lo[0]).max(1e-3), (hi[2] - lo[2]).max(1e-3)];
        let weld = |p: [f32; 3]| [0, 1, 2].map(|k| (p[k] * 20_000.0).round() as i64);
        let mut edges: HashMap<_, (u32, [[f32; 2]; 2])> = HashMap::new();
        for tri in &mesh.indices {
            let [a, b, c] = tri.map(|v| mesh.positions[v as usize]);
            let (e, f) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
            let n = [e[1] * f[2] - e[2] * f[1], e[2] * f[0] - e[0] * f[2], e[0] * f[1] - e[1] * f[0]];
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            if len <= 0.0 || n[1] / len < 0.7 {
                continue;
            }
            for (p, q) in [(a, b), (b, c), (c, a)] {
                let (i, j) = (weld(p), weld(q));
                let id = if i < j { (i, j) } else { (j, i) };
                edges.entry(id).or_insert((0, [[p[0], p[2]], [q[0], q[2]]])).0 += 1;
            }
        }
        // an edge used by one upward face only is the waterline
        let line: Vec<[[f32; 2]; 2]> = edges.into_values().filter(|e| e.0 == 1).map(|e| e.1).collect();
        let step = [size[0] / (GRID - 1) as f32, size[1] / (GRID - 1) as f32];
        let lo = [lo[0], lo[2]];
        let far = (0..GRID * GRID)
            .into_par_iter()
            .map(|i| {
                let p = [lo[0] + (i % GRID) as f32 * step[0], lo[1] + (i / GRID) as f32 * step[1]];
                let mut best = f32::MAX;
                for [a, b] in &line {
                    let d = [b[0] - a[0], b[1] - a[1]];
                    let t = (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / (d[0] * d[0] + d[1] * d[1]).max(1e-20))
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
        Shore { lo, step, far, flow: usize::from(size[1] > size[0]) }
    }

    fn distance(&self, x: f32, z: f32) -> f32 {
        let g = [(x - self.lo[0]) / self.step[0], (z - self.lo[1]) / self.step[1]]
            .map(|v| v.clamp(0.0, (GRID - 1) as f32 - 0.001));
        let (i, j) = (g[0] as usize, g[1] as usize);
        let (tx, ty) = (g[0] - i as f32, g[1] - j as f32);
        let at = |i: usize, j: usize| self.far[j * GRID + i];
        let a = at(i, j) + (at(i + 1, j) - at(i, j)) * tx;
        let b = at(i, j + 1) + (at(i + 1, j + 1) - at(i, j + 1)) * tx;
        a + (b - a) * ty
    }

    /// `kind` is lake, river or puddle; `depth` in metres.
    pub(crate) fn shade(&self, kind: &str, p: [f32; 3], depth: f32, tint: Option<[f32; 3]>, seed: u64) -> Water {
        let river = kind == "river";
        let puddle = kind == "puddle";
        let d = self.distance(p[0], p[2]);
        let (along, across) = if self.flow == 0 { (p[0], p[2]) } else { (p[2], p[0]) };
        // waves in metres: rivers stretch them along the current
        let height = |a: f32, c: f32| {
            let squash = if river { 0.28 } else { 0.75 };
            let q = [a * squash, 0.0, c];
            let w = noise3([q[0] * 2.3, 0.3, q[2] * 2.3], seed + 9) - 0.5;
            let q = [q[0] + w * 0.12, 0.0, q[2] + w * 0.18];
            let octave = |m: f32, k: u64| noise3([q[0] / m, 0.5, q[2] / m], seed + k) - 0.5;
            let gust = 0.35 + 1.3 * noise3([a * 0.9, 0.7, c * 0.9], seed + 5);
            if puddle {
                octave(0.11, 1) * 0.0007 + octave(0.035, 2) * 0.00022 * gust
            } else {
                let h = octave(0.42, 1) * 0.04 + octave(0.15, 2) * 0.016 * gust + octave(0.052, 3) * 0.0048 * gust;
                h * if river { 1.35 } else { 1.0 } + octave(0.019, 4) * 0.0011 * gust
            }
        };
        let e = 0.004;
        let h = height(along, across);
        let calm = 0.35 + 0.65 * smooth(0.0, 0.18, d);
        let slope = [(height(along + e, across) - h) / e * calm, (height(along, across + e) - h) / e * calm];
        let (sx, sz) = if self.flow == 0 { (slope[0], slope[1]) } else { (slope[1], slope[0]) };
        let steep = if puddle { 1.0 } else { 1.7 };
        let (sx, sz) = (sx * steep, sz * steep);
let l = (sx * sx + sz * sz + 1.0).sqrt();
        let normal = [-sx / l, 1.0 / l, -sz / l];

        // the bed: pebbles and silt, seen through the shallows
        let silt = fbm3(p, 0.21, 4, seed + 20) - 0.5;
        let stone = fbm3(p, 0.028, 3, seed + 21) - 0.5;
        let grit = noise3(p.map(|x| x / 0.006), seed + 22) - 0.5;
        if puddle {
            let edge = d + (fbm3(p, 0.045, 4, seed + 30) - 0.5) * 0.11 + grit * 0.01;
            let water = smooth(0.09, 0.13, edge);
            let mud = [0.42, 0.33, 0.23].map(|c: f32| c * (1.0 + stone * 1.1 + grit * 0.7));
            let pool = tint.unwrap_or([0.23, 0.19, 0.14]).map(|c| c * (1.0 + silt * 0.5));
            let damp = smooth(0.01, 0.08, edge);
            let ground = mud.map(|c| c * (1.0 - 0.4 * damp));
            let mud_normal = [stone * 0.5 + grit * 0.4, 1.0, grit * 0.5 - stone * 0.3];
            return Water {
                color: mix(ground, pool, water),
                rough: lerp(0.85 - 0.6 * damp + grit * 0.2, 0.03, water),
                // The colour and roughness describe a soft wet edge. Fade its
                // bump detail over the same coverage instead of cutting at 50%.
                // Leave completely dry and flooded normals bit-for-bit alone.
                normal: if water <= 0.0 {
                    mud_normal
                } else if water >= 1.0 {
                    normal
                } else {
                    mix(mud_normal, normal, water)
                },
            };
        }
        let under = (d * 0.55 + silt * depth.min(0.7) * 0.4 + stone * 0.05).max(0.0).min(depth);
        let bed = [0.66, 0.58, 0.40].map(|c: f32| c * (1.0 + stone * 0.9 + grit * 0.45 + silt * 0.3));
        let clear = if river { [0.27, 0.42, 0.31] } else { [0.16, 0.46, 0.47] };
        let deep = tint.unwrap_or(if river { [0.12, 0.23, 0.18] } else { [0.05, 0.20, 0.30] });
        let mut color = mix(bed, clear, 1.0 - (-under / 0.34).exp());
        color = mix(color, deep, smooth(0.15, 0.9, under / depth.max(0.05)));
        let mut rough = 0.035 + 0.05 * smooth(0.4, 0.8, fbm3([along * 0.4, 0.0, across], 0.6, 3, seed + 23));

        // foam: a broken lace at the waterline, and streaks carried by a river
        let wide = if river { 0.11 } else { 0.085 };
        let ragged = d + (fbm3(p, 0.09, 4, seed + 40) - 0.5) * wide * 3.2 + grit * 0.012;
        let lace = fbm3(p, 0.022, 3, seed + 41);
        let holes = noise3(p.map(|x| x / 0.008), seed + 42);
        let mut foam = (1.0 - smooth(wide * 0.3, wide, ragged)) * smooth(0.36, 0.56, lace * 0.7 + holes * 0.3);
        foam = foam.max((1.0 - smooth(0.004, 0.018, ragged)) * 0.9);
        if river {
            let streak = fbm3([along * 0.22, 0.0, across * 1.4 + silt * 0.3], 0.16, 4, seed + 43);
            foam = foam.max(smooth(0.62, 0.74, streak) * smooth(0.45, 0.7, lace * 0.6 + holes * 0.4) * 0.8);
        }
        let white = 0.86 + grit * 0.2;
        color = mix(color, [white, white * 1.02, white * 1.02], foam);
        rough = lerp(rough, 0.85, foam);
        Water { color, rough, normal }
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|k| lerp(a[k], b[k], t.clamp(0.0, 1.0)))
}
fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finish::norm;

    fn rectangle(width: f32, length: f32) -> MeshData {
        MeshData {
            positions: vec![[0.0, 0.0, 0.0], [0.0, 0.0, length], [width, 0.0, length], [width, 0.0, 0.0]],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            normals: vec![[0.0, 1.0, 0.0]; 4],
            uvs: vec![[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]],
            mat_slots: vec![0; 2],
            ..Default::default()
        }
    }

    // Reconstruct the authored coverage field, not the normal interpolation.
    fn coverage(shore: &Shore, p: [f32; 3], seed: u64) -> f32 {
        let grit = noise3(p.map(|x| x / 0.006), seed + 22) - 0.5;
        let edge = shore.distance(p[0], p[2])
            + (fbm3(p, 0.045, 4, seed + 30) - 0.5) * 0.11 + grit * 0.01;
        smooth(0.09, 0.13, edge)
    }

    fn gap(a: [f32; 3], b: [f32; 3]) -> f32 {
        (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
    }

    #[test]
    fn puddle_normal_has_no_hard_switch_inside_soft_wet_edge() {
        // Find actual crossings of the coverage=.5 contour from the edge
        // toward the center, in both choices of the shore's long axis.
        let mut worst = 0.0f32;
        let mut crossings = 0;
        for (width, length) in [(1.2, 0.8), (0.8, 1.2)] {
            let shore = Shore::new(&rectangle(width, length));
            for seed in [1, 9, 17, 113] {
                for i in 0..8 {
                    let z = length * (0.22 + i as f32 * 0.08);
                    let p = |x| [x, 0.0, z];
                    let (mut lo, mut hi) = (0.0, 0.24);
                    assert_eq!(coverage(&shore, p(lo), seed), 0.0);
                    assert!(coverage(&shore, p(hi), seed) > 0.5);
                    // Bracket one true crossing even if the contour meanders.
                    for _ in 0..17 {
                        let mid = (lo + hi) * 0.5;
                        if coverage(&shore, p(mid), seed) > 0.5 { hi = mid; } else { lo = mid; }
                    }
                    assert!(coverage(&shore, p(lo), seed) <= 0.5);
                    assert!(coverage(&shore, p(hi), seed) > 0.5);
                    let a = shore.shade("puddle", p(lo), 0.03, None, seed);
                    let b = shore.shade("puddle", p(hi), 0.03, None, seed);
                    assert!(gap(a.color, b.color) < 0.004);
                    assert!((a.rough - b.rough).abs() < 0.004);
                    worst = worst.max(gap(norm(a.normal), norm(b.normal)));
                    crossings += 1;
                }
            }
        }
        assert_eq!(crossings, 64);
        eprintln!("puddle edge: {crossings} crossings, largest normal chord jump {worst:.7}");
        assert!(worst < 0.004, "hard normal jump {worst} across adjacent soft wet samples");
    }

    #[test]
    fn fully_dry_puddle_retains_original_mud_detail() {
        let shore = Shore::new(&rectangle(1.2, 0.8));
        for seed in [1, 9, 17, 113] {
            for i in 0..16 {
                let p = [0.0, 0.0, 0.8 * i as f32 / 16.0];
                assert_eq!(coverage(&shore, p, seed), 0.0);
                let stone = fbm3(p, 0.028, 3, seed + 21) - 0.5;
                let grit = noise3(p.map(|x| x / 0.006), seed + 22) - 0.5;
                assert_eq!(
                    shore.shade("puddle", p, 0.03, None, seed).normal,
                    [stone * 0.5 + grit * 0.4, 1.0, grit * 0.5 - stone * 0.3]
                );
            }
        }
    }
}
