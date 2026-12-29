//! Faults found by building five whole models: each test failed before its fix.

use glam::{DMat4, DQuat, DVec3};
use reze_geom::{eval_geom_op, modify::is_watertight};
use reze_ops::GeomOp;
use reze_protocol::parse_wire_request;
use reze_scene::SceneStore;
use reze_types::MeshData;
use serde_json::Value;

fn run(src: &str) -> Vec<Value> {
    reze_script::compile(src, &[]).unwrap_or_else(|e| panic!("{e}\n{src}"))
}
fn error(src: &str) -> String {
    reze_script::compile(src, &[]).expect_err(src)
}

/// The script as the engine builds it.
fn scene(src: &str) -> SceneStore {
    let mut store = SceneStore::new();
    for c in run(src) {
        let r = store.apply_wire(parse_wire_request(&c.to_string()).unwrap());
        assert!(r.ok, "{c}: {:?}", r.message);
    }
    store
}

fn world(s: &SceneStore, id: &str) -> DMat4 {
    let n = &s.state.nodes[id];
    let m = DMat4::from_scale_rotation_translation(
        DVec3::from_array(n.scale),
        DQuat::from_array(n.rotation),
        DVec3::from_array(n.translation),
    );
    n.parent.as_ref().map_or(m, |p| world(s, p) * m)
}

/// Middle of a part's surface in the scene.
fn middle(s: &SceneStore, part: &str) -> DVec3 {
    let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
    for (id, n) in s.state.nodes.iter().filter(|(_, n)| n.parent.as_deref() == Some(part)) {
        let Some(mesh) = &n.mesh_id else { continue };
        let m = world(s, id);
        for p in &s.state.meshes[mesh].data.positions {
            let p = m.transform_point3(DVec3::from_array(p.map(f64::from)));
            (lo, hi) = (lo.min(p), hi.max(p));
        }
    }
    (lo + hi) / 2.0
}

fn at(p: DVec3, x: f64, y: f64, z: f64) {
    assert!(p.distance(DVec3::new(x, y, z)) < 1e-5, "{p} is not ({x}, {y}, {z})");
}

// ---------- 1: parts on parts ----------

#[test]
fn a_part_on_a_part_stays_where_it_is_drawn() {
    // the five fault scripts
    let reel = scene("part a at (0m,10cm,0m) = box(2cm,2cm,2cm) |> move(0m,10cm,0m)\npart b at (0m,20cm,0m) on a = box(2cm,2cm,2cm) |> move(0m,20cm,0m)");
    at(middle(&reel, "b"), 0.0, 0.2, 0.0);
    let shop = scene("part post at (0m,1m,0m) = box(1m,2m,1m) |> move(0m,1m,0m)\npart cap at (0m,2m,0m) on post = box(1m,1m,1m) |> move(0m,2.5m,0m)");
    at(middle(&shop, "cap"), 0.0, 2.5, 0.0);
    let train = scene("part a at (0m,1m,0m) = box(10cm,10cm,10cm) |> move(0m,1m,0m)\npart b at (0m,1m,0m) on a = box(20cm,10cm,10cm) |> move(0m,1m,0m)");
    at(middle(&train, "b"), 0.0, 1.0, 0.0);
    let truck = scene("part door at (0.55m,0.5m,0.5m) = box(4cm,0.8m,0.8m) |> move(0.55m,0.5m,0.1m)\npart knob at (0.6m,0.5m,-0.2m) on door = box(6cm,6cm,6cm) |> move(0.59m,0.5m,-0.2m)");
    at(middle(&truck, "knob"), 0.59, 0.5, -0.2);
    let plane = scene("part a at (2m,1m,0m) = box(1m,1m,1m) |> move(2m,1m,0m)\npart b at (2m,2m,0m) on a = box(20cm,20cm,20cm) |> move(2m,2m,0m)");
    at(middle(&plane, "b"), 2.0, 2.0, 0.0);
    // three deep, and the pivot itself
    let deep = scene("part a at (1m,0m,0m) = box(1m,1m,1m)\npart b at (1m,1m,0m) on a = box(1m,1m,1m)\npart c at (3m,1m,2m) on b = box(1m,1m,1m) |> move(3m,1m,2m)");
    at(middle(&deep, "c"), 3.0, 1.0, 2.0);
    at(world(&deep, "c").transform_point3(DVec3::ZERO), 3.0, 1.0, 2.0);
}

