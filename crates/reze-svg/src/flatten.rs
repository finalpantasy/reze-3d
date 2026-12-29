//! Adaptive flatness-based de Casteljau Bezier subdivision and W3C SVG2 elliptical arc flattening.

use crate::parser::{Affine2D, FillRule, PathCmd, SvgDoc};
use reze_types::{RezeError, RezeResult};
use std::f64::consts::{PI, TAU};

const MAX_FLATTEN_DEPTH: u32 = 16;
const MAX_FLATTENED_POINTS: usize = 250_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Contour {
    pub pts: Vec<[f64; 2]>,
    pub fill_rule: FillRule,
}

/// Flatten all shapes in `doc` into closed polygonal contours in SVG coordinate space.
/// `tol` is the maximum chord error in world/output units after each shape's `transform`.
pub fn flatten_doc(doc: &SvgDoc, tol: f64) -> RezeResult<Vec<Contour>> {
    flatten_doc_with_shape_ids(doc, tol).map(|(contours, _)| contours)
}

/// Preserve source element identity for path-aware extrusion without changing
/// the public Contour representation or legacy flatten_doc caller contract.
pub(crate) fn flatten_doc_with_shape_ids(
    doc: &SvgDoc,
    tol: f64,
) -> RezeResult<(Vec<Contour>, Vec<usize>)> {
    if !tol.is_finite() || tol <= 0.0 {
        return Err(RezeError::invalid("svg: flatness tolerance must be finite and > 0"));
    }
    let mut contours = Vec::new();
    let mut shape_ids = Vec::new();
    let mut total_pts = 0usize;

    for (shape_id, shape) in doc.shapes.iter().enumerate() {
        let local_tol = (tol / shape.transform.max_scale().max(1e-6)).max(1e-9);
        let mut curr = [0.0f64, 0.0];
        let mut sub_start = [0.0f64, 0.0];
        let mut ring: Vec<[f64; 2]> = Vec::new();

        let flush = |ring: &mut Vec<[f64; 2]>,
                     contours: &mut Vec<Contour>,
                     total_pts: &mut usize|
         -> RezeResult<()> {
            if ring.len() >= 3 {
                clean_ring(ring, tol * 0.01);
                if ring.len() >= 3 && signed_area_2d(ring).abs() > 1e-12 {
                    *total_pts += ring.len();
                    if *total_pts > MAX_FLATTENED_POINTS {
                        return Err(RezeError::invalid(format!(
                            "svg: flattened point count exceeds limit ({MAX_FLATTENED_POINTS})"
                        )));
                    }
                    contours.push(Contour {
                        pts: std::mem::take(ring),
                        fill_rule: shape.fill_rule,
                    });
                    return Ok(());
                }
            }
            ring.clear();
            Ok(())
        };

        for &cmd in &shape.cmds {
            match cmd {
                PathCmd::MoveTo(p) => {
                    flush(&mut ring, &mut contours, &mut total_pts)?;
                    curr = p;
                    sub_start = p;
                    push_tf(&mut ring, shape.transform, p)?;
                }
                PathCmd::LineTo(p) => {
                    if ring.is_empty() {
                        push_tf(&mut ring, shape.transform, curr)?;
                    }
                    push_tf(&mut ring, shape.transform, p)?;
                    curr = p;
                }
                PathCmd::CubicTo(c1, c2, p3) => {
                    if ring.is_empty() {
                        push_tf(&mut ring, shape.transform, curr)?;
                    }
                    flatten_cubic(
                        curr,
                        c1,
                        c2,
                        p3,
                        local_tol,
                        0,
                        shape.transform,
                        &mut ring,
                    )?;
                    curr = p3;
                }
                PathCmd::QuadTo(c1, p2) => {
                    if ring.is_empty() {
                        push_tf(&mut ring, shape.transform, curr)?;
                    }
                    flatten_quad(curr, c1, p2, local_tol, 0, shape.transform, &mut ring)?;
                    curr = p2;
                }
                PathCmd::ArcTo { rx, ry, x_axis_rot_deg, large_arc, sweep, to } => {
                    if ring.is_empty() {
                        push_tf(&mut ring, shape.transform, curr)?;
                    }
                    flatten_arc(
                        curr,
                        rx,
                        ry,
                        x_axis_rot_deg,
                        large_arc,
                        sweep,
                        to,
                        local_tol,
                        shape.transform,
                        &mut ring,
                    )?;
                    curr = to;
                }
                PathCmd::Close => {
                    flush(&mut ring, &mut contours, &mut total_pts)?;
                    curr = sub_start;
                }
            }
            if ring.len() + total_pts > MAX_FLATTENED_POINTS {
                return Err(RezeError::invalid(format!(
                    "svg: flattened point count exceeds limit ({MAX_FLATTENED_POINTS})"
                )));
            }
        }
        flush(&mut ring, &mut contours, &mut total_pts)?;
        shape_ids.resize(contours.len(), shape_id);
    }

    Ok((contours, shape_ids))
}

