//! A change of paint or marks should leave all the original triangles and rigging intact.
use reze_geom::{edit, primitives::make_box};
use reze_ops::edit::{Act, EditStep, OnlyLook, Pick};
use reze_types::MeshData;

fn bound(mut m: MeshData) -> MeshData {
    for (i, n) in m.normals.iter().enumerate() {
        let w = i as f32 % 7. / 8.;
        m.joints.push([0, i as u16 + 1, 0, 0]);
        m.weights.push([1. - w, w, 0., 0.]);
        m.tangents.push(if n[0].abs() > 0.5 {
            [0., 1., 0., -1.]
        } else {
            [1., 0., 0., 1.]
        });
    }
    m.mat_slots = vec![0x0401; m.indices.len()];
    m.validate().unwrap();
    m
}

fn run(
    sources: &[(MeshData, Option<u16>)],
    actions: &[Act],
    only: Option<&OnlyLook>,
) -> reze_types::RezeResult<MeshData> {
    let steps: Vec<_> = actions
        .iter()
        .cloned()
        .map(|act| EditStep {
            act,
            file: None,
            line: 1,
        })
        .collect();
    edit::apply(sources, &steps, only)
}

#[test]
fn marking_true_quads_keeps_the_input_diagonal_and_per_corner_binding() {
    let mut m = bound(make_box(1., 1., 1., [1; 3]).unwrap());
    // Authored normals are not necessarily the normals of the underlying surface.
    for n in &mut m.normals {
        if n[2] > 0.5 {
            *n = [0., 0.6, 0.8];
        }
    }
    let of = [(m.clone(), None)];
    assert_eq!(run(&of, &[], None).unwrap(), m);
    let choose = Act::Faces(Pick::Sided(4));
    assert_eq!(run(&of, &[choose.clone()], None).unwrap(), m);
    let mark = Act::Mark {
        name: "panel".into(),
        bit: 2,
    };
    let out = run(&of, &[choose, mark, Act::Paint(3)], None).unwrap();
    m.mat_slots.fill(0x0503);
    assert_eq!(out, m);
}

#[test]
fn a_painted_grid_keeps_weights_at_interior_points_and_exact_source_corners() {
    let mut m = bound(make_box(2., 1., 1., [5, 4, 2]).unwrap());
    let front = Act::Faces(Pick::Facing {
        dir: [0., 0., 1.],
        angle: 5.,
    });
    let of = [(m.clone(), Some(2))];
    let actions = [front, Act::Paint(5)];
    let out = run(&of, &actions, None).unwrap();
    let mut expected = Vec::new();
    for (i, t) in m.indices.iter().enumerate() {
        m.mat_slots[i] = if t.iter().all(|&v| m.positions[v as usize][2] == 0.5) {
            expected.push(*t);
            0x0405
        } else {
            0x0402
        };
    }
    assert_eq!(expected.len(), 40);
    assert_eq!(out, m);
    let look = OnlyLook {
        paint: Some(5),
        others: vec![],
    };
    let filtered = run(&of, &actions, Some(&look)).unwrap();
    filtered.validate().unwrap();
    assert_eq!(filtered.indices.len(), expected.len());
    for (source, target) in expected.iter().zip(&filtered.indices) {
        for (&a, &b) in source.iter().zip(target) {
            let (a, b) = (a as usize, b as usize);
            assert_eq!(filtered.positions[b], m.positions[a]);
            assert_eq!(filtered.joints[b], m.joints[a]);
            assert_eq!(filtered.weights[b], m.weights[a]);
            assert_eq!(filtered.tangents[b], m.tangents[a]);
        }
    }
}

#[test]
fn secondary_uvs_and_paint_can_accompany_skin_or_tangents_alone() {
    for skin in [false, true] {
        let mut m = bound(make_box(1., 1., 1., [1; 3]).unwrap());
        m.uvs1 = m.uvs.iter().map(|p| [0.5 * p[0], 0.25 * p[1]]).collect();
        m.colors = m
            .positions
            .iter()
            .map(|p| [p[0] + 0.5, p[1] + 0.5, 0., 1.])
            .collect();
        if skin {
            m.tangents.clear();
        } else {
            m.joints.clear();
            m.weights.clear();
        }
        let out = run(
            &[(m.clone(), None)],
            &[Act::Faces(Pick::All), Act::Paint(3)],
            None,
        )
        .unwrap();
        m.mat_slots.fill(0x0403);
        assert_eq!(out, m);
    }
}

#[test]
fn several_bound_sources_keep_their_own_corner_rows_and_face_overrides() {
    let a = bound(make_box(1., 1., 1., [1; 3]).unwrap());
    let mut b = a.clone();
    for p in &mut b.positions {
        p[0] += 2.;
    }
    for row in &mut b.joints {
        row[1] += 100;
    }
    let of = [(a.clone(), Some(2)), (b.clone(), Some(3))];
    let actions = [
        Act::Faces(Pick::Painted {
            name: "side".into(),
            paints: vec![3],
        }),
        Act::Paint(6),
    ];
    let m = run(&of, &actions, None).unwrap();
    m.validate().unwrap();
    assert_eq!(m.mat_slots, [[0x0402; 12], [0x0406; 12]].concat());
    assert_eq!(m.joints, [a.joints.clone(), b.joints.clone()].concat());
    assert_eq!(m.weights, [a.weights, b.weights].concat());
    assert_eq!(m.tangents, [a.tangents, b.tangents].concat());
    let mut mixed = of;
    mixed[0].0.joints.clear();
    mixed[0].0.weights.clear();
    assert!(run(&mixed, &actions, None)
        .unwrap_err()
        .message
        .contains("skin"));
}

