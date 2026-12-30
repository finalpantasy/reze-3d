//! Fresh triangles for flat faces that are about to be split and bent.
//!
//! A flat face with holes comes as long thin triangles. Cutting those in half keeps them thin, and on
//! a bent surface a thin blunt triangle has a normal far from the true one, which shows as scratches.
//! Here such a face gets even triangles instead. Its border stays where it is and is cut the way
//! [`crate::formula::split_long_edges`] cuts it, so the faces around it still fit.

use glam::{DVec2, DVec3};
use rayon::prelude::*;
use reze_types::MeshData;
use std::collections::HashMap;

/// Height over longest side below which a triangle counts as thin.
const THIN: f64 = 0.1;
/// Below this it has next to no area.
const FLATTENED: f64 = 1e-3;
/// How far a point may lie from a face that counts as flat, as a share of the shape's size.
const TOL: f64 = 2e-6;
/// Distance of the new points inside, and what they keep from the border, in longest edges.
const STEP: f64 = 0.8;
const CLEAR: f64 = 0.55 * STEP;
const NONE: u32 = u32::MAX;

fn vec(p: [f32; 3]) -> DVec3 {
    DVec3::from_array(p.map(f64::from))
}

/// Twice the area of a triangle, positive when it runs counterclockwise.
fn turn(a: DVec2, b: DVec2, c: DVec2) -> f64 {
    (b - a).perp_dot(c - a)
}

/// The points that [`crate::formula::split_long_edges`] puts between `a` and `b`, in order.
fn halvings(a: [f32; 3], b: [f32; 3], limit: f64, out: &mut Vec<[f32; 3]>) {
    let d: f64 = (0..3).map(|k| (a[k] as f64 - b[k] as f64).powi(2)).sum();
    let mid: [f32; 3] = std::array::from_fn(|k| ((f64::from(a[k]) + f64::from(b[k])) * 0.5) as f32);
    if d <= limit * limit || mid == a || mid == b {
        return;
    }
    halvings(a, mid, limit, out);
    out.push(mid);
    halvings(mid, b, limit, out);
}

/// Triangles in a plane that know their neighbors. Side `e` runs from corner `e` to the next.
#[derive(Default)]
struct Net {
    p: Vec<DVec2>,
    tri: Vec<[u32; 3]>,
    beside: Vec<[u32; 3]>,
    /// points that wait inside each triangle
    wait: Vec<Vec<u32>>,
    todo: Vec<(u32, u8)>,
}

impl Net {
    fn at(&self, i: u32) -> DVec2 {
        self.p[i as usize]
    }

    fn area(&self, t: [u32; 3]) -> f64 {
        turn(self.at(t[0]), self.at(t[1]), self.at(t[2]))
    }

    fn put(&mut self, t: u32, tri: [u32; 3], beside: [u32; 3]) {
        if t as usize == self.tri.len() {
            self.tri.push(tri);
            self.beside.push(beside);
            self.wait.push(Vec::new());
        } else {
            self.tri[t as usize] = tri;
            self.beside[t as usize] = beside;
        }
        self.todo.extend([(t, 0), (t, 1), (t, 2)]);
    }

    /// The side of `t` that runs from `a` to `b`.
    fn side(&self, t: u32, a: u32, b: u32) -> Option<usize> {
        let t = self.tri[t as usize];
        (0..3).find(|&e| t[e] == a && t[(e + 1) % 3] == b)
    }

    /// Tells the triangle across the side `a`-`b` that `t` lies there now.
    fn tell(&mut self, other: u32, a: u32, b: u32, t: u32) {
        if other != NONE {
            if let Some(e) = self.side(other, b, a) {
                self.beside[other as usize][e] = t;
            }
        }
    }

