//! Local edits: rules that choose faces, edges and points, and steps that change what is chosen.
//! All steps on one shape collect in one `edit` op, so the choice carries from step to step.

use super::*;

/// Look numbers fit in 6 bits and marks in 10, side by side on every face.
const MAX_LOOKS: usize = 63;
const MAX_MARKS: usize = 10;

type Tags = Rc<Vec<(u16, usize)>>;

/// What a script's edits share: looks and marks by number.
#[derive(Default)]
pub(super) struct Names {
    looks: Vec<usize>,
    marks: Vec<String>,
    /// `unseen()` was said, so the tenth mark is taken.
    unseen: bool,
}

fn usage(name: &str) -> Option<&'static str> {
    Some(match name {
        // rules
        "facing" => "facing(\"+y\", 30deg) or facing(x,y,z, 30deg)",
        "in_box" => "in_box(x0,y0,z0, x1,y1,z1)",
        "in_ball" => "in_ball(x,y,z, radius)",
        "within" => "within(shape)",
        "sharp" => "sharp(smallest angle, largest angle)",
        "ridge" => "ridge()",
        "groove" => "groove()",
        "open" => "open()",
        "all" => "all()",
        "picked" => "picked()",
        "made" => "made()",
        "longer" => "longer(length)",
        "shorter" => "shorter(length)",
        "bigger" => "bigger(area), as in bigger(20cm*20cm)",
        "marked" => "marked(\"name\")",
        "painted" => "painted(\"#rrggbb\") or painted(\"brick\")",
        "most" => "most(\"+x\", rule)",
        "highest" => "highest(rule)",
        "lowest" => "lowest(rule)",
        "largest" => "largest(rule, how many)",
        "flat" => "flat(rule, angle)",
        "connected" => "connected(rule)",
        "border" => "border(rule)",
        "between" => "between(rule, rule)",
        "loop" => "loop(rule)",
        "grow" => "grow(rule, times)",
        "shrink" => "shrink(rule, times)",
        "not" => "not rule",
        // steps
        "faces" => "faces(rule), faces(\"+y\", angle) or faces(x0,y0,z0, x1,y1,z1)",
        "edges" => "edges(rule)",
        "points" => "points(rule)",
        "mark" => "mark(\"name\")",
        "unseen" => "faces(\"-z\") |> unseen()",
        "push" => "push(distance)",
        "inset" => "inset(width)",
        "inset_each" => "inset_each(width)",
        "extrude" => "extrude(distance), extrude(distance, end size) or extrude(distance, taper angle)",
        "extrude_each" => "extrude_each(distance, end size or taper angle)",
        "extrude_to" => "extrude_to(x,y,z, end size or taper angle)",
        "bevel_edges" => "bevel_edges(width, steps)",
        "bridge" => "bridge()",
        "knife" => "knife(\"+y\", height) or knife(px,py,pz, nx,ny,nz)",
        "stamp" => "stamp(x,y,z, x,y,z, x,y,z, ...)",
        "stamp_rect" => "stamp_rect(x,y,z, width, height, corner radius)",
        "stamp_grid" => "stamp_grid(columns, rows, x,y,z, width, height, step across, step up, corner radius)",
        "stamp_circle" => "stamp_circle(x,y,z, radius, sides)",
        "loop_cut" => "loop_cut(how many), loop_cut(share 0..1) or loop_cut(distance)",
        "divide" => "divide(size)",
        "dissolve" => "dissolve()",
        "delete" => "delete()",
        "only" => "only() or only(thickness)",
        "fill" => "fill()",
        "move_sel" => "move_sel(x,y,z, soft reach)",
        "scale_sel" => "scale_sel(s, soft reach) or scale_sel(x,y,z, soft reach)",
        "turn_sel" => "turn_sel(\"y\", angle, soft reach)",
        "flatten" => "flatten(), flatten(\"+y\") or flatten(\"+y\", height)",
        "paint_sel" => "paint_sel(\"#rrggbb\", rough, metal)",
        "lacquer_sel" => "lacquer_sel(\"#rrggbb\", rough)",
        "glow_sel" => "glow_sel(\"#rrggbb\", strength)",
        "glass_sel" => "glass_sel(\"#rrggbb\", see-through, rough)",
        "texture_sel" => "texture_sel(kind, repeat length, \"#color1\", \"#color2\")",
        "weld" => "weld(distance)",
        "close_holes" => "close_holes() or close_holes(longest way around)",
        "remove_inner" => "remove_inner()",
        "fix_facing" => "fix_facing()",
        "drop_slivers" => "drop_slivers()",
        "every" => "every(rule, n)",
        "some_of" => "some_of(rule, share 0..1, seed)",
        "sided" => "sided(number of sides)",
        "edge_ring" => "edge_ring(rule)",
        "edge_path" => "edge_path(rule, rule)",
        "knife_path" => "knife_path(x,y,z, x,y,z, ...)",
        "crease_edges" => "crease_edges(sharpness 0..1)",
        "subdivide" => "subdivide(times)",
        "symmetrize" => "symmetrize(\"+x\", where the middle is)",
        "spin_sel" => "spin_sel(x,y,z, \"y\", angle, steps, rise)",
        "extrude_along" => "extrude_along(x,y,z, x,y,z, ..., end size)",
        "round_sel" => "round_sel() or round_sel(radius)",
        "poke" => "poke(height)",
        "collapse" => "collapse()",
        "smooth_sel" => "smooth_sel(strength 0..1, times)",
        "repair" => "repair(weld distance)",
        _ => return None,
    })
}

