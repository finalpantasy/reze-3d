//! Placing by contact, and things that are not solids: mounting points, lights and cameras.

use glam::{DMat3, DQuat, DVec3};
use reze_scene::spatial::touch::Solid;
use serde_json::{json, Value};

use super::ask::{outside, show, Args};
use super::{
    color, names, neat, times, Mat, Piece, Res, Run, Shape, Val, ANGLE, IDENTITY, LENGTH, PLAIN,
};

const SIDES: &str = "up, down, left (+x), right (-x), front (+z) or back (-z)";
/// Room left while testing for overlap, so touching sides do not count.
const SLACK: f64 = 1e-4;

pub fn ivec(p: [f64; 3]) -> DVec3 {
    DVec3::from_array(p)
}

pub fn side(word: &str) -> Option<DVec3> {
    Some(match word {
        "up" | "top" | "+y" => DVec3::Y,
        "down" | "bottom" | "-y" => DVec3::NEG_Y,
        "left" | "+x" => DVec3::X,
        "right" | "-x" => DVec3::NEG_X,
        "front" | "forward" | "+z" => DVec3::Z,
        "back" | "backward" | "-z" => DVec3::NEG_Z,
        _ => return None,
    })
}

pub fn dir(v: &Val) -> Res<DVec3> {
    match v {
        Val::Text(s) => side(s).ok_or(format!("I don't know the direction \"{s}\"; use {SIDES}")),
        Val::Spot(p, ..) => ivec(*p).try_normalize().ok_or("a direction can't be [0, 0, 0]".into()),
        _ => Err(format!("a direction is {SIDES}, or [x, y, z]")),
    }
}

pub fn side_text(d: DVec3) -> String {
    let words = ["up", "down", "left", "right", "front", "back"];
    match words.iter().find(|w| side(w).is_some_and(|s| s.dot(d) > 0.99999)) {
        Some(w) => w.to_string(),
        None => format!("along [{:.3}, {:.3}, {:.3}]", d.x, d.y, d.z),
    }
}

/// + and - between points, and points times numbers.
pub fn spot_math(op: &str, a: &Val, b: &Val) -> Option<Res<Val>> {
    use Val::{Num, Spot, Text};
    Some(match (a, b) {
        (Text(a), Text(b)) if op == "==" => Ok(Val::Bool(a == b)),
        (Spot(p, d, _), Spot(q, e, _)) => match op {
            "+" | "-" if d == e => {
                let s = if op == "+" { 1.0 } else { -1.0 };
                Ok(Spot([0, 1, 2].map(|i| p[i] + s * q[i]), *d, None))
            }
            "+" | "-" => Err(format!("can't use '{op}' between two points of different units")),
            _ => Err(format!("'{op}' doesn't work between points")),
        },
        (Spot(p, d, _), Num(n, e)) | (Num(n, e), Spot(p, d, _)) if op == "*" => {
            Ok(Spot(p.map(|x| x * n), (d.0 + e.0, d.1 + e.1), None))
        }
        (Spot(p, d, _), Num(n, e)) if op == "/" && *n != 0.0 => {
            Ok(Spot(p.map(|x| x / n), (d.0 - e.0, d.1 - e.1), None))
        }
        // `0m - p` turns a point around, as it does a length
        (Num(n, e), Spot(p, d, _)) if op == "-" && *n == 0.0 && e == d => Ok(Spot(p.map(|x| -x), *d, None)),
        (Spot(..), _) | (_, Spot(..)) => Err(format!(
            "'{op}' doesn't work here; a point takes another point: p + [0m, 5cm, 0m]"
        )),
        _ => return None,
    })
}

fn moving(d: DVec3) -> Mat {
    [1., 0., 0., d.x, 0., 1., 0., d.y, 0., 0., 1., d.z]
}

/// Turns by `r` about `about`, then takes that point to `to`.
pub fn turning(r: DMat3, about: DVec3, to: DVec3) -> Mat {
    let t = to - r * about;
    let (x, y, z) = (r.x_axis, r.y_axis, r.z_axis);
    [x.x, y.x, z.x, t.x, x.y, y.y, z.y, t.y, x.z, y.z, z.z, t.z]
}

