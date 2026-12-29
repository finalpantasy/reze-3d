use std::{env, fs, process::Command};

#[test]
#[ignore = "set REZE to the installed reze executable"]
fn finds_seat_and_preserves_source() {
    let dir = tempfile::tempdir_in(".").unwrap();
    let file = dir.path().join("seat example.rz");
    let src = include_bytes!("../seat.rz");
    fs::write(&file, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_design-audit"))
        .arg(&file)
        .arg("--reze")
        .arg(env::var_os("REZE").expect("set REZE"))
        .output()
        .unwrap();
    let report = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{report}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(report.contains("55mm -> 60.5mm"), "{report}");
    assert!(
        report.contains("loose") || report.contains("floating"),
        "{report}"
    );
    assert!(report.contains("/14 trials flagged; 2 zero"), "{report}");
    assert_eq!(fs::read(&file).unwrap(), src);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
