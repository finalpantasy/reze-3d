//! Surface projection through the public path modifiers.
use reze_geom::modify::apply;
use reze_ops::{GeomOp, Modifier};
use reze_types::{MeshData, RezeResult, ScalarInput};

fn project(target: &MeshData, bend: bool) -> RezeResult<MeshData> {
    let marker = MeshData {
        positions: vec![[0.; 3], [0., 0.1, 0.], [0., 0., 0.1]],
        normals: vec![[1., 0., 0.]; 3],
        uvs: vec![[0., 0.], [0., 1.], [1., 0.]],
        indices: vec![[0, 1, 2]],
        ..Default::default()
    };
    let points = [[0., 1., 0.25], [0., 1., 0.75]]
        .map(|p| p.map(ScalarInput::from))
        .to_vec();
    let on = Some(Box::new(GeomOp::Box {
        w: 1.0.into(),
        h: 1.0.into(),
        d: 1.0.into(),
        segs: [1; 3],
    }));
    let op = if bend {
        Modifier::BendAlong {
            points,
            on,
            banks: None,
        }
    } else {
        Modifier::Along {
            points,
            on,
            count: Some(3),
            spacing: None,
        }
    };
    target.validate().unwrap();
    apply(&marker, Some(target), &op, &mut vec![])
}

#[test]
fn empty_body_reports_a_path_error_for_both_modifiers() {
    for bend in [false, true] {
        let error = project(&MeshData::default(), bend).unwrap_err();
        assert!(error.to_string().contains("the body to follow is empty"), "{error}");
    }
}

#[test]
fn unreferenced_vertices_do_not_form_a_surface() {
    let target = MeshData {
        positions: vec![[0.; 3]],
        normals: vec![[0., 1., 0.]],
        uvs: vec![[0.; 2]],
        ..Default::default()
    };
    let error = project(&target, true).unwrap_err();
    assert!(error.to_string().contains("the body to follow is empty"), "{error}");
}

#[test]
fn a_repeated_corner_still_leaves_an_edge_to_follow() {
    for face in [[0, 0, 1], [0, 1, 0], [0, 1, 1], [1, 1, 0], [1, 0, 1], [1, 0, 0]] {
        let target = MeshData {
            positions: vec![[0.; 3], [0., 0., 1.]],
            normals: vec![[0., 1., 0.]; 2],
            uvs: vec![[0.; 2]; 2],
            indices: vec![face],
            ..Default::default()
        };
        let copies = project(&target, false).unwrap();
        copies.validate().unwrap();
        assert_eq!(copies.positions.len(), 9);
        for (i, z) in [0.25, 0.5, 0.75].into_iter().enumerate() {
            assert_eq!(copies.positions[3 * i][2], z, "{face:?}");
        }
    }
}

#[test]
fn point_target_is_distinct_from_an_empty_body() {
    let target = MeshData {
        positions: vec![[0.; 3]],
        normals: vec![[0., 1., 0.]],
        uvs: vec![[0.; 2]],
        indices: vec![[0; 3]],
        ..Default::default()
    };
    let error = project(&target, false).unwrap_err();
    assert!(error.to_string().contains("land on one spot"), "{error}");
}