#[test]
fn a_turned_parent_carries_its_parts_about_its_own_point() {
    // a handle 1 m along a door hinged at x = 2 m; the door turned a quarter about y
    let turn = r#"@ {"op":"transform_node","id":"door","rotation":[0,0.7071067811865476,0,0.7071067811865476]}"#;
    let door = "part door at (2m,1m,0m) = box(1m,2m,4cm) |> move(2.5m,1m,0m)";
    let knob = "part knob at (3m,1m,0m) on door = box(6cm,6cm,6cm) |> move(3m,1m,0m)";
    for src in [format!("{door}\n{knob}\n{turn}"), format!("{door}\n{turn}\n{knob}")] {
        let s = scene(&src);
        at(middle(&s, "door"), 2.0, 1.0, -0.5);
        at(middle(&s, "knob"), 2.0, 1.0, -1.0);
    }
}

// ---------- 2: turning keys ----------

#[test]
fn axis_and_angle_keys_work_on_a_rotation_track() {
    let clip = |keys: &str| {
        let s = scene(&format!("part w = box(10cm,10cm,10cm)\n@ {{\"op\":\"create_clip\",\"id\":\"c\",\"duration_s\":1,\"tracks\":[{{\"node_id\":\"w\",\"path\":\"rotation\",\"keyframes\":[{keys}]}}]}}"));
        let track = s.state.clips["c"].tracks[0].clone();
        track.keyframes.iter().map(|k| k.value.clone()).collect::<Vec<_>>()
    };
    let near = |v: &[f64], want: [f64; 4]| {
        assert!(v.len() == 4 && v.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-9), "{v:?} is not {want:?}")
    };
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let v = clip(r#"{"time_s":0,"axis":[1,0,0],"angle":"0 deg"},{"time_s":1,"axis":[2,0,0],"angle":"90 deg"}"#);
    near(&v[0], [0.0, 0.0, 0.0, 1.0]);
    near(&v[1], [half, 0.0, 0.0, half]);
    // mixed with plain quaternions
    let v = clip(r#"{"time_s":0,"value":[0,0,0,1]},{"time_s":1,"axis":[0,1,0],"angle":"90 deg"}"#);
    near(&v[1], [0.0, half, 0.0, half]);
    // the older spelling keeps axis and angle
    let s = scene("part w = box(10cm,10cm,10cm)\n@ {\"op\":\"create_clip\",\"id\":\"c\",\"duration_s\":1,\"tracks\":[{\"node_id\":\"w\",\"path\":\"axis_angle\",\"keyframes\":[{\"time_s\":0,\"axis\":[1,0,0],\"angle\":1}]}]}");
    near(&s.state.clips["c"].tracks[0].keyframes[0].value, [1.0, 0.0, 0.0, 1.0]);
}

// ---------- 3: bends ----------

fn meshes(src: &str) -> Vec<MeshData> {
    let made = run(src);
    let made = made.iter().filter(|c| c["op"] == "create_mesh");
    made.map(|c| {
        let op: GeomOp = serde_json::from_value(c["recipe"].clone()).unwrap();
        eval_geom_op(&op, true).unwrap_or_else(|e| panic!("{e}\n{src}")).0
    })
    .collect()
}
fn one(src: &str) -> MeshData {
    let mut m = meshes(src);
    assert_eq!(m.len(), 1);
    assert!(is_watertight(&m[0]), "not closed: {src}");
    m.remove(0)
}
fn triangles(src: &str) -> usize {
    one(src).indices.len()
}

#[test]
fn a_bend_splits_flat_faces_only_where_they_bend() {
    let bare = "show box(40mm,20mm,2mm) |> wrap(22mm)";
    // without a setting the shape itself says how closely its faces follow
    let n = triangles(bare);
    assert!((40..400).contains(&n), "{n} triangles");
    let plate = &format!("detail 0.15mm\n{bare}");
    let m = one(plate);
    assert!((60..400).contains(&m.indices.len()), "{} triangles", m.indices.len());
    for t in &m.indices {
        let c = (0..3).fold(DVec3::ZERO, |s, k| s + DVec3::from_array(m.positions[t[k] as usize].map(f64::from)) / 3.0);
        let r = c.x.hypot(c.z);
        assert!((0.0208..0.02301).contains(&r), "a face lies at radius {r}");
    }
    // nothing to split where the bend keeps faces flat
    assert_eq!(triangles("detail 1mm\nwarp lean() = [x + y*0.3, y, z]\nshow box(1m,1m,1m) |> lean"), 12);
    let dent = "detail 4mm\nwarp dent() = [x, y, z + 0.1*sin(x*3/1m*1rad)*1m]\n";
    let n = triangles(&format!("{dent}show prism(4cm, 0m, -1m,-0.5m,0m, 1m,-0.5m,0m, 1m,0.5m,0m, -1m,0.5m,0m) |> dent"));
    assert!((60..600).contains(&n), "{n} triangles");
    // the script can ask for more
    let n = triangles(&format!("{plate} |> max_edge(3mm)"));
    assert!(n > 2 * m.indices.len(), "{n} triangles");
    assert!(error("show box(1m,1m,1m) |> max_edge(3mm)").contains("line 1: max_edge"));
    // a flat panel follows a bow without asking; `detail` makes it finer or coarser
    let panel = "show prism(10mm,0m, -10cm,0m,0m, 10cm,0m,0m, 10cm,40cm,0m, -10cm,40cm,0m) |> bow()";
    let bow = "warp bow() = [x, y, z + y*y/1m]\n";
    let usual = triangles(&format!("{bow}{panel}"));
    assert!((20..300).contains(&usual), "{usual} triangles");
    assert_eq!(triangles(&format!("{bow}{panel} |> detail(10cm)")), 12);
    let m = one(&format!("{bow}{panel} |> detail(0.25mm)"));
    assert!(m.indices.len() > usual && m.indices.len() < 2000, "{} triangles", m.indices.len());
    for t in &m.indices {
        for k in 0..3 {
            let (a, b) = (m.positions[t[k] as usize], m.positions[t[(k + 1) % 3] as usize]);
            let away = (f64::from(a[1]) - f64::from(b[1])).powi(2) / 4.0;
            assert!(away < 0.00026, "an edge strays {away} m");
        }
    }
}

// ---------- 4: fineness ----------

#[test]
fn detail_sets_how_far_a_curve_may_stray() {
    let pipe = "tube(1.4cm,5cm, 0m,0m,0m, 1m,0m,0m, 1m,1m,0m)";
    let plate = "prism(2cm,3mm, -23cm,-12cm,5cm, 23cm,-12cm,5cm, 23cm,12cm,5cm, -23cm,12cm,5cm)";
    for shape in [pipe, plate] {
        let usual = triangles(&format!("show {shape}"));
        let coarse = triangles(&format!("detail 1mm\nshow {shape}"));
        let fine = triangles(&format!("detail 0.02mm\nshow {shape}"));
        assert!(coarse * 2 < usual && usual < fine, "{coarse} {usual} {fine}");
        assert_eq!(triangles(&format!("detail 0.02mm\nshow {shape} |> detail(1mm)")), coarse);
    }
    // the bar strays no further than asked: 1.4 cm round with a 0.2 mm limit
    let m = one("detail 0.2mm\nshow tube(1.4cm,5cm, 0m,0m,0m, 0m,1m,0m)");
    for t in &m.indices {
        let c = (0..3).fold([0.0; 2], |s, k| {
            let p = m.positions[t[k] as usize];
            [s[0] + p[0] as f64 / 3.0, s[1] + p[2] as f64 / 3.0]
        });
        let edge_mid = |a: u32, b: u32| {
            let (p, q) = (m.positions[a as usize], m.positions[b as usize]);
            ((p[0] + q[0]) as f64 / 2.0).hypot((p[2] + q[2]) as f64 / 2.0)
        };
        if c[0].hypot(c[1]) > 0.0125 {
            for k in 0..3 {
                assert!(edge_mid(t[k], t[(k + 1) % 3]) > 0.0138 - 1e-6);
            }
        }
    }
    // left alone, scripts give what they always gave
    let old = &run("show hull(1m,2cm, 0m,0m,5cm, 1m,0m,5cm, 1m,1m,5cm)");
    assert!(!old[2]["recipe"].to_string().contains("detail"));
    assert!(error("let a = tube(1cm,3cm,0m,0m,0m,1m,0m,0m)\nshow a |> detail(1mm)").contains("line 2: detail"));
    assert!(error("show tube(1cm,3cm,0m,0m,0m,1m,0m,0m)\ndetail 1mm").contains("line 2: detail"));
    assert!(error("detail 3\nshow box(1m,1m,1m)").contains("a length"));
}

// ---------- 5: loops, lists, values in @ lines ----------

#[test]
fn parts_can_be_made_in_a_loop() {
    let s = scene("for i in 0..3: part \"win_$(i)\" at (i*1m, 2m, 0m) = box(10cm,10cm,10cm) |> move(i*1m, 2m, 0m)\nfor i in 0..2 {\n  let x = i*1m\n  part \"knob_$(i)\" at (x, 2m, 1m) on \"win_$(i)\" = box(1cm,1cm,1cm) |> move(x, 2m, 1m)\n  show box(1m,1m,1m) |> move(x, 0m, 0m)\n}");
    at(middle(&s, "win_2"), 2.0, 2.0, 0.0);
    at(middle(&s, "knob_1"), 1.0, 2.0, 1.0);
    assert_eq!(s.state.nodes["knob_1"].parent.as_deref(), Some("win_1"));
    let e = error("for i in 0..2: part win = box(1m,1m,1m)");
    assert!(e.contains("already a part") && e.contains("$(i)"), "{e}");
}

#[test]
fn lists_hold_numbers_and_points() {
    let recipe = |src: &str| run(src).iter().find(|c| c["op"] == "create_mesh").unwrap()["recipe"].clone();
    let typed = recipe("show tube(1cm, 3cm, 0m,0m,0m, 0m,0m,7cm, 0m,45cm,7cm)");
    assert_eq!(recipe("let pts = [[0m,0m,0m], [0m,0m,7cm], [0m,45cm,7cm]]\nshow tube(1cm, 3cm, pts)"), typed);
    let round = recipe("let r = 10cm\nshow lathe(12, for i in 0..5: [r*sin(i*45deg), r*cos(i*45deg)])");
    assert_eq!(round["profile"].as_array().unwrap().len(), 5);
    let a = recipe("let h = [1m, 2m, 3m]\nshow for i in 0..len(h): box(1m, h[i], 1m) |> move(i*2m, 0m, 0m)");
    let b = recipe("show box(1m,1m,1m) + (box(1m,2m,1m) |> move(2m,0m,0m)) + (box(1m,3m,1m) |> move(4m,0m,0m))");
    assert_eq!(a, b);
    assert_eq!(recipe("show for p in [[0m,0m,0m],[2m,0m,0m]]: box(1m,1m,1m) |> move(p)"), recipe("show box(1m,1m,1m) + (box(1m,1m,1m) |> move(2m,0m,0m))"));
    assert_eq!(recipe("let a = [1m] + [2m, 3m]\nshow box(a)")["d"], 3.0);
    assert!(error("let a = [1m,2m]\nshow box(a[2],1m,1m)").contains("line 2: this list has 2 values"));
    assert!(error("show for i in 0..2: if i == 0 then 1 else box(1m,1m,1m)").contains("line 1"));
}

#[test]
fn command_lines_take_script_values() {
    let s = scene("let open = 80deg\nlet long = 2\npart door = box(1m,2m,4cm)\n@ {\"op\":\"create_clip\",\"id\":\"c$(long)\",\"duration_s\":$(long),\"tracks\":[{\"node_id\":\"door\",\"path\":\"rotation\",\"keyframes\":$(for i in 0..5: key(i*long/4, [0,1,0], open*sin(i*45deg)))}]}\n@ {\"op\":\"transform_node\",\"id\":\"door\",\"translation\":$([1m, 25cm, 0m])}");
    let keys = &s.state.clips["c2"].tracks[0].keyframes;
    assert_eq!(keys.len(), 5);
    assert_eq!(keys[2].time_s, 1.0);
    assert!((keys[2].value[1] - 40f64.to_radians().sin()).abs() < 1e-6, "{:?}", keys[2]);
    assert_eq!(s.state.nodes["door"].translation, [1.0, 0.25, 0.0]);
    let out = run("show box(1m,1m,1m)\n@ {\"op\":\"x\",\"k\":$(for i in 0..2: key(i, 0m, i*1cm, 0m)),\"a\":$(1rad)}");
    assert_eq!(out.last().unwrap().to_string(), r#"{"a":1,"k":[{"time_s":0,"value":[0,0,0]},{"time_s":1,"value":[0,0.01,0]}],"op":"x"}"#);
    assert!(error("show box(1m,1m,1m)\n@ {\"a\":$(box(1m,1m,1m))}").contains("line 2"));
    assert!(error("show box(1m,1m,1m)\n@ {\"a\":$(1m}").contains("line 2"));
}

// ---------- 6: small ones ----------

#[test]
fn small_language_gaps() {
    let w = |x: &str| {
        let out = run(&format!("show box({x}, 1m, 1m)"));
        out.iter().find(|c| c["op"] == "create_mesh").unwrap()["recipe"]["w"].as_f64().unwrap()
    };
    assert_eq!(w(".9m"), 0.9);
    assert_eq!(w("abs(-2m)"), 2.0);
    assert_eq!(w("min(3m, 2m, 4m)"), 2.0);
    assert_eq!(w("max([3m, 2m])"), 3.0);
    assert_eq!(w("pow(2, 3)*1m"), 8.0);
    assert_eq!(w("sqrt(pow(3m, 2) + pow(4m, 2))"), 5.0);
    assert!(error("show box(min(1m, 2), 1m, 1m)").contains("line 1: min"));
    assert_eq!(run("show for i in 0..3: box(1m,1m,1m)").len(), 4);
    let m = run("warp b() = [x, max(y, 0m) + abs(x), z + pow(y, 2)/1m]\nshow box(1m,1m,1m) |> b");
    assert_eq!(m[2]["recipe"]["y"], "(max(y,0)+abs(x))");
    assert_eq!(m[2]["recipe"]["z"], "(z+((y*y)/1))");
}

#[test]
fn units_go_through_products_and_roots() {
    let w = |x: &str| {
        let out = run(&format!("let a = {x}\nshow box(a, 1m, 1m)"));
        out.iter().find(|c| c["op"] == "create_mesh").unwrap()["recipe"]["w"].as_f64().unwrap()
    };
    for x in ["sqrt(3m*3m + 4m*4m)", "sqrt(25m*1m)", "hypot(3m, 4m)", "hypot(300cm, 0, -4m)", "25m*1m/5m", "10m/2m*1m", "sqrt(16)*1m + 1m"] {
        assert_eq!(w(x), 5.0, "{x}");
    }
    assert_eq!(w("if 3m*3m > 2m*4m then 5m else 1m"), 5.0);
    let bad = |x: &str| error(&format!("let a = {x}\nshow box(a, 1m, 1m)"));
    for (x, says) in [
        ("sqrt(3m)", "sqrt needs a plain number or a square such as 3m*3m, not a length"),
        ("sqrt(3m*3m*3m)", "not a volume"),
        ("sqrt(0m*1m - 3m*3m)", "can't be negative"),
        ("sqrt(90deg)", "not an angle"),
        ("hypot(3m, 4)", "hypot: can't compare a length and a plain number"),
        ("hypot(3m)", "hypot needs two or more sides"),
        ("3m*3m + 4m", "can't use '+' between an area and a length; sqrt(area) is a length"),
        ("if 3m*3m > 2m then 1m else 2m", "can't use '>' between an area and a length"),
        ("pow(3m, 0.5)", "for a root use sqrt"),
    ] {
        assert!(bad(x).contains("line 1: ") && bad(x).contains(says), "{x}: {}", bad(x));
    }
    // a very long product stays an error, not a crash
    assert!(!bad(&["1m"; 200].join("*")).is_empty());
    let m = run("warp b() = [x, y, z + hypot(x, y)]\nshow box(1m,1m,1m) |> b");
    assert_eq!(m[2]["recipe"]["z"], "(z+sqrt(x*x+y*y))");
}

#[test]
fn a_unit_after_a_slash_needs_a_number_before_it() {
    for x in ["1m*4/s", "4m/s", "4m/2/m*1m"] {
        assert!(error(&format!("show box({x}, 1m, 1m)")).contains("line 1: I don't know the name '"), "{x}");
    }
    assert_eq!(run("show box(1m,1m,1m) |> taper(-0.3/m)"), run("show box(1m,1m,1m) |> taper(-0.3/1m)"));
}

#[test]
fn nothing_leaves_a_turn_out_of_a_list() {
    let l = "let l = for i in 0..5: if i == 2 then nothing() else [i*10cm, 0m, 0m]\n";
    assert_eq!(run(&format!("{l}show box(len(l)*1m, 1m, 1m)")), run("show box(4m, 1m, 1m)"));
    let first = "let l = for i in 0..3: if i == 0 then nothing() else [i*1m, 0m, 0m]\n";
    assert_eq!(run(&format!("{first}show box(len(l)*1m, 1m, 1m)")), run("show box(2m, 1m, 1m)"));
    // a function gets a list whole
    assert_eq!(run("fn n(l) = len(l)\nshow box(n(for i in 0..3: [i*1m,0m,0m])*1m, 1m, 1m)"), run("show box(3m, 1m, 1m)"));
    assert_eq!(run("show box(1m,1m,1m) + (for i in 0..3: nothing())"), run("show box(1m,1m,1m)"));
}

#[test]
fn bone_points_may_touch() {
    let rig = |gap: &str| {
        run(&format!("show box(20cm,1m,20cm)\nskeleton s {{\n  bone a = [0m,0m,0m]{gap}[0m,1m,0m]\n  leg b on a = [0m,50cm,0m]{gap}[0m,30cm,1cm]{gap}[0m,5cm,0m]\n}}"))
    };
    assert_eq!(rig(""), rig(" "));
}

#[test]
fn per_meter_can_be_written_short() {
    let by = |k: &str| run(&format!("show box(10cm,10cm,10cm) |> taper({k})"));
    assert_eq!(by("3/m"), by("3/1m"));
    assert_eq!(by("0.03/cm"), by("0.03/1cm"));
    assert_eq!(run("let m = 2\nshow box(4m/m,1m,1m)"), run("show box(2m,1m,1m)"));
}

#[test]
fn the_examples_of_the_page_work() {
    let page = include_str!("../../../docs/scriptfix.md");
    let blocks: Vec<&str> = page.split("```text\n").skip(1).map(|b| b.split("```").next().unwrap()).collect();
    assert_eq!(blocks.len(), 5);
    for b in blocks {
        scene(b);
    }
}

#[test]
fn loops_make_parts_with_joints_and_blends() {
    let s = run("for i in 0..2: part \"lid_$(i)\" at (i*1m, 0m, 0m) hinge x 0deg..(i + 1)*40deg = box(10cm,10cm,10cm) |> move(i*1m, 0m, 0m)\nclip open(1s) { lid_1 0s: 0deg, 1s: 80deg }");
    assert!(s.iter().any(|c| c["op"] == "create_clip"), "{s:?}");
    let e = error("for i in 0..2: skeleton a on b { }");
    assert!(e.contains("line 1") && e.contains("loop"), "{e}");
    scene("show blend(2cm) { for i in 0..3: ball(5cm) |> move(i*6cm, 0m, 0m) }");
}

/// The same commands and joint notes, whatever way the lines were written.
fn same_motion(a: &str, b: &str) {
    let made = |s: &str| {
        let c = reze_script::compile_in(s, &[], std::path::Path::new(".")).unwrap_or_else(|e| panic!("{e}\n{s}"));
        assert!(c.motion.is_some());
        (c.commands, c.motion)
    };
    let (a, b) = (made(a), made(b));
    assert_eq!(a.1, b.1);
    assert_eq!(a.0, b.0);
}

#[test]
fn a_loop_moves_many_axles() {
    let looped = r#"let r = 40cm
part motor at (0m, 1m, 0m) spin x = cylinder(5cm, 20cm)
for i in 0..3 {
  let z = i*1.2m
  part "axle_$(i)" at (0m, r, z) spin x = cylinder(r, 2m) |> rotate_z(90deg) |> move(1m, r, z)
  drive "axle_$(i)" = motor * (i + 1) / 2
  part "door_$(i)" at (1m, 1m, z) on "axle_$(i)" hinge y 0deg..(i + 1)*30deg = box(1cm,10cm,10cm) |> move(1m, 1m, z)
  socket "hub_$(i)" at (1m, r, z) on "axle_$(i)" facing x
  touch "axle_$(i)" motor near (0m, r, z) within (i + 1)*1cm
}
clip go(2s) loop {
  motor spin 4turn
  for i in 0..3 { "door_$(i)" 0s: 0deg, 1s: (i + 1)*20deg, 2s: 0deg }
}"#;
    let mut plain = "let r = 40cm\npart motor at (0m, 1m, 0m) spin x = cylinder(5cm, 20cm)\n".to_string();
    let mut doors = String::new();
    for i in 0..3 {
        let (z, n) = (format!("{i}*1.2m"), i + 1);
        plain += &format!(
            "part axle_{i} at (0m, r, {z}) spin x = cylinder(r, 2m) |> rotate_z(90deg) |> move(1m, r, {z})
drive axle_{i} = motor * {n} / 2
part door_{i} at (1m, 1m, {z}) on axle_{i} hinge y 0deg..{n}*30deg = box(1cm,10cm,10cm) |> move(1m, 1m, {z})
socket hub_{i} at (1m, r, {z}) on axle_{i} facing x
touch axle_{i} motor near (0m, r, {z}) within {n}*1cm
"
        );
        doors += &format!("  door_{i} 0s: 0deg, 1s: {n}*20deg, 2s: 0deg\n");
    }
    same_motion(looped, &format!("{plain}clip go(2s) loop {{\n  motor spin 4turn\n{doors}}}"));
}

#[test]
fn a_loop_makes_pins_rams_tracks_and_clips() {
    let set = |i: &str, x: &str| {
        let n = |s: &str| if i == "$(i)" { format!("\"{s}_$(i)\"") } else { format!("{s}_{i}") };
        let (crank, rod, slider) = (n("crank"), n("rod"), n("slider"));
        let (barrel, stem, flap, belt, turn) = (n("barrel"), n("stem"), n("flap"), n("belt"), n("turn"));
        format!(
            "part {crank} at ({x}, 0m, 0m) on base spin z = box(10cm,2cm,2cm) |> move({x} + 5cm, 0m, 0m)
part {rod} at ({x} + 10cm, 0m, 0m) on {crank} hinge z = box(40cm,2cm,2cm) |> move({x} + 30cm, 0m, 0m)
part {slider} at ({x} + 50cm, 0m, 0m) on base slide x = box(5cm,5cm,5cm) |> move({x} + 50cm, 0m, 0m)
pin {rod} {slider} at ({x} + 50cm, 0m, 0m) within 3cm
part {flap} at ({x}, 1m, 0m) on base hinge z 0deg..60deg = box(1m,2cm,10cm) |> move({x} + 50cm, 1m, 0m)
part {barrel} at ({x}, 0.5m, 0m) on base hinge z = box(20cm,4cm,4cm) |> move({x} + 10cm, 0.5m, 0m)
part {stem} at ({x} + 50cm, 1m, 0m) on {flap} hinge z = box(20cm,2cm,2cm) |> move({x} + 40cm, 1m, 0m)
ram {barrel} {stem} 40cm..1.5m within 5cm
track {belt} on base z round ({x}, 0m, 1m) 20cm, ({x} + 80cm, 0m, 1m) 20cm links 24 = box(5cm,1cm,10cm)
clip {turn}(2s) {{ {crank} spin 1turn  {flap} 0deg -> 40deg smooth }}
"
        )
    };
    let base = "part base = box(5m,1cm,1m) |> move(0m, -1m, 0m)\n";
    let plain = format!("{base}{}{}", set("0", "0*2m"), set("1", "1*2m"));
    same_motion(&format!("{base}for i in 0..2 {{\n{}}}", set("$(i)", "i*2m")), &plain);
    // a loop inside a function's formula keeps its own names, and names outside loops work as well
    same_motion(
        "let k = 1\npart a at (0m,0m,0m) spin x = box(1m,1m,1m)\npart \"b_$(k)\" at (0m,2m,0m) spin x = box(1m,1m,1m)\ndrive \"b_$(k)\" = \"a\" * 2\nclip c(1s) { a = t*1turn }",
        "part a at (0m,0m,0m) spin x = box(1m,1m,1m)\npart b_1 at (0m,2m,0m) spin x = box(1m,1m,1m)\ndrive b_1 = a * 2\nclip c(1s) { a = t*1turn }",
    );
    let e = error("part a at (0m,0m,0m) spin x = box(1m,1m,1m)\nfor i in 0..2 {\n  drive a = \"wheel_$(i)\" * 2\n}");
    assert!(e.contains("line 3: there is no part 'wheel_0'"), "{e}");
    let e = error("part a at (0m,0m,0m) spin x = box(1m,1m,1m)\nfor i in 0..2: clip go(1s) { a spin 1turn }");
    assert!(e.contains("line 2: there is already a clip 'go'"), "{e}");
}

#[test]
fn many_remarks_about_roundings_are_counted() {
    let all: Vec<String> = (1..=9).map(|i| format!("line {i}: bevel 9 mm is too wide")).chain(["line 20: an open outline".into()]).collect();
    let few = reze_script::brief(all.clone());
    assert_eq!(few.len(), 7);
    assert_eq!(few[..5], all[..5]);
    assert_eq!(few[5], all[9]);
    assert_eq!(few[6], "and 4 more about roundings that do not fit");
    assert_eq!(reze_script::brief(all[..5].to_vec()), all[..5]);
}

#[test]
fn a_loop_may_start_halfway_along_a_side() {
    let notes = |s: &str| reze_script::compile_in(s, &[], std::path::Path::new(".")).unwrap().notes;
    // both halves of the first side belong to one side, 42 mm long
    let half = notes("show tube(4mm, 12mm, -12mm,0m,0m, -12mm,21mm,0m, 12.1mm,21mm,0m, 12.1mm,-21mm,0m, -12mm,-21mm,0m, -12mm,0m,0m)");
    assert!(half.is_empty(), "{half:?}");
    // a bend no side has room for is still told, with the points as written; two such bends share the
    // 24.1 mm between them, and the point halfway along the long side needs nothing of it
    let tight = notes("show tube(4mm, 30mm, -12mm,0m,0m, -12mm,21mm,0m, 12.1mm,21mm,0m, 12.1mm,-21mm,0m, -12mm,-21mm,0m, -12mm,0m,0m)");
    assert!(tight.iter().any(|n| n.contains("point 2 gets 12 mm")), "{tight:?}");
    // the ready-made link fits at any size
    for link in ["chain_link()", "chain_link(25mm, 15mm, 2mm)", "chain(8)"] {
        let n = notes(&format!("use \"parts\"\nshow {link}"));
        assert!(n.is_empty(), "{link}: {n:?}");
    }
}

#[test]
fn a_tube_leg_too_short_for_its_bend_is_refused() {
    let hook = |leg: &str| format!("show tube(4mm, 12mm, -6cm,13.45cm-{leg},0m, -6cm,13.45cm,0m, 6cm,13.45cm,0m, 6cm,13.45cm-{leg},0m)");
    let e = error(&hook("3.9mm"));
    assert!(e.contains("line 1: tube: the leg from point 1 to 2 is 3.9 mm, too short for the bend; make it longer than 12 mm"), "{e}");
    // what the message asks for works
    let m = one(&hook("12.1mm"));
    assert!(m.signed_volume() > 0.0);
    // the short leg can also be the one between two bends, or where a loop closes
    let e = error("show tube(4mm, 6mm, 0m,0m,0m, 5cm,0m,0m, 5cm,5mm,0m, 0m,5mm,0m)");
    assert!(e.contains("from point 2 to 3 is 5 mm") && e.contains("longer than 8 mm"), "{e}");
    let e = error("show tube(4mm, 12mm, 0m,0m,0m, 5cm,0m,0m, 5cm,5cm,0m, 0m,5mm,0m, 0m,0m,0m)");
    assert!(e.contains("from point 4 to 5 is 5 mm"), "{e}");
}

#[test]
fn res_without_a_size_is_refused() {
    let e = error("show box(1m, 1m, 1m) |> texture(\"wood\", 1m) |> res()");
    assert!(e.contains("res takes 1 value after the shape, got 0"), "{e}");
}
