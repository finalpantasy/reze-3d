use glam::{DVec2, Vec3};
use reze_types::{MeshData, RezeError, RezeResult, ScalarInput};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

fn pos3(x: f64, y: f64, z: f64) -> [f32; 3] {
    [
        if x == 0.0 { 0.0 } else { x as f32 },
        if y == 0.0 { 0.0 } else { y as f32 },
        if z == 0.0 { 0.0 } else { z as f32 },
    ]
}

pub(crate) fn poly_area_2d(pts: &[[f64; 2]]) -> f64 {
    let n = pts.len();
    let mut area2 = 0.0;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        area2 += a[0] * b[1] - b[0] * a[1];
    }
    area2 * 0.5
}

pub(crate) fn clean_ring_2d(raw: &[[ScalarInput; 2]]) -> RezeResult<Vec<[f64; 2]>> {
    let mut out = Vec::with_capacity(raw.len());
    for pt in raw {
        let x = pt[0].as_length_m()?;
        let y = pt[1].as_length_m()?;
        if let Some(last) = out.last() {
            let l: &[f64; 2] = last;
            if (l[0] - x).abs() < 1e-9 && (l[1] - y).abs() < 1e-9 {
                continue;
            }
        }
        out.push([x, y]);
    }
    if out.len() >= 2 {
        let f = out[0];
        let l = out[out.len() - 1];
        if (f[0] - l[0]).abs() < 1e-9 && (f[1] - l[1]).abs() < 1e-9 {
            out.pop();
        }
    }
    if out.len() < 3 {
        return Err(RezeError::invalid("2D polygon ring must have >= 3 distinct vertices"));
    }
    Ok(out)
}

pub fn make_extrude(
    outer_in: &[[ScalarInput; 2]],
    holes_in: &[Vec<[ScalarInput; 2]>],
    depth: f64,
) -> RezeResult<MeshData> {
    if depth <= 0.0 || !depth.is_finite() {
        return Err(RezeError::invalid("extrude depth must be positive"));
    }
    let mut outer = clean_ring_2d(outer_in)?;
    if poly_area_2d(&outer) < 0.0 {
        outer.reverse();
    }
    if poly_area_2d(&outer).abs() < 1e-12 {
        return Err(RezeError::invalid("extrude outer polygon has zero area"));
    }

    let mut holes = Vec::with_capacity(holes_in.len());
    for h_in in holes_in {
        let mut h = clean_ring_2d(h_in)?;
        if poly_area_2d(&h) > 0.0 {
            h.reverse();
        }
        if poly_area_2d(&h).abs() < 1e-12 {
            return Err(RezeError::invalid("extrude hole polygon has zero area"));
        }
        holes.push(h);
    }

    make_extrude_from_rings(&outer, &holes, depth)
}

/// Earcut can simplify a straight bridge between aligned holes. This preserves
/// area but skips wall vertices, leaving T-junctions on both caps.
fn conform_cap(tris: &mut Vec<usize>, pts: &[[f64; 2]], holes: &[usize]) -> bool {
    // Euler's count with no interior vertices. Complete caps need no extra work.
    let expected = (pts.len() + 2 * holes.len() - 2) * 3;
    if tris.len() == expected {
        return true;
    }

    // Cancel pairs of cap and profile edges. The remaining spans tell us
    // where to split, without comparing every triangle against every point.
    type Neighbors = smallvec::SmallVec<[usize; 4]>;
    fn toggle(odd: &mut [Neighbors], a: usize, b: usize) {
        for (i, j) in [(a, b), (b, a)] {
            let row = &mut odd[i];
            if let Some(k) = row.iter().position(|&v| v == j) {
                row.swap_remove(k);
            } else {
                row.push(j);
            }
        }
    }
    let mut odd = vec![Neighbors::new(); pts.len()];
    let mut start = 0;
    for end in holes.iter().copied().chain([pts.len()]) {
        for i in start..end {
            toggle(&mut odd, i, if i + 1 == end { start } else { i + 1 });
        }
        start = end;
    }
    for t in tris.chunks_exact(3) {
        toggle(&mut odd, t[0], t[1]);
        toggle(&mut odd, t[1], t[2]);
        toggle(&mut odd, t[2], t[0]);
    }

    // A bridge can span a run of holes. Revisit both halves of each split,
    // reusing the original vertices and preserving the triangle winding.
    tris.reserve(expected.saturating_sub(tris.len()));
    let mut i = 0;
    'faces: while i < tris.len() && tris.len() < expected {
        for e in 0..3 {
            let [a, b, c] = [0, 1, 2].map(|k| tris[i + (e + k) % 3]);
            if !odd[a].contains(&b) {
                continue;
            }
            let pa = DVec2::from(pts[a]);
            let ab = DVec2::from(pts[b]) - pa;
            let len2 = ab.length_squared();
            let mid = odd[a].iter().chain(&odd[b]).copied().find(|&j| {
                if j == c || j == a || j == b {
                    return false;
                }
                let v = DVec2::from(pts[j]) - pa;
                let along = ab.dot(v);
                along > 0.0 && along < len2 && ab.perp_dot(v).abs() <= 32.0 * f64::EPSILON * len2
            });
            if let Some(j) = mid {
                tris[i..i + 3].copy_from_slice(&[a, j, c]);
                tris.extend([j, b, c]);
                toggle(&mut odd, a, b);
                toggle(&mut odd, a, j);
                toggle(&mut odd, j, b);
                continue 'faces;
            }
        }
        i += 3;
    }
    tris.len() == expected && odd.iter().all(|row| row.is_empty())
}

