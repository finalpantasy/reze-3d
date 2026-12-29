//! Carries chosen faces along a path or round an axis and builds the walls behind them.

use super::poly::{Poly, Uv};
use super::shape::uv_out;
use super::{bad, Kind, State};
use crate::modify::curve::Path;
use glam::{DAffine3, DMat3, DQuat, DVec3};
use reze_types::{RezeResult, ScalarInput};

impl State {
    /// Middle and mean direction of the chosen faces.
    fn front(&self) -> RezeResult<(DVec3, DVec3)> {
        let m = &self.mesh;
        let (mut c, mut n, mut total) = (DVec3::ZERO, DVec3::ZERO, 0.0);
        for i in self.chosen()? {
            let a = m.area(&m.f[i]);
            c += m.center(&m.f[i]) * a;
            n += m.area_normal(&m.f[i]);
            total += a;
        }
        let n = n.try_normalize().ok_or_else(|| bad("the chosen faces look in all directions; choose one side first"))?;
        Ok((c / total.max(1e-300), n))
    }

    /// The faces go through every frame in turn; the last one holds the faces themselves.
    fn carry(&mut self, frames: &[DAffine3], folds: &str) -> RezeResult<()> {
        let tiny = self.mesh.eps() * 4.0;
        for faces in self.patches(false)? {
            let p = self.mesh.patch(&faces);
            if p.rim.is_empty() {
                return Err(bad("the chosen faces are a whole closed body, so there is no border to build walls from"));
            }
            let mut on_rim = vec![false; p.point.len()];
            for (a, b) in &p.rim {
                on_rim[p.group[a]] = true;
                on_rim[p.group[b]] = true;
            }
            let start: Vec<DVec3> = p.point.iter().map(|&v| self.mesh.at(v)).collect();
            let (mut at, mut id) = (start.clone(), p.point.clone());
            // texture runs on from the edge of the face the wall starts at
            let sides: Vec<(usize, usize, Uv, Uv, [f64; 4], u16)> = p
                .rim
                .iter()
                .map(|&(a, b)| {
                    let f = &self.mesh.f[a.0];
                    let (ua, ub) = (self.mesh.uv(a), self.mesh.uv(b));
                    (p.group[&a], p.group[&b], ua, ub, uv_out(&self.mesh, f, ua, ub), f.slot)
                })
                .collect();
            let mut gone = vec![0.0; at.len()];
            let mut before = DAffine3::IDENTITY;
            for (k, frame) in frames.iter().enumerate() {
                let last = k + 1 == frames.len();
                let to: Vec<DVec3> = start.iter().map(|q| frame.transform_point3(*q)).collect();
                let mut new = id.clone();
                for g in 0..at.len() {
                    let d = to[g] - at[g];
                    let far = d.length();
                    if far > tiny {
                        for n in &p.normals[g] {
                            let ahead = |f: &DAffine3| f.transform_vector3(*n).normalize_or_zero().dot(d) > 1e-3 * far;
                            if !ahead(&before) || !ahead(frame) {
                                return Err(bad(folds));
                            }
                        }
                        if on_rim[g] {
                            new[g] = self.mesh.add(to[g]);
                        }
                    }
                    // points inside the faces only exist at the start and the end
                    if last && !on_rim[g] && to[g].distance(start[g]) > tiny {
                        new[g] = self.mesh.add(to[g]);
                    }
                }
                let far: Vec<f64> = (0..at.len()).map(|g| gone[g] + to[g].distance(at[g])).collect();
                for &(a, b, ua, ub, out, slot) in &sides {
                    let run = |u: Uv, l: f64| u.offset(out, l);
                    let mut ring = vec![(id[a], run(ua, gone[a])), (id[b], run(ub, gone[b]))];
                    if new[b] != id[b] {
                        ring.push((new[b], run(ub, far[b])));
                    }
                    if new[a] != id[a] {
                        ring.push((new[a], run(ua, far[a])));
                    }
                    if ring.len() > 2 {
                        self.mesh.f.push(Poly::new(ring, slot));
                    }
                }
                (at, id, gone, before) = (to, new, far, *frame);
            }
            for &i in &p.faces {
                let f = &mut self.mesh.f[i];
                f.dirty = true;
                for (r, ring) in f.rings.iter_mut().enumerate() {
                    for (k, c) in ring.iter_mut().enumerate() {
                        c.0 = id[p.group[&(i, r, k)]];
                    }
                }
            }
        }
        Ok(())
    }

