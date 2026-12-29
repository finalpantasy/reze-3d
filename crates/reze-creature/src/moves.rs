//! What goes on top of the looping motions: layers with a start and a stop, turns that end on a new
//! heading, bends that travel down a body, reaching and aiming chains, formulas and clips in clips.

use crate::ease::Ease;
use crate::ik;
use crate::motion::{Baked, Layer, Motion, A, L, N};
use crate::rig::Rig;
use glam::{DQuat, DVec3};
use std::sync::Arc;

pub type Dim = (i8, i8);

/// Values every motion but a walk and `idle` takes: when it is on (seconds) and whether it covers
/// what the motions before it did to the same bones.
pub(crate) const COMMON: &[(&str, Dim, Option<f64>)] =
    &[("start", N, None), ("stop", N, None), ("fade", N, None), ("over", N, Some(0.0))];

/// What a motion can carry besides numbers.
#[derive(Clone, Debug, Default)]
pub struct Extra {
    pub ease: Option<String>,
    /// The only bones a played clip moves.
    pub only: Option<String>,
    pub points: Vec<(String, DVec3)>,
    /// Values over the clip at equal steps, from formulas.
    pub curves: Vec<(String, Vec<f64>, Dim)>,
    /// Places over the clip at equal steps, from formulas.
    pub paths: Vec<(String, Vec<DVec3>)>,
    pub clip: Option<Arc<Baked>>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Carry {
    pub ease: Ease,
    pub only: Option<String>,
    points: Vec<(String, DVec3)>,
    pub curves: Vec<(String, Vec<f64>)>,
    paths: Vec<(String, Vec<DVec3>)>,
    pub clip: Option<Arc<Baked>>,
}

impl Carry {
    pub fn point(&self, name: &str) -> Option<DVec3> {
        self.points.iter().find(|p| p.0 == name).map(|p| p.1)
    }
    pub fn path(&self, name: &str, f: f64) -> Option<DVec3> {
        let (_, v) = self.paths.iter().find(|p| p.0 == name)?;
        let x = f.clamp(0.0, 1.0) * (v.len() - 1) as f64;
        let i = (x as usize).min(v.len() - 2);
        Some(v[i].lerp(v[i + 1], x - i as f64))
    }
    /// Whether a place or a turn ends where it starts, so that a loop can hold on to it.
    pub fn closes(&self) -> bool {
        self.paths.iter().all(|p| p.1[0].distance(p.1[p.1.len() - 1]) < 1e-6)
            && self.curves.iter().all(|c| (c.1[0] - c.1[c.1.len() - 1]).abs() < 1e-6)
    }
    pub fn curve(&self, name: &str, f: f64) -> f64 {
        let Some((_, v)) = self.curves.iter().find(|c| c.0 == name) else { return 0.0 };
        let x = f.clamp(0.0, 1.0) * (v.len() - 1) as f64;
        let i = (x as usize).min(v.len().saturating_sub(2));
        v[i] + (v[(i + 1).min(v.len() - 1)] - v[i]) * (x - i as f64)
    }
}

/// The names of points and of formula values a motion takes.
pub fn extras_of(kind: &str) -> (&'static [&'static str], &'static [(&'static str, Dim)]) {
    match kind {
        "reach" => (&["to", "by", "pole"], &[]),
        "aim" => (&["at"], &[]),
        "hold" => (&["grip", "along", "arc"], &[("left", A), ("up", A), ("roll", A)]),
        "drive" => (&[], &[("left", A), ("up", A), ("roll", A), ("x", L), ("y", L), ("z", L), ("amount", N)]),
        _ => (&[], &[]),
    }
}

/// The places a motion takes that may be formulas of the time.
pub fn paths_of(kind: &str) -> &'static [&'static str] {
    if kind == "hold" { &["to", "by", "pole"] } else { &[] }
}

