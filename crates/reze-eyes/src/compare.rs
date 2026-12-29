//! Compares a model with a picture and says what is off, part by part.
use crate::image::Img;
use crate::raster::{draw, edges, surface, Buf, Cam, Samp};
use crate::refpic::{distance, lab_lin, label, Field, Pt, Reference};
use crate::scene::{color_word, hex, Model, NONE};
use crate::solve::Solved;
use glam::{Vec2, Vec3};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub struct Finding {
    /// Stable name for before/after matching: part, kind, axis.
    pub key: String,
    pub kind: &'static str,
    pub part: String,
    pub text: String,
    /// Meters; how large the difference is. For colors a share of the object size stands in.
    pub size: f32,
    /// Signed, along `axis`, as the model stands against the reference.
    pub signed: f32,
    pub percent: Option<f32>,
    pub axis: Option<usize>,
    pub lo: Vec3,
    pub hi: Vec3,
    pub px: Vec2,
    pub sure: &'static str,
    pub also: Option<String>,
    pub fix: Option<Value>,
}

pub struct Report {
    pub findings: Vec<Finding>,
    /// Mean distance between the outlines, share of the object size.
    pub outline_error: f32,
    pub overlap: f32,
    pub edges_ok: f32,
    /// Real meters per model meter.
    pub unit: f32,
    pub samples: Vec<(Samp, Vec2, bool)>,
}

/// Below this (model units) nothing is said: 0.4% of the size on a drawing, 0.65% on a photo, plus one pixel.
pub fn smallest(m: &Model, r: &Reference, cam: &Cam) -> f32 {
    m.size * (if cam.k == 0.0 { 0.004 } else { 0.0065 } + 1.0 / (r.hi - r.lo).length())
}

const AX: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];

pub fn len_text(m: f32) -> String {
    let a = m.abs();
    if a >= 1.0 {
        format!("{a:.2} m")
    } else if a >= 0.1 {
        format!("{:.0} cm", a * 100.0)
    } else if a >= 0.01 {
        format!("{:.1} cm", a * 100.0)
    } else {
        format!("{:.1} mm", a * 1000.0)
    }
}

/// Movement of the two box faces per axis: lo xyz, hi xyz (reference minus model, meters).
#[derive(Clone, Copy, Default, Debug)]
struct Shape([f32; 6]);

impl Shape {
    fn at(&self, p: Vec3, lo: Vec3, hi: Vec3) -> Vec3 {
        let t = ((p - lo) / (hi - lo).max(Vec3::splat(1e-6))).clamp(Vec3::ZERO, Vec3::ONE);
        let l = Vec3::new(self.0[0], self.0[1], self.0[2]);
        let h = Vec3::new(self.0[3], self.0[4], self.0[5]);
        l + (h - l) * t
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Move,
    Hi,
    Lo,
    Size,
}

const KINDS: [(Kind, [f32; 2], f32); 4] = [(Kind::Move, [1.0, 1.0], 0.0), (Kind::Hi, [0.0, 1.0], 0.012), (Kind::Lo, [1.0, 0.0], 0.012), (Kind::Size, [-0.5, 0.5], 0.012)];

struct Fit {
    shape: Shape,
    terms: Vec<(Kind, usize, f32)>,
    also: Option<(Kind, usize, f32)>,
    before: f32,
    after: f32,
    n: usize,
}

/// One thing to test: a part, a piece of it or one rim of sharp edges.
struct Feature {
    name: String,
    lo: Vec3,
    hi: Vec3,
    ids: Vec<u32>,
    opening: bool,
}

struct Ctx<'a> {
    m: &'a Model,
    cam: Cam,
    all: &'a Field,
    ss: &'a [Samp],
    obj: f32,
    /// Smallest difference worth a word, meters.
    floor: f32,
    /// Which model edges already sit on a picture edge here (two at most).
    owner: Vec<[u32; 2]>,
}

/// A sharp rim, or else the piece the edge belongs to.
fn owner_id(s: &Samp) -> u32 {
    if s.group != NONE { s.group } else { s.piece | 0x8000_0000 }
}

/// Picture edges that model edges already lie on. Nothing else may be moved onto them.
fn owners(ss: &[Samp], all: &Field, near: f32) -> Vec<[u32; 2]> {
    let mut share: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    let hit: Vec<bool> = ss.iter().map(|s| all.find(s.q, s.n).is_some_and(|(_, d)| d < near)).collect();
    for (s, h) in ss.iter().zip(&hit) {
        let e = share.entry(owner_id(s)).or_default();
        e.0 += u32::from(*h);
        e.1 += 1;
    }
    let mut v = vec![[NONE; 2]; all.w * all.h];
    for (s, h) in ss.iter().zip(&hit) {
        let id = owner_id(s);
        let (a, n) = share[&id];
        if !*h || a * 100 < n * 62 {
            continue;
        }
        let r = near.ceil() as i32;
        for dy in -r..=r {
            for dx in -r..=r {
                let (x, y) = (s.q.x as i32 + dx, s.q.y as i32 + dy);
                if x < 0 || y < 0 || x >= all.w as i32 || y >= all.h as i32 {
                    continue;
                }
                let o = &mut v[y as usize * all.w + x as usize];
                if o[0] == NONE || o[0] == id {
                    o[0] = id;
                } else {
                    o[1] = id;
                }
            }
        }
    }
    v
}

/// One way a feature can differ, with the picture motion of every point per meter.
struct Term {
    kind: Kind,
    axis: usize,
    toll: f32,
    dirs: [f32; 2],
    go: Vec<Vec2>,
    top: f32,
}

pub(crate) const MIN_FIT_SAMPLES: usize = 16;

