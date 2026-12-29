//! Issue 7. Every corner may survive while a changed diagonal moves the texture.
use reze_geom::edit;
use reze_ops::edit::{Act, EditStep, Pick};
use reze_types::{ExportMeshEntry, ExportSceneView, MeshData, MeshId, NodeDef, PartId};

fn sheet() -> MeshData {
    MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]],
        indices: vec![[0, 1, 3], [1, 2, 3]],
        normals: vec![[0., 0., 1.]; 4],
        uvs: vec![[0., 0.], [1., 0.], [1., 0.6], [0., 1.]],
        mat_slots: vec![0; 2],
        ..Default::default()
    }
}

fn apply(m: &MeshData, actions: &[Act]) -> MeshData {
    let steps: Vec<_> = actions.iter().cloned().map(|act| EditStep { act, line: 1, file: None }).collect();
    let out = edit::apply(&[(m.clone(), None)], &steps, None).unwrap();
    out.validate().unwrap();
    out
}

// Check every triangle containing the probe. Both sides of a shared edge must agree.
fn check<const N: usize>(m: &MeshData, stream: &[[f32; N]], p: [f32; 2], expected: [f32; N]) {
    let area = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])
    };
    let mut hits = 0;
    for tri in &m.indices {
        let ids = tri.map(|i| i as usize);
        let [a, b, c] = ids.map(|i| [m.positions[i][0], m.positions[i][1]]);
        let total = area(a, b, c);
        assert!(total > 0.);
        let w = [area(p, b, c), area(a, p, c), area(a, b, p)].map(|s| s / total);
        if w.iter().any(|v| *v < -1e-6) {
            continue;
        }
        hits += 1;
        for k in 0..N {
            let got: f32 = (0..3).map(|j| w[j] * stream[ids[j]][k]).sum();
            assert!((got - expected[k]).abs() < 2e-6, "at {p:?} channel {k}: got {got}, expected {}", expected[k]);
        }
    }
    assert!(hits > 0, "no surface at {p:?}");
}

