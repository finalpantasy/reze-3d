//! Paint in words: masks say where, `coat(mask, look)` lays any look there.
//!
//! A mask is written in the coordinates the shape has at that moment and stays with the paint when
//! the shape is moved later.

use std::rc::Rc;

use glam::DVec3;
use serde_json::{json, Value};

use super::ask::show;
use super::place::dir;
use super::{color, dim_name, neat, times, Env, Expr, Look, Mat, Out, Piece, Res, Run, Shape, Val, IDENTITY, LENGTH, PLAIN};
use crate::parse::{self, Kind, IT};

/// Largest part `near` takes along.
const MAX_TRIANGLES: usize = 60_000;

/// The words that make masks, with their values.
const WORDS: [(&str, &str); 11] = [
    ("ramp", "ramp(\"up\", from, to): 0 up to the first length, 1 from the second on; equal lengths make a sharp edge"),
    ("near", "near(shape, reach), near(point, point, ..., reach), near(\"edges\", reach) or near(\"hollows\", reach)"),
    ("curved", "curved(radius): bent tighter than the radius; a negative one finds hollows"),
    ("noise", "noise(size, share=0.5, soft: 0.3, seed: 1)"),
    ("stripe", "stripe(width, \"up\", height, soft: 0mm) or stripe(width, point, point, ..., soft: 0mm)"),
    ("scratch", "scratch(width, point, point, ...)"),
    ("streaks", "streaks(bolts, length, width?) or streaks(point, point, ..., length, width?)"),
    ("spots", "spots(size, gap, where?, least: size, seed: 1)"),
    ("chips", "chips(size, where?, seed: 1): flaked paint, by itself along edges in patches"),
    ("letters", "letters(\"WORDS\", height, point, \"facing\"?, up: \"up\")"),
    ("stencil", "stencil(\"WORDS\", height, point, \"facing\"?, up: \"up\")"),
];

pub(super) fn is_word(name: &str) -> bool {
    WORDS.iter().any(|w| w.0 == name)
}

fn usage(name: &str) -> &'static str {
    WORDS.iter().find(|w| w.0 == name).map_or("", |w| w.1)
}

/// Values in order, then values by name.
struct Given<'a> {
    name: &'a str,
    v: std::collections::VecDeque<Val>,
    named: Vec<(&'a str, Val)>,
}

impl Given<'_> {
    fn wrong<T>(&self, why: impl std::fmt::Display) -> Res<T> {
        Err(format!("{}: {why}. Use {}", self.name, usage(self.name)))
    }
    fn number(&self, v: Val, want: super::Dim, what: &str) -> Res<f64> {
        match v {
            Val::Num(n, _) if !n.is_finite() => self.wrong(format!("the {what} must be a real number")),
            Val::Num(n, d) if d == want || (n == 0.0 && d == PLAIN) => Ok(n),
            Val::Num(_, d) => self.wrong(format!("the {what} should be {}, not {}", dim_name(want), dim_name(d))),
            _ => self.wrong(format!("the {what} should be {}", dim_name(want))),
        }
    }
    /// The next value in order, or the one with this name.
    fn next(&mut self, what: &str) -> Option<Val> {
        if let Some(i) = self.named.iter().position(|n| n.0 == what) {
            return Some(self.named.remove(i).1);
        }
        self.v.pop_front()
    }
    fn num(&mut self, what: &str, want: super::Dim) -> Res<f64> {
        match self.next(what) {
            Some(v) => self.number(v, want, what),
            None => self.wrong(format!("the {what} is missing")),
        }
    }
    fn num_or(&mut self, what: &str, want: super::Dim, other: f64) -> Res<f64> {
        match self.next(what) {
            Some(v) => self.number(v, want, what),
            None => Ok(other),
        }
    }
    /// A value that only goes by name.
    fn by_name(&mut self, what: &str, want: super::Dim, other: f64) -> Res<f64> {
        match self.named.iter().position(|n| n.0 == what) {
            Some(i) => {
                let v = self.named.remove(i).1;
                self.number(v, want, what)
            }
            None => Ok(other),
        }
    }
    /// Points at the front of the list: `[x, y, z]`, or three lengths each.
    fn points(&mut self, keep: usize) -> Res<Vec<[f64; 3]>> {
        let mut out = Vec::new();
        loop {
            match self.v.front() {
                Some(Val::Spot(p, LENGTH, _)) => {
                    out.push(p.map(neat));
                    self.v.pop_front();
                }
                Some(Val::List(l)) if !l.is_empty() && l.iter().all(|v| matches!(v, Val::Spot(_, LENGTH, _))) => {
                    out.extend(l.iter().filter_map(|v| if let Val::Spot(p, ..) = v { Some(p.map(neat)) } else { None }));
                    self.v.pop_front();
                }
                Some(Val::Num(..)) if self.v.len() >= 3 + keep => {
                    let mut p = [0.0; 3];
                    for x in &mut p {
                        let v = self.v.pop_front().expect("counted");
                        *x = neat(self.number(v, LENGTH, "point")?);
                    }
                    out.push(p);
                }
                _ => return Ok(out),
            }
        }
    }
    fn done(&self) -> Res<()> {
        if let Some((n, _)) = self.named.first() {
            return self.wrong(format!("there is no '{n}:' here"));
        }
        if self.v.is_empty() { Ok(()) } else { self.wrong("too many values") }
    }
}

