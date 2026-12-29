//! `hold`: a hand or foot that grips a place, also one that moves and turns, while the body gives way.
//!
//! The chain is solved for the place itself in every key where the hold is fully on, never blended
//! towards it. Only the way there and back is a blend.

use crate::ik;
use crate::motion::{bend_leg, Motion};
use crate::moves::world;
use crate::rig::Rig;
use glam::{DQuat, DVec3};

/// How much of a limb's length the body lets it use before it comes along.
const COMFORT: f64 = 0.985;

/// Where a hand or foot has to be while it holds on, for the checks of the finished file.
#[derive(Clone, Debug, PartialEq)]
pub struct Contact {
    pub joint: String,
    /// The point of the creature, as drawn, that sits on the support.
    pub grip: DVec3,
    /// Seconds half way between two keys, where a mistake is largest.
    pub times: Vec<f64>,
    /// Place of the grip and turn of the hand at each time; one entry when the support is still.
    pub path: Vec<(DVec3, DQuat)>,
}

/// What a `hold` layer needs that does not change over time.
#[derive(Clone, Debug)]
pub(crate) struct Hold {
    pub chain: Vec<usize>,
    pub hand: Option<usize>,
    pub leg: Option<usize>,
    toes: Option<usize>,
    grip: DVec3,
    /// The end of the chain, as drawn.
    wrist: DVec3,
    long: f64,
    base: DQuat,
}

impl Hold {
    pub fn new(rig: &Rig, m: &Motion, chain: &[usize]) -> Result<Hold, String> {
        let name = m.target.as_deref().unwrap_or_default();
        if chain.len() < 2 {
            return Err(format!("hold: '{name}' needs an elbow or a knee: a chain of 2 or more bones, or a leg"));
        }
        let last = chain[chain.len() - 1];
        let leg = rig.legs.iter().position(|l| l.upper == chain[0] && l.lower == last);
        let (hand, toes, wrist, home) = match leg.map(|i| &rig.legs[i]) {
            Some(l) => (l.foot, l.toes, l.ankle, l.contact),
            None => {
                let end = rig.bones[last].tail;
                // the hand carries on where the arm ends; a thumb or a strap does not
                let near = |b: &crate::rig::Bone| b.parent == Some(last) && b.head != b.tail && b.head.distance(end) < 1e-6;
                let hand = rig.bones.iter().position(near);
                (hand, None, end, hand.map_or(end, |h| (rig.bones[h].head + rig.bones[h].tail) / 2.0))
            }
        };
        let given = m.extra.point("grip");
        let along = m.extra.point("along");
        let turns = ["left", "up", "roll"].iter().any(|k| m.extra.curves.iter().any(|c| c.0 == *k));
        if hand.is_none() && (given.is_some() || along.is_some() || turns) {
            return Err(format!("hold: '{name}' ends without a hand to turn; add a line such as bone hand on {name} = [..] [..]"));
        }
        let base = match (along, hand) {
            (Some(way), Some(h)) => {
                let way = way.try_normalize().ok_or("hold: 'along' says where the hand points, such as [0m, 1m, 0m]")?;
                ik::arc((rig.bones[h].tail - rig.bones[h].head).normalize(), way, DVec3::Y)
            }
            _ => DQuat::IDENTITY,
        };
        let long = chain.iter().map(|b| rig.bones[*b].head.distance(rig.bones[*b].tail)).sum();
        Ok(Hold { chain: chain.to_vec(), hand, leg, toes, grip: given.unwrap_or(home), wrist, long, base })
    }

    /// Where the grip is and how the hand is turned, at a share of the clip.
    pub fn place(&self, m: &Motion, f: f64) -> (DVec3, DQuat) {
        let c = |k: &str| m.extra.curve(k, f);
        let own = DQuat::from_scaled_axis(DVec3::new(-c("up"), c("left"), c("roll")));
        let to = m.extra.path("to", f).unwrap_or(self.grip + m.extra.path("by", f).unwrap_or(DVec3::ZERO));
        (to, own * self.base)
    }

    fn goal(&self, m: &Motion, f: f64) -> (DVec3, DQuat) {
        let (to, turn) = self.place(m, f);
        (to + turn * (self.wrist - self.grip), turn)
    }

    pub fn contact(&self, rig: &Rig) -> (String, DVec3) {
        let b = self.hand.unwrap_or(self.chain[self.chain.len() - 1]);
        (rig.bones[b].name.clone(), self.grip)
    }

