//! Exercise the real pack across CLI processes and compare with fresh builds.
use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};

struct Case(PathBuf);

impl Case {
    fn new(name: &str) -> Self {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn make(&self, script: &str, args: &[&str]) -> (Value, Vec<u8>, String) {
        fs::write(self.0.join("model.rz"), script).unwrap();
        let run = Command::new(env!("CARGO_BIN_EXE_reze"))
            .current_dir(&self.0)
            .args(["make", "model.rz", "-o", "model.glb", "--cache", "cache", "--times"])
            .args(args)
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&run.stderr);
        let stats: Value = serde_json::from_slice(&run.stdout).unwrap_or_else(|_| panic!("{log}"));
        let errors = stats["check"]["errors"].as_u64().unwrap_or(0);
        assert_eq!(run.status.code(), Some(i32::from(errors != 0)), "{log}");
        let diagnostics = log
            .lines()
            .filter(|s| {
                s.starts_with("ERROR ")
                    || s.starts_with("warning ")
                    || s.starts_with("allowed ")
                    || s.starts_with("not checked:")
            })
            .collect::<Vec<_>>()
            .join("\n");
        (stats, fs::read(self.0.join("model.glb")).unwrap(), diagnostics)
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn copied_label_images_keep_independent_materials_across_an_edit() {
    let c = Case::new("labels");
    let label = |folder: &str, blue: u8| {
        let dir = c.0.join(folder);
        fs::create_dir_all(&dir).unwrap();
        let rgb: Vec<_> = (0u8..=255)
            .cycle()
            .take(64 * 64)
            .flat_map(|x| [x, 255 - x, blue])
            .collect();
        fs::write(
            dir.join("label.png"),
            reze_tex::png_enc::encode_rgb8_png(64, &rgb).unwrap(),
        )
        .unwrap();
    };
    label("left", 20);
    label("right", 20);
    let script = r#"show box(40cm, 60cm, 2cm) |> texture("image", 40cm, "left/label.png") |> res(256)
show box(40cm, 60cm, 2cm) |> move(42cm, 0m, 0m) |> texture("image", 40cm, "right/label.png") |> res(256)
show box(40cm, 60cm, 2cm) |> move(84cm, 0m, 0m) |> texture("image", 40cm, "right/label.png") |> res(256)"#;
    let (cold, before, _) = c.make(script, &[]);
    let made = |stats: &Value| {
        stats["made"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["kind"] == "map")
            .count()
    };
    assert_eq!(made(&cold), 1);
    assert_eq!(cold["render"]["materials"], 2);
    assert_eq!(cold["render"]["texture_sets"], 1);
    assert_eq!(c.make(script, &[]).1, before);

    label("right", 210);
    let (edit, after, _) = c.make(script, &[]);
    assert_eq!(made(&edit), 1);
    assert_eq!(edit["cache"]["map"]["found"], 1);
    assert_eq!(edit["render"]["materials"], 2);
    assert_eq!(edit["render"]["texture_sets"], 2);
    // Two color images, one unchanged normal and one unchanged packed map.
    assert_eq!(edit["render"]["referenced_images"], 4);
    assert_ne!(before, after);
    assert_eq!(after, c.make(script, &["--no-cache"]).1);
}

#[test]
fn paint_reuses_checks_but_placement_and_tolerances_invalidate_them() {
    let c = Case::new("repaint");
    let a = r##"show box(1m, 1m, 1m) |> paint("#a44830", 0.5)"##;
    let b = a.replace("#a44830", "#904380");
    let (cold, old, _) = c.make(a, &[]);
    assert_eq!(cold["check_reused"], false);
    let (warm, painted, _) = c.make(&b, &[]);
    assert_eq!(warm["check_reused"], true);
    assert_ne!(old, painted);
    let (fresh, reference, _) = c.make(&b, &["--no-cache"]);
    assert_eq!(fresh["check_reused"], false);
    assert_eq!(painted, reference);
    assert_eq!(c.make(&b, &["--gap", "1mm"]).0["check_reused"], false);
    assert_eq!(c.make(&b, &["--tol", "1mm"]).0["check_reused"], false);
    let moved = format!("{b} |> move(2mm, 0m, 0m)");
    assert_eq!(c.make(&moved, &["--no-check"]).0.get("check"), None);
    assert_eq!(c.make(&moved, &[]).0["check_reused"], false);
    assert_eq!(c.make(&moved, &[]).0["check_reused"], true);
}

#[test]
fn cached_failures_are_still_failures_and_a_clip_edit_is_checked_again() {
    let c = Case::new("swing");
    let script = "show box(10cm, 1m, 10cm) + (box(3m, 5cm, 3m) |> move(0m, -52cm, 0m)) + (box(10cm, 1m, 10cm) |> move(10cm, 0m, 60cm))
part door at (12cm, 0m, 0m) on body hinge y 0deg..80deg = box(1m, 90cm, 4cm) |> move(64cm, 0m, 0m)
clip open(1s) { door 0s: 0deg, 1s: -90deg }";
    let (a, _, messages) = c.make(script, &[]);
    assert!(a["check"]["errors"].as_u64().unwrap() > 0);
    assert!(messages.contains("ERROR "));
    let (b, _, again) = c.make(script, &[]);
    assert_eq!(b["check_reused"], true);
    for k in ["first", "errors", "warnings"] {
        assert_eq!(a["check"][k], b["check"][k]);
    }
    assert_eq!(again, messages);
    let safe = script.replace("-90deg", "25deg");
    let (changed, _, log) = c.make(&safe, &[]);
    assert_eq!(changed["check_reused"], false);
    assert_eq!(log, c.make(&safe, &["--no-cache"]).2);
    assert_ne!(messages, log);
    assert_eq!(c.make(&safe.replace("80deg", "10deg"), &[]).0["check_reused"], false);
}

#[test]
fn ordinary_make_checks_the_exact_bytes_it_writes() {
    let c = Case::new("plain-check");
    for model in [
        r##"show box(10cm, 2cm, 3cm) |> texture("foam_grip", 12cm, "#343638", "#202224") |> res(256)
# expect body: size x 10cm"##,
        "show box(1m, 1m, 1m)
part door at (50cm, 0m, 0m) on body hinge y 0deg..80deg = box(1m, 90cm, 4cm) |> move(1m, 0m, 0m)
clip open(1s) { door 0s: 0deg, 1s: -90deg }",
    ] {
        let (checked, bytes, _) = c.make(model, &[]);
        let (stream, reference, _) = c.make(model, &["--no-check"]);
        assert!(bytes == reference);
        assert_eq!(checked["glb_bytes"], bytes.len());
        assert_eq!(checked["render"], stream["render"]);
        assert!(stream.get("check").is_none());
        for step in ["write", "output", "check", "bounds", "expect", "report", "tidy"] {
            assert!(checked["times"][step]["ms"].is_number(), "{step}: {checked}");
        }
        assert!(checked["times"].get("check_input").is_none());
        if model.contains("clip open") {
            assert!(checked["check"]["errors"].as_u64().unwrap() > 0);
            assert!(bytes.windows(11).any(|s| s == b"reze_motion"));
        }
    }
}

#[test]
fn packed_outputs_keep_the_independent_plain_check() {
    let c = Case::new("packed-check");
    let model = "show box(1m, 1m, 1m) |> bevel(2cm, 3)";
    let (base, plain, _) = c.make(model, &[]);
    for args in [
        &["--quantize"][..], &["--compress"], &["--instancing"],
        &["--optimize"], &["--lods", "2"],
    ] {
        let (packed, bytes, _) = c.make(model, args);
        assert!(packed["times"]["check_input"]["ms"].is_number(), "{args:?}");
        assert_eq!(packed["check_reused"], true, "{args:?}");
        assert_eq!(packed["check"]["warnings"], base["check"]["warnings"]);
        if args[0] == "--quantize" {
            assert_ne!(plain.len(), bytes.len());
        }
    }
}

#[test]
fn sheets_replay_as_a_unit_and_damaged_pixels_are_rebuilt() {
    let c = Case::new("sheets");
    let a = r##"atlas(128, 1, 64)
show box(20cm, 20cm, 20cm) |> paint("#b4523a", 0.4)"##;
    let (first, original, _) = c.make(a, &[]);
    assert_eq!(first["atlas_reused"], false);
    let (again, warm, _) = c.make(a, &[]);
    assert_eq!(again["atlas_reused"], true);
    assert_eq!(again["check_reused"], true);
    assert_eq!(again["atlas"], first["atlas"]);
    assert_eq!(warm, original);

    let pack = fs::read_dir(c.0.join("cache")).unwrap().next().unwrap().unwrap().path();
    let mut bytes = fs::read(&pack).unwrap();
    let png = bytes.windows(8).position(|b| b == b"\x89PNG\r\n\x1a\n").unwrap();
    bytes[png] ^= 1;
    fs::write(&pack, bytes).unwrap();
    let (repaired, rebuilt, _) = c.make(a, &[]);
    assert_eq!(repaired["atlas_reused"], false);
    assert_eq!(rebuilt, original);
    assert_eq!(c.make(a, &[]).0["atlas_reused"], true);

    // A larger sheet limit invalidates the plan but the same small charts can
    // still fit the same sheet. Compare every variant with its uncached build.
    for (changed, changes_bytes) in [
        (a.replace("#b4523a", "#1245fe"), true),
        (a.replace("128", "256"), false),
        (a.replace("20cm", "21cm"), true),
    ] {
        let (info, output, _) = c.make(&changed, &[]);
        assert_eq!(info["atlas_reused"], false);
        if changes_bytes {
            assert!(output != original, "expected a changed export for {changed}");
        }
        let (hot, hot_output, _) = c.make(&changed, &[]);
        assert_eq!(hot["atlas_reused"], true);
        let (fresh, reference, _) = c.make(&changed, &["--no-cache"]);
        assert_eq!(fresh["atlas_reused"], false);
        assert_eq!(output, reference);
        assert_eq!(hot_output, reference);
    }
}

#[test]
fn fresh_assembly_matches_wire_replay_after_cached_edits_and_height_file_changes() {
    let case = Case::new("declaration_edits");
    let hill = case.0.join("hill.csv");
    fs::write(&hill, "0 1 2\n3 5 4\n2 1 0\n").unwrap();
    let source = r##"let rise = 50cm
show height_grid("hill.csv", 3m, rise) |> paint("#669244", 0.82)
part marker = box(8cm, 60cm, 8cm) |> move(0m, rise + 36cm, 0m) |> paint("#e37a13")
"##;
    let build = |rise: &str| {
        let (first, bytes, messages) = case.make(source, &["--set", rise]);
        let (warm, again, repeated) = case.make(source, &["--set", rise, "--emit", "model.jsonl"]);
        let (fresh, uncached, reference) = case.make(source, &["--set", rise, "--no-cache"]);
        assert_eq!(first["check_reused"], false);
        assert_eq!(warm["check_reused"], true);
        assert_eq!(fresh["check_reused"], false);
        assert_eq!(messages, repeated);
        assert_eq!(messages, reference);
        assert_eq!(bytes, again);
        assert_eq!(bytes, uncached);
        fs::remove_file(case.0.join("model.glb")).unwrap();
        let replay = Command::new(env!("CARGO_BIN_EXE_reze"))
            .current_dir(&case.0)
            .args(["run-script", "model.jsonl"])
            .output()
            .unwrap();
        assert!(replay.status.success(), "{}", String::from_utf8_lossy(&replay.stderr));
        // Only make adds a reze_motion manifest. Compare the full scene JSON
        // outside that manifest, and require a byte-identical binary chunk.
        let split = |data: &[u8]| {
            let end = 20 + u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
            let scene: Value = serde_json::from_slice(&data[20..end]).unwrap();
            (scene, data[end..].to_vec())
        };
        let (mut made, payload) = split(&bytes);
        let (wire, replayed) = split(&fs::read(case.0.join("model.glb")).unwrap());
        let extras = made.as_object_mut().unwrap().remove("extras").unwrap();
        assert!(extras["reze_motion"].is_object() && extras.as_object().unwrap().len() == 1);
        assert_eq!(made, wire);
        assert_eq!(payload, replayed);
        bytes
    };
    let first = build("rise=50cm");
    let taller = build("rise=70cm");
    assert_ne!(first, taller);
    fs::write(hill, "0 1 2\n4 5 3\n2 1 0\n").unwrap();
    assert_ne!(taller, build("rise=70cm"));
}

#[test]
fn raw_height_meshes_match_emitted_glbs_with_and_without_the_cache() {
    let case = Case::new("raw_height");
    let grid = case.0.join("grid.csv");
    fs::write(&grid, "-1.2 3.14159 0.5 1\n7 0 0.1 9\n0.3333 2.5 2 1\n").unwrap();
    let source = r##"let rise = 57cm
show height_grid("grid.csv", 3.71m, rise) |> paint("#c3472e", 0.73)
"##;
    let build = |rise: &str| {
        let (cold, first, warnings) = case.make(source, &["--set", rise]);
        let (warm, again, repeated) = case.make(source, &["--set", rise]);
        let (wire, emitted, diagnostics) = case.make(source, &["--set", rise, "--emit", "model.jsonl", "--no-cache"]);
        let (_, fresh, _) = case.make(source, &["--set", rise, "--no-cache"]);
        assert_eq!(cold["check_reused"], false);
        assert_eq!(warm["check_reused"], true);
        assert_eq!(wire["check_reused"], false);
        for field in ["rev", "nodes", "meshes", "materials", "total_triangles", "size"] {
            assert_eq!(cold[field], wire[field], "{field}");
        }
        assert_eq!(warnings, diagnostics);
        assert_eq!(repeated, warnings);
        assert!(first == again && first == emitted && first == fresh, "mesh changed on replay");
        first
    };
    let before = build("rise=57cm");
    let taller = build("rise=87cm");
    assert!(before != taller);
    fs::write(grid, "0 1 5\n1 4 2\n1 0 0\n").unwrap();
    assert!(taller != build("rise=87cm"));
}
