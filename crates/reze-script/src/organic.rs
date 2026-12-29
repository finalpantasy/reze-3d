//! Script words for grown shapes: blend and its parts, strokes, rock, tree, grass, fern.
//! Everything here ends up in one `{"op": "organic", "recipe": {..}}` command.

use serde_json::{json, Value};

use super::*;

/// One rounded shape or stroke inside a blend.
#[derive(Clone)]
pub struct Blob {
    data: Value,
    place: Mat,
}

pub const WORDS: &str = "ball, block, limb, fin, press, raise, pinch, crease_line and wrinkle";

/// The numbers of a call, with their kinds checked; `kinds` is as in `builtin`, a `*` repeats
/// the kinds after it.
fn numbers(name: &str, kinds: &str, v: &[Val], usage: &str) -> Res<Vec<f64>> {
    let (head, tail) = kinds.split_once('*').unwrap_or((kinds, ""));
    let mut out = Vec::with_capacity(v.len());
    let tail: Vec<char> = tail.chars().collect();
    let need = head.chars().filter(|c| c.is_uppercase()).count();
    let fits = if tail.is_empty() {
        (need..=head.len()).contains(&v.len())
    } else {
        v.len() >= head.len() + tail.len() && (v.len() - head.len()).is_multiple_of(tail.len())
    };
    if !fits {
        return Err(format!("{usage}, got {} values", v.len()));
    }
    for (i, x) in v.iter().enumerate() {
        let k = head.chars().nth(i).unwrap_or_else(|| tail[(i - head.len()) % tail.len()]);
        let want = if k.eq_ignore_ascii_case(&'L') { LENGTH } else { PLAIN };
        match x {
            Val::Num(x, d) if (*d == want || (*x == 0.0 && *d == PLAIN)) && x.is_finite() => out.push(*x),
            _ => {
                let got = match x {
                    Val::Num(_, d) => format!(", not {}", dim_name(*d)),
                    _ => String::new(),
                };
                return Err(format!("{name}: value {} should be {}{got} ({usage})", i + 1, dim_name(want)));
            }
        }
    }
    Ok(out)
}

fn one(data: Value) -> Res<Val> {
    Ok(Val::Blob(vec![Blob { data, place: IDENTITY }].into()))
}

fn points(n: &[f64], step: usize) -> Vec<Vec<f64>> {
    n.chunks(step).map(|c| c.iter().map(|x| neat(*x)).collect()).collect()
}

fn invert(m: &Mat) -> Option<Mat> {
    let c = |a: usize, b: usize, c: usize, d: usize| m[a] * m[d] - m[b] * m[c];
    let k = [
        c(5, 6, 9, 10), -c(1, 2, 9, 10), c(1, 2, 5, 6),
        -c(4, 6, 8, 10), c(0, 2, 8, 10), -c(0, 2, 4, 6),
        c(4, 5, 8, 9), -c(0, 1, 8, 9), c(0, 1, 4, 5),
    ];
    let det = m[0] * k[0] + m[1] * k[3] + m[2] * k[6];
    if det.abs() < 1e-18 {
        return None;
    }
    let mut r = [0.0; 12];
    for i in 0..3 {
        for j in 0..3 {
            r[i * 4 + j] = k[i * 3 + j] / det;
        }
        r[i * 4 + 3] = -(0..3).map(|j| k[i * 3 + j] / det * m[j * 4 + 3]).sum::<f64>();
    }
    Some(r)
}

fn organic(recipe: Value) -> Piece {
    let b = Bounds::EVERYWHERE;
    Piece::new(json!({"op": "organic", "recipe": recipe}), b.lo, b.hi)
}

