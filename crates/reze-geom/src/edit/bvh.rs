//! Box tree over triangles: rays, inside tests and nearest triangle.

use glam::DVec3;

pub struct Tree {
    tris: Vec<[DVec3; 3]>,
    ids: Vec<u32>,
    nodes: Vec<Node>,
}

struct Node {
    lo: DVec3,
    hi: DVec3,
    /// Leaf: first and end in `ids`. Branch: first of two adjacent children, and 0.
    a: u32,
    b: u32,
}

impl Node {
    fn crosses(&self, o: DVec3, inv: DVec3) -> bool {
        let (a, b) = ((self.lo - o) * inv, (self.hi - o) * inv);
        let (near, far) = (a.min(b).max_element(), a.max(b).min_element());
        far >= 0.0 && near <= far * (1.0 + 1e-12) + 1e-12
    }

    // For an axis-aligned ray only the two fixed coordinates need slab tests.
    fn along<const K: usize, const A: usize, const B: usize>(&self, o: DVec3, d: DVec3) -> bool {
        let inside = |k: usize| self.lo[k] <= o[k] && o[k] <= self.hi[k];
        inside(A) && inside(B) && if d[K] < 0.0 { self.lo[K] <= o[K] } else { o[K] <= self.hi[K] }
    }

    fn crosses_parallel(&self, o: DVec3, d: DVec3) -> bool {
        // A ray parallel to a slab can lie exactly on either boundary.
        // Multiplying zero by an infinite reciprocal would lose that hit.
        let (mut near, mut far) = (f64::NEG_INFINITY, f64::INFINITY);
        for k in 0..3 {
            if d[k] == 0.0 {
                if o[k] < self.lo[k] || o[k] > self.hi[k] {
                    return false;
                }
            } else {
                let a = (self.lo[k] - o[k]) / d[k];
                let b = (self.hi[k] - o[k]) / d[k];
                near = near.max(a.min(b));
                far = far.min(a.max(b));
            }
        }
        far >= 0.0 && near <= far * (1.0 + 1e-12) + 1e-12
    }
}

/// Uneven directions, so rays rarely graze an edge of something modeled square.
const RAYS: [DVec3; 3] = [
    DVec3::new(0.5377, 0.2113, 0.8162),
    DVec3::new(-0.7431, 0.6128, 0.2687),
    DVec3::new(0.1719, -0.8344, -0.5237),
];

const LEAF_SIZE: usize = 4;

// Halve to the last complete level where each group still has at least four
// triangles (or just the root). Group sizes differ by at most one, so each
// extra triangle triggers one split until all groups have split exactly once.
fn node_count(count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let groups = 1usize << (count / LEAF_SIZE).max(1).ilog2();
    let splits = count.saturating_sub(LEAF_SIZE * groups).min(groups);
    2 * (groups + splits) - 1
}

// Cache the ordering used by f64::total_cmp once per coordinate. Negative
// numbers sort in reverse magnitude order, with -0 just before +0.
fn sort_key(x: f64) -> i64 {
    let bits = x.to_bits() as i64;
    if bits < 0 { bits ^ i64::MAX } else { bits }
}

impl Tree {
    pub fn new(tris: Vec<[DVec3; 3]>) -> Tree {
        let count = tris.len();
        let mut t = Tree {
            ids: (0..count as u32).collect(),
            nodes: Vec::with_capacity(node_count(count)),
            tris,
        };
        if count != 0 {
            t.nodes.push(Node { lo: DVec3::ZERO, hi: DVec3::ZERO, a: 0, b: count as u32 });
            let mut keys = if count > LEAF_SIZE { vec![0; count] } else { Vec::new() };
            t.build(0, &mut keys);
        }
        t
    }

