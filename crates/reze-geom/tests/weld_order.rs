use reze_geom::modify::is_watertight;
use reze_types::MeshData;

fn sheets(gap: f32, other_diagonal: bool) -> MeshData {
    let mut m = MeshData::default();
    for x in [0.0, gap] {
        m.positions
            .extend([[x, 0.0, 0.0], [x, 0.1, 0.0], [x, 0.1, 0.1], [x, 0.0, 0.1]]);
    }
    m.indices = vec![[0, 1, 2], [0, 2, 3]];
    m.indices.extend(if other_diagonal {
        [[4, 7, 5], [5, 7, 6]]
    } else {
        [[4, 6, 5], [4, 7, 6]]
    });
    m
}

fn three_closed_shells() -> MeshData {
    let mut m = MeshData::default();
    // Three disjoint closed tetrahedra in disjoint X intervals.
    // Index 3 splits a UV seam at the exact coordinates of index 1.
    m.positions = vec![
        [-4e-6, 0.0, 0.0],
        [4e-6, 0.0, 0.0],
        [12e-6, 0.0, 0.0],
        [4e-6, 0.0, 0.0],
        [-0.02, 0.0, 0.0],
        [-0.02, 0.0, 0.02],
        [-0.02, 0.02, 0.0],
        [4e-6, 0.02, 0.0],
        [4e-6, 0.0, 0.02],
        [6e-6, 0.02, 0.02],
        [0.02, 0.0, 0.0],
        [0.02, 0.02, 0.0],
        [0.02, 0.0, 0.02],
    ];
    for (a, b, c, d, e) in [(0, 4, 5, 6, 0), (1, 7, 8, 9, 3), (2, 10, 11, 12, 2)] {
        m.indices
            .extend([[e, c, b], [a, b, d], [b, c, d], [c, a, d]]);
    }
    m
}

#[test]
fn open_sheets_8um_apart_are_never_watertight() {
    for gap in [8e-6_f32, 12e-6_f32] {
        for other_diagonal in [false, true] {
            assert!(
                !is_watertight(&sheets(gap, other_diagonal)),
                "two open squares {gap} m apart (other_diagonal={other_diagonal}) must not be watertight"
            );
        }
    }
}

#[test]
fn watertightness_is_independent_of_vertex_storage_order() {
    let mut m = three_closed_shells();
    assert!(
        is_watertight(&m),
        "three disjoint closed tetrahedra must be watertight before reorder"
    );

    // Swap indices 2 and 3 with their positions; every triangle keeps identical 3D corners.
    m.positions.swap(2, 3);
    for tri in &mut m.indices {
        *tri = tri.map(|i| match i {
            2 => 3,
            3 => 2,
            _ => i,
        });
    }
    assert!(
        is_watertight(&m),
        "three disjoint closed tetrahedra must stay watertight after vertex reorder"
    );
}

#[test]
fn signed_zero_seam_is_watertight_and_nan_is_rejected() {
    let mut m = three_closed_shells();
    // Flip +0.0 to -0.0 on the seam copy (index 3)
    m.positions[3][1] = -0.0;
    assert!(is_watertight(&m), "-0.0 and +0.0 seam copies must match");

    m.positions[0][0] = f32::NAN;
    assert!(!is_watertight(&m), "mesh with NaN vertex must not be watertight");
}
