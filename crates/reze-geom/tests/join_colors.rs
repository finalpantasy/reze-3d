use reze_geom::{eval_geom_op, ops::merge_meshes};
use reze_ops::GeomOp;
use reze_types::MeshData;

// Two triangles meet at the same position with different paint on either side.
fn panel(painted: bool) -> MeshData {
    let colors = if painted {
        vec![
            [-0., 0., 1., 0.],
            [1., 0., 0., 0.25],
            [0., 1., 0., 0.5],
            [0.25, 0.5, 0.75, 1.],
            [0.5, 1., 0., 0.75],
        ]
    } else {
        Vec::new()
    };
    MeshData {
        positions: vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [0., 0., 0.],
            [-1., 0., 0.],
        ],
        normals: vec![[0., 0., 1.]; 5],
        indices: vec![[0, 1, 2], [3, 2, 4]],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.], [1., 1.], [0.5, 0.5]],
        mat_slots: vec![2, 5],
        colors,
        ..Default::default()
    }
}

fn raw(mesh: MeshData) -> GeomOp {
    GeomOp::RawMesh { mesh }
}

fn pair(inner: GeomOp) -> GeomOp {
    GeomOp::Placed {
        inner: Box::new(inner),
        places: vec![
            [0., 1., 0., 0., 0., 0., 1., 1., 1.],
            [3., 1., 0., 0., 0., 0., -1., 1., 1.],
        ],
    }
}

fn build(op: GeomOp) -> MeshData {
    let (mesh, warnings) = eval_geom_op(&op, false).unwrap();
    assert!(warnings.is_empty());
    mesh.validate().unwrap();
    mesh
}

#[test]
fn one_part_merge_retains_paint() {
    let mesh = panel(true);
    let out = build(GeomOp::Merge {
        ops: vec![raw(mesh.clone())],
    });
    assert_eq!(out, mesh);
}

#[test]
fn mixed_paint_matches_the_serial_merge_in_any_order() {
    for mask in 1..8 {
        let mut parts = [
            panel(mask & 1 != 0),
            panel(mask & 2 != 0),
            panel(mask & 4 != 0),
        ];
        parts[1].colors.reverse();
        for m in &mut parts {
            m.uvs1 = m.uvs.clone();
        }
        let expected = merge_meshes(&parts).unwrap();
        let out = build(GeomOp::Merge {
            ops: parts.into_iter().map(raw).collect(),
        });
        assert_eq!(out, expected, "paint mask {mask}");
    }
}

#[test]
fn mirror_flips_winding_without_swapping_paint_at_the_seam() {
    let src = panel(true);
    let out = build(pair(raw(src.clone())));
    assert_eq!(out.indices, [[0, 1, 2], [3, 2, 4], [5, 7, 6], [8, 9, 7]]);
    assert_eq!(out.colors.len(), 10);
    for i in 0..10 {
        assert_eq!(
            out.colors[i].map(f32::to_bits),
            src.colors[i % 5].map(f32::to_bits)
        );
    }
}

#[test]
fn nested_copies_fill_only_missing_colors_with_opaque_white() {
    let inner = GeomOp::Merge {
        ops: vec![raw(panel(false)), raw(panel(true))],
    };
    let out = build(GeomOp::Merge {
        ops: vec![pair(raw(panel(false))), pair(inner), raw(panel(true))],
    });
    let mut expected = vec![[1.; 4]; 15];
    expected.extend(panel(true).colors);
    expected.extend([[1.; 4]; 5]);
    expected.extend(panel(true).colors.repeat(2));
    assert_eq!(out.colors, expected);
    assert_eq!(out.mat_slots, [2, 5].repeat(7));
}

#[test]
fn unpainted_assemblies_keep_the_optional_stream_absent() {
    for op in [
        GeomOp::Merge {
            ops: vec![raw(panel(false))],
        },
        pair(raw(panel(false))),
        GeomOp::Merge {
            ops: vec![raw(panel(false)), pair(raw(panel(false)))],
        },
    ] {
        assert_eq!(build(op).colors.capacity(), 0);
    }
}

#[test]
fn invalid_paint_and_mixed_uv1_are_still_rejected() {
    for n in [4, 6] {
        let mut m = panel(true);
        m.colors.resize(n, [1.; 4]);
        let e = eval_geom_op(&pair(raw(m)), false).unwrap_err();
        assert!(e.message.contains("colors len"));
    }
    for alpha in [f32::NAN, f32::INFINITY, -0.01, 1.01] {
        let mut m = panel(true);
        m.colors[1][3] = alpha;
        let e = eval_geom_op(&GeomOp::Merge { ops: vec![raw(m)] }, false).unwrap_err();
        assert!(e.message.contains("color") && e.message.contains("vertex 1"));
    }
    let mut m = panel(true);
    m.uvs1 = m.uvs.clone();
    let op = GeomOp::Merge {
        ops: vec![raw(m), pair(raw(panel(false)))],
    };
    assert!(eval_geom_op(&op, false)
        .unwrap_err()
        .message
        .contains("TEXCOORD_1"));
}
