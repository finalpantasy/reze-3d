use crate::normals_uv::apply_weighted_normals;
use glam::Vec3;
use reze_ops::{CornerRadiiInput, OriginMode};
use reze_types::{MeshData, RezeError, RezeResult};
use std::f64::consts::{FRAC_PI_2, TAU};

fn pos3(x: f64, y: f64, z: f64) -> [f32; 3] {
    [
        if x == 0.0 { 0.0 } else { x as f32 },
        if y == 0.0 { 0.0 } else { y as f32 },
        if z == 0.0 { 0.0 } else { z as f32 },
    ]
}

// Counts include the copies at hard edges and UV seams. Do the products in
// u128 before narrowing, even for segment counts from direct GeomOp calls.
pub(crate) fn primitive_mesh(vertices: u128, triangles: u128) -> RezeResult<MeshData> {
    if vertices >= u32::MAX as u128 {
        return Err(RezeError::geom(format!(
            "primitive has {vertices} vertices, exceeding the mesh index limit. Use fewer segments"
        )));
    }
    let v = vertices as usize;
    let t =
        usize::try_from(triangles).map_err(|_| RezeError::geom("too many primitive triangles"))?;
    let mut mesh = MeshData {
        positions: primitive_buffer(v)?,
        normals: primitive_buffer(v)?,
        uvs: primitive_buffer(v)?,
        indices: primitive_buffer(t)?,
        mat_slots: primitive_buffer(t)?,
        closed: true,
        ..Default::default()
    };
    mesh.mat_slots.resize(t, 0);
    Ok(mesh)
}

fn primitive_buffer<T>(count: usize) -> RezeResult<Vec<T>> {
    let mut data = Vec::new();
    data.try_reserve_exact(count)
        .map_err(|_| RezeError::geom("cannot allocate primitive buffers. Use fewer segments"))?;
    Ok(data)
}

// Reuse the first sample at the seam so positions close exactly, with U or V = 1.
pub(crate) fn circle_samples(segments: u32) -> RezeResult<Vec<(f64, f64)>> {
    let mut samples = primitive_buffer(segments as usize + 1)?;
    for i in 0..segments {
        let angle = (i as f64 / segments as f64) * TAU;
        samples.push((angle.cos(), angle.sin()));
    }
    samples.push(samples[0]);
    Ok(samples)
}

pub fn make_box(w: f64, h: f64, d: f64, segs: [u32; 3]) -> RezeResult<MeshData> {
    if ![w, h, d].into_iter().all(|x| x.is_finite() && x > 0.0) {
        return Err(RezeError::invalid("box dimensions must be positive"));
    }
    let nx = segs[0].max(1);
    let ny = segs[1].max(1);
    let nz = segs[2].max(1);

    let hx = w * 0.5;
    let hy = h * 0.5;
    let hz = d * 0.5;

    let [x, y, z] = [nx, ny, nz].map(u128::from);
    let vertices = 2 * ((x + 1) * (y + 1) + (y + 1) * (z + 1) + (x + 1) * (z + 1));
    let mut mesh = primitive_mesh(vertices, 4 * (x * y + y * z + x * z))?;
    let MeshData {
        positions,
        normals,
        uvs,
        indices,
        ..
    } = &mut mesh;

    let mut add_face = |origin: [f64; 3],
                        u_vec: [f64; 3],
                        v_vec: [f64; 3],
                        nrm: [f32; 3],
                        nu: u32,
                        nv: u32| {
        let base = positions.len() as u32;
        for iv in 0..=nv {
            let tv = iv as f64 / nv as f64;
            for iu in 0..=nu {
                let tu = iu as f64 / nu as f64;
                let px = origin[0] + u_vec[0] * tu + v_vec[0] * tv;
                let py = origin[1] + u_vec[1] * tu + v_vec[1] * tv;
                let pz = origin[2] + u_vec[2] * tu + v_vec[2] * tv;
                positions.push(pos3(px, py, pz));
                normals.push(nrm);
                uvs.push([tu as f32, tv as f32]);
            }
        }
        let stride = nu + 1;
        for iv in 0..nv {
            for iu in 0..nu {
                let a = base + iv * stride + iu;
                let b = a + 1;
                let c = a + stride + 1;
                let d_idx = a + stride;
                indices.push([a, b, c]);
                indices.push([a, c, d_idx]);
            }
        }
    };

    add_face([-hx, -hy, hz], [w, 0.0, 0.0], [0.0, h, 0.0], [0.0, 0.0, 1.0], nx, ny);
    add_face([hx, -hy, -hz], [-w, 0.0, 0.0], [0.0, h, 0.0], [0.0, 0.0, -1.0], nx, ny);
    add_face([hx, -hy, hz], [0.0, 0.0, -d], [0.0, h, 0.0], [1.0, 0.0, 0.0], nz, ny);
    add_face([-hx, -hy, -hz], [0.0, 0.0, d], [0.0, h, 0.0], [-1.0, 0.0, 0.0], nz, ny);
    add_face([-hx, hy, hz], [w, 0.0, 0.0], [0.0, 0.0, -d], [0.0, 1.0, 0.0], nx, nz);
    add_face([-hx, -hy, -hz], [w, 0.0, 0.0], [0.0, 0.0, d], [0.0, -1.0, 0.0], nx, nz);

    Ok(mesh)
}

