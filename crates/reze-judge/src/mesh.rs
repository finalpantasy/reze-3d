//! Triangle soups in world space: box tree, distance, rays, inside test, crossing depth.

use glam::DVec3;
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub struct Aabb {
    pub min: DVec3,
    pub max: DVec3,
}

impl Aabb {
    pub const EMPTY: Aabb = Aabb { min: DVec3::INFINITY, max: DVec3::NEG_INFINITY };
    pub fn add(&mut self, p: DVec3) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }
    pub fn union(&mut self, o: &Aabb) {
        self.min = self.min.min(o.min);
        self.max = self.max.max(o.max);
    }
    pub fn size(&self) -> DVec3 {
        (self.max - self.min).max(DVec3::ZERO)
    }
    pub fn center(&self) -> DVec3 {
        (self.min + self.max) * 0.5
    }
    pub fn dist(&self, o: &Aabb) -> f64 {
        (self.min - o.max).max(o.min - self.max).max(DVec3::ZERO).length()
    }
}

struct Node {
    bb: Aabb,
    /// leaf: first index into `order`, count > 0. inner: left child = index + 1, `first` = right child.
    first: u32,
    count: u32,
}

#[derive(Default)]
pub struct Mesh {
    pub v: Vec<DVec3>,
    pub t: Vec<[u32; 3]>,
    nodes: Vec<Node>,
    order: Vec<u32>,
    topo: std::sync::OnceLock<(Vec<u32>, bool)>,
    representatives: std::sync::OnceLock<Vec<u32>>,
}

impl Mesh {
    pub fn new(v: Vec<DVec3>, t: Vec<[u32; 3]>) -> Mesh {
        let mut m = Mesh { order: (0..t.len() as u32).collect(), v, t, ..Default::default() };
        if !m.t.is_empty() {
            let cent: Vec<DVec3> = m.t.iter().map(|t| t.iter().map(|&i| m.v[i as usize]).sum::<DVec3>() / 3.0).collect();
            let mut order = std::mem::take(&mut m.order);
            m.build(&mut order, 0, &cent);
            m.order = order;
        }
        m
    }

    fn topo(&self) -> &(Vec<u32>, bool) {
        self.topo.get_or_init(|| {
            let mut ids: HashMap<[i64; 3], u32> = HashMap::with_capacity(self.v.len());
            let weld: Vec<u32> = self
                .v
                .iter()
                .map(|p| {
                    let k = (*p * 1e5).round();
                    let n = ids.len() as u32;
                    *ids.entry([k.x as i64, k.y as i64, k.z as i64]).or_insert(n)
                })
                .collect();
            let mut edges: HashMap<(u32, u32), u32> = HashMap::with_capacity(self.t.len() * 2);
            for tri in &self.t {
                for k in 0..3 {
                    let (a, b) = (weld[tri[k] as usize], weld[tri[(k + 1) % 3] as usize]);
                    if a != b {
                        *edges.entry((a.min(b), a.max(b))).or_default() += 1;
                    }
                }
            }
            let closed = !self.t.is_empty() && edges.values().all(|&n| n % 2 == 0);
            (weld, closed)
        })
    }

    /// Welded vertex id (0.01 mm grid) per vertex.
    pub fn weld(&self) -> &[u32] {
        &self.topo().0
    }

    /// Every welded edge is used an even number of times.
    pub fn closed(&self) -> bool {
        self.topo().1
    }

    /// The same triangles with vertices elsewhere: the tree is kept and only its boxes are refitted.
    pub fn moved(&self, v: Vec<DVec3>) -> Mesh {
        let nodes = self.nodes.iter().map(|n| Node { bb: n.bb, first: n.first, count: n.count }).collect();
        let mut m = Mesh {
            v, t: self.t.clone(), nodes, order: self.order.clone(), topo: self.topo.clone(),
            representatives: self.representatives.clone(),
        };
        for i in (0..m.nodes.len()).rev() {
            let n = &m.nodes[i];
            let mut bb = Aabb::EMPTY;
            if n.count > 0 {
                m.leaf(n).iter().for_each(|&t| m.tri(t).iter().for_each(|&p| bb.add(p)));
            } else {
                bb = m.nodes[i + 1].bb;
                bb.union(&m.nodes[n.first as usize].bb);
            }
            m.nodes[i].bb = bb;
        }
        m
    }

    pub fn tri(&self, i: u32) -> [DVec3; 3] {
        self.t[i as usize].map(|v| self.v[v as usize])
    }

