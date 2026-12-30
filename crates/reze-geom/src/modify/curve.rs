//! Copies (along a curve, in a ring, in a grid, on a surface) and bending along a curve.

use super::topo::{Deform, Topo};
use super::{bad, budget, point};
use crate::bulk::Xf;
use crate::surface::Ground;
use glam::{DMat3, DQuat, DVec3};
use rayon::prelude::*;
use reze_types::{MeshData, RezeResult, ScalarInput};

/// A smooth curve through the given points (centripetal Catmull-Rom), as a fine polyline.
pub struct Path {
    pub(crate) p: Vec<DVec3>,
    pub(crate) s: Vec<f64>,
    pub(crate) tan: Vec<DVec3>,
    pub(crate) up: Vec<DVec3>,
    pub(crate) looped: bool,
}

impl Path {
    pub fn new(points: &[[ScalarInput; 3]]) -> RezeResult<Path> {
        let mut c = points.iter().map(point).collect::<RezeResult<Vec<_>>>()?;
        c.dedup_by(|a, b| a.distance(*b) < 1e-6);
        if c.len() < 2 {
            return Err(bad("a path needs at least two different points"));
        }
        let n = c.len();
        let looped = n > 3 && c[0].distance(c[n - 1]) < 1e-6;
        let at = |i: isize| -> DVec3 {
            if looped {
                c[i.rem_euclid(n as isize - 1) as usize]
            } else if i < 0 {
                c[0] * 2.0 - c[1]
            } else if i >= n as isize {
                c[n - 1] * 2.0 - c[n - 2]
            } else {
                c[i as usize]
            }
        };
        const STEPS: usize = 48;
        let mut p = vec![c[0]];
        for i in 0..n as isize - 1 {
            let q = [at(i - 1), at(i), at(i + 1), at(i + 2)];
            let mut k = [0.0; 4];
            for j in 1..4 {
                k[j] = k[j - 1] + q[j].distance(q[j - 1]).sqrt().max(1e-6);
            }
            for step in 1..=STEPS {
                let t = k[1] + (k[2] - k[1]) * step as f64 / STEPS as f64;
                let mix = |a: DVec3, b: DVec3, x: f64, y: f64| (a * (y - t) + b * (t - x)) / (y - x);
                let a1 = mix(q[0], q[1], k[0], k[1]);
                let a2 = mix(q[1], q[2], k[1], k[2]);
                let a3 = mix(q[2], q[3], k[2], k[3]);
                let b1 = mix(a1, a2, k[0], k[2]);
                let b2 = mix(a2, a3, k[1], k[3]);
                p.push(mix(b1, b2, k[1], k[2]));
            }
        }
        let m = p.len();
        let mut s = vec![0.0; m];
        for i in 1..m {
            s[i] = s[i - 1] + p[i].distance(p[i - 1]);
        }
        let tan: Vec<DVec3> = (0..m)
            .map(|i| {
                let (a, b) = if looped && (i == 0 || i == m - 1) {
                    (p[m - 2], p[1])
                } else {
                    (p[i.saturating_sub(1)], p[(i + 1).min(m - 1)])
                };
                (b - a).normalize_or(DVec3::Z)
            })
            .collect();
        // carry "up" along without twisting, starting as close to +y as possible
        let start = if tan[0].y.abs() > 0.99 { DVec3::NEG_Z } else { DVec3::Y };
        let mut up = vec![(start - tan[0] * start.dot(tan[0])).normalize()];
        for i in 1..m {
            let u = DQuat::from_rotation_arc(tan[i - 1], tan[i]) * up[i - 1];
            up.push((u - tan[i] * u.dot(tan[i])).normalize_or(up[i - 1]));
        }
        if looped {
            // spread the leftover twist so the ends meet
            let (a, b) = (up[m - 1], up[0]);
            let twist = a.cross(b).dot(tan[0]).atan2(a.dot(b));
            for i in 0..m {
                up[i] = DQuat::from_axis_angle(tan[i], twist * s[i] / s[m - 1]) * up[i];
            }
        }
        Ok(Path {
            p,
            s,
            tan,
            up,
            looped,
        })
    }

