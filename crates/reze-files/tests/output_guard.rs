//! Checking whether a path aliases an input must not open a pipe for reading.
#![cfg(unix)]

use reze_files::{check, guard, used};
use std::{
    fs, io::ErrorKind, os::unix::fs::symlink, process::Command, sync::mpsc, thread, time::Duration,
};

#[test]
fn checking_a_pipe_does_not_wait_for_another_writer() {
    let dir = std::env::temp_dir().join(format!("reze-files-pipe-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let pipe = dir.join("output.stl");
    let alias = dir.join("also.stl");
    let file = dir.join("existing.glb");
    let source = dir.join("input.glb");
    assert!(Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap()
        .success());
    symlink(&pipe, &alias).unwrap();
    fs::write(&file, b"model").unwrap();
    fs::write(&source, b"input").unwrap();

    guard();
    used(&source);
    assert_eq!(fs::read(&source).unwrap(), b"input");
    let (tx, rx) = mpsc::channel();
    let target = pipe.clone();
    let worker = thread::spawn(move || {
        check(&target).unwrap();
        used(&target);
        check(&file).unwrap();
        assert_eq!(check(&alias).unwrap_err().kind(), ErrorKind::InvalidInput);
        tx.send(()).unwrap();
    });

    let ready = rx.recv_timeout(Duration::from_secs(3));
    // If a regression blocked the reader, release it before reporting failure.
    let _writer = matches!(ready, Err(mpsc::RecvTimeoutError::Timeout)).then(|| {
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(pipe)
            .unwrap()
    });
    worker.join().unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(ready.is_ok(), "checking a FIFO waited for a writer");
}

#[test]
fn a_write_only_link_still_identifies_an_input() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("reze-files-identity-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("input.bin");
    let output = dir.join("output.stl");
    fs::write(&source, b"model").unwrap();
    fs::hard_link(&source, &output).unwrap();
    guard();
    used(&source);
    fs::set_permissions(&source, fs::Permissions::from_mode(0o200)).unwrap();
    let result = check(&output);
    fs::remove_dir_all(dir).unwrap();
    assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidInput);
}
