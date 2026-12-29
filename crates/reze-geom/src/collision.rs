use glam::{DMat3, DVec3};
use reze_ops::CollisionProxyKind;
use reze_types::{MeshData, RezeError, RezeResult};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct QuantPos([i64; 3]);

#[inline]
fn quant_pos(p: DVec3, origin: DVec3, inv_eps: f64) -> QuantPos {
    QuantPos([
        ((p.x - origin.x) * inv_eps).round() as i64,
        ((p.y - origin.y) * inv_eps).round() as i64,
        ((p.z - origin.z) * inv_eps).round() as i64,
    ])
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

fn collect_unique_points(mesh: &MeshData) -> RezeResult<(Vec<DVec3>, f64)> {
    if mesh.positions.is_empty() {
        return Err(RezeError::geom(
            "cannot generate collision proxy for empty mesh",
        ));
    }
    let mut bmin = DVec3::splat(f64::INFINITY);
    let mut bmax = DVec3::splat(f64::NEG_INFINITY);
    for &p in &mesh.positions {
        let v = DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64);
        if !v.is_finite() {
            return Err(RezeError::geom("non-finite vertex in collision proxy input"));
        }
        bmin = bmin.min(v);
        bmax = bmax.max(v);
    }
    let diag = (bmax - bmin).length().max(1e-6);
    // A millionth of the part's own size, so tiny parts keep their points.
    let inv_eps = 1e6 / diag;

    let n = mesh.positions.len();
    let mut keyed: Vec<(QuantPos, u32)> = mesh
        .positions
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            let v = DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64);
            (quant_pos(v, bmin, inv_eps), i as u32)
        })
        .collect();

    keyed.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut pts = Vec::with_capacity(n.min(65_536));
    let mut prev: Option<QuantPos> = None;
    for (qp, idx) in keyed {
        if prev != Some(qp) {
            prev = Some(qp);
            let p = mesh.positions[idx as usize];
            pts.push(DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64));
        }
    }
    Ok((pts, diag))
}

fn build_flat_mesh(verts: &[DVec3], tris: &[[usize; 3]]) -> RezeResult<MeshData> {
    let mut positions = Vec::with_capacity(tris.len() * 3);
    let mut normals = Vec::with_capacity(tris.len() * 3);
    let mut uvs = Vec::with_capacity(tris.len() * 3);
    let mut indices = Vec::with_capacity(tris.len());

    for &[i0, i1, i2] in tris {
        let a = verts[i0];
        let b = verts[i1];
        let c = verts[i2];
        let n = (b - a).cross(c - a).normalize_or_zero();
        let nrm = if n.length_squared() < 1e-12 {
            [0.0, 1.0, 0.0]
        } else {
            [
                norm_f32(n.x as f32),
                norm_f32(n.y as f32),
                norm_f32(n.z as f32),
            ]
        };
        let base = positions.len() as u32;
        for v in [a, b, c] {
            positions.push(pos3(v));
            normals.push(nrm);
            let ax = nrm[0].abs();
            let ay = nrm[1].abs();
            let az = nrm[2].abs();
            let uv = if ax >= ay && ax >= az {
                [v.z as f32, v.y as f32]
            } else if ay >= ax && ay >= az {
                [v.x as f32, v.z as f32]
            } else {
                [v.x as f32, v.y as f32]
            };
            uvs.push([norm_f32(uv[0]), norm_f32(uv[1])]);
        }
        indices.push([base, base + 1, base + 2]);
    }

    let mat_slots = vec![0; indices.len()];
    let mesh = MeshData {
        positions,
        indices,
        normals,
        uvs,
        mat_slots,
        closed: true,
        ..Default::default()
    };
    mesh.validate()?;
    Ok(mesh)
}

pub fn verify_convex_containment(
    proxy: &MeshData,
    source_pts: &[DVec3],
    scale: f64,
) -> RezeResult<f64> {
    if !scale.is_finite() {
        return Err(RezeError::geom("non-finite scale in collision containment"));
    }
    let tol = 1e-3 * scale.max(1e-6);

    let mut planes: Vec<(DVec3, DVec3)> = Vec::with_capacity(proxy.indices.len());
    for tri in &proxy.indices {
        let a = DVec3::from_array(proxy.positions[tri[0] as usize].map(|v| v as f64));
        let b = DVec3::from_array(proxy.positions[tri[1] as usize].map(|v| v as f64));
        let c = DVec3::from_array(proxy.positions[tri[2] as usize].map(|v| v as f64));
        let n = (b - a).cross(c - a).normalize_or_zero();
        if n.length_squared() >= 1e-12 {
            planes.push((a, n));
        }
    }

    if planes.is_empty() {
        for &p in source_pts {
            if !p.is_finite() {
                return Err(RezeError::geom(
                    "non-finite point in collision proxy containment check",
                ));
            }
        }
        return Ok(0.0);
    }

    let check_plane = |&(a, n): &(DVec3, DVec3)| -> RezeResult<f64> {
        let mut local_max = 0.0f64;
        for &p in source_pts {
            let d = n.dot(p - a);
            if !d.is_finite() {
                return Err(RezeError::geom(
                    "non-finite point in collision proxy containment check",
                ));
            }
            if d > local_max {
                local_max = d;
            }
            if d > tol {
                return Err(RezeError::geom(format!(
                    "collision proxy containment violated: signed face distance {d:.6} > tol {tol:.6}"
                )));
            }
        }
        Ok(local_max)
    };

    let mut max_err = 0.0f64;
    for plane in &planes {
        max_err = max_err.max(check_plane(plane)?);
    }
    Ok(max_err)
}

