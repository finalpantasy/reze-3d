use glam::DVec3;
use rayon::prelude::*;
use reze_ops::UvMode;
use reze_types::{MeshData, RezeError, RezeResult};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct QuantPos([i64; 3]);

#[inline]
fn edge_key_u32(a: u32, b: u32) -> u64 {
    if a < b {
        ((a as u64) << 32) | (b as u64)
    } else {
        ((b as u64) << 32) | (a as u64)
    }
}

fn quant_pos(p: [f32; 3]) -> QuantPos {
    quant_pos_scaled(p, 1e5)
}

fn quant_pos_scaled(p: [f32; 3], inv_tol: f64) -> QuantPos {
    QuantPos([
        (p[0] as f64 * inv_tol).round() as i64,
        (p[1] as f64 * inv_tol).round() as i64,
        (p[2] as f64 * inv_tol).round() as i64,
    ])
}

fn scale_inv_tol(mesh: &MeshData) -> f64 {
    let (mn, mx) = mesh.bounds();
    let diag = DVec3::new(
        (mx[0] - mn[0]) as f64,
        (mx[1] - mn[1]) as f64,
        (mx[2] - mn[2]) as f64,
    )
    .length();
    if diag > 0.0 && diag < 1e-2 {
        (1e5 / diag.max(1e-9)).min(1e11)
    } else {
        1e5
    }
}

struct Dsu {
    parent: Vec<usize>,
}

impl Dsu {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }
    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            let p = self.parent[x];
            self.parent[x] = self.parent[p];
            x = p;
        }
        x
    }
    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            self.parent[rb] = ra;
        }
    }
}

#[inline]
fn pixar_onb_tangent(n: DVec3) -> DVec3 {
    let sign = if n.z >= 0.0 { 1.0 } else { -1.0 };
    let a = -1.0 / (sign + n.z);
    let b = n.x * n.y * a;
    let b1 = DVec3::new(1.0 + sign * n.x * n.x * a, sign * b, -sign * n.x);
    let proj = b1 - b1.dot(n) * n;
    let len = proj.length();
    if len.is_finite() && len > 1e-18 {
        proj / len
    } else if n.x.abs() < 0.9 {
        DVec3::X.cross(n).normalize()
    } else {
        DVec3::Y.cross(n).normalize()
    }
}

/// Gram-Schmidt re-orthogonalize tangent `t_old` against unit normal `n_new`,
/// falling back to deterministic Pixar/Frisvad ONB when `|t_proj|^2 <= 1e-12`
/// and preserving handedness `tw` (`+1.0` or `-1.0`, defaulting to `+1.0` if `0.0`/invalid).
#[inline]
fn reorthogonalize_tangent(t_old: [f32; 4], n_new: [f32; 3]) -> [f32; 4] {
    let tw = if t_old[3].is_finite() && t_old[3] != 0.0 {
        if t_old[3] < 0.0 {
            -1.0f32
        } else {
            1.0f32
        }
    } else {
        1.0f32
    };
    let n_raw = DVec3::new(n_new[0] as f64, n_new[1] as f64, n_new[2] as f64);
    let n_len_sq = n_raw.length_squared();
    let n = if n_len_sq.is_finite() && n_len_sq > 1e-24 {
        n_raw / n_len_sq.sqrt()
    } else {
        DVec3::Y
    };

    let t_ortho = if t_old[0].is_finite() && t_old[1].is_finite() && t_old[2].is_finite() {
        let t = DVec3::new(t_old[0] as f64, t_old[1] as f64, t_old[2] as f64);
        let t_proj = t - t.dot(n) * n;
        let len_sq = t_proj.length_squared();
        if len_sq.is_finite() && len_sq > 1e-12 {
            let t1 = t_proj / len_sq.sqrt();
            let t2 = t1 - t1.dot(n) * n;
            let len2 = t2.length();
            if len2.is_finite() && len2 > 1e-12 {
                t2 / len2
            } else {
                pixar_onb_tangent(n)
            }
        } else {
            pixar_onb_tangent(n)
        }
    } else {
        pixar_onb_tangent(n)
    };

    [
        t_ortho.x as f32 + 0.0,
        t_ortho.y as f32 + 0.0,
        t_ortho.z as f32 + 0.0,
        tw,
    ]
}

#[inline]
fn reorthogonalize_tangents_in_place(tangents: &mut [[f32; 4]], normals: &[[f32; 3]]) {
    let n = normals.len();
    if n == 0 || tangents.len() != n {
        return;
    }
    const PAR_GRAIN: usize = 1 << 14;
    if n >= PAR_GRAIN {
        tangents
            .par_iter_mut()
            .zip(normals)
            .with_min_len(PAR_GRAIN)
            .for_each(|(t, &nrm)| *t = reorthogonalize_tangent(*t, nrm));
    } else {
        for (t, &nrm) in tangents.iter_mut().zip(normals) {
            *t = reorthogonalize_tangent(*t, nrm);
        }
    }
}

