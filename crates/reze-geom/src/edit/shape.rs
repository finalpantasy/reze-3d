//! Push, inset, extrude, bridge, fill, delete, and moving the chosen points.

use super::bvh::Tree;
use super::pick::Links;
use super::poly::{edge, Mesh, Poly, Uv};
use super::{bad, Kind, State};
use glam::DVec3;
use rayon::prelude::*;
use reze_ops::edit::Taper;
use reze_types::RezeResult;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Clone, Copy)]
pub enum Way {
    Out(f64),
    To(DVec3),
}

pub type Corner = (usize, usize, usize);

/// A connected patch of faces, with its corners grouped so that a patch touching itself at one
/// point is treated as two separate corners there.
pub struct Patch {
    pub faces: Vec<usize>,
    pub group: HashMap<Corner, usize>,
    pub point: Vec<u32>,
    pub normals: Vec<Vec<DVec3>>,
    /// Outer edges: corner they start and end at.
    pub rim: Vec<(Corner, Corner)>,
    /// How each group moves for one meter of inset (only on the rim).
    pub inward: HashMap<usize, DVec3>,
}

/// The shortest step that is one meter along both directions.
pub fn miter(a: DVec3, b: DVec3) -> DVec3 {
    (a + b) / (1.0 + a.dot(b)).max(0.05)
}

/// Turns a texture edge outward from its face: where one more meter out would land.
pub fn uv_out(m: &Mesh, f: &Poly, a: Uv, b: Uv) -> [f64; 4] {
    let mut turn = 0.0;
    for r in &f.rings {
        for i in 0..r.len() {
            let (p, q) = (r[i].1.tex, r[(i + 1) % r.len()].1.tex);
            turn += p[0] * q[1] - q[0] * p[1];
        }
    }
    let d = [b.tex[0] - a.tex[0], b.tex[1] - a.tex[1]];
    let l = d[0].hypot(d[1]);
    if l < 1e-12 {
        return [0.0; 4];
    }
    let k = m.density(f) / l * if turn < 0.0 { -1.0 } else { 1.0 };
    [d[1] * k, -d[0] * k,0.0,0.0]
}

impl Mesh {
    /// Use the face on the other side of the outgoing edge. A bridge can
    /// also replace two isolated sheets, so keep their corners as a fallback.
    fn rim_paint(&self, loops: &[Vec<u32>], h: &HashMap<(u32, u32), Vec<u32>>) -> Vec<HashMap<u32, [f32; 4]>> {
        // Index large neighboring faces once. Keep touching loops separate.
        let mut indexed = HashMap::<u32, HashMap<u32, [f32; 4]>>::new();
        loops.iter().map(|ring| {
            let mut paint = HashMap::new();
            if !self.has_colors { return paint; }
            for (i, &a) in ring.iter().enumerate() {
                let b = ring[(i + 1) % ring.len()];
                let Some(&f) = h.get(&(b, a)).or_else(|| h.get(&(a, b))).and_then(|v| v.first()) else { continue };
                let face = &self.f[f as usize];
                let color = if face.rings.len() == 1 && face.rings[0].len() <= 4 {
                    face.corners().find(|c| c.0 == a).map(|c| c.1.color)
                } else {
                    let table = indexed.entry(f).or_insert_with(|| face.corners().map(|(v, u)| (v, u.color)).collect());
                    table.get(&a).copied()
                };
                if let Some(c) = color { paint.insert(a, c); }
            }
            paint
        }).collect()
    }

