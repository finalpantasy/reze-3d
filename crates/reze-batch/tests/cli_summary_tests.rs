use std::{fs, path::{Path, PathBuf}, process::{Command, Output}, sync::atomic::{AtomicU64, Ordering}};
static SEQ: AtomicU64 = AtomicU64::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let root=std::env::temp_dir().join(format!("reze-summary-{}-{}",std::process::id(),SEQ.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("input.jsonl"), b"{\"op\":\"ping\"}\n").unwrap();
        fs::write(root.join("manifest.json"), br#"{"tasks":[{"id":"t","script_jsonl":"input.jsonl"}]}"#).unwrap();
        Self(root)
    }
    #[cfg(unix)]
    fn run(&self, summary: &Path) -> Output {
        Command::new(env!("CARGO_BIN_EXE_reze-batch")).current_dir(&self.0)
         .args(["run","--manifest","manifest.json","--workers","1","--cache-dir","cache","--reze-exe","/bin/true","--out-summary"])
         .arg(summary).output().unwrap()
    }
}
impl Drop for Fixture { fn drop(&mut self) { let _=fs::remove_dir_all(&self.0); } }

#[cfg(unix)]
#[test]
fn summary_cannot_overwrite_script_or_manifest() {
    for alias in ["input.jsonl","./input.jsonl","manifest.json","./manifest.json"] {
        let f=Fixture::new();
        let path=f.0.join(alias);
        let before=fs::read(&path).unwrap();
        let output=f.run(Path::new(alias));
        assert!(!output.status.success(),"{alias}: {:?}",output);
        assert_eq!(fs::read(&path).unwrap(),before);
        assert!(!f.0.join("cache").exists(),"validation must run before batch");
    }
}

#[cfg(unix)]
#[test]
fn summary_cannot_overwrite_symlink_or_hardlink_to_script() {
    for hard in [false,true] {
        let f=Fixture::new();
        let path=f.0.join("input.jsonl");
        let alias=f.0.join("summary.json");
        if hard { fs::hard_link(&path,&alias).unwrap() } else { std::os::unix::fs::symlink(&path,&alias).unwrap(); }
        let before=fs::read(&path).unwrap();
        let output=f.run(&alias);
        assert!(!output.status.success(),"{:?}",output);
        assert_eq!(fs::read(&path).unwrap(),before);
        assert!(!f.0.join("cache").exists());
    }
}

#[cfg(unix)]
#[test]
fn output_aliases_rejected_even_if_not_created() {
    let f=Fixture::new();
    fs::write(f.0.join("manifest.json"), br#"{"tasks":[{"id":"t","script_jsonl":"input.jsonl","output_glb":"sub/out.glb"}]}"#).unwrap();
    let output=f.run(Path::new("sub/out.glb"));
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("summary"),"{:?}",output);
    assert!(!f.0.join("cache").exists());
}

#[cfg(unix)]
#[test]
fn legitimate_summary_created_and_replaced() {
    let f=Fixture::new();
    for _ in 0..2 {
        let output=f.run(Path::new("reports/new.json"));
        assert!(output.status.success(),"{:?}",output);
        let summary: serde_json::Value=serde_json::from_slice(&fs::read(f.0.join("reports/new.json")).unwrap()).unwrap();
        assert_eq!(summary["all_ok"],true);
        assert_eq!(summary,serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap());
    }
}

#[cfg(unix)]
#[test]
fn summary_checks_symlinked_ancestor_and_directory_before_run() {
    let f=Fixture::new();
    fs::create_dir(f.0.join("sub")).unwrap();
    std::os::unix::fs::symlink(f.0.join("sub"),f.0.join("alias")).unwrap();
    fs::write(f.0.join("manifest.json"), br#"{"tasks":[{"id":"t","script_jsonl":"input.jsonl","output_glb":"sub/future.glb"}]}"#).unwrap();
    for path in ["alias/future.glb","sub","input.jsonl/cannot.json"] {
        let output=f.run(Path::new(path));
        assert!(!output.status.success(),"{:?}",output);
        assert!(String::from_utf8_lossy(&output.stderr).contains("summary"),"{:?}",output);
        assert!(!f.0.join("cache").exists());
    }
}
