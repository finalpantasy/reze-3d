//! Skin weights from heat spreading through the inside of the body.
//!
//! The body is filled with small cubes. Every cube finds its bone by the shortest way through the
//! inside, never through air, then heat from the bones evens the borders out. Two legs that touch
//! nothing but the hips therefore can't pull on each other, however close they stand.

use glam::DVec3;
use rayon::prelude::*;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

/// One mesh of the body. All meshes of a body are bound together.
pub struct Piece<'a> {
    pub positions: &'a [[f32; 3]],
    pub normals: &'a [[f32; 3]],
    pub indices: &'a [[u32; 3]],
}

#[derive(Clone, Copy, Debug)]
pub struct Segment {
    pub joint: u16,
    pub a: DVec3,
    pub b: DVec3,
}
impl Segment {
    fn distance(&self, p: DVec3) -> f64 {
        let ab = self.b - self.a;
        let t = ((p - self.a).dot(ab) / ab.length_squared().max(1e-18)).clamp(0.0, 1.0);
        p.distance(self.a + ab * t)
    }
}

/// `middle` takes over where `parent` and `child` share a point.
#[derive(Clone, Copy, Debug)]
pub struct Middle {
    pub middle: u16,
    pub parent: u16,
    pub child: u16,
}

pub type Weights = ([u16; 4], [f32; 4]);

const NONE: u32 = u32::MAX;
const MAX_CUBES: usize = 1_500_000;

pub struct Field {
    lo: DVec3,
    h: f64,
    n: [usize; 3],
    /// cell to cube
    cube: Vec<u32>,
    /// cube to cell
    cells: Vec<u32>,
    /// for each bone, the heat in every cube
    heat: Vec<Vec<f32>>,
    joints: Vec<u16>,
    middles: Vec<Middle>,
}

fn v(p: [f32; 3]) -> DVec3 {
    DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64)
}

/// Same place, same key, whatever mesh a point is in.
pub fn place_key(p: [f32; 3]) -> [i64; 3] {
    p.map(|x| (x as f64 * 1e5).round() as i64)
}

impl Field {
    pub fn cubes(&self) -> usize {
        self.cells.len()
    }

    /// The side of a cube in meters.
    pub fn size(&self) -> f64 {
        self.h
    }

    /// `detail` is the number of cubes along the longest side of the body.
    pub fn build(
        pieces: &[Piece],
        bones: &[Segment],
        middles: &[Middle],
        names: &dyn Fn(u16) -> String,
        detail: usize,
    ) -> Result<Field, String> {
        if bones.is_empty() {
            return Err("the skeleton has no bones with a length".into());
        }
        let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for p in pieces.iter().flat_map(|p| p.positions) {
            lo = lo.min(v(*p));
            hi = hi.max(v(*p));
        }
        if !(lo.is_finite() && hi.is_finite()) || (hi - lo).max_element() <= 0.0 {
            return Err("there is no skin to bind; draw a shape first".into());
        }
        let mut h = (hi - lo).max_element() / detail.clamp(16, 1024) as f64;
        let mut f = loop {
            let n = ((hi - lo) / h).to_array().map(|x| x.ceil() as usize + 3);
            // the odd offset keeps cube centers off flat faces
            let lo = lo - DVec3::new(1.473, 1.461, 1.487) * h;
            let f = fill(pieces, lo, h, n)?;
            if f.cells.len() <= MAX_CUBES {
                break f;
            }
            h *= 1.3;
        };
        f.joints = bones.iter().map(|b| b.joint).collect();
        f.middles = middles.to_vec();
        f.warm(bones, names)?;
        Ok(f)
    }

