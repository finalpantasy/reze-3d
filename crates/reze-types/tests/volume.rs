use reze_types::MeshData;

// All coordinates are exactly representable as f32, even at 8192 metres.
// The xy determinant is 256² - 255 × 257 = 1 in units of STEP².
const STEP: f32 = 1. / 1024.;

fn wedge(offset: [f32; 3]) -> MeshData {
    let positions = [
        [0., 0., 0.],
        [256., 255., 0.],
        [257., 256., 0.],
        [0., 0., 1.],
    ]
    .map(|v| std::array::from_fn(|i| offset[i] + STEP * v[i]));
    MeshData {
        positions: positions.to_vec(),
        normals: vec![[0., 0., 1.]; 4],
        uvs: vec![[0.; 2]; 4],
        indices: vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]],
        closed: true,
        ..Default::default()
    }
}

#[test]
fn a_translation_cannot_reverse_the_winding_of_a_closed_mesh() {
    let volume = f64::from(STEP).powi(3) / 6.;
    for offset in [[0.; 3], [8192., 8192., 8192. + STEP], [8192.; 3]] {
        let mut mesh = wedge(offset);
        assert_eq!(mesh.signed_volume(), volume, "at {offset:?}");
        mesh.validate().unwrap();
        for face in &mut mesh.indices {
            face.swap(1, 2);
        }
        assert_eq!(mesh.signed_volume(), -volume);
        assert!(mesh
            .validate()
            .unwrap_err()
            .message
            .contains("signed volume"));
    }
}

#[test]
fn distant_shells_keep_their_combined_volume_in_any_face_order() {
    let mut mesh = wedge([8192.; 3]);
    let other = wedge([-8192.; 3]);
    mesh.positions.extend(other.positions);
    mesh.normals.extend(other.normals);
    mesh.uvs.extend(other.uvs);
    mesh.indices
        .extend(other.indices.into_iter().map(|t| t.map(|v| v + 4)));
    for i in 0..mesh.indices.len() {
        mesh.indices.rotate_left(1);
        mesh.indices.swap(0, i);
        assert_eq!(mesh.signed_volume(), f64::from(STEP).powi(3) / 3.);
        mesh.validate().unwrap();
    }
}

#[test]
fn the_volume_query_does_not_require_a_precomputed_closed_flag() {
    let mut mesh = wedge([8192.; 3]);
    mesh.closed = false;
    assert_eq!(mesh.signed_volume(), f64::from(STEP).powi(3) / 6.);
}

#[test]
fn open_surfaces_still_use_the_world_origin() {
    let mut mesh = MeshData::default();
    assert_eq!(mesh.signed_volume(), 0.);
    mesh.positions = vec![[1e20; 3], [1., 0., 0.], [0., 1., 0.]];
    mesh.indices = vec![[0, 1, 2]];
    assert_eq!(mesh.signed_volume(), f64::from(1e20_f32) / 6.);
}

#[test]
fn a_large_vertex_does_not_hide_the_opposite_short_edge() {
    let mut mesh = wedge([0.; 3]);
    mesh.positions[1..].copy_from_slice(&[[1e20; 3], [1., 0., 0.], [0., 1., 0.]]);
    assert_eq!(mesh.signed_volume(), f64::from(1e20_f32) / 6.);
    mesh.validate().unwrap();
}

#[test]
fn translated_shear_keeps_its_unit_determinant() {
    // These three edge vectors have determinant one even with a long shear.
    let mut mesh = wedge([8192.; 3]);
    for (p, delta) in
        mesh.positions[1..]
            .iter_mut()
            .zip([[65536., 1., 0.], [0., 65536., 1.], [1., 0., 0.]])
    {
        *p = delta.map(|v| 8192. + STEP * v);
    }
    assert_eq!(mesh.signed_volume(), f64::from(STEP).powi(3) / 6.);
}

#[test]
fn cancellation_within_one_face_cannot_invert_a_sheared_tetrahedron() {
    // The three vectors are integer shears with determinant one. Only the
    // face opposite the origin contributes to the signed volume.
    let mut mesh = wedge([0.; 3]);
    let k = 1_048_655.;
    mesh.positions[1..].copy_from_slice(&[
        [1., k + 1., k + 1.],
        [k, 1., k + 1.],
        [k + 2., k + 2., 2. * k + 3.],
    ]);
    assert_eq!(mesh.signed_volume(), 1. / 6.);
    mesh.validate().unwrap();
}
