//! A small triangle tree for baking: rays and nearest points.

use glam::DVec3;

mod nearby;

struct Node {
    lo: DVec3,
    hi: DVec3,
    /// Leaf: first triangle and count. Branch: left child is next, `first` is the right child.
    first: u32,
    count: u32,
}

pub struct Tree {
    nodes: Vec<Node>,
    tris: Vec<([DVec3; 3], u32)>,
    finite: bool,
}

// Each child has at most ceil(parent_count / 2) triangles. With leaves
// of four or fewer, even usize::MAX triangles need fewer than usize::BITS
// slots for one deferred sibling per level and the current node.
struct Pending {
    ids: [u32; usize::BITS as usize],
    len: usize,
}

impl Pending {
    fn root() -> Self {
        Self { ids: [0; usize::BITS as usize], len: 1 }
    }

    fn branch(&mut self, left: u32, right: u32) {
        self.ids[self.len] = left;
        self.ids[self.len + 1] = right;
        self.len += 2;
    }

    fn pop(&mut self) -> Option<u32> {
        self.len = self.len.checked_sub(1)?;
        Some(self.ids[self.len])
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub tri: u32,
    pub t: f64,
    pub u: f64,
    pub v: f64,
}

#[inline]
fn overlaps(lo: DVec3, hi: DVec3, inv: DVec3, far: f64) -> bool {
    let a = lo * inv;
    let b = hi * inv;
    let enter = a.min(b).max_element().max(0.0);
    let leave = a.max(b).min_element();
    !(enter > leave + 1e-9 || enter > far)
}

#[inline]
fn intersect((t, id): &([DVec3; 3], u32), o: DVec3, d: DVec3, far: f64) -> Option<Hit> {
    let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-14 {
        return None;
    }
    let s = o - t[0];
    let u = s.dot(p) / det;
    let q = s.cross(e1);
    let v = d.dot(q) / det;
    let dist = e2.dot(q) / det;
    (u >= -1e-6 && v >= -1e-6 && u + v <= 1.0 + 1e-6 && dist >= 0.0 && dist <= far)
        .then_some(Hit { tri: *id, t: dist, u, v })
}

impl Tree {
    pub fn new(tris: Vec<[DVec3; 3]>) -> Tree {
        let finite = tris.iter().flatten().all(|p| p.is_finite());
        let tris = tris.into_iter().enumerate().map(|(i, t)| (t, i as u32)).collect();
        let mut tree = Tree { nodes: Vec::new(), tris, finite };
        if !tree.tris.is_empty() {
            tree.build(0, tree.tris.len());
        }
        tree
    }

    fn build(&mut self, from: usize, to: usize) {
        let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for (t, _) in &self.tris[from..to] {
            for p in t {
                (lo, hi) = (lo.min(*p), hi.max(*p));
            }
        }
        let at = self.nodes.len();
        self.nodes.push(Node { lo, hi, first: from as u32, count: (to - from) as u32 });
        if to - from <= 4 {
            return;
        }
        let d = hi - lo;
        let axis = if d.x >= d.y && d.x >= d.z { 0 } else if d.y >= d.z { 1 } else { 2 };
        let mid = (from + to) / 2;
        self.tris[from..to].select_nth_unstable_by(mid - from, |a, b| {
            let c = |t: &[DVec3; 3]| t[0][axis] + t[1][axis] + t[2][axis];
            c(&a.0).total_cmp(&c(&b.0)).then(a.1.cmp(&b.1))
        });
        self.build(from, mid);
        self.nodes[at].first = self.nodes.len() as u32;
        self.nodes[at].count = 0;
        self.build(mid, to);
    }

    /// Calls `f` for hits with t in [0, far]. It returns the next limit, or a negative value to stop.
    pub fn ray(&self, o: DVec3, d: DVec3, mut far: f64, mut f: impl FnMut(Hit) -> f64) {
        if self.nodes.is_empty() {
            return;
        }
        let inv = d.recip();
        let mut stack = Pending::root();
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i as usize];
            if !overlaps(n.lo - o, n.hi - o, inv, far) {
                continue;
            }
            if n.count == 0 {
                stack.branch(i + 1, n.first);
                continue;
            }
            for tri in &self.tris[n.first as usize..(n.first + n.count) as usize] {
                if let Some(hit) = intersect(tri, o, d, far) {
                    far = f(hit);
                    if far < 0.0 {
                        return;
                    }
                }
            }
        }
    }

    pub fn blocked(&self, o: DVec3, d: DVec3, far: f64) -> bool {
        let mut hit = false;
        self.ray(o, d, far, |_| {
            hit = true;
            -1.0
        });
        hit
    }

    /// The triangle point closest to `p`, as a hit with barycentrics.
    pub fn nearest(&self, p: DVec3) -> Option<Hit> {
        let mut best: Option<Hit> = None;
        let mut stack = Pending::root();
        while let Some(i) = stack.pop() {
            let Some(n) = self.nodes.get(i as usize) else { break };
            if best.is_some_and(|b| (p.clamp(n.lo, n.hi) - p).length() > b.t) {
                continue;
            }
            if n.count == 0 {
                stack.branch(i + 1, n.first);
                continue;
            }
            for (t, id) in &self.tris[n.first as usize..(n.first + n.count) as usize] {
                let (u, v) = closest(p, t);
                let dist = (t[0] + (t[1] - t[0]) * u + (t[2] - t[0]) * v - p).length();
                if best.is_none_or(|b| dist < b.t) {
                    best = Some(Hit { tri: *id, t: dist, u, v });
                }
            }
        }
        best
    }
}

fn closest(p: DVec3, t: &[DVec3; 3]) -> (f64, f64) {
    let (ab, ac, ap) = (t[1] - t[0], t[2] - t[0], p - t[0]);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return (0.0, 0.0);
    }
    let bp = p - t[1];
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return (1.0, 0.0);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return (d1 / (d1 - d3), 0.0);
    }
    let cp = p - t[2];
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return (0.0, 1.0);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return (0.0, d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 >= d3 && d5 >= d6 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return (1.0 - w, w);
    }
    let sum = va + vb + vc;
    if sum.abs() < 1e-30 {
        return (0.0, 0.0);
    }
    (vb / sum, vc / sum)
}

#[cfg(test)]
mod tests;
