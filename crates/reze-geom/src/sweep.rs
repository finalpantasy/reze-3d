use crate::extrude_lathe::{clean_ring_2d, fillet_ring_2d, poly_area_2d};
use crate::normals_uv::{apply_weighted_normals, recompute_smooth_normals};
use crate::ops::{merge_meshes, transform_raw};
use glam::{DMat3, DQuat, DVec3, Vec3};
use reze_types::{MeshData, RezeError, RezeResult, ScalarInput};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

fn pos3(x: f64, y: f64, z: f64) -> [f32; 3] {
    [
        if x == 0.0 { 0.0 } else { x as f32 },
        if y == 0.0 { 0.0 } else { y as f32 },
        if z == 0.0 { 0.0 } else { z as f32 },
    ]
}

/// The split rim is intentional. Smooth the walls before copying their stored
/// positions to the ends so the split also keeps the edge sharp.
fn loft_cap(mesh: &mut MeshData, first: usize, n: usize, start: bool) -> RezeResult<()> {
    use glam::DVec2;

    let rim = &mesh.positions[first..first + n];
    let point = |i: usize| Vec3::from(rim[i]).as_dvec3();
    let origin = point(0);
    let mut area = DVec3::ZERO;
    let mut center = DVec3::ZERO;
    for i in 0..n {
        let p = point(i);
        let q = point((i + 1) % n);
        if p == q {
            return Err(RezeError::invalid("loft cap has a repeated vertex"));
        }
        area += (p - origin).cross(q - origin);
        center += p;
    }
    let normal = area
        .try_normalize()
        .ok_or_else(|| RezeError::invalid("loft cap needs a section with area"))?;

    // Each end gets its own frame, including when the sections are tilted.
    let axis = if normal.x.abs() < 0.8 {
        DVec3::X
    } else {
        DVec3::Y
    };
    let v = normal.cross(axis).normalize();
    let u = v.cross(normal);
    let project = |p: DVec3| DVec2::new((p - origin).dot(u), (p - origin).dot(v));
    let mut chart: Vec<_> = (0..n).map(|i| project(point(i))).collect();
    let low = chart.iter().copied().fold(DVec2::INFINITY, DVec2::min);
    let high = chart.iter().copied().fold(DVec2::NEG_INFINITY, DVec2::max);
    let base = mesh.positions.len();
    let eps = 8.0 * f32::EPSILON as f64 * (high - low).max_element();
    let emit = |indices: &mut Vec<[u32; 3]>, a, b, c| {
        let t = if start { [a, c, b] } else { [a, b, c] };
        indices.push(t.map(|i| (base + i) as u32));
    };

    // Keep the original linear fan on star-shaped ends only when the stored
    // center sees the entire boundary in one turn. A U-channel fails this.
    let center = (center / n as f64).as_vec3();
    let mid = project(center.as_dvec3());
    let mut turns = 0;
    let fan = (0..n).all(|i| {
        let a = chart[i] - mid;
        let b = chart[(i + 1) % n] - mid;
        if a.y <= 0.0 && b.y > 0.0 {
            turns += 1;
        }
        a.perp_dot(b) > eps * (b - a).length()
    }) && turns == 1;
    mesh.positions.extend_from_within(first..first + n);
    if fan {
        chart.push(mid);
        mesh.positions.push(center.to_array());
        for i in 0..n {
            emit(&mut mesh.indices, n, i, (i + 1) % n);
        }
    } else {
        // Rotating a straight run and storing it in f32 leaves a small zigzag.
        // Prefer well-shaped ears instead of cutting slivers off that run.
        // The kernel returns indices into the original, unmodified rim.
        let polygon = chart
            .iter()
            .map(|p| manifold_rust::linalg::Vec2::new(p.x, p.y))
            .collect();
        let cuts = manifold_rust::polygon::triangulate(&vec![polygon], eps, false);
        if cuts.len() != n - 2 {
            return Err(RezeError::invalid("loft cap needs a simple outline"));
        }
        for t in cuts {
            let [a, b, c] = [t.x, t.y, t.z].map(|i| i as usize);
            if (chart[b] - chart[a]).perp_dot(chart[c] - chart[a]) <= 0.0 {
                return Err(RezeError::invalid("loft cap has a folded triangle"));
            }
            emit(&mut mesh.indices, a, b, c);
        }
    }
    let outward = if start { -normal } else { normal };
    mesh.normals
        .resize(mesh.positions.len(), outward.as_vec3().to_array());
    for p in chart {
        let uv = (p - low) / (high - low);
        let y = if start { 1.0 - uv.y } else { uv.y };
        mesh.uvs.push([uv.x as f32, y as f32]);
    }
    Ok(())
}

pub fn make_loft(sections_in: &[Vec<[ScalarInput; 3]>], closed: bool) -> RezeResult<MeshData> {
    let n_sec = sections_in.len();
    if n_sec < 2 {
        return Err(RezeError::invalid("loft requires at least 2 sections"));
    }
    let count = sections_in[0].len();
    if count < 3 {
        return Err(RezeError::invalid("loft sections must have >= 3 vertices"));
    }
    if sections_in.iter().any(|s| s.len() != count) {
        return Err(RezeError::invalid(
            "all loft sections must have equal vertex counts",
        ));
    }

    let point = |p: &[ScalarInput; 3]| -> RezeResult<_> {
        Ok(pos3(
            p[0].as_length_m()?,
            p[1].as_length_m()?,
            p[2].as_length_m()?,
        ))
    };
    // A repeated endpoint on every closed section already supplies the seam.
    let wrap = closed && point(&sections_in[0][0])? == point(&sections_in[0][count - 1])?;
    let ring_len = count - usize::from(wrap);
    if ring_len < 3 {
        return Err(RezeError::invalid(
            "loft sections must have >= 3 unique vertices",
        ));
    }
    let capacity = (ring_len + 1)
        .checked_mul(n_sec + if closed { 2 } else { 0 })
        .filter(|&n| n < u32::MAX as usize)
        .ok_or_else(|| RezeError::geom("loft exceeds the mesh index limit"))?;
    let mut positions = Vec::with_capacity(capacity);
    let mut uvs = Vec::with_capacity(capacity);
    let mut indices = Vec::with_capacity(2 * ring_len * (n_sec - 1 + usize::from(closed)));

    for (si, sec) in sections_in.iter().enumerate() {
        let v = si as f32 / (n_sec - 1) as f32;
        let start = positions.len();
        for (j, p) in sec[..ring_len].iter().enumerate() {
            positions.push(point(p)?);
            uvs.push([j as f32 / ring_len as f32, v]);
        }
        if closed {
            let last = if wrap {
                point(&sec[count - 1])?
            } else {
                positions[start + ring_len - 1]
            };
            if wrap != (positions[start] == last) {
                return Err(RezeError::invalid(
                    "loft sections disagree on repeating the first vertex",
                ));
            }
        }
        positions.push(positions[start]);
        uvs.push([1.0, v]);
    }

    let stride = (ring_len + 1) as u32;
    for si in 0..(n_sec - 1) {
        let r0 = si as u32 * stride;
        let r1 = (si + 1) as u32 * stride;
        for j in 0..ring_len as u32 {
            let a = r0 + j;
            let b = r0 + j + 1;
            let c = r1 + j + 1;
            let d = r1 + j;
            indices.push([a, b, c]);
            indices.push([a, c, d]);
        }
    }

    let mut mesh = MeshData {
        positions,
        indices,
        uvs,
        closed,
        ..Default::default()
    };
    recompute_smooth_normals(&mut mesh);
    if closed {
        let walls = mesh.positions.len();
        let begin = mesh.indices.len();
        loft_cap(&mut mesh, 0, ring_len, true)?;
        loft_cap(&mut mesh, (n_sec - 1) * (ring_len + 1), ring_len, false)?;
        if mesh.signed_volume() < 0.0 {
            for tri in &mut mesh.indices {
                tri.swap(1, 2);
            }
            for normal in &mut mesh.normals {
                *normal = normal.map(|v| -v);
            }
            for uv in &mut mesh.uvs[walls..] {
                uv[1] = 1.0 - uv[1];
            }
        }
        for t in &mesh.indices[begin..] {
            let [a, b, c] = t.map(|i| glam::DVec2::from(mesh.uvs[i as usize].map(f64::from)));
            if (b - a).perp_dot(c - a) <= 0.0 {
                return Err(RezeError::invalid(
                    "loft cap loses a triangle at UV precision",
                ));
            }
        }
    }
    mesh.mat_slots = vec![0; mesh.indices.len()];
    Ok(mesh)
}