    pub fn patch(&self, faces: &[usize]) -> Patch {
        let mut run: HashMap<(u32, u32), Corner> = HashMap::new();
        let mut list: Vec<Corner> = Vec::new();
        for &f in faces {
            for (r, ring) in self.f[f].rings.iter().enumerate() {
                for i in 0..ring.len() {
                    list.push((f, r, i));
                    run.insert((ring[i].0, ring[(i + 1) % ring.len()].0), (f, r, i));
                }
            }
        }
        let id: HashMap<Corner, usize> = list.iter().enumerate().map(|(i, c)| (*c, i)).collect();
        let next = |c: Corner| (c.0, c.1, (c.2 + 1) % self.f[c.0].rings[c.1].len());
        let v = |c: Corner| self.f[c.0].rings[c.1][c.2].0;
        let mut up: Vec<usize> = (0..list.len()).collect();
        fn root(up: &mut [usize], mut i: usize) -> usize {
            while up[i] != i {
                up[i] = up[up[i]];
                i = up[i];
            }
            i
        }
        let mut rim = Vec::new();
        for &c in &list {
            let e = next(c);
            match run.get(&(v(e), v(c))) {
                Some(&t) => {
                    for (x, y) in [(c, next(t)), (e, t)] {
                        let (x, y) = (root(&mut up, id[&x]), root(&mut up, id[&y]));
                        up[x.max(y)] = x.min(y);
                    }
                }
                None => rim.push((c, e)),
            }
        }
        let mut p = Patch {
            faces: faces.to_vec(),
            group: HashMap::with_capacity(list.len()),
            point: Vec::new(),
            normals: Vec::new(),
            rim,
            inward: HashMap::new(),
        };
        let mut number: HashMap<usize, usize> = HashMap::new();
        for (i, &c) in list.iter().enumerate() {
            let g = *number.entry(root(&mut up, i)).or_insert_with(|| {
                p.point.push(v(c));
                p.normals.push(Vec::new());
                p.point.len() - 1
            });
            p.group.insert(c, g);
            p.normals[g].push(self.f[c.0].n);
        }
        let mut dirs: HashMap<usize, Vec<DVec3>> = HashMap::new();
        for &(a, b) in &p.rim {
            let d = self.f[a.0].n.cross(self.at(v(b)) - self.at(v(a))).normalize_or_zero();
            dirs.entry(p.group[&a]).or_default().push(d);
            dirs.entry(p.group[&b]).or_default().push(d);
        }
        for (g, d) in dirs {
            let step = match d[..] {
                [a, b] => miter(a, b),
                _ => d.iter().sum::<DVec3>().normalize_or_zero(),
            };
            p.inward.insert(g, step);
        }
        p
    }

    pub fn uv(&self, c: Corner) -> Uv {
        self.f[c.0].rings[c.1][c.2].1
    }
}

/// Even thickness: the shortest step that is one meter along every face around a point.
fn outward(normals: &[DVec3]) -> DVec3 {
    let mut kinds: Vec<DVec3> = Vec::new();
    for n in normals {
        if !kinds.iter().any(|k| k.dot(*n) > 0.9999) {
            kinds.push(*n);
        }
    }
    match kinds[..] {
        [a] => a,
        [a, b] => miter(a, b),
        [a, b, c] if a.cross(b).dot(c).abs() > 0.1 => {
            (b.cross(c) + c.cross(a) + a.cross(b)) / a.cross(b).dot(c)
        }
        _ => {
            let n = kinds.iter().sum::<DVec3>().normalize_or_zero();
            n / kinds.iter().map(|k| k.dot(n)).fold(1.0, f64::min).max(0.35)
        }
    }
}

impl State {
    /// Connected patches of the chosen faces.
    pub fn patches(&self, each: bool) -> RezeResult<Vec<Vec<usize>>> {
        let sel = self.chosen()?;
        if each {
            return Ok(sel.into_iter().map(|i| vec![i]).collect());
        }
        let l = Links::new(&self.mesh);
        let set: Vec<bool> = self.mesh.f.iter().map(|f| f.sel).collect();
        Ok(l.groups(&set, |e| l.sides[e as usize].len() == 2))
    }

    pub fn push(&mut self, d: f64) -> RezeResult<()> {
        let mut at: BTreeMap<u32, Vec<DVec3>> = BTreeMap::new();
        for i in self.chosen()? {
            let f = &self.mesh.f[i];
            for c in f.corners() {
                at.entry(c.0).or_default().push(f.n);
            }
        }
        for (v, n) in &at {
            self.mesh.v[*v as usize] += outward(n) * d;
        }
        self.touch(|v| at.contains_key(&v));
        Ok(())
    }

    pub fn touch(&mut self, moved: impl Fn(u32) -> bool) {
        for f in &mut self.mesh.f {
            f.dirty = f.rings.iter().flatten().any(|c| moved(c.0));
        }
    }

    pub fn inset(&mut self, w: f64, each: bool) -> RezeResult<()> {
        if !(w > 0.0 && w.is_finite()) {
            return Err(bad("the width must be more than zero"));
        }
        let start = self.clone();
        for p in self.patches(each)? {
            if let Err(why) = self.inset_patch(p, w) {
                let fits = start.widest(w, |s, w| {
                    s.patches(each).is_ok_and(|l| l.into_iter().all(|p| s.inset_patch(p, w).is_ok()))
                });
                return Err(bad(format!("{why}{fits}")));
            }
        }
        Ok(())
    }