    fn cell(&self, p: DVec3) -> [i64; 3] {
        ((p - self.lo) / self.h).to_array().map(|x| x.floor() as i64)
    }
    fn at(&self, c: [i64; 3]) -> u32 {
        if (0..3).any(|i| c[i] < 0 || c[i] >= self.n[i] as i64) {
            return NONE;
        }
        self.cube[(c[2] as usize * self.n[1] + c[1] as usize) * self.n[0] + c[0] as usize]
    }
    fn coords(&self, cube: usize) -> [i64; 3] {
        let c = self.cells[cube] as usize;
        let (nx, ny) = (self.n[0], self.n[1]);
        [(c % nx) as i64, (c / nx % ny) as i64, (c / nx / ny) as i64]
    }
    fn center(&self, c: [i64; 3]) -> DVec3 {
        self.lo + DVec3::new(c[0] as f64 + 0.5, c[1] as f64 + 0.5, c[2] as f64 + 0.5) * self.h
    }

    /// The nearest cube to a point, looking up to `reach` cells out.
    fn nearest(&self, p: DVec3, reach: i64) -> Option<(u32, f64)> {
        let c = self.cell(p);
        let mut best: Option<(u32, f64)> = None;
        for r in 0..=reach {
            for z in -r..=r {
                for y in -r..=r {
                    let whole = z.abs() == r || y.abs() == r;
                    let step = if whole || r == 0 { 1 } else { 2 * r };
                    let mut x = -r;
                    while x <= r {
                        let q = [c[0] + x, c[1] + y, c[2] + z];
                        let k = self.at(q);
                        if k != NONE {
                            let d = self.center(q).distance(p);
                            if best.is_none_or(|b| d < b.1) {
                                best = Some((k, d));
                            }
                        }
                        x += step;
                    }
                }
            }
            // the next ring can still be closer than a corner of this one
            if best.is_some_and(|b| b.1 <= r as f64 * self.h) {
                break;
            }
        }
        best
    }

    fn warm(&mut self, bones: &[Segment], names: &dyn Fn(u16) -> String) -> Result<(), String> {
        let count = self.cells.len();
        let h = self.h;
        // 1. every cube belongs to the bone that is nearest through the inside
        let mut far = vec![f32::INFINITY; count];
        let mut owner = vec![NONE; count];
        let mut heap = BinaryHeap::new();
        for (b, s) in bones.iter().enumerate() {
            let steps = ((s.b - s.a).length() / h * 1.5).ceil().max(1.0) as usize;
            let along = |i: usize| s.a.lerp(s.b, i as f64 / steps as f64);
            let mut seeds: Vec<(u32, f64)> = (0..=steps)
                .map(|i| self.at(self.cell(along(i))))
                .filter(|k| *k != NONE)
                .map(|k| (k, s.distance(self.center(self.coords(k as usize)))))
                .collect();
            if seeds.len() * 4 < steps {
                // thin parts such as fins: the bone runs just beside the skin
                seeds.extend((0..=steps).filter_map(|i| self.nearest(along(i), 3)));
            }
            if seeds.is_empty() {
                return Err(format!(
                    "bone '{}' is outside the body, from ({:.3}, {:.3}, {:.3}) to ({:.3}, {:.3}, {:.3}) in meters; move its points inside the shape",
                    names(s.joint), s.a.x, s.a.y, s.a.z, s.b.x, s.b.y, s.b.z
                ));
            }
            for (k, d) in seeds {
                offer(&mut heap, &mut far, k, d as f32, b as u32);
            }
        }
        self.spread(&mut heap, &mut far, &mut owner);
        // loose bits, such as an eye that does not touch the head, follow the nearest bone
        let mut from = 0;
        while let Some(k) = (from..count).find(|k| owner[*k] == NONE) {
            from = k;
            let c = self.center(self.coords(k));
            let b = (0..bones.len())
                .min_by(|a, b| bones[*a].distance(c).total_cmp(&bones[*b].distance(c)))
                .unwrap_or(0);
            offer(&mut heap, &mut far, k as u32, h as f32 * 0.5, b as u32);
            self.spread(&mut heap, &mut far, &mut owner);
        }

        // 2. (heat flow + pull) w = pull * own, one solve for each bone
        let next: Vec<[u32; 6]> = (0..count)
            .into_par_iter()
            .map(|k| {
                let [x, y, z] = self.coords(k);
                [
                    self.at([x - 1, y, z]),
                    self.at([x + 1, y, z]),
                    self.at([x, y - 1, z]),
                    self.at([x, y + 1, z]),
                    self.at([x, y, z - 1]),
                    self.at([x, y, z + 1]),
                ]
            })
            .collect();
        let pull: Vec<f32> = far
            .iter()
            .map(|d| (1.0 / (d / h as f32).max(0.5).powi(2)).max(1e-5))
            .collect();
        let diag: Vec<f32> = next
            .iter()
            .zip(&pull)
            .map(|(n, p)| n.iter().filter(|q| **q != NONE).count() as f32 + p)
            .collect();
        self.heat = (0..bones.len() as u32)
            .into_par_iter()
            .map_init(
                || (vec![0.0f32; count], vec![0.0f32; count], vec![0.0f32; count], vec![0.0f32; count]),
                |(ap, r, z, p), b| conduct_reuse(b, &owner, &next, &pull, &diag, ap, r, z, p),
            )
            .collect();
        Ok(())
    }

