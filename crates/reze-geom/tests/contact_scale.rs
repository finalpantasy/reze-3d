//! Automatic joins use nearby faces to decide whether to fuse two parts.
use reze_geom::{csg::face_to_face, eval_geom_op, ops::merge_meshes};
use reze_types::MeshData;
use serde_json::json;

fn cube(w: f32, at: [f32; 3]) -> MeshData {
    let op = json!({"op": "box", "w":1., "h":1., "d":1.});
    let mut m = eval_geom_op(&serde_json::from_value(op).unwrap(), true)
        .unwrap()
        .0;
    for p in &mut m.positions {
        *p = std::array::from_fn(|i| p[i] * w + at[i]);
    }
    m
}

fn contact(a: &MeshData, b: &MeshData, expected: bool) {
    assert_eq!(face_to_face(a, b), expected);
    assert_eq!(face_to_face(b, a), expected);
}

#[test]
fn a_shared_face_still_counts_below_the_written_rounding_step() {
    for side in [1e-3, 1e-5, 1e-6, 1e-7, 1e-8] {
        let a = cube(side, [0.; 3]);
        for offset in [0., 0.25, 0.75, 0.99] {
            contact(&a, &cube(side, [side, offset * side, 0.]), true);
        }
        contact(&a, &cube(side, [side, side, 0.]), false);
        contact(&a, &cube(side, [side, side, side]), false);
        contact(&a, &cube(side, [1.05 * side, 0., 0.]), false);
    }
}

#[test]
fn a_distant_part_does_not_hide_a_real_face_contact() {
    let a = merge_meshes(&[cube(0.001, [0.; 3]), cube(1., [8192., 0., 0.])]).unwrap();
    contact(&a, &cube(0.001, [0.001, 0., 0.]), true);
    contact(&a, &cube(0.001, [0.001, 0.001, 0.]), false);
}

#[test]
fn a_distant_part_cannot_turn_a_real_gap_into_contact() {
    let a = merge_meshes(&[cube(1., [0.; 3]), cube(1., [8192., 0., 0.])]).unwrap();
    contact(&a, &cube(1., [1.001, 0., 0.]), false);
    contact(&a, &cube(1., [1.0000002, 0., 0.]), true);
}

#[test]
fn a_wide_slab_with_a_narrow_shared_face_can_join() {
    let a = cube(1., [0.; 3]);
    let mut b = cube(1., [1., 0., 0.]);
    for p in &mut b.positions {
        p[1] *= 1e-6;
    }
    contact(&a, &b, true);
}

#[test]
fn a_real_gap_is_still_open_after_union_near_a_distant_part() {
    let a = merge_meshes(&[cube(1., [0.; 3]), cube(1., [8192., 0., 0.])]).unwrap();
    let b = cube(1., [1.001, 0., 0.]);
    for (left, right) in [(&a, &b), (&b, &a)] {
        let union = reze_geom::csg::boolean_csg(reze_ops::BooleanOp::Union, left, right).unwrap();
        assert!(
            (union.signed_volume() - 3.).abs() < 1e-6,
            "{}",
            union.signed_volume()
        );
        assert!(!union.indices.iter().any(|tri| {
            let [x, y, z] = tri.map(|i| union.positions[i as usize][0]);
            x.min(y).min(z) <= 0.5 && x.max(y).max(z) > 0.5
        }));
    }
}

#[test]
fn translating_both_solids_parallel_to_the_face_keeps_the_gap() {
    let a = cube(1., [0., 8192., 0.]);
    let b = cube(1., [1.001, 8192., 0.]);
    contact(&a, &b, false);
    let union = reze_geom::csg::boolean_csg(reze_ops::BooleanOp::Union, &a, &b).unwrap();
    assert!(
        (union.signed_volume() - 2.).abs() < 1e-6,
        "{}",
        union.signed_volume()
    );
    // Along the normal itself, a single float step still counts as rounding.
    let a = cube(1., [8192., 0., 0.]);
    let b = cube(1., [8193.001, 0., 0.]);
    contact(&a, &b, true);
}

#[test]
fn a_small_union_keeps_a_real_step_below_the_written_rounding_allowance() {
    for (side, shift) in [
        (1e-6f32, 0.25),
        (5e-7, 0.5),
        (2e-7, 1.0),
        (1e-8, 0.5),
        (2e-6, 1.05),
    ] {
        let a = cube(side, [0.; 3]);
        let b = cube(side, [side * shift, 0., 0.]);
        for (left, right) in [(&a, &b), (&b, &a)] {
            let union =
                reze_geom::csg::boolean_csg(reze_ops::BooleanOp::Union, left, right).unwrap();
            assert!(reze_geom::modify::is_watertight(&union));
            let volume = union.signed_volume() / f64::from(side).powi(3);
            assert!(
                (volume - f64::from(1. + shift.min(1.))).abs() < 1e-5,
                "{side} m, offset {shift}, union volume {volume}"
            );
        }
    }
}

#[test]
fn healing_an_adjacent_seam_does_not_bridge_a_gap_on_another_axis() {
    let a = merge_meshes(&[cube(1., [0.; 3]), cube(1., [8192., 0., 0.])]).unwrap();
    let b = merge_meshes(&[cube(1., [1.001, 0., 0.]), cube(1., [0., 1.0000002, 0.])]).unwrap();
    for (left, right) in [(&a, &b), (&b, &a)] {
        let union = reze_geom::csg::boolean_csg(reze_ops::BooleanOp::Union, left, right).unwrap();
        assert!(
            (union.signed_volume() - 4.).abs() < 1e-6,
            "{}",
            union.signed_volume()
        );
        assert!(!union.indices.iter().any(|tri| {
            let [x, y, z] = tri.map(|i| union.positions[i as usize][0]);
            x.min(y).min(z) <= 0.5 && x.max(y).max(z) > 0.5
        }));
    }
}

#[test]
fn a_tiny_unrelated_detail_does_not_prevent_an_ordinary_face_join() {
    let a = merge_meshes(&[cube(1., [0., 2., 0.]), cube(4e-6, [0.; 3])]).unwrap();
    let b = cube(1., [1.0000002, 2., 0.]);
    contact(&a, &b, true);
    for (left, right) in [(&a, &b), (&b, &a)] {
        let union = reze_geom::csg::boolean_csg(reze_ops::BooleanOp::Union, left, right).unwrap();
        let seam = union
            .indices
            .iter()
            .filter(|tri| {
                tri.iter()
                    .all(|&i| (union.positions[i as usize][0] - 0.5).abs() < 1e-5)
            })
            .count();
        assert_eq!(seam, 0);
        let small = union
            .indices
            .iter()
            .filter(|tri| tri.iter().all(|&i| union.positions[i as usize][1] < 1.))
            .count();
        assert_eq!(small, 12);
    }
}
