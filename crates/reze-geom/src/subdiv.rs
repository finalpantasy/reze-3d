mod fields;

use fields::{Field, Skin};
use glam::DVec3;
use rayon::prelude::*;
use reze_ops::SubdivCrease;
use reze_types::{MeshData, RezeError, RezeResult, ScalarInput};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct QuantPos([u64; 3]);

fn quant_pos_scaled(p: [f32; 3], inv_eps: f64) -> QuantPos {
    // Keep large finite cell numbers distinct instead of saturating to i64.
    QuantPos(p.map(|v| {
        let cell = (v as f64 * inv_eps).round();
        if cell == 0.0 { 0 } else { cell.to_bits() }
    }))
}

/// Keep the ordinary seam tolerance unless a weld erases or flips a face.
/// In the affected cells use the shortest triangle altitude as the local
/// scale, so that the new tolerance still absorbs roundoff at split seams.
fn refine_welds(base: &MeshData, welded: &mut [u32], verts: &mut Vec<DVec3>) {
    let mut scales = HashMap::<u32, f64>::new();
    for tri in &base.indices {
        let cells = tri.map(|i| welded[i as usize]);
        let [a, b, c] = cells.map(|v| verts[v as usize]);
        let [x, y, z] = tri.map(|i| DVec3::from_array(base.positions[i as usize].map(f64::from)));
        if x == a && y == b && z == c {
            continue;
        }
        let n = (y - x).cross(z - x);
        if n == DVec3::ZERO || n.dot((b - a).cross(c - a)) > 0.0 {
            continue;
        }
        let longest = (y - x).length().max((z - x).length()).max((z - y).length());
        let inv = 1e5 * longest / n.length();
        for (cell, point) in cells.into_iter().zip([x, y, z]) {
            if point != verts[cell as usize] {
                let scale = scales.entry(cell).or_default();
                *scale = scale.max(inv);
            }
        }
    }
    if scales.is_empty() {
        return;
    }
    let mut refined = HashMap::new();
    for (&cell, &inv) in &scales {
        let key = quant_pos_scaled(pos3(verts[cell as usize]), inv);
        refined.insert((cell, key), cell);
    }
    for (&p, cell) in base.positions.iter().zip(welded) {
        if let Some(&inv) = scales.get(cell) {
            let key = quant_pos_scaled(p, inv);
            *cell = *refined.entry((*cell, key)).or_insert_with(|| {
                let i = verts.len() as u32;
                verts.push(DVec3::from_array(p.map(f64::from)));
                i
            });
        }
    }
}

#[inline]
fn norm_f32(v: f32) -> f32 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

#[inline]
fn pos3(v: DVec3) -> [f32; 3] {
    [
        norm_f32(v.x as f32),
        norm_f32(v.y as f32),
        norm_f32(v.z as f32),
    ]
}

#[inline]
fn edge_key(a: u32, b: u32) -> u64 {
    if a < b {
        ((a as u64) << 32) | (b as u64)
    } else {
        ((b as u64) << 32) | (a as u64)
    }
}

struct CageMesh {
    verts: Vec<DVec3>,
    face_verts: Vec<u32>,
    face_uvs: Vec<[f32; 2]>,
    colors: Field<[f32; 4]>,
    skin: Field<Skin>,
    face_offsets: Vec<u32>,
    all_quads: bool,
    creases: HashMap<u64, f32>,
    /// Vertices where separate sheets meet only at that point. Subdivision keeps their
    /// numbers and never adds more, so they are found once, on the input cage.
    point_contacts: Vec<u32>,
    /// Two faces folded onto the same corner, or a face that visits a vertex twice. Splitting
    /// the new quads then gives two of them one diagonal, so edges have to be matched by sorting.
    folded: bool,
}

impl CageMesh {
    #[inline]
    fn num_faces(&self) -> usize {
        self.face_offsets.len().saturating_sub(1)
    }

    #[inline]
    fn face_slice(&self, fi: usize) -> &[u32] {
        let a = self.face_offsets[fi] as usize;
        let b = self.face_offsets[fi + 1] as usize;
        &self.face_verts[a..b]
    }

    #[inline]
    fn face_uv_slice(&self, fi: usize) -> &[[f32; 2]] {
        let a = self.face_offsets[fi] as usize;
        let b = self.face_offsets[fi + 1] as usize;
        &self.face_uvs[a..b]
    }
}

#[derive(Clone, Copy)]
struct HalfEdge {
    key: u64,
    dir_u: u32,
    face: u32,
    corner: u32,
}

#[derive(Clone, Copy)]
struct EdgeRec {
    u: u32,
    v: u32,
    f0: u32,
    f1: u32, // u32::MAX if boundary
    /// The corner each face starts this edge from; `c0 < c1`.
    c0: u32,
    c1: u32, // u32::MAX if boundary
}

struct EdgeTable {
    edges: Vec<EdgeRec>,
    corner_edge: Vec<u32>,
    has_boundary: bool,
}

/// The most triangles a subdivision may make; the limit is on size, not on the number of levels.
pub const MAX_SUBDIV_TRIANGLES: u64 = 4_000_000;

fn check_levels(op: &str, levels: u32, corners: usize) -> RezeResult<()> {
    // every corner makes one quad at level 1, every quad four at each further level
    let tris = 4u64.saturating_pow(levels.saturating_sub(1)).saturating_mul(2 * corners as u64);
    if levels == 0 || tris > MAX_SUBDIV_TRIANGLES {
        return Err(RezeError::invalid(format!(
            "{op} levels {levels} would make {tris} triangles; levels start at 1 and the limit is {MAX_SUBDIV_TRIANGLES} triangles"
        )));
    }
    Ok(())
}

fn validate_and_build_edge_table(cage: &CageMesh, require_closed: bool) -> RezeResult<EdgeTable> {
    let n_verts = cage.verts.len();
    let n_faces = cage.num_faces();
    if n_verts == 0 || n_faces == 0 {
        return Err(RezeError::geom("subdivision cage cannot be empty"));
    }

    let total_corners = cage.face_verts.len();
    let mut half_edges = Vec::with_capacity(total_corners);

    for fi in 0..n_faces {
        let start = cage.face_offsets[fi] as usize;
        let end = cage.face_offsets[fi + 1] as usize;
        let k = end - start;
        if k < 3 {
            return Err(RezeError::geom(format!(
                "face {fi} has {k} vertices (need >= 3)"
            )));
        }
        let face = &cage.face_verts[start..end];
        for c in 0..k {
            let u = face[c];
            let v = face[(c + 1) % k];
            if u as usize >= n_verts || v as usize >= n_verts {
                return Err(RezeError::geom(format!(
                    "face {fi} vertex index out of bounds (verts={n_verts})"
                )));
            }
            if u == v {
                return Err(RezeError::geom(format!(
                    "face {fi} contains degenerate zero-length edge ({u}, {v})"
                )));
            }
            half_edges.push(HalfEdge {
                key: edge_key(u, v),
                dir_u: u,
                face: fi as u32,
                corner: (start + c) as u32,
            });
        }
    }

    half_edges.par_sort_unstable_by_key(|h| (h.key, h.corner));

    let mut edges = Vec::with_capacity(total_corners / 2 + 1);
    let mut corner_edge = vec![0u32; total_corners];
    let mut has_boundary = false;

    let mut i = 0usize;
    while i < half_edges.len() {
        let key = half_edges[i].key;
        let mut j = i + 1;
        while j < half_edges.len() && half_edges[j].key == key {
            j += 1;
        }
        let count = j - i;
        let u = (key >> 32) as u32;
        let v = key as u32;
        if count > 2 {
            // Check duplicate half-edge first to match error specificity
            for a in i..j {
                for b in (a + 1)..j {
                    if half_edges[a].dir_u == half_edges[b].dir_u {
                        let du = half_edges[a].dir_u;
                        let dv = if du == u { v } else { u };
                        return Err(RezeError::geom(format!(
                            "non-manifold half-edge ({du} -> {dv}) in subdivision cage"
                        )));
                    }
                }
            }
            return Err(RezeError::geom(format!(
                "non-manifold edge ({u}, {v}) shared by {count} faces"
            )));
        }
        if count == 2 {
            let h0 = half_edges[i];
            let h1 = half_edges[i + 1];
            if h0.dir_u == h1.dir_u {
                let du = h0.dir_u;
                let dv = if du == u { v } else { u };
                return Err(RezeError::geom(format!(
                    "non-manifold half-edge ({du} -> {dv}) in subdivision cage"
                )));
            }
            let e_idx = edges.len() as u32;
            edges.push(EdgeRec {
                u,
                v,
                f0: h0.face,
                f1: h1.face,
                c0: h0.corner,
                c1: h1.corner,
            });
            corner_edge[h0.corner as usize] = e_idx;
            corner_edge[h1.corner as usize] = e_idx;
        } else {
            if require_closed {
                return Err(RezeError::geom(format!(
                    "closed subdivision cage has boundary/non-manifold edge ({u}, {v}) with 1 incident faces"
                )));
            }
            has_boundary = true;
            let h0 = half_edges[i];
            let e_idx = edges.len() as u32;
            edges.push(EdgeRec {
                u,
                v,
                f0: h0.face,
                f1: u32::MAX,
                c0: h0.corner,
                c1: u32::MAX,
            });
            corner_edge[h0.corner as usize] = e_idx;
        }
        i = j;
    }

    Ok(EdgeTable {
        edges,
        corner_edge,
        has_boundary,
    })
}

