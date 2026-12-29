use crate::{count_welded_open_edges, SceneData, SceneStore};
use glam::{DMat4, DQuat, DVec3};
use reze_ops::SceneSnapshot;
use reze_protocol::{AnchorKind, DiffReport, QuerySpace};
use rayon::prelude::*;
use reze_types::units::normalize_f64;
use reze_types::{
    ClipDef, ClipInterpolation, ClipPath, ClipTrack, ErrorCode, NodeDef, RezeError, RezeResult,
    ScalarInput, SkeletonDef,
};
use serde_json::json;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap};
use std::fs;

#[path = "touch.rs"]
pub mod touch;

#[derive(Clone, Copy)]
struct WorldTri {
    v: [DVec3; 3],
    nrm: DVec3,
    node_idx: usize,
}

#[derive(Clone)]
struct BvhNode {
    min: DVec3,
    max: DVec3,
    left: usize,
    right: usize,
    tri_start: usize,
    tri_count: usize,
}

impl BvhNode {
    #[inline]
    fn is_leaf(&self) -> bool {
        self.tri_count > 0
    }
}

struct TriBvh {
    nodes: Vec<BvhNode>,
    tri_indices: Vec<usize>,
}

impl TriBvh {
    fn build(tris: &[WorldTri]) -> Self {
        let n = tris.len();
        let mut tri_indices: Vec<usize> = (0..n).collect();
        let mut tri_mins = Vec::with_capacity(n);
        let mut tri_maxs = Vec::with_capacity(n);
        let mut tri_centroids = Vec::with_capacity(n);
        for t in tris {
            let mn = t.v[0].min(t.v[1]).min(t.v[2]);
            let mx = t.v[0].max(t.v[1]).max(t.v[2]);
            tri_mins.push(mn);
            tri_maxs.push(mx);
            tri_centroids.push((t.v[0] + t.v[1] + t.v[2]) * (1.0 / 3.0));
        }
        let mut nodes = Vec::new();
        if n > 0 {
            Self::build_node(
                &mut nodes,
                &mut tri_indices,
                0,
                n,
                &tri_mins,
                &tri_maxs,
                &tri_centroids,
            );
        }
        Self { nodes, tri_indices }
    }

    fn build_node(
        nodes: &mut Vec<BvhNode>,
        tri_indices: &mut [usize],
        start: usize,
        end: usize,
        tri_mins: &[DVec3],
        tri_maxs: &[DVec3],
        tri_centroids: &[DVec3],
    ) -> usize {
        let mut bmin = DVec3::splat(f64::INFINITY);
        let mut bmax = DVec3::splat(f64::NEG_INFINITY);
        let mut cmin = DVec3::splat(f64::INFINITY);
        let mut cmax = DVec3::splat(f64::NEG_INFINITY);
        for &ti in &tri_indices[start..end] {
            bmin = bmin.min(tri_mins[ti]);
            bmax = bmax.max(tri_maxs[ti]);
            cmin = cmin.min(tri_centroids[ti]);
            cmax = cmax.max(tri_centroids[ti]);
        }
        let count = end - start;
        let idx = nodes.len();
        nodes.push(BvhNode {
            min: bmin,
            max: bmax,
            left: 0,
            right: 0,
            tri_start: start,
            tri_count: count,
        });
        if count <= 8 {
            return idx;
        }
        let extent = cmax - cmin;
        let axis = if extent.x >= extent.y && extent.x >= extent.z {
            0
        } else if extent.y >= extent.z {
            1
        } else {
            2
        };
        if extent[axis] <= 1e-12 {
            return idx;
        }
        let mid = start + count / 2;
        tri_indices[start..end].select_nth_unstable_by(count / 2, |&a, &b| {
            tri_centroids[a][axis]
                .partial_cmp(&tri_centroids[b][axis])
                .unwrap_or(Ordering::Equal)
        });
        let left = Self::build_node(nodes, tri_indices, start, mid, tri_mins, tri_maxs, tri_centroids);
        let right = Self::build_node(nodes, tri_indices, mid, end, tri_mins, tri_maxs, tri_centroids);
        nodes[idx].left = left;
        nodes[idx].right = right;
        nodes[idx].tri_count = 0;
        idx
    }
}

#[derive(Clone, Copy)]
struct HeapItem {
    dist_sq: f64,
    a_node: usize,
    b_node: usize,
}

impl PartialEq for HeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.dist_sq == other.dist_sq
    }
}
impl Eq for HeapItem {}
impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .dist_sq
            .partial_cmp(&self.dist_sq)
            .unwrap_or(Ordering::Equal)
    }
}

#[inline]
fn aabb_dist_sq(a_min: DVec3, a_max: DVec3, b_min: DVec3, b_max: DVec3) -> f64 {
    let mut d2 = 0.0;
    for i in 0..3 {
        if a_max[i] < b_min[i] {
            let d = b_min[i] - a_max[i];
            d2 += d * d;
        } else if b_max[i] < a_min[i] {
            let d = a_min[i] - b_max[i];
            d2 += d * d;
        }
    }
    d2
}

#[inline]
fn sat_axis_separates(
    axis: DVec3,
    a0: DVec3,
    a1: DVec3,
    a2: DVec3,
    b0: DVec3,
    b1: DVec3,
    b2: DVec3,
) -> bool {
    let len_sq = axis.length_squared();
    if len_sq < 1e-22 {
        return false;
    }
    let pa0 = a0.dot(axis);
    let pa1 = a1.dot(axis);
    let pa2 = a2.dot(axis);
    let min_a = pa0.min(pa1).min(pa2);
    let max_a = pa0.max(pa1).max(pa2);

    let pb0 = b0.dot(axis);
    let pb1 = b1.dot(axis);
    let pb2 = b2.dot(axis);
    let min_b = pb0.min(pb1).min(pb2);
    let max_b = pb0.max(pb1).max(pb2);

    // Tolerate flush 0.000 mm contact (up to 1e-6 m numerical tolerance) without false clash
    let eps = 1e-6 * len_sq.sqrt();
    max_a <= min_b + eps || max_b <= min_a + eps
}

fn tri_tri_intersect_sat(
    a0: DVec3,
    a1: DVec3,
    a2: DVec3,
    b0: DVec3,
    b1: DVec3,
    b2: DVec3,
) -> bool {
    let ea0 = a1 - a0;
    let ea1 = a2 - a1;
    let ea2 = a0 - a2;
    let eb0 = b1 - b0;
    let eb1 = b2 - b1;
    let eb2 = b0 - b2;

    let na = ea0.cross(a2 - a0);
    let nb = eb0.cross(b2 - b0);
    if sat_axis_separates(na, a0, a1, a2, b0, b1, b2)
        || sat_axis_separates(nb, a0, a1, a2, b0, b1, b2)
    {
        return false;
    }
    let ea = [ea0, ea1, ea2];
    let eb = [eb0, eb1, eb2];
    for &u in &ea {
        for &v in &eb {
            if sat_axis_separates(u.cross(v), a0, a1, a2, b0, b1, b2) {
                return false;
            }
        }
    }
    if na.cross(nb).length_squared() <= 1e-20 * na.length_squared() * nb.length_squared() {
        for &u in &ea {
            if sat_axis_separates(na.cross(u), a0, a1, a2, b0, b1, b2) {
                return false;
            }
        }
        for &v in &eb {
            if sat_axis_separates(nb.cross(v), a0, a1, a2, b0, b1, b2) {
                return false;
            }
        }
    }
    true
}

fn closest_point_on_tri(p: DVec3, a: DVec3, b: DVec3, c: DVec3) -> (f64, DVec3) {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;

    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return (ap.length_squared(), a);
    }

    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return (bp.length_squared(), b);
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        let q = a + ab * v;
        return ((p - q).length_squared(), q);
    }

    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return (cp.length_squared(), c);
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        let q = a + ac * w;
        return ((p - q).length_squared(), q);
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        let q = b + (c - b) * w;
        return ((p - q).length_squared(), q);
    }

    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    let q = a + ab * v + ac * w;
    ((p - q).length_squared(), q)
}

