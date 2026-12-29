//! Follow-through: a springy part (antenna, mirror) lags behind the motion of what carries it.
//! It works on the plain Reze commands: it reads the nodes and the clip, and adds one rotation
//! track for the springy node.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::{Rotation, Vector};

fn numbers<const N: usize>(v: &Value) -> Option<[f32; N]> {
    let a = v.as_array()?;
    if a.len() != N {
        return None;
    }
    let mut out = [0.0; N];
    for (o, x) in out.iter_mut().zip(a) {
        *o = x.as_f64()? as f32;
    }
    Some(out)
}

/// Value of a track at time `t`.
fn sample(track: &Value, t: f32) -> Option<Vec<f32>> {
    let keys = track["keyframes"].as_array()?;
    let value = |k: &Value| -> Option<Vec<f32>> {
        k["value"].as_array()?.iter().map(|x| x.as_f64().map(|x| x as f32)).collect()
    };
    let time = |k: &Value| k["time_s"].as_f64().unwrap_or(0.0) as f32;
    let next = keys.iter().position(|k| time(k) >= t).unwrap_or(keys.len().checked_sub(1)?);
    let b = value(&keys[next])?;
    if next == 0 || time(&keys[next]) <= t {
        return Some(b);
    }
    let a = value(&keys[next - 1])?;
    let s = (t - time(&keys[next - 1])) / (time(&keys[next]) - time(&keys[next - 1]));
    if track["path"] == "axis_angle" {
        // Interpolate the rotations, not the four axis/angle components.
        let rotation = |v: &[f32]| {
            let &[x, y, z, angle] = v else { return None };
            Some(Rotation::from_axis_angle(Vector::new(x, y, z).try_normalize()?, angle))
        };
        let (axis, angle) = rotation(&a)?.slerp(rotation(&b)?, s).to_axis_angle();
        return Some(vec![axis.x, axis.y, axis.z, angle]);
    }
    if track["path"] == "rotation" {
        let rotation = |v: &[f32]| {
            let &[x, y, z, w] = v else { return None };
            Some(Rotation::from_xyzw(x, y, z, w).normalize())
        };
        let q = rotation(&a)?.slerp(rotation(&b)?, s);
        return Some(vec![q.x, q.y, q.z, q.w]);
    }
    Some(a.iter().zip(&b).map(|(a, b)| a + (b - a) * s).collect())
}

#[test]
fn opposite_small_axis_angles_pass_through_identity() {
    let track = json!({"path":"axis_angle","keyframes":[
        {"time_s":0,"value":[1,0,0,-1.25]},
        {"time_s":1,"value":[1,0,0, 1.25]}
    ]});
    let mid = sample(&track, 0.5).unwrap();
    assert!(mid[3].abs() < 1e-5);
}

