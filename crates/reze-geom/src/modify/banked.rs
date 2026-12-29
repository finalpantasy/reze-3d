//! A smooth line that can lean, like a roller coaster track: rails, ties, supports and cars all read
//! their place from it.
//!
//! The line passes through its points with no jump in curvature, and three or more points in a row
//! stay dead straight. "Up" is the side of the line nearest the sky, carried through loops without a
//! flip, and then turned by the bank.

use super::curve::Path;
use super::{bad, budget};
use crate::normals_uv::apply_weighted_normals;
use glam::{DMat3, DQuat, DVec3};
use reze_types::{MeshData, RezeError, RezeResult};
use std::f64::consts::PI;

/// Points closer to one line than this (radians) count as straight.
const STRAIGHT: f64 = 1e-4;
/// Steeper than this the sky no longer says where "up" is: sine of the angle to the vertical.
const STEEP: f64 = 0.35;
/// Largest turn from one ring of a sweep to the next.
const RING_TURN: f64 = PI / 180.0;

/// Slopes of a smooth curve through `v` that never swings past its values.
fn slopes(v: &[f64], h: &[f64], looped: bool) -> Vec<f64> {
    let n = v.len();
    let d: Vec<f64> = (0..n - 1).map(|i| (v[i + 1] - v[i]) / h[i]).collect();
    let mean = |a: f64, b: f64, ha: f64, hb: f64| {
        if a * b <= 0.0 {
            0.0
        } else {
            let (p, q) = (2.0 * hb + ha, hb + 2.0 * ha);
            (p + q) / (p / a + q / b)
        }
    };
    (0..n)
        .map(|i| match i {
            _ if (i == 0 || i == n - 1) && looped => mean(d[n - 2], d[0], h[n - 2], h[0]),
            _ if i == 0 || i == n - 1 => 0.0,
            _ => mean(d[i - 1], d[i], h[i - 1], h[i]),
        })
        .collect()
}

fn across(up: DVec3, t: DVec3) -> DVec3 {
    (up - t * up.dot(t)).normalize_or(t.any_orthonormal_vector())
}

/// Angle that turns `a` onto `b` about `t`.
fn turn(a: DVec3, b: DVec3, t: DVec3) -> f64 {
    a.cross(b).dot(t).atan2(a.dot(b))
}

