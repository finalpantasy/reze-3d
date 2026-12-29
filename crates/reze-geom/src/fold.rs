//! Finds shapes that pass through themselves, and keeps a coarse shape from folding when it is bent.

use glam::DVec3;
use rayon::prelude::*;
use reze_types::{MeshData, RezeError, RezeResult};

/// Larger shapes are not looked at before a bend: they have triangles enough.
pub const LOOK: usize = 4000;
/// A bend of a shape that small may have split it further before it is looked at.
const LOOK_BENT: usize = 3 * LOOK;

/// The point where the edge `p`-`q` goes clean through a triangle by more than `eps`. `inside` is how
/// far from the triangle's border it must stay; below zero it may be a little outside.
fn pierces(p: DVec3, q: DVec3, t: &[DVec3; 3], eps: f64, inside: f64) -> Option<DVec3> {
    let n = (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero();
    let (dp, dq) = ((p - t[0]).dot(n), (q - t[0]).dot(n));
    if !((dp > eps && dq < -eps) || (dp < -eps && dq > eps)) {
        return None;
    }
    let x = p + (q - p) * (dp / (dp - dq));
    (0..3)
        .all(|k| (x - t[k]).dot(n.cross(t[(k + 1) % 3] - t[k]).normalize_or_zero()) > inside)
        .then_some(x)
}

type Boxed = (DVec3, DVec3);

fn apart(a: Boxed, b: Boxed) -> bool {
    a.0.cmpgt(b.1).any() || b.0.cmpgt(a.1).any()
}

fn box_of(m: &MeshData) -> Boxed {
    let (lo, hi) = m.bounds();
    (DVec3::from_array(lo.map(f64::from)), DVec3::from_array(hi.map(f64::from)))
}

/// From this many triangles on, a tree of boxes on all cores is quicker than a sweep.
const MANY: usize = 5000;
/// Branches with more triangles than this are shared out among the cores.
const SPLIT: usize = 4000;
type Crossed = (u32, u32, [DVec3; 2]);

struct Branch<'a> {
    bounds: Boxed,
    count: usize,
    tris: &'a [u32],
    kids: Option<Box<(Branch<'a>, Branch<'a>)>>,
}

struct Swept {
    /// triangles with their boxes, in order of the box's start along `axis`
    tris: Vec<([DVec3; 3], Boxed)>,
    axis: usize,
    /// a few steps of what single precision holds at this size and distance
    eps: f64,
    size: f64,
}

