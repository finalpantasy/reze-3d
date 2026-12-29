//! Words that mean the same are taken the same way everywhere.

fn same(a: &str, b: &str) {
    let build = |s: &str| reze_script::compile(s, &[]).unwrap_or_else(|e| panic!("{e}\n{s}"));
    assert_eq!(build(a), build(b), "{a}\n{b}");
}

#[test]
fn a_rule_takes_the_plain_names_of_the_sides() {
    for (word, sign) in [("up", "+y"), ("down", "-y"), ("left", "+x"), ("right", "-x"), ("front", "+z"), ("back", "-z")] {
        let s = |side: &str| format!("show box(1m, 1m, 1m) |> faces(facing(\"{side}\", 30deg)) |> extrude(10cm)");
        same(&s(word), &s(sign));
    }
}

#[test]
fn a_direction_nobody_knows_is_still_refused() {
    let e = reze_script::compile("show box(1m, 1m, 1m) |> faces(facing(\"sideways\", 30deg)) |> extrude(10cm)", &[]).unwrap_err();
    assert!(e.contains("not a direction"), "{e}");
}

#[test]
fn near_takes_its_points_in_a_list() {
    let s = |p: &str| format!("show box(1m, 1m, 1m) |> paint(\"#808080\") |> coat(near({p}, 5cm), paint(\"#202020\"))");
    same(&s("[[0m, 0m, 50cm], [30cm, 0m, 50cm]]"), &s("[0m, 0m, 50cm], [30cm, 0m, 50cm]"));
}

#[test]
fn a_mirror_that_copies_a_part_onto_itself_is_told() {
    let notes = |s: &str| reze_script::compile_in(s, &[], std::path::Path::new(".")).unwrap().notes;
    let twice = notes("show (box(1m, 1m, 1m) + (box(10cm, 10cm, 10cm) |> move(2m, 0m, 0m))) |> mirror(\"x\")");
    assert!(twice.iter().any(|n| n.contains("mirror: 1 of 2 pieces")), "{twice:?}");
    assert!(notes("show box(1m, 1m, 1m) |> move(2m, 0m, 0m) |> mirror(\"x\")").is_empty());
}

#[test]
fn a_socket_faces_up_by_name() {
    let s = |w: &str| format!("part a = box(1m, 1m, 1m)\nsocket top at (0m, 50cm, 0m) on a facing {w}");
    same(&s("up"), &s("y"));
    same(&s("back"), &s("-z"));
}