// In the plane of a cross section's radius and the path tangent, the two
// adjacent wall directions are (ds, dr). Bisect their angles so adding a
// sample to one straight span does not change the shading at the join.
fn tube_taper(
    path: &[DVec3],
    radii: &[f64],
    tangents: &[DVec3],
    i: usize,
    looped: bool,
) -> Option<(glam::DVec2, DVec3)> {
    let last = path.len() - 1;
    let prev = if looped && i == 0 {
        last - 1
    } else {
        i.saturating_sub(1)
    };
    let next = if looped && i == last {
        1
    } else {
        (i + 1).min(last)
    };
    if radii[prev] == radii[i] && radii[i] == radii[next] {
        return None;
    }
    let span = |a: usize, b: usize| {
        glam::DVec2::new(path[b].distance(path[a]), radii[b] - radii[a]).normalize_or_zero()
    };
    let slope = span(prev, i) + span(i, next);
    if slope.y == 0.0 {
        return None;
    }
    // The chord is nonzero by the tangent check. In a transported frame a
    // bend shortens the inside wall by r * curvature relative to the axis.
    let bend = (tangents[next] - tangents[prev]) * (radii[i] / path[next].distance(path[prev]));
    Some((slope, bend))
}

// At a tight elbow the sampled wall can lean much further than its smooth
// approximation. Limit just the affected corners against their actual faces.
fn limit_tube_normals(
    positions: &[[f32; 3]],
    normals: &mut [[f32; 3]],
    walls: &[[u32; 3]],
    frames: &[(DVec3, DVec3, DVec3)],
    ring: &[(f64, f64)],
    looped: bool,
) {
    let stride = ring.len();
    let sides = stride - 1;
    let last = frames.len() - 1;
    for triangle in walls {
        let [a, b, c] = triangle.map(|k| Vec3::from(positions[k as usize]));
        let face = (b - a).cross(c - a);
        for &corner in triangle {
            let k = corner as usize;
            let normal = Vec3::from(normals[k]);
            if face.dot(normal) >= 0.0 {
                continue;
            }
            let i = k / stride;
            let j = k % stride % sides;
            let (t, nf, bf) = frames[i];
            let radial = nf * ring[j].0 + bf * ring[j].1;

            // Each face puts one bound on q in radial + q * tangent.
            let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
            let mut bound = |index: usize| {
                let [a, b, c] = walls[index].map(|v| Vec3::from(positions[v as usize]).as_dvec3());
                let f = (b - a).cross(c - a);
                let (r, s) = (f.dot(radial), f.dot(t));
                if s > 0.0 {
                    lo = lo.max(-r / s);
                } else if s < 0.0 {
                    hi = hi.min(-r / s);
                } else if r < 0.0 {
                    lo = f64::INFINITY;
                    hi = f64::NEG_INFINITY;
                }
            };
            // Three triangles in each adjacent strip, including both UV seams.
            let left = (j + sides - 1) % sides;
            if i > 0 || looped {
                let row = if i == 0 { last } else { i } - 1;
                let base = 2 * row * sides;
                bound(base + 2 * left);
                bound(base + 2 * left + 1);
                bound(base + 2 * j + 1);
            }
            if i < last || looped {
                let base = 2 * (i % last) * sides;
                bound(base + 2 * left);
                bound(base + 2 * j);
                bound(base + 2 * j + 1);
            }
            // If the wall folds over itself there may be no common direction.
            let fixed = if lo <= hi {
                let n = normal.as_dvec3();
                let q = n.dot(t) / n.dot(radial).max(f64::EPSILON);
                (radial + t * q.clamp(lo, hi)).normalize().as_vec3()
            } else {
                radial.as_vec3().normalize()
            };
            let mut set = |row: usize| {
                normals[row * stride + j] = fixed.to_array();
                if j == 0 {
                    normals[row * stride + sides] = fixed.to_array();
                }
            };
            set(i);
            if looped && (i == 0 || i == last) {
                set(last - i);
            }
        }
    }
}

/// Sweep a circular profile along a 3D path using rotation-minimizing Bishop frames
/// (double-reflection method, preventing Frenet twist flips).
pub fn make_tube(
    path_in: &[[ScalarInput; 3]],
    radii_in: &[ScalarInput],
    radial_segs: u32,
    cap_ends: bool,
) -> RezeResult<MeshData> {
    if path_in.len() < 2 {
        return Err(RezeError::invalid("tube path requires >= 2 points"));
    }
    let radial_segs = radial_segs.max(4);
    let mut path: Vec<DVec3> = Vec::with_capacity(path_in.len());
    let mut kept_indices: Vec<usize> = Vec::with_capacity(path_in.len());
    for (idx, pt) in path_in.iter().enumerate() {
        let p = DVec3::new(
            pt[0].as_length_m()?,
            pt[1].as_length_m()?,
            pt[2].as_length_m()?,
        );
        if let Some(prev) = path.last() {
            if (*prev - p).length() < 1e-8 {
                continue;
            }
        }
        path.push(p);
        kept_indices.push(idx);
    }
    if path.len() < 2 {
        return Err(RezeError::invalid("tube path must have >= 2 distinct points"));
    }

    let mut radii = Vec::with_capacity(path.len());
    if radii_in.len() == 1 {
        let r = radii_in[0].as_length_m()?;
        if !r.is_finite() || r <= 0.0 {
            return Err(RezeError::invalid("tube radius must be positive"));
        }
        radii.resize(path.len(), r);
    } else if radii_in.len() == path_in.len() {
        let mut parsed_radii = Vec::with_capacity(radii_in.len());
        for rv in radii_in {
            let r = rv.as_length_m()?;
            if !r.is_finite() || r <= 0.0 {
                return Err(RezeError::invalid("tube radii must be positive"));
            }
            parsed_radii.push(r);
        }
        for &idx in &kept_indices {
            radii.push(parsed_radii[idx]);
        }
    } else {
        return Err(RezeError::invalid(
            "tube radii must have length 1 or equal to path length",
        ));
    }

    let n = path.len();
    // A path that comes back to its first point is a loop: no caps, ends joined.
    let looped = n >= 4
        && (path[n - 1] - path[0]).length() < 1e-6
        && (radii[n - 1] - radii[0]).abs() < 1e-9;
    if looped {
        path[n - 1] = path[0];
        radii[n - 1] = radii[0];
    }
    let cap_ends = cap_ends && !looped;
    let mut tangents = Vec::with_capacity(n);
    for i in 0..n {
        let t = if looped && (i == 0 || i == n - 1) {
            (path[1] - path[n - 2]) * 0.5
        } else if i == 0 {
            path[1] - path[0]
        } else if i == n - 1 {
            path[n - 1] - path[n - 2]
        } else {
            (path[i + 1] - path[i - 1]) * 0.5
        };
        let len = t.length();
        if len < 1e-9 {
            return Err(RezeError::geom("degenerate tangent along tube path"));
        }
        tangents.push(t / len);
    }

    // Initial Bishop frame (T0, N0, B0)
    let t0 = tangents[0];
    let ref_axis = if t0.x.abs() < 0.8 {
        DVec3::X
    } else {
        DVec3::Y
    };
    let mut n_frame = (ref_axis - t0 * t0.dot(ref_axis)).normalize();
    let mut b_frame = t0.cross(n_frame).normalize();

    let mut frames: Vec<(DVec3, DVec3, DVec3)> = Vec::with_capacity(n);
    frames.push((t0, n_frame, b_frame));

    // Double-reflection parallel transport
    for i in 0..(n - 1) {
        let t_i = tangents[i];
        let t_next = tangents[i + 1];
        let v1 = path[i + 1] - path[i];
        let c1 = v1.length_squared();
        let (r_l, t_l) = if c1 > 1e-16 {
            let r_l = n_frame - v1 * (2.0 / c1 * v1.dot(n_frame));
            let t_l = t_i - v1 * (2.0 / c1 * v1.dot(t_i));
            (r_l, t_l)
        } else {
            (n_frame, t_i)
        };
        let v2 = t_next - t_l;
        let c2 = v2.length_squared();
        let n_next = if c2 > 1e-16 {
            (r_l - v2 * (2.0 / c2 * v2.dot(r_l))).normalize()
        } else {
            (r_l - t_next * t_next.dot(r_l)).normalize()
        };
        let b_next = t_next.cross(n_next).normalize();
        n_frame = n_next;
        b_frame = b_next;
        frames.push((t_next, n_frame, b_frame));
    }

    let mut arc_len = vec![0.0; n];
    for i in 1..n {
        arc_len[i] = arc_len[i - 1] + (path[i] - path[i - 1]).length();
    }
    let total_len = arc_len[n - 1].max(1e-6);

    if looped {
        // Spread the leftover twist along the loop so the last ring lands on the first.
        let (_, n0, b0) = frames[0];
        let end = frames[n - 1].1;
        let twist = end.dot(b0).atan2(end.dot(n0));
        for i in 1..n - 1 {
            let (t, nf, bf) = frames[i];
            let (sin, cos) = (-twist * arc_len[i] / total_len).sin_cos();
            frames[i] = (t, nf * cos + bf * sin, bf * cos - nf * sin);
        }
        frames[n - 1] = frames[0];
    }

    let sides = u128::from(radial_segs);
    let caps = u128::from(cap_ends);
    let mut mesh = crate::primitives::primitive_mesh(
        (n as u128 + 2 * caps) * (sides + 1),
        2 * sides * (n as u128 - 1 + caps),
    )?;
    mesh.closed = cap_ends || looped;
    let ring = crate::primitives::circle_samples(radial_segs)?;
    let MeshData {
        positions,
        normals,
        uvs,
        indices,
        ..
    } = &mut mesh;

    for i in 0..n {
        let p = path[i];
        let r = radii[i];
        let (t, nf, bf) = frames[i];
        let taper = tube_taper(&path, &radii, &tangents, i, looped);
        let v_uv = (arc_len[i] / total_len) as f32;
        for (j, &(cos, sin)) in ring.iter().enumerate() {
            let radial = nf * cos + bf * sin;
            let vp = p + radial * r;
            positions.push(pos3(vp.x, vp.y, vp.z));
            let normal = if let Some((slope, bend)) = taper {
                // A fold can exhaust the inside span. Never turn it inside out.
                let run = slope.x * (1.0 - bend.dot(radial)).max(0.0);
                (radial * run - t * slope.y).normalize().as_vec3()
            } else {
                radial.as_vec3().normalize()
            };
            normals.push(normal.to_array());
            uvs.push([j as f32 / radial_segs as f32, v_uv]);
        }
    }

    let stride = radial_segs + 1;
    for i in 0..(n as u32 - 1) {
        let r0 = i * stride;
        let r1 = (i + 1) * stride;
        for j in 0..radial_segs {
            let a = r0 + j;
            let b = r0 + j + 1;
            let c = r1 + j + 1;
            let d = r1 + j;
            // (nf x bf = t): as theta goes + and i goes +, (b - a) ~ bf, (d - a) ~ +t -> bf x t = +nf (outward!)
            //Wait: (b - a) x (d - a) = (angle+) x (t+) = (-nf*sin + bf*cos) x t.
            // At th=0: bf x t = nf (since t x nf = bf => bf x t = nf!). So (a, b, c) & (a, c, d) is outward!
            indices.push([a, b, c]);
            indices.push([a, c, d]);
        }
    }

    if n > 2 && radii.windows(2).any(|r| r[0] != r[1]) {
        limit_tube_normals(positions, normals, indices, &frames, &ring, looped);
    }
    if cap_ends {
        for i in [0, n - 1] {
            let normal = if i == 0 { -tangents[i] } else { tangents[i] };
            let normal = normal.as_vec3().normalize().to_array();
            let center = positions.len() as u32;
            let p = path[i];
            positions.push(pos3(p.x, p.y, p.z));
            normals.push(normal);
            uvs.push([0.5, 0.5]);

            // Copy the wall rim exactly but keep the cap normal and UV split.
            let rim = i * stride as usize;
            for (j, &(cos, sin)) in ring[..radial_segs as usize].iter().enumerate() {
                positions.push(positions[rim + j]);
                normals.push(normal);
                uvs.push([0.5 + 0.5 * cos as f32, 0.5 + 0.5 * sin as f32]);
            }
            for j in 0..radial_segs {
                let a = center + 1 + j;
                let b = center + 1 + (j + 1) % radial_segs;
                indices.push(if i == 0 {
                    [center, b, a]
                } else {
                    [center, a, b]
                });
            }
        }
    }
    Ok(mesh)
}

