//! New edges in existing faces: plane cuts, stamped outlines, loop cuts, grids; and dissolve.

use super::pick::Links;
use super::poly::{basis, cross2, edge, in_rings, Edge, Mesh, Poly};
use super::{bad, Kind, State};
use glam::{DVec2, DVec3};
use rayon::prelude::*;
use reze_ops::edit::CutAt;
use reze_types::RezeResult;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::f64::consts::TAU;

pub enum Outline {
    Points(Vec<DVec3>),
    /// A line with two ends, or closed if it ends on its first point.
    Path(Vec<DVec3>),
    Rects { at: DVec3, size: [f64; 2], corner: f64, count: [u32; 2], step: [f64; 2] },
    Circle { at: DVec3, r: f64, sides: u32 },
}

/// Directions in a face seen from the front: right and up (up is north on floors).
fn screen(n: DVec3) -> (DVec3, DVec3) {
    let up = if n.y.abs() < 0.9 { DVec3::Y } else { -DVec3::Z * n.y.signum() };
    let right = up.cross(n).normalize_or(DVec3::X);
    (right, n.cross(right))
}

impl Mesh {
    /// Cuts face `f` along `chords` and returns the pieces.
    fn slice(&self, f: usize, chords: &[(u32, u32)]) -> Vec<Poly> {
        let old = &self.f[f];
        let sides: Vec<(u32, u32)> = old.sides().collect();
        let mut out = self.trace(&sides, chords, old);
        for p in &mut out {
            p.made = true;
        }
        out
    }

    fn put_slices(&mut self, cuts: &BTreeMap<usize, Vec<(u32, u32)>>) {
        let work: Vec<(usize, Vec<Poly>)> =
            cuts.iter().collect::<Vec<_>>().par_iter().map(|(f, c)| (**f, self.slice(**f, c))).collect();
        for (f, parts) in work {
            if parts.is_empty() {
                continue;
            }
            self.f[f].rings.clear();
            self.f.extend(parts);
        }
        self.f.retain(|f| !f.rings.is_empty());
        self.refresh_all();
    }

    /// Cuts the marked faces along a plane. Returns the edges on the plane.
    pub fn plane(&mut self, which: &[bool], at: DVec3, n: DVec3) -> BTreeSet<Edge> {
        let eps = self.eps();
        let mut side: Vec<f64> = self
            .v
            .par_iter()
            .map(|p| {
                let d = (*p - at).dot(n);
                if d.abs() < eps { 0.0 } else { d }
            })
            .collect();
        let mut wanted: BTreeSet<Edge> = BTreeSet::new();
        for (f, _) in self.f.iter().zip(which).filter(|x| *x.1) {
            for (a, b) in f.sides() {
                if side[a as usize] * side[b as usize] < 0.0 {
                    wanted.insert(edge(a, b));
                }
            }
        }
        let mut cuts = BTreeMap::new();
        for e in wanted {
            let (a, b) = (side[e.0 as usize], side[e.1 as usize]);
            let t = a / (a - b);
            let v = self.add(self.at(e.0).lerp(self.at(e.1), t));
            side.push(0.0);
            cuts.insert(e, vec![(t, v)]);
        }
        self.split_edges(&mut cuts);
        let mut line = BTreeSet::new();
        let mut chords: BTreeMap<usize, Vec<(u32, u32)>> = BTreeMap::new();
        for (i, f) in self.f.iter().enumerate().filter(|x| which[x.0]) {
            let mut on: Vec<u32> = f.corners().map(|c| c.0).filter(|&v| side[v as usize] == 0.0).collect();
            on.sort_unstable();
            on.dedup();
            if on.len() < 2 || f.corners().all(|c| side[c.0 as usize] == 0.0) {
                continue;
            }
            let along = n.cross(f.n);
            if along.length() < 1e-6 {
                continue;
            }
            on.sort_by(|&a, &b| self.at(a).dot(along).total_cmp(&self.at(b).dot(along)).then(a.cmp(&b)));
            let sides: HashSet<Edge> = f.sides().map(|(a, b)| edge(a, b)).collect();
            let rings = self.flat(f);
            let (x, y) = basis(f.n);
            for w in on.windows(2) {
                let e = edge(w[0], w[1]);
                if sides.contains(&e) {
                    line.insert(e);
                    continue;
                }
                let mid = (self.at(w[0]) + self.at(w[1])) / 2.0;
                if in_rings(DVec2::new(mid.dot(x), mid.dot(y)), &rings) {
                    line.insert(e);
                    chords.entry(i).or_default().push((w[0], w[1]));
                }
            }
        }
        self.put_slices(&chords);
        line
    }
}