fn closest_seg_seg(p1: DVec3, q1: DVec3, p2: DVec3, q2: DVec3) -> (f64, DVec3, DVec3) {
    let d1 = q1 - p1;
    let d2 = q2 - p2;
    let r = p1 - p2;
    let a = d1.dot(d1);
    let e = d2.dot(d2);
    let f = d2.dot(r);

    let (s, t) = if a <= 1e-24 && e <= 1e-24 {
        (0.0, 0.0)
    } else if a <= 1e-24 {
        (0.0, (f / e).clamp(0.0, 1.0))
    } else {
        let c = d1.dot(r);
        if e <= 1e-24 {
            ((-c / a).clamp(0.0, 1.0), 0.0)
        } else {
            let b = d1.dot(d2);
            let denom = a * e - b * b;
            let mut s = if denom != 0.0 {
                ((b * f - c * e) / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut t = (b * s + f) / e;
            if t < 0.0 {
                t = 0.0;
                s = (-c / a).clamp(0.0, 1.0);
            } else if t > 1.0 {
                t = 1.0;
                s = ((b - c) / a).clamp(0.0, 1.0);
            }
            (s, t)
        }
    };

    let c1 = p1 + d1 * s;
    let c2 = p2 + d2 * t;
    ((c1 - c2).length_squared(), c1, c2)
}

fn tri_tri_dist_sq_closest(
    a0: DVec3,
    a1: DVec3,
    a2: DVec3,
    b0: DVec3,
    b1: DVec3,
    b2: DVec3,
) -> (f64, bool, DVec3, DVec3) {
    let min_a = a0.min(a1).min(a2);
    let max_a = a0.max(a1).max(a2);
    let min_b = b0.min(b1).min(b2);
    let max_b = b0.max(b1).max(b2);
    if aabb_dist_sq(min_a, max_a, min_b, max_b) <= 1e-12
        && tri_tri_intersect_sat(a0, a1, a2, b0, b1, b2)
    {
        let c = ((a0 + a1 + a2) + (b0 + b1 + b2)) * (1.0 / 6.0);
        return (0.0, true, c, c);
    }

    let mut best_d2 = f64::INFINITY;
    let mut best_a = a0;
    let mut best_b = b0;

    for p in [a0, a1, a2] {
        let (d2, qb) = closest_point_on_tri(p, b0, b1, b2);
        if d2 < best_d2 {
            best_d2 = d2;
            best_a = p;
            best_b = qb;
        }
    }
    for p in [b0, b1, b2] {
        let (d2, qa) = closest_point_on_tri(p, a0, a1, a2);
        if d2 < best_d2 {
            best_d2 = d2;
            best_a = qa;
            best_b = p;
        }
    }
    let ea = [(a0, a1), (a1, a2), (a2, a0)];
    let eb = [(b0, b1), (b1, b2), (b2, b0)];
    for &(pa, qa) in &ea {
        for &(pb, qb) in &eb {
            let (d2, ca, cb) = closest_seg_seg(pa, qa, pb, qb);
            if d2 < best_d2 {
                best_d2 = d2;
                best_a = ca;
                best_b = cb;
            }
        }
    }
    (best_d2, false, best_a, best_b)
}

fn bvh_pair_clearance(
    tris_a: &[WorldTri],
    bvh_a: &TriBvh,
    tris_b: &[WorldTri],
    bvh_b: &TriBvh,
) -> (f64, bool, DVec3, DVec3) {
    if bvh_a.nodes.is_empty() || bvh_b.nodes.is_empty() {
        return (f64::INFINITY, false, DVec3::ZERO, DVec3::ZERO);
    }
    let mut best_sq = f64::INFINITY;
    let mut best_a = DVec3::ZERO;
    let mut best_b = DVec3::ZERO;
    let mut heap = BinaryHeap::new();
    heap.push(HeapItem {
        dist_sq: aabb_dist_sq(
            bvh_a.nodes[0].min,
            bvh_a.nodes[0].max,
            bvh_b.nodes[0].min,
            bvh_b.nodes[0].max,
        ),
        a_node: 0,
        b_node: 0,
    });

    while let Some(item) = heap.pop() {
        if item.dist_sq >= best_sq {
            break;
        }
        let na = &bvh_a.nodes[item.a_node];
        let nb = &bvh_b.nodes[item.b_node];
        if na.is_leaf() && nb.is_leaf() {
            for &tai in &bvh_a.tri_indices[na.tri_start..na.tri_start + na.tri_count] {
                let ta = &tris_a[tai];
                let ta_min = ta.v[0].min(ta.v[1]).min(ta.v[2]);
                let ta_max = ta.v[0].max(ta.v[1]).max(ta.v[2]);
                for &tbi in &bvh_b.tri_indices[nb.tri_start..nb.tri_start + nb.tri_count] {
                    let tb = &tris_b[tbi];
                    let tb_min = tb.v[0].min(tb.v[1]).min(tb.v[2]);
                    let tb_max = tb.v[0].max(tb.v[1]).max(tb.v[2]);
                    if aabb_dist_sq(ta_min, ta_max, tb_min, tb_max) >= best_sq {
                        continue;
                    }
                    let (d2, hit, ca, cb) = tri_tri_dist_sq_closest(
                        ta.v[0], ta.v[1], ta.v[2], tb.v[0], tb.v[1], tb.v[2],
                    );
                    if hit {
                        return (0.0, true, ca, cb);
                    }
                    if d2 < best_sq {
                        best_sq = d2;
                        best_a = ca;
                        best_b = cb;
                    }
                }
            }
        } else {
            let split_a = !na.is_leaf()
                && (nb.is_leaf()
                    || (na.max - na.min).length_squared() >= (nb.max - nb.min).length_squared());
            if split_a {
                for child in [na.left, na.right] {
                    let nc = &bvh_a.nodes[child];
                    let d2 = aabb_dist_sq(nc.min, nc.max, nb.min, nb.max);
                    if d2 < best_sq {
                        heap.push(HeapItem {
                            dist_sq: d2,
                            a_node: child,
                            b_node: item.b_node,
                        });
                    }
                }
            } else {
                for child in [nb.left, nb.right] {
                    let nc = &bvh_b.nodes[child];
                    let d2 = aabb_dist_sq(na.min, na.max, nc.min, nc.max);
                    if d2 < best_sq {
                        heap.push(HeapItem {
                            dist_sq: d2,
                            a_node: item.a_node,
                            b_node: child,
                        });
                    }
                }
            }
        }
    }

    // Surfaces never cross, but one part can still sit wholly inside the other.
    if aabb_dist_sq(
        bvh_a.nodes[0].min,
        bvh_a.nodes[0].max,
        bvh_b.nodes[0].min,
        bvh_b.nodes[0].max,
    ) == 0.0
    {
        // Without contact each shell is wholly in or out, and its one buried point tells which.
        let far = [bvh_a, bvh_b].map(|b| b.nodes[0].min.abs().max(b.nodes[0].max.abs()).max_element());
        let touch = 1e-6 + 8.0 * f64::from(f32::EPSILON) * far[0].max(far[1]);
        let found = buried_point(tris_a, tris_b).or_else(|| buried_point(tris_b, tris_a)).or_else(|| {
            if best_sq > touch * touch {
                return None;
            }
            shared_point(tris_a, tris_b, bvh_b, touch).or_else(|| shared_point(tris_b, tris_a, bvh_a, touch))
        });
        if let Some(p) = found {
            return (0.0, true, p, p);
        }
    }

    (best_sq.sqrt(), false, best_a, best_b)
}

/// One vertex from each connected shell of `tris`.
fn shell_points(tris: &[WorldTri]) -> Vec<DVec3> {
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut ids: HashMap<[i64; 3], usize> = HashMap::with_capacity(tris.len());
    let mut points: Vec<DVec3> = Vec::new();
    let mut parent: Vec<usize> = Vec::new();
    for t in tris {
        let mut c = [0usize; 3];
        for (slot, v) in c.iter_mut().zip(t.v) {
            // 1 micrometer weld, so split normals and UV seams stay one shell.
            let key = [v.x, v.y, v.z].map(|x| (x * 1e6).round() as i64);
            *slot = *ids.entry(key).or_insert_with(|| {
                points.push(v);
                parent.push(parent.len());
                parent.len() - 1
            });
        }
        let r = root(&mut parent, c[0]);
        for k in [c[1], c[2]] {
            let q = root(&mut parent, k);
            parent[q] = r;
        }
    }
    (0..points.len())
        .filter(|&i| parent[i] == i)
        .map(|i| points[i])
        .collect()
}

/// A point of `inner` that lies inside the solid bounded by `outer`, if any.
/// Only valid when the two surfaces do not cross.
fn buried_point(inner: &[WorldTri], outer: &[WorldTri]) -> Option<DVec3> {
    let mut lo = DVec3::splat(f64::INFINITY);
    let mut hi = DVec3::splat(f64::NEG_INFINITY);
    for v in outer.iter().flat_map(|t| t.v) {
        lo = lo.min(v);
        hi = hi.max(v);
    }
    let eps = 1e-6;
    shell_points(inner).into_iter().find(|&p| {
        if p.cmple(lo + eps).any() || p.cmpge(hi - eps).any() {
            return false;
        }
        winding_inside(outer, p)
    })
}

/// Winding number from signed solid angles: about 1 inside, 0 outside.
fn winding_inside(outer: &[WorldTri], p: DVec3) -> bool {
    let part = |tris: &[WorldTri]| {
        let mut angle = 0.0;
        for t in tris {
            let [a, b, c] = t.v.map(|v| v - p);
            let (la, lb, lc) = (a.length(), b.length(), c.length());
            let den = la * lb * lc + a.dot(b) * lc + b.dot(c) * la + c.dot(a) * lb;
            angle += 2.0 * a.dot(b.cross(c)).atan2(den);
        }
        angle
    };
    // summed in order, so the answer is the same on any number of cores
    let angle: f64 = outer.par_chunks(4096).map(part).collect::<Vec<_>>().iter().sum();
    (angle / (4.0 * std::f64::consts::PI)).abs() > 0.5
}

/// A point inside both solids, looked for just under the skin of `of`. Faces that only lie on
/// one another cross nothing and leave every corner on a surface, yet the solids can share space.
/// Only triangles within `touch` of the other surface are asked: a shared space that holds no
/// buried corner has contact on its rim.
fn shared_point(of: &[WorldTri], other: &[WorldTri], bvh: &TriBvh, touch: f64) -> Option<DVec3> {
    const SAMPLES: [[f64; 3]; 7] = [
        [1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0],
        [0.9, 0.05, 0.05],
        [0.05, 0.9, 0.05],
        [0.05, 0.05, 0.9],
        [0.48, 0.48, 0.04],
        [0.04, 0.48, 0.48],
        [0.48, 0.04, 0.48],
    ];
    let (lo, hi) = (bvh.nodes[0].min, bvh.nodes[0].max);
    let near: Vec<&WorldTri> = of.par_iter().filter(|t| tri_touches(t, other, bvh, touch)).collect();
    // a large pair is sampled, not walked, so one query stays quick
    let every = near.len().div_ceil(300).max(1);
    near.into_iter().step_by(every).find_map(|t| {
        let n = (t.v[1] - t.v[0]).cross(t.v[2] - t.v[0]).try_normalize()?;
        // deeper than this is inside, not touching. Corners kept in 32 bits land further apart
        // the further out they are, so it grows with the coordinate along the face's normal
        let out = t.v[0].abs().max(t.v[1].abs()).max(t.v[2].abs()).dot(n.abs());
        let under = (4.0 * f64::from(f32::EPSILON) * out).max(1e-6);
        SAMPLES.iter().find_map(|w| {
            let on = t.v[0] * w[0] + t.v[1] * w[1] + t.v[2] * w[2];
            // a mirrored part is wound the other way, so both sides of the face are tried;
            // only the one inside its own solid counts
            [on - n * under, on + n * under].into_iter().find(|&p| {
                // the smaller part answers first, it is the cheaper one to ask
                let (small, large) = if of.len() < other.len() { (of, other) } else { (other, of) };
                p.cmpgt(lo).all() && p.cmplt(hi).all() && winding_inside(small, p) && winding_inside(large, p)
            })
        })
    })
}

/// Whether a triangle comes within `touch` of a surface.
fn tri_touches(t: &WorldTri, tris: &[WorldTri], bvh: &TriBvh, touch: f64) -> bool {
    let [a, b, c] = t.v;
    let (lo, hi) = (a.min(b).min(c), a.max(b).max(c));
    let mut todo = vec![0usize];
    while let Some(i) = todo.pop() {
        let n = &bvh.nodes[i];
        if aabb_dist_sq(lo, hi, n.min, n.max) > touch * touch {
            continue;
        }
        if !n.is_leaf() {
            todo.extend([n.left, n.right]);
            continue;
        }
        for &j in &bvh.tri_indices[n.tri_start..n.tri_start + n.tri_count] {
            let v = tris[j].v;
            if tri_tri_dist_sq_closest(a, b, c, v[0], v[1], v[2]).0 <= touch * touch {
                return true;
            }
        }
    }
    false
}

/// A point or a line, whatever its size: no surface to meet and nothing to be inside of.
fn is_collapsed(t: &WorldTri) -> bool {
    let [a, b, c] = t.v;
    let long = (b - a).length_squared().max((c - a).length_squared()).max((c - b).length_squared());
    (b - a).cross(c - a).length() <= 1e-9 * long
}

/// How many triangles have no area, or why these cannot be measured at all.
fn damage(tris: &[WorldTri]) -> Result<usize, &'static str> {
    if tris.iter().any(|t| t.v.iter().any(|v| !v.is_finite())) {
        return Err("has points that are not finite numbers");
    }
    let flat = tris.iter().filter(|t| is_collapsed(t)).count();
    if flat == tris.len() {
        return Err("has only triangles with no area");
    }
    Ok(flat)
}

#[inline]
fn safe_dquat(x: f64, y: f64, z: f64, w: f64) -> DQuat {
    let q = DQuat::from_xyzw(x, y, z, w);
    let len_sq = q.length_squared();
    if !len_sq.is_finite() || len_sq <= 1e-24 {
        DQuat::IDENTITY
    } else {
        q / len_sq.sqrt()
    }
}

fn eval_clip_tracks_trs(
    tracks: Option<&[&ClipTrack]>,
    base_t: DVec3,
    base_r: DQuat,
    base_s: DVec3,
    duration_s: f64,
    time_s: f64,
) -> (DVec3, DQuat, DVec3) {
    let mut t = base_t;
    let mut r = base_r;
    let mut s = base_s;
    let Some(tracks) = tracks else {
        return (t, r, s);
    };
    let clamped_t = time_s.clamp(0.0, duration_s.max(0.0));
    for tr in tracks {
        if tr.keyframes.is_empty() {
            continue;
        }
        let kfs = &tr.keyframes;
        let idx = if clamped_t <= kfs[0].time_s || kfs.len() == 1 {
            0
        } else if clamped_t >= kfs[kfs.len() - 1].time_s {
            kfs.len() - 1
        } else {
            kfs.partition_point(|k| k.time_s <= clamped_t)
                .saturating_sub(1)
        };
        let next = (idx + 1).min(kfs.len() - 1);
        let alpha = if tr.interpolation == ClipInterpolation::Step || next == idx {
            0.0
        } else {
            let dt = kfs[next].time_s - kfs[idx].time_s;
            if dt > 1e-12 {
                ((clamped_t - kfs[idx].time_s) / dt).clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        let v0 = &kfs[idx].value;
        let v1 = &kfs[next].value;
        match tr.path {
            ClipPath::Translation if v0.len() >= 3 && v1.len() >= 3 => {
                t = DVec3::new(v0[0], v0[1], v0[2])
                    .lerp(DVec3::new(v1[0], v1[1], v1[2]), alpha);
            }
            ClipPath::Scale if v0.len() >= 3 && v1.len() >= 3 => {
                s = DVec3::new(v0[0], v0[1], v0[2])
                    .lerp(DVec3::new(v1[0], v1[1], v1[2]), alpha);
            }
            ClipPath::Rotation if v0.len() >= 4 && v1.len() >= 4 => {
                let qa = safe_dquat(v0[0], v0[1], v0[2], v0[3]);
                let qb = safe_dquat(v1[0], v1[1], v1[2], v1[3]);
                let sl = qa.slerp(qb, alpha);
                r = safe_dquat(sl.x, sl.y, sl.z, sl.w);
            }
            ClipPath::AxisAngle if v0.len() >= 4 && v1.len() >= 4 => {
                let qa = reze_types::axis_angle_to_quat([v0[0], v0[1], v0[2]], v0[3])
                    .map(|q| safe_dquat(q[0], q[1], q[2], q[3]))
                    .unwrap_or(DQuat::IDENTITY);
                let qb = reze_types::axis_angle_to_quat([v1[0], v1[1], v1[2]], v1[3])
                    .map(|q| safe_dquat(q[0], q[1], q[2], q[3]))
                    .unwrap_or(DQuat::IDENTITY);
                let sl = qa.slerp(qb, alpha);
                r = safe_dquat(sl.x, sl.y, sl.z, sl.w);
            }
            _ => {}
        }
    }
    (t, r, s)
}

fn build_clip_track_index<'a>(
    clip: Option<&'a ClipDef>,
) -> (HashMap<&'a str, Vec<&'a ClipTrack>>, f64) {
    let Some(c) = clip else {
        return (HashMap::new(), 0.0);
    };
    let mut map: HashMap<&'a str, Vec<&'a ClipTrack>> = HashMap::with_capacity(c.tracks.len());
    for tr in &c.tracks {
        map.entry(tr.node_id.as_str()).or_default().push(tr);
    }
    (map, c.duration_s)
}

fn compute_posed_world_mats<'a>(
    state: &'a SceneData,
    clip_tracks: &HashMap<&str, Vec<&ClipTrack>>,
    duration_s: f64,
    time_s: f64,
) -> HashMap<&'a str, DMat4> {
    let mut cache: HashMap<&'a str, DMat4> = HashMap::with_capacity(state.nodes.len());
    fn local_mat(
        n: &NodeDef,
        clip_tracks: &HashMap<&str, Vec<&ClipTrack>>,
        duration_s: f64,
        time_s: f64,
    ) -> DMat4 {
        let bt = DVec3::from_array(n.translation);
        let br = safe_dquat(n.rotation[0], n.rotation[1], n.rotation[2], n.rotation[3]);
        let bs = DVec3::from_array(n.scale);
        let tracks = clip_tracks.get(n.id.as_str()).map(Vec::as_slice);
        let (t, r, s) = eval_clip_tracks_trs(tracks, bt, br, bs, duration_s, time_s);
        let piv = DVec3::from_array(n.pivot);
        DMat4::from_translation(t + piv)
            * DMat4::from_quat(r)
            * DMat4::from_scale(s)
            * DMat4::from_translation(-piv)
    }
    fn resolve<'a>(
        id: &str,
        nodes: &'a BTreeMap<String, NodeDef>,
        clip_tracks: &HashMap<&str, Vec<&ClipTrack>>,
        duration_s: f64,
        time_s: f64,
        cache: &mut HashMap<&'a str, DMat4>,
        depth: usize,
    ) -> DMat4 {
        if let Some(&m) = cache.get(id) {
            return m;
        }
        if depth > nodes.len() + 2 {
            return DMat4::IDENTITY;
        }
        let Some((key, n)) = nodes.get_key_value(id) else {
            return DMat4::IDENTITY;
        };
        let lm = local_mat(n, clip_tracks, duration_s, time_s);
        let wm = match n.parent.as_deref() {
            Some(pid) => resolve(pid, nodes, clip_tracks, duration_s, time_s, cache, depth + 1) * lm,
            None => lm,
        };
        cache.insert(key.as_str(), wm);
        wm
    }
    for id in state.nodes.keys() {
        resolve(id, &state.nodes, clip_tracks, duration_s, time_s, &mut cache, 0);
    }
    cache
}

