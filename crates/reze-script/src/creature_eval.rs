//! Creatures as plain commands: `create_skeleton`, `create_clip` and `rig`.

use super::*;
use crate::parse::CreatureItem;
use glam::DVec3;
use reze_creature::face_shapes::FacePreset;
use crate::emit::CARRIED;
use reze_creature::weights::{BlendMode, SmoothKind, WeightRegion};
use reze_creature::{bake_clip, Baked, Decl, Extra, Layer, Motion, Rig};
use std::sync::Arc;

/// Commands in the order they have to run, whatever the order in the script.
#[derive(Default)]
pub(super) struct Creatures {
    rigs: Vec<(Rig, Vec<String>)>,
    skins: Vec<Value>,
    morphs: Vec<Value>,
    keys: Vec<(String, Vec<String>)>,
    clips: Vec<Value>,
    names: Vec<String>,
    /// Skeleton, name and motion of every clip, for `play`.
    baked: Vec<(String, String, Arc<Baked>)>,
}

fn plain_num(v: &Val, name: &str, what: &str) -> Res<f64> {
    match v {
        Val::Num(n, d) if *d == PLAIN && n.is_finite() => Ok(*n),
        Val::Num(_, d) => Err(format!("{name}: {what} should be a plain number, not {}", dim_name(*d))),
        _ => Err(format!("{name}: {what} should be a plain number")),
    }
}

fn length_or_zero(v: &Val, name: &str, what: &str) -> Res<f64> {
    match v {
        Val::Unset => Ok(0.0),
        Val::Num(n, d) if (*d == LENGTH || (*n == 0.0 && *d == PLAIN)) && n.is_finite() => Ok(*n),
        Val::Num(_, d) => Err(format!("{name}: {what} should be a length, not {}", dim_name(*d))),
        _ => Err(format!("{name}: {what} should be a length")),
    }
}

fn parse_side_pairs(v: &Val) -> Res<Vec<[String; 2]>> {
    let Val::List(items) = v else {
        return Err("weight_mirror: side_pairs should be [\"arm_l\", \"arm_r\"] or a list of pairs".into());
    };
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let as_pair = |a: &Val, b: &Val| -> Res<[String; 2]> {
        match (a, b) {
            (Val::Text(x), Val::Text(y)) if !x.is_empty() && !y.is_empty() => Ok([x.clone(), y.clone()]),
            _ => Err("weight_mirror: each mirror pair needs two non-empty bone names".into()),
        }
    };
    if matches!(items[0], Val::Text(_)) {
        if items.len() != 2 {
            return Err("weight_mirror: a single side_pairs list must have 2 bone names".into());
        }
        return Ok(vec![as_pair(&items[0], &items[1])?]);
    }
    items
        .iter()
        .map(|entry| match entry {
            Val::List(pair) if pair.len() == 2 => as_pair(&pair[0], &pair[1]),
            _ => Err("weight_mirror: each entry in side_pairs must be [\"left_bone\", \"right_bone\"]".into()),
        })
        .collect()
}

/// Evaluates `weight_paint`, `weight_smooth`, `weight_limit`, and `weight_mirror` calls,
/// attaching validated edit steps to every `Piece` in the returned shape.
pub(super) fn weight_call(name: &str, v: &[Val]) -> Option<Res<Val>> {
    if !matches!(name, "weight_paint" | "weight_smooth" | "weight_limit" | "weight_mirror") {
        return None;
    }
    let run = || -> Res<Val> {
        let Some(Val::Shape(shape)) = v.first() else {
            return Err(format!("{name}: first value must be a shape (use shape |> {name}(...))"));
        };
        let get = |i: usize| v.get(i).unwrap_or(&Val::Unset);
        let edit = match name {
            "weight_paint" => {
                let Some(Val::Text(bone)) = v.get(1) else {
                    return Err("weight_paint: needs a bone name in quotes".into());
                };
                if bone.trim().is_empty() {
                    return Err("weight_paint: bone name cannot be empty".into());
                }
                let Some(weight_val) = v.get(2) else {
                    return Err("weight_paint: needs a weight number in 0..=1".into());
                };
                let weight = plain_num(weight_val, name, "weight")?;
                let mode_str = match get(4) {
                    Val::Unset => "set",
                    Val::Text(m) => m.as_str(),
                    _ => return Err("weight_paint: mode should be \"set\", \"add\", \"max\" or \"mul\"".into()),
                };
                let mode = BlendMode::parse(mode_str)?;
                if weight < 0.0 || (!matches!(mode, BlendMode::Mul) && weight > 1.0) {
                    return Err(format!("weight_paint: weight {weight} is out of range for mode '{mode_str}'"));
                }
                let falloff = length_or_zero(get(5), name, "falloff")?;
                if falloff < 0.0 {
                    return Err(format!("weight_paint: falloff must be >= 0, got {falloff}"));
                }
                let region = match get(3) {
                    Val::Unset => json!("all"),
                    Val::Text(s) if matches!(s.as_str(), "all" | "left" | "right" | "+x" | "-x") => json!(s),
                    Val::Pick(r) => (**r).clone(),
                    Val::Mask(m) => (**m).clone(),
                    _ => return Err("weight_paint: 'where' should be in_ball(..), in_box(..), ramp(..), facing(..), \"left\", \"right\" or \"all\"".into()),
                };
                WeightRegion::from_json(&region, falloff)?;
                json!({
                    "op": "weight_paint",
                    "bone": bone,
                    "weight": neat(weight),
                    "mode": mode_str,
                    "where": region,
                    "falloff": neat(falloff),
                })
            }
            "weight_smooth" => {
                let iters_f = match get(1) {
                    Val::Unset => 2.0,
                    x => plain_num(x, name, "iters")?,
                };
                if !(0.0..=500.0).contains(&iters_f) || (iters_f - iters_f.round()).abs() > 1e-6 {
                    return Err(format!("weight_smooth: iters must be a whole number in 0..=500, got {iters_f}"));
                }
                let strength = match get(2) {
                    Val::Unset => 0.5,
                    x => plain_num(x, name, "strength")?,
                };
                if !(0.0..=1.0).contains(&strength) {
                    return Err(format!("weight_smooth: strength must be in 0..=1, got {strength}"));
                }
                let bone = match get(3) {
                    Val::Unset => None,
                    Val::Text(b) if !b.trim().is_empty() => Some(b.clone()),
                    _ => return Err("weight_smooth: bone should be a non-empty bone name".into()),
                };
                let kernel_str = match get(4) {
                    Val::Unset => "cotangent",
                    Val::Text(k) => k.as_str(),
                    _ => return Err("weight_smooth: kernel should be \"cotangent\" or \"uniform\"".into()),
                };
                SmoothKind::parse(kernel_str)?;
                let mut obj = json!({
                    "op": "weight_smooth",
                    "iters": iters_f.round() as u64,
                    "strength": neat(strength),
                    "kernel": kernel_str,
                });
                if let Some(b) = bone {
                    obj["bone"] = json!(b);
                }
                obj
            }
            "weight_limit" => {
                let max_f = match get(1) {
                    Val::Unset => 4.0,
                    x => plain_num(x, name, "max_influences")?,
                };
                if !(1.0..=4.0).contains(&max_f) || (max_f - max_f.round()).abs() > 1e-6 {
                    return Err(format!("weight_limit: max_influences must be a whole number in 1..=4, got {max_f}"));
                }
                let min_w = match get(2) {
                    Val::Unset => 0.01,
                    x => plain_num(x, name, "min_weight")?,
                };
                if !(0.0..1.0).contains(&min_w) {
                    return Err(format!("weight_limit: min_weight must be in 0..1, got {min_w}"));
                }
                json!({
                    "op": "weight_limit",
                    "max_influences": max_f.round() as u64,
                    "min_weight": neat(min_w),
                })
            }
            _ => {
                let pairs = match get(1) {
                    Val::Unset => None,
                    x => Some(parse_side_pairs(x)?),
                };
                let from = match get(2) {
                    Val::Unset => "left",
                    Val::Text(s) if matches!(s.as_str(), "left" | "right") => s.as_str(),
                    _ => return Err("weight_mirror: from should be \"left\" or \"right\"".into()),
                };
                let mut obj = json!({"op": "weight_mirror", "from": from});
                if let Some(p) = pairs {
                    obj["side_pairs"] = json!(p);
                }
                obj
            }
        };
        let out: Vec<Piece> = shape
            .iter()
            .map(|p| {
                let mut next = p.clone();
                let mut op = edit.clone();
                if name == "weight_paint" {
                    // Record placement at paint time so later move/rotate/scale transforms the region.
                    op["~at_place"] = json!(*p.place());
                }
                next.finish.weight_ops.push(op);
                next
            })
            .collect();
        Ok(Val::Shape(out.into()))
    };
    Some(run())
}

