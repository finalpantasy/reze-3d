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
fn saving_a_look_keeps_hard_linked_snapshots() {
    use std::fs;
    let mut s = Session::new("look_snapshot");
    s.good("make", json!({"script":POST,"out":"post.glb","picture":false}));
    let preview = s.dir.join("preview.png");
    let options = |view: &str| json!({"views":view,"size":192,"out":"preview.png"});
    let mut previous = s.good("look", options("front")).picture.unwrap();
    // First draw another angle, then revisit a view that may be cached.
    for (old, view) in [("first.png", "iso"), ("second.png", "front")] {
        let archive = s.dir.join(old);
        fs::hard_link(&preview, &archive).unwrap();
        let next = s.good("look", options(view)).picture.unwrap();
        assert!(next != previous);
        assert!(fs::read(&preview).unwrap() == next);
        assert!(fs::read(archive).unwrap() == previous, "saving a look changed {old}");
        previous = next;
    }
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
fn vary_never_truncates_or_removes_an_older_scratch_file() {
    let mut s = Session::new("vary_scratch");
    let pid = s.child.id();
    let save = s.dir.join(format!(".reze-vary-{pid}.rz"));
    let source = "let width = 1m\nshow box(width,20cm,10cm)";
    s.good("make", json!({"script":source, "out":"first.glb", "save":save, "picture":false}));
    let other = s.dir.join("artist.rz");
    std::fs::write(&other, b"a different script").unwrap();
    let stale = s.dir.join(format!(".reze-vary-{pid}-0.rz"));
    std::fs::hard_link(&other, &stale).unwrap();
    let kept = || {
        assert_eq!(std::fs::read_to_string(&save).unwrap(), source);
        assert_eq!(std::fs::read(&other).unwrap(), b"a different script");
        assert_eq!(std::fs::read(&stale).unwrap(), b"a different script");
    };
    s.bad("vary", json!({"set":{"width":["1m"]}, "view":"not_a_view", "out":"sheet"}), "no view");
    kept();
    s.good("vary", json!({"set":{"width":["1m"]}, "out":"sheet"}));
    kept();
    assert!(s.dir.join("sheet/A1.glb").is_file());
    assert_eq!(std::fs::read_dir(&s.dir).unwrap().flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(".reze-vary-")).count(), 2);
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
fn blocked_ship_and_vary_destinations_preserve_every_other_output() {
    let mut s = Session::new("blocked_delivery");
    let script = "let w = 1m\nshow box(w, 1m, 1m)";
    s.good("make", json!({"script":script, "out":"case.glb", "picture":false}));
    let ship = ["case_lod0.glb", "case_col.glb", "case.ship.json"];
    let vary = ["A1.glb", "A2.glb", "contact_sheet.png", "variants.json"];
    for (tool, blocked, files) in [
        ("ship", "case.ship.json", ship.as_slice()),
        ("vary", "variants.json", vary.as_slice()),
        ("vary", "contact_sheet.png", vary.as_slice()),
        ("vary", "A2.glb", vary.as_slice()),
    ] {
        let out = s.dir.join(format!("folder-{blocked}"));
        std::fs::create_dir_all(out.join(blocked)).unwrap();
        let prior = || files.iter().filter(|name| **name != blocked).map(|name| out.join(name));
        for path in prior() {
            std::fs::write(path, b"previous export").unwrap();
        }
        let args = if tool == "ship" {
            json!({"for":"engine-a", "out":out})
        } else {
            json!({"out":out, "set":{"w":["3m","4m"]}})
        };
        s.bad(tool, args, "directory");
        for path in prior() {
            assert!(std::fs::read(&path).unwrap() == b"previous export", "replaced {}", path.display());
        }
        assert!(out.join(blocked).is_dir());
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), files.len());
    }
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

