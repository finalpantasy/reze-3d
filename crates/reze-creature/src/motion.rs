//! Motion makers: every one is a function of the phase 0..1 of the clip, so it loops exactly.
//! A clip made `once` may end somewhere else; see [`crate::moves`].

use crate::ease::Ease;
use crate::hold::{bend_near, give, ties, Contact, Hold, Tie};
use crate::moves::{chain_of, chase, played_feet, world, Carry, Foot, Heading, Span, Steps, Travel, COMMON};
use crate::rig::{Leg, Rig};
use glam::{DMat3, DQuat, DVec3};
use std::collections::BTreeMap;
use std::f64::consts::{PI, TAU};

/// Powers of length and angle, as in the script language.
pub type Dim = (i8, i8);
pub(crate) const L: Dim = (1, 0);
pub(crate) const A: Dim = (0, 1);
pub(crate) const N: Dim = (0, 0);

/// name, unit, default (None: worked out from the skeleton)
type Param = (&'static str, Dim, Option<f64>);
const DEG: f64 = PI / 180.0;
const GAIT: &[Param] = &[
    ("stride", L, None),
    ("lift", L, None),
    ("bounce", L, None),
    ("duty", N, None),
    ("roll", A, None),
    ("sway", A, Some(5.0 * DEG)),
    ("swing", A, Some(24.0 * DEG)),
    ("times", N, Some(1.0)),
];
const KINDS: &[(&str, bool, &[Param])] = &[
    ("walk", false, GAIT),
    ("trot", false, GAIT),
    ("run", false, GAIT),
    (
        "swim",
        true,
        &[
            ("swing", L, None),
            ("waves", N, Some(1.0)),
            ("follow", A, Some(16.0 * DEG)),
            ("up", N, Some(0.0)),
            ("times", N, Some(1.0)),
        ],
    ),
    (
        "flap",
        true,
        &[
            ("swing", A, Some(35.0 * DEG)),
            ("rest", A, Some(0.0)),
            ("twist", A, Some(8.0 * DEG)),
            ("lag", N, Some(0.1)),
            ("bob", L, Some(0.0)),
            ("times", N, Some(1.0)),
        ],
    ),
    (
        "sway",
        true,
        &[
            ("side", A, Some(0.0)),
            ("up", A, Some(0.0)),
            ("lag", N, Some(0.08)),
            ("shift", N, Some(0.0)),
            ("times", N, Some(1.0)),
        ],
    ),
    (
        "look",
        true,
        &[
            ("left", A, Some(0.0)),
            ("up", A, Some(0.0)),
            ("roll", A, Some(0.0)),
            ("hold", N, Some(0.0)),
            ("times", N, Some(1.0)),
        ],
    ),
    (
        "bend",
        true,
        &[("left", A, Some(0.0)), ("up", A, Some(0.0)), ("lag", N, Some(0.5)), ("times", N, Some(1.0))],
    ),
    (
        "turn",
        true,
        &[("left", A, Some(90.0 * DEG)), ("lag", N, Some(0.3)), ("steps", N, None), ("times", N, Some(1.0))],
    ),
    (
        "start",
        true,
        &[
            ("left", A, Some(90.0 * DEG)),
            ("bend", A, Some(110.0 * DEG)),
            ("coil", N, Some(0.35)),
            ("lag", N, Some(0.3)),
            ("dash", L, Some(0.0)),
            ("times", N, Some(1.0)),
        ],
    ),
    ("plant", false, &[("times", N, Some(1.0))]),
    (
        "pose",
        true,
        &[
            ("at", N, Some(0.0)),
            ("left", A, Some(0.0)),
            ("up", A, Some(0.0)),
            ("roll", A, Some(0.0)),
            ("x", L, Some(0.0)),
            ("y", L, Some(0.0)),
            ("z", L, Some(0.0)),
            ("times", N, Some(1.0)),
        ],
    ),
    ("play", true, &[("times", N, Some(1.0))]),
    ("reach", true, &[("soft", N, Some(0.0)), ("times", N, Some(1.0))]),
    ("hold", true, &[("body", N, Some(1.0)), ("times", N, Some(1.0))]),
    ("aim", true, &[("limit", A, Some(180.0 * DEG)), ("times", N, Some(1.0))]),
    ("drive", true, &[("times", N, Some(1.0))]),
    ("idle", false, &[("bob", L, None), ("sway", A, Some(2.0 * DEG)), ("times", N, Some(1.0))]),
    ("key", true, &[("from", N, Some(0.0)), ("to", N, Some(1.0)), ("times", N, Some(1.0))]),
];

#[derive(Clone, Debug)]
pub struct Motion {
    pub(crate) kind: &'static str,
    pub target: Option<String>,
    /// Bones that swing against the legs, such as the arms of a walker.
    pub arms: Option<String>,
    pub(crate) values: BTreeMap<&'static str, Option<f64>>,
    pub(crate) extra: Carry,
}

impl Motion {
    pub fn new(
        kind: &str,
        target: Option<String>,
        arms: Option<String>,
        args: &[(String, f64, Dim)],
    ) -> Result<Motion, String> {
        let Some(&(kind, needs, params)) = KINDS.iter().find(|k| k.0 == kind) else {
            let all: Vec<&str> = KINDS.iter().map(|k| k.0).collect();
            return Err(format!("I don't know the motion '{kind}' (there is {})", all.join(", ")));
        };
        if needs && target.is_none() {
            return Err(format!("{kind} needs to know what to move, for example {kind}(tail, ..)"));
        }
        if let (false, Some(t)) = (needs, &target) {
            return Err(format!("{kind} moves the whole creature; leave out '{t}'"));
        }
        if arms.is_some() && params.as_ptr() != GAIT.as_ptr() {
            return Err(format!("{kind} has no 'arms'"));
        }
        let stands = params.as_ptr() == GAIT.as_ptr() || kind == "idle";
        let common = if stands || matches!(kind, "plant" | "pose") { &[] } else { COMMON };
        let mut values: BTreeMap<_, _> = params.iter().chain(common).map(|p| (p.0, p.2)).collect();
        for (name, v, dim) in args {
            let Some(p) = params.iter().chain(common).find(|p| p.0 == name) else {
                let all: Vec<&str> = params.iter().map(|p| p.0).collect();
                return Err(format!("{kind} has no '{name}' (it takes {})", all.join(", ")));
            };
            if p.1 != *dim && !(*v == 0.0 && *dim == N) {
                let what = match p.1 {
                    L => "a length such as 5cm",
                    A => "an angle such as 10deg",
                    _ => "a plain number",
                };
                return Err(format!("{kind}: '{name}' should be {what}"));
            }
            values.insert(p.0, Some(*v));
        }
        let times = values["times"].unwrap_or(1.0);
        if times < 1.0 || times.fract() != 0.0 || times > 100.0 {
            return Err(format!("{kind}: 'times' should be a whole number from 1, so the clip loops"));
        }
        for name in ["stride", "lift", "bounce", "bob"] {
            if values.get(name).copied().flatten().is_some_and(|v| v < 0.0) {
                return Err(format!("{kind}: '{name}' can't be negative"));
            }
        }
        if values.get("duty").copied().flatten().is_some_and(|d| !(0.15..=0.85).contains(&d)) {
            return Err(format!("{kind}: 'duty', the part of a step a foot is down, should be 0.15 to 0.85"));
        }
        Ok(Motion { kind, target, arms, values, extra: Carry::default() })
    }
    pub(crate) fn get(&self, name: &str) -> f64 {
        self.values[name].unwrap_or(0.0)
    }
    fn or(&self, name: &str, other: f64) -> f64 {
        self.values[name].unwrap_or(other)
    }
    fn is_gait(&self) -> bool {
        matches!(self.kind, "walk" | "trot" | "run")
    }
    /// Keeps the feet on the ground.
    pub fn stands(&self) -> bool {
        self.is_gait() || matches!(self.kind, "idle" | "plant")
    }
    /// The shape key this motion plays.
    pub fn key(&self) -> Option<&str> {
        self.target.as_deref().filter(|_| self.kind == "key" || self.values.contains_key("amount"))
    }
}

#[derive(Clone, Debug)]
pub struct Layer {
    pub weight: f64,
    pub motion: Motion,
}

/// Keys of one clip. The last key repeats the first bit for bit.
#[derive(Clone, Debug)]
pub struct Baked {
    pub seconds: f64,
    pub times: Vec<f64>,
    /// One rotation list for each bone.
    pub rotations: Vec<Vec<DQuat>>,
    pub root: Vec<DVec3>,
    pub keys: Vec<(String, Vec<f64>)>,
    /// How fast the ground goes by, in meters per second. 0 when standing or not walking.
    pub speed: f64,
    /// The feet hold on to a ground that goes by at `speed`.
    pub stands: bool,
    /// It plays one time and ends where `travel` says.
    pub once: bool,
    /// Where the creature has gone at every key; empty when it stays. Also part of `root` and of the first rotation.
    pub travel: Vec<Travel>,
    /// Hands and feet that hold on to something, and where.
    pub contacts: Vec<Contact>,
}

/// What a walk is made of; two of them mix into a third that still keeps its feet in place.
#[derive(Clone, Debug)]
struct Gait {
    stride: f64,
    lift: f64,
    bounce: f64,
    duty: f64,
    roll: f64,
    sway: f64,
    swing: f64,
    pitch: f64,
    /// +1 highest in the middle of a step, -1 lowest.
    rise: f64,
    times: f64,
    phases: Vec<f64>,
}

fn smooth(x: f64) -> f64 {
    Ease::default().at(x)
}

fn leg_length(rig: &Rig) -> f64 {
    let one = |l: &Leg| rig.bones[l.upper].head.y - l.contact.y;
    let n = rig.legs.len().max(1) as f64;
    (rig.legs.iter().map(one).sum::<f64>() / n).abs()
}

impl Gait {
    fn new(rig: &Rig, m: &Motion) -> Gait {
        let mut pairs: Vec<(&str, f64)> = Vec::new();
        for l in &rig.legs {
            if !pairs.iter().any(|p| p.0 == l.pair) {
                pairs.push((&l.pair, rig.bones[l.upper].head.z));
            }
        }
        pairs.sort_by(|a, b| a.1.total_cmp(&b.1));
        let high = leg_length(rig);
        let kind = ["walk", "trot", "run"].iter().position(|k| *k == m.kind).unwrap_or(0);
        // when each foot comes down: rear left, rear right, front left, front right
        let four = [
            [0.0, 0.5, 0.25, 0.75],
            [0.0, 0.5, 0.5, 0.0],
            [0.0, 0.12, 0.42, 0.54],
        ][kind];
        let phases = rig
            .legs
            .iter()
            .map(|l| {
                let pair = pairs.iter().position(|p| p.0 == l.pair).unwrap_or(0);
                let right = (l.side < 0) as usize;
                match pairs.len() {
                    1 => 0.5 * right as f64,
                    2 => four[pair * 2 + right],
                    _ => ((pair + right) % 2) as f64 * 0.5,
                }
            })
            .collect();
        let (duty, stride, lift, bounce, roll, rise) = match (pairs.len(), kind) {
            (0..=1, 0) => (0.62, 1.15, 0.12, 0.02, 34.0, 1.0),
            (0..=1, 1) => (0.42, 1.5, 0.2, 0.045, 40.0, -1.0),
            (0..=1, _) => (0.32, 2.0, 0.3, 0.06, 50.0, -1.0),
            (2, 0) => (0.65, 0.85, 0.14, 0.008, 30.0, 1.0),
            (2, 1) => (0.46, 1.15, 0.2, 0.03, 34.0, -1.0),
            (2, _) => (0.3, 1.8, 0.26, 0.05, 40.0, -1.0),
            (_, 0) => (0.6, 0.6, 0.2, 0.01, 0.0, -1.0),
            (_, 1) => (0.52, 0.8, 0.25, 0.02, 0.0, -1.0),
            _ => (0.5, 1.0, 0.3, 0.03, 0.0, -1.0),
        };
        Gait {
            stride: m.or("stride", stride * high),
            lift: m.or("lift", lift * high),
            bounce: m.or("bounce", bounce * high),
            duty: m.or("duty", duty),
            roll: m.or("roll", roll * DEG),
            sway: m.get("sway"),
            swing: m.get("swing"),
            pitch: if pairs.len() == 2 && kind == 2 { 5.0 * DEG } else { 0.0 },
            rise,
            times: m.get("times"),
            phases,
        }
    }

    fn mix(all: &[(f64, Gait)]) -> Result<Option<Gait>, String> {
        let Some((_, first)) = all.first() else { return Ok(None) };
        let total: f64 = all.iter().map(|g| g.0).sum();
        if total <= 0.0 {
            return Err("the shares of the walks have to add up to more than zero".into());
        }
        if all.iter().any(|g| g.1.times != first.times) {
            return Err("walks that are mixed need the same 'times'".into());
        }
        let sum = |f: fn(&Gait) -> f64| all.iter().map(|(w, g)| w * f(g)).sum::<f64>() / total;
        Ok(Some(Gait {
            stride: sum(|g| g.stride),
            lift: sum(|g| g.lift),
            bounce: sum(|g| g.bounce),
            duty: sum(|g| g.duty),
            roll: sum(|g| g.roll),
            sway: sum(|g| g.sway),
            swing: sum(|g| g.swing),
            pitch: sum(|g| g.pitch),
            rise: sum(|g| g.rise),
            times: first.times,
            phases: (0..first.phases.len())
                .map(|i| {
                    let base = first.phases[i];
                    // the short way round the circle
                    let off = |g: &Gait| (g.phases[i] - base + 1.5).rem_euclid(1.0) - 0.5;
                    base + all.iter().map(|(w, g)| w * off(g)).sum::<f64>() / total
                })
                .collect(),
        }))
    }

    /// Where the foot is against its place at rest (z, y), how far the heel is up and the toes hang.
    fn foot(&self, leg: usize, f: f64) -> (f64, f64, f64, f64) {
        let u = (f * self.times - self.phases[leg]).rem_euclid(1.0);
        let (d, half) = (self.duty, self.stride * self.duty / 2.0);
        // the heel comes up late in the step and is down again before landing
        let up = smooth((u - 0.45 * d) / (d + 0.12 * (1.0 - d) - 0.45 * d));
        let down = smooth((u - d - 0.12 * (1.0 - d)) / (0.7 * (1.0 - d)));
        let heel = self.roll * (up - down);
        if u < d {
            return (half - self.stride * u, 0.0, heel, 0.0);
        }
        // the swing leaves and meets the ground at the speed of the ground
        let s = (u - d) / (1.0 - d);
        let m = -self.stride * (1.0 - d);
        let (s2, s3) = (s * s, s * s * s);
        let z = (2.0 * s3 - 3.0 * s2 + 1.0) * -half
            + (s3 - 2.0 * s2 + s) * m
            + (3.0 * s2 - 2.0 * s3) * half
            + (s3 - s2) * m;
        // up and down fast, so the sole is never just above ground that runs by at another speed
        let arc = (PI * s.powf(0.85)).sin().max(0.0).powf(1.25);
        let hang = (PI * (s / 0.75).min(1.0)).sin().powi(2);
        (z, self.lift * arc, heel, 0.7 * self.roll * hang)
    }
}

struct Pose {
    root: DVec3,
    /// A turn vector for each bone; layers add up.
    turn: Vec<DVec3>,
    travel: Travel,
    /// Feet of played clips, before the travel.
    feet: Option<Vec<Foot>>,
    /// Turns of planted feet about the ball, from `pose`.
    heel: Vec<(usize, DVec3)>,
}

fn basis(along: DVec3, n: DVec3) -> DMat3 {
    let x = along.normalize();
    let z = (n - x * n.dot(x)).normalize();
    DMat3::from_cols(x, z.cross(x), z)
}

/// World turns of the upper and lower leg bone, so the ankle ends at `to`. None: out of reach.
pub(crate) fn bend_leg(hip: DVec3, to: DVec3, v1: DVec3, v2: DVec3, n: DVec3) -> Option<(DQuat, DQuat)> {
    let (l1, l2) = (v1.length(), v2.length());
    let way = to - hip;
    let d = way.length();
    if d > (l1 + l2) * 0.9995 || d < (l1 - l2).abs() * 1.0005 + 1e-9 {
        return None;
    }
    let dir = way / d;
    let n = (n - dir * n.dot(dir)).try_normalize()?;
    let a = (l1 * l1 - l2 * l2 + d * d) / (2.0 * d);
    let h = (l1 * l1 - a * a).max(0.0).sqrt();
    let knee = dir * a + dir.cross(n) * h;
    let n0 = v1.cross(v2);
    let turn = |now: DVec3, rest: DVec3| {
        DQuat::from_mat3(&(basis(now, n) * basis(rest, n0).transpose())).normalize()
    };
    Some((turn(knee, v1), turn(way - knee, v2)))
}

/// Everything a clip needs that does not change over time.
struct Plan<'a> {
    rig: &'a Rig,
    layers: &'a [Layer],
    groups: Vec<Vec<usize>>,
    gait: Option<Gait>,
    /// Feet stay on the ground.
    planted: bool,
    trunk: Vec<usize>,
    /// Chains on the trunk that are not legs: tail, neck.
    loose: Vec<Vec<usize>>,
    arms: Vec<usize>,
    drop: f64,
    spans: Vec<Span>,
    headings: Vec<Option<Heading>>,
    /// For each layer that is a `hold`.
    holds: Vec<Option<Hold>>,
    steps: Option<(usize, Steps)>,
    once: bool,
}

