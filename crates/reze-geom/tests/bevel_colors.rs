use reze_geom::{
    bevel::{bevel_mesh, MAX_STEPS},
    eval_geom_op,
    primitives::make_box,
};
use reze_ops::GeomOp;
use reze_types::MeshData;

fn cube(n: u32) -> MeshData {
    make_box(2.0, 2.0, 2.0, [n; 3]).unwrap()
}

fn bevel(m: &MeshData, steps: u32) -> MeshData {
    let out = bevel_mesh(m, 0.125, steps, 30.0, &mut Vec::new()).unwrap();
    out.validate().unwrap();
    assert!(out.indices.len() > m.indices.len());
    out
}

#[test]
fn uniform_paint_does_not_split_or_change_the_shape() {
    let mut m = cube(1);
    let plain = m.clone();
    let color = [0.11, 0.72, 0.39, 0.21];
    m.colors = vec![color; m.positions.len()];
    for steps in [1, 5, MAX_STEPS] {
        let mut out = bevel(&m, steps);
        assert_eq!(out.colors.len(), out.positions.len());
        assert!(out.colors.iter().all(|&c| c == color));
        out.colors.clear();
        assert_eq!(out, bevel(&plain, steps));
    }
}

#[test]
fn edge_and_cap_blend_each_channel_from_the_incident_faces() {
    let mut m = cube(1);
    m.colors = m
        .normals
        .iter()
        .zip(&m.positions)
        .map(|(n, p)| {
            let [x, y, z] = n.map(f32::abs);
            let alpha = (x + 2.0 * y + 3.0 * z) / 8.0 + if p[1] > 0.0 { 0.5 } else { 0.0 };
            [x, y, z, alpha]
        })
        .collect();
    for steps in [2, 4, 6] {
        let out = bevel(&m, steps);
        let check = |point: [f32; 3], want: [f32; 4]| {
            let mut found = false;
            for (i, p) in out.positions.iter().enumerate() {
                if (0..3).all(|k| (p[k] - point[k]).abs() < 1e-5) {
                    found = true;
                    let got = out.colors.get(i).expect("missing bevel paint");
                    assert!(
                        (0..4).all(|k| (got[k] - want[k]).abs() < 1e-6),
                        "{steps} steps at {p:?}: {got:?} != {want:?}"
                    );
                }
            }
            assert!(found, "no sample at {point:?}");
        };
        let edge = 0.875 + 0.125 / 2.0_f32.sqrt();
        let corner = 0.875 + 0.125 / 3.0_f32.sqrt();
        for (sign, a) in [(-1.0, 0.25), (1.0, 0.75)] {
            check([edge, sign * 0.875, edge], [0.5, 0.0, 0.5, a]);
            check(
                [corner, sign * corner, corner],
                [1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0, a],
            );
        }
    }
}

// Split every triangle so coincident points can have different alpha on each side.
fn split_cube(n: u32) -> MeshData {
    let src = cube(n);
    let mut m = MeshData {
        closed: true,
        ..Default::default()
    };
    for tri in &src.indices {
        m.indices.push(tri.map(|i| {
            let k = i as usize;
            m.positions.push(src.positions[k]);
            m.normals.push(src.normals[k]);
            m.uvs.push(src.uvs[k]);
            m.positions.len() as u32 - 1
        }));
        m.mat_slots.push(0);
    }
    m
}

#[test]
fn original_corner_paint_survives_welding_and_a_dropped_triangle() {
    let mut m = split_cube(1);
    m.colors = (0..m.positions.len())
        .map(|i| [0.2, 0.3, 0.4, i as f32 / 40.0])
        .collect();
    m.indices.insert(0, [0, 0, 1]);
    m.mat_slots.insert(0, 0);
    for steps in [1, 3] {
        let out = bevel(&m, steps);
        assert_eq!(out.colors.len(), out.positions.len());
        for (t, tri) in m.indices.iter().skip(1).enumerate() {
            assert_eq!(
                out.indices[t].map(|i| out.colors[i as usize]),
                tri.map(|i| m.colors[i as usize])
            );
        }
    }
}