fn compute_posed_skin_mats<'a>(
    state: &'a SceneData,
    clip_tracks: &HashMap<&str, Vec<&ClipTrack>>,
    duration_s: f64,
    time_s: f64,
) -> HashMap<&'a str, Vec<DMat4>> {
    let mut out = HashMap::with_capacity(state.skeletons.len());
    let has_tracks = !clip_tracks.is_empty();
    let mut key_buf = String::new();
    for (sid, sk) in &state.skeletons {
        let jc = sk.joints.len();
        let mut locals = Vec::with_capacity(jc);
        for j in &sk.joints {
            let bt = DVec3::from_array(j.translation);
            let br = safe_dquat(j.rotation[0], j.rotation[1], j.rotation[2], j.rotation[3]);
            let bs = DVec3::from_array(j.scale);
            let (t, r, s) = if has_tracks {
                key_buf.clear();
                key_buf.push_str(sid);
                key_buf.push_str("::");
                key_buf.push_str(&j.name);
                let tracks = clip_tracks.get(key_buf.as_str()).map(Vec::as_slice);
                eval_clip_tracks_trs(tracks, bt, br, bs, duration_s, time_s)
            } else {
                (bt, br, bs)
            };
            locals.push(DMat4::from_scale_rotation_translation(s, r, t));
        }
        let mut worlds = vec![DMat4::IDENTITY; jc];
        let mut done = vec![false; jc];
        fn resolve_j(
            i: usize,
            sk: &SkeletonDef,
            locals: &[DMat4],
            worlds: &mut [DMat4],
            done: &mut [bool],
            depth: usize,
        ) -> DMat4 {
            if done[i] {
                return worlds[i];
            }
            if depth > sk.joints.len() + 1 {
                return DMat4::IDENTITY;
            }
            let w = match sk.joints[i].parent_index {
                Some(p) if p < sk.joints.len() => {
                    resolve_j(p, sk, locals, worlds, done, depth + 1) * locals[i]
                }
                _ => locals[i],
            };
            worlds[i] = w;
            done[i] = true;
            w
        }
        for i in 0..jc {
            resolve_j(i, sk, &locals, &mut worlds, &mut done, 0);
        }
        let mats = worlds
            .into_iter()
            .zip(sk.joints.iter())
            .map(|(w, j)| {
                let ibm = DMat4::from_cols_array(&j.inverse_bind_matrix.map(|x| x as f64));
                w * ibm
            })
            .collect();
        out.insert(sid.as_str(), mats);
    }
    out
}

