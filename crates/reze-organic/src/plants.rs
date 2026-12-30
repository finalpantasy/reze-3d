//! Leaves, fronds, grass and ferns: thin sheets seen from both sides.
//!
//! Vertex color: red, green, blue are a shade that multiplies the paint; alpha is how far the
//! wind may move the point, 0 at the root to 1 at the loosest tip.

use glam::DVec3;
use rayon::prelude::*;
use reze_types::{MeshData, RezeError, RezeResult};
use serde::{Deserialize, Serialize};

use crate::Rng;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GrassRecipe {
    pub width: f64,
    pub depth: f64,
    pub height: f64,
    #[serde(default)]
    pub seed: u64,
    pub blades: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FernRecipe {
    pub size: f64,
    #[serde(default)]
    pub seed: u64,
    pub fronds: u32,
}

pub(crate) struct Sheet {
    pub m: MeshData,
}

impl Sheet {
    pub fn new() -> Sheet {
        Sheet { m: MeshData::default() }
    }
    pub fn point(&mut self, p: DVec3, n: DVec3, uv: [f64; 2], shade: [f64; 3], wind: f64) -> u32 {
        self.m.positions.push(p.as_vec3().to_array());
        self.m.normals.push(n.normalize_or(DVec3::Y).as_vec3().to_array());
        self.m.uvs.push(uv.map(|x| x as f32));
        let c = [shade[0], shade[1], shade[2], wind];
        self.m.colors.push(c.map(|x| x.clamp(0.0, 1.0) as f32));
        self.m.positions.len() as u32 - 1
    }
    pub fn tri(&mut self, a: u32, b: u32, c: u32) {
        self.m.indices.push([a, b, c]);
    }
    pub fn join(parts: Vec<Sheet>) -> MeshData {
        let mut all = MeshData::default();
        for p in parts {
            let base = all.positions.len() as u32;
            all.positions.extend(p.m.positions);
            all.normals.extend(p.m.normals);
            all.uvs.extend(p.m.uvs);
            all.colors.extend(p.m.colors);
            all.indices.extend(p.m.indices.into_iter().map(|t| t.map(|i| i + base)));
        }
        all.mat_slots = vec![0; all.indices.len()];
        all
    }
}

/// A little lighter, darker, yellower or bluer.
pub(crate) fn shade(r: &mut Rng, light: f64) -> [f64; 3] {
    let (l, warm) = (light * r.range(0.86, 1.0), r.range(-0.07, 0.07));
    [l * (1.0 + warm), l, l * (1.0 - warm)].map(|x| x.min(1.0))
}

/// A leafy arm: a stem along `path` with pairs of leaflets, `long` at the widest.
/// The leaflets fold down from the stem; `bend` is the wind at the root and at the tip.
pub(crate) struct Frond<'a> {
    pub path: &'a [DVec3],
    pub up: DVec3,
    pub long: f64,
    pub wide: f64,
    pub stem: f64,
    pub bare: f64,
    pub droop: f64,
    pub pairs: usize,
    pub wind: (f64, f64),
}