pub fn make_cylinder(r: f64, h: f64, segs: u32) -> RezeResult<MeshData> {
    if r <= 0.0 || h <= 0.0 {
        return Err(RezeError::invalid("cylinder radius and height must be positive"));
    }
    make_cone(r, r, h, segs)
}

pub fn make_cone(r1: f64, r2: f64, h: f64, segs: u32) -> RezeResult<MeshData> {
    if ![r1, r2, h].into_iter().all(f64::is_finite)
        || r1 < 0.0
        || r2 < 0.0
        || (r1 == 0.0 && r2 == 0.0)
        || h <= 0.0
    {
        return Err(RezeError::invalid("invalid cone radii/height"));
    }
    let segs = segs.max(3);
    let hy = h * 0.5;

    let n = u128::from(segs);
    let mut mesh = if r1 > 0.0 && r2 > 0.0 {
        primitive_mesh(4 * (n + 1), 4 * n)?
    } else {
        primitive_mesh(4 * n + 1, 2 * n)?
    };
    let ring = circle_samples(segs)?;
    let MeshData {
        positions,
        normals,
        uvs,
        indices,
        ..
    } = &mut mesh;

    let dr = r1 - r2;
    let slope_len = (h * h + dr * dr).sqrt();
    let nr = (h / slope_len) as f32;
    let ny = (dr / slope_len) as f32;

    if r1 > 0.0 && r2 > 0.0 {
        let base = positions.len() as u32;
        for (i, &(c, s)) in ring.iter().enumerate() {
            let u = i as f32 / segs as f32;
            let nx_v = (c as f32) * nr;
            let nz_v = (-s as f32) * nr;
            let n_len = (nx_v * nx_v + ny * ny + nz_v * nz_v).sqrt();
            let n = [nx_v / n_len, ny / n_len, nz_v / n_len];

            positions.push(pos3(r1 * c, -hy, -r1 * s));
            normals.push(n);
            uvs.push([u, 0.0]);
            positions.push(pos3(r2 * c, hy, -r2 * s));
            normals.push(n);
            uvs.push([u, 1.0]);
        }
        for i in 0..segs {
            let b0 = base + i * 2;
            let t0 = b0 + 1;
            let b1 = b0 + 2;
            let t1 = b0 + 3;
            indices.push([b0, b1, t1]);
            indices.push([b0, t1, t0]);
        }
    } else if r1 > 0.0 {
        let base = positions.len() as u32;
        for i in 0..segs {
            let (c0, s0) = ring[i as usize];
            let (c1, s1) = ring[i as usize + 1];
            let cm = ((i as f64 + 0.5) / segs as f64 * TAU).cos();
            let sm = ((i as f64 + 0.5) / segs as f64 * TAU).sin();
            let n = Vec3::new(cm as f32 * nr, ny, -sm as f32 * nr).normalize();
            let n0 = Vec3::new(c0 as f32 * nr, ny, -s0 as f32 * nr).normalize();
            let n1 = Vec3::new(c1 as f32 * nr, ny, -s1 as f32 * nr).normalize();

            let idx = base + i * 3;
            positions.push(pos3(r1 * c0, -hy, -r1 * s0));
            normals.push(n0.to_array());
            uvs.push([i as f32 / segs as f32, 0.0]);

            positions.push(pos3(r1 * c1, -hy, -r1 * s1));
            normals.push(n1.to_array());
            uvs.push([(i + 1) as f32 / segs as f32, 0.0]);

            positions.push(pos3(0.0, hy, 0.0));
            normals.push(n.to_array());
            uvs.push([(i as f32 + 0.5) / segs as f32, 1.0]);

            indices.push([idx, idx + 1, idx + 2]);
        }
    } else {
        let base = positions.len() as u32;
        for i in 0..segs {
            let (c0, s0) = ring[i as usize];
            let (c1, s1) = ring[i as usize + 1];
            let cm = ((i as f64 + 0.5) / segs as f64 * TAU).cos();
            let sm = ((i as f64 + 0.5) / segs as f64 * TAU).sin();
            let n = Vec3::new(cm as f32 * nr, ny, -sm as f32 * nr).normalize();
            let n0 = Vec3::new(c0 as f32 * nr, ny, -s0 as f32 * nr).normalize();
            let n1 = Vec3::new(c1 as f32 * nr, ny, -s1 as f32 * nr).normalize();

            let idx = base + i * 3;
            positions.push(pos3(0.0, -hy, 0.0));
            normals.push(n.to_array());
            uvs.push([(i as f32 + 0.5) / segs as f32, 0.0]);

            positions.push(pos3(r2 * c1, hy, -r2 * s1));
            normals.push(n1.to_array());
            uvs.push([(i + 1) as f32 / segs as f32, 1.0]);

            positions.push(pos3(r2 * c0, hy, -r2 * s0));
            normals.push(n0.to_array());
            uvs.push([i as f32 / segs as f32, 1.0]);

            indices.push([idx, idx + 1, idx + 2]);
        }
    }

    if r1 > 0.0 {
        let center_idx = positions.len() as u32;
        positions.push(pos3(0.0, -hy, 0.0));
        normals.push([0.0, -1.0, 0.0]);
        uvs.push([0.5, 0.5]);
        let rim_base = positions.len() as u32;
        for &(c, s) in &ring[..segs as usize] {
            positions.push(pos3(r1 * c, -hy, -r1 * s));
            normals.push([0.0, -1.0, 0.0]);
            uvs.push([0.5 + 0.5 * c as f32, 0.5 + 0.5 * s as f32]);
        }
        for i in 0..segs {
            let i_next = (i + 1) % segs;
            indices.push([center_idx, rim_base + i_next, rim_base + i]);
        }
    }

    if r2 > 0.0 {
        let center_idx = positions.len() as u32;
        positions.push(pos3(0.0, hy, 0.0));
        normals.push([0.0, 1.0, 0.0]);
        uvs.push([0.5, 0.5]);
        let rim_base = positions.len() as u32;
        for &(c, s) in &ring[..segs as usize] {
            positions.push(pos3(r2 * c, hy, -r2 * s));
            normals.push([0.0, 1.0, 0.0]);
            uvs.push([0.5 + 0.5 * c as f32, 0.5 - 0.5 * s as f32]);
        }
        for i in 0..segs {
            let i_next = (i + 1) % segs;
            indices.push([center_idx, rim_base + i, rim_base + i_next]);
        }
    }

    Ok(mesh)
}