fn collect_subtree_nodes(state: &SceneData, root_id: &str) -> RezeResult<Vec<String>> {
    let root = state
        .nodes
        .get(root_id)
        .ok_or_else(|| RezeError::not_found(format!("node '{root_id}' not found")))?;
    if root.mesh_id.is_some() {
        return Ok(vec![root_id.to_string()]);
    }
    let mut children_map: HashMap<&str, Vec<&str>> = HashMap::new();
    for n in state.nodes.values() {
        if let Some(ref pid) = n.parent {
            children_map.entry(pid.as_str()).or_default().push(n.id.as_str());
        }
    }
    let mut out = Vec::new();
    let mut stack = vec![root_id];
    let mut seen: HashMap<&str, ()> = HashMap::new();
    while let Some(cur) = stack.pop() {
        if seen.insert(cur, ()).is_some() {
            continue;
        }
        if let Some(n) = state.nodes.get(cur) {
            if n.mesh_id.is_some() {
                out.push(cur.to_string());
            }
            if let Some(kids) = children_map.get(cur) {
                for &kid in kids {
                    stack.push(kid);
                }
            }
        }
    }
    Ok(out)
}

fn build_node_world_tris(
    state: &SceneData,
    node_ids: &[String],
    world_mats: &HashMap<&str, DMat4>,
    skin_mats: &HashMap<&str, Vec<DMat4>>,
    node_idx_offset: usize,
) -> Vec<WorldTri> {
    let mut tris = Vec::new();
    for (local_idx, nid) in node_ids.iter().enumerate() {
        let Some(n) = state.nodes.get(nid) else {
            continue;
        };
        let Some(ref mid) = n.mesh_id else {
            continue;
        };
        let Some(m) = state.meshes.get(mid) else {
            continue;
        };
        let wm = world_mats.get(nid.as_str()).copied().unwrap_or(DMat4::IDENTITY);
        let jm_opt = n
            .skin_id
            .as_deref()
            .and_then(|sid| skin_mats.get(sid))
            .filter(|_| !m.data.joints.is_empty() && !m.data.weights.is_empty());

        let mut wpos = Vec::with_capacity(m.data.positions.len());
        for (vi, p) in m.data.positions.iter().enumerate() {
            let p0 = DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64);
            if let Some(jm) = jm_opt {
                let j = m.data.joints[vi];
                let w = m.data.weights[vi];
                let mut m_skin = DMat4::ZERO;
                for k in 0..4 {
                    let wk = w[k] as f64;
                    if wk > 0.0 {
                        if let Some(&mk) = jm.get(j[k] as usize) {
                            m_skin += mk * wk;
                        }
                    }
                }
                wpos.push(m_skin.transform_point3(p0));
            } else {
                wpos.push(wm.transform_point3(p0));
            }
        }
        for tri in &m.data.indices {
            let v0 = wpos[tri[0] as usize];
            let v1 = wpos[tri[1] as usize];
            let v2 = wpos[tri[2] as usize];
            let nrm = (v1 - v0).cross(v2 - v0).normalize_or(DVec3::Y);
            tris.push(WorldTri {
                v: [v0, v1, v2],
                nrm,
                node_idx: node_idx_offset + local_idx,
            });
        }
    }
    tris
}

fn try_world_aabb_for_nodes(
    state: &SceneData,
    node_ids: &[String],
    world_mats: &HashMap<&str, DMat4>,
) -> Option<(DVec3, DVec3)> {
    let mut mn = DVec3::splat(f64::INFINITY);
    let mut mx = DVec3::splat(f64::NEG_INFINITY);
    let mut any = false;
    for nid in node_ids {
        let Some(n) = state.nodes.get(nid) else {
            continue;
        };
        let wm = world_mats.get(nid.as_str()).copied().unwrap_or(DMat4::IDENTITY);
        if let Some(ref mid) = n.mesh_id {
            if let Some(m) = state.meshes.get(mid) {
                for p in &m.data.positions {
                    any = true;
                    let wp = wm.transform_point3(DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64));
                    mn = mn.min(wp);
                    mx = mx.max(wp);
                }
            }
        }
    }
    if any {
        Some((mn, mx))
    } else {
        None
    }
}

fn world_aabb_for_nodes(
    state: &SceneData,
    node_ids: &[String],
    world_mats: &HashMap<&str, DMat4>,
) -> (DVec3, DVec3) {
    try_world_aabb_for_nodes(state, node_ids, world_mats).unwrap_or((DVec3::ZERO, DVec3::ZERO))
}

fn anchor_point(mn: DVec3, mx: DVec3, anchor: AnchorKind) -> DVec3 {
    let mid = (mn + mx) * 0.5;
    match anchor {
        AnchorKind::Center => mid,
        AnchorKind::MinX => DVec3::new(mn.x, mid.y, mid.z),
        AnchorKind::MaxX => DVec3::new(mx.x, mid.y, mid.z),
        AnchorKind::MinY => DVec3::new(mid.x, mn.y, mid.z),
        AnchorKind::MaxY => DVec3::new(mid.x, mx.y, mid.z),
        AnchorKind::MinZ => DVec3::new(mid.x, mid.y, mn.z),
        AnchorKind::MaxZ => DVec3::new(mid.x, mid.y, mx.z),
    }
}

fn snap_gap_direction(my_anchor: AnchorKind, target_anchor: AnchorKind) -> DVec3 {
    match target_anchor {
        AnchorKind::MaxX => DVec3::X,
        AnchorKind::MinX => -DVec3::X,
        AnchorKind::MaxY => DVec3::Y,
        AnchorKind::MinY => -DVec3::Y,
        AnchorKind::MaxZ => DVec3::Z,
        AnchorKind::MinZ => -DVec3::Z,
        AnchorKind::Center => match my_anchor {
            AnchorKind::MinX => DVec3::X,
            AnchorKind::MaxX => -DVec3::X,
            AnchorKind::MinY => DVec3::Y,
            AnchorKind::MaxY => -DVec3::Y,
            AnchorKind::MinZ => DVec3::Z,
            AnchorKind::MaxZ => -DVec3::Z,
            AnchorKind::Center => DVec3::ZERO,
        },
    }
}