impl Ctx<'_> {
    /// Tests whether this feature sits elsewhere in the reference, on top of `up`.
    /// Tries every plain move of its box over a range of sizes and keeps the fewest that explain the picture.
    fn fit(&self, f: &Feature, up: &dyn Fn(Vec3) -> Vec3) -> Option<Fit> {
        if f.ids.len() < MIN_FIT_SAMPLES {
            return None;
        }
        let step = (f.ids.len() / 380).max(1);
        let pts: Vec<(Vec3, Vec2, Vec2)> = f
            .ids
            .iter()
            .step_by(step)
            .map(|i| {
                let s = &self.ss[*i as usize];
                (s.p, s.q + self.cam.motion(s.p, up(s.p)), s.n)
            })
            .collect();
        let n = pts.len() as f32;
        let mut mine: Vec<u32> = f.ids.iter().map(|i| owner_id(&self.ss[*i as usize])).collect();
        mine.sort_unstable();
        mine.dedup();
        let spot = |q: Vec2, k: Vec2, tau: f32| -> Option<(Pt, f32)> {
            let (e, d) = self.all.find(q, k)?;
            if d >= tau {
                return None;
            }
            let o = self.owner[(e.q.y as usize).min(self.all.h - 1) * self.all.w + (e.q.x as usize).min(self.all.w - 1)];
            let free = o[0] == NONE || o.iter().any(|v| *v != NONE && mine.binary_search(v).is_ok());
            free.then_some((e, d))
        };
        let wide = (self.obj * 0.012).max(4.0);
        let fine = (self.obj * 0.005).max(2.2);
        let own = f.hi - f.lo;
        // The possible terms.
        let mut terms: Vec<Term> = Vec::new();
        for axis in 0..3 {
            for (kind, dirs, toll) in KINDS {
                if kind != Kind::Move && own[axis] < 0.004 * self.m.size {
                    continue;
                }
                let mut s = Shape::default();
                s.0[axis] = dirs[0];
                s.0[axis + 3] = dirs[1];
                let go: Vec<Vec2> = pts.iter().map(|(p, _, _)| self.cam.motion(*p, s.at(*p, f.lo, f.hi))).collect();
                let mut across: Vec<f32> = go.iter().zip(&pts).map(|(g, p)| g.dot(p.2).abs()).collect();
                across.sort_by(f32::total_cmp);
                // It has to show: a move along the line of sight or along the edges does not.
                let top = across[across.len() * 95 / 100];
                if top * self.m.size * 0.02 < 1.5 {
                    continue;
                }
                terms.push(Term { kind, axis, toll, dirs, go, top });
            }
        }
        let cost = |at: &[Vec2], t: Option<(&Term, f32)>, tau: f32| -> f32 {
            let mut c = 0.0;
            for (i, (_, _, k)) in pts.iter().enumerate() {
                let q = t.map_or(at[i], |(t, x)| at[i] + t.go[i] * x);
                c += spot(q, *k, tau).map_or(1.0, |(_, d)| d / tau);
            }
            c / n
        };
        let reach = |t: &Term| {
            let far = 0.08 * self.m.size;
            // Nothing may shrink to less than half or pass far beyond itself.
            if t.kind == Kind::Move { far.min(own.max_element() * 0.9 + 0.01 * self.m.size) } else { far.min(own[t.axis] * 0.55) }
        };
        let toll = |t: &Term, x: f32| t.toll + 0.12 * x.abs() / (0.08 * self.m.size);
        // Best size of one term from here: a coarse walk, then closing in.
        let search = |at: &[Vec2], t: &Term| -> (f32, f32) {
            let far = reach(t);
            let mut tops: Vec<(f32, f32)> = Vec::new();
            let grid = wide * 0.6 / t.top;
            let k = (far / grid).ceil().min(60.0) as i32;
            for i in -k..=k {
                let x = (i as f32 * grid).clamp(-far, far);
                tops.push((cost(at, Some((t, x)), wide) + toll(t, x), x));
            }
            tops.sort_by(|a, b| a.0.total_cmp(&b.0));
            tops.truncate(2);
            let mut best = (f32::MAX, 0.0);
            for (_, mut x) in tops {
                let mut c = cost(at, Some((t, x)), fine) + toll(t, x);
                let mut s = grid * 0.5;
                while s * t.top > 0.25 {
                    let (a, b) = ((x - s).max(-far), (x + s).min(far));
                    let (ca, cb) = (cost(at, Some((t, a)), fine) + toll(t, a), cost(at, Some((t, b)), fine) + toll(t, b));
                    if ca < c && ca <= cb {
                        (c, x) = (ca, a);
                    } else if cb < c {
                        (c, x) = (cb, b);
                    } else {
                        s *= 0.5;
                    }
                }
                if c < best.0 {
                    best = (c, x);
                }
            }
            best
        };
        let start: Vec<Vec2> = pts.iter().map(|p| p.1).collect();
        let still = cost(&start, None, fine);
        // Most of it is where it should be: nothing to say here.
        if still < 0.2 {
            return None;
        }
        let mut at = start.clone();
        let mut chosen: Vec<(usize, f32)> = Vec::new();
        let mut also = None;
        let mut now = still;
        for depth in 0..3 {
            let mut v: Vec<(f32, f32, usize)> = terms
                .iter()
                .enumerate()
                .filter(|(_, t)| !chosen.iter().any(|(c, _)| terms[*c].axis == t.axis && (terms[*c].kind == t.kind || terms[*c].kind == Kind::Move || t.kind == Kind::Move || terms[*c].kind == Kind::Size || t.kind == Kind::Size)))
                .map(|(i, t)| {
                    let (c, x) = search(&at, t);
                    (c, x, i)
                })
                .collect();
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            let Some((c, x, i)) = v.first().copied() else { break };
            if now - c < 0.12 || x.abs() < self.floor * 0.5 {
                break;
            }
            if depth == 0 {
                also = v.iter().skip(1).find(|o| o.0 < c + 0.03 && terms[o.2].axis != terms[i].axis).map(|o| (terms[o.2].kind, terms[o.2].axis, o.1));
            }
            chosen.push((i, x));
            let settle = |chosen: &[(usize, f32)]| -> Vec<Vec2> { start.iter().enumerate().map(|(k, q)| *q + chosen.iter().map(|(t, x)| terms[*t].go[k] * *x).sum::<Vec2>()).collect() };
            // Exact sizes: least squares across the edges, all terms together.
            for _ in 0..6 {
                let q = settle(&chosen);
                let m = chosen.len();
                let (mut a, mut b) = (vec![0f64; m * m], vec![0f64; m]);
                for (k, (_, _, nn)) in pts.iter().enumerate() {
                    let Some((e, _)) = spot(q[k], *nn, fine) else { continue };
                    let r = nn.dot(e.q - q[k]);
                    let w = 1.0 / (1.0 + (r / (0.4 * fine)).powi(2)).powi(2);
                    let row: Vec<f32> = chosen.iter().map(|(t, _)| terms[*t].go[k].dot(*nn)).collect();
                    for i in 0..m {
                        for j in 0..m {
                            a[i * m + j] += (w * row[i] * row[j]) as f64;
                        }
                        b[i] += (w * row[i] * r) as f64;
                    }
                }
                for i in 0..m {
                    a[i * m + i] = a[i * m + i] * 1.001 + 1e-6;
                }
                let Some(d) = crate::solve::solve_sym(a, b) else { break };
                for (c, d) in chosen.iter_mut().zip(d) {
                    c.1 += (d as f32).clamp(-0.01 * self.m.size, 0.01 * self.m.size);
                }
            }
            at = settle(&chosen);
            now = cost(&at, None, fine);
        }
        // Edges that all run one way are easily laid on a wrong line.
        let lead = pts.iter().map(|p| if p.2.x < 0.0 { -p.2 } else { p.2 }).sum::<Vec2>().normalize_or(Vec2::X);
        let one_way = pts.iter().filter(|p| p.2.dot(lead).abs() > 0.96).count() as f32 > 0.92 * n;
        let most = if one_way { 0.25 } else { 0.5 };
        let mut shape = Shape::default();
        let mut out = Vec::new();
        for (i, x) in &chosen {
            let t = &terms[*i];
            shape.0[t.axis] += t.dirs[0] * x;
            shape.0[t.axis + 3] += t.dirs[1] * x;
            if x.abs() > self.floor {
                out.push((t.kind, t.axis, *x));
            }
        }
        // The exact step may slide past what the search allows. A part that all but vanishes was laid
        // on the edges of something else.
        if (0..3).any(|a| own[a] > 0.004 * self.m.size && own[a] + shape.0[a + 3] - shape.0[a] < 0.4 * own[a]) {
            return None;
        }
        // A box that got shorter has nothing beyond its new end. Edges still there say it did not.
        let mut beyond = (0, 0);
        for (kind, a, _) in &out {
            if *kind == Kind::Move {
                continue;
            }
            let (lo, hi) = (f.lo[*a] + shape.0[*a], f.hi[*a] + shape.0[*a + 3]);
            let slack = 0.1 * own[*a].min(hi - lo).max(0.0);
            for (k, (p, q, nn)) in pts.iter().enumerate() {
                let g = self.cam.motion(*p, AX[*a]).normalize_or_zero();
                if (p[*a] < lo - slack || p[*a] > hi + slack) && g.dot(*nn).abs() < 0.35 && k < pts.len() {
                    beyond.1 += 1;
                    beyond.0 += usize::from(spot(*q, *nn, fine).is_some_and(|(_, d)| d < 0.5 * fine));
                }
            }
        }
        if beyond.1 >= 6 && beyond.0 * 10 > beyond.1 * 3 {
            return None;
        }
        if out.is_empty() || now > most || still - now < 0.2 {
            return None;
        }
        Some(Fit { shape, terms: out, also, before: still, after: now, n: pts.len() })
    }
}