fn stroke(name: &str, v: &[Val]) -> Res<Value> {
    let (how, usage) = match name {
        "press" => ("press", "press needs (depth, width, then x, y, z for each point on the skin)"),
        "raise" => ("raise", "raise needs (height, width, then x, y, z for each point on the skin)"),
        "pinch" => ("pinch", "pinch needs (height, width, then x, y, z for each point on the skin)"),
        "crease_line" => ("crease", "crease_line needs (depth, width, then x, y, z for each point on the skin)"),
        _ => ("wrinkle", "wrinkle needs (depth, width, folds, then x, y, z for each point on the skin)"),
    };
    let folds = name == "wrinkle";
    let n = numbers(name, if folds { "LLN*LLL" } else { "LL*LLL" }, v, usage)?;
    if n[0] < 0.0 || n[1] <= 0.0 {
        return Err(format!("{name}: the first value can't be negative and the width must be more than zero"));
    }
    let (count, at) = if folds { (n[2].round().clamp(1.0, 40.0), 3) } else { (1.0, 2) };
    Ok(json!({"shape": "stroke", "how": how, "amount": neat(n[0]), "width": neat(n[1]), "count": count, "points": points(&n[at..], 3)}))
}

fn text<'a>(name: &str, v: Option<&'a Val>, what: &str) -> Res<&'a str> {
    match v {
        Some(Val::Text(s)) => Ok(s),
        _ => Err(format!("{name} needs {what}")),
    }
}

impl Run {
    /// Handles the words of this file; None passes the call on.
    pub(super) fn organic(&mut self, name: &str, v: &[Val]) -> Option<Res<Val>> {
        let own = matches!(
            name,
            "all of" | "blend" | "ball" | "block" | "limb" | "fin" | "press" | "raise" | "pinch"
                | "crease_line" | "wrinkle" | "sharp" | "melt" | "carve" | "tint" | "dye" | "flatten"
                | "rock" | "tree" | "grass" | "fern"
        );
        if own {
            return Some(self.grown(name, v));
        }
        let Some(Val::Blob(b)) = v.first() else { return None };
        Some(turned(name, b, &v[1..]))
    }

