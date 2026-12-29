//! What someone who makes a part asks: volume, area, mass, center of mass, the thinnest wall, and
//! for a pull direction the area with too little draft and the area that is undercut.
//!
//! Volume and center are sums over the triangles, so they are only told of a part that closes up.
//! Room that several pieces of a part share is counted once: the sum counts it every time, and
//! what it counted too often is measured along columns and taken off again.
//!
//! A wall is the widest ball that touches the surface from the inside at one point and is stopped
//! by a face looking the other way (within [`FACING`]). A ray along the normal reads slanted walls
//! too thick; a plain inscribed ball reads near zero beside every edge, since the next face stops it.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use glam::DVec3;
use rayon::prelude::*;
use serde_json::{json, Value};

use crate::load::{self, Soup};
use crate::solid::{closest, kids, Solid};

/// Cosine of the 30 degrees two faces may be off from parallel and still make a wall.
const FACING: f64 = 0.866;
/// Columns through a part in each of three directions, to find room that is counted twice.
const COLUMNS: usize = 16384;
/// Places on a part where wall, draft and undercut are looked at, besides one on every triangle.
const PLACES: usize = 20000;

pub struct Ask {
    pub part: Option<String>,
    /// In kg/m3.
    pub density: Option<f64>,
    pub pull: Option<DVec3>,
    /// The least draft wanted, in degrees.
    pub draft: f64,
    /// Walls under this are added up, in meters.
    pub wall: Option<f64>,
}
impl Default for Ask {
    fn default() -> Self {
        Ask { part: None, density: None, pull: None, draft: 1.0, wall: None }
    }
}

/// An area in m2 and the place where most of it is.
#[derive(Default, Clone, Copy)]
pub struct Spot {
    pub area: f64,
    pub at: DVec3,
}

pub struct Wall {
    pub least: f64,
    pub at: DVec3,
    /// What is thinner than asked.
    pub thin: Option<Spot>,
}

pub struct Pull {
    /// The least draft of any face, in degrees.
    pub least: f64,
    pub little: Spot,
    pub undercut: Spot,
}

pub struct Body {
    pub volume: f64,
    /// How far the volume may be off, where shared room was taken off.
    pub give: f64,
    /// Room that lies in more than one piece, counted once in `volume`.
    pub shared: f64,
    pub center: DVec3,
    /// `area` also counts faces that lie inside or against another piece.
    pub hidden: bool,
    /// Holes that go through and sealed hollows; Err says why they are not known.
    pub holes: Result<crate::Holes, &'static str>,
    pub wall: Option<Wall>,
    pub pull: Option<Pull>,
}

pub struct Piece {
    pub name: String,
    pub triangles: usize,
    pub area: f64,
    /// Or why there is no volume.
    pub body: Result<Body, String>,
}

pub struct Making {
    pub parts: Vec<Piece>,
    pub skipped: Vec<String>,
    density: Option<f64>,
    draft: f64,
    limit: Option<f64>,
    single: bool,
}

pub fn making(glb: &[u8], ask: &Ask) -> Result<Making, String> {
    let model = load::load(glb)?;
    let mut soups: Vec<Soup> = model.part_names.iter().map(|_| Soup::default()).collect();
    for s in &model.soups {
        for (t, &p) in s.tris.iter().zip(&s.part) {
            soups[p as usize].tris.push(*t);
            soups[p as usize].part.push(p);
        }
    }
    let mut named: Vec<(&String, Soup)> = model.part_names.iter().zip(soups).filter(|(_, s)| !s.tris.is_empty()).collect();
    if let Some(want) = &ask.part {
        if !named.iter().any(|(n, _)| *n == want) {
            let have: Vec<&str> = named.iter().take(20).map(|(n, _)| n.as_str()).collect();
            let more = if named.len() > 20 { ", .." } else { "" };
            return Err(format!("there is no solid part '{want}' (have: {}{more})", have.join(", ")));
        }
        named.retain(|(n, _)| *n == want);
    }
    let share = named.len().max(1);
    let effort = (((4 << 20) / share).clamp(4096, COLUMNS), (400_000 / share).clamp(2000, PLACES));
    let parts: Vec<Piece> = named.par_iter().map(|(name, soup)| piece(name, soup, ask, effort)).collect();
    let mut skipped = Vec::new();
    if ask.part.is_none() {
        for s in &model.skins {
            skipped.push(format!("{} bends with a skeleton and was not measured", s.parts.join(", ")));
        }
    }
    if parts.is_empty() && skipped.is_empty() {
        return Err("there are no triangles to measure".into());
    }
    Ok(Making { parts, skipped, density: ask.density, draft: ask.draft, limit: ask.wall, single: ask.part.is_some() })
}

fn piece(name: &str, soup: &Soup, ask: &Ask, effort: (usize, usize)) -> Piece {
    let mut s = Solid::new(soup);
    let area = s.tris.iter().map(|t| across(t).length() / 2.0).sum();
    let body = body(&mut s, area, ask, effort);
    Piece { name: name.to_string(), triangles: s.tris.len(), area, body }
}

fn across(t: &[DVec3; 3]) -> DVec3 {
    (t[1] - t[0]).cross(t[2] - t[0])
}

