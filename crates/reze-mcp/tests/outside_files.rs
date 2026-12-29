//! A file the script reads that changes or goes is never answered for with what it held before.

use std::fs;
use std::path::Path;
use std::time::SystemTime;

use reze_mcp::Server;
use serde_json::{json, Value};

/// (text, isError)
fn call(server: &mut Server, name: &str, args: Value) -> (String, bool) {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}).to_string();
    let r: Value = serde_json::from_str(&server.handle_line(&line).expect("an answer")).unwrap();
    let text = r["result"]["content"][0]["text"].as_str().unwrap().to_string();
    (text, r["result"]["isError"].as_bool().unwrap())
}

/// A closed box 1 m tall and deep; widths written with as many digits make files of one length.
fn obj(width: f32) -> String {
    let h = width / 2.0;
    let mut t = String::new();
    for (x, y, z) in [(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0), (0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 1, 1)] {
        t += &format!("v {:.3} {y}.000 {z}.000\n", if x == 0 { -h } else { h });
    }
    t + "f 1 4 3 2\nf 5 6 7 8\nf 1 2 6 5\nf 4 8 7 3\nf 2 3 7 6\nf 1 5 8 4\n"
}

/// Writes `text` over `path` and gives it the time `at`.
fn put(path: &Path, text: &str, at: SystemTime) {
    fs::write(path, text).unwrap();
    fs::File::options().write(true).open(path).unwrap().set_modified(at).unwrap();
}

fn size(text: &str) -> &str {
    text.lines().find(|l| l.starts_with("size")).unwrap_or(text)
}

#[test]
fn imported_files_are_read_as_they_are_now() {
    let d = std::env::temp_dir().join(format!("reze-outside-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    std::env::set_var("REZE_CACHE_DIR", d.join("cache"));
    let (model, script) = (d.join("m.obj"), d.join("s.rz"));
    // an old time, as of a file that has lain there a while
    let old = SystemTime::now() - std::time::Duration::from_secs(3600);
    put(&model, &obj(0.16), old);
    let text = |bolt: &str| format!("let part = import(\"m.obj\")\nshow part + (box({bolt}, 5cm, 5cm) |> move(0m, 2m, 0m))\n");
    fs::write(&script, text("5cm")).unwrap();
    let make = json!({"file": script, "picture": false});
    let mut s = Server::default();
    let (first, failed) = call(&mut s, "make", make.clone());
    assert!(!failed && size(&first).contains("0.16"), "{first}");
    assert!(call(&mut s, "make", json!({"picture": false})).0.starts_with("unchanged"));

    // 1: a newer file, no edit of the script
    put(&model, &obj(0.24), SystemTime::now() - std::time::Duration::from_secs(1800));
    let (newer, _) = call(&mut s, "make", json!({"picture": false}));
    assert!(!newer.starts_with("unchanged") && size(&newer).contains("0.24"), "{newer}");

    // 4: check after the file was replaced, without a make
    put(&model, &obj(1.44), SystemTime::now() - std::time::Duration::from_secs(900));
    let (checked, failed) = call(&mut s, "check", json!({}));
    assert!(!failed, "{checked}");
    let (after, _) = call(&mut s, "make", json!({"picture": false}));
    assert!(after.starts_with("unchanged") && size(&after).contains("1.44"), "check kept the old model: {after}");

    // 2: same length, same time, and an edit elsewhere; here and in a new session
    put(&model, &obj(0.16), old);
    call(&mut s, "make", make.clone());
    put(&model, &obj(0.24), old);
    fs::write(&script, text("6cm")).unwrap();
    let (edited, _) = call(&mut s, "make", make.clone());
    assert!(size(&edited).contains("0.24"), "{edited}");
    put(&model, &obj(0.32), old);
    let (quiet, _) = call(&mut s, "make", json!({"picture": false}));
    assert!(size(&quiet).contains("0.32"), "{quiet}");
    put(&model, &obj(0.48), old);
    let (other, _) = call(&mut Server::default(), "make", make.clone());
    assert!(size(&other).contains("0.48"), "{other}");

    // 3: the file is gone
    call(&mut s, "make", make);
    fs::remove_file(&model).unwrap();
    let (gone, failed) = call(&mut s, "make", json!({"picture": false}));
    assert!(failed && gone.contains("m.obj"), "{gone}");
    let (gone, failed) = call(&mut s, "check", json!({}));
    assert!(failed && gone.contains("m.obj"), "{gone}");
    // A failed compile must release its process-wide dependency log too.
    reze_files::used(&script);
    assert!(reze_files::take_log().is_empty());
    stale_check_keeps_the_texture_pack(&d);
    let _ = fs::remove_dir_all(d);
}

/// Exercise the disk cache in the same isolated process and folder as the other
/// file-change cases. Painting is done by the rebuild, never by source marking.
fn stale_check_keeps_the_texture_pack(dir: &Path) {
    let (model, script, out) = (dir.join("m.obj"), dir.join("paint.rz"), dir.join("paint.glb"));
    let mut server = Server::default();
    fs::write(&model, obj(0.24)).unwrap();
    fs::write(&script, r##"show import("m.obj") + (box(5cm,5cm,5cm) |> move(0m,2m,0m) |> paint("#a04030",0.4) |> wear(0.5))"##).unwrap();
    let (text, failed) = call(&mut server, "make", json!({"file":script, "out":out, "picture":false}));
    assert!(!failed, "{text}");
    let first = reze_files::fresh_digest(&out).unwrap();
    let pack = fs::read_dir(dir.join("cache")).unwrap().flatten().map(|f| f.path())
        .find(|p| p.extension().is_some_and(|e| e == "rezepack")).unwrap();
    let has_picture = || fs::read(&pack).unwrap().windows(8).any(|s| s == b"\x89PNG\r\n\x1a\n");
    assert!(has_picture());

    // A byte change invalidates the scene while leaving its geometry identical.
    // The next build can borrow this texture from its neighbor. A successful
    // borrow must also put the finished image in the new, local pack.
    fs::rename(&pack, pack.with_file_name("neighbor.rezepack")).unwrap();
    fs::write(&model, obj(0.24) + "# edited\n").unwrap();
    let (report, failed) = call(&mut server, "check", json!({}));
    assert!(!failed, "{report}");
    assert_eq!(reze_files::fresh_digest(&out).unwrap(), first);
    assert!(has_picture(), "stale check rebuilt without its cache");
}
