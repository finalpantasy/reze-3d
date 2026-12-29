//! Questions, placing by contact, names, `use`, lights and the built-in parts.

use reze_geom::eval_geom_op;
use reze_scene::spatial::touch::Solid;
use reze_script::{compile, compile_in, library};
use serde_json::Value;
use std::path::Path;

type V = glam::DVec3;

fn run(s: &str) -> Vec<Value> {
    compile(s, &[]).unwrap_or_else(|e| panic!("{e}\n{s}"))
}
fn error(s: &str) -> String {
    compile(s, &[]).expect_err("this should fail")
}

/// Finished triangles of every mesh whose id starts with `part`, exactly as the build makes them.
fn built(out: &[Value], part: &str) -> Solid {
    let mut tris = Vec::new();
    for c in out.iter().filter(|c| c["op"] == "create_mesh") {
        if c["id"].as_str().is_some_and(|i| i.starts_with(part)) {
            let op = serde_json::from_value(c["recipe"].clone()).unwrap();
            let (m, _) = eval_geom_op(&op, true).unwrap_or_else(|e| panic!("{part}: {}", e.message));
            let at = |i: u32| V::from_array(m.positions[i as usize].map(f64::from));
            // parts are written about their own point
            let node = out.iter().find(|n| n["op"] == "create_node" && c["id"].as_str().unwrap().starts_with(&format!("{}_", n["id"].as_str().unwrap()))).unwrap();
            let t = V::from_array([0, 1, 2].map(|k| node["translation"][k].as_f64().unwrap()));
            tris.extend(m.indices.iter().map(|t3| t3.map(|i| at(i) + t)));
        }
    }
    assert!(!tris.is_empty(), "no mesh for {part}");
    Solid::new(tris)
}

/// Value of an expression, read back through the size of a box.
fn number(before: &str, x: &str) -> f64 {
    let out = run(&format!("{before}\npart probe = box(1m, 100m + {x}, 1m)"));
    let m = out.iter().rfind(|c| c["op"] == "create_mesh").unwrap();
    m["recipe"]["h"].as_f64().unwrap() - 100.0
}

#[test]
fn a_script_can_measure_what_it_built() {
    let s = "let a = box(2m,1m,1m) - (box(2m,1m,2m) |> move(1m,0.5m,0m)) |> move(0m,3m,0m)
let b = sphere(50cm, 64) |> move(0m, 6m, 0m)";
    for (x, want) in [
        ("max_y(a)", 3.5),
        ("min_x(a)", -1.0),
        ("height(a)", 1.0),
        ("x(center(a))", 0.0),
        ("y(on(a, \"down\", from: [50cm, 9m, 0m]))", 3.0),
        ("y(on(a, \"down\", from: [-50cm, 9m, 0m]))", 3.5),
        ("x(facing(on(a, \"left\", from: [-5m, 3m, 0m])))*1m", -1.0),
        ("distance(a, b)", 2.0 + 0.0),
        ("distance(a, a)", 0.0),
        ("distance([0m, 0m, 0m], [3m, 4m, 0m])", 5.0),
        ("y(nearest(a, [50cm, 3.1m, 0m]))", 3.0),
        ("x([1m, 2m, 3m]*2 + [1cm, 0m, 0m])", 2.01),
        ("max(2cm, 3cm)", 0.03),
    ] {
        let got = number(s, x);
        assert!((got - want).abs() < 2e-3, "{x}: {got}, not {want}");
    }
    assert!(error("let a = box(1m,1m,1m)\nlet p = on(a, \"down\", from: [5m, 3m, 0m])").contains("line 2: on: looking down from [5m, 3m, 0m] the shape is not hit"));
    assert!(error("let a = nothing()\nshow box(width(a), 1m, 1m)").contains("empty"));
}