#[inline]
fn push_tf(out: &mut Vec<[f64; 2]>, tf: Affine2D, p: [f64; 2]) -> RezeResult<()> {
    let q = tf.apply(p);
    if !q[0].is_finite() || !q[1].is_finite() {
        return Err(RezeError::invalid("svg: non-finite vertex after transform"));
    }
    out.push(q);
    Ok(())
}

#[inline]
fn mid(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]
}

fn flatten_quad(
    p0: [f64; 2],
    p1: [f64; 2],
    p2: [f64; 2],
    tol: f64,
    depth: u32,
    tf: Affine2D,
    out: &mut Vec<[f64; 2]>,
) -> RezeResult<()> {
    let err_x = p0[0] - 2.0 * p1[0] + p2[0];
    let err_y = p0[1] - 2.0 * p1[1] + p2[1];
    if depth >= MAX_FLATTEN_DEPTH || err_x * err_x + err_y * err_y <= 16.0 * tol * tol {
        return push_tf(out, tf, p2);
    }
    let m01 = mid(p0, p1);
    let m12 = mid(p1, p2);
    let m = mid(m01, m12);
    flatten_quad(p0, m01, m, tol, depth + 1, tf, out)?;
    flatten_quad(m, m12, p2, tol, depth + 1, tf, out)
}

#[allow(clippy::too_many_arguments)]
fn flatten_cubic(
    p0: [f64; 2],
    p1: [f64; 2],
    p2: [f64; 2],
    p3: [f64; 2],
    tol: f64,
    depth: u32,
    tf: Affine2D,
    out: &mut Vec<[f64; 2]>,
) -> RezeResult<()> {
    // Classic cubic flatness bound: max(|3*p1 - 2*p0 - p3|, |3*p2 - 2*p3 - p0|) <= 4*tol.
    let ux = (3.0 * p1[0] - 2.0 * p0[0] - p3[0]).abs();
    let uy = (3.0 * p1[1] - 2.0 * p0[1] - p3[1]).abs();
    let vx = (3.0 * p2[0] - 2.0 * p3[0] - p0[0]).abs();
    let vy = (3.0 * p2[1] - 2.0 * p3[1] - p0[1]).abs();
    let max_x = ux.max(vx);
    let max_y = uy.max(vy);
    if depth >= MAX_FLATTEN_DEPTH || max_x * max_x + max_y * max_y <= 16.0 * tol * tol {
        return push_tf(out, tf, p3);
    }
    let p01 = mid(p0, p1);
    let p12 = mid(p1, p2);
    let p23 = mid(p2, p3);
    let p012 = mid(p01, p12);
    let p123 = mid(p12, p23);
    let m = mid(p012, p123);
    flatten_cubic(p0, p01, p012, m, tol, depth + 1, tf, out)?;
    flatten_cubic(m, p123, p23, p3, tol, depth + 1, tf, out)
}

