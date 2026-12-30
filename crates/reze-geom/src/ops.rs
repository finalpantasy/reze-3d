use crate::normals_uv::recompute_smooth_normals;
use glam::{DQuat, DVec3, Vec3};
use reze_ops::{Axis, WarpMode};
use reze_types::{MeshData, RezeError, RezeResult, ScalarInput};

fn pos3(v: DVec3) -> [f32; 3] {
    [
        if v.x == 0.0 { 0.0 } else { v.x as f32 },
        if v.y == 0.0 { 0.0 } else { v.y as f32 },
        if v.z == 0.0 { 0.0 } else { v.z as f32 },
    ]
}

/// In a single MeshData, all indices refer to one joint palette. We cannot
/// infer which joint should drive vertices from an unbound part.
pub(crate) fn joined_skin<'a>(parts: impl IntoIterator<Item = &'a MeshData>) -> RezeResult<bool> {
    let (mut bound, mut plain) = (false, false);
    for mesh in parts {
        if !mesh.joints.is_empty() || !mesh.weights.is_empty() {
            // Copy modifiers also accept a mesh awaiting normal generation.
            // Check the two skin streams without requiring those other channels.
            let n = mesh.positions.len();
            if mesh.joints.len() != n || mesh.weights.len() != n {
                return Err(RezeError::geom(format!(
                    "merge: skin joints ({}) and weights ({}) must match the {n} vertices",
                    mesh.joints.len(), mesh.weights.len()
                )));
            }
            if let Some(i) = mesh.weights.iter().position(|row| row.iter().any(|v| !v.is_finite() || *v < 0.)) {
                return Err(RezeError::geom(format!("merge: invalid skin weight at vertex {i}")));
            }
            bound = true;
        } else if !mesh.positions.is_empty() {
            plain = true;
        }
    }
    if bound && plain {
        return Err(RezeError::geom(
            "merge: cannot mix skinned and unbound vertices. Bind every part to the same rig or keep the parts separate",
        ));
    }
    Ok(bound)
}

pub(crate) fn tangent_count(mesh: &MeshData) -> RezeResult<usize> {
    let n = mesh.tangents.len();
    if n != 0 && n != mesh.positions.len() {
        return Err(RezeError::geom(format!(
            "merge: tangents len {n} != positions len {}", mesh.positions.len()
        )));
    }
    Ok(n)
}

/// When only some parts supply frames, compute the missing ones in the
/// source mesh's own UVs. When no part has tangents, the exporter
/// generates them on demand as usual.
pub(crate) fn joined_tangents(mesh: &MeshData) -> RezeResult<std::borrow::Cow<'_, [[f32; 4]]>> {
    use std::borrow::Cow;
    if tangent_count(mesh)? != 0 || mesh.positions.is_empty() {
        return Ok(Cow::Borrowed(&mesh.tangents));
    }
    if mesh.normals.len() != mesh.positions.len() || mesh.uvs.len() != mesh.positions.len() {
        return Err(RezeError::geom("merge: missing normals or UVs for generating tangents"));
    }
    Ok(Cow::Owned(crate::uv_adapter::compute_lengyel_tangents(
        &mesh.positions, &mesh.normals, &mesh.uvs, &mesh.indices,
    )))
}

