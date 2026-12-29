//! Costs of the saved default scene, including imports and GPU instancing.
use serde_json::Value;
use std::{fs, path::PathBuf, process::{Command, Output}};

struct Trial(PathBuf);

impl Trial {
    fn new(tag: &str) -> Self {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("speed-cost-{tag}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn run(&self, script: &str, target: &str, brief: bool, args: &[&str]) -> Output {
        fs::write(self.0.join("model.rz"), script).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_reze"));
        if brief { cmd.arg("--json"); }
        cmd.current_dir(&self.0)
            .args(["make", "model.rz", "-o", target, "--no-cache"])
            .args(args).output().unwrap()
    }

    fn make(&self, script: &str, target: &str, brief: bool, args: &[&str]) -> Value {
        let out = self.run(script, target, brief, args);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

impl Drop for Trial {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

#[test]
fn gpu_instances_have_one_draw_in_both_cli_reports() {
    let t = Trial::new("pins");
    let pins = "show for i in 0..270: cylinder(1cm, 3cm, 16) |> move(i*6cm, 0m, 0m)";
    let with = t.make(pins, "pins.glb", false, &["--instancing"]);
    assert_eq!(with["render"]["draw_calls"], 1);
    assert_eq!(with["render"]["placements"], 270);
    let compact = t.make(pins, "compact.glb", true, &["--instancing"]);
    assert_eq!(compact["result"]["draw_calls"], 1);
    let separate = t.make(pins, "separate.glb", false, &["--share", "all"]);
    assert_eq!(separate["render"]["draw_calls"], 270);
    assert_eq!(separate["render"]["placements"], 270);
    assert_eq!(with["total_triangles"], separate["total_triangles"]);
}

#[test]
fn imported_images_are_counted_and_preserved_outside_generated_map_budget() {
    let t = Trial::new("import");
    let script = r##"show box(1m,1m,1m) |> texture("woven_fabric", 25cm, "#4a6072") |> res(512)"##;
    let source = t.make(script, "source.glb", false, &[]);
    let imported = r#"show import("source.glb")"#;
    let with = t.make(imported, "again.glb", false, &[]);
    assert_eq!(source["render"]["referenced_images"], 3);
    assert_eq!(source["render"]["texture_sizes"]["512"], 1);
    for name in ["referenced_images", "texture_bytes_bc7", "texture_mip_bytes_rgba8", "texture_sets"] {
        assert_eq!(with["render"][name], source["render"][name], "{name}");
    }
    assert_eq!(with["texture_sets"], 1);
    assert_eq!(with["texture_memory_mb"], 4.0);
    let path = t.0.join("again.glb");
    let before = fs::read(&path).unwrap();
    let again = t.make(imported, "again.glb", false, &["--texture-budget-mb", "1"]);
    assert_eq!(again["generated_texture_bytes_rgba8"], 0);
    assert_eq!(again["texture_budget_mb"], 1);
    assert_eq!(again["render"], with["render"]);
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn sheet_replay_never_reports_projection_work() {
    let t = Trial::new("projection");
    let source = r##"atlas(128, 1, 64)
let high = box(50cm,50cm,10cm) |> paint("#4a6072")
show box(50cm,50cm,10cm) |> paint("#888888") |> bake_from(high)"##;
    fs::write(t.0.join("model.rz"), source).unwrap();
    let run = || {
        let out = Command::new(env!("CARGO_BIN_EXE_reze")).current_dir(&t.0)
            .args(["make", "model.rz", "-o", "model.glb", "--cache", "cache"]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let first = run();
    let again = run();
    assert_eq!(first["atlas_reused"], false);
    assert_eq!(again["atlas_reused"], true);
    assert!(first["projection_texels"]["eligible"].as_u64().unwrap_or(0) > 0, "{first}");
    assert!(again.get("projection_texels").is_none());
    assert!(again["atlas"].get("projection_texels").is_none());
    assert_eq!(first["atlas"], again["atlas"]);
}

#[test]
fn weathered_looks_share_the_sheet_and_replay_identically() {
    let t = Trial::new("weather");
    let script = r##"atlas(512, 1, 650, "share")
show (box(14cm,10cm,4cm) |> paint("#a13821") |> wear(0.5) |> res(256)) + (box(14cm,10cm,4cm) |> move(18cm,0m,0m) |> paint("#2368ac") |> coat(noise(5cm), grime(0.4)) |> res(256))"##;
    let run = |source: &str, cached: bool| {
        fs::write(t.0.join("model.rz"), source).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_reze"));
        cmd.current_dir(&t.0).args(["make", "model.rz", "-o", "model.glb"]);
        if cached { cmd.args(["--cache", "cache"]); } else { cmd.arg("--no-cache"); }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let stats: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(stats["atlas_paint_meshes"], 2);
        assert!(stats["atlas"]["paint_density_percent"].as_u64().unwrap() < 100);
        assert!(String::from_utf8_lossy(&out.stderr).contains("source texel density"));
        assert_eq!(stats["atlas"]["left_out_finished"], 0);
        assert_eq!(stats["render"]["texture_sets"], 1);
        assert_eq!(stats["render"]["draw_calls"], 1);
        let hit = stats["atlas_reused"].as_bool().unwrap();
        assert!(stats["atlas"].get("painted_patches").is_none());
        let counts = &stats["painted_patches"];
        if hit || !cached {
            assert!(counts.is_null(), "stale patch counts in {stats}");
        } else {
            let eligible = counts["eligible"].as_u64().unwrap();
            let reused = counts["reused"].as_u64().unwrap();
            assert!(eligible > 0 && reused < eligible);
            if source == script { assert_eq!(reused, 0); } else { assert!(reused > 0); }
        }
        (hit, fs::read(t.0.join("model.glb")).unwrap())
    };
    let (cold, a) = run(script, true);
    let (warm, b) = run(script, true);
    assert!(!cold && warm);
    assert_eq!(a, b);
    let edited = script.replace("#a13821", "#888813");
    let (hit, c) = run(&edited, true);
    assert!(!hit);
    assert_ne!(a, c);
    assert_eq!(run(&edited, false).1, c);
}

#[test]
fn budget_does_not_charge_atlas_inputs_or_temporary_bake_maps() {
    let t = Trial::new("sources");
    let wear = r##"atlas(512, 1, 650, "share")
show (box(14cm,10cm,4cm) |> paint("#a13821") |> wear(0.5) |> res(256)) + (box(14cm,10cm,4cm) |> move(18cm,0m,0m) |> paint("#2368ac") |> coat(noise(5cm), grime(0.4)) |> res(256))"##;
    let high = r##"let high = box(1m,1m,10cm) |> texture("woven_fabric", 25cm, "#4a6072") |> res(512)
show box(1m,1m,10cm) |> paint("#888888", 0.4) |> bake_from(high)"##;
    for script in [wear, high] {
        let plain = t.make(script, "a.glb", false, &[]);
        let fit = t.make(script, "b.glb", false, &["--texture-budget-mb", "1"]);
        assert!(plain["render"]["texture_bytes_rgba8"].as_u64().unwrap() <= 1 << 20);
        assert_eq!(plain["atlas"], fit["atlas"]);
        assert_eq!(plain["render"], fit["render"]);
        assert_eq!(plain["render"]["texture_bytes_rgba8"], fit["generated_texture_bytes_rgba8"]);
        assert_eq!(fs::read(t.0.join("a.glb")).unwrap(), fs::read(t.0.join("b.glb")).unwrap());
    }
}

#[test]
fn budget_reuses_only_the_correct_layout_and_keeps_special_materials() {
    let t = Trial::new("room");
    let source = r##"atlas(1024, 4, 512, "even")
show (box(64cm,64cm,6cm) |> paint("#775535")) + (box(8cm,8cm,2cm) |> move(0m,0m,4cm) |> texture("cloth",10cm,"#453822") |> res(256))"##;
    fs::write(t.0.join("model.rz"), source).unwrap();
    let run = |limit: &str, cached: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_reze"));
        cmd.current_dir(&t.0).args(["make", "model.rz", "-o", "fit.glb", "--texture-budget-mb", limit]);
        if cached { cmd.args(["--cache", "cache"]); } else { cmd.arg("--no-cache"); }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        let glb = fs::read(t.0.join("fit.glb")).unwrap();
        let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let root: Value = serde_json::from_slice(&glb[20..20 + len]).unwrap();
        let mats = root["materials"].as_array().unwrap();
        assert_eq!(mats.len() as u64, result["atlas"]["sheets"].as_u64().unwrap() + 1);
        let cloth = mats.iter().find(|m| m["extensions"]["KHR_materials_sheen"].is_object()).unwrap();
        assert!(cloth["pbrMetallicRoughness"]["baseColorTexture"]["index"].is_number());
        assert!(cloth["normalTexture"]["index"].is_number());
        // The two identical block faces share images in the written file.
        assert_eq!(result["render"]["texture_sets"], 3);
        assert_eq!(result["render"]["referenced_images"], 8);
        assert!(result["generated_texture_bytes_rgba8"].as_u64().unwrap() <= limit.parse::<u64>().unwrap() << 20);
        (result["atlas_reused"].as_bool().unwrap(), glb)
    };
    let (cold, full) = run("32", true);
    let (first, tight) = run("1", true);
    assert!(!cold && !first);
    assert_ne!(full, tight);
    assert_eq!(run("1", false).1, tight);
    let (again, replay) = run("1", true);
    assert!(again);
    assert_eq!(tight, replay);
}

#[test]
fn impossible_budget_preserves_prior_export() {
    let t = Trial::new("minimum");
    let parts: Vec<_> = (0..17).map(|i| format!(
        r##"(box(1cm,1cm,1cm) |> move({i}cm,0m,0m) |> texture("cloth",10cm,"#2764{i:02x}") |> res(256))"##
    )).collect();
    let script = format!("atlas(512, 2)\nshow {}", parts.join(" + "));
    let path = t.0.join("keep.glb");
    fs::write(&path, b"prior export").unwrap();
    let out = t.run(&script, "keep.glb", false, &["--texture-budget-mb", "1"]);
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && error.contains("at least 2 MiB"), "{error}");
    assert_eq!(fs::read(path).unwrap(), b"prior export");
}
