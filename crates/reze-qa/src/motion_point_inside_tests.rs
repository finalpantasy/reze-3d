//! Containment through the triangle tree must answer exactly as the full scan does.
use super::{
    point_inside, point_ray_epsilon, ray_crossings_bvh, ray_intersects_aabb, DecodedMesh,
    MeshBvh,
};
use glam::DVec3;
use std::time::Instant;

fn subdivided_box(divisions: usize) -> DecodedMesh {
    let side = divisions + 1;
    let positions_per_face = side * side;
    let mut positions = Vec::with_capacity(6 * positions_per_face);
    let mut triangles = Vec::with_capacity(12 * divisions * divisions);

    for face in 0..6 {
        for y in 0..=divisions {
            let v = 2.0 * y as f64 / divisions as f64 - 1.0;
            for x in 0..=divisions {
                let u = 2.0 * x as f64 / divisions as f64 - 1.0;
                let point = match face {
                    0 => DVec3::new(-1.0, u, v),
                    1 => DVec3::new(1.0, u, v),
                    2 => DVec3::new(u, -1.0, v),
                    3 => DVec3::new(u, 1.0, v),
                    4 => DVec3::new(u, v, -1.0),
                    _ => DVec3::new(u, v, 1.0),
                };
                positions.push(point);
            }
        }

        let face_start = face * positions_per_face;
        for y in 0..divisions {
            for x in 0..divisions {
                let base = face_start + y * side + x;
                let a = base as u32;
                let b = (base + 1) as u32;
                let c = (base + side + 1) as u32;
                let d = (base + side) as u32;
                triangles.push([a, b, c]);
                triangles.push([a, c, d]);
            }
        }
    }

    DecodedMesh {
        mesh_index: 0,
        name: "subdivided_box".to_owned(),
        positions,
        triangles,
        joints: Vec::new(),
        weights: Vec::new(),
        local_aabb_min: DVec3::splat(-1.0),
        local_aabb_max: DVec3::splat(1.0),
        signed_volume: 8.0,
        welded_boundary_edges: 0,
    }
}

fn next_random_unit(state: &mut u64) -> f64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    ((*state >> 11) as f64) * (1.0 / 9_007_199_254_740_992.0)
}

fn next_random_signed(state: &mut u64) -> f64 {
    next_random_unit(state) * 2.0 - 1.0
}

fn transform_test_point(point: DVec3, columns: [DVec3; 3], translation: DVec3) -> DVec3 {
    columns[0] * point.x + columns[1] * point.y + columns[2] * point.z + translation
}

fn coordinate_jitter(point: DVec3) -> f64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for component in point.to_array() {
        hash ^= component.to_bits();
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    let unit = ((hash >> 11) as f64) * (1.0 / 9_007_199_254_740_992.0);
    (unit * 2.0 - 1.0) * 0.001
}

fn randomized_box(state: &mut u64, divisions: usize) -> (DecodedMesh, [DVec3; 3], DVec3) {
    let mut mesh = subdivided_box(divisions);
    for pair in mesh.triangles.chunks_exact_mut(2) {
        if next_random_unit(state) < 0.5 {
            let a = pair[0][0];
            let b = pair[0][1];
            let c = pair[0][2];
            let d = pair[1][2];
            pair[0] = [a, b, d];
            pair[1] = [b, c, d];
        }
    }

    let columns = [
        DVec3::new(
            0.8 + next_random_unit(state) * 0.4,
            next_random_signed(state) * 0.12,
            next_random_signed(state) * 0.12,
        ),
        DVec3::new(
            next_random_signed(state) * 0.12,
            0.8 + next_random_unit(state) * 0.4,
            next_random_signed(state) * 0.12,
        ),
        DVec3::new(
            next_random_signed(state) * 0.12,
            next_random_signed(state) * 0.12,
            0.8 + next_random_unit(state) * 0.4,
        ),
    ];
    let translation = DVec3::new(
        next_random_signed(state) * 64.0,
        next_random_signed(state) * 64.0,
        next_random_signed(state) * 64.0,
    );

    for point in &mut mesh.positions {
        let jittered = *point * (1.0 + coordinate_jitter(*point));
        *point = transform_test_point(jittered, columns, translation);
    }
    mesh.local_aabb_min = mesh
        .positions
        .iter()
        .copied()
        .fold(DVec3::splat(f64::INFINITY), DVec3::min);
    mesh.local_aabb_max = mesh
        .positions
        .iter()
        .copied()
        .fold(DVec3::splat(f64::NEG_INFINITY), DVec3::max);

    (mesh, columns, translation)
}