fn mask(v: Value) -> Res<Val> {
    Ok(Val::Mask(Rc::new(v)))
}

fn vec(d: DVec3) -> [f64; 3] {
    d.to_array().map(neat)
}

pub(super) fn join(op: &str, a: &Val, b: &Val) -> Option<Res<Val>> {
    use Val::{Mask, Num, Pick};
    // a loop of masks joins as one mask; two loops still make one longer list
    let ours = |v: &Val| matches!(v, Mask(_) | Pick(_)) || many(v);
    match (a, b) {
        (a, b) if many(a) && many(b) && op == "+" => return None,
        (a, b) if ours(a) && ours(b) => {}
        (Num(..), m) | (m, Num(..)) if ours(m) => {}
        (Mask(_), _) | (_, Mask(_)) => return Some(Err("a mask joins other masks: a + b either, a * b both, a - b without b, 0.5 * a fainter".into())),
        _ => return None,
    }
    // rules for faces keep their own 'and' and 'or'
    if matches!((a, b), (Pick(_), Pick(_))) && matches!(op, "and" | "or") {
        return None;
    }
    let join = || {
        if let (Num(n, d), m) | (m, Num(n, d)) = (a, b) {
            if *d != PLAIN {
                return Err(format!("a mask takes a plain number, not {}", dim_name(*d)));
            }
            let first = matches!(a, Num(..));
            return match op {
                "*" => mask(json!({"times": [neat(*n), value(m)?]})),
                "-" if first && *n == 1.0 => mask(json!({"not": value(m)?})),
                "+" => mask(raise(*n, value(m)?)),
                "-" if first => mask(json!({"not": raise(1.0 - n, value(m)?)})),
                "-" => mask(json!({"not": raise(*n, json!({"not": value(m)?}))})),
                _ => Err(format!("'{op}' doesn't join a number and a mask: 0.5 * mask fainter, 0.2 + mask stronger everywhere, 1 - mask everywhere else")),
            };
        }
        let (x, y) = (value(a)?, value(b)?);
        match op {
            "+" | "or" => mask(json!({"any": [x, y]})),
            "*" | "and" => mask(json!({"both": [x, y]})),
            "-" => mask(json!({"both": [x, {"not": y}]})),
            _ => Err(format!("'{op}' doesn't join masks: a + b either, a * b both, a - b without b, 0.5 * a fainter")),
        }
    };
    Some(join())
}

/// The mask plus a number, held to 0..1: 1 - (1 - n) * (1 - m / (1 - n)).
fn raise(n: f64, m: Value) -> Value {
    if n >= 1.0 {
        return json!("all");
    }
    if n <= 0.0 {
        // m - k is 1 - ((1 - m) + k)
        return if n == 0.0 { m } else { json!({"not": raise(-n, json!({"not": m}))}) };
    }
    json!({"not": {"times": [neat(1.0 - n), {"not": {"times": [neat(1.0 / (1.0 - n)), m]}}]}})
}

pub(super) fn not(v: &[Val]) -> Option<Res<Val>> {
    match v {
        [m @ Val::Mask(_)] => Some(value(m).and_then(|m| mask(json!({"not": m})))),
        _ => None,
    }
}

/// A list of nothing but masks, as a loop makes.
fn many(v: &Val) -> bool {
    matches!(v, Val::List(l) if !l.is_empty() && l.iter().all(|m| matches!(m, Val::Mask(_)) || many(m)))
}

/// The JSON of a mask; a list of masks is any of them. The rules that choose faces work too, where they say something about places.
fn value(v: &Val) -> Res<Value> {
    fn rule(r: &Value) -> Res<Value> {
        if r == "all" {
            return Ok(r.clone());
        }
        let (k, x) = r.as_object().and_then(|o| o.iter().next()).ok_or("")?;
        Ok(match k.as_str() {
            "facing" | "in_box" | "in_ball" => r.clone(),
            "not" => json!({"not": rule(x)?}),
            "and" | "or" => {
                let both = x.as_array().into_iter().flatten().map(rule).collect::<Res<Vec<_>>>()?;
                json!({if k == "and" { "both" } else { "any" }: both})
            }
            _ => return Err(k.clone()),
        })
    }
    match v {
        Val::Mask(m) => Ok((**m).clone()),
        Val::List(l) if many(v) => match &l[..] {
            [one] => value(one),
            l => Ok(json!({"any": l.iter().map(value).collect::<Res<Vec<_>>>()?})),
        },
        Val::Pick(r) => rule(r).map_err(|k| {
            let k = if k.is_empty() { r.to_string() } else { k };
            format!("{k} chooses whole faces, not places for paint; use near(shape, 1mm) for what is inside a shape, or facing, in_box, in_ball, ramp, near, curved, noise, stripe, streaks, spots or letters")
        }),
        _ => Err("this should be a mask such as ramp(\"up\", 1m, 1.2m), stripe(12cm, \"up\", 1m) or facing(\"+y\", 40deg)".into()),
    }
}

