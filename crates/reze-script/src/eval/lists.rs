//! Lists, loop ranges, `$(value)` in texts and @ lines, small math and clip keys.

use serde_json::{json, Value};

use super::{dim_name, neat, num_text, Dim, Env, Expr, Res, Run, Val, ANGLE, LENGTH, PLAIN};
use super::{MAX_PIECES, MAX_SCRIPT_LOOP_ITERATIONS};
use crate::parse::Bit;

mod layout;

/// Functions that take numbers in a row, where a point stands for its three numbers.
const ROWS: [&str; 26] = [
    "prism", "hull", "lathe", "tube", "along", "bend_along", "lattice", "box", "cylinder", "cone",
    "sphere", "torus", "move", "scale", "slice", "faces", "grid", "ring", "min", "max", "key", "bevel",
    "scatter", "displace", "smooth", "remesh",
];

/// Lists given to a function are written out as single values.
pub fn spread(name: &str, v: Vec<Val>) -> Vec<Val> {
    let points = ROWS.contains(&name);
    let corner = matches!(name, "outline" | "half");
    if matches!(name, "len" | "route" | "sweep" | "coast" | "sketch" | "split" | "repeat") || !v.iter().any(|x| matches!(x, Val::List(_)) || (points || corner) && matches!(x, Val::Spot(..))) {
        return v;
    }
    fn add(x: Val, points: bool, out: &mut Vec<Val>) {
        match x {
            Val::List(l) => l.iter().for_each(|x| add(x.clone(), points, out)),
            Val::Spot(p, d, _) if points => out.extend(p.map(|n| Val::Num(n, d))),
            x => out.push(x),
        }
    }
    let mut out = Vec::new();
    if corner {
        corners(v, &mut out);
        return out;
    }
    v.into_iter().for_each(|x| add(x, points, &mut out));
    out
}

/// Outline corners as x, y, radius. A point `[x, y]` of its own, not followed by a radius, is sharp.
fn corners(v: Vec<Val>, out: &mut Vec<Val>) {
    let number = |x: &Val| matches!(x, Val::Num(..) | Val::Formula(..));
    let mut left = v.into_iter().peekable();
    while let Some(x) = left.next() {
        match x {
            Val::List(l) => {
                let pair = l.len() == 2 && l.iter().all(number);
                corners(l.to_vec(), out);
                if pair && !left.peek().is_some_and(number) {
                    out.push(Val::Num(0.0, LENGTH));
                }
            }
            Val::Spot(p, d, _) => out.extend(p.map(|n| Val::Num(n, d))),
            x => out.push(x),
        }
    }
}

/// `+` between lists puts one after the other.
pub fn joined(op: &str, a: &Val, b: &Val) -> Option<Res<Val>> {
    let items = |v: &Val| match v {
        Val::List(l) => Some(l.to_vec()),
        Val::Spot(p, d, _) => Some(p.map(|n| Val::Num(n, *d)).to_vec()),
        _ => None,
    };
    if !matches!(a, Val::List(_)) && !matches!(b, Val::List(_)) {
        return None;
    }
    Some(match (op, items(a), items(b)) {
        ("+", Some(a), Some(b)) => Ok(Val::List([a, b].concat().into())),
        _ => Err(format!("'{op}' doesn't work on a list; + joins two lists, and for p in list: ... goes through one")),
    })
}

fn same_unit(name: &str, v: &[Val]) -> Res<Dim> {
    let mut unit = None;
    for x in v {
        let d = match x {
            Val::Num(n, PLAIN) if *n == 0.0 => continue,
            Val::Num(_, d) | Val::Formula(_, d) => *d,
            _ => return Err(format!("{name} needs numbers; for a shape use min_x(shape), max_y(shape) ...")),
        };
        match unit {
            Some(u) if u != d => {
                return Err(format!("{name}: can't compare {} and {}", dim_name(u), dim_name(d)))
            }
            _ => unit = Some(d),
        }
    }
    Ok(unit.unwrap_or(PLAIN))
}

