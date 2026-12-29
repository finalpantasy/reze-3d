//! Exact helical profile sweep kernel producing watertight manifold cylindrical-end barrels.
//!
//! Coordinates follow REZE canonical right-handed `+Y`-up convention:
//! `x = r * cos(theta)`, `y = axial`, `z = -r * sin(theta)`.

use std::collections::HashMap;
use std::f64::consts::TAU;

use reze_types::MeshData;

use crate::standards::{ThreadFit, ThreadSpec};
use crate::{ThreadError, ThreadResult};

/// Parameters controlling a helical thread barrel spanning `[y_start_mm, y_end_mm]`.
#[derive(Debug, Clone, Copy)]
pub struct BarrelConfig {
    pub y_start_mm: f64,
    pub y_end_mm: f64,
    pub sides: usize,
    pub fit: ThreadFit,
    /// `false` for external bolt/rod (`+r` outward), `true` for internal tapped bore (`-r` inward).
    pub internal: bool,
    /// Length of the smoothstep lead-in / lead-out runout fade at each end (in pitches).
    pub runout_pitches: f64,
    /// Finite axial phase offset in pitches, wrapped modulo one pitch (e.g. `0.0` so bolt
    /// and nut align coaxially). Very large values retain only their represented `f64` precision.
    pub phase_offset_pitches: f64,
}

/// Closed-boundary helical barrel plus its bottom/top circular ring vertex indices.
pub struct HelixBarrel {
    pub positions: Vec<[f64; 3]>,
    pub uvs: Vec<[f64; 2]>,
    pub indices: Vec<[u32; 3]>,
    /// Vertex indices of the exact bottom circular boundary loop (`y = y_start_mm`), ordered by `k`.
    pub bottom_ring: Vec<u32>,
    /// Vertex indices of the exact top circular boundary loop (`y = y_end_mm`), ordered by `k`.
    pub top_ring: Vec<u32>,
    /// Radius (meters) of both end rings (`r_inner` for external, `r_outer` for internal).
    pub end_radius_m: f64,
}

pub(crate) struct HelixBarrelWithCols {
    pub barrel: HelixBarrel,
    /// Ordered interior vertex indices (ascending Y) for each column `k`.
    pub cols: Vec<Vec<u32>>,
}

/// Watertightness and orientation summary of a `MeshData`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshTopologyReport {
    pub open_edges: usize,
    pub non_manifold_edges: usize,
    pub degenerate_triangles: usize,
    pub signed_volume_m3: f64,
}

#[inline]
fn smoothstep01(t: f64) -> f64 {
    let c = t.clamp(0.0, 1.0);
    c * c * (3.0 - 2.0 * c)
}

/// Build an exact helical profile-aligned barrel with smooth lead-in/lead-out runouts.
///
/// Across the angular seam `k = sides - 1 -> 0`, every helical row shifts by `dir * starts * 8`
/// profile stations so ridges wrap continuously with zero seam step and zero open edges.
pub fn build_helical_barrel(spec: &ThreadSpec, cfg: BarrelConfig) -> ThreadResult<HelixBarrel> {
    Ok(build_helical_barrel_inner(spec, cfg, false)?.barrel)
}