fn shape_step(n: &str) -> bool {
    crate::diag::SIGNATURES.iter().any(|s| s.0 == n && s.1.starts_with("shape |>"))
}

/// `paint(..) |> wear(..)` starts from the shape the coat lies on.
fn feed(x: &Expr, funcs: &dyn Fn(&str) -> bool) -> Expr {
    let Kind::Call(name, args) = &x.kind else { return x.clone() };
    let step = |n: &str| funcs(n) || shape_step(n);
    let mut args = args.clone();
    match args.first_mut().map(|a| (&a.kind, a.line)) {
        Some((Kind::Call(inner, _), _)) if step(inner) => args[0] = feed(&args[0], funcs),
        Some((Kind::Name(n), _)) if n == IT => {}
        _ => args.insert(0, Expr { kind: Kind::Name(IT.into()), line: x.line }),
    }
    Expr { kind: Kind::Call(name.clone(), args), line: x.line }
}

/// Triangles of the shapes in `near(shape, ..)`, by the name masks use for them.
pub type Held = std::collections::HashMap<String, Value>;

/// Puts the triangles into every mask that names them.
pub fn fill(v: &mut Value, held: &Held) {
    match v {
        Value::Object(o) => {
            if let Some(part) = o.get_mut("part") {
                if let Some(list) = part.get("held").and_then(Value::as_str).and_then(|name| held.get(name)) {
                    *part = list.clone();
                    return;
                }
            }
            o.values_mut().for_each(|v| fill(v, held));
        }
        Value::Array(a) => a.iter_mut().filter(|v| v.is_object() || v.is_array()).for_each(|v| fill(v, held)),
        _ => {}
    }
}

