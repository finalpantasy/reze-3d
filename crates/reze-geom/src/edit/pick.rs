//! Choosing faces, edges and points by rule.

use super::bvh::Tree;
use super::poly::{edge, Edge, Mesh};
use super::{bad, Kind, State};
use glam::DVec3;
use reze_ops::edit::{Pick, PAINT_BITS};
use reze_types::RezeResult;
use smallvec::SmallVec;
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap};

/// Faces closer in angle than this are one flat face.
const FLAT_DEG: f64 = 1.0;

/// The high ten slot bits hold face marks. Native recipes can bypass the script's limit.
pub(super) fn mark_mask(bit: u8) -> RezeResult<u16> {
    1u16.checked_shl(PAINT_BITS.count_ones() + u32::from(bit))
        .ok_or_else(|| bad(format!("mark bit {bit} is outside 0..=9")))
}

/// Who touches whom, worked out once per choice.
pub struct Links {
    pub edges: Vec<Edge>,
    pub sides: Vec<SmallVec<[u32; 2]>>,
    pub of_face: Vec<SmallVec<[u32; 4]>>,
    pub at_point: Vec<SmallVec<[u32; 4]>>,
    /// Which way the first face traverses the canonical edge, for signed angles.
    reversed: Vec<bool>,
}

impl Links {
    pub fn new(m: &Mesh) -> Links {
        // For a connected sheet, E is about V + F. Cap the contribution
        // from old, unused vertices left behind by preceding edits.
        let estimate = m.f.len() + m.v.len().min(2 * m.f.len());
        let mut id: HashMap<Edge, u32> = HashMap::with_capacity(estimate);
        let mut l = Links {
            edges: Vec::with_capacity(estimate),
            sides: Vec::with_capacity(estimate),
            of_face: Vec::with_capacity(m.f.len()),
            at_point: vec![SmallVec::new(); m.v.len()],
            reversed: Vec::with_capacity(estimate),
        };
        for (i, f) in m.f.iter().enumerate() {
            let mut mine = SmallVec::new();
            for (a, b) in f.sides() {
                let pair = edge(a, b);
                let e = *id.entry(pair).or_insert_with(|| {
                    let e = l.edges.len() as u32;
                    l.edges.push(pair);
                    l.sides.push(SmallVec::new());
                    l.reversed.push(a > b);
                    l.at_point[a as usize].push(e);
                    l.at_point[b as usize].push(e);
                    e
                });
                l.sides[e as usize].push(i as u32);
                mine.push(e);
            }
            l.of_face.push(mine);
        }
        l
    }

    /// Signed degrees, positive on ridges and negative in grooves.
    fn bends(&self, m: &Mesh) -> Vec<f64> {
        self.sides
            .iter()
            .enumerate()
            .map(|(i, s)| match s[..] {
                [f, g] => {
                    let (a, b) = self.edges[i];
                    let (a, b) = if self.reversed[i] { (b, a) } else { (a, b) };
                    let (n, k) = (m.f[f as usize].n, m.f[g as usize].n);
                    let turn = n.cross(k);
                    let angle = turn.length().atan2(n.dot(k)).to_degrees();
                    if turn.dot(m.at(b) - m.at(a)) < 0.0 { -angle } else { angle }
                }
                _ => 0.0,
            })
            .collect()
    }

    pub fn lift(&self, set: &[bool], from: Kind, to: Kind) -> Vec<bool> {
        let on = |i: u32| set[i as usize];
        match (from, to) {
            (Kind::Faces, Kind::Edges) => self.sides.iter().map(|s| s.iter().any(|&f| on(f))).collect(),
            (Kind::Edges, Kind::Faces) => self.of_face.iter().map(|s| s.iter().any(|&e| on(e))).collect(),
            (Kind::Edges, Kind::Points) => self.at_point.iter().map(|s| s.iter().any(|&e| on(e))).collect(),
            (Kind::Points, Kind::Edges) => self.edges.iter().map(|&(a, b)| on(a) && on(b)).collect(),
            (Kind::Faces, Kind::Points) => {
                self.lift(&self.lift(set, from, Kind::Edges), Kind::Edges, to)
            }
            (Kind::Points, Kind::Faces) => self
                .of_face
                .iter()
                .map(|s| s.iter().any(|&e| on(self.edges[e as usize].0) || on(self.edges[e as usize].1)))
                .collect(),
            _ => set.to_vec(),
        }
    }