/// Clean-room Blender-style WeightedNormal (face-area + planar-patch dominance) split across
/// crease edges (`angle_deg`), keeping flat faces razor-flat while bevels/fillets catch
/// smooth specular highlights with zero shading ripples.
pub fn apply_weighted_normals(
    mesh: &MeshData,
    angle_deg: f64,
    area_weighted: bool,
) -> RezeResult<MeshData> {
    mesh.validate_uv1()?;
    if !angle_deg.is_finite() || !(0.0..=180.0).contains(&angle_deg) {
        return Err(RezeError::invalid(
            "weighted_normals angle_deg must be in [0, 180]",
        ));
    }
    if mesh.indices.is_empty() {
        return Ok(mesh.clone());
    }
    let n_pos = mesh.positions.len();
    for (vi, p) in mesh.positions.iter().enumerate() {
        if !p.iter().all(|v| v.is_finite()) {
            return Err(RezeError::invalid(format!(
                "weighted_normals vertex {vi} has non-finite position {p:?}"
            )));
        }
    }
    for (ti, tri) in mesh.indices.iter().enumerate() {
        if tri[0] as usize >= n_pos || tri[1] as usize >= n_pos || tri[2] as usize >= n_pos {
            return Err(RezeError::invalid(format!(
                "weighted_normals triangle {ti} has out-of-bounds vertex index {tri:?} (positions len {n_pos})"
            )));
        }
    }
    let cos_thresh = angle_deg.to_radians().cos();
    let inv_tol = scale_inv_tol(mesh);
    let n_tris = mesh.indices.len();

    // 1. Weld positions by quantized coordinates via parallel sort (zero HashMap<QuantPos, Vec>)
    let mut keyed: Vec<(QuantPos, u32)> = mesh
        .positions
        .par_iter()
        .enumerate()
        .map(|(vi, &p)| (quant_pos_scaled(p, inv_tol), vi as u32))
        .collect();
    keyed.par_sort_unstable_by_key(|&(qp, _)| qp);

    let mut vert_to_w = vec![0u32; n_pos];
    let mut n_welded = 0u32;
    let mut idx_k = 0usize;
    while idx_k < keyed.len() {
        let qp = keyed[idx_k].0;
        let w_id = n_welded;
        n_welded += 1;
        while idx_k < keyed.len() && keyed[idx_k].0 == qp {
            vert_to_w[keyed[idx_k].1 as usize] = w_id;
            idx_k += 1;
        }
    }
    drop(keyed);
    let n_welded_usize = n_welded as usize;

    // 2. Parallel per-triangle unit normals and areas
    let (fn_unit, tri_area): (Vec<DVec3>, Vec<f64>) = mesh
        .indices
        .par_iter()
        .map(|tri| {
            let a = DVec3::from_array(mesh.positions[tri[0] as usize].map(|v| v as f64));
            let b = DVec3::from_array(mesh.positions[tri[1] as usize].map(|v| v as f64));
            let c = DVec3::from_array(mesh.positions[tri[2] as usize].map(|v| v as f64));
            let cross = (b - a).cross(c - a);
            let len = cross.length();
            let unit = if len > 1e-18 { cross / len } else { DVec3::ZERO };
            (unit, len * 0.5)
        })
        .unzip();

    // 3. Flat CSR welded-vertex -> incident triangles (zero per-vertex Vec allocations)
    let mut w_offsets = vec![0u32; n_welded_usize + 1];
    for tri in &mesh.indices {
        w_offsets[vert_to_w[tri[0] as usize] as usize + 1] += 1;
        w_offsets[vert_to_w[tri[1] as usize] as usize + 1] += 1;
        w_offsets[vert_to_w[tri[2] as usize] as usize + 1] += 1;
    }
    for i in 1..w_offsets.len() {
        w_offsets[i] += w_offsets[i - 1];
    }
    let mut w_cur = w_offsets[..n_welded_usize].to_vec();
    let mut w_tris = vec![0u32; w_offsets[n_welded_usize] as usize];
    for (ti, tri) in mesh.indices.iter().enumerate() {
        let t = ti as u32;
        for &vi in tri {
            let w = vert_to_w[vi as usize] as usize;
            let slot = w_cur[w] as usize;
            w_tris[slot] = t;
            w_cur[w] += 1;
        }
    }
    drop(w_cur);

    // 4. Group connected coplanar triangles (~1.1 deg) via packed-u64 sorted edges + DSU
    let mut patch_root = vec![0usize; n_tris];
    let mut patch_area = vec![0.0f64; n_tris];
    if area_weighted {
        let mut edges: Vec<(u64, u32)> = Vec::with_capacity(n_tris * 3);
        for (ti, tri) in mesh.indices.iter().enumerate() {
            let t = ti as u32;
            let w0 = vert_to_w[tri[0] as usize];
            let w1 = vert_to_w[tri[1] as usize];
            let w2 = vert_to_w[tri[2] as usize];
            if w0 != w1 {
                edges.push((edge_key_u32(w0, w1), t));
            }
            if w1 != w2 {
                edges.push((edge_key_u32(w1, w2), t));
            }
            if w2 != w0 {
                edges.push((edge_key_u32(w2, w0), t));
            }
        }
        edges.par_sort_unstable();

        let mut dsu = Dsu::new(n_tris);
        let mut i = 0usize;
        while i < edges.len() {
            let key = edges[i].0;
            let mut j = i + 1;
            while j < edges.len() && edges[j].0 == key {
                j += 1;
            }
            if j - i >= 2 {
                let base = edges[i].1 as usize;
                let fn_base = fn_unit[base];
                if fn_base.length_squared() >= 1e-12 {
                    for k in (i + 1)..j {
                        let other = edges[k].1 as usize;
                        if fn_unit[other].length_squared() >= 1e-12
                            && fn_base.dot(fn_unit[other]) >= 0.9998
                        {
                            dsu.union(base, other);
                        }
                    }
                }
            }
            i = j;
        }
        for ti in 0..n_tris {
            let r = dsu.find(ti);
            patch_root[ti] = r;
            patch_area[r] += tri_area[ti];
        }
    }

    // 5. Parallel per-corner weighted normal calculation
    let corner_normals: Vec<([f32; 3], [i32; 3])> = (0..n_tris)
        .into_par_iter()
        .flat_map_iter(|ti| {
            let tri = mesh.indices[ti];
            let fn0 = fn_unit[ti];
            let fn0_valid = fn0.length_squared() >= 1e-12;
            let mut out = [([0.0f32; 3], [0i32; 3]); 3];
            for ci in 0..3 {
                let w = vert_to_w[tri[ci] as usize] as usize;
                let inc = &w_tris[w_offsets[w] as usize..w_offsets[w + 1] as usize];
                let mut sum = DVec3::ZERO;
                if fn0_valid {
                    let mut max_pa = 0.0f64;
                    if area_weighted {
                        for &ti2_u32 in inc {
                            let ti2 = ti2_u32 as usize;
                            let fn2 = fn_unit[ti2];
                            if fn2.length_squared() >= 1e-12
                                && fn0.dot(fn2) >= cos_thresh - 1e-5
                            {
                                max_pa = max_pa.max(patch_area[patch_root[ti2]]);
                            }
                        }
                    }
                    let inv_max_pa = if max_pa > 1e-18 { 1.0 / max_pa } else { 0.0 };
                    for &ti2_u32 in inc {
                        let ti2 = ti2_u32 as usize;
                        let fn2 = fn_unit[ti2];
                        if fn2.length_squared() < 1e-12 {
                            continue;
                        }
                        if fn0.dot(fn2) >= cos_thresh - 1e-5 {
                            if area_weighted {
                                let rel =
                                    (patch_area[patch_root[ti2]] * inv_max_pa).clamp(0.0, 1.0);
                                let wt = tri_area[ti2] * rel * rel * rel;
                                sum += fn2 * wt;
                            } else {
                                sum += fn2;
                            }
                        }
                    }
                }
                let n = if sum.length_squared() < 1e-24 {
                    if !fn0_valid {
                        DVec3::Y
                    } else {
                        fn0
                    }
                } else {
                    sum.normalize()
                };
                let qn = [
                    (n.x * 1e4).round() as i32,
                    (n.y * 1e4).round() as i32,
                    (n.z * 1e4).round() as i32,
                ];
                out[ci] = ([n.x as f32, n.y as f32, n.z as f32], qn);
            }
            out.into_iter()
        })
        .collect();

    // 6. Fast direct emit for unsplit vertices + fallback map only for creased/split vertices
    let n_orig = mesh.positions.len();
    let has_tangents = mesh.tangents.len() == n_orig;
    let has_joints = mesh.joints.len() == n_orig;
    let has_weights = mesh.weights.len() == n_orig;
    let has_colors = mesh.colors.len() == n_orig;

    let mut positions = Vec::with_capacity(n_orig);
    let mut normals = Vec::with_capacity(n_orig);
    let mut uvs = Vec::with_capacity(n_orig);
    let mut uvs1 = if mesh.uvs1.is_empty() {
        Vec::new()
    } else {
        Vec::with_capacity(n_orig)
    };
    let mut tangents = if has_tangents {
        Vec::with_capacity(n_orig)
    } else {
        Vec::new()
    };
    let mut joints = if has_joints {
        Vec::with_capacity(n_orig)
    } else {
        Vec::new()
    };
    let mut weights = if has_weights {
        Vec::with_capacity(n_orig)
    } else {
        Vec::new()
    };
    let mut colors = if has_colors {
        Vec::with_capacity(n_orig)
    } else {
        Vec::new()
    };
    let mut indices = Vec::with_capacity(n_tris);

    let mut first_out_idx = vec![u32::MAX; n_orig];
    let mut first_qn = vec![[0i32; 3]; n_orig];
    let mut split_cache: HashMap<(u32, [i32; 3]), u32> = HashMap::new();

    for (ti, tri) in mesh.indices.iter().enumerate() {
        let mut new_tri = [0u32; 3];
        let base_c = ti * 3;
        for (ci, &vi) in tri.iter().enumerate() {
            let viu = vi as usize;
            let (nf, qn) = corner_normals[base_c + ci];
            let first = first_out_idx[viu];
            let new_vi = if first != u32::MAX && first_qn[viu] == qn {
                first
            } else if first == u32::MAX {
                let idx = positions.len() as u32;
                positions.push(mesh.positions[viu]);
                normals.push(nf);
                uvs.push(mesh.uvs.get(viu).copied().unwrap_or([0.0, 0.0]));
                if !mesh.uvs1.is_empty() {
                    uvs1.push(mesh.uvs1[viu]);
                }
                if has_tangents {
                    tangents.push(mesh.tangents[viu]);
                }
                if has_joints {
                    joints.push(mesh.joints[viu]);
                }
                if has_weights {
                    weights.push(mesh.weights[viu]);
                }
                if has_colors {
                    colors.push(mesh.colors[viu]);
                }
                first_out_idx[viu] = idx;
                first_qn[viu] = qn;
                idx
            } else if let Some(&existing) = split_cache.get(&(vi, qn)) {
                existing
            } else {
                let idx = positions.len() as u32;
                positions.push(mesh.positions[viu]);
                normals.push(nf);
                uvs.push(mesh.uvs.get(viu).copied().unwrap_or([0.0, 0.0]));
                if !mesh.uvs1.is_empty() {
                    uvs1.push(mesh.uvs1[viu]);
                }
                if has_tangents {
                    tangents.push(mesh.tangents[viu]);
                }
                if has_joints {
                    joints.push(mesh.joints[viu]);
                }
                if has_weights {
                    weights.push(mesh.weights[viu]);
                }
                if has_colors {
                    colors.push(mesh.colors[viu]);
                }
                split_cache.insert((vi, qn), idx);
                idx
            };
            new_tri[ci] = new_vi;
        }
        indices.push(new_tri);
    }

    reorthogonalize_tangents_in_place(&mut tangents, &normals);

    let mat_slots = if mesh.mat_slots.len() == indices.len() {
        mesh.mat_slots.clone()
    } else {
        vec![0; indices.len()]
    };
    Ok(MeshData {
        uvs1,
        positions,
        indices,
        normals,
        uvs,
        mat_slots,
        closed: mesh.closed,
        tangents,
        joints,
        weights,
        colors,
    })
}

