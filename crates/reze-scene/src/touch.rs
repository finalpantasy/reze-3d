//! Questions about loose triangles, without a scene: where a ray lands, how far apart two shapes
//! are, and how far one can slide before it touches the other.

use super::{
    bvh_pair_clearance, closest_point_on_tri, moller_trumbore, ray_aabb_hit, TriBvh, WorldTri,
};
use glam::DVec3;
use rayon::prelude::*;

pub struct Solid {
    tris: Vec<WorldTri>,
    bvh: TriBvh,
    pub min: DVec3,
    pub max: DVec3,
}

impl Solid {
    pub fn new(tris: impl IntoIterator<Item = [DVec3; 3]>) -> Solid {
        let tris: Vec<WorldTri> = tris
            .into_iter()
            .map(|v| WorldTri {
                v,
                nrm: (v[1] - v[0]).cross(v[2] - v[0]).normalize_or_zero(),
                node_idx: 0,
            })
            .collect();
        let bvh = TriBvh::build(&tris);
        let (min, max) = bvh.nodes.first().map_or((DVec3::ZERO, DVec3::ZERO), |n| (n.min, n.max));
        Solid { tris, bvh, min, max }
    }

    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    /// The same triangles after `f`.
    pub fn mapped(&self, f: impl Fn(DVec3) -> DVec3) -> Solid {
        Solid::new(self.tris.iter().map(|t| t.v.map(&f)))
    }

    /// Smallest distance and the closest points; 0 when they touch, cross or one is inside.
    pub fn distance(&self, o: &Solid) -> (f64, DVec3, DVec3) {
        let (d, _, a, b) = bvh_pair_clearance(&self.tris, &self.bvh, &o.tris, &o.bvh);
        (d, a, b)
    }

    /// The surface point nearest to `p` and the way that surface faces.
    pub fn nearest(&self, p: DVec3) -> Option<(DVec3, DVec3)> {
        let near = self.tris.iter().filter(|t| t.nrm != DVec3::ZERO).map(|t| {
            let (d, q) = closest_point_on_tri(p, t.v[0], t.v[1], t.v[2]);
            (d, q, t.nrm)
        });
        // on an edge several faces are equally near: take the one that looks at the point most
        let mut best: Option<(f64, DVec3, DVec3)> = None;
        for (d, q, n) in near {
            let toward = |q: DVec3, n: DVec3| (p - q).dot(n);
            let better = best.is_none_or(|(bd, bq, bn)| {
                d < bd - 1e-15 || (d <= bd + 1e-15 && toward(q, n) > toward(bq, bn) + 1e-9)
            });
            if better {
                best = Some((d, q, n));
            }
        }
        best.map(|(_, q, n)| (q, n))
    }

    /// First surface along a ray: the point and the way the surface faces there.
    pub fn ray(&self, from: DVec3, dir: DVec3) -> Option<(DVec3, DVec3)> {
        let dir = dir.try_normalize()?;
        let inv = DVec3::ONE / dir.map(|d| if d.abs() < 1e-300 { 1e-300 } else { d });
        let mut best: Option<(f64, usize)> = None;
        let mut todo = if self.bvh.nodes.is_empty() { vec![] } else { vec![0usize] };
        while let Some(i) = todo.pop() {
            let n = &self.bvh.nodes[i];
            let reach = best.map_or(1e12, |b| b.0);
            let pad = DVec3::splat(1e-9);
            if ray_aabb_hit(from, inv, n.min - pad, n.max + pad, reach).is_none() {
                continue;
            }
            if !n.is_leaf() {
                todo.extend([n.left, n.right]);
                continue;
            }
            for &t in &self.bvh.tri_indices[n.tri_start..n.tri_start + n.tri_count] {
                let v = &self.tris[t].v;
                if let Some(d) = moller_trumbore(from, dir, v[0], v[1], v[2], 1e12) {
                    // the lower number wins a tie, so the answer never depends on search order
                    if best.is_none_or(|b| d < b.0 - 1e-12 || (d <= b.0 + 1e-12 && t < b.1)) {
                        best = Some((d, t));
                    }
                }
            }
        }
        best.map(|(d, t)| {
            let n = self.tris[t].nrm;
            (from + dir * d, if n.dot(dir) > 0.0 { -n } else { n })
        })
    }