impl State {
    pub fn cut_plane(&mut self, at: DVec3, n: DVec3) -> RezeResult<()> {
        let n = n.try_normalize().ok_or_else(|| bad("the cutting direction has no length"))?;
        let which: Vec<bool> = match self.kind {
            Kind::Faces => self.mesh.f.iter().map(|f| f.sel).collect(),
            Kind::None => vec![true; self.mesh.f.len()],
            // a second cut goes through the whole shape like the first
            Kind::Edges if self.knifed => vec![true; self.mesh.f.len()],
            _ => return Err(bad("this cuts chosen faces, or the whole shape if nothing is chosen; write |> faces(...) before it")),
        };
        let (lo, hi) = self.reach(&which, n);
        let line = self.mesh.plane(&which, at, n);
        if line.is_empty() {
            let d = at.dot(n);
            return Err(bad(format!(
                "the cut at {d:.4} m misses; along that direction the faces run from {lo:.4} to {hi:.4} m"
            )));
        }
        let whole = self.kind != Kind::Faces;
        self.choose_edges(line);
        self.knifed = whole;
        Ok(())
    }

    fn reach(&self, which: &[bool], n: DVec3) -> (f64, f64) {
        let m = &self.mesh;
        m.f.iter()
            .zip(which)
            .filter(|x| *x.1)
            .flat_map(|(f, _)| f.corners().map(|c| m.at(c.0).dot(n)))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), d| (l.min(d), h.max(d)))
    }

    pub fn divide(&mut self, size: f64) -> RezeResult<()> {
        if !(size > 0.0 && size.is_finite()) {
            return Err(bad("the size must be more than zero"));
        }
        // every patch gets its own even grid
        let patches = self.patches(false)?;
        self.mesh.f.iter_mut().for_each(|f| f.patch = 0);
        for (k, p) in patches.iter().enumerate() {
            p.iter().for_each(|&i| self.mesh.f[i].patch = k as u32 + 1);
        }
        for k in 1..=patches.len() as u32 {
            for n in [DVec3::X, DVec3::Y, DVec3::Z] {
                let which = |m: &Mesh| m.f.iter().map(|f| f.patch == k).collect::<Vec<bool>>();
                let (lo, hi) = self.reach(&which(&self.mesh), n);
                let parts = ((hi - lo) / size - 1e-6).ceil();
                if parts > 4096.0 || self.mesh.f.len() as f64 * parts > 5e7 {
                    return Err(bad(format!("{size} m is too fine for faces {:.3} m long", hi - lo)));
                }
                for i in 1..parts as usize {
                    let at = lo + (hi - lo) * i as f64 / parts;
                    let which = which(&self.mesh);
                    self.mesh.plane(&which, n * at, n);
                }
            }
        }
        Ok(())
    }

    pub fn stamp(&mut self, o: Outline) -> RezeResult<()> {
        let sel = self.chosen()?;
        let m = &self.mesh;
        let n = sel.iter().map(|&i| m.area_normal(&m.f[i])).sum::<DVec3>().normalize_or_zero();
        let front: Vec<usize> = sel.iter().copied().filter(|&i| m.f[i].n.dot(n) > 0.05).collect();
        if n == DVec3::ZERO || front.is_empty() {
            return Err(bad("the chosen faces look in all directions; choose one side first"));
        }
        let path = matches!(o, Outline::Path(_));
        let (x, y) = screen(n);
        let flat = |p: DVec3| DVec2::new(p.dot(x), p.dot(y));
        let outlines: Vec<Vec<DVec2>> = match o {
            Outline::Points(p) => vec![p.into_iter().map(flat).collect()],
            Outline::Path(p) => vec![p.into_iter().map(flat).collect()],
            Outline::Circle { at, r, sides } => {
                if !(r > 0.0) || !(3..=1024).contains(&sides) {
                    return Err(bad("a circle needs a radius above zero and 3 to 1024 sides"));
                }
                let c = flat(at);
                vec![(0..sides)
                    .map(|k| {
                        let (s, t) = (TAU * k as f64 / sides as f64).sin_cos();
                        c + DVec2::new(t, s) * r
                    })
                    .collect()]
            }
            Outline::Rects { at, size: [w, h], corner, count, step } => {
                if !(w > 0.0 && h > 0.0) || corner < 0.0 || corner * 2.0 >= w.min(h) {
                    return Err(bad("width and height must be more than zero, and the corner radius under half of both"));
                }
                if count.contains(&0) || count[0] as u64 * count[1] as u64 > 100_000 {
                    return Err(bad("columns and rows must be 1 or more, 100000 in total at most"));
                }
                if count[0] > 1 && step[0] <= w || count[1] > 1 && step[1] <= h {
                    return Err(bad("the steps must be larger than the width and height, or the outlines overlap"));
                }
                let c = flat(at);
                let mut one = Vec::new();
                for (k, (sx, sy)) in [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)].into_iter().enumerate() {
                    let q = DVec2::new(sx * (w / 2.0 - corner), sy * (h / 2.0 - corner));
                    if corner == 0.0 {
                        one.push(q);
                        continue;
                    }
                    for s in 0..=5 {
                        let (sin, cos) = (TAU / 4.0 * (k as f64 + s as f64 / 5.0)).sin_cos();
                        one.push(q + DVec2::new(cos, sin) * corner);
                    }
                }
                let mut all = Vec::new();
                for j in 0..count[1] {
                    for i in 0..count[0] {
                        let mid = |k: u32, n: u32| k as f64 - (n as f64 - 1.0) / 2.0;
                        let d = c + DVec2::new(mid(i, count[0]) * step[0], mid(j, count[1]) * step[1]);
                        all.push(one.iter().map(|p| *p + d).collect());
                    }
                }
                all
            }
        };
        if outlines.iter().flatten().any(|p| !p.is_finite()) {
            return Err(bad("the outline has points that are not numbers"));
        }
        let eps = self.mesh.eps();
        let segs: Vec<(DVec2, DVec2)> = outlines
            .iter()
            .flat_map(|o| (0..o.len() - usize::from(path)).map(|i| (o[i], o[(i + 1) % o.len()])))
            .filter(|(a, b)| a.distance(*b) > eps)
            .collect();
        let (lo, hi) = front
            .iter()
            .flat_map(|&i| self.mesh.f[i].corners())
            .map(|c| flat(self.mesh.at(c.0)))
            .fold((DVec2::INFINITY, DVec2::NEG_INFINITY), |(l, h), p| (l.min(p), h.max(p)));

        if path {
            self.check_path(&outlines[0], &segs, &front, &flat)?;
        }

        // where outlines cross the sides of faces, and where outline corners lie on them
        let m = &mut self.mesh;
        let sides: BTreeSet<Edge> = front.iter().flat_map(|&i| m.f[i].sides().map(|(a, b)| edge(a, b))).collect();
        let mut sorted: Vec<usize> = (0..segs.len()).collect();
        let left = |s: &(DVec2, DVec2)| s.0.x.min(s.1.x);
        sorted.sort_by(|&a, &b| left(&segs[a]).total_cmp(&left(&segs[b])).then(a.cmp(&b)));
        let mut cuts: BTreeMap<Edge, Vec<(f64, u32)>> = BTreeMap::new();
        for e in sides {
            let (a, b) = (flat(m.at(e.0)), flat(m.at(e.1)));
            let d = b - a;
            let long = d.length();
            if long < eps {
                continue;
            }
            let mut ts: Vec<f64> = Vec::new();
            let (low, top) = (a.min(b) - eps, a.max(b) + eps);
            for &s in &sorted {
                let (p, q) = segs[s];
                if p.x.min(q.x) > top.x {
                    break;
                }
                if p.x.max(q.x) < low.x || p.y.min(q.y) > top.y || p.y.max(q.y) < low.y {
                    continue;
                }
                let (dp, dq) = (cross2(d, p - a) / long, cross2(d, q - a) / long);
                if dp.abs() < eps {
                    ts.push((p - a).dot(d) / (long * long));
                }
                // the last point of an open path starts no piece of its own
                if path && dq.abs() < eps {
                    ts.push((q - a).dot(d) / (long * long));
                }
                if dq.abs() >= eps && dp.abs() >= eps && dp * dq < 0.0 {
                    ts.push((p.lerp(q, dp / (dp - dq)) - a).dot(d) / (long * long));
                }
            }
            ts.retain(|t| t * long > eps && (1.0 - t) * long > eps);
            ts.sort_by(f64::total_cmp);
            ts.dedup_by(|x, y| (*x - *y).abs() * long < eps);
            if !ts.is_empty() {
                let (pa, pb) = (m.at(e.0), m.at(e.1));
                cuts.insert(e, ts.into_iter().map(|t| (t, m.add(pa.lerp(pb, t)))).collect());
            }
        }
        m.split_edges(&mut cuts);
        let mut chords: BTreeMap<usize, Vec<(u32, u32)>> = BTreeMap::new();
        for &i in &front {
            let f = m.f[i].clone();
            let rings: Vec<Vec<DVec2>> =
                f.rings.iter().map(|r| r.iter().map(|c| flat(m.at(c.0))).collect()).collect();
            let ids: Vec<u32> = f.corners().map(|c| c.0).collect();
            let pts: Vec<DVec2> = rings.iter().flatten().copied().collect();
            let mut by_x: Vec<usize> = (0..pts.len()).collect();
            by_x.sort_by(|&a, &b| pts[a].x.total_cmp(&pts[b].x).then(a.cmp(&b)));
            let (l, h) = pts.iter().fold((pts[0], pts[0]), |(l, h), p| (l.min(*p), h.max(*p)));
            let o = m.at(ids[0]);
            let edges: HashSet<Edge> = f.sides().map(|(a, b)| edge(a, b)).collect();
            let mut inner: HashMap<[i64; 2], u32> = HashMap::new();
            for &(p, q) in &segs {
                if p.x.min(q.x) > h.x + eps || p.x.max(q.x) < l.x - eps || p.y.min(q.y) > h.y + eps || p.y.max(q.y) < l.y - eps {
                    continue;
                }
                let d = q - p;
                let long = d.length();
                // ring points on this piece of outline
                let mut on: Vec<(f64, u32)> = Vec::new();
                let from = by_x.partition_point(|&k| pts[k].x < p.x.min(q.x) - eps);
                for &k in &by_x[from..] {
                    if pts[k].x > p.x.max(q.x) + eps {
                        break;
                    }
                    let t = (pts[k] - p).dot(d) / long;
                    if cross2(d, pts[k] - p).abs() / long < eps * 1.5 && t > -eps && t < long + eps {
                        on.push((t, ids[k]));
                    }
                }
                for (end, t) in [(p, 0.0), (q, long)] {
                    if on.iter().any(|x| (x.0 - t).abs() < eps * 1.5) || !in_rings(end, &rings) {
                        continue;
                    }
                    let key = [(end.x / eps).round() as i64, (end.y / eps).round() as i64];
                    let v = *inner.entry(key).or_insert_with(|| {
                        // lift the point onto the plane of the face, looking along n
                        let s = x * end.x + y * end.y;
                        m.add(s + n * ((o - s).dot(f.n) / n.dot(f.n)))
                    });
                    on.push((t, v));
                }
                on.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                on.dedup_by_key(|x| x.1);
                for w in on.windows(2) {
                    let mid = p + d * ((w[0].0 + w[1].0) / 2.0 / long);
                    if w[0].1 != w[1].1 && !edges.contains(&edge(w[0].1, w[1].1)) && in_rings(mid, &rings) {
                        chords.entry(i).or_default().push((w[0].1, w[1].1));
                    }
                }
            }
        }
        if path {
            let line: BTreeSet<Edge> = chords.values().flatten().map(|c| edge(c.0, c.1)).collect();
            if chords.is_empty() {
                return Err(bad("the path cuts nothing: it misses the chosen faces, or runs along edges that are there already"));
            }
            m.put_slices(&chords);
            self.choose_edges(line);
            return Ok(());
        }
        let was = m.f.len();
        let made_from: Vec<bool> = m.f.iter().map(|f| f.sel).collect();
        m.put_slices(&chords);
        debug_assert!(m.f.len() + was > 0 && made_from.len() == was);
        self.kind = Kind::Faces;
        let m = &self.mesh;
        // sorted by left end, so each face only tests outlines around it
        let boxes: Vec<(DVec2, DVec2)> = outlines
            .iter()
            .map(|o| o.iter().fold((o[0], o[0]), |(l, h), p| (l.min(*p), h.max(*p))))
            .collect();
        let hit: Vec<bool> = m
            .f
            .par_iter()
            .map(|f| {
                if !f.sel || f.n.dot(n) <= 0.05 {
                    return false;
                }
                let p = flat(m.inner_point(f));
                outlines.iter().zip(&boxes).any(|(o, (l, h))| {
                    p.cmpge(*l).all() && p.cmple(*h).all() && in_rings(p, std::slice::from_ref(o))
                })
            })
            .collect();
        if !hit.iter().any(|h| *h) {
            let (ol, oh) = boxes.iter().fold((DVec2::INFINITY, DVec2::NEG_INFINITY), |(l, h), b| (l.min(b.0), h.max(b.1)));
            return Err(bad(format!(
                "the outline misses the chosen faces. Seen from the front they span {:.3}..{:.3} m across and {:.3}..{:.3} m up; the outline spans {:.3}..{:.3} and {:.3}..{:.3}",
                lo.x, hi.x, lo.y, hi.y, ol.x, oh.x, ol.y, oh.y
            )));
        }
        self.mesh.f.iter_mut().zip(hit).for_each(|(f, h)| f.sel = h);
        Ok(())
    }

    pub fn loop_cut(&mut self, at: CutAt) -> RezeResult<()> {
        self.need(Kind::Edges)?;
        match at {
            CutAt::Count(n) if !(1..=1000).contains(&n) => return Err(bad("the number of cuts must be 1 to 1000")),
            CutAt::Share(s) if !(s > 0.0 && s < 1.0) => return Err(bad("the share must be between 0 and 1")),
            CutAt::Distance(d) if !(d > 0.0) => return Err(bad("the distance must be more than zero")),
            _ => {}
        }
        let mut line: BTreeSet<Edge> = BTreeSet::new();
        let mut rings = 0;
        for start in std::mem::take(&mut self.edges) {
            let m = &mut self.mesh;
            let mut side: HashMap<(u32, u32), usize> = HashMap::new();
            for (i, f) in m.f.iter().enumerate() {
                side.extend(f.sides().map(|s| (s, i)));
            }
            if !side.contains_key(&start) && !side.contains_key(&(start.1, start.0)) {
                continue; // an earlier ring already cut this edge
            }
            // measure from the lower, then left, then back end
            let low = |v: u32| {
                let p = m.at(v);
                [p.y, p.x, p.z].map(|x| (x / (m.size * 1e-6).max(1e-9)).round())
            };
            let (a, b) = if low(start.0) <= low(start.1) { start } else { (start.1, start.0) };
            let mut edges = vec![(a, b)];
            let mut faces: Vec<usize> = Vec::new();
            for back in [false, true] {
                let mut e = (a, b);
                loop {
                    // on the way back the face is on the other side of the first edge
                    let key = if back { (e.1, e.0) } else { e };
                    let Some(&f) = side.get(&key) else { break };
                    let p = &m.f[f];
                    if p.rings.len() != 1 || p.rings[0].len() != 4 || faces.contains(&f) {
                        break;
                    }
                    faces.push(f);
                    let r = &p.rings[0];
                    let i = (0..4).find(|&i| (r[i].0, r[(i + 1) % 4].0) == key).unwrap_or(0);
                    let (c, d) = (r[(i + 2) % 4].0, r[(i + 3) % 4].0);
                    // the opposite edge, running the same way as the first
                    e = if back { (c, d) } else { (d, c) };
                    if edges.contains(&e) {
                        break;
                    }
                    edges.push(e);
                }
            }
            if faces.is_empty() {
                continue;
            }
            rings += 1;
            let mut cuts: BTreeMap<Edge, Vec<(f64, u32)>> = BTreeMap::new();
            let mut row: HashMap<Edge, Vec<u32>> = HashMap::new();
            for &(p, q) in &edges {
                let (pp, pq) = (m.at(p), m.at(q));
                let long = pp.distance(pq);
                let ts: Vec<f64> = match at {
                    CutAt::Count(n) => (1..=n).map(|k| k as f64 / (n + 1) as f64).collect(),
                    CutAt::Share(s) => vec![s],
                    CutAt::Distance(d) if d >= long * (1.0 - 1e-9) => {
                        return Err(bad(format!("{d} m is longer than the edge, which has {long:.4} m")));
                    }
                    CutAt::Distance(d) => vec![d / long],
                };
                let e = edge(p, q);
                for t in ts {
                    let v = m.add(pp.lerp(pq, t));
                    row.entry(e).or_default().push(v);
                    cuts.entry(e).or_default().push((if p < q { t } else { 1.0 - t }, v));
                }
            }
            m.split_edges(&mut cuts);
            let mut chords: BTreeMap<usize, Vec<(u32, u32)>> = BTreeMap::new();
            for f in faces {
                let ids: HashSet<u32> = m.f[f].corners().map(|c| c.0).collect();
                let mine: Vec<&Vec<u32>> =
                    edges.iter().filter_map(|&(p, q)| row.get(&edge(p, q))).filter(|r| ids.contains(&r[0])).collect();
                if let [x, y] = mine[..] {
                    for (p, q) in x.iter().zip(y) {
                        chords.entry(f).or_default().push((*p, *q));
                        line.insert(edge(*p, *q));
                    }
                }
            }
            m.put_slices(&chords);
        }
        if rings == 0 {
            return Err(bad("no chosen edge borders a face with four sides, so no ring of faces crosses it; use knife(...) there"));
        }
        self.choose_edges(line);
        Ok(())
    }

    pub fn dissolve(&mut self) -> RezeResult<()> {
        const FLAT: f64 = 5.0;
        let l = Links::new(&self.mesh);
        let set: Vec<bool>;
        let mut cross = vec![false; l.edges.len()];
        match self.kind {
            Kind::Faces => {
                set = self.mesh.f.iter().map(|f| f.sel).collect();
                cross.fill(true);
            }
            Kind::Edges => {
                for (c, e) in cross.iter_mut().zip(&l.edges) {
                    *c = self.edges.contains(e);
                }
                set = l.lift(&cross, Kind::Edges, Kind::Faces);
            }
            _ => {
                let pick = self.chosen_points()?;
                // a point in the middle of an edge just goes; others take their edges with them
                for &v in &pick {
                    if l.at_point[v as usize].len() == 2 {
                        for f in &mut self.mesh.f {
                            for r in &mut f.rings {
                                if r.len() > 3 && r.iter().any(|c| c.0 == v) {
                                    r.retain(|c| c.0 != v);
                                    f.dirty = true;
                                }
                            }
                        }
                    } else {
                        l.at_point[v as usize].iter().for_each(|&e| cross[e as usize] = true);
                    }
                }
                self.mesh.refresh_all();
                set = l.lift(&cross, Kind::Edges, Kind::Faces);
            }
        }
        let mut merged = Vec::new();
        for g in l.groups(&set, |e| cross[e as usize] && l.sides[e as usize].len() == 2) {
            if g.len() < 2 {
                continue;
            }
            let m = &self.mesh;
            let n = g.iter().map(|&i| m.area_normal(&m.f[i])).sum::<DVec3>().normalize_or_zero();
            let worst = g.iter().map(|&i| m.f[i].n.dot(n)).fold(1.0, f64::min).clamp(-1.0, 1.0).acos().to_degrees();
            if worst > FLAT {
                return Err(bad(format!(
                    "these faces bend {worst:.1} deg away from flat (limit {FLAT} deg); choose flat ones with faces(flat(...)), or use flatten() first"
                )));
            }
            let made = m.merge_group(&g).map_err(bad)?;
            if made.is_empty() {
                return Err(bad("these faces have no common outline"));
            }
            for i in g {
                self.mesh.f[i].rings.clear();
            }
            merged.extend(made.into_iter().map(|f| Poly { made: true, sel: true, ..f }));
        }
        if merged.is_empty() && self.kind != Kind::Points {
            return Err(bad("nothing to join: choose two or more neighboring faces, or the edge between them"));
        }
        self.mesh.f.extend(merged);
        self.mesh.f.retain(|f| !f.rings.is_empty());
        self.mesh.drop_straight(0);
        self.mesh.refresh_all();
        if self.kind != Kind::Faces {
            self.clear();
        }
        Ok(())
    }
}