fn side_of(rig: &Rig, b: usize) -> f64 {
    let x = rig.bones[b].head.x + rig.bones[b].tail.x;
    if x < -1e-9 {
        -1.0
    } else {
        1.0
    }
}

impl Plan<'_> {
    fn pose(&self, f: f64) -> Result<Pose, String> {
        let rig = self.rig;
        let mut p = Pose {
            root: DVec3::new(0.0, -self.drop, 0.0),
            turn: vec![DVec3::ZERO; rig.bones.len()],
            travel: Travel::default(),
            feet: None,
            heel: Vec::new(),
        };
        let whole = f;
        for (n_layer, (l, group)) in self.layers.iter().zip(&self.groups).enumerate() {
            let m = &l.motion;
            let span = &self.spans[n_layer];
            let on = span.strength(whole, m.extra.ease);
            let w = l.weight * on;
            if m.values.get("over").copied().flatten().unwrap_or(0.0) > 0.0 {
                let keep = 1.0 - on * m.get("over").min(1.0);
                for &b in group {
                    p.turn[b] *= keep;
                }
            }
            let f = whole * m.get("times");
            let n = group.len().max(1) as f64;
            match m.kind {
                "swim" => self.swim(&mut p, m, w, group, f)?,
                "flap" => {
                    // each side is a chain of its own
                    let mut at = [0usize; 2];
                    for &b in group {
                        let side = side_of(rig, b);
                        let k = &mut at[(side < 0.0) as usize];
                        let g = f - m.get("lag") * *k as f64;
                        let share = if *k == 0 { 1.0 } else { 0.35 };
                        let rest = if *k == 0 { m.get("rest") } else { 0.0 };
                        *k += 1;
                        p.turn[b].z += w * side * (rest + share * m.get("swing") * (TAU * g).sin());
                        p.turn[b].x += w * share * m.get("twist") * (TAU * g).cos();
                    }
                    p.root.y -= w * m.get("bob") * (TAU * f).sin();
                }
                "sway" => {
                    for (k, &b) in group.iter().enumerate() {
                        let g = f - m.get("shift") - m.get("lag") * k as f64;
                        let v = rig.bones[b].tail - rig.bones[b].head;
                        let dir = if v.z < 0.0 { 1.0 } else { -1.0 };
                        p.turn[b].y += w * m.get("side") / n * (TAU * g).sin() * -dir;
                        p.turn[b].x += w * m.get("up") / n * (TAU * g).sin() * dir;
                    }
                }
                "look" => {
                    let w = if m.get("hold") > 0.0 { w } else { l.weight };
                    let e = if m.get("hold") > 0.0 {
                        1.0
                    } else {
                        let f = (span.clock(whole) * m.get("times")).rem_euclid(1.0);
                        smooth((f - 0.1) / 0.25) - smooth((f - 0.65) / 0.25)
                    };
                    for &b in group {
                        p.turn[b].y += w * m.get("left") / n * e;
                        p.turn[b].x -= w * m.get("up") / n * e;
                        p.turn[b].z += w * m.get("roll") / n * e;
                    }
                }
                "bend" => {
                    let u = (span.clock(whole) * m.get("times")).rem_euclid(1.0);
                    let lag = m.get("lag").clamp(0.0, 0.9);
                    for (k, &b) in group.iter().enumerate() {
                        let s = if group.len() > 1 { k as f64 / (n - 1.0) } else { 0.0 };
                        let e = (PI * ((u - lag * s) / (1.0 - lag)).clamp(0.0, 1.0)).sin().powi(2);
                        let back = if rig.bones[b].tail.z < rig.bones[b].head.z { 1.0 } else { -1.0 };
                        p.turn[b].y -= l.weight * back * m.get("left") / n * e;
                        p.turn[b].x += l.weight * back * m.get("up") / n * e;
                    }
                }
                "turn" | "start" => {
                    let u = span.clock(whole);
                    if let Some(h) = &self.headings[n_layer] {
                        let t = h.apply(rig, m, l.weight, u, &mut p.turn);
                        p.travel.turn += t.turn;
                        p.travel.to += t.to;
                    }
                }
                "play" => {
                    let Some(c) = &m.extra.clip else { continue };
                    let f = self.played(n_layer, whole);
                    let (local, root) = c.sample(f);
                    let t = c.travel_at(f);
                    let back = t.rotation().inverse();
                    for (b, q) in local.iter().enumerate() {
                        if m.extra.only.is_some() && !group.contains(&b) {
                            continue;
                        }
                        let q = if b == 0 { back * *q } else { *q };
                        p.turn[b] += (if q.w < 0.0 { -q } else { q }).to_scaled_axis() * w;
                    }
                    if m.extra.only.is_none() {
                        p.root += back * (root - t.to) * w;
                        p.travel.turn += t.turn * w;
                        p.travel.to += t.to * w;
                    }
                }
                "pose" => {
                    let v = DVec3::new(-m.get("up"), m.get("left"), m.get("roll")) * w;
                    // a chain shares the turn; both sides of a pair each get all of it
                    let chains = group.iter().filter(|b| !group.contains(&rig.bones[**b].parent.unwrap_or(0))).count();
                    let share = chains.max(1) as f64 / n;
                    for &b in group {
                        if self.planted && rig.legs.iter().any(|l| l.foot == Some(b)) {
                            p.heel.push((b, v));
                        } else {
                            p.turn[b] += v * share;
                        }
                    }
                    p.root += DVec3::new(m.get("x"), m.get("y"), m.get("z")) * w;
                }
                "drive" if m.key().is_none() => {
                    let c = |k: &str| w * m.extra.curve(k, whole);
                    for &b in group {
                        p.turn[b] += DVec3::new(-c("up"), c("left"), c("roll")) / n;
                    }
                    p.root += DVec3::new(c("x"), c("y"), c("z"));
                }
                "idle" => {
                    let high = if rig.legs.is_empty() { 0.0 } else { leg_length(rig) };
                    let breath = (1.0 - (TAU * f).cos()) / 2.0;
                    p.root.y -= w * m.or("bob", 0.012 * high) * (1.0 - breath);
                    for &b in &self.trunk {
                        p.turn[b].x -= w * 0.8 * DEG * breath / self.trunk.len() as f64;
                    }
                    for c in &self.loose {
                        for (k, &b) in c.iter().enumerate() {
                            let g = f - 0.08 * k as f64;
                            p.turn[b].y += w * m.get("sway") / c.len() as f64 * (TAU * g).sin();
                        }
                    }
                }
                _ => {}
            }
        }
        p.feet = played_feet(rig, self.layers, |n| {
            let m = &self.layers[n].motion;
            (self.played(n, whole), self.layers[n].weight * self.spans[n].strength(whole, m.extra.ease))
        });
        if let Some(g) = &self.gait {
            self.carry(&mut p, g, f * g.times);
        }
        Ok(p)
    }

    /// Which moment of its clip a `play` layer shows.
    fn played(&self, n: usize, f: f64) -> f64 {
        let m = &self.layers[n].motion;
        if m.extra.clip.as_ref().is_some_and(|c| c.once) {
            return self.spans[n].clock(f);
        }
        let x = f * m.get("times");
        // the very end of the clip is the end of the last cycle
        if x > 0.0 && x.fract() == 0.0 { 1.0 } else { x.fract() }
    }

    /// The body above walking legs.
    fn carry(&self, p: &mut Pose, g: &Gait, f: f64) {
        let mid = f - g.duty / 2.0;
        let hop = if g.pitch != 0.0 { 1.0 } else { 2.0 };
        p.root.y += g.bounce * g.rise * (TAU * hop * mid).cos();
        // the rear feet push the nose up, the front feet let it down again
        p.turn[0].x -= g.pitch * (TAU * mid).cos();
        let n = self.trunk.len().max(1) as f64;
        p.turn[0].y += g.sway * 0.5 * (TAU * mid).cos();
        for &b in &self.trunk {
            p.turn[b].y -= g.sway / n * (TAU * mid).cos();
        }
        p.turn[0].z += g.sway * 0.35 * (TAU * mid).cos();
        for c in &self.loose {
            let n = c.len() as f64;
            for (k, &b) in c.iter().enumerate() {
                let g2 = mid - 0.07 * (k + 1) as f64;
                let back = self.rig.bones[c[0]].tail.z < self.rig.bones[c[0]].head.z;
                if back {
                    p.turn[b].y += 1.6 * g.sway / n * (TAU * g2).cos();
                    p.turn[b].x += 0.7 * g.sway / n * (TAU * hop * g2).sin();
                } else {
                    // the head stays level while the body turns and rocks
                    p.turn[b].y += 0.5 * g.sway / n * (TAU * mid).cos();
                    p.turn[b].x += (0.6 * g.sway * (TAU * hop * g2).cos()
                        + 0.8 * g.pitch * (TAU * mid).cos())
                        / n;
                }
            }
        }
        for &b in &self.arms {
            // forward with the leg of the other side
            let side = side_of(self.rig, b);
            p.turn[b].x += side * g.swing * (TAU * f).cos();
        }
    }

    fn swim(&self, p: &mut Pose, m: &Motion, w: f64, group: &[usize], f: f64) -> Result<(), String> {
        let rig = self.rig;
        let name = m.target.as_deref().unwrap_or_default();
        let bone = |b: usize| &rig.bones[b];
        let mut far = vec![0.0];
        for &b in group {
            far.push(far[far.len() - 1] + bone(b).tail.distance(bone(b).head));
        }
        let long = far[group.len()];
        let along = bone(group[group.len() - 1]).tail - bone(group[0]).head;
        if group.len() < 3 || along.z > -0.8 * long {
            return Err(format!(
                "swim: '{name}' should be a chain of 3 or more bones from the nose back to the tail (toward -z)"
            ));
        }
        let up = m.get("up") > 0.0;
        let swing = m.or("swing", 0.1 * long) * w;
        let waves = m.get("waves");
        // the head moves a little, the shoulders least, the tail most
        let size = |s: f64| swing * (0.25 - 0.936 * s + 1.686 * s * s);
        let off = |s: f64, f: f64| size(s) * (TAU * (f - waves * s)).sin();
        if up {
            p.root.y += off(0.0, f);
        } else {
            p.root.x += off(0.0, f);
        }
        let mut before = 0.0;
        for (i, &b) in group.iter().enumerate() {
            let (s0, s1) = (far[i] / long, far[i + 1] / long);
            let slope = (off(s1, f) - off(s0, f)) / (far[i + 1] - far[i]);
            let world = slope.clamp(-0.95, 0.95).asin() * if up { 1.0 } else { -1.0 };
            let axis = if up { DVec3::X } else { DVec3::Y };
            p.turn[b] += axis * (world - before);
            before = world;
        }
        // fins trail behind the part of the body they sit on
        let side = if up { DVec3::Y } else { DVec3::X };
        let mut deep = vec![None; rig.bones.len()];
        for (b, bn) in rig.bones.iter().enumerate() {
            if let Some(i) = group.iter().position(|g| *g == b) {
                deep[b] = Some((i, 0));
            } else if let Some((i, k)) = bn.parent.and_then(|q| deep[q]) {
                deep[b] = Some((i, k + 1));
                let d = (bn.tail - bn.head).normalize_or_zero();
                let n = d.cross(side);
                let s = far[i + 1] / long;
                let speed = (TAU * (f - waves * s - 0.05 * (k + 1) as f64)).cos();
                let much = size(s) / size(1.0);
                p.turn[b] -= n * m.get("follow") * w * speed * much * if k == 0 { 1.0 } else { 0.6 };
            }
        }
        Ok(())
    }

    /// Local turns of all bones and the place of the root. Err: the leg that can't reach.
    fn solve(&self, f: f64) -> Result<Result<(DVec3, Vec<DQuat>, Travel), usize>, String> {
        let rig = self.rig;
        let p = self.pose(f)?;
        let mut local: Vec<DQuat> = p.turn.iter().map(|v| DQuat::from_scaled_axis(*v)).collect();
        let moved = p.travel != Travel::default();
        let gone = p.travel.rotation();
        let head = rig.bones[0].head;
        let mut root = p.root;
        if moved {
            root = p.travel.to + gone * p.root;
            local[0] = gone * local[0];
        }
        let mut feet = Vec::new();
        if self.planted {
            for (i, l) in rig.legs.iter().enumerate() {
                let own: DVec3 = p.heel.iter().filter(|h| Some(h.0) == l.foot).map(|h| h.1).sum();
                let (z, y, heel, hang) = self.gait.as_ref().map_or((0.0, 0.0, 0.0, 0.0), |g| g.foot(i, f));
                // without toes to stay flat, the foot itself does
                let pitch = if l.toes.is_some() { heel } else { hang };
                let foot = DQuat::from_scaled_axis(own) * DQuat::from_rotation_x(pitch);
                let to = l.contact + DVec3::new(0.0, y, z) + foot * (l.ankle - l.contact);
                // which way the sole faces when it is flat on the ground
                let mut level = DQuat::IDENTITY;
                let (mut to, mut foot, mut toes) = (to, foot, DQuat::from_rotation_x(hang));
                if let Some(feet) = &p.feet {
                    (to, foot, toes) = feet[i];
                }
                if let Some((n, s)) = &self.steps {
                    let (q, place) = s.foot(i, self.spans[*n].clock(f), l.contact);
                    // what the foot does besides stepping comes on top
                    let own = to - l.ankle;
                    (to, foot, level) = (place + q * (l.ankle - l.contact + own), q * foot, q);
                } else if moved {
                    (to, foot, level) = (head + p.travel.to + gone * (to - head), gone * foot, gone);
                }
                feet.push((to, foot, level, toes));
            }
        }
        let held = |i: usize| self.holding(f).any(|(h, _, w)| h.leg == Some(i) && w > 0.0);
        if self.holding(f).next().is_some() {
            let (turn, at) = world(rig, &local, root);
            let start = |h: &Hold| match h.leg.and_then(|i| feet.get(i)) {
                Some(foot) => foot.0,
                None => {
                    let b = h.chain[h.chain.len() - 1];
                    at[b] + turn[b] * (rig.bones[b].tail - rig.bones[b].head)
                }
            };
            let mut all: Vec<Tie> = ties(self.holding(f), f, &at, start).into_iter().map(|t| t.1).collect();
            // feet that stay on the ground must still reach it
            for (i, (foot, l)) in feet.iter().zip(&rig.legs).enumerate() {
                if !held(i) {
                    let long = l.long(rig);
                    let far = at[l.upper].distance(foot.0);
                    all.push(Tie { from: at[l.upper], to: foot.0, most: far.clamp(0.985 * long, 0.999 * long) });
                }
            }
            root += give(&all);
        }
        if self.planted {
            let (turn, at) = world(rig, &local, root);
            for (i, l) in rig.legs.iter().enumerate() {
                let (to, foot, level, toes) = feet[i];
                let base = turn[rig.bones[l.upper].parent.unwrap_or(0)];
                let v1 = rig.bones[l.upper].tail - rig.bones[l.upper].head;
                let v2 = rig.bones[l.lower].tail - rig.bones[l.lower].head;
                let solve = if held(i) { bend_near } else { bend_leg };
                let Some((q1, q2)) = solve(at[l.upper], to, v1, v2, base * v1.cross(v2)) else {
                    return Ok(Err(i));
                };
                local[l.upper] = base.inverse() * q1;
                local[l.lower] = q1.inverse() * q2;
                if let Some(b) = l.foot {
                    local[b] = q2.inverse() * foot;
                }
                if let Some(b) = l.toes {
                    local[b] = if p.feet.is_some() { toes } else { foot.inverse() * level * toes };
                }
            }
        }
        for (n, l) in self.layers.iter().enumerate() {
            if matches!(l.motion.kind, "reach" | "aim") {
                let w = l.weight * self.spans[n].strength(f, l.motion.extra.ease);
                chase(rig, &l.motion, &self.groups[n], w, &mut local, root);
            }
            if let Some(h) = &self.holds[n] {
                h.apply(rig, &l.motion, f, self.grasp(n, f), &mut local, root);
            }
        }
        for b in &rig.bends {
            local[b.joint] = DQuat::IDENTITY.slerp(local[b.child], 0.5);
        }
        for q in &mut local {
            *q = q.normalize();
            if q.w < 0.0 {
                *q = -*q;
            }
        }
        Ok(Ok((root, local, p.travel)))
    }
}

