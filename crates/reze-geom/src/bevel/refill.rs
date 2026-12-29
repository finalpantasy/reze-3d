//! Fresh triangles for flat faces whose old ones are too thin to bevel.
//!
//! How a flat face with holes is cut into triangles is an accident. Only its outline says how far its
//! edges can move in: until a side shrinks to nothing, or two parts of the outline meet.

use glam::DVec3;
use manifold_rust::{linalg::Vec2, polygon};
use rayon::prelude::*;

/// How far a point may lie from a face that counts as flat, as a share of the shape's size.
const TOL: f64 = 2e-6;
/// Share of the way to the first meeting that the outline may go.
const KEEP: f64 = 0.9;

/// A flat face: its number, its normal, and the closed lines around it with the face on their left.
pub(super) struct Flat {
    pub patch: u32,
    pub normal: DVec3,
    rings: Vec<Vec<u32>>,
}

impl Flat {
    /// `None` where the face is curved or its outline passes a point twice.
    pub fn new(
        patch: u32,
        faces: &[u32],
        tris: &[[u32; 3]],
        at: &[DVec3],
        sharp: &[[bool; 3]],
        reach: f64,
    ) -> Option<Self> {
        let place = |f: u32| tris[f as usize].map(|v| at[v as usize]);
        let twice = |f: u32| {
            let [a, b, c] = place(f);
            (b - a).cross(c - a)
        };
        let normal = faces.iter().map(|&f| twice(f)).sum::<DVec3>().try_normalize()?;
        let origin = at[tris[faces[0] as usize][0] as usize];
        let tol = reach * TOL;
        let even = |&f: &u32| {
            let p = place(f);
            let long = p[0].distance(p[1]).max(p[1].distance(p[2])).max(p[2].distance(p[0]));
            p.iter().all(|p| (*p - origin).dot(normal).abs() <= tol) && twice(f).dot(normal) >= -tol * long
        };
        if !faces.iter().all(even) {
            return None;
        }
        let mut sides: Vec<(u32, u32)> = Vec::new();
        for &f in faces {
            let t = tris[f as usize];
            sides.extend((0..3).filter(|&k| sharp[f as usize][k]).map(|k| (t[k], t[(k + 1) % 3])));
        }
        sides.sort_unstable();
        if sides.len() < 3 || sides.windows(2).any(|w| w[0].0 == w[1].0) {
            return None;
        }
        let mut used = vec![false; sides.len()];
        let mut rings = Vec::new();
        for first in 0..sides.len() {
            let (mut ring, mut i) = (Vec::new(), first);
            while !used[i] {
                used[i] = true;
                ring.push(sides[i].0);
                i = sides.binary_search_by_key(&sides[i].1, |s| s.0).ok()?;
            }
            if i != first || ring.len() == 1 || ring.len() == 2 {
                return None;
            }
            if !ring.is_empty() {
                rings.push(ring);
            }
        }
        Some(Self { patch, normal, rings })
    }

    /// Every side of the outline, and every side with a point it could meet, when no corner moves
    /// farther than `width` steps.
    pub fn ties(&self, at: &[DVec3], step: &dyn Fn(u32) -> DVec3, width: f64) -> Vec<Tie> {
        let x = self.normal.any_orthonormal_vector();
        let y = self.normal.cross(x);
        let points: Vec<(u32, DVec3, DVec3)> =
            self.rings.iter().flatten().map(|&v| (v, at[v as usize], step(v))).collect();
        // where a point can be on its way, as a box in the plane
        let area = |i: usize| {
            let (_, p, d) = points[i];
            let q = p + d * width;
            let (a, b) = ([p.dot(x), p.dot(y)], [q.dot(x), q.dot(y)]);
            ([a[0].min(b[0]), a[1].min(b[1])], [a[0].max(b[0]), a[1].max(b[1])])
        };
        let mut order: Vec<(f64, usize)> = (0..points.len()).map(|i| (area(i).0[0], i)).collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        let wide = (0..points.len()).map(|i| area(i)).map(|b| b.1[0] - b.0[0]).fold(0.0, f64::max);
        let mut sides = Vec::with_capacity(points.len());
        let mut from = 0;
        for ring in &self.rings {
            let n = ring.len();
            sides.extend((0..n).map(|k| (from + k, from + (k + 1) % n)));
            from += n;
        }
        let near = |&(a, b): &(usize, usize)| {
            let (p, q) = (area(a), area(b));
            let lo = [p.0[0].min(q.0[0]), p.0[1].min(q.0[1])];
            let hi = [p.1[0].max(q.1[0]), p.1[1].max(q.1[1])];
            let tie = |c: usize| {
                let v = [points[a], points[b], points[c]];
                Tie { v: v.map(|v| v.0), at: v.map(|v| v.1), step: v.map(|v| v.2), normal: self.normal }
            };
            let start = order.partition_point(|o| o.0 < lo[0] - wide);
            let meets = order[start..].iter().take_while(|o| o.0 <= hi[0]).filter_map(|&(_, c)| {
                let r = area(c);
                let apart = r.1[0] < lo[0] || r.1[1] < lo[1] || r.0[1] > hi[1];
                (c != a && c != b && !apart).then(|| tie(c))
            });
            std::iter::once(tie(b)).chain(meets).collect::<Vec<_>>()
        };
        sides.par_iter().flat_map_iter(near).collect()
    }