fn body(s: &mut Solid, area: f64, ask: &Ask, (columns, places): (usize, usize)) -> Result<Body, String> {
    let (mid, half) = (s.nodes[0].mid, s.nodes[0].half);
    // stored corners are 32-bit numbers: this is how far off they may be
    let eps = ((mid.abs() + half).max_element() * 4e-7).max(2e-6);
    if let Some(p) = open_at(s, eps) {
        return Err(format!("it is open, or has faces turned the wrong way, near {}", point(p)));
    }
    // the whole part closes, also where a piece alone does not
    s.closed.iter_mut().for_each(|c| *c = true);

    let (mut sum, mut lean) = (0.0, DVec3::ZERO);
    for t in &s.tris {
        let [a, b, c] = t.map(|p| p - mid);
        let v = a.dot(b.cross(c)) / 6.0;
        sum += v;
        lean += v * (a + b + c) / 4.0;
    }
    if sum.abs() <= 1e-7 * area {
        return Err("it is a sheet drawn on both sides, with nothing between them".into());
    }
    let extra = extra(s, columns, eps);
    if sum < 0.0 || extra.inside_out > 1e-3 * sum {
        return Err("some of its faces point into the solid (`fix_facing` turns them)".into());
    }
    let volume = sum - extra.volume;
    let (wall, pull, hidden) = surface(s, ask, places, eps);
    let holes = crate::holes::count(s);
    Ok(Body {
        volume,
        give: extra.give,
        shared: extra.volume,
        center: mid + (lean - extra.lean) / volume,
        hidden: hidden || extra.volume > 0.0,
        holes,
        wall,
        pull,
    })
}

/// A place on an edge without a partner, if there is one. An edge may meet several shorter ones,
/// which leaves no gap.
fn open_at(s: &Solid, eps: f64) -> Option<DVec3> {
    let odd = |mut edges: Vec<(u32, u32, i32)>| {
        edges.par_sort_unstable();
        let runs = edges.chunk_by(|x, y| (x.0, x.1) == (y.0, y.1));
        runs.map(|e| (e[0].0, e[0].1, e.iter().map(|x| x.2).sum::<i32>())).filter(|e| e.2 != 0 && e.0 != e.1).collect::<Vec<_>>()
    };
    let way = |a: u32, b: u32, n: i32| if a < b { (a, b, n) } else { (b, a, -n) };
    let open = odd(s.corner.iter().flat_map(|c| [way(c[0], c[1], 1), way(c[1], c[2], 1), way(c[2], c[0], 1)]).collect());
    let place = |e: &(u32, u32, i32)| (s.points[e.0 as usize] + s.points[e.1 as usize]) / 2.0;
    // so many rims are no hairline cracks
    if open.is_empty() || open.len() > 50_000 {
        return open.first().map(place);
    }
    let mut ends: Vec<u32> = open.iter().flat_map(|e| [e.0, e.1]).collect();
    ends.sort_unstable();
    ends.dedup();
    let at = |i: u32| s.points[i as usize];
    ends.sort_by(|a, b| at(*a).x.total_cmp(&at(*b).x));
    let from = |x: f64| ends.partition_point(|i| at(*i).x < x);
    // ends in the same place are one
    let mut same: std::collections::HashMap<u32, u32> = Default::default();
    for (k, &i) in ends.iter().enumerate() {
        let twin = ends[from(at(i).x - eps)..k].iter().find(|j| at(**j).distance(at(i)) <= eps);
        let to = twin.map_or(i, |j| same[j]);
        same.insert(i, to);
    }
    let split = open.par_iter().flat_map_iter(|&(a, b, n)| {
        let (p, d) = (at(a), at(b) - at(a));
        let long = d.length_squared();
        let (lo, hi) = (p.x.min(p.x + d.x) - eps, p.x.max(p.x + d.x) + eps);
        let mut on: Vec<(f64, u32)> = ends[from(lo)..]
            .iter()
            .take_while(|i| at(**i).x <= hi)
            .filter(|i| same[*i] != same[&a] && same[*i] != same[&b])
            .map(|&i| ((at(i) - p).dot(d) / long, i))
            .filter(|(u, i)| *u > 0.0 && *u < 1.0 && (p + d * *u).distance(at(*i)) <= eps)
            .map(|(u, i)| (u, same[&i]))
            .collect();
        on.sort_by(|x, y| x.0.total_cmp(&y.0));
        on.insert(0, (0.0, same[&a]));
        on.push((1.0, same[&b]));
        on.windows(2).map(|w| way(w[0].1, w[1].1, n)).collect::<Vec<_>>()
    });
    odd(split.collect()).first().map(place)
}