    /// Shares out waiting points among triangles.
    fn share(&mut self, points: Vec<u32>, among: &[u32]) {
        for q in points {
            let x = self.at(q);
            let depth = |t: u32| {
                let [a, b, c] = self.tri[t as usize].map(|i| self.at(i));
                turn(a, b, x).min(turn(b, c, x)).min(turn(c, a, x))
            };
            let best = among.iter().copied().max_by(|&s, &t| depth(s).total_cmp(&depth(t))).unwrap_or(0);
            self.wait[best as usize].push(q);
        }
    }

    /// Turns the side between two triangles over where that makes them rounder.
    fn flip(&mut self, t: u32, e: usize) -> bool {
        let u = self.beside[t as usize][e];
        if u == NONE || u == t {
            return false;
        }
        let tt = self.tri[t as usize];
        let (a, b, c) = (tt[e], tt[(e + 1) % 3], tt[(e + 2) % 3]);
        let Some(f) = self.side(u, b, a) else { return false };
        let d = self.tri[u as usize][(f + 2) % 3];
        if c == d {
            return false;
        }
        let [pa, pb, pc, pd] = [a, b, c, d].map(|i| self.at(i));
        let (dot_c, area_c) = ((pa - pc).dot(pb - pc), (pa - pc).perp_dot(pb - pc));
        let (dot_d, area_d) = ((pa - pd).dot(pb - pd), (pb - pd).perp_dot(pa - pd));
        let size = (dot_c.abs() + area_c.abs()) * (dot_d.abs() + area_d.abs());
        if dot_c * area_d + dot_d * area_c >= -1e-9 * size {
            return false;
        }
        let new = turn(pc, pa, pd).min(turn(pd, pb, pc));
        if new <= 0.0 && new <= area_c.min(area_d) {
            return false;
        }
        let (bt, bu) = (self.beside[t as usize], self.beside[u as usize]);
        let (bc, ca) = (bt[(e + 1) % 3], bt[(e + 2) % 3]);
        let (ad, db) = (bu[(f + 1) % 3], bu[(f + 2) % 3]);
        self.put(t, [c, a, d], [ca, ad, u]);
        self.put(u, [d, b, c], [db, bc, t]);
        self.tell(ad, a, d, t);
        self.tell(bc, b, c, u);
        let mut points = std::mem::take(&mut self.wait[t as usize]);
        points.append(&mut self.wait[u as usize]);
        self.share(points, &[t, u]);
        true
    }

    /// Flips until nothing gets better, or `left` runs out.
    fn settle(&mut self, left: &mut usize) {
        while let Some((t, e)) = self.todo.pop() {
            if *left > 0 && self.flip(t, e as usize) {
                *left -= 1;
            }
        }
    }

    /// Puts the point `q` on side `e` of `t`. The triangle after `q` on that side is returned.
    fn cut(&mut self, t: u32, e: usize, q: u32) -> u32 {
        let u = self.beside[t as usize][e];
        let (tt, bt) = (self.tri[t as usize], self.beside[t as usize]);
        let (a, b, c) = (tt[e], tt[(e + 1) % 3], tt[(e + 2) % 3]);
        let across = if u == NONE { None } else { self.side(u, b, a) };
        let n = self.tri.len() as u32;
        let v = if across.is_some() { n + 1 } else { NONE };
        // t keeps a, n gets b; across the side u keeps b and v gets a
        self.put(t, [a, q, c], [v, n, bt[(e + 2) % 3]]);
        self.put(n, [q, b, c], [if across.is_some() { u } else { NONE }, bt[(e + 1) % 3], t]);
        self.tell(bt[(e + 1) % 3], b, c, n);
        let points = std::mem::take(&mut self.wait[t as usize]);
        self.share(points, &[t, n]);
        if let Some(f) = across {
            let (tu, bu) = (self.tri[u as usize], self.beside[u as usize]);
            let d = tu[(f + 2) % 3];
            self.put(u, [b, q, d], [n, v, bu[(f + 2) % 3]]);
            self.put(v, [q, a, d], [t, bu[(f + 1) % 3], u]);
            self.tell(bu[(f + 1) % 3], a, d, v);
            let points = std::mem::take(&mut self.wait[u as usize]);
            self.share(points, &[u, v]);
        }
        n
    }