#[cfg(unix)]
#[test]
fn linked_outputs_preserve_the_previous_comparison_and_variant_sheet() {
    let mut s = Session::new("linked_products");
    s.good("make", json!({"script":POST, "out":"post.glb", "picture":false}));
    drawing(&s.dir.join("reference.png"));
    let png = std::fs::read(s.dir.join("reference.png")).unwrap();
    let glb = std::fs::read(s.dir.join("post.glb")).unwrap();
    let comparison = ["object.png", "side.png", "compared.glb", "report.json"];
    let variants = ["A1.glb", "A2.glb", "contact_sheet.png", "variants.json"];
    for (tool, link, target) in [
        ("compare", "side.png", "object.png"),
        ("compare", "compared.glb", "object.png"),
        ("compare", "report.json", "archive/report.json"),
        ("vary", "A2.glb", "A1.glb"),
        ("vary", "variants.json", "A1.glb"),
        ("vary", "A2.glb", "archive/A2.glb"),
    ] {
        let out = s.dir.join(format!("folder-{link}-{}", target.contains('/')));
        std::fs::create_dir(&out).unwrap();
        let (files, args) = if tool == "compare" {
            (comparison, json!({"picture":"reference.png", "view":"front", "out":out}))
        } else {
            (variants, json!({"set":{"w":["30cm","50cm"]}, "out":out}))
        };
        let previous = |file: &str| -> &[u8] {
            if file.ends_with(".glb") { &glb } else if file.ends_with(".png") { &png } else { br#"{"prior":true}"# }
        };
        for file in files.into_iter().filter(|f| *f != link) {
            std::fs::write(out.join(file), previous(file)).unwrap();
        }
        std::os::unix::fs::symlink(target, out.join(link)).unwrap();
        s.bad(tool, args, "another output folder");
        assert_eq!(std::fs::read_link(out.join(link)).unwrap(), std::path::Path::new(target));
        for file in files.into_iter().filter(|f| *f != link) {
            assert!(std::fs::read(out.join(file)).unwrap() == previous(file), "changed {file} through {link}");
        }
        assert_eq!(std::fs::read_dir(out).unwrap().count(), files.len());
    }
}

#[cfg(unix)]
#[test]
fn a_failed_variant_write_preserves_the_previous_sheet_and_every_cell() {
    use std::fs;
    let mut s = Session::new("vary_stage");
    s.good("make", json!({"script":POST,"out":"post.glb","picture":false}));
    let files = ["A1.glb", "A2.glb", "contact_sheet.png", "variants.json"];
    for target in ["A2.glb", "contact_sheet.png", "variants.json"] {
        let out = s.dir.join(format!("sheet-{target}"));
        s.good("vary", json!({"set":{"w":["20cm","30cm"]}, "out":out}));
        // The previous file fits a 255-byte name limit. Its staged sibling
        // does not, so writing fails even when all paths passed preflight.
        let archive = out.join("x".repeat(250));
        fs::rename(out.join(target), &archive).unwrap();
        std::os::unix::fs::symlink(&archive, out.join(target)).unwrap();
        let read = || files.map(|f| fs::read(out.join(f)).unwrap());
        let previous = read();
        // A failed build in the first cell would normally remove A1.glb.
        let width = if target == "variants.json" { "unknown_width" } else { "40cm" };
        s.bad("vary", json!({"set":{"w":[width,"50cm"]}, "out":out}), target);
        assert_eq!(fs::read_link(out.join(target)).unwrap(), archive);
        assert!(read() == previous, "changed an earlier file while writing {target}");
        assert_eq!(fs::read_dir(out).unwrap().count(), files.len() + 1);
    }
}

#[cfg(unix)]
#[test]
fn a_failed_comparison_write_preserves_the_last_model_and_diagnostics() {
    use std::fs;
    let mut s = Session::new("compare_stage");
    drawing(&s.dir.join("ref.png"));
    s.good("make", json!({"script":POST,"out":"post.glb","picture":false}));
    let files = ["object.png", "side.png", "overlay.png", "difference.png", "report.txt", "report.json", "compared.glb"];
    for target in ["report.json", "compared.glb"] {
        let out = s.dir.join(format!("comparison-{target}"));
        fs::create_dir(&out).unwrap();
        for file in files {
            fs::write(out.join(file), format!("previous {file}")).unwrap();
        }
        // The target is valid, but its staged sibling exceeds the 255-byte
        // component limit. No previous image or report should change.
        let archive = out.join("x".repeat(250));
        fs::rename(out.join(target), &archive).unwrap();
        std::os::unix::fs::symlink(&archive, out.join(target)).unwrap();
        s.bad("compare", json!({"picture":"ref.png","view":"front","compact":true,"out":out}), target);
        assert_eq!(fs::read_link(out.join(target)).unwrap(), archive);
        for file in files {
            assert!(fs::read(out.join(file)).unwrap() == format!("previous {file}").as_bytes(), "changed {file} before {target}");
        }
        assert_eq!(fs::read_dir(out).unwrap().count(), files.len() + 1);
    }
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

// A pipe yields its GLB just once. A second load of the same revision
// would get EOF, even though both comparison columns have a valid source.
#[cfg(target_os = "linux")]
#[test]
fn comparing_one_revision_reads_it_once() {
    let mut s = Session::new("compare_once");
    drawing(&s.dir.join("ref.png"));
    let arm = r##"show box(40cm, 12cm, 12cm) |> move(35cm, 1.4m, 0m) |> paint("#806040")"##;
    s.good("make", json!({"script":format!("{POST}{arm}\n"),"set":{"h":"1.9m"},"out":"post.glb","picture":false}));
    let mut child = Command::new(env!("CARGO_BIN_EXE_reze")).current_dir(&s.dir)
        .args(["compare", "/dev/stdin", "--before", "/dev/stdin", "--ref", "ref.png", "--view", "front", "--size", "width 70cm", "--compact"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(&std::fs::read(s.dir.join("post.glb")).unwrap()).unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    let data: Value = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(data["trend"], "unchanged");
    for key in ["total_m", "outline_error_percent"] {
        let pair = data[key].as_array().unwrap();
        assert_eq!(pair.len(), 2);
        assert_eq!(pair[0], pair[1]);
    }
}

#[test]
fn comparison_outline_cannot_replace_its_reference_picture_or_camera() {
    let mut s = Session::new("compare_outline_input");
    s.good("make", json!({"script":POST,"out":"post.glb","picture":false}));
    let folder = s.dir.join("post-compare");
    std::fs::create_dir_all(&folder).unwrap();
    let source = folder.join("mask.png");
    drawing(&source);
    let before = std::fs::read(&source).unwrap();
    let mut ask = json!({"picture":source, "view":"front", "outline":"200,80;290,80;290,680;200,680", "compact":true});
    s.bad("compare", ask.clone(), "mask.png");
    assert_eq!(std::fs::read(&source).unwrap(), before);
    let alias = s.dir.join("drawing.png");
    std::fs::hard_link(&source, &alias).unwrap();
    ask["picture"] = json!(alias);
    s.bad("compare", ask.clone(), "mask.png");
    assert_eq!(std::fs::read(&source).unwrap(), before);
    drawing(&s.dir.join("ref.png"));
    ask["picture"] = json!("ref.png");
    ask["camera"] = json!(source);
    ask["compact"] = json!(false);
    s.bad("compare", ask, "mask.png");
    assert_eq!(std::fs::read(&source).unwrap(), before);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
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
fn comparison_outputs_cannot_replace_the_reference_or_its_calibration() {
    let mut s = Session::new("compare_inputs");
    s.good("make", json!({"script":POST, "out":"post.glb", "picture":false}));
    let out = s.dir.join("post-compare");
    std::fs::create_dir_all(&out).unwrap();
    let last = out.join("compared.glb");
    drawing(&last);
    let before = std::fs::read(&last).unwrap();
    let ask = json!({"picture":last, "view":"front", "compact":true, "out":out});
    s.bad("compare", ask.clone(), "compared.glb");
    assert_eq!(std::fs::read(&last).unwrap(), before);
    let alias = s.dir.join("reference.png");
    std::fs::hard_link(&last, &alias).unwrap();
    drawing(&s.dir.join("ref.png"));
    for field in ["picture", "mask", "camera"] {
        let mut input = ask.clone();
        input["picture"] = json!("ref.png");
        input[field] = json!(alias);
        s.bad("compare", input, "compared.glb");
        assert_eq!(std::fs::read(&last).unwrap(), before);
    }
    // A compact call without out never publishes compared.glb.
    s.good("compare", json!({"picture":last, "view":"front", "compact":true}));
    assert_eq!(std::fs::read(&last).unwrap(), before);
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1);
}

#[test]
fn reusing_a_diagnostic_as_reference_leaves_the_folder_untouched() {
    let mut s = Session::new("compare_reuse");
    let arm = r##"show box(40cm, 12cm, 12cm) |> move(35cm, 1.4m, 0m) |> paint("#806040")"##;
    s.good("make", json!({"script":format!("{POST}{arm}"), "set":{"h":"1.9m"}, "out":"post.glb", "picture":false}));
    let out = s.dir.join("inspection");
    std::fs::create_dir_all(&out).unwrap();
    let side = out.join("side.png");
    drawing(&side);
    let before = std::fs::read(&side).unwrap();
    s.bad("compare", json!({"picture":side, "view":"front", "size":"width 70cm", "out":out}), "side.png");
    assert_eq!(std::fs::read(&side).unwrap(), before);
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1);
}

#[test]
fn a_blocked_comparison_output_preserves_the_previous_diagnostics() {
    let mut s = Session::new("compare_blocked");
    s.good("make", json!({"script":POST, "out":"post.glb", "picture":false}));
    drawing(&s.dir.join("reference.png"));
    for name in ["compared.glb", "report.txt", "report.json"] {
        let out = s.dir.join(format!("folder-{name}"));
        std::fs::create_dir_all(out.join(name)).unwrap();
        let prior = out.join("object.png");
        drawing(&prior);
        let original = std::fs::read(&prior).unwrap();
        let ask = json!({"picture":"reference.png", "view":"front", "compact":true, "out":out});
        s.bad("compare", ask, name);
        assert!(std::fs::read(&prior).unwrap() == original, "replaced object.png with {name} blocked");
        assert_eq!(std::fs::read_dir(out).unwrap().count(), 2);
    }
}

#[test]
fn compact_comparison_does_not_reserve_files_it_will_not_write() {
    let mut s = Session::new("compare_compact_owned");
    drawing(&s.dir.join("ref.png"));
    let kept = s.dir.join("post-compare/compared.glb");
    s.good("make", json!({"model":"keep", "script":POST, "out":kept, "picture":false}));
    let before = std::fs::read(&kept).unwrap();
    s.good("make", json!({"script":POST, "out":"post.glb", "picture":false}));
    let mut ask = json!({"picture":"ref.png", "view":"front", "size":"width 70cm", "compact":true});
    let answer = s.good("compare", ask.clone());
    assert!(answer.picture.is_none() && answer.data.is_object(), "{}", answer.text);
    assert_eq!(std::fs::read_dir(s.dir.join("post-compare")).unwrap().count(), 1);
    // An outline still creates an input mask, including in compact mode.
    let mask = s.dir.join("post-compare/mask.png");
    std::fs::hard_link(&kept, &mask).unwrap();
    ask["outline"] = json!("200,80;290,80;290,680;200,680");
    s.bad("compare", ask.clone(), "another output folder");
    assert_eq!(std::fs::read(&mask).unwrap(), before);
    ask["outline"] = Value::Null;
    ask["out"] = json!("post-compare");
    s.bad("compare", ask, "another output folder");
    assert_eq!(std::fs::read(&kept).unwrap(), before);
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
    let outlined = json!({"picture": "busy.png", "view": "front", "size": "width 70cm", "outline": around});
    let v = s.good("compare", outlined.clone());
    assert!(v.text.contains("too low by up to 1"), "{}", v.text);
    let out = s.dir.join("post-compare");
    let mask = out.join("mask.png");
    let original = std::fs::read(&mask).unwrap();
    let count = std::fs::read_dir(&out).unwrap().count();
    for (field, value) in [("camera", "gone.json"), ("view", "sideways"), ("lens", "wrong")] {
        let mut retry = outlined.clone();
        retry["outline"] = json!("200,80; 290,80; 290,680; 200,680");
        retry[field] = json!(value);
        s.bad("compare", retry, value);
        assert!(std::fs::read(&mask).unwrap() == original, "changed the old mask for {field}");
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), count);
    }
    s.good("make", json!({"set":{"h":"2.2m"}, "picture":false}));
    let retry = s.good("compare", outlined);
    assert!(retry.text.contains("The change"), "{}", retry.text);
    s.bad("compare", json!({"picture": "busy.png", "outline": "1,2; 3"}), "3 or more");
    s.bad("compare", json!({"picture": "busy.png", "outline": around, "mask": "ref.png"}), "not both");

    s.bad("compare", json!({"picture": "none.png"}), "none.png");
    s.bad("compare", json!({}), "needs 'picture'");
    s.bad("compare", json!({"picture": "ref.png", "view": "sideways"}), "sideways");
}

#[test]
fn measuring_a_picture_protects_scripts_even_before_a_model_is_selected() {
    let mut s = Session::new("measure_protected");
    drawing(&s.dir.join("ref.png"));
    let report = s.dir.join("cam/report.json");
    s.good("make", json!({"model":"kept", "script":POST, "save":report, "out":"kept.glb", "picture":false}));
    let mut ask = json!({"picture":"ref.png", "view":"front", "known":"200,680 290,680 = 30cm", "out":"cam"});
    s.bad("measure", ask.clone(), "another output folder");
    assert!(!s.dir.join("cam/overlay.png").exists());
    assert_eq!(std::fs::read_to_string(&report).unwrap(), POST);
    // An unknown model name is allowed for a reference drawing. It must
    // protect the same files, including paths temporarily missing from disk.
    std::fs::remove_file(&report).unwrap();
    ask["model"] = json!("not built yet");
    s.bad("measure", ask.clone(), "another output folder");
    assert!(!report.exists() && !s.dir.join("cam/overlay.png").exists());
    ask["out"] = json!("safe");
    s.good("measure", ask);
    assert!(s.dir.join("safe/report.json").is_file());
    let kept = s.dir.join("kept.glb");
    let before = std::fs::read(&kept).unwrap();
    std::fs::create_dir_all(s.dir.join("linked")).unwrap();
    std::fs::hard_link(&kept, s.dir.join("linked/overlay.png")).unwrap();
    s.bad("measure", json!({"picture":"ref.png","model":"kept","view":"front","known":"200,680 290,680 = 30cm","out":"linked"}), "another output folder");
    assert_eq!(std::fs::read(s.dir.join("linked/overlay.png")).unwrap(), before);
    // Measuring in the picture plane writes no evidence files.
    s.good("measure", json!({"picture":"ref.png","known":"200,680 290,680 = 30cm","points":"height: 200,80 200,680","out":"cam"}));
}

#[test]
fn blocked_inspection_reports_leave_previous_images_and_text_unchanged() {
    let mut s = Session::new("blocked_reports");
    drawing(&s.dir.join("ref.png"));
    s.good("make", json!({"script":POST, "out":"post.glb", "picture":false}));
    let camera = json!({"picture":"ref.png", "view":"front", "known":"290,80 290,680 = 190cm", "out":"cam"});
    for (tool, args, folder, old, report) in [
        ("measure", camera, "cam", "overlay.png", "report.json"),
        ("check", json!({"closer":true}), "post-look", "look.txt", "look.json"),
    ] {
        let out = s.dir.join(folder);
        std::fs::create_dir_all(out.join(report)).unwrap();
        std::fs::write(out.join(old), b"previous inspection").unwrap();
        s.bad(tool, args.clone(), "directory");
        assert!(std::fs::read(out.join(old)).unwrap() == b"previous inspection");
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 2);
        #[cfg(unix)]
        {
            std::fs::remove_dir(out.join(report)).unwrap();
            std::os::unix::fs::symlink(old, out.join(report)).unwrap();
            s.bad(tool, args, "another output folder");
            assert!(std::fs::read(out.join(old)).unwrap() == b"previous inspection");
            assert_eq!(std::fs::read_link(out.join(report)).unwrap(), std::path::Path::new(old));
        }
    }
}

