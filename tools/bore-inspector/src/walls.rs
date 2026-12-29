//! Infer axes from the longitudinal creases of inward-facing polygonal walls.
//! A plane cap, a bolt head and an equally round outside diameter are not seeds.
use crate::{
    rims::{self, Rim},
    spatial::Face,
};
use glam::{DVec2, DVec3};
use std::{collections::HashMap, f64::consts::TAU};

#[derive(Clone, Debug)]
pub struct Band {
    pub start: DVec3,
    pub axis: DVec3,
    pub length: f64,
    pub radius: f64,
    pub end_radius: f64,
    pub apothem_ratio: f64,
    /// True only for a taper that widens away from a straight wall.
    pub flare: bool,
    pub rims: [Rim; 2],
    pub part: usize,
    pub shell: usize,
}
impl Band {
    pub fn end(&self) -> DVec3 {
        self.start + self.axis * self.length
    }
}

// Longitudinal creases may be very shallow on dense bores. Across a
// diagonal the two halves of a quantized quad can disagree more strongly.
const CREASE: f64 = 0.0007;
const NONE: usize = usize::MAX;
type Neighbors = [usize; 3];

// Rejoin coincident render vertices split at UV and shading seams. Never
// weld different nodes: a press-fit insert is a different piece of material.
fn neighbors(faces: &mut [Face]) -> Vec<Neighbors> {
    let mut adj = vec![[NONE; 3]; faces.len()];
    let mut points = HashMap::new();
    let mut edges = HashMap::<(u32, u32), (usize, usize)>::new();
    let mut prev = NONE;
    for (i, face) in faces.iter().enumerate() {
        if face.part != prev {
            points.clear();
            edges.clear();
            prev = face.part;
        }
        let v = face.tri.map(|p| {
            let key = p.to_array().map(|x| (x * 1e5).round() as i64);
            let id = points.len() as u32;
            *points.entry(key).or_insert(id)
        });
        for k in 0..3 {
            let (a, b) = (v[k], v[(k + 1) % 3]);
            if a == b {
                continue;
            }
            let key = (a.min(b), a.max(b));
            if let Some((j, h)) = edges.remove(&key) {
                adj[i][k] = j;
                adj[j][h] = i;
            } else {
                edges.insert(key, (i, k));
            }
        }
    }
    adj
}

// A shell identity lets two opposed blind ends on one body describe an
// internal web, without joining nearby sleeves across empty air.
fn label(faces: &mut [Face], adj: &[Neighbors]) {
    let mut seen = vec![false; faces.len()];
    let mut shell = Vec::new();
    for i in 0..faces.len() {
        if seen[i] {
            continue;
        }
        seen[i] = true;
        shell.clear();
        shell.push(i);
        let mut pos = 0;
        let mut volume6 = 0.;
        let mut closed = true;
        let origin = faces[i].tri[0];
        while pos < shell.len() {
            let j = shell[pos];
            pos += 1;
            let [a, b, c] = faces[j].tri.map(|p| p - origin);
            volume6 += a.dot(b.cross(c));
            faces[j].shell = i;
            for n in adj[j] {
                if n == NONE {
                    closed = false
                } else if !seen[n] {
                    seen[n] = true;
                    shell.push(n);
                }
            }
        }
        if closed && volume6 < 0. {
            for &j in &shell {
                faces[j].normal = -faces[j].normal;
            }
        }
    }
}

// Signed turn is measured against the *geometric* normal of the first
// triangle (a closed shell's shading orientation may have been corrected).
fn turn(f: &Face, other: &Face, k: usize) -> f64 {
    let middle = f.tri[k];
    // Direction from the shared edge into the adjacent triangle.
    let side = f.normal.cross(f.edge(k)).normalize();
    let toward = other
        .tri
        .iter()
        .map(|&v| v - middle)
        .max_by(|a, b| a.dot(side).abs().total_cmp(&b.dot(side).abs()))
        .unwrap();
    let across = toward - side.cross(f.normal) * toward.dot(side.cross(f.normal));
    f.normal.dot(across.normalize_or_zero())
}

pub fn find(faces: &mut [Face]) -> Vec<Band> {
    let adj = neighbors(faces);
    label(faces, &adj);
    let mut bands = vec![];
    let mut stamp = vec![0usize; faces.len()];
    let mut tried = vec![[false; 3]; faces.len()];
    let mut patch = vec![];
    let mut hinges = vec![];
    let mut token = 0;
    for i in 0..faces.len() {
        for k in 0..3 {
            let j = adj[i][k];
            if j == NONE || i >= j || tried[i][k] {
                continue;
            }
            let f = &faces[i];
            if f.normal.dot(faces[j].normal) < 0.6 || turn(f, &faces[j], k) < CREASE {
                continue;
            }
            let axis = f.edge(k).normalize();
            token += 1;
            stamp[i] = token;
            patch.clear();
            patch.push(i);
            hinges.clear();
            let mut pos = 0;
            while pos < patch.len() {
                let t = patch[pos];
                pos += 1;
                let current = &faces[t];
                for (h, &n) in adj[t].iter().enumerate() {
                    if n == NONE {
                        continue;
                    }
                    let other = &faces[n];
                    if other.normal.dot(axis).abs() > 0.004
                        || other.normal.dot(current.normal) < 0.6
                    {
                        continue;
                    }
                    let bend = turn(current, other, h);
                    if bend < -0.015 {
                        continue;
                    }
                    if bend > CREASE && t < n {
                        let d = current.edge(h);
                        if d.normalize().dot(axis).abs() > 0.99998 {
                            tried[t][h] = true;
                            hinges.push((current.tri[h], d));
                        }
                    }
                    if stamp[n] != token {
                        stamp[n] = token;
                        patch.push(n);
                    }
                }
            }
            if hinges.len() >= 8 {
                if let Some(b) = fit(faces, &patch, &hinges, axis) {
                    bands.push(b);
                }
            }
        }
    }
    bands
}

