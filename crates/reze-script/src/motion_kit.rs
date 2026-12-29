//! Joints of a file taken in with `use`. Every piece of such a file remembers its part, and where
//! it has been moved since. When the shape is shown or put on a part, its joints, drives, pins,
//! rams, contacts, sockets and clips come along to that place.

use std::rc::Rc;

use glam::{DMat3, DQuat, DVec3};
use serde_json::{json, Value};

use super::*;
use crate::eval::{split, Mat};

/// Everything that moves in one file.
pub struct Kit {
    motion: Motion,
    label: String,
}

/// The part a piece belongs to.
#[derive(Clone)]
pub struct Rig {
    pub kit: Rc<Kit>,
    pub body: usize,
    /// Where the file stands now.
    pub place: Mat,
    /// Bent since, so the joints no longer fit.
    pub bent: bool,
    pub alias: Option<Rc<str>>,
}

impl Rig {
    /// The same part of the same copy.
    pub fn same(&self, o: &Rig) -> bool {
        self.body == o.body
            && Rc::ptr_eq(&self.kit, &o.kit)
            && self.alias == o.alias
            && self.bent == o.bent
            && self.place.iter().zip(&o.place).all(|(a, b)| (a - b).abs() < 1e-7)
    }
}

/// One placed copy of a kit, with the new number of each of its parts.
pub(super) struct Copy {
    kit: Rc<Kit>,
    place: Mat,
    alias: Option<Rc<str>>,
    parent: usize,
    map: Vec<usize>,
}

/// A part that came along: name, turning point, the part it sits on, pieces.
pub type Joined = (String, [f64; 3], String, Vec<Piece>);

impl Kit {
    /// None when nothing in the file moves or marks a place.
    pub fn new(motion: Motion, label: &str) -> Option<Rc<Kit>> {
        motion.matters().then(|| Rc::new(Kit { motion, label: label.into() }))
    }
    pub fn rig(self: &Rc<Kit>, part: &str) -> Option<Rig> {
        let body = self.motion.bodies.iter().position(|b| b.name == part)?;
        Some(Rig { kit: self.clone(), body, place: IDENTITY, bent: false, alias: None })
    }
}

/// How a placement acts on points, on turning axes and on lengths.
pub(super) struct Frame {
    place: Mat,
    /// The turn alone; for a mirrored copy the one that keeps every angle's sign.
    spin: DMat3,
    pub line: DMat3,
    pub unit: f64,
}
impl Frame {
    fn new(m: &Mat) -> Option<Frame> {
        let (_, scale, _) = split(m)?;
        let unit = scale[0];
        if scale.iter().any(|s| (s / unit - 1.0).abs() > 1e-6) {
            return None;
        }
        let line = DMat3::from_cols_array(&[m[0], m[4], m[8], m[1], m[5], m[9], m[2], m[6], m[10]]) * (1.0 / unit);
        Some(Frame { place: *m, spin: line * line.determinant().signum(), line, unit })
    }
    pub fn at(&self, p: DVec3) -> DVec3 {
        let m = &self.place;
        self.line * p * self.unit + DVec3::new(m[3], m[7], m[11])
    }
}

fn read(v: &Value) -> DVec3 {
    let n = |k: usize| v[k].as_f64().unwrap_or_default();
    DVec3::new(n(0), n(1), n(2))
}

impl Motion {
    pub fn matters(&self) -> bool {
        // `part X on Y` is written down even without a joint, so the check can see that it is held
        !self.sockets.is_empty()
            || !self.touch.is_empty()
            || !self.flexes.is_empty()
            || !self.clips.is_empty()
            || self.bodies.iter().any(|b| b.kind != "none" || b.parent.is_some())
    }
    fn moves(&self, i: usize) -> bool {
        !matches!(self.bodies[i].kind, "none" | "fixed")
            || self.flexes.iter().any(|f| f.part == i)
            || self.bodies[i].parent.is_some_and(|p| self.moves(p))
    }
    fn free_name(&self, alias: Option<&str>, name: &str) -> String {
        let name = alias.map_or(name.to_string(), |a| format!("{a}_{name}"));
        let used = |n: &str| self.bodies.iter().any(|b| b.name == n) || self.sockets.iter().any(|s| s.0 == n);
        if !used(&name) {
            return name;
        }
        (2..).map(|k| format!("{name}_{k}")).find(|n| !used(n)).unwrap_or(name)
    }