pub(crate) fn build_helical_barrel_inner(
    spec: &ThreadSpec,
    cfg: BarrelConfig,
    half_cut: bool,
) -> ThreadResult<HelixBarrelWithCols> {
    let len_mm = cfg.y_end_mm - cfg.y_start_mm;
    if !len_mm.is_finite() || len_mm <= 0.0 {
        return Err(ThreadError::InvalidParam("thread length must be positive and finite".into()));
    }
    if cfg.sides < 12 || cfg.sides > 256 {
        return Err(ThreadError::InvalidParam(format!(
            "sides must be in 12..=256, got {}",
            cfg.sides
        )));
    }
    // The bounded station scan covers one canonical phase period. Holding an
    // arbitrary raw offset here can leave every column empty (a smooth barrel).
    let raw_phase = cfg.phase_offset_pitches;
    if !raw_phase.is_finite() {
        return Err(ThreadError::InvalidParam("phase offset must be finite".into()));
    }
    let phase = if raw_phase == 0.0 {
        0.0
    } else if raw_phase > 0.0 && raw_phase < 1.0 {
        raw_phase
    } else {
        let r = raw_phase.rem_euclid(1.0);
        // Negative tiny values may round the Euclidean remainder to 1.0;
        // it represents the same periodic seam as +0.0.
        if r == 0.0 || r == 1.0 { 0.0 } else { r }
    };
    let sides = cfg.sides;
    let p = spec.pitch_mm;
    let profile = spec.profile(cfg.fit);
    let stations = profile.stations();
    let m = stations.len(); // 8 stations per pitch
    let dir: i32 = if spec.left_hand { -1 } else { 1 };
    let shift: i32 = dir * (spec.starts as i32) * (m as i32);

    // Base radius at runout ends: external fades down to root; internal fades out to major root.
    let base_r_mm = if cfg.internal {
        profile.r_outer_mm
    } else {
        profile.r_inner_mm
    };
    let end_radius_m = base_r_mm * 1e-3;

    // Fade length never exceeds 45% of barrel so short nuts still carry full thread depth mid-bore.
    let runout_mm = (cfg.runout_pitches.max(0.0) * p).min(0.45 * len_mm);
    let fade_at = |y_mm: f64| -> f64 {
        if runout_mm <= 1e-9 {
            1.0
        } else {
            smoothstep01((y_mm - cfg.y_start_mm) / runout_mm)
                * smoothstep01((cfg.y_end_mm - y_mm) / runout_mm)
        }
    };

    // Axial coordinate of helical node (j, k) before clamping to barrel interior.
    let y_of = |j: i32, k: usize| -> f64 {
        let turn = j.div_euclid(m as i32) as f64;
        let s_idx = j.rem_euclid(m as i32) as usize;
        let u = stations[s_idx].0;
        let frac_k = (k as f64) / (sides as f64);
        cfg.y_start_mm + (turn + u + phase + (dir as f64) * (spec.starts as f64) * frac_k) * p
    };

    // Minimum gap from end rings to avoid near-zero sliver triangles along bottom/top zipper.
    let eps_y = (0.015 * p).min(0.02 * len_mm);

    let mut positions: Vec<[f64; 3]> = Vec::new();
    let mut uvs: Vec<[f64; 2]> = Vec::new();
    let mut push_vert = |r_mm: f64, y_mm: f64, k: usize| -> u32 {
        let theta = TAU * (k as f64) / (sides as f64);
        let r = r_mm * 1e-3;
        let y = y_mm * 1e-3;
        let idx = positions.len() as u32;
        positions.push([r * theta.cos(), y, -r * theta.sin()]);
        uvs.push([
            (k as f64) / (sides as f64) * (spec.major_nom_mm * 0.00314159265),
            (y_mm - cfg.y_start_mm) * 1e-3,
        ]);
        idx
    };

    let col_count = if half_cut { sides / 2 + 1 } else { sides };
    if half_cut && sides % 2 != 0 {
        return Err(ThreadError::InvalidParam("half cutaway requires even sides".into()));
    }
    let mut bottom_ring = Vec::with_capacity(col_count);
    let mut top_ring = Vec::with_capacity(col_count);
    for k in 0..col_count {
        bottom_ring.push(push_vert(base_r_mm, cfg.y_start_mm, k));
    }
    for k in 0..col_count {
        top_ring.push(push_vert(base_r_mm, cfg.y_end_mm, k));
    }

    // Build strictly increasing interior vertex list (j, vert_idx) for every column k.
    let j_scan_lo = -((spec.starts as i32) + 3) * (m as i32);
    let j_scan_hi = ((len_mm / p).ceil() as i32 + (spec.starts as i32) + 3) * (m as i32);
    let mut cols: Vec<(i32, Vec<u32>)> = Vec::with_capacity(col_count); // (first j, vert indices)

    for k in 0..col_count {
        let mut first_j = i32::MAX;
        let mut verts = Vec::new();
        for j in j_scan_lo..=j_scan_hi {
            let y_mm = y_of(j, k);
            if y_mm > cfg.y_start_mm + eps_y && y_mm < cfg.y_end_mm - eps_y {
                if first_j == i32::MAX {
                    first_j = j;
                }
                let s_idx = j.rem_euclid(m as i32) as usize;
                let r_prof = stations[s_idx].1;
                let f = fade_at(y_mm);
                let r_mm = base_r_mm + f * (r_prof - base_r_mm);
                verts.push(push_vert(r_mm, y_mm, k));
            }
        }
        cols.push((first_j, verts));
    }

    let mut indices: Vec<[u32; 3]> = Vec::new();
    let emit_tri = |indices: &mut Vec<[u32; 3]>, a: u32, b: u32, c: u32| {
        if a == b || b == c || c == a {
            return;
        }
        if cfg.internal {
            indices.push([a, c, b]);
        } else {
            indices.push([a, b, c]);
        }
    };

    // Stitch every strip between column k and column k_next = (k + 1) % sides.
    // Along seam k = sides - 1 -> 0, helical node j in column (sides - 1) matches j - shift in column 0.
    // Verify: y_of(j, sides) = y_of(j, 0) + dir*starts*P = y_of(j + shift, 0).
    // So node (j, sides - 1) aligns with node (j + shift, 0) -> offset_in_next = +shift on seam, 0 otherwise!
    let strip_count = if half_cut { sides / 2 } else { sides };
    for k in 0..strip_count {
        let k_next = if half_cut { k + 1 } else { (k + 1) % sides };
        let seam_shift = if !half_cut && k + 1 == sides { shift } else { 0 };
        let (j0_l, ref vl) = cols[k];
        let (j0_r, ref vr) = cols[k_next];

        let left_v = |j: i32| -> Option<u32> {
            if vl.is_empty() {
                return None;
            }
            let off = j - j0_l;
            if off >= 0 && (off as usize) < vl.len() {
                Some(vl[off as usize])
            } else {
                None
            }
        };
        let right_v = |j_mapped: i32| -> Option<u32> {
            if vr.is_empty() {
                return None;
            }
            let off = j_mapped - j0_r;
            if off >= 0 && (off as usize) < vr.len() {
                Some(vr[off as usize])
            } else {
                None
            }
        };

        // Map all interior nodes into unified left-column index j_u.
        let l_lo = if vl.is_empty() { 0 } else { j0_l };
        let l_hi = if vl.is_empty() { -1 } else { j0_l + vl.len() as i32 - 1 };
        let r_lo = if vr.is_empty() { 0 } else { j0_r - seam_shift };
        let r_hi = if vr.is_empty() { -1 } else { j0_r - seam_shift + vr.len() as i32 - 1 };

        // Overlap interval where both columns hold matched helical nodes.
        let ov_lo = l_lo.max(r_lo);
        let ov_hi = l_hi.min(r_hi);

        let bl = bottom_ring[k];
        let br = bottom_ring[k_next];
        let tl = top_ring[k];
        let tr = top_ring[k_next];

        if ov_lo > ov_hi {
            // Degenerate very-short barrel fallback: direct quad between bottom and top rings.
            let mut prev_l = bl;
            let mut prev_r = br;
            if !vl.is_empty() {
                for &v in vl {
                    emit_tri(&mut indices, prev_l, prev_r, v);
                    prev_l = v;
                }
            }
            if !vr.is_empty() {
                for &v in vr {
                    emit_tri(&mut indices, prev_l, prev_r, v);
                    prev_r = v;
                }
            }
            emit_tri(&mut indices, prev_l, prev_r, tr);
            emit_tri(&mut indices, prev_l, tr, tl);
            continue;
        }

        // Bottom zipper: connect bl, br up to (left(ov_lo), right(ov_lo + seam_shift)).
        let mut cur_l = bl;
        let mut cur_r = br;
        for j in l_lo..ov_lo {
            let nl = left_v(j).unwrap();
            emit_tri(&mut indices, cur_l, cur_r, nl);
            cur_l = nl;
        }
        for j in r_lo..ov_lo {
            let nr = right_v(j + seam_shift).unwrap();
            emit_tri(&mut indices, cur_l, cur_r, nr);
            cur_r = nr;
        }
        let first_l = left_v(ov_lo).unwrap();
        let first_r = right_v(ov_lo + seam_shift).unwrap();
        emit_tri(&mut indices, cur_l, cur_r, first_l);
        emit_tri(&mut indices, cur_r, first_r, first_l);

        // Matched helical body quads (exact constant-phase alignment!).
        for j in ov_lo..ov_hi {
            let a = left_v(j).unwrap();
            let b = right_v(j + seam_shift).unwrap();
            let c = right_v(j + 1 + seam_shift).unwrap();
            let d = left_v(j + 1).unwrap();
            emit_tri(&mut indices, a, b, c);
            emit_tri(&mut indices, a, c, d);
        }

        // Top zipper: connect (left(ov_hi), right(ov_hi + seam_shift)) up to (tl, tr).
        let mut cur_l = left_v(ov_hi).unwrap();
        let mut cur_r = right_v(ov_hi + seam_shift).unwrap();
        for j in (ov_hi + 1)..=l_hi {
            let nl = left_v(j).unwrap();
            emit_tri(&mut indices, cur_l, cur_r, nl);
            cur_l = nl;
        }
        for j in (ov_hi + 1)..=r_hi {
            let nr = right_v(j + seam_shift).unwrap();
            emit_tri(&mut indices, cur_l, cur_r, nr);
            cur_r = nr;
        }
        emit_tri(&mut indices, cur_l, cur_r, tr);
        emit_tri(&mut indices, cur_l, tr, tl);
    }

    let col_verts = cols.into_iter().map(|(_, v)| v).collect();
    Ok(HelixBarrelWithCols {
        barrel: HelixBarrel {
            positions,
            uvs,
            indices,
            bottom_ring,
            top_ring,
            end_radius_m,
        },
        cols: col_verts,
    })
}