/// The edge table of the cage one step finer, read straight off the old one in the order a
/// sort by vertex pair would give. Every old edge becomes two, and every old corner adds one
/// from its face point to its edge point. `None` when a face uses one edge twice.
fn finer_edge_table(cage: &CageMesh, et: &EdgeTable) -> Option<EdgeTable> {
    let n_verts = cage.verts.len();
    let n_faces = cage.num_faces();
    let n_edges = et.edges.len();
    let corners = cage.face_verts.len();
    let face_offset = n_verts as u32;
    let edge_offset = (n_verts + n_faces) as u32;
    let next_in_face = |c: u32, f: u32| {
        let end = cage.face_offsets[f as usize + 1];
        if c + 1 == end { cage.face_offsets[f as usize] } else { c + 1 }
    };

    // Halves of the old edges: by old vertex, then by edge.
    let mut place = vec![0u32; n_verts + 1];
    for e in &et.edges {
        place[e.u as usize + 1] += 1;
        place[e.v as usize + 1] += 1;
    }
    for i in 1..place.len() {
        place[i] += place[i - 1];
    }
    let mut half_of = vec![(0u32, false); n_edges * 2];
    let mut halves = vec![[0u32; 2]; n_edges];
    for (i, e) in et.edges.iter().enumerate() {
        for (k, x) in [e.u, e.v].into_iter().enumerate() {
            let at = place[x as usize];
            place[x as usize] += 1;
            half_of[at as usize] = (i as u32, k == 1);
            halves[i][k] = at;
        }
    }
    drop(place);
    let mut edges: Vec<EdgeRec> = Vec::with_capacity(n_edges * 2 + corners);
    edges.par_extend(half_of.par_iter().map(|&(i, far)| {
        let e = &et.edges[i as usize];
        let x = if far { e.v } else { e.u };
        // The new face at this end, and the corner it starts the half from.
        let side = |c: u32, f: u32| {
            if cage.face_verts[c as usize] == x {
                (c, c * 4)
            } else {
                let n = next_in_face(c, f);
                (n, n * 4 + 3)
            }
        };
        let mut a = side(e.c0, e.f0);
        let mut b = if e.f1 == u32::MAX { (u32::MAX, u32::MAX) } else { side(e.c1, e.f1) };
        if b.1 < a.1 {
            std::mem::swap(&mut a, &mut b);
        }
        EdgeRec { u: x, v: edge_offset + i, f0: a.0, f1: b.0, c0: a.1, c1: b.1 }
    }));
    drop(half_of);

    // Write the spokes directly into the second part of the edge table.
    edges.resize(n_edges * 2 + corners, EdgeRec { u: 0, v: 0, f0: 0, f1: 0, c0: 0, c1: 0 });
    let spokes = &mut edges[n_edges * 2..];
    let mut spoke_at = vec![0u32; corners];
    let fill = |f: usize, out: &mut [EdgeRec], at: &mut [u32]| -> bool {
        let start = cage.face_offsets[f];
        let k = out.len();
        let of = &et.corner_edge[start as usize..start as usize + k];
        for c in 0..k {
            let mut rank = 0;
            for (d, &other) in of.iter().enumerate() {
                if other == of[c] && d != c {
                    return false;
                }
                rank += (other < of[c]) as usize;
            }
            let (here, next) = (start + c as u32, start + ((c + 1) % k) as u32);
            let mut a = (here, here * 4 + 1);
            let mut b = (next, next * 4 + 2);
            if b.1 < a.1 {
                std::mem::swap(&mut a, &mut b);
            }
            out[rank] = EdgeRec {
                u: face_offset + f as u32,
                v: edge_offset + of[c],
                f0: a.0,
                f1: b.0,
                c0: a.1,
                c1: b.1,
            };
            at[c] = (n_edges * 2) as u32 + start + rank as u32;
        }
        true
    };
    let sound = if cage.all_quads {
        spokes
            .par_chunks_exact_mut(4)
            .zip(spoke_at.par_chunks_exact_mut(4))
            .enumerate()
            .map(|(f, (out, at))| fill(f, out, at))
            .reduce(|| true, |a, b| a && b)
    } else {
        (0..n_faces).all(|f| {
            let r = cage.face_offsets[f] as usize..cage.face_offsets[f + 1] as usize;
            fill(f, &mut spokes[r.clone()], &mut spoke_at[r])
        })
    };
    if !sound {
        return None;
    }

    let mut corner_edge = vec![0u32; corners * 4];
    let face_corners = |f: usize, out: &mut [u32]| {
        let start = cage.face_offsets[f] as usize;
        let k = out.len() / 4;
        for c in 0..k {
            let prev = (c + k - 1) % k;
            let v = cage.face_verts[start + c];
            let half = |e: u32| {
                let far = et.edges[e as usize].u != v;
                halves[e as usize][far as usize]
            };
            out[c * 4] = half(et.corner_edge[start + c]);
            out[c * 4 + 1] = spoke_at[start + c];
            out[c * 4 + 2] = spoke_at[start + prev];
            out[c * 4 + 3] = half(et.corner_edge[start + prev]);
        }
    };
    if cage.all_quads {
        corner_edge.par_chunks_exact_mut(16).enumerate().for_each(|(f, out)| face_corners(f, out));
    } else {
        for f in 0..n_faces {
            let r = cage.face_offsets[f] as usize * 4..cage.face_offsets[f + 1] as usize * 4;
            face_corners(f, &mut corner_edge[r]);
        }
    }
    Some(EdgeTable { edges, corner_edge, has_boundary: et.has_boundary })
}

/// See `CageMesh::folded`.
fn is_folded(cage: &CageMesh, et: &EdgeTable) -> bool {
    let step = |c: u32, f: u32, back: bool| {
        let (a, b) = (cage.face_offsets[f as usize], cage.face_offsets[f as usize + 1]);
        let to = match back {
            true if c == a => b - 1,
            true => c - 1,
            false if c + 1 == b => a,
            false => c + 1,
        };
        et.corner_edge[to as usize]
    };
    et.edges.iter().any(|e| {
        e.f1 != u32::MAX
            && (step(e.c0, e.f0, false) == step(e.c1, e.f1, true)
                || step(e.c0, e.f0, true) == step(e.c1, e.f1, false))
    }) || (0..cage.num_faces()).any(|f| {
        let s = cage.face_slice(f);
        (1..s.len()).any(|i| s[..i].contains(&s[i]))
    })
}

/// Vertices whose faces do not all connect through shared edges around them.
fn find_point_contacts(cage: &CageMesh, et: &EdgeTable) -> Vec<u32> {
    fn root(parent: &mut [u32], mut c: u32) -> u32 {
        while parent[c as usize] != c {
            parent[c as usize] = parent[parent[c as usize] as usize];
            c = parent[c as usize];
        }
        c
    }
    let corners = cage.face_verts.len();
    let mut next = vec![0u32; corners];
    for fi in 0..cage.num_faces() {
        let start = cage.face_offsets[fi];
        let end = cage.face_offsets[fi + 1];
        for c in start..end {
            next[c as usize] = if c + 1 == end { start } else { c + 1 };
        }
    }
    let mut fans = vec![0u32; cage.verts.len()];
    for &v in &cage.face_verts {
        fans[v as usize] += 1;
    }
    let mut parent: Vec<u32> = (0..corners as u32).collect();
    let mut first = vec![u32::MAX; et.edges.len()];
    for c in 0..corners as u32 {
        let e = et.corner_edge[c as usize] as usize;
        let d = std::mem::replace(&mut first[e], c);
        if d == u32::MAX {
            continue;
        }
        // c and d run along one edge in opposite directions.
        for (a, b) in [(c, next[d as usize]), (next[c as usize], d)] {
            let (ra, rb) = (root(&mut parent, a), root(&mut parent, b));
            if ra != rb {
                parent[ra as usize] = rb;
                fans[cage.face_verts[a as usize] as usize] -= 1;
            }
        }
    }
    (0..fans.len() as u32).filter(|&v| fans[v as usize] > 1).collect()
}

fn box_uv_for_face_corner(p: DVec3, face_normal: DVec3) -> [f32; 2] {
    let ax = face_normal.x.abs();
    let ay = face_normal.y.abs();
    let az = face_normal.z.abs();
    if ax >= ay && ax >= az {
        [p.z as f32, p.y as f32]
    } else if ay >= ax && ay >= az {
        [p.x as f32, p.z as f32]
    } else {
        [p.x as f32, p.y as f32]
    }
}

fn compute_face_normal(verts: &[DVec3], face: &[u32]) -> DVec3 {
    let origin = verts[face[0] as usize];
    let mut n = DVec3::ZERO;
    for edge in face[1..].windows(2) {
        let a = verts[edge[0] as usize] - origin;
        let b = verts[edge[1] as usize] - origin;
        n += a.cross(b);
    }
    n.normalize_or(DVec3::Y)
}