/// Evaluates `face_shape` and `blendshape` calls, attaching morph specs to every `Piece`.
pub(super) fn face_call(name: &str, v: &[Val]) -> Option<Res<Val>> {
    if !matches!(name, "face_shape" | "blendshape") {
        return None;
    }
    let run = || -> Res<Val> {
        let Some(Val::Shape(shape)) = v.first() else {
            return Err(format!("{name}: first value must be a shape (use shape |> {name}(...))"));
        };
        let get = |i: usize| v.get(i).unwrap_or(&Val::Unset);
        let edit = match name {
            "face_shape" => {
                let Some(Val::Text(preset_raw)) = v.get(1) else {
                    return Err("face_shape: needs a preset name in quotes (smile, frown, blink, jaw_open, puff)".into());
                };
                let preset = FacePreset::parse(preset_raw)?;
                let strength = match get(2) {
                    Val::Unset => 1.0,
                    x => plain_num(x, name, "strength")?,
                };
                if !(-4.0..=4.0).contains(&strength) {
                    return Err(format!("face_shape: strength must be within [-4, 4], got {strength}"));
                }
                let target_name = match get(3) {
                    Val::Unset => preset.canonical_name().to_string(),
                    Val::Text(s) if !s.trim().is_empty() => s.clone(),
                    _ => return Err("face_shape: name should be a non-empty name in quotes".into()),
                };
                json!({
                    "op": "face_shape",
                    "preset": preset.canonical_name(),
                    "strength": neat(strength),
                    "name": target_name,
                })
            }
            _ => {
                let Some(Val::Text(tname)) = v.get(1) else {
                    return Err("blendshape: needs a target name in quotes".into());
                };
                if tname.trim().is_empty() {
                    return Err("blendshape: target name cannot be empty".into());
                }
                let Some(Val::Shape(deformed)) = v.get(2) else {
                    return Err("blendshape: needs a deformed shape as value 3".into());
                };
                if deformed.len() != 1 {
                    return Err(format!(
                        "blendshape: deformed shape must be a single piece, got {}",
                        deformed.len()
                    ));
                }
                json!({
                    "op": "blendshape",
                    "name": tname,
                    "deformed": deformed[0].recipe(),
                })
            }
        };
        let out: Vec<Piece> = shape
            .iter()
            .map(|p| {
                let mut next = p.clone();
                next.finish.face_ops.push(edit.clone());
                next
            })
            .collect();
        Ok(Val::Shape(out.into()))
    };
    Some(run())
}

fn check_bone(rig: &Rig, name: &str, line: usize) -> Res<()> {
    if rig.bones.iter().any(|b| b.name == name) {
        return Ok(());
    }
    let have: Vec<&str> = rig.bones.iter().map(|b| b.name.as_str()).collect();
    let msg = format!("skeleton '{}' has no bone '{name}' (it has {})", rig.name, have.join(", "));
    Err(if line > 0 { format!("line {line}: {msg}") } else { msg })
}

fn list(v: DVec3) -> [f64; 3] {
    v.to_array().map(neat)
}