impl Frond<'_> {
    pub fn add(&self, s: &mut Sheet, r: &mut Rng, light: f64) {
        let n = self.path.len();
        let at = |t: f64| {
            let x = (t.clamp(0.0, 1.0) * (n - 1) as f64).min(n as f64 - 1.000001);
            let i = x as usize;
            (self.path[i].lerp(self.path[i + 1], x - i as f64), (self.path[i + 1] - self.path[i]).normalize_or(DVec3::Y))
        };
        let frame = |t: f64| {
            let (p, d) = at(t);
            let side = d.cross(self.up).try_normalize().unwrap_or_else(|| d.any_orthonormal_vector());
            (p, d, side, side.cross(d))
        };
        let color = shade(r, light);
        let wind = |t: f64| self.wind.0 + (self.wind.1 - self.wind.0) * t * t;
        // the stem is a shallow roof
        let steps = (n - 1).min(10);
        let mut last: Option<[u32; 3]> = None;
        for k in 0..=steps {
            let t = k as f64 / steps as f64;
            let (p, _, side, up) = frame(t);
            let w = self.stem * (1.0 - 0.85 * t);
            let dark = color.map(|c| c * 0.8);
            let ring = [
                s.point(p - side * w - up * w * 0.6, up - side, [0.0, t], dark, wind(t)),
                s.point(p + up * w * 0.4, up, [0.5, t], dark, wind(t)),
                s.point(p + side * w - up * w * 0.6, up + side, [1.0, t], dark, wind(t)),
            ];
            if let Some(b) = last {
                for (x, y) in [(0, 1), (1, 2)] {
                    s.tri(b[x], b[y], ring[y]);
                    s.tri(b[x], ring[y], ring[x]);
                }
            }
            last = Some(ring);
        }
        for k in 0..self.pairs {
            let t = self.bare + (1.0 - self.bare) * (k as f64 + 0.5) / self.pairs as f64;
            let (p, d, side, up) = frame(t);
            // widest a third of the way out, short at the tip
            let u = (t - self.bare) / (1.0 - self.bare);
            let size = (1.0 - u).powf(0.75) * (0.45 + 0.55 * (u * 4.0).min(1.0));
            for sign in [-1.0, 1.0] {
                let long = self.long * size * r.range(0.9, 1.08);
                let wide = self.wide * (0.35 + 0.65 * size);
                let lean = 0.35 + 0.75 * u + r.range(-0.08, 0.08);
                let out = (side * sign + d * lean - up * self.droop * 0.35).normalize();
                let sag = up * -(self.droop * long * 0.55);
                let nr = (up + side * sign * 0.35).normalize();
                let c = color.map(|c| c * r.range(0.92, 1.0));
                let w = wind(t);
                let a = s.point(p, nr, [0.5, 0.0], c.map(|c| c * 0.8), w);
                let mid = p + out * long * 0.45 + sag * 0.25;
                let across = out.cross(up).normalize_or(d) * wide * 0.5;
                let (l, h) = (mid - across, mid + across);
                let b = s.point(l, nr, [0.0, 0.45], c, w + 0.03);
                let e = s.point(h, nr, [1.0, 0.45], c, w + 0.03);
                let tip = s.point(p + out * long + sag, (nr - DVec3::Y * self.droop * 0.3).normalize(), [0.5, 1.0], c, w + 0.08);
                s.tri(a, e, b);
                s.tri(b, e, tip);
            }
        }
    }
}

/// An arc that leaves in `dir` and gives way to its own weight.
pub(crate) fn arc(from: DVec3, dir: DVec3, long: f64, sag: f64, steps: usize) -> Vec<DVec3> {
    let mut p = from;
    let mut d = dir;
    let mut out = vec![p];
    for _ in 0..steps {
        d = (d - DVec3::Y * sag / steps as f64).normalize_or(-DVec3::Y);
        p += d * long / steps as f64;
        out.push(p);
    }
    out
}

pub fn grass(g: &GrassRecipe) -> RezeResult<MeshData> {
    let good = [g.width, g.depth, g.height].iter().all(|x| x.is_finite() && *x > 0.0);
    if !good || g.blades == 0 || g.blades > 500_000 {
        return Err(RezeError::invalid("grass: width, depth and height must be more than zero, with 1 to 500000 blades"));
    }
    // tufts: blades share a root and fan out
    let tufts = (g.blades as usize).div_ceil(7);
    let columns = (tufts as f64 * g.width / g.depth).sqrt().ceil().max(1.0);
    let rows = (tufts as f64 / columns).ceil();
    let parts: Vec<Sheet> = (0..tufts)
        .into_par_iter()
        .with_min_len(64)
        .map(|i| {
            let mut r = Rng::new(g.seed.wrapping_mul(7919).wrapping_add(i as u64));
            let mut s = Sheet::new();
            let cell = (g.width / columns, g.depth / rows);
            let (cx, cz) = (i as f64 % columns, (i as f64 / columns).floor());
            let root = DVec3::new(
                (cx + r.range(0.1, 0.9)) * cell.0 - g.width * 0.5,
                0.0,
                (cz + r.range(0.1, 0.9)) * cell.1 - g.depth * 0.5,
            );
            let tall = g.height * r.range(0.6, 1.0);
            let light = r.range(0.8, 1.0);
            for _ in 0..7.min(g.blades as usize - i * 7) {
                let a = r.range(0.0, std::f64::consts::TAU);
                let out = DVec3::new(a.cos(), 0.0, a.sin());
                let h = tall * r.range(0.6, 1.0);
                let lean = r.range(0.1, 0.75);
                let start = root + out * g.height * r.range(0.0, 0.07);
                let w = g.height * r.range(0.012, 0.02);
                let side = DVec3::new(-out.z, 0.0, out.x);
                // the blade leans, then its tip falls over
                let at = |t: f64| start + (DVec3::Y * (t - 0.32 * lean * t * t) + out * lean * t * t * 0.8) * h;
                let c = shade(&mut r, light);
                let n = |t: f64| (DVec3::Y * (0.55 + 0.5 * t * lean) - out * 0.35).normalize();
                let mut last: Option<[u32; 2]> = None;
                for (t, wide) in [(0.0, 0.8), (0.38, 1.0), (0.74, 0.72)] {
                    let dark = c.map(|c| c * (0.45 + 0.55 * f64::min(t * 1.6, 1.0)));
                    let ring = [
                        s.point(at(t) - side * w * wide, n(t) - side * 0.35, [0.0, t], dark, t * t),
                        s.point(at(t) + side * w * wide, n(t) + side * 0.35, [1.0, t], dark, t * t),
                    ];
                    if let Some(b) = last {
                        // Keep the front face on the same side as the authored normals.
                        s.tri(b[0], b[1], ring[1]);
                        s.tri(b[0], ring[1], ring[0]);
                    }
                    last = Some(ring);
                }
                let tip = s.point(at(1.0), n(1.0), [0.5, 1.0], c, 1.0);
                if let Some(b) = last {
                    s.tri(b[0], b[1], tip);
                }
            }
            s
        })
        .collect();
    Ok(Sheet::join(parts))
}

