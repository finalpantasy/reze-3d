//! Assemble adjacent bands, then inspect the actual free space in each one.
use crate::{
    bevel,
    spatial::{self, Face, Index},
    sweep::{self, Frame, Span},
    walls::{self, Band},
    Bore, Obstruction, Part, Section,
};
use glam::DVec3;

// World units here and in all geometry modules are mm. Keep the tolerance
// for a seated interface independent of the caller's nominal diameter test.
const SEAT: f64 = 0.001;

#[derive(Clone, Copy, Debug)]
struct Material {
    shell: usize,
    span: Span,
}

fn line_material(frame: &Frame, ids: &[usize], faces: &[Face]) -> Vec<Material> {
    let mut hits = vec![];
    for &i in ids {
        let f = &faces[i];
        if let Some(z) = sweep::crossing(f.tri.map(|p| frame.local(p))) {
            hits.push((f.shell, z, f.normal.dot(frame.axis) < 0.));
        }
    }
    hits.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    hits.dedup_by(|a, b| a.0 == b.0 && (a.1 - b.1).abs() < 1e-5 && a.2 == b.2);
    let mut out = vec![];
    let mut i = 0;
    while i < hits.len() {
        let (shell, lo, enter) = hits[i];
        i += 1;
        // Keep unpaired surfaces as zero-thickness barriers.
        let mut hi = lo;
        if enter && i < hits.len() && hits[i].0 == shell && !hits[i].2 {
            hi = hits[i].1;
            i += 1;
        }
        out.push(Material {
            shell,
            span: Span {
                lo,
                hi,
                clearance: 0.,
            },
        });
    }
    out
}

fn combine(spans: &mut Vec<Material>) {
    spans.sort_unstable_by(|a, b| a.shell.cmp(&b.shell).then(a.span.lo.total_cmp(&b.span.lo)));
    spans.dedup_by(|a, b| {
        // A projection across a joint loses one inset from each side.
        if a.shell != b.shell || a.span.lo > b.span.hi + 2. * SEAT + 1e-6 {
            return false;
        }
        b.span.hi = b.span.hi.max(a.span.hi);
        b.span.clearance = b.span.clearance.min(a.span.clearance);
        true
    });
    spans.sort_by(|a, b| a.span.lo.total_cmp(&b.span.lo));
}

fn coaxial(a: &Band, b: &Band) -> bool {
    let d = b.start - a.start;
    a.axis.dot(b.axis).abs() > 0.9999995
        && d.cross(a.axis).length() < SEAT * 2.
        && (b.end() - a.start).cross(a.axis).length() < SEAT * 2.
}

fn align(groups: &mut Vec<Vec<Band>>, mut b: Band) {
    for group in groups.iter_mut() {
        let a = &group[0];
        if !coaxial(a, &b) {
            continue;
        }
        if b.axis.dot(a.axis) < 0. {
            b.start = b.end();
            b.axis = -b.axis;
            b.rims.reverse();
            for rim in &mut b.rims {
                rim.gradient = -rim.gradient;
            }
            std::mem::swap(&mut b.radius, &mut b.end_radius);
        }
        group.push(b);
        return;
    }
    groups.push(vec![b]);
}

/// Use the actual local wall radius on flares, not the narrow radius of
/// the adjoining cylinder. The cosine factor accounts for polygon flats.
fn gauge(frame: &Frame, b: &Band) -> Option<sweep::Gauge> {
    let low = frame.local(b.start).z;
    let high = frame.local(b.end()).z;
    let length = high - low;
    if length <= 0. {
        return None;
    }
    let eps = SEAT.min(length * 0.05);
    let taper = (b.end_radius - b.radius) * b.apothem_ratio / length;
    let mut lo = low + eps;
    let mut hi = high - eps;
    let r0 = b.radius * b.apothem_ratio - SEAT;
    // At a drill tip the inset gauge ends just before the point.
    if taper > 0. {
        lo = lo.max(low + (1e-9 - r0) / taper);
    }
    if taper < 0. {
        hi = hi.min(low + (1e-9 - r0) / taper);
    }
    if hi <= lo || r0 + (lo - low) * taper <= 0. {
        return None;
    }
    let slope = |g: DVec3| frame.local(frame.base + g).truncate();
    Some(sweep::Gauge {
        lo,
        hi,
        lower_slope: slope(b.rims[0].gradient),
        upper_slope: slope(b.rims[1].gradient),
        start_radius: r0 + (lo - low) * taper,
        taper,
    })
}

