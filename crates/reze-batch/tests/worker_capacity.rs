#![cfg(target_os = "linux")]
use serde_json::{json, Value};
use std::{fs, os::unix::fs::PermissionsExt, process::{Command, Stdio}, thread, time::{Duration, Instant}};

fn run_capacity(n: usize, requested: usize) -> (usize, Value) {
    let root = std::env::temp_dir().join(format!("reze-worker-capacity-{}-{n}-{requested}",std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let fake = root.join("worker");
    fs::write(&fake, "#!/bin/sh\nsleep 0.5\nexit 0\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(root.join("task.jsonl"), "{}\n").unwrap();
    let tasks: Vec<_> = (0..n).map(|id| json!({"id":format!("t{id}"),"script_jsonl":"task.jsonl"})).collect();
    let manifest = root.join("dag.json");
    fs::write(&manifest,json!({"tasks":tasks}).to_string()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_reze-batch"))
        .arg("run").arg("--manifest").arg(&manifest)
        .arg("--workers").arg(requested.to_string())
        .arg("--cache-dir").arg(root.join("cache"))
        .arg("--reze-exe").arg(&fake)
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let start = Instant::now();
    let mut peak = 0;
    while child.try_wait().unwrap().is_none() {
        if let Ok(tasks) = fs::read_dir(format!("/proc/{}/task",child.id())) {
            peak = peak.max(tasks.count());
        }
        if start.elapsed() > Duration::from_secs(5) {
            child.kill().unwrap(); child.wait().unwrap(); panic!("batch timeout");
        }
        thread::sleep(Duration::from_millis(5));
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
    let summary=serde_json::from_slice(&out.stdout).unwrap();
    fs::remove_dir_all(root).unwrap();
    (peak,summary)
}

#[test]
fn one_task_does_not_launch_eight_pool_threads() {
    let (peak,summary)=run_capacity(1,8);
    assert_eq!(peak,2,"main + one worker; observed {peak}");
    assert_eq!(summary["workers"],8);
    assert_eq!(summary["workers_spawned"],1);
    assert_eq!(summary["total_tasks"],1);
}

#[test]
fn normal_two_worker_request_retains_capacity() {
    let (peak,summary)=run_capacity(3,2);
    assert_eq!(peak,3,"main + two workers; observed {peak}");
    assert_eq!(summary["workers"],2);
    assert_eq!(summary["workers_spawned"],2);
    assert_eq!(summary["total_tasks"],3);
}
