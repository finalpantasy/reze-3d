//! Questions about a shape: its size, where a ray lands on it, how far it is from another.
//!
//! The solids of a shape are built once, in parallel, and kept for the real build.

use std::collections::HashMap;
use std::rc::Rc;

use glam::DVec3;
use reze_geom::{csg::is_nothing, known::Known};
use reze_scene::spatial::touch::Solid;

use super::place::{dir, ivec, side_text};
use super::{dim_name, Bounds, Expr, Env, Piece, Res, Run, Shape, Val, ANGLE, LENGTH, PLAIN};

#[derive(Default)]
pub struct Asked {
    pub known: Known,
    pub(super) sources: Option<super::models::Sources>,
    // the shape is kept alive, so its address stays its own
    boxes: HashMap<usize, (Shape, Bounds)>,
    solids: HashMap<usize, (Shape, Rc<Solid>)>,
    pub(super) held: super::paint::Held,
    pub(super) lists: HashMap<usize, (Shape, String)>,
}

fn unmeasured(e: reze_types::RezeError) -> String {
    format!("can't measure this shape: {}", e.message)
}

impl Asked {
    /// Calls `f` with the triangles of every solid, where it stands.
    pub(super) fn meshes(&mut self, s: &[Piece], mut f: impl FnMut([DVec3; 3])) -> Res<()> {
        // For editor checks, follow a placed script's own geometry only
        // when the parent actually needs a measurement or contact.
        let expanded;
        let s = if let Some(models) = self.sources.as_ref().filter(|_| s.iter().any(Piece::is_model)) {
            expanded = models.expand(s)?;
            &expanded[..]
        } else { s };
        let real: Vec<&Piece> = s.iter().filter(|p| p.extra.is_none() || p.is_model()).collect();
        // the build sees recipes without the line marks
        let mut cores: Vec<_> = real.iter().map(|p| (*p.core).clone()).collect();
        cores.iter_mut().for_each(|c| {
            crate::places::strip(c);
        });
        let cores: Vec<_> = cores.iter().collect();
        let mut meshes: Vec<_> = Vec::new();
        match self.known.meshes(&cores) {
            Ok(all) => meshes.extend(all.into_iter().map(Some)),
            // a solid that is cut away whole is left out, as in the build, if another remains
            Err(e) if cores.len() > 1 && is_nothing(&e.message) => {
                for c in &cores {
                    meshes.push(match self.known.meshes(&[c]) {
                        Ok(one) => one.into_iter().next(),
                        Err(e) if is_nothing(&e.message) => None,
                        Err(e) => return Err(unmeasured(e)),
                    });
                }
                if meshes.iter().all(Option::is_none) {
                    return Err(unmeasured(e));
                }
            }
            Err(e) => return Err(unmeasured(e)),
        }
        let mut any = false;
        for (p, mesh) in real.iter().zip(meshes) {
            let Some(mesh) = mesh else { continue };
            let m = &p.place;
            let at = |i: u32| {
                let q = mesh.positions[i as usize].map(f64::from);
                DVec3::from_array([0, 1, 2].map(|r| {
                    m[r * 4] * q[0] + m[r * 4 + 1] * q[1] + m[r * 4 + 2] * q[2] + m[r * 4 + 3]
                }))
            };
            for t in &mesh.indices {
                any = true;
                f(t.map(at));
            }
        }
        if any { Ok(()) } else { Err("there is nothing to measure: the shape is empty".into()) }
    }

    pub fn bounds(&mut self, s: &Shape) -> Res<Bounds> {
        let id = Rc::as_ptr(s) as usize;
        if let Some((_, b)) = self.boxes.get(&id) {
            return Ok(*b);
        }
        let mut b = Bounds { lo: [f64::MAX; 3], hi: [f64::MIN; 3] };
        self.meshes(s, |t| {
            for p in t {
                for i in 0..3 {
                    b.lo[i] = b.lo[i].min(p[i]);
                    b.hi[i] = b.hi[i].max(p[i]);
                }
            }
        })?;
        self.boxes.insert(id, (s.clone(), b));
        Ok(b)
    }