fn word_move(a: usize, model_minus_ref: f32) -> &'static str {
    match (a, model_minus_ref > 0.0) {
        (0, true) => "too far to the left (+x)",
        (0, false) => "too far to the right (-x)",
        (1, true) => "too high",
        (1, false) => "too low",
        (2, true) => "too far forward (+z)",
        (_, _) => "too far back (-z)",
    }
}

fn say(name: &str, k: Kind, a: usize, x: f32, unit: f32, own: Vec3, opening: bool) -> (String, Option<f32>) {
    let off = -x * unit;
    let len = own[a] * unit;
    let flat = own.x < own.z;
    let size_word = |big: bool| match (a, big) {
        (1, true) => "too tall",
        (1, false) => "not tall enough",
        (2, true) if !(opening && flat) => "too long",
        (2, false) if !(opening && flat) => "too short",
        (_, true) => "too wide",
        (_, false) => "too narrow",
    };
    let change = |grow: f32| {
        let want = (len + grow * unit).max(1e-6);
        (100.0 * (len - want) / want, want)
    };
    match k {
        Kind::Move => (format!("{name} is {} {}", len_text(off), word_move(a, off)), None),
        Kind::Hi | Kind::Lo => {
            let face = match (a, k) {
                (0, Kind::Hi) => "left (+x) side",
                (0, _) => "right (-x) side",
                (1, Kind::Hi) => "top",
                (1, _) => "bottom",
                (_, Kind::Hi) => "front (+z) end",
                _ => "rear (-z) end",
            };
            let (pc, want) = change(if k == Kind::Hi { x } else { -x });
            (
                format!("{face} of {name} is {} {}: it is {} {} ({}, should be {})", len_text(off), word_move(a, off), pct(pc), size_word(pc > 0.0), len_text(len), len_text(want)),
                Some(pc),
            )
        }
        Kind::Size => {
            let (pc, want) = change(x);
            (format!("{name} is {} {} ({}, should be {}: {} off)", pct(pc), size_word(pc > 0.0), len_text(len), len_text(want), len_text(off)), Some(pc))
        }
    }
}

fn pct(p: f32) -> String {
    if p.abs() < 9.95 { format!("{:.1}%", p.abs()) } else { format!("{:.0}%", p.abs()) }
}

fn span(lo: Vec3, hi: Vec3) -> String {
    format!("x {:.2}..{:.2}, y {:.2}..{:.2}, z {:.2}..{:.2}", lo.x, hi.x, lo.y, hi.y, lo.z, hi.z)
}

fn side_of(lo: Vec3, hi: Vec3, olo: Vec3, ohi: Vec3) -> &'static str {
    let s = hi - lo;
    let a = if s.x <= s.y && s.x <= s.z { 0 } else if s.z <= s.y { 2 } else { 1 };
    let up = (lo + hi)[a] > (olo + ohi)[a];
    match (a, up) {
        (0, true) => "left side",
        (0, false) => "right side",
        (1, true) => "top",
        (1, false) => "underside",
        (_, true) => "front",
        _ => "rear",
    }
}

pub struct Size {
    pub axis: usize,
    pub meters: f32,
}

pub fn compare(m: &Model, r: &Reference, sol: &Solved, size: Option<&Size>) -> Report {
    let cam = sol.cam;
    let (w, h) = (r.img.w, r.img.h);
    let b = draw(m, &cam, w, h);
    let obj = (r.hi - r.lo).length();
    let ss = edges(m, &cam, &b, (obj / 420.0).max(1.2), true);
    let floor = smallest(m, r, &cam);
    let ctx = Ctx { m, cam, all: &r.all, ss: &ss, obj, floor, owner: owners(&ss, &r.all, (0.0022 * obj).max(1.6)) };
    let mut out: Vec<Finding> = Vec::new();

    // Real size and overall proportions.
    let g = cam.g / (cam.g.x * cam.g.y * cam.g.z).cbrt();
    let mut unit = 1.0;
    if let (Some(s), Some(mask)) = (size, &r.mask) {
        let (a, bx) = (spread_along(m, &cam, s.axis, |i| mask[i], w, h), spread_along(m, &cam, s.axis, |i| b.tri[i] != NONE, w, h));
        let len = (m.hi - m.lo)[s.axis];
        let there = len * if bx > 0.0 { a / bx } else { 1.0 };
        unit = s.meters / there.max(1e-9);
        let off = 1.0 / unit - 1.0;
        if off.abs() > 0.01 {
            out.push(Finding {
                key: "whole|scale".into(),
                kind: "scale",
                part: "whole model".into(),
                text: format!("the whole model is {} too {}: scale it by {:.4} (its {} is {}, should be {})", pct(off * 100.0), if off > 0.0 { "large" } else { "small" }, unit, ["width", "height", "length"][s.axis], len_text(there), len_text(s.meters)),
                size: (there - s.meters).abs(),
                signed: there - s.meters,
                percent: Some(off * 100.0),
                axis: Some(s.axis),
                lo: m.lo,
                hi: m.hi,
                px: (r.lo + r.hi) * 0.5,
                sure: sol.sure,
                also: None,
                fix: Some(json!({"scale_all": unit})),
            });
        }
    }
    if (g.max_element() / g.min_element() - 1.0) > 0.008 {
        let base = {
            let mut v = [g.x, g.y, g.z];
            v.sort_by(f32::total_cmp);
            v[1]
        };
        for a in 0..3 {
            let f = g[a] / base;
            if (f - 1.0).abs() < 0.008 {
                continue;
            }
            let len = (m.hi - m.lo)[a];
            let off = 100.0 * (1.0 / f - 1.0);
            let word = [["too narrow", "too wide"], ["too low", "too tall"], ["too short", "too long"]][a][usize::from(off > 0.0)];
            out.push(Finding {
                key: format!("whole|stretch|{a}"),
                kind: "proportion",
                part: "whole model".into(),
                text: format!("the whole model is {} {word} for its other sizes ({}, should be {})", pct(off), len_text(len * unit), len_text(len * f * unit)),
                size: len * (1.0 - f).abs() * unit,
                signed: len * (1.0 - f) * unit,
                percent: Some(off),
                axis: Some(a),
                lo: m.lo,
                hi: m.hi,
                px: (r.lo + r.hi) * 0.5,
                sure: sol.sure,
                also: None,
                fix: Some(json!({"scale_axis": (["x", "y", "z"][a]), "by": f})),
            });
        }
    }

    // Parts, then their pieces, then single rims, each on top of what is already explained.
    let mut by_part: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut by_piece: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut by_group: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (i, s) in ss.iter().enumerate() {
        by_part.entry(m.pieces[s.piece as usize].part).or_default().push(i as u32);
        by_piece.entry(s.piece).or_default().push(i as u32);
        if s.group != NONE {
            by_group.entry(s.group).or_default().push(i as u32);
        }
    }
    let groups_in = |p: u32| by_group.keys().filter(|g| m.groups[**g as usize].0 == p).count();
    let done: Vec<(Vec<(u32, Vec3)>, Vec<Finding>)> = by_part
        .par_iter()
        .map(|(part, ids)| {
            let p = &m.parts[*part as usize];
            let f = Feature { name: p.name.clone(), lo: p.lo, hi: p.hi, ids: ids.clone(), opening: false };
            let zero = |_: Vec3| Vec3::ZERO;
            let mut found = Vec::new();
            let top = ctx.fit(&f, &zero);
            if let Some(t) = &top {
                tell(&ctx, &f, t, unit, sol, &mut found);
            }
            let from_part = |q: Vec3| top.as_ref().map_or(Vec3::ZERO, |t| t.shape.at(q, p.lo, p.hi));
            let pieces: Vec<u32> = by_piece.keys().copied().filter(|x| m.pieces[*x as usize].part == *part).collect();
            let mut moved: Vec<(u32, Vec3)> = Vec::new();
            for pc in &pieces {
                let pi = &m.pieces[*pc as usize];
                let ids = &by_piece[pc];
                let f = Feature { name: m.piece_name(*pc), lo: pi.lo, hi: pi.hi, ids: ids.clone(), opening: false };
                let mid = if m.pieces_in(*part) > 1 { ctx.fit(&f, &from_part) } else { None };
                if let Some(t) = &mid {
                    tell(&ctx, &f, t, unit, sol, &mut found);
                }
                let from_piece = |q: Vec3| from_part(q) + mid.as_ref().map_or(Vec3::ZERO, |t| t.shape.at(q, pi.lo, pi.hi));
                let mut rims: BTreeMap<u32, (Vec3, Vec3, Fit)> = BTreeMap::new();
                if groups_in(*pc) > 1 {
                    for (g, ids) in by_group.iter().filter(|(g, _)| m.groups[**g as usize].0 == *pc) {
                        let (_, lo, hi, hard) = m.groups[*g as usize];
                        // Too small, only rounded, or simply the rim of the piece itself.
                        let (d, dp) = (hi - lo, pi.hi - pi.lo);
                        let full = (0..3).filter(|a| d[*a] > 0.8 * dp[*a] && dp[*a] > 0.0).count();
                        if d.length() < 0.03 * m.size || !hard || full >= 2 {
                            continue;
                        }
                        let c = (lo + hi) * 0.5;
                        let q = cam.project(c).0;
                        let deep = if q.x >= 0.0 && q.y >= 0.0 && (q.x as usize) < w && (q.y as usize) < h {
                            let o = q.y as usize * w + q.x as usize;
                            b.tri[o] == NONE || m.tri_piece[b.tri[o] as usize] != *pc || b.depth[o] > ids.iter().map(|i| cam.view(ss[*i as usize].p).z).sum::<f32>() / ids.len() as f32 + 0.002 * m.size
                        } else {
                            false
                        };
                        let whole = (hi - lo).length() > 0.93 * (pi.hi - pi.lo).length();
                        let name = if whole {
                            f.name.clone()
                        } else {
                            format!("{} in {} ({})", if deep { "opening" } else { "detail" }, f.name, side_of(lo, hi, pi.lo, pi.hi))
                        };
                        let rf = Feature { name, lo, hi, ids: ids.clone(), opening: deep && !whole };
                        if let Some(t) = ctx.fit(&rf, &from_piece) {
                            tell(&ctx, &rf, &t, unit, sol, &mut found);
                            rims.insert(*g, (lo, hi, t));
                        }
                    }
                }
                for i in ids {
                    let s = &ss[*i as usize];
                    let mut d = from_piece(s.p);
                    if let Some((lo, hi, t)) = rims.get(&s.group) {
                        d += t.shape.at(s.p, *lo, *hi);
                    }
                    moved.push((*i, d));
                }
            }
            (moved, found)
        })
        .collect();
    let mut fixed = vec![Vec3::ZERO; ss.len()];
    for (mv, f) in done {
        for (i, d) in mv {
            fixed[i as usize] = d;
        }
        out.extend(f);
    }

    // What the outline still shows after that: bulges, dents, soft shapes.
    let after: Vec<Vec2> = ss.iter().zip(&fixed).map(|(s, d)| s.q + cam.motion(s.p, *d)).collect();
    let mut outline_error = 0.0;
    if r.mask.is_some() {
        let (mut sum, mut n) = (0.0, 0.0f32);
        for s in ss.iter().filter(|s| s.outline) {
            sum += r.outline.find(s.q, s.n).map_or(0.05 * obj, |(_, d)| d.min(0.05 * obj));
            n += 1.0;
        }
        outline_error = sum / n.max(1.0) / obj;
        let holes = holes(m, r, &cam, &b, floor, unit, sol, &mut out);
        let told = explained(r, &ss, &after, obj);
        outline_runs(m, r, &cam, &ss, &after, &holes, &told, obj, floor, unit, sol, &mut out);
        lone_areas(m, r, &cam, &b, &ss, &after, &told, obj, unit, &mut out);
    }
    if !r.line_art && r.mask.is_some() {
        colors(m, r, &cam, &b, unit, &mut out);
    }
    let known: Vec<String> = out.iter().map(|f| f.part.clone()).collect();
    absent(&ctx, r, &by_piece, &known, unit, &mut out);

    // One line per thing: a rim that says the same as its part is dropped.
    out.sort_by(|a, b| b.size.total_cmp(&a.size).then(a.key.cmp(&b.key)));
    let mut names: BTreeMap<String, usize> = BTreeMap::new();
    for f in &mut out {
        let n = names.entry(f.key.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            f.key = format!("{}#{}", f.key, n);
        }
    }
    let samples = ss.iter().zip(&after).map(|(s, a)| (*s, *a, r.all.find(s.q, s.n).is_some_and(|(_, d)| d < (0.006 * obj).max(2.0)))).collect();
    Report { findings: out, outline_error, overlap: sol.iou, edges_ok: sol.fit, unit, samples }
}

