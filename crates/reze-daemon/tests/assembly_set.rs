use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn folder() -> PathBuf {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("assembly-set-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn check(file: &Path, setting: Option<&str>, before_file: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_reze"));
    command.arg("check");
    if before_file {
        if let Some(setting) = setting {
            command.args(["--set", setting]);
        }
        command.arg(file);
    } else {
        command.arg(file);
        if let Some(setting) = setting {
            command.args(["--set", setting]);
        }
    }
    command.arg("--json").output().unwrap()
}

fn report(output: &Output) -> serde_json::Value {
    assert!(
        output.status.success(),
        "exit {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn check_uses_sets_only_for_rz_inputs() {
    let dir = folder();
    let script = dir.join("assembly.RZ");
    std::fs::write(
        &script,
        "let n = 1\nshow for i in 0..n: box(1m, 1m, 1m, 1) |> move(i*2m, 0m, 0m)\n",
    )
    .unwrap();

    let base = report(&check(&script, None, false));
    let with_set_after = report(&check(&script, Some("n=2"), false));
    let with_set_before = report(&check(&script, Some("n=3"), true));
    assert_eq!(base["triangles"], 12);
    assert_eq!(with_set_after["triangles"], 24);
    assert_eq!(with_set_before["triangles"], 36);

    let invalid_set = check(&script, Some("n=oops"), false);
    assert_eq!(invalid_set.status.code(), Some(2));
    assert!(
        invalid_set.stdout.is_empty(),
        "invalid sets must not print a clean report"
    );
    assert!(String::from_utf8_lossy(&invalid_set.stderr).contains("--set"));

    let glb = dir.join("assembly.glb");
    let made = Command::new(env!("CARGO_BIN_EXE_reze"))
        .current_dir(&dir)
        .args(["make"])
        .arg(&script)
        .arg("-o")
        .arg(&glb)
        .arg("--no-check")
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "exit {}: {}",
        made.status,
        String::from_utf8_lossy(&made.stderr)
    );

    let glb_report = report(&check(&glb, None, false));
    assert_eq!(glb_report["triangles"], 12);

    let glb_with_set = check(&glb, Some("n=2"), false);
    assert_eq!(glb_with_set.status.code(), Some(2));
    assert!(
        glb_with_set.stdout.is_empty(),
        "rejected sets must not print a report"
    );
    let error = String::from_utf8_lossy(&glb_with_set.stderr);
    assert!(error.contains("--set"), "{error}");
    assert!(error.contains(".rz"), "{error}");
    assert!(error.contains("before exporting"), "{error}");

    let missing_glb_with_set = check(&dir.join("missing.glb"), Some("n=2"), true);
    assert_eq!(missing_glb_with_set.status.code(), Some(2));
    assert!(missing_glb_with_set.stdout.is_empty());
    let error = String::from_utf8_lossy(&missing_glb_with_set.stderr);
    assert!(error.contains("--set"), "{error}");
    assert!(error.contains("before exporting"), "{error}");

    let _ = std::fs::remove_dir_all(dir);
}
