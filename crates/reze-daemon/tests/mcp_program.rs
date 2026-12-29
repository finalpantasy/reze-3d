//! `reze mcp` tools that run whole commands: vary, compare, ship and the closer look, over real pipes.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use reze_eyes::image::Img;
use serde_json::{json, Value};

struct Session {
    child: Child,
    to: Option<ChildStdin>,
    from: BufReader<ChildStdout>,
    dir: PathBuf,
}

struct Said {
    text: String,
    picture: Option<Vec<u8>>,
    failed: bool,
    data: Value,
}

fn decode(s: &str) -> Vec<u8> {
    let (mut out, mut bits, mut n) = (Vec::new(), 0u32, 0);
    for c in s.bytes().filter(|c| *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            _ => 63,
        };
        bits = bits << 6 | u32::from(v);
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    out
}

impl Session {
    fn new(name: &str) -> Session {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("mcp_{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_reze"))
            .arg("mcp")
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (to, from) = (child.stdin.take(), BufReader::new(child.stdout.take().unwrap()));
        Session { child, to, from, dir }
    }

    fn send(&mut self, id: u32, tool: &str, args: Value) {
        let m = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": tool, "arguments": args}});
        let to = self.to.as_mut().unwrap();
        writeln!(to, "{m}").unwrap();
        to.flush().unwrap();
    }

    fn answer(&mut self, id: u32) -> Said {
        let mut line = String::new();
        self.from.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert_eq!(v["id"], id);
        let c = &v["result"]["content"];
        Said {
            text: c[0]["text"].as_str().unwrap_or_else(|| panic!("{v}")).into(),
            picture: c[1]["data"].as_str().map(decode),
            failed: v["result"]["isError"].as_bool().unwrap(),
            data: v["result"]["structuredContent"].clone(),
        }
    }

    fn call(&mut self, tool: &str, args: Value) -> Said {
        self.send(7, tool, args);
        let s = self.answer(7);
        println!("--- {tool}\n{}", s.text);
        s
    }

    fn good(&mut self, tool: &str, args: Value) -> Said {
        let s = self.call(tool, args);
        assert!(!s.failed, "{tool}: {}", s.text);
        s
    }

    fn bad(&mut self, tool: &str, args: Value, says: &str) -> Said {
        let s = self.call(tool, args);
        assert!(s.failed && s.text.contains(says), "{tool} should say '{says}': {}", s.text);
        s
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // the input ends, so the server does
        self.to = None;
        let _ = self.child.wait();
    }
}

const POST: &str = "let h = 1m\nlet w = 30cm\nshow box(w, h, 20cm) |> move(0m, h/2, 0m) |> paint(\"#806040\")\n";

fn png(b: &Option<Vec<u8>>) -> bool {
    b.as_ref().is_some_and(|b| b.starts_with(b"\x89PNG"))
}

#[test]
fn inline_preview_matches_look_after_make_edit_and_undo() {
    let mut s = Session::new("inline_views");
    let script = include_str!("../../reze-script/examples/car_wheel.rz");
    let view = json!({"part":"wheel", "views":"right", "clip":"roll", "time":0.25});
    let first = s.good("make", json!({"script":script, "out":"wheel.glb", "preview":view}));
    let mut look = view.clone();
    look["size"] = json!(256);
    assert!(png(&first.picture) && first.text.contains("views, left to right then down: right"));
    assert_eq!(first.picture, s.good("look", look.clone()).picture);
    let mut pair = view.clone();
    pair["views"] = json!(["front","right"]);
    pair["size"] = json!(160);
    let edited = s.good("edit", json!({"name":"r","code":"35cm","preview":pair}));
    assert!(png(&edited.picture));
    assert_eq!(edited.picture, s.good("look", pair).picture);
    let back = s.good("edit", json!({"undo":1,"preview":view}));
    assert_eq!(back.picture, first.picture);

    // No preview argument still means two 360px tiles, or no image if requested.
    let full = s.good("make", json!({})).picture.unwrap();
    assert_eq!(&full[16..20], &720u32.to_be_bytes());
    assert_eq!(&full[20..24], &360u32.to_be_bytes());
    assert!(s.good("edit", json!({"name":"r","code":"36cm","picture":false})).picture.is_none());
}

