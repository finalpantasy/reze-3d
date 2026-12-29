use crate::geom::DecodedMesh;
use crate::glb::{read_f32_scalar, read_mat4_f32, read_vec3_f32, read_vec4_f32_normalized, ParsedGlb};
use crate::receipt::{QaReceipt, Severity};
use crate::xform::SceneXformInfo;
use glam::{DMat4, DQuat, DVec3};
use reze_types::IntentSpec;
use std::cmp::Ordering;
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet};

#[derive(Debug, Clone)]
enum SamplerValues {
    Vec3(Vec<DVec3>),
    Quat(Vec<DQuat>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InterpMode {
    Linear,
    Step,
}

#[derive(Debug, Clone)]
struct DecodedChannel {
    path: ChannelPath,
    interp: InterpMode,
    times: Vec<f64>,
    values: SamplerValues,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ChannelPath {
    Translation,
    Rotation,
    Scale,
}

#[derive(Debug, Clone)]
struct DecodedAnim {
    name: String,
    duration_s: f64,
    channels_by_node: HashMap<usize, Vec<DecodedChannel>>,
}

#[derive(Debug, Clone)]
struct BvhNode {
    min: DVec3,
    max: DVec3,
    left: usize,
    right: usize,
    tri_start: usize,
    tri_count: usize,
}

impl BvhNode {
    fn is_leaf(&self) -> bool {
        self.tri_count > 0
    }
}

struct MeshBvh {
    nodes: Vec<BvhNode>,
    tri_indices: Vec<usize>,
}

impl MeshBvh {
    fn build(mesh: &DecodedMesh) -> Self {
        let n = mesh.triangles.len();
        let mut tri_indices: Vec<usize> = (0..n).collect();
        let mut tri_mins = Vec::with_capacity(n);
        let mut tri_maxs = Vec::with_capacity(n);
        let mut tri_centroids = Vec::with_capacity(n);

        for &[i0, i1, i2] in &mesh.triangles {
            let p0 = mesh.positions[i0 as usize];
            let p1 = mesh.positions[i1 as usize];
            let p2 = mesh.positions[i2 as usize];
            let mn = p0.min(p1).min(p2);
            let mx = p0.max(p1).max(p2);
            tri_mins.push(mn);
            tri_maxs.push(mx);
            tri_centroids.push((p0 + p1 + p2) * (1.0 / 3.0));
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

// Bound per-clip cache of immutable legacy deformed mesh/BVH results. Keys
// are base pose indices in this clip's world_samples and node indices.
// No persistent cache, no interpolation quantization, no changed BVH topology.
const POSE_MESH_CACHE_BYTES: usize = 64 * 1024 * 1024;
const POSE_MESH_CACHE_ENTRIES: usize = 4096;
type PoseMesh = std::rc::Rc<(DecodedMesh, MeshBvh)>;
#[derive(Default)]
struct PoseMeshCache {
    entries: HashMap<(usize,usize),PoseMesh>,
    bytes: usize,
}
fn pose_mesh_bytes(mesh:&DecodedMesh,bvh:&MeshBvh)->usize {
    // Account allocations by capacity plus conservative allocation/map overhead.
    256usize
        .saturating_add(mesh.name.capacity())
        .saturating_add(mesh.positions.capacity().saturating_mul(std::mem::size_of::<DVec3>()))
        .saturating_add(mesh.triangles.capacity().saturating_mul(std::mem::size_of::<[u32;3]>()))
        .saturating_add(mesh.joints.capacity().saturating_mul(std::mem::size_of::<[u16;4]>()))
        .saturating_add(mesh.weights.capacity().saturating_mul(std::mem::size_of::<[f32;4]>()))
        .saturating_add(bvh.nodes.capacity().saturating_mul(std::mem::size_of::<BvhNode>()))
        .saturating_add(bvh.tri_indices.capacity().saturating_mul(std::mem::size_of::<usize>()))
}
impl PoseMeshCache {
    fn clear(&mut self){self.entries.clear();self.bytes=0;}
    fn get_or_build(&mut self,key:Option<(usize,usize)>,build:impl FnOnce()->Option<(DecodedMesh,MeshBvh)>)->Option<PoseMesh> {
        if let Some(key)=key {
            if let Some(found)=self.entries.get(&key) {return Some(found.clone());}
        }
        let pair=std::rc::Rc::new(build()?);
        if let Some(key)=key {
            let bytes=pose_mesh_bytes(&pair.0,&pair.1);
            if self.entries.len()<POSE_MESH_CACHE_ENTRIES && self.bytes.saturating_add(bytes)<=POSE_MESH_CACHE_BYTES {
                self.bytes+=bytes;
                self.entries.insert(key,pair.clone());
            }
        }
        // Exceeding cache budget simply uses the exact freshly built result.
        Some(pair)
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
        // Min-heap by dist_sq
        other
            .dist_sq
            .partial_cmp(&self.dist_sq)
            .unwrap_or(Ordering::Equal)
    }
}

#[inline]
fn world_aabb(min: DVec3, max: DVec3, mat: &DMat4) -> (DVec3, DVec3) {
    let c = (min + max) * 0.5;
    let h = (max - min) * 0.5;
    let wc = mat.transform_point3(c);
    let wh = DVec3::new(
        mat.x_axis.x.abs() * h.x + mat.y_axis.x.abs() * h.y + mat.z_axis.x.abs() * h.z,
        mat.x_axis.y.abs() * h.x + mat.y_axis.y.abs() * h.y + mat.z_axis.y.abs() * h.z,
        mat.x_axis.z.abs() * h.x + mat.y_axis.z.abs() * h.y + mat.z_axis.z.abs() * h.z,
    );
    (wc - wh, wc + wh)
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

// Exact zero-distance AABB candidates, in the same original index order as
// stable sort_by(total_cmp) over all distances. This is only an accelerator:
// if finite/ordered bounds or work limits cannot be established, return None
// and use the legacy full candidate scan. A zero d² includes underflow cases.
fn zero_aabb_candidates(bounds: &[(DVec3,DVec3)]) -> Option<Vec<Vec<usize>>> {
    if bounds.iter().any(|(lo,hi)| !lo.is_finite() || !hi.is_finite() ||
        (0..3).any(|k| lo[k] > hi[k])) { return None; }
    let mut order: Vec<_> = (0..bounds.len()).collect();
    order.sort_by(|&a,&b| bounds[a].0.x.total_cmp(&bounds[b].0.x));
    let mut active = Vec::<usize>::new();
    let mut result = vec![Vec::<usize>::new(); bounds.len()];
    let mut work = 0usize;
    let mut edges = 0usize;
    for i in order {
        let (lo,hi) = bounds[i];
        active.retain(|&j| {
            let gap = lo.x - bounds[j].1.x;
            !(gap > 0.0 && gap * gap > 0.0)
        });
        work = work.checked_add(active.len())?;
        if work > 20_000_000 { return None; }
        for &j in &active {
            if aabb_dist_sq(lo,hi,bounds[j].0,bounds[j].1) == 0.0 {
                edges = edges.checked_add(1)?;
                if edges > 1_000_000 { return None; }
                result[i].push(j);
                result[j].push(i);
            }
        }
        active.push(i);
    }
    for list in &mut result { list.sort_unstable(); }
    Some(result)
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

    let eps = 1e-11 * len_sq.sqrt();
    max_a < min_b - eps || max_b < min_a - eps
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

    if sat_axis_separates(na, a0, a1, a2, b0, b1, b2) {
        return false;
    }
    if sat_axis_separates(nb, a0, a1, a2, b0, b1, b2) {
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

    // Handle coplanar triangles cleanly by testing edge normals in-plane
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

// Exact point-to-triangle squared distance (Christer Ericson, Real-Time Collision Detection)
fn point_tri_dist_sq(p: DVec3, a: DVec3, b: DVec3, c: DVec3) -> f64 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;

    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return ap.length_squared();
    }

    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return bp.length_squared();
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        let closest = a + ab * v;
        return (p - closest).length_squared();
    }

    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return cp.length_squared();
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        let closest = a + ac * w;
        return (p - closest).length_squared();
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        let closest = b + (c - b) * w;
        return (p - closest).length_squared();
    }

    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    let closest = a + ab * v + ac * w;
    (p - closest).length_squared()
}

// Exact segment-to-segment squared distance (Christer Ericson)
fn seg_seg_dist_sq(p1: DVec3, q1: DVec3, p2: DVec3, q2: DVec3) -> f64 {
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
    (c1 - c2).length_squared()
}

fn tri_tri_dist_sq_and_hit_with_lower(
    a0: DVec3,
    a1: DVec3,
    a2: DVec3,
    b0: DVec3,
    b1: DVec3,
    b2: DVec3,
    aabb_lower_sq:f64,
) -> (f64, bool) {
    if aabb_lower_sq <= 1e-20 && tri_tri_intersect_sat(a0, a1, a2, b0, b1, b2) {
        return (0.0, true);
    }

    let mut d2 = point_tri_dist_sq(a0, b0, b1, b2);
    d2 = d2.min(point_tri_dist_sq(a1, b0, b1, b2));
    d2 = d2.min(point_tri_dist_sq(a2, b0, b1, b2));
    d2 = d2.min(point_tri_dist_sq(b0, a0, a1, a2));
    d2 = d2.min(point_tri_dist_sq(b1, a0, a1, a2));
    d2 = d2.min(point_tri_dist_sq(b2, a0, a1, a2));

    let ea = [(a0, a1), (a1, a2), (a2, a0)];
    let eb = [(b0, b1), (b1, b2), (b2, b0)];
    for &(pa, qa) in &ea {
        for &(pb, qb) in &eb {
            d2 = d2.min(seg_seg_dist_sq(pa, qa, pb, qb));
        }
    }
    (d2, false)
}


#[cfg(test)]
fn tri_tri_dist_sq_and_hit(a0:DVec3,a1:DVec3,a2:DVec3,b0:DVec3,b1:DVec3,b2:DVec3)->(f64,bool){
    let min_a=a0.min(a1).min(a2);let max_a=a0.max(a1).max(a2);
    let min_b=b0.min(b1).min(b2);let max_b=b0.max(b1).max(b2);
    tri_tri_dist_sq_and_hit_with_lower(a0,a1,a2,b0,b1,b2,aabb_dist_sq(min_a,max_a,min_b,max_b))
}

// Query-local exact transform reuse. Cache only the results of the original
// f64 transform/min/max arithmetic; do not replace identity with a shortcut,
// change BVH topology, heap order, leaf order, or distance/tie decisions.
const QUERY_TRI_CACHE_BYTES:usize=1024*1024;
const QUERY_BOX_CACHE_BYTES:usize=512*1024;
struct QueryIndexCache<T:Copy>{
    slots:Vec<Option<T>>,
    scratch:Option<T>,
}
impl<T:Copy> QueryIndexCache<T>{
    fn new(len:usize,limit:usize)->Self{
        let mut out=Self{slots:Vec::new(),scratch:None};
        let unit=std::mem::size_of::<Option<T>>();
        if len.checked_mul(unit).is_some_and(|n|n<=limit)
            && out.slots.try_reserve_exact(len).is_ok()
            && out.slots.capacity().checked_mul(unit).is_some_and(|n|n<=limit){
            out.slots.resize(len,None);
        }else{
            // Failed/oversized allocation: exact original fresh computation.
            out.slots=Vec::new();
        }
        out
    }
    #[inline(always)]
    fn get(&mut self,i:usize,compute:impl FnOnce()->T)->&T{
        if self.slots.is_empty(){
            self.scratch=Some(compute());
            return self.scratch.as_ref().unwrap();
        }
        self.slots[i].get_or_insert_with(compute)
    }
}
#[derive(Clone,Copy)]
struct WorldTriangle {
    min:DVec3,max:DVec3,p0:DVec3,p1:DVec3,p2:DVec3,
}
#[inline(always)]
fn transform_triangle(mesh:&DecodedMesh,mat:&DMat4,i:usize)->WorldTriangle{
    let t=mesh.triangles[i];
    let p0=mat.transform_point3(mesh.positions[t[0] as usize]);
    let p1=mat.transform_point3(mesh.positions[t[1] as usize]);
    let p2=mat.transform_point3(mesh.positions[t[2] as usize]);
    let min=p0.min(p1).min(p2);
    let max=p0.max(p1).max(p2);
    WorldTriangle{p0,p1,p2,min,max}
}
fn mesh_pair_distance(
    mesh_a: &DecodedMesh,
    bvh_a: &MeshBvh,
    mat_a: &DMat4,
    mesh_b: &DecodedMesh,
    bvh_b: &MeshBvh,
    mat_b: &DMat4,
) -> (f64, bool) {
    if bvh_a.nodes.is_empty() || bvh_b.nodes.is_empty() {
        return (f64::INFINITY, false);
    }

    let mut best_sq = f64::INFINITY;
    let mut hit = false;
    let mut heap = BinaryHeap::new();
    let mut tri_cache_a=QueryIndexCache::<WorldTriangle>::new(mesh_a.triangles.len(),QUERY_TRI_CACHE_BYTES);
    let mut tri_cache_b=QueryIndexCache::<WorldTriangle>::new(mesh_b.triangles.len(),QUERY_TRI_CACHE_BYTES);
    let mut box_cache_a=QueryIndexCache::<(DVec3,DVec3)>::new(bvh_a.nodes.len(),QUERY_BOX_CACHE_BYTES);
    let mut box_cache_b=QueryIndexCache::<(DVec3,DVec3)>::new(bvh_b.nodes.len(),QUERY_BOX_CACHE_BYTES);

    let (wa_min, wa_max) = *box_cache_a.get(0,||world_aabb(bvh_a.nodes[0].min, bvh_a.nodes[0].max, mat_a));
    let (wb_min, wb_max) = *box_cache_b.get(0,||world_aabb(bvh_b.nodes[0].min, bvh_b.nodes[0].max, mat_b));
    heap.push(HeapItem {
        dist_sq: aabb_dist_sq(wa_min, wa_max, wb_min, wb_max),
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
                let a=tri_cache_a.get(tai,||transform_triangle(mesh_a,mat_a,tai));


                for &tbi in &bvh_b.tri_indices[nb.tri_start..nb.tri_start + nb.tri_count] {
                    let b=tri_cache_b.get(tbi,||transform_triangle(mesh_b,mat_b,tbi));
                    let lower=aabb_dist_sq(a.min,a.max,b.min,b.max);
                    if lower >= best_sq {
                        continue;
                    }
                    let (d2, tri_hit) = tri_tri_dist_sq_and_hit_with_lower(a.p0,a.p1,a.p2,b.p0,b.p1,b.p2,lower);
                    if tri_hit {
                        return (0.0, true);
                    }
                    if d2 < best_sq {
                        best_sq = d2;
                        hit = false;
                    }
                }
            }
        } else {
            let split_a = !na.is_leaf()
                && (nb.is_leaf()
                    || (na.max - na.min).length_squared() >= (nb.max - nb.min).length_squared());
            if split_a {
                let (wb_min, wb_max) = *box_cache_b.get(item.b_node,||world_aabb(nb.min, nb.max, mat_b));
                for child in [na.left, na.right] {
                    let nc = &bvh_a.nodes[child];
                    let (wc_min, wc_max) = *box_cache_a.get(child,||world_aabb(nc.min, nc.max, mat_a));
                    let d2 = aabb_dist_sq(wc_min, wc_max, wb_min, wb_max);
                    if d2 < best_sq {
                        heap.push(HeapItem {
                            dist_sq: d2,
                            a_node: child,
                            b_node: item.b_node,
                        });
                    }
                }
            } else {
                let (wa_min, wa_max) = *box_cache_a.get(item.a_node,||world_aabb(na.min, na.max, mat_a));
                for child in [nb.left, nb.right] {
                    let nc = &bvh_b.nodes[child];
                    let (wc_min, wc_max) = *box_cache_b.get(child,||world_aabb(nc.min, nc.max, mat_b));
                    let d2 = aabb_dist_sq(wa_min, wa_max, wc_min, wc_max);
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

    (best_sq.sqrt(), hit)
}

#[inline]
fn ray_intersects_aabb(
    origin: DVec3,
    inv_dir: DVec3,
    min: DVec3,
    max: DVec3,
    epsilon: f64,
) -> bool {
    let padding = DVec3::splat(epsilon);
    if inv_dir.is_finite() {
        let t0 = (min - padding - origin) * inv_dir;
        let t1 = (max + padding - origin) * inv_dir;
        let t_near = t0.min(t1).max_element().max(0.0);
        let t_far = t0.max(t1).min_element();
        return t_far >= t_near;
    }

    // Axis-aligned rays have infinite inverse components. Handle those slabs
    // explicitly so a ray on a shared edge does not depend on 0 * infinity.
    let mut t_near: f64 = 0.0;
    let mut t_far = f64::INFINITY;
    for axis in 0..3 {
        let slab_min = min[axis] - epsilon;
        let slab_max = max[axis] + epsilon;
        let inv_axis = inv_dir[axis];
        if inv_axis.is_infinite() {
            if origin[axis] < slab_min || origin[axis] > slab_max {
                return false;
            }
            continue;
        }
        if !inv_axis.is_finite() {
            return false;
        }

        let t0 = (slab_min - origin[axis]) * inv_axis;
        let t1 = (slab_max - origin[axis]) * inv_axis;
        t_near = t_near.max(t0.min(t1));
        t_far = t_far.min(t0.max(t1));
        if t_far < t_near {
            return false;
        }
    }
    true
}

#[inline]
fn point_ray_epsilon(p: DVec3, bvh: &MeshBvh) -> Option<f64> {
    let root = bvh.nodes.first()?;
    let coordinate_scale = p
        .abs()
        .max_element()
        .max(root.min.abs().max_element())
        .max(root.max.abs().max_element())
        .max(1.0);
    Some(coordinate_scale * (32.0 * f64::EPSILON))
}

fn ray_crossings_bvh(mesh: &DecodedMesh, bvh: &MeshBvh, p: DVec3, d: DVec3, epsilon: f64) -> usize {
    if bvh.nodes.is_empty() {
        return 0;
    }
    let inv_dir = DVec3::ONE / d;
    let mut crossings = 0usize;
    // MeshBvh is median-split, so its depth is bounded by the bit width of
    // the triangle count. A fixed stack avoids a heap allocation per ray.
    let mut stack = [0usize; 64];
    let mut stack_len = 1;
    while stack_len > 0 {
        stack_len -= 1;
        let node = &bvh.nodes[stack[stack_len]];
        if !ray_intersects_aabb(p, inv_dir, node.min, node.max, epsilon) {
            continue;
        }

        if node.is_leaf() {
            for &tri_index in &bvh.tri_indices[node.tri_start..node.tri_start + node.tri_count] {
                let t = mesh.triangles[tri_index];
                let a = mesh.positions[t[0] as usize];
                let e1 = mesh.positions[t[1] as usize] - a;
                let e2 = mesh.positions[t[2] as usize] - a;
                let h = d.cross(e2);
                let det = e1.dot(h);
                if det.abs() < 1e-18 {
                    continue;
                }
                let s = p - a;
                let u = s.dot(h) / det;
                let q = s.cross(e1);
                let v = d.dot(q) / det;
                if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && e2.dot(q) / det > 0.0 {
                    crossings += 1;
                }
            }
        } else {
            debug_assert!(stack_len + 2 <= stack.len());
            stack[stack_len] = node.left;
            stack[stack_len + 1] = node.right;
            stack_len += 2;
        }
    }
    crossings
}

/// True when point `p` (local to a watertight mesh) is inside it: odd crossings on two of three skew rays.
fn point_inside(mesh: &DecodedMesh, bvh: &MeshBvh, p: DVec3) -> bool {
    if !p.is_finite() || p.cmplt(mesh.local_aabb_min).any() || p.cmpgt(mesh.local_aabb_max).any() {
        return false;
    }
    let Some(epsilon) = point_ray_epsilon(p, bvh) else {
        return false;
    };
    let dirs = [
        DVec3::new(0.8017, 0.2673, 0.5345),
        DVec3::new(-0.3015, 0.9045, 0.3017),
        DVec3::new(0.1826, -0.3651, 0.9129),
    ];
    let mut votes = 0;
    for d in dirs {
        let crossings = ray_crossings_bvh(mesh, bvh, p, d, epsilon);
        votes += crossings % 2;
    }
    votes >= 2
}

/// Surfaces that never touch can still be one solid swallowed by another.
fn one_inside_other(
    a: &DecodedMesh,
    bvh_a: &MeshBvh,
    ma: &DMat4,
    b: &DecodedMesh,
    bvh_b: &MeshBvh,
    mb: &DMat4,
) -> bool {
    let inside =
        |inner: &DecodedMesh, mi: &DMat4, outer: &DecodedMesh, outer_bvh: &MeshBvh, mo: &DMat4| {
            outer.welded_boundary_edges == 0
                && mo.determinant().abs() > 1e-18
                && inner.positions.first().is_some_and(|p| {
                    point_inside(
                        outer,
                        outer_bvh,
                        mo.inverse().transform_point3(mi.transform_point3(*p)),
                    )
                })
        };
    inside(a, ma, b, bvh_b, mb) || inside(b, mb, a, bvh_a, ma)
}

fn decode_animations(parsed: &ParsedGlb<'_>, receipt: &mut QaReceipt) -> Vec<DecodedAnim> {
    let root = &parsed.root;
    let mut out = Vec::new();

    for (ai, anim) in root.animations.iter().enumerate() {
        let aname = anim
            .name
            .clone()
            .unwrap_or_else(|| format!("animation[{ai}]"));
        let mut channels_by_node: HashMap<usize, Vec<DecodedChannel>> = HashMap::new();
        let mut seen_tracks: HashSet<(usize, ChannelPath)> = HashSet::new();
        let mut max_time = 0.0f64;

        for (ci, ch) in anim.channels.iter().enumerate() {
            let subject = format!("{aname}.channel[{ci}]");
            let Some(node_idx) = ch.target.node else {
                receipt.add_finding(
                    Severity::Review,
                    "ANIM_CHANNEL_NO_TARGET_NODE",
                    &subject,
                    "animation channel has no target node",
                );
                continue;
            };
            if node_idx >= root.nodes.len() {
                receipt.add_finding(
                    Severity::Fail,
                    "ANIM_INVALID_TARGET_NODE",
                    &subject,
                    format!("target node {node_idx} out of bounds ({})", root.nodes.len()),
                );
                continue;
            }
            let path = match ch.target.path.as_str() {
                "translation" => ChannelPath::Translation,
                "rotation" => ChannelPath::Rotation,
                "scale" => ChannelPath::Scale,
                other => {
                    receipt.add_finding(
                        Severity::Fail,
                        "ANIM_UNSUPPORTED_PATH",
                        &subject,
                        format!("unsupported animation target path '{other}'"),
                    );
                    continue;
                }
            };
            if !seen_tracks.insert((node_idx, path)) {
                receipt.add_finding(
                    Severity::Fail,
                    "ANIM_DUPLICATE_TRACK",
                    &subject,
                    format!("duplicate track for node {node_idx} path {:?}", path),
                );
                continue;
            }
            let Some(sampler) = anim.samplers.get(ch.sampler) else {
                receipt.add_finding(
                    Severity::Fail,
                    "ANIM_INVALID_SAMPLER_INDEX",
                    &subject,
                    format!("sampler {} out of bounds", ch.sampler),
                );
                continue;
            };

            let interp = match sampler.interpolation.as_deref() {
                None | Some("LINEAR") => InterpMode::Linear,
                Some("STEP") => InterpMode::Step,
                Some(other) => {
                    receipt.add_finding(
                        Severity::Fail,
                        "ANIM_UNSUPPORTED_INTERPOLATION",
                        &subject,
                        format!("unsupported interpolation '{other}'"),
                    );
                    continue;
                }
            };

            let times_f32 = match read_f32_scalar(parsed, sampler.input) {
                Ok(t) => t,
                Err(e) => {
                    receipt.add_finding(Severity::Fail, "ANIM_INVALID_INPUT_BUFFER", &subject, e);
                    continue;
                }
            };
            if times_f32.is_empty() {
                receipt.add_finding(
                    Severity::Fail,
                    "ANIM_EMPTY_KEYFRAMES",
                    &subject,
                    "sampler input has 0 keyframes",
                );
                continue;
            }
            let times: Vec<f64> = times_f32.iter().map(|&t| t as f64).collect();
            let mut non_inc = false;
            for w in times.windows(2) {
                if w[1] <= w[0] {
                    non_inc = true;
                    break;
                }
            }
            if non_inc || times[0] < 0.0 {
                receipt.add_finding(
                    Severity::Fail,
                    "ANIM_NON_INCREASING_TIMESTAMPS",
                    &subject,
                    "sampler timestamps must be >= 0 and strictly increasing",
                );
            }
            if let Some(&last_t) = times.last() {
                if last_t > max_time {
                    max_time = last_t;
                }
            }

            let values = match path {
                ChannelPath::Translation | ChannelPath::Scale => {
                    match read_vec3_f32(parsed, sampler.output) {
                        Ok(vs) => {
                            if vs.len() != times.len() {
                                receipt.add_finding(
                                    Severity::Fail,
                                    "ANIM_KEYFRAME_COUNT_MISMATCH",
                                    &subject,
                                    format!("output len {} != input len {}", vs.len(), times.len()),
                                );
                                continue;
                            }
                            if path == ChannelPath::Scale
                                && vs.iter().any(|s| s[0] <= 1e-9 || s[1] <= 1e-9 || s[2] <= 1e-9)
                            {
                                receipt.add_finding(
                                    Severity::Fail,
                                    "ANIM_ZERO_OR_NEGATIVE_SCALE",
                                    &subject,
                                    "scale keyframe contains zero or negative component",
                                );
                            }
                            SamplerValues::Vec3(
                                vs.into_iter()
                                    .map(|v| DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64))
                                    .collect(),
                            )
                        }
                        Err(e) => {
                            receipt.add_finding(
                                Severity::Fail,
                                "ANIM_INVALID_OUTPUT_BUFFER",
                                &subject,
                                e,
                            );
                            continue;
                        }
                    }
                }
                ChannelPath::Rotation => match read_vec4_f32_normalized(parsed, sampler.output) {
                    Ok(qs) => {
                        if qs.len() != times.len() {
                            receipt.add_finding(
                                Severity::Fail,
                                "ANIM_KEYFRAME_COUNT_MISMATCH",
                                &subject,
                                format!("output len {} != input len {}", qs.len(), times.len()),
                            );
                            continue;
                        }
                        let mut bad_q = 0usize;
                        let mut out_q = Vec::with_capacity(qs.len());
                        for q in qs {
                            let len = (q[0] as f64).powi(2)
                                + (q[1] as f64).powi(2)
                                + (q[2] as f64).powi(2)
                                + (q[3] as f64).powi(2);
                            let sqrt_len = len.sqrt();
                            if (sqrt_len - 1.0).abs() > 1e-3 || sqrt_len == 0.0 {
                                bad_q += 1;
                                out_q.push(DQuat::IDENTITY);
                            } else {
                                out_q.push(
                                    DQuat::from_xyzw(
                                        q[0] as f64,
                                        q[1] as f64,
                                        q[2] as f64,
                                        q[3] as f64,
                                    )
                                    .normalize(),
                                );
                            }
                        }
                        if bad_q > 0 {
                            receipt.add_finding(
                                Severity::Fail,
                                "ANIM_NON_UNIT_QUATERNION",
                                &subject,
                                format!("{bad_q} rotation keyframes are non-unit quaternions"),
                            );
                        }
                        SamplerValues::Quat(out_q)
                    }
                    Err(e) => {
                        receipt.add_finding(
                            Severity::Fail,
                            "ANIM_INVALID_OUTPUT_BUFFER",
                            &subject,
                            e,
                        );
                        continue;
                    }
                },
            };

            channels_by_node.entry(node_idx).or_default().push(DecodedChannel {
                path,
                interp,
                times,
                values,
            });
        }

        out.push(DecodedAnim {
            name: aname,
            duration_s: max_time,
            channels_by_node,
        });
    }

    out
}

fn eval_vec3(times: &[f64], vals: &[DVec3], interp: InterpMode, t: f64) -> DVec3 {
    if t <= times[0] || times.len() == 1 {
        return vals[0];
    }
    let last = times.len() - 1;
    if t >= times[last] {
        return vals[last];
    }
    let idx = times.partition_point(|&kt| kt <= t).saturating_sub(1);
    if interp == InterpMode::Step {
        return vals[idx];
    }
    let t0 = times[idx];
    let t1 = times[idx + 1];
    let alpha = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
    vals[idx].lerp(vals[idx + 1], alpha)
}

fn eval_quat(times: &[f64], vals: &[DQuat], interp: InterpMode, t: f64) -> DQuat {
    if t <= times[0] || times.len() == 1 {
        return vals[0];
    }
    let last = times.len() - 1;
    if t >= times[last] {
        return vals[last];
    }
    let idx = times.partition_point(|&kt| kt <= t).saturating_sub(1);
    if interp == InterpMode::Step {
        return vals[idx];
    }
    let t0 = times[idx];
    let t1 = times[idx + 1];
    let alpha = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
    vals[idx].slerp(vals[idx + 1], alpha)
}

fn eval_world_mats_at(
    parsed: &ParsedGlb<'_>,
    xform: &SceneXformInfo,
    anim: Option<&DecodedAnim>,
    t: f64,
) -> Vec<DMat4> {
    let n = parsed.root.nodes.len();
    let mut local_mats = Vec::with_capacity(n);
    for (ni, base) in xform.node_trs.iter().enumerate() {
        let mut trans = base.translation;
        let mut rot = base.rotation;
        let mut scale = base.scale;
        let mut overridden = false;
        if let Some(a) = anim {
            if let Some(chs) = a.channels_by_node.get(&ni) {
                overridden = true;
                for ch in chs {
                    match (&ch.path, &ch.values) {
                        (ChannelPath::Translation, SamplerValues::Vec3(vs)) => {
                            trans = eval_vec3(&ch.times, vs, ch.interp, t);
                        }
                        (ChannelPath::Scale, SamplerValues::Vec3(vs)) => {
                            scale = eval_vec3(&ch.times, vs, ch.interp, t);
                        }
                        (ChannelPath::Rotation, SamplerValues::Quat(qs)) => {
                            rot = eval_quat(&ch.times, qs, ch.interp, t);
                        }
                        _ => {}
                    }
                }
            }
        }
        if !overridden && base.raw_matrix.is_some() {
            local_mats.push(base.raw_matrix.unwrap());
        } else {
            local_mats.push(DMat4::from_scale_rotation_translation(scale, rot, trans));
        }
    }

    let mut world_mats = vec![DMat4::IDENTITY; n];
    let mut visited = vec![false; n];
    fn dfs(
        u: usize,
        pmat: DMat4,
        nodes: &[crate::glb::GltfNode],
        local: &[DMat4],
        visited: &mut [bool],
        world: &mut [DMat4],
    ) {
        if u >= nodes.len() || visited[u] {
            return;
        }
        visited[u] = true;
        let w = pmat * local[u];
        world[u] = w;
        for &c in &nodes[u].children {
            dfs(c, w, nodes, local, visited, world);
        }
    }

    for &r in &xform.roots {
        dfs(
            r,
            DMat4::IDENTITY,
            &parsed.root.nodes,
            &local_mats,
            &mut visited,
            &mut world_mats,
        );
    }
    world_mats
}

fn resolve_part_mesh_nodes(
    part_name: &str,
    parsed: &ParsedGlb<'_>,
    xform: &SceneXformInfo,
) -> Result<Vec<usize>,crate::xform::SelectorError> {
    use crate::xform::{select_literal_or_explicit,unique_name_selector,SelectorError};
    let nodes=&parsed.root.nodes;
    let direct=select_literal_or_explicit(nodes,&xform.parents,&xform.roots,part_name)?;
    // Preserve legacy geom-first resolution for ordinary names. Explicit
    // references select precisely that index, unless an exact literal exists.
    let explicit=part_name.starts_with("@node:")||part_name.starts_with("@path:");
    let literal=unique_name_selector(nodes,&xform.parents,part_name)?.is_some();
    let chosen=if explicit&&!literal {direct} else {
        let geom_name=format!("{part_name}__geom");
        unique_name_selector(nodes,&xform.parents,&geom_name)?.filter(|&gi|nodes[gi].mesh.is_some()).or(direct)
    };
    if let Some(ni)=chosen {
        let ni=crate::xform::require_active_selector(nodes,&xform.parents,&xform.roots,part_name,ni)?;
        let graph_error=|message:String|SelectorError{code:"INTENT_PART_SELECTOR_INVALID_GRAPH",message};
        let node=nodes.get(ni).ok_or_else(||graph_error(format!("selector node index {ni} out of bounds")))?;
        if node.mesh.is_some(){return Ok(vec![ni])}
        let mut out=Vec::new();let mut stack=vec![ni];let mut seen=HashSet::new();
        while let Some(u)=stack.pop() {
            let node=nodes.get(u).ok_or_else(||graph_error(format!("group child index {u} out of bounds")))?;
            if !seen.insert(u){return Err(graph_error(format!("group traversal repeats node index {u} (cycle or repeated descendant)")))}
            if node.mesh.is_some(){out.push(u)}
            for &c in &node.children{stack.push(c)}
        }
        return Ok(out)
    }
    Ok(Vec::new())
}
fn resolve_checked_pair_endpoint(
    part_name:&str,parsed:&ParsedGlb<'_>,xform:&SceneXformInfo,receipt:&mut QaReceipt
)->Option<Vec<usize>> {
    match resolve_part_mesh_nodes(part_name,parsed,xform) {
        Ok(nodes)=>Some(nodes),
        Err(reason)=>{crate::xform::report_selector_error(receipt,part_name,reason);None}
    }
}

#[cfg(test)]
mod group_selector_integrity_tests {
    use super::*;
    use serde_json::json;
    fn resolve(mut nodes:serde_json::Value)->Result<Vec<usize>,String> {
        nodes[0]["name"]=json!("group");
        let root=serde_json::from_value(json!({"asset":{"version":"2.0"},"nodes":nodes})).unwrap();
        let parsed=ParsedGlb{root,buffers:Vec::new(),bin_chunk:None};
        let xform=SceneXformInfo{node_trs:Vec::new(),parents:Vec::new(),roots:vec![0],
            rest_world_mats:Vec::new(),name_to_index:HashMap::from([("group".to_string(),0)])};
        resolve_part_mesh_nodes("group",&parsed,&xform).map_err(|e|e.message)
    }
    #[test]
    fn malformed_group_rejects_entire_traversal_without_partial_mesh_list() {
        assert!(resolve(json!([{"children":[1,99]},{"mesh":0}])).unwrap_err().contains("out of bounds"));
        assert!(resolve(json!([{"children":[99,1]},{"mesh":0}])).is_err());
        assert!(resolve(json!([{"children":[1,1]},{"mesh":0}])).unwrap_err().contains("repeats"));
        assert!(resolve(json!([{"children":[1]},{"children":[0,2]},{"mesh":0}])).is_err());
        assert!(resolve(json!([{"children":[1,2]},{"children":[3]},{"children":[3]},{"mesh":0}])).is_err());
    }
    #[test]
    fn valid_nested_group_keeps_legacy_lifo_order() {
        assert_eq!(resolve(json!([{"children":[1,2]},{"mesh":0},{"children":[3,4]},{"mesh":0},{"mesh":0}])).unwrap(),vec![4,3,1]);
        assert_eq!(resolve(json!([{"mesh":0,"children":[99]}])).unwrap(),vec![0]);
    }
}


/// Group selectors may include the other endpoint's mesh descendants. A
/// shared node would be compared against itself, producing a false contact
/// pass or a false clearance collision. Require disjoint node identities,
/// not disjoint mesh definitions (different instances of one mesh are valid).
fn pair_nodes_overlap(
    a_nodes: &[usize],
    b_nodes: &[usize],
    parsed: &ParsedGlb<'_>,
    receipt: &mut QaReceipt,
    pair_kind: &str,
    a: &str,
    b: &str,
) -> bool {
    let b_set: HashSet<usize> = b_nodes.iter().copied().collect();
    let mut shared: Vec<usize> = a_nodes
        .iter()
        .copied()
        .filter(|ni| b_set.contains(ni))
        .collect();
    if shared.is_empty() {
        return false;
    }
    shared.sort_unstable();
    shared.dedup();
    let shared_labels = shared
        .iter()
        .map(|&ni| format!(
            "{} (node #{ni})",
            parsed.root.nodes[ni].name.as_deref().unwrap_or("<unnamed>")
        ))
        .collect::<Vec<_>>()
        .join(", ");
    receipt.add_finding(
        Severity::Fail,
        "INTENT_PAIR_NODE_OVERLAP",
        format!("{a}:{b}"),
        format!(
            "{pair_kind} pair endpoints resolve to shared mesh nodes: {shared_labels}; select disjoint physical parts"
        ),
    );
    true
}

#[derive(Debug, Clone)]
struct DecodedSkin {
    joints: Vec<usize>,
    ibms: Vec<DMat4>,
}

fn decode_skins(parsed: &ParsedGlb<'_>) -> Vec<Option<DecodedSkin>> {
    parsed
        .root
        .skins
        .iter()
        .map(|skin| {
            if skin.joints.is_empty() {
                return None;
            }
            let ibms = if let Some(ibm_acc) = skin.inverse_bind_matrices {
                let raw = read_mat4_f32(parsed, ibm_acc).ok()?;
                if raw.len() != skin.joints.len() {
                    return None;
                }
                raw.into_iter()
                    .map(|m| DMat4::from_cols_array(&m.map(|v| v as f64)))
                    .collect()
            } else {
                vec![DMat4::IDENTITY; skin.joints.len()]
            };
            Some(DecodedSkin {
                joints: skin.joints.clone(),
                ibms,
            })
        })
        .collect()
}

fn deform_skinned_mesh(
    mesh: &DecodedMesh,
    skin: &DecodedSkin,
    world_mats: &[DMat4],
) -> Option<DecodedMesh> {
    if mesh.joints.len() != mesh.positions.len()
        || mesh.weights.len() != mesh.positions.len()
        || mesh.positions.is_empty()
    {
        return None;
    }
    let joint_mats: Vec<DMat4> = skin
        .joints
        .iter()
        .zip(skin.ibms.iter())
        .map(|(&jn, &ibm)| {
            world_mats
                .get(jn)
                .copied()
                .unwrap_or(DMat4::IDENTITY)
                * ibm
        })
        .collect();

    let mut out_pos = Vec::with_capacity(mesh.positions.len());
    let mut bmin = DVec3::splat(f64::INFINITY);
    let mut bmax = DVec3::splat(f64::NEG_INFINITY);

    for (vi, &p) in mesh.positions.iter().enumerate() {
        let j = mesh.joints[vi];
        let w = mesh.weights[vi];
        let mut acc = DVec3::ZERO;
        let mut wsum = 0.0f64;
        for k in 0..4 {
            let wk = w[k] as f64;
            if wk > 0.0 {
                let ji = j[k] as usize;
                let jm = joint_mats.get(ji).copied().unwrap_or(DMat4::IDENTITY);
                acc += jm.transform_point3(p) * wk;
                wsum += wk;
            }
        }
        let deformed = if wsum > 1e-9 { acc } else { p };
        if deformed.is_finite() {
            bmin = bmin.min(deformed);
            bmax = bmax.max(deformed);
        }
        out_pos.push(deformed);
    }

    Some(DecodedMesh {
        mesh_index: mesh.mesh_index,
        name: mesh.name.clone(),
        positions: out_pos,
        triangles: mesh.triangles.clone(),
        joints: Vec::new(),
        weights: Vec::new(),
        local_aabb_min: bmin,
        local_aabb_max: bmax,
        signed_volume: mesh.signed_volume,
        welded_boundary_edges: mesh.welded_boundary_edges,
    })
}

fn weld_positions_local(positions: &[DVec3], weld_tol: f64) -> Vec<u32> {
    let inv_cell = 1.0 / weld_tol.max(1e-9);
    let tol_sq = weld_tol * weld_tol;
    let mut grid: HashMap<(i64, i64, i64), Vec<(u32, DVec3)>> =
        HashMap::with_capacity(positions.len());
    let mut welded = Vec::with_capacity(positions.len());
    let mut next_id = 0u32;

    for &p in positions {
        let cx = (p.x * inv_cell).round() as i64;
        let cy = (p.y * inv_cell).round() as i64;
        let cz = (p.z * inv_cell).round() as i64;

        let mut found: Option<u32> = None;
        'outer: for dx in -1..=1 {
            // Same saturated-cell safety as geometry welding: neighbors
            // beyond the representable integer grid do not exist.
            let Some(nx) = cx.checked_add(dx) else { continue };
            for dy in -1..=1 {
                let Some(ny) = cy.checked_add(dy) else { continue };
                for dz in -1..=1 {
                    let Some(nz) = cz.checked_add(dz) else { continue };
                    if let Some(bucket) = grid.get(&(nx, ny, nz)) {
                        for &(wid, wp) in bucket {
                            if (p - wp).length_squared() <= tol_sq {
                                found = Some(wid);
                                break 'outer;
                            }
                        }
                    }
                }
            }
        }

        if let Some(wid) = found {
            welded.push(wid);
        } else {
            let wid = next_id;
            next_id += 1;
            grid.entry((cx, cy, cz)).or_default().push((wid, p));
            welded.push(wid);
        }
    }

    welded
}

#[cfg(test)]
mod motion_weld_neighbor_overflow_tests {
    use super::*;
    #[test]
    fn saturated_local_cells_preserve_representative_and_do_not_panic() {
        for x in [i64::MIN as f64,i64::MAX as f64,-1e30,1e30] {
            let p=[DVec3::new(x,0.0,0.0),DVec3::new(x,2.0,0.0),DVec3::new(x,0.5,0.0)];
            assert_eq!(weld_positions_local(&p,1.0),vec![0,1,0]);
        }
    }
    #[test]
    fn motion_weld_keeps_neighbor_and_same_cell_ties() {
        let p=[DVec3::new(0.75,0.0,0.0),DVec3::new(-0.75,0.0,0.0),DVec3::ZERO];
        assert_eq!(weld_positions_local(&p,1.0),vec![0,1,1]);
        let p=[DVec3::splat(-0.49),DVec3::splat(0.49),DVec3::ZERO];
        assert_eq!(weld_positions_local(&p,1.0),vec![0,1,0]);
    }
}

fn dsu_find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

fn dsu_union(parent: &mut [usize], a: usize, b: usize) {
    let ra = dsu_find(parent, a);
    let rb = dsu_find(parent, b);
    if ra != rb {
        parent[rb] = ra;
    }
}

fn split_mesh_connected_components(mesh: &DecodedMesh, base_name: &str) -> Vec<(String, DecodedMesh)> {
    if mesh.triangles.is_empty() || mesh.positions.is_empty() {
        return vec![(base_name.to_string(), mesh.clone())];
    }

    let diag = (mesh.local_aabb_max - mesh.local_aabb_min).length();
    let scale = diag.max(1e-6);
    let weld_tol = (1e-6 * scale).max(1e-7);
    let welded = weld_positions_local(&mesh.positions, weld_tol);

    let nt = mesh.triangles.len();
    let mut parent: Vec<usize> = (0..nt).collect();
    let mut first_tri_for_vert: HashMap<u32, usize> = HashMap::with_capacity(mesh.positions.len());

    for (ti, &[i0, i1, i2]) in mesh.triangles.iter().enumerate() {
        for idx in [i0, i1, i2] {
            let wid = welded[idx as usize];
            if let Some(&prev_ti) = first_tri_for_vert.get(&wid) {
                dsu_union(&mut parent, prev_ti, ti);
            } else {
                first_tri_for_vert.insert(wid, ti);
            }
        }
    }

    let mut root_to_group: HashMap<usize, usize> = HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for ti in 0..nt {
        let r = dsu_find(&mut parent, ti);
        let gi = match root_to_group.get(&r) {
            Some(&g) => g,
            None => {
                let g = groups.len();
                root_to_group.insert(r, g);
                groups.push(Vec::new());
                g
            }
        };
        groups[gi].push(ti);
    }

    if groups.len() <= 1 {
        return vec![(base_name.to_string(), mesh.clone())];
    }

    let has_skin_attrs =
        mesh.joints.len() == mesh.positions.len() && mesh.weights.len() == mesh.positions.len();

    groups
        .into_iter()
        .enumerate()
        .map(|(ci, tri_list)| {
            let mut vmap: HashMap<u32, u32> = HashMap::new();
            let mut sub_pos = Vec::new();
            let mut sub_joints = Vec::new();
            let mut sub_weights = Vec::new();
            let mut sub_tris = Vec::with_capacity(tri_list.len());
            let mut bmin = DVec3::splat(f64::INFINITY);
            let mut bmax = DVec3::splat(f64::NEG_INFINITY);
            let mut vol6 = 0.0f64;

            for ti in tri_list {
                let t = mesh.triangles[ti];
                let mut nt_idx = [0u32; 3];
                for k in 0..3 {
                    let old_v = t[k];
                    let new_v = match vmap.get(&old_v) {
                        Some(&v) => v,
                        None => {
                            let v = sub_pos.len() as u32;
                            vmap.insert(old_v, v);
                            let p = mesh.positions[old_v as usize];
                            bmin = bmin.min(p);
                            bmax = bmax.max(p);
                            sub_pos.push(p);
                            if has_skin_attrs {
                                sub_joints.push(mesh.joints[old_v as usize]);
                                sub_weights.push(mesh.weights[old_v as usize]);
                            }
                            v
                        }
                    };
                    nt_idx[k] = new_v;
                }
                let p0 = sub_pos[nt_idx[0] as usize];
                let p1 = sub_pos[nt_idx[1] as usize];
                let p2 = sub_pos[nt_idx[2] as usize];
                vol6 += p0.dot(p1.cross(p2));
                sub_tris.push(nt_idx);
            }

            let sub_diag = (bmax - bmin).length();
            let sub_weld_tol = (1e-6 * sub_diag.max(1e-6)).max(1e-7);
            let sub_welded = weld_positions_local(&sub_pos, sub_weld_tol);
            let mut edge_counts: HashMap<(u32, u32), usize> =
                HashMap::with_capacity(sub_tris.len() * 2);
            for &[i0, i1, i2] in &sub_tris {
                let w = [
                    sub_welded[i0 as usize],
                    sub_welded[i1 as usize],
                    sub_welded[i2 as usize],
                ];
                for (u, v) in [(w[0], w[1]), (w[1], w[2]), (w[2], w[0])] {
                    if u != v {
                        let key = if u < v { (u, v) } else { (v, u) };
                        *edge_counts.entry(key).or_insert(0) += 1;
                    }
                }
            }
            let welded_boundary_edges = edge_counts.values().filter(|&&c| c == 1).count();

            let sub_name = format!("{base_name}#comp{ci}");
            let sub_mesh = DecodedMesh {
                mesh_index: mesh.mesh_index,
                name: sub_name.clone(),
                positions: sub_pos,
                triangles: sub_tris,
                joints: sub_joints,
                weights: sub_weights,
                local_aabb_min: bmin,
                local_aabb_max: bmax,
                signed_volume: vol6 / 6.0,
                welded_boundary_edges,
            };
            (sub_name, sub_mesh)
        })
        .collect()
}

fn check_deformed_mesh_integrity(
    deformed: &DecodedMesh,
    t: f64,
    receipt: &mut QaReceipt,
    flagged_nodes: &mut HashSet<String>,
) {
    if flagged_nodes.contains(&deformed.name) {
        return;
    }
    if deformed.positions.iter().any(|p| !p.is_finite()) {
        flagged_nodes.insert(deformed.name.clone());
        receipt.add_finding(
            Severity::Fail,
            "SKIN_DEFORMED_NON_FINITE",
            &deformed.name,
            format!("skinned vertex positions became non-finite at t={t:.4}s"),
        );
        return;
    }
    let diag = (deformed.local_aabb_max - deformed.local_aabb_min).length();
    let scale = diag.max(1e-6);
    let rel_alt_tol = 1e-6 * scale;
    let mut degen = 0usize;
    for &[i0, i1, i2] in &deformed.triangles {
        let p0 = deformed.positions[i0 as usize];
        let p1 = deformed.positions[i1 as usize];
        let p2 = deformed.positions[i2 as usize];
        let max_edge = (p1 - p0).length().max((p2 - p1).length()).max((p0 - p2).length());
        let twice_area = (p1 - p0).cross(p2 - p0).length();
        let alt = if max_edge > 0.0 {
            twice_area / max_edge
        } else {
            0.0
        };
        if max_edge == 0.0 || alt < rel_alt_tol {
            degen += 1;
        }
    }
    if degen > 0 {
        flagged_nodes.insert(deformed.name.clone());
        receipt.add_finding(
            Severity::Fail,
            "SKIN_DEFORMED_DEGENERATE_TRIANGLES",
            &deformed.name,
            format!("{degen} degenerate triangles after LBS deformation at t={t:.4}s"),
        );
    }
}

// Positive finite f64 timestamps sort numerically when ordered by their bit patterns.
const UNIFORM_STEPS: usize = 64;
const MAX_SWEEP_POSES: usize = 4096;
const MAX_SWEEP_WORLD_MATRICES: usize = 1_000_000;

fn union_sample_times(anim: Option<&DecodedAnim>, node_count: usize) -> Result<(Vec<f64>, usize), usize> {
    let cap = MAX_SWEEP_POSES.min(MAX_SWEEP_WORLD_MATRICES / node_count.max(1));
    let duration = anim.map(|a| a.duration_s).unwrap_or(0.0);
    let mut times = BTreeSet::new();
    let insert = |times: &mut BTreeSet<u64>, t: f64| -> Result<(), usize> {
        // Canonicalize signed zero only. Never merge distinct positive keys via epsilon.
        if !t.is_finite() || t < 0.0 || t > duration {
            return Err(cap);
        }
        times.insert(if t == 0.0 { 0 } else { t.to_bits() });
        if times.len() > cap { return Err(cap); }
        Ok(())
    };
    if duration > 0.0 {
        let dt = duration / UNIFORM_STEPS as f64;
        for k in 0..=UNIFORM_STEPS { insert(&mut times, if k == UNIFORM_STEPS { duration } else { k as f64 * dt })?; }
    } else {
        insert(&mut times, 0.0)?;
    }
    let uniform_count = times.len();
    if let Some(anim) = anim {
        for &t in anim.channels_by_node.values().flatten().flat_map(|c| c.times.iter()) {
            insert(&mut times, t)?;
        }
    }
    let added = times.len() - uniform_count;
    Ok((times.into_iter().map(f64::from_bits).collect(), added))
}

// Opt-in, one convex closed rigid mesh per named side,
// only piecewise-linear translation channels on the scene's fixed linear transforms.
const TRANSLATION_PROOF_MAX_KEYS: usize = 4096;
const TRANSLATION_PROOF_MAX_EVALS: usize = 4096;
const TRANSLATION_PROOF_MAX_TOTAL_EVALS: usize = 16384;
const TRANSLATION_PROOF_MAX_DEPTH: usize = 20;
const TRANSLATION_PROOF_EPS_M: f64 = 1e-7;

#[derive(Debug)]
enum TranslationProofStatus { Certified, Witness, Incomplete(&'static str) }
#[derive(Debug)]
struct TranslationProof {
    status: TranslationProofStatus,
    evaluations: usize,
    min_sample: f64,
    min_time: f64,
    hits: usize,
    lower_bound: f64,
    numeric_issue: Option<(crate::xform::WorldNumericIssue,f64)>,
}
impl TranslationProof {
    fn incomplete(reason: &'static str) -> Self {
        Self {status:TranslationProofStatus::Incomplete(reason), evaluations:0,
              min_sample:f64::INFINITY,min_time:0.0,hits:0,lower_bound:f64::INFINITY,numeric_issue:None}
    }
}
fn convex_closed_for_translation_proof(m: &DecodedMesh) -> bool {
    if m.positions.is_empty() || m.triangles.is_empty() || m.positions.len()>512 ||
       m.triangles.len()>1024 || m.welded_boundary_edges != 0 ||
       !m.signed_volume.is_finite() || m.signed_volume <= 0.0 ||
       m.positions.iter().any(|v| !v.is_finite()) { return false; }
    // Every oriented face must support the convex volume. Avoid claiming arbitrary
    // concave/disconnected/self-intersecting mesh coverage from a point-in-solid heuristic.
    if split_mesh_connected_components(m, &m.name).len() != 1 { return false; }
    let tol = ((m.local_aabb_max - m.local_aabb_min).length() * 1e-6).max(1e-9);
    for &[a,b,c] in &m.triangles {
        let p=m.positions[a as usize];let q=m.positions[b as usize];let r=m.positions[c as usize];
        let n=(q-p).cross(r-p);
        if n.length() <= 1e-18 { return false; }
        let n=n.normalize();
        if m.positions.iter().any(|v| (*v-p).dot(n)>tol) { return false; }
    }
    true
}
fn adaptive_translation_clearance(
    parsed: &ParsedGlb<'_>, meshes: &[DecodedMesh], xform: &SceneXformInfo,
    anim: &DecodedAnim, a_nodes: &[usize], b_nodes: &[usize], min_clearance: f64,
    eval: &dyn Fn(&[DMat4])->(f64,bool), remaining_evaluations: usize,
) -> TranslationProof {
    let eval_cap=TRANSLATION_PROOF_MAX_EVALS.min(remaining_evaluations);
    if eval_cap==0 { return TranslationProof::incomplete("total proof evaluation cap exceeded"); }
    if a_nodes.len()!=1 || b_nodes.len()!=1 || a_nodes[0]==b_nodes[0] ||
       parsed.root.nodes.len()>256 || !min_clearance.is_finite() || min_clearance<0.0 {
        return TranslationProof::incomplete("requires one distinct rigid convex mesh per side, <=256 nodes and valid clearance");
    }
    // The legacy decoder intentionally ignores fields it does not evaluate.
    // Strict proof cannot certify different rendered geometry: reject morph
    // targets, sparse accessors and unrecognized geometry-affecting extensions.
    let has_extension = |v: &Option<serde_json::Value>| v.as_ref().is_some_and(|x|
        !x.as_object().is_some_and(|m| m.is_empty()));
    let benign_extension = |x: &str| matches!(x,
        "KHR_materials_clearcoat" | "KHR_materials_transmission" | "KHR_materials_ior" |
        "KHR_materials_specular" | "KHR_materials_sheen" | "KHR_materials_emissive_strength" |
        "KHR_materials_unlit" | "KHR_materials_volume" | "KHR_materials_iridescence" |
        "KHR_materials_anisotropy" | "KHR_texture_basisu" | "KHR_texture_transform" |
        "EXT_texture_webp");
    if parsed.root.nodes.iter().any(|n|n.weights.is_some()||has_extension(&n.extensions)) ||
       parsed.root.meshes.iter().any(|m|m.weights.is_some()||has_extension(&m.extensions)||
           m.primitives.iter().any(|p|p.targets.is_some()||has_extension(&p.extensions))) ||
       parsed.root.accessors.iter().any(|a|a.sparse.is_some()||has_extension(&a.extensions)) ||
       parsed.root.buffer_views.iter().any(|v|has_extension(&v.extensions)) ||
       parsed.root.extensions_used.iter().chain(&parsed.root.extensions_required).any(|e|!benign_extension(e)) {
        return TranslationProof::incomplete("morph/sparse/geometry extension outside decoded rigid proof scope");
    }
    let na=a_nodes[0];let nb=b_nodes[0];
    for ni in [na,nb] {
        let node=&parsed.root.nodes[ni];
        if node.skin.is_some() || node.mesh.and_then(|i|meshes.get(i)).is_none_or(|m| !convex_closed_for_translation_proof(m)) {
            return TranslationProof::incomplete("requires unskinned convex closed meshes <=512 vertices/1024 triangles");
        }
    }
    if !anim.duration_s.is_finite() || anim.duration_s<=0.0 {
        return TranslationProof::incomplete("invalid clip duration");
    }
    let mut key_bits=std::collections::BTreeSet::new();
    key_bits.insert(0u64);key_bits.insert(anim.duration_s.to_bits());
    for (&node,channels) in &anim.channels_by_node {
        if node>=xform.node_trs.len() || xform.node_trs[node].raw_matrix.is_some() {
            return TranslationProof::incomplete("animated raw matrix unsupported");
        }
        for c in channels {
            if c.path!=ChannelPath::Translation || c.interp!=InterpMode::Linear ||
               c.times.is_empty() || c.times.windows(2).any(|w|w[0]>=w[1]) ||
               c.times.iter().any(|&t| !t.is_finite() || t<0.0 || t>anim.duration_s) ||
               !matches!(&c.values, SamplerValues::Vec3(v) if v.len()==c.times.len() && v.iter().all(|x|x.is_finite())) {
                return TranslationProof::incomplete("non-linear translation/rotation/scale or invalid keys unsupported");
            }
            for &t in &c.times {
                key_bits.insert(if t==0.0 {0}else{t.to_bits()});
                if key_bits.len()>TRANSLATION_PROOF_MAX_KEYS {
                    return TranslationProof::incomplete("key interval cap exceeded");
                }
            }
        }
    }
    let keys:Vec<_>=key_bits.into_iter().map(f64::from_bits).collect();
    let mut proof=TranslationProof{status:TranslationProofStatus::Certified,evaluations:0,min_sample:f64::INFINITY,min_time:0.0,hits:0,lower_bound:f64::INFINITY,numeric_issue:None};
    // Check every endpoint as well as candidate midpoints. Existing sampler does
    // not necessarily include the exact decoded times.
    fn observe(proof:&mut TranslationProof,t:f64,wm:&[DMat4],eval:&dyn Fn(&[DMat4])->(f64,bool),minimum:f64)->bool {
        let (d,hit)=eval(wm);proof.evaluations+=1;
        if !d.is_finite() || d<0.0 {proof.status=TranslationProofStatus::Incomplete("invalid distance oracle");return false;}
        if d<proof.min_sample{proof.min_sample=d;proof.min_time=t;}
        if hit {proof.hits+=1;}
        if hit || d < minimum-TRANSLATION_PROOF_EPS_M {proof.status=TranslationProofStatus::Witness;return false;}
        true
    }
    let same_linear=|x:&DMat4,y:&DMat4| x.x_axis==y.x_axis && x.y_axis==y.y_axis && x.z_axis==y.z_axis;
    let rel=|wm:&[DMat4]|wm[na].w_axis.truncate()-wm[nb].w_axis.truncate();
    let valid=|wm:&[DMat4]| [na,nb].iter().all(|&n| {
        let m=&meshes[parsed.root.nodes[n].mesh.unwrap()];
        let (lo,hi)=world_aabb(m.local_aabb_min,m.local_aabb_max,&wm[n]);
        wm[n].is_finite() && wm[n].determinant()>1e-12 && lo.is_finite() && hi.is_finite()
            && lo.length()<1000.0 && hi.length()<1000.0
    });
    let geometry_slop=|wm:&[DMat4]| [na,nb].iter().map(|&n| {
        let m=&meshes[parsed.root.nodes[n].mesh.unwrap()];
        let scale=[wm[n].x_axis,wm[n].y_axis,wm[n].z_axis].iter().map(|v|v.length()).sum::<f64>();
        ((m.local_aabb_max-m.local_aabb_min).length()*1e-6).max(1e-9)*scale
    }).sum::<f64>();
    for &t in &keys {
        if proof.evaluations>=eval_cap {
            proof.status=TranslationProofStatus::Incomplete("distance evaluation cap exceeded");return proof;
        }
        let wm=eval_world_mats_at(parsed,xform,Some(anim),t);
        if let Some(issue)=crate::xform::find_world_numeric_issue(parsed,meshes,&wm) {
            proof.numeric_issue=Some((issue,t));proof.status=TranslationProofStatus::Incomplete("invalid world numeric sample");return proof;
        }
        if !valid(&wm) {proof.status=TranslationProofStatus::Incomplete("invalid world transform");return proof;}
        if !observe(&mut proof,t,&wm,eval,min_clearance){return proof;}
    }
    // Stack intervals in chronological order, splitting left first.
    let mut stack:Vec<(f64,f64,usize)>=keys.windows(2).rev().map(|w|(w[0],w[1],0)).collect();
    while let Some((lo,hi,depth))=stack.pop() {
        if proof.evaluations>=eval_cap {
            proof.status=TranslationProofStatus::Incomplete("distance evaluation cap exceeded");return proof;
        }
        let t=lo+(hi-lo)*0.5;
        if t==lo||t==hi {proof.status=TranslationProofStatus::Incomplete("time subdivision exhausted");return proof;}
        let wl=eval_world_mats_at(parsed,xform,Some(anim),lo);
        let wh=eval_world_mats_at(parsed,xform,Some(anim),hi);
        let wm=eval_world_mats_at(parsed,xform,Some(anim),t);
        for (wt,at) in [(&wl,lo),(&wh,hi),(&wm,t)] {
            if let Some(issue)=crate::xform::find_world_numeric_issue(parsed,meshes,wt) {
                proof.numeric_issue=Some((issue,at));proof.status=TranslationProofStatus::Incomplete("invalid world numeric sample");return proof;
            }
        }
        if !valid(&wl)||!valid(&wh)||!valid(&wm)||
           [na,nb].iter().any(|&n|!same_linear(&wl[n],&wh[n])||!same_linear(&wl[n],&wm[n])) {
            proof.status=TranslationProofStatus::Incomplete("nonconstant or invalid world linear transform");return proof;
        }
        let dl=rel(&wl);let dh=rel(&wh);let dm=rel(&wm);
        let abs_pos=[na,nb].iter().map(|&n|wm[n].w_axis.truncate().length().max(wl[n].w_axis.truncate().length()).max(wh[n].w_axis.truncate().length())).fold(0.0f64,f64::max);
        let eps=TRANSLATION_PROOF_EPS_M*(1.0+dl.length().max(dh.length()).max(dm.length())+abs_pos)+geometry_slop(&wm);
        if (dm-(dl+dh)*0.5).length()>eps {
            proof.status=TranslationProofStatus::Incomplete("world relative path is not linear");return proof;
        }
        let (d,hit)=eval(&wm);proof.evaluations+=1;
        if !d.is_finite() || d<0.0 {proof.status=TranslationProofStatus::Incomplete("invalid distance oracle");return proof;}
        if d<proof.min_sample{proof.min_sample=d;proof.min_time=t;}
        if hit {proof.hits+=1;}
        if hit || d < min_clearance-eps {proof.status=TranslationProofStatus::Witness;return proof;}
        // Distance between fixed solid sets translated in opposition is
        // 1-Lipschitz in relative displacement. Every t in this interval
        // is at most half the full linear relative shift from midpoint.
        let half_shift=(dh-dl).length()*0.5;
        let lower=(d-half_shift-eps).max(0.0);
        if lower>=min_clearance && lower>0.0 {
            proof.lower_bound=proof.lower_bound.min(lower);continue;
        }
        if depth>=TRANSLATION_PROOF_MAX_DEPTH || half_shift<=eps {
            proof.status=TranslationProofStatus::Incomplete("subdivision limit or numerically ambiguous threshold");return proof;
        }
        stack.push((t,hi,depth+1)); stack.push((lo,t,depth+1));
    }
    proof
}


// Full f32 ULP at the world magnitude, conservative for two rounded coordinates.
fn f32_world_spacing(magnitude:f64)->f64 {
    let f=magnitude.abs() as f32;
    if !f.is_finite() {return f64::INFINITY;}
    let next=f32::from_bits(f.to_bits()+1);
    (next as f64)-(f as f64)
}
// Rest rigid spatial resolution policy, not a general floating-point error bound.
fn validate_rest_spatial_precision(
    parsed:&ParsedGlb<'_>,meshes:&[DecodedMesh],xform:&SceneXformInfo,
    limits:&[Option<f64>],receipt:&mut QaReceipt,
)->bool {
    let mut valid=true;
    for (ni,limit) in limits.iter().enumerate() {
        let Some(requested)=*limit else {continue};
        let Some(node)=parsed.root.nodes.get(ni) else {continue};
        if node.skin.is_some(){continue}
        let Some(mesh)=node.mesh.and_then(|mi|meshes.get(mi)) else {continue};
        if mesh.positions.is_empty(){continue}
        let m=&xform.rest_world_mats[ni];
        let offset=m.w_axis.truncate();
        let span=mesh.local_aabb_max-mesh.local_aabb_min;
        let physical=m.x_axis.truncate().abs()*span.x+
            m.y_axis.truncate().abs()*span.y+
            m.z_axis.truncate().abs()*span.z;
        let feature=physical.to_array().into_iter()
            .filter(|x|x.is_finite()&&*x>0.0)
            .fold(f64::INFINITY,f64::min);
        let budget=requested.min(feature);
        if !budget.is_finite() || budget<=0.0 {continue}
        let max_abs=mesh.local_aabb_min.abs().max(mesh.local_aabb_max.abs());
        let magnitude=(m.x_axis.truncate().abs()*max_abs.x+
            m.y_axis.truncate().abs()*max_abs.y+
            m.z_axis.truncate().abs()*max_abs.z+
            offset.abs()).max_element();
        let spacing=f32_world_spacing(magnitude);
        if !spacing.is_finite() || spacing>budget {
            let name=node.name.clone().unwrap_or_else(||format!("node[{ni}]"));
            receipt.add_finding(Severity::Fail,"WORLD_SPATIAL_PRECISION_UNSUPPORTED",name,
                format!("static rigid spatial checks unsupported for node #{ni} at world offset {:?} m: f32 spacing {:.9e} m at coordinate bound {:.9e} m exceeds resolution budget {:.9e} m (positive intent gap limit {:?} m, smallest positive transformed extent {:?} m); no spatial claim authorized",
                    offset.to_array(),spacing,magnitude,budget,requested.is_finite().then_some(requested),feature.is_finite().then_some(feature)));
            valid=false;
        }
    }
    if !valid {receipt.coverage_complete=false;}
    valid
}
#[cfg(test)]
mod rest_spatial_precision_tests {
    use super::*;
    #[test]
    fn f32_spacing_boundary_tracks_resolution_not_fixed_offset() {
        assert_eq!(f32_world_spacing(65534.0),0.00390625);
        assert_eq!(f32_world_spacing(65536.0),0.0078125);
        assert_eq!(f32_world_spacing(-65536.0),0.0078125);
        assert!(f32_world_spacing(65534.0)<=0.005);
        assert!(f32_world_spacing(65536.0)>0.005);
        assert!(f32_world_spacing(65536.0)<=0.01);
        assert!(f32_world_spacing(1e20)>0.005);
        assert!(!f32_world_spacing(f64::MAX).is_finite());
    }
}

pub fn analyze_motion_and_clearance(
    parsed: &ParsedGlb<'_>,
    meshes: &[DecodedMesh],
    xform: &SceneXformInfo,
    intent: Option<&IntentSpec>,
    receipt: &mut QaReceipt,
) {
    let anims = decode_animations(parsed, receipt);
    let skins = decode_skins(parsed);
    // A topology-only scope does not consume spatial acceleration. Build each
    // immutable rest-mesh BVH only at its existing first query, and retain it
    // for this verification. A missing mesh still returns None as before.
    let bvhs: Vec<std::cell::OnceCell<MeshBvh>> =
        (0..meshes.len()).map(|_| std::cell::OnceCell::new()).collect();
    let rest_bvh = |mi: usize| -> Option<&MeshBvh> {
        let mesh = meshes.get(mi)?;
        Some(bvhs.get(mi)?.get_or_init(|| MeshBvh::build(mesh)))
    };
    let mut flagged_deformed = HashSet::new();

    let eval_node_mesh_for_mats = |node_idx: usize, wm: &[DMat4]| -> Option<(DecodedMesh, MeshBvh)> {
        let node = parsed.root.nodes.get(node_idx)?;
        let mi = node.mesh?;
        let si = node.skin?;
        let mesh = meshes.get(mi)?;
        let skin = skins.get(si)?.as_ref()?;
        let def = deform_skinned_mesh(mesh, skin, wm)?;
        let bvh = MeshBvh::build(&def);
        Some((def, bvh))
    };

    let Some(intent) = intent else {
        // Still verify LBS deformed triangle integrity across rest & any animations
        let anim_list: Vec<Option<&DecodedAnim>> = if anims.is_empty() {
            vec![None]
        } else {
            anims.iter().map(Some).collect()
        };
        for anim_opt in anim_list {
            let duration = anim_opt.map(|a| a.duration_s).unwrap_or(0.0);
            let steps = if duration > 0.0 { 16 } else { 0 };
            for k in 0..=steps {
                let t = if steps > 0 {
                    duration * (k as f64) / (steps as f64)
                } else {
                    0.0
                };
                let wm = eval_world_mats_at(parsed, xform, anim_opt, t);
                if let Some(issue)=crate::xform::find_world_numeric_issue(parsed,meshes,&wm) {
                    crate::xform::report_world_numeric(issue,&format!("{} t={t:.12}s",anim_opt.map(|a|a.name.as_str()).unwrap_or("rest")),receipt);
                    break; // Invalid sample fails; no further spatial claims for this clip.
                }
                for node in &parsed.root.nodes {
                    if let (Some(mi), Some(si)) = (node.mesh, node.skin) {
                        if let (Some(mesh), Some(Some(skin))) = (meshes.get(mi), skins.get(si)) {
                            if let Some(def) = deform_skinned_mesh(mesh, skin, &wm) {
                                check_deformed_mesh_integrity(
                                    &def,
                                    t,
                                    receipt,
                                    &mut flagged_deformed,
                                );
                            }
                        }
                    }
                }
            }
        }
        receipt.metrics.sampling_disclaimer =
            "no IntentSpec provided; clearance_pairs and motion sweep skipped".to_string();
        return;
    };

    if intent.require_continuous_clearance && (intent.clearance_pairs.is_empty() || anims.is_empty()) {
        receipt.coverage_complete=false;
        receipt.add_finding(Severity::Review,"TRANSLATION_PROOF_INCOMPLETE","intent",
            "require_continuous_clearance needs at least one explicit clearance pair and an animation clip; continuous coverage incomplete");
    }
    if intent.require_continuous_clearance && intent.clearance_pairs.iter().any(|p| !p.min_clearance_m.is_finite() || p.min_clearance_m < 0.0) {
        receipt.coverage_complete=false;
        receipt.add_finding(Severity::Review,"TRANSLATION_PROOF_INCOMPLETE","intent",
            "require_continuous_clearance needs finite nonnegative clearance thresholds; continuous coverage incomplete");
    }
    for want in &intent.required_clips {
        let moves = anims.iter().find(|a| a.name == *want).map(|a| {
            a.channels_by_node.values().flatten().any(|c| match &c.values {
                SamplerValues::Vec3(v) => v.iter().any(|x| (*x - v[0]).length() > 1e-6),
                SamplerValues::Quat(q) => q.iter().any(|x| x.dot(q[0]).abs() < 1.0 - 1e-9),
            })
        });
        match moves {
            None => receipt.add_finding(
                Severity::Fail,
                "REQUIRED_CLIP_MISSING",
                want,
                format!("required animation clip '{want}' is not in the GLB"),
            ),
            Some(false) => receipt.add_finding(
                Severity::Fail,
                "REQUIRED_CLIP_STATIC",
                want,
                format!("required animation clip '{want}' never moves anything"),
            ),
            Some(true) => {}
        }
    }

    // Pre-resolve clearance pairs & contact pairs
    let mut resolved_clearance = Vec::new();
    for cp in &intent.clearance_pairs {
        let (Some(a_nodes),Some(b_nodes))=(
            resolve_checked_pair_endpoint(&cp.a,parsed,xform,receipt),
            resolve_checked_pair_endpoint(&cp.b,parsed,xform,receipt),
        ) else {continue};
        if a_nodes.is_empty() {
            receipt.add_finding(
                Severity::Fail,
                "INTENT_PART_NOT_FOUND",
                &cp.a,
                format!("clearance_pair part '{}' has no mesh node in GLB", cp.a),
            );
            continue;
        }
        if b_nodes.is_empty() {
            receipt.add_finding(
                Severity::Fail,
                "INTENT_PART_NOT_FOUND",
                &cp.b,
                format!("clearance_pair part '{}' has no mesh node in GLB", cp.b),
            );
            continue;
        }
        if pair_nodes_overlap(&a_nodes, &b_nodes, parsed, receipt, "clearance", &cp.a, &cp.b) {
            continue;
        }
        resolved_clearance.push((cp, a_nodes, b_nodes));
    }

    // Resolve contact pairs once; only validated, disjoint pairs are swept.
    let mut resolved_contact = Vec::new();
    for cp in &intent.contact_pairs {
        let (Some(a_nodes),Some(b_nodes))=(
            resolve_checked_pair_endpoint(&cp.a,parsed,xform,receipt),
            resolve_checked_pair_endpoint(&cp.b,parsed,xform,receipt),
        ) else {continue};
        if a_nodes.is_empty() || b_nodes.is_empty() {
            receipt.add_finding(
                Severity::Fail,
                "INTENT_CONTACT_PART_NOT_FOUND",
                format!("{}:{}", cp.a, cp.b),
                "contact_pair references missing part",
            );
            continue;
        }
        if pair_nodes_overlap(&a_nodes, &b_nodes, parsed, receipt, "contact", &cp.a, &cp.b) {
            continue;
        }
        resolved_contact.push((cp, a_nodes, b_nodes));
    }

    // Only explicit rigid spatial endpoints need this resolution gate.
    let mut precision_limits=vec![None::<f64>;parsed.root.nodes.len()];
    let mut mark_precision=|ni:usize,gap:f64| {
        if gap.is_finite() && gap>=0.0 {
            let budget=if gap>0.0 {gap}else{f64::INFINITY};
            if let Some(slot)=precision_limits.get_mut(ni) {*slot=Some(slot.map_or(budget,|v|v.min(budget)));}
        }
    };
    if let Some(gap)=intent.max_floating_gap_m {
        for (ni,node) in parsed.root.nodes.iter().enumerate() {
            if node.mesh.is_some(){mark_precision(ni,gap);}
        }
    }
    for (cp,a,b) in &resolved_contact {
        if let Some(gap)=cp.max_gap_m {
            for &ni in a.iter().chain(b) {mark_precision(ni,gap);}
        }
    }
    for (cp,a,b) in &resolved_clearance {
        for &ni in a.iter().chain(b){mark_precision(ni,cp.min_clearance_m);}
    }
    if !validate_rest_spatial_precision(parsed,meshes,xform,&precision_limits,receipt) {
        receipt.metrics.sampling_disclaimer="rest spatial precision unsupported; motion/spatial checks skipped, coverage incomplete".to_string();
        return;
    }

    // Check valid contact pairs at t=0 (if max_gap_m specified).
    for (cp, a_nodes, b_nodes) in &resolved_contact {
        if let Some(max_gap) = cp.max_gap_m {
            let mut min_d = f64::INFINITY;
            let mut numeric_complete=true;
            for &na in a_nodes {
                let Some(ma) = parsed.root.nodes[na].mesh else { numeric_complete=false; continue };
                let (Some(mesh_a_ref), Some(bvh_a_ref)) = (meshes.get(ma), rest_bvh(ma)) else {
                    numeric_complete=false;continue;
                };
                let def_a = eval_node_mesh_for_mats(na, &xform.rest_world_mats);
                for &nb in b_nodes {
                    let Some(mb) = parsed.root.nodes[nb].mesh else { numeric_complete=false; continue };
                    let (Some(mesh_b_ref), Some(bvh_b_ref)) = (meshes.get(mb), rest_bvh(mb)) else {
                        numeric_complete=false;continue;
                    };
                    let def_b = eval_node_mesh_for_mats(nb, &xform.rest_world_mats);
                    let (mesh_a, bvh_a, mat_a) = match def_a {
                        Some((ref dm, ref db)) => (dm, db, &DMat4::IDENTITY),
                        None => (mesh_a_ref, bvh_a_ref, &xform.rest_world_mats[na]),
                    };
                    let (mesh_b, bvh_b, mat_b) = match def_b {
                        Some((ref dm, ref db)) => (dm, db, &DMat4::IDENTITY),
                        None => (mesh_b_ref, bvh_b_ref, &xform.rest_world_mats[nb]),
                    };
                    let (d, _) = mesh_pair_distance(mesh_a, bvh_a, mat_a, mesh_b, bvh_b, mat_b);
                    if d.is_finite() && d>=0.0 {min_d=min_d.min(d);} else {numeric_complete=false;}
                }
            }
            if !numeric_complete || !min_d.is_finite() {
                receipt.coverage_complete=false;
                receipt.add_finding(Severity::Fail,"NON_FINITE_CONTACT_DISTANCE",
                    format!("{}:{}",cp.a,cp.b),"rest contact distance is unrepresentable or missing; spatial coverage incomplete");
            } else if min_d > max_gap {
                receipt.add_finding(
                    Severity::Fail,
                    "CONTACT_GAP_EXCEEDED",
                    format!("{}:{}", cp.a, cp.b),
                    format!("contact pair gap {min_d:.6} m > max_gap_m {max_gap:.6} m"),
                );
            }
        }
    }

    if (intent.check_islands_inside_parts || !intent.allow_floating.is_empty())
        && (!intent.check_islands_inside_parts
            || !intent.max_floating_gap_m.is_some_and(|gap| gap.is_finite() && gap >= 0.0))
    {
        receipt.add_finding(
            Severity::Fail,
            "INVALID_ISLAND_FLOATING_INTENT",
            "intent",
            "check_islands_inside_parts requires a valid max_floating_gap_m; allow_floating also requires check_islands_inside_parts",
        );
    }

    if let Some(max_gap) = intent.max_floating_gap_m {
        if !max_gap.is_finite() || max_gap < 0.0 {
            receipt.add_finding(
                Severity::Fail,
                "INVALID_MAX_FLOATING_GAP",
                "intent",
                format!("max_floating_gap_m {max_gap} must be finite and >= 0"),
            );
        } else {
            // Preserve the legacy whole-rigid-part check by default. The
            // independent opt-in inspects disconnected rigid islands as well,
            // caching local geometry by mesh definition and applying each
            // instance's own rest-pose transform.
            type Island = std::sync::Arc<(DecodedMesh, MeshBvh)>;
            let mut rigid_islands: HashMap<usize, Vec<Island>> = HashMap::new();
            let mut parts: Vec<(
                usize,
                String,
                bool, // rigid: local space; skinned: already in world space
                Option<Island>,
                DVec3,
                DVec3,
            )> = Vec::new();
            for node_idx in 0..parsed.root.nodes.len() {
                let node = &parsed.root.nodes[node_idx];
                let Some(mi) = node.mesh else { continue };
                let (Some(mesh_ref), Some(bvh_ref)) = (meshes.get(mi), rest_bvh(mi)) else {
                    continue;
                };
                let is_rigid = node.skin.is_none();
                let logical_name = node
                    .name
                    .as_deref()
                    .map(crate::geom::logical_part_name)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("node[{node_idx}]"));

                if is_rigid {
                    if bvh_ref.nodes.is_empty() {
                        continue;
                    }
                    // No component discovery or allocation for legacy intent.
                    if !intent.check_islands_inside_parts {
                        let (a_min, a_max) = world_aabb(
                            bvh_ref.nodes[0].min,
                            bvh_ref.nodes[0].max,
                            &xform.rest_world_mats[node_idx],
                        );
                        parts.push((node_idx, logical_name, true, None, a_min, a_max));
                        continue;
                    }
                    let components = rigid_islands.entry(mi).or_insert_with(|| {
                        let pieces = split_mesh_connected_components(mesh_ref, &mesh_ref.name);
                        if pieces.len() <= 1 {
                            // Preserve the old name and borrow the existing BVH
                            // for a connected mesh instead of retaining a copy.
                            Vec::new()
                        } else {
                            pieces.into_iter().map(|(_, mesh)| {
                                let bvh = MeshBvh::build(&mesh);
                                std::sync::Arc::new((mesh, bvh))
                            }).collect()
                        }
                    });
                    let mat = &xform.rest_world_mats[node_idx];
                    if components.is_empty() {
                        let (a_min, a_max) = world_aabb(
                            bvh_ref.nodes[0].min,
                            bvh_ref.nodes[0].max,
                            mat,
                        );
                        parts.push((node_idx, logical_name, true, None, a_min, a_max));
                    } else {
                        for (ci, island) in components.iter().enumerate() {
                            let (_, bvh) = island.as_ref();
                            if bvh.nodes.is_empty() {
                                continue;
                            }
                            let (a_min, a_max) =
                                world_aabb(bvh.nodes[0].min, bvh.nodes[0].max, mat);
                            parts.push((
                                node_idx,
                                format!("{logical_name}#comp{ci}"),
                                true,
                                Some(island.clone()),
                                a_min,
                                a_max,
                            ));
                        }
                    }
                } else {
                    let Some(si) = node.skin else { continue };
                    let Some(Some(skin)) = skins.get(si) else {
                        continue;
                    };
                    for (comp_name, comp_mesh) in
                        split_mesh_connected_components(mesh_ref, &logical_name)
                    {
                        let Some(def) =
                            deform_skinned_mesh(&comp_mesh, skin, &xform.rest_world_mats)
                        else {
                            continue;
                        };
                        let bvh = MeshBvh::build(&def);
                        if bvh.nodes.is_empty() {
                            continue;
                        }
                        let a_min = bvh.nodes[0].min;
                        let a_max = bvh.nodes[0].max;
                        parts.push((node_idx, comp_name, false, Some(std::sync::Arc::new((def, bvh))), a_min, a_max));
                    }
                }
            }

            // The stricter check is additive. A merged node containing two
            // nearby islands could still float far away from every other node.
            // Preserve the whole-part check first, then check each split rigid
            // island against all physical parts. The two passes share BVHs.
            let mut legacy_parts = Vec::new();
            if intent.check_islands_inside_parts {
                let mut seen_rigid_nodes = HashSet::new();
                for part in &parts {
                    let node_idx = part.0;
                    if part.2 && part.3.is_some() {
                        if !seen_rigid_nodes.insert(node_idx) {
                            continue;
                        }
                        let node = &parsed.root.nodes[node_idx];
                        let logical_name = node
                            .name
                            .as_deref()
                            .map(crate::geom::logical_part_name)
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("node[{node_idx}]"));
                        let bvh = rest_bvh(node.mesh.unwrap()).unwrap();
                        let (a_min, a_max) = world_aabb(
                            bvh.nodes[0].min,
                            bvh.nodes[0].max,
                            &xform.rest_world_mats[node_idx],
                        );
                        legacy_parts.push((node_idx, logical_name, true, None, a_min, a_max));
                    } else {
                        legacy_parts.push(part.clone());
                    }
                }
            }

            // An allowance must name exactly one real rigid split island.
            // Count ALL part names to reject collisions with skinned or whole
            // parts. Duplicate entries are invalid and do not grant an exemption.
            let mut allowances = HashMap::<&str, &str>::new();
            if intent.check_islands_inside_parts {
                let mut counts = HashMap::<&str, usize>::new();
                for allowance in &intent.allow_floating {
                    *counts.entry(allowance.island.as_str()).or_default() += 1;
                }
                for allowance in &intent.allow_floating {
                    let name = allowance.island.as_str();
                    let mut matches = parts.iter().filter(|part| part.1 == name);
                    let unique_rigid_island = matches.next().is_some_and(|part| part.2 && part.3.is_some())
                        && matches.next().is_none();
                    if allowance.reason.trim().is_empty()
                        || counts[name] != 1
                        || !unique_rigid_island
                        || legacy_parts.iter().any(|part| part.1 == name)
                    {
                        receipt.add_finding(
                            Severity::Fail,
                            "INVALID_FLOATING_ISLAND_ALLOWANCE",
                            name,
                            "allow_floating must uniquely name one rigid split island and give a nonblank reason",
                        );
                    } else {
                        allowances.insert(name, allowance.reason.as_str());
                    }
                }
            }

            let passes = if intent.check_islands_inside_parts {
                vec![(false, legacy_parts), (true, parts)]
            } else {
                vec![(false, parts)]
            };
            for (internal_only, parts) in passes {
                if parts.len() <= 1 {
                    continue;
                }
                let zero_neighbors = zero_aabb_candidates(
                    &parts.iter().map(|p| (p.4, p.5)).collect::<Vec<_>>()
                );
                for i in 0..parts.len() {
                    let (node_i, ref part_name, rigid_i, ref island_i, a_min, a_max) = parts[i];
                    if internal_only && !(rigid_i && island_i.is_some()) {
                        continue;
                    }
                    let allowance = if internal_only { allowances.get(part_name.as_str()) } else { None };
                    let (mesh_a, bvh_a, mat_a): (&DecodedMesh, &MeshBvh, &DMat4) = match island_i {
                        Some(island) => {
                            let (mesh, bvh) = island.as_ref();
                            let mat = if rigid_i { &xform.rest_world_mats[node_i] } else { &DMat4::IDENTITY };
                            (mesh, bvh, mat)
                        }
                        None => {
                            let mi = parsed.root.nodes[node_i].mesh.unwrap();
                            (&meshes[mi], rest_bvh(mi).unwrap(), &xform.rest_world_mats[node_i])
                        }
                    };

                    let mut min_d = f64::INFINITY;
                    // Run the exact first prefix (all zero-distance AABBs) in
                    // legacy order. If it proves proximity, remaining candidates
                    // could not change the legacy verdict or any finding.
                    // Otherwise run the original sorted positive-distance tail.
                    let mut zero_stage = zero_neighbors.is_some();
                    loop {
                        let mut candidates: Vec<(usize, f64)> = if zero_stage {
                            zero_neighbors.as_ref().unwrap()[i].iter().map(|&j| (j,0.0)).collect()
                        } else {
                            let mut full: Vec<_> = (0..parts.len())
                                .filter(|&j| j != i)
                                .map(|j| (j, aabb_dist_sq(a_min, a_max, parts[j].4, parts[j].5)))
                                .filter(|&(_,d2)| zero_neighbors.is_none() || d2 != 0.0)
                                .collect();
                            full.sort_by(|a, b| a.1.total_cmp(&b.1));
                            full
                        };
                        for (j, d2) in candidates.drain(..) {
                            if d2.sqrt() >= min_d || min_d <= max_gap {
                                break;
                            }
                            let (node_j, _, rigid_j, ref island_j, _, _) = parts[j];
                            let (mesh_b, bvh_b, mat_b) = match island_j {
                                Some(island) => {
                                    let (mesh, bvh) = island.as_ref();
                                    let mat = if rigid_j { &xform.rest_world_mats[node_j] } else { &DMat4::IDENTITY };
                                    (mesh, bvh, mat)
                                }
                                None => {
                                    let mj = parsed.root.nodes[node_j].mesh.unwrap();
                                    (&meshes[mj], rest_bvh(mj).unwrap(), &xform.rest_world_mats[node_j])
                                }
                            };
                            let (d, hit) =
                                mesh_pair_distance(mesh_a, bvh_a, mat_a, mesh_b, bvh_b, mat_b);
                            if hit || (d2 == 0.0 && one_inside_other(mesh_a, bvh_a, mat_a, mesh_b, bvh_b, mat_b)) {
                                min_d = 0.0;
                                break;
                            }
                            min_d = min_d.min(d);
                        }
                        if !zero_stage || min_d <= max_gap { break; }
                        zero_stage = false;
                    }

                    if min_d > max_gap {
                        if let Some(reason) = allowance {
                            receipt.add_finding(
                                Severity::Info,
                                "FLOATING_ISLAND_ALLOWED",
                                part_name,
                                format!(
                                    "island '{part_name}' floats {:.1} mm (> max_floating_gap_m {:.1} mm); explicit allowance: {reason}",
                                    min_d * 1000.0,
                                    max_gap * 1000.0
                                ),
                            );
                        } else {
                            receipt.add_finding(
                                Severity::Fail,
                                "FLOATING_PART",
                                part_name,
                                format!(
                                    "part '{part_name}' floats {:.1} mm from nearest neighbor (> max_floating_gap_m {:.1} mm)",
                                    min_d * 1000.0,
                                    max_gap * 1000.0
                                ),
                            );
                        }
                    } else if let Some(reason) = allowance {
                        receipt.add_finding(
                            Severity::Info,
                            "FLOATING_ISLAND_ALLOWANCE_UNUSED",
                            part_name,
                            format!("island '{part_name}' is within the required gap; allowance not needed: {reason}"),
                        );
                    }
                }
            }
        }
    }

    // Collect skinned triangle-connected components for continuous skinned clash sweep
    struct SkinnedComp {
        node_idx: usize,
        skin_idx: usize,
        name: String,
        mesh: DecodedMesh,
    }
    let mut skinned_comps: Vec<SkinnedComp> = Vec::new();
    for (node_idx, node) in parsed.root.nodes.iter().enumerate() {
        let (Some(mi), Some(si)) = (node.mesh, node.skin) else {
            continue;
        };
        let Some(mesh_ref) = meshes.get(mi) else {
            continue;
        };
        if skins.get(si).and_then(|s| s.as_ref()).is_none() {
            continue;
        }
        let logical_name = node
            .name
            .as_deref()
            .map(crate::geom::logical_part_name)
            .map(str::to_string)
            .unwrap_or_else(|| format!("node[{node_idx}]"));
        for (comp_name, comp_mesh) in split_mesh_connected_components(mesh_ref, &logical_name) {
            if !comp_mesh.triangles.is_empty() {
                skinned_comps.push(SkinnedComp {
                    node_idx,
                    skin_idx: si,
                    name: comp_name,
                    mesh: comp_mesh,
                });
            }
        }
    }

    let mut cleared_node_pairs: HashSet<(usize, usize)> = HashSet::new();
    for (_, a_nodes, b_nodes) in &resolved_clearance {
        for &na in a_nodes {
            for &nb in b_nodes {
                if na != nb {
                    cleared_node_pairs.insert((na.min(nb), na.max(nb)));
                }
            }
        }
    }

    let anim_list: Vec<Option<&DecodedAnim>> = if anims.is_empty() {
        vec![None]
    } else {
        anims.iter().map(Some).collect()
    };

    const REFINE_STEPS: usize = 12;

    let mut global_min_dist = f64::INFINITY;
    let mut global_closest_pair: Option<String> = None;
    let mut global_closest_time: Option<f64> = None;
    let mut total_interpenetrations = 0usize;
    let mut max_pivot_drift = 0.0f64;
    let mut max_fixed_drift = 0.0f64;
    let mut max_dt = 0.0f64;
    let mut max_refine_tol = 0.0f64;
    let mut total_samples = 0usize;
    let mut base_pose_samples = 0usize;
    let mut added_key_samples = 0usize;
    let mut skipped_clips = 0usize;
    let mut adaptive_evaluations = 0usize;

    for anim_opt in anim_list {
        let duration = anim_opt.map(|a| a.duration_s).unwrap_or(0.0);
        if intent.require_continuous_clearance && duration<=0.0 && anim_opt.is_some() {
            receipt.coverage_complete=false;
            receipt.add_finding(Severity::Review,"TRANSLATION_PROOF_INCOMPLETE",anim_opt.unwrap().name.as_str(),
                "zero-duration animation clip; continuous coverage incomplete");
        }
        let (sample_times, added) = match union_sample_times(anim_opt, parsed.root.nodes.len()) {
            Ok(v) => v,
            Err(cap) => {
                // No truncated schedule may yield PassScope. Avoid partial HashMap-order
                // selection and avoid allocating an unbounded matrix cache.
                skipped_clips += 1;
                receipt.coverage_complete = false;
                receipt.add_finding(
                    Severity::Review,
                    "MOTION_SAMPLE_COVERAGE_INCOMPLETE",
                    anim_opt.map(|a| a.name.as_str()).unwrap_or("rest"),
                    format!("motion sweep skipped: sample schedule is invalid or exceeds {cap} unique poses; coverage incomplete"),
                );
                continue;
            }
        };
        if duration > 0.0 {
            let dt = duration / UNIFORM_STEPS as f64;
            max_dt = max_dt.max(dt);
            let phi = (5.0_f64.sqrt() - 1.0) / 2.0;
            max_refine_tol = max_refine_tol.max((2.0 * dt) * phi.powi(REFINE_STEPS as i32));
        }
        let mut world_samples:Vec<Vec<DMat4>>=Vec::with_capacity(sample_times.len());
        let mut invalid_world=false;
        for &t in &sample_times {
            let wm=eval_world_mats_at(parsed,xform,anim_opt,t);
            if let Some(issue)=crate::xform::find_world_numeric_issue(parsed,meshes,&wm) {
                crate::xform::report_world_numeric(issue,&format!("{} t={t:.12}s",anim_opt.map(|a|a.name.as_str()).unwrap_or("rest")),receipt);
                invalid_world=true;break;
            }
            world_samples.push(wm);
        }
        if invalid_world {
            skipped_clips+=1;
            continue;
        }
        added_key_samples += added;
        base_pose_samples += sample_times.len();
        total_samples += sample_times.len();

        let pose_mesh_cache = std::cell::RefCell::new(PoseMeshCache::default());
        let eval_cached_node = |node_idx:usize, wm:&[DMat4], base_pose:Option<usize>| -> Option<PoseMesh> {
            pose_mesh_cache.borrow_mut().get_or_build(base_pose.map(|k|(node_idx,k)),
                || eval_node_mesh_for_mats(node_idx,wm))
        };

        // Verify LBS deformed triangle integrity across uniform and exact key samples
        for (&t, wm) in sample_times.iter().zip(world_samples.iter()) {
            for node in &parsed.root.nodes {
                if let (Some(mi), Some(si)) = (node.mesh, node.skin) {
                    if let (Some(mesh), Some(Some(skin))) = (meshes.get(mi), skins.get(si)) {
                        if let Some(def) = deform_skinned_mesh(mesh, skin, wm) {
                            check_deformed_mesh_integrity(&def, t, receipt, &mut flagged_deformed);
                        }
                    }
                }
            }
        }

        // Check fixed_mounts & pivot drift
        let rest_mats = &world_samples[0];
        for fm in &intent.fixed_mounts {
            let fm_idx = crate::xform::select_literal_or_explicit(&parsed.root.nodes,&xform.parents,&xform.roots,fm)
                .and_then(|v|if v.is_some(){Ok(v)}else{crate::xform::unique_name_selector(&parsed.root.nodes,&xform.parents,&format!("{fm}__geom"))});
            let fm_idx=match fm_idx{Ok(v)=>v,Err(e)=>{crate::xform::report_selector_error(receipt,fm,e);continue}};
            let Some(ni) = fm_idx else {
                receipt.add_finding(
                    Severity::Fail,
                    "FIXED_MOUNT_NOT_FOUND",
                    fm,
                    format!("fixed mount '{fm}' not found in GLB"),
                );
                continue;
            };
            let ni=match crate::xform::require_active_selector(&parsed.root.nodes,&xform.parents,&xform.roots,fm,ni){
                Ok(i)=>i,Err(e)=>{crate::xform::report_selector_error(receipt,fm,e);continue}
            };
            let rest_p = rest_mats[ni].w_axis.truncate();
            let rest_r = rest_mats[ni];
            for wm in &world_samples {
                let dp = (wm[ni].w_axis.truncate() - rest_p).length();
                let mat_diff = (0..4)
                    .map(|c| (wm[ni].col(c) - rest_r.col(c)).length())
                    .fold(0.0f64, f64::max);
                max_fixed_drift = max_fixed_drift.max(dp).max(mat_diff);
            }
        }

        // Pivot hinge drift relative to parent frame
        for ep in &intent.expected_pivots {
            let p_name = format!("{}__pivot", ep.node_id);
            let explicit=(ep.node_id.starts_with("@node:")||ep.node_id.starts_with("@path:"))&&crate::xform::selector_matches(&parsed.root.nodes,&ep.node_id).is_empty();
            let pi=if explicit {
                crate::xform::select_literal_or_explicit(&parsed.root.nodes,&xform.parents,&xform.roots,&ep.node_id).ok().flatten()
                    .filter(|&i|parsed.root.nodes[i].name.as_deref().is_some_and(|n|n.ends_with("__pivot")))
            }else{crate::xform::unique_name_selector(&parsed.root.nodes,&xform.parents,&p_name).ok().flatten()};
            if let Some(pi) = pi.filter(|&i|crate::xform::require_active_selector(&parsed.root.nodes,&xform.parents,&xform.roots,&ep.node_id,i).is_ok()) {
                let rest_local_pos = xform.node_trs[pi].translation;
                for wm in &world_samples {
                    let parent_mat = xform.parents[pi]
                        .map(|par| wm[par])
                        .unwrap_or(DMat4::IDENTITY);
                    let expected_pos = parent_mat.transform_point3(rest_local_pos);
                    let actual_pos = wm[pi].w_axis.truncate();
                    let drift = (actual_pos - expected_pos).length();
                    max_pivot_drift = max_pivot_drift.max(drift);
                }
            }
        }

        // Joints must stay together through the clip, not only at rest
        for (cp, a_nodes, b_nodes) in &resolved_contact {
            let Some(max_gap) = cp.max_gap_m else { continue };
            if duration <= 0.0 {
                continue;
            }
            let mut worst = (0.0f64, 0.0f64);
            let mut first_invalid=None;
            for (k, wm) in world_samples.iter().enumerate() {
                let mut gap = f64::INFINITY;
                let mut numeric_complete=true;
                for &na in a_nodes {
                    let Some(ma) = parsed.root.nodes[na].mesh else { numeric_complete=false; continue };
                    let (Some(mesh_a_ref), Some(bvh_a_ref)) = (meshes.get(ma), rest_bvh(ma)) else {
                        numeric_complete=false;continue;
                    };
                    let def_a = eval_cached_node(na, wm, Some(k));
                    let (mesh_a, bvh_a, mat_a) = match def_a {
                        Some(ref pair) => {let (dm,db)=pair.as_ref();(dm,db,&DMat4::IDENTITY)},
                        None => (mesh_a_ref, bvh_a_ref, &wm[na]),
                    };
                    for &nb in b_nodes {
                        let Some(mb) = parsed.root.nodes[nb].mesh else { numeric_complete=false; continue };
                        let (Some(mesh_b_ref), Some(bvh_b_ref)) = (meshes.get(mb), rest_bvh(mb)) else {
                            numeric_complete=false;continue;
                        };
                        let def_b = eval_cached_node(nb, wm, Some(k));
                        let (mesh_b, bvh_b, mat_b) = match def_b {
                            Some(ref pair) => {let (dm,db)=pair.as_ref();(dm,db,&DMat4::IDENTITY)},
                            None => (mesh_b_ref, bvh_b_ref, &wm[nb]),
                        };
                        let (d, _) = mesh_pair_distance(
                            mesh_a, bvh_a, mat_a, mesh_b, bvh_b, mat_b,
                        );
                        if d.is_finite() && d>=0.0 {gap=gap.min(d);} else {numeric_complete=false;}
                    }
                }
                if !numeric_complete || !gap.is_finite() {
                    first_invalid.get_or_insert(sample_times[k]);
                } else if gap > worst.0 {
                    worst = (gap, sample_times[k]);
                }
            }
            if let Some(t)=first_invalid {
                receipt.coverage_complete=false;
                receipt.add_finding(Severity::Fail,"NON_FINITE_CONTACT_DISTANCE",format!("{}:{}",cp.a,cp.b),
                    format!("{} contact distance is unrepresentable or missing at t={t:.12}s; spatial coverage incomplete",anim_opt.map(|a|a.name.as_str()).unwrap_or("rest")));
            }
            if worst.0 > max_gap {
                receipt.add_finding(
                    Severity::Fail,
                    "CONTACT_LOST_IN_MOTION",
                    format!("{}:{}", cp.a, cp.b),
                    format!(
                        "contact gap reaches {:.6} m at t={:.4}s > max_gap_m {max_gap:.6} m",
                        worst.0, worst.1
                    ),
                );
            }
        }

        // Clearance pair sweep. The original base evaluations had no
        // receipt side effects. Evaluate them pose-major so all pairs at one
        // exact pose can reuse immutable deformed meshes/BVHs, then refine
        // and emit findings in the original pair order. Per-pair sample order
        // and strict tie handling are unchanged.
        let eval_clearance_at_mats = |a_nodes:&[usize], b_nodes:&[usize], wm: &[DMat4], base_pose:Option<usize>| -> (f64, bool, bool) {
            let mut best = f64::INFINITY;
            let mut any_hit = false;
            let mut numeric_complete=true;
            for &na in a_nodes {
                let Some(ma) = parsed.root.nodes[na].mesh else { numeric_complete=false; continue };
                let (Some(mesh_a_ref), Some(bvh_a_ref)) = (meshes.get(ma), rest_bvh(ma)) else {
                    numeric_complete=false;continue;
                };
                let def_a = eval_cached_node(na, wm, base_pose);
                for &nb in b_nodes {
                    let Some(mb) = parsed.root.nodes[nb].mesh else { numeric_complete=false; continue };
                    let (Some(mesh_b_ref), Some(bvh_b_ref)) = (meshes.get(mb), rest_bvh(mb)) else {
                        numeric_complete=false;continue;
                    };
                    let def_b = eval_cached_node(nb, wm, base_pose);
                    let (mesh_a, bvh_a, mat_a) = match def_a {
                        Some(ref pair) => {let (dm,db)=pair.as_ref();(dm,db,&DMat4::IDENTITY)},
                        None => (mesh_a_ref, bvh_a_ref, &wm[na]),
                    };
                    let (mesh_b, bvh_b, mat_b) = match def_b {
                        Some(ref pair) => {let (dm,db)=pair.as_ref();(dm,db,&DMat4::IDENTITY)},
                        None => (mesh_b_ref, bvh_b_ref, &wm[nb]),
                    };
                    let (d, hit) = mesh_pair_distance(
                        mesh_a, bvh_a, mat_a, mesh_b, bvh_b, mat_b,
                    );
                    if !d.is_finite() || d<0.0 {
                        numeric_complete=false;continue;
                    }
                    if hit || one_inside_other(mesh_a, bvh_a, mat_a, mesh_b, bvh_b, mat_b) {
                        any_hit = true;
                        best = 0.0;
                    } else if d < best {
                        best = d;
                    }
                }
            }
            (best, any_hit, numeric_complete && best.is_finite())
        };


        let mut base_pair_results = vec![(0usize,f64::INFINITY,sample_times[0],0usize,None::<f64>);resolved_clearance.len()];
        pose_mesh_cache.borrow_mut().clear();
        for (k,wm) in world_samples.iter().enumerate() {
            // Retain only the current pose: no whole-clip geometry allocation.
            pose_mesh_cache.borrow_mut().clear();
            for (pi,(_,a_nodes,b_nodes)) in resolved_clearance.iter().enumerate() {
                let (d,hit,complete)=eval_clearance_at_mats(a_nodes,b_nodes,wm,Some(k));
                let (pair_hits,pair_min_d,pair_min_t,best_k,first_invalid)=&mut base_pair_results[pi];
                if !complete {first_invalid.get_or_insert(sample_times[k]);}
                if hit {*pair_hits+=1;}
                if d<*pair_min_d {*pair_min_d=d;*pair_min_t=sample_times[k];*best_k=k;}
            }
        }
        pose_mesh_cache.borrow_mut().clear();
        for (pi,(cp,a_nodes,b_nodes)) in resolved_clearance.iter().enumerate() {
            let pair_label = format!("{}<->{}", cp.a, cp.b);
            let (mut pair_hits,mut pair_min_d,mut pair_min_t,best_k,first_invalid)=base_pair_results[pi];
            let first_invalid=std::cell::Cell::new(first_invalid);
            let adaptive_invalid=std::cell::Cell::new(false);
            let eval_pair_at_mats = |wm:&[DMat4], base_pose:Option<usize>,time:Option<f64>| {
                let (d,hit,complete)=eval_clearance_at_mats(a_nodes,b_nodes,wm,base_pose);
                if !complete {
                    if let Some(t)=time {if first_invalid.get().is_none(){first_invalid.set(Some(t));}}
                    else {adaptive_invalid.set(true);}
                }
                (d,hit)
            };
            let mut invalid_refinement_world=false;

            // 12-step golden-section refinement around global minimum bracket [lo, hi]
            if duration > 0.0 && sample_times.len() >= 2 {
                let mut lo = if best_k > 0 {
                    sample_times[best_k - 1]
                } else {
                    sample_times[0]
                };
                let mut hi = if best_k + 1 < sample_times.len() {
                    sample_times[best_k + 1]
                } else {
                    sample_times[sample_times.len() - 1]
                };
                let phi = (5.0_f64.sqrt() - 1.0) / 2.0;
                let mut c = hi - phi * (hi - lo);
                let mut d = lo + phi * (hi - lo);

                let mut eval_at = |t: f64| -> (f64, bool) {
                    let wm = eval_world_mats_at(parsed, xform, anim_opt, t);
                    if let Some(issue)=crate::xform::find_world_numeric_issue(parsed,meshes,&wm) {
                        if !invalid_refinement_world {
                            crate::xform::report_world_numeric(issue,&format!("{} refinement t={t:.12}s",anim_opt.map(|a|a.name.as_str()).unwrap_or("rest")),receipt);
                        }
                        invalid_refinement_world=true;
                        return (f64::INFINITY,false);
                    }
                    eval_pair_at_mats(&wm,None,Some(t))
                };

                let (mut fc, hc) = eval_at(c);
                let (mut fd, hd) = eval_at(d);
                total_samples += 2;
                if hc || hd {
                    pair_hits += 1;
                }
                if fc < pair_min_d {
                    pair_min_d = fc;
                    pair_min_t = c;
                }
                if fd < pair_min_d {
                    pair_min_d = fd;
                    pair_min_t = d;
                }

                for _ in 0..REFINE_STEPS {
                    if fc < fd {
                        hi = d;
                        d = c;
                        fd = fc;
                        c = hi - phi * (hi - lo);
                        let (v, hv) = eval_at(c);
                        fc = v;
                        total_samples += 1;
                        if hv {
                            pair_hits += 1;
                        }
                        if v < pair_min_d {
                            pair_min_d = v;
                            pair_min_t = c;
                        }
                    } else {
                        lo = c;
                        c = d;
                        fc = fd;
                        d = lo + phi * (hi - lo);
                        let (v, hv) = eval_at(d);
                        fd = v;
                        total_samples += 1;
                        if hv {
                            pair_hits += 1;
                        }
                        if v < pair_min_d {
                            pair_min_d = v;
                            pair_min_t = d;
                        }
                    }
                }
            }

            // Opt-in strict clearance scope; retain baseline sampled findings and
            // fail precedence. Unsupported or exhausted proof cannot PassScope.
            if intent.require_continuous_clearance
                && first_invalid.get().is_none() && !invalid_refinement_world && duration > 0.0 && pair_hits==0 && pair_min_d>=cp.min_clearance_m {
                let proof=if receipt.metrics.degenerate_triangles>0 || receipt.metrics.duplicate_faces>0 ||
                    receipt.metrics.non_manifold_edges>0 || receipt.metrics.inconsistent_winding_edges>0 {
                    TranslationProof::incomplete("geometry topology checks not clean")
                } else {
                    adaptive_translation_clearance(parsed,meshes,xform,anim_opt.unwrap(),a_nodes,b_nodes,cp.min_clearance_m,&|wm| {let result=eval_pair_at_mats(wm,None,None);if adaptive_invalid.get(){(f64::INFINITY,false)}else{result}},TRANSLATION_PROOF_MAX_TOTAL_EVALS.saturating_sub(adaptive_evaluations))
                };
                total_samples+=proof.evaluations;
                adaptive_evaluations+=proof.evaluations;
                if !matches!(&proof.status,TranslationProofStatus::Incomplete(_)) && proof.min_sample<pair_min_d {
                    pair_min_d=proof.min_sample;pair_min_t=proof.min_time;
                }
                pair_hits+=proof.hits;
                if let Some((issue,t))=proof.numeric_issue {
                    crate::xform::report_world_numeric(issue,&format!("{} adaptive t={t:.12}s",anim_opt.map(|a|a.name.as_str()).unwrap_or("rest")),receipt);
                }
                match proof.status {
                    TranslationProofStatus::Certified=>receipt.add_finding(Severity::Info,"TRANSLATION_PROOF_CERTIFIED",&pair_label,format!("restricted translation-only separation bound >= {:.9} m; {} exact geometry evaluations",proof.lower_bound,proof.evaluations)),
                    TranslationProofStatus::Witness=>receipt.add_finding(Severity::Fail,"TRANSLATION_PROOF_WITNESS",&pair_label,format!("restricted translation-only witnessed distance {:.9} m at t={:.12}s; {} exact geometry evaluations",proof.min_sample,proof.min_time,proof.evaluations)),
                    TranslationProofStatus::Incomplete(reason)=>{receipt.coverage_complete=false;receipt.add_finding(Severity::Review,"TRANSLATION_PROOF_INCOMPLETE",&pair_label,format!("{reason}; {} exact geometry evaluations; sampled proof minimum {:?} m; continuous coverage incomplete",proof.evaluations,proof.min_sample.is_finite().then_some(proof.min_sample)));}
                }
            }

            if first_invalid.get().is_some() || adaptive_invalid.get() {
                receipt.coverage_complete=false;
                let at=first_invalid.get().map(|t|format!("t={t:.12}s")).unwrap_or_else(||"adaptive evaluation".to_string());
                receipt.add_finding(Severity::Fail,"NON_FINITE_CLEARANCE_DISTANCE",&pair_label,
                    format!("{} clearance distance is unrepresentable or missing at {at}; spatial coverage incomplete",anim_opt.map(|a|a.name.as_str()).unwrap_or("rest")));
            }
            if pair_min_d < global_min_dist {
                global_min_dist = pair_min_d;
                global_closest_pair = Some(pair_label.clone());
                global_closest_time = Some(pair_min_t);
            }
            total_interpenetrations += pair_hits;

            if pair_hits > 0 {
                receipt.add_finding(
                    Severity::Fail,
                    "CLEARANCE_INTERPENETRATION",
                    &pair_label,
                    format!(
                        "triangles interpenetrate during sweep ({pair_hits} hit samples, closest t={pair_min_t:.4}s)"
                    ),
                );
            } else if pair_min_d < cp.min_clearance_m {
                receipt.add_finding(
                    Severity::Fail,
                    "CLEARANCE_BELOW_MIN",
                    &pair_label,
                    format!(
                        "min clearance {pair_min_d:.6} m < required {:.6} m at t={pair_min_t:.4}s",
                        cp.min_clearance_m
                    ),
                );
            }
        }

        // Skinned continuous clash sweep across all skinned nodes & connected sub-components
        if skinned_comps.len() >= 2 {
            let n_sc = skinned_comps.len();
            let mut active_pairs: Vec<(usize, usize)> = Vec::new();
            for ci in 0..n_sc {
                for cj in (ci + 1)..n_sc {
                    let na = skinned_comps[ci].node_idx;
                    let nb = skinned_comps[cj].node_idx;
                    if na != nb && cleared_node_pairs.contains(&(na.min(nb), nb.max(na))) {
                        continue;
                    }
                    active_pairs.push((ci, cj));
                }
            }

            if !active_pairs.is_empty() {
                let n_pairs = active_pairs.len();
                let mut pair_hits = vec![0usize; n_pairs];
                let mut pair_min_d = vec![f64::INFINITY; n_pairs];
                let mut pair_min_t = vec![sample_times[0]; n_pairs];
                let mut pair_best_k = vec![0usize; n_pairs];

                for (k, wm) in world_samples.iter().enumerate() {
                    let deformed_all: Vec<Option<DecodedMesh>> = skinned_comps
                        .iter()
                        .map(|sc| {
                            let skin = skins[sc.skin_idx].as_ref()?;
                            deform_skinned_mesh(&sc.mesh, skin, wm)
                        })
                        .collect();
                    let mut lazy_bvhs: Vec<Option<MeshBvh>> = (0..n_sc).map(|_| None).collect();

                    for (pi, &(ci, cj)) in active_pairs.iter().enumerate() {
                        let (Some(ref da), Some(ref db)) = (&deformed_all[ci], &deformed_all[cj])
                        else {
                            continue;
                        };
                        let d2_aabb = aabb_dist_sq(
                            da.local_aabb_min,
                            da.local_aabb_max,
                            db.local_aabb_min,
                            db.local_aabb_max,
                        );
                        let aabb_d = d2_aabb.sqrt();
                        if aabb_d < pair_min_d[pi] && d2_aabb > 0.0 {
                            pair_min_d[pi] = aabb_d;
                            pair_min_t[pi] = sample_times[k];
                            pair_best_k[pi] = k;
                        }
                        if d2_aabb > 1e-18 {
                            continue;
                        }
                        if lazy_bvhs[ci].is_none() {
                            lazy_bvhs[ci] = Some(MeshBvh::build(da));
                        }
                        if lazy_bvhs[cj].is_none() {
                            lazy_bvhs[cj] = Some(MeshBvh::build(db));
                        }
                        let bvh_a = lazy_bvhs[ci].as_ref().unwrap();
                        let bvh_b = lazy_bvhs[cj].as_ref().unwrap();
                        let (d, hit) = mesh_pair_distance(
                            da,
                            bvh_a,
                            &DMat4::IDENTITY,
                            db,
                            bvh_b,
                            &DMat4::IDENTITY,
                        );
                        let swallowed = d2_aabb == 0.0
                            && one_inside_other(
                                da,
                                bvh_a,
                                &DMat4::IDENTITY,
                                db,
                                bvh_b,
                                &DMat4::IDENTITY,
                            );
                        if hit || swallowed {
                            pair_hits[pi] += 1;
                            pair_min_d[pi] = 0.0;
                            pair_min_t[pi] = sample_times[k];
                            pair_best_k[pi] = k;
                        } else if d < pair_min_d[pi] {
                            pair_min_d[pi] = d;
                            pair_min_t[pi] = sample_times[k];
                            pair_best_k[pi] = k;
                        }
                    }
                }

                // Golden-section refinement for close near-miss skinned pairs to catch sub-step clashes
                if duration > 0.0 && sample_times.len() >= 2 {
                    let phi = (5.0_f64.sqrt() - 1.0) / 2.0;
                    for (pi, &(ci, cj)) in active_pairs.iter().enumerate() {
                        if pair_hits[pi] > 0 || pair_min_d[pi] > 0.015 {
                            continue;
                        }
                        let bk = pair_best_k[pi];
                        let mut lo = if bk > 0 {
                            sample_times[bk - 1]
                        } else {
                            sample_times[0]
                        };
                        let mut hi = if bk + 1 < sample_times.len() {
                            sample_times[bk + 1]
                        } else {
                            sample_times[sample_times.len() - 1]
                        };
                        let sc_a = &skinned_comps[ci];
                        let sc_b = &skinned_comps[cj];
                        let mut reported_invalid_world=false;
                        let mut eval_pair_t = |t: f64| -> (f64, bool) {
                            let wm = eval_world_mats_at(parsed, xform, anim_opt, t);
                            if let Some(issue)=crate::xform::find_world_numeric_issue(parsed,meshes,&wm) {
                                if !reported_invalid_world {
                                    crate::xform::report_world_numeric(issue,&format!("{} skinned refinement t={t:.12}s",anim_opt.map(|a|a.name.as_str()).unwrap_or("rest")),receipt);
                                }
                                reported_invalid_world=true;
                                return (f64::INFINITY,false);
                            }
                            let (Some(sa), Some(sb)) = (
                                skins[sc_a.skin_idx].as_ref(),
                                skins[sc_b.skin_idx].as_ref(),
                            ) else {
                                return (f64::INFINITY, false);
                            };
                            let (Some(da), Some(db)) = (
                                deform_skinned_mesh(&sc_a.mesh, sa, &wm),
                                deform_skinned_mesh(&sc_b.mesh, sb, &wm),
                            ) else {
                                return (f64::INFINITY, false);
                            };
                            let d2 = aabb_dist_sq(
                                da.local_aabb_min,
                                da.local_aabb_max,
                                db.local_aabb_min,
                                db.local_aabb_max,
                            );
                            if d2 > 0.015 * 0.015 {
                                return (d2.sqrt(), false);
                            }
                            let bvh_a = MeshBvh::build(&da);
                            let bvh_b = MeshBvh::build(&db);
                            let (d, hit) = mesh_pair_distance(
                                &da,
                                &bvh_a,
                                &DMat4::IDENTITY,
                                &db,
                                &bvh_b,
                                &DMat4::IDENTITY,
                            );
                            let swallowed = d2 == 0.0
                                && one_inside_other(
                                    &da,
                                    &bvh_a,
                                    &DMat4::IDENTITY,
                                    &db,
                                    &bvh_b,
                                    &DMat4::IDENTITY,
                                );
                            if hit || swallowed {
                                (0.0, true)
                            } else {
                                (d, false)
                            }
                        };

                        let mut c = hi - phi * (hi - lo);
                        let mut d = lo + phi * (hi - lo);
                        let (mut fc, hc) = eval_pair_t(c);
                        let (mut fd, hd) = eval_pair_t(d);
                        total_samples += 2;
                        if hc || hd {
                            pair_hits[pi] += 1;
                        }
                        if fc < pair_min_d[pi] {
                            pair_min_d[pi] = fc;
                            pair_min_t[pi] = c;
                        }
                        if fd < pair_min_d[pi] {
                            pair_min_d[pi] = fd;
                            pair_min_t[pi] = d;
                        }
                        for _ in 0..REFINE_STEPS {
                            if fc < fd {
                                hi = d;
                                d = c;
                                fd = fc;
                                c = hi - phi * (hi - lo);
                                let (v, hv) = eval_pair_t(c);
                                fc = v;
                                total_samples += 1;
                                if hv {
                                    pair_hits[pi] += 1;
                                }
                                if v < pair_min_d[pi] {
                                    pair_min_d[pi] = v;
                                    pair_min_t[pi] = c;
                                }
                            } else {
                                lo = c;
                                c = d;
                                fc = fd;
                                d = lo + phi * (hi - lo);
                                let (v, hv) = eval_pair_t(d);
                                fd = v;
                                total_samples += 1;
                                if hv {
                                    pair_hits[pi] += 1;
                                }
                                if v < pair_min_d[pi] {
                                    pair_min_d[pi] = v;
                                    pair_min_t[pi] = d;
                                }
                            }
                        }
                    }
                }

                for (pi, &(ci, cj)) in active_pairs.iter().enumerate() {
                    if pair_hits[pi] > 0 {
                        let pair_label =
                            format!("{}<->{}", skinned_comps[ci].name, skinned_comps[cj].name);
                        total_interpenetrations += pair_hits[pi];
                        if pair_min_d[pi] < global_min_dist {
                            global_min_dist = pair_min_d[pi];
                            global_closest_pair = Some(pair_label.clone());
                            global_closest_time = Some(pair_min_t[pi]);
                        }
                        receipt.add_finding(
                            Severity::Fail,
                            "SKINNED_CLEARANCE_INTERPENETRATION",
                            &pair_label,
                            format!(
                                "skinned components interpenetrate during sweep ({} hit samples, closest t={:.4}s)",
                                pair_hits[pi], pair_min_t[pi]
                            ),
                        );
                    }
                }
            }
        }
    }

    if max_fixed_drift > 1e-5 {
        receipt.add_finding(
            Severity::Fail,
            "FIXED_MOUNT_DRIFT",
            "fixed_mounts",
            format!("fixed mount drifted by {max_fixed_drift:.3e} m > 1e-5 m"),
        );
    }
    if max_pivot_drift > 1e-4 {
        receipt.add_finding(
            Severity::Fail,
            "PIVOT_DRIFT",
            "expected_pivots",
            format!("pivot hinge drifted by {max_pivot_drift:.3e} m > 1e-4 m"),
        );
    }

    receipt.metrics.min_clearance_m = global_min_dist.is_finite().then_some(global_min_dist);
    receipt.metrics.closest_pair = global_closest_pair;
    receipt.metrics.closest_time_s = global_closest_time;
    receipt.metrics.interpenetrations = total_interpenetrations;
    receipt.metrics.pivot_max_drift_m = max_pivot_drift;
    receipt.metrics.fixed_mount_max_drift_m = max_fixed_drift;
    receipt.metrics.dt_s = max_dt;
    receipt.metrics.refinement_tol_s = max_refine_tol;
    receipt.metrics.sweep_samples = total_samples;
    receipt.metrics.sampling_disclaimer = format!(
        "discrete sweep with {UNIFORM_STEPS} uniform intervals (dt_s={max_dt:.6}) union exact decoded key timestamps; base poses={base_pose_samples}, additional unique key poses={added_key_samples}; {REFINE_STEPS}-step local golden-section refinement (refinement_tol_s={max_refine_tol:.6}), refinement evaluations={}; caps {MAX_SWEEP_POSES} poses and {MAX_SWEEP_WORLD_MATRICES} cached world matrices per clip, skipped clips/rest schedules={skipped_clips}; sweep_samples counts base poses plus per-pair refinement evaluations; between-key tunneling is not analytically bounded", total_samples - base_pose_samples - adaptive_evaluations
    );
    if intent.require_continuous_clearance {
        receipt.metrics.sampling_disclaimer.push_str(&format!("; opt-in restricted convex rigid translation-only interval proof adds {adaptive_evaluations} exact geometry evaluations to sweep_samples; caps {TRANSLATION_PROOF_MAX_EVALS} evaluations per pair/clip and {TRANSLATION_PROOF_MAX_TOTAL_EVALS} total; unsupported or exhausted proof marks coverage incomplete; not universal CCD"));
    }
}

#[cfg(test)]
mod key_sample_tests {
    use super::*;
    fn channel(times: Vec<f64>) -> DecodedChannel {
        let n = times.len();
        DecodedChannel { path: ChannelPath::Translation, interp: InterpMode::Linear,
            times, values: SamplerValues::Vec3(vec![DVec3::ZERO;n]) }
    }
    #[test]
    fn exact_sorted_union_dedups_across_channels_and_preserves_adjacent_endpoints() {
        let low = f32::from_bits(1) as f64;
        let high = f32::from_bits(1.0f32.to_bits()-1) as f64;
        let mut channels = HashMap::new();
        channels.insert(4, vec![channel(vec![-0.0,low,0.5,high,1.0])]);
        channels.insert(1, vec![channel(vec![0.0,0.5,high,1.0])]);
        let a = DecodedAnim {name:"keys".into(),duration_s:1.0,channels_by_node:channels};
        let (v,added) = union_sample_times(Some(&a),10).unwrap();
        assert_eq!(added,2); assert_eq!(v.len(),67);
        assert_eq!(v[0].to_bits(),0); assert_eq!(v[1],low);
        assert_eq!(v[v.len()-2],high); assert_eq!(*v.last().unwrap(),1.0);
        assert!(v.windows(2).all(|w|w[0]<w[1]));
    }
    #[test]
    fn exact_cap_and_overflow_never_return_truncated_plan() {
        let mut channels = HashMap::new();
        // 4096 + all 65 uniform times (overlap is not guaranteed).
        channels.insert(0,vec![channel((0..=4096).map(|i|i as f64/4096.0).collect())]);
        let a = DecodedAnim{name:"large".into(),duration_s:1.0,channels_by_node:channels};
        assert_eq!(union_sample_times(Some(&a),1),Err(MAX_SWEEP_POSES));
        let mut exact = HashMap::new();
        exact.insert(0, vec![channel((0..=4096).filter(|&i| i != 1).map(|i| i as f64 / 4096.0).collect())]);
        let exact = DecodedAnim { name: "exact".into(), duration_s: 1.0, channels_by_node: exact };
        let (v, added) = union_sample_times(Some(&exact), 1).unwrap();
        assert_eq!(v.len(), MAX_SWEEP_POSES);
        assert_eq!(added, MAX_SWEEP_POSES - 65);
        let mut invalid = HashMap::new();
        invalid.insert(0, vec![channel(vec![0.0, f64::NAN, 1.0])]);
        let invalid = DecodedAnim { name: "invalid".into(), duration_s: 1.0, channels_by_node: invalid };
        assert_eq!(union_sample_times(Some(&invalid), 1), Err(MAX_SWEEP_POSES));
        let b = DecodedAnim{name:"uniform".into(),duration_s:1.0,channels_by_node:HashMap::new()};
        assert_eq!(union_sample_times(Some(&b),20_000),Err(50));
        assert_eq!(union_sample_times(None,1).unwrap(),(vec![0.0],0));
    }
}

#[cfg(test)]
mod zero_aabb_tests {
    use super::*;
    #[test]
    fn overlap_sweep_matches_full_zero_prefix_and_stable_order() {
        let mut b=Vec::new();
        for i in 0..600usize {
            let p=DVec3::new(((i*47)%83)as f64*0.01,((i*31)%67)as f64*0.01,((i*19)%29)as f64*0.01);
            b.push((p,p+DVec3::splat(0.025+((i*7)%11)as f64*0.002)));
        }
        // Include disjoint boxes whose positive gap squared underflows to zero.
        b.extend([(DVec3::splat(-1e-200),DVec3::splat(-1e-200)),
                  (DVec3::splat(1e-200),DVec3::splat(1e-200)),
                  (DVec3::ZERO,DVec3::ZERO)]);
        let got=zero_aabb_candidates(&b).unwrap();
        for i in 0..b.len() {
            let want:Vec<_>=(0..b.len()).filter(|&j| i!=j && aabb_dist_sq(b[i].0,b[i].1,b[j].0,b[j].1)==0.).collect();
            assert_eq!(got[i],want,"part {i}");
        }
        assert!(zero_aabb_candidates(&[(DVec3::NAN,DVec3::ZERO)]).is_none());
        assert!(zero_aabb_candidates(&[(DVec3::ONE,DVec3::ZERO)]).is_none());
        // Dense overlap cap returns fallback, never silently drops pairs.
        assert!(zero_aabb_candidates(&vec![(DVec3::ZERO,DVec3::ONE);1500]).is_none());
    }
}


#[cfg(test)]
mod pose_mesh_cache_tests {
    use super::*;
    fn mesh_at(x:f64)->(DecodedMesh,MeshBvh) {
        let m=DecodedMesh{mesh_index:0,name:"pose".into(),positions:vec![DVec3::new(x,0.,0.),DVec3::new(x,1.,0.),DVec3::new(x,0.,1.)],
            triangles:vec![[0,1,2]],joints:vec![],weights:vec![],local_aabb_min:DVec3::new(x,0.,0.),local_aabb_max:DVec3::new(x,1.,1.),signed_volume:0.,welded_boundary_edges:3};
        let b=MeshBvh::build(&m);(m,b)
    }
    #[test]
    fn base_pose_node_reuse_distinct_pose_and_bounded_fallback() {
        let mut cache=PoseMeshCache::default();
        let first=cache.get_or_build(Some((7,0)),||Some(mesh_at(0.))).unwrap();
        let reuse=cache.get_or_build(Some((7,0)),||panic!("same base pose build should be reused")).unwrap();
        assert!(std::rc::Rc::ptr_eq(&first,&reuse));
        let next=cache.get_or_build(Some((7,1)),||Some(mesh_at(1.))).unwrap();
        let other=cache.get_or_build(Some((8,0)),||Some(mesh_at(2.))).unwrap();
        assert_eq!(next.0.positions[0].x,1.);assert_eq!(other.0.positions[0].x,2.);
        let uncached=cache.get_or_build(None,||Some(mesh_at(3.))).unwrap();
        assert_eq!(uncached.0.positions[0].x,3.);
        assert_eq!(cache.entries.len(),3);
        cache.bytes=POSE_MESH_CACHE_BYTES;
        let fallback=cache.get_or_build(Some((7,2)),||Some(mesh_at(4.))).unwrap();
        assert_eq!(fallback.0.positions[0].x,4.);assert!(!cache.entries.contains_key(&(7,2)));
        assert!(cache.get_or_build(Some((9,9)),||None).is_none());
        cache.clear();
        assert!(cache.entries.is_empty() && cache.bytes==0);
        let next_clip=cache.get_or_build(Some((7,0)),||Some(mesh_at(5.))).unwrap();
        assert_eq!(next_clip.0.positions[0].x,5.);
    }
}

#[cfg(test)]
fn mesh_pair_distance_legacy_oracle(
    mesh_a: &DecodedMesh,
    bvh_a: &MeshBvh,
    mat_a: &DMat4,
    mesh_b: &DecodedMesh,
    bvh_b: &MeshBvh,
    mat_b: &DMat4,
) -> (f64, bool) {
    if bvh_a.nodes.is_empty() || bvh_b.nodes.is_empty() {
        return (f64::INFINITY, false);
    }

    let mut best_sq = f64::INFINITY;
    let mut hit = false;
    let mut heap = BinaryHeap::new();

    let (wa_min, wa_max) = world_aabb(bvh_a.nodes[0].min, bvh_a.nodes[0].max, mat_a);
    let (wb_min, wb_max) = world_aabb(bvh_b.nodes[0].min, bvh_b.nodes[0].max, mat_b);
    heap.push(HeapItem {
        dist_sq: aabb_dist_sq(wa_min, wa_max, wb_min, wb_max),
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
                let ta = mesh_a.triangles[tai];
                let a0 = mat_a.transform_point3(mesh_a.positions[ta[0] as usize]);
                let a1 = mat_a.transform_point3(mesh_a.positions[ta[1] as usize]);
                let a2 = mat_a.transform_point3(mesh_a.positions[ta[2] as usize]);
                let ta_min = a0.min(a1).min(a2);
                let ta_max = a0.max(a1).max(a2);

                for &tbi in &bvh_b.tri_indices[nb.tri_start..nb.tri_start + nb.tri_count] {
                    let tb = mesh_b.triangles[tbi];
                    let b0 = mat_b.transform_point3(mesh_b.positions[tb[0] as usize]);
                    let b1 = mat_b.transform_point3(mesh_b.positions[tb[1] as usize]);
                    let b2 = mat_b.transform_point3(mesh_b.positions[tb[2] as usize]);
                    let tb_min = b0.min(b1).min(b2);
                    let tb_max = b0.max(b1).max(b2);

                    if aabb_dist_sq(ta_min, ta_max, tb_min, tb_max) >= best_sq {
                        continue;
                    }
                    let (d2, tri_hit) = tri_tri_dist_sq_and_hit(a0, a1, a2, b0, b1, b2);
                    if tri_hit {
                        return (0.0, true);
                    }
                    if d2 < best_sq {
                        best_sq = d2;
                        hit = false;
                    }
                }
            }
        } else {
            let split_a = !na.is_leaf()
                && (nb.is_leaf()
                    || (na.max - na.min).length_squared() >= (nb.max - nb.min).length_squared());
            if split_a {
                let (wb_min, wb_max) = world_aabb(nb.min, nb.max, mat_b);
                for child in [na.left, na.right] {
                    let nc = &bvh_a.nodes[child];
                    let (wc_min, wc_max) = world_aabb(nc.min, nc.max, mat_a);
                    let d2 = aabb_dist_sq(wc_min, wc_max, wb_min, wb_max);
                    if d2 < best_sq {
                        heap.push(HeapItem {
                            dist_sq: d2,
                            a_node: child,
                            b_node: item.b_node,
                        });
                    }
                }
            } else {
                let (wa_min, wa_max) = world_aabb(na.min, na.max, mat_a);
                for child in [nb.left, nb.right] {
                    let nc = &bvh_b.nodes[child];
                    let (wc_min, wc_max) = world_aabb(nc.min, nc.max, mat_b);
                    let d2 = aabb_dist_sq(wa_min, wa_max, wc_min, wc_max);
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

    (best_sq.sqrt(), hit)
}

#[cfg(test)]
mod query_transform_cache_tests {
    use super::*;
    fn mesh(seed:usize)->DecodedMesh{
        let mut p=Vec::new();let mut t=Vec::new();
        // Disconnected irregular triangles including degenerates and ties;
        // enough nodes/leaves to exercise both heap branches.
        for i in 0..44usize {
            let x=((i*17+seed*3)%29) as f64*0.03;
            let y=((i*13+seed*7)%31) as f64*0.02;
            let z=((i*7+seed*11)%23) as f64*0.01;
            let a=DVec3::new(x,y,z);let b=a+DVec3::new(0.02,0.01,0.003);
            let c=if i%11==0{b}else{a+DVec3::new(0.005,0.03,0.017)};
            let n=p.len() as u32;p.extend([a,b,c]);t.push([n,n+1,n+2]);
        }
        let lo=p.iter().fold(DVec3::splat(f64::INFINITY),|a,&v|a.min(v));
        let hi=p.iter().fold(DVec3::splat(f64::NEG_INFINITY),|a,&v|a.max(v));
        DecodedMesh{mesh_index:0,name:"query".into(),positions:p,triangles:t,joints:vec![],weights:vec![],local_aabb_min:lo,local_aabb_max:hi,signed_volume:0.,welded_boundary_edges:1}
    }
    #[test]
    fn exact_query_cache_matches_legacy_bits_and_hit_order(){
        let a=mesh(1);let b=mesh(2);let ab=MeshBvh::build(&a);let bb=MeshBvh::build(&b);
        let mut matrices=vec![DMat4::IDENTITY,DMat4::from_translation(DVec3::new(0.2,-0.1,0.01)),
            DMat4::from_scale_rotation_translation(DVec3::new(2.,0.5,-1.),DQuat::from_rotation_y(0.37),DVec3::new(-0.02,0.,0.3)),
            DMat4::from_translation(DVec3::new(-0.0,0.0,-0.0))];
        let mut shear=DMat4::IDENTITY;shear.y_axis.x=0.3;matrices.push(shear);
        let mut nonfinite=DMat4::IDENTITY;nonfinite.w_axis.x=f64::INFINITY;matrices.push(nonfinite);
        for ma in &matrices{for mb in &matrices{
            let want=mesh_pair_distance_legacy_oracle(&a,&ab,ma,&b,&bb,mb);
            let got=mesh_pair_distance(&a,&ab,ma,&b,&bb,mb);
            assert_eq!((got.0.to_bits(),got.1),(want.0.to_bits(),want.1));
        }}
        let tie=mesh_pair_distance(&a,&ab,&DMat4::IDENTITY,&a,&ab,&DMat4::IDENTITY);
        let want=mesh_pair_distance_legacy_oracle(&a,&ab,&DMat4::IDENTITY,&a,&ab,&DMat4::IDENTITY);
        assert_eq!((tie.0.to_bits(),tie.1),(want.0.to_bits(),want.1));
    }
    #[test]
    fn cache_hit_and_budget_fallback_are_exact(){
        let mut c=QueryIndexCache::<u64>::new(4,1024);
        assert_eq!(*c.get(2,||7),7);
        assert_eq!(*c.get(2,||panic!("same index must reuse")),7);
        let mut fallback=QueryIndexCache::<u64>::new(100,1);
        assert!(fallback.slots.is_empty());
        assert_eq!(*fallback.get(2,||7),7);
        assert_eq!(*fallback.get(2,||8),8);
    }
}

#[cfg(test)]
#[path = "motion_point_inside_tests.rs"]
mod point_inside_tests;