pub fn make_sphere(r: f64, segs: u32) -> RezeResult<MeshData> {
    if !r.is_finite() || r <= 0.0 {
        return Err(RezeError::invalid("sphere radius must be positive"));
    }
    let lon_segs = segs.max(6);
    let lat_segs = (segs / 2).max(4);

    let lon = u128::from(lon_segs);
    let rings = u128::from(lat_segs - 1);
    let mut mesh = primitive_mesh(2 + rings * (lon + 1), 2 * lon * rings)?;
    let longitudes = circle_samples(lon_segs)?;
    let MeshData {
        positions,
        normals,
        uvs,
        indices,
        ..
    } = &mut mesh;

    let south_idx = 0u32;
    positions.push(pos3(0.0, -r, 0.0));
    normals.push([0.0, -1.0, 0.0]);
    uvs.push([0.5, 0.0]);

    for ilat in 1..lat_segs {
        let phi = -std::f64::consts::FRAC_PI_2
            + (ilat as f64 / lat_segs as f64) * std::f64::consts::PI;
        let cp = phi.cos();
        let sp = phi.sin();
        let v = ilat as f32 / lat_segs as f32;
        for (ilon, &(ct, st)) in longitudes.iter().enumerate() {
            let nx = (cp * ct) as f32;
            let ny = sp as f32;
            let nz = (-cp * st) as f32;
            let n = Vec3::new(nx, ny, nz).normalize();
            positions.push(pos3(r * cp * ct, r * sp, -r * cp * st));
            normals.push(n.to_array());
            uvs.push([ilon as f32 / lon_segs as f32, v]);
        }
    }

    let north_idx = positions.len() as u32;
    positions.push(pos3(0.0, r, 0.0));
    normals.push([0.0, 1.0, 0.0]);
    uvs.push([0.5, 1.0]);

    let first_ring = 1;
    let stride = lon_segs + 1;
    for ilon in 0..lon_segs {
        indices.push([south_idx, first_ring + ilon + 1, first_ring + ilon]);
    }

    for r_i in 0..lat_segs - 2 {
        let r0 = first_ring + r_i * stride;
        let r1 = r0 + stride;
        for ilon in 0..lon_segs {
            let a = r0 + ilon;
            let b = r0 + ilon + 1;
            let c = r1 + ilon + 1;
            let d = r1 + ilon;
            indices.push([a, b, c]);
            indices.push([a, c, d]);
        }
    }

    let last_ring = north_idx - stride;
    for ilon in 0..lon_segs {
        indices.push([north_idx, last_ring + ilon, last_ring + ilon + 1]);
    }

    Ok(mesh)
}

