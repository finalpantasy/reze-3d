//! A side between two rounded corners goes to the corners by need: only two radii that are too large
//! together are cut, to half the side each.
use reze_geom::{eval_geom_op, outline::open_sides};
use serde_json::json;
use std::f64::consts::PI;

/// Area of a plate with these corners, 1 m thick and with sharp rims.
fn area(corners: &[[f64; 3]]) -> f64 {
    let v = json!({"op": "outline_solid", "corners": corners, "depth": 1.0, "edge": 0.0, "detail": 1e-6});
    eval_geom_op(&serde_json::from_value(v).unwrap(), true).unwrap().0.signed_volume()
}
/// What a square corner loses when it is rounded.
fn lost(r: f64) -> f64 {
    r * r * (1.0 - PI / 4.0)
}
fn close(have: f64, want: f64) {
    assert!((have - want).abs() < 2e-5, "{have} is not {want}");
}

#[test]
fn one_round_corner_between_sharp_ones_can_use_whole_sides() {
    for r in [0.2, 0.5, 0.6, 0.99] {
        close(area(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, r], [0.0, 1.0, 0.0]]), 1.0 - lost(r));
    }
}

#[test]
fn a_large_and_a_small_corner_share_a_side() {
    let square = |a: f64, b: f64| area(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, a], [0.0, 1.0, b]]);
    close(square(0.7, 0.2), 1.0 - lost(0.7) - lost(0.2));
    // together too large: the small one keeps its size, the large one gets what is left
    close(square(0.9, 0.2), 1.0 - lost(0.7984) - lost(0.2));
    // both over half: half each, as it always was
    close(square(0.9, 0.7), 1.0 - 2.0 * lost(0.499));
}

#[test]
fn sharp_corners_and_open_ends_need_nothing() {
    let way = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 3.0, 0.0], [5.0, 3.0, 0.0]];
    let open = open_sides(&way, &[0.4; 4], false);
    // a square corner of radius 0.4 takes 0.4 of a side
    assert_eq!(open[1][0], 1.0);
    for (have, want) in [(open[1][1], 2.6), (open[2][0], 2.6), (open[2][1], 4.0)] {
        assert!((have - want).abs() < 1e-12, "{open:?}");
    }
    // a point on a straight line is no corner
    let line = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 2.0, 0.0]];
    assert_eq!(open_sides(&line, &[0.9; 4], false)[2], [1.0, 2.0]);
}
