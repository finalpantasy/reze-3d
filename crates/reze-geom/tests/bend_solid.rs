//! A closed strip follows the bend all the way around, even without authored segments.
use glam::DVec3;
use reze_geom::{eval_geom_op, ops::bend_mesh, primitives::make_box};
use reze_ops::{Axis, GeomOp};
use reze_types::MeshData;
use std::collections::HashMap;

fn plate() -> MeshData {
    make_box(1., 0.01, 0.1, [1; 3]).unwrap()
}

/// Count physical edges across split UV and hard-normal seams.
fn solid(m: &MeshData, expected: f64) {
    assert!(m.closed);
    m.validate().unwrap();
    let ratio = m.signed_volume() / expected;
    assert!((ratio - 1.).abs() < 0.001, "volume ratio {ratio}");
    let mut edges = HashMap::new();
    for &tri in &m.indices {
        let p = tri.map(|i| m.positions[i as usize]);
        let [a, b, c] = p.map(|p| DVec3::from_array(p.map(f64::from)));
        let face = (b - a).cross(c - a);
        assert!(face.length_squared() > 0., "collapsed {p:?}");
        for i in tri {
            let n = DVec3::from_array(m.normals[i as usize].map(f64::from));
            assert!(face.dot(n) > 0., "inverted face {p:?}, normal {n:?}");
        }
        let [a, b, c] = p.map(|p| p.map(|v| (v + 0.).to_bits()));
        for (a, b) in [(a, b), (b, c), (c, a)] {
            let counts = edges.entry((a.min(b), a.max(b))).or_insert([0, 0]);
            counts[usize::from(a < b)] += 1;
        }
    }
    assert!(edges.values().all(|s| *s == [1, 1]), "open or shared edge");
}

#[test]
fn public_bend_follows_the_arc_instead_of_joining_its_ends() {
    for degrees in [45., 90., -90., 170., 180., -270., 360., -360.] {
        let op = GeomOp::Bend {
            inner: Box::new(GeomOp::Box {
                w: 1.0.into(),
                h: 0.01.into(),
                d: 0.1.into(),
                segs: [1; 3],
            }),
            axis: Axis::X,
            bend_axis: Axis::Y,
            angle: f64::to_radians(degrees).into(),
        };
        let (mesh, _) = eval_geom_op(&op, true).unwrap();
        solid(&mesh, 0.001);
        assert!(mesh.indices.len() < 16 * 128);
        if degrees.abs() == 360. {
            let used: std::collections::HashSet<_> = mesh.indices.as_flattened().iter().collect();
            assert_eq!(used.len(), mesh.positions.len(), "orphaned cap corners");
        }
        if degrees == 180. {
            let (_, high) = mesh.bounds();
            let radius = 1. / std::f64::consts::PI;
            assert!((f64::from(high[0]) - (-0.5 + radius + 0.005)).abs() < 1e-6);
        }
    }
}

#[test]
fn winding_and_scale_hold_for_every_pair_of_axes() {
    for a in [Axis::X, Axis::Y, Axis::Z] {
        for b in [Axis::X, Axis::Y, Axis::Z] {
            if a == b {
                continue;
            }
            for size in [0.001, 1., 10.] {
                let mut dims = [size * 0.1; 3];
                dims[a as usize] = size;
                let [w, h, d] = dims;
                let m = make_box(w, h, d, [3, 2, 5]).unwrap();
                let bent = bend_mesh(&m, a, b, -2.4).unwrap();
                solid(&bent, m.signed_volume());
            }
        }
    }
}