fn inspect_axis(
    mut bands: Vec<Band>,
    faces: &[Face],
    parts: &[Part],
    index: &Index,
    out: &mut Vec<Bore>,
) {
    let axis = bands[0].axis;
    let base = bands[0].start;
    let z = |v: DVec3| (v - base).dot(axis);
    bands.sort_by(|a, b| {
        z(a.start)
            .total_cmp(&z(b.start))
            .then(a.radius.total_cmp(&b.radius))
    });
    // Slopes reached from straight walls at both ends are one section.
    bands.dedup_by(|a, b| {
        a.shell == b.shell
            && a.start.distance(b.start) < SEAT
            && a.end().distance(b.end()) < SEAT
            && (a.radius - b.radius).abs() < SEAT
    });
    let frame = Frame::new(base, axis);
    bevel::trim_lips(&mut bands, &frame, SEAT);
    let r = bands
        .iter()
        .map(|b| b.radius.max(b.end_radius))
        .fold(0., f64::max);
    let ids = index.query(base, axis, r + SEAT * 2.);
    let material = line_material(&frame, &ids, faces);
    let mut runs: Vec<Vec<Band>> = vec![];
    for b in bands {
        let mut joined = false;
        for run in &mut runs {
            let a = run.last().unwrap();
            let lo = z(a.end());
            let hi = z(b.start);
            let web = a.shell == b.shell
                && hi > lo
                && material.iter().any(|m| {
                    m.shell == a.shell
                        && (m.span.lo - lo).abs() < SEAT
                        && (m.span.hi - hi).abs() < SEAT
                });
            if (hi - lo).abs() <= SEAT || web {
                run.push(b.clone());
                joined = true;
                break;
            }
        }
        if !joined {
            runs.push(vec![b]);
        }
    }
    for run in runs {
        if !run.iter().any(|b| b.radius == b.end_radius) {
            continue;
        }
        let start = z(run[0].start);
        let end = z(run.last().unwrap().end());
        let mut spans = vec![];
        for &m in &material {
            if m.span.hi < start - SEAT || m.span.lo > end + SEAT {
                continue;
            }
            spans.push(m);
        }
        let gauges: Vec<_> = run.iter().filter_map(|b| gauge(&frame, b)).collect();
        for &i in &ids {
            let face = &faces[i];
            let t = face.tri.map(|p| frame.local(p));
            for g in &gauges {
                if let Some(span) = g.intrusion(t) {
                    spans.push(Material {
                        shell: face.shell,
                        span,
                    });
                }
            }
        }
        combine(&mut spans);
        out.push(describe(&run, &frame, spans, faces, parts));
    }
}

// A tapered exit or waist restricts passage even if it never turns into
// a smaller cylindrical wall. A slope ending at a solid floor is part
// of the drill bottom. Keep it in the depth profile but do not let a
// pointed tip turn the nominal drilled diameter into zero.
fn throat(mut bands: &[Band], floor_at_start: bool, floor_at_end: bool) -> (f64, f64) {
    while floor_at_start && bands.first().is_some_and(|b| b.radius < b.end_radius) {
        bands = &bands[1..];
    }
    while floor_at_end && bands.last().is_some_and(|b| b.radius > b.end_radius) {
        bands = &bands[..bands.len() - 1];
    }
    // Every run contains a straight wall, so both minima are finite.
    let mut diameter = f64::INFINITY;
    let mut inscribed = f64::INFINITY;
    for b in bands {
        let d = b.radius.min(b.end_radius) * 2.;
        diameter = diameter.min(d);
        inscribed = inscribed.min(d * b.apothem_ratio);
    }
    (diameter, inscribed)
}