/// Every triangle a ray goes through: how far, 1 where it goes in and -1 where it comes out.
fn cross(s: &Solid, p: DVec3, d: DVec3, mut found: impl FnMut(f64, i32, u32) -> bool) {
    let inv = d.recip();
    // the tree is balanced, so this is deep enough for any count
    let (mut stack, mut top) = ([0u32; 72], 1);
    while top > 0 {
        top -= 1;
        let k = stack[top];
        let n = &s.nodes[k as usize];
        let (a, b) = ((n.mid - n.half - p) * inv, (n.mid + n.half - p) * inv);
        if a.min(b).max_element().max(0.0) > a.max(b).min_element() {
            continue;
        }
        if n.count > 1 {
            let (a, b) = kids(&s.nodes, k);
            stack[top] = a;
            stack[top + 1] = b;
            top += 2;
            continue;
        }
        let t = &s.tris[n.start as usize];
        let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
        let h = d.cross(e2);
        let det = e1.dot(h);
        // edge on, there is nothing to go through
        if det.abs() <= 1e-9 * e1.length() * e2.length() {
            continue;
        }
        let o = p - t[0];
        let u = o.dot(h) / det;
        let q = o.cross(e1);
        let v = d.dot(q) / det;
        let far = e2.dot(q) / det;
        if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && far > 0.0 && !found(far, if det > 0.0 { 1 } else { -1 }, n.start) {
            return;
        }
    }
}

/// What a plain sum counts too often.
#[derive(Default)]
struct Extra {
    volume: f64,
    give: f64,
    lean: DVec3,
    inside_out: f64,
}

/// Columns spread evenly in no pattern, so that none runs along a row of edges.
fn spread(i: usize) -> (f64, f64) {
    let f = |a: f64| (0.5 + a * (i + 1) as f64).fract();
    (f(0.7548776662466927), f(0.5698402909980532))
}

/// First over the whole part, then again over the box that holds all that was found.
fn extra(s: &Solid, columns: usize, eps: f64) -> Extra {
    let (mid, half) = (s.nodes[0].mid, s.nodes[0].half + DVec3::splat(eps));
    struct Found {
        volume: f64,
        lean: DVec3,
        out: f64,
        lo: DVec3,
        hi: DVec3,
    }
    let along = |k: usize, lo: DVec3, hi: DVec3, count: usize| -> Found {
        let (a, b) = ((k + 1) % 3, (k + 2) % 3);
        let size = hi - lo;
        let mut d = DVec3::ZERO;
        d[k] = 1.0;
        let runs: Vec<(usize, Found)> = (0..count)
            .into_par_iter()
            .fold(
                || (0, Found { volume: 0.0, lean: DVec3::ZERO, out: 0.0, lo: DVec3::INFINITY, hi: DVec3::NEG_INFINITY }, Vec::new()),
                |(mut good, mut f, mut hits), i| {
                    let (u, v) = spread(i);
                    let mut p = lo;
                    p[a] += u * size[a];
                    p[b] += v * size[b];
                    p[k] = mid[k] - half[k] - 1.0;
                    hits.clear();
                    cross(s, p, d, |t, w, _| {
                        hits.push((t, w));
                        true
                    });
                    // one that slipped through a crack knows nothing
                    if hits.iter().map(|h| h.1).sum::<i32>() == 0 {
                        good += 1;
                        hits.sort_by(|x: &(f64, i32), y| x.0.total_cmp(&y.0));
                        let mut w = 0;
                        for h in hits.windows(2) {
                            w += h[0].1;
                            let (long, over) = (h[1].0 - h[0].0, w - (w > 0) as i32);
                            if over == 0 || long <= 2.0 * eps {
                                continue;
                            }
                            let (mut x, mut y) = (p, p);
                            x[k] += h[0].0;
                            y[k] += h[1].0;
                            f.volume += long * over as f64;
                            f.lean += (x + y - 2.0 * mid) / 2.0 * long * over as f64;
                            if w < 0 {
                                f.out += long;
                            }
                            f.lo = f.lo.min(x);
                            f.hi = f.hi.max(y);
                        }
                    }
                    (good, f, hits)
                },
            )
            .map(|(good, f, _)| (good, f))
            .collect();
        let good = runs.iter().map(|r| r.0).sum::<usize>().max(1) as f64;
        let each = size[a] * size[b] / good;
        let mut all = Found { volume: 0.0, lean: DVec3::ZERO, out: 0.0, lo: DVec3::INFINITY, hi: DVec3::NEG_INFINITY };
        for (_, f) in runs {
            all.volume += f.volume * each;
            all.lean += f.lean * each;
            all.out += f.out * each;
            all.lo = all.lo.min(f.lo);
            all.hi = all.hi.max(f.hi);
        }
        all
    };
    let (lo, hi) = (mid - half, mid + half);
    let first: Vec<Found> = (0..3).into_par_iter().map(|k| along(k, lo, hi, columns)).collect();
    let mut near = (DVec3::INFINITY, DVec3::NEG_INFINITY);
    for f in first.iter().filter(|f| f.lo.x <= f.hi.x) {
        near = (near.0.min(f.lo), near.1.max(f.hi));
    }
    if near.0.x > near.1.x {
        return Extra::default();
    }
    // what lies between two columns may stick out as far as the next one
    let step = (hi - lo) * 2.0 / (columns as f64).sqrt();
    let (lo, hi) = ((near.0 - step).max(lo), (near.1 + step).min(hi));
    let fine: Vec<Found> = (0..3).into_par_iter().map(|k| along(k, lo, hi, 4 * columns)).collect();
    let volume = fine.iter().map(|f| f.volume).sum::<f64>() / 3.0;
    Extra {
        volume,
        give: 2.0 * fine.iter().map(|f| (f.volume - volume).abs()).fold(0.0, f64::max),
        lean: fine.iter().map(|f| f.lean).sum::<DVec3>() / 3.0,
        inside_out: fine.iter().map(|f| f.out).sum::<f64>() / 3.0,
    }
}

