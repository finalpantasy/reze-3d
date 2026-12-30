//! Trees. A skeleton of curved branches gets its thickness from the pipe rule (the areas of the
//! branches above add up in the branch below), then one skin: where a branch leaves, the skin of
//! the parent is opened and the branch grows out of that opening, so no tube runs through another.

use std::collections::HashMap;

use glam::{DQuat, DVec3, IVec3};
use rayon::prelude::*;
use reze_types::{MeshData, RezeError, RezeResult};
use serde::{Deserialize, Serialize};

use crate::plants::{arc, shade, Frond, Sheet};
use crate::Rng;

const TAU: f64 = std::f64::consts::TAU;
/// Areas add up a little more than exactly, as measured on real trees.
const PIPE: f64 = 2.3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TreeKind {
    Broadleaf,
    Conifer,
    Palm,
    Bush,
    Dead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TreePart {
    Wood,
    Leaves,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TreeRecipe {
    pub tree: TreeKind,
    pub height: f64,
    #[serde(default)]
    pub seed: u64,
    /// Wood and leaves together; 0 picks a game-sized number.
    #[serde(default)]
    pub triangles: u32,
    pub part: TreePart,
}

/// A smooth curve measured by its length.
struct Curve {
    s: Vec<f64>,
    p: Vec<DVec3>,
    m: Vec<DVec3>,
}
impl Curve {
    fn new(p: Vec<DVec3>) -> Curve {
        let mut s = vec![0.0];
        for w in p.windows(2) {
            s.push(s[s.len() - 1] + (w[1] - w[0]).length().max(1e-9));
        }
        let n = p.len();
        let m = (0..n)
            .map(|i| {
                let (a, b) = (i.saturating_sub(1), (i + 1).min(n - 1));
                (p[b] - p[a]) / (s[b] - s[a])
            })
            .collect();
        Curve { s, p, m }
    }
    fn len(&self) -> f64 {
        self.s[self.s.len() - 1]
    }
    fn at(&self, s: f64) -> (DVec3, DVec3) {
        let i = self.s.partition_point(|x| *x <= s).clamp(1, self.s.len() - 1) - 1;
        let l = self.s[i + 1] - self.s[i];
        let t = ((s - self.s[i]) / l).clamp(0.0, 1.0);
        let (t2, t3) = (t * t, t * t * t);
        let (a, b, c, d) = (self.p[i], self.p[i + 1], self.m[i] * l, self.m[i + 1] * l);
        let p = a * (2.0 * t3 - 3.0 * t2 + 1.0) + b * (3.0 * t2 - 2.0 * t3) + c * (t3 - 2.0 * t2 + t) + d * (t3 - t2);
        let v = a * (6.0 * t2 - 6.0 * t) + b * (6.0 * t - 6.0 * t2) + c * (3.0 * t2 - 4.0 * t + 1.0) + d * (3.0 * t2 - 2.0 * t);
        (p, v.normalize_or(DVec3::Y))
    }
}

struct Branch {
    path: Vec<DVec3>,
    parent: Option<usize>,
    /// Where on the parent, as a share of its length.
    at: f64,
    level: usize,
    leafy: bool,
}

struct Plan {
    branches: Vec<Branch>,
    trunk: f64,
    /// Thickness of a loose tip compared to the rule, and the least radius.
    tip: f64,
    least: f64,
}

fn turned(dir: DVec3, angle: f64, around: f64) -> DVec3 {
    let side = if dir.y.abs() > 0.999 { DVec3::X } else { dir.cross(DVec3::Y).normalize() };
    let side = DQuat::from_axis_angle(dir, around) * side;
    DQuat::from_axis_angle(side, angle) * dir
}

/// A wandering path; `pull` bends it a little more at each step.
fn wander(from: DVec3, dir: DVec3, long: f64, steps: usize, shake: f64, pull: DVec3, r: &mut Rng) -> Vec<DVec3> {
    let mut p = from;
    let mut d = dir.normalize_or(DVec3::Y);
    let mut out = vec![p];
    for _ in 0..steps {
        let k = DVec3::new(r.range(-1., 1.), r.range(-1., 1.), r.range(-1., 1.));
        d = (d + (k * shake + pull) / (steps as f64).sqrt()).normalize_or(d);
        p += d * long / steps as f64;
        out.push(p);
    }
    out
}

fn plan(t: &TreeRecipe, q: f64) -> Plan {
    let h = t.height;
    let mut r = Rng::new(t.seed.wrapping_mul(31).wrapping_add(t.tree as u64));
    let mut b: Vec<Branch> = Vec::new();
    let count = |x: f64| x.round().max(1.0) as usize;
    // children along a branch: (count, first share, last share, angle low, angle high, length by share, pull)
    struct Kids<'a> {
        n: usize,
        from: f64,
        to: f64,
        angle: (f64, f64),
        long: &'a dyn Fn(f64) -> f64,
        pull: DVec3,
        shake: f64,
        flat: bool,
        leafy: bool,
        steps: usize,
    }
    fn sprout(b: &mut Vec<Branch>, parent: usize, k: &Kids, r: &mut Rng) {
        let path = Curve::new(b[parent].path.clone());
        let level = b[parent].level + 1;
        let start = r.range(0.0, TAU);
        for i in 0..k.n {
            let u = (i as f64 + r.range(0.25, 0.75)) / k.n as f64;
            let at = k.from + (k.to - k.from) * u;
            let (p, d) = path.at(at * path.len());
            let around = if k.flat {
                // left and right of the branch
                (if i % 2 == 0 { 0.0 } else { TAU * 0.5 }) + TAU * 0.25 + r.range(-0.45, 0.45)
            } else {
                start + i as f64 * 2.399963 + r.range(-0.3, 0.3)
            };
            let angle = k.angle.0 + (k.angle.1 - k.angle.0) * u + r.range(-0.12, 0.12);
            let long = (k.long)(at) * r.range(0.82, 1.12);
            let path = wander(p, turned(d, angle, around), long, k.steps, k.shake, k.pull, r);
            b.push(Branch { path, parent: Some(parent), at, level, leafy: k.leafy });
        }
    }
    let up = DVec3::Y;
    match t.tree {
        TreeKind::Broadleaf | TreeKind::Dead => {
            let dead = t.tree == TreeKind::Dead;
            let shake = if dead { 0.32 } else { 0.2 };
            let path = wander(DVec3::ZERO, up, h * if dead { 0.8 } else { 0.68 }, 12, shake * 0.7, up * 0.12, &mut r);
            b.push(Branch { path, parent: None, at: 0.0, level: 0, leafy: false });
            let crown = |at: f64| h * (0.45 - if dead { 0.26 } else { 0.12 } * ((at - 0.35) / 0.65).clamp(0.0, 1.0).powf(1.5));
            let n = count(12.0 * q.clamp(0.25, 1.2));
            sprout(&mut b, 0, &Kids { n, from: 0.32, to: 0.99, angle: (1.25, 0.5), long: &crown, pull: up * 0.16, shake, flat: false, leafy: true, steps: 9 }, &mut r);
            let first = 1..b.len();
            for i in first.clone() {
                let l = Curve::new(b[i].path.clone()).len();
                let n = count(6.5 * q.clamp(0.15, 1.35) * (l / (0.4 * h)).sqrt());
                sprout(&mut b, i, &Kids { n, from: 0.22, to: 0.98, angle: (0.95, 0.65), long: &|at| l * (0.52 - 0.26 * at), pull: up * 0.14, shake: shake * 1.2, flat: false, leafy: true, steps: 5 }, &mut r);
            }
            if q > 0.75 {
                for i in first.end..b.len() {
                    let l = Curve::new(b[i].path.clone()).len();
                    let n = count(3.2 * (q - 0.35));
                    sprout(&mut b, i, &Kids { n, from: 0.25, to: 0.95, angle: (0.9, 0.7), long: &|at| l * (0.55 - 0.25 * at), pull: up * 0.1, shake: shake * 1.4, flat: false, leafy: true, steps: 3 }, &mut r);
                }
            }
            Plan { branches: b, trunk: h * if dead { 0.03 } else { 0.034 }, tip: if dead { 1.5 } else { 1.0 }, least: h * 0.0009 }
        }
        TreeKind::Conifer => {
            let path = wander(DVec3::ZERO, up, h * 0.985, 12, 0.015, up * 0.1, &mut r);
            b.push(Branch { path, parent: None, at: 0.0, level: 0, leafy: true });
            let cone = |at: f64| h * (0.022 + 0.235 * ((1.0 - at) / 0.88).powf(0.85) * (0.55 + 0.45 * ((at - 0.08) / 0.14).clamp(0.0, 1.0)));
            let n = count(84.0 * q.clamp(0.1, 1.6));
            sprout(&mut b, 0, &Kids { n, from: 0.1, to: 0.975, angle: (1.78, 0.85), long: &cone, pull: up * 0.09, shake: 0.05, flat: false, leafy: true, steps: 6 }, &mut r);
            if q > 1.1 {
                for i in 1..b.len() {
                    let l = Curve::new(b[i].path.clone()).len();
                    if l < h * 0.06 {
                        continue;
                    }
                    let n = count(4.0 * q.min(2.5) * (l / (0.2 * h)));
                    sprout(&mut b, i, &Kids { n, from: 0.25, to: 0.92, angle: (0.95, 0.75), long: &|at| l * (0.42 - 0.24 * at), pull: up * 0.05, shake: 0.08, flat: true, leafy: true, steps: 3 }, &mut r);
                }
            }
            Plan { branches: b, trunk: h * 0.0175, tip: 1.0, least: h * 0.0007 }
        }
        TreeKind::Palm => {
            let a = r.range(0.0, TAU);
            let lean = DVec3::new(a.cos(), 0.0, a.sin()) * r.range(0.1, 0.3);
            let path = wander(DVec3::ZERO, up + lean, h * 0.8, 12, 0.03, up * 0.09, &mut r);
            b.push(Branch { path, parent: None, at: 0.0, level: 0, leafy: false });
            Plan { branches: b, trunk: h * 0.0165, tip: 1.0, least: h * 0.0117 }
        }
        TreeKind::Bush => {
            let n = count(9.0 * q.clamp(0.25, 1.4));
            for i in 0..n {
                let a = i as f64 * 2.399963 + r.range(-0.2, 0.2);
                let out = DVec3::new(a.cos(), 0.0, a.sin());
                let far = ((i as f64 + 0.5) / n as f64).sqrt();
                let path = wander(out * h * 0.2 * far, up + out * far * 1.0, h * r.range(0.8, 1.0), 8, 0.16, up * 0.1, &mut r);
                b.push(Branch { path, parent: None, at: 0.0, level: 0, leafy: true });
            }
            for i in 0..n {
                let l = Curve::new(b[i].path.clone()).len();
                let n = count(6.0 * q.clamp(0.2, 1.5));
                sprout(&mut b, i, &Kids { n, from: 0.2, to: 0.97, angle: (0.95, 0.6), long: &|at| l * (0.55 - 0.3 * at), pull: up * 0.12, shake: 0.2, flat: false, leafy: true, steps: 5 }, &mut r);
            }
            Plan { branches: b, trunk: h * 0.016, tip: 1.0, least: h * 0.0014 }
        }
    }
}

/// A finished branch, in place.
struct Grown {
    path: Curve,
    /// Radius at even steps along the path.
    radius: Vec<f64>,
    sides: usize,
    rings: Vec<Ring>,
    parent: Option<usize>,
    level: usize,
    leafy: bool,
    alive: bool,
    door: Option<Door>,
    /// Where its own skin starts.
    start: f64,
    wind: (f64, f64),
}
#[derive(Clone, Copy)]
struct Ring {
    s: f64,
    r: f64,
    c: DVec3,
    t: DVec3,
    x: DVec3,
}
/// The opening in the parent's skin.
#[derive(Clone, Copy)]
struct Door {
    row: usize,
    rows: usize,
    column: usize,
    columns: usize,
}

impl Grown {
    fn thick(&self, s: f64) -> f64 {
        let x = (s / self.path.len()).clamp(0.0, 1.0) * (self.radius.len() - 1) as f64;
        let i = (x as usize).min(self.radius.len() - 2);
        self.radius[i] + (self.radius[i + 1] - self.radius[i]) * (x - i as f64)
    }
    fn wind_at(&self, s: f64) -> f64 {
        self.wind.0 + self.wind.1 * (s / self.path.len()).clamp(0.0, 1.0).powf(1.6)
    }
}

const STEPS: usize = 24;

/// Rows and columns around an opening, counterclockwise seen from outside.
fn around(d: &Door, sides: usize) -> Vec<(usize, usize)> {
    let at = |row: usize, col: usize| (d.row + row, (d.column + col) % sides);
    let mut rim: Vec<_> = (0..d.columns).map(|c| at(0, c)).collect();
    rim.extend((0..d.rows).map(|r| at(r, d.columns)));
    rim.extend((1..=d.columns).rev().map(|c| at(d.rows, c)));
    rim.extend((1..=d.rows).rev().map(|r| at(r, 0)));
    rim
}

fn rim(up: &Grown, d: &Door) -> Vec<DVec3> {
    around(d, up.sides)
        .into_iter()
        .map(|(row, col)| {
            let r = up.rings[row];
            let a = TAU * col as f64 / up.sides as f64;
            r.c + (r.x * a.cos() + r.t.cross(r.x) * a.sin()) * r.r
        })
        .collect()
}

/// The direction of the first corner that twists the first ring least against the opening.
fn line_up(rim: &[DVec3], from: DVec3, t: DVec3) -> DVec3 {
    let x = t.any_orthonormal_vector();
    let y = t.cross(x);
    let (mut c, mut s) = (0.0, 0.0);
    for (j, p) in rim.iter().enumerate() {
        let q = *p - from;
        let a = q.dot(y).atan2(q.dot(x)) - TAU * j as f64 / rim.len() as f64;
        c += a.cos();
        s += a.sin();
    }
    let a = s.atan2(c);
    x * a.cos() + y * a.sin()
}

fn grow(t: &TreeRecipe, q: f64) -> Vec<Grown> {
    let p = plan(t, q);
    let n = p.branches.len();
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, b) in p.branches.iter().enumerate() {
        if let Some(k) = b.parent {
            kids[k].push(i);
        }
    }
    let curves: Vec<Curve> = p.branches.iter().map(|b| Curve::new(b.path.clone())).collect();
    // from the tips down: area of everything above
    let mut area: Vec<Vec<f64>> = vec![Vec::new(); n];
    for i in (0..n).rev() {
        kids[i].sort_by(|a, b| p.branches[*a].at.total_cmp(&p.branches[*b].at).then(a.cmp(b)));
        let long = curves[i].len() / t.height * 30.0;
        area[i] = (0..=STEPS)
            .map(|k| {
                let u = k as f64 / STEPS as f64;
                let above: f64 = kids[i].iter().filter(|c| p.branches[**c].at >= u).map(|c| area[*c][0]).sum();
                p.tip + long * (1.0 - u) + above
            })
            .collect();
    }
    let biggest = p.branches.iter().zip(&area).filter(|(b, _)| b.parent.is_none()).map(|(_, a)| a[0]).fold(0.0, f64::max);
    let to_radius = |a: f64| (a / biggest).powf(1.0 / PIPE) * p.trunk;
    let sides = |r: f64, has_kids: bool| {
        let x = (r / p.trunk).powf(0.7) * if t.tree == TreeKind::Conifer { 10.0 } else { 12.0 } * q.clamp(0.5, 1.6).sqrt();
        (x.round() as usize).clamp(if has_kids { 4 } else { 3 }, 28)
    };
    let mut out: Vec<Grown> = Vec::with_capacity(n);
    let mut grid = Crowd::new(t.height * 0.03);
    // where each branch goes: the move of its parent, then its own
    let mut moved: Vec<(DQuat, DVec3)> = vec![(DQuat::IDENTITY, DVec3::ZERO); n];
    // place on the parent, once spread out so that openings never meet: (middle, half length)
    let mut spot: Vec<Option<(f64, f64)>> = vec![None; n];
    for i in 0..n {
        let b = &p.branches[i];
        let mut g = Grown {
            path: Curve { s: vec![], p: vec![], m: vec![] },
            radius: area[i].iter().map(|a| to_radius(*a).max(p.least)).collect(),
            sides: 3,
            rings: Vec::new(),
            parent: b.parent,
            level: b.level,
            leafy: b.leafy,
            alive: true,
            door: None,
            start: 0.0,
            wind: (0.0, if b.level == 0 { 0.3 } else { 0.22 }),
        };
        g.sides = sides(g.radius[0], !kids[i].is_empty());
        if b.parent.is_none() {
            g.sides = g.sides.max(5);
        }
        if let Some(k) = b.parent {
            let up: &Grown = &out[k];
            let Some((s, _)) = spot[i].filter(|_| up.alive) else {
                g.alive = false;
                g.path = Curve::new(b.path.clone());
                out.push(g);
                continue;
            };
            // never thicker than the branch it leaves
            let most = up.thick(s) * 0.72;
            let shrink = (most / g.radius[0]).min(1.0);
            g.radius.iter_mut().for_each(|r| *r = (*r * shrink).max(p.least.min(most)));
            let ring = up
                .rings
                .iter()
                .min_by(|a, b| (a.s - s).abs().total_cmp(&(b.s - s).abs()))
                .copied()
                .unwrap();
            let (c, axis) = up.path.at(s);
            let x = ring.x.reject_from_normalized(axis).normalize_or(axis.any_orthonormal_vector());
            let y = axis.cross(x);
            // turn it so that it leaves through whole columns of the skin
            let (turn, _) = moved[k];
            let lead = turn * (b.path[1] - b.path[0]);
            let around = lead.dot(y).atan2(lead.dot(x));
            let column = TAU / up.sides as f64;
            let half = (g.radius[0] * 1.2 / up.thick(s)).min(0.97).asin();
            let columns = ((2.0 * half / column).round() as usize).clamp(1, (up.sides / 2).max(1));
            let first = (around / column - columns as f64 * 0.5).round();
            let mid = (first + columns as f64 * 0.5) * column;
            let snap = DQuat::from_axis_angle(axis, mid - around);
            let turn = snap * turn;
            let out_dir = x * mid.cos() + y * mid.sin();
            let from = c + out_dir * up.thick(s) * 0.96;
            moved[i] = (turn, from - turn * b.path[0]);
            // the opening's rows are already rings of the parent
            let (_, reach) = spot[i].unwrap();
            let row = up.rings.iter().position(|r| (r.s - (s - reach)).abs() < 1e-9);
            let last = up.rings.iter().position(|r| (r.s - (s + reach)).abs() < 1e-9);
            if let (Some(row), Some(last)) = (row, last) {
                g.door = Some(Door {
                    row,
                    rows: last - row,
                    column: first.rem_euclid(up.sides as f64) as usize % up.sides,
                    columns,
                });
            } else {
                g.alive = false;
            }
            g.wind.0 = up.wind_at(s);
            g.path = Curve::new(b.path.iter().map(|p| turn * *p + moved[i].1).collect());
            let slant = g.path.m[0].normalize_or(axis).dot(axis).abs().min(0.9);
            let sin = (1.0 - slant * slant).sqrt();
            g.start = g.radius[0] * (slant + 0.5) / sin;
            if g.start > g.path.len() * 0.4 {
                g.alive = false;
            }
        } else {
            g.path = Curve::new(b.path.clone());
        }
        if g.alive {
            g.alive = grid.claim(&g, i);
        }
        if g.alive {
            // spread the openings for the next branches along this one
            let long = g.path.len();
            let mut free = if b.parent.is_none() { g.radius[0] * 3.6 } else { g.start + g.radius[0] * 0.6 };
            let mut rows = Vec::new();
            for &c in &kids[i] {
                let mut s = p.branches[c].at * long;
                let kid = |s: f64| to_radius(area[c][0]).max(p.least).min(g.thick(s) * 0.72);
                let d = (p.branches[c].path[1] - p.branches[c].path[0]).normalize_or(DVec3::Y);
                let slant = (moved[i].0 * d).dot(g.path.at(s).1).abs().min(0.85);
                let reach = kid(s) * 1.12 / (1.0 - slant * slant).sqrt();
                s = s.max(free + reach);
                if s + reach > long * 0.985 {
                    continue;
                }
                spot[c] = Some((s, reach));
                free = s + reach * 1.12;
                // thick ones get a middle row, for a rounder opening
                let two = 2.0 * (kid(s) * 1.2 / g.thick(s)).min(0.97).asin() * g.sides as f64 / TAU > 1.5;
                rows.extend([s - reach, s + reach]);
                if two {
                    rows.push(s);
                }
            }
            if b.parent.is_none() {
                rows.extend([0.0, 0.7, 1.8, 3.4].map(|k| k * g.radius[0]));
            } else {
                rows.push(g.start);
            }
            rows.push(long * 0.985 - g.radius[STEPS] * 0.5);
            rows.sort_by(f64::total_cmp);
            // more rings where the gaps are long; bends need them
            let wish = long / (match b.level { 0 => 9.0, 1 => 5.0, 2 => 3.0, _ => 2.0 } * q.clamp(0.35, 1.6));
            let mut all: Vec<f64> = Vec::new();
            for s in rows {
                if let Some(&l) = all.last() {
                    let parts = ((s - l) / wish).ceil().max(1.0) as usize;
                    all.extend((1..parts).map(|k| l + (s - l) * k as f64 / parts as f64));
                }
                if all.last().is_none_or(|l| s > l + 1e-7) {
                    all.push(s);
                }
            }
            let mut x = g.path.at(all[0]).1.any_orthonormal_vector();
            if let (Some(k), Some(d)) = (b.parent, g.door) {
                x = line_up(&rim(&out[k], &d), g.path.p[0], g.path.at(all[0]).1);
            }
            for s in all {
                let (c, t) = g.path.at(s);
                x = x.reject_from_normalized(t).normalize_or(t.any_orthonormal_vector());
                g.rings.push(Ring { s, r: g.thick(s), c, t, x });
            }
        }
        out.push(g);
    }
    out
}