    /// The same line pulled onto a surface, with "up" facing away from it.
    pub(crate) fn on(&self, ground: &Ground) -> RezeResult<Path> {
        let none = || bad("the body to follow is empty");
        let hits: Vec<(DVec3, DVec3)> =
            self.p.par_iter().map(|p| ground.at(*p)).collect::<Option<_>>().ok_or_else(none)?;
        let (mut p, mut up) = (Vec::new(), Vec::new());
        let step = self.length() * 1e-6;
        for (a, n) in hits {
            if p.last().is_none_or(|b| a.distance(*b) > step) {
                p.push(a);
                up.push(n);
            }
        }
        let m = p.len();
        if m < 2 {
            return Err(bad("all points of the path land on one spot of the body; put them farther apart"));
        }
        let mut s = vec![0.0; m];
        for i in 1..m {
            s[i] = s[i - 1] + p[i].distance(p[i - 1]);
        }
        let tan: Vec<DVec3> = (0..m)
            .map(|i| {
                let (a, b) = if self.looped && (i == 0 || i == m - 1) {
                    (p[m - 2], p[1])
                } else {
                    (p[i.saturating_sub(1)], p[(i + 1).min(m - 1)])
                };
                (b - a).normalize_or(DVec3::Z)
            })
            .collect();
        for i in 0..m {
            up[i] = (up[i] - tan[i] * up[i].dot(tan[i])).normalize_or(tan[i].any_orthonormal_vector());
        }
        Ok(Path { p, s, tan, up, looped: self.looped })
    }

    /// Every point of the fine polyline with its direction and distance from the start.
    pub fn line(&self) -> Vec<(DVec3, DVec3, f64)> {
        (0..self.p.len()).map(|i| (self.p[i], self.tan[i], self.s[i])).collect()
    }

    pub fn length(&self) -> f64 {
        self.s[self.s.len() - 1]
    }

    /// Position and rotation (+z along the curve, +y up) at distance `d`; straight past the ends.
    pub fn frame(&self, d: f64) -> (DVec3, DMat3) {
        let l = self.length();
        let d = if self.looped { d.rem_euclid(l) } else { d };
        let i = self
            .s
            .partition_point(|&x| x <= d)
            .clamp(1, self.s.len() - 1);
        let f = ((d - self.s[i - 1]) / (self.s[i] - self.s[i - 1]).max(1e-12)).clamp(0.0, 1.0);
        let t = self.tan[i - 1].lerp(self.tan[i], f).normalize_or(self.tan[i]);
        let u = self.up[i - 1].lerp(self.up[i], f);
        let u = (u - t * u.dot(t)).try_normalize().unwrap_or_else(|| {
            (self.up[i] - t * self.up[i].dot(t)).normalize_or(t.any_orthonormal_vector())
        });
        let mut at = self.p[i - 1].lerp(self.p[i], f);
        at += t * (d - d.clamp(0.0, l));
        (at, DMat3::from_cols(u.cross(t), u, t))
    }
}

/// Write each copy directly to its final range. A row of small fasteners can contain
/// millions of copies, so don't collect either the transforms or the intermediate meshes.
fn copies(
    base: &MeshData,
    count: usize,
    what: &str,
    at: &(dyn Fn(usize) -> (DVec3, DQuat, f64) + Sync),
) -> RezeResult<MeshData> {
    if count == 0 {
        return Err(bad(format!("{what}: no copies to make; count must be at least 1")));
    }
    budget(count.saturating_mul(base.indices.len()), what)?;
    array_copies(base, count, what, at)
}

/// Share the direct writer with linear and polar arrays. Native modifiers
/// check their triangle budget before entering this common path.
pub(crate) fn array_copies(
    base: &MeshData,
    count: usize,
    what: &str,
    at: &(dyn Fn(usize) -> (DVec3, DQuat, f64) + Sync),
) -> RezeResult<MeshData> {
    let (p, n, t) = (base.positions.len(), base.normals.len(), base.indices.len());
    let tris = count.saturating_mul(t);
    let verts = count.saturating_mul(p);
    if verts >= u32::MAX as usize {
        return Err(bad(format!(
            "{what} would make {verts} vertices (limit 4294967294); split the shape into several parts"
        )));
    }
    // Keep merge_meshes' channel policy. A copy uses the same joint palette.
    crate::ops::joined_skin([base])?;
    let frames = crate::ops::tangent_count(base)?;
    let mut out = MeshData {
        positions: vec![[0.0; 3]; verts],
        normals: vec![[0.0; 3]; n * count],
        tangents: vec![[0.0; 4]; frames * count],
        indices: vec![[0; 3]; tris],
        uvs: base.uvs.repeat(count),
        uvs1: base.uvs1.repeat(count),
        joints: base.joints.repeat(count),
        weights: base.weights.repeat(count),
        colors: if base.colors.len() == p { base.colors.repeat(count) } else { Vec::new() },
        mat_slots: if base.mat_slots.len() == t {
            base.mat_slots.repeat(count)
        } else {
            vec![0; tris]
        },
        closed: base.closed,
    };
    // Split all slices at the same copy, even if normals or tangents are absent.
    let write = |start: usize,
                 len: usize,
                 pos: &mut [[f32; 3]],
                 norm: &mut [[f32; 3]],
                 tangent: &mut [[f32; 4]],
                 idx: &mut [[u32; 3]]| {
        for j in 0..len {
            let i = start + j;
            let (offset, rotation, scale) = at(i);
            Xf::new(offset, rotation, DVec3::splat(scale)).write_copy(
                base,
                (i * p) as u32,
                &mut pos[j * p..(j + 1) * p],
                &mut norm[j * n..(j + 1) * n],
                &mut tangent[j * frames..(j + 1) * frames],
                &mut idx[j * t..(j + 1) * t],
            );
        }
    };
    let block = (2048 / p.max(t).max(1)).clamp(1, 64);
    if count <= block || rayon::current_num_threads() == 1 {
        write(0, count, &mut out.positions, &mut out.normals, &mut out.tangents, &mut out.indices);
    } else {
        let all = (0, count, &mut out.positions[..], &mut out.normals[..], &mut out.tangents[..], &mut out.indices[..]);
        rayon::iter::split(all, |(i, len, pos, norm, tangent, idx)| {
            if len <= block {
                return ((i, len, pos, norm, tangent, idx), None);
            }
            let k = len / 2;
            let (pa, pb) = pos.split_at_mut(k * p);
            let (na, nb) = norm.split_at_mut(k * n);
            let (fa, fb) = tangent.split_at_mut(k * frames);
            let (ta, tb) = idx.split_at_mut(k * t);
            ((i, k, pa, na, fa, ta), Some((i + k, len - k, pb, nb, fb, tb)))
        })
        .for_each(|(i, len, pos, norm, tangent, idx)| write(i, len, pos, norm, tangent, idx));
    }
    Ok(out)
}

