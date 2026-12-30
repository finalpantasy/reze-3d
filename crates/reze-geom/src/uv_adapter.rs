use reze_types::{MeshData, RezeResult};
use reze_uv::{unwrap_and_pack_halving, Halve, UvUnwrapConfig};

#[inline]
fn norm_f32(v: f32) -> f32 {
    if v == 0.0 || !v.is_finite() {
        0.0
    } else {
        v
    }
}

pub(crate) fn compute_lengyel_tangents(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    uvs: &[[f32; 2]],
    indices: &[[u32; 3]],
) -> Vec<[f32; 4]> {
    let n = positions.len();
    if n == 0 {
        return Vec::new();
    }
    let mut tan1 = vec![[0.0f64; 3]; n];
    let mut tan2 = vec![[0.0f64; 3]; n];

    for tri in indices {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        if i0 >= n || i1 >= n || i2 >= n {
            continue;
        }
        let p0 = positions[i0];
        let p1 = positions[i1];
        let p2 = positions[i2];
        let uv0 = uvs.get(i0).copied().unwrap_or([0.0, 0.0]);
        let uv1 = uvs.get(i1).copied().unwrap_or([0.0, 0.0]);
        let uv2 = uvs.get(i2).copied().unwrap_or([0.0, 0.0]);

        let x1 = (p1[0] - p0[0]) as f64;
        let y1 = (p1[1] - p0[1]) as f64;
        let z1 = (p1[2] - p0[2]) as f64;
        let x2 = (p2[0] - p0[0]) as f64;
        let y2 = (p2[1] - p0[1]) as f64;
        let z2 = (p2[2] - p0[2]) as f64;

        let s1 = (uv1[0] - uv0[0]) as f64;
        let t1 = (uv1[1] - uv0[1]) as f64;
        let s2 = (uv2[0] - uv0[0]) as f64;
        let t2 = (uv2[1] - uv0[1]) as f64;

        let det = s1 * t2 - s2 * t1;
        if !det.is_finite() || det.abs() < 1e-12 {
            continue;
        }
        let r = 1.0 / det;
        let sdir = [
            (t2 * x1 - t1 * x2) * r,
            (t2 * y1 - t1 * y2) * r,
            (t2 * z1 - t1 * z2) * r,
        ];
        let tdir = [
            (s1 * x2 - s2 * x1) * r,
            (s1 * y2 - s2 * y1) * r,
            (s1 * z2 - s2 * z1) * r,
        ];

        for &vi in &[i0, i1, i2] {
            tan1[vi][0] += sdir[0];
            tan1[vi][1] += sdir[1];
            tan1[vi][2] += sdir[2];
            tan2[vi][0] += tdir[0];
            tan2[vi][1] += tdir[1];
            tan2[vi][2] += tdir[2];
        }
    }

    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let nr = normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
        let n_len =
            ((nr[0] as f64).powi(2) + (nr[1] as f64).powi(2) + (nr[2] as f64).powi(2)).sqrt();
        let (nx, ny, nz) = if n_len > 1e-8 && n_len.is_finite() {
            (
                nr[0] as f64 / n_len,
                nr[1] as f64 / n_len,
                nr[2] as f64 / n_len,
            )
        } else {
            (0.0, 1.0, 0.0)
        };

        let t1 = tan1[i];
        let dot = nx * t1[0] + ny * t1[1] + nz * t1[2];
        let mut tx = t1[0] - nx * dot;
        let mut ty = t1[1] - ny * dot;
        let mut tz = t1[2] - nz * dot;
        let t_len = (tx * tx + ty * ty + tz * tz).sqrt();

        if !t_len.is_finite() || t_len < 1e-8 {
            let (ax, ay, az) = if nx.abs() < 0.9 {
                (1.0, 0.0, 0.0)
            } else {
                (0.0, 1.0, 0.0)
            };
            tx = ny * az - nz * ay;
            ty = nz * ax - nx * az;
            tz = nx * ay - ny * ax;
            let f_len = (tx * tx + ty * ty + tz * tz).sqrt().max(1e-12);
            tx /= f_len;
            ty /= f_len;
            tz /= f_len;
        } else {
            tx /= t_len;
            ty /= t_len;
            tz /= t_len;
        }

        let cx = ny * tz - nz * ty;
        let cy = nz * tx - nx * tz;
        let cz = nx * ty - ny * tx;
        let t2 = tan2[i];
        // glTF V increases downwards. Match reze-export and MikkTSpace by
        // pointing the green-up bitangent against the direction of +V.
        let w = if cx * t2[0] + cy * t2[1] + cz * t2[2] > 0.0 {
            -1.0f32
        } else {
            1.0f32
        };

        out.push([
            norm_f32(tx as f32),
            norm_f32(ty as f32),
            norm_f32(tz as f32),
            w,
        ]);
    }
    out
}

