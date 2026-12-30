//! The painted surface as something to ask: the nearest point on it, whether a point lies inside,
//! and points strewn evenly over it.

use crate::finish::{add, cross, dot, norm, scale, sub, V};
use reze_types::{mask::Tris, MeshData};
use std::collections::{BTreeMap, HashMap};

struct Node {
    lo: V,
    hi: V,
    /// Children for an inner node, triangles for a leaf.
    from: u32,
    count: u32,
}

pub(crate) struct Hit {
    pub at: V,
    pub n: V,
    pub far: f32,
}

pub(crate) struct Body {
    pub p: Vec<V>,
    pub n: Vec<V>,
    pub t: Vec<[u32; 3]>,
    nodes: Vec<Node>,
}

/// A 3x4 matrix, row by row, on a point.
pub(crate) fn place(m: &[f32; 12], p: V) -> V {
    [0, 1, 2].map(|r| m[r * 4] * p[0] + m[r * 4 + 1] * p[1] + m[r * 4 + 2] * p[2] + m[r * 4 + 3])
}

/// The same matrix on a normal.
pub(crate) fn turn(m: &[f32; 12], n: V) -> V {
    let row = |r: usize| [m[r * 4], m[r * 4 + 1], m[r * 4 + 2]];
    let (a, b, c) = (row(0), row(1), row(2));
    let co = [cross(b, c), cross(c, a), cross(a, b)];
    let flip = if dot(a, co[0]) < 0.0 { -1.0 } else { 1.0 };
    norm([dot(co[0], n) * flip, dot(co[1], n) * flip, dot(co[2], n) * flip])
}

fn closest(p: V, [a, b, c]: [V; 3]) -> V {
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return add(a, scale(ab, d1 / (d1 - d3).max(1e-30)));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return add(a, scale(ac, d2 / (d2 - d6).max(1e-30)));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return add(b, scale(sub(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6)).max(1e-30)));
    }
    let k = 1.0 / (va + vb + vc).max(1e-30);
    add(a, add(scale(ab, vb * k), scale(ac, vc * k)))
}

impl Body {
    pub fn new(mesh: &MeshData, frame: Option<&[f32; 12]>) -> Body {
        let (p, n) = match frame {
            Some(m) => (mesh.positions.iter().map(|&q| place(m, q)).collect(), mesh.normals.iter().map(|&q| turn(m, q)).collect()),
            None => (mesh.positions.clone(), mesh.normals.clone()),
        };
        Body::build(p, n, mesh.indices.clone())
    }

    /// Another copy of the same surface.
    pub fn build_like(o: &Body) -> Body {
        Body::build(o.p.clone(), o.n.clone(), o.t.clone())
    }

    pub fn part(t: &Tris) -> Body {
        let n = t.p.len() as u32;
        let good = t.t.iter().copied().filter(|t| t.iter().all(|&i| i < n)).collect();
        Body::build(t.p.clone(), Vec::new(), good)
    }

    fn build(p: Vec<V>, n: Vec<V>, mut t: Vec<[u32; 3]>) -> Body {
        t.retain(|t| {
            let [a, b, c] = t.map(|i| p[i as usize]);
            let x = cross(sub(b, a), sub(c, a));
            dot(x, x) > 0.0
        });
        let mut nodes = Vec::new();
        if !t.is_empty() {
            nodes.push(Node { lo: [0.0; 3], hi: [0.0; 3], from: 0, count: 0 });
            split(&mut nodes, 0, &mut t, 0, &p);
        }
        Body { p, n, t, nodes }
    }

    pub fn corners(&self, t: usize) -> [V; 3] {
        self.t[t].map(|i| self.p[i as usize])
    }

    /// How much of the second and third corner of triangle `t` is in a point on it.
    fn share(&self, t: usize, at: V) -> (f32, f32) {
        let [a, b, c] = self.corners(t);
        let x = cross(sub(b, a), sub(c, a));
        let k = 1.0 / dot(x, x).max(1e-30);
        (dot(cross(sub(at, a), sub(c, a)), x) * k, dot(cross(sub(b, a), sub(at, a)), x) * k)
    }

    /// The smooth normal at a point of triangle `t`.
    fn normal(&self, t: usize, at: V) -> V {
        if self.n.is_empty() {
            let [a, b, c] = self.corners(t);
            return norm(cross(sub(b, a), sub(c, a)));
        }
        let (wb, wc) = self.share(t, at);
        let n = self.t[t].map(|i| self.n[i as usize]);
        norm(add(scale(n[0], 1.0 - wb - wc), add(scale(n[1], wb), scale(n[2], wc))))
    }

