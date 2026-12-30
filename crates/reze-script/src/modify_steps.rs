//! Modifier and edit steps: along, ring, scatter, remesh and so on; faces and what follows are in edit_steps.rs.

use super::*;

const NAMES: [&str; 15] = [
    "along", "bend_along", "ring", "grid", "scatter", "decimate", "remesh", "smooth", "displace",
    "lattice", "shrinkwrap", "wrap_on", "slice", "wireframe", "tile_uv",
];

fn usage(name: &str) -> &'static str {
    match name {
        "along" => "along(count or spacing, x,y,z, x,y,z, ...) or along(count or spacing, body, x,y,z, ...) to follow a surface, or along(count or spacing, line, from?, to?)",
        "bend_along" => "bend_along(x,y,z, x,y,z, ...) or bend_along(body, x,y,z, ...) to lie on a surface, or bend_along(line)",
        "ring" => "ring(count, radius)",
        "grid" => "grid(nx,ny,nz, spacing) or grid(nx,ny,nz, sx,sy,sz)",
        "scatter" => "scatter(surface, count, seed, smallest, largest, tilt)",
        "decimate" => "decimate(share of triangles to keep, or a triangle count)",
        "remesh" => "remesh(triangle size)",
        "smooth" => "smooth(strength 0..1, times)",
        "displace" => "displace(amount, noise size, seed)",
        "lattice" => "lattice(nx,ny,nz, i,j,k, dx,dy,dz, ...) with i counted from 0",
        "shrinkwrap" => "shrinkwrap(target, offset)",
        "wrap_on" => "wrap_on(body, \"+z\" \"-z\" \"+x\" \"-x\" \"+y\" \"-y\" or \"around\")",
        "slice" => "slice(\"+y\", height) or slice(px,py,pz, nx,ny,nz)",
        "tile_uv" => "tile_uv(u, v) or tile_uv(u, v, offset_u, offset_v)",
        _ => "wireframe(thickness)",
    }
}

/// `v[i]` as a number of the given kind.
fn number(name: &str, v: &[Val], i: usize, want: Dim) -> Res<f64> {
    match v.get(i) {
        Some(Val::Num(x, d)) if *d == want || (*x == 0.0 && *d == PLAIN) => Ok(neat(*x)),
        Some(Val::Num(_, d)) => Err(format!(
            "{name}: value {} should be {}, not {}. Use {}",
            i + 1,
            dim_name(want),
            dim_name(*d),
            usage(name)
        )),
        _ => Err(format!("{name} is missing a value or got the wrong kind. Use {}", usage(name))),
    }
}

fn whole(name: &str, v: &[Val], i: usize) -> Res<u32> {
    let n = number(name, v, i, PLAIN)?;
    if n >= 0.0 && n.fract() == 0.0 && n <= 1e7 {
        Ok(n as u32)
    } else {
        Err(format!("{name}: value {} should be a whole number, got {n}", i + 1))
    }
}

fn triple(name: &str, v: &[Val], i: usize, want: Dim) -> Res<[f64; 3]> {
    Ok([
        number(name, v, i, want)?,
        number(name, v, i + 1, want)?,
        number(name, v, i + 2, want)?,
    ])
}

fn points(name: &str, v: &[Val], from: usize) -> Res<Vec<[f64; 3]>> {
    if v.len() < from + 6 || !(v.len() - from).is_multiple_of(3) {
        return Err(format!("{name} needs two or more points. Use {}", usage(name)));
    }
    (from..v.len())
        .step_by(3)
        .map(|i| triple(name, v, i, LENGTH))
        .collect()
}

fn axis(name: &str, s: &str) -> Res<[f64; 3]> {
    let (sign, a) = match s.split_at_checked(1) {
        Some(("+", a)) => (1.0, a),
        Some(("-", a)) => (-1.0, a),
        _ => (1.0, s),
    };
    match a {
        "x" => Ok([sign, 0.0, 0.0]),
        "y" => Ok([0.0, sign, 0.0]),
        "z" => Ok([0.0, 0.0, sign]),
        _ => Err(format!("{name}: the direction is \"+x\", \"-x\", \"+y\", \"-y\", \"+z\" or \"-z\"")),
    }
}