pub(crate) fn handle_query_bbox(
    store: &SceneStore,
    target: Option<&str>,
    space: QuerySpace,
) -> RezeResult<serde_json::Value> {
    let (mn, mx) = match target {
        None => {
            let all_nodes: Vec<String> = store
                .state
                .nodes
                .values()
                .filter(|n| n.mesh_id.is_some())
                .map(|n| n.id.clone())
                .collect();
            let world_mats = compute_posed_world_mats(&store.state, &HashMap::new(), 0.0, 0.0);
            world_aabb_for_nodes(&store.state, &all_nodes, &world_mats)
        }
        Some(tid) => {
            if let Some(n) = store.state.nodes.get(tid) {
                match space {
                    QuerySpace::Local => {
                        if let Some(ref mid) = n.mesh_id {
                            let m = store.state.meshes.get(mid).ok_or_else(|| {
                                RezeError::not_found(format!("mesh '{mid}' not found"))
                            })?;
                            let (bmin, bmax) = m.data.bounds();
                            (
                                DVec3::new(bmin[0] as f64, bmin[1] as f64, bmin[2] as f64),
                                DVec3::new(bmax[0] as f64, bmax[1] as f64, bmax[2] as f64),
                            )
                        } else {
                            (DVec3::ZERO, DVec3::ZERO)
                        }
                    }
                    QuerySpace::World => {
                        let nodes = collect_subtree_nodes(&store.state, tid)?;
                        let world_mats =
                            compute_posed_world_mats(&store.state, &HashMap::new(), 0.0, 0.0);
                        world_aabb_for_nodes(&store.state, &nodes, &world_mats)
                    }
                }
            } else if let Some(m) = store.state.meshes.get(tid) {
                let (bmin, bmax) = m.data.bounds();
                (
                    DVec3::new(bmin[0] as f64, bmin[1] as f64, bmin[2] as f64),
                    DVec3::new(bmax[0] as f64, bmax[1] as f64, bmax[2] as f64),
                )
            } else {
                return Err(RezeError::not_found(format!(
                    "query_bbox target '{tid}' not found"
                )));
            }
        }
    };

    let center = (mn + mx) * 0.5;
    let size = mx - mn;
    Ok(json!({
        "min": mn.to_array(),
        "max": mx.to_array(),
        "center": center.to_array(),
        "size": size.to_array(),
    }))
}

pub(crate) fn handle_query_clearance(
    store: &SceneStore,
    a: &str,
    b: &str,
    clip_id: Option<&str>,
    time_s: Option<f64>,
) -> RezeResult<serde_json::Value> {
    let clip = match clip_id {
        Some(cid) => {
            let c = store.state.clips.get(cid).ok_or_else(|| {
                RezeError::not_found(format!("clip '{cid}' not found"))
            })?;
            Some(c)
        }
        None => {
            if time_s.is_some() {
                store.state.clips.values().next()
            } else {
                None
            }
        }
    };
    let eval_t = time_s.unwrap_or(0.0);

    let nodes_a = collect_subtree_nodes(&store.state, a)?;
    let nodes_b = collect_subtree_nodes(&store.state, b)?;
    let (clip_tracks, duration_s) = build_clip_track_index(clip);
    let world_mats = compute_posed_world_mats(&store.state, &clip_tracks, duration_s, eval_t);
    let skin_mats = compute_posed_skin_mats(&store.state, &clip_tracks, duration_s, eval_t);

    let mut tris_a = build_node_world_tris(&store.state, &nodes_a, &world_mats, &skin_mats, 0);
    let mut tris_b = build_node_world_tris(
        &store.state,
        &nodes_b,
        &world_mats,
        &skin_mats,
        nodes_a.len(),
    );
    if tris_a.is_empty() {
        return Err(RezeError::invalid(format!(
            "query_clearance target '{a}' has no triangles"
        )));
    }
    if tris_b.is_empty() {
        return Err(RezeError::invalid(format!(
            "query_clearance target '{b}' has no triangles"
        )));
    }

    let mut collapsed = 0;
    for (name, tris) in [(&a, &tris_a), (&b, &tris_b)] {
        match damage(tris) {
            Ok(n) => collapsed += n,
            Err(why) => {
                return Ok(json!({
                    "a": a,
                    "b": b,
                    "status": "unproven",
                    "reason": format!("'{name}' {why}"),
                }))
            }
        }
    }

    // counted above; left in, a stray one reads as a contact or as a solid inside the other
    tris_a.retain(|t| !is_collapsed(t));
    tris_b.retain(|t| !is_collapsed(t));

    let bvh_a = TriBvh::build(&tris_a);
    let bvh_b = TriBvh::build(&tris_b);
    let (dist_m, interpenetrating, ca, cb) = bvh_pair_clearance(&tris_a, &bvh_a, &tris_b, &bvh_b);

    let mut reply = json!({
        "a": a,
        "b": b,
        "distance_m": dist_m,
        "gap_mm": dist_m * 1000.0,
        "closest_a": ca.to_array(),
        "closest_b": cb.to_array(),
        "interpenetrating": interpenetrating,
    });
    if collapsed > 0 {
        reply["collapsed_triangles"] = json!(collapsed);
    }
    Ok(reply)
}

#[inline]
fn ray_aabb_hit(origin: DVec3, inv_dir: DVec3, bmin: DVec3, bmax: DVec3, max_t: f64) -> Option<f64> {
    let mut tmin = 0.0f64;
    let mut tmax = max_t;
    for i in 0..3 {
        let t1 = (bmin[i] - origin[i]) * inv_dir[i];
        let t2 = (bmax[i] - origin[i]) * inv_dir[i];
        let t_near = t1.min(t2);
        let t_far = t1.max(t2);
        tmin = tmin.max(t_near);
        tmax = tmax.min(t_far);
        if tmax < tmin {
            return None;
        }
    }
    Some(tmin)
}

#[inline]
fn moller_trumbore(
    origin: DVec3,
    dir: DVec3,
    v0: DVec3,
    v1: DVec3,
    v2: DVec3,
    max_t: f64,
) -> Option<f64> {
    let e1 = v1 - v0;
    let e2 = v2 - v0;
    let pvec = dir.cross(e2);
    let det = e1.dot(pvec);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = origin - v0;
    let u = tvec.dot(pvec) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let qvec = tvec.cross(e1);
    let v = dir.dot(qvec) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(qvec) * inv_det;
    if t >= 1e-9 && t <= max_t {
        Some(t)
    } else {
        None
    }
}

pub(crate) fn handle_query_raycast(
    store: &SceneStore,
    origin: &[ScalarInput; 3],
    dir: [f64; 3],
    max_dist: Option<f64>,
) -> RezeResult<serde_json::Value> {
    let orig = DVec3::new(
        origin[0].as_length_m()?,
        origin[1].as_length_m()?,
        origin[2].as_length_m()?,
    );
    for c in dir {
        if !c.is_finite() {
            return Err(RezeError::invalid("raycast dir must be finite"));
        }
    }
    let d_raw = DVec3::from_array(dir);
    let d_len = d_raw.length();
    if d_len < 1e-12 {
        return Err(RezeError::invalid("raycast dir cannot be zero"));
    }
    let d = d_raw / d_len;
    let max_t = match max_dist {
        Some(m) => {
            if !m.is_finite() || m <= 0.0 {
                return Err(RezeError::invalid("raycast max_dist must be positive and finite"));
            }
            m
        }
        None => f64::INFINITY,
    };

    let empty_tracks = HashMap::new();
    let world_mats = compute_posed_world_mats(&store.state, &empty_tracks, 0.0, 0.0);
    let skin_mats = compute_posed_skin_mats(&store.state, &empty_tracks, 0.0, 0.0);
    let node_ids: Vec<String> = store
        .state
        .nodes
        .values()
        .filter(|n| n.mesh_id.is_some())
        .map(|n| n.id.clone())
        .collect();
    let tris = build_node_world_tris(&store.state, &node_ids, &world_mats, &skin_mats, 0);
    if tris.is_empty() {
        return Ok(json!({
            "hit": false,
            "node_id": serde_json::Value::Null,
            "distance_m": serde_json::Value::Null,
            "point": serde_json::Value::Null,
            "normal": serde_json::Value::Null,
        }));
    }

    let bvh = TriBvh::build(&tris);
    let inv_dir = DVec3::new(
        if d.x.abs() > 1e-18 { 1.0 / d.x } else { f64::INFINITY.copysign(d.x) },
        if d.y.abs() > 1e-18 { 1.0 / d.y } else { f64::INFINITY.copysign(d.y) },
        if d.z.abs() > 1e-18 { 1.0 / d.z } else { f64::INFINITY.copysign(d.z) },
    );

    let mut best_t = max_t;
    let mut best_tri: Option<usize> = None;
    let mut stack = vec![0usize];
    while let Some(ni) = stack.pop() {
        let node = &bvh.nodes[ni];
        if ray_aabb_hit(orig, inv_dir, node.min, node.max, best_t).is_none() {
            continue;
        }
        if node.is_leaf() {
            for &ti in &bvh.tri_indices[node.tri_start..node.tri_start + node.tri_count] {
                let tri = &tris[ti];
                if let Some(t) =
                    moller_trumbore(orig, d, tri.v[0], tri.v[1], tri.v[2], best_t)
                {
                    if t < best_t {
                        best_t = t;
                        best_tri = Some(ti);
                    }
                }
            }
        } else {
            stack.push(node.left);
            stack.push(node.right);
        }
    }

    if let Some(ti) = best_tri {
        let tri = &tris[ti];
        let pt = orig + d * best_t;
        let nid = &node_ids[tri.node_idx];
        Ok(json!({
            "hit": true,
            "node_id": nid,
            "distance_m": best_t,
            "point": pt.to_array(),
            "normal": tri.nrm.to_array(),
        }))
    } else {
        Ok(json!({
            "hit": false,
            "node_id": serde_json::Value::Null,
            "distance_m": serde_json::Value::Null,
            "point": serde_json::Value::Null,
            "normal": serde_json::Value::Null,
        }))
    }
}