/// The values after the first `|>`, checked one by one.
struct Args<'a> {
    name: &'a str,
    v: &'a [Val],
}

impl Args<'_> {
    fn wrong<T>(&self, why: impl std::fmt::Display) -> Res<T> {
        Err(format!("{}: {why}. Use {}", self.name, usage(self.name).unwrap_or(self.name)))
    }
    fn num(&self, i: usize, want: Dim) -> Res<f64> {
        match self.v.get(i) {
            Some(Val::Num(x, d)) if *d == want || (*x == 0.0 && *d == PLAIN) => Ok(neat(*x)),
            Some(Val::Num(_, d)) => {
                self.wrong(format!("value {} should be {}, not {}", i + 1, dim_name(want), dim_name(*d)))
            }
            Some(_) => self.wrong(format!("value {} should be {}", i + 1, dim_name(want))),
            None => self.wrong(format!("value {} is missing, {}", i + 1, dim_name(want))),
        }
    }
    fn or(&self, i: usize, want: Dim, d: f64) -> Res<f64> {
        if i < self.v.len() { self.num(i, want) } else { Ok(d) }
    }
    fn whole(&self, i: usize, d: f64) -> Res<u32> {
        let n = self.or(i, PLAIN, d)?;
        if (1.0..=1e6).contains(&n) && n.fract() == 0.0 {
            Ok(n as u32)
        } else {
            self.wrong(format!("value {} should be a whole number, 1 or more", i + 1))
        }
    }
    fn point(&self, i: usize, want: Dim) -> Res<[f64; 3]> {
        Ok([self.num(i, want)?, self.num(i + 1, want)?, self.num(i + 2, want)?])
    }
    fn text(&self, i: usize) -> Res<&str> {
        match self.v.get(i) {
            Some(Val::Text(t)) => Ok(t),
            _ => self.wrong(format!("value {} should be text in quotes", i + 1)),
        }
    }
    fn most(&self, n: usize) -> Res<()> {
        if self.v.len() > n { self.wrong(format!("too many values ({} given)", self.v.len())) } else { Ok(()) }
    }
    fn degrees(&self, i: usize, d: f64) -> Res<f64> {
        Ok(neat(self.or(i, ANGLE, d.to_radians())?.to_degrees()))
    }
    fn axis(&self, t: &str) -> Res<[f64; 3]> {
        if let Some(d) = super::place::side(t) {
            return Ok(d.to_array());
        }
        let (s, a) = match t.as_bytes() {
            [b'+', a] => (1.0, a),
            [b'-', a] => (-1.0, a),
            [a] => (1.0, a),
            _ => (0.0, &b' '),
        };
        match a {
            b'x' => Ok([s, 0.0, 0.0]),
            b'y' => Ok([0.0, s, 0.0]),
            b'z' => Ok([0.0, 0.0, s]),
            _ => self.wrong(format!("\"{t}\" is not a direction; write \"up\", \"front\", \"left\" and so on, or \"+x\", \"-x\", \"+y\", \"-y\", \"+z\" or \"-z\"")),
        }
    }
    /// A rule; a direction in quotes stands for facing(..), nothing for all().
    fn rule(&self, i: usize) -> Res<Value> {
        match self.v.get(i) {
            Some(Val::Pick(p)) => Ok((**p).clone()),
            Some(Val::Text(t)) => Ok(json!({"facing": {"dir": self.axis(t)?, "angle": 30.0}})),
            None => Ok(json!("all")),
            _ => self.wrong(format!("value {} should be a rule such as facing(\"+y\"), sharp() or marked(\"name\")", i + 1)),
        }
    }
    /// A plain number is the size of the far end, an angle leans the walls inward.
    fn taper(&self, i: usize) -> Res<Value> {
        match self.v.get(i) {
            None => Ok(Value::Null),
            Some(Val::Num(x, ANGLE)) => Ok(json!({"draft": neat(x.to_degrees())})),
            _ => Ok(json!({"scale": self.num(i, PLAIN)?})),
        }
    }
}