    fn seek(&self, p: V, far: f32, like: Option<V>) -> Option<(V, usize, f32)> {
        let (mut best, mut hit) = (far * far, None);
        let mut stack = Vec::with_capacity(64);
        if !self.nodes.is_empty() {
            stack.push(0u32);
        }
        let gap = |n: &Node| (0..3).map(|k| (n.lo[k] - p[k]).max(p[k] - n.hi[k]).max(0.0).powi(2)).sum::<f32>();
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i as usize];
            if gap(n) > best {
                continue;
            }
            if n.count == 0 {
                let (a, b) = (n.from, n.from + 1);
                let swap = gap(&self.nodes[a as usize]) < gap(&self.nodes[b as usize]);
                stack.extend(if swap { [b, a] } else { [a, b] });
                continue;
            }
            for t in n.from as usize..(n.from + n.count) as usize {
                let v = self.corners(t);
                if like.is_some_and(|l| dot(norm(cross(sub(v[1], v[0]), sub(v[2], v[0]))), l) < 0.0) {
                    continue;
                }
                let q = closest(p, v);
                let d = sub(p, q);
                let d = dot(d, d);
                if d <= best {
                    best = d;
                    hit = Some((q, t));
                }
            }
        }
        hit.map(|(at, t)| (at, t, best.sqrt()))
    }

    /// The nearest point within `far`; with `like`, only on faces that look about the same way.
    pub fn nearest(&self, p: V, far: f32, like: Option<V>) -> Option<Hit> {
        self.seek(p, far, like).map(|(at, t, far)| Hit { at, n: self.normal(t, at), far })
    }

    /// The triangle nearest to a point, among those that look about the same way.
    pub fn on(&self, p: V, far: f32, like: V) -> Option<usize> {
        self.seek(p, far, Some(like)).map(|(_, t, _)| t)
    }

    /// Counts the walls on the way out, in a direction that seldom runs along one.
    pub fn holds(&self, p: V) -> bool {
        let d = norm([0.5773, 0.7071, 0.4082]);
        let mut hits = 0;
        let mut stack = Vec::with_capacity(64);
        if !self.nodes.is_empty() {
            stack.push(0u32);
        }
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i as usize];
            let (mut near, mut far) = (0.0f32, f32::MAX);
            for k in 0..3 {
                near = near.max((n.lo[k] - p[k]) / d[k]);
                far = far.min((n.hi[k] - p[k]) / d[k]);
            }
            if near > far + 1e-6 {
                continue;
            }
            if n.count == 0 {
                stack.extend([n.from, n.from + 1]);
                continue;
            }
            for t in n.from as usize..(n.from + n.count) as usize {
                let [a, b, c] = self.corners(t);
                let (e1, e2, s) = (sub(b, a), sub(c, a), sub(p, a));
                let h = cross(d, e2);
                let det = dot(e1, h);
                if det == 0.0 {
                    continue;
                }
                let (u, q) = (dot(s, h) / det, cross(s, e1));
                let v = dot(d, q) / det;
                if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && dot(e2, q) / det > 0.0 {
                    hits += 1;
                }
            }
        }
        hits % 2 == 1
    }

    pub fn areas(&self) -> Vec<f32> {
        (0..self.t.len())
            .map(|t| {
                let [a, b, c] = self.corners(t);
                let x = cross(sub(b, a), sub(c, a));
                dot(x, x).sqrt() / 2.0
            })
            .collect()
    }

    /// `count` points strewn evenly by area, always the same ones.
    pub fn strew(&self, count: usize, seed: u64) -> Vec<(V, V)> {
        use crate::noise::splitmix64;
        let mut sum = 0.0f64;
        let ends: Vec<f64> = self
            .areas()
            .iter()
            .map(|a| {
                sum += *a as f64;
                sum
            })
            .collect();
        if sum <= 0.0 {
            return Vec::new();
        }
        let rnd = |i: usize, k: u64| (splitmix64(seed ^ (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (k << 56)) >> 11) as f64 / (1u64 << 53) as f64;
        (0..count)
            .map(|i| {
                // one in each equal share of the area, so no large gaps
                let x = (i as f64 + rnd(i, 1)) / count as f64 * sum;
                let t = ends.partition_point(|e| *e < x).min(ends.len() - 1);
                let (r, s) = (rnd(i, 2).sqrt() as f32, rnd(i, 3) as f32);
                let [a, b, c] = self.corners(t);
                let at = add(scale(a, 1.0 - r), add(scale(b, r * (1.0 - s)), scale(c, r * s)));
                (at, self.normal(t, at))
            })
            .collect()
    }

    /// Outer and inner sharp edges, with the mean normal of their two faces.
    pub fn sharp(&self) -> (Vec<[V; 3]>, Vec<[V; 3]>) {
        let size = self.nodes.first().map_or(1.0, |n| {
            let d = sub(n.hi, n.lo);
            dot(d, d).sqrt()
        });
        let key = |i: u32| self.p[i as usize].map(|x| (x / (size * 1e-5).max(1e-7)).round() as i64);
        let mut seen: BTreeMap<[[i64; 3]; 2], (usize, usize, u32)> = BTreeMap::new();
        for (t, v) in self.t.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (key(v[k]), key(v[(k + 1) % 3]));
                if a != b {
                    let e = seen.entry(if a < b { [a, b] } else { [b, a] }).or_insert((t, t, 0));
                    e.1 = t;
                    e.2 += 1;
                }
            }
        }
        let flat = |t: usize| {
            let [a, b, c] = self.corners(t);
            norm(cross(sub(b, a), sub(c, a)))
        };
        let (mut out, mut inner) = (Vec::new(), Vec::new());
        for (e, (s, t, n)) in seen {
            let (ns, nt) = (flat(s), flat(t));
            if n != 2 || s == t || dot(ns, nt) > 0.94 {
                continue;
            }
            let Some(k) = (0..3).find(|&k| {
                let (a, b) = (key(self.t[s][k]), key(self.t[s][(k + 1) % 3]));
                [a, b] == e || [b, a] == e
            }) else {
                continue;
            };
            let v = self.corners(s);
            let (a, b) = (v[k], v[(k + 1) % 3]);
            let far = self.corners(t).iter().map(|&p| dot(ns, sub(p, a))).fold(0.0f32, |m, d| if d.abs() > m.abs() { d } else { m });
            if far < 0.0 { &mut out } else { &mut inner }.push([a, b, norm(add(ns, nt))]);
        }
        (out, inner)
    }

    /// Bend at each vertex in 1/metres: positive where it bulges.
    pub fn bend(&self) -> Vec<f32> {
        let mut ids: HashMap<[i64; 3], usize> = HashMap::new();
        let weld: Vec<usize> = self
            .p
            .iter()
            .map(|p| {
                let next = ids.len();
                *ids.entry(p.map(|x| (x * 1e6).round() as i64)).or_insert(next)
            })
            .collect();
        let n = ids.len();
        let mut normal = vec![[0.0f32; 3]; n];
        for (t, v) in self.t.iter().enumerate() {
            let [a, b, c] = self.corners(t);
            let x = cross(sub(b, a), sub(c, a));
            for &i in v {
                normal[weld[i as usize]] = add(normal[weld[i as usize]], x);
            }
        }
        let normal: Vec<V> = normal.into_iter().map(norm).collect();
        let mut bend = vec![(0.0f32, 0.0f32); n];
        for v in &self.t {
            for k in 0..3 {
                let (i, j) = (v[k] as usize, v[(k + 1) % 3] as usize);
                let d = sub(self.p[j], self.p[i]);
                let l = dot(d, d);
                if l > 0.0 {
                    let c = dot(sub(normal[weld[j]], normal[weld[i]]), d) / l;
                    for w in [weld[i], weld[j]] {
                        bend[w].0 += c;
                        bend[w].1 += 1.0;
                    }
                }
            }
        }
        let mut b: Vec<f32> = bend.iter().map(|(s, c)| s / c.max(1.0)).collect();
        for _ in 0..2 {
            let mut near = vec![(0.0f32, 0.0f32); n];
            for v in &self.t {
                for k in 0..3 {
                    let (i, j) = (weld[v[k] as usize], weld[v[(k + 1) % 3] as usize]);
                    near[i].0 += b[j];
                    near[i].1 += 1.0;
                    near[j].0 += b[i];
                    near[j].1 += 1.0;
                }
            }
            b = b.iter().zip(&near).map(|(b, (s, c))| if *c > 0.0 { 0.5 * b + 0.5 * s / c } else { *b }).collect();
        }
        weld.iter().map(|&w| b[w]).collect()
    }

    /// A value given at each vertex, at the surface point nearest to `p`.
    pub fn blend(&self, value: &[f32], p: V, like: V, far: f32) -> f32 {
        let Some((q, t, _)) = self.seek(p, far, Some(like)) else { return 0.0 };
        let (wb, wc) = self.share(t, q);
        let c = self.t[t].map(|i| value[i as usize]);
        c[0] * (1.0 - wb - wc) + c[1] * wb + c[2] * wc
    }
}