/// A line is only sure when every camera that explains the picture as well says the same. One that turns
/// around, or runs along another axis from there, gets both readings.
pub fn agree(rep: &mut Report, others: &[Report]) {
    let about = |f: &Finding| matches!(f.kind, "position" | "size") && f.axis.is_some();
    for f in rep.findings.iter_mut().filter(|f| about(f) && f.also.is_none()) {
        for o in others {
            let same = |g: &&Finding| about(g) && g.part == f.part && g.kind == f.kind;
            let (mine, any) = (o.findings.iter().filter(same).find(|g| g.axis == f.axis), o.findings.iter().find(same));
            let other = match (mine, any) {
                (Some(g), _) if g.signed * f.signed > 0.0 => continue,
                (Some(g), _) | (None, Some(g)) => g,
                (None, None) => {
                    // From there nothing is wrong with it.
                    if f.sure == "good" {
                        f.sure = "fair";
                    }
                    continue;
                }
            };
            f.also = Some(other.text.split("; at ").next().unwrap_or(&other.text).to_string());
            f.sure = "direction unclear";
            break;
        }
    }
}

/// Extent along the picture direction of a model axis, in pixels.
/// A camera is found from the model. While the model itself is clearly off, part of that can sit in
/// the camera unseen, however well the edges line up: then the camera is not a sure one.
pub fn doubt(m: &Model, s: &mut Solved, rep: &mut Report) {
    if s.sure != "good" || s.cam.k == 0.0 {
        return;
    }
    let whole = s.cam.g != Vec3::ONE;
    let off = |f: &&Finding| f.kind != "color" && f.kind != "proportion" && if f.kind == "scale" { !whole && f.percent.unwrap_or(0.0).abs() > 2.0 } else { f.size > 0.02 * m.size * rep.unit };
    let Some(f) = rep.findings.iter().find(off) else { return };
    s.sure = "weak";
    s.why = format!("{}, but the model is still {} off ({}), and a wrong size can hide in the camera: fix the largest differences, then compare again", s.why, len_text(f.size), f.part);
    for f in rep.findings.iter_mut().filter(|f| f.sure == "good") {
        f.sure = "fair";
    }
}