/// Works out one looping clip.
pub fn bake(rig: &Rig, seconds: f64, layers: &[Layer]) -> Result<Baked, String> {
    bake_clip(rig, seconds, layers, false)
}

/// Works out one clip; `once` lets it end on another heading or in another pose.
pub fn bake_clip(rig: &Rig, seconds: f64, layers: &[Layer], once: bool) -> Result<Baked, String> {
    if !(0.05..=600.0).contains(&seconds) {
        return Err("a clip should last from 0.05 to 600 seconds".into());
    }
    let mut groups = Vec::new();
    let mut holds = Vec::new();
    let mut gaits = Vec::new();
    let mut arms = Vec::new();
    let (mut spans, mut headings, mut steps) = (Vec::new(), Vec::new(), None);
    for l in layers {
        let m = &l.motion;
        let group = match (m.kind, &m.target, &m.extra.only) {
            ("play", _, Some(t)) => rig.find(t)?,
            ("play", ..) => (0..rig.bones.len()).collect(),
            (_, Some(t), _) if m.key().is_none() => rig.find(t)?,
            _ => Vec::new(),
        };
        spans.push(Span::new(m, seconds, once)?.keyed(layers, l, seconds, once)?);
        let turns = matches!(m.kind, "turn" | "start");
        let goes = m.extra.clip.as_ref().filter(|c| c.once);
        if !once && (turns || goes.is_some()) {
            return Err(match goes {
                Some(_) => "a clip made with 'once' can only be played in another 'once' clip".into(),
                None => format!("{} ends on a new heading, so the clip can't loop; write once after its length, such as clip name 1s once = ..", m.kind),
            });
        }
        headings.push(if turns { Some(Heading::new(rig, m, &group)?) } else { None });
        if turns && !rig.legs.is_empty() && steps.is_none() {
            steps = Some((spans.len() - 1, Steps::new(rig, m, l.weight, &group, leg_length(rig))));
        }
        if !once && m.kind == "drive" {
            for (name, v) in &m.extra.curves {
                if (v[0] - v[v.len() - 1]).abs() > 1e-4 {
                    return Err(format!("drive: '{name}' ends at another value than it starts, so the clip can't loop; write once after its length"));
                }
            }
        }
        if m.kind == "pose" && group != [0] && ["x", "y", "z"].iter().any(|k| m.get(k) != 0.0) {
            return Err("pose: only pose(root, ..) takes x, y and z; other bones turn".into());
        }
        if m.kind == "drive" && group != [0] && m.extra.curves.iter().any(|c| matches!(c.0.as_str(), "x" | "y" | "z")) {
            return Err("drive: only drive(root, ..) takes x, y and z; other bones turn".into());
        }
        groups.push(if matches!(m.kind, "reach" | "aim" | "hold") { chain_of(rig, m, &group)? } else { group });
        let held = groups.last().filter(|_| m.kind == "hold");
        holds.push(held.map(|g| Hold::new(rig, m, g)).transpose()?);
        if !once && m.kind == "hold" && !m.extra.closes() && m.values["start"].is_none() && m.values["stop"].is_none() {
            return Err("hold: the place ends somewhere else than it starts, so the clip can't loop; write once after its length".into());
        }
        if m.is_gait() {
            if rig.legs.is_empty() {
                return Err(format!("{} needs legs; add a line such as both leg hind = [..] [..] [..]", m.kind));
            }
            if l.weight < 0.0 {
                return Err(format!("{}: its share can't be negative", m.kind));
            }
            gaits.push((l.weight, Gait::new(rig, m)));
            if let Some(a) = &m.arms {
                let g = rig.find(a)?;
                // the first bone of each side swings
                arms.extend(g.iter().filter(|b| !g.contains(&rig.bones[**b].parent.unwrap_or(0))));
            }
        }
    }
    let gait = Gait::mix(&gaits)?;
    if gait.is_some() && steps.is_some() {
        return Err("a walk and a turn can't be in one clip; turn the creature in the game while it walks".into());
    }
    let standing = |l: &Layer| l.motion.extra.only.is_none() && l.motion.extra.clip.as_ref().is_some_and(|c| c.stands);
    if gait.is_some() && layers.iter().any(standing) {
        return Err("mix walks as walk() + trot(), or play two clips, not one of each".into());
    }
    let planted = gait.is_some() || steps.is_some() || (!rig.legs.is_empty() && layers.iter().any(standing)) || (!rig.legs.is_empty() && layers.iter().any(|l| l.motion.stands()));
    let posed = layers.iter().any(|l| l.motion.kind == "pose");
    if planted {
        for (l, g) in layers.iter().zip(&groups).filter(|x| x.0.motion.kind == "pose") {
            if rig.legs.iter().any(|leg| g.contains(&leg.upper) || g.contains(&leg.lower)) {
                return Err(format!(
                    "pose: the feet are planted, so the legs follow the body; move root or a foot bone instead of '{}'",
                    l.motion.target.as_deref().unwrap_or_default()
                ));
            }
        }
    }

    let mut trunk = Vec::new();
    for l in &rig.legs {
        let mut b = rig.bones[l.upper].parent;
        while let Some(i) = b.filter(|i| *i != 0) {
            if !trunk.contains(&i) {
                trunk.push(i);
            }
            b = rig.bones[i].parent;
        }
    }
    trunk.sort_unstable();
    let leggy: Vec<usize> = rig.legs.iter().flat_map(|l| l.bones()).collect();
    let mut loose: Vec<Vec<usize>> = Vec::new();
    for (i, b) in rig.bones.iter().enumerate().skip(1) {
        let q = b.parent.unwrap_or(0);
        if trunk.contains(&i) || leggy.contains(&i) || b.head == b.tail || arms.contains(&i) {
            continue;
        }
        if let Some(c) = loose.iter_mut().find(|c| c.last() == Some(&q)) {
            c.push(i);
        } else if (trunk.contains(&q) || q == 0) && (b.head.x + b.tail.x).abs() < 1e-6 {
            loose.push(vec![i]);
        }
    }
    let mut plan = Plan {
        rig,
        layers,
        groups,
        gait,
        planted,
        trunk,
        loose,
        arms,
        drop: 0.0,
        spans,
        headings,
        holds,
        steps,
        once,
    };

    // enough keys that the straight line between two of them stays close to the curve
    let turns = layers.iter().map(|l| l.motion.get("times")).fold(1.0, f64::max);
    let played = layers.iter().filter_map(|l| Some((l.motion.extra.clip.as_ref()?.times.len() - 1) as f64 * l.motion.get("times")));
    let turns = played.map(|n| n / 32.0).fold(turns, f64::max);
    let rate = if once || plan.holds.iter().any(Option::is_some) { 60.0 } else { 30.0 };
    let count = ((seconds * rate).max(turns * 32.0).ceil() as usize).clamp(16, 6000);
    // sink the body just enough for all feet to reach
    let high = leg_length(rig);
    let late = std::cell::Cell::new(0.0);
    let fits = |plan: &Plan| -> Result<Option<usize>, String> {
        for k in 0..count + plan.once as usize {
            if let Err(leg) = plan.solve(k as f64 / count as f64)? {
                late.set(seconds * k as f64 / count as f64);
                return Ok(Some(leg));
            }
        }
        Ok(None)
    };
    if planted {
        let mut short = None;
        // a pose is meant as it is written; it is not lowered to make the legs reach
        for k in 0..=if posed { 2 } else { 30 } {
            plan.drop = high * 0.01 * k as f64;
            short = fits(&plan)?;
            if short.is_none() {
                break;
            }
        }
        if let Some(leg) = short {
            let name = &rig.legs[leg].pair;
            if posed {
                return Err(format!(
                    "leg '{name}' can't keep its foot on the floor at {:.2}s; move root with y and z so the hip is nearer to the foot, or further when it folds too much",
                    late.get()
                ));
            }
            let mut hint = "bend the knees more in the skeleton".to_string();
            if let Some(full) = plan.gait.as_ref().map(|g| g.stride) {
                plan.drop = high * 0.12;
                for k in (1..10).rev() {
                    let stride = full * k as f64 / 10.0;
                    plan.gait.as_mut().unwrap().stride = stride;
                    if fits(&plan)?.is_none() {
                        hint = format!("use a stride of about {:.0}cm or less, or longer legs", stride * 100.0);
                        break;
                    }
                }
            }
            return Err(format!("leg '{name}' can't reach the ground all the way through the step; {hint}"));
        }
    }

    let mut out = Baked {
        seconds,
        times: (0..=count).map(|k| seconds * k as f64 / count as f64).collect(),
        rotations: vec![Vec::with_capacity(count + 1); rig.bones.len()],
        root: Vec::with_capacity(count + 1),
        keys: Vec::new(),
        speed: 0.0,
        stands: false,
        once,
        travel: Vec::new(),
        contacts: Vec::new(),
    };
    (out.stands, out.speed) = plan.ground(seconds);
    for k in 0..count + once as usize {

        let (root, local, travel) = plan
            .solve(k as f64 / count as f64)?
            .map_err(|_| "a leg can't reach the ground".to_string())?;
        out.root.push(root);
        out.travel.push(travel);
        for (list, q) in out.rotations.iter_mut().zip(local) {
            list.push(q);
        }
    }
    if once {
        // a turn past the half circle keeps its sign from key to key
        for list in &mut out.rotations {
            for k in 1..list.len() {
                if list[k].dot(list[k - 1]) < 0.0 {
                    list[k] = -list[k];
                }
            }
        }
    } else {
        out.root.push(out.root[0]);
        for list in &mut out.rotations {
            list.push(list[0]);
        }
    }
    if out.travel.iter().all(|t| *t == Travel::default()) {
        out.travel.clear();
    }
    plan.grips(&mut out)?;
    for (n, l) in layers.iter().enumerate() {
        // the shape keys of a played clip come along
        let Some(c) = l.motion.extra.clip.as_ref().filter(|_| l.motion.extra.only.is_none()) else { continue };
        for (name, v) in &c.keys {
            let at = |k: usize| {
                let f = k as f64 / count as f64;
                let x = plan.played(n, f) * (v.len() - 1) as f64;
                let i = (x as usize).min(v.len() - 2);
                l.weight * plan.spans[n].strength(f, l.motion.extra.ease) * (v[i] + (v[i + 1] - v[i]) * (x - i as f64))
            };
            out.add_key(name, (0..=count).map(at).collect());
        }
    }
    for (n, l) in layers.iter().enumerate() {
        let Some(name) = l.motion.key() else { continue };
        let m = &l.motion;
        let value = |k: usize| {
            let on = plan.spans[n].strength(k as f64 / count as f64, m.extra.ease);
            if m.kind == "drive" {
                return l.weight * on * m.extra.curve("amount", k as f64 / count as f64);
            }
            let f = (k % count) as f64 / count as f64 * m.get("times");
            let e = (1.0 - (TAU * f).cos()) / 2.0;
            l.weight * on * (m.get("from") + (m.get("to") - m.get("from")) * e)
        };
        let v: Vec<f64> = (0..=count).map(value).collect();
        out.add_key(name, v);
    }
    Ok(out)
}