#[test]
fn closer_check_protects_the_report_and_generated_pictures() {
    let mut s = Session::new("closer_protected");
    let report = s.dir.join("post-look/look.json");
    s.good("make", json!({"model":"keep", "script":POST, "save":report, "out":"kept.glb", "picture":false}));
    s.good("make", json!({"script":POST, "out":"post.glb", "picture":false}));
    s.good("check", json!({}));
    s.bad("check", json!({"closer":true}), "followed script");
    assert_eq!(std::fs::read_to_string(&report).unwrap(), POST);
    assert_eq!(std::fs::read_dir(s.dir.join("post-look")).unwrap().count(), 1);

    let image = s.dir.join("two-look/01-floating.png");
    let two = "show box(1m, 10cm, 1m) |> paint(\"#806040\")\nshow box(20cm, 20cm, 20cm) |> move(0m, 1m, 0m) |> paint(\"#336699\")\n";
    s.good("make", json!({"model":"two", "script":two, "out":"two.glb", "save":image, "picture":false}));
    s.bad("check", json!({"model":"two","closer":true,"offset":0}), "followed script");
    assert_eq!(std::fs::read_to_string(&image).unwrap(), two);
    assert_eq!(std::fs::read_dir(s.dir.join("two-look")).unwrap().count(), 1);
}