/// Remembers where wood already is.
struct Crowd {
    cell: f64,
    map: HashMap<IVec3, Vec<(usize, f64, DVec3, DVec3, f64)>>,
}
impl Crowd {
    fn new(cell: f64) -> Crowd {
        Crowd { cell, map: HashMap::new() }
    }
    fn cells(&self, a: DVec3, b: DVec3, r: f64) -> impl Iterator<Item = IVec3> {
        let lo = ((a.min(b) - r) / self.cell).floor().as_ivec3();
        let hi = ((a.max(b) + r) / self.cell).floor().as_ivec3();
        (lo.z..=hi.z).flat_map(move |z| (lo.y..=hi.y).flat_map(move |y| (lo.x..=hi.x).map(move |x| IVec3::new(x, y, z))))
    }
    /// Takes the room for a branch, or says no when other wood is there.
    fn claim(&mut self, g: &Grown, me: usize) -> bool {
        let long = g.path.len();
        let n = ((long / (self.cell * 0.7)).ceil() as usize).clamp(6, 200);
        let bits: Vec<_> = (0..n)
            .map(|k| {
                let (a, b) = (long * k as f64 / n as f64, long * (k + 1) as f64 / n as f64);
                (a, g.path.at(a).0, g.path.at(b).0, g.thick(a))
            })
            .collect();
        for &(s, a, b, r) in &bits {
            for c in self.cells(a, b, r) {
                for &(who, _, p, q, w) in self.map.get(&c).into_iter().flatten() {
                    // the first stretch of a branch belongs to its parent's skin
                    if Some(who) == g.parent && s < g.start + 2.5 * r {
                        continue;
                    }
                    if between(a, b, p, q) < (r + w) * 1.1 {
                        return false;
                    }
                }
            }
        }
        for (s, a, b, r) in bits {
            for c in self.cells(a, b, r) {
                self.map.entry(c).or_default().push((me, s, a, b, r));
            }
        }
        true
    }
}