fn catmull_rom_centripetal(p0: DVec3, p1: DVec3, p2: DVec3, p3: DVec3, u: f64) -> DVec3 {
    let d01 = p0.distance(p1).sqrt().max(1e-5);
    let d12 = p1.distance(p2).sqrt().max(1e-5);
    let d23 = p2.distance(p3).sqrt().max(1e-5);
    let t0 = 0.0;
    let t1 = t0 + d01;
    let t2 = t1 + d12;
    let t3 = t2 + d23;
    let t = t1 + u.clamp(0.0, 1.0) * (t2 - t1);

    let lerp_t = |a: DVec3, b: DVec3, ta: f64, tb: f64| -> DVec3 {
        let denom = tb - ta;
        if denom.abs() < 1e-12 {
            a
        } else {
            a * ((tb - t) / denom) + b * ((t - ta) / denom)
        }
    };
    let a1 = lerp_t(p0, p1, t0, t1);
    let a2 = lerp_t(p1, p2, t1, t2);
    let a3 = lerp_t(p2, p3, t2, t3);
    let b1 = lerp_t(a1, a2, t0, t2);
    let b2 = lerp_t(a2, a3, t1, t3);
    lerp_t(b1, b2, t1, t2)
}

fn sample_catmull_rom_polyline(
    ctrl: &[DVec3],
    closed_curve: bool,
    sub_per_seg: usize,
) -> Vec<DVec3> {
    let n = ctrl.len();
    if n < 2 {
        return ctrl.to_vec();
    }
    if n == 2 && !closed_curve {
        let steps = sub_per_seg.max(4);
        return (0..=steps)
            .map(|k| ctrl[0].lerp(ctrl[1], k as f64 / steps as f64))
            .collect();
    }

    let mut dense = Vec::new();
    let steps = sub_per_seg.max(4);
    if closed_curve {
        for seg in 0..n {
            let p0 = ctrl[(seg + n - 1) % n];
            let p1 = ctrl[seg];
            let p2 = ctrl[(seg + 1) % n];
            let p3 = ctrl[(seg + 2) % n];
            for k in 0..steps {
                let u = k as f64 / steps as f64;
                dense.push(catmull_rom_centripetal(p0, p1, p2, p3, u));
            }
        }
    } else {
        let p_pre = ctrl[0] * 2.0 - ctrl[1];
        let p_post = ctrl[n - 1] * 2.0 - ctrl[n - 2];
        for seg in 0..(n - 1) {
            let p0 = if seg == 0 { p_pre } else { ctrl[seg - 1] };
            let p1 = ctrl[seg];
            let p2 = ctrl[seg + 1];
            let p3 = if seg + 2 >= n { p_post } else { ctrl[seg + 2] };
            for k in 0..steps {
                let u = k as f64 / steps as f64;
                dense.push(catmull_rom_centripetal(p0, p1, p2, p3, u));
            }
        }
        dense.push(ctrl[n - 1]);
    }
    dense
}