#[test]
fn inserted_corners_follow_paint_uvs_skin_and_material_boundaries() {
    let mut m = plate();
    // Put the same longitudinal parameter in four independent channels.
    for p in &m.positions {
        let u = p[0] + 0.5;
        m.uvs1.push([u, 1. - u]);
        m.colors.push([u, 1. - u, 0.25, 1.]);
        m.joints.push([2, 9, 0, 0]);
        m.weights.push([1. - u, u, 0., 0.]);
    }
    m.mat_slots = (0..m.indices.len() as u16).collect();
    let angle = std::f64::consts::FRAC_PI_2;
    let out = bend_mesh(&m, Axis::X, Axis::Y, angle).unwrap();
    assert!(out.positions.len() > m.positions.len());
    solid(&out, m.signed_volume());
    for (i, p) in out.positions.iter().enumerate() {
        let u = ((f64::from(p[0]) + 0.5).atan2(1. / angle - f64::from(p[1])) / angle) as f32;
        assert!((out.uvs1[i][0] - u).abs() < 1e-6);
        assert!((out.uvs1[i][1] + u - 1.).abs() < 1e-6);
        assert!((out.colors[i][0] - u).abs() < 1e-6);
        let w: f32 = out.joints[i]
            .iter()
            .zip(out.weights[i])
            .filter_map(|(j, v)| (*j == 9).then_some(v))
            .sum();
        assert!((w - u).abs() < 1e-6);
    }
    for slot in &m.mat_slots {
        assert!(out.mat_slots.contains(slot));
    }
    for (&slot, tri) in out.mat_slots.iter().zip(&out.indices) {
        for &i in tri {
            let [u, v] = out.uvs[i as usize];
            if slot % 2 == 0 {
                assert!(u + 1e-6 >= v);
            } else {
                assert!(v + 1e-6 >= u);
            }
        }
    }
}

#[test]
fn a_finely_sampled_strip_needs_no_more_corners() {
    let m = make_box(1., 0.01, 0.1, [128, 1, 1]).unwrap();
    let out = bend_mesh(&m, Axis::X, Axis::Y, 1.2).unwrap();
    assert_eq!(out.indices, m.indices);
    assert_eq!(out.uvs, m.uvs);
    solid(&out, m.signed_volume());
}

#[test]
fn over_budget_bends_are_rejected_without_changing_the_input() {
    // A valid high-detail rim. The long faces alone would generate
    // 18,004 × 241 triangles at this angle.
    let m = make_box(1., 0.01, 0.1, [1, 1, 4500]).unwrap();
    m.validate().unwrap();
    let original = m.clone();
    let err = bend_mesh(&m, Axis::X, Axis::Y, 5.9)
        .err()
        .expect("triangle limit");
    assert!(err.message.contains("4000000"), "{err:?}");
    assert_eq!(m, original);
}

#[test]
fn nearly_coincident_sections_do_not_create_slivers() {
    let angle = std::f64::consts::FRAC_PI_2;
    for m in [
        make_box(0.001, 0.00001, 0.0001, [8, 1, 1]).unwrap(),
        reze_geom::primitives::make_sphere(0.25, 16).unwrap(),
    ] {
        let bent = bend_mesh(&m, Axis::X, Axis::Z, angle).unwrap();
        solid(&bent, m.signed_volume());
    }
}

#[test]
fn off_center_bends_account_for_the_radial_stretch() {
    let mut m = plate();
    for v in &mut m.positions {
        v[1] += 0.15;
    }
    for angle in [1.4, -1.4] {
        let expected = m.signed_volume() * (1. - 0.15 * angle);
        let out = bend_mesh(&m, Axis::X, Axis::Y, angle).unwrap();
        solid(&out, expected);
    }
}

#[test]
fn incompatible_end_caps_and_folds_are_not_returned_as_closed_solids() {
    let mut m = plate();
    for p in &mut m.positions {
        if p[0] > 0. {
            p[2] *= 0.4;
        }
    }
    let ring = bend_mesh(&m, Axis::X, Axis::Y, std::f64::consts::TAU).unwrap_err();
    assert!(ring.message.contains("matching end faces"));
    let cube = make_box(1., 1., 1., [1; 3]).unwrap();
    let fold = bend_mesh(&cube, Axis::X, Axis::Y, 2.5).unwrap_err();
    assert!(fold.message.contains("center"));
}

