//! Joints and clips. Every moving part has one number (an angle or a distance, 0 = as drawn).
//! Clips set some of them, `drive`, `pin` and `ram` work out the rest in closed form, and the
//! result is written as ordinary keyframes, dense enough to stay within [`TOL`] of the exact pose.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use glam::{DMat3, DQuat, DVec3, EulerRot};
use serde_json::{json, Value};

use super::{dim_name, neat, num_text, Env, Piece, Res, Run, Val, ANGLE, IDENTITY, LENGTH, PLAIN};
use super::route::Ride;
use crate::parse::{
    motion::{Axis, Goal, Joint, Key, Line, Track},
    Dim, Expr, Kind,
};

#[path = "motion_kit.rs"]
mod kit;
pub use kit::{Joined, Kit, Rig};
#[path = "motion_track.rs"]
mod track;
#[path = "motion_bind.rs"]
mod bind;

/// How far a pin may drift from the exact solution between keyframes, in meters.
const TOL: f64 = 1e-4;
/// A `hold` jumps within this many seconds.
const JUMP: f64 = 1e-3;
const MAX_KEYS: usize = 20_000;

type Rigid = (DQuat, DVec3);
fn put(g: Rigid, p: DVec3) -> DVec3 {
    g.0 * p + g.1
}

struct Body {
    name: String,
    parent: Option<usize>,
    pivot: DVec3,
    kind: &'static str,
    ride: Option<Ride>,
    axis: DVec3,
    range: Option<(f64, f64)>,
    lever: f64,
    /// Size of one meter of its own file here, and the turn of that file (for ball angles).
    unit: f64,
    spin: DMat3,
    scope: usize,
}
impl Body {
    fn dim(&self) -> Dim {
        if self.far() {
            LENGTH
        } else {
            ANGLE
        }
    }
    /// Its number is a distance.
    fn far(&self) -> bool {
        matches!(self.kind, "slide" | "track" | "ride")
    }
    fn turns(&self) -> bool {
        matches!(self.kind, "hinge" | "spin")
    }
}

/// The names one file's lines use: the script's own (0), or those of a file taken in.
#[derive(Default)]
struct Scope {
    home: usize,
    names: Vec<(String, usize)>,
    /// Where it was taken in, and from what file.
    line: usize,
    label: String,
}

