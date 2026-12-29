//! Joints and linkages: the keyframes must match the textbook formulas.

use reze_script::{compile, compile_in};
use serde_json::Value;

fn error(s: &str) -> String {
    compile(s, &[]).unwrap_err()
}
/// `(time, value)` of one part's track.
fn track(s: &str, part: &str) -> Vec<(f64, Vec<f64>)> {
    let out = compile(s, &[]).unwrap();
    let clip = out.iter().find(|c| c["op"] == "create_clip").expect("a clip");
    let t = clip["tracks"].as_array().unwrap().iter().find(|t| t["node_id"] == part).unwrap_or_else(|| panic!("no track for {part}"));
    t["keyframes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| (k["time_s"].as_f64().unwrap(), k["value"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect()))
        .collect()
}
/// Turn about one axis, in degrees.
fn degrees(q: &[f64], axis: usize) -> f64 {
    let a = 2.0 * q[axis].atan2(q[3]).to_degrees();
    (a + 180.0).rem_euclid(360.0) - 180.0
}
const B: &str = "show box(10cm,10cm,10cm)\n";

#[test]
fn piston_follows_the_crank_formula() {
    let s = format!("{B}part crank at (0m,0m,0m) on body spin z = box(1cm,5cm,1cm)
        part rod at (0m,5cm,0m) on crank hinge z = box(1cm,1cm,1cm)
        part piston at (0m,20cm,0m) on body slide y = box(1cm,1cm,1cm)
        pin rod piston at (0m,20cm,0m)
        clip run(1s) loop {{ crank 0s: 0deg, 1s: 360deg }}");
    let keys = track(&s, "piston");
    assert!(keys.len() > 20);
    for (t, v) in keys {
        let a = t * std::f64::consts::TAU;
        let want = 0.05 * a.cos() + (0.15f64.powi(2) - (0.05 * a.sin()).powi(2)).sqrt();
        assert!((v[1] - want).abs() < 1e-6, "at {t}: {} not {want}", v[1]);
    }
}

#[test]
fn four_bar_parallelogram_keeps_the_coupler_level() {
    let s = format!("{B}part crank at (0m,0m,0m) on body hinge z = box(1cm,1cm,1cm)
        part coupler at (0m,30cm,0m) on crank hinge z = box(1cm,1cm,1cm)
        part rocker at (50cm,0m,0m) on body hinge z = box(1cm,1cm,1cm)
        pin coupler rocker at (50cm,30cm,0m)
        clip swing(1s) {{ crank 0s: 0deg, 1s: 60deg }}");
    for (part, want) in [("rocker", 60.0), ("coupler", -60.0)] {
        for (t, q) in track(&s, part) {
            assert!((degrees(&q, 2) - want * t).abs() < 1e-3, "{part} at {t}: {}", degrees(&q, 2));
        }
    }
}

#[test]
fn scissor_foot_slides_exactly() {
    // two 1 m arms crossed in the middle, drawn at 20 degrees
    let s = format!("{B}let c = cos(20deg)*1m   let s = sin(20deg)*1m
        part up at (0m,0m,0m) on body hinge z = box(1cm,1cm,1cm)
        part cross at (c/2, s/2, 0m) on up hinge z = box(1cm,1cm,1cm)
        part foot at (c, 0m, 0m) on body slide x = box(1cm,1cm,1cm)
        pin cross foot at (c, 0m, 0m)
        clip lift(2s) {{ up 0s: 0deg, 2s: 40deg smooth }}");
    let last = track(&s, "foot").pop().unwrap();
    assert!((last.1[0] - 60f64.to_radians().cos()).abs() < 1e-6, "{last:?}");
    let last = track(&s, "cross").pop().unwrap();
    assert!((degrees(&last.1, 2) + 80.0).abs() < 1e-3, "{last:?}");
}

#[test]
fn ram_ends_point_at_each_other() {
    let s = format!("{B}part arm at (0m,0m,0m) on body hinge z = box(1cm,1cm,1cm)
        part tube at (1m,0m,0m) on body hinge z = box(1cm,1cm,1cm)
        part rod at (0m,1m,0m) on arm hinge z = box(1cm,1cm,1cm)
        ram tube rod
        clip push(1s) {{ arm 0s: 0deg, 1s: 90deg }}");
    // the rod's pin ends at (-1, 0): the tube then points along -x, 45 degrees from the start
    let last = track(&s, "tube").pop().unwrap();
    assert!((degrees(&last.1, 2) - 45.0).abs() < 1e-3, "{last:?}");
    let last = track(&s, "rod").pop().unwrap();
    assert!((degrees(&last.1, 2) + 45.0).abs() < 1e-3, "{last:?}");
}

#[test]
fn one_part_drives_another() {
    let s = |rule: &str, joint: &str| {
        format!("{B}part a at (0m,0m,0m) on body spin x = box(1cm,1cm,1cm)
        part b at (0m,1m,0m) on body {joint} = box(1cm,1cm,1cm)
        drive b = {rule}
        clip go(1s) {{ a 0s: 0deg, 1s: 90deg }}")
    };
    let end = |rule: &str, joint: &str| track(&s(rule, joint), "b").pop().unwrap().1;
    assert!((degrees(&end("gears(a, 20, 60)", "spin x"), 0) + 30.0).abs() < 1e-3);
    assert!((degrees(&end("belt(a, 10cm, 5cm) / 3", "spin x"), 0) - 60.0).abs() < 1e-3);
    let slid = end("rack(a, 10cm)", "slide z");
    assert!((slid[2] - 0.1 * std::f64::consts::FRAC_PI_2).abs() < 1e-6, "{slid:?}");
    // a fast spin keeps enough keys to turn the right way
    let fast = format!("{B}part a at (0m,0m,0m) on body spin x = box(1cm,1cm,1cm)\nclip go(1s) {{ a = t * 3600deg }}");
    assert!(track(&fast, "a").len() >= 32);
}

#[test]
fn nested_parts_stand_where_they_are_drawn() {
    let out = compile(&format!("{B}part a at (0m,1m,0m) on body = box(1cm,1cm,1cm)\npart b at (0m,3m,0m) on a = box(1cm,1cm,1cm)"), &[]).unwrap();
    let b = out.iter().find(|c| c["op"] == "create_node" && c["id"] == "b").unwrap();
    assert_eq!(b["translation"][1], 2.0);
}

#[test]
fn plain_scripts_carry_no_joint_notes() {
    assert!(compile_in("show box(1m,1m,1m)", &[], ".".as_ref()).unwrap().motion.is_none());
    let notes: Value = compile_in(&format!("{B}part a at (0m,1m,0m) on body hinge x 0deg..90deg within 2cm = box(1cm,1cm,1cm)"), &[], ".".as_ref()).unwrap().motion.unwrap();
    assert_eq!(notes["parts"][1]["kind"], "hinge");
    assert_eq!(notes["touch"][0]["within"], 0.02);
}

#[test]
fn mistakes_name_the_line_and_the_way_out() {
    let p = format!("{B}part a at (0m,0m,0m) on body hinge x = box(1cm,1cm,1cm)\n");
    for (tail, want) in [
        ("clip c(1s) { b 0s: 0deg, 1s: 9deg }", "line 3: there is no part 'b'"),
        ("clip c(1s) { a 0s: 0cm, 1s: 9cm }", "'a' needs an angle here, not a length"),
        ("clip c(1s) { a 0s: 0deg, 3s: 9deg }", "3s is outside the clip"),
        ("clip c(1s) { body 0s: 0deg, 1s: 9deg }", "'body' has no joint to move"),
        ("clip c(1s) { a 1s: 0deg, 0.5s: 9deg }", "key times must go up"),
        ("drive a = a + 1deg\nclip c(1s) { a 0s: 0deg }", "in a circle"),
        ("part b at (0m,1m,0m) on body hinge x = box(1cm,1cm,1cm)\npin a b at (0m,50cm,0m)", ""),
    ] {
        let r = compile(&format!("{p}{tail}"), &[]);
        if want.is_empty() {
            assert!(r.is_ok()); // nothing moves yet, so nothing to fold
        } else {
            let e = r.unwrap_err();
            assert!(e.contains(want) && e.starts_with("line "), "{e}");
        }
    }
    let far = format!("{p}part r at (0m,0m,10cm) on a hinge x = box(1cm,1cm,1cm)
        part b at (0m,0m,30cm) on body hinge x = box(1cm,1cm,1cm)
        pin r b at (0m,5cm,20cm)
        clip c(1s) {{ a 0s: 0deg, 1s: 180deg }}");
    let e = error(&far);
    assert!(e.contains("can't reach each other's pin") && e.contains("in clip 'c' at"), "{e}");
}

#[test]
fn a_swept_hinge_and_script_values_in_clips() {
    let s = format!("{B}let sweep = 2m   let open = 30deg
        part flap on body hinge from (0m,0m,0m) to (sweep,0m,sweep) 0deg..35deg = box(1cm,1cm,1cm)
        part fan at (0m,1m,0m) on body spin z = box(1cm,1cm,1cm)
        clip go(4s) {{ flap 0deg -> open + 5deg ease
          fan spin 1turn in 2s }}");
    let keys = track(&s, "flap");
    let q = &keys.last().unwrap().1;
    let h = 17.5f64.to_radians();
    assert!((q[3] - h.cos()).abs() < 1e-9 && (q[0] - h.sin() / 2f64.sqrt()).abs() < 1e-9 && (q[0] - q[2]).abs() < 1e-9, "{q:?}");
    // eased: a quarter of the way in time is 5/32 of the way in angle
    let (t, q) = keys.iter().find(|k| (k.0 - 1.0).abs() < 1e-6).expect("a key at 1 s");
    assert!((2.0 * q[3].acos().to_degrees() - 35.0 * 5.0 / 32.0).abs() < 0.02, "{t} {q:?}");
    // two turns in four seconds: half a turn after one
    let fan = track(&s, "fan");
    let sum: f64 = fan.windows(2).map(|w| (degrees(&w[1].1, 2) - degrees(&w[0].1, 2)).rem_euclid(360.0)).sum();
    assert!((sum - 720.0).abs() < 1e-3, "{sum}");
}

const FISH: &str = "show sphere(20cm) |> scale(0.4, 0.6, 2)\nskeleton s on body {\n  chain spine 4 = [0m,0m,35cm] [0m,0m,-35cm]\n}\npart prop at (0m,1m,0m) on body spin y = box(4cm,4cm,4cm) |> move(0m,1m,0m)\n";

#[test]
fn one_clip_word_serves_joints_and_bones() {
    let out = compile(&format!("{FISH}clip glide 2s = swim(spine)\nclip whirl(1s) loop {{ prop spin 2turn }}"), &[]).unwrap();
    let ids: Vec<&Value> = out.iter().filter(|c| c["op"] == "create_clip").map(|c| &c["id"]).collect();
    assert!(ids.len() == 2 && ids.iter().any(|i| *i == "glide") && ids.iter().any(|i| *i == "whirl"), "{ids:?}");
    // the same name twice, once for each kind: they play together
    let out = compile(&format!("{FISH}clip go (1s*2) = swim(spine)\nclip go(2s) loop {{ prop spin 2turn }}"), &[]).unwrap();
    let clips: Vec<&Value> = out.iter().filter(|c| c["op"] == "create_clip").collect();
    assert_eq!(clips.len(), 1);
    let text = clips[0]["tracks"].to_string();
    assert!(text.contains("prop") && text.contains("spine"), "{text}");
    let e = compile(&format!("{FISH}clip go 2s = swim(spine)\nclip go(1s) loop {{ prop spin 2turn }}"), &[]).unwrap_err();
    assert!(e.contains("equally long"), "{e}");
}

/// Where link `n` is at the end of the clip, and its heading in degrees; all links hang on `belt`, at the first wheel.
fn link_end(s: &str, n: usize) -> (Vec<f64>, f64) {
    let out = compile(s, &[]).unwrap_or_else(|e| panic!("{e}"));
    let clip = out.iter().find(|c| c["op"] == "create_clip").unwrap();
    let last = |path: &str| -> Vec<f64> {
        let t = clip["tracks"].as_array().unwrap().iter().find(|t| t["node_id"] == format!("belt_{n}") && t["path"] == path).unwrap();
        t["keyframes"].as_array().unwrap().last().unwrap()["value"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect()
    };
    (last("translation"), degrees(&last("rotation"), 2))
}

#[test]
fn links_run_round_two_wheels() {
    // two 10 cm wheels a meter apart: a lap is 2 m + the circumference
    let lap = 2.0 + 0.2 * std::f64::consts::PI;
    let s = |go: &str| format!("{B}track belt on body z round (0m,0m,0m) 10cm, (1m,0m,0m) 10cm links 100 = box(2cm,1cm,2cm)\nclip run(1s) loop {{ belt spin {go} }}");
    let start = link_end(&s("0.001 * belt_pitch"), 1).0;
    let (one, _) = link_end(&s("belt_pitch"), 1);
    let (next, _) = link_end(&s("0.001 * belt_pitch"), 2);
    assert!(one.iter().zip(&next).all(|(a, b)| (a - b).abs() < 1e-4), "{one:?} {next:?}");
    let (round, turn) = link_end(&s("belt_lap"), 1);
    assert!(round.iter().zip(&start).all(|(a, b)| (a - b).abs() < 1e-4) && turn.abs() < 1e-3, "{round:?} {start:?} {turn}");
    // half a lap is the same place on the other side
    let (half, turn) = link_end(&s(&format!("{}m", lap / 2.0)), 1);
    assert!((half[0] + start[0] - 1.0).abs() < 1e-3 && (half[1] + start[1]).abs() < 1e-3, "{half:?} {start:?}");
    assert!((turn.abs() - 180.0).abs() < 0.1, "{turn}");
}

#[test]
fn a_wheel_that_presses_from_outside_bends_the_belt_in() {
    // the pressed belt is longer than the plain one and still closes
    let e = |w: &str| {
        let out = compile(&format!("{B}track belt on body z round (0m,0m,0m) 10cm, (1m,0m,0m) 10cm, {w} links 100 = box(2cm,1cm,2cm)\nshow box(belt_lap,1cm,1cm)"), &[]);
        out.map(|o| o.iter().filter(|c| c["op"] == "create_node").count())
    };
    assert!(e("(50cm,12cm,0m) -5cm").unwrap() > 100);
    assert!(e("(50cm,12cm,1cm) -5cm").unwrap_err().contains("out of line"));
    assert!(e("(1.05m,0m,0m) 5cm").unwrap_err().contains("too close"));
}
