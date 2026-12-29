//! What the nodes and meshes of a script are called in the file.

use reze_script::{compile, compile_given, Share};
use serde_json::Value;

fn nodes(source: &str) -> Vec<String> {
    let c = compile(source, &[]).unwrap();
    c.iter().filter(|c| c["op"] == "create_node").filter_map(|c| c["id"].as_str().map(String::from)).collect()
}

fn ids(c: &[Value], op: &str) -> Vec<String> {
    c.iter().filter(|c| c["op"] == op).filter_map(|c| c["id"].as_str().map(String::from)).collect()
}

#[test]
fn meshes_are_named_after_their_part_and_stay_short_and_unique() {
    let source = r##"
show box(10cm, 10cm, 10cm)
part gearbox_mount on body = (box(1cm, 1cm, 1cm) |> move(0m, 10cm, 0m) |> paint("#808080")) + (box(1cm, 1cm, 1cm) |> move(5cm, 10cm, 0m) |> paint("#ff0000"))
part gearbox_mount_paint on body = box(1cm, 1cm, 1cm) |> move(0m, -10cm, 0m)
"##;
    let mut all = nodes(source);
    let made = all.len();
    for want in ["gearbox_mount_paint", "gearbox_mount_paint_2", "gearbox_mount_paint_3", "gearbox_mount_paint_unpainted"] {
        assert!(all.iter().any(|n| n == want), "{want} in {all:?}");
    }
    all.sort();
    all.dedup();
    assert_eq!(all.len(), made, "a name is used twice: {all:?}");
    let c = compile(source, &[]).unwrap();
    assert!(ids(&c, "create_mesh").iter().all(|id| id.len() <= "gearbox_mount_paint_unpainted".len()));
}

/// The node names of a script built with every named piece apart.
fn apart(source: &str) -> Vec<String> {
    let given = (&[] as &[(String, String)], std::path::Path::new("."), (Share::Auto, false, true));
    let c = compile_given(source, given).unwrap().commands;
    let all = c.iter().flat_map(|c| if c["op"] == "batch" { c["ops"].as_array().unwrap().clone() } else { vec![c.clone()] });
    all.filter(|c| c["op"] == "create_node").filter_map(|c| c["id"].as_str().map(String::from)).collect()
}

fn count(all: &[String], start: &str) -> usize {
    all.iter().filter(|n| n.starts_with(start)).count()
}

const BOLTS: &str = r##"
show box(20cm,2cm,20cm) |> paint("#888888")
part plate on body = (for i in 0..3: name(cylinder(1cm,3cm,24) |> move(i*5cm,3cm,0m), "bolt", i))
"##;

#[test]
fn named_pieces_come_out_as_nodes_of_their_own_when_asked() {
    let all = apart(BOLTS);
    for want in ["plate_bolt_0", "plate_bolt_1", "plate_bolt_2"] {
        assert!(all.iter().any(|n| n == want), "{want} in {all:?}");
    }
    // as before when not asked
    assert_eq!(nodes(BOLTS), ["body", "body_paint", "plate", "plate_unpainted"]);
}

#[test]
fn library_fasteners_are_each_a_piece() {
    let lib = |call: &str| apart(&format!("use \"parts\"\nshow box(1cm,1cm,1cm)\npart p on body = {call}"));
    // two studs, each a nut and its washer
    let all = lib("pillow_block()");
    assert_eq!((count(&all, "p_nut_washer_"), count(&all, "p_nut_")), (2, 4), "{all:?}");
    let all = lib("junction_box()");
    assert_eq!(count(&all, "p_screw_"), 4, "{all:?}");
    let all = lib("disc_wheel(studs: 8)");
    assert_eq!(count(&all, "p_nut_"), 8, "{all:?}");
    // two calls in one part stay apart, and no name is used twice
    let mut all = lib("hex_bolt() + move(hex_bolt(), x: 20cm)");
    assert_eq!(count(&all, "p_bolt_washer_"), 2, "{all:?}");
    let made = all.len();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), made);
}

#[test]
fn a_value_given_with_an_equals_sign_is_told_to_use_a_colon() {
    let e = compile("use \"parts\"\nshow pillow_block(shaft = 30mm)", &[]).unwrap_err();
    assert!(e.contains("`shaft: value`") && e.contains("colon"), "{e}");
}

#[test]
fn print_shows_measured_values() {
    let given = (&[] as &[(String, String)], std::path::Path::new("."), (Share::Off, false, false));
    let source = "let a = box(30cm, 2m, 5mm)\nshow a\nprint tall = height(a)\nprint wide = width(a)\nfor i in 0..2: print turn = i*90deg\nprint all = size(a)";
    let made = compile_given(source, given).unwrap();
    assert_eq!(
        made.printed,
        ["line 3: tall = 2m", "line 4: wide = 30cm", "line 5: turn = 0deg", "line 5: turn = 90deg", "line 6: all = [30cm, 2m, 5mm]"]
    );
}

#[test]
fn a_damper_that_cannot_work_is_refused_with_the_limit() {
    let show = |call: &str| compile(&format!("use \"parts\"\nshow {call}"), &[]);
    let e = show("damper(shut: 30cm, stroke: 25cm)").unwrap_err();
    assert!(e.contains("lower eye") && e.contains("at most 20.12cm"), "{e}");
    assert!(show("damper(shut: 30cm, stroke: 20cm)").is_ok());
    assert!(show("damper()").is_ok());
}