/// Jacobi 3x3 symmetric eigensolver returning orthonormal right-handed axes ordered by descending eigenvalue.
fn principal_axes(pts: &[DVec3]) -> (DVec3, [DVec3; 3]) {
    let n = pts.len() as f64;
    let mean = pts.iter().copied().fold(DVec3::ZERO, |acc, p| acc + p) / n;

    let mut cxx = 0.0;
    let mut cxy = 0.0;
    let mut cxz = 0.0;
    let mut cyy = 0.0;
    let mut cyz = 0.0;
    let mut czz = 0.0;

    for &p in pts {
        let d = p - mean;
        cxx += d.x * d.x;
        cxy += d.x * d.y;
        cxz += d.x * d.z;
        cyy += d.y * d.y;
        cyz += d.y * d.z;
        czz += d.z * d.z;
    }

    let mut a = [[cxx, cxy, cxz], [cxy, cyy, cyz], [cxz, cyz, czz]];
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    for _ in 0..24 {
        let mut p = 0;
        let mut q = 1;
        let mut best = a[0][1].abs();
        for (i, j) in [(0, 2), (1, 2)] {
            if a[i][j].abs() > best {
                best = a[i][j].abs();
                p = i;
                q = j;
            }
        }
        if best < 1e-18 {
            break;
        }
        let app = a[p][p];
        let aqq = a[q][q];
        let apq = a[p][q];
        let tau = (aqq - app) / (2.0 * apq);
        let t = if tau >= 0.0 {
            1.0 / (tau + (1.0 + tau * tau).sqrt())
        } else {
            -1.0 / (-tau + (1.0 + tau * tau).sqrt())
        };
        let c = 1.0 / (1.0 + t * t).sqrt();
        let s = t * c;

        a[p][p] = app - t * apq;
        a[q][q] = aqq + t * apq;
        a[p][q] = 0.0;
        a[q][p] = 0.0;
        for r in 0..3 {
            if r != p && r != q {
                let arp = a[r][p];
                let arq = a[r][q];
                a[r][p] = c * arp - s * arq;
                a[p][r] = a[r][p];
                a[r][q] = s * arp + c * arq;
                a[q][r] = a[r][q];
            }
        }
        for row in &mut v {
            let vrp = row[p];
            let vrq = row[q];
            row[p] = c * vrp - s * vrq;
            row[q] = s * vrp + c * vrq;
        }
    }

    let mut cols = [
        (a[0][0], DVec3::new(v[0][0], v[1][0], v[2][0]).normalize_or_zero()),
        (a[1][1], DVec3::new(v[0][1], v[1][1], v[2][1]).normalize_or_zero()),
        (a[2][2], DVec3::new(v[0][2], v[1][2], v[2][2]).normalize_or_zero()),
    ];
    cols.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap_or(std::cmp::Ordering::Equal));
    let e0 = if cols[0].1.length_squared() < 0.5 {
        DVec3::X
    } else {
        cols[0].1
    };
    let e1 = (cols[1].1 - e0 * cols[1].1.dot(e0)).normalize_or_zero();
    let e1 = if e1.length_squared() < 0.5 {
        let fallback = if e0.x.abs() < 0.9 { DVec3::X } else { DVec3::Y };
        e0.cross(fallback).normalize()
    } else {
        e1
    };
    let e2 = e0.cross(e1).normalize();
    (mean, [e0, e1, e2])
}

fn generate_obb(pts: &[DVec3], scale: f64) -> RezeResult<MeshData> {
    let (mean, axes) = principal_axes(pts);
    let pad = 1e-4 * scale;
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];

    for &p in pts {
        let d = p - mean;
        for k in 0..3 {
            let proj = d.dot(axes[k]);
            mn[k] = mn[k].min(proj);
            mx[k] = mx[k].max(proj);
        }
    }
    for k in 0..3 {
        mn[k] -= pad;
        mx[k] += pad;
    }

    let corners = [
        mean + axes[0] * mn[0] + axes[1] * mn[1] + axes[2] * mn[2], // 0: ---
        mean + axes[0] * mx[0] + axes[1] * mn[1] + axes[2] * mn[2], // 1: +--
        mean + axes[0] * mx[0] + axes[1] * mx[1] + axes[2] * mn[2], // 2: ++-
        mean + axes[0] * mn[0] + axes[1] * mx[1] + axes[2] * mn[2], // 3: -+-
        mean + axes[0] * mn[0] + axes[1] * mn[1] + axes[2] * mx[2], // 4: --+
        mean + axes[0] * mx[0] + axes[1] * mn[1] + axes[2] * mx[2], // 5: +-+
        mean + axes[0] * mx[0] + axes[1] * mx[1] + axes[2] * mx[2], // 6: +++
        mean + axes[0] * mn[0] + axes[1] * mx[1] + axes[2] * mx[2], // 7: -++
    ];

    let tris = [
        [0, 2, 1],
        [0, 3, 2], // -Z face
        [4, 5, 6],
        [4, 6, 7], // +Z face
        [0, 1, 5],
        [0, 5, 4], // -Y face
        [3, 7, 6],
        [3, 6, 2], // +Y face
        [0, 4, 7],
        [0, 7, 3], // -X face
        [1, 2, 6],
        [1, 6, 5], // +X face
    ];

    let mesh = build_flat_mesh(&corners, &tris)?;
    verify_convex_containment(&mesh, pts, scale)?;
    Ok(mesh)
}