#[test]
fn a_failed_camera_report_keeps_the_previous_overlay() {
    use std::fs;
    let mut s = Session::new("camera_stage");
    drawing(&s.dir.join("ref.png"));
    let dir = s.dir.join("camera");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("overlay.png"), b"previous overlay").unwrap();
    // A drawing stored under both names is detected when staging the report.
    let source = s.dir.join("ref.png");
    let original = fs::read(&source).unwrap();
    fs::hard_link(&source, dir.join("report.json")).unwrap();
    let args = json!({"picture":"ref.png", "view":"front", "known":"290,80 290,680 = 190cm", "out":dir});
    s.bad("measure", args, "report.json");
    assert!(fs::read(dir.join("overlay.png")).unwrap() == b"previous overlay");
    assert!(fs::read(dir.join("report.json")).unwrap() == original);
    assert!(fs::read(source).unwrap() == original);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn a_failed_closer_report_keeps_previous_closeups_and_text() {
    use std::fs;
    let mut s = Session::new("look_stage");
    let script = "show box(1m,10cm,1m)\nshow box(20cm,20cm,20cm) |> move(0m,1m,0m)";
    s.good("make", json!({"script":script, "out":"post.glb", "picture":false}));
    let dir = s.dir.join("post-look");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("look.txt"), b"previous findings").unwrap();
    fs::write(dir.join("01-floating.png"), b"previous image").unwrap();
    let archive = dir.join("x".repeat(250));
    fs::write(&archive, b"previous report").unwrap();
    std::os::unix::fs::symlink(&archive, dir.join("look.json")).unwrap();
    s.bad("check", json!({"closer":true}), "look.json");
    assert!(fs::read(dir.join("01-floating.png")).unwrap() == b"previous image");
    assert!(fs::read(dir.join("look.txt")).unwrap() == b"previous findings");
    assert_eq!(fs::read_link(dir.join("look.json")).unwrap(), archive);
    assert_eq!(fs::read(&archive).unwrap(), b"previous report");
    assert_eq!(fs::read_dir(dir).unwrap().count(), 4);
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
fn adding_joint_notes_leaves_older_sibling_files_alone() {
    let mut s = Session::new("joint_scratch");
    let pid = s.child.id();
    let artist = s.dir.join("other.rz");
    let stale = s.dir.join(format!("..first.glb.{pid}.0.tmp.tmp-{pid}-1"));
    std::fs::write(&artist, b"another script").unwrap();
    std::fs::hard_link(&artist, &stale).unwrap();
    let script = "show box(1m,1m,1m)\npart slider at (0m,0m,0m) on body slide x -1m..1m = box(20cm,20cm,20cm) |> move(1m,0m,0m)";
    s.good("make", json!({"script":script,"out":"first.glb","picture":false}));
    assert_eq!(std::fs::read(&artist).unwrap(), b"another script");
    assert_eq!(std::fs::read(&stale).unwrap(), b"another script");
    let bytes = std::fs::read(s.dir.join("first.glb")).unwrap();
    let size = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let header: Value = serde_json::from_slice(&bytes[20..20 + size]).unwrap();
    assert!(header["extras"]["reze_motion"].is_object());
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
fn failed_drafts_keep_imports_until_their_replacement_builds() {
    let mut s = Session::new("draft_import");
    let input = s.dir.join("game/wheel_lod0.glb");
    let mut seed = Session::new("draft_input_seed");
    seed.good("make", json!({"script":POST, "out":input, "picture":false}));
    drop(seed);
    let before = std::fs::read(&input).unwrap();
    s.good("make", json!({"model":"other", "script":"show box(3m,1m,1m)", "out":"other.glb", "picture":false}));
    let ship = json!({"model":"other", "for":"engine-a", "name":"wheel", "out":"game"});
    let draft = "show import(\"game/wheel_lod0.glb\")\nshow import(\"missing.glb\")";
    // Both an initial draft and a broken replacement remain editable.
    for _ in 0..2 {
        s.bad("make", json!({"model":"wheel", "script":draft, "out":"case.glb", "picture":false}), "missing.glb");
        s.bad("ship", ship.clone(), "another output folder");
        assert!(std::fs::read(&input).unwrap() == before);
        assert_eq!(std::fs::read_dir(s.dir.join("game")).unwrap().count(), 1);
        s.good("make", json!({"model":"wheel", "script":POST, "out":"case.glb", "picture":false}));
    }
    // A successful replacement, even one reusing a warm build, releases the import.
    s.good("ship", ship);
    assert!(std::fs::read(input).unwrap() != before);
}

#[test]
fn retrying_a_broken_draft_with_a_setting_keeps_newly_loaded_parts() {
    let mut s = Session::new("draft_setting");
    let draft = "let w = 1m\nshow box(w,10cm,10cm)\nshow import(\"game/wheel_lod0.glb\")\nshow import(\"missing.glb\")";
    s.bad("make", json!({"model":"car","script":draft,"out":"case.glb","picture":false}), "wheel_lod0.glb");
    s.good("make", json!({"model":"other","script":POST,"out":"other.glb","picture":false}));
    let game = s.dir.join("game");
    std::fs::create_dir_all(&game).unwrap();
    let input = game.join("wheel_lod0.glb");
    let old = std::fs::read(s.dir.join("other.glb")).unwrap();
    std::fs::write(&input, &old).unwrap();
    // The new setting is rolled back. The same draft still uses this part.
    s.bad("make", json!({"model":"car","set":{"w":"2m"},"picture":false}), "missing.glb");
    s.bad("ship", json!({"model":"other","name":"wheel","for":"engine-a","out":"game"}), "another output folder");
    assert!(std::fs::read(input).unwrap() == old);
    assert_eq!(std::fs::read_dir(game).unwrap().count(), 1);
}

#[test]
fn a_compile_error_does_not_leave_a_used_script_writable_by_previews() {
    let mut s = Session::new("draft_use");
    let file = s.dir.join("rim.rz");
    let rim = "fn rim(w) = box(w,10cm,20cm)\n";
    std::fs::write(&file, rim).unwrap();
    let draft = "use \"rim.rz\"\nshow rim(50cm)\nshow wrong_shape(3m)";
    s.bad("make", json!({"script":draft, "out":"case.glb", "picture":false}), "wrong_shape");
    s.good("make", json!({"model":"other", "script":POST, "out":"other.glb", "picture":false}));
    s.bad("look", json!({"model":"other", "out":"rim.rz", "size":128}), "another PNG");
    assert_eq!(std::fs::read_to_string(file).unwrap(), rim);
}

#[test]
fn retrying_a_draft_can_discover_more_inputs_before_an_error() {
    let mut s = Session::new("draft_retry");
    let rim = "fn rim(w) = box(w,10cm,20cm)\n";
    let draft = "use \"rim.rz\"\nlet w = missing\nshow rim(w)";
    s.bad("make", json!({"model":"wheel","script":draft,"out":"case.glb","picture":false}), "rim.rz");
    let file = s.dir.join("rim.rz");
    std::fs::write(&file, rim).unwrap();
    s.bad("make", json!({"model":"wheel","picture":false}), "missing");
    s.good("make", json!({"model":"other","script":POST,"out":"other.glb","picture":false}));
    let look = json!({"model":"other","out":"rim.rz","size":128});
    s.bad("look", look.clone(), "another PNG");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), rim);

    // The edit fixes the script but the export cannot be installed. The
    // editable source still relies on every file used to build that export.
    std::fs::create_dir(s.dir.join("case.glb")).unwrap();
    s.bad("edit", json!({"model":"wheel","name":"w","code":"1m","picture":false}), "edit was kept");
    s.bad("look", look, "another PNG");
    assert_eq!(std::fs::read_to_string(file).unwrap(), rim);
}

#[test]
fn shipping_and_previews_keep_imports_even_after_the_scene_cools() {
    let mut s = Session::new("ship_inputs");
    let input = s.dir.join("game/wheel_lod0.glb");
    let mut seed = Session::new("ship_inputs_seed");
    seed.good("make", json!({"script":POST, "out":input,"picture":false}));
    drop(seed);
    let before = std::fs::read(&input).unwrap();
    let script = "show import(\"game/wheel_lod0.glb\")\nshow box(10cm,10cm,10cm) |> move(y:1.05m)\n";
    s.good("make", json!({"model":"wheel", "script":script,"out":"wheel.glb","picture":false}));
    let ship = json!({"model":"wheel","for":"engine-a","out":"game"});
    s.bad("ship", ship.clone(), "another output folder");
    assert_eq!(std::fs::read(&input).unwrap(), before);
    assert_eq!(std::fs::read_dir(s.dir.join("game")).unwrap().count(), 1);

    for i in 0..6 {
        s.good("make", json!({"model":format!("post{i}"),"script":POST,"picture":false}));
    }
    let preview = s.dir.join("preview.png");
    std::fs::hard_link(&input, &preview).unwrap();
    s.bad("look", json!({"model":"post0","out":preview,"size":128}), "another PNG");
    s.bad("ship", json!({"model":"post5","for":"engine-a","name":"wheel","out":"game"}), "another output folder");
    s.bad("ship", ship, "another output folder");
    assert_eq!(std::fs::read(&input).unwrap(), before);
    assert_eq!(std::fs::read(&preview).unwrap(), before);
    assert_eq!(std::fs::read_dir(s.dir.join("game")).unwrap().count(), 1);
    s.good("ship", json!({"model":"wheel","for":"engine-a","out":"safe"}));
    assert!(s.dir.join("safe/wheel_lod0.glb").is_file());
}

