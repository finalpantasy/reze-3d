//! The four corners of a panel can all sit on zero crossings of a wave.
use glam::DVec3;
use reze_geom::{eval_geom_op, ops::warp_mesh, primitives::make_box};
use reze_ops::{GeomOp, WarpMode};
use std::f64::consts::TAU;

#[test]
fn a_wave_is_visible_even_when_every_original_corner_is_stationary() {
    for cycles in [1., -2., 4.] {
        let frequency = cycles * TAU;
        let op = GeomOp::Warp {
            inner: Box::new(GeomOp::Box {
                w: 1.0.into(),
                h: 1.0.into(),
                d: 0.125.into(),
                segs: [1; 3],
            }),
            mode: WarpMode::Wave,
            amplitude: 0.125.into(),
            frequency,
        };
        let (out, notes) = eval_geom_op(&op, true).unwrap();
        assert!(notes.is_empty());
        let (lo, hi) = out.bounds();
        assert!(
            lo[1] < -0.624 && hi[1] > 0.624,
            "missing peaks at {cycles} cycles"
        );
        assert!((out.signed_volume() / 0.125 - 1.).abs() < 0.001);
        for (&p, &n) in out.positions.iter().zip(&out.normals) {
            if n[1] == 0. {
                continue;
            }
            let [x, y, z] = p.map(f64::from);
            let (sx, cx) = (frequency * x).sin_cos();
            let (sz, cz) = (frequency * z).sin_cos();
            let base = y - 0.125 * sx * cz;
            assert!((base.abs() - 0.5).abs() < 1e-6);
            let ideal = base.signum()
                * DVec3::new(
                    -0.125 * frequency * cx * cz,
                    1.,
                    0.125 * frequency * sx * sz,
                )
                .normalize();
            assert!(
                ideal.distance(DVec3::from_array(n.map(f64::from))) < 1e-5,
                "bad normal at {p:?}"
            );
        }
    }
}

#[test]
fn new_samples_interpolate_skin_paint_and_second_uv_chart() {
    let mut m = make_box(1., 1., 0.125, [1; 3]).unwrap();
    for p in &m.positions {
        let u = p[0] + 0.5;
        let v = p[2] * 8. + 0.5;
        m.uvs1.push([u, v]);
        m.colors.push([u, v, 0.5, 1.]);
        m.joints.push([1, 2, 0, 0]);
        m.weights.push([u, 1. - u, 0., 0.]);
    }
    m.mat_slots = (0..12).collect();
    let warped = warp_mesh(&m, WarpMode::Wave, 0.125, TAU).unwrap();
    warped.validate().unwrap();
    assert!(warped.positions.len() > m.positions.len());
    for ((p, uv), color) in warped
        .positions
        .iter()
        .zip(&warped.uvs1)
        .zip(&warped.colors)
    {
        let [u, v] = [p[0] + 0.5, p[2] * 8. + 0.5];
        assert!((u - uv[0]).abs() < 1e-6 && (v - uv[1]).abs() < 1e-6);
        assert!((u - color[0]).abs() < 1e-6 && (v - color[1]).abs() < 1e-6);
    }
    for ((p, ids), weights) in warped
        .positions
        .iter()
        .zip(&warped.joints)
        .zip(&warped.weights)
    {
        let right = ids
            .iter()
            .zip(weights)
            .filter(|(&id, _)| id == 1)
            .map(|(_, w)| *w)
            .sum::<f32>();
        assert!((p[0] + 0.5 - right).abs() < 1e-6);
    }
    assert!(m
        .mat_slots
        .iter()
        .all(|slot| warped.mat_slots.contains(slot)));
}

#[test]
fn dense_and_idle_inputs_keep_their_existing_corners() {
    let dense = make_box(1., 1., 0.125, [64, 1, 8]).unwrap();
    let moved = warp_mesh(&dense, WarpMode::Wave, 0.125, TAU).unwrap();
    assert_eq!(dense.indices, moved.indices);
    assert_eq!(dense.uvs, moved.uvs);
    let plain = make_box(1., 1., 0.125, [1; 3]).unwrap();
    for (a, f) in [(0., TAU), (0.125, 0.)] {
        assert_eq!(warp_mesh(&plain, WarpMode::Wave, a, f).unwrap(), plain);
    }
}