fn dist_to_segment(p: DVec3, a: DVec3, b: DVec3) -> f64 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq < 1e-18 {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

fn generate_capsule(pts: &[DVec3], scale: f64) -> RezeResult<MeshData> {
    let (mean, axes) = principal_axes(pts);
    let axis = axes[0];
    let u = axes[1];
    let v = axes[2];

    let mut t_min = f64::INFINITY;
    let mut t_max = f64::NEG_INFINITY;
    let mut max_perp = 0.0f64;

    for &p in pts {
        let d = p - mean;
        let t = d.dot(axis);
        t_min = t_min.min(t);
        t_max = t_max.max(t);
        let perp = (d - axis * t).length();
        if perp > max_perp {
            max_perp = perp;
        }
    }

    let mut r = max_perp.max(1e-4 * scale);
    let mut ta = t_min + r;
    let mut tb = t_max - r;
    if ta > tb {
        let mid = 0.5 * (t_min + t_max);
        ta = mid;
        tb = mid;
    }

    // Expand r if any point exceeds spherical end-cap distance
    let pa = mean + axis * ta;
    let pb = mean + axis * tb;
    for &p in pts {
        let d = dist_to_segment(p, pa, pb);
        if d > r {
            r = d;
        }
    }

    let radial_segs = 16usize;
    let cap_rings = 6usize;
    let d_lon = std::f64::consts::TAU / (radial_segs as f64);
    let d_lat = std::f64::consts::FRAC_PI_2 / (cap_rings as f64);
    let inscribe_cos = (d_lon * 0.5).cos() * (d_lat * 0.5).cos();
    let mut r_mesh = (r / inscribe_cos) + 2e-4 * scale;

    let build_capsule = |rad_val: f64| -> (Vec<DVec3>, Vec<[usize; 3]>) {
        let mut verts: Vec<DVec3> = Vec::new();
        let mut rings: Vec<Vec<usize>> = Vec::new();

        let bot_pole = verts.len();
        verts.push(pa - axis * rad_val);

        for ir in 1..cap_rings {
            let phi = (ir as f64 / cap_rings as f64) * std::f64::consts::FRAC_PI_2;
            let axial = -rad_val * phi.cos();
            let rad = rad_val * phi.sin();
            let mut ring = Vec::with_capacity(radial_segs);
            for iseg in 0..radial_segs {
                let th = (iseg as f64 / radial_segs as f64) * std::f64::consts::TAU;
                let p = pa + axis * axial + (u * th.cos() + v * th.sin()) * rad;
                ring.push(verts.len());
                verts.push(p);
            }
            rings.push(ring);
        }

        // Equator at pa (always emitted)
        {
            let mut ring = Vec::with_capacity(radial_segs);
            for iseg in 0..radial_segs {
                let th = (iseg as f64 / radial_segs as f64) * std::f64::consts::TAU;
                let p = pa + (u * th.cos() + v * th.sin()) * rad_val;
                ring.push(verts.len());
                verts.push(p);
            }
            rings.push(ring);
        }

        // Equator at pb (only if pa and pb are distinct)
        if (pb - pa).length() > 1e-5 * scale {
            let mut ring = Vec::with_capacity(radial_segs);
            for iseg in 0..radial_segs {
                let th = (iseg as f64 / radial_segs as f64) * std::f64::consts::TAU;
                let p = pb + (u * th.cos() + v * th.sin()) * rad_val;
                ring.push(verts.len());
                verts.push(p);
            }
            rings.push(ring);
        }

        for ir in 1..cap_rings {
            let phi = (ir as f64 / cap_rings as f64) * std::f64::consts::FRAC_PI_2;
            let axial = rad_val * phi.sin();
            let rad = rad_val * phi.cos();
            let mut ring = Vec::with_capacity(radial_segs);
            for iseg in 0..radial_segs {
                let th = (iseg as f64 / radial_segs as f64) * std::f64::consts::TAU;
                let p = pb + axis * axial + (u * th.cos() + v * th.sin()) * rad;
                ring.push(verts.len());
                verts.push(p);
            }
            rings.push(ring);
        }

        let top_pole = verts.len();
        verts.push(pb + axis * rad_val);

        let mut tris: Vec<[usize; 3]> = Vec::new();
        for iseg in 0..radial_segs {
            let next = (iseg + 1) % radial_segs;
            tris.push([bot_pole, rings[0][next], rings[0][iseg]]);
        }
        for ri in 0..(rings.len() - 1) {
            let r0 = &rings[ri];
            let r1 = &rings[ri + 1];
            for iseg in 0..radial_segs {
                let next = (iseg + 1) % radial_segs;
                tris.push([r0[iseg], r0[next], r1[next]]);
                tris.push([r0[iseg], r1[next], r1[iseg]]);
            }
        }
        let last_ring = &rings[rings.len() - 1];
        for iseg in 0..radial_segs {
            let next = (iseg + 1) % radial_segs;
            tris.push([top_pole, last_ring[iseg], last_ring[next]]);
        }

        let mut vol6 = 0.0f64;
        for t in &tris {
            vol6 += verts[t[0]].dot(verts[t[1]].cross(verts[t[2]]));
        }
        if vol6 < 0.0 {
            for t in &mut tris {
                t.swap(1, 2);
            }
        }
        (verts, tris)
    };

    let (mut verts, mut tris) = build_capsule(r_mesh);
    for _iter in 0..4 {
        let tri_deficit = |t: &[usize; 3]| -> f64 {
            let a = verts[t[0]];
            let b = verts[t[1]];
            let c = verts[t[2]];
            let n = (b - a).cross(c - a).normalize_or_zero();
            if n.length_squared() < 1e-12 {
                return 0.0;
            }
            let mut local_max = 0.0f64;
            for &p in pts {
                let d = n.dot(p - a);
                if d > local_max {
                    local_max = d;
                }
            }
            local_max
        };
        let max_deficit = tris.iter().map(tri_deficit).fold(0.0, f64::max);
        if max_deficit <= 1e-6 * scale {
            break;
        }
        r_mesh += max_deficit * 1.15 + 2e-4 * scale;
        let rebuilt = build_capsule(r_mesh);
        verts = rebuilt.0;
        tris = rebuilt.1;
    }

    let mesh = build_flat_mesh(&verts, &tris)?;
    verify_convex_containment(&mesh, pts, scale)?;
    Ok(mesh)
}

#[derive(Clone)]
struct HullFace {
    verts: [usize; 3],
    neighbors: [usize; 3],
    normal: DVec3,
    alive: bool,
    outside: Vec<usize>,
    furthest_pi: usize,
    furthest_d: f64,
}

impl HullFace {
    #[inline]
    fn push_outside(&mut self, pi: usize, d: f64) {
        self.outside.push(pi);
        if d > self.furthest_d {
            self.furthest_d = d;
            self.furthest_pi = pi;
        }
    }
}

fn make_hull_face(
    pts: &[DVec3],
    a: usize,
    b: usize,
    c: usize,
    inside_pt: DVec3,
) -> Option<HullFace> {
    let pa = pts[a];
    let pb = pts[b];
    let pc = pts[c];
    let mut n = (pb - pa).cross(pc - pa);
    let len = n.length();
    if len < 1e-15 {
        return None;
    }
    n /= len;
    let mut verts = [a, b, c];
    if n.dot(inside_pt - pa) > 0.0 {
        verts.swap(1, 2);
        n = -n;
    }
    Some(HullFace {
        verts,
        neighbors: [usize::MAX; 3],
        normal: n,
        alive: true,
        outside: Vec::new(),
        furthest_pi: 0,
        furthest_d: f64::NEG_INFINITY,
    })
}

#[inline]
fn make_hull_face_oriented(
    pts: &[DVec3],
    a: usize,
    b: usize,
    c: usize,
    inside_pt: DVec3,
) -> Option<HullFace> {
    let pa = pts[a];
    let pb = pts[b];
    let pc = pts[c];
    let mut n = (pb - pa).cross(pc - pa);
    let len = n.length();
    if len < 1e-15 {
        return None;
    }
    n /= len;
    if n.dot(inside_pt - pa) > 0.0 {
        return None;
    }
    Some(HullFace {
        verts: [a, b, c],
        neighbors: [usize::MAX; 3],
        normal: n,
        alive: true,
        outside: Vec::new(),
        furthest_pi: 0,
        furthest_d: f64::NEG_INFINITY,
    })
}

fn generate_convex_hull(pts: &[DVec3], scale: f64) -> RezeResult<MeshData> {
    if pts.len() < 4 {
        return generate_obb(pts, scale);
    }
    let eps = 1e-6 * scale;

    // 1. Find extreme points along coordinate axes
    let mut ext = [0usize; 6];
    for (i, p) in pts.iter().enumerate() {
        if p.x < pts[ext[0]].x {
            ext[0] = i;
        }
        if p.x > pts[ext[1]].x {
            ext[1] = i;
        }
        if p.y < pts[ext[2]].y {
            ext[2] = i;
        }
        if p.y > pts[ext[3]].y {
            ext[3] = i;
        }
        if p.z < pts[ext[4]].z {
            ext[4] = i;
        }
        if p.z > pts[ext[5]].z {
            ext[5] = i;
        }
    }

    let mut i0 = ext[0];
    let mut i1 = ext[1];
    let mut best_d2 = -1.0;
    for &a in &ext {
        for &b in &ext {
            let d2 = (pts[a] - pts[b]).length_squared();
            if d2 > best_d2 {
                best_d2 = d2;
                i0 = a;
                i1 = b;
            }
        }
    }
    if best_d2 < eps * eps {
        return generate_obb(pts, scale);
    }

    let line_dir = (pts[i1] - pts[i0]).normalize();
    let mut i2 = i0;
    let mut best_line_d2 = -1.0;
    for (i, &p) in pts.iter().enumerate() {
        if i == i0 || i == i1 {
            continue;
        }
        let d = p - pts[i0];
        let perp = d - line_dir * d.dot(line_dir);
        let d2 = perp.length_squared();
        if d2 > best_line_d2 {
            best_line_d2 = d2;
            i2 = i;
        }
    }
    if best_line_d2 < eps * eps {
        return generate_obb(pts, scale);
    }

    let tri_n = (pts[i1] - pts[i0]).cross(pts[i2] - pts[i0]).normalize();
    let mut i3 = i0;
    let mut best_plane_d = 0.0;
    for (i, &p) in pts.iter().enumerate() {
        if i == i0 || i == i1 || i == i2 {
            continue;
        }
        let d = tri_n.dot(p - pts[i0]).abs();
        if d > best_plane_d {
            best_plane_d = d;
            i3 = i;
        }
    }
    if best_plane_d < eps {
        // Coplanar input -> fall back to padded OBB so volume > 0
        return generate_obb(pts, scale);
    }

    // Many points on one plane can leave no clean way around the seen faces. Then the faces are found
    // on points moved a hair (far less than shows) and built on the real ones.
    for hair in [0.0, 1e-5, 1e-4] {
        let moved: Vec<DVec3>;
        let from = if hair == 0.0 {
            pts
        } else {
            let mut state = 0x9E37_79B9_7F4A_7C15u64;
            let mut next = || {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 11) as f64 / (1u64 << 53) as f64 - 0.5
            };
            moved = pts.iter().map(|p| *p + DVec3::new(next(), next(), next()) * hair * scale).collect();
            &moved
        };
        let Some(tris) = hull_faces(from, [i0, i1, i2, i3], eps) else {
            continue;
        };
        let mesh = build_flat_mesh(pts, &tris)?;
        if mesh.signed_volume() > 0.0 && verify_convex_containment(&mesh, pts, scale).is_ok() {
            return Ok(mesh);
        }
    }
    generate_obb(pts, scale)
}

