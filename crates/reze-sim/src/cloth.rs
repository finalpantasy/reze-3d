//! Sheets: draped over shapes, or waving from a pole.
//!
//! A sheet is solved on a coarse grid, where bending can form large folds, then rebuilt as a fine
//! smooth surface that is pushed back off whatever it rests on.

use std::collections::{HashMap, HashSet};


use crate::solid::{pierce, World};
use crate::{Mesh, Pose, Rotation, Vector};

const FRAME: f32 = 1.0 / 60.0;
const SUB: usize = 8;
/// Width of the sewn hem along every edge.
const HEM: f32 = 0.018;
/// Most points of the finished surface (each side of the solid has this many).
const MOST_FINE: usize = 40_000;

/// How a material behaves.
#[derive(Clone, Copy, Debug)]
pub struct Fabric {
    pub name: &'static str,
    /// Thickness of the finished sheet; the hem is double.
    pub thick: f32,
    /// How hard it resists folding (share of the correction per step).
    pub bend: f32,
    /// How hard the weave resists skewing.
    pub shear: f32,
    /// How hard the threads resist stretching.
    pub stretch: f32,
    /// Speed kept from one step to the next.
    pub damp: f32,
    /// Grip on what it rests on.
    pub friction: f32,
}

pub const FABRICS: [Fabric; 5] = [
    Fabric { name: "canvas", thick: 0.0014, bend: 0.006, shear: 0.25, stretch: 1.0, damp: 0.99, friction: 0.55 },
    Fabric { name: "silk", thick: 0.0006, bend: 0.0015, shear: 0.06, stretch: 1.0, damp: 0.995, friction: 0.25 },
    Fabric { name: "wool", thick: 0.0035, bend: 0.003, shear: 0.12, stretch: 0.9, damp: 0.985, friction: 0.8 },
    Fabric { name: "leather", thick: 0.0024, bend: 0.016, shear: 0.6, stretch: 1.0, damp: 0.98, friction: 0.7 },
    Fabric { name: "rubber", thick: 0.003, bend: 0.009, shear: 0.15, stretch: 0.5, damp: 0.98, friction: 0.9 },
];

pub fn fabric(name: &str) -> Option<Fabric> {
    let name = name.trim().to_ascii_lowercase();
    let name = if name == "rubber sheet" { "rubber" } else { &name };
    FABRICS.iter().find(|f| f.name == name).copied()
}

/// A flat grid in the xz plane, centered, facing up.
pub fn sheet(w: f32, d: f32, spacing: f32) -> Result<Mesh, String> {
    let (nx, nz) = ((w / spacing).ceil().max(1.0) as usize, (d / spacing).ceil().max(1.0) as usize);
    // The casts above stop at usize::MAX, so each side is limited before they are multiplied.
    if nx >= 40_000 || nz >= 40_000 || (nx + 1) * (nz + 1) > 40_000 {
        return Err("cloth: more than 40000 points; use a larger spacing".into());
    }
    let mut m = Mesh::default();
    for j in 0..=nz {
        for i in 0..=nx {
            m.v.push(Vector::new(w * (i as f32 / nx as f32 - 0.5), 0.0, d * (j as f32 / nz as f32 - 0.5)));
        }
    }
    m.t = grid_tris(nx + 1, nz + 1);
    Ok(m)
}

/// Triangles of a row-major grid of `nu` x `nv` points, diagonals alternating so folds have no
/// favorite direction.
fn grid_tris(nu: usize, nv: usize) -> Vec<[u32; 3]> {
    let at = |i: usize, j: usize| (j * nu + i) as u32;
    let mut t = Vec::with_capacity((nu - 1) * (nv - 1) * 2);
    for j in 0..nv - 1 {
        for i in 0..nu - 1 {
            let (a, b, c, e) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
            if (i + j) % 2 == 0 {
                t.push([a, c, b]);
                t.push([a, e, c]);
            } else {
                t.push([a, e, b]);
                t.push([b, e, c]);
            }
        }
    }
    t
}

// ---------- the coarse solve ----------

struct Cloth {
    nu: usize,
    nv: usize,
    x: Vec<Vector>,
    prev: Vec<Vector>,
    /// The part of the last step too small for `x` to hold.
    lost: Vec<Vector>,
    w: Vec<f32>,
    tris: Vec<[u32; 3]>,
    /// (a, b, rest length, share of the correction taken per step)
    links: Vec<(u32, u32, f32, f32)>,
    /// (end, middle, end, share): the middle is drawn onto the line between the ends
    bends: Vec<(u32, u32, u32, f32)>,
    fabric: Fabric,
    /// Point spacing.
    step: f32,
}

/// Points along a sheet's side so that no gap is wider than `spacing`. It stops at a number that is
/// over every limit, so that two sides can always be multiplied.
fn count(length: f32, spacing: f32) -> usize {
    (length / spacing - 0.01).ceil().clamp(2.0, 40_000.0) as usize + 1
}