    pub fn solid(&mut self, s: &Shape) -> Res<Rc<Solid>> {
        let id = Rc::as_ptr(s) as usize;
        if let Some((_, b)) = self.solids.get(&id) {
            return Ok(b.clone());
        }
        let mut tris = Vec::new();
        self.meshes(s, |t| tris.push(t))?;
        let solid = Rc::new(Solid::new(tris));
        self.solids.insert(id, (s.clone(), solid.clone()));
        Ok(solid)
    }
}

/// Closer than this counts as touching: 0.05 mm.
pub const TOUCH: f64 = 5e-5;

impl Run {
    /// `[x, y, z]` outside a warp.
    pub(super) fn spot(&mut self, p: &[Expr; 3], env: &mut Env) -> Res<Val> {
        let mut at = [0.0; 3];
        let mut unit = None;
        for (a, x) in at.iter_mut().zip(p) {
            match self.eval(x, env)? {
                Val::Num(n, d) => {
                    *a = n;
                    // a bare 0 goes with anything
                    if n != 0.0 || d != PLAIN {
                        if unit.is_some_and(|u| u != d) {
                            return Err("[x, y, z] needs three numbers of one unit, such as [1m, 0m, 20cm]".into());
                        }
                        unit = Some(d);
                    }
                }
                _ => return Err("[x, y, z] needs three numbers".into()),
            }
        }
        Ok(Val::Spot(at, unit.unwrap_or(LENGTH), None))
    }