    fn inset_patch(&mut self, faces: Vec<usize>, w: f64) -> Result<(), String> {
        if let [i] = faces[..] {
            return self.inset_face(i, w);
        }
        let m = &self.mesh;
        let p = m.patch(&faces);
        if p.rim.is_empty() {
            return Err("the chosen faces are a whole closed body, so they have no border to inset".into());
        }
        let n = m.f[faces[0]].n;
        let flat = faces.iter().all(|&i| m.f[i].n.dot(n) > 0.9999);
        let to: HashMap<usize, DVec3> = p.inward.iter().map(|(g, s)| (*g, m.at(p.point[*g]) + *s * w)).collect();
        let backwards = p.rim.iter().any(|(a, b)| {
            let (g, h) = (p.group[a], p.group[b]);
            (m.at(p.point[h]) - m.at(p.point[g])).dot(to[&h] - to[&g]) <= 0.0
        });
        let new = self.shifted(&p, &to);
        let good = !backwards
            && new.1.iter().zip(&p.faces).all(|(f, &i)| {
                let a = new.0.area_normal(f);
                a.dot(m.f[i].n) > 0.0 && (f.rings.len() == 1 && f.rings[0].len() < 4 || new.0.simple(f))
            });
        if !good {
            if flat && faces.len() > 1 {
                // small tiles inside a flat face stand in the way: make it one face first
                let merged = m.merge_group(&faces)?;
                let first = m.f.len();
                for &i in &faces {
                    self.mesh.f[i].rings.clear();
                }
                self.mesh.f.extend(merged);
                for i in first..self.mesh.f.len() {
                    self.mesh.refresh(i);
                    self.mesh.f[i].sel = true;
                }
                for i in first..self.mesh.f.len() {
                    self.inset_patch(vec![i], w)?;
                }
                return Ok(());
            }
            return Err(format!("{w} m is too wide for these faces"));
        }
        let mut ring = Vec::with_capacity(p.rim.len());
        for &(a, b) in &p.rim {
            let (ga, gb) = (p.group[&a], p.group[&b]);
            let f = &m.f[a.0];
            ring.push(Poly::new(
                vec![
                    (p.point[ga], m.uv(a)),
                    (p.point[gb], m.uv(b)),
                    (new.2[&gb], m.uv_at(f, to[&gb])),
                    (new.2[&ga], m.uv_at(f, to[&ga])),
                ],
                f.slot,
            ));
        }
        let (mesh, inner, _) = new;
        self.mesh.v = mesh.v;
        for (f, i) in inner.into_iter().zip(&p.faces) {
            self.mesh.f[*i] = f;
        }
        self.mesh.f.extend(ring);
        Ok(())
    }

    /// Inset of one flat face. Points in the middle of a straight side stay on the outer edge.
    fn inset_face(&mut self, i: usize, w: f64) -> Result<(), String> {
        let m = &mut self.mesh;
        let old = m.f[i].clone();
        let mut inner = Poly { rings: Vec::new(), dirty: true, ..old.clone() };
        let mut around = Vec::new();
        for r in &old.rings {
            let n = r.len();
            let dir = |a: usize, b: usize| (m.at(r[b % n].0) - m.at(r[a % n].0)).normalize_or_zero();
            let corners: Vec<usize> = (0..n)
                .filter(|&k| {
                    let (a, b) = (dir(k + n - 1, k), dir(k, k + 1));
                    a.cross(b).length() > 1e-6 || a.dot(b) < 0.0
                })
                .collect();
            let to: Vec<DVec3> = corners
                .iter()
                .map(|&k| {
                    let (a, b) = (old.n.cross(dir(k + n - 1, k)), old.n.cross(dir(k, k + 1)));
                    m.at(r[k].0) + miter(a, b) * w
                })
                .collect();
            let first = m.v.len() as u32;
            m.v.extend(&to);
            let c = |x: usize| (first + (x % to.len()) as u32, m.uv_at(&old, to[x % to.len()]));
            for (x, &k) in corners.iter().enumerate() {
                let j = corners[(x + 1) % corners.len()];
                let side = m.at(r[j].0) - m.at(r[k].0);
                if (to[(x + 1) % to.len()] - to[x]).dot(side) <= 0.0 {
                    return Err(format!("{w} m is too wide for these faces"));
                }
                let mut ring: Vec<(u32, Uv)> = (0..=(j + n - k) % n).map(|s| r[(k + s) % n]).collect();
                ring.extend([c(x + 1), c(x)]);
                around.push(Poly::new(ring, old.slot));
            }
            inner.rings.push((0..to.len()).map(c).collect());
        }
        if m.area_normal(&inner).dot(old.n) <= 0.0 || !m.simple(&inner) {
            return Err(format!("{w} m is too wide for these faces"));
        }
        m.f[i] = inner;
        m.f.extend(around);
        Ok(())
    }