    fn build(&mut self, me: usize, keys: &mut [i64]) {
        let (from, to) = (self.nodes[me].a as usize, self.nodes[me].b as usize);
        let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for &i in &self.ids[from..to] {
            for p in self.tris[i as usize] {
                (lo, hi) = (lo.min(p), hi.max(p));
            }
        }
        self.nodes[me].lo = lo;
        self.nodes[me].hi = hi;
        if to - from <= LEAF_SIZE {
            return;
        }
        let d = hi - lo;
        let k = if d.x >= d.y && d.x >= d.z { 0 } else if d.y >= d.z { 1 } else { 2 };
        let mid = (from + to) / 2;
        // Compute the split coordinate once per triangle, reusing the same
        // scratch space in both children. Keep total order and ID tie breaks.
        for &i in &self.ids[from..to] {
            keys[i as usize] = sort_key(self.tris[i as usize].iter().map(|p| p[k]).sum());
        }
        self.ids[from..to].select_nth_unstable_by(mid - from, |&a, &b| {
            keys[a as usize].cmp(&keys[b as usize]).then(a.cmp(&b))
        });
        let left = self.nodes.len();
        self.nodes.push(Node { lo, hi, a: from as u32, b: mid as u32 });
        self.nodes.push(Node { lo, hi, a: mid as u32, b: to as u32 });
        self.nodes[me].a = left as u32;
        self.nodes[me].b = 0;
        self.build(left, keys);
        self.build(left + 1, keys);
    }

    /// Calls `hit(distance, triangle, leaving)` for every triangle on the ray.
    pub fn ray(&self, o: DVec3, d: DVec3, mut hit: impl FnMut(f64, u32, bool)) {
        if self.nodes.is_empty() {
            return;
        }
        let mut leaf = |n: &Node| {
            for &id in &self.ids[n.a as usize..n.b as usize] {
                let [p, q, r] = self.tris[id as usize];
                let (e, f) = (q - p, r - p);
                let h = d.cross(f);
                let det = e.dot(h);
                if det.abs() < 1e-18 {
                    continue;
                }
                let s = o - p;
                let u = s.dot(h) / det;
                if !(0.0..=1.0).contains(&u) {
                    continue;
                }
                let k = s.cross(e);
                let v = d.dot(k) / det;
                if !(v >= 0.0 && u + v <= 1.0) {
                    continue;
                }
                let t = f.dot(k) / det;
                if t > 0.0 {
                    // the normal points along the ray where the ray leaves
                    hit(t, id, det < 0.0);
                }
            }
        };
        // Choose the box test once per ray. Most depth probes have finite
        // reciprocals, while extrusion rays often follow a single axis.
        let inv = d.recip();
        if inv.is_finite() {
            self.cast(0, &|n| n.crosses(o, inv), &mut leaf);
        } else if d.x == 0.0 && d.z == 0.0 {
            self.cast(0, &|n| n.along::<1, 0, 2>(o, d), &mut leaf);
        } else if d.x == 0.0 && d.y == 0.0 {
            self.cast(0, &|n| n.along::<2, 0, 1>(o, d), &mut leaf);
        } else if d.y == 0.0 && d.z == 0.0 {
            self.cast(0, &|n| n.along::<0, 1, 2>(o, d), &mut leaf);
        } else {
            self.cast(0, &|n| n.crosses_parallel(o, d), &mut leaf);
        }
    }

    // Each split halves a u32 count. The deepest path has at most 31 nodes.
    fn cast(&self, i: u32, crosses: &impl Fn(&Node) -> bool, leaf: &mut impl FnMut(&Node)) {
        let n = &self.nodes[i as usize];
        if crosses(n) {
            if n.b == 0 {
                // Keep right-before-left callback order from the original stack.
                self.cast(n.a + 1, crosses, leaf);
                self.cast(n.a, crosses, leaf);
            } else {
                leaf(n);
            }
        }
    }

    /// How many bodies are around `p`, by majority of three rays that start on the `away` side.
    pub fn depth(&self, p: DVec3, away: DVec3) -> i32 {
        let count = |d: DVec3| {
            let d = if d.dot(away) < 0.0 { -d } else { d };
            let mut c = 0;
            self.ray(p, d, |_, _, out| c += if out { 1 } else { -1 });
            c
        };
        // Two equal votes already determine the median.
        let (a, b) = (count(RAYS[0]), count(RAYS[1]));
        if a == b {
            return a;
        }
        count(RAYS[2]).clamp(a.min(b), a.max(b))
    }

    /// Nearest triangle; `cost` adds a nonnegative amount to its squared distance.
    pub fn nearest(&self, p: DVec3, cost: impl Fn(u32) -> f64) -> Option<(f64, u32)> {
        let mut best = None;
        if let Some(root) = self.nodes.first() {
            self.visit(root, p, &cost, &mut best);
        }
        best
    }

