//! Finds where the reference was seen from: tries every direction by outline,
//! then slides the best ones onto the picture's edges.
use crate::raster::{albedo, draw, draw_soup, edges, surface, Cam, Samp};
use crate::refpic::{distance, lab_lin, Field, Reference};
use crate::scene::{Model, NONE};
use glam::{Mat3, Vec2, Vec3};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum View {
    Auto,
    Side,
    Front,
    Top,
    From(f32, f32),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Lens {
    Auto,
    Drawing,
    Photo,
}

pub struct Solved {
    pub cam: Cam,
    /// 0..1, how much of both outlines lie on each other.
    pub fit: f32,
    pub iou: f32,
    /// One-sigma direction and scale error.
    pub deg: f32,
    /// Where that comes from, in degrees: the edges alone, one part less, other starts, other proportions.
    pub open: [f32; 4],
    /// Other cameras that explain the picture as well.
    pub near: Vec<Cam>,
    pub scale: f32,
    /// Another, different direction that fits nearly as well.
    pub rival: Option<(f32, f32, f32)>,
    pub sure: &'static str,
    pub why: String,
}

#[derive(Clone, Copy)]
pub struct Free {
    pub turn: bool,
    pub lens: bool,
    /// How much the proportions may give, as a share; 0 holds them.
    pub shape: f32,
    /// The width of the reference when it is a photo of a real place, else 0: its lens is an ordinary one.
    pub wide: f32,
}

/// How far away an ordinary lens draws its picture, in picture widths: 24 to 115 mm on a full frame, 40 the usual.
const FOCAL: [f32; 3] = [0.65, 1.1, 3.2];

pub struct Level {
    pub k: f32,
    pub w: usize,
    pub h: usize,
    pub outline: Option<Arc<Field>>,
    pub all: Arc<Field>,
    /// Distance to the reference outline is judged against this.
    pub obj: f32,
}

impl Level {
    pub fn of(r: &Reference, obj: f32) -> Level {
        let full = (r.hi - r.lo).length();
        let k = (obj / full).min(1.0);
        let at = |f: &Arc<Field>| if k < 1.0 { Arc::new(f.scaled(k)) } else { f.clone() };
        let (o, a) = rayon::join(|| r.mask.as_ref().map(|_| at(&r.outline)), || at(&r.all));
        Level { k, w: a.w, h: a.h, outline: o, all: a, obj: full * k }
    }
}

pub type Pair = (Vec2, Vec3);

/// Stage times on stderr when REZE_EYES_TIME is set.
pub struct Clock(Option<std::cell::Cell<std::time::Instant>>);

impl Clock {
    pub fn new() -> Clock {
        Clock(std::env::var_os("REZE_EYES_TIME").map(|_| std::cell::Cell::new(std::time::Instant::now())))
    }
    pub fn tell(&self, what: &str) {
        if let Some(c) = &self.0 {
            eprintln!("  {what}: {:.0} ms", c.replace(std::time::Instant::now()).elapsed().as_secs_f64() * 1000.0);
        }
    }
}

/// Small solver for the normal equations.
pub fn solve_sym(mut a: Vec<f64>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for i in 0..n {
        let p = (i..n).max_by(|x, y| a[x * n + i].abs().total_cmp(&a[y * n + i].abs()))?;
        if a[p * n + i].abs() < 1e-14 {
            return None;
        }
        if p != i {
            for c in 0..n {
                a.swap(p * n + c, i * n + c);
            }
            b.swap(p, i);
        }
        for r in i + 1..n {
            let f = a[r * n + i] / a[i * n + i];
            if f != 0.0 {
                for c in i..n {
                    a[r * n + c] -= f * a[i * n + c];
                }
                b[r] -= f * b[i];
            }
        }
    }
    for i in (0..n).rev() {
        for c in i + 1..n {
            b[i] -= a[i * n + c] * b[c];
        }
        b[i] /= a[i * n + i];
    }
    b.iter().all(|v| v.is_finite()).then_some(b)
}

const N: usize = 10;

/// How far a model with a wrong size may be stretched to see where the camera really stood.
const LOOSE: f32 = 0.15;
/// Another camera explains the picture as well when it is no further behind than this.
const ALIKE: f32 = 0.04;
/// A direction that is open by more than this, in one-sigma degrees, is not a good one.
const OPEN: f32 = 1.5;
/// A camera that turns further than this, in degrees, when the model may stretch is not a good one.
const SWAY: f32 = 3.0;

fn rows(cam: &Cam, p: Vec3, rad: f32) -> [Vec2; N] {
    let v = cam.view(p);
    let w = cam.w(v.z);
    let q = (Vec2::new(v.x, v.y) + cam.shift) * (cam.s / w);
    let f = cam.s / w;
    let turn = |d: Vec3| Vec2::new(d.x, d.y) * f - q * (cam.k * d.z / w);
    let d = p - cam.c;
    [
        turn(Vec3::X.cross(v)),
        turn(Vec3::Y.cross(v)),
        turn(Vec3::Z.cross(v)),
        Vec2::new(f * rad, 0.0),
        Vec2::new(0.0, f * rad),
        q,
        -q * (v.z / w / rad),
        cam.motion(p, Vec3::X * d.x),
        cam.motion(p, Vec3::Y * d.y),
        cam.motion(p, Vec3::Z * d.z),
    ]
}

pub fn samples(m: &Model, cam: &Cam, l: &Level, inner: bool) -> Vec<Samp> {
    let c = cam.scaled(l.k);
    let b = draw(m, &c, l.w, l.h);
    edges(m, &c, &b, (l.obj / 260.0).max(1.0), inner)
}

/// Slides the camera so that the model's edges land on the picture's edges.
/// Far-off edges count less and less, so a few wrong parts do not pull it away.
#[allow(clippy::too_many_arguments)]
pub fn refine(m: &Model, cam: Cam, l: &Level, pairs: &[Pair], free: Free, iters: usize, from: f32, to: f32) -> (Cam, f32, f32) {
    refine_but(m, cam, l, pairs, free, iters, from, to, &[])
}

/// What can be left out as one: a part, or a piece when there are only a few.
fn unit(m: &Model, piece: u32) -> u32 {
    if m.pieces.len() <= 40 { piece } else { m.pieces[piece as usize].part }
}

/// Share of model edges that lie exactly on a picture edge.
fn exact(m: &Model, cam: &Cam, l: &Level) -> f32 {
    let ss = samples(m, cam, l, true);
    let tol = (0.002 * l.obj).max(0.7);
    let hit: f32 = ss
        .iter()
        .map(|s| {
            let f = l.outline.as_ref().filter(|_| s.outline).unwrap_or(&l.all);
            f.find(s.q, s.n).map_or(0.0, |(e, d)| if d < 6.0 * tol { (-(s.n.dot(e.q - s.q) / tol).powi(2)).exp() } else { 0.0 })
        })
        .sum();
    hit / ss.len().max(1) as f32
}

/// Parts that are really off drag the camera along. Leaves parts out one by one
/// and keeps the camera that makes the most edges fit exactly.
fn undrag(m: &Model, r: &Reference, start: Cam, high: &Level, pairs: &[Pair], free: Free) -> Option<(Cam, f32, f32)> {
    let mid = Level::of(r, 420.0);
    let mut count: HashMap<u32, usize> = HashMap::new();
    let ss = samples(m, &start, &mid, true);
    for s in &ss {
        *count.entry(unit(m, s.piece)).or_insert(0) += 1;
    }
    let mut units: Vec<(u32, usize)> = count.into_iter().collect();
    units.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    units.truncate(12);
    let (mut skip, mut left, mut cam) = (Vec::new(), ss.len(), start);
    let mut now = exact(m, &cam, &mid);
    while skip.len() < 4 && units.len() > 1 && now < 0.93 {
        let tries: Vec<Option<(f32, Cam)>> = units
            .par_iter()
            .map(|(u, n)| {
                if (left - n) * 3 < ss.len() {
                    return None;
                }
                let mut s: Vec<u32> = skip.clone();
                s.push(*u);
                let (c, _, _) = refine_but(m, cam, &mid, pairs, free, 6, 0.010, 0.0025, &s);
                Some((exact(m, &c, &mid), c))
            })
            .collect();
        let Some((i, (e, c))) = tries.into_iter().enumerate().filter_map(|(i, t)| t.map(|t| (i, t))).max_by(|a, b| a.1 .0.total_cmp(&b.1 .0).then(b.0.cmp(&a.0))) else { break };
        if e < now + 0.012 {
            break;
        }
        (now, cam) = (e, c);
        let (u, n) = units.remove(i);
        skip.push(u);
        left -= n;
    }
    if skip.is_empty() {
        return None;
    }
    let got = refine_but(m, cam, high, pairs, free, 5, 0.005, 0.0025, &skip);
    (exact(m, &got.0, high) > exact(m, &start, high) + 0.008).then_some(got)
}

#[allow(clippy::too_many_arguments)]
fn refine_but(m: &Model, mut cam: Cam, l: &Level, pairs: &[Pair], free: Free, iters: usize, from: f32, to: f32, skip: &[u32]) -> (Cam, f32, f32) {
    let rad = m.size * 0.5;
    let mut on = [true; N];
    on[..3].fill(free.turn);
    on[6] = free.lens && cam.k > 0.0;
    on[7..].fill(free.shape > 0.0);
    let ids: Vec<usize> = (0..N).filter(|i| on[*i]).collect();
    let n = ids.len();
    let mut err = (9.9, 9.9);
    for it in 0..iters {
        let t = it as f32 / (iters.max(2) - 1) as f32;
        let sig = l.obj * from * (to / from).powf(t);
        let ss = samples(m, &cam, l, true);
        let c = cam.scaled(l.k);
        let zero = || (vec![0f64; n * n], vec![0f64; n], 0f64, 0f64);
        let mut acc = ss
            .par_iter()
            .with_min_len(256)
            .fold(zero, |mut a, s| {
                if skip.contains(&unit(m, s.piece)) {
                    return a;
                }
                let (field, wt) = match (&l.outline, s.outline) {
                    (Some(o), true) => (o, 1.0),
                    _ => (&l.all, 0.3),
                };
                let Some((e, _)) = field.find(s.q, s.n) else { return a };
                let r = s.n.dot(e.q - s.q);
                let gap = (e.q - s.q).length();
                if gap > sig * 4.0 {
                    return a;
                }
                let w = wt / (1.0 + (gap / sig).powi(2)).powi(2);
                let j = rows(&c, s.p, rad);
                let row: Vec<f64> = ids.iter().map(|i| s.n.dot(j[*i]) as f64).collect();
                add(&mut a, &row, r as f64, w as f64);
                a
            })
            .reduce(zero, |mut a, b| {
                a.0.iter_mut().zip(&b.0).for_each(|(x, y)| *x += y);
                a.1.iter_mut().zip(&b.1).for_each(|(x, y)| *x += y);
                (a.0, a.1, a.2 + b.2, a.3 + b.3)
            });
        let edge_w = acc.3.max(40.0);
        for (q, p) in pairs {
            let q = *q * l.k;
            let d = q - c.project(*p).0;
            let w = (edge_w * 0.25 / pairs.len() as f64) / (1.0 + (d.length() / (sig * 2.0 + 0.01 * l.obj)).powi(2)) as f64;
            let j = rows(&c, *p, rad);
            for ax in [Vec2::X, Vec2::Y] {
                let row: Vec<f64> = ids.iter().map(|i| ax.dot(j[*i]) as f64).collect();
                add(&mut acc, &row, ax.dot(d) as f64, w);
            }
        }
        let (mut a, mut b, r2, wsum) = acc;
        if wsum < 5.0 {
            return (cam, 9.9, 9.9);
        }
        let var = (r2 / wsum).max(0.02);
        let plain = a.clone();
        for (i, id) in ids.iter().enumerate() {
            a[i * n + i] = a[i * n + i] * 1.001 + 1e-6;
            // Gentle pulls: a normal lens distance, and unchanged proportions.
            if *id == 6 {
                let near = cam.s * rad / free.wide.max(1.0);
                let (want, firm) = if free.wide > 0.0 { ((near / FOCAL[1]).min(0.6), 0.16) } else { (0.28f32, 0.02) };
                let now = cam.k * rad;
                let w = wsum * firm * (l.obj as f64 * 0.02).powi(2) / 0.04;
                a[i * n + i] += w;
                b[i] += w * (want - now) as f64;
            }
            if *id >= 7 {
                let g = [cam.g.x, cam.g.y, cam.g.z][id - 7].ln();
                let w = wsum * (l.obj as f64 * 0.004).powi(2) / (free.shape as f64).powi(2);
                a[i * n + i] += w;
                b[i] -= w * g as f64;
            }
        }
        let Some(x) = solve_sym(a, b) else { return (cam, 9.9, 9.9) };
        let mut d = [0f32; N];
        for (i, id) in ids.iter().enumerate() {
            d[*id] = x[i] as f32;
        }
        let turn = Vec3::new(d[0], d[1], d[2]).clamp_length_max(0.35);
        if turn.length() > 0.0 {
            cam.r = Mat3::from_axis_angle(turn.normalize(), turn.length()) * cam.r;
            let (x, y) = (cam.r.row(0).normalize(), cam.r.row(1));
            let y = (y - x * x.dot(y)).normalize();
            cam.r = Mat3::from_cols(x, y, x.cross(y)).transpose();
        }
        cam.shift += Vec2::new(d[3], d[4]).clamp_length_max(0.4) * rad;
        cam.s *= d[5].clamp(-0.3, 0.3).exp();
        if on[6] {
            let near = cam.s * rad / free.wide.max(1.0);
            let (lo, hi) = if free.wide > 0.0 { ((near / FOCAL[2]).min(0.7), (near / FOCAL[0]).min(0.75)) } else { (0.004, 0.75) };
            cam.k = (cam.k * rad + d[6].clamp(-0.12, 0.12)).clamp(lo, hi) / rad;
        }
        if free.shape > 0.0 {
            cam.g *= Vec3::new(d[7], d[8], d[9]).clamp(Vec3::splat(-0.1), Vec3::splat(0.1)).exp();
        }
        if it + 1 == iters {
            // Neighboring samples are not independent: count about one in eight.
            let cov = |i: usize| {
                let mut e = vec![0.0; n];
                e[i] = 1.0;
                let mut a = plain.clone();
                for k in 0..n {
                    a[k * n + k] = a[k * n + k] * 1.0001 + 1e-6;
                }
                solve_sym(a, e).map_or(9.9, |v| (v[i].max(0.0) * var * 8.0).sqrt() as f32)
            };
            let at = |id: usize| ids.iter().position(|x| *x == id);
            let deg = if free.turn { cov(0).max(cov(1)).max(cov(2)).to_degrees() } else { 0.0 };
            err = (deg, at(5).map_or(0.0, cov));
        }
    }
    (cam, err.0, err.1)
}

fn add(a: &mut (Vec<f64>, Vec<f64>, f64, f64), row: &[f64], r: f64, w: f64) {
    let n = row.len();
    for i in 0..n {
        for j in 0..n {
            a.0[i * n + j] += w * row[i] * row[j];
        }
        a.1[i] += w * row[i] * r;
    }
    a.2 += w * r * r;
    a.3 += w;
}

/// How well the two outlines and the inner edges agree: (fit, overlap).
pub fn judge(m: &Model, cam: &Cam, l: &Level, r: &Reference) -> (f32, f32) {
    let c = cam.scaled(l.k);
    let b = draw(m, &c, l.w, l.h);
    let ss = edges(m, &c, &b, (l.obj / 260.0).max(1.0), true);
    let tol = (l.obj * 0.007).max(1.0);
    let good = |d: f32| (-(d / tol).powi(2)).exp();
    let (mut o, mut on, mut i, mut inn) = (0.0, 0.0f32, 0.0, 0.0f32);
    for s in &ss {
        let hit = |f: &Field| f.find(s.q, s.n).map_or(0.0, |(e, _)| good(s.n.dot(e.q - s.q).abs().max(e.q.distance(s.q) * 0.5)));
        // The picked-out outline may be a little wrong where there is shade: a plain edge counts nearly as much.
        let g = match &l.outline {
            Some(o) if s.outline => hit(o).max(0.9 * hit(&l.all)),
            _ => hit(&l.all),
        };
        if s.outline {
            o += g;
            on += 1.0;
        } else {
            i += g;
            inn += 1.0;
        }
    }
    let inner = i / inn.max(1.0);
    let (Some(rim), Some(mask)) = (&l.outline, &r.mask) else {
        return (0.5 * o / on.max(1.0) + 0.5 * inner, 0.0);
    };
    let mut seen = vec![false; l.w * l.h];
    for s in ss.iter().filter(|s| s.outline) {
        seen[s.q.y as usize * l.w + s.q.x as usize] = true;
    }
    let d = distance(&seen, l.w, l.h);
    let mut back = 0.0;
    for p in &rim.pts {
        let (x, y) = ((p.q.x as usize).min(l.w - 1), (p.q.y as usize).min(l.h - 1));
        back += good((d[y * l.w + x] - 0.7).max(0.0));
    }
    let back = back / rim.pts.len().max(1) as f32;
    let (mut both, mut any) = (0, 0);
    for y in 0..l.h {
        for x in 0..l.w {
            let (rx, ry) = ((((x as f32 + 0.5) / l.k) as usize).min(r.img.w - 1), (((y as f32 + 0.5) / l.k) as usize).min(r.img.h - 1));
            let (a, b) = (mask[ry * r.img.w + rx], b.tri[y * l.w + x] != NONE);
            both += usize::from(a && b);
            any += usize::from(a || b);
        }
    }
    let share = if inn > 60.0 { 0.25 } else { 0.0 };
    let out = 0.5 * (o / on.max(1.0) + back);
    (out * (1.0 - share) + inner * share, both as f32 / any.max(1) as f32)
}

/// To choose between directions: `fit`, and what an outline cannot tell. Are the lines inside the
/// reference there in the model (a plain back has none that could be wrong), and are the colors where
/// they should be? Only good for comparing cameras on one reference.
fn likeness(m: &Model, cam: &Cam, l: &Level, r: &Reference, fit: f32) -> f32 {
    let Some(mask) = &r.mask else { return fit };
    let c = cam.scaled(l.k);
    let b = draw(m, &c, l.w, l.h);
    let tol = (l.obj * 0.007).max(1.0);
    let mut seen = vec![false; l.w * l.h];
    for s in edges(m, &c, &b, (l.obj / 260.0).max(1.0), true) {
        seen[(s.q.y as usize).min(l.h - 1) * l.w + (s.q.x as usize).min(l.w - 1)] = true;
    }
    let to_line = distance(&seen, l.w, l.h);
    let at = |x: usize, y: usize| (((y as f32 + 0.5) / l.k) as usize).min(r.img.h - 1) * r.img.w + (((x as f32 + 0.5) / l.k) as usize).min(r.img.w - 1);
    let inside: Vec<bool> = (0..l.w * l.h).map(|i| mask[at(i % l.w, i / l.w)]).collect();
    let deep = distance(&inside.iter().map(|b| !b).collect::<Vec<_>>(), l.w, l.h);
    let (mut lines, mut n) = (0.0, 0.0f32);
    for p in &l.all.pts {
        let i = (p.q.y as usize).min(l.h - 1) * l.w + (p.q.x as usize).min(l.w - 1);
        if deep[i] > 3.0 * tol {
            lines += (-((to_line[i] - 0.7).max(0.0) / tol).powi(2)).exp();
            n += 1.0;
        }
    }
    let lines = if n > 60.0 { lines / n } else { 1.0 };
    if r.line_art {
        return fit + 0.3 * lines;
    }
    let both: Vec<(Vec3, Vec3)> = (0..l.w * l.h)
        .into_par_iter()
        .filter(|i| (i % l.w + i / l.w) % 2 == 0 && b.tri[*i] != NONE && inside[*i])
        .filter_map(|i| {
            let (x, y) = (i % l.w, i / l.w);
            let (_, uv, mat) = surface(m, &c, b.tri[i], Vec2::new(x as f32 + 0.5, y as f32 + 0.5), b.depth[i]);
            (!m.mats[mat as usize].see_through).then(|| (r.lab[at(x, y)], lab_lin(albedo(m, mat, uv))))
        })
        .collect();
    if both.is_empty() {
        return fit + 0.3 * lines;
    }
    // The light of the picture moves all lightness together.
    let shift = both.iter().map(|(a, b)| a.x - b.x).sum::<f32>() / both.len() as f32;
    let alike = both
        .iter()
        .map(|(a, b)| {
            let tint = Vec2::new(a.y - b.y, a.z - b.z).length() / 18.0;
            let light = (a.x - b.x - shift) / 30.0;
            (-(tint * tint + light * light)).exp()
        })
        .sum::<f32>()
        / both.len() as f32;
    fit + 0.3 * lines + 0.3 * alike
}

/// A light stand-in for the outline tests of heavy models.
fn rough(m: &Model) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    if m.tris.len() < 12000 {
        return (m.pos.clone(), m.tris.clone());
    }
    let cell = m.size / 150.0;
    let mut id: HashMap<[i32; 3], u32> = HashMap::new();
    let mut pos: Vec<Vec3> = Vec::new();
    let map: Vec<u32> = m
        .pos
        .iter()
        .map(|p| {
            let k = ((*p - m.lo) / cell).floor().as_ivec3().to_array();
            *id.entry(k).or_insert_with(|| {
                pos.push(*p);
                pos.len() as u32 - 1
            })
        })
        .collect();
    let mut seen = HashSet::new();
    let mut tris = Vec::new();
    for t in &m.tris {
        let t = t.map(|v| map[v as usize]);
        if t[0] == t[1] || t[1] == t[2] || t[0] == t[2] {
            continue;
        }
        let mut k = t;
        k.sort_unstable();
        if seen.insert(k) {
            tris.push(t);
        }
    }
    (pos, tris)
}