/// Distance between two pieces of line.
fn between(a: DVec3, b: DVec3, c: DVec3, d: DVec3) -> f64 {
    let (u, v, w) = (b - a, d - c, a - c);
    let (uu, uv, vv) = (u.dot(u).max(1e-18), u.dot(v), v.dot(v).max(1e-18));
    let (uw, vw) = (u.dot(w), v.dot(w));
    let det = uu * vv - uv * uv;
    let mut s = if det > 1e-12 * uu * vv { ((uv * vw - vv * uw) / det).clamp(0.0, 1.0) } else { 0.0 };
    let t = ((uv * s + vw) / vv).clamp(0.0, 1.0);
    s = ((uv * t - uw) / uu).clamp(0.0, 1.0);
    (a + u * s - c - v * t).length()
}

/// Points once, texture coordinates per corner.
#[derive(Default)]
struct Bark {
    p: Vec<DVec3>,
    wind: Vec<f64>,
    tris: Vec<[(u32, [f32; 2]); 3]>,
}
impl Bark {
    fn point(&mut self, p: DVec3, wind: f64) -> u32 {
        self.p.push(p);
        self.wind.push(wind);
        self.p.len() as u32 - 1
    }
    /// Joins two loops that may have different numbers of points.
    fn strip(&mut self, a: &[u32], b: &[u32], va: f64, vb: f64, wide: f64) {
        let (n, m) = (a.len(), b.len());
        let ca = |i: usize| (a[i % n], [(i as f64 / n as f64 * wide) as f32, va as f32]);
        let cb = |i: usize| (b[i % m], [(i as f64 / m as f64 * wide) as f32, vb as f32]);
        if n == m {
            for i in 0..n {
                // the shorter way across
                let d = |x: u32, y: u32| (self.p[x as usize] - self.p[y as usize]).length_squared();
                if d(a[i], b[(i + 1) % n]) <= d(a[(i + 1) % n], b[i]) {
                    self.tris.push([ca(i), ca(i + 1), cb(i + 1)]);
                    self.tris.push([ca(i), cb(i + 1), cb(i)]);
                } else {
                    self.tris.push([ca(i), ca(i + 1), cb(i)]);
                    self.tris.push([ca(i + 1), cb(i + 1), cb(i)]);
                }
            }
            return;
        }
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if j == m || (i < n && (i + 1) * m <= (j + 1) * n) {
                self.tris.push([ca(i), ca(i + 1), cb(j)]);
                i += 1;
            } else {
                self.tris.push([ca(i), cb(j + 1), cb(j)]);
                j += 1;
            }
        }
    }
    fn finish(self) -> MeshData {
        let mut normal = vec![DVec3::ZERO; self.p.len()];
        for t in &self.tris {
            let p = t.map(|c| self.p[c.0 as usize]);
            let n = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
            for k in 0..3 {
                let (u, v) = (p[(k + 1) % 3] - p[k], p[(k + 2) % 3] - p[k]);
                normal[t[k].0 as usize] += n * u.angle_between(v);
            }
        }
        let mut m = MeshData { closed: true, ..Default::default() };
        let mut seen: HashMap<(u32, [u32; 2]), u32> = HashMap::with_capacity(self.p.len() * 5 / 4);
        for t in &self.tris {
            m.indices.push(t.map(|(i, uv)| {
                *seen.entry((i, uv.map(f32::to_bits))).or_insert_with(|| {
                    m.positions.push(self.p[i as usize].as_vec3().to_array());
                    m.normals.push(normal[i as usize].normalize_or(DVec3::Y).as_vec3().to_array());
                    m.uvs.push(uv);
                    m.colors.push([1.0, 1.0, 1.0, self.wind[i as usize].clamp(0.0, 1.0) as f32]);
                    m.positions.len() as u32 - 1
                })
            }));
        }
        m.mat_slots = vec![0; m.indices.len()];
        m
    }
}

