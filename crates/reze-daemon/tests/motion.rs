//! `reze make` and `reze check` on moving models, through the real program.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn dir(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("motion").join(name);
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn check(name: &str, script: &str) -> Value {
    let d = dir(name);
    let (rz, glb) = (d.join("m.rz"), d.join("m.glb"));
    std::fs::write(&rz, script).unwrap();
    let reze = env!("CARGO_BIN_EXE_reze");
    let made = Command::new(reze).args(["make", rz.to_str().unwrap(), "-o", glb.to_str().unwrap(), "--no-check"]).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let r = Command::new(reze).args(["check", glb.to_str().unwrap(), "--json"]).output().unwrap();
    let v: Value = serde_json::from_slice(&r.stdout).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&r.stderr)));
    assert_eq!(r.status.code(), Some(if v["ok"] == true { 0 } else { 1 }));
    v
}
fn demo(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/motion").join(name)).unwrap()
}
/// The finding of this kind between these parts.
fn find<'a>(v: &'a Value, kind: &str, a: &str, b: &str) -> &'a Value {
    v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["kind"] == kind && ((f["a"] == a && f["b"] == b) || (f["a"] == b && f["b"] == a)))
        .unwrap_or_else(|| panic!("no {kind} {a}/{b} in {v:#}"))
}
fn broken(name: &str, from: &str, to: &str) -> String {
    let s = demo(name);
    assert!(s.contains(from), "the demo changed: {from}");
    s.replace(from, to)
}

#[test]
fn the_demos_are_clean() {
    // the steam engine takes in its side gear from a second file
    std::fs::write(dir("steam_rods.rz").join("rod_side.rz"), demo("rod_side.rz")).unwrap();
    for name in ["landing_gear.rz", "digger_arm.rz", "work_lamp.rz", "gear_bay.rz", "steam_rods.rz"] {
        let v = check(name, &demo(name));
        assert_eq!((&v["errors"], &v["warnings"]), (&0.into(), &0.into()), "{v:#}");
    }
}

#[test]
fn a_blade_that_flashes_through_a_plate_is_caught() {
    // 3 mm blade, 3 mm plate, 40 m in 0.2 s: they meet for 30 microseconds
    let s = "show box(1m, 3mm, 1m) + (box(5cm, 5cm, 41m) |> move(2m, 0m, 0m)) + (box(2m,2cm,2cm) |> move(1m,-1cm,0m))
part blade at (0m, 20m, 0m) slide y = box(50cm, 3mm, 50cm) |> move(0m, 20m, 0m)
clip fall(0.2s) { blade 0s: 0m, 0.2s: 0m - 41m }";
    let v = check("blade", s);
    let f = find(&v, "crossing", "blade", "body");
    let t = f["time_s"].as_f64().unwrap();
    assert!((t - 20.0 / 41.0 * 0.2).abs() < 1e-3, "{f:#}");
    // the same blade that stops 2 mm short is fine
    let v = check("short", &s.replace("0m - 41m", "0m - 19.995m"));
    assert!(v["findings"].as_array().unwrap().iter().all(|f| f["kind"] != "crossing" && f["kind"] != "unproven"), "{v:#}");
}

#[test]
fn a_door_swinging_into_a_post_is_timed_and_measured() {
    // the door edge reaches the post at 90 degrees less half its thickness
    let s = "show box(10cm, 1m, 10cm) + (box(3m, 5cm, 3m) |> move(0m, -52cm, 0m)) + (box(10cm, 1m, 10cm) |> move(10cm, 0m, 60cm))
part door at (12cm, 0m, 0m) on body hinge y 0deg..80deg = box(1m, 90cm, 4cm) |> move(64cm, 0m, 0m)
clip open(1s) { door 0s: 0deg, 1s: -90deg }";
    let v = check("door", s);
    let f = find(&v, "crossing", "door", "body");
    assert_eq!(f["clip"], "open");
    let (t, deep) = (f["time_s"].as_f64().unwrap(), f["depth_mm"].as_f64().unwrap());
    assert!(t > 0.92 && t < 0.96, "{f:#}");
    assert!(deep > 10.0 && deep < 60.0, "{f:#}");
    let l = find(&v, "limit", "door", "body");
    assert!(l["time_s"].as_f64().unwrap() < 0.01, "{l:#}");
}