fn formula(x: &Val) -> String {
    match x {
        Val::Num(n, _) => num_text(*n),
        Val::Formula(f, _) => f.clone(),
        _ => String::new(),
    }
}

/// abs, min, max, sqrt, hypot, pow, len and key. They also work on formulas inside a warp.
pub fn math(name: &str, v: &[Val]) -> Option<Res<Val>> {
    if let Some(result) = layout::call(name, v) {
        return Some(result);
    }
    let bent = v.iter().any(|x| matches!(x, Val::Formula(..)));
    Some(match (name, v) {
        ("len", [Val::List(l)]) => Ok(Val::Num(l.len() as f64, PLAIN)),
        ("len", [Val::Spot(..)]) => Ok(Val::Num(3.0, PLAIN)),
        ("len", [Val::Shape(s)]) if s.is_empty() => Ok(Val::Num(0.0, PLAIN)),
        ("len", _) => Err("len needs one list; for a point use length(point)".into()),
        ("abs", [Val::Formula(f, d)]) => Ok(Val::Formula(format!("abs({f})"), *d)),
        ("min" | "max", v) if v.len() > 1 => same_unit(name, v).map(|d| {
            if bent {
                let all = v.iter().map(formula).reduce(|a, b| format!("{name}({a},{b})"));
                return Val::Formula(all.unwrap_or_default(), d);
            }
            let n = v.iter().filter_map(|x| if let Val::Num(n, _) = x { Some(*n) } else { None });
            Val::Num(if name == "min" { n.fold(f64::MAX, f64::min) } else { n.fold(f64::MIN, f64::max) }, d)
        }),
        // the root of a squared length is a length
        ("sqrt", [Val::Num(n, _)]) if *n < 0.0 => Err("sqrt: the number can't be negative".into()),
        ("sqrt", [x @ (Val::Num(_, d) | Val::Formula(_, d))]) => root(x, *d),
        ("hypot", v) if v.len() > 1 => same_unit(name, v).map(|d| {
            if bent {
                let all: Vec<String> = v.iter().map(formula).map(|f| format!("{f}*{f}")).collect();
                return Val::Formula(format!("sqrt({})", all.join("+")), d);
            }
            let n = v.iter().filter_map(|x| if let Val::Num(n, _) = x { Some(*n) } else { None });
            Val::Num(n.fold(0.0, f64::hypot), d)
        }),
        ("hypot", _) => Err("hypot needs two or more sides, such as hypot(3m, 4m)".into()),
        ("pow", [x, Val::Num(n, PLAIN)]) => pow(x, *n),
        ("pow", _) => Err("pow needs a number and a plain power, such as pow(3m, 2)".into()),
        ("key", v) => key(v),
        _ => return None,
    })
}

/// The square root, which halves the unit: an area gives a length.
fn root(x: &Val, d: Dim) -> Res<Val> {
    if d.0 % 2 != 0 || d.1 % 2 != 0 {
        return Err(format!(
            "sqrt needs a plain number or a square such as 3m*3m, not {}; for the long side of a right angle use hypot(3m, 4m)",
            dim_name(d)
        ));
    }
    let half = (d.0 / 2, d.1 / 2);
    Ok(match x {
        Val::Num(n, _) => Val::Num(n.sqrt(), half),
        x => Val::Formula(format!("sqrt({})", formula(x)), half),
    })
}

