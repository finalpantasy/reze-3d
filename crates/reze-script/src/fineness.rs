//! How fine curves and bends are: the settings `detail`, `max_edge` and `max_triangles`, for the whole script or as a
//! step for one shape.

use reze_geom::outline::{arc_steps, open_sides};

use super::*;
use crate::places::{FROM, LINE};

#[derive(Default)]
pub struct Fine {
    /// How far a curve may stray from the true shape, in meters. None: the usual fixed steps.
    pub detail: Option<f64>,
    /// Longest edge left by a bend. None: split only as `detail` asks.
    pub max_edge: Option<f64>,
    /// Curved shapes and bends made so far, to notice a setting that comes too late.
    pub max_triangles: Option<usize>,
    /// `detail` lines are overruled by a coarser one, to reach a triangle target.
    coarser: bool,
    curves: usize,
    bends: usize,
}

impl Fine {
    pub fn starting(detail: Option<f64>) -> Fine {
        Fine { detail, coarser: detail.is_some(), ..Fine::default() }
    }
}

const STEPS: [&str; 2] = ["detail", "max_edge"];

impl Run {
    /// `shape |> detail(1mm)`: makes the shape with that setting. The setting is read first, so this
    /// can't be an ordinary function.
    pub(super) fn scoped(&mut self, name: &str, args: &[Expr], env: &mut Env) -> Option<Res<Val>> {
        if !STEPS.contains(&name) || self.files[self.here].fns.contains_key(name) {
            return None;
        }
        Some(self.with_setting(name, args, env))
    }

    fn with_setting(&mut self, name: &str, args: &[Expr], env: &mut Env) -> Res<Val> {
        let [shape, size] = args else {
            return Err(format!("{name} takes one length: shape |> {name}(1mm)"));
        };
        let size = self.eval(size, env)?;
        let size = small_length(name, &size)?;
        let slot = |r: &mut Self| match name {
            "detail" => std::mem::replace(&mut r.fine.detail, Some(size)),
            _ => std::mem::replace(&mut r.fine.max_edge, Some(size)),
        };
        let before = self.made(name);
        let old = slot(self);
        let made = self.eval(shape, env);
        match name {
            "detail" => self.fine.detail = old,
            _ => self.fine.max_edge = old,
        }
        let made = made?;
        match &made {
            Val::Shape(s) if s.is_empty() || self.made(name) > before => Ok(made),
            Val::Shape(_) if name == "detail" => Err("detail changes nothing here: write it where a \
                curved shape is made, as in tube(..) |> detail(1mm). Shapes from an earlier line, boxes, \
                and shapes with their own number of sides are finished already"
                .into()),
            Val::Shape(_) => Err("max_edge changes nothing here: write it straight after a bend, as \
                in shape |> wrap(1m) |> max_edge(5cm)"
                .into()),
            _ => Err(format!("{name} works on a shape")),
        }
    }

    /// `detail 1mm` or `max_edge 5cm` on its own line, for all that follows.
    pub(super) fn set_fineness(&mut self, name: &str, x: &Expr, env: &mut Env) -> Res<()> {
        let v = self.eval(x, env)?;
        if name == "max_triangles" {
            let Val::Num(n, PLAIN) = v else {
                return Err("max_triangles needs a plain number, such as max_triangles 40000".into());
            };
            if n < 1.0 || n.fract() != 0.0 {
                return Err("max_triangles needs a whole number".into());
            }
            self.fine.max_triangles = Some(n as usize);
            return Ok(());
        }
        let size = small_length(name, &v)?;
        if self.made(name) > 0 {
            return Err(format!("{name} has to come before the first shape it should change"));
        }
        match name {
            "detail" if self.fine.coarser => self.fine.detail = self.fine.detail.map(|d| d.max(size)),
            "detail" => self.fine.detail = Some(size),
            _ => self.fine.max_edge = Some(size),
        }
        Ok(())
    }

    fn made(&self, name: &str) -> usize {
        self.fine.bends + if name == "detail" { self.fine.curves } else { 0 }
    }

