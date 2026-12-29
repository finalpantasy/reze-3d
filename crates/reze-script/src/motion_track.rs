//! Links that run round a closed path: chains, crawler tracks, conveyors.
//! The path is a belt pulled tight round wheels. Every pin between two links sits on it.

use std::f64::consts::TAU;
use std::rc::Rc;

use glam::{DQuat, DVec2, DVec3};
use serde_json::json;

use super::kit::Frame;
use super::*;
use crate::parse::motion::Links;

/// Straight run, or turn about `mid` from the outward angle `from`; `r` is negative where the
/// belt passes on the outside of the loop.
enum Way {
    Line { at: DVec2, along: DVec2 },
    Turn { mid: DVec2, r: f64, from: f64 },
}

#[derive(Clone)]
pub(super) struct Route {
    /// Middle of the plane and its two directions; travel runs from `u` to `v`.
    o: DVec3,
    u: DVec3,
    v: DVec3,
    unit: f64,
    /// Where each piece starts along the path.
    ways: Rc<Vec<(f64, Way)>>,
    pub lap: f64,
    pub count: usize,
}

impl Route {
    fn new(line: usize, axis: DVec3, wheels: &[(DVec3, f64)], count: usize) -> Res<Route> {
        let fail = |m: String| Err(format!("line {line}: {m}"));
        let up = if axis.y.abs() > 0.99 { DVec3::NEG_Z } else { DVec3::Y };
        let v = (up - axis * up.dot(axis)).normalize();
        let (o, u) = (wheels[0].0, v.cross(axis));
        let mut flat: Vec<(DVec2, f64)> = Vec::new();
        for (k, (p, r)) in wheels.iter().enumerate() {
            let d = *p - o;
            if d.dot(axis).abs() > 1e-4 {
                return fail(format!(
                    "wheel {} of the track is {:.1} mm out of line with wheel 1; they all need the same place along the axis",
                    k + 1,
                    d.dot(axis).abs() * 1e3
                ));
            }
            flat.push((DVec2::new(d.dot(u), d.dot(v)), *r));
        }
        let area: f64 = (0..flat.len()).map(|k| flat[k].0.perp_dot(flat[(k + 1) % flat.len()].0)).sum();
        if area < -1e-12 {
            flat[1..].reverse();
        }
        // the outward angle of the straight run from each wheel to the next
        let n = flat.len();
        let mut out = Vec::new();
        for k in 0..n {
            let ((a, ra), (b, rb)) = (flat[k], flat[(k + 1) % n]);
            let d = b - a;
            if d.length() <= (ra - rb).abs() + 1e-9 {
                return fail("two wheels of the track that follow each other are too close together for a belt to run between them".into());
            }
            out.push(d.to_angle() - ((ra - rb) / d.length()).acos());
        }
        let (mut ways, mut lap, mut all) = (Vec::new(), 0.0, 0.0);
        for k in 0..n {
            let ((mid, r), (next, rn)) = (flat[k], flat[(k + 1) % n]);
            let (from, to) = (out[(k + n - 1) % n], out[k]);
            let mut sweep = if r >= 0.0 { (to - from).rem_euclid(TAU) } else { (from - to).rem_euclid(TAU) };
            if sweep > TAU - 1e-9 {
                sweep = 0.0;
            }
            all += if r >= 0.0 { sweep } else { -sweep };
            ways.push((lap, Way::Turn { mid, r, from }));
            lap += sweep * r.abs();
            let w = DVec2::from_angle(to);
            let (at, end) = (mid + w * r, next + w * rn);
            ways.push((lap, Way::Line { at, along: (end - at).normalize_or_zero() }));
            lap += at.distance(end);
        }
        if (all - TAU).abs() > 1e-6 {
            return fail("the track crosses itself; list the wheels in the order the track meets them, and give a wheel that presses on it from outside a negative radius".into());
        }
        let route = Route { o, u, v, unit: 1.0, ways: ways.into(), lap, count };
        let tight = wheels.iter().map(|w| w.1.abs()).filter(|r| *r > 0.0).fold(f64::MAX, f64::min);
        if route.pitch() > tight * 1.5 {
            return fail(format!(
                "each link would be {:.1} mm long, too long to go round a wheel of {:.1} mm; use at least {} links",
                route.pitch() * 1e3,
                tight * 1e3,
                (lap / tight).ceil()
            ));
        }
        Ok(route)
    }
    pub fn pitch(&self) -> f64 {
        self.lap / self.count as f64
    }
    pub fn seen(&self, f: &Frame) -> Route {
        Route { o: f.at(self.o), u: f.line * self.u, v: f.line * self.v, unit: self.unit * f.unit, ..self.clone() }
    }
    fn at(&self, s: f64) -> DVec2 {
        let s = s.rem_euclid(self.lap);
        let (start, way) = &self.ways[self.ways.partition_point(|w| w.0 <= s) - 1];
        match way {
            Way::Line { at, along } => *at + *along * (s - start),
            Way::Turn { mid, r, .. } if *r == 0.0 => *mid,
            Way::Turn { mid, r, from } => *mid + DVec2::from_angle(from + (s - start) / r) * *r,
        }
    }
    fn space(&self, p: DVec2) -> DVec3 {
        self.o + (self.u * p.x + self.v * p.y) * self.unit
    }
    /// Middle of link `k` and its heading, `s` further along than drawn.
    fn link(&self, k: usize, s: f64) -> (DVec3, f64) {
        let at = |half: f64| self.at(s + (k as f64 + half) * self.pitch());
        let (a, b) = (at(-0.5), at(0.5));
        (self.space((a + b) / 2.0), (b - a).to_angle())
    }
    /// Turn and shift of link `k` from where it is drawn.
    pub fn go(&self, k: usize, s: f64) -> (DQuat, DVec3) {
        let ((p0, a0), (p1, a1)) = (self.link(k, 0.0), self.link(k, s));
        (DQuat::from_axis_angle(self.u.cross(self.v).normalize(), a1 - a0), p1 - p0)
    }
    /// How link `k` is turned from link 0, as drawn.
    pub fn turn(&self, k: usize) -> DQuat {
        DQuat::from_axis_angle(self.u.cross(self.v).normalize(), self.link(k, 0.0).1 - self.link(0, 0.0).1)
    }
    /// How much closer than on a straight run two pins of a link come, in meters.
    pub fn slack(&self) -> f64 {
        let p = self.pitch();
        let short = |w: &(f64, Way)| match w.1 {
            Way::Turn { r, .. } if r != 0.0 => p - 2.0 * r.abs() * (p / (2.0 * r.abs())).sin(),
            _ => 0.0,
        };
        self.ways.iter().map(short).fold(0.0, f64::max) * self.unit
    }
}

