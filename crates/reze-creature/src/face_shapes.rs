//! Procedural facial expression morph presets and deformed-mesh blendshape builders.
//!
//! Coordinates follow [`crate`]: meters, +y up, +z forward, +x is the face's right/left symmetric axis.

use crate::glb::Morph;
use glam::Vec3;

/// Built-in procedural facial expression morph presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FacePreset {
    Smile,
    Frown,
    Blink,
    JawOpen,
    Puff,
}

impl FacePreset {
    pub fn parse(name: &str) -> Result<Self, String> {
        match name.trim().to_ascii_lowercase().as_str() {
            "smile" => Ok(Self::Smile),
            "frown" => Ok(Self::Frown),
            "blink" => Ok(Self::Blink),
            "jaw_open" | "jawopen" | "open_mouth" => Ok(Self::JawOpen),
            "puff" | "cheek_puff" => Ok(Self::Puff),
            other => Err(format!(
                "unknown face_shape preset '{other}'; expected one of: smile, frown, blink, jaw_open, puff"
            )),
        }
    }

    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::Smile => "smile",
            Self::Frown => "frown",
            Self::Blink => "blink",
            Self::JawOpen => "jaw_open",
            Self::Puff => "puff",
        }
    }
}

/// Recompute smooth area-weighted unit vertex normals for a position/index buffer.
fn smooth_vertex_normals(positions: &[[f32; 3]], indices: &[[u32; 3]]) -> Vec<[f32; 3]> {
    let mut accum = vec![Vec3::ZERO; positions.len()];
    for &[i0, i1, i2] in indices {
        let a = Vec3::from(positions[i0 as usize]);
        let b = Vec3::from(positions[i1 as usize]);
        let c = Vec3::from(positions[i2 as usize]);
        let n = (b - a).cross(c - a);
        if n.is_finite() {
            accum[i0 as usize] += n;
            accum[i1 as usize] += n;
            accum[i2 as usize] += n;
        }
    }
    accum
        .into_iter()
        .map(|v| {
            let l = v.length();
            if l > 1e-12 && l.is_finite() {
                (v / l).to_array()
            } else {
                [0.0, 1.0, 0.0]
            }
        })
        .collect()
}

