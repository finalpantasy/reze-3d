//! Filtering a finished mesh removes faces without changing the remaining corners.
use reze_geom::{edit, eval_geom_op};
use reze_ops::{
    edit::{EditSource, OnlyLook},
    GeomOp,
};
use reze_types::MeshData;

fn rigged() -> MeshData {
    let mut m = MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]],
        normals: vec![[0., 0., 1.]; 4],
        uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        indices: vec![[2, 3, 0], [0, 1, 2]],
        mat_slots: vec![0x8001, 0x0042],
        ..Default::default()
    };
    for k in 0..4 {
        let x = k as f32 / 4.;
        m.uvs1.push([x, 1. - x]);
        m.colors.push([1. - x, x, 0., 1.]);
        m.tangents.push(if k % 2 == 0 {
            [1., 0., 0., -1.]
        } else {
            [0., 1., 0., 1.]
        });
        m.joints.push([k + 1, k + 5, 0, 0]);
        m.weights.push([x, 1. - x, 0., 0.]);
    }
    m.validate().unwrap();
    m
}

fn check(src: &MeshData, out: &MeshData, faces: &[usize], paint: Option<u16>) {
    out.validate().unwrap();
    assert_eq!(out.indices.len(), faces.len());
    assert_eq!(out.joints.len(), out.positions.len());
    assert_eq!(out.weights.len(), out.positions.len());
    assert_eq!(out.tangents.len(), out.positions.len());
    for (i, &face) in faces.iter().enumerate() {
        let s = src.mat_slots[face];
        assert_eq!(out.mat_slots[i], paint.map_or(s, |p| s & !63 | p));
        for k in 0..3 {
            let a = src.indices[face][k] as usize;
            let b = out.indices[i][k] as usize;
            assert_eq!(out.positions[b], src.positions[a]);
            assert_eq!(out.normals[b], src.normals[a]);
            assert_eq!(out.uvs[b], src.uvs[a]);
            assert_eq!(out.uvs1[b], src.uvs1[a]);
            assert_eq!(out.colors[b], src.colors[a]);
            assert_eq!(out.tangents[b], src.tangents[a]);
            assert_eq!(out.joints[b], src.joints[a]);
            assert_eq!(out.weights[b], src.weights[a]);
        }
    }
}

#[test]
fn selected_triangles_keep_their_skin_and_tangent_frames() {
    let mut m = rigged();
    let only = OnlyLook {
        paint: Some(1),
        others: vec![],
    };
    for sparse in [false, true] {
        if sparse {
            // More than 64 times as many vertices as selected corners.
            for _ in 0..200 {
                m.positions.push(m.positions[0]);
                m.normals.push(m.normals[0]);
                m.uvs.push(m.uvs[0]);
                m.uvs1.push(m.uvs1[0]);
                m.colors.push(m.colors[0]);
                m.tangents.push(m.tangents[0]);
                m.joints.push(m.joints[0]);
                m.weights.push(m.weights[0]);
            }
        }
        let out = edit::apply(&[(m.clone(), None)], &[], Some(&only)).unwrap();
        assert_eq!(out.positions.len(), 3);
        check(&m, &out, &[0], None);
    }
}

#[test]
fn recipe_look_selection_preserves_the_source_attributes() {
    let m = rigged();
    let run = |paint, keep, others| {
        eval_geom_op(
            &GeomOp::Edit {
                of: vec![EditSource {
                    shape: GeomOp::RawMesh { mesh: m.clone() },
                    paint,
                }],
                steps: Vec::new(),
                only: Some(OnlyLook {
                    paint: keep,
                    others,
                }),
            },
            false,
        )
        .unwrap()
        .0
    };
    check(&m, &run(None, Some(1), vec![]), &[0], None);
    check(&m, &run(None, None, vec![1]), &[1], None);
    check(&m, &run(Some(9), Some(9), vec![]), &[0, 1], Some(9));
}

#[test]
fn look_selection_rejects_partial_attribute_rows_without_indexing_them() {
    let only = OnlyLook {
        paint: Some(1),
        others: vec![],
    };
    let invalid = |m| {
        edit::apply(&[(m, None)], &[], Some(&only))
            .unwrap_err()
            .message
    };
    let mut m = rigged();
    m.weights.truncate(3);
    assert!(invalid(m).contains("weight"));
    let mut m = rigged();
    m.joints.clear();
    assert!(invalid(m).contains("joint"));
    let mut m = rigged();
    m.tangents.truncate(1);
    assert!(invalid(m).contains("tangent"));
}

#[test]
fn skin_and_authored_tangents_can_each_stand_alone() {
    let only = OnlyLook {
        paint: Some(1),
        others: vec![],
    };
    let select = |m| edit::apply(&[(m, None)], &[], Some(&only)).unwrap();
    let mut m = rigged();
    m.tangents.clear();
    let out = select(m.clone());
    assert!(out.tangents.is_empty());
    assert_eq!(out.weights, [m.weights[2], m.weights[3], m.weights[0]]);
    assert_eq!(out.joints, [m.joints[2], m.joints[3], m.joints[0]]);
    let mut m = rigged();
    m.joints.clear();
    m.weights.clear();
    let out = select(m.clone());
    assert!(out.joints.is_empty() && out.weights.is_empty());
    assert_eq!(out.tangents, [m.tangents[2], m.tangents[3], m.tangents[0]]);
}
