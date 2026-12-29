//! Fit mouth planes at the bore center. Bounding the entire wall axially
//! would overstate the depth through a tilted plate or curved shell.
use glam::{DVec2, DVec3};

#[derive(Default, Clone, Copy, Debug)]
pub struct Rim {
    // World-space gradient of the axial coordinate over the radial plane.
    pub gradient: DVec3,
    pub residual: f64,
}

/// The ends of a crease can be split by triangulation. Collapse each
/// generator to its extreme pair before giving it one vote in the fit.
pub fn fit(
    center: DVec3,
    axis: DVec3,
    edges: &[(DVec3, DVec3)],
    r: f64,
) -> Option<[(f64, Rim); 2]> {
    let (u, v) = axis.any_orthonormal_pair();
    let mut points: Vec<_> = edges
        .iter()
        .map(|&(a, d)| {
            let p = a - center;
            let z = p.dot(axis);
            let h = z + d.dot(axis);
            let mid = p + d * 0.5;
            (DVec2::new(mid.dot(u), mid.dot(v)), [z.min(h), z.max(h)])
        })
        .collect();
    points.sort_unstable_by(|a, b| a.0.to_angle().total_cmp(&b.0.to_angle()));
    points.dedup_by(|a, b| {
        if a.0.distance(b.0) > r * 1e-4 {
            return false;
        }
        b.1[0] = b.1[0].min(a.1[0]);
        b.1[1] = b.1[1].max(a.1[1]);
        true
    });
    let mean = points.iter().map(|p| p.0).sum::<DVec2>() / points.len() as f64;
    let mut result = [(0., Rim::default()); 2];
    for (end, slot) in result.iter_mut().enumerate() {
        let z = points.iter().map(|p| p.1[end]).sum::<f64>() / points.len() as f64;
        let (mut xx, mut xy, mut yy) = (0., 0., 0.);
        let mut rhs = DVec2::ZERO;
        for &(p, h) in &points {
            let q = p - mean;
            xx += q.x * q.x;
            xy += q.x * q.y;
            yy += q.y * q.y;
            rhs += q * (h[end] - z);
        }
        let det = xx * yy - xy * xy;
        if det <= 1e-10 * (xx + yy).powi(2) {
            return None;
        }
        let slope = DVec2::new(yy * rhs.x - xy * rhs.y, xx * rhs.y - xy * rhs.x) / det;
        let at_axis = z - slope.dot(mean);
        let residual = points
            .iter()
            .map(|&(p, h)| (h[end] - at_axis - p.dot(slope)).abs())
            .fold(0., f64::max);
        *slot = (
            at_axis,
            Rim {
                gradient: u * slope.x + v * slope.y,
                residual,
            },
        );
    }
    Some(result)
}