/// Triangulate once for both caps. A valid ear in f64 can collapse or turn
/// inside out when stored in the mesh. Only those profiles need a second cut
/// using the exact output coordinates, still doing the arithmetic in f64.
fn cap_triangles(pts: &[[f64; 2]], holes: &[usize]) -> RezeResult<Vec<usize>> {
    let stored = |p: [f64; 2]| p.map(|v| f64::from(v as f32));
    let cut = |ring: &[[f64; 2]]| -> RezeResult<Option<Vec<usize>>> {
        let mut tris = earcutr::earcut(ring.as_flattened(), holes, 2)
            .map_err(|e| RezeError::geom(format!("extrude cap triangulation failed: {e:?}")))?;
        if tris.is_empty() || !conform_cap(&mut tris, ring, holes) {
            return Ok(None);
        }
        let valid = tris.chunks_exact(3).all(|tri| {
            let [a, b, c] = [0, 1, 2].map(|i| DVec2::from(stored(ring[tri[i]])));
            (b - a).perp_dot(c - a) > 0.0
        });
        Ok(valid.then_some(tris))
    };
    if let Some(tris) = cut(pts)? {
        return Ok(tris);
    }
    let rounded: Vec<_> = pts.iter().copied().map(stored).collect();
    cut(&rounded)?.ok_or_else(|| {
        RezeError::geom(
            "extrude cap cannot match its walls: check ring intersections, cutout placement and feature size",
        )
    })
}

fn make_extrude_from_rings(
    outer: &[[f64; 2]],
    holes: &[Vec<[f64; 2]>],
    depth: f64,
) -> RezeResult<MeshData> {
    if depth <= 0.0 || !depth.is_finite() {
        return Err(RezeError::invalid("extrude depth must be positive"));
    }

    let mut ring_pts = Vec::with_capacity(outer.len() + holes.iter().map(Vec::len).sum::<usize>());
    ring_pts.extend_from_slice(outer);
    let mut hole_indices = Vec::with_capacity(holes.len());
    for h in holes {
        hole_indices.push(ring_pts.len());
        ring_pts.extend_from_slice(h);
    }
    let tris = cap_triangles(&ring_pts, &hole_indices)?;

    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in &ring_pts {
        min_x = min_x.min(p[0]);
        max_x = max_x.max(p[0]);
        min_y = min_y.min(p[1]);
        max_y = max_y.max(p[1]);
    }
    let span_x = (max_x - min_x).max(1e-6);
    let span_y = (max_y - min_y).max(1e-6);

    let hz = depth * 0.5;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();

    // Front cap (+Z)
    let front_base = positions.len() as u32;
    for p in &ring_pts {
        positions.push(pos3(p[0], p[1], hz));
        normals.push([0.0, 0.0, 1.0]);
        uvs.push([((p[0] - min_x) / span_x) as f32, ((p[1] - min_y) / span_y) as f32]);
    }
    for &[a, b, c] in tris.as_chunks::<3>().0 {
        indices.push([a, b, c].map(|index| front_base + index as u32));
    }

    // Back cap (-Z)
    let back_base = positions.len() as u32;
    for p in &ring_pts {
        positions.push(pos3(p[0], p[1], -hz));
        normals.push([0.0, 0.0, -1.0]);
        uvs.push([((p[0] - min_x) / span_x) as f32, ((p[1] - min_y) / span_y) as f32]);
    }
    for &[a, b, c] in tris.as_chunks::<3>().0 {
        indices.push([a, c, b].map(|index| back_base + index as u32));
    }

    // Side walls for outer (CCW) and each hole (CW)
    let mut add_wall = |ring: &[[f64; 2]]| {
        let n = ring.len();
        let mut perim = 0.0;
        for i in 0..n {
            let a = ring[i];
            let b = ring[(i + 1) % n];
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let edge_len = (dx * dx + dy * dy).sqrt();
            if edge_len < 1e-9 {
                continue;
            }
            // Outward normal for CCW outer in XY extruded along Z: (dy, -dx, 0) / len
            let nrm = [
                (dy / edge_len) as f32,
                (-dx / edge_len) as f32,
                0.0,
            ];
            let u0 = (perim / (span_x + span_y)) as f32;
            perim += edge_len;
            let u1 = (perim / (span_x + span_y)) as f32;

            let base = positions.len() as u32;
            // b0 (a, -hz), b1 (b, -hz), t1 (b, +hz), t0 (a, +hz)
            positions.push(pos3(a[0], a[1], -hz));
            normals.push(nrm);
            uvs.push([u0, 0.0]);

            positions.push(pos3(b[0], b[1], -hz));
            normals.push(nrm);
            uvs.push([u1, 0.0]);

            positions.push(pos3(b[0], b[1], hz));
            normals.push(nrm);
            uvs.push([u1, 1.0]);

            positions.push(pos3(a[0], a[1], hz));
            normals.push(nrm);
            uvs.push([u0, 1.0]);

            // Outward CCW: (b0, b1, t1) and (b0, t1, t0)
            // Note: (b - a) x (+Z) = (dx, dy, 0) x (0, 0, 1) = (dy, -dx, 0), matches nrm!
            // Check (b1 - b0) x (t1 - b0) = (dx, dy, 0) x (dx, dy, depth) -> Z*(dy) - ..., wait:
            // (dx, dy, 0) x (0, 0, depth) = (dy*depth, -dx*depth, 0) -> matches nrm!
            //Wait: (b1 - b0) = (dx, dy, 0), (t1 - b1) = (0, 0, depth).
            // (b1 - b0) x (t1 - b0) = (dx, dy, 0) x (dx, dy, depth) = (dy*depth, -dx*depth, 0) -> outward!
            indices.push([base, base + 1, base + 2]);
            indices.push([base, base + 2, base + 3]);
        }
    };

    add_wall(outer);
    for h in holes {
        add_wall(h);
    }

    let mat_slots = vec![0; indices.len()];
    Ok(MeshData {
        positions,
        indices,
        normals,
        uvs,
        mat_slots,
        closed: true,
        ..Default::default()
    })
}

