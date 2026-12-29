//! Static mesh GPU representation: flat BVH, tangent/curvature triangle records,
//! and a 128x128 UV spatial bin grid for O(1) per-texel barycentric rasterization.

use bytemuck::{Pod, Zeroable};
use rayon::prelude::*;
use reze_types::{MeshData, RezeError, RezeResult};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

pub const UV_GRID_DIM: usize = 128;
pub const BVH_LEAF_BIT: u32 = 0x8000_0000;

#[derive(Default)]
struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0 ^ 0x517cc1b727220a95;
        for chunk in bytes.chunks_exact(8) {
            let v = u64::from_le_bytes(chunk.try_into().unwrap());
            h = (h ^ v).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
        for &b in bytes.chunks_exact(8).remainder() {
            h = (h ^ b as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        }
        self.0 = h ^ (h >> 32);
    }
}

type WeldMap = HashMap<[i64; 3], usize, BuildHasherDefault<FastHasher>>;

#[inline]
pub(crate) fn v_add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
pub(crate) fn v_sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
pub(crate) fn v_scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
pub(crate) fn v_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
pub(crate) fn v_cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
pub(crate) fn v_norm(a: [f32; 3]) -> [f32; 3] {
    let l = v_dot(a, a).sqrt();
    if l > 1e-20 {
        v_scale(a, 1.0 / l)
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// 32-byte flat BVH node.
/// - `lo_a`: `xyz = lo`, `w = f32::from_bits(left_child_or_first_tri)`
/// - `hi_b`: `xyz = hi`, `w = f32::from_bits(right_child_or_(count | BVH_LEAF_BIT))`
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GpuBvhNode {
    pub lo_a: [f32; 4],
    pub hi_b: [f32; 4],
}

/// 64-byte BVH triangle record supporting raycast AO/occlusion, closest-point `nearest`,
/// inside-parity `holds`, and vertex curvature `blend`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GpuBvhTri {
    pub p0_b0: [f32; 4],  // xyz = p0, w = vertex 0 bend
    pub e1_b1: [f32; 4],  // xyz = p1 - p0, w = vertex 1 bend
    pub e2_b2: [f32; 4],  // xyz = p2 - p0, w = vertex 2 bend
    pub fnrm_id: [f32; 4], // xyz = face normal, w = f32::from_bits(orig_tri_id)
}

/// 192-byte (`12 x vec4<f32>`) per-triangle record for UV rasterization, `finish` shading,
/// and legacy `bake.rs` curvature edge wear.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GpuRenderTri {
    pub p0: [f32; 4],
    pub p1: [f32; 4],
    pub p2: [f32; 4],
    pub n0: [f32; 4],
    pub n1: [f32; 4],
    pub n2: [f32; 4],
    pub tan: [f32; 4],
    pub bitan: [f32; 4],
    /// `[uv0.x, uv0.y, uv1.x, uv1.y]` in `[0, 1]` UV coordinates.
    pub uv01: [f32; 4],
    /// `[uv2.x, uv2.y, signed_uv_area_unit, valid_flag]`.
    pub uv2_area: [f32; 4],
    /// Legacy welded edge convex curvature `[ec0, ec1, ec2, max_edge_concave]`.
    pub edge_curv: [f32; 4],
    /// Welded vertex convex/concave curvature `[vc0, vc1, vc2, mean_concave]`.
    pub vert_curv: [f32; 4],
}

pub struct FlatBvh {
    pub nodes: Vec<GpuBvhNode>,
    pub tris: Vec<GpuBvhTri>,
}

