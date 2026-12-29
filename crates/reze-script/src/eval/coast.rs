//! A train that rolls: speed from height, drag, lifts and brakes, and what the riders feel.

use std::rc::Rc;

use glam::DVec3;

use super::ask::Args;
use super::route;
use super::{neat, Res, Run, Val, LENGTH, PLAIN};

const G: f64 = 9.81;
const STEP: f64 = 0.002;
/// Samples kept each second.
const KEPT: f64 = 100.0;
const LONGEST: f64 = 3600.0;

/// From, to and speed each second of a lift, launch or brake.
type Section = [f64; 3];

pub struct Trip {
    /// Distance since the start, every 1/100 s.
    gone: Vec<f64>,
    end: f64,
    raw_time: f64,
    pub time: f64,
}

impl Trip {
    pub fn at(&self, t: f64) -> f64 {
        if !t.is_finite() || t <= 0.0 {
            return 0.0;
        }
        if t >= self.raw_time {
            return self.end;
        }
        let k = t * KEPT;
        let i = (k as usize).min(self.gone.len() - 1);
        if i + 1 < self.gone.len() {
            let next = self.gone[i + 1];
            self.gone[i] + (next - self.gone[i]) * (k - i as f64).clamp(0.0, 1.0)
        } else {
            let t_last = i as f64 / KEPT;
            let rem = (self.raw_time - t_last).max(1e-9);
            self.gone[i] + (self.end - self.gone[i]) * ((t - t_last) / rem).clamp(0.0, 1.0)
        }
    }
    /// Speed at a time, from the two places around it.
    fn speed(&self, t: f64) -> f64 {
        if !t.is_finite() {
            return 0.0;
        }
        let top = self.raw_time.max(self.time);
        let tc = t.clamp(0.0, top);
        let (a, b) = ((tc - 0.02).max(0.0), (tc + 0.02).min(self.raw_time));
        (self.at(b) - self.at(a)) / (b - a).max(1e-9)
    }
}

/// `[[12m, 45m, 2m], ..]` or one such section.
fn sections(a: &mut Args, i: usize, what: &str, length: f64) -> Res<Vec<Section>> {
    let bad = || format!("coast: {what} takes [from, to, speed each second], such as [12m, 45m, 2.2m], or a list of those");
    let all = match a.take(i) {
        Val::Unset => return Ok(Vec::new()),
        Val::Spot(p, LENGTH, _) => vec![p],
        Val::List(l) => {
            let one = |v: &Val| if let Val::Spot(p, LENGTH, _) = v { Some(*p) } else { None };
            l.iter().map(one).collect::<Option<Vec<_>>>().ok_or_else(bad)?
        }
        _ => return Err(bad()),
    };
    for [from, to, speed] in &all {
        if !from.is_finite() || !to.is_finite() || !speed.is_finite() || !(*speed > 0.0) {
            return Err(format!("coast: the speed of a {what} has to be a real number more than zero"));
        }
        if !(-1e-6..=length + 1e-6).contains(from) || !(*from..=length + 1e-6).contains(to) {
            return Err(format!("coast: {what} from {from:.3}m to {to:.3}m has to go forward and stay on the line, which is {length:.3}m long"));
        }
    }
    Ok(all)
}