fn rule(v: Value) -> Res<Val> {
    Ok(Val::Pick(v.into()))
}

/// `and` and `or` between rules or yes/no values.
pub(super) fn logic(op: &str, a: Val, b: Val) -> Res<Val> {
    if let (Val::Bool(a), Val::Bool(b)) = (&a, &b) {
        return Ok(Val::Bool(if op == "and" { *a && *b } else { *a || *b }));
    }
    let v = [a, b];
    let args = Args { name: "facing", v: &v };
    if v.iter().any(|x| !matches!(x, Val::Pick(_) | Val::Text(_))) {
        return Err(format!("'{op}' joins two rules, as in facing(\"+y\") {op} sharp()"));
    }
    rule(json!({op: [args.rule(0)?, args.rule(1)?]}))
}

impl Run {
    pub(super) fn look_number(&mut self, look: usize) -> Res<u16> {
        let n = &mut self.names.looks;
        let at = n.iter().position(|l| *l == look).unwrap_or_else(|| {
            n.push(look);
            n.len() - 1
        });
        if at >= MAX_LOOKS {
            return Err(format!("shapes with chosen faces can use {MAX_LOOKS} looks in one script"));
        }
        Ok(at as u16 + 1)
    }

    /// One piece that carries the whole shape, ready to take steps.
    fn editable(&mut self, s: &[Piece]) -> Res<Piece> {
        // Local edits rebuild the static fallback mesh, which has no skin or clips.
        if s.iter().any(|p| p.imported_rig.is_some()) {
            return Err("local mesh edits would discard the imported rig or animation. For a static model, use still() before the edit or import(..., rig: false)".into());
        }
        if let [p] = s {
            if p.tags.is_some() && p.place == IDENTITY && p.core["op"] == "edit" {
                return Ok(p.clone());
            }
        }
        if s.iter().any(|p| p.anim.is_some()) {
            return Err("faces can't be edited once a shape moves; edit it first, then drop, drape or swing it".into());
        }
        // one piece can ride on one joint only
        let same = |p: &Piece| match (&p.rig, &s[0].rig) {
            (Some(a), Some(b)) => a.same(b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if !s.iter().all(same) {
            return Err("faces can't be edited across the joints of a file; edit one part, edit inside that file, or drop the joints with still()".into());
        }
        let mut of = Vec::with_capacity(s.len());
        let mut tags: Vec<(u16, usize)> = Vec::new();
        for p in s {
            let mut src = json!({"shape": p.recipe()});
            match (&p.tags, p.material) {
                (Some(t), _) => {
                    for x in t.iter() {
                        if !tags.contains(x) {
                            tags.push(*x);
                        }
                    }
                }
                (None, Some(m)) => {
                    let k = self.look_number(m)?;
                    src["paint"] = json!(k);
                    if !tags.contains(&(k, m)) {
                        tags.push((k, m));
                    }
                }
                (None, None) => src["paint"] = json!(0),
            }
            of.push(src);
        }
        Ok(Piece {
            core: json!({"op": "edit", "of": of, "steps": []}).into(),
            place: IDENTITY,
            size: Bounds::EVERYWHERE,
            material: s[0].material,
            tags: Some(tags.into()),
            names: Rc::new(s[0].names.iter().filter(|n| s.iter().all(|p| p.names.contains(n))).cloned().collect()),
            extra: None,
            rig: s[0].rig.clone(),
            imported_rig: None,
            frames: s.iter().map(|p| &p.frames).max_by_key(|f| f.len()).expect("has parts").clone(),
            anim: None,
            open: s.iter().any(|p| p.open),
            thin: s.iter().any(|p| p.thin),
            finish: s[0].finish.clone(),
        })
    }

    /// The edit rule or step called `name`, or None if there is none.
    pub(super) fn edit_step(&mut self, name: &str, v: &[Val], named: &[(&str, Val)], line: usize) -> Option<Res<Val>> {
        // sharp and flatten also shape the parts of a blend
        if matches!(v.first(), Some(Val::Blob(_))) {
            return None;
        }
        let how = usage(name)?;
        // facing(point) asks which way a surface looks
        if name == "facing" && (matches!(v, [Val::Spot(..)]) || named.iter().any(|n| n.0 == "point")) {
            return None;
        }
        if let Some(n) = named.first() {
            return Some(Err(format!("{name} takes its values in order, without '{}:'. Use {how}", n.0)));
        }
        // a point counts as its three numbers
        let v: Vec<Val> = v
            .iter()
            .flat_map(|x| match x {
                Val::Spot(p, d, _) => p.map(|n| Val::Num(n, *d)).to_vec(),
                x => vec![x.clone()],
            })
            .collect();
        let v = &v[..];
        Some(match v.first() {
            Some(Val::Shape(s)) if name != "within" => {
                // lights, cameras and mounting points have no faces and stay as they are
                let (extra, solid): (Vec<Piece>, Vec<Piece>) = s.iter().cloned().partition(|p| p.extra.is_some());
                self.step(name, &solid, &v[1..], line).map(|r| match r {
                    Val::Shape(s) if !extra.is_empty() => Val::Shape(s.iter().cloned().chain(extra).collect::<Vec<_>>().into()),
                    r => r,
                })
            }
            _ => self.rule(name, v),
        })
    }

    fn rule(&mut self, name: &str, v: &[Val]) -> Res<Val> {
        let a = Args { name, v };
        let of = || a.rule(0);
        match name {
            "facing" => match v.first() {
                Some(Val::Text(t)) => {
                    a.most(2)?;
                    rule(json!({"facing": {"dir": a.axis(t)?, "angle": a.degrees(1, 30.0)?}}))
                }
                _ => {
                    a.most(4)?;
                    rule(json!({"facing": {"dir": a.point(0, PLAIN)?, "angle": a.degrees(3, 30.0)?}}))
                }
            },
            "in_box" => {
                a.most(6)?;
                rule(json!({"in_box": {"min": a.point(0, LENGTH)?, "max": a.point(3, LENGTH)?}}))
            }
            "in_ball" => {
                a.most(4)?;
                rule(json!({"in_ball": {"at": a.point(0, LENGTH)?, "r": a.num(3, LENGTH)?}}))
            }
            "within" => match v {
                [Val::Shape(s)] if !s.is_empty() => {
                    let mut ops: Vec<Value> = s.iter().map(Piece::recipe).collect();
                    let one = if ops.len() == 1 { ops.remove(0) } else { json!({"op": "merge", "ops": ops}) };
                    rule(json!({"within": one}))
                }
                _ => a.wrong("it needs one shape"),
            },
            "sharp" => {
                a.most(2)?;
                rule(json!({"sharp": {"min": a.degrees(0, 30.0)?, "max": a.degrees(1, 180.0)?}}))
            }
            "ridge" | "groove" | "open" | "all" | "picked" | "made" => {
                a.most(0)?;
                rule(json!(name))
            }
            "longer" => {
                a.most(1)?;
                rule(json!({"longer": a.num(0, LENGTH)?}))
            }
            "shorter" => {
                a.most(1)?;
                rule(json!({"not": {"longer": a.num(0, LENGTH)?}}))
            }
            "bigger" => {
                a.most(1)?;
                rule(json!({"bigger": a.num(0, (2, 0))?}))
            }
            "marked" => {
                a.most(1)?;
                let t = a.text(0)?;
                match self.names.marks.iter().position(|m| m == t) {
                    Some(bit) => rule(json!({"marked": {"name": t, "bit": bit}})),
                    None if self.names.marks.is_empty() => {
                        a.wrong(format!("nothing was marked \"{t}\" before this; write shape |> faces(...) |> mark(\"{t}\")"))
                    }
                    None => a.wrong(format!("there is no mark \"{t}\" before this; there are: {}", self.names.marks.join(", "))),
                }
            }
            "painted" => {
                a.most(1)?;
                let t = a.text(0)?.to_lowercase();
                let key = t.trim_start_matches('#').to_string();
                let hits: Vec<usize> = (0..self.looks.len()).filter(|&i| self.looks[i].id.contains(&key)).collect();
                if key.is_empty() || hits.is_empty() {
                    let all: Vec<&str> = self.looks.iter().map(|l| l.id.as_str()).collect();
                    return a.wrong(format!("no look so far matches \"{t}\"; there are: {}", all.join(", ")));
                }
                let paints = hits.into_iter().map(|l| self.look_number(l)).collect::<Res<Vec<u16>>>()?;
                rule(json!({"painted": {"name": t, "paints": paints}}))
            }
            "most" => {
                a.most(2)?;
                let dir = a.axis(a.text(0)?)?;
                rule(json!({"most": {"dir": dir, "of": a.rule(1)?}}))
            }
            "highest" | "lowest" => {
                a.most(1)?;
                let y = if name == "highest" { 1.0 } else { -1.0 };
                rule(json!({"most": {"dir": [0.0, y, 0.0], "of": of()?}}))
            }
            "largest" => {
                a.most(2)?;
                rule(json!({"largest": {"of": of()?, "count": a.whole(1, 1.0)?}}))
            }
            "flat" => {
                a.most(2)?;
                rule(json!({"flat": {"of": of()?, "angle": a.degrees(1, 1.0)?}}))
            }
            "grow" | "shrink" => {
                a.most(2)?;
                rule(json!({name: {"of": of()?, "times": a.whole(1, 1.0)?}}))
            }
            "connected" | "border" | "loop" | "edge_ring" | "not" => {
                a.most(1)?;
                if let ("not", Some(Val::Bool(b))) = (name, v.first()) {
                    return Ok(Val::Bool(!b));
                }
                if v.is_empty() {
                    return a.wrong("it needs a rule");
                }
                rule(json!({name: of()?}))
            }
            "sided" => {
                a.most(1)?;
                a.num(0, PLAIN)?;
                rule(json!({"sided": a.whole(0, 4.0)?}))
            }
            "every" => {
                a.most(2)?;
                a.num(1, PLAIN)?;
                rule(json!({"every": {"of": of()?, "n": a.whole(1, 2.0)?}}))
            }
            "some_of" => {
                a.most(3)?;
                rule(json!({"share": {"of": of()?, "share": a.num(1, PLAIN)?, "seed": a.whole(2, 1.0)?}}))
            }
            "between" | "edge_path" => {
                a.most(2)?;
                if v.len() < 2 {
                    return a.wrong("it needs two rules");
                }
                rule(json!({name: [a.rule(0)?, a.rule(1)?]}))
            }
            _ => Err(format!("{name} works on a shape; write shape |> {}", usage(name).unwrap_or(name))),
        }
    }

    fn step(&mut self, name: &str, s: &[Piece], v: &[Val], line: usize) -> Res<Val> {
        let a = Args { name, v };
        if s.is_empty() {
            return Ok(Val::Shape(s.to_vec().into()));
        }
        let chosen = matches!(s, [p] if p.tags.is_some() && p.place == IDENTITY && p.core["op"] == "edit");
        if !chosen && matches!(name, "push" | "inset" | "inset_each" | "extrude" | "extrude_each" | "extrude_to" | "extrude_along" | "spin_sel" | "round_sel" | "poke" | "unseen") {
            return a.wrong("nothing is chosen; choose faces first, as in shape |> faces(\"+y\") |> ".to_string() + name + "(...)");
        }
        let mut more = Vec::new();
        let mut look = None;
        let act = match name {
            "faces" | "edges" | "points" => {
                let r = match v {
                    [Val::Text(_), ..] => {
                        a.most(2)?;
                        json!({"facing": {"dir": a.axis(a.text(0)?)?, "angle": a.degrees(1, 30.0)?}})
                    }
                    [Val::Num(..), ..] => {
                        a.most(6)?;
                        json!({"in_box": {"min": a.point(0, LENGTH)?, "max": a.point(3, LENGTH)?}})
                    }
                    _ => {
                        a.most(1)?;
                        a.rule(0)?
                    }
                };
                json!({name: r})
            }
            "mark" => {
                a.most(1)?;
                let t = a.text(0)?.to_string();
                let marks = &mut self.names.marks;
                let bit = marks.iter().position(|m| *m == t).unwrap_or_else(|| {
                    marks.push(t.clone());
                    marks.len() - 1
                });
                let most = MAX_MARKS - usize::from(self.names.unseen);
                if bit >= most {
                    return a.wrong(format!("a script can have {most} different marks; use a name again"));
                }
                json!({"mark": {"name": t, "bit": bit}})
            }
            "unseen" => {
                a.most(0)?;
                if self.names.marks.len() >= MAX_MARKS {
                    return a.wrong(format!("unseen() needs one of the {MAX_MARKS} marks; use a mark name again"));
                }
                self.names.unseen = true;
                json!({"mark": {"name": crate::emit::UNSEEN_MARK, "bit": MAX_MARKS - 1}})
            }
            "push" | "divide" => {
                a.most(1)?;
                json!({name: a.num(0, LENGTH)?})
            }
            "inset" | "inset_each" => {
                a.most(1)?;
                json!({"inset": {"width": a.num(0, LENGTH)?, "each": name == "inset_each"}})
            }
            "extrude" | "extrude_each" => {
                a.most(2)?;
                json!({"extrude": {"by": a.num(0, LENGTH)?, "taper": a.taper(1)?, "each": name == "extrude_each"}})
            }
            "extrude_to" => {
                a.most(4)?;
                json!({"extrude_to": {"by": a.point(0, LENGTH)?, "taper": a.taper(3)?}})
            }
            "bevel_edges" => {
                a.most(2)?;
                let steps = a.whole(1, 3.0)?;
                if steps > 32 {
                    return a.wrong("steps should be between 1 and 32");
                }
                json!({"bevel": {"width": a.num(0, LENGTH)?, "steps": steps}})
            }
            "bridge" | "dissolve" | "collapse" | "delete" | "fill" | "remove_inner" | "fix_facing" | "drop_slivers" => {
                a.most(0)?;
                json!(name)
            }
            "knife" => {
                let (at, n) = match v.first() {
                    Some(Val::Text(t)) => {
                        a.most(2)?;
                        let n = a.axis(t)?.map(f64::abs);
                        let d = a.num(1, LENGTH)?;
                        (n.map(|x| x * d), n)
                    }
                    _ => {
                        a.most(6)?;
                        (a.point(0, LENGTH)?, a.point(3, PLAIN)?)
                    }
                };
                json!({"cut_plane": {"at": at, "normal": n}})
            }
            "stamp" => {
                if v.len() < 9 || !v.len().is_multiple_of(3) {
                    return a.wrong("it needs three or more points");
                }
                let p = (0..v.len()).step_by(3).map(|i| a.point(i, LENGTH)).collect::<Res<Vec<_>>>()?;
                json!({"stamp": {"outline": p}})
            }
            "stamp_rect" => {
                a.most(6)?;
                json!({"stamp_rect": {"at": a.point(0, LENGTH)?, "size": [a.num(3, LENGTH)?, a.num(4, LENGTH)?],
                    "corner": a.or(5, LENGTH, 0.0)?, "count": [1, 1], "step": [0.0, 0.0]}})
            }
            "stamp_grid" => {
                a.most(10)?;
                json!({"stamp_rect": {"count": [a.whole(0, 1.0)?, a.whole(1, 1.0)?], "at": a.point(2, LENGTH)?,
                    "size": [a.num(5, LENGTH)?, a.num(6, LENGTH)?], "step": [a.num(7, LENGTH)?, a.num(8, LENGTH)?],
                    "corner": a.or(9, LENGTH, 0.0)?}})
            }
            "stamp_circle" => {
                a.most(5)?;
                json!({"stamp_circle": {"at": a.point(0, LENGTH)?, "r": a.num(3, LENGTH)?, "sides": a.whole(4, 32.0)?}})
            }
            "loop_cut" => {
                a.most(1)?;
                json!({"loop_cut": match v.first() {
                    Some(Val::Num(_, LENGTH)) => json!({"distance": a.num(0, LENGTH)?}),
                    Some(Val::Num(x, PLAIN)) if *x < 1.0 => json!({"share": a.num(0, PLAIN)?}),
                    _ => json!({"count": a.whole(0, 1.0)?}),
                }})
            }
            "knife_path" => {
                if v.len() < 6 || !v.len().is_multiple_of(3) {
                    return a.wrong("it needs two or more points");
                }
                let p = (0..v.len()).step_by(3).map(|i| a.point(i, LENGTH)).collect::<Res<Vec<_>>>()?;
                json!({"knife_path": {"points": p}})
            }
            "crease_edges" => {
                a.most(1)?;
                json!({"crease": a.or(0, PLAIN, 1.0)?})
            }
            "subdivide" => {
                a.most(1)?;
                json!({"subdivide": a.whole(0, 1.0)?})
            }
            "symmetrize" => {
                a.most(2)?;
                let dir = a.axis(a.text(0)?)?;
                // the middle is a height on the axis, whichever side is kept
                let side: f64 = dir.iter().sum();
                json!({"symmetrize": {"dir": dir, "at": neat(a.or(1, LENGTH, 0.0)? * side)}})
            }
            "spin_sel" => {
                a.most(7)?;
                a.num(4, ANGLE)?;
                let angle = a.degrees(4, 0.0)?;
                let steps = (angle.abs() / 11.25 - 1e-6).ceil().max(1.0);
                json!({"spin": {"at": a.point(0, LENGTH)?, "axis": a.axis(a.text(3)?)?, "angle": angle,
                    "steps": a.whole(5, steps)?, "rise": a.or(6, LENGTH, 0.0)?}})
            }
            "extrude_along" => {
                let end = v.len() % 3 == 1;
                let n = v.len() - usize::from(end);
                if n < 3 || !n.is_multiple_of(3) {
                    return a.wrong("it needs one or more points");
                }
                let p = (0..n).step_by(3).map(|i| a.point(i, LENGTH)).collect::<Res<Vec<_>>>()?;
                json!({"extrude_along": {"points": p, "end": if end { a.num(n, PLAIN)? } else { 1.0 }}})
            }
            "round_sel" => {
                a.most(1)?;
                let r = if v.is_empty() { Value::Null } else { json!(a.num(0, LENGTH)?) };
                json!({"round": {"radius": r}})
            }
            "poke" => {
                a.most(1)?;
                json!({"poke": a.or(0, LENGTH, 0.0)?})
            }
            "smooth_sel" => {
                a.most(2)?;
                json!({"smooth": {"strength": a.or(0, PLAIN, 0.5)?, "times": a.whole(1, 1.0)?}})
            }
            "only" => {
                a.most(1)?;
                json!({"only": {"thickness": a.or(0, LENGTH, 0.0)?}})
            }
            "move_sel" => {
                a.most(4)?;
                json!({"move": {"by": a.point(0, LENGTH)?, "soft": a.or(3, LENGTH, 0.0)?}})
            }
            "scale_sel" => {
                let one = v.len() < 2 || matches!(v[1], Val::Num(_, LENGTH));
                let n = if one { 1 } else { 3 };
                a.most(n + 1)?;
                let by = if one { [a.num(0, PLAIN)?; 3] } else { a.point(0, PLAIN)? };
                json!({"scale": {"by": by, "soft": a.or(n, LENGTH, 0.0)?}})
            }
            "turn_sel" => {
                a.most(3)?;
                let axis = a.axis(a.text(0)?)?;
                a.num(1, ANGLE)?;
                json!({"turn": {"axis": axis, "angle": a.degrees(1, 0.0)?, "soft": a.or(2, LENGTH, 0.0)?}})
            }
            "flatten" => {
                a.most(2)?;
                let dir = if v.is_empty() { Value::Null } else { json!(a.axis(a.text(0)?)?.map(f64::abs)) };
                let at = if v.len() > 1 { json!(a.num(1, LENGTH)?) } else { Value::Null };
                json!({"flatten": {"dir": dir, "at": at}})
            }
            "paint_sel" | "lacquer_sel" | "glow_sel" | "glass_sel" => {
                a.most(3)?;
                let hex = a.text(0)?.to_string();
                let n = (1..v.len()).map(|i| a.num(i, PLAIN)).collect::<Res<Vec<f64>>>()?;
                let l = plain_look(name.trim_end_matches("_sel"), &hex, &n)?;
                let l = self.look(l);
                let k = self.look_number(l)?;
                look = Some((k, l));
                json!({"paint": k})
            }
            "texture_sel" => {
                a.most(4)?;
                let mut texts = vec![a.text(0)?.to_string()];
                let long = a.num(1, LENGTH)?;
                if long <= 0.0 {
                    return a.wrong("the repeat length must be more than zero");
                }
                for i in 2..v.len() {
                    texts.push(a.text(i)?.to_string());
                }
                // sized like texture(), so the same words are one look wherever they stand
                let mut l = textured_look(&texts)?;
                let tile = crate::looks::fit_faces(&mut l, long, s);
                let l = self.look(l);
                let k = self.look_number(l)?;
                look = Some((k, l));
                json!({"texture": {"paint": k, "per_meter": neat(1.0 / tile)}})
            }
            "weld" => {
                a.most(1)?;
                json!({"weld": a.or(0, LENGTH, 1e-4)?})
            }
            "close_holes" => {
                a.most(1)?;
                let l = if v.is_empty() { Value::Null } else { json!(a.num(0, LENGTH)?) };
                json!({"close_holes": {"longest": l}})
            }
            "repair" => {
                a.most(1)?;
                more = vec![json!("drop_slivers"), json!("fix_facing"), json!("remove_inner"), json!({"close_holes": {"longest": null}})];
                json!({"weld": a.or(0, LENGTH, 1e-4)?})
            }
            _ => return Err(format!("{name} is a rule; use it inside faces(...), edges(...) or points(...)")),
        };
        let mut p = self.editable(s)?;
        let mut core = (*p.core).clone();
        if let Some(list) = core["steps"].as_array_mut() {
            let file = (self.here != 0).then(|| self.files[self.here].label());
            list.extend(std::iter::once(act).chain(more).map(|a| match file {
                Some(file) => json!({"line": line, "file": file, "do": a}),
                None => json!({"line": line, "do": a}),
            }));
        }
        p.core = core.into();
        if let (Some(x), Some(t)) = (look, &p.tags) {
            if !t.contains(&x) {
                let mut t = (**t).clone();
                t.push(x);
                p.tags = Some(t.into());
            }
        }
        Ok(Val::Shape(vec![p].into()))
    }
}

/// Splits pieces with painted faces into one piece for each look.
pub(super) fn by_look(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut out = Vec::with_capacity(pieces.len());
    for p in pieces {
        let other: Vec<(u16, usize)> =
            p.tags.iter().flat_map(|t| t.iter()).copied().filter(|t| Some(t.1) != p.material).collect();
        if other.is_empty() {
            out.push(p);
            continue;
        }
        // the placement stays outside, so equal copies can share one mesh
        let whole = (*p.core).clone();
        let part = |only: Value, material: Option<usize>| Piece {
            core: json!({"op": "edit", "of": [{"shape": whole}], "only": only}).into(),
            place: p.place,
            size: Bounds::EVERYWHERE,
            material,
            tags: None,
            names: p.names.clone(),
            extra: None,
            rig: p.rig.clone(),
            imported_rig: p.imported_rig.clone(),
            frames: p.frames.clone(),
            anim: p.anim.clone(),
            open: p.open,
            thin: p.thin,
            finish: p.finish.clone(),
        };
        out.push(part(json!({"others": other.iter().map(|t| t.0).collect::<Vec<_>>()}), p.material));
        out.extend(other.iter().map(|&(k, l)| part(json!({"paint": k}), Some(l))));
    }
    out
}

pub(super) type FaceTags = Option<Tags>;
