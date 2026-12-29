//! A save that fails leaves the scene that was there.
#![cfg(windows)]

use reze_scene::SceneStore;
use std::os::windows::fs::OpenOptionsExt;

fn send(s: &mut SceneStore, raw: String) -> reze_protocol::Response {
    s.apply_wire(reze_protocol::parse_wire_request(&raw).unwrap())
}

#[test]
fn a_failed_save_keeps_the_old_scene() {
    let dir = std::env::temp_dir().join(format!("reze-save-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("scene.json");
    let name = file.display().to_string().replace('\\', "/");
    let save = || format!(r#"{{"op":"save_scene","path":"{name}"}}"#);

    let mut s = SceneStore::new();
    assert!(send(&mut s, r#"{"op":"create_node","id":"old"}"#.into()).ok);
    assert!(send(&mut s, save()).ok);
    let old = std::fs::read(&file).unwrap();
    assert!(send(&mut s, r#"{"op":"create_node","id":"new"}"#.into()).ok);

    // another program has the file: it may be opened and emptied, but every write to it fails
    let holder = std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(&file).unwrap();
    holder.lock().unwrap();
    let failed = send(&mut s, save());
    drop(holder);
    assert!(!failed.ok, "the save had to fail");
    assert_eq!(std::fs::read(&file).unwrap(), old, "the old scene is gone");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "a temporary file was left");
    let mut back = SceneStore::new();
    let r = send(&mut back, format!(r#"{{"op":"load_scene","path":"{name}"}}"#));
    assert!(r.ok, "{:?}", r.message);
    assert!(back.state.nodes.contains_key("old") && !back.state.nodes.contains_key("new"));

    // and the next save works
    assert!(send(&mut s, save()).ok);
    assert_ne!(std::fs::read(&file).unwrap(), old);
    std::fs::remove_file(&file).unwrap();
    std::fs::remove_dir(&dir).unwrap();
}