    fn tri_bb(&self, i: u32) -> Aabb {
        let mut b = Aabb::EMPTY;
        self.tri(i).iter().for_each(|&p| b.add(p));
        b
    }

    fn build(&mut self, order: &mut [u32], offset: usize, cent: &[DVec3]) {
        let mut bb = Aabb::EMPTY;
        let mut cb = Aabb::EMPTY;
        for &i in order.iter() {
            bb.union(&self.tri_bb(i));
            cb.add(cent[i as usize]);
        }
        let me = self.nodes.len();
        if order.len() <= 4 {
            self.nodes.push(Node { bb, first: offset as u32, count: order.len() as u32 });
            return;
        }
        self.nodes.push(Node { bb, first: 0, count: 0 });
        let s = cb.size();
        let axis = if s.x >= s.y && s.x >= s.z { 0 } else if s.y >= s.z { 1 } else { 2 };
        let mid = order.len() / 2;
        order.select_nth_unstable_by(mid, |&a, &b| cent[a as usize][axis].total_cmp(&cent[b as usize][axis]));
        let (l, r) = order.split_at_mut(mid);
        self.build(l, offset, cent);
        self.nodes[me].first = self.nodes.len() as u32;
        self.build(r, offset + mid, cent);
    }

    pub fn bb(&self) -> Aabb {
        self.nodes.first().map_or(Aabb::EMPTY, |n| n.bb)
    }

    fn leaf(&self, n: &Node) -> &[u32] {
        &self.order[n.first as usize..(n.first + n.count) as usize]
    }

    /// All triangle indices whose box comes within `pad` of `bb`.
    pub fn query(&self, bb: &Aabb, pad: f64, out: &mut Vec<u32>) {
        let mut stack = vec![0u32];
        while let Some(i) = stack.pop() {
            let Some(n) = self.nodes.get(i as usize) else { continue };
            if n.bb.dist(bb) > pad {
                continue;
            }
            if n.count > 0 {
                out.extend(self.leaf(n).iter().copied().filter(|&t| self.tri_bb(t).dist(bb) <= pad));
            } else {
                stack.push(i + 1);
                stack.push(n.first);
            }
        }
    }

    /// Surface distance, stopping at `enough`. Returns (distance, point on self).
    pub fn distance(&self, o: &Mesh, enough: f64, upto: f64) -> (f64, DVec3) {
        let mut best = (upto, self.bb().center());
        if self.t.is_empty() || o.t.is_empty() {
            return best;
        }
        let mut stack = vec![(0u32, 0u32)];
        while let Some((a, b)) = stack.pop() {
            let (na, nb) = (&self.nodes[a as usize], &o.nodes[b as usize]);
            if na.bb.dist(&nb.bb) >= best.0 {
                continue;
            }
            match (na.count > 0, nb.count > 0) {
                (true, true) => {
                    for &i in self.leaf(na) {
                        for &j in o.leaf(nb) {
                            let (d, p) = tri_tri_dist(self.tri(i), o.tri(j));
                            if d < best.0 {
                                best = (d, p);
                                if d <= enough {
                                    return best;
                                }
                            }
                        }
                    }
                }
                (false, leaf_b) if leaf_b || na.bb.size().length_squared() >= nb.bb.size().length_squared() => {
                    // Nearer child is pushed last so it is searched first.
                    let (l, r) = (a + 1, na.first);
                    let dl = self.nodes[l as usize].bb.dist(&nb.bb);
                    let dr = self.nodes[r as usize].bb.dist(&nb.bb);
                    let (far, near) = if dl < dr { (r, l) } else { (l, r) };
                    stack.push((far, b));
                    stack.push((near, b));
                }
                _ => {
                    let (l, r) = (b + 1, nb.first);
                    let dl = na.bb.dist(&o.nodes[l as usize].bb);
                    let dr = na.bb.dist(&o.nodes[r as usize].bb);
                    let (far, near) = if dl < dr { (r, l) } else { (l, r) };
                    stack.push((a, far));
                    stack.push((a, near));
                }
            }
        }
        best
    }