impl Motion {
    pub fn with(mut self, x: Extra) -> Result<Motion, String> {
        let kind = self.kind;
        if (self.stands() || kind == "plant") && x.ease.is_some() {
            return Err(format!("{kind} has no 'ease'"));
        }
        if x.only.is_some() && kind != "play" {
            return Err(format!("{kind} has no 'only'; name what to move first"));
        }
        let (points, curves) = extras_of(kind);
        for (n, _) in &x.points {
            if !points.contains(&n.as_str()) {
                return Err(format!("{kind}: '{n}' can't be a point"));
            }
        }
        if kind == "aim" && x.points.is_empty() {
            return Err("aim needs a point to look at, for example aim(neck, at: [0m, 1m, 3m])".into());
        }
        let has = |n: &str| x.points.iter().any(|p| p.0 == n) || x.paths.iter().any(|p| p.0 == n);
        if has("to") && has("by") {
            return Err(format!("{kind}: give 'to', a place, or 'by', a distance from the place at rest, not both"));
        }
        for (n, v) in &x.paths {
            if !paths_of(kind).contains(&n.as_str()) {
                return Err(format!("{kind}: '{n}' can't be a place that moves"));
            }
            if v.len() < 2 || v.iter().any(|p| !p.is_finite()) {
                return Err(format!("{kind}: the formula for '{n}' does not give a place at every moment"));
            }
        }
        if kind == "drive" && x.curves.is_empty() {
            return Err("drive needs a formula of the time t in seconds, for example drive(tail, left: 20deg*sin(t*360deg))".into());
        }
        for (n, v, d) in &x.curves {
            let Some(want) = curves.iter().find(|c| c.0 == n) else {
                let all: Vec<&str> = curves.iter().map(|c| c.0).collect();
                return Err(format!("{kind} has no '{n}' (it takes {})", all.join(", ")));
            };
            if *d != want.1 && !(*d == N && v.iter().all(|x| *x == 0.0)) {
                let what = match want.1 {
                    L => "a length",
                    A => "an angle",
                    _ => "a plain number",
                };
                return Err(format!("{kind}: '{n}' should be {what}"));
            }
            if v.len() < 2 || v.iter().any(|x| !x.is_finite()) {
                return Err(format!("{kind}: the formula for '{n}' does not give a number at every moment"));
            }
        }
        if kind == "play" && x.clip.is_none() {
            return Err(format!("there is no clip '{}' above this line", self.target.as_deref().unwrap_or_default()));
        }
        self.extra = Carry {
            ease: x.ease.as_deref().map_or(Ok(Ease::default()), Ease::named)?,
            only: x.only,
            points: x.points,
            curves: x.curves.into_iter().map(|c| (c.0, c.1)).collect(),
            paths: x.paths,
            clip: x.clip,
        };
        Ok(self)
    }
}

/// When a layer is on, in shares of the clip.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Span {
    from: f64,
    to: f64,
    fade_in: f64,
    fade_out: f64,
    /// For `pose`: the keys before and after this one.
    key: Option<Key>,
}

/// One key of a bone and its neighbours, in shares of the clip. The weights of all keys of a bone
/// make the way from one to the next.
#[derive(Clone, Copy, Debug)]
struct Key {
    at: f64,
    before: f64,
    after: Option<(f64, Ease)>,
    /// The first key of a loop, at 0: the way back to it.
    again: Option<f64>,
}

