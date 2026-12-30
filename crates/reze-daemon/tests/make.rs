//! `reze make` from the command line: messages, --help, --emit, the triangle target.

use std::path::PathBuf;
use std::process::Command;

struct Done {
    ok: bool,
    out: String,
    err: String,
}

fn folder(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("make_{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn reze(dir: &PathBuf, args: &[&str]) -> Done {
    let o = Command::new(env!("CARGO_BIN_EXE_reze")).current_dir(dir).args(args).output().unwrap();
    Done {
        ok: o.status.success(),
        out: String::from_utf8_lossy(&o.stdout).into(),
        err: String::from_utf8_lossy(&o.stderr).into(),
    }
}

fn make(name: &str, script: &str, more: &[&str]) -> Done {
    let dir = folder(name);
    std::fs::write(dir.join("a.rz"), script).unwrap();
    reze(&dir, &[&["make", "a.rz", "-o", "a.glb"], more].concat())
}

fn total(d: &Done) -> u64 {
    assert!(d.ok, "{}", d.err);
    serde_json::from_str::<serde_json::Value>(d.out.trim()).unwrap()["total_triangles"].as_u64().unwrap()
}

#[test]
fn shared_paint_leaves_a_lone_finish_alone() {
    let dir = folder("single_paint");
    std::fs::write(dir.join("a.rz"),
        r##"show box(1m,1m,1m) |> paint("#287875",0.42) |> coat(in_ball(0m,0m,0.5m,0.2m),wear(0.7)) |> res(256)"##).unwrap();
    let plain = reze(&dir, &["make", "a.rz", "-o", "a.glb"]);
    let shared = reze(&dir, &["make", "a.rz", "-o", "b.glb", "--share-paint"]);
    assert_eq!(total(&plain), total(&shared));
    let stats: serde_json::Value = serde_json::from_str(&shared.out).unwrap();
    assert_eq!(stats["paint"]["sheets"], serde_json::json!([]));
    assert_eq!(std::fs::read(dir.join("a.glb")).unwrap(), std::fs::read(dir.join("b.glb")).unwrap());
}

#[test]
fn automatic_sizes_and_packing_respect_the_limits() {
    let dir = folder("texture_budget");
    std::fs::write(dir.join("a.rz"),
        r##"show box(1m,1m,1m) |> texture("woven_fabric", 25cm, "#4a6072")"##).unwrap();
    let run = |args: &[&str]| {
        let d = reze(&dir, args);
        assert!(d.ok, "{args:?}: {}", d.err);
        (serde_json::from_str::<serde_json::Value>(&d.out).unwrap(), d.err)
    };
    let (built, _) = run(&["make", "a.rz", "-o", "a.glb", "--texture-budget-mb", "1"]);
    assert_eq!(built["render"]["texture_sizes"]["256"], 1);
    assert_eq!(built["render"]["texture_bytes_rgba8"], 1 << 20);
    let (safe, _) = run(&["pack-ktx2", "a.glb", "safe.glb", "--zstd"]);
    assert_eq!(safe["grew"], false);
    assert!(safe["warning"].is_null());
    assert!(safe["bytes_after"].as_u64().unwrap() <= safe["bytes_before"].as_u64().unwrap());
    let (forced, err) = run(&["pack-ktx2", "a.glb", "big.glb", "--format", "rgba8", "--no-supercompression"]);
    assert_eq!(forced["grew"], true);
    let extra = forced["bytes_after"].as_u64().unwrap() - forced["bytes_before"].as_u64().unwrap();
    assert_eq!(forced["growth_bytes"], extra);
    assert!(extra > 0 && err.contains(forced["warning"].as_str().unwrap()), "{err}");
}

#[test]
fn selected_eight_k_maps_can_be_budgeted_but_fixed_masters_cannot() {
    let dir = folder("eight_k_budget");
    std::fs::write(dir.join("a.rz"),
        r#"show box(1m,1m,1m) |> finish("seat_cloth") |> res(8192)"#).unwrap();
    let capped = reze(&dir, &["make", "a.rz", "-o", "a.glb", "--texture-budget-mb", "1"]);
    assert!(capped.ok, "{}", capped.err);
    let stats: serde_json::Value = serde_json::from_str(&capped.out).unwrap();
    assert_eq!(stats["render"]["texture_sizes"]["256"], 1);
    assert_eq!(stats["textures"], "draft textures");
    let before = std::fs::read(dir.join("a.glb")).unwrap();
    for size in ["4k", "8k"] {
        let d = reze(&dir, &["make", "a.rz", "-o", "a.glb", "--textures", size, "--texture-budget-mb", "1"]);
        assert!(!d.ok && d.err.contains("--texture-budget-mb") && d.err.contains(size), "{}", d.err);
        assert_eq!(std::fs::read(dir.join("a.glb")).unwrap(), before);
    }
}

#[test]
#[ignore = "generates full-size 8K color, normal and ORM maps"]
fn eight_k_master_has_three_native_maps_and_the_actual_memory_cost() {
    let d = make("eight_k_cloth", r#"show box(1m,1m,1m) |> finish("seat_cloth")"#,
        &["--textures", "8k", "--no-cache", "--no-check"]);
    assert!(d.ok, "{}", d.err);
    let stats: serde_json::Value = serde_json::from_str(&d.out).unwrap();
    assert_eq!(stats["textures"], "8k masters");
    assert_eq!(stats["render"]["texture_sizes"]["8192"], 1);
    assert_eq!(stats["render"]["referenced_images"], 3);
    assert_eq!(stats["render"]["texture_mip_bytes_rgba8"], (1_u64 << 30) - 4);
    assert_eq!(stats["render"]["texture_bytes_rgba8"], 1_u64 << 30);
}

#[test]
fn texture_budget_rejects_invalid_values_before_writing() {
    let dir = folder("bad_texture_budget");
    std::fs::write(dir.join("a.rz"), "show box(1m,1m,1m)").unwrap();
    for n in ["0", "-1", "abc", "18446744073709551615"] {
        let d = reze(&dir, &["make", "a.rz", "-o", "a.glb", "--texture-budget-mb", n]);
        assert!(!d.ok && d.err.contains("--texture-budget-mb") && !dir.join("a.glb").exists());
    }
}

#[test]
fn texture_budget_leaves_room_for_atlas_and_tiling_maps_together() {
    let d = make("atlas_budget", include_str!("../../reze-script/examples/sofa.rz"),
        &["--atlas", "1024", "--texture-budget-mb", "4"]);
    assert!(d.ok, "{}", d.err);
    let stats: serde_json::Value = serde_json::from_str(&d.out).unwrap();
    assert!(stats["render"]["texture_sets"].as_u64().unwrap() >= 2);
    assert!(stats["render"]["texture_bytes_rgba8"].as_u64().unwrap() <= 4 << 20);
}

#[test]
fn help_is_an_answer_not_an_error() {
    let dir = folder("help");
    for flag in ["--help", "-h"] {
        let d = reze(&dir, &["make", flag]);
        assert!(d.ok && d.out.contains("--emit") && d.out.contains("--max-triangles"), "{} {}", d.out, d.err);
    }
}

#[test]
fn an_emitted_file_exports_when_it_is_run() {
    let dir = folder("emit");
    std::fs::write(dir.join("a.rz"), "show box(1m,1m,1m)").unwrap();
    assert!(reze(&dir, &["make", "a.rz", "--emit", "a.jsonl"]).ok);
    assert!(!dir.join("a.glb").exists());
    assert!(reze(&dir, &["run-script", "a.jsonl"]).ok);
    assert!(dir.join("a.glb").exists());
}

#[test]
fn an_open_lathe_outline_is_mentioned() {
    let d = make("lathe", "let a = 1\nshow lathe(24, 30cm,0m, 40cm,0m, 40cm,20cm, 30cm,20cm)", &[]);
    assert!(d.ok && d.err.contains("line 2: lathe") && d.err.contains("flat"), "{}", d.err);
    for shut in ["0m,0m, 40cm,0m, 0m,20cm", "30cm,0m, 40cm,0m, 40cm,20cm, 30cm,0m"] {
        let d = make("lathe_shut", &format!("show lathe(24, {shut})"), &[]);
        assert!(d.ok && !d.err.contains("a.rz: "), "{}", d.err);
    }
}

#[test]
fn rounding_that_does_not_fit_is_mentioned() {
    let square = |r: &str, edge: &str| format!("\nshow prism(20cm,{edge}, 0m,0m,{r}, 10cm,0m,{r}, 10cm,10cm,{r}, 0m,10cm,{r})");
    let d = make("corner", &square("8cm", "0m"), &[]);
    assert!(d.ok && d.err.contains("line 2: prism") && d.err.contains("80 mm"), "{}", d.err);
    let d = make("edge", &square("4cm", "4.5cm"), &[]);
    assert!(d.err.contains("line 2: prism") && d.err.contains("45 mm"), "{}", d.err);
    let d = make("tube", "show tube(1cm,8cm, 0m,0m,0m, 7cm,0m,0m, 7cm,7cm,0m)", &[]);
    assert!(d.ok && d.err.contains("line 1: tube") && d.err.contains("80 mm"), "{}", d.err);
    let d = make("bevel", "\n\nshow box(10cm,10cm,2cm) |> bevel(3cm)", &[]);
    assert!(d.ok && d.err.contains("line 3") && d.err.contains("30"), "{}", d.err);
    let d = make("fits", &square("4.9cm", "1cm"), &[]);
    assert!(d.ok && !d.err.contains("a.rz: "), "{}", d.err);
}

#[test]
fn a_failed_step_names_its_line() {
    let d = make(
        "cut",
        "let a = box(1m,1m,1m)\nlet b = a - box(2m,20cm,20cm)\nshow b\nshow a - lathe(32, 0m,0m, 0m,1m)",
        &[],
    );
    assert!(!d.ok && d.err.contains("line 4:"), "{}", d.err);
}

/// What the engine says about a solid made in a used file names the script's line and the line in that file.
#[test]
fn a_used_file_is_named_with_its_line() {
    let dir = folder("used");
    let inner = "# solids for the script
fn pinch() =
  box(1cm, 1cm, 1cm) + (box(10cm, 10cm, 10cm)
    |> bevel(8cm, 3))

fn hole() = outline(0, -60cm,-5cm,1cm, 60cm,-5cm,1cm, 60cm,5cm,1cm, -60cm,5cm,1cm) |> move(0m, 0m, 3m)
fn off() = move(
  opening(box(1m, 1m, 1m), hole(), 0.5mm, 3cm), 1m, 0m, 0m)
fn miss() = box(1m, 1m, 1m)
  |> knife(\"+y\", 10cm)
  |> knife(\"+y\", 3m)
warp fold() = [(20cm + y*0.03 + x)*cos(y*8rad/1m), (20cm + y*0.03 + x)*sin(y*8rad/1m), z]
fn folded() =
  box(5cm, 2m, 5cm) |> fold() |> max_edge(2cm)
fn tight() =
  prism(1cm, 0m, 0m,0m,11cm, 10cm,0m,0m, 10cm,10cm,0m, 0m,10cm,0m)
";
    std::fs::write(dir.join("inner.rz"), inner).unwrap();
    let say = |call: &str| {
        std::fs::write(dir.join("a.rz"), format!("use \"inner.rz\"

show {call}")).unwrap();
        let d = reze(&dir, &["make", "a.rz", "-o", "a.glb", "--no-check"]);
        // on a busy PC the build first says that it is still working
        d.err.lines().find(|l| !l.starts_with("still working after ")).unwrap_or_default().to_string()
    };
    for (call, what, place) in [
        ("pinch()", "clamped to", "(line 4 of inner.rz)"),
        ("tight()", "larger than the sides allow", "(line 16 of inner.rz)"),
        ("off()", "reaches past the edge", "(line 8 of inner.rz)"),
        ("folded()", "passes through itself", "(line 14 of inner.rz)"),
        ("miss()", "line 11 of inner.rz: knife: the cut at", "faces run from"),
        // the script's own steps name no file
        ("box(1m, 1m, 1m) |> knife(\"+y\", 3m)", "line 3: knife: the cut at", "faces run from"),
    ] {
        let e = say(call);
        assert!(e.starts_with("a.rz: line 3: ") && e.contains(what) && e.contains(place), "{call}: {e}");
        assert_eq!(e.matches("inner.rz").count(), usize::from(!call.contains("box")), "{call}: {e}");
    }
}

#[test]
fn a_triangle_target_is_kept() {
    let pipes = "show for i in 0..6: tube(2cm,6cm, 0m,0m,i*1m, 1m,0m,i*1m, 1m,1m,i*1m)";
    let usual = total(&make("usual", pipes, &[]));
    let less = total(&make("less", &format!("max_triangles 1000\n{pipes}"), &[]));
    assert!(usual > 2000 && less <= 1000 && less > 600, "{usual} {less}");
    let flag = total(&make("flag", pipes, &["--max-triangles", "1000"]));
    assert_eq!(flag, less);
    // enough room: nothing changes
    assert_eq!(total(&make("room", pipes, &["--max-triangles", "100000"])), usual);
    let d = make("never", pipes, &["--max-triangles", "50"]);
    assert!(d.ok && d.err.contains("50 triangles"), "{}", d.err);
}

#[test]
fn check_and_make_keep_the_same_triangle_target() {
    let dir = folder("target");
    std::fs::write(dir.join("a.rz"), "max_triangles 1000\nshow for i in 0..10: sphere(20cm) |> move(i*50cm, 0m, 0m)").unwrap();
    let made = total(&reze(&dir, &["make", "a.rz", "-o", "a.glb"]));
    let d = reze(&dir, &["check", "a.rz"]);
    assert!(made <= 1000 && format!("{}{}", d.out, d.err).contains(&format!("{made} triangles")), "{made}: {}{}", d.out, d.err);
}

#[test]
fn make_refuses_emit_with_usd_outputs_and_legacy_replay_keeps_sentinel_usda() {
    let dir = folder("usd_emit_guard");
    std::fs::write(dir.join("box.rz"), "show box(1m,1m,1m)\n").unwrap();

    // 1. Public make --help documents that --emit is for .glb (not .usda).
    let help = reze(&dir, &["make", "--help"]);
    assert!(
        help.ok && help.out.contains(".usda") && help.out.contains("--emit"),
        "help missing .usda/--emit note: {}",
        help.out
    );

    // 2. Missing targets: refuse --emit with .usda/.USDA/.usd/.usdc before creating either output.
    for out_name in ["missing.usda", "missing.USDA", "missing.usd", "missing.USDC"] {
        let emit_name = format!("{out_name}.jsonl");
        let d = reze(
            &dir,
            &["make", "box.rz", "-o", out_name, "--emit", &emit_name, "--no-cache", "--no-check"],
        );
        assert!(!d.ok, "make -o {out_name} --emit must fail");
        assert!(!dir.join(out_name).exists(), "{out_name} must not be created");
        assert!(!dir.join(&emit_name).exists(), "{emit_name} must not be created");
    }

    // 3. Pre-existing sentinel targets: neither -o nor --emit may be overwritten!
    let sentinel_usda = b"#usda 1.0\n(\n    defaultPrim = \"Sentinel\"\n)\n";
    let sentinel_jsonl = b"{\"op\":\"ping\"}\n";
    std::fs::write(dir.join("keep.USDA"), sentinel_usda).unwrap();
    std::fs::write(dir.join("keep.jsonl"), sentinel_jsonl).unwrap();
    let refused = reze(
        &dir,
        &["make", "box.rz", "-o", "keep.USDA", "--emit", "keep.jsonl", "--no-cache", "--no-check"],
    );
    assert!(!refused.ok, "make -o keep.USDA --emit keep.jsonl must fail");
    assert_eq!(std::fs::read(dir.join("keep.USDA")).unwrap(), sentinel_usda);
    assert_eq!(std::fs::read(dir.join("keep.jsonl")).unwrap(), sentinel_jsonl);

    // 4. Legacy emitted JSONL with export_glb -> .usda is refused by validate-script, run-script, and replay.
    std::fs::write(dir.join("sentinel.usda"), sentinel_usda).unwrap();
    for (name, extra) in [
        ("legacy_png.jsonl", serde_json::json!({"op": "export_glb", "path": "sentinel.usda"})),
        (
            "legacy_ktx.jsonl",
            serde_json::json!({"op": "export_glb", "path": "sentinel.usda", "texture_format": "ktx2_bc7"}),
        ),
    ] {
        let script_body = format!(
            "{}\n{}\n",
            serde_json::json!({"op": "create_node", "id": "n0"}),
            extra
        );
        std::fs::write(dir.join(name), script_body).unwrap();

        let v = reze(&dir, &["validate-script", name]);
        assert!(!v.ok, "validate-script must reject {name}: {} {}", v.out, v.err);

        let r = reze(&dir, &["run-script", name]);
        assert!(!r.ok, "run-script must reject {name}: {} {}", r.out, r.err);
        assert_eq!(std::fs::read(dir.join("sentinel.usda")).unwrap(), sentinel_usda);

        let rp = reze(&dir, &["replay", name]);
        assert!(!rp.ok, "replay must reject {name}: {} {}", rp.out, rp.err);
        assert_eq!(std::fs::read(dir.join("sentinel.usda")).unwrap(), sentinel_usda);
    }

    // 5. Positive controls: direct USDA and both normal GLB --emit modes still work cleanly.
    let direct_usd = reze(&dir, &["make", "box.rz", "-o", "direct.usda", "--no-cache", "--no-check"]);
    assert!(direct_usd.ok, "direct .usda failed: {}", direct_usd.err);
    assert!(std::fs::read_to_string(dir.join("direct.usda")).unwrap().starts_with("#usda 1.0"));

    let glb_with_out = reze(
        &dir,
        &["make", "box.rz", "-o", "explicit.glb", "--emit", "explicit.jsonl", "--no-cache", "--no-check"],
    );
    assert!(glb_with_out.ok, "normal glb + emit failed: {}", glb_with_out.err);
    assert_eq!(&std::fs::read(dir.join("explicit.glb")).unwrap()[0..4], b"glTF");
    std::fs::remove_file(dir.join("explicit.glb")).unwrap();
    assert!(reze(&dir, &["run-script", "explicit.jsonl"]).ok);
    assert_eq!(&std::fs::read(dir.join("explicit.glb")).unwrap()[0..4], b"glTF");
}

#[test]
fn a_triangle_target_lays_the_paint_on_once() {
    let ball = "max_triangles 1000\nshow sphere(23.17cm) |> paint(\"#a3a294\", 0.6) |> coat(ramp(\"up\", 6cm, 0cm), paint(\"#000000\", 0.9)) |> res(256)";
    let d = make("paint_once", ball, &[]);
    assert!(total(&d) <= 1000, "{}", d.out);
    let v: serde_json::Value = serde_json::from_str(d.out.lines().last().unwrap()).unwrap();
    let bakes = &v["cache"]["bake"];
    let n: u64 = bakes.as_object().map_or(0, |b| b.values().filter_map(|x| x.as_u64()).sum());
    assert!(n <= 1, "{n} bakes: {}", v["cache"]);
}

#[test]
fn make_writes_what_the_ending_says_or_nothing() {
    let dir = folder("print");
    std::fs::write(dir.join("a.rz"), "part Base = box(10cm,2cm,10cm) |> paint(\"#aa3322\", 0.5)\npart Lid on Base = box(4cm,2cm,4cm) |> move(0m,2cm,0m)\n").unwrap();
    let d = reze(&dir, &["make", "a.rz", "-o", "a.stl", "--no-check"]);
    assert!(d.ok && d.out.contains("prints at 100.0 x 100.0 x") && d.out.contains("for_print"), "{}{}", d.out, d.err);
    let stl = std::fs::read(dir.join("a.stl")).unwrap();
    assert_eq!(stl.len(), 84 + 50 * u32::from_le_bytes(stl[80..84].try_into().unwrap()) as usize);
    let d = reze(&dir, &["make", "a.rz", "-o", "a.3mf"]);
    assert!(d.ok && std::fs::read(dir.join("a.3mf")).unwrap().starts_with(b"PK"), "{}{}", d.out, d.err);
    // nothing is left beside them
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
    for (name, more) in [("a.obj", None), ("a.fbx", None), ("a.step", None), ("a", None), ("b.stl", Some("--quantize")), ("b.3mf", Some("--optimize"))] {
        let args: Vec<_> = ["make", "a.rz", "-o", name].into_iter().chain(more).collect();
        let d = reze(&dir, &args);
        assert!(!d.ok && d.err.contains(if more.is_some() { "3D printer" } else { ".3mf" }), "{name}: {}", d.err);
        assert!(!dir.join(name).exists(), "{name}");
    }
}
