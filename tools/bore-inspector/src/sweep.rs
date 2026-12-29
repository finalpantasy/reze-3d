//! Narrow phase in an orthonormal bore frame (z along the fitted axis).
//! The sweep uses triangle extrema, not a fixed sample pitch. Even a thin
//! membrane between two stations, or a fin missing the center line, counts.
use crate::Triangle;
use glam::{DVec2, DVec3};

#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub lo: f64,
    pub hi: f64,
    pub clearance: f64,
}

pub struct Frame {
    pub base: DVec3,
    pub axis: DVec3,
    u: DVec3,
    v: DVec3,
}

impl Frame {
    pub fn new(base: DVec3, axis: DVec3) -> Self {
        let (u, v) = axis.any_orthonormal_pair();
        Self { base, axis, u, v }
    }
    pub fn local(&self, p: DVec3) -> DVec3 {
        let d = p - self.base;
        DVec3::new(d.dot(self.u), d.dot(self.v), d.dot(self.axis))
    }
    pub fn at(&self, z: f64) -> DVec3 {
        self.base + z * self.axis
    }
}

// Orthogonal projection onto the triangle plane, along the bore axis.
// Barycentric inclusion handles center vertices and diagonals. The caller
// coalesces coincident crossings by shell, before pairing entry and exit.
fn height(t: Triangle, xy: DVec2) -> Option<f64> {
    let [a, b, c] = t;
    let u = b - a;
    let v = c - a;
    let d = xy - a.truncate();
    let det = u.truncate().perp_dot(v.truncate());
    if det.abs() <= 1e-14 * u.length() * v.length() {
        return None;
    }
    let s = d.perp_dot(v.truncate()) / det;
    let h = u.truncate().perp_dot(d) / det;
    if s < -1e-8 || h < -1e-8 || s + h > 1. + 1e-8 {
        return None;
    }
    Some(a.z + s * u.z + h * v.z)
}

pub fn crossing(t: Triangle) -> Option<f64> {
    height(t, DVec2::ZERO)
}

// Clip before measuring. Two rim planes leave at most five vertices.
fn clip(input: &[DVec3], out: &mut [DVec3; 6], distance: impl Fn(DVec3) -> f64) -> usize {
    let mut n = 0;
    let mut a = input[input.len() - 1];
    let mut da = distance(a);
    for &b in input {
        let db = distance(b);
        if (da >= 0.) != (db >= 0.) {
            out[n] = a.lerp(b, da / (da - db));
            n += 1;
        }
        if db >= 0. {
            out[n] = b;
            n += 1;
        }
        a = b;
        da = db;
    }
    n
}

/// Finite inscribed cylinder or frustum. Only straight sections may
/// have tilted ends. Parameters are expressed in the shared bore frame.
pub struct Gauge {
    pub lo: f64,
    pub hi: f64,
    pub lower_slope: DVec2,
    pub upper_slope: DVec2,
    pub start_radius: f64,
    pub taper: f64,
}
impl Gauge {
    pub fn radius(&self, z: f64) -> f64 {
        self.start_radius + (z - self.lo) * self.taper
    }

    /// Intersect [a,b] with the lateral surface by solving
    /// |xy(a + t*d)|^2 = (r(a) + t*dr)^2. Return the interval inside.
    fn edge_interval(&self, a: DVec3, b: DVec3) -> Option<(f64, f64)> {
        let p = a.truncate();
        let d = (b - a).truncate();
        let r = self.radius(a.z);
        let dr = (b.z - a.z) * self.taper;
        let aa = d.length_squared() - dr * dr;
        let bb = p.dot(d) - r * dr;
        let cc = p.length_squared() - r * r;
        let inside_a = cc < 0.;
        let inside_b = b.truncate().length_squared() < self.radius(b.z).powi(2);
        if inside_a && inside_b {
            return Some((0., 1.));
        }
        // The positive-radius frustum is convex. An edge with both ends
        // outside can enter it only if the quadratic has a minimum inside.
        if !inside_a && !inside_b && (aa <= 0. || bb >= 0. || -bb >= aa) {
            return None;
        }
        let disc = bb * bb - aa * cc;
        if disc <= 0. {
            return None;
        }
        let q = -bb - disc.sqrt().copysign(bb);
        let x = cc / q;
        let y = if aa != 0. { q / aa } else { x };
        let (left, right) = (x.min(y), x.max(y));
        if !inside_a && !inside_b {
            return Some((left.max(0.), right.min(1.)));
        }
        let t = if (0.0..=1.0).contains(&x) { x } else { y }.clamp(0., 1.);
        if inside_a {
            Some((0., t))
        } else {
            Some((t, 1.))
        }
    }

