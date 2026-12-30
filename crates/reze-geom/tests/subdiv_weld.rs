//! Recover split corners without collapsing a real edge on a second component.
use reze_geom::subdiv::eval_subdiv;
use reze_types::MeshData;

fn add_tetra(mesh: &mut MeshData, center: [f32; 3], edge: f32) {
    let offset = mesh.positions.len() as u32;
    for p in [[0.; 3], [edge, 0., 0.], [0., edge, 0.], [0., 0., edge]] {
        mesh.positions
            .push(std::array::from_fn(|i| p[i] + center[i]));
        mesh.normals.push([0., 0., 1.]);
        mesh.uvs.push([0., 0.]);
    }
    for t in [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]] {
        mesh.indices.push(t.map(|v| v + offset));
    }
    mesh.closed = true;
}

#[test]
fn tiny_solid_survives_beside_a_larger_one() {
    let mut m = MeshData::default();
    add_tetra(&mut m, [0.; 3], 2f32.powi(-19));
    add_tetra(&mut m, [2., 0., 0.], 1.);
    m.validate().unwrap();
    let out = eval_subdiv(&m, 1, &[], true).unwrap();
    out.validate().unwrap();
    assert!(out.closed);
    assert_eq!(out.indices.len(), 48);
    for region in [false, true] {
        assert_eq!(
            out.indices
                .iter()
                .filter(|t| t
                    .iter()
                    .all(|&v| (out.positions[v as usize][0] < 1.) == region))
                .count(),
            24
        );
    }
}

#[test]
fn a_loose_position_cannot_erase_the_only_solid() {
    let mut m = MeshData::default();
    add_tetra(&mut m, [0.; 3], 2f32.powi(-19));
    let expected = eval_subdiv(&m, 1, &[], true).unwrap();
    m.positions.push([1024., 1024., 1024.]);
    m.normals.push([1., 0., 0.]);
    m.uvs.push([0., 0.]);
    m.validate().unwrap();
    let out = eval_subdiv(&m, 1, &[], true).unwrap();
    assert_eq!(out, expected);
}

#[test]
fn high_aspect_ratio_panels_keep_their_width() {
    let width = 2f32.powi(-19);
    let m = MeshData {
        positions: vec![[0.; 3], [1., 0., 0.], [1., width, 0.], [0., width, 0.]],
        normals: vec![[0., 0., 1.]; 4],
        uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        ..Default::default()
    };
    let out = eval_subdiv(&m, 1, &[], true).unwrap();
    out.validate().unwrap();
    assert_eq!(out.indices.len(), 8);
    let (lo, hi) = out.bounds();
    assert_eq!(hi[1] - lo[1], width);
}

#[test]
fn large_finite_coordinates_do_not_share_a_saturated_cell() {
    let edge = 2f32.powi(32);
    let mut m = MeshData::default();
    add_tetra(&mut m, [2f32.powi(48); 3], edge);
    m.validate().unwrap();
    let out = eval_subdiv(&m, 1, &[], true).unwrap();
    out.validate().unwrap();
    assert_eq!(out.indices.len(), 24);
}

#[test]
fn seam_roundoff_keeps_welding_on_a_different_shell() {
    let mut m = MeshData::default();
    add_tetra(&mut m, [2., 0., 0.], 1.);
    m.positions.push([2., 0., 1e-7]);
    m.normals.push([1., 0., 0.]);
    m.uvs.push([0., 0.]);
    m.indices[0][0] = 4;
    assert_eq!(eval_subdiv(&m, 1, &[], true).unwrap().indices.len(), 24);
    add_tetra(&mut m, [0.; 3], 2f32.powi(-19));
    let out = eval_subdiv(&m, 1, &[], true).unwrap();
    assert_eq!(out.indices.len(), 48);
}

#[test]
fn seam_roundoff_still_welds_on_the_small_shell() {
    let edge = 2f32.powi(-19);
    let mut m = MeshData::default();
    add_tetra(&mut m, [0.; 3], edge);
    m.positions.push([0., 0., edge * 1e-7]);
    m.normals.push([1., 0., 0.]);
    m.uvs.push([0., 0.]);
    m.indices[0][0] = 4;
    add_tetra(&mut m, [2., 0., 0.], 1.);
    let out = eval_subdiv(&m, 1, &[], true).unwrap();
    assert_eq!(out.indices.len(), 48);
}

#[test]
fn nearby_corners_cannot_flatten_or_flip_another_face() {
    let e = 2f32.powi(-19);
    for dy in [0., -e] {
        let m = MeshData {
            positions: vec![
                [0.5, dy, 0.],
                [0., -1., 0.],
                [1., -1., 0.],
                [0., 0., 0.],
                [1., 0., 0.],
                [0.5, e, 0.],
            ],
            normals: vec![[0., 0., 1.]; 6],
            uvs: vec![[0., 0.]; 6],
            indices: vec![[0, 1, 2], [3, 4, 5]],
            ..Default::default()
        };
        let out = eval_subdiv(&m, 1, &[], true).unwrap();
        assert_eq!(out.indices.len(), 12);
        assert!(out.normals.iter().all(|n| n[2] > 0.999));
        assert!(out.positions.iter().any(|p| p[1] > 0.));
    }
}