impl Run {
    /// The name the triangles of a shape are held under. Masks are copied with every coat, so they
    /// carry this name; [`fill`] puts the triangles into the finished commands.
    fn part_triangles(&mut self, name: &str, s: &Shape) -> Res<String> {
        let id = Rc::as_ptr(s) as usize;
        if let Some((_, held)) = self.ask.lists.get(&id) {
            return Ok(held.clone());
        }
        let (mut p, mut t) = (Vec::new(), Vec::new());
        let mut ids = std::collections::HashMap::new();
        self.ask.meshes(s, |c| {
            t.push(c.map(|q| {
                let key = (q * 1e5).round().as_i64vec3().to_array();
                *ids.entry(key).or_insert_with(|| {
                    p.push(vec(q));
                    p.len() - 1
                })
            }))
        })?;
        if t.len() > MAX_TRIANGLES {
            return Err(format!(
                "{name}: this part has {} triangles, at most {MAX_TRIANGLES}; a plain box or sphere in its place does as well",
                t.len()
            ));
        }
        let list = json!({"p": p, "t": t});
        // named by what it holds, so the same script gives the same names
        let mut held = format!("{:016x}", list.to_string().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
        }));
        while self.ask.held.get(&held).is_some_and(|l| *l != list) {
            held.push('_');
        }
        self.ask.held.insert(held.clone(), list);
        self.ask.lists.insert(id, (s.clone(), held.clone()));
        Ok(held)
    }

    pub(super) fn mask_word(&mut self, name: &str, v: Vec<Val>, named: Vec<(&str, Val)>) -> Res<Val> {
        let mut g = Given { name, v: v.into(), named };
        let word = |g: &Given| matches!(g.v.front(), Some(Val::Text(_)) | Some(Val::Spot(_, PLAIN, _)));
        let made = match name {
            "ramp" => {
                let d = match g.next("direction") {
                    Some(v) => dir(&v).map_err(|e| format!("ramp: {e}"))?,
                    None => return g.wrong("the direction is missing"),
                };
                let (from, to) = (g.num("from", LENGTH)?, g.num("to", LENGTH)?);
                // a falling ramp is a rising one the other way
                if to < from {
                    json!({"not": {"ramp": {"dir": vec(d), "from": neat(to), "to": neat(from)}}})
                } else {
                    json!({"ramp": {"dir": vec(d), "from": neat(from), "to": neat(to)}})
                }
            }
            "near" => {
                let to = match g.v.front() {
                    Some(Val::Shape(s)) => {
                        let s = s.clone();
                        g.v.pop_front();
                        json!({"part": {"held": self.part_triangles(name, &s)?}})
                    }
                    Some(Val::Text(t)) if t == "edges" || t == "hollows" => {
                        let t = t.clone();
                        g.v.pop_front();
                        json!(t)
                    }
                    _ => {
                        let p = g.points(1)?;
                        if p.is_empty() {
                            return g.wrong("it needs something to be near to");
                        }
                        json!({"points": p})
                    }
                };
                json!({"near": {"to": to, "reach": neat(g.num("reach", LENGTH)?)}})
            }
            "curved" => json!({"curved": {"radius": neat(g.num("radius", LENGTH)?)}}),
            "noise" => {
                let (size, share) = (g.num("size", LENGTH)?, g.num_or("share", PLAIN, 0.5)?);
                let soft = g.num_or("soft", PLAIN, 0.3)?;
                if !(0.0..=1.0).contains(&share) {
                    return g.wrong("share goes from 0 to 1");
                }
                if soft < 0.0 {
                    return g.wrong("soft cannot be less than zero");
                }
                json!({"noise": {"size": neat(size), "share": neat(share), "soft": neat(soft), "seed": g.num_or("seed", PLAIN, 1.0)?.abs() as u32}})
            }
            "stripe" | "scratch" => {
                let width = g.num("width", LENGTH)?;
                let (soft, seed) = (g.by_name("soft", LENGTH, 0.0)?, name == "scratch");
                if soft < 0.0 {
                    return g.wrong("soft cannot be less than zero");
                }
                let path = if word(&g) {
                    let d = dir(&g.v.pop_front().expect("seen")).map_err(|e| format!("{name}: {e}"))?;
                    json!({"level": {"dir": vec(d), "at": neat(g.num("height", LENGTH)?)}})
                } else {
                    let p = g.points(0)?;
                    if p.len() < 2 {
                        return g.wrong("a line needs two or more points, or a direction and a height");
                    }
                    json!({"points": p})
                };
                let (taper, rough) = if seed { (0.9, 0.7) } else { (0.0, 0.0) };
                let taper = g.by_name("taper", PLAIN, taper)?.clamp(0.0, 1.0);
                let rough = g.by_name("rough", PLAIN, rough)?.clamp(0.0, 1.0);
                json!({"stripe": {"width": neat(width), "path": path, "soft": neat(soft), "taper": neat(taper), "rough": neat(rough)}})
            }
            "streaks" => {
                let from = if let Some(Val::Shape(s)) = g.v.front() {
                    let s = s.clone();
                    g.v.pop_front();
                    let mut at = Vec::new();
                    for p in s.iter().filter(|p| p.extra.is_none()) {
                        let b = self.ask.bounds(&Rc::new(vec![p.clone()]))?;
                        at.push([0, 1, 2].map(|k| neat((b.lo[k] + b.hi[k]) / 2.0)));
                    }
                    at
                } else {
                    // lengths follow the points, so only points in brackets count here
                    let mut at = Vec::new();
                    loop {
                        match g.v.front() {
                            Some(Val::Spot(p, LENGTH, _)) => at.push(p.map(neat)),
                            Some(Val::List(l)) if l.iter().all(|p| matches!(p, Val::Spot(_, LENGTH, _))) => {
                                at.extend(l.iter().filter_map(|p| if let Val::Spot(p, ..) = p { Some(p.map(neat)) } else { None }));
                            }
                            _ => break,
                        }
                        g.v.pop_front();
                    }
                    at
                };
                if from.is_empty() {
                    return g.wrong("it needs the parts or [x, y, z] points the streaks start from");
                }
                let length = g.num("length", LENGTH)?;
                let width = g.num_or("width", LENGTH, length * 0.12)?;
                json!({"streaks": {"from": from, "length": neat(length), "width": neat(width), "seed": g.by_name("seed", PLAIN, 1.0)?.abs() as u32}})
            }
            "chips" => {
                let size = g.num("size", LENGTH)?;
                if size <= 0.0 {
                    return g.wrong("the size must be more than zero");
                }
                let seed = g.by_name("seed", PLAIN, 1.0)?.abs() as u32;
                let of = match g.next("where") {
                    Some(m) => value(&m).map_err(|e| format!("chips: {e}"))?,
                    // knocks land on edges, and not on all of them alike
                    None => {
                        let near = |reach: f64| json!({"near": {"to": "edges", "reach": neat(reach)}});
                        let patch = |size: f64, share: f64, k: u32| json!({"noise": {"size": neat(size), "share": share, "soft": 1.2, "seed": seed.wrapping_add(k)}});
                        json!({"any": [
                            {"both": [near(size * 2.5), patch(size * 14.0, 0.35, 11)]},
                            {"times": [0.55, {"both": [near(size * 0.8), patch(size * 6.0, 0.5, 12)]}]}
                        ]})
                    }
                };
                json!({"chips": {"size": neat(size), "of": of, "seed": seed}})
            }
            "spots" => {
                let (size, gap) = (g.num("size", LENGTH)?, g.num("gap", LENGTH)?);
                let least = g.by_name("least", LENGTH, size)?;
                if !(0.0..=size).contains(&least) {
                    return g.wrong("least must be between 0m and the spot size");
                }
                let seed = g.by_name("seed", PLAIN, 1.0)?.abs() as u32;
                let of = match g.next("where") {
                    Some(m) => value(&m).map_err(|e| format!("spots: {e}"))?,
                    None => json!("all"),
                };
                json!({"spots": {"size": neat(size), "gap": neat(gap), "of": of, "least": neat(least), "seed": seed}})
            }
            _ => {
                let Some(Val::Text(words)) = g.next("words") else { return g.wrong("the words go first, in quotes") };
                let height = g.num("height", LENGTH)?;
                if height <= 0.0 {
                    return g.wrong("the height must be more than zero");
                }
                let up = match g.named.iter().position(|n| n.0 == "up") {
                    Some(i) => Some(dir(&g.named.remove(i).1).map_err(|e| format!("{name}: {e}"))?),
                    None => None,
                };
                let Some(Val::Spot(at, LENGTH, normal)) = g.next("point") else {
                    return g.wrong("the middle of the words is a point: [x, y, z] or on(shape, \"-x\")");
                };
                let d = match (g.next("facing"), normal) {
                    (Some(v), _) => dir(&v).map_err(|e| format!("{name}: {e}"))?,
                    (None, Some(n)) => DVec3::from_array(n),
                    (None, None) => return g.wrong("which way does the lettering face? Add \"front\", \"+x\" ... or take the point from on(shape, \"-x\")"),
                };
                let up = up.unwrap_or(if d.y.abs() > 0.9 { DVec3::NEG_Z * d.y.signum() } else { DVec3::Y });
                if up.cross(d).length() < 0.05 {
                    return g.wrong("up runs along the facing direction");
                }
                reze_text::line(&words, height as f32, 2).map_err(|e| format!("{name}: {e}"))?;
                json!({"letters": {"text": words, "height": neat(height), "at": at.map(neat), "dir": vec(d), "up": vec(up), "stencil": name == "stencil"}})
            }
        };
        g.done()?;
        mask(made)
    }

    /// `shape |> worn(0.5, touch: mask)`: the mask of this layer says how much each place is used,
    /// a half as a rule and the whole where hands and boots go. A coat round it scales that.
    pub(super) fn worn(&mut self, v: Vec<Val>, named: Vec<(&str, Val)>) -> Res<Val> {
        let mut g = Given { name: "worn", v: v.into(), named };
        let Some(Val::Shape(s)) = g.v.pop_front() else {
            return Err("worn goes on a painted shape: shape |> worn(0.5, touch: near(handle, 2cm))".into());
        };
        let amount = match g.v.front() {
            Some(Val::Text(_)) => g.by_name("amount", PLAIN, 0.5)?,
            _ => g.num_or("amount", PLAIN, 0.5)?,
        };
        if !(0.0..=1.0).contains(&amount) {
            return g.wrong("the amount goes from 0 to 1");
        }
        let mut layer = json!({"kind": "worn", "amount": neat(amount)});
        if let Some(Val::Text(_)) = g.v.front() {
            let Some(Val::Text(hex)) = g.v.pop_front() else { unreachable!("seen") };
            layer["color"] = json!(color(&hex, false).map_err(|e| format!("worn: {e}"))?);
        }
        let copy = g.by_name("seed", PLAIN, 0.0)?;
        if !(0.0..=9999.0).contains(&copy) || copy.fract() != 0.0 {
            return g.wrong("the seed is a whole number from 0 to 9999");
        }
        let usual = match g.named.iter().position(|n| n.0 == "touch") {
            Some(i) => {
                let touch = value(&g.named.remove(i).1).map_err(|e| format!("worn: touch: {e}"))?;
                json!({"not": {"times": [0.5, {"not": touch}]}})
            }
            None => json!({"times": [0.5, "all"]}),
        };
        g.done()?;
        layer["coat"] = json!({"mask": usual});
        // a worn layer lays no look on, so its count of marks below is free to number the copy
        if copy > 0.0 {
            layer["coat"]["marks"] = json!(copy as usize);
        }
        if let Some(why) = reze_tex::worn_scans_missing() {
            self.note(format!("warning: worn goes without its scanned dirt, leaks and scratches ({why}); set REZE_SCANS to a library that has them"));
        }
        let made = crate::looks::add_finish(&mut self.looks, &s, "worn", Some(layer), None)?;
        let own = |p: &Piece| {
            let mut frames = p.frames.to_vec();
            frames.push(IDENTITY);
            Piece { frames: frames.into(), ..p.clone() }
        };
        Ok(Val::Shape(made.iter().map(own).collect::<Vec<_>>().into()))
    }

    /// `shape |> coat(mask, paint(..), depth: 0.2mm)`: the steps are done as on the whole shape and
    /// only show where the mask lets them.
    pub(super) fn coat(&mut self, args: &[Expr], env: &mut Env) -> Res<Val> {
        const USE: &str = "Use shape |> coat(mask, paint(\"#c02020\", 0.3)), with depth: 0.2mm to stand proud";
        let (named, args): (Vec<&Expr>, Vec<&Expr>) = args.iter().partition(|a| matches!(a.kind, Kind::Named(..)));
        let [shape, place, steps @ ..] = &args[..] else {
            return Err(format!("coat needs a mask and a look. {USE}"));
        };
        let Val::Shape(s) = self.eval(shape, env)? else {
            return Err(format!("coat goes on a shape. {USE}"));
        };
        let place = self.eval(place, env).map_err(|e| match &place.kind {
            // An unbound look in the mask position would otherwise report
            // that paint itself is missing an argument.
            Kind::Call(name, _) if !steps.is_empty() && shape_step(name) && !self.files[self.here].fns.contains_key(name) => {
                format!("coat takes the mask first, then the look. {USE}")
            }
            _ => e,
        })?;
        let place = value(&place).map_err(|e| format!("coat: {e}. {USE}"))?;
        if steps.is_empty() {
            return Err(format!("coat needs a look after the mask. {USE}"));
        }
        let mut depth = 0.0;
        for n in named {
            let Kind::Named(n, x) = &n.kind else { continue };
            match (n.as_str(), self.eval(x, env)?) {
                ("depth", Val::Num(d, LENGTH)) if d.abs() <= 0.05 => depth = neat(d),
                ("depth", _) => return Err(format!("coat: the depth is a length up to 5cm. {USE}")),
                _ => return Err(format!("coat has no '{n}:'. {USE}")),
            }
        }
        if let Some(p) = s.iter().find(|p| p.extra.is_none() && p.material.is_none()) {
            let b = p.bounds();
            return Err(format!("coat: paint or texture the shape first (the solid near {} has no look yet)", show((DVec3::from(b.lo) + DVec3::from(b.hi)) / 2.0)));
        }
        let steps: Vec<Expr> = {
            let f = &self.files[self.here].fns;
            steps.iter().map(|x| feed(x, &|n| f.contains_key(n))).collect()
        };
        let mut it = Val::Shape(s.clone());
        for step in &steps {
            env.push((IT.into(), it));
            let r = self.eval(step, env);
            env.pop();
            it = r?;
        }
        let Val::Shape(after) = it else { return Err(format!("coat: a step has to give a look. {USE}")) };
        if after.len() != s.len() {
            return Err("coat: the steps may change the look, not the shape".into());
        }
        let mut known: Vec<((usize, usize), (usize, usize))> = Vec::new();
        let mut out = Vec::with_capacity(s.len());
        for (p, q) in s.iter().zip(after.iter()) {
            let (Some(old), Some(new)) = (p.material, q.material) else {
                out.push(p.clone());
                continue;
            };
            let (look, more) = match known.iter().find(|k| k.0 == (old, new)) {
                Some(k) => k.1,
                None => {
                    let made = self.coated(p, old, new, &place, depth)?;
                    known.push(((old, new), made));
                    made
                }
            };
            let mut frames = p.frames.to_vec();
            frames.extend(vec![IDENTITY; more]);
            // the shape stays as it was; only its look is new
            out.push(Piece { material: Some(look), frames: frames.into(), tags: None, ..p.clone() });
        }
        Ok(Val::Shape(out.into()))
    }

    /// The look of `old` with `new` on top where the mask is, and how many layers that added.
    fn coated(&mut self, p: &Piece, mut old: usize, new: usize, place: &Value, depth: f64) -> Res<(usize, usize)> {
        // every look as a base with layers and marks
        let mut open = |look: usize| -> Res<Value> {
            let one = [Piece { material: Some(look), ..p.clone() }];
            let done = crate::looks::add_finish(&mut self.looks, &one, "coat", None, None)?;
            let at = done[0].material.unwrap_or(look);
            Ok(self.looks[at].texture.as_ref().map_or(Value::Null, |t| t["recipe"].clone()))
        };
        let (a, b) = (open(old)?, open(new)?);
        let list = |v: &Value, k: &str| v[k].as_array().cloned().unwrap_or_default();
        let (la, lb, ma, mb) = (list(&a, "layers"), list(&b, "layers"), list(&a, "marks"), list(&b, "marks"));
        let same = a["base"] == b["base"] && a["repeat_m"] == b["repeat_m"]
            && lb.starts_with(&la) && mb.starts_with(&ma);
        let layers: Vec<Value> = if same {
            if mb.len() > ma.len() {
                return Err("coat: text() and decal() have no mask; use letters(..) as the mask: coat(letters(\"204\", 20cm, on(door, \"-x\")), paint(\"#ffffff\"))".into());
            }
            lb[la.len()..]
                .iter()
                .map(|l| {
                    let mut l = l.clone();
                    let inner = l["coat"]["mask"].take();
                    let place = if inner.is_null() { place.clone() } else { json!({"both": [place, inner]}) };
                    if l["coat"].is_null() {
                        l["coat"] = json!({});
                    }
                    l["coat"]["mask"] = place;
                    if depth != 0.0 {
                        l["coat"]["depth_m"] = json!(depth);
                    }
                    l
                })
                .collect()
        } else {
            if lb.iter().any(|l| !l["coat"].is_null()) {
                return Err("coat: a coat inside a coat; lay them one after the other instead".into());
            }
            let mut b = b;
            let shines = |i: usize, looks: &[Look]| !looks[i].material["clearcoat"].is_null();
            match (shines(old, &self.looks), shines(new, &self.looks)) {
                (false, true) => {
                    varnish(&mut b["base"]);
                }
                // a veil only tints the lacquer, so the clear coat stays; what covers it keeps its own shine
                (true, false) if span(place).1 > VEIL && varnish(&mut a["base"].clone()) => {
                    let mut look = self.looks[old].clone();
                    if let Some(o) = look.material.as_object_mut() {
                        o.remove("clearcoat");
                    }
                    match (&mut look.texture, &mut look.base) {
                        (Some(t), _) if t["recipe"]["kind"] == "finish" => varnish(&mut t["recipe"]["base"]),
                        (Some(t), _) => varnish(&mut t["recipe"]),
                        (None, Some(b)) => varnish(b),
                        _ => false,
                    };
                    look.id += "_gloss";
                    old = self.look(look);
                }
                _ => {}
            }
            let look = if lb.is_empty() && mb.is_empty() && b["repeat_m"].is_null() { b["base"].clone() } else { b };
            vec![json!({"kind": "coat", "coat": {"mask": place, "look": look, "depth_m": depth, "marks": ma.len()}})]
        };
        if layers.is_empty() {
            return Err("coat: these steps change nothing here".into());
        }
        let mut one: Shape = vec![Piece { material: Some(old), ..p.clone() }].into();
        let count = layers.len();
        for l in layers {
            one = crate::looks::add_finish(&mut self.looks, &one, "coat", Some(l), None)?;
        }
        Ok((one[0].material.unwrap_or(old), count))
    }

    /// Writes into every look where its masks stand on the finished mesh.
    pub(super) fn settle_coats(&mut self, out: &mut [Out], show: Option<&Value>) -> Res<()> {
        let mut made: Vec<(usize, Vec<Mat>, usize)> = Vec::new();
        let coated = |look: &Look| -> Vec<usize> {
            let layers = look.texture.as_ref().and_then(|t| t["recipe"]["layers"].as_array());
            layers.into_iter().flatten().enumerate().filter(|(_, l)| !l["coat"].is_null()).map(|(i, _)| i).collect()
        };
        let anywhere = show.is_some_and(|m| !self.looks.iter().any(|l| finds(l.texture.as_ref(), m)));
        for o in out {
            let Out::Part { pivot, pieces, .. } = o else { continue };
            for p in pieces.iter_mut().filter(|p| p.extra.is_none()) {
                let layers = p.material.map(|m| coated(&self.looks[m])).unwrap_or_default();
                if layers.is_empty() && show.is_none() {
                    continue;
                }
                let had = p.frames.len();
                let frames: Vec<Mat> = (0..layers.len())
                    .map(|i| (had + i).checked_sub(layers.len()).and_then(|i| p.frames.get(i)).copied().unwrap_or(IDENTITY))
                    .map(|f| from_mesh(&f, pivot))
                    .collect::<Res<_>>()?;
                if let Some(m) = show {
                    // the same shape in grey, with the mask in a loud color
                    let at = layers.iter().zip(&frames).find(|(i, _)| {
                        let l = p.material.map(|m| &self.looks[m]).and_then(|l| l.texture.as_ref());
                        l.is_some_and(|t| finds(Some(&t["recipe"]["layers"][**i]["coat"]["mask"]), m))
                    });
                    let frame = match at {
                        Some((_, f)) => Some(*f),
                        None if anywhere => Some(from_mesh(&IDENTITY, pivot)?),
                        None => None,
                    };
                    p.material = Some(self.shown(m, frame, p));
                    continue;
                }
                let old = p.material.expect("has layers");
                if frames.iter().all(|f| *f == IDENTITY) {
                    continue;
                }
                p.material = Some(match made.iter().find(|m| m.0 == old && m.1 == frames) {
                    Some(m) => m.2,
                    None => {
                        let mut look = self.looks[old].clone();
                        for (i, f) in layers.iter().zip(&frames).filter(|(_, f)| **f != IDENTITY) {
                            if let Some(t) = &mut look.texture {
                                t["recipe"]["layers"][*i]["coat"]["frame"] = json!(f);
                            }
                        }
                        look.id = format!("{}_{:08x}", look.id, tag(&json!(frames)));
                        self.looks.push(look);
                        made.push((old, frames, self.looks.len() - 1));
                        self.looks.len() - 1
                    }
                });
            }
        }
        Ok(())
    }

    fn shown(&mut self, m: &Value, frame: Option<Mat>, p: &Piece) -> usize {
        let paint = |hex: &str| {
            let c = color(hex, false).unwrap_or([0.5; 3]);
            json!({"kind": "mat", "name": "paint", "repeat": 0.5, "colors": [c], "rough": 0.75, "metal": 0.0})
        };
        let mut recipe = json!({"kind": "finish", "base": paint("#9aa0a4"), "layers": []});
        if let Some(f) = frame {
            recipe["layers"] = json!([{"kind": "coat", "coat": {"mask": m, "frame": f, "look": paint("#ff2a6d")}}]);
        }
        let size = p.material.and_then(|m| self.looks[m].texture.as_ref()?["size"].as_u64()).unwrap_or(1024).clamp(1024, 2048);
        self.look(Look {
            id: format!("mask_{:08x}", tag(&recipe)),
            texture: Some(json!({"size": size, "recipe": recipe})),
            material: json!({"base_color": [1.0, 1.0, 1.0, 1.0], "metallic": 1.0, "roughness": 1.0}),
            base: None,
        })
    }

    /// The mask a name or a whole expression stands for.
    pub(super) fn asked_mask(&mut self, text: &str) -> Res<Value> {
        let x = parse::expression(text)?;
        let known = || {
            let mut n: Vec<&String> = self.files[0].globals.iter().filter(|g| matches!(g.1, Val::Mask(_))).map(|g| g.0).collect();
            n.sort();
            n.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(", ")
        };
        if let Kind::Name(n) = &x.kind {
            if !self.files[0].globals.contains_key(n) {
                let list = known();
                return Err(if list.is_empty() {
                    format!("there is no mask '{n}': give one a name, let {n} = stripe(12cm, \"up\", 1m), or write the mask itself")
                } else {
                    format!("there is no mask '{n}'; the masks here are {list}")
                });
            }
        }
        self.here = 0;
        let v = self.eval(&x, &mut Vec::new())?;
        value(&v)
    }
}