    /// Puts one waiting point of `t` into it.
    fn fill(&mut self, t: u32) {
        let tt = self.tri[t as usize];
        let middle = tt.iter().map(|i| self.at(*i)).sum::<DVec2>() / 3.0;
        let mut points = std::mem::take(&mut self.wait[t as usize]);
        let off = |q: u32| self.at(q).distance_squared(middle);
        let Some(k) = (0..points.len()).min_by(|&i, &j| off(points[i]).total_cmp(&off(points[j]))) else { return };
        let q = points.swap_remove(k);
        let ([a, b, c], [ab, bc, ca]) = (tt, self.beside[t as usize]);
        let n = self.tri.len() as u32;
        self.put(t, [a, b, q], [ab, n, n + 1]);
        self.put(n, [b, c, q], [bc, n + 1, t]);
        self.put(n + 1, [c, a, q], [ca, t, n]);
        self.tell(bc, b, c, n);
        self.tell(ca, c, a, n + 1);
        self.share(points, &[t, n, n + 1]);
    }
}

/// A flat piece of the surface and how its attributes run over it.
struct Plane {
    at: DVec3,
    x: DVec3,
    y: DVec3,
    n: DVec3,
    /// a vertex of the first triangle, for everything that is the same all over
    like: u32,
    uv: [[DVec2; 3]; 2],
}

impl Plane {
    fn new(m: &MeshData, t: [u32; 3]) -> Option<Self> {
        let [a, b, c] = t.map(|i| vec(m.positions[i as usize]));
        let n = (b - a).cross(c - a).try_normalize()?;
        let x = (b - a).try_normalize()?;
        let mut s = Self { at: a, x, y: n.cross(x), n, like: t[0], uv: [[DVec2::ZERO; 3]; 2] };
        let (p, q) = (s.flat(b), s.flat(c));
        let area = p.perp_dot(q);
        for (k, uvs) in [&m.uvs, &m.uvs1].into_iter().enumerate() {
            if uvs.len() == m.positions.len() {
                let [a, b, c] = t.map(|i| DVec2::from_array(uvs[i as usize].map(f64::from)));
                let (b, c) = (b - a, c - a);
                s.uv[k] = [a, (b * q.y - c * p.y) / area, (c * p.x - b * q.x) / area];
            }
        }
        Some(s)
    }

    fn flat(&self, p: DVec3) -> DVec2 {
        DVec2::new((p - self.at).dot(self.x), (p - self.at).dot(self.y))
    }

    fn uv(&self, k: usize, p: DVec2) -> [f32; 2] {
        let [a, x, y] = self.uv[k];
        (a + x * p.x + y * p.y).to_array().map(|v| v as f32)
    }

    /// Whether vertex `i` looks as this face says it should at that place.
    fn fits(&self, m: &MeshData, i: u32, tol: f64) -> bool {
        let (i, like) = (i as usize, self.like as usize);
        let p = self.flat(vec(m.positions[i]));
        let count = m.positions.len();
        let runs_on = |k: usize, uvs: &Vec<[f32; 2]>| {
            uvs.len() != count || {
                let want = self.uv(k, p);
                let slope = self.uv[k][1].length() + self.uv[k][2].length();
                (0..2).all(|j| (want[j] - uvs[i][j]).abs() as f64 <= 4.0 * tol * slope + 1e-5 * (1.0 + want[j].abs() as f64))
            }
        };
        // the point may belong to the face round the corner
        let shaded = m.normals.len() != count || vec(m.normals[i]).dot(self.n) > 0.9;
        shaded
            && runs_on(0, &m.uvs)
            && runs_on(1, &m.uvs1)
            && (m.colors.len() != count || m.colors[i] == m.colors[like])
            && (m.joints.len() != count || m.joints[i] == m.joints[like])
            && (m.weights.len() != count || m.weights[i] == m.weights[like])
    }
}