    /// The functions this file and `place.rs` add. `v` has a value for every argument.
    pub(super) fn extra(&mut self, name: &str, v: Vec<Val>) -> Res<Val> {
        let mut a = Args { name, v };
        let len = |n: f64| Ok(Val::Num(n, LENGTH));
        match name {
            "terrain" => super::terrain::make(self, a),
            // lets a part turn down sizes that can't work: `if bad then refuse("why, at most", limit) else ..`
            "refuse" => {
                let why = a.text(0)?;
                Err(match super::said(&a.take(1)) {
                    Some(value) => format!("{why} {value}"),
                    None => why,
                })
            }
            "width" | "height" | "depth" | "size" | "center" | "min_x" | "min_y" | "min_z"
            | "max_x" | "max_y" | "max_z" => {
                let b = self.ask.bounds(&a.shape(0)?)?;
                let size = [0, 1, 2].map(|i| b.hi[i] - b.lo[i]);
                match name {
                    "width" => len(size[0]),
                    "height" => len(size[1]),
                    "depth" => len(size[2]),
                    "size" => Ok(Val::Spot(size, LENGTH, None)),
                    "center" => Ok(Val::Spot([0, 1, 2].map(|i| (b.lo[i] + b.hi[i]) / 2.0), LENGTH, None)),
                    _ => {
                        let k = (name.as_bytes()[4] - b'x') as usize;
                        len(if name.starts_with("min") { b.lo[k] } else { b.hi[k] })
                    }
                }
            }
            "spot" => {
                let b = self.ask.bounds(&a.shape(0)?)?;
                let mut p = [0.0; 3];
                for (i, p) in p.iter_mut().enumerate() {
                    *p = b.lo[i] + (b.hi[i] - b.lo[i]) * a.num(i + 1, PLAIN)?;
                }
                Ok(Val::Spot(p, LENGTH, None))
            }
            "on" => {
                let s = a.shape(0)?;
                let d = a.dir(1)?;
                let from = a.point_or(2)?;
                let solid = self.ask.solid(&s)?;
                let start = from.unwrap_or_else(|| outside(&solid, (solid.min + solid.max) / 2.0, -d));
                match solid.ray(start, d) {
                    Some((p, n)) => Ok(Val::Spot(p.to_array(), LENGTH, Some(n.to_array()))),
                    None => Err(format!(
                        "on: looking {} from {} the shape is not hit; it reaches from {} to {}",
                        side_text(d), show(start), show(solid.min), show(solid.max)
                    )),
                }
            }
            "nearest" => {
                let s = a.shape(0)?;
                let to = match a.take(1) {
                    Val::Shape(o) => {
                        let (s, o) = (self.ask.solid(&s)?, self.ask.solid(&o)?);
                        s.distance(&o).1
                    }
                    v => a.as_point(1, v)?,
                };
                let hit = self.ask.solid(&s)?.nearest(to);
                let (p, n) = hit.ok_or("nearest: the shape has no surface")?;
                Ok(Val::Spot(p.to_array(), LENGTH, Some(n.to_array())))
            }
            "distance" | "touches" => {
                let d = match (a.take(0), a.take(1)) {
                    (Val::Shape(p), Val::Shape(q)) => self.ask.solid(&p)?.distance(&*self.ask.solid(&q)?).0,
                    (Val::Shape(s), p) | (p, Val::Shape(s)) => {
                        let p = a.as_point(1, p)?;
                        let near = self.ask.solid(&s)?.nearest(p);
                        near.map_or(f64::MAX, |n| n.0.distance(p))
                    }
                    (p, q) => a.as_point(0, p)?.distance(a.as_point(1, q)?),
                };
                if name == "touches" { Ok(Val::Bool(d <= TOUCH)) } else { len(d) }
            }
            "x" | "y" | "z" | "length" | "facing" => match a.take(0) {
                Val::Spot(p, d, out) => match (name, out) {
                    ("length", _) => Ok(Val::Num(DVec3::from_array(p).length(), d)),
                    ("facing", Some(n)) => Ok(Val::Spot(n, PLAIN, None)),
                    ("facing", None) => Err("facing: this point is not on a surface; get one with on(shape, \"down\") or nearest(shape, point)".into()),
                    _ => Ok(Val::Num(p[(name.as_bytes()[0] - b'x') as usize], d)),
                },
                Val::Line(l) if name == "length" => len(l.path.length()),
                _ => Err(format!("{name} needs a point such as [1m, 0m, 2m] or center(shape)")),
            },
            "mid" => {
                let Val::Num(share, PLAIN) = a.take(2) else {
                    return Err("mid(a, b, share): the share is a plain number, 0 at a and 1 at b".into());
                };
                match (a.take(0), a.take(1)) {
                    (Val::Spot(p, d, _), Val::Spot(q, e, _)) if d == e => {
                        Ok(Val::Spot([0, 1, 2].map(|i| p[i] + (q[i] - p[i]) * share), d, None))
                    }
                    (Val::Outline(p), Val::Outline(q)) if (0.0..=1.0).contains(&share) => {
                        Ok(Val::Outline(p.toward(&q, share)))
                    }
                    (Val::Outline(_), Val::Outline(_)) => Err("mid: between outlines the share goes from 0 to 1".into()),
                    _ => Err("mid needs two points or two outlines".into()),
                }
            }
            "min" | "max" => match (a.take(0), a.take(1)) {
                (Val::Num(p, d), Val::Num(q, e)) if d == e || p == 0.0 || q == 0.0 => {
                    Ok(Val::Num(if name == "min" { p.min(q) } else { p.max(q) }, if p == 0.0 { e } else { d }))
                }
                (Val::Num(_, d), Val::Num(_, e)) => {
                    Err(format!("{name}: can't compare {} and {}", dim_name(d), dim_name(e)))
                }
                _ => Err(format!("{name} needs two numbers; for a shape use min_x(shape), max_y(shape) ...")),
            },
            "abs" => match a.take(0) {
                Val::Num(n, d) => Ok(Val::Num(n.abs(), d)),
                _ => Err("abs needs a number".into()),
            },
            // 5 mm / 1 mm may come out as 4.999999: forgive that
            "floor" => Ok(Val::Num((a.num(0, PLAIN)? + 1e-9).floor(), PLAIN)),
            "round" => Ok(Val::Num(a.num(0, PLAIN)?.round(), PLAIN)),
            "atan" => Ok(Val::Num(a.num(0, PLAIN)?.atan(), ANGLE)),
            "route" | "rail" | "sweep" | "ride" | "point_on" => self.on_line(name, a),
            "coast" => self.coast(a),
            "coast_at" | "coast_speed" | "coast_time" => self.on_trip(name, a),
            _ => self.arrange(name, a),
        }
    }
}

