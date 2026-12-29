#![cfg(unix)]
use serde_json::{json, Value};
use std::{fs, path::{Path, PathBuf}, process::Command, time::{SystemTime, UNIX_EPOCH}};
use std::os::unix::fs::PermissionsExt;

struct Temp(PathBuf);
impl Temp {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "reze_snapshot_{tag}_{}_{}", std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}
fn executable(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
fn run(root: &Path, qa: bool) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_reze-batch"));
    cmd.args(["run", "--manifest"]).arg(root.join("manifest.json"))
        .args(["--workers", "1", "--cache-dir"]).arg(root.join("cache"))
        .arg("--reze-exe").arg(root.join("child"));
    if qa { cmd.arg("--reze-qa-exe").arg(root.join("qa")); }
    let result = cmd.output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    serde_json::from_slice(&result.stdout).unwrap()
}
fn task(summary: &Value) -> &Value { &summary["tasks"][0] }

#[test]
fn source_mutation_during_execution_cannot_poison_result_or_qa_cache() {
    let temp = Temp::new("mutate"); let r = &temp.0;
    let orig_script = b"{\"op\":\"ping\"}\n"; let next_script = b"{\"op\":\"pong\"}\n";
    let glb: &[u8] = include_bytes!("fixtures/strict-qa/pass.glb");
    let old_intent: &[u8] = include_bytes!("fixtures/strict-qa/intent.json");
    let mut new_intent = old_intent.to_vec(); new_intent.extend_from_slice(b"  \n");
    let spec: reze_qa::IntentSpec = serde_json::from_slice(old_intent).unwrap();
    let receipt = |raw: &[u8]| { let q = reze_qa::verify_glb(glb, Some(&spec), Some(raw)); assert_eq!(q.gate, reze_qa::GateStatus::PassScope); serde_json::to_vec(&q).unwrap() };
    let old_receipt = receipt(old_intent); let new_receipt = receipt(&new_intent); assert_ne!(old_receipt, new_receipt);
    for (name, bytes) in [("script.jsonl", orig_script.as_slice()), ("input.bin", b"old".as_slice()), ("intent.json", old_intent), ("old.intent", old_intent), ("new.intent", new_intent.as_slice()), ("old.receipt", old_receipt.as_slice()), ("new.receipt", new_receipt.as_slice()), ("pass.glb", glb)] { fs::write(r.join(name), bytes).unwrap(); }
    fs::write(r.join("manifest.json"), json!({"tasks":[{"id":"t","script_jsonl":"script.jsonl","inputs":["input.bin","input.bin"],"output_glb":"result.glb","output_scene":"result.scene.json","run_qa":true,"intent_json":"intent.json"}]}).to_string()).unwrap();
    executable(&r.join("child"), &format!("if [ ! -f '{0}/mutated' ]; then\n printf new > '{0}/input.bin'\n printf '{{\"op\":\"pong\"}}\\n' > '{0}/script.jsonl'\n cp '{0}/new.intent' '{0}/intent.json'\n touch '{0}/mutated'\nfi\ncat \"$2\" input.bin > result.scene.json\ncp '{0}/pass.glb' result.glb", r.display()));
    executable(&r.join("qa"), &format!("test \"$3\" = --intent; test \"$5\" = --out; if cmp -s \"$4\" '{0}/old.intent'; then cp '{0}/old.receipt' \"$6\"; elif cmp -s \"$4\" '{0}/new.intent'; then cp '{0}/new.receipt' \"$6\"; else exit 75; fi", r.display()));
    let first = run(r,true); let old_key = task(&first)["cache_key"].as_str().unwrap().to_owned();
    assert_eq!(task(&first)["cache_hit"],false); assert_eq!(task(&first)["qa_passed"],true);
    assert_eq!(fs::read(r.join("result.glb")).unwrap(),glb);
    assert_eq!(fs::read(r.join("result.scene.json")).unwrap(),[orig_script.as_slice(),b"old"].concat());
    assert_eq!(fs::read(r.join("cache").join(&old_key).join("qa_receipt.json")).unwrap(),old_receipt);
    assert_eq!(fs::read(r.join("script.jsonl")).unwrap(),next_script); assert_eq!(fs::read(r.join("input.bin")).unwrap(),b"new"); assert_eq!(fs::read(r.join("intent.json")).unwrap(),new_intent);
    let second=run(r,true); let new_key=task(&second)["cache_key"].as_str().unwrap(); assert_ne!(new_key,old_key);
    assert_eq!(task(&second)["cache_hit"],false); assert_eq!(task(&second)["qa_passed"],true);
    assert_eq!(fs::read(r.join("result.scene.json")).unwrap(),[next_script.as_slice(),b"new"].concat());
    assert_eq!(fs::read(r.join("cache").join(new_key).join("qa_receipt.json")).unwrap(),new_receipt);
    fs::write(r.join("script.jsonl"),orig_script).unwrap(); fs::write(r.join("input.bin"),b"old").unwrap(); fs::write(r.join("intent.json"),old_intent).unwrap();
    fs::remove_file(r.join("result.glb")).unwrap(); fs::remove_file(r.join("result.scene.json")).unwrap();
    let third=run(r,true); assert_eq!(task(&third)["cache_key"],old_key); assert_eq!(task(&third)["cache_hit"],true); assert_eq!(task(&third)["qa_passed"],true);
    assert_eq!(fs::read(r.join("result.glb")).unwrap(),glb);
    assert_eq!(fs::read(r.join("result.scene.json")).unwrap(),[orig_script.as_slice(),b"old"].concat());
}

#[test]
fn retry_after_source_rewrite_is_cached_under_the_actual_retry_bytes() {
    let temp = Temp::new("retry");
    let r = &temp.0;
    fs::write(r.join("script.jsonl"), b"{\"op\":\"ping\"}\n").unwrap();
    fs::write(r.join("input.bin"), b"old").unwrap();
    fs::write(r.join("manifest.json"), json!({"tasks":[{
        "id":"t","script_jsonl":"script.jsonl","inputs":["input.bin"],
        "output_glb":"result.glb","max_retries":1
    }]}).to_string()).unwrap();
    executable(&r.join("child"), &format!(
        "if [ ! -f '{0}/mutated' ]; then\n  printf new > '{0}/input.bin'\n  touch '{0}/mutated'\n  exit 7\nfi\ncat input.bin > result.glb",
        r.display()
    ));
    let first = run(r, false);
    let new_key = task(&first)["cache_key"].as_str().unwrap().to_owned();
    assert_eq!(task(&first)["attempts"], 2);
    assert_eq!(task(&first)["retries"], 1);
    assert_eq!(fs::read(r.join("result.glb")).unwrap(), b"new");

    fs::remove_file(r.join("result.glb")).unwrap();
    let second = run(r, false);
    assert_eq!(task(&second)["cache_key"], new_key);
    assert_eq!(task(&second)["cache_hit"], true);
    assert_eq!(fs::read(r.join("result.glb")).unwrap(), b"new");

    fs::write(r.join("input.bin"), b"old").unwrap();
    let third = run(r, false);
    assert_ne!(task(&third)["cache_key"], new_key);
    assert_eq!(task(&third)["cache_hit"], false);
    assert_eq!(fs::read(r.join("result.glb")).unwrap(), b"old");
}
