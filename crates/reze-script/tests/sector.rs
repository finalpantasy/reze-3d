//! A partial turn keeps the established point-list and named-sides forms.
use reze_geom::{eval_geom_op, modify::is_watertight};
use reze_script::compile;
use serde_json::Value;

fn recipe(expr: &str) -> Value {
    compile(&format!("show {expr}"), &[])
        .unwrap()
        .into_iter()
        .find(|c| c["op"] == "create_mesh")
        .unwrap()["recipe"]
        .clone()
}

#[test]
fn full_turn_is_byte_compatible() {
    let base = recipe("lathe(16, 1m,0m, 1m,1m)");
    assert_eq!(base["angle"], "360 deg");
    assert_eq!(base, recipe("lathe(1m,0m, 1m,1m, sides: 16)"));
    assert_eq!(base, recipe("lathe(16, 1m,0m, 1m,1m, angle: 1turn)"));
}

#[test]
fn quarter_turn_builds_a_closed_mesh_in_the_expected_quadrant() {
    let angle = recipe("lathe(24, 1m,0m, 1m,1m, angle: 90deg)");
    assert_eq!(
        angle,
        recipe("lathe(1m,0m, 1m,1m, angle: 0.25turn, sides: 24)")
    );
    let op = serde_json::from_value(angle).unwrap();
    let (m, _) = eval_geom_op(&op, true).unwrap();
    assert!(is_watertight(&m));
    assert!(m
        .positions
        .iter()
        .all(|p| p[0] >= -0.00001 && p[2] <= 0.00001));
    assert!((m.signed_volume() as f64 - std::f64::consts::FRAC_PI_4).abs() < 0.001);
}

#[test]
fn sector_dimensions_follow_the_actual_rings_and_end_caps() {
    for (points, expr, want) in [
        ("0.5m,0m, 1m,0m, 1m,1m, 0.5m,1m, 0.5m,0m", "min_x(a)", 0.25),
        ("1m,0m, 1m,1m", "min_x(a)", 0.0),
        ("1m,0m, 1m,1m", "width(a)", 1.0),
        ("1m,0m, 1m,1m", "depth(a)", 60f64.to_radians().sin()),
    ] {
        let script = format!(
            "let a = lathe(12, {points}, angle: 60deg)\npart probe = box(1m, 100m + {expr}, 1m)"
        );
        let res = compile(&script, &[]).unwrap();
        let m = res.iter().rfind(|v| v["op"] == "create_mesh").unwrap();
        let actual = m["recipe"]["h"].as_f64().unwrap() - 100.0;
        assert!(
            (actual - want).abs() < 0.00001,
            "{script}: {actual}, expected {want}"
        );
    }
}

#[test]
fn reject_bad_sweep_without_reinterpreting_the_outline() {
    for arg in ["0deg", "-2deg", "400deg", "2m", "90", "30deg, angle: 50deg"] {
        let s = format!("show lathe(8, 1m,0m, 1m,1m, angle: {arg})");
        let err = compile(&s, &[]).expect_err(&s);
        assert!(err.contains("angle"), "{err}");
    }
    assert!(compile("show lathe(8,1m,0m,1m,90deg)", &[]).is_err());
    assert!(compile("show lathe(8,1m,0m,1m,1m,90deg)", &[]).is_err());
}