impl Creatures {
    pub fn commands(self) -> impl Iterator<Item = Out> {
        self.skins.into_iter().chain(self.morphs).chain(self.clips).map(|c| Out::Raw(c, 0))
    }

    /// Registers `face_shape` / `blendshape` names already present on `out`/`shown` so a
    /// subsequent `clip` line can animate them via `key(name, ...)`.
    pub fn register_face_keys(&mut self, out: &[Out], shown: &[Piece]) {
        let mut scan = |node: &str, pieces: &[Piece]| {
            for p in pieces {
                for op in &p.finish.face_ops {
                    let Some(kname) = op["name"].as_str() else { continue };
                    if !self.keys.iter().any(|(k, ns)| k == kname && ns.iter().any(|n| n == node)) {
                        self.keys.push((kname.to_string(), vec![node.to_string()]));
                    }
                }
            }
        };
        if !shown.is_empty() {
            scan("body", shown);
        }
        for o in out {
            if let Out::Part { name, pieces, .. } = o {
                scan(name, pieces);
            }
        }
    }

    /// Validates bone references on pending weight edits attached to `out` parts (and `shown`
    /// when `has_body` is true), then queues `weight_edits` commands right after `skin`.
    pub fn attach_weight_edits(&mut self, out: &[Out], shown: &[Piece], has_body: bool) -> Res<()> {
        let mut targets: Vec<(usize, &str, &[Piece])> = Vec::new();
        if has_body && !shown.is_empty() {
            targets.push((1, "body", shown));
        }
        for o in out {
            if let Out::Part { line, name, pieces, .. } = o {
                targets.push((*line, name.as_str(), pieces.as_slice()));
            }
        }
        for (line, name, pieces) in targets {
            let mut seen_chains: Vec<&[Value]> = Vec::new();
            for p in pieces {
                let ops = p.finish.weight_ops.as_slice();
                if ops.is_empty() || seen_chains.iter().any(|s| *s == ops) {
                    continue;
                }
                seen_chains.push(ops);
            }
            if seen_chains.is_empty() {
                continue;
            }
            let Some((rig, _)) = self.rigs.iter().find(|(_, nodes)| nodes.iter().any(|n| n == name)) else {
                return Err(format!(
                    "line {line}: weight edits on '{name}' need a skeleton; add `skeleton NAME on {name} {{ ... }}`"
                ));
            };
            for edit in seen_chains.iter().copied().flatten() {
                match edit["op"].as_str() {
                    Some("weight_paint") | Some("weight_smooth") => {
                        if let Some(bone) = edit["bone"].as_str() {
                            check_bone(rig, bone, line)?;
                        }
                    }
                    Some("weight_mirror") => {
                        if let Some(pairs) = edit["side_pairs"].as_array() {
                            let mut used: Vec<&str> = Vec::new();
                            for pair in pairs {
                                let (Some(a), Some(b)) = (pair[0].as_str(), pair[1].as_str()) else { continue };
                                check_bone(rig, a, line)?;
                                check_bone(rig, b, line)?;
                                if a == b || used.contains(&a) || used.contains(&b) {
                                    return Err(format!("line {line}: duplicate or self mirror pair ('{a}', '{b}')"));
                                }
                                used.push(a);
                                used.push(b);
                            }
                        }
                    }
                    _ => {}
                }
            }
            // the nodes get their names when the part is written out
            self.skins.push(json!({
                "op": "rig",
                CARRIED: rig.name,
                "part": name,
                "chains": seen_chains,
                "cmd": {"weight_edits": {"nodes": [name]}},
            }));
        }
        Ok(())
    }

    /// Queues `face_shape` and `blendshape` rig commands after `skin` / `weight_edits`.
    pub fn attach_face_shapes(&mut self, out: &[Out], shown: &[Piece], has_body: bool) -> Res<()> {
        let mut targets: Vec<(&str, &[Piece])> = Vec::new();
        if has_body && !shown.is_empty() {
            targets.push(("body", shown));
        }
        for o in out {
            if let Out::Part { name, pieces, .. } = o {
                targets.push((name.as_str(), pieces.as_slice()));
            }
        }
        for (name, pieces) in targets {
            let mut seen_chains: Vec<&[Value]> = Vec::new();
            for p in pieces {
                let chain = p.finish.face_ops.as_slice();
                if chain.is_empty() || seen_chains.iter().any(|s| *s == chain) {
                    continue;
                }
                seen_chains.push(chain);
            }
            if !seen_chains.is_empty() {
                self.morphs.push(json!({
                    "op": "rig",
                    CARRIED: true,
                    "part": name,
                    "chains": seen_chains,
                    "cmd": {"face_shape": {"nodes": [name]}},
                }));
            }
        }
        Ok(())
    }

