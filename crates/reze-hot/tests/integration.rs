use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn find_reze_exe() -> Option<PathBuf> {
    let hot_bin = PathBuf::from(env!("CARGO_BIN_EXE_reze-hot"));
    let sibling = hot_bin.parent()?.join(format!("reze{}", std::env::consts::EXE_SUFFIX));
    if sibling.exists() {
        return Some(sibling);
    }
    let proto = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    for prof in ["debug", "release"] {
        let cand = proto.join("target").join(prof).join(format!("reze{}", std::env::consts::EXE_SUFFIX));
        if cand.exists() {
            return Some(cand);
        }
    }
    None
}

struct ChildGuard(Option<std::process::Child>);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[test]
fn reze_hot_cli_validation_and_daemon_stale_abi_shutdown_cleanup() {
    let hot_bin = env!("CARGO_BIN_EXE_reze-hot");

    // 1. CLI help and invalid flag rejection
    let help = Command::new(hot_bin).arg("--help").output().unwrap();
    assert!(help.status.success());

    let bad_crate = Command::new(hot_bin)
        .args(["probe", "--crate", "unknown-crate"])
        .output()
        .unwrap();
    assert_eq!(bad_crate.status.code(), Some(2));

    let bad_backend = Command::new(hot_bin)
        .args(["rebuild", "--backend", "wat"])
        .output()
        .unwrap();
    assert_eq!(bad_backend.status.code(), Some(2));

    // 2. If reze.exe is available, verify stale-ABI rejection + clean {"op":"shutdown"} exit & shadow-dir cleanup
    let Some(reze_exe) = find_reze_exe() else {
        eprintln!("skipping reze.exe shutdown cross-check: reze executable not yet built");
        return;
    };

    let mut guard = ChildGuard(Some(
        Command::new(reze_exe)
            .args(["serve", "--listen", "127.0.0.1:0"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    ));
    let child = guard.0.as_mut().unwrap();

    let pid = child.id();
    let shadow_dir = std::env::temp_dir().join(format!("reze_kernel_shadow_{pid}"));

    let mut br = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    br.read_line(&mut line).unwrap();
    let port: u16 = line
        .trim()
        .strip_prefix("LISTENING ")
        .expect("LISTENING <port>")
        .parse()
        .unwrap();
    assert!(!shadow_dir.exists(), "shadow_dir is made only when a kernel is loaded");

    // Connect over TCP, reject stale/invalid kernel DLL, then shut down cleanly
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let tmp_bad_dll = std::env::temp_dir().join(format!("reze_hot_bad_abi_{}.dll", std::process::id()));
    std::fs::write(&tmp_bad_dll, b"NOT_A_VALID_PE_DLL").unwrap();
    writeln!(
        tcp,
        "{}",
        serde_json::json!({
            "op": "reload_kernel",
            "cdylib_path": tmp_bad_dll.to_str().unwrap()
        })
    )
    .unwrap();
    tcp.flush().unwrap();

    let mut r_bad = String::new();
    BufReader::new(tcp.try_clone().unwrap()).read_line(&mut r_bad).unwrap();
    let _ = std::fs::remove_file(&tmp_bad_dll);
    let v_bad: Value = serde_json::from_str(&r_bad).unwrap();
    assert_eq!(v_bad["ok"], false);
    assert_eq!(v_bad["code"], "ABI_MISMATCH");
    assert!(shadow_dir.exists(), "shadow_dir must exist after a kernel load");

    writeln!(tcp, r#"{{"op":"shutdown"}}"#).unwrap();
    tcp.flush().unwrap();
    let mut r_sd = String::new();
    BufReader::new(tcp).read_line(&mut r_sd).unwrap();
    let v_sd: Value = serde_json::from_str(&r_sd).unwrap();
    assert_eq!(v_sd["ok"], true);
    assert_eq!(v_sd["data"]["shutdown"], true);

    let status = guard.0.take().unwrap().wait().unwrap();
    assert!(status.success(), "reze serve failed to exit cleanly on shutdown");
    assert!(
        !shadow_dir.exists(),
        "shadow_dir {} was not cleaned up on shutdown",
        shadow_dir.display()
    );
}