fn round_trip(m: &MeshData) -> MeshData {
    let node = NodeDef {
        id: "sheet".into(), handle: PartId(1), parent: None, mesh_id: Some("mesh".into()),
        translation: [0.; 3], pivot: [0.; 3], scale: [1.; 3], rotation: [0., 0., 0., 1.],
        material_override: None, skin_id: None,
    };
    let scene = ExportSceneView {
        meshes: vec![ExportMeshEntry { id: "mesh", handle: MeshId(1), material_id: None, data: m }],
        nodes: vec![&node],
        ..Default::default()
    };
    let bytes = reze_export::export_glb_bytes(&scene, true).unwrap();
    let path = std::env::temp_dir().join(format!("reze-edit-uv0-{}.glb", std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    let loaded = reze_io::load(&path, Default::default());
    std::fs::remove_file(&path).unwrap();
    let model = loaded.unwrap();
    let p = &model.meshes[0].prims[0];
    assert_eq!(p.indices.len(), 6);
    MeshData {
        positions: p.positions.clone(), uvs: p.uvs.clone(), uvs1: p.uvs1.clone(), colors: p.colors.clone(),
        indices: p.indices.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect(),
        ..Default::default()
    }
}

#[test]
fn local_edits_and_glb_preserve_uv_interpolation() {
    let actions = [
        Act::Faces(Pick::All),
        Act::Mark { name: "sheet".into(), bit: 0 },
        Act::Move { by: [0., 0., 2.], soft: 0. },
    ];
    for reverse in [false, true] {
        for extra in [false, true] {
            let mut m = sheet();
            if reverse {
                m.indices.reverse();
            }
            if extra {
                m.uvs1 = vec![[1., 0.], [0., 0.], [0., 0.5], [1., 1.]];
                m.colors = m.positions.iter().map(|&[x, y, _]| [x, y, 0., 1.]).collect();
            }
            for n in 1..=actions.len() {
                let out = apply(&m, &actions[..n]);
                assert_eq!(out.mat_slots, [if n >= 2 { 64 } else { 0 }; 2]);
                let loaded = round_trip(&out);
                for mesh in [&out, &loaded] {
                    assert!(mesh.positions.iter().all(|p| p[2] == if n == 3 { 2. } else { 0. }));
                    assert_eq!(mesh.uvs1.is_empty(), !extra);
                    assert_eq!(mesh.colors.is_empty(), !extra);
                    for p @ [x, y] in [[0.5f32, 0.5], [0.2, 0.35], [0.7, 0.85]] {
                        let c = (x + y - 1.).max(0.);
                        check(mesh, &mesh.uvs, p, [x, y - 0.4 * c]);
                        if extra {
                            check(mesh, &mesh.uvs1, p, [1. - x, y - 0.5 * c]);
                            check(mesh, &mesh.colors, p, [x, y, 0., 1.]);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn only_non_affine_uv0_needs_the_long_diagonal_of_a_skew_quad() {
    for affine in [false, true] {
        let mut m = sheet();
        m.positions[2][0] = 0.5;
        m.uvs[2] = [0.5, if affine { 1. } else { 0.6 }];
        let out = apply(&m, &[Act::Faces(Pick::Sided(4)), Act::Paint(3)]);
        assert_eq!(out.mat_slots, [3; 2]);
        let shared: Vec<_> = out.indices[0].iter().filter(|i| out.indices[1].contains(i))
            .map(|&i| out.positions[i as usize]).collect();
        assert_eq!(shared.len(), 2);
        let expected = if affine { [0, 2] } else { [1, 3] };
        for i in expected {
            assert!(shared.contains(&m.positions[i]), "{shared:?}");
        }
        let probe = [1. / 3., 2. / 3.];
        check(&out, &out.uvs, probe, probe);
    }
}

#[test]
fn recovered_grid_quads_remain_selectable_and_keep_their_uv_diagonals() {
    let mut m = MeshData::default();
    for y in 0..3 {
        for x in 0..3 {
            let i = 3 * y + x;
            m.positions.push([x as f32 - y as f32 / 16., y as f32, 0.]);
            m.normals.push([0., 0., 1.]);
            m.uvs.push([x as f32, y as f32]);
            if x < 2 && y < 2 {
                m.indices.extend([[i, i + 1, i + 3], [i + 1, i + 4, i + 3]]);
                m.mat_slots.extend([0; 2]);
            }
        }
    }
    m.uvs[4][1] = 0.6;
    let out = apply(&m, &[Act::Faces(Pick::Sided(4)), Act::Paint(3)]);
    assert_eq!(out.mat_slots, [3; 8]);
    check(&out, &out.uvs, [0.5 - 0.5 / 16., 0.5], [0.5, 0.5]);
}

#[test]
fn collinear_corner_with_a_distinct_uv_sample_survives() {
    let mut m = sheet();
    m.uvs[2][1] = 1.;
    m.positions.push([0.5, 0., 0.]);
    m.normals.push([0., 0., 1.]);
    m.uvs.push([0.5, 0.2]);
    m.indices = vec![[0, 4, 3], [4, 1, 2], [4, 2, 3]];
    m.mat_slots.push(0);
    for _ in 0..2 {
        let out = apply(&m, &[Act::Faces(Pick::Sided(5)), Act::Paint(3)]);
        assert_eq!(out.mat_slots, [3; 3]);
        check(&out, &out.uvs, [0.5, 0.], [0.5, 0.2]);
        check(&out, &out.uvs, [0.5, 0.5], [0.5, 0.6]);
        check(&out, &out.uvs, [0.15, 0.4], [0.15, 0.46]);
        check(&out, &out.uvs, [0.85, 0.4], [0.85, 0.46]);
        m.indices.reverse();
    }
}

/// Rounding at a far tile is not a second look: the point still lies on the straight side.
#[test]
fn a_straight_side_far_from_the_first_tile_is_still_one_side() {
    for k in 1..10 {
        let t = k as f64 / 10.0;
        let far = |x: f64| (37.1 + 7.3 * x) as f32;
        let mut m = sheet();
        for (uv, p) in m.uvs.iter_mut().zip(&m.positions) {
            *uv = [far(p[0] as f64), p[1]];
        }
        m.positions.push([t as f32, 0., 0.]);
        m.normals.push([0., 0., 1.]);
        m.uvs.push([far(t), 0.]);
        m.indices = vec![[0, 4, 3], [4, 1, 2], [4, 2, 3]];
        m.mat_slots.push(0);
        let out = apply(&m, &[Act::Faces(Pick::Sided(4)), Act::Paint(3)]);
        assert!(out.mat_slots.iter().all(|&s| s == 3), "{k}: {:?}", out.mat_slots);
    }
}
