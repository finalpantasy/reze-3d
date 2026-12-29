//! `reze check --json` gives a program every loose piece; the text report keeps to a dozen.

use std::path::Path;
use std::process::Command;

#[test]
fn json_lists_every_loose_piece() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("loose");
    std::fs::create_dir_all(&dir).unwrap();
    let (rz, glb) = (dir.join("loose.rz"), dir.join("loose.glb"));
    // one row of boxes that touch, and 30 small ones in the air that are one part with it
    std::fs::write(&rz, "show box(4m, 10cm, 10cm) + (for i in 0..30: box(2cm, 2cm, 2cm) |> move(i*10cm - 1.5m, 30cm, 0m))\n").unwrap();
    let reze = env!("CARGO_BIN_EXE_reze");
    let run = |args: &[&str]| Command::new(reze).args(args).output().unwrap();
    let made = run(&["make", rz.to_str().unwrap(), "-o", glb.to_str().unwrap(), "--no-check"]);
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let json: serde_json::Value = serde_json::from_slice(&run(&["check", glb.to_str().unwrap(), "--json"]).stdout).unwrap();
    let loose = json["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "loose").count();
    assert_eq!(loose, 30, "{json:#}");
    let text = String::from_utf8_lossy(&run(&["check", glb.to_str().unwrap()]).stdout).into_owned();
    assert!(text.contains("18 more loose pieces") && text.contains("--json lists every one"), "{text}");
}
