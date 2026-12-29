//! Scripts to finished, playing creatures.

use reze_creature::check::Body;
use reze_scene::SceneStore;
use serde_json::Value;

fn make(script: &str, name: &str) -> Vec<u8> {
    let mut store = SceneStore::new();
    let path = std::env::temp_dir().join(format!("reze_creature_{}_{name}.glb", std::process::id()));
    for c in reze_script::compile(script, &[]).unwrap() {
        let r = store.apply(serde_json::from_value(c.clone()).unwrap());
        assert!(r.ok, "{}: {:?}", c["op"], r.message);
    }
    let r = store.apply(serde_json::from_value(serde_json::json!({"op": "export_glb", "path": path})).unwrap());
    assert!(r.ok, "{:?}", r.message);
    let bytes = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    bytes
}
fn clip<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["clips"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap()
}

const TABLE: &str = r#"
fn post(x, z) = lathe(12, 0cm,0cm, 3cm,0cm, 3cm,6cm, 3cm,12cm, 3cm,18cm, 3cm,24cm, 3cm,30cm, 3cm,36cm, 0cm,36cm) |> move(x, 0cm, z)
show (box(24cm, 12cm, 60cm, 8) |> move(0cm, 40cm, 0cm)) + (post(8cm, 20cm) + post(8cm, -20cm) |> mirror("x"))
skeleton t {
  chain spine 3 = [0cm, 40cm, -26cm] [0cm, 40cm, 26cm]
  both leg hind on spine = [8cm, 38cm, -20cm] [8cm, 20cm, -18.6cm] [8cm, 2cm, -20cm]
  both leg fore on spine = [8cm, 38cm, 20cm] [8cm, 20cm, 18.6cm] [8cm, 2cm, 20cm]
}
warp swell(a) = [x*(1 + a), y, z]
morph fat = swell(0.2)
clip walk 1s = walk(stride: 14cm) + key(fat, to: 1)
clip rest 2s = idle()
"#;

#[test]
fn a_walking_table_keeps_its_skin_and_feet() {
    let glb = make(TABLE, "table");
    assert_eq!(glb, make(TABLE, "again"), "the same script gives the same file");
    let r = Body::load(&glb).unwrap().check();
    assert!(r["weight_sum_error"].as_f64().unwrap() < 1e-5, "{r}");
    assert!(r["most_influences"].as_u64().unwrap() <= 4);
    let walk = clip(&r, "walk");
    assert_eq!(walk["loop_seam_mm"], 0.0);
    assert_eq!(walk["ground_speed_mps"], 0.14);
    assert!(walk["tear_mm"].as_f64().unwrap() < 0.01, "{r}");
    assert_eq!(clip(&r, "rest")["ground_speed_mps"], 0.0);
    assert!(clip(&r, "rest")["foot_slide_mm"].as_f64().unwrap() < 5.0, "{r}");
}

#[test]
fn shape_keys_reach_the_file() {
    let g = reze_creature::glb::Glb::parse(&make(TABLE, "keys")).unwrap();
    let mesh = &g.root["meshes"][0];
    assert_eq!(mesh["extras"]["targetNames"][0], "fat");
    let target = mesh["primitives"][0]["targets"][0]["POSITION"].as_u64().unwrap() as usize;
    let place = mesh["primitives"][0]["attributes"]["POSITION"].as_u64().unwrap() as usize;
    let (d, p) = (g.numbers(target).unwrap().0, g.numbers(place).unwrap().0);
    assert_eq!(d.len(), p.len());
    for (d, p) in d.chunks(3).zip(p.chunks(3)) {
        assert!((d[0] - 0.2 * p[0]).abs() < 1e-6 && d[1].abs() < 1e-6 && d[2].abs() < 1e-6);
    }
    let paths: Vec<&str> = g.root["animations"][0]["channels"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["target"]["path"].as_str())
        .collect();
    assert!(paths.contains(&"weights"));
}

#[test]
fn script_mistakes_name_the_line() {
    let e = |s: &str| reze_script::compile(s, &[]).unwrap_err();
    assert!(e("show box(1m,1m,1m)\nskeleton a {\n  chain b = [0m,0m,0m]\n}").starts_with("line 3: chain 'b' needs 2"));
    assert!(e("show box(1m,1m,1m)\nclip a 1s = walk()").starts_with("line 2: a clip needs a skeleton"));
    let rig = "show box(1m,1m,1m)\nskeleton a { chain b 3 = [0m,0m,40cm] [0m,0m,-40cm] }\n";
    assert!(e(&format!("{rig}clip c 1s = hop()")).starts_with("line 3: I don't know the motion 'hop'"));
    assert!(e(&format!("{rig}clip c 1s = walk()")).contains("walk needs legs"));
    assert!(e(&format!("{rig}clip c 1s = swim(b, swing: 3)")).contains("a length such as 5cm"));
    assert!(e(&format!("{rig}clip c 1s = key(smile)")).contains("no morph 'smile'"));
}

