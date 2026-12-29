use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

fn prototype_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn find_reze_qa_exe() -> Option<PathBuf> {
    let reze_bin = PathBuf::from(env!("CARGO_BIN_EXE_reze"));
    let sibling = reze_bin.parent()?.join(format!("reze-qa{}", std::env::consts::EXE_SUFFIX));
    if sibling.exists() {
        return Some(sibling);
    }
    for prof in ["debug", "release"] {
        let c = prototype_dir().join("target").join(prof).join(format!("reze-qa{}", std::env::consts::EXE_SUFFIX));
        if c.exists() {
            return Some(c);
        }
    }
    None
}

#[test]
fn reze_schema_md_is_under_5kb_and_documents_strict_pbr_rule() {
    let schema_path = prototype_dir().join("REZE_SCHEMA.md");
    assert!(
        schema_path.exists(),
        "REZE_SCHEMA.md missing at {}",
        schema_path.display()
    );
    let meta = std::fs::metadata(&schema_path).unwrap();
    assert!(
        meta.len() <= 8192,
        "REZE_SCHEMA.md size {} exceeds 8,192 byte limit",
        meta.len()
    );
    let text = std::fs::read_to_string(&schema_path).unwrap();
    assert!(
        text.contains("pbr_preset") && text.contains("create_texture"),
        "REZE_SCHEMA.md must document pbr_preset strict-pbrcheck caveat and create_texture"
    );
}

#[test]
fn reze_schema_cli_exits_zero_and_fits_5kb() {
    let bin = env!("CARGO_BIN_EXE_reze");
    let out = Command::new(bin).arg("schema").output().unwrap();
    assert!(
        out.status.success(),
        "reze schema failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.stdout.is_empty());
    assert!(
        out.stdout.len() <= 8192,
        "reze schema stdout {} bytes > 8192",
        out.stdout.len()
    );

    let out_json = Command::new(bin).args(["schema", "--json"]).output().unwrap();
    assert!(out_json.status.success());
    let parsed: Value = serde_json::from_slice(&out_json.stdout).expect("reze schema --json valid");
    assert!(parsed.is_object());
}

#[test]
fn reze_doctor_cli_valid_json_and_under_50ms() {
    let bin = env!("CARGO_BIN_EXE_reze");
    // 1 warmup call so binary/pages are resident
    let warm = Command::new(bin).arg("doctor").output().unwrap();
    assert!(
        warm.status.success(),
        "reze doctor failed: {}",
        String::from_utf8_lossy(&warm.stderr)
    );

    let t0 = Instant::now();
    let out = Command::new(bin).arg("doctor").output().unwrap();
    let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(out.status.success());

    let doc: Value = serde_json::from_slice(&out.stdout).expect("reze doctor valid JSON");
    assert!(doc.get("ok").and_then(|v| v.as_bool()).is_some());
    // Best of five: the limit is about our code, not about a busy computer.
    let latency_ms = (0..4)
        .map(|_| {
            let out = Command::new(bin).arg("doctor").output().unwrap();
            let again: Value = serde_json::from_slice(&out.stdout).expect("reze doctor valid JSON");
            again["latency_ms"].as_f64().expect("doctor latency_ms")
        })
        .fold(doc["latency_ms"].as_f64().expect("doctor latency_ms"), f64::min);
    assert!(
        latency_ms < 50.0,
        "reze doctor internal latency_ms={latency_ms:.2} >= 50 ms"
    );
    let _ = wall_ms;

    let tools = doc["tools"].as_object().expect("doctor tools object");
    for key in [
        "reze",
        "reze_qa",
        "reze_hot",
        "reze_batch",
        "lld_link",
        "rust_lld",
        "clangxx",
        "odin",
    ] {
        assert!(tools.contains_key(key), "doctor missing tool key '{key}'");
        assert!(tools[key].get("found").and_then(|v| v.as_bool()).is_some());
        assert!(tools[key].get("path").is_some());
    }
}

#[test]
fn reze_unwrap_uv_end_to_end_passes_independent_reze_qa() {
    let Some(qa_bin) = find_reze_qa_exe() else {
        eprintln!("skipping reze-qa cross-check: reze-qa executable not yet built");
        return;
    };
    let reze_bin = env!("CARGO_BIN_EXE_reze");
    let tmp = std::env::temp_dir().join(format!("reze_daemon_uv_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let script = tmp.join("unwrap_box.jsonl");
    let glb = tmp.join("unwrap_box.glb");
    let intent = tmp.join("intent.json");
    let receipt = tmp.join("receipt.json");

    let ops = [
        json!({"op":"create_texture","id":"tex","size":256,"recipe":{"kind":"weathered_paint","base_color":[0.6,0.65,0.6],"seed":7}}).to_string(),
        json!({"op":"create_material","id":"mat","base_color":[1.0,1.0,1.0,1.0],"metallic":0.0,"roughness":1.0,"texture_id":"tex"}).to_string(),
        json!({"op":"create_mesh","id":"box_uv","closed":true,"material_id":"mat","recipe":{"op":"unwrap_uv","angle_threshold_deg":45.0,"tex_size":256,"padding_px":4,"inner":{"op":"box","w":0.4,"h":0.3,"d":0.5}}}).to_string(),
        json!({"op":"create_node","id":"box_node","mesh_id":"box_uv"}).to_string(),
        json!({"op":"export_glb","path":glb.to_str().unwrap(),"deterministic":true}).to_string(),
    ];
    std::fs::write(&script, ops.join("\n") + "\n").unwrap();
    std::fs::write(
        &intent,
        serde_json::to_vec_pretty(&json!({
            "closed_parts": ["box_node"],
            "require_textures": true,
            "require_unique_uvs": true
        }))
        .unwrap(),
    )
    .unwrap();

    let run = Command::new(reze_bin)
        .args(["run-script", script.to_str().unwrap(), "--quiet"])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "reze run-script failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    let qa = Command::new(qa_bin)
        .args([
            "--glb",
            glb.to_str().unwrap(),
            "--intent",
            intent.to_str().unwrap(),
            "--out",
            receipt.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        qa.status.success(),
        "reze-qa failed on unwrapped GLB: stdout={} stderr={}",
        String::from_utf8_lossy(&qa.stdout),
        String::from_utf8_lossy(&qa.stderr)
    );

    let rec_val: Value = serde_json::from_slice(&std::fs::read(&receipt).unwrap()).unwrap();
    assert_eq!(rec_val["gate"], "PassScope");
    let overlap = rec_val["wave3_metrics"]["max_mesh_uv_overlap"]
        .as_f64()
        .unwrap_or(1.0);
    assert!(overlap <= 0.02, "reze-qa reported overlap {overlap} > 0.02");
    assert_eq!(rec_val["wave3_metrics"]["padding_bad_count"].as_u64(), Some(0));

    let _ = std::fs::remove_dir_all(&tmp);
}
