//! Follow full annular sloped faces out of a detected wall. Each lathe strip
//! contributes one rim edge per sector. A single tab touching a rim cannot
//! extend it, and outward rounds on the body have the wrong normal.
use crate::{
    spatial::{Face, Index},
    sweep::Frame,
    walls::Band,
};
use std::f64::consts::TAU;

pub fn extend(bands: &mut Vec<Band>, faces: &[Face], index: &Index) {
    let initial = bands.len();
    for i in 0..initial {
        let seed = bands[i].clone();
        let frame = Frame::new(seed.start, seed.axis);
        let ids = index.query(seed.start, seed.axis, seed.radius * 1.05);
        let tol = (seed.radius * 1e-4).max(0.001);
        let mut strips = vec![];
        for &j in &ids {
            let f = &faces[j];
            if f.shell != seed.shell {
                continue;
            }
            let axial = seed.axis.dot(f.normal).abs();
            if !(0.002..0.999999).contains(&axial) {
                continue;
            }
            let t = f.tri.map(|v| frame.local(v));
            for k in 0..3 {
                let (a, b, c) = (t[k], t[(k + 1) % 3], t[(k + 2) % 3]);
                let (p, q) = (a.truncate(), b.truncate());
                if (a.z - b.z).abs() > tol
                    || (a.z - c.z).abs() < tol
                    || (p.length() - q.length()).abs() > tol
                {
                    continue;
                }
                let radius = (p.length() + q.length()) * 0.5;
                let next = c.truncate().length();
                if radius < tol || (next - radius).abs() < tol * 0.1 {
                    continue;
                }
                let radial = f.tri[k] - frame.at(a.z);
                if f.normal.dot(radial) >= 0. {
                    continue;
                }
                let angle = p.perp_dot(q).atan2(p.dot(q)).abs();
                if !(0.0001..0.91).contains(&angle) {
                    continue;
                }
                // A triangulated bevel can twist slightly from ring to ring.
                // Its diagonal can span more angle than either circular edge.
                let mut sector = angle;
                if next > tol {
                    let tip = c.truncate();
                    for x in [p, q] {
                        sector = sector.max(x.perp_dot(tip).atan2(x.dot(tip)).abs());
                    }
                }
                strips.push(((a.z + b.z) * 0.5, radius, c.z, next, angle, sector));
            }
        }
        for dir in [-1., 1.] {
            let mut z = if dir < 0. { 0. } else { seed.length };
            let mut r = seed.radius;
            let mut flare = true;
            for _ in 0..64 {
                let (mut sum, mut z2, mut r2, mut max_angle) = (0., 0., 0., 0f64);
                for &(a, b, c, d, angle, sector) in &strips {
                    if (a - z).abs() > tol || (b - r).abs() > tol || (c - z) * dir <= tol {
                        continue;
                    }
                    if sum > 0. && ((c - z2 / sum).abs() > tol || (d - r2 / sum).abs() > tol) {
                        continue;
                    }
                    sum += angle;
                    z2 += c * angle;
                    r2 += d * angle;
                    max_angle = max_angle.max(sector);
                }
                if (sum - TAU).abs() > 0.12 {
                    break;
                }
                z2 /= sum;
                r2 /= sum;
                // Include the other half of each quad, whose circular
                // edge belongs to the far ring and may be wider.
                for &(a, b, c, d, _, sector) in &strips {
                    if (a - z2).abs() <= tol
                        && (b - r2).abs() <= tol
                        && (c - z).abs() <= tol
                        && (d - r).abs() <= tol
                    {
                        max_angle = max_angle.max(sector);
                    }
                }
                flare &= r2 > r;
                let start = frame.at(z.min(z2));
                let length = (z - z2).abs();
                let (radius, end_radius) = if dir < 0. { (r2, r) } else { (r, r2) };
                let apothem_ratio = (0.5 * max_angle).cos();
                bands.push(Band {
                    start,
                    length,
                    radius,
                    end_radius,
                    apothem_ratio,
                    flare,
                    rims: Default::default(),
                    ..seed.clone()
                });
                z = z2;
                r = r2;
                if r <= tol {
                    break;
                }
            }
        }
    }
}

// Two pieces can have chamfers that overlap when seated. In that region
// each solid extends *outward* from its own wall, so only the smaller
// radius is free. Split opposed flares at the crossing of their linear
// profiles. Retain the actual triangles for the subsequent obstruction
// sweep, including any hardware or projections at the joint.
pub fn trim_lips(bands: &mut Vec<Band>, frame: &Frame, eps: f64) {
    if !bands.iter().any(|b| b.flare) {
        return;
    }
    let z = |p| frame.local(p).z;
    let interval = |b: &Band| z(b.start)..z(b.end());
    let radius = |b: &Band, t: f64| {
        let range = interval(b);
        b.radius + (b.end_radius - b.radius) * ((t - range.start) / (range.end - range.start))
    };
    let mut visible: Vec<_> = bands.iter().map(interval).collect();
    for (i, a) in bands.iter().enumerate().filter(|(_, b)| b.flare) {
        for (j, b) in bands.iter().enumerate().skip(i + 1) {
            if z(b.start) >= z(a.end()) - eps {
                break;
            }
            if !b.flare
                || a.shell == b.shell
                || (a.end_radius > a.radius) == (b.end_radius > b.radius)
            {
                continue;
            }
            let (out, incoming) = if a.end_radius > a.radius {
                (i, j)
            } else {
                (j, i)
            };
            let lo = z(b.start);
            let hi = z(a.end()).min(z(b.end()));
            if hi - lo <= eps {
                continue;
            }
            let gap = |t| radius(&bands[out], t) - radius(&bands[incoming], t);
            let (u, v) = (gap(lo), gap(hi));
            // A crossing outside the overlap leaves just one lip visible there.
            let cut = if u >= 0. {
                lo
            } else if v <= 0. {
                hi
            } else {
                lo + (hi - lo) * u / (u - v)
            };
            if v > 0. {
                visible[out].end = visible[out].end.min(cut);
            }
            if u < 0. {
                visible[incoming].start = visible[incoming].start.max(cut);
            }
        }
    }
    for (b, keep) in bands.iter_mut().zip(visible) {
        if !b.flare || keep == interval(b) {
            continue;
        }
        if keep.end - keep.start <= eps {
            b.length = 0.;
            continue;
        }
        let (r0, r1) = (radius(b, keep.start), radius(b, keep.end));
        b.start = frame.at(keep.start);
        b.axis = frame.axis;
        b.length = keep.end - keep.start;
        b.radius = r0;
        b.end_radius = r1;
    }
    bands.retain(|b| b.length > 0.);
    bands.sort_by(|a, b| z(a.start).total_cmp(&z(b.start)));
}