/// Builds a flat median-split BVH matching `reze_tex::body::Body` over `(positions, indices, optional_bend)`.
pub fn build_flat_bvh(positions: &[[f32; 3]], indices: &[[u32; 3]], bend: Option<&[f32]>) -> FlatBvh {
    let n_pos = positions.len() as u32;
    let mut work: Vec<([u32; 3], u32)> = indices
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, tri)| {
            if tri.iter().any(|&i| i >= n_pos) {
                return false;
            }
            let [a, b, c] = tri.map(|i| positions[i as usize]);
            let x = v_cross(v_sub(b, a), v_sub(c, a));
            v_dot(x, x) > 0.0
        })
        .map(|(ti, tri)| (tri, ti as u32))
        .collect();

    if work.is_empty() {
        return FlatBvh {
            nodes: vec![GpuBvhNode {
                lo_a: [0.0, 0.0, 0.0, f32::from_bits(0)],
                hi_b: [0.0, 0.0, 0.0, f32::from_bits(BVH_LEAF_BIT)],
            }],
            tris: vec![GpuBvhTri::zeroed()],
        };
    }

    let mut nodes = Vec::with_capacity(work.len() / 2 + 4);
    nodes.push(GpuBvhNode::zeroed());
    split_bvh(&mut nodes, 0, &mut work, 0, positions);

    let tris: Vec<GpuBvhTri> = work
        .iter()
        .map(|&(tri, orig_ti)| {
            let [a, b, c] = tri.map(|i| positions[i as usize]);
            let e1 = v_sub(b, a);
            let e2 = v_sub(c, a);
            let fnrm = v_norm(v_cross(e1, e2));
            let b0 = bend.and_then(| arr| arr.get(tri[0] as usize).copied()).unwrap_or(0.0);
            let b1 = bend.and_then(| arr| arr.get(tri[1] as usize).copied()).unwrap_or(0.0);
            let b2 = bend.and_then(| arr| arr.get(tri[2] as usize).copied()).unwrap_or(0.0);
            GpuBvhTri {
                p0_b0: [a[0], a[1], a[2], b0],
                e1_b1: [e1[0], e1[1], e1[2], b1],
                e2_b2: [e2[0], e2[1], e2[2], b2],
                fnrm_id: [fnrm[0], fnrm[1], fnrm[2], f32::from_bits(orig_ti)],
            }
        })
        .collect();

    FlatBvh { nodes, tris }
}

fn split_bvh(
    nodes: &mut Vec<GpuBvhNode>,
    at: usize,
    work: &mut [([u32; 3], u32)],
    base: u32,
    p: &[[f32; 3]],
) {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    let mut clo = [f32::MAX; 3];
    let mut chi = [f32::MIN; 3];
    let mid = |t: &[u32; 3], k: usize| t.iter().map(|&i| p[i as usize][k]).sum::<f32>();

    for (v, _) in work.iter() {
        for k in 0..3 {
            for &i in v {
                let pv = p[i as usize][k];
                lo[k] = lo[k].min(pv);
                hi[k] = hi[k].max(pv);
            }
            let c = mid(v, k);
            clo[k] = clo[k].min(c);
            chi[k] = chi[k].max(c);
        }
    }

    if work.len() <= 6 {
        nodes[at] = GpuBvhNode {
            lo_a: [lo[0], lo[1], lo[2], f32::from_bits(base)],
            hi_b: [
                hi[0],
                hi[1],
                hi[2],
                f32::from_bits((work.len() as u32) | BVH_LEAF_BIT),
            ],
        };
        return;
    }

    let axis = (0..3)
        .max_by(|&a, &b| (chi[a] - clo[a]).total_cmp(&(chi[b] - clo[b])))
        .unwrap_or(0);
    let half = work.len() / 2;
    work.select_nth_unstable_by(half, |(a, _), (b, _)| mid(a, axis).total_cmp(&mid(b, axis)));

    let left_id = nodes.len() as u32;
    let right_id = left_id + 1;
    nodes.push(GpuBvhNode::zeroed());
    nodes.push(GpuBvhNode::zeroed());

    nodes[at] = GpuBvhNode {
        lo_a: [lo[0], lo[1], lo[2], f32::from_bits(left_id)],
        hi_b: [hi[0], hi[1], hi[2], f32::from_bits(right_id)],
    };

    let (left_slice, right_slice) = work.split_at_mut(half);
    split_bvh(nodes, left_id as usize, left_slice, base, p);
    split_bvh(nodes, right_id as usize, right_slice, base + half as u32, p);
}