fn wood(t: &TreeRecipe, g: &[Grown]) -> Bark {
    let mut bark = Bark::default();
    let mut doors: Vec<Vec<usize>> = vec![Vec::new(); g.len()];
    for (i, b) in g.iter().enumerate() {
        if let (true, Some(k)) = (b.alive, b.parent) {
            doors[k].push(i);
        }
    }
    let mut loops: Vec<Vec<Vec<u32>>> = Vec::with_capacity(g.len());
    for (i, b) in g.iter().enumerate() {
        if !b.alive {
            loops.push(Vec::new());
            continue;
        }
        let root = b.parent.is_none();
        let r0 = b.radius[0];
        let wide = (TAU * r0).round().max(1.0);
        let mut entry = None;
        if let (Some(k), Some(d)) = (b.parent, b.door) {
            let up = &loops[k];
            let rim: Vec<u32> = around(&d, g[k].sides).into_iter().map(|(r, c)| up[r][c]).collect();
            let first = b.rings[0];
            let m = rim.len() as f64;
            let (x0, y0) = (first.x, first.t.cross(first.x));
            let ring = |bark: &mut Bark, blend: f64| -> Vec<u32> {
                let r = first.r * 1.06;
                rim.iter()
                    .enumerate()
                    .map(|(j, v)| {
                        let a = TAU * j as f64 / m;
                        let end = first.c + (x0 * a.cos() + y0 * a.sin()) * r;
                        if blend >= 1.0 {
                            return bark.point(end, b.wind.0);
                        }
                        // leaves along the parent's skin, arrives along the branch
                        let from = bark.p[*v as usize];
                        let knee = end - first.t * (end - from).dot(first.t) * 0.75;
                        let p = from * (1.0 - blend).powi(2) + knee * 2.0 * blend * (1.0 - blend) + end * blend * blend;
                        bark.point(p, b.wind.0)
                    })
                    .collect()
            };
            let step = b.start / (TAU * r0) * wide;
            let mut last = rim.clone();
            if r0 > 0.12 * g[0].radius[0] {
                let mid = ring(&mut bark, 0.45);
                bark.strip(&last, &mid, -step, -step * 0.5, wide);
                last = mid;
            }
            let end = ring(&mut bark, 1.0);
            bark.strip(&last, &end, -step * 0.5, 0.0, wide);
            entry = Some(end);
        }
        let mut rows: Vec<Vec<u32>> = Vec::with_capacity(b.rings.len());
        let mut v = 0.0;
        let mut first_shift_v = 0.0;
        let flare = |s: f64, a: f64| {
            if !root || matches!(t.tree, TreeKind::Bush) {
                return 1.0;
            }
            let k = if t.tree == TreeKind::Palm { 0.35 } else { 0.7 };
            1.0 + k * (-s / (1.3 * r0)).exp() * (1.0 + 0.35 * (a * 4.0 + 1.0).sin())
        };
        for (k, ring) in b.rings.iter().enumerate() {
            if k == 0 && entry.as_ref().is_some_and(|e| e.len() == b.sides) {
                rows.push(entry.take().unwrap());
                continue;
            }
            let y = ring.t.cross(ring.x);
            let mut bump = 1.0;
            if t.tree == TreeKind::Palm && k > 2 {
                bump = if k % 2 == 0 { 1.09 } else { 0.96 };
            }
            let row: Vec<u32> = (0..b.sides)
                .map(|j| {
                    let a = TAU * j as f64 / b.sides as f64;
                    let r = ring.r * flare(ring.s, a) * bump;
                    bark.point(ring.c + (ring.x * a.cos() + y * a.sin()) * r, b.wind_at(ring.s))
                })
                .collect();
            if k == 0 {
                if let Some(e) = entry.take() {
                    // same place, other number of sides: step a little further along
                    let ahead = (b.rings.get(1).map_or(ring.s + r0, |n| n.s) - ring.s).min(r0) * 0.5;
                    for i in &row {
                        bark.p[*i as usize] += ring.t * ahead;
                    }
                    first_shift_v = ahead / (TAU * r0) * wide;
                    bark.strip(&e, &row, 0.0, first_shift_v, wide);
                }
            }
            rows.push(row);
        }
        for k in 0..rows.len().saturating_sub(1) {
            // The entry strip ends at the advanced first row; keep this V
            // on its outgoing edge without shifting any later row's phase.
            let v_here = if k == 0 { first_shift_v } else { v };
            let next = v + (b.rings[k + 1].s - b.rings[k].s) / (TAU * b.rings[k].r) * wide;
            let n = b.sides;
            let holes: Vec<Door> = doors[i]
                .iter()
                .filter_map(|c| g[*c].door)
                .filter(|d| (d.row..d.row + d.rows).contains(&k))
                .collect();
            if holes.is_empty() {
                bark.strip(&rows[k], &rows[k + 1], v_here, next, wide);
            } else {
                for j in 0..n {
                    if holes.iter().any(|d| (j + n - d.column) % n < d.columns) {
                        continue;
                    }
                    let (l, r) = (j as f64 / n as f64 * wide, (j + 1) as f64 / n as f64 * wide);
                    let c = |row: usize, j: usize, u: f64, v: f64| (rows[row][j % n], [u as f32, v as f32]);
                    bark.tris.push([c(k, j, l, v_here), c(k, j + 1, r, v_here), c(k + 1, j + 1, r, next)]);
                    bark.tris.push([c(k, j, l, v_here), c(k + 1, j + 1, r, next), c(k + 1, j, l, next)]);
                }
            }
            v = next;
        }
        // the end, and the foot of a trunk
        let long = b.path.len();
        let tip = bark.point(b.path.at(long).0, b.wind_at(long));
        let last = rows[rows.len() - 1].clone();
        for j in 0..b.sides {
            let u = |j: usize| [(j as f64 / b.sides as f64 * wide) as f32, v as f32];
            bark.tris.push([
                (last[j], u(j)),
                (last[(j + 1) % b.sides], u(j + 1)),
                (tip, [((j as f64 + 0.5) / b.sides as f64 * wide) as f32, v as f32 + 0.2]),
            ]);
        }
        if root {
            let mid = bark.point(b.rings[0].c, 0.0);
            for j in 0..b.sides {
                let u = |j: usize| {
                    let a = TAU * j as f64 / b.sides as f64;
                    [(a.cos() * 0.2) as f32, (a.sin() * 0.2) as f32]
                };
                bark.tris.push([
                    (rows[0][(j + 1) % b.sides], u((j + 1) % b.sides)),
                    (rows[0][j], u(j)),
                    (mid, [0.0, 0.0]),
                ]);
            }
        }
        loops.push(rows);
    }
    bark
}