#[test]
fn cuts_must_fit_at_the_available_coordinate_precision() {
    let mut m = make_box(0.001, 0.00001, 0.0001, [1; 3]).unwrap();
    for p in &mut m.positions {
        p[0] += 1000.;
    }
    m.validate().unwrap();
    let original = m.clone();
    let err = bend_mesh(&m, Axis::X, Axis::Y, std::f64::consts::FRAC_PI_2).unwrap_err();
    assert!(err.message.contains("precision"));
    assert_eq!(m, original);
}

#[test]
fn a_gap_that_rounds_away_does_not_leave_coincident_caps() {
    let m = plate();
    for sign in [-1., 1.] {
        let gap = sign * 359.999999_f64.to_radians();
        let err = bend_mesh(&m, Axis::X, Axis::Y, gap).unwrap_err();
        assert!(err.message.contains("remaining gap"));
        let visible = bend_mesh(&m, Axis::X, Axis::Y, sign * 359.9_f64.to_radians()).unwrap();
        solid(&visible, m.signed_volume());
    }
}

#[test]
fn thin_oblique_material_gets_the_same_accuracy_as_an_axial_strip() {
    let m = make_box(1., 0.001, 0.1, [11, 1, 1]).unwrap();
    let m = reze_geom::ops::transform_raw(
        &m,
        DVec3::ZERO,
        glam::DQuat::from_rotation_z(std::f64::consts::FRAC_PI_4),
        DVec3::ONE,
    );
    let out = bend_mesh(&m, Axis::X, Axis::Y, std::f64::consts::FRAC_PI_4).unwrap();
    solid(&out, m.signed_volume());
}

#[test]
fn closed_ring_keeps_the_side_charts_and_corner_channels() {
    let mut m = plate();
    m.uvs1.clone_from(&m.uvs);
    m.tangents = vec![[1., 0., 0., 1.]; m.positions.len()];
    m.colors = vec![[0.2, 0.4, 0.6, 0.8]; m.positions.len()];
    m.joints = vec![[2, 9, 0, 0]; m.positions.len()];
    m.weights = vec![[0.6, 0.4, 0., 0.]; m.positions.len()];
    m.mat_slots = (0..12).map(|i| i / 2).collect();
    let out = bend_mesh(&m, Axis::X, Axis::Y, std::f64::consts::TAU).unwrap();
    solid(&out, m.signed_volume());
    assert_eq!(out.uvs, out.uvs1);
    assert_eq!(out.colors, vec![m.colors[0]; out.positions.len()]);
    assert_eq!(out.tangents.len(), out.positions.len());
    assert_eq!(out.joints.len(), out.positions.len());
    for (&j, &w) in out.joints.iter().zip(&out.weights) {
        assert_eq!(j, m.joints[0]);
        assert!((w[0] - 0.6).abs() < 1e-6 && (w[1] - 0.4).abs() < 1e-6);
    }
    assert!(out
        .mat_slots
        .iter()
        .all(|&slot| matches!(slot, 0 | 1 | 4 | 5)));
    assert_eq!(out.mat_slots.len(), out.indices.len());
}

#[test]
fn an_interpolated_corner_must_not_silently_lose_skin_motion() {
    let mut m = plate();
    m.joints = m
        .positions
        .iter()
        .map(|p| {
            if p[0] < 0. {
                [1, 2, 3, 4]
            } else {
                [1, 2, 3, 9]
            }
        })
        .collect();
    m.weights = vec![[0.6, 0.25, 0.125, 0.025]; m.positions.len()];
    m.validate().unwrap();
    let err = bend_mesh(&m, Axis::X, Axis::Y, 1.2)
        .err()
        .expect("five influences at each new corner");
    assert!(err.message.contains("four skin influences"));
}