    /// The fineness for a bend that is about to be made, written into its command.
    pub(super) fn fit_bend(&mut self, op: &mut Value) {
        self.fine.bends += 1;
        match self.fine.max_edge {
            Some(e) => op["max_edge"] = json!(neat(e)),
            // without a setting the bend itself splits coarse faces, by the size of the shape
            None => {
                if let Some(d) = self.fine.detail {
                    op["max_bend"] = json!(d);
                }
            }
        }
    }
}

fn small_length(name: &str, v: &Val) -> Res<f64> {
    match v {
        Val::Num(n, LENGTH) if *n >= 1e-6 => Ok(*n),
        Val::Num(_, LENGTH) => Err(format!("{name} has to be at least 0.001mm")),
        _ => Err(format!("{name} needs a length, such as {name} 1mm")),
    }
}

/// Sides of a full circle of radius `r`.
pub fn sides(r: f64, detail: f64) -> u32 {
    arc_steps(r, std::f64::consts::TAU, detail).clamp(6, 512) as u32
}

/// Rounding steps over a square edge.
pub fn steps(r: f64, detail: f64) -> f64 {
    arc_steps(r, std::f64::consts::FRAC_PI_2, detail).clamp(1, 32) as f64
}

/// Remarks about roundings that don't fit come once for every solid, so only the first few are
/// written out, then how many more there are. All other remarks stay.
pub fn brief(remarks: Vec<String>) -> Vec<String> {
    const MOST: usize = 5;
    let rounding = |s: &String| {
        ["bevel ", "_radius ", "larger than the sides allow", "so the surface pinches there"].iter().any(|w| s.contains(w))
    };
    let mut count = 0;
    let mut out: Vec<String> = Vec::new();
    for r in remarks {
        count += rounding(&r) as usize;
        if count <= MOST || !rounding(&r) {
            out.push(r);
        }
    }
    if count > MOST {
        out.push(format!("and {} more about roundings that do not fit", count - MOST));
    }
    out
}

fn mm(x: f64) -> String {
    format!("{} mm", (x * 1e4).round() / 10.0)
}

/// The largest radius that fits the corner at `b`, where so much of its two sides is `open` to it.
fn room(a: [f64; 3], b: [f64; 3], c: [f64; 3], open: [f64; 2]) -> Option<f64> {
    let way = |p: [f64; 3]| {
        let d = [p[0] - b[0], p[1] - b[1], p[2] - b[2]];
        let l = d.iter().map(|x| x * x).sum::<f64>().sqrt();
        d.map(|x| x / l.max(1e-20))
    };
    let (u, v) = (way(a), way(c));
    let inside = (0..3).map(|i| u[i] * v[i]).sum::<f64>().clamp(-1.0, 1.0).acos();
    let straight = std::f64::consts::PI - inside < 0.01 || inside < 0.01;
    (!straight).then(|| open[0].min(open[1]) * (inside / 2.0).tan())
}

/// How much of the legs before and after each point of a tube is open to its bend there. A closed tube
/// has its first point again at the end, and so in this list.
pub fn open_legs(c: &[[f64; 3]], bend: f64, looped: bool) -> Vec<[f64; 2]> {
    let n = c.len() - looped as usize;
    let mut open = open_sides(&c[..n], &vec![bend; n], looped);
    open.extend(looped.then(|| open[0]));
    open
}