#[test]
fn inline_preview_validates_before_edit_and_reports_missing_parts_afterward() {
    let mut s = Session::new("inline_invalid");
    let file = s.dir.join("post.glb");
    s.good("make", json!({"script":POST, "out":"post.glb", "picture":false}));
    let original = std::fs::read(&file).unwrap();
    for (preview, error) in [
        (json!({"out":"post.glb"}), "does not take"),
        (json!({"model":"another"}), "does not take"),
        (json!({"views":"sideways"}), "no view"),
        (json!({"views":"NaN:45"}), "finite"),
        (json!({"views":"iso,front,right,top,back,left,iso"}), "6 views"),
        (json!({"size":127}), "128"),
        (json!({"time":1}), "clip"),
        (json!({"clip":"spin","time":-1}), "nonnegative"),
    ] {
        s.bad("edit", json!({"name":"h", "code":"2m", "preview":preview}), error);
    }
    s.bad("edit", json!({"name":"h","code":"2m","picture":false,"preview":{}}), "picture:false");
    s.bad("edit", json!({"name":"h","code":"unknown_height","preview":{}}), "not kept");
    assert_eq!(std::fs::read(&file).unwrap(), original);
    let edit = s.good("edit", json!({"name":"h", "code":"2m", "preview":{"part":"gone"}}));
    assert!(edit.picture.is_none() && edit.text.contains("Preview unavailable") && edit.text.contains("gone"));
    assert_ne!(std::fs::read(&file).unwrap(), original);
    let back = s.good("edit", json!({"undo":1,"picture":false}));
    assert!(back.text.contains("went back 1"));
    assert_eq!(std::fs::read(&file).unwrap(), original);
}