/// A twig too thin for the wood, with six leaves folded along the middle: 13 triangles.
#[allow(clippy::too_many_arguments)]
fn spray(s: &mut Sheet, r: &mut Rng, from: DVec3, dir: DVec3, away: DVec3, long: f64, light: f64, wind: f64) {
    let reach = long * r.range(1.5, 2.3);
    let tip = from + dir * reach - DVec3::Y * reach * 0.12;
    let side = dir.cross(DVec3::Y).try_normalize().unwrap_or(DVec3::X);
    let color = shade(r, light);
    let n = (away + DVec3::Y * 0.4).normalize_or(DVec3::Y);
    let twig = color.map(|c| c * 0.55);
    let w = long * 0.025;
    let (a, b) = (s.point(from - side * w, n, [0.48, 0.0], twig, wind), s.point(from + side * w, n, [0.52, 0.0], twig, wind));
    let c = s.point(tip, n, [0.5, 0.05], twig, wind + 0.08);
    // The crown-biased twig normal can point to either side of the thin
    // triangle. Match its winding to the actual stored positions and normal
    // so double-sided lighting does not invert the intended surface direction.
    let point = |i: u32| glam::Vec3::from_array(s.m.positions[i as usize]).as_dvec3();
    let authored = glam::Vec3::from_array(s.m.normals[a as usize]).as_dvec3();
    let facing = (point(b) - point(a)).cross(point(c) - point(a)).dot(authored);
    if facing.is_finite() && facing < 0.0 {
        s.tri(a, c, b);
    } else {
        s.tri(a, b, c);
    }
    let start = r.range(0.0, TAU);
    for k in 0..6 {
        let t = (k as f64 + 1.0) / 6.0;
        let p = from.lerp(tip, t);
        let d = if k == 5 { dir } else { turned(dir, r.range(0.7, 1.25), start + k as f64 * 2.399963) };
        let d = (d - DVec3::Y * r.range(0.0, 0.35)).normalize_or(dir);
        let long = long * r.range(0.75, 1.15);
        let face = (away * 0.8 + DVec3::Y * 0.8).reject_from_normalized(d).normalize_or(d.any_orthonormal_vector());
        let face = DQuat::from_axis_angle(d, r.range(-0.6, 0.6)) * face;
        let side = d.cross(face);
        let n = (face * 0.5 + away * 0.6).normalize_or(face);
        let c = color.map(|c| c * r.range(0.88, 1.0));
        let wide = long * r.range(0.27, 0.34);
        let sway = wind + 0.05 + 0.05 * t;
        let a = s.point(p, n, [0.5, 0.0], c.map(|c| c * 0.72), sway);
        let e = s.point(p + d * long - face * long * 0.12, n, [0.5, 1.0], c, sway + 0.05);
        let l = s.point(p + d * long * 0.46 - side * wide + face * long * 0.08, n - side * 0.35, [0.0, 0.46], c, sway + 0.03);
        let m = s.point(p + d * long * 0.46 + side * wide + face * long * 0.08, n + side * 0.35, [1.0, 0.46], c, sway + 0.03);
        s.tri(a, m, e);
        s.tri(a, e, l);
    }
}

