//! Crease normals must keep triangle order and the first corner's source data.
use glam::DVec3;
use rayon::ThreadPoolBuilder;
use reze_geom::{normals_uv::apply_crease_normals, primitives::make_cylinder};
use reze_types::MeshData;
use std::collections::BTreeMap;

// A literal, serial corner walk. Use no mesh adjacency or smoothing shortcuts.
fn reference(m: &MeshData, angle: f64) -> (Vec<[u32; 3]>, Vec<[u32; 3]>, Vec<u32>) {
    let point = |v: u32| DVec3::from_array(m.positions[v as usize].map(f64::from));
    let key = |v| point(v).to_array().map(|x| (x * 1e5).round() as i64);
    let faces: Vec<_> = m
        .indices
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(point);
            (b - a).cross(c - a)
        })
        .collect();
    let mut seen = BTreeMap::new();
    let mut source = Vec::new();
    let mut normals = Vec::new();
    let limit = angle.to_radians().cos() - 1e-9;
    let indices = m
        .indices
        .iter()
        .enumerate()
        .map(|(i, t)| {
            t.map(|v| {
                let here = key(v);
                let own = faces[i].normalize_or_zero();
                let mut sum = DVec3::ZERO;
                if own != DVec3::ZERO {
                    for (tri, &area) in m.indices.iter().zip(&faces) {
                        let unit = area.normalize_or_zero();
                        if unit != DVec3::ZERO && unit.dot(own) >= limit {
                            for &other in tri {
                                if key(other) == here {
                                    sum += area;
                                }
                            }
                        }
                    }
                }
                let n = if sum.length_squared() >= 1e-16 {
                    sum.normalize()
                } else if own != DVec3::ZERO {
                    own
                } else {
                    DVec3::Y
                };
                let q = n.to_array().map(|x| (x * 1e4).round() as i32);
                *seen.entry((v, q)).or_insert_with(|| {
                    let id = source.len() as u32;
                    source.push(v);
                    normals.push(n.to_array().map(|x| (x as f32).to_bits()));
                    id
                })
            })
        })
        .collect();
    (indices, normals, source)
}

fn check(m: &MeshData, angle: f64) {
    let (tris, normals, source) = reference(m, angle);
    let out = apply_crease_normals(m, angle).unwrap();
    assert_eq!(out.indices, tris);
    assert_eq!(out.mat_slots, m.mat_slots);
    assert_eq!(out.closed, m.closed);
    assert_eq!(out.positions.len(), source.len());
    assert_eq!(out.normals.len(), normals.len());
    for (i, &v) in source.iter().enumerate() {
        let v = v as usize;
        assert_eq!(
            out.normals[i].map(f32::to_bits),
            normals[i],
            "corner {i} at {angle} degrees"
        );
        assert_eq!(out.positions[i], m.positions[v]);
        assert_eq!(out.uvs[i], m.uvs[v]);
        assert_eq!(out.uvs1[i], m.uvs1[v]);
        assert_eq!(out.colors[i], m.colors[v]);
        assert_eq!(out.joints[i], m.joints[v]);
        assert_eq!(out.weights[i], m.weights[v]);
    }
}

fn tagged(mut m: MeshData) -> MeshData {
    m.mat_slots = (0..m.indices.len()).map(|i| (i % 7) as u16).collect();
    for i in 0..m.positions.len() {
        let u = i as f32 / m.positions.len() as f32;
        m.uvs.push([u, 0.25]);
        m.uvs1.push([0.5, u]);
        m.colors.push([u, 1.0 - u, 0.25, 1.0]);
        m.joints.push([i as u16, 0, 0, 0]);
        m.weights.push([u, 1.0 - u, 0.0, 0.0]);
    }
    m
}

// All triangles meet at the same rounded point. Interleave distinct UV
// copies and vary triangle areas, corner indices and orientation.
fn fan(count: usize, copies: usize, tip: impl Fn(usize) -> [f32; 3]) -> MeshData {
    let mut m = MeshData::default();
    for i in 0..copies {
        m.positions.push([0., 0., (i % 3) as f32 * 2e-6]);
    }
    for i in 0..count {
        let a = m.positions.len() as u32;
        m.positions.extend([[1.0 + (i % 7) as f32, 0., 0.], tip(i)]);
        let mut t = [(i % copies) as u32, a, a + 1];
        t.rotate_left(i % 3);
        m.indices.push(t);
    }
    tagged(m)
}

#[test]
fn split_caps_keep_seams_and_share_the_ordered_area_sum() {
    let m = fan(127, 61, |i| [0., 1., (i as f32 - 50.) * 0.0005]);
    for angle in [0., 0.5, 45., 180.] {
        check(&m, angle);
    }
}

#[test]
fn a_fan_crossing_the_threshold_splits_only_at_the_actual_angle() {
    // Include dot products on both sides of cos(90 degrees) - 1e-9.
    let m = fan(79, 1, |i| match i % 5 {
        0 => [0., 1., 0.],
        1 => [0., -0.9e-9, 1.],
        2 => [0., -1.1e-9, 1.],
        3 => [0., -1., -1.],
        _ => [0., 0., 0.],
    });
    for a in [0., 89.999, 90., 90.001, 135., 180.] {
        check(&m, a);
    }
}

#[test]
fn cancelling_tiny_and_zero_faces_have_different_fallbacks() {
    let mut m = fan(96, 1, |i| match i % 3 {
        0 => [0., 1., 0.],
        1 => [0., -1., 0.],
        _ => [0., 0., 0.],
    });
    for i in 0..96 {
        m.positions[1 + 2 * i][0] = 1.;
    }
    check(&m, 180.);
    // A second corner of one triangle belongs to the same weld group.
    let tiny = fan(63, 1, |i| [0., 1e-13, i as f32 * 1e-15]);
    check(&tiny, 90.);
}

#[test]
fn first_corner_wins_when_distinct_directions_round_to_one_normal() {
    let m = fan(2, 1, |i| [0., 1., if i == 0 { 0.00004 } else { -0.00004 }]);
    check(&m, 0.);
    let first = apply_crease_normals(&m, 0.).unwrap();
    assert_eq!(first.indices[0][0], first.indices[1][2]);
    assert!(first.normals[0][1] < 0.);
}

#[test]
fn changing_worker_count_preserves_the_first_use_order() {
    let m = make_cylinder(2., 3., 2049).unwrap();
    let run = |n| {
        ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .unwrap()
            .install(|| apply_crease_normals(&m, 30.).unwrap())
    };
    let a = run(1);
    let b = run(3);
    assert!(a == b);
    assert!(a
        .normals
        .iter()
        .zip(&b.normals)
        .all(|(x, y)| x.map(f32::to_bits) == y.map(f32::to_bits)));
}

#[test]
fn invalid_data_is_rejected_before_gathering_corners() {
    let mut m = fan(2, 1, |_| [0., 1., 0.]);
    for angle in [f64::NAN, -0.01, 180.01] {
        assert!(apply_crease_normals(&m, angle).is_err());
    }
    m.uvs1.pop();
    let err = apply_crease_normals(&m, 30.).unwrap_err();
    assert!(err.to_string().contains("TEXCOORD_1"));
    m.indices[0][1] = 999;
    let err = apply_crease_normals(&m, 30.).unwrap_err();
    assert!(err.to_string().contains("out-of-bounds"));
    assert_eq!(
        apply_crease_normals(&MeshData::default(), 45.).unwrap(),
        MeshData::default()
    );
}
