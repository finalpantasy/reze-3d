mod common;
#[path = "common/models.rs"]
mod models;

use common::*;
use models::*;
use reze_judge::{judge, spec};

fn lines(scene: &Scene, task: &str) -> Vec<String> {
    judge(&scene.glb(), &spec::find(task).unwrap()).fails.iter().map(|f| f.to_string()).collect()
}

fn passes(scene: &Scene, task: &str) {
    let got = lines(scene, task);
    assert!(got.is_empty(), "{task} should pass:\n{}", got.join("\n"));
}

/// The broken copy must produce a line for this check that names the place.
fn fails(scene: Scene, task: &str, check: &str, place: &str) {
    let got = lines(&scene, task);
    let head = format!("FAIL {check}: measured ");
    assert!(
        got.iter().any(|l| l.starts_with(&head) && l.contains(", allowed ") && l.contains(", at ") && l.contains(place)),
        "{task} {check} ({place}) missing in:\n{}",
        got.join("\n")
    );
}

fn edit(base: &Scene, f: impl FnOnce(&mut Scene)) -> Scene {
    let mut s = base.clone();
    f(&mut s);
    s
}

fn shift(s: &mut Scene, node: &str, d: [f32; 3]) {
    let t = &mut s.get(node).t;
    (0..3).for_each(|k| t[k] += d[k]);
}

fn stretch(s: &mut Scene, node: &str, axis: usize, k: f32) {
    s.get(node).prims.iter_mut().for_each(|p| p.v.iter_mut().for_each(|v| v[axis] *= k));
}

/// Move a node's pivot without moving its shape.
fn repivot(s: &mut Scene, node: &str, d: [f32; 3]) {
    shift(s, node, d);
    s.get(node).prims.iter_mut().for_each(|p| p.v.iter_mut().for_each(|v| (0..3).for_each(|k| v[k] -= d[k])));
}

#[test]
fn truck_passes_and_each_broken_copy_fails() {
    let good = truck(32);
    passes(&good, "task01");
    let t = |check: &str, place: &str, s: Scene| fails(s, "task01", check, place);
    t("C1", "cab", edit(&good, |s| s.get("cab").prims[0].t[0].swap(1, 2)));
    t("C2", "whole model", edit(&good, |s| stretch(s, "cargo_box", 1, 1.1)));
    t("C3", "mirror_r", edit(&good, |s| s.get("mirror_r").name = "mirror_right".into()));
    t("C4", "image 0", edit(&good, |s| s.images[0] = png_of(2048, 2048, |_, _| 1)));
    t("C5", "headlight_l", edit(&good, |s| shift(s, "headlight_l", [0.0, 0.0, 0.01])));
    t("C6", "chassis", edit(&good, |s| s.mats[TEXTURED].normal = false));
    t("C7", "wheel_3", edit(&good, |s| *s.channel_mut("drive", "wheel_3") = turn("wheel_3", 0, 2.0, 8, |f| 300.0 * f)));
    t("C8", "rear_door_l against cargo_box", edit(&good, |s| *s.channel_mut("doors", "rear_door_l") = turn("rear_door_l", 1, 3.0, 12, |f| 250.0 * f)));
    t("C9", "wheel_2", edit(&good, |s| repivot(s, "wheel_2", [0.0, 0.02, 0.0])));
    t("X-wheel-radius", "wheel_1", edit(&good, |s| {
        stretch(s, "wheel_1", 1, 0.94);
        stretch(s, "wheel_1", 2, 0.94);
    }));
    t("X-front-axle", "wheel_", edit(&good, |s| {
        shift(s, "wheel_1", [0.0, 0.0, -0.1]);
        shift(s, "wheel_2", [0.0, 0.0, -0.1]);
    }));
    t("X-cab-windows", "cab, door_l", edit(&good, |s| s.mats[GLASS].blend = false));
}

