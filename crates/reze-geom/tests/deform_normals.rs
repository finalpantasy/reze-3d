//! Hard edges and artist-authored normals must turn with the surface.
use glam::{DQuat, DVec3};
use reze_geom::{
    ops::{bend_mesh, taper_mesh, twist_mesh, warp_mesh},
    primitives::make_box,
};
use reze_ops::{Axis, WarpMode};
use reze_types::MeshData;

fn vec(p: [f32; 3]) -> DVec3 {
    DVec3::from_array(p.map(f64::from))
}

fn flat(m: &MeshData) {
    m.validate().unwrap();
    for t in &m.indices {
        let [a, b, c] = t.map(|i| vec(m.positions[i as usize]));
        let face = (b - a).cross(c - a).normalize();
        for &i in t {
            let n = vec(m.normals[i as usize]);
            assert!(face.distance(n) < 1e-6, "face {face:?}, corner {n:?}");
        }
    }
}

#[test]
fn a_clamped_twist_is_a_rigid_turn_of_every_hard_edge() {
    let m = make_box(1., 1., 1., [1; 3]).unwrap();
    for axis in [Axis::X, Axis::Y, Axis::Z] {
        let range = [(-3.).into(), (-2.).into()];
        for angle in [0.35, -1.2] {
            let result = twist_mesh(&m, axis, angle, Some(&range)).unwrap();
            assert_eq!(result.indices, m.indices);
            flat(&result);
        }
    }
}

#[test]
fn an_artist_can_bias_a_normal_away_from_the_face_direction() {
    let mut m = make_box(1., 1., 1., [1; 3]).unwrap();
    m.normals[0] = [0.6, 0., 0.8];
    let range = [(-3.).into(), (-2.).into()];
    let result = twist_mesh(&m, Axis::Y, 0.35, Some(&range)).unwrap();
    let expected = DQuat::from_rotation_y(0.35) * vec(m.normals[0]);
    assert!(vec(result.normals[0]).distance(expected) < 1e-6);
}

#[test]
fn newly_cut_twist_corners_follow_the_caps_and_sides_separately() {
    let m = make_box(1., 1., 1., [1; 3]).unwrap();
    let angle = 0.7;
    let out = twist_mesh(&m, Axis::Y, angle, None).unwrap();
    out.validate().unwrap();
    assert!(out.indices.len() > m.indices.len());
    for t in &out.indices {
        let [a, b, c] = t.map(|i| vec(out.positions[i as usize]));
        let face = (b - a).cross(c - a).normalize();
        let cap = a.y == b.y && a.y == c.y;
        for &i in t {
            let n = vec(out.normals[i as usize]);
            let p = vec(out.positions[i as usize]);
            assert!(n.dot(face) > 0., "inverted corner {n:?} on {face:?}");
            if cap {
                assert!(n.distance(p.y.signum() * DVec3::Y) < 1e-6);
            } else {
                // This side was swept along Y. The new normal must stay
                // perpendicular to that path, including at both cap seams.
                let path = DVec3::Y + angle * DVec3::Y.cross(p);
                assert!(n.dot(path).abs() < 1e-6, "corner {n:?}, path {path:?}");
            }
        }
    }
}

#[test]
fn a_taper_preserves_planar_faces_and_cap_edges() {
    let m = make_box(1., 1., 1., [1; 3]).unwrap();
    for axis in [Axis::X, Axis::Y, Axis::Z] {
        for factor in [0.35, -0.6] {
            flat(&taper_mesh(&m, axis, factor, None).unwrap());
        }
    }
}

#[test]
fn a_bend_keeps_the_shading_of_the_flat_front_and_back() {
    let m = make_box(1., 1., 1., [1; 3]).unwrap();
    let out = bend_mesh(&m, Axis::X, Axis::Y, 0.35).unwrap();
    for (old, new) in m.normals.iter().zip(&out.normals) {
        if old[2].abs() == 1. {
            assert_eq!(old, new);
        }
    }
}

#[test]
fn a_wave_preserves_the_flat_end_faces() {
    let m = make_box(1., 1., 1., [1; 3]).unwrap();
    let out = warp_mesh(&m, WarpMode::Wave, 0.2, 0.4).unwrap();
    for (old, new) in m.normals.iter().zip(&out.normals) {
        if old[1] == 0. {
            assert_eq!(old, new);
        }
    }
}

