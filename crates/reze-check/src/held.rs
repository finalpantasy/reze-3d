//! Fixed parts that hang in the air: `part X on Y` that touches nothing that is itself held.
//!
//! The body, every jointed part (the other checks look after those) and skins are held. A fixed
//! part is held when it comes within the allowed gap of a held part, or sits inside one.

use std::collections::HashMap;

use glam::DVec3;

use rayon::prelude::*;

use crate::load::{Model, STILL};
use crate::solid::{closest, kids, lines_gap, pierce, surface, touching, Node, Solid, View};
use crate::loose::Sets;
use crate::{Finding, Options};

/// Clusters reported one by one; the rest are only counted.
const SHOWN: usize = 12;

pub struct Floating {
    pub findings: Vec<Finding>,
    /// Further clusters represented by the last finding, beyond that row itself.
    pub extra: usize,
    /// The boxes of the parts and clusters reported, so the same thing is not told twice.
    pub boxes: Vec<(DVec3, DVec3)>,
}

/// One part of one group as bare triangles in a box tree of its own.
pub struct Part {
    pub group: usize,
    pub id: u32,
    pub tree: Solid,
}
impl Part {
    pub fn lo(&self) -> DVec3 {
        self.tree.nodes[0].mid - self.tree.nodes[0].half
    }
    pub fn hi(&self) -> DVec3 {
        self.tree.nodes[0].mid + self.tree.nodes[0].half
    }
    /// How far the boxes of two parts are apart, along the worst axis; below zero they share room.
    pub fn clear(&self, other: &Part) -> f64 {
        (self.lo() - other.hi()).max(other.lo() - self.hi()).max_element()
    }
}

pub fn parts(groups: &[Solid]) -> Vec<Part> {
    let mut tris: std::collections::BTreeMap<(u32, usize), Vec<[DVec3; 3]>> = Default::default();
    for (g, s) in groups.iter().enumerate() {
        for (t, &p) in s.tris.iter().zip(&s.part) {
            tris.entry((p, g)).or_default().push(*t);
        }
    }
    let tris: Vec<_> = tris.into_iter().collect();
    tris.into_par_iter().map(|((id, group), t)| Part { group, id, tree: surface(t) }).collect()
}

/// Names that engines read as collision shapes.
fn collision(name: &str) -> bool {
    ["UCX_", "UBX_", "UCP_", "USP_"].iter().any(|p| name.starts_with(p))
}

