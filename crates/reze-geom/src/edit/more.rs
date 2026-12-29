//! Symmetrize, round off to a circle, poke, collapse and smooth.

use super::poly::{basis, edge, Edge, Mesh, Poly, Uv};
use super::{bad, Kind, State};
use glam::{DVec2, DVec3};
use reze_types::RezeResult;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::f64::consts::TAU;

fn root(up: &mut HashMap<u32, u32>, v: u32) -> u32 {
    let mut i = v;
    while up[&i] != i {
        let next = up[&up[&i]];
        up.insert(i, next);
        i = next;
    }
    i
}

/// Directed edges run by more than one face, which only pinched surfaces have.
fn pinched(m: &Mesh) -> usize {
    m.half_edges().values().filter(|l| l.len() > 1).count()
}

impl State {
    /// Keeps the side toward `dir` of the plane and puts its mirror image on the other side.
    pub fn symmetrize(&mut self, dir: DVec3, at: f64) -> RezeResult<()> {
        let n = dir.try_normalize().ok_or_else(|| bad("the direction has no length"))?;
        if !at.is_finite() {
            return Err(bad("the middle must be a number"));
        }
        // points almost on the plane go onto it first, or the cut would leave slivers beside them
        let m = &mut self.mesh;
        let near = (m.size * 1e-5).max(1e-5);
        for p in &mut m.v {
            let d = p.dot(n) - at;
            if d.abs() < near {
                *p -= n * d;
            }
        }
        let all = vec![true; m.f.len()];
        m.plane(&all, n * at, n);
        let mut side = Vec::with_capacity(m.v.len());
        for p in &mut m.v {
            let mut d = p.dot(n) - at;
            if d.abs() < near {
                *p -= n * d;
                d = 0.0;
            }
            side.push(d);
        }
        let kept = |f: &Poly| {
            let far = f.corners().map(|c| side[c.0 as usize]).max_by(|a, b| a.abs().total_cmp(&b.abs()));
            far.is_some_and(|d| d > 0.0)
        };
        m.f.retain(kept);
        if m.f.is_empty() {
            let (lo, hi) = side.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), d| (l.min(d + at), h.max(d + at)));
            return Err(bad(format!(
                "nothing lies on the side to keep; along that direction the shape runs from {lo:.4} to {hi:.4} m and the middle is at {at:.4} m"
            )));
        }
        let mut twin: HashMap<u32, u32> = HashMap::new();
        let mut other = Vec::with_capacity(m.f.len());
        for i in 0..m.f.len() {
            let mut f = m.f[i].clone();
            f.made = true;
            for r in &mut f.rings {
                for c in r.iter_mut() {
                    let d = side[c.0 as usize];
                    if d != 0.0 {
                        c.0 = *twin.entry(c.0).or_insert_with(|| {
                            let p = m.v[c.0 as usize];
                            m.v.push(p - n * (2.0 * d));
                            m.v.len() as u32 - 1
                        });
                    }
                }
                r.reverse();
            }
            other.push(f);
        }
        m.f.extend(other);
        let same = |v: u32| twin.get(&v).copied().unwrap_or(v);
        let hard: Vec<(Edge, f64)> = m.hard.iter().map(|(e, h)| (edge(same(e.0), same(e.1)), *h)).collect();
        m.hard.extend(hard);
        self.clear();
        Ok(())
    }

    /// The border of each chosen patch becomes a true circle; points inside spread out evenly.
    pub fn round(&mut self, radius: Option<f64>) -> RezeResult<()> {
        if radius.is_some_and(|r| !(r > 0.0 && r.is_finite())) {
            return Err(bad("the radius must be more than zero"));
        }
        let mut moved: HashSet<u32> = HashSet::new();
        for faces in self.patches(false)? {
            let p = self.mesh.patch(&faces);
            let m = &mut self.mesh;
            let v = |c: super::shape::Corner| m.f[c.0].rings[c.1][c.2].0;
            let rim: Vec<(u32, u32)> = p.rim.iter().map(|&(a, b)| (v(a), v(b))).collect();
            let (loops, open) = State::loops(&rim);
            let [l] = &loops[..] else {
                return Err(bad(format!("each patch needs one border without holes, but this one has {}", loops.len())));
            };
            if open > 0 {
                return Err(bad("the border touches itself"));
            }
            if l.len() < 6 {
                return Err(bad(format!(
                    "the border has only {} points, too few for a circle; add some first with |> divide(size)",
                    l.len()
                )));
            }
            let n = faces.iter().map(|&i| m.area_normal(&m.f[i])).sum::<DVec3>().normalize_or_zero();
            if faces.iter().any(|&i| m.f[i].n.dot(n) < 0.2) {
                return Err(bad("the chosen faces look in all directions; choose one side"));
            }
            // middle of the border line, each side counted by its length
            let (mut c, mut total) = (DVec3::ZERO, 0.0);
            for i in 0..l.len() {
                let (a, b) = (m.at(l[i]), m.at(l[(i + 1) % l.len()]));
                c += (a + b) / 2.0 * a.distance(b);
                total += a.distance(b);
            }
            let c = c / total.max(1e-300);
            let (x, y) = basis(n);
            let flat = |q: DVec3| DVec2::new((q - c).dot(x), (q - c).dot(y));
            let count = l.len() as f64;
            let r = radius.unwrap_or_else(|| l.iter().map(|&v| flat(m.at(v)).length()).sum::<f64>() / count);
            // the turn that moves the border points least
            let lean: DVec2 = l
                .iter()
                .enumerate()
                .map(|(i, &v)| {
                    let q = flat(m.at(v));
                    DVec2::from_angle(q.y.atan2(q.x) - TAU * i as f64 / count)
                })
                .sum();
            let start = lean.y.atan2(lean.x);
            let mut to: BTreeMap<u32, DVec2> = l
                .iter()
                .enumerate()
                .map(|(i, &v)| (v, DVec2::from_angle(start + TAU * i as f64 / count) * r))
                .collect();
            let mut next: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
            for &i in &faces {
                for (a, b) in m.f[i].sides() {
                    next.entry(a).or_default().insert(b);
                    next.entry(b).or_default().insert(a);
                }
            }
            // inside, every point goes to the middle of its neighbors: on a convex border no face folds
            let inner: Vec<u32> = next.keys().copied().filter(|v| !to.contains_key(v)).collect();
            to.extend(inner.iter().map(|&v| (v, flat(m.at(v)).clamp_length_max(r * 0.95))));
            for _ in 0..4000 {
                let mut most = 0.0f64;
                for v in &inner {
                    let q = next[v].iter().map(|o| to[o]).sum::<DVec2>() / next[v].len() as f64;
                    most = most.max(q.distance(to[v]));
                    to.insert(*v, q);
                }
                if most < r * 1e-9 {
                    break;
                }
            }
            for (v, q) in to {
                let p = &mut m.v[v as usize];
                *p = c + x * q.x + y * q.y + n * (*p - c).dot(n);
                moved.insert(v);
            }
        }
        self.touch(|v| moved.contains(&v));
        let m = &self.mesh;
        if m.f.iter().any(|f| f.dirty && m.area_normal(f).dot(f.n) <= 0.0) {
            return Err(bad("the circle runs over the faces around it; use a smaller radius"));
        }
        self.unfold();
        Ok(())
    }

    /// A point over the middle of each chosen face, joined to its corners.
    pub fn poke(&mut self, height: f64) -> RezeResult<()> {
        if !height.is_finite() {
            return Err(bad("the height must be a number"));
        }
        let sel = self.chosen()?;
        let m = &mut self.mesh;
        for i in sel {
            let f = m.f[i].clone();
            let c = m.center(&f);
            let r = &f.rings[0];
            let sees = |k: usize| {
                let (a, b) = (m.at(r[k].0) - c, m.at(r[(k + 1) % r.len()].0) - c);
                a.cross(b).dot(f.n) > 0.0
            };
            if f.rings.len() > 1 || !(0..r.len()).all(sees) {
                return Err(bad(format!(
                    "the middle of the face near ({:.3}, {:.3}, {:.3}) m does not see all its corners; cut the face first with divide(size) or knife(...)",
                    c.x, c.y, c.z
                )));
            }
            let top = (m.add(c + f.n * height), m.uv_at(&f, c));
            for k in 0..r.len() {
                let ring = vec![r[k], r[(k + 1) % r.len()], top];
                m.f.push(Poly { sel: true, ..Poly::new(ring, f.slot) });
            }
            m.f[i].rings.clear();
        }
        Ok(())
    }

    /// Every connected group of chosen elements shrinks to one point in its middle.
    pub fn collapse(&mut self) -> RezeResult<()> {
        let pick = self.chosen_points()?;
        let joins: Vec<Edge> = match self.kind {
            Kind::Edges => self.edges.iter().copied().collect(),
            Kind::Faces => self.mesh.f.iter().filter(|f| f.sel).flat_map(|f| f.sides().map(|(a, b)| edge(a, b))).collect(),
            _ => {
                let near = |f: &Poly| f.sides().map(|(a, b)| edge(a, b)).collect::<Vec<_>>();
                self.mesh.f.iter().flat_map(near).filter(|e| pick.contains(&e.0) && pick.contains(&e.1)).collect()
            }
        };
        if joins.is_empty() {
            return Err(bad("no two chosen points share an edge, so there is nothing to join"));
        }
        let was = pinched(&self.mesh);
        let mut up: HashMap<u32, u32> = pick.iter().map(|&v| (v, v)).collect();
        for (a, b) in joins {
            let (a, b) = (root(&mut up, a), root(&mut up, b));
            up.insert(a.max(b), a.min(b));
        }
        let mut groups: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &v in &pick {
            groups.entry(root(&mut up, v)).or_default().push(v);
        }
        let m = &mut self.mesh;
        for (r, l) in &groups {
            m.v[*r as usize] = l.iter().map(|&v| m.at(v)).sum::<DVec3>() / l.len() as f64;
        }
        for f in &mut m.f {
            if !f.corners().any(|c| up.contains_key(&c.0)) {
                continue;
            }
            f.dirty = true;
            for r in &mut f.rings {
                for c in r.iter_mut() {
                    if up.contains_key(&c.0) {
                        c.0 = root(&mut up, c.0);
                    }
                }
                tidy(r);
            }
            if f.rings[0].is_empty() {
                f.rings.clear();
            } else {
                f.rings.retain(|r| !r.is_empty());
            }
        }
        // two faces that now lie back to back cancel out
        let key = |f: &Poly, back: bool| -> Option<Vec<u32>> {
            let [r] = &f.rings[..] else { return None };
            let mut k: Vec<u32> = r.iter().map(|c| c.0).collect();
            if back {
                k.reverse();
            }
            let low = (0..k.len()).min_by_key(|&i| k[i])?;
            k.rotate_left(low);
            Some(k)
        };
        let mut seen: HashMap<Vec<u32>, usize> = HashMap::new();
        for i in 0..m.f.len() {
            if !m.f[i].dirty {
                continue;
            }
            if let Some(j) = key(&m.f[i], true).and_then(|k| seen.remove(&k)) {
                m.f[i].rings.clear();
                m.f[j].rings.clear();
            } else if let Some(k) = key(&m.f[i], false) {
                seen.insert(k, i);
            }
        }
        m.f.retain(|f| !f.rings.is_empty());
        if m.f.is_empty() {
            return Err(bad("this would collapse the whole shape"));
        }
        if pinched(m) > was {
            return Err(bad("this would pinch the surface so that two parts share an edge; choose fewer elements, or a whole band around"));
        }
        m.refresh_all();
        self.unfold();
        let left: BTreeSet<u32> = groups.into_keys().collect();
        self.clear();
        let used: HashSet<u32> = self.mesh.f.iter().flat_map(|f| f.corners().map(|c| c.0)).collect();
        self.points = left.into_iter().filter(|v| used.contains(v)).collect();
        if !self.points.is_empty() {
            self.kind = Kind::Points;
        }
        Ok(())
    }

    /// Chosen points move toward the middle of their neighbors.
    pub fn smooth(&mut self, strength: f64, times: u32) -> RezeResult<()> {
        if !(strength > 0.0 && strength <= 1.0) || !(1..=1000).contains(&times) {
            return Err(bad("the strength must be over 0 and up to 1, and the times 1 to 1000"));
        }
        let pick = self.chosen_points()?;
        // points on an open border only follow that border
        let open: HashSet<Edge> = self.mesh.open_edges().into_iter().map(|(a, b)| edge(a, b)).collect();
        let border: HashSet<u32> = open.iter().flat_map(|e| [e.0, e.1]).collect();
        let mut next: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for f in &self.mesh.f {
            for (a, b) in f.sides() {
                for (v, o) in [(a, b), (b, a)] {
                    if pick.contains(&v) && (!border.contains(&v) || open.contains(&edge(v, o))) {
                        next.entry(v).or_default().insert(o);
                    }
                }
            }
        }
        for _ in 0..times {
            let to: Vec<(u32, DVec3)> = next
                .iter()
                .map(|(&v, l)| {
                    let mid = l.iter().map(|&o| self.mesh.at(o)).sum::<DVec3>() / l.len() as f64;
                    (v, self.mesh.at(v).lerp(mid, strength))
                })
                .collect();
            for (v, p) in to {
                self.mesh.v[v as usize] = p;
            }
        }
        self.touch(|v| pick.contains(&v));
        self.unfold();
        Ok(())
    }
}

/// Drops repeated corners and there-and-back runs; an outline with nothing left becomes empty.
fn tidy(r: &mut Vec<(u32, Uv)>) {
    loop {
        let n = r.len();
        if n < 3 {
            r.clear();
            return;
        }
        if let Some(i) = (0..n).find(|&i| r[i].0 == r[(i + 1) % n].0) {
            r.remove(i);
        } else if let Some(i) = (0..n).find(|&i| r[i].0 == r[(i + 2) % n].0) {
            let (a, b) = ((i + 1) % n, (i + 2) % n);
            r.remove(a.max(b));
            r.remove(a.min(b));
        } else {
            return;
        }
    }
}