/// Wraps every piece in one modify op.
fn each(s: &[Piece], size: Option<Bounds>, fields: Value) -> Res<Val> {
    let name = fields["kind"].as_str().unwrap_or("modify");
    let bends = ["bend_along", "lattice", "shrinkwrap", "wrap_on"].iter().any(|k| fields["kind"] == *k);
    let out: Vec<Piece> = s
        .iter()
        .map(|p| {
            let new = p.wrapped(name, size, |inner| modify(&fields, inner))?;
            Ok(if bends { new.bent() } else { new })
        })
        .collect::<Res<_>>()?;
    Ok(Val::Shape(out.into()))
}

/// A slice of an imported sheet of parts, cut at once. Otherwise every copy of the strip would carry
/// the whole sheet. Solids the strip has nothing of are dropped, unless nothing else is left.
/// A cut with any other error or a remark waits for the build, which reports it.
fn sliced(s: &[Piece], fields: &Value) -> Res<Vec<Piece>> {
    let cut = s.iter().map(|p| {
        let mut missed = false;
        let new = p.wrapped("slice", None, |inner| {
            let op = modify(fields, inner);
            let mut at = &op["inner"];
            while at["op"] == "transform" || at["op"] == "mirror" {
                at = &at["inner"];
            }
            if at["op"] != "raw_mesh" {
                return op;
            }
            match reze_geom::known::mesh_now(&op) {
                Ok(Some(mesh)) => return json!({"op": "raw_mesh", "mesh": mesh}),
                Ok(None) => {}
                Err(e) => missed = reze_geom::csg::is_nothing(&e.message),
            }
            op
        })?;
        Ok((new, missed))
    });
    let cut: Vec<(Piece, bool)> = cut.collect::<Res<_>>()?;
    let some_left = cut.iter().any(|(p, missed)| !missed && p.extra.is_none());
    Ok(cut.into_iter().filter(|(_, missed)| !(*missed && some_left)).map(|(p, _)| p).collect())
}

fn modify(fields: &Value, inner: Value) -> Value {
    let mut op = fields.clone();
    op["op"] = json!("modify");
    op["inner"] = inner;
    op
}

fn joined(s: &[Piece]) -> Value {
    let mut ops: Vec<Value> = s.iter().map(Piece::recipe).collect();
    if ops.len() == 1 {
        ops.remove(0)
    } else {
        json!({"op": "merge", "ops": ops})
    }
}

/// The body a line of points should follow.
fn surface_at(v: &[Val], i: usize) -> Option<Value> {
    match v.get(i) {
        Some(Val::Shape(o)) if !o.is_empty() => Some(joined(o)),
        _ => None,
    }
}

pub(super) fn call(name: &str, v: &[Val]) -> Option<Res<Val>> {
    NAMES.contains(&name).then(|| step(name, v))
}