    /// Nearest hit along a ray: (distance, triangle).
    pub fn ray(&self, o: DVec3, d: DVec3) -> Option<(f64, u32)> {
        let inv = d.recip();
        let mut best: Option<(f64, u32)> = None;
        let mut stack = vec![0u32];
        while let Some(i) = stack.pop() {
            let Some(n) = self.nodes.get(i as usize) else { continue };
            let (a, b) = ((n.bb.min - o) * inv, (n.bb.max - o) * inv);
            let near = a.min(b).max_element().max(0.0);
            let far = a.max(b).min_element();
            if near > far || best.is_some_and(|h| near > h.0) {
                continue;
            }
            if n.count > 0 {
                for &t in self.leaf(n) {
                    if let Some(h) = ray_tri(o, d, self.tri(t)) {
                        if best.is_none_or(|b| h < b.0) {
                            best = Some((h, t));
                        }
                    }
                }
            } else {
                stack.push(i + 1);
                stack.push(n.first);
            }
        }
        best
    }

    /// Parity of hits, majority of three skew directions.
    pub fn inside(&self, p: DVec3) -> bool {
        let bb = self.bb();
        if p.cmplt(bb.min).any() || p.cmpgt(bb.max).any() {
            return false;
        }
        let dirs = [DVec3::new(0.8017, 0.5345, 0.2673), DVec3::new(-0.3015, 0.9045, -0.3017), DVec3::new(0.1826, -0.3651, 0.9129)];
        let mut votes = 0;
        for (i, d) in dirs.into_iter().enumerate() {
            let (mut o, mut n) = (p, 0u32);
            while let Some((h, _)) = self.ray(o, d) {
                o += d * (h + 1e-7);
                n += 1;
                if n > 256 {
                    break;
                }
            }
            votes += n % 2;
            // A third ray cannot overturn two agreeing classifications.
            if i == 1 && votes != 1 {
                break;
            }
        }
        votes >= 2
    }

    pub fn distance_to_point(&self, p: DVec3, upto: f64) -> f64 {
        let mut best = upto;
        let pb = Aabb { min: p, max: p };
        let mut stack = vec![(0u32, self.bb().dist(&pb))];
        while let Some((i, d)) = stack.pop() {
            if d >= best {
                continue;
            }
            let Some(n) = self.nodes.get(i as usize) else { continue };
            if n.count > 0 {
                for &t in self.leaf(n) {
                    best = best.min(p.distance(closest_on_tri(p, self.tri(t))));
                }
            } else {
                // A near hit can prune the far subtree, including when the
                // starting distance is infinite.
                let child = |j: u32| (j, self.nodes[j as usize].bb.dist(&pb));
                let (l, r) = (child(i + 1), child(n.first));
                let (near, far) = if l.1 < r.1 { (l, r) } else { (r, l) };
                if far.1 < best {
                    stack.push(far);
                }
                if near.1 < best {
                    stack.push(near);
                }
            }
        }
        best
    }

