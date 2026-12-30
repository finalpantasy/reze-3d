//! Parts that never move against each other and still cut into one another.
//!
//! Welded, bolted and sunk-in parts do that on purpose, so it is only pointed out, deepest first,
//! and `touch A B` says it is meant.

use std::collections::{BTreeMap, BTreeSet};

use glam::DVec3;
use rayon::prelude::*;

use crate::held::Part;
use crate::hit::{Allowed, Pair};
use crate::load::{Model, Soup, STILL};
use crate::solid::{closest, kids, pierce, Solid};
use crate::{Depth, Finding, Options};

#[derive(Default)]
pub struct Overlaps {
    pub findings: Vec<Finding>,
    /// Those that a `within` let through.
    pub depths: Vec<Depth>,
}

pub fn check(model: &Model, parts: &[Part], o: &Options) -> Overlaps {
    let mut out = Overlaps::default();
    // without the script's notes there is no telling what the nodes of a file are meant to be
    if model.notes.parts.is_empty() {
        return out;
    }
    // the parts of one group move as one: every two of them whose surfaces cross
    let mut close: Vec<(&Part, &Part)> = Vec::new();
    for (k, a) in parts.iter().enumerate() {
        close.extend(parts[k + 1..].iter().filter(|b| a.group == b.group && a.clear(b) < -o.tol * 0.5).map(|b| (a, b)));
    }
    let crossing: Vec<(usize, u32, u32)> =
        close.par_iter().filter(|(a, b)| crosses(&a.tree, &b.tree, o.tol * 0.5)).map(|(a, b)| (a.group, a.id, b.id)).collect();
    if crossing.is_empty() {
        return out;
    }
    let wanted: BTreeSet<(usize, u32)> = crossing.iter().flat_map(|&(g, p, q)| [(g, p), (g, q)]).collect();
    let solids: BTreeMap<(usize, u32), Solid> = wanted
        .into_par_iter()
        .map(|(g, p)| {
            let tris: Vec<_> = model.soups[g].tris.iter().zip(&model.soups[g].part).filter(|x| *x.1 == p).map(|x| *x.0).collect();
            let part = vec![p; tris.len()];
            ((g, p), Solid::new(&Soup { tris, part }))
        })
        .collect();
    let name = |p: u32| model.part_names[p as usize].as_str();
    enum Found {
        Told(Finding),
        Within(Depth),
    }
    let found: Vec<Found> = crossing
        .par_iter()
        .filter_map(|&(g, p, q)| {
            let pair = Pair { a: &solids[&(g, p)], b: &solids[&(g, q)], allowed: &[], tol: o.tol };
            let h = pair.overlap(STILL, 0.0)?;
            let (a, b) = (name(p), name(q));
            let notes: Vec<_> = model.notes.touch.iter().filter(|t| (t.a == a && t.b == b) || (t.a == b && t.b == a)).collect();
            // `touch A B` says it all; with `within`, the depth or the place has to fit
            let meant = notes.iter().any(|t| match (t.near, t.within) {
                (Some(near), Some(w)) => {
                    let zone = Allowed { on_b: false, near: near.into(), axis: t.axis.map(DVec3::from), within: w };
                    h.depth <= w + 5e-5 || zone.off(h.at) <= w
                }
                _ => true,
            });
            if meant {
                return notes.iter().any(|t| t.within.is_some()).then(|| {
                    Found::Within(Depth { a: a.into(), b: b.into(), depth_mm: h.depth * 1e3, clip: None, time: None, at: h.at })
                });
            }
            Some(Found::Told(Finding {
                kind: "overlap",
                warning: true,
                what: format!("{a} and {b} cut into each other, at least {} mm deep{}", crate::report::mm(h.depth * 1e3, 1), pieces(&pair, h.at, a, b)),
                fix: format!("move them {} mm apart, or if one is welded, bolted or sunk into the other on purpose write 'touch {a} {b}'", crate::report::mm(h.depth * 1e3, 1)),
                a: a.into(),
                b: Some(b.into()),
                depth_mm: h.depth * 1e3,
                at: h.at,
                ..Finding::default()
            }))
        })
        .collect();
    for f in found {
        match f {
            Found::Told(f) => out.findings.push(f),
            Found::Within(d) => out.depths.push(d),
        }
    }
    out.findings.sort_by(|a, b| b.depth_mm.total_cmp(&a.depth_mm));
    out
}

/// Which pieces of two parts meet at a place, by their size; nothing when both parts are one piece.
fn pieces(pair: &Pair, at: DVec3, a: &str, b: &str) -> String {
    let say = |s: &Solid, name: &str| {
        if s.first.len() < 2 {
            return Some(name.to_string());
        }
        let near = (0..s.tris.len()).map(|i| (closest(at, &s.tris[i]).distance_squared(at), s.piece[i])).min_by(|x, y| x.0.total_cmp(&y.0))?.1;
        let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for p in s.tris.iter().zip(&s.piece).filter(|x| *x.1 == near).flat_map(|x| x.0) {
            (lo, hi) = (lo.min(*p), hi.max(*p));
        }
        let size = (hi - lo) * 1e3;
        Some(format!("the {} mm piece of {name}", crate::report::dimensions(size, 0)))
    };
    if pair.a.first.len() < 2 && pair.b.first.len() < 2 {
        return String::new();
    }
    match (say(pair.a, a), say(pair.b, b)) {
        (Some(x), Some(y)) => format!(" ({x} in {y})"),
        _ => String::new(),
    }
}

/// Whether an edge of one goes through the other and sticks out further than `by`: faces that only
/// lie on each other stick out by nothing.
fn crosses(a: &Solid, b: &Solid, by: f64) -> bool {
    let mut stack = vec![(0u32, 0u32)];
    while let Some((i, j)) = stack.pop() {
        let (x, y) = (&a.nodes[i as usize], &b.nodes[j as usize]);
        if ((x.mid - y.mid).abs() - x.half - y.half).max_element() > 0.0 {
            continue;
        }
        if x.count == 1 && y.count == 1 {
            let mut deep = false;
            pierce(&a.tris[x.start as usize], &b.tris[y.start as usize], |_, poke| deep |= poke > by);
            if deep {
                return true;
            }
        } else if y.count == 1 || (x.count > 1 && x.radius > y.radius) {
            let (l, r) = kids(&a.nodes, i);
            stack.extend([(l, j), (r, j)]);
        } else {
            let (l, r) = kids(&b.nodes, j);
            stack.extend([(i, l), (i, r)]);
        }
    }
    false
}
