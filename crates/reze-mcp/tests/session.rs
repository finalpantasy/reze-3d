//! A client session as an AI would drive it, and the whole example library.

use std::path::PathBuf;

use reze_mcp::Server;
use serde_json::{json, Value};

fn ask(server: &mut Server, method: &str, params: Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
    let answer = server.handle_line(&line).expect("an answer");
    assert!(!answer.contains('\n'), "one message per line");
    serde_json::from_str(&answer).unwrap()
}

/// (text, picture bytes as base64, isError)
fn call(server: &mut Server, name: &str, args: Value) -> (String, Option<String>, bool) {
    let r = ask(server, "tools/call", json!({"name": name, "arguments": args}));
    let content = r["result"]["content"].as_array().unwrap_or_else(|| panic!("{r}"));
    let picture = content.get(1).map(|c| c["data"].as_str().unwrap().to_string());
    let failed = r["result"]["isError"].as_bool().unwrap();
    (content[0]["text"].as_str().unwrap().to_string(), picture, failed)
}

/// A private directory per test worker. Never take ownership of REZE_MCP_OUT.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let i = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("reze-mcp-test-{}-{i}", std::process::id()));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create test directory: {e}"),
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch() -> PathBuf {
    if let Some(out) = std::env::var_os("REZE_MCP_OUT") {
        let dir = PathBuf::from(out);
        std::fs::create_dir_all(&dir).unwrap();
        return dir;
    }
    thread_local! { static DIR: Scratch = Scratch::new(); }
    DIR.with(|d| d.0.clone())
}

#[test]
fn temporary_session_models_are_released_but_requested_outputs_stay() {
    let dir = std::thread::spawn(|| {
        let dir = scratch();
        assert_eq!(scratch(), dir);
        if std::env::var_os("REZE_MCP_OUT").is_none() {
            std::fs::write(dir.join("test.glb"), b"model").unwrap();
        }
        dir
    }).join().unwrap();
    if let Some(out) = std::env::var_os("REZE_MCP_OUT") {
        assert_eq!(dir, PathBuf::from(out));
        assert!(dir.is_dir());
    } else {
        assert!(!dir.exists(), "the worker left its models in {}", dir.display());
    }
}

#[test]
fn starts_both_ways() {
    let mut s = Server::default();
    let old = ask(&mut s, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}}));
    assert_eq!(old["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(s.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#), None);
    let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {}});
    let new = ask(&mut s, "server/discover", json!({"_meta": meta}));
    assert_eq!(new["result"]["supportedVersions"][0], "2026-07-28");
    assert_eq!(new["result"]["resultType"], "complete");
    let bad = ask(&mut s, "tools/list", json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "1900-01-01"}}));
    assert_eq!(bad["error"]["code"], -32022);
    let list = ask(&mut s, "tools/list", json!({"_meta": meta}));
    let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["make", "edit", "look", "measure", "check", "vary", "compare", "ship", "guide", "examples", "excerpt"]);
    assert_eq!(ask(&mut s, "tools/call", json!({"name": "nope"}))["error"]["code"], -32602);
    assert_eq!(ask(&mut s, "nope", json!({}))["error"]["code"], -32601);
    assert!(s.handle_line("{not json").unwrap().contains("-32700"));
    // bad input is an answer, never a crash
    for args in [json!({"file": "no/such/file.rz"}), json!({"script": "show box(1m,1m,1m)", "set": 3}), json!(null)] {
        assert!(call(&mut s, "make", args).2);
    }
    assert!(call(&mut s, "look", json!({})).2);
    let chars = list["result"]["tools"].to_string().len();
    let guide = call(&mut s, "guide", json!({})).0.len();
    println!("tool list: {chars} chars, about {} tokens; guide: {guide} chars, about {} tokens", chars / 4, guide / 4);
}

#[test]
fn copied_variant_can_replace_or_merge_active_settings() {
    fn build(server: &mut Server, tool: &str, mut args: Value, size: &str) {
        args["picture"] = json!(false);
        let (text, _, failed) = call(server, tool, args);
        assert!(!failed && text.contains(&format!("size x y z: {size} m")), "{text}");
    }

    let mut s = Server::default();
    let script = concat!(
        "let width = 1m\nlet height = 20cm\nlet seed = 1\nlet tone = \"sand\"\n",
        "let depth = if tone == \"navy\" then 30cm else 10cm\nshow box(width * seed, height, depth)"
    );
    let out = scratch().join("replace-set.glb");
    build(&mut s, "make", json!({"script":script,"out":out,"set":{"height":"60cm","seed":2}}), "2 0.6 0.1");

    // The sheet predates the height override. Its numeric and quoted text values are expressions.
    let mut picked = json!({"set":{"width":"25cm + 25cm","tone":"\"navy\"","seed":"3"}});
    build(&mut s, "make", picked.clone(), "1.5 0.6 0.3");
    let bad = json!({"replace_set":true,"set":{"width":"unknown_length"},"picture":false});
    assert!(call(&mut s, "make", bad).2);
    build(&mut s, "make", json!({}), "1.5 0.6 0.3");

    picked["replace_set"] = json!(true);
    build(&mut s, "make", picked, "1.5 0.2 0.3");
    build(&mut s, "edit", json!({"undo":1}), "1.5 0.6 0.3");
    build(&mut s, "make", json!({"replace_set":true}), "1 0.2 0.1");
}

