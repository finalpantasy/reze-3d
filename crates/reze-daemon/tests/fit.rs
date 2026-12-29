//! Public workflow with analytic reference images, no renderer or GPU.
use reze_eyes::image::{self, Img};
use serde_json::{json, Value};
use std::{fs, path::PathBuf, process::Command};

const BOX: &str = "# keep dimensions editable\nlet w = 120cm # width\nlet h = 800mm\nlet d = 1.5m\nlet base = h / 2\nshow box(w,h,d) |> move(0m,base,0m)\n";

struct Case(PathBuf);

impl Case {
    fn new(name: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("fit-{name}-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("refs")).unwrap();
        fs::write(root.join("original.rz"), BOX).unwrap();
        let case = Self(root);
        case.picture("front.png", 90);
        case.picture("side.png", 110);
        case
    }

    fn picture(&self, name: &str, width: usize) {
        let mut image = Img::new(160, 120, [0, 0, 0, 255]);
        for y in 35..85 {
            for x in (80 - width / 2)..(80 + width / 2) {
                image.px[y * 160 + x] = [255, 255, 255, 255];
            }
        }
        image.save(&self.0.join("refs").join(name)).unwrap();
    }

    fn call(&self, args: &[&str], code: i32) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_reze"))
            .current_dir(&self.0)
            .env("REZE_CACHE_DIR", self.0.join("cache"))
            .env("RAYON_NUM_THREADS", "2")
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}\n{text}\n{err}");
        if code == 0 {
            text
        } else {
            err
        }
    }

    fn fit(&self, spec: &Value, dir: &str, rest: &[&str]) -> Value {
        fs::write(self.0.join("refs/fit.json"), spec.to_string()).unwrap();
        let output = self.call(
            &[
                &["fit", "original.rz", "--spec", "refs/fit.json", "-o", dir, "--json"][..],
                rest,
            ]
            .concat(),
            0,
        );
        assert_eq!(output.lines().count(), 1);
        let summary: Value = serde_json::from_str(&output).unwrap();
        let read = |file| -> Value { serde_json::from_slice(&fs::read(self.0.join(dir).join(file)).unwrap()).unwrap() };
        assert_eq!(summary, read("summary.json"));
        assert_eq!(summary["overrides"], read("overrides.json"));
        summary
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn view(image: &str, az: i32) -> Value {
    json!({"image":image,"mask":image,"camera":{
        "azimuth_deg":az,"elevation_deg":0,"center_m":[0,0.5,0],"px_per_m":50
    }})
}

fn config() -> Value {
    json!({
        "parameters":[{"name":"w","unit":"cm","min":80,"max":240},
                      {"name":"d","unit":"m","min":0.8,"max":2.6}],
        "fixed":[{"name":"h","unit":"cm","value":100}],
        "budget":24, "views":[view("front.png",0),view("side.png",90)]
    })
}

fn value(v: &Value, i: usize) -> f64 {
    v["parameters"][i]["value"].as_f64().unwrap()
}

#[test]
fn two_views_recover_dimensions_and_reopen_with_measure_ref_and_compare() {
    let c = Case::new("two");
    c.call(
        &[
            "measure-ref",
            "refs/front.png",
            "--view",
            "front",
            "--known",
            "35,85 125,85 = 1.8m",
            "--origin",
            "80,85",
            "-o",
            "refs/cam",
        ],
        0,
    );
    let mut spec = config();
    spec["views"][0]["camera"] = json!("cam/report.json");
    let s = c.fit(&spec, "out", &[]);
    assert!(
        (value(&s, 0) - 180.).abs() < 0.5 && (value(&s, 1) - 2.2).abs() < 0.005,
        "{s}"
    );
    assert_eq!(s["overrides"]["h"], "100cm");
    assert!(s["evaluations"].as_u64().unwrap() <= 24);
    assert_eq!(s["invalid"], 0);
    for v in s["views"].as_array().unwrap() {
        assert!(v["after"]["iou"].as_f64().unwrap() > 0.99);
        assert!(v["before"]["iou"].as_f64().unwrap() < 0.75);
        for key in ["before_overlay", "overlay"] {
            let img = image::load(&c.0.join("out").join(v[key].as_str().unwrap())).unwrap();
            assert_eq!((img.w, img.h), (160, 120));
        }
    }
    assert_eq!(fs::read_to_string(c.0.join("original.rz")).unwrap(), BOX);
    let best = fs::read_to_string(c.0.join("out/best.rz")).unwrap();
    assert!(best.contains("# width") && best.contains("let base = h / 2"));
    c.call(&["check", "out/best.rz"], 0);
    c.call(&["make", "out/best.rz", "-o", "box.glb", "--no-cache"], 0);
    let compare = [
        "compare",
        "box.glb",
        "--ref",
        "refs/front.png",
        "--mask",
        "refs/front.png",
        "--camera",
        "refs/cam/report.json",
        "--json",
        "-o",
        "compared",
    ];
    let report: Value = serde_json::from_str(&c.call(&compare, 0)).unwrap();
    assert!(report["outline_overlap"].as_f64().unwrap() > 0.95, "{report}");
    spec["views"][0]["camera"] = json!("../compared/report.json");
    let second = c.fit(&spec, "again", &[]);
    assert_eq!(s["overrides"], second["overrides"]);
}

#[test]
fn holdout_cannot_reveal_depth_or_move_the_fit() {
    let c = Case::new("held");
    let mut spec = config();
    spec["views"].as_array_mut().unwrap().pop();
    let single = c.fit(&spec, "front", &[]);
    spec["holdout"] = json!([view("side.png", 90)]);
    let held = c.fit(&spec, "held", &[]);
    assert_eq!(held["parameters"], single["parameters"]);
    assert_eq!(held["evaluations"], single["evaluations"]);
    assert_eq!(held["parameters"][1]["uncertainty"], "unobserved");
    assert_eq!(value(&held, 1), 1.5);
    assert!(held["holdout"][0]["after"]["iou"].as_f64().unwrap() < 0.75);
    assert!(c.0.join("held/holdout-overlay-1.png").exists());
    let tiny = c.fit(&spec, "one", &["--budget=1"]);
    assert_eq!(tiny["evaluations"], 1);
    assert_eq!(tiny["parameters"][0]["uncertainty"], "untested");
    assert_eq!(value(&tiny, 0), 120.);
    assert_eq!(tiny["views"][0]["before"], tiny["views"][0]["after"]);
}

#[test]
fn a_landmark_can_locate_a_detail_inside_the_silhouette() {
    let c = Case::new("mark");
    let script = r#"
let offset = -12cm
let wall = box(1.8m,1m,50cm) |> move(0m,50cm,0m)
show wall
part body_badge at (offset,50cm,26cm) on body = box(8cm,6cm,2cm) |> move(offset,50cm,26cm)
"#;
    fs::write(c.0.join("original.rz"), script).unwrap();
    let mut spec = json!({
        "parameters":[{"name":"offset","unit":"cm","min":-60,"max":60}],
        "views":[view("front.png",0)],"budget":16
    });
    let unmarked = c.fit(&spec, "none", &[]);
    assert_eq!(unmarked["parameters"][0]["uncertainty"], "unobserved");
    spec["views"][0]["landmarks"] = json!([{"part":"body_badge","pixel":[96,60]}]);
    let marked = c.fit(&spec, "marked", &[]);
    assert!((value(&marked, 0) - 32.).abs() < 0.2, "{marked}");
    assert!(marked["views"][0]["after"]["landmark_px"].as_f64().unwrap() < 0.1);

    // A second picture has the same outline but shows a different badge position.
    spec["views"] = json!([spec["views"][0], spec["views"][0]]);
    spec["views"][1]["landmarks"][0]["pixel"] = json!([84, 60]);
    let split = c.fit(&spec, "conflict", &[]);
    assert!(split["views"][0]["after"]["iou"].as_f64().unwrap() > 0.99);
    assert!(split["warnings"].to_string().contains("landmark RMS"), "{split}");
}

#[test]
fn a_width_initially_below_the_clearance_can_be_recovered() {
    let c = Case::new("clearance");
    fs::write(c.0.join("original.rz"), BOX.replace("box(w,", "box(max(w,1.5m),")).unwrap();
    let mut spec = config();
    spec["views"].as_array_mut().unwrap().pop();
    spec["parameters"].as_array_mut().unwrap().pop();
    spec["parameters"][0]["max"] = json!(280);
    let report = c.fit(&spec, "out", &[]);
    assert!((value(&report, 0) - 180.).abs() < 0.5, "{report}");
    assert_eq!(report["parameters"][0]["uncertainty"], "observed");
    assert!(report["evaluations"].as_u64().unwrap() <= 24);
}

#[test]
fn very_small_budgets_report_shared_probes_and_preserve_the_fixed_input() {
    let c = Case::new("shared");
    let mut spec = config();
    for n in [2, 3] {
        spec["budget"] = json!(n);
        let r = c.fit(&spec, &format!("out{n}"), &[]);
        assert_eq!(r["evaluations"], n);
        assert!(r["loss"].as_f64().unwrap() < r["initial_loss"].as_f64().unwrap());
        assert_eq!(r["overrides"]["h"], "100cm");
        assert!(r["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["uncertainty"] == "untested"));
        assert!(r["warnings"].to_string().contains("tried together"));
    }
}

#[test]
fn failures_use_budget_and_never_displace_a_valid_model() {
    let c = Case::new("validity");
    fs::write(c.0.join("original.rz"), format!("# expect all: size x 1.2m\n{BOX}")).unwrap();
    let mut spec = config();
    spec["parameters"].as_array_mut().unwrap().pop();
    spec["budget"] = json!(5);
    let kept = c.fit(&spec, "kept", &[]);
    assert_eq!(value(&kept, 0), 120.);
    assert!(kept["invalid"].as_u64().unwrap() > 0);
    assert_eq!(kept["evaluations"], 5);
    fs::write(c.0.join("original.rz"), format!("# expect all: size x 8m\n{BOX}")).unwrap();
    let error = c.call(
        &[
            "fit",
            "original.rz",
            "--spec",
            "refs/fit.json",
            "-o",
            "bad",
            "--budget",
            "3",
        ],
        1,
    );
    assert!(error.contains("no valid model in 3 evaluations"), "{error}");
    assert!(!c.0.join("bad").exists());
}

#[test]
fn rejects_unsafe_destinations_and_ambiguous_requests() {
    let c = Case::new("errors");
    let path = c.0.join("refs/fit.json");
    fs::write(&path, config().to_string()).unwrap();
    fs::hard_link(c.0.join("original.rz"), c.0.join("alias.rz")).unwrap();
    let args = ["fit", "original.rz", "--spec", "refs/fit.json", "-o", "out"];
    for extra in [
        &["--budget", "0"][..],
        &["--save-as", "original.rz"],
        &["--save-as", "alias.rz"],
        &["--typo"],
    ] {
        c.call(&[&args[..], extra].concat(), 1);
    }
    for (key, value) in [
        ("fixed", json!([{"name":"w","value":1.2,"unit":"m"}])),
        ("parameters", json!([{"name":"w","unit":"deg","min":0,"max":2}])),
        ("parameters", json!([{"name":"base","unit":"m","min":0,"max":1}])),
        ("parameters", json!([{"name":"w","unit":"cm","min":4,"max":3}])),
        ("views", json!([])),
        ("lock", json!(true)),
    ] {
        let mut bad = config();
        bad[key] = value;
        fs::write(&path, bad.to_string()).unwrap();
        c.call(&args, 1);
    }
    fs::write(path, r#"{"budget": 4, "budget": 6}"#).unwrap();
    assert!(c.call(&args, 1).contains("duplicate JSON key"));
    assert_eq!(fs::read_to_string(c.0.join("original.rz")).unwrap(), BOX);
    assert!(!c.0.join("out").exists());
}

#[test]
fn inconsistent_view_stays_in_the_report_and_cannot_dominate_two_agreeing_views() {
    let c = Case::new("wrong");
    c.picture("wrong.png", 64);
    let mut spec = config();
    spec["parameters"].as_array_mut().unwrap().pop();
    spec["views"] = json!([view("front.png", 0), view("front.png", 180), view("wrong.png", 0)]);
    let out = c.fit(&spec, "out", &[]);
    assert!(value(&out, 0) > 175., "{out}");
    assert!(out["views"][2]["after"]["iou"].as_f64().unwrap() < 0.8);
    assert!(out["warnings"].to_string().contains("wrong.png"));
}

#[test]
fn cli_help_brief_and_relocating_a_variant() {
    let c = Case::new("brief");
    let help = c.call(&["help", "fit"], 0);
    assert!(help.contains("--spec") && help.contains("--budget") && help.contains("--save-as"));
    fs::write(c.0.join("refs/fit.json"), config().to_string()).unwrap();
    let s = c.call(
        &[
            "--json",
            "fit",
            "original.rz",
            "--spec=refs/fit.json",
            "-o",
            "out",
            "--save-as",
            "other.rz",
            "--budget",
            "1",
        ],
        0,
    );
    let s: Value = serde_json::from_str(&s).unwrap();
    assert_eq!(s["ok"], true);
    assert_eq!(s["result"]["evaluations"], 1);
    assert_eq!(s["result"]["variant"], "other.rz");
    assert!(c.0.join("other.rz").is_file());
    assert!(!c.0.join("out/best.rz").exists());
    assert_eq!(fs::read_to_string(c.0.join("original.rz")).unwrap(), BOX);
}

#[test]
fn no_partial_artifacts_when_holdout_landmark_cannot_be_scored() {
    let c = Case::new("missing-mark");
    let mut spec = config();
    spec["holdout"] = json!([view("side.png", 90)]);
    spec["holdout"][0]["landmarks"] = json!([{"part":"missing","pixel":[75,52]}]);
    fs::write(c.0.join("refs/fit.json"), spec.to_string()).unwrap();
    let err = c.call(
        &[
            "fit",
            "original.rz",
            "--spec",
            "refs/fit.json",
            "--budget",
            "1",
            "-o",
            "out",
        ],
        1,
    );
    assert!(err.contains("missing"), "{err}");
    assert_eq!(fs::read_dir(c.0.join("out")).unwrap().count(), 0);
    assert_eq!(fs::read_to_string(c.0.join("original.rz")).unwrap(), BOX);
}

#[test]
fn a_valid_fallback_has_no_invented_before_score() {
    let c = Case::new("fallback");
    let source = format!("# expect all: size x 1.8m\n{BOX}");
    fs::write(c.0.join("original.rz"), &source).unwrap();
    let mut spec = config();
    spec["parameters"][0]["max"] = json!(280);
    let s = c.fit(&spec, "out", &["--budget", "2"]);
    assert_eq!(s["evaluations"], 2);
    assert_eq!(s["invalid"], 1);
    assert_eq!(s["overrides"]["w"], "180cm");
    assert!(s["initial_loss"].is_null());
    assert!(s["views"][0]["before"].is_null());
    assert!(s["views"][0]["before_overlay"].is_null());
    assert!(!c.0.join("out/before-1.png").exists());
    assert!(c.0.join("out/overlay-1.png").is_file());
    assert_eq!(fs::read_to_string(c.0.join("original.rz")).unwrap(), source);
    c.call(&["check", "out/best.rz"], 0);
}

#[test]
fn explicit_picture_weights_control_a_disagreement() {
    let c = Case::new("weights");
    c.picture("narrow.png", 64);
    let mut spec = config();
    spec["parameters"].as_array_mut().unwrap().pop();
    spec["views"] = json!([view("front.png", 0), view("narrow.png", 0)]);
    for (index, target, folder) in [(0, 180., "wide"), (1, 128., "narrow")] {
        spec["views"][index]["weight"] = json!(1000);
        let s = c.fit(&spec, folder, &[]);
        assert!((value(&s, 0) - target).abs() < 1., "{s}");
        assert!(s["loss"].as_f64() < s["initial_loss"].as_f64());
        assert_eq!(s["views"][index]["weight"], 1000.);
        spec["views"][index]["weight"] = json!(1);
    }
}

#[test]
fn a_variant_cannot_shadow_a_library_used_by_an_import() {
    let c = Case::new("shadow");
    let source = "let w=120cm\nuse \"piece.rz\" (w: w)\nshow piece";
    fs::write(c.0.join("original.rz"), source).unwrap();
    fs::write(c.0.join("piece.rz"), "use \"parts\"\nlet w=1m\nshow box(w,1m,1m)").unwrap();
    let spec = json!({"parameters":[{"name":"w","min":0.8,"max":2.4,"unit":"m"}],
        "views":[view("front.png", 0)], "budget":1});
    fs::write(c.0.join("refs/fit.json"), spec.to_string()).unwrap();
    let err = c.call(
        &[
            "fit",
            "original.rz",
            "--spec",
            "refs/fit.json",
            "--save-as",
            "parts.rz",
            "-o",
            "out",
        ],
        1,
    );
    assert!(err.contains("shadow"), "{err}");
    assert!(!c.0.join("parts.rz").exists());
    assert!(!c.0.join("out/summary.json").exists());
    c.call(&["check", "original.rz"], 0);
    c.fit(&spec, "safe", &["--save-as", "safe-copy.rz"]);
    c.call(&["check", "safe-copy.rz"], 0);
}