    /// Connected groups of the chosen faces; `cross` says which edges may be crossed.
    pub fn groups(&self, set: &[bool], cross: impl Fn(u32) -> bool) -> Vec<Vec<usize>> {
        let mut seen = vec![false; set.len()];
        let mut crossed = vec![false; self.edges.len()];
        let mut out = Vec::new();
        for s in 0..set.len() {
            if !set[s] || seen[s] {
                continue;
            }
            seen[s] = true;
            let mut g = vec![s];
            let mut k = 0;
            while k < g.len() {
                for &e in &self.of_face[g[k]] {
                    // All incident faces are queued together, even on non-manifold edges.
                    if std::mem::replace(&mut crossed[e as usize], true) || !cross(e) {
                        continue;
                    }
                    for &f in &self.sides[e as usize] {
                        let f = f as usize;
                        if set[f] && !seen[f] {
                            seen[f] = true;
                            g.push(f);
                        }
                    }
                }
                k += 1;
            }
            g.sort_unstable();
            out.push(g);
        }
        out
    }
}

fn invert(mut set: Vec<bool>) -> Vec<bool> {
    set.iter_mut().for_each(|x| *x = !*x);
    set
}

/// Multi-source breadth-first search. Even a very large count stops at convergence.
fn expand(mut set: Vec<bool>, times: u32, mut visit: impl FnMut(usize, &mut dyn FnMut(u32))) -> Vec<bool> {
    let mut todo: Vec<_> = (0..set.len()).filter(|&i| set[i]).collect();
    let mut start = 0;
    for _ in 0..times {
        let end = todo.len();
        if start == end || end == set.len() {
            break;
        }
        for i in start..end {
            visit(todo[i], &mut |v| {
                if !std::mem::replace(&mut set[v as usize], true) {
                    todo.push(v as usize);
                }
            });
        }
        start = end;
    }
    set
}

fn through_points<I: IntoIterator<Item = u32>>(
    set: Vec<bool>,
    times: u32,
    at_point: &[SmallVec<[u32; 4]>],
    corners: impl Fn(usize) -> I,
) -> Vec<bool> {
    let mut seen = vec![false; at_point.len()];
    expand(set, times, |i, add| {
        for v in corners(i) {
            if !std::mem::replace(&mut seen[v as usize], true) {
                for &o in &at_point[v as usize] {
                    add(o);
                }
            }
        }
    })
}

fn unit(d: &[f64; 3]) -> RezeResult<DVec3> {
    let d = DVec3::from_array(*d);
    if d.length() > 1e-12 && d.is_finite() {
        Ok(d.normalize())
    } else {
        Err(bad("the direction has no length"))
    }
}

/// Caches live only for this immutable view. Most face rules need no edge map.
pub struct Chooser<'a> {
    pub st: &'a State,
    links: OnceCell<Links>,
    bends: OnceCell<Vec<f64>>,
    live: OnceCell<Vec<bool>>,
}

