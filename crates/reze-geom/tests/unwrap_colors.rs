use reze_geom::{eval_geom_op, uv_adapter::apply_unwrap_uv};
use reze_ops::GeomOp;
use reze_types::MeshData;

fn fold() -> MeshData {
    MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
        indices: vec![[0, 1, 2], [1, 0, 3]],
        normals: vec![[0., 0., 1.]; 4],
        uvs: vec![[0., 0.]; 4],
        mat_slots: vec![3, 7],
        colors: vec![
            [-0., 0., 1., 0.],
            [0., 1., 0., 0.25],
            [1., 0., 0., 0.5],
            [1., 1., 1., 1.],
        ],
        ..MeshData::default()
    }
}

fn check_corners(src: &MeshData, out: &MeshData) {
    out.validate().unwrap();
    assert_eq!(out.colors.len(), out.positions.len());
    assert_eq!(out.indices.len(), src.indices.len());
    assert_eq!(out.mat_slots, src.mat_slots);
    for (before, after) in src.indices.iter().zip(&out.indices) {
        for (&i, &j) in before.iter().zip(after) {
            let (i, j) = (i as usize, j as usize);
            assert_eq!(src.positions[i], out.positions[j]);
            assert_eq!(
                src.colors[i].map(f32::to_bits),
                out.colors[j].map(f32::to_bits)
            );
        }
    }
}

#[test]
fn painted_raw_mesh_keeps_both_copies_of_a_chart_seam() {
    let src = fold();
    let op = GeomOp::UnwrapUv {
        inner: Box::new(GeomOp::RawMesh { mesh: src.clone() }),
        angle_threshold_deg: 45.,
        tex_size: 512,
        padding_px: 4,
        hidden: false,
        marked: false,
    };
    let (out, _) = eval_geom_op(&op, false).unwrap();
    assert_eq!(out.positions.len(), 6);
    assert!(out.joints.is_empty() && out.weights.is_empty());
    check_corners(&src, &out);
}

#[test]
fn coincident_vertices_keep_distinct_paint_even_without_skinning() {
    let mut src = fold();
    src.positions[3] = src.positions[2];
    src.indices[1] = [0, 1, 3];
    let out = apply_unwrap_uv(&src, 45., 512, 4).unwrap();
    check_corners(&src, &out);
}

#[test]
fn paint_matches_skin_ids_and_does_not_change_uvs_or_tangents() {
    let mut src = fold();
    src.joints = (0..4).map(|i| [i, 0, 0, 0]).collect();
    src.weights = vec![[1., 0., 0., 0.]; 4];
    let mut out = apply_unwrap_uv(&src, 45., 512, 4).unwrap();
    check_corners(&src, &out);
    for (color, ids) in out.colors.iter().zip(&out.joints) {
        assert_eq!(*color, src.colors[ids[0] as usize]);
    }
    src.colors.clear();
    out.colors.clear();
    let plain = apply_unwrap_uv(&src, 45., 512, 4).unwrap();
    assert!(plain.colors.is_empty());
    assert_eq!(plain, out);
}

#[test]
fn unused_vertices_follow_the_position_channel() {
    let mut src = fold();
    src.indices.truncate(1);
    src.mat_slots.truncate(1);
    let out = apply_unwrap_uv(&src, 45., 512, 4).unwrap();
    assert_eq!(out.positions.len(), 3);
    check_corners(&src, &out);
    src.indices.clear();
    src.mat_slots.clear();
    let points = apply_unwrap_uv(&src, 45., 512, 4).unwrap();
    points.validate().unwrap();
    assert_eq!(points.positions, src.positions);
    assert_eq!(points.colors, src.colors);
}

#[test]
fn reject_invalid_paint_before_remapping() {
    let mut src = fold();
    for v in [f32::NAN, f32::INFINITY, -0.01, 1.01] {
        src.colors[2][3] = v;
        let err = apply_unwrap_uv(&src, 45., 512, 4).unwrap_err();
        assert!(err.message.contains("color") && err.message.contains("vertex 2"));
    }
    for n in [3, 5] {
        src.colors = vec![[0.; 4]; n];
        let err = apply_unwrap_uv(&src, 45., 512, 4).unwrap_err();
        assert!(err.message.contains("colors len"));
    }
}

#[test]
fn preserve_uv1_refusal_and_index_checks_on_painted_meshes() {
    let mut src = fold();
    src.uvs1 = src.uvs.clone();
    let err = apply_unwrap_uv(&src, 45., 512, 4).unwrap_err();
    assert!(err.message.contains("TEXCOORD_1"));
    src.uvs1.clear();
    src.indices[1][1] = 4;
    assert!(apply_unwrap_uv(&src, 45., 512, 4).is_err());
}
