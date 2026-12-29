//! Lines that lean, and parts that ride them.

use reze_script::compile;
use serde_json::Value;

fn error(s: &str) -> String {
    compile(s, &[]).unwrap_err()
}
/// The keyframes of one part: time and values, for its `path` ("translation" or "rotation").
fn keys(out: &[Value], part: &str, path: &str) -> Vec<(f64, Vec<f64>)> {
    let clip = out.iter().find(|c| c["op"] == "create_clip").expect("a clip");
    let tracks = clip["tracks"].as_array().unwrap();
    let is = |t: &&Value| t["node_id"] == part && t.to_string().contains(&format!("\"{path}\""));
    let t = tracks.iter().find(is).unwrap_or_else(|| panic!("no {path} for {part} in {tracks:?}"));
    let nums = |v: &Value| v.as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    t["keyframes"].as_array().unwrap().iter().map(|k| (k["time_s"].as_f64().unwrap(), nums(&k["value"]))).collect()
}

const STRAIGHT: &str = "let line = route([0m,1m,0m], [0m,1m,10m], [0m,1m,20m])\nshow rail(line, 5cm)\n";
const CIRCLE: &str = "let line = route(for i in 0..25: [10m*sin(15deg*i), 1m, 10m*cos(15deg*i), 30deg])\nshow rail(line, 5cm)\n";

#[test]
fn a_part_goes_the_distance_it_is_told() {
    let s = format!("{STRAIGHT}part car on body ride line from 2m = box(1m,1m,1m)\nclip go(4s) {{ car 0s: 0m, 4s: 12m }}");
    let out = compile(&s, &[]).unwrap();
    for (t, v) in keys(&out, "car", "translation") {
        assert!((v[2] - 2.0 - 3.0 * t).abs() < 1.5e-3 && v[0].abs() < 1e-6 && (v[1] - 1.0).abs() < 1e-6, "at {t}: {v:?}");
    }
}

#[test]
fn a_lap_stays_on_the_circle_and_leans() {
    let s = format!("{CIRCLE}part car on body ride line from 0m = box(1m,1m,1m)\nclip lap(8s) loop {{ car 0s: 0m, 8s: length(line) }}");
    let out = compile(&s, &[]).unwrap();
    let places = keys(&out, "car", "translation");
    assert!(places.len() > 40, "{}", places.len());
    for (t, v) in &places {
        assert!((v[0].hypot(v[2]) - 10.0).abs() < 0.02, "at {t}: {v:?}");
    }
    let (first, last) = (&places[0].1, &places[places.len() - 1].1);
    assert!(first.iter().zip(last).all(|(a, b)| (a - b).abs() < 2e-3), "{first:?} {last:?}");
    for (t, q) in keys(&out, "car", "rotation") {
        // keys count from the pose as drawn: a lean that never changes is a turn about the vertical alone
        assert!(q[0].abs() < 5e-3 && q[2].abs() < 5e-3, "at {t}: {q:?}");
    }
}

#[test]
fn a_driven_car_keeps_its_place_behind() {
    let s = format!(
        "{STRAIGHT}part a on body ride line from 5m = box(1m,1m,1m)\npart b on body ride line from 3m = box(1m,1m,1m)\ndrive b = a\nclip go(4s) {{ a 0s: 0m, 4s: 12m }}"
    );
    let out = compile(&s, &[]).unwrap();
    let (a, b) = (keys(&out, "a", "translation"), keys(&out, "b", "translation"));
    let (a, b) = (&a[a.len() - 1].1, &b[b.len() - 1].1);
    assert!((a[2] - b[2] - 2.0).abs() < 1e-3, "{a:?} {b:?}");
}

#[test]
fn copies_on_a_line_are_spaced_and_share_a_mesh() {
    let s = format!("{STRAIGHT}show box(1m,5cm,5cm) |> along(2m, line)");
    assert!(compile(&s, &[]).is_ok());
    for (step, bad) in [("0m", "along"), ("2.5", "whole number")] {
        let e = error(&format!("{STRAIGHT}show box(1m,5cm,5cm) |> along({step}, line)"));
        assert!(e.contains(bad), "{e}");
    }
}

#[test]
fn places_on_a_line_lean_with_it() {
    // going round with +z first, the left side of a line leaning right is the high one
    let s = "let line = route([0m,1m,0m, 30deg], [0m,1m,10m, 30deg], [0m,1m,20m, 30deg])\nlet p = point_on(line, 10m, x: 1m)\nshow box(1cm, y(p), 1cm)\n";
    let text = serde_json::to_string(&compile(s, &[]).unwrap()).unwrap();
    assert!(text.contains("1.5"), "{text}");
}