#[test]
fn answers_are_built_once_and_change_nothing() {
    use std::collections::HashMap;
    let s = "let a = (box(2m,1m,1m) |> bevel(1cm, 2)) - (sphere(40cm, 48) |> move(0m,50cm,0m))
let b = a |> move(0m, max_y(a) + 1m, 0m) |> rotate_y(20deg)
show a + b + (box(1m,1m,1m) |> rest_on(b))";
    let c = compile_in(s, &[], Path::new(".")).unwrap();
    assert!(!c.known.is_empty());
    let mut hits = HashMap::new();
    for m in c.commands.iter().filter(|c| c["op"] == "create_mesh") {
        let r = &m["recipe"];
        let plain = serde_json::from_value(r.clone()).unwrap();
        let quick = c.known.recipe(r).unwrap();
        *hits.entry("raw").or_insert(0) += format!("{quick:?}").matches("RawMesh").count();
        let (slow, fast) = (eval_geom_op(&plain, true).unwrap(), eval_geom_op(&quick, true).unwrap());
        assert_eq!(slow.1, fast.1);
        assert!(slow.0 == fast.0, "the reused shape differs");
    }
    assert!(hits["raw"] >= 3, "{hits:?}");
}

#[test]
fn placed_parts_touch_on_flat_round_and_sloped_ground() {
    let grounds = [
        ("box(4m, 1m, 4m)", "[1m, 0m, 1m]", "up"),
        ("box(4m, 1m, 4m) |> rotate_x(25deg)", "[1m, 0m, 1m]", "up"),
        ("box(4m, 3m, 30cm)", "[1m, 1m, 0m]", "front"),
        ("cylinder(60cm, 3m, 64)", "[0m, 1m, 0m]", "left"),
        ("sphere(1m, 64)", "[40cm, 40cm, 40cm]", "up"),
        ("box(4m, 1m, 4m) - (box(1m, 1m, 1m) |> move(1m, 60cm, 1m))", "[1m, 0m, 1m]", "up"),
    ];
    let parts = [
        "box(30cm, 20cm, 40cm)",
        "sphere(10cm)",
        "torus(20cm, 4cm)",
        "box(30cm, 20cm, 40cm) |> rotate_z(33deg)",
        "wall_lamp()",
        "handle()",
    ];
    for (ground, at, facing) in grounds {
        for part in parts {
            for (gap, slack) in [(0.0, 2e-5), (0.03, 1e-3)] {
                let s = format!("use \"parts\"\npart g = {ground}\npart p = place({part}, on: g, at: {at}, facing: \"{facing}\", gap: {gap}m)");
                let out = run(&s);
                let d = built(&out, "p_").distance(&built(&out, "g_")).0;
                assert!(d <= gap + slack, "{part} on {ground}: {d} instead of {gap}");
                // flat on flat keeps the gap exactly
                if ground.starts_with("box(4m, 3m") {
                    assert!((d - gap).abs() < 2e-5, "{part} on {ground}: {d} instead of {gap}");
                }
            }
        }
    }
}

#[test]
fn placed_parts_do_not_sink_in() {
    let s = "part g = box(4m, 1m, 4m) |> rotate_x(25deg)\npart p = place(box(30cm, 20cm, 40cm), on: g, at: [1m, 0m, 1m], facing: \"up\")\npart q = box(30cm, 20cm, 40cm) |> rotate_z(33deg) |> move(1m, 9m, 0m) |> rest_on(g, gap: 1mm)";
    let out = run(s);
    let g = built(&out, "g_");
    for (part, gap) in [("p_", 0.0), ("q_", 0.001)] {
        // moved up a hair, the two must come apart
        let up = V::Y * 1e-4;
        let d = built(&out, part).mapped(|p| p + up).distance(&g).0;
        assert!(d > 5e-5 && d < gap + 1.5e-4, "{part}: {d}");
    }
}

