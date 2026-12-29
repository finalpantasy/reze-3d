use reze_geom::primitives::{make_box, make_cone, make_cylinder, make_sphere, make_torus};
use reze_types::MeshData;

fn check(mesh: &MeshData, vertices: usize, faces: usize) {
    assert!(mesh.closed);
    assert_eq!(mesh.positions.len(), vertices);
    assert_eq!(mesh.normals.len(), vertices);
    assert_eq!(mesh.uvs.len(), vertices);
    assert_eq!(mesh.indices.len(), faces);
    assert_eq!(mesh.mat_slots.len(), faces);
    assert!(mesh.mat_slots.iter().all(|&m| m == 0));
    assert!(mesh
        .indices
        .iter()
        .flatten()
        .all(|&i| (i as usize) < vertices));
    assert!(mesh.positions.iter().flatten().all(|x| x.is_finite()));
    for normal in &mesh.normals {
        let len2 = normal.iter().map(|x| x * x).sum::<f32>();
        assert!((len2 - 1.0).abs() < 1e-5);
    }
    assert!(mesh.uvs.iter().flatten().all(|x| (0.0..=1.0).contains(x)));
}

fn seam(mesh: &MeshData, lo: usize, hi: usize, axis: usize) {
    assert_eq!(
        mesh.positions[lo].map(f32::to_bits),
        mesh.positions[hi].map(f32::to_bits)
    );
    assert_eq!(
        mesh.normals[lo].map(f32::to_bits),
        mesh.normals[hi].map(f32::to_bits)
    );
    assert_eq!(mesh.uvs[lo][axis], 0.0);
    assert_eq!(mesh.uvs[hi][axis], 1.0);
    assert_eq!(mesh.uvs[lo][1 - axis], mesh.uvs[hi][1 - axis]);
}

#[test]
fn box_counts_include_all_six_independent_faces() {
    check(&make_box(0.2, 1.2, 0.3, [0, 0, 0]).unwrap(), 24, 12);
    check(&make_box(0.2, 1.2, 0.3, [2, 3, 5]).unwrap(), 108, 124);
}

#[test]
fn ring_counts_include_cap_centers_and_both_tip_directions() {
    for s in [0, 3, 7, 32, 65] {
        let n = s.max(3) as usize;
        for (a, b) in [(0.4, 0.0), (0.0, 0.4)] {
            let pointed = make_cone(a, b, 1.0, s).unwrap();
            check(&pointed, 4 * n + 1, 2 * n);
            assert_eq!(pointed.uvs[3 * n], [0.5, 0.5]);
        }
        for mesh in [
            make_cylinder(0.4, 1.0, s).unwrap(),
            make_cone(0.3, 0.7, 1.0, s).unwrap(),
        ] {
            check(&mesh, 4 * (n + 1), 4 * n);
            seam(&mesh, 0, 2 * n, 0);
            seam(&mesh, 1, 2 * n + 1, 0);
        }
    }
}

#[test]
fn sphere_keeps_both_poles_and_a_closed_longitude_seam() {
    for s in [0, 6, 9, 17, 32, 65] {
        let mesh = make_sphere(0.25, s).unwrap();
        let lon = s.max(6) as usize;
        let rings = (s / 2).max(4) as usize - 1;
        let pole = 1 + rings * (lon + 1);
        check(&mesh, pole + 1, 2 * rings * lon);
        assert_eq!(mesh.uvs[0], [0.5, 0.0]);
        assert_eq!(mesh.uvs[pole], [0.5, 1.0]);
        for row in 0..rings {
            let start = 1 + row * (lon + 1);
            seam(&mesh, start, start + lon, 0);
        }
        assert_eq!(mesh.indices[0], [0, 2, 1]);
        assert_eq!(
            *mesh.indices.last().unwrap(),
            [pole as u32, pole as u32 - 2, pole as u32 - 1]
        );
    }
}

#[test]
fn torus_closes_both_seams_for_different_segment_counts() {
    for (x, y) in [(0, 0), (6, 4), (9, 17), (48, 12), (64, 9)] {
        let mesh = make_torus(0.25, 0.05, x, y).unwrap();
        let (m, n) = (x.max(6) as usize, y.max(4) as usize);
        check(&mesh, (m + 1) * (n + 1), 2 * m * n);
        for row in 0..=m {
            let start = row * (n + 1);
            seam(&mesh, start, start + n, 1);
        }
        for col in 0..=n {
            seam(&mesh, col, col + m * (n + 1), 0);
        }
    }
}

#[test]
fn unindexable_primitives_fail_before_generating_the_first_ring() {
    let limit = u32::MAX;
    for result in [
        make_box(1.0, 1.0, 1.0, [limit; 3]),
        make_cylinder(1.0, 1.0, limit),
        make_cone(0.0, 1.0, 1.0, limit),
        make_sphere(1.0, limit),
        make_torus(2.0, 1.0, limit, limit),
    ] {
        let error = result.unwrap_err();
        assert!(error.message.contains("mesh index limit"), "{error:?}");
    }
}

#[test]
fn nonfinite_dimensions_fail_before_counting_caps() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for result in [
            make_box(1.0, bad, 1.0, [1; 3]),
            make_cone(0.0, bad, 1.0, 8),
            make_cone(bad, 0.0, 1.0, 8),
            make_cone(0.5, 0.3, bad, 8),
            make_cylinder(bad, 1.0, 8),
            make_sphere(bad, 8),
            make_torus(bad, 1.0, 8, 4),
            make_torus(2.0, bad, 8, 4),
        ] {
            assert!(result.is_err());
        }
    }
}