/// Whether a line runs straight on through `b`.
pub fn straight(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> bool {
    let (u, v) = ([0, 1, 2].map(|i| b[i] - a[i]), [0, 1, 2].map(|i| c[i] - b[i]));
    let dot = |a: [f64; 3], b: [f64; 3]| (0..3).map(|i| a[i] * b[i]).sum::<f64>();
    dot(u, v) > 0.0 && dot(u, v).powi(2) > dot(u, u) * dot(v, v) * (1.0 - 1e-8)
}

/// A radius counts as too large from one percent on.
fn too_large(r: f64, room: f64) -> bool {
    r > room * 1.01 + 1e-7
}

/// Corners `[x, y, radius]` of a prism that can't be made as asked.
pub fn tight_corners(name: &str, corners: &[[f64; 3]], edge: f64) -> Vec<String> {
    let n = corners.len();
    let at = |i: usize| [corners[i % n][0], corners[i % n][1], 0.0];
    let radii: Vec<f64> = corners.iter().map(|c| c[2]).collect();
    let open = open_sides(&(0..n).map(at).collect::<Vec<_>>(), &radii, true);
    let (mut small, mut thin) = (Vec::new(), Vec::new());
    for i in 0..n {
        let r = corners[i][2];
        let Some(room) = room(at(i + n - 1), at(i), at(i + 1), open[i]) else { continue };
        if too_large(r, room) {
            small.push(format!("corner {} asks for {} and gets {}", i + 1, mm(r), mm(room)));
        } else if r > 0.0 && edge > r {
            thin.push(format!("corner {} ({})", i + 1, mm(r)));
        }
    }
    let mut out = Vec::new();
    if !small.is_empty() {
        out.push(format!(
            "{name}: the radius is larger than the sides allow (two corners share the side between them: each has half of it, and what the other leaves; a sharper corner needs more): {}",
            small.join(", ")
        ));
    }
    if !thin.is_empty() {
        out.push(format!(
            "{name}: the rounded edge of {} is larger than the radius of {}, so the surface pinches there; \
             use a smaller edge or a larger corner radius",
            mm(edge),
            thin.join(", ")
        ));
    }
    out
}

/// A leg of a tube so short that the bend beside it shrinks to less than the tube's own radius `r`,
/// where the tube would fold through itself.
pub fn short_leg(c: &[[f64; 3]], r: f64, bend: f64, looped: bool) -> Option<String> {
    let legs = c.len() - 1;
    let long = |k: usize| (0..3).map(|i| (c[k + 1][i] - c[k][i]).powi(2)).sum::<f64>().sqrt();
    let open = open_legs(c, bend, looped);
    // the legs before and after each corner; a closed tube also turns where it closes
    let corners = (1..legs).map(|k| (k - 1, k)).chain(looped.then_some((legs - 1, 0)));
    corners.filter_map(|(a, b)| {
        let way = open[b];
        let room = room(c[a], c[b], c[b + 1], way)?;
        // a bend takes at most 0.998 of what is open to it
        if room * 0.998 >= r {
            return None;
        }
        let (k, way) = if way[0] <= way[1] { (a, way[0]) } else { (b, way[1]) };
        // the bend itself, or what the tube needs at the least, as it lies along the leg
        let need = bend.max(2.01 * r) * way / room;
        Some(format!(
            "tube: the leg from point {} to {} is {}, too short for the bend; make it longer than {}",
            k + 1,
            k + 2,
            mm(long(k)),
            mm(need)
        ))
    })
    .next()
}

/// Points of a tube where the bend doesn't fit; a closed tube also bends where it closes.
pub fn tight_bends(c: &[[f64; 3]], bend: f64, looped: bool) -> Vec<String> {
    let open = open_legs(c, bend, looped);
    let closing = looped.then(|| (1, [c[c.len() - 2], c[0], c[1]]));
    let tight: Vec<String> = closing
        .into_iter()
        .chain(c.windows(3).enumerate().map(|(i, w)| (i + 2, [w[0], w[1], w[2]])))
        .filter_map(|(i, w)| Some((i, room(w[0], w[1], w[2], open[i - 1])?)))
        .filter(|(_, room)| too_large(bend, *room))
        .map(|(i, room)| {
            format!("point {i} gets {}", mm(room))
        })
        .collect();
    if tight.is_empty() {
        return tight;
    }
    vec![format!("tube: a bend of {} is larger than the sides allow: {}", mm(bend), tight.join(", "))]
}

/// A lathe outline whose ends are neither joined nor on the axis.
pub fn open_outline(p: &[[f64; 2]]) -> Option<String> {
    let (first, last) = (p[0], p[p.len() - 1]);
    let same = (0..2).all(|i| (first[i] - last[i]).abs() < 1e-7);
    if same || (first[0] < 1e-7 && last[0] < 1e-7) {
        return None;
    }
    Some(
        "lathe: this outline is open, so it is closed with flat discs across the axis. For a ring end on \
         the first point again; if you want the discs, start and end at radius 0m"
            .into(),
    )
}

impl Run {
    /// Says something about the function that runs now, once for each line.
    pub(super) fn note(&mut self, text: String) {
        let (line, text) = match self.here {
            0 => (self.line, text),
            here => (self.used_on, format!("{text} (line {} of {})", self.line, self.files[here].label()))
        };
        let kind = |s: &str| s.split(':').take(2).map(|p| p.split_once(" of ").map_or(p, |x| x.0).to_string()).collect::<Vec<_>>();
        if !self.notes.iter().any(|(l, t)| *l == line && kind(t) == kind(&text)) {
            self.notes.push((line, text));
        }
    }

    /// How far a curve may stray, for a shape that is about to be made.
    pub(super) fn curve(&mut self) -> Option<f64> {
        self.fine.curves += 1;
        self.fine.detail
    }

    /// Runs the body of a `for` for each value: shapes are joined, anything else becomes a list.
    pub(super) fn repeat(&mut self, name: &str, turns: Vec<Val>, body: &Expr, env: &mut Env) -> Res<Val> {
        let (mut shapes, mut blobs, mut list) = (Vec::new(), Vec::new(), Vec::new());
        let mut shape = false;
        for v in turns {
            env.push((name.to_string(), v));
            let r = self.eval(body, env);
            env.pop();
            match r? {
                // nothing() leaves this turn out, whatever the others make
                Val::Shape(s) if s.is_empty() => {}
                Val::Shape(s) => {
                    shape = true;
                    shapes.extend(s.iter().cloned());
                }
                Val::Blob(b) => {
                    shape = true;
                    blobs.extend(b.iter().cloned());
                }
                v => list.push(v),
            }
            if shape && !list.is_empty() {
                return Err("the body of 'for' must make a shape every time, or a value every time".into());
            }
            if shapes.len().max(blobs.len()) > MAX_PIECES {
                return Err(format!("this loop makes more than {MAX_PIECES} solids"));
            }
        }
        if !blobs.is_empty() {
            return Ok(Val::Blob(blobs.into()));
        }
        Ok(if shape || list.is_empty() { Val::Shape(shapes.into()) } else { Val::List(list.into()) })
    }

    /// Remembers which line made each new solid, for messages about it. A line inside a file the script
    /// uses is kept in words; the line that calls it is added on the way out.
    pub(super) fn marked(&self, v: Val, line: usize) -> Val {
        let inside = self.here != 0;
        let new = |p: &Piece| p.core.is_object() && p.core.get(LINE).is_none() && !(inside && p.core.get(FROM).is_some());
        let (key, mark) = match inside {
            true => (FROM, json!(format!("line {line} of {}", self.files[self.here].label()))),
            false => (LINE, json!(line)),
        };
        match v {
            Val::Shape(mut s) if s.iter().any(new) => {
                let mut keep = Vec::new();
                // copies of one solid keep sharing one recipe
                let mut done: std::collections::HashMap<*const Value, Rc<Value>> = Default::default();
                for p in Rc::make_mut(&mut s).iter_mut().filter(|p| new(p)) {
                    // Newly decoded raw meshes can be large. Mark an exclusively
                    // owned recipe in place, leaving shared recipes untouched.
                    if let Some(core) = Rc::get_mut(&mut p.core) {
                        core[key] = mark.clone();
                        continue;
                    }
                    let marked = done.entry(Rc::as_ptr(&p.core)).or_insert_with(|| {
                        let mut core = (*p.core).clone();
                        core[key] = mark.clone();
                        core.into()
                    });
                    // the old recipe has to live as long as its address is a key
                    keep.push(std::mem::replace(&mut p.core, marked.clone()));
                }
                Val::Shape(s)
            }
            v => v,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tight_corners_explains_the_side_limit() {
        let corners = [[-0.1, 0.0, 0.0], [0.1, 0.0, 0.0], [0.1, 0.16, 0.11], [-0.1, 0.16, 0.11]];
        let msgs = tight_corners("prism", &corners, 0.0);
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].contains("share the side between them"), "{msgs:?}");
        assert!(msgs[0].contains("corner 3 asks for 110 mm and gets 100 mm"), "{msgs:?}");
    }
}