    fn spread(&self, heap: &mut Heap, far: &mut [f32], owner: &mut [u32]) {
        let h_f = self.h as f32;
        let step_len = [0.0f32, 1.0f32.sqrt() * h_f, 2.0f32.sqrt() * h_f, 3.0f32.sqrt() * h_f];
        while let Some(Reverse((d, b, k))) = heap.pop() {
            let d = f32::from_bits(d);
            if owner[k as usize] != NONE || d > far[k as usize] {
                continue;
            }
            owner[k as usize] = b;
            let c = self.coords(k as usize);
            for i in (0..27).filter(|i| *i != 13) {
                let o = [i % 3 - 1, i / 3 % 3 - 1, i / 9 - 1];
                let q = self.at([c[0] + o[0], c[1] + o[1], c[2] + o[2]]);
                if q != NONE && owner[q as usize] == NONE {
                    let l = step_len[(o[0] * o[0] + o[1] * o[1] + o[2] * o[2]) as usize];
                    offer(heap, far, q, d + l, b);
                }
            }
        }
    }

    /// Heat of every bone at a point just inside the skin.
    fn sample(&self, p: DVec3, out: &mut [f32]) {
        out.fill(0.0);
        let g = (p - self.lo) / self.h - 0.5;
        let base = g.floor();
        let t = g - base;
        let b = base.to_array().map(|x| x as i64);
        let mut cubes = [NONE; 8];
        for (i, c) in cubes.iter_mut().enumerate() {
            let o = [i & 1, i >> 1 & 1, i >> 2].map(|x| x as i64);
            *c = self.at([b[0] + o[0], b[1] + o[1], b[2] + o[2]]);
        }
        let share = |i: usize| {
            let one = |k: usize, t: f64| if i >> k & 1 == 1 { t } else { 1.0 - t };
            one(0, t.x) * one(1, t.y) * one(2, t.z)
        };
        // only cubes that hang together with the closest one, so nothing jumps a gap
        let first = (0..8)
            .filter(|i| cubes[*i] != NONE)
            .max_by(|a, b| share(*a).total_cmp(&share(*b)));
        let Some(first) = first else {
            if let Some((k, _)) = self.nearest(p, 12) {
                for (o, w) in out.iter_mut().zip(&self.heat) {
                    *o = w[k as usize];
                }
            }
            return;
        };
        let mut seen = 1u8 << first;
        for _ in 0..3 {
            for i in 0..8 {
                if seen >> i & 1 == 1 {
                    for j in [i ^ 1, i ^ 2, i ^ 4] {
                        if cubes[j] != NONE {
                            seen |= 1 << j;
                        }
                    }
                }
            }
        }
        let mut total = 0.0;
        for (i, c) in cubes.iter().enumerate() {
            if seen >> i & 1 == 1 {
                let s = share(i).max(1e-6) as f32;
                total += s;
                for (o, w) in out.iter_mut().zip(&self.heat) {
                    *o += s * w[*c as usize];
                }
            }
        }
        out.iter_mut().for_each(|o| *o /= total);
    }