// A palm's existing minimum crown: nine fronds, eight pairs of
// leaflets each, and a ten-step stem (40 triangles). Keep the explicit
// whole-tree budget check tied to the same existing construction bounds.
const PALM_MIN_FRONDS: usize = 9;
const PALM_MIN_PAIRS: usize = 8;
const PALM_STEM_TRIANGLES: usize = 40;
const PALM_TRIANGLES_PER_PAIR: usize = 4;

/// Leaves on the outer branches, sized so that fewer of them still fill the crown.
fn leaves(t: &TreeRecipe, g: &[Grown], budget: usize) -> MeshData {
    let h = t.height;
    if t.tree == TreeKind::Palm {
        let top = &g[0];
        let (from, up) = top.path.at(top.path.len());
        let n = ((budget as f64 / 95.0).sqrt() * 2.6).round().clamp(PALM_MIN_FRONDS as f64, 34.0) as usize;
        let pairs = ((budget / n).saturating_sub(PALM_STEM_TRIANGLES) / PALM_TRIANGLES_PER_PAIR).clamp(PALM_MIN_PAIRS, 60);
        let parts = (0..n)
            .into_par_iter()
            .map(|i| {
                let mut r = Rng::new(t.seed.wrapping_mul(977).wrapping_add(i as u64));
                let mut s = Sheet::new();
                let age = (i as f64 + 0.5) / n as f64;
                let a = i as f64 * 2.399963 + r.range(-0.2, 0.2);
                let out = DVec3::new(a.cos(), 0.0, a.sin());
                let rise = 1.3 - 1.55 * age;
                let dir = (out * rise.cos() + up * rise.sin()).normalize();
                let long = h * 0.36 * r.range(0.9, 1.08);
                let path = arc(from - up * h * 0.006 + out * top.radius[STEPS] * 0.7, dir, long, 1.15, 12);
                Frond {
                    path: &path,
                    up: DVec3::Y + out * 0.15,
                    long: long * 0.3,
                    wide: long * (0.9 / pairs as f64).clamp(0.02, 0.06),
                    stem: h * 0.0035,
                    bare: 0.1,
                    droop: 0.75,
                    pairs,
                    wind: (0.35, 1.0),
                }
                .add(&mut s, &mut r, 1.0 - 0.3 * age);
                s
            })
            .collect();
        return Sheet::join(parts);
    }
    let conifer = t.tree == TreeKind::Conifer;
    let deepest = g.iter().filter(|b| b.alive).map(|b| b.level).max().unwrap_or(0);
    // stretches of twig that carry leaves
    let mut twigs: Vec<(usize, f64, f64, f64)> = Vec::new();
    let mut total = 0.0;
    for (i, b) in g.iter().enumerate().filter(|(_, b)| b.alive && b.leafy) {
        let long = b.path.len();
        let from = match (conifer, b.level) {
            (true, 0) => 0.9,
            (true, _) => 0.12,
            _ if b.level == deepest => 0.2,
            _ if b.level + 1 == deepest => 0.55,
            _ => 0.8,
        };
        let a = (long * from).max(b.start * 1.5);
        if a < long {
            twigs.push((i, a, long, total));
            total += long - a;
        }
    }
    if twigs.is_empty() || total <= 0.0 {
        return MeshData::default();
    }
    let each = if conifer { 6 } else { 13 };
    let count = (budget / each).max(20);
    // a real crown carries a few times its shadow in leaf area
    let (mut lo, mut hi) = (DVec3::MAX, DVec3::MIN);
    for b in g.iter().filter(|b| b.alive && b.level > 0) {
        for p in &b.path.p {
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
    }
    let size = hi - lo;
    let shadow = size.x.max(0.1 * h) * size.z.max(0.1 * h) * 0.785;
    let cover = if conifer { 11.0 } else { 6.0 };
    let long = if conifer {
        (shadow * cover / count as f64 / 0.36).sqrt().clamp(h * 0.008, h * 0.085)
    } else {
        (shadow * cover / (count * 6) as f64 / 0.3).sqrt().clamp(h * 0.006, h * 0.045)
    };
    let center = (lo + hi) * 0.5 - DVec3::Y * size.y * 0.12;
    let half = (size * 0.5).max(DVec3::splat(1e-3));
    let step = total / count as f64;
    let parts: Vec<Sheet> = (0..count.div_ceil(256))
        .into_par_iter()
        .map(|part| {
            let mut s = Sheet::new();
            for i in part * 256..((part + 1) * 256).min(count) {
                let mut r = Rng::new(t.seed.wrapping_mul(65_537).wrapping_add(i as u64));
                let along = (i as f64 + r.unit()) * step;
                let k = twigs.partition_point(|t| t.3 <= along).max(1) - 1;
                let (b, a, end, before) = twigs[k];
                let b = &g[b];
                let at = (a + along - before).min(end);
                let (p, d) = b.path.at(at);
                let around = if conifer && b.level > 0 {
                    // two flat rows, with some above
                    let side = if i % 2 == 0 { 0.25 } else { 0.75 };
                    TAU * (side + r.range(-0.12, 0.12))
                } else {
                    i as f64 * 2.399963
                };
                let open = if conifer { r.range(0.55, 0.9) } else { r.range(0.6, 1.35) };
                let dir = if at > end * 0.995 { d } else { turned(d, open, around) };
                let from_mid = ((p - center) / half).length();
                let wind = b.wind_at(at);
                let light = (0.5 + 0.55 * from_mid).min(1.0);
                let away = ((p - center) / (half * half)).normalize_or(DVec3::Y);
                let from = p + (dir - d * dir.dot(d)).normalize_or(dir) * b.thick(at) * 0.8;
                if conifer {
                    let long = long * r.range(0.75, 1.15) * (1.15 - 0.45 * at / b.path.len());
                    let dir = (dir - DVec3::Y * 0.12).normalize();
                    let side = dir.cross(DVec3::Y).try_normalize().unwrap_or(DVec3::X);
                    let up = side.cross(dir);
                    let color = shade(&mut r, light);
                    let n = (up * 0.5 + away * 0.6).normalize();
                    // three teeth on each side of a stem that is not drawn
                    for k in 0..3 {
                        let (t0, t1) = (k as f64 / 3.0, (k + 1) as f64 / 3.0);
                        let wide = long * (0.36 - 0.075 * k as f64);
                        for sign in [-1.0, 1.0] {
                            let a = s.point(from + dir * long * t0 * 0.8, n, [0.5, t0], color.map(|c| c * 0.72), wind);
                            let b = s.point(from + dir * long * t1 * 0.8, n, [0.5, t1], color.map(|c| c * 0.8), wind + 0.05);
                            let c = s.point(
                                from + dir * long * (t1 * 0.8 + 0.2) + side * sign * wide - up * long * 0.1,
                                (n + side * sign * 0.3).normalize(),
                                [0.5 + 0.5 * sign, t1],
                                color,
                                wind + 0.1,
                            );
                            if sign > 0.0 {
                                s.tri(a, c, b);
                            } else {
                                s.tri(a, b, c);
                            }
                        }
                    }
                } else {
                    spray(&mut s, &mut r, from, (dir + away * 0.35).normalize(), away, long, light, wind);
                }
            }
            s
        })
        .collect();
    Sheet::join(parts)
}

pub fn build(t: &TreeRecipe) -> RezeResult<MeshData> {
    if !(t.height.is_finite() && t.height > 0.0) {
        return Err(RezeError::invalid("tree: the height must be more than zero"));
    }
    let budget = if t.triangles > 0 {
        t.triangles as usize
    } else {
        match t.tree {
            TreeKind::Broadleaf => 18_000,
            TreeKind::Conifer => 18_000,
            TreeKind::Palm => 5_000,
            TreeKind::Bush => 7_000,
            TreeKind::Dead => 9_000,
        }
    };
    // the wood gets less than half; plan again with fewer branches until it fits
    let share = match t.tree {
        TreeKind::Dead => 1.0,
        TreeKind::Palm => 0.3,
        _ => 0.42,
    };
    let scale = if t.tree == TreeKind::Bush { 7_000.0 } else { 18_000.0 };
    let mut q = (budget as f64 / scale).sqrt().clamp(0.1, 3.0);
    if t.tree == TreeKind::Dead {
        q *= 1.6;
    }
    let mut best = None;
    for _ in 0..20 {
        let g = grow(t, q);
        let w = wood(t, &g);
        let n = w.tris.len();
        best = Some((g, w));
        if n as f64 <= budget as f64 * share {
            break;
        }
        q *= (budget as f64 * share / n as f64).powf(0.7).clamp(0.5, 0.92);
    }
    let (g, w) = best.unwrap();
    // The requested triangle count covers both parts. Do not silently exceed
    // an impossible explicit low target merely because the tree is built in
    // separate wood and leaf calls. Retain the existing 3% soft-budget
    // allowance and the existing minimum palm shape; zero uses the default.
    if t.tree == TreeKind::Palm && t.triangles > 0 {
        let min_leaves = PALM_MIN_FRONDS * (PALM_STEM_TRIANGLES + PALM_TRIANGLES_PER_PAIR * PALM_MIN_PAIRS);
        let minimum = w.tris.len() as u128 + min_leaves as u128;
        if minimum > (budget as u128) * 103 / 100 {
            return Err(RezeError::invalid(format!(
                "tree: palm needs at least {minimum} triangles for this trunk and crown; requested {budget} is too low even with 3% tolerance"
            )));
        }
    }
    if t.part == TreePart::Wood {
        return Ok(w.finish());
    }
    let left = budget.saturating_sub(w.tris.len());
    Ok(leaves(t, &g, left))
}

#[cfg(test)]
mod branch_entry_uv_tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn public_growth(t: &TreeRecipe) -> Vec<Grown> {
        // Match the public wood builder's budget selection, rather than assume
        // the first candidate growth is what the public call emits.
        let budget = t.triangles as f64;
        let scale = if t.tree == TreeKind::Bush { 7_000.0 } else { 18_000.0 };
        let mut q = (budget / scale).sqrt().clamp(0.1, 3.0);
        let mut best = None;
        for _ in 0..20 {
            let g = grow(t, q);
            let n = wood(t, &g).tris.len();
            best = Some(g);
            if n as f64 <= budget * 0.42 { break; }
            q *= (budget * 0.42 / n as f64).powf(0.7).clamp(0.5, 0.92);
        }
        best.unwrap()
    }

    #[test]
    fn shifted_child_entry_has_one_continuous_v_on_public_wood() {
        let mut failures = 0usize;
        for (kind, height, budget, seed) in [
            (TreeKind::Broadleaf, 8.0, 18_000, 7),
            (TreeKind::Bush, 2.0, 7_000, 7),
        ] {
            let t = TreeRecipe { tree: kind, height, seed, triangles: budget, part: TreePart::Wood };
            let public = build(&t).unwrap();
            let g = public_growth(&t);
            // Group by exact position, U and normal bits: different V in the
            // same group is an actual split of the smooth texture coordinates.
            let mut by_pos_u: BTreeMap<([u32; 3], u32), BTreeMap<[u32; 3], BTreeSet<u32>>> = BTreeMap::new();
            for i in 0..public.positions.len() {
                by_pos_u.entry((public.positions[i].map(f32::to_bits), public.uvs[i][0].to_bits()))
                    .or_default().entry(public.normals[i].map(f32::to_bits))
                    .or_default().insert(public.uvs[i][1].to_bits());
            }
            let mut checked_rows = 0usize;
            let mut checked_corners = 0usize;
            let mut mismatches = 0usize;
            let mut max_jump = 0.0f32;
            for (id, b) in g.iter().enumerate() {
                if !b.alive { continue; }
                let (Some(parent), Some(door)) = (b.parent, b.door) else { continue; };
                if around(&door, g[parent].sides).len() == b.sides { continue; }
                let ring = b.rings[0];
                let r0 = b.radius[0];
                let ahead = (b.rings.get(1).map_or(ring.s + r0, |n| n.s) - ring.s).min(r0) * 0.5;
                let wide = (TAU * r0).round().max(1.0);
                let expected_v = (ahead / (TAU * r0) * wide) as f32;
                assert!(expected_v > 0.0);
                // Exclude intentionally distinct UVs from an opening to a
                // grandchild sharing this same row. Never audit that chart seam.
                let outgoing: BTreeSet<_> = g.iter().filter(|c| c.alive && c.parent == Some(id))
                    .filter_map(|c| c.door).flat_map(|d| around(&d, b.sides))
                    .filter_map(|(r, c)| (r == 0).then_some(c)).collect();
                let y = ring.t.cross(ring.x);
                let mut on_row = 0usize;
                for j in 0..=b.sides {
                    let col = j % b.sides;
                    if outgoing.contains(&col) { continue; }
                    let a = TAU * col as f64 / b.sides as f64;
                    let r = ring.r;
                    let p = ring.c + (ring.x * a.cos() + y * a.sin()) * r + ring.t * ahead;
                    let u = (j as f64 / b.sides as f64 * wide) as f32;
                    let groups = by_pos_u.get(&(p.as_vec3().to_array().map(f32::to_bits), u.to_bits()))
                        .expect("exact shifted ring corner exists in public wood mesh");
                    // A second unrelated coincident vertex, if any, has its
                    // own normal and cannot be taken as the shifted row seam.
                    let mut matching = groups.values().filter(|vs| vs.contains(&expected_v.to_bits()));
                    let vs = matching.next().expect("incoming strip's V exists at shifted row corner");
                    assert!(matching.next().is_none(), "ambiguous shifted corner identity");
                    if vs.len() != 1 {
                        mismatches += 1;
                        for &v in vs { max_jump = max_jump.max((f32::from_bits(v) - expected_v).abs()); }
                    }
                    on_row += 1;
                    checked_corners += 1;
                }
                if on_row > 0 { checked_rows += 1; }
            }
            eprintln!("{kind:?}: shifted rows {checked_rows}, corners {checked_corners}, discontinuous {mismatches}, max V jump {max_jump}");
            assert!(checked_rows > 0 && checked_corners > 0, "fixture must reach a shifted child row");
            failures += mismatches;
        }
        assert_eq!(failures, 0, "shifted child row resets V across its own continuous bark strip");
    }
}

