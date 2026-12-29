//! All visibility rays at a texel share the same origin and distance limit.
//! Walk the upper tree once, keeping the original leaf bounds and order.

use super::{DVec3, Node, Pending, Tree, intersect, overlaps};

const CAPACITY: usize = 64;
// Overlapping parents can all pass the distance test while every leaf
// fails it. Bound that work too, even when no storage is used.
const MAX_VISITS: usize = 512;
const EMPTY: Node = Node { lo: DVec3::ZERO, hi: DVec3::ZERO, first: 0, count: 0 };

impl Tree {
    fn nearby<'a>(&self, o: DVec3, far: f64, out: &'a mut [Node]) -> Option<&'a [Node]> {
        if self.nodes.is_empty() || !self.finite || !o.is_finite() || !far.is_finite() || far < 0.0 {
            return None;
        }
        let radius = far.max(1e-9);
        let mut len = 0;
        let mut stack = Pending::root();
        let mut remaining = MAX_VISITS;
        while let Some(i) = stack.pop() {
            remaining = remaining.checked_sub(1)?;
            let n = &self.nodes[i as usize];
            let (lo, hi) = (n.lo - o, n.hi - o);
            // When |inv| >= 1, a coordinate farther away than this either
            // enters beyond far or leaves before zero minus the slab tolerance.
            if lo.max(-hi).max_element() > radius {
                continue;
            }
            if n.count == 0 {
                stack.branch(i + 1, n.first);
            } else {
                *out.get_mut(len)? = Node { lo, hi, first: n.first, count: n.count };
                len += 1;
            }
        }
        Some(&out[..len])
    }

    #[inline]
    fn blocked_nearby(&self, nodes: &[Node], o: DVec3, d: DVec3, far: f64) -> bool {
        let inv = d.recip();
        if !inv.is_finite() || inv.abs().min_element() < 1.0 {
            return self.blocked(o, d, far);
        }
        // With finite inputs and finite nonzero reciprocals, the rounded slab
        // intervals of all ancestors contain the leaf interval on each axis.
        // The leaf slab itself still matters at grazing triangle edges.
        for n in nodes {
            if overlaps(n.lo, n.hi, inv, far) {
                let tris = &self.tris[n.first as usize..(n.first + n.count) as usize];
                if tris.iter().any(|t| intersect(t, o, d, far).is_some()) {
                    return true;
                }
            }
        }
        false
    }

    pub(crate) fn count_blocked(
        &self, o: DVec3, far: f64, dirs: impl ExactSizeIterator<Item = DVec3>,
    ) -> u32 {
        if dirs.len() == 40 {
            let mut nodes = [EMPTY; CAPACITY];
            if let Some(leaves) = self.nearby(o, far, &mut nodes) {
                return dirs.filter(|&d| self.blocked_nearby(leaves, o, d, far)).count() as u32;
            }
        }
        dirs.filter(|&d| self.blocked(o, d, far)).count() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_work_even_when_only_the_parents_are_nearby() {
        // All centroids tie on the widest axis Z. Alternating groups of
        // four are outside reach, but every parent spans the origin in Y.
        let tree = Tree::new((0..2048).map(|i| {
            let y = if i / 4 % 2 == 0 { -1.0 } else { 1.0 };
            [DVec3::new(0.25, y, -2.0), DVec3::new(0.25, y, 2.0),
             DVec3::new(0.25, y + 0.1, 0.0)]
        }).collect());
        assert_eq!(tree.nodes.len(), 1023);
        let o = DVec3::ZERO;
        assert!(tree.nearby(o, 0.5, &mut [EMPTY; CAPACITY]).is_none());
        let d = DVec3::new(-0.75, 0.125, 0.125);
        assert!(!tree.blocked(o, d, 0.5));
        assert_eq!(tree.count_blocked(o, 0.5, std::iter::repeat_n(d, 40)), 0);
    }

    #[test]
    fn skipping_the_parent_preserves_each_ray_including_overflowing_slabs() {
        let big = f64::MAX * 0.75;
        let mut tris = Vec::new();
        for x in [big, -big] {
            let v = DVec3::X * x;
            tris.extend([[v, v + DVec3::Y, v + DVec3::Z]; 4]);
        }
        let tree = Tree::new(tris);
        let o = DVec3::new(big, 0.25, 0.25);
        let mut nodes = [EMPTY; CAPACITY];
        let leaves = tree.nearby(o, 1.0, &mut nodes).unwrap();
        assert_eq!(leaves.len(), 1);
        for sign in [-1.0, 1.0] {
            let d = DVec3::new(sign, 0.1, 0.1);
            assert!(tree.blocked(o, d, 1.0));
            assert!(tree.blocked_nearby(leaves, o, d, 1.0));
        }
    }
}
