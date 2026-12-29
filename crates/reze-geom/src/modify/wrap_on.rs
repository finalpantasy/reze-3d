//! Lays a flat detail on a curved body: the detail's x/y find a place on the body and its
//! z becomes the height over the surface there, along the smooth normal.

use super::bad;
use super::topo::{Deform, Topo};
use glam::DVec3;
use rayon::prelude::*;
use reze_types::{MeshData, RezeResult};

const BANDS: usize = 256;
/// Faces meeting flatter than this (cosine of 40 degrees) share one smooth normal.
const SMOOTH: f64 = 0.766;

/// The body's triangles, sorted into bands along the axis every ray is square to.
struct Target {
    tris: Vec<[DVec3; 3]>,
    normals: Vec<[DVec3; 3]>,
    across: DVec3,
    from: f64,
    step: f64,
    bands: Vec<Vec<u32>>,
}

impl Target {
    fn new(body: &Topo, across: DVec3) -> Target {
        let tris: Vec<[DVec3; 3]> =
            body.t.iter().map(|t| t.map(|i| body.v[i as usize])).collect();
        let face: Vec<DVec3> = tris.iter().map(|[a, b, c]| (*b - *a).cross(*c - *a)).collect();
        let mut at_point: Vec<Vec<u32>> = vec![Vec::new(); body.v.len()];
        for (f, t) in body.t.iter().enumerate() {
            for &i in t {
                at_point[i as usize].push(f as u32);
            }
        }
        let normals = body
            .t
            .iter()
            .zip(&face)
            .map(|(t, n)| {
                let own = n.normalize_or_zero();
                t.map(|i| {
                    at_point[i as usize]
                        .iter()
                        .map(|&f| face[f as usize])
                        .filter(|m| m.normalize_or_zero().dot(own) > SMOOTH)
                        .sum::<DVec3>()
                        .normalize_or(own)
                })
            })
            .collect();
        let (lo, hi) = body.v.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| {
            (lo.min(p.dot(across)), hi.max(p.dot(across)))
        });
        let step = ((hi - lo) / BANDS as f64).max(1e-12);
        let mut bands = vec![Vec::new(); BANDS];
        for (f, t) in tris.iter().enumerate() {
            let h = t.map(|p| p.dot(across));
            let band = |x: f64| (((x - lo) / step).max(0.0) as usize).min(BANDS - 1);
            let (a, b) = (h[0].min(h[1]).min(h[2]), h[0].max(h[1]).max(h[2]));
            for list in &mut bands[band(a - 1e-9)..=band(b + 1e-9)] {
                list.push(f as u32);
            }
        }
        Target { tris, normals, across, from: lo, step, bands }
    }

    /// The first hit coming from far out toward `origin` along `-out`, and the normal there.
    fn hit(&self, origin: DVec3, out: DVec3) -> Option<(DVec3, DVec3)> {
        let x = (origin.dot(self.across) - self.from) / self.step;
        if !(-1e-6..=BANDS as f64 + 1e-6).contains(&x) {
            return None;
        }
        let mut best: Option<(f64, u32, f64, f64)> = None;
        for &f in &self.bands[(x.max(0.0) as usize).min(BANDS - 1)] {
            let [a, b, c] = self.tris[f as usize];
            let (e1, e2) = (b - a, c - a);
            let p = out.cross(e2);
            let det = e1.dot(p);
            if det.abs() < 1e-18 {
                continue;
            }
            let s = origin - a;
            let u = s.dot(p) / det;
            let q = s.cross(e1);
            let v = out.dot(q) / det;
            if u < -1e-7 || v < -1e-7 || u + v > 1.0 + 1e-7 {
                continue;
            }
            let t = e2.dot(q) / det;
            if best.is_none_or(|b| t > b.0) {
                best = Some((t, f, u, v));
            }
        }
        best.map(|(t, f, u, v)| {
            let [a, b, c] = self.normals[f as usize];
            let n = (a * (1.0 - u - v) + b * u + c * v).normalize_or(out);
            // a normal leaning away from the ray would fold the detail over
            (origin + out * t, if n.dot(out) > 0.05 { n } else { out })
        })
    }
}