fn resample_polyline_uniform(
    dense: &[DVec3],
    target_count: usize,
    closed_curve: bool,
) -> (Vec<DVec3>, Vec<f64>, f64) {
    let m = dense.len();
    if m < 2 || target_count < 2 {
        return (dense.to_vec(), vec![0.0; dense.len()], 0.0);
    }
    let segs = if closed_curve { m } else { m - 1 };
    let mut cum = Vec::with_capacity(segs + 1);
    cum.push(0.0);
    for i in 0..segs {
        let a = dense[i];
        let b = dense[(i + 1) % m];
        cum.push(cum[i] + a.distance(b));
    }
    let total_len = cum[segs].max(1e-9);

    let mut out = Vec::with_capacity(target_count);
    let mut out_s = Vec::with_capacity(target_count);
    let denom = if closed_curve {
        target_count as f64
    } else {
        (target_count - 1) as f64
    };
    let mut cursor = 0usize;
    for i in 0..target_count {
        let target_s = if !closed_curve && i == target_count - 1 {
            total_len
        } else {
            (i as f64 / denom) * total_len
        };
        while cursor + 1 < segs && cum[cursor + 1] < target_s {
            cursor += 1;
        }
        let s0 = cum[cursor];
        let s1 = cum[cursor + 1];
        let frac = if (s1 - s0) > 1e-12 {
            ((target_s - s0) / (s1 - s0)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let p = dense[cursor].lerp(dense[(cursor + 1) % m], frac);
        out.push(p);
        out_s.push(target_s);
    }
    (out, out_s, total_len)
}

fn compute_bishop_frames(
    pts: &[DVec3],
    arc_len: &[f64],
    total_len: f64,
    closed_curve: bool,
) -> RezeResult<Vec<(DVec3, DVec3, DVec3)>> {
    let n = pts.len();
    if n < 2 {
        return Err(RezeError::geom("spine requires >= 2 points"));
    }
    let mut tangents = Vec::with_capacity(n);
    for i in 0..n {
        let t = if closed_curve {
            let prev = pts[(i + n - 1) % n];
            let next = pts[(i + 1) % n];
            next - prev
        } else if i == 0 {
            pts[1] - pts[0]
        } else if i == n - 1 {
            pts[n - 1] - pts[n - 2]
        } else {
            let d1 = (pts[i] - pts[i - 1]).normalize_or_zero();
            let d2 = (pts[i + 1] - pts[i]).normalize_or_zero();
            let avg = d1 + d2;
            if avg.length_squared() > 1e-12 {
                avg
            } else {
                pts[i + 1] - pts[i - 1]
            }
        };
        let len = t.length();
        if len < 1e-11 {
            return Err(RezeError::geom("degenerate tangent along spline"));
        }
        tangents.push(t / len);
    }

    let t0 = tangents[0];
    let ref_axis = if t0.x.abs() < 0.8 {
        DVec3::X
    } else {
        DVec3::Y
    };
    let mut n_frame = (ref_axis - t0 * t0.dot(ref_axis)).normalize();
    let mut b_frame = t0.cross(n_frame).normalize();
    let n0 = n_frame;
    let b0 = b_frame;

    let mut frames = Vec::with_capacity(n);
    frames.push((t0, n_frame, b_frame));

    let transport = |p_cur: DVec3, p_nxt: DVec3, t_cur: DVec3, t_nxt: DVec3, nf: DVec3| -> (DVec3, DVec3) {
        let v1 = p_nxt - p_cur;
        let c1 = v1.length_squared();
        let (r_l, t_l) = if c1 > 1e-16 {
            let r_l = nf - v1 * (2.0 / c1 * v1.dot(nf));
            let t_l = t_cur - v1 * (2.0 / c1 * v1.dot(t_cur));
            (r_l, t_l)
        } else {
            (nf, t_cur)
        };
        let v2 = t_nxt - t_l;
        let c2 = v2.length_squared();
        let n_next = if c2 > 1e-16 {
            (r_l - v2 * (2.0 / c2 * v2.dot(r_l))).normalize()
        } else {
            (r_l - t_nxt * t_nxt.dot(r_l)).normalize()
        };
        let b_next = t_nxt.cross(n_next).normalize();
        (n_next, b_next)
    };

    for i in 0..(n - 1) {
        let (nn, bn) = transport(pts[i], pts[i + 1], tangents[i], tangents[i + 1], n_frame);
        n_frame = nn;
        b_frame = bn;
        frames.push((tangents[i + 1], n_frame, b_frame));
    }

    if closed_curve {
        // Close holonomy twist smoothly around loop so end frame matches start frame.
        let (n_end, _) = transport(pts[n - 1], pts[0], tangents[n - 1], tangents[0], n_frame);
        let holonomy = n_end.dot(b0).atan2(n_end.dot(n0));
        if holonomy.abs() > 1e-7 && total_len > 1e-9 {
            for i in 0..n {
                let corr = -holonomy * (arc_len[i] / total_len);
                let (s, c) = corr.sin_cos();
                let (t, nf, bf) = frames[i];
                let n_rot = (nf * c + bf * s).normalize();
                let b_rot = t.cross(n_rot).normalize();
                frames[i] = (t, n_rot, b_rot);
            }
        }
    }

    Ok(frames)
}

fn interp_scale(scales: &[[f64; 2]], t: f64) -> [f64; 2] {
    if scales.is_empty() {
        return [1.0, 1.0];
    }
    if scales.len() == 1 {
        return scales[0];
    }
    let u = t.clamp(0.0, 1.0) * (scales.len() - 1) as f64;
    let idx = (u.floor() as usize).min(scales.len() - 2);
    let frac = u - idx as f64;
    [
        scales[idx][0] + (scales[idx + 1][0] - scales[idx][0]) * frac,
        scales[idx][1] + (scales[idx + 1][1] - scales[idx][1]) * frac,
    ]
}

fn interp_twist_deg(twists: &[f64], t: f64) -> f64 {
    if twists.is_empty() {
        return 0.0;
    }
    if twists.len() == 1 {
        return twists[0] * t.clamp(0.0, 1.0);
    }
    let u = t.clamp(0.0, 1.0) * (twists.len() - 1) as f64;
    let idx = (u.floor() as usize).min(twists.len() - 2);
    let frac = u - idx as f64;
    twists[idx] + (twists[idx + 1] - twists[idx]) * frac
}

#[allow(clippy::too_many_arguments)]
pub fn make_sweep_profile(
    profile_in: &[[ScalarInput; 2]],
    path_in: &[[ScalarInput; 3]],
    scales: &[[f64; 2]],
    twists_deg: &[f64],
    curve_samples: u32,
    cap_ends: bool,
    corner_fillet: Option<f64>,
    fillet_segs: u32,
    closed_curve: bool,
) -> RezeResult<MeshData> {
    for &[sx, sy] in scales {
        if !sx.is_finite() || !sy.is_finite() || sx <= 0.0 || sy <= 0.0 {
            return Err(RezeError::invalid(
                "sweep_profile scales must be positive and finite",
            ));
        }
    }
    for &tw in twists_deg {
        if !tw.is_finite() {
            return Err(RezeError::invalid("sweep_profile twists_deg must be finite"));
        }
    }
    if let Some(cf) = corner_fillet {
        if !cf.is_finite() || cf < 0.0 {
            return Err(RezeError::invalid(
                "sweep_profile corner_fillet must be non-negative and finite",
            ));
        }
    }

    let mut base_profile = clean_ring_2d(profile_in)?;
    if poly_area_2d(&base_profile) < 0.0 {
        base_profile.reverse();
    }
    if poly_area_2d(&base_profile).abs() < 1e-12 {
        return Err(RezeError::invalid("sweep_profile profile has zero area"));
    }
    if let Some(cf) = corner_fillet {
        if cf > 1e-9 {
            let (filleted, _) = fillet_ring_2d(&base_profile, cf, fillet_segs.max(1));
            base_profile = filleted;
        }
    }

    let mut ctrl: Vec<DVec3> = Vec::with_capacity(path_in.len());
    for pt in path_in {
        let p = DVec3::new(
            pt[0].as_length_m()?,
            pt[1].as_length_m()?,
            pt[2].as_length_m()?,
        );
        if let Some(prev) = ctrl.last() {
            if prev.distance(p) < 1e-8 {
                continue;
            }
        }
        ctrl.push(p);
    }
    if closed_curve && ctrl.len() >= 2 && ctrl.first().unwrap().distance(*ctrl.last().unwrap()) < 1e-7 {
        ctrl.pop();
    }
    if closed_curve && ctrl.len() < 3 {
        return Err(RezeError::invalid(
            "sweep_profile closed_curve requires >= 3 distinct path points",
        ));
    }
    if ctrl.len() < 2 {
        return Err(RezeError::invalid(
            "sweep_profile path requires >= 2 distinct points",
        ));
    }

    // A closed path reuses the first spine frame at t=1. Its actual
    // transformed cross section must also close, including cyclic matches
    // for symmetric profiles (for example a rectangle turned 180 degrees).
    if closed_curve {
        let start_scale = interp_scale(scales, 0.0);
        let end_scale = interp_scale(scales, 1.0);
        let start_twist = interp_twist_deg(twists_deg, 0.0).to_radians();
        let end_twist = interp_twist_deg(twists_deg, 1.0).to_radians();
        if start_scale != end_scale || start_twist != end_twist {
            let transformed = |scale: [f64; 2], twist: f64| -> Vec<[f64; 2]> {
                let (st, ct) = twist.sin_cos();
                base_profile.iter().map(|p| {
                    let xs = p[0] * scale[0];
                    let ys = p[1] * scale[1];
                    [xs * ct - ys * st, xs * st + ys * ct]
                }).collect()
            };
            let start = transformed(start_scale, start_twist);
            let end = transformed(end_scale, end_twist);
            // Match actual polygon vertices in local f64 coordinates, not a
            // world-space rounded position or merely the raw scale/twist.
            let finite = start.iter().chain(&end).flatten().all(|v| v.is_finite());
            let mut lo = [f64::INFINITY; 2];
            let mut hi = [f64::NEG_INFINITY; 2];
            for p in start.iter().chain(&end) {
                for c in 0..2 {
                    lo[c] = lo[c].min(p[c]);
                    hi[c] = hi[c].max(p[c]);
                }
            }
            let span = (hi[0] - lo[0]).max(hi[1] - lo[1]);
            let magnitude = lo.into_iter().chain(hi).map(f64::abs).fold(0.0, f64::max);
            // Scale with section size; allow only f64 arithmetic roundoff,
            // not a fixed world-unit gap that would swallow tiny sections.
            let tolerance = span * 1e-10 + magnitude * (16.0 * f64::EPSILON);
            let near = |a: [f64; 2], b: [f64; 2]| -> bool {
                (a[0] - b[0]).abs() <= tolerance && (a[1] - b[1]).abs() <= tolerance
            };
            let m = start.len();
            let closes = finite && tolerance.is_finite() && (0..m).any(|shift| {
                near(end[0], start[shift]) &&
                    (1..m).all(|j| near(end[j], start[(j + shift) % m]))
            });
            if !closes {
                return Err(RezeError::invalid(
                    "sweep_profile closed_curve requires matching start/end cross sections; adjust endpoint scale or twist, or use an open curve",
                ));
            }
        }
    }

    let samples = curve_samples.max(if closed_curve { 12 } else { 4 }) as usize;
    let dense = sample_catmull_rom_polyline(&ctrl, closed_curve, 16);
    let (spine, arc_len, total_len) = resample_polyline_uniform(&dense, samples, closed_curve);
    let frames = compute_bishop_frames(&spine, &arc_len, total_len, closed_curve)?;

    let m = base_profile.len();
    let mut prof_s = Vec::with_capacity(m + 1);
    prof_s.push(0.0);
    for j in 0..m {
        let a = base_profile[j];
        let b = base_profile[(j + 1) % m];
        let ds = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        prof_s.push(prof_s[j] + ds);
    }
    let prof_perim = prof_s[m].max(1e-9);

    let mut positions = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();

    let n = spine.len();
    let ring_count = if closed_curve { n + 1 } else { n };
    for ring_idx in 0..ring_count {
        let i = ring_idx % n;
        let t_param = if closed_curve {
            ring_idx as f64 / n as f64
        } else {
            (arc_len[i] / total_len).clamp(0.0, 1.0)
        };
        let [sx, sy] = interp_scale(scales, t_param);
        let twist_rad = interp_twist_deg(twists_deg, t_param).to_radians();
        let (st, ct) = twist_rad.sin_cos();
        let (_t, nf, bf) = frames[i];
        let v_uv = t_param as f32;

        for j in 0..=m {
            let p2 = base_profile[j % m];
            let xs = p2[0] * sx;
            let ys = p2[1] * sy;
            let xr = xs * ct - ys * st;
            let yr = xs * st + ys * ct;
            let vp = spine[i] + nf * xr + bf * yr;
            positions.push(pos3(vp.x, vp.y, vp.z));
            uvs.push([(prof_s[j] / prof_perim) as f32, v_uv]);
        }
    }

    let stride = (m + 1) as u32;
    for r in 0..(ring_count - 1) as u32 {
        let r0 = r * stride;
        let r1 = (r + 1) * stride;
        for j in 0..m as u32 {
            let a = r0 + j;
            let b = r0 + j + 1;
            let c = r1 + j + 1;
            let d = r1 + j;
            indices.push([a, b, c]);
            indices.push([a, c, d]);
        }
    }

    if !closed_curve && cap_ends {
        let mut flat = Vec::with_capacity(m * 2);
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for p in &base_profile {
            flat.push(p[0]);
            flat.push(p[1]);
            min_x = min_x.min(p[0]);
            max_x = max_x.max(p[0]);
            min_y = min_y.min(p[1]);
            max_y = max_y.max(p[1]);
        }
        let span_x = (max_x - min_x).max(1e-6);
        let span_y = (max_y - min_y).max(1e-6);
        let tris = earcutr::earcut(&flat, &[], 2)
            .map_err(|e| RezeError::geom(format!("sweep_profile cap earcut failed: {e:?}")))?;

        let mut emit_cap = |ring_i: usize, t_param: f64, flip: bool| {
            let [sx, sy] = interp_scale(scales, t_param);
            let twist_rad = interp_twist_deg(twists_deg, t_param).to_radians();
            let (st, ct) = twist_rad.sin_cos();
            let (_t, nf, bf) = frames[ring_i];
            let base = positions.len() as u32;
            for p2 in &base_profile {
                let xs = p2[0] * sx;
                let ys = p2[1] * sy;
                let xr = xs * ct - ys * st;
                let yr = xs * st + ys * ct;
                let vp = spine[ring_i] + nf * xr + bf * yr;
                positions.push(pos3(vp.x, vp.y, vp.z));
                uvs.push([
                    ((p2[0] - min_x) / span_x) as f32,
                    ((p2[1] - min_y) / span_y) as f32,
                ]);
            }
            for tri in tris.chunks_exact(3) {
                let a = base_profile[tri[0]];
                let b = base_profile[tri[1]];
                let c = base_profile[tri[2]];
                let cross = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
                let ccw = cross >= 0.0;
                if ccw ^ flip {
                    indices.push([
                        base + tri[0] as u32,
                        base + tri[1] as u32,
                        base + tri[2] as u32,
                    ]);
                } else {
                    indices.push([
                        base + tri[0] as u32,
                        base + tri[2] as u32,
                        base + tri[1] as u32,
                    ]);
                }
            }
        };

        emit_cap(0, 0.0, true);
        emit_cap(n - 1, 1.0, false);
    }

    let is_closed = closed_curve || cap_ends;
    let mut mesh = MeshData {
        normals: vec![[0.0, 1.0, 0.0]; positions.len()],
        positions,
        uvs,
        mat_slots: vec![0; indices.len()],
        indices,
        closed: is_closed,
        ..Default::default()
    };
    if is_closed && mesh.signed_volume() < 0.0 {
        for tri in &mut mesh.indices {
            tri.swap(1, 2);
        }
    }
    apply_weighted_normals(&mesh, 45.0, true)
}

pub struct CableSpine {
    pub points: Vec<DVec3>,
    pub frames: Vec<(DVec3, DVec3, DVec3)>,
    pub arc_len: Vec<f64>,
    pub total_len: f64,
    pub eff_min_bend: f64,
    pub fitting_len: f64,
}

impl CableSpine {
    /// Sample position and orthonormal Bishop frame `(T, N, B)` at normalized arc-length `t in [0, 1]`.
    pub fn sample_at_t(&self, t: f64) -> (DVec3, DVec3, DVec3, DVec3) {
        let tc = t.clamp(0.0, 1.0);
        let target_s = tc * self.total_len;
        let n = self.points.len();
        let mut idx = 0usize;
        while idx + 1 < n && self.arc_len[idx + 1] < target_s {
            idx += 1;
        }
        if idx + 1 >= n {
            let (t_v, n_v, b_v) = self.frames[n - 1];
            return (self.points[n - 1], t_v, n_v, b_v);
        }
        let s0 = self.arc_len[idx];
        let s1 = self.arc_len[idx + 1];
        let frac = if (s1 - s0) > 1e-12 {
            ((target_s - s0) / (s1 - s0)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let p = self.points[idx].lerp(self.points[idx + 1], frac);
        let (t0, n0, _b0) = self.frames[idx];
        let (t1, n1, _b1) = self.frames[idx + 1];
        let tv = t0.lerp(t1, frac).normalize();
        let nv_raw = n0.lerp(n1, frac);
        let nv = (nv_raw - tv * tv.dot(nv_raw)).normalize_or_zero();
        let nv = if nv.length_squared() < 1e-12 { n0 } else { nv };
        let bv = tv.cross(nv).normalize();
        (p, tv, nv, bv)
    }
}

fn round_control_corners_3d(pts: &[DVec3], bend_r: f64) -> Vec<DVec3> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let mut out = Vec::with_capacity(pts.len() * 2);
    out.push(pts[0]);
    for i in 1..(pts.len() - 1) {
        let p_prev = pts[i - 1];
        let p = pts[i];
        let p_next = pts[i + 1];
        let u = p_prev - p;
        let v = p_next - p;
        let lu = u.length();
        let lv = v.length();
        if lu < 1e-7 || lv < 1e-7 {
            out.push(p);
            continue;
        }
        let d1 = u / lu;
        let d2 = v / lv;
        let alpha = d1.dot(d2).clamp(-1.0, 1.0).acos();
        if alpha > PI - 0.12 || alpha < 1e-3 {
            out.push(p);
            continue;
        }
        let t_req = bend_r / (alpha * 0.5).tan();
        let t = t_req.min(lu * 0.42).min(lv * 0.42);
        if t > 1e-5 {
            out.push(p + d1 * t);
            let mid = (p + d1 * t).lerp(p + d2 * t, 0.5);
            let b = (d1 + d2).normalize_or_zero();
            let r_eff = t * (alpha * 0.5).tan();
            let dist_c = r_eff.hypot(t);
            if b.length_squared() > 0.5 {
                let c = p + b * dist_c;
                let dir_mid = (mid - c).normalize_or_zero();
                out.push(c + dir_mid * r_eff);
            }
            out.push(p + d2 * t);
        } else {
            out.push(p);
        }
    }
    out.push(*pts.last().unwrap());
    out
}

fn menger_curvature(a: DVec3, b: DVec3, c: DVec3) -> f64 {
    let ab = a.distance(b);
    let bc = b.distance(c);
    let ac = a.distance(c);
    let denom = ab * bc * ac;
    if denom < 1e-18 {
        return 0.0;
    }
    let area2 = (b - a).cross(c - a).length();
    (2.0 * area2) / denom
}

fn relax_min_bend_radius(pts: &mut Vec<DVec3>, min_bend_r: f64, lock_end_tangents: bool) {
    let kappa_max = 1.0 / min_bend_r.max(1e-6);
    let n = pts.len();
    if n < 3 {
        return;
    }
    let start_i = if lock_end_tangents && n >= 5 { 2 } else { 1 };
    let end_i = if lock_end_tangents && n >= 5 { n - 2 } else { n - 1 };

    let mut next = pts.clone();
    for iter in 0..240 {
        let mut max_k = 0.0f64;
        for i in 1..(n - 1) {
            max_k = max_k.max(menger_curvature(pts[i - 1], pts[i], pts[i + 1]));
        }
        if max_k <= kappa_max * 1.005 {
            break;
        }
        for i in start_i..end_i {
            let k = menger_curvature(pts[i - 1], pts[i], pts[i + 1]);
            if k > kappa_max {
                let mid = (pts[i - 1] + pts[i + 1]) * 0.5;
                let blend = (0.45 * (1.0 - kappa_max / k)).clamp(0.05, 0.45);
                next[i] = pts[i].lerp(mid, blend);
            } else {
                next[i] = pts[i];
            }
        }
        pts.copy_from_slice(&next);
        if iter % 30 == 29 {
            let (resamp, _, _) = resample_polyline_uniform(pts, n, false);
            *pts = resamp;
            next.clone_from(pts);
        }
    }
}

pub fn build_cable_spine(
    path_in: &[[ScalarInput; 3]],
    radius: f64,
    min_bend_radius: Option<f64>,
    curve_samples: u32,
    add_fittings: bool,
) -> RezeResult<CableSpine> {
    if !radius.is_finite() || radius <= 0.0 {
        return Err(RezeError::invalid("route_cable radius must be positive"));
    }
    let eff_min_bend = match min_bend_radius {
        Some(mbr) => {
            if !mbr.is_finite() || mbr <= 0.0 {
                return Err(RezeError::invalid(
                    "route_cable min_bend_radius must be positive",
                ));
            }
            mbr.max(radius * 1.05)
        }
        None => radius * 2.5,
    };

    let mut raw: Vec<DVec3> = Vec::with_capacity(path_in.len());
    for pt in path_in {
        let p = DVec3::new(
            pt[0].as_length_m()?,
            pt[1].as_length_m()?,
            pt[2].as_length_m()?,
        );
        if let Some(prev) = raw.last() {
            if prev.distance(p) < 1e-8 {
                continue;
            }
        }
        raw.push(p);
    }
    if raw.len() < 2 {
        return Err(RezeError::invalid(
            "route_cable path requires >= 2 distinct points",
        ));
    }

    let fitting_len = (radius * 1.8).clamp(0.008, 0.026);
    let mut ctrl = round_control_corners_3d(&raw, eff_min_bend);

    // Insert short straight collar lead-ins at both ends when fittings are enabled so the
    // hose sits concentrically inside the rigid brass ferrule with zero collision.
    let mut has_lead = false;
    if add_fittings && ctrl.len() >= 2 {
        let first_len = ctrl[0].distance(ctrl[1]);
        let last_idx = ctrl.len() - 1;
        let last_len = ctrl[last_idx - 1].distance(ctrl[last_idx]);
        let min_leg = fitting_len * 3.0;
        if first_len > min_leg && last_len > min_leg {
            let d0 = (ctrl[1] - ctrl[0]) / first_len;
            let d1 = (ctrl[last_idx] - ctrl[last_idx - 1]) / last_len;
            let p_lead_a = ctrl[0] + d0 * (fitting_len * 1.05);
            let p_lead_b = ctrl[last_idx] - d1 * (fitting_len * 1.05);
            ctrl.insert(1, p_lead_a);
            ctrl.insert(ctrl.len() - 1, p_lead_b);
            has_lead = true;
        }
    }

    let out_samples = curve_samples.max(16) as usize;
    let work_samples = out_samples.max(32);
    let dense = sample_catmull_rom_polyline(&ctrl, false, 16);
    let (mut pts, _, _) = resample_polyline_uniform(&dense, work_samples, false);
    relax_min_bend_radius(&mut pts, eff_min_bend, has_lead);

    let (mut final_pts, _, _) = resample_polyline_uniform(&pts, out_samples, false);
    relax_min_bend_radius(&mut final_pts, eff_min_bend, false);
    let (final_pts, arc_len, total_len) = resample_polyline_uniform(&final_pts, out_samples, false);
    let frames = compute_bishop_frames(&final_pts, &arc_len, total_len, false)?;

    Ok(CableSpine {
        points: final_pts,
        frames,
        arc_len,
        total_len,
        eff_min_bend,
        fitting_len,
    })
}

pub fn resolve_cable_clip_ts(
    clip_positions_t: &[f64],
    total_len: f64,
    fitting_len: f64,
    radius: f64,
    add_fittings: bool,
) -> RezeResult<Vec<f64>> {
    for &t in clip_positions_t {
        if !t.is_finite() || !(0.0..=1.0).contains(&t) {
            return Err(RezeError::invalid(
                "clip_positions_t values must be finite and in [0, 1]",
            ));
        }
    }
    let clip_w = (radius * 1.4).clamp(0.008, 0.022);
    let margin_t = if add_fittings && total_len > 1e-6 {
        ((fitting_len + clip_w * 0.6 + 0.002) / total_len).min(0.42)
    } else {
        0.05
    };

    if !clip_positions_t.is_empty() {
        let mut out = Vec::with_capacity(clip_positions_t.len());
        for &t in clip_positions_t {
            let tc = t.clamp(margin_t, 1.0 - margin_t);
            if !out.iter().any(|&prev: &f64| (prev - tc).abs() < 1e-4) {
                out.push(tc);
            }
        }
        return Ok(out);
    }

    if total_len < 0.08 {
        Ok(vec![0.5])
    } else if total_len < 0.35 {
        Ok(vec![0.35f64.clamp(margin_t, 0.45), 0.65f64.clamp(0.55, 1.0 - margin_t)])
    } else {
        let count = ((total_len / 0.25).round() as usize).clamp(2, 6);
        let lo = margin_t.max(0.20);
        let hi = (1.0 - margin_t).min(0.80);
        if count == 2 {
            Ok(vec![0.33f64.clamp(lo, hi), 0.67f64.clamp(lo, hi)])
        } else {
            Ok((0..count)
                .map(|i| lo + (hi - lo) * (i as f64 / (count - 1) as f64))
                .collect())
        }
    }
}

pub fn quat_from_y_to(dir: DVec3) -> DQuat {
    let d = dir.normalize_or_zero();
    if d.length_squared() < 1e-12 {
        return DQuat::IDENTITY;
    }
    if d.dot(DVec3::Y) < -0.999999 {
        DQuat::from_rotation_x(PI)
    } else {
        DQuat::from_rotation_arc(DVec3::Y, d)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn make_route_cable(
    path_in: &[[ScalarInput; 3]],
    radius: f64,
    min_bend_radius: Option<f64>,
    radial_segs: u32,
    curve_samples: u32,
    clip_positions_t: &[f64],
    add_fittings: bool,
    add_clips: bool,
) -> RezeResult<MeshData> {
    let spine = build_cable_spine(
        path_in,
        radius,
        min_bend_radius,
        curve_samples,
        add_fittings,
    )?;
    let r_segs = radial_segs.max(6);
    let n = spine.points.len();

    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();

    for i in 0..n {
        let p = spine.points[i];
        let (_t, nf, bf) = spine.frames[i];
        let v_uv = (spine.arc_len[i] / spine.total_len) as f32;
        for j in 0..=r_segs {
            let th = if j == r_segs {
                0.0
            } else {
                (j as f64 / r_segs as f64) * TAU
            };
            let radial_dir = nf * th.cos() + bf * th.sin();
            let vp = p + radial_dir * radius;
            positions.push(pos3(vp.x, vp.y, vp.z));
            normals.push(
                Vec3::new(
                    radial_dir.x as f32,
                    radial_dir.y as f32,
                    radial_dir.z as f32,
                )
                .normalize()
                .to_array(),
            );
            uvs.push([j as f32 / r_segs as f32, v_uv]);
        }
    }

    let stride = r_segs + 1;
    for i in 0..(n as u32 - 1) {
        let r0 = i * stride;
        let r1 = (i + 1) * stride;
        for j in 0..r_segs {
            let a = r0 + j;
            let b = r0 + j + 1;
            let c = r1 + j + 1;
            let d = r1 + j;
            indices.push([a, b, c]);
            indices.push([a, c, d]);
        }
    }

    // End caps
    let emit_cap = |idx: usize, normal_dir: DVec3, flip: bool, positions: &mut Vec<[f32; 3]>, normals: &mut Vec<[f32; 3]>, uvs: &mut Vec<[f32; 2]>, indices: &mut Vec<[u32; 3]>| {
        let (_t, nf, bf) = spine.frames[idx];
        let n_arr = Vec3::new(normal_dir.x as f32, normal_dir.y as f32, normal_dir.z as f32)
            .normalize()
            .to_array();
        let c_idx = positions.len() as u32;
        positions.push(pos3(spine.points[idx].x, spine.points[idx].y, spine.points[idx].z));
        normals.push(n_arr);
        uvs.push([0.5, 0.5]);
        let r_base = positions.len() as u32;
        for j in 0..r_segs {
            let th = (j as f64 / r_segs as f64) * TAU;
            let radial_dir = nf * th.cos() + bf * th.sin();
            let vp = spine.points[idx] + radial_dir * radius;
            positions.push(pos3(vp.x, vp.y, vp.z));
            normals.push(n_arr);
            uvs.push([0.5 + 0.5 * th.cos() as f32, 0.5 + 0.5 * th.sin() as f32]);
        }
        for j in 0..r_segs {
            if flip {
                indices.push([c_idx, r_base + (j + 1) % r_segs, r_base + j]);
            } else {
                indices.push([c_idx, r_base + j, r_base + (j + 1) % r_segs]);
            }
        }
    };
    emit_cap(
        0,
        -spine.frames[0].0,
        true,
        &mut positions,
        &mut normals,
        &mut uvs,
        &mut indices,
    );
    emit_cap(
        n - 1,
        spine.frames[n - 1].0,
        false,
        &mut positions,
        &mut normals,
        &mut uvs,
        &mut indices,
    );

    let hose_mesh = MeshData {
        positions,
        indices,
        normals,
        uvs,
        mat_slots: vec![0; n * (r_segs as usize) * 2], // resized cleanly below
        closed: true,
        ..Default::default()
    };
    let mut hose_mesh = hose_mesh;
    hose_mesh.mat_slots = vec![0; hose_mesh.indices.len()];

    if !add_fittings && !add_clips {
        return Ok(hose_mesh);
    }

    let mut parts = vec![hose_mesh];
    let clearance = 0.00065;
    let bore_r = |inner: f64, segs: usize| -> f64 {
        let cos_h = (PI / segs.max(6) as f64).cos();
        (inner + clearance) / cos_h + 0.0001
    };

    if add_fittings {
        let c_len = spine.fitting_len;
        let r_in = bore_r(radius, 24);
        let r_mid = r_in + (radius * 0.55).max(0.0022);
        let r_nut = r_mid + (radius * 0.32).max(0.0014);
        let bev = (r_nut - r_mid).min(c_len * 0.12).max(0.0004);
        let hex_h = c_len * 0.44;
        let mut warn = Vec::new();

        let sleeve = crate::extrude_lathe::make_lathe(
            &[
                [ScalarInput::Number(r_in), ScalarInput::Number(hex_h)],
                [ScalarInput::Number(r_mid), ScalarInput::Number(hex_h)],
                [ScalarInput::Number(r_mid), ScalarInput::Number(c_len - bev)],
                [ScalarInput::Number((r_mid - bev).max(r_in + 0.0005)), ScalarInput::Number(c_len)],
                [ScalarInput::Number(r_in), ScalarInput::Number(c_len)],
                [ScalarInput::Number(r_in), ScalarInput::Number(hex_h)],
            ],
            TAU,
            24,
            true,
        )?;
        let hex_outer: Vec<[ScalarInput; 2]> = (0..6)
            .map(|i| {
                let th = (i as f64 / 6.0) * TAU;
                [
                    ScalarInput::Number(r_nut * th.cos()),
                    ScalarInput::Number(r_nut * th.sin()),
                ]
            })
            .collect();
        let hole_ring: Vec<[ScalarInput; 2]> = (0..24)
            .map(|i| {
                let th = -(i as f64 / 24.0) * TAU;
                [
                    ScalarInput::Number(r_in * th.cos()),
                    ScalarInput::Number(r_in * th.sin()),
                ]
            })
            .collect();
        let hex_raw = crate::extrude_lathe::make_extrude_pro(
            &hex_outer,
            &[hole_ring],
            hex_h,
            Some(bev.min(hex_h * 0.25)),
            1,
            reze_ops::OriginMode::Center,
            &mut warn,
        )?;
        let hex_collar = transform_raw(
            &hex_raw,
            DVec3::new(0.0, hex_h * 0.5, 0.0),
            DQuat::from_rotation_x(-FRAC_PI_2),
            DVec3::ONE,
        );
        let fitting_local = merge_meshes(&[sleeve, hex_collar])?;

        let q_start = quat_from_y_to(spine.frames[0].0);
        let q_end = quat_from_y_to(-spine.frames[n - 1].0);
        parts.push(transform_raw(&fitting_local, spine.points[0], q_start, DVec3::ONE));
        parts.push(transform_raw(
            &fitting_local,
            spine.points[n - 1],
            q_end,
            DVec3::ONE,
        ));
    }

    if add_clips {
        let clip_ts = resolve_cable_clip_ts(
            clip_positions_t,
            spine.total_len,
            spine.fitting_len,
            radius,
            add_fittings,
        )?;
        let clip_w = (radius * 1.4).clamp(0.008, 0.022);
        let defl = (clip_w * 0.5).powi(2) / (2.0 * spine.eff_min_bend);
        let r_clip_in = bore_r(radius + defl + 0.0002, 24);
        let r_clip_out = r_clip_in + (radius * 0.45).max(0.002);
        let tab_x = r_clip_out + (radius * 1.2).max(0.008);
        let tab_y = r_clip_out * 0.55;
        let bolt_r = (tab_y * 0.42).clamp(0.0015, 0.005);

        let mut clip_outer: Vec<[ScalarInput; 2]> = Vec::new();
        for i in 0..=20 {
            let th = (i as f64 / 20.0) * (TAU - 1.16) + 0.58;
            clip_outer.push([
                ScalarInput::Number(r_clip_out * th.cos()),
                ScalarInput::Number(r_clip_out * th.sin()),
            ]);
        }
        clip_outer.push([ScalarInput::Number(tab_x), ScalarInput::Number(-tab_y)]);
        clip_outer.push([ScalarInput::Number(tab_x), ScalarInput::Number(tab_y)]);

        let bore_hole: Vec<[ScalarInput; 2]> = (0..24)
            .map(|i| {
                let th = -(i as f64 / 24.0) * TAU;
                [
                    ScalarInput::Number(r_clip_in * th.cos()),
                    ScalarInput::Number(r_clip_in * th.sin()),
                ]
            })
            .collect();
        let tab_cx = (r_clip_out + tab_x) * 0.5;
        let bolt_hole: Vec<[ScalarInput; 2]> = (0..12)
            .map(|i| {
                let th = -(i as f64 / 12.0) * TAU;
                [
                    ScalarInput::Number(tab_cx + bolt_r * th.cos()),
                    ScalarInput::Number(bolt_r * th.sin()),
                ]
            })
            .collect();

        let mut warn = Vec::new();
        let clip_local = crate::extrude_lathe::make_profile_fillet(
            &clip_outer,
            &[bore_hole, bolt_hole],
            (radius * 0.3).clamp(0.001, 0.004),
            2,
            clip_w,
            Some((clip_w * 0.12).min(0.0012)),
            1,
            reze_ops::OriginMode::Center,
            &mut warn,
        )?;

        for t in clip_ts {
            let (p, tv, nv, bv) = spine.sample_at_t(t);
            let q = DQuat::from_mat3(&DMat3::from_cols(nv, bv, tv)).normalize();
            parts.push(transform_raw(&clip_local, p, q, DVec3::ONE));
        }
    }

    merge_meshes(&parts)
}

#[cfg(test)]
mod closed_sweep_profile_tests {
    // The same frame at the first/end ring of a closed path must yield matching
    // *transformed profile polygons*, possibly with a cyclic offset for symmetric
    // shapes. Unequal end profiles must not return an open mesh marked closed.
    use crate::{eval_geom_op,sweep::make_sweep_profile};
    use reze_ops::GeomOp;
    use reze_types::{MeshData,ScalarInput};
    use std::collections::HashMap;

    fn rectangle() -> [[ScalarInput;2];4] {
        [[(-0.08).into(),(-0.04).into()],[0.08.into(),(-0.04).into()],
         [0.08.into(),0.04.into()],[(-0.08).into(),0.04.into()]]
    }
    fn loop_path() -> [[ScalarInput;3];4] {
        [[1.0.into(),0.0.into(),0.0.into()],[0.0.into(),0.0.into(),1.0.into()],
         [(-1.0).into(),0.0.into(),0.0.into()],[0.0.into(),0.0.into(),(-1.0).into()]]
    }

    fn edge_errors(mesh:&MeshData) -> (usize,usize) {
        // Weld split UV and hard-normal vertices spatially; check each undirected
        // edge has exactly two opposite-directed uses, including the closure seam.
        type P=[i64;3];
        let quant=|p:[f32;3]|p.map(|v|(v as f64*1e5).round() as i64);
        let mut counts:HashMap<(P,P),(usize,i32)>=HashMap::new();
        for tri in &mesh.indices {
            let q=tri.map(|i|quant(mesh.positions[i as usize]));
            for j in 0..3 {
                let (a,b)=(q[j],q[(j+1)%3]);
                if a==b { continue; }
                let (edge,sign)=if a<b {((a,b),1)}else{((b,a),-1)};
                let e=counts.entry(edge).or_default(); e.0+=1;e.1+=sign;
            }
        }
        (counts.values().filter(|v|v.0!=2).count(),counts.values().filter(|v|v.0==2&&v.1!=0).count())
    }

    fn named_refusal<E:std::fmt::Display>(result:Result<MeshData,E>) {
        match result {
            Ok(m)=>panic!("accepted incompatible closed sweep: marked closed={}, welded edge errors={:?}",m.closed,edge_errors(&m)),
            Err(e)=>{
                let s=e.to_string().to_ascii_lowercase();
                assert!(s.contains("sweep_profile") && (s.contains("closed")||s.contains("closure"))
                    && (s.contains("endpoint")||s.contains("start")||s.contains("initial")||s.contains("cross section")||s.contains("cross-section")||s.contains("scale")||s.contains("twist")),
                    "incompatible closing sections should be named, not an unrelated error: {s}");
            }
        }
    }

    #[test]
    fn incompatible_closed_profile_endpoint_scales_are_named_refusals() {
        let p=rectangle();let path=loop_path();
        for scales in [[[1.0,1.0],[2.0,2.0]],[[1.0,1.0],[1.1,0.8]]] {
            named_refusal(make_sweep_profile(&p,&path,&scales,&[],64,false,None,3,true));
        }
    }

    #[test]
    fn incompatible_closed_profile_endpoint_twists_are_named_refusals() {
        let p=rectangle();let path=loop_path();
        // One value means total twist, not a constant orientation. 90° works for
        // a square but not the unequal-sided rectangle in this fixture.
        for twists in [vec![45.0],vec![0.0,90.0]] {
            named_refusal(make_sweep_profile(&p,&path,&[],&twists,64,false,None,3,true));
        }
    }

    #[test]
    fn compatible_closed_profiles_keep_clean_welded_seam_including_symmetries() {
        let p=rectangle();let path=loop_path();
        let cases:Vec<(Vec<[f64;2]>,Vec<f64>)>=vec![
            (vec![],vec![]),
            (vec![[1.0,1.0],[1.0,1.0]],vec![]),
            (vec![[1.0,1.0],[1.35,0.75],[1.0,1.0]],vec![]),
            (vec![],vec![360.0]), // same transformed polygon up to floating-point sin/cos
            (vec![],vec![180.0]), // same rectangle, polygon vertices cyclically shifted by two
            (vec![],vec![22.0,67.0,22.0]), // matching nonzero initial and final twist
        ];
        for (scales,twists) in cases {
            let m=make_sweep_profile(&p,&path,&scales,&twists,64,false,None,3,true)
                .unwrap_or_else(|e|panic!("valid closed profile rejected: scales={scales:?}, twists={twists:?}: {e}"));
            m.validate().unwrap();assert!(m.closed);
            assert_eq!(edge_errors(&m),(0,0),"closed sweep must weld cleanly: scales={scales:?}, twists={twists:?}");
            assert_eq!(m.indices.len(),64*4*2,"do not insert arbitrary triangles/caps to hide the seam");
        }
    }

    #[test]
    fn open_profile_can_still_end_at_a_different_scale_and_twist() {
        let p=rectangle();let path=loop_path();let scales=[[1.0,1.0],[2.0,1.5]];let twists=[45.0];
        // On an open sweep it is entirely legitimate for the cross sections at
        // the two ends to differ; preserve the existing no-cap and capped modes.
        let m=make_sweep_profile(&p,&path[..3],&scales,&twists,48,false,None,3,false).unwrap();
        m.validate().unwrap();assert!(!m.closed);assert!(edge_errors(&m).0>0);
        let capped=make_sweep_profile(&p,&path[..3],&scales,&twists,48,true,None,3,false).unwrap();
        capped.validate().unwrap();assert!(capped.closed);assert_eq!(edge_errors(&capped),(0,0));
    }

    #[test]
    fn public_geom_op_path_also_refuses_an_incompatible_closed_collar() {
        let op=GeomOp::SweepProfile {
            profile:rectangle().to_vec(),path:loop_path().to_vec(),scales:vec![[1.0,1.0],[2.0,2.0]],
            twists_deg:vec![],curve_samples:64,cap_ends:false,corner_fillet:None,fillet_segs:3,
            closed_curve:true,banks:None,span:None,
        };
        named_refusal(eval_geom_op(&op,true).map(|(m,_)|m));
    }

    #[test]
    fn symmetric_scaled_and_filleted_profiles_can_close() {
        let path = loop_path();
        let square: [[ScalarInput;2];4] = [
            [(-0.04).into(),(-0.04).into()],[0.04.into(),(-0.04).into()],
            [0.04.into(),0.04.into()],[(-0.04).into(),0.04.into()]
        ];
        let swapped = [[2.0,1.0],[1.0,2.0]];
        let m = make_sweep_profile(&square,&path,&swapped,&[90.0],64,false,None,3,true).unwrap();
        assert!(m.closed);assert_eq!(edge_errors(&m),(0,0));
        let filleted = make_sweep_profile(&rectangle(),&path,&[],&[180.0],64,false,Some(0.006),3,true).unwrap();
        assert!(filleted.closed);assert_eq!(edge_errors(&filleted),(0,0));
    }
}