pub fn make_torus(
    major_r: f64,
    minor_r: f64,
    maj_segs: u32,
    min_segs: u32,
) -> RezeResult<MeshData> {
    if !major_r.is_finite() || !minor_r.is_finite() || minor_r <= 0.0 || minor_r >= major_r {
        return Err(RezeError::invalid(
            "torus requires major_r > minor_r > 0",
        ));
    }
    let maj_segs = maj_segs.max(6);
    let min_segs = min_segs.max(4);

    let (major, minor) = (u128::from(maj_segs), u128::from(min_segs));
    let mut mesh = primitive_mesh((major + 1) * (minor + 1), 2 * major * minor)?;
    let cross_section = circle_samples(min_segs)?;
    let MeshData {
        positions,
        normals,
        uvs,
        indices,
        ..
    } = &mut mesh;

    for i in 0..=maj_segs {
        let u = if i == maj_segs {
            0.0
        } else {
            (i as f64 / maj_segs as f64) * TAU
        };
        let cu = u.cos();
        let su = u.sin();
        for (j, &(cv, sv)) in cross_section.iter().enumerate() {
            let radial = major_r + minor_r * cv;
            let px = radial * cu;
            let py = minor_r * sv;
            let pz = -radial * su;
            let n = Vec3::new((cv * cu) as f32, sv as f32, (-cv * su) as f32).normalize();
            positions.push(pos3(px, py, pz));
            normals.push(n.to_array());
            uvs.push([i as f32 / maj_segs as f32, j as f32 / min_segs as f32]);
        }
    }

    let stride = min_segs + 1;
    for i in 0..maj_segs {
        for j in 0..min_segs {
            let a = i * stride + j;
            let b = (i + 1) * stride + j;
            let c = (i + 1) * stride + (j + 1);
            let d = i * stride + (j + 1);
            indices.push([a, b, c]);
            indices.push([a, c, d]);
        }
    }

    Ok(mesh)
}