impl Cloth {
    /// A grid spanning the four corners (u0v0, u1v0, u0v1, u1v1).
    fn new(corners: [Vector; 4], spacing: f32, fabric: Fabric) -> Cloth {
        let width = corners[0].distance(corners[1]);
        let depth = corners[0].distance(corners[2]);
        let (nu, nv) = (count(width, spacing), count(depth, spacing));
        let mut x = Vec::with_capacity(nu * nv);
        for j in 0..nv {
            let t = j as f32 / (nv - 1) as f32;
            let (a, b) = (corners[0].lerp(corners[2], t), corners[1].lerp(corners[3], t));
            for i in 0..nu {
                x.push(a.lerp(b, i as f32 / (nu - 1) as f32));
            }
        }
        let at = |i: usize, j: usize| (j * nu + i) as u32;
        let mut links = Vec::new();
        for j in 0..nv {
            for i in 0..nu {
                let mut link = |a: u32, b: u32, share: f32| {
                    links.push((a, b, x[a as usize].distance(x[b as usize]), share));
                };
                if i + 1 < nu {
                    link(at(i, j), at(i + 1, j), fabric.stretch);
                }
                if j + 1 < nv {
                    link(at(i, j), at(i, j + 1), fabric.stretch);
                }
                if i + 1 < nu && j + 1 < nv {
                    link(at(i, j), at(i + 1, j + 1), fabric.shear);
                    link(at(i + 1, j), at(i, j + 1), fabric.shear);
                }
            }
        }
        // near and wider spans: the wide ones carry stiffness across the sheet, giving big folds
        let mut bends = Vec::new();
        for (span, share) in [(1usize, 1.0), (2, 0.5), (4, 0.15)] {
            for j in 0..nv {
                for i in 0..nu {
                    if i >= span && i + span < nu {
                        bends.push((at(i - span, j), at(i, j), at(i + span, j), fabric.bend * share));
                    }
                    if j >= span && j + span < nv {
                        bends.push((at(i, j - span), at(i, j), at(i, j + span), fabric.bend * share));
                    }
                }
            }
        }
        let step = (width / (nu - 1) as f32).min(depth / (nv - 1) as f32);
        Cloth { nu, nv, prev: x.clone(), lost: vec![Vector::ZERO; x.len()], w: vec![1.0; x.len()], tris: grid_tris(nu, nv), x, links, bends, fabric, step }
    }

    fn predict(&mut self, dt: f32, force: Option<&[Vector]>) {
        for i in 0..self.x.len() {
            if self.w[i] == 0.0 {
                continue;
            }
            let mut v = (self.x[i] - self.prev[i] + self.lost[i]) * self.fabric.damp;
            v += Vector::new(0.0, -9.81, 0.0) * (dt * dt);
            if let Some(f) = force {
                v += f[i] * (dt * dt);
            }
            self.prev[i] = self.x[i];
            let v = v.clamp_length_max(5.0 * dt);
            self.x[i] += v;
            self.lost[i] = v - (self.x[i] - self.prev[i]);
        }
    }

    fn stretch(&mut self, backwards: bool) {
        let n = self.links.len();
        for k in 0..n {
            let (a, b, rest, share) = self.links[if backwards { n - 1 - k } else { k }];
            let (a, b) = (a as usize, b as usize);
            let (wa, wb) = (self.w[a], self.w[b]);
            if wa + wb == 0.0 {
                continue;
            }
            let d = self.x[b] - self.x[a];
            let l = d.length();
            if l < 1e-9 {
                continue;
            }
            let c = d * (share * (l - rest) / l / (wa + wb));
            self.x[a] += c * wa;
            self.x[b] -= c * wb;
        }
    }

    fn unbend(&mut self, backwards: bool) {
        let n = self.bends.len();
        for k in 0..n {
            let (a, m, b, share) = self.bends[if backwards { n - 1 - k } else { k }];
            let (a, m, b) = (a as usize, m as usize, b as usize);
            let (wa, wm, wb) = (self.w[a], self.w[m], self.w[b]);
            let sum = wm + (wa + wb) * 0.25;
            if sum == 0.0 {
                continue;
            }
            let c = (self.x[m] - (self.x[a] + self.x[b]) * 0.5) * (share / sum);
            self.x[m] -= c * wm;
            self.x[a] += c * (wa * 0.5);
            self.x[b] += c * (wb * 0.5);
        }
    }

