#![cfg(unix)]
use serde_json::{json, Value};
use std::{fs, path::Path, process::{Command, Output}, time::{SystemTime, UNIX_EPOCH}};
use std::os::unix::fs::PermissionsExt;

fn run_fixture(root: &Path, inputs: &[&Path], output: &str, body: &str) -> Output {
    let manifest_dir = root.join("job");
    fs::create_dir_all(&manifest_dir).unwrap();
    let script = manifest_dir.join("script.jsonl");
    fs::write(&script, "{\"op\":\"ping\"}\n").unwrap();
    let child = root.join("mock-child");
    fs::write(&child, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(&child, fs::Permissions::from_mode(0o700)).unwrap();
    let manifest = manifest_dir.join("manifest.json");
    let input_strings: Vec<Value> = inputs.iter().map(|p| json!(p)).collect();
    fs::write(&manifest, json!({"tasks":[{"id":"t", "script_jsonl":"script.jsonl", "inputs":input_strings, "output_glb":output}]}).to_string()).unwrap();
    Command::new(env!("CARGO_BIN_EXE_reze-batch")).args(["run", "--manifest"]).arg(manifest)
        .args(["--workers","1","--cache-dir"]).arg(root.join("cache"))
        .arg("--reze-exe").arg(child).output().unwrap()
}
fn root(tag: &str) -> std::path::PathBuf {
    let path=std::env::temp_dir().join(format!("reze_stage_{}_{}_{}",tag,std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(&path).unwrap(); path
}
#[test]
fn reject_same_basename_before_source_mutation() {
    let root=root("collision");
    let a=root.join("a/input.glb"); let b=root.join("b/input.glb");
    fs::create_dir_all(a.parent().unwrap()).unwrap(); fs::create_dir_all(b.parent().unwrap()).unwrap();
    fs::write(&a,b"first").unwrap(); fs::write(&b,b"second").unwrap();
    let result=run_fixture(&root,&[&a,&b],"result.glb","printf good > result.glb");
    let first=fs::read(&a).unwrap(); let second=fs::read(&b).unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(first,b"first","staging was allowed to mutate original hardlinked input");
    assert_eq!(second,b"second");
    assert!(!result.status.success(), "ambiguous sandbox input paths were accepted");
}
#[test]
fn reject_staged_input_as_generated_fallback() {
    let root=root("fallback"); let input=root.join("output.glb"); fs::write(&input,b"source").unwrap();
    let result=run_fixture(&root,&[&input],"result.glb",":");
    let produced=root.join("job/result.glb").exists();
    fs::remove_dir_all(&root).unwrap();
    assert!(!result.status.success(),"staged input was published as output");
    assert!(!produced);
}
#[test]
fn child_writes_cannot_mutate_staged_source_file() {
    let root=root("private"); let input=root.join("input.glb"); fs::write(&input,b"source").unwrap();
    let result=run_fixture(&root,&[&input],"result.glb","printf changed > input.glb; printf good > result.glb");
    let original=fs::read(&input).unwrap(); let out=fs::read(root.join("job/result.glb")).ok();
    fs::remove_dir_all(&root).unwrap();
    assert!(result.status.success(), "{}",String::from_utf8_lossy(&result.stderr));
    assert_eq!(original,b"source");
    assert_eq!(out.as_deref(),Some(b"good".as_slice()));
}
#[test]
fn intended_fallback_still_publishes_without_staged_input() {
    let root=root("fallback_control");
    let result=run_fixture(&root,&[],"result.glb","printf good > output.glb");
    let out=fs::read(root.join("job/result.glb")).ok();
    fs::remove_dir_all(&root).unwrap();
    assert!(result.status.success(), "{}",String::from_utf8_lossy(&result.stderr));
    assert_eq!(out.as_deref(),Some(b"good".as_slice()));
}
#[test]
fn exact_duplicate_input_is_deduplicated() {
    let root=root("duplicate_control"); let input=root.join("input.glb"); fs::write(&input,b"source").unwrap();
    let result=run_fixture(&root,&[&input,&input],"result.glb","cat input.glb > result.glb");
    let out=fs::read(root.join("job/result.glb")).ok();
    fs::remove_dir_all(&root).unwrap();
    assert!(result.status.success(), "{}",String::from_utf8_lossy(&result.stderr));
    assert_eq!(out.as_deref(),Some(b"source".as_slice()));
}