/// Joint indices, like material slots, refer to the same table across the inputs.
pub fn merge_meshes(parts: &[MeshData]) -> RezeResult<MeshData> {
    let has_skin = joined_skin(parts)?;
    let has_tangents = parts.iter().any(|m| !m.tangents.is_empty());
    for m in parts {m.validate_uv1()?;}
    let has_uv1=parts.iter().any(|m|!m.uvs1.is_empty());
    if has_uv1&&parts.iter().any(|m|!m.positions.is_empty()&&m.uvs1.is_empty()){return Err(RezeError::geom("merge: mixed TEXCOORD_1 presence; refusing implicit UV fabrication"))}
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut tangents = Vec::new();
    let mut uvs = Vec::new();
    let mut uvs1=Vec::new();
    let mut indices = Vec::new();
    let mut mat_slots = Vec::new();
    let mut colors = Vec::new();
    let (mut joints, mut weights) = (Vec::new(), Vec::new());
    let any_colors = parts.iter().any(|m| m.colors.len() == m.positions.len() && !m.colors.is_empty());
    let mut all_closed = !parts.is_empty();

    for m in parts {
        if !m.closed {
            all_closed = false;
        }
        let base = positions.len() as u32;
        positions.extend_from_slice(&m.positions);
        normals.extend_from_slice(&m.normals);
        if has_tangents {
            tangents.extend_from_slice(&joined_tangents(m)?);
        }
        uvs.extend_from_slice(&m.uvs);
        uvs1.extend_from_slice(&m.uvs1);
        if has_skin {
            joints.extend_from_slice(&m.joints);
            weights.extend_from_slice(&m.weights);
        }
        if any_colors {
            colors.extend_from_slice(&m.colors);
            colors.resize(positions.len(), [1.0; 4]);
        }
        for tri in &m.indices {
            indices.push([base + tri[0], base + tri[1], base + tri[2]]);
        }
        if m.mat_slots.len() == m.indices.len() {
            mat_slots.extend_from_slice(&m.mat_slots);
        } else {
            mat_slots.extend(std::iter::repeat(0).take(m.indices.len()));
        }
    }

    Ok(MeshData {
        positions,
        indices,
        normals,
        tangents,
        uvs,
        uvs1,
        mat_slots,
        closed: all_closed,
        colors,
        joints,
        weights,
    })
}

pub fn transform_raw(
    mesh: &MeshData,
    translation: DVec3,
    rot: DQuat,
    scale: DVec3,
) -> MeshData {
    let mut out = mesh.clone();
    crate::bulk::Xf::new(translation, rot, scale).apply(&mut out);
    out
}

pub fn transform_mesh(
    mut mesh: MeshData,
    translation_in: &[ScalarInput; 3],
    rotation_in: &[ScalarInput; 3],
    scale: [f64; 3],
) -> RezeResult<MeshData> {
    let tx = translation_in[0].as_length_m()?;
    let ty = translation_in[1].as_length_m()?;
    let tz = translation_in[2].as_length_m()?;
    let rx = rotation_in[0].as_angle_rad()?;
    let ry = rotation_in[1].as_angle_rad()?;
    let rz = rotation_in[2].as_angle_rad()?;
    for s in scale {
        if !s.is_finite() || s.abs() < 1e-9 {
            return Err(RezeError::invalid("scale components must be finite and non-zero"));
        }
    }
    let q = reze_types::units::euler_xyz_to_quat(rx, ry, rz)?;
    let rot = DQuat::from_xyzw(q[0], q[1], q[2], q[3]);
    crate::bulk::Xf::new(DVec3::new(tx, ty, tz), rot, DVec3::from_array(scale)).apply(&mut mesh);
    Ok(mesh)
}

pub fn make_linear_array(
    base: &MeshData,
    count: u32,
    step_in: &[ScalarInput; 3],
) -> RezeResult<MeshData> {
    if count == 0 {
        return Err(RezeError::invalid("linear_array count must be >= 1"));
    }
    let sx = step_in[0].as_length_m()?;
    let sy = step_in[1].as_length_m()?;
    let sz = step_in[2].as_length_m()?;
    let step = DVec3::new(sx, sy, sz);
    base.validate_uv1()?;
    crate::modify::curve::array_copies(base, count as usize, "linear_array", &|i| {
        (step * (i as f64), DQuat::IDENTITY, 1.)
    })
}