#[test]
fn building_passes_and_each_broken_copy_fails() {
    let good = building(Building::default());
    passes(&good, "task02");
    let t = |check: &str, place: &str, s: Scene| fails(s, "task02", check, place);
    t("C1", "roof", edit(&good, |s| s.get("roof").prims[0].v[0][0] = f32::NAN));
    t("C2", "whole model", edit(&good, |s| stretch(s, "chimney", 1, 1.05)));
    t("C3", "window_15", edit(&good, |s| s.part("window_15", None, [0.0; 3], vec![bx([0.0, 9.0, 3.7], [0.1, 9.1, 3.71], GLASS)])));
    t("C4", "image 1", edit(&good, |s| s.images[1] = png_of(12, 12, |_, _| 1)));
    t("C5", "sign", edit(&good, |s| shift(s, "sign", [0.0, 0.0, 0.02])));
    t("C6", "walls", edit(&good, |s| s.mats[TEXTURED].orm = false));
    t("C7", "door_side", edit(&good, |s| s.clips[0].1.retain(|c| c.node != "door_side")));
    t("C8", "door_shop against walls", building(Building { door_width: 1.1, ..Default::default() }));
    t("C9", "door_shop", edit(&good, |s| repivot(s, "door_shop", [0.5, 0.0, 0.0])));
    t("X-windows", "window_1", building(Building { recess: 0.05, ..Default::default() }));
    // a board on the awning that covers the first window
    t("X-windows", "window_1 from outside", edit(&good, |s| s.get("awning").prims.push(bx([-4.0, 2.9, 3.9], [-3.2, 5.2, 3.95], PLAIN))));
    t("X-floor-height", "window rows", building(Building { upper_row: 7.8, ..Default::default() }));
    t("X-doors-inward", "door_side", edit(&good, |s| *s.channel_mut("open", "door_side") = turn("door_side", 1, 2.0, 8, |f| -90.0 * f)));
}

#[test]
fn reel_passes_and_each_broken_copy_fails() {
    let good = reel(Reel::default());
    passes(&good, "task05");
    let t = |check: &str, place: &str, s: Scene| fails(s, "task05", check, place);
    t("C1", "foot", edit(&good, |s| s.get("foot").prims[0].t.push([0, 0, 1])));
    t("C2", "whole model", edit(&good, |s| stretch(s, "body", 2, 1.1)));
    t("C3", "drag_knob", edit(&good, |s| s.get("drag_knob").name = "knob2".into()));
    t("C4", "image list", edit(&good, |s| {
        // two more color images, each on its own material
        let extra = s.images[0].clone();
        s.images.extend([extra.clone(), extra]);
        s.images[1] = s.images[0].clone();
    }));
    t("C5", "knob", edit(&good, |s| shift(s, "knob", [0.004, 0.0, 0.0])));
    t("C6", "body", edit(&good, |s| s.get("body").prims[0].uv.clear()));
    t("C7", "clip cast_open", edit(&good, |s| *s.channel_mut("cast_open", "bail") = turn("bail", 0, 0.5, 8, |f| 90.0 * f)));
    t("C8", "rotor against body", edit(&good, |s| s.get("rotor").prims[0].v.iter_mut().for_each(|v| v[2] -= 0.003)));
    t("C9", "foot", edit(&good, |s| repivot(s, "foot", [0.0, 0.02, 0.0])));
    t("X-turn-ratio", "rotor to handle", reel(Reel { rotor_turns: 8.0, ..Default::default() }));
    t("X-spool-clear", "spool to rotor", reel(Reel { slide: 0.013, ..Default::default() }));
    t("X-windings", "line", reel(Reel { windings: 20, ..Default::default() }));
}