    pub fn add(&mut self, r: &mut Run, item: &CreatureItem, parts: &[&str], line: usize) -> Res<()> {
        let fail = |e: String| format!("line {line}: {e}");
        let on = |given: &[String]| -> Res<Vec<String>> {
            if given.is_empty() {
                return if parts.contains(&"body") {
                    Ok(vec!["body".into()])
                } else {
                    Err(fail("there is no 'show' shape to move; say which part, as in 'on NAME'".into()))
                };
            }
            match given.iter().find(|g| !parts.contains(&g.as_str())) {
                Some(g) => Err(fail(format!("there is no part '{g}' above this line"))),
                None => Ok(given.to_vec()),
            }
        };
        match item {
            CreatureItem::Skeleton {
                name,
                parts: given,
                detail,
                decls,
            } => {
                if self.rigs.iter().any(|s| s.0.name == *name) {
                    return Err(fail(format!("there is already a skeleton called '{name}'")));
                }
                let nodes = on(given)?;
                if let Some(p) = nodes.iter().find(|n| self.rigs.iter().any(|s| s.1.contains(n))) {
                    return Err(fail(format!("'{p}' already has a skeleton")));
                }
                let mut made = Vec::new();
                for d in decls {
                    let mut points = Vec::new();
                    for p in &d.points {
                        let mut at = [0.0; 3];
                        for (a, x) in at.iter_mut().zip(p) {
                            *a = r.number(x, LENGTH, "a point needs three lengths")?;
                        }
                        points.push(DVec3::from_array(at));
                    }
                    let count = match &d.count {
                        Some(x) => Some(r.number(x, PLAIN, "the number of bones should be a plain number")? as usize),
                        None => None,
                    };
                    made.push(Decl {
                        kind: d.kind,
                        both: d.both,
                        name: d.name.clone(),
                        count,
                        on: d.on.clone(),
                        points,
                    });
                }
                let rig = match Rig::build(name, &made) {
                    Ok(rig) => rig,
                    // the line that breaks it is the first one the skeleton can't be made with
                    Err(e) => {
                        let bad = (1..=made.len()).find(|n| Rig::build(name, &made[..*n]).is_err());
                        let line = bad.map_or(line, |n| decls[n - 1].line);
                        return Err(format!("line {line}: {e}"));
                    }
                };
                let joints: Vec<Value> = rig
                    .bones
                    .iter()
                    .map(|b| match b.parent {
                        Some(p) => json!({"name": b.name, "parent": rig.bones[p].name, "translation": list(b.head - rig.bones[p].head)}),
                        None => json!({"name": b.name, "translation": list(b.head)}),
                    })
                    .collect();
                self.skins.push(json!({"op": "create_skeleton", "id": name, "joints": joints}));
                let bones: Vec<Value> = rig
                    .solid()
                    .map(|(i, b)| json!({"joint": b.name, "from": list(b.head), "to": list(rig.skin_end(i))}))
                    .collect();
                let bends: Vec<[&str; 3]> = rig
                    .bends
                    .iter()
                    .map(|b| [b.joint, b.parent, b.child].map(|i| rig.bones[i].name.as_str()))
                    .collect();
                let mut skin = json!({"skeleton_id": name, "nodes": nodes, "bones": bones, "bends": bends});
                if let Some(x) = detail {
                    let d = r.number(x, PLAIN, "'detail' should be a plain number, such as 200")?;
                    if !(16.0..=1024.0).contains(&d) {
                        return Err(fail("'detail' should be from 16 to 1024".into()));
                    }
                    skin["detail"] = json!(d as u32);
                }
                self.skins.push(json!({"op": "rig", "cmd": {"skin": skin}}));
                self.rigs.push((rig, nodes));
            }
            CreatureItem::Morph {
                name,
                parts: given,
                warp,
                args,
            } => {
                let nodes = on(given)?;
                if self.keys.iter().any(|k| k.0 == *name && k.1.iter().any(|n| nodes.contains(n))) {
                    return Err(fail(format!("there is already a morph called '{name}'")));
                }
                let Some((home, w)) = r.files[r.here].bends.get(warp).cloned() else {
                    return Err(fail(format!(
                        "morph '{name}' needs a warp, and there is no warp '{warp}'; write one such as warp {warp}(a) = [x, y + a, z]"
                    )));
                };
                // run the warp on a stand-in and take its formulas
                let stand_in = Piece::new(json!({}), [0.0; 3], [0.0; 3]);
                let mut v = vec![Val::Shape(vec![stand_in].into())];
                for a in args {
                    v.push(r.eval(a, &mut Vec::new())?);
                }
                let back = std::mem::replace(&mut r.here, home);
                let bent = r.bend(warp, &w, v);
                r.here = back;
                let Val::Shape(s) = bent.map_err(fail)? else {
                    return Err(fail(format!("'{warp}' is not a warp")));
                };
                let f = &s[0].core;
                self.morphs.push(json!({"op": "rig", "cmd": {"morph": {"name": name, "nodes": nodes, "x": f["x"], "y": f["y"], "z": f["z"]}}}));
                self.keys.push((name.clone(), nodes));
            }
            CreatureItem::Clip {
                name,
                skeleton,
                seconds,
                once,
                layers,
            } => {
                let rig = match skeleton {
                    Some(s) => self.rigs.iter().find(|x| x.0.name == *s),
                    None => self.rigs.last(),
                };
                let Some((rig, _)) = rig else {
                    return Err(fail(match skeleton {
                        Some(s) => format!("there is no skeleton '{s}' above this line"),
                        None => "a clip needs a skeleton above it".into(),
                    }));
                };
                if self.names.contains(name) {
                    return Err(fail(format!("there is already a clip called '{name}'")));
                }
                if layers.len() == 1 && layers[0].kind == "mocap" {
                    let l = &layers[0];
                    let fail = |e: String| format!("line {}: {e}", l.line);
                    let target_dur = match seconds {
                        Some(x) => Some(r.number(x, PLAIN, "a clip lasts a number of seconds, such as 1.2s")?),
                        None => None,
                    };
                    let mut file: Option<String> = None;
                    let mut clip_pick: Option<String> = None;
                    let mut want_loop = false;
                    let mut lock_feet = true;
                    let mut floor_y = 0.0_f64;
                    let mut unit_scale = 1.0_f64;
                    let mut up_axis = reze_mocap::UpAxis::Y;
                    for (k, x) in &l.args {
                        match k.as_str() {
                            "file" => match r.eval(x, &mut Vec::new())? {
                                Val::Text(s) => file = Some(s),
                                _ => return Err(fail("mocap: file path must be text in quotes".into())),
                            },
                            "clip" => match r.eval(x, &mut Vec::new())? {
                                Val::Text(s) => clip_pick = Some(s),
                                _ => return Err(fail("mocap: 'clip' must be text in quotes".into())),
                            },
                            "loop" => match r.eval(x, &mut Vec::new())? {
                                Val::Bool(b) => want_loop = b,
                                Val::Num(n, d) if d == PLAIN => want_loop = n != 0.0,
                                _ => return Err(fail("mocap: 'loop' must be true or false".into())),
                            },
                            "feet" | "lock_feet" => match r.eval(x, &mut Vec::new())? {
                                Val::Bool(b) => lock_feet = b,
                                Val::Num(n, d) if d == PLAIN => lock_feet = n != 0.0,
                                _ => return Err(fail(format!("mocap: '{k}' must be true or false"))),
                            },
                            "floor" => match r.eval(x, &mut Vec::new())? {
                                Val::Num(n, d) if d == LENGTH || (n == 0.0 && d == PLAIN) => floor_y = n,
                                _ => return Err(fail("mocap: 'floor' must be a length such as 0m".into())),
                            },
                            "unit" => match r.eval(x, &mut Vec::new())? {
                                Val::Num(n, d) if (d == PLAIN || d == LENGTH) && n > 0.0 => unit_scale = n,
                                _ => return Err(fail("mocap: 'unit' must be a positive number or length such as 1cm".into())),
                            },
                            "up" => match r.eval(x, &mut Vec::new())? {
                                Val::Text(s) if s.eq_ignore_ascii_case("y") => up_axis = reze_mocap::UpAxis::Y,
                                Val::Text(s) if s.eq_ignore_ascii_case("z") => up_axis = reze_mocap::UpAxis::Z,
                                _ => return Err(fail("mocap: 'up' must be \"y\" or \"z\"".into())),
                            },
                            other => return Err(fail(format!("mocap: unknown option '{other}' (expected file, clip, loop, feet, floor, unit, up)"))),
                        }
                    }
                    let file = file.ok_or_else(|| fail("mocap needs a file path, for example mocap(\"walk.bvh\")".into()))?;
                    let base_dir = r.files[r.here].dir().ok_or_else(|| fail("mocap: built-in parts can't load files".into()))?;
                    let full_path = if std::path::Path::new(&file).is_absolute() {
                        std::path::PathBuf::from(&file)
                    } else {
                        base_dir.join(&file)
                    };
                    if let Some(s) = full_path.to_str() {
                        reze_files::used(s);
                    }
                    let coords = reze_mocap::CoordinateConfig {
                        unit_scale: reze_mocap::UnitScale { meters_per_unit: unit_scale },
                        up_axis,
                    };
                    let ext = full_path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                    let (src_rig, mut src_clip) = if ext == "bvh" {
                        let bvh = reze_mocap::parse_bvh_file(&full_path, name, coords)
                            .map_err(|e| fail(format!("mocap '{file}': {e}")))?;
                        (bvh.rig, bvh.clip)
                    } else if ext == "glb" || ext == "gltf" {
                        let asset = reze_mocap::parse_gltf_file(&full_path, coords)
                            .map_err(|e| fail(format!("mocap '{file}': {e}")))?;
                        let picked = if let Some(want) = clip_pick.as_deref() {
                            asset.clips.into_iter().find(|c| c.name == want)
                                .ok_or_else(|| fail(format!("mocap '{file}' has no clip '{want}'")))?
                        } else {
                            asset.clips.into_iter().next()
                                .ok_or_else(|| fail(format!("mocap '{file}' has no animation clips")))?
                        };
                        let track_bones: std::collections::HashSet<&str> =
                            picked.tracks.iter().map(|t| t.bone.as_str()).collect();
                        let mut best_overlap = 0usize;
                        let mut best_rigs: Vec<usize> = Vec::new();
                        for (ri, r0) in asset.rigs.iter().enumerate() {
                            let overlap = r0.bones.iter().filter(|b| track_bones.contains(b.name.as_str())).count();
                            if overlap > best_overlap {
                                best_overlap = overlap;
                                best_rigs.clear();
                                best_rigs.push(ri);
                            } else if overlap == best_overlap && overlap > 0 {
                                best_rigs.push(ri);
                            }
                        }
                        let rig_src = if best_rigs.len() > 1 {
                            return Err(fail(format!(
                                "mocap '{file}' clip '{}' matches {} skins equally; cannot pick skin unambiguously",
                                picked.name, best_rigs.len()
                            )));
                        } else if let Some(&ri) = best_rigs.first() {
                            asset.rigs.into_iter().nth(ri).unwrap()
                        } else {
                            asset.node_rig
                        };
                        (rig_src, picked)
                    } else {
                        return Err(fail(format!("mocap supports .bvh, .glb and .gltf files, not '{file}'")));
                    };
                    if want_loop {
                        let blend_w = (src_clip.duration_s * 0.1).clamp(0.02, 0.25);
                        src_clip = reze_mocap::make_seamless_loop(&src_clip, blend_w)
                            .map_err(|e| fail(format!("mocap loop: {e}")))?;
                    }
                    let mut tgt_bones: Vec<reze_mocap::SourceBone> = rig.bones.iter().map(|b| {
                        let off = match b.parent {
                            Some(p) => (b.head - rig.bones[p].head).to_array(),
                            None => b.head.to_array(),
                        };
                        reze_mocap::SourceBone {
                            name: b.name.clone(),
                            parent_index: b.parent,
                            rest_translation: off,
                            rest_rotation: [0.0, 0.0, 0.0, 1.0],
                            rest_scale: [1.0, 1.0, 1.0],
                            end_offset: None,
                        }
                    }).collect();
                    let mut synthetic_bones: std::collections::HashSet<String> = std::collections::HashSet::new();
                    for leg in &rig.legs {
                        if leg.foot.is_some() {
                            continue;
                        }
                        let lower = &rig.bones[leg.lower];
                        let off = (leg.ankle - lower.head).to_array();
                        if (leg.ankle - lower.head).length() <= 1e-6 {
                            continue;
                        }
                        let side_suf = match leg.side {
                            1 => "_l",
                            -1 => "_r",
                            _ => "",
                        };
                        let synth_name = format!("{}_foot{side_suf}", leg.pair);
                        if tgt_bones.iter().any(|b| b.name == synth_name) {
                            continue;
                        }
                        synthetic_bones.insert(synth_name.clone());
                        tgt_bones.push(reze_mocap::SourceBone {
                            name: synth_name,
                            parent_index: Some(leg.lower),
                            rest_translation: off,
                            rest_rotation: [0.0, 0.0, 0.0, 1.0],
                            rest_scale: [1.0, 1.0, 1.0],
                            end_offset: None,
                        });
                    }
                    let tgt_rig = reze_mocap::SourceRig::new(rig.name.clone(), tgt_bones)
                        .map_err(|e| fail(format!("mocap skeleton: {e}")))?;
                    let mut cfg = reze_mocap::RetargetConfig::default();
                    cfg.foot_lock.enabled = lock_feet;
                    cfg.foot_lock.contact.floor_y = floor_y;
                    let mut res = reze_mocap::retarget_clip(&src_rig, &src_clip, &tgt_rig, &cfg)
                        .map_err(|e| fail(format!("mocap retarget: {e}")))?;
                    if want_loop {
                        let blend_w = (res.clip.duration_s * 0.1).clamp(0.02, 0.25);
                        res.clip = reze_mocap::make_seamless_loop(&res.clip, blend_w)
                            .map_err(|e| fail(format!("mocap loop: {e}")))?;
                    }
                    let dur = target_dur.unwrap_or(res.clip.duration_s).max(1e-6);
                    let scale_t = if res.clip.duration_s > 1e-9 { dur / res.clip.duration_s } else { 1.0 };
                    let mut tracks = Vec::new();
                    for tr in &res.clip.tracks {
                        if synthetic_bones.contains(&tr.bone) {
                            continue;
                        }
                        if !tr.translations.is_empty() {
                            let keys: Vec<Value> = tr.translations.iter()
                                .map(|k| json!({"time_s": neat(k.time_s * scale_t), "value": k.value.map(neat)}))
                                .collect();
                            tracks.push(json!({"node_id": format!("{}::{}", rig.name, tr.bone), "path": "translation", "keyframes": keys}));
                        }
                        if !tr.rotations.is_empty() {
                            let keys: Vec<Value> = tr.rotations.iter()
                                .map(|k| json!({"time_s": neat(k.time_s * scale_t), "value": k.value.map(neat)}))
                                .collect();
                            tracks.push(json!({"node_id": format!("{}::{}", rig.name, tr.bone), "path": "rotation", "keyframes": keys}));
                        }
                    }
                    self.clips.push(json!({"op": "create_clip", "id": name, "duration_s": neat(dur), "tracks": tracks}));
                    self.names.push(name.clone());
                    return Ok(());
                }
                let seconds = r.number(seconds.as_ref().unwrap(), PLAIN, "a clip lasts a number of seconds, such as 1.2s")?;
                let mut made = Vec::new();
                for l in layers {
                    let fail = |e: String| format!("line {}: {e}", l.line);
                    let mut args = Vec::new();
                    let mut extra = Extra {
                        ease: l.ease.clone(),
                        only: l.only.clone(),
                        ..Extra::default()
                    };
                    if l.kind == "play" {
                        let found = self.baked.iter().find(|b| b.0 == rig.name && Some(&b.1) == l.target.as_ref());
                        extra.clip = found.map(|b| b.2.clone());
                    }
                    let formulas = reze_creature::moves::extras_of(&l.kind).1;
                    let places = reze_creature::moves::paths_of(&l.kind);
                    for (k, x) in &l.args {
                        if formulas.iter().any(|f| f.0 == k) {
                            extra.curves.push(r.over_time(k, x, seconds)?);
                            continue;
                        }
                        if places.contains(&k.as_str()) {
                            extra.paths.push((k.clone(), r.place_over_time(k, x, seconds)?));
                            continue;
                        }
                        match r.eval(x, &mut Vec::new())? {
                            Val::Spot(p, LENGTH, _) => extra.points.push((k.clone(), DVec3::from_array(p))),
                            Val::Num(n, d) => args.push((k.clone(), n, d)),
                            _ => return Err(fail(format!("{}: '{k}' should be a number", l.kind))),
                        }
                    }
                    let motion = Motion::new(&l.kind, l.target.clone(), l.arms.clone(), &args)
                        .and_then(|m| m.with(extra))
                        .map_err(fail)?;
                    if let Some(k) = motion.key() {
                        if !self.keys.iter().any(|m| m.0 == k) {
                            return Err(fail(format!("there is no morph '{k}' above this line")));
                        }
                    }
                    let weight = match &l.weight {
                        Some(x) => r.number(x, PLAIN, "the share of a motion should be a plain number")?,
                        None => 1.0,
                    };
                    made.push(Layer { weight, motion });
                }
                let b = bake_clip(rig, seconds, &made, *once).map_err(fail)?;
                let times: Vec<f64> = b.times.iter().map(|t| neat(*t)).collect();
                let end = times.len() - 1;
                let track = |bone: usize, path: &str, values: Vec<Vec<f64>>| {
                    // a bone that holds still needs only its first and last key
                    let still = values.iter().all(|v| *v == values[0]);
                    let keys: Vec<Value> = (0..=end)
                        .filter(|k| !still || *k == 0 || *k == end)
                        .map(|k| json!({"time_s": times[k], "value": values[k]}))
                        .collect();
                    json!({"node_id": format!("{}::{}", rig.name, rig.bones[bone].name), "path": path, "keyframes": keys})
                };
                let start = rig.bones[0].head;
                let root = b.root.iter().map(|p| list(start + *p).to_vec()).collect();
                let mut tracks = vec![track(0, "translation", root)];
                for (i, q) in b.rotations.iter().enumerate() {
                    let q = q.iter().map(|q| q.to_array().map(neat).to_vec()).collect();
                    tracks.push(track(i, "rotation", q));
                }
                self.clips.push(json!({"op": "create_clip", "id": name, "duration_s": times[end], "tracks": tracks}));
                let grounded = b.stands;
                let end = b.end(rig);
                if end.is_some() || grounded || !b.keys.is_empty() || !b.contacts.is_empty() {
                    let mut c = json!({"clip_id": name});
                    if grounded {
                        c["ground_speed"] = json!(neat(b.speed));
                    }
                    if let Some((to, turn)) = end {
                        c["end"] = json!([neat(to.x), neat(to.y), neat(to.z), neat(turn.to_degrees())]);
                    }
                    if !b.contacts.is_empty() {
                        let one = |x: &reze_creature::Contact| {
                            let path = x.path.iter().map(|(p, q)| {
                                let mut v = p.to_array().map(neat).to_vec();
                                v.extend(q.to_array().map(neat));
                                json!(v)
                            });
                            let times: Vec<f64> = x.times.iter().map(|t| neat(*t)).collect();
                            json!({"joint": x.joint, "grip": list(x.grip), "times": times, "path": path.collect::<Vec<_>>()})
                        };
                        c["contacts"] = b.contacts.iter().map(one).collect();
                    }
                    if !b.keys.is_empty() {
                        c["times"] = json!(times);
                        let keys = b.keys.iter().map(|(n, v)| {
                            let v: Vec<f64> = v.iter().map(|x| neat(*x)).collect();
                            json!({"name": n, "values": v})
                        });
                        c["keys"] = keys.collect();
                    }
                    self.clips.push(json!({"op": "rig", "cmd": {"clip": c}}));
                }
                self.names.push(name.clone());
                self.baked.push((rig.name.clone(), name.clone(), Arc::new(b)));
            }
        }
        Ok(())
    }
}