/// Profile corners flatter than this are shaded smooth, sharper ones stay hard edges.
const LATHE_SMOOTH_DEG: f64 = 38.0;

/// Shading normals `(r, y)` at the start and end of every profile segment.
fn lathe_point_normals(pts: &[[f64; 2]], segs: usize, is_loop: bool) -> Vec<[(f64, f64); 2]> {
    let m = pts.len();
    let flat: Vec<Option<(f64, f64)>> = (0..segs)
        .map(|j| {
            let (a, b) = (pts[j], pts[(j + 1) % m]);
            let (dr, dy) = (b[0] - a[0], b[1] - a[1]);
            let l = dr.hypot(dy);
            (l >= 1e-9).then(|| (dy / l, -dr / l))
        })
        .collect();
    let limit = LATHE_SMOOTH_DEG.to_radians().cos();
    let blend = |n: (f64, f64), o: Option<(f64, f64)>| match o {
        Some(o) if n.0 * o.0 + n.1 * o.1 > limit => {
            let (r, y) = (n.0 + o.0, n.1 + o.1);
            let l = r.hypot(y);
            (r / l, y / l)
        }
        _ => n,
    };
    // On the axis the neighbor is the same segment on the far side of the spin.
    let next = |j: usize, step: usize| {
        let mut k = (j + step) % segs;
        while flat[k].is_none() && k != j {
            k = (k + step) % segs;
        }
        flat[k]
    };
    (0..segs)
        .map(|j| {
            let Some(n) = flat[j] else { return [(1.0, 0.0); 2] };
            let far = Some((-n.0, n.1));
            let start = if pts[j][0] < 1e-7 {
                far
            } else if j > 0 || is_loop {
                next(j, segs - 1)
            } else {
                None
            };
            let end = if pts[(j + 1) % m][0] < 1e-7 {
                far
            } else if j + 1 < segs || is_loop {
                next(j, 1)
            } else {
                None
            };
            [blend(n, start), blend(n, end)]
        })
        .collect()
}