    /// Triangles inside the moved outline that use each of its points. `None` where they don't fit.
    pub fn fill(&self, place: &dyn Fn(u32) -> DVec3, reach: f64) -> Option<Vec<[u32; 3]>> {
        let x = self.normal.any_orthonormal_vector();
        let y = self.normal.cross(x);
        let names: Vec<u32> = self.rings.iter().flatten().copied().collect();
        let origin = place(names[0]);
        let flat = |v: u32| {
            let p = place(v) - origin;
            Vec2::new(p.dot(x), p.dot(y))
        };
        let rings: Vec<Vec<Vec2>> = self.rings.iter().map(|r| r.iter().map(|&v| flat(v)).collect()).collect();
        let eps = reach * TOL * 0.1;
        let cuts = polygon::triangulate(&rings, eps, false);
        if cuts.len() + 4 != names.len() + 2 * rings.len() {
            return None;
        }
        let p: Vec<Vec2> = rings.concat();
        let mut sum = 0.0;
        let mut out = Vec::with_capacity(cuts.len());
        for t in cuts {
            let t = [t.x, t.y, t.z].map(|i| i as usize);
            let [a, b, c] = t.map(|i| p[i]);
            let (bx, by, cx, cy) = (b.x - a.x, b.y - a.y, c.x - a.x, c.y - a.y);
            let twice = bx * cy - by * cx;
            if twice < -eps * (bx.hypot(by) + cx.hypot(cy)) {
                return None;
            }
            sum += twice;
            out.push(t.map(|i| names[i]));
        }
        let ring = |r: &Vec<Vec2>| (0..r.len()).map(|i| (r[i], r[(i + 1) % r.len()])).map(|(a, b)| a.x * b.y - b.x * a.y).sum::<f64>();
        let whole = rings.iter().map(ring).sum::<f64>();
        ((sum - whole).abs() <= 1e-6 * whole.abs() + eps * reach).then_some(out)
    }
}

/// A side of an outline and a point it must not meet. With its own end as the point, the side must
/// not shrink to nothing.
pub(super) struct Tie {
    pub v: [u32; 3],
    at: [DVec3; 3],
    step: [DVec3; 3],
    normal: DVec3,
}

impl Tie {
    /// How far it can go, as a share of the widths at its corners.
    pub fn room(&self, width: &(dyn Fn(u32) -> f64 + Sync)) -> f64 {
        let step = [0, 1, 2].map(|k| self.step[k] * width(self.v[k]));
        let (e, de) = (self.at[1] - self.at[0], step[1] - step[0]);
        if self.v[1] == self.v[2] {
            let closing = -e.dot(de);
            return if closing > 0.0 { KEEP * e.length_squared() / closing } else { f64::INFINITY };
        }
        let (f, df) = (self.at[2] - self.at[0], step[2] - step[0]);
        let c = self.normal.dot(e.cross(f));
        let b = self.normal.dot(e.cross(df) + de.cross(f));
        let a = self.normal.dot(de.cross(df));
        let disc = b * b - 4.0 * a * c;
        if disc < 0.0 {
            return f64::INFINITY;
        }
        // the point is on the line through the side at these times; it meets it if between the ends
        let q = -0.5 * (b + disc.sqrt().copysign(b));
        let meets = |w: &f64| {
            let (e, f) = (e + de * *w, f + df * *w);
            w.is_finite() && *w > 0.0 && (-1e-6..=1.0 + 1e-6).contains(&(f.dot(e) / e.length_squared().max(1e-300)))
        };
        KEEP * [c / q, q / a].into_iter().filter(meets).fold(f64::INFINITY, f64::min)
    }
}
