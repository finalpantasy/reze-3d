//! `outline_solid`: a flat outline with its own radius at every corner, given thickness, with evenly
//! rounded rims. Unlike a per-edge bevel the rim radius does not shrink on short outline segments.

use reze_types::{MeshData, RezeError, RezeResult, ScalarInput};

use crate::normals_uv;

/// How far one step may turn along a rounded corner.
const STEP: f64 = 9.0 * std::f64::consts::PI / 180.0;

type V3 = [f64; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: V3) -> f64 {
    dot(a, a).sqrt()
}
fn along(a: V3, d: V3, t: f64) -> V3 {
    [a[0] + d[0] * t, a[1] + d[1] * t, a[2] + d[2] * t]
}
fn unit(a: V3) -> V3 {
    let l = len(a).max(1e-20);
    [a[0] / l, a[1] / l, a[2] / l]
}

/// Steps for an arc of radius `r` that turns by `turn`, so that no chord is further than `detail` from
/// the true arc.
pub fn arc_steps(r: f64, turn: f64, detail: f64) -> usize {
    let step = 2.0 * (1.0 - (detail / r.max(1e-12)).clamp(0.0, 1.0)).acos();
    let step = step.clamp(0.5f64.to_radians(), std::f64::consts::FRAC_PI_2);
    ((turn / step - 1e-9).ceil().max(1.0)) as usize
}

/// How much of the side before and of the side after each point of an outline is open to a rounding
/// there. Two corners share the side between them: each has half of it for sure, and what the radius
/// at the other end doesn't need. `looped` joins the last point to the first.
pub fn open_sides(points: &[V3], radii: &[f64], looped: bool) -> Vec<[f64; 2]> {
    let n = points.len();
    let side = |i: usize| (looped || i + 1 < n).then(|| len(sub(points[(i + 1) % n], points[i])));
    let need = |i: usize| {
        if !looped && (i == 0 || i + 1 == n) {
            return 0.0;
        }
        let at = points[i];
        let (u, v) = (unit(sub(points[(i + n - 1) % n], at)), unit(sub(points[(i + 1) % n], at)));
        let inside = dot(u, v).clamp(-1.0, 1.0).acos();
        if radii[i] <= 0.0 || std::f64::consts::PI - inside < 0.01 || inside < 0.01 {
            return 0.0;
        }
        radii[i] / (inside / 2.0).tan()
    };
    let needs: Vec<f64> = (0..n).map(need).collect();
    let open = |side: Option<f64>, other: usize| side.map_or(0.0, |l| (l * 0.5).max(l - needs[other]));
    (0..n).map(|i| (i, (i + n - 1) % n)).map(|(i, h)| [open(side(h), h), open(side(i), (i + 1) % n)]).collect()
}

/// Appends corner `at`, replaced by an arc of radius `r`, smaller where that takes more of the sides
/// than is `open` to it.
pub fn round_corner(prev: V3, at: V3, next: V3, r: f64, open: [f64; 2], detail: Option<f64>, out: &mut Vec<V3>) {
    let (a, b) = (sub(prev, at), sub(next, at));
    let (u, v) = (unit(a), unit(b));
    let inside = dot(u, v).clamp(-1.0, 1.0).acos();
    let turn = std::f64::consts::PI - inside;
    if r <= 0.0 || turn < 0.01 || inside < 0.01 {
        out.push(at);
        return;
    }
    let tan = (inside / 2.0).tan();
    let reach = (r / tan).min(open[0] * 0.998).min(open[1] * 0.998);
    let r = reach * tan;
    let half = unit(along(u, v, 1.0));
    let center = along(at, half, r / (inside / 2.0).sin());
    let from = sub(along(at, u, reach), center);
    let to = sub(along(at, v, reach), center);
    let n = match detail {
        Some(d) => arc_steps(r, turn, d),
        None => (turn / STEP).ceil().max(1.0) as usize,
    };
    let s = turn.sin();
    for k in 0..=n {
        let t = k as f64 / n as f64;
        let (p, q) = if s.abs() < 1e-6 {
            (1.0 - t, t)
        } else {
            (((1.0 - t) * turn).sin() / s, (t * turn).sin() / s)
        };
        out.push(along(along(center, from, p), to, q));
    }
}

/// Where the rim of an outer corner of radius `r` meets when it is moved in by `r`: the middle of
/// its arc. None for an inner corner, a nearly straight one, and one whose sides are too short.
fn meeting_point(prev: V3, at: V3, next: V3, r: f64, turned: f64) -> Option<[f64; 2]> {
    let (a, b) = (sub(prev, at), sub(next, at));
    let (u, v) = (unit(a), unit(b));
    let inside = dot(u, v).clamp(-1.0, 1.0).acos();
    let outer = (b[0] * a[1] - b[1] * a[0]) * turned > 0.0;
    if !outer || r <= 0.0 || std::f64::consts::PI - inside < 0.01 || inside < 0.01 {
        return None;
    }
    if r / (inside / 2.0).tan() > len(a).min(len(b)) * 0.499 {
        return None;
    }
    let m = along(at, unit(along(u, v, 1.0)), r / (inside / 2.0).sin());
    Some([m[0], m[1]])
}