/// Compute crease-split vertex normals (`26 deg` threshold) and convert to `f32` `MeshData`.
///
/// Splits shading normals across sharp edges (`> 26 deg`) so hex flats, chamfers, thread flanks,
/// and cutaway cross-sections shade razor-flat while curved walls (`sides >= 18`, `<= 20 deg`
/// per step) stay smooth. Pre-split topology must be closed and manifold.
pub(crate) fn finalize_mesh(
    positions_f64: &[[f64; 3]],
    uvs_f64: &[[f64; 2]],
    indices: Vec<[u32; 3]>,
    closed: bool,
) -> MeshData {
    let cos_crease = 26.0f64.to_radians().cos();
    let n_tri = indices.len();
    let mut face_n = Vec::with_capacity(n_tri);
    let mut face_w = Vec::with_capacity(n_tri);
    let mut incident: Vec<Vec<usize>> = vec![Vec::new(); positions_f64.len()];

    for (ti, &[i0, i1, i2]) in indices.iter().enumerate() {
        let a = positions_f64[i0 as usize];
        let b = positions_f64[i1 as usize];
        let c = positions_f64[i2 as usize];
        let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let cr = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let len = (cr[0] * cr[0] + cr[1] * cr[1] + cr[2] * cr[2]).sqrt();
        let nrm = if len > 1e-18 {
            [cr[0] / len, cr[1] / len, cr[2] / len]
        } else {
            [0.0, 1.0, 0.0]
        };
        face_n.push(nrm);
        face_w.push(len);
        for vi in [i0 as usize, i1 as usize, i2 as usize] {
            incident[vi].push(ti);
        }
    }

    // Group coincident corner normals only where face normals stay within the crease angle.
    let mut positions = Vec::with_capacity(n_tri * 3);
    let mut normals = Vec::with_capacity(n_tri * 3);
    let mut uvs = Vec::with_capacity(n_tri * 3);
    let mut out_indices = Vec::with_capacity(n_tri);
    // Cache emitted (orig_vert, quantized_normal) -> new vertex index to keep vertex count compact.
    let mut cache: HashMap<(u32, [i32; 3]), u32> = HashMap::with_capacity(positions_f64.len() * 2);

    for (ti, &[i0, i1, i2]) in indices.iter().enumerate() {
        let fn_t = face_n[ti];
        let mut out_tri = [0u32; 3];
        for (c, &vi) in [i0, i1, i2].iter().enumerate() {
            let mut acc = [0.0f64; 3];
            for &oi in &incident[vi as usize] {
                let fn_o = face_n[oi];
                let d = fn_t[0] * fn_o[0] + fn_t[1] * fn_o[1] + fn_t[2] * fn_o[2];
                if d >= cos_crease {
                    let w = face_w[oi];
                    acc[0] += fn_o[0] * w;
                    acc[1] += fn_o[1] * w;
                    acc[2] += fn_o[2] * w;
                }
            }
            let l = (acc[0] * acc[0] + acc[1] * acc[1] + acc[2] * acc[2]).sqrt();
            let n = if l > 1e-18 {
                [(acc[0] / l) as f32, (acc[1] / l) as f32, (acc[2] / l) as f32]
            } else {
                [fn_t[0] as f32, fn_t[1] as f32, fn_t[2] as f32]
            };
            let qn = [
                (n[0] * 10_000.0).round() as i32,
                (n[1] * 10_000.0).round() as i32,
                (n[2] * 10_000.0).round() as i32,
            ];
            let new_idx = *cache.entry((vi, qn)).or_insert_with(|| {
                let id = positions.len() as u32;
                let p = positions_f64[vi as usize];
                let uv = uvs_f64[vi as usize];
                positions.push([p[0] as f32, p[1] as f32, p[2] as f32]);
                normals.push(n);
                uvs.push([uv[0] as f32, uv[1] as f32]);
                id
            });
            out_tri[c] = new_idx;
        }
        out_indices.push(out_tri);
    }

    let mat_slots = vec![0u16; out_indices.len()];
    MeshData {
        positions,
        indices: out_indices,
        normals,
        uvs,
        mat_slots,
        closed,
        ..Default::default()
    }
}