pub(crate) fn handle_snap_contact(
    store: &mut SceneStore,
    node_id: &str,
    target: &str,
    my_anchor: AnchorKind,
    target_anchor: AnchorKind,
    gap: &ScalarInput,
    changed_nodes: &mut Vec<String>,
) -> RezeResult<serde_json::Value> {
    if node_id == target {
        return Err(RezeError::invalid("snap_contact node_id and target must differ"));
    }
    if !store.state.nodes.contains_key(node_id) {
        return Err(RezeError::not_found(format!("node '{node_id}' not found")));
    }
    if !store.state.nodes.contains_key(target) {
        return Err(RezeError::not_found(format!("target node '{target}' not found")));
    }
    // Check target is not a descendant of node_id
    {
        let mut cur = store.state.nodes[target].parent.as_deref();
        let mut steps = 0usize;
        while let Some(pid) = cur {
            if pid == node_id {
                return Err(RezeError::invalid(format!(
                    "snap_contact cannot snap '{node_id}' onto its own descendant '{target}'"
                )));
            }
            steps += 1;
            if steps > store.state.nodes.len() + 1 {
                break;
            }
            cur = store.state.nodes.get(pid).and_then(|p| p.parent.as_deref());
        }
    }

    let gap_m = gap.as_length_m()?;
    let empty_tracks = HashMap::new();
    let world_mats = compute_posed_world_mats(&store.state, &empty_tracks, 0.0, 0.0);

    let target_nodes = collect_subtree_nodes(&store.state, target)?;
    let (t_min, t_max) = try_world_aabb_for_nodes(&store.state, &target_nodes, &world_mats)
        .unwrap_or_else(|| {
            let p = world_mats
                .get(target)
                .copied()
                .unwrap_or(DMat4::IDENTITY)
                .transform_point3(DVec3::ZERO);
            (p, p)
        });
    let target_pt = anchor_point(t_min, t_max, target_anchor);

    let my_nodes = collect_subtree_nodes(&store.state, node_id)?;
    let (m_min, m_max) = try_world_aabb_for_nodes(&store.state, &my_nodes, &world_mats)
        .unwrap_or_else(|| {
            let p = world_mats
                .get(node_id)
                .copied()
                .unwrap_or(DMat4::IDENTITY)
                .transform_point3(DVec3::ZERO);
            (p, p)
        });
    let my_pt = anchor_point(m_min, m_max, my_anchor);

    let dir = snap_gap_direction(my_anchor, target_anchor);
    let desired_world_anchor = target_pt + dir * gap_m;
    let delta_world = desired_world_anchor - my_pt;

    let parent_wm = store.state.nodes[node_id]
        .parent
        .as_deref()
        .and_then(|pid| world_mats.get(pid).copied())
        .unwrap_or(DMat4::IDENTITY);
    let delta_local = if parent_wm.determinant().abs() > 1e-12 {
        parent_wm.inverse().transform_vector3(delta_world)
    } else {
        delta_world
    };

    let node = store
        .state
        .nodes
        .get_mut(node_id)
        .ok_or_else(|| RezeError::not_found(format!("node '{node_id}' not found")))?;
    node.translation = [
        normalize_f64(node.translation[0] + delta_local.x)?,
        normalize_f64(node.translation[1] + delta_local.y)?,
        normalize_f64(node.translation[2] + delta_local.z)?,
    ];
    let new_translation = node.translation;
    store.state.dirty_nodes.insert(node_id.to_string());
    changed_nodes.push(node_id.to_string());

    let my_has_tris = my_nodes.iter().any(|nid| {
        store.state.nodes.get(nid)
            .and_then(|n| n.mesh_id.as_ref())
            .and_then(|mid| store.state.meshes.get(mid))
            .is_some_and(|m| !m.data.indices.is_empty())
    });
    let target_has_tris = target_nodes.iter().any(|nid| {
        store.state.nodes.get(nid)
            .and_then(|n| n.mesh_id.as_ref())
            .and_then(|mid| store.state.meshes.get(mid))
            .is_some_and(|m| !m.data.indices.is_empty())
    });
    let clearance = if my_has_tris && target_has_tris {
        Some(handle_query_clearance(store, node_id, target, None, None)?)
    } else {
        None
    };

    Ok(json!({
        "node_id": node_id,
        "target": target,
        "translation": new_translation,
        "requested_gap_mm": gap_m * 1000.0,
        "clearance": clearance,
    }))
}

pub(crate) fn handle_inspect_part(store: &SceneStore, id: &str) -> RezeResult<serde_json::Value> {
    let n = store
        .state
        .nodes
        .get(id)
        .ok_or_else(|| RezeError::not_found(format!("part node '{id}' not found")))?;
    let empty_tracks = HashMap::new();
    let world_mats = compute_posed_world_mats(&store.state, &empty_tracks, 0.0, 0.0);
    let wm = world_mats.get(id).copied().unwrap_or(DMat4::IDENTITY);
    let my_nodes = collect_subtree_nodes(&store.state, id)?;
    let (w_min, w_max) = if my_nodes.is_empty() {
        let p = wm.transform_point3(DVec3::ZERO);
        (p, p)
    } else {
        world_aabb_for_nodes(&store.state, &my_nodes, &world_mats)
    };

    let (local_bounds, tri_count, open_edges, default_mat) = if let Some(ref mid) = n.mesh_id {
        if let Some(m) = store.state.meshes.get(mid) {
            let (bmin, bmax) = m.data.bounds();
            (
                Some([bmin, bmax]),
                m.data.indices.len(),
                count_welded_open_edges(&m.data),
                m.material_id.clone(),
            )
        } else {
            (None, 0, 0, None)
        }
    } else {
        (None, 0, 0, None)
    };

    let eff_mat_id = n.material_override.clone().or(default_mat);
    let texture_id = eff_mat_id
        .as_deref()
        .and_then(|mid| store.state.materials.get(mid))
        .and_then(|(_, m)| m.texture_id.clone());

    let mut nearest_neighbor: Option<serde_json::Value> = None;
    if !my_nodes.is_empty() {
        let skin_mats = compute_posed_skin_mats(&store.state, &empty_tracks, 0.0, 0.0);
        let my_tris = build_node_world_tris(&store.state, &my_nodes, &world_mats, &skin_mats, 0);
        if !my_tris.is_empty() {
            let my_bvh = TriBvh::build(&my_tris);
            let my_bmin = my_bvh.nodes[0].min;
            let my_bmax = my_bvh.nodes[0].max;

            // Prune & sort candidate neighbors by world AABB lower-bound distance
            let mut local_mesh_aabbs: HashMap<&str, (DVec3, DVec3)> = HashMap::new();
            let mut candidates: Vec<(f64, &str)> = Vec::new();
            for other in store.state.nodes.values() {
                if other.id == id {
                    continue;
                }
                let Some(ref mid) = other.mesh_id else {
                    continue;
                };
                let Some(m) = store.state.meshes.get(mid) else {
                    continue;
                };
                if m.data.indices.is_empty() || m.data.positions.is_empty() {
                    continue;
                }
                let lb = *local_mesh_aabbs.entry(mid.as_str()).or_insert_with(|| {
                    let (bmin, bmax) = m.data.bounds();
                    (
                        DVec3::new(bmin[0] as f64, bmin[1] as f64, bmin[2] as f64),
                        DVec3::new(bmax[0] as f64, bmax[1] as f64, bmax[2] as f64),
                    )
                });
                let owm = world_mats.get(other.id.as_str()).copied().unwrap_or(DMat4::IDENTITY);
                // Transform local AABB corners into world AABB (conservative bound, exact for rigid/scale)
                let (mut omin, mut omax) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
                if other.skin_id.is_none() {
                    for sx in [lb.0.x, lb.1.x] {
                        for sy in [lb.0.y, lb.1.y] {
                            for sz in [lb.0.z, lb.1.z] {
                                let wp = owm.transform_point3(DVec3::new(sx, sy, sz));
                                omin = omin.min(wp);
                                omax = omax.max(wp);
                            }
                        }
                    }
                } else {
                    // Skinned mesh: conservative zero lower bound so it is always checked
                    omin = my_bmin;
                    omax = my_bmax;
                }
                let lb_dist = aabb_dist_sq(my_bmin, my_bmax, omin, omax).sqrt();
                candidates.push((lb_dist, other.id.as_str()));
            }
            candidates.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));

            let mut best_d = f64::INFINITY;
            let mut best_hit = false;
            let mut best_other: Option<String> = None;
            let mut o_node_buf = vec![String::new()];

            for (lb_dist, oid) in candidates {
                if best_hit && lb_dist > 0.0 {
                    break;
                }
                if !best_hit && lb_dist >= best_d {
                    break;
                }
                o_node_buf[0].clear();
                o_node_buf[0].push_str(oid);
                let o_tris =
                    build_node_world_tris(&store.state, &o_node_buf, &world_mats, &skin_mats, 1);
                if o_tris.is_empty() {
                    continue;
                }
                let o_bvh = TriBvh::build(&o_tris);
                let (d, hit, _, _) = bvh_pair_clearance(&my_tris, &my_bvh, &o_tris, &o_bvh);
                if hit && !best_hit {
                    best_d = d;
                    best_hit = true;
                    best_other = Some(oid.to_string());
                } else if !best_hit && d < best_d {
                    best_d = d;
                    best_other = Some(oid.to_string());
                }
            }
            if let Some(oid) = best_other {
                nearest_neighbor = Some(json!({
                    "node_id": oid,
                    "distance_m": best_d,
                    "gap_mm": best_d * 1000.0,
                    "interpenetrating": best_hit,
                }));
            }
        }
    }

    Ok(json!({
        "id": n.id,
        "parent": n.parent,
        "mesh_id": n.mesh_id,
        "skin_id": n.skin_id,
        "material_id": eff_mat_id,
        "texture_id": texture_id,
        "pivot": n.pivot,
        "world_bounds": [w_min.to_array(), w_max.to_array()],
        "local_bounds": local_bounds,
        "world_transform": {
            "translation": n.translation,
            "rotation": n.rotation,
            "scale": n.scale,
            "matrix": wm.to_cols_array(),
        },
        "triangles": tri_count,
        "open_edges": open_edges,
        "nearest_neighbor": nearest_neighbor,
    }))
}