/// The hull's faces, grown from four points that span a volume. None when rounding leaves no clean
/// boundary around the faces a point sees.
fn hull_faces(pts: &[DVec3], [i0, i1, i2, i3]: [usize; 4], eps: f64) -> Option<Vec<[usize; 3]>> {
    let centroid = (pts[i0] + pts[i1] + pts[i2] + pts[i3]) * 0.25;
    let mut faces: Vec<HullFace> = Vec::with_capacity(64);
    for tri in [[i0, i1, i2], [i0, i1, i3], [i1, i2, i3], [i2, i0, i3]] {
        if let Some(f) = make_hull_face(pts, tri[0], tri[1], tri[2], centroid) {
            faces.push(f);
        }
    }
    if faces.len() != 4 {
        return None;
    }

    // Wire initial 4 tetrahedron faces' O(1) twin pointers
    for fi in 0..4 {
        for k in 0..3 {
            let u = faces[fi].verts[k];
            let v = faces[fi].verts[(k + 1) % 3];
            let mut found = usize::MAX;
            'search: for fj in 0..4 {
                if fj == fi {
                    continue;
                }
                for j in 0..3 {
                    if faces[fj].verts[j] == v && faces[fj].verts[(j + 1) % 3] == u {
                        found = fj;
                        break 'search;
                    }
                }
            }
            if found == usize::MAX {
                return None;
            }
            faces[fi].neighbors[k] = found;
        }
    }

    // Assign points to initial faces
    for (pi, &p) in pts.iter().enumerate() {
        if pi == i0 || pi == i1 || pi == i2 || pi == i3 {
            continue;
        }
        let mut best_fi = None;
        let mut best_d = eps;
        for (fi, f) in faces.iter().enumerate() {
            let d = f.normal.dot(p - pts[f.verts[0]]);
            if d > best_d {
                best_d = d;
                best_fi = Some(fi);
            }
        }
        if let Some(fi) = best_fi {
            faces[fi].push_outside(pi, best_d);
        }
    }

    let mut active_faces: Vec<usize> = (0..4)
        .filter(|&fi| !faces[fi].outside.is_empty())
        .collect();
    let mut vis_stamp: Vec<u32> = vec![0; faces.len()];
    let mut stamp: u32 = 0;
    let mut visible_list: Vec<usize> = Vec::with_capacity(64);
    let mut bfs_queue: Vec<usize> = Vec::with_capacity(64);
    let mut cand_queue: Vec<usize> = Vec::with_capacity(64);
    let mut horizon_raw: Vec<(usize, usize, usize, usize)> = Vec::with_capacity(64);
    let mut horizon_ordered: Vec<(usize, usize, usize, usize)> = Vec::with_capacity(64);
    let mut vert_horizon: Vec<(u32, usize)> = vec![(0, 0); pts.len()];
    let mut orphaned: Vec<usize> = Vec::with_capacity(256);

    // 2. Quickhull iterative expansion (O(1) twin pointers + O(|visible|) ear healing)
    loop {
        // Pick active face with furthest outside point, pruning dead/empty entries
        let mut seed_fi = None;
        let mut eye_pi = 0usize;
        let mut best_d = eps;
        let mut i = 0;
        while i < active_faces.len() {
            let fi = active_faces[i];
            let f = &faces[fi];
            if !f.alive || f.outside.is_empty() {
                active_faces.swap_remove(i);
                continue;
            }
            if f.furthest_d > best_d
                || (f.furthest_d == best_d && seed_fi.is_some_and(|s| fi < s))
            {
                best_d = f.furthest_d;
                seed_fi = Some(fi);
                eye_pi = f.furthest_pi;
            }
            i += 1;
        }
        let Some(seed) = seed_fi else { break };
        let eye = pts[eye_pi];

        stamp = stamp.wrapping_add(1);
        if stamp == 0 {
            vis_stamp.fill(0);
            vert_horizon.fill((0, 0));
            stamp = 1;
        }

        // BFS visible faces via O(1) neighbor pointers
        visible_list.clear();
        bfs_queue.clear();
        vis_stamp[seed] = stamp;
        visible_list.push(seed);
        bfs_queue.push(seed);
        while let Some(fi) = bfs_queue.pop() {
            let nbs = faces[fi].neighbors;
            for nb in nbs {
                if nb != usize::MAX && faces[nb].alive && vis_stamp[nb] != stamp {
                    let d = faces[nb].normal.dot(eye - pts[faces[nb].verts[0]]);
                    if d > eps * 0.5 {
                        vis_stamp[nb] = stamp;
                        visible_list.push(nb);
                        bfs_queue.push(nb);
                    }
                }
            }
        }

        // Local O(|visible|) ear healing so visible set has a single boundary loop
        cand_queue.clear();
        for &fi in &visible_list {
            for nb in faces[fi].neighbors {
                if nb != usize::MAX && faces[nb].alive && vis_stamp[nb] != stamp {
                    cand_queue.push(nb);
                }
            }
        }
        while let Some(fi) = cand_queue.pop() {
            if !faces[fi].alive || vis_stamp[fi] == stamp {
                continue;
            }
            let nbs = faces[fi].neighbors;
            let mut vis_neighbors = 0usize;
            for nb in nbs {
                if nb != usize::MAX && vis_stamp[nb] == stamp {
                    vis_neighbors += 1;
                }
            }
            // Only a face level with the eye may go: taking one it lies behind would dent the hull.
            let level = faces[fi].normal.dot(eye - pts[faces[fi].verts[0]]) > -eps;
            if vis_neighbors >= 2 && level {
                vis_stamp[fi] = stamp;
                visible_list.push(fi);
                for nb in nbs {
                    if nb != usize::MAX && faces[nb].alive && vis_stamp[nb] != stamp {
                        cand_queue.push(nb);
                    }
                }
            }
        }

        // Extract horizon edges (u -> v where twin nb is NOT visible)
        horizon_raw.clear();
        orphaned.clear();
        let mut pinch = false;
        for &fi in &visible_list {
            let f = &mut faces[fi];
            f.alive = false;
            for &pi in &f.outside {
                if pi != eye_pi {
                    orphaned.push(pi);
                }
            }
            f.outside.clear();
            f.furthest_d = f64::NEG_INFINITY;
        }

        for &fi in &visible_list {
            let verts = faces[fi].verts;
            let nbs = faces[fi].neighbors;
            for k in 0..3 {
                let nb = nbs[k];
                if nb != usize::MAX && faces[nb].alive && vis_stamp[nb] != stamp {
                    let u = verts[k];
                    let v = verts[(k + 1) % 3];
                    let Some(nb_k) = (0..3).find(|&j| {
                        faces[nb].neighbors[j] == fi
                            && faces[nb].verts[j] == v
                            && faces[nb].verts[(j + 1) % 3] == u
                    }) else {
                        return None;
                    };
                    if vert_horizon[u].0 == stamp {
                        pinch = true;
                        break;
                    }
                    let idx = horizon_raw.len();
                    vert_horizon[u] = (stamp, idx);
                    horizon_raw.push((u, v, nb, nb_k));
                }
            }
            if pinch {
                break;
            }
        }

        if pinch {
            return None;
        }
        if horizon_raw.is_empty() {
            break;
        }

        // Walk horizon loop in order via O(1) stamped array
        horizon_ordered.clear();
        let start_u = horizon_raw[0].0;
        let mut cur = start_u;
        for _ in 0..horizon_raw.len() {
            let (st, idx) = vert_horizon[cur];
            if st != stamp {
                break;
            }
            let edge = horizon_raw[idx];
            horizon_ordered.push(edge);
            cur = edge.1;
            if cur == start_u {
                break;
            }
        }

        if horizon_ordered.len() != horizon_raw.len() || horizon_ordered.len() < 3 {
            // Fallback to OBB if numerical horizon degeneracy occurred
            return None;
        }

        // Create new cone faces (u, v, eye_pi) and wire all twin pointers in O(H)
        let first_new_fi = faces.len();
        let m = horizon_ordered.len();
        for (hi, &(u, v, nb, nb_k)) in horizon_ordered.iter().enumerate() {
            let Some(mut nf) = make_hull_face_oriented(pts, u, v, eye_pi, centroid) else {
                return None;
            };
            let new_fi = first_new_fi + hi;
            let next_fi = first_new_fi + (hi + 1) % m;
            let prev_fi = first_new_fi + (hi + m - 1) % m;
            nf.neighbors = [nb, next_fi, prev_fi];
            faces[nb].neighbors[nb_k] = new_fi;
            faces.push(nf);
        }
        vis_stamp.resize(faces.len(), 0);

        // Reassign orphaned points to new faces
        for &pi in &orphaned {
            let p = pts[pi];
            let mut best_fi = None;
            let mut best_d = eps;
            for (fi, f) in faces.iter().enumerate().skip(first_new_fi) {
                let d = f.normal.dot(p - pts[f.verts[0]]);
                if d > best_d {
                    best_d = d;
                    best_fi = Some(fi);
                }
            }
            if let Some(fi) = best_fi {
                let was_empty = faces[fi].outside.is_empty();
                faces[fi].push_outside(pi, best_d);
                if was_empty {
                    active_faces.push(fi);
                }
            }
        }
    }

    let tris: Vec<[usize; 3]> = faces.iter().filter(|f| f.alive).map(|f| f.verts).collect();
    (tris.len() >= 4).then_some(tris)
}