    /// Four weights for each point; points in the same place get the same ones.
    pub fn weights(&self, pieces: &[Piece]) -> Vec<Vec<Weights>> {
        let mut places: HashMap<[i64; 3], usize> = HashMap::new();
        let mut points: Vec<(DVec3, DVec3)> = Vec::new();
        let mut which: Vec<Vec<usize>> = Vec::new();
        for m in pieces {
            let mut list = Vec::with_capacity(m.positions.len());
            for (p, n) in m.positions.iter().zip(m.normals) {
                let k = *places.entry(place_key(*p)).or_insert_with(|| {
                    points.push((v(*p), DVec3::ZERO));
                    points.len() - 1
                });
                points[k].1 += v(*n);
                list.push(k);
            }
            which.push(list);
        }
        let bones = self.joints.len();
        let found: Vec<Weights> = points
            .par_iter()
            .map_init(
                || vec![0.0f32; bones],
                |buf, (p, n)| {
                    self.sample(*p - n.normalize_or_zero() * (0.6 * self.h), buf);
                    self.finish(buf)
                },
            )
            .collect();
        which
            .into_iter()
            .map(|m| m.into_iter().map(|k| found[k]).collect())
            .collect()
    }

    fn finish(&self, heat: &[f32]) -> Weights {
        let mut w: Vec<(u16, f32)> = self
            .joints
            .iter()
            .copied()
            .zip(heat.iter().copied())
            .collect();
        // half-way joints take what a parent and its child share
        for m in &self.middles {
            let find = |j: u16| w.iter().position(|x| x.0 == j);
            if let (Some(p), Some(c)) = (find(m.parent), find(m.child)) {
                let s = w[p].1.min(w[c].1);
                w[p].1 -= s;
                w[c].1 -= s;
                w.push((m.middle, 2.0 * s));
            }
        }
        w.retain(|x| x.1 > 0.0);
        w.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        // taking off the fifth keeps the change smooth where a bone drops out of the four
        let least = 0.004 * w.first().map_or(0.0, |x| x.1);
        let fifth = w.get(4).map_or(0.0, |x| x.1).max(least);
        w.truncate(4);
        w.iter_mut().for_each(|x| x.1 = (x.1 - fifth).max(0.0));
        let sum: f32 = w.iter().map(|x| x.1).sum();
        let (mut j, mut out) = ([0; 4], [0.0; 4]);
        if sum <= 1e-12 {
            j[0] = w.first().map_or(self.joints[0], |x| x.0);
            out[0] = 1.0;
            return (j, out);
        }
        for (k, x) in w.iter().enumerate() {
            if x.1 > 0.0 {
                j[k] = x.0;
                out[k] = x.1 / sum;
            }
        }
        (j, out)
    }
}

/// Distance as bits, bone, cube: positive floats sort like their bits.
type Heap = BinaryHeap<Reverse<(u32, u32, u32)>>;

fn offer(heap: &mut Heap, far: &mut [f32], k: u32, d: f32, b: u32) {
    if d < far[k as usize] {
        far[k as usize] = d;
        heap.push(Reverse((d.to_bits(), b, k)));
    }
}

fn span(q: &[DVec3; 3], f: impl Fn(&DVec3) -> f64) -> (f64, f64) {
    let v = [f(&q[0]), f(&q[1]), f(&q[2])];
    (v[0].min(v[1]).min(v[2]), v[0].max(v[1]).max(v[2]))
}