fn split(nodes: &mut Vec<Node>, at: usize, t: &mut [[u32; 3]], base: u32, p: &[V]) {
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    let (mut clo, mut chi) = ([f32::MAX; 3], [f32::MIN; 3]);
    let mid = |t: &[u32; 3], k: usize| t.iter().map(|&i| p[i as usize][k]).sum::<f32>();
    for v in t.iter() {
        for k in 0..3 {
            for &i in v {
                lo[k] = lo[k].min(p[i as usize][k]);
                hi[k] = hi[k].max(p[i as usize][k]);
            }
            clo[k] = clo[k].min(mid(v, k));
            chi[k] = chi[k].max(mid(v, k));
        }
    }
    nodes[at] = Node { lo, hi, from: base, count: t.len() as u32 };
    if t.len() <= 6 {
        return;
    }
    let k = (0..3).max_by(|&a, &b| (chi[a] - clo[a]).total_cmp(&(chi[b] - clo[b]))).unwrap_or(0);
    let half = t.len() / 2;
    t.select_nth_unstable_by(half, |a, b| mid(a, k).total_cmp(&mid(b, k)));
    let kids = nodes.len();
    for _ in 0..2 {
        nodes.push(Node { lo, hi, from: 0, count: 0 });
    }
    nodes[at].from = kids as u32;
    nodes[at].count = 0;
    let (a, b) = t.split_at_mut(half);
    split(nodes, kids, a, base, p);
    split(nodes, kids + 1, b, base + half as u32, p);
}