/// Use the same outline for both saw cuts and the walls. If a triangulator
/// drops a sample only on a cut, the matching wall will leave a T junction.
fn sector_cuts(pts: &mut Vec<[f64; 2]>, is_loop: bool) -> RezeResult<Vec<usize>> {
    for p in pts.iter_mut() {
        if p[0] < 1e-7 {
            p[0] = 0.0;
        }
    }
    let (first, last) = (pts[0], pts[pts.len() - 1]);
    // An open curve closes back to the axis like the ends of a full turn.
    // Ends at the same height instead share one radial segment.
    if !is_loop && (last[1] - first[1]).abs() >= 1e-9 {
        pts.extend([[0.0, last[1]], [0.0, first[1]]]);
    }
    let same = |a: &[f64; 2], b: &[f64; 2]| {
        (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9
    };
    pts.dedup_by(|a, b| same(a, b));
    if pts.len() > 1 && same(&pts[0], &pts[pts.len() - 1]) {
        pts.pop();
    }

    let n = pts.len();
    let mut ring = Vec::with_capacity(n);
    for i in 0..n {
        let p = DVec2::from(pts[i]);
        let a = p - DVec2::from(pts[(i + n - 1) % n]);
        let b = DVec2::from(pts[(i + 1) % n]) - p;
        if a.perp_dot(b).abs() <= 1e-12 * a.length() * b.length() {
            if a.dot(b) < 0.0 {
                return Err(RezeError::invalid("lathe sector outline doubles back on itself"));
            }
            continue;
        }
        ring.push(pts[i]);
    }
    let area = poly_area_2d(&ring);
    if ring.len() < 3 || !area.is_finite() || area.abs() < 1e-18 {
        return Err(RezeError::invalid("capped lathe sector needs a profile with area"));
    }
    if area < 0.0 {
        ring.reverse();
    }

    let flat: Vec<_> = ring.iter().flatten().copied().collect();
    let cuts = earcutr::earcut(&flat, &[], 2)
        .map_err(|_| RezeError::invalid("could not triangulate lathe sector"))?;
    let point = |i: usize| DVec2::from(ring[i]);
    if cuts.len() != 3 * (ring.len() - 2)
        || cuts.chunks_exact(3).any(|t| {
            let a = point(t[0]);
            (point(t[1]) - a).perp_dot(point(t[2]) - a) <= 0.0
        })
    {
        return Err(RezeError::invalid("lathe sector needs a simple outline"));
    }
    *pts = ring;
    Ok(cuts)
}

pub fn make_lathe(
    profile_in: &[[ScalarInput; 2]],
    angle_rad: f64,
    segs: u32,
    cap_ends: bool,
) -> RezeResult<MeshData> {
    if profile_in.len() < 2 {
        return Err(RezeError::invalid("lathe profile must have >= 2 points"));
    }
    if !angle_rad.is_finite() || angle_rad <= 0.0 || angle_rad > TAU + 1e-6 {
        return Err(RezeError::invalid("lathe angle must be in (0, 2*PI]"));
    }
    let segs = segs.max(3);
    let full_circle = (angle_rad - TAU).abs() < 1e-5;

    let mut pts: Vec<[f64; 2]> = Vec::with_capacity(profile_in.len());
    for p in profile_in {
        let r = p[0].as_length_m()?;
        let y = p[1].as_length_m()?;
        if r < -1e-9 {
            return Err(RezeError::invalid("lathe profile radius cannot be negative"));
        }
        pts.push([r.max(0.0), y]);
    }
    if pts.iter().all(|p| p[0] < 1e-7) {
        return Err(RezeError::invalid(
            "lathe outline has no area: every radius is 0; give at least one point a radius above 0",
        ));
    }

    // Detect if profile is an explicit closed loop (first == last)
    let profile_is_loop = pts.len() >= 3
        && (pts[0][0] - pts[pts.len() - 1][0]).abs() < 1e-7
        && (pts[0][1] - pts[pts.len() - 1][1]).abs() < 1e-7;
    if profile_is_loop {
        pts.pop();
    }
    let cuts = if cap_ends && !full_circle {
        Some(sector_cuts(&mut pts, profile_is_loop)?)
    } else {
        None
    };
    let profile_is_loop = profile_is_loop || cuts.is_some();

    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();

    // Compute per-segment profile normals in (r, y) plane
    let m = pts.len();
    let seg_count = if profile_is_loop { m } else { m - 1 };

    let mut prof_len = vec![0.0; m + 1];
    for j in 0..seg_count {
        let a = pts[j];
        let b = pts[(j + 1) % m];
        let dl = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        prof_len[j + 1] = prof_len[j] + dl;
    }
    let total_prof_len = prof_len[seg_count].max(1e-6);

    // Precompute cos/sin for theta steps
    let mut th_cos = Vec::with_capacity(segs as usize + 1);
    let mut th_sin = Vec::with_capacity(segs as usize + 1);
    for i in 0..=segs {
        let th = if full_circle && i == segs {
            0.0
        } else {
            (i as f64 / segs as f64) * angle_rad
        };
        th_cos.push(th.cos());
        th_sin.push(th.sin());
    }

    let point_normals = lathe_point_normals(&pts, seg_count, profile_is_loop);

    for j in 0..seg_count {
        let a = pts[j];
        let b = pts[(j + 1) % m];
        let dr = b[0] - a[0];
        let dy = b[1] - a[1];
        let el = (dr * dr + dy * dy).sqrt();
        if el < 1e-9 {
            continue;
        }
        // Outward normals in (r, y): (dy, -dr) / el, blended across shallow profile corners
        let [(na_r, na_y), (nb_r, nb_y)] = point_normals[j];
        let v0 = (prof_len[j] / total_prof_len) as f32;
        let v1 = (prof_len[j + 1] / total_prof_len) as f32;

        let a_on_axis = a[0] < 1e-7;
        let b_on_axis = b[0] < 1e-7;
        if a_on_axis && b_on_axis {
            continue;
        }

        if !a_on_axis && !b_on_axis {
            let base = positions.len() as u32;
            for i in 0..=segs {
                let c = th_cos[i as usize];
                let s = th_sin[i as usize];
                let u = i as f32 / segs as f32;
                let ring = |r: f64, y: f64| Vec3::new((r * c) as f32, y as f32, (-r * s) as f32).normalize().to_array();
                positions.push(pos3(a[0] * c, a[1], -a[0] * s));
                normals.push(ring(na_r, na_y));
                uvs.push([u, v0]);

                positions.push(pos3(b[0] * c, b[1], -b[0] * s));
                normals.push(ring(nb_r, nb_y));
                uvs.push([u, v1]);
            }
            for i in 0..segs {
                let p00 = base + i * 2;
                let p01 = p00 + 1;
                let p10 = p00 + 2;
                let p11 = p00 + 3;
                indices.push([p00, p10, p11]);
                indices.push([p00, p11, p01]);
            }
        } else if a_on_axis {
            // Triangle fan from axis point `a` to ring `b`
            let base = positions.len() as u32;
            for i in 0..segs {
                let c0 = th_cos[i as usize];
                let s0 = th_sin[i as usize];
                let c1 = th_cos[i as usize + 1];
                let s1 = th_sin[i as usize + 1];
                let cm = (c0 + c1) * 0.5;
                let sm = (s0 + s1) * 0.5;
                let nm = Vec3::new((na_r * cm) as f32, na_y as f32, (-na_r * sm) as f32).normalize();
                let n0 = Vec3::new((nb_r * c0) as f32, nb_y as f32, (-nb_r * s0) as f32).normalize();
                let n1 = Vec3::new((nb_r * c1) as f32, nb_y as f32, (-nb_r * s1) as f32).normalize();

                let idx = base + i * 3;
                positions.push(pos3(0.0, a[1], 0.0));
                normals.push(nm.to_array());
                uvs.push([(i as f32 + 0.5) / segs as f32, v0]);

                positions.push(pos3(b[0] * c1, b[1], -b[0] * s1));
                normals.push(n1.to_array());
                uvs.push([(i + 1) as f32 / segs as f32, v1]);

                positions.push(pos3(b[0] * c0, b[1], -b[0] * s0));
                normals.push(n0.to_array());
                uvs.push([i as f32 / segs as f32, v1]);

                indices.push([idx, idx + 1, idx + 2]);
            }
        } else {
            // b_on_axis: triangle fan from ring `a` to axis point `b`
            let base = positions.len() as u32;
            for i in 0..segs {
                let c0 = th_cos[i as usize];
                let s0 = th_sin[i as usize];
                let c1 = th_cos[i as usize + 1];
                let s1 = th_sin[i as usize + 1];
                let cm = (c0 + c1) * 0.5;
                let sm = (s0 + s1) * 0.5;
                let nm = Vec3::new((nb_r * cm) as f32, nb_y as f32, (-nb_r * sm) as f32).normalize();
                let n0 = Vec3::new((na_r * c0) as f32, na_y as f32, (-na_r * s0) as f32).normalize();
                let n1 = Vec3::new((na_r * c1) as f32, na_y as f32, (-na_r * s1) as f32).normalize();

                let idx = base + i * 3;
                positions.push(pos3(a[0] * c0, a[1], -a[0] * s0));
                normals.push(n0.to_array());
                uvs.push([i as f32 / segs as f32, v0]);

                positions.push(pos3(a[0] * c1, a[1], -a[0] * s1));
                normals.push(n1.to_array());
                uvs.push([(i + 1) as f32 / segs as f32, v0]);

                positions.push(pos3(0.0, b[1], 0.0));
                normals.push(nm.to_array());
                uvs.push([(i as f32 + 0.5) / segs as f32, v1]);

                indices.push([idx, idx + 1, idx + 2]);
            }
        }
    }

    // End caps when not a closed profile loop and cap_ends == true
    if cap_ends && full_circle && !profile_is_loop {
        let first = pts[0];
        let last = pts[pts.len() - 1];
        if first[0] > 1e-7 {
            let c_idx = positions.len() as u32;
            positions.push(pos3(0.0, first[1], 0.0));
            normals.push([0.0, -1.0, 0.0]);
            uvs.push([0.5, 0.5]);
            let r_base = positions.len() as u32;
            for i in 0..segs {
                let c = th_cos[i as usize];
                let s = th_sin[i as usize];
                positions.push(pos3(first[0] * c, first[1], -first[0] * s));
                normals.push([0.0, -1.0, 0.0]);
                uvs.push([0.5 + 0.5 * c as f32, 0.5 + 0.5 * s as f32]);
            }
            for i in 0..segs {
                indices.push([c_idx, r_base + (i + 1) % segs, r_base + i]);
            }
        }
        if last[0] > 1e-7 {
            let c_idx = positions.len() as u32;
            positions.push(pos3(0.0, last[1], 0.0));
            normals.push([0.0, 1.0, 0.0]);
            uvs.push([0.5, 0.5]);
            let r_base = positions.len() as u32;
            for i in 0..segs {
                let c = th_cos[i as usize];
                let s = th_sin[i as usize];
                positions.push(pos3(last[0] * c, last[1], -last[0] * s));
                normals.push([0.0, 1.0, 0.0]);
                uvs.push([0.5 + 0.5 * c as f32, 0.5 - 0.5 * s as f32]);
            }
            for i in 0..segs {
                indices.push([c_idx, r_base + i, r_base + (i + 1) % segs]);
            }
        }
    } else if let Some(cuts) = cuts {
        // Both cuts get a full planar chart. Reverse U with the far face's
        // winding to keep tangent space right-handed on both sides.
        let mut low = DVec2::splat(f64::INFINITY);
        let mut high = DVec2::splat(f64::NEG_INFINITY);
        for &p in &pts {
            low = low.min(p.into());
            high = high.max(p.into());
        }
        for end in [false, true] {
            let step = if end { segs as usize } else { 0 };
            let (c, s) = (th_cos[step], th_sin[step]);
            let normal = if end {
                Vec3::new(-s as f32, 0.0, -c as f32).normalize().to_array()
            } else {
                [0.0, 0.0, 1.0]
            };
            let base = positions.len() as u32;
            for &p in &pts {
                positions.push(pos3(p[0] * c, p[1], -p[0] * s));
                normals.push(normal);
                let uv = (DVec2::from(p) - low) / (high - low);
                let u = if end { 1.0 - uv.x } else { uv.x };
                uvs.push([u as f32, uv.y as f32]);
            }
            for tri in cuts.chunks_exact(3) {
                let mut face = [tri[0], tri[1], tri[2]].map(|i| base + i as u32);
                if end {
                    face.swap(1, 2);
                }
                indices.push(face);
            }
        }
    }

    let mut mesh = MeshData {
        positions,
        indices,
        normals,
        uvs,
        mat_slots: Vec::new(),
        closed: cap_ends && (full_circle || profile_is_loop),
        ..Default::default()
    };

    // If profile was given clockwise / top-to-bottom on a closed lathe, ensure outward positive signed volume
    if mesh.closed && mesh.signed_volume() < 0.0 {
        for tri in &mut mesh.indices {
            tri.swap(1, 2);
        }
        for n in &mut mesh.normals {
            n[0] = -n[0];
            n[1] = -n[1];
            n[2] = -n[2];
        }
    }
    mesh.mat_slots = vec![0; mesh.indices.len()];
    Ok(mesh)
}

fn inset_offsets_2d(ring: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let n = ring.len();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let p_prev = ring[(i + n - 1) % n];
        let p = ring[i];
        let p_next = ring[(i + 1) % n];
        let e1 = [p[0] - p_prev[0], p[1] - p_prev[1]];
        let e2 = [p_next[0] - p[0], p_next[1] - p[1]];
        let l1 = (e1[0] * e1[0] + e1[1] * e1[1]).sqrt().max(1e-9);
        let l2 = (e2[0] * e2[0] + e2[1] * e2[1]).sqrt().max(1e-9);
        // Left-hand normal (-dy, dx) points inward for CCW outer and into solid for CW hole
        let n1 = [-e1[1] / l1, e1[0] / l1];
        let n2 = [-e2[1] / l2, e2[0] / l2];
        let mut avg = [n1[0] + n2[0], n1[1] + n2[1]];
        let al = (avg[0] * avg[0] + avg[1] * avg[1]).sqrt();
        if al < 1e-6 {
            avg = n1;
        } else {
            avg[0] /= al;
            avg[1] /= al;
        }
        let cos_half = (n1[0] * avg[0] + n1[1] * avg[1]).max(0.45);
        let scale = (1.0 / cos_half).min(2.2);
        out.push([avg[0] * scale, avg[1] * scale]);
    }
    out
}