fn pow(x: &Val, n: f64) -> Res<Val> {
    let whole = n.fract() == 0.0 && n.abs() <= 16.0;
    let raised = |d: Dim| (d.0.saturating_mul(n.round() as i8), d.1.saturating_mul(n.round() as i8));
    match x {
        Val::Num(x, d) if *d == PLAIN || whole => match x.powf(n) {
            r if r.is_finite() => Ok(Val::Num(r, if *d == PLAIN { PLAIN } else { raised(*d) })),
            _ => Err(format!("pow({x}, {n}) has no answer")),
        },
        Val::Formula(f, d) if whole && n >= 1.0 => {
            Ok(Val::Formula(format!("({})", vec![f.as_str(); n as usize].join("*")), raised(*d)))
        }
        // counted in meters; the unit goes by the nearest whole power
        Val::Formula(f, d) if n > 0.0 && n.is_finite() => Ok(Val::Formula(format!("pow({f},{n})"), raised(*d))),
        Val::Formula(..) => Err(format!("pow inside a warp needs a power above 0, not {n}; for a negative one divide: 1/pow(a, 2)")),
        Val::Num(..) => Err("pow of a number with a unit needs a whole power; for a root use sqrt".into()),
        _ => Err("pow needs a number".into()),
    }
}

/// `key(time, x,y,z)`, `key(time, x,y,z,w)` or `key(time, axis, angle)`: one key of a clip track.
fn key(v: &[Val]) -> Res<Val> {
    let n: Option<Vec<(f64, Dim)>> =
        v.iter().map(|x| if let Val::Num(n, d) = x { Some((neat(*n), *d)) } else { None }).collect();
    match n.as_deref() {
        Some([(t, PLAIN), (x, a), (y, b), (z, c), (angle, ANGLE)]) if [a, b, c].iter().all(|d| **d == PLAIN) => {
            let angle = format!("{} deg", neat(angle.to_degrees()));
            Ok(Val::Json(json!({"time_s": plain(*t), "axis": [plain(*x), plain(*y), plain(*z)], "angle": angle}).into()))
        }
        Some([(t, PLAIN), rest @ ..])
            if rest.len() == 3 && rest.iter().all(|r| r.1 == PLAIN || r.1 == LENGTH)
                || rest.len() == 4 && rest.iter().all(|r| r.1 == PLAIN) =>
        {
            let value: Vec<Value> = rest.iter().map(|r| plain(r.0)).collect();
            Ok(Val::Json(json!({"time_s": plain(*t), "value": value}).into()))
        }
        _ => Err("key needs a time in seconds and what it is then: key(1.5, [0m, 2cm, 0m]) for a move, \
            key(1.5, [0,1,0], 90deg) for a turn"
            .into()),
    }
}