pub fn apply_origin(mesh: &mut MeshData, origin: OriginMode) {
    match origin {
        OriginMode::Center => {}
        OriginMode::Base | OriginMode::Top => {
            if mesh.positions.is_empty() {
                return;
            }
            let (bmin, bmax) = mesh.bounds();
            let dy = match origin {
                OriginMode::Base => -bmin[1],
                OriginMode::Top => -bmax[1],
                OriginMode::Center => 0.0,
            };
            if dy.abs() > 1e-9 {
                for p in &mut mesh.positions {
                    p[1] += dy;
                    if p[1] == 0.0 {
                        p[1] = 0.0;
                    }
                }
            }
        }
    }
}

fn build_rounded_rect_xz(w: f64, d: f64, radii: [f64; 4], arc_segs: usize) -> Vec<[f64; 2]> {
    let hx = w * 0.5;
    let hz = d * 0.5;
    let corners = [
        (hx - radii[0], hz - radii[0], radii[0]),
        (hx - radii[1], -hz + radii[1], radii[1]),
        (-hx + radii[2], -hz + radii[2], radii[2]),
        (-hx + radii[3], hz - radii[3], radii[3]),
    ];
    let mut pts = Vec::new();
    for (ci, (cx, cz, r)) in corners.iter().enumerate() {
        let cy2 = -cz;
        let a0 = -FRAC_PI_2 + (ci as f64) * FRAC_PI_2;
        if *r <= 1e-7 {
            let corner_x = if ci < 2 { hx } else { -hx };
            let corner_y2 = if ci == 1 || ci == 2 { hz } else { -hz };
            for _ in 0..=arc_segs {
                pts.push([corner_x, corner_y2]);
            }
        } else {
            for s in 0..=arc_segs {
                let a = a0 + (s as f64 / arc_segs as f64) * FRAC_PI_2;
                pts.push([cx + r * a.cos(), cy2 + r * a.sin()]);
            }
        }
    }
    pts
}