#[test]
fn vary_shows_every_value_and_leaves_the_session_alone() {
    let mut s = Session::new("vary");
    s.bad("vary", json!({"set": {"h": ["1m"]}}), "nothing to vary");
    // `use` looks beside the script, so the variants must too
    std::fs::write(s.dir.join("lib.rz"), "fn cap(s) = box(s, 5cm, s)\n").unwrap();
    std::fs::write(s.dir.join("post.rz"), format!("use \"lib.rz\"\n{POST}show cap(w) |> move(0m, h + 2.5cm, 0m)\n")).unwrap();
    s.good("make", json!({"file": "post.rz", "set": {"w": "40cm"}}));

    // the next message is already waiting while the command runs; the command must not eat it
    s.send(1, "vary", json!({"set": {"h": ["1m", "2m", "3m"]}}));
    s.send(2, "measure", json!({}));
    let v = s.answer(1);
    let after = s.answer(2);
    println!("{}\n{}", v.text, after.text);
    assert!(!v.failed && png(&v.picture), "{}", v.text);
    for size in ["h=1m; 0.4 x 1.05 x", "h=2m; 0.4 x 2.05 x", "h=3m; 0.4 x 3.05 x"] {
        assert!(v.text.contains(size), "{size} is missing: {}", v.text);
    }
    assert!(!v.text.contains("w=40cm"), "only what varies is listed: {}", v.text);
    assert!(after.text.contains("1.05"), "the session still holds h = 1m: {}", after.text);
    let left: Vec<_> = std::fs::read_dir(&s.dir).unwrap().map(|f| f.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(!left.iter().any(|f| f.contains("reze-vary")), "{left:?}");

    // one scale for all: the 3 m post is drawn three times as high as the 1 m one
    s.good("vary", json!({"set": {"h": ["1m", "3m"]}, "out": "two", "view": "front"}));
    let sheet = reze_eyes::image::load(&s.dir.join("two/contact_sheet.png")).unwrap();
    let high = |from: usize, to: usize| {
        let brown = |p: &[u8; 4]| i32::from(p[0]) > i32::from(p[2]) + 25 && p[0] > p[1];
        (0..sheet.h).filter(|y| sheet.px[y * sheet.w + from..y * sheet.w + to].iter().filter(|p| brown(p)).count() > 3).count() as f32
    };
    let ratio = high(sheet.w / 2, sheet.w) / high(0, sheet.w / 2);
    assert!((2.7..3.2).contains(&ratio), "{ratio}");

    s.bad("vary", json!({"set": {"hieght": ["1m", "2m"]}}), "no `let hieght`");
    s.bad("vary", json!({"set": {"h": "2m"}}), "list of values");
    // one that can't be built costs its own place only
    s.good("vary", json!({"set": {"h": ["1m", "2m"]}, "out": "some"}));
    let v = s.good("vary", json!({"set": {"h": ["1m", "2kg"]}, "out": "some"}));
    assert!(png(&v.picture) && v.text.contains("h=1m; 0.4 x 1.05 x"), "{}", v.text);
    assert!(v.text.contains("A2: h=2kg; not built: ") && v.text.contains("kg"), "{}", v.text);
    assert!(s.dir.join("some/A1.glb").exists() && !s.dir.join("some/A2.glb").exists());
    s.bad("vary", json!({"set": {"h": ["1kg", "2kg"]}}), "variant A1");
    s.bad("vary", json!({}), "needs set");
    let many: Vec<String> = (1..=17).map(|n| format!("{n}m")).collect();
    s.bad("vary", json!({"set": {"h": many}}), "17 variants");
}

#[test]
fn vary_reports_a_failed_brief_even_when_geometry_is_clean() {
    let mut s = Session::new("vary_expect");
    let script = "# expect all: size x 1m\nlet w = 2m\nshow box(w, 20cm, 20cm) |> move(y: 10cm)\n";
    s.good("make", json!({"script":script, "set":{"w":"1m"}, "picture":false, "out":"width.glb"}));
    let v = s.good("vary", json!({"set":{"w":["1m", "2m"]}}));
    assert!(png(&v.picture));
    let (pass, fail) = v.text.split_once("A2: w=2m").unwrap_or_else(|| panic!("{}", v.text));
    assert!(pass.contains("A1: w=1m") && pass.contains("brief: 1/1 expect pass"), "{pass}");
    assert!(!fail.contains("check clean"), "{fail}");
    for part in ["geometry: 0 errors", "brief: 0/1 expect pass", "line 1: expect all: size x 1m", "measured 2 m", "allowed 1 mm"] {
        assert!(fail.contains(part), "{fail}");
    }
    assert!(s.dir.join("width-variants/A2.glb").is_file());
}

#[test]
fn vary_checks_and_measures_as_make_does() {
    let mut s = Session::new("vary_joint");
    // the pin sits in the post, which the script allows, and the arm hangs on a moved part
    let arm = "part arm at (15cm, h - 20cm, 0m) on body hinge x 0deg..90deg within 3cm = (cylinder(1cm, 6cm) |> rotate_z(-90deg) |> move(12cm, h - 20cm, 0m)) + (box(2cm, 50cm, 2cm) |> move(18cm, h, 0m)) |> paint(\"#b33c2c\")\n";
    let made = s.good("make", json!({"script": format!("{POST}{arm}"), "out": "post.glb"}));
    assert!(made.text.contains("crossing or loose: none") && made.text.contains("0.34 1.25 0.2 m"), "{}", made.text);
    let v = s.good("vary", json!({"set": {"h": ["1m", "2m"]}}));
    assert!(v.text.contains("h=1m; 0.34 x 1.25 x 0.2 m; ") && v.text.contains("h=2m; 0.34 x 2.25 x 0.2 m; "), "{}", v.text);
    assert_eq!(v.text.matches("check clean").count(), 2, "{}", v.text);
    assert_eq!(v.text.matches("brief: NOT CHECKED").count(), 2, "{}", v.text);
    assert!(s.dir.join("post-variants/contact_sheet.png").exists() && v.text.contains("contact_sheet.png"));

    // without that word it is a fault, and the answer says which
    s.good("make", json!({"script": format!("{POST}{arm}").replace(" within 3cm", ""), "out": "post.glb"}));
    let v = s.good("vary", json!({"set": {"h": ["1m"]}}));
    assert!(v.text.contains("arm and body") || v.text.contains("body and arm"), "{}", v.text);
}

/// A front drawing, 300 pixels a meter: a post 30 cm x 2 m with an arm to the right, 70 cm wide in all.
fn drawing(to: &std::path::Path) {
    let mut i = Img::new(600, 760, [255; 4]);
    for (x, y, w, h) in [(200, 80, 90, 600), (290, 242, 120, 36)] {
        for row in y..y + h {
            i.px[row * 600 + x..row * 600 + x + w].fill([128, 96, 64, 255]);
        }
    }
    i.save(to).unwrap();
}

#[test]
fn compare_compact_shares_history_without_sending_pictures() {
    let mut s = Session::new("compare_compact");
    drawing(&s.dir.join("ref.png"));
    let arm = r##"show box(40cm, 12cm, 12cm) |> move(35cm, 1.4m, 0m) |> paint("#806040")"##;
    let mut ask = json!({"picture": "ref.png", "view": "front", "size": "width 70cm", "compact": true});
    s.good("make", json!({"script": format!("{POST}{arm}\n"), "out": "post.glb", "picture": false}));
    let far = s.good("compare", ask.clone());
    assert!(far.picture.is_none());
    assert_eq!(far.data["trend"], "unsolved");
    assert_eq!(far.data["unchecked"], "all");
    assert!(far.data["smallest_seen_m"].is_null());

    s.good("make", json!({"set": {"h": "1.9m"}, "picture": false}));
    let near = s.good("compare", ask.clone());
    assert!(near.picture.is_none());
    assert_eq!(near.data, serde_json::from_str::<Value>(&near.text).unwrap());
    assert_eq!(near.data["trend"], "improved");
    assert!(near.data["smallest_seen_m"].as_f64().unwrap() > 0.0);
    assert_eq!(near.data["total_m"].as_array().unwrap().len(), 2);
    assert!(near.data["largest"][0]["sure"].is_string());
    assert!(!s.dir.join("post-compare").exists());

    // Changing only presentation still uses the previous compact model.
    s.good("make", json!({"set": {"h": "2.2m"}, "picture": false}));
    ask["compact"] = json!(false);
    let full = s.good("compare", ask.clone());
    assert!(full.text.contains("worse") && png(&full.picture) && full.data.is_null());
    ask["compact"] = json!(true);
    let same = s.good("compare", ask.clone());
    assert_eq!(same.data["trend"], "unchanged");

    ask["out"] = json!("requested");
    let first = s.good("compare", ask);
    assert_eq!(first.data["trend"], "baseline");
    assert!(first.picture.is_none());
    for file in ["report.json", "side.png", "compared.glb"] {
        assert!(s.dir.join("requested").join(file).is_file());
    }
}

#[test]
fn compare_names_the_wrong_size_and_what_got_better() {
    let mut s = Session::new("compare");
    s.bad("compare", json!({"picture": "ref.png"}), "nothing is built");
    drawing(&s.dir.join("ref.png"));
    let arm = "show box(40cm, 12cm, 12cm) |> move(35cm, 1.4m, 0m) |> paint(\"#806040\")\n";
    let ask = json!({"picture": "ref.png", "view": "front", "size": "width 70cm"});

    // half the height: no camera fits, so no numbers, but it shows what it took for the object
    s.good("make", json!({"script": format!("{POST}{arm}"), "out": "post.glb"}));
    let far = s.good("compare", ask.clone());
    assert!(far.text.contains("not solved") && png(&far.picture), "{}", far.text);
    assert!(!far.text.contains("--"), "{}", far.text);

    // A second question in the same output folder must not displace the first.
    let side = s.good("compare", json!({"picture": "ref.png", "view": "side"}));
    assert!(!side.text.contains("The change"), "{}", side.text);

    // the same question after a fix: both models through one camera, though the first had none
    s.good("make", json!({"set": {"h": "1.9m"}}));
    let near = s.good("compare", ask.clone());
    assert!(png(&near.picture) && near.picture != far.picture);
    assert!(near.text.contains("The change helped"), "{}", near.text);
    assert!(near.text.contains("side.png") && !near.text.contains("sampler"), "{}", near.text);
    assert!(near.text.contains("too low by up to 1"), "the post is 10 cm short: {}", near.text);
    s.good("make", json!({"set": {"h": "2.2m"}}));
    let worse = s.good("compare", ask.clone());
    assert!(worse.text.contains("worse"), "{}", worse.text);

    // another question is not measured against the last answer
    let other = s.good("compare", json!({"picture": "ref.png", "view": "front"}));
    assert!(!other.text.contains("The change"), "{}", other.text);

    // A command error must not lose the last good result for another question.
    s.bad("compare", json!({"picture":"ref.png", "view":"sideways"}), "sideways");
    s.good("make", json!({"set":{"h":"1.9m"}}));
    let improved = s.good("compare", ask.clone());
    assert!(improved.text.contains("The change helped"), "{}", improved.text);

    // a busy background: refused with the way out, then compared inside the given points
    let mut busy = reze_eyes::image::load(&s.dir.join("ref.png")).unwrap();
    for (i, p) in busy.px.iter_mut().enumerate().filter(|(_, p)| p[0] == 255) {
        let v = ((i * 2654435761) >> 7) as u8;
        *p = [v, v.wrapping_mul(7), v.wrapping_mul(13), 255];
    }
    busy.save(&s.dir.join("busy.png")).unwrap();
    s.good("make", json!({"set": {"h": "1.9m"}}));
    s.bad("compare", json!({"picture": "busy.png", "view": "front"}), "points around the object");
    let around = "200,80; 290,80; 290,242; 410,242; 410,278; 290,278; 290,680; 200,680";
    let v = s.good("compare", json!({"picture": "busy.png", "view": "front", "size": "width 70cm", "outline": around}));
    assert!(v.text.contains("too low by up to 1"), "{}", v.text);
    s.bad("compare", json!({"picture": "busy.png", "outline": "1,2; 3"}), "3 or more");
    s.bad("compare", json!({"picture": "busy.png", "outline": around, "mask": "ref.png"}), "not both");

    s.bad("compare", json!({"picture": "none.png"}), "none.png");
    s.bad("compare", json!({}), "needs 'picture'");
    s.bad("compare", json!({"picture": "ref.png", "view": "sideways"}), "sideways");
}

#[test]
fn measure_takes_real_sizes_from_a_picture() {
    let mut s = Session::new("measure_ref");
    drawing(&s.dir.join("ref.png"));
    // no model is needed
    let v = s.good("measure", json!({"picture": "ref.png", "known": "200,680 290,680 = 30cm", "points": "height: 200,80 200,680; arm: 290,260 410,260"}));
    assert!(v.text.contains("height: 2.000 m") && v.text.contains("arm: 0.400 m") && v.text.contains("600 x 760 pixels"), "{}", v.text);
    std::fs::write(s.dir.join("seen.png"), v.picture.unwrap()).unwrap();
    let seen = reze_eyes::image::load(&s.dir.join("seen.png")).unwrap();
    assert_eq!((seen.w, seen.h), (600, 760));
    // on the white left of the post nothing, at its edge the line that was asked for
    let at = |x: usize, y: usize| seen.px[y * seen.w + x];
    assert!(at(100, 300) == [255; 4] && at(200, 300) == [230, 40, 200, 255] && at(240, 680) == [255, 210, 0, 255], "{:?} {:?}", at(200, 300), at(240, 680));
    s.bad("measure", json!({"picture": "ref.png", "points": "a: 1,1 2,2"}), "needs known");
    let e = s.bad("measure", json!({"picture": "ref.png", "known": "1,1 2,2 = 7", "points": "a: 1,1 2,2"}), "unit");
    assert!(!e.text.contains("--"), "{}", e.text);
}

#[test]
fn ship_reports_the_current_scripts_brief_even_when_the_profile_passes() {
    let mut s = Session::new("ship_expect");
    let script = "# expect all: size x 1m\nlet w = 2m\nshow box(w, 20cm, 20cm) |> move(y: 10cm)\n";
    s.good("make", json!({"script":script, "picture":false, "out":"width.glb"}));
    let check = s.good("check", json!({}));
    let failed = s.good("ship", json!({"for":"engine-a"}));
    assert!(failed.text.contains("NOT READY") && failed.text.contains("brief: 0/1 expect pass"), "{}", failed.text);
    for reply in [check, failed] {
        assert!(reply.text.contains("line 1: expect all: size x 1m") && reply.text.contains("measured 2 m"), "{}", reply.text);
        assert!(!reply.text.contains("NOT CHECKED"), "{}", reply.text);
    }
    assert!(s.dir.join("width-game/width_lod0.glb").is_file());
    s.good("make", json!({"set":{"w":"1m"}, "picture":false}));
    let pass = s.good("ship", json!({"for":"engine-a"}));
    assert!(pass.text.contains("brief: 1/1 expect pass") && !pass.text.contains("NOT READY"), "{}", pass.text);
}

#[test]
fn ship_keeps_other_models_even_when_the_profile_chooses_the_names() {
    let mut s = Session::new("ship_protected");
    s.good("make", json!({"script":POST, "out":"game/wheel_lod0.glb", "picture":false}));
    s.good("make", json!({"model":"axle", "script":"show box(1m, 1m, 1m)", "out":"axle.glb", "picture":false}));
    let model = s.dir.join("game/wheel_lod0.glb");
    let original = std::fs::read(&model).unwrap();
    let ship = json!({"model":"axle", "for":"engine-a", "out":"game", "name":"wheel"});
    s.bad("ship", ship.clone(), "another output folder");
    assert_eq!(std::fs::read(&model).unwrap(), original);
    assert_eq!(std::fs::read_dir(s.dir.join("game")).unwrap().count(), 1);
    // It is the file that belongs to the unnamed model, not the entire folder.
    s.good("ship", json!({"model":"axle", "for":"engine-a", "out":"game"}));
    assert!(s.dir.join("game/axle_lod0.glb").is_file());
    // A missing export still has an owner until a deliberate rebuild.
    std::fs::remove_file(&model).unwrap();
    s.bad("ship", ship, "another output folder");
    assert!(!model.exists());
}

#[test]
fn ship_checks_every_file_before_replacing_the_first() {
    let mut s = Session::new("ship_protected_names");
    s.good("make", json!({"model":"brake", "script":POST, "out":"game/brake.glb", "picture":false}));
    s.good("make", json!({"script":"show box(1m, 1m, 1m)", "out":"wheel.glb", "picture":false}));
    let brake = s.dir.join("game/brake.glb");
    let original = std::fs::read(&brake).unwrap();
    let custom = include_str!("../../reze-ship/profiles/engine-a.toml").replace("{name}_col.glb", "brake.glb");
    std::fs::write(s.dir.join("custom.toml"), custom).unwrap();
    // The collision file is generated *after* the LODs. Reject the whole set.
    s.bad("ship", json!({"for":"custom.toml", "out":"game"}), "another output folder");
    assert_eq!(std::fs::read(&brake).unwrap(), original);
    assert!(!s.dir.join("game/wheel_lod0.glb").exists());
    assert!(!s.dir.join("game/wheel.ship.json").exists());
    // A hard link to a managed output under a different name is protected too.
    let alias = s.dir.join("game/wheel.glb");
    std::fs::hard_link(&brake, &alias).unwrap();
    s.bad("ship", json!({"for":"engine-b", "out":"game"}), "another output folder");
    assert_eq!(std::fs::read(&alias).unwrap(), original);
}

#[test]
fn ship_keeps_a_retained_models_followed_script_out_of_the_manifest() {
    let mut s = Session::new("ship_retained");
    // save may use any name. Switching outputs automatically retains this model.
    s.good("make", json!({"script":POST, "out":"post.glb", "save":"game/car.ship.json", "picture":false}));
    s.good("make", json!({"script":"show box(1m, 1m, 1m)", "out":"car.glb", "picture":false}));
    let manifest = s.dir.join("game/car.ship.json");
    s.bad("ship", json!({"for":"engine-a", "out":"game"}), "another output folder");
    assert_eq!(std::fs::read_to_string(&manifest).unwrap(), POST);
    assert!(!s.dir.join("game/car_lod0.glb").exists());
    assert!(!s.dir.join("game/car_col.glb").exists());
}

#[test]
fn ship_writes_files_and_the_closer_look_answers() {
    let mut s = Session::new("ship");
    s.good("make", json!({"script": POST, "out": "post.glb"}));
    // a file of an earlier model must not pass for one of this
    std::fs::create_dir_all(s.dir.join("post-game")).unwrap();
    let old = std::fs::File::create(s.dir.join("post-game/chair_lod0.glb")).unwrap();
    old.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600)).unwrap();
    let done = s.good("ship", json!({"for": "engine-a", "kind": "prop"}));
    assert!(done.text.contains("post.glb") && done.text.contains("parts: body"), "{}", done.text);
    let (now, before) = done.text.split_once("there from before").unwrap();
    assert!(now.contains("post_lod0.glb") && !now.contains("chair") && before.contains("chair_lod0.glb"), "{}", done.text);

    let seen = s.good("look", json!({"views": "front", "out": "front.png"}));
    assert_eq!(std::fs::read(s.dir.join("front.png")).ok(), seen.picture);
    // a packed copy to hand over, never over the model itself
    let small = s.good("make", json!({"small": "small.glb", "picture": false}));
    assert!(small.text.contains("small copy") && s.dir.join("small.glb").exists(), "{}", small.text);
    s.bad("make", json!({"small": "post.glb", "picture": false}), "another file");
    // A warm scene can still be previewed without recreating the missing export.
    std::fs::remove_file(s.dir.join("post.glb")).unwrap();
    let preview = s.good("look", json!({"views": "front"}));
    assert_eq!(preview.picture, seen.picture);
    assert!(preview.text.contains("Preview from memory"), "{}", preview.text);
    s.bad("ship", json!({"for": "engine-a"}), "missing");
    assert!(!s.dir.join("post.glb").exists());
    s.good("make", json!({"picture": false}));
    s.bad("ship", json!({"for": "no-such-engine"}), "no-such-engine");
    s.bad("ship", json!({}), "needs 'for'");

    // a floating plate is what a careful eye sees
    let two = "show box(1m, 10cm, 1m) |> paint(\"#806040\")\nshow box(20cm, 20cm, 20cm) |> move(0m, 1m, 0m) |> paint(\"#336699\")\n";
    s.good("make", json!({"script": two, "out": "two.glb"}));
    let plain = s.good("check", json!({}));
    let closer = s.good("check", json!({"closer": true}));
    assert!(!plain.text.contains("closer look") && plain.picture.is_none());
    assert!(closer.text.contains("floating") && png(&closer.picture), "{}", closer.text);

    // a script that no longer builds has no file to ship: never the old one
    s.bad("make", json!({"script": "show box(1m)", "out": "two.glb"}), "line 1");
    s.bad("ship", json!({"for": "engine-a"}), "line 1");
}

