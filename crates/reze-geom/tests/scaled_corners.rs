//! A smooth normal can pass behind a face when a coarse solid is squeezed.
use glam::{DMat3, DQuat, DVec3};
use reze_geom::{
    eval_geom_op,
    ops::{transform_mesh, transform_raw},
    primitives::{make_cylinder, make_sphere},
};
use reze_ops::GeomOp;
use reze_types::{MeshData, ScalarInput};

const SQUEEZE: DVec3 = DVec3::new(0.3, 1., 2.);

fn pentagon() -> MeshData {
    make_cylinder(0.015, 0.020, 5).unwrap()
}

fn xyz(a: [f32; 3]) -> DVec3 {
    DVec3::from(a.map(f64::from))
}

fn check(m: &MeshData) {
    m.validate().unwrap();
    for &face in &m.indices {
        let [a, b, c] = face.map(|i| xyz(m.positions[i as usize]));
        let f = (b - a).cross(c - a).normalize();
        for i in face {
            let n = xyz(m.normals[i as usize]);
            assert!(n.dot(f) > 0., "vertex {i} on {face:?} has dot {}", n.dot(f));
        }
    }
}

fn usual(m: &MeshData, rot: DQuat, scale: DVec3) -> Vec<[f32; 3]> {
    let matrix = (DMat3::from_quat(rot) * DMat3::from_diagonal(scale))
        .inverse()
        .transpose();
    m.normals
        .iter()
        .map(|&n| (matrix * xyz(n)).normalize().as_vec3().to_array())
        .collect()
}

#[test]
fn squeezed_pentagon_keeps_all_smooth_corners_in_front() {
    let m = pentagon();
    let zero = [0.; 3].map(ScalarInput::Number);
    let out = transform_mesh(m.clone(), &zero, &zero, SQUEEZE.to_array()).unwrap();
    check(&out);
    assert_eq!(out.indices, m.indices);
    assert_eq!(out.uvs, m.uvs);
    assert_eq!(out.mat_slots, m.mat_slots);
    let expected = usual(&m, DQuat::IDENTITY, SQUEEZE);
    let changed: Vec<_> = (0..m.positions.len())
        .filter(|&i| out.normals[i] != expected[i])
        .collect();
    assert_eq!(changed, [2, 3, 8, 9]);
    for (a, b) in m.positions.iter().zip(&out.positions) {
        assert_eq!((xyz(*a) * SQUEEZE).as_vec3().to_array(), *b);
    }
}

#[test]
fn rotated_uv_seam_stays_smooth_and_caps_stay_sharp() {
    let m = transform_raw(
        &pentagon(),
        DVec3::ZERO,
        DQuat::from_rotation_y(72f64.to_radians()),
        DVec3::ONE,
    );
    let out = transform_raw(&m, DVec3::ZERO, DQuat::IDENTITY, SQUEEZE);
    check(&out);
    assert_ne!(out.uvs[0], out.uvs[10]);
    assert_eq!(out.normals[0], out.normals[10]);
    assert_eq!(out.normals[1], out.normals[11]);
    assert_eq!(&out.normals[12..], &m.normals[12..]);
}

#[test]
fn reflected_corners_keep_winding_and_an_orthogonal_tangent_frame() {
    let mut m = pentagon();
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
    let r = DQuat::from_rotation_x(0.53) * DQuat::from_rotation_z(-1.15);
    let out = transform_raw(&m, DVec3::new(0.1, -0.2, 0.03), r, DVec3::new(-0.3, 1., 2.));
    check(&out);
    for (&[a, b, c], &face) in m.indices.iter().zip(&out.indices) {
        assert_eq!(face, [a, c, b]);
    }
    for (i, &[x, y, z, w]) in out.tangents.iter().enumerate() {
        assert_eq!(w, -m.tangents[i][3]);
        assert!(xyz(out.normals[i]).dot(xyz([x, y, z])).abs() < 1e-6);
    }
}

#[test]
fn each_placed_copy_uses_its_own_scale_and_local_indices() {
    let op = GeomOp::Placed {
        inner: Box::new(GeomOp::Cylinder {
            r: ScalarInput::Number(0.015),
            h: ScalarInput::Number(0.020),
            segs: 5,
        }),
        places: vec![
            [0., 0., 0., 0., 0., 0., 1., 1., 1.],
            [0.2, 0., 0., 10., 35., 8., -0.3, 1., 2.],
            [-0.2, 0., 0., 0., 0., 0., 0.3, 1., 2.],
        ],
    };
    let (out, _) = eval_geom_op(&op, true).unwrap();
    assert_eq!(out.indices.len(), 60);
    check(&out);
}