fn catmull_clark_step(
    cage: &CageMesh,
    et: &EdgeTable,
    require_closed: bool,
) -> RezeResult<(CageMesh, EdgeTable)> {
    let n_verts = cage.verts.len();
    let n_faces = cage.num_faces();
    let n_edges = et.edges.len();
    // 1. Face points and face-center UVs (parallel)
    let (face_pts, face_center_uvs): (Vec<DVec3>, Vec<[f32; 2]>) = (0..n_faces)
        .into_par_iter()
        .map(|fi| {
            let f = cage.face_slice(fi);
            let fuv = cage.face_uv_slice(fi);
            let k = f.len();
            let mut sum_p = DVec3::ZERO;
            let mut sum_u = 0.0f32;
            let mut sum_v = 0.0f32;
            for c in 0..k {
                sum_p += cage.verts[f[c] as usize];
                sum_u += fuv[c][0];
                sum_v += fuv[c][1];
            }
            let inv_k = 1.0 / (k as f64);
            (sum_p * inv_k, [sum_u / (k as f32), sum_v / (k as f32)])
        })
        .unzip();

    // 2. Edge points (parallel)
    let has_creases = !cage.creases.is_empty();
    let edge_pts: Vec<DVec3> = et
        .edges
        .par_iter()
        .map(|e| {
            let p_u = cage.verts[e.u as usize];
            let p_v = cage.verts[e.v as usize];
            let sharp_pt = (p_u + p_v) * 0.5;
            if e.f1 == u32::MAX {
                return sharp_pt;
            }
            let w = if has_creases {
                cage.creases
                    .get(&edge_key(e.u, e.v))
                    .copied()
                    .unwrap_or(0.0)
                    .max(0.0)
            } else {
                0.0
            };
            if w >= 1.0 {
                sharp_pt
            } else {
                let smooth_pt = (p_u + p_v + face_pts[e.f0 as usize] + face_pts[e.f1 as usize]) * 0.25;
                if w > 0.0 {
                    smooth_pt.lerp(sharp_pt, w as f64)
                } else {
                    smooth_pt
                }
            }
        })
        .collect();

    // 3. Vertex updates
    let mut new_verts = Vec::with_capacity(n_verts + n_faces + n_edges);
    if !et.has_boundary && !has_creases {
        // Fast smooth interior path: zero per-vertex Vec allocations
        let mut f_sum = vec![DVec3::ZERO; n_verts];
        let mut f_cnt = vec![0u32; n_verts];
        for fi in 0..n_faces {
            let fp = face_pts[fi];
            for &vi in cage.face_slice(fi) {
                let u = vi as usize;
                f_sum[u] += fp;
                f_cnt[u] += 1;
            }
        }
        let mut e_sum = vec![DVec3::ZERO; n_verts];
        let mut e_cnt = vec![0u32; n_verts];
        for e in &et.edges {
            let mid = (cage.verts[e.u as usize] + cage.verts[e.v as usize]) * 0.5;
            e_sum[e.u as usize] += mid;
            e_cnt[e.u as usize] += 1;
            e_sum[e.v as usize] += mid;
            e_cnt[e.v as usize] += 1;
        }
        new_verts.par_extend((0..n_verts).into_par_iter().map(|vi| {
            let p = cage.verts[vi];
            let nf = f_cnt[vi];
            let ne = e_cnt[vi];
            if nf >= 3 && ne > 0 {
                let n = nf as f64;
                let m = ne as f64;
                let f_avg = f_sum[vi] / n;
                let r_avg = e_sum[vi] / m;
                (f_avg + r_avg * 2.0 + p * (n - 3.0)) / n
            } else {
                p
            }
        }));
    } else {
        // General boundary + crease path using flat CSR adjacency
        let mut f_sum = vec![DVec3::ZERO; n_verts];
        let mut f_cnt = vec![0u32; n_verts];
        for fi in 0..n_faces {
            let fp = face_pts[fi];
            for &vi in cage.face_slice(fi) {
                let u = vi as usize;
                f_sum[u] += fp;
                f_cnt[u] += 1;
            }
        }
        let mut deg = vec![0u32; n_verts + 1];
        for e in &et.edges {
            deg[e.u as usize + 1] += 1;
            deg[e.v as usize + 1] += 1;
        }
        for i in 1..deg.len() {
            deg[i] += deg[i - 1];
        }
        let mut cur = deg[..n_verts].to_vec();
        let mut csr_edges: Vec<(u32, f32, bool)> = vec![(0, 0.0, false); deg[n_verts] as usize];
        for e in &et.edges {
            let is_b = e.f1 == u32::MAX;
            let w = if has_creases {
                cage.creases
                    .get(&edge_key(e.u, e.v))
                    .copied()
                    .unwrap_or(0.0)
                    .max(0.0)
            } else {
                0.0
            };
            let pu = cur[e.u as usize] as usize;
            csr_edges[pu] = (e.v, w, is_b);
            cur[e.u as usize] += 1;
            let pv = cur[e.v as usize] as usize;
            csr_edges[pv] = (e.u, w, is_b);
            cur[e.v as usize] += 1;
        }

        new_verts.par_extend((0..n_verts).into_par_iter().map(|vi| {
            let p = cage.verts[vi];
            let inc_e = &csr_edges[deg[vi] as usize..deg[vi + 1] as usize];
            let nf = f_cnt[vi];
            if nf == 0 || inc_e.is_empty() {
                return p;
            }
            let mut b0 = u32::MAX;
            let mut b1 = u32::MAX;
            let mut b_cnt = 0u32;
            for &(other, _, is_b) in inc_e {
                if is_b {
                    if b_cnt == 0 {
                        b0 = other;
                    } else if b_cnt == 1 {
                        b1 = other;
                    }
                    b_cnt += 1;
                }
            }
            if b_cnt > 0 {
                return if b_cnt == 2 {
                    (cage.verts[b0 as usize] + p * 6.0 + cage.verts[b1 as usize]) * 0.125
                } else {
                    p
                };
            }
            let smooth_pt = if nf >= 3 {
                let n = nf as f64;
                let m = inc_e.len() as f64;
                let f_avg = f_sum[vi] / n;
                let mut r_avg = DVec3::ZERO;
                for &(other, _, _) in inc_e {
                    r_avg += (p + cage.verts[other as usize]) * 0.5;
                }
                r_avg /= m;
                (f_avg + r_avg * 2.0 + p * (n - 3.0)) / n
            } else {
                p
            };

            let mut sharp_inc: Vec<(u32, f32)> = Vec::new();
            for &(other, w, _) in inc_e {
                if w > 0.0 {
                    sharp_inc.push((other, w));
                }
            }
            if sharp_inc.len() >= 3 {
                sharp_inc.sort_by(|a, b| b.1.total_cmp(&a.1));
                let w_eff = sharp_inc[2].1.clamp(0.0, 1.0) as f64;
                smooth_pt.lerp(p, w_eff)
            } else if sharp_inc.len() == 2 {
                let p0 = cage.verts[sharp_inc[0].0 as usize];
                let p1 = cage.verts[sharp_inc[1].0 as usize];
                let crease_pt = (p0 + p * 6.0 + p1) * 0.125;
                let w_eff = sharp_inc[0].1.min(sharp_inc[1].1).clamp(0.0, 1.0) as f64;
                smooth_pt.lerp(crease_pt, w_eff)
            } else {
                smooth_pt
            }
        }));
    }

    let face_offset = n_verts as u32;
    new_verts.extend_from_slice(&face_pts);
    let edge_offset = (n_verts + n_faces) as u32;
    new_verts.extend_from_slice(&edge_pts);
    drop((face_pts, edge_pts));

    // 4. Next-level creases
    let mut new_creases: HashMap<u64, f32> = HashMap::new();
    if has_creases {
        for (e_idx, e) in et.edges.iter().enumerate() {
            if let Some(&w) = cage.creases.get(&edge_key(e.u, e.v)) {
                let next_w = (w - 1.0).max(0.0);
                if next_w > 0.0 {
                    let ev = edge_offset + e_idx as u32;
                    new_creases.insert(edge_key(e.u, ev), next_w);
                    new_creases.insert(edge_key(ev, e.v), next_w);
                }
            }
        }
    }

    // 5. Build subdivided quad faces and UVs (flat, parallel, zero HashMap lookups)
    let total_quads = cage.face_verts.len();
    let mut new_face_verts = vec![0u32; total_quads * 4];
    let mut new_face_uvs = vec![[0.0f32; 2]; total_quads * 4];
    let new_face_offsets: Vec<u32> = (0..=total_quads).map(|i| (i * 4) as u32).collect();

    if cage.all_quads {
        new_face_verts
            .par_chunks_exact_mut(4)
            .zip(new_face_uvs.par_chunks_exact_mut(4))
            .enumerate()
            .for_each(|(ci, (fv_out, fuv_out))| {
                let fi = ci >> 2;
                let c = ci & 3;
                let start = fi << 2;
                let prev = start + ((c + 3) & 3);
                let next = start + ((c + 1) & 3);

                let v_c = cage.face_verts[ci];
                let e_next_vid = edge_offset + et.corner_edge[ci];
                let e_prev_vid = edge_offset + et.corner_edge[prev];
                let f_vid = face_offset + fi as u32;

                let uv_c = cage.face_uvs[ci];
                let uv_n = cage.face_uvs[next];
                let uv_p = cage.face_uvs[prev];
                let uv_f = face_center_uvs[fi];

                fv_out[0] = v_c;
                fv_out[1] = e_next_vid;
                fv_out[2] = f_vid;
                fv_out[3] = e_prev_vid;

                fuv_out[0] = uv_c;
                fuv_out[1] = [0.5 * (uv_c[0] + uv_n[0]), 0.5 * (uv_c[1] + uv_n[1])];
                fuv_out[2] = uv_f;
                fuv_out[3] = [0.5 * (uv_p[0] + uv_c[0]), 0.5 * (uv_p[1] + uv_c[1])];
            });
    } else {
        let mut out_q = 0usize;
        for fi in 0..n_faces {
            let start = cage.face_offsets[fi] as usize;
            let end = cage.face_offsets[fi + 1] as usize;
            let k = end - start;
            let f_vid = face_offset + fi as u32;
            let uv_f = face_center_uvs[fi];
            for c in 0..k {
                let prev = start + (c + k - 1) % k;
                let next = start + (c + 1) % k;
                let ci = start + c;
                let v_c = cage.face_verts[ci];
                let e_next_vid = edge_offset + et.corner_edge[ci];
                let e_prev_vid = edge_offset + et.corner_edge[prev];
                let uv_c = cage.face_uvs[ci];
                let uv_n = cage.face_uvs[next];
                let uv_p = cage.face_uvs[prev];
                let base = out_q * 4;
                new_face_verts[base] = v_c;
                new_face_verts[base + 1] = e_next_vid;
                new_face_verts[base + 2] = f_vid;
                new_face_verts[base + 3] = e_prev_vid;
                new_face_uvs[base] = uv_c;
                new_face_uvs[base + 1] = [0.5 * (uv_c[0] + uv_n[0]), 0.5 * (uv_c[1] + uv_n[1])];
                new_face_uvs[base + 2] = uv_f;
                new_face_uvs[base + 3] = [0.5 * (uv_p[0] + uv_c[0]), 0.5 * (uv_p[1] + uv_c[1])];
                out_q += 1;
            }
        }
    }

    let finer = CageMesh {
        verts: new_verts,
        face_verts: new_face_verts,
        face_uvs: new_face_uvs,
        colors: cage.colors.refine(cage, et),
        skin: cage.skin.refine(cage, et),
        face_offsets: new_face_offsets,
        all_quads: true,
        creases: new_creases,
        point_contacts: cage.point_contacts.clone(),
        folded: cage.folded,
    };
    let table = match finer_edge_table(cage, et) {
        Some(table) => table,
        None => validate_and_build_edge_table(&finer, require_closed)?,
    };
    Ok((finer, table))
}