impl Swept {
    /// The triangles of `m` that reach into `zone`.
    fn new(m: &MeshData, zone: Option<Boxed>) -> Self {
        let at = |i: u32| DVec3::from_array(m.positions[i as usize].map(f64::from));
        let boxed = |t: &[u32; 3]| {
            let t = t.map(at);
            let b = (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]));
            zone.is_none_or(|z| !apart(b, z)).then_some((t, b))
        };
        let many = m.indices.len() > MANY;
        let mut tris: Vec<([DVec3; 3], Boxed)> =
            if many { m.indices.par_iter().filter_map(boxed).collect() } else { m.indices.iter().filter_map(boxed).collect() };
        let (lo, hi) = box_of(m);
        let d = hi - lo;
        let axis = if d.x >= d.y && d.x >= d.z { 0 } else if d.y >= d.z { 1 } else { 2 };
        let along = |a: &([DVec3; 3], Boxed), b: &([DVec3; 3], Boxed)| a.1 .0[axis].total_cmp(&b.1 .0[axis]);
        if many { tris.par_sort_by(along) } else { tris.sort_by(along) }
        let size = d.length();
        Self { tris, axis, eps: eps((lo, hi)), size }
    }

    /// The lines along which pairs of triangles cross, until `take` returns false.
    fn lines(&self, inside: f64, mut take: impl FnMut([DVec3; 2]) -> bool) {
        if self.tris.len() > MANY {
            self.all(inside).into_iter().all(take);
            return;
        }
        for (k, (a, abox)) in self.tris.iter().enumerate() {
            for (b, bbox) in &self.tris[k + 1..] {
                if bbox.0[self.axis] > abox.1[self.axis] {
                    break;
                }
                if apart(*abox, *bbox) {
                    continue;
                }
                if self.line(a, b, inside).is_some_and(|l| !take(l)) {
                    return;
                }
            }
        }
    }

    fn line(&self, a: &[DVec3; 3], b: &[DVec3; 3], inside: f64) -> Option<[DVec3; 2]> {
        line(a, b, self.eps, inside)
    }

    /// Every such line, in the order the sweep would find them, with a tree of boxes on all cores.
    fn all(&self, inside: f64) -> Vec<[DVec3; 2]> {
        let mut order: Vec<u32> = (0..self.tris.len() as u32).collect();
        let tree = self.tree(&mut order);
        let mut found = Vec::new();
        self.within(&tree, inside, &mut found);
        found.sort_unstable_by_key(|f| (f.0, f.1));
        found.into_iter().map(|f| f.2).collect()
    }

    fn tree<'a>(&self, order: &'a mut [u32]) -> Branch<'a> {
        let of = |i: &u32| self.tris[*i as usize].1;
        let bounds = order.iter().map(of).fold((DVec3::MAX, DVec3::MIN), |a, b| (a.0.min(b.0), a.1.max(b.1)));
        if order.len() <= 8 {
            return Branch { bounds, count: order.len(), tris: order, kids: None };
        }
        // long triangles side by side are told apart by their middles, not by how far they reach
        let mid = |i: &u32| of(i).0 + of(i).1;
        let d = order.iter().map(mid).fold((DVec3::MAX, DVec3::MIN), |a, m| (a.0.min(m), a.1.max(m)));
        let d = d.1 - d.0;
        let axis = if d.x >= d.y && d.x >= d.z { 0 } else if d.y >= d.z { 1 } else { 2 };
        let count = order.len();
        let middle = |i: &u32| mid(i)[axis];
        order.select_nth_unstable_by(count / 2, |a, b| middle(a).total_cmp(&middle(b)));
        let (l, r) = order.split_at_mut(count / 2);
        let kids = if count > SPLIT { rayon::join(|| self.tree(l), || self.tree(r)) } else { (self.tree(l), self.tree(r)) };
        Branch { bounds, count, tris: &[], kids: Some(Box::new(kids)) }
    }

    fn within(&self, n: &Branch, inside: f64, out: &mut Vec<Crossed>) {
        let Some(kids) = &n.kids else {
            for (k, &a) in n.tris.iter().enumerate() {
                self.pairs(a, &n.tris[k + 1..], inside, out);
            }
            return;
        };
        let (l, r) = (&kids.0, &kids.1);
        if n.count > SPLIT {
            let (mut x, mut y) = (Vec::new(), Vec::new());
            rayon::join(|| self.within(l, inside, out), || rayon::join(|| self.within(r, inside, &mut x), || self.between(l, r, inside, &mut y)));
            out.append(&mut x);
            out.append(&mut y);
        } else {
            self.within(l, inside, out);
            self.within(r, inside, out);
            self.between(l, r, inside, out);
        }
    }

    fn between(&self, a: &Branch, b: &Branch, inside: f64, out: &mut Vec<Crossed>) {
        if apart(a.bounds, b.bounds) {
            return;
        }
        let (big, small) = if b.kids.is_none() || (a.kids.is_some() && a.count >= b.count) { (a, b) } else { (b, a) };
        let Some(kids) = &big.kids else {
            for &i in a.tris {
                self.pairs(i, b.tris, inside, out);
            }
            return;
        };
        if big.count > SPLIT {
            let mut x = Vec::new();
            rayon::join(|| self.between(&kids.0, small, inside, out), || self.between(&kids.1, small, inside, &mut x));
            out.append(&mut x);
        } else {
            self.between(&kids.0, small, inside, out);
            self.between(&kids.1, small, inside, out);
        }
    }

    fn pairs(&self, a: u32, others: &[u32], inside: f64, out: &mut Vec<Crossed>) {
        let mine = self.tris[a as usize].1;
        for &b in others {
            if !apart(mine, self.tris[b as usize].1) {
                // the sweep always holds the earlier one first
                let (a, b) = (a.min(b), a.max(b));
                if let Some(l) = self.line(&self.tris[a as usize].0, &self.tris[b as usize].0, inside) {
                    out.push((a, b, l));
                }
            }
        }
    }

    /// Does triangle `id` cross one in the tree? Two that are both in it are compared once.
    fn hit(&self, n: &Branch, id: u32, t: &[DVec3; 3], b: Boxed) -> bool {
        if apart(n.bounds, b) {
            return false;
        }
        if let Some(kids) = &n.kids {
            return self.hit(&kids.0, id, t, b) || self.hit(&kids.1, id, t, b);
        }
        n.tris.iter().any(|&o| {
            let other = &self.tris[o as usize];
            (o > id || id as usize >= self.tris.len()) && !apart(b, other.1) && self.line(t, &other.0, self.eps).is_some()
        })
    }

    fn first(&self) -> Option<DVec3> {
        let mut found = None;
        self.lines(self.eps, |l| {
            found = Some((l[0] + l[1]) * 0.5);
            false
        });
        found
    }
}