#[test]
fn inspections_keep_the_source_even_without_a_followed_script() {
    let mut s = Session::new("inspection_template");
    let file = s.dir.join("post.rz");
    std::fs::write(&file, POST).unwrap();
    s.good("make", json!({"file":"post.rz","picture":false}));
    std::fs::create_dir_all(s.dir.join("sheet")).unwrap();
    std::fs::hard_link(&file, s.dir.join("sheet/A1.glb")).unwrap();
    s.bad("look", json!({"out":"post.rz","size":128}), "another PNG");
    s.bad("vary", json!({"out":"sheet","set":{"h":["1m","2m"]}}), "another output folder");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), POST);
    assert_eq!(std::fs::read_dir(s.dir.join("sheet")).unwrap().count(), 1);
    s.good("look", json!({"out":"post.png","size":128}));
    assert!(s.dir.join("post.png").is_file());
}

#[test]
fn shipping_protects_new_imports_discovered_during_a_refresh() {
    let mut s = Session::new("refresh_ship_input");
    let input = s.dir.join("game/wheel_lod0.glb");
    let mut seed = Session::new("refresh_ship_seed");
    seed.good("make", json!({"script":POST, "out":input,"picture":false}));
    drop(seed);
    let before = std::fs::read(&input).unwrap();
    let helper = s.dir.join("parts.rz");
    std::fs::write(&helper, "fn wheel() = box(1m,1m,1m) |> move(y:50cm)\n").unwrap();
    let script = "use \"parts.rz\"\nshow wheel()\nshow box(10cm,10cm,10cm) |> move(y:1.05m)\n";
    s.good("make", json!({"script":script, "out":"wheel.glb","picture":false}));
    // The dependency did not exist in the session's initial list.
    std::fs::write(helper, "fn wheel() = import(\"game/wheel_lod0.glb\")\n").unwrap();
    s.bad("ship", json!({"for":"engine-a","out":"game"}), "build input");
    assert_eq!(std::fs::read(&input).unwrap(), before);
    assert_eq!(std::fs::read_dir(s.dir.join("game")).unwrap().count(), 1);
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
fn ship_rejects_a_collider_named_like_the_model_or_manifest() {
    let mut s = Session::new("ship_same_file");
    let script = "let w = 1m\nshow box(w, 1m, 1m)";
    s.good("make", json!({"script":script, "out":"wheel.glb", "picture":false}));
    s.good("ship", json!({"for":"engine-a", "out":"game"}));
    let game = s.dir.join("game");
    let snapshot = || std::fs::read_dir(&game).unwrap().map(|e| {
        let file = e.unwrap();
        (file.file_name(), std::fs::read(file.path()).unwrap())
    }).collect::<std::collections::BTreeMap<_, _>>();
    let before = snapshot();
    s.good("edit", json!({"name":"w", "code":"2m", "picture":false}));
    for (template, name) in [
        ("{name}_lod0.glb", "wheel_lod0.glb"),
        ("./{name}_lod0.glb", "wheel_lod0.glb"),
        ("{name}.ship.json", "wheel.ship.json"),
        ("{name}_LOD0.glb", "wheel_LOD0.glb"),
    ] {
        let profile = include_str!("../../reze-ship/profiles/engine-a.toml").replace("{name}_col.glb", template);
        std::fs::write(s.dir.join("collision.toml"), profile).unwrap();
        s.bad("ship", json!({"for":"collision.toml", "out":"game"}), name);
        assert!(snapshot() == before, "the old delivery changed for {template}");
    }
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
fn ship_stages_nested_files_beside_their_actual_destinations() {
    let mut s = Session::new("ship_subfolder");
    let game = s.dir.join("game");
    let meshes = game.join("meshes");
    std::fs::create_dir_all(&meshes).unwrap();
    let lod = game.join("post_lod0.glb");
    std::fs::write(&lod, b"previous LOD").unwrap();
    s.good("make", json!({"script":POST, "out":"post.glb", "picture":false}));
    let profile = s.dir.join("engine.toml");
    let collider = |name| {
        let custom = include_str!("../../reze-ship/profiles/engine-a.toml").replace("{name}_col.glb", name);
        std::fs::write(&profile, custom).unwrap();
    };
    let ship = json!({"for":"engine.toml", "out":"game"});
    for (file, reason) in [
        ("missing/shape.glb", "missing"),
        ("meshes/../{name}_lod0.glb", "post_lod0.glb"),
        ("meshes/shape.glb/.", "file name"),
    ] {
        collider(file);
        s.bad("ship", ship.clone(), reason);
        assert!(std::fs::read(&lod).unwrap() == b"previous LOD", "replaced an older LOD for {file}");
        assert_eq!(std::fs::read_dir(&game).unwrap().count(), 2);
        assert_eq!(std::fs::read_dir(&meshes).unwrap().count(), 0);
    }
    collider("meshes/shape.glb");
    let sent = s.good("ship", ship);
    assert!(sent.text.contains("meshes/shape.glb"), "{}", sent.text);
    assert!(meshes.join("shape.glb").is_file());
    assert_eq!(std::fs::read_dir(&meshes).unwrap().count(), 1);
}

#[test]
fn ship_writes_files_and_the_closer_look_answers() {
    let mut s = Session::new("ship");
    s.good("make", json!({"script": POST, "out": "post.glb"}));
    // a file of an earlier model must not pass for one of this
    std::fs::create_dir_all(s.dir.join("post-game")).unwrap();
    let old = std::fs::File::create(s.dir.join("post-game/chair_lod0.glb")).unwrap();
    old.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600)).unwrap();
    // A neighboring shipment may be recent or come from a clock ahead of ours.
    for i in 0..10 {
        let other = std::fs::File::create(s.dir.join(format!("post-game/desk_{i}.glb"))).unwrap();
        other.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60)).unwrap();
    }
    let done = s.good("ship", json!({"for": "engine-a", "kind": "prop"}));
    assert!(done.text.contains("post.glb") && done.text.contains("parts: body"), "{}", done.text);
    let (now, before) = done.text.split_once("there from before").unwrap();
    assert!(now.contains("post_lod0.glb") && !now.contains("chair") && before.contains("chair_lod0.glb"), "{}", done.text);
    assert!(!now.contains("desk_") && before.contains("desk_0.glb"), "{}", done.text);
    assert!(!before.contains("desk_9.glb") && before.contains("and 3 more"), "{}", done.text);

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
fn later_copies_preserve_the_template_through_edit_and_undo() {
    let mut s = Session::new("make_template_history");
    let src = s.dir.join("input.rz");
    std::fs::write(&src, POST).unwrap();
    s.good("make", json!({"file":"input.rz","picture":false}));
    s.good("edit", json!({"name":"h","code":"2m","picture":false}));
    s.bad("make", json!({"small":"input.rz","picture":false}), "would overwrite an input");
    assert_eq!(std::fs::read_to_string(&src).unwrap(), POST);
    s.good("edit", json!({"undo":1,"picture":false}));
    std::fs::hard_link(&src, s.dir.join("alias.glb")).unwrap();
    s.bad("make", json!({"out":"alias.glb","picture":false}), "would overwrite an input");
    assert_eq!(std::fs::read_to_string(&src).unwrap(), POST);
    assert_eq!(std::fs::read_to_string(s.dir.join("alias.glb")).unwrap(), POST);
    // Explicitly following this source is still supported.
    s.good("make", json!({"save":"input.rz","picture":false}));
    s.good("edit", json!({"name":"h","code":"2m","picture":false}));
    assert!(std::fs::read_to_string(&src).unwrap().contains("let h = 2m"));
}