fn spread_along(m: &Model, cam: &Cam, axis: usize, on: impl Fn(usize) -> bool, w: usize, h: usize) -> f32 {
    let d = cam.motion(m.center(), AX[axis]).normalize_or(Vec2::X);
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for i in 0..w * h {
        if on(i) {
            let v = d.dot(Vec2::new((i % w) as f32, (i / w) as f32));
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    hi - lo
}

fn tell(c: &Ctx, f: &Feature, t: &Fit, unit: f32, sol: &Solved, out: &mut Vec<Finding>) {
    let own = f.hi - f.lo;
    let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    let mut px = Vec2::ZERO;
    for i in &f.ids {
        let s = &c.ss[*i as usize];
        lo = lo.min(s.p);
        hi = hi.max(s.p);
        px += s.q / f.ids.len() as f32;
    }
    for (i, (k, a, x)) in t.terms.iter().enumerate() {
        let (text, percent) = say(&f.name, *k, *a, *x, unit, own, f.opening);
        let also = t.also.filter(|_| i == 0).map(|(k, a, x)| say(&f.name, k, a, x, unit, own, f.opening).0);
        let strong = t.after < 0.3 && t.before - t.after > 0.25 && t.n >= 30 && sol.sure == "good";
        let sure = if also.is_some() { "direction unclear" } else if strong { "good" } else { "fair" };
        let ax = ["x", "y", "z"][*a];
        let fix = match k {
            Kind::Move => json!({"move": ax, "by_m": round(x * unit)}),
            Kind::Hi => json!({"move_face": format!("+{ax}"), "by_m": round(x * unit)}),
            Kind::Lo => json!({"move_face": format!("-{ax}"), "by_m": round(x * unit)}),
            Kind::Size => json!({"resize": ax, "by_m": round(x * unit)}),
        };
        out.push(Finding {
            key: format!("{}|{}|{ax}", f.name, if *k == Kind::Move { "place" } else { "size" }),
            kind: if *k == Kind::Move { "position" } else { "size" },
            part: f.name.clone(),
            text: format!("{text}; at {}", span(lo, hi)),
            size: x.abs() * unit,
            signed: -x * unit,
            percent,
            axis: Some(*a),
            lo,
            hi,
            px,
            sure,
            also,
            fix: Some(fix),
        });
    }
}

fn round(v: f32) -> f64 {
    (v as f64 * 1e4).round() / 1e4
}

#[allow(clippy::too_many_arguments)]
fn outline_runs(m: &Model, r: &Reference, cam: &Cam, ss: &[Samp], after: &[Vec2], holes: &[(Vec2, Vec2)], told: &[f32], obj: f32, floor: f32, unit: f32, sol: &Solved, out: &mut Vec<Finding>) {
    let (w, h) = (r.img.w as f32, r.img.h as f32);
    // Reference edges that some part, where it is or where it should be, already explains.
    let near = (0.004 * obj).max(2.0);
    let shade = Shade::of(r);
    // Signed: positive where the model reaches past the reference.
    let mut pts: Vec<(usize, f32, Vec2)> = Vec::new();
    for (i, s) in ss.iter().enumerate().filter(|(_, s)| s.outline) {
        let q = after[i];
        let edge = 3.0;
        if q.x < edge || q.y < edge || q.x > w - edge || q.y > h - edge {
            continue;
        }
        let Some((e, d)) = r.outline.find(q, s.n) else { continue };
        if d > 0.12 * obj || e.n.dot(s.n) < 0.3 {
            continue;
        }
        // A border without a real edge in the picture is a soft shadow, not the object.
        if r.guessed && !r.all.find(e.q, e.n).is_some_and(|(_, d)| d < 3.0) {
            continue;
        }
        // An edge is right here: the outline of the reference was picked out wrongly, not the model.
        if r.all.find(q, s.n).is_some_and(|(_, d)| d < near) || told[(e.q.y as usize).min(r.img.h - 1) * r.img.w + (e.q.x as usize).min(r.img.w - 1)] < near {
            continue;
        }
        if holes.iter().any(|(lo, hi)| q.cmpge(*lo).all() && q.cmple(*hi).all()) {
            continue;
        }
        let v = s.n.dot(q - e.q);
        if v < 0.0 && shade.at(r, (q + e.q) * 0.5) {
            continue;
        }
        if v.abs() / cam.scale_at(s.p) > floor && v.abs() > 0.5 * d {
            pts.push((i, v, e.q));
        }
    }
    // Neighbors on the same piece with the same sign form a run.
    let link = (obj * 0.012).max(4.0);
    let mut cells: std::collections::HashMap<(i32, i32), Vec<usize>> = Default::default();
    for (k, p) in pts.iter().enumerate() {
        let c = (ss[p.0].q / link).floor();
        cells.entry((c.x as i32, c.y as i32)).or_default().push(k);
    }
    let mut uf = crate::scene::Uf::new(pts.len());
    for (k, p) in pts.iter().enumerate() {
        let a = &ss[p.0];
        let c = (a.q / link).floor();
        for dy in -1..=1 {
            for dx in -1..=1 {
                for j in cells.get(&(c.x as i32 + dx, c.y as i32 + dy)).into_iter().flatten() {
                    let b = &ss[pts[*j].0];
                    if *j > k && b.piece == a.piece && (pts[*j].1 > 0.0) == (p.1 > 0.0) && a.q.distance(b.q) < link && a.n.dot(b.n) > 0.4 {
                        uf.join(k as u32, *j as u32);
                    }
                }
            }
        }
    }
    let mut runs: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for k in 0..pts.len() {
        runs.entry(uf.find(k as u32)).or_default().push(k);
    }
    for run in runs.values() {
        let (mut a, mut b) = (Vec2::INFINITY, Vec2::NEG_INFINITY);
        for k in run {
            a = a.min(ss[pts[*k].0].q);
            b = b.max(ss[pts[*k].0].q);
        }
        if (b - a).length() < 0.03 * obj || run.len() < 7 {
            continue;
        }
        let mut v: Vec<(f32, usize)> = run.iter().map(|k| (pts[*k].1.abs() / cam.scale_at(ss[pts[*k].0].p), *k)).collect();
        v.sort_by(|x, y| x.0.total_cmp(&y.0));
        let (peak, at) = v[(v.len() * 93 / 100).min(v.len() - 1)];
        let s = &ss[pts[at].0];
        // The surface there faces across the line of sight: this is its direction.
        let out_dir = ((cam.r.transpose() * Vec3::new(s.n.x, s.n.y, 0.0)) / cam.g).normalize_or_zero();
        let ax = if out_dir.y.abs() > 0.75 * out_dir.x.abs().max(out_dir.z.abs()) { 1 } else if out_dir.x.abs() > out_dir.z.abs() { 0 } else { 2 };
        let up = out_dir[ax] > 0.0;
        let past = pts[at].1 > 0.0;
        let dir = match (ax, up) {
            (0, true) => "left (+x)",
            (0, false) => "right (-x)",
            (1, true) => "top",
            (1, false) => "underside",
            (_, true) => "front (+z)",
            _ => "rear (-z)",
        };
        let name = m.piece_name(s.piece);
        let say = match (ax, up, past) {
            (1, true, true) => "is too high",
            (1, true, false) => "is too low",
            (1, false, true) => "hangs too low",
            (1, false, false) => "is too high",
            (_, _, true) => "sticks out too far",
            _ => "does not reach far enough",
        };
        let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for k in run {
            lo = lo.min(ss[pts[*k].0].p);
            hi = hi.max(ss[pts[*k].0].p);
        }
        let real = peak * unit;
        out.push(Finding {
            key: format!("{name}|outline|{dir}|{}", m.place(s.p)),
            kind: "outline",
            part: name.clone(),
            text: format!(
                "the {dir} outline of {name} {say} by up to {} (peak near x {:.2}, y {:.2}, z {:.2}); between {}",
                len_text(real), s.p.x, s.p.y, s.p.z, span(lo, hi)
            ),
            size: real,
            signed: if past == up { real } else { -real },
            percent: None,
            axis: Some(ax),
            lo,
            hi,
            px: s.q,
            sure: if sol.sure == "good" && run.len() > 14 { "good" } else { "fair" },
            also: None,
            fix: Some(json!({"push_surface": (["x", "y", "z"][ax]), "by_m": round(if past == up { -real } else { real }), "near": [round(s.p.x), round(s.p.y), round(s.p.z)]})),
        });
    }
}

/// Distance to the nearest picture edge that some model edge, in place or moved, already explains.
fn explained(r: &Reference, ss: &[Samp], after: &[Vec2], obj: f32) -> Vec<f32> {
    let near = (0.004 * obj).max(2.0);
    let (w, h) = (r.img.w, r.img.h);
    let mut told = vec![false; w * h];
    for (s, a) in ss.iter().zip(after) {
        let Some((e, d)) = r.all.find(*a, s.n) else { continue };
        if d >= near || a.x < 0.0 || a.y < 0.0 || a.x >= w as f32 || a.y >= h as f32 {
            continue;
        }
        // The top of a thing does not explain a bottom outline.
        if (s.outline || s.turn) && r.outline.find(e.q, s.n).is_some_and(|(o, d)| d < near && o.n.dot(s.n) < 0.0) {
            continue;
        }
        told[a.y as usize * w + a.x as usize] = true;
    }
    distance(&told, w, h)
}

/// Gray and darker than the ground, at the foot of the object, in a picture whose outline was guessed.
struct Shade {
    on: bool,
    tint: Vec2,
    light: f32,
    from: f32,
}

impl Shade {
    fn of(r: &Reference) -> Shade {
        let (w, h) = (r.img.w, r.img.h);
        let from = r.lo.y + 0.55 * (r.hi.y - r.lo.y);
        let (mut c, mut n) = (Vec3::ZERO, 0.0f32);
        if let Some(m) = &r.mask {
            for i in (from as usize).min(h) * w..w * h {
                if !m[i] {
                    c += r.lab[i];
                    n += 1.0;
                }
            }
        }
        c /= n.max(1.0);
        Shade { on: r.guessed && !r.line_art && n > 0.0, tint: Vec2::new(c.y, c.z), light: c.x, from }
    }
    fn at(&self, r: &Reference, q: Vec2) -> bool {
        if !self.on || q.x < 0.0 || q.y < self.from || q.x >= r.img.w as f32 || q.y >= r.img.h as f32 {
            return false;
        }
        let c = r.lab[q.y as usize * r.img.w + q.x as usize];
        c.x < self.light && Vec2::new(c.y, c.z).distance(self.tint) < 6.0
    }
}

/// Openings one can see through: their size and place against the reference.
fn holes(m: &Model, r: &Reference, cam: &Cam, b: &Buf, floor: f32, unit: f32, sol: &Solved, out: &mut Vec<Finding>) -> Vec<(Vec2, Vec2)> {
    let (w, h) = (r.img.w, r.img.h);
    let mask = r.mask.as_ref().unwrap();
    struct Hole {
        lo: Vec2,
        hi: Vec2,
        n: usize,
        open: bool,
    }
    let find = |on: Vec<bool>| -> (Vec<u32>, Vec<Hole>) {
        let (l, sizes) = label(&on, w, h);
        let mut v: Vec<Hole> = sizes.iter().map(|n| Hole { lo: Vec2::INFINITY, hi: Vec2::NEG_INFINITY, n: *n, open: false }).collect();
        for i in 0..w * h {
            if l[i] != NONE {
                let (x, y) = (i % w, i / w);
                let k = &mut v[l[i] as usize];
                k.lo = k.lo.min(Vec2::new(x as f32, y as f32));
                k.hi = k.hi.max(Vec2::new(x as f32 + 1.0, y as f32 + 1.0));
                k.open |= x == 0 || y == 0 || x + 1 == w || y + 1 == h;
            }
        }
        (l, v)
    };
    let (la, a) = find(b.tri.iter().map(|t| *t == NONE).collect());
    let (lb, c) = find(mask.iter().map(|t| !*t).collect());
    let least = (w * h) as f32 * 0.0004;
    let mut seen = Vec::new();
    for (i, o) in a.iter().enumerate() {
        if o.open || (o.n as f32) < least {
            continue;
        }
        let mut votes: BTreeMap<u32, usize> = BTreeMap::new();
        for p in 0..w * h {
            if la[p] == i as u32 && lb[p] != NONE {
                *votes.entry(lb[p]).or_insert(0) += 1;
            }
        }
        let Some((j, n)) = votes.into_iter().max_by_key(|v| v.1) else { continue };
        let t = &c[j as usize];
        if t.open || n * 2 < o.n || n * 2 < t.n {
            continue;
        }
        // Whose rim is it? The piece most often found just outside the hole.
        let mut rim: BTreeMap<u32, (usize, f32)> = BTreeMap::new();
        for y in (o.lo.y as usize).saturating_sub(2)..(o.hi.y as usize + 2).min(h) {
            for x in (o.lo.x as usize).saturating_sub(2)..(o.hi.x as usize + 2).min(w) {
                let p = y * w + x;
                if b.tri[p] != NONE && [p.saturating_sub(1), (p + 1).min(w * h - 1), p.saturating_sub(w), (p + w).min(w * h - 1)].iter().any(|q| la[*q] == i as u32) {
                    let e = rim.entry(m.tri_piece[b.tri[p] as usize]).or_insert((0, 0.0));
                    e.0 += 1;
                    e.1 += b.depth[p];
                }
            }
        }
        let Some((piece, (cnt, z))) = rim.into_iter().max_by_key(|v| v.1 .0) else { continue };
        let mid = (o.lo + o.hi) * 0.5;
        let at = cam.point(mid, z / cnt as f32);
        let name = format!("see-through opening in {} ({})", m.piece_name(piece), m.place(at));
        let mut said = false;
        for side in 0..2 {
            let dir = if side == 0 { Vec2::X } else { Vec2::Y };
            // The model axis that runs this way in the picture.
            let ax = (0..3).max_by(|p, q| cam.motion(at, AX[*p]).dot(dir).abs().total_cmp(&cam.motion(at, AX[*q]).dot(dir).abs())).unwrap_or(0);
            let run = cam.motion(at, AX[ax]).dot(dir);
            if run.abs() < 1e-6 {
                continue;
            }
            let (mine, want) = ((o.hi - o.lo).dot(dir), (t.hi - t.lo).dot(dir));
            let per = 1.0 / run.abs();
            let grow = (mine - want) * per;
            let shift = (mid - (t.lo + t.hi) * 0.5).dot(dir) / run;
            let sure = if sol.sure == "good" { "good" } else { "fair" };
            let ax_name = ["x", "y", "z"][ax];
            let mut put = |kind: &'static str, text: String, v: f32, percent: Option<f32>, fix: Value| {
                said = true;
                out.push(Finding {
                    key: format!("{name}|{kind}|{ax_name}"),
                    kind,
                    part: name.clone(),
                    text: format!("{text}; near x {:.2}, y {:.2}, z {:.2}", at.x, at.y, at.z),
                    size: v.abs() * unit,
                    signed: v * unit,
                    percent,
                    axis: Some(ax),
                    lo: at,
                    hi: at,
                    px: mid,
                    sure,
                    also: None,
                    fix: Some(fix),
                });
            };
            if grow.abs() > floor * 1.2 {
                let pc = 100.0 * (mine - want) / want.max(1.0);
                let word = match (side, grow > 0.0) {
                    (0, true) => "too wide",
                    (0, false) => "too narrow",
                    (_, true) => "too tall",
                    _ => "not tall enough",
                };
                put("size", format!("{name} is {} {word} ({}, should be {}: {} off)", pct(pc), len_text(mine * per * unit), len_text(want * per * unit), len_text(grow * unit)), grow, Some(pc), json!({"resize": ax_name, "by_m": round(-grow * unit)}));
            }
            if shift.abs() > floor * 1.2 {
                put("position", format!("{name} is {} {}", len_text(shift * unit), word_move(ax, shift)), shift, None, json!({"move": ax_name, "by_m": round(-shift * unit)}));
            }
        }
        let _ = said;
        let pad = Vec2::splat(4.0);
        seen.push((o.lo.min(t.lo) - pad, o.hi.max(t.hi) + pad));
    }
    seen
}

/// Areas only one of the two has, beyond what the moved edges explain.
#[allow(clippy::too_many_arguments)]
fn lone_areas(m: &Model, r: &Reference, cam: &Cam, b: &Buf, ss: &[Samp], after: &[Vec2], told: &[f32], obj: f32, unit: f32, out: &mut Vec<Finding>) {
    let (w, h) = (r.img.w, r.img.h);
    let mask = r.mask.as_ref().unwrap();
    let shade = Shade::of(r);
    let near = (0.004 * obj).max(2.0) + 1.0;
    let mut sharp = vec![false; w * h];
    for p in &r.all.pts {
        sharp[(p.q.y as usize).min(h - 1) * w + (p.q.x as usize).min(w - 1)] = true;
    }
    let sharp = distance(&sharp, w, h);
    for extra in [false, true] {
        let on: Vec<bool> = (0..w * h).map(|i| (b.tri[i] != NONE) == extra && mask[i] != extra).collect();
        let (lab, sizes) = label(&on, w, h);
        let not: Vec<bool> = on.iter().map(|v| !v).collect();
        let d = distance(&not, w, h);
        // How much of the free border of each area is a real edge: a soft shadow has none.
        let mut rim: BTreeMap<u32, (usize, usize)> = BTreeMap::new();
        let mut gray: BTreeMap<u32, usize> = BTreeMap::new();
        if extra && r.guessed {
            // Cut off along an edge the model has inside: the object blends into the background there.
            for i in 0..w * h {
                let (x, y) = (i % w, i / w);
                if lab[i] != NONE && x > 0 && y > 0 && x + 1 < w && y + 1 < h && [i - 1, i + 1, i - w, i + w].iter().any(|j| mask[*j]) {
                    let e = rim.entry(lab[i]).or_default();
                    e.0 += usize::from(told[i] >= near);
                    e.1 += 1;
                }
            }
        }
        if !extra && r.guessed {
            for i in 0..w * h {
                if lab[i] != NONE && shade.at(r, Vec2::new((i % w) as f32, (i / w) as f32)) {
                    *gray.entry(lab[i]).or_default() += 1;
                }
            }
            for i in 0..w * h {
                let (x, y) = (i % w, i / w);
                if lab[i] != NONE && x > 0 && y > 0 && x + 1 < w && y + 1 < h && [i - 1, i + 1, i - w, i + w].iter().any(|j| !mask[*j]) {
                    let e = rim.entry(lab[i]).or_default();
                    e.0 += usize::from(sharp[i] < 3.0);
                    e.1 += 1;
                }
            }
        }
        let mut info: BTreeMap<u32, (f32, usize, Vec2, Vec2)> = BTreeMap::new();
        for i in 0..w * h {
            if lab[i] == NONE || sizes[lab[i] as usize] < (obj * obj * 0.0006) as usize || rim.get(&lab[i]).is_some_and(|(a, n)| a * 2 < *n) || gray.get(&lab[i]).is_some_and(|n| n * 2 > sizes[lab[i] as usize]) {
                continue;
            }
            let q = Vec2::new((i % w) as f32, (i / w) as f32);
            let e = info.entry(lab[i]).or_insert((0.0, i, q, q));
            if d[i] > e.0 {
                e.0 = d[i];
                e.1 = i;
            }
            e.2 = e.2.min(q);
            e.3 = e.3.max(q);
        }
        for (thick, at, lo, hi) in info.values() {
            let q = Vec2::new((at % w) as f32, (at / w) as f32);
            // Edges near here were already said to be off by about this much.
            let told = ss.iter().zip(after).filter(|(s, _)| s.q.distance(q) < thick * 2.5 + 6.0).map(|(s, a)| s.q.distance(*a)).fold(0.0, f32::max);
            if *thick * 2.0 < 0.022 * obj || told > *thick * 1.2 || out.iter().any(|f| f.kind == "outline" && f.px.distance(q) < thick * 2.5 + 6.0) {
                continue;
            }
            let near = ss.iter().filter(|s| s.outline).min_by(|x, y| x.q.distance(q).total_cmp(&y.q.distance(q)));
            let Some(s) = near else { continue };
            let k = unit / cam.scale_at(s.p);
            let (sx, sy) = ((hi.x - lo.x) * k, (hi.y - lo.y) * k);
            let (name, text) = if extra {
                let n = m.piece_name(m.tri_piece[b.tri[*at] as usize]);
                let t = format!("{n} fills an area of about {} x {} where the reference shows nothing", len_text(sx), len_text(sy));
                (n, t)
            } else {
                let n = m.piece_name(s.piece);
                let t = format!("the reference has something about {} x {} that the model lacks, next to {n} (near x {:.2}, y {:.2}, z {:.2})", len_text(sx), len_text(sy), s.p.x, s.p.y, s.p.z);
                (n, t)
            };
            out.push(Finding {
                key: format!("{name}|{}|{}", if extra { "extra" } else { "missing" }, m.place(s.p)),
                kind: if extra { "extra" } else { "missing" },
                part: name,
                text,
                size: thick * 2.0 * k,
                signed: thick * 2.0 * k,
                percent: None,
                axis: None,
                lo: s.p,
                hi: s.p,
                px: q,
                sure: "fair",
                also: None,
                fix: None,
            });
        }
    }
}

/// Large color areas, after taking the picture's own light into account.
fn colors(m: &Model, r: &Reference, cam: &Cam, b: &Buf, unit: f32, out: &mut Vec<Finding>) {
    let (w, h) = (r.img.w, r.img.h);
    let same = |i: usize, j: usize| b.tri[j] != NONE && m.tri_piece[b.tri[j] as usize] == m.tri_piece[b.tri[i] as usize];
    let mask = r.mask.as_ref().unwrap();
    let mut reg: BTreeMap<u32, Vec<(Vec3, Vec3, f32, usize)>> = BTreeMap::new();
    for y in (4..h.saturating_sub(4)).step_by(2) {
        for x in (4..w.saturating_sub(4)).step_by(2) {
            let i = y * w + x;
            if b.tri[i] == NONE || !mask[i] || ![i - 4, i + 4, i - 4 * w, i + 4 * w].iter().all(|j| same(i, *j) && mask[*j]) {
                continue;
            }
            let (n, uv, mat) = surface(m, cam, b.tri[i], Vec2::new(x as f32 + 0.5, y as f32 + 0.5), b.depth[i]);
            if m.mats[mat as usize].see_through {
                continue;
            }
            let c = crate::raster::albedo(m, mat, uv);
            let n = if n.dot(cam.back()) < 0.0 { -n } else { n };
            reg.entry(m.tri_piece[b.tri[i] as usize]).or_default().push((r.lab[i], c, n.y, i));
        }
    }
    // Median reference color per piece against its own color.
    let need = ((r.hi - r.lo).length_squared() * 0.0006) as usize;
    let med = |mut v: Vec<f32>| {
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    };
    let rows: Vec<(u32, Vec3, Vec3, f32, f32, usize)> = reg
        .iter()
        .filter(|(_, v)| v.len() >= need.max(25))
        .map(|(p, v)| {
            let seen = Vec3::new(med(v.iter().map(|x| x.0.x).collect()), med(v.iter().map(|x| x.0.y).collect()), med(v.iter().map(|x| x.0.z).collect()));
            let own = v.iter().map(|x| x.1).sum::<Vec3>() / v.len() as f32;
            let mid = v.iter().map(|x| Vec2::new((x.3 % w) as f32, (x.3 / w) as f32)).sum::<Vec2>() / v.len() as f32;
            (*p, seen, lab_lin(own), v.iter().map(|x| x.2).sum::<f32>() / v.len() as f32, mid.y * w as f32 + mid.x, v.len())
        })
        .collect();
    if rows.len() < 2 {
        return;
    }
    // Light, exposure and tone curve shift all lightness together; saturation shrinks by one factor.
    let shift = med(rows.iter().map(|r| r.1.x - r.2.x).collect());
    let sat = {
        let v: Vec<f32> = rows.iter().filter(|r| Vec2::new(r.2.y, r.2.z).length() > 12.0).map(|r| Vec2::new(r.1.y, r.1.z).length() / Vec2::new(r.2.y, r.2.z).length()).collect();
        if v.len() < 2 { 0.9 } else { med(v).clamp(0.5, 1.3) }
    };
    for (p, seen, own, _, _, n) in &rows {
        let want = Vec2::new(own.y, own.z) * sat;
        let tint = (Vec2::new(seen.y, seen.z) - want).length();
        let light = seen.x - own.x - shift;
        if tint < 20.0 && light.abs() < 34.0 {
            continue;
        }
        let pi = &m.pieces[*p as usize];
        let name = m.piece_name(*p);
        let cs = reg[p].iter().map(|x| r.img.px[x.3]).fold(Vec3::ZERO, |a, c| a + Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32)) / (255.0 * *n as f32);
        let mine = m.mats[pi.mat as usize].color;
        let what = if tint >= 20.0 { "has the wrong color" } else if light > 0.0 { "is too dark" } else { "is too light" };
        let q = reg[p].iter().map(|x| Vec2::new((x.3 % w) as f32, (x.3 / w) as f32)).sum::<Vec2>() / *n as f32;
        let at = cam.scale_at((pi.lo + pi.hi) * 0.5);
        // Ranked by the area it covers, a tenth as strong as a shape error of that size.
        let size = ((*n * 4) as f32).sqrt() / at * unit * 0.1;
        out.push(Finding {
            key: format!("{name}|color"),
            kind: "color",
            part: name.clone(),
            text: format!("{name} {what}: model {} ({}), reference looks {} ({} in the picture's light)", color_word(mine), hex(mine), color_word(cs), hex(cs)),
            size,
            signed: size,
            percent: None,
            axis: None,
            lo: pi.lo,
            hi: pi.hi,
            px: q,
            sure: "fair",
            also: None,
            fix: Some(json!({"color_in_picture": hex(cs)})),
        });
    }
}