impl Path {
    /// Through `c`, leaning `banks` radians at each point (to the right of travel when positive).
    /// First point = last point closes it.
    pub fn banked(c: &[DVec3], banks: &[f64]) -> RezeResult<Path> {
        let n = c.len();
        if banks.len() != n {
            return Err(bad(format!("route: {n} points but {} banks", banks.len())));
        }
        if c.iter().any(|p| !p.is_finite()) || banks.iter().any(|b| !b.is_finite()) {
            return Err(bad("route: every point and bank must be a real number"));
        }
        if n < 2 {
            return Err(bad("route: a line needs at least two points"));
        }
        let h: Vec<f64> = c.windows(2).map(|w| w[0].distance(w[1])).collect();
        if let Some(i) = h.iter().position(|h| *h < 1e-6) {
            return Err(bad(format!("route: points {} and {} are the same", i + 1, i + 2)));
        }
        let looped = n > 3 && c[0].distance(c[n - 1]) < 1e-9;
        // neighbours of point i as (chord index, chord index)
        let around = |i: usize| match i {
            _ if (i == 0 || i == n - 1) && looped => Some((n - 2, 0)),
            _ if i == 0 || i == n - 1 => None,
            _ => Some((i - 1, i)),
        };
        let d: Vec<DVec3> = c.windows(2).zip(&h).map(|(w, h)| (w[1] - w[0]) / *h).collect();

        // straight runs fix the direction at each of their points
        let mut fixed: Vec<Option<DVec3>> = vec![None; n];
        for i in 0..n {
            let Some((a, b)) = around(i) else { continue };
            if d[a].dot(d[b]) < -1.0 + 1e-9 {
                return Err(bad(format!("route: the line doubles straight back at point {}", i + 1)));
            }
            if d[a].angle_between(d[b]) > STRAIGHT {
                continue;
            }
            for k in [a, a + 1, b, b + 1] {
                match fixed[k] {
                    Some(f) if f.angle_between(d[a]) > 10.0 * STRAIGHT => {
                        return Err(bad(format!(
                            "route: two straight runs meet in a corner at point {}; put a point of the curve between them",
                            k + 1
                        )))
                    }
                    _ => fixed[k] = Some(d[a]),
                }
            }
        }
        if looped {
            let f = fixed[0].or(fixed[n - 1]);
            (fixed[0], fixed[n - 1]) = (f, f);
        }

        // slopes with one curvature on both sides of every free point; each round halves the error
        let mut m: Vec<DVec3> = (0..n)
            .map(|i| fixed[i].unwrap_or_else(|| around(i).map_or(d[i.min(n - 2)], |(a, b)| (d[a] + d[b]) / 2.0)))
            .collect();
        for _ in 0..80 {
            for i in 0..n {
                if fixed[i].is_some() {
                    continue;
                }
                m[i] = match around(i) {
                    Some((a, b)) => {
                        let (ha, hb) = (h[a], h[b]);
                        ((d[a] / ha + d[b] / hb) * 3.0 - m[a] / ha - m[b + 1] / hb) / (2.0 / ha + 2.0 / hb)
                    }
                    None if i == 0 => (d[0] * 3.0 - m[1]) / 2.0,
                    None => (d[n - 2] * 3.0 - m[n - 2]) / 2.0,
                };
            }
        }
        let bend: Vec<DVec3> = (0..n)
            .map(|i| match (fixed[i], around(i)) {
                (None, Some((a, b))) => {
                    let left = (m[a] * 2.0 + m[i] * 4.0 - d[a] * 6.0) / h[a];
                    let right = (d[b] * 6.0 - m[i] * 4.0 - m[b + 1] * 2.0) / h[b];
                    (left + right) / 2.0
                }
                _ => DVec3::ZERO,
            })
            .collect();

        let total: f64 = h.iter().sum();
        let fine = (total / 60_000.0).max(0.05);
        let (mut p, mut tan, mut at) = (vec![c[0]], vec![m[0].normalize_or(d[0])], vec![(0usize, 0.0f64)]);
        for i in 0..n - 1 {
            let steps = ((h[i] / fine).ceil() as usize).max(32);
            let (l, a, b) = (h[i], bend[i], bend[i + 1]);
            for k in 1..=steps {
                let u = k as f64 / steps as f64;
                let (u2, u3, u4) = (u * u, u * u * u, u * u * u * u);
                let u5 = u4 * u;
                let rise = 10.0 * u3 - 15.0 * u4 + 6.0 * u5;
                let q = c[i] * (1.0 - rise)
                    + c[i + 1] * rise
                    + m[i] * (l * (u - 6.0 * u3 + 8.0 * u4 - 3.0 * u5))
                    + m[i + 1] * (l * (-4.0 * u3 + 7.0 * u4 - 3.0 * u5))
                    + a * (l * l * (0.5 * u2 - 1.5 * u3 + 1.5 * u4 - 0.5 * u5))
                    + b * (l * l * (0.5 * u3 - u4 + 0.5 * u5));
                let climb = 30.0 * u2 - 60.0 * u3 + 30.0 * u4;
                let v = (c[i + 1] - c[i]) * (climb / l)
                    + m[i] * (1.0 - 18.0 * u2 + 32.0 * u3 - 15.0 * u4)
                    + m[i + 1] * (-12.0 * u2 + 28.0 * u3 - 15.0 * u4)
                    + a * (l * (u - 4.5 * u2 + 6.0 * u3 - 2.5 * u4))
                    + b * (l * (1.5 * u2 - 4.0 * u3 + 2.5 * u4));
                p.push(if k == steps { c[i + 1] } else { q });
                tan.push(v.normalize_or(d[i]));
                at.push((i, u));
            }
        }
        let count = p.len();
        let mut s = vec![0.0; count];
        for i in 1..count {
            s[i] = s[i - 1] + p[i].distance(p[i - 1]);
        }

        let (level, flips) = level(&p, &tan, &s, looped);
        // the last bank of a loop is the first one, however many turns later
        let mut lean = banks.to_vec();
        if looped {
            let goal = lean[0] + turn(level[count - 1], level[0], tan[0]);
            let whole = 2.0 * PI;
            let last = goal + whole * ((lean[n - 1] - goal) / whole).round();
            if (last - lean[n - 1]).abs() > 0.02 {
                return Err(bad(format!(
                    "route: the line closes with a jump in bank: the last point leans {:.1} deg and has to lean {:.1} deg to meet the first{}",
                    lean[n - 1].to_degrees(),
                    last.to_degrees(),
                    if flips % 2 == 1 { "; it went over the top an odd number of times, so it comes back upside down unless it also rolls half a turn" } else { "" }
                )));
            }
            lean[n - 1] = last;
        }
        let k = slopes(&lean, &h, looped);
        let up = (0..count)
            .map(|j| {
                let (i, u) = at[j];
                let (a, b) = (u * u * (3.0 - 2.0 * u), u * (1.0 - u));
                let r = lean[i] * (1.0 - a) + lean[i + 1] * a + h[i] * b * (k[i] * (1.0 - u) - k[i + 1] * u);
                across(DQuat::from_axis_angle(tan[j], r) * level[j], tan[j])
            })
            .collect();
        Ok(Path { p, s, tan, up, looped })
    }