pub fn recompute_smooth_normals(mesh: &mut MeshData) {
    let n_pos = mesh.positions.len();
    if n_pos == 0 {
        return;
    }
    if !crate::bulk::smooth_normals(mesh, 1e5) {
        // A triangle points outside the mesh: do what can be done with the others.
        let mut accum = vec![DVec3::ZERO; n_pos];
        // Accumulate by quantized position so welded vertices across seams get smooth normals
        let mut by_qpos: HashMap<QuantPos, DVec3> = HashMap::new();
        for tri in &mesh.indices {
            if tri[0] as usize >= n_pos || tri[1] as usize >= n_pos || tri[2] as usize >= n_pos {
                continue;
            }
            let a = DVec3::from_array(mesh.positions[tri[0] as usize].map(|v| v as f64));
            let b = DVec3::from_array(mesh.positions[tri[1] as usize].map(|v| v as f64));
            let c = DVec3::from_array(mesh.positions[tri[2] as usize].map(|v| v as f64));
            let fnrm = (b - a).cross(c - a);
            for &idx in tri {
                let qp = quant_pos(mesh.positions[idx as usize]);
                *by_qpos.entry(qp).or_insert(DVec3::ZERO) += fnrm;
            }
        }
        for (i, p) in mesh.positions.iter().enumerate() {
            let qp = quant_pos(*p);
            let n = by_qpos
                .get(&qp)
                .copied()
                .unwrap_or(DVec3::Y)
                .normalize_or_zero();
            accum[i] = if n.length_squared() < 1e-12 {
                DVec3::Y
            } else {
                n
            };
        }
        mesh.normals = accum
            .into_iter()
            .map(|n| [n.x as f32, n.y as f32, n.z as f32])
            .collect();
    }
    reorthogonalize_tangents_in_place(&mut mesh.tangents, &mesh.normals);
}