fn scene_tri_count(state: &SceneData) -> i64 {
    state
        .nodes
        .values()
        .filter_map(|n| n.mesh_id.as_ref())
        .filter_map(|mid| state.meshes.get(mid))
        .map(|m| m.data.indices.len() as i64)
        .sum()
}

fn mesh_eq(a: &crate::MeshEntry, b: &crate::MeshEntry) -> bool {
    a.closed == b.closed
        && a.material_id == b.material_id
        && a.recipe == b.recipe
        && (std::sync::Arc::ptr_eq(&a.data, &b.data) || a.data == b.data)
}

pub(crate) fn handle_diff_scene(
    store: &SceneStore,
    against_path: Option<&str>,
    against_rev: Option<u64>,
) -> RezeResult<serde_json::Value> {
    let base: SceneData = match (against_path, against_rev) {
        (Some(path), None) => {
            reze_files::used(path);
            let text = fs::read_to_string(path).map_err(|e| RezeError::io(e.to_string()))?;
            let snap: SceneSnapshot =
                serde_json::from_str(&text).map_err(|e| RezeError::parse(e.to_string()))?;
            SceneData::from_snapshot(snap)?
        }
        (None, Some(rev)) => {
            if rev == store.state.rev {
                let report = DiffReport {
                    added_nodes: Vec::new(),
                    removed_nodes: Vec::new(),
                    modified_nodes: Vec::new(),
                    modified_meshes: Vec::new(),
                    modified_materials: Vec::new(),
                    modified_clips: Vec::new(),
                    delta_triangles: 0,
                };
                return serde_json::to_value(report)
                    .map_err(|e| RezeError::new(ErrorCode::InternalError, e.to_string()));
            } else if rev > store.state.rev {
                return Err(RezeError::not_found(format!(
                    "against_rev {rev} > current rev {}",
                    store.state.rev
                )));
            } else {
                let mut tmp = store.state.clone();
                let mut found = false;
                for entry in store.undo_ring.entries.iter().rev() {
                    entry.undo.apply_to(&mut tmp);
                    if tmp.rev == rev {
                        found = true;
                        break;
                    }
                }
                if !found {
                    return Err(RezeError::not_found(format!(
                        "against_rev {rev} not found within undo ring history (max_undo={})",
                        store.max_undo
                    )));
                }
                tmp
            }
        }
        (Some(_), Some(_)) => {
            return Err(RezeError::invalid(
                "specify either against_path or against_rev, not both",
            ));
        }
        (None, None) => {
            return Err(RezeError::invalid(
                "diff_scene requires either against_path or against_rev",
            ));
        }
    };

    let cur = &store.state;
    let mut added_nodes = Vec::new();
    let mut removed_nodes = Vec::new();
    let mut modified_nodes = Vec::new();

    for (k, v) in &cur.nodes {
        match base.nodes.get(k) {
            None => added_nodes.push(k.clone()),
            Some(bv) if bv != v => modified_nodes.push(k.clone()),
            _ => {}
        }
    }
    for k in base.nodes.keys() {
        if !cur.nodes.contains_key(k) {
            removed_nodes.push(k.clone());
        }
    }

    let mut modified_meshes = BTreeSet::new();
    for (k, v) in &cur.meshes {
        match base.meshes.get(k) {
            Some(bv) if mesh_eq(bv, v) => {}
            _ => {
                modified_meshes.insert(k.clone());
            }
        }
    }
    for k in base.meshes.keys() {
        if !cur.meshes.contains_key(k) {
            modified_meshes.insert(k.clone());
        }
    }

    let mut modified_materials = BTreeSet::new();
    for (k, (_, v)) in &cur.materials {
        match base.materials.get(k) {
            Some((_, bv)) if bv == v => {}
            _ => {
                modified_materials.insert(k.clone());
            }
        }
    }
    for k in base.materials.keys() {
        if !cur.materials.contains_key(k) {
            modified_materials.insert(k.clone());
        }
    }

    let mut modified_clips = BTreeSet::new();
    for (k, v) in &cur.clips {
        match base.clips.get(k) {
            Some(bv) if bv == v => {}
            _ => {
                modified_clips.insert(k.clone());
            }
        }
    }
    for k in base.clips.keys() {
        if !cur.clips.contains_key(k) {
            modified_clips.insert(k.clone());
        }
    }

    let report = DiffReport {
        added_nodes,
        removed_nodes,
        modified_nodes,
        modified_meshes: modified_meshes.into_iter().collect(),
        modified_materials: modified_materials.into_iter().collect(),
        modified_clips: modified_clips.into_iter().collect(),
        delta_triangles: scene_tri_count(cur) - scene_tri_count(&base),
    };

    serde_json::to_value(report).map_err(|e| RezeError::new(ErrorCode::InternalError, e.to_string()))
}

#[cfg(test)]
mod buried_tests {
    use super::touch::Solid;
    use super::DVec3;
    use crate::SceneStore;

