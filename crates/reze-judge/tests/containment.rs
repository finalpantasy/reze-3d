//! A mesh can be an assembly with more than one disconnected surface.
use glam::DVec3;
use reze_judge::mesh::Mesh;

fn boxes(ranges: &[([f64; 3], [f64; 3])]) -> Mesh {
    let mut points = Vec::new();
    let mut faces = Vec::new();
    for &(lo, hi) in ranges {
        let first = points.len() as u32;
        for i in 0..8 {
            points.push(DVec3::from_array(std::array::from_fn(|k| {
                if i & (1 << k) == 0 {
                    lo[k]
                } else {
                    hi[k]
                }
            })));
        }
        for side in [
            [0, 4, 6, 2],
            [1, 3, 7, 5],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 2, 3, 1],
            [4, 5, 7, 6],
        ] {
            let [a, b, c, d] = side.map(|v| v + first);
            faces.extend([[a, b, c], [a, c, d]]);
        }
    }
    Mesh::new(points, faces)
}

const CONTAINER: ([f64; 3], [f64; 3]) = ([0.; 3], [10.; 3]);
const INSIDE: ([f64; 3], [f64; 3]) = ([4.; 3], [6.; 3]);
const OUTSIDE: ([f64; 3], [f64; 3]) = ([-4.; 3], [-1.; 3]);

#[test]
fn enclosed_part_is_found_in_either_component_and_mesh_order() {
    let solid = boxes(&[CONTAINER]);
    for assembly in [boxes(&[OUTSIDE, INSIDE]), boxes(&[INSIDE, OUTSIDE])] {
        assert!(assembly.closed());
        for (a, b) in [(&assembly, &solid), (&solid, &assembly)] {
            let (depth, witness) = a.overlap(b, f64::INFINITY);
            assert_eq!(depth, 4., "witness {witness}");
            assert!(solid.inside(witness));
            assert_eq!(solid.distance_to_point(witness, f64::INFINITY), depth);
        }
    }
}

#[test]
fn a_shallow_crossing_does_not_mask_an_enclosed_second_part() {
    let solid = boxes(&[CONTAINER]);
    let assembly = boxes(&[([-1., 2., 2.], [0.125, 3., 3.]), INSIDE]);
    for (a, b) in [(&assembly, &solid), (&solid, &assembly)] {
        for limit in [0.25, f64::INFINITY] {
            let (depth, witness) = a.overlap(b, limit);
            assert_eq!(depth, 4., "witness {witness}");
        }
    }
}

#[test]
fn disjoint_or_touching_parts_are_clear_even_if_their_union_box_overlaps() {
    let solid = boxes(&[CONTAINER]);
    let assembly = boxes(&[OUTSIDE, ([10., 1., 1.], [11., 2., 2.])]);
    assert_eq!(assembly.overlap(&solid, f64::INFINITY).0, 0.);
    assert_eq!(solid.overlap(&assembly, f64::INFINITY).0, 0.);
}

#[test]
fn a_cached_component_uses_its_current_position_after_refitting() {
    let solid = boxes(&[CONTAINER]);
    let assembly = boxes(&[OUTSIDE, INSIDE]);
    assert_eq!(assembly.overlap(&solid, f64::INFINITY).0, 4.);
    let mut points = assembly.v.clone();
    for p in &mut points[8..] {
        p.x += 5.;
    }
    let shifted = assembly.moved(points);
    assert_eq!(shifted.components(), assembly.components());
    assert!(shifted.overlap(&solid, f64::INFINITY).0 < 2.);
    let clear = assembly.moved(assembly.v.iter().map(|p| *p + DVec3::X * 20.).collect());
    assert_eq!(clear.overlap(&solid, f64::INFINITY).0, 0.);
}

#[test]
fn welding_split_corners_ignores_unused_vertices_and_preserves_components() {
    let solid = boxes(&[CONTAINER]);
    let assembly = boxes(&[OUTSIDE, INSIDE]);
    let mut points = vec![DVec3::splat(5.0)];
    let mut faces = Vec::new();
    for i in (0..assembly.t.len() as u32).rev() {
        let start = points.len() as u32;
        points.extend(assembly.tri(i));
        faces.push([start, start + 1, start + 2]);
    }
    faces.rotate_left(12);
    let split = Mesh::new(points, faces);
    assert!(split.closed());
    assert_eq!(split.components(), assembly.components());
    assert_eq!(solid.overlap(&split, f64::INFINITY).0, 4.);
}