impl Span {
    pub fn new(m: &Motion, seconds: f64, once: bool) -> Result<Span, String> {
        let kind = m.kind;
        let whole = Span { from: 0.0, to: 1.0, fade_in: 0.0, fade_out: 0.0, key: None };
        if m.stands() && kind != "play" {
            return Ok(whole);
        }
        let get = |n: &str| m.values.get(n).copied().flatten();
        let (start, stop) = (get("start"), get("stop"));
        if start.is_none() && stop.is_none() {
            return match get("fade") {
                Some(_) => Err(format!("{kind}: 'fade' goes with 'start' or 'stop'")),
                None => Ok(whole),
            };
        }
        let (a, b) = (start.unwrap_or(0.0), stop.unwrap_or(seconds));
        if !(a >= 0.0 && b <= seconds + 1e-9 && b - a >= 0.01) {
            return Err(format!(
                "{kind}: 'start' and 'stop' are seconds inside the clip, start first; got {a} to {b} in a clip of {seconds}"
            ));
        }
        let fade = get("fade").unwrap_or(0.15);
        if fade < 0.0 {
            return Err(format!("{kind}: 'fade' can't be negative"));
        }
        // a loop has to come in and go out, or its ends would not meet
        let (rise, fall) = (start.is_some() || !once, stop.is_some() || !once);
        let most = (b - a) / if rise && fall { 2.0 } else { 1.0 };
        let fade = fade.clamp(0.02f64.min(most), most) / seconds;
        Ok(Span {
            from: a / seconds,
            to: b / seconds,
            fade_in: if rise { fade } else { 0.0 },
            fade_out: if fall { fade } else { 0.0 },
            key: None,
        })
    }
    /// Finds the other keys of the same bone.
    pub fn keyed(mut self, layers: &[Layer], me: &Layer, seconds: f64, once: bool) -> Result<Span, String> {
        if me.motion.kind != "pose" {
            return Ok(self);
        }
        let name = me.motion.target.as_deref().unwrap_or_default();
        let at = me.motion.get("at");
        if at < 0.0 || at > seconds + 1e-9 || !once && at >= seconds {
            return Err(format!(
                "pose: '{name}' at {at}s is outside the clip of {seconds}s{}",
                if once { "" } else { "; a loop goes back to its start by itself, so its last key comes before the end" }
            ));
        }
        let same = layers.iter().filter(|l| l.motion.kind == "pose" && l.motion.target == me.motion.target);
        let (mut before, mut after, mut last, mut twin) = (0.0f64, None, at, 0);
        for l in same {
            let t = l.motion.get("at");
            last = last.max(t);
            twin += (t == at) as usize;
            if t < at {
                before = before.max(t);
            } else if t > at && after.is_none_or(|a: (f64, Ease)| t < a.0) {
                after = Some((t, l.motion.extra.ease));
            }
        }
        if twin > 1 {
            return Err(format!("pose: '{name}' has two keys at {at}s; put all its values in one"));
        }
        let back = (seconds, Ease::default());
        let share = |a: (f64, Ease)| (a.0 / seconds, a.1);
        self.key = Some(Key {
            at: at / seconds,
            before: before / seconds,
            after: after.or((!once).then_some(back)).map(share),
            again: (!once && at == 0.0 && last > 0.0).then_some(last / seconds),
        });
        Ok(self)
    }
    /// 0 at the start of the layer, 1 at its stop.
    pub fn clock(&self, f: f64) -> f64 {
        ((f - self.from) / (self.to - self.from)).clamp(0.0, 1.0)
    }
    pub fn strength(&self, f: f64, ease: Ease) -> f64 {
        if let Some(k) = self.key {
            if k.again.is_none() && k.at == 0.0 && k.after.is_some_and(|a| a.0 == 1.0) {
                return 1.0; // the only key of a loop
            }
            return if f < k.at {
                ease.at((f - k.before) / (k.at - k.before))
            } else {
                let away = k.after.map_or(0.0, |(t, e)| e.at((f - k.at) / (t - k.at)));
                1.0 - away + k.again.map_or(0.0, |t| Ease::default().at((f - t) / (1.0 - t)))
            };
        }
        let mut w = 1.0;
        if self.fade_in > 0.0 {
            w *= ease.at((f - self.from) / self.fade_in);
        }
        if self.fade_out > 0.0 {
            w *= 1.0 - ease.at((f - self.to) / self.fade_out + 1.0);
        }
        w
    }
}

/// Where the creature has gone: turned left about its first bone, then moved.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Travel {
    pub turn: f64,
    pub to: DVec3,
}

impl Travel {
    pub fn rotation(&self) -> DQuat {
        DQuat::from_rotation_y(self.turn)
    }
}

/// A chain and how far along the body, 0 nose to 1 tail, the middle of each bone is.
fn along(rig: &Rig, group: &[usize]) -> Vec<f64> {
    let len = |b: usize| rig.bones[b].head.distance(rig.bones[b].tail);
    let total: f64 = group.iter().map(|b| len(*b)).sum();
    let nose_first = rig.bones[group[group.len() - 1]].tail.z <= rig.bones[group[0]].head.z;
    let mut far = 0.0;
    group
        .iter()
        .map(|b| {
            let s = (far + len(*b) / 2.0) / total;
            far += len(*b);
            if nose_first {
                s
            } else {
                1.0 - s
            }
        })
        .collect()
}

/// `turn` and `start`: which way every bone of the body faces, and where that puts the creature.
pub(crate) struct Heading {
    chain: Vec<usize>,
    s: Vec<f64>,
}

impl Heading {
    pub fn new(rig: &Rig, m: &Motion, group: &[usize]) -> Result<Heading, String> {
        let kind = m.kind;
        let linked = group.windows(2).all(|w| rig.bones[w[1]].parent == Some(w[0]));
        if group.len() < 2 || !linked || rig.bones[group[0]].parent != Some(0) {
            return Err(format!(
                "{kind}: '{}' should be the main chain of the body, with 2 or more bones, first in the skeleton",
                m.target.as_deref().unwrap_or_default()
            ));
        }
        for name in ["lag", "coil"] {
            if m.values.get(name).copied().flatten().is_some_and(|v| !(0.0..=0.9).contains(&v)) {
                return Err(format!("{kind}: '{name}' is a share of the time, 0 to 0.9"));
            }
        }
        if kind == "start" {
            let s = along(rig, group);
            if !rig.legs.is_empty() || s[0] > s[s.len() - 1] {
                return Err("start is for swimmers: a body without legs, its chain drawn from the nose back to the tail".into());
            }
            if m.get("coil") + m.get("lag") > 0.95 || m.get("coil") < 0.05 {
                return Err("start: 'coil' and 'lag' together should leave time for the kick, such as coil: 0.4, lag: 0.3".into());
            }
        }
        Ok(Heading { chain: group.to_vec(), s: along(rig, group) })
    }

