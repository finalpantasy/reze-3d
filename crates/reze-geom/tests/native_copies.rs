//! The native modifiers must agree with transforming and merging each part in order.
use glam::{DQuat, DVec3};
use reze_geom::{
    modify::{apply, Path},
    ops::{merge_meshes, transform_raw},
    primitives::{make_box, make_cylinder},
};
use reze_ops::{GeomOp, Modifier};
use reze_types::{MeshData, ScalarInput};

fn bolt() -> MeshData {
    let mut m = make_cylinder(0.012, 0.007, 6).unwrap();
    let n = m.positions.len();
    m.closed = true;
    m.uvs1 = m.uvs.iter().map(|&[u, v]| [v, 1.0 - u]).collect();
    m.mat_slots = (0..m.indices.len()).map(|i| (i % 3) as u16).collect();
    m.colors = (0..n)
        .map(|i| [0.2, 0.5, i as f32 / n as f32, 1.0])
        .collect();
    // Preserve the binding and turn each tangent with its copy.
    m.joints = vec![[0; 4]; n];
    m.weights = vec![[1.0, 0.0, 0.0, 0.0]; n];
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
    m
}

fn same(actual: &MeshData, expected: &MeshData) {
    for (a, b) in [
        (&actual.positions, &expected.positions),
        (&actual.normals, &expected.normals),
    ] {
        for (a, b) in a.iter().zip(b) {
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
    }
    assert_eq!(actual, expected);
}

fn check(base: &MeshData, op: Modifier, at: impl Iterator<Item = (DVec3, DQuat)>) {
    let parts: Vec<_> = at
        .map(|(p, q)| transform_raw(base, p, q, DVec3::ONE))
        .collect();
    let expected = merge_meshes(&parts).unwrap();
    let out = apply(base, None, &op, &mut Vec::new()).unwrap();
    same(&out, &expected);
}

#[test]
fn ring_keeps_paint_uv_seams_slots_and_winding() {
    let m = bolt();
    for count in [1, 257] {
        let op = Modifier::Ring {
            count,
            radius: 0.75.into(),
        };
        check(
            &m,
            op,
            (0..count).map(|i| {
                let q = DQuat::from_rotation_y(std::f64::consts::TAU * i as f64 / count as f64);
                (q * DVec3::new(0.75, 0.0, 0.0), q)
            }),
        );
    }
}

#[test]
fn grid_stacks_y_and_runs_z_first_even_with_missing_channels() {
    let mut m = make_box(0.2, 0.3, 0.4, [1; 3]).unwrap();
    m.closed = false;
    m.mat_slots.clear();
    m.normals.clear();
    for painted in [false, true] {
        if painted {
            m = bolt();
        }
        let op = Modifier::Grid {
            count: [3, 4, 21],
            spacing: [-0.5, 2.0, 1.0].map(Into::into),
        };
        let mut places = Vec::new();
        for i in -1..=1 {
            for j in 0..4 {
                for k in -10..=10 {
                    places.push((
                        DVec3::new(-0.5 * i as f64, 2.0 * j as f64, k as f64),
                        DQuat::IDENTITY,
                    ));
                }
            }
        }
        check(&m, op, places.into_iter());
    }
}

#[test]
fn along_preserves_frames_counts_and_spacing_at_each_end() {
    let m = bolt();
    let mut points: Vec<_> = [[0., 0., 0.], [1., 0.2, 0.], [1., 0.1, 2.], [0., 0., 1.]]
        .map(|p| p.map(ScalarInput::from))
        .into();
    for looped in [false, true] {
        if looped {
            points.push(points[0].clone());
        }
        let path = Path::new(&points).unwrap();
        let l = path.length();
        let frame = |d| {
            let (p, mat) = path.frame(d);
            (p, DQuat::from_mat3(&mat).normalize())
        };
        for count in [1, 239] {
            let op = Modifier::Along {
                points: points.clone(),
                count: Some(count),
                spacing: None,
                on: None,
            };
            let gaps = if looped { count } else { (count - 1).max(1) };
            check(
                &m,
                op,
                (0..count).map(|i| frame(l * i as f64 / gaps as f64)),
            );
        }
        for (spacing, n) in [(l / 4.0, if looped { 4 } else { 5 }), (l * 3.0, 1)] {
            let op = Modifier::Along {
                points: points.clone(),
                count: None,
                spacing: Some(spacing.into()),
                on: None,
            };
            check(&m, op, (0..n).map(|i| frame(i as f64 * spacing)));
        }
    }
}

fn scatter(seed: u32, count: u32) -> MeshData {
    let op = Modifier::Scatter {
        on: Box::new(GeomOp::Box {
            w: 3.0.into(),
            h: 0.5.into(),
            d: 2.0.into(),
            segs: [1; 3],
        }),
        count,
        seed,
        scale: [0.5, 1.25],
        tilt: "23 deg".into(),
    };
    let on = make_box(3.0, 0.5, 2.0, [1; 3]).unwrap();
    apply(&bolt(), Some(&on), &op, &mut Vec::new()).unwrap()
}

#[test]
fn tilted_scatter_repeats_exactly_across_workers() {
    let run = |n| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .unwrap()
            .install(|| scatter(13, 503))
    };
    let mesh = run(1);
    same(&mesh, &run(3));
    let base = bolt();
    assert_eq!(mesh.mat_slots, base.mat_slots.repeat(503));
    assert_eq!(mesh.colors, base.colors.repeat(503));
    assert_eq!(mesh.uvs1, base.uvs1.repeat(503));
    mesh.validate().unwrap();
}