fn step(name: &str, v: &[Val]) -> Res<Val> {
    let Some(Val::Shape(s)) = v.first() else {
        return Err(format!("{name} works on a shape; write shape |> {}", usage(name)));
    };
    // values after the shape
    let v = &v[1..];
    if s.is_empty() {
        return Ok(Val::Shape(s.clone()));
    }
    let most = |n: usize| {
        if v.len() > n {
            Err(format!("{name} got too many values. Use {}", usage(name)))
        } else {
            Ok(())
        }
    };
    let or = |i: usize, want: Dim, d: f64| {
        if i < v.len() {
            number(name, v, i, want)
        } else {
            Ok(d)
        }
    };
    let second = || match v.first() {
        Some(Val::Shape(o)) if !o.is_empty() => Ok(joined(o)),
        _ => Err(format!("{name} needs a second shape. Use {}", usage(name))),
    };
    let anywhere = Some(Bounds::EVERYWHERE);
    match name {
        "tile_uv" => {
            if !matches!(v.len(), 2 | 4) {
                return Err(format!("Use {}", usage(name)));
            }
            let count = [whole(name, v, 0)?, whole(name, v, 1)?];
            if count.contains(&0) {
                return Err("tile_uv needs a positive whole count for each direction".into());
            }
            let offset = [or(2, PLAIN, 0.0)?, or(3, PLAIN, 0.0)?];
            each(s, None, json!({"kind": "tile_uv", "count": count, "offset": offset}))
        }
        "ring" => {
            most(2)?;
            let (n, r) = (whole(name, v, 0)?, number(name, v, 1, LENGTH)?);
            if n == 0 || (n as usize).saturating_mul(s.len().max(1)) > MAX_PIECES {
                return Err(format!("ring: the count must be 1 to {MAX_PIECES}"));
            }
            let mut out = Vec::new();
            for i in 0..n {
                let (sin, cos) = (std::f64::consts::TAU * i as f64 / n as f64).sin_cos();
                let m = [cos, 0., sin, cos * r, 0., 1., 0., 0., -sin, 0., cos, -sin * r];
                out.extend(s.iter().map(|p| p.moved(&m)));
            }
            Ok(Val::Shape(out.into()))
        }
        "grid" => {
            most(6)?;
            let n = [whole(name, v, 0)?, whole(name, v, 1)?, whole(name, v, 2)?];
            let step = if v.len() > 4 {
                triple(name, v, 3, LENGTH)?
            } else {
                [number(name, v, 3, LENGTH)?; 3]
            };
            let total = n.iter().fold(s.len(), |a, &b| a.saturating_mul(b as usize));
            if total == 0 || total > MAX_PIECES {
                return Err(format!("grid: the counts must give 1 to {MAX_PIECES} solids"));
            }
            let mid = |k: u32, n: u32| k as f64 - (n as f64 - 1.0) / 2.0;
            let mut out = Vec::with_capacity(total);
            for i in 0..n[0] {
                for j in 0..n[1] {
                    for k in 0..n[2] {
                        let mut m = IDENTITY;
                        m[3] = mid(i, n[0]) * step[0];
                        m[7] = j as f64 * step[1];
                        m[11] = mid(k, n[2]) * step[2];
                        out.extend(s.iter().map(|p| p.moved(&m)));
                    }
                }
            }
            Ok(Val::Shape(out.into()))
        }
        "along" if matches!(v.get(1), Some(Val::Line(_))) => route::along(s, v),
        "along" => {
            let mut op = json!({"kind": "along"});
            match v.first() {
                Some(Val::Num(_, d)) if *d == PLAIN => op["count"] = json!(whole(name, v, 0)?),
                _ => op["spacing"] = json!(number(name, v, 0, LENGTH)?),
            }
            let on = surface_at(v, 1);
            op["points"] = json!(points(name, v, 1 + on.is_some() as usize)?);
            if let Some(on) = on {
                op["on"] = on;
            }
            each(s, anywhere, op)
        }
        "bend_along" if matches!(v.first(), Some(Val::Line(_))) => {
            most(1)?;
            let Some(Val::Line(line)) = v.first() else { unreachable!() };
            let mut op = json!({"kind": "bend_along", "points": line.points()});
            line.fields(&mut op);
            each(s, anywhere, op)
        }
        "bend_along" => {
            let on = surface_at(v, 0);
            let mut op = json!({"kind": "bend_along", "points": points(name, v, on.is_some() as usize)?});
            if let Some(on) = on {
                op["on"] = on;
            }
            each(s, anywhere, op)
        }
        "scatter" => {
            most(6)?;
            let on = second()?;
            let small = or(3, PLAIN, 1.0)?;
            let tilt = or(5, ANGLE, 0.0)?;
            let seed = if v.len() > 2 { whole(name, v, 2)? } else { 1 };
            each(
                s,
                anywhere,
                json!({"kind": "scatter", "on": on, "count": whole(name, v, 1)?, "seed": seed,
                    "scale": [small, or(4, PLAIN, small)?], "tilt": format!("{} deg", neat(tilt.to_degrees()))}),
            )
        }
        "decimate" => {
            most(1)?;
            let x = number(name, v, 0, PLAIN)?;
            let op = if x > 1.0 {
                json!({"kind": "decimate", "triangles": whole(name, v, 0)?})
            } else {
                json!({"kind": "decimate", "ratio": x})
            };
            each(s, None, op)
        }
        "remesh" => {
            most(1)?;
            each(s, None, json!({"kind": "remesh", "size": number(name, v, 0, LENGTH)?}))
        }
        "smooth" => {
            most(2)?;
            let times = if v.len() > 1 { whole(name, v, 1)? } else { 1 };
            let strength = number(name, v, 0, PLAIN)?;
            each(s, None, json!({"kind": "smooth", "strength": strength, "times": times}))
        }
        "displace" => {
            most(3)?;
            let seed = if v.len() > 2 { whole(name, v, 2)? } else { 1 };
            let amount = number(name, v, 0, LENGTH)?;
            let size = number(name, v, 1, LENGTH)?;
            each(
                s,
                anywhere,
                json!({"kind": "displace", "amount": amount, "size": size, "seed": seed}),
            )
        }
        "lattice" => {
            if v.len() < 9 || !(v.len() - 3).is_multiple_of(6) {
                return Err(format!("lattice needs a cage size and moves. Use {}", usage(name)));
            }
            let div = [whole(name, v, 0)?, whole(name, v, 1)?, whole(name, v, 2)?];
            let mut moves = Vec::new();
            for i in (3..v.len()).step_by(6) {
                let at = [whole(name, v, i)?, whole(name, v, i + 1)?, whole(name, v, i + 2)?];
                moves.push(json!({"at": at, "by": triple(name, v, i + 3, LENGTH)?}));
            }
            let mut op = json!({"kind": "lattice", "divisions": div, "moves": moves});
            // several solids share one cage
            if s.len() > 1 {
                let mut lo = [f64::INFINITY; 3];
                let mut hi = [f64::NEG_INFINITY; 3];
                for b in s.iter().map(Piece::bounds) {
                    for k in 0..3 {
                        lo[k] = lo[k].min(b.lo[k]);
                        hi[k] = hi[k].max(b.hi[k]);
                    }
                }
                if lo.iter().chain(&hi).all(|x| x.is_finite()) {
                    op["bounds"] = json!([lo, hi]);
                }
            }
            each(s, anywhere, op)
        }
        "shrinkwrap" => {
            most(2)?;
            let onto = second()?;
            let offset = or(1, LENGTH, 0.0)?;
            each(s, anywhere, json!({"kind": "shrinkwrap", "onto": onto, "offset": offset}))
        }
        "wrap_on" => {
            most(2)?;
            let onto = second()?;
            let from = match v.get(1) {
                Some(Val::Text(t)) if t.as_ref() as &str == "around" => [0.0; 3],
                Some(Val::Text(t)) => axis(name, t)?,
                _ => return Err(format!("wrap_on needs the side. Use {}", usage(name))),
            };
            each(s, anywhere, json!({"kind": "wrap_on", "onto": onto, "from": from}))
        }
        "slice" => {
            let (point, normal) = match v.first() {
                Some(Val::Text(t)) => {
                    most(2)?;
                    let n = axis(name, t)?;
                    let at = or(1, LENGTH, 0.0)?;
                    (n.map(|x| x.abs() * at), n)
                }
                _ => {
                    most(6)?;
                    (triple(name, v, 0, LENGTH)?, triple(name, v, 3, PLAIN)?)
                }
            };
            Ok(Val::Shape(sliced(s, &json!({"kind": "slice", "point": point, "normal": normal}))?.into()))
        }
        _ => {
            most(1)?;
            let t = number(name, v, 0, LENGTH)?;
            each(s, anywhere, json!({"kind": "wireframe", "thickness": t}))
        }
    }
}