/// The line along which two triangles cross.
pub(crate) fn line(a: &[DVec3; 3], b: &[DVec3; 3], eps: f64, inside: f64) -> Option<[DVec3; 2]> {
    let mut line: Option<[DVec3; 2]> = None;
    for e in 0..3 {
        let f = (e + 1) % 3;
        for x in [pierces(a[e], a[f], b, eps, inside), pierces(b[e], b[f], a, eps, inside)].into_iter().flatten() {
            let l = line.get_or_insert([x, x]);
            if x.distance(l[0]) > l[1].distance(l[0]) {
                l[1] = x;
            }
        }
    }
    line
}

/// Does one of the first `new` triangles of `m` cross any other?
pub(crate) fn crosses(m: &MeshData, new: usize) -> bool {
    let bounds = box_of(m);
    let at = |t: &[u32; 3]| {
        let t = t.map(|i| DVec3::from_array(m.positions[i as usize].map(f64::from)));
        (t, (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2])))
    };
    let size = (bounds.1 - bounds.0).length();
    let s = Swept { tris: m.indices[..new].par_iter().map(at).collect(), axis: 0, eps: eps(bounds), size };
    let mut order: Vec<u32> = (0..new as u32).collect();
    let tree = s.tree(&mut order);
    m.indices.par_iter().enumerate().any(|(i, t)| {
        let (t, b) = at(t);
        s.hit(&tree, i as u32, &t, b)
    })
}

/// A few steps of what single precision holds at this size and distance.
fn eps((lo, hi): Boxed) -> f64 {
    ((hi - lo).length() * 4e-6).max(lo.abs().max(hi.abs()).max_element() * 8e-7)
}

/// A place where two triangles of `m` cross, unless it has more than `most` triangles.
pub fn crossing(m: &MeshData, most: usize) -> Option<DVec3> {
    if m.indices.len() > most {
        return None;
    }
    Swept::new(m, None).first()
}

/// How a step may change a shape.
pub enum Step {
    /// Only where the boxes of both solids overlap, and old surfaces stay in place.
    Cut,
    /// Everywhere, and surfaces move by up to this much.
    Moves(f64),
}

/// Where a step made its shape pass through itself more than its inputs already did: a crossing away
/// from all old ones, or clearly more of it. A shape that was folded before the step is held to this
/// just the same.
pub fn worse(out: &MeshData, inputs: &[&MeshData], step: Step) -> Option<DVec3> {
    let (whole, reach) = match step {
        Step::Cut => (false, 0.0),
        Step::Moves(d) => (true, d),
    };
    let s = Swept::new(out, zone(inputs, whole));
    s.first()?;
    let near = reach + s.size * 1e-3;
    let zone = zone(inputs, whole).map(|z| (z.0 - near, z.1 + near));
    let mut old: Vec<[DVec3; 2]> = Vec::new();
    for m in inputs {
        let s = Swept::new(m, zone);
        // faces that only graze each other are no excuse
        if s.first().is_none() {
            continue;
        }
        s.lines(-s.eps, |l| {
            old.push(l);
            true
        });
    }
    let off = |p: DVec3, l: &[DVec3; 2]| {
        let d = l[1] - l[0];
        let t = ((p - l[0]).dot(d) / d.length_squared().max(1e-300)).clamp(0.0, 1.0);
        p.distance(l[0] + d * t)
    };
    let (mut new, mut last, mut total) = (None, DVec3::ZERO, 0.0);
    s.lines(s.eps, |l| {
        last = (l[0] + l[1]) * 0.5;
        total += l[0].distance(l[1]);
        new = [last, l[0], l[1]].into_iter().find(|p| {
            zone.is_none_or(|z| !apart((*p, *p), z)) && !old.iter().any(|o| off(*p, o) <= near)
        });
        new.is_none()
    });
    let before: f64 = old.iter().map(|l| l[0].distance(l[1])).sum();
    new.or((whole && total > before * 1.1 + 4.0 * near).then_some(last))
}

