//! Outlines and the smooth bodies made from them: skin, wing, cage, panel, opening, shell.

use std::rc::Rc;

use serde_json::{json, Value};

use super::{dim_name, neat, times, Bounds, Mat, Piece, Res, Val, IDENTITY};
use crate::parse::{Dim, ANGLE, LENGTH, PLAIN};

/// An outline that stands somewhere.
#[derive(Clone)]
pub(super) struct Outline {
    shape: Rc<Value>,
    place: Mat,
    crease: bool,
}

impl Outline {
    fn json(&self) -> Value {
        let mut v = json!({"shape": *self.shape, "place": self.place.map(|x| (x * 1e12).round() / 1e12)});
        if self.crease {
            v["crease"] = json!(true);
        }
        v
    }
    /// The outline a `share` of the way from this one to `to`, in shape, size, place and turn.
    pub(super) fn toward(&self, to: &Outline, share: f64) -> Outline {
        let mut place = [0.0; 12];
        for i in 0..12 {
            place[i] = self.place[i] + (to.place[i] - self.place[i]) * share;
        }
        // mixing two turns shortens the axes; give them back their length
        let long = |m: &Mat, c: usize| (m[c].powi(2) + m[c + 4].powi(2) + m[c + 8].powi(2)).sqrt();
        for c in 0..3 {
            let want = long(&self.place, c) + (long(&to.place, c) - long(&self.place, c)) * share;
            let k = want / long(&place, c).max(1e-9);
            for r in [c, c + 4, c + 8] {
                place[r] *= k;
            }
        }
        let shape = if self.shape == to.shape {
            self.shape.clone()
        } else {
            json!({"kind": "between", "a": *self.shape, "b": *to.shape, "share": share}).into()
        };
        Outline { shape, place, crease: false }
    }
    fn moved(&self, m: &Mat) -> Outline {
        Outline { place: times(m, &self.place), ..self.clone() }
    }
}

/// Reads values one after another with their units.
struct Args<'a> {
    name: &'a str,
    v: std::vec::IntoIter<Val>,
    at: usize,
}

impl Args<'_> {
    fn left(&self) -> usize {
        self.v.len()
    }
    fn wrong<T>(&self, want: &str, got: Option<Val>) -> Res<T> {
        let got = match got {
            None => ", but nothing is there".into(),
            Some(Val::Num(_, d)) => format!(", not {}", dim_name(d)),
            Some(Val::Outline(_)) => ", not an outline".into(),
            Some(Val::Shape(_)) => ", not a finished shape".into(),
            Some(Val::Text(_)) => ", not text".into(),
            _ => String::new(),
        };
        Err(format!("{}: value {} should be {want}{got}", self.name, self.at))
    }
    fn num(&mut self, want: Dim) -> Res<f64> {
        self.at += 1;
        match self.v.next() {
            Some(Val::Num(x, d)) if d == want || (x == 0.0 && d == PLAIN) => Ok(neat(x)),
            other => self.wrong(&dim_name(want), other),
        }
    }
    fn or(&mut self, want: Dim, usual: f64) -> Res<f64> {
        if self.left() == 0 { Ok(usual) } else { self.num(want) }
    }
    fn text(&mut self, what: &str) -> Res<String> {
        self.at += 1;
        match self.v.next() {
            Some(Val::Text(s)) => Ok(s),
            other => self.wrong(what, other),
        }
    }
    fn outline(&mut self) -> Res<Outline> {
        self.at += 1;
        match self.v.next() {
            Some(Val::Outline(o)) => Ok(o),
            other => self.wrong("an outline: oval(), outline(), half() or airfoil()", other),
        }
    }
    fn solid(&mut self) -> Res<Piece> {
        self.at += 1;
        match self.v.next() {
            Some(Val::Shape(s)) if s.len() == 1 => Ok(s[0].clone()),
            Some(Val::Shape(s)) => Err(format!(
                "{}: this works on one solid, but the shape is {} of them; use it on the body before joining other parts with +",
                self.name,
                s.len()
            )),
            other => self.wrong("a shape", other),
        }
    }
    fn end(&self, usage: &str) -> Res<()> {
        if self.left() == 0 { Ok(()) } else { Err(format!("{}: too many values; use {usage}", self.name)) }
    }
}