fn bounds(positions: &[[f32; 3]]) -> ([f32; 3], [f32; 3]) {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for p in positions {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    (lo, hi)
}

#[inline]
fn gauss(d: f32, sigma: f32) -> f32 {
    let t = d / sigma.max(1e-6);
    (-0.5 * t * t).exp()
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Build a [`Morph`] from a base mesh and a deformed mesh with identical vertex topology.
pub fn blendshape_from_deformed(
    name: impl Into<String>,
    base_positions: &[[f32; 3]],
    base_normals: &[[f32; 3]],
    base_indices: &[[u32; 3]],
    deformed_positions: &[[f32; 3]],
    deformed_normals: &[[f32; 3]],
    deformed_indices: &[[u32; 3]],
) -> Result<Morph, String> {
    let name = name.into();
    if name.trim().is_empty() {
        return Err("morph target name must not be empty".into());
    }
    if base_positions.len() != deformed_positions.len() {
        return Err(format!(
            "blendshape '{name}': deformed vertex count {} != base vertex count {}",
            deformed_positions.len(),
            base_positions.len()
        ));
    }
    if base_indices.len() != deformed_indices.len() {
        return Err(format!(
            "blendshape '{name}': deformed triangle count {} != base triangle count {}",
            deformed_indices.len(),
            base_indices.len()
        ));
    }
    let n = base_positions.len();
    let mut positions = Vec::with_capacity(n);
    for i in 0..n {
        let b = base_positions[i];
        let d = deformed_positions[i];
        if !b.iter().all(|v| v.is_finite()) || !d.iter().all(|v| v.is_finite()) {
            return Err(format!("blendshape '{name}': non-finite position at vertex {i}"));
        }
        let dp = [d[0] - b[0], d[1] - b[1], d[2] - b[2]];
        if !dp.iter().all(|v| v.is_finite()) {
            return Err(format!("blendshape '{name}': non-finite position delta at vertex {i}"));
        }
        positions.push(dp);
    }
    let bn_owned;
    let bn = if base_normals.len() == n {
        base_normals
    } else {
        bn_owned = smooth_vertex_normals(base_positions, base_indices);
        &bn_owned
    };
    let dn_owned;
    let dn = if deformed_normals.len() == n {
        deformed_normals
    } else {
        dn_owned = smooth_vertex_normals(deformed_positions, deformed_indices);
        &dn_owned
    };
    let mut normals = Vec::with_capacity(n);
    for i in 0..n {
        if !bn[i].iter().all(|v| v.is_finite()) || !dn[i].iter().all(|v| v.is_finite()) {
            return Err(format!("blendshape '{name}': non-finite normal at vertex {i}"));
        }
        normals.push([dn[i][0] - bn[i][0], dn[i][1] - bn[i][1], dn[i][2] - bn[i][2]]);
    }
    Ok(Morph { name, positions, normals })
}

/// Build a [`Morph`] by applying a displacement closure `(pos, normal) -> new_pos`.
pub fn morph_from_fn(
    name: impl Into<String>,
    base_positions: &[[f32; 3]],
    base_normals: &[[f32; 3]],
    base_indices: &[[u32; 3]],
    f: impl Fn([f32; 3], [f32; 3]) -> [f32; 3],
) -> Result<Morph, String> {
    let name = name.into();
    if name.trim().is_empty() {
        return Err("morph target name must not be empty".into());
    }
    let n = base_positions.len();
    let bn_owned;
    let bn = if base_normals.len() == n {
        base_normals
    } else {
        bn_owned = smooth_vertex_normals(base_positions, base_indices);
        &bn_owned
    };
    let mut new_positions = Vec::with_capacity(n);
    let mut positions = Vec::with_capacity(n);
    for i in 0..n {
        let p = base_positions[i];
        let np = f(p, bn[i]);
        if !np.iter().all(|v| v.is_finite()) {
            return Err(format!(
                "morph '{name}': displacement produced non-finite position at vertex {i}"
            ));
        }
        new_positions.push(np);
        positions.push([np[0] - p[0], np[1] - p[1], np[2] - p[2]]);
    }
    let new_normals = smooth_vertex_normals(&new_positions, base_indices);
    let normals: Vec<[f32; 3]> = new_normals
        .iter()
        .zip(bn)
        .map(|(nn, b)| [nn[0] - b[0], nn[1] - b[1], nn[2] - b[2]])
        .collect();
    Ok(Morph { name, positions, normals })
}

/// Build one of the 5 built-in procedural facial expression morph targets on a mesh.
/// Assumes front = `+Z`, up = `+Y`, symmetric across `X` in the mesh's local bounding box.
pub fn apply_face_preset(
    base_positions: &[[f32; 3]],
    base_normals: &[[f32; 3]],
    base_indices: &[[u32; 3]],
    preset: FacePreset,
    strength: f32,
    custom_name: Option<&str>,
) -> Result<Morph, String> {
    if !strength.is_finite() || strength.abs() > 4.0 {
        return Err(format!(
            "face_shape strength must be finite and within [-4.0, 4.0], got {strength}"
        ));
    }
    if base_positions.is_empty() {
        return Err("face_shape: base mesh has 0 vertices".into());
    }
    let (bmin, bmax) = bounds(base_positions);
    let cx = 0.5 * (bmin[0] + bmax[0]);
    let cz = 0.5 * (bmin[2] + bmax[2]);
    let rx = (0.5 * (bmax[0] - bmin[0])).max(1e-4);
    let ry = (0.5 * (bmax[1] - bmin[1])).max(1e-4);
    let rz = (0.5 * (bmax[2] - bmin[2])).max(1e-4);

    let head_cy = bmin[1] + (bmax[1] - bmin[1]) * 0.47;
    let head_ry = (bmax[1] - head_cy).max(ry * 0.5);
    let s = strength;
    let target_name = custom_name
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| preset.canonical_name());

    morph_from_fn(target_name, base_positions, base_normals, base_indices, |p, nrm| {
        let nx = (p[0] - cx) / rx;
        let ny = (p[1] - head_cy) / head_ry;
        let nz = (p[2] - cz) / rz;
        let ax = nx.abs();
        let front = smoothstep(0.15, 0.55, nz);

        let mut dp = Vec3::ZERO;
        match preset {
            FacePreset::Smile => {
                let corner = gauss(ax - 0.28, 0.16) * gauss(ny + 0.34, 0.14) * front;
                let sign_x = if nx >= 0.0 { 1.0 } else { -1.0 };
                dp.x += sign_x * 0.095 * rx * corner * s;
                dp.y += 0.155 * head_ry * corner * s;
                dp.z -= 0.055 * rz * corner * s;

                let upper_lip = gauss(ax, 0.22) * gauss(ny + 0.30, 0.07) * front;
                dp.y += 0.032 * head_ry * upper_lip * s;
                dp.z += 0.020 * rz * upper_lip * s;

                let cheek = gauss(ax - 0.42, 0.22) * gauss(ny + 0.06, 0.18) * front;
                dp.x += sign_x * 0.045 * rx * cheek * s;
                dp.y += 0.055 * head_ry * cheek * s;
                dp.z += 0.075 * rz * cheek * s;

                let lower_lid = gauss(ax - 0.34, 0.16) * gauss(ny - 0.10, 0.07) * front;
                dp.y += 0.030 * head_ry * lower_lid * s;
            }
            FacePreset::Frown => {
                let corner = gauss(ax - 0.26, 0.16) * gauss(ny + 0.34, 0.14) * front;
                let sign_x = if nx >= 0.0 { 1.0 } else { -1.0 };
                dp.y -= 0.145 * head_ry * corner * s;
                dp.x -= sign_x * 0.025 * rx * corner * s;
                dp.z += 0.020 * rz * corner * s;

                let brow = gauss(ax - 0.18, 0.17) * gauss(ny - 0.32, 0.12) * front;
                dp.y -= 0.110 * head_ry * brow * s;
                dp.x -= sign_x * 0.045 * rx * brow * s;
                dp.z += 0.040 * rz * brow * s;
            }
            FacePreset::Blink => {
                let upper_lid = gauss(ax - 0.34, 0.16) * gauss(ny - 0.18, 0.09) * front;
                dp.y -= 0.068 * head_ry * upper_lid * s;
                dp.z += 0.025 * rz * upper_lid * s;

                let lower_lid = gauss(ax - 0.34, 0.15) * gauss(ny - 0.06, 0.075) * front;
                dp.y += 0.028 * head_ry * lower_lid * s;
                dp.z += 0.012 * rz * lower_lid * s;

                let brow = gauss(ax - 0.34, 0.20) * gauss(ny - 0.30, 0.10) * front;
                dp.y -= 0.022 * head_ry * brow * s;
            }
            FacePreset::JawOpen => {
                let below_cleft = smoothstep(-0.28, -0.45, ny);
                let front_jaw = smoothstep(-0.20, 0.25, nz);
                let neck_fade = smoothstep(-1.15, -0.78, ny);
                let jaw_w = below_cleft * front_jaw * neck_fade;
                if jaw_w > 1e-5 {
                    let pivot = Vec3::new(cx, head_cy - 0.12 * head_ry, cz - 0.12 * rz);
                    let rel = Vec3::from(p) - pivot;
                    let ang = 0.26 * s * jaw_w;
                    let (sa, ca) = ang.sin_cos();
                    let rot_y = rel.y * ca - rel.z * sa;
                    let rot_z = rel.y * sa + rel.z * ca;
                    dp.y += rot_y - rel.y;
                    dp.z += rot_z - rel.z;
                }
                let mouth_open = gauss(ax, 0.20) * gauss(ny + 0.34, 0.075) * front;
                dp.z -= 0.095 * rz * mouth_open * s;
                dp.y -= 0.030 * head_ry * mouth_open * s;
            }
            FacePreset::Puff => {
                let cheek = gauss(ax - 0.48, 0.24) * gauss(ny + 0.20, 0.24) * smoothstep(-0.05, 0.35, nz);
                let n = Vec3::from(nrm);
                dp += n * (0.145 * rx * cheek * s);
                let lips = gauss(ax, 0.18) * gauss(ny + 0.33, 0.09) * front;
                dp.z += 0.065 * rz * lips * s;
            }
        }
        [p[0] + dp.x, p[1] + dp.y, p[2] + dp.z]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit_octa_sphere() -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
        // Simple closed UV sphere (24x12) for unit tests.
        let (u_segs, v_segs) = (24usize, 12usize);
        let mut pos = Vec::new();
        pos.push([0.0, 0.0, 0.0]);
        for iv in 1..v_segs {
            let theta = (1.0 - iv as f32 / v_segs as f32) * std::f32::consts::PI;
            let (st, ct) = theta.sin_cos();
            for iu in 0..u_segs {
                let phi = (iu as f32 / u_segs as f32) * std::f32::consts::TAU;
                let (sp, cp) = phi.sin_cos();
                pos.push([0.1 * st * sp, 0.12 + 0.12 * ct, 0.1 * st * cp]);
            }
        }
        let north = pos.len() as u32;
        pos.push([0.0, 0.24, 0.0]);
        let ri = |r: usize, iu: usize| (1 + r * u_segs + (iu % u_segs)) as u32;
        let mut idx = Vec::new();
        for iu in 0..u_segs {
            idx.push([0, ri(0, iu + 1), ri(0, iu)]);
        }
        for r in 0..(v_segs - 2) {
            for iu in 0..u_segs {
                let (a, b, c, d) = (ri(r, iu), ri(r, iu + 1), ri(r + 1, iu + 1), ri(r + 1, iu));
                idx.push([a, b, c]);
                idx.push([a, c, d]);
            }
        }
        let last = v_segs - 2;
        for iu in 0..u_segs {
            idx.push([ri(last, iu), ri(last, iu + 1), north]);
        }
        (pos, idx)
    }

    #[test]
    fn all_face_presets_produce_finite_nonzero_morphs() {
        let (pos, idx) = unit_octa_sphere();
        let nrm = smooth_vertex_normals(&pos, &idx);
        for name in ["smile", "frown", "blink", "jaw_open", "puff"] {
            let preset = FacePreset::parse(name).unwrap();
            let m = apply_face_preset(&pos, &nrm, &idx, preset, 1.0, None).unwrap();
            assert_eq!(m.name, name);
            assert_eq!(m.positions.len(), pos.len());
            assert_eq!(m.normals.len(), pos.len());
            let max_disp = m
                .positions
                .iter()
                .map(|p| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt())
                .fold(0.0f32, f32::max);
            assert!(max_disp > 1e-4 && max_disp.is_finite(), "{name} max_disp={max_disp}");
        }
    }

    #[test]
    fn blendshape_rejects_mismatched_topology_and_computes_exact_delta() {
        let (pos, idx) = unit_octa_sphere();
        let nrm = smooth_vertex_normals(&pos, &idx);
        let wide: Vec<[f32; 3]> = pos.iter().map(|p| [p[0] * 1.12, p[1], p[2]]).collect();
        let m = blendshape_from_deformed("wide", &pos, &nrm, &idx, &wide, &[], &idx).unwrap();
        assert_eq!(m.name, "wide");
        let max_dx = m.positions.iter().map(|p| p[0].abs()).fold(0.0f32, f32::max);
        assert!((max_dx - 0.012).abs() < 1e-3, "max_dx={max_dx}");
        assert!(blendshape_from_deformed("bad", &pos, &nrm, &idx, &wide[..10], &[], &idx).is_err());
    }
}