/// Where the boxes of all inputs overlap.
fn zone(inputs: &[&MeshData], whole: bool) -> Option<Boxed> {
    (!whole).then(|| {
        inputs.iter().map(|m| box_of(m)).fold((DVec3::MIN, DVec3::MAX), |z, b| (z.0.max(b.0), z.1.min(b.1)))
    })
}

pub fn place(p: DVec3) -> String {
    format!("({:.4}, {:.4}, {:.4})", p.x, p.y, p.z)
}

enum Fold {
    InsideOut,
    Through(DVec3),
}

fn fold(m: &MeshData, most: usize) -> Option<Fold> {
    if m.closed && m.signed_volume() <= 0.0 {
        return Some(Fold::InsideOut);
    }
    crossing(m, most).map(Fold::Through)
}

/// Bends `base`. The bend itself splits faces that are too coarse to follow it
/// ([`crate::bend_split`]). A thin shape can still be pushed through itself by the little that is
/// left; then it is split finer. A bend that folds the shape however fine it is gets a warning.
/// `bend` takes how far a face may stray from the bent shape, and how many triangles are enough.
pub fn bend(
    base: MeshData,
    max_edge: Option<f64>,
    max_bend: Option<f64>,
    warnings: &mut Vec<String>,
    bend: impl Fn(MeshData, Option<f64>, Option<usize>) -> RezeResult<MeshData>,
) -> RezeResult<MeshData> {
    if base.indices.len() > LOOK || !base.closed || base.signed_volume() <= 0.0 {
        return bend(base, max_bend, None);
    }
    let before = base.clone();
    let out = bend(base, max_bend, None)?;
    let Some(found) = fold(&out, LOOK_BENT) else { return Ok(out) };
    if crossing(&before, LOOK).is_some() {
        return Ok(out);
    }
    // a longest edge given by hand is kept
    if max_edge.is_none() {
        let first = max_bend.filter(|b| *b > 0.0).unwrap_or_else(|| crate::bend_split::automatic(&before));
        let mut last = out.indices.len();
        for part in [4.0, 16.0, 64.0, 256.0] {
            // a quarter of the error takes about four times the triangles
            if last * 4 > 2 * LOOK_BENT {
                break;
            }
            let finer = bend(before.clone(), Some(first / part), Some(LOOK_BENT))?;
            last = finer.indices.len();
            if finer.indices.len() > LOOK_BENT {
                break;
            }
            if fold(&finer, LOOK_BENT).is_none() {
                return Ok(finer);
            }
        }
    }
    match found {
        Fold::InsideOut => Err(RezeError::geom(
            "this bend turns the shape inside out; bend it less, make it thicker, or give it more steps along its length",
        )),
        Fold::Through(p) => {
            warnings.push(format!(
                "BendWarning: this bend is so strong that the shape passes through itself near {}; bend it less or make it thinner across the bend",
                place(p)
            ));
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tree finds the very lines the sweep finds, in the same order.
    #[test]
    fn the_tree_and_the_sweep_agree() {
        let mut m = MeshData::default();
        let mut seed = 7u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32
        };
        for i in 0..3000u32 {
            let at = [next() * 4.0, next() * 2.0, next()];
            for _ in 0..3 {
                m.positions.push(at.map(|x| x + next() * 0.2));
            }
            m.indices.push([3 * i, 3 * i + 1, 3 * i + 2]);
        }
        let s = Swept::new(&m, None);
        assert!(s.tris.len() < MANY);
        for inside in [s.eps, -s.eps] {
            let mut swept = Vec::new();
            s.lines(inside, |l| {
                swept.push(l);
                true
            });
            assert!(swept.len() > 100, "{}", swept.len());
            assert_eq!(s.all(inside), swept);
        }
    }
}