impl Motion {
    /// Adds the links, and a part of the track's own name whose number is the distance travelled.
    pub fn track(&mut self, r: &mut Run, t: &Links, pieces: &[Piece], line: usize) -> Res<(Vec<Joined>, f64, f64)> {
        let on = self.find(&t.on, line)?;
        let axis = direction(r, &t.axis)?;
        let mut wheels = Vec::new();
        for (at, radius) in &t.wheels {
            wheels.push((spot(r, at)?, number(r, radius, LENGTH, "a wheel radius")?));
        }
        let count = number(r, &t.count, PLAIN, "the number of links")?;
        if !(3.0..=2000.0).contains(&count) || count.fract() != 0.0 {
            return Err(format!("line {line}: a track has 3 to 2000 links, not {count}"));
        }
        let route = Route::new(line, axis, &wheels, count as usize)?;
        let within = match &t.within {
            Some(w) => number(r, w, LENGTH, "within")?,
            None => route.pitch() / 2.0,
        };
        let mut reach: f64 = 0.0;
        for b in pieces.iter().map(Piece::bounds) {
            for k in 0..8 {
                let c = DVec3::from([0, 1, 2].map(|i| if k >> i & 1 == 1 { b.hi[i] } else { b.lo[i] }));
                reach = reach.max(if c.is_finite() { c.length() } else { 1.0 });
            }
        }
        for n in std::iter::once(t.name.clone()).chain((1..=route.count).map(|k| format!("{}_{k}", t.name))) {
            if self.bodies.iter().any(|b| b.name == n) {
                return Err(format!("line {line}: there is already a part called '{n}'"));
            }
        }
        let master = self.bodies.len();
        self.push(&t.name, Some(on), route.o, 0.0);
        self.bodies[master].kind = "track";
        let mut out = vec![(t.name.clone(), route.o.to_array(), self.bodies[on].name.clone(), Vec::new())];
        for k in 0..route.count {
            let (mid, heading) = route.link(k, 0.0);
            let (s, c) = heading.sin_cos();
            let (along, outward) = (route.u * c + route.v * s, route.u * s - route.v * c);
            let across = along.cross(outward);
            let m = [
                along.x, outward.x, across.x, mid.x, along.y, outward.y, across.y, mid.y, along.z, outward.z, across.z, mid.z,
            ];
            let name = format!("{}_{}", t.name, k + 1);
            self.push(&name, Some(master), mid, 0.0);
            let b = self.bodies.last_mut().expect("just added");
            (b.kind, b.lever) = ("link", reach);
            let next = format!("{}_{}", t.name, (k + 1) % route.count + 1);
            let pin = route.space(route.at((k as f64 + 0.5) * route.pitch()));
            self.touch.push(json!({"a": name, "b": next, "on": name, "near": arr(pin), "axis": arr(axis), "within": neat(within)}));
            self.owner.insert(self.bodies.len() - 1, self.rules.len());
            out.push((name, mid.to_array(), t.name.clone(), pieces.iter().map(|p| p.moved(&m)).collect()));
        }
        let (pitch, lap) = (route.pitch(), route.lap);
        self.rules.push((Rule::Track(master, master + 1, route), line));
        Ok((out, pitch, lap))
    }
}