    fn grown(&mut self, name: &str, v: &[Val]) -> Res<Val> {
        // a stroke after |> goes into the finished body
        if let (Some(Val::Shape(s)), "press" | "raise" | "pinch" | "crease_line" | "wrinkle") = (v.first(), name) {
            let mut line = stroke(name, &v[1..])?;
            let [p] = &s[..] else {
                return Err(format!("{name} works on one blend at a time; put it inside the blend {{ }} instead"));
            };
            if p.core["recipe"]["kind"] != "blend" {
                return Err(format!("{name} works on a blend or rock; use it right after blend, before cuts, bends and textures"));
            }
            let back = invert(&p.place).ok_or(format!("{name}: this body is squashed flat"))?;
            line["place"] = json!(back);
            let mut p = p.clone();
            let mut core = (*p.core).clone();
            if let Some(items) = core["recipe"]["items"].as_array_mut() {
                items.push(line);
            }
            p.core = core.into();
            return Ok(Val::Shape(vec![p].into()));
        }
        let changed = |f: &dyn Fn(&mut Blob)| match v.first() {
            Some(Val::Blob(b)) => {
                let mut b = b.to_vec();
                b.iter_mut().for_each(f);
                Ok(Val::Blob(b.into()))
            }
            _ => Err(format!("{name} works on ball, limb, fin and block inside a blend")),
        };
        let rest = v.get(1..).unwrap_or_default();
        match name {
            "all of" => {
                let mut all = Vec::new();
                for x in v {
                    match x {
                        Val::Blob(b) => all.extend(b.iter().cloned()),
                        Val::Shape(s) if s.is_empty() => {}
                        _ => return Err(format!("a blend holds {WORDS}; join other shapes with + after the blend")),
                    }
                }
                Ok(Val::Blob(all.into()))
            }
            "ball" => {
                let n = numbers(name, "Lll", v, "ball needs (radius) or (x radius, y radius, z radius)")?;
                if n.iter().any(|x| *x <= 0.0) || n.len() == 2 {
                    return Err("ball needs (radius) or (x radius, y radius, z radius), all more than zero".into());
                }
                let r = if n.len() == 3 { [n[0], n[1], n[2]] } else { [n[0]; 3] };
                one(json!({"shape": "ball", "r": r.map(neat)}))
            }
            "block" => {
                let n = numbers(name, "LLLl", v, "block needs (width, height, depth, corner radius)")?;
                let size = [n[0], n[1], n[2]].map(neat);
                one(json!({"shape": "block", "size": size, "round": neat(n.get(3).copied().unwrap_or(0.0))}))
            }
            "limb" => {
                let n = numbers(name, "*LLLL", v, "limb needs x, y, z, radius for each point")?;
                one(json!({"shape": "limb", "points": points(&n, 4)}))
            }
            "fin" => {
                let n = numbers(name, "LL*LLL", v, "fin needs (thickness, corner radius, then x, y, z for each of 3 or more points)")?;
                one(json!({"shape": "fin", "thick": neat(n[0]), "round": neat(n[1]), "points": points(&n[2..], 3)}))
            }
            "press" | "raise" | "pinch" | "crease_line" | "wrinkle" => one(stroke(name, v)?),
            "sharp" => {
                numbers(name, "", rest, "sharp takes no values")?;
                changed(&|b| b.data["radius"] = json!(0.0))
            }
            "melt" => {
                let n = numbers(name, "L", rest, "melt needs (radius)")?;
                changed(&|b| b.data["radius"] = json!(neat(n[0])))
            }
            "carve" => {
                let n = numbers(name, "l", rest, "carve needs (edge radius) or nothing")?;
                changed(&|b| {
                    b.data["mode"] = json!("carve");
                    b.data["radius"] = json!(neat(n.first().copied().unwrap_or(0.0)));
                })
            }
            "tint" => {
                let c = color(text(name, rest.first(), "a color such as \"#ff8800\"")?, true)?;
                changed(&|b| b.data["tint"] = json!(c))
            }
            "dye" => {
                let c = color(text(name, rest.first(), "a color, then how wide the edge fades: dye(\"#2b2018\", 3mm)")?, true)?;
                let n = numbers(name, "l", rest.get(1..).unwrap_or_default(), "dye needs (color, fade width?)")?;
                changed(&|b| {
                    b.data["tint"] = json!(c);
                    b.data["mode"] = json!("dye");
                    b.data["radius"] = json!(neat(n.first().copied().unwrap_or(0.004)));
                })
            }
            "flatten" => {
                let axis = match text(name, rest.first(), "(\"x\", \"y\" or \"z\", then a share such as 0.4)")? {
                    "x" => 0,
                    "y" => 1,
                    "z" => 2,
                    _ => return Err("flatten needs \"x\", \"y\" or \"z\"".into()),
                };
                let n = numbers(name, "N", rest.get(1..).unwrap_or_default(), "flatten needs (axis, share)")?;
                if n[0] <= 0.0 {
                    return Err("flatten: the share must be more than zero".into());
                }
                changed(&|b| {
                    let list = b.data["points"].as_array().cloned().unwrap_or_default();
                    let mid = list.iter().filter_map(|p| p[axis].as_f64()).sum::<f64>() / list.len().max(1) as f64;
                    let mut m = IDENTITY;
                    m[axis * 5] = n[0];
                    m[axis * 4 + 3] = mid * (1.0 - n[0]);
                    b.place = times(&b.place, &m);
                })
            }
            "blend" => {
                let (blobs, n) = match v.split_last() {
                    Some((Val::Blob(b), rest)) => (b, rest),
                    _ => return Err(format!("blend looks like: blend(3cm) {{ ball(10cm) limb(0m,0m,0m,3cm, 0m,20cm,0m,2cm) }} and holds {WORDS}")),
                };
                let n = numbers(name, "Lll", n, "blend needs (radius, triangle size, flat triangle size), the last two are optional")?;
                if n.iter().any(|x| *x < 0.0) {
                    return Err("blend: the radius and triangle sizes can't be negative".into());
                }
                let items: Vec<Value> = blobs
                    .iter()
                    .map(|b| {
                        let mut d = b.data.clone();
                        if b.place != IDENTITY {
                            d["place"] = json!(b.place);
                        }
                        d
                    })
                    .collect();
                let mut r = json!({"kind": "blend", "radius": neat(n[0]), "items": items});
                for (i, key) in [(1, "size"), (2, "flat")] {
                    if let Some(x) = n.get(i) {
                        r[key] = json!(neat(*x));
                    }
                }
                Ok(Val::Shape(vec![organic(r)].into()))
            }
            "rock" => {
                let n = numbers(name, "Lnnl", v, "rock needs (size, seed, roughness, triangle size), the last three are optional")?;
                let (size, seed) = (n[0], n.get(1).copied().unwrap_or(1.0));
                if size <= 0.0 || n.iter().any(|x| *x < 0.0) {
                    return Err("rock: the size must be more than zero and nothing may be negative".into());
                }
                let s = |k: f64| ((seed * 12.9898 + k * 78.233).sin() * 43758.5453).rem_euclid(1.0);
                // longer than wide, lower than long, a little sunk into the ground
                let whole = [size, size * (0.55 + 0.25 * s(1.0)), size * (0.7 + 0.25 * s(2.0))].map(neat);
                let mut place = IDENTITY;
                place[7] = neat(whole[1] * 0.33);
                let fine = n.get(3).copied().filter(|x| *x > 0.0).unwrap_or(size / 36.0);
                let rock = json!({"shape": "rock", "size": whole, "seed": seed as u64, "rough": neat(n.get(2).copied().unwrap_or(1.0)), "place": place});
                Ok(Val::Shape(vec![organic(json!({"kind": "blend", "radius": 0.0, "size": neat(fine), "flat": neat(fine * 2.5), "items": [rock]}))].into()))
            }
            "tree" => {
                let kind = text(name, v.first(), "(kind, height, seed, triangles): kind is \"broadleaf\", \"conifer\", \"palm\", \"bush\" or \"dead\"")?;
                let (bark, leaf) = match kind {
                    "broadleaf" => ("#5a4632", "#4f7a2c"),
                    "conifer" => ("#54402f", "#2f5a34"),
                    "palm" => ("#7d6a4e", "#5b8a35"),
                    "bush" => ("#5d4a35", "#557f33"),
                    "dead" => ("#8a7f70", "#8a7f70"),
                    k => return Err(format!("tree: I don't have \"{k}\" (try broadleaf, conifer, palm, bush, dead)")),
                };
                let numeric = rest.iter().take_while(|x| matches!(x, Val::Num(..))).count();
                let n = numbers(name, "Lnn", &rest[..numeric], "tree needs (kind, height, seed, triangles, \"#bark\", \"#leaf\"), the last four are optional")?;
                let colors = &rest[numeric..];
                let triangles = n.get(2).copied().unwrap_or(0.0);
                if n[0] <= 0.0 || n.iter().any(|x| *x < 0.0) || (triangles > 0.0 && triangles < 200.0) || triangles > 2e6 {
                    return Err("tree: the height must be more than zero, and triangles between 200 and 2000000".into());
                }
                let mut r = json!({"kind": "tree", "tree": kind, "height": neat(n[0]), "seed": n.get(1).copied().unwrap_or(1.0) as u64, "triangles": triangles as u32, "part": "wood"});
                let mut wood = organic(r.clone());
                let hex = |i: usize, d: &'static str| match colors.get(i) {
                    Some(x) => text(name, Some(x), "colors such as \"#5a4632\" last").map(str::to_string),
                    None => Ok(d.to_string()),
                };
                wood.material = Some(self.look(plain_look("paint", &hex(0, bark)?, &[0.9])?));
                let mut all = vec![wood];
                if kind != "dead" {
                    r["part"] = json!("leaves");
                    let mut leaves = organic(r);
                    leaves.thin = true;
                    leaves.material = Some(self.look(plain_look("paint", &hex(1, leaf)?, &[0.65])?));
                    all.push(leaves);
                }
                Ok(Val::Shape(all.into()))
            }
            _ => {
                let grass = name == "grass";
                let numeric = v.iter().take_while(|x| matches!(x, Val::Num(..))).count();
                let (kinds, usage) = if grass {
                    ("LLLnn", "grass needs (width, depth, blade height, seed, blades, \"#color\"), the last three are optional")
                } else {
                    ("Lnn", "fern needs (size, seed, fronds, \"#color\"), the last three are optional")
                };
                let n = numbers(name, kinds, &v[..numeric], usage)?;
                if n.iter().any(|x| *x < 0.0) || n[0] <= 0.0 {
                    return Err(format!("{name}: sizes must be more than zero"));
                }
                let get = |i: usize, d: f64| n.get(i).copied().unwrap_or(d);
                let r = if grass {
                    let blades = get(4, (n[0] * n[1] * 900.0).clamp(20.0, 20_000.0)).min(500_000.0);
                    json!({"kind": "grass", "width": neat(n[0]), "depth": neat(n[1]), "height": neat(n[2]), "seed": get(3, 1.0) as u64, "blades": blades as u32})
                } else {
                    json!({"kind": "fern", "size": neat(n[0]), "seed": get(1, 1.0) as u64, "fronds": get(2, 11.0).clamp(1.0, 200.0) as u32})
                };
                let hex = match v.get(numeric) {
                    Some(x) => text(name, Some(x), "a color such as \"#5b8a35\" last")?,
                    None if grass => "#6d9a3a",
                    None => "#4c7d33",
                };
                let mut p = organic(r);
                p.thin = true;
                p.material = Some(self.look(plain_look("paint", hex, &[0.65])?));
                Ok(Val::Shape(vec![p].into()))
            }
        }
    }
}