impl Run {
    /// `coast(line, from, lift: .., brake: .., start: 0m, train: 0m, roll: 0.012, air: 0.0004)`
    pub(super) fn coast(&mut self, mut a: Args) -> Res<Val> {
        let line = route::line(&mut a, 0)?;
        let length = line.path.length();
        let round = line.path.looped();
        let from = a.num(1, LENGTH)?;
        if !from.is_finite() {
            return Err("coast: from must be a real distance".into());
        }
        line.check("coast", from)?;
        let (lifts, brakes) = (sections(&mut a, 2, "lift", length)?, sections(&mut a, 3, "brake", length)?);
        let (start, train) = (a.num(4, LENGTH)?, a.num(5, LENGTH)?);
        let (roll, air) = (a.num(6, PLAIN)?, a.num(7, PLAIN)?);
        if !start.is_finite()
            || !train.is_finite()
            || !roll.is_finite()
            || !air.is_finite()
            || start < 0.0
            || train < 0.0
            || train >= length
            || !(0.0..1.0).contains(&roll)
            || !(0.0..1.0).contains(&air)
        {
            return Err("coast: start, train, roll and air can't be less than zero, roll and air stay under 1, and the train is shorter than the line".into());
        }
        let far = if round { length } else { length - from };
        if far < 1e-3 {
            return Err(format!("coast: {from:.3}m leaves no track ahead on a {length:.3}m open line"));
        }
        // heights and turns of the line, every 5 cm or so
        let n = (length / 0.05).ceil().clamp(2.0, 400_000.0) as usize;
        let every = length / n as f64;
        let frames: Vec<_> = (0..=n).map(|i| line.path.frame(i as f64 * every)).collect();
        let wrap = |d: f64| if round { d.rem_euclid(length) } else { d.clamp(0.0, length) };
        let read = |d: f64| {
            let k = wrap(d) / every;
            let i = (k as usize).min(n - 1);
            (i, k - i as f64)
        };
        let height = |d: f64| {
            if !round {
                if d < 0.0 {
                    return frames[0].0.y + frames[0].1.z_axis.y * d;
                }
                if d > length {
                    return frames[n].0.y + frames[n].1.z_axis.y * (d - length);
                }
            }
            let (i, u) = read(d);
            frames[i].0.y + (frames[i + 1].0.y - frames[i].0.y) * u
        };
        // how the direction changes each meter, over the half meter to each side
        let bend = |d: f64| {
            let h = 0.5f64.min(length / 8.0);
            let (da, db) = if round { (d - h, d + h) } else { ((d - h).max(0.0), (d + h).min(length)) };
            let way = |x: f64| {
                let (i, u) = read(x);
                frames[i].1.z_axis.lerp(frames[i + 1].1.z_axis, u)
            };
            (way(db) - way(da)) / (db - da).max(1e-6)
        };
        let half = (train * 0.5).max(0.25);
        let within = |s: &[Section], d: f64| s.iter().find(|s| (s[0]..=s[1]).contains(&d)).map(|s| s[2]);

        let (mut gone, mut v, mut t) = (0.0, start, 0.0);
        let mut kept = vec![0.0];
        let (mut fast, mut most) = ((0.0, 0.0), [(f64::MIN, 0.0), (f64::MAX, 0.0), (0.0, 0.0)]);
        while gone < far {
            let d = from + gone;
            let slope = (height(d + half) - height(d - half)) / (2.0 * half);
            let (i, _) = read(d);
            let up = frames[i].1;
            // what the riders feel: the push of the seat, in g
            let felt = bend(d) * v * v / G + DVec3::Y;
            let (down, side) = (felt.dot(up.y_axis), felt.dot(up.x_axis));
            if down > most[0].0 {
                most[0] = (down, d);
            }
            if down < most[1].0 {
                most[1] = (down, d);
            }
            if side.abs() > most[2].0 {
                most[2] = (side.abs(), d);
            }
            let place = wrap(d);
            let drag = roll * G * down.hypot(side) + air * v * v;
            let free = v - (G * slope + drag) * STEP;
            let dt = if gone + v.max(free) * STEP > far && v > 0.0 {
                ((far - gone) / v).clamp(1e-9, STEP)
            } else {
                STEP
            };
            let free_dt = v - (G * slope + drag) * dt;
            v = match (within(&lifts, place), within(&brakes, place)) {
                // caught by the chain: up to its speed, never back
                (Some(pull), _) if free < pull => (v.max(0.0) + 2.0 * dt).min(pull),
                (_, Some(hold)) if free > hold => (v - 6.0 * dt).max(hold),
                _ => free_dt,
            };
            if v <= 0.005 && within(&lifts, place).is_none() {
                return Err(format!(
                    "coast: the train stops at {:.1}m along the line, {:.1}m up{}. Start higher or lower the hill, or add a lift there: lift: [{:.0}m, {:.0}m, 2m]",
                    place,
                    height(d),
                    if gone < 0.5 { ", before it gets going" } else { "" },
                    place.floor(),
                    (place + 10.0).min(length).floor(),
                ));
            }
            if v > fast.0 {
                fast = (v, d);
            }
            if dt < STEP {
                gone = far;
            } else {
                gone += v * STEP;
            }
            t += dt;
            if gone < far && kept.len() as f64 <= t * KEPT + 1e-9 {
                kept.push(gone.min(far));
            }
            if t > LONGEST {
                return Err("coast: the ride takes over an hour; give the lifts and brakes more speed".into());
            }
        }
        self.note(format!(
                "coast: {t:.1} s, {far:.0} m, fastest {:.1} m/s ({:.0} mph) at {:.0}m, ends at {v:.1} m/s; riders feel {:.1} g at {:.0}m, {:.1} g at {:.0}m, sideways {:.1} g at {:.0}m",
                fast.0, fast.0 * 2.236_936, wrap(fast.1), most[0].0, wrap(most[0].1), most[1].0, wrap(most[1].1), most[2].0, wrap(most[2].1),
        ));
        Ok(Val::Trip(Rc::new(Trip { gone: kept, end: far, raw_time: t, time: neat(t) })))
    }

    pub(super) fn on_trip(&mut self, name: &str, mut a: Args) -> Res<Val> {
        let Val::Trip(trip) = a.take(0) else {
            return Err(format!("{name} needs a trip made with coast(line, ...)"));
        };
        Ok(match name {
            "coast_time" => Val::Num(trip.time, PLAIN),
            "coast_at" => Val::Num(trip.at(a.num(1, PLAIN)?), LENGTH),
            _ => Val::Num(trip.speed(a.num(1, PLAIN)?), LENGTH),
        })
    }
}