#[test]
fn valid_shading_keeps_the_inverse_transpose() {
    let r = DQuat::from_rotation_y(-0.37);
    for (sides, scale) in [
        (5, DVec3::new(0.7, 1., 1.2)),
        (5, DVec3::new(-3., 3., 3.)),
        (16, SQUEEZE),
        (32, SQUEEZE),
    ] {
        let m = make_cylinder(0.015, 0.020, sides).unwrap();
        let out = transform_raw(&m, DVec3::ZERO, r, scale);
        check(&out);
        assert_eq!(out.normals, usual(&m, r, scale));
    }
}

#[test]
fn open_surfaces_and_preexisting_backwards_normals_are_left_alone() {
    let mut m = pentagon();
    m.closed = false;
    let r = DQuat::IDENTITY;
    assert_eq!(
        transform_raw(&m, DVec3::ZERO, r, SQUEEZE).normals,
        usual(&m, r, SQUEEZE)
    );
    m.closed = true;
    for n in &mut m.normals {
        *n = n.map(|x| -x);
    }
    assert_eq!(
        transform_raw(&m, DVec3::ZERO, r, SQUEEZE).normals,
        usual(&m, r, SQUEEZE)
    );
}

#[test]
fn raw_transform_still_leaves_malformed_topology_for_validation() {
    let mut m = pentagon();
    m.indices[0][1] = u32::MAX;
    assert!(transform_raw(&m, DVec3::ZERO, DQuat::IDENTITY, SQUEEZE)
        .validate()
        .is_err());
    m.normals.clear();
    assert!(transform_raw(&m, DVec3::ZERO, DQuat::IDENTITY, SQUEEZE)
        .normals
        .is_empty());
}

#[test]
fn oblique_sphere_matches_when_face_order_changes() {
    let m = transform_raw(
        &make_sphere(0.015, 11).unwrap(),
        DVec3::ZERO,
        DQuat::from_rotation_z(-0.53) * DQuat::from_rotation_x(0.27),
        DVec3::ONE,
    );
    let rot = DQuat::from_rotation_y(0.31);
    let scale = DVec3::new(1., -0.04, 2.5);
    let out = transform_raw(&m, DVec3::ZERO, rot, scale);
    check(&out);
    assert_ne!(out.normals, usual(&m, rot, scale));
    let mut reordered = m.clone();
    reordered.indices.reverse();
    assert_eq!(
        out.normals,
        transform_raw(&reordered, DVec3::ZERO, rot, scale).normals
    );
}

#[test]
fn backwards_source_face_disqualifies_only_its_own_corners() {
    let mut m = pentagon();
    let i = m
        .indices
        .iter()
        .position(|face| face.contains(&0) && face.contains(&2))
        .unwrap();
    m.indices[i].swap(1, 2);
    let out = transform_raw(&m, DVec3::ZERO, DQuat::IDENTITY, SQUEEZE);
    let expected = usual(&m, DQuat::IDENTITY, SQUEEZE);
    assert_eq!(out.normals[2], expected[2]);
    assert_ne!(out.normals[8], expected[8]);
}

#[test]
fn large_squeeze_agrees_across_worker_counts() {
    let places = (0..1024)
        .map(|i| {
            let x = (i % 32) as f64 * 0.04;
            let z = (i / 32) as f64 * 0.04;
            [x, 0., z, 0., 0., 0., 1., 1., 1.]
        })
        .collect();
    let op = GeomOp::Placed {
        inner: Box::new(GeomOp::Cylinder {
            r: ScalarInput::Number(0.015),
            h: ScalarInput::Number(0.020),
            segs: 5,
        }),
        places,
    };
    let (m, _) = eval_geom_op(&op, true).unwrap();
    let run = |workers| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .build()
            .unwrap()
            .install(|| transform_raw(&m, DVec3::ZERO, DQuat::IDENTITY, SQUEEZE))
    };
    let a = run(1);
    assert_eq!(a.indices.len(), 20 * 1024);
    check(&a);
    assert_eq!(a, run(3));
}
