//! Mesh copies must bring their authored tangent frame through the placement.
use glam::{DQuat, DVec3};
use reze_geom::{
    eval_geom_op,
    modify::apply,
    ops::{make_linear_array, make_polar_array, merge_meshes, transform_raw},
    primitives::make_cylinder,
};
use reze_ops::{Axis, GeomOp, Modifier};
use reze_types::MeshData;

fn panel() -> MeshData {
    MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        indices: vec![[0, 1, 2]],
        normals: vec![[0., 0., 1.]; 3],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
        mat_slots: vec![0],
        // Deliberately different from the +X frame generated from these UVs.
        tangents: vec![[0.6, 0.8, 0., -1.]; 3],
        ..Default::default()
    }
}

fn build(op: GeomOp) -> MeshData {
    let (out, notes) = eval_geom_op(&op, false).unwrap();
    assert!(notes.is_empty());
    out.validate().unwrap();
    out
}

fn raw(mesh: MeshData) -> GeomOp {
    GeomOp::RawMesh { mesh }
}

#[test]
fn an_identity_join_keeps_authored_tangents_exactly() {
    let m = panel();
    let out = build(GeomOp::Merge {
        ops: vec![raw(m.clone())],
    });
    assert_eq!(out, m);
    assert_eq!(merge_meshes(std::slice::from_ref(&m)).unwrap(), m);
}

#[test]
fn nonuniform_scale_turns_the_tangent_and_reflection_changes_handedness() {
    let m = panel();
    let out = build(GeomOp::Placed {
        inner: Box::new(raw(m)),
        places: vec![
            [0., 0., 0., 0., 0., 90., 2., 3., 0.5],
            [2., 0., 0., 0., 0., 90., -2., 3., 0.5],
        ],
    });
    assert_eq!(out.indices, [[0, 1, 2], [3, 5, 4]]);
    assert_eq!(out.tangents.len(), 6);
    for (i, &[x, y, z, w]) in out.tangents.iter().enumerate() {
        let sign = if i < 3 { 1. } else { -1. };
        let want = DVec3::new(-2.4, sign * 1.2, 0.).normalize();
        let got = DVec3::from_array([x, y, z].map(f64::from));
        assert!(got.distance(want) < 1e-6, "{got:?} vs {want:?}");
        assert_eq!(w, -sign as f32);
    }
}

#[test]
fn a_squeezed_corner_uses_the_adjusted_shading_normal() {
    let mut m = make_cylinder(0.015, 0.020, 5).unwrap();
    m.tangents = m
        .normals
        .iter()
        .map(|&[x, y, z]| {
            if y == 0. {
                [z, 0., -x, 1.]
            } else {
                [1., 0., 0., -1.]
            }
        })
        .collect();
    let expected = transform_raw(&m, DVec3::ZERO, DQuat::IDENTITY, DVec3::new(-0.3, 1., 2.));
    let out = build(GeomOp::Placed {
        inner: Box::new(raw(m)),
        places: vec![[0., 0., 0., 0., 0., 0., -0.3, 1., 2.]],
    });
    assert_eq!(out.tangents, expected.tangents);
    for (n, &[x, y, z, _]) in out.normals.iter().zip(&out.tangents) {
        assert!((n[0] * x + n[1] * y + n[2] * z).abs() < 1e-6);
    }
}

#[test]
fn mixed_join_generates_only_the_missing_frame_in_local_space() {
    let m = panel();
    let mut plain = m.clone();
    plain.tangents.clear();
    let serial = merge_meshes(&[m.clone(), plain.clone()]).unwrap();
    assert_eq!(serial.tangents.len(), 6);
    assert_eq!(serial.tangents[..3], m.tangents);
    assert_eq!(serial.tangents[3..], [[1., 0., 0., -1.]; 3]);
    let mirrored = GeomOp::Placed {
        inner: Box::new(raw(plain)),
        places: vec![[2., 0., 0., 0., 0., 0., -1., 1., 1.]],
    };
    let out = build(GeomOp::Merge {
        ops: vec![raw(m.clone()), mirrored],
    });
    assert_eq!(out.tangents[..3], m.tangents);
    assert_eq!(out.tangents[3..], [[-1., 0., 0., 1.]; 3]);
}

#[test]
fn copies_rotate_frames_and_never_resurrect_a_projected_frame() {
    let m = panel();
    let out = make_linear_array(&m, 3, &[2., 0., 0.].map(Into::into)).unwrap();
    assert_eq!(out.tangents, m.tangents.repeat(3));
    let out = make_polar_array(&m, 4, Axis::Y, 2., std::f64::consts::TAU, true).unwrap();
    let ring = Modifier::Ring {
        count: 4,
        radius: 2.0.into(),
    };
    let native = apply(&m, None, &ring, &mut Vec::new()).unwrap();
    assert_eq!(out.tangents.len(), 12);
    assert_eq!(out.tangents, native.tangents);
    let [x, y, z, w] = out.tangents[3];
    assert!(x.abs() < 1e-6 && (y - 0.8).abs() < 1e-6 && (z + 0.6).abs() < 1e-6 && w == -1.);
    let projected = GeomOp::ProjectUv {
        inner: Box::new(raw(m)),
        mode: reze_ops::UvMode::Box,
        scale: 1.,
    };
    let clean = build(GeomOp::Merge {
        ops: vec![projected],
    });
    assert!(clean.tangents.is_empty());
}

#[test]
fn incomplete_tangent_streams_cannot_be_copied() {
    let mut m = panel();
    m.tangents.pop();
    assert!(merge_meshes(std::slice::from_ref(&m)).is_err());
    assert!(make_linear_array(&m, 3, &[2., 0., 0.].map(Into::into)).is_err());
}