/// A frame whose first axis is `n` and whose second is as close to `up` as it can be.
fn frame(n: DVec3, up: DVec3, other: DVec3) -> DMat3 {
    let flat = |v: DVec3| (v - n * v.dot(n)).try_normalize().filter(|_| v.cross(n).length() > 0.05);
    let q = flat(up).or(flat(other)).unwrap_or(n.any_orthonormal_vector());
    DMat3::from_cols(n, q, n.cross(q))
}

fn all(s: &[Piece], m: &Mat) -> Val {
    Val::Shape(s.iter().map(|p| p.moved(m)).collect::<Vec<_>>().into())
}

fn is_mount(p: &Piece) -> Option<&str> {
    p.extra.as_ref()?["mount"].as_str()
}

fn bare(s: &[Piece]) -> Shape {
    s.iter().filter(|p| is_mount(p).is_none()).cloned().collect::<Vec<_>>().into()
}

pub(super) fn marker(what: Value, place: Mat) -> Piece {
    Piece { place, extra: Some(what.into()), ..Piece::new(Value::Null, [0.0; 3], [0.0; 3]) }
}

fn axis(m: &Mat, k: usize) -> DVec3 {
    DVec3::new(m[k], m[4 + k], m[8 + k]).normalize_or(DVec3::Y)
}

/// Overlaps for real, not just side by side.
fn overlaps(part: &Solid, target: &Solid) -> bool {
    let mid = (part.min + part.max) / 2.0;
    let k = (part.max - part.min).map(|e| (1.0 - 2e-5 / e.max(1e-12)).max(0.9));
    part.mapped(|p| mid + (p - mid) * k).distance(target).0 == 0.0
}

/// A light or camera as the scene takes it.
pub struct Attached {
    pub name: String,
    pub at: [f64; 3],
    pub turn: [f64; 4],
    pub command: Value,
}

impl Piece {
    /// The light or camera this piece is, if it is one.
    pub fn attached(&self) -> Option<Attached> {
        let what = self.extra.as_ref()?;
        let m = &self.place;
        let (kind, look, up) = if what["camera"].is_object() {
            ("camera", axis(m, 2), axis(m, 1))
        } else if what["light"].is_object() {
            ("light", -axis(m, 1), axis(m, 2))
        } else {
            return None;
        };
        let f = frame(-look, up, DVec3::X);
        // node axes: z = away from the view, y = up
        let r = DMat3::from_cols(f.y_axis.cross(f.x_axis), f.y_axis, f.x_axis);
        let q = DQuat::from_mat3(&r).normalize();
        let q = if q.w < 0.0 { -q } else { q };
        Some(Attached {
            name: self.names.last().cloned().unwrap_or(kind.into()),
            at: [m[3], m[7], m[11]].map(neat),
            turn: q.to_array().map(neat),
            command: json!({"op": format!("attach_{kind}"), kind: what[kind]}),
        })
    }
}

