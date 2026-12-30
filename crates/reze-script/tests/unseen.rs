//! `unseen()`: the maker says which faces are never seen.
use serde_json::Value;

fn recipe(src: &str) -> Value {
    let commands = reze_script::compile(src, &[]).unwrap_or_else(|e| panic!("{e}\n{src}"));
    commands.iter().find(|c| c["op"] == "create_mesh").expect("a mesh")["recipe"].clone()
}

const LOOK: &str = r##"|> paint("#344127", 0.4) |> worn(0.5)"##;

#[test]
fn the_word_reaches_the_unwrap_of_a_finished_look() {
    let said = recipe(&format!("show box(40cm,30cm,1cm) |> faces(\"-z\") |> unseen() {LOOK}"));
    assert_eq!(said["marked"], true, "{said}");
    let quiet = recipe(&format!("show box(40cm,30cm,1cm) {LOOK}"));
    assert!(quiet["marked"].is_null(), "{quiet}");
    // a solid finished look never moves against itself: its own walls may hide
    assert_eq!(quiet["hidden"], true, "{quiet}");
}

#[test]
fn a_wrong_face_or_no_face_is_an_error() {
    for (src, says) in [
        ("show box(1m,1m,1m) |> faces(\"bakc\") |> unseen()", "bakc"),
        ("show box(1m,1m,1m) |> unseen()", "choose faces first"),
    ] {
        let e = reze_script::compile(src, &[]).expect_err(src);
        assert!(e.contains(says), "{e}");
    }
}

#[test]
fn a_part_on_a_hinge_is_its_own_mesh_and_hides_nothing_of_another() {
    let src = format!("part tray = box(30cm,10cm,20cm) {LOOK}\npart lid = box(30cm,1cm,20cm) |> move(0m,11cm,0m) {LOOK}");
    let commands = reze_script::compile(&src, &[]).unwrap();
    assert_eq!(commands.iter().filter(|c| c["op"] == "create_mesh" && c["recipe"]["op"] == "unwrap_uv").count(), 2);
}