#[test]
fn a_drawing_gives_its_camera_before_there_is_a_model() {
    use glam::{Vec2, Vec3};
    use reze_eyes::raster::Cam;
    let mut s = Session::new("measure_axes");
    // a 60 x 40 x 100 cm box in plain lines, its bottom centered on 0,0,0
    let cam = Cam { mid: Vec2::new(400.0, 420.0), ..Cam::look(Vec3::ZERO, 38.0, 28.0, 420.0, 0.0, Vec2::ZERO) };
    let at = |x: f32, y: f32, z: f32| cam.project(Vec3::new(x * 0.3, y * 0.4, z * 0.5)).0;
    let px = |x: f32, y: f32, z: f32| format!("{:.0},{:.0}", at(x, y, z).x, at(x, y, z).y);
    let mut pic = Img::new(800, 700, [255; 4]);
    for (a, b) in [
        ([-1, 0, 1], [1, 0, 1]), ([1, 0, -1], [1, 0, 1]), ([1, 0, 1], [1, 1, 1]), ([-1, 0, 1], [-1, 1, 1]), ([1, 0, -1], [1, 1, -1]),
        ([-1, 1, 1], [1, 1, 1]), ([1, 1, -1], [1, 1, 1]), ([-1, 1, -1], [1, 1, -1]), ([-1, 1, -1], [-1, 1, 1]),
    ] {
        let p = |v: [i32; 3]| at(v[0] as f32, v[1] as f32, v[2] as f32);
        pic.line(p(a), p(b), 1.2, [20, 20, 20]);
    }
    pic.save(&s.dir.join("box.png")).unwrap();
    let corner = px(1.0, 0.0, 1.0);
    let axes = format!("x: {} {corner}; y: {corner} {}; z: {} {corner}", px(-1.0, 0.0, 1.0), px(1.0, 1.0, 1.0), px(1.0, 0.0, -1.0));
    let known = format!("{corner} {} = 40cm", px(1.0, 1.0, 1.0));
    let deep = format!("depth: {} {corner}", px(1.0, 0.0, -1.0));
    let mut ask = json!({"picture": "box.png", "axes": axes, "known": known, "points": deep, "origin": "400,420", "seen": "above", "out": "cam"});
    let v = s.good("measure", ask.clone());
    assert!(v.text.contains("trimetric, azimuth 38.") || v.text.contains("trimetric, azimuth 37."), "{}", v.text);
    let depth: f32 = v.text.split("depth: ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
    assert!((depth - 100.0).abs() < 2.0 || (depth - 1.0).abs() < 0.02, "{}", v.text);
    assert!(png(&v.picture) && !v.text.contains("--"), "{}", v.text);
    ask["seen"] = json!("below");
    s.bad("measure", ask, "from above, not from below");

    // the camera holds although the model is 10 cm too low, and compare finds just that
    s.good("make", json!({"script": "show box(60cm, 30cm, 100cm) |> move(0cm, 15cm, 0cm) |> paint(\"#808080\")\n", "out": "box.glb"}));
    let c = s.good("compare", json!({"picture": "box.png", "camera": "cam/report.json"}));
    assert!(c.text.contains("Camera: good") && c.text.contains("azimuth 3") && c.text.contains("(30 cm, should be 40 cm)"), "{}", c.text);
}

#[test]
fn make_protects_imports_before_publishing_any_output() {
    let mut s = Session::new("protect_imports");
    let input = s.dir.join("chair.glb");
    let cube = s.dir.join("cube.rz");
    std::fs::write(&cube, "show box(1m,1m,1m)").unwrap();
    assert!(Command::new(env!("CARGO_BIN_EXE_reze")).current_dir(&s.dir)
        .args(["make", "cube.rz", "-o", "chair.glb"]).status().unwrap().success());
    let original = std::fs::read(&input).unwrap();
    let source = "show import(\"chair.glb\")\nshow box(2m, 1m, 1m) |> move(0m, 3m, 0m)\n";
    std::fs::write(s.dir.join("chair.rz"), source).unwrap();

    // The first request in a fresh process uses the implicit chair.glb output.
    let why = s.bad("make", json!({"file":"chair.rz", "picture":false}), "input");
    assert!(why.text.contains("out") && why.text.contains("chair.glb"));
    assert!(std::fs::read(&input).unwrap() == original);
    let out = s.dir.join("safe.glb");
    let save = s.dir.join("safe.rz");
    std::fs::write(&out, b"previous model").unwrap();
    std::fs::write(&save, b"previous source").unwrap();
    s.bad("make", json!({"file":"chair.rz", "out":"safe.glb", "save":"safe.rz",
                       "small":"./chair.glb", "picture":false}), "small");
    assert_eq!(std::fs::read(&out).unwrap(), b"previous model");
    assert_eq!(std::fs::read(&save).unwrap(), b"previous source");
    s.bad("make", json!({"file":"chair.rz", "out":"safe.glb", "small":"chair.rz", "picture":false}), "small");
    assert_eq!(std::fs::read_to_string(s.dir.join("chair.rz")).unwrap(), source);
    s.bad("make", json!({"file":"chair.rz", "out":"safe.glb", "save":"chair.glb", "picture":false}), "save");
    assert_eq!(std::fs::read(&out).unwrap(), b"previous model");

    // A later revision must restore the previous model, followed script and warm cache.
    s.good("make", json!({"file":"chair.rz", "out":"safe.glb", "save":"safe.rz", "picture":false}));
    let built = std::fs::read(&out).unwrap();
    assert!(built != original);
    let kept = std::fs::read(&save).unwrap();
    s.bad("make", json!({"small":"chair.glb", "picture":false}), "small");
    let revised = source.replace("2m", "5m");
    std::fs::hard_link(&input, s.dir.join("hard.glb")).unwrap();
    s.bad("make", json!({"script":revised, "out":"hard.glb", "picture":false}), "input");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("chair.glb", s.dir.join("link.glb")).unwrap();
        s.bad("make", json!({"out":"link.glb", "picture":false}), "input");
    }
    let warm = s.good("make", json!({"picture":false}));
    assert!(warm.text.starts_with("unchanged"), "{}", warm.text);
    assert!(std::fs::read(&out).unwrap() == built);
    assert!(std::fs::read(&save).unwrap() == kept);
    assert!(std::fs::read(&input).unwrap() == original);
    assert!(std::fs::read(s.dir.join("hard.glb")).unwrap() == original);
    assert!(!std::fs::read_dir(&s.dir).unwrap().flatten().any(|e| e.path().extension().is_some_and(|x| x == "tmp")));
}