impl Chooser<'_> {
    pub(super) fn links(&self) -> &Links {
        self.links.get_or_init(|| Links::new(&self.st.mesh))
    }

    fn bends(&self) -> &[f64] {
        self.bends.get_or_init(|| self.links().bends(&self.st.mesh))
    }

    fn flat_groups(&self, set: &[bool]) -> Vec<Vec<usize>> {
        let bends = self.bends();
        self.links().groups(set, |e| bends[e as usize].abs() < FLAT_DEG)
    }

    fn count(&self, k: Kind) -> usize {
        match k {
            Kind::Faces => self.st.mesh.f.len(),
            Kind::Edges => self.links().edges.len(),
            _ => self.st.mesh.v.len(),
        }
    }

    fn mid(&self, k: Kind, i: usize) -> DVec3 {
        let m = &self.st.mesh;
        match k {
            Kind::Faces => m.center(&m.f[i]),
            Kind::Edges => {
                let (a, b) = self.links().edges[i];
                (m.at(a) + m.at(b)) / 2.0
            }
            _ => m.v[i],
        }
    }

    fn points_of(&self, mut include: impl FnMut(usize) -> bool) -> Vec<bool> {
        let m = &self.st.mesh;
        let mut points = vec![false; m.v.len()];
        for (i, f) in m.f.iter().enumerate() {
            if include(i) {
                for (v, _) in f.corners() {
                    points[v as usize] = true;
                }
            }
        }
        points
    }

    /// A face uses all its rings, including the outlines of holes.
    fn lift(&self, set: Vec<bool>, from: Kind, to: Kind) -> Vec<bool> {
        match (from, to) {
            _ if from == to => set,
            (Kind::Faces, Kind::Points) => self.points_of(|i| set[i]),
            (Kind::Points, Kind::Faces) => self.st.mesh.f.iter()
                .map(|f| f.corners().any(|(v, _)| set[v as usize])).collect(),
            _ => self.links().lift(&set, from, to),
        }
    }

    /// Points no face uses any more never count.
    fn alive(&self, mut set: Vec<bool>, k: Kind) -> Vec<bool> {
        if k == Kind::Points {
            let live = self.live.get_or_init(|| self.points_of(|_| true));
            for (s, used) in set.iter_mut().zip(live) {
                *s &= *used;
            }
        }
        set
    }

    pub fn eval(&self, p: &Pick, k: Kind) -> RezeResult<Vec<bool>> {
        let m = &self.st.mesh;
        let by_face = |set| Ok(self.lift(set, Kind::Faces, k));
        let by_edge = |set| Ok(self.lift(set, Kind::Edges, k));
        let bends = |g: &dyn Fn(f64) -> bool| by_edge(self.bends().iter().copied().map(g).collect());
        let place = |g: &dyn Fn(DVec3) -> bool| {
            Ok(self.alive((0..self.count(k)).map(|i| g(self.mid(k, i))).collect(), k))
        };
        match p {
            Pick::All => Ok(self.alive(vec![true; self.count(k)], k)),
            Pick::Facing { dir, angle } => {
                let (d, c) = (unit(dir)?, angle.to_radians().cos() - 1e-6);
                by_face(m.f.iter().map(|f| f.n.dot(d) >= c).collect())
            }
            Pick::InBox { min, max } => {
                let (a, b) = (DVec3::from_array(*min), DVec3::from_array(*max));
                let (lo, hi) = (a.min(b) - m.eps(), a.max(b) + m.eps());
                place(&|q| q.cmpge(lo).all() && q.cmple(hi).all())
            }
            Pick::InBall { at, r } => {
                let c = DVec3::from_array(*at);
                place(&|q| q.distance(c) <= r + m.eps())
            }
            Pick::Within(shape) => {
                let mut notes = Vec::new();
                let t = tree_of(&crate::eval_inner(shape, &mut notes)?);
                place(&|q| t.depth(q, DVec3::ZERO) > 0)
            }
            Pick::Sharp { min, max } => bends(&|b| b.abs() >= min - 1e-3 && b.abs() <= max + 1e-3),
            Pick::Ridge => bends(&|b| b > FLAT_DEG),
            Pick::Groove => bends(&|b| b < -FLAT_DEG),
            Pick::Open => by_edge(self.links().sides.iter().map(|s| s.len() == 1).collect()),
            Pick::Longer(d) => {
                by_edge(self.links().edges.iter().map(|&(a, b)| m.at(a).distance(m.at(b)) > *d).collect())
            }
            Pick::Bigger(a) => {
                let mut set = vec![false; m.f.len()];
                for g in self.flat_groups(&vec![true; m.f.len()]) {
                    if g.iter().map(|&i| m.area(&m.f[i])).sum::<f64>() > *a {
                        g.iter().for_each(|&i| set[i] = true);
                    }
                }
                by_face(set)
            }
            Pick::Marked { bit, .. } => {
                let mask = mark_mask(*bit)?;
                by_face(m.f.iter().map(|f| f.slot & mask != 0).collect())
            }
            Pick::Painted { paints, .. } => {
                by_face(m.f.iter().map(|f| paints.contains(&(f.slot & PAINT_BITS))).collect())
            }
            Pick::Made => by_face(m.f.iter().map(|f| f.made).collect()),
            Pick::Picked => match self.st.kind {
                Kind::None => Err(bad("picked() needs an earlier faces(..), edges(..) or points(..)")),
                Kind::Faces => by_face(m.f.iter().map(|f| f.sel).collect()),
                Kind::Edges => by_edge(self.links().edges.iter().map(|e| self.st.edges.contains(e)).collect()),
                Kind::Points => {
                    let mut set = vec![false; m.v.len()];
                    for &v in &self.st.points {
                        if let Some(s) = set.get_mut(v as usize) {
                            *s = true;
                        }
                    }
                    Ok(self.lift(set, Kind::Points, k))
                }
            },
            Pick::Most { dir, of } => {
                let d = unit(dir)?;
                let mut set = self.eval(of, k)?;
                let slack = m.size * 1e-4;
                let heights: Vec<_> = set.iter().enumerate().map(|(i, &hit)| {
                    if hit { self.mid(k, i).dot(d) } else { f64::NEG_INFINITY }
                }).collect();
                let top = heights.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                for (hit, h) in set.iter_mut().zip(heights) {
                    *hit &= h >= top - slack;
                }
                Ok(set)
            }
            Pick::Largest { of, count } => {
                let set = self.eval(of, Kind::Faces)?;
                let mut g: Vec<(f64, Vec<usize>)> = self
                    .flat_groups(&set)
                    .into_iter()
                    .map(|g| (g.iter().map(|&i| m.area(&m.f[i])).sum(), g))
                    .collect();
                g.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1[0].cmp(&b.1[0])));
                // faces of the same size tie, so the answer never hangs on their order
                let least = g.get(count.max(&1).saturating_sub(1) as usize).map_or(0.0, |x| x.0 * (1.0 - 1e-5));
                let mut out = vec![false; set.len()];
                for (_, g) in g.iter().filter(|x| x.0 >= least) {
                    g.iter().for_each(|&i| out[i] = true);
                }
                by_face(out)
            }
            Pick::Flat { of, angle } => self.flood(of, k, |e| self.bends()[e as usize].abs() <= angle + 1e-6),
            Pick::Connected(of) => self.flood(of, k, |_| true),
            Pick::Border(of) => {
                let set = self.eval(of, Kind::Faces)?;
                by_edge(
                    self.links().sides.iter()
                        .map(|s| s.iter().any(|&f| set[f as usize]) && (s.len() == 1 || s.iter().any(|&f| !set[f as usize])))
                        .collect(),
                )
            }
            Pick::Between(a, b) => {
                let (a, b) = (self.eval(a, Kind::Faces)?, self.eval(b, Kind::Faces)?);
                by_edge(
                    self.links().sides.iter()
                        .map(|s| match s[..] {
                            [f, g] => {
                                let (f, g) = (f as usize, g as usize);
                                a[f] && b[g] || a[g] && b[f]
                            }
                            _ => false,
                        })
                        .collect(),
                )
            }
            Pick::Loop(of) => by_edge(self.run_on(self.eval(of, Kind::Edges)?)),
            Pick::EdgeRing(of) => by_edge(self.rung(self.eval(of, Kind::Edges)?)),
            Pick::Sided(n) => by_face(m.f.iter().map(|f| f.rings.len() == 1 && f.rings[0].len() == *n as usize).collect()),
            Pick::Every { of, n } => self.every(&self.eval(of, k)?, k, *n),
            Pick::Share { of, share, seed } => self.share(&self.eval(of, k)?, *share, *seed),
            Pick::Route(a, b) => self.route(a, b, k),
            Pick::Grow { of, times } => Ok(self.grown(self.eval(of, k)?, k, *times)),
            Pick::Shrink { of, times } => {
                let outside = invert(self.eval(of, k)?);
                Ok(self.alive(invert(self.grown(outside, k, *times)), k))
            }
            Pick::And(a, b) => {
                let mut set = self.eval(a, k)?;
                set.iter_mut().zip(self.eval(b, k)?).for_each(|(x, y)| *x &= y);
                Ok(set)
            }
            Pick::Or(a, b) => {
                let mut set = self.eval(a, k)?;
                set.iter_mut().zip(self.eval(b, k)?).for_each(|(x, y)| *x |= y);
                Ok(set)
            }
            Pick::Not(a) => Ok(self.alive(invert(self.eval(a, k)?), k)),
        }
    }

    fn flood(&self, of: &Pick, k: Kind, cross: impl Fn(u32) -> bool) -> RezeResult<Vec<bool>> {
        let seed = self.eval(of, Kind::Faces)?;
        let l = self.links();
        let mut crossed = vec![false; l.edges.len()];
        let out = expand(seed, u32::MAX, |i, add| {
            for &e in &l.of_face[i] {
                if !std::mem::replace(&mut crossed[e as usize], true) && cross(e) {
                    for &f in &l.sides[e as usize] {
                        add(f);
                    }
                }
            }
        });
        Ok(self.lift(out, Kind::Faces, k))
    }

    /// Faces and edges grow through shared corners. Points grow along edges.
    fn grown(&self, set: Vec<bool>, k: Kind, times: u32) -> Vec<bool> {
        if times == 0 || !set.contains(&true) || !set.contains(&false) {
            return set;
        }
        let m = &self.st.mesh;
        if k == Kind::Faces {
            if times == 1 {
                let points = self.points_of(|i| set[i]);
                return self.lift(points, Kind::Points, Kind::Faces);
            }
            let mut at_point = vec![SmallVec::new(); m.v.len()];
            for (i, f) in m.f.iter().enumerate() {
                for (v, _) in f.corners() {
                    at_point[v as usize].push(i as u32);
                }
            }
            return through_points(set, times, &at_point, |i| m.f[i].corners().map(|(v, _)| v));
        }
        let l = self.links();
        if k == Kind::Edges {
            return through_points(set, times, &l.at_point, |i| {
                let (a, b) = l.edges[i];
                [a, b]
            });
        }
        expand(set, times, |i, add| {
            for &e in &l.at_point[i] {
                let (a, b) = l.edges[e as usize];
                add(if a as usize == i { b } else { a });
            }
        })
    }

    /// Follows each chosen edge onward through edges of the same kind that carry on its line.
    fn run_on(&self, mut set: Vec<bool>) -> Vec<bool> {
        let (l, m) = (self.links(), &self.st.mesh);
        let bends = self.bends();
        let sort = |e: usize| (l.sides[e].len(), bends[e].abs() > 20.0);
        for s in 0..set.len() {
            if !set[s] {
                continue;
            }
            for (from, to) in [l.edges[s], (l.edges[s].1, l.edges[s].0)] {
                let (mut e, mut from, mut to) = (s, from, to);
                loop {
                    let d = (m.at(to) - m.at(from)).normalize_or_zero();
                    let next = l.at_point[to as usize]
                        .iter()
                        .map(|&x| x as usize)
                        .filter(|&x| x != e && sort(x) == sort(s))
                        .map(|x| {
                            let o = if l.edges[x].0 == to { l.edges[x].1 } else { l.edges[x].0 };
                            (d.dot((m.at(o) - m.at(to)).normalize_or_zero()), x, o)
                        })
                        .filter(|c| c.0 > 0.6)
                        .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)));
                    match next {
                        Some((_, x, o)) if !set[x] => {
                            set[x] = true;
                            (e, from, to) = (x, to, o);
                        }
                        _ => break,
                    }
                }
            }
        }
        set
    }

    /// Why a rule matched nothing: what came closest.
    pub fn near(&self, p: &Pick, k: Kind) -> String {
        let m = &self.st.mesh;
        let at = |q: DVec3| format!("({:.3}, {:.3}, {:.3}) m", q.x + 0.0, q.y + 0.0, q.z + 0.0);
        let what = k.name();
        let closest = |gap: &dyn Fn(DVec3) -> f64| {
            let alive = self.alive(vec![true; self.count(k)], k);
            (0..alive.len())
                .filter(|&i| alive[i])
                .map(|i| self.mid(k, i))
                .map(|q| (gap(q), q))
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map_or("the shape is empty".into(), |(d, q)| {
                    format!("the nearest {what} has its middle at {}, {d:.4} m outside", at(q))
                })
        };
        match p {
            Pick::Facing { dir, .. } => {
                let d = DVec3::from_array(*dir).normalize_or_zero();
                m.f.iter()
                    .max_by(|a, b| a.n.dot(d).total_cmp(&b.n.dot(d)))
                    .map_or("the shape is empty".into(), |f| {
                        format!(
                            "the closest face points to ({:.2}, {:.2}, {:.2}), {:.1} deg away; its middle is at {}",
                            f.n.x + 0.0, f.n.y + 0.0, f.n.z + 0.0,
                            f.n.dot(d).clamp(-1.0, 1.0).acos().to_degrees(),
                            at(m.center(f))
                        )
                    })
            }
            Pick::InBox { min, max } => {
                let (a, b) = (DVec3::from_array(*min), DVec3::from_array(*max));
                closest(&|q| q.distance(q.clamp(a.min(b), a.max(b))))
            }
            Pick::InBall { at: c, r } => closest(&|q| q.distance(DVec3::from_array(*c)) - r),
            Pick::Within(_) => format!("no {what} has its middle inside that shape; is it in the right place?"),
            Pick::Sharp { min, .. } => {
                let top = self.bends().iter().fold(0.0f64, |a, b| a.max(b.abs()));
                format!("the sharpest edge bends {top:.1} deg, the rule starts at {min:.1} deg")
            }
            Pick::Ridge => "no edge sticks out".into(),
            Pick::Groove => "no edge folds inward".into(),
            Pick::Open => "the surface is closed, it has no open border".into(),
            Pick::Longer(d) => {
                let top = self.links().edges.iter().map(|&(a, b)| m.at(a).distance(m.at(b))).fold(0.0, f64::max);
                format!("the longest edge is {top:.4} m, the rule needs more than {d} m")
            }
            Pick::Bigger(a) => {
                let top = self
                    .flat_groups(&vec![true; m.f.len()])
                    .iter()
                    .map(|g| g.iter().map(|&i| m.area(&m.f[i])).sum::<f64>())
                    .fold(0.0, f64::max);
                format!("the largest face has {top:.5} m2, the rule needs more than {a} m2")
            }
            Pick::Marked { name, .. } => {
                format!("no face carries the mark \"{name}\" here (it was cut away, or put on another shape)")
            }
            Pick::Painted { name, .. } => format!("no face has the look \"{name}\" here"),
            Pick::Made => "the last step made no new faces".into(),
            Pick::Shrink { .. } => "nothing is left after shrinking; shrink fewer times".into(),
            Pick::Most { of, .. }
            | Pick::Largest { of, .. }
            | Pick::Flat { of, .. }
            | Pick::Every { of, .. }
            | Pick::Share { of, .. }
            | Pick::Grow { of, .. } => self.near(of, k),
            Pick::Connected(of) => self.near(of, k),
            Pick::Loop(of) | Pick::EdgeRing(of) => self.near(of, Kind::Edges),
            Pick::Sided(n) => {
                let mut have: Vec<usize> = m.f.iter().map(|f| f.corners().count()).collect();
                have.sort_unstable();
                have.dedup();
                let have = have.iter().take(8).map(usize::to_string).collect::<Vec<_>>().join(", ");
                format!("no face has {n} sides; the numbers of sides here are {have}")
            }
            Pick::Route(..) => "both ends of the route touch, so no edge lies between them".into(),
            Pick::Border(of) => match self.eval(of, Kind::Faces) {
                Ok(s) if s.iter().any(|x| *x) => "those faces are a whole closed body, so they have no border".into(),
                _ => self.near(of, Kind::Faces),
            },
            Pick::Between(a, b) | Pick::And(a, b) => {
                let sort = if matches!(p, Pick::And(..)) { k } else { Kind::Faces };
                let n = |p: &Pick| self.eval(p, sort).map_or(0, |s| s.iter().filter(|x| **x).count());
                match (n(a), n(b)) {
                    (0, _) => self.near(a, sort),
                    (_, 0) => self.near(b, sort),
                    (x, y) => format!(
                        "the first rule matches {x} {w} and the second {y}, but {} both",
                        if sort == k { "none fits" } else { "no edge lies between" },
                        w = sort.many()
                    ),
                }
            }
            Pick::Or(a, b) => format!("{}; {}", self.near(a, k), self.near(b, k)),
            Pick::Not(_) => format!("the rule inside not(..) matches every {what}"),
            Pick::All | Pick::Picked => "nothing is there".into(),
        }
    }
}

pub fn tree_of(m: &reze_types::MeshData) -> Tree {
    let p = |i: u32| DVec3::from_array(m.positions[i as usize].map(f64::from));
    Tree::new(m.indices.iter().map(|t| t.map(p)).collect())
}

impl State {
    pub fn choose(&mut self, p: &Pick, k: Kind) -> RezeResult<()> {
        let c = Chooser { st: self, links: OnceCell::new(), bends: OnceCell::new(), live: OnceCell::new() };
        let set = c.eval(p, k)?;
        if !set.contains(&true) {
            return Err(bad(format!("{} matched nothing: {}", k.many(), c.near(p, k))));
        }
        let mut edges = BTreeSet::new();
        if k == Kind::Edges {
            edges = c.links().edges.iter().zip(&set).filter_map(|(&e, &s)| s.then_some(e)).collect();
        }
        self.clear();
        self.kind = k;
        match k {
            Kind::Faces => self.mesh.f.iter_mut().zip(set).for_each(|(f, s)| f.sel = s),
            Kind::Edges => self.edges = edges,
            _ => self.points = (0..set.len() as u32).filter(|&i| set[i as usize]).collect(),
        }
        Ok(())
    }
}