pub fn make_box_pro(
    w: f64,
    h: f64,
    d: f64,
    segs: [u32; 3],
    corner_radii: Option<&CornerRadiiInput>,
    rim_bevel: Option<f64>,
    origin: OriginMode,
    warnings: &mut Vec<String>,
) -> RezeResult<MeshData> {
    if w <= 0.0 || h <= 0.0 || d <= 0.0 {
        return Err(RezeError::invalid("box dimensions must be positive"));
    }
    let has_corners = corner_radii.is_some();
    let rb_req = rim_bevel.unwrap_or(0.0);
    if rb_req < 0.0 || !rb_req.is_finite() {
        return Err(RezeError::invalid("rim_bevel must be non-negative and finite"));
    }
    if !has_corners && rb_req <= 1e-9 {
        let mut m = make_box(w, h, d, segs)?;
        apply_origin(&mut m, origin);
        return Ok(m);
    }

    let max_cr = (w.min(d) * 0.45).max(1e-6);
    let mut cr = match corner_radii {
        None => [0.0; 4],
        Some(CornerRadiiInput::Uniform(s)) => {
            let v = s.as_length_m()?;
            if v < 0.0 {
                return Err(RezeError::invalid("corner_radii cannot be negative"));
            }
            [v; 4]
        }
        Some(CornerRadiiInput::PerCorner(arr)) => [
            arr[0].as_length_m()?,
            arr[1].as_length_m()?,
            arr[2].as_length_m()?,
            arr[3].as_length_m()?,
        ],
    };
    for r in &mut cr {
        if *r < 0.0 {
            return Err(RezeError::invalid("corner_radii cannot be negative"));
        }
        if *r > max_cr {
            warnings.push(format!(
                "BevelWarning: corner_radius {:.3} mm clamped to {:.3} mm",
                *r * 1000.0,
                max_cr * 1000.0
            ));
            *r = max_cr;
        }
    }

    let max_rb = (h * 0.45).min(w * 0.45).min(d * 0.45);
    let rb = if rb_req > max_rb {
        warnings.push(format!(
            "BevelWarning: rim_bevel {:.3} mm clamped to {:.3} mm",
            rb_req * 1000.0,
            max_rb * 1000.0
        ));
        max_rb
    } else {
        rb_req
    };

    let arc_segs = if cr.iter().any(|&r| r > 1e-6) { 4 } else { 0 };
    let outer_2d = build_rounded_rect_xz(w, d, cr, arc_segs);
    let cr_in = cr.map(|r| (r - rb).max(0.0));
    let inner_2d = build_rounded_rect_xz(
        (w - 2.0 * rb).max(1e-5),
        (d - 2.0 * rb).max(1e-5),
        cr_in,
        arc_segs,
    );

    let hy = h * 0.5;
    let mut rings: Vec<(f64, Vec<[f64; 2]>)> = Vec::new();
    if rb > 1e-7 {
        rings.push((-hy, inner_2d.clone()));
        rings.push((-hy + rb, outer_2d.clone()));
        rings.push((hy - rb, outer_2d));
        rings.push((hy, inner_2d));
    } else {
        rings.push((-hy, outer_2d.clone()));
        rings.push((hy, outer_2d));
    }

    let slots = rings[0].1.len();
    let mut positions = Vec::new();
    let mut indices = Vec::new();

    // Map each (ring, slot) to a unique vertex index, collapsing repeated corner slots
    // onto the same u32 vertex index so sharp + rounded corners bridge cleanly without
    // duplicate vertices or zero-area triangles.
    let mut ring_vidx: Vec<Vec<u32>> = Vec::with_capacity(rings.len());
    for (y, ring) in &rings {
        let mut v_slots = Vec::with_capacity(slots);
        let mut distinct: Vec<([f64; 2], u32)> = Vec::new();
        for &[x, y2] in ring {
            let reuse = distinct
                .iter()
                .find(|(p, _)| (p[0] - x).abs() <= 1e-8 && (p[1] - y2).abs() <= 1e-8)
                .map(|(_, idx)| *idx);
            let idx = if let Some(existing) = reuse {
                existing
            } else {
                let idx = positions.len() as u32;
                positions.push(pos3(x, *y, -y2));
                distinct.push(([x, y2], idx));
                idx
            };
            v_slots.push(idx);
        }
        ring_vidx.push(v_slots);
    }

    let push_tri_non_degen = |indices: &mut Vec<[u32; 3]>, a: u32, b: u32, c: u32| {
        if a != b && b != c && c != a {
            indices.push([a, b, c]);
        }
    };

    for ri in 0..(rings.len() - 1) {
        let r0 = &ring_vidx[ri];
        let r1 = &ring_vidx[ri + 1];
        for j in 0..slots {
            let jn = (j + 1) % slots;
            let a = r0[j];
            let b = r0[jn];
            let c = r1[jn];
            let d_idx = r1[j];
            push_tri_non_degen(&mut indices, a, b, c);
            push_tri_non_degen(&mut indices, a, c, d_idx);
        }
    }

    let bot_c_idx = positions.len() as u32;
    positions.push(pos3(0.0, rings[0].0, 0.0));
    for j in 0..slots {
        let jn = (j + 1) % slots;
        push_tri_non_degen(&mut indices, bot_c_idx, ring_vidx[0][jn], ring_vidx[0][j]);
    }

    let last_ri = rings.len() - 1;
    let top_c_idx = positions.len() as u32;
    positions.push(pos3(0.0, rings[last_ri].0, 0.0));
    for j in 0..slots {
        let jn = (j + 1) % slots;
        push_tri_non_degen(
            &mut indices,
            top_c_idx,
            ring_vidx[last_ri][j],
            ring_vidx[last_ri][jn],
        );
    }

    let mut mesh = MeshData {
        uvs: vec![[0.0, 0.0]; positions.len()],
        normals: vec![[0.0, 1.0, 0.0]; positions.len()],
        positions,
        mat_slots: vec![0; indices.len()],
        indices,
        closed: true,
        ..Default::default()
    };
    crate::normals_uv::apply_project_uv(&mut mesh, reze_ops::UvMode::Box, 1.0)?;
    let mut mesh = apply_weighted_normals(&mesh, 50.0, true)?;
    apply_origin(&mut mesh, origin);
    Ok(mesh)
}