fn finalize_cage_to_mesh(
    mut cage: CageMesh,
    et: EdgeTable,
    closed: bool,
    corner_slots: &[u16],
) -> RezeResult<MeshData> {
    let n_faces = cage.num_faces();
    let n_verts = cage.verts.len();

    // The final pass only needs edges, never the edge number of each corner.
    drop(et.corner_edge);

    // 1. Every subdivision step makes quads. Keep each quad's four UVs
    // and the diagonal we chose, instead of copying six UVs per triangle pair.
    debug_assert!(cage.all_quads);
    cage.face_offsets = Vec::new();
    let mut tris = vec![[0u32; 3]; n_faces * 2];
    let splits: Vec<u8> = tris
        .par_chunks_exact_mut(2)
        .enumerate()
        .map(|(fi, pair)| {
            let f = &cage.face_verts[fi * 4..fi * 4 + 4];
            let p0 = cage.verts[f[0] as usize];
            let p1 = cage.verts[f[1] as usize];
            let p2 = cage.verts[f[2] as usize];
            let p3 = cage.verts[f[3] as usize];
            if (p0 - p2).length_squared() <= (p1 - p3).length_squared() {
                pair[0] = [f[0], f[1], f[2]];
                pair[1] = [f[0], f[2], f[3]];
                0
            } else {
                pair[0] = [f[1], f[2], f[3]];
                pair[1] = [f[1], f[3], f[0]];
                1
            }
        })
        .collect();
    cage.face_verts = Vec::new();
    if tris.is_empty() {
        return Err(RezeError::geom("subdivision produced zero triangles"));
    }

    // 2. Signed volume check (parallel)
    let mut reverse = false;
    if closed {
        // Work near the surface. World-coordinate products can lose the
        // sign of a small solid far from zero and reverse a valid mesh.
        let origin = cage.verts[tris[0][0] as usize];
        let vol6: f64 = tris
            .par_iter()
            .map(|tri| {
                let a = cage.verts[tri[0] as usize];
                let b = cage.verts[tri[1] as usize];
                let c = cage.verts[tri[2] as usize];
                (a - origin).dot((b - a).cross(c - a))
            })
            .sum();
        if vol6 == 0.0 {
            return Err(RezeError::geom(
                "closed subdivision mesh collapsed to zero signed volume",
            ));
        }
        if vol6 < 0.0 {
            reverse = true;
            tris.par_iter_mut().for_each(|tri| tri.swap(1, 2));
        }
    }

    // 3. Per-triangle normals (parallel)
    let tri_normals: Vec<DVec3> = tris
        .par_iter()
        .map(|tri| {
            let a = cage.verts[tri[0] as usize];
            let b = cage.verts[tri[1] as usize];
            let c = cage.verts[tri[2] as usize];
            (b - a).cross(c - a)
        })
        .collect();
    let unit = |t: usize| tri_normals[t].normalize_or_zero();

    // 4. Identify sharp vertices via flat sorted triangle edges (zero HashMap)
    let cos_thresh = 42.0_f64.to_radians().cos();
    let n_tris = tris.len();
    let has_creases = !cage.creases.is_empty();
    let mut vert_is_sharp = vec![false; n_verts];
    let mut any_sharp = !cage.point_contacts.is_empty();
    // Sheets that touch at one point keep their own normals there: take the exact path.
    for &v in &cage.point_contacts {
        vert_is_sharp[v as usize] = true;
    }

    let too_sharp = |a: usize, b: usize| {
        let (n0, nk) = (unit(a), unit(b));
        n0.length_squared() <= 0.5
            || nk.length_squared() <= 0.5
            || n0.dot(nk) < cos_thresh - 1e-6
    };
    let by_table = !cage.folded;
    if by_table {
        // Which way each quad was split says which of its triangles owns a side.
        let owner = |c: u32| {
            let (f, side) = (c as usize >> 2, c & 3);
            let second = if splits[f] == 1 { side == 0 || side == 3 } else { side >= 2 };
            f * 2 + second as usize
        };
        let mut found: Vec<[u32; 2]> = et
            .edges
            .par_iter()
            .filter(|e| {
                (has_creases && cage.creases.get(&edge_key(e.u, e.v)).copied().unwrap_or(0.0) > 0.0)
                    || (e.c1 != u32::MAX && too_sharp(owner(e.c0), owner(e.c1)))
            })
            .map(|e| [e.u, e.v])
            .collect();
        found.par_extend((0..n_faces).into_par_iter().filter(|&f| too_sharp(f * 2, f * 2 + 1)).map(
            |f| {
                let t = tris[f * 2];
                [t[0], t[if reverse { 1 } else { 2 }]]
            },
        ));
        any_sharp |= !found.is_empty();
        for [u, v] in found {
            vert_is_sharp[u as usize] = true;
            vert_is_sharp[v as usize] = true;
        }
    }
    drop(et.edges);
    let edges_of = |keep: &(dyn Fn(u32) -> bool + Sync)| {
        let mut list: Vec<(u64, u32)> = tris
            .par_iter()
            .enumerate()
            .flat_map_iter(|(t, tri)| {
                [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])]
                    .into_iter()
                    .filter(|&(a, b)| keep(a) || keep(b))
                    .map(move |(a, b)| (edge_key(a, b), t as u32))
            })
            .collect();
        list.par_sort_unstable();
        list
    };
    let tri_edges = if by_table { Vec::new() } else { edges_of(&|_| true) };
    let mut i = 0usize;
    while i < tri_edges.len() {
        let key = tri_edges[i].0;

        let mut j = i + 1;
        while j < tri_edges.len() && tri_edges[j].0 == key {
            j += 1;
        }
        let u = (key >> 32) as usize;
        let v = (key as u32) as usize;
        let creased = has_creases && cage.creases.get(&key).copied().unwrap_or(0.0) > 0.0;
        let mut sharp = creased;
        if !sharp && j - i >= 2 {
            sharp = (i + 1..j).any(|k| too_sharp(tri_edges[i].1 as usize, tri_edges[k].1 as usize));
        }
        if sharp {
            vert_is_sharp[u] = true;
            vert_is_sharp[v] = true;
            any_sharp = true;
        }
        i = j;
    }

    drop(tri_edges);

    // Smooth normal, first corner and attribute seams of every vertex. Each task reads all the
    // triangles and keeps to its own run of vertices, so the sums always add up in one order.
    let mut vert_n_sum = vec![DVec3::ZERO; n_verts];
    let mut vert_first = vec![u32::MAX; n_verts];
    let mut vert_seam = vec![false; n_verts];
    let corner_colors = cage.colors.corners();
    let corner_skin = cage.skin.corners();
    // Tiled UVs have no fixed range or minimum gap. Match both sides
    // exactly, treating the two signs of zero as the same coordinate.
    let uv_key = |uv: [f32; 2]| uv.map(|x| norm_f32(x).to_bits());
    // Each pair starts on the selected diagonal. Reversing the winding
    // swaps the last two corners of both triangles.
    let pattern = if reverse { [0, 2, 1, 0, 3, 2] } else { [0, 1, 2, 0, 2, 3] };
    let corner_of = |c: u32| {
        let f = c as usize / 6;
        let k = (splits[f] + pattern[c as usize % 6]) & 3;
        f * 4 + k as usize
    };
    let tasks = if n_tris < 8192 { 1 } else { rayon::current_num_threads().clamp(1, 8) };
    let span = n_verts.div_ceil(tasks);
    vert_n_sum
        .par_chunks_mut(span)
        .zip(vert_first.par_chunks_mut(span))
        .zip(vert_seam.par_chunks_mut(span))
        .enumerate()
        .for_each(|(task, ((sums, firsts), multi))| {
            let low = (task * span) as u32;
            for (ti, tri) in tris.iter().enumerate() {
                for (c, v) in tri.iter().enumerate() {
                    let k = v.wrapping_sub(low) as usize;
                    if k >= sums.len() {
                        continue;
                    }
                    sums[k] += tri_normals[ti];
                    let corner = (ti * 3 + c) as u32;
                    if firsts[k] == u32::MAX {
                        firsts[k] = corner;
                    } else if !multi[k] {
                        let (a, b) = (corner_of(firsts[k]), corner_of(corner));
                        multi[k] = cage.face_uvs[a] != cage.face_uvs[b]
                            || (!corner_colors.is_empty() && corner_colors[a] != corner_colors[b])
                            || (!corner_skin.is_empty() && corner_skin[a] != corner_skin[b]);
                    }
                }
            }
        });

    // Build edge-adjacency lookup ONLY if sharp vertices exist
    let sharp_edge_adj: HashMap<u64, Vec<u32>> = if any_sharp {
        let tri_edges = edges_of(&|v| vert_is_sharp[v as usize]);
        let mut map: HashMap<u64, Vec<u32>> = HashMap::new();
        let mut p = 0usize;
        while p < tri_edges.len() {
            let key = tri_edges[p].0;
            let mut q = p + 1;
            while q < tri_edges.len() && tri_edges[q].0 == key {
                q += 1;
            }
            map.insert(key, tri_edges[p..q].iter().map(|&(_, t)| t).collect());
            p = q;
        }
        map
    } else {
        HashMap::new()
    };

    // 5. Output vertices. Each is made by the first corner that needs it and numbered in that
    // order. A corner of a smooth vertex with one texture position needs the vertex's first
    // corner; at creases and texture seams the corners are matched by normal and position.
    let or_flat = |n: DVec3, ti: usize| {
        if let Some(normal) = n.try_normalize() {
            return normal;
        }
        let flat = unit(ti);
        if flat.length_squared() > 1e-12 { flat } else { DVec3::Y }
    };
    // The normal of one corner: over the faces that join it without a sharp edge.
    let fan_normal = |ti: usize, vi: u32| {
        let mut visited = vec![ti];
        let mut stack = vec![ti];
        while let Some(cur) = stack.pop() {
            let ctri = tris[cur];
            let fn_cur = unit(cur);
            for k in 0..3 {
                let a = ctri[k];
                let b = ctri[(k + 1) % 3];
                if a != vi && b != vi {
                    continue;
                }
                let e = edge_key(a, b);
                if has_creases && cage.creases.get(&e).copied().unwrap_or(0.0) > 0.0 {
                    continue;
                }
                for &nb in sharp_edge_adj.get(&e).into_iter().flatten() {
                    let nb = nb as usize;
                    let fn_nb = unit(nb);
                    if !visited.contains(&nb)
                        && fn_cur.length_squared() > 0.5
                        && fn_nb.length_squared() > 0.5
                        && fn_cur.dot(fn_nb) >= cos_thresh - 1e-6
                    {
                        visited.push(nb);
                        stack.push(nb);
                    }
                }
            }
        }
        visited.iter().fold(DVec3::ZERO, |sum, &t| sum + tri_normals[t])
    };
    let corners = tris.as_flattened();
    let special: Vec<(u32, DVec3)> = corners
        .par_iter()
        .enumerate()
        .filter(|&(_, &v)| vert_is_sharp[v as usize] || vert_seam[v as usize])
        .map(|(c, &v)| {
            let sum = if vert_is_sharp[v as usize] { fan_normal(c / 3, v) } else { vert_n_sum[v as usize] };
            (c as u32, or_flat(sum, c / 3))
        })
        .collect();
    drop(sharp_edge_adj);

    // The first corner always comes before its copies. Assign its output number
    // as we go, reusing the triangles and the table of first corners.
    let mut made = Vec::with_capacity((n_verts + special.len()).min(corners.len()));
    let mut seam_cache = HashMap::new();
    let mut skin_ids = HashMap::new();
    let mut seams = special.iter();
    for (c, v) in tris.as_flattened_mut().iter_mut().enumerate() {
        let c = c as u32;
        let i = *v as usize;
        let next = made.len() as u32;
        let id = if vert_is_sharp[i] || vert_seam[i] {
            let &(at, n) = seams.next().unwrap();
            debug_assert_eq!(c, at);
            let qn = n.to_array().map(|x| (x * 1e4).round() as i32);
            let corner = corner_of(c);
            let uv = uv_key(cage.face_uvs[corner]);
            let color = corner_colors.get(corner).map_or([0; 4], |c| c.map(|x| norm_f32(x).to_bits()));
            // A small ID keeps the common seam key compact on unrigged meshes.
            let skin = corner_skin.get(corner).map_or(0, |s| {
                let next = skin_ids.len() as u32;
                *skin_ids.entry(s.key()).or_insert(next)
            });
            *seam_cache.entry((*v, qn, uv, color, skin)).or_insert(next)
        } else {
            // The new number is at most c, so no later corner can match it.
            if vert_first[i] == c {
                vert_first[i] = next;
            }
            vert_first[i]
        };
        if id == next {
            made.push((c, *v));
        }
        *v = id;
    }
    drop((seam_cache, skin_ids, vert_first));

    let positions = made.par_iter().map(|&(_, v)| pos3(cage.verts[v as usize])).collect();
    let normals = made
        .par_iter()
        .map(|&(c, v)| {
            let v = v as usize;
            let n = if vert_is_sharp[v] || vert_seam[v] {
                special[special.partition_point(|s| s.0 < c)].1
            } else {
                or_flat(vert_n_sum[v], c as usize / 3)
            };
            n.to_array().map(|x| norm_f32(x as f32))
        })
        .collect();
    let uvs = made.par_iter().map(|&(c, _)| cage.face_uvs[corner_of(c)].map(norm_f32)).collect();
    let colors = match &cage.colors {
        Field::None => Vec::new(),
        Field::Vertices(v) => made.par_iter().map(|&(_, i)| v[i as usize].map(norm_f32)).collect(),
        Field::Corners(v) => made.par_iter().map(|&(c, _)| v[corner_of(c)].map(norm_f32)).collect(),
    };
    let (joints, weights) = match &cage.skin {
        Field::None => (Vec::new(), Vec::new()),
        Field::Vertices(v) => made.par_iter().map(|&(_, i)| {
            let p = v[i as usize];
            (p.joints, p.weights)
        }).unzip(),
        Field::Corners(v) => made.par_iter().map(|&(c, _)| {
            let p = v[corner_of(c)];
            (p.joints, p.weights)
        }).unzip(),
    };
    let indices = tris;

    drop((made, tri_normals, vert_n_sum, splits, cage));
    let mut mat_slots = vec![0; indices.len()];
    if !corner_slots.is_empty() {
        // Each initial corner becomes one quad, then four per level. These
        // descendants stay together, even when reversing the final winding.
        let per_corner = indices.len() / corner_slots.len();
        debug_assert_eq!(per_corner * corner_slots.len(), indices.len());
        for (faces, &slot) in mat_slots.chunks_exact_mut(per_corner).zip(corner_slots) {
            faces.fill(slot);
        }
    }
    let mesh = MeshData {
        positions,
        indices,
        normals,
        uvs,
        colors,
        joints,
        weights,
        mat_slots,
        closed,
        ..Default::default()
    };
    crate::bulk::validate(&mesh)?;
    Ok(mesh)
}