/// Round 2D closed polygon corners using exact circular arc fillets, clamping per-edge
/// setbacks so adjacent fillets never invert or overlap edges.
pub fn fillet_ring_2d(pts: &[[f64; 2]], radius: f64, fillet_segs: u32) -> (Vec<[f64; 2]>, bool) {
    let n = pts.len();
    if n < 3 || radius <= 1e-9 || !radius.is_finite() {
        return (pts.to_vec(), false);
    }
    let segs = fillet_segs.max(1);

    let mut d1s = vec![DVec2::ZERO; n];
    let mut d2s = vec![DVec2::ZERO; n];
    let mut alphas = vec![PI; n];
    let mut t_req = vec![0.0f64; n];

    for i in 0..n {
        let p_prev = DVec2::from_array(pts[(i + n - 1) % n]);
        let p = DVec2::from_array(pts[i]);
        let p_next = DVec2::from_array(pts[(i + 1) % n]);
        let u = p_prev - p;
        let v = p_next - p;
        let lu = u.length();
        let lv = v.length();
        if lu < 1e-9 || lv < 1e-9 {
            continue;
        }
        let d1 = u / lu;
        let d2 = v / lv;
        let dot = d1.dot(d2).clamp(-1.0, 1.0);
        let alpha = dot.acos();
        d1s[i] = d1;
        d2s[i] = d2;
        alphas[i] = alpha;
        if alpha > 1e-3 && alpha < PI - 1e-3 {
            t_req[i] = radius / (alpha * 0.5).tan();
        }
    }

    let mut t_eff = t_req.clone();
    let mut clamped = false;
    for i in 0..n {
        let j = (i + 1) % n;
        let edge_len = DVec2::from_array(pts[j])
            .distance(DVec2::from_array(pts[i]));
        let sum_t = t_req[i] + t_req[j];
        if sum_t > edge_len * 0.96 && sum_t > 1e-12 {
            let scale = (edge_len * 0.96) / sum_t;
            t_eff[i] = t_eff[i].min(t_req[i] * scale);
            t_eff[j] = t_eff[j].min(t_req[j] * scale);
            clamped = true;
        }
    }

    let mut out: Vec<[f64; 2]> = Vec::with_capacity(n * (segs as usize + 1));
    let push_pt = |out: &mut Vec<[f64; 2]>, pt: [f64; 2]| {
        if let Some(last) = out.last() {
            if (last[0] - pt[0]).abs() < 1e-7 && (last[1] - pt[1]).abs() < 1e-7 {
                return;
            }
        }
        out.push(pt);
    };

    for i in 0..n {
        if t_eff[i] <= 1e-7 {
            push_pt(&mut out, pts[i]);
            continue;
        }
        let p = DVec2::from_array(pts[i]);
        let alpha = alphas[i];
        let r_eff = t_eff[i] * (alpha * 0.5).tan();
        let b_raw = d1s[i] + d2s[i];
        let bl = b_raw.length();
        if bl < 1e-9 || r_eff <= 1e-8 {
            push_pt(&mut out, pts[i]);
            continue;
        }
        let b = b_raw / bl;
        let dist_c = r_eff.hypot(t_eff[i]);
        let c = p + b * dist_c;
        let p1 = p + d1s[i] * t_eff[i];
        let p2 = p + d2s[i] * t_eff[i];
        let a1 = (p1.y - c.y).atan2(p1.x - c.x);
        let a2 = (p2.y - c.y).atan2(p2.x - c.x);
        let mut da = a2 - a1;
        while da > PI {
            da -= TAU;
        }
        while da < -PI {
            da += TAU;
        }
        for s in 0..=segs {
            let ang = a1 + da * (s as f64 / segs as f64);
            push_pt(&mut out, [c.x + r_eff * ang.cos(), c.y + r_eff * ang.sin()]);
        }
    }

    if out.len() >= 2 {
        let f = out[0];
        let l = out[out.len() - 1];
        if (f[0] - l[0]).abs() < 1e-7 && (f[1] - l[1]).abs() < 1e-7 {
            out.pop();
        }
    }
    if out.len() < 3 {
        return (pts.to_vec(), clamped);
    }
    (out, clamped)
}

