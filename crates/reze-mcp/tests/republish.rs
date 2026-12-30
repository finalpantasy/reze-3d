//! Publishing an unchanged model to another path can reuse a verified
//! export. A changed input or stale output must force a real rebuild.
use reze_mcp::Server;
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

struct Desk(PathBuf);

impl Desk {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("reze-republish-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Desk {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

fn call(server: &mut Server, name: &str, args: Value, error: bool) -> String {
    let message = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
    let raw = server.handle_line(&message.to_string()).unwrap();
    let answer: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(answer["result"]["isError"], error, "{raw}");
    answer["result"]["content"][0]["text"].as_str().unwrap().into()
}

const PANEL: &str = "let width = 30cm\npart panel = box(width,20cm,24mm)\n";

#[test]
fn republish_reuses_verified_bytes_and_keeps_the_requested_path_in_history() {
    let d = Desk::new("same");
    let mut server = Server::default();
    let first = d.0.join("first.glb");
    let other = d.0.join("other.glb");
    call(&mut server, "make", json!({"script":PANEL,"out":first,"picture":false}), false);
    call(&mut server, "make", json!({"set":{"width":"32cm"},"picture":false}), false);
    let bytes = fs::read(&first).unwrap();
    let published = call(&mut server, "make", json!({"out":other,"picture":false}), false);
    assert_eq!(fs::read(&other).unwrap(), bytes);
    assert!(published.starts_with("reused export") && published.contains("other.glb"), "{published}");
    assert!(!published.contains("first.glb") && published.contains("size x y z: 0.32 0.2 0.024 m"));
    let again = call(&mut server, "make", json!({"picture":false}), false);
    assert!(again.starts_with("unchanged") && again.contains("other.glb"), "{again}");
    let back = call(&mut server, "edit", json!({"undo":1,"picture":false}), false);
    assert!(back.contains("first.glb") && back.contains("0.32 0.2 0.024"), "{back}");
    assert_eq!(fs::read(&first).unwrap(), bytes);
    assert_eq!(fs::read(&other).unwrap(), bytes);
}

#[test]
fn republish_rebuilds_when_the_previous_file_changed_and_preserves_failed_destinations() {
    let d = Desk::new("failure");
    let mut server = Server::default();
    let first = d.0.join("first.glb");
    let blocked = d.0.join("folder.glb");
    let wrong = d.0.join("wrong.obj");
    let final_file = d.0.join("published.glb");
    call(&mut server, "make", json!({"script":PANEL,"out":first,"picture":false}), false);
    let bytes = fs::read(&first).unwrap();
    fs::create_dir(&blocked).unwrap();
    fs::write(&wrong, b"original").unwrap();
    for dest in [&blocked, &wrong] {
        call(&mut server, "make", json!({"out":dest,"picture":false}), true);
        assert!(blocked.is_dir());
        assert_eq!(fs::read(&wrong).unwrap(), b"original");
        assert_eq!(fs::read(&first).unwrap(), bytes);
        let text = call(&mut server, "make", json!({"picture":false}), false);
        assert!(text.contains("first.glb"), "{text}");
    }
    let mut other = bytes.clone();
    other[0] ^= 1;
    fs::write(&first, &other).unwrap();
    let text = call(&mut server, "make", json!({"out":final_file,"picture":false}), false);
    assert!(!text.starts_with("reused export"), "{text}");
    assert_eq!(fs::read(&first).unwrap(), other);
    assert_eq!(fs::read(&final_file).unwrap(), bytes);
}

#[test]
fn republish_cannot_overwrite_imports_or_use_stale_geometry() {
    let d = Desk::new("imports");
    let mut server = Server::default();
    let mut source = Server::default();
    let input = d.0.join("part.glb");
    let scene = d.0.join("scene.rz");
    let first = d.0.join("first.glb");
    let other = d.0.join("other.glb");
    call(&mut source, "make", json!({"script":PANEL,"out":input,"picture":false}), false);
    fs::write(&scene, "show import(\"part.glb\")\n").unwrap();
    call(&mut server, "make", json!({"file":scene,"out":first,"picture":false}), false);
    let before = fs::read(&input).unwrap();
    call(&mut server, "make", json!({"out":input,"picture":false}), true);
    assert_eq!(fs::read(&input).unwrap(), before);
    call(&mut source, "make", json!({"set":{"width":"42cm"},"picture":false}), false);
    let text = call(&mut server, "make", json!({"out":other,"picture":false}), false);
    assert!(text.contains("size x y z: 0.42 0.2 0.024 m"), "{text}");
    assert_ne!(fs::read(first).unwrap(), fs::read(other).unwrap());
}

#[test]
fn republish_never_takes_a_peer_or_a_followed_source() {
    let d = Desk::new("owners");
    let mut server = Server::default();
    let other = d.0.join("other.glb");
    let own = d.0.join("own.glb");
    let reserved = d.0.join("model.rz");
    call(&mut server, "make", json!({"model":"other","script":PANEL,"out":other,"save":reserved,"picture":false}), false);
    let source = fs::read(&reserved).unwrap();
    let bytes = fs::read(&other).unwrap();
    let script = "show cylinder(1m,2m,16)";
    call(&mut server, "make", json!({"model":"own","script":script,"out":own,"picture":false}), false);
    let original = fs::read(&own).unwrap();
    assert_ne!(original, bytes);
    for path in [other.clone(), d.0.join("unused/../other.glb"), reserved.clone()] {
        call(&mut server, "make", json!({"model":"own","out":path,"picture":false}), true);
        assert_eq!(fs::read(&reserved).unwrap(), source);
        assert_eq!(fs::read(&other).unwrap(), bytes);
        assert_eq!(fs::read(&own).unwrap(), original);
    }
    let copy = d.0.join("new/published.glb");
    let answer = call(&mut server, "make", json!({"model":"own","out":copy,"picture":false}), false);
    assert!(answer.starts_with("reused export"), "{answer}");
    assert_eq!(fs::read(copy).unwrap(), original);
    let ordinary = call(&mut server, "make", json!({"model":"other","out":d.0.join("followed.glb"),"picture":false}), false);
    assert!(!ordinary.starts_with("reused export"));
    assert_eq!(fs::read(reserved).unwrap(), source);
}

#[test]
fn republish_rechecks_included_scripts_and_prevents_import_aliases() {
    let d = Desk::new("sources");
    let mut server = Server::default();
    let script = d.0.join("main.rz");
    let part = d.0.join("piece.rz");
    let old = d.0.join("old.glb");
    let new = d.0.join("new.glb");
    fs::write(&script, "use \"piece.rz\"\nshow piece").unwrap();
    fs::write(&part, "show box(30cm,20cm,24mm)").unwrap();
    call(&mut server, "make", json!({"file":script,"out":old,"picture":false}), false);
    let original = fs::read(&old).unwrap();
    let alias = d.0.join("input.glb");
    fs::hard_link(&part, &alias).unwrap();
    call(&mut server, "make", json!({"out":alias,"picture":false}), true);
    assert_eq!(fs::read_to_string(&alias).unwrap(), "show box(30cm,20cm,24mm)");
    fs::remove_file(&part).unwrap();
    fs::write(&new, b"kept").unwrap();
    call(&mut server, "make", json!({"out":new,"picture":false}), true);
    assert_eq!(fs::read(&old).unwrap(), original);
    assert_eq!(fs::read(&new).unwrap(), b"kept");
    fs::write(&part, "show box(60cm,20cm,24mm)").unwrap();
    let rebuilt = call(&mut server, "make", json!({"out":new,"picture":false}), false);
    assert!(rebuilt.contains("size x y z: 0.6 0.2 0.024 m"), "{rebuilt}");
    assert_ne!(fs::read(new).unwrap(), original);
}
