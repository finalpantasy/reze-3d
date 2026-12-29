//! A cut or a `common` whose two shapes never meet says so.
use reze_script::compile;

/// The notes of a script that speak of a cut without effect.
fn said(script: &str) -> Vec<String> {
    let made = reze_script::compile_shared_in(script, &[], std::path::Path::new("."), reze_script::Share::Off, false).unwrap();
    made.notes.into_iter().filter(|n| n.contains("nothing")).collect()
}

#[test]
fn a_hole_in_the_wrong_place_is_told() {
    let n = said("part a = box(40mm,40mm,40mm) - (cylinder(4mm,60mm) |> move(x: 100mm))");
    assert_eq!(n, ["line 1: this cut removes nothing: the cutter never meets the shape, it is 7.6cm away toward +x"]);
    let n = said("part a = box(40mm,40mm,40mm)\n  |> cut(box(10mm,10mm,10mm) |> move(y: -5cm))");
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(n[0].contains("2.5cm away toward -y"), "{n:?}");
    // face on face takes nothing away either
    let n = said("part a = box(40mm,40mm,40mm) - (box(10mm,10mm,10mm) |> move(z: 25mm))");
    assert!(n[0].contains("only touches the +z side"), "{n:?}");
}

#[test]
fn a_common_that_leaves_nothing_is_told() {
    let n = said("part a = box(40mm,40mm,40mm)\npart c = common(box(40mm,40mm,40mm), box(10mm,10mm,10mm) |> move(x: 1m))");
    assert_eq!(n, ["line 2: common leaves nothing: the second shape never meets the first, it is 97.5cm away toward +x"]);
}

#[test]
fn cuts_that_work_stay_silent() {
    assert!(said("part a = box(40mm,40mm,40mm) - cylinder(4mm,60mm)").is_empty());
    // one of the cutters is enough, and so is one turn of a loop
    assert!(said("part a = box(40mm,40mm,40mm) - (cylinder(4mm,60mm) + (cylinder(4mm,60mm) |> move(x: 1m)))").is_empty());
    assert!(said("part a = (for i in 0..3: (box(4cm,4cm,4cm) - (cylinder(4mm,6cm) |> move(x: i*5cm))) |> move(z: i*10cm))").is_empty());
    // nothing to cut, or nothing to cut with
    assert!(said("part b = box(1cm,1cm,1cm)\npart a = box(4cm,4cm,4cm) - nothing()").is_empty());
}

#[test]
fn the_shape_itself_is_not_changed() {
    let with = compile("part a = box(40mm,40mm,40mm) - (cylinder(4mm,60mm) |> move(x: 100mm))", &[]).unwrap();
    let bare = compile("part a = box(40mm,40mm,40mm)", &[]).unwrap();
    let mesh = |c: &[serde_json::Value]| c.iter().find(|c| c["op"] == "create_mesh").map(|c| c["recipe"].clone());
    assert_eq!(mesh(&with), mesh(&bare));
}