#[test]
fn warped_shading_agrees_with_the_local_tangent_plane() {
    // Symmetric samples around a tilted patch give an independent numerical
    // check for each deformation, including the radial slope of a bulge.
    let p = DVec3::new(0.35, -0.2, 0.5);
    let n = DVec3::new(0.3, -0.45, 0.8).normalize();
    let u = n.any_orthonormal_vector() * 0.003;
    let v = n.cross(u);
    let m = MeshData {
        positions: [p, p + u, p - u, p + v, p - v]
            .map(|p| p.as_vec3().to_array())
            .to_vec(),
        normals: vec![n.as_vec3().to_array(); 5],
        uvs: vec![[0., 0.]; 5],
        indices: vec![[0, 1, 3], [0, 3, 2], [0, 2, 4], [0, 4, 1]],
        ..Default::default()
    };
    for mode in [WarpMode::Wave, WarpMode::Bulge, WarpMode::TwistWave] {
        for amplitude in [-0.45, 0.45] {
            let out = warp_mesh(&m, mode, amplitude, 2.4).unwrap();
            let [a, b, c, d] = [1, 2, 3, 4].map(|i| vec(out.positions[i]));
            let expected = (a - b).cross(c - d).normalize();
            let normal = vec(out.normals[0]);
            assert!(
                expected.distance(normal) < 1e-4,
                "{mode:?}: {normal:?} vs {expected:?}"
            );
        }
    }
}

#[test]
fn one_unusable_normal_does_not_force_every_corner_to_be_smoothed() {
    let mut m = make_box(1., 1., 1., [1; 3]).unwrap();
    m.normals[0] = [0.; 3];
    let range = [(-3.).into(), (-2.).into()];
    let result = twist_mesh(&m, Axis::Y, 0.35, Some(&range)).unwrap();
    result.validate().unwrap();
    assert!((vec(result.normals[0]).length() - 1.).abs() < 1e-6);
    let expected = DQuat::from_rotation_y(0.35) * vec(m.normals[1]);
    assert!(vec(result.normals[1]).distance(expected) < 1e-6);

    m.normals.clear();
    let generated = taper_mesh(&m, Axis::X, 0.25, None).unwrap();
    generated.validate().unwrap();
    assert_eq!(generated.normals.len(), m.positions.len());
}

#[test]
fn the_last_clamp_point_can_touch_a_wholly_rigid_part() {
    let m = make_box(1., 1., 1., [1; 3]).unwrap();
    let range = [(-1.).into(), (-0.5).into()];
    flat(&twist_mesh(&m, Axis::Y, 0.35, Some(&range)).unwrap());
    flat(&taper_mesh(&m, Axis::X, 0.35, Some(&range)).unwrap());
}

#[test]
fn the_end_of_a_twist_can_touch_a_second_unbent_piece() {
    let m = make_box(1., 1., 1., [1; 3]).unwrap();
    let lower = reze_geom::ops::transform_raw(&m, DVec3::NEG_Y * 1.4, DQuat::IDENTITY, DVec3::ONE);
    let both = reze_geom::ops::merge_meshes(&[m.clone(), lower]).unwrap();
    let range = [(-2.).into(), (-0.5).into()];
    let out = twist_mesh(&both, Axis::Y, 0.35, Some(&range)).unwrap();
    for (&n, &turned) in m.normals.iter().zip(&out.normals) {
        let expected = DQuat::from_rotation_y(0.35) * vec(n);
        assert!(expected.distance(vec(turned)) < 1e-6);
    }
}

#[test]
fn a_tapered_cylinder_shades_like_the_same_cone_with_sharp_caps() {
    let tube = reze_geom::primitives::make_cylinder(0.48, 0.8, 32).unwrap();
    let reference = reze_geom::primitives::make_cone(0.48, 0.648, 0.8, 32).unwrap();
    let out = taper_mesh(&tube, Axis::Y, 0.35, None).unwrap();
    assert_eq!(out.indices, reference.indices);
    for (&n, &want) in out.normals.iter().zip(&reference.normals) {
        assert!(vec(n).distance(vec(want)) < 1e-6, "{n:?} vs {want:?}");
    }
}

#[test]
fn a_rigid_twist_of_a_smooth_torus_preserves_both_uv_seams() {
    let m = reze_geom::primitives::make_torus(0.56, 0.17, 48, 16).unwrap();
    let range = [(-3.).into(), (-2.).into()];
    let out = twist_mesh(&m, Axis::Y, 0.35, Some(&range)).unwrap();
    assert_eq!(out.indices, m.indices);
    assert_eq!(out.uvs, m.uvs);
    for (&n, &turned) in m.normals.iter().zip(&out.normals) {
        let expected = DQuat::from_rotation_y(0.35) * vec(n);
        assert!(expected.distance(vec(turned)) < 1e-6);
    }
}

#[test]
fn a_rigid_twist_rotates_authored_frames_even_without_a_usable_uv_chart() {
    let m = MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        normals: vec![[0., 0., 1.]; 3],
        tangents: vec![[1., 0., 0., -1.]; 3],
        uvs: vec![[0., 0.]; 3],
        indices: vec![[0, 1, 2]],
        ..Default::default()
    };
    m.validate().unwrap();
    let range = [(-3.).into(), (-2.).into()];
    let out = twist_mesh(&m, Axis::Z, std::f64::consts::FRAC_PI_2, Some(&range)).unwrap();
    for [x, y, z, w] in out.tangents {
        assert!(vec([x, y, z]).distance(DVec3::Y) < 1e-6, "{x} {y} {z}");
        assert_eq!(w, -1.);
    }
}