#[test]
fn recipe_sources_arrive_at_the_editor_with_their_attributes() {
    use reze_ops::{edit::EditSource, GeomOp};
    let a = bound(make_box(1., 1., 1., [1; 3]).unwrap());
    let mut b = a.clone();
    for p in &mut b.positions {
        p[0] += 2.;
    }
    for row in &mut b.joints {
        row[1] += 100;
    }
    let src = |m: &MeshData| EditSource {
        shape: GeomOp::RawMesh { mesh: m.clone() },
        paint: None,
    };
    for of in [vec![src(&a)], vec![src(&a), src(&b)]] {
        let n = of.len();
        let recipe = GeomOp::Edit {
            of,
            steps: vec![
                EditStep {
                    file: None,
                    line: 1,
                    act: Act::Faces(Pick::All),
                },
                EditStep {
                    file: None,
                    line: 2,
                    act: Act::Paint(3),
                },
            ],
            only: None,
        };
        let out = reze_geom::eval_geom_op(&recipe, true).unwrap().0;
        assert_eq!(out.joints.len(), n * a.positions.len());
        assert_eq!(out.weights.len(), n * a.positions.len());
        assert_eq!(out.tangents.len(), n * a.positions.len());
        assert_eq!(out.mat_slots, vec![0x0403; n * a.indices.len()]);
        assert_eq!(out.joints[..a.positions.len()], a.joints);
        if n == 2 {
            assert_eq!(out.joints[a.positions.len()..], b.joints);
        }
    }
}

#[test]
fn a_single_selected_quad_maps_to_both_of_its_source_triangles() {
    let mut m = bound(make_box(2., 1., 1., [5, 4, 2]).unwrap());
    // The ball contains this quad's middle but neither triangle's middle.
    let pick = Act::Faces(Pick::InBall {
        at: [0.4, 0.125, 0.5],
        r: 0.02,
    });
    let out = run(&[(m.clone(), None)], &[pick, Act::Paint(3)], None).unwrap();
    let mut changed = 0;
    for (i, t) in m.indices.iter().enumerate() {
        if t.iter().all(|&v| {
            let [x, y, z] = m.positions[v as usize];
            z == 0.5 && (0.199..0.601).contains(&x) && (0.0..=0.25).contains(&y)
        }) {
            m.mat_slots[i] = 0x0403;
            changed += 1;
        }
    }
    assert_eq!(changed, 2);
    assert_eq!(out, m);
}

#[test]
fn malformed_skin_rows_are_rejected_before_copying() {
    let mut m = bound(make_box(1., 1., 1., [1; 3]).unwrap());
    m.weights.pop();
    let err = run(&[(m, None)], &[Act::Faces(Pick::All)], None).unwrap_err();
    assert!(err.message.contains("weight"));
}

#[test]
fn an_empty_edit_never_welds_the_two_sides_of_a_bound_panel() {
    let mut m = bound(make_box(1., 0.5, 4e-6, [1; 3]).unwrap());
    let out = run(&[(m.clone(), Some(3))], &[], None).unwrap();
    m.mat_slots.fill(0x0403);
    assert_eq!(out, m);
}

#[test]
fn coincident_corners_with_different_bindings_and_frames_stay_distinct() {
    let mut m = bound(MeshData {
        positions: vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
            [0., 0., 0.],
        ],
        indices: vec![[0, 1, 2], [3, 4, 5]],
        normals: vec![[0., 0., 1.]; 6],
        uvs: vec![[0., 0.], [1., 0.], [1., 1.], [1., 1.], [0., 1.], [0., 0.]],
        ..Default::default()
    });
    for t in &mut m.tangents[3..] {
        t[3] = -1.;
    }
    let out = run(
        &[(m.clone(), None)],
        &[Act::Faces(Pick::Sided(4)), Act::Paint(5)],
        None,
    )
    .unwrap();
    m.mat_slots.fill(0x0405);
    assert_eq!(out, m);
}

#[test]
fn merging_tagged_sources_fills_only_missing_colors_and_tangents() {
    let mut a = bound(make_box(1., 1., 1., [1; 3]).unwrap());
    a.colors = vec![[0.3, 0.5, 0.8, 1.]; a.positions.len()];
    let mut b = a.clone();
    b.tangents.clear();
    b.colors.clear();
    let out = run(&[(a.clone(), Some(5)), (b, Some(3))], &[], None).unwrap();
    out.validate().unwrap();
    let n = a.positions.len();
    assert_eq!(out.tangents.len(), 2 * n);
    assert_eq!(out.tangents[..n], a.tangents);
    assert_eq!(out.colors[..n], a.colors);
    assert!(out.colors[n..].iter().all(|&c| c == [1.; 4]));
}
