use reze_geom::{eval_geom_op, modify::is_watertight};
use std::f64::consts::TAU;

fn compiled(src: &str) -> serde_json::Value {
    let cmds = reze_script::compile(src, &[]).expect("compile script");
    let cmd = cmds.iter().find(|c| c["op"] == "create_mesh").unwrap();
    let saved = serde_json::to_string(&cmd["recipe"]).unwrap();
    serde_json::from_str(&saved).unwrap()
}

fn check(turns: i32, offset: f64) {
    let degrees = turns * 360;
    let src =
        format!("show box(1m,1m,0.125m) |> move(0m,{offset}m,0m) |> twist({degrees}deg / 1m)");
    let recipe = compiled(&src);
    assert_eq!(recipe["op"], "formula_warp");
    let op = serde_json::from_value(recipe).unwrap();
    let (m, notes) = eval_geom_op(&op, true).expect("twist saved recipe");
    let (lo, hi) = m.bounds();
    assert!(hi[2] - lo[2] > 0.99, "depth {}, {notes:?}", hi[2] - lo[2]);
    assert!(is_watertight(&m));
    assert!((m.signed_volume() / 0.125 - 1.0).abs() < 0.02);
    assert!(
        !notes.iter().any(|n| n.contains("passes through itself")),
        "{notes:?}"
    );
    m.validate().unwrap();
    // At each quarter turn, follow the same corner. The rotation uses
    // absolute y even when the bottom of the bar is above or below zero.
    for i in 0..=4 * turns.abs() {
        let y = offset - 0.5 + i as f64 / (4 * turns.abs()) as f64;
        let (s, c) = (y * turns as f64 * TAU).sin_cos();
        let corner = [0.5 * c + 0.0625 * s, y, 0.0625 * c - 0.5 * s];
        assert!(
            m.positions
                .iter()
                .any(|p| (0..3).all(|k| (f64::from(p[k]) - corner[k]).abs() < 2e-5)),
            "missing corner {corner:?}"
        );
    }
}

#[test]
fn four_turns_survive_recipe_replay() {
    check(4, 0.);
}
#[test]
fn reversed_turns_keep_their_sign() {
    check(-8, 0.);
}
#[test]
fn an_offset_preserves_the_starting_angle() {
    check(4, 0.03125);
}

#[test]
fn replacing_the_prelude_twist_does_not_add_turns() {
    let recipe = compiled("warp twist(d) = [x+d,y,z]\nshow box(1m,1m,0.125m) |> twist(1m)");
    let (m, _) = eval_geom_op(&serde_json::from_value(recipe).unwrap(), true).unwrap();
    assert_eq!(m.indices.len(), 12);
    assert_eq!(m.bounds().0, [0.5, -0.5, -0.0625]);
}

#[test]
fn excessive_script_rotations_fail_before_subdivision() {
    let recipe = compiled("show box(1m,1m,0.125m) |> twist(3600000deg / 1m)");
    let err = eval_geom_op(&serde_json::from_value(recipe).unwrap(), true).unwrap_err();
    assert!(
        err.message.contains("twist") && err.message.contains("triangles"),
        "{err}"
    );
}