#[cfg(test)]
mod twig_winding_tests {
    use super::*;

    #[test]
    fn public_woodland_twig_faces_agree_with_authored_normals() {
        let mut total_backwards = 0usize;
        for (kind, height, budget, seed) in [
            (TreeKind::Broadleaf, 8.0, 18_000, 7),
            (TreeKind::Broadleaf, 8.0, 18_000, 19),
            (TreeKind::Bush, 2.0, 7_000, 7),
            (TreeKind::Bush, 2.0, 7_000, 19),
        ] {
            let mesh = build(&TreeRecipe { tree: kind, height, seed, triangles: budget, part: TreePart::Leaves }).unwrap();
            // Each spray has exactly 3 twig vertices + 6 x 4 leaf vertices,
            // and 1 twig triangle + 6 x 2 leaf triangles. Check this layout
            // before inspecting only the twig; don't accidentally audit leaves.
            assert_eq!(mesh.positions.len() % 27, 0);
            let sprays = mesh.positions.len() / 27;
            assert!(sprays > 0);
            assert_eq!(mesh.indices.len(), sprays * 13);
            assert_eq!(mesh.normals.len(), mesh.positions.len());
            assert_eq!(mesh.uvs.len(), mesh.positions.len());
            let mut backwards = 0usize;
            let mut degenerate = 0usize;
            let mut min_dot = 1.0f64;
            for s in 0..sprays {
                let base = s * 27;
                assert_eq!(&mesh.uvs[base..base + 3], &[[0.48,0.0],[0.52,0.0],[0.5,0.05]]);
                let tri = mesh.indices[s * 13];
                let mut sorted = tri;
                sorted.sort_unstable();
                assert_eq!(sorted, [base as u32, base as u32 + 1, base as u32 + 2]);
                let n = mesh.normals[base];
                assert_eq!(mesh.normals[base + 1].map(f32::to_bits), n.map(f32::to_bits));
                assert_eq!(mesh.normals[base + 2].map(f32::to_bits), n.map(f32::to_bits));
                let [a,b,c] = tri.map(|i| glam::Vec3::from_array(mesh.positions[i as usize]).as_dvec3());
                let g = (b-a).cross(c-a);
                if !g.is_finite() || g.length_squared() == 0.0 { degenerate += 1; continue; }
                let n = glam::Vec3::from_array(n).as_dvec3();
                assert!(n.is_finite() && n.length_squared() > 0.0);
                let dot = g.dot(n);
                if dot < 0.0 { backwards += 1; }
                min_dot = min_dot.min(dot / g.length());
            }
            eprintln!("{kind:?} seed={seed}: {sprays} twigs, backwards={backwards}, degenerate={degenerate}, min normalized dot={min_dot:.8}");
            assert!(sprays > degenerate, "fixture needs at least one nondegenerate twig");
            total_backwards += backwards;
        }
        assert_eq!(total_backwards, 0, "twig triangle winding opposes its own authored normal");
    }
}

