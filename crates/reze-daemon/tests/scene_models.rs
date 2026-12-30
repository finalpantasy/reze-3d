//! `model("..")` in a scene: copies share everything, one mistake names its line, the same file gives the same bytes.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

struct Desk(PathBuf);

impl Desk {
    fn new(name: &str) -> Desk {
        let d = std::env::temp_dir().join(format!("reze-scene-models-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Desk(d)
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }
    fn reze(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_reze")).args(args).current_dir(&self.0).env("REZE_CACHE_DIR", self.0.join("cache")).output().unwrap()
    }
    fn make(&self, scene: &str, out: &str) -> Vec<u8> {
        let o = self.reze(&["make", scene, "-o", out, "--no-check"]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        std::fs::read(self.0.join(out)).unwrap()
    }
    fn fails(&self, text: &str) -> String {
        self.write("bad.rz", text);
        let o = self.reze(&["make", "bad.rz", "-o", "bad.glb", "--no-check"]);
        assert!(!o.status.success());
        assert!(!self.0.join("bad.glb").exists());
        String::from_utf8_lossy(&o.stderr).into_owned()
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn json(glb: &[u8]) -> Value {
    let n = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    serde_json::from_slice(&glb[20..20 + n]).unwrap()
}

fn long(v: &Value, key: &str) -> usize {
    v[key].as_array().map_or(0, Vec::len)
}

const POST: &str = "show cylinder(10cm, 1m, 24) |> texture(\"wood\", 50cm)\nshow box(5cm, 5cm, 5cm) |> move(0m, 1m, 0m) |> glow(\"#ffcc88\", 2)\n";

#[test]
fn a_hundred_copies_cost_nodes_only() {
    let d = Desk::new("copies");
    d.write("post.rz", POST);
    let post = json(&d.make("post.rz", "post.glb"));
    d.write("one.rz", "part a = model(\"post.glb\") |> move(1m, 0m, 0m)\n");
    d.write("many.rz", "part a = for i in 0..100: model(\"post.glb\") |> rotate_y(i*3deg) |> move(i*1m, 0m, 0m)\n");
    let (one, many) = (d.make("one.rz", "one.glb"), d.make("many.rz", "many.glb"));
    let (a, b) = (json(&one), json(&many));
    for key in ["meshes", "materials", "textures", "images", "accessors", "bufferViews"] {
        assert_eq!(long(&post, key), long(&b, key), "{key}");
        assert_eq!(long(&a, key), long(&b, key), "{key}");
    }
    assert_eq!(a["buffers"], b["buffers"]);
    assert!(b["materials"].to_string().contains("emissiveStrength"), "extensions stay");
    assert_eq!(b["nodes"].as_array().unwrap().iter().filter(|n| n["name"].as_str().is_some_and(|n| n.starts_with("a_post_"))).count(), 100);
    // what is written can be read again
    let model = reze_io::load(&d.0.join("many.glb"), Default::default()).unwrap();
    assert!(model.nodes.len() >= 200, "{}", model.nodes.len());
    assert_eq!(many, d.make("many.rz", "again.glb"), "the same file twice");
}

#[test]
fn moving_one_model_builds_no_other_and_a_changed_one_is_built_again() {
    let d = Desk::new("again");
    d.write("post.rz", POST);
    d.write("s.rz", "part a = model(\"post.rz\")\npart b = model(\"post.rz\") |> move(3m, 0m, 0m)\n");
    let first = d.reze(&["make", "s.rz", "-o", "s.glb", "--no-check"]);
    assert_eq!(String::from_utf8_lossy(&first.stderr).matches("building the model").count(), 1);
    d.write("s.rz", "part a = model(\"post.rz\")\npart b = model(\"post.rz\") |> move(4m, 0m, 0m)\n");
    let moved = d.reze(&["make", "s.rz", "-o", "s.glb", "--no-check"]);
    assert!(!String::from_utf8_lossy(&moved.stderr).contains("building the model"));
    d.write("post.rz", &POST.replace("1m, 24", "2m, 24"));
    let changed = d.reze(&["make", "s.rz", "-o", "s.glb", "--no-check"]);
    assert!(String::from_utf8_lossy(&changed.stderr).contains("building the model"));
}

#[test]
fn commands_side_by_side_build_a_model_once() {
    let d = Desk::new("side");
    d.write("post.rz", POST);
    for i in 0..6 {
        d.write(&format!("s{i}.rz"), &format!("part a = model(\"post.rz\") |> move({i}m, 0m, 0m)\n"));
    }
    let all: Vec<Output> = std::thread::scope(|s| {
        let d = &d;
        let run: Vec<_> = (0..6).map(|i| s.spawn(move || d.reze(&["make", &format!("s{i}.rz"), "-o", &format!("s{i}.glb"), "--no-check"]))).collect();
        run.into_iter().map(|r| r.join().unwrap()).collect()
    });
    for o in &all {
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    let built: usize = all.iter().map(|o| String::from_utf8_lossy(&o.stderr).matches("building the model").count()).sum();
    assert_eq!(built, 1);
}

#[test]
fn a_model_that_contains_itself_is_refused() {
    let d = Desk::new("circle");
    d.write("one.rz", "part a = model(\"two.rz\")\n");
    d.write("two.rz", "part a = model(\"one.rz\")\n");
    let said = d.fails("part a = model(\"one.rz\")\n");
    assert!(said.contains("this model contains itself"), "{said}");
}

#[test]
fn contact_and_scatter_know_the_real_shape() {
    let d = Desk::new("contact");
    d.write("post.rz", "show box(40cm, 1m, 40cm) |> move(0m, 20cm, 0m)\n");
    d.make("post.rz", "post.glb");
    d.write("s.rz", "part ground = box(10m, 1m, 10m)\npart a = rest_on(model(\"post.glb\"), ground)\nprint low = min_y(a)\npart s = model(\"post.glb\") |> scatter(ground, 25, 4, 0.8, 1.2)\npart t = model(\"post.glb\") |> scatter(ground, 4000)\n");
    let o = d.reze(&["make", "s.rz", "-o", "s.glb", "--no-check"]);
    let said = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{said}");
    assert!(said.contains("low = 50cm"), "{said}");
    assert!(said.contains("there was room for"), "{said}");
    let j = json(&std::fs::read(d.0.join("s.glb")).unwrap());
    let at: Vec<[f64; 3]> = j["nodes"].as_array().unwrap().iter().filter(|n| n["name"].as_str().is_some_and(|n| n.starts_with("s_post_")))
        .map(|n| [0, 1, 2].map(|i| n["translation"][i].as_f64().unwrap())).collect();
    assert_eq!(at.len(), 25);
    for (i, a) in at.iter().enumerate() {
        assert!((a[1] - 0.5).abs() < 1e-3, "on top of the ground: {a:?}");
        assert!(at[..i].iter().all(|b| (a[0] - b[0]).hypot(a[2] - b[2]) > 0.4), "clear of the others");
    }
}

#[test]
fn mistakes_name_their_line() {
    let d = Desk::new("mistakes");
    d.write("post.rz", "show box(1m, 1m, 1m)\n");
    d.make("post.rz", "post.glb");
    d.write("broken.rz", "show box(1m, 1m)\n");
    d.write("junk.glb", "not a model");
    let ok = "part g = box(1m, 1m, 1m)\n";
    for (line, says) in [
        ("part a = model(\"pots.glb\")", "cannot open"),
        ("part a = model(\"broken.rz\")", "line 1"),
        ("part a = model(\"junk.glb\")", "junk.glb"),
        ("part a = model(\"post.glb\") |> paint(\"#ff0000\")", "import("),
        ("part a = model(\"post.glb\") |> bevel(1cm)", "import("),
        ("part a = modle(\"post.glb\")", "model"),
        ("film eye 1,2,3", "film --eye"),
        ("flim --eye 1,2,3", "film"),
    ] {
        let e = d.fails(&format!("{ok}{line}\n"));
        assert!(e.contains("line 2") && e.contains(says), "{line}\n{e}");
    }
    // a wrong option is found before a card is opened
    d.write("f.rz", &format!("{ok}film --lens 35\nfilm --lenz 35\n"));
    let o = d.reze(&["film", "f.rz", "--out", "f.png"]);
    let e = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(!o.status.success() && e.contains("line 3") && e.contains("--lenz"), "{e}");
    assert!(Path::new(&d.0).join("f.rz").exists());
}

/// A floor, a post and five stools: 7 boxes of 12 triangles.
fn cafe(d: &Desk) {
    d.write("post.rz", "show box(40cm, 1m, 40cm) |> move(0m, 50cm, 0m)\n");
    d.make("post.rz", "post.glb");
    d.write("stool.rz", "show box(30cm, 40cm, 30cm) |> move(0m, 20cm, 0m)\n");
    d.write("s.rz", "let n = 5\npart floor = box(8m, 10cm, 8m)\npart lamp = model(\"post.glb\") |> move(1m, 0m, 0m)\npart seats = model(\"stool.rz\") |> ring(n, 1.6m)\n");
}

fn told(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn make_counts_the_placed_models_and_says_they_were_not_checked() {
    let d = Desk::new("counts");
    cafe(&d);
    let o = d.reze(&["make", "s.rz", "-o", "s.glb"]);
    assert!(o.status.success(), "{}", told(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let v: Value = serde_json::from_str(out.lines().rfind(|l| l.starts_with('{')).unwrap()).unwrap();
    assert_eq!((&v["total_triangles"], &v["meshes"]), (&84.into(), &3.into()), "{v}");
    assert_eq!((&v["size"], &v["span"]), (&"8 1.05 8".into(), &"from -4 -0.05 -4 to 4 1 4".into()), "{v}");
    assert_eq!(v["check"]["models_not_checked"], 6, "{v}");
    assert!(v["heaviest"].to_string().contains("stool: 60 in 5 pieces"), "{v}");
    let said = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(said.contains("NOT CHECKED: 6 placed models (post, 5 x stool)"), "{said}");
    assert!(d.0.join("s.glb").exists());
}

#[test]
fn translated_and_turned_copies_use_the_same_geometry_in_their_own_places() {
    let d = Desk::new("turned-copies");
    d.write("corner.rz", "part long = box(2m,1m,40cm) |> move(1m,50cm,0m)\npart deep = box(40cm,1m,2m) |> move(0m,50cm,1m)\n");
    d.make("corner.rz", "corner.glb");
    let left = "part left = model(\"corner.glb\") |> move(-5m,0m,0m)";
    let right = "part right = model(\"corner.glb\") |> rotate_y(45deg) |> move(5m,0m,0m)";
    for (first, second) in [(left, right), (right, left)] {
        d.write("scene.rz", &format!("{first}\n{second}\n"));
        let o = d.reze(&["measure", "scene.rz"]);
        let text = told(&o);
        assert!(o.status.success(), "{text}");
        // The far corner of the local bounding box is empty. Turning that
        // single box would incorrectly put the farthest point at x = 7.8284.
        assert!(text.contains("from (-5.2, 0, -1.555635) to (6.555635, 1, 2)"), "{text}");
        assert!(text.contains("2 copies of a model 2.2 1 2.2"), "{text}");
        assert!(text.contains("48 triangles; turned"), "{text}");
    }
}

#[test]
fn measure_gives_the_box_of_every_placed_model() {
    let d = Desk::new("measure");
    cafe(&d);
    let o = d.reze(&["measure", "s.rz"]);
    let said = told(&o);
    assert!(o.status.success(), "{said}");
    for part in ["whole: size 8 1.05 8", "floor: size 8 0.1 8", "post: size 0.4 1 0.4; from (0.8, 0, -0.2)", "stool: 5 copies", "60 triangles"] {
        assert!(said.contains(part), "{part}\n{said}");
    }
    assert!(told(&d.reze(&["measure", "s.rz", "--part", "post"])).contains("size 0.4 1 0.4"));
    // questions the file headers can't answer
    for ask in [&["--at", "1", "0.5", "0"][..], &["--gap", "floor", "seats"]] {
        let o = d.reze(&[&["measure", "s.rz"], ask].concat());
        assert!(!o.status.success() && told(&o).contains("6 placed models"), "{}", told(&o));
    }
}

#[test]
fn different_model_files_with_the_same_basename_are_measured_separately() {
    let d = Desk::new("same-basename");
    for (folder, size) in [("left", "30cm,20cm,24mm"), ("right", "45cm,60cm,36mm")] {
        std::fs::create_dir_all(d.0.join(folder)).unwrap();
        d.write("source.rz", &format!("show box({size})\n"));
        d.make("source.rz", &format!("{folder}/door.glb"));
    }
    let left = "part left = model(\"left/door.glb\") |> move(-1m,0m,0m)";
    let right = "part right = model(\"right/door.glb\") |> move(1m,0m,0m)";
    d.write("pair.rz", &format!("{left}\n{right}\n"));
    let a = "left/door.glb: size 0.3 0.2 0.024";
    let b = "right/door.glb: size 0.45 0.6 0.036";
    for part in [None, Some("door"), Some("left"), Some("right_door_1"), Some("right/door.glb")] {
        let mut args = vec!["measure", "pair.rz"];
        if let Some(part) = part { args.extend(["--part", part]); }
        let o = d.reze(&args);
        let text = told(&o);
        let both = matches!(part, None | Some("door"));
        assert!(o.status.success(), "{text}");
        assert_eq!(text.contains(a), both || part == Some("left"), "{part:?}: {text}");
        assert_eq!(text.contains(b), both || part != Some("left"), "{part:?}: {text}");
    }
    d.write("row.rz", &format!("{left}\n{right}\npart extra = model(\"left/door.glb\")\n"));
    let text = told(&d.reze(&["measure", "row.rz"]));
    assert!(text.contains("left/door.glb: 2 copies of a model 0.3 0.2 0.024") && text.contains(b), "{text}");
    let o = d.reze(&["make", "row.rz", "-o", "row.glb"]);
    let text = told(&o);
    assert!(o.status.success() && text.contains("3 placed models (2 x left/door.glb, right/door.glb)"), "{text}");
    assert!(text.contains("left/door.glb: 24 in 2 pieces") && text.contains("right/door.glb: 12"), "{text}");
}

fn stops(d: &Desk, args: &[&str]) {
    let o = d.reze(args);
    let said = told(&o);
    assert!(!o.status.success(), "{args:?}\n{said}");
    assert!(said.contains("line 3") || said.contains("\"line\":3"), "{args:?}\n{said}");
    for part in ["6 placed models (post, 5 x stool)", "each model by itself", "post.glb, stool.rz"] {
        assert!(said.contains(part), "{args:?}: {part}\n{said}");
    }
    assert!(!said.contains("clean"), "{args:?}\n{said}");
}

#[test]
fn a_scene_of_models_only_is_made_and_measured_too() {
    let d = Desk::new("only");
    cafe(&d);
    d.write("o.rz", "# expect all: size y 1m\npart lamp = model(\"post.glb\") |> rotate_y(45deg)\n");
    let o = d.reze(&["make", "o.rz", "-o", "o.glb"]);
    let said = told(&o);
    assert!(o.status.success() && said.contains("NOT CHECKED: 1 placed model (post)") && said.contains("# expect lines can't see"), "{said}");
    assert!(!said.contains("clean"), "{said}");
    let said = told(&d.reze(&["measure", "o.rz"]));
    assert!(said.contains("whole: size 0.565685 1 0.565685") && said.contains("turned, so"), "{said}");
}

#[test]
fn check_stops_at_placed_models() {
    let d = Desk::new("check");
    cafe(&d);
    for more in [&[][..], &["--json"], &["--totals-only"]] {
        stops(&d, &[&["check", "s.rz"], more].concat());
    }
}

#[test]
fn ship_stops_at_placed_models() {
    let d = Desk::new("ship");
    cafe(&d);
    stops(&d, &["ship", "s.rz", "--for", "engine-a", "-o", "game"]);
    assert_eq!(std::fs::read_dir(d.0.join("game")).map_or(0, |f| f.count()), 0);
}

#[test]
fn vary_stops_at_placed_models() {
    let d = Desk::new("vary");
    cafe(&d);
    stops(&d, &["vary", "s.rz", "--set", "n=5,5.0", "--out", "all"]);
    assert_eq!(std::fs::read_dir(d.0.join("all")).map_or(0, |f| f.count()), 0);
}

#[test]
fn mask_stops_at_placed_models() {
    let d = Desk::new("mask");
    cafe(&d);
    stops(&d, &["mask", "s.rz", "stripe(12cm, \"up\", 1m)"]);
}

#[test]
fn other_commands_that_build_a_script_stop_too() {
    let d = Desk::new("others");
    cafe(&d);
    d.write("e.rz", "part lamp = model(\"post.glb\")\n# expect all: size y 1m\n");
    stops(&d, &["making", "s.rz"]);
    stops(&d, &["edit", "s.rz", "n", "5", "-o", "changed.rz"]);
    assert!(!d.0.join("changed.rz").exists());
    let o = d.reze(&["expect", "e.rz"]);
    assert!(!o.status.success() && told(&o).contains("each model by itself"), "{}", told(&o));
    // options of make that would reach the scene's own shapes only
    for option in [&["--lods", "4"][..], &["--optimize"], &["--quantize"], &["--compress"], &["--instancing"], &["--atlas", "1024"], &["--max-triangles", "50"]] {
        let o = d.reze(&[&["make", "s.rz", "-o", "s.glb", "--no-check"], option].concat());
        assert!(!o.status.success() && told(&o).contains(option[0]) && told(&o).contains("6 placed models"), "{option:?}\n{}", told(&o));
        assert!(!d.0.join("s.glb").exists());
    }
}

#[test]
fn a_model_loop_reuses_its_source_only_for_that_evaluation() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static BUILDS: AtomicUsize = AtomicUsize::new(0);
    let d = Desk::new("same-source");
    d.write("part.rz", "show box(30cm,20cm,24mm)\n");
    d.make("part.rz", "part.glb");
    // The other tests run the CLI in child processes. Count the calls made
    // by a single evaluation in this test process, including script models.
    reze_script::MODEL_BUILDER.set(|path| {
        BUILDS.fetch_add(1, Ordering::Relaxed);
        Ok(path.with_extension("glb"))
    }).unwrap();
    let scene = "part bank = for i in 0..16: model(\"part.rz\") |> move(i*1m,0m,0m)\n";
    for turn in 1..=2 {
        let made = reze_script::compile_in(scene, &[], &d.0).unwrap();
        assert_eq!(made.models.len(), 16);
        for (i, model) in made.models.iter().enumerate() {
            let node = made.commands.iter().find(|n| n["op"] == "create_node" && n["id"] == model.node).unwrap();
            assert_eq!(node["translation"][0].as_f64(), Some(i as f64));
        }
        assert_eq!(BUILDS.load(Ordering::Relaxed), turn);
    }
    // The same source line can ask for different files in consecutive turns.
    std::fs::copy(d.0.join("part.glb"), d.0.join("other.glb")).unwrap();
    let mixed = "part row = model(\"part.glb\") + model(\"other.glb\")\n";
    let made = reze_script::compile_in(mixed, &[], &d.0).unwrap();
    assert_eq!(made.models.iter().map(|m| m.asked.as_str()).collect::<Vec<_>>(), ["part.glb", "other.glb"]);
}

#[test]
fn a_picture_read_by_a_placed_model_builds_it_again_when_it_changes() {
    let d = Desk::new("picture");
    let draw = |c: [u8; 3]| std::fs::write(d.0.join("art.png"), reze_tex::png_enc::encode_rgb8_png(4, &c.repeat(16)).unwrap()).unwrap();
    // the picture is read by the threads that paint, not only by the one that runs the script
    d.write("sign.rz", "show box(1m,1m,10cm) |> texture(\"image\", 60cm, \"art.png\") |> wear(0.4)\n");
    d.write("scene.rz", "part a = model(\"sign.rz\")\n");
    let make = || {
        let o = d.reze(&["make", "scene.rz", "-o", "scene.glb", "--no-check"]);
        assert!(o.status.success(), "{}", told(&o));
        (told(&o).contains("building the model"), std::fs::read(d.0.join("scene.glb")).unwrap())
    };
    draw([200, 30, 30]);
    let (built, red) = make();
    assert!(built);
    assert!(!make().0, "nothing changed, yet the model was built again");
    draw([30, 30, 200]);
    let (built, blue) = make();
    assert!(built && blue != red, "a new picture was not seen");
    // back to red, whose maps are kept from before: the picture still counts as read
    draw([200, 30, 30]);
    assert!(make().0, "the old picture was not seen");
    draw([30, 200, 30]);
    let (built, green) = make();
    assert!(built && green != red && green != blue, "a picture was not noted when its maps were kept");
}

/// No output of a scene may replace a file one of its placed models comes from or reads,
/// whether the model is built on this run or taken from the cache.
#[test]
fn no_output_replaces_what_a_placed_model_is_made_from() {
    let d = Desk::new("guard");
    let mut pic = reze_eyes::image::Img::new(8, 8, [128, 96, 64, 255]);
    pic.px[0] = [0, 0, 0, 255];
    pic.save(&d.0.join("skin.png")).unwrap();
    d.write("seat.rz", "show box(20cm, 20cm, 20cm)\n");
    d.make("seat.rz", "seat.glb");
    d.write("bench.rz", "part a = import(\"seat.glb\")\npart b = box(1m, 1m, 1m) |> move(2m, 0m, 0m) |> paint(\"#808080\") |> decal(\"skin.png\", 12cm, \"front\")\nshow a\nshow b\n");
    d.make("bench.rz", "bench.glb");
    d.write("placed_glb.rz", "part a = model(\"bench.glb\")\n");
    d.write("placed_rz.rz", "part a = model(\"bench.rz\")\n");
    d.make("placed_rz.rz", "warm.glb");
    let files = ["seat.rz", "seat.glb", "bench.rz", "bench.glb", "skin.png", "placed_glb.rz", "placed_rz.rz"];
    let read = || files.map(|f| std::fs::read(d.0.join(f)).unwrap());
    let before = read();
    let mut wrong = Vec::new();
    for extra in [&[][..], &["--no-cache"]] {
        for (scene, outputs) in [
            ("placed_glb.rz", &["-o", "bench.glb"][..]),
            ("placed_glb.rz", &["-o", "./bench.glb"]),
            ("placed_rz.rz", &["-o", "seat.glb"]),
            ("placed_rz.rz", &["-o", "bench.rz"]),
            ("placed_rz.rz", &["-o", "fine.glb", "--sheet", "skin.png"]),
            ("placed_glb.rz", &["-o", "fine.glb", "--emit", "bench.glb"]),
            ("placed_rz.rz", &["-o", "fine.glb", "--emit", "skin.png"]),
        ] {
            let args: Vec<&str> = ["make", scene, "--no-check"].iter().chain(outputs).chain(extra)
                .filter(|a| !(**a == "--no-check" && outputs.contains(&"--sheet"))).copied().collect();
            let o = d.reze(&args);
            if o.status.success() || read() != before {
                wrong.push(format!("{args:?}: worked={} {}", o.status.success(), String::from_utf8_lossy(&o.stderr)));
                for (f, old) in files.iter().zip(&before) {
                    std::fs::write(d.0.join(f), old).unwrap();
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