pub fn directions(view: View) -> Vec<(f32, f32, f32)> {
    let mut v = Vec::new();
    match view {
        View::Side => v.extend([(90.0, 0.0, 0.0), (-90.0, 0.0, 0.0)]),
        View::Front => v.extend([(0.0, 0.0, 0.0), (180.0, 0.0, 0.0)]),
        View::Top => v.extend((0..4).map(|i| (0.0, 90.0, i as f32 * 90.0))),
        View::From(a, e) => {
            for da in [-12.0, 0.0, 12.0] {
                for de in [-8.0, 0.0, 8.0] {
                    v.push((a + da, (e + de).clamp(-90.0, 90.0), 0.0));
                }
            }
        }
        View::Auto => {
            for e in [-12.0, 0.0, 10.0, 20.0, 32.0, 46.0, 62.0] {
                for a in 0..36 {
                    v.push((a as f32 * 10.0, e, 0.0));
                }
            }
            v.extend((0..4).map(|i| (0.0, 90.0, i as f32 * 90.0)));
        }
    }
    v
}

fn roll(cam: &mut Cam, deg: f32) {
    cam.r = Mat3::from_rotation_z(deg.to_radians()) * cam.r;
}

/// All start directions sized to the reference box, best overlap first.
fn starts(m: &Model, r: &Reference, view: View, k: f32, pairs: &[Pair]) -> Vec<(f32, Cam)> {
    let (pos, tris) = rough(m);
    let few: Vec<Vec3> = pos.iter().step_by((pos.len() / 3000).max(1)).copied().collect();
    let mid = Vec2::new(r.img.w as f32, r.img.h as f32) * 0.5;
    let obj = r.hi - r.lo;
    let q = 90.0 / obj.max_element();
    let (w, h) = ((obj.x * q) as usize + 9, (obj.y * q) as usize + 9);
    let origin = r.lo - Vec2::splat(4.0 / q);
    let small: Vec<bool> = match &r.mask {
        Some(mask) => (0..w * h)
            .map(|i| {
                let p = (Vec2::new((i % w) as f32 + 0.5, (i / w) as f32 + 0.5)) / q + origin;
                p.x >= 0.0 && p.y >= 0.0 && (p.x as usize) < r.img.w && (p.y as usize) < r.img.h && mask[p.y as usize * r.img.w + p.x as usize]
            })
            .collect(),
        None => vec![],
    };
    let c = m.center();
    let mut v: Vec<(f32, Cam)> = directions(view)
        .into_par_iter()
        .map(|(a, e, ro)| {
            let mut cam = Cam::look(c, a, e, 1.0, k, Vec2::ZERO);
            roll(&mut cam, ro);
            if small.is_empty() {
                // Only pairs to go by: best size and place for this direction.
                let v: Vec<(Vec2, Vec2)> = pairs.iter().map(|(q, p)| (*q - mid, cam.project(*p).0)).collect();
                let n = v.len() as f32;
                let (ma, mb) = (v.iter().map(|x| x.0).sum::<Vec2>() / n, v.iter().map(|x| x.1).sum::<Vec2>() / n);
                let up: f32 = v.iter().map(|x| (x.0 - ma).dot(x.1 - mb)).sum();
                let dn: f32 = v.iter().map(|x| (x.1 - mb).length_squared()).sum();
                cam.s = (up / dn.max(1e-9)).max(1e-6);
                cam.shift = ma / cam.s - mb;
                cam.mid = mid;
                let e: f32 = pairs.iter().map(|(q, p)| cam.project(*p).0.distance(*q)).sum::<f32>() / n;
                return (-e / obj.length(), cam);
            }
            for _ in 0..3 {
                let (mut lo, mut hi) = (Vec2::INFINITY, Vec2::NEG_INFINITY);
                for p in &few {
                    let q = cam.project(*p).0;
                    lo = lo.min(q);
                    hi = hi.max(q);
                }
                let f = ((obj.x / (hi.x - lo.x).max(1e-9)) * (obj.y / (hi.y - lo.y).max(1e-9))).sqrt();
                cam.s *= f;
                let now = (lo + hi) * 0.5 * f;
                cam.shift += ((r.lo + r.hi) * 0.5 - mid - now) / cam.s;
            }
            cam.mid = mid;
            let mut t = cam;
            t.mid = (mid - origin) * q;
            t.s *= q;
            let b = draw_soup(&pos, &tris, &t, w, h);
            let (mut both, mut any) = (0, 0);
            for i in 0..w * h {
                let (a, b) = (small[i], b.tri[i] != NONE);
                both += usize::from(a && b);
                any += usize::from(a || b);
            }
            let mut score = both as f32 / any.max(1) as f32;
            for (q, p) in pairs {
                let d = cam.project(*p).0.distance(*q) / obj.length();
                score -= (d * 3.0).min(0.6) / pairs.len() as f32;
            }
            (score, cam)
        })
        .collect();
    v.sort_by(|a, b| b.0.total_cmp(&a.0));
    v
}