/// Verify manifold watertightness by 1-micron quantized position (handles crease-split normals)
/// and return signed volume.
pub fn verify_mesh_watertight(md: &MeshData) -> MeshTopologyReport {
    let q = |p: [f32; 3]| -> [i64; 3] {
        [
            (p[0] as f64 * 1_000_000.0).round() as i64,
            (p[1] as f64 * 1_000_000.0).round() as i64,
            (p[2] as f64 * 1_000_000.0).round() as i64,
        ]
    };
    let mut dir_edges: HashMap<([i64; 3], [i64; 3]), usize> = HashMap::new();
    let mut undir_edges: HashMap<([i64; 3], [i64; 3]), usize> = HashMap::new();
    let mut deg = 0usize;
    for &[a, b, c] in &md.indices {
        let pa = md.positions[a as usize];
        let pb = md.positions[b as usize];
        let pc = md.positions[c as usize];
        let e1 = [pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]];
        let e2 = [pc[0] - pa[0], pc[1] - pa[1], pc[2] - pa[2]];
        let cx = e1[1] * e2[2] - e1[2] * e2[1];
        let cy = e1[2] * e2[0] - e1[0] * e2[2];
        let cz = e1[0] * e2[1] - e1[1] * e2[0];
        if cx * cx + cy * cy + cz * cz <= 1e-24 {
            deg += 1;
        }
        let qa = q(pa);
        let qb = q(pb);
        let qc = q(pc);
        for (u, v) in [(qa, qb), (qb, qc), (qc, qa)] {
            *dir_edges.entry((u, v)).or_insert(0) += 1;
            let key = if u < v { (u, v) } else { (v, u) };
            *undir_edges.entry(key).or_insert(0) += 1;
        }
    }
    let open_edges = undir_edges.values().filter(|&&c| c == 1).count();
    let mut non_manifold_edges = undir_edges.values().filter(|&&c| c > 2).count();
    non_manifold_edges += dir_edges
        .iter()
        .filter(|&(&(u, v), &c)| c != 1 || dir_edges.get(&(v, u)).copied().unwrap_or(0) != 1)
        .count();
    MeshTopologyReport {
        open_edges,
        non_manifold_edges,
        degenerate_triangles: deg,
        signed_volume_m3: md.signed_volume(),
    }
}