const HOUND: &str = r#"
fn post(x, z) = lathe(12, 0cm,0cm, 2.4cm,0cm, 2.4cm,2cm, 2.4cm,6cm, 2.4cm,12cm, 2.4cm,18cm, 2.4cm,24cm, 2.4cm,30cm, 2.4cm,36cm, 0cm,36cm) |> move(x, 0cm, z)
show (box(24cm, 12cm, 60cm, 8) |> move(0cm, 40cm, 0cm)) + (post(8cm, 20cm) + post(8cm, -20cm) |> mirror("x"))
skeleton t {
  chain spine 3 = [0cm, 40cm, -26cm] [0cm, 40cm, 26cm]
  both leg hind on spine = [8cm, 38cm, -20cm] [8cm, 20cm, -17cm] [8cm, 5cm, -20cm] [8cm, 1cm, -19cm] [8cm, 1cm, -17.6cm]
  both leg fore on spine = [8cm, 38cm, 20cm] [8cm, 20cm, 23cm] [8cm, 5cm, 20cm] [8cm, 1cm, 21cm] [8cm, 1cm, 22.4cm]
}
clip sit 1.2s once = plant() + pose(root, at: 0.8s, up: 16deg, y: -14cm)
clip round 1.6s once = turn(spine, left: 90deg)
clip walk 1s = walk(stride: 14cm)
clip glance 1s = play(walk) + look(spine_3, left: 12deg, start: 0.2s, stop: 0.8s)
@{"op":"update_clip","id":"walk","duration_s":1}
"#;

#[test]
fn a_sit_and_a_turn_on_the_spot_hold_their_feet_in_the_file() {
    let mut script = HOUND.lines().filter(|l| !l.starts_with('@')).collect::<Vec<_>>().join("\n");
    script.push('\n');
    let glb = make(&script, "hound");
    let r = Body::load(&glb).unwrap().check();
    println!("{r:#}");
    assert!(clip(&r, "sit")["foot_slide_mm"].as_f64().unwrap() < 5.0, "{r:#}");
    assert!(clip(&r, "round")["foot_slide_mm"].as_f64().unwrap() < 5.0, "{r:#}");
    assert_eq!(clip(&r, "glance")["ground_speed_mps"], 0.14);
    assert!(clip(&r, "glance")["foot_slide_mm"].as_f64().unwrap() < 5.0, "{r:#}");
    let g = reze_creature::glb::Glb::parse(&glb).unwrap();
    let a = g.list("animations").iter().find(|a| a["name"] == "round").unwrap();
    assert_eq!(a["extras"]["loop"], false);
    assert_eq!(a["extras"]["end_turn_deg"], 90.0);
}

#[test]
fn raw_lines_below_a_skeleton_run_after_it() {
    let ops = |s: &str| -> Vec<String> {
        reze_script::compile(s, &[]).unwrap().iter().map(|c| c["op"].as_str().unwrap_or("").to_string()).collect()
    };
    let all = ops(HOUND);
    let at = |w: &str| all.iter().position(|o| o == w).unwrap();
    assert!(at("update_clip") > at("create_skeleton") && at("update_clip") > at("create_clip"), "{all:?}");
}

const EEL: &str = r#"
show box(4cm, 6cm, 40cm, 14)
skeleton f { chain spine 9 = [0cm,0cm,19cm] [0cm,0cm,-19cm] }
clip swim 1s = swim(spine)
clip dart 1.4s once = start(spine, left: 80deg, dash: 30cm, stop: 0.6s) + swim(spine, times: 2, start: 0.5s)
clip ripple 1s = bend(spine, left: 60deg) + drive(spine_9, up: 10deg*sin(t*360deg))
"#;

#[test]
fn a_fish_darts_to_a_new_heading() {
    let r = Body::load(&make(EEL, "eel")).unwrap().check();
    assert_eq!(r["ok"], true, "{r:#}");
    assert_eq!(clip(&r, "dart")["plays_once"], true);
    let e = reze_script::compile(&EEL.replace("1.4s once", "1.4s"), &[]).unwrap_err();
    assert!(e.starts_with("line 5: ") && e.contains("write once"), "{e}");
}