#[test]
fn fish_passes_and_each_broken_copy_fails() {
    let good = fish(Fish::default());
    passes(&good, "task07");
    let t = |check: &str, place: &str, s: Scene| fails(s, "task07", check, place);
    t("C1", "body", edit(&good, |s| s.get("body").prims[0].t[100].swap(1, 2)));
    t("C2", "whole model", edit(&good, |s| stretch(s, "fin_dorsal", 1, 1.1)));
    t("C3", "fin_anal", edit(&good, |s| s.get("fin_anal").name = "fin_back".into()));
    t("C4", "largest part body", fish(Fish { rings: 300, ..Default::default() }));
    t("C5", "eye_l", edit(&good, |s| shift(s, "eye_l", [0.02, 0.0, 0.0])));
    t("C6", "body", edit(&good, |s| s.mats[TEXTURED].normal = false));
    t("C7", "loop seam", edit(&good, |s| s.channel_mut("swim", "spine_9").keys.last_mut().unwrap().1[0] += 0.01));
    t("C10", "body, vertex", edit(&good, |s| s.get("body").prims[0].weights[7] = [0.9, 0.0, 0.0, 0.0]));
    t("X-body", "body", edit(&good, |s| {
        s.get("body").prims[0].t.pop();
    }));
    t("X-fins", "fin_tail", edit(&good, |s| {
        s.get("fin_tail").prims[0].t.pop();
    }));
    t("X-color", "body", edit(&good, |s| s.images[0] = png_of(16, 16, |_, _| 120)));
    t("X-spine", "clip swim", fish(Fish { animated_joints: 5, ..Default::default() }));
    t("X-swim", "body", fish(Fish { wave_sign: -1.0, ..Default::default() }));
    t("X-jaw", "jaw", fish(Fish { jaw: 10.0, ..Default::default() }));
}

#[test]
fn sixty_thousand_triangles_with_three_clips_under_five_seconds() {
    let mut scene = truck(2500);
    for i in 1..=6 {
        scene.channel("idle", turn(&format!("wheel_{i}"), 0, 1.0, 8, |f| 360.0 * f));
    }
    let mut task = spec::find("task01").unwrap();
    task.triangles = 61000;
    task.clip.push(toml::from_str("name = \"idle\"\nloop = true").unwrap());
    let glb = scene.glb();
    let triangles: usize = scene.nodes.iter().flat_map(|n| &n.prims).map(|p| p.t.len()).sum();
    let started = std::time::Instant::now();
    let report = judge(&glb, &task);
    let secs = started.elapsed().as_secs_f64();
    println!("{triangles} triangles, 3 clips, {secs:.2} s, {} bytes", glb.len());
    assert!(triangles >= 60000, "{triangles}");
    assert!(report.fails.is_empty(), "{}", report.fails.iter().map(|f| f.to_string()).collect::<Vec<_>>().join("\n"));
    assert!(secs < 5.0, "{secs:.2} s");
}

#[test]
fn jpeg_pictures_count_like_png_pictures() {
    let jpeg = |px: u16| {
        let mut out = Vec::new();
        let rgb = [90u8, 120, 200].repeat(usize::from(px) * usize::from(px));
        jpeg_encoder::Encoder::new(&mut out, 90).encode(&rgb, px, px, jpeg_encoder::ColorType::Rgb).unwrap();
        out
    };
    let good = edit(&truck(32), |s| s.images.iter_mut().for_each(|i| *i = jpeg(512)));
    passes(&good, "task01");
    fails(edit(&good, |s| s.images[0] = jpeg(2048)), "task01", "C4", "image 0");
    fails(edit(&good, |s| s.images[1] = jpeg(300)), "task01", "C4", "image 1");
    fails(edit(&good, |s| s.images[2].truncate(400)), "task01", "C4", "image 2");
}

#[test]
fn every_built_in_task_parses_and_an_empty_file_fails_them_all() {
    let empty = Scene::new().glb();
    for (name, _) in spec::TASKS {
        let task = spec::find(name).unwrap();
        let report = judge(&empty, &task);
        assert!(!report.fails.is_empty(), "{name}");
        assert!(!report.fails.iter().any(|f| f.measured.contains("unknown rule")), "{name}");
    }
    assert!(judge(b"not a glb", &spec::find("truck").unwrap()).fails[0].check == "C1");
}

#[test]
fn blind_sides_are_shuffled() {
    let left: Vec<bool> = (0..64).map(|i| reze_judge::sheet::a_is_left(7, i)).collect();
    assert!(left.iter().any(|&x| x) && left.iter().any(|&x| !x));
}