/// Cubes with their center inside the skin, plus one layer where the skin is thinner than a cube.
fn fill(pieces: &[Piece], lo: DVec3, h: f64, n: [usize; 3]) -> Result<Field, String> {
    let total = n[0].saturating_mul(n[1]).saturating_mul(n[2]);
    if total > 1 << 30 {
        return Err("the body is too large for this detail; use a smaller 'detail'".into());
    }
    let tri = |p: &Piece, t: &[u32; 3]| t.map(|i| (v(p.positions[i as usize]) - lo) / h);
    // lines along z: where each one goes into and out of the skin
    let mut rows: Vec<Vec<[DVec3; 3]>> = vec![Vec::new(); n[1]];
    for p in pieces {
        for t in p.indices {
            let q = tri(p, t);
            let (a, b) = span(&q, |q| q.y);
            let from = (a - 0.5).ceil().max(0.0) as usize;
            let to = ((b - 0.5).floor() + 1.0).max(0.0) as usize;
            for row in rows.iter_mut().take(to).skip(from) {
                row.push(q);
            }
        }
    }
    let slabs: Vec<Vec<(usize, usize, usize)>> = rows
        .par_iter()
        .enumerate()
        .map(|(y, tris)| {
            let mut hits: Vec<Vec<(f64, i32)>> = vec![Vec::new(); n[0]];
            for q in tris {
                cross_row(q, y as f64 + 0.5, &mut hits);
            }
            let mut runs = Vec::new();
            for (x, list) in hits.iter_mut().enumerate() {
                if list.iter().map(|l| l.1).sum::<i32>() != 0 {
                    continue; // an open surface; the thin layer below still finds it
                }
                list.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                let (mut depth, mut from) = (0, 0.0);
                for (z, s) in list.iter() {
                    let was = depth;
                    depth += s;
                    if was == 0 {
                        from = *z;
                    } else if depth == 0 {
                        let a = (from - 0.5).ceil().max(0.0) as usize;
                        let b = ((z - 0.5).floor() + 1.0).max(0.0) as usize;
                        runs.push((x, a, b.min(n[2])));
                    }
                }
            }
            runs
        })
        .collect();
    let mut solid = vec![false; total];
    for (y, runs) in slabs.iter().enumerate() {
        for &(x, a, b) in runs {
            for z in a..b {
                solid[(z * n[1] + y) * n[0] + x] = true;
            }
        }
    }
    let thin = |p: &Piece, t: &[u32; 3], found: &mut Vec<usize>| {
        let q = tri(p, t);
        let face = (q[1] - q[0]).cross(q[2] - q[0]).normalize_or_zero();
        let long = q[0].distance(q[1]).max(q[1].distance(q[2])).max(q[2].distance(q[0]));
        let k = ((long * 1.6).ceil() as usize).clamp(1, 4096);
        for i in 0..=k {
            for j in 0..=k - i {
                let (a, b) = (i as f64 / k as f64, j as f64 / k as f64);
                let p = q[0] * (1.0 - a - b) + q[1] * a + q[2] * b - face * 0.3;
                let c = p.to_array().map(|x| x.floor().max(0.0) as usize);
                if (0..3).all(|i| c[i] < n[i]) {
                    let cell = (c[2] * n[1] + c[1]) * n[0] + c[0];
                    if !solid[cell] && found.last() != Some(&cell) {
                        found.push(cell);
                    }
                }
            }
        }
    };
    let extra: Vec<Vec<usize>> = pieces
        .iter()
        .flat_map(|p| p.indices.chunks(2048).map(move |c| (p, c)))
        .collect::<Vec<_>>()
        .par_iter()
        .map(|(p, tris)| {
            let mut found = Vec::new();
            tris.iter().for_each(|t| thin(p, t, &mut found));
            found
        })
        .collect();
    for c in extra.into_iter().flatten() {
        solid[c] = true;
    }
    let cells: Vec<u32> = (0..total).filter(|c| solid[*c]).map(|c| c as u32).collect();
    let mut cube = vec![NONE; total];
    for (k, c) in cells.iter().enumerate() {
        cube[*c as usize] = k as u32;
    }
    Ok(Field {
        lo,
        h,
        n,
        cube,
        cells,
        heat: Vec::new(),
        joints: Vec::new(),
        middles: Vec::new(),
    })
}