/// How far the solid goes on from a point just inside it, and the triangle where it ends.
fn exit(s: &Solid, p: DVec3, d: DVec3, eps: f64) -> Option<(f64, u32)> {
    let mut hits: Vec<(f64, i32, u32)> = Vec::new();
    cross(s, p, d, |t, w, i| {
        if t > eps {
            // where one piece ends against the next the solid goes on
            hits.push((if w > 0 { t - 2.0 * eps } else { t }, w, i));
        }
        true
    });
    hits.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.2.cmp(&b.2)));
    let mut w = 1;
    hits.iter().find(|h| {
        w += h.1;
        w <= 0
    }).map(|h| (h.0, h.2))
}

/// For every node of the tree, the box around the unit normals below it.
fn facings(s: &Solid) -> Vec<[DVec3; 2]> {
    let mut out = vec![[DVec3::ZERO; 2]; s.nodes.len()];
    for k in (0..s.nodes.len()).rev() {
        let n = &s.nodes[k];
        out[k] = if n.count == 1 {
            [across(&s.tris[n.start as usize]).normalize(); 2]
        } else {
            let (a, b) = kids(&s.nodes, k as u32);
            let (a, b) = (out[a as usize], out[b as usize]);
            [a[0].min(b[0]), a[1].max(b[1])]
        };
    }
    out
}

/// The ball that touches `p` from inside and is stopped by a face looking the other way, as its
/// width, if that is no more than `limit`.
fn ball(s: &Solid, ways: &[[DVec3; 2]], p: DVec3, n: DVec3, limit: f64, eps: f64) -> Option<f64> {
    // whether anything below a node looks the other way
    let opposite = |k: u32| (n * ways[k as usize][0]).min(n * ways[k as usize][1]).element_sum() < -FACING;
    let mut r = limit / 2.0 * (1.0 + 1e-6);
    let mut found = false;
    // most walls end straight ahead, which leaves little to search
    if let Some((t, i)) = exit(s, p, -n, eps) {
        let m = across(&s.tris[i as usize]);
        if t / 2.0 < r && m.dot(n) < -FACING * m.length() {
            (r, found) = (t / 2.0, true);
        }
    }
    let gap = |k: u32, c: DVec3| {
        let b = &s.nodes[k as usize];
        ((c - b.mid).abs() - b.half).max(DVec3::ZERO).length()
    };
    let (mut stack, mut top) = ([0u32; 72], 1);
    while top > 0 {
        top -= 1;
        let k = stack[top];
        let c = p - n * r;
        if !opposite(k) || gap(k, c) >= r {
            continue;
        }
        let b = &s.nodes[k as usize];
        if b.count > 1 {
            let (x, y) = kids(&s.nodes, k);
            let (x, y) = if gap(x, c) < gap(y, c) { (y, x) } else { (x, y) };
            stack[top] = x;
            stack[top + 1] = y;
            top += 2;
            continue;
        }
        let t = &s.tris[b.start as usize];
        let (mut small, mut touch) = (r, None);
        for _ in 0..40 {
            let c = p - n * small;
            let q = closest(c, t);
            let deep = n.dot(p - q);
            if q.distance(c) >= small * (1.0 - 1e-9) || deep <= 0.0 {
                break;
            }
            (small, touch) = (p.distance_squared(q) / (2.0 * deep), Some(q));
        }
        let Some(q) = touch else { continue };
        // across a gap it is another wall, and inside another piece no wall ends
        let far = p.distance(q);
        let through = far <= 4.0 * eps || exit(s, p, (q - p) / far, eps).is_none_or(|(t, _)| t >= far - (4.0 * eps).max(1e-4 * far));
        if through && !s.inside(q + across(t).normalize() * 3.0 * eps) {
            (r, found) = (small, true);
        }
    }
    found.then_some(2.0 * r)
}

struct Place {
    p: DVec3,
    n: DVec3,
    /// The area it stands for; 0 for the extra ones near corners.
    area: f64,
}

/// The middle of equal bits of every triangle, and a place near each corner of the large ones.
fn places(s: &Solid, count: usize) -> Vec<Place> {
    let total: f64 = s.tris.iter().map(|t| across(t).length() / 2.0).sum();
    let bit = total / count as f64;
    let one = |t: &[DVec3; 3]| {
        let a = across(t);
        let (area, n) = (a.length() / 2.0, a.normalize());
        let cuts = (area / bit).sqrt().ceil().clamp(1.0, 300.0) as usize;
        let mut out = Vec::with_capacity(cuts * cuts + 3);
        let step = 1.0 / cuts as f64;
        let mut put = |u: f64, v: f64, area: f64| out.push(Place { p: t[0] + (t[1] - t[0]) * u + (t[2] - t[0]) * v, n, area });
        let each = area * step * step;
        for i in 0..cuts {
            for j in 0..cuts - i {
                let (u, v) = (i as f64 * step, j as f64 * step);
                put(u + step / 3.0, v + step / 3.0, each);
                if i + j + 1 < cuts {
                    put(u + step * 2.0 / 3.0, v + step * 2.0 / 3.0, each);
                }
            }
        }
        if cuts > 1 {
            for (u, v) in [(0.01, 0.01), (0.98, 0.01), (0.01, 0.98)] {
                put(u, v, 0.0);
            }
        }
        out
    };
    s.tris.par_iter().flat_map_iter(one).collect()
}