/// Writes the passing models to REZE_JUDGE_DUMP, to look at them or try the command line.
#[test]
fn dump_models() {
    let Ok(dir) = std::env::var("REZE_JUDGE_DUMP") else { return };
    for (name, scene) in [("truck", truck(32)), ("building", building(Building::default())), ("reel", reel(Reel::default())), ("fish", fish(Fish::default()))] {
        std::fs::write(format!("{dir}/{name}.glb"), scene.glb()).unwrap();
    }
}

/// Real lamps must reach the wall; a glowing ball is not one. The file size is measured too.
#[test]
fn lamps_and_file_size() {
    let mut s = Scene::new();
    s.part("wall", None, [0.0; 3], vec![bx([-2.0, 0.0, -0.1], [2.0, 3.0, 0.1], PLAIN)]);
    s.node("lamp", None, [0.0, 2.5, 0.5], vec![]);
    let plain = s.glb();
    // the lamp on its node: shines along -z, onto the wall
    let with = |light: &str| {
        let len = u32::from_le_bytes(plain[12..16].try_into().unwrap()) as usize;
        let mut j: serde_json::Value = serde_json::from_slice(&plain[20..20 + len]).unwrap();
        let k = j["nodes"].as_array().unwrap().iter().position(|n| n["name"] == "lamp").unwrap();
        j["nodes"][k]["extensions"] = serde_json::json!({"KHR_lights_punctual": {"light": 0}});
        j["extensions"] = serde_json::json!({"KHR_lights_punctual": {"lights": [serde_json::from_str::<serde_json::Value>(light).unwrap()]}});
        let mut text = serde_json::to_vec(&j).unwrap();
        text.resize(text.len().next_multiple_of(4), b' ');
        let mut out = plain[..8].to_vec();
        out.extend(((20 + text.len() + plain.len() - 20 - len) as u32).to_le_bytes());
        out.extend((text.len() as u32).to_le_bytes());
        out.extend(&plain[16..20]);
        out.extend(text);
        out.extend(&plain[20 + len..]);
        out
    };
    let task = |max_mb: f64| {
        let text = format!("task = 900\nname = \"wall\"\nsize = [4.0, 3.0, 0.2]\ntriangles = 100\nimage_sizes = []\nparts = []\nchecks = []\n[[x]]\nid = \"X-lamps\"\nkind = \"lamps\"\nb = \"wall\"\nmin = 1\nmax = 1.5\n[[x]]\nid = \"X-size\"\nkind = \"file_mb\"\nmax = {max_mb}\n");
        toml::from_str::<spec::Spec>(&text).unwrap()
    };
    let got = |glb: &[u8], mb: f64| judge(glb, &task(mb)).fails.iter().map(|f| f.to_string()).collect::<Vec<_>>().join("\n");
    let spot = r#"{"type":"spot","intensity":300,"spot":{"outerConeAngle":0.5}}"#;
    assert_eq!(got(&with(spot), 1.0), "");
    assert!(got(&plain, 1.0).contains("X-lamps"));
    assert!(got(&with(r#"{"type":"point","intensity":300,"range":0.1}"#), 1.0).contains("X-lamps"), "too short a reach");
    assert!(got(&with(r#"{"type":"directional","intensity":3}"#), 1.0).contains("X-lamps"), "a sun is not a lamp");
    assert!(got(&with(spot), 0.0001).contains("X-size"));
}

#[test]
fn posed_centers_match_tree_and_exclude_unused_vertices() {
    use reze_judge::{checks::{centers, Ctx}, model};
    let mut scene = Scene::new();
    let mut probe = bx([-0.01, -0.02, -0.03], [0.01, 0.02, 0.03], PLAIN);
    probe.v.push([10.0, 20.0, 40.0]);
    if !probe.uv.is_empty() {
        probe.uv.push([0.0, 0.0]);
    }
    scene.part("probe", None, [0.0; 3], vec![probe]);
    scene.channel("reflect", Channel {
        node: "probe".into(),
        path: "scale",
        keys: vec![(0.0, vec![-1.0, 1.0, 1.0]), (1.0, vec![-2.0, 1.0, 1.0])],
    });
    let model = model::load(&scene.glb()).unwrap();
    let spec = spec::find("task01").unwrap();
    let ctx = Ctx::new(&model, &spec);
    let clip = model.clip("reflect").unwrap();
    let times = [0.0, 0.37, 1.0];
    let bits = |v: glam::DVec3| v.to_array().map(f64::to_bits);
    for part in ["probe", "absent"] {
        for (t, got) in times.iter().zip(centers(&ctx, clip, part, &times)) {
            let world = model.pose(Some(clip), *t);
            assert_eq!(bits(got), bits(ctx.mesh(part, &world).bb().center()), "{part} t={t}");
            if part == "probe" {
                assert!(got.length() < 1e-10);
            }
        }
    }

    let scene = fish(Fish::default());
    let model = model::load(&scene.glb()).unwrap();
    let spec = spec::find("task07").unwrap();
    let ctx = Ctx::new(&model, &spec);
    let clip = model.clip("swim").unwrap();
    for (t, got) in times.iter().zip(centers(&ctx, clip, "body", &times)) {
        let world = model.pose(Some(clip), *t);
        assert_eq!(bits(got), bits(ctx.mesh("body", &world).bb().center()), "skinned t={t}");
    }
}

#[test]
fn posed_loop_seam_checks_vertices_after_node_tolerance() {
    let task: spec::Spec = toml::from_str(r#"
task = 900
name = "seam"
size = [1.0, 1.0, 1.0]
triangles = 100
image_sizes = []
parts = ["probe"]
checks = ["C7"]
[[clip]]
name = "loop"
loop = true
"#).unwrap();
    let make = |unused: bool, angle: f32| {
        let mut scene = Scene::new();
        let mut probe = bx([-0.01; 3], [0.01; 3], PLAIN);
        if unused {
            probe.v.push([2.0, 0.0, 0.0]);
            if !probe.uv.is_empty() {
                probe.uv.push([0.0, 0.0]);
            }
        }
        scene.part("probe", None, [0.0; 3], vec![probe]);
        scene.channel("loop", turn("probe", 2, 1.0, 2, |f| angle * f));
        judge(&scene.glb(), &task).fails
    };
    assert!(make(false, 0.5).is_empty());
    assert!(make(true, 0.0).is_empty());
    let fails = make(true, 0.5);
    assert_eq!(fails.len(), 1);
    assert_eq!(fails[0].check, "C7");
    assert_eq!(fails[0].at, "clip loop loop seam, part probe");
    assert!(fails[0].measured.starts_with("a vertex "), "{}", fails[0]);
}

#[test]
fn sweep_keeps_a_collision_between_the_fixed_samples_and_their_midpoint() {
    // The moving box travels 100 mm per interval. A small obstacle 25 mm
    // into the first interval misses both endpoints and the midpoint.
    let mut scene = Scene::new();
    let mut car = bx([-0.004; 3], [0.004; 3], PLAIN);
    car.v.push([4., 0., 0.]); // unreferenced, must not act as a contact point
    car.uv.push([0., 0.]);
    scene.part("car", None, [0.; 3], vec![car]);
    scene.part("stop", None, [0.; 3], vec![bx([0.018, -0.007, -0.007], [0.032, 0.007, 0.007], PLAIN)]);
    scene.channel("pass", slide("car", 1., 1, |f| [2.4 * f, 0., 0.]));
    for (a, b) in [("car", "stop"), ("stop", "car")] {
        let task = toml::from_str(&format!(r#"
task = 900
name = "sweep"
size = [1.0, 1.0, 1.0]
triangles = 100
image_sizes = []
parts = ["car", "stop"]
checks = ["C8"]
[[clip]]
name = "pass"
[[pair]]
a = "{a}"
b = "{b}"
"#)).unwrap();
        let report = judge(&scene.glb(), &task);
        let failures: Vec<_> = report.fails.iter().map(ToString::to_string).collect();
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert!(failures[0].contains(&format!("{a} against {b}, clip pass at 0.010 s")), "{failures:?}");
        let clear = edit(&scene, |s| shift(s, "stop", [0., 0.025, 0.]));
        assert!(judge(&clear.glb(), &task).fails.is_empty());
    }
}