pub fn eval_subdiv_cage(
    vertices: &[[ScalarInput; 3]],
    faces: &[Vec<u32>],
    levels: u32,
    creases: &[SubdivCrease],
    closed: bool,
) -> RezeResult<MeshData> {
    if vertices.is_empty() || faces.is_empty() {
        return Err(RezeError::geom(
            "subdiv_cage requires non-empty vertices and faces",
        ));
    }

    let mut verts = Vec::with_capacity(vertices.len());
    for (vi, v) in vertices.iter().enumerate() {
        let p = DVec3::new(
            v[0].as_length_m()?,
            v[1].as_length_m()?,
            v[2].as_length_m()?,
        );
        if !p.is_finite() {
            return Err(RezeError::geom(format!(
                "subdiv_cage vertex {vi} is non-finite"
            )));
        }
        verts.push(p);
    }

    let mut face_verts = Vec::new();
    let mut face_uvs = Vec::new();
    let mut face_offsets = Vec::with_capacity(faces.len() + 1);
    face_offsets.push(0u32);
    let mut all_quads = true;

    for (fi, f) in faces.iter().enumerate() {
        if f.len() < 3 {
            return Err(RezeError::geom(format!(
                "subdiv_cage face {fi} must have >= 3 indices"
            )));
        }
        if f.len() != 4 {
            all_quads = false;
        }
        let start = face_verts.len();
        for &raw_i in f {
            if raw_i as usize >= verts.len() {
                return Err(RezeError::geom(format!(
                    "subdiv_cage face {fi} vertex index {raw_i} out of bounds ({})",
                    verts.len()
                )));
            }
            face_verts.push(raw_i);
        }
        let fnrm = compute_face_normal(&verts, &face_verts[start..]);
        for &vi in &face_verts[start..] {
            face_uvs.push(box_uv_for_face_corner(verts[vi as usize], fnrm));
        }
        face_offsets.push(face_verts.len() as u32);
    }

    let mut crease_map: HashMap<u64, f32> = HashMap::new();
    for c in creases {
        let a = c.edge[0];
        let b = c.edge[1];
        if a as usize >= verts.len() || b as usize >= verts.len() || a == b {
            return Err(RezeError::geom(format!(
                "subdiv_cage crease edge {:?} out of bounds or degenerate (verts={})",
                c.edge,
                verts.len()
            )));
        }
        if !c.weight.is_finite() || c.weight < 0.0 {
            return Err(RezeError::invalid(format!(
                "subdiv_cage crease weight must be finite and >= 0, got {}",
                c.weight
            )));
        }
        let e = edge_key(a, b);
        let entry = crease_map.entry(e).or_insert(0.0);
        *entry = entry.max(c.weight);
    }

    let mut cage = CageMesh {
        verts,
        face_verts,
        face_uvs,
        colors: Field::None,
        skin: Field::None,
        face_offsets,
        all_quads,
        creases: crease_map,
        point_contacts: Vec::new(),
        folded: false,
    };
    let mut et = validate_and_build_edge_table(&cage, closed)?;
    cage.point_contacts = find_point_contacts(&cage, &et);
    cage.folded = is_folded(&cage, &et);

    check_levels("subdiv_cage", levels, cage.face_verts.len())?;
    for _ in 0..levels {
        (cage, et) = catmull_clark_step(&cage, &et, closed)?;
    }
    finalize_cage_to_mesh(cage, et, closed, &[])
}