    /// The patch with some corner groups on new points: points, faces and new point ids.
    fn shifted(&self, p: &Patch, to: &HashMap<usize, DVec3>) -> (Mesh, Vec<Poly>, HashMap<usize, u32>) {
        let mut mesh = Mesh {
            v: self.mesh.v.clone(), size: self.mesh.size, has_uv1: self.mesh.has_uv1,
            has_colors: self.mesh.has_colors, ..Default::default()
        };
        let mut id = HashMap::new();
        let mut order: Vec<&usize> = to.keys().collect();
        order.sort_unstable();
        for g in order {
            id.insert(*g, mesh.add(to[g]));
        }
        let faces = p
            .faces
            .iter()
            .map(|&i| {
                let old = &self.mesh.f[i];
                let mut f = old.clone();
                f.dirty = true;
                for (r, ring) in f.rings.iter_mut().enumerate() {
                    for (k, c) in ring.iter_mut().enumerate() {
                        if let Some(&v) = id.get(&p.group[&(i, r, k)]) {
                            *c = (v, self.mesh.uv_at(old, mesh.at(v)));
                        }
                    }
                }
                f
            })
            .collect();
        (mesh, faces, id)
    }

    pub fn extrude(&mut self, way: Way, taper: Option<Taper>, each: bool) -> RezeResult<()> {
        let far = match way {
            Way::Out(d) => d.abs(),
            Way::To(v) => v.length(),
        };
        if far == 0.0 || !far.is_finite() {
            return Err(bad("the distance must not be zero"));
        }
        if let Some(Taper::Scale(s)) = taper {
            if !(s > 0.0 && s.is_finite()) {
                return Err(bad("the end size must be more than zero (1 keeps the size)"));
            }
        }
        if let Some(Taper::Draft(a)) = taper {
            if !(a.abs() < 85.0) {
                return Err(bad("the taper angle must be under 85 deg"));
            }
        }
        let patches = self.patches(each)?;
        let m = &self.mesh;
        let first = m.v.len();
        let (mut tris, mut owner) = (Vec::new(), Vec::new());
        let inward = |f: &Poly| match way {
            Way::Out(d) => d < 0.0,
            Way::To(v) => v.dot(f.n) < 0.0,
        };
        if patches.iter().flatten().any(|&i| inward(&m.f[i])) {
            for (i, f) in m.f.iter().enumerate() {
                for t in m.triangles(f).unwrap_or_default() {
                    tris.push(t.map(|v| m.at(v)));
                    owner.push(i);
                }
            }
        }
        let tree = Tree::new(tris);
        type Done = (Vec<DVec3>, Vec<(usize, Poly)>, Vec<Poly>);
        let work = |faces: &Vec<usize>| -> RezeResult<Done> {
            let p = m.patch(faces);
            let mine: HashSet<usize> = faces.iter().copied().collect();
            let along = |g: usize| match way {
                Way::Out(d) => outward(&p.normals[g]) * d,
                Way::To(v) => v,
            };
            for &i in faces.iter().filter(|&&i| inward(&m.f[i])) {
                let dir = match way {
                    Way::Out(_) => -m.f[i].n,
                    Way::To(v) => v / far,
                };
                let mut wall = f64::INFINITY;
                tree.ray(m.inner_point(&m.f[i]), dir, |t, id, _| {
                    if !mine.contains(&owner[id as usize]) {
                        wall = wall.min(t);
                    }
                });
                if wall <= far * (1.0 + 1e-9) {
                    return Err(bad(format!(
                        "{far} m goes out through the other side, the body is {wall:.4} m thick here; use less, or for a hole through it choose both faces and use bridge()"
                    )));
                }
            }
            let area: f64 = faces.iter().map(|&i| m.area(&m.f[i])).sum();
            let center = faces.iter().map(|&i| m.center(&m.f[i]) * m.area(&m.f[i])).sum::<DVec3>() / area.max(1e-300);
            let mut v = Vec::with_capacity(p.point.len());
            for (g, &q) in p.point.iter().enumerate() {
                let from = m.at(q);
                let from = match taper {
                    None => from,
                    Some(Taper::Scale(s)) => center + (from - center) * s,
                    Some(Taper::Draft(a)) => {
                        from + p.inward.get(&g).copied().unwrap_or_default() * (far * a.to_radians().tan())
                    }
                };
                v.push(from + along(g));
            }
            let caps = faces
                .iter()
                .map(|&i| {
                    let mut f = m.f[i].clone();
                    f.dirty = true;
                    for (r, ring) in f.rings.iter_mut().enumerate() {
                        for (k, c) in ring.iter_mut().enumerate() {
                            c.0 = p.group[&(i, r, k)] as u32;
                        }
                    }
                    (i, f)
                })
                .collect();
            let mut walls = Vec::with_capacity(p.rim.len());
            for &(a, b) in &p.rim {
                let (ga, gb) = (p.group[&a], p.group[&b]);
                if taper.is_some() && (m.at(p.point[gb]) - m.at(p.point[ga])).dot(v[gb] - v[ga]) <= 0.0 {
                    return Err(bad("the taper is too strong for this distance; use a smaller angle"));
                }
                let f = &m.f[a.0];
                let out = uv_out(m, f, m.uv(a), m.uv(b));
                let long = |g: usize| m.at(p.point[g]).distance(v[g]);
                // new points are numbered from the end of this patch's own list
                walls.push(Poly::new(
                    vec![
                        (p.point[ga], m.uv(a)),
                        (p.point[gb], m.uv(b)),
                        (u32::MAX - gb as u32, m.uv(b).offset(out, long(gb))),
                        (u32::MAX - ga as u32, m.uv(a).offset(out, long(ga))),
                    ],
                    f.slot,
                ));
            }
            Ok((v, caps, walls))
        };
        let done: Vec<Done> = patches.par_iter().map(work).collect::<RezeResult<_>>()?;
        let m = &mut self.mesh;
        let mut base = first as u32;
        for (v, caps, mut walls) in done {
            for (i, mut f) in caps {
                f.rings.iter_mut().flatten().for_each(|c| c.0 += base);
                m.f[i] = f;
            }
            for w in &mut walls {
                for c in &mut w.rings[0][2..] {
                    c.0 = base + (u32::MAX - c.0);
                }
            }
            base += v.len() as u32;
            m.v.extend(v);
            m.f.extend(walls);
        }
        Ok(())
    }