#[test]
fn undo_restores_the_original_input_even_if_the_text_matches() {
    let mut s = Session::new("template_undo");
    for file in ["first.rz", "second.rz"] {
        std::fs::write(s.dir.join(file), POST).unwrap();
        s.good("make", json!({"file":file,"out":"post.glb","picture":false}));
    }
    // An invalid replacement should preserve the current input.
    s.bad("make", json!({"file":"first.rz","out":"post.glb","save":".","picture":false}), "save");
    s.bad("make", json!({"small":"second.rz","picture":false}), "would overwrite an input");
    s.good("edit", json!({"undo":1,"picture":false}));
    s.bad("make", json!({"small":"first.rz","picture":false}), "would overwrite an input");
    for file in ["first.rz", "second.rz"] {
        assert_eq!(std::fs::read_to_string(s.dir.join(file)).unwrap(), POST);
    }
}

#[test]
fn new_destinations_keep_other_models_templates_and_imports() {
    use std::fs;
    let mut s = Session::new("model_inputs");
    let dir = s.dir.clone();
    s.good("make", json!({"model":"post","script":POST,"out":"post.glb","save":"post.rz","picture":false}));
    fs::copy(dir.join("post.glb"), dir.join("wheel.glb")).unwrap();
    fs::write(dir.join("blocks.rz"), "fn part(w) = box(w,20cm,10cm)\n").unwrap();
    fs::write(dir.join("input.rz"), "use \"blocks.rz\"\nshow part(1m)\nshow import(\"wheel.glb\") |> move(3m,0m,0m)").unwrap();
    s.good("make", json!({"model":"cart","file":"input.rz","out":"cart.glb","picture":false}));
    fs::hard_link(dir.join("wheel.glb"), dir.join("alias.stl")).unwrap();
    let snapshot = || ["input.rz", "blocks.rz", "wheel.glb", "post.glb", "post.rz", "cart.glb", "alias.stl"]
        .map(|p| fs::read(dir.join(p)).unwrap());
    let before = snapshot();
    for (field, dest) in [
        ("small", "input.rz"), ("small", "blocks.rz"), ("small", "alias.stl"),
        ("save", "input.rz"), ("save", "blocks.rz"), ("out", "wheel.glb"),
    ] {
        let mut update = json!({"model":"post","set":{"h":"2m"},"picture":false});
        update[field] = json!(dest);
        s.bad("make", update, "would overwrite an input");
        assert!(snapshot() == before, "{field} changed a file");
    }
    s.good("make", json!({"model":"post","set":{"h":"2m"},"small":"print.stl","picture":false}));
    assert!(fs::read_to_string(dir.join("post.rz")).unwrap().contains("2m"));
}

#[test]
fn an_imported_part_can_still_publish_its_own_files() {
    let mut s = Session::new("model_producer");
    s.good("make", json!({"model":"post","script":POST,"out":"post.glb","save":"post.rz","picture":false}));
    s.good("make", json!({"model":"assembly","script":"show import(\"post.glb\")","out":"assembly.glb","picture":false}));
    s.good("make", json!({"model":"copy","file":"post.rz","out":"copy.glb","picture":false}));
    let before = std::fs::read(s.dir.join("post.glb")).unwrap();
    s.good("make", json!({"model":"post","out":"./post.glb","save":"./post.rz","set":{"h":"2m"},"picture":false}));
    assert!(std::fs::read(s.dir.join("post.glb")).unwrap() != before);
    assert!(std::fs::read_to_string(s.dir.join("post.rz")).unwrap().contains("2m"));
}

#[test]
fn a_secondary_export_cannot_replace_the_model_being_retained() {
    let mut s = Session::new("previous_input");
    let dir = s.dir.clone();
    std::fs::write(dir.join("input.rz"), POST).unwrap();
    s.good("make", json!({"file":"input.rz","out":"first.glb","save":"live.rz","picture":false}));
    let snapshot = || ["input.rz", "live.rz", "first.glb"].map(|p| std::fs::read(dir.join(p)).unwrap());
    let before = snapshot();
    let new = json!({"script":"show box(1m,1m,1m)","out":"second.glb","picture":false});
    for path in ["input.rz", "live.rz", "first.glb"] {
        let mut replacement = new.clone();
        replacement["small"] = json!(path);
        s.bad("make", replacement, "small");
        assert!(snapshot() == before);
        assert!(!dir.join("second.glb").exists());
    }
    s.good("make", new);
    s.bad("make", json!({"small":"first.glb","picture":false}), "small");
    assert!(snapshot() == before);
}