/// Pieces whose edges show up nowhere in the picture.
fn absent(c: &Ctx, r: &Reference, by_piece: &BTreeMap<u32, Vec<u32>>, known: &[String], unit: f32, out: &mut Vec<Finding>) {
    let Some(mask) = &r.mask else { return };
    for (p, ids) in by_piece {
        let pi = &c.m.pieces[*p as usize];
        let name = c.m.piece_name(*p);
        let across = (pi.hi - pi.lo).length();
        if ids.len() < 40 || across < 0.05 * c.m.size || known.contains(&name) {
            continue;
        }
        let far = ids
            .iter()
            .filter(|i| {
                let s = &c.ss[**i as usize];
                c.all.find(s.q, s.n).is_none_or(|(_, d)| d > (0.012 * c.obj).max(4.0))
            })
            .count();
        let q = ids.iter().map(|i| c.ss[*i as usize].q).sum::<Vec2>() / ids.len() as f32;
        let o = q.y as usize * r.img.w + q.x as usize;
        if far * 100 > ids.len() * 72 {
            out.push(Finding {
                key: format!("{name}|absent"),
                kind: "absent",
                part: name.clone(),
                text: format!("{name} ({}) is not visible in the reference{}", len_text(across * unit), if mask.get(o) == Some(&true) { ": no edge there matches it" } else { ": there is only background" }),
                size: across * 0.12 * unit,
                signed: across * 0.12 * unit,
                percent: None,
                axis: None,
                lo: pi.lo,
                hi: pi.hi,
                px: q,
                sure: "low",
                also: None,
                fix: None,
            });
        }
    }
}

