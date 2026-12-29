//! Lines that lean, such as the track of a roller coaster: `route` makes one, and rails, copies,
//! supports and riding parts take their places from it.

use std::rc::Rc;

use glam::{DMat3, DVec3};
use reze_geom::modify::Path;
use serde_json::json;

use super::ask::Args;
use super::place::turning;
use super::{fineness, neat, Env, Expr, Mat, Piece, Res, Run, Shape, Val, ANGLE, LENGTH, MAX_PIECES, PLAIN};

pub struct Line {
    points: Vec<[f64; 3]>,
    /// Degrees at each point.
    banks: Vec<f64>,
    pub path: Path,
}

const POINTS: &str = "points such as [0m, 4m, 10m] or, leaning 30 degrees to the right, [0m, 4m, 10m, 30deg]";

impl Line {
    fn new(v: Vec<Val>) -> Res<Line> {
        let (mut points, mut banks) = (Vec::new(), Vec::new());
        fn add(v: &Val, points: &mut Vec<[f64; 3]>, banks: &mut Vec<f64>) -> Option<()> {
            match v {
                Val::Spot(p, d, _) if *d == LENGTH || *p == [0.0; 3] => {
                    points.push(*p);
                    banks.push(0.0);
                }
                Val::List(l) => match &l[..] {
                    [Val::Num(x, a), Val::Num(y, b), Val::Num(z, c), Val::Num(bank, e)] => {
                        let long = |n: &f64, d| d == LENGTH || *n == 0.0 && d == PLAIN;
                        if !(long(x, *a) && long(y, *b) && long(z, *c) && (*e == ANGLE || *bank == 0.0 && *e == PLAIN)) {
                            return None;
                        }
                        points.push([*x, *y, *z]);
                        banks.push(bank.to_degrees());
                    }
                    l => l.iter().try_for_each(|v| add(v, points, banks))?,
                },
                _ => return None,
            }
            Some(())
        }
        for (i, v) in v.iter().enumerate() {
            add(v, &mut points, &mut banks).ok_or_else(|| format!("route: value {} is no point; it takes {POINTS}", i + 1))?;
        }
        let at: Vec<DVec3> = points.iter().map(|p| DVec3::from_array(*p)).collect();
        let lean: Vec<f64> = banks.iter().map(|b| b.to_radians()).collect();
        let path = Path::banked(&at, &lean).map_err(|e| e.message)?;
        Ok(Line { points, banks, path })
    }

    pub fn fields(&self, op: &mut serde_json::Value) {
        op["banks"] = json!(self.banks);
    }
    pub fn points(&self) -> &[[f64; 3]] {
        &self.points
    }

    /// A distance along the line; only a closed one goes on past its end.
    pub fn check(&self, what: &str, d: f64) -> Res<()> {
        let l = self.path.length();
        if self.path.looped() || (-1e-6..=l + 1e-6).contains(&d) {
            return Ok(());
        }
        Err(format!("{what}: {d:.3}m is off the line, which goes from 0m to {l:.3}m"))
    }

    /// The part of the line between two distances that may be left out.
    fn piece(&self, a: &mut Args, i: usize) -> Res<Option<[f64; 2]>> {
        if a.v[i..=i + 1].iter().all(|v| matches!(v, Val::Unset)) {
            return Ok(None);
        }
        let l = self.path.length();
        let (from, to) = (a.num_or(i, LENGTH, 0.0)?, a.num_or(i + 1, LENGTH, l)?);
        for d in [from, to] {
            if !(-1e-6..=l + 1e-6).contains(&d) {
                return Err(format!("{}: {d:.3}m is off the line, which goes from 0m to {l:.3}m", a.name));
            }
        }
        if to - from < 1e-6 {
            return Err(format!("{}: 'to' has to lie past 'from'", a.name));
        }
        Ok(Some([from.max(0.0), to.min(l)]))
    }

    pub fn place(&self, d: f64, base: f64) -> Mat {
        let (p, turn) = self.path.seat(d, base);
        turning(turn, DVec3::ZERO, p)
    }
}