    /// Takes the joints out of a shape that is about to stand on part `on`. Gives back the pieces
    /// that stay on it and the parts that move by themselves, parents first.
    pub fn take_in(&mut self, pieces: &[Piece], on: usize, line: usize) -> Res<(Vec<Piece>, Vec<Joined>)> {
        let mut stay = Vec::new();
        let mut parts: Vec<(usize, Vec<Piece>)> = Vec::new();
        for p in pieces {
            let mut piece = p.clone();
            let Some(rig) = piece.rig.take() else {
                stay.push(piece);
                continue;
            };
            let known = self.copies.iter().position(|c| {
                Rc::ptr_eq(&c.kit, &rig.kit)
                    && c.parent == on
                    && c.alias == rig.alias
                    && c.place.iter().zip(&rig.place).all(|(a, b)| (a - b).abs() < 1e-7)
            });
            let k = match known {
                Some(k) => k,
                None => {
                    let frame = Frame::new(&rig.place).filter(|_| !rig.bent).ok_or_else(|| {
                        format!(
                            "line {line}: '{0}' has joints, and they can't follow a bend or an uneven scale. Bend the shapes inside {0}.rz, or drop the joints: {0} |> still()",
                            rig.kit.label
                        )
                    })?;
                    let map = self.copy(&rig, &frame, on, line)?;
                    self.copies.push(Copy { kit: rig.kit.clone(), place: rig.place, alias: rig.alias.clone(), parent: on, map });
                    let c = self.copies.len() - 1;
                    for (i, &b) in self.copies[c].map.iter().enumerate() {
                        if rig.kit.motion.moves(i) {
                            parts.push((b, Vec::new()));
                        }
                    }
                    c
                }
            };
            let b = self.copies[k].map[rig.body];
            if rig.bent && b != on {
                return Err(format!("line {line}: '{}' was bent, which its joint can't follow; bend it inside its own file", self.bodies[b].name));
            }
            if b == on {
                stay.push(piece);
            } else if let Some(p) = parts.iter_mut().find(|p| p.0 == b) {
                p.1.push(piece);
            } else {
                parts.push((b, vec![piece]));
            }
        }
        let parts = parts
            .into_iter()
            .map(|(b, pieces)| {
                let body = &self.bodies[b];
                let up = body.parent.map_or(String::new(), |p| self.bodies[p].name.clone());
                (body.name.clone(), body.pivot.to_array(), up, pieces)
            })
            .collect();
        Ok((stay, parts))
    }