    /// Keeps cloth that folds onto itself from passing through: every point stays `gap` away
    /// from faces elsewhere in the sheet, on the side it was on a step ago.
    fn apart(&mut self, gap: f32) {
        let cell = self.step.max(gap) * 1.5;
        let key = |p: Vector| [p.x, p.y, p.z].map(|c| (c / cell).floor() as i32);
        let mut grid: HashMap<[i32; 3], Vec<u32>> = HashMap::new();
        for (k, t) in self.tris.iter().enumerate() {
            let p = t.map(|i| self.x[i as usize]);
            let lo = key(p[0].min(p[1]).min(p[2]) - Vector::splat(gap));
            let hi = key(p[0].max(p[1]).max(p[2]) + Vector::splat(gap));
            for a in lo[0]..=hi[0] {
                for b in lo[1]..=hi[1] {
                    for c in lo[2]..=hi[2] {
                        grid.entry([a, b, c]).or_default().push(k as u32);
                    }
                }
            }
        }
        for i in 0..self.x.len() {
            let Some(list) = grid.get(&key(self.x[i])) else { continue };
            let (ui, vi) = (i % self.nu, i / self.nu);
            for &k in list {
                let t = self.tris[k as usize].map(|i| i as usize);
                // neighbors in the weave are close by nature
                if t.iter().any(|&j| (j % self.nu).abs_diff(ui) <= 2 && (j / self.nu).abs_diff(vi) <= 2) {
                    continue;
                }
                let (bary, q) = closest(self.x[i], t.map(|j| self.x[j]));
                if self.x[i].distance_squared(q) >= gap * gap * 4.0 {
                    continue;
                }
                let face = |x: &[Vector]| (x[t[1]] - x[t[0]]).cross(x[t[2]] - x[t[0]]).normalize_or_zero();
                let n = face(&self.x);
                let old_q: Vector = (0..3).map(|j| self.prev[t[j]] * bary[j]).sum();
                let side = if (self.prev[i] - old_q).dot(face(&self.prev)) < 0.0 { -1.0 } else { 1.0 };
                let d = (self.x[i] - q).dot(n) * side;
                // only over the face itself, or near its rim
                if d >= gap || (self.x[i] - q).length_squared() - d * d > gap * gap {
                    continue;
                }
                let spread: f32 = (0..3).map(|j| self.w[t[j]] * bary[j] * bary[j]).sum();
                let sum = self.w[i] + spread;
                if sum == 0.0 {
                    continue;
                }
                let push = n * (side * (gap - d).min(gap) / sum);
                self.x[i] += push * self.w[i];
                for j in 0..3 {
                    self.x[t[j]] -= push * (self.w[t[j]] * bary[j]);
                }
                // contact takes away the closing speed
                let others: Vector = (0..3).map(|j| (self.x[t[j]] - self.prev[t[j]]) * bary[j]).sum();
                let rel = (self.x[i] - self.prev[i]) - others;
                if self.w[i] > 0.0 {
                    self.prev[i] += rel * 0.5;
                }
            }
        }
    }
}

/// The point of a triangle nearest `p`, with its barycentric weights.
fn closest(p: Vector, [a, b, c]: [Vector; 3]) -> ([f32; 3], Vector) {
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    let bary = 'found: {
        if d1 <= 0.0 && d2 <= 0.0 {
            break 'found [1.0, 0.0, 0.0];
        }
        let bp = p - b;
        let (d3, d4) = (ab.dot(bp), ac.dot(bp));
        if d3 >= 0.0 && d4 <= d3 {
            break 'found [0.0, 1.0, 0.0];
        }
        let vc = d1 * d4 - d3 * d2;
        if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
            let v = d1 / (d1 - d3);
            break 'found [1.0 - v, v, 0.0];
        }
        let cp = p - c;
        let (d5, d6) = (ab.dot(cp), ac.dot(cp));
        if d6 >= 0.0 && d5 <= d6 {
            break 'found [0.0, 0.0, 1.0];
        }
        let vb = d5 * d2 - d1 * d6;
        if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
            let w = d2 / (d2 - d6);
            break 'found [1.0 - w, 0.0, w];
        }
        let va = d3 * d6 - d5 * d4;
        if va <= 0.0 && d4 >= d3 && d5 >= d6 {
            let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
            break 'found [0.0, 1.0 - w, w];
        }
        let k = 1.0 / (va + vb + vc);
        [1.0 - (vb + vc) * k, vb * k, vc * k]
    };
    (bary, a * bary[0] + b * bary[1] + c * bary[2])
}

// ---------- contact with the world ----------

/// Pushes points out to `margin`; `safe` remembers how far each was so far ones are skipped.
#[allow(clippy::too_many_arguments)]
fn collide(x: &mut [Vector], w: &[f32], prev: &[Vector], world: &World, margin: f32, safe: &mut [(Vector, f32)], friction: f32) {
    let reach = margin + 0.1;
    x.iter_mut().zip(safe.iter_mut()).enumerate().for_each(|(i, (x, safe))| {
        if w[i] == 0.0 || x.distance(safe.0) < safe.1 {
            return;
        }
        let (d, n) = world.distance(*x, reach);
        if d < margin {
            let push = margin - d;
            *x += n * push;
            let moved = *x - prev[i];
            let slide = moved - n * moved.dot(n);
            let l = slide.length();
            if l > 0.0 && friction > 0.0 {
                *x -= slide * (friction * push / l).min(1.0);
            }
            safe.1 = 0.0;
        } else {
            *safe = (*x, d - margin);
        }
    });
}

/// Pushes the inside of triangles out too, so box corners and edges don't poke through.
/// Returns the worst shortfall found.
fn collide_faces(x: &mut [Vector], w: &[f32], tris: &[[u32; 3]], world: &World, margin: f32, grid: usize) -> f32 {
    let view: &[Vector] = x;
    let reach = margin + 0.1;
    let near: Vec<(f32, Vector)> = view.iter().map(|p| world.distance(*p, reach)).collect();
    let hits: Vec<(usize, [f32; 3])> = tris
        .iter()
        .enumerate()
        .flat_map(|(k, t)| {
            let p = t.map(|i| view[i as usize]);
            let v = t.map(|i| near[i as usize]);
            let mut out = Vec::new();
            let size = p[0].distance(p[1]).max(p[1].distance(p[2])).max(p[2].distance(p[0]));
            let far = v.iter().all(|v| v.0 > margin + size);
            // three corners clear of the same flat face: so is everything between them
            let flat = v.iter().all(|c| c.0 > margin - 0.0004 && c.1.dot(v[0].1) > 0.9999);
            if !far && !flat {
                for a in 0..=grid {
                    for b in 0..=grid - a {
                        let c = grid - a - b;
                        if a == grid || b == grid || c == grid {
                            continue;
                        }
                        let bary = [a, b, c].map(|v| v as f32 / grid as f32);
                        let q = p[0] * bary[0] + p[1] * bary[1] + p[2] * bary[2];
                        if world.distance(q, margin + 0.01).0 < margin {
                            out.push((k, bary));
                        }
                    }
                }
            }
            out
        })
        .collect();
    let mut worst = 0.0f32;
    for (k, bary) in hits {
        let t = tris[k].map(|i| i as usize);
        let q = x[t[0]] * bary[0] + x[t[1]] * bary[1] + x[t[2]] * bary[2];
        let (d, n) = world.distance(q, margin + 0.01);
        let short = margin - d;
        let sum: f32 = (0..3).map(|j| w[t[j]] * bary[j] * bary[j]).sum();
        if short <= 0.0 || sum <= 0.0 {
            continue;
        }
        worst = worst.max(short);
        for j in 0..3 {
            x[t[j]] += n * (short * w[t[j]] * bary[j] / sum);
        }
    }
    worst
}