pub fn make_extrude_pro(
    outer_in: &[[ScalarInput; 2]],
    holes_in: &[Vec<[ScalarInput; 2]>],
    depth: f64,
    rim_bevel: Option<f64>,
    bevel_segs: u32,
    origin: reze_ops::OriginMode,
    warnings: &mut Vec<String>,
) -> RezeResult<MeshData> {
    let mut outer = clean_ring_2d(outer_in)?;
    if poly_area_2d(&outer) < 0.0 {
        outer.reverse();
    }
    if poly_area_2d(&outer).abs() < 1e-12 {
        return Err(RezeError::invalid("extrude outer polygon has zero area"));
    }
    let mut holes = Vec::with_capacity(holes_in.len());
    for h_in in holes_in {
        let mut h = clean_ring_2d(h_in)?;
        if poly_area_2d(&h) > 0.0 {
            h.reverse();
        }
        if poly_area_2d(&h).abs() < 1e-12 {
            return Err(RezeError::invalid("extrude hole polygon has zero area"));
        }
        holes.push(h);
    }
    make_extrude_pro_from_rings(&outer, &holes, depth, rim_bevel, bevel_segs, origin, warnings)
}

pub fn make_profile_fillet(
    outer_in: &[[ScalarInput; 2]],
    holes_in: &[Vec<[ScalarInput; 2]>],
    radius: f64,
    fillet_segs: u32,
    depth: f64,
    rim_bevel: Option<f64>,
    bevel_segs: u32,
    origin: reze_ops::OriginMode,
    warnings: &mut Vec<String>,
) -> RezeResult<MeshData> {
    if !radius.is_finite() || radius < 0.0 {
        return Err(RezeError::invalid(
            "profile_fillet radius must be non-negative and finite",
        ));
    }
    if !depth.is_finite() || depth <= 0.0 {
        return Err(RezeError::invalid(
            "profile_fillet depth must be positive and finite",
        ));
    }
    let mut outer = clean_ring_2d(outer_in)?;
    if poly_area_2d(&outer) < 0.0 {
        outer.reverse();
    }
    if poly_area_2d(&outer).abs() < 1e-12 {
        return Err(RezeError::invalid(
            "profile_fillet outer polygon has zero area",
        ));
    }

    let (outer_f, outer_clamped) = fillet_ring_2d(&outer, radius, fillet_segs);
    if outer_clamped {
        warnings.push(format!(
            "BevelWarning: profile_fillet outer radius {:.3} mm clamped on short edges",
            radius * 1000.0
        ));
    }

    let mut holes_f = Vec::with_capacity(holes_in.len());
    for h_in in holes_in {
        let mut h = clean_ring_2d(h_in)?;
        if poly_area_2d(&h) > 0.0 {
            h.reverse();
        }
        if poly_area_2d(&h).abs() < 1e-12 {
            return Err(RezeError::invalid(
                "profile_fillet hole polygon has zero area",
            ));
        }
        let (hf, h_clamped) = fillet_ring_2d(&h, radius, fillet_segs);
        if h_clamped {
            warnings.push(format!(
                "BevelWarning: profile_fillet hole radius {:.3} mm clamped on short edges",
                radius * 1000.0
            ));
        }
        holes_f.push(hf);
    }

    make_extrude_pro_from_rings(
        &outer_f,
        &holes_f,
        depth,
        rim_bevel,
        bevel_segs,
        origin,
        warnings,
    )
}