pub fn fern(f: &FernRecipe) -> RezeResult<MeshData> {
    if !(f.size.is_finite() && f.size > 0.0) || f.fronds == 0 || f.fronds > 200 {
        return Err(RezeError::invalid("fern: the size must be more than zero, with 1 to 200 fronds"));
    }
    let parts: Vec<Sheet> = (0..f.fronds)
        .into_par_iter()
        .map(|i| {
            let mut r = Rng::new(f.seed.wrapping_mul(104_729).wrapping_add(i as u64));
            let mut s = Sheet::new();
            // young fronds stand up in the middle, old ones hang outside
            let age = (i as f64 + 0.5) / f.fronds as f64;
            let a = i as f64 * 2.399963 + r.range(-0.25, 0.25);
            let out = DVec3::new(a.cos(), 0.0, a.sin());
            let rise = 1.35 - 0.6 * age;
            let dir = (out * rise.cos() + DVec3::Y * rise.sin()).normalize();
            let long = f.size * 0.62 * r.range(0.85, 1.05) * (0.7 + 0.3 * age);
            let path = arc(out * f.size * 0.012, dir, long, 1.1 + 0.5 * age, 14);
            Frond {
                path: &path,
                up: DVec3::Y + out * 0.2,
                long: long * 0.27,
                wide: long * 0.045,
                stem: f.size * 0.006,
                bare: 0.14,
                droop: 0.25,
                pairs: 22,
                wind: (0.0, 0.85),
            }
            .add(&mut s, &mut r, 1.0 - 0.25 * age);
            s
        })
        .collect();
    Ok(Sheet::join(parts))
}

#[cfg(test)]
mod grass_winding_tests {
    use super::*;

    #[test]
    fn grass_triangle_winding_agrees_with_authored_normals() {
        for (seed, blades) in [(7, 7), (0, 1), (11, 8), (19, 64), (31, 1024)] {
            let mesh = grass(&GrassRecipe {
                width: 1.0, depth: 1.0, height: 0.4, seed, blades,
            }).unwrap();
            assert_eq!(mesh.positions.len(), blades as usize * 7);
            assert_eq!(mesh.indices.len(), blades as usize * 5);
            let mut min_dot = 1.0f64;
            let mut backwards = 0usize;
            for tri in &mesh.indices {
                let [a, b, c] = tri.map(|i| glam::Vec3::from_array(mesh.positions[i as usize]).as_dvec3());
                let normal = (b - a).cross(c - a).try_normalize().expect("nondegenerate blade");
                for i in tri {
                    let authored = glam::Vec3::from_array(mesh.normals[*i as usize]).as_dvec3();
                    let dot = normal.dot(authored);
                    min_dot = min_dot.min(dot);
                    if dot <= 0.0 { backwards += 1; }
                }
            }
            eprintln!("grass seed={seed} blades={blades}: backwards={backwards}, min dot={min_dot:.6}");
            assert_eq!(backwards, 0, "blade lighting is on the wrong side");
        }
    }
}