/// Whether `m` is `v` or stands somewhere inside it.
fn finds(v: Option<&Value>, m: &Value) -> bool {
    v.is_some_and(|v| {
        v == m
            || match v {
                Value::Object(o) => o.values().any(|x| finds(Some(x), m)),
                Value::Array(a) => a.iter().any(|x| (x.is_object() || x.is_array()) && finds(Some(x), m)),
                _ => false,
            }
    })
}

/// A clear coat covers a whole part or none of it. Where shiny and matt meet, smooth paint gives the
/// same sharp reflection. Metal under lacquer would turn into a mirror, so that keeps its coat.
fn varnish(base: &mut Value) -> bool {
    let can = (base["name"] == "paint" || base["name"] == "lacquer") && base["metal"].as_f64().unwrap_or(0.0) < 0.5;
    if can {
        base["rough"] = json!(0.06);
        base["name"] = json!("lacquer");
    }
    can
}

/// A coat that is nowhere thicker than this is a tint in the lacquer, not a paint on it.
const VEIL: f64 = 0.5;

/// The least and the most a mask can be, as far as its own numbers tell.
fn span(m: &Value) -> (f64, f64) {
    if let Some(m) = m.get("not") {
        let (lo, hi) = span(m);
        return (1.0 - hi, 1.0 - lo);
    }
    if let Some([k, m]) = m["times"].as_array().map(Vec::as_slice) {
        let (k, (lo, hi)) = (k.as_f64().unwrap_or(1.0), span(m));
        return ((k * lo).clamp(0.0, 1.0), (k * hi).clamp(0.0, 1.0));
    }
    if let Some(all) = m["both"].as_array() {
        return all.iter().map(span).fold((1.0, 1.0), |a, b| (a.0 * b.0, a.1 * b.1));
    }
    (0.0, 1.0)
}

