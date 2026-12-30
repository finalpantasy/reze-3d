use glam::DVec3;
use reze_judge::mesh::{closest_on_tri, Mesh};

fn cube() -> Mesh {
    let vertices = (0..8).map(|i| DVec3::new((i & 1) as f64, (i >> 1 & 1) as f64, (i >> 2) as f64));
    let faces = [
        [0, 4, 6, 2],
        [1, 3, 7, 5],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 2, 3, 1],
        [4, 5, 7, 6],
    ];
    let triangles = faces
        .into_iter()
        .flat_map(|[a, b, c, d]| [[a, b, c], [a, c, d]]);
    Mesh::new(vertices.collect(), triangles.collect())
}

#[test]
fn nearest_triangle_matches_complete_scan_with_and_without_a_cutoff() {
    let surface = cube();
    for i in -3..9 {
        for j in -3..9 {
            for k in -3..9 {
                let p = DVec3::new(i as f64, j as f64, k as f64) / 5.
                    + DVec3::new(0.019, 0.045, -0.017);
                let nearest = (0..surface.t.len() as u32)
                    .map(|t| p.distance(closest_on_tri(p, surface.tri(t))))
                    .fold(f64::INFINITY, f64::min);
                for limit in [0., 0.13, 0.9, f64::INFINITY] {
                    assert_eq!(surface.distance_to_point(p, limit), nearest.min(limit));
                }
                let inside = p.min_element() > 0. && p.max_element() < 1.;
                assert_eq!(surface.inside(p), inside);
            }
        }
    }
    assert_eq!(Mesh::default().distance_to_point(DVec3::ZERO, 9.), 9.);
}

#[test]
fn a_face_cut_by_several_faces_keeps_the_deepest_witness_in_both_orders() {
    let solid = cube();
    // The center of the box is one of the interior samples of the wide triangle.
    let sheet = Mesh::new(
        vec![
            DVec3::new(-1., -1., 0.5),
            DVec3::new(3.5, -1., 0.5),
            DVec3::new(-1., 3.5, 0.5),
        ],
        vec![[0, 1, 2]],
    );
    assert!(solid.closed());
    assert!(!sheet.closed());
    for (a, b) in [(&solid, &sheet), (&sheet, &solid)] {
        for stop in [0.05, f64::INFINITY] {
            let (depth, point) = a.overlap(b, stop);
            assert!((depth - 0.5).abs() < 1e-12);
            assert!(point.distance(DVec3::splat(0.5)) < 1e-12);
        }
    }
}