pub fn apply_crease_normals(mesh: &MeshData, angle_deg: f64) -> RezeResult<MeshData> {
    let (mut out, source) = crease_normals_with_source(mesh, angle_deg)?;
    let n_orig = mesh.positions.len();
    if mesh.tangents.len() == n_orig {
        out.tangents = source.iter().map(|&s| mesh.tangents[s as usize]).collect();
        reorthogonalize_tangents_in_place(&mut out.tangents, &out.normals);
    }
    if mesh.joints.len() == n_orig && mesh.weights.len() == n_orig {
        out.joints = source.iter().map(|&s| mesh.joints[s as usize]).collect();
        out.weights = source.iter().map(|&s| mesh.weights[s as usize]).collect();
    }
    if mesh.colors.len() == n_orig {
        out.colors = source.iter().map(|&s| mesh.colors[s as usize]).collect();
    }
    Ok(out)
}

/// Crease normals, plus the input vertex each output vertex was made from.
pub(crate) fn crease_normals_with_source(
    mesh: &MeshData,
    angle_deg: f64,
) -> RezeResult<(MeshData, Vec<u32>)> {
    crate::bulk::crease_normals(mesh, angle_deg, 1e5)
}

pub fn apply_project_uv(mesh: &mut MeshData, mode: UvMode, scale: f64) -> RezeResult<()> {
    mesh.validate_uv1()?;
    if !scale.is_finite() || scale.abs() < 1e-9 {
        return Err(RezeError::invalid("UV scale must be finite and non-zero"));
    }
    // A tangent frame belongs to the previous UV0 layout. The GLB writer
    // trusts a supplied frame, so invalidate it before projecting or splitting
    // vertices. Textured meshes can then derive a frame from the new UVs.
    mesh.tangents.clear();
    let s = scale as f32;
    if matches!(mode, UvMode::Box | UvMode::BoxUpright) {
        apply_box_uv_per_face(mesh, s, matches!(mode, UvMode::BoxUpright));
        return Ok(());
    }
    if let Some(axis) = match mode {
        UvMode::RadialX => Some(0),
        UvMode::RadialY => Some(1),
        UvMode::RadialZ => Some(2),
        _ => None,
    } {
        apply_radial_uv(mesh, axis, s);
        return Ok(());
    }
    let mut out_uvs = Vec::with_capacity(mesh.positions.len());
    for p in &mesh.positions {
        let uv = match mode {
            UvMode::Planar | UvMode::Box | UvMode::BoxUpright => [p[0] * s, p[2] * s],
            UvMode::Cylindrical => {
                let th = (-p[2]).atan2(p[0]);
                let u = (th / std::f32::consts::TAU + 0.5) * s;
                let v = p[1] * s;
                [u, v]
            }
            UvMode::Spherical => {
                let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt().max(1e-6);
                let th = (-p[2]).atan2(p[0]);
                let phi = (p[1] / r).clamp(-1.0, 1.0).asin();
                let u = (th / std::f32::consts::TAU + 0.5) * s;
                let v = (phi / std::f32::consts::PI + 0.5) * s;
                [u, v]
            }
            UvMode::RadialX | UvMode::RadialY | UvMode::RadialZ => [0.0, 0.0],
        };
        out_uvs.push([
            if uv[0].is_finite() { uv[0] } else { 0.0 },
            if uv[1].is_finite() { uv[1] } else { 0.0 },
        ]);
    }
    mesh.uvs = out_uvs;
    Ok(())
}