    fn copy(&mut self, rig: &Rig, f: &Frame, on: usize, line: usize) -> Res<Vec<usize>> {
        let (kit, alias) = (rig.kit.clone(), rig.alias.as_deref());
        let from = &kit.motion;
        let first_scope = self.scopes.len();
        let mut map: Vec<usize> = Vec::new();
        for (i, b) in from.bodies.iter().enumerate() {
            if !from.moves(i) {
                map.push(on);
                continue;
            }
            let name = self.free_name(alias, &b.name);
            map.push(self.bodies.len());
            self.scopes[0].names.push((name.clone(), self.bodies.len()));
            self.bodies.push(Body {
                name,
                parent: Some(b.parent.map_or(on, |p| map[p])),
                pivot: f.at(b.pivot),
                kind: b.kind,
                ride: b.ride.as_ref().map(|r| r.seen(f.line * f.unit)),
                axis: if b.kind == "slide" { f.line * b.axis * f.unit } else { f.spin * b.axis },
                range: b.range,
                lever: b.lever * f.unit,
                unit: b.unit * f.unit,
                spin: f.spin * b.spin,
                scope: first_scope + b.scope,
            });
        }
        for s in &from.scopes {
            let names = s.names.iter().map(|(n, i)| (n.clone(), map[*i])).collect();
            let label = if s.label.is_empty() { kit.label.clone() } else { s.label.clone() };
            self.scopes.push(Scope { home: s.home, names, line, label });
        }
        for (rule, _) in &from.rules {
            let rule = match rule {
                Rule::Drive(i, x, deps, scope) => {
                    let deps = deps.iter().map(|(n, d)| (n.clone(), map[*d])).collect();
                    Rule::Drive(map[*i], x.clone(), deps, first_scope + scope)
                }
                Rule::Pin(a, b, at) => Rule::Pin(map[*a], map[*b], f.at(*at)),
                Rule::Ram(a, b) => Rule::Ram(map[*a], map[*b]),
                Rule::Track(i, first, route) => Rule::Track(map[*i], map[*first], route.seen(f)),
            };
            let moved = match &rule {
                Rule::Drive(i, ..) => vec![*i],
                Rule::Pin(a, b, _) | Rule::Ram(a, b) => vec![*a, *b],
                Rule::Track(_, first, route) => (*first..first + route.count).collect(),
            };
            self.owner.extend(moved.into_iter().map(|i| (i, self.rules.len())));
            self.rules.push((rule, line));
        }
        for x in &from.flexes {
            let ends = x.ends.map(|(i, at)| (map[i], f.at(at)));
            self.flexes.push(Flex { part: map[x.part], ends, even: x.even });
        }
        let find = |v: &Value| from.bodies.iter().position(|b| Some(b.name.as_str()) == v.as_str()).unwrap_or(0);
        for t in &from.touch {
            let (a, b) = (find(&t["a"]), find(&t["b"]));
            let (x, y) = (map[a], map[b]);
            if x == y {
                continue;
            }
            let mut n = json!({"a": self.bodies[x].name, "b": self.bodies[y].name});
            if t["near"].is_array() {
                n["on"] = json!(self.bodies[map[find(&t["on"])]].name);
                n["near"] = arr(f.at(read(&t["near"])));
                n["within"] = json!(neat(t["within"].as_f64().unwrap_or_default() * f.unit));
                if t["axis"].is_array() {
                    n["axis"] = arr(f.spin * read(&t["axis"]));
                }
            } else if x == on || y == on {
                // the other part is now a piece of something bigger: only allow it where it was
                let m = if x == on { b } else { a };
                n["on"] = json!(self.bodies[map[m]].name);
                n["near"] = arr(f.at(from.bodies[m].pivot));
                n["within"] = json!(neat(from.bodies[m].lever * f.unit));
            }
            self.touch.push(n);
        }
        let name = |v: &Value| self.bodies[map[find(v)]].name.clone();
        let long = |v: &Value| v.as_f64().map(|n| neat(n * f.unit));
        let pins = from.pins.iter().map(|p| json!({"a": name(&p["a"]), "b": name(&p["b"]), "at": arr(f.at(read(&p["at"])))}));
        self.pins.extend(pins);
        let rams = from.rams.iter().map(|p| json!({"a": name(&p["a"]), "b": name(&p["b"]), "min": long(&p["min"]), "max": long(&p["max"])}));
        self.rams.extend(rams);
        for (n, node) in &from.sockets {
            let old = find(&node["parent"]);
            let on = &self.bodies[map[old]];
            let at = f.at(read(&node["translation"]) + from.bodies[old].pivot) - on.pivot;
            let q = &node["rotation"];
            let q = DQuat::from_xyzw(q[0].as_f64().unwrap_or(0.0), q[1].as_f64().unwrap_or(0.0), q[2].as_f64().unwrap_or(0.0), q[3].as_f64().unwrap_or(1.0));
            let q = if f.line.determinant() > 0.0 {
                DQuat::from_mat3(&f.line) * q
            } else {
                // a mirrored socket can only keep the way it faces
                DQuat::from_rotation_arc(DVec3::Z, (f.line * (q * DVec3::Z)).normalize())
            };
            let id = self.free_name(alias, n);
            let node = json!({"op": "create_node", "id": id, "parent": on.name, "translation": arr(at), "rotation": q.to_array().map(neat)});
            self.sockets.push((id, node));
        }
        for c in &from.clips {
            let name = alias.map_or(c.name.clone(), |a| format!("{a}_{}", c.name));
            let source = Some(Rc::as_ptr(&kit) as usize);
            let parts = c.parts.iter().map(|(s, t)| (first_scope + s, t.clone()));
            match self.clips.iter_mut().find(|o| o.name == name) {
                // every copy of the file plays in the same clip
                Some(o) if o.source == source => o.parts.extend(parts),
                // the script's own clip wins
                Some(o) if o.source.is_none() => {}
                Some(_) => {
                    return Err(format!(
                        "line {line}: two files both have a clip '{name}'; give one of them its own name: use \"{}.rz\" as other",
                        kit.label
                    ))
                }
                None => self.clips.push(ClipLine {
                    name,
                    length: (first_scope + c.length.0, c.length.1.clone()),
                    repeats: c.repeats,
                    parts: parts.collect(),
                    line,
                    source,
                }),
            }
        }
        Ok(map)
    }
}