fn make_extrude_pro_from_rings(
    outer: &[[f64; 2]],
    holes: &[Vec<[f64; 2]>],
    depth: f64,
    rim_bevel: Option<f64>,
    bevel_segs: u32,
    origin: reze_ops::OriginMode,
    warnings: &mut Vec<String>,
) -> RezeResult<MeshData> {
    let rb_req = rim_bevel.unwrap_or(0.0);
    if rb_req < 0.0 || !rb_req.is_finite() {
        return Err(RezeError::invalid(
            "rim_bevel must be non-negative and finite",
        ));
    }
    if rb_req <= 1e-9 {
        let mut m = make_extrude_from_rings(outer, holes, depth)?;
        crate::primitives::apply_origin(&mut m, origin);
        return Ok(m);
    }

    let outer_offs = inset_offsets_2d(outer);
    let holes_offs: Vec<Vec<[f64; 2]>> = holes.iter().map(|h| inset_offsets_2d(h)).collect();

    let mut max_rb = depth * 0.45;
    for (r, offs) in std::iter::once((outer, outer_offs.as_slice()))
        .chain(holes.iter().zip(holes_offs.iter()).map(|(h, o)| (h.as_slice(), o.as_slice())))
    {
        let m = r.len();
        for i in 0..m {
            let j = (i + 1) % m;
            let dp = [r[j][0] - r[i][0], r[j][1] - r[i][1]];
            let doff = [offs[j][0] - offs[i][0], offs[j][1] - offs[i][1]];
            let dp2 = dp[0] * dp[0] + dp[1] * dp[1];
            let denom = -(dp[0] * doff[0] + dp[1] * doff[1]);
            if denom > 1e-12 {
                max_rb = max_rb.min(0.5 * dp2 / denom);
            }
        }
    }
    let mut rb = rb_req.min(max_rb);
    let mut cap_pts = Vec::with_capacity(outer.len() + holes.iter().map(Vec::len).sum::<usize>());
    let mut hole_indices = Vec::with_capacity(holes.len());
    let mut cap = |radius: f64| {
        cap_pts.clear();
        hole_indices.clear();
        let inset = |(p, o): (&[f64; 2], &[f64; 2])| {
            [p[0] + o[0] * radius, p[1] + o[1] * radius]
        };
        cap_pts.extend(outer.iter().zip(&outer_offs).map(inset));
        for (h, offsets) in holes.iter().zip(&holes_offs) {
            hole_indices.push(cap_pts.len());
            cap_pts.extend(h.iter().zip(offsets).map(inset));
        }
        cap_triangles(&cap_pts, &hole_indices)
    };

    // The edge limit above cannot see two opposing rims meeting across a
    // thin wall. Only search for a smaller bevel if the requested cap fails
    // and the original profile actually closes. Keep a little material at
    // the pinch point, as for the fillet setbacks, then validate that cut.
    let tris = if rb <= 1e-7 {
        None
    } else if let Ok(tris) = cap(rb) {
        Some(tris)
    } else {
        cap(0.0)?;
        let (mut lo, mut hi) = (0.0, rb);
        // Stop when the uncertainty fits inside the 4% clearance. Very
        // narrow webs may need more halvings before any bevel fits.
        for _ in 0..12 {
            let mid = (lo + hi) * 0.5;
            if cap(mid).is_ok() {
                lo = mid;
            } else {
                hi = mid;
            }
            if hi - lo <= 0.04 * lo || hi <= 1e-7 {
                break;
            }
        }
        rb = 0.96 * lo;
        (rb > 1e-7).then(|| cap(rb)).transpose()?
    };
    if rb_req > rb {
        warnings.push(format!(
            "BevelWarning: extrude rim_bevel {:.3} mm clamped to {:.3} mm",
            rb_req * 1000.0,
            rb * 1000.0
        ));
    }

    let Some(tris) = tris else {
        let mut m = make_extrude_from_rings(outer, holes, depth)?;
        crate::primitives::apply_origin(&mut m, origin);
        return Ok(m);
    };

    let hz = depth * 0.5;
    let mut positions = Vec::new();
    let mut indices = Vec::new();

    // Front cap (+Z = +hz)
    let front_cap_base = positions.len() as u32;
    for p in &cap_pts {
        positions.push(pos3(p[0], p[1], hz));
    }
    for &[a, b, c] in tris.as_chunks::<3>().0 {
        indices.push([a, b, c].map(|index| front_cap_base + index as u32));
    }

    // Back cap (-Z = -hz)
    let back_cap_base = positions.len() as u32;
    for p in &cap_pts {
        positions.push(pos3(p[0], p[1], -hz));
    }
    for &[a, b, c] in tris.as_chunks::<3>().0 {
        indices.push([a, c, b].map(|index| back_cap_base + index as u32));
    }

    // Side + front/back bevel rings for outer and each hole
    let b_segs = bevel_segs.clamp(1, 6);
    let all_rings = std::iter::once((outer, outer_offs.as_slice()))
        .chain(holes.iter().zip(holes_offs.iter()).map(|(h, o)| (h.as_slice(), o.as_slice())));
    for (r_main, r_offs) in all_rings {
        let m = r_main.len();
        let mut ring_bases: Vec<u32> = Vec::new();

        // Back bevel arc (-hz -> -hz + rb)
        for s in 0..=b_segs {
            let th = (s as f64 / b_segs as f64) * FRAC_PI_2;
            let d = rb * (1.0 - th.sin());
            let z = -hz + rb * (1.0 - th.cos());
            let base = positions.len() as u32;
            for (p, o) in r_main.iter().zip(r_offs.iter()) {
                positions.push(pos3(p[0] + o[0] * d, p[1] + o[1] * d, z));
            }
            ring_bases.push(base);
        }
        // Front bevel arc (hz - rb -> hz)
        for s in 0..=b_segs {
            let th = (s as f64 / b_segs as f64) * FRAC_PI_2;
            // Match the cap exactly, including when an inset coordinate is zero.
            let (d, z) = if s == b_segs {
                (rb, hz)
            } else {
                (rb * (1.0 - th.cos()), hz - rb + rb * th.sin())
            };
            let base = positions.len() as u32;
            for (p, o) in r_main.iter().zip(r_offs.iter()) {
                positions.push(pos3(p[0] + o[0] * d, p[1] + o[1] * d, z));
            }
            ring_bases.push(base);
        }

        for r_idx in 0..(ring_bases.len() - 1) {
            let b0 = ring_bases[r_idx];
            let b1 = ring_bases[r_idx + 1];
            for i in 0..m as u32 {
                let j = (i + 1) % m as u32;
                indices.push([b0 + i, b0 + j, b1 + j]);
                indices.push([b0 + i, b1 + j, b1 + i]);
            }
        }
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
    let mut mesh = crate::normals_uv::apply_weighted_normals(&mesh, 50.0, true)?;
    crate::primitives::apply_origin(&mut mesh, origin);
    Ok(mesh)
}
