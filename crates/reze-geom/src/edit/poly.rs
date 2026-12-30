//! A mesh of flat polygons (with holes) for local edits. Triangles go in, true faces come out, so
//! a rule such as "the largest face" never sees how a wall happened to be cut into triangles.

use crate::normals_uv::apply_weighted_normals;
use glam::{DVec2, DVec3};
use rayon::prelude::*;
use reze_types::{MeshData, RezeResult};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Attributes live on corners. Welding positions must not weld paint or UV seams.
#[derive(Clone, Copy, Debug)]
pub struct Uv {
    pub tex: [f64; 4], // UV0, then the optional UV1 pair
    pub color: [f32; 4],
}

impl Uv {
    /// Extend the texture along a wall, carrying the paint from its rim.
    pub fn offset(self, d: [f64; 4], t: f64) -> Self {
        Self { tex: std::array::from_fn(|k| self.tex[k] + d[k] * t), ..self }
    }

    pub fn lerp(self, b: Self, t: f64) -> Self {
        Self {
            tex: std::array::from_fn(|k| self.tex[k] + (b.tex[k] - self.tex[k]) * t),
            color: std::array::from_fn(|k| {
                let a = self.color[k] as f64;
                (a + (b.color[k] as f64 - a) * t).clamp(0.0, 1.0) as f32
            }),
        }
    }

    pub fn midpoint(self, b: Self) -> Self {
        Self {
            tex: std::array::from_fn(|k| (self.tex[k] + b.tex[k]) / 2.0),
            color: std::array::from_fn(|k| (self.color[k] + b.color[k]) * 0.5),
        }
    }

    pub fn mean(r: &[(u32, Self)]) -> Self {
        let n = r.len() as f64;
        Self {
            tex: std::array::from_fn(|k| r.iter().map(|c| c.1.tex[k]).sum::<f64>() / n),
            color: std::array::from_fn(|k| (r.iter().map(|c| c.1.color[k] as f64).sum::<f64>() / n) as f32),
        }
    }
}

fn paint_at(a: [f32; 4], b: [f32; 4], c: [f32; 4], s: f64, t: f64) -> [f64; 4] {
    std::array::from_fn(|k| {
        let base = a[k] as f64;
        base + s * (b[k] as f64 - base) + t * (c[k] as f64 - base)
    })
}

fn same_paint(expected: [f64; 4], actual: [f32; 4]) -> bool {
    expected.iter().zip(actual).all(|(a, b)| (a - b as f64).abs() <= 2.0 * f32::EPSILON as f64)
}

fn uv_differs(a: f64, b: f64) -> bool {
    // The source holds f32: far from the first tile its own rounding grows with the number.
    // At tile 100 this is still a tenth of a pixel on a 2k texture.
    (a - b).abs() > 4.0 * f32::EPSILON as f64 * a.abs().max(b.abs()).max(1.0)
}

/// Undirected edge, smaller point first.
pub type Edge = (u32, u32);

/// A triangle or quad needs no separate allocation when cutting many faces.
type FaceTriangles = smallvec::SmallVec<[[u32; 3]; 2]>;

pub fn edge(a: u32, b: u32) -> Edge {
    (a.min(b), a.max(b))
}

/// Which source triangles to prefer when a different split would move UV0.
#[derive(Clone, Copy, Debug)]
pub enum UvSplit {
    Diagonal(Edge),
    Fan { apex: u32, corners: u32 },
}

#[derive(Clone, Debug, Default)]
pub struct Poly {
    /// The outline, then holes. Outlines run counterclockwise seen from outside, holes the other way.
    pub rings: Vec<Vec<(u32, Uv)>>,
    pub slot: u16,
    pub n: DVec3,
    pub sel: bool,
    /// Made by the last step.
    pub made: bool,
    pub dirty: bool,
    /// Number of the patch a face belongs to while one step runs.
    pub patch: u32,
    pub uv_split: Option<UvSplit>,
}

impl Poly {
    pub fn new(ring: Vec<(u32, Uv)>, slot: u16) -> Poly {
        Poly {
            rings: vec![ring],
            slot,
            made: true,
            dirty: true,
            ..Default::default()
        }
    }
    /// Directed edges with the uv at their start.
    pub fn sides(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.rings
            .iter()
            .flat_map(|r| (0..r.len()).map(move |i| (r[i].0, r[(i + 1) % r.len()].0)))
    }
    pub fn corners(&self) -> impl Iterator<Item = (u32, Uv)> + '_ {
        self.rings.iter().flatten().copied()
    }
}

#[derive(Clone, Default)]
pub struct Mesh {
    pub v: Vec<DVec3>,
    pub f: Vec<Poly>,
    /// Largest side of the box around everything.
    pub size: f64,
    pub has_uv1: bool,
    pub has_colors: bool,
    /// Creased edges, and how many subdivisions they stay sharp.
    pub hard: HashMap<Edge, f64>,
}

/// Two directions in the plane across `n`, so that a x b = n.
pub fn basis(n: DVec3) -> (DVec3, DVec3) {
    let side = if n.x.abs() < 0.9 { DVec3::X } else { DVec3::Y };
    let a = side.cross(n).normalize_or(DVec3::Y);
    (a, n.cross(a))
}

pub fn cross2(a: DVec2, b: DVec2) -> f64 {
    a.x * b.y - a.y * b.x
}

fn ring_area(p: &[DVec2]) -> f64 {
    // relative to the first point, so far away shapes keep their precision
    (1..p.len().max(1) - 1).map(|i| cross2(p[i] - p[0], p[i + 1] - p[0])).sum::<f64>() / 2.0
}

pub fn in_rings(p: DVec2, rings: &[Vec<DVec2>]) -> bool {
    let mut odd = false;
    for r in rings {
        for i in 0..r.len() {
            let (a, b) = (r[i], r[(i + 1) % r.len()]);
            if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x) {
                odd = !odd;
            }
        }
    }
    odd
}

impl Mesh {
    pub fn at(&self, i: u32) -> DVec3 {
        self.v[i as usize]
    }
    pub fn add(&mut self, p: DVec3) -> u32 {
        self.v.push(p);
        self.v.len() as u32 - 1
    }
    /// Points this close count as one.
    pub fn eps(&self) -> f64 {
        (self.size * 2e-7).max(1e-6)
    }
    /// Normal times twice the area.
    pub fn area_normal(&self, f: &Poly) -> DVec3 {
        let Some(o) = f.rings.first().and_then(|r| r.first()).map(|c| self.at(c.0)) else {
            return DVec3::ZERO;
        };
        f.sides().map(|(a, b)| (self.at(a) - o).cross(self.at(b) - o)).sum()
    }
    pub fn refresh(&mut self, f: usize) {
        self.f[f].n = self.area_normal(&self.f[f]).normalize_or_zero();
    }
    pub fn refresh_all(&mut self) {
        let n: Vec<DVec3> = self.f.iter().map(|f| self.area_normal(f).normalize_or_zero()).collect();
        for (f, n) in self.f.iter_mut().zip(n) {
            f.n = n;
        }
    }
    pub fn area(&self, f: &Poly) -> f64 {
        self.area_normal(f).length() / 2.0
    }
    pub fn center(&self, f: &Poly) -> DVec3 {
        let o = self.at(f.rings[0][0].0);
        let (mut sum, mut total) = (DVec3::ZERO, 0.0);
        for (a, b) in f.sides() {
            let (a, b) = (self.at(a) - o, self.at(b) - o);
            let w = a.cross(b).dot(f.n);
            sum += (a + b) * w / 3.0;
            total += w;
        }
        if total.abs() < 1e-18 {
            let k = f.corners().count().max(1) as f64;
            return f.corners().map(|c| self.at(c.0)).sum::<DVec3>() / k;
        }
        o + sum / total
    }
    pub fn flat(&self, f: &Poly) -> Vec<Vec<DVec2>> {
        let (a, b) = basis(f.n);
        f.rings
            .iter()
            .map(|r| r.iter().map(|c| DVec2::new(self.at(c.0).dot(a), self.at(c.0).dot(b))).collect())
            .collect()
    }