pub fn generate_collision_proxy(
    mesh: &MeshData,
    kind: CollisionProxyKind,
) -> RezeResult<MeshData> {
    let (pts, diag) = collect_unique_points(mesh)?;
    match kind {
        CollisionProxyKind::Obb => generate_obb(&pts, diag),
        CollisionProxyKind::Capsule => generate_capsule(&pts, diag),
        CollisionProxyKind::ConvexHull => generate_convex_hull(&pts, diag),
        CollisionProxyKind::Auto => {
            let obb = generate_obb(&pts, diag)?;
            let cap = generate_capsule(&pts, diag)?;
            let hull = generate_convex_hull(&pts, diag)?;

            let v_obb = obb.signed_volume();
            let v_cap = cap.signed_volume();
            let v_hull = hull.signed_volume();

            // Prefer simpler OBB or Capsule if within 12% of ConvexHull volume, otherwise tightest ConvexHull
            if v_obb <= v_hull * 1.12 && v_obb <= v_cap {
                Ok(obb)
            } else if v_cap <= v_hull * 1.12 {
                Ok(cap)
            } else {
                Ok(hull)
            }
        }
    }
}

#[allow(dead_code)]
fn _unused_dmat3() -> DMat3 {
    DMat3::IDENTITY
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval_geom_op;
    use reze_ops::{Axis, GeomOp};

    #[test]
    fn collision_proxies_satisfy_positive_volume_and_containment() {
        let op = GeomOp::Transform {
            inner: Box::new(GeomOp::Cylinder {
                r: 0.2.into(),
                h: 1.4.into(),
                segs: 20,
            }),
            translation: [0.3.into(), (-0.2).into(), 0.1.into()],
            rotation: ["25 deg".into(), "15 deg".into(), "0 deg".into()],
            scale: [1.0, 1.0, 1.0],
        };
        let (cyl, _) = eval_geom_op(&op, true).unwrap();
        let (pts, diag) = collect_unique_points(&cyl).unwrap();

        for kind in [
            CollisionProxyKind::ConvexHull,
            CollisionProxyKind::Obb,
            CollisionProxyKind::Capsule,
            CollisionProxyKind::Auto,
        ] {
            let proxy = generate_collision_proxy(&cyl, kind).expect("proxy");
            assert!(proxy.closed);
            assert!(proxy.signed_volume() > 0.0);
            let err = verify_convex_containment(&proxy, &pts, diag).expect("containment");
            assert!(err <= 1e-3 * diag, "containment err {err} exceeded tol");
        }

        // Non-convex L-bracket should also be wrapped cleanly by Quickhull
        let l_op = GeomOp::Merge {
            ops: vec![
                GeomOp::Box {
                    w: 0.6.into(),
                    h: 0.2.into(),
                    d: 0.2.into(),
                    segs: [1, 1, 1],
                },
                GeomOp::Transform {
                    inner: Box::new(GeomOp::Box {
                        w: 0.2.into(),
                        h: 0.6.into(),
                        d: 0.2.into(),
                        segs: [1, 1, 1],
                    }),
                    translation: [(-0.2).into(), 0.2.into(), 0.0.into()],
                    rotation: [0.0.into(), 0.0.into(), 0.0.into()],
                    scale: [1.0, 1.0, 1.0],
                },
            ],
        };
        let (l_mesh, _) = eval_geom_op(&l_op, true).unwrap();
        let (l_pts, l_diag) = collect_unique_points(&l_mesh).unwrap();
        let hull = generate_collision_proxy(&l_mesh, CollisionProxyKind::ConvexHull).unwrap();
        assert!(hull.signed_volume() > l_mesh.signed_volume());
        verify_convex_containment(&hull, &l_pts, l_diag).unwrap();
        // Wide flat disc (wheel shape): capsule falls back to sphere and must still strictly contain all points
        let (disc, _) = eval_geom_op(
            &GeomOp::Cylinder {
                r: 0.52.into(),
                h: 0.26.into(),
                segs: 48,
            },
            true,
        )
        .unwrap();
        let (d_pts, d_diag) = collect_unique_points(&disc).unwrap();
        for kind in [CollisionProxyKind::Capsule, CollisionProxyKind::Auto] {
            let dp = generate_collision_proxy(&disc, kind).expect("wheel collision proxy");
            assert!(dp.signed_volume() > 0.0);
            verify_convex_containment(&dp, &d_pts, d_diag).unwrap();
        }

        // Exact wheel_mesh lathe recipe from semi_v2
        let wheel_op = GeomOp::Transform {
            inner: Box::new(GeomOp::Lathe {
                profile: vec![
                    [0.05.into(), (-0.13).into()],
                    [0.27.into(), (-0.13).into()],
                    [0.27.into(), (-0.07).into()],
                    [0.32.into(), (-0.07).into()],
                    [0.32.into(), (-0.13).into()],
                    [0.47.into(), (-0.13).into()],
                    [0.51.into(), (-0.10).into()],
                    [0.52.into(), (-0.05).into()],
                    [0.52.into(), 0.05.into()],
                    [0.51.into(), 0.10.into()],
                    [0.47.into(), 0.13.into()],
                    [0.32.into(), 0.13.into()],
                    [0.32.into(), 0.07.into()],
                    [0.27.into(), 0.07.into()],
                    [0.27.into(), 0.13.into()],
                    [0.05.into(), 0.13.into()],
                    [0.05.into(), (-0.13).into()],
                ],
                angle: "360 deg".into(),
                segs: 48,
                cap_ends: true,
            }),
            translation: [0.0.into(), 0.0.into(), 0.0.into()],
            rotation: [0.0.into(), 0.0.into(), "90 deg".into()],
            scale: [1.0, 1.0, 1.0],
        };
        let (wheel, _) = eval_geom_op(&wheel_op, true).unwrap();
        let (w_pts, w_diag) = collect_unique_points(&wheel).unwrap();
        for kind in [
            CollisionProxyKind::Obb,
            CollisionProxyKind::Capsule,
            CollisionProxyKind::ConvexHull,
            CollisionProxyKind::Auto,
        ] {
            let wp = generate_collision_proxy(&wheel, kind)
                .unwrap_or_else(|e| panic!("wheel {kind:?} failed: {e}"));
            verify_convex_containment(&wp, &w_pts, w_diag).unwrap();
        }
        let _ = Axis::X;
    }

    #[test]
    fn collision_containment_rejects_nan_and_handles_large_offset() {
        let (box_mesh, _) = eval_geom_op(
            &GeomOp::Box {
                w: 1.0.into(),
                h: 1.0.into(),
                d: 1.0.into(),
                segs: [1, 1, 1],
            },
            true,
        )
        .unwrap();
        let proxy = generate_collision_proxy(&box_mesh, CollisionProxyKind::Obb).unwrap();
        assert!(
            verify_convex_containment(&proxy, &[DVec3::new(f64::NAN, 0.0, 0.0)], 1.0).is_err(),
            "NaN source point must fail containment check"
        );
        assert!(
            verify_convex_containment(&proxy, &[DVec3::ZERO], f64::NAN).is_err(),
            "NaN scale must fail containment check"
        );

        // Large coordinate offset (within f32 precision) should not overflow quantization
        let mut far = box_mesh.clone();
        for p in &mut far.positions {
            p[0] += 1.0e5;
        }
        let far_proxy = generate_collision_proxy(&far, CollisionProxyKind::Obb).unwrap();
        assert!(far_proxy.signed_volume() > 0.0);
    }

    #[test]
    #[ignore]
    fn bench_collision_proxy_200k_and_hull() {
        let (box_202k, _) = eval_geom_op(
            &GeomOp::Box {
                w: 1.0.into(),
                h: 1.0.into(),
                d: 1.0.into(),
                segs: [130, 130, 130],
            },
            true,
        )
        .unwrap();
        let mut t_auto = Vec::new();
        let mut last_auto = None;
        for _ in 0..3 {
            let t0 = std::time::Instant::now();
            let p = generate_collision_proxy(&box_202k, CollisionProxyKind::Auto).unwrap();
            t_auto.push(t0.elapsed().as_secs_f64());
            last_auto = Some(p);
        }
        t_auto.sort_by(f64::total_cmp);
        let pa = last_auto.unwrap();
        println!(
            "COLL_AUTO_202K 3r tris={} vol={:.6} min={:.3}s med={:.3}s max={:.3}s",
            pa.indices.len(),
            pa.signed_volume(),
            t_auto[0],
            t_auto[1],
            t_auto[2]
        );

        let (torus, _) = eval_geom_op(
            &GeomOp::Torus {
                major_r: 1.0.into(),
                minor_r: 0.35.into(),
                maj_segs: 64,
                min_segs: 48,
            },
            true,
        )
        .unwrap();
        let mut t_hull = Vec::new();
        let mut last_hull = None;
        for _ in 0..3 {
            let t0 = std::time::Instant::now();
            let p = generate_collision_proxy(&torus, CollisionProxyKind::ConvexHull).unwrap();
            t_hull.push(t0.elapsed().as_secs_f64());
            last_hull = Some(p);
        }
        t_hull.sort_by(f64::total_cmp);
        let ph = last_hull.unwrap();
        println!(
            "COLL_HULL_TORUS 3r tris={} vol={:.6} min={:.3}s med={:.3}s max={:.3}s",
            ph.indices.len(),
            ph.signed_volume(),
            t_hull[0],
            t_hull[1],
            t_hull[2]
        );
    }

    #[test]
    fn a_hull_stays_a_hull_and_not_a_box() {
        let mut state = 7u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
        };
        for round in 0..40 {
            for kind in 0..3 {
                let pts: Vec<DVec3> = (0..60 + round * 11)
                    .map(|_| {
                        let p = DVec3::new(next(), next(), next());
                        match kind {
                            0 => p.normalize(),
                            1 => p,
                            // many points level with each other, as on real parts
                            _ => DVec3::new(p.normalize().x, (p.y * 4.0).round() / 4.0, p.normalize().z),
                        }
                    })
                    .collect();
                let scale = 3.5;
                let hull = generate_convex_hull(&pts, scale).unwrap();
                let boxed = generate_obb(&pts, scale).unwrap();
                assert!(hull.signed_volume() < boxed.signed_volume() * 0.97, "round {round} kind {kind}: a box");
                let out = verify_convex_containment(&hull, &pts, scale).unwrap();
                assert!(out < 1e-3, "round {round} kind {kind}: a point is {out} m outside");
            }
        }
    }
}