#[test]
fn a_wave_cannot_allocate_more_samples_than_the_geometry_budget() {
    let m = make_box(1., 1., 0.125, [1; 3]).unwrap();
    for (a, f) in [(1., 1e120), (0.00001, 1e5)] {
        let err = warp_mesh(&m, WarpMode::Wave, a, f)
            .err()
            .expect("sampling budget");
        assert!(err.message.contains("triangles"), "{err}");
    }
}

#[test]
fn opposing_faces_of_a_thin_sheet_do_not_bias_the_volume() {
    let sheet = make_box(1., 0.01, 1., [1; 3]).unwrap();
    let out = warp_mesh(&sheet, WarpMode::Wave, 0.125, TAU).unwrap();
    out.validate().unwrap();
    assert!((out.signed_volume() / sheet.signed_volume() - 1.).abs() < 0.001);
    assert!(out.indices.len() > 100 && out.indices.len() < 12000);
    for tri in &out.indices {
        let [a, b, c] = tri.map(|j| DVec3::from_array(out.positions[j as usize].map(f64::from)));
        let face = (b - a).cross(c - a);
        assert!(tri
            .iter()
            .all(|&j| face.dot(DVec3::from_array(out.normals[j as usize].map(f64::from))) > 0.));
    }
}

#[test]
fn a_thin_sheet_stays_separated_between_samples() {
    for shift in [0., 0.0387] {
        let mut sheet = make_box(1., 0.001, 1., [1; 3]).unwrap();
        for p in &mut sheet.positions {
            p[0] += shift;
        }
        let out = warp_mesh(&sheet, WarpMode::Wave, 0.125, TAU).unwrap();
        let mut worst = 0_f64;
        for tri in &out.indices {
            let side = out.normals[tri[0] as usize][1].signum() as f64;
            if out.normals[tri[0] as usize][1] == 0. {
                continue;
            }
            let [a, b, c] =
                tri.map(|j| DVec3::from_array(out.positions[j as usize].map(f64::from)));
            for p in [(a + b + c) / 3., (a + b) / 2., (b + c) / 2., (c + a) / 2.] {
                let y = 0.0005 * side + 0.125 * (p.x * TAU).sin() * (p.z * TAU).cos();
                worst = worst.max((y - p.y).abs());
            }
        }
        assert!(
            worst < 0.00025,
            "peak error {worst} m exceeds one quarter of sheet thickness"
        );
    }
}

#[test]
fn off_center_wave_samples_face_their_shading_normals() {
    let mut sheet = make_box(1., 1., 0.125, [1; 3]).unwrap();
    for p in &mut sheet.positions {
        p[0] += 0.0387;
        p[2] += 0.37 * 0.0387;
    }
    for (amplitude, cycles) in [(0.125, 4.), (1., 1.), (1., 2.)] {
        let out = warp_mesh(&sheet, WarpMode::Wave, amplitude, cycles * TAU).unwrap();
        for tri in &out.indices {
            let [a, b, c] =
                tri.map(|j| DVec3::from_array(out.positions[j as usize].map(f64::from)));
            let face = (b - a).cross(c - a);
            assert!(
                tri.iter().all(|&j| face
                    .dot(DVec3::from_array(out.normals[j as usize].map(f64::from)))
                    > 0.),
                "backwards corner at {amplitude} on {cycles} cycles"
            );
        }
    }
}

#[test]
fn curved_wave_corners_face_the_surface_after_a_steep_shear() {
    for mut base in [
        reze_geom::primitives::make_sphere(0.5, 8).unwrap(),
        reze_geom::primitives::make_torus(0.4, 0.1, 24, 12).unwrap(),
    ] {
        for p in &mut base.positions {
            p[0] += 0.0387;
            p[2] += 0.37 * 0.0387;
        }
        base.tangents = base
            .normals
            .iter()
            .map(|&n| {
                let t = DVec3::from_array(n.map(f64::from))
                    .any_orthonormal_vector()
                    .as_vec3();
                [t.x, t.y, t.z, 1.]
            })
            .collect();
        let out = warp_mesh(&base, WarpMode::Wave, 0.5, 2. * TAU).unwrap();
        out.validate().unwrap();
        assert_eq!(out.tangents.len(), out.positions.len());
        for (&n, &[x, y, z, _]) in out.normals.iter().zip(&out.tangents) {
            assert!(
                glam::Vec3::from_array(n)
                    .dot(glam::Vec3::new(x, y, z))
                    .abs()
                    < 1e-4
            );
        }
        assert!((out.signed_volume() / base.signed_volume() - 1.).abs() < 0.001);
        for tri in &out.indices {
            let [a, b, c] =
                tri.map(|j| DVec3::from_array(out.positions[j as usize].map(f64::from)));
            let face = (b - a).cross(c - a);
            assert!(
                tri.iter().all(|&j| face
                    .dot(DVec3::from_array(out.normals[j as usize].map(f64::from)))
                    > 0.),
                "backwards shading at {a:?}, {b:?}, {c:?}"
            );
        }
    }
}