    /// How far this shape can travel along `dir` until it first touches `other`.
    /// The two must not overlap at the start. None: it passes by.
    pub fn travel(&self, dir: DVec3, other: &Solid) -> Option<f64> {
        let w = dir.try_normalize()?;
        if self.is_empty() || other.is_empty() {
            return None;
        }
        let u = w.any_orthonormal_vector();
        let v = w.cross(u);
        let turn = |p: DVec3| DVec3::new(p.dot(u), p.dot(v), p.dot(w));
        let a = self.mapped(turn);
        let b = other.mapped(turn);
        // 5 micrometers narrower, so sliding along a wall is not a hit
        let mid = (a.min + a.max) / 2.0;
        let slim = |lo: f64, hi: f64| (1.0 - 1e-5 / (hi - lo).max(1e-12)).max(0.9);
        let k = DVec3::new(slim(a.min.x, a.max.x), slim(a.min.y, a.max.y), 1.0);
        let hit = |t: &WorldTri| {
            let s = t.v.map(|p| mid + (p - mid) * k);
            let (lo, hi) = (s[0].min(s[1]).min(s[2]), s[0].max(s[1]).max(s[2]));
            let mut best = f64::INFINITY;
            let mut todo = vec![0usize];
            while let Some(i) = todo.pop() {
                let n = &b.bvh.nodes[i];
                if n.min.x > hi.x
                    || n.max.x < lo.x
                    || n.min.y > hi.y
                    || n.max.y < lo.y
                    || n.min.z - hi.z >= best
                    || n.max.z < lo.z - 1e-6
                {
                    continue;
                }
                if !n.is_leaf() {
                    todo.extend([n.left, n.right]);
                    continue;
                }
                for &j in &b.bvh.tri_indices[n.tri_start..n.tri_start + n.tri_count] {
                    best = best.min(tri_travel(&s, &b.tris[j].v));
                }
            }
            best
        };
        let best = a.tris.par_iter().with_min_len(64).map(hit).reduce(|| f64::INFINITY, f64::min);
        best.is_finite().then_some(best.max(0.0))
    }
}

/// How far triangle `a` moves along +z before it meets `b`, or infinity.
fn tri_travel(a: &[DVec3; 3], b: &[DVec3; 3]) -> f64 {
    let mut best = f64::INFINITY;
    let mut take = |t: f64| {
        if t >= -1e-6 && t < best {
            best = t;
        }
    };
    for p in a {
        if let Some(z) = height(*p, b) {
            take(z - p.z);
        }
    }
    for p in b {
        if let Some(z) = height(*p, a) {
            take(p.z - z);
        }
    }
    for i in 0..3 {
        let (p, r) = (a[i], a[(i + 1) % 3] - a[i]);
        for j in 0..3 {
            let (q, s) = (b[j], b[(j + 1) % 3] - b[j]);
            let c = r.x * s.y - r.y * s.x;
            if c.abs() < 1e-18 {
                continue;
            }
            let d = q - p;
            let (t, k) = ((d.x * s.y - d.y * s.x) / c, (d.x * r.y - d.y * r.x) / c);
            if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&k) {
                take(q.z + s.z * k - p.z - r.z * t);
            }
        }
    }
    best
}

/// Height of a triangle above the x/y position of `p`, if `p` is over it.
fn height(p: DVec3, t: &[DVec3; 3]) -> Option<f64> {
    let (e, f, d) = (t[1] - t[0], t[2] - t[0], p - t[0]);
    let area = e.x * f.y - e.y * f.x;
    if area.abs() < 1e-18 {
        return None;
    }
    let g = (d.x * f.y - d.y * f.x) / area;
    let h = (e.x * d.y - e.y * d.x) / area;
    (g >= -1e-12 && h >= -1e-12 && g + h <= 1.0 + 1e-12).then(|| t[0].z + e.z * g + f.z * h)
}
