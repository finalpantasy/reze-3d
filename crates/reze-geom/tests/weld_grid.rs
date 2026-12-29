//! Reusing the grouped edge check must preserve exact and approximate seam semantics.
use reze_geom::modify::is_watertight;
use reze_types::MeshData;

fn split_corner(points: [[f32; 3]; 3]) -> MeshData {
    let mut m = MeshData {
        positions: vec![[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
        indices: vec![[3, 1, 0], [4, 0, 2], [0, 1, 2], [1, 5, 2]],
        ..Default::default()
    };
    m.positions.extend(points);
    m
}

#[test]
fn a_chain_of_seam_copies_is_independent_of_reference_order() {
    for axis in 0..3 {
        for center in [0., -2e-6, 2e-6, 0.001] {
            for (gap, closed) in [(0.75e-6, true), (1.1e-6, false)] {
                let mut m = split_corner([-gap, 0., gap].map(|d| {
                    let mut p = [0.; 3];
                    p[axis] = center + d;
                    p
                }));
                // The outer two copies can meet only through the middle one.
                for _ in 0..4 {
                    assert_eq!(is_watertight(&m), closed);
                    m.indices.rotate_left(1);
                }
                m.positions.reverse();
                for tri in &mut m.indices {
                    *tri = tri.map(|i| 5 - i);
                }
                assert_eq!(is_watertight(&m), closed);
            }
        }
    }
}

#[test]
fn the_distance_limit_is_spherical_across_a_cell_corner() {
    for (offset, closed) in [(0.25e-6, true), (0.4e-6, false)] {
        let m = split_corner([[-offset; 3], [offset; 3], [offset; 3]]);
        assert_eq!(is_watertight(&m), closed);
    }
}

#[test]
fn collapsed_or_duplicated_faces_do_not_form_a_manifold() {
    let mut m = split_corner([[0.; 3]; 3]);
    assert!(is_watertight(&m));
    m.indices.extend_from_within(..);
    assert!(!is_watertight(&m));
    m.indices = vec![[3, 4, 5]];
    assert!(!is_watertight(&m));
    m.positions[4][0] = 2e-7;
    m.positions[5][1] = 2e-7;
    assert!(!is_watertight(&m));
}