impl Run {
    pub(super) fn arrange(&mut self, name: &str, mut a: Args) -> Res<Val> {
        match name {
            "place" => self.place(a),
            "mount" => {
                let s = a.shape(0)?;
                let word = a.text_or(1)?.unwrap_or("bottom".into());
                let d = side(&word).ok_or(format!("mount: which side touches? \"{word}\" is none of {SIDES}"))?;
                let flat = d.y != 0.0;
                let up = if flat { DVec3::Z } else { DVec3::Y };
                let f = frame(-d, up, DVec3::X);
                // y points out of the surface, z is the way that stays up (or to the front)
                let r = DMat3::from_cols(f.x_axis.cross(f.y_axis), f.x_axis, f.y_axis);
                let mut out = bare(&s).to_vec();
                let kind = if flat { "flat" } else { "upright" };
                out.push(marker(json!({"mount": kind}), turning(r, DVec3::ZERO, DVec3::ZERO)));
                Ok(Val::Shape(out.into()))
            }
            "slide" | "rest_on" => {
                let drop = name == "rest_on";
                let s = bare(&a.shape(0)?);
                let d = if drop { DVec3::NEG_Y } else { a.dir(1)? };
                let (to, gap) = if drop { (1, 2) } else { (2, 3) };
                let to = a.shape(to)?;
                let gap = a.num_or(gap, LENGTH, 0.0)?;
                let (part, target) = (self.ask.solid(&s)?, self.ask.solid(&to)?);
                let mut start = 0.0;
                if drop || overlaps(&part, &target) {
                    // begin on the near side of everything
                    let front = |s: &Solid, d: DVec3| s.max.dot(d.max(DVec3::ZERO)) + s.min.dot(d.min(DVec3::ZERO));
                    start = -front(&part, d) - front(&target, -d);
                }
                let from = part.mapped(|p| p + d * start);
                let Some(t) = from.travel(d, &target) else {
                    return Err(format!(
                        "{name}: going {} the part never meets the shape. The part reaches from {} to {}, the shape from {} to {}; line them up first, for example with align(part, shape, \"center\")",
                        side_text(d), show(part.min), show(part.max), show(target.min), show(target.max)
                    ));
                };
                Ok(all(&s, &moving(d * (start + t - gap))))
            }
            "align" => {
                let s = a.shape(0)?;
                let to = a.shape(1)?;
                let words = a.text(2)?;
                let inset = a.num_or(3, LENGTH, 0.0)?;
                let (b, t) = (self.ask.bounds(&s)?, self.ask.bounds(&to)?);
                let mut d = [None; 3];
                let mut center = false;
                for w in words.split([' ', ',']).filter(|w| !w.is_empty()) {
                    let middle = |i: usize| (t.lo[i] + t.hi[i] - b.lo[i] - b.hi[i]) / 2.0;
                    let (i, v) = match w {
                        "center" | "middle" => {
                            center = true;
                            continue;
                        }
                        "center_x" => (0, middle(0)),
                        "center_y" => (1, middle(1)),
                        "center_z" => (2, middle(2)),
                        _ => {
                            let s = side(w).ok_or(format!(
                                "align: I don't know \"{w}\"; use left, right, top, bottom, front, back, center, center_x, center_y or center_z"
                            ))?;
                            let i = (0..3).find(|&i| s[i] != 0.0).unwrap_or(0);
                            (i, if s[i] > 0.0 { t.hi[i] - b.hi[i] - inset } else { t.lo[i] - b.lo[i] + inset })
                        }
                    };
                    if d[i].replace(v).is_some() {
                        return Err(format!("align: \"{words}\" asks for two places in one direction"));
                    }
                }
                let d = [0, 1, 2].map(|i| {
                    let mid = (t.lo[i] + t.hi[i] - b.lo[i] - b.hi[i]) / 2.0;
                    d[i].unwrap_or(if center { mid } else { 0.0 })
                });
                Ok(all(&s, &moving(ivec(d))))
            }
            "stack" => {
                let n = a.v.len() - 2;
                let d = a.dir_or(n)?.unwrap_or(DVec3::Y);
                let gap = a.num_or(n + 1, LENGTH, 0.0)?;
                if n < 2 {
                    return Err("stack needs two or more shapes: stack(a, b, c, toward: \"up\", gap: 1cm)".into());
                }
                let mut pile: Shape = bare(&a.shape(0)?);
                for i in 1..n {
                    let next = bare(&a.shape(i)?);
                    let (part, target) = (self.ask.solid(&next)?, self.ask.solid(&pile)?);
                    let front = |s: &Solid, d: DVec3| s.max.dot(d.max(DVec3::ZERO)) + s.min.dot(d.min(DVec3::ZERO));
                    let start = front(&target, d) + front(&part, -d);
                    let from = part.mapped(|p| p + d * start);
                    let t = from.travel(-d, &target).ok_or(format!(
                        "stack: shape {} is not in line with the ones before it; use align(.., \"center\") first", i + 1
                    ))?;
                    let mut both = pile.to_vec();
                    let m = moving(d * (start - t + gap));
                    both.extend(next.iter().map(|p| p.moved(&m)));
                    pile = both.into();
                }
                Ok(Val::Shape(pile))
            }
            "aim" => {
                let s = a.shape(0)?;
                let (from, to) = (a.point(1)?, a.point(2)?);
                let y = (to - from).try_normalize().ok_or("aim: 'from' and 'to' are the same point")?;
                let r = DMat3::from_cols(DVec3::Y, DVec3::Z, DVec3::X);
                let f = frame(y, DVec3::Z, DVec3::NEG_Y) * r.transpose();
                Ok(all(&s, &turning(f, DVec3::ZERO, from)))
            }
            "name" => {
                let s = a.shape(0)?;
                let mut n = a.text(1)?;
                if n.is_empty() || n.contains(['*', '?', ',']) {
                    return Err("name: a name needs letters, without * ? or a comma".into());
                }
                if !matches!(a.v[2], Val::Unset) {
                    n = format!("{n}_{}", a.num(2, PLAIN)?);
                }
                Ok(Val::Shape(s.iter().map(|p| p.named(&n)).collect::<Vec<_>>().into()))
            }
            "pick" | "without" => {
                let s = a.shape(0)?;
                Ok(Val::Shape(names::pick(&s, &a.text(1)?, name == "pick")?.into()))
            }
            "coil" => {
                let (r, wire, h) = (a.num(0, LENGTH)?, a.num(1, LENGTH)?, a.num(2, LENGTH)?);
                let (turns, sides) = (a.num(3, PLAIN)?, a.num_or(4, PLAIN, 12.0)?);
                let strands = a.num_or(5, PLAIN, 1.0)?;
                if !(1.0..=12.0).contains(&strands) || strands.fract() != 0.0 {
                    return Err("coil: strands is a whole number from 1 to 12".into());
                }
                if wire <= 0.0 || r <= wire || h < 0.0 || !(0.01..=2000.0).contains(&turns) {
                    return Err("coil needs a wire thinner than the radius, a height and 0.01 to 2000 turns".into());
                }
                let o = r + wire;
                if strands > 1.0 {
                    // laid rope: thinner strands that turn round each other once every 7 radii
                    let tau = std::f64::consts::TAU;
                    let lays = (r * tau * turns / (wire * 7.0)).round().max(1.0);
                    let steps = (lays * 10.0).max(turns * 32.0).ceil() as usize;
                    let part = (std::f64::consts::PI / strands).sin();
                    let thin = wire * part / (1.0 + part);
                    let off = wire - thin;
                    let made = (0..strands as usize).map(|k| {
                        let path = (0..=steps)
                            .map(|i| {
                                let t = i as f64 / steps as f64;
                                let (s, c) = (t * turns * tau).sin_cos();
                                let (up, away) = (t * lays * tau + k as f64 / strands * tau).sin_cos();
                                let r = r + off * away;
                                [r * c, h * t + off * up, -r * s].map(neat)
                            })
                            .collect();
                        // a little thicker, so neighbors press into each other
                        tube(path, thin * 1.12, sides, [-o, -wire, -o], [o, h + wire, o])
                    });
                    return Ok(Val::Shape(made.collect::<Vec<_>>().into()));
                }
                let steps = (turns * 32.0).ceil() as usize;
                let path: Vec<[f64; 3]> = (0..=steps)
                    .map(|i| {
                        let t = i as f64 / steps as f64;
                        let (s, c) = (t * turns * std::f64::consts::TAU).sin_cos();
                        [r * c, h * t, -r * s].map(neat)
                    })
                    .collect();
                Ok(Val::Shape(vec![tube(path, wire, sides, [-o, -wire, -o], [o, h + wire, o])].into()))
            }
            "strand" => {
                let r = a.num(0, LENGTH)?;
                let (from, to) = (a.point(1)?, a.point(2)?);
                let sag = a.num_or(3, LENGTH, 0.0)?;
                if r <= 0.0 || from.distance(to) < r {
                    return Err("strand needs a radius and two points apart".into());
                }
                let steps = if sag == 0.0 { 1 } else { 24 };
                let path: Vec<[f64; 3]> = (0..=steps)
                    .map(|i| {
                        let t = i as f64 / steps as f64;
                        (from.lerp(to, t) - DVec3::Y * (4.0 * sag * t * (1.0 - t))).to_array().map(neat)
                    })
                    .collect();
                let pad = DVec3::splat(r);
                let low = DVec3::Y * sag.max(0.0);
                let high = DVec3::Y * (-sag).max(0.0);
                Ok(Val::Shape(vec![tube(
                    path, r, if r < 0.008 { 8.0 } else { 16.0 },
                    (from.min(to) - pad - low).to_array(),
                    (from.max(to) + pad + high).to_array(),
                )].into()))
            }
            "bulb" | "spot_light" | "sun" => light(name, a),
            "camera" => {
                let (from, to) = (a.point(0)?, a.point(1)?);
                let angle = a.num_or(2, ANGLE, 40f64.to_radians())?;
                let title = a.text_or(3)?;
                let z = (to - from).try_normalize().ok_or("camera: 'from' and 'to' are the same point")?;
                if !(0.01..3.1).contains(&angle) {
                    return Err("camera: the angle must be from 1 to 177 degrees".into());
                }
                let f = frame(z, DVec3::Y, DVec3::NEG_Z);
                let r = DMat3::from_cols(f.y_axis.cross(f.x_axis), f.y_axis, f.x_axis);
                let far = (from.distance(to) * 20.0).max(100.0);
                let what = json!({"camera": {"yfov": neat(angle), "near": 0.05, "far": neat(far)}});
                let p = marker(what, turning(r, DVec3::ZERO, from));
                Ok(Val::Shape(vec![title.map_or(p.clone(), |t| p.named(&t))].into()))
            }
            _ => Err(format!("I don't know how to '{name}'")),
        }
    }

