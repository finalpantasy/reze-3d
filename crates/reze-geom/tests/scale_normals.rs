//! A small unit conversion must not disconnect shading from the surface.
use glam::{DQuat, DVec3};
use reze_geom::{
    eval_geom_op,
    ops::{transform_mesh, transform_raw},
};
use reze_ops::GeomOp;
use reze_types::{MeshData, ScalarInput};
use std::f64::consts::FRAC_PI_2;

fn triangle() -> MeshData {
    let n = DVec3::new(1., -1., 1.).normalize().as_vec3();
    let t = std::f32::consts::FRAC_1_SQRT_2;
    MeshData {
        positions: vec![[0., 0., 0.], [12000., 12000., 0.], [0., 12000., 12000.]],
        indices: vec![[0, 1, 2]],
        normals: vec![n.to_array(); 3],
        tangents: vec![[t, t, 0., 1.]; 3],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
        mat_slots: vec![3],
        ..Default::default()
    }
}

fn check_faces(m: &MeshData) {
    m.validate().unwrap();
    for &face in &m.indices {
        let [a, b, c] = face.map(|i| DVec3::from(m.positions[i as usize].map(f64::from)));
        let geometric = (b - a).cross(c - a).normalize();
        for i in face {
            let n = DVec3::from(m.normals[i as usize].map(f64::from));
            assert!(
                (n - geometric).length() < 2e-6,
                "wrong normal at {face:?}: {n} vs {geometric}"
            );
            if let Some(&[x, y, z, _]) = m.tangents.get(i as usize) {
                let t = DVec3::from([x, y, z].map(f64::from));
                assert!(n.dot(t).abs() < 1e-6);
            }
        }
    }
}

fn scalars(x: [f64; 3]) -> [ScalarInput; 3] {
    x.map(ScalarInput::Number)
}

#[test]
fn checked_rotations_survive_unit_conversions_down_to_the_axis_limit() {
    for s in [1., 2e-4, 1e-4, 1e-5, 1e-6, 1e-9] {
        let m = transform_mesh(
            triangle(),
            &scalars([0.; 3]),
            &scalars([0., FRAC_PI_2, 0.]),
            [s; 3],
        )
        .unwrap();
        check_faces(&m);
        assert_eq!(m.indices, [[0, 1, 2]]);
        assert_eq!(m.mat_slots, [3]);
    }
}

#[test]
fn nonuniform_scaling_needs_inverse_scale_even_without_rotation() {
    let m = transform_raw(
        &triangle(),
        DVec3::ZERO,
        DQuat::IDENTITY,
        DVec3::new(2e-6, 3e-6, 7e-6),
    );
    check_faces(&m);
}

#[test]
fn mirrored_tangent_handedness_and_winding_agree_with_normals() {
    let q = DQuat::from_rotation_x(0.31) * DQuat::from_rotation_z(-0.7);
    for s in [
        [-1e-5, 2e-5, 4e-5],
        [-1e-5, -2e-5, 4e-5],
        [-1e-5, -2e-5, -4e-5],
    ] {
        let m = transform_raw(&triangle(), DVec3::ZERO, q, DVec3::from(s));
        let flipped = s.into_iter().product::<f64>() < 0.;
        assert_eq!(m.indices[0], if flipped { [0, 2, 1] } else { [0, 1, 2] });
        assert!(m
            .tangents
            .iter()
            .all(|t| t[3] == if flipped { -1. } else { 1. }));
        check_faces(&m);
    }
}

fn placed(places: Vec<[f64; 9]>) -> GeomOp {
    GeomOp::Placed {
        inner: Box::new(GeomOp::Box {
            w: ScalarInput::Number(10000.),
            h: ScalarInput::Number(15000.),
            d: ScalarInput::Number(8000.),
            segs: [1; 3],
        }),
        places,
    }
}

#[test]
fn placed_copies_match_their_own_faces() {
    let op = placed(vec![
        [0., 0., 0., 30., 90., 45., 1e-6, 2e-6, 3e-6],
        [0.1, 0., 0., 0., 0., 90., -2e-6, 1e-6, 1e-6],
        [0., 0., 0., 0., 180., 0., 1e-9, 1e-9, 1e-9],
    ]);
    let (m, _) = eval_geom_op(&op, true).unwrap();
    assert_eq!(m.indices.len(), 36);
    check_faces(&m);
}

#[test]
fn invalid_checked_axes_and_raw_singular_fallback_are_preserved() {
    let zero = scalars([0.; 3]);
    for s in [0., 0.99e-9, -0.99e-9, f64::NAN, f64::INFINITY] {
        assert!(transform_mesh(triangle(), &zero, &zero, [s, 1., 1.]).is_err());
        let op = placed(vec![[0., 0., 0., 0., 0., 0., 1., 1., s]]);
        assert!(eval_geom_op(&op, true).is_err());
    }
    let m = triangle();
    let flat = transform_raw(
        &m,
        DVec3::ZERO,
        DQuat::from_rotation_y(1.2),
        DVec3::new(0., 1., 1.),
    );
    assert_eq!(flat.normals, m.normals);
    assert_eq!(flat.indices, m.indices);
}
