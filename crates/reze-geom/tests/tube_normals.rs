use glam::{DVec3, Vec3};
use reze_geom::{eval_geom_op, primitives::make_cone, sweep::make_tube};
use reze_ops::GeomOp;
use reze_types::{MeshData, ScalarInput};
use std::f64::consts::TAU;

fn point(p: DVec3) -> [ScalarInput; 3] {
    p.to_array().map(Into::into)
}

fn build(path: &[DVec3], radii: &[f64], sides: u32, caps: bool) -> MeshData {
    let path: Vec<_> = path.iter().copied().map(point).collect();
    let radii: Vec<_> = radii.iter().copied().map(Into::into).collect();
    let mesh = make_tube(&path, &radii, sides, caps).unwrap();
    mesh.validate().unwrap();
    mesh
}

fn check_normal(actual: [f32; 3], expected: DVec3, tol: f64) {
    let actual = Vec3::from(actual).as_dvec3();
    assert!((actual.length() - 1.0).abs() < 2e-6, "{actual:?}");
    assert!(
        actual.distance(expected) < tol,
        "got {actual:?}, expected {expected:?}"
    );
}

#[test]
fn linear_tube_walls_agree_with_the_same_cone_through_eval() {
    for (bottom, top) in [(0.1, 0.3), (0.3, 0.1)] {
        let op = GeomOp::Tube {
            path: vec![point(-0.1 * DVec3::Y), point(0.1 * DVec3::Y)],
            radii: vec![bottom.into(), top.into()],
            radial_segs: 17,
            cap_ends: true,
        };
        let mesh = eval_geom_op(&op, true).unwrap().0;
        let cone = make_cone(bottom, top, 0.2, 17).unwrap();
        for i in 0..2 {
            for j in 0..18 {
                let expected = Vec3::from(cone.normals[2 * j + i]).as_dvec3();
                check_normal(mesh.normals[i * 18 + j], expected, 1e-6);
                assert_eq!(mesh.positions[i * 18 + j], cone.positions[2 * j + i]);
            }
            let cap = (2 + i) * 18;
            for j in 0..18 {
                check_normal(
                    mesh.normals[cap + j],
                    if i == 0 { -DVec3::Y } else { DVec3::Y },
                    1e-6,
                );
                if j > 0 {
                    assert_eq!(mesh.positions[cap + j], mesh.positions[i * 18 + j - 1]);
                }
            }
        }
    }
}

#[test]
fn irregular_samples_and_skipped_points_keep_the_same_wall_slope() {
    let axis = DVec3::new(2.0, -5.0, 1.0).normalize();
    let path = [0.0, 0.0, 0.04, 0.9].map(|s| axis * s);
    let mesh = build(&path, &[0.1, 5.0, 0.11, 0.325], 7, false);
    assert!(!mesh.closed);
    assert_eq!(mesh.positions.len(), 24);
    for (i, center) in [path[0], path[2], path[3]].into_iter().enumerate() {
        for j in i * 8..i * 8 + 8 {
            let radial = (Vec3::from(mesh.positions[j]).as_dvec3() - center).normalize();
            check_normal(mesh.normals[j], (radial - 0.25 * axis).normalize(), 2e-6);
        }
    }
}

#[test]
fn changing_taper_bisects_the_two_wall_angles() {
    let path = [DVec3::ZERO, 0.2 * DVec3::Y, 2.2 * DVec3::Y];
    let mesh = build(&path, &[0.1, 0.3, 0.3], 8, false);
    let normal = (DVec3::X + (DVec3::X - DVec3::Y).normalize()).normalize();
    check_normal(mesh.normals[9], normal, 1e-6);
    check_normal(mesh.normals[18], DVec3::X, 1e-6);
}

#[test]
fn loop_taper_accounts_for_the_shorter_inside_wall_and_wraps_both_seams() {
    // Centerline radius 1, tube radius 0.4 + 0.2 sin(theta).
    // At theta=0 the outer and inner walls travel 1.4 and 0.6 per radian.
    let angles = (0..=128).map(|i| TAU * i as f64 / 128.0);
    let path: Vec<_> = angles
        .clone()
        .map(|a| DVec3::new(a.cos(), a.sin(), 0.0))
        .collect();
    let radii: Vec<_> = angles.map(|a| 0.4 + 0.2 * a.sin()).collect();
    let mesh = build(&path, &radii, 12, true);
    assert!(mesh.closed);
    assert_eq!(mesh.positions.len(), 129 * 13);
    for i in 0..=128 {
        let k = i * 13;
        assert_eq!(mesh.normals[k], mesh.normals[k + 12]);
        assert_eq!(mesh.uvs[k][0], 0.0);
        assert_eq!(mesh.uvs[k + 12][0], 1.0);
    }
    for j in 0..13 {
        assert_eq!(mesh.normals[j], mesh.normals[128 * 13 + j]);
        assert_eq!(mesh.uvs[j][1], 0.0);
        assert_eq!(mesh.uvs[128 * 13 + j][1], 1.0);
    }
    check_normal(
        mesh.normals[0],
        DVec3::new(1.4, -0.2, 0.0).normalize(),
        2e-4,
    );
    check_normal(
        mesh.normals[6],
        DVec3::new(-0.6, -0.2, 0.0).normalize(),
        2e-4,
    );
}

#[test]
fn almost_matched_loop_radii_close_at_vertex_precision() {
    let path = [DVec3::ZERO, DVec3::X, DVec3::ONE, DVec3::Y, DVec3::ZERO];
    let mesh = build(&path, &[0.001, 0.002, 0.003, 0.004, 0.0010000007], 8, true);
    assert!(mesh.closed);
    for j in 0..9 {
        assert_eq!(mesh.positions[j], mesh.positions[36 + j]);
        assert_eq!(mesh.normals[j], mesh.normals[36 + j]);
    }
}

#[test]
fn uneven_elbow_tapers_face_both_sides_of_the_join() {
    for (degrees, length, radii, sides) in [
        (109.0_f64, 0.415, [0.018, 0.095, 0.111], 32),
        (90.0, 0.125, [0.006, 0.038, 0.025], 4),
    ] {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let path = [-DVec3::X, DVec3::ZERO, DVec3::new(cos, sin, 0.0) * length];
        let mesh = build(&path, &radii, sides, false);
        for triangle in &mesh.indices {
            let [a, b, c] = triangle.map(|j| Vec3::from(mesh.positions[j as usize]).as_dvec3());
            let face = (b - a).cross(c - a).normalize();
            for &j in triangle {
                let normal = Vec3::from(mesh.normals[j as usize]).as_dvec3();
                assert!(
                    normal.dot(face) >= -1e-6,
                    "{degrees}° {triangle:?} corner {j}"
                );
            }
        }
        for ring in 0..3 {
            let start = ring * (sides as usize + 1);
            assert_eq!(mesh.normals[start], mesh.normals[start + sides as usize]);
        }
    }
}

#[test]
fn constant_tube_stays_radial_through_bends() {
    let path = [DVec3::ZERO, DVec3::Y, DVec3::ONE, DVec3::Z];
    let fixed = build(&path, &[0.15], 9, false);
    let repeated = build(&path, &[0.15; 4], 9, false);
    assert_eq!(fixed.normals, repeated.normals);
    for (i, center) in path.into_iter().enumerate() {
        for j in i * 10..i * 10 + 10 {
            let radial = (Vec3::from(fixed.positions[j]).as_dvec3() - center).normalize();
            check_normal(fixed.normals[j], radial, 1e-6);
        }
    }
}
