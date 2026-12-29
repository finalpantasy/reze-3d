//! Closest point on a mesh.

use glam::DVec3;
use reze_types::MeshData;

struct Node {
    lo: DVec3,
    hi: DVec3,
    /// A leaf holds `count` triangles from `first`; otherwise children sit at `first` and `first+1`.
    first: u32,
    count: u32,
}

pub(super) struct Hit {
    pub far: f64,
    pub at: DVec3,
    pub tri: usize,
}

pub(super) struct Nearest {
    nodes: Vec<Node>,
    order: Vec<u32>,
    pub tris: Vec<[DVec3; 3]>,
}

const LEAF_SIZE: usize = 4;

// Halve to the last complete level where each group still has at least four
// triangles (or just the root). Group sizes differ by at most one, so each
// extra triangle triggers one split until all groups have split exactly once.
fn node_count(count: usize) -> usize {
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

impl Nearest {
    pub fn new(tris: Vec<[DVec3; 3]>) -> Nearest {
        let mut n = Nearest { nodes: Vec::new(), order: (0..tris.len() as u32).collect(), tris };
        // A zero count denotes a branch, so an empty mesh cannot have a root.
        if n.tris.is_empty() {
            return n;
        }
        n.nodes.reserve_exact(node_count(n.tris.len()));
        let mids: Vec<[i64; 3]> = if n.tris.len() <= LEAF_SIZE {
            Vec::new()
        } else {
            n.tris.iter().map(|t| ((t[0] + t[1] + t[2]) / 3.0).to_array().map(sort_key)).collect()
        };
        n.nodes.push(Node { lo: DVec3::ZERO, hi: DVec3::ZERO, first: 0, count: n.tris.len() as u32 });
        let mut todo = smallvec::SmallVec::<[usize; 32]>::new();
        todo.push(0);
        while let Some(i) = todo.pop() {
            let (first, count) = (n.nodes[i].first as usize, n.nodes[i].count as usize);
            let mine = &mut n.order[first..first + count];
            let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
            for t in mine.iter() {
                for p in n.tris[*t as usize] {
                    lo = lo.min(p);
                    hi = hi.max(p);
                }
            }
            n.nodes[i].lo = lo;
            n.nodes[i].hi = hi;
            if count <= LEAF_SIZE {
                continue;
            }
            let d = hi - lo;
            let axis = if d.x >= d.y && d.x >= d.z { 0 } else if d.y >= d.z { 1 } else { 2 };
            let half = count / 2;
            mine.select_nth_unstable_by(half, |a, b| {
                mids[*a as usize][axis].cmp(&mids[*b as usize][axis]).then(a.cmp(b))
            });
            let at = n.nodes.len();
            for (f, c) in [(first, half), (first + half, count - half)] {
                n.nodes.push(Node { lo, hi, first: f as u32, count: c as u32 });
            }
            n.nodes[i].first = at as u32;
            n.nodes[i].count = 0;
            todo.extend([at, at + 1]);
        }
        n
    }

    pub fn of(m: &MeshData) -> Nearest {
        let p = |i: u32| DVec3::from_array(m.positions[i as usize].map(f64::from));
        Nearest::new(m.indices.iter().map(|t| t.map(p)).collect())
    }

    /// The closest point no farther than `within`.
    pub fn find(&self, p: DVec3, within: f64) -> Option<Hit> {
        let root = self.nodes.first()?;
        let mut far2 = within * within;
        if root.gap2(p) > far2 {
            return None;
        }
        let mut best = None;
        self.visit(root, p, &mut far2, &mut best);
        if let Some(b) = &mut best {
            b.far = far2.sqrt();
        }
        best
    }

    // Each split halves a u32 triangle count, so recursion is at most 31 levels deep.
    fn visit(&self, n: &Node, p: DVec3, far2: &mut f64, best: &mut Option<Hit>) {
        if n.count == 0 {
            let a = &self.nodes[n.first as usize];
            let b = &self.nodes[n.first as usize + 1];
            let (da, db) = (a.gap2(p), b.gap2(p));
            // Visit the right child first on ties, so seams keep the same winning triangle.
            let (near, dn, far, df) = if da < db { (a, da, b, db) } else { (b, db, a, da) };
            if dn <= *far2 {
                self.visit(near, p, far2, best);
                if df <= *far2 {
                    self.visit(far, p, far2, best);
                }
            }
            return;
        }
        for t in &self.order[n.first as usize..(n.first + n.count) as usize] {
            let at = on_triangle(p, &self.tris[*t as usize]).0;
            let d2 = at.distance_squared(p);
            if d2 < *far2 || (best.is_none() && d2 <= *far2) {
                *far2 = d2;
                *best = Some(Hit { far: 0.0, at, tri: *t as usize });
            }
        }
    }
}

impl Node {
    fn gap2(&self, p: DVec3) -> f64 {
        p.clamp(self.lo, self.hi).distance_squared(p)
    }
}

/// A body to lay things on.
pub(crate) struct Ground<'a> {
    mesh: &'a MeshData,
    tree: Nearest,
}