    /// A well-spaced basis for the face's own texture and paint mapping.
    fn basis_corners(&self, f: &Poly) -> [(u32, Uv); 3] {
        let a = f.rings[0][0];
        let o = self.at(a.0);
        let far = |g: &dyn Fn(DVec3) -> f64| {
            f.rings.iter().flatten()
                .map(|c| (g(self.at(c.0) - o), c))
                .max_by(|x, y| x.0.total_cmp(&y.0))
                .map(|x| *x.1)
                .unwrap_or(a)
        };
        let i = far(&|d| d.length_squared());
        let e1 = self.at(i.0) - o;
        let j = far(&|d| e1.cross(d).length_squared());
        [a, i, j]
    }

    pub fn uv_at(&self, f: &Poly, p: DVec3) -> Uv {
        let [first, i, j] = self.basis_corners(f);
        let o = self.at(first.0);
        let e1 = self.at(i.0) - o;
        let e2 = self.at(j.0) - o;
        let n = e1.cross(e2);
        let q = n.length_squared();
        if q < 1e-30 {
            return first.1;
        }
        let d = p - o;
        let (s, t) = (d.cross(e2).dot(n) / q, e1.cross(d).dot(n) / q);
        let (a, b, c) = (first.1, i.1, j.1);
        Uv {
            tex: std::array::from_fn(|k| a.tex[k] + s * (b.tex[k] - a.tex[k]) + t * (c.tex[k] - a.tex[k])),
            color: paint_at(a.color, b.color, c.color, s, t).map(|x| x.clamp(0.0, 1.0) as f32),
        }
    }
    /// Three corner samples, the origin and the gradients of the two local coordinates.
    fn plane_basis(&self, f: &Poly) -> ([Uv; 3], DVec3, DVec3, DVec3) {
        let [a, b, c] = match f.rings[0].as_slice() {
            [a, b, c] => [*a, *b, *c],
            _ => self.basis_corners(f),
        };
        let o = self.at(a.0);
        let (u, v) = (self.at(b.0) - o, self.at(c.0) - o);
        let n = u.cross(v);
        let q = n.length_squared().max(1e-30);
        ([a.1, b.1, c.1], o, v.cross(n) / q, n.cross(u) / q)
    }