    pub fn delete(&mut self) -> RezeResult<()> {
        let gone: Vec<bool> = match self.kind {
            Kind::Faces => self.mesh.f.iter().map(|f| f.sel).collect(),
            Kind::Edges => {
                self.mesh.f.iter().map(|f| f.sides().any(|(a, b)| self.edges.contains(&edge(a, b)))).collect()
            }
            _ => {
                let p = self.chosen_points()?;
                self.mesh.f.iter().map(|f| f.corners().any(|c| p.contains(&c.0))).collect()
            }
        };
        let mut rim = BTreeSet::new();
        for (f, _) in self.mesh.f.iter().zip(&gone).filter(|x| *x.1) {
            rim.extend(f.sides().map(|(a, b)| edge(a, b)));
        }
        let mut left = BTreeSet::new();
        for (f, _) in self.mesh.f.iter().zip(&gone).filter(|x| !*x.1) {
            left.extend(f.sides().map(|(a, b)| edge(a, b)));
        }
        let mut k = 0;
        self.mesh.f.retain(|_| {
            k += 1;
            !gone[k - 1]
        });
        if self.mesh.f.is_empty() {
            return Err(bad("this would delete the whole shape"));
        }
        self.choose_edges(rim.intersection(&left).copied().collect::<Vec<_>>());
        if self.edges.is_empty() {
            self.clear();
        }
        Ok(())
    }

    pub fn only(&mut self, t: f64) -> RezeResult<()> {
        let sel = self.chosen()?;
        if !(t >= 0.0 && t.is_finite()) {
            return Err(bad("the thickness can't be negative"));
        }
        let p = self.mesh.patch(&sel);
        let kept: Vec<Poly> = sel.iter().map(|&i| self.mesh.f[i].clone()).collect();
        let mut out = kept.clone();
        if t > 0.0 {
            let first = self.mesh.v.len() as u32;
            for g in 0..p.point.len() {
                let q = self.mesh.at(p.point[g]) - outward(&p.normals[g]) * t;
                self.mesh.v.push(q);
            }
            for (f, &i) in kept.iter().zip(&sel) {
                let mut b = f.clone();
                (b.sel, b.made, b.dirty) = (false, true, true);
                for (r, ring) in b.rings.iter_mut().enumerate() {
                    for (k, c) in ring.iter_mut().enumerate() {
                        c.0 = first + p.group[&(i, r, k)] as u32;
                    }
                    ring.reverse();
                }
                out.push(b);
            }
            for &(a, b) in &p.rim {
                let (ga, gb) = (p.group[&a], p.group[&b]);
                let m = &self.mesh;
                let f = &m.f[a.0];
                let o = uv_out(m, f, m.uv(a), m.uv(b));
                out.push(Poly::new(
                    vec![
                        (p.point[gb], m.uv(b)),
                        (p.point[ga], m.uv(a)),
                        (first + ga as u32, m.uv(a).offset(o, t)),
                        (first + gb as u32, m.uv(b).offset(o, t)),
                    ],
                    f.slot,
                ));
            }
        }
        self.mesh.f = out;
        Ok(())
    }