#[test]
fn floating_parts_and_loose_bits_are_named() {
    let v = check("floating", "show box(1m,1m,1m) + (sphere(5cm) |> move(0m, 80cm, 0m))
part lamp at (0m, 2m, 0m) on body hinge x = box(10cm,10cm,10cm) |> move(0m, 2m, 0m)");
    let f = v["findings"].as_array().unwrap();
    let lamp = f.iter().find(|f| f["kind"] == "floating").unwrap();
    assert_eq!(lamp["a"], "lamp");
    let ball = f.iter().find(|f| f["kind"] == "loose").unwrap();
    assert!((ball["depth_mm"].as_f64().unwrap() - 250.0).abs() < 1.0, "{ball:#}");
}

#[test]
fn a_solid_pin_needs_leave_to_sit_in_its_hole() {
    let s = |within: &str| format!("show box(20cm,20cm,20cm)\npart arm at (0m, 0m, 0m) on body spin x{within} = cylinder(3cm, 1m) |> rotate_z(-90deg)");
    let v = check("pin", &s(""));
    let f = find(&v, "crossing", "arm", "body");
    assert!(f["clip"].is_null() && f["fix"].as_str().unwrap().contains("within"), "{f:#}");
    let v = check("pin_ok", &s(" within 4cm"));
    assert_eq!(v["ok"], true, "{v:#}");
    // it is let through, but still told
    let told = v["allowed_overlaps"][0].as_str().unwrap();
    assert!(told.contains("arm") && told.contains("mm deep"), "{told}");
}

#[test]
fn hand_written_clips_that_pull_a_joint_apart_are_caught() {
    let v = check("pull", "show box(20cm,20cm,20cm)
part arm at (0m, 10cm, 0m) on body hinge x = box(4cm, 30cm, 4cm) |> move(0m, 25cm, 0m)
@ {\"op\":\"create_clip\",\"id\":\"bad\",\"duration_s\":1,\"tracks\":[{\"node_id\":\"arm\",\"path\":\"translation\",\"keyframes\":[{\"time_s\":0,\"value\":[0,0.1,0]},{\"time_s\":1,\"value\":[0,0.2,0]}]}]}");
    let f = find(&v, "joint", "arm", "body");
    assert!((f["depth_mm"].as_f64().unwrap() - 100.0).abs() < 0.1, "{f:#}");
}

#[test]
fn a_loop_that_jumps_is_caught() {
    let v = check("loop", "show box(20cm,20cm,20cm)
part arm at (0m, 10cm, 0m) on body spin y = box(6cm, 30cm, 4cm) |> move(0m, 25cm, 0m)
clip run(1s) loop { arm 0s: 0deg, 1s: 90deg }");
    assert_eq!(v["findings"][0]["kind"], "loop", "{v:#}");
}

#[test]
fn doors_that_close_too_early_are_caught() {
    let s = broken("landing_gear.rz", "3.8s: 0deg, 5.6s: -90deg smooth", "0.6s: 0deg, 2s: -90deg smooth");
    let v = check("gear_bad", &s);
    let f = find(&v, "crossing", "door_l", "leg");
    assert_eq!(f["clip"], "retract");
    // the doors are shut by 2 s, the leg passes the skin line well before it is up at 3.6 s
    let t = f["time_s"].as_f64().unwrap();
    assert!(t > 0.6 && t < 2.0, "{f:#}");
    find(&v, "crossing", "door_r", "wheels");
}

#[test]
fn a_bucket_curled_too_far_is_caught() {
    let s = broken("digger_arm.rz", "3.5s: 45deg smooth", "3.5s: 78deg smooth");
    let v = check("dig_bad", &s);
    let f = find(&v, "crossing", "stick", "bucket_rod");
    let (t, w) = (f["time_s"].as_f64().unwrap(), f["worst_time_s"].as_f64().unwrap());
    // clean at the 45 degrees of the good clip, worst near the full curl at 3.5 s
    assert!(t > 2.5 && t < 3.5 && (w - 3.5).abs() < 0.1, "{f:#}");
    assert!(f["depth_mm"].as_f64().unwrap() > 10.0);
    find(&v, "limit", "bucket_tube", "bucket_rod");
}

#[test]
fn the_clip_in_the_file_holds_the_scripted_angles() {
    let d = dir("numbers");
    let (rz, glb) = (d.join("m.rz"), d.join("m.glb"));
    std::fs::write(&rz, demo("landing_gear.rz")).unwrap();
    // the check runs by itself after make
    let r = Command::new(env!("CARGO_BIN_EXE_reze")).args(["make", rz.to_str().unwrap(), "-o", glb.to_str().unwrap()]).output().unwrap();
    assert!(r.status.success() && String::from_utf8_lossy(&r.stderr).contains("check: clean"));
    let b = std::fs::read(&glb).unwrap();
    let n = u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize;
    let root: Value = serde_json::from_slice(&b[20..20 + n]).unwrap();
    let floats = |acc: &Value| -> Vec<f32> {
        let a = &root["accessors"][acc.as_u64().unwrap() as usize];
        let v = &root["bufferViews"][a["bufferView"].as_u64().unwrap() as usize];
        let at = 28 + n + (a["byteOffset"].as_u64().unwrap_or(0) + v["byteOffset"].as_u64().unwrap_or(0)) as usize;
        let k = a["count"].as_u64().unwrap() as usize * match a["type"].as_str().unwrap() { "SCALAR" => 1, "VEC3" => 3, _ => 4 };
        (0..k).map(|i| f32::from_le_bytes(b[at + i * 4..at + i * 4 + 4].try_into().unwrap())).collect()
    };
    let clip = root["animations"].as_array().unwrap().iter().find(|a| a["name"] == "retract").unwrap();
    let last = |part: &str| {
        let c = clip["channels"].as_array().unwrap().iter().find(|c| root["nodes"][c["target"]["node"].as_u64().unwrap() as usize]["name"] == part).unwrap();
        assert_eq!(c["target"]["path"], "rotation");
        let s = &clip["samplers"][c["sampler"].as_u64().unwrap() as usize];
        (*floats(&s["input"]).last().unwrap(), floats(&s["output"]).split_off(floats(&s["output"]).len() - 4))
    };
    let h = std::f32::consts::FRAC_1_SQRT_2;
    let same = |a: &[f32], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4);
    let (leg, door, other) = (last("leg"), last("door_l"), last("door_r"));
    assert!(leg.0 == 6.0 && same(&leg.1, [h, 0.0, 0.0, h]), "{leg:?}");
    assert!(same(&door.1, [0.0, 0.0, -h, h]) && same(&other.1, [0.0, 0.0, h, h]), "{door:?} {other:?}");
}

#[test]
fn a_truck_made_of_part_files_keeps_its_doors() {
    let d = dir("truck");
    let write = |n: &str, s: &str| std::fs::write(d.join(n), s).unwrap();
    // a cab open at both sides, with one door hung on its front post
    write("door.rz", "show box(6cm,1m,6cm) |> move(0m,50cm,0m)
part leaf at (0m,0m,6cm) on body hinge y -70deg..0deg within 6cm = box(80cm,90cm,3cm) |> move(42cm,50cm,4.5cm)
clip open(2s) { leaf 0s: 0deg, 2s: -60deg }");
    write("wheel.rz", "show cylinder(6cm,30cm) |> rotate_x(90deg)
part tire at (0m,0m,0m) on body spin z within 9cm = cylinder(28cm,20cm) |> rotate_x(90deg) |> move(0m,0m,10cm)
clip roll(1s) loop { tire 0s: 0deg, 1s: -360deg }");
    let truck = "use \"door.rz\"
use \"wheel.rz\"
let side = (door |> move(60cm,70cm,60cm)) + (wheel |> move(1m,45cm,60cm)) + (wheel |> move(-1m,45cm,60cm))
show box(3m,20cm,126cm) |> move(0m,60cm,0m)
show side |> mirror(\"z\")";
    let v = check("truck", truck);
    assert_eq!((&v["errors"], &v["warnings"]), (&0.into(), &0.into()), "{v:#}");
    let glb = std::fs::read(d.join("m.glb")).unwrap();
    let n = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let json: Value = serde_json::from_slice(&glb[20..20 + n]).unwrap();
    let clips: Vec<(&str, usize)> =
        json["animations"].as_array().unwrap().iter().map(|a| (a["name"].as_str().unwrap(), a["channels"].as_array().unwrap().len())).collect();
    assert_eq!(clips, [("open", 2), ("roll", 4)]);

    // a post in the way of the mirrored door only
    let v = check("truck", &format!("{truck}\nshow box(10cm,2m,10cm) |> move(90cm,1.2m,-1.1m)"));
    let hit = find(&v, "crossing", "leaf_2", "body");
    assert_eq!(hit["clip"], "open", "{hit}");
    // a door left out leaves nothing behind
    let v = check("truck", &truck.replace("side |>", "side |> without(\"leaf\") |>"));
    assert_eq!((&v["errors"], &v["warnings"]), (&0.into(), &0.into()), "{v:#}");
}

const CRAWLER: &str = "show box(1.4m,14cm,30cm) + (cylinder(3cm,60cm) |> rotate_x(90deg) |> move(-50cm,0m,-30cm)) + (cylinder(3cm,60cm) |> rotate_x(90deg) |> move(50cm,0m,-30cm))
part drum at (-50cm,0m,0m) on body spin z within 5cm = cylinder(19.7cm,10cm) |> rotate_x(90deg) |> move(-50cm,0m,20cm)
part idler at (50cm,0m,0m) on body spin z within 5cm = cylinder(19.7cm,10cm) |> rotate_x(90deg) |> move(50cm,0m,20cm)
track belt on body z round (-50cm,0m,0m) 20cm, (50cm,0m,0m) 20cm links 50 = box(6.4cm,2cm,12cm) |> move(0m,1cm,-25cm)
drive belt = rack(drum, 20cm)
drive idler = drum
clip go(1s) loop { drum 0rad -> 4*belt_pitch/20cm*1rad }
";

#[test]
fn a_crawler_track_loops_cleanly_and_a_stone_in_it_is_found() {
    let v = check("crawler", CRAWLER);
    assert_eq!((&v["errors"], &v["warnings"]), (&0.into(), &0.into()), "{v:#}");
    let v = check("crawler_stone", &format!("{CRAWLER}show box(4cm,4cm,40cm) |> move(0m,-23cm,10cm)"));
    assert!(v["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "crossing" && f["a"].as_str().unwrap().starts_with("belt_") | f["b"].as_str().unwrap_or("").starts_with("belt_")), "{v:#}");
    let v = check("crawler_jump", &CRAWLER.replace("4*belt_pitch", "4.5*belt_pitch"));
    assert!(v["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "loop"), "{v:#}");
}

#[test]
fn a_bending_body_is_checked_against_itself_and_stiff_parts() {
    // a trunk with an arm on each side that swings to and fro, and a bar held out in front
    let s = |swing: &str, post: &str| {
        format!("show box(16cm,1m,16cm,8) |> move(0m,50cm,0m)
let arm = (box(30cm,6cm,6cm,8) |> move(20cm,90cm,0m)) + (box(6cm,60cm,6cm,12) |> move(32cm,63cm,0m))
show arm |> mirror(\"x\")
show (box(6cm,6cm,12cm,4) |> move(0m,45cm,12cm)) + (box(50cm,6cm,6cm,8) |> move(15cm,45cm,17cm))
part post = box(10cm,1m,4cm) |> move(-32cm,50cm,{post})
skeleton man on body {{
  chain spine 2 = [0cm,20cm,0cm] [0cm,95cm,0cm]
  both chain arm = [10cm,90cm,0cm] [32cm,90cm,0cm] [32cm,40cm,0cm]
  bone bar on spine = [0cm,45cm,8cm] [0cm,45cm,18cm]
}}
clip wave 2s = sway(arm, up: {swing})")
    };
    let v = check("skin_ok", &s("3deg", "20cm"));
    let bends = |v: &Value| -> Vec<Value> { v["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "crossing" && f["clip"] == "wave").cloned().collect() };
    assert!(bends(&v).is_empty() && v["not_checked"].as_array().unwrap().is_empty() && v["bones"].as_u64().unwrap() > 4, "{v:#}");
    let v = check("skin_post", &s("30deg", "14cm"));
    let hit = bends(&v);
    assert!(hit.iter().any(|f| f["b"].as_str().unwrap().starts_with("post") && f["depth_mm"].as_f64().unwrap() < 60.0 && f["severity"] == "error" && f["a"].as_str().unwrap().starts_with("arm")), "{v:#}");
    // `touch` says it is meant to
    let v = check("skin_touch", &(s("30deg", "14cm") + "\ntouch body post"));
    assert!(!bends(&v).iter().any(|f| f["b"] == "post"), "{v:#}");
    let v = check("skin_far", &(s("30deg", "14cm") + "\ntouch body post near (-32cm,5cm,14cm) within 5cm"));
    assert!(bends(&v).iter().any(|f| f["b"] == "post"), "{v:#}");
    let v = check("skin_self", &s("30deg", "90cm"));
    assert!(bends(&v).iter().any(|f| f["severity"] == "warning" && f["b"].as_str().unwrap() != "post"), "{v:#}");
}

#[test]
fn guide_and_examples_answer_on_the_command_line() {
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_reze")).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    let front = run(&["guide"]);
    for topic in ["looks", "organic", "motion", "placing", "parts", "surfaces", "modifiers", "materials", "creatures", "physics"] {
        assert!(front.contains(&format!("`{topic}`")) || front.contains(&format!("guide {topic}`")), "{topic} is not on the front page");
        assert!(run(&["guide", topic]).len() > 500, "{topic}");
    }
    assert!(run(&["guide", "motion"]).contains("clip "));
    assert!(run(&["examples", "stool"]).contains("show "));
}

#[test]
fn a_folded_tube_is_told() {
    let rz = dir("folded").join("m.rz");
    std::fs::write(&rz, "show tube(4mm, 12mm, -6cm,13.1cm,0m, -6cm,13.45cm,0m, 6cm,13.45cm,0m, 6cm,13.1cm,0m)").unwrap();
    let made = Command::new(env!("CARGO_BIN_EXE_reze")).args(["make", rz.to_str().unwrap(), "-o", rz.with_extension("glb").to_str().unwrap()]).output().unwrap();
    let said = String::from_utf8_lossy(&made.stderr);
    assert!(!made.status.success() && said.contains("too short for the bend"), "{said}");
    let v = check("straight", "show tube(4mm, 12mm, -6cm,10cm,0m, -6cm,13.45cm,0m, 6cm,13.45cm,0m, 6cm,10cm,0m)");
    assert_eq!(v["warnings"], 0, "{v:#}");
}

#[test]
fn a_part_exactly_two_mm_away_is_attached() {
    let floats = |high: &str| {
        let v = check(&format!("exact{high}"), &format!("show box(20cm,40cm,20cm)\npart lid at (0m, 20cm, -10cm) on body hinge x -100deg..0deg = box(20cm,1cm,20cm) |> move(0m,{high}mm,0m)\n"));
        v["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "floating")
    };
    assert!(!floats("207"));
    assert!(floats("208"));
}

/// The wheel sits 7.4 mm above its column; its rim is 11 cm from anything, which is not the gap.
#[test]
fn a_loose_piece_is_measured_from_all_of_it() {
    let v = check(
        "steering",
        "let column = tube(0.028m, 0.04m, 0m,0.82m,0.14m, 0m,1.19m,-0.03m)
let w = torus(0.155m, 0.018m, 48, 12) + (cylinder(0.04m, 0.03m) |> move(y: -0.015m)) + (for i in 0..3: box(0.155m, 0.012m, 0.022m) |> move(x: 0.0775m) |> rotate_y(i*120deg + 90deg))
show column + (w |> rotate_x(-28deg) |> move(0m, 1.21m, -0.04m)) + (box(60cm,20cm,60cm) |> move(0m,0.80m,0.14m))",
    );
    let f = v["findings"].as_array().unwrap().iter().find(|f| f["kind"] == "loose").unwrap_or_else(|| panic!("{v:#}"));
    let gap = f["depth_mm"].as_f64().unwrap();
    assert!((5.0..10.0).contains(&gap), "{f:#}");
}

/// Pieces that stop short of what holds them: (part, mm, fix).
fn short_of(v: &Value) -> Vec<(&str, f64, &str)> {
    let f = v["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "gap");
    f.map(|f| (f["a"].as_str().unwrap(), f["depth_mm"].as_f64().unwrap(), f["fix"].as_str().unwrap())).collect()
}

#[test]
fn a_piece_just_off_its_part_is_told_with_the_move() {
    let v = check("hover", "part shelf = box(20cm, 2cm, 20cm) + (box(4cm, 4cm, 4cm) |> move(0m, 31mm, 0m))
part leg on shelf = box(2cm, 20cm, 2cm) |> move(0m, -11cm, 0m)");
    let f = short_of(&v);
    assert_eq!((f.len(), f[0].0), (1, "shelf"), "{v:#}");
    assert!((f[0].1 - 1.0).abs() < 0.01 && f[0].2.contains("0.00mm, -1.00mm, 0.00mm"), "{v:#}");
    assert_eq!(v["ok"], true, "only a warning: {v:#}");
}

#[test]
fn what_touches_or_needs_room_is_not_told() {
    let quiet = |name: &str, script: &str| {
        let v = check(name, script);
        assert!(short_of(&v).is_empty(), "{name}: {v:#}");
    };
    let on = |shape: &str, y: &str| format!("show box(10cm, 10cm, 10cm) + ({shape} |> move(0m, {y}, 0m))");
    quiet("flush", &on("box(2cm, 2cm, 2cm)", "6cm"));
    quiet("tolerance", &on("box(2cm, 2cm, 2cm)", "60.4mm"));
    let pin = |up: &str| format!("show (box(4cm, 4cm, 4cm) - box(22mm, 22mm, 6cm)) + (box(2cm, 2cm, 10cm) |> move(0m, {up}, 0m))");
    quiet("fit", &pin("0mm"));
    quiet("inside", &on("box(2cm, 2cm, 2cm)", "1cm"));
    quiet("decal", &on("cloth(3cm, 3cm)", "51mm"));
    // a door needs its room, and a whole part that hangs is told as floating
    quiet("door", "show box(10cm, 10cm, 10cm)
part door at (5cm, 0m, 5cm) on body hinge y = box(10cm, 10cm, 1cm) |> move(0m, 0m, 56mm)");
    quiet("whole", "show box(10cm, 10cm, 10cm)
part lens on body = box(2cm, 2cm, 2cm) |> move(0m, 6.2cm, 0m)");
    let split = "show box(10cm, 10cm, 10cm)
part lens on body = (box(2cm, 2cm, 2cm) |> move(0m, 6cm, 0m)) + (box(2cm, 2cm, 2cm) |> move(3cm, 6.1cm, 0m))
";
    assert_eq!(short_of(&check("split", split)).len(), 1);
    quiet("allowed", &format!("{split}touch lens body within 2mm"));
}

#[test]
fn a_gap_is_not_hidden_by_what_else_is_there() {
    let one = |name: &str, script: &str| {
        let v = check(name, script);
        let f = short_of(&v);
        assert_eq!(f.len(), 1, "{name}: {v:#}");
        (f[0].1, f[0].2.to_string(), v["findings"].as_array().unwrap().iter().find(|f| f["kind"] == "gap").unwrap()["message"].as_str().unwrap().to_string())
    };
    // `touch` speaks for its two parts only
    one("other_touch", "show box(40cm,2cm,20cm) + (box(4cm,4cm,4cm) |> move(15cm, 3.1cm, 0m))
part lamp on body = box(4cm,20cm,4cm) |> move(0m, 10cm, 0m)
touch lamp body");
    // short of both walls is not a fit
    one("shelf", "show box(40cm,2cm,20cm) + (box(2cm,40cm,20cm) |> move(-19cm,20cm,0m)) + (box(2cm,40cm,20cm) |> move(19cm,20cm,0m)) + (box(35.8cm,2cm,18cm) |> move(0m,20cm,0m))");
    // 30 bolts in guides hide nothing and are not told
    one("bolts", "let g = (box(4cm,4cm,4cm) - box(22mm,22mm,6cm)) + box(2cm,2cm,10cm)
show box(3m,2cm,20cm) + (for i in 0..30: g |> move(i*9cm - 1.3m, 3cm, 0m)) + (box(4cm,30cm,4cm) |> move(1.45m, 16.1cm, 0m))");
    // a pin that rests on one side of its hole
    assert!(short_of(&check("pivot", "show (box(20cm,20cm,4cm) - (cylinder(11.2mm,6cm,32) |> move(y:-3cm) |> rotate_x(90deg))) + (cylinder(10mm,12cm,32) |> move(y:-6cm) |> rotate_x(90deg) |> move(0m,0.6mm,0m))")).is_empty());
    // a sash held left and right, front and back runs up and down
    let sash = "show (for s in [-1,1]: (box(4cm,1m,10cm) |> move(s*32cm,0m,0m)) + (box(1cm,1m,1cm) |> move(s*29.5cm,0m,2.65cm)) + (box(1cm,1m,1cm) |> move(s*29.5cm,0m,-2.65cm))) + (box(1m,4cm,10cm) |> move(0m,52cm,0m)) + (box(59.8cm,40cm,4cm) |> move(0m,0m,0m))";
    assert!(short_of(&check("sash", sash)).is_empty());
    // two parts that hang as one are named together
    let (_, fix, said) = one("pair", "show box(10cm, 2cm, 10cm)
part bar on body = (box(8cm, 1cm, 1cm) |> move(0m, 2.6cm, 0m)) + (box(1cm, 1cm, 1cm) |> move(0m, 1.5cm, 4cm))
part head on body = (box(1cm, 1cm, 3cm) |> move(3cm, 3.6cm, 0m)) + (box(1cm, 1cm, 1cm) |> move(4cm, 1.5cm, 4cm)) + (box(1cm, 1cm, 1cm) |> move(3cm, 1.6cm, 0m))");
    assert!(fix.contains("together") && said.contains("with head"), "{said} {fix}");
}

#[test]
fn a_gap_with_no_corner_near_it_is_told() {
    let gaps = |name: &str, script: &str| short_of(&check(name, script)).iter().map(|f| (f.1, f.2.to_string())).collect::<Vec<_>>();
    // slats across two rails: the nearest corner of either is far from where they cross
    let f = gaps("slats", "show (for s in [-1,1]: box(4cm,4cm,1m) |> move(s*30cm,0m,0m)) + (box(60cm,4cm,4cm) |> move(0m,0m,45cm)) + (for i in 0..5: box(80cm,2cm,6cm) |> move(0m,3.1cm,i*15cm-30cm))");
    assert!(f.len() == 5 && f.iter().all(|f| (f.0 - 1.0).abs() < 0.01 && f.1.contains("(0.00mm, -1.00mm, 0.00mm)")), "{f:?}");
    // a corner 1.8 mm off to the side does not decide the move
    let f = gaps("lug", "show box(4cm,4cm,40cm) + (box(30cm,4cm,4cm) |> move(0m,4.1cm,0m)) + (box(2cm,6cm,1cm) |> move(1cm,3cm,-2.68cm))");
    assert!(f.len() == 1 && f[0].1.contains("(0.00mm, -1.00mm, 0.00mm)"), "{f:?}");
}

#[test]
fn a_gap_is_judged_against_what_does_not_hang() {
    let gaps = |name: &str, script: &str| short_of(&check(name, script)).iter().map(|f| (f.1, f.2.to_string())).collect::<Vec<_>>();
    // a lug 1 mm off its arm, near the base the arm turns on as well
    let f = gaps("arm", "show box(10cm,10cm,10cm)
part arm at (0m,5cm,5cm) on body hinge z = (box(4cm,30cm,4cm) |> move(0m,5cm,7.1cm)) + (box(2cm,2cm,2cm) |> move(3.1cm,2cm,6.15cm))");
    assert!(f.len() == 1 && (f[0].0 - 1.0).abs() < 0.01, "{f:?}");
    // a head off a bolt that is right where it is: there is no other gap to close first
    let f = gaps("head", "show (box(8cm,8cm,4cm) - box(22mm,22mm,6cm)) + box(2cm,2cm,10cm) + (box(3cm,3cm,1cm) |> move(0m,0m,5.6cm))");
    assert!(f.len() == 1 && f[0].1.contains("0.00mm, -1.00mm)"), "{f:?}");
    // `touch` with a place speaks for that place only
    let lamp = |x: &str| format!("show box(60cm,2cm,20cm)
part lamp on body = (box(4cm,20cm,4cm) |> move(0m,10cm,0m)) + (box(4cm,4cm,4cm) |> move({x},3.1cm,0m))
touch lamp body near ({x},1cm,0m) within 3cm");
    assert_eq!(gaps("here", &lamp("20cm")).len(), 0);
    assert_eq!(gaps("elsewhere", &lamp("20cm").replace("near (20cm", "near (0m")).len(), 1);
}

#[test]
fn a_stack_of_gaps_is_closed_from_the_bottom() {
    let v = check("stack", "show box(20cm,2cm,20cm) + (box(4cm,10cm,4cm) |> move(0m, 61.9mm, 0m)) + (box(8cm,2cm,8cm) |> move(0m, 122.6mm, 0m))");
    let f = short_of(&v);
    assert_eq!(f.len(), 2, "{v:#}");
    assert!(f.iter().any(|f| (f.1 - 1.9).abs() < 0.01 && f.2.contains("-1.90mm")) && f.iter().any(|f| f.2.contains("close that gap first")), "{v:#}");
}

#[test]
fn more_than_six_are_counted() {
    let v = check("many", "show box(60cm, 2cm, 10cm) + (for i in 0..9: box(1cm, 1cm, 1cm) |> move(i*5cm - 20cm, 16mm, 0m))");
    let f = v["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "gap").count();
    assert_eq!(f, 9, "json lists every one: {v:#}");
}

/// The findings about fixed parts that hang in the air.
fn hanging(v: &Value) -> Vec<&Value> {
    v["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "floating" && f["severity"] == "warning").collect()
}
fn gap_of(v: &Value, part: &str, from: &str, mm: f64) {
    let f = hanging(v);
    assert_eq!(f.len(), 1, "{v:#}");
    assert_eq!((&f[0]["a"], &f[0]["b"]), (&part.into(), &from.into()), "{v:#}");
    assert!((f[0]["depth_mm"].as_f64().unwrap() - mm).abs() < 0.05, "{v:#}");
}

#[test]
fn a_wheel_that_misses_its_still_axle_is_named() {
    let v = check("still", "show box(10cm, 2cm, 2cm) + (cylinder(1cm, 30cm, 32) |> rotate_z(90deg) |> move(20cm, 1.9cm, 0m))
part wheel on body = (cylinder(8cm, 4cm, 48) - (cylinder(1.5cm, 6cm, 48) |> move(0m, -1cm, 0m))) |> rotate_z(90deg) |> move(16cm, 1.9cm, 0m)");
    gap_of(&v, "wheel", "body", 5.0);
    assert_eq!(v["findings"].as_array().unwrap().len(), 1, "told once: {v:#}");
}

#[test]
fn a_wheel_that_misses_its_spinning_axle_is_named() {
    let v = check("spinning", "show box(10cm, 2cm, 2cm)
part axle at (0m, 10cm, 0m) on body spin x within 9cm = cylinder(1cm, 20cm, 32) |> rotate_z(90deg) |> move(0m, 10cm, 0m)
part wheel on axle = (cylinder(8cm, 4cm, 48) - (cylinder(1.1cm, 6cm, 48) |> move(0m, -1cm, 0m))) |> rotate_z(90deg) |> move(0m, 10cm, 0m)
clip run(2s) loop { axle spin 1turn }");
    gap_of(&v, "wheel", "axle", 1.0);
}

#[test]
fn a_fixed_part_is_held_through_any_part_that_is_held() {
    // the lid sits on the post, not on the body it names; the far knob and its cap hang together
    let s = "show box(10cm, 10cm, 10cm)
part post on body = box(2cm, 10cm, 2cm) |> move(0m, 10cm, 0m)
part lid on body = box(10cm, 1cm, 10cm) |> move(0m, 15.5cm, 0m)
part knob on body = box(2cm, 2cm, 2cm) |> move(20cm, 0m, 0m)
part cap on knob = box(1cm, 1cm, 1cm) |> move(21.5cm, 0m, 0m)";
    let v = check("chain", s);
    let f = hanging(&v);
    assert_eq!(f.len(), 1, "{v:#}");
    assert_eq!((&f[0]["a"], &f[0]["b"]), (&"knob".into(), &"body".into()), "{v:#}");
    assert!(f[0]["message"].as_str().unwrap().contains("with cap"), "{v:#}");
    assert!((f[0]["depth_mm"].as_f64().unwrap() - 140.0).abs() < 0.05, "{v:#}");
}

fn none_hanging(name: &str, script: &str) {
    let v = check(name, script);
    assert!(hanging(&v).is_empty(), "{v:#}");
}

#[test]
fn a_part_resting_by_tolerance_is_held() {
    none_hanging("resting", "show box(10cm, 10cm, 10cm)\npart top on body = box(2cm, 2cm, 2cm) |> move(0m, 6.04cm, 0m)");
}

#[test]
fn a_part_buried_in_another_is_held() {
    none_hanging("buried", "show box(10cm, 10cm, 10cm)\npart core on body = box(2cm, 2cm, 2cm)
part shell on body = sphere(20cm) - sphere(19cm)\npart strut on body = box(1cm, 33cm, 1cm) |> move(0m, -21cm, 0m)");
}

#[test]
fn a_part_that_is_only_a_light_is_not_judged() {
    none_hanging("lamp", "show box(10cm, 10cm, 10cm)\npart glow on body = bulb(\"#ffffff\", 100) |> move(0m, 1m, 0m)");
}

#[test]
fn a_thin_sheet_just_off_a_surface_is_held() {
    // a decal or card lies a little off what it is seen on; a solid plate there floats
    let s = |shape: &str| format!("show box(10cm, 10cm, 10cm)\npart mark on body = {shape} |> move(0m, 51.5mm, 0m)");
    none_hanging("card", &s("cloth(3cm, 3cm)"));
    let v = check("plate", &s("box(3cm, 1mm, 3cm)"));
    gap_of(&v, "mark", "body", 1.0);
}

#[test]
fn a_collision_shape_is_not_judged() {
    none_hanging("collision", "show box(10cm, 10cm, 10cm)\npart \"UCX_body\" on body = box(2cm, 2cm, 2cm) |> move(20cm, 0m, 0m)");
}

#[test]
fn a_part_the_script_says_stands_off_is_left_alone() {
    let s = |line: &str| format!("show box(10cm, 10cm, 10cm)\npart lens on body = box(2cm, 2cm, 2cm) |> move(0m, 6.2cm, 0m)\n{line}");
    gap_of(&check("lens", &s("")), "lens", "body", 2.0);
    none_hanging("lens_ok", &s("touch lens body within 3mm"));
}

#[test]
fn a_part_on_a_floating_joint_is_told_once() {
    let v = check("lone_joint", "show box(10cm, 10cm, 10cm)
part arm at (0m, 1m, 0m) on body hinge x = box(10cm, 10cm, 10cm) |> move(0m, 1m, 0m)
part pad on arm = box(2cm, 2cm, 2cm) |> move(0m, 1.06m, 0m)");
    assert_eq!(v["findings"].as_array().unwrap().len(), 1, "{v:#}");
}

#[test]
fn every_overlap_within_allows_is_measured() {
    // the pin is the deeper one; the tab sunk 3 mm into the body must be told as well
    let v = check("depths", "show box(20cm, 20cm, 20cm)
part arm at (0m, 10cm, 0m) on body hinge x within 4cm = cylinder(1cm, 10cm) |> rotate_z(-90deg) |> move(0m, 10cm, 0m)
part tab on arm = box(2cm, 1cm, 1cm) |> move(0m, 10.2cm, 2.5cm)");
    assert_eq!(v["ok"], true, "{v:#}");
    let deep = |part: &str| {
        let d = v["allowed_depths"].as_array().unwrap().iter().find(|d| d["a"] == part || d["b"] == part);
        d.unwrap_or_else(|| panic!("no depth for {part}: {v:#}"))["depth_mm"].as_f64().unwrap()
    };
    assert!((deep("tab") - 3.0).abs() < 0.2, "{v:#}");
    assert!(deep("arm") > 5.0, "{v:#}");
}

fn cuts(v: &Value) -> Vec<(&str, &str, f64)> {
    let f = v["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "overlap");
    f.map(|f| {
        assert_eq!(f["severity"], "warning");
        (f["a"].as_str().unwrap(), f["b"].as_str().unwrap(), f["depth_mm"].as_f64().unwrap())
    })
    .collect()
}

#[test]
fn fixed_parts_that_cut_into_each_other_are_told_deepest_first() {
    let v = check("sunk", "show box(10cm, 10cm, 10cm)
part nut on body = box(2cm, 2cm, 2cm) |> move(-2cm, 59.3mm, 0m)
part pipe on body = box(2cm, 2cm, 2cm) |> move(2cm, 40.5mm, 0m)");
    assert_eq!(v["ok"], true, "{v:#}");
    let c = cuts(&v);
    assert_eq!(c.len(), 2, "{v:#}");
    for ((a, b, mm), (want, deep)) in c.into_iter().zip([("pipe", 19.5), ("nut", 0.7)]) {
        assert!((a == "body" && b == want) && (mm - deep).abs() < 0.05, "{v:#}");
    }
}

#[test]
fn a_bolt_through_its_plate_is_silenced_by_touch() {
    let s = |line: &str| format!("show box(10cm, 1cm, 10cm)\npart bolt on body = cylinder(5mm, 3cm) |> move(0m, -15mm, 0m)\n{line}");
    assert_eq!(cuts(&check("bolt", &s(""))).len(), 1);
    let v = check("bolt_ok", &s("touch bolt body"));
    assert!(v["findings"].as_array().unwrap().is_empty(), "{v:#}");
    // with `within` it is silent too, and the depth is still given
    let v = check("bolt_within", &s("touch bolt body within 2cm"));
    assert!(cuts(&v).is_empty() && v["allowed_depths"][0]["depth_mm"].as_f64().unwrap() > 1.0, "{v:#}");
}

#[test]
fn parts_that_only_share_a_face_do_not_cut() {
    // the same size side by side, a small one on top, and one flush in a corner
    let v = check("faces", "show box(10cm, 10cm, 10cm)
part next on body = box(10cm, 10cm, 10cm) |> move(10cm, 0m, 0m)
part top on body = box(2cm, 2cm, 2cm) |> move(0m, 6cm, 0m)
part flush on body = box(2cm, 2cm, 2cm) |> move(-4cm, 6cm, 4cm)");
    assert!(v["findings"].as_array().unwrap().is_empty(), "{v:#}");
}