struct Face {
    plane: Plane,
    tris: Vec<u32>,
}

struct Fresh {
    /// new points; a corner from `old.len()` on is one of these
    points: Vec<([f32; 3], DVec2)>,
    old: Vec<u32>,
    tris: Vec<[u32; 3]>,
}

/// Height of a triangle over its longest side, and that side.
fn height(p: [DVec3; 3]) -> (f64, f64, usize) {
    let sides = [0, 1, 2].map(|e| p[e].distance(p[(e + 1) % 3]));
    let e = (0..3).fold(0, |b, e| if sides[e] > sides[b] { e } else { b });
    ((p[1] - p[0]).cross(p[2] - p[0]).length() / sides[e].max(1e-300), sides[e], e)
}

/// Gives the flat faces of `m` that have thin triangles new ones, with no edge longer than `limit`.
/// The rest of the mesh is left for the caller to split. Equal places must hold equal numbers.
pub(crate) fn even_out(m: &mut MeshData, limit: f64) {
    let count = m.positions.len();
    if m.indices.iter().flatten().any(|i| *i as usize >= count) || m.positions.iter().flatten().any(|x| !x.is_finite()) {
        return;
    }
    let shape: Vec<(f64, f64, usize)> =
        m.indices.par_iter().with_min_len(1024).map(|t| height(t.map(|i| vec(m.positions[i as usize])))).collect();
    // A single border can exceed the budget even when its face has
    // negligible area. Leave the diagnostic to halve_long_edges.
    if shape.iter().any(|s| s.1 > crate::formula::MAX_TRIS as f64 * limit) {
        return;
    }
    if !shape.iter().any(|s| s.0 < FLATTENED * s.1 || (s.0 < THIN * s.1 && s.1 > limit)) {
        return;
    }
    let (lo, hi) = m.bounds();
    let reach = (0..3).map(|k| lo[k].abs().max(hi[k].abs()).max(hi[k] - lo[k]) as f64).fold(0.0, f64::max);
    let tol = reach * TOL;
    let same = crate::csg::equal_points(m);
    let beside = neighbors(m, &same);
    let faces = faces(m, &shape, &beside, tol);
    let wanted = |f: &Face| {
        let any = |test: &dyn Fn(&(f64, f64, usize)) -> bool| f.tris.iter().any(|t| test(&shape[*t as usize]));
        any(&|s| s.0 < FLATTENED * s.1) || (any(&|s| s.0 < THIN * s.1) && any(&|s| s.1 > limit))
    };
    let wanted: Vec<bool> = faces.par_iter().map(wanted).collect();
    // far too many triangles in all: the caller finds that out sooner by halving, and says so
    let whole = |f: &Face| f.tris.iter().map(|t| shape[*t as usize].0 * shape[*t as usize].1).sum::<f64>();
    let area: f64 = faces.iter().zip(&wanted).filter(|f| *f.1).map(|f| whole(f.0)).sum();
    if area / (limit * STEP).powi(2) > crate::formula::MAX_TRIS as f64 {
        return;
    }
    let fresh: Vec<Option<Fresh>> = faces
        .par_iter()
        .zip(&wanted)
        .map(|(f, wanted)| if *wanted { renew(m, f, &same, &beside, limit) } else { None })
        .collect();

    let slots = m.mat_slots.len() == m.indices.len();
    let mut gone = vec![false; m.indices.len()];
    let (mut tris, mut looks) = (Vec::new(), Vec::new());
    for (f, new) in faces.iter().zip(fresh) {
        let Some(new) = new else { continue };
        f.tris.iter().for_each(|t| gone[*t as usize] = true);
        let old = new.old.len() as u32;
        // a corner of a triangle without area may look different from the face it lies in
        let mut own = new.old.clone();
        for i in &mut own {
            if !f.plane.fits(m, *i, tol) {
                let p = m.positions[*i as usize];
                *i = add(m, count, &f.plane, p, f.plane.flat(vec(p)));
            }
        }
        let from = m.positions.len() as u32;
        for (p, at) in new.points {
            add(m, count, &f.plane, p, at);
        }
        tris.extend(new.tris.iter().map(|t| t.map(|i| if i < old { own[i as usize] } else { from + i - old })));
        if slots {
            looks.resize(tris.len(), m.mat_slots[f.tris[0] as usize]);
        }
    }
    let mut kept = gone.iter();
    m.indices.retain(|_| kept.next() == Some(&false));
    m.indices.extend(tris);
    if slots {
        let mut kept = gone.iter();
        m.mat_slots.retain(|_| kept.next() == Some(&false));
        m.mat_slots.extend(looks);
    }
}