#[test]
fn a_cap_keeps_both_strip_colors_until_they_meet() {
    let mut m = split_cube(1);
    // The two +Z triangles disagree at the top right. Only one is opaque.
    m.colors = vec![[0.25, 0.0, 0.75, 0.0]; m.positions.len()];
    for &i in &m.indices[0] {
        m.colors[i as usize][3] = 1.0;
    }
    let check = |out: &MeshData, point: [f32; 3], want: &[f32]| {
        let mut alpha = Vec::new();
        for tri in &out.indices {
            // Only the +++ corner cap, excluding incident strips and original faces.
            if tri
                .iter()
                .all(|&i| out.positions[i as usize].iter().all(|&x| x >= 0.875))
            {
                for &i in tri {
                    let p = out.positions[i as usize];
                    if (0..3).all(|k| (p[k] - point[k]).abs() < 1e-5) {
                        alpha.push(out.colors[i as usize][3]);
                    }
                }
            }
        }
        alpha.sort_by(f32::total_cmp);
        alpha.dedup();
        assert_eq!(alpha.len(), want.len(), "{point:?} {alpha:?}");
        for (a, b) in alpha.iter().zip(want) {
            assert!((a - b).abs() < 1e-6, "{point:?} {alpha:?} != {want:?}");
        }
    };
    let rim = [0.875, 0.875, 1.0];
    check(&bevel(&m, 1), rim, &[0.5]);
    let out = bevel(&m, 4);
    check(&out, rim, &[0.0, 1.0]);
    // The center gets one opaque endpoint out of six. Halfway from the rim, each
    // side of the seam must still have its own value halfway to that same mean.
    let top = 1.0 / 3.0_f32.sqrt();
    let scale = 0.125 / (2.0 + 2.0 * top).sqrt();
    let inner = [top, top, 1.0 + top].map(|v| 0.875 + v * scale);
    check(&out, inner, &[1.0 / 12.0, 7.0 / 12.0]);
    check(&out, [0.875 + 0.125 * top; 3], &[1.0 / 6.0]);
}

#[test]
fn a_shared_bevel_row_keeps_both_sides_of_an_alpha_seam() {
    let mut m = split_cube(2);
    for tri in &m.indices {
        let upper = tri.iter().any(|&i| m.positions[i as usize][1] > 0.0);
        m.colors
            .extend([[0.5, 0.6, 0.7, if upper { 1.0 } else { 0.0 }]; 3]);
    }
    let run = |workers| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .build()
            .unwrap()
            .install(|| {
                eval_geom_op(
                    &GeomOp::Bevel {
                        inner: Box::new(GeomOp::RawMesh { mesh: m.clone() }),
                        width: 0.125.into(),
                        segments: 4,
                        angle_threshold_deg: 30.0,
                    },
                    true,
                )
                .unwrap()
            })
    };
    let (out, notes) = run(1);
    assert_eq!(run(3), (out.clone(), notes));
    assert_eq!(out.colors.len(), out.positions.len());
    let mut sides = [false; 2];
    for tri in &out.indices {
        let p = tri.map(|i| out.positions[i as usize]);
        if p.iter().any(|&[x, y, z]| x > 0.9 && z > 0.9 && y == 0.0) {
            let upper = p.iter().any(|p| p[1] > 0.0);
            sides[upper as usize] = true;
            for &i in tri {
                assert_eq!(out.colors[i as usize][3], if upper { 1.0 } else { 0.0 });
            }
        }
    }
    assert_eq!(sides, [true; 2]);
}

#[test]
fn no_op_keeps_paint_and_uv1_is_still_refused() {
    let mut m = cube(1);
    m.colors = vec![[0.25; 4]; m.positions.len()];
    assert_eq!(bevel_mesh(&m, 0.125, 2, 180.0, &mut Vec::new()).unwrap(), m);
    m.uvs1 = m.uvs.clone();
    let err = bevel_mesh(&m, 0.125, 2, 30.0, &mut Vec::new()).unwrap_err();
    assert!(err.to_string().contains("TEXCOORD_1"));
}

#[test]
fn malformed_paint_is_rejected_before_beveling() {
    let mut m = cube(1);
    let check = |m: &MeshData| {
        let err = bevel_mesh(m, 0.125, 2, 30.0, &mut Vec::new())
            .err()
            .expect("invalid paint accepted");
        assert!(err.to_string().contains("color"));
    };
    m.colors = vec![[0.25; 4]; m.positions.len() - 1];
    check(&m);
    m.colors.push([0.0; 4]);
    for bad in [f32::NAN, f32::INFINITY, -0.1, 1.1] {
        m.colors[3][3] = bad;
        check(&m);
    }
}
