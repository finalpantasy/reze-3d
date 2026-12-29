//! Unit tests for Item 4 (`WeightRegion::Transformed`) and Item 5 (`MirrorReport` / `EditReport`).

use glam::{DMat4, DQuat, DVec3};
use reze_creature::weights::{
    apply_edits_report, validate_weights, weight_mirror_report, weight_paint, BlendMode,
    MAX_UNMATCHED_SAMPLES,
};
use serde_json::json;

#[test]
fn item5_weight_mirror_reports_exact_unmatched_count_and_positions() {
    let bones = ["spine", "arm_l", "arm_r"];
    // Asymmetric mesh:
    // - #0 at x=0 (centerline, matched)
    // - #1 at +0.3 <-> #2 at -0.3 (matched pair)
    // - #3 at -0.7, y=0.2, z=0.1 (no match on +x!)
    // - #4 at -1.2, y=0.8, z=-0.4 (no match on +x!)
    // - #5 at +0.9, y=0.5, z=0.0 (source-only when from_left=true; unmatched when from_left=false)
    let pos = [
        [0.0, 0.5, 0.0],
        [0.3, 0.5, 0.0],
        [-0.3, 0.5, 0.0],
        [-0.7, 0.2, 0.1],
        [-1.2, 0.8, -0.4],
        [0.9, 0.5, 0.0],
    ];
    let mut w = vec![
        ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
        ([1, 0, 0, 0], [0.8, 0.2, 0.0, 0.0]),
        ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
        ([2, 0, 0, 0], [0.6, 0.4, 0.0, 0.0]),
        ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
        ([1, 0, 0, 0], [0.9, 0.1, 0.0, 0.0]),
    ];

    let rep = weight_mirror_report(&pos, &[], &mut w, &bones, None, true).unwrap();
    assert_eq!(rep.changed, 1, "only #2 should be updated");
    assert_eq!(rep.unmatched, 2, "must report exact unmatched count (#3 and #4)");
    assert_eq!(rep.unmatched_vertices.len(), 2);
    assert_eq!(rep.unmatched_vertices[0].0, 3);
    assert_eq!(rep.unmatched_vertices[1].0, 4);
    assert_eq!(rep.unmatched_vertices[0].1, pos[3]);
    assert_eq!(rep.unmatched_vertices[1].1, pos[4]);
    let msg = rep.summary().expect("summary must be present when unmatched > 0");
    assert!(msg.contains("2 points"), "{msg}");
    assert!(msg.contains("+x to -x"), "{msg}");
    assert!(msg.contains("#3 [-0.700, 0.200, 0.100]"), "{msg}");
    assert!(msg.contains("#4 [-1.200, 0.800, -0.400]"), "{msg}");
    validate_weights(&w, pos.len(), bones.len()).unwrap();

    // Now test reverse direction (from_left=false): only #5 on +x has no match on -x.
    let rep_r = weight_mirror_report(&pos, &[], &mut w, &bones, None, false).unwrap();
    assert_eq!(rep_r.unmatched, 1);
    assert_eq!(rep_r.unmatched_vertices, vec![(5, pos[5])]);
    let msg_r = rep_r.summary().unwrap();
    assert!(msg_r.contains("1 point "), "{msg_r}");
    assert!(msg_r.contains("-x to +x"), "{msg_r}");
    assert!(msg_r.contains("#5 [0.900, 0.500, 0.000]"), "{msg_r}");
}

#[test]
fn item5_weight_mirror_caps_samples_but_keeps_exact_count() {
    let bones = ["spine", "arm_l", "arm_r"];
    let mut pos = vec![[0.5, 0.0, 0.0]];
    let total_unmatched = MAX_UNMATCHED_SAMPLES + 7;
    for i in 0..total_unmatched {
        pos.push([-1.0 - i as f32 * 0.25, 0.0, 0.0]);
    }
    let mut w = vec![([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]); pos.len()];
    let report = apply_edits_report(
        &pos,
        &[],
        &[],
        &mut w,
        &bones,
        &[],
        &[json!({"op": "weight_mirror", "from": "left"})],
    )
    .unwrap();
    assert_eq!(report.mirror_reports.len(), 1);
    let mr = &report.mirror_reports[0];
    assert_eq!(mr.unmatched, total_unmatched);
    assert_eq!(mr.unmatched_vertices.len(), MAX_UNMATCHED_SAMPLES);
    let msg = mr.summary().unwrap();
    assert!(msg.contains(&format!("{total_unmatched} points")), "{msg}");
    assert!(msg.contains("7 more"), "{msg}");
}

#[test]
fn item5_symmetric_mesh_reports_zero_unmatched() {
    let bones = ["spine", "arm_l", "arm_r"];
    let pos = [[0.0, 0.0, 0.0], [0.4, 0.2, 0.1], [-0.4, 0.2, 0.1]];
    let mut w = vec![([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]); 3];
    let rep = weight_mirror_report(&pos, &[], &mut w, &bones, None, true).unwrap();
    assert_eq!(rep.unmatched, 0);
    assert!(rep.unmatched_vertices.is_empty());
    assert!(rep.summary().is_none());
}

#[test]
fn item4_in_space_region_tracks_translation_rotation_and_nonuniform_scale_with_normals() {
    let bones = ["root", "arm"];
    // Original vertices & normals at rest
    let p0 = [
        DVec3::new(0.2, 0.5, 0.0), // inside ball & facing +Y
        DVec3::new(0.2, 0.5, 0.0), // inside ball & facing -Y (should be rejected by normal filter!)
        DVec3::new(-0.5, 0.5, 0.0), // outside ball
    ];
    let n0 = [DVec3::Y, DVec3::NEG_Y, DVec3::Y];

    // Compose non-uniform scale + rotation + translation
    let m = DMat4::from_scale_rotation_translation(
        DVec3::new(2.0, 0.5, 1.0),
        DQuat::from_rotation_z(0.9),
        DVec3::new(1.5, -0.7, 0.3),
    );
    let inv = m.inverse();
    let nmat_fwd = glam::DMat3::from_mat4(m).inverse().transpose();
    let pos: Vec<[f32; 3]> = p0.iter().map(|p| m.transform_point3(*p).as_vec3().to_array()).collect();
    let nrm: Vec<[f32; 3]> = n0.iter().map(|n| (nmat_fwd * *n).normalize().as_vec3().to_array()).collect();

    let region_json = json!({
        "in_space": {
            "inv": inv.to_cols_array(),
            "where": {
                "and": [
                    {"in_ball": {"at": [0.2, 0.5, 0.0], "r": 0.1}},
                    {"facing": {"dir": [0.0, 1.0, 0.0], "angle": 30.0}}
                ]
            }
        }
    });
    let region = reze_creature::weights::WeightRegion::from_json(&region_json, 0.0).unwrap();
    let mut w = vec![([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]); 3];
    let changed = weight_paint(&pos, &nrm, &mut w, &bones, &[None, Some(0)], "arm", 0.9, BlendMode::Set, &region).unwrap();
    assert_eq!(changed, 1, "only vertex #0 should match after inverse transform + normal transform");
    assert_eq!(w[0].0[0], 1);
    assert!((w[0].1[0] - 0.9).abs() < 1e-5);
    assert_eq!(w[1], ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]));
    assert_eq!(w[2], ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]));
    validate_weights(&w, 3, 2).unwrap();

    // Singular matrix must be rejected cleanly.
    let bad = json!({"in_space": {"inv": DMat4::ZERO.to_cols_array(), "where": "all"}});
    assert!(reze_creature::weights::WeightRegion::from_json(&bad, 0.0).is_err());
}
