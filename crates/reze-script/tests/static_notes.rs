//! The checker needs separate part names even when neither part has a joint.

use std::path::Path;

use reze_script::compile_in;
use serde_json::json;

const PAIR: &str = "let cube = box(1m,1m,1m)
part A at (0m,0m,0m) = cube
part B at (75cm,17cm,14cm) = cube |> move(75cm,17cm,14cm)";

#[test]
fn top_level_static_parts_keep_their_names_and_pivots() {
    let out = compile_in(PAIR, &[], Path::new(".")).unwrap();
    let notes = out.motion.expect("separate parts need overlap checks");
    assert_eq!(
        notes["parts"],
        json!([
            {"name": "A", "kind": "none", "at": [0.0, 0.0, 0.0]},
            {"name": "B", "kind": "none", "at": [0.75, 0.17, 0.14]}
        ])
    );
    assert_eq!(notes["clips"], json!([]));
    assert!(!out.commands.iter().any(|c| c["op"] == "create_clip"));
}

#[test]
fn one_part_or_several_shows_have_no_pair_to_check() {
    for s in [
        "part A = box(1m,1m,1m)",
        "show box(1m,1m,1m)\nshow sphere(1m)",
    ] {
        assert!(compile_in(s, &[], Path::new(".")).unwrap().motion.is_none());
    }
}

#[test]
fn imported_static_parts_are_still_an_ordinary_shape() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("static_notes_import");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("pair.rz"), PAIR).unwrap();
    // A rig would reject the nonuniform scale. Its part names must not leak into the caller.
    let out = compile_in("use \"pair.rz\"\nshow pair |> scale(1,2,1)", &[], &dir).unwrap();
    assert!(out.motion.is_none());
}
