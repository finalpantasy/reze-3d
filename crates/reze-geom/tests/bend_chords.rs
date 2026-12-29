//! A gentle warp may turn a thin triangle inside out even below the distance tolerance.
use reze_geom::formula::bend_mesh_by_formulas;
use reze_types::MeshData;

fn cap(x: f32, h: f32) -> MeshData {
    // The long shared edge crosses a hard material and UV seam.
    let mut m = MeshData {
        positions: vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [x, h, 0.],
            [1., 0., 0.],
            [-0., 0., 0.],
            [0.5, -0.25, 0.],
        ],
        indices: vec![[0, 1, 2], [3, 4, 5]],
        mat_slots: vec![2, 7],
        ..MeshData::default()
    };
    m.uvs = m
        .positions
        .iter()
        .enumerate()
        .map(|(i, p)| [p[0], p[1] + if i < 3 { 0. } else { 1. }])
        .collect();
    m.uvs1 = m
        .uvs
        .iter()
        .map(|u| [0.25 * u[0] + 0.5, 0.5 * u[1]])
        .collect();
    m
}

fn good_faces(m: &MeshData) {
    for t in &m.indices {
        let [a, b, c] = t.map(|i| m.positions[i as usize]);
        assert!(
            (b[0] - a[0]) * (c[1] - a[1]) > (c[0] - a[0]) * (b[1] - a[1]),
            "inverted or collapsed: {a:?} {b:?} {c:?}"
        );
    }
}

#[test]
fn shallow_curve_keeps_thin_faces_and_seams() {
    for (x, h) in [(0.5, 0.001), (0.31, 0.0002), (0.25, 0.0011)] {
        for max_bend in [None, Some(0.006), Some(0.0004)] {
            let out = bend_mesh_by_formulas(
                &cap(x, h),
                [None, Some("y-0.012*x*(1-x)"), None],
                None,
                max_bend,
                38.,
            )
            .unwrap();
            good_faces(&out);
            assert!((4..=24).contains(&out.indices.len()));
            assert_eq!(out.uvs1.len(), out.positions.len());
            for (a, b) in out.uvs.iter().zip(&out.uvs1) {
                assert!((0.25 * a[0] + 0.5 - b[0]).abs() < 1e-6);
                assert!((0.5 * a[1] - b[1]).abs() < 1e-6);
            }
            let seam = |slot: u16, offset: f32| {
                let mut xs = Vec::new();
                for (t, &s) in out.indices.iter().zip(&out.mat_slots) {
                    if s != slot {
                        continue;
                    }
                    for &id in t {
                        let i = id as usize;
                        if out.uvs[i][1] == offset {
                            // Signed zeros represent the same position on opposite seams.
                            xs.push(out.positions[i].map(|v| (v + 0.).to_bits()));
                        }
                    }
                }
                xs.sort_unstable();
                xs.dedup();
                xs
            };
            let a = seam(2, 0.);
            assert!(a.len() >= 3);
            assert_eq!(a, seam(7, 1.));
        }
    }
}

#[test]
fn linear_transforms_and_real_mirrors_need_no_extra_faces() {
    for x in [Some("x+0.08*y"), Some("-x"), Some("-x-0.04*y")] {
        let m = bend_mesh_by_formulas(&cap(0.3, 0.001), [x, None, None], None, None, 38.).unwrap();
        good_faces(&m);
        assert_eq!(m.indices.len(), 2);
    }
}

#[test]
fn rotated_and_reversed_bends_keep_orientation() {
    // Rotate the xy plane into yz and then reflect its height. Both maps
    // have a positive Jacobian relative to the corresponding source face.
    for sign in [1.0f32, -1.] {
        let mut m = cap(0.4375, 0.0005);
        for [x, y, z] in &mut m.positions {
            (*x, *y, *z) = (0., *x, sign * *y);
        }
        let z = if sign > 0. {
            "z-0.012*y*(1-y)"
        } else {
            "z+0.012*y*(1-y)"
        };
        let out = bend_mesh_by_formulas(&m, [None, None, Some(z)], None, None, 38.).unwrap();
        assert!((4..=24).contains(&out.indices.len()));
        for t in &out.indices {
            let [a, b, c] = t.map(|i| out.positions[i as usize]);
            assert!(sign * ((b[1] - a[1]) * (c[2] - a[2]) - (c[1] - a[1]) * (b[2] - a[2])) > 0.);
        }
    }
}

#[test]
fn shared_vertices_do_not_repeat_formula_evaluation_per_edge() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = AtomicUsize::new(0);
    let mut m = reze_geom::primitives::make_box(1., 1., 1., [8; 3]).unwrap();
    let n = m.indices.len();
    let bend = |p: [f64; 3]| {
        calls.fetch_add(1, Ordering::Relaxed);
        [p[0] + 0.03 * p[2], p[1], p[2]]
    };
    reze_geom::bend_split::split_for_bend(&mut m, bend, 0., None).unwrap();
    assert_eq!(m.indices.len(), n);
    let count = calls.load(Ordering::Relaxed);
    // At most three interior samples per edge, a face probe and each vertex once.
    assert!(
        count <= 10 * n + m.positions.len(),
        "{count} calls for {n} triangles"
    );
}