    /// A new diagonal is safe only for a single affine field. Checking just the
    /// two ends of a shared edge would miss saddles and interior samples.
    fn paint_plane(&self, f: &Poly) -> impl Fn(&Poly) -> bool + '_ {
        let (samples, o, ds, dt) = self.plane_basis(f);
        let [a, b, c] = samples.map(|s| s.color);
        let constant = a == b && b == c;
        move |other| other.corners().all(|(i, attr)| {
            if constant {
                return attr.color == a;
            }
            let d = self.at(i) - o;
            let expected = paint_at(a, b, c, d.dot(ds), d.dot(dt));
            same_paint(expected, attr.color)
        })
    }

    /// Texture units per meter on a face.
    pub fn density(&self, f: &Poly) -> f64 {
        let (mut d, mut l) = (0.0, 0.0);
        for r in &f.rings {
            for i in 0..r.len() {
                let (a, b) = (r[i], r[(i + 1) % r.len()]);
                d += (a.1.tex[0] - b.1.tex[0]).hypot(a.1.tex[1] - b.1.tex[1]);
                l += self.at(a.0).distance(self.at(b.0));
            }
        }
        if l > 0.0 && d > 0.0 { d / l } else { 1.0 }
    }

    /// Every directed edge to the faces that run it.
    pub fn half_edges(&self) -> HashMap<(u32, u32), Vec<u32>> {
        let mut m: HashMap<(u32, u32), Vec<u32>> = HashMap::with_capacity(self.f.len() * 4);
        for (i, f) in self.f.iter().enumerate() {
            for s in f.sides() {
                m.entry(s).or_default().push(i as u32);
            }
        }
        m
    }

    /// Edges that no neighbor closes, in the direction a closing face would need.
    pub fn open_edges(&self) -> Vec<(u32, u32)> {
        let mut h = HashSet::with_capacity(self.f.len() * 4);
        h.extend(self.f.iter().flat_map(Poly::sides));
        let mut out = Vec::new();
        for f in &self.f {
            for (a, b) in f.sides() {
                if !h.contains(&(b, a)) {
                    out.push((b, a));
                }
            }
        }
        out
    }

    pub fn is_closed(&self) -> bool {
        // Match multiplicities, including coincident shells. A self edge
        // is its own reverse. There is no need to store the incident faces.
        let mut balance = HashMap::<Edge, isize>::with_capacity(self.f.len() * 2);
        for (a, b) in self.f.iter().flat_map(Poly::sides) {
            if a != b {
                *balance.entry(edge(a, b)).or_default() += if a < b { 1 } else { -1 };
            }
        }
        balance.values().all(|&n| n == 0)
    }

    /// Triangles of one face that use every ring point. None if the outline crosses itself.
    pub fn triangles(&self, f: &Poly) -> Option<Vec<[u32; 3]>> {
        self.triangulate(f).map(FaceTriangles::into_vec)
    }

    fn triangulate(&self, f: &Poly) -> Option<FaceTriangles> {
        if let [r] = &f.rings[..] {
            if r.len() == 3 {
                return Some(smallvec::smallvec![[r[0].0, r[1].0, r[2].0]]);
            }
            if r.len() == 4 {
                let p = [0, 1, 2, 3].map(|i| self.at(r[i].0));
                let good = |t: [usize; 3]| {
                    let (e, g) = (p[t[1]] - p[t[0]], p[t[2]] - p[t[0]]);
                    e.cross(g).dot(f.n) > 1e-7 * e.length() * g.length()
                };
                let ways = [[[0, 1, 2], [0, 2, 3]], [[1, 2, 3], [1, 3, 0]]];
                // Vertex ids survive changes of winding. If the edge disappeared
                // or became invalid, keep the usual geometric fallback.
                let first = match f.uv_split {
                    Some(UvSplit::Diagonal(e)) if e == edge(r[0].0, r[2].0) => 0,
                    Some(UvSplit::Diagonal(e)) if e == edge(r[1].0, r[3].0) => 1,
                    _ => usize::from(p[0].distance(p[2]) > p[1].distance(p[3]) * (1.0 + 1e-6)),
                };
                for w in [ways[first], ways[1 - first]] {
                    if w.iter().all(|t| good(*t)) {
                        return Some(FaceTriangles::from_buf(w.map(|t| t.map(|i| r[i].0))));
                    }
                }
            }
            if let Some(UvSplit::Fan { apex, corners }) = f.uv_split {
                if let Some(k) = r.iter().position(|c| c.0 == apex).filter(|_| r.len() == corners as usize) {
                    let mut tris = FaceTriangles::new();
                    let origin = self.at(apex);
                    for i in 1..r.len() - 1 {
                        let (u, v) = (r[(k + i) % r.len()].0, r[(k + i + 1) % r.len()].0);
                        let (a, b) = (self.at(u) - origin, self.at(v) - origin);
                        if a.cross(b).dot(f.n) <= 1e-7 * a.length() * b.length() {
                            break;
                        }
                        tris.push([apex, u, v]);
                    }
                    if tris.len() + 2 == r.len() {
                        return Some(tris);
                    }
                }
            }
        }
        // leave out points in the middle of straight runs; the ear cutter would drop them
        let mut between: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
        let mut ids: Vec<u32> = Vec::new();
        let mut holes = Vec::new();
        for (k, r) in f.rings.iter().enumerate() {
            let n = r.len();
            let corner = |i: usize| {
                let p = |j: usize| self.at(r[j % n].0);
                let (a, b) = (p(i) - p(i + n - 1), p(i + 1) - p(i));
                a.cross(b).length() > 1e-6 * a.length() * b.length() || a.dot(b) < 0.0
            };
            let keep: Vec<usize> = (0..n).filter(|&i| corner(i)).collect();
            if keep.len() < 3 {
                return None;
            }
            if k > 0 {
                holes.push(ids.len());
            }
            for (x, &i) in keep.iter().enumerate() {
                let j = keep[(x + 1) % keep.len()];
                let run: Vec<u32> = (1..(j + n - i) % n).map(|s| r[(i + s) % n].0).collect();
                if !run.is_empty() {
                    between.insert((r[i].0, r[j].0), run);
                }
                ids.push(r[i].0);
            }
        }
        let (a, b) = basis(f.n);
        let o = self.at(ids[0]);
        let flat = |i: u32| DVec2::new((self.at(i) - o).dot(a), (self.at(i) - o).dot(b));
        let data: Vec<f64> = ids.iter().flat_map(|&i| flat(i).to_array()).collect();
        let cut = earcutr::earcut(&data, &holes, 2).ok()?;
        let mut todo: Vec<[u32; 3]> = Vec::with_capacity(cut.len() / 3);
        let mut area = 0.0;
        for c in cut.chunks_exact(3) {
            let mut t = [ids[c[0]], ids[c[1]], ids[c[2]]];
            let s = ring_area(&t.map(flat));
            if s < 0.0 {
                t.swap(1, 2);
            }
            area += s.abs();
            todo.push(t);
        }
        let want = self.area(f);
        if (area - want).abs() > 1e-5 * want.max(1e-12) {
            return None;
        }
        // corners lined up with each other get lost in cutting; put them back on the sides they lie on
        let run: HashSet<(u32, u32)> = todo.iter().flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])]).collect();
        let ring: HashSet<(u32, u32)> = f.sides().collect();
        for &(a, b) in &run {
            if run.contains(&(b, a)) || ring.contains(&(a, b)) || between.contains_key(&(a, b)) {
                continue;
            }
            let (p, d) = (flat(a), flat(b) - flat(a));
            let long = d.length();
            let mut on: Vec<(f64, u32)> = ids
                .iter()
                .map(|&i| (i, flat(i) - p))
                .filter(|(_, q)| cross2(d, *q).abs() < 1e-7 * long * long && q.dot(d) > 0.0 && q.dot(d) < long * long)
                .map(|(i, q)| (q.dot(d), i))
                .filter(|x| x.1 != a && x.1 != b)
                .collect();
            on.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
            on.dedup_by_key(|x| x.1);
            if !on.is_empty() {
                between.insert((a, b), on.into_iter().map(|x| x.1).collect());
            }
        }
        todo.reverse();
        let mut done = Vec::with_capacity(todo.len());
        while let Some(t) = todo.pop() {
            match (0..3).find_map(|k| between.remove(&(t[k], t[(k + 1) % 3])).map(|r| (k, r))) {
                Some((k, run)) => {
                    let apex = t[(k + 2) % 3];
                    let mut chain = vec![t[k]];
                    chain.extend(run);
                    chain.push(t[(k + 1) % 3]);
                    todo.extend(chain.windows(2).rev().map(|w| [w[0], w[1], apex]));
                }
                None => done.push(t),
            }
        }
        // every side of the outline has to be there, or neighbors would not meet it
        let run: HashSet<(u32, u32)> = done.iter().flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])]).collect();
        let whole = ring.iter().all(|s| run.contains(s)) && run.iter().all(|s| ring.contains(s) || run.contains(&(s.1, s.0)));
        whole.then(|| FaceTriangles::from_vec(done))
    }

    /// A point well inside the face.
    pub fn inner_point(&self, f: &Poly) -> DVec3 {
        let best = self.triangulate(f).unwrap_or_default().into_iter().max_by(|a, b| {
            let s = |t: &[u32; 3]| {
                let p = t.map(|i| self.at(i));
                (p[1] - p[0]).cross(p[2] - p[0]).length()
            };
            s(a).total_cmp(&s(b))
        });
        match best {
            Some(t) => t.iter().map(|&i| self.at(i)).sum::<DVec3>() / 3.0,
            None => self.center(f),
        }
    }

    /// True if no two sides of the face cross.
    pub fn simple(&self, f: &Poly) -> bool {
        let rings = self.flat(f);
        let mut s: Vec<(DVec2, DVec2)> = Vec::new();
        for r in &rings {
            s.extend((0..r.len()).map(|i| (r[i], r[(i + 1) % r.len()])));
        }
        if s.len() > 3 {
            s.sort_by(|a, b| a.0.x.min(a.1.x).total_cmp(&b.0.x.min(b.1.x)));
            for i in 0..s.len() {
                let (a, b) = s[i];
                let (top, low) = (a.y.max(b.y), a.y.min(b.y));
                for &(c, d) in s[i + 1..].iter().take_while(|t| t.0.x.min(t.1.x) < a.x.max(b.x)) {
                    if c.y.min(d.y) > top || c.y.max(d.y) < low {
                        continue;
                    }
                    let (u, w) = (b - a, d - c);
                    let tiny = 1e-9 * u.length() * w.length();
                    let (p, q) = (cross2(u, c - a), cross2(u, d - a));
                    let (r, t) = (cross2(w, a - c), cross2(w, b - c));
                    let apart = |x: f64, y: f64| x.min(y) < -tiny && x.max(y) > tiny;
                    if apart(p, q) && apart(r, t) {
                        return false;
                    }
                }
            }
        }
        // each hole must still lie inside the outline
        rings.len() == 1
            || rings[1..].iter().all(|h| {
                ring_area(h) < 0.0 && in_rings((h[0] + h[1]) / 2.0, &rings[..1]) || touches(h, &rings[0])
            })
    }

    /// Corner of a face for texture at a new point: exact at old corners, by its plane elsewhere.
    fn uv_table(&self, f: &Poly) -> HashMap<u32, Uv> {
        let mut t = HashMap::new();
        for c in f.corners() {
            t.entry(c.0).or_insert(c.1);
        }
        t
    }

    /// Splits the face described by `sides` (its outline, directed) along `chords`.
    /// `like` gives plane, look and texture.
    pub fn trace(&self, sides: &[(u32, u32)], chords: &[(u32, u32)], like: &Poly) -> Vec<Poly> {
        let (ax, ay) = basis(like.n);
        let o = like.rings.first().map_or(DVec3::ZERO, |r| self.at(r[0].0));
        let flat = |i: u32| DVec2::new((self.at(i) - o).dot(ax), (self.at(i) - o).dot(ay));
        let mut out: BTreeMap<u32, Vec<(f64, u32, bool)>> = BTreeMap::new();
        let mut have: HashSet<(u32, u32)> = HashSet::new();
        let mut all: Vec<(u32, u32)> = Vec::new();
        for &(a, b) in sides {
            if have.insert((a, b)) {
                all.push((a, b));
            }
        }
        for &(a, b) in chords {
            if a != b && !have.contains(&(a, b)) && !have.contains(&(b, a)) {
                all.extend([(a, b), (b, a)]);
                have.extend([(a, b), (b, a)]);
            }
        }
        for &(a, b) in &all {
            let d = flat(b) - flat(a);
            out.entry(a).or_default().push((d.y.atan2(d.x), b, false));
        }
        for l in out.values_mut() {
            l.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
        }
        let uvs = self.uv_table(like);
        let corner = |i: u32| (i, uvs.get(&i).copied().unwrap_or_else(|| self.uv_at(like, self.at(i))));
        let (mut outer, mut holes): (Vec<Vec<u32>>, Vec<Vec<u32>>) = Default::default();
        for &(a, b) in &all {
            let used = |out: &BTreeMap<u32, Vec<(f64, u32, bool)>>, a: u32, b: u32| {
                out[&a].iter().position(|e| e.1 == b && !e.2)
            };
            if used(&out, a, b).is_none() {
                continue;
            }
            let (mut p, mut q) = (a, b);
            let mut ring = Vec::new();
            while let Some(i) = used(&out, p, q) {
                out.get_mut(&p).expect("listed above")[i].2 = true;
                ring.push(p);
                let back = flat(p) - flat(q);
                let back = back.y.atan2(back.x);
                // the first way out, turning clockwise from where we came
                let Some(l) = out.get(&q) else { break };
                let turn = |ang: f64| {
                    let t = (back - ang).rem_euclid(std::f64::consts::TAU);
                    if t < 1e-9 { std::f64::consts::TAU } else { t }
                };
                let next = l
                    .iter()
                    .min_by(|x, y| turn(x.0).total_cmp(&turn(y.0)))
                    .map(|e| e.1);
                let Some(n) = next else { break };
                (p, q) = (q, n);
            }
            let area = ring_area(&ring.iter().map(|&i| flat(i)).collect::<Vec<_>>());
            if ring.len() < 3 || area == 0.0 {
                continue;
            }
            if area > 0.0 { outer.push(ring) } else { holes.push(ring) }
        }
        let shape = |r: &[u32]| r.iter().map(|&i| flat(i)).collect::<Vec<DVec2>>();
        let shapes: Vec<Vec<DVec2>> = outer.iter().map(|r| shape(r)).collect();
        let areas: Vec<f64> = shapes.iter().map(|s| ring_area(s)).collect();
        let mut made: Vec<Poly> = outer
            .iter()
            .map(|r| Poly {
                rings: vec![r.iter().map(|&i| corner(i)).collect()],
                dirty: true,
                ..*like
            })
            .collect();
        for h in &holes {
            let s = shape(h);
            let size = -ring_area(&s);
            let probe = (s[0] + s[1]) / 2.0;
            let owner = (0..outer.len())
                .filter(|&k| areas[k] > size * (1.0 + 1e-9) && in_rings(probe, &shapes[k..=k]))
                .min_by(|&a, &b| areas[a].total_cmp(&areas[b]));
            if let Some(k) = owner {
                made[k].rings.push(h.iter().map(|&i| corner(i)).collect());
            }
        }
        made
    }

    /// Puts new points on edges, in every face that has the edge. Positions run from the smaller
    /// point of the edge (0) to the larger (1).
    pub fn split_edges(&mut self, cuts: &mut BTreeMap<Edge, Vec<(f64, u32)>>) {
        if cuts.is_empty() {
            return;
        }
        for l in cuts.values_mut() {
            l.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        if !self.hard.is_empty() {
            for (e, l) in cuts.iter() {
                if let Some(h) = self.hard.remove(e) {
                    let run: Vec<u32> = std::iter::once(e.0).chain(l.iter().map(|x| x.1)).chain([e.1]).collect();
                    self.hard.extend(run.windows(2).map(|w| (edge(w[0], w[1]), h)));
                }
            }
        }
        let cuts = &*cuts;
        self.f.par_iter_mut().for_each(|f| {
            for r in &mut f.rings {
                let n = r.len();
                if !(0..n).any(|i| cuts.contains_key(&edge(r[i].0, r[(i + 1) % n].0))) {
                    continue;
                }
                let mut out = Vec::with_capacity(n + 4);
                for i in 0..n {
                    let (a, b) = (r[i], r[(i + 1) % n]);
                    out.push(a);
                    if let Some(l) = cuts.get(&edge(a.0, b.0)) {
                        let mut put = |&(t, v): &(f64, u32)| {
                            let t = if a.0 < b.0 { t } else { 1.0 - t };
                            out.push((v, a.1.lerp(b.1, t)));
                        };
                        if a.0 < b.0 {
                            l.iter().for_each(&mut put)
                        } else {
                            l.iter().rev().for_each(&mut put)
                        }
                    }
                }
                *r = out;
            }
        });
    }

    /// Projection tolerates arithmetic noise, but two paint samples already
    /// at the same point must agree exactly, even across a closed fan.
    fn paint_seam(&self, group: &[usize]) -> bool {
        let mut seen = HashMap::new();
        group.iter().flat_map(|&i| self.f[i].corners()).any(|(v, uv)| {
            *seen.entry(v).or_insert(uv.color) != uv.color
        })
    }

    /// Explicit dissolve and the inset fallback bypass automatic face recovery.
    /// Refuse an unrepresentable mapping before removing any of its samples.
    pub fn merge_group(&self, group: &[usize]) -> Result<Vec<Poly>, &'static str> {
        if self.has_colors {
            let fits = self.paint_plane(&self.f[group[0]]);
            if !group.iter().all(|&i| fits(&self.f[i])) || self.paint_seam(group) {
                return Err("joining these faces would change vertex colors; keep their shared edges");
            }
        }
        Ok(self.trace_group(group))
    }

    fn trace_group(&self, group: &[usize]) -> Vec<Poly> {
        let mut have: HashSet<(u32, u32)> = HashSet::new();
        for &i in group {
            have.extend(self.f[i].sides());
        }
        let mut like = Poly { rings: Vec::new(), ..self.f[group[0]] };
        like.n = group.iter().map(|&i| self.area_normal(&self.f[i])).sum::<DVec3>().normalize_or_zero();
        let mut uvs: Vec<(u32, Uv)> = Vec::new();
        let mut seen = HashSet::new();
        let mut sides = Vec::new();
        for &i in group {
            sides.extend(self.f[i].sides().filter(|&(a, b)| !have.contains(&(b, a))));
            uvs.extend(self.f[i].corners().filter(|c| seen.insert(c.0)));
        }
        // the texture follows every old corner
        like.rings = vec![uvs];
        self.trace(&sides, &[], &like)
    }

    pub fn from_mesh(meshes: &[(MeshData, Option<u16>)], mut owners: Option<&mut Vec<usize>>) -> RezeResult<Mesh> {
        let mut m = Mesh::default();
        m.has_uv1=meshes.iter().any(|(v,_)|!v.uvs1.is_empty());
        m.has_colors = meshes.iter().any(|(v, _)| !v.colors.is_empty());
        let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for (mesh, paint) in meshes {
            let (a, b) = m.take(mesh, *paint, owners.as_deref_mut())?;
            (lo, hi) = (lo.min(a), hi.max(b));
        }
        m.size = if lo.x <= hi.x { (hi - lo).max_element() } else { 0.0 };
        Ok(m)
    }

    /// Recover each part at its own scale. The separation between unrelated
    /// parts must not affect welding, sliver removal or tests for coplanarity.
    fn take(&mut self, mesh: &MeshData, paint: Option<u16>, owners: Option<&mut Vec<usize>>) -> RezeResult<(DVec3, DVec3)> {
        let first = self.v.len();
        let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        let p: Vec<DVec3> = mesh.positions.iter().map(|p| {
            let v = DVec3::from_array(p.map(f64::from));
            (lo, hi) = (lo.min(v), hi.max(v));
            v
        }).collect();
        let size = if lo.x <= hi.x { (hi - lo).max_element() } else { 0.0 };
        let weld = (size * 3e-7).max(1e-5);
        let mut at = weld_points(&p, weld);
        let intact = keep_closed_edges(mesh, &p, &mut at);
        let mut id = Vec::with_capacity(p.len());
        for (r, point) in at.into_iter().zip(p) {
            id.push(if r == id.len() { self.add(point) } else { id[r] });
        }
        let mut t = Mesh {
            v: std::mem::take(&mut self.v),
            f: Vec::with_capacity(mesh.indices.len()),
            size,
            has_uv1: self.has_uv1,
            has_colors: !mesh.colors.is_empty(),
            hard: HashMap::new(),
        };
        for (ti, tri) in mesh.indices.iter().enumerate() {
            if let Some(&v) = tri.iter().find(|&&i| i as usize >= id.len()) {
                return Err(super::bad(format!(
                    "edit: triangle {ti} references vertex {v}, but the mesh has {} positions",
                    id.len()
                )));
            }
            let c = tri.map(|i| id[i as usize]);
            if c[0] == c[1] || c[1] == c[2] || c[2] == c[0] {
                if t.has_uv1 {
                    return Err(super::bad("edit: initial weld would collapse a TEXCOORD_1 triangle; operation refused"));
                }
                if t.has_colors {
                    return Err(super::bad(format!(
                        "edit: initial weld would collapse triangle {ti} with vertex colors; operation refused"
                    )));
                }
                continue;
            }
            let uv = tri.map(|i| {
                let i = i as usize;
                let a = mesh.uvs.get(i).copied().unwrap_or([0.; 2]);
                let b = mesh.uvs1.get(i).copied().unwrap_or([0.; 2]);
                Uv {
                    tex: [a[0] as f64, a[1] as f64, b[0] as f64, b[1] as f64],
                    color: mesh.colors.get(i).copied().unwrap_or([1.; 4]),
                }
            });
            let slot = mesh.mat_slots.get(ti).copied().unwrap_or(0);
            let slot = paint.map_or(slot, |k| slot & !reze_ops::edit::PAINT_BITS | k);
            let mut f = Poly::new((0..3).map(|k| (c[k], uv[k])).collect(), slot);
            (f.made, f.dirty) = (false, false);
            t.f.push(f);
        }
        drop(id);
        // A narrow triangle can carry a distinct color or UV1 sample.
        if !intact && !t.has_uv1 && !t.has_colors {
            t.drop_slivers(size * 1e-7);
        }
        t.refresh_all();
        let mut local = if let Some(all) = owners {
            if t.f.len() != mesh.indices.len() {
                return Err(super::bad("edit: cannot preserve skin or tangents across collapsed input triangles"));
            }
            let start = all.len();
            all.extend(0..t.f.len());
            Some(&mut all[start..])
        } else {
            None
        };
        // Imported UV1 can encode different affine maps on adjacent triangles.
        if !t.has_uv1 {
            t.join_flat(local.as_deref_mut())?;
            t.drop_straight(first);
        }
        if let Some(local) = local {
            for owner in local {
                *owner += self.f.len();
            }
        }
        self.v = t.v;
        if self.f.is_empty() {
            self.f = t.f;
        } else {
            self.f.append(&mut t.f);
        }
        Ok((lo, hi))
    }

    /// Removes triangles without area. The point in the middle moves into the neighbor's edge, so
    /// nothing opens. Returns how many went.
    pub fn drop_slivers(&mut self, thin: f64) -> usize {
        let mut gone = 0;
        for _ in 0..8 {
            let mut cuts: BTreeMap<Edge, Vec<(f64, u32)>> = BTreeMap::new();
            let mut busy: HashSet<u32> = HashSet::new();
            let mut drop = vec![false; self.f.len()];
            for (i, f) in self.f.iter().enumerate() {
                let [r] = &f.rings[..] else { continue };
                if r.len() != 3 {
                    continue;
                }
                let c = [r[0].0, r[1].0, r[2].0];
                let p = c.map(|v| self.at(v));
                let len = [0, 1, 2].map(|k| p[k].distance(p[(k + 1) % 3]));
                let k = (0..3).max_by(|&a, &b| len[a].total_cmp(&len[b])).unwrap_or(0);
                let high = (p[1] - p[0]).cross(p[2] - p[0]).length() / len[k].max(1e-30);
                if high > thin.max(1e-9) || c.iter().any(|v| busy.contains(v)) {
                    continue;
                }
                busy.extend(c);
                let (a, b, m) = (c[k], c[(k + 1) % 3], c[(k + 2) % 3]);
                let e = edge(a, b);
                let t = (self.at(m) - self.at(e.0)).dot(self.at(e.1) - self.at(e.0)) / (len[k] * len[k]);
                cuts.entry(e).or_default().push((t, m));
                drop[i] = true;
                gone += 1;
            }
            if cuts.is_empty() {
                break;
            }
            let mut k = 0;
            self.f.retain(|_| {
                k += 1;
                !drop[k - 1]
            });
            self.split_edges(&mut cuts);
        }
        gone
    }

    /// Joins triangles into the flat faces they came from.
    fn join_flat(&mut self, owners: Option<&mut [usize]>) -> RezeResult<()> {
        // A repeated direction prevents a join on *either* side of an edge.
        let mut h = HashMap::with_capacity(self.f.len() * 3);
        for (i, f) in self.f.iter().enumerate() {
            for side in f.sides() {
                h.entry(side).and_modify(|v| *v = None).or_insert(Some(i));
            }
        }
        let across = |a: u32, b: u32| -> Option<usize> {
            h.get(&(a, b)).copied().flatten()?;
            h.get(&(b, a)).copied().flatten()
        };
        let uv_of = |f: &Poly, v: u32| f.corners().find(|c| c.0 == v).map(|c| c.1);
        let same_uv = |f: &Poly, g: &Poly, v: u32| match (uv_of(f, v), uv_of(g, v)) {
            (Some(a), Some(b)) => (a.tex[0] - b.tex[0]).abs() + (a.tex[1] - b.tex[1]).abs() < 1e-3
                && (!self.has_colors || a.color == b.color),
            _ => false,
        };
        let area: Vec<f64> = self.f.iter().map(|f| self.area(f)).collect();
        let mut order: Vec<usize> = (0..self.f.len()).collect();
        order.sort_by(|&a, &b| area[b].total_cmp(&area[a]).then(a.cmp(&b)));
        drop(area);
        let near = (self.size * 1e-6).max(2e-6);
        let mut taken = vec![false; self.f.len()];
        let mut groups = Vec::new();
        for s in order {
            if taken[s] {
                continue;
            }
            taken[s] = true;
            let (n, o) = (self.f[s].n, self.at(self.f[s].rings[0][0].0));
            let fits = self.has_colors.then(|| self.paint_plane(&self.f[s]));
            let mut group: smallvec::SmallVec<[usize; 2]> = smallvec::smallvec![s];
            let mut k = 0;
            while k < group.len() {
                let f = &self.f[group[k]];
                for (a, b) in f.sides() {
                    let Some(g) = across(a, b) else { continue };
                    let q = &self.f[g];
                    if !taken[g]
                        && q.slot == f.slot
                        && q.n.dot(n) > 0.9999
                        && q.corners().all(|c| ((self.at(c.0) - o).dot(n)).abs() < near)
                        && same_uv(f, q, a)
                        && same_uv(f, q, b)
                        && fits.as_ref().is_none_or(|check| check(q))
                    {
                        taken[g] = true;
                        group.push(g);
                    }
                }
                k += 1;
            }
            group.sort_unstable();
            groups.push(group);
        }
        // The join itself builds new edge tables, sometimes as large as h.
        drop(h);
        drop(taken);
        if groups.len() == self.f.len() {
            // All the input triangles are already in the required order.
            return Ok(());
        }
        groups.sort_by_key(|g| g[0]);
        let made: Vec<Vec<Poly>> = groups.par_iter().map(|g| self.join_group(g)).collect();
        if let Some(owners) = owners {
            let mut first = 0;
            for (g, faces) in groups.iter().zip(&made) {
                super::tags::record(owners, first, &self.f, g, faces)?;
                first += faces.len();
            }
        }
        self.f = made.into_iter().flatten().collect();
        for f in &mut self.f {
            (f.made, f.dirty) = (false, false);
        }
        self.refresh_all();
        Ok(())
    }

    /// Compare the UVs interpolated along the two diagonals at their
    /// intersection. An affine mapping agrees there even on a skew quad.
    fn uv_diagonal(&self, ring: &[(u32, Uv); 4], original: Edge) -> Option<UvSplit> {
        let [a, b, c, d] = ring.map(|(i, _)| self.at(i));
        let (ac, bd, ab) = (c - a, d - b, b - a);
        let n = ac.cross(bd);
        let q = n.length_squared();
        if q == 0.0 {
            return None;
        }
        let s = ab.cross(bd).dot(n) / q;
        let t = ab.cross(ac).dot(n) / q;
        let differs = (0..2).any(|k| {
            let [a, b, c, d] = ring.map(|(_, uv)| uv.tex[k]);
            uv_differs(a + s * (c - a), b + t * (d - b))
        });
        differs.then_some(UvSplit::Diagonal(original))
    }

    /// Tracing just the outline can remove an interior UV sample or change the
    /// diagonals of an n-gon. Test every source corner against the recovered face.
    fn affine_uvs(&self, g: &[usize], face: &Poly) -> bool {
        let (samples, o, ds, dt) = self.plane_basis(face);
        let [a, b, c] = samples.map(|s| s.tex);
        g.iter().all(|&i| self.f[i].corners().all(|(v, uv)| {
            let d = self.at(v) - o;
            let (s, t) = (d.dot(ds), d.dot(dt));
            (0..2).all(|k| !uv_differs(a[k] + s * (b[k] - a[k]) + t * (c[k] - a[k]), uv.tex[k]))
        }))
    }

    /// Preserve a triangulation with one common corner on the rim, including
    /// a corner in the middle of a straight edge.
    fn rim_fan(&self, g: &[usize], f: &Poly) -> Option<UvSplit> {
        let [r] = &f.rings[..] else { return None };
        if r.len() != g.len() + 2 {
            return None;
        }
        let apex = self.f[g[0]].corners().map(|c| c.0)
            .find(|&v| g[1..].iter().all(|&i| self.f[i].corners().any(|c| c.0 == v)))?;
        r.iter().any(|c| c.0 == apex).then_some(UvSplit::Fan { apex, corners: r.len() as u32 })
    }

    /// Two triangles across a single diagonal have one unambiguous rim.
    /// Keep the same start edge and first corner samples as trace_group.
    fn trace_pair(&self, f: &Poly, g: &Poly) -> Option<Poly> {
        let ([r], [s]) = (&f.rings[..], &g.rings[..]) else { return None };
        if r.len() != 3 || s.len() != 3 {
            return None;
        }
        let far = s.iter().position(|c| r.iter().all(|d| c.0 != d.0))?;
        let k = r.iter().position(|c| c.0 == s[(far + 2) % 3].0)?;
        if r[(k + 1) % 3].0 != s[(far + 1) % 3].0 {
            return None;
        }
        // Replace edge k by the two sides through the fourth point. If
        // edge zero went away, the first surviving side starts at r[1].
        let ring = match k {
            0 => [r[1], r[2], r[0], s[far]],
            1 => [r[0], r[1], s[far], r[2]],
            _ => [r[0], r[1], r[2], s[far]],
        };
        let n = (self.area_normal(f) + self.area_normal(g)).normalize_or_zero();
        let (x, y) = basis(n);
        let o = self.at(r[0].0);
        let flat = ring.map(|(v, _)| {
            let p = self.at(v) - o;
            DVec2::new(p.dot(x), p.dot(y))
        });
        (ring_area(&flat) > 0.0).then(|| Poly {
            uv_split: self.uv_diagonal(&ring, edge(r[k].0, r[(k + 1) % 3].0)),
            ..Poly::new(ring.to_vec(), f.slot)
        })
    }

    fn interior_count(&self, g: &[usize]) -> usize {
        let have: HashSet<(u32, u32)> = g.iter().flat_map(|&i| self.f[i].sides()).collect();
        let mut rim: HashSet<u32> = HashSet::new();
        let mut all: HashSet<u32> = HashSet::new();
        for &(a, b) in &have {
            all.insert(a);
            if !have.contains(&(b, a)) {
                rim.extend([a, b]);
            }
        }
        all.len() - rim.len()
    }

    fn join_group(&self, g: &[usize]) -> Vec<Poly> {
        let keep = || g.iter().map(|&i| self.f[i].clone()).collect::<Vec<_>>();
        // A pair already passed both endpoint checks. A larger group can
        // have a second path around a seam.
        if g.len() == 1 || self.has_colors && g.len() > 2 && self.paint_seam(g) {
            return keep();
        }
        let pair = match g {
            &[i, j] => self.trace_pair(&self.f[i], &self.f[j]),
            _ => None,
        };
        // Interior points are deliberate. Keep a grid as squares.
        let inside = if pair.is_some() { 0 } else { self.interior_count(g) };
        if inside > 0 {
            let (quads, left) = self.pair_up(g);
            if left == 0 && (inside > 1 || quads.iter().all(|q| self.square(&q.rings[0], q.n) < 0.1)) {
                return quads;
            }
            if inside > 2 {
                return if left * 4 < quads.len() { quads } else { keep() };
            }
        }
        let mut made = match pair {
            Some(quad) => vec![quad],
            None => self.trace_group(g),
        };
        if g.len() > 2 && made.first().is_some_and(|face| !self.affine_uvs(g, face)) {
            // A fan can remain one selectable polygon. Otherwise the authored
            // triangles are needed to represent the mapping exactly.
            let [face] = &mut made[..] else { return keep() };
            let Some(split) = self.rim_fan(g, face) else { return keep() };
            face.uv_split = Some(split);
        }
        let area: f64 = g.iter().map(|&i| self.area(&self.f[i])).sum();
        let mut got = 0.0;
        for f in &mut made {
            let normal = self.area_normal(f);
            f.n = normal.normalize_or_zero();
            got += normal.length() / 2.0;
            if self.triangulate(f).is_none() {
                return keep();
            }
        }
        if (got - area).abs() > 1e-6 * area {
            return keep();
        }
        made
    }

    /// Largest |cosine| at the corners: 0 for a rectangle.
    fn square(&self, r: &[(u32, Uv)], normal: DVec3) -> f64 {
        let n = r.len();
        (0..n)
            .map(|i| {
                let p = self.at(r[i].0);
                let u = (self.at(r[(i + 1) % n].0) - p).normalize_or_zero();
                let w = (self.at(r[(i + n - 1) % n].0) - p).normalize_or_zero();
                if u.cross(w).dot(normal) <= 0.0 { -1.0f64 } else { u.dot(w) }.abs()
            })
            .fold(0.0, f64::max)
    }

    /// Pairs triangles into the squarest quads. Returns the faces and how many stayed triangles.
    fn pair_up(&self, g: &[usize]) -> (Vec<Poly>, usize) {
        // Use offsets into the sorted group, so tie breaks have the same
        // order as face ids. Allocate rings only for the winning pairs.
        let mut by = HashMap::with_capacity(3 * g.len());
        for (i, &id) in g.iter().enumerate() {
            by.extend(self.f[id].sides().map(|s| (s, i)));
        }
        let quad = |i: usize, j: usize, k: usize, far: usize| {
            let r = &self.f[g[i]].rings[0];
            [r[k], r[(k + 1) % 3], r[(k + 2) % 3], self.f[g[j]].rings[0][far]]
        };
        let mut pairs = Vec::new();
        for (i, &id) in g.iter().enumerate() {
            let f = &self.f[id];
            let r = &f.rings[0];
            if r.len() != 3 {
                continue;
            }
            for (a, b) in f.sides() {
                let Some(&j) = by.get(&(b, a)) else { continue };
                let s = &self.f[g[j]].rings[0];
                if j <= i || s.len() != 3 {
                    continue;
                }
                let k = r.iter().position(|c| c.0 == b).unwrap_or(0);
                let Some(far) = s.iter().position(|c| c.0 != a && c.0 != b) else { continue };
                let w = self.square(&quad(i, j, k, far), f.n);
                if w < 0.75 {
                    pairs.push(((w * 1e4).round(), i, j, k, far));
                }
            }
        }
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let mut used = vec![false; g.len()];
        let mut out = Vec::with_capacity(g.len().div_ceil(2));
        for (_, i, j, k, far) in pairs {
            if !used[i] && !used[j] {
                used[i] = true;
                used[j] = true;
                let ring = quad(i, j, k, far);
                out.push(Poly {
                    uv_split: self.uv_diagonal(&ring, edge(ring[0].0, ring[2].0)),
                    rings: vec![ring.to_vec()],
                    ..self.f[g[i]]
                });
            }
        }
        let left = g.len() - 2 * out.len();
        out.extend(g.iter().zip(used).filter(|(_, taken)| !taken).map(|(&i, _)| self.f[i].clone()));
        (out, left)
    }

    /// Drops points in the middle of a straight edge that only two faces share.
    pub fn drop_straight(&mut self, from: usize) {
        #[derive(Clone, Default)]
        struct Seen {
            neighbors: smallvec::SmallVec<[u32; 2]>,
            keep: bool,
        }
        // When importing multiple parts, earlier parts can never lose
        // points here. Counting them on every call would be quadratic.
        if from >= self.v.len() || !self.f.iter().any(|f| f.rings.iter().any(|r| r.len() > 3)) {
            return;
        }
        let mut seen = vec![Seen::default(); self.v.len() - from];
        for f in &self.f {
            for r in &f.rings {
                let n = r.len();
                for i in 0..n {
                    let (p, v, q) = (r[(i + n - 1) % n].0, r[i].0, r[(i + 1) % n].0);
                    let Some(local) = (v as usize).checked_sub(from) else { continue };
                    let s = &mut seen[local];
                    // Removing any corner invalidates a saved fan, even if
                    // interpolation along the straight edge itself agrees.
                    if s.keep || n < 4 || matches!(f.uv_split, Some(UvSplit::Fan { .. })) {
                        s.keep = true;
                        continue;
                    }
                    let (a, b) = (self.at(v) - self.at(p), self.at(q) - self.at(v));
                    s.keep = a.cross(b).length() > 1e-5 * a.length() * b.length() || a.dot(b) < 0.0;
                    if !s.keep {
                        let t = a.length() / (a.length() + b.length()).max(1e-30);
                        let expected = r[(i + n - 1) % n].1.lerp(r[(i + 1) % n].1, t);
                        s.keep = (0..2).any(|k| uv_differs(expected.tex[k], r[i].1.tex[k]))
                            || self.has_colors && !same_paint(expected.color.map(f64::from), r[i].1.color);
                    }
                    if s.keep {
                        continue;
                    }
                    for w in [p, q] {
                        if s.neighbors.contains(&w) {
                            continue;
                        }
                        if s.neighbors.len() == 2 {
                            s.keep = true;
                            break;
                        }
                        s.neighbors.push(w);
                    }
                }
            }
        }
        let gone = |v: u32| {
            let Some(i) = (v as usize).checked_sub(from) else { return false };
            let s = &seen[i];
            !s.keep && s.neighbors.len() == 2
        };
        for f in &mut self.f {
            for r in &mut f.rings {
                let left = r.iter().filter(|c| !gone(c.0)).count();
                if left >= 3 && left < r.len() {
                    r.retain(|c| !gone(c.0));
                }
            }
        }
    }

    /// Faces whose outline crosses itself after an edit.
    pub fn broken(&self) -> Option<usize> {
        (0..self.f.len())
            .into_par_iter()
            .filter(|&i| self.f[i].dirty)
            .find_first(|&i| {
                let f = &self.f[i];
                let flat = f.rings.len() > 1 || f.rings[0].len() > 4;
                flat && !self.simple(f) || f.n != DVec3::ZERO && self.triangulate(f).is_none()
            })
    }

    pub fn to_mesh(&self, crease: f64) -> RezeResult<MeshData> {
        let parts: Vec<FaceTriangles> = self
            .f
            .par_iter()
            .map(|f| self.triangulate(f).unwrap_or_else(|| self.fan(f)))
            .collect();
        if self.has_colors {
            self.emit(parts, crease, |c| c.map(f32::to_bits))
        } else {
            // Keep the original hash key size for unpainted shapes.
            self.emit(parts, crease, |_| ())
        }
    }

    fn emit<K: Eq + std::hash::Hash>(
        &self, parts: Vec<FaceTriangles>, crease: f64, key: impl Fn([f32; 4]) -> K,
    ) -> RezeResult<MeshData> {
        let count = parts.iter().map(|t| t.len()).sum();
        let mut m = MeshData {
            indices: Vec::with_capacity(count),
            mat_slots: Vec::with_capacity(count),
            ..Default::default()
        };
        // Most points have just one sample. Index it directly and hash only
        // seams. Cap storage for edits that removed most of the input.
        let mut first = vec![u32::MAX; self.v.len().min(count.saturating_mul(3))];
        let mut seams = HashMap::new();
        for (f, tris) in self.f.iter().zip(parts) {
            // The first sample at a repeated corner wins, just as in uv_table.
            let table = (f.rings.len() != 1 || f.rings[0].len() > 4).then(|| self.uv_table(f));
            for t in &tris {
                m.indices.push(t.map(|i| {
                    let attr = match &table {
                        Some(uv) => uv[&i],
                        None => f.rings[0].iter().find(|c| c.0 == i).expect("triangle corner").1,
                    };
                    let [u, v, s, t] = attr.tex.map(|x| x as f32);
                    let uv = [u, v];
                    let uv1 = if self.has_uv1 { [s, t] } else { [0.; 2] };
                    let direct = first.get_mut(i as usize).filter(|&&mut id| {
                        if id == u32::MAX {
                            return true;
                        }
                        let j = id as usize;
                        m.uvs[j].map(f32::to_bits) == uv.map(f32::to_bits)
                            && (!self.has_uv1 || m.uvs1[j].map(f32::to_bits) == uv1.map(f32::to_bits))
                            && (!self.has_colors || key(m.colors[j]) == key(attr.color))
                    });
                    let id = direct.unwrap_or_else(|| {
                        let sample = (i, uv.map(f32::to_bits), uv1.map(f32::to_bits), key(attr.color));
                        seams.entry(sample).or_insert(u32::MAX)
                    });
                    if *id == u32::MAX {
                        *id = m.positions.len() as u32;
                        m.positions.push(self.at(i).to_array().map(|x| if x == 0.0 { 0.0 } else { x as f32 }));
                        m.normals.push([0.0, 1.0, 0.0]);
                        m.uvs.push(uv);
                        if self.has_uv1 { m.uvs1.push(uv1); }
                        if self.has_colors { m.colors.push(attr.color); }
                    }
                    *id
                }));
                m.mat_slots.push(f.slot);
            }
        }
        drop(first);
        drop(seams);
        apply_weighted_normals(&m, crease, true)
    }

    fn fan(&self, f: &Poly) -> FaceTriangles {
        let r = &f.rings[0];
        (1..r.len().saturating_sub(1)).map(|i| [r[0].0, r[i].0, r[i + 1].0]).collect()
    }
}

