use reze_geom::{eval_geom_op, normals_uv::apply_project_uv};
use reze_ops::{GeomOp, UvMode};
use reze_types::MeshData;

const MODES: [UvMode; 8] = [
    UvMode::Planar,
    UvMode::Box,
    UvMode::BoxUpright,
    UvMode::Cylindrical,
    UvMode::Spherical,
    UvMode::RadialX,
    UvMode::RadialY,
    UvMode::RadialZ,
];

fn panel() -> MeshData {
    MeshData {
        positions: vec![[0., 0., 0.], [0., 0., 1.], [1., 0., 0.]],
        indices: vec![[0, 1, 2]],
        normals: vec![[0., 1., 0.]; 3],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
        uvs1: vec![[0.1, 0.1], [0.8, 0.1], [0.1, 0.8]],
        tangents: vec![[0., 0., 1., -1.]; 3],
        mat_slots: vec![4],
        ..Default::default()
    }
}

#[test]
fn planar_replaces_u_along_z_with_u_along_x() {
    let src = panel();
    src.validate().unwrap();
    let op = GeomOp::ProjectUv {
        inner: Box::new(GeomOp::RawMesh { mesh: src.clone() }),
        mode: UvMode::Planar,
        scale: 1.,
    };
    let (out, _) = eval_geom_op(&op, false).unwrap();
    assert_eq!(out.uvs, [[0., 0.], [0., 1.], [1., 0.]]);
    assert!(out.tangents.is_empty());
    assert_eq!(out.uvs1, src.uvs1);
    assert_eq!(out.normals, src.normals);
    assert_eq!(out.mat_slots, src.mat_slots);
}

#[test]
fn projected_mesh_is_independent_of_previous_tangent_basis() {
    for mode in MODES {
        for s in [-2., 0.75] {
            let mut mesh = panel();
            let mut fresh = mesh.clone();
            fresh.tangents.clear();
            apply_project_uv(&mut mesh, mode, s).unwrap();
            apply_project_uv(&mut fresh, mode, s).unwrap();
            mesh.validate().unwrap();
            assert!(mesh.tangents.is_empty(), "{mode:?}");
            assert_eq!(mesh, fresh, "{mode:?}");
        }
    }
}

#[test]
fn box_seams_duplicate_the_other_channels_only() {
    let mut src = panel();
    src.positions.push([0., 1., 0.]);
    src.normals.push([0., 0., 1.]);
    src.tangents.push([1., 0., 0., 1.]);
    src.indices.push([0, 2, 3]);
    src.mat_slots.push(3);
    src.uvs.push([0., 1.]);
    src.uvs1.push([0.3, 0.4]);
    src.colors = (0..4).map(|i| [1., 0., 0., i as f32 / 3.]).collect();
    src.joints = (0..4).map(|i| [i, 0, 0, 0]).collect();
    src.weights = vec![[1., 0., 0., 0.]; 4];
    src.validate().unwrap();
    for mode in [UvMode::Box, UvMode::BoxUpright] {
        let mut out = src.clone();
        apply_project_uv(&mut out, mode, 1.).unwrap();
        out.validate().unwrap();
        assert_eq!(out.positions.len(), 6);
        assert!(out.tangents.is_empty());
        assert_eq!(out.mat_slots, src.mat_slots);
        for (&i, &j) in src
            .indices
            .iter()
            .flatten()
            .zip(out.indices.iter().flatten())
        {
            let (i, j) = (i as usize, j as usize);
            assert_eq!(out.positions[j], src.positions[i]);
            assert_eq!(out.normals[j], src.normals[i]);
            assert_eq!(out.uvs1[j], src.uvs1[i]);
            assert_eq!(out.colors[j], src.colors[i]);
            assert_eq!(out.joints[j], src.joints[i]);
            assert_eq!(out.weights[j], src.weights[i]);
        }
    }
}

#[test]
fn rejected_projection_leaves_authored_frames_and_uvs_intact() {
    for mode in MODES {
        for s in [0., -1e-10, f64::NAN, f64::INFINITY] {
            let mut mesh = panel();
            assert!(apply_project_uv(&mut mesh, mode, s).is_err());
            assert_eq!(mesh, panel());
        }
        let mut mesh = panel();
        mesh.uvs1.pop();
        let before = mesh.clone();
        assert!(apply_project_uv(&mut mesh, mode, 1.).is_err());
        assert_eq!(mesh, before);
    }
}

#[test]
fn unwrap_then_reproject_invalidates_the_generated_frame() {
    let mut src = panel();
    src.uvs1.clear();
    src.tangents.clear();
    let unwrap = GeomOp::UnwrapUv {
        inner: Box::new(GeomOp::RawMesh { mesh: src }),
        angle_threshold_deg: 45.,
        tex_size: 256,
        padding_px: 2,hidden:false,marked:false,
    };
    let (first, _) = eval_geom_op(&unwrap, false).unwrap();
    assert_eq!(first.tangents.len(), 3);
    let op = GeomOp::ProjectUv {
        inner: Box::new(unwrap),
        mode: UvMode::BoxUpright,
        scale: -1.,
    };
    let (out, _) = eval_geom_op(&op, false).unwrap();
    assert_eq!(out.positions, first.positions);
    assert!(out.tangents.is_empty());
}

#[test]
fn whole_tiles_keep_authored_frames_uv1_and_assignments() {
    let src = panel();
    let with = reze_ops::Modifier::TileUv { count: [6, 3], offset: [0.375, -0.25] };
    let op = GeomOp::Modify {
        inner: Box::new(GeomOp::RawMesh { mesh: src.clone() }),
        with: with.clone(),
    };
    let (out, _) = eval_geom_op(&op, false).unwrap();
    let direct = reze_geom::modify::apply(&src, None, &with, &mut vec![]).unwrap();
    let mut expected = src;
    expected.uvs = vec![[0.375, -0.25], [6.375, -0.25], [0.375, 2.75]];
    assert_eq!(out, expected);
    assert_eq!(direct, expected);
}

#[test]
fn missing_uvs_and_invalid_tile_parameters_do_not_overwrite_the_source() {
    let good = panel();
    let mut missing = good.clone();
    missing.uvs.clear();
    let mut overflow = good.clone();
    overflow.uvs[2][0] = f32::MAX;
    for (base, count, offset) in [
        (&good, [0, 1], [0.; 2]),
        (&good, [u32::MAX, 1], [0.; 2]),
        (&good, [2, 1], [0., f64::INFINITY]),
        (&missing, [2, 1], [0.; 2]),
        (&overflow, [2, 1], [0.; 2]),
    ] {
        let with = reze_ops::Modifier::TileUv { count, offset };
        let err = reze_geom::modify::apply(base, None, &with, &mut vec![]).unwrap_err();
        assert!(err.message.contains("tile_uv"));
    }
    assert_eq!(good, panel());
}