fn describe(
    run: &[Band],
    frame: &Frame,
    spans: Vec<Material>,
    faces: &[Face],
    parts: &[Part],
) -> Bore {
    let first = &run[0];
    let last = run.last().unwrap();
    let lo = frame.local(first.start).z;
    let hi = frame.local(last.end()).z;
    let at_start = |m: &Material| {
        m.shell == first.shell && (m.span.hi - lo).abs() <= SEAT && m.span.clearance == 0.
    };
    let at_end = |m: &Material| {
        m.shell == last.shell && (m.span.lo - hi).abs() <= SEAT && m.span.clearance == 0.
    };
    let floor_at_start = spans.iter().any(at_start);
    let floor_at_end = spans.iter().any(at_end);
    let flip = floor_at_start && !floor_at_end;
    let (start, end, axis) = if flip {
        (hi, lo, -frame.axis)
    } else {
        (lo, hi, frame.axis)
    };
    let offset = |z: f64| if flip { start - z } else { z - start };
    let mut sections = vec![];
    let (diameter, inscribed) = throat(run, floor_at_start, floor_at_end);
    for b in run {
        let a = offset(frame.local(b.start).z);
        let d = offset(frame.local(b.end()).z);
        let (r1, r2) = if flip {
            (b.end_radius, b.radius)
        } else {
            (b.radius, b.end_radius)
        };
        sections.push(Section {
            from_mm: a.min(d),
            to_mm: a.max(d),
            diameter_mm: r1 * 2.,
            end_diameter_mm: r2 * 2.,
            part: parts[b.part].name.clone(),
            rim_fit_error_mm: b.rims[0].residual.max(b.rims[1].residual),
        });
    }
    let mut obstructions = vec![];
    let kind = if spans.is_empty() {
        "through"
    } else if spans.len() == 1 && (floor_at_start || floor_at_end) {
        "blind"
    } else {
        "obstructed"
    };
    for m in spans {
        let floor = at_start(&m) || at_end(&m);
        let s = m.span;
        let a = if floor { s.lo } else { s.lo.clamp(lo, hi) };
        let b = if floor { s.hi } else { s.hi.clamp(lo, hi) };
        let (a, b) = if flip { (b, a) } else { (a, b) };
        obstructions.push(Obstruction {
            part: parts[faces[m.shell].part].name.clone(),
            floor,
            from_mm: offset(a),
            to_mm: offset(b),
            thickness_mm: (b - a).abs(),
            start_mm: frame.at(a).to_array(),
            end_mm: frame.at(b).to_array(),
            axis_clearance_mm: s.clearance,
        });
    }
    if flip {
        sections.reverse();
        obstructions.reverse();
    }
    Bore {
        kind,
        start_mm: frame.at(start).to_array(),
        end_mm: frame.at(end).to_array(),
        axis: axis.to_array(),
        diameter_mm: diameter,
        inscribed_diameter_mm: inscribed,
        length_mm: hi - lo,
        sections,
        obstructions,
    }
}

pub fn inspect(parts: &mut [Part]) -> Result<Vec<Bore>, String> {
    let mut faces = spatial::faces(parts);
    if faces.is_empty() {
        return Err("no non-degenerate triangles in the selected scene".into());
    }
    let mut bands = walls::find(&mut faces);
    if bands.is_empty() {
        return Ok(vec![]);
    }
    let index = Index::new(&faces);
    bevel::extend(&mut bands, &faces, &index);
    let mut groups = vec![];
    for b in bands {
        align(&mut groups, b);
    }
    let mut result = vec![];
    for group in groups {
        inspect_axis(group, &faces, parts, &index, &mut result);
    }
    result.sort_by(|a, b| {
        a.start_mm
            .partial_cmp(&b.start_mm)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(result)
}