    pub fn looped(&self) -> bool {
        self.looped
    }

    /// Lowest and highest corner.
    pub fn bounds(&self) -> (DVec3, DVec3) {
        self.p.iter().fold((DVec3::MAX, DVec3::MIN), |(a, b), p| (a.min(*p), b.max(*p)))
    }

    /// Where something with axles `base` apart stands with its middle at `d`: both axles on the line.
    pub fn seat(&self, d: f64, base: f64) -> (DVec3, DMat3) {
        if base <= 0.0 {
            return self.frame(d);
        }
        let ((a, back), (b, front)) = (self.frame(d - base / 2.0), self.frame(d + base / 2.0));
        let z = (b - a).normalize_or(front.z_axis);
        let sum_y = back.y_axis + front.y_axis;
        let y = across(if sum_y.length_squared() > 1e-12 { sum_y } else { front.y_axis }, z);
        ((a + b) / 2.0, DMat3::from_cols(y.cross(z), y, z))
    }

    /// Distances of the sweep's rings: close where the line turns, far apart where it is straight.
    fn rings(&self, from: f64, to: f64) -> Vec<f64> {
        let mut out = vec![from];
        let (mut t, mut u) = {
            let f = self.frame(from).1;
            (f.z_axis, f.y_axis)
        };
        for i in 0..self.s.len() {
            if self.s[i] <= from || self.s[i] >= to {
                continue;
            }
            // look one sample ahead, so that no step goes over
            let next = (i + 1).min(self.s.len() - 1);
            let turned = |a: DVec3, b: DVec3| a.angle_between(b);
            if turned(t, self.tan[next]) > RING_TURN || turned(u, self.up[next]) > RING_TURN {
                out.push(self.s[i]);
                (t, u) = (self.tan[i], self.up[i]);
            }
        }
        // a sliver at the end only costs triangles
        if out.len() > 1 && to - out[out.len() - 1] < 1e-4 {
            out.pop();
        }
        out.push(to);
        out
    }
}