const GOOD: [u8; 3] = [20, 170, 90];
const BAD: [u8; 3] = [230, 40, 30];

/// The reference with the model's edges on it, numbered like the list.
pub fn overlay(r: &Reference, rep: &Report, shown: usize) -> Img {
    let mut o = r.img.clone();
    for p in &mut o.px {
        for c in 0..3 {
            p[c] = (p[c] as f32 * 0.55 + 255.0 * 0.45) as u8;
        }
    }
    for (s, a, ok) in &rep.samples {
        o.dot(s.q.x - 0.5, s.q.y - 0.5, 0.6, if *ok { GOOD } else { BAD });
        if s.q.distance(*a) > 3.0 {
            o.dot(a.x - 0.5, a.y - 0.5, 0.0, [30, 90, 220]);
        }
    }
    badges(&mut o, rep, shown);
    o.shrink(760).0
}

/// The reference, the model lit and colored through the same camera, and the overlay: beside each other when they
/// are upright, below each other when they are wide.
pub fn side(m: &Model, r: &Reference, cam: &Cam, over: &Img) -> Img {
    let (w, h) = (r.img.w, r.img.h);
    let model = crate::raster::picture(m, &crate::raster::Look { cam: *cam, w, h, mark: &|_| false });
    let tiles = [r.img.shrink(760).0, model.shrink(760).0, over.clone()];
    const GAP: usize = 6;
    let (tw, th) = (tiles[0].w, tiles[0].h);
    let (dx, dy) = if w > h { (0, th + GAP) } else { (tw + GAP, 0) };
    let mut o = Img::new(tw + 2 * dx, th + 2 * dy, [255, 255, 255, 255]);
    for (n, t) in tiles.iter().enumerate() {
        for y in 0..t.h.min(th) {
            let at = (n * dy + y) * o.w + n * dx;
            let row = t.w.min(tw);
            o.px[at..at + row].copy_from_slice(&t.px[y * t.w..y * t.w + row]);
        }
    }
    o
}