const BROKEN: &str = r##"let width = 60cm
let tall = 40
let top = box(widht, 4cm, 40cm) |> move(0m, tall, 0m)
let leg = box(4cm, tall, 4cm |> move(25cm, 20cm, 15cm)
show top + leg |> paint("#806040")
part lid at (0m, 44cm, -20cm) on body = box(width, 2cm, 40cm) |> move(0m, 45cm, 0m) |> pant("#333")
"##;

#[test]
fn make_error_fix_look_measure() {
    let mut s = Server::default();
    let out = scratch().join("session.glb");
    let (text, picture, failed) = call(&mut s, "make", json!({"script": BROKEN, "out": out}));
    println!("--- broken make\n{text}");
    assert!(failed && picture.is_none());
    // every fault at once, each with its line and a tried correction
    for part in ["line 3:", "widht", "did you mean 'width'", "line 4:", "line 6:", "try: let top = box(width"] {
        assert!(text.contains(part), "missing {part}");
    }

    // fix statement by statement, as the answer suggests
    let (text, _, failed) = call(&mut s, "edit", json!({"name": "top", "code": "box(width, 4cm, 40cm) |> move(0m, 42cm, 0m)"}));
    assert!(failed, "{text}");
    call(&mut s, "edit", json!({"name": "tall", "code": "40cm"}));
    call(&mut s, "edit", json!({"name": "leg", "code": "box(4cm, tall, 4cm) |> move(25cm, 20cm, 15cm) |> mirror(\"x\") |> mirror(\"z\")"}));
    let (text, picture, failed) = call(&mut s, "edit", json!({"name": "lid", "code":
        "part lid at (0m, 46cm, -20cm) on body = box(width, 2cm, 40cm) |> move(0m, 46cm, 0m) |> paint(\"#333333\")"}));
    println!("--- fixed\n{text}");
    assert!(!failed, "{text}");
    assert!(text.contains("problems: none"), "{text}");
    assert!(picture.unwrap().starts_with("iVBOR"), "a PNG");

    let (again, _, _) = call(&mut s, "make", json!({}));
    assert!(again.starts_with("unchanged"), "{again}");

    // one edit rebuilds only the mesh it touches
    let (text, _, failed) = call(&mut s, "edit", json!({"name": "lid", "code":
        "part lid at (0m, 46cm, -20cm) on body = box(width, 2cm, 42cm) |> move(0m, 46cm, 0m) |> paint(\"#333333\")"}));
    assert!(!failed && text.contains("(1 shapes made, 1 reused)"), "{text}");
    // a breaking edit of a good script is not kept
    let (text, _, failed) = call(&mut s, "edit", json!({"name": "width", "code": "60"}));
    assert!(failed && text.contains("not kept"), "{text}");

    let (text, picture, failed) = call(&mut s, "look", json!({"views": "front,top", "part": "lid"}));
    assert!(!failed && picture.is_some(), "{text}");
    assert!(call(&mut s, "look", json!({"part": "lit"})).0.contains("did you mean 'lid'"));

    let (text, _, _) = call(&mut s, "measure", json!({"gap": ["body", "lid"]}));
    println!("--- gap\n{text}");
    // the top ends at y 44 cm, the lid starts at 45 cm
    assert!(text.contains("gap 0.01 m"), "{text}");
    let (text, _, _) = call(&mut s, "measure", json!({"part": "body"}));
    assert!(text.contains("size 0.6 0.44 0.4"), "{text}");
    let (text, _, _) = call(&mut s, "measure", json!({"at": [0, 0.42, 0]}));
    assert!(text.contains("body: inside, 0.02 m"), "{text}");
    let (text, _, failed) = call(&mut s, "check", json!({}));
    assert!(!failed && text.contains("problems: none"), "{text}");
}

#[test]
fn guide_and_examples_search() {
    let mut s = Server::default();
    assert!(call(&mut s, "guide", json!({"topic": "lathe"})).0.contains("lathe(sides"));
    assert!(call(&mut s, "guide", json!({"topic": "clips"})).0.contains("clip retract"));
    let found = call(&mut s, "examples", json!({"find": "wheels"})).0;
    assert!(found.contains(".rz") && found.contains("wheel"), "{found}");
    assert_eq!(call(&mut s, "examples", json!({})).0.lines().count(), 35);
}

#[test]
fn every_example_builds_clean() {
    let dir = scratch();
    let examples = concat!(env!("CARGO_MANIFEST_DIR"), "/../reze-script/examples");
    let mut files: Vec<PathBuf> = std::fs::read_dir(examples).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    assert_eq!(files.len(), 35);
    let mut s = Server::default();
    let mut bad = Vec::new();
    for f in &files {
        let name = f.file_stem().unwrap().to_string_lossy().into_owned();
        let args = json!({"script": std::fs::read_to_string(f).unwrap(), "out": dir.join(format!("{name}.glb")), "picture": false});
        let time = std::time::Instant::now();
        let (text, _, failed) = call(&mut s, "make", args);
        let cold = time.elapsed().as_secs_f64() * 1e3;
        let time = std::time::Instant::now();
        let again = call(&mut s, "make", json!({"picture": false})).0;
        let warm = time.elapsed().as_secs_f64() * 1e3;
        assert!(failed || again.starts_with("unchanged"));
        println!("{name}: cold {cold:.0} ms, warm {warm:.2} ms");
        // large models are only checked when asked
        let checked = call(&mut s, "check", json!({})).0;
        if failed || !checked.contains("problems: none") || !text.contains("warnings: none") {
            bad.push(format!("{name}: {text}\n{checked}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n\n"));
}

/// An AI reads this list in every conversation, before it has done anything. New help belongs in a
/// guide page, which is read only when needed. Make room here before raising the limit.
#[test]
fn the_tool_list_stays_short() {
    let list = ask(&mut Server::default(), "tools/list", json!({}))["result"]["tools"].clone();
    let sizes: Vec<_> = list.as_array().unwrap().iter().map(|t| (t["name"].to_string(), t.to_string().len())).collect();
    let all: usize = sizes.iter().map(|s| s.1).sum();
    assert!(sizes.len() <= 11 && all < 8500, "{all} characters in {} tools: {sizes:?}", sizes.len());
}

#[test]
fn guide_pages_and_a_short_front_page() {
    let mut s = Server::default();
    let mut guide = |topic: &str| call(&mut s, "guide", json!({"topic": topic})).0;
    let front = guide("");
    // about 1,000 tokens at four characters each
    assert!(front.len() < 4200, "{}", front.len());
    assert_eq!(guide("wear()"), "shape |> wear(amount?, \"#color\"?)");
    assert!(guide("wear").contains("wear(0.6)"));
    assert!(guide("quick paint").contains("coat(band, paint("));
    assert!(guide("quick parts").contains("wall_lamp"));
    assert!(guide("quick").len() < 1300);
    assert!(guide("torus").starts_with("torus(radius, tube_radius,"));
    for (topic, needle) in [
        ("modifiers", "bend_along("),
        ("looks", "Look twice"),
        ("organic", "limb("),
        ("creatures", "skeleton hound on body"),
        ("placing", "rest_on("),
        ("parts", "wall_lamp"),
        ("motion", "drive PART"),
        ("physics", "cloth("),
        ("scatter", "scatter(surface"),
        ("export", "pack-ktx2"),
        ("paint", "Any direction"),
        ("masks", "near(shape"),
    ] {
        assert!(guide(topic).contains(needle), "{topic}");
    }
    // other words lead to the right place, and a miss is short
    for (topic, needle) in [("tyre", "wheel"), ("stripes", "stripe("), ("gradient", "decal("), ("zstd", "etc1s"), ("small files", "etc1s"), ("lights", "spot_light("), ("dusk", "spot_light("), ("lamps on a wall at night", "light"), ("intersection", "common("), ("words", "torus"), ("donut", "torus("), ("wear", "wear("), ("skin", "skin("), ("panel", "opening("), ("clips", "clip "), ("layers", "dirt"), ("scans", "scan(")] {
        assert!(guide(topic).contains(needle), "{topic}");
    }
    let miss = guide("zebra");
    assert!(miss.contains("Topics: words") && miss.len() < 300, "{miss}");
}

#[test]
fn use_a_skeleton_and_a_clip() {
    let dir = scratch().join("use");
    std::fs::create_dir_all(&dir).unwrap();
    let post = |h: &str| std::fs::write(dir.join("post.rz"), format!("let tall = {h}\nshow cylinder(2cm, tall)\n")).unwrap();
    post("40cm");
    let main = dir.join("main.rz");
    let script = r##"use "post.rz" as post
let body = box(10cm, 10cm, 60cm) |> move(0m, 20cm, 30cm)
show body |> paint("#d9782d")
show post |> move(30cm, 0m, 0m)
skeleton eel on body {
  chain spine 5 = [0cm, 20cm, 58cm] [0cm, 20cm, 2cm]
}
clip swim 1s = swim(spine, swing: 6cm)
"##;
    std::fs::write(&main, script).unwrap();
    let mut s = Server::default();
    let out = dir.join("eel.glb");
    let (text, picture, failed) = call(&mut s, "make", json!({"file": main, "out": out}));
    assert!(!failed && picture.is_some(), "{text}");
    assert!(text.contains("clips: swim") && text.contains("problems: none"), "{text}");
    let tall = text.lines().find(|l| l.starts_with("size")).unwrap().to_string();
    assert!(tall.contains("0.4 "), "{tall}");

    let start = call(&mut s, "look", json!({"views": "top", "clip": "swim", "time": 0})).1.unwrap();
    let later = call(&mut s, "look", json!({"views": "top", "clip": "swim", "time": 0.25})).1.unwrap();
    assert_ne!(start, later, "the clip moves the body");
    assert!(call(&mut s, "look", json!({"clip": "swin"})).0.contains("have: swim"));

    // a changed used file is seen, though the script itself did not change
    post("80cm");
    let (text, _, failed) = call(&mut s, "make", json!({"file": main, "out": out, "picture": false}));
    assert!(!failed && !text.starts_with("unchanged"), "{text}");
    assert!(text.lines().any(|l| l.starts_with("size") && l.contains("0.8 ")), "{text}");

    // the new statements can be edited by their first word
    let (text, _, failed) = call(&mut s, "edit", json!({"name": "clip swim", "code": "clip swim 2s = swim(spine, swing: 3cm)", "picture": false}));
    assert!(!failed && text.contains("clips: swim"), "{text}");

    std::fs::write(dir.join("post.rz"), "show cylindr(2cm, 40cm)\n").unwrap();
    let (text, _, failed) = call(&mut s, "check", json!({}));
    assert!(failed && text.contains("in \"post.rz\"") && text.contains("cylinder"), "{text}");
}

#[test]
fn copies_share_a_mesh_and_still_measure_as_their_part() {
    let mut s = Server::default();
    let script = "let bolt = cylinder(2cm, 5cm, 48) |> bevel(2mm, 2)\nshow for i in 0..200: bolt |> move(i*6cm, 0m, 0m)\n";
    let (text, _, failed) = call(&mut s, "make", json!({"script": script, "out": scratch().join("copies.glb"), "picture": false}));
    assert!(!failed && text.contains("parts: body\n"), "{text}");
    let (text, _, failed) = call(&mut s, "look", json!({"part": "body"}));
    assert!(!failed, "{text}");
}

#[test]
fn a_jointed_script_is_checked_as_reze_make_checks_it() {
    let mut s = Server::default();
    let arm = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/motion/digger_arm.rz");
    let (text, _, failed) = call(&mut s, "make", json!({"file": arm, "out": scratch().join("arm.glb"), "picture": false}));
    println!("{text}");
    assert!(!failed && text.contains("clips: ") && text.contains("crossing or loose: none"), "{text}");
    let (text, _, failed) = call(&mut s, "check", json!({}));
    assert!(!failed && text.contains("crossing or loose: none"), "{text}");
    // a part hanging in the air is named
    let script = "show box(10cm, 10cm, 10cm) + (box(10cm, 10cm, 10cm) |> move(0m, 1m, 0m))\n";
    let (text, _, _) = call(&mut s, "make", json!({"script": script, "picture": false}));
    assert!(text.contains("warning loose"), "{text}");
}

#[test]
fn real_crossing_is_reported_on_make_and_check() {
    let mut s = Server::default();
    let script = "show box(1m, 1m, 1m)\npart slider at (0m, 0m, 0m) on body slide x -1m..1m = box(20cm, 20cm, 20cm) |> move(45cm, 0m, 0m)\n";
    let out = scratch().join("real-crossing.glb");
    let (made, _, failed) = call(&mut s, "make", json!({"script":script,"out":out,"picture":false}));
    assert!(!failed, "build itself should succeed: {made}");
    let bytes = std::fs::read(&out).expect("actual named output");
    let native = reze_check::check(&bytes, &Default::default()).expect("native independent checker");
    let crossing = native.findings.iter().find(|f| f.kind == "crossing" && !f.warning && f.depth_mm > 0.0)
        .unwrap_or_else(|| panic!("wrong regression fixture: {}", native.text()));
    let expected = crossing.text();
    println!("native crossing: {expected}\nMCP make: {made}");
    let (checked, _, failed) = call(&mut s, "check", json!({}));
    assert!(!failed, "check itself should succeed: {checked}");
    println!("MCP check: {checked}");
    assert!(made.contains(&expected) && checked.contains(&expected), "actual checker error vanished from MCP make/check: {expected}");
    assert!(!made.contains("crossing or loose: none") && !checked.contains("crossing or loose: none"));
    // and the lines that made the two pieces come after it
    assert!(made.contains("Made by line 1 and slider (line 2)"), "{made}");
}

#[test]
fn contact_report_distinguishes_clear_from_allowed_overlap() {
    for (name, x, allowed) in [("clear", "60cm", false), ("allowed", "45cm", true)] {
        let mut s = Server::default();
        let script = format!("show box(1m, 1m, 1m)\npart slider at (0m, 0m, 0m) on body slide x -1m..1m = box(20cm, 20cm, 20cm) |> move({x}, 0m, 0m)\n{}", if allowed { "touch body slider\n" } else { "" });
        let out = scratch().join(format!("contact-{name}.glb"));
        let (text, _, failed) = call(&mut s, "make", json!({"script":script,"out":out,"picture":false}));
        assert!(!failed, "{text}");
        let native = reze_check::check(&std::fs::read(&out).unwrap(), &Default::default()).unwrap();
        assert_eq!(native.errors(), 0, "{}", native.text());
        assert_eq!(!native.allowed.is_empty(), allowed, "{}", native.text());
        let (checked, _, failed) = call(&mut s, "check", json!({}));
        assert!(!failed, "{checked}");
        println!("Native {name}: {}\nMCP make: {text}\nMCP check: {checked}", native.text());
        if allowed {
            for contact in &native.allowed {
                assert!(text.contains(contact) && checked.contains(contact), "declared untested contact disappeared: {contact}");
            }
            assert!(text.contains("allowed contacts, not checked") && checked.contains("allowed contacts, not checked"));
        } else {
            assert!(!text.contains("allowed contacts, not checked") && !checked.contains("allowed contacts, not checked"));
        }
    }
}

#[test]
fn a_shape_cut_away_whole_is_left_out() {
    let mut s = Server::default();
    let gone = "part pin at (0m,1m,0m) = (box(10cm,10cm,10cm) - box(20cm,20cm,20cm)) |> texture(\"metal\",10cm,\"#aabbcc\") |> wear(0.5)";
    let out = scratch().join("gone.glb");
    let (text, _, failed) = call(&mut s, "make", json!({"script": format!("show box(1m,1m,1m)\n{gone}"), "out": out}));
    assert!(!failed && text.contains("nothing is left of pin"), "{text}");
    let (text, _, failed) = call(&mut s, "make", json!({"script": gone, "out": out}));
    assert!(failed && text.contains("nothing is left of the whole model"), "{text}");
}

#[test]
fn several_edits_undo_and_the_followed_file() {
    let mut s = Server::default();
    let file = scratch().join("live.rz");
    let script = "let w = 10cm\nlet h = 20cm\nshow box(w, h, w)\n";
    let (first, _, failed) = call(&mut s, "make", json!({"script": script, "save": file.to_string_lossy(), "picture": false}));
    assert!(!failed, "{first}");
    let both = json!([{"name": "w", "code": "30cm"}, {"name": "h", "code": "40cm"}]);
    let (text, _, failed) = call(&mut s, "edit", json!({"edits": both, "picture": false}));
    assert!(!failed && text.contains("0.3 0.4 0.3"), "{text}");
    assert!(std::fs::read_to_string(&file).unwrap().contains("40cm"), "the followed file has the edit");
    // one bad edit in a batch changes nothing
    let bad = json!([{"name": "w", "code": "50cm"}, {"name": "h", "code": "sqrt(0-1)*1cm"}]);
    let (text, _, failed) = call(&mut s, "edit", json!({"edits": bad, "picture": false}));
    assert!(failed && text.contains("not kept"), "{text}");
    let (text, _, failed) = call(&mut s, "edit", json!({"undo": 1, "picture": false}));
    assert!(!failed && text.contains("0.1 0.2 0.1"), "{text}");
    assert!(std::fs::read_to_string(&file).unwrap().contains("20cm"), "undo reaches the file");
    let (text, _, failed) = call(&mut s, "edit", json!({"undo": 1, "picture": false}));
    assert!(failed && text.contains("back 0 steps"), "{text}");
}

#[test]
fn guide_gives_each_built_in_part_its_own_help() {
    let mut s = Server::default();
    let mut guide = |topic: &str| call(&mut s, "guide", json!({"topic": topic})).0;
    for part in ["pillow_block", "stud_nut", "hex_bolt", "damper", "cable_run", "weld_bead", "disc_wheel", "fan_guard", "tyre"] {
        let help = guide(part);
        assert!(help.starts_with(&format!("{part}(")), "{part}: {help}");
        // the form a call accepts
        assert!(help.contains(": ") && !help.lines().next().unwrap().contains(" = "), "{part}: {help}");
    }
    assert!(guide("parts").contains("pillow_block(shaft: "));
}

#[test]
fn check_names_surfaces_that_flicker() {
    let mut s = Server::default();
    let script = |z: &str| format!("part wall = box(1m, 1m, 1m) |> paint(\"#aa2020\")\npart sign = box(40cm, 40cm, 40cm) |> paint(\"#2020aa\") |> move(0m, 10cm, {z})\n");
    let mut check = |z: &str| {
        let out = scratch().join("flicker.glb");
        let (text, _, failed) = call(&mut s, "make", json!({"script": script(z), "out": out, "picture": false}));
        assert!(!failed, "{text}");
        call(&mut s, "check", json!({})).0
    };
    // the front of the sign lies in the front of the wall
    let text = check("30cm");
    assert!(text.contains("flicker (1):") && text.contains("wall") && text.contains("sign"), "{text}");
    let text = check("30.2cm");
    assert!(text.contains("flicker: none"), "{text}");
}

#[test]
fn check_names_the_two_pieces_of_one_part_that_flicker() {
    let mut s = Server::default();
    let out = scratch().join("flicker_names.glb");
    // turned and moved after they were made, inside a part that stands elsewhere
    let script = "let plate = box(40cm, 20cm, 2cm)\n\
        let bosses = for x in [-1, 1]: cylinder(3cm, 2cm) |> rotate_x(90deg) |> move(x * 10cm, 5cm, -1cm) |> paint(\"#d8c020\")\n\
        let ribs = box(1cm, 15cm, 4cm)\n\
        part wing at (1m, 1m, 0m) = (plate + ribs |> paint(\"#606468\") |> wear(0.3)) + bosses |> rotate_y(30deg) |> move(1m, 1m, 0m)\n";
    let (text, _, failed) = call(&mut s, "make", json!({"script": script, "out": out, "picture": false}));
    assert!(!failed, "{text}");
    let text = call(&mut s, "check", json!({})).0;
    println!("{text}");
    assert!(text.contains("plate (line 1) and bosses (line 2)") && !text.contains("ribs"), "{text}");
}

#[test]
fn check_names_flickering_pieces_of_a_used_file() {
    let dir = scratch().join("two_files");
    std::fs::create_dir_all(&dir).unwrap();
    // a piece that the cut takes away whole must not cost the others their names
    std::fs::write(
        dir.join("front.rz"),
        "# the front\n\
         let grille = (box(40cm, 20cm, 2cm) + (box(1cm, 1cm, 1cm) |> move(9cm, 9cm, 0cm)) - (box(4cm, 4cm, 9cm) |> move(9cm, 9cm, 0cm))) |> paint(\"#606468\") |> wear(0.3)\n\
         let badge = cylinder(3cm, 2cm) |> rotate_x(90deg) |> move(0cm, 5cm, -1cm) |> paint(\"#d8c020\")\n\
         show grille + badge\n",
    )
    .unwrap();
    let main = dir.join("main.rz");
    std::fs::write(&main, "use \"front.rz\"\nlet plate = box(10cm, 10cm, 2cm) |> paint(\"#2040c0\") |> move(-15cm, 0cm, 0cm)\npart nose at (1m, 1m, 0m) = front + plate |> rotate_y(30deg) |> move(1m, 1m, 0m)\n").unwrap();
    let mut s = Server::default();
    let (text, _, failed) = call(&mut s, "make", json!({"file": main, "out": dir.join("two.glb"), "picture": false}));
    assert!(!failed, "{text}");
    let text = call(&mut s, "check", json!({})).0;
    assert!(text.contains("grille (front.rz line 2) and badge (front.rz line 3)"), "{text}");
    assert!(text.contains("grille (front.rz line 2) and plate (line 2)"), "{text}");
}

#[test]
fn helpers_side_by_side_keep_their_own_models() {
    let mut s = Server::default();
    let at = |n: &str| scratch().join(n).to_string_lossy().into_owned();
    let cup = "let h = 10cm\nlet wide = 4cm\nshow box(wide, h, wide)\n";
    let shelf = "let h = 1m\nshow box(2m, h, 30cm)\n";
    let quiet = |mut v: Value| { v["picture"] = json!(false); v };
    assert!(!call(&mut s, "make", quiet(json!({"model": "cup", "script": cup, "out": at("cup.glb")}))).2);
    assert!(!call(&mut s, "make", quiet(json!({"model": "shelf", "script": shelf}))).2);
    // both have an `h`: only the one named changes
    let (text, _, failed) = call(&mut s, "edit", quiet(json!({"model": "cup", "name": "h", "code": "12cm"})));
    assert!(!failed && text.contains("0.04 0.12 0.04") && text.contains("cup.glb"), "{text}");
    let (text, _, _) = call(&mut s, "measure", json!({"model": "shelf"}));
    assert!(text.contains("2 1 0.3"), "{text}");
    let (text, _, failed) = call(&mut s, "edit", quiet(json!({"model": "cup", "undo": 1})));
    assert!(!failed && text.contains("0.04 0.1 0.04"), "{text}");
    // a name nobody has, and a file that is another model's
    let (text, _, failed) = call(&mut s, "look", json!({"model": "cub"}));
    assert!(failed && text.contains("cup") && text.contains("shelf"), "{text}");
    let (text, _, failed) = call(&mut s, "make", quiet(json!({"model": "mug", "script": cup, "out": at("cup.glb")})));
    assert!(failed && text.contains("belongs to model 'cup'"), "{text}");
    // the one without a name is a model of its own
    assert!(call(&mut s, "edit", json!({"name": "h", "code": "1m"})).2);
}

#[test]
fn named_and_unnamed_models_protect_each_others_output() {
    let one = "show box(1m, 1m, 1m) |> move(y: 50cm)";
    let two = "show box(2m, 1m, 1m) |> move(y: 50cm)";
    for named_first in [false, true] {
        let mut s = Server::default();
        let dir = scratch().join(format!("owner-{named_first}"));
        std::fs::create_dir_all(dir.join("other")).unwrap();
        let path = dir.join("same.glb");
        let model = |named: bool| if named { json!({"model": "other"}) } else { json!({}) };
        let build = |named: bool, script: &str, out: PathBuf| {
            let mut args = model(named);
            args["script"] = json!(script);
            args["out"] = json!(out);
            args["picture"] = json!(false);
            args
        };
        let first = build(named_first, one, path.clone());
        let (text, _, failed) = call(&mut s, "make", first.clone());
        assert!(!failed, "{text}");
        let original = std::fs::read(&path).unwrap();
        let missing = dir.join(format!("missing-{}", std::process::id()));
        for target in [path.clone(), dir.join("other/../same.glb"), missing.join("../same.glb")] {
            let (text, _, failed) = call(&mut s, "make", build(!named_first, two, target));
            assert!(failed && text.contains("belongs to"), "{text}");
            assert_eq!(std::fs::read(&path).unwrap(), original);
        }
        assert!(!missing.exists(), "rejected paths must not create directories");
        // The owner can reuse the output. A peer can use the same basename elsewhere.
        let (text, _, failed) = call(&mut s, "make", first);
        assert!(!failed && text.starts_with("unchanged"), "{text}");
        let (text, _, failed) = call(&mut s, "make", build(!named_first, two, dir.join("other/same.glb")));
        assert!(!failed, "{text}");
        if named_first {
            // Four newer named models evict the owner's scene, but its file stays reserved.
            for i in 0..4 {
                let mut args = build(true, two, dir.join(format!("extra-{i}.glb")));
                args["model"] = json!(format!("extra-{i}"));
                let (text, _, failed) = call(&mut s, "make", args);
                assert!(!failed, "{text}");
            }
            let (text, _, failed) = call(&mut s, "make", build(false, two, path.clone()));
            assert!(failed && text.contains("belongs to"), "{text}");
            assert_eq!(std::fs::read(&path).unwrap(), original);
        }
        let (text, _, failed) = call(&mut s, "measure", model(named_first));
        assert!(!failed && text.contains("size 1 1 1"), "{text}");
        let glb = reze_eyes::scene::load(&path).unwrap();
        assert_eq!((glb.hi - glb.lo).to_array(), [1.0; 3]);
        let (text, _, failed) = call(&mut s, "make", build(named_first, two, path.clone()));
        assert!(!failed, "{text}");
        let glb = reze_eyes::scene::load(&path).unwrap();
        assert_eq!((glb.hi - glb.lo).to_array(), [2.0, 1.0, 1.0]);
    }
}

#[test]
fn undo_cannot_reclaim_an_output_from_another_model() {
    let mut s = Server::default();
    let dir = scratch().join("undo-owner");
    let old = dir.join("old.glb");
    let new = dir.join("new.glb");
    let one = "show box(1m,1m,1m)";
    let two = "show box(2m,1m,1m)";
    assert!(!call(&mut s, "make", json!({"model":"first", "script":one, "out":old, "picture":false})).2);
    assert!(!call(&mut s, "make", json!({"model":"first", "script":two, "out":new, "picture":false})).2);
    assert!(!call(&mut s, "make", json!({"script":two, "out":old, "picture":false})).2);
    let protected = std::fs::read(&old).unwrap();
    let undo = json!({"model":"first", "undo":1, "picture":false});
    let (text, _, failed) = call(&mut s, "edit", undo.clone());
    assert!(failed && text.contains("belongs to the unnamed model"), "{text}");
    assert_eq!(std::fs::read(&old).unwrap(), protected);
    assert!(call(&mut s, "measure", json!({"model":"first"})).0.contains("size 2 1 1"));
    // The blocked undo did not consume the history entry.
    assert!(!call(&mut s, "make", json!({"out":dir.join("moved.glb"), "picture":false})).2);
    let (text, _, failed) = call(&mut s, "edit", undo);
    assert!(!failed && text.contains("size x y z: 1 1 1"), "{text}");
}

#[test]
fn retained_model_cannot_rebuild_over_a_new_owner() {
    let mut s = Server::default();
    let dir = scratch().join("retained-owner");
    let old = dir.join("former.glb");
    let one = "show box(1m,1m,1m)";
    let two = "show box(2m,1m,1m)";
    assert!(!call(&mut s, "make", json!({"script":one, "out":old, "picture":false})).2);
    assert!(!call(&mut s, "make", json!({"script":two, "out":dir.join("current.glb"), "picture":false})).2);
    let owner = json!({"model":"peer", "script":two, "out":old, "picture":false});
    assert!(!call(&mut s, "make", owner.clone()).2);
    let protected = std::fs::read(&old).unwrap();
    for tool in ["measure", "check", "make"] {
        let (text, _, failed) = call(&mut s, tool, json!({"model":"former"}));
        assert!(failed && text.contains("belongs to model 'peer'"), "{text}");
        assert_eq!(std::fs::read(&old).unwrap(), protected);
    }
    // Choosing a free destination passes the ownership check. A later read
    // failure must not give the retained model ownership of its former file.
    let rescued = dir.join("rescued.glb");
    let bad = json!({"model":"former", "file":dir.join("missing.rz"), "out":rescued, "picture":false});
    let (text, _, failed) = call(&mut s, "make", bad);
    assert!(failed && text.contains("can't read"), "{text}");
    assert!(!call(&mut s, "excerpt", json!({"model":"former"})).2);
    let (text, _, failed) = call(&mut s, "make", owner);
    assert!(!failed && text.starts_with("unchanged"), "{text}");
    let (text, _, failed) = call(&mut s, "make", json!({"model":"former", "out":rescued, "picture":false}));
    assert!(!failed && text.contains("size x y z: 1 1 1"), "{text}");
    assert_eq!(std::fs::read(&old).unwrap(), protected);
    let (text, _, failed) = call(&mut s, "make", json!({"model":"peer", "out":rescued, "picture":false}));
    assert!(failed && text.contains("belongs to model 'former'"), "{text}");
}

#[test]
fn a_preview_never_overwrites_the_model_or_a_followed_script() {
    let mut s = Server::default();
    let dir = scratch().join("preview-output");
    let missing = dir.join("not-yet-created");
    let mut files = Vec::new();
    for model in ["first", "second", "peer"] {
        let out = dir.join(format!("{model}.glb"));
        let save = dir.join(format!("{model}.rz"));
        let args = json!({
            "model": if model == "peer" { "peer" } else { "" },
            "script":"show box(1m,1m,1m)", "out":out, "save":save, "picture":false
        });
        let (text, _, failed) = call(&mut s, "make", args);
        assert!(!failed, "{text}");
        files.extend([out, save]);
    }
    // The first model is retained, the second unnamed and the third named.
    for path in &files {
        let before = std::fs::read(path).unwrap();
        for model in ["", "peer"] {
            let alias = missing.join("..").join(path.file_name().unwrap());
            let (text, picture, failed) = call(&mut s, "look", json!({"model":model,"out":alias,"size":128}));
            assert!(failed && picture.is_none() && text.contains("another PNG file"), "{text}");
            assert!(!missing.exists());
            assert_eq!(std::fs::read(path).unwrap(), before);
        }
    }
    let png = dir.join("preview.png");
    let (text, picture, failed) = call(&mut s, "look", json!({"out":png,"size":128}));
    assert!(!failed && picture.is_some(), "{text}");
    assert!(std::fs::read(png).unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[test]
fn save_and_small_cannot_overwrite_a_model_or_each_other() {
    let mut s = Server::default();
    let dir = scratch().join("extra-outputs");
    let owner = dir.join("owner.glb");
    let mine = dir.join("mine.glb");
    let first = "show box(1m,1m,1m)";
    let second = "show box(2m,1m,1m)";
    assert!(!call(&mut s, "make", json!({"script":first, "out":owner, "picture":false})).2);
    let args = json!({"model":"mine", "script":first, "out":mine, "picture":false});
    assert!(!call(&mut s, "make", args.clone()).2);
    let protected = std::fs::read(&owner).unwrap();
    let original = std::fs::read(&mine).unwrap();
    let missing = dir.join(format!("missing-{}", std::process::id()));
    for field in ["save", "small"] {
        for (alias, reason) in [("../owner.glb", "belongs to the unnamed model"), ("../mine.glb", "another file")] {
            let mut update = json!({"model":"mine", "script":second, "out":mine, "picture":false});
            update[field] = json!(missing.join(alias));
            let (text, _, failed) = call(&mut s, "make", update);
            assert!(failed && text.contains(reason), "{field} {alias}: {text}");
            assert!(!missing.exists());
            assert_eq!(std::fs::read(&owner).unwrap(), protected);
            assert_eq!(std::fs::read(&mine).unwrap(), original);
        }
    }
    let both = json!({"model":"mine", "save":dir.join("extra.glb"), "small":missing.join("../extra.glb"), "picture":false});
    let (text, _, failed) = call(&mut s, "make", both);
    assert!(failed && text.contains("different files"), "{text}");
    assert!(!missing.exists());
    let (text, _, failed) = call(&mut s, "make", args);
    assert!(!failed && text.starts_with("unchanged"), "{text}");
}

#[test]
fn followed_script_is_protected_until_replaced_and_checked_again_on_undo() {
    let mut s = Server::default();
    let dir = scratch().join("followed-owner");
    let old = dir.join("stand.glb");
    // save accepts any filename, including one a peer might choose as its GLB.
    let live = dir.join("followed.glb");
    let first = "let w = 1m\nshow box(w,1m,1m)\n";
    let other = "show box(3m,1m,1m)";
    let peer = json!({"model":"peer", "script":other, "out":live, "picture":false});
    assert!(!call(&mut s, "make", json!({"script":first, "out":old, "save":live, "picture":false})).2);
    let (text, _, failed) = call(&mut s, "make", peer.clone());
    assert!(failed && text.contains("belongs to the unnamed model"), "{text}");
    let (text, _, failed) = call(&mut s, "make", json!({"out":live, "picture":false}));
    assert!(failed && text.contains("another file"), "{text}");
    assert_eq!(std::fs::read_to_string(&live).unwrap(), first);
    assert!(!call(&mut s, "edit", json!({"name":"w", "code":"2m", "picture":false})).2);

    // Replacing the current script retires its save path. The retained copy
    // still remembers that path, but cannot rewrite it once the peer owns it.
    assert!(!call(&mut s, "make", json!({"script":other, "out":dir.join("current.glb"), "picture":false})).2);
    assert!(!call(&mut s, "make", peer).2);
    let protected = std::fs::read(&live).unwrap();
    let original = std::fs::read(&old).unwrap();
    let undo = json!({"model":"stand", "undo":1, "picture":false});
    for (tool, args) in [
        ("make", json!({"model":"stand", "set":{"w":"3m"}, "picture":false})),
        ("edit", json!({"model":"stand", "name":"w", "code":"3m", "picture":false})),
        ("edit", undo.clone()),
        ("measure", json!({"model":"stand"})),
    ] {
        let (text, _, failed) = call(&mut s, tool, args);
        assert!(failed && text.contains("belongs to model 'peer'"), "{tool}: {text}");
        assert_eq!(std::fs::read(&live).unwrap(), protected);
        assert_eq!(std::fs::read(&old).unwrap(), original);
    }
    let moved = dir.join("stand.rz");
    assert!(!call(&mut s, "make", json!({"model":"stand", "save":moved, "picture":false})).2);
    assert!(!call(&mut s, "edit", undo).2);
    assert_eq!(std::fs::read_to_string(moved).unwrap(), first);
    assert_eq!(std::fs::read(&live).unwrap(), protected);
}

#[test]
fn a_model_that_was_replaced_is_still_there_by_its_file_name() {
    let mut s = Server::default();
    let at = |n: &str| scratch().join(n).to_string_lossy().into_owned();
    call(&mut s, "make", json!({"script": "let slot = 1cm\nshow box(slot, 1cm, 1cm)", "out": at("tape.glb"), "picture": false}));
    let (text, _, _) = call(&mut s, "make", json!({"script": "let arm = 2cm\nshow box(arm, 2cm, 2cm)", "out": at("lamp.glb"), "picture": false}));
    assert!(text.contains("kept as model 'tape'"), "{text}");
    // whoever does not know of the other is told which model is meant
    let (text, _, failed) = call(&mut s, "edit", json!({"name": "slot", "code": "3cm", "picture": false}));
    assert!(failed && text.contains("lamp.glb") && text.contains("pass model 'tape'"), "{text}");
    // looked at after its scene was let go
    let (text, _, failed) = call(&mut s, "measure", json!({"model": "tape"}));
    assert!(!failed && text.contains("0.01 0.01 0.01"), "{text}");
    let (text, _, failed) = call(&mut s, "edit", json!({"model": "tape", "name": "slot", "code": "3cm", "picture": false}));
    assert!(!failed && text.contains("0.03 0.01 0.01"), "{text}");
    // the same file again is no other model
    let (text, _, _) = call(&mut s, "make", json!({"script": "show box(5cm, 2cm, 2cm)", "out": at("lamp.glb"), "picture": false}));
    assert!(!text.contains("kept as"), "{text}");
}

#[test]
fn a_misspelled_argument_is_said() {
    let mut s = Server::default();
    let (text, _, failed) = call(&mut s, "make", json!({"script": "show box(1m, 1m, 1m)", "picure": false}));
    assert!(failed && text.contains("did you mean 'picture'"), "{text}");
}

#[test]
fn m24_reg_failed_set_and_broken_save_preserve_undo_live_file_and_pivoted_measure() {
    let mut s = Server::default();
    let dir = scratch().join("atomic_mcp");
    std::fs::create_dir_all(&dir).unwrap();
    let live = dir.join("followed.rz");
    let out = dir.join("followed.glb");
    let good = "let w = 20cm\nshow box(w, 10cm, 10cm)\n";
    let (first, _, failed) = call(&mut s, "make", json!({"script": good, "save": live, "out": out, "picture": false}));
    assert!(!failed, "{first}");
    assert_eq!(std::fs::read_to_string(&live).unwrap(), good);

    // 1. A failing `make` with `save` must NOT overwrite the existing good live.rz on disk before building.
    let (_, _, failed) = call(&mut s, "make", json!({"script": "show box(no_such_var, 1m, 1m)\n", "save": live, "out": out, "picture": false}));
    assert!(failed);
    assert_eq!(std::fs::read_to_string(&live).unwrap(), good, "failed make overwrote good save file");
    // Undo back to the working script
    let (_, _, failed) = call(&mut s, "edit", json!({"undo": 1, "picture": false}));
    assert!(!failed);

    // 2. A failing `make` that only mutates `set` parameters must be recoverable (not wedge settings + undo).
    let (_, _, failed) = call(&mut s, "make", json!({"set": {"w": "not_a_length"}, "picture": false}));
    assert!(failed);
    let (check_after, _, failed) = call(&mut s, "make", json!({"picture": false}));
    assert!(!failed, "failed set poisoned session settings: {check_after}");

    // 3. `measure` must honor `NodeDef.pivot` (`T * Tp * R * S * T(-p)`) instead of rotating around (0,0,0).
    let mut store = reze_scene::SceneStore::new();
    for cmd in [
        json!({"op": "create_mesh", "id": "bar_m", "recipe": {"op": "box", "w": 1.0, "h": 0.1, "d": 0.1}}),
        json!({"op": "create_node", "id": "body"}),
        // Bar mesh sits at x in [-0.5, 0.5]; move by +1.5 in x -> [1.0, 2.0], pivot at (0.5, 0, 0) in local mesh space
        //Wait: with translation=[1.0, 0.0, 0.0], pivot=[0.5, 0.0, 0.0], and +90 deg Z rotation:
        // local point x=0.5 (at pivot) maps to T(1,0,0) * (T(0.5,0,0) * Rz(90) * T(-0.5,0,0) * (0.5,0,0)) = (1.5, 0, 0)!
        // Whereas ignoring pivot maps (0.5, 0, 0) to T(1,0,0) * Rz(90) * (0.5,0,0) = (1.0, 0.5, 0) -- 0.71m off!
        json!({"op": "create_node", "id": "arm", "parent": "body", "mesh_id": "bar_m", "translation": [1.0, 0.0, 0.0], "rotation": [0.0, 0.0, std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_1_SQRT_2]}),
        json!({"op": "transform_node", "id": "arm", "mode": "set", "pivot": [0.5, 0.0, 0.0]}),
    ] {
        let line = cmd.to_string();
        let parsed = reze_protocol::parse_wire_request(&line).unwrap();
        assert!(store.apply_wire(parsed).ok);
    }
    let desc = reze_mcp::measure::measure(&store, &json!({"part": "arm"})).unwrap();
    assert!(desc.contains("from (1.45, -1, -0.05) to (1.55, 0, 0.05)"), "measure ignored node pivot: {desc}");
}

#[test]
fn an_evening_picture_needs_a_lamp() {
    let mut s = Server::default();
    call(&mut s, "make", json!({"script": "show box(1m, 1m, 1m)", "picture": false}));
    let (text, picture, failed) = call(&mut s, "look", json!({"light": "evening"}));
    assert!(failed && picture.is_none() && text.contains("no lamps") && text.contains("bulb("), "{text}");
    let (text, _, failed) = call(&mut s, "look", json!({"light": "moon"}));
    assert!(failed && text.contains("quick, real or evening"), "{text}");
}

/// Needs a graphics card with ray tracing.
#[test]
#[ignore]
fn a_lamp_is_seen_lit() {
    let mut s = Server::default();
    let script = "show (box(1m, 2cm, 1m) |> paint(\"#ffffff\", 0.9)) + (bulb(\"#ffd9a0\", 800) |> move(0m, 40cm, 0m))";
    call(&mut s, "make", json!({"script": script, "picture": false}));
    let look = |s: &mut Server, light: &str| call(s, "look", json!({"views": "top", "light": light, "size": 128}));
    let (text, picture, failed) = look(&mut s, "evening");
    assert!(!failed && text.contains("lamps lit: 1") && picture.is_some(), "{text}");
    assert_ne!(picture, look(&mut s, "real").1);
}

#[test]
fn make_takes_a_texture_size_and_a_new_folder() {
    let mut s = Server::default();
    let dir = scratch().join("not-there-yet");
    let _ = std::fs::remove_dir_all(&dir);
    let out = dir.join("deep/sized.glb");
    let script = "show box(30cm,30cm,10cm) |> paint(\"#a04030\", 0.4) |> wear(0.5)";
    let (text, _, failed) = call(&mut s, "make", json!({"script": script, "out": out, "picture": false}));
    assert!(!failed && out.is_file() && !text.contains("textures:"), "{text}");
    let draft = std::fs::metadata(&out).unwrap().len();
    // the script is kept, so only the size is asked for
    let (text, _, failed) = call(&mut s, "make", json!({"textures": "2k", "picture": false}));
    assert!(!failed && text.contains("textures: 2k"), "{text}");
    let (text, _, failed) = call(&mut s, "make", json!({"textures": "4k", "picture": false}));
    assert!(!failed && text.contains("textures: 4k"), "{text}");
    assert!(std::fs::metadata(&out).unwrap().len() > draft * 2, "{draft}");
    // a check does not build the draft again over it, an edit does
    assert!(!call(&mut s, "check", json!({})).2);
    assert!(std::fs::metadata(&out).unwrap().len() > draft * 2, "{draft}");
    let (text, _, failed) = call(&mut s, "edit", json!({"name": "show", "code": "box(31cm,30cm,10cm) |> paint(\"#a04030\", 0.4) |> wear(0.5)", "picture": false}));
    assert!(!failed && !text.contains("textures:"), "{text}");
    // a small box is a 512 draft already, so the smaller size shows on a big one
    let big = "show box(3m,3m,1m) |> paint(\"#a04030\", 0.4) |> wear(0.5)";
    assert!(!call(&mut s, "make", json!({"script": big, "out": out, "picture": false})).2);
    let draft = std::fs::metadata(&out).unwrap().len();
    let (text, _, failed) = call(&mut s, "make", json!({"textures": "512", "picture": false}));
    assert!(!failed && text.contains("textures: 512"), "{text}");
    assert!(std::fs::metadata(&out).unwrap().len() < draft, "{draft}");
    // Validate the new option without making the normal test run allocate a full 8K set.
    let (text, _, failed) = call(&mut s, "make", json!({
        "script": "show box(1m,1m,1m)", "out": out, "textures": "8k", "picture": false
    }));
    assert!(!failed && text.contains("textures: 8k"), "{text}");
    let (text, _, failed) = call(&mut s, "make", json!({"textures": "16k"}));
    assert!(failed && text.contains("4k or 8k"), "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Messages name meshes and materials (`body_glass`); those names work where a part's does.
#[test]
fn alternating_closeups_follow_a_successful_edit() {
    let mut s = Server::default();
    let out = scratch().join("alternate-look.glb");
    let script = "let w = 20cm\npart panel at (0m,0m,0m) = box(w, 40cm, 10cm)";
    let (text, _, failed) = call(&mut s, "make", json!({"script":script, "out":out, "picture":false}));
    assert!(!failed, "{text}");
    let see = |s: &mut Server, side: &str| {
        let (text, image, failed) = call(s, "look", json!({"part":"panel", "views":side, "size":128}));
        assert!(!failed, "{text}");
        (text, image.unwrap())
    };
    let front = see(&mut s, "front");
    let right = see(&mut s, "right");
    assert_ne!(front.1, right.1);
    assert_eq!(front, see(&mut s, "front"));
    assert_eq!(right, see(&mut s, "right"));
    let (text, _, failed) = call(&mut s, "edit", json!({"name":"w","code":"60cm","picture":false}));
    assert!(!failed, "{text}");
    assert_ne!(front.1, see(&mut s, "front").1);
}

#[test]
fn look_and_measure_take_the_names_messages_use() {
    let mut s = Server::default();
    let script = "show (box(30cm,30cm,10cm) |> paint(\"#a04030\")) + (box(10cm,10cm,2cm) |> glass(\"#aaccee\") |> move(0m, 0m, 20cm))\npart lid at (0m,40cm,0m) on body = box(20cm,2cm,20cm) |> paint(\"#333333\") |> move(0m,40cm,0m)";
    let (text, _, failed) = call(&mut s, "make", json!({"script": script, "out": scratch().join("names.glb"), "picture": false}));
    assert!(!failed, "{text}");
    let (text, _, failed) = call(&mut s, "measure", json!({"part": "body_glass"}));
    assert!(!failed && text.starts_with("body_glass: size 0.1 0.1 0.02"), "{text}");
    let (text, picture, failed) = call(&mut s, "look", json!({"part": "body_glass", "size": 128}));
    assert!(!failed && picture.is_some(), "{text}");
    let (text, _, failed) = call(&mut s, "measure", json!({"gap": ["body_glass", "lid"]}));
    assert!(!failed && text.contains("body_glass - lid"), "{text}");
    let (text, _, failed) = call(&mut s, "look", json!({"part": "body_glas"}));
    assert!(failed && text.contains("there is no part 'body_glas'"), "{text}");
}