/// Open-path sky-side unwrapping and Hermite easing across steep/vertical stretches.
fn level_open(tan: &[DVec3], s: &[f64]) -> (Vec<DVec3>, usize) {
    let n = tan.len();
    // carried along without twisting
    let mut free = vec![across(if tan[0].y.abs() > 0.99 { DVec3::NEG_Z } else { DVec3::Y }, tan[0])];
    for i in 1..n {
        free.push(across(DQuat::from_rotation_arc(tan[i - 1], tan[i]) * free[i - 1], tan[i]));
    }
    // how far the sky is turned from that, wherever the line is not too steep to tell
    let mut off: Vec<Option<f64>> = vec![None; n];
    let (mut last, mut flips, mut over) = (None::<f64>, 0, 0.0);
    for i in 0..n {
        if tan[i].x.hypot(tan[i].z) < STEEP {
            continue;
        }
        let raw = turn(free[i], across(DVec3::Y, tan[i]), tan[i]) + over;
        let v = match last {
            None => raw,
            Some(l) => {
                let halves = ((l - raw) / PI).round();
                if halves as i64 % 2 != 0 {
                    flips += 1;
                }
                over += halves * PI;
                raw + halves * PI
            }
        };
        off[i] = Some(v);
        last = Some(v);
    }
    // over a steep stretch, ease from one side to the other
    let mut i = 0;
    while i < n {
        if off[i].is_some() {
            i += 1;
            continue;
        }
        let end = (i..n).find(|&k| off[k].is_some()).unwrap_or(n);
        let before = i.checked_sub(1).and_then(|k| Some((k, off[k]?, k.checked_sub(1).and_then(|q| off[q]))));
        let after = (end < n).then(|| (end, off[end].unwrap_or(0.0), off.get(end + 1).copied().flatten()));
        for k in i..end {
            off[k] = Some(match (before, after) {
                (Some((a, x, px)), Some((b, y, ny))) => {
                    let w = (s[b] - s[a]).max(1e-12);
                    let kx = px.map_or(0.0, |p| (x - p) / (s[a] - s[a - 1]).max(1e-12));
                    let ky = ny.map_or(0.0, |q| (q - y) / (s[b + 1] - s[b]).max(1e-12));
                    let u = ((s[k] - s[a]) / w).clamp(0.0, 1.0);
                    let e = u * u * (3.0 - 2.0 * u);
                    x * (1.0 - e) + y * e + w * u * (1.0 - u) * (kx * (1.0 - u) - ky * u)
                }
                (Some((_, x, _)), None) => x,
                (None, Some((_, y, _))) => y,
                (None, None) => 0.0,
            });
        }
        i = end;
    }
    let up = (0..n).map(|i| across(DQuat::from_axis_angle(tan[i], off[i].unwrap_or(0.0)) * free[i], tan[i])).collect();
    (up, flips)
}

/// The side of the line nearest the sky at every sample, without a jump, and how often the line went
/// over the top on the way. On closed loops, unwraps cyclically from the lowest non-steep point so a
/// seam placed on a vertical climb/dive or inverted crest eases smoothly without flipping inside-out.
fn level(p: &[DVec3], tan: &[DVec3], s: &[f64], looped: bool) -> (Vec<DVec3>, usize) {
    let n = tan.len();
    if !looped || n < 3 {
        return level_open(tan, s);
    }
    let m = n - 1;
    let Some(start) = (0..m)
        .filter(|&i| tan[i].x.hypot(tan[i].z) >= STEEP)
        .min_by(|&a, &b| {
            p[a].y
                .total_cmp(&p[b].y)
                .then_with(|| p[a].x.total_cmp(&p[b].x))
                .then_with(|| p[a].z.total_cmp(&p[b].z))
        })
    else {
        return level_open(tan, s);
    };
    if start == 0 {
        return level_open(tan, s);
    }
    let mut tan_r = Vec::with_capacity(n);
    let mut s_r = Vec::with_capacity(n);
    tan_r.push(tan[start]);
    s_r.push(0.0);
    for k in 1..=m {
        let prev = (start + k - 1) % m;
        let cur = (start + k) % m;
        tan_r.push(if k == m { tan[start] } else { tan[cur] });
        s_r.push(s_r[k - 1] + (s[prev + 1] - s[prev]));
    }
    let (up_r, flips) = level_open(&tan_r, &s_r);
    let seam_sign = if up_r[m].dot(up_r[0]) < 0.0 { -1.0 } else { 1.0 };
    let mut up = vec![DVec3::Y; n];
    for j in 0..start {
        up[j] = up_r[(m - start) + j];
    }
    for j in start..=m {
        up[j] = up_r[j - start] * seam_sign;
    }
    (up, flips)
}

/// The part of the line a step works on.
pub(crate) fn span(path: &Path, span: Option<[f64; 2]>) -> RezeResult<(f64, f64)> {
    let l = path.length();
    let Some([a, b]) = span else { return Ok((0.0, l)) };
    if !(a >= -1e-6 && b <= l + 1e-6 && b - a > 1e-6) {
        return Err(bad(format!("from {a:.3} m to {b:.3} m is not a piece of this line, which is {l:.3} m long")));
    }
    Ok((a.max(0.0), b.min(l)))
}

