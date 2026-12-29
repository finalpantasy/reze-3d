#![cfg(unix)]
use serde_json::{json, Value};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::{Command, Stdio}, thread, time::{Duration, Instant}};

fn fixture(root: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = root.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn run_case(name: &str, worker: &str, qa: Option<&str>, expect_ok: bool, retries: u32, expected_error: Option<&str>) {
    let root = std::env::temp_dir().join(format!("reze-scheduler-{}-{name}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let worker = if qa.is_some() {
        // A real GLB and a real receipt from the QA library keep this a
        // successful strict-gate test; the noisy subprocess still runs.
        let glb = include_bytes!("fixtures/strict-qa/pass.glb");
        let intent = include_bytes!("fixtures/strict-qa/intent.json");
        let spec = serde_json::from_slice(intent).unwrap();
        let receipt = reze_qa::verify_glb(glb, Some(&spec), Some(intent));
        assert_eq!(receipt.gate, reze_qa::GateStatus::PassScope);
        fs::write(root.join("valid.glb"), glb).unwrap();
        fs::write(root.join("intent.json"), intent).unwrap();
        fs::write(root.join("valid.qa.json"), serde_json::to_vec(&receipt).unwrap()).unwrap();
        worker.replace("printf dummy > output.glb", &format!("cp '{}' output.glb", root.join("valid.glb").display()))
    } else {worker.to_string()};
    let child = fixture(&root, "mock-worker", &worker);
    let mut task = json!({"id":"p","script_jsonl":"work.jsonl","max_retries":retries});
    if let Some(_) = qa {
        task["output_glb"] = json!("output.glb");
        task["run_qa"] = json!(true);
        task["intent_json"] = json!("intent.json");
    }
    fs::write(root.join("work.jsonl"), "{}\n").unwrap();
    fs::write(root.join("dag.json"), json!({"tasks":[task]}).to_string()).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_reze-batch"));
    cmd.arg("run").arg("--manifest").arg(root.join("dag.json"))
        .arg("--workers").arg("2").arg("--cache-dir").arg(root.join("cache"))
        .arg("--reze-exe").arg(child);
    if let Some(qa_body) = qa {
        let body=qa_body.replace("printf '{}' > qa_receipt.json", &format!("cp '{}' \"$6\"",root.join("valid.qa.json").display()));
        cmd.arg("--reze-qa-exe").arg(fixture(&root, "mock-qa", &body));
    }
    // Keep the batch's own summary/diagnostics out of pipes as well.
    let stderr = root.join("stderr");
    let stdout = root.join("stdout");
    let mut proc = cmd.stdin(Stdio::null())
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap()).spawn().unwrap();
    let start=Instant::now();
    let status=loop {
        if let Some(status)=proc.try_wait().unwrap() {break status;}
        if start.elapsed()>Duration::from_secs(5) {
            proc.kill().unwrap(); proc.wait().unwrap();
            panic!("batch deadlocked with chatty child: {name}");
        }
        thread::sleep(Duration::from_millis(20));
    };
    let diagnostic=fs::read_to_string(stderr).unwrap();
    assert_eq!(status.success(),expect_ok,"{name}: {diagnostic}");
    if let Some(expected)=expected_error {assert!(diagnostic.contains(expected),"{diagnostic}");}
    if expect_ok {
        let report:Value=serde_json::from_str(&fs::read_to_string(stdout).unwrap()).unwrap();
        assert_eq!(report["all_ok"], true);
        assert_eq!(report["tasks"][0]["attempts"],1);
        if qa.is_some() {assert_eq!(report["tasks"][0]["qa_passed"],true);}
    }
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn success_worker_stdout_and_stderr_exceed_pipe_capacity() {
    run_case("worker-chatty","head -c 1048576 /dev/zero; head -c 1048576 /dev/zero >&2; exit 0",None,true,0,None);
}
#[test]
fn failed_worker_drains_stderr_and_reports_final_error() {
    run_case("worker-fail","head -c 1048576 /dev/zero >&2; echo fatal-marker >&2; exit 7",None,false,1,Some("fatal-marker"));
}
#[test]
fn qa_child_stdout_and_stderr_exceed_pipe_capacity() {
    run_case("qa-chatty","printf dummy > output.glb; exit 0",Some("head -c 1048576 /dev/zero; head -c 1048576 /dev/zero >&2; printf '{}' > qa_receipt.json; exit 0"),true,0,None);
}

#[test]
fn failed_qa_preserves_last_diagnostic() {
    run_case("qa-fail","printf dummy > output.glb; exit 0",Some("head -c 1048576 /dev/zero >&2; echo qa-fatal-marker >&2; exit 8"),false,0,Some("qa-fatal-marker"));
}