pub fn make_polar_array(
    base: &MeshData,
    count: u32,
    axis: Axis,
    radius: f64,
    total_angle_rad: f64,
    rotate_instances: bool,
) -> RezeResult<MeshData> {
    if count == 0 {
        return Err(RezeError::invalid("polar_array count must be >= 1"));
    }
    if !radius.is_finite() || !total_angle_rad.is_finite() {
        return Err(RezeError::invalid("polar_array radius/angle must be finite"));
    }
    let full_circle = (total_angle_rad - std::f64::consts::TAU).abs() < 1e-5;
    let denom = if full_circle || count == 1 {
        count as f64
    } else {
        (count - 1) as f64
    };

    let radial_vec = match axis {
        Axis::X => DVec3::new(0.0, radius, 0.0),
        Axis::Y => DVec3::new(radius, 0.0, 0.0),
        Axis::Z => DVec3::new(radius, 0.0, 0.0),
    };

    base.validate_uv1()?;
    crate::modify::curve::array_copies(base, count as usize, "polar_array", &|i| {
        let th = (i as f64 / denom) * total_angle_rad;
        let q = match axis {
            Axis::X => DQuat::from_rotation_x(th),
            Axis::Y => DQuat::from_rotation_y(th),
            Axis::Z => DQuat::from_rotation_z(th),
        };
        let offset = q * radial_vec;
        let rot = if rotate_instances { q } else { DQuat::IDENTITY };
        (offset, rot, 1.)
    })
}

pub fn mirror_mesh(base: &MeshData, axis: Axis) -> MeshData {
    let mut out = base.clone();
    for p in &mut out.positions {
        match axis {
            Axis::X => p[0] = -p[0],
            Axis::Y => p[1] = -p[1],
            Axis::Z => p[2] = -p[2],
        }
    }
    for n in &mut out.normals {
        match axis {
            Axis::X => n[0] = -n[0],
            Axis::Y => n[1] = -n[1],
            Axis::Z => n[2] = -n[2],
        }
    }
    for t in &mut out.tangents {
        match axis {
            Axis::X => t[0] = -t[0],
            Axis::Y => t[1] = -t[1],
            Axis::Z => t[2] = -t[2],
        }
        t[3] = -t[3];
    }
    // Flip winding so outward orientation & positive signed volume are preserved!
    for tri in &mut out.indices {
        tri.swap(1, 2);
    }
    out
}

fn axis_coord(p: [f32; 3], axis: Axis) -> f64 {
    match axis {
        Axis::X => p[0] as f64,
        Axis::Y => p[1] as f64,
        Axis::Z => p[2] as f64,
    }
}

fn axis_bounds(mesh: &MeshData, axis: Axis) -> (f64, f64) {
    let mut mn = f64::INFINITY;
    let mut mx = f64::NEG_INFINITY;
    for &p in &mesh.positions {
        let c = axis_coord(p, axis);
        mn = mn.min(c);
        mx = mx.max(c);
    }
    (mn, mx)
}

fn resolve_range(
    mesh: &MeshData,
    axis: Axis,
    range: Option<&[ScalarInput; 2]>,
) -> RezeResult<(f64, f64)> {
    match range {
        Some(r) => {
            let a = r[0].as_length_m()?;
            let b = r[1].as_length_m()?;
            if (b - a).abs() < 1e-9 {
                return Err(RezeError::invalid("deform range cannot be zero"));
            }
            Ok((a.min(b), a.max(b)))
        }
        None => {
            let (a, b) = axis_bounds(mesh, axis);
            if (b - a).abs() < 1e-9 {
                Ok((a, a + 1.0))
            } else {
                Ok((a, b))
            }
        }
    }
}