/// A number the way people write it: 3, not 3.0.
fn plain(n: f64) -> Value {
    let n = neat(n);
    if n.fract() == 0.0 && n.abs() < 1e15 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

/// A value as JSON: meters and radians, as the plain commands take them.
fn as_json(v: &Val) -> Res<Value> {
    Ok(match v {
        Val::Num(n, _) => plain(*n),
        Val::Text(s) => json!(s),
        Val::Bool(b) => json!(b),
        Val::Json(j) => (**j).clone(),
        Val::Spot(p, ..) => p.iter().map(|n| plain(*n)).collect(),
        Val::List(l) => l.iter().map(as_json).collect::<Res<Vec<_>>>()?.into(),
        Val::Shape(s) if s.is_empty() => json!([]),
        _ => return Err("$( ) takes a number, a text, a point or a list here, not a shape".into()),
    })
}

fn as_text(v: &Val) -> Res<String> {
    match v {
        Val::Num(n, PLAIN) => Ok(plain(*n).to_string()),
        Val::Text(s) => Ok(s.clone()),
        Val::Num(_, d) => Err(format!(
            "$( ) inside quotes takes a plain number or a text, not {}; outside quotes it can have a unit",
            dim_name(*d)
        )),
        _ => Err("$( ) inside quotes takes a plain number or a text".into()),
    }
}

impl Run {
    /// A text with its `$(value)` places filled in.
    pub(super) fn text(&mut self, bits: &[Bit], env: &mut Env) -> Res<String> {
        let mut out = String::new();
        for b in bits {
            match b {
                Bit::Text(s) => out += s,
                Bit::Value(x) => out += &as_text(&self.eval(x, env)?)?,
            }
        }
        Ok(out)
    }

    /// An @ line with its values filled in, as JSON.
    pub(super) fn command(&mut self, bits: &[Bit], env: &mut Env) -> Res<Value> {
        let (mut out, mut quoted) = (String::new(), false);
        for b in bits {
            match b {
                Bit::Text(s) => {
                    let mut escaped = false;
                    for c in s.chars() {
                        quoted ^= c == '"' && !escaped;
                        escaped = c == '\\' && !escaped;
                    }
                    out += s;
                }
                Bit::Value(x) => {
                    let v = self.eval(x, env)?;
                    if quoted {
                        let s = json!(as_text(&v)?).to_string();
                        out += &s[1..s.len() - 1];
                    } else {
                        out += &as_json(&v)?.to_string();
                    }
                }
            }
        }
        serde_json::from_str(&out).map_err(|e| format!("this @ command is not valid JSON: {e}"))
    }

    pub(super) fn list(&mut self, items: &[Expr], env: &mut Env) -> Res<Val> {
        let v = items.iter().map(|x| self.eval(x, env)).collect::<Res<Vec<_>>>()?;
        Ok(Val::List(v.into()))
    }

    pub(super) fn item(&mut self, list: &Expr, at: &Expr, env: &mut Env) -> Res<Val> {
        let list = self.eval(list, env)?;
        let Val::Num(i, PLAIN) = self.eval(at, env)? else {
            return Err("the place in a list is a plain number, counted from 0".into());
        };
        let n = match &list {
            Val::List(l) => l.len(),
            Val::Spot(..) => 3,
            _ => return Err("[ ] right after a name picks from a list, and this is not a list".into()),
        };
        if i < 0.0 || i.fract() != 0.0 || i >= n as f64 {
            return Err(format!("this list has {n} values, 0 to {}, and no number {i}", n as i64 - 1));
        }
        Ok(match list {
            Val::List(l) => l[i as usize].clone(),
            Val::Spot(p, d, _) => Val::Num(p[i as usize], d),
            _ => Val::Unset,
        })
    }

    /// What a `for` goes through: the numbers of `from..to`, or the values of a list.
    pub(super) fn turns(&mut self, from: &Expr, to: Option<&Expr>, env: &mut Env) -> Res<Vec<Val>> {
        let first = self.eval(from, env)?;
        let Some(to) = to else {
            let all = match first {
                Val::List(l) => l.to_vec(),
                Val::Spot(p, d, _) => p.map(|n| Val::Num(n, d)).to_vec(),
                Val::Shape(s) if s.is_empty() => Vec::new(),
                _ => return Err("'for' goes through a range such as 0..4, or a list".into()),
            };
            return self.spend(all.len()).map(|_| all);
        };
        let (Val::Num(a, PLAIN), Val::Num(b, PLAIN)) = (first, self.eval(to, env)?) else {
            return Err("a 'for' range needs plain numbers".into());
        };
        // The index is an f64 while the body runs. Beyond 2^53, consecutive integers alias.
        const MAX_EXACT_INTEGER: f64 = 9_007_199_254_740_991.0;
        if [a, b].iter().any(|v| !v.is_finite() || v.fract() != 0.0 || v.abs() > MAX_EXACT_INTEGER) {
            return Err("a 'for' range needs exactly representable integer endpoints".into());
        }
        let (a, b) = (a as i64, b as i64);
        // The number of solids alone cannot bound the work if the body makes nothing.
        if b - a > MAX_PIECES as i64 {
            return Err(format!("this loop exceeds {MAX_PIECES} iterations"));
        }
        self.spend((b - a).max(0) as usize)?;
        Ok((a..b).map(|i| Val::Num(i as f64, PLAIN)).collect())
    }

    /// Nested loops and function calls share one budget, taken before the body runs and never given
    /// back.
    fn spend(&mut self, iterations: usize) -> Res<()> {
        let Some(left) = self.loop_iterations_left.checked_sub(iterations) else {
            return Err(format!("script exceeds {MAX_SCRIPT_LOOP_ITERATIONS} total for-loop iterations"));
        };
        self.loop_iterations_left = left;
        Ok(())
    }
}