    /// The extrema occur on polygon edges or at tangencies between the
    /// lateral surface and the triangle plane, possibly far from any vertex.
    pub fn intrusion(&self, t: Triangle) -> Option<Span> {
        let lower = |p: DVec3| p.z - self.lo - self.lower_slope.dot(p.truncate());
        let upper = |p: DVec3| self.hi + self.upper_slope.dot(p.truncate()) - p.z;
        let mut buf = [DVec3::ZERO; 6];
        let mut poly = [DVec3::ZERO; 6];
        let n = clip(&t, &mut buf, lower);
        if n == 0 {
            return None;
        }
        let n = clip(&buf[..n], &mut poly, upper);
        if n == 0 {
            return None;
        }
        let mut span = Span {
            lo: f64::INFINITY,
            hi: f64::NEG_INFINITY,
            clearance: f64::INFINITY,
        };
        let mut include = |p: DVec3| {
            span.lo = span.lo.min(p.z);
            span.hi = span.hi.max(p.z);
            span.clearance = span.clearance.min(p.truncate().length());
        };
        let mut a = poly[n - 1];
        for &b in &poly[..n] {
            if let Some((l, h)) = self.edge_interval(a, b) {
                include(a.lerp(b, l));
                include(a.lerp(b, h));
                let e = (b - a).truncate();
                if e.length_squared() > 0. && h >= l {
                    let nearest = (-a.truncate().dot(e) / e.length_squared()).clamp(l, h);
                    include(a.lerp(b, nearest));
                }
            }
            a = b;
        }
        if let Some(z) = crossing(t).filter(|z| *z >= self.lo && *z <= self.hi) {
            include(DVec3::Z * z);
        }
        let normal = (t[1] - t[0]).cross(t[2] - t[0]);
        if let Some(dir) = normal.truncate().try_normalize() {
            for radial in [dir, -dir] {
                let p = (radial * self.start_radius).extend(self.lo);
                let v = (radial * self.taper).extend(1.);
                let denom = normal.dot(v);
                if denom.abs() < 1e-14 * normal.length() {
                    continue;
                }
                let q = p + v * (normal.dot(t[0] - p) / denom);
                if lower(q) >= 0. && upper(q) >= 0. && height(t, q.truncate()).is_some() {
                    include(q);
                }
            }
        }
        (span.lo <= span.hi).then_some(span)
    }
}

#[cfg(test)]
fn intrusion(t: Triangle, r: f64, lo: f64, hi: f64) -> Option<Span> {
    Gauge {
        lo,
        hi,
        lower_slope: DVec2::ZERO,
        upper_slope: DVec2::ZERO,
        start_radius: r,
        taper: 0.,
    }
    .intrusion(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inclined_plane_covers_disk_but_no_vertex_or_edge_is_inside() {
        let t = [(-40., -40.), (40., -40.), (0., 40.)].map(|(x, y)| DVec3::new(x, y, 2. + 0.5 * x));
        let s = intrusion(t, 4., -8., 8.).unwrap();
        assert!(s.lo.abs() < 1e-10 && (s.hi - 4.).abs() < 1e-10 && s.clearance == 0.);
    }
    #[test]
    fn grazing_edge_cuts_only_a_short_interval() {
        let t = [
            DVec3::new(3., -10., -10.),
            DVec3::new(3., 10., 10.),
            DVec3::new(30., 10., 10.),
        ];
        assert!(intrusion(t, 2.99, -11., 11.).is_none());
        let s = intrusion(t, 5., -11., 3.).unwrap();
        assert!((s.lo + 4.).abs() < 1e-9 && s.hi == 3. && (s.clearance - 3.).abs() < 1e-9);
    }
}
