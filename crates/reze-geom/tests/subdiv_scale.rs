//! Uniform scaling should not change a subdivision cage or its shading.
use reze_geom::subdiv::eval_subdiv;
use reze_types::MeshData;

fn tetra(edge: f32) -> MeshData {
    MeshData {
        positions: vec![[0.; 3], [edge, 0., 0.], [0., edge, 0.], [0., 0., edge]],
        normals: vec![[0., 0., 1.]; 4],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.], [1., 1.]],
        indices: vec![[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]],
        closed: true,
        ..Default::default()
    }
}

#[test]
fn tiny_quad_keeps_its_diagonal_recovery_and_chart() {
    for edge in [1., 2f32.powi(-21), 2f32.powi(-31)] {
        let mesh = MeshData {
            positions: vec![[0.; 3], [edge, 0., 0.], [edge, edge, 0.], [0., edge, 0.]],
            normals: vec![[0., 0., 1.]; 4],
            uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        };
        let out = eval_subdiv(&mesh, 2, &[], true).unwrap();
        assert_eq!(out.indices.len(), 32);
        assert_eq!(out.positions.len(), 25);
        assert!(out.uvs.contains(&[0.75, 0.25]));
        assert!(out.normals.iter().all(|n| *n == [0., 0., 1.]));
    }
}

#[test]
fn small_smooth_faces_keep_their_area_weighted_normals() {
    let unit = eval_subdiv(&tetra(1.), 3, &[], true).unwrap();
    let small = eval_subdiv(&tetra(2f32.powi(-17)), 3, &[], true).unwrap();
    assert_eq!(unit.indices, small.indices);
    let max_error = unit
        .normals
        .iter()
        .flatten()
        .zip(small.normals.iter().flatten())
        .map(|(a, b)| (a - b).abs())
        .fold(0f32, f32::max);
    assert!(max_error < 1e-6, "normal component error {max_error}");
}

#[test]
fn small_closed_volumes_keep_positive_winding_in_both_directions() {
    let unit = eval_subdiv(&tetra(1.), 2, &[], true).unwrap();
    for edge in [2f32.powi(-20), 2f32.powi(-27)] {
        for reverse in [false, true] {
            let mut mesh = tetra(edge);
            if reverse {
                for tri in &mut mesh.indices {
                    tri.swap(1, 2);
                }
            }
            let out = eval_subdiv(&mesh, 2, &[], true).unwrap();
            out.validate().unwrap();
            assert!(out.closed);
            assert_eq!(out.indices.len(), unit.indices.len());
            let volume = out.signed_volume() / f64::from(edge).powi(3);
            assert!(
                (volume - unit.signed_volume()).abs() < 1e-9,
                "volume {volume}"
            );
        }
    }
}

#[test]
fn tiny_cages_project_uvs_onto_the_actual_face_plane() {
    let edge = 2f64.powi(-21);
    let points =
        [[0.; 3], [edge, 0., 0.], [edge, edge, 0.], [0., edge, 0.]].map(|p| p.map(Into::into));
    let out =
        reze_geom::subdiv::eval_subdiv_cage(&points, &[vec![0, 1, 2, 3]], 1, &[], false).unwrap();
    assert!(out.uvs.contains(&[edge as f32; 2]), "{:?}", out.uvs);
}

#[test]
fn collapsed_closed_sheet_is_still_refused() {
    let mut mesh = tetra(1.);
    mesh.positions[3] = [0.25, 0.25, 0.];
    assert!(eval_subdiv(&mesh, 2, &[], false).is_err());
}

#[test]
fn translating_a_small_solid_does_not_reverse_its_winding() {
    let mut mesh = tetra(1.);
    for point in &mut mesh.positions {
        for v in point {
            *v += 65_536.;
        }
    }
    mesh.validate().unwrap();
    let out = eval_subdiv(&mesh, 2, &[], true).unwrap();
    assert!(out.signed_volume() > 0.);
    out.validate().unwrap();
}