    /// One connected component root per triangle, in input order.
    fn component_roots(&self) -> impl Iterator<Item = u32> + '_ {
        let weld = self.weld();
        let n = weld.iter().max().map_or(0, |&m| m as usize + 1);
        let mut up: Vec<u32> = (0..n as u32).collect();
        fn find(up: &mut [u32], mut i: u32) -> u32 {
            while up[i as usize] != i {
                up[i as usize] = up[up[i as usize] as usize];
                i = up[i as usize];
            }
            i
        }
        for t in &self.t {
            let a = find(&mut up, weld[t[0] as usize]);
            for &v in &t[1..] {
                let b = find(&mut up, weld[v as usize]);
                up[b as usize] = a;
            }
        }
        self.t.iter().map(move |t| find(&mut up, weld[t[0] as usize]))
    }

    /// Only retain one vertex index per component. Posed meshes reuse
    /// connectivity but must look up the point in their own vertex array.
    fn component_vertices(&self) -> &[u32] {
        self.representatives.get_or_init(|| {
            let mut seen = vec![false; self.v.len()];
            self.t.iter().zip(self.component_roots()).filter_map(|(t, root)| {
                let first = !std::mem::replace(&mut seen[root as usize], true);
                first.then_some(t[0])
            }).collect()
        })
    }

    /// Connected components (welded vertices): triangle lists.
    pub fn components(&self) -> Vec<Vec<u32>> {
        let mut out: Vec<Vec<u32>> = Vec::new();
        let mut slot: HashMap<u32, usize> = HashMap::new();
        for (i, r) in self.component_roots().enumerate() {
            let s = *slot.entry(r).or_insert_with(|| {
                out.push(Vec::new());
                out.len() - 1
            });
            out[s].push(i as u32);
        }
        out
    }

    pub fn submesh(&self, tris: &[u32]) -> Mesh {
        let mut v = Vec::new();
        let t = tris
            .iter()
            .map(|&i| {
                let n = v.len() as u32;
                v.extend(self.tri(i));
                [n, n + 1, n + 2]
            })
            .collect();
        Mesh::new(v, t)
    }

    /// Segments where the plane `dot(n, p) = d` cuts the surface.
    pub fn slice(&self, n: DVec3, d: f64) -> Vec<[DVec3; 2]> {
        let mut out = Vec::new();
        for i in 0..self.t.len() as u32 {
            let p = self.tri(i);
            let s = p.map(|q| n.dot(q) - d);
            let mut cut = Vec::new();
            for k in 0..3 {
                let (a, b) = (k, (k + 1) % 3);
                if (s[a] < 0.0) != (s[b] < 0.0) {
                    cut.push(p[a].lerp(p[b], s[a] / (s[a] - s[b])));
                }
            }
            if cut.len() == 2 {
                out.push([cut[0], cut[1]]);
            }
        }
        out
    }

    /// How deep the two surfaces cross or contain each other (0 if apart or only touching).
    pub fn overlap(&self, o: &Mesh, stop_at: f64) -> (f64, DVec3) {
        let mut best = (0.0, DVec3::ZERO);
        if self.t.is_empty() || o.t.is_empty() || self.bb().dist(&o.bb()) > 0.0 {
            return best;
        }
        let mut near = Vec::new();
        self.query(&o.bb(), 0.0, &mut near);
        let mut other = Vec::new();
        let mut hits = 0;
        let mut sampled_b = std::collections::HashSet::new();
        for &i in &near {
            let mut sampled_a = false;
            let a = self.tri(i);
            other.clear();
            o.query(&self.tri_bb(i), 0.0, &mut other);
            for &j in &other {
                let b = o.tri(j);
                // Surfaces that only touch cross by rounding noise; skip those cheaply.
                if !tri_tri_cross(a, b) || plane_depth(a, b).max(plane_depth(b, a)) < 3e-4 {
                    continue;
                }
                hits += 1;
                if self.closed() || o.closed() {
                    // The samples and the other solid stay the same whichever
                    // of its faces the triangle crossed. Keep the first visit.
                    let mut inspect = |tri, solid: &Mesh| {
                        let bb = solid.bb();
                        for p in samples(tri) {
                            if p.cmplt(bb.min).any() || p.cmpgt(bb.max).any() {
                                continue;
                            }
                            let d = solid.distance_to_point(p, f64::INFINITY);
                            if d > best.0 && solid.inside(p) {
                                best = (d, p);
                            }
                        }
                    };
                    if !sampled_a && o.closed() {
                        inspect(a, o);
                        sampled_a = true;
                    }
                    if self.closed() && sampled_b.insert(j) {
                        inspect(b, self);
                    }
                } else {
                    let d = plane_depth(a, b).min(plane_depth(b, a));
                    if d > best.0 {
                        best = (d, (a[0] + a[1] + a[2]) / 3.0);
                    }
                }
                if best.0 > stop_at {
                    return best;
                }
            }
        }
        // An entire part can lie inside the solid without crossing its
        // boundary, even when a different part produced a crossing above.
        for (inner, solid) in [(self, o), (o, self)] {
            if !solid.closed() {
                continue;
            }
            let vertices = inner.component_vertices();
            if hits > 0 && vertices.len() == 1 {
                continue;
            }
            for &v in vertices {
                let p = inner.v[v as usize];
                if solid.inside(p) {
                    let d = solid.distance_to_point(p, f64::INFINITY);
                    if d > best.0 {
                        best = (d, p);
                        if d > stop_at {
                            return best;
                        }
                    }
                }
            }
        }
        best
    }

    /// Deepest crossing of the surface with itself (triangles that share no welded vertex).
    pub fn self_overlap(&self, stop_at: f64) -> (f64, DVec3) {
        let mut best = (0.0, DVec3::ZERO);
        let mut near = Vec::new();
        for i in 0..self.t.len() as u32 {
            near.clear();
            self.query(&self.tri_bb(i), 0.0, &mut near);
            for &j in &near {
                if j <= i || self.t[i as usize].iter().any(|&a| self.t[j as usize].iter().any(|&b| self.weld()[a as usize] == self.weld()[b as usize])) {
                    continue;
                }
                let (a, b) = (self.tri(i), self.tri(j));
                if tri_tri_cross(a, b) {
                    let d = plane_depth(a, b).min(plane_depth(b, a));
                    if d > best.0 {
                        best = (d, (a[0] + a[1] + a[2]) / 3.0);
                        if d > stop_at {
                            return best;
                        }
                    }
                }
            }
        }
        best
    }
}