fn apart(a: &Cam, b: &Cam) -> f32 {
    let t = a.r * b.r.transpose();
    ((t.x_axis.x + t.y_axis.y + t.z_axis.z - 1.0) * 0.5).clamp(-1.0, 1.0).acos().to_degrees()
}

/// How far the camera depends on what it was found from: the one-sigma degrees when any one part is left
/// out of the fit, and the other cameras that explain the picture as well, found from a little to the side
/// and from `more`. The edges alone cannot tell: they only say how firm the camera is if the model is right.
fn doubts(m: &Model, r: &Reference, cam: &Cam, more: &[Cam], l: &Level, pairs: &[Pair], free: Free) -> (f32, Vec<Cam>) {
    let mut count: HashMap<u32, usize> = HashMap::new();
    let ss = samples(m, cam, l, true);
    for s in &ss {
        *count.entry(unit(m, s.piece)).or_insert(0) += 1;
    }
    let mut units: Vec<(u32, usize)> = count.into_iter().collect();
    units.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    units.truncate(12);
    let like = |c: &Cam| likeness(m, c, l, r, judge(m, c, l, r).0);
    // The same steps with nothing left out, so that only the difference counts.
    let (home, _, _) = refine(m, *cam, l, pairs, free, 5, 0.008, 0.0035);
    let now = like(cam).max(like(&home));
    let (parts, ends) = rayon::join(
        || {
            let sum: f32 = units
                .par_iter()
                .filter(|(_, n)| (ss.len() - n) * 3 >= ss.len())
                .map(|(u, _)| apart(&refine_but(m, *cam, l, pairs, free, 5, 0.008, 0.0035, &[*u]).0, &home).powi(2))
                .sum();
            let n = units.len() as f32;
            (sum * (n - 1.0) / n.max(1.0)).sqrt()
        },
        || {
            let (az, el, ro) = cam.angles();
            let mut from: Vec<Cam> = [(-12.0, 0.0), (-6.0, 0.0), (6.0, 0.0), (12.0, 0.0), (0.0, -12.0), (0.0, -6.0), (0.0, 6.0), (0.0, 12.0)]
                .iter()
                .map(|(da, de)| {
                    let mut c = Cam::look(cam.c, az + da, el + de, cam.s, cam.k, cam.mid);
                    roll(&mut c, ro);
                    Cam { r: c.r, ..*cam }
                })
                .collect();
            from.extend(more);
            let mut ends: Vec<(f32, Cam)> = from
                .par_iter()
                .map(|c| {
                    let (c, _, _) = refine(m, *c, l, pairs, Free { lens: free.lens && c.k > 0.0, ..free }, 10, 0.03, 0.0035);
                    (like(&c), c)
                })
                .collect();
            ends.retain(|e| e.0 > now - ALIKE);
            ends.sort_by(|a, b| b.0.total_cmp(&a.0));
            ends.into_iter().map(|e| e.1).collect()
        },
    );
    (parts, ends)
}