    fn place(&mut self, mut a: Args) -> Res<Val> {
        let whole = a.shape(0)?;
        let on = a.shape(1)?;
        let at = a.take(2);
        let facing = a.dir_or(3)?;
        let gap = a.num_or(4, LENGTH, 0.0)?;
        let turn = a.num_or(5, ANGLE, 0.0)?;
        let by = a.text_or(6)?;
        let target = self.ask.solid(&on)?;

        // the point on the surface and the way it faces there
        let (point, own) = match &at {
            Val::Unset => ((target.min + target.max) / 2.0, None),
            Val::Spot(p, d, out) if *d == LENGTH => (ivec(*p), out.map(ivec)),
            _ => return Err("place: 'at' is a point such as [1m, 1.2m, 0m], on(..) or spot(..)".into()),
        };
        let facing = facing.or(if matches!(at, Val::Unset) { Some(DVec3::Y) } else { None });
        let (p, n) = match (own, facing) {
            (Some(n), None) => (point, n),
            (_, Some(f)) => target.ray(outside(&target, point, f), -f).ok_or_else(|| format!(
                "place: at {} there is no surface facing {}; the shape reaches from {} to {}",
                show(point), side_text(f), show(target.min), show(target.max)
            ))?,
            (None, None) => target.nearest(point).ok_or("place: the shape has no surface")?,
        };

        // the side of the part that goes on the surface
        let mount = whole.iter().find(|p| is_mount(p).is_some()).filter(|_| by.is_none());
        let s = bare(&whole);
        let (c, out, up, flat) = match mount {
            Some(m) => {
                let flat = is_mount(m) == Some("flat");
                (DVec3::new(m.place[3], m.place[7], m.place[11]), axis(&m.place, 1), axis(&m.place, 2), flat)
            }
            None => {
                let word = by.unwrap_or("bottom".into());
                let d = side(&word).ok_or(format!("place: 'by' is the side that touches: {SIDES}"))?;
                let b = self.ask.bounds(&s)?;
                let c = (ivec(b.lo) + ivec(b.hi)) / 2.0 + d * (ivec(b.hi) - ivec(b.lo)) / 2.0;
                (c, -d, if d.y != 0.0 { DVec3::Z } else { DVec3::Y }, d.y != 0.0)
            }
        };
        let goal = if flat { frame(n, DVec3::Z, DVec3::NEG_Y) } else { frame(n, DVec3::Y, DVec3::NEG_Z) };
        let own = frame(out, up, DVec3::X);
        let r = DMat3::from_axis_angle(n, turn) * goal * own.transpose();
        let m = turning(r, c, p);

        // then slide it until it really touches
        let part = self.ask.solid(&s)?.mapped(|q| DVec3::new(
            m[0] * q.x + m[1] * q.y + m[2] * q.z + m[3],
            m[4] * q.x + m[5] * q.y + m[6] * q.z + m[7],
            m[8] * q.x + m[9] * q.y + m[10] * q.z + m[11],
        ));
        let reach = (part.max - part.min).length() + (target.max - target.min).length();
        let mut lift = SLACK;
        let mut test = part.mapped(|q| q + n * lift);
        let sunk = overlaps(&test, &target);
        if sunk && mount.is_some() {
            // made to go into the surface, like a bolt
            return Ok(all(&s, &times(&moving(n * gap), &m)));
        }
        while lift < reach && overlaps(&test, &target) {
            lift *= 2.0;
            test = part.mapped(|q| q + n * lift);
        }
        let t = test.travel(-n, &target).ok_or("place: the part is clear of the shape there; is the point at the very edge?")?;
        Ok(all(&s, &times(&moving(n * (lift - t + gap)), &m)))
    }
}