/// Carries out one `{"op":"spring",...}` command by changing its clip in `commands`.
/// Fields: clip, node, length (m), rate (swings per second), damping 0..1, up [x,y,z].
pub fn apply(commands: &mut [Value], spring: &Value) -> Result<(), String> {
    let text = |k: &str| spring[k].as_str().ok_or(format!("spring needs \"{k}\""));
    let (clip_id, node) = (text("clip")?, text("node")?);
    let length = spring["length"].as_f64().unwrap_or(0.5).max(0.01) as f32;
    let rate = spring["rate"].as_f64().unwrap_or(2.5).clamp(0.1, 30.0) as f32;
    let damping = spring["damping"].as_f64().unwrap_or(0.12).clamp(0.01, 1.0) as f32;
    let up = Vector::from_array(numbers::<3>(&spring["up"]).unwrap_or([0.0, 1.0, 0.0]))
        .try_normalize()
        .ok_or("spring: \"up\" must not be zero")?;

    let mut nodes: HashMap<&str, (Option<&str>, Vector)> = HashMap::new();
    for c in commands.iter().filter(|c| c["op"] == "create_node") {
        let at = numbers::<3>(&c["translation"]).unwrap_or([0.0; 3]);
        nodes.insert(
            c["id"].as_str().unwrap_or(""),
            (c["parent"].as_str(), Vector::from_array(at)),
        );
    }
    let mut chain = Vec::new();
    let mut at = Some(node);
    while let Some(id) = at {
        let (parent, local) = nodes.get(id).ok_or(format!("spring: there is no part '{id}'"))?;
        chain.push((id.to_string(), *local));
        at = *parent;
        if chain.len() > 100 {
            return Err("spring: parts form a loop".into());
        }
    }
    let k = commands
        .iter()
        .position(|c| c["op"] == "create_clip" && c["id"] == clip_id)
        .ok_or(format!("spring: there is no clip '{clip_id}' before this line"))?;
    let duration = commands[k]["duration_s"].as_f64().ok_or("spring: the clip needs duration_s")? as f32;
    let tracks = commands[k]["tracks"].as_array().cloned().ok_or("spring: the clip needs tracks")?;
    let find = |id: &str, path: &str| tracks.iter().find(|t| t["node_id"] == id && t["path"] == path);
    if find(node, "rotation").is_some() || find(node, "axis_angle").is_some() {
        return Err(format!("spring: the clip already turns '{node}'"));
    }
    // This runs on raw commands before scene validation. Check every key
    // up front since interpolation zips to the shorter of its two inputs.
    for track in &tracks {
        let width = match track["path"].as_str() {
            Some("translation") => 3,
            Some("rotation" | "axis_angle") => 4,
            _ => continue,
        };
        let keys = track["keyframes"].as_array().ok_or("spring: missing keyframes")?;
        for key in keys {
            let values = key["value"].as_array().ok_or("spring: missing key value")?;
            if values.len() != width || values.iter().any(|v| !v.as_f64().is_some_and(|x| (x as f32).is_finite())) {
                return Err(format!("spring: expected {width} finite keyframe values"));
            }
        }
    }
    let loops = tracks.iter().all(|t| sample(t, 0.0).zip(sample(t, duration)).is_some_and(|(a, b)| {
        a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 1e-3)
    }));

    // world pose of the springy node's parent and pivot at time t
    let pose = |t: f32| -> (Vector, Rotation) {
        let (mut at, mut turn) = (Vector::ZERO, Rotation::IDENTITY);
        for (i, (id, rest)) in chain.iter().enumerate().rev() {
            let moved = find(id, "translation")
                .and_then(|tr| sample(tr, t))
                .map(|v| Vector::new(v[0], v[1], v[2]))
                .unwrap_or(*rest);
            at += turn * moved;
            if i == 0 {
                break;
            }
            if let Some(q) = find(id, "rotation").and_then(|tr| sample(tr, t)) {
                turn *= Rotation::from_xyzw(q[0], q[1], q[2], q[3]).normalize();
            } else if let Some(a) = find(id, "axis_angle").and_then(|tr| sample(tr, t)) {
                let axis = Vector::new(a[0], a[1], a[2]).try_normalize().unwrap_or(Vector::Y);
                turn *= Rotation::from_axis_angle(axis, a[3]);
            }
        }
        (at, turn)
    };

    let dt = 1.0 / 240.0;
    let steps = (duration / dt).round().max(4.0) as usize;
    let omega = std::f32::consts::TAU * rate;
    let (p, r) = pose(0.0);
    let mut tip = p + r * up * length;
    let mut vel = Vector::ZERO;
    let mut target = tip;
    let passes = if loops { 6 } else { 1 };
    let mut keys: Vec<(f32, Rotation)> = Vec::new();
    for pass in 0..passes {
        for i in 0..=steps {
            // At i == 0 the previous pass already reached this instant.
            // Record it on the final pass. Only i > 0 advances the state.
            let t = duration * i as f32 / steps as f32;
            let (p, r) = pose(t);
            let goal = p + r * up * length;
            let goal_vel = (goal - target) / (duration / steps as f32);
            target = goal;
            if i > 0 {
                // damped against the carrier's motion, so steady travel does not bend it
                vel += ((goal - tip) * (omega * omega) + (goal_vel - vel) * (2.0 * damping * omega)) * dt;
                tip += vel * dt;
                tip = p + (tip - p).try_normalize().unwrap_or(r * up) * length;
            }
            if pass == passes - 1 && (i % 4 == 0 || i == steps) {
                let local = r.inverse() * (tip - p).normalize_or_zero();
                keys.push((t, Rotation::from_rotation_arc(up, local)));
            }
        }
    }
    if loops {
        // the first key of the last pass and its end are the same moment
        let (start, end) = (keys.first().map(|k| k.1), keys.last().map(|k| k.1));
        if let (Some(start), Some(end)) = (start, end) {
            let gap = start * end.inverse();
            for (t, q) in &mut keys {
                *q = Rotation::IDENTITY.slerp(gap, *t / duration) * *q;
            }
            if let Some(last) = keys.last_mut() {
                last.1 = start;
            }
        }
    }
    let keys: Vec<Value> = keys
        .iter()
        .map(|(t, q)| json!({"time_s": *t as f64, "value": [q.x, q.y, q.z, q.w]}))
        .collect();
    commands[k]["tracks"]
        .as_array_mut()
        .expect("checked above")
        .push(json!({"node_id": node, "path": "rotation", "keyframes": keys}));
    Ok(())
}
