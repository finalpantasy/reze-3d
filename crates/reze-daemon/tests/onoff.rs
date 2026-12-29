//! Clips that switch a part on and off: `lamp 0s: on, 0.5s: off`.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

fn run(name: &str, script: &str) -> (Output, std::path::PathBuf) {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("onoff").join(name);
    std::fs::create_dir_all(&d).unwrap();
    let (rz, glb) = (d.join("m.rz"), d.join("m.glb"));
    std::fs::write(&rz, script).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_reze")).args(["make", rz.to_str().unwrap(), "-o", glb.to_str().unwrap(), "--no-check"]).output().unwrap();
    (out, glb)
}
fn made(name: &str, script: &str) -> std::path::PathBuf {
    let (out, glb) = run(name, script);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    glb
}
fn check(name: &str, script: &str) -> Value {
    let glb = made(name, script);
    let r = Command::new(env!("CARGO_BIN_EXE_reze")).args(["check", glb.to_str().unwrap(), "--json"]).output().unwrap();
    serde_json::from_slice(&r.stdout).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&r.stderr)))
}
/// The numbers of one accessor.
fn floats(root: &Value, bin: &[u8], k: &Value) -> Vec<f32> {
    let a = &root["accessors"][k.as_u64().unwrap() as usize];
    let v = &root["bufferViews"][a["bufferView"].as_u64().unwrap() as usize];
    let at = (a["byteOffset"].as_u64().unwrap_or(0) + v["byteOffset"].as_u64().unwrap_or(0)) as usize;
    let n = a["count"].as_u64().unwrap() as usize * if a["type"] == "VEC3" { 3 } else { 1 };
    bin[at..at + n * 4].chunks(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect()
}

const LAMP: &str = "show box(20cm, 10cm, 20cm)
part lamp on body = sphere(4cm) |> move(0m, 6cm, 0m)
clip blink(1s) loop { lamp 0s: on, 0.5s: off }";

#[test]
fn a_lamp_goes_dark_without_an_extension() {
    let bytes = std::fs::read(made("lamp", LAMP)).unwrap();
    let n = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let (root, bin): (Value, _) = (serde_json::from_slice(&bytes[20..20 + n]).unwrap(), &bytes[28 + n..]);
    let a = &root["animations"][0];
    let c = a["channels"].as_array().unwrap().iter().find(|c| c["target"]["path"] == "scale").expect("a size track");
    assert_eq!(root["nodes"][c["target"]["node"].as_u64().unwrap() as usize]["name"].as_str().unwrap().split("__").next(), Some("lamp"));
    let s = &a["samplers"][c["sampler"].as_u64().unwrap() as usize];
    assert_eq!(s["interpolation"], "STEP");
    assert_eq!(floats(&root, bin, &s["input"]), [0.0, 0.5, 1.0]);
    assert_eq!(floats(&root, bin, &s["output"]), [1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    // sunk into what carries it, it is still one with it
    let v = check("lamp", LAMP);
    assert_eq!(v["errors"], 0, "{v:#}");
}

const SHELL: &str = "show box(1m, 1m, 2cm)
part shell at (0m, 0m, 1m) on body slide z = sphere(5cm) |> move(0m, 0m, 1m)
clip fire(1s) { shell 0s: 0m, 1s: -2m\n KEYS }";

fn crossing(name: &str, keys: &str) -> Option<f64> {
    let v = check(name, &SHELL.replace("KEYS", keys));
    v["findings"].as_array().unwrap().iter().find(|f| f["kind"] == "crossing").map(|f| f["time_s"].as_f64().unwrap())
}

#[test]
fn a_part_that_is_off_hits_nothing() {
    // it meets the plate from about 0.47 s to 0.53 s
    let t = crossing("shell", "").expect("it goes through the plate");
    assert!((0.46..0.48).contains(&t), "{t}");
    assert_eq!(crossing("gone", "shell 0.4s: off, 0.6s: on"), None);
    // back too soon, or gone too late
    let t = crossing("early", "shell 0.4s: off, 0.5s: on").expect("it is back inside the plate");
    assert!((0.499..0.51).contains(&t), "{t}");
    let t = crossing("late", "shell 0.5s: off, 0.6s: on").expect("it is still there when it meets the plate");
    assert!((0.46..0.48).contains(&t), "{t}");
}

#[test]
fn what_sits_on_a_part_goes_with_it() {
    let s = SHELL.replace("shell 0s", "arm 0s").replace("part shell", "part arm").replace("KEYS", "arm 0.3s: off, 0.7s: on")
        .replace("clip", "part tip at (0m, 0m, 1m) on arm spin z = box(12cm, 1cm, 1cm) |> move(0m, 0m, 1.1m)\nclip");
    let crosses = |v: &Value| v["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "crossing" && (f["a"] == "tip" || f["b"] == "tip"));
    let v = check("tip", &s);
    assert!(!crosses(&v), "{v:#}");
    let v = check("tip_on", &s.replace("arm 0.3s: off, 0.7s: on", ""));
    assert!(crosses(&v), "{v:#}");
}

#[test]
fn a_track_that_switches_and_moves_is_told_how_to_split() {
    let (out, _) = run("mixed", &SHELL.replace("KEYS", "").replace("1s: -2m", "1s: off"));
    assert!(!out.status.success());
    let text = String::from_utf8_lossy(&out.stderr).to_string() + &String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("write two"), "{text}");
    // a script's own number called off is still a number
    let s = SHELL.replace("KEYS", "").replace("1s: -2m", "1s: off").replace("show", "let off = -2m\nshow");
    assert!(run("own", &s).0.status.success());
}