impl State {
    /// A path must not cross itself, and its ends must lie on or beyond the sides of the faces.
    fn check_path(
        &self,
        line: &[DVec2],
        segs: &[(DVec2, DVec2)],
        front: &[usize],
        flat: &impl Fn(DVec3) -> DVec2,
    ) -> RezeResult<()> {
        let eps = self.mesh.eps();
        for (i, &(a, b)) in segs.iter().enumerate() {
            for &(c, d) in segs.iter().skip(i + 2) {
                let (u, w) = (b - a, d - c);
                let apart = |x: f64, y: f64| x * y < 0.0;
                if apart(cross2(u, c - a), cross2(u, d - a)) && apart(cross2(w, a - c), cross2(w, b - c)) {
                    return Err(bad("the path crosses itself; cut it in two steps"));
                }
            }
        }
        let (Some(&a), Some(&b)) = (line.first(), line.last()) else {
            return Err(bad("the path has no points"));
        };
        if a.distance(b) <= eps {
            return Ok(());
        }
        for (end, name) in [(a, "starts"), (b, "ends")] {
            for &i in front {
                let f = &self.mesh.f[i];
                let rings: Vec<Vec<DVec2>> =
                    f.rings.iter().map(|r| r.iter().map(|c| flat(self.mesh.at(c.0))).collect()).collect();
                let gap = rings
                    .iter()
                    .flat_map(|r| (0..r.len()).map(move |k| (r[k], r[(k + 1) % r.len()])))
                    .map(|(p, q)| {
                        let t = ((end - p).dot(q - p) / (q - p).length_squared().max(1e-300)).clamp(0.0, 1.0);
                        end.distance(p.lerp(q, t))
                    })
                    .fold(f64::INFINITY, f64::min);
                if gap > eps && in_rings(end, &rings) {
                    return Err(bad(format!(
                        "the path {name} in the middle of a face, {gap:.4} m from its nearest side; run it to a side or past it, or end it on its first point"
                    )));
                }
            }
        }
        Ok(())
    }
}