pub fn check(model: &Model, groups: &[Solid], parts: &[Part], skins: &[Solid], o: &Options) -> Floating {
    let mut out = Floating { findings: Vec::new(), extra: 0, boxes: Vec::new() };
    let count = model.part_names.len();
    let root = count as u32;
    let id = |name: &str| model.part_names.iter().position(|n| n == name);
    // a fixed part says what it sits on, and nothing ever moves it by itself
    let mut fixed = vec![false; count];
    for p in &model.notes.parts {
        if !p.moves() && p.parent.is_some() && !collision(&p.name) && !model.movers.iter().any(|m| m.name == p.name) {
            if let Some(k) = id(&p.name) {
                fixed[k] = true;
            }
        }
    }
    if !fixed.contains(&true) {
        return out;
    }

    let mut bbox = vec![(DVec3::INFINITY, DVec3::NEG_INFINITY); count];
    let mut sheet = vec![true; count];
    for s in groups {
        for (k, t) in s.tris.iter().enumerate() {
            let p = s.part[k] as usize;
            sheet[p] &= !s.closed[s.piece[k] as usize];
            for q in t {
                bbox[p] = (bbox[p].0.min(*q), bbox[p].1.max(*q));
            }
        }
    }
    let there: Vec<bool> = bbox.iter().map(|b| b.0.x <= b.1.x).collect();

    // how far apart two parts may be and still count as touching
    let mut told: HashMap<(u32, u32), f64> = HashMap::new();
    for t in &model.notes.touch {
        if let (Some(a), Some(b), Some(w)) = (id(&t.a), id(&t.b), t.within) {
            let w = w + 5e-5;
            for key in [(a as u32, b as u32), (b as u32, a as u32)] {
                let e = told.entry(key).or_insert(w);
                *e = e.max(w);
            }
        }
    }
    // a sheet (decal, card) lies just off the surface it is seen on
    let is_sheet = |p: u32| p < root && sheet[p as usize];
    let allowed = |a: u32, b: u32| {
        let base = if is_sheet(a) || is_sheet(b) { o.gap.max(o.fixed_gap) } else { o.fixed_gap };
        told.get(&(a, b)).map_or(base, |w| w.max(base))
    };
    // spread out from what is held, one ring of neighbors at a time
    let mut is_held: Vec<bool> = fixed.iter().map(|f| !f).collect();
    let view = View::new(STILL);
    let mut front: Vec<(u32, &Solid)> = parts.iter().filter(|p| is_held[p.id as usize]).map(|p| (p.id, &p.tree)).collect();
    front.extend(skins.iter().filter(|s| !s.is_empty()).map(|s| (root, s)));
    let mut wait: Vec<&Part> = parts.iter().filter(|p| !is_held[p.id as usize]).collect();
    let near = |p: &Part, id: u32, tree: &Solid| {
        let t = allowed(p.id, id);
        let (lo, hi) = (tree.nodes[0].mid - tree.nodes[0].half, tree.nodes[0].mid + tree.nodes[0].half);
        (p.lo() - hi).max(lo - p.hi()).max_element() <= t && touching(&p.tree, tree, &view, t)
    };
    while !front.is_empty() && !wait.is_empty() {
        let found: Vec<bool> = wait.par_iter().map(|p| front.iter().any(|&(id, tree)| near(p, id, tree))).collect();
        front = wait.iter().zip(&found).filter(|x| *x.1).map(|x| (x.0.id, &x.0.tree)).collect();
        for &(id, _) in &front {
            is_held[id as usize] = true;
        }
        wait.retain(|p| !is_held[p.id as usize]);
    }
    // what is left may hang together: each such cluster is told once
    let sets = Sets::new(count as u32);
    for (k, p) in wait.iter().enumerate() {
        for q in &wait[k + 1..] {
            if sets.top(p.id) != sets.top(q.id) && near(p, q.id, &q.tree) {
                sets.join(p.id, q.id);
            }
        }
    }

    let loose = |is_held: &[bool]| -> Vec<u32> { (0..count as u32).filter(|&p| there[p as usize] && !is_held[p as usize]).collect() };
    if loose(&is_held).is_empty() {
        return out;
    }
    // a pin buried in a block touches no surface but is held all the same, and the other way round
    let points: Vec<Option<DVec3>> = {
        let mut v = vec![None; count];
        for s in groups {
            for (k, t) in s.tris.iter().enumerate() {
                v[s.part[k] as usize].get_or_insert(t[0]);
            }
        }
        v
    };
    let part_of = |g: usize, p: u32| if g < groups.len() { p } else { root };
    let solids: Vec<&Solid> = groups.iter().chain(skins).collect();
    let held = |is_held: &[bool], p: u32| p == root || is_held[p as usize];
    loop {
        let mut changed = false;
        for p in 0..count as u32 {
            let Some(at) = points[p as usize] else { continue };
            for (g, s) in solids.iter().enumerate() {
                // surfaces of the other side only: what holds a loose part, or what a held part is in
                let other = |piece: u32| {
                    let q = part_of(g, s.part[s.first[piece as usize] as usize]);
                    held(&is_held, q) != held(&is_held, p)
                };
                if !s.inside_but(at, &|piece| !other(piece)) {
                    continue;
                }
                let best = (0..s.tris.len())
                    .filter(|&k| other(s.piece[k]) && s.closed[s.piece[k] as usize])
                    .map(|k| (closest(at, &s.tris[k]).distance_squared(at), k))
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                if let Some((_, k)) = best {
                    // the loose one of the two, and all that hangs on it
                    let loose_one = if held(&is_held, p) { part_of(g, s.part[k]) } else { p };
                    let top = sets.top(loose_one);
                    for q in 0..count as u32 {
                        if sets.top(q) == top {
                            is_held[q as usize] = true;
                        }
                    }
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut clusters: Vec<(u32, Vec<u32>)> = Vec::new();
    for p in loose(&is_held) {
        let top = sets.top(p);
        match clusters.iter_mut().find(|c| c.0 == top) {
            Some(c) => c.1.push(p),
            None => clusters.push((top, vec![p])),
        }
    }
    let name = |p: u32| model.part_names[p as usize].as_str();
    let parent = |p: u32| model.notes.parts.iter().find(|n| n.name == name(p)).and_then(|n| n.parent.as_deref());
    for (k, (top, members)) in clusters.iter().enumerate() {
        let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for &p in members {
            (lo, hi) = (lo.min(bbox[p as usize].0), hi.max(bbox[p as usize].1));
            out.boxes.push(bbox[p as usize]);
        }
        out.boxes.push((lo, hi));
        if k >= SHOWN {
            continue;
        }
        let near = nearest(parts, &|p| !is_held[p as usize] && sets.top(p) == *top, &|p| is_held[p as usize]);
        // with nothing but the skin held, there is no part to name
        let Some(Near { gap, from, to, at }) = near else { continue };
        let (a, b) = (name(from), name(to));
        let mates: Vec<&str> = members.iter().filter(|&&p| p != from).map(|&p| name(p)).collect();
        let with = match mates.len() {
            0 => String::new(),
            1..=3 => format!(" (with {})", mates.join(", ")),
            n => format!(" (with {} and {} more)", mates[..3].join(", "), n - 3),
        };
        let on = parent(from).map_or(String::new(), |p| format!(", fixed on {p},"));
        let mm = (gap * 1e3).ceil().max(1.0);
        let near = if parent(from) == Some(b) || parent(to) == Some(a) {
            String::new()
        } else {
            format!("near ({:.3}, {:.3}, {:.3}) ", at.x + 0.0, at.y + 0.0, at.z + 0.0)
        };
        out.findings.push(Finding {
            kind: "floating",
            warning: true,
            what: format!(
                "{a}{with}{on} touches nothing that is held: {:.1} mm from {b}, the nearest part (up to {:.1} mm counts as touching)",
                gap * 1e3,
                allowed(from, to) * 1e3 - 0.05
            ),
            fix: format!("move {a} until it touches {b}; if it is meant to stand off, write 'touch {a} {b} {near}within {mm:.0}mm'"),
            a: a.into(),
            b: Some(b.into()),
            depth_mm: gap * 1e3,
            at,
            ..Finding::default()
        });
    }
    if clusters.len() > SHOWN {
        out.extra = clusters.len() - SHOWN - 1;
        out.findings.push(Finding {
            kind: "floating",
            warning: true,
            a: name(clusters[SHOWN].1[0]).into(),
            what: format!("{} more fixed parts or groups of parts touch nothing that is held", clusters.len() - SHOWN),
            fix: "fix the ones above first".into(),
            at: (bbox[clusters[SHOWN].1[0] as usize].0 + bbox[clusters[SHOWN].1[0] as usize].1) / 2.0,
            ..Finding::default()
        });
    }
    out
}

struct Near {
    gap: f64,
    from: u32,
    to: u32,
    /// On `from`.
    at: DVec3,
}

/// The least distance between the parts `ours` picks and those `theirs` picks.
fn nearest(parts: &[Part], ours: &dyn Fn(u32) -> bool, theirs: &dyn Fn(u32) -> bool) -> Option<Near> {
    let apart = |x: &Node, y: &Node| ((x.mid - y.mid).abs() - x.half - y.half).max(DVec3::ZERO).length();
    let mut pairs: Vec<(f64, &Part, &Part)> = Vec::new();
    for a in parts.iter().filter(|p| ours(p.id)) {
        pairs.extend(parts.iter().filter(|p| theirs(p.id)).map(|b| (apart(&a.tree.nodes[0], &b.tree.nodes[0]), a, b)));
    }
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut best: Option<Near> = None;
    for (least, a, b) in pairs {
        if best.as_ref().is_some_and(|n| least >= n.gap) {
            break;
        }
        let (x, y) = (&a.tree, &b.tree);
        let mut stack = vec![(0u32, 0u32)];
        while let Some((i, j)) = stack.pop() {
            let (n, m) = (&x.nodes[i as usize], &y.nodes[j as usize]);
            let limit = best.as_ref().map_or(f64::MAX, |n| n.gap);
            if apart(n, m) >= limit {
                continue;
            }
            if n.count == 1 && m.count == 1 {
                let (gap, at) = between(&x.tris[n.start as usize], &y.tris[m.start as usize]);
                if gap < limit {
                    best = Some(Near { gap, from: a.id, to: b.id, at });
                }
                continue;
            }
            // the nearer half is looked at first
            if m.count == 1 || (n.count > 1 && n.radius > m.radius) {
                let (l, r) = kids(&x.nodes, i);
                let (dl, dr) = (apart(&x.nodes[l as usize], m), apart(&x.nodes[r as usize], m));
                stack.extend(if dl < dr { [(r, j), (l, j)] } else { [(l, j), (r, j)] });
            } else {
                let (l, r) = kids(&y.nodes, j);
                let (dl, dr) = (apart(n, &y.nodes[l as usize]), apart(n, &y.nodes[r as usize]));
                stack.extend(if dl < dr { [(i, r), (i, l)] } else { [(i, l), (i, r)] });
            }
        }
    }
    best
}

/// The distance of two triangles and the place on the first where it is measured.
fn between(a: &[DVec3; 3], b: &[DVec3; 3]) -> (f64, DVec3) {
    let mut through = None;
    pierce(a, b, |p, _| through = Some(p));
    if let Some(p) = through {
        return (0.0, p);
    }
    let mut best = (f64::MAX, a[0]);
    let mut take = |d: f64, p: DVec3| {
        if d < best.0 {
            best = (d, p);
        }
    };
    for &p in a {
        take(closest(p, b).distance(p), p);
    }
    for &p in b {
        let q = closest(p, a);
        take(q.distance(p), q);
    }
    for i in 0..3 {
        for j in 0..3 {
            let (p, q) = (a[i], a[(i + 1) % 3]);
            take(lines_gap(p, q, b[j], b[(j + 1) % 3]), (p + q) / 2.0);
        }
    }
    best
}