/// Carry each corner normal through the local deformation. Welding by
/// position here would average hard edges and undo custom shading.
fn deform(
    base: &MeshData,
    out: &mut MeshData,
    map: impl Fn(usize, DVec3, DVec3) -> (DVec3, DVec3),
) {
    let complete = out.normals.len() == out.positions.len();
    let mut repair = !complete;
    let vec = |[x, y, z]: [f32; 3]| DVec3::new(x as f64, y as f64, z as f64);
    for (i, p) in out.positions.iter_mut().enumerate() {
        let n = if complete { vec(out.normals[i]) } else { DVec3::ZERO };
        let (moved, normal) = map(i, vec(*p), n);
        *p = pos3(moved);
        if complete {
            let normal = normal.normalize_or_zero();
            repair |= normal == DVec3::ZERO;
            out.normals[i] = pos3(normal);
        }
    }
    let n = base.positions.len();
    let same_corners = || {
        out.positions.len() == n && base.indices == out.indices && base.uvs == out.uvs
    };
    if base.normals.len() == n && base.positions == out.positions && same_corners() {
        out.normals.clone_from(&base.normals);
        return;
    }
    let transport = base.tangents.len() == n && base.normals.len() == n && same_corners();
    out.tangents = Vec::new();
    if repair {
        // Missing or singular normals get a geometric fallback. Other
        // corners of the same model retain their own shading.
        let carried = std::mem::take(&mut out.normals);
        recompute_smooth_normals(out);
        if complete {
            for (normal, old) in out.normals.iter_mut().zip(carried) {
                if old != [0.; 3] {
                    *normal = old;
                }
            }
        }
    }
    // Even a deformation within a flat face can turn its UV axes.
    if base.tangents.is_empty() {
        return;
    }
    let frame = |mesh: &MeshData| {
        crate::uv_adapter::compute_lengyel_tangents(
            &mesh.positions,
            &mesh.normals,
            &mesh.uvs,
            &mesh.indices,
        )
    };
    out.tangents = frame(out);
    if !transport {
        return;
    }

    // For a one-to-one mapping, keep an artist's angular offset and handedness
    // relative to the UV axes. New corners must use the new surface directly.
    let axes = |normal: [f32; 3], [x, y, z, w]: [f32; 4]| {
        let u = Vec3::new(x, y, z);
        (u, Vec3::from_array(normal).cross(u) * w)
    };
    for (i, old) in frame(base).into_iter().enumerate() {
        let authored = base.tangents[i];
        if authored == old {
            continue;
        }
        let (u, v) = axes(base.normals[i], old);
        let new = &mut out.tangents[i];
        let (a, b) = axes(out.normals[i], *new);
        let t = Vec3::from_slice(&authored);
        if let Some(t) = (a * t.dot(u) + b * t.dot(v)).try_normalize() {
            *new = [t.x, t.y, t.z, new[3] * old[3] * authored[3].signum()];
        }
    }
}

// At an explicit range endpoint the slope depends on which side of
// the clamp this corner belongs to. A separate rigid part can touch
// the range without entering it.
fn clamp_corners(m: &MeshData, axis: Axis, min: f64, max: f64, custom: bool) -> Vec<bool> {
    let touches = |&p: &[f32; 3]| {
        let c = axis_coord(p, axis);
        c == min || c == max
    };
    if !custom || !m.positions.iter().any(touches) {
        return Vec::new();
    }
    let mut changing = vec![false; m.positions.len()];
    for tri in &m.indices {
        if tri.iter().any(|&i| i as usize >= m.positions.len()) {
            continue;
        }
        let at = tri.map(|i| axis_coord(m.positions[i as usize], axis));
        if at.iter().any(|&c| c > min) && at.iter().any(|&c| c < max) {
            for &i in tri {
                changing[i as usize] = true;
            }
        }
    }
    changing
}

// A twist rotates the surface and shears it along the rotation axis.
// Subtract that shear from the normal before applying the rotation.
fn spin(p: DVec3, mut n: DVec3, axis: Axis, angle: f64, rate: f64) -> (DVec3, DVec3) {
    let (s, c) = angle.sin_cos();
    let rotate = |DVec3 { x, y, z }| match axis {
        Axis::X => DVec3::new(x, y * c - z * s, y * s + z * c),
        Axis::Y => DVec3::new(x * c + z * s, y, -x * s + z * c),
        Axis::Z => DVec3::new(x * c - y * s, x * s + y * c, z),
    };
    let k = axis as usize;
    n[k] -= rate * p.cross(n)[k];
    (rotate(p), rotate(n))
}

mod twist;