    pub fn spin(&mut self, at: DVec3, axis: DVec3, angle: f64, steps: u32, rise: f64) -> RezeResult<()> {
        self.need(Kind::Faces)?;
        let axis = axis.try_normalize().ok_or_else(|| bad("the turning axis has no length"))?;
        if angle == 0.0 || !angle.is_finite() || !rise.is_finite() {
            return Err(bad("the angle must not be zero"));
        }
        if !(1..=20_000).contains(&steps) || angle.abs() / steps as f64 > 90.0 + 1e-9 {
            return Err(bad("the number of steps must be 1 to 20000, with at most 90 deg per step"));
        }
        if angle.abs() >= 360.0 - 1e-9 {
            let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
            for v in self.chosen_points()? {
                let d = self.mesh.at(v).dot(axis);
                (lo, hi) = (lo.min(d), hi.max(d));
            }
            let climb = rise.abs() * 360.0 / angle.abs();
            if climb <= hi - lo {
                return Err(bad(format!(
                    "a full turn or more runs into itself: it climbs {climb:.4} m per turn and the faces are {:.4} m high along the axis; give a larger rise as the last value, or use lathe or torus for a closed ring",
                    hi - lo
                )));
            }
        }
        let frames: Vec<DAffine3> = (1..=steps)
            .map(|k| {
                let t = k as f64 / steps as f64;
                let turn = DQuat::from_axis_angle(axis, (angle * t).to_radians());
                DAffine3::from_translation(at + axis * (rise * t)) * DAffine3::from_quat(turn) * DAffine3::from_translation(-at)
            })
            .collect();
        self.carry(
            &frames,
            "turned this way the faces go into the body or fold over the axis; try the opposite angle, and keep the axis outside the faces (touching their edge is fine)",
        )
    }

    /// Along a smooth curve from the middle of the faces through `points`; the end is `end` times as large.
    pub fn extrude_along(&mut self, points: &[[f64; 3]], end: f64) -> RezeResult<()> {
        if !(end > 0.0 && end.is_finite()) {
            return Err(bad("the end size must be more than zero (1 keeps the size)"));
        }
        let (c, n) = self.front()?;
        let mut all = vec![c.to_array()];
        // leave the faces straight on, whatever way the first point lies
        if let Some(p) = points.first().map(|p| DVec3::from_array(*p) - c) {
            if p.dot(n) > 0.05 * p.length() && p.angle_between(n) > 0.02 {
                all.push((c + n * p.length() * 0.3).to_array());
            }
        }
        all.extend(points);
        if all.iter().flatten().any(|x| !x.is_finite()) {
            return Err(bad("the path has points that are not numbers"));
        }
        if DVec3::from_array(all[all.len() - 1]).distance(c) < self.mesh.eps() * 4.0 {
            return Err(bad("the path ends where it starts; end it somewhere else"));
        }
        let all: Vec<[ScalarInput; 3]> = all.iter().map(|p| p.map(ScalarInput::Number)).collect();
        let line = Path::new(&all)?.line();
        let stop = line.len() - 1;
        if line[0].1.dot(n) < 0.05 {
            return Err(bad(format!(
                "the path starts sideways or into the body; put the first point in front of the faces, which look toward ({:.2}, {:.2}, {:.2})",
                n.x + 0.0,
                n.y + 0.0,
                n.z + 0.0
            )));
        }
        let long = line[stop].2;
        let (mut turn, mut from) = (DMat3::IDENTITY, n);
        let (mut frames, mut kept, mut kept_at) = (Vec::new(), n, 0.0);
        for (i, &(p, t, s)) in line.iter().enumerate().skip(1) {
            turn = DMat3::from_quat(DQuat::from_rotation_arc(from, t)) * turn;
            from = t;
            // a ring for every 7.5 degrees of bend, and at least 12 when the size changes
            let ring = kept.angle_between(t) > 7.4f64.to_radians() || end != 1.0 && s - kept_at > long / 12.0;
            if i == stop || ring && s > long * 0.002 && s < long * 0.998 {
                let size = 1.0 + (end - 1.0) * s / long;
                frames.push(DAffine3::from_mat3_translation(turn * size, p) * DAffine3::from_translation(-c));
                (kept, kept_at) = (t, s);
            }
        }
        self.carry(
            &frames,
            "the path bends more tightly than the faces are wide, so the walls would fold; use a wider bend, smaller faces, or a first point further in front of the faces",
        )
    }
}