pub(super) fn along(
    base: &MeshData,
    path: &Path,
    count: Option<u32>,
    spacing: Option<f64>,
    ground: Option<&Ground>,
) -> RezeResult<MeshData> {
    let l = path.length();
    let (count, gaps) = match (count, spacing) {
        (Some(n), None) => {
            budget(n as usize, "along")?;
            let gaps = if path.looped { n } else { n.saturating_sub(1) }.max(1);
            (n as usize, gaps)
        }
        (None, Some(s)) => {
            let end = if path.looped { l - 0.5 * s } else { l + 1e-6 };
            let steps = (end / s) as usize;
            budget(steps, "along")?;
            (steps + 1, 1)
        }
        _ => return Err(bad("along needs either a count or a spacing")),
    };
    budget(count.saturating_mul(base.indices.len()), "along")?;
    let (tall, foot) = if ground.is_some() {
        let (lo, hi) = base.bounds();
        let tall = (hi[1] - lo[1]) as f64;
        let mut low: Vec<[f32; 3]> = base
            .positions
            .iter()
            .filter(|p| (p[1] - lo[1]) as f64 <= tall * 0.01)
            .copied()
            .collect();
        low.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        low.dedup();
        // A wide foot needs only a sample of its points.
        let every = low.len().div_ceil(256).max(1);
        let foot: Vec<DVec3> = low.iter().step_by(every).map(|p| DVec3::from_array(p.map(f64::from))).collect();
        (tall, foot)
    } else {
        (0.0, Vec::new())
    };
    copies(base, count, "along", &|i| {
        let d = match spacing {
            Some(s) => i as f64 * s,
            None => l * i as f64 / gaps as f64,
        };
        let (mut p, m) = path.frame(d);
        if let Some(g) = ground {
            // down until the whole underside is in the surface
            let gap = foot
                .iter()
                .filter_map(|f| {
                    let q = p + m * *f;
                    g.at(q).map(|(a, _)| (q - a).dot(m.y_axis))
                })
                .fold(0.0, f64::max);
            p -= m.y_axis * (gap.min(tall * 0.5) + tall * 0.02);
        }
        (p, DQuat::from_mat3(&m).normalize(), 1.0)
    })
}

pub(super) fn ring(base: &MeshData, count: u32, radius: f64) -> RezeResult<MeshData> {
    budget(count as usize, "ring")?;
    copies(base, count as usize, "ring", &|i| {
        let q = DQuat::from_rotation_y(std::f64::consts::TAU * i as f64 / count as f64);
        (q * DVec3::new(radius, 0.0, 0.0), q, 1.0)
    })
}

pub(super) fn grid(base: &MeshData, n: [u32; 3], step: DVec3) -> RezeResult<MeshData> {
    let total = n.iter().fold(1usize, |a, &b| a.saturating_mul(b as usize));
    budget(total, "grid")?;
    let mid = |k: u32, n: u32| k as f64 - (n as f64 - 1.0) / 2.0;
    copies(base, total, "grid", &|index| {
        // Z runs fastest. Centre in X and Z, stack upward in Y.
        let row = index as u32 / n[2];
        let (i, j, k) = (row / n[1], row % n[1], index as u32 % n[2]);
        let p = DVec3::new(mid(i, n[0]), j as f64, mid(k, n[2])) * step;
        (p, DQuat::IDENTITY, 1.0)
    })
}