fn body(core: Value) -> Res<Val> {
    let e = Bounds::EVERYWHERE;
    Ok(Val::Shape(vec![Piece::new(core, e.lo, e.hi)].into()))
}

fn new(shape: Value) -> Val {
    Val::Outline(Outline { shape: shape.into(), place: IDENTITY, crease: false })
}

/// `place` for move, rotate and scale of an outline.
fn step(name: &str, a: &mut Args) -> Res<Mat> {
    let mut m = IDENTITY;
    match name {
        "move" => {
            for i in [3, 7, 11] {
                m[i] = a.num(LENGTH)?;
            }
        }
        "scale" => {
            m[0] = a.num(PLAIN)?;
            m[5] = a.or(PLAIN, m[0])?;
            m[10] = a.or(PLAIN, m[0])?;
            if m[0] * m[5] * m[10] == 0.0 {
                return Err("scale: a size can't be zero".into());
            }
        }
        _ => {
            a.at += 1;
            let (s, c) = match a.v.next() {
                Some(Val::Num(x, d)) if d == ANGLE || x == 0.0 => x.sin_cos(),
                other => return a.wrong("an angle", other),
            };
            m = match name {
                "rotate_x" => [1., 0., 0., 0., 0., c, -s, 0., 0., s, c, 0.],
                "rotate_y" => [c, 0., s, 0., 0., 1., 0., 0., -s, 0., c, 0.],
                _ => [c, -s, 0., 0., s, c, 0., 0., 0., 0., 1., 0.],
            };
        }
    }
    a.end("the same values as for a shape")?;
    Ok(m)
}

/// Runs `name` if it belongs here, or hands the values back.
pub(super) fn call(name: &str, v: Vec<Val>) -> Result<Res<Val>, Vec<Val>> {
    let on_outline = matches!(v.first(), Some(Val::Outline(_)));
    let mine = match name {
        "oval" | "outline" | "half" | "airfoil" | "skin" | "wing" | "cage" | "panel" | "opening"
        | "shell" | "crease" => true,
        "move" | "scale" | "rotate_x" | "rotate_y" | "rotate_z" => on_outline,
        _ if on_outline => {
            return Ok(Err(format!(
                "{name} doesn't work on an outline; make a body from outlines with skin(start, end, outline, outline, ...)"
            )))
        }
        _ => false,
    };
    if !mine {
        return Err(v);
    }
    let a = Args { name, v: v.into_iter(), at: 0 };
    Ok(run(name, a))
}