pub fn solve(m: &Model, r: &Reference, view: View, lens: Lens, pairs: &[Pair]) -> Result<Solved, String> {
    let clock = Clock::new();
    if r.mask.is_none() && pairs.len() < 6 {
        return Err("without a clean outline the camera needs at least 6 --pairs".into());
    }
    let rad = m.size * 0.5;
    let fixed = matches!(view, View::Side | View::Front | View::Top);
    let mut lenses = Vec::new();
    if lens != Lens::Photo {
        lenses.push(0.0);
    }
    if lens != Lens::Drawing {
        lenses.push(0.28 / rad);
    }
    let low = Level::of(r, 260.0);
    let mut tries: Vec<(f32, f32, Cam)> = Vec::new();
    let keep = if fixed { 4 } else { 9 };
    for k in &lenses {
        let mut got: Vec<(f32, Cam)> = Vec::new();
        for (s, c) in starts(m, r, view, *k, pairs) {
            if got.iter().all(|g| apart(&g.1, &c) > 14.0) {
                got.push((s, c));
            }
            if got.len() == keep {
                break;
            }
        }
        tries.extend(got.iter().map(|(s, c)| (*s, 0.0, *c)));
    }
    clock.tell("directions");
    let stretched = |c: &Cam| c.g != Vec3::ONE;
    let wide = if r.place { r.img.w as f32 } else { 0.0 };
    let free = |c: &Cam| Free { turn: true, lens: c.k > 0.0, shape: if stretched(c) { LOOSE } else { 0.0 }, wide };
    // Short first pass for everyone, then only the promising ones go on.
    let slide = |t: &(f32, f32, Cam), f: Free, n: usize, a: f32, b: f32| {
        let (c, _, _) = refine(m, t.2, &low, pairs, f, n, a, b);
        let (fit, iou) = judge(m, &c, &low, r);
        let miss = pairs.iter().map(|(q, p)| (c.project(*p).0.distance(*q) * low.k / low.obj * 4.0).min(0.5)).sum::<f32>() / pairs.len().max(1) as f32;
        (likeness(m, &c, &low, r, fit) - miss, iou, c)
    };
    let run = |t: &(f32, f32, Cam), n: usize, a: f32, b: f32| slide(t, free(&t.2), n, a, b);
    let mut a: Vec<_> = tries.par_iter().map(|t| run(t, 8, 0.05, 0.012)).collect();
    a.sort_by(|x, y| y.0.total_cmp(&x.0));
    // The best drawing always gets its second look.
    if let Some(i) = a.iter().position(|x| x.2.k == 0.0).filter(|i| *i > 5) {
        a.swap(5, i);
    }
    a.truncate(6);
    let mut a: Vec<_> = a.par_iter().map(|t| run(t, 10, 0.02, 0.005)).collect();
    // A model that is too tall or too long bends the camera instead. So each gets a try with its
    // proportions free, and keeps it when the picture is explained clearly better.
    if !fixed || lens == Lens::Photo {
        let long: Vec<_> = tries.iter().chain(&a).collect();
        let long: Vec<_> = long.par_iter().map(|t| slide(t, Free { shape: LOOSE, ..free(&t.2) }, 14, 0.05, 0.005)).collect();
        let top = a.iter().map(|t| t.0).fold(f32::MIN, f32::max);
        a.extend(long.into_iter().filter(|s| s.0 > top + 0.06));
    }
    a.sort_by(|x, y| y.0.total_cmp(&x.0));
    if a.is_empty() {
        return Err("no viewing direction could be tried".into());
    }
    let mut best = a[0];
    // A drawing is the simpler story: prefer it when it explains the picture as well.
    if best.2.k > 0.0 && lens == Lens::Auto {
        // A very long lens is a drawing whose model is a little off, more often than a photo.
        let give = if best.2.k * rad < 0.13 { 0.15 } else { 0.015 };
        if let Some(o) = a.iter().filter(|x| x.2.k == 0.0 && apart(&x.2, &best.2) < 12.0).find(|x| x.0 > best.0 - give) {
            best = *o;
        }
    }
    let mut rival = a.iter().filter(|x| apart(&x.2, &best.2) > 15.0 && x.0 > best.0 - 0.04).map(|x| (x.2.angles().0, x.2.angles().1, x.0)).next();
    let mut more: Vec<Cam> = Vec::new();
    for x in a.iter().filter(|x| x.0 > best.0 - 2.0 * ALIKE && apart(&x.2, &best.2) > 4.0) {
        if more.len() < 3 && more.iter().all(|c| apart(c, &x.2) > 4.0) {
            more.push(x.2);
        }
    }
    clock.tell("sliding");
    let high = Level::of(r, 1e9);
    let (mut cam, mut deg, mut scale) = refine(m, best.2, &high, pairs, free(&best.2), 7, 0.010, 0.0035);
    if let Some((c, d, s)) = undrag(m, r, cam, &high, pairs, free(&best.2)) {
        (cam, deg, scale) = (c, d, s);
        clock.tell("leaving parts out");
    }
    let (mut fit, mut iou) = judge(m, &cam, &high, r);
    // A drawing is nearly always square to the object.
    let mut square = false;
    if cam.k == 0.0 {
        let (az, el, ro) = cam.angles();
        let near = |v: f32| (v / 90.0).round() * 90.0;
        if (el - near(el)).abs() < 2.5 && ((az - near(az)).abs() < 2.5 || near(el) != 0.0) {
            let mut c = cam;
            let (ta, te) = if near(el) == 0.0 { (near(az), 0.0) } else { (0.0, near(el)) };
            let base = Cam::look(cam.c, ta, te, cam.s, 0.0, cam.mid);
            c.r = base.r;
            if near(el) != 0.0 {
                let a = (0..4).map(|i| { let mut t = base; roll(&mut t, i as f32 * 90.0); t }).min_by(|x, y| apart(x, &cam).total_cmp(&apart(y, &cam))).unwrap();
                c.r = a.r;
            }
            let _ = ro;
            if apart(&c, &cam) < 3.0 {
                let f = Free { turn: false, lens: false, shape: 0.0, wide };
                let (c, _, sc) = refine(m, c, &high, pairs, f, 6, 0.010, 0.0035);
                let (fi, io) = judge(m, &c, &high, r);
                if fi > fit - 0.03 {
                    (cam, deg, scale, fit, iou, square) = (c, 0.0, sc, fi, io, true);
                }
            }
        }
    }
    clock.tell("exact camera");
    // Is the whole thing stretched one way?
    let f = Free { turn: cam.k > 0.0, lens: cam.k > 0.0, shape: 0.03, wide };
    let mid = Level::of(r, 420.0);
    let (c, _, _) = refine(m, cam, &mid, pairs, f, 8, 0.02, 0.0045);
    let (was, _) = judge(m, &cam, &mid, r);
    let (now, _) = judge(m, &c, &mid, r);
    let (fi, io) = if now > was + 0.05 && !stretched(&cam) { judge(m, &c, &high, r) } else { (0.0, 0.0) };
    let g = c.g / (c.g.x * c.g.y * c.g.z).cbrt();
    if fi > fit + 0.06 && (g.max_element() / g.min_element() - 1.0) > 0.008 {
        (cam, fit, iou) = (c, fi, io);
    }
    clock.tell("proportions");
    // How far would the camera go if the proportions were not to be trusted? A wrong height can hide
    // in a tilted camera, and then the direction is only as good as the model.
    let sway = if !square && r.mask.is_some() {
        let f = Free { turn: true, lens: cam.k > 0.0, shape: LOOSE, wide };
        let (c, _, _) = refine(m, cam, &mid, pairs, f, 10, 0.03, 0.0045);
        apart(&c, &cam)
    } else {
        0.0
    };
    let (parts, ends) = if square { (0.0, vec![]) } else { doubts(m, r, &cam, &more, &mid, pairs, free(&cam)) };
    // One from quite another side is told as such, not as an error.
    let far = ends.iter().map(|c| apart(c, &cam)).filter(|d| *d < 15.0).fold(0.0, f32::max);
    let edges = deg;
    let open = [edges, parts, far * 0.5, sway * 0.5];
    deg = open.iter().copied().fold(0.0, f32::max);
    let mut near: Vec<Cam> = Vec::new();
    for c in &ends {
        if near.len() < 3 && apart(c, &cam) > 1.0 && near.iter().all(|n| apart(n, c) > 1.0) {
            near.push(*c);
        }
    }
    if let Some(c) = near.iter().find(|c| apart(c, &cam) > 2.0 * OPEN).filter(|_| rival.is_none()) {
        rival = Some((c.angles().0, c.angles().1, judge(m, c, &mid, r).0));
    }
    clock.tell("doubts");
    let miss = pairs.iter().map(|(q, p)| cam.project(*p).0.distance(*q)).fold(0.0, f32::max) / (r.hi - r.lo).length();
    let (sure, why) = if r.mask.is_some() && (iou < 0.80 || fit < 0.30) || r.mask.is_none() && fit < 0.35 {
        ("not solved", format!("the best view found covers {:.0}% of the outline area and only {:.0}% of the edges line up", iou * 100.0, fit * 100.0))
    } else if miss > 0.06 {
        ("not solved", format!("one of the --pairs is {:.0}% of the object size away from where the model puts it; check that pair", miss * 100.0))
    } else if edges > 4.0 || scale > 0.03 {
        ("not solved", format!("the edges leave the direction open by {edges:.1} degrees and the scale by {:.1}%", scale * 100.0))
    } else if sway > SWAY {
        ("weak", format!("a wrong height or width in the model could hide in this camera, which would then be off by {sway:.0} degrees or more"))
    } else if rival.is_some() || fit < 0.5 || iou < 0.9 {
        ("weak", if rival.is_some() { "another direction fits nearly as well".into() } else { format!("{:.0}% of the edges line up", fit * 100.0) })
    } else if deg > OPEN {
        ("weak", if deg == parts { format!("the direction rests on a few parts: leaving one out turns the camera by up to {:.0} degrees", deg * 2.0) } else { format!("nearby cameras up to {:.0} degrees away fit as well", deg * 2.0) })
    } else {
        ("good", format!("{:.0}% of the edges line up", fit * 100.0))
    };
    Ok(Solved { cam, fit, iou, deg, open, near, scale, rival, sure, why })
}