/// `from` is the side the detail sits on; zero means wrapped round the body's upright axis.
pub(super) fn wrap_on(base: &MeshData, onto: &MeshData, from: DVec3) -> RezeResult<MeshData> {
    let body = Topo::of(onto);
    if body.t.is_empty() {
        return Err(bad("wrap_on: the body is empty"));
    }
    let (lo, hi) = onto.bounds();
    let lo = DVec3::new(lo[0] as f64, lo[1] as f64, lo[2] as f64);
    let hi = DVec3::new(hi[0] as f64, hi[1] as f64, hi[2] as f64);
    let (mid, size) = ((lo + hi) * 0.5, hi - lo);
    let around = from == DVec3::ZERO;
    let across = if around || from.y == 0.0 { DVec3::Y } else { DVec3::Z };
    let target = Target::new(&body, across);

    let (dlo, dhi) = base.bounds();
    // the radius that turns the detail's x into an angle: the middle one at its own height
    let radius = if around {
        let y = (dlo[1] + dhi[1]) as f64 * 0.5;
        let mut r: Vec<f64> = (0..32)
            .filter_map(|k| {
                let (s, c) = (std::f64::consts::TAU * (k as f64 + 0.5) / 32.0).sin_cos();
                let out = DVec3::new(s, 0.0, c);
                let axis = DVec3::new(mid.x, y, mid.z);
                target.hit(axis, out).map(|(p, _)| (p - axis).dot(out))
            })
            .filter(|r| *r > 1e-6)
            .collect();
        r.sort_by(f64::total_cmp);
        let Some(&r) = r.get(r.len() / 2) else {
            return Err(bad(format!(
                "wrap_on: nothing of the body at height {:.1} mm, the middle of the detail; move the detail up or down (y)",
                y * 1000.0
            )));
        };
        let (wide, round) = ((dhi[0] - dlo[0]) as f64, std::f64::consts::TAU * r);
        if wide > round * 1.001 {
            return Err(bad(format!(
                "wrap_on: the detail is {:.1} mm wide (x) but the body is only {:.1} mm round there, so it would overlap itself",
                wide * 1000.0,
                round * 1000.0
            )));
        }
        r
    } else {
        0.0
    };

    // never finer than the detail itself can show, however small the body
    let span = (0..3).map(|k| (dhi[k] - dlo[k]) as f64).fold(0.0, f64::max);
    let mut fine = (size.length() / 64.0).max(span / 200.0);
    if around {
        fine = fine.min(radius * std::f64::consts::PI / 24.0);
    }
    let mut shape = Deform::refined(base.clone(), fine.max(1e-5))?;
    let t = &mut shape.topo;

    // for one side: the detail's x and y run along these, seen from that side
    let up = if from.y == 0.0 { DVec3::Y } else { DVec3::Z * -from.y };
    let right = up.cross(from);
    let missed: usize = t
        .v
        .par_iter_mut()
        .map(|v| {
            let (origin, out) = if around {
                let (s, c) = (v.x / radius).sin_cos();
                (DVec3::new(mid.x, v.y, mid.z), DVec3::new(s, 0.0, c))
            } else {
                (right * v.x + up * v.y + from * mid.dot(from), from)
            };
            match target.hit(origin, out) {
                Some((p, n)) => {
                    *v = p + n * v.z;
                    0
                }
                None => 1,
            }
        })
        .sum();
    if missed > 0 {
        return Err(bad(format!(
            "wrap_on: {missed} of {} points of the detail miss the body (body is {:.1} x {:.1} x {:.1} mm, x y z); make the detail smaller or move it over the body",
            t.v.len(),
            size.x * 1000.0,
            size.y * 1000.0,
            size.z * 1000.0
        )));
    }
    shape.mesh()
}