#[test]
fn undo_keeps_a_new_dependency_at_the_old_destination() {
    let mut s = Session::new("undo_import");
    s.good("make", json!({"model":"post","script":POST,"out":"post.glb","picture":false}));
    s.good("make", json!({"model":"post","script":"show box(1m,1m,1m)","out":"new.glb","picture":false}));
    let part = s.dir.join("post.glb");
    std::fs::copy(s.dir.join("new.glb"), &part).unwrap();
    s.good("make", json!({"model":"assembly","script":"show import(\"post.glb\")","out":"assembly.glb","picture":false}));
    let before = std::fs::read(&part).unwrap();
    let undo = json!({"model":"post","undo":1,"picture":false});
    s.bad("edit", undo.clone(), "input to another model");
    assert!(std::fs::read(&part).unwrap() == before);
    s.good("make", json!({"model":"assembly","script":POST,"out":"assembly.glb","picture":false}));
    s.good("edit", undo);
    assert!(std::fs::read(&part).unwrap() != before);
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
    // the followed save file under another name is the same file
    std::fs::hard_link(s.dir.join("seat.rz"), s.dir.join("other.glb")).unwrap();
    s.bad("make", json!({"small":"other.glb", "picture":false}), "small");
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

/// Each target in turn is made read-only: the call must fail and leave every
/// earlier file byte for byte the same.
#[cfg(windows)]
fn read_only_targets_keep_the_set(s: &mut Session, dir: &std::path::Path, targets: &[&str], tool: &str, args: serde_json::Value) {
    let read = || std::fs::read_dir(dir).unwrap().map(|e| {
        let file = e.unwrap();
        (file.file_name(), std::fs::read(file.path()).unwrap())
    }).collect::<std::collections::BTreeMap<_, _>>();
    let lock = |name: &str, on: bool| {
        let mut p = std::fs::metadata(dir.join(name)).unwrap().permissions();
        p.set_readonly(on);
        std::fs::set_permissions(dir.join(name), p).unwrap();
    };
    for target in targets {
        let before = read();
        lock(target, true);
        s.bad(tool, args.clone(), target);
        lock(target, false);
        assert!(read() == before, "an earlier file changed although {target} is read-only");
    }
}

#[cfg(windows)]
#[test]
fn a_read_only_comparison_target_keeps_the_previous_comparison() {
    let mut s = Session::new("compare_read_only");
    drawing(&s.dir.join("ref.png"));
    s.good("make", json!({"script":POST, "out":"post.glb", "picture":false}));
    let args = json!({"picture":"ref.png", "view":"front", "out":"cmp"});
    s.good("compare", args.clone());
    s.good("make", json!({"script":"show box(1m, 1m, 1m)", "out":"post.glb", "picture":false}));
    let dir = s.dir.join("cmp");
    read_only_targets_keep_the_set(&mut s, &dir, &["compared.glb", "report.json"], "compare", args);
}

#[cfg(windows)]
#[test]
fn a_read_only_closer_report_keeps_previous_closeups_and_text() {
    let mut s = Session::new("closer_read_only");
    let script = "show box(1m,10cm,1m)\nshow box(20cm,20cm,20cm) |> move(0m,1m,0m)";
    s.good("make", json!({"script":script, "out":"post.glb", "picture":false}));
    s.good("check", json!({"closer":true}));
    s.good("make", json!({"script":script.replace("20cm", "40cm"), "out":"post.glb", "picture":false}));
    let dir = s.dir.join("post-look");
    read_only_targets_keep_the_set(&mut s, &dir, &["look.json"], "check", json!({"closer":true}));
}

/// Issue 5: a model's measure, check and ship never answer from another model's file.
#[test]
fn two_models_never_share_one_output_file() {
    let one = "show box(1m,1m,1m) |> move(y: 50cm)";
    let two = "show box(2m,1m,1m) |> move(y: 50cm)";
    let mut s = Session::new("shared_output");
    s.good("make", json!({"script":one, "out":"same.glb", "picture":false}));
    let before = std::fs::read(s.dir.join("same.glb")).unwrap();
    s.bad("make", json!({"model":"other", "script":two, "out":"same.glb", "picture":false}), "unnamed model");
    s.bad("make", json!({"model":"other", "script":two, "out":"./same.glb", "picture":false}), "unnamed model");
    assert_eq!(std::fs::read(s.dir.join("same.glb")).unwrap(), before);
    // the reverse order
    s.good("make", json!({"model":"other", "script":two, "out":"named.glb", "picture":false}));
    s.bad("make", json!({"script":one, "out":"named.glb", "picture":false}), "model 'other'");
    // another program puts a different model of the same length where ours was
    std::fs::copy(s.dir.join("named.glb"), s.dir.join("same.glb")).unwrap();
    let measured = s.call("measure", json!({}));
    assert!(measured.failed || measured.text.contains("size 1 1 1"), "{}", measured.text);
    let checked = s.call("check", json!({}));
    assert!(checked.failed || !checked.text.contains("size 2 1 1"), "{}", checked.text);
    let shipped = s.call("ship", json!({"for":"engine-a", "out":"game"}));
    if !shipped.failed {
        let lod = reze_eyes::scene::load(&s.dir.join("game/same_lod0.glb")).unwrap();
        assert!((lod.hi.x - lod.lo.x - 1.0).abs() < 1e-3, "shipped {} m: {}", lod.hi.x - lod.lo.x, shipped.text);
    }
}

/// The server writes no scene with placed models, and refusing one leaves what they are made from.
#[test]
fn a_refused_scene_leaves_its_placed_models_files_untouched() {
    let mut s = Session::new("placed_guard");
    drawing(&s.dir.join("skin.png"));
    s.good("make", json!({"model":"seat", "script":"show box(20cm,20cm,20cm)", "out":"seat.glb", "picture":false}));
    std::fs::write(s.dir.join("bench.rz"), "part a = import(\"seat.glb\")\npart b = box(1m,1m,1m) |> move(2m, 0m, 0m) |> paint(\"#808080\") |> decal(\"skin.png\", 12cm, \"front\")\nshow a\nshow b\n").unwrap();
    s.good("make", json!({"model":"bench", "file":"bench.rz", "out":"bench.glb", "picture":false}));
    std::fs::write(s.dir.join("glb.rz"), "part a = model(\"bench.glb\")\n").unwrap();
    std::fs::write(s.dir.join("rz.rz"), "part a = model(\"bench.rz\")\n").unwrap();
    let files = ["seat.glb", "bench.rz", "bench.glb", "skin.png", "glb.rz", "rz.rz"];
    let dir = s.dir.clone();
    let read = || files.map(|f| std::fs::read(dir.join(f)).unwrap());
    let before = read();
    for scene in ["glb.rz", "rz.rz"] {
        for (field, target) in [
            ("out", "bench.glb"), ("out", "seat.glb"), ("small", "bench.glb"), ("small", "seat.glb"),
            ("save", "bench.rz"), ("save", "skin.png"),
        ] {
            let mut args = json!({"model":"scene", "file":scene, "picture":false});
            args[field] = json!(target);
            let said = s.call("make", args);
            assert!(said.failed, "{scene} {field}={target}: {}", said.text);
            assert!(read() == before, "{scene} {field}={target} changed an input: {}", said.text);
        }
    }
}

#[test]
fn peer_inputs_stay_protected_across_direct_linked_retry_and_repair_paths() {
    use std::fs;
    let mut s = Session::new("peer_inputs_343");
    let dir = s.dir.clone();

    // Direct issue #343 reproduction: second model using small -> first's input.rz.
    let base_script = "let width = 1m\nshow box(width,20cm,10cm)\n";
    fs::write(dir.join("input.rz"), base_script).unwrap();
    s.good("make", json!({"model":"first", "file":"input.rz", "out":"first.glb", "save":"live.rz", "picture":false}));
    s.good("make", json!({"model":"second", "script":base_script, "out":"second.glb", "save":"second.rz", "picture":false}));
    s.bad("make", json!({"model":"second", "set":{"width":"2m"}, "small":"input.rz", "picture":false}), "small");
    assert_eq!(fs::read_to_string(dir.join("input.rz")).unwrap(), base_script);

    // Full 6 direct + 6 hard-link + (on Unix) 6 symlink cases against a model's file, used script, and imported GLB.
    fs::copy(dir.join("first.glb"), dir.join("wheel.glb")).unwrap();
    fs::write(dir.join("blocks.rz"), "fn part(w) = box(w,20cm,10cm)\n").unwrap();
    let cart_src = "use \"blocks.rz\"\nshow part(1m)\nshow import(\"wheel.glb\") |> move(3m,0m,0m)\n";
    fs::write(dir.join("cart.rz"), cart_src).unwrap();
    s.good("make", json!({"model":"cart", "file":"cart.rz", "out":"cart.glb", "picture":false}));

    fs::hard_link(dir.join("cart.rz"), dir.join("hl_cart.rz")).unwrap();
    fs::hard_link(dir.join("blocks.rz"), dir.join("hl_blocks.rz")).unwrap();
    fs::hard_link(dir.join("wheel.glb"), dir.join("hl_wheel.glb")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("cart.rz"), dir.join("sl_cart.rz")).unwrap();
        std::os::unix::fs::symlink(dir.join("blocks.rz"), dir.join("sl_blocks.rz")).unwrap();
        std::os::unix::fs::symlink(dir.join("wheel.glb"), dir.join("sl_wheel.glb")).unwrap();
    }

    let tracked = [
        "cart.rz", "blocks.rz", "wheel.glb", "first.glb", "second.glb", "second.rz", "cart.glb",
        "hl_cart.rz", "hl_blocks.rz", "hl_wheel.glb",
    ];
    let snapshot = || tracked.iter().map(|p| fs::read(dir.join(p)).unwrap()).collect::<Vec<_>>();
    let before = snapshot();

    #[allow(unused_mut)]
    let mut cases = vec![
        ("small", "cart.rz"), ("small", "blocks.rz"), ("small", "wheel.glb"),
        ("save", "cart.rz"), ("save", "blocks.rz"), ("out", "wheel.glb"),
        ("small", "hl_cart.rz"), ("small", "hl_blocks.rz"), ("small", "hl_wheel.glb"),
        ("save", "hl_cart.rz"), ("save", "hl_blocks.rz"), ("out", "hl_wheel.glb"),
    ];
    #[cfg(unix)]
    cases.extend([
        ("small", "sl_cart.rz"), ("small", "sl_blocks.rz"), ("small", "sl_wheel.glb"),
        ("save", "sl_cart.rz"), ("save", "sl_blocks.rz"), ("out", "sl_wheel.glb"),
    ]);

    for (field, dest) in cases {
        let mut update = json!({"model":"second", "set":{"width":"2m"}, "picture":false});
        update[field] = json!(dest);
        let reply = s.call("make", update);
        assert!(reply.failed, "expected failure for {field}={dest}: {}", reply.text);
        assert_eq!(snapshot(), before, "{field}={dest} modified a file");

        // Rejected script retry targeting a peer's input must also leave files and second untouched.
        let mut bad_retry = json!({"model":"second", "script":"let width = missing\nshow box(width,1m,1m)", "picture":false});
        bad_retry[field] = json!(dest);
        let reply = s.call("make", bad_retry);
        assert!(reply.failed, "expected rejected retry failure for {field}={dest}: {}", reply.text);
        assert_eq!(snapshot(), before, "rejected retry {field}={dest} modified a file");
    }

    // Repairing a broken draft via edit must not overwrite an imported file at the draft's target.
    fs::copy(dir.join("first.glb"), dir.join("draft_part.glb")).unwrap();
    let draft_before = fs::read(dir.join("draft_part.glb")).unwrap();
    s.bad("make", json!({"model":"second", "script":"let width = missing\nshow box(width,1m,1m)", "out":"draft_part.glb", "picture":false}), "missing");
    s.good("make", json!({"model":"consumer", "script":"show import(\"draft_part.glb\")", "out":"consumer.glb", "picture":false}));
    s.bad("edit", json!({"model":"second", "name":"width", "code":"2m", "picture":false}), "input to another model");
    assert_eq!(fs::read(dir.join("draft_part.glb")).unwrap(), draft_before);
    s.good("edit", json!({"model":"second", "undo":1, "picture":false}));

    // Owning model can still update its own published files while another model imports/uses them.
    s.good("make", json!({"model":"first", "out":"./first.glb", "save":"./live.rz", "set":{"width":"3m"}, "picture":false}));
    assert!(fs::read_to_string(dir.join("live.rz")).unwrap().contains("3m"));
}