/// Pulls an outline along the line. The outline's x points to the left of travel, y up.
pub(crate) fn sweep(outline: &[[f64; 2]], path: &Path, piece: Option<[f64; 2]>) -> RezeResult<MeshData> {
    let mut ring = outline.to_vec();
    ring.dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-9);
    while ring.len() > 1 && (ring[0][0] - ring[ring.len() - 1][0]).hypot(ring[0][1] - ring[ring.len() - 1][1]) < 1e-9 {
        ring.pop();
    }
    let area: f64 = (0..ring.len())
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            (a[0] * b[1] - b[0] * a[1]) / 2.0
        })
        .sum();
    if ring.len() < 3 || !area.is_finite() || area.abs() < 1e-12 {
        return Err(bad("sweep: the outline needs three or more points around an area"));
    }
    if area < 0.0 {
        ring.reverse();
    }
    let (from, to) = span(path, piece)?;
    // A decoded length can fall just short of the rebuilt path. Use the route's
    // closure tolerance and meet the first frame exactly, without capping the seam.
    let closed = path.looped() && from == 0.0 && path.length() - to < 1e-9;
    let to = if closed { path.length() } else { to };
    let at = path.rings(from, to);
    let m = ring.len();
    budget(at.len() * m * 2, "sweep")?;
    let mut around = Vec::with_capacity(m + 1);
    around.push(0.0);
    for i in 0..m {
        let (a, b) = (ring[i], ring[(i + 1) % m]);
        around.push(around[i] + (b[0] - a[0]).hypot(b[1] - a[1]));
    }
    let round = around[m];
    for u in &mut around {
        *u /= round;
    }
    let caps = if closed { 0 } else { 2 };
    let vertices = at.len() * (m + 1) + caps * m;
    let mut positions = Vec::with_capacity(vertices);
    let mut uvs = Vec::with_capacity(vertices);
    let mut indices = Vec::with_capacity((at.len() - 1) * m * 2 + caps * (m - 2));
    for &d in &at {
        let (p, f) = path.frame(d);
        let v = (d / round) as f32;
        let first = positions.len();
        for (q, &u) in ring.iter().zip(&around) {
            positions.push((p + f.x_axis * q[0] + f.y_axis * q[1]).as_vec3().to_array());
            uvs.push([u as f32, v]);
        }
        positions.push(positions[first]);
        uvs.push([1.0, v]);
    }
    let wide = m as u32 + 1;
    for r in 0..at.len() as u32 - 1 {
        for j in 0..m as u32 {
            let (a, b) = (r * wide + j, (r + 1) * wide + j);
            indices.push([a, a + 1, b + 1]);
            indices.push([a, b + 1, b]);
        }
    }
    if !closed {
        let flat: Vec<f64> = ring.iter().flatten().copied().collect();
        let cap = earcutr::earcut(&flat, &[], 2).map_err(|e| RezeError::geom(format!("sweep: can't close the end: {e:?}")))?;
        for (start, front) in [(0, false), ((at.len() - 1) * (m + 1), true)] {
            let base = positions.len() as u32;
            positions.extend_from_within(start..start + m);
            for q in &ring {
                uvs.push([(q[0] / round) as f32, (q[1] / round) as f32]);
            }
            for t in cap.chunks_exact(3) {
                let q = [t[0], t[1], t[2]].map(|k| ring[k]);
                let left = (q[1][0] - q[0][0]) * (q[2][1] - q[0][1]) - (q[1][1] - q[0][1]) * (q[2][0] - q[0][0]) > 0.0;
                let t = [t[0], t[1], t[2]].map(|k| base + k as u32);
                indices.push(if left == front { t } else { [t[0], t[2], t[1]] });
            }
        }
    }
    let mesh = MeshData {
        normals: vec![[0.0, 1.0, 0.0]; positions.len()],
        positions,
        uvs,
        mat_slots: vec![0; indices.len()],
        indices,
        closed: true,
        ..Default::default()
    };
    apply_weighted_normals(&mesh, 45.0, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(x: f64, y: f64, z: f64) -> DVec3 {
        DVec3::new(x, y, z)
    }
    fn circle(n: usize, r: f64, lift: impl Fn(f64) -> DVec3) -> Vec<DVec3> {
        (0..=n)
            .map(|i| {
                let a = 2.0 * PI * (i % n) as f64 / n as f64;
                v(r * a.sin(), 0.0, r * a.cos()) + lift(a)
            })
            .collect()
    }
    /// Largest change of the tangent's turning per meter from one sample to the next.
    fn jump(p: &Path) -> f64 {
        let k: Vec<DVec3> = (1..p.p.len()).map(|i| (p.tan[i] - p.tan[i - 1]) / (p.s[i] - p.s[i - 1])).collect();
        k.windows(2).map(|w| w[0].distance(w[1])).fold(0.0, f64::max)
    }

    #[test]
    fn straight_runs_are_straight_and_curves_join_them_smoothly() {
        let c = [v(0., 0., 0.), v(0., 5., 10.), v(0., 10., 20.), v(3., 13., 30.), v(15., 10., 35.), v(30., 0., 35.), v(40., 0., 35.), v(50., 0., 35.)];
        let p = Path::banked(&c, &[0.0; 8]).unwrap();
        for i in 0..p.p.len() {
            if p.p[i].z < 20.0 && p.p[i].x < 1.0 {
                assert!(p.p[i].x.abs() < 1e-9 && (p.p[i].y - p.p[i].z / 2.0).abs() < 1e-9, "{}", p.p[i]);
            }
            assert!((p.up[i].dot(p.tan[i])).abs() < 1e-9 && (p.up[i].length() - 1.0).abs() < 1e-9);
        }
        for q in c {
            assert!(p.p.iter().any(|x| x.distance(q) < 1e-9));
        }
        assert!(jump(&p) < 0.01, "{}", jump(&p));
    }

    #[test]
    fn a_circle_is_round_and_level() {
        let p = Path::banked(&circle(16, 20.0, |_| DVec3::ZERO), &[0.0; 17]).unwrap();
        assert!((p.length() - 40.0 * PI).abs() < 0.01, "{}", p.length());
        assert!(p.p.iter().all(|q| (q.length() - 20.0).abs() < 0.01));
        assert!(p.up.iter().all(|u| u.y > 1.0 - 1e-9));
        assert!(p.looped());
    }

    #[test]
    fn bank_leans_to_the_right_and_never_past_its_points() {
        let c = [v(0., 0., 0.), v(0., 0., 10.), v(0., 0., 20.), v(0., 0., 30.)];
        let p = Path::banked(&c, &[0.0, 0.5, 0.5, 0.0]).unwrap();
        // travel +z with y up: right is -x
        assert!(p.frame(15.0).1.y_axis.distance(v(-(0.5f64.sin()), 0.5f64.cos(), 0.0)) < 1e-9);
        assert!(p.up.iter().all(|u| -u.x <= 0.5f64.sin() + 1e-9 && u.x <= 1e-9));
    }

    /// Up and over: at the top the riders' up points at the ground, and nothing flips on the way.
    #[test]
    fn a_loop_carries_up_over_the_top() {
        let mut c = vec![v(0., 0., -40.), v(0., 0., -20.), v(0., 0., 0.)];
        for i in 1..=8 {
            let a = 2.0 * PI * i as f64 / 8.0;
            c.push(v(3.0 * i as f64 / 8.0, 10.0 - 10.0 * a.cos(), 10.0 * a.sin()));
        }
        c.extend([v(3., 0., 20.), v(3., 0., 40.)]);
        let p = Path::banked(&c, &vec![0.0; c.len()]).unwrap();
        assert!(p.up.windows(2).all(|w| w[0].angle_between(w[1]) < 0.05));
        let top = (0..p.p.len()).max_by(|a, b| p.p[*a].y.total_cmp(&p.p[*b].y)).unwrap();
        assert!(p.up[top].y < -0.95, "{}", p.up[top]);
        assert!(p.up[p.up.len() - 1].y > 0.999);
    }

    #[test]
    fn a_roll_may_end_a_full_turn_later() {
        let c = circle(12, 30.0, |a| v(0.0, 4.0 * (2.0 * a).sin(), 0.0));
        let mut b = vec![0.0; 13];
        for i in 6..13 {
            b[i] = 2.0 * PI;
        }
        let p = Path::banked(&c, &b).unwrap();
        assert!(p.up[0].distance(p.up[p.up.len() - 1]) < 1e-6);
        b[12] = PI;
        assert!(Path::banked(&c, &b).err().unwrap().to_string().contains("jump in bank"));
    }

    #[test]
    fn a_sweep_is_closed_fine_enough_and_the_right_way_out() {
        let square = [[-0.1, -0.1], [0.1, -0.1], [0.1, 0.1], [-0.1, 0.1]];
        let loop_ = Path::banked(&circle(16, 20.0, |_| DVec3::ZERO), &[0.2; 17]).unwrap();
        let line = Path::banked(&[v(0., 0., 0.), v(0., 0., 5.), v(0., 0., 10.)], &[0.0; 3]).unwrap();
        for (p, piece, volume, most) in [(&loop_, None, 0.04 * 40.0 * PI, 400), (&loop_, Some([5.0, 30.0]), 1.0, 90), (&line, None, 0.4, 2)] {
            let m = sweep(&square, p, piece).unwrap();
            assert!((m.signed_volume() - volume).abs() < 0.002 * volume, "{} {volume}", m.signed_volume());
            assert!(crate::modify::is_watertight(&m));
            let (from, to) = span(p, piece).unwrap();
            let rings = p.rings(from, to);
            assert!(rings.len() <= most, "{}", rings.len());
            assert!(rings.windows(2).all(|w| p.frame(w[0]).1.z_axis.angle_between(p.frame(w[1]).1.z_axis) < 1.05 * RING_TURN));
        }
        assert!(sweep(&square, &line, Some([5.0, 30.0])).is_err());
    }

    #[test]
    fn both_axles_sit_on_the_line() {
        let p = Path::banked(&circle(16, 10.0, |_| DVec3::ZERO), &[0.0; 17]).unwrap();
        let (at, f) = p.seat(12.0, 2.0);
        for (side, d) in [(1.0, 13.0), (-1.0, 11.0)] {
            assert!((at + f.z_axis * side).distance(p.frame(d).0) < 0.01);
        }
    }

    #[test]
    fn mistakes_are_told() {
        let e = |c: &[DVec3]| Path::banked(c, &vec![0.0; c.len()]).err().unwrap().to_string();
        assert!(e(&[v(0., 0., 0.), v(0., 0., 0.)]).contains("the same"));
        assert!(e(&[v(0., 0., 0.), v(0., 0., 1.), v(0., 0., 2.), v(1., 0., 2.), v(2., 0., 2.)]).contains("corner at point 3"));
        assert!(e(&[v(0., 0., 0.), v(0., 0., 2.), v(0., 0., 1.)]).contains("doubles"));
    }

    #[test]
    fn m24_reg_closed_vertical_loop_is_invariant_when_seam_starts_on_vertical_climb_or_top() {
        let loop_from = |start_step: usize| -> Path {
            let n = 12usize;
            let pts: Vec<DVec3> = (0..=n)
                .map(|k| {
                    let i = (start_step + k) % n;
                    let a = 2.0 * PI * i as f64 / n as f64;
                    v(1.2 * (2.0 * a).sin(), 10.0 - 10.0 * a.cos(), 10.0 * a.sin())
                })
                .collect();
            Path::banked(&pts, &vec![0.0; n + 1]).expect("closed vertical loop must close at any seam")
        };
        // Seam at bottom (0), 90-deg vertical climb (3), inverted crest (6), 90-deg vertical dive (9)
        for step in [0, 3, 6, 9] {
            let p = loop_from(step);
            assert!(p.looped());
            assert!(p.up.iter().all(|u| u.is_finite() && (u.length() - 1.0).abs() < 1e-9));
            assert!(p.up[0].distance(p.up[p.up.len() - 1]) < 1e-6, "step {step}: seam jump");
            assert!(p.up.windows(2).all(|w| w[0].angle_between(w[1]) < 0.08), "step {step}: frame flip");
            let bot = (0..p.p.len()).min_by(|a, b| p.p[*a].y.total_cmp(&p.p[*b].y)).unwrap();
            let top = (0..p.p.len()).max_by(|a, b| p.p[*a].y.total_cmp(&p.p[*b].y)).unwrap();
            assert!(p.up[bot].y > 0.92, "step {step}: bottom should be upright, got {}", p.up[bot]);
            assert!(p.up[top].y < -0.92, "step {step}: top should be inverted, got {}", p.up[top]);
            let (_, seat_m) = p.seat(p.s[top], 8.0);
            assert!((seat_m.determinant() - 1.0).abs() < 1e-9);
        }
    }
}
