//! Metadata alone cannot establish that a warm export still belongs to a build.
use reze_mcp::Server;
use serde_json::{json, Value};
use std::fs;
use std::time::{Duration, SystemTime};

fn call(s: &mut Server, tool: &str, mut args: Value, fails: bool) -> String {
    if args["model"].is_null() {
        args["model"] = json!("box");
    }
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}});
    let response: Value = serde_json::from_str(&s.handle_line(&request.to_string()).unwrap()).unwrap();
    let result = &response["result"];
    assert_eq!(result["isError"], fails, "{response}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("the engine failed"), "{text}");
    text.to_string()
}

// Decode the bytes directly. Loading a path records a global build input,
// so inspecting one fixture during another server's build can wrongly mark
// that server stale when this test removes its directory.
#[test]
fn changed_bytes_at_the_same_length_and_time_are_not_checked_drawn_or_shipped() {
    let dir = std::env::temp_dir().join(format!("reze-byte-{}", std::process::id()));
    let out = dir.join("model.glb");
    let save = dir.join("model.rz");
    let script = "show box(1m,1m,1m)\npart slider at (0m,0m,0m) on body slide x -1m..1m = box(20cm,20cm,20cm) |> move(1m,0m,0m)";
    let mut s = Server::default();
    call(&mut s, "make", json!({"script":script, "out":out, "save":save, "picture":false}), false);
    let old = SystemTime::now() - Duration::from_secs(3600);
    let put = |bytes: &[u8]| {
        fs::write(&out, bytes).unwrap();
        fs::OpenOptions::new().write(true).open(&out).unwrap().set_modified(old).unwrap();
    };
    let mut changed = fs::read(&out).unwrap();
    put(&changed);
    assert!(call(&mut s, "make", json!({"picture":false}), false).starts_with("unchanged"));
    let before = fs::metadata(&out).unwrap();
    let digest = reze_files::digest(&out).unwrap();
    changed[0] ^= 1;
    put(&changed);
    let after = fs::metadata(&out).unwrap();
    assert_eq!((before.len(), before.modified().unwrap()), (after.len(), after.modified().unwrap()));
    assert_ne!(reze_files::fresh_digest(&out).unwrap(), digest);
    // These calls must stop before reading cached findings, rendering or starting a subprocess.
    for (tool, args) in [
        ("ship", json!({"for":"engine-a"})),
        ("compare", json!({"picture":save})),
        ("look", json!({"size":128})),
        ("look", json!({"light":"real"})),
        ("check", json!({})),
    ] {
        let message = call(&mut s, tool, args, true);
        assert!(message.contains("changed outside Reze"), "{tool}: {message}");
        assert_eq!(fs::read(&out).unwrap(), changed);
    }
    let rebuilt = call(&mut s, "make", json!({"picture":false}), false);
    assert!(!rebuilt.starts_with("unchanged"), "{rebuilt}");
    assert_eq!(fs::read_to_string(&save).unwrap(), script);
    let model = reze_eyes::scene::from_bytes(&fs::read(&out).unwrap()).unwrap();
    assert!((model.hi.x - model.lo.x - 1.6).abs() < 1e-5);
    assert!(call(&mut s, "make", json!({"picture":false}), false).starts_with("unchanged"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn missing_or_truncated_plain_output_is_rebuilt() {
    let dir = std::env::temp_dir().join(format!("reze-short-{}", std::process::id()));
    let out = dir.join("model.glb");
    let mut s = Server::default();
    call(&mut s, "make", json!({"script":"show box(1m,1m,1m)", "out":out, "picture":false}), false);
    for missing in [false, true] {
        if missing {
            fs::remove_file(&out).unwrap();
        } else {
            fs::write(&out, b"glTF").unwrap();
        }
        let expected = if missing { "missing" } else { "changed outside Reze" };
        if missing {
            let text = call(&mut s, "look", json!({"part":"body","size":128}), false);
            assert!(text.contains("Preview from memory") && text.contains("model.glb") && text.contains("Call make"), "{text}");
            assert!(!out.exists());
        }
        let light = if missing { "real" } else { "quick" };
        for (tool, args) in [("look", json!({"light":light})), ("check", json!({})), ("ship", json!({"for":"engine-a"}))] {
            let error = call(&mut s, tool, args, true);
            assert!(error.contains(expected) && error.contains("model.glb") && error.contains("Call make"), "{tool}: {error}");
            assert_eq!(out.exists(), !missing);
        }
        let next = call(&mut s, "make", json!({"picture":false}), false);
        assert!(!next.starts_with("unchanged"), "{next}");
        assert!(reze_eyes::scene::from_bytes(&fs::read(&out).unwrap()).is_ok());
    }
    fs::remove_file(&out).unwrap();
    fs::create_dir(&out).unwrap();
    let error = call(&mut s, "make", json!({"picture":false}), true);
    assert!(error.contains("not a regular file"), "{error}");
    assert!(out.is_dir());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_cold_read_cannot_rebuild_over_an_external_replacement() {
    let dir = std::env::temp_dir().join(format!("reze-cooled-{}", std::process::id()));
    let mut s = Server::default();
    for name in ["box", "cup", "jar", "can", "lid"] {
        let out = dir.join(format!("{name}.glb"));
        call(&mut s, "make", json!({"model":name, "script":"show box(1m,1m,1m)", "out":out, "picture":false}), false);
    }
    let out = dir.join("box.glb");
    fs::write(&out, b"replacement").unwrap();
    let error = call(&mut s, "measure", json!({}), true);
    assert!(error.contains("changed outside Reze"), "{error}");
    assert_eq!(fs::read(&out).unwrap(), b"replacement");
    let next = call(&mut s, "make", json!({"picture":false}), false);
    assert!(!next.starts_with("unchanged"), "{next}");
    assert!(reze_eyes::scene::from_bytes(&fs::read(&out).unwrap()).is_ok());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_automatically_retained_model_keeps_its_export_identity() {
    let dir = std::env::temp_dir().join(format!("reze-retained-{}", std::process::id()));
    let mut s = Server::default();
    for name in ["first", "second"] {
        let out = dir.join(format!("{name}.glb"));
        call(&mut s, "make", json!({"model":"", "script":"show box(1m,1m,1m)", "out":out, "picture":false}), false);
    }
    let first = dir.join("first.glb");
    fs::write(&first, b"replacement").unwrap();
    let error = call(&mut s, "measure", json!({"model":"first"}), true);
    assert!(error.contains("changed outside Reze"), "{error}");
    assert_eq!(fs::read(&first).unwrap(), b"replacement");
    assert!(reze_eyes::scene::from_bytes(&fs::read(dir.join("second.glb")).unwrap()).is_ok());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_failed_destination_change_cannot_turn_a_read_into_a_write() {
    let dir = std::env::temp_dir().join(format!("reze-draft-output-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let block = dir.join("not-a-folder");
    fs::write(&block, b"file").unwrap();
    let (one, two) = (dir.join("one.glb"), dir.join("two.glb"));
    let current = "show box(2m,1m,1m)";
    // The same text exercises the cached check. Different text takes the
    // implicit rebuild path. Both are valid scripts with an unbuilt target.
    for pending in [current, "show box(3m,1m,1m)"] {
        let mut server = Server::default();
        for (script, out) in [("show box(1m,1m,1m)", &one), (current, &two)] {
            call(&mut server, "make", json!({"model":"", "script":script, "out":out, "picture":false}), false);
        }
        let error = call(&mut server, "make", json!({
            "model":"", "script":pending, "out":one, "small":block.join("packed.glb"), "picture":false
        }), true);
        assert!(error.contains("can't make the folder"), "{error}");
        fs::write(&one, b"replacement").unwrap();
        for (tool, args) in [
            ("check", json!({"model":""})),
            ("ship", json!({"model":"", "for":"engine-a"})),
        ] {
            let error = call(&mut server, tool, args, true);
            assert!(error.contains("one.glb") && error.contains("Call make"), "{error}");
            assert_eq!(fs::read(&one).unwrap(), b"replacement");
        }
        // Undo is an explicit request to restore the previous model.
        call(&mut server, "edit", json!({"model":"", "undo":1, "picture":false}), false);
        call(&mut server, "check", json!({"model":""}), false);
        assert_eq!(fs::read(&one).unwrap(), b"replacement");
    }
    fs::remove_dir_all(dir).unwrap();
}