/// move, rotate, scale and mirror for shapes that are still inside a blend.
fn turned(name: &str, b: &[Blob], v: &[Val]) -> Res<Val> {
    let mut m = IDENTITY;
    match name {
        "move" => {
            let n = numbers(name, "LLL", v, "move needs (x, y, z)")?;
            (m[3], m[7], m[11]) = (n[0], n[1], n[2]);
        }
        "scale" => {
            let n = numbers(name, "Nnn", v, "scale needs (size) or (x, y, z)")?;
            for i in 0..3 {
                m[i * 5] = n.get(i).copied().unwrap_or(n[0]);
                if m[i * 5].abs() < 1e-9 {
                    return Err("scale: a size can't be zero".into());
                }
            }
        }
        "rotate_x" | "rotate_y" | "rotate_z" => {
            let [Val::Num(a, ANGLE)] = v else {
                return Err(format!("{name} needs one angle, such as 30deg"));
            };
            let (s, c) = a.sin_cos();
            let (i, j) = match name {
                "rotate_x" => (1, 2),
                "rotate_y" => (2, 0),
                _ => (0, 1),
            };
            (m[i * 5], m[j * 5]) = (c, c);
            (m[i * 4 + j], m[j * 4 + i]) = (-s, s);
        }
        "mirror" => {
            match text(name, v.first(), "\"x\", \"y\" or \"z\"")? {
                "x" => m[0] = -1.0,
                "y" => m[5] = -1.0,
                "z" => m[10] = -1.0,
                _ => return Err("mirror needs \"x\", \"y\" or \"z\"".into()),
            }
            let flipped = b.iter().map(|b| Blob { place: times(&m, &b.place), ..b.clone() });
            return Ok(Val::Blob(b.iter().cloned().chain(flipped).collect::<Vec<_>>().into()));
        }
        _ => return Err(format!("{name} works on finished shapes; close the blend {{ }} first (a plain ball outside a blend is sphere(r); color inside a blend is tint)")),
    }
    Ok(Val::Blob(b.iter().map(|b| Blob { place: times(&m, &b.place), ..b.clone() }).collect::<Vec<_>>().into()))
}