/// Clears the fine surface of places where it passes through itself or lies closer to itself
/// than `gap`. Returns how many crossings are left.
fn untangle(x: &mut [Vector], w: &[f32], tris: &[[u32; 3]], nu: usize, gap: f32, passes: usize) -> usize {
    let near = |a: u32, b: u32| {
        let (a, b) = (a as usize, b as usize);
        (a % nu).abs_diff(b % nu) <= 3 && (a / nu).abs_diff(b / nu) <= 3
    };
    let mut left = 0;
    for _ in 0..passes {
        let boxes: Vec<(Vector, Vector)> = tris
            .iter()
            .map(|t| {
                let p = t.map(|i| x[i as usize]);
                (p[0].min(p[1]).min(p[2]) - Vector::splat(gap / 2.0), p[0].max(p[1]).max(p[2]) + Vector::splat(gap / 2.0))
            })
            .collect();
        let mut order: Vec<usize> = (0..tris.len()).collect();
        order.sort_by(|&a, &b| boxes[a].0.x.total_cmp(&boxes[b].0.x));
        let pairs: Vec<(usize, usize)> = order
            .iter()
            .enumerate()
            .flat_map(|(k, &i)| {
                let (boxes, order) = (&boxes, &order);
                order[k + 1..]
                    .iter()
                    .take_while(move |&&j| boxes[j].0.x <= boxes[i].1.x)
                    .filter(move |&&j| {
                        boxes[i].0.cmple(boxes[j].1).all()
                            && boxes[j].0.cmple(boxes[i].1).all()
                            && !tris[i].iter().any(|a| tris[j].contains(a))
                    })
                    .map(move |&j| (i, j))
            })
            .collect();
        left = 0;
        let mut moved = false;
        for (i, j) in pairs {
            for (a, b) in [(i, j), (j, i)] {
                let t = tris[b].map(|i| i as usize);
                let normal = (x[t[1]] - x[t[0]]).cross(x[t[2]] - x[t[0]]).normalize_or_zero();
                // an edge through the face: bring its shallower end back across
                for e in 0..3 {
                    let (p, q) = (tris[a][e] as usize, tris[a][(e + 1) % 3] as usize);
                    let (dp, dq) = ((x[p] - x[t[0]]).dot(normal), (x[q] - x[t[0]]).dot(normal));
                    if dp * dq >= 0.0 {
                        continue;
                    }
                    let h = x[p] + (x[q] - x[p]) * (dp / (dp - dq));
                    let inside = (0..3).all(|k| (x[t[(k + 1) % 3]] - x[t[k]]).cross(h - x[t[k]]).dot(normal) > 0.0);
                    if !inside {
                        continue;
                    }
                    left += 1;
                    let (end, d, other) = if dp.abs() < dq.abs() { (p, dp, dq) } else { (q, dq, dp) };
                    let step = normal * (other.signum() * (d.abs() + gap * 0.5));
                    x[end] += step * (0.7 * w[end]);
                    for &k in &t {
                        x[k] -= step * (0.3 * w[k]);
                    }
                    moved = true;
                }
                // a corner too close to the face: ease them apart
                let close = tris[a].iter().any(|&p| tris[b].iter().any(|&q| near(p, q)));
                for &p in tris[a].iter().take(if close { 0 } else { 3 }) {
                    let p = p as usize;
                    let (bary, q) = closest(x[p], t.map(|k| x[k]));
                    let away = x[p] - q;
                    let l = away.length();
                    if l >= gap || l < 1e-7 {
                        continue;
                    }
                    let step = away * ((gap - l) / l * 0.3);
                    x[p] += step * w[p];
                    for k in 0..3 {
                        x[t[k]] -= step * (bary[k] * w[t[k]]);
                    }
                    moved = true;
                }
            }
        }
        if !moved {
            break;
        }
    }
    left
}

