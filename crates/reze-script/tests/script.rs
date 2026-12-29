use reze_script::compile;
use serde_json::Value;

fn run(s: &str) -> Vec<Value> {
    compile(s, &[]).unwrap()
}
fn error(s: &str) -> String {
    compile(s, &[]).unwrap_err()
}
fn mesh(out: &[Value]) -> &Value {
    &out.iter().find(|c| c["op"] == "create_mesh").unwrap()["recipe"]
}

#[test]
fn one_box_makes_a_material_a_mesh_and_nodes() {
    let out = run(r##"show box(1m, 20cm, 30mm) |> paint("#ff0000", 0.5)"##);
    let ops: Vec<&str> = out.iter().map(|c| c["op"].as_str().unwrap()).collect();
    assert_eq!(ops, ["create_material", "create_node", "create_mesh", "create_node"]);
    let m = mesh(&out);
    assert_eq!((m["w"].as_f64(), m["h"].as_f64(), m["d"].as_f64()), (Some(1.0), Some(0.2), Some(0.03)));
    assert_eq!(out[0]["base_color"][0], 1.0);
}

#[test]
fn units_are_checked() {
    assert!(error("let w = 1m\nshow box(w + 1, w, w)").starts_with("line 2: can't use '+' between a length and a plain number"));
    assert!(error("show box(1m, 1m, 30deg)").contains("value 3 should be a length, not an angle"));
    // counted as written: the shape before |> is not one of the three
    assert!(error("show sphere(1m) |> move(1m, 2m)").contains("move takes 3 values after the shape, got 2"));
}

#[test]
fn moves_and_turns_become_one_transform() {
    let out = run("show box(1m,2m,3m) |> move(1m,0m,0m) |> rotate_y(90deg) |> scale(2)");
    let m = mesh(&out);
    assert_eq!(m["op"], "transform");
    assert_eq!(m["inner"]["op"], "box");
    let t: Vec<f64> = m["translation"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
    assert!(t[0].abs() < 1e-6 && t[1].abs() < 1e-6 && (t[2] + 2.0).abs() < 1e-6, "{t:?}");
    assert_eq!(m["rotation"][1], "90 deg");
    assert_eq!(m["scale"][0], 2.0);
}

#[test]
fn stretching_a_turned_part_keeps_both_steps() {
    let out = run("show box(1m,1m,1m) |> rotate_z(30deg) |> scale(1,2,1)");
    let m = mesh(&out);
    assert_eq!(m["scale"][1], 2.0);
    assert_eq!(m["inner"]["rotation"][2], "30 deg");
}

#[test]
fn a_mirrored_copy_is_flipped_once() {
    let out = run(r#"show box(1m,1m,1m) |> move(2m,0m,0m) |> mirror("x")"#);
    let ops = mesh(&out)["ops"].as_array().unwrap();
    assert_eq!(ops.len(), 2);
    assert_eq!(ops[1]["translation"][0], -2.0);
    assert_eq!(ops[1]["inner"]["op"], "mirror");
}

#[test]
fn holes_apart_share_a_cut_and_far_ones_are_skipped() {
    let out = run("show box(4m,1m,1m) - (for i in 0..3: box(20cm,2m,2m) |> move(i*1m - 1m,0m,0m)) - (sphere(1m) |> move(50m,0m,0m))");
    let m = mesh(&out);
    assert_eq!(m["op"], "boolean");
    assert_eq!(m["lhs"]["op"], "box");
    assert_eq!(m["rhs"]["ops"].as_array().unwrap().len(), 3);
}

#[test]
fn warps_bind_each_parameter_once_and_fill_omitted_defaults() {
    let src = "warp w(k=1m,t=k*2)=[x+k,y+t,z]\nshow box(1m,1m,1m) |> w";
    for args in ["(1m,k:2m)", "(k:1m,k:2m)"] {
        assert!(error(&format!("{src}{args}")).contains("'k' is given twice"));
    }
    assert_eq!(run(&format!("{src}()")), run(&format!("{src}(1m,2m)")));
    assert_eq!(run(&format!("{src}(t:3m)")), run(&format!("{src}(1m,3m)")));
    assert!(error("warp w(k)=[x+k,y,z]\nshow box(1m,1m,1m) |> w()").contains("needs 'k'"));
}

#[test]
fn a_warp_becomes_formulas() {
    let out = run("warp lean(k) = [x + y*k, y, z - y*y*0.5/1m]\nshow box(1m,1m,1m) |> lean(0.2)");
    let m = mesh(&out);
    assert_eq!(m["op"], "formula_warp");
    assert_eq!(m["x"], "(x+(y*0.2))");
    assert!(error("warp bad(k) = [x*x, y, z]\nshow box(1m,1m,1m) |> bad(1)").contains("must give three lengths"));
}

#[test]
fn parts_turn_about_their_own_point() {
    let out = run("show box(1m,1m,1m)\npart wheel at (2m, 0m, 0m) on body = cylinder(30cm, 10cm) |> move(2m,0m,0m)\n@ {\"op\":\"stats\"}");
    let w = out.iter().find(|c| c["id"] == "wheel").unwrap();
    assert_eq!((&w["parent"], w["translation"][0].as_f64()), (&Value::from("body"), Some(2.0)));
    let m = out.iter().find(|c| c["id"] == "wheel_unpainted").unwrap();
    assert_eq!(m["recipe"]["translation"][0], -2.0);
    assert_eq!(out.last().unwrap()["op"], "stats");
    assert!(error("part a on b = sphere(1m)").contains("has to come first"));
}

#[test]
fn settings_replace_a_let_and_unknown_ones_fail() {
    let set = |n: &str, v: &str| compile("let w = 1m\nshow box(w,w,w)", &[(n.into(), v.into())]);
    assert_eq!(mesh(&set("w", "25cm").unwrap())["w"], 0.25);
    assert!(set("q", "1").unwrap_err().contains("no 'let q'"));
}

#[test]
fn loop_locals_leave_settings_for_file_scope() {
    // The local w is a plain number. Only the file-level w takes the length.
    let script = "for i in 0..2 { let w = i + 1 let next = w + 1 }\nlet w = 1m\nshow box(w,1m,1m)";
    let out = compile(script, &[("w".into(), "25cm + 25cm".into())]).unwrap();
    assert_eq!(mesh(&out)["w"], 0.5);
}

#[test]
fn a_loop_local_alone_is_not_a_setting() {
    for count in [0, 2] {
        let script = format!("for i in 0..{count} {{ let w = i }}\nshow box(1m,1m,1m)");
        let err = compile(&script, &[("w".into(), "2m".into())]).unwrap_err();
        assert!(err.contains("no 'let w'"), "{err}");
    }
}

#[test]
fn the_same_script_gives_the_same_text() {
    let s = "show for i in 0..20: sphere(10cm) |> move(rand(i)*5m, 0m, 0m)";
    assert_eq!(run(s), run(s));
}