    /// How far left the body faces at `s` when a share `u` of the move has gone by.
    fn face(m: &Motion, w: f64, s: f64, u: f64) -> f64 {
        let (left, lag, e) = (w * m.get("left"), m.get("lag"), m.extra.ease);
        if m.kind == "turn" {
            return left * e.at((u - lag * s) / (1.0 - lag));
        }
        // the whole body curls at once, then lets go from the nose back
        let coil = m.get("coil");
        let away = e.at((u - coil - lag * s) / (1.0 - coil - lag));
        let curl = e.at(u / coil) - away;
        left * away + w * m.get("bend").copysign(if left == 0.0 { 1.0 } else { left }) * (0.5 - s) * curl
    }

    /// Turns the bones and says where the creature is; the middle of the body stays in place.
    pub fn apply(&self, rig: &Rig, m: &Motion, w: f64, u: f64, turn: &mut [DVec3]) -> Travel {
        let head = rig.bones[0].head;
        let first = Self::face(m, w, self.s[0], u);
        let (mut before, mut at) = (first, rig.bones[self.chain[0]].head - head);
        at = DQuat::from_rotation_y(first) * at;
        let (mut now, mut rest, mut total) = (DVec3::ZERO, DVec3::ZERO, 0.0);
        for (b, s) in self.chain.iter().zip(&self.s) {
            let face = Self::face(m, w, *s, u);
            turn[*b].y += face - before;
            before = face;
            let bone = &rig.bones[*b];
            let v = bone.tail - bone.head;
            let q = DQuat::from_rotation_y(face);
            let len = v.length();
            now += (at + q * v / 2.0) * len;
            rest += ((bone.head + bone.tail) / 2.0 - head) * len;
            total += len;
            at += q * v;
        }
        let mut to = (rest - now) / total;
        if m.kind == "start" {
            // the push comes from the kick
            let go = ((u - m.get("coil")) / (1.0 - m.get("coil"))).clamp(0.0, 1.0);
            let way = DQuat::from_rotation_y(w * m.get("left")) * DVec3::Z;
            to += way * w * m.get("dash") * (go * go * (3.0 - go) / 2.0);
        }
        Travel { turn: first, to }
    }
}

/// Feet that step round while the body turns above them.
pub(crate) struct Steps {
    left: f64,
    rounds: usize,
    center: DVec3,
    /// 0 or 1 for each leg: which half of a round it moves in.
    half: Vec<usize>,
    lift: f64,
    lag: f64,
    ease: Ease,
}

impl Steps {
    pub fn new(rig: &Rig, m: &Motion, w: f64, group: &[usize], high: f64) -> Steps {
        let left = w * m.get("left");
        let mut rows: Vec<(&str, f64)> = Vec::new();
        for l in &rig.legs {
            if !rows.iter().any(|r| r.0 == l.pair) {
                rows.push((&l.pair, l.contact.z));
            }
        }
        rows.sort_by(|a, b| a.1.total_cmp(&b.1));
        let half = rig
            .legs
            .iter()
            .map(|l| (rows.iter().position(|r| r.0 == l.pair).unwrap_or(0) + (l.side < 0) as usize) % 2)
            .collect();
        let (mut c, mut total) = (DVec3::ZERO, 0.0);
        for b in group {
            let (h, t) = (rig.bones[*b].head, rig.bones[*b].tail);
            c += (h + t) / 2.0 * h.distance(t);
            total += h.distance(t);
        }
        let rounds = match m.values.get("steps").copied().flatten() {
            Some(n) => n.round().clamp(1.0, 50.0) as usize,
            None => (left.abs().to_degrees() / 25.0).ceil().max(1.0) as usize,
        };
        Steps { left, rounds, center: c / total, half, lift: 0.14 * high, lag: m.get("lag"), ease: m.extra.ease }
    }