#[test]
fn adjacent_triangles_share_interior_edge_samples_in_both_directions() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut m = MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        ..MeshData::default()
    };
    let original = m.clone();
    let calls = AtomicUsize::new(0);
    reze_geom::bend_split::split_for_bend(
        &mut m,
        |p| {
            calls.fetch_add(1, Ordering::Relaxed);
            p
        },
        0.,
        None,
    )
    .unwrap();
    assert_eq!(m, original);
    // Four endpoints and three interior samples on each of five edges.
    assert!(calls.into_inner() <= 4 + 3 * 5);
}

#[test]
fn a_cache_collision_cannot_transfer_a_cut_to_an_unrelated_face() {
    for reversed in [false, true] {
        // Edges differing by 128 in both indices occupy the same cache slot.
        let mut positions = vec![[0., 0., 0.]; 131];
        positions[..3].copy_from_slice(&[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]]);
        positions[128..].copy_from_slice(&[[0., 0., 2.], [0., 1., 2.], [0., 0., 3.]]);
        let mut m = MeshData {
            positions,
            indices: vec![[0, 1, 2], [128, 129, 130]],
            mat_slots: vec![2, 7],
            ..MeshData::default()
        };
        if reversed {
            m.indices.reverse();
            m.mat_slots.reverse();
        }
        reze_geom::bend_split::split_for_bend(
            &mut m,
            |[x, y, z]| [x, y, z + 0.16 * x * x],
            0.02,
            None,
        )
        .unwrap();
        assert!(m.indices.contains(&[128, 129, 130]));
        assert_eq!(m.mat_slots.iter().filter(|&&s| s == 7).count(), 1);
        assert_eq!(m.mat_slots.iter().filter(|&&s| s == 2).count(), 3);
    }
}

#[test]
fn short_edges_and_rejected_trials_need_no_formula_calls() {
    let mut m = MeshData {
        // The last position sets the scale but is not part of any face.
        positions: vec![[0., 0., 0.], [0.001, 0., 0.], [0., 0.001, 0.], [1., 0., 0.]],
        indices: vec![[0, 1, 2]],
        ..MeshData::default()
    };
    let unused = |_| panic!("a short edge or rejected trial evaluated the formula");
    reze_geom::bend_split::split_for_bend(&mut m, unused, 0., None).unwrap();
    m.indices.push([1, 3, 2]);
    reze_geom::bend_split::split_for_bend(&mut m, unused, 0.0001, Some(1)).unwrap();
    assert_eq!(m.indices, [[0, 1, 2], [1, 3, 2]]);
}

#[test]
fn a_discarded_correction_keeps_every_source_stream_and_the_unwelded_seam() {
    let mut m = cap(0.31, 0.0002);
    m.positions[4][0] = 0.0000001;
    m.colors = vec![[0.3, 0.2, 0.1, 1.]; m.positions.len()];
    let original = m.clone();
    let shear = |[x, y, z]: [f64; 3]| [x, y - 0.012 * x * (1. - x), z];
    // The first correction would fit, but the full repair needs another cut.
    reze_geom::bend_split::split_for_bend(&mut m, shear, 0., Some(4)).unwrap();
    assert_eq!(m, original);
}

#[test]
fn near_seams_share_repeated_cuts_without_moving_existing_vertices() {
    let shear = |[x, y, z]: [f64; 3]| [x, y - 0.012 * x * (1. - x), z];
    for offset in [1e-7, -1e-7, 4e-7, -4e-7] {
        let mut m = cap(0.31, 0.0002);
        m.positions[4][0] = offset;
        // A separate tiny feature fits entirely within a single weld cell.
        m.positions
            .extend([[0., 0., 1e-4], [1e-7, 0., 1e-4], [0., 1e-7, 1e-4]]);
        m.indices.push([6, 7, 8]);
        m.mat_slots.push(9);
        m.uvs.resize(9, [0., 0.]);
        m.uvs1.resize(9, [0., 0.]);
        m.colors = (0..9).map(|i| [i as f32 / 8., 0., 1., 1.]).collect();
        let original = m.clone();
        reze_geom::bend_split::split_for_bend(&mut m, shear, 0., Some(7)).unwrap();
        assert_eq!(&m.positions[..9], original.positions);
        assert_eq!(&m.colors[..9], original.colors);
        assert!(m.indices.contains(&[6, 7, 8]));
        assert_eq!(m.indices.len(), 7);
        assert_eq!(m.colors.len(), m.positions.len());
        for (slot, y) in [(2, 0.), (7, 1.)] {
            let mut knots = Vec::new();
            for (t, &s) in m.indices.iter().zip(&m.mat_slots) {
                if s == slot {
                    for &id in t {
                        let i = id as usize;
                        let [u, v] = m.uvs[i];
                        if v == y {
                            knots.push(u);
                            let x = if slot == 2 { u } else { u + offset * (1. - u) };
                            assert!((m.positions[i][0] - x).abs() < 1e-7);
                            let color = if slot == 2 { u } else { 4. - u };
                            assert_eq!(m.colors[i], [color / 8., 0., 1., 1.]);
                        }
                    }
                }
            }
            knots.sort_by(f32::total_cmp);
            knots.dedup();
            assert_eq!(knots, [0., 0.25, 0.5, 1.]);
        }
        for v in &mut m.positions {
            *v = shear(v.map(f64::from)).map(|x| x as f32);
        }
        good_faces(&m);
    }
}