fn surface(s: &Solid, ask: &Ask, count: usize, eps: f64) -> (Option<Wall>, Option<Pull>, bool) {
    let all = places(s, count);
    let every = all.len();
    // a face inside or against another piece is not part of the outside
    let places: Vec<Place> = all.into_par_iter().filter(|x| !s.inside(x.p + x.n * 3.0 * eps)).collect();
    let hidden = places.len() < every;
    let most = |hit: &dyn Fn(usize) -> bool| {
        let (mut out, mut top) = (Spot::default(), 0.0);
        for (_, x) in places.iter().enumerate().filter(|(i, x)| x.area > 0.0 && hit(*i)) {
            out.area += x.area;
            if x.area > top {
                (top, out.at) = (x.area, x.p);
            }
        }
        out
    };

    let ways = facings(s);
    let best = AtomicU64::new((4.0 * s.nodes[0].radius).to_bits());
    let wide: Vec<Option<f64>> = places
        .par_iter()
        .map(|x| {
            let least = f64::from_bits(best.load(Relaxed));
            let limit = if x.area > 0.0 { least.max(ask.wall.unwrap_or(0.0)) } else { least };
            let w = ball(s, &ways, x.p, x.n, limit, eps)?;
            best.fetch_min(w.to_bits(), Relaxed);
            Some(w)
        })
        .collect();
    // to a nanometer, so that equal walls always give the first place
    let least = wide.iter().enumerate().filter_map(|(i, w)| w.map(|w| ((w * 1e9).round() as i64, i))).min();
    let wall = least.map(|(_, i)| Wall {
        least: wide[i].unwrap_or(0.0),
        at: places[i].p,
        thin: ask.wall.map(|limit| most(&|i| wide[i].is_some_and(|w| w < limit - eps))),
    });

    let pull = ask.pull.map(|d| {
        let d = d.normalize();
        let blocked = |x: &Place, d: DVec3| {
            let mut hit = false;
            cross(s, x.p + x.n * 2.0 * eps, d, |t, _, _| {
                hit |= t > 2.0 * eps;
                !hit
            });
            hit
        };
        // each half of the mold leaves on its own side; an upright face may go with either
        let under: Vec<bool> = places
            .par_iter()
            .map(|x| {
                let up = x.n.dot(d);
                x.area > 0.0 && (up < -1e-4 || blocked(x, d)) && (up > 1e-4 || blocked(x, -d))
            })
            .collect();
        let draft = |i: usize| places[i].n.dot(d).abs().min(1.0).asin().to_degrees();
        Pull {
            least: (0..places.len()).map(draft).fold(90.0, f64::min),
            // what the stored numbers cannot tell apart is not held against a face
            little: most(&|i| draft(i) < ask.draft - 0.005),
            undercut: most(&|i| under[i]),
        }
    });
    (wall, pull, hidden)
}

fn point(p: DVec3) -> String {
    let n = |x: f64| (x * 1e4).round() / 1e4 + 0.0;
    format!("({}, {}, {})", n(p.x), n(p.y), n(p.z))
}

/// Four digits that count.
fn num(x: f64) -> String {
    if x == 0.0 {
        return "0".into();
    }
    let places = (3 - x.abs().log10().floor() as i32).clamp(0, 9) as usize;
    let text = format!("{x:.places$}");
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_string() } else { text }
}

fn mass_text(kg: f64) -> String {
    if kg < 1.0 { format!("{} g", num(kg * 1e3)) } else { format!("{} kg", num(kg)) }
}

impl Making {
    /// Parts that have no volume, and skins.
    pub fn refused(&self) -> usize {
        self.parts.iter().filter(|p| p.body.is_err()).count() + self.skipped.len()
    }

    /// Volume and center of all parts together, when every one of them has a volume.
    fn total(&self) -> Option<(f64, DVec3)> {
        if self.single || self.parts.len() < 2 || self.refused() > 0 {
            return None;
        }
        let bodies = || self.parts.iter().filter_map(|p| p.body.as_ref().ok());
        let volume: f64 = bodies().map(|b| b.volume).sum();
        Some((volume, bodies().map(|b| b.center * b.volume).sum::<DVec3>() / volume))
    }