/// Projects along `axis` onto a disk centred at UV (0.5, 0.5). The axis passes through the middle
/// of the part's bounds, which is its own axis for lathed and evenly arrayed round parts, wherever
/// the part sits.
fn apply_radial_uv(mesh: &mut MeshData, axis: usize, s: f32) {
    // Looking down the axis: the two sheet directions.
    let (a, b, flip) = match axis {
        0 => (2, 1, [-1.0, -1.0]),
        1 => (0, 2, [1.0, 1.0]),
        _ => (0, 1, [1.0, -1.0]),
    };
    let mid = |k: usize| {
        let (lo, hi) = mesh
            .positions
            .iter()
            .map(|p| p[k])
            .filter(|x| x.is_finite())
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), x| {
                (lo.min(x), hi.max(x))
            });
        if lo <= hi {
            0.5 * (lo + hi)
        } else {
            0.0
        }
    };
    let (ca, cb) = (mid(a), mid(b));
    let radius = mesh
        .positions
        .iter()
        .map(|p| (p[a] - ca).hypot(p[b] - cb))
        .filter(|r| r.is_finite())
        .fold(0.0f32, f32::max)
        .max(1e-6);
    let k = 0.5 * s / radius;
    let finite = |x: f32| if x.is_finite() { x } else { 0.5 };
    mesh.uvs = mesh
        .positions
        .iter()
        .map(|p| {
            [
                finite(0.5 + flip[0] * k * (p[a] - ca)),
                finite(0.5 + flip[1] * k * (p[b] - cb)),
            ]
        })
        .collect();
}

/// Box projection chosen per face from the triangle's real direction, not from vertex normals.
///
/// Vertex normals may still be placeholders when a builder calls this, and a smooth vertex shared
/// by two sides cannot hold both sides' coordinates. A vertex used by faces of different
/// directions is duplicated (same position, normal and skin data), so no face is left with a
/// texture squashed to a line.
fn apply_box_uv_per_face(mesh: &mut MeshData, s: f32, upright: bool) {
    let count = mesh.positions.len();
    let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
    // Upright: seen from outside, u runs right and v runs down (glTF), so pictures and brick are
    // upright and unmirrored on every wall. `side` is 0..6: +x -x +y -y +z -z. The plain box
    // mode keeps one side per axis, as it always has.
    let project = |p: [f32; 3], side: u8| {
        let [u, v] = match side {
            0 if !upright => [p[2], p[1]],
            2 if !upright => [p[0], p[2]],
            4 if !upright => [p[0], p[1]],
            0 => [-p[2], -p[1]],
            1 => [p[2], -p[1]],
            2 => [p[0], p[2]],
            3 => [p[0], -p[2]],
            4 => [p[0], -p[1]],
            _ => [-p[0], -p[1]],
        };
        [finite(u * s), finite(v * s)]
    };
    if mesh.uvs.len() != count {
        mesh.uvs = vec![[0.0, 0.0]; count];
    }
    let (has_normals, has_joints, has_weights) = (
        mesh.normals.len() == count,
        mesh.joints.len() == count,
        mesh.weights.len() == count,
    );
    let has_colors = count > 0 && mesh.colors.len() == count;
    // slots[v][axis] = output vertex for v when used by a face of that direction.
    let mut slots = vec![[u32::MAX; 6]; count];
    for ti in 0..mesh.indices.len() {
        let tri = mesh.indices[ti];
        if tri.iter().any(|&v| v as usize >= count) {
            continue;
        }
        let [a, b, c] = tri.map(|v| {
            DVec3::from_array(mesh.positions[v as usize].map(|x| x as f64))
        });
        let signed = (b - a).cross(c - a);
        let n = signed.abs();
        // The slack keeps exact 45 degree faces on one side regardless of rounding.
        let slack = 1e-6 * n.max_element();
        let axis: u8 = if n.x + slack >= n.y && n.x + slack >= n.z {
            0
        } else if n.y + slack >= n.z {
            1
        } else {
            2
        };
        let side = axis * 2 + u8::from(upright && signed[axis as usize] < 0.0);
        for (corner, &v) in tri.iter().enumerate() {
            let vi = v as usize;
            let mut out = slots[vi][side as usize];
            if out == u32::MAX {
                let uv = project(mesh.positions[vi], side);
                if slots[vi] == [u32::MAX; 6] {
                    out = v;
                    mesh.uvs[vi] = uv;
                } else {
                    out = mesh.positions.len() as u32;
                    let p = mesh.positions[vi];
                    mesh.positions.push(p);
                    mesh.uvs.push(uv);
                    if !mesh.uvs1.is_empty(){let uv1=mesh.uvs1[vi];mesh.uvs1.push(uv1);}
                    if has_normals {
                        let n = mesh.normals[vi];
                        mesh.normals.push(n);
                    }
                    if has_joints {
                        let j = mesh.joints[vi];
                        mesh.joints.push(j);
                    }
                    if has_weights {
                        let w = mesh.weights[vi];
                        mesh.weights.push(w);
                    }
                    if has_colors {
                        let c = mesh.colors[vi];
                        mesh.colors.push(c);
                    }
                }
                slots[vi][side as usize] = out;
            }
            mesh.indices[ti][corner] = out;
        }
    }
}

pub fn ensure_valid_normals_and_uvs(mesh: &mut MeshData) {
    if mesh.normals.len() != mesh.positions.len() {
        recompute_smooth_normals(mesh);
    } else {
        crate::bulk::unit_normals(mesh);
        reorthogonalize_tangents_in_place(&mut mesh.tangents, &mesh.normals);
    }
    if mesh.uvs.len() != mesh.positions.len() {
        mesh.uvs = mesh
            .positions
            .iter()
            .map(|p| [p[0], p[2]])
            .collect();
    }
}

#[cfg(test)]
mod bench_tests {
    use super::*;
    use crate::eval_geom_op;
    use reze_ops::GeomOp;