impl<'a> Ground<'a> {
    pub fn new(mesh: &'a MeshData) -> Ground<'a> {
        Ground { tree: Nearest::of(mesh), mesh }
    }
    /// The closest point of the surface and the way it faces there, smoothly shaded.
    pub fn at(&self, p: DVec3) -> Option<(DVec3, DVec3)> {
        let hit = self.tree.find(p, f64::INFINITY)?;
        let t = &self.tree.tris[hit.tri];
        let face = (t[1] - t[0]).cross(t[2] - t[0]).normalize_or(DVec3::Y);
        let w = on_triangle(hit.at, t).1;
        let n = self.mesh.indices[hit.tri]
            .map(|i| self.mesh.normals.get(i as usize).map_or(face, |n| DVec3::from_array(n.map(f64::from))));
        let up = (n[0] * w.x + n[1] * w.y + n[2] * w.z).normalize_or(face);
        Some((hit.at, up))
    }
}

/// Closest point on a triangle and its shares of the three corners.
fn on_triangle(p: DVec3, t: &[DVec3; 3]) -> (DVec3, DVec3) {
    let [a, b, c] = *t;
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    let out = |s: DVec3| (a * s.x + b * s.y + c * s.z, s);
    if d1 <= 0.0 && d2 <= 0.0 {
        return out(DVec3::X);
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return out(DVec3::Y);
    }
    let vc = d1 * d4 - d3 * d2;
    // When A and B coincide, skip this zero-length edge and project onto AC.
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 && d1 > d3 {
        let v = d1 / (d1 - d3).max(1e-300);
        return out(DVec3::new(1.0 - v, v, 0.0));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return out(DVec3::Z);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6).max(1e-300);
        return out(DVec3::new(1.0 - w, 0.0, w));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6)).max(1e-300);
        return out(DVec3::new(0.0, 1.0 - w, w));
    }
    // On a line the area tests above can round to three small positive
    // numbers. There is no face interior. Use the longest edge instead.
    if ab.cross(ac) == DVec3::ZERO {
        let (ab2, ac2, bc2) = (ab.length_squared(), ac.length_squared(), b.distance_squared(c));
        let (i, j) = if ab2 >= ac2 && ab2 >= bc2 { (0, 1) } else if ac2 >= bc2 { (0, 2) } else { (1, 2) };
        let edge = t[j] - t[i];
        // The all-coincident case already returned at the first corner.
        let f = ((p - t[i]).dot(edge) / edge.length_squared()).clamp(0.0, 1.0);
        let mut weights = DVec3::ZERO;
        weights[i] = 1.0 - f;
        weights[j] = f;
        return out(weights);
    }
    let k = 1.0 / (va + vb + vc).max(1e-300);
    out(DVec3::new(1.0 - (vb + vc) * k, vb * k, vc * k))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservation_matches_even_and_uneven_splits() {
        for n in (1..=160).chain([255, 256, 257, 319, 320, 321, 1025, 8193]) {
            let tree = Nearest::new(vec![[DVec3::ZERO, DVec3::X, DVec3::Z]; n]);
            assert_eq!(tree.nodes.len(), node_count(n), "{n} triangles");
        }
    }

    #[test]
    fn centroid_keys_follow_total_order_including_signed_zero() {
        let values = [f64::NEG_INFINITY, -3.0, -0.25, -0.0, 0.0, 0.25, 3.0, f64::INFINITY, f64::NAN];
        for a in values {
            for b in values {
                assert_eq!(sort_key(a).cmp(&sort_key(b)), a.total_cmp(&b));
            }
        }
    }

    #[test]
    fn distance_limit_includes_contact_and_ties_keep_the_first_hit() {
        let face = [DVec3::ZERO, DVec3::X, DVec3::Z];
        let leaf = Nearest::new(vec![face; 4]);
        assert_eq!(leaf.find(DVec3::ZERO, 0.0).unwrap().tri, 0);
        let branch = Nearest::new(vec![face; 5]);
        // Equal box distances visit the right child first, starting at the median.
        assert_eq!(branch.find(DVec3::Y, 1.0).unwrap().tri, 2);
        assert!(branch.find(DVec3::Y, 0.999).is_none());
    }

    #[test]
    fn nearer_box_can_have_the_more_distant_surface() {
        let left = [-4.0 * DVec3::X, 4.0 * DVec3::Y, DVec3::new(-4.0, 4.0, 0.0)];
        let right = [DVec3::X, DVec3::X + DVec3::Y, DVec3::X + DVec3::Z];
        let tree = Nearest::new(vec![left, left, left, right, right, right]);
        for radius in [1.0, f64::INFINITY] {
            let hit = tree.find(DVec3::ZERO, radius).unwrap();
            assert_eq!(hit.at, DVec3::X);
            assert_eq!(hit.far, 1.0);
        }
    }

    #[test]
    fn collinear_corners_project_to_the_segment_in_any_order() {
        // Rounding can make all three face-area tests positive for this point.
        let (a, b, c) = (DVec3::ZERO, DVec3::new(1.0, 1.0, 0.0), DVec3::new(3.0, 3.0, 0.0));
        let p = DVec3::new(0.1, 0.8, 0.0);
        for t in [[a, b, c], [a, c, b], [b, a, c], [b, c, a], [c, a, b], [c, b, a]] {
            let hit = Nearest::new(vec![t]).find(p, 0.5).unwrap();
            assert!(hit.at.distance(DVec3::new(0.45, 0.45, 0.0)) < 1e-14);
        }
    }

    #[test]
    fn a_thin_face_with_area_still_has_an_interior() {
        let t = [DVec3::ZERO, DVec3::X, DVec3::Z * 1e-8];
        let p = DVec3::new(0.25, 1.0, 2.5e-9);
        let (_, weights) = on_triangle(p, &t);
        assert!(weights.distance(DVec3::new(0.5, 0.25, 0.25)) < 1e-14);
    }
}
