#![cfg(unix)]
use serde_json::{json, Value};
use std::{fs, os::unix::fs::PermissionsExt, path::{Path, PathBuf}, process::Command, time::{SystemTime, UNIX_EPOCH}};

struct Fixture(PathBuf);
impl Fixture {
    fn new(tag: &str) -> Self {
        let root=std::env::temp_dir().join(format!("reze_script_{tag}_{}_{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(root.join("job")).unwrap();
        Self(root)
    }
    fn run(&self, inputs: &[&Path], output: &Path, lines: &[Value], body: &str) {
        let d=self.0.join("job");
        fs::write(d.join("script.jsonl"), lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")+"\n").unwrap();
        let child=self.0.join("mock-reze");
        // Mock child validates the actual JSONL handed to it by reze-batch.
        fs::write(&child,format!("#!/usr/bin/env python3\nimport json, pathlib, sys\ncommands=[json.loads(line) for line in pathlib.Path(sys.argv[2]).read_text().splitlines() if line.strip()]\n{body}\n")).unwrap();
        fs::set_permissions(&child, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(d.join("manifest.json"),json!({"tasks":[{"id":"p","script_jsonl":"script.jsonl","inputs":inputs,"output_glb":output}]}).to_string()).unwrap();
        let mut batch=Command::new(env!("CARGO_BIN_EXE_reze-batch"));
        batch.current_dir(&self.0).arg("run").arg("--manifest").arg(d.join("manifest.json"))
            .args(["--workers","1","--cache-dir"]);
        if self.0.to_string_lossy().contains("relative_cache") {
            batch.arg("cache");
        } else {
            batch.arg(self.0.join("cache"));
        }
        let output=batch.arg("--reze-exe").arg(child).output().unwrap();
        assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
    }
}
impl Drop for Fixture {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
#[test]
fn absolute_declared_import_uses_private_staged_copy() {
    let f=Fixture::new("abs_input");
    let input=f.0.join("source.glb");
    let out=f.0.join("job/result.glb");
    fs::write(&input,b"source").unwrap();
    f.run(&[&input], &out, &[json!({"op":"import_glb","path":input,"prefix":"keep"}),json!({"op":"export_glb","path":out,"deterministic":true})], r#"
p=pathlib.Path(commands[0]['path'])
assert p.resolve()==pathlib.Path('source.glb').resolve(), str(p)
assert commands[0]['prefix']=='keep'
assert p.read_bytes()==b'source'
p.write_bytes(b'mock changed staged file')
pathlib.Path(commands[1]['path']).write_bytes(b'result')
"#);
    assert_eq!(fs::read(&input).unwrap(),b"source"); assert_eq!(fs::read(&out).unwrap(),b"result");
}
#[test]
fn output_path_prefix_and_unrelated_text_unchanged() {
    let f=Fixture::new("substring");
    let out=f.0.join("job/result.glb");
    let prefix=format!("{}-literal",out.display());
    let original=f.0.join("job/result.glb.other");
    let lines=[json!({"op":"import_glb","path":original,"prefix":prefix}),json!({"op":"export_glb","path":out,"deterministic":true})];
    f.run(&[], &out, &lines, &format!(r#"
assert commands[0]['prefix']=={}, commands[0]
assert commands[0]['path']=={}, commands[0]
p=pathlib.Path(commands[1]['path'])
assert p.resolve()==pathlib.Path('result.glb').resolve()
p.write_bytes(b'correct')
"#,json!(prefix),json!(original)));
    assert_eq!(fs::read(&out).unwrap(),b"correct");
}
#[test]
fn template_path_json_escaping_and_literal_control() {
    let f=Fixture::new("quoted_template");
    let out=f.0.join("job/result\"name.glb");
    let lines=[json!({"op":"import_glb","path":"unchanged.glb","prefix":"{{OUT_GLB}}"}),json!({"op":"export_glb","path":"{{OUT_GLB}}","deterministic":true})];
    f.run(&[], &out, &lines, r#"
assert commands[0]['prefix']=='{{OUT_GLB}}', commands[0]
assert commands[0]['path']=='unchanged.glb', commands[0]
assert commands[1]['path']=='result"name.glb', commands[1]
pathlib.Path(commands[1]['path']).write_bytes(b'quoted')
"#);
    assert_eq!(fs::read(&out).unwrap(),b"quoted");
}
#[test]
fn relative_import_and_nested_output_are_preserved() {
    let f=Fixture::new("relative");
    let src=f.0.join("job/assets/source.glb");
    fs::create_dir_all(src.parent().unwrap()).unwrap();
    fs::write(&src,b"source").unwrap();
    let in_path=Path::new("assets/source.glb");
    let out_path=Path::new("results/out.glb");
    f.run(&[in_path], out_path, &[json!({"op":"import_glb","path":in_path,"prefix":"unchanged"}),json!({"op":"export_glb","path":out_path,"deterministic":true})], r#"
p=pathlib.Path(commands[0]['path'])
assert p==pathlib.Path('assets/source.glb')
assert p.read_bytes()==b'source'
assert commands[0]['prefix']=='unchanged'
out=pathlib.Path(commands[1]['path'])
assert out==pathlib.Path('results/out.glb')
out.write_bytes(b'ok')
"#);
    assert_eq!(fs::read(src).unwrap(),b"source");
    assert_eq!(fs::read(f.0.join("job/results/out.glb")).unwrap(),b"ok");
}


#[test]
fn relative_cache_dir_still_delivers_readable_rewritten_script() {
    let f=Fixture::new("relative_cache");
    let out=f.0.join("job/result.glb");
    f.run(&[], &out, &[json!({"op":"export_glb","path":out,"deterministic":true})], r#"
assert pathlib.Path(sys.argv[2]).is_absolute()
assert pathlib.Path(commands[0]['path']).resolve()==pathlib.Path('result.glb').resolve()
pathlib.Path(commands[0]['path']).write_bytes(b'ok')
"#);
    assert_eq!(fs::read(&out).unwrap(),b"ok");
}