/// The script prelude measures rotation from y=0, in radians per meter.
/// Only add samples here. The formula still determines the final positions.
pub(crate) fn sample_script_twist(m: &mut MeshData, rate: f64) -> RezeResult<()> {
    let (lo, hi) = axis_bounds(m, Axis::Y);
    let angle = rate * (hi - lo);
    // Heights are stored as f32. Leave ordinary two-turn scripts on their
    // original sampling path even when a length like 0.2 m rounds up.
    if lo < hi && angle.abs() > 2.0 * std::f64::consts::TAU * (1.0 + f64::from(f32::EPSILON)) {
        twist::sample(m, Axis::Y, lo, hi, angle, false)?;
    }
    Ok(())
}

pub fn twist_mesh(
    base: &MeshData,
    axis: Axis,
    total_angle_rad: f64,
    range: Option<&[ScalarInput; 2]>,
) -> RezeResult<MeshData> {
    let (mn, mx) = resolve_range(base, axis, range)?;
    let span = (mx - mn).max(1e-9);
    let mut out = base.clone();
    twist::sample(&mut out, axis, mn, mx, total_angle_rad, range.is_some())?;
    let k = axis as usize;
    let angle = |c: f64| ((c - mn) / span).clamp(0.0, 1.0) * total_angle_rad;
    if range.is_some() {
        let (lo, hi) = axis_bounds(base, axis);
        if (hi <= mn || lo >= mx || hi == lo) && base.normals.len() == base.positions.len() {
            // All points turn alike. Rotate the complete authored frame,
            // even when the UVs do not define a usable tangent direction.
            let radians = angle(lo);
            if radians != 0.0 {
                let direction = [DVec3::X, DVec3::Y, DVec3::Z][k];
                let rotation = DQuat::from_axis_angle(direction, radians);
                crate::bulk::Xf::new(DVec3::ZERO, rotation, DVec3::ONE).apply(&mut out);
            }
            return Ok(out);
        }
    }
    crate::bend_split::split_geometry(
        &mut out,
        |p| spin(DVec3::from_array(p), DVec3::ZERO, axis, angle(p[k]), 0.0).0.to_array(),
        0.0,
        None,
    )?;
    let changing = clamp_corners(&out, axis, mn, mx, range.is_some());
    deform(base, &mut out, |i, p, n| {
        let active = (mn..=mx).contains(&p[k]) && changing.get(i).copied().unwrap_or(true);
        let rate = if active { total_angle_rad / span } else { 0.0 };
        spin(p, n, axis, angle(p[k]), rate)
    });
    Ok(out)
}

pub fn taper_mesh(
    base: &MeshData,
    axis: Axis,
    factor: f64,
    range: Option<&[ScalarInput; 2]>,
) -> RezeResult<MeshData> {
    if !factor.is_finite() {
        return Err(RezeError::invalid("taper factor must be finite"));
    }
    let (mn, mx) = resolve_range(base, axis, range)?;
    let span = (mx - mn).max(1e-9);
    let mut out = base.clone();
    let k = axis as usize;
    let changing = clamp_corners(&out, axis, mn, mx, range.is_some());
    deform(base, &mut out, |i, p, mut n| {
        let t = ((p[k] - mn) / span).clamp(0.0, 1.0);
        let scale = (1.0 + factor * t).max(0.01);
        let active = (mn..=mx).contains(&p[k]) && changing.get(i).copied().unwrap_or(true);
        let slope = if scale > 0.01 && active { factor / span } else { 0.0 };
        let mut radial = p;
        radial[k] = 0.;
        let mut moved = p * scale;
        moved[k] = p[k];
        n[k] = scale * n[k] - slope * radial.dot(n);
        (moved, n)
    });
    Ok(out)
}