#[test]
fn a_failed_small_delivery_keeps_the_model_saved_script_and_prior_files_in_sync() {
    use std::fs;
    let mut s = Session::new("small_sync");
    let dir = s.dir.clone();
    let script = "let width = 1m\nshow box(width,20cm,10cm)\n";
    s.good("make", json!({"model":"post", "script":script, "out":"post.glb", "save":"live.rz", "picture":false}));
    let post = dir.join("post.glb");
    let live = dir.join("live.rz");
    let before_glb = fs::read(&post).unwrap();
    let before_rz = fs::read(&live).unwrap();
    let unchanged = |s: &mut Session| {
        assert_eq!(fs::read(&post).unwrap(), before_glb, "post.glb changed after failed small delivery");
        assert_eq!(fs::read(&live).unwrap(), before_rz, "live.rz changed after failed small delivery");
        let measured = s.good("measure", json!({"model":"post"}));
        assert!(measured.text.contains("size 1 0.2 0.1"), "model state changed: {}", measured.text);
        let excerpt = s.good("excerpt", json!({"model":"post"}));
        assert!(excerpt.text.contains("let width = 1m"), "script state changed: {}", excerpt.text);
    };

    for blocked in ["small.stl", "small.3mf", "small.glb"] {
        fs::create_dir(dir.join(blocked)).unwrap();
        let reply = s.call("make", json!({"model":"post", "set":{"width":"2m"}, "small":blocked, "picture":false}));
        assert!(reply.failed, "expected failure for directory {blocked}: {}", reply.text);
        assert!(dir.join(blocked).is_dir());
        unchanged(&mut s);
    }

    // Replacing with a new script while small fails must also preserve everything.
    let replaced = s.call("make", json!({
        "model":"post", "script":"let width = 2m\nshow box(width,20cm,10cm)\n",
        "out":"post.glb", "save":"live.rz", "small":"small.stl", "picture":false
    }));
    assert!(replaced.failed, "expected failure for directory small.stl with new script: {}", replaced.text);
    unchanged(&mut s);

    #[cfg(windows)]
    {
        for name in ["locked.glb", "locked.stl"] {
            let path = dir.join(name);
            fs::write(&path, b"prior small").unwrap();
            let mut perms = fs::metadata(&path).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(&path, perms.clone()).unwrap();
            let reply = s.call("make", json!({"model":"post", "set":{"width":"2m"}, "small":name, "picture":false}));
            perms.set_readonly(false);
            let _ = fs::set_permissions(&path, perms);
            assert!(reply.failed, "expected failure for read-only {name}: {}", reply.text);
            assert_eq!(fs::read(&path).unwrap(), b"prior small");
            unchanged(&mut s);
        }

        // If out is read-only, staging small must not publish small before out fails.
        let staged_small = dir.join("staged_small.stl");
        fs::write(&staged_small, b"prior stl").unwrap();
        let mut perms = fs::metadata(&post).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&post, perms.clone()).unwrap();
        let reply = s.call("make", json!({"model":"post", "set":{"width":"2m"}, "small":"staged_small.stl", "picture":false}));
        perms.set_readonly(false);
        let _ = fs::set_permissions(&post, perms);
        assert!(reply.failed, "expected failure for read-only post.glb: {}", reply.text);
        assert_eq!(fs::read(&staged_small).unwrap(), b"prior stl");
        unchanged(&mut s);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{symlink, PermissionsExt};
        symlink(dir.join("missing/target.glb"), dir.join("dangling.glb")).unwrap();
        let reply = s.call("make", json!({"model":"post", "set":{"width":"2m"}, "small":"dangling.glb", "picture":false}));
        assert!(reply.failed, "expected failure for dangling symlink: {}", reply.text);
        assert!(!dir.join("missing").exists());
        unchanged(&mut s);

        let ro_dir = dir.join("ro_dir");
        fs::create_dir(&ro_dir).unwrap();
        let ro_target = ro_dir.join("target.glb");
        fs::write(&ro_target, b"prior target").unwrap();
        fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();
        symlink(&ro_target, dir.join("ro_link.glb")).unwrap();
        let reply = s.call("make", json!({"model":"post", "set":{"width":"2m"}, "small":"ro_link.glb", "picture":false}));
        fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(reply.failed, "expected failure for symlink into read-only dir: {}", reply.text);
        assert_eq!(fs::read(&ro_target).unwrap(), b"prior target");
        unchanged(&mut s);
    }

    // A subsequent valid retry in the same session succeeds and keeps all outputs in sync.
    let ok = s.good("make", json!({"model":"post", "set":{"width":"2m"}, "small":"ok.stl", "picture":false}));
    assert!(ok.text.contains("for a 3D printer"), "{}", ok.text);
    assert_ne!(fs::read(&post).unwrap(), before_glb);
    assert!(fs::read_to_string(&live).unwrap().contains("let width = 2m"));
    assert!(fs::metadata(dir.join("ok.stl")).unwrap().len() > 84);
    let measured = s.good("measure", json!({"model":"post"}));
    assert!(measured.text.contains("size 2 0.2 0.1"), "{}", measured.text);

    let ok_glb = s.good("make", json!({"model":"post", "set":{"width":"3m"}, "small":"ok.glb", "picture":false}));
    assert!(ok_glb.text.contains("small copy"), "{}", ok_glb.text);
    assert!(fs::read_to_string(&live).unwrap().contains("let width = 3m"));
    assert!(fs::metadata(dir.join("ok.glb")).unwrap().len() > 12);
}