/// splitmix64, as a number from 0 to 1.
pub(crate) fn random(x: u64) -> f64 {
    let mut h = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((h ^ (h >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

/// Where the copies of `scatter` go: place, turn and size of copy `i`, the same for the same seed.
pub struct Spots {
    surface: Topo,
    areas: Vec<f64>,
    sum: f64,
    seed_bits: u64,
    scale: [f64; 2],
    tilt: f64,
}

impl Spots {
    pub fn new(on: &MeshData, seed: u32, scale: [f64; 2], tilt: f64) -> RezeResult<Spots> {
        if !scale.iter().all(|s| s.is_finite() && *s > 0.0) || scale[0] > scale[1] {
            return Err(bad("scatter: the scale range must be two numbers above zero, small first"));
        }
        let surface = Topo::of(on);
        let mut sum = 0.0;
        let areas: Vec<f64> = (0..surface.t.len())
            .map(|t| {
                sum += surface.area_normal(t).length();
                sum
            })
            .collect();
        if sum <= 0.0 {
            return Err(bad("scatter: the surface to scatter on has no area"));
        }
        // Keep the old low 24 seed bits at 40..64. The previously lost high byte
        // fits at 32..40, above the copy index (at most five million) and draw.
        let seed_bits = u64::from(seed.rotate_left(8)) << 32;
        Ok(Spots { surface, areas, sum, seed_bits, scale, tilt })
    }

    pub fn at(&self, i: usize) -> (DVec3, DQuat, f64) {
        let Spots { surface, areas, sum, seed_bits, scale, tilt } = self;
        let r = |k: u64| random(seed_bits ^ ((i as u64) << 4) ^ k);
        let t = areas.partition_point(|&a| a <= r(0) * sum).min(areas.len() - 1);
        let [a, b, c] = surface.t[t].map(|v| surface.v[v as usize]);
        let (u, w) = (r(1).sqrt(), r(2));
        let p = a * (1.0 - u) + b * (u * (1.0 - w)) + c * (u * w);
        let up = surface.normal(t);
        let lean_to = r(3) * std::f64::consts::TAU;
        let lean =
            DQuat::from_axis_angle(DVec3::new(lean_to.cos(), 0.0, lean_to.sin()), tilt * r(4));
        let spin = DQuat::from_rotation_y(r(5) * std::f64::consts::TAU);
        let q = DQuat::from_rotation_arc(DVec3::Y, up) * lean * spin;
        (p, q.normalize(), scale[0] + (scale[1] - scale[0]) * r(6))
    }
}

pub(super) fn scatter(
    base: &MeshData,
    on: &MeshData,
    count: u32,
    seed: u32,
    scale: [f64; 2],
    tilt: f64,
) -> RezeResult<MeshData> {
    let spots = Spots::new(on, seed, scale, tilt)?;
    budget((count as usize).saturating_mul(base.indices.len()), "scatter")?;
    copies(base, count as usize, "scatter", &|i| spots.at(i))
}

pub(super) fn bend_along(base: &MeshData, path: &Path) -> RezeResult<MeshData> {
    let (lo, hi) = base.bounds();
    let size = (0..3).map(|k| (hi[k] - lo[k]) as f64).fold(0.0, f64::max);
    let fine = (path.length() / 64.0).min(size / 24.0).max(size / 400.0);
    let mut shape = Deform::refined(base.clone(), fine)?;
    shape.topo.v.par_iter_mut().for_each(|v| {
        let (p, frame) = path.frame(v.z);
        *v = p + frame.x_axis * v.x + frame.y_axis * v.y;
    });
    shape.mesh()
}

/// Lays the shape on a body: its length (z) is fitted to the path, y = 0 is the surface, and it
/// also follows the body across its width. The whole is sunk by a hair so no gap shows.
pub(super) fn lay(base: &MeshData, path: &Path, ground: &Ground) -> RezeResult<MeshData> {
    let (lo, hi) = base.bounds();
    let long = (hi[2] - lo[2]) as f64;
    if long <= 0.0 {
        return Err(bad("bend_along: the shape has no length along z"));
    }
    let fit = path.length() / long;
    let sink = (hi[1] - lo[1]) as f64 * 0.02;
    let mut m = base.clone();
    for p in &mut m.positions {
        p[2] = ((p[2] - lo[2]) as f64 * fit) as f32;
    }
    let wide = ((hi[0] - lo[0]) as f64).max(path.length());
    let fine = (path.length() / 64.0).min(wide / 24.0).max(wide / 400.0);
    let mut shape = Deform::refined(m, fine)?;
    shape.topo.v.par_iter_mut().for_each(|v| {
        let (p, frame) = path.frame(v.z);
        let (at, up) = ground.at(p + frame.x_axis * v.x).unwrap_or((p, frame.y_axis));
        *v = at + up * (v.y - sink);
    });
    shape.mesh()
}
