//! Silence is never a pass: `make` and `check` say whether the brief was measured.

use std::{fs, path::PathBuf, process::Command};

use serde_json::Value;
use sha2::{Digest, Sha256};

fn folder(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("reze-expect-{name}-{}", std::process::id()));
    fs::create_dir_all(&d).unwrap();
    d
}

/// Exit code, stdout and stderr.
fn reze(d: &PathBuf, args: &[&str]) -> (i32, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_reze")).current_dir(d).env("REZE_CACHE_DIR", d.join("cache")).args(args).output().unwrap();
    (o.status.code().unwrap(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
}

fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

/// A seat with a lump `over` meters above its top.
fn seat(over: f64) -> String {
    format!(
        "# expect seat: pieces 1\n# expect seat: bottom 0\npart seat = (box(40cm, 4cm, 30cm) |> move(0, 2cm, 0)) + (box(2cm, 2cm, 2cm) |> move(0, {}m, 0))\nshow seat\n",
        0.05 + over
    )
}

#[test]
fn a_lump_in_the_air_is_a_second_piece() {
    let d = folder("lump");
    fs::write(d.join("a.rz"), seat(0.001)).unwrap();
    let (code, _, said) = reze(&d, &["expect", "a.rz"]);
    assert_eq!(code, 1, "{said}");
    let (code, out, err) = reze(&d, &["make", "a.rz", "-o", "a.glb"]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("found 2 pieces, want 1") && err.contains("\nbrief: 1/2 expect pass"), "{err}");
    let made = json(&out);
    assert_eq!((made["brief"].as_str(), made["expect"]["failed"].as_u64()), (Some("1/2 expect pass"), Some(1)), "{out}");
    // `check` says it too; its exit code stays that of the model's own errors
    let (_, out, err) = reze(&d, &["check", "a.rz"]);
    assert!(out.ends_with("brief: 1/2 expect pass\n"), "{out}{err}");
    let (_, out, _) = reze(&d, &["check", "a.rz", "--json"]);
    assert_eq!(json(&out)["brief"], "1/2 expect pass", "{out}");
    let (_, out, _) = reze(&d, &["--json", "check", "a.rz"]);
    assert_eq!(json(&out)["result"]["brief"], "1/2 expect pass", "{out}");
    fs::remove_dir_all(&d).unwrap();
}

const WIDTH: &str = "# expect all: size x 1m\nlet w = 2m\nshow box(w, 20cm, 20cm) |> move(y: 10cm)\n";
const MISSED: &str = "line 1: expect all: size x 1m -> measured 2 m, want 1 m";

#[test]
fn check_keeps_geometry_and_script_failures_separate() {
    let d = folder("check_width");
    fs::write(d.join("width.rz"), WIDTH).unwrap();
    let (code, out, err) = reze(&d, &["check", "width.rz"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("NOT READY") && out.contains(MISSED) && out.ends_with("brief: 0/1 expect pass\n"), "{out}");
    for (args, detail) in [
        (vec!["check", "width.rz", "--json", "--html", "width.html"], Some("text")),
        (vec!["check", "width.rz", "--compact"], Some("first")),
        (vec!["check", "width.rz", "--totals-only"], None),
        (vec!["--json", "check", "width.rz"], Some("first")),
    ] {
        let (code, out, err) = reze(&d, &args);
        assert_eq!(code, 0, "{args:?}: {out}{err}");
        let reply = json(&out);
        assert_eq!(reply["ok"], true);
        let result = reply.get("result").unwrap_or(&reply);
        assert_eq!(result["errors"], 0);
        assert_eq!(result["brief"], "0/1 expect pass");
        assert_eq!(result["expect"]["of"], 1);
        assert_eq!(result["expect"]["failed"], 1);
        if let Some(key) = detail {
            assert!(result["expect"][key].as_str().unwrap().contains(MISSED), "{out}");
        } else {
            assert_eq!(result["expect"].as_object().unwrap().len(), 2);
            assert_eq!(result["geometry_status"], "clean");
        }
    }
    let html = fs::read_to_string(d.join("width.html")).unwrap();
    let data = html.split_once("id=\"data\">").unwrap().1.split_once("</script>").unwrap().0;
    let dashboard = json(data);
    assert_eq!(dashboard["report"]["expect"]["failed"], 1);
    assert!(dashboard["report"]["expect"]["text"].as_str().unwrap().contains(MISSED));
    let (code, out, err) = reze(&d, &["check", "width.rz", "--set", "w=1m", "--compact"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(json(&out)["expect"]["failed"], 0);
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn ship_keeps_drafts_and_distinguishes_the_profile_from_the_brief() {
    let d = folder("ship_width");
    fs::write(d.join("width.rz"), WIDTH).unwrap();
    let (code, out, err) = reze(&d, &["ship", "width.rz", "--for", "engine-a", "-o", "game"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("NOT READY") && out.contains(MISSED) && out.contains("brief: 0/1 expect pass"), "{out}");
    assert!(d.join("game/width_lod0.glb").is_file());
    let (code, out, err) = reze(&d, &["make", "width.rz", "--set", "w=1m", "-o", "bare.glb"]);
    assert_eq!(code, 0, "{out}{err}");
    // A GLB cannot apply script parameters. Refuse before writing a misleading draft.
    for compact in [false, true] {
        let mut args = vec!["ship", "bare.glb", "--for", "engine-a", "-o", "ignored", "--set", "w=2m"];
        if compact {
            args.insert(0, "--json");
        }
        let (code, out, err) = reze(&d, &args);
        assert_eq!(code, 2, "{args:?}: {out}{err}");
        if compact {
            let reply = json(&out);
            assert_eq!(reply["ok"], false);
            assert!(reply["error"]["cause"].as_str().unwrap().contains("--set needs a .rz"));
        } else {
            assert!(err.contains("--set needs a .rz"), "{err}");
        }
        assert!(!d.join("ignored").exists());
    }
    for (input, setting, failed) in [
        ("width.rz", None, Some(1u64)),
        ("width.rz", Some("w=1m"), Some(0)),
        ("bare.glb", None, None),
    ] {
        let mut args = vec!["--json", "ship", input, "--for", "engine-a", "-o", "other"];
        if let Some(w) = setting { args.extend(["--set", w]); }
        let (code, out, err) = reze(&d, &args);
        assert_eq!(code, 0, "{args:?}: {out}{err}");
        let reply = json(&out);
        let result = &reply["result"];
        assert_eq!(reply["ok"], true);
        assert_eq!(result["profile_pass"], true);
        assert_eq!(result["failed"], 0);
        assert_eq!(result["expect"]["failed"].as_u64(), failed);
        match failed {
            Some(1) => assert!(result["expect"]["first"].as_str().unwrap().contains(MISSED)),
            Some(_) => assert_eq!(result["brief"], "1/1 expect pass"),
            None => assert!(result["brief"].as_str().unwrap().contains("NOT CHECKED")),
        }
    }
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn touching_pieces_count_as_one() {
    let d = folder("touch");
    // flush, and within the 0.5 mm that holds what nothing moves apart
    for over in [0.0, 0.0004] {
        fs::write(d.join("a.rz"), seat(over)).unwrap();
        let (code, out, err) = reze(&d, &["make", "a.rz", "-o", "a.glb", "--no-check"]);
        assert_eq!(code, 0, "{over}: {out}{err}");
        assert_eq!(json(&out)["brief"], "2/2 expect pass", "{out}");
    }
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn without_expect_lines_nothing_was_checked() {
    let d = folder("none");
    fs::write(d.join("a.rz"), "part seat = box(10cm, 10cm, 10cm)\nshow seat\n").unwrap();
    let none = "NOT CHECKED (no \"# expect\" lines)";
    let (code, out, err) = reze(&d, &["make", "a.rz", "-o", "a.glb"]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains(&format!("\nbrief: {none}")), "{err}");
    let made = json(&out);
    assert_eq!(made["brief"], none);
    // not a warning on a clean model
    assert_eq!(made["check"]["warnings"], 0, "{out}");
    assert!(made.get("warnings").is_none(), "{out}");
    for file in ["a.rz", "a.glb"] {
        let (code, out, err) = reze(&d, &["check", file]);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("check: clean, 0 warnings") && out.ends_with(&format!("brief: {none}\n")), "{out}");
    }
    let (_, out, _) = reze(&d, &["--json", "make", "a.rz", "-o", "b.glb"]);
    assert_eq!(json(&out)["result"]["brief"], none, "{out}");
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn vary_measures_the_brief_on_each_built_variant() {
    let d = folder("vary");
    let script = "let w = 2m\nshow box(w, 20cm, 20cm) |> move(y: 10cm)\n";
    fs::write(d.join("width.rz"), format!("# expect all: size x 1m\n{script}")).unwrap();
    for compact in [false, true] {
        let mut args = vec!["vary", "width.rz", "--set", "w=1m,2m,2kg", "--size", "128", "--out", "sheet"];
        if compact {
            args.insert(0, "--json");
        }
        let (code, out, err) = reze(&d, &args);
        // The sheet succeeded. The second draft misses the brief, and the third did not build.
        assert_eq!(code, 0, "{out}{err}");
        let reply = json(&out);
        let result = if compact {
            assert_eq!(reply["ok"], true);
            &reply["result"]
        } else {
            &reply
        };
        let checks = &result["checks"];
        let rows = json(&fs::read_to_string(d.join("sheet/variants.json")).unwrap());
        let png = fs::read(d.join("sheet/contact_sheet.png")).unwrap();
        let digest = format!("{:x}", Sha256::digest(png));
        assert_eq!(rows["contact_sheet_sha256"].as_str(), Some(digest.as_str()));
        for (i, id) in ["A1", "A2"].iter().copied().enumerate() {
            let row = &rows["variants"][i];
            assert_eq!(row["id"], id);
            for key in ["check_clean", "check_errors", "check_warnings", "brief", "expect", "not_checked"] {
                assert_eq!(row[key], checks[id][key], "{out}");
            }
            assert_eq!(row["check_errors"], 0);
            assert_eq!(row["expect"]["of"], 1);
            assert!(row["failed"].is_null() && d.join(format!("sheet/{id}.glb")).is_file());
        }
        assert_eq!(checks["A1"]["check_clean"], true);
        assert_eq!(checks["A1"]["brief"], "1/1 expect pass");
        assert_eq!(checks["A1"]["expect"]["failed"], 0);
        assert_eq!(checks["A2"]["check_clean"], false);
        assert_eq!(checks["A2"]["brief"], "0/1 expect pass");
        assert_eq!(checks["A2"]["expect"]["failed"], 1);
        let why = checks["A2"]["expect"]["text"].as_str().unwrap();
        for detail in ["line 1: expect all: size x 1m", "measured 2 m, want 1 m", "allowed 1 mm"] {
            assert!(why.contains(detail), "{why}");
        }
        assert!(checks.get("A3").is_none() && rows["variants"][2]["failed"].is_string());
        assert!(result["not_built"][0].as_str().unwrap().contains("A3"));
    }

    // Pick is a source rewrite. An old manifest cannot certify the current script.
    fs::write(d.join("width.rz"), script).unwrap();
    let path = d.join("sheet/variants.json");
    let mut legacy = json(&fs::read_to_string(&path).unwrap());
    legacy.as_object_mut().unwrap().remove("contact_sheet_sha256");
    for row in legacy["variants"].as_array_mut().unwrap() {
        for key in ["expect", "brief", "not_checked"] {
            row.as_object_mut().unwrap().remove(key);
        }
    }
    fs::write(path, legacy.to_string()).unwrap();
    let (code, out, err) = reze(&d, &["vary", "width.rz", "--pick", "A1", "--out", "sheet"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(json(&out)["brief"].as_str().unwrap().contains("NOT CHECKED"));
    let (code, out, err) = reze(&d, &["vary", "width.rz", "--set", "w=1m", "--out", "none", "--size", "128"]);
    assert_eq!(code, 0, "{out}{err}");
    let reply = json(&out);
    let absent = &reply["checks"]["A1"];
    assert_eq!(absent["brief"], "NOT CHECKED (no \"# expect\" lines)");
    assert!(absent["expect"].is_null());
    fs::remove_dir_all(&d).unwrap();
}
