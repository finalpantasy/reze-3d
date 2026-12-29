//! Joints and clips of files taken in with `use` keep working wherever the shape is put.

use std::path::{Path, PathBuf};

use glam::{DQuat, DVec3};
use reze_script::compile_in;
use serde_json::Value;

/// An arm with a ram, a slide with a formula, a ball and a socket.
const ARM: &str = "
show box(40cm,10cm,40cm)
part arm at (10cm,20cm,0m) on body hinge z -10deg..80deg = box(50cm,4cm,4cm) |> move(35cm,20cm,0m)
part tube at (0m,0m,10cm) on body hinge z = cylinder(2cm,20cm) |> move(0m,10cm,10cm)
part rod at (30cm,20cm,0m) on arm hinge z = cylinder(1cm,20cm) |> move(30cm,20cm,10cm)
part head at (60cm,20cm,0m) on arm ball = sphere(5cm) |> move(60cm,20cm,0m)
part bolt at (-20cm,10cm,0m) on body slide x 0cm..5cm = box(10cm,2cm,2cm) |> move(-20cm,10cm,0m)
ram tube rod
drive bolt = remap(arm, 0deg, 60deg, 0cm, 4cm)
socket tip at (60cm,20cm,0m) on arm
clip lift(2s) { arm 0s: 0deg, 2s: 60deg
  head 0s: (0deg,0deg,0deg), 2s: (30deg,20deg,10deg) }
";

fn dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("motion_files").join(name);
    std::fs::create_dir_all(&d).unwrap();
    for (n, text) in files {
        std::fs::write(d.join(n), text).unwrap();
    }
    d
}
fn run(name: &str, script: &str) -> Result<Vec<Value>, String> {
    let d = dir(name, &[("arm.rz", ARM), ("cart.rz", CART)]);
    Ok(compile_in(script, &[], &d)?.commands)
}
/// A file that itself uses a file with joints, and adds a wheel.
const CART: &str = "
use \"arm.rz\" as tool
show box(1m,10cm,1m)
show tool |> rotate_y(90deg) |> move(0m,30cm,0m)
part wheel at (0m,0m,60cm) on body spin z = cylinder(20cm,5cm) |> rotate_x(90deg) |> move(0m,0m,60cm)
clip go(1s) loop { wheel 0s: 0deg, 1s: 360deg }
";

fn vec3(v: &Value) -> DVec3 {
    DVec3::from_array([0, 1, 2].map(|k| v[k].as_f64().unwrap_or(0.0)))
}
fn quat(v: &Value) -> DQuat {
    DQuat::from_array([0, 1, 2, 3].map(|k| v[k].as_f64().unwrap()))
}
fn node<'a>(out: &'a [Value], id: &str) -> &'a Value {
    out.iter().find(|c| c["op"] == "create_node" && c["id"] == id).unwrap_or_else(|| {
        panic!("no part {id} in {:?}", out.iter().filter(|c| c["op"] == "create_node").map(|c| c["id"].to_string()).collect::<Vec<_>>())
    })
}
fn clip<'a>(out: &'a [Value], id: &str) -> &'a Value {
    out.iter().find(|c| c["op"] == "create_clip" && c["id"] == id).unwrap_or_else(|| panic!("no clip {id}"))
}
/// Rest place of a part, and where the clip has it at the end: `(point, turn)`.
fn ends(out: &[Value], name: &str, part: &str) -> [(DVec3, DQuat); 2] {
    [false, true].map(|play| {
        let (mut p, mut q) = (DVec3::ZERO, DQuat::IDENTITY);
        let mut id = part.to_string();
        loop {
            let n = node(out, &id);
            let mut at = vec3(&n["translation"]);
            let mut turn = if n["rotation"].is_array() { quat(&n["rotation"]) } else { DQuat::IDENTITY };
            for t in clip(out, name)["tracks"].as_array().unwrap().iter().filter(|t| play && t["node_id"] == id.as_str()) {
                let last = &t["keyframes"].as_array().unwrap().last().unwrap()["value"];
                match t["path"].as_str().or(t["property"].as_str()).unwrap() {
                    "rotation" => turn = quat(last),
                    _ => at = vec3(last),
                }
            }
            p = at + turn * p;
            q = turn * q;
            match n["parent"].as_str() {
                Some(up) if !up.is_empty() => id = up.into(),
                _ => return (p, q),
            }
        }
    })
}

/// The movement of every part, rest to end, must be the original one seen through `m`.
fn follows(out: &[Value], (alias, after): (&str, &str), clip: &str, m: impl Fn(DVec3) -> DVec3) {
    let own = run("own", ARM).unwrap();
    for part in ["arm", "tube", "rod", "head", "bolt"] {
        let [(p0, _), (p1, q1)] = ends(&own, "lift", part);
        let [(a0, _), (a1, r1)] = ends(out, clip, &format!("{alias}{part}{after}"));
        // three points fixed to the part
        for d in [DVec3::ZERO, DVec3::X * 0.3, DVec3::new(0.1, -0.2, 0.4)] {
            let want = m(p1 + q1 * d);
            let got = a1 + r1 * (m(p0 + d) - a0);
            assert!((want - got).length() < 2e-5, "{part}: {got} not {want}");
        }
    }
    let tip = |out: &[Value], id: &str| ends(out, "x", id)[0].0;
    let mut a = own.clone();
    let mut b = out.to_vec();
    a.push(serde_json::json!({"op": "create_clip", "id": "x", "tracks": []}));
    b.push(serde_json::json!({"op": "create_clip", "id": "x", "tracks": []}));
    assert!((m(tip(&a, "tip")) - tip(&b, &format!("{alias}tip{after}"))).length() < 1e-6);
}

