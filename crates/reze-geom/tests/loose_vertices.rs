//! Loose vertices must not move seam corners or set the precision of a cut.
use reze_geom::{csg::boolean_csg, eval_geom_op, modify::is_watertight};
use reze_ops::BooleanOp::{Difference, Intersection, Union};
use reze_types::MeshData;
use serde_json::json;

fn cube(side: f64, at: [f64; 3]) -> MeshData {
    let b = json!({"op":"box","w":side,"h":side,"d":side});
    let op = json!({"op":"transform","translation":at,"inner":b});
    eval_geom_op(&serde_json::from_value(op).unwrap(), true)
        .unwrap()
        .0
}

fn prepend(m: &mut MeshData, p: [f32; 3]) {
    m.positions.insert(0, p);
    m.normals.insert(0, [1., 0., 0.]);
    m.uvs.insert(0, [0.125, 0.75]);
    for i in m.indices.iter_mut().flatten() {
        *i += 1;
    }
    m.validate().unwrap();
}

#[test]
fn cuts_ignore_a_distant_unreferenced_vertex_on_either_operand() {
    for (side, offset) in [(1., 1e9), (0.001, 8192.)] {
        for left in [true, false] {
            let mut a = cube(side, [0.; 3]);
            let mut b = cube(side, [side / 2., 0., 0.]);
            prepend(if left { &mut a } else { &mut b }, [offset, 0., 0.]);
            for (op, factor) in [(Union, 1.5), (Difference, 0.5), (Intersection, 0.5)] {
                let result = boolean_csg(op, &a, &b).unwrap();
                result.validate().unwrap();
                assert!(is_watertight(&result));
                let expected = factor * side.powi(3);
                assert!((result.signed_volume() - expected).abs() < 1e-6 * expected);
            }
        }
    }
}

#[test]
fn a_loose_vertex_cannot_bridge_a_gap_in_a_shell() {
    let mut m = MeshData {
        positions: vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [0., 0., 1.],
            [0., 0., 1.5e-6],
        ],
        normals: vec![[1., 0., 0.]; 5],
        uvs: vec![[0.; 2]; 5],
        indices: vec![[4, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]],
        ..Default::default()
    };
    assert!(!is_watertight(&m));
    prepend(&mut m, [0., 0., 0.75e-6]);
    assert!(!is_watertight(&m));
}

#[test]
fn a_loose_vertex_cannot_move_a_rounded_corner_during_seam_repair() {
    let mut a = cube(1., [0.5; 3]);
    let b = cube(1., [1., 0.5, 0.5]);
    let i = a.positions.iter().position(|&p| p == [0.; 3]).unwrap();
    a.positions[i][0] = 1e-7;
    let expected = boolean_csg(Difference, &a, &b).unwrap();
    prepend(&mut a, [5e-7, 0., 0.]);
    let result = boolean_csg(Difference, &a, &b).unwrap();
    assert_eq!(result.positions, expected.positions);
    assert_eq!(result.indices, expected.indices);
    assert_eq!(result.uvs, expected.uvs);
}

#[test]
fn a_bad_reference_still_identifies_the_faulty_triangle() {
    let mut m = cube(1., [0.; 3]);
    m.indices[3][2] = u32::MAX;
    assert!(!is_watertight(&m));
    let err = boolean_csg(Difference, &m, &cube(1., [0.5; 3])).unwrap_err();
    assert!(err.message.contains("triangle 3") && err.message.contains("out-of-bounds"));
}