fn tube(path: Vec<[f64; 3]>, r: f64, sides: f64, lo: [f64; 3], hi: [f64; 3]) -> Piece {
    let sides = sides.clamp(3.0, 256.0) as u32;
    Piece::new(
        json!({"op": "tube", "path": path, "radii": [neat(r)], "radial_segs": sides, "cap_ends": true}),
        lo,
        hi,
    )
}

/// Lights start at the origin and shine down, or go from one point to another.
fn light(name: &str, mut a: Args) -> Res<Val> {
    let c = color(&a.text(0)?, true).map_err(|e| format!("{name}: {e}"))?;
    let power = a.num(1, PLAIN)?;
    if power < 0.0 {
        return Err(format!("{name}: the power can't be negative"));
    }
    let pi = std::f64::consts::PI;
    let (kind, aim) = match name {
        "bulb" => ("point", 9),
        "sun" => ("directional", 2),
        _ => ("spot", 4),
    };
    let mut l = json!({"kind": kind, "color": c, "intensity": neat(power)});
    if name == "bulb" {
        l["intensity"] = json!(neat(power / (4.0 * pi)));
    }
    if name == "spot_light" {
        let half = a.num_or(2, ANGLE, pi / 3.0)? / 2.0;
        if !(0.005..=pi / 2.0).contains(&half) {
            return Err("spot_light: the angle must be from 1 to 180 degrees".into());
        }
        l["outer"] = json!(neat(half));
        l["inner"] = json!(neat(half * 0.7));
        l["intensity"] = json!(neat(power / (2.0 * pi * (1.0 - half.cos()))));
    }
    let range = if name == "bulb" { 2 } else { 3 };
    if name != "sun" && !matches!(a.v[range], Val::Unset) {
        let r = a.num(range, LENGTH)?;
        if r <= 0.0 {
            return Err(format!("{name}: the range must be more than zero"));
        }
        l["range"] = json!(neat(r));
    }
    let (from, to) = (a.point_or(aim)?, a.point_or(aim + 1)?);
    let place = match (from, to) {
        (None, None) => IDENTITY,
        (Some(from), None) => moving(from),
        (from, Some(to)) => {
            let from = from.unwrap_or(DVec3::ZERO);
            let d = (to - from).try_normalize().ok_or(format!("{name}: 'from' and 'to' are the same point"))?;
            let f = frame(-d, DVec3::Z, DVec3::Y);
            turning(DMat3::from_cols(f.x_axis.cross(f.y_axis), f.x_axis, f.y_axis), DVec3::ZERO, from)
        }
    };
    Ok(Val::Shape(vec![marker(json!({"light": l}), place)].into()))
}