    /// Takes the limb to its place, all the way when `w` is 1.
    pub fn apply(&self, rig: &Rig, m: &Motion, f: f64, w: f64, local: &mut [DQuat], root: DVec3) {
        if w <= 0.0 {
            return;
        }
        let w = w.min(1.0);
        let (turn, at) = world(rig, local, root);
        let last = self.chain[self.chain.len() - 1];
        let rest = |b: usize| rig.bones[b].tail - rig.bones[b].head;
        let mut joints: Vec<DVec3> = self.chain.iter().map(|b| at[*b]).collect();
        let tip = at[last] + turn[last] * rest(last);
        joints.push(tip);
        let (goal, face) = self.goal(m, f);
        let goal = if w == 1.0 { goal } else { tip.lerp(goal, w) + m.extra.point("arc").unwrap_or(DVec3::ZERO) * (std::f64::consts::PI * w).sin() };
        let v = rest(self.chain[0]).cross(rest(last));
        let hinge = turn[self.chain[0]] * if v.length() > 1e-9 { v.normalize() } else { DVec3::X };
        // the elbow comes round to its side as the hand comes in, and goes back the same way
        let free = ik::reach(&joints, goal, None, hinge, 0.0);
        let turns = match m.extra.path("pole", f) {
            Some(p) => {
                let led = ik::reach(&joints, goal, Some(p), hinge, 0.0);
                let way = (goal - joints[0]).normalize_or(DVec3::Y);
                // both only differ by a turn about the line from shoulder to hand
                let spin = led[0] * free[0].inverse();
                let angle = 2.0 * DVec3::new(spin.x, spin.y, spin.z).dot(way).atan2(spin.w);
                let angle = (angle + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
                let part = DQuat::from_axis_angle(way, angle * w);
                free.iter().map(|q| part * *q).collect()
            }
            None => free,
        };
        let mut parent = turn[rig.bones[self.chain[0]].parent.unwrap_or(0)];
        for (b, t) in self.chain.iter().zip(turns) {
            let q = t * turn[*b];
            local[*b] = (parent.inverse() * q).normalize();
            parent = q;
        }
        if let Some(h) = self.hand {
            let q = if w == 1.0 { face } else { turn[h].slerp(face, w) };
            local[h] = (parent.inverse() * q).normalize();
        }
        if let Some(t) = self.toes {
            local[t] = local[t].slerp(DQuat::IDENTITY, w);
        }
    }

    /// How far the grip is from its place in a finished pose.
    pub fn miss(&self, rig: &Rig, m: &Motion, f: f64, local: &[DQuat], root: DVec3) -> f64 {
        let (turn, at) = world(rig, local, root);
        let last = self.chain[self.chain.len() - 1];
        let tip = at[last] + turn[last] * (rig.bones[last].tail - rig.bones[last].head);
        tip.distance(self.goal(m, f).0)
    }
}

/// A limb that has to reach: from the shoulder to the goal, and the longest that may be.
pub(crate) struct Tie {
    pub from: DVec3,
    pub to: DVec3,
    pub most: f64,
}

/// The ties of all holds at one moment; `start` gives the place of the end of a chain without them.
pub(crate) fn ties<'a>(
    holds: impl Iterator<Item = (&'a Hold, &'a Motion, f64)>,
    f: f64,
    at: &[DVec3],
    start: impl Fn(&Hold) -> DVec3,
) -> Vec<(usize, Tie)> {
    let mut out: Vec<(usize, Tie)> = Vec::new();
    for (h, m, w) in holds {
        if w <= 0.0 || m.get("body") <= 0.0 {
            continue;
        }
        let w = w.min(1.0);
        let i = match out.iter().position(|t| t.0 == h.chain[0]) {
            Some(i) => i,
            None => {
                let (from, to) = (at[h.chain[0]], start(h));
                let most = from.distance(to).max(COMFORT * h.long);
                out.push((h.chain[0], Tie { from, to, most }));
                out.len() - 1
            }
        };
        let t = &mut out[i].1;
        t.to = t.to.lerp(h.goal(m, f).0, w);
        t.most += (COMFORT * h.long - t.most) * w;
    }
    out
}

/// The smallest move of the body that brings every tie within reach (Dykstra's projections).
pub(crate) fn give(ties: &[Tie]) -> DVec3 {
    let mut x = DVec3::ZERO;
    if ties.iter().all(|t| t.from.distance(t.to) <= t.most) {
        return x;
    }
    let mut left = vec![DVec3::ZERO; ties.len()];
    for _ in 0..400 {
        let before = x;
        for (t, p) in ties.iter().zip(&mut left) {
            let y = x + *p;
            let mid = t.to - t.from;
            let off = y - mid;
            x = if off.length() > t.most { mid + off.normalize() * t.most } else { y };
            *p = y - x;
        }
        if x.distance(before) < 1e-10 {
            break;
        }
    }
    x
}

/// Like `bend_leg`, but a leg that is on its way to a hold stretches as far as it can.
pub(crate) fn bend_near(hip: DVec3, to: DVec3, v1: DVec3, v2: DVec3, n: DVec3) -> Option<(DQuat, DQuat)> {
    let (l1, l2) = (v1.length(), v2.length());
    let way = to - hip;
    let d = way.length().clamp((l1 - l2).abs() * 1.001 + 1e-6, (l1 + l2) * 0.999);
    bend_leg(hip, hip + way.normalize_or(-DVec3::Y) * d, v1, v2, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_moves_no_further_than_it_has_to() {
        let tie = |x: f64, y: f64| Tie { from: DVec3::ZERO, to: DVec3::new(x, y, 0.0), most: 1.0 };
        assert_eq!(give(&[tie(0.5, 0.5)]), DVec3::ZERO);
        assert!(give(&[tie(1.3, 0.0)]).distance(DVec3::X * 0.3) < 1e-9);
        // two hands: the nearest point both reach from is not where either alone would pull it
        let x = give(&[tie(1.2, 0.0), tie(0.0, 1.2)]);
        assert!(x.distance(DVec3::new(1.2, 0.0, 0.0)) < 1.0 + 1e-6 && x.distance(DVec3::new(0.0, 1.2, 0.0)) < 1.0 + 1e-6);
        assert!((x.x - x.y).abs() < 1e-6 && x.length() < 0.32, "{x}");
    }
}
