//! Opening a log whose last change is damaged says so everywhere and destroys nothing.
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn reze() -> Command {
    Command::new(env!("CARGO_BIN_EXE_reze"))
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("reze-dropped-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// Lines through `reze serve` on stdin.
fn serve(wal: &Path, ops: &[Value]) -> Output {
    let mut child = reze().args(["serve", "--wal"]).arg(wal)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    for op in ops {
        writeln!(input, "{op}").unwrap();
    }
    drop(input);
    child.wait_with_output().unwrap()
}

fn answers(out: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn told(answer: &Value) -> bool {
    answer["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("was dropped"))
}

/// A log with two changes, the last one with a flipped bit. Returns the length of the damaged record.
fn damaged(wal: &Path) -> usize {
    let first = serve(wal, &[json!({"op":"create_material","id":"one"})]);
    assert!(first.status.success(), "{first:?}");
    let start = fs::read(wal).unwrap().len();
    let second = serve(wal, &[json!({"op":"create_material","id":"two"})]);
    assert!(second.status.success(), "{second:?}");
    let mut bytes = fs::read(wal).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(wal, &bytes).unwrap();
    bytes.len() - start
}

fn kept(wal: &Path) -> Vec<PathBuf> {
    fs::read_dir(wal.parent().unwrap()).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().contains(".dropped-")).collect()
}

#[test]
fn the_command_line_and_the_first_answer_report_the_dropped_change() {
    let d = dir("stdin");
    let wal = d.join("scene.wal");
    let size = damaged(&wal);
    let out = serve(&wal, &[json!({"op":"ping"}), json!({"op":"ping"})]);
    assert!(out.status.success(), "{out:?}");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("was dropped") && said.contains(&format!("{size} bytes")), "{said}");
    let answers = answers(&out);
    assert!(told(&answers[0]) && !told(&answers[1]), "{answers:?}");
    let files = kept(&wal);
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(fs::read(&files[0]).unwrap().len(), size);

    let again = serve(&wal, &[json!({"op":"ping"})]);
    assert!(!String::from_utf8_lossy(&again.stderr).contains("was dropped"), "{again:?}");
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_quiet_script_run_still_reports_it() {
    let d = dir("script");
    let wal = d.join("scene.wal");
    damaged(&wal);
    let script = d.join("s.jsonl");
    fs::write(&script, "{\"op\":\"ping\"}\n").unwrap();
    let out = reze().arg("run-script").arg(&script).arg("--quiet").arg("--wal").arg(&wal).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("was dropped"), "{out:?}");
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn every_connection_hears_it_in_its_first_answer() {
    let d = dir("tcp");
    let wal = d.join("scene.wal");
    damaged(&wal);
    let mut child = reze().args(["serve", "--listen", "127.0.0.1:0", "--wal"]).arg(&wal)
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let port = line.trim().strip_prefix("LISTENING ").unwrap().to_string();
    let mut heard = Vec::new();
    for _ in 0..2 {
        let mut c = BufReader::new(TcpStream::connect(format!("127.0.0.1:{port}")).unwrap());
        for _ in 0..2 {
            writeln!(c.get_mut(), "{{\"op\":\"ping\"}}").unwrap();
            let mut l = String::new();
            c.read_line(&mut l).unwrap();
            heard.push(told(&serde_json::from_str(&l).unwrap()));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(heard, [true, false, true, false]);
    fs::remove_dir_all(d).unwrap();
}

/// A box in a GLB file.
fn model(d: &Path) -> PathBuf {
    let glb = d.join("m.glb");
    let script = d.join("m.rz");
    fs::write(&script, "show box(1m, 1m, 1m)\n").unwrap();
    let made = reze().arg("make").arg(&script).arg("-o").arg(&glb).output().unwrap();
    assert!(made.status.success(), "{made:?}");
    glb
}

#[cfg(any(unix, all(windows, feature = "wal-windows-ntfs-process-kill")))]
#[test]
fn an_imported_model_named_only_by_the_dropped_change_is_kept() {
    let d = dir("blob");
    let wal = d.join("scene.wal");
    let glb = model(&d);
    let out = serve(&wal, &[json!({"op":"import_glb","path":glb,"prefix":"m_"})]);
    assert!(answers(&out)[0]["ok"] == true, "{out:?}");
    let blobs = d.join("scene.wal.blobs");
    let count = || fs::read_dir(&blobs).unwrap().count();
    assert_eq!(count(), 1);
    let mut bytes = fs::read(&wal).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&wal, &bytes).unwrap();
    for _ in 0..2 {
        assert!(serve(&wal, &[json!({"op":"ping"})]).status.success());
        assert_eq!(count(), 1, "the model went with the dropped change");
    }
    fs::remove_file(&kept(&wal)[0]).unwrap();
    assert!(serve(&wal, &[json!({"op":"ping"})]).status.success());
    assert_eq!(count(), 0, "nothing needs it any more");
    fs::remove_dir_all(d).unwrap();
}

/// Imports beside a log are off on Windows until its process-kill tests are accepted, see `wal_blob`.
#[cfg(not(any(unix, all(windows, feature = "wal-windows-ntfs-process-kill"))))]
#[test]
fn an_import_beside_a_log_is_refused_by_name_and_leaves_nothing() {
    let d = dir("refused");
    let wal = d.join("scene.wal");
    let glb = model(&d);
    assert!(serve(&wal, &[json!({"op":"create_material","id":"one"})]).status.success());
    let log = fs::read(&wal).unwrap();
    let names = || {
        let mut n: Vec<_> = fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name()).collect();
        n.sort();
        n
    };
    let files = names();
    let import = json!({"op":"import_glb","path":glb,"prefix":"m_"});
    let stats = json!({"op":"stats"});
    let state = |a: &Value| {
        assert!(a["ok"] == true && a["data"]["materials"].is_number(), "{a}");
        (a["rev"].clone(), ["nodes", "meshes", "materials"].map(|k| a["data"][k].clone()))
    };
    let out = serve(&wal, &[
        stats.clone(),
        import.clone(),
        stats.clone(),
        json!({"op":"batch","ops":[{"op":"create_material","id":"two"}, import]}),
        stats,
    ]);
    let said = answers(&out);
    for refused in [&said[1], &said[3]] {
        assert_eq!(refused["ok"], false, "{refused}");
        assert_eq!(refused["code"], "IO_ERROR", "{refused}");
        assert!(refused["message"].as_str().unwrap().contains("Windows process-kill unsupported"), "{refused}");
    }
    assert_eq!(state(&said[0]), state(&said[2]));
    assert_eq!(state(&said[0]), state(&said[4]));
    assert_eq!(fs::read(&wal).unwrap(), log, "the log changed");
    assert_eq!(names(), files, "something was left on the disk");

    // the same import works without a log
    let script = d.join("m.jsonl");
    fs::write(&script, format!("{}\n", json!({"op":"import_glb","path":glb,"prefix":"m_"}))).unwrap();
    let plain = reze().arg("run-script").arg(&script).output().unwrap();
    assert!(plain.status.success(), "{plain:?}");
    let logged = reze().arg("run-script").arg(&script).arg("--wal").arg(&wal).output().unwrap();
    assert!(!logged.status.success(), "{logged:?}");
    assert_eq!(fs::read(&wal).unwrap(), log, "the log changed");
    fs::remove_dir_all(d).unwrap();
}