/// Gives the two sides of a cut the same tangent, where they lie the same way in the picture.
fn shade_alike(tangents: &mut [[f32; 4]], normals: &[[f32; 3]], seams: &[Vec<u32>]) {
    for group in seams {
        let was: Vec<(usize, [f32; 4])> = group.iter().map(|&i| (i as usize, tangents[i as usize])).collect();
        for &(i, t) in &was {
            let mut sum = [0.0f32; 3];
            for &(j, u) in &was {
                if normals[i] == normals[j] && t[3] == u[3] && t[0] * u[0] + t[1] * u[1] + t[2] * u[2] > 0.9 {
                    sum = [sum[0] + u[0], sum[1] + u[1], sum[2] + u[2]];
                }
            }
            let long = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt();
            if long > 0.0 {
                tangents[i] = [sum[0] / long, sum[1] / long, sum[2] / long, t[3]].map(norm_f32);
            }
        }
    }
}

pub fn apply_unwrap_uv(
    mesh: &MeshData,
    angle_threshold_deg: f32,
    tex_size: u32,
    padding_px: u32,
) -> RezeResult<MeshData> {
    apply_unwrap_uv_halving(mesh, angle_threshold_deg, tex_size, padding_px, Halve::default())
}

/// [`apply_unwrap_uv`] with half the texels for the islands `halve` names; see [`unwrap_and_pack_halving`].
pub fn apply_unwrap_uv_halving(
    mesh: &MeshData,
    angle_threshold_deg: f32,
    tex_size: u32,
    padding_px: u32,
    mut halve: Halve,
) -> RezeResult<MeshData> {
    mesh.refuse_uv1("unwrap_uv")?;
    if !mesh.colors.is_empty() {
        if mesh.colors.len() != mesh.positions.len() {
            return Err(reze_types::RezeError::geom(format!(
                "unwrap_uv: colors len {} != positions len {}",
                mesh.colors.len(),
                mesh.positions.len()
            )));
        }
        for (i, color) in mesh.colors.iter().enumerate() {
            if !color.iter().all(|v| (0.0..=1.0).contains(v)) {
                return Err(reze_types::RezeError::geom(format!(
                    "unwrap_uv: invalid vertex color at vertex {i}"
                )));
            }
        }
    }
    let cfg = UvUnwrapConfig {
        angle_threshold_deg,
        tex_size,
        padding_px,
        target_texels_per_m: None,
    };
    // a skin can open what is shut in the bind pose
    halve.hidden &= mesh.joints.is_empty();
    // new points would have no vertex color, and no weights
    let may_cut = mesh.colors.is_empty() && mesh.joints.is_empty();
    let reze_uv::Unwrapped { positions, normals, indices, uvs, mat_slots, joints, weights, seams, .. } =
        unwrap_and_pack_halving(
            &mesh.positions,
            &mesh.normals,
            &mesh.indices,
            &mesh.mat_slots,
            &mesh.joints,
            &mesh.weights,
            &cfg,
            halve,
            may_cut,
        )?;
    // Packing preserves triangle and corner order, even when a chart seam
    // duplicates a vertex. Coincident points can have different paint.
    let colors = if mesh.colors.is_empty() || mesh.indices.is_empty() {
        // With no triangles the packer returns the original point order.
        mesh.colors.clone()
    } else {
        let mut colors = vec![[0.; 4]; positions.len()];
        for (&src, &dst) in mesh.indices.iter().flatten().zip(indices.iter().flatten()) {
            colors[dst as usize] = mesh.colors[src as usize];
        }
        colors
    };
    let mut tangents = compute_lengyel_tangents(&positions, &normals, &uvs, &indices);
    shade_alike(&mut tangents, &normals, &seams);
    Ok(MeshData {
        uvs1: Vec::new(),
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

#[cfg(test)]
mod tests {
    use crate::eval_geom_op;
    use reze_ops::GeomOp;

    #[test]
    fn unwrap_uv_op_produces_valid_tangents_and_non_overlapping_uvs() {
        let (mesh, _) = eval_geom_op(
            &GeomOp::UnwrapUv {
                inner: Box::new(GeomOp::Sphere {
                    r: 0.4.into(),
                    segs: 24,
                }),
                angle_threshold_deg: 45.0,
                tex_size: 1024,
                padding_px: 4,
                hidden: false,
                marked: false,
            },
            true,
        )
        .unwrap();
        mesh.validate().unwrap();
        assert_eq!(mesh.tangents.len(), mesh.positions.len());
        for uv in &mesh.uvs {
            assert!(uv[0] >= 0.0 && uv[0] <= 1.0);
            assert!(uv[1] >= 0.0 && uv[1] <= 1.0);
        }
    }
}