/// Adds a vertex on a face. `count` is how many the mesh had, which tells the lists that are in use.
fn add(m: &mut MeshData, count: usize, plane: &Plane, p: [f32; 3], at: DVec2) -> u32 {
    let (i, like) = (m.positions.len(), plane.like as usize);
    m.positions.push(p);
    // the lists grow together with the points
    let used = |len: usize| len == i && count > 0;
    if used(m.uvs.len()) {
        m.uvs.push(plane.uv(0, at));
    }
    if used(m.normals.len()) {
        m.normals.push(plane.n.to_array().map(|v| v as f32));
    }
    if used(m.uvs1.len()) {
        m.uvs1.push(plane.uv(1, at));
    }
    if used(m.colors.len()) {
        m.colors.push(m.colors[like]);
    }
    if used(m.joints.len()) && used(m.weights.len()) {
        m.joints.push(m.joints[like]);
        m.weights.push(m.weights[like]);
    }
    i as u32
}

/// The triangle across each side, where there is just one and it runs the other way.
pub(crate) fn neighbors(m: &MeshData, same: &[u32]) -> Vec<[u32; 3]> {
    let mut sides: Vec<(u32, u32, u32)> = Vec::with_capacity(m.indices.len() * 3);
    for (t, tri) in m.indices.iter().enumerate() {
        for e in 0..3 {
            let (a, b) = (same[tri[e] as usize], same[tri[(e + 1) % 3] as usize]);
            sides.push((a.min(b), a.max(b), t as u32 * 6 + e as u32 * 2 + (a < b) as u32));
        }
    }
    sides.par_sort_unstable();
    let mut out = vec![[NONE; 3]; m.indices.len()];
    for s in sides.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
        if let [(a, b, s), (_, _, t)] = *s {
            if a != b && s % 2 != t % 2 {
                out[s as usize / 6][s as usize % 6 / 2] = t / 6;
                out[t as usize / 6][t as usize % 6 / 2] = s / 6;
            }
        }
    }
    out
}

/// Joins triangles that lie in one plane and look alike. Starts from the largest ones.
fn faces(m: &MeshData, shape: &[(f64, f64, usize)], beside: &[[u32; 3]], tol: f64) -> Vec<Face> {
    let slot = |t: u32| m.mat_slots.get(t as usize);
    let mut order: Vec<u32> = (0..m.indices.len() as u32).collect();
    let area = |t: u32| shape[t as usize].0 * shape[t as usize].1;
    order.par_sort_by(|&a, &b| area(b).total_cmp(&area(a)).then(a.cmp(&b)));
    let mut taken = vec![false; m.indices.len()];
    let mut out = Vec::new();
    for first in order {
        if taken[first as usize] || shape[first as usize].0 <= tol {
            continue;
        }
        let Some(plane) = Plane::new(m, m.indices[first as usize]) else { continue };
        taken[first as usize] = true;
        let mut tris = vec![first];
        let mut k = 0;
        while k < tris.len() {
            let t = tris[k];
            k += 1;
            for u in beside[t as usize] {
                if u == NONE || taken[u as usize] || slot(u) != slot(t) {
                    continue;
                }
                let (high, _, longest) = shape[u as usize];
                let tri = m.indices[u as usize];
                let p = tri.map(|i| vec(m.positions[i as usize]));
                let joins = if high <= tol {
                    // without area it belongs to whatever lies along its longest side
                    beside[u as usize][longest] == t
                } else {
                    p.iter().all(|p| (*p - plane.at).dot(plane.n).abs() <= tol)
                        && (p[1] - p[0]).cross(p[2] - p[0]).dot(plane.n) > 0.0
                        && tri.iter().all(|i| plane.fits(m, *i, tol))
                };
                if joins {
                    taken[u as usize] = true;
                    tris.push(u);
                }
            }
        }
        out.push(Face { plane, tris });
    }
    out
}

