//! Every step count up to the limit is real, and a bevel that is too wide says what was made.
use reze_geom::{bevel::MAX_STEPS, eval_geom_op};
use reze_types::{MeshData, RezeResult};
use serde_json::json;

fn bevel(width: f64, steps: u32) -> RezeResult<(MeshData, Vec<String>)> {
    let v = json!({"op": "bevel", "width": width, "segments": steps, "angle_threshold_deg": 30.0,
        "inner": {"op": "box", "w": 0.1, "h": 0.1, "d": 0.1}});
    eval_geom_op(&serde_json::from_value(v).unwrap(), true).map(|r| (r.0, r.1))
}

#[test]
fn each_step_count_is_made_as_asked() {
    for steps in [1, 4, 16, 17, 32] {
        let (m, notes) = bevel(0.005, steps).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        // the strip along one edge, seen from its end: its points at mid-length lie on steps + 1 lines
        let mut ends: Vec<[i64; 2]> = m
            .positions
            .iter()
            .filter(|p| p[0] > 0.0449 && p[1] > 0.0449 && (p[2].abs() - 0.045).abs() < 1e-5)
            .map(|p| [(p[0] as f64 * 1e7).round() as i64, (p[1] as f64 * 1e7).round() as i64])
            .collect();
        ends.sort();
        ends.dedup_by(|a, b| (a[0] - b[0]).abs() < 5 && (a[1] - b[1]).abs() < 5);
        assert_eq!(ends.len(), steps as usize + 1, "{steps} steps: {ends:?}");
    }
}

#[test]
fn step_counts_past_the_limit_are_refused() {
    for steps in [0, MAX_STEPS + 1] {
        let e = bevel(0.005, steps).unwrap_err().to_string();
        assert!(e.contains("1 to 32") && e.contains(&steps.to_string()), "{e}");
    }
}

#[test]
fn a_bevel_wider_than_the_shape_reports_the_width_it_made() {
    let (m, notes) = bevel(0.07, 4).unwrap();
    assert_eq!(notes.len(), 1, "{notes:?}");
    let made: f64 = notes[0].split("clamped to ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
    assert!(notes[0].contains("70.000 mm") && made < 50.0, "{notes:?}");
    // the flat part left of the top face ends where the bevel starts
    let flat = m.positions.iter().filter(|p| p[1] > 0.05 - 1e-6).map(|p| p[0]).fold(0.0f32, f32::max);
    let real = 50.0 - flat as f64 * 1000.0;
    println!("made {made}, measured {real}");
    assert!((real - made).abs() < 0.01, "says {made} mm, the shape has {real} mm");
}

/// One short edge narrows the bevel only around itself, and the remark says where.
#[test]
fn a_short_edge_does_not_thin_the_whole_bevel() {
    // a plate 1 m wide and 20 cm thick with a 0.5 mm step at one end
    let line = [[0.0, 0.0], [1.0, 0.0], [1.0, 0.5], [0.6, 0.5], [0.6, 0.5005], [0.0, 0.5005]];
    let op = serde_json::from_value(json!({
        "op": "bevel", "width": 0.005, "segments": 3, "angle_threshold_deg": 30.0,
        "inner": {"op": "extrude_profile", "outer": line, "depth": 0.2}
    }))
    .unwrap();
    let (m, notes, ..) = eval_geom_op(&op, true).unwrap();
    assert!(notes.len() == 1 && notes[0].contains("near (0.") && notes[0].contains("too short"), "{notes:?}");
    assert!(reze_geom::modify::is_watertight(&m) && m.signed_volume() > 0.0);
    // the far bottom corner at x = 1, y = 0 has the full 5 mm
    let near = m.positions.iter().filter(|p| p[1] < 1e-6).map(|p| p[0]).fold(0.0f32, f32::max);
    assert!((near - 0.995).abs() < 1e-4, "{near}");
}