// Least-squares circle in a centered coordinate system. Use only the
// creases: vertices introduced by cutting a polygon lie *inside* its circle.
fn circle(points: &[DVec2]) -> Option<(DVec2, f64)> {
    let mean = points.iter().sum::<DVec2>() / points.len() as f64;
    let (mut xx, mut xy, mut yy) = (0., 0., 0.);
    let mut rhs = DVec2::ZERO;
    for &p in points {
        let q = p - mean;
        xx += q.x * q.x;
        xy += q.x * q.y;
        yy += q.y * q.y;
        rhs += q * q.length_squared();
    }
    let det = xx * yy - xy * xy;
    if det <= 1e-10 * (xx + yy).powi(2) {
        return None;
    }
    let c = mean + 0.5 * DVec2::new(yy * rhs.x - xy * rhs.y, xx * rhs.y - xy * rhs.x) / det;
    let r = points.iter().map(|p| p.distance(c)).sum::<f64>() / points.len() as f64;
    if !r.is_finite() || r < 0.01 {
        return None;
    }
    Some((c, r))
}

fn fit(faces: &[Face], patch: &[usize], hinges: &[(DVec3, DVec3)], seed: DVec3) -> Option<Band> {
    let mut axis = hinges
        .iter()
        .map(|&(_, d)| d * d.dot(seed).signum())
        .sum::<DVec3>()
        .try_normalize()?;
    if axis[axis.abs().max_position()] < 0. {
        axis = -axis
    }
    let (u, v) = axis.any_orthonormal_pair();
    let reference = hinges[0].0;
    let project = |p: DVec3| DVec2::new((p - reference).dot(u), (p - reference).dot(v));
    let pts: Vec<_> = hinges.iter().map(|&(a, d)| project(a + 0.5 * d)).collect();
    let (c, r) = circle(&pts)?;
    let tol = (r * 0.002).max(0.001);
    if pts.iter().any(|q| (q.distance(c) - r).abs() > tol) {
        return None;
    }
    let mut angles: Vec<_> = pts.iter().map(|p| (*p - c).to_angle()).collect();
    angles.sort_unstable_by(f64::total_cmp);
    let mut prev = angles[angles.len() - 1] - TAU;
    let mut count = 0;
    for a in angles {
        // Allow a narrow keyway interrupting an otherwise circular bore.
        if a - prev > 0.91 {
            return None;
        }
        if a - prev > 0.0001 {
            count += 1;
        }
        prev = a;
    }
    if count < 8 {
        return None;
    }
    let center = reference + c.x * u + c.y * v;
    let [(low, first), (high, last)] = rims::fit(center, axis, hinges, r)?;
    let mut inscribed = r;
    for &i in patch {
        let f = &faces[i];
        let [a, b, d] = f.tri;
        if f.normal.dot(center - (a + b + d) / 3.) < 0.82 * r {
            return None;
        }
        for k in 0..3 {
            let p = f.tri[k];

            let x = project(p) - c;
            let y = project(f.tri[(k + 1) % 3]) - c;
            let e = y - x;
            let t = if e.length_squared() > 0. {
                (-x.dot(e) / e.length_squared()).clamp(0., 1.)
            } else {
                0.
            };
            inscribed = inscribed.min((x + t * e).length());
        }
    }
    if high - low < 0.001 || inscribed < 0.90 * r {
        return None;
    }
    let f = &faces[patch[0]];
    Some(Band {
        start: center + low * axis,
        axis,
        length: high - low,
        radius: r,
        end_radius: r,
        apothem_ratio: inscribed / r,
        flare: false,
        rims: [first, last],
        part: f.part,
        shell: f.shell,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{spatial, Part};
    #[test]
    fn very_fine_tessellation_is_still_a_circle() {
        let mut triangles = vec![];
        let sides = 4096;
        let p = |i: usize, z: f64| {
            let angle = TAU * (i % sides) as f64 / sides as f64;
            DVec3::new(9. * angle.cos(), 9. * angle.sin(), z)
        };
        for i in 0..sides {
            let (a, b, c, d) = (p(i, 0.), p(i, 30.), p(i + 1, 30.), p(i + 1, 0.));
            triangles.extend([[a, b, c], [a, c, d]]);
        }
        let mut faces = spatial::faces(&mut [Part {
            name: String::new(),
            triangles,
        }]);
        let walls = find(&mut faces);
        assert_eq!(walls.len(), 1);
        assert!((walls[0].radius - 9.).abs() < 1e-6);
    }
}