// This is the pre-BVH production loop, retained as a correctness oracle and
// a reproducible baseline for the paired microbenchmark below.
fn point_inside_reference(mesh: &DecodedMesh, p: DVec3) -> bool {
    if !p.is_finite()
        || p.cmplt(mesh.local_aabb_min).any()
        || p.cmpgt(mesh.local_aabb_max).any()
    {
        return false;
    }
    let dirs = [
        DVec3::new(0.8017, 0.2673, 0.5345),
        DVec3::new(-0.3015, 0.9045, 0.3017),
        DVec3::new(0.1826, -0.3651, 0.9129),
    ];
    let mut votes = 0;
    for d in dirs {
        let crossings = ray_crossings_reference(mesh, p, d);
        votes += crossings % 2;
    }
    votes >= 2
}

fn ray_crossings_reference(mesh: &DecodedMesh, p: DVec3, d: DVec3) -> usize {
    let mut crossings = 0usize;
    for t in &mesh.triangles {
        let a = mesh.positions[t[0] as usize];
        let e1 = mesh.positions[t[1] as usize] - a;
        let e2 = mesh.positions[t[2] as usize] - a;
        let h = d.cross(e2);
        let det = e1.dot(h);
        if det.abs() < 1e-18 {
            continue;
        }
        let s = p - a;
        let u = s.dot(h) / det;
        let q = s.cross(e1);
        let v = d.dot(q) / det;
        if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && e2.dot(q) / det > 0.0 {
            crossings += 1;
        }
    }
    crossings
}

#[test]
fn bvh_ray_crossings_match_full_scan_for_oblique_axis_and_shared_edge_rays() {
    let mesh = subdivided_box(20);
    let bvh = MeshBvh::build(&mesh);
    let directions = [
        DVec3::new(0.8017, 0.2673, 0.5345),
        DVec3::new(-0.3015, 0.9045, 0.3017),
        DVec3::new(0.1826, -0.3651, 0.9129),
        DVec3::X,
        -DVec3::X,
        DVec3::Y,
        -DVec3::Y,
        DVec3::Z,
        -DVec3::Z,
    ];
    let points = [
        DVec3::ZERO,
        DVec3::new(0.13, -0.17, 0.29),
        DVec3::new(0.0, 0.0, 1.0),
        DVec3::new(-1.0, 0.0, 0.0),
        DVec3::new(1.0, 0.0, 0.0),
    ];

    for p in points {
        let epsilon = point_ray_epsilon(p, &bvh).unwrap();
        for d in directions {
            let expected = ray_crossings_reference(&mesh, p, d);
            let actual = ray_crossings_bvh(&mesh, &bvh, p, d, epsilon);
            assert_eq!(
                actual, expected,
                "ray crossing count changed at {p:?} along {d:?}"
            );
        }
    }

    // The +X ray from the box center lands on the six triangles sharing
    // the center grid vertex of the +X face. Preserve all six edge hits.
    assert_eq!(ray_crossings_reference(&mesh, DVec3::ZERO, DVec3::X), 6);
    assert_eq!(
        ray_crossings_bvh(
            &mesh,
            &bvh,
            DVec3::ZERO,
            DVec3::X,
            point_ray_epsilon(DVec3::ZERO, &bvh).unwrap()
        ),
        6
    );
}

#[test]
fn bvh_point_inside_matches_full_scan_on_interior_exterior_and_boundary_points() {
    let mesh = subdivided_box(20);
    let bvh = MeshBvh::build(&mesh);
    let coordinates = [-1.25, -1.0, -0.75, -0.1, 0.0, 0.5, 0.95, 1.0, 1.25];

    for x in coordinates {
        for y in coordinates {
            for z in coordinates {
                let p = DVec3::new(x, y, z);
                assert_eq!(
                    point_inside(&mesh, &bvh, p),
                    point_inside_reference(&mesh, p),
                    "containment changed for {p:?}"
                );
            }
        }
    }
    for invalid_point in [
        DVec3::new(f64::NAN, 0.0, 0.0),
        DVec3::new(0.0, f64::INFINITY, 0.0),
        DVec3::new(0.0, 0.0, f64::NEG_INFINITY),
    ] {
        assert!(!point_inside(&mesh, &bvh, invalid_point));
        assert_eq!(
            point_inside(&mesh, &bvh, invalid_point),
            point_inside_reference(&mesh, invalid_point)
        );
    }
}