/// Dissolve coplanar triangle pairs into quads when they form clean convex quads,
/// preserving UVs per corner, face materials and topology manifoldness.
fn build_dissolved_cage(
    base: &MeshData,
    creases: &[SubdivCrease],
    preserve_uvs: bool,
) -> RezeResult<(CageMesh, Vec<u16>)> {
    if base.positions.is_empty() || base.indices.is_empty() {
        return Err(RezeError::geom("subdiv input mesh cannot be empty"));
    }
    if !base.mat_slots.is_empty() && base.mat_slots.len() != base.indices.len() {
        return Err(RezeError::geom(format!(
            "subdiv received {} material slots for {} triangles", base.mat_slots.len(), base.indices.len()
        )));
    }
    let keep_slots = base.mat_slots.iter().any(|&slot| slot != 0);
    let samples = Skin::read(base)?;
    if !base.colors.is_empty() {
        if base.colors.len() != base.positions.len() {
            return Err(RezeError::geom(format!(
                "subdiv received {} colors for {} vertices", base.colors.len(), base.positions.len()
            )));
        }
        if let Some(i) = base.colors.iter().position(|c| c.iter().any(|x| !(0.0..=1.0).contains(x))) {
            return Err(RezeError::geom(format!("subdiv vertex {i} has an invalid color")));
        }
    }
    let preserve_uvs = preserve_uvs && !base.uvs.is_empty();
    if preserve_uvs {
        if base.uvs.len() != base.positions.len() {
            return Err(RezeError::geom(format!(
                "subdiv received {} UVs for {} vertices", base.uvs.len(), base.positions.len()
            )));
        }
        if let Some(i) = base.uvs.iter().position(|uv| !uv.iter().all(|v| v.is_finite())) {
            return Err(RezeError::geom(format!("subdiv vertex {i} has a non-finite UV")));
        }
    }

    let (bmin, bmax) = base.bounds();
    let diag = DVec3::new(
        (bmax[0] - bmin[0]) as f64,
        (bmax[1] - bmin[1]) as f64,
        (bmax[2] - bmin[2]) as f64,
    )
    .length()
    .max(1e-6);
    let inv_eps = (1e5 / diag).max(1e5);

    let mut q_to_v: HashMap<QuantPos, u32> = HashMap::with_capacity(base.positions.len());
    let mut verts: Vec<DVec3> = Vec::with_capacity(base.positions.len());
    let mut orig_to_v: Vec<u32> = Vec::with_capacity(base.positions.len());
    let mut joined_nearby = false;

    for &p in &base.positions {
        let qp = quant_pos_scaled(p, inv_eps);
        let vi = if let Some(&idx) = q_to_v.get(&qp) {
            joined_nearby |= pos3(verts[idx as usize]) != p;
            idx
        } else {
            let idx = verts.len() as u32;
            verts.push(DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64));
            q_to_v.insert(qp, idx);
            idx
        };
        orig_to_v.push(vi);
    }
    drop(q_to_v);
    if joined_nearby {
        refine_welds(base, &mut orig_to_v, &mut verts);
    }

    let mut crease_map: HashMap<u64, f32> = HashMap::new();
    for c in creases {
        let a_orig = c.edge[0] as usize;
        let b_orig = c.edge[1] as usize;
        if a_orig >= base.positions.len() || b_orig >= base.positions.len() {
            return Err(RezeError::geom(format!(
                "subdiv crease edge {:?} out of bounds (positions={})",
                c.edge,
                base.positions.len()
            )));
        }
        if !c.weight.is_finite() || c.weight < 0.0 {
            return Err(RezeError::invalid(format!(
                "subdiv crease weight must be finite and >= 0, got {}",
                c.weight
            )));
        }
        let a = orig_to_v[a_orig];
        let b = orig_to_v[b_orig];
        if a != b {
            let e = edge_key(a, b);
            let entry = crease_map.entry(e).or_insert(0.0);
            *entry = entry.max(c.weight);
        }
    }

    let mut tris: Vec<[u32; 3]> = Vec::with_capacity(base.indices.len());
    let mut tri_uvs: Vec<[[f32; 2]; 3]> = Vec::with_capacity(base.indices.len());
    let mut tri_normals: Vec<DVec3> = Vec::with_capacity(base.indices.len());

    let mut paint = Field::from_weld(&base.colors, &orig_to_v, verts.len());
    let mut skin = Field::from_weld(&samples, &orig_to_v, verts.len());
    let remember_source =
        keep_slots || matches!(skin, Field::Corners(_)) || matches!(paint, Field::Corners(_));
    let mut sources = Vec::new();
    for (ti, tri) in base.indices.iter().enumerate() {
        let a = orig_to_v[tri[0] as usize];
        let b = orig_to_v[tri[1] as usize];
        let c = orig_to_v[tri[2] as usize];
        if a == b || b == c || c == a {
            continue;
        }
        let n = (verts[b as usize] - verts[a as usize]).cross(verts[c as usize] - verts[a as usize]);
        // The cross product is an area. An absolute cutoff discards
        // entire faces on meshes authored at a small scale.
        if n == DVec3::ZERO {
            continue;
        }
        let n_unit = n.normalize();
        let uvs = if preserve_uvs {
            [
                base.uvs[tri[0] as usize],
                base.uvs[tri[1] as usize],
                base.uvs[tri[2] as usize],
            ]
        } else {
            [
                box_uv_for_face_corner(verts[a as usize], n_unit),
                box_uv_for_face_corner(verts[b as usize], n_unit),
                box_uv_for_face_corner(verts[c as usize], n_unit),
            ]
        };
        tris.push([a, b, c]);
        tri_uvs.push(uvs);
        tri_normals.push(n_unit);
        if remember_source {
            sources.push(ti);
        }
    }

    if tris.is_empty() {
        return Err(RezeError::geom("subdiv input has no valid triangles"));
    }

    // Build flat sorted edge -> incident tris for quad dissolution
    let mut edge_list: Vec<(u64, u32)> = Vec::with_capacity(tris.len() * 3);
    for (ti, tri) in tris.iter().enumerate() {
        let t = ti as u32;
        edge_list.push((edge_key(tri[0], tri[1]), t));
        edge_list.push((edge_key(tri[1], tri[2]), t));
        edge_list.push((edge_key(tri[2], tri[0]), t));
    }
    edge_list.par_sort_unstable();

    let mut candidates: Vec<(f64, usize, usize, u32, u32)> = Vec::new();
    let mut i = 0usize;
    while i < edge_list.len() {
        let key = edge_list[i].0;
        let mut j = i + 1;
        while j < edge_list.len() && edge_list[j].0 == key {
            j += 1;
        }
        if j - i == 2 && !crease_map.contains_key(&key) {
            let t0 = edge_list[i].1 as usize;
            let t1 = edge_list[i + 1].1 as usize;
            if tri_normals[t0].dot(tri_normals[t1]) >= 0.999 {
                let u = (key >> 32) as u32;
                let v = key as u32;
                let mut t0_uv = false;
                let mut t1_vu = false;
                let mut t0_vu = false;
                let mut t1_uv = false;
                for k in 0..3 {
                    let a0 = tris[t0][k];
                    let b0 = tris[t0][(k + 1) % 3];
                    if a0 == u && b0 == v {
                        t0_uv = true;
                    } else if a0 == v && b0 == u {
                        t0_vu = true;
                    }
                    let a1 = tris[t1][k];
                    let b1 = tris[t1][(k + 1) % 3];
                    if a1 == v && b1 == u {
                        t1_vu = true;
                    } else if a1 == u && b1 == v {
                        t1_uv = true;
                    }
                }
                if (t0_uv && t1_vu) || (t0_vu && t1_uv) {
                    let len_sq = (verts[u as usize] - verts[v as usize]).length_squared();
                    candidates.push((len_sq, t0, t1, u, v));
                }
            }
        }
        i = j;
    }
    // The triangle numbers settle equal lengths, so the same input always gives the same quads.
    candidates.par_sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));

    let mut used = vec![false; tris.len()];
    let mut face_verts = Vec::with_capacity(tris.len() * 3);
    let mut face_uvs = Vec::with_capacity(tris.len() * 3);
    let mut face_offsets = Vec::with_capacity(tris.len() + 1);
    face_offsets.push(0u32);
    let mut all_quads = true;

    let mut corner_slots = Vec::new();
    let slot = |i: usize| base.mat_slots[sources[i]];
    let colors = |i: usize| base.indices[sources[i]].map(|v| base.colors[v as usize]);
    let influences = |i: usize| base.indices[sources[i]].map(|v| samples[v as usize]);
    for (_, t0, t1, eu, ev) in candidates {
        if used[t0] || used[t1] || (keep_slots && slot(t0) != slot(t1)) {
            continue;
        }
        let mut k0_found = None;
        for k in 0..3 {
            let a = tris[t0][k];
            let b = tris[t0][(k + 1) % 3];
            if (a == eu && b == ev) || (a == ev && b == eu) {
                k0_found = Some(k);
                break;
            }
        }
        let Some(k0) = k0_found else { continue };
        let u = tris[t0][k0];
        let v = tris[t0][(k0 + 1) % 3];
        let opp0 = tris[t0][(k0 + 2) % 3];

        let mut k1_found = None;
        for k in 0..3 {
            if tris[t1][k] == v && tris[t1][(k + 1) % 3] == u {
                k1_found = Some(k);
                break;
            }
        }
        let Some(k1) = k1_found else { continue };
        let opp1 = tris[t1][(k1 + 2) % 3];
        if opp0 == opp1 {
            continue;
        }

        let q = [u, opp1, v, opp0];
        let n_ref = tri_normals[t0];
        let mut convex = true;
        for idx in 0..4 {
            let a = verts[q[idx] as usize];
            let b = verts[q[(idx + 1) % 4] as usize];
            let c = verts[q[(idx + 2) % 4] as usize];
            if (b - a).cross(c - b).dot(n_ref) <= 0.0 {
                convex = false;
                break;
            }
        }
        if !convex {
            continue;
        }

        let uv_u = tri_uvs[t0][k0];
        let uv_v = tri_uvs[t0][(k0 + 1) % 3];
        // A quad has only one UV at each endpoint. Dissolving a chart
        // boundary would discard the two corners on the second triangle.
        if preserve_uvs && (uv_u != tri_uvs[t1][(k1 + 1) % 3] || uv_v != tri_uvs[t1][k1]) {
            continue;
        }
        let uv_opp0 = tri_uvs[t0][(k0 + 2) % 3];
        let uv_opp1 = tri_uvs[t1][(k1 + 2) % 3];

        // Only split bindings can disagree at a welded endpoint.
        let quad_skin = if matches!(skin, Field::Corners(_)) {
            let (a, b) = (influences(t0), influences(t1));
            if a[k0] != b[(k1 + 1) % 3] || a[(k0 + 1) % 3] != b[k1] {
                continue;
            }
            Some([a[k0], b[(k1 + 2) % 3], a[(k0 + 1) % 3], a[(k0 + 2) % 3]])
        } else {
            None
        };
        if let Field::Corners(face_colors) = &mut paint {
            let (a, b) = (colors(t0), colors(t1));
            if a[k0] != b[(k1 + 1) % 3] || a[(k0 + 1) % 3] != b[k1] {
                continue;
            }
            face_colors.extend([a[k0], b[(k1 + 2) % 3], a[(k0 + 1) % 3], a[(k0 + 2) % 3]]);
        }
        if let (Field::Corners(dst), Some(q)) = (&mut skin, quad_skin) {
            dst.extend(q);
        }
        used[t0] = true;
        used[t1] = true;
        face_verts.extend_from_slice(&q);
        face_uvs.extend_from_slice(&[uv_u, uv_opp1, uv_v, uv_opp0]);
        if keep_slots {
            corner_slots.extend([slot(t0); 4]);
        }
        face_offsets.push(face_verts.len() as u32);
    }

    for (ti, tri) in tris.iter().enumerate() {
        if !used[ti] {
            all_quads = false;
            face_verts.extend_from_slice(tri);
            face_uvs.extend_from_slice(&tri_uvs[ti]);
            if let Field::Corners(face_colors) = &mut paint {
                face_colors.extend(colors(ti));
            }
            if let Field::Corners(dst) = &mut skin {
                dst.extend(influences(ti));
            }
            if keep_slots {
                corner_slots.extend([slot(ti); 3]);
            }
            face_offsets.push(face_verts.len() as u32);
        }
    }

    let cage = CageMesh {
        verts,
        face_verts,
        face_uvs,
        colors: paint,
        skin,
        face_offsets,
        all_quads,
        creases: crease_map,
        point_contacts: Vec::new(),
        folded: false,
    };
    Ok((cage, corner_slots))
}

