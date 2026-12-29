use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn test_cli_help_and_unknown_subcommand() {
    let bin = env!("CARGO_BIN_EXE_reze");
    let help = Command::new(bin).arg("--help").output().unwrap();
    assert!(help.status.success());

    let bad = Command::new(bin).arg("nonexistent-subcmd").output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn test_serve_malformed_json_and_uncommitted_eof_rollback() {
    let bin = env!("CARGO_BIN_EXE_reze");
    let mut child = Command::new(bin)
        .arg("serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, r#"{{"op":"ping"}}"#).unwrap();
        writeln!(stdin, r#"{{"op":"create_material","id":"m1"}}"#).unwrap();
        writeln!(stdin, r#"{{"op":"begin_batch"}}"#).unwrap();
        writeln!(stdin, r#"{{"op":"create_material","id":"m_uncommitted"}}"#).unwrap();
        // Malformed JSON inside uncommitted begin_batch triggers rollback
        writeln!(stdin, r#"{{malformed json"#).unwrap();
        // Open another batch and close stdin (unexpected EOF) -> rollback + non-zero exit
        writeln!(stdin, r#"{{"op":"begin_batch"}}"#).unwrap();
        writeln!(stdin, r#"{{"op":"create_material","id":"m_eof"}}"#).unwrap();
    }

    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success(), "unexpected EOF in batch must exit non-zero");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(lines.len() >= 6, "expected >= 6 JSONL responses, got {}", lines.len());
    // Line 4 (index 4): malformed JSON rolled back
    assert_eq!(lines[4]["ok"], false);
    assert_eq!(lines[4]["rolled_back"], true);
    // Final line: EOF rollback
    let last = lines.last().unwrap();
    assert_eq!(last["ok"], false);
    assert_eq!(last["rolled_back"], true);
}