/// New triangles for one face, or None if it can't be done safely.
fn renew(m: &MeshData, f: &Face, same: &[u32], beside: &[[u32; 3]], limit: f64) -> Option<Fresh> {
    let mut net = Net::default();
    let mut old: Vec<u32> = Vec::new();
    let mut name: HashMap<u32, u32> = HashMap::new();
    let place: HashMap<u32, u32> = f.tris.iter().enumerate().map(|(k, t)| (*t, k as u32)).collect();
    let mut total = 0.0;
    for t in &f.tris {
        let tri = m.indices[*t as usize].map(|i| {
            *name.entry(same[i as usize]).or_insert_with(|| {
                old.push(i);
                net.p.push(f.plane.flat(vec(m.positions[i as usize])));
                old.len() as u32 - 1
            })
        });
        let next = beside[*t as usize].map(|u| place.get(&u).copied().unwrap_or(NONE));
        let k = net.tri.len() as u32;
        net.put(k, tri, next);
        total += net.area(tri);
    }
    let step = limit * STEP;
    // far more than anyone wants; the caller says so
    if !(total > 0.0) || total / (step * step) > 2e7 {
        return None;
    }

    let mut points: Vec<([f32; 3], DVec2)> = Vec::new();
    let mut between = Vec::new();
    let mut border: Vec<(u32, u32)> = Vec::new();
    for t in 0..net.tri.len() as u32 {
        let ([a, b, c], sides) = (net.tri[t as usize], net.beside[t as usize]);
        for (a, b) in [(a, b), (b, c), (c, a)].into_iter().zip(sides).filter(|s| s.1 == NONE).map(|s| s.0) {
            between.clear();
            let at = |i: u32| m.positions[old[i as usize] as usize];
            halvings(at(a), at(b), limit, &mut between);
            // an earlier cut may have moved this side to another triangle, but never the last corner
            let mut now = (t..t + 1).chain(net.tri.len() as u32 - 1..net.tri.len() as u32).find(|t| net.side(*t, a, b).is_some());
            if now.is_none() {
                now = (0..net.tri.len() as u32).rev().find(|t| net.side(*t, a, b).is_some());
            }
            let mut now = now?;
            let mut from = a;
            for p in &between {
                let q = net.p.len() as u32;
                let flat = f.plane.flat(vec(*p));
                net.p.push(flat);
                points.push((*p, flat));
                let e = net.side(now, from, b)?;
                now = net.cut(now, e, q);
                border.push((from, q));
                from = q;
            }
            border.push((from, b));
        }
    }
    let mut left = 40 * net.tri.len() + 1000;
    net.settle(&mut left);

    let clear = limit * CLEAR;
    let mut near: HashMap<[i64; 2], Vec<u32>> = HashMap::new();
    let cell = |p: DVec2| (p / step).floor().to_array().map(|x| x as i64);
    for (k, (a, b)) in border.iter().enumerate() {
        let (a, b) = (net.at(*a), net.at(*b));
        let (lo, hi) = (cell(a.min(b) - clear), cell(a.max(b) + clear));
        for i in lo[0]..=hi[0] {
            for j in lo[1]..=hi[1] {
                near.entry([i, j]).or_default().push(k as u32);
            }
        }
    }
    let free = |net: &Net, p: DVec2| {
        near.get(&cell(p)).is_none_or(|n| {
            n.iter().all(|k| {
                let (a, b) = border[*k as usize];
                let (a, b) = (net.at(a), net.at(b));
                let t = ((p - a).dot(b - a) / (b - a).length_squared().max(1e-300)).clamp(0.0, 1.0);
                p.distance_squared(a + (b - a) * t) > clear * clear
            })
        })
    };
    let row = step * 0.75f64.sqrt();
    let count = net.tri.len();
    for t in 0..count {
        let tri = net.tri[t];
        let p = tri.map(|i| net.at(i));
        let (lo, hi) = (p[0].y.min(p[1].y).min(p[2].y), p[0].y.max(p[1].y).max(p[2].y));
        for j in (lo / row).ceil() as i64..=(hi / row).floor() as i64 {
            let y = j as f64 * row;
            let (mut from, mut to) = (f64::INFINITY, f64::NEG_INFINITY);
            for e in 0..3 {
                // the same numbers from both sides of an edge
                let (a, b) = (tri[e].min(tri[(e + 1) % 3]), tri[e].max(tri[(e + 1) % 3]));
                let (a, b) = (net.at(a), net.at(b));
                if (a.y <= y) != (b.y <= y) {
                    let x = a.x + (b.x - a.x) * ((y - a.y) / (b.y - a.y));
                    from = from.min(x);
                    to = to.max(x);
                }
            }
            let shift = if j % 2 == 0 { 0.0 } else { 0.5 };
            let mut i = (from / step - shift).ceil();
            while (i + shift) * step < to {
                let q = DVec2::new((i + shift) * step, y);
                i += 1.0;
                if free(&net, q) {
                    net.wait[t].push(net.p.len() as u32);
                    net.p.push(q);
                    points.push((space(&f.plane, q), q));
                }
            }
        }
    }
    let mut left = 40 * (net.tri.len() + points.len()) + 1000;
    let mut t = 0;
    while t < net.tri.len() {
        while !net.wait[t].is_empty() {
            net.fill(t as u32);
            net.settle(&mut left);
        }
        t += 1;
        // flips may hand points back to earlier triangles
        if t == net.tri.len() {
            t = net.wait.iter().position(|w| !w.is_empty()).unwrap_or(t);
        }
    }

    // what is still too long, mostly beside the border
    let most = limit * limit * 0.9999;
    for _ in 0..12 {
        let mut cuts = 0;
        for t in 0..net.tri.len() {
            let p = net.tri[t].map(|i| net.at(i));
            let long = |e: usize| p[e].distance_squared(p[(e + 1) % 3]);
            let e = (0..3).fold(0, |b, e| if long(e) > long(b) { e } else { b });
            if long(e) > most && net.beside[t][e] != NONE {
                let q = (p[e] + p[(e + 1) % 3]) * 0.5;
                let k = net.p.len() as u32;
                net.p.push(q);
                points.push((space(&f.plane, q), q));
                net.cut(t as u32, e, k);
                net.settle(&mut left);
                cuts += 1;
            }
        }
        if cuts == 0 {
            break;
        }
    }

    // the same face as before, with no triangle upside down
    let areas = || net.tri.iter().map(|t| net.area(*t));
    let (sum, worst) = (areas().sum::<f64>(), areas().fold(f64::INFINITY, f64::min));
    ((sum - total).abs() <= total * 1e-4 && worst > -1e-9 * limit * limit).then_some(Fresh { points, old, tris: net.tri })
}

fn space(plane: &Plane, q: DVec2) -> [f32; 3] {
    (plane.at + plane.x * q.x + plane.y * q.y).to_array().map(|v| v as f32)
}