pub fn eval_subdiv(
    base: &MeshData,
    levels: u32,
    creases: &[SubdivCrease],
    preserve_uvs: bool,
) -> RezeResult<MeshData> {
    base.refuse_uv1("subdiv")?;
    let n_pos = base.positions.len();
    for (vi, p) in base.positions.iter().enumerate() {
        if !p.iter().all(|v| v.is_finite()) {
            return Err(RezeError::geom(format!(
                "subdiv vertex {vi} has non-finite position {p:?}"
            )));
        }
    }
    for (ti, tri) in base.indices.iter().enumerate() {
        if tri[0] as usize >= n_pos || tri[1] as usize >= n_pos || tri[2] as usize >= n_pos {
            return Err(RezeError::geom(format!(
                "subdiv triangle {ti} has out-of-bounds vertex index {tri:?} (positions len {n_pos})"
            )));
        }
    }
    let (mut cage, corner_slots) = build_dissolved_cage(base, creases, preserve_uvs)?;
    let mut et = validate_and_build_edge_table(&cage, base.closed)?;
    cage.point_contacts = find_point_contacts(&cage, &et);
    cage.folded = is_folded(&cage, &et);

    check_levels("subdiv", levels, cage.face_verts.len())?;
    for _ in 0..levels {
        (cage, et) = catmull_clark_step(&cage, &et, base.closed)?;
    }
    finalize_cage_to_mesh(cage, et, base.closed, &corner_slots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval_geom_op;
    use reze_ops::GeomOp;

    fn welded_edge_counts(mesh: &MeshData) -> HashMap<(QuantPos, QuantPos), usize> {
        let mut counts = HashMap::new();
        for tri in &mesh.indices {
            let ps = [
                quant_pos_scaled(mesh.positions[tri[0] as usize], 1e5),
                quant_pos_scaled(mesh.positions[tri[1] as usize], 1e5),
                quant_pos_scaled(mesh.positions[tri[2] as usize], 1e5),
            ];
            for k in 0..3 {
                let a = ps[k];
                let b = ps[(k + 1) % 3];
                let key = if a < b { (a, b) } else { (b, a) };
                *counts.entry(key).or_insert(0) += 1;
            }
        }
        counts
    }

    fn cube_cage() -> (Vec<[ScalarInput; 3]>, Vec<Vec<u32>>) {
        let verts = vec![
            [(-0.5).into(), (-0.5).into(), (-0.5).into()],
            [(0.5).into(), (-0.5).into(), (-0.5).into()],
            [(0.5).into(), (0.5).into(), (-0.5).into()],
            [(-0.5).into(), (0.5).into(), (-0.5).into()],
            [(-0.5).into(), (-0.5).into(), (0.5).into()],
            [(0.5).into(), (-0.5).into(), (0.5).into()],
            [(0.5).into(), (0.5).into(), (0.5).into()],
            [(-0.5).into(), (0.5).into(), (0.5).into()],
        ];
        let faces = vec![
            vec![0, 3, 2, 1], // -Z
            vec![4, 5, 6, 7], // +Z
            vec![0, 1, 5, 4], // -Y
            vec![3, 7, 6, 2], // +Y
            vec![0, 4, 7, 3], // -X
            vec![1, 2, 6, 5], // +X
        ];
        (verts, faces)
    }

    #[test]
    fn the_edge_list_read_off_the_old_one_is_the_sorted_one() {
        let cage = |verts: usize, faces: &[&[u32]]| {
            let face_verts: Vec<u32> = faces.concat();
            let mut face_offsets = vec![0u32];
            for f in faces {
                face_offsets.push(face_offsets.last().unwrap() + f.len() as u32);
            }
            CageMesh {
                verts: (0..verts).map(|i| DVec3::new((i * i % 7) as f64, i as f64, (i % 3) as f64)).collect(),
                face_uvs: vec![[0.0; 2]; face_verts.len()],
                colors: Field::None,
                skin: Field::None,
                face_verts,
                face_offsets,
                all_quads: faces.iter().all(|f| f.len() == 4),
                creases: HashMap::new(),
                point_contacts: Vec::new(),
                folded: false,
            }
        };
        let cube: &[&[u32]] =
            &[&[0, 3, 2, 1], &[4, 5, 6, 7], &[0, 1, 5, 4], &[1, 2, 6, 5], &[2, 3, 7, 6], &[3, 0, 4, 7]];
        let open: &[&[u32]] = &[&[0, 1, 4, 3], &[1, 2, 5, 4], &[3, 4, 5, 6, 7]];
        let notch: &[&[u32]] = &[&[0, 1, 4, 3], &[1, 2, 5, 4], &[3, 4, 5, 2, 6]];
        let tent: &[&[u32]] = &[&[2, 1, 0], &[0, 1, 3], &[1, 2, 3], &[2, 0, 3]];
        let folded: &[&[u32]] = &[&[0, 1, 2, 3], &[3, 2, 1, 4], &[4, 1, 0, 3]];
        for (verts, faces, closed, odd) in
            [(8, cube, true, false), (8, open, false, false), (7, notch, false, true), (4, tent, true, false), (5, folded, false, true)]
        {
            let mut c = cage(verts, faces);
            let mut et = validate_and_build_edge_table(&c, closed).unwrap();
            assert_eq!(is_folded(&c, &et), odd, "{faces:?}");
            for _ in 0..3 {
                (c, et) = catmull_clark_step(&c, &et, closed).unwrap();
                let sorted = validate_and_build_edge_table(&c, closed).unwrap();
                let flat = |t: &EdgeTable| -> Vec<[u32; 6]> {
                    t.edges.iter().map(|e| [e.u, e.v, e.f0, e.f1, e.c0, e.c1]).collect()
                };
                assert_eq!(flat(&et), flat(&sorted), "{faces:?}");
                assert_eq!(et.corner_edge, sorted.corner_edge);
                assert_eq!(et.has_boundary, sorted.has_boundary);
            }
        }
    }

    #[test]
    fn subdiv_cage_cube_smooth_and_creased() {
        let (verts, faces) = cube_cage();
        let m2 = eval_subdiv_cage(&verts, &faces, 2, &[], true).expect("subdiv_cage level 2");
        assert!(m2.signed_volume() > 0.2 && m2.signed_volume() < 1.0);
        // 6 quads * 4^2 = 96 quads -> 192 tris
        assert_eq!(m2.indices.len(), 192);
        let edges = welded_edge_counts(&m2);
        assert!(edges.values().all(|&c| c == 2), "must be closed manifold");

        // Sharp bottom loop crease keeps flat bottom face & larger volume
        let creases = vec![
            SubdivCrease { edge: [0, 1], weight: 4.0 },
            SubdivCrease { edge: [1, 5], weight: 4.0 },
            SubdivCrease { edge: [5, 4], weight: 4.0 },
            SubdivCrease { edge: [4, 0], weight: 4.0 },
        ];
        let mc = eval_subdiv_cage(&verts, &faces, 2, &creases, true).expect("creased cube");
        assert!(mc.signed_volume() > m2.signed_volume());
        let edges_c = welded_edge_counts(&mc);
        assert!(edges_c.values().all(|&c| c == 2), "creased cage must stay manifold");
    }

    #[test]
    fn subdiv_dissolves_box_quads_and_preserves_uvs() {
        let op = GeomOp::Subdiv {
            inner: Box::new(GeomOp::Box {
                w: 1.0.into(),
                h: 1.0.into(),
                d: 1.0.into(),
                segs: [1, 1, 1],
            }),
            levels: 2,
            creases: vec![],
            preserve_uvs: true,
        };
        let (m, _) = eval_geom_op(&op, true).expect("subdiv box");
        assert_eq!(m.indices.len(), 192);
        assert!(m.signed_volume() > 0.2);
        let edges = welded_edge_counts(&m);
        assert!(edges.values().all(|&c| c == 2));
        let max_u = m.uvs.iter().map(|uv| uv[0]).fold(0.0f32, f32::max);
        assert!((max_u - 1.0).abs() < 1e-4, "UV [0..1] preserved, max_u={max_u}");
    }

    #[test]
    fn subdiv_fails_closed_on_invalid_inputs() {
        let (verts, faces) = cube_cage();
        assert!(eval_subdiv_cage(&verts, &faces, 0, &[], true).is_err());
        assert!(eval_subdiv_cage(&verts, &faces, 12, &[], true).is_err());

        let mut bad_faces = faces.clone();
        bad_faces[0][0] = 99;
        assert!(eval_subdiv_cage(&verts, &bad_faces, 1, &[], true).is_err());

        // Non-manifold: extra face sharing edge [0, 1]
        let mut nm_faces = faces.clone();
        nm_faces.push(vec![0, 1, 6]);
        assert!(eval_subdiv_cage(&verts, &nm_faces, 1, &[], true).is_err());

        // Open cage with closed=true must fail closed
        let open_faces = faces[..5].to_vec();
        assert!(eval_subdiv_cage(&verts, &open_faces, 1, &[], true).is_err());
        // Same open cage with closed=false must succeed
        let open_res = eval_subdiv_cage(&verts, &open_faces, 1, &[], false).expect("open patch");
        assert!(!open_res.closed);
    }

    /// Two flat sheets that meet at one corner point: each keeps its own flat shading there.
    #[test]
    fn sheets_touching_at_one_point_keep_their_own_normals() {
        // The first lies flat, the second is tilted. They share vertex 0 and no edge.
        let verts: Vec<[ScalarInput; 3]> = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            [-1.0, -0.5, 0.0],
            [-1.0, -0.5, -1.0],
            [0.0, 0.0, -1.0],
        ]
        .iter()
        .map(|p| p.map(Into::into))
        .collect();
        let faces = vec![vec![0, 3, 2, 1], vec![0, 6, 5, 4]];
        let m = eval_subdiv_cage(&verts, &faces, 2, &[], false).expect("two sheets");
        let mut at_point: Vec<[f32; 3]> = Vec::new();
        for (p, n) in m.positions.iter().zip(&m.normals) {
            if p.iter().all(|v| v.abs() < 1e-6) {
                at_point.push(*n);
            }
        }
        assert_eq!(at_point.len(), 2, "one normal per sheet: {at_point:?}");
        assert!(at_point.iter().any(|n| n[1] > 0.9999), "flat sheet: {at_point:?}");
        assert!(at_point.iter().any(|n| n[1] < 0.9), "tilted sheet: {at_point:?}");
    }

    #[test]
    #[ignore]
    fn bench_subdiv_884k_tris() {
        let op = GeomOp::Box {
            w: 1.0.into(),
            h: 1.0.into(),
            d: 1.0.into(),
            segs: [24, 16, 12],
        };
        let (base, _) = eval_geom_op(&op, true).expect("base box");
        let mut times = Vec::new();
        let mut last_vol = 0.0;
        let mut last_verts = 0usize;
        for _ in 0..5 {
            let t0 = std::time::Instant::now();
            let out = eval_subdiv(&base, 4, &[], true).expect("subdiv 4");
            times.push(t0.elapsed().as_secs_f64());
            assert_eq!(out.indices.len(), 884_736);
            last_vol = out.signed_volume();
            last_verts = out.positions.len();
        }
        times.sort_by(|a, b| a.total_cmp(b));
        println!(
            "SUBDIV_884K_BENCH 5r tris=884736 verts={last_verts} min={:.3}s med={:.3}s max={:.3}s vol={last_vol:.6}",
            times[0], times[2], times[4]
        );
    }
}