impl Run {
    /// A place whose three lengths may be formulas of the time `t`.
    fn place_over_time(&mut self, name: &str, x: &Expr, seconds: f64) -> Res<Vec<DVec3>> {
        let steps = (seconds.clamp(0.0, 600.0) * 120.0).ceil().max(240.0) as usize;
        (0..=steps)
            .map(|k| {
                let t = seconds * k as f64 / steps as f64;
                match self.eval(x, &mut vec![("t".into(), Val::Num(t, PLAIN))])? {
                    Val::Spot(p, LENGTH, _) => Ok(DVec3::from_array(p)),
                    _ => Err(format!("line {}: '{name}' should be a place such as [0cm, 1.5m + 10cm*sin(t*90deg), 20cm]", x.line)),
                }
            })
            .collect()
    }

    /// A formula of the time `t`, in seconds, worked out over the whole clip.
    fn over_time(&mut self, name: &str, x: &Expr, seconds: f64) -> Res<(String, Vec<f64>, Dim)> {
        let steps = (seconds.clamp(0.0, 600.0) * 120.0).ceil().max(240.0) as usize;
        let mut out = (name.to_string(), Vec::with_capacity(steps + 1), PLAIN);
        for k in 0..=steps {
            let t = seconds * k as f64 / steps as f64;
            match self.eval(x, &mut vec![("t".into(), Val::Num(t, PLAIN))])? {
                Val::Num(n, d) => {
                    out.1.push(n);
                    if n != 0.0 || k == 0 {
                        out.2 = d;
                    }
                }
                _ => return Err(format!("line {}: '{name}' should be a number", x.line)),
            }
        }
        Ok(out)
    }

