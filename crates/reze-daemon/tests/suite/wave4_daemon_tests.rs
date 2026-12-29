use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[test]
fn validate_script_cli_adversarial_edge_cases_and_sub10ms() {
    let bin = env!("CARGO_BIN_EXE_reze");
    let tmp = std::env::temp_dir().join(format!("reze_val_cli_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // 1. CLI usage error -> exit 2
    let usage = Command::new(bin).arg("validate-script").output().unwrap();
    assert_eq!(usage.status.code(), Some(2));

    // 2. Malformed JSON line numbers, missing refs, DAG cycle, unclosed begin_batch, rollback discarding symbols, $param cycle, pbr_preset warning
    let bad_path = tmp.join("bad.jsonl");
    let bad_lines = [
        r#"{"op":"set_param","name":"a","value":"$b"}"#,
        r#"{"op":"set_param","name":"b","value":"$a"}"#,
        r#"{"op":"pbr_preset","id":"flat_m","preset":"steel"}"#,
        r#"{malformed json line 4"#,
        r#"{"op":"begin_batch"}"#,
        r#"{"op":"create_material","id":"rolled_mat"}"#,
        r#"{"op":"rollback"}"#,
        r#"{"op":"create_mesh","id":"m_miss","material_id":"rolled_mat","recipe":{"op":"box","w":1,"h":1,"d":1}}"#,
        r#"{"op":"create_mesh","id":"m_ok","material_id":"flat_m","recipe":{"op":"box","w":1,"h":1,"d":1}}"#,
        r#"{"op":"create_node","id":"n_parent","mesh_id":"m_ok"}"#,
        r#"{"op":"create_node","id":"n_child","parent":"n_parent","mesh_id":"m_ok"}"#,
        r#"{"op":"reparent_node","id":"n_parent","parent":"n_child"}"#,
        r#"{"op":"begin_batch"}"#,
    ];
    std::fs::write(&bad_path, bad_lines.join("\n") + "\n").unwrap();
    let out_bad = Command::new(bin)
        .args(["validate-script", bad_path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(out_bad.status.code(), Some(1), "bad script must exit 1");
    let rep: Value = serde_json::from_slice(&out_bad.stdout).unwrap();
    assert_eq!(rep["ok"], false);
    let errs = rep["errors"].as_array().unwrap();
    assert!(
        errs.iter().any(|e| e["line"] == 4 && e["code"] == "PARSE_ERROR"),
        "expected malformed JSON error on line 4: {errs:?}"
    );
    assert!(
        errs.iter().any(|e| e["line"] == 8 && e["code"] == "NOT_FOUND"),
        "expected rollback to discard rolled_mat on line 8: {errs:?}"
    );
    assert!(
        errs.iter().any(|e| e["line"] == 12 && e["code"] == "CYCLE_DETECTED"),
        "expected DAG cycle on line 12: {errs:?}"
    );
    assert!(
        errs.iter().any(|e| e["code"] == "PARSE_ERROR" && e["message"].as_str().unwrap_or("").contains("begin_batch")),
        "expected unclosed begin_batch error: {errs:?}"
    );
    assert!(
        errs.iter().any(|e| e["code"] == "CYCLE_DETECTED" || e["code"] == "EXPR_ERROR"),
        "expected $param cycle error: {errs:?}"
    );
    let warns = rep["warnings"].as_array().unwrap();
    assert!(
        warns.iter().any(|w| w["message"].as_str().unwrap_or("").contains("pbr_preset")),
        "expected pbr_preset warning: {warns:?}"
    );

    // 3. --strict-refs on import_glb / load_scene
    let dyn_path = tmp.join("dyn.jsonl");
    std::fs::write(
        &dyn_path,
        "{\"op\":\"import_glb\",\"path\":\"foo.glb\"}\n{\"op\":\"transform_node\",\"id\":\"imp_part\",\"translation\":[0,1,0]}\n{\"op\":\"load_scene\",\"path\":\"bar.scene.json\"}\n{\"op\":\"delete_node\",\"id\":\"loaded_part\"}\n",
    )
    .unwrap();
    let dyn_def = Command::new(bin)
        .args(["validate-script", dyn_path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(dyn_def.status.code(), Some(0));
    let dyn_strict = Command::new(bin)
        .args(["validate-script", dyn_path.to_str().unwrap(), "--strict-refs", "--json"])
        .output()
        .unwrap();
    assert_eq!(dyn_strict.status.code(), Some(1));
    let dyn_strict_val: Value = serde_json::from_slice(&dyn_strict.stdout).unwrap();
    assert_eq!(dyn_strict_val["errors"].as_array().unwrap().len(), 2);

    // 4. 100-op valid script < 10 ms in-process
    let mut ok_lines = vec![
        r#"{"op":"create_texture","id":"tx","size":256,"recipe":{"kind":"brushed_metal"}}"#.to_string(),
        r#"{"op":"create_material","id":"mat","texture_id":"tx"}"#.to_string(),
        r#"{"op":"create_mesh","id":"mesh","material_id":"mat","recipe":{"op":"box","w":0.2,"h":0.2,"d":0.2}}"#.to_string(),
    ];
    for i in 0..97 {
        ok_lines.push(format!(
            r#"{{"op":"create_node","id":"n_{i}","mesh_id":"mesh","translation":[{i},0,0]}}"#
        ));
    }
    let ok_path = tmp.join("ok100.jsonl");
    std::fs::write(&ok_path, ok_lines.join("\n") + "\n").unwrap();
    let out_ok = Command::new(bin)
        .args(["validate-script", ok_path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(out_ok.status.code(), Some(0));
    let ok_val: Value = serde_json::from_slice(&out_ok.stdout).unwrap();
    assert_eq!(ok_val["ok"], true);
    assert_eq!(ok_val["ops_checked"], 100);
    assert!(
        ok_val["elapsed_ms"].as_f64().unwrap() < 10.0,
        "100-op validate-script elapsed_ms={}",
        ok_val["elapsed_ms"]
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

struct ChildGuard(Option<std::process::Child>);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[test]
fn serve_tcp_shutdown_exits_cleanly_and_cleans_shadow_dir() {
    let bin = env!("CARGO_BIN_EXE_reze");
    let mut guard = ChildGuard(Some(
        Command::new(bin)
            .args(["serve", "--listen", "127.0.0.1:0"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    ));
    let child = guard.0.as_mut().unwrap();

    let pid = child.id();
    let shadow_dir = PathBuf::from(std::env::temp_dir()).join(format!("reze_kernel_shadow_{pid}"));

    let stdout = child.stdout.take().unwrap();
    let mut br = BufReader::new(stdout);
    let mut line = String::new();
    br.read_line(&mut line).unwrap();
    let port: u16 = line
        .trim()
        .strip_prefix("LISTENING ")
        .expect("expected LISTENING <port>")
        .parse()
        .unwrap();

    // made only when a kernel is loaded, so runs without one leave nothing behind
    assert!(!shadow_dir.exists(), "{} made before any kernel was loaded", shadow_dir.display());

    let mut tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let bad_dll = std::env::temp_dir().join(format!("reze_daemon_bad_abi_{}.dll", std::process::id()));
    std::fs::write(&bad_dll, b"NOT_A_VALID_PE_DLL").unwrap();
    writeln!(
        tcp,
        "{}",
        serde_json::json!({"op":"reload_kernel","cdylib_path": bad_dll.to_str().unwrap()})
    )
    .unwrap();
    tcp.flush().unwrap();
    let mut r1 = String::new();
    BufReader::new(tcp.try_clone().unwrap()).read_line(&mut r1).unwrap();
    let _ = std::fs::remove_file(&bad_dll);
    let v1: Value = serde_json::from_str(&r1).unwrap();
    assert_eq!(v1["ok"], false);
    assert!(shadow_dir.exists(), "expected {} after a kernel load", shadow_dir.display());
    assert_eq!(v1["code"], "ABI_MISMATCH");

    writeln!(tcp, r#"{{"op":"shutdown"}}"#).unwrap();
    tcp.flush().unwrap();
    let mut r2 = String::new();
    BufReader::new(tcp).read_line(&mut r2).unwrap();
    let v2: Value = serde_json::from_str(&r2).unwrap();
    assert_eq!(v2["ok"], true);
    assert_eq!(v2["data"]["shutdown"], true);

    let status = guard.0.take().unwrap().wait().unwrap();
    assert!(status.success(), "reze serve should exit 0 after shutdown");
    assert!(
        !shadow_dir.exists(),
        "shadow_dir {} leaked after shutdown!",
        shadow_dir.display()
    );
}

#[test]
fn wave5_validate_script_catches_multi_node_skel_cycles_bad_scalars_and_path_dollars() {
    let bin = env!("CARGO_BIN_EXE_reze");
    let tmp = std::env::temp_dir().join(format!("reze_w5_val_cli_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // 1. Multi-node skeleton cycle (a -> b -> a), nested control op inside $param batch,
    //    empty id, invalid metallic > 1, zero scale, count: 0, zero raycast dir, 0x0 render_preview
    let bad_path = tmp.join("bad_w5.jsonl");
    let bad_lines = [
        r#"{"op":"set_param","name":"w","value":1.0}"#,
        r#"{"op":"create_skeleton","id":"cyc_sk","joints":[{"name":"a","parent":"b"},{"name":"b","parent":"a"}]}"#,
        r#"{"op":"batch","ops":[{"op":"create_material","id":"m_ok","metallic":0.5},{"op":"begin_batch"},{"op":"create_mesh","id":"bx","recipe":{"op":"box","w":"$w","h":1,"d":1}}]}"#,
        r#"{"op":"create_material","id":"bad_mat","metallic":5.0}"#,
        r#"{"op":"create_node","id":"bad_scl","scale":[0.0,1.0,1.0]}"#,
        r#"{"op":"create_node","id":"   "}"#,
        r#"{"op":"query_raycast","origin":[0,0,0],"dir":[0,0,0]}"#,
        r#"{"op":"render_preview","path":"out.png","width":0,"height":100}"#,
        r#"{"op":"create_node","id":"root_n"}"#,
        r#"{"op":"create_node","id":"child_n","parent":"root_n"}"#,
        r#"{"op":"snap_contact","node_id":"root_n","target":"child_n","my_anchor":"min_y","target_anchor":"max_y"}"#,
    ];
    std::fs::write(&bad_path, bad_lines.join("\n") + "\n").unwrap();
    let out_bad = Command::new(bin)
        .args(["validate-script", bad_path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(out_bad.status.code(), Some(1));
    let rep: Value = serde_json::from_slice(&out_bad.stdout).unwrap();
    let errs = rep["errors"].as_array().unwrap();
    assert!(
        errs.iter().any(|e| e["line"] == 2 && e["code"] == "CYCLE_DETECTED"),
        "expected 2-node skeleton cycle on line 2: {errs:?}"
    );
    assert!(
        errs.iter().any(|e| e["line"] == 3 && e["code"] == "BATCH_NESTING"),
        "expected nested begin_batch in $param batch on line 3: {errs:?}"
    );
    for ln in [4u64, 5, 6, 7, 8, 11] {
        assert!(
            errs.iter().any(|e| e["line"] == ln && e["code"] == "INVALID_PARAMETER"),
            "expected INVALID_PARAMETER on line {ln}: {errs:?}"
        );
    }

    // 2. Literal '$' in import_glb / export_glb paths must NOT trigger false undefined-param error
    let ok_path = tmp.join("ok_dollar_path.jsonl");
    std::fs::write(
        &ok_path,
        "{\"op\":\"import_glb\",\"path\":\"C:/tmp/$build/in.glb\"}\n{\"op\":\"export_glb\",\"path\":\"C:/tmp/$out/out.glb\"}\n",
    )
    .unwrap();
    let out_ok = Command::new(bin)
        .args(["validate-script", ok_path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(out_ok.status.code(), Some(0), "stdout={}", String::from_utf8_lossy(&out_ok.stdout));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn bug_repro_daemon_serve_listen_wildcard_0_0_0_0_hangs_on_shutdown() {
    let bin = env!("CARGO_BIN_EXE_reze");
    let mut child = Command::new(bin)
        .args(["serve", "--listen", "0.0.0.0:0"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn reze serve");
    let stdout = child.stdout.take().unwrap();
    let mut line = String::new();
    BufReader::new(stdout).read_line(&mut line).unwrap();
    let port: u16 = line
        .trim()
        .strip_prefix("LISTENING ")
        .expect("LISTENING banner")
        .parse()
        .unwrap();

    let mut tcp = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    writeln!(tcp, r#"{{"op":"shutdown"}}"#).unwrap();
    tcp.flush().unwrap();
    let mut r = String::new();
    BufReader::new(tcp).read_line(&mut r).unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut exited = false;
    while std::time::Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            exited = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    if !exited {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(
        exited,
        "BUG BH-DMN-1: reze serve --listen 0.0.0.0:0 hung after shutdown instead of exiting cleanly"
    );
}

#[test]
fn bug_repro_daemon_tcp_disconnect_mid_batch_rolls_back_uncommitted_batch() {
    let bin = env!("CARGO_BIN_EXE_reze");
    let mut child = Command::new(bin)
        .args(["serve", "--listen", "127.0.0.1:0"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn reze serve");
    let stdout = child.stdout.take().unwrap();
    let mut line = String::new();
    BufReader::new(stdout).read_line(&mut line).unwrap();
    let port: u16 = line
        .trim()
        .strip_prefix("LISTENING ")
        .expect("LISTENING banner")
        .parse()
        .unwrap();
    let addr = format!("127.0.0.1:{port}");

    // Client 1 opens a batch, creates a material, and disconnects abruptly without commit/rollback
    {
        let mut c1 = TcpStream::connect(&addr).unwrap();
        writeln!(c1, r#"{{"op":"begin_batch"}}"#).unwrap();
        writeln!(c1, r#"{{"op":"create_material","id":"abandoned_mat"}}"#).unwrap();
        c1.flush().unwrap();
        let mut br = BufReader::new(c1);
        let mut resp = String::new();
        br.read_line(&mut resp).unwrap();
        resp.clear();
        br.read_line(&mut resp).unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(50));

    // Client 2 inspects and opens its own batch: abandoned batch must have been rolled back!
    let mut c2 = TcpStream::connect(&addr).unwrap();
    writeln!(c2, r#"{{"op":"inspect"}}"#).unwrap();
    writeln!(c2, r#"{{"op":"begin_batch"}}"#).unwrap();
    writeln!(c2, r#"{{"op":"rollback"}}"#).unwrap();
    writeln!(c2, r#"{{"op":"shutdown"}}"#).unwrap();
    c2.flush().unwrap();
    let mut br2 = BufReader::new(c2);
    let mut r_insp = String::new();
    br2.read_line(&mut r_insp).unwrap();
    let mut r_bb = String::new();
    br2.read_line(&mut r_bb).unwrap();
    let mut r_rb = String::new();
    let _ = br2.read_line(&mut r_rb);
    let mut r_sd = String::new();
    let _ = br2.read_line(&mut r_sd);
    let _ = child.wait();

    let v_insp: Value = serde_json::from_str(&r_insp).unwrap();
    let mats = v_insp["data"]["materials"].as_array().cloned().unwrap_or_default();
    assert!(
        mats.is_empty(),
        "BUG BH-DMN-2: TCP disconnect mid-begin_batch leaked uncommitted material: {v_insp}"
    );
    let v_bb: Value = serde_json::from_str(&r_bb).unwrap();
    assert_eq!(
        v_bb["ok"], true,
        "BUG BH-DMN-2: TCP disconnect mid-begin_batch left store stuck in batch mode: {v_bb}"
    );
}