/// Where the lines at height `py` cross a triangle: how far along z, and in or out.
fn cross_row(q: &[DVec3; 3], py: f64, hits: &mut [Vec<(f64, i32)>]) {
    let area = (q[1].x - q[0].x) * (q[2].y - q[0].y) - (q[1].y - q[0].y) * (q[2].x - q[0].x);
    if area.abs() < 1e-14 {
        return;
    }
    let (a, b) = span(q, |q| q.x);
    let from = (a - 0.5).ceil().max(0.0) as usize;
    let to = ((b - 0.5).floor() + 1.0).max(0.0) as usize;
    for (x, list) in hits.iter_mut().enumerate().take(to).skip(from) {
        let px = x as f64 + 0.5;
        let mut w = [0.0; 3];
        for i in 0..3 {
            // the same sum for both triangles of an edge, so a line never slips between them
            let (s, e) = (q[(i + 1) % 3], q[(i + 2) % 3]);
            let flip = (s.y, s.x) > (e.y, e.x);
            let (s, e) = if flip { (e, s) } else { (s, e) };
            let c = (e.x - s.x) * (py - s.y) - (e.y - s.y) * (px - s.x);
            let c = if c == 0.0 { 1e-300 } else { c };
            w[i] = if flip { -c } else { c };
        }
        if w.iter().all(|w| (*w > 0.0) == (area > 0.0)) {
            let s = w[0] + w[1] + w[2];
            let z = (w[0] * q[0].z + w[1] * q[1].z + w[2] * q[2].z) / s;
            list.push((z, if area > 0.0 { 1 } else { -1 }));
        }
    }
}

/// Conjugate gradients for one bone, reusing scratch buffers across bones on the same thread.
/// Fuses dot products into the matvec and update passes while keeping exact f32/f64 arithmetic.
fn conduct_reuse(
    b: u32,
    owner: &[u32],
    next: &[[u32; 6]],
    pull: &[f32],
    diag: &[f32],
    ap: &mut [f32],
    r: &mut [f32],
    z: &mut [f32],
    p: &mut [f32],
) -> Vec<f32> {
    let n = owner.len();
    let mut any = false;
    let mut x: Vec<f32> = owner
        .iter()
        .map(|&o| {
            let hit = o == b;
            any |= hit;
            hit as u8 as f32
        })
        .collect();
    if !any {
        return x;
    }
    let mut rz = 0.0f64;
    for i in 0..n {
        let [n0, n1, n2, n3, n4, n5] = next[i];
        let mut s = diag[i] * x[i];
        if n0 != NONE && n1 != NONE && n2 != NONE && n3 != NONE && n4 != NONE && n5 != NONE {
            s -= x[n0 as usize];
            s -= x[n1 as usize];
            s -= x[n2 as usize];
            s -= x[n3 as usize];
            s -= x[n4 as usize];
            s -= x[n5 as usize];
        } else {
            for q in [n0, n1, n2, n3, n4, n5] {
                if q != NONE {
                    s -= x[q as usize];
                }
            }
        }
        ap[i] = s;
        let ri = pull[i] * x[i] - s;
        let zi = ri / diag[i];
        r[i] = ri;
        z[i] = zi;
        p[i] = zi;
        rz += ri as f64 * zi as f64;
    }
    let stop = (rz * 1e-7).max(1e-14);
    for _ in 0..200 {
        if rz <= stop {
            break;
        }
        let mut pap = 0.0f64;
        for i in 0..n {
            let [n0, n1, n2, n3, n4, n5] = next[i];
            let pi = p[i];
            let mut s = diag[i] * pi;
            if n0 != NONE && n1 != NONE && n2 != NONE && n3 != NONE && n4 != NONE && n5 != NONE {
                s -= p[n0 as usize];
                s -= p[n1 as usize];
                s -= p[n2 as usize];
                s -= p[n3 as usize];
                s -= p[n4 as usize];
                s -= p[n5 as usize];
            } else {
                for q in [n0, n1, n2, n3, n4, n5] {
                    if q != NONE {
                        s -= p[q as usize];
                    }
                }
            }
            ap[i] = s;
            pap += pi as f64 * s as f64;
        }
        let a = (rz / pap) as f32;
        let mut new = 0.0f64;
        for i in 0..n {
            x[i] += a * p[i];
            let ri = r[i] - a * ap[i];
            let zi = ri / diag[i];
            r[i] = ri;
            z[i] = zi;
            new += ri as f64 * zi as f64;
        }
        let beta = (new / rz) as f32;
        rz = new;
        for i in 0..n {
            p[i] = z[i] + beta * p[i];
        }
    }
    x.iter_mut().for_each(|x| *x = x.clamp(0.0, 1.0));
    x
}

