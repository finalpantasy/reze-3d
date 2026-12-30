use reze_geom::{csg::boolean_csg, eval_geom_op, ops::merge_meshes};
use reze_ops::{
    BooleanOp::{Difference, Intersection, Union},
    GeomOp,
};
use reze_types::MeshData;

fn cube(x: f32) -> MeshData {
    let op = GeomOp::Box {
        w: 1.0.into(),
        h: 1.0.into(),
        d: 1.0.into(),
        segs: [1; 3],
    };
    let (mut m, _) = eval_geom_op(&op, true).unwrap();
    for p in &mut m.positions {
        p[0] += x;
    }
    m
}

fn skin(m: &mut MeshData) {
    m.joints = vec![[2, 7, 0, 0]; m.positions.len()];
    m.weights = vec![[0.75, 0.25, 0., 0.]; m.positions.len()];
    m.validate().unwrap();
}

#[test]
fn a_boolean_refuses_to_drop_skin_weights_from_either_operand() {
    for i in 0..2 {
        let mut input = [cube(0.), cube(0.5)];
        skin(&mut input[i]);
        for op in [Union, Difference, Intersection] {
            let result = boolean_csg(op, &input[0], &input[1]);
            let Err(e) = result else {
                panic!("{op:?} lost the skin on operand {i}")
            };
            let side = ["lhs", "rhs"][i];
            assert!(
                e.message.contains(side)
                    && e.message.contains("skin")
                    && e.message.contains("weight"),
                "{e:?}"
            );
        }
    }
}

#[test]
fn skin_weights_cannot_be_lost_on_untouched_parts() {
    let tiny = |x| {
        let mut m = cube(x);
        for v in m.positions.iter_mut().flatten() {
            *v *= 0.001;
        }
        m
    };
    let mut m = merge_meshes(&[tiny(0.), cube(8192.)]).unwrap();
    skin(&mut m);
    let err =
        boolean_csg(Difference, &m, &tiny(0.5)).expect_err("cannot preserve a skin during a cut");
    assert!(err.message.contains("skin"));
    let a = cube(-3.);
    assert!(boolean_csg(Union, &m, &a).is_err());
    assert!(boolean_csg(Union, &a, &m).is_err());
    // A disjoint difference can return its original input exactly.
    assert_eq!(boolean_csg(Difference, &m, &a).unwrap(), m);
    assert_eq!(boolean_csg(Difference, &a, &m).unwrap(), a);
}

#[test]
fn partial_skin_attributes_are_rejected_before_the_cut() {
    let mut m = cube(0.);
    skin(&mut m);
    m.weights.clear();
    assert!(boolean_csg(Difference, &m, &cube(0.5)).is_err());
    skin(&mut m);
    m.joints.clear();
    assert!(boolean_csg(Difference, &m, &cube(0.5)).is_err());
}

#[test]
fn a_nested_raw_mesh_error_names_the_skinned_side() {
    let mut rhs = cube(0.5);
    skin(&mut rhs);
    let recipe = GeomOp::Boolean {
        kind: Difference,
        lhs: Box::new(GeomOp::RawMesh { mesh: cube(0.) }),
        rhs: Box::new(GeomOp::RawMesh { mesh: rhs }),
    };
    let Err(error) = eval_geom_op(&recipe, true) else {
        panic!("an unweighted result replaced the skinned operand")
    };
    assert!(error.message.contains("rhs") && error.message.contains("skin"));
}

#[test]
fn a_rounding_gap_only_joins_the_solids_for_union() {
    let mut a = cube(0.);
    skin(&mut a);
    let b = cube(1.0 + f32::EPSILON);
    // A union can close this gap and rebuild the surface. Losing the
    // skin is no safer than it is on a cut through the middle.
    let err = boolean_csg(Union, &a, &b).expect_err("joined a skinned surface");
    assert!(err.message.contains("lhs") && err.message.contains("skin"));
    assert_eq!(boolean_csg(Difference, &a, &b).unwrap(), a);
}

#[test]
fn a_skin_diagnostic_does_not_mask_an_invalid_operand() {
    let mut valid = cube(0.);
    skin(&mut valid);
    let mut malformed = cube(0.5);
    malformed.indices[0][0] = u32::MAX;
    let error = boolean_csg(Union, &valid, &malformed).unwrap_err();
    assert!(error.message.contains("rhs") && error.message.contains("out-of-bounds"));
}