    /// How far round leg `i` stands and how high it is.
    fn leg(&self, i: usize, u: f64) -> (f64, f64) {
        let n = self.rounds as f64;
        let half = self.half[i] as f64 * 0.5;
        // where the body will face in the middle of the time this foot stays down
        let place = |round: f64| {
            if round <= 0.0 {
                0.0
            } else if round >= n {
                self.left
            } else {
                let mid = (round - 0.25 + half) / n;
                self.left * self.ease.at((mid - self.lag * 0.5) / (1.0 - self.lag))
            }
        };
        let r = u * n - half;
        let round = r.floor().clamp(-1.0, n - 1.0);
        let x = ((r - round) * 2.0).clamp(0.0, 1.0);
        if round < 0.0 {
            return (0.0, 0.0);
        }
        let (a, b) = (place(round), place(round + 1.0));
        let go = Ease::default().at(x);
        (a + (b - a) * go, self.lift * (std::f64::consts::PI * x).sin().max(0.0).powi(2))
    }

    /// The turn of a foot and the place of a point of it, on the ground.
    pub fn foot(&self, i: usize, u: f64, contact: DVec3) -> (DQuat, DVec3) {
        let (turn, up) = self.leg(i, u);
        let q = DQuat::from_rotation_y(turn);
        (q, self.center + q * (contact - self.center) + DVec3::Y * up)
    }
}

/// World turns and places of all bones.
pub(crate) fn world(rig: &Rig, local: &[DQuat], root: DVec3) -> (Vec<DQuat>, Vec<DVec3>) {
    let mut turn = vec![DQuat::IDENTITY; rig.bones.len()];
    let mut at = vec![DVec3::ZERO; rig.bones.len()];
    for (b, bone) in rig.bones.iter().enumerate() {
        (turn[b], at[b]) = match bone.parent {
            None => (local[b], bone.head + root),
            Some(q) => (turn[q] * local[b], at[q] + turn[q] * (bone.head - rig.bones[q].head)),
        };
    }
    (turn, at)
}

/// `reach`, `aim`: the bones of the chain, checked once.
pub(crate) fn chain_of(rig: &Rig, m: &Motion, group: &[usize]) -> Result<Vec<usize>, String> {
    let name = m.target.as_deref().unwrap_or_default();
    let mut chain = group.to_vec();
    if matches!(m.kind, "reach" | "hold") {
        if let Some(l) = rig.legs.iter().find(|l| Some(&l.upper) == group.first() && group.len() > 1) {
            if group.iter().all(|b| l.bones().any(|x| x == *b)) {
                chain = vec![l.upper, l.lower];
            }
        }
    }
    if chain.is_empty() || !chain.windows(2).all(|w| rig.bones[w[1]].parent == Some(w[0])) {
        return Err(format!("{}: '{name}' should be one chain; for a pair name the side, such as {name}_l", m.kind));
    }
    Ok(chain)
}

pub(crate) fn chase(rig: &Rig, m: &Motion, chain: &[usize], w: f64, local: &mut [DQuat], root: DVec3) {
    if w <= 0.0 {
        return;
    }
    let w = w.min(1.0);
    let (turn, at) = world(rig, local, root);
    let last = chain[chain.len() - 1];
    let rest = |b: usize| rig.bones[b].tail - rig.bones[b].head;
    let up = turn[chain[0]];
    let turns: Vec<DQuat> = if m.kind == "aim" {
        let goal = m.extra.point("at").unwrap_or_default();
        let most = m.get("limit").abs();
        // each bone takes an equal share; the last one ends on the point
        let mut spin = DQuat::IDENTITY;
        for _ in 0..8 {
            let mut p = at[chain[0]];
            for (k, b) in chain[..chain.len() - 1].iter().enumerate() {
                let q = DQuat::IDENTITY.slerp(spin, (k + 1) as f64 / chain.len() as f64);
                p += q * turn[*b] * rest(*b);
            }
            let to = (goal - p).normalize_or(DVec3::Z);
            spin = ik::arc((turn[last] * rest(last)).normalize_or(DVec3::Z), to, DVec3::Y);
        }
        let (axis, angle) = spin.to_axis_angle();
        let spin = DQuat::from_axis_angle(axis, angle.min(most) * w);
        (1..=chain.len()).map(|k| DQuat::IDENTITY.slerp(spin, k as f64 / chain.len() as f64)).collect()
    } else {
        let mut joints: Vec<DVec3> = chain.iter().map(|b| at[*b]).collect();
        let tip = at[last] + turn[last] * rest(last);
        joints.push(tip);
        let leg = rig.legs.iter().find(|l| l.upper == chain[0] && l.lower == last);
        // a leg is told where its foot stands, and the foot stays level
        let (home, sole) = match leg {
            Some(l) => (l.contact, l.ankle - l.contact),
            None => (rig.bones[last].tail, DVec3::ZERO),
        };
        let goal = m.extra.point("to").unwrap_or(home + m.extra.point("by").unwrap_or(DVec3::ZERO)) + sole;
        let goal = tip.lerp(goal, w);
        let v = rest(chain[0]).cross(rest(last));
        let hinge = up * if v.length() > 1e-9 { v.normalize() } else { DVec3::X };
        let pole = m.extra.point("pole");
        let turns = ik::reach(&joints, goal, pole, hinge, m.get("soft"));
        if let Some(l) = leg {
            if let Some(f) = l.foot {
                let q = turns[1] * turn[last];
                local[f] = q.inverse() * turn[f].slerp(DQuat::IDENTITY, w);
            }
        }
        turns
    };
    let mut parent = turn[rig.bones[chain[0]].parent.unwrap_or(0)];
    let foot = rig.bones.iter().position(|b| b.parent == Some(last) && b.head != b.tail);
    let keep = foot.map(|f| (f, local[f]));
    for (b, t) in chain.iter().zip(turns) {
        let q = t * turn[*b];
        local[*b] = (parent.inverse() * q).normalize();
        parent = q;
    }
    if let Some((f, q)) = keep {
        local[f] = q.normalize();
    }
}