/// Gray where both agree, orange where only the model is, blue where only the reference is.
pub fn difference(m: &Model, r: &Reference, cam: &Cam, rep: &Report, shown: usize) -> Img {
    let (w, h) = (r.img.w, r.img.h);
    let b = draw(m, cam, w, h);
    let mut o = Img::new(w, h, [255, 255, 255, 255]);
    let empty = vec![false; w * h];
    let mask = r.mask.as_ref().unwrap_or(&empty);
    for i in 0..w * h {
        o.px[i] = match (b.tri[i] != NONE, mask[i]) {
            (true, true) => [214, 216, 219, 255],
            (true, false) => [250, 150, 40, 255],
            (false, true) => [70, 130, 240, 255],
            _ => [255, 255, 255, 255],
        };
    }
    for p in &r.all.pts {
        let (x, y) = (p.q.x as usize, p.q.y as usize);
        if x < w && y < h && (mask[y * w + x] || r.mask.is_none()) {
            o.px[y * w + x] = [120, 122, 126, 255];
        }
    }
    for (s, _, ok) in &rep.samples {
        if !*ok {
            o.dot(s.q.x - 0.5, s.q.y - 0.5, 0.5, BAD);
        }
    }
    badges(&mut o, rep, shown);
    o.shrink(760).0
}

fn badges(o: &mut Img, rep: &Report, shown: usize) {
    let mut taken: Vec<Vec2> = Vec::new();
    for (i, f) in rep.findings.iter().take(shown).enumerate() {
        let mut q = f.px;
        while taken.iter().any(|t| t.distance(q) < 22.0) {
            q.x += 22.0;
        }
        taken.push(q);
        o.badge(q.x, q.y, i + 1, [40, 44, 60]);
    }
}

/// What was taken for the object in the reference: the rest is tinted.
pub fn object_seen(r: &Reference) -> Img {
    let mut o = r.img.clone();
    if let Some(m) = &r.mask {
        for (p, on) in o.px.iter_mut().zip(m) {
            if !*on {
                *p = [p[0] / 3 + 150, p[1] / 3 + 40, p[2] / 3 + 130, 255];
            }
        }
    }
    for p in &r.outline.pts {
        o.dot(p.q.x - 0.5, p.q.y - 0.5, 0.0, [255, 230, 0]);
    }
    o.shrink(760).0
}