    fn clash(ops: &[&str], a: &str, b: &str) -> (bool, f64) {
        let mut st = SceneStore::new();
        for o in ops {
            let r = st.apply(serde_json::from_str(o).unwrap());
            assert!(r.ok, "{:?}", r.message);
        }
        let q = format!(r#"{{"op":"query_clearance","a":"{a}","b":"{b}"}}"#);
        let d = st.apply(serde_json::from_str(&q).unwrap()).data.unwrap();
        (d["interpenetrating"] == true, d["gap_mm"].as_f64().unwrap())
    }

    const BOX: &str = r#"{"op":"create_mesh","id":"box","recipe":{"op":"box","w":1,"h":1,"d":1}}"#;
    const BALL: &str = r#"{"op":"create_mesh","id":"ball","recipe":{"op":"sphere","r":0.1}}"#;
    const NB: &str = r#"{"op":"create_node","id":"b","mesh_id":"box"}"#;

    #[test]
    fn part_wholly_inside_another_is_a_clash() {
        let n = r#"{"op":"create_node","id":"s","mesh_id":"ball"}"#;
        assert_eq!(clash(&[BOX, BALL, NB, n], "b", "s"), (true, 0.0));
        assert_eq!(clash(&[BOX, BALL, NB, n], "s", "b"), (true, 0.0));
    }

    #[test]
    fn one_buried_shell_of_a_merged_part_is_found() {
        let two = r#"{"op":"create_mesh","id":"two","recipe":{"op":"merge","ops":[{"op":"transform","translation":[3,0,0],"inner":{"op":"sphere","r":0.1}},{"op":"sphere","r":0.1}]}}"#;
        let n = r#"{"op":"create_node","id":"s","mesh_id":"two"}"#;
        assert!(clash(&[BOX, two, NB, n], "b", "s").0);
    }

    #[test]
    fn part_outside_or_in_a_hole_is_clear() {
        let n = r#"{"op":"create_node","id":"s","mesh_id":"ball","translation":[0.7,0,0]}"#;
        let (hit, gap) = clash(&[BOX, BALL, NB, n], "b", "s");
        assert!(!hit && (gap - 100.0).abs() < 0.01, "{gap}");
        let ring = r#"{"op":"create_mesh","id":"box","recipe":{"op":"lathe","segs":48,"angle":"360 deg","profile":[[0.4,-1],[0.8,-1],[0.8,1],[0.4,1],[0.4,-1]]}}"#;
        let n = r#"{"op":"create_node","id":"s","mesh_id":"ball"}"#;
        let (hit, gap) = clash(&[ring, BALL, NB, n], "b", "s");
        assert!(!hit && gap > 250.0, "{gap}");
    }

    /// Faces that only lie on each other, with every corner on the other's skin, still overlap.
    #[test]
    fn aligned_cubes_that_share_space_are_a_clash() {
        const CUBE: &str = r#"{"op":"create_mesh","id":"box","recipe":{"op":"box","w":0.02,"h":0.02,"d":0.02}}"#;
        let mut wrong = Vec::new();
        for (at, clashes) in [
            ([0.01, 0.0, 0.0], true),
            ([0.0, 0.01, 0.0], true),
            ([0.0, 0.0, 0.01], true),
            ([0.01, 0.01, 0.0], true),
            ([0.0, -0.01, 0.01], true),
            ([0.0, 0.0, 0.0], true),
            ([0.01, 0.0001, 0.0], true),
            ([0.01, 0.0, 0.0001], true),
            // face to face is contact, not a clash
            ([0.02, 0.0, 0.0], false),
            ([0.02, 0.01, 0.0], false),
            ([0.021, 0.0, 0.0], false),
        ] {
            let n = format!(r#"{{"op":"create_node","id":"s","mesh_id":"box","translation":{at:?}}}"#);
            let (hit, _) = clash(&[CUBE, NB, &n], "b", "s");
            if hit != clashes {
                wrong.push(format!("{at:?} clash: {hit}"));
            }
            if !clashes {
                let (_, gap) = clash(&[CUBE, NB, &n], "b", "s");
                let want = (at[0] - 0.02_f64).max(0.0) * 1e3;
                assert!((gap - want).abs() < 1e-3, "{at:?} {gap}");
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    /// A small part near, and then touching, a dense curved one: the boxes overlap but nothing does.
    #[test]
    fn a_small_part_beside_a_dense_one_is_quick() {
        let ball = |n: usize, r: f64| {
            let at = |i: usize, j: usize| {
                let (u, v) = (std::f64::consts::TAU * i as f64 / n as f64, std::f64::consts::PI * j as f64 / n as f64);
                DVec3::new(r * v.sin() * u.cos(), r * v.cos(), r * v.sin() * u.sin())
            };
            Solid::new((0..n * n).flat_map(move |k| {
                let (i, j) = (k / n, k % n);
                let q = [at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)];
                [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]
            }))
        };
        // held against making the ball, which a busy computer slows just as much
        let start = std::time::Instant::now();
        let (large, small) = (ball(300, 1.0), ball(24, 0.05));
        let made = start.elapsed().as_secs_f64();
        let start = std::time::Instant::now();
        for gap in [0.004, 0.0, 1e-7] {
            // beside the ball at 45 degrees, well inside the corner of its box
            let dir = DVec3::new(1.0, 1.0, 0.0).normalize();
            let put = small.mapped(|p| p + dir * 1.2);
            let way = put.travel(-dir, &large).unwrap();
            let put = put.mapped(|p| p - dir * (way - gap));
            let (d, _, _) = put.distance(&large);
            assert!((d - gap).abs() < 1e-3, "{gap}: {d}");
        }
        let took = start.elapsed().as_secs_f64();
        println!("made {made:.2} s, took {took:.2} s");
        assert!(took < 20.0_f64.max(made * 40.0), "{took:.2} s, ball made in {made:.2} s");
    }

    // Corners are baked at their place in 32 bits, as a part modelled far from the origin is
    #[test]
    fn touching_boxes_far_from_the_origin_do_not_overlap() {
        let mut st = SceneStore::new();
        for o in [BOX, NB, r#"{"op":"create_node","id":"s","mesh_id":"box"}"#] {
            assert!(st.apply(serde_json::from_str(o).unwrap()).ok);
        }
        let whole = st.state.meshes["box"].clone();
        let mut size = whole.data.positions.iter().fold([0f32; 3], |m, p| [0, 1, 2].map(|i| m[i].max(p[i])));
        size = size.map(|h| h * 2.0);
        let mut seed = 1u32;
        let mut random = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        let mut wrong = Vec::new();
        for (far, thin) in [(0.0f32, 5e-6f32), (20.0, 2e-5), (100.0, 1e-4), (500.0, 5e-4)] {
            for mirrored in [false, true] {
                let (mut false_hits, mut missed) = (0, 0);
                for round in 0..60 {
                    // whole millimetres, each middle rounded to 32 bits on its own, as written places are
                    let side = [0; 3].map(|_| ((50.0 + 1000.0 * random()).round() / 1000.0) as f64);
                    let at = [far as f64, 0.5, 0.0].map(|x| x + (1000.0 * random()).round() as f64 / 1000.0);
                    // every third pair overlaps by the least that must still be seen
                    let over = if round % 3 == 2 { thin } else { 0.0 };
                    for (mesh, node, way) in [("box", "b", -1.0f32), ("other", "s", 1.0)] {
                        let mut m = whole.clone();
                        m.id = mesh.into();
                        let mut data = (*m.data).clone();
                        let flip = if mirrored { -1.0 } else { 1.0 };
                        let x = at[0] + f64::from(way) * (side[0] - f64::from(over)) * 0.5;
                        let mid = [x, at[1], at[2]].map(|v| v as f32);
                        for p in data.positions.iter_mut() {
                            *p = [0, 1, 2].map(|i| mid[i] + p[i] / size[i] * side[i] as f32);
                            p[0] *= flip;
                        }
                        m.data = std::sync::Arc::new(data);
                        st.state.meshes.insert(mesh.into(), m);
                        let n = st.state.nodes.get_mut(node).unwrap();
                        n.mesh_id = Some(mesh.into());
                        n.scale = [flip as _, 1.0, 1.0].into();
                    }
                    let q = r#"{"op":"query_clearance","a":"b","b":"s"}"#;
                    let got = st.apply(serde_json::from_str(q).unwrap()).data.unwrap();
                    let hit = got["interpenetrating"].as_bool().unwrap();
                    false_hits += (hit && over == 0.0) as u32;
                    missed += (!hit && over > 0.0) as u32;
                }
                if false_hits + missed > 0 {
                    wrong.push(format!("{far} m mirrored={mirrored}: {false_hits} false, {missed} missed"));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    #[test]
    fn damaged_geometry_is_unproven_and_a_few_empty_triangles_are_counted() {
        let mut st = SceneStore::new();
        for o in [BOX, NB, r#"{"op":"create_node","id":"s","mesh_id":"box","translation":[3,0,0]}"#] {
            assert!(st.apply(serde_json::from_str(o).unwrap()).ok);
        }
        let whole = st.state.meshes["box"].clone();
        let mut ask = |change: &dyn Fn(&mut reze_types::MeshData)| {
            let mut m = whole.clone();
            m.id = "other".into();
            let mut data = (*m.data).clone();
            change(&mut data);
            m.data = std::sync::Arc::new(data);
            st.state.meshes.insert("other".into(), m);
            st.state.nodes.get_mut("s").unwrap().mesh_id = Some("other".into());
            let q = r#"{"op":"query_clearance","a":"b","b":"s"}"#;
            st.apply(serde_json::from_str(q).unwrap()).data.unwrap()
        };
        let one = ask(&|d| d.indices.push([0, 0, 0]));
        assert_eq!((one["collapsed_triangles"].as_u64(), one["gap_mm"].is_number()), (Some(1), true), "{one}");
        for bad in [
            ask(&|d| d.positions[0] = [f32::NAN, 0.0, 0.0]),
            ask(&|d| d.indices.iter_mut().for_each(|t| *t = [t[0]; 3])),
        ] {
            assert_eq!(bad["status"], "unproven", "{bad}");
            assert!(bad["reason"].as_str().unwrap().contains("'s'") && bad.get("gap_mm").is_none(), "{bad}");
        }
    }

    #[test]
    fn zero_quat_and_empty_mesh_snap_do_not_nan_or_panic() {
        let mut st = SceneStore::new();
        assert!(st.apply(serde_json::from_str(BOX).unwrap()).ok);
        let mut empty = st.state.meshes["box"].clone();
        empty.id = "empty_m".into();
        empty.data = std::sync::Arc::new(reze_types::MeshData::default());
        st.state.meshes.insert("empty_m".into(), empty);
        assert!(st
            .apply(serde_json::from_str(r#"{"op":"create_node","id":"b","mesh_id":"box"}"#).unwrap())
            .ok);
        assert!(st
            .apply(serde_json::from_str(r#"{"op":"create_node","id":"e","mesh_id":"empty_m","translation":[2,3,4]}"#).unwrap())
            .ok);
        st.state.nodes.get_mut("b").unwrap().rotation = [0.0; 4];
        st.state.nodes.get_mut("e").unwrap().rotation = [0.0; 4];
        let mut changed = Vec::new();
        let res = super::handle_snap_contact(
            &mut st,
            "e",
            "b",
            reze_protocol::AnchorKind::MinY,
            reze_protocol::AnchorKind::MaxY,
            &0.0.into(),
            &mut changed,
        );
        assert!(res.is_ok(), "{:?}", res);
        let tr = st.state.nodes["e"].translation;
        assert!(tr.iter().all(|v| v.is_finite()), "non-finite translation after snap: {tr:?}");
    }
}