fn tag(v: &Value) -> u32 {
    v.to_string().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3)) as u32
}

/// From the mesh, whose origin is the pivot, back to where the mask was written.
fn from_mesh(moved: &Mat, pivot: &[f64; 3]) -> Res<Mat> {
    if *moved == IDENTITY && *pivot == [0.0; 3] {
        return Ok(IDENTITY);
    }
    let m = glam::DMat4::from_cols_array(&[
        moved[0], moved[4], moved[8], 0.0, moved[1], moved[5], moved[9], 0.0, moved[2], moved[6], moved[10], 0.0, moved[3], moved[7], moved[11], 1.0,
    ]);
    if m.determinant().abs() < 1e-18 {
        return Err("coat: a painted shape was scaled flat".into());
    }
    let i = m.inverse().to_cols_array();
    let back: Mat = [i[0], i[4], i[8], i[12], i[1], i[5], i[9], i[13], i[2], i[6], i[10], i[14]];
    let to = [1., 0., 0., pivot[0], 0., 1., 0., pivot[1], 0., 0., 1., pivot[2]];
    Ok(times(&back, &to).map(neat))
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::{emit, parse, Share};

    #[test]
    fn coats_name_the_triangles_of_a_shape_once() {
        let coats: String = (0..12).map(|i| format!("  |> coat(near(knob, {}mm), paint(\"#9e2418\"))\n", i + 1)).collect();
        let source = format!(
            "let knob = sphere(5cm) |> paint(\"#444444\")\nshow (box(1m,1m,1m) |> paint(\"#dddddd\")) + knob + (box(2m,1cm,2m) |> paint(\"#222222\"))\n{coats}"
        );
        let program = parse::program(&source).expect("it reads");
        let scene = super::super::run(&program, &[], std::path::Path::new("."), None, None).expect("it runs");
        assert_eq!(scene.held.len(), 1);
        let (mut commands, ..) = emit::commands(&scene, (Share::Off, false, false)).expect("commands");
        let text = |c: &[Value]| c.iter().map(Value::to_string).collect::<String>();
        let named = text(&commands);
        let uses = named.matches("\"held\":").count();
        assert!(uses >= 12, "{uses}");
        // the looks stay small while they are copied from coat to coat
        let list = scene.held.values().next().expect("a list").to_string();
        assert!(!named.contains(&list));
        commands.iter_mut().for_each(|c| fill(c, &scene.held));
        let whole = text(&commands);
        assert!(!whole.contains("\"held\":"));
        assert_eq!(whole.matches(&list).count(), uses);
    }
}