pub fn line(a: &mut Args, i: usize) -> Res<Rc<Line>> {
    match a.take(i) {
        Val::Line(l) => Ok(l),
        _ => Err(format!("{}: value {} should be a line made with route({POINTS}, ...)", a.name, i + 1)),
    }
}

/// `shape |> along(count or spacing, line, from?, to?)`: every copy stands on its own, so equal ones can share a mesh.
pub fn along(s: &Shape, v: &[Val]) -> Res<Val> {
    let mut v = v.to_vec();
    if v.len() > 4 {
        return Err("along got too many values. Use along(count or spacing, line, from?, to?)".into());
    }
    v.resize(4, Val::Unset);
    let mut a = Args { name: "along", v };
    let line = line(&mut a, 1)?;
    let length = line.path.length();
    let [from, to] = line.piece(&mut a, 2)?.unwrap_or([0.0, length]);
    // An explicit whole lap has the same seam as an implicit one, even after a little rounding.
    let round = line.path.looped() && from == 0.0 && length - to < 1e-9;
    let span = if round { length } else { to - from };
    let (count, step) = match a.take(0) {
        Val::Num(n, PLAIN) if n >= 1.0 && n.fract() == 0.0 => {
            let gaps = if round { n } else { (n - 1.0).max(1.0) };
            (n, span / gaps)
        }
        Val::Num(n, PLAIN) => return Err(format!("along: the count is a whole number from 1, not {n}")),
        Val::Num(step, LENGTH) if step > 0.0 => {
            // Leave half a step for the seam, but always place the first copy.
            let last = if round { (span / step - 0.5).max(0.0) } else { span / step + 1e-6 };
            (last.floor() + 1.0, step)
        }
        _ => return Err("along needs a count or a spacing first: along(1.2m, line)".into()),
    };
    if !count.is_finite() || count > MAX_PIECES as f64 || count * (s.len().max(1) as f64) > MAX_PIECES as f64 {
        return Err(format!("along: that makes over {MAX_PIECES} solids; put them farther apart"));
    }
    let mut out = Vec::with_capacity(count as usize * s.len());
    for i in 0..count as usize {
        let m = line.place(from + step * i as f64, 0.0);
        out.extend(s.iter().map(|p| p.moved(&m)));
    }
    Ok(Val::Shape(out.into()))
}

impl Run {
    pub(super) fn on_line(&mut self, name: &str, mut a: Args) -> Res<Val> {
        match name {
            "route" => Line::new(a.v).map(|l| Val::Line(l.into())),
            "point_on" => {
                let line = line(&mut a, 0)?;
                let (d, x, y) = (a.num(1, LENGTH)?, a.num(2, LENGTH)?, a.num(3, LENGTH)?);
                line.check(name, d)?;
                let (p, f) = line.path.frame(d);
                Ok(Val::Spot((p + f.x_axis * x + f.y_axis * y).to_array(), LENGTH, Some(f.y_axis.to_array())))
            }
            "ride" => {
                let (s, line) = (a.shape(0)?, line(&mut a, 1)?);
                let (d, base) = (a.num(2, LENGTH)?, a.num_or(3, LENGTH, 0.0)?);
                line.check(name, d)?;
                let m = line.place(d, base);
                Ok(Val::Shape(s.iter().map(|p| p.moved(&m)).collect::<Vec<_>>().into()))
            }
            "rail" => {
                let line = line(&mut a, 0)?;
                let r = a.num(1, LENGTH)?;
                if r <= 0.0 {
                    return Err("rail: the radius must be more than zero".into());
                }
                let (x, y) = (a.num(2, LENGTH)?, a.num(3, LENGTH)?);
                let piece = line.piece(&mut a, 4)?;
                let sides = match self.fine.detail {
                    Some(d) => fineness::sides(r, d).max(12),
                    None => 24,
                };
                let ring = (0..sides).map(|i| std::f64::consts::TAU * i as f64 / sides as f64).map(|t| [x + r * t.cos(), y + r * t.sin()]);
                Ok(swept(&line, ring.collect(), piece))
            }
            _ => {
                let line = line(&mut a, 0)?;
                let bad = "sweep: the outline is a list of points left of the line and above it, such as [[-5cm, 0cm], [5cm, 0cm], [5cm, 20cm], [-5cm, 20cm]]";
                let Val::List(l) = a.take(1) else { return Err(bad.into()) };
                let mut ring = Vec::new();
                for p in l.iter() {
                    let Val::List(p) = p else { return Err(bad.into()) };
                    let [Val::Num(x, a), Val::Num(y, b)] = p[..] else { return Err(bad.into()) };
                    if a != LENGTH && x != 0.0 || b != LENGTH && y != 0.0 {
                        return Err(bad.into());
                    }
                    ring.push([x, y]);
                }
                if ring.len() < 3 {
                    return Err(bad.into());
                }
                let piece = line.piece(&mut a, 2)?;
                Ok(swept(&line, ring, piece))
            }
        }
    }
}