/// A point beyond the shape, on the side `d` of `p`.
pub fn outside(s: &Solid, p: DVec3, d: DVec3) -> DVec3 {
    let far = (s.max - s.min).length() + (p - (s.min + s.max) / 2.0).length() + 1.0;
    p + d * far
}

pub fn show(p: DVec3) -> String {
    let n = |x: f64| format!("{}m", (x * 1e4).round() / 1e4 + 0.0);
    format!("[{}, {}, {}]", n(p.x), n(p.y), n(p.z))
}

/// Arguments with clear complaints.
pub struct Args<'a> {
    pub name: &'a str,
    pub v: Vec<Val>,
}

impl Args<'_> {
    pub fn take(&mut self, i: usize) -> Val {
        self.v.get_mut(i).map_or(Val::Unset, |v| std::mem::replace(v, Val::Unset))
    }
    fn bad<T>(&self, i: usize, want: &str) -> Res<T> {
        Err(format!("{}: value {} should be {want}", self.name, i + 1))
    }
    pub fn shape(&mut self, i: usize) -> Res<Shape> {
        match self.take(i) {
            Val::Shape(s) => Ok(s),
            _ => self.bad(i, "a shape"),
        }
    }
    pub fn num(&mut self, i: usize, want: super::Dim) -> Res<f64> {
        match self.take(i) {
            Val::Num(n, d) if d == want || (n == 0.0 && d == PLAIN) => Ok(n),
            Val::Num(_, d) => self.bad(i, &format!("{}, not {}", dim_name(want), dim_name(d))),
            _ => self.bad(i, &dim_name(want)),
        }
    }
    pub fn num_or(&mut self, i: usize, want: super::Dim, other: f64) -> Res<f64> {
        if matches!(self.v.get(i), None | Some(Val::Unset)) { Ok(other) } else { self.num(i, want) }
    }
    pub fn text_or(&mut self, i: usize) -> Res<Option<String>> {
        match self.take(i) {
            Val::Unset => Ok(None),
            Val::Text(s) => Ok(Some(s)),
            _ => self.bad(i, "text in quotes"),
        }
    }
    pub fn text(&mut self, i: usize) -> Res<String> {
        match self.text_or(i)? {
            Some(s) => Ok(s),
            None => self.bad(i, "text in quotes"),
        }
    }
    pub fn as_point(&self, i: usize, v: Val) -> Res<DVec3> {
        match v {
            Val::Spot(p, LENGTH, _) => Ok(ivec(p)),
            _ => self.bad(i, "a point such as [1m, 0m, 20cm]"),
        }
    }
    pub fn point(&mut self, i: usize) -> Res<DVec3> {
        let v = self.take(i);
        self.as_point(i, v)
    }
    pub fn point_or(&mut self, i: usize) -> Res<Option<DVec3>> {
        if matches!(self.v.get(i), None | Some(Val::Unset)) { Ok(None) } else { self.point(i).map(Some) }
    }
    pub fn dir(&mut self, i: usize) -> Res<DVec3> {
        let v = self.take(i);
        dir(&v).map_err(|e| format!("{}: {e}", self.name))
    }
    pub fn dir_or(&mut self, i: usize) -> Res<Option<DVec3>> {
        if matches!(self.v.get(i), None | Some(Val::Unset)) { Ok(None) } else { self.dir(i).map(Some) }
    }
}