/// `corners` are `[x, y, radius]`; the solid is `depth` thick along z and centered on z = 0.
/// `edge` rounds both rims. `max_slice` divides the thickness so a later bend has points to move.
/// `detail` is how far the rounding may stray from true arcs; without it the steps are fixed.
pub fn make_outline_solid(
    corners: &[[ScalarInput; 3]],
    depth: f64,
    edge: f64,
    max_slice: Option<f64>,
    detail: Option<f64>,
) -> RezeResult<MeshData> {
    if detail.is_some_and(|d| !d.is_finite() || d <= 0.0) {
        return Err(RezeError::invalid("outline_solid: detail must be more than zero"));
    }
    if corners.len() < 3 {
        return Err(RezeError::invalid("outline_solid needs 3 or more corners"));
    }
    if !(depth.is_finite() && depth > 0.0) || !(edge.is_finite() && edge >= 0.0) {
        return Err(RezeError::invalid(
            "outline_solid: depth must be more than zero and edge not negative",
        ));
    }
    if depth <= 2.0 * edge {
        return Err(RezeError::invalid(format!(
            "outline_solid: the rounded edge ({edge:.4} m) must be under half the depth ({depth:.4} m)"
        )));
    }
    let mut c = Vec::with_capacity(corners.len());
    for p in corners {
        let (x, y, r) = (p[0].as_length_m()?, p[1].as_length_m()?, p[2].as_length_m()?);
        if !(x.is_finite() && y.is_finite() && r.is_finite() && r >= 0.0) {
            return Err(RezeError::invalid(
                "outline_solid: corners need finite x and y and a radius of zero or more",
            ));
        }
        c.push(([x, y, 0.0], r));
    }
    let n = c.len();
    let turned: f64 = (0..n).map(|i| (c[i].0, c[(i + 1) % n].0)).map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum();
    let mut path = Vec::new();
    // for points on an outer corner no rounder than the edge: where the corner's rim meets
    let mut meets: Vec<Option<[f64; 2]>> = Vec::new();
    let around = |i: usize| (c[(i + n - 1) % n].0, c[i].0, c[(i + 1) % n].0);
    let corner = |i: usize| {
        let (prev, at, next) = around(i);
        let point = meeting_point(prev, at, next, edge, turned)
            .filter(|_| c[i].1 > 0.0 && c[i].1 <= edge * 1.05);
        let r = match point {
            Some(_) => edge,
            // an arc tighter than the edge would turn inside out when the cap is inset
            None if c[i].1 > 0.0 => c[i].1.max(edge * 1.05),
            None => 0.0,
        };
        (r, point)
    };
    let (radii, points): (Vec<f64>, Vec<_>) = (0..n).map(corner).unzip();
    let open = open_sides(&c.iter().map(|c| c.0).collect::<Vec<_>>(), &radii, true);
    for (i, point) in points.into_iter().enumerate() {
        let (prev, at, next) = around(i);
        let from = path.len();
        round_corner(prev, at, next, radii[i], open[i], detail, &mut path);
        let point = point.filter(|_| path.len() > from + 1);
        meets.resize(path.len(), point);
    }
    let far = |a: &V3, b: &V3| len(sub(*a, *b)) >= 1e-5;
    let mut k = 0;
    while k + 1 < path.len() {
        if far(&path[k], &path[k + 1]) {
            k += 1;
        } else {
            path.remove(k + 1);
            meets.remove(k + 1);
        }
    }
    if path.len() > 1 && !far(&path[0], &path[path.len() - 1]) {
        path.pop();
        meets.pop();
    }
    let mut p: Vec<[f64; 2]> = path.iter().map(|q| [q[0], q[1]]).collect();
    let n = p.len();
    let area = |p: &[[f64; 2]]| -> f64 {
        (0..p.len())
            .map(|i| {
                let j = (i + 1) % p.len();
                p[i][0] * p[j][1] - p[j][0] * p[i][1]
            })
            .sum::<f64>()
            / 2.0
    };
    if n < 3 || area(&p).abs() < 1e-12 {
        return Err(RezeError::invalid("outline_solid: the outline has no area"));
    }
    if area(&p) < 0.0 {
        p.reverse();
        meets.reverse();
    }

    // the way inward at every point, long enough to move both neighboring sides by one
    let side = |a: [f64; 2], b: [f64; 2]| {
        let l = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-20);
        [-(b[1] - a[1]) / l, (b[0] - a[0]) / l]
    };
    let inward: Vec<[f64; 2]> = (0..n)
        .map(|i| {
            let (u, v) = (side(p[(i + n - 1) % n], p[i]), side(p[i], p[(i + 1) % n]));
            let d = (1.0 + u[0] * v[0] + u[1] * v[1]).max(0.2);
            [(u[0] + v[0]) / d, (u[1] + v[1]) / d]
        })
        .collect();
    let inset = |d: f64| -> Vec<[f64; 2]> {
        p.iter()
            .zip(&inward)
            .zip(&meets)
            .map(|((q, w), m)| match m {
                Some(m) if d >= edge => *m,
                Some(m) => [0, 1].map(|k| q[k] + (m[k] - q[k]) * (d / edge)),
                None => [q[0] + w[0] * d, q[1] + w[1] * d],
            })
            .collect()
    };
    let cap = inset(edge);
    for i in 0..n {
        let j = (i + 1) % n;
        let kept = (p[j][0] - p[i][0]) * (cap[j][0] - cap[i][0])
            + (p[j][1] - p[i][1]) * (cap[j][1] - cap[i][1]);
        if kept < -1e-9 {
            return Err(RezeError::invalid(format!(
                "outline_solid: the rounded edge ({edge:.4} m) folds over itself near ({:.3}, {:.3}): use a smaller edge, or move the corners there further apart",
                p[i][0], p[i][1]
            )));
        }
    }
    // rim points that met are one point of the cap
    let one: Vec<usize> = (0..n)
        .map(|i| (0..i).rev().take_while(|&j| cap[j] == cap[i]).last().unwrap_or(i))
        .map(|i| if i > 0 && meets[i].is_some() && cap[0] == cap[i] { 0 } else { i })
        .collect();
    let kept: Vec<usize> = (0..n).filter(|&i| one[i] == i).collect();
    let flat: Vec<f64> = kept.iter().flat_map(|&i| cap[i]).collect();
    let fill = earcutr::earcut(&flat, &[], 2)
        .map_err(|e| RezeError::geom(format!("outline_solid: could not fill the outline: {e:?}")))?
        .into_iter()
        .map(|i| kept[i])
        .collect::<Vec<_>>();
    let filled: f64 = fill
        .chunks_exact(3)
        .map(|t| area(&[cap[t[0]], cap[t[1]], cap[t[2]]]).abs())
        .sum();
    if (filled - area(&cap)).abs() > 1e-6 * area(&cap).abs().max(1e-6) {
        return Err(RezeError::invalid(format!(
            "outline_solid: the outline through ({:.3}, {:.3}) crosses itself",
            p[0][0], p[0][1]
        )));
    }

    // rings of (inset, z) from the back cap to the front cap
    let steps = match edge {
        e if e <= 0.0 => 0,
        e if detail.is_some() => {
            arc_steps(e, std::f64::consts::FRAC_PI_2, detail.unwrap_or(e)).min(64)
        }
        e if e < 0.006 => 2,
        e if e < 0.03 => 4,
        _ => 8,
    };
    let back: Vec<(f64, f64)> = (0..=steps)
        .map(|k| {
            if steps == 0 {
                return (0.0, -depth / 2.0);
            }
            let (s, c) = (k as f64 / steps as f64 * std::f64::consts::FRAC_PI_2).sin_cos();
            (edge * (1.0 - s), -depth / 2.0 + edge * (1.0 - c))
        })
        .collect();
    let middle = depth - 2.0 * edge;
    let slices = match max_slice {
        Some(s) if s > 0.0 => ((middle / s).ceil() as usize).clamp(1, 10_000),
        _ => 1,
    };
    let mut rings = back.clone();
    rings.extend((1..slices).map(|k| (0.0, middle * (k as f64 / slices as f64 - 0.5))));
    rings.extend(back.iter().rev().map(|r| (r.0, -r.1)));

    let mut mesh = MeshData {
        closed: true,
        ..Default::default()
    };
    for r in &rings {
        for q in inset(r.0) {
            mesh.positions.push([q[0] as f32, q[1] as f32, r.1 as f32]);
        }
    }
    let w = n as u32;
    for j in 0..rings.len() as u32 - 1 {
        for i in 0..w {
            let (a, b) = (j * w + i, j * w + (i + 1) % w);
            mesh.indices.push([a, b, b + w]);
            mesh.indices.push([a, b + w, a + w]);
        }
    }
    let last = (rings.len() as u32 - 1) * w;
    for t in fill.chunks_exact(3) {
        let mut t = [t[0], t[1], t[2]];
        if area(&[cap[t[0]], cap[t[1]], cap[t[2]]]) < 0.0 {
            t.swap(1, 2);
        }
        let t = t.map(|i| i as u32);
        mesh.indices.push([t[0], t[2], t[1]]);
        mesh.indices.push(t.map(|i| i + last));
    }
    let last = last as usize;
    for i in mesh.indices.iter_mut().flatten() {
        let k = *i as usize;
        if k < n {
            *i = one[k] as u32;
        } else if k >= last {
            *i = (last + one[k - last]) as u32;
        }
    }
    mesh.indices.retain(|t| t[0] != t[1] && t[1] != t[2] && t[2] != t[0]);
    let count = mesh.positions.len();
    mesh.normals = vec![[0.0, 1.0, 0.0]; count];
    mesh.uvs = vec![[0.0, 0.0]; count];
    mesh.mat_slots = vec![0; mesh.indices.len()];
    let mut mesh = normals_uv::apply_weighted_normals(&mesh, 40.0, true)?;
    normals_uv::apply_project_uv(&mut mesh, reze_ops::UvMode::Box, 1.0)?;
    Ok(mesh)
}