    // As in build, median splits limit the recursion to 31 levels.
    fn visit(&self, n: &Node, p: DVec3, cost: &impl Fn(u32) -> f64, best: &mut Option<(f64, u32)>) {
        if n.b == 0 {
            let gap = |n: &Node| (p - p.clamp(n.lo, n.hi)).length_squared();
            let (l, r) = (&self.nodes[n.a as usize], &self.nodes[n.a as usize + 1]);
            let (gl, gr) = (gap(l), gap(r));
            let (near, dn, far, df) = if gl <= gr { (l, gl, r, gr) } else { (r, gr, l, gl) };
            if best.is_some_and(|b| dn > b.0) {
                return;
            }
            self.visit(near, p, cost, best);
            // Include equal bounds: a lower ID can still win a tie.
            if best.is_some_and(|b| df > b.0) {
                return;
            }
            self.visit(far, p, cost, best);
            return;
        }
        for &id in &self.ids[n.a as usize..n.b as usize] {
            let d = (closest(p, self.tris[id as usize]) - p).length_squared() + cost(id);
            if best.is_none_or(|b| d < b.0 || d == b.0 && id < b.1) {
                *best = Some((d, id));
            }
        }
    }
}

/// Closest point of a triangle, by the region of the triangle `p` lies over.
fn closest(p: DVec3, [a, b, c]: [DVec3; 3]) -> DVec3 {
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
    // If A and B coincide, skip the collapsed edge and project onto AC.
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 && d1 > d3 {
        return a + ab * (d1 / (d1 - d3).max(1e-300));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6).max(1e-300));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)).max(1e-300));
    }
    // Roundoff can put a point in all three positive half-spaces of a
    // collinear triangle. Its closest point lies on the longest edge.
    if ab.cross(ac) == DVec3::ZERO {
        let (ab2, ac2, bc2) = (ab.length_squared(), ac.length_squared(), b.distance_squared(c));
        let (start, edge) = if ab2 >= ac2 && ab2 >= bc2 {
            (a, ab)
        } else if ac2 >= bc2 {
            (a, ac)
        } else {
            (b, c - b)
        };
        let t = (p - start).dot(edge) / edge.length_squared();
        return start + edge * t.clamp(0.0, 1.0);
    }
    let s = 1.0 / (va + vb + vc);
    a + ab * (vb * s) + ac * (vc * s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_rays_include_both_boundaries_for_either_signed_zero() {
        let axes = [DVec3::X, DVec3::Y, DVec3::Z];
        for i in 0..3 {
            let (u, v) = (axes[(i + 1) % 3], axes[(i + 2) % 3]);
            let tree = Tree::new(vec![[DVec3::ZERO, u, v]]);
            for mut d in [DVec3::ZERO, DVec3::splat(-0.0)] {
                for sign in [-1.0, 1.0] {
                    d[i] = sign;
                    for p in [DVec3::ZERO, u, v, u * 0.5, v * 0.5, (u + v) * 0.5] {
                        let mut hits = Vec::new();
                        tree.ray(p - d, d, |t, id, out| hits.push((t, id, out)));
                        assert_eq!(hits, [(1.0, 0, sign > 0.0)], "origin {:?}, direction {d:?}", p - d);
                    }
                    for o in [-d - u, -d + v * 2.0, d, u * 0.5] {
                        tree.ray(o, d, |_, _, _| panic!("spurious hit from {o:?}"));
                    }
                }
            }
        }
    }

    #[test]
    fn one_parallel_slab_and_an_overflowing_reciprocal_include_the_edge() {
        let tree = Tree::new(vec![[DVec3::ZERO, DVec3::X, DVec3::Y]]);
        for x in [0.0, -0.0, f64::from_bits(1)] {
            let d = DVec3::new(x, 0.25, 1.0);
            let mut hits = Vec::new();
            tree.ray(-DVec3::Z, d, |t, id, out| hits.push((t, id, out)));
            assert_eq!(hits, [(1.0, 0, true)]);
            tree.ray(-DVec3::Z - DVec3::X, d, |_, _, _| panic!("outside the slab"));
        }
    }

    #[test]
    fn depth_keeps_the_median_if_the_first_two_rays_disagree() {
        // A small patch perpendicular to each selected direction, away from the others.
        let patch = |n: DVec3| {
            let u = n.cross(DVec3::Y) * 0.05;
            let v = n.cross(u);
            [n + u, n + v, n - u - v]
        };
        for (votes, median) in [([3, 1, 2], 2), ([1, 3, 0], 1), ([0, 1, 3], 1)] {
            let mut tris = Vec::new();
            for (n, count) in RAYS.into_iter().zip(votes) {
                tris.extend(std::iter::repeat_n(patch(n), count));
            }
            assert_eq!(Tree::new(tris).depth(DVec3::ZERO, DVec3::ZERO), median);
        }
    }

    #[test]
    fn reservation_matches_the_number_of_nodes_at_split_boundaries() {
        let t = [DVec3::ZERO, DVec3::X, DVec3::Y];
        for count in (0..=81).chain([127, 128, 129, 159, 160, 161, 1025]) {
            let tree = Tree::new(vec![t; count]);
            assert_eq!(node_count(count), tree.nodes.len(), "{count} triangles");
        }
    }

    #[test]
    fn split_keys_follow_total_order_including_signed_zero() {
        let coords = [f64::NEG_INFINITY, -2.0, -0.5, -0.0, 0.0, 0.5, 2.0, f64::INFINITY, f64::NAN];
        for x in coords {
            for y in coords {
                assert_eq!(sort_key(x).cmp(&sort_key(y)), x.total_cmp(&y));
            }
        }
    }

    #[test]
    fn crossed_faces_keep_their_winding_and_distance() {
        let [a, b, c] = [DVec3::ZERO, DVec3::X, DVec3::Y];
        let mut tree = Vec::new();
        for z in 1..=17 {
            let up = DVec3::Z * z as f64;
            tree.push(if z % 2 == 1 { [a + up, b + up, c + up] } else { [a + up, c + up, b + up] });
        }
        let mut hits = Vec::new();
        Tree::new(tree).ray(a, DVec3::Z, |t, id, out| hits.push((id, t, out)));
        hits.sort_by_key(|h| h.0);
        assert_eq!(hits.len(), 17);
        for (i, h) in hits.into_iter().enumerate() {
            assert_eq!(h, (i as u32, (i + 1) as f64, i % 2 == 0));
        }
    }

    #[test]
    fn nearest_respects_cost_and_ties_across_subtrees() {
        let t = [DVec3::ZERO, DVec3::X, DVec3::Y];
        let mut tris = vec![t; 8];
        tris[0] = t.map(|p| p + DVec3::Z);
        let tree = Tree::new(tris);
        let p = (DVec3::X + DVec3::Y) * 0.25;
        assert_eq!(tree.nearest(p, |_| 0.0), Some((0.0, 1)));
        assert_eq!(tree.nearest(p, |id| if id == 0 { 0.0 } else { 1.0 }), Some((1.0, 0)));
        assert_eq!(tree.nearest(p, |id| if id == 7 { 0.0 } else { 2.0 }), Some((0.0, 7)));
    }

    #[test]
    fn a_thin_face_still_has_an_interior() {
        let c = DVec3::Y * 1e-10;
        let p = (DVec3::X + c) * 0.25;
        let q = closest(p + DVec3::Z, [DVec3::ZERO, DVec3::X, c]);
        assert!(p.distance(q) < 1e-16);
    }

    #[test]
    fn empty_and_nested_bodies_count_winding() {
        let o = DVec3::ZERO;
        let (x, y, z) = (DVec3::X, DVec3::Y, DVec3::Z);
        let empty = Tree::new(vec![]);
        assert_eq!(empty.depth(o, y), 0);
        assert_eq!(empty.nearest(o, |_| unreachable!()), None);
        let tet = [[x, y, z], [o, y, x], [o, x, z], [o, z, y]];
        let mut tris = tet.to_vec();
        tris.extend(tet.map(|t| t.map(|p| p * 2.0)));
        let tree = Tree::new(tris);
        for away in [o, y, -x] {
            assert_eq!(tree.depth(DVec3::splat(0.125), away), 2);
            assert_eq!(tree.depth(DVec3::splat(0.5), away), 1);
            assert_eq!(tree.depth(DVec3::ONE, away), 0);
        }
    }
}