    /// Closed loops of missing sides, in the direction the closing faces need.
    pub fn loops(edges: &[(u32, u32)]) -> (Vec<Vec<u32>>, usize) {
        let mut next: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &(a, b) in edges {
            next.entry(a).or_default().push(b);
        }
        let (mut out, mut open) = (Vec::new(), 0);
        let starts: Vec<u32> = next.keys().copied().collect();
        for s in starts {
            while let Some(b) = next.get_mut(&s).and_then(Vec::pop) {
                let mut ring = vec![s];
                let mut at = b;
                loop {
                    if let Some(i) = ring.iter().position(|&v| v == at) {
                        let l = ring.split_off(i);
                        if l.len() > 2 {
                            out.push(l);
                        }
                        if ring.is_empty() {
                            break;
                        }
                    }
                    ring.push(at);
                    match next.get_mut(&at).and_then(Vec::pop) {
                        Some(b) => at = b,
                        None => {
                            open += 1;
                            break;
                        }
                    }
                }
            }
        }
        (out, open)
    }

    fn open_loops(&self) -> RezeResult<Vec<Vec<u32>>> {
        self.need(Kind::Edges)?;
        let open: Vec<(u32, u32)> =
            self.mesh.open_edges().into_iter().filter(|&(a, b)| self.edges.contains(&edge(a, b))).collect();
        if open.is_empty() {
            return Err(bad("none of the chosen edges is on an open border; delete() faces first, or write |> edges(open())"));
        }
        let (l, loose) = State::loops(&open);
        if loose > 0 || l.is_empty() {
            return Err(bad("the chosen open edges do not run all the way around the hole; use edges(loop(...)) or edges(open())"));
        }
        Ok(l)
    }

    pub fn fill(&mut self) -> RezeResult<()> {
        let loops = self.open_loops()?;
        self.cap(loops);
        self.choose_made();
        Ok(())
    }

    /// Closes loops with new faces.
    pub fn cap(&mut self, loops: Vec<Vec<u32>>) {
        let h = self.mesh.half_edges();
        let paint = self.mesh.rim_paint(&loops, &h);
        for (l, paint) in loops.into_iter().zip(paint) {
            let near = h.get(&(l[1], l[0])).map(|f| f[0] as usize);
            let (slot, scale) = near.map_or((0, 1.0), |f| (self.mesh.f[f].slot, self.mesh.density(&self.mesh.f[f])));
            let m = &mut self.mesh;
            let corner = |&v| (v, Uv { tex: [0.; 4], color: paint.get(&v).copied().unwrap_or([1.; 4]) });
            let mut f = Poly::new(l.iter().map(corner).collect(), slot);
            f.n = m.area_normal(&f).normalize_or_zero();
            let c = l.iter().map(|&v| m.at(v)).sum::<DVec3>() / l.len() as f64;
            let off = l.iter().map(|&v| (m.at(v) - c).dot(f.n).abs()).fold(0.0, f64::max);
            let from = m.f.len();
            if off > m.size * 1e-3 && l.len() > 4 || !m.simple(&f) || m.triangles(&f).is_none() {
                let mid = m.add(c);
                let r = &f.rings[0];
                let center = (mid, Uv::mean(r));
                for i in 0..l.len() {
                    m.f.push(Poly::new(vec![r[i], r[(i + 1) % l.len()], center], slot));
                }
            } else {
                m.f.push(f);
            }
            for i in from..m.f.len() {
                m.refresh(i);
            }
            for i in from..self.mesh.f.len() {
                self.box_uv(i, scale);
            }
        }
    }