    pub fn text(&self) -> String {
        let mut out = Vec::new();
        let cm2 = |a: f64| if a < 1.0 { format!("{} cm2", num(a * 1e4)) } else { format!("{} m2", num(a)) };
        let cm3 = |v: f64| if v < 0.1 { format!("{} cm3", num(v * 1e6)) } else { format!("{} m3", num(v)) };
        for p in &self.parts {
            let b = match &p.body {
                Ok(b) => b,
                Err(why) => {
                    out.push(format!("{}: no volume, mass, center, wall or draft: {why}; area {}", p.name, cm2(p.area)));
                    continue;
                }
            };
            let give = if b.give > 5e-4 * b.volume { format!(" +-{}", cm3(b.give)) } else { String::new() };
            let most = if b.hidden { "at most " } else { "" };
            let mass = self.density.map_or(String::new(), |d| {
                let give = if give.is_empty() { give.clone() } else { format!(" +-{}", mass_text(b.give * d)) };
                format!(", mass {}{give}", mass_text(b.volume * d))
            });
            out.push(format!("{}: volume {}{give}{mass}, center {}, area {most}{}", p.name, cm3(b.volume), point(b.center), cm2(p.area)));
            if b.shared > 1e-6 * b.volume {
                out.push(format!("  pieces share {}, counted once", cm3(b.shared)));
            }
            if let Ok(h) = b.holes {
                let n = |n: usize, one: &str, more: &str| (n > 0).then(|| format!("{n} {}", if n == 1 { one } else { more }));
                let told: Vec<String> = [n(h.through, "hole goes through", "holes go through"), n(h.sealed, "sealed hollow inside", "sealed hollows inside")].into_iter().flatten().collect();
                if !told.is_empty() {
                    out.push(format!("  {}", told.join(", ")));
                }
            }
            out.push(match &b.wall {
                None => "  wall: no two faces look away from each other".into(),
                Some(w) => {
                    let thin = match (w.thin, self.limit) {
                        (Some(t), Some(l)) if t.area > 0.0 => format!("; {} is under {} mm, most at {}", cm2(t.area), num(l * 1e3), point(t.at)),
                        (_, Some(l)) if w.least >= l - 1e-5 => format!("; none under {} mm", num(l * 1e3)),
                        _ => String::new(),
                    };
                    format!("  wall: thinnest {:.2} mm at {}{thin}", w.least * 1e3, point(w.at))
                }
            });
            if let Some(d) = &b.pull {
                let little = if d.little.area > 0.0 { format!("{} under {} deg, most at {}", cm2(d.little.area), num(self.draft), point(d.little.at)) } else { format!("none under {} deg", num(self.draft)) };
                let under = if d.undercut.area > 0.0 { format!("{}, most at {}", cm2(d.undercut.area), point(d.undercut.at)) } else { "none".into() };
                out.push(format!("  draft: least {:.2} deg; {little}\n  undercut: {under}", d.least));
            }
        }
        out.extend(self.skipped.iter().map(|s| format!("not measured: {s}")));
        if let Some((v, c)) = self.total() {
            let mass = self.density.map_or(String::new(), |d| format!(", mass {}", mass_text(v * d)));
            out.push(format!("sum of {} parts: volume {}{mass}, center {}", self.parts.len(), cm3(v), point(c)));
        }
        out.join("\n")
    }

