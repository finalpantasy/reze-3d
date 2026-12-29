//! Optional smoke test against a neighboring Reze build. No installation,
//! workspace dependency, or archived GLB is required by the normal tests.
use serde_json::Value;
use std::{env, fs, path::PathBuf, process::Command};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        // The directory was created exclusively for this test. Never
        // recursively delete a directory supplied by the caller.
        let _ = fs::remove_file(self.0.join("model.glb"));
        let _ = fs::remove_dir(&self.0);
    }
}

fn run(s: &Scratch, source: &str, settings: &[&str], args: &[&str], expected: i32) -> Value {
    let reze = env::var_os("REZE_EXE").expect("point REZE_EXE to a local Reze executable");
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/reze")
        .join(source);
    let file = s.0.join("model.glb");
    let out = Command::new(reze)
        .arg("make")
        .arg(&source)
        .arg("-o")
        .arg(&file)
        .arg("--no-cache")
        .args(settings)
        .output()
        .expect("launch Reze");
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new(env!("CARGO_BIN_EXE_bore-inspector"))
        .arg(&file)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(expected),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    fs::remove_file(file).unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

fn near(v: &Value, want: f64) {
    let got = v.as_f64().expect("measurement");
    assert!((got - want).abs() < 0.01, "expected {want}, got {got}");
}

fn scratch(name: &str) -> Scratch {
    let p = env::temp_dir().join(format!("bore-inspector-reze-{name}-{}", std::process::id()));
    fs::create_dir(&p).unwrap();
    Scratch(p)
}

#[test]
#[ignore = "set REZE_EXE to a local Reze executable"]
fn touching_sleeve_with_and_without_a_cap() {
    let s = scratch("sleeve");
    let sleeve = "capped_touching_sleeve.rz";
    let req = ["--require-through", "18", "--count", "1"];
    let capped = run(&s, sleeve, &[], &req, 1);
    let b = &capped["bores"][0];
    assert_eq!(b["kind"], "blind");
    near(&b["length_mm"], 39.);
    let floor = &b["obstructions"][0];
    assert_eq!(floor["floor"], true);
    near(&floor["start_mm"][1], 39.);
    near(&floor["end_mm"][1], 42.);
    near(&floor["thickness_mm"], 3.);
    near(&b["inscribed_diameter_mm"], 17.96146);
    near(&b["sections"][1]["from_mm"], 18.);
    let open = run(&s, sleeve, &["--set", "cap=0mm"], &req, 0);
    near(&open["bores"][0]["length_mm"], 42.);
    assert_eq!(open["bores"][0]["kind"], "through");
}

#[test]
#[ignore = "set REZE_EXE to a local Reze executable"]
fn oblique_plate_before_and_after_quantization() {
    let s = scratch("plate");
    let plate = run(
        &s,
        "machined_plate_oblique.rz",
        &[],
        &["--require-through", "6", "--count", "3"],
        1,
    );
    let holes = plate["bores"].as_array().unwrap();
    assert_eq!(holes.len(), 4);
    assert_eq!(holes.iter().filter(|b| b["kind"] == "through").count(), 3);
    let step = holes
        .iter()
        .find(|b| b["sections"].as_array().unwrap().len() == 2)
        .unwrap();
    near(&step["sections"][1]["from_mm"], 9.);
    near(&step["sections"][1]["diameter_mm"], 12.);
    // Reze uses one scale for integer POSITION coordinates, so even
    // initially coplanar triangles can meet at a shallow angle.
    let quantized = run(
        &s,
        "machined_plate_oblique.rz",
        &["--quantize"],
        &["--require-through", "6", "--count", "3"],
        1,
    );
    assert_eq!(quantized["requirement"]["matched"], 3);
    let q = quantized["bores"].as_array().unwrap();
    assert_eq!(q.len(), 4);
    let blind = q.iter().find(|b| b["kind"] == "blind").unwrap();
    near(&blind["length_mm"], 6.);
    near(&blind["obstructions"][0]["thickness_mm"], 6.);
    assert_eq!(q.iter().filter(|b| b["kind"] == "through").count(), 3);
    let stepped = q
        .iter()
        .find(|b| b["sections"].as_array().unwrap().len() == 2)
        .unwrap();
    near(&stepped["length_mm"], 12.);
    near(&stepped["sections"][1]["diameter_mm"], 12.);
}

#[test]
#[ignore = "set REZE_EXE to a local Reze executable"]
fn separated_collar_and_pinned_bushing() {
    let s = scratch("stop");
    let stop = run(
        &s,
        "flanged_bushing_stop.rz",
        &[],
        &["--require-through", "8", "--at", "0,35,0"],
        0,
    );
    let bores = stop["bores"].as_array().unwrap();
    assert_eq!(bores.len(), 2);
    let b = bores.iter().find(|b| b["kind"] == "obstructed").unwrap();
    near(&b["length_mm"], 28.);
    near(&b["obstructions"][0]["from_mm"], 17.25);
    near(&b["obstructions"][0]["to_mm"], 18.75);
    near(&b["obstructions"][0]["axis_clearance_mm"], 3.);
}

#[test]
#[ignore = "set REZE_EXE to a local Reze executable"]
fn countersinks_and_pointed_floor() {
    let s = scratch("drill");
    let doc = run(
        &s,
        "drill_points.rz",
        &[],
        &["--require-through", "8", "--count", "2"],
        1,
    );
    let bores = doc["bores"].as_array().unwrap();
    assert_eq!(bores.len(), 2);
    assert_eq!(doc["requirement"]["matched"], 2);
    for b in bores {
        near(&b["sections"][0]["diameter_mm"], 12.);
        near(&b["sections"][0]["end_diameter_mm"], 8.);
        near(&b["sections"][0]["to_mm"], 2.);
    }
    let left = &bores[0];
    assert_eq!(left["kind"], "blind");
    near(&left["start_mm"][0], -10.);
    near(&left["sections"][2]["from_mm"], 14.);
    near(&left["sections"][2]["end_diameter_mm"], 0.);
    near(&left["length_mm"], 16.);
    near(&left["obstructions"][0]["thickness_mm"], 4.);
    assert_eq!(bores[1]["kind"], "through");
    near(&bores[1]["length_mm"], 20.);
}

#[test]
#[ignore = "set REZE_EXE to a local Reze executable"]
fn narrowest_section_can_be_a_tapered_rim_or_an_internal_waist() {
    let s = scratch("tapers");
    let report = run(
        &s,
        "tapered_throats.rz",
        &[],
        &["--require-through", "18"],
        1,
    );
    assert_eq!(report["requirement"]["matched"], 0);
    let bores = report["bores"].as_array().unwrap();
    assert_eq!(bores.len(), 3);
    for (i, b) in bores.iter().enumerate() {
        assert_eq!(b["kind"], "through");
        near(&b["diameter_mm"], 12.);
        near(
            &b["inscribed_diameter_mm"],
            12. * (std::f64::consts::PI / 48.).cos(),
        );
        near(&b["length_mm"], if i == 2 { 26. } else { 13. });
    }
}

#[test]
#[ignore = "set REZE_EXE to a local Reze executable"]
fn opposing_rounded_lips_in_a_seated_assembly() {
    let s = scratch("lips");
    let report = run(
        &s,
        "overlapping_lips.rz",
        &[],
        &["--require-through", "96", "--length", "44", "--count", "1"],
        0,
    );
    let b = &report["bores"][0];
    assert_eq!(b["kind"], "through");
    let sections = b["sections"].as_array().unwrap();
    let meeting = sections
        .iter()
        .find(|s| (s["to_mm"].as_f64().unwrap() - 15.).abs() < 0.01)
        .unwrap();
    near(&meeting["end_diameter_mm"], 96.536);
    for pair in sections.windows(2) {
        near(&pair[1]["from_mm"], pair[0]["to_mm"].as_f64().unwrap());
        near(
            &pair[1]["diameter_mm"],
            pair[0]["end_diameter_mm"].as_f64().unwrap(),
        );
    }
}
