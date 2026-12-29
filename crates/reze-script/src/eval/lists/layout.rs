use super::{Res, Val, LENGTH, MAX_PIECES, PLAIN};
use reze_expr::layout::{external_tangent, split, Sketch};

pub(super) fn call(name: &str, v: &[Val]) -> Option<Res<Val>> {
    Some(match name {
        "tangent_points" => tangent(v),
        "repeat" => match v {
            [target, gap] => pattern(target, gap),
            _ => Err("repeat needs a target width and a gap".into()),
        },
        "split" => bays(v),
        "sketch" => sketch(v),
        _ => return None,
    })
}

fn length(value: &Val) -> Res<f64> {
    match value {
        Val::Num(x, LENGTH) if x.is_finite() => Ok(*x),
        Val::Num(0., PLAIN) => Ok(0.),
        _ => Err("layout dimensions need lengths such as 20cm".into()),
    }
}

fn pair(x: f64, y: f64) -> Val {
    Val::List(vec![Val::Num(x, LENGTH), Val::Num(y, LENGTH)].into())
}

fn tangent(v: &[Val]) -> Res<Val> {
    let [ax, ay, ar, bx, by, br, Val::Num(side, PLAIN)] = v else {
        return Err("use tangent_points([ax,ay],ar,[bx,by],br,side), with side 1 or -1".into());
    };
    let [x, y, u, w] = external_tangent(
        [length(ax)?, length(ay)?, length(ar)?],
        [length(bx)?, length(by)?, length(br)?],
        *side,
    )
    .map_err(|e| e.message)?;
    Ok(Val::List(vec![pair(x, y), pair(u, w)].into()))
}

fn pattern(target: &Val, gap: &Val) -> Res<Val> {
    let (target, gap) = (length(target)?, length(gap)?);
    if target <= 0. || gap < 0. {
        return Err("repeat needs a positive target width and nonnegative gap".into());
    }
    Ok(pair(target, gap))
}

fn bays(v: &[Val]) -> Res<Val> {
    let usage = "use split(length, start, repeat(target, gap), end)";
    let [span, start, Val::List(pattern), end] = v else {
        return Err(usage.into());
    };
    let [target, gap] = pattern.as_slice() else {
        return Err(usage.into());
    };
    let row = split(
        length(span)?,
        length(start)?,
        length(target)?,
        length(gap)?,
        length(end)?,
    )
    .map_err(|e| e.message)?;
    if row.count > MAX_PIECES as u64 {
        return Err(format!("split exceeds {MAX_PIECES} bays"));
    }
    Ok(Val::List(
        (0..row.count)
            .map(|i| pair(row.center(i), row.width))
            .collect::<Vec<_>>()
            .into(),
    ))
}

fn sketch(v: &[Val]) -> Res<Val> {
    let [Val::Text(point), relations @ ..] = v else {
        return Err("sketch needs a quoted point name and named relation lists".into());
    };
    let mut sketch = Sketch::default();
    for item in relations {
        let Val::List(fields) = item else {
            return Err("each sketch relation must be a list".into());
        };
        let [Val::Text(label), Val::Text(op), Val::Text(a), args @ ..] = fields.as_slice() else {
            return Err(
                "start a relation with its label, operation and first point in quotes".into(),
            );
        };
        let (b, values) = match args {
            [Val::Text(b), values @ ..] => (Some(b.as_str()), values),
            _ => (None, args),
        };
        let dims = values.iter().map(length).collect::<Res<Vec<_>>>()?;
        sketch.add(label, op, a, b, &dims).map_err(|e| e.message)?;
    }
    match sketch.solve(point).map_err(|e| e.message)? {
        [Some(x), Some(y)] => Ok(pair(x, y)),
        _ => Err(format!(
            "underconstrained sketch: fix both coordinates of '{point}' through relations"
        )),
    }
}