fn touches(h: &[DVec2], outer: &[DVec2]) -> bool {
    h.iter().any(|p| {
        (0..outer.len()).any(|i| {
            let (a, b) = (outer[i], outer[(i + 1) % outer.len()]);
            let t = ((*p - a).dot(b - a) / (b - a).length_squared().max(1e-30)).clamp(0.0, 1.0);
            p.distance(a + (b - a) * t) < 1e-9 + 1e-7 * (b - a).length()
        })
    })
}

/// An imported solid can be thinner than the automatic seam tolerance.
/// If a real edge would disappear, prefer a closed surface recovered by
/// joining only equal positions. Explicit weld steps still use their distance.
fn keep_closed_edges(mesh: &MeshData, p: &[DVec3], at: &mut [usize]) -> bool {
    if !at.iter().enumerate().any(|(i, &j)| i != j && p[i] != p[j]) {
        return false;
    }
    let mut collapsed = false;
    for t in &mesh.indices {
        // Invalid indices are reported by take with the original face number.
        if t.iter().any(|&i| i as usize >= at.len()) {
            return false;
        }
        let [a, b, c] = t.map(|i| at[i as usize]);
        collapsed |= a == b || b == c || a == c;
    }
    if !collapsed {
        return false;
    }
    let exact = crate::csg::equal_points(mesh);
    if !crate::csg::each_edge_has_two_sides(mesh, &exact) {
        return false;
    }
    for (i, v) in at.iter_mut().zip(exact) {
        *i = v as usize;
    }
    true
}