#[test]
fn rest_slide_align_and_stack() {
    let s = "part floor = box(6m, 20cm, 6m)
part wall = box(6m, 3m, 20cm) |> align(floor, \"back\") |> rest_on(floor)
part pole = box(5cm, 3m, 5cm) |> rotate_x(-15deg) |> rest_on(floor) |> slide(\"back\", to: wall)
part side = box(1m, 1m, 1m) |> align(wall, \"left top front\", inset: 10cm)
part pile = stack(box(1m,1m,1m), sphere(30cm), box(1m,20cm,1m), gap: 2cm)
part row = stack(box(1m,1m,1m), box(50cm,50cm,50cm), toward: \"left\")";
    let out = run(s);
    let [floor, wall, pole] = ["floor_", "wall_", "pole_"].map(|p| built(&out, p));
    for (a, b) in [(&floor, &wall), (&floor, &pole), (&wall, &pole)] {
        assert!(a.distance(b).0 < 2e-5);
    }
    let side = built(&out, "side_");
    assert!((side.max - (wall.max - 0.1)).abs().max_element() < 1e-5);
    let pile = built(&out, "pile_");
    assert!((pile.max.y - (0.5 + 0.02 + 0.6 + 0.02 + 0.2)).abs() < 1e-3, "{}", pile.max.y);
    assert!((built(&out, "row_").max.x - 1.0).abs() < 1e-5);
    assert!(error("let a = box(1m,1m,1m)\nshow a |> move(9m,0m,0m) |> rest_on(a)").contains("never meets"));
}

#[test]
fn a_box_slides_past_a_flush_wall() {
    let s = "part g = box(4m,1m,4m) + (box(1m,3m,4m) |> move(1.5m,2m,0m))\npart p = box(1m,1m,1m) |> move(50cm, 9m, 0m) |> rest_on(g)";
    let p = built(&run(s), "p_");
    assert!((p.min.y - 0.5).abs() < 1e-5, "{}", p.min.y);
}

#[test]
fn patterns_consume_characters_and_handle_long_near_misses() {
    let shape = r#"show box(1m,1m,1m) |> name("é")"#;
    run(&format!(r#"{shape} |> pick("?")"#));
    run(r#"show box(1m,1m,1m) |> name("baabé") |> pick("x, *a*b?")"#);
    let name = "a".repeat(14);
    let stars = "*".repeat(14);
    let src = format!(r#"show box(1m,1m,1m) |> name("{name}") |> pick("{stars}b")"#);
    assert!(error(&src).contains("no name fits"));
}

#[test]
fn names_pick_and_change_many_at_once() {
    let car = "fn wheel(x, z, n) = cylinder(30cm, 20cm) |> move(x, 0m, z) |> name(n)
let car = box(1m,1m,4m) + wheel(1m,1m,\"wheel_fl\") + wheel(-1m,1m,\"wheel_fr\") + wheel(1m,-1m,\"wheel_rl\") + (box(5cm,1m,1m) |> name(\"door\", 1))\n";
    let count = |s: &str| {
        let out = run(&format!("{car}{s}"));
        let m = out.iter().find(|c| c["op"] == "create_mesh" && c["material_id"].as_str().unwrap().contains("ff0000")).unwrap();
        m["recipe"]["ops"].as_array().map_or(1, Vec::len)
    };
    assert_eq!(count("show car |> change(\"wheel_*\", paint(\"#ff0000\"))"), 3);
    assert_eq!(count("show car\nchange \"wheel_f?, door_1\" |> paint(\"#ff0000\") |> scale(1.1)"), 3);
    assert_eq!(count("show pick(car, \"wheel_?l\") |> paint(\"#ff0000\")"), 2);
    assert_eq!(count("show without(car, \"wheel_*\") |> paint(\"#ff0000\")"), 2);
    // each group about its own middle
    let own = "fn fat(w) = w |> move(center(w)*-1) |> scale(2) |> move(center(w))\n";
    let w = number(&format!("{car}{own}let c = car |> change(\"wheel_*\", fat())"), "max_x(pick(c, \"wheel_fl\"))");
    assert!((w - 1.6).abs() < 1e-6, "{w}");
    // whole parts too
    let out = run("part leg_1 = box(1m,1m,1m)\npart leg_2 = box(1m,1m,1m)\nchange \"leg_*\" |> paint(\"#00ff00\")");
    assert_eq!(out.iter().filter(|c| c["material_id"].as_str().is_some_and(|m| m.contains("00ff00"))).count(), 2);
    assert!(error(&format!("{car}show pick(car, \"weel*\")")).contains("the names here are door_1, wheel_fl"));
}

#[test]
fn parameters_cannot_hide_another_parameter_or_a_warp_coordinate() {
    for src in ["fn a(w,w)=box(w,w,w)", "warp a(w,w)=[x+w,y,z]"] {
        assert!(error(src).contains("duplicate parameter 'w'"));
    }
    for axis in ["x", "y", "z"] {
        assert!(error(&format!("warp w({axis})=[x,y,z]")).contains("warp coordinate"));
    }
    run("fn a(x,y,z)=box(x,y,z)\nshow a(1m,1m,1m)");
}

#[test]
fn named_and_default_arguments() {
    let f = "fn leg(h, r = 3cm, foot = r*2) = cylinder(r, h, 32) + cylinder(foot, 1cm, 32)\n";
    assert!((number(&format!("{f}let l = leg(70cm)"), "width(l)") - 0.12).abs() < 1e-6);
    assert!((number(&format!("{f}let l = leg(70cm, foot: 10cm)"), "width(l)") - 0.2).abs() < 1e-6);
    assert!((number(&format!("{f}let l = leg(r: 4cm, h: 70cm)"), "height(l)") - 0.7).abs() < 1e-6);
    let e = error(&format!("{f}show leg(70cm, rad: 1cm)"));
    assert!(e.contains("line 2: leg has no 'rad'; use leg(h, [r], [foot])"), "{e}");
    assert!(error(&format!("{f}show leg()")).contains("takes 1 to 3 values, got 0"));
    assert_eq!(run("show box(h: 2m, w: 1m, d: 3m) |> move(y: 1m)"), run("show box(1m,2m,3m) |> move(0m,1m,0m)"));
    assert_eq!(run("show box(1m,1m,1m) |> paint(\"#112233\", metal: 1)"), run("show box(1m,1m,1m) |> paint(\"#112233\", 0.7, 1)"));
    assert!(error("show box(1m, 1m, long: 2m)").contains("box has no 'long'; it knows w, h, d, pieces"));
}

#[test]
fn files_bring_functions_and_parts_with_settings() {
    let dir = std::env::temp_dir().join(format!("reze_use_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("table.rz"), "let size = 1m\nlet t = 2cm\nfn leg(h) = box(t, h, t)\nshow box(size, t, size)\npart foot = leg(70cm)\n").unwrap();
    std::fs::write(dir.join("a.rz"), "use \"b.rz\"").unwrap();
    std::fs::write(dir.join("b.rz"), "use \"a.rz\"").unwrap();
    std::fs::write(dir.join("bad.rz"), "let a = 1m\nlet b = a + 1").unwrap();
    let go = |s: &str| compile_in(s, &[], &dir).map(|c| c.commands);
    std::fs::write(dir.join("alt.rz"), "warp twist(k)=[x+k,y,z]").unwrap();
    let formula = |src: &str| {
        let out = go(src).unwrap();
        let cmd = out.iter().find(|c| c["op"] == "create_mesh").unwrap();
        cmd["recipe"]["x"].clone()
    };
    let call = "show box(1m,1m,1m) |> twist(1m)";
    assert_eq!(formula(&format!("use \"alt.rz\"\n{call}")), "(x+1)");
    let local = format!("warp twist(k)=[x-k,y,z]\n{call}");
    assert_eq!(formula(&format!("use \"alt.rz\"\n{local}")), "(x-1)");
    let h = |s: &str| {
        let out = go(s).unwrap();
        let s = built(&out, "body_");
        s.max - s.min
    };
    assert!((h("use \"table.rz\" (size: 2m)\nshow table").x - 2.0).abs() < 1e-6);
    // the function still sees its own file's 't', not this script's
    let s = h("use \"table\" as big\nlet t = 5m\nshow big_leg(50cm)");
    assert!((s - V::new(0.02, 0.5, 0.02)).length() < 1e-6, "{s}");
    assert!((h("use \"table\"\nshow pick(table, \"foot\")").y - 0.7).abs() < 1e-6);
    assert!((h("use \"table\" (size: 2m) as a\nuse \"table\" (size: 3m) as b\nshow b").x - 3.0).abs() < 1e-6);
    let fails = |s: &str| go(s).unwrap_err();
    assert!(fails("use \"nope.rz\"").contains("line 1: there is no file \"nope.rz\""));
    assert!(fails("use \"a.rz\"").contains("in a circle"));
    assert!(fails("\nuse \"bad.rz\"").contains("line 2: in \"bad.rz\", line 2: can't use '+'"), "{}", fails("\nuse \"bad.rz\""));
    assert!(fails("use \"table\" (sise: 2m)").contains("no 'let sise'"));
    // a value of the other file is not taken over, and the message says where it is
    let e = fails("use \"table\"\nshow box(size, t, size)");
    assert!(e.contains("line 2: I don't know the name 'size'; table.rz has one"), "{e}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn lights_and_cameras_ride_along() {
    let out = run("let lamp = sphere(10cm) + (bulb(\"#ffffff\", 1257) |> move(y: 20cm))
let wall = box(4m, 4m, 1m)
show wall + place(lamp, on: wall, at: [1m, 1m, 0m], facing: \"front\")
part head at (0m, 5m, 0m) = box(1m,1m,1m) + spot_light(\"#ff0000\", 100, 60deg, from: [0m, 6m, 0m], to: [3m, 6m, 0m])
show sun(\"#ffffff\", 5) + camera(from: [0m,1m,9m], to: [0m,1m,0m], name: \"main\")");
    let get = |id: &str| out.iter().find(|c| c["op"] == "create_node" && c["id"] == id).unwrap_or_else(|| panic!("{id}"));
    let v = |n: &Value| V::from_array([0, 1, 2].map(|i| n["translation"][i].as_f64().unwrap()));
    // the lamp stands 20 cm out of the wall now, plus the radius below the origin
    assert!((v(get("body_light_1")) - V::new(1.0, 1.0, 0.8)).length() < 1e-4);
    let head = get("head_light_1");
    assert!((v(head) - V::new(0.0, 1.0, 0.0)).length() < 1e-6);
    let q = |n: &Value| glam::DQuat::from_array([0, 1, 2, 3].map(|i| n["rotation"][i].as_f64().unwrap()));
    assert!((q(head) * V::NEG_Z - V::X).length() < 1e-5);
    assert!((q(get("main")) * V::NEG_Z - V::NEG_Z).length() < 1e-5);
    assert!((q(get("main")) * V::Y - V::Y).length() < 1e-5);
    assert!((q(get("body_light_2")) * V::NEG_Z - V::NEG_Y).length() < 1e-5);
    assert_eq!(out.iter().filter(|c| c["op"] == "attach_light").count(), 3);
    // and into the file
    let mut store = reze_scene::SceneStore::new();
    let file = std::env::temp_dir().join(format!("reze_light_{}.glb", std::process::id()));
    let mut lines: Vec<String> = out.iter().map(Value::to_string).collect();
    lines.push(serde_json::json!({"op": "export_glb", "path": file}).to_string());
    for l in &lines {
        let r = store.apply_wire(reze_protocol::parse_wire_request(l).unwrap());
        assert!(r.ok, "{l}: {:?}", r.message);
    }
    let bytes = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize, bytes.len());
    let n = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let g: Value = serde_json::from_slice(&bytes[20..20 + n]).unwrap();
    assert_eq!(g["cameras"][0]["perspective"]["znear"], 0.05);
    let lights = &g["extensions"]["KHR_lights_punctual"]["lights"];
    assert_eq!(lights.as_array().unwrap().len(), 3);
    assert_eq!(g["extensionsUsed"][0], "KHR_lights_punctual");
    let nodes = g["nodes"].as_array().unwrap();
    assert_eq!(nodes.iter().filter(|n| n["extensions"]["KHR_lights_punctual"]["light"].is_u64()).count(), 3);
    assert_eq!(nodes.iter().filter(|n| n["camera"].is_u64()).count(), 1);
}

#[test]
fn every_built_in_part_has_its_size_and_is_closed() {
    // name, call, expected width, height, depth in meters (0: not checked)
    let list: [(&str, &str, [f64; 3]); 32] = [
        ("bolt", "bolt(20mm, 60mm)", [0.04, 0.073, 0.0]),
        ("screw", "screw(10mm, 30mm)", [0.019, 0.0362, 0.019]),
        ("nut", "nut(10mm)", [0.0, 0.008, 0.0]),
        ("washer", "washer(10mm)", [0.021, 0.0018, 0.021]),
        ("hinge", "hinge(10cm, 8cm)", [0.08, 0.0, 0.0]),
        ("handle", "handle(20cm, 5cm, 8mm)", [0.0, 0.232, 0.058]),
        ("knob", "knob(6cm)", [0.066, 0.066, 0.0696]),
        ("lever", "lever(10cm)", [0.134, 0.052, 0.058]),
        ("bearing", "bearing(20mm, 47mm, 14mm)", [0.047, 0.014, 0.047]),
        ("gear", "gear(12cm, 24, 2cm, 2cm)", [0.12, 0.03, 0.12]),
        ("spring", "spring(4cm, 10cm, 4mm, 8)", [0.04, 0.1, 0.04]),
        ("chain_link", "chain_link(5cm, 3cm, 4mm)", [0.03, 0.05, 0.008]),
        ("chain", "chain(5, 5cm, 3cm, 4mm)", [0.03, 0.05 + 4.0 * 0.034, 0.03]),
        ("tyre", "tyre(32cm, 20cm, 21cm)", [0.2, 0.64, 0.64]),
        ("rim", "rim(21cm, 19cm)", [0.0, 0.4326, 0.4326]),
        ("wheel", "wheel(40cm, 25cm, 26cm)", [0.0, 0.8, 0.8]),
        ("cart_wheel", "cart_wheel(10cm, 4cm)", [0.044, 0.2, 0.2]),
        ("fitting", "fitting(1cm)", [0.0, 0.034, 0.0]),
        ("hose", "hose(on(box(1m,1m,1m), \"down\", from: [0m,2m,0m]), on(box(1m,1m,1m), \"right\", from: [2m,0m,0m]))", [0.0; 3]),
        ("rope_round", "rope_round(12cm, 2cm, 3)", [0.3216, 0.166, 0.3216]),
        ("wire", "wire([0m,0m,0m], [2m,0m,0m], 30cm, 5mm)", [2.024, 0.0, 0.024]),
        ("weld_bead", "weld_bead([0m,0m,0m], [0m,0m,20cm])", [0.0, 0.0, 0.2]),
        ("weld_ring", "weld_ring(3cm)", [0.07, 0.0, 0.07]),
        ("hydraulic", "hydraulic([0m,0m,0m], [0,1,0], [30cm,0m,0m], [0,1,0])", [0.328, 0.0, 0.0]),
        ("wall_lamp", "wall_lamp()", [0.0; 3]),
        ("pendant", "pendant(1m, 40cm)", [0.4, 1.0, 0.4]),
        ("post_lamp", "post_lamp(3m)", [0.0, 3.0, 0.0]),
        ("round_lamp", "round_lamp(20cm)", [0.2, 0.1, 0.2]),
        ("window", "window(1.2m, 1.4m, 3, 2)", [1.26, 0.0, 0.0]),
        ("door", "door(90cm, 2.1m)", [0.9, 2.1, 0.0]),
        ("railing", "railing(3m, 1.1m)", [3.0, 1.11, 0.1]),
        ("ladder", "ladder(3m, 40cm)", [0.4, 3.0, 0.07]),
    ];
    let help = library();
    for (name, call, want) in list {
        assert!(help.lines().any(|l| l.trim_start().starts_with(&format!("{name}(")) && l.contains(" - ")), "{name} has no help line");
        let s = format!("use \"parts\"\nshow {call}");
        let out = run(&s);
        let b = built(&out, "body_");
        let size = b.max - b.min;
        for i in 0..3 {
            if want[i] > 0.0 {
                let slack = 0.004f64.max(want[i] * 0.03);
                assert!((size[i] - want[i]).abs() < slack, "{name}: size {size}, wanted {want:?}");
            }
        }
        for c in out.iter().filter(|c| c["op"] == "create_mesh") {
            let op = serde_json::from_value(c["recipe"].clone()).unwrap();
            let (m, _) = eval_geom_op(&op, true).unwrap();
            assert_eq!(open_edges(&m), 0, "{name}: {} is not closed", c["id"]);
            assert!(m.signed_volume() > 0.0, "{name}: {} is inside out", c["id"]);
        }
        // defaults: every part except the ones that need points or a radius
        if !["hose", "wire", "weld_bead", "weld_ring", "hydraulic", "rope_round"].contains(&name) {
            run(&format!("use \"parts\"\nshow {name}()"));
        }
    }
    // the larger libraries after these have their own test, `parts_library.rs`
    let own = help.split("\nfasteners\n").next().unwrap();
    let all = own.lines().filter(|l| l.contains(" - ")).count();
    assert_eq!(all, list.len(), "a part without a test:\n{help}");
}

#[test]
fn crossing_signal_weld_ring_is_one_light_closed_bead() {
    let out = run("use \"parts\" as hw\nshow hw_weld_ring(57mm, 6mm)");
    let meshes: Vec<_> = out.iter().filter(|c| c["op"] == "create_mesh").map(|c| {
        let op = serde_json::from_value(c["recipe"].clone()).unwrap();
        eval_geom_op(&op, true).unwrap().0
    }).collect();
    let triangles: usize = meshes.iter().map(|m| m.indices.len()).sum();
    println!("weld ring: {triangles} triangles");
    assert!((1..=768).contains(&triangles), "{triangles} triangles on a 114 mm post");
    assert_eq!(meshes.len(), 1);
    let m = &meshes[0];
    assert_eq!(open_edges(m), 0);
    assert!(m.signed_volume() > 0.0);
    let radius = m.positions.iter().map(|p| p[0].hypot(p[2]));
    assert!((radius.clone().fold(f32::MAX, f32::min) - 0.051).abs() < 0.0005);
    assert!((radius.fold(0.0, f32::max) - 0.063).abs() < 0.0005);
    let size = built(&out, "body_");
    assert!((size.max.y - size.min.y - 0.0096).abs() < 0.0005);
}

fn open_edges(m: &reze_types::MeshData) -> usize {
    let key = |i: u32| m.positions[i as usize].map(|x| (x as f64 * 1e6).round() as i64);
    let mut edges = std::collections::HashMap::new();
    for t in &m.indices {
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            if a != b {
                *edges.entry((a.min(b), a.max(b))).or_insert(0i32) += if a < b { 1 } else { -1 };
            }
        }
    }
    edges.values().filter(|n| **n != 0).count()
}

#[test]
fn the_fence_example_touches_everywhere() {
    let source = include_str!("../../../docs/examples/fence.rz");
    // every pair that should meet, as the script itself measures it
    for (a, b) in [
        ("wall", "ground"),
        ("pick(posts, \"post_0\")", "ground"),
        ("latch_post", "ground"),
        ("handle1", "leaf"),
        ("straps", "gate"),
        ("straps", "hinge_post"),
        ("gate_lamp(hinge_post)", "hinge_post"),
        ("lamps", "wall"),
        ("panes", "wall"),
        ("rungs", "ground"),
        ("rungs", "wall"),
    ] {
        let d = number(source, &format!("distance({a}, {b})"));
        assert!(d < 2e-5, "{a} to {b}: {d}");
    }
}