pub fn bend_mesh(
    base: &MeshData,
    axis: Axis,
    bend_axis: Axis,
    angle_rad: f64,
) -> RezeResult<MeshData> {
    if axis == bend_axis {
        return Err(RezeError::invalid("bend axis and bend_axis must differ"));
    }
    if !angle_rad.is_finite() {
        return Err(RezeError::invalid("bend angle must be finite"));
    }
    if angle_rad.abs() < 1e-8 {
        return Ok(base.clone());
    }
    let (mn, mx) = axis_bounds(base, axis);
    let len = mx - mn;
    if len <= 0. {
        return Ok(base.clone());
    }
    let r_curve = len / angle_rad;

    let mut out = base.clone();
    let (a, b) = (axis as usize, bend_axis as usize);
    // Open editing patches keep their original corner correspondence.
    let ring = base.closed && crate::arc_split::split(&mut out, a, b, mn, mx, angle_rad)?;
    deform(base, &mut out, |_, mut p, n| {
        let theta = if ring && p[a] == mx { 0. } else { (p[a] - mn) / r_curve };
        let (s, c) = theta.sin_cos();
        let radius = r_curve - p[b];
        p[a] = mn + radius * s;
        // Avoid subtracting nearly equal radii at a shallow bend.
        p[b] += radius * if c > 0.5 { s * s / (1. + c) } else { 1. - c };
        // Scale across the bend varies with the distance to the center.
        let mut turned = n * (radius / r_curve);
        let nb = turned[b];
        turned[a] = n[a] * c - nb * s;
        turned[b] = n[a] * s + nb * c;
        (p, turned)
    });
    if base.closed {
        crate::arc_split::check_volume(base, &out, b, 1. / r_curve)?;
    }
    Ok(out)
}

pub fn warp_mesh(
    base: &MeshData,
    mode: WarpMode,
    amplitude: f64,
    frequency: f64,
) -> RezeResult<MeshData> {
    if !amplitude.is_finite() || !frequency.is_finite() {
        return Err(RezeError::invalid("warp parameters must be finite"));
    }
    if mode == WarpMode::Wave && (amplitude == 0. || frequency == 0.) {
        return Ok(base.clone());
    }
    let apply = |_: usize, mut p: DVec3, mut n: DVec3| match mode {
        WarpMode::Wave => {
            let (sx, cx) = (p.x * frequency).sin_cos();
            let (sz, cz) = (p.z * frequency).sin_cos();
            p.y += amplitude * sx * cz;
            n.x -= n.y * amplitude * frequency * cx * cz;
            n.z += n.y * amplitude * frequency * sx * sz;
            (p, n)
        }
        WarpMode::Bulge => {
            let r2 = p.length_squared();
            let offset = amplitude * (-frequency * r2).exp();
            let scale = 1.0 + offset;
            // Cofactor of the radial scale's derivative, including any fold.
            let slope = -2.0 * frequency * offset;
            let normal = (n * (scale + slope * r2) - p * (slope * p.dot(n))) * scale;
            (p * scale, normal)
        }
        WarpMode::TwistWave => {
            let (s, c) = (p.y * frequency).sin_cos();
            spin(p, n, Axis::Y, amplitude * s, amplitude * frequency * c)
        }
    };
    let mut out = base.clone();
    if mode == WarpMode::Wave && base.closed && !base.indices.is_empty() {
        let sample = |mesh: &mut MeshData, retry: bool| -> RezeResult<()> {
            crate::arc_split::wave(mesh, amplitude, frequency, retry, |p| {
                apply(0, DVec3::from_array(p), DVec3::ZERO).0.to_array()
            })?;
            deform(base, mesh, apply);
            Ok(())
        };
        sample(&mut out, false)?;
        // A vertical shear preserves volume. On thin sheets the two
        // sides can use different diagonals, so verify both together.
        if crate::arc_split::check_volume(base, &out, 1, 0.).is_err() {
            drop(out);
            out = base.clone();
            sample(&mut out, true)?;
            crate::arc_split::check_volume(base, &out, 1, 0.)?;
        }
        if out.positions.len() != base.positions.len() {
            crate::arc_split::orient_samples(base, &mut out)?;
        }
    } else {
        deform(base, &mut out, apply);
    }
    Ok(out)
}