fn swept(line: &Line, ring: Vec<[f64; 2]>, piece: Option<[f64; 2]>) -> Val {
    let far = ring.iter().map(|p| p[0].hypot(p[1])).fold(0.0, f64::max);
    let (lo, hi) = line.path.bounds();
    let mut op = json!({"op": "sweep_profile", "profile": ring.iter().map(|p| p.map(neat)).collect::<Vec<_>>(), "path": line.points});
    line.fields(&mut op);
    if let Some(piece) = piece {
        op["span"] = json!(piece);
    }
    Val::Shape(vec![Piece::new(op, (lo - far).to_array(), (hi + far).to_array())].into())
}

/// Where a riding part stands and goes.
pub struct Ride {
    line: Rc<Line>,
    from: f64,
    base: f64,
    /// From the file it was drawn in to where that file stands now, with its scale.
    out: DMat3,
}

impl Ride {
    pub fn seen(&self, out: DMat3) -> Ride {
        Ride { line: self.line.clone(), out: out * self.out, ..*self }
    }
    pub fn start(&self) -> (Mat, [f64; 3]) {
        let m = self.line.place(self.from, self.base);
        (m, [m[3], m[7], m[11]])
    }
    /// How far the line leads round and back, if it does.
    pub fn length(&self) -> f64 {
        self.line.path.length()
    }
    pub fn check(&self, name: &str, v: f64) -> Res<()> {
        for d in [-0.5, 0.5] {
            self.line.check(&format!("'{name}' leaves its line: moved {v:.3}m"), self.from + v + d * self.base)?;
        }
        Ok(())
    }
    /// Turn and shift since the start, `v` meters on.
    pub fn go(&self, v: f64) -> (DMat3, DVec3) {
        let ((p0, r0), (p, r)) = (self.line.path.seat(self.from, self.base), self.line.path.seat(self.from + v, self.base));
        (self.out * (r * r0.transpose()) * self.out.inverse(), self.out * (p - p0))
    }
}

impl Run {
    /// `ride LINE from 12m base 2m` of a part.
    pub(super) fn rider(&mut self, (line, from, base): &(Expr, Expr, Option<Expr>), env: &mut Env) -> Res<Ride> {
        let mut long = |r: &mut Run, x: &Expr, what: &str| match r.eval(x, env)? {
            Val::Num(n, LENGTH) => Ok(n),
            Val::Num(0.0, PLAIN) => Ok(0.0),
            _ => Err(format!("ride: {what} is a distance such as 12m")),
        };
        let from = long(self, from, "the start")?;
        let base = base.as_ref().map_or(Ok(0.0), |b| long(self, b, "the wheelbase"))?;
        let Val::Line(line) = self.eval(line, env)? else {
            return Err("ride needs a line made with route: ride track from 12m".into());
        };
        let ride = Ride { line, from, base, out: DMat3::IDENTITY };
        for d in [from - base / 2.0, from + base / 2.0] {
            ride.line.check("ride", d)?;
        }
        Ok(ride)
    }
}