impl Baked {
    fn add_key(&mut self, name: &str, v: Vec<f64>) {
        match self.keys.iter_mut().find(|x| x.0 == name) {
            Some(x) => x.1.iter_mut().zip(v).for_each(|(a, b)| *a += b),
            None => self.keys.push((name.into(), v)),
        }
    }

    /// A clip that plays once: how far the creature has moved and turned left at its end. Give the
    /// creature this move and turn, then play the next clip.
    pub fn end(&self, rig: &Rig) -> Option<(DVec3, f64)> {
        let t = self.travel.last().copied().unwrap_or_default();
        let head = rig.bones[0].head;
        self.once.then(|| (head + t.to - t.rotation() * head, t.turn))
    }
}

impl Plan<'_> {
    /// How firmly a `hold` layer holds, 0 to 1.
    fn grasp(&self, n: usize, f: f64) -> f64 {
        let l = &self.layers[n];
        (l.weight * self.spans[n].strength(f, l.motion.extra.ease)).clamp(0.0, 1.0)
    }
    fn holding(&self, f: f64) -> impl Iterator<Item = (&Hold, &Motion, f64)> {
        let one = move |(n, h): (usize, &Option<Hold>)| Some((h.as_ref()?, n)).map(|(h, n)| (n, h.chain[0], self.grasp(n, f)));
        self.holds.iter().enumerate().filter_map(one).filter(|x| x.2 > 0.0).map(|(n, _, w)| (self.holds[n].as_ref().unwrap(), &self.layers[n].motion, w))
    }

    /// Checks that every hold got to its place, and writes down where it was between the keys.
    fn grips(&self, out: &mut Baked) -> Result<(), String> {
        let count = out.times.len() - 1;
        let seconds = out.seconds;
        // a hold counts until a later one of the same limb starts to take over
        let firm = |n: usize, h: &Hold, f: f64| {
            self.grasp(n, f) >= 1.0
                && (n + 1..self.holds.len())
                    .all(|k| self.holds[k].as_ref().is_none_or(|o| o.chain[0] != h.chain[0]) || self.grasp(k, f) <= 0.0)
        };
        // with one foot on something else, the feet left on the floor are looked at the same way
        let plain = |l: &Layer| !matches!(l.motion.kind, "play" | "reach");
        let still = self.planted && self.gait.is_none() && self.steps.is_none() && self.layers.iter().all(plain);
        let on = |leg: usize| self.holds.iter().flatten().any(|h| h.leg == Some(leg));
        if still && (0..self.rig.legs.len()).any(on) {
            for (i, l) in self.rig.legs.iter().enumerate() {
                let Some(b) = l.foot.filter(|_| !on(i)) else { continue };
                if self.layers.iter().zip(&self.groups).any(|(l, g)| l.motion.kind == "pose" && g.contains(&b)) {
                    continue;
                }
                out.contacts.push(Contact {
                    joint: self.rig.bones[b].name.clone(),
                    grip: l.contact,
                    times: (0..count).map(|k| seconds * (k as f64 + 0.5) / count as f64).collect(),
                    path: vec![(l.contact, DQuat::IDENTITY)],
                });
            }
        }
        for (n, h) in self.holds.iter().enumerate() {
            let Some(h) = h else { continue };
            let m = &self.layers[n].motion;
            let name = m.target.as_deref().unwrap_or_default();
            for k in 0..=count {
                let f = k as f64 / count as f64;
                if !firm(n, h, f) {
                    continue;
                }
                let local: Vec<DQuat> = out.rotations.iter().map(|r| r[k]).collect();
                let miss = h.miss(self.rig, m, f, &local, out.root[k]);
                if miss > 1e-4 {
                    return Err(format!(
                        "hold: '{name}' misses its place by {:.1}cm at {:.2}s; bring the body nearer with pose(root, ..), or move what it holds",
                        miss * 100.0,
                        seconds * f
                    ));
                }
            }
            let mut run: Vec<f64> = Vec::new();
            for k in 0..=count {
                let f = (k as f64 + 0.5) / count as f64;
                let half = 0.5 / count as f64;
                // both keys around this moment hold on
                if k < count && firm(n, h, f - half) && firm(n, h, f) && firm(n, h, f + half) {
                    run.push(f);
                } else if !run.is_empty() {
                    let (joint, grip) = h.contact(self.rig);
                    let mut path: Vec<_> = run.iter().map(|f| h.place(m, *f)).collect();
                    if path.iter().all(|p| p.0.distance(path[0].0) < 1e-9 && p.1.dot(path[0].1).abs() > 1.0 - 1e-12) {
                        path.truncate(1);
                    }
                    out.contacts.push(Contact { joint, grip, times: run.drain(..).map(|f| f * seconds).collect(), path });
                }
            }
        }
        Ok(())
    }

    /// Whether feet hold on to the ground all through, and how fast that goes by.
    fn ground(&self, seconds: f64) -> (bool, f64) {
        if self.rig.legs.is_empty() || !self.planted {
            return (false, 0.0);
        }
        if let Some(g) = &self.gait {
            return (true, g.stride * g.times / seconds);
        }
        let mut speed = None;
        for (l, span) in self.layers.iter().zip(&self.spans) {
            let Some(c) = l.motion.extra.clip.as_ref().filter(|c| c.stands && l.motion.extra.only.is_none()) else { continue };
            let goes = c.speed * c.seconds * l.motion.get("times") / seconds;
            let whole = (0..=20).all(|k| span.strength(k as f64 / 20.0, l.motion.extra.ease) == 1.0);
            // two clips, or one that fades, hold the ground only when both stand still
            if speed.is_some_and(|s| s != goes) || !whole && goes != 0.0 {
                return (false, 0.0);
            }
            speed = Some(goes);
        }
        let reaches = self.layers.iter().any(|l| matches!(l.motion.kind, "reach" | "hold") && self.rig.legs.iter().any(|g| Some(&g.upper) == self.groups_first(l)));
        (!reaches || speed.is_none_or(|s| s == 0.0), speed.unwrap_or(0.0))
    }
    fn groups_first(&self, l: &Layer) -> Option<&usize> {
        let n = self.layers.iter().position(|x| std::ptr::eq(x, l))?;
        self.groups[n].first()
    }
}
