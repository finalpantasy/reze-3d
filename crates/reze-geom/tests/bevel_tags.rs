//! New diagonals must not erase painted or named regions inside a flat face.
use glam::DVec3;
use reze_geom::{eval_geom_op, primitives::make_box};
use reze_ops::GeomOp;
use reze_types::MeshData;

fn grid(n: u32, tag: u16) -> MeshData {
    let mut m = make_box(1., 0.1, 1., [n, 1, n]).unwrap();
    // Two interior points approach the rim. The outline still has room
    // for a bevel. The marked middle square is well away from the edges.
    for p in &mut m.positions {
        if p[0] == 0. && (p[2].abs() - (0.5 - 1. / n as f32)).abs() < 1e-6 {
            p[2] = p[2].signum() * 0.499;
        }
    }
    m.mat_slots = m
        .indices
        .iter()
        .map(|face| {
            let inside = face.iter().all(|&i| {
                let [x, y, z] = m.positions[i as usize];
                y > 0. && x.abs() <= 0.18 && z.abs() <= 0.18
            });
            if inside {
                tag
            } else {
                0
            }
        })
        .collect();
    m
}

fn run(m: MeshData, width: f64) -> (MeshData, Vec<String>) {
    eval_geom_op(
        &GeomOp::Bevel {
            inner: Box::new(GeomOp::RawMesh { mesh: m }),
            width: width.into(),
            segments: 2,
            angle_threshold_deg: 30.,
        },
        true,
    )
    .unwrap()
}

fn area(m: &MeshData, tag: u16) -> f64 {
    m.indices
        .iter()
        .zip(&m.mat_slots)
        .filter(|(_, slot)| **slot == tag)
        .map(|(tri, _)| {
            let [a, b, c] = tri.map(|i| DVec3::from_array(m.positions[i as usize].map(f64::from)));
            (b - a).cross(c - a).length() * 0.5
        })
        .sum()
}

#[test]
fn faces_inside_a_flat_bevel_keep_their_material_and_name() {
    for (n, side) in [(6, 1. / 3.), (8, 0.25), (10, 0.2), (16, 0.25)] {
        for tag in [5, 0xB000, 0xB005] {
            for width in [0.0001, 0.002, 0.005] {
                let m = grid(n, tag);
                let expected = area(&m, tag);
                assert!((expected - side * side).abs() < 1e-7);
                let (out, notes) = run(m, width);
                out.validate().unwrap();
                assert_eq!(
                    area(&out, tag),
                    expected,
                    "grid {n}, tag {tag}, width {width}, {notes:?}"
                );
                assert!(notes.iter().all(|s| !s.contains("skipped")));
            }
        }
    }
}

#[test]
fn one_look_over_the_entire_face_still_allows_the_full_width() {
    let mut m = grid(8, 5);
    m.mat_slots.fill(5);
    let (out, notes) = run(m, 0.005);
    out.validate().unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert!(out.mat_slots.iter().all(|&slot| slot == 5));
}

#[test]
fn the_material_keeps_its_uv_seam_color_and_skin() {
    let tag = 0xB005;
    let mut m = grid(8, tag);
    m.colors = m
        .positions
        .iter()
        .map(|p| [p[0] + 0.5, 0.5 - p[2], 0.25, 0.75])
        .collect();
    // Give one triangle a second UV island across an otherwise shared edge.
    let first = m.mat_slots.iter().position(|&s| s == tag).unwrap();
    m.indices[first] = m.indices[first].map(|i| {
        let i = i as usize;
        let [u, v] = m.uvs[i];
        m.uvs.push([u + 3., v + 2.]);
        m.positions.push(m.positions[i]);
        m.normals.push(m.normals[i]);
        m.colors.push(m.colors[i]);
        m.positions.len() as u32 - 1
    });
    m.joints = vec![[2, 9, 0, 0]; m.positions.len()];
    m.weights = vec![[0.75, 0.25, 0., 0.]; m.positions.len()];
    m.validate().unwrap();
    let corners = |x: &MeshData| {
        x.indices
            .iter()
            .zip(&x.mat_slots)
            .filter(|(_, s)| **s == tag)
            .map(|(t, _)| {
                t.map(|i| {
                    let i = i as usize;
                    (
                        x.positions[i],
                        x.uvs[i],
                        x.colors[i],
                        x.joints[i],
                        x.weights[i],
                    )
                })
            })
            .collect::<Vec<_>>()
    };
    let before = corners(&m);
    let (out, _) = run(m, 0.002);
    out.validate().unwrap();
    assert_eq!(corners(&out), before);
}

#[test]
fn direct_bevel_and_recipe_agree_on_tagged_faces() {
    let tag = 0xB005;
    let m = grid(8, tag);
    let direct = reze_geom::bevel::bevel_mesh(&m, 0.002, 2, 30., &mut vec![]).unwrap();
    assert_eq!(area(&direct, tag), 0.0625);
    let (recipe, _) = run(m, 0.002);
    assert_eq!(recipe.mat_slots, direct.mat_slots);
}

#[test]
fn marks_on_the_narrow_rim_triangles_stay_with_their_faces() {
    // At the rim a surviving face's new center can be over its neighbor.
    // Give every top triangle its own mark and look to expose any swap.
    for n in [6, 8, 10, 16] {
        let mut m = grid(n, 0);
        let mut expected = Vec::new();
        for (t, slot) in m.indices.iter().zip(&mut m.mat_slots) {
            if t.iter().all(|&i| m.positions[i as usize][1] > 0.) {
                let k = expected.len() as u16 + 1;
                *slot = k << 6 | (k % 63 + 1);
                expected.push(*slot);
            }
        }
        for width in [0.002, 0.005] {
            let (out, _) = run(m.clone(), width);
            out.validate().unwrap();
            let top = out
                .indices
                .iter()
                .zip(&out.mat_slots)
                .filter(|(t, _)| t.iter().all(|&i| out.positions[i as usize][1] == 0.05))
                .map(|(_, &s)| s)
                .collect::<Vec<_>>();
            assert_eq!(top, expected, "grid {n}, width {width}");
        }
    }
}