#[test]
fn bvh_randomized_affine_meshes_match_full_scan_for_points_and_boundary_rays() {
    let mut state = 0x6a09_e667_f3bc_c909_u64;
    for mesh_index in 0..16 {
        let divisions = 2 + mesh_index % 3;
        let (mesh, columns, translation) = randomized_box(&mut state, divisions);
        let bvh = MeshBvh::build(&mesh);

        let mut points = vec![
            transform_test_point(DVec3::ZERO, columns, translation),
            transform_test_point(DVec3::new(0.5, -0.25, 0.75), columns, translation),
            transform_test_point(DVec3::new(1.25, 0.0, 0.0), columns, translation),
            transform_test_point(DVec3::new(-1.25, 0.0, 0.0), columns, translation),
        ];
        let vertex_step = (mesh.positions.len() / 7).max(1);
        points.extend(mesh.positions.iter().step_by(vertex_step).take(7).copied());
        for _ in 0..12 {
            let local_point = DVec3::new(
                next_random_signed(&mut state) * 1.25,
                next_random_signed(&mut state) * 1.25,
                next_random_signed(&mut state) * 1.25,
            );
            points.push(transform_test_point(local_point, columns, translation));
        }

        let mut directions = vec![
            DVec3::X,
            -DVec3::X,
            DVec3::Y,
            -DVec3::Y,
            DVec3::Z,
            -DVec3::Z,
            columns[0],
            -columns[0],
            columns[1],
            -columns[1],
            columns[2],
            -columns[2],
            DVec3::new(0.8017, 0.2673, 0.5345),
        ];
        for _ in 0..4 {
            let direction = DVec3::new(
                next_random_signed(&mut state),
                next_random_signed(&mut state),
                next_random_signed(&mut state),
            );
            directions.push(if direction.length_squared() < 0.01 {
                DVec3::X
            } else {
                direction
            });
        }

        for p in points {
            assert_eq!(
                point_inside(&mesh, &bvh, p),
                point_inside_reference(&mesh, p),
                "containment changed for randomized mesh {mesh_index} at {p:?}"
            );
            let epsilon = point_ray_epsilon(p, &bvh).unwrap();
            for d in &directions {
                let expected = ray_crossings_reference(&mesh, p, *d);
                let actual = ray_crossings_bvh(&mesh, &bvh, p, *d, epsilon);
                assert_eq!(
                    actual, expected,
                    "ray crossings changed for randomized mesh {mesh_index} at {p:?} along {d:?}"
                );
            }
        }
    }
}

#[test]
fn ray_aabb_handles_signed_zero_parallel_slabs_and_epsilon_padding() {
    let min = DVec3::splat(-1.0);
    let max = DVec3::splat(1.0);
    let epsilon = 1e-12;
    let cases = [
        (DVec3::new(1.0, -2.0, 0.0), DVec3::new(-0.0, 1.0, 0.0), true),
        (
            DVec3::new(1.0 + epsilon * 0.5, -2.0, 0.0),
            DVec3::new(-0.0, 1.0, -0.0),
            true,
        ),
        (
            DVec3::new(1.0 + epsilon * 2.0, -2.0, 0.0),
            DVec3::new(0.0, 1.0, 0.0),
            false,
        ),
        (DVec3::new(1.1, 0.0, 0.0), DVec3::new(0.0, 1.0, -0.0), false),
    ];
    for (origin, direction, expected) in cases {
        let actual = ray_intersects_aabb(origin, DVec3::ONE / direction, min, max, epsilon);
        assert_eq!(
            actual, expected,
            "unexpected slab result for {origin:?} {direction:?}"
        );
    }

    let mut empty_mesh = subdivided_box(1);
    empty_mesh.triangles.clear();
    let empty_bvh = MeshBvh::build(&empty_mesh);
    assert_eq!(point_ray_epsilon(DVec3::ZERO, &empty_bvh), None);
    assert!(!point_inside(&empty_mesh, &empty_bvh, DVec3::ZERO));
    assert!(!point_inside_reference(&empty_mesh, DVec3::ZERO));
}

#[test]
#[ignore = "timing: run by hand in release"]
fn point_inside_is_faster_than_the_full_scan() {
    let mesh = subdivided_box(80);
    let bvh = MeshBvh::build(&mesh);
    let mut state = 7u64;
    let points: Vec<DVec3> = (0..200).map(|_| DVec3::from_array([0; 3].map(|_| next_random_signed(&mut state) * 1.2))).collect();
    let time = |f: &dyn Fn(DVec3) -> bool| {
        let start = Instant::now();
        let hits: Vec<bool> = points.iter().map(|&p| f(p)).collect();
        (start.elapsed(), hits)
    };
    let (scan, a) = time(&|p| point_inside_reference(&mesh, p));
    let (tree, b) = time(&|p| point_inside(&mesh, &bvh, p));
    assert_eq!(a, b);
    println!("{} triangles, {} points: full scan {scan:?}, tree {tree:?}", mesh.triangles.len(), points.len());
    assert!(tree < scan);
}
