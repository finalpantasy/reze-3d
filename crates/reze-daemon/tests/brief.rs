//! Exercise the public CLI, including its exit codes and the single stdout record.
use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};

const PLATE: &str = "let w = 20mm\nshow box(w, 4mm, w) |> move(0mm, 2mm, 0mm)\n";

struct Trial(PathBuf);

impl Trial {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("brief-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("plate.rz"), PLATE).unwrap();
        Self(dir)
    }

    fn call(&self, args: &[&str], code: i32) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_reze"))
            .current_dir(&self.0)
            .env("REZE_CACHE_DIR", self.0.join("cache"))
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(code), "{args:?} {text} {err}");
        assert_eq!(text.lines().count(), 1, "{args:?} {text} {err}");
        assert!(text.len() < 1600, "{args:?} {text}");
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["job"], args[usize::from(args[0] == "--json")]);
        assert_eq!(v["ok"], code == 0, "{text}");
        if code == 0 {
            assert!(
                v["result"].is_object() && v.get("error").is_none(),
                "{text}"
            );
        } else {
            let e = &v["error"];
            assert!(e.get("line").is_some(), "{text}");
            for k in ["cause", "fix"] {
                assert!(e[k].as_str().is_some_and(|s| !s.is_empty()), "{text}");
            }
        }
        v
    }

    fn ok(&self, args: &[&str]) -> Value {
        self.call(&[&["--json"][..], args].concat(), 0)["result"].take()
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn guide_examples_and_help_are_short_even_for_long_topics() {
    let t = Trial::new("learn");
    let words = t.ok(&["guide", "words"]);
    assert!(words["lines"].as_u64().unwrap() > 1);
    assert!(words["text"].as_str().unwrap().ends_with('…'));
    assert!(t.ok(&["examples", "pipe_elbow"])["text"]
        .as_str()
        .unwrap()
        .contains("pipe_elbow.rz"));
    assert!(t.ok(&["make", "--help"])["usage"]
        .as_str()
        .unwrap()
        .contains("-o"));
    t.call(&["--json", "not-a-job"], 2);
}

#[test]
fn make_check_info_convert_pack_and_ship_report_the_saved_model() {
    let t = Trial::new("build");
    let plan = t.ok(&["make", "plate.rz", "--share-plan"]);
    assert_eq!(plan["draws"], 1);
    assert_eq!(plan["worthwhile"], true);
    let made = t.ok(&["make", "plate.rz", "-o", "a.glb", "--no-cache"]);
    assert_eq!(made["out"], "a.glb");
    assert_eq!(made["total_triangles"], 12);
    assert_eq!(made["draw_calls"], 1);
    assert_eq!(made["check"]["errors"], 0);
    assert_eq!(t.ok(&["check", "a.glb"])["triangles"], 12);
    let info = t.ok(&["info", "a.glb"]);
    assert_eq!(info["bytes"], made["glb_bytes"]);
    assert_eq!(info["size"].as_array().unwrap().len(), 3);
    assert!(info["parts"].is_number());
    assert_eq!(t.ok(&["convert", "a.glb", "-o", "b.glb"])["triangles"], 12);
    assert_eq!(
        t.ok(&["pack-ktx2", "b.glb", "c.glb", "--zstd"])["grew"],
        false
    );
    assert!(t.0.join("c.glb").is_file());
    let shipped = t.ok(&["ship", "plate.rz", "--for", "engine-a", "-o", "engine"]);
    assert_eq!(shipped["failed"], 0);
    assert!(t
        .0
        .join("engine")
        .join(shipped["files"][0].as_str().unwrap())
        .is_file());
    t.call(
        &[
            "--json", "ship", "plate.rz", "--for", "engine-a", "-o", "engine", "--watch",
        ],
        2,
    );
}

#[test]
fn edit_validates_before_saving_and_never_replaces_its_input() {
    let t = Trial::new("edit");
    let out = t.ok(&["edit", "plate.rz", "w", "22mm", "-o", "new.rz"]);
    assert_eq!(out["triangles"], 12);
    let read = |f| fs::read_to_string(t.0.join(f)).unwrap();
    let good = PLATE.replace("20mm", "22mm");
    assert_eq!(read("new.rz"), good);
    let bad = t.call(&["edit", "plate.rz", "w", "12deg", "-o", "new.rz"], 1);
    assert_eq!(bad["error"]["line"], 2);
    assert_eq!(read("new.rz"), good);
    t.call(
        &[
            "--json",
            "edit",
            "plate.rz",
            "w",
            "24mm",
            "-o",
            "./plate.rz",
        ],
        1,
    );
    assert_eq!(read("plate.rz"), PLATE);
}

#[test]
fn measure_whole_part_gap_and_point_in_meters() {
    let t = Trial::new("measure");
    fs::write(
        t.0.join("two.rz"),
        format!("{PLATE}part lug = box(w, 4mm, w) |> move(0mm, 16mm, 0mm)\n"),
    )
    .unwrap();
    let whole = t.call(&["measure", "plate.rz"], 0);
    assert!(whole["result"]["meters"]
        .as_str()
        .unwrap()
        .contains("0.02 0.004 0.02"));
    for (args, want) in [
        (&["--part", "lug"][..], "lug"),
        (&["--gap", "body", "lug"][..], "gap 0.01 m"),
        (&["--at", "0", "0.002", "0"][..], "body"),
    ] {
        let v = t.ok(&[&["measure", "two.rz"][..], args].concat());
        assert!(v["meters"].as_str().unwrap().contains(want), "{v}");
    }
    t.call(
        &["--json", "measure", "plate.rz", "--at", "NaN", "0", "0"],
        1,
    );
}

#[test]
fn mask_vary_and_measure_reference_keep_numeric_values() {
    let t = Trial::new("variants");
    let paint = t.ok(&["mask", "plate.rz", r#"stripe(2mm, "up", 2mm)"#]);
    let share = paint["parts"][0]["share"].as_f64().unwrap();
    assert!((0.14..0.15).contains(&share), "{paint}");
    let v = t.ok(&[
        "vary",
        "plate.rz",
        "--set",
        "w=20mm,24mm",
        "--out",
        "tiles",
        "--size",
        "192",
    ]);
    assert_eq!(v["variants"], 2);
    let m = t.ok(&[
        "measure-ref",
        v["contact_sheet"].as_str().unwrap(),
        "--known",
        "10,10 110,10 = 1m",
        "--points",
        "width: 10,10 60,10",
    ]);
    assert_eq!(m["sizes"][0]["m"], 0.5);
}

#[test]
fn picture_jobs_report_bad_inputs_without_a_gpu_and_keep_visual_findings() {
    let t = Trial::new("pictures");
    t.call(&["--json", "shot", "plate.rz", "-o", "invalid.jpg"], 1);
    t.ok(&["make", "plate.rz", "-o", "a.glb", "--no-cache"]);
    let v = t.call(&["--json", "compare", "a.glb"], 1);
    assert!(v["error"]["cause"].as_str().unwrap().contains("--ref"));
    let v = t.call(&["--json", "look-check", "a.glb"], 3);
    assert_eq!(v["result"]["found"][0]["kind"], "blank");
    assert_eq!(v["error"]["cause"], v["result"]["found"][0]["text"]);
}

#[test]
fn script_errors_pair_the_line_with_its_own_cause_and_correction() {
    let t = Trial::new("diagnostic");
    let override_error = t.call(&["--json", "check", "plate.rz", "--set", "w=oops"], 2);
    assert!(override_error["error"]["cause"]
        .as_str()
        .unwrap()
        .contains("--set w"));
    fs::write(
        t.0.join("bad.rz"),
        "let width = 20mm\nlet h = 5mm\nshow box(widht, h, 5mm)\n",
    )
    .unwrap();
    for job in ["make", "check", "measure"] {
        let v = t.call(
            &["--json", job, "bad.rz"],
            if job == "check" { 2 } else { 1 },
        );
        assert_eq!(v["error"]["line"], 3);
        assert!(v["error"]["cause"].as_str().unwrap().contains("widht"));
        assert_eq!(v["error"]["fix"], "show box(width, h, 5mm)");
    }
    fs::write(t.0.join("bad.rz"), "let w = 20mm\nshow box(w, 12deg, 5mm)").unwrap();
    let v = t.call(&["check", "bad.rz", "--json"], 2);
    assert_eq!(v["error"]["line"], 2);
    assert!(v["error"]["fix"]
        .as_str()
        .unwrap()
        .contains("box(width, height, depth"));
    let v = t.call(&["--json", "make", "missing.rz"], 1);
    assert!(v["error"]["line"].is_null());
    assert!(v["error"]["fix"].as_str().unwrap().contains("path"));
}

#[test]
fn a_failed_check_keeps_the_written_model_and_an_actionable_finding() {
    let t = Trial::new("crossing");
    fs::write(t.0.join("bad.rz"),"show box(1m, 1m, 1m)\npart slider at (0m, 0m, 0m) on body slide x -1m..1m = box(20cm, 20cm, 20cm) |> move(45cm, 0m, 0m)\n").unwrap();
    let a = t.call(
        &["--json", "make", "bad.rz", "-o", "bad.glb", "--no-cache"],
        1,
    );
    assert_eq!(a["result"]["check"]["errors"], 1);
    assert!(t.0.join("bad.glb").is_file());
    let b = t.call(&["--json", "check", "bad.glb"], 1);
    assert_eq!(b["result"]["first"]["kind"], "crossing");
    for v in [a, b] {
        assert!(
            v["error"]["cause"].as_str().unwrap().contains("slider"),
            "{v}"
        );
        assert!(v["error"]["fix"].as_str().unwrap().contains("move"), "{v}");
    }
}