pub struct GpuMeshPackage {
    pub lo: [f32; 3],
    pub hi: [f32; 3],
    pub diag: f32,
    pub render_tris: Vec<GpuRenderTri>,
    pub bvh: FlatBvh,
    /// `UV_GRID_DIM * UV_GRID_DIM * 2` words: `[start, count]` per UV bin.
    pub uv_bin_heads: Vec<u32>,
    /// Ascending `tri_id`s per UV bin.
    pub uv_bin_tris: Vec<u32>,
}

impl GpuMeshPackage {
    pub fn build(mesh: &MeshData, size: u32, compute_legacy_curv: bool) -> RezeResult<Self> {
        mesh.validate()?;
        if mesh.positions.is_empty() || mesh.indices.is_empty() {
            return Err(RezeError::texture("cannot bake textures for empty mesh"));
        }
        if mesh.uvs.len() != mesh.positions.len() {
            return Err(RezeError::texture(
                "this mesh has no UVs to bake into; unwrap it first",
            ));
        }

        let (lo, hi) = mesh.bounds();
        let d = v_sub(hi, lo);
        let diag = v_dot(d, d).sqrt().max(1e-4);

        let bvh = build_flat_bvh(&mesh.positions, &mesh.indices, None);

        let (edge_curvs, vert_curvs) = if compute_legacy_curv {
            compute_welded_curvature(mesh, diag)
        } else {
            (Vec::new(), Vec::new())
        };

        let has_normals = mesh.normals.len() == mesh.positions.len();
        let render_tris: Vec<GpuRenderTri> = mesh
            .indices
            .par_iter()
            .enumerate()
            .map(|(ti, tri)| {
                let [a, b, c] = tri.map(|v| mesh.positions[v as usize]);
                let fnrm = v_norm(v_cross(v_sub(b, a), v_sub(c, a)));
                let [na, nb, nc] = if has_normals {
                    tri.map(|v| mesh.normals[v as usize])
                } else {
                    [fnrm, fnrm, fnrm]
                };
                let [ta, tb, tc] = tri.map(|v| mesh.uvs[v as usize]);
                let (e1, e2) = (v_sub(b, a), v_sub(c, a));
                let d1 = [tb[0] - ta[0], tb[1] - ta[1]];
                let d2 = [tc[0] - ta[0], tc[1] - ta[1]];
                let det = d1[0] * d2[1] - d2[0] * d1[1];
                let f = if det.abs() > 1e-12 { det.signum() } else { 1.0 };
                let du = v_scale(v_sub(v_scale(e1, d2[1]), v_scale(e2, d1[1])), f);
                let dv = v_scale(v_sub(v_scale(e2, d1[0]), v_scale(e1, d2[0])), f);
                let tan = v_norm(du);
                let bitan = v_norm(v_scale(dv, -1.0));
                let valid = if det.is_finite() && (det * (size as f32) * (size as f32)).abs() >= 1e-9 {
                    1.0
                } else {
                    0.0
                };
                let ec = edge_curvs.get(ti).copied().unwrap_or([0.0; 4]);
                let vc = vert_curvs.get(ti).copied().unwrap_or([0.0; 4]);
                GpuRenderTri {
                    p0: [a[0], a[1], a[2], 0.0],
                    p1: [b[0], b[1], b[2], 0.0],
                    p2: [c[0], c[1], c[2], 0.0],
                    n0: [na[0], na[1], na[2], 0.0],
                    n1: [nb[0], nb[1], nb[2], 0.0],
                    n2: [nc[0], nc[1], nc[2], 0.0],
                    tan: [tan[0], tan[1], tan[2], 0.0],
                    bitan: [bitan[0], bitan[1], bitan[2], 0.0],
                    uv01: [ta[0], ta[1], tb[0], tb[1]],
                    uv2_area: [tc[0], tc[1], det, valid],
                    edge_curv: ec,
                    vert_curv: vc,
                }
            })
            .collect();

        // Build 128x128 UV spatial bin grid in ascending triangle order.
        let s = size as f32;
        let num_bins = UV_GRID_DIM * UV_GRID_DIM;
        let mut counts = vec![0u32; num_bins];
        let mut tri_ranges = vec![[0u16; 4]; mesh.indices.len()];
        let mut tri_valid = vec![false; mesh.indices.len()];

        for (ti, tri) in mesh.indices.iter().enumerate() {
            let t = tri.map(|v| mesh.uvs[v as usize].map(|x| x * s));
            let area = (t[1][0] - t[0][0]) * (t[2][1] - t[0][1])
                - (t[2][0] - t[0][0]) * (t[1][1] - t[0][1]);
            if !area.is_finite() || area.abs() < 1e-9 {
                continue;
            }
            let x0 = (t[0][0].min(t[1][0]).min(t[2][0]) - 1.0).floor().max(0.0) as usize;
            let x1 = ((t[0][0].max(t[1][0]).max(t[2][0]) + 1.0).ceil().max(0.0) as usize).min(size as usize);
            let y0 = (t[0][1].min(t[1][1]).min(t[2][1]) - 1.0).floor().max(0.0) as usize;
            let y1 = ((t[0][1].max(t[1][1]).max(t[2][1]) + 1.0).ceil().max(0.0) as usize).min(size as usize);
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            let bx0 = ((x0 * UV_GRID_DIM) / size as usize).min(UV_GRID_DIM - 1);
            let bx1 = (((x1 - 1) * UV_GRID_DIM) / size as usize).min(UV_GRID_DIM - 1);
            let by0 = ((y0 * UV_GRID_DIM) / size as usize).min(UV_GRID_DIM - 1);
            let by1 = (((y1 - 1) * UV_GRID_DIM) / size as usize).min(UV_GRID_DIM - 1);
            tri_valid[ti] = true;
            tri_ranges[ti] = [bx0 as u16, bx1 as u16, by0 as u16, by1 as u16];
            for by in by0..=by1 {
                for bx in bx0..=bx1 {
                    counts[by * UV_GRID_DIM + bx] += 1;
                }
            }
        }

        let mut uv_bin_heads = vec![0u32; num_bins * 2];
        let mut cur = 0u32;
        for b in 0..num_bins {
            uv_bin_heads[b * 2] = cur;
            uv_bin_heads[b * 2 + 1] = counts[b];
            cur += counts[b];
        }

        let mut write_ptr: Vec<u32> = (0..num_bins).map(|b| uv_bin_heads[b * 2]).collect();
        let mut uv_bin_tris = vec![0u32; (cur as usize).max(1)];
        for (ti, &ok) in tri_valid.iter().enumerate() {
            if !ok {
                continue;
            }
            let [bx0, bx1, by0, by1] = tri_ranges[ti].map(|v| v as usize);
            for by in by0..=by1 {
                for bx in bx0..=bx1 {
                    let b = by * UV_GRID_DIM + bx;
                    let dst = write_ptr[b] as usize;
                    uv_bin_tris[dst] = ti as u32;
                    write_ptr[b] += 1;
                }
            }
        }

        Ok(Self {
            lo,
            hi,
            diag,
            render_tris,
            bvh,
            uv_bin_heads,
            uv_bin_tris,
        })
    }