    /// Texture straight onto the face from the side it looks to, `k` units per meter.
    pub fn box_uv(&mut self, i: usize, k: f64) {
        let v = &self.mesh.v;
        let f = &mut self.mesh.f[i];
        let n = f.n.abs();
        let slack = 1e-6 * n.max_element();
        let (a, b) = if n.x + slack >= n.y && n.x + slack >= n.z {
            (2, 1)
        } else if n.y + slack >= n.z {
            (0, 2)
        } else {
            (0, 1)
        };
        for c in f.rings.iter_mut().flatten() {
            let p = v[c.0 as usize];
            c.1.tex[0] = p[a] * k;
            c.1.tex[1] = p[b] * k;
        }
    }

    pub fn bridge(&mut self) -> RezeResult<()> {
        let loops = if self.kind == Kind::Faces {
            let patches = self.patches(false)?;
            let mut out = Vec::new();
            for p in &patches {
                let q = self.mesh.patch(p);
                let v = |c: Corner| self.mesh.f[c.0].rings[c.1][c.2].0;
                let sides: Vec<(u32, u32)> = q.rim.iter().map(|&(a, b)| (v(a), v(b))).collect();
                out.extend(State::loops(&sides).0);
            }
            if patches.len() != 2 || out.len() != 2 {
                return Err(bad(format!(
                    "it joins exactly 2 patches of faces without holes, but {} with {} borders are chosen",
                    patches.len(),
                    out.len()
                )));
            }
            out
        } else {
            let l = self.open_loops()?;
            if l.len() != 2 {
                return Err(bad(format!("it joins exactly 2 open borders, but {} are chosen", l.len())));
            }
            l
        };
        let (a, mut b) = (loops[0].clone(), loops[1].clone());
        if a.iter().any(|v| b.contains(v)) {
            return Err(bad("the two borders share a point; keep them apart"));
        }
        let h = self.mesh.half_edges();
        let paint = self.mesh.rim_paint(&loops, &h);
        let near = h.get(&(a[1], a[0])).or(h.get(&(a[0], a[1]))).map(|f| f[0] as usize).unwrap_or(0);
        let (slot, k) = (self.mesh.f[near].slot, self.mesh.density(&self.mesh.f[near]));
        for f in self.mesh.f.iter_mut().filter(|f| f.sel) {
            f.rings.clear();
        }
        b.reverse();
        let m = &mut self.mesh;
        let gap = |x: u32, y: u32, m: &Mesh| m.at(x).distance_squared(m.at(y));
        let turn = if a.len() == b.len() {
            let n = a.len();
            (0..n)
                .map(|o| ((0..n).map(|i| gap(a[i], b[(i + o) % n], m)).sum::<f64>(), o))
                .min_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)))
        } else {
            (0..b.len()).map(|o| (gap(a[0], b[o], m), o)).min_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)))
        };
        b.rotate_left(turn.map_or(0, |t| t.1));
        // how far around its loop each point is, 0 to 1
        let around = |l: &[u32]| {
            let mut s = vec![0.0];
            for i in 0..l.len() {
                s.push(s[i] + m.at(l[i]).distance(m.at(l[(i + 1) % l.len()])));
            }
            s
        };
        let (sa, sb) = (around(&a), around(&b));
        let (ta, tb) = (sa[a.len()], sb[b.len()]);
        let long = m.at(a[0]).distance(m.at(b[0])) * k;
        let (na, nb) = (a.len(), b.len());
        let corner = |end: usize, v, tex| (v, Uv { tex, color: paint[end].get(&v).copied().unwrap_or([1.; 4]) });
        let pa = |i: usize| corner(0, a[i % na], [sa[i] * k, 0.0, 0.0, 0.0]);
        let pb = |j: usize| corner(1, b[j % nb], [sb[j] / tb * ta * k, long, 0.0, 0.0]);
        let mut made = Vec::new();
        if na == nb {
            made.extend((0..na).map(|i| Poly::new(vec![pa(i), pa(i + 1), pb(i + 1), pb(i)], slot)));
        } else {
            let (mut i, mut j) = (0, 0);
            while i < na || j < nb {
                if j == nb || i < na && sa[i + 1] / ta <= sb[j + 1] / tb {
                    made.push(Poly::new(vec![pa(i), pa(i + 1), pb(j)], slot));
                    i += 1;
                } else {
                    made.push(Poly::new(vec![pa(i), pb(j + 1), pb(j)], slot));
                    j += 1;
                }
            }
        }
        m.f.extend(made);
        self.choose_made();
        Ok(())
    }

    /// Moves the chosen points; with `soft`, points within that reach follow with a smooth falloff.
    pub fn reshape(&mut self, soft: f64, to: impl Fn(DVec3, DVec3, f64) -> DVec3 + Sync) -> RezeResult<()> {
        if !(soft >= 0.0 && soft.is_finite()) {
            return Err(bad("the soft reach can't be negative"));
        }
        let pick = self.chosen_points()?;
        let at: Vec<DVec3> = pick.iter().map(|&v| self.mesh.at(v)).collect();
        let (lo, hi) = at.iter().fold((at[0], at[0]), |(l, h), p| (l.min(*p), h.max(*p)));
        let mid = (lo + hi) / 2.0;
        let used: HashSet<u32> = self.mesh.f.iter().flat_map(|f| f.corners().map(|c| c.0)).collect();
        // sorted along x, so each point only looks at the seeds within reach
        let mut seeds = at.clone();
        seeds.sort_by(|a, b| a.x.total_cmp(&b.x));
        let weight: Vec<f64> = self
            .mesh
            .v
            .par_iter()
            .enumerate()
            .map(|(i, p)| {
                let i = i as u32;
                if pick.contains(&i) {
                    return 1.0;
                }
                if soft == 0.0 || !used.contains(&i) {
                    return 0.0;
                }
                let from = seeds.partition_point(|s| s.x < p.x - soft);
                let d = seeds[from..]
                    .iter()
                    .take_while(|s| s.x <= p.x + soft)
                    .map(|s| s.distance_squared(*p))
                    .fold(f64::INFINITY, f64::min)
                    .sqrt();
                let t = (1.0 - d / soft).max(0.0);
                t * t * (3.0 - 2.0 * t)
            })
            .collect();
        if soft > 0.0 && !weight.iter().any(|w| *w > 0.0 && *w < 1.0) {
            return Err(bad(format!(
                "there are no points within {soft} m to bend along; add some first with |> faces(...) |> divide(size)"
            )));
        }
        for (p, w) in self.mesh.v.iter_mut().zip(&weight) {
            if *w > 0.0 {
                *p = to(mid, *p, *w);
            }
        }
        self.touch(|v| weight[v as usize] > 0.0);
        self.unfold();
        Ok(())
    }

    /// Faces that are no longer flat after points moved become triangles that are.
    pub fn unfold(&mut self) {
        let near = self.mesh.size * 1e-5;
        let m = &self.mesh;
        let split: Vec<Option<Vec<Poly>>> = m
            .f
            .par_iter()
            .map(|f| {
                if !f.dirty || f.rings.len() == 1 && f.rings[0].len() < 5 {
                    return None;
                }
                // cut along the plane it had before the move
                let n = m.area_normal(f).normalize_or_zero();
                let c = m.at(f.rings[0][0].0);
                if f.corners().all(|q| (m.at(q.0) - c).dot(n).abs() < near) {
                    return None;
                }
                let uv: HashMap<u32, Uv> = f.corners().collect();
                m.triangles(f).map(|t| {
                    t.into_iter()
                        .map(|t| Poly { rings: vec![t.iter().map(|v| (*v, uv[v])).collect()], ..f.clone() })
                        .collect()
                })
            })
            .collect();
        if split.iter().all(Option::is_none) {
            return;
        }
        let old = std::mem::take(&mut self.mesh.f);
        for (f, s) in old.into_iter().zip(split) {
            match s {
                Some(t) => self.mesh.f.extend(t),
                None => self.mesh.f.push(f),
            }
        }
    }

    pub fn flatten(&mut self, dir: Option<DVec3>, at: Option<f64>) -> RezeResult<()> {
        let pick = self.chosen_points()?;
        let n = match dir {
            Some(d) => d.normalize_or_zero(),
            None if self.kind == Kind::Faces => {
                self.mesh.f.iter().filter(|f| f.sel).map(|f| self.mesh.area_normal(f)).sum::<DVec3>().normalize_or_zero()
            }
            None => return Err(bad("for edges and points give a direction, as in flatten(\"+y\")")),
        };
        if n == DVec3::ZERO {
            return Err(bad("the chosen faces look in all directions; give one, as in flatten(\"+y\")"));
        }
        let mean = pick.iter().map(|&v| self.mesh.at(v).dot(n)).sum::<f64>() / pick.len() as f64;
        let level = at.unwrap_or(mean);
        for &v in &pick {
            let p = &mut self.mesh.v[v as usize];
            *p += n * (level - p.dot(n));
        }
        self.touch(|v| pick.contains(&v));
        self.unfold();
        Ok(())
    }
}