// Explicit budgets are a caller's requested total, not a global triangle cap.
#[cfg(test)]
mod palm_budget_tests {
    use super::*;

    fn recipe(seed: u64, triangles: u32, part: TreePart) -> TreeRecipe {
        TreeRecipe { tree: TreeKind::Palm, height: 8.0, seed, triangles, part }
    }

    #[test]
    fn impossible_explicit_palm_target_is_named_refusal_for_both_parts() {
        let mut accepted = 0usize;
        for seed in [3, 7] {
            for budget in [200, 500, 650, 737] {
                let wood = build(&recipe(seed,budget,TreePart::Wood));
                let leaves = build(&recipe(seed,budget,TreePart::Leaves));
                match (wood, leaves) {
                    (Ok(w), Ok(l)) => {
                        let total = w.indices.len() + l.indices.len();
                        eprintln!("palm seed={seed}, requested={budget}, wood={}, leaves={}, total={total}",w.indices.len(),l.indices.len());
                        assert!(total > budget as usize * 103 / 100, "fixture no longer proves an impossible target");
                        accepted += 1;
                    }
                    (Err(w),Err(l)) => {
                        let w=w.to_string();let l=l.to_string();
                        assert_eq!(w,l,"tree parts must agree on the whole palm target");
                        assert!(w.contains("palm")&&w.contains("triangles")&&w.contains("at least"),"{w}");
                    }
                    _ => panic!("one part accepted an impossible whole-tree target"),
                }
            }
        }
        assert_eq!(accepted,0,"impossible palm targets were silently exceeded");
    }

    #[test]
    fn normal_palm_targets_and_default_keep_valid_geometry() {
        for budget in [0, 738, 760, 800, 2000, 5000, 15000] {
            let w = build(&recipe(3,budget,TreePart::Wood)).unwrap();
            let l = build(&recipe(3,budget,TreePart::Leaves)).unwrap();
            w.validate().unwrap();l.validate().unwrap();
            assert!(w.closed&&!l.closed);
            let effective = if budget==0 {5000}else{budget};
            let n=w.indices.len()+l.indices.len();
            eprintln!("palm normal requested={budget} wood={} leaves={} total={n}",w.indices.len(),l.indices.len());
            assert!(n<=effective as usize*103/100);
        }
    }

    #[test]
    fn public_json_palm_parts_report_the_same_minimum() {
        for part in ["wood", "leaves"] {
            let input = serde_json::json!({
                "kind":"tree", "tree":"palm", "height":8.0, "seed":3,
                "triangles":200, "part":part
            });
            let error = crate::build(&input).unwrap_err().to_string();
            assert!(error.contains("at least 760 triangles"), "{error}");
        }
    }
}