    /// The same in m, m2, m3, kg and degrees.
    pub fn json(&self) -> Value {
        let spot = |s: &Spot| if s.area > 0.0 { json!({"area_m2": s.area, "at": s.at.to_array()}) } else { json!({"area_m2": 0.0}) };
        let parts: Vec<Value> = self
            .parts
            .iter()
            .map(|p| {
                let mut v = json!({"name": p.name, "triangles": p.triangles, "area_m2": p.area});
                match &p.body {
                    Err(why) => v["refused"] = json!(why),
                    Ok(b) => {
                        v["area_is_at_most"] = json!(b.hidden);
                        v["volume_m3"] = json!(b.volume);
                        v["volume_give_m3"] = json!(b.give);
                        v["shared_m3"] = json!(b.shared);
                        v["holes"] = match b.holes {
                            Ok(h) => json!({"through": h.through, "sealed": h.sealed}),
                            Err(why) => json!({"unknown": why}),
                        };
                        v["center"] = json!(b.center.to_array());
                        v["mass_kg"] = json!(self.density.map(|d| d * b.volume));
                        v["wall"] = b.wall.as_ref().map_or(Value::Null, |w| json!({"thinnest_m": w.least, "at": w.at.to_array(), "thin": w.thin.as_ref().map(spot)}));
                        if let Some(d) = &b.pull {
                            v["pull"] = json!({"least_draft_deg": d.least, "little_draft": spot(&d.little), "undercut": spot(&d.undercut)});
                        }
                    }
                }
                v
            })
            .collect();
        let total = self.total().map(|(v, c)| json!({"volume_m3": v, "center": c.to_array(), "mass_kg": self.density.map(|d| d * v)}));
        json!({"parts": parts, "sum": total, "refused": self.refused(), "skipped": self.skipped})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Tris = Vec<[DVec3; 3]>;

    fn cube(at: [f64; 3], size: [f64; 3]) -> Tris {
        let (c, h) = (DVec3::from(at), DVec3::from(size) / 2.0);
        let mut out = Vec::new();
        for k in 0..3 {
            for s in [-1.0, 1.0] {
                let (mut n, mut u, mut v) = (DVec3::ZERO, DVec3::ZERO, DVec3::ZERO);
                n[k] = s * h[k];
                u[(k + 1) % 3] = h[(k + 1) % 3];
                v[(k + 2) % 3] = s * h[(k + 2) % 3];
                let q = [c + n - u - v, c + n + u - v, c + n + u + v, c + n - u + v];
                out.extend([[q[0], q[1], q[2]], [q[0], q[2], q[3]]]);
            }
        }
        out
    }
    fn flip(t: Tris) -> Tris {
        t.into_iter().map(|[a, b, c]| [a, c, b]).collect()
    }
    /// A ring of quads between outlines, closed by the first and last one.
    fn turned(rows: &[(f64, f64)], n: usize) -> Tris {
        let p = |(r, y): (f64, f64), i: usize| {
            let a = (i % n) as f64 / n as f64 * std::f64::consts::TAU;
            DVec3::new(r * a.sin(), y, r * a.cos())
        };
        let mut out = Vec::new();
        for w in rows.windows(2) {
            for i in 0..n {
                let (a, b, c, d) = (p(w[0], i), p(w[0], i + 1), p(w[1], i + 1), p(w[1], i));
                out.extend([[a, b, c], [a, c, d]]);
            }
        }
        out.retain(|t| across(t).length() > 1e-14);
        out
    }
    fn run(tris: Tris, ask: &Ask) -> Piece {
        let part = vec![0; tris.len()];
        piece("a", &Soup { tris, part }, ask, (COLUMNS, PLACES))
    }
    fn pull_y() -> Ask {
        Ask { pull: Some(DVec3::Y), ..Ask::default() }
    }
    fn close(a: f64, b: f64, by: f64) {
        assert!((a - b).abs() <= by, "{a} is not {b} +-{by}");
    }

    #[test]
    fn a_cube_has_its_volume_center_and_width() {
        let p = run(cube([1.0, 2.0, -3.0], [0.1; 3]), &pull_y());
        let b = p.body.unwrap();
        close(b.volume, 1e-3, 1e-12);
        assert_eq!((b.shared, b.give, b.hidden), (0.0, 0.0, false));
        assert!(b.center.distance(DVec3::new(1.0, 2.0, -3.0)) < 1e-9);
        close(p.area, 0.06, 1e-12);
        // the edges do not make it thin
        close(b.wall.unwrap().least, 0.1, 1e-8);
        let d = b.pull.unwrap();
        close(d.little.area, 0.04, 1e-9);
        assert_eq!(d.undercut.area, 0.0);
    }

    #[test]
    fn a_hollow_box_tells_its_wall() {
        let mut t = cube([0.0; 3], [0.1, 0.06, 0.08]);
        // the wall at +x is 1.5 mm, all others are 2 mm
        t.extend(flip(cube([0.00025, 0.0, 0.0], [0.0965, 0.056, 0.076])));
        let b = run(t.clone(), &Ask { wall: Some(1.8e-3), ..Ask::default() }).body.unwrap();
        close(b.volume, 0.1 * 0.06 * 0.08 - 0.0965 * 0.056 * 0.076, 1e-12);
        let w = b.wall.unwrap();
        close(w.least, 1.5e-3, 1e-8);
        assert!(w.at.x > 0.048, "{}", w.at);
        // both sides of that wall, without the frame around the inner one
        let thin = w.thin.unwrap().area;
        assert!(thin > 2.0 * 0.056 * 0.076 * 0.99 && thin < 2.0 * 0.06 * 0.08, "{thin}");
        let mut t = cube([0.0; 3], [0.1, 0.06, 0.08]);
        t.extend(flip(cube([0.0; 3], [0.096, 0.056, 0.076])));
        close(run(t, &Ask::default()).body.unwrap().wall.unwrap().least, 2e-3, 1e-8);
    }

    #[test]
    fn a_slanted_wall_is_not_read_along_the_normal_only() {
        // a wedge, 10 mm to 20 mm over 100 mm: the ball at the thin end is under 10 mm, near its tip face
        let (a, b) = (0.01, 0.02);
        let mut t = cube([0.05, 0.0, 0.0], [0.1, 1.0, 0.1]);
        for p in t.iter_mut().flatten() {
            let high = a + (b - a) * p.x / 0.1;
            p.y = if p.y > 0.0 { high } else { 0.0 };
        }
        let w = run(t, &Ask::default()).body.unwrap().wall.unwrap();
        // at x = 0.1 % of the way in, a ball on the floor touches the slope at (1 - tan(a/2)...) under its height
        let slope = ((b - a) / 0.1f64).atan();
        let ball = 2.0 * a * slope.cos() / (1.0 + slope.cos());
        assert!(w.least >= ball * 0.999 && w.least < a * 1.01, "{} not from {ball}", w.least);
    }

    #[test]
    fn a_wall_does_not_reach_across_a_gap() {
        // a pin in a cup, 0.2 mm apart, the pin 1 mm lower than the rim's underside flange
        let mut t = cube([0.0, 0.05, 0.0], [0.01, 0.1, 0.01]);
        t.extend(cube([0.0102, 0.104, 0.0], [0.01, 0.01, 0.01]));
        let w = run(t, &Ask::default()).body.unwrap().wall.unwrap();
        close(w.least, 0.01, 1e-7);
    }

    #[test]
    fn a_cone_tells_its_draft() {
        let (r, h) = (0.05, 0.1);
        let top = r - h * 3f64.to_radians().tan();
        let cone = turned(&[(0.0, 0.0), (r, 0.0), (top, h), (0.0, h)], 720);
        let d = run(cone.clone(), &pull_y()).body.unwrap().pull.unwrap();
        close(d.least, 3.0, 0.001);
        assert_eq!((d.little.area, d.undercut.area), (0.0, 0.0));
        let side = std::f64::consts::PI * (r + top) * h / 3f64.to_radians().cos();
        let d = run(cone, &Ask { draft: 3.5, ..pull_y() }).body.unwrap().pull.unwrap();
        close(d.little.area, side, side * 1e-4);
    }

    #[test]
    fn shared_room_counts_once() {
        let mut t = cube([0.0; 3], [0.1; 3]);
        t.extend(cube([0.05, 0.02, 0.0], [0.1; 3]));
        let shared = 0.05 * 0.08 * 0.1;
        let p = run(t, &Ask::default());
        let b = p.body.as_ref().unwrap();
        close(b.volume, 2e-3 - shared, 1e-6);
        close(b.volume, 2e-3 - shared, b.give.max(1e-9));
        close(b.center.x, (1e-3 * 0.05 - shared * 0.025) / (2e-3 - shared), 1e-4);
        assert!(b.hidden);
        let m = Making { parts: vec![p], skipped: vec![], density: Some(1000.0), draft: 1.0, limit: None, single: true };
        assert!(m.text().contains("counted once") && m.text().contains("area at most"), "{}", m.text());
    }

    #[test]
    fn pieces_that_only_touch_share_nothing() {
        let mut t = cube([0.0; 3], [0.1; 3]);
        t.extend(cube([0.1, 0.0, 0.0], [0.1; 3]));
        let b = run(t, &Ask::default()).body.unwrap();
        close(b.volume, 2e-3, 1e-12);
        assert_eq!(b.shared, 0.0);
        // and the face between them ends no wall
        close(b.wall.unwrap().least, 0.1, 1e-8);
    }

    #[test]
    fn a_side_hole_is_undercut() {
        // a square hole along x through a block, pulled along y
        let mut t = Vec::new();
        for (y, z, h, d) in [(0.04, 0.0, 0.02, 0.1), (-0.04, 0.0, 0.02, 0.1), (0.0, 0.04, 0.06, 0.02), (0.0, -0.04, 0.06, 0.02)] {
            t.extend(cube([0.0, y, z], [0.1, h, d]));
        }
        let d = run(t.clone(), &pull_y()).body.unwrap().pull.unwrap();
        // the bars meet in the middle of a triangle, so the area is as close as the places looked at
        close(d.undercut.area, 4.0 * 0.06 * 0.1, 0.024 * 0.01);
        let d = run(t, &Ask { pull: Some(DVec3::X), ..Ask::default() }).body.unwrap().pull.unwrap();
        assert_eq!(d.undercut.area, 0.0);
    }

    #[test]
    fn what_has_no_inside_is_refused() {
        let mut sheet = cube([0.0; 3], [0.1; 3]);
        sheet.truncate(2);
        let area = 0.01;
        let p = run(sheet.clone(), &pull_y());
        close(p.area, area, 1e-12);
        assert!(p.body.err().unwrap().contains("open"));
        let both: Tris = sheet.iter().copied().chain(flip(sheet.clone())).collect();
        assert!(run(both, &Ask::default()).body.err().unwrap().contains("both sides"));
        assert!(run(flip(cube([0.0; 3], [0.1; 3])), &Ask::default()).body.err().unwrap().contains("point into"));
        // open at both ends its faces balance, and it has still no volume
        let tube = turned(&[(0.05, 0.0), (0.05, 0.03), (0.05, 0.06), (0.05, 0.1)], 32);
        assert!(run(tube, &Ask::default()).body.err().unwrap().contains("open"));
        let mut lost = cube([0.0; 3], [0.1; 3]);
        lost.pop();
        assert!(run(lost, &Ask::default()).body.is_err());
    }

    #[test]
    fn an_edge_that_meets_two_shorter_ones_is_closed() {
        let mut t = cube([0.0; 3], [0.1; 3]);
        let [a, b, c] = t.pop().unwrap();
        let m = (a + b) / 2.0;
        t.extend([[a, m, c], [m, b, c]]);
        close(run(t, &Ask::default()).body.unwrap().volume, 1e-3, 1e-12);
    }
}

/// The volume and thinnest wall of loose triangles, for `# expect`. The wall is None when no two
/// faces look away from each other.
pub fn solid(tris: &[[DVec3; 3]]) -> Result<Body, String> {
    if tris.is_empty() {
        return Err("it has no triangles".into());
    }
    piece("", &Soup { tris: tris.to_vec(), part: vec![0; tris.len()] }, &Ask::default(), (COLUMNS, PLACES)).body
}
