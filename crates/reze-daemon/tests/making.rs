//! `reze making` on scripts: mass of joined shapes, draft of a cone, a refused sheet.

use std::path::Path;
use std::process::Command;

fn run(name: &str, script: &str, args: &[&str]) -> (i32, String) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("making");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(name);
    std::fs::write(&file, script).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_reze")).arg("making").arg(&file).args(args).output().unwrap();
    (out.status.code().unwrap(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

#[test]
fn parts_of_a_script_have_mass_walls_and_draft() {
    let script = "show box(10cm, 10cm, 10cm) + (box(10cm, 10cm, 10cm) |> move(5cm, 0m, 0m))\n\
                  part plug at (0m, 20cm, 0m) = cone(50mm, 44.7592mm, 100mm, 256) |> move(0m, 20cm, 0m)\n\
                  part cup at (0m, 40cm, 0m) = (cylinder(30mm, 50mm, 64) |> move(0m, 40cm, 0m)) - (cylinder(28mm, 50mm, 64) |> move(0m, 40.2cm, 0m))\n";
    let (code, text) = run("three.rz", script, &["--density", "7850", "--pull", "y", "--json"]);
    assert_eq!(code, 0, "{text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let part = |n: &str| v["parts"].as_array().unwrap().iter().find(|p| p["name"] == n).unwrap_or_else(|| panic!("no {n}: {v}")).clone();
    let near = |x: &serde_json::Value, y: f64, by: f64| assert!((x.as_f64().unwrap() - y).abs() <= by, "{x} is not {y}: {v}");
    // two cubes that share half of each
    near(&part("body")["mass_kg"], 7850.0 * 1.5e-3, 0.01);
    near(&part("body")["center"][0], 0.025, 1e-4);
    near(&part("plug")["pull"]["least_draft_deg"], 3.0, 0.01);
    near(&part("cup")["wall"]["thinnest_m"], 2e-3, 3e-6);

    let (code, text) = run("three.rz", script, &["--part", "cup"]);
    assert!(code == 0 && text.contains("thinnest 2.00 mm") && !text.contains("mass"), "{text}");
    let (code, text) = run("three.rz", script, &["--part", "lid"]);
    assert!(code == 2 && text.contains("no solid part 'lid'") && text.contains("cup"), "{text}");
}

#[test]
fn an_open_sheet_has_no_mass() {
    let sheet = "show box(10cm, 10cm, 10cm) |> faces(\"+y\") |> delete()\n";
    let (code, text) = run("sheet.rz", sheet, &["--density", "7850"]);
    assert!(code == 1 && text.contains("it is open") && !text.contains("kg"), "{text}");
}

#[test]
fn explicit_draft_requires_a_pull_direction_in_either_order() {
    let check = |args: &[&str]| run("draft.rz", "show box(2m, 2m, 2m)\n", args);
    for draft in ["15deg", "1deg", "1"] {
        let (code, text) = check(&["--draft", draft, "--json"]);
        assert_eq!(code, 2, "{text}");
        assert!(text.contains("--draft needs --pull x, y or z"), "{text}");
    }
    let (code, text) = check(&["--draft", "15mm"]);
    assert!(code == 2 && text.contains("--draft needs a number above 0 in deg"), "{text}");
    let (code, text) = check(&["--draft", "15deg", "--pull", "q"]);
    assert!(code == 2 && text.contains("--pull needs x, y or z"), "{text}");
    let read = |args: &[&str]| {
        let (code, text) = check(args);
        assert_eq!(code, 0, "{text}");
        serde_json::from_str::<serde_json::Value>(&text).unwrap()
    };
    let plain = read(&["--json"]);
    assert!(plain["parts"][0].get("pull").is_none());
    for args in [
        &["--pull", "y", "--json"][..],
        &["--draft", "15deg", "--pull", "y", "--json"],
        &["--pull", "y", "--draft", "15deg", "--json"],
    ] {
        let report = read(args);
        let area = report["parts"][0]["pull"]["little_draft"]["area_m2"].as_f64().unwrap();
        assert!((area - 16.0).abs() < 1e-6, "{report}");
    }
}
