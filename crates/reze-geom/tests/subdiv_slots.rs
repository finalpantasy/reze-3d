//! Material changes are face boundaries, even across a smooth planar surface.
use reze_geom::subdiv::eval_subdiv;
use reze_types::MeshData;

fn panel() -> MeshData {
    MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [1., 1., 0.]],
        normals: vec![[0., 0., 1.]; 4],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.], [1., 1.]],
        indices: vec![[0, 1, 2], [1, 3, 2]],
        mat_slots: vec![67, 135],
        ..Default::default()
    }
}

fn check_panels(base: &MeshData, pair: bool) {
    for preserve_uvs in [false, true] {
        for levels in [1, 2, 3] {
            let out = eval_subdiv(base, levels, &[], preserve_uvs).unwrap();
            out.validate().unwrap();
            let mut count = [0usize; 3];
            for (face, &slot) in out.indices.iter().zip(&out.mat_slots) {
                let corners = face.map(|i| out.positions[i as usize]);
                let x: f32 = corners.iter().map(|p| p[0]).sum();
                let y: f32 = corners.iter().map(|p| p[1]).sum();
                let region = if x > 6. { 2 } else { usize::from(x + y > 3.) };
                assert_eq!(slot, [67, 135, 8193][region], "at {corners:?}");
                count[region] += 1;
            }
            let n = 4usize.pow(levels - 1);
            assert_eq!(count, [6 * n, 6 * n, if pair { 8 * n } else { 0 }]);
        }
    }
}

#[test]
fn both_sides_of_a_material_boundary_keep_their_slots() {
    check_panels(&panel(), false);
}

#[test]
fn slots_follow_recovered_quads_and_surviving_triangles() {
    let mut m = panel();
    for mut point in m.positions.clone() {
        point[0] += 3.;
        m.positions.push(point);
    }
    m.normals.extend_from_within(..);
    m.uvs.extend_from_within(..);
    // Ignore the collapsed face. The two sides of the second panel
    // make a quad, so it precedes the remaining triangles in the cage.
    m.indices = vec![[0, 0, 1], [0, 1, 2], [4, 5, 6], [1, 3, 2], [5, 7, 6]];
    m.mat_slots = vec![7, 67, 8193, 135, 8193];
    check_panels(&m, true);
}

#[test]
fn one_material_still_allows_a_quad_and_the_full_slot_range() {
    let mut m = panel();
    for slots in [vec![], vec![0; 2], vec![u16::MAX; 2]] {
        let expected = slots.first().copied().unwrap_or_default();
        m.mat_slots = slots;
        let out = eval_subdiv(&m, 1, &[], true).unwrap();
        assert_eq!(out.indices.len(), 8);
        assert_eq!(out.mat_slots, [expected; 8]);
    }
}

#[test]
fn winding_correction_keeps_closed_face_assignments() {
    let m = MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
        normals: vec![[0., 0., 1.]; 4],
        indices: vec![[0, 1, 2], [0, 3, 1], [0, 2, 3], [1, 3, 2]],
        mat_slots: vec![73, 71, 0, 72],
        closed: true,
        ..Default::default()
    };
    let out = eval_subdiv(&m, 2, &[], false).unwrap();
    out.validate().unwrap();
    assert!(out.closed);
    assert_eq!(out.mat_slots.len(), 4 * 24);
    for (faces, slot) in out.mat_slots.chunks_exact(24).zip(m.mat_slots) {
        assert_eq!(faces, [slot; 24]);
    }
}

#[test]
fn invalid_material_slot_count_is_reported() {
    let mut m = panel();
    for slots in [vec![1], vec![0, 0, 0]] {
        m.mat_slots = slots;
        let error = eval_subdiv(&m, 1, &[], true).unwrap_err().to_string();
        assert!(error.contains("material slot"), "{error}");
    }
}