#[test]
fn a_moved_turned_and_scaled_copy_moves_the_same_way() {
    let s = "use \"arm.rz\"\nshow arm |> scale(2) |> rotate_y(90deg) |> move(1m,2m,3m)";
    let out = run("moved", s).unwrap();
    follows(&out, ("", ""), "lift", |p| DQuat::from_rotation_y(90f64.to_radians()) * (p * 2.0) + DVec3::new(1.0, 2.0, 3.0));
}

#[test]
fn a_mirrored_copy_moves_like_a_reflection() {
    let out = run("mirrored", "use \"arm.rz\" as left\nshow left |> move(1m,0m,0m) |> mirror(\"x\")").unwrap();
    follows(&out, ("left_", "_2"), "left_lift", |p| DVec3::new(-p.x - 1.0, p.y, p.z));
    follows(&out, ("left_", ""), "left_lift", |p| p + DVec3::X);
}

#[test]
fn both_halves_of_a_mirrored_pair_play_in_one_clip() {
    let out = run("pair", "use \"arm.rz\"\nlet one = arm |> move(1m,0m,0m)\nshow one |> mirror(\"x\")").unwrap();
    follows(&out, ("", ""), "lift", |p| p + DVec3::X);
    assert_eq!(out.iter().filter(|c| c["op"] == "create_clip").count(), 1);
    for part in ["arm_2", "rod_2", "bolt_2", "tip_2"] {
        node(&out, part);
    }
    let tracks = clip(&out, "lift")["tracks"].as_array().unwrap().len();
    assert_eq!(tracks, 10);
}

#[test]
fn joints_come_through_a_file_that_uses_a_file() {
    let out = run("nested", "use \"cart.rz\"\nshow cart |> move(5m,0m,0m)").unwrap();
    follows(&out, ("tool_", ""), "tool_lift", |p| DQuat::from_rotation_y(90f64.to_radians()) * p + DVec3::new(5.0, 0.3, 0.0));
    let [(a, _), _] = ends(&out, "go", "wheel");
    assert!((a - DVec3::new(5.0, 0.0, 0.6)).length() < 1e-9);
}

#[test]
fn a_shape_on_a_moving_part_rides_along() {
    let s = "use \"arm.rz\"\nshow box(1m,1m,1m)\npart turret at (0m,1m,0m) on body spin y = arm |> move(0m,1m,0m)";
    let out = run("ride", s).unwrap();
    assert_eq!(node(&out, "arm")["parent"], "turret");
    follows(&out, ("", ""), "lift", |p| p + DVec3::Y);
}

#[test]
fn the_script_can_drive_a_part_it_took_in() {
    let s = "use \"arm.rz\" as a\nshow a\npart dial at (0m,0m,0m) on body spin z = box(1cm,1cm,9cm)
        drive a_arm = dial / 2
        clip turn(1s) { dial 0s: 0deg, 1s: 90deg }";
    let out = run("driven", s).unwrap();
    let [_, (_, q)] = ends(&out, "turn", "a_arm");
    assert!((q.to_axis_angle().1.to_degrees() - 45.0).abs() < 1e-3);
    // the file's own formula reads the arm in turn
    let bolt = clip(&out, "turn")["tracks"].as_array().unwrap().iter().find(|t| t["node_id"] == "a_bolt").unwrap();
    let last = vec3(&bolt["keyframes"].as_array().unwrap().last().unwrap()["value"]);
    assert!((last.x - (-0.2 + 0.03)).abs() < 1e-5, "{last}");
}

#[test]
fn a_clip_of_the_script_replaces_the_one_it_took_in() {
    let s = "use \"arm.rz\"\nshow arm\nclip lift(1s) { arm 0s: 0deg, 1s: 30deg }";
    let out = run("replaced", s).unwrap();
    let [_, (_, q)] = ends(&out, "lift", "arm");
    assert!((q.to_axis_angle().1.to_degrees() - 30.0).abs() < 1e-3);
}

#[test]
fn what_joints_cannot_follow_is_said() {
    for (n, s) in [("bend", "twist(20deg/1m)"), ("squash", "scale(1,2,1)")] {
        let e = run(n, &format!("use \"arm.rz\"\nshow arm |> {s}")).unwrap_err();
        assert!(e.starts_with("line 2") && e.contains("still()"), "{e}");
        let out = run(n, &format!("use \"arm.rz\"\nshow arm |> still() |> {s}")).unwrap();
        assert!(out.iter().all(|c| c["op"] != "create_clip"));
    }
}