/// For each point the first point within `d` of it (itself if none).
pub fn weld_points(p: &[DVec3], d: f64) -> Vec<usize> {
    let cell = 2.0 * d;
    // A cell usually stores a single representative. Preserve insertion
    // order if multiple points in the cell are farther apart than d.
    let mut cells: HashMap<[i64; 3], smallvec::SmallVec<[usize; 1]>> = HashMap::new();
    let mut out = Vec::with_capacity(p.len());
    for (i, q) in p.iter().enumerate() {
        let f = q.to_array().map(|x| x / cell);
        let c = f.map(|x| x.floor() as i64);
        // The float-to-cell cast saturates for large translations. Clamp its
        // neighbor too. The distance check still decides which points weld.
        let next = [0, 1, 2].map(|k| {
            c[k].saturating_add(if f[k] - (c[k] as f64) < 0.5 { -1 } else { 1 })
        });
        let hit = (0..8).find_map(|n| {
            let key = [0, 1, 2].map(|k| if n >> k & 1 == 1 { next[k] } else { c[k] });
            cells.get(&key).and_then(|l| l.iter().copied().find(|&j| p[j].distance(*q) <= d))
        });
        out.push(hit.unwrap_or(i));
        if hit.is_none() {
            cells.entry(c).or_default().push(i);
        }
    }
    out
}
