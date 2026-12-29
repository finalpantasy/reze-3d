//! Static part boundaries must survive both script checking and a shared-mesh GLB round trip.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

const PAIR: &str = "let cube = box(1m,1m,1m)
part A at (0m,0m,0m) = cube
part B at (0m,0m,0m) = cube |> move(75cm,17cm,14cm)";

fn report(cmd: &mut Command) -> Value {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn check(name: &str, script: &str, triangles: u64) -> Value {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("static_notes")
        .join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let (rz, glb) = (dir.join("pair.rz"), dir.join("pair.glb"));
    std::fs::write(&rz, script).unwrap();
    let reze = || Command::new(env!("CARGO_BIN_EXE_reze"));
    let made = report(reze().arg("make").arg(&rz).arg("-o").arg(&glb).args([
        "--no-cache",
        "--share",
        "all",
    ]));
    let source = report(reze().arg("check").arg(&rz).arg("--json"));
    let saved = report(reze().arg("check").arg(&glb).arg("--json"));
    assert_eq!(
        made["check"]["warnings"], saved["warnings"],
        "{name}: {made}"
    );
    assert_eq!(
        made["check"]["first"], saved["findings"][0],
        "{name}: {made}"
    );
    // Only a script can also name the lines that made the two parts.
    let mut named = source["findings"].clone();
    for f in named.as_array_mut().unwrap() {
        if f["kind"] != "overlap" {
            continue;
        }
        let fix = f["fix"].as_str().unwrap();
        let (plain, lines) = fix.split_once(". Made by ").unwrap_or_else(|| panic!("{name}: {source}"));
        assert!(lines.contains("(line "), "{name}: {fix}");
        f["fix"] = plain.into();
    }
    assert_eq!(named, saved["findings"], "{name}: {saved}");
    for v in [&source, &saved] {
        assert_eq!(v["triangles"], triangles, "{name}: {v}");
        assert_eq!(v["errors"], 0, "{name}: {v}");
        assert_eq!(v["moving_parts"], 0, "{name}: {v}");
        assert_eq!(v["clips"], 0, "{name}: {v}");
        assert!(
            v["not_checked"].as_array().unwrap().is_empty(),
            "{name}: {v}"
        );
    }
    saved
}

#[test]
fn static_overlap_matches_explicit_fixed_parts() {
    let fixed = check("fixed", &PAIR.replace(") = cube", ") fixed = cube"), 24);
    let plain = check("plain", PAIR, 24);
    assert_eq!(plain["findings"], fixed["findings"]);
    assert_eq!(plain["warnings"], 1);
    let f = &plain["findings"][0];
    assert_eq!(f["kind"], "overlap");
    assert_eq!(f["a"], "A");
    assert_eq!(f["b"], "B");
    assert_eq!(f["depth_mm"], 250.0);
}

#[test]
fn show_is_one_body_and_can_overlap_a_separate_part() {
    let v = check(
        "body",
        &PAIR.replace("part A at (0m,0m,0m) = cube", "show cube"),
        24,
    );
    let f = &v["findings"][0];
    assert_eq!(f["kind"], "overlap");
    assert!(f["a"] == "body" || f["b"] == "body", "{v}");
    assert_eq!(f["depth_mm"], 250.0);
}

#[test]
fn intentional_flush_and_separate_parts_do_not_report_overlap() {
    for (name, script) in [
        ("intentional", format!("{PAIR}\ntouch A B")),
        ("flush", PAIR.replace("75cm", "1m")),
        // Exactly representable offsets keep the two loose islands equal in size.
        ("apart", PAIR.replace("75cm,17cm,14cm", "2m,125mm,125mm")),
    ] {
        let v = check(name, &script, 24);
        assert!(
            v["findings"]
                .as_array()
                .unwrap()
                .iter()
                .all(|f| f["kind"] != "overlap"),
            "{name}: {v}"
        );
    }
}

#[test]
fn declaring_an_unrelated_contact_does_not_change_a_shallow_cut() {
    let script = "part Base at (0mm,0mm,0mm) = box(160mm,20mm,160mm) |> move(0mm,10mm,0mm)
part Plate at (0mm,19mm,0mm) = box(110mm,8mm,95mm) |> move(0mm,23mm,0mm)
part Badge at (0mm,27mm,0mm) = box(44mm,2mm,20mm) |> move(0mm,28mm,0mm)";
    let bare = check("plate", script, 36);
    let control = check("badge", &format!("{script}\ntouch Plate Badge"), 36);
    assert_eq!(bare["findings"], control["findings"]);
    assert_eq!(bare["warnings"], 1);
    let f = &bare["findings"][0];
    assert_eq!(f["kind"], "overlap");
    assert_eq!(f["a"], "Base");
    assert_eq!(f["b"], "Plate");
    assert_eq!(f["depth_mm"], 1.0);
}