    fn number(&mut self, x: &Expr, want: Dim, what: &str) -> Res<f64> {
        match self.eval(x, &mut Vec::new())? {
            Val::Num(n, d) if d == want || (n == 0.0 && d == PLAIN) => Ok(n),
            Val::Num(_, d) => Err(format!("line {}: {what}, not {}", x.line, dim_name(d))),
            _ => Err(format!("line {}: {what}", x.line)),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::compile;
    use reze_creature::weights::{apply_edits, validate_weights};
    use serde_json::Value;

    fn weight_cmds(cmds: &[Value]) -> Vec<&Value> {
        cmds.iter().filter(|c| c["op"] == "rig" && c["cmd"]["weight_edits"].is_object()).collect()
    }

    #[test]
    fn rz_weight_pipeline_compiles_with_skeleton() {
        let src = r#"
show cylinder(12cm, 1.0m)
  |> move(0m, 0.5m, 0m)
  |> weight_paint("arm_l", 0.9, in_ball(0.2m, 0.7m, 0m, 0.25m), mode: "set", falloff: 5cm)
  |> weight_smooth(3, 0.5)
  |> weight_limit(4, 0.01)
  |> weight_mirror()

skeleton rig on body {
  bone spine = [0cm, 10cm, 0cm] [0cm, 90cm, 0cm]
  both bone arm on spine = [4cm, 70cm, 0cm] [10cm, 70cm, 0cm]
}
"#;
        let cmds = compile(src, &[]).expect("script compiles");
        let skin_pos = cmds.iter().position(|c| c["op"] == "rig" && c["cmd"]["skin"].is_object()).expect("skin");
        let we_pos = cmds.iter().position(|c| c["op"] == "rig" && c["cmd"]["weight_edits"].is_object()).expect("weight_edits");
        assert!(we_pos > skin_pos, "weight_edits must run after skin");
        let edits = cmds[we_pos]["cmd"]["weight_edits"]["edits"].as_array().unwrap();
        assert_eq!(edits.len(), 4);
        assert_eq!(edits[0]["op"], "weight_paint");
        assert_eq!(edits[0]["bone"], "arm_l");
        assert_eq!(edits[0]["mode"], "set");
        assert_eq!(edits[0]["falloff"], 0.05);
        assert_eq!(edits[1]["op"], "weight_smooth");
        assert_eq!(edits[1]["iters"], 3);
        assert_eq!(edits[2]["op"], "weight_limit");
        assert_eq!(edits[2]["max_influences"], 4);
        assert_eq!(edits[3]["op"], "weight_mirror");
    }

    #[test]
    fn rz_weight_paint_rejects_bad_bone_and_negative_weight() {
        let bad_bone = r#"
show box(30cm, 1m, 30cm) |> move(0m, 0.5m, 0m) |> weight_paint("tail_tip", 0.5)
skeleton rig on body {
  bone spine = [0cm, 10cm, 0cm] [0cm, 90cm, 0cm]
}
"#;
        let err = compile(bad_bone, &[]).unwrap_err();
        assert!(err.contains("tail_tip"), "{err}");

        for bad in [
            r#"show box(1m,1m,1m) |> weight_paint("a", -0.2)"#,
            r#"show box(1m,1m,1m) |> weight_paint("a", 0.5, mode: "xor")"#,
            r#"show box(1m,1m,1m) |> weight_smooth(2, 1.5)"#,
            r#"show box(1m,1m,1m) |> weight_smooth(2, 0.5, kernel: "box")"#,
            r#"show box(1m,1m,1m) |> weight_limit(5, 0.01)"#,
            r#"show box(1m,1m,1m) |> weight_limit(0, 0.01)"#,
            r#"show box(1m,1m,1m) |> weight_mirror(from: "top")"#,
        ] {
            assert!(compile(bad, &[]).is_err(), "expected error for: {bad}");
        }
    }

    #[test]
    fn rz_weight_edits_require_skeleton_and_support_combined_regions() {
        let no_skel = r#"show box(1m, 1m, 1m) |> weight_smooth(2, 0.5)"#;
        let err = compile(no_skel, &[]).unwrap_err();
        assert!(err.contains("need a skeleton"), "{err}");

        let rich = r#"
let r = in_box(0m, 0m, -1m, 1m, 1m, 1m) and facing("+x", 60deg)
show box(60cm, 1m, 30cm)
  |> move(0m, 0.5m, 0m)
  |> weight_paint("arm_l", 0.8, r, mode: "add")
  |> weight_paint("arm_l", 0.3, ramp("up", 0.2m, 0.8m), mode: "max")
  |> weight_paint("arm_l", 0.9, "left", mode: "mul")
  |> weight_smooth(1, 0.4, bone: "arm_l", kernel: "uniform")
  |> weight_mirror(["arm_l", "arm_r"], from: "left")
skeleton rig on body {
  bone spine = [0cm, 10cm, 0cm] [0cm, 90cm, 0cm]
  both bone arm on spine = [5cm, 50cm, 0cm] [25cm, 50cm, 0cm]
}
"#;
        let cmds = compile(rich, &[]).expect("rich script compiles");
        assert_eq!(weight_cmds(&cmds).len(), 1);
        let edits = weight_cmds(&cmds)[0]["cmd"]["weight_edits"]["edits"].as_array().unwrap();
        assert_eq!(edits[4]["side_pairs"][0][0], "arm_l");
        assert_eq!(edits[4]["side_pairs"][0][1], "arm_r");
    }

    #[test]
    fn rz_weight_paint_applies_to_cylinder_end_to_end_via_reze_creature() {
        let src = r#"
show box(80cm, 1m, 30cm)
  |> move(0m, 0.5m, 0m)
  |> weight_paint("arm_l", 0.9, in_ball(0.3m, 0.6m, 0m, 0.2m), mode: "set")
  |> weight_smooth(2, 0.4)
  |> weight_limit(4, 0.01)
  |> weight_mirror()

skeleton rig on body {
  bone spine = [0cm, 10cm, 0cm] [0cm, 90cm, 0cm]
  both bone arm on spine = [5cm, 60cm, 0cm] [35cm, 60cm, 0cm]
}
"#;
        let cmds = compile(src, &[]).unwrap();
        let edits = weight_cmds(&cmds)[0]["cmd"]["weight_edits"]["edits"].as_array().unwrap();
        let bones = ["root", "spine", "arm_l", "arm_r"];
        let pos = [[0.3, 0.6, 0.0], [0.0, 0.6, 0.0], [-0.3, 0.6, 0.0]];
        let nrm = [[0.0, 0.0, 1.0]; 3];
        let tris = [[0, 1, 2]];
        let mut w = vec![([1, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]); 3];
        apply_edits(&pos, &nrm, &tris, &mut w, &bones, &[None, Some(0), Some(1), Some(1)], edits).unwrap();
        validate_weights(&w, 3, bones.len()).unwrap();

        let dense = |x: ([u16; 4], [f32; 4])| {
            let mut d = [0.0f32; 4];
            for k in 0..4 {
                if x.1[k] > 0.0 {
                    d[x.0[k] as usize] += x.1[k];
                }
            }
            d
        };
        let (wl, wc, wr) = (dense(w[0]), dense(w[1]), dense(w[2]));
        assert!((wl[2] - wr[3]).abs() < 1e-5, "L/R mirror mismatch: {wl:?} vs {wr:?}");
        assert!((wl[1] - wr[1]).abs() < 1e-5);
        assert!((wc[2] - wc[3]).abs() < 1e-5, "centerline mismatch: {wc:?}");
        assert!((wl[2] - 0.396).abs() < 1e-4, "left arm did not keep expected smoothed weight: {wl:?}");
    }

    #[test]
    fn rz_face_shape_and_blendshape_compile_and_animate_with_key() {
        let src = r#"
let base = sphere(12cm, 32) |> move(0m, 12cm, 0m)
let wide = base |> scale(1.12, 1.0, 1.0)
show base |> face_shape("smile", 1.0) |> face_shape("blink") |> blendshape("wide", wide)
skeleton rig on body {
  bone head = [0cm, 2cm, 0cm] [0cm, 22cm, 0cm]
}
clip expr 1s = key(smile, from: 0, to: 1)
"#;
        let cmds = compile(src, &[]).expect("face_shape script compiles");
        assert!(cmds.iter().any(|c| c["op"] == "rig" && c["cmd"]["face_shape"]["preset"] == "smile"));
        assert!(cmds.iter().any(|c| c["op"] == "rig" && c["cmd"]["face_shape"]["preset"] == "blink"));
        assert!(cmds.iter().any(|c| c["op"] == "rig" && c["cmd"]["blendshape"]["name"] == "wide"));
        assert!(cmds.iter().any(|c| c["op"] == "rig" && c["cmd"]["clip"]["clip_id"] == "expr"));
    }
}