enum Rule {
    /// Part, formula, the parts it names, and whose names those are.
    Drive(usize, Expr, Vec<(String, usize)>, usize),
    /// The track, its first link (the others follow), and the path.
    Track(usize, usize, track::Route),
    Pin(usize, usize, DVec3),
    Ram(usize, usize),
}
#[derive(Clone, Copy)]
enum Step {
    Place(usize),
    Solve(usize),
}
enum Course<'a> {
    Keys(Vec<(f64, [f64; 3], &'static str)>),
    Formula(&'a Expr, usize),
}

#[derive(Clone)]
struct Pose {
    value: Vec<f64>,
    turn: Vec<DQuat>,
    shift: Vec<DVec3>,
    world: Vec<Rigid>,
}

type Tracks = Rc<Vec<(String, Track, usize)>>;
struct ClipLine {
    name: String,
    length: (usize, Expr),
    repeats: bool,
    /// Tracks, with whose names they use.
    parts: Vec<(usize, Tracks)>,
    line: usize,
    /// The file it came from.
    source: Option<usize>,
}

/// A part whose two ends stay on two others: each end's part and place.
struct Flex {
    part: usize,
    ends: [(usize, DVec3); 2],
    even: bool,
}

pub struct Motion {
    bodies: Vec<Body>,
    rules: Vec<(Rule, usize)>,
    owner: HashMap<usize, usize>,
    clips: Vec<ClipLine>,
    touch: Vec<Value>,
    pins: Vec<Value>,
    rams: Vec<Value>,
    sockets: Vec<(String, Value)>,
    flexes: Vec<Flex>,
    scopes: Vec<Scope>,
    copies: Vec<kit::Copy>,
}

fn arr(v: DVec3) -> Value {
    json!([neat(v.x), neat(v.y), neat(v.z)])
}

fn number(r: &mut Run, x: &Expr, want: Dim, what: &str) -> Res<f64> {
    match r.eval(x, &mut Vec::new())? {
        Val::Num(n, d) if d == want || (n == 0.0 && d == PLAIN) => Ok(n),
        Val::Num(_, d) => Err(format!(
            "line {}: {what} should be {}, not {}",
            x.line,
            dim_name(want),
            dim_name(d)
        )),
        _ => Err(format!("line {}: {what} should be {}", x.line, dim_name(want))),
    }
}
fn spot(r: &mut Run, p: &[Expr; 3]) -> Res<DVec3> {
    let mut v = [0.0; 3];
    for (v, x) in v.iter_mut().zip(p) {
        *v = number(r, x, LENGTH, "a point value")?;
    }
    Ok(v.into())
}
fn direction(r: &mut Run, a: &Axis) -> Res<DVec3> {
    match a {
        Axis::Between(p) => {
            let (a, b) = (spot(r, &p[0])?, spot(r, &p[1])?);
            (b - a).try_normalize().ok_or(format!("line {}: the two points of this axis are the same", p[0][0].line))
        }
        Axis::Unit(a) => Ok(DVec3::from(*a)),
        Axis::Any(e) => {
            let mut v = [0.0; 3];
            for (v, x) in v.iter_mut().zip(e.iter()) {
                *v = number(r, x, PLAIN, "an axis value")?;
            }
            DVec3::from(v)
                .try_normalize()
                .ok_or(format!("line {}: the axis [0, 0, 0] points nowhere", e[0].line))
        }
    }
}

fn names(x: &Expr, out: &mut Vec<String>) {
    match &x.kind {
        Kind::Name(n) => out.push(n.clone()),
        Kind::Call(_, v) => v.iter().for_each(|x| names(x, out)),
        Kind::Bin(_, a, b) => [a, b].iter().for_each(|x| names(x, out)),
        Kind::Neg(a) | Kind::Named(_, a) => names(a, out),
        Kind::If(a, b, c) | Kind::For(_, a, b, c) => [a, b, c].iter().for_each(|x| names(x, out)),
        Kind::Block(l, e) => {
            l.iter().for_each(|(_, x)| names(x, out));
            names(e, out);
        }
        Kind::Point(p) => p.iter().for_each(|x| names(x, out)),
        Kind::List(l) => l.iter().for_each(|x| names(x, out)),
        Kind::At(a, b) | Kind::Each(_, a, b) => [a, b].iter().for_each(|x| names(x, out)),
        Kind::Num(..) | Kind::Text(_) | Kind::Fill(_) => {}
    }
}

/// Angle from `a` to `b` seen along `n`, both flattened onto the plane across `n`.
fn turn_about(n: DVec3, a: DVec3, b: DVec3) -> f64 {
    let flat = |v: DVec3| v - n * v.dot(n);
    let (a, b) = (flat(a), flat(b));
    n.dot(a.cross(b)).atan2(a.dot(b))
}

fn eased(kind: &str, u: f64) -> f64 {
    match kind {
        "smooth" | "ease" => u * u * (3.0 - 2.0 * u),
        "in" => u * u,
        "out" => u * (2.0 - u),
        "over" => 1.0 + 2.70158 * (u - 1.0).powi(3) + 1.70158 * (u - 1.0).powi(2),
        "hold" => (u >= 1.0) as u8 as f64,
        _ => u,
    }
}

fn slerp(a: DQuat, b: DQuat, u: f64) -> DQuat {
    a.slerp(b, u).normalize()
}
fn angle_between(a: DQuat, b: DQuat) -> f64 {
    2.0 * (a.conjugate() * b).xyz().length().min(1.0).asin()
}

impl Motion {
    pub fn new(home: usize) -> Motion {
        Motion {
            bodies: Vec::new(),
            rules: Vec::new(),
            owner: HashMap::new(),
            clips: Vec::new(),
            touch: Vec::new(),
            pins: Vec::new(),
            rams: Vec::new(),
            sockets: Vec::new(),
            flexes: Vec::new(),
            scopes: vec![Scope { home, ..Scope::default() }],
            copies: Vec::new(),
        }
    }
    /// Runs `f` in the file the scope belongs to.
    fn at_home<T>(&self, r: &mut Run, scope: usize, f: impl FnOnce(&mut Run) -> Res<T>) -> Res<T> {
        let s = &self.scopes[scope];
        let back = std::mem::replace(&mut r.here, s.home);
        let v = f(r);
        r.here = back;
        v.map_err(|e| if scope == 0 { e } else { format!("line {}: in \"{}.rz\", {e}", s.line, s.label) })
    }
    pub fn body(&mut self) {
        self.push("body", None, DVec3::ZERO, 0.0);
    }
    fn push(&mut self, name: &str, parent: Option<usize>, pivot: DVec3, reach: f64) {
        self.scopes[0].names.push((name.into(), self.bodies.len()));
        self.bodies.push(Body {
            name: name.into(),
            parent,
            pivot,
            kind: "none",
            ride: None,
            axis: DVec3::X,
            range: None,
            lever: reach.max(0.1),
            unit: 1.0,
            spin: DMat3::IDENTITY,
            scope: 0,
        });
    }

    pub fn find(&self, name: &str, line: usize) -> Res<usize> {
        self.find_in(0, name, line)
    }
    fn find_in(&self, scope: usize, name: &str, line: usize) -> Res<usize> {
        let names = &self.scopes[scope].names;
        names.iter().find(|n| n.0 == name).map(|n| n.1).ok_or_else(|| {
            let known: Vec<&str> = names.iter().map(|n| n.0.as_str()).collect();
            format!("line {line}: there is no part '{name}' above this line (parts: {})", known.join(", "))
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn part(
        &mut self,
        r: &mut Run,
        name: &str,
        parent: Option<&str>,
        at: [f64; 3],
        pieces: &[Piece],
        joint: Option<(&Joint, Option<Ride>)>,
        line: usize,
    ) -> Res<()> {
        let pivot = DVec3::from(at);
        let mut reach: f64 = 0.0;
        for b in pieces.iter().map(Piece::bounds) {
            for k in 0..8 {
                let c = [0, 1, 2].map(|i| if k >> i & 1 == 1 { b.hi[i] } else { b.lo[i] });
                let d = (DVec3::from(c) - pivot).length();
                reach = reach.max(if d.is_finite() { d } else { 1.0 });
            }
        }
        let parent = parent.map(|p| self.find(p, line)).transpose()?;
        self.push(name, parent, pivot, reach);
        let Some((j, ride)) = joint else { return Ok(()) };
        let axis = j.axis.as_ref().map(|a| direction(r, a)).transpose()?;
        let dim = if j.kind == "slide" { LENGTH } else { ANGLE };
        let range = self.range(r, &j.range, dim, line)?;
        let b = self.bodies.last_mut().expect("just added");
        b.kind = j.kind;
        b.ride = ride;
        b.axis = axis.unwrap_or(DVec3::X);
        b.range = range;
        if let Some(w) = &j.within {
            let w = number(r, w, LENGTH, "within")?;
            let me = self.bodies.len() - 1;
            self.allow_parent(me, w, line)?;
        }
        Ok(())
    }

    fn range(&self, r: &mut Run, range: &Option<(Expr, Expr)>, dim: Dim, line: usize) -> Res<Option<(f64, f64)>> {
        let Some((lo, hi)) = range else { return Ok(None) };
        let (lo, hi) = (number(r, lo, dim, "the lower limit")?, number(r, hi, dim, "the upper limit")?);
        if lo > hi {
            return Err(format!("line {line}: the lower limit is above the upper one; swap them"));
        }
        Ok(Some((lo, hi)))
    }

    /// Lets a part overlap its parent around its own joint.
    fn allow_parent(&mut self, i: usize, within: f64, line: usize) -> Res<()> {
        let b = &self.bodies[i];
        let Some(p) = b.parent else {
            return Err(format!(
                "line {line}: 'within' lets '{0}' overlap the part it sits on, so write '{0} at (..) on PART' first",
                b.name
            ));
        };
        let mut t = json!({"a": b.name, "b": self.bodies[p].name, "on": b.name, "near": arr(b.pivot), "within": neat(within)});
        if b.turns() {
            t["axis"] = arr(b.axis);
        }
        self.touch.push(t);
        Ok(())
    }

    fn own(&mut self, i: usize, line: usize) -> Res<()> {
        let b = &self.bodies[i];
        if matches!(b.kind, "none" | "fixed") {
            return Err(format!(
                "line {line}: '{0}' has no joint to move; write for example 'part {0} at (..) on PART hinge x = ..'",
                b.name
            ));
        }
        if self.owner.insert(i, self.rules.len()).is_some() {
            return Err(format!("line {line}: '{}' is already moved by another drive, pin or ram", b.name));
        }
        Ok(())
    }

    pub fn line(&mut self, r: &mut Run, m: &Line, line: usize) -> Res<()> {
        match m {
            Line::Drive { part, value } => {
                let i = self.find(part, line)?;
                self.own(i, line)?;
                if self.bodies[i].kind == "ball" {
                    return Err(format!("line {line}: '{part}' is a ball joint; move it with a clip or a ram"));
                }
                let mut used = Vec::new();
                names(value, &mut used);
                let deps: BTreeSet<usize> = used
                    .iter()
                    .filter_map(|n| self.bodies.iter().position(|b| b.name == *n && b.kind != "none"))
                    .collect();
                if let Some(&b) = deps.iter().find(|&&d| self.bodies[d].kind == "ball") {
                    let n = &self.bodies[b].name;
                    return Err(format!("line {line}: '{n}' is a ball joint, which has no single angle to follow"));
                }
                let deps = deps.into_iter().map(|d| (self.bodies[d].name.clone(), d)).collect();
                self.rules.push((Rule::Drive(i, value.clone(), deps, 0), line));
            }
            Line::Pin { a, b, at, within } => {
                let (i, j) = (self.find(a, line)?, self.find(b, line)?);
                let at = spot(r, at)?;
                self.own(i, line)?;
                self.own(j, line)?;
                let (x, y) = (&self.bodies[i], &self.bodies[j]);
                if !(x.turns() && y.turns() || x.turns() && y.kind == "slide" || x.kind == "slide" && y.turns()) {
                    return Err(format!(
                        "line {line}: pin works for two hinges, or a hinge and a slide, not {} and {}",
                        x.kind, y.kind
                    ));
                }
                let (h, k) = if x.turns() { (i, j) } else { (j, i) };
                let axis = self.bodies[h].axis;
                self.pins.push(json!({"a": a, "b": b, "at": arr(at)}));
                if let Some(w) = within {
                    let w = number(r, w, LENGTH, "within")?;
                    self.touch.push(json!({"a": a, "b": b, "on": self.bodies[h].name, "near": arr(at), "axis": arr(axis), "within": neat(w)}));
                }
                for i in [h, k] {
                    let mut up = Some(i);
                    while let Some(u) = up {
                        let d = (at - self.bodies[u].pivot).length();
                        self.bodies[u].lever = self.bodies[u].lever.max(d);
                        up = self.bodies[u].parent;
                    }
                }
                self.rules.push((Rule::Pin(h, k, at), line));
            }
            Line::Ram { barrel, rod, range, within } => {
                let (i, j) = (self.find(barrel, line)?, self.find(rod, line)?);
                self.own(i, line)?;
                self.own(j, line)?;
                let (x, y) = (&self.bodies[i], &self.bodies[j]);
                for b in [x, y] {
                    if !(b.turns() || b.kind == "ball") {
                        return Err(format!(
                            "line {line}: both ends of a ram turn about a pin, so '{}' needs hinge, spin or ball",
                            b.name
                        ));
                    }
                }
                let rest = x.pivot.distance(y.pivot);
                if rest < 1e-6 {
                    return Err(format!("line {line}: '{barrel}' and '{rod}' turn about the same point; put each 'at' on its own pin"));
                }
                let range = self.range(r, range, LENGTH, line)?;
                self.rams.push(json!({"a": barrel, "b": rod, "min": range.map(|r| neat(r.0)), "max": range.map(|r| neat(r.1))}));
                self.touch.push(json!({"a": barrel, "b": rod}));
                if let Some(w) = within {
                    let w = number(r, w, LENGTH, "within")?;
                    self.allow_parent(i, w, line)?;
                    self.allow_parent(j, w, line)?;
                }
                self.rules.push((Rule::Ram(i, j), line));
            }
            Line::Touch { a, b, near, within } => {
                let (i, j) = (self.find(a, line)?, self.find(b, line)?);
                let mut t = json!({"a": a, "b": b});
                let within = within.as_ref().map(|w| number(r, w, LENGTH, "within")).transpose()?;
                match (near, within) {
                    (None, None) => {}
                    (Some(_), None) => {
                        return Err(format!("line {line}: say how far the contact reaches: touch {a} {b} near (..) within 5cm"))
                    }
                    (Some(p), Some(w)) => {
                        t["on"] = json!(a);
                        t["near"] = arr(spot(r, p)?);
                        t["within"] = json!(neat(w));
                    }
                    (None, Some(w)) => {
                        let child = if self.bodies[i].parent == Some(j) {
                            i
                        } else if self.bodies[j].parent == Some(i) {
                            j
                        } else {
                            return Err(format!(
                                "line {line}: '{a}' and '{b}' share no joint, so say where they touch: touch {a} {b} near (x, y, z) within ..",
                            ));
                        };
                        self.allow_parent(child, w, line)?;
                        return Ok(());
                    }
                }
                self.touch.push(t);
            }
            Line::Track(_) => return Err(format!("line {line}: a track can't stand here")),
            Line::Flex { part, ends, even, within } => {
                let i = self.find(part, line)?;
                if !matches!(self.bodies[i].kind, "none" | "fixed") {
                    return Err(format!("line {line}: '{part}' has a joint of its own; a part that flexes only follows its two ends, so write 'part {part} on body = ..'"));
                }
                if self.flexes.iter().any(|f| f.part == i) {
                    return Err(format!("line {line}: '{part}' already flexes between two parts; draw a second piece as a part of its own"));
                }
                let within = within.as_ref().map(|w| number(r, w, LENGTH, "within")).transpose()?.unwrap_or(0.03);
                let mut put = Vec::new();
                for (on, at) in ends.iter() {
                    let j = self.find(on, line)?;
                    if j == i {
                        return Err(format!("line {line}: '{part}' can't hold on to itself"));
                    }
                    let at = spot(r, at)?;
                    self.touch.push(json!({"a": part, "b": on, "on": on, "near": arr(at), "within": neat(within)}));
                    put.push((j, at));
                }
                if put[0].0 == put[1].0 {
                    return Err(format!("line {line}: both ends of '{part}' are on '{}', so nothing would bend; write 'part {part} on {0} = ..'", ends[0].0));
                }
                if put[0].1.distance(put[1].1) < 1e-6 {
                    return Err(format!("line {line}: both ends of '{part}' are at the same place"));
                }
                self.flexes.push(Flex { part: i, ends: [put[0], put[1]], even: *even });
            }
            Line::Socket { name, at, on, facing } => {
                let i = self.find(on, line)?;
                if self.bodies.iter().any(|b| b.name == *name) || self.sockets.iter().any(|s| s.0 == *name) {
                    return Err(format!("line {line}: the name '{name}' is already used"));
                }
                let at = spot(r, at)?;
                let mut node = json!({"op": "create_node", "id": name, "parent": on, "translation": arr(at - self.bodies[i].pivot)});
                if let Some(f) = facing {
                    let q = DQuat::from_rotation_arc(DVec3::Z, direction(r, f)?);
                    node["rotation"] = json!([neat(q.x), neat(q.y), neat(q.z), neat(q.w)]);
                }
                self.sockets.push((name.clone(), node));
            }
            Line::Clip { name, length, repeats, tracks } => {
                // a clip of the script replaces one of a file it uses
                self.clips.retain(|c| c.name != *name || c.source.is_none());
                if self.clips.iter().any(|c| c.name == *name) {
                    return Err(format!("line {line}: there is already a clip '{name}'"));
                }
                self.clips.push(ClipLine {
                    name: name.clone(),
                    length: (0, length.clone()),
                    repeats: *repeats,
                    parts: vec![(0, tracks.clone())],
                    line,
                    source: None,
                });
            }
        }
        Ok(())
    }

    /// The commands to append, and the joint notes that travel in the .glb for `reze check`.
    pub fn finish(&mut self, r: &mut Run) -> Res<(Vec<Value>, Option<Value>)> {
        // The checker needs the names of distinct static parts in the top-level model.
        // Imported static shapes still have no rig.
        let static_pair = r.here == 0 && self.bodies.len() >= 2;
        if !static_pair && !self.matters() {
            return Ok((Vec::new(), None));
        }
        for i in (0..self.bodies.len()).rev() {
            if let Some(p) = self.bodies[i].parent {
                let far = self.bodies[i].lever + self.bodies[i].pivot.distance(self.bodies[p].pivot);
                self.bodies[p].lever = self.bodies[p].lever.max(far);
            }
        }
        let steps = self.order()?;
        let mut out: Vec<Value> = self.sockets.iter().map(|s| s.1.clone()).collect();
        out.extend(self.flexes.iter().map(|f| {
            let name = |i: usize| &self.bodies[i].name;
            let end = |(i, at): (usize, DVec3)| json!({"node": name(i), "at": arr(at)});
            let id = format!("{}_flex", name(f.part));
            json!({"op": "rig", "cmd": {"flex": {"id": id, "node": name(f.part), "from": end(f.ends[0]), "to": end(f.ends[1]), "even": f.even}}})
        }));
        for c in &self.clips {
            out.extend(self.bake(r, c, &steps)?);
        }
        let parts: Vec<Value> = self
            .bodies
            .iter()
            .enumerate()
            .map(|(at, b)| {
                let mut p = json!({"name": b.name, "kind": b.kind, "at": arr(b.pivot)});
                if self.owner.contains_key(&at) {
                    p["led"] = json!(true);
                }
                if let Some(i) = b.parent {
                    p["parent"] = json!(self.bodies[i].name);
                }
                if !matches!(b.kind, "none" | "fixed" | "ball" | "track" | "link" | "ride") {
                    p["axis"] = arr(b.axis.normalize());
                }
                if let Some((lo, hi)) = b.range {
                    let unit = if b.kind == "slide" { b.unit } else { 1.0 };
                    let (lo, hi) = (lo * unit, hi * unit);
                    p["min"] = json!(neat(lo));
                    p["max"] = json!(neat(hi));
                }
                p
            })
            .collect();
        let tracks = self.rules.iter().filter_map(|(k, _)| match k {
            Rule::Track(i, first, route) => Some(json!({
                "name": self.bodies[*i].name,
                "links": (0..route.count).map(|k| json!({"name": self.bodies[first + k].name, "turn": route.turn(k).to_array()})).collect::<Vec<_>>(),
                "slack": neat(route.slack()),
            })),
            _ => None,
        });
        let tracks: Vec<Value> = tracks.collect();
        let clips: Vec<Value> = self.clips.iter().map(|c| json!({"name": c.name, "loop": c.repeats})).collect();
        let sockets: Vec<&String> = self.sockets.iter().map(|s| &s.0).collect();
        let mut notes = json!({"version": 1, "parts": parts, "pins": self.pins, "rams": self.rams, "touch": self.touch, "clips": clips, "sockets": sockets});
        if !tracks.is_empty() {
            notes["tracks"] = json!(tracks);
        }
        Ok((out, Some(notes)))
    }

    /// Which joint to work out first, so that everything it depends on is already known.
    fn order(&self) -> Res<Vec<Step>> {
        struct Walk<'m> {
            m: &'m Motion,
            placed: Vec<bool>,
            rule: Vec<u8>,
            out: Vec<Step>,
        }
        impl Walk<'_> {
            fn value(&mut self, i: usize) -> Res<()> {
                self.m.owner.get(&i).map_or(Ok(()), |&k| self.solve(k))
            }
            fn place(&mut self, i: usize) -> Res<()> {
                if self.placed[i] {
                    return Ok(());
                }
                if let Some(p) = self.m.bodies[i].parent {
                    self.place(p)?;
                }
                self.value(i)?;
                if !self.placed[i] {
                    self.placed[i] = true;
                    self.out.push(Step::Place(i));
                }
                Ok(())
            }
            fn solve(&mut self, k: usize) -> Res<()> {
                let (rule, line) = &self.m.rules[k];
                match self.rule[k] {
                    2 => return Ok(()),
                    1 => return Err(format!("line {line}: this line needs its own result; the parts follow each other in a circle")),
                    _ => self.rule[k] = 1,
                }
                match rule {
                    Rule::Drive(_, _, deps, _) => deps.iter().try_for_each(|d| self.value(d.1))?,
                    Rule::Track(i, ..) => self.value(*i)?,
                    Rule::Pin(a, b, _) | Rule::Ram(a, b) => {
                        for p in [*a, *b].into_iter().filter_map(|i| self.m.bodies[i].parent) {
                            self.place(p)?;
                        }
                    }
                }
                self.rule[k] = 2;
                self.out.push(Step::Solve(k));
                Ok(())
            }
        }
        let n = self.bodies.len();
        let mut w = Walk { m: self, placed: vec![false; n], rule: vec![0; self.rules.len()], out: Vec::new() };
        (0..n).try_for_each(|i| w.place(i))?;
        Ok(w.out)
    }

    fn above(&self, i: usize, p: &Pose) -> Rigid {
        self.bodies[i].parent.map_or((DQuat::IDENTITY, DVec3::ZERO), |q| p.world[q])
    }
    fn set(&self, i: usize, v: f64, p: &mut Pose) {
        let b = &self.bodies[i];
        p.value[i] = v;
        if let Some(ride) = &b.ride {
            let (turn, shift) = ride.go(v);
            (p.turn[i], p.shift[i]) = (DQuat::from_mat3(&turn).normalize(), shift);
        } else if b.kind == "slide" {
            p.shift[i] = b.axis * v;
        } else if b.kind != "track" {
            p.turn[i] = DQuat::from_axis_angle(b.axis, v);
        }
    }

    fn pose(&self, r: &mut Run, steps: &[Step], courses: &[(usize, Course)], t: f64) -> Res<Pose> {
        let n = self.bodies.len();
        let mut p = Pose {
            value: vec![0.0; n],
            turn: vec![DQuat::IDENTITY; n],
            shift: vec![DVec3::ZERO; n],
            world: vec![(DQuat::IDENTITY, DVec3::ZERO); n],
        };
        for (i, c) in courses {
            let v = match c {
                Course::Formula(x, scope) => {
                    let mut env: Env = vec![("t".into(), Val::Num(t, PLAIN))];
                    [self.valued(r, x, &mut env, *i, *scope)?, 0.0, 0.0]
                }
                Course::Keys(k) => {
                    let at = k.partition_point(|k| k.0 <= t);
                    match (at.checked_sub(1).map(|a| k[a]), k.get(at)) {
                        (Some(a), Some(b)) => {
                            let u = eased(b.2, (t - a.0) / (b.0 - a.0));
                            [0, 1, 2].map(|c| a.1[c] + (b.1[c] - a.1[c]) * u)
                        }
                        (Some(a), None) => a.1,
                        (None, b) => b.map_or([0.0; 3], |b| b.1),
                    }
                }
            };
            if self.bodies[*i].kind == "ball" {
                let (q, b) = (DQuat::from_euler(EulerRot::XYZ, v[0], v[1], v[2]), &self.bodies[*i]);
                let turn = b.spin * q.xyz();
                p.turn[*i] = DQuat::from_xyzw(turn.x, turn.y, turn.z, q.w);
            } else {
                self.set(*i, v[0], &mut p);
            }
        }
        for s in steps {
            match *s {
                Step::Place(i) => {
                    let g = self.above(i, &p);
                    let b = &self.bodies[i];
                    let q = (g.0 * p.turn[i]).normalize();
                    p.world[i] = (q, put(g, b.pivot + p.shift[i]) - q * b.pivot);
                }
                Step::Solve(k) => self.solve(r, k, &mut p)?,
            }
        }
        Ok(p)
    }

    /// A value for part `i`, in the units of its own file.
    fn valued(&self, r: &mut Run, x: &Expr, env: &mut Env, i: usize, scope: usize) -> Res<f64> {
        let b = &self.bodies[i];
        match self.at_home(r, scope, |r| r.eval(x, env))? {
            Val::Num(n, d) if (d == b.dim() || (n == 0.0 && d == PLAIN)) && n.is_finite() => {
                let v = n / self.unit(i, scope);
                if let Some(ride) = &b.ride {
                    ride.check(&b.name, v).map_err(|e| format!("line {}: {e}", x.line))?;
                }
                Ok(v)
            }
            Val::Num(_, d) => Err(format!(
                "line {}: '{}' needs {} here, not {}",
                x.line,
                b.name,
                dim_name(b.dim()),
                dim_name(d)
            )),
            _ => Err(format!("line {}: '{}' needs {} here", x.line, b.name, dim_name(b.dim()))),
        }
    }

    /// Lengths of a scaled copy read one way inside its file and another way outside.
    fn unit(&self, i: usize, scope: usize) -> f64 {
        let b = &self.bodies[i];
        if b.far() && b.scope != scope { b.unit } else { 1.0 }
    }

    fn solve(&self, r: &mut Run, k: usize, p: &mut Pose) -> Res<()> {
        let (rule, line) = &self.rules[k];
        match rule {
            Rule::Track(i, first, route) => {
                for k in 0..route.count {
                    (p.turn[first + k], p.shift[first + k]) = route.go(k, p.value[*i]);
                }
            }
            Rule::Drive(i, x, deps, scope) => {
                let mut env: Env = deps
                    .iter()
                    .map(|(n, d)| (n.clone(), Val::Num(p.value[*d] * self.unit(*d, *scope), self.bodies[*d].dim())))
                    .collect();
                let v = self.valued(r, x, &mut env, *i, *scope)?;
                self.set(*i, v, p);
            }
            Rule::Ram(a, b) => {
                let (ga, gb) = (self.above(*a, p), self.above(*b, p));
                let (pa, pb) = (self.bodies[*a].pivot, self.bodies[*b].pivot);
                let now = put(gb, pb) - put(ga, pa);
                for (i, g, rest, now) in [(*a, ga, pb - pa, now), (*b, gb, pa - pb, -now)] {
                    let now = g.0.conjugate() * now;
                    let body = &self.bodies[i];
                    if body.kind == "ball" {
                        if let (Some(r), Some(n)) = (rest.try_normalize(), now.try_normalize()) {
                            p.turn[i] = DQuat::from_rotation_arc(r, n);
                        }
                    } else {
                        self.set(i, turn_about(body.axis, rest, now), p);
                    }
                }
            }
            Rule::Pin(a, b, at) => {
                let (ga, gb) = (self.above(*a, p), self.above(*b, p));
                let (x, y) = (&self.bodies[*a], &self.bodies[*b]);
                let n = ga.0 * x.axis;
                let flat = |v: DVec3| v - n * v.dot(n);
                let c = put(ga, x.pivot);
                let ra = flat(ga.0 * (*at - x.pivot)).length();
                let apart = |gap: f64| {
                    Err(format!(
                        "line {line}: '{}' and '{}' can't reach each other's pin, {:.1} mm short; make a link longer or move less",
                        x.name,
                        y.name,
                        gap * 1e3
                    ))
                };
                let unclear = || {
                    Err(format!(
                        "line {line}: '{}' and '{}' are drawn dead straight, so they could fold either way; draw the shared pin a few mm to the side it should fold to",
                        x.name, y.name
                    ))
                };
                let meet = if y.kind == "slide" {
                    let d = flat(gb.0 * y.axis);
                    let from = flat(put(gb, *at) - c);
                    let along = d.length_squared();
                    if along < 1e-9 {
                        return Err(format!("line {line}: '{}' slides along the hinge axis of '{}', so the pin can't move it", y.name, x.name));
                    }
                    let mid = -from.dot(d) / along;
                    let rest_d = y.axis - x.axis * y.axis.dot(x.axis);
                    let rest = (*at - x.pivot).dot(rest_d);
                    if rest.abs() < 1e-5 * rest_d.length() {
                        return unclear();
                    }
                    let near = (from + d * mid).length();
                    if near > ra + 1e-9 {
                        return apart(near - ra);
                    }
                    let v = mid + rest.signum() * ((ra * ra - near * near).max(0.0) / along).sqrt();
                    self.set(*b, v, p);
                    put(gb, *at + y.axis * v)
                } else {
                    if n.dot(gb.0 * y.axis).abs() < 1.0 - 1e-6 {
                        return Err(format!(
                            "line {line}: '{}' and '{}' turn about different directions; pinned hinges need parallel axes",
                            x.name, y.name
                        ));
                    }
                    let to = flat(put(gb, y.pivot) - c);
                    let rb = flat(gb.0 * (*at - y.pivot)).length();
                    let d = to.length();
                    let side = x.axis.dot((y.pivot - x.pivot).cross(*at - x.pivot));
                    if side.abs() < 1e-5 * (ra + rb) {
                        return unclear();
                    }
                    if d > ra + rb + 1e-9 {
                        return apart(d - ra - rb);
                    }
                    if d < (ra - rb).abs() - 1e-9 || d < 1e-9 {
                        return apart((ra - rb).abs() - d);
                    }
                    let u = to / d;
                    let along = (d * d + ra * ra - rb * rb) / (2.0 * d);
                    let up = (ra * ra - along * along).max(0.0).sqrt() * side.signum();
                    let meet = c + u * along + n.cross(u) * up;
                    let v = turn_about(y.axis, *at - y.pivot, gb.0.conjugate() * (meet - put(gb, y.pivot)));
                    self.set(*b, v, p);
                    meet
                };
                let v = turn_about(x.axis, *at - x.pivot, ga.0.conjugate() * (meet - c));
                self.set(*a, v, p);
            }
        }
        Ok(())
    }

    fn goal(&self, r: &mut Run, g: &Goal, i: usize, line: usize, scope: usize) -> Res<[f64; 3]> {
        let b = &self.bodies[i];
        match (g, b.kind) {
            (Goal::Three(v), "ball") => {
                let mut a = [0.0; 3];
                for (a, x) in a.iter_mut().zip(v.iter()) {
                    *a = self.at_home(r, scope, |r| number(r, x, ANGLE, "a ball angle"))?;
                }
                Ok(a)
            }
            (Goal::One(_), "ball") => {
                Err(format!("line {line}: '{}' is a ball joint, give three angles: 1s: (10deg, 0deg, 0deg)", b.name))
            }
            (Goal::Three(_), _) => Err(format!("line {line}: '{}' takes one value per key", b.name)),
            (Goal::One(x), _) => Ok([self.valued(r, x, &mut Vec::new(), i, scope)?, 0.0, 0.0]),
        }
    }

    /// The time of a key, after the one before it and inside the clip.
    fn key_time(&self, r: &mut Run, scope: usize, k: &Key, before: Option<f64>, length: f64) -> Res<f64> {
        let t = self.at_home(r, scope, |r| number(r, &k.time, PLAIN, "a key time (seconds, like 1.5s)"))?;
        if !(0.0..=length + 1e-9).contains(&t) {
            return Err(format!("line {}: {t}s is outside the clip, which lasts {length}s", k.time.line));
        }
        match before {
            Some(b) if t <= b => Err(format!("line {}: key times must go up, but {t}s follows {b}s", k.time.line)),
            _ => Ok(t),
        }
    }

    /// `lamp 0s: on, 0.5s: off`: when a part shows. None for keys that move it.
    fn switch(&self, r: &mut Run, scope: usize, part: &str, keys: &[Key], length: f64) -> Res<Option<Vec<(f64, bool)>>> {
        let word = |r: &mut Run, g: &Goal| match g {
            Goal::One(Expr { kind: Kind::Name(n), .. }) if n == "on" || n == "off" => {
                // a script may have its own number of that name
                let own = self.at_home(r, scope, |r| Ok(r.globals().contains_key(n))).unwrap_or(false);
                (!own).then_some(n == "on")
            }
            _ => None,
        };
        let shows: Vec<Option<bool>> = keys.iter().map(|k| word(r, &k.goal)).collect();
        if shows.iter().all(Option::is_none) {
            return Ok(None);
        }
        let mut out: Vec<(f64, bool)> = Vec::new();
        for (k, show) in keys.iter().zip(shows) {
            let line = k.time.line;
            let show = show.ok_or_else(|| {
                format!("line {line}: '{part}' is switched and moved in one track; write two: '{part} 0s: on, 1s: off' and '{part} 0s: 0deg, 1s: 90deg'")
            })?;
            let t = self.key_time(r, scope, k, out.last().map(|k| k.0), length)?;
            if out.is_empty() && t > 0.0 {
                // it is there until the clip says otherwise
                out.push((0.0, true));
            }
            out.push((t.min(length), show));
        }
        let last = out[out.len() - 1];
        if last.0 < length {
            out.push((length, last.1));
        }
        Ok(Some(out))
    }

    /// None for a clip of a used file whose parts are not here.
    fn bake(&self, r: &mut Run, c: &ClipLine, steps: &[Step]) -> Res<Option<Value>> {
        let line = c.line;
        let length = self.at_home(r, c.length.0, |r| number(r, &c.length.1, PLAIN, "the clip length (seconds, like 4s)"))?;
        if !(length > 0.0 && length <= 3600.0) {
            return Err(format!("line {line}: a clip lasts more than 0 and at most 3600 seconds"));
        }
        let mut times = vec![0.0, length];
        let mut courses: Vec<(usize, Course)> = Vec::new();
        let mut switched: Vec<(usize, Vec<(f64, bool)>)> = Vec::new();
        let all = c.parts.iter().flat_map(|(s, t)| t.iter().map(move |t| (*s, t)));
        for (scope, (part, track, line)) in all {
            let i = self.find_in(scope, part, *line)?;
            let b = &self.bodies[i];
            if let Track::Keys(keys) = track {
                if let Some(shows) = self.switch(r, scope, part, keys, length)? {
                    if b.kind == "track" {
                        return Err(format!("line {line}: '{part}' is a belt; switch the part it runs on"));
                    }
                    if switched.iter().any(|s| s.0 == i) {
                        return Err(format!("line {line}: '{part}' is switched twice in clip '{}'; join the keys with commas", c.name));
                    }
                    switched.push((i, shows));
                    continue;
                }
            }
            if matches!(b.kind, "none" | "fixed") {
                return Err(format!("line {line}: '{part}' has no joint to move; add hinge, slide, spin or ball to its part line"));
            }
            if let Some(&k) = self.owner.get(&i) {
                // the script now drives a part that a used file's clip moved
                if scope != 0 {
                    continue;
                }
                return Err(format!("line {line}: '{part}' already follows line {}; key the part that leads it", self.rules[k].1));
            }
            if courses.iter().any(|c| c.0 == i) {
                return Err(format!("line {line}: '{part}' has two tracks in clip '{}'; join them with commas", c.name));
            }
            courses.push((
                i,
                match track {
                    // written out by `filled`
                    Track::For(_) => continue,
                    Track::Spin(far, every, ease) => {
                        if b.kind == "ball" {
                            return Err(format!("line {line}: '{part}' is a ball joint; spin needs one axis"));
                        }
                        let mut far = self.valued(r, far, &mut Vec::new(), i, scope)?;
                        if let Some(e) = every {
                            let e = self.at_home(r, scope, |r| number(r, e, PLAIN, "the time after 'in' (seconds, like 2s)"))?;
                            if e <= 0.0 {
                                return Err(format!("line {line}: the time after 'in' has to be more than zero"));
                            }
                            far *= length / e;
                        }
                        times.extend((1..8).map(|n| length * n as f64 / 8.0));
                        Course::Keys(vec![(0.0, [0.0; 3], "linear"), (length, [far, 0.0, 0.0], ease)])
                    }
                    Track::Once(from, to, ease) => {
                        times.extend((1..8).map(|n| length * n as f64 / 8.0));
                        if *ease == "hold" {
                            times.push((length - JUMP).max(length / 2.0));
                        }
                        let (a, z) = (self.goal(r, from, i, *line, scope)?, self.goal(r, to, i, *line, scope)?);
                        Course::Keys(vec![(0.0, a, "linear"), (length, z, ease)])
                    }
                    Track::Formula(x) => {
                        let n = (length * 30.0).ceil().min(3000.0);
                        times.extend((0..n as usize).map(|k| length * k as f64 / n));
                        Course::Formula(x, scope)
                    }
                    Track::Keys(keys) => {
                        let mut out: Vec<(f64, [f64; 3], &'static str)> = Vec::new();
                        for k in keys {
                            let t = self.key_time(r, scope, k, out.last().map(|k| k.0), length)?;
                            if let Some(before) = out.last() {
                                if k.ease == "hold" {
                                    times.push((t - JUMP).max((t + before.0) / 2.0));
                                }
                                times.extend((1..8).map(|n| before.0 + (t - before.0) * n as f64 / 8.0));
                            }
                            times.push(t.min(length));
                            let v = self.goal(r, &k.goal, i, *line, scope)?;
                            out.push((t, v, k.ease));
                        }
                        Course::Keys(out)
                    }
                },
            ));
        }
        times.sort_by(f64::total_cmp);
        times.dedup_by(|a, b| *a - *b < 1e-5);
        let at = |e: String, t: f64| {
            let (l, m) = e.split_once(": ").unwrap_or(("", &e));
            format!("{l}: in clip '{}' at {t:.2}s: {m}", c.name)
        };
        let mut poses: Vec<(f64, Pose)> = Vec::new();
        for t in times {
            let next = self.pose(r, steps, &courses, t).map_err(|e| at(e, t))?;
            if poses.is_empty() {
                poses.push((t, next));
                continue;
            }
            // halve until straight interpolation is good enough
            let mut todo = vec![(t, next)];
            while let Some((t1, p1)) = todo.pop() {
                let (t0, p0) = poses.last().expect("not empty");
                let tm = (t0 + t1) / 2.0;
                if t1 - t0 > JUMP * 1.01 && poses.len() + todo.len() < MAX_KEYS {
                    let mid = self.pose(r, steps, &courses, tm).map_err(|e| at(e, tm))?;
                    if !self.close(p0, &p1, &mid, 0.5) || self.far(p0, &p1) {
                        todo.push((t1, p1));
                        todo.push((tm, mid));
                        continue;
                    }
                }
                poses.push((t1, p1));
            }
        }
        if poses.len() >= MAX_KEYS {
            return Err(format!("line {line}: clip '{}' needs over {MAX_KEYS} keyframes; make it shorter or slower", c.name));
        }

        let mut tracks = Vec::new();
        for (i, b) in self.bodies.iter().enumerate() {
            let up = b.parent.map_or(DVec3::ZERO, |p| self.bodies[p].pivot);
            let keyed = courses.iter().any(|c| c.0 == i);
            let moved = poses.iter().any(|(_, p)| angle_between(p.turn[i], DQuat::IDENTITY) > 1e-7 || p.shift[i].length() > 1e-7);
            if !keyed && !moved || b.kind == "track" {
                continue;
            }
            let thin = self.thin(&poses, i);
            for slide in [false, true] {
                if slide != (b.kind == "slide") && !matches!(b.kind, "link" | "ride") {
                    continue;
                }
                let mut last = DQuat::IDENTITY;
                let frames: Vec<Value> = thin
                    .iter()
                    .map(|&k| {
                        let (t, p) = &poses[k];
                        let value = if slide {
                            arr(b.pivot - up + p.shift[i])
                        } else {
                            let mut q = p.turn[i];
                            if q.dot(last) < 0.0 {
                                q = -q;
                            }
                            last = q;
                            json!(q.to_array().map(|x| (x * 1e10).round() / 1e10 + 0.0))
                        };
                        json!({"time_s": (t * 1e6).round() / 1e6, "value": value})
                    })
                    .collect();
                tracks.push(json!({"node_id": b.name, "path": if slide { "translation" } else { "rotation" }, "keyframes": frames}));
            }
        }
        // glTF names a size of zero as the way to hide a node and all it carries, so every viewer does
        for (i, shows) in &switched {
            let size = |on: bool| if on { [1.0; 3] } else { [0.0; 3] };
            let frames: Vec<Value> = shows.iter().map(|(t, on)| json!({"time_s": (t * 1e6).round() / 1e6, "value": size(*on)})).collect();
            tracks.push(json!({"node_id": self.bodies[*i].name, "path": "scale", "interpolation": "STEP", "keyframes": frames}));
        }
        if tracks.is_empty() {
            if c.source.is_some() {
                return Ok(None);
            }
            return Err(format!("line {line}: clip '{}' moves nothing", c.name));
        }
        Ok(Some(json!({"op": "create_clip", "id": c.name, "duration_s": length, "tracks": tracks})))
    }

    fn near(&self, i: usize, a: &Pose, b: &Pose, p: &Pose, u: f64) -> bool {
        let turn = angle_between(slerp(a.turn[i], b.turn[i], u), p.turn[i]) * self.bodies[i].lever;
        // over a long line a tenth of a millimeter would take thousands of keys
        let most = if self.bodies[i].kind == "ride" { 10.0 * TOL } else { TOL };
        turn <= most && a.shift[i].lerp(b.shift[i], u).distance(p.shift[i]) <= most
    }
    fn close(&self, a: &Pose, b: &Pose, p: &Pose, u: f64) -> bool {
        (0..self.bodies.len()).all(|i| self.near(i, a, b, p, u))
    }
    /// Turned so far that the short way round could be the wrong way.
    fn far(&self, a: &Pose, b: &Pose) -> bool {
        // links must not skip round unseen
        let skips = self.rules.iter().any(|(k, _)| matches!(k, Rule::Track(i, _, r) if (b.value[*i] - a.value[*i]).abs() > r.lap / 12.0));
        skips || self.bodies.iter().enumerate().any(|(i, body)| {
            let d = (b.value[i] - a.value[i]).abs();
            // solved angles wrap at half a turn, driven ones do not
            let d = if self.owner.get(&i).is_some_and(|&k| !matches!(self.rules[k].0, Rule::Drive(..))) {
                d.min((std::f64::consts::TAU - d).abs())
            } else {
                d
            };
            // nor may a car come round to where it was
            body.turns() && d > 2.0 || body.ride.as_ref().is_some_and(|r| d > (r.length() / 12.0).min(4.0))
        })
    }

    /// The keys one part needs: every dropped one is within the tolerance of the straight line.
    fn thin(&self, poses: &[(f64, Pose)], i: usize) -> Vec<usize> {
        let (mut keep, mut a) = (vec![0], 0);
        for b in 2..poses.len() {
            let ((t0, p0), (t1, p1)) = (&poses[a], &poses[b]);
            let fits = (a + 1..b).all(|k| self.near(i, p0, p1, &poses[k].1, (poses[k].0 - t0) / (t1 - t0)));
            // a longer jump must not turn past the short way round either
            let turned = (p1.value[i] - p0.value[i]).abs() > 2.0 && self.bodies[i].turns();
            if !fits || turned || b - a > 256 {
                a = b - 1;
                keep.push(a);
            }
        }
        if poses.len() > 1 {
            keep.push(poses.len() - 1);
        }
        keep
    }
}

/// Number helpers for `drive` lines and clips, and `along`. None: not one of these.
pub(super) fn call(name: &str, v: &[Val]) -> Option<Res<Val>> {
    let form = match name {
        // a shape and six lengths; with a count or spacing first it is the modifier of that name
        "along" if v.len() == 7 => "along(shape, x,y,z, x,y,z)",
        "clamp" => "clamp(value, low, high)",
        "remap" => "remap(value, from, to, new from, new to)",
        "asin" => "asin(number)",
        "acos" => "acos(number)",
        "atan2" => "atan2(up, across)",
        "gears" => "gears(angle, teeth of the driver, teeth of this one)",
        "belt" => "belt(angle, radius of the driver, radius of this one)",
        "rack" => "rack(pinion angle, pinion radius)",
        "roll" => "roll(distance, wheel radius)",
        "ackermann" => "ackermann(steer angle, wheelbase, how far this wheel is to the +x side)",
        _ => return None,
    };
    let bad = || Err(format!("write it as {form}"));
    if name == "along" {
        let [Val::Shape(s), rest @ ..] = v else { return Some(bad()) };
        let mut n = Vec::new();
        for x in rest {
            match x {
                Val::Num(x, d) if *d == LENGTH || *x == 0.0 => n.push(*x),
                _ => return Some(bad()),
            }
        }
        let &[a, b, c, d, e, f] = &n[..] else { return Some(bad()) };
        let Some(m) = line_up([a, b, c], [d, e, f]) else {
            return Some(Err("along: the two points are the same".into()));
        };
        return Some(Ok(Val::Shape(s.iter().map(|p| p.moved(&m)).collect::<Vec<_>>().into())));
    }
    let mut n = Vec::new();
    for x in v {
        match x {
            Val::Num(x, d) => n.push((*x, *d)),
            Val::Formula(..) => return Some(Err(format!("{name} doesn't work inside a warp"))),
            _ => return Some(bad()),
        }
    }
    let same = |a: Dim, b: (f64, Dim)| a == b.1 || (b.0 == 0.0 && b.1 == PLAIN);
    Some(match (name, &n[..]) {
        ("clamp", &[(a, d), lo, hi]) if same(d, lo) && same(d, hi) => Ok(Val::Num(a.max(lo.0).min(hi.0), d)),
        ("remap", &[(a, d), f, t, nf, nt]) if same(d, f) && same(d, t) && (same(nf.1, nt) || same(nt.1, nf)) => {
            if f.0 == t.0 {
                return Some(Err("remap: the first range is empty".into()));
            }
            let u = ((a - f.0) / (t.0 - f.0)).clamp(0.0, 1.0);
            Ok(Val::Num(nf.0 + (nt.0 - nf.0) * u, if nf.1 == PLAIN { nt.1 } else { nf.1 }))
        }
        ("asin" | "acos", &[(a, PLAIN)]) => {
            if a.abs() > 1.0 + 1e-9 {
                return Some(Err(format!("{name}: {} is outside -1 to 1", num_text(a))));
            }
            let a = a.clamp(-1.0, 1.0);
            Ok(Val::Num(if name == "asin" { a.asin() } else { a.acos() }, ANGLE))
        }
        ("atan2", &[a, b]) if same(a.1, b) || same(b.1, a) => Ok(Val::Num(a.0.atan2(b.0), ANGLE)),
        ("gears", &[(a, d), (p, PLAIN), (q, PLAIN)]) if q != 0.0 => Ok(Val::Num(-a * p / q, d)),
        ("belt", &[(a, d), (p, x), (q, y)]) if q != 0.0 && x == y => Ok(Val::Num(a * p / q, d)),
        ("rack", &[(a, ANGLE), (r, LENGTH)]) => Ok(Val::Num(a * r, LENGTH)),
        ("roll", &[(s, d), (r, LENGTH)]) if r != 0.0 && (d == LENGTH || s == 0.0) => Ok(Val::Num(s / r, ANGLE)),
        ("ackermann", &[(a, d), (l, LENGTH), (side, e)]) if (d == ANGLE || a == 0.0) && (e == LENGTH || side == 0.0) => {
            let t = a.tan();
            Ok(Val::Num((l * t).atan2(l - side * t), ANGLE))
        }
        _ => bad(),
    })
}

/// Stands a shape drawn up the y axis on the line from `a` toward `b`.
pub(super) fn line_up(a: [f64; 3], b: [f64; 3]) -> Option<super::Mat> {
    let (a, b) = (DVec3::from(a), DVec3::from(b));
    let q = DQuat::from_rotation_arc(DVec3::Y, (b - a).try_normalize()?);
    let m = glam::DMat3::from_quat(q);
    let mut out = IDENTITY;
    for i in 0..3 {
        for j in 0..3 {
            out[i * 4 + j] = m.col(j)[i];
        }
        out[i * 4 + 3] = a[i];
    }
    Some(out)
}