#[test]
fn empty_axes_and_oversized_copy_counts_fail() {
    let m = bolt();
    let err = |op| apply(&m, None, &op, &mut Vec::new()).unwrap_err().message;
    for count in [[0, 11, 7], [11, 0, 7], [11, 7, 0]] {
        let grid = Modifier::Grid {
            count,
            spacing: [1.0; 3].map(Into::into),
        };
        assert!(err(grid).contains("grid: no copies"));
    }
    let grid = Modifier::Grid {
        count: [u32::MAX; 3],
        spacing: [1.0; 3].map(Into::into),
    };
    assert!(err(grid).contains("limit 5000000"));
    let op = Modifier::Ring {
        count: u32::MAX,
        radius: 1.0.into(),
    };
    assert!(err(op).contains("limit 5000000"));
}

#[test]
fn all_eight_high_seed_bits_change_native_scatter() {
    let reference = scatter(5, 5);
    let mut layouts = vec![reference.positions];
    for bit in 24..32 {
        let seed = 5 | (1 << bit);
        let positions = scatter(seed, 5).positions;
        assert!(
            !layouts.contains(&positions),
            "bit {bit} did not distinguish scatter seeds"
        );
        assert_eq!(positions, scatter(seed, 5).positions);
        layouts.push(positions);
    }
}

#[test]
fn arrays_agree_with_each_copy_transformed_in_order() {
    use reze_geom::ops::{make_linear_array, make_polar_array};
    use reze_ops::Axis;

    let m = bolt();
    let step = DVec3::new(0.07, -0.12, 0.055);
    for count in [1, 7, 124] {
        let parts: Vec<_> = (0..count)
            .map(|i| transform_raw(&m, step * i as f64, DQuat::IDENTITY, DVec3::ONE))
            .collect();
        let out = make_linear_array(&m, count, &step.to_array().map(Into::into)).unwrap();
        same(&out, &merge_meshes(&parts).unwrap());

        for axis in [Axis::X, Axis::Y, Axis::Z] {
            for (sweep, turn) in [(std::f64::consts::TAU, true), (-2.5, false)] {
                let n = if sweep < 0. && count > 1 {
                    count - 1
                } else {
                    count
                };
                let parts: Vec<_> = (0..count)
                    .map(|i| {
                        let angle = i as f64 / n as f64 * sweep;
                        let (rotation, outward) = match axis {
                            Axis::X => (DQuat::from_rotation_x(angle), DVec3::Y),
                            Axis::Y => (DQuat::from_rotation_y(angle), DVec3::X),
                            Axis::Z => (DQuat::from_rotation_z(angle), DVec3::X),
                        };
                        let p = rotation * (outward * 2.5);
                        let q = if turn { rotation } else { DQuat::IDENTITY };
                        transform_raw(&m, p, q, DVec3::ONE)
                    })
                    .collect();
                let out = make_polar_array(&m, count, axis, 2.5, sweep, turn).unwrap();
                same(&out, &merge_meshes(&parts).unwrap());
            }
        }
    }
}