fn run(name: &str, mut a: Args) -> Res<Val> {
    match name {
        "oval" => {
            let (w, h, n) = (a.num(LENGTH)?, a.num(LENGTH)?, a.or(PLAIN, 2.0)?);
            a.end("oval(width, height, squareness)")?;
            Ok(new(json!({"kind": "oval", "w": w, "h": h, "n": n})))
        }
        "outline" | "half" => {
            let least = if name == "half" { 2 } else { 3 };
            let bow = a.num(PLAIN)?;
            if a.left() < 3 * least || a.left() % 3 != 0 {
                return Err(format!(
                    "{name} needs (bow, then x, y, radius for each of {least} or more corners); bow 0 keeps the sides straight"
                ));
            }
            let mut c = Vec::new();
            while a.left() > 0 {
                c.push([a.num(LENGTH)?, a.num(LENGTH)?, a.num(LENGTH)?]);
            }
            Ok(new(json!({"kind": "corners", "corners": c, "bow": bow, "half": name == "half"})))
        }
        "airfoil" => {
            let (code, chord) = (a.text("a NACA code such as \"2412\"")?, a.num(LENGTH)?);
            a.end("airfoil(\"2412\", chord)")?;
            Ok(new(json!({"kind": "airfoil", "code": code, "chord": chord})))
        }
        "crease" => {
            let o = a.outline()?;
            a.end("outline |> crease()")?;
            Ok(Val::Outline(Outline { crease: true, ..o }))
        }
        "skin" => {
            let mut open = [false; 2];
            let mut ends = [0.0; 2];
            for (e, o) in ends.iter_mut().zip(&mut open) {
                if matches!(a.v.as_slice().first(), Some(Val::Text(t)) if t == "open") {
                    a.text("")?;
                    *o = true;
                } else {
                    *e = a.num(LENGTH)?;
                }
            }
            if a.left() < 2 {
                return Err("skin needs (start, end, then 2 or more outlines); start and end say how far each rounded end bulges out, 0m is flat, \"open\" leaves a mouth once shell() hollows it".into());
            }
            let mut s = Vec::new();
            while a.left() > 0 {
                s.push(a.outline()?.json());
            }
            let mut op = json!({"op": "skin", "sections": s, "ends": ends});
            if open != [false; 2] {
                op["open"] = json!(open);
            }
            body(op)
        }
        "wing" => {
            const USE: &str = "wing(\"2412\", span, root chord, tip chord, sweep, dihedral, twist, \"tip code\")";
            let code = a.text("a NACA code such as \"2412\"")?;
            let (span, root, tip) = (a.num(LENGTH)?, a.num(LENGTH)?, a.num(LENGTH)?);
            let (sweep, up, twist) = (a.or(ANGLE, 0.0)?, a.or(ANGLE, 0.0)?, a.or(ANGLE, 0.0)?);
            let end = if a.left() > 0 { a.text("a NACA code for the tip")? } else { code.clone() };
            a.end(USE)?;
            if !(span > 0.0 && root > 0.0 && tip > 0.0) {
                return Err("wing: the span and both chords must be more than zero".into());
            }
            if sweep.abs() > 1.4 || up.abs() > 1.4 {
                return Err("wing: sweep and dihedral must stay under 80deg".into());
            }
            // the outline faces +z with its nose at -x: turned to face +x its nose points to +z
            let out = |m: &Mat| times(m, &[0., 0., 1., 0., 0., 1., 0., 0., -1., 0., 0., 0.]);
            let (s, c) = twist.sin_cos();
            // positive twist lifts the nose
            let mut far = out(&[1., 0., 0., 0., 0., c, s, 0., 0., -s, c, 0.]);
            far[3] = span;
            far[7] = span * up.tan();
            far[11] = -span * sweep.tan();
            let foil = |code: &str, chord: f64, m: Mat| {
                Outline {
                    shape: json!({"kind": "airfoil", "code": code, "chord": chord}).into(),
                    place: m,
                    crease: false,
                }
                .json()
            };
            let thick = end.get(2..).and_then(|t| t.parse::<f64>().ok()).unwrap_or(12.0) / 100.0;
            body(json!({"op": "skin", "ends": [0.0, neat(tip * thick * 0.6)],
                "sections": [foil(&code, root, out(&IDENTITY)), foil(&end, tip, far)]}))
        }
        "cage" => cage(a),
        "panel" | "opening" => {
            let (p, o) = (a.solid()?, a.outline()?);
            let (gap, depth) = (a.num(LENGTH)?, a.num(LENGTH)?);
            a.end(&format!("{name}(body, outline, gap, depth)"))?;
            let e = Bounds::EVERYWHERE;
            let made = p.wrapped(name, Some(e), |inner| {
                json!({"op": "panel", "part": name, "outline": o.json(), "gap": gap, "depth": depth, "inner": inner})
            })?;
            Ok(Val::Shape(vec![made].into()))
        }
        "shell" => {
            let (p, t) = (a.solid()?, a.num(LENGTH)?);
            a.end("shell(body, thickness)")?;
            let made = p.wrapped(name, None, |inner| json!({"op": "shell", "thickness": t, "inner": inner}))?;
            Ok(Val::Shape(vec![made].into()))
        }
        _ => {
            let o = a.outline()?;
            Ok(Val::Outline(o.moved(&step(name, &mut a)?)))
        }
    }
}