/// The corners of every face that another face passes through (faces sharing a corner aside).
pub fn crossed(m: &Mesh) -> Vec<u32> {
    let tri: Vec<[Vector; 3]> = m.t.iter().map(|t| t.map(|i| m.v[i as usize])).collect();
    let boxes: Vec<(Vector, Vector)> = tri.iter().map(|t| (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]))).collect();
    let mut order: Vec<usize> = (0..tri.len()).collect();
    order.sort_by(|&a, &b| boxes[a].0.x.total_cmp(&boxes[b].0.x));
    let mut out = Vec::new();
    for (k, &i) in order.iter().enumerate() {
        for &j in &order[k + 1..] {
            if boxes[j].0.x > boxes[i].1.x {
                break;
            }
            if !(boxes[i].0.cmple(boxes[j].1).all() && boxes[j].0.cmple(boxes[i].1).all()) || m.t[i].iter().any(|a| m.t[j].contains(a)) {
                continue;
            }
            if (0..3).any(|e| pierce(tri[i][e], tri[i][(e + 1) % 3], tri[j]) || pierce(tri[j][e], tri[j][(e + 1) % 3], tri[i])) {
                out.extend(m.t[i].iter().chain(&m.t[j]));
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

// ---------- the fine surface ----------

/// Where the fine lines cross one side: the hem has its own lines, the rest is even.
fn lines(length: f32, spacing: f32) -> Vec<f32> {
    if length < HEM * 5.0 {
        let n = count(length, spacing);
        return (0..n).map(|i| length * i as f32 / (n - 1) as f32).collect();
    }
    let inner = HEM + 0.005;
    let n = count(length - 2.0 * inner, spacing);
    let mut out = vec![0.0, HEM];
    out.extend((0..n).map(|i| inner + (length - 2.0 * inner) * i as f32 / (n - 1) as f32));
    out.extend([length - HEM, length]);
    out
}

/// Catmull-Rom through four points, at `t` between the second and third.
fn curve(p: [Vector; 4], t: f32) -> Vector {
    let [a, b, c, d] = p;
    let (t2, t3) = (t * t, t * t * t);
    (b * 2.0 + (c - a) * t + (a * 2.0 - b * 5.0 + c * 4.0 - d) * t2 + (b * 3.0 - a - c * 3.0 + d) * t3) * 0.5
}

/// The smooth surface through a grid of points, at (u, v) in grid cells.
fn surface(x: &[Vector], nu: usize, nv: usize, u: f32, v: f32) -> Vector {
    let (i, j) = ((u.max(0.0) as usize).min(nu - 2), (v.max(0.0) as usize).min(nv - 2));
    let (s, t) = (u - i as f32, v - j as f32);
    // past an edge the sheet carries straight on
    let col = |i: isize, j: usize| {
        let at = |i: usize| x[j * nu + i];
        if i < 0 {
            at(0) * 2.0 - at(1)
        } else if i >= nu as isize {
            at(nu - 1) * 2.0 - at(nu - 2)
        } else {
            at(i as usize)
        }
    };
    let get = |i: isize, j: isize| {
        if j < 0 {
            col(i, 0) * 2.0 - col(i, 1)
        } else if j >= nv as isize {
            col(i, nv - 1) * 2.0 - col(i, nv - 2)
        } else {
            col(i, j as usize)
        }
    };
    let row = |dj: isize| {
        let j = j as isize + dj;
        let i = i as isize;
        curve([get(i - 1, j), get(i, j), get(i + 1, j), get(i + 2, j)], s)
    };
    curve([row(-1), row(0), row(1), row(2)], t)
}

/// A finished sheet: its middle surface as a fine grid, with each point's place on the flat
/// cloth (meters from a corner) and its thickness.
pub struct Sheet {
    pub mid: Mesh,
    pub flat: Vec<[f32; 2]>,
    pub thick: Vec<f32>,
}

impl Sheet {
    /// Closed, with two faces and a rim.
    pub fn solid(&self) -> (Mesh, Vec<u32>) {
        thicken(&self.mid, &self.thick)
    }
}

struct Fine {
    us: Vec<f32>,
    vs: Vec<f32>,
    width: f32,
    depth: f32,
}

impl Fine {
    fn new(width: f32, depth: f32, spacing: f32) -> Fine {
        Fine { us: lines(width, spacing), vs: lines(depth, spacing), width, depth }
    }

    /// The finest surface no finer than `spacing` that keeps within `MOST_FINE` points.
    fn fitting(width: f32, depth: f32, mut spacing: f32) -> Fine {
        loop {
            let fine = Fine::new(width, depth, spacing);
            if fine.us.len() * fine.vs.len() <= MOST_FINE {
                return fine;
            }
            spacing *= 1.01;
        }
    }

    fn flat(&self) -> Vec<[f32; 2]> {
        self.vs.iter().flat_map(|&v| self.us.iter().map(move |&u| [u, v])).collect()
    }

    fn at(&self, c: &Cloth, x: &[Vector]) -> Vec<Vector> {
        let (du, dv) = ((c.nu - 1) as f32 / self.width, (c.nv - 1) as f32 / self.depth);
        self.flat().iter().map(|&[u, v]| surface(x, c.nu, c.nv, u * du, v * dv)).collect()
    }

    /// One smoothing pass: each inner point moves toward the line between its neighbors,
    /// along both directions of the weave.
    fn relax(&self, x: &mut [Vector], w: &[f32], share: f32) {
        let (nu, nv) = (self.us.len(), self.vs.len());
        let old = x.to_vec();
        for j in 0..nv {
            for i in 0..nu {
                let k = j * nu + i;
                if w[k] == 0.0 {
                    continue;
                }
                let mut sum = Vector::ZERO;
                let mut n = 0.0;
                if i > 0 && i + 1 < nu {
                    let t = (self.us[i] - self.us[i - 1]) / (self.us[i + 1] - self.us[i - 1]);
                    sum += old[k - 1].lerp(old[k + 1], t) - old[k];
                    n += 1.0;
                }
                if j > 0 && j + 1 < nv {
                    let t = (self.vs[j] - self.vs[j - 1]) / (self.vs[j + 1] - self.vs[j - 1]);
                    sum += old[k - nu].lerp(old[k + nu], t) - old[k];
                    n += 1.0;
                }
                if n > 0.0 {
                    x[k] += sum * (share / n);
                }
            }
        }
    }

    fn sheet(&self, x: Vec<Vector>, thick: f32) -> Sheet {
        let flat = self.flat();
        let edge = HEM + 0.001;
        let hemmed = self.width >= HEM * 5.0 && self.depth >= HEM * 5.0;
        let thick = flat
            .iter()
            .map(|&[u, v]| if hemmed && u.min(v).min(self.width - u).min(self.depth - v) < edge { thick * 2.2 } else { thick })
            .collect();
        Sheet { mid: Mesh { v: x, t: grid_tris(self.us.len(), self.vs.len()) }, flat, thick }
    }
}

/// Lets a sheet fall onto `world` for `seconds`. `corners` are where it starts (u0v0, u1v0,
/// u0v1, u1v1), `spacing` is the coarse grid that forms the folds. Each tie pulls the nearest
/// point of the sheet to its place and holds it there.
pub fn drape(
    corners: [Vector; 4],
    world: &World,
    seconds: f32,
    spacing: f32,
    fabric: Fabric,
    ties: &[Vector],
) -> Result<Sheet, String> {
    let (width, depth) = (corners[0].distance(corners[1]), corners[0].distance(corners[2]));
    if width < 0.02 || depth < 0.02 {
        return Err("drape: the cloth is too small".into());
    }
    if count(width, spacing) * count(depth, spacing) > 10_000 {
        return Err("drape: more than 10000 points to solve; use a larger spacing".into());
    }
    let mut c = Cloth::new(corners, spacing, fabric);
    let fine = Fine::fitting(width, depth, (c.step / 3.0).max(0.008));
    // hems and the fine surface need a little room
    let margin = fabric.thick * 1.1 + 0.0012;
    let mut held: Vec<(usize, Vector, Vector, bool)> = Vec::new();
    for p in ties {
        let i = (0..c.x.len())
            .min_by(|&a, &b| c.x[a].distance_squared(*p).total_cmp(&c.x[b].distance_squared(*p)))
            .unwrap_or(0);
        // a point given where the cloth already is holds it from the start; any other place is
        // where it gets tied down once the cloth has settled
        let pinned = c.x[i].distance(*p) < 0.02;
        if pinned {
            c.w[i] = 0.0;
        }
        held.push((i, c.x[i], *p, pinned));
    }
    let mut safe = vec![(Vector::splat(f32::MAX), 0.0f32); c.x.len()];
    // start clear of everything
    collide(&mut c.x, &c.w, &c.prev, world, margin, &mut safe, 0.0);
    c.prev.clone_from(&c.x);
    let dt = FRAME / SUB as f32;
    let frames = (seconds / FRAME).round().clamp(1.0, 1200.0) as usize;
    let gap = (c.step * 0.3).max(fabric.thick * 3.0);
    let settle = frames as f32 * if held.iter().all(|h| h.3) { 0.0 } else { 0.45 };
    let pull = (frames as f32 * 0.35).max(1.0);
    let mut still = 0;
    for frame in 0..frames {
        // ties are drawn in after the cloth has fallen
        let t = ((frame as f32 - settle) / pull).clamp(0.0, 1.0);
        for h in &mut held {
            let (i, from, to, pinned) = *h;
            if !pinned && frame as f32 <= settle {
                h.1 = c.x[i];
                continue;
            }
            c.w[i] = 0.0;
            c.x[i] = from.lerp(to, t * t * (3.0 - 2.0 * t));
            c.prev[i] = c.x[i];
        }
        let before = c.x.clone();
        for sub in 0..SUB {
            c.predict(dt, None);
            c.stretch(sub % 2 == 1);
            c.unbend(sub % 2 == 0);
            c.stretch(sub % 2 == 0);
            if sub % 4 == 2 {
                c.apart(gap);
            }
            collide(&mut c.x, &c.w, &c.prev, world, margin, &mut safe, fabric.friction);
            if sub == SUB - 1 {
                collide_faces(&mut c.x, &c.w, &c.tris, world, margin, 3);
            }
        }
        if frame % 6 == 5 {
            untangle(&mut c.x, &c.w, &c.tris, c.nu, gap * 0.6, 2);
        }
        let fastest = c.x.iter().zip(&before).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max) / FRAME;
        still = if fastest < 0.02 { still + 1 } else { 0 };
        if still > 15 && (held.is_empty() || t >= 1.0) && frame > 60 {
            break;
        }
    }

    untangle(&mut c.x, &c.w, &c.tris, c.nu, gap * 0.6, 40);
    let mut x = fine.at(&c, &c.x);
    let tris = grid_tris(fine.us.len(), fine.vs.len());
    // ties stay exactly; everything else may be smoothed
    let mut w = vec![1.0; x.len()];
    for &(i, _, to, _) in &held {
        let at = [(i % c.nu) as f32 / (c.nu - 1) as f32 * width, (i / c.nu) as f32 / (c.nv - 1) as f32 * depth];
        let near = |l: &[f32], v: f32| (0..l.len()).min_by(|&a, &b| (l[a] - v).abs().total_cmp(&(l[b] - v).abs())).unwrap_or(0);
        let k = near(&fine.vs, at[1]) * fine.us.len() + near(&fine.us, at[0]);
        x[k] = to;
        w[k] = 0.0;
    }
    let none: Vec<Vector> = x.clone();
    let mut fresh = vec![(Vector::splat(f32::MAX), 0.0f32); x.len()];
    for _ in 0..12 {
        fine.relax(&mut x, &w, 0.6);
        fine.relax(&mut x, &w, -0.55);
        collide(&mut x, &w, &none, world, margin, &mut fresh, 0.0);
        collide_faces(&mut x, &w, &tris, world, margin, 2);
    }
    // no sample of any face may stay closer than this
    for round in 0..16 {
        collide(&mut x, &w, &none, world, margin, &mut fresh, 0.0);
        let crossed = if round < 3 { untangle(&mut x, &w, &tris, fine.us.len(), fabric.thick * 2.4 + 0.0006, 8) } else { 0 };
        if collide_faces(&mut x, &w, &tris, world, margin, 5) < 0.0004 && crossed == 0 && round >= 1 {
            break;
        }
    }
    // where the finished solid still passes through itself (a pinched crease), iron it out
    for _ in 0..12 {
        let (solid, from) = fine.sheet(x.clone(), fabric.thick).solid();
        let bad = crossed(&solid);
        if bad.is_empty() {
            break;
        }
        let nu = fine.us.len();
        let mut iron = vec![0.0f32; x.len()];
        for i in bad {
            let i = from[i as usize] as usize;
            let (a, b) = (i % nu, i / nu);
            for b in b.saturating_sub(2)..=(b + 2).min(fine.vs.len() - 1) {
                for a in a.saturating_sub(2)..=(a + 2).min(nu - 1) {
                    iron[b * nu + a] = w[b * nu + a];
                }
            }
        }
        for _ in 0..4 {
            fine.relax(&mut x, &iron, 0.7);
        }
        collide(&mut x, &w, &none, world, margin, &mut fresh, 0.0);
        collide_faces(&mut x, &w, &tris, world, margin, 5);
    }
    Ok(fine.sheet(x, fabric.thick))
}

/// A sheet with a thickness at each point: two faces and a rim, closed. Returns the solid and,
/// for each of its corners, which corner of the sheet it came from.
pub fn thicken(m: &Mesh, thickness: &[f32]) -> (Mesh, Vec<u32>) {
    let n = m.normals();
    let count = m.v.len() as u32;
    let mut out = Mesh::default();
    for side in [0.5, -0.5] {
        out.v.extend(m.v.iter().zip(&n).zip(thickness).map(|((p, n), t)| *p + *n * (side * t)));
    }
    out.t.extend(m.t.iter().copied());
    out.t.extend(m.t.iter().map(|t| [t[0] + count, t[2] + count, t[1] + count]));
    let half: HashSet<(u32, u32)> =
        m.t.iter().flat_map(|t| (0..3).map(move |k| (t[k], t[(k + 1) % 3]))).collect();
    for t in &m.t {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            if !half.contains(&(b, a)) {
                out.t.push([b, a, a + count]);
                out.t.push([b, a + count, b + count]);
            }
        }
    }
    (out, (0..count).chain(0..count).collect())
}

/// A flag on a pole along the y axis: hoist at x = 0, from y = 0 to `h`, flying toward +x.
pub struct Flag {
    pub rest: Sheet,
    /// Bone rest positions, `across` x `up`.
    pub bones: Vec<Vector>,
    /// For each point of the sheet: four bones and their weights.
    pub weights: Vec<([u16; 4], [f32; 4])>,
    /// For each bone, its pose at every key (30 per second).
    pub keys: Vec<Vec<Pose>>,
    /// The whole sheet at the last moment, for a still flag.
    pub last: Sheet,
}

/// Flies a flag. The wind repeats every `seconds`, and the keys loop exactly.
/// `wind` is in meters per second.
pub fn flag(w: f32, h: f32, seconds: f32, wind: f32, fabric: Fabric) -> Result<Flag, String> {
    if !(0.5..=20.0).contains(&seconds) {
        return Err("flag: the time should be between 0.5 and 20 seconds".into());
    }
    let spacing = (w.max(h) / 28.0).max(0.02);
    if count(w, spacing) * count(h, spacing) > 4_000 {
        return Err("flag: too long for its height; keep the sides within 20 to 1".into());
    }
    let v = Vector::new;
    let corners = [v(0.0, 0.0, 0.0), v(w, 0.0, 0.0), v(0.0, h, 0.0), v(w, h, 0.0)];
    let mut c = Cloth::new(corners, spacing, Fabric { damp: 0.995, ..fabric });
    for j in 0..c.nv {
        c.w[j * c.nu] = 0.0;
    }
    let (nu, nv) = (c.nu, c.nv);
    let dt = FRAME / SUB as f32;
    // whole key intervals, so the loop ends on a key
    let period = 2 * (seconds * 30.0).round() as usize;
    let tau = std::f32::consts::TAU;
    let warm = ((3.0 / seconds).ceil() as usize + 1) * period;
    let mut force = vec![Vector::ZERO; c.x.len()];
    let mut frames: Vec<Vec<Vector>> = Vec::new();
    let gap = (c.step * 0.3).max(fabric.thick * 3.0);
    // heavy cloth is slower to move
    let light = (0.0014 / fabric.thick).sqrt().clamp(0.6, 1.4);
    for frame in 0..=warm + period {
        if frame >= warm && (frame - warm) % 2 == 0 {
            frames.push(c.x.clone());
        }
        let phase = tau * (frame % period) as f32 / period as f32;
        force.iter_mut().for_each(|f| *f = Vector::ZERO);
        for t in &c.tris {
            let p = t.map(|i| c.x[i as usize]);
            let cross = (p[1] - p[0]).cross(p[2] - p[0]);
            let area = cross.length() * 0.5;
            let n = cross.normalize_or_zero();
            let mid = (p[0] + p[1] + p[2]) / 3.0;
            let beats = (seconds * 1.4).round().max(1.0);
            let air = Vector::new(
                1.0,
                0.08 * (phase * beats + mid.x * 3.0).sin(),
                0.35 * (phase * beats - mid.x * 5.0 / w.max(0.3) + mid.y * 1.5).sin()
                    + 0.18 * (phase * (beats * 2.0) - mid.x * 9.0 / w.max(0.3) - mid.y * 5.0 / h.max(0.2)).sin(),
            ) * wind;
            let vel = t.iter().map(|&i| c.x[i as usize] - c.prev[i as usize]).sum::<Vector>() / (3.0 * dt);
            let rel = air - vel;
            // pressure on the face plus a light drag along the wind
            let push = n * (n.dot(rel) * rel.length() * 1.4) + rel * (rel.length() * 0.3);
            // an acceleration, shared among the corners by area
            for &i in t {
                force[i as usize] += push * (light * area / (c.step * c.step * 3.0));
            }
        }
        for sub in 0..SUB {
            c.predict(dt, Some(&force));
            c.stretch(sub % 2 == 0);
            c.unbend(sub % 2 == 1);
            c.stretch(sub % 2 == 1);
            c.stretch(sub % 2 == 0);
            c.stretch(sub % 2 == 1);
            if sub % 4 == 3 {
                c.apart(gap);
            }
        }
    }
    // share the small mismatch over the loop so the last key is the first one
    let drift: Vec<Vector> = frames[frames.len() - 1].iter().zip(&frames[0]).map(|(a, b)| *a - *b).collect();
    let n = frames.len();
    for (k, f) in frames.iter_mut().enumerate() {
        let t = k as f32 / (n - 1) as f32;
        for (p, g) in f.iter_mut().zip(&drift) {
            *p -= *g * t;
        }
    }
    let first = frames[0].clone();
    frames[n - 1] = first;

    let fine = Fine::new(w, h, (c.step / 2.5).max(0.008));
    let flat: Vec<Vector> = fine.flat().iter().map(|&[x, y]| v(x, y, 0.0)).collect();
    let mut still = fine.at(&c, &frames[n - 1]);
    let held: Vec<f32> = fine.flat().iter().map(|&[x, _]| if x == 0.0 { 0.0 } else { 1.0 }).collect();
    for _ in 0..6 {
        fine.relax(&mut still, &held, 0.6);
        fine.relax(&mut still, &held, -0.55);
    }
    let last = fine.sheet(still, fabric.thick);
    let rest = fine.sheet(flat, fabric.thick);

    let (bx, by) = ((nu - 1).min(16), (nv - 1).min(9));
    let bone = |a: usize, b: usize| (w * a as f32 / bx as f32, h * b as f32 / by as f32);
    let bones: Vec<Vector> = (0..=by).flat_map(|b| (0..=bx).map(move |a| bone(a, b))).map(|(x, y)| v(x, y, 0.0)).collect();
    let cell = |x: f32, n: usize| {
        let a = (x.max(0.0) as usize).min(n - 1);
        (a, (x - a as f32).clamp(0.0, 1.0))
    };
    let weights = rest
        .flat
        .iter()
        .map(|&[x, y]| {
            let ((a, s), (b, t)) = (cell(x / w * bx as f32, bx), cell(y / h * by as f32, by));
            let id = |a: usize, b: usize| (b * (bx + 1) + a) as u16;
            (
                [id(a, b), id(a + 1, b), id(a, b + 1), id(a + 1, b + 1)],
                [(1.0 - s) * (1.0 - t), s * (1.0 - t), (1.0 - s) * t, s * t],
            )
        })
        .collect();
    let (du, dv) = ((nu - 1) as f32 / w, (nv - 1) as f32 / h);
    let mut keys = Vec::new();
    for b in 0..=by {
        for a in 0..=bx {
            let (x, y) = bone(a, b);
            let (s, t) = (x * du, y * dv);
            let poses = frames
                .iter()
                .map(|f| {
                    let at = |s: f32, t: f32| {
                        surface(f, nu, nv, s.clamp(0.0, (nu - 1) as f32), t.clamp(0.0, (nv - 1) as f32))
                    };
                    let u = (at(s + 0.5, t) - at(s - 0.5, t)).try_normalize().unwrap_or(Vector::X);
                    let up = at(s, t + 0.5) - at(s, t - 0.5);
                    let n = u.cross(up).try_normalize().unwrap_or(Vector::Z);
                    let turn = Rotation::from_mat3(&rapier3d::math::Matrix::from_cols(u, n.cross(u), n));
                    Pose { at: at(s, t), turn }
                })
                .collect();
            keys.push(poses);
        }
    }
    Ok(Flag { rest, bones, weights, keys, last })
}
