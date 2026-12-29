use reze_geom::detail::{levels, optimize};
use reze_types::MeshData;

// One triangle into the third slice. Keep the grid's vertex valence bounded
// even if a regression lets it reach the optimizer.
fn large_panel() -> MeshData {
    let mut m = MeshData::default();
    for y in 0..=512 {
        for x in 0..=512 {
            m.positions.push([x as f32, y as f32, 0.0]);
            if x < 512 && y < 512 {
                let a = y * 513 + x;
                m.indices.push([a, a + 1, a + 513]);
                m.indices.push([a + 1, a + 514, a + 513]);
            }
        }
    }
    let tip = m.positions.len() as u32;
    m.positions.push([0.0, 513.0, 0.0]);
    m.indices.push([tip - 513, tip - 512, tip]);
    m.normals = vec![[0.0, 0.0, 1.0]; m.positions.len()];
    m.uvs = vec![[0.0; 2]; m.positions.len()];
    m
}

fn check_rejection(m: &MeshData) {
    let expected = m.validate().unwrap_err().to_string();
    assert_eq!(
        optimize(m).err().map(|e| e.to_string()),
        Some(expected.clone())
    );
    assert_eq!(levels(m, 1).err().map(|e| e.to_string()), Some(expected));
}

#[test]
fn bad_corner_in_last_slice_reports_original_triangle() {
    let mut m = large_panel();
    m.indices.last_mut().unwrap()[2] = m.positions.len() as u32;
    check_rejection(&m);
}

#[test]
fn partial_vertex_channels_are_not_discarded_by_slicing() {
    let mut m = large_panel();
    m.colors.push([1.0; 4]);
    check_rejection(&m);
    m.colors.clear();
    m.uvs1.push([0.0; 2]);
    check_rejection(&m);
}

#[test]
fn missing_final_face_slot_is_not_replaced_with_zero() {
    let mut m = large_panel();
    m.mat_slots = vec![7; m.indices.len() - 1];
    check_rejection(&m);
}

#[test]
fn unused_invalid_vertex_is_checked_before_compaction() {
    let mut m = large_panel();
    m.positions.push([f32::NAN; 3]);
    m.normals.push([0.0, 0.0, 1.0]);
    m.uvs.push([0.0; 2]);
    check_rejection(&m);
}