/// W3C SVG2 Appendix F.6.5/F.6.6 endpoint-to-center elliptical arc parameterization.
#[allow(clippy::too_many_arguments)]
fn flatten_arc(
    p1: [f64; 2],
    rx_in: f64,
    ry_in: f64,
    phi_deg: f64,
    large_arc: bool,
    sweep: bool,
    p2: [f64; 2],
    tol: f64,
    tf: Affine2D,
    out: &mut Vec<[f64; 2]>,
) -> RezeResult<()> {
    let dx = p1[0] - p2[0];
    let dy = p1[1] - p2[1];
    if dx.hypot(dy) <= 1e-12 {
        return Ok(());
    }
    let mut rx = rx_in.abs();
    let mut ry = ry_in.abs();
    if rx <= 1e-12 || ry <= 1e-12 {
        return push_tf(out, tf, p2);
    }

    let phi = phi_deg.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();

    // Step 1: Compute (x1', y1')
    let hx = dx * 0.5;
    let hy = dy * 0.5;
    let x1p = cos_phi * hx + sin_phi * hy;
    let y1p = -sin_phi * hx + cos_phi * hy;

    // Ensure radii are large enough (SVG2 F.6.6)
    let x1p2 = x1p * x1p;
    let y1p2 = y1p * y1p;
    let mut rx2 = rx * rx;
    let mut ry2 = ry * ry;
    let lambda = x1p2 / rx2 + y1p2 / ry2;
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
        rx2 = rx * rx;
        ry2 = ry * ry;
    }

    // Step 2: Compute (cx', cy')
    let num = (rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2).max(0.0);
    let den = (rx2 * y1p2 + ry2 * x1p2).max(1e-30);
    let coef = (num / den).sqrt() * if large_arc == sweep { -1.0 } else { 1.0 };
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * (-ry * x1p / rx);

    // Step 3: Compute center (cx, cy)
    let mx = (p1[0] + p2[0]) * 0.5;
    let my = (p1[1] + p2[1]) * 0.5;
    let cx = cos_phi * cxp - sin_phi * cyp + mx;
    let cy = sin_phi * cxp + cos_phi * cyp + my;

    // Step 4: Compute theta1 and dtheta
    let u = [(x1p - cxp) / rx, (y1p - cyp) / ry];
    let v = [(-x1p - cxp) / rx, (-y1p - cyp) / ry];
    let theta1 = vec_angle([1.0, 0.0], u);
    let mut dtheta = vec_angle(u, v);
    if !sweep && dtheta > 0.0 {
        dtheta -= TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += TAU;
    }

    // Choose step count from sagitta error bound: r_max * (1 - cos(step / 2)) <= tol
    let r_max = rx.max(ry);
    let cos_half = (1.0 - (tol / r_max).clamp(1e-6, 0.5)).clamp(-1.0, 1.0);
    let max_step = (2.0 * cos_half.acos()).max(TAU / 256.0).min(PI / 4.0);
    let steps = ((dtheta.abs() / max_step).ceil() as usize).clamp(2, 256);

    for i in 1..steps {
        let t = theta1 + dtheta * (i as f64 / steps as f64);
        let (st, ct) = t.sin_cos();
        let ex = rx * ct;
        let ey = ry * st;
        let p = [cos_phi * ex - sin_phi * ey + cx, sin_phi * ex + cos_phi * ey + cy];
        push_tf(out, tf, p)?;
    }
    push_tf(out, tf, p2)
}

#[inline]
fn vec_angle(u: [f64; 2], v: [f64; 2]) -> f64 {
    let cross = u[0] * v[1] - u[1] * v[0];
    let dot = u[0] * v[0] + u[1] * v[1];
    cross.atan2(dot)
}

pub(crate) fn signed_area_2d(pts: &[[f64; 2]]) -> f64 {
    let n = pts.len();
    if n < 3 {
        return 0.0;
    }
    let mut sum = 0.0f64;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    0.5 * sum
}

fn clean_ring(ring: &mut Vec<[f64; 2]>, eps: f64) {
    let eps2 = (eps.max(1e-9)).powi(2);
    let mut dedup: Vec<[f64; 2]> = Vec::with_capacity(ring.len());
    for &p in ring.iter() {
        if let Some(&last) = dedup.last() {
            let dx = p[0] - last[0];
            let dy = p[1] - last[1];
            if dx * dx + dy * dy <= eps2 {
                continue;
            }
        }
        dedup.push(p);
    }
    while dedup.len() > 2 {
        let first = dedup[0];
        let last = dedup[dedup.len() - 1];
        let dx = first[0] - last[0];
        let dy = first[1] - last[1];
        if dx * dx + dy * dy <= eps2 {
            dedup.pop();
        } else {
            break;
        }
    }
    *ring = dedup;
}
