use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

fn sha256_file(p: &Path) -> String {
    let bytes = std::fs::read(p).unwrap();
    let mut h = Sha256::new();
    h.update(&bytes);
    format!("{:x}", h.finalize())
}

fn find_reze_exe() -> Option<PathBuf> {
    let batch_bin = PathBuf::from(env!("CARGO_BIN_EXE_reze-batch"));
    let dir = batch_bin.parent()?;
    let candidate = dir.join(format!("reze{}", std::env::consts::EXE_SUFFIX));
    if candidate.exists() {
        return Some(candidate);
    }
    // Check workspace target/{debug,release}/reze.exe
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for prof in ["debug", "release"] {
        let c = manifest.join("..").join("..").join("target").join(prof).join(format!("reze{}", std::env::consts::EXE_SUFFIX));
        if c.exists() {
            return Some(c);
        }
    }
    None
}

#[test]
fn rejects_dag_cycles_missing_deps_and_duplicate_ids_fail_closed() {
    let bin = env!("CARGO_BIN_EXE_reze-batch");
    let tmp = std::env::temp_dir().join(format!("reze_batch_val_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let cache = tmp.join("cache");

    // 1. Cycle: A -> B -> A
    let cycle_manifest = tmp.join("cycle.json");
    std::fs::write(
        &cycle_manifest,
        serde_json::to_vec_pretty(&json!({
            "tasks": [
                { "id": "a", "deps": ["b"], "script_jsonl": "a.jsonl" },
                { "id": "b", "deps": ["a"], "script_jsonl": "b.jsonl" }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let out_cycle = Command::new(bin)
        .args([
            "run",
            "--manifest",
            cycle_manifest.to_str().unwrap(),
            "--workers",
            "2",
            "--cache-dir",
            cache.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!out_cycle.status.success(), "DAG cycle must fail closed");

    // 2. Missing dependency: A depends on nonexistent Z
    let missing_manifest = tmp.join("missing_dep.json");
    std::fs::write(
        &missing_manifest,
        serde_json::to_vec_pretty(&json!({
            "tasks": [
                { "id": "a", "deps": ["nonexistent_z"], "script_jsonl": "a.jsonl" }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let out_miss = Command::new(bin)
        .args([
            "run",
            "--manifest",
            missing_manifest.to_str().unwrap(),
            "--workers",
            "2",
            "--cache-dir",
            cache.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!out_miss.status.success(), "missing dependency must fail closed");

    // 3. Duplicate task ID
    let dup_manifest = tmp.join("dup_id.json");
    std::fs::write(
        &dup_manifest,
        serde_json::to_vec_pretty(&json!({
            "tasks": [
                { "id": "a", "deps": [], "script_jsonl": "a.jsonl" },
                { "id": "a", "deps": [], "script_jsonl": "b.jsonl" }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let out_dup = Command::new(bin)
        .args([
            "run",
            "--manifest",
            dup_manifest.to_str().unwrap(),
            "--workers",
            "2",
            "--cache-dir",
            cache.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!out_dup.status.success(), "duplicate task ID must fail closed");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn dag_parallel_determinism_n1_vs_n4_cache_hit_and_crash_retry() {
    let Some(reze_exe) = find_reze_exe() else {
        eprintln!("skipping e2e reze-batch worker test: reze executable not yet built");
        return;
    };
    let bin = env!("CARGO_BIN_EXE_reze-batch");
    let tmp = std::env::temp_dir().join(format!("reze_batch_e2e_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // Build a 4-task diamond DAG: p1, p2, p3 -> assembly (loads p1/p2/p3 GLBs or scenes & exports final.glb)
    let make_part_script = |path: &Path, name: &str, out_glb: &Path| {
        let lines = [
            json!({"op":"create_material","id":format!("mat_{name}"),"base_color":[0.6,0.65,0.7,1.0],"metallic":0.5,"roughness":0.4}).to_string(),
            json!({"op":"create_mesh","id":format!("m_{name}"),"closed":true,"material_id":format!("mat_{name}"),"recipe":{"op":"box","w":0.2,"h":0.2,"d":0.2}}).to_string(),
            json!({"op":"create_node","id":name,"mesh_id":format!("m_{name}")}).to_string(),
            json!({"op":"export_glb","path":out_glb.to_str().unwrap(),"deterministic":true}).to_string(),
        ];
        std::fs::write(path, lines.join("\n") + "\n").unwrap();
    };

    let build_dag = |run_dir: &Path| -> (PathBuf, Vec<PathBuf>) {
        std::fs::create_dir_all(run_dir).unwrap();
        let p1_glb = run_dir.join("p1.glb");
        let p2_glb = run_dir.join("p2.glb");
        let p3_glb = run_dir.join("p3.glb");
        let asm_glb = run_dir.join("asm.glb");

        let s1 = run_dir.join("p1.jsonl");
        let s2 = run_dir.join("p2.jsonl");
        let s3 = run_dir.join("p3.jsonl");
        let s_asm = run_dir.join("asm.jsonl");
        make_part_script(&s1, "p1", &p1_glb);
        make_part_script(&s2, "p2", &p2_glb);
        make_part_script(&s3, "p3", &p3_glb);

        let asm_lines = [
            json!({"op":"import_glb","path":p1_glb.to_str().unwrap(),"prefix":"a_"}).to_string(),
            json!({"op":"import_glb","path":p2_glb.to_str().unwrap(),"prefix":"b_"}).to_string(),
            json!({"op":"import_glb","path":p3_glb.to_str().unwrap(),"prefix":"c_"}).to_string(),
            json!({"op":"export_glb","path":asm_glb.to_str().unwrap(),"deterministic":true}).to_string(),
        ];
        std::fs::write(&s_asm, asm_lines.join("\n") + "\n").unwrap();

        let manifest = run_dir.join("dag.json");
        std::fs::write(
            &manifest,
            serde_json::to_vec_pretty(&json!({
                "tasks": [
                    { "id": "p1", "deps": [], "inputs": [], "script_jsonl": s1.to_str().unwrap(), "output_glb": p1_glb.to_str().unwrap(), "max_retries": 1 },
                    { "id": "p2", "deps": [], "inputs": [], "script_jsonl": s2.to_str().unwrap(), "output_glb": p2_glb.to_str().unwrap(), "max_retries": 1 },
                    { "id": "p3", "deps": [], "inputs": [], "script_jsonl": s3.to_str().unwrap(), "output_glb": p3_glb.to_str().unwrap(), "max_retries": 1 },
                    { "id": "asm", "deps": ["p1", "p2", "p3"], "inputs": [p1_glb.to_str().unwrap(), p2_glb.to_str().unwrap(), p3_glb.to_str().unwrap()], "script_jsonl": s_asm.to_str().unwrap(), "output_glb": asm_glb.to_str().unwrap(), "max_retries": 1 }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        (manifest, vec![p1_glb, p2_glb, p3_glb, asm_glb])
    };

    // 1. N=1 cold run
    let (m_n1, outs_n1) = build_dag(&tmp.join("n1"));
    let cache_n1 = tmp.join("cache_n1");
    let sum_n1 = tmp.join("sum_n1.json");
    let out_n1 = Command::new(bin)
        .args([
            "run",
            "--manifest",
            m_n1.to_str().unwrap(),
            "--workers",
            "1",
            "--cache-dir",
            cache_n1.to_str().unwrap(),
            "--reze-exe",
            reze_exe.to_str().unwrap(),
            "--out-summary",
            sum_n1.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out_n1.status.success(),
        "N=1 run failed: {}",
        String::from_utf8_lossy(&out_n1.stderr)
    );

    // 2. N=4 cold run + --inject-crash p2 (recovers via retry)
    let (m_n4, outs_n4) = build_dag(&tmp.join("n4"));
    let cache_n4 = tmp.join("cache_n4");
    let sum_n4 = tmp.join("sum_n4.json");
    let out_n4 = Command::new(bin)
        .args([
            "run",
            "--manifest",
            m_n4.to_str().unwrap(),
            "--workers",
            "4",
            "--cache-dir",
            cache_n4.to_str().unwrap(),
            "--reze-exe",
            reze_exe.to_str().unwrap(),
            "--inject-crash",
            "p2",
            "--out-summary",
            sum_n4.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out_n4.status.success(),
        "N=4 + inject-crash failed: {}",
        String::from_utf8_lossy(&out_n4.stderr)
    );

    // Deterministic SHA-256 parity across N=1 vs N=4
    for (p1, p4) in outs_n1.iter().zip(outs_n4.iter()) {
        assert_eq!(
            sha256_file(p1),
            sha256_file(p4),
            "SHA-256 mismatch between N=1 and N=4 for {:?}",
            p1.file_name()
        );
    }

    // Verify retry was recorded in summary
    let s4_val: Value = serde_json::from_slice(&std::fs::read(&sum_n4).unwrap()).unwrap();
    let total_retries = s4_val["total_retries"].as_u64().unwrap_or(0);
    assert!(total_retries >= 1, "expected >= 1 retry after --inject-crash p2, got {s4_val}");

    // 3. Warm cache hit run (delete output GLBs, re-run against cache_n4 -> 100% cache hit)
    for p in &outs_n4 {
        std::fs::remove_file(p).unwrap();
    }
    let sum_warm = tmp.join("sum_warm.json");
    let out_warm = Command::new(bin)
        .args([
            "run",
            "--manifest",
            m_n4.to_str().unwrap(),
            "--workers",
            "4",
            "--cache-dir",
            cache_n4.to_str().unwrap(),
            "--reze-exe",
            reze_exe.to_str().unwrap(),
            "--out-summary",
            sum_warm.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out_warm.status.success());
    let sw_val: Value = serde_json::from_slice(&std::fs::read(&sum_warm).unwrap()).unwrap();
    assert_eq!(sw_val["cache_hits"].as_u64(), Some(4), "expected 4 cache hits: {sw_val}");
    for (p1, p4) in outs_n1.iter().zip(outs_n4.iter()) {
        assert_eq!(sha256_file(p1), sha256_file(p4));
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