#[test]
fn a_later_make_cannot_write_a_model_over_the_followed_script() {
    let mut s = Session::new("protect_script");
    let source = "show box(1m,1m,1m)\n";
    std::fs::write(s.dir.join("chair.rz"), source).unwrap();
    s.good("make", json!({"file":"chair.rz", "picture":false}));
    s.bad("make", json!({"small":"chair.rz", "picture":false}), "small");
    s.bad("make", json!({"out":"./chair.rz", "picture":false}), "out");
    assert_eq!(std::fs::read_to_string(s.dir.join("chair.rz")).unwrap(), source);
    assert!(s.good("make", json!({"picture":false})).text.starts_with("unchanged"));

    s.good("make", json!({"script":source, "out":"seat.glb", "save":"seat.rz", "picture":false}));
    s.bad("make", json!({"small":"seat.rz", "picture":false}), "small");
    assert_eq!(std::fs::read_to_string(s.dir.join("seat.rz")).unwrap(), source);
}

#[test]
fn edit_cannot_turn_the_followed_model_into_an_import() {
    let mut s = Session::new("protect_edit");
    let source = "let seat = box(1m, 1m, 1m)\nshow seat\n";
    s.good("make", json!({"script":source, "out":"seat.glb", "save":"seat.rz", "picture":false}));
    let original = std::fs::read(s.dir.join("seat.glb")).unwrap();
    let why = s.bad("edit", json!({"name":"seat", "code":"import(\"seat.glb\")", "picture":false}), "input");
    assert!(why.text.contains("not kept"));
    assert!(std::fs::read(s.dir.join("seat.glb")).unwrap() == original);
    assert_eq!(std::fs::read_to_string(s.dir.join("seat.rz")).unwrap(), source);
    assert!(s.good("make", json!({"picture":false})).text.starts_with("unchanged"));
    s.good("edit", json!({"name":"seat", "code":"box(2m, 1m, 1m)", "picture":false}));
    assert!(std::fs::read(s.dir.join("seat.glb")).unwrap() != original);
}