fn samples(t: [DVec3; 3]) -> impl Iterator<Item = DVec3> {
    const N: usize = 6;
    (0..=N).flat_map(move |i| (0..=N - i).map(move |j| t[0] + (t[1] - t[0]) * (i as f64 / N as f64) + (t[2] - t[0]) * (j as f64 / N as f64)))
}

/// How far triangle `b` reaches to the shallower side of the plane of `a`.
fn plane_depth(a: [DVec3; 3], b: [DVec3; 3]) -> f64 {
    let n = (a[1] - a[0]).cross(a[2] - a[0]).normalize_or_zero();
    let s = b.map(|p| n.dot(p - a[0]));
    s[0].max(s[1]).max(s[2]).max(0.0).min((-s[0].min(s[1]).min(s[2])).max(0.0))
}

pub fn ray_tri(o: DVec3, d: DVec3, t: [DVec3; 3]) -> Option<f64> {
    let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-15 {
        return None;
    }
    let s = o - t[0];
    let u = s.dot(p) / det;
    let q = s.cross(e1);
    let v = d.dot(q) / det;
    let h = e2.dot(q) / det;
    (u >= -1e-9 && v >= -1e-9 && u + v <= 1.0 + 1e-9 && h > 1e-9).then_some(h)
}

/// Do two triangles pass through each other (an edge of one pierces the other)?
fn tri_tri_cross(a: [DVec3; 3], b: [DVec3; 3]) -> bool {
    let pierces = |x: [DVec3; 3], y: [DVec3; 3]| {
        (0..3).any(|k| {
            let (p, q) = (x[k], x[(k + 1) % 3]);
            let len = p.distance(q);
            len > 0.0 && ray_tri(p, (q - p) / len, y).is_some_and(|h| h < len - 1e-9)
        })
    };
    pierces(a, b) || pierces(b, a)
}

pub fn closest_on_tri(p: DVec3, t: [DVec3; 3]) -> DVec3 {
    let [a, b, c] = t;
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let den = va + vb + vc;
    if den.abs() < 1e-30 {
        return a;
    }
    a + ab * (vb / den) + ac * (vc / den)
}

fn seg_seg(p1: DVec3, q1: DVec3, p2: DVec3, q2: DVec3) -> (f64, DVec3) {
    let (d1, d2, r) = (q1 - p1, q2 - p2, p1 - p2);
    let (a, e, f) = (d1.length_squared(), d2.length_squared(), d2.dot(r));
    let (s, t);
    if a <= 1e-20 {
        s = 0.0;
        t = if e <= 1e-20 { 0.0 } else { (f / e).clamp(0.0, 1.0) };
    } else {
        let c = d1.dot(r);
        if e <= 1e-20 {
            t = 0.0;
            s = (-c / a).clamp(0.0, 1.0);
        } else {
            let b = d1.dot(d2);
            let den = a * e - b * b;
            let s0 = if den > 1e-20 { ((b * f - c * e) / den).clamp(0.0, 1.0) } else { 0.0 };
            let t0 = (b * s0 + f) / e;
            t = t0.clamp(0.0, 1.0);
            s = if t0 < 0.0 {
                (-c / a).clamp(0.0, 1.0)
            } else if t0 > 1.0 {
                ((b - c) / a).clamp(0.0, 1.0)
            } else {
                s0
            };
        }
    }
    let x = p1 + d1 * s;
    (x.distance(p2 + d2 * t), x)
}

fn tri_tri_dist(a: [DVec3; 3], b: [DVec3; 3]) -> (f64, DVec3) {
    if tri_tri_cross(a, b) {
        return (0.0, (a[0] + a[1] + a[2]) / 3.0);
    }
    let mut best = (f64::INFINITY, a[0]);
    let mut take = |d: f64, p: DVec3| {
        if d < best.0 {
            best = (d, p);
        }
    };
    for k in 0..3 {
        take(a[k].distance(closest_on_tri(a[k], b)), a[k]);
        let q = closest_on_tri(b[k], a);
        take(b[k].distance(q), q);
        for j in 0..3 {
            let (d, p) = seg_seg(a[k], a[(k + 1) % 3], b[j], b[(j + 1) % 3]);
            take(d, p);
        }
    }
    best
}
