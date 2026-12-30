//! `reze ship --watch` for real: edits swap the outputs, a broken script keeps them.
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn lines(stream: impl std::io::Read + Send + 'static) -> Receiver<String> {
    let (send, receive) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            let _ = send.send(line);
        }
    });
    receive
}

fn wait_for(lines: &Receiver<String>, what: &str) {
    loop {
        let line = lines.recv_timeout(Duration::from_secs(120)).unwrap_or_else(|_| panic!("never saw '{what}'"));
        if line.contains(what) {
            return;
        }
    }
}

#[test]
fn edits_swap_the_files_and_a_broken_script_keeps_them() {
    let dir = std::env::temp_dir().join(format!("reze-watch-{}", std::process::id()));
    let out = dir.join("out");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("crate.rz");
    std::fs::write(&script, "show box(1m, 1m, 1m)\n").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["ship", script.to_str().unwrap(), "--for", "engine-a", "-o", out.to_str().unwrap(), "--watch"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let said = lines(child.stdout.take().unwrap());
    let failed = lines(child.stderr.take().unwrap());
    let child = Kill(child);
    let read = || (std::fs::read(out.join("crate_lod0.glb")).unwrap(), std::fs::read_to_string(out.join("crate.ship.json")).unwrap());

    wait_for(&said, "watching");
    let first = read();
    // A previous process with this PID may have left files beside the asset.
    let pid = child.0.id();
    let source = out.join(format!(".crate.{pid}.source.glb"));
    let artist = dir.join("another.rz");
    std::fs::write(&source, b"older source").unwrap();
    std::fs::write(&artist, b"artist script").unwrap();
    let mut links = vec![out.join(format!(".crate_lod0.glb.{pid}.tmp"))];
    links.extend((0..16).map(|i| out.join(format!(".reze-ship-{pid}-{i}.tmp"))));
    for path in &links {
        std::fs::hard_link(&artist, path).unwrap();
    }
    #[cfg(unix)]
    {
        let lod = out.join("crate_lod0.glb");
        std::fs::remove_file(&lod).unwrap();
        std::os::unix::fs::symlink(&artist, lod).unwrap();
    }

    std::fs::write(&script, "show box(2m, 1m, 1m)\n").unwrap();
    wait_for(&said, "watching");
    let second = read();
    assert_eq!(std::fs::read(&artist).unwrap(), b"artist script");
    assert_eq!(std::fs::read(&source).unwrap(), b"older source");
    for path in links {
        assert_eq!(std::fs::read(&path).unwrap(), b"artist script");
        std::fs::remove_file(path).unwrap();
    }
    assert!(first.0 != second.0 && first.1 != second.1, "first edit did not swap the files");

    std::fs::write(&script, "show box(\n").unwrap();
    wait_for(&failed, "crate.rz");
    wait_for(&said, "watching");
    assert!(read() == second, "a broken script changed the files");

    std::fs::write(&script, "show box(3m, 1m, 1m)\n").unwrap();
    wait_for(&said, "watching");
    assert!(read().0 != second.0, "second edit did not swap the files");
    let leftovers: Vec<_> = std::fs::read_dir(&out).unwrap().filter_map(Result::ok).filter(|f| f.file_name().to_string_lossy().ends_with(".tmp")).collect();
    assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
    drop(child);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_printed_profile_is_one_to_start_from() {
    let dir = std::env::temp_dir().join(format!("reze-profile-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.rz"), "show box(1m, 1m, 1m)\n").unwrap();
    let reze = |args: &str| Command::new(env!("CARGO_BIN_EXE_reze")).args(args.split(' ')).current_dir(&dir).output().unwrap();
    let shown = reze("ship --print-profile engine-a");
    assert!(shown.status.success() && String::from_utf8_lossy(&shown.stdout).contains("[kind.prop]"));
    assert!(reze("ship --print-profile engine-a -o mine.toml").status.success());
    assert_eq!(std::fs::read(dir.join("mine.toml")).unwrap(), shown.stdout);
    let made = reze("ship a.rz --for mine.toml -o out");
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stdout));
    assert!(!reze("ship --print-profile engine-a -o mine.toml").status.success(), "wrote over a profile");
    assert!(!reze("ship --print-profile no-such").status.success());
    std::fs::remove_dir_all(&dir).unwrap();
}