/// cage(smooth steps, "faces", "sharp edges", x,y,z, ...)
fn cage(mut a: Args) -> Res<Val> {
    const USE: &str = "cage needs (smoothing steps from 1, \"0 1 2 3, 4 5 6 7, ...\" faces, \"0-1 1-2:2\" sharp edges or \"\", then x, y, z for each of 4 or more points)";
    let levels = a.num(PLAIN)?;
    if !(1.0..=12.0).contains(&levels) {
        return Err("cage: steps start at 1; the result may have up to 4000000 triangles".into());
    }
    let (faces, sharp) = (a.text("the faces as text")?, a.text("the sharp edges as text, \"\" for none")?);
    if a.left() < 12 || a.left() % 3 != 0 {
        return Err(USE.into());
    }
    let mut points = Vec::new();
    while a.left() > 0 {
        points.push([a.num(LENGTH)?, a.num(LENGTH)?, a.num(LENGTH)?]);
    }
    let point = |s: &str| match s.parse::<u32>() {
        Ok(i) if (i as usize) < points.len() => Ok(i),
        Ok(i) => Err(format!("cage: there is no point {i}; the {} points count from 0", points.len())),
        Err(_) => Err(format!("cage: '{s}' is not a point number; {USE}")),
    };
    let mut list: Vec<Vec<u32>> = Vec::new();
    for f in faces.split(',').filter(|f| !f.trim().is_empty()) {
        let f = f.split_whitespace().map(point).collect::<Res<Vec<u32>>>()?;
        if f.len() < 3 {
            return Err("cage: a face needs 3 or more points".into());
        }
        list.push(f);
    }
    // turn the whole cage outward if it was listed inside out
    let volume: f64 = list
        .iter()
        .flat_map(|f| (1..f.len() - 1).map(move |i| [f[0], f[i], f[i + 1]]))
        .map(|t| {
            let [a, b, c] = t.map(|i| points[i as usize]);
            a[0] * (b[1] * c[2] - b[2] * c[1]) + a[1] * (b[2] * c[0] - b[0] * c[2])
                + a[2] * (b[0] * c[1] - b[1] * c[0])
        })
        .sum();
    if volume < 0.0 {
        list.iter_mut().for_each(|f| f.reverse());
    }
    let mut creases = Vec::new();
    for e in sharp.split_whitespace() {
        let (ends, weight) = e.split_once(':').unwrap_or((e, "10"));
        let weight: f64 = weight
            .parse()
            .ok()
            .filter(|w| (0.0..=10.0).contains(w))
            .ok_or(format!("cage: sharpness in '{e}' should be a number from 0 to 10"))?;
        let (p, q) = ends
            .split_once('-')
            .ok_or(format!("cage: '{e}' should name an edge like 0-1 or 0-1:2.5"))?;
        let edge = [point(p)?, point(q)?];
        let there = |f: &Vec<u32>| {
            (0..f.len()).any(|i| {
                let k = [f[i], f[(i + 1) % f.len()]];
                k == edge || k == [edge[1], edge[0]]
            })
        };
        if !list.iter().any(there) {
            return Err(format!("cage: no face has the edge {}-{}", edge[0], edge[1]));
        }
        creases.push(json!({"edge": edge, "weight": weight}));
    }
    body(json!({"op": "subdiv_cage", "vertices": points, "faces": list, "levels": levels as u32, "creases": creases, "closed": true}))
}