#[cfg(test)]
mod conduct_parity_tests {
    use super::*;

    fn conduct_ref(b: u32, owner: &[u32], next: &[[u32; 6]], pull: &[f32], diag: &[f32]) -> Vec<f32> {
        let n = owner.len();
        let mut x: Vec<f32> = owner.iter().map(|o| (*o == b) as u8 as f32).collect();
        let times = |x: &[f32], out: &mut [f32]| {
            for i in 0..n {
                let mut s = diag[i] * x[i];
                for &q in &next[i] {
                    if q != NONE {
                        s -= x[q as usize];
                    }
                }
                out[i] = s;
            }
        };
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| *a as f64 * *b as f64).sum::<f64>();
        let mut ap = vec![0.0f32; n];
        times(&x, &mut ap);
        let mut r: Vec<f32> = (0..n).map(|i| pull[i] * x[i] - ap[i]).collect();
        let mut z: Vec<f32> = r.iter().zip(diag).map(|(r, d)| r / d).collect();
        let mut p = z.clone();
        let mut rz = dot(&r, &z);
        let stop = (rz * 1e-7).max(1e-14);
        for _ in 0..200 {
            if rz <= stop {
                break;
            }
            times(&p, &mut ap);
            let a = (rz / dot(&p, &ap)) as f32;
            for i in 0..n {
                x[i] += a * p[i];
                r[i] -= a * ap[i];
                z[i] = r[i] / diag[i];
            }
            let new = dot(&r, &z);
            let beta = (new / rz) as f32;
            rz = new;
            for i in 0..n {
                p[i] = z[i] + beta * p[i];
            }
        }
        x.iter_mut().for_each(|x| *x = x.clamp(0.0, 1.0));
        x
    }

    #[test]
    fn conduct_reuse_is_bit_identical_to_reference() {
        // 4x4x4 grid with two owned bone regions and one empty bone.
        let (nx, ny, nz) = (4usize, 4usize, 4usize);
        let n = nx * ny * nz;
        let idx = |x: i32, y: i32, z: i32| {
            if x < 0 || y < 0 || z < 0 || x >= nx as i32 || y >= ny as i32 || z >= nz as i32 {
                NONE
            } else {
                ((z as usize * ny + y as usize) * nx + x as usize) as u32
            }
        };
        let mut next = Vec::with_capacity(n);
        let mut owner = Vec::with_capacity(n);
        let mut pull = Vec::with_capacity(n);
        for z in 0..nz as i32 {
            for y in 0..ny as i32 {
                for x in 0..nx as i32 {
                    next.push([
                        idx(x - 1, y, z),
                        idx(x + 1, y, z),
                        idx(x, y - 1, z),
                        idx(x, y + 1, z),
                        idx(x, y, z - 1),
                        idx(x, y, z + 1),
                    ]);
                    owner.push(if x < 2 { 0 } else { 1 });
                    pull.push(0.05 + 0.01 * (x + y + z) as f32);
                }
            }
        }
        let diag: Vec<f32> = next
            .iter()
            .zip(&pull)
            .map(|(nb, p)| nb.iter().filter(|q| **q != NONE).count() as f32 + p)
            .collect();
        let (mut ap, mut r, mut z, mut p) = (vec![0.0; n], vec![0.0; n], vec![0.0; n], vec![0.0; n]);
        for b in [0u32, 1, 2] {
            let want = conduct_ref(b, &owner, &next, &pull, &diag);
            let got = conduct_reuse(b, &owner, &next, &pull, &diag, &mut ap, &mut r, &mut z, &mut p);
            assert_eq!(got.len(), want.len());
            for (i, (g, w)) in got.iter().zip(&want).enumerate() {
                assert_eq!(g.to_bits(), w.to_bits(), "bone {b} cell {i}: {g} != {w}");
            }
        }
    }
}