#[test]
fn optional_cuts_do_not_weld_an_unrelated_small_triangle() {
    let mut m = cap(0.5, 0.001);
    m.positions
        .extend([[0., 0., 1e-4], [1e-7, 0., 1e-4], [0., 1e-7, 1e-4]]);
    m.indices.push([6, 7, 8]);
    m.mat_slots.push(9);
    m.uvs.resize(9, [0., 0.]);
    m.uvs1.resize(9, [0., 0.]);
    let before = m.positions.clone();
    let shear = |[x, y, z]: [f64; 3]| [x, y - 0.012 * x * (1. - x), z];
    reze_geom::bend_split::split_for_bend(&mut m, shear, 0., None).unwrap();
    assert!(m.indices.len() > 3);
    assert_eq!(&m.positions[..before.len()], before.as_slice());
    assert!(m.indices.contains(&[6, 7, 8]));
}

#[test]
fn decline_cuts_that_round_a_thin_face_to_zero_area() {
    let mut m = cap(0.5, 0.00005);
    let original = m.clone();
    let warp = |[x, y, z]: [f64; 3]| [x, 8192. + y - 0.012 * x * (1. - x), z];
    // The f64 image of the midpoint is separate from the apex. In f32 they coincide.
    assert_eq!(
        warp([0.5, 0., 0.])[1] as f32,
        warp([0.5, 0.00005, 0.])[1] as f32
    );
    reze_geom::bend_split::split_for_bend(&mut m, warp, 0., None).unwrap();
    assert_eq!(m, original);
}

#[test]
fn twist_rebuilds_tangents_on_new_vertices() {
    let m = MeshData {
        positions: vec![[0., 1., 0.], [1., 1., 0.], [0.5, 0.9997, 0.]],
        indices: vec![[0, 1, 2]],
        uvs: vec![[0., 1.], [1., 1.], [0.5, 0.]],
        normals: vec![[0., 0., -1.]; 3],
        tangents: vec![[1., 0., 0., -1.]; 3],
        ..MeshData::default()
    };
    m.validate().unwrap();
    for angle in [0.1, 0.7] {
        let out = reze_geom::ops::twist_mesh(&m, reze_ops::Axis::X, angle, None).unwrap();
        assert!(out.positions.len() > 3);
        out.validate().unwrap();
        assert_eq!(out.tangents.len(), out.positions.len());
        for (n, t) in out.normals.iter().zip(&out.tangents) {
            assert!((n[0] * t[0] + n[1] * t[1] + n[2] * t[2]).abs() < 1e-4);
        }
    }
}

#[test]
fn orientation_tracks_a_shear_before_the_bend() {
    // The transverse chord alone points the wrong way after the linear shear.
    // The two maps together still have determinant +1 at every point.
    let mut m = cap(0.25, 0.0001);
    m.positions.truncate(3);
    m.indices.truncate(1);
    m.uvs.truncate(3);
    m.uvs1.truncate(3);
    m.mat_slots.truncate(1);
    let warp = |[x, y, z]: [f64; 3]| {
        let u = x + 250. * y;
        [u, y - 0.012 * u * (1. - u), z]
    };
    reze_geom::bend_split::split_for_bend(&mut m, warp, 0., None).unwrap();
    for v in &mut m.positions {
        *v = warp(v.map(f64::from)).map(|x| x as f32);
    }
    good_faces(&m);
}

#[test]
fn short_needles_are_checked_even_when_ordinary_tiny_faces_are_skipped() {
    let mut m = MeshData {
        positions: vec![
            [0., 0., 0.],
            [0.004, 0., 0.],
            [0.002, 1e-8, 0.],
            [1., 0., 0.],
        ],
        indices: vec![[0, 1, 2]],
        ..MeshData::default()
    };
    let warp = |[x, y, z]: [f64; 3]| [x, y - 0.012 * x * (0.004 - x), z];
    reze_geom::bend_split::split_for_bend(&mut m, warp, 0., None).unwrap();
    for v in &mut m.positions {
        *v = warp(v.map(f64::from)).map(|x| x as f32);
    }
    good_faces(&m);
}

#[test]
fn a_complete_solution_can_use_the_last_allowed_triangle() {
    let mut m = cap(0.5, 0.001);
    let shear = |[x, y, z]: [f64; 3]| [x, y - 0.012 * x * (1. - x), z];
    reze_geom::bend_split::split_for_bend(&mut m, shear, 0., Some(4)).unwrap();
    assert_eq!(m.indices.len(), 4);
    for v in &mut m.positions {
        *v = shear(v.map(f64::from)).map(|x| x as f32);
    }
    good_faces(&m);
}