    #[test]
    fn weighted_normals_rejects_non_finite_positions_and_preserves_box_normals() {
        let bad = MeshData {
            positions: vec![[0.0, 0.0, 0.0], [f32::NAN, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            uvs: vec![[0.0, 0.0]; 3],
            indices: vec![[0, 1, 2]],
            mat_slots: vec![0],
            ..Default::default()
        };
        let err = apply_weighted_normals(&bad, 50.0, true).unwrap_err();
        assert!(err.message.contains("non-finite position"), "got: {}", err.message);

        let op = GeomOp::Box {
            w: 1.0.into(),
            h: 1.0.into(),
            d: 1.0.into(),
            segs: [4, 4, 4],
        };
        let (base, _) = eval_geom_op(&op, true).expect("box 4x4x4");
        let out = apply_weighted_normals(&base, 50.0, true).expect("weighted_normals");
        assert_eq!(out.indices.len(), base.indices.len());
        for n in &out.normals {
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!((len - 1.0).abs() < 1e-4, "non-unit normal {n:?}");
        }
    }

    #[test]
    fn weighted_normals_preserves_hard_edges_uv_seams_and_mirrored_parts() {
        use crate::ops::mirror_mesh;
        use reze_ops::Axis;

        // 1. Hard edges + UV seam on a 24-segment cylinder
        let (cyl, _) = eval_geom_op(
            &GeomOp::Cylinder {
                r: 0.4.into(),
                h: 1.0.into(),
                segs: 24,
            },
            true,
        )
        .expect("cylinder");
        let out = apply_weighted_normals(&cyl, 45.0, true).expect("weighted_normals cyl");
        assert_eq!(out.indices.len(), cyl.indices.len());
        assert_eq!(out.uvs.len(), out.positions.len());

        let mut cap_tris = 0usize;
        let mut side_tris = 0usize;
        for tri in &out.indices {
            let p0 = DVec3::from_array(out.positions[tri[0] as usize].map(|v| v as f64));
            let p1 = DVec3::from_array(out.positions[tri[1] as usize].map(|v| v as f64));
            let p2 = DVec3::from_array(out.positions[tri[2] as usize].map(|v| v as f64));
            let fnrm = (p1 - p0).cross(p2 - p0).normalize_or_zero();
            if fnrm.y.abs() > 0.99 {
                cap_tris += 1;
                for &vi in tri {
                    let n = out.normals[vi as usize];
                    assert!(
                        n[1].abs() > 0.999 && (n[1] as f64).signum() == fnrm.y.signum(),
                        "hard cap edge bled into side: n={n:?} fnrm={fnrm:?}"
                    );
                }
            } else if fnrm.y.abs() < 0.01 {
                side_tris += 1;
                for &vi in tri {
                    let p = out.positions[vi as usize];
                    let n = out.normals[vi as usize];
                    assert!(n[1].abs() < 1e-4, "side normal tilted by cap: n={n:?}");
                    let r_len = (p[0] * p[0] + p[2] * p[2]).sqrt();
                    if r_len > 1e-4 {
                        let dot = (n[0] * p[0] + n[2] * p[2]) / r_len;
                        assert!(dot > 0.99, "side normal not smooth radial: dot={dot} n={n:?}");
                    }
                }
            }
        }
        assert!(cap_tris > 0 && side_tris > 0);

        // Verify UV seam preserved (distinct U near 0 and 1 at same 3D pos) with smooth matching normals
        let mut seam_pairs = 0usize;
        for i in 0..out.positions.len() {
            if out.normals[i][1].abs() > 0.1 {
                continue;
            }
            for j in (i + 1)..out.positions.len() {
                if out.normals[j][1].abs() > 0.1 {
                    continue;
                }
                let dp = DVec3::from_array(out.positions[i].map(|v| v as f64))
                    - DVec3::from_array(out.positions[j].map(|v| v as f64));
                if dp.length_squared() < 1e-10 {
                    let du = (out.uvs[i][0] - out.uvs[j][0]).abs();
                    if du > 0.5 {
                        seam_pairs += 1;
                        let dn = DVec3::from_array(out.normals[i].map(|v| v as f64))
                            - DVec3::from_array(out.normals[j].map(|v| v as f64));
                        assert!(
                            dn.length() < 1e-4,
                            "UV seam split smooth side normal: {:?} vs {:?}",
                            out.normals[i],
                            out.normals[j]
                        );
                    }
                }
            }
        }
        assert!(seam_pairs >= 2, "expected UV seam vertex pairs on cylinder");

        // 2. Mirrored (det < 0) asymmetric part parity
        let (asym, _) = eval_geom_op(
            &GeomOp::Transform {
                inner: Box::new(GeomOp::Cylinder {
                    r: 0.35.into(),
                    h: 0.9.into(),
                    segs: 18,
                }),
                translation: [0.4.into(), 0.1.into(), (-0.2).into()],
                rotation: ["22 deg".into(), "31 deg".into(), "13 deg".into()],
                scale: [1.0, 1.0, 1.0],
            },
            true,
        )
        .expect("asym");
        let mirrored = mirror_mesh(&asym, Axis::X);
        let asym_out = apply_weighted_normals(&asym, 45.0, true).expect("asym normals");
        let mir_out = apply_weighted_normals(&mirrored, 45.0, true).expect("mir normals");

        assert_eq!(mir_out.indices.len(), asym_out.indices.len());
        assert!(
            (mir_out.signed_volume() - asym_out.signed_volume()).abs() < 1e-4,
            "mirrored volume mismatch: {} vs {}",
            mir_out.signed_volume(),
            asym_out.signed_volume()
        );
        for (ti, (ta, tm)) in asym_out.indices.iter().zip(mir_out.indices.iter()).enumerate() {
            // mirror_mesh swapped corners 1 and 2
            let pairs = [(ta[0], tm[0]), (ta[1], tm[2]), (ta[2], tm[1])];
            for (va, vm) in pairs {
                let na = asym_out.normals[va as usize];
                let nm = mir_out.normals[vm as usize];
                let expected = [-na[0], na[1], na[2]];
                let err = ((nm[0] - expected[0]).powi(2)
                    + (nm[1] - expected[1]).powi(2)
                    + (nm[2] - expected[2]).powi(2))
                .sqrt();
                assert!(
                    err < 1e-4,
                    "mirrored normal mismatch at tri {ti}: got {nm:?}, expected {expected:?}"
                );
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_weighted_normals_307k_tris() {
        let op = GeomOp::Box {
            w: 1.0.into(),
            h: 1.0.into(),
            d: 1.0.into(),
            segs: [160, 160, 160],
        };
        let (base, _) = eval_geom_op(&op, true).expect("box 307k");
        assert_eq!(base.indices.len(), 307_200);
        let mut times = Vec::new();
        let mut out_verts = 0usize;
        let mut n_sum = 0.0f64;
        for _ in 0..5 {
            let t0 = std::time::Instant::now();
            let out = apply_weighted_normals(&base, 50.0, true).expect("weighted_normals");
            times.push(t0.elapsed().as_secs_f64());
            out_verts = out.positions.len();
            n_sum = out.normals.iter().map(|n| (n[0] + n[1] + n[2]) as f64).sum();
        }
        times.sort_by(|a, b| a.total_cmp(b));
        println!(
            "WEIGHTED_NORMALS_307K 5r tris=307200 verts={out_verts} min={:.3}s med={:.3}s max={:.3}s n_sum={n_sum:.3}",
            times[0], times[2], times[4]
        );

        let mut base_tan = base.clone();
        base_tan.tangents = crate::uv_adapter::compute_lengyel_tangents(
            &base_tan.positions,
            &base_tan.normals,
            &base_tan.uvs,
            &base_tan.indices,
        );
        let mut tan_times = Vec::new();
        for _ in 0..5 {
            let t0 = std::time::Instant::now();
            let out = apply_weighted_normals(&base_tan, 50.0, true).expect("weighted_normals tan");
            tan_times.push(t0.elapsed().as_secs_f64());
            assert_eq!(out.tangents.len(), out.positions.len());
        }
        tan_times.sort_by(|a, b| a.total_cmp(b));
        println!(
            "WEIGHTED_NORMALS_307K_TAN 5r tris=307200 min={:.3}s med={:.3}s max={:.3}s overhead_pct={:.2}%",
            tan_times[0],
            tan_times[2],
            tan_times[4],
            (tan_times[2] - times[2]) / times[2].max(1e-9) * 100.0
        );
    }

    fn assert_strict_corner_tangent_orthogonality(mesh: &MeshData, label: &str) {
        assert_eq!(
            mesh.tangents.len(),
            mesh.positions.len(),
            "{label}: tangents len {} != positions len {}",
            mesh.tangents.len(),
            mesh.positions.len()
        );
        assert_eq!(mesh.normals.len(), mesh.positions.len());
        let mut corners_checked = 0usize;
        for (ti, tri) in mesh.indices.iter().enumerate() {
            for &vi in tri {
                let n = mesh.normals[vi as usize];
                let t = mesh.tangents[vi as usize];
                assert!(
                    n.iter().all(|v| v.is_finite()) && t.iter().all(|v| v.is_finite()),
                    "{label}: non-finite N/T at tri {ti} vert {vi}: n={n:?} t={t:?}"
                );
                let dot = n[0] * t[0] + n[1] * t[1] + n[2] * t[2];
                let t_len = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
                assert!(
                    dot.abs() < 1e-6,
                    "{label}: N/T non-orthogonal at tri {ti} vert {vi}: |dot|={} (n={n:?}, t={t:?})",
                    dot.abs()
                );
                assert!(
                    (t_len - 1.0).abs() < 1e-6,
                    "{label}: non-unit tangent at tri {ti} vert {vi}: |T|={t_len} (t={t:?})"
                );
                assert!(
                    t[3].abs() == 1.0,
                    "{label}: invalid tangent handedness at tri {ti} vert {vi}: T.w={}",
                    t[3]
                );
                corners_checked += 1;
            }
        }
        assert!(corners_checked > 0, "{label}: expected non-empty corners");
    }

    #[test]
    fn weighted_normals_reorthogonalizes_tangents_on_beveled_tread_and_degenerate_swings() {
        // Build a beveled ribbed tread block with flat face normals + Lengyel UV tangents,
        // where apply_weighted_normals swings chamfer corner normals toward dominant flat faces.
        let mut ribs = Vec::new();
        for i in 0..6 {
            let z = (i as f64 - 2.5) * 0.14;
            ribs.push(GeomOp::Transform {
                inner: Box::new(GeomOp::Bevel {
                    inner: Box::new(GeomOp::Box {
                        w: 0.55.into(),
                        h: 0.08.into(),
                        d: 0.09.into(),
                        segs: [4, 2, 2],
                    }),
                    width: 0.014.into(),
                    segments: 2,
                    angle_threshold_deg: 35.0,
                }),
                translation: [0.0.into(), 0.0.into(), z.into()],
                rotation: ["0 deg".into(), "7 deg".into(), "0 deg".into()],
                scale: [1.0, 1.0, 1.0],
            });
        }
        let (unwrapped, _) = eval_geom_op(
            &GeomOp::UnwrapUv {
                inner: Box::new(GeomOp::Merge { ops: ribs }),
                angle_threshold_deg: 42.0,
                tex_size: 1024,
                padding_px: 4,
                hidden: false,
                marked: false,
            },
            false,
        )
        .expect("tread unwrap");

        // Force per-face flat normals + orthogonal Lengyel tangents prior to weighted normals
        // (simulating authored/baked tread geometry with face-aligned tangent basis).
        let mut flat = MeshData {
            closed: false,
            mat_slots: vec![0; unwrapped.indices.len()],
            ..Default::default()
        };
        for (ti, tri) in unwrapped.indices.iter().enumerate() {
            let p0 = unwrapped.positions[tri[0] as usize];
            let p1 = unwrapped.positions[tri[1] as usize];
            let p2 = unwrapped.positions[tri[2] as usize];
            let a = DVec3::from_array(p0.map(f64::from));
            let b = DVec3::from_array(p1.map(f64::from));
            let c = DVec3::from_array(p2.map(f64::from));
            let fnrm = (b - a).cross(c - a).normalize_or_zero();
            let nf = if fnrm.length_squared() < 1e-12 {
                [0.0, 1.0, 0.0]
            } else {
                [fnrm.x as f32, fnrm.y as f32, fnrm.z as f32]
            };
            let base = flat.positions.len() as u32;
            for &vi in tri {
                flat.positions.push(unwrapped.positions[vi as usize]);
                flat.normals.push(nf);
                let mut uv = unwrapped.uvs[vi as usize];
                if ti % 2 == 1 {
                    uv[0] = 1.0 - uv[0]; // Exercise both +1.0 and -1.0 tangent handedness
                }
                flat.uvs.push(uv);
            }
            flat.indices.push([base, base + 1, base + 2]);
        }
        flat.tangents = crate::uv_adapter::compute_lengyel_tangents(
            &flat.positions,
            &flat.normals,
            &flat.uvs,
            &flat.indices,
        );
        assert!(flat.tangents.iter().any(|t| t[3] == 1.0));
        assert!(flat.tangents.iter().any(|t| t[3] == -1.0));

        let out = apply_weighted_normals(&flat, 65.0, true).expect("weighted_normals tread");
        assert_strict_corner_tangent_orthogonality(&out, "weighted_normals_tread");
        assert!(out.tangents.iter().any(|t| t[3] == 1.0));
        assert!(out.tangents.iter().any(|t| t[3] == -1.0));

        // Degenerate 90-degree swing where old tangent equals new dominant normal, plus invalid tw=0.
        // Large dominant top face (+Y) joined with tiny side chamfer (+X) whose initial tangent is +Y!
        let deg = MeshData {
            positions: vec![
                [0.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
                [0.0, 0.0, 10.0],
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.01],
                [0.005, -0.01, 0.0],
            ],
            normals: vec![
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.8944272, 0.4472136, 0.0],
                [0.8944272, 0.4472136, 0.0],
                [0.8944272, 0.4472136, 0.0],
            ],
            uvs: vec![[0.0, 0.0]; 6],
            tangents: vec![
                [1.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, -1.0],
                [0.0, 0.0, 0.0, 0.0], // zero tangent + zero tw fallback
                [0.0, 1.0, 0.0, -1.0], // parallel to dominant +Y weighted normal!
                [0.0, 1.0, 0.0, 0.0],  // parallel + invalid tw=0 -> +1.0
                [0.0, 1.0, 0.0, 1.0],
            ],
            indices: vec![[0, 2, 1], [3, 4, 5]],
            mat_slots: vec![0, 0],
            closed: false,
            ..Default::default()
        };
        let deg_out = apply_weighted_normals(&deg, 80.0, true).expect("degenerate swing");
        assert_strict_corner_tangent_orthogonality(&deg_out, "degenerate_90deg_swing");
        // Corner [3] had tw = -1.0 and parallel tangent [0,1,0]; tw=-1.0 must be preserved
        let v3 = deg_out.indices[1][0] as usize;
        assert_eq!(deg_out.tangents[v3][3], -1.0);
        // Corner [4] had tw = 0.0 -> must default to +1.0
        let v4 = deg_out.indices[1][1] as usize;
        assert_eq!(deg_out.tangents[v4][3], 1.0);
    }

    #[test]
    fn sibling_normal_updaters_reorthogonalize_tangents() {
        let (mut cyl, _) = eval_geom_op(
            &GeomOp::UnwrapUv {
                inner: Box::new(GeomOp::Cylinder {
                    r: 0.35.into(),
                    h: 0.8.into(),
                    segs: 20,
                }),
                angle_threshold_deg: 45.0,
                tex_size: 512,
                padding_px: 2,
                hidden: false,
                marked: false,
            },
            true,
        )
        .expect("unwrap cyl");
        assert_eq!(cyl.tangents.len(), cyl.positions.len());

        // 1. recompute_smooth_normals blends cap & side normals across shared positions, swinging N
        let mut smooth = cyl.clone();
        recompute_smooth_normals(&mut smooth);
        assert_strict_corner_tangent_orthogonality(&smooth, "recompute_smooth_normals");

        // 2. apply_crease_normals preserves and reorthogonalizes tangents across creased corners
        let creased = apply_crease_normals(&smooth, 45.0).expect("apply_crease_normals");
        assert_strict_corner_tangent_orthogonality(&creased, "apply_crease_normals");

        // 3. ensure_valid_normals_and_uvs reorthogonalizes skewed tangents after unit_normals
        cyl.tangents[0] = [cyl.normals[0][0], cyl.normals[0][1], cyl.normals[0][2], -1.0];
        ensure_valid_normals_and_uvs(&mut cyl);
        assert_strict_corner_tangent_orthogonality(&cyl, "ensure_valid_normals_and_uvs");
        assert_eq!(cyl.tangents[0][3], -1.0);
    }
}