#[test]
fn a_tall_neighbor_does_not_hide_the_thickness_of_a_panel() {
    let plate = make_box(1., 0.001, 1., [1; 3]).unwrap();
    let mut post = make_box(0.125, 5., 0.125, [1; 3]).unwrap();
    for p in &mut post.positions {
        p[1] += 3.;
    }
    let both = reze_geom::ops::merge_meshes(&[plate, post]).unwrap();
    let out = warp_mesh(&both, WarpMode::Wave, 0.125, TAU).unwrap();
    let mut checked = 0;
    for tri in &out.indices {
        let [a, b, c] = tri.map(|j| DVec3::from_array(out.positions[j as usize].map(f64::from)));
        let p = (a + b + c) / 3.;
        let side = out.normals[tri[0] as usize][1];
        if side != 0. && p.y.abs() < 0.25 {
            let y =
                0.0005 * f64::from(side.signum()) + 0.125 * (p.x * TAU).sin() * (p.z * TAU).cos();
            assert!(
                (p.y - y).abs() < 0.00025,
                "sheet thickness lost around {p:?}"
            );
            checked += 1;
        }
    }
    assert!(checked > 100);
}

#[test]
fn a_tilted_thin_sheet_is_sampled_at_its_own_thickness() {
    let mut panel = make_box(1., 0.001, 0.75, [1; 3]).unwrap();
    let turn = glam::DQuat::from_rotation_x(0.15);
    panel.mat_slots = panel
        .indices
        .iter()
        .map(|t| {
            let y = panel.normals[t[0] as usize][1];
            if y > 0. {
                1
            } else if y < 0. {
                2
            } else {
                0
            }
        })
        .collect();
    for p in panel.positions.iter_mut().chain(&mut panel.normals) {
        *p = (turn * DVec3::from_array(p.map(f64::from)))
            .as_vec3()
            .to_array();
    }
    let frequency = 2. * TAU;
    let out = warp_mesh(&panel, WarpMode::Wave, 0.125, frequency).unwrap();
    for (&tri, &slot) in out.indices.iter().zip(&out.mat_slots) {
        if slot == 0 {
            continue;
        }
        let [a, b, c] = tri.map(|j| DVec3::from_array(out.positions[j as usize].map(f64::from)));
        let mut p = (a + b + c) / 3.;
        p.y -= 0.125 * (p.x * frequency).sin() * (p.z * frequency).cos();
        let y = (turn.inverse() * p).y;
        let expected = if slot == 1 { 0.0005 } else { -0.0005 };
        assert!(
            (y - expected).abs() < 0.00025,
            "panel side moved through its center at {p:?}"
        );
    }
}

#[test]
fn a_wave_cannot_drop_skin_weights_at_an_intersection() {
    let mut m = make_box(1., 1., 0.125, [1; 3]).unwrap();
    for p in &m.positions {
        m.joints.push(if p[0] < 0. {
            [0, 1, 2, 0]
        } else {
            [3, 4, 5, 0]
        });
        m.weights.push([0.5, 0.25, 0.25, 0.]);
    }
    let err = warp_mesh(&m, WarpMode::Wave, 0.125, TAU)
        .err()
        .expect("unrepresentable skin");
    assert!(err.message.contains("skin"), "{err}");
}

#[test]
fn intentionally_inward_normals_remain_authored() {
    let mut m = make_box(1., 1., 0.125, [1; 3]).unwrap();
    let index = m.normals.iter().position(|n| n[1] == 1.).unwrap();
    m.normals[index] = [0., -1., 0.];
    let out = warp_mesh(&m, WarpMode::Wave, 0.125, TAU).unwrap();
    assert!(out.normals[index][1] < 0.);
}