    pub fn byte_len(&self) -> usize {
        self.render_tris.len() * std::mem::size_of::<GpuRenderTri>()
            + self.bvh.nodes.len() * std::mem::size_of::<GpuBvhNode>()
            + self.bvh.tris.len() * std::mem::size_of::<GpuBvhTri>()
            + (self.uv_bin_heads.len() + self.uv_bin_tris.len()) * 4
    }
}

/// Welded dihedral edge and vertex curvature for legacy non-`Finish` `MeshBakeOptions`.
fn compute_welded_curvature(mesh: &MeshData, diag: f32) -> (Vec<[f32; 4]>, Vec<[f32; 4]>) {
    let eps = (diag * 1e-4).max(1e-6);
    let inv_eps = 1.0 / eps;
    let v_count = mesh.positions.len();
    let mut weld_id = vec![0usize; v_count];
    let mut weld_map: WeldMap = WeldMap::with_capacity_and_hasher(v_count, Default::default());
    let mut w_pos: Vec<[f32; 3]> = Vec::new();

    for (vi, &p) in mesh.positions.iter().enumerate() {
        let key = [
            (p[0] * inv_eps).round() as i64,
            (p[1] * inv_eps).round() as i64,
            (p[2] * inv_eps).round() as i64,
        ];
        let id = *weld_map.entry(key).or_insert_with(|| {
            let next = w_pos.len();
            w_pos.push(p);
            next
        });
        weld_id[vi] = id;
    }

    let w_count = w_pos.len();
    let tri_count = mesh.indices.len();
    let mut face_n = vec![[0.0f32; 3]; tri_count];
    let mut edges: Vec<([usize; 2], usize, usize)> = Vec::with_capacity(tri_count * 3);

    for (ti, tri) in mesh.indices.iter().enumerate() {
        let [a, b, c] = tri.map(|i| mesh.positions[i as usize]);
        face_n[ti] = v_norm(v_cross(v_sub(b, a), v_sub(c, a)));
        let w = tri.map(|i| weld_id[i as usize]);
        for k in 0..3 {
            let (u, v) = (w[k], w[(k + 1) % 3]);
            if u != v {
                let key = if u < v { [u, v] } else { [v, u] };
                edges.push((key, ti, k));
            }
        }
    }
    edges.sort_unstable_by_key(|e| e.0);

    let mut tri_edge_convex = vec![[0.0f32; 3]; tri_count];
    let mut tri_edge_concave = vec![0.0f32; tri_count];
    let mut v_convex = vec![0.0f32; w_count];
    let mut v_concave = vec![0.0f32; w_count];

    for grp in edges.chunk_by(|a, b| a.0 == b.0) {
        if grp.len() != 2 {
            continue;
        }
        let ([wu, wv], t0, k0) = grp[0];
        let (_, t1, k1) = grp[1];
        let (n0, n1) = (face_n[t0], face_n[t1]);
        let cos_a = v_dot(n0, n1).clamp(-1.0, 1.0);
        if cos_a > 0.985 {
            continue;
        }
        let strength = ((1.0 - cos_a) * 0.85).sqrt().clamp(0.0, 1.0);
        let a = w_pos[wu];
        let other = mesh.indices[t1].map(|i| w_pos[weld_id[i as usize]]);
        let far = other
            .iter()
            .map(|&p| v_dot(n0, v_sub(p, a)))
            .fold(0.0f32, |m, d| if d.abs() > m.abs() { d } else { m });
        if far < 0.0 {
            tri_edge_convex[t0][k0] = strength;
            tri_edge_convex[t1][k1] = strength;
            v_convex[wu] = v_convex[wu].max(strength);
            v_convex[wv] = v_convex[wv].max(strength);
        } else {
            tri_edge_concave[t0] = tri_edge_concave[t0].max(strength);
            tri_edge_concave[t1] = tri_edge_concave[t1].max(strength);
            v_concave[wu] = v_concave[wu].max(strength);
            v_concave[wv] = v_concave[wv].max(strength);
        }
    }

    let edge_out = (0..tri_count)
        .map(|ti| {
            let e = tri_edge_convex[ti];
            [e[0], e[1], e[2], tri_edge_concave[ti]]
        })
        .collect();
    let vert_out = mesh
        .indices
        .iter()
        .map(|tri| {
            let w = tri.map(|i| weld_id[i as usize]);
            let mean_cc = (v_concave[w[0]] + v_concave[w[1]] + v_concave[w[2]]) / 3.0;
            [v_convex[w[0]], v_convex[w[1]], v_convex[w[2]], mean_cc]
        })
        .collect();
    (edge_out, vert_out)
}