#[test]
fn mistakes_on_a_line_are_told() {
    for (line, want) in [
        ("show rail(line, 0m)", "more than zero"),
        ("show rail(box(1m,1m,1m), 5cm)", "should be a line made with route"),
        ("show rail(line, 5cm, from: 30m, to: 40m)", "off the line"),
        ("show rail(line, 5cm, from: 9m, to: 3m)", "past 'from'"),
        ("show sweep(line, [[0cm,0cm],[1cm,0cm]])", "outline is a list"),
        ("part car on body ride line from 50m = box(1m,1m,1m)", "off the line"),
        ("part car on body ride line from 2m = box(1m,1m,1m)\nclip go(4s) { car 0s: 0m, 4s: 40m }", "leaves its line"),
    ] {
        let e = error(&format!("{STRAIGHT}{line}"));
        assert!(e.contains(want), "{line}\n{e}");
    }
    assert!(error("let line = route([0m,1m,0m], 5m)").contains("no point"));
}

const HILL: &str = "let line = route([0m,10m,0m], [0m,10m,5m], [0m,8.5m,10m], [0m,5m,15m], [0m,1.5m,20m], [0m,0m,25m], [0m,0m,40m], [0m,0m,60m])\n";

#[test]
fn height_turns_into_speed() {
    let s = format!("{HILL}let trip = coast(line, 0m, start: 3m, roll: 0, air: 0)\nlet v = coast_speed(trip, coast_time(trip) - 0.1)\nshow box(1m,1m,1m) |> move(v, 0m, 0m)");
    let text = serde_json::to_string(&compile(&s, &[]).unwrap()).unwrap();
    // 10 m down from 3 m a second
    let want = (9.0f64 + 2.0 * 9.81 * 10.0).sqrt();
    let near = text.split(|c: char| !(c.is_ascii_digit() || c == '.')).filter_map(|n| n.parse::<f64>().ok()).any(|n| (n - want).abs() < 0.05);
    assert!(near, "no {want} in {text}");
}

#[test]
fn lifts_pull_and_brakes_hold() {
    let up = "let line = route([0m,0m,0m], [0m,0m,10m], [0m,5m,20m], [0m,10m,30m], [0m,10m,45m])\n";
    let e = error(&format!("{up}let trip = coast(line, 0m, start: 3m)\nshow rail(line, 5cm)"));
    assert!(e.contains("the train stops at") && e.contains("lift: ["), "{e}");
    let slope = "let line = route([0m,0m,0m], [0m,20m,40m])\n";
    let ok = format!("{slope}let trip = coast(line, 0m, lift: [0m, length(line), 2m], start: 2m)\nshow box(1m,1m,1m) |> move(0m, coast_at(trip, 10), 0m)");
    let text = serde_json::to_string(&compile(&ok, &[]).unwrap()).unwrap();
    assert!(text.contains("20"), "{text}");
    let e = error(&format!("{up}let trip = coast(line, 0m, lift: [30m, 10m, 2m])\nshow rail(line, 5cm)"));
    assert!(e.contains("has to go forward"), "{e}");
    let e = error(&format!("{up}let trip = coast(line, 0m, brake: 30m)\nshow rail(line, 5cm)"));
    assert!(e.contains("brake takes [from, to"), "{e}");
}

#[test]
fn m24_reg_coast_rejects_end_of_open_line_conserves_open_ramp_energy_and_caps_empty_along() {
    let ramp = "let line = route([0m,10m,0m], [0m,5m,10m], [0m,0m,20m])\n";
    // Starting at the very end of an open track leaves 0m to travel and must not emit f64::MIN/MAX g-forces.
    let e = error(&format!("{ramp}let trip = coast(line, length(line), start: 2m)\nshow rail(line, 5cm)"));
    assert!(e.contains("coast"), "{e}");

    // Frictionless train of length 8m on a constant-slope 10m drop must conserve 1/2 v^2 + g h right from d=0 to d=L.
    let s = format!(
        "{ramp}let trip = coast(line, 0m, start: 2m, train: 8m, roll: 0, air: 0)\nlet v = coast_speed(trip, coast_time(trip))\nshow box(1m,1m,1m) |> move(v, 0m, 0m)"
    );
    let text = serde_json::to_string(&compile(&s, &[]).unwrap()).unwrap();
    let want = (4.0f64 + 2.0 * 9.81 * 10.0).sqrt();
    let near = text
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter_map(|n| n.parse::<f64>().ok())
        .any(|n| (n - want).abs() < 0.08);
    assert!(near, "expected final speed ~{want:.3} m/s in {text}");

    // A 4th point element with length unit (`0m` instead of `0deg` or plain `0`) must be rejected.
    assert!(error("let line = route([0m,1m,0m,0m], [0m,1m,10m,0m])\nshow rail(line, 5cm)").contains("no point"));
}