/// Where the feet of played clips are, so the legs can be solved again under a body that other
/// layers have moved: the ankle, how the foot faces and how the toes bend.
pub(crate) type Foot = (DVec3, DQuat, DQuat);

pub(crate) fn played_feet(rig: &Rig, layers: &[Layer], phase: impl Fn(usize) -> (f64, f64)) -> Option<Vec<Foot>> {
    let mut sum: Vec<(DVec3, DQuat, DQuat)> = Vec::new();
    let mut total = 0.0;
    for (n, l) in layers.iter().enumerate() {
        let (Some(c), None) = (&l.motion.extra.clip, &l.motion.extra.only) else { continue };
        let (f, w) = phase(n);
        if !c.stands || w <= 0.0 {
            continue;
        }
        let (local, root) = c.sample(f);
        let t = c.travel_at(f);
        let (back, head) = (t.rotation().inverse(), rig.bones[0].head);
        let (turn, at) = world(rig, &local, root);
        for (i, g) in rig.legs.iter().enumerate() {
            let ankle = at[g.lower] + turn[g.lower] * (rig.bones[g.lower].tail - rig.bones[g.lower].head);
            let ankle = head + back * (ankle - head - t.to);
            let foot = back * g.foot.map_or(DQuat::IDENTITY, |b| turn[b]);
            let toes = g.toes.map_or(DQuat::IDENTITY, |b| local[b]);
            let near = |a: DQuat, b: DQuat| if a.dot(b) < 0.0 { b * -w } else { b * w };
            match sum.get_mut(i) {
                Some(s) => *s = (s.0 + ankle * w, s.1 + near(s.1, foot), s.2 + near(s.2, toes)),
                None => sum.push((ankle * w, foot * w, toes * w)),
            }
        }
        total += w;
    }
    (total > 0.0).then(|| sum.into_iter().map(|s| (s.0 / total, s.1.normalize(), s.2.normalize())).collect())
}

impl Baked {
    /// Turns of all bones in their parents and the place of the root, travel included, at a share of the clip.
    pub fn sample(&self, f: f64) -> (Vec<DQuat>, DVec3) {
        let n = self.times.len() - 1;
        let x = f.clamp(0.0, 1.0) * n as f64;
        let i = (x as usize).min(n - 1);
        let t = x - i as f64;
        (self.rotations.iter().map(|r| r[i].slerp(r[i + 1], t)).collect(), self.root[i].lerp(self.root[i + 1], t))
    }
    pub(crate) fn travel_at(&self, f: f64) -> Travel {
        let n = self.travel.len().saturating_sub(1);
        if n == 0 {
            return Travel::default();
        }
        let x = f.clamp(0.0, 1.0) * n as f64;
        let i = (x as usize).min(n - 1);
        let (a, b, t) = (self.travel[i], self.travel[i + 1], x - i as f64);
        Travel { turn: a.turn + (b.turn - a.turn) * t, to: a.to.lerp(b.to, t) }
    }
}
