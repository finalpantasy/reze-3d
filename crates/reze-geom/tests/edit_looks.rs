//! Look IDs occupy six bits. The remaining ten bits belong to face marks.
use reze_geom::edit;
use reze_ops::edit::{Act, EditStep, OnlyLook, Pick, PAINT_BITS};
use reze_types::MeshData;

fn sheet() -> MeshData {
    MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]],
        normals: vec![[0., 0., 1.]; 4],
        uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        indices: vec![[2, 3, 0], [0, 1, 2]],
        mat_slots: vec![0x8001, 0x0042],
        ..Default::default()
    }
}

fn look(paint: u16) -> OnlyLook {
    OnlyLook {
        paint: Some(paint),
        others: vec![],
    }
}

fn steps(act: Act) -> [EditStep; 2] {
    [Act::Faces(Pick::All), act].map(|act| EditStep {
        line: 12,
        file: Some("panel.rz".into()),
        act,
    })
}

#[test]
fn selected_bad_index_reports_original_triangle_and_vertex() {
    let mut mesh = sheet();
    mesh.indices[1][2] = u32::MAX;
    let err = edit::apply(&[(mesh, None)], &[], Some(&look(2))).unwrap_err();
    assert_eq!(
        err.message,
        "edit: triangle 1 references vertex 4294967295, but the mesh has 4 positions"
    );
}

#[test]
fn paint_cannot_set_a_mark() {
    for k in [64, 65, 32768, u16::MAX] {
        let err = edit::apply(&[(sheet(), None)], &steps(Act::Paint(k)), None).unwrap_err();
        assert!(err.message.starts_with("line 12 of panel.rz: paint_sel: "));
        assert!(err.message.contains(&k.to_string()) && err.message.contains("0..=63"));
    }
}

#[test]
fn texture_cannot_set_a_mark() {
    for paint in [64, 65, 32768, u16::MAX] {
        let act = Act::Texture {
            paint,
            per_meter: 2.,
        };
        let err = edit::apply(&[(sheet(), None)], &steps(act), None).unwrap_err();
        assert!(err
            .message
            .starts_with("line 12 of panel.rz: texture_sel: "));
        assert!(err.message.contains(&paint.to_string()) && err.message.contains("0..=63"));
    }
}

#[test]
fn source_override_cannot_set_a_mark() {
    for k in [64, 65, 32768, u16::MAX] {
        for only in [None, Some(look(1))] {
            let err = edit::apply(&[(sheet(), Some(k))], &[], only.as_ref()).unwrap_err();
            assert!(err.message.contains(&k.to_string()) && err.message.contains("0..=63"));
        }
    }
}

#[test]
fn look_filter_respects_source_override_and_preserves_marks() {
    let src = [(sheet(), Some(PAINT_BITS))];
    let out = edit::apply(&src, &[], Some(&look(PAINT_BITS))).unwrap();
    assert_eq!(out.mat_slots, [0x803f, 0x007f]);
    assert_eq!(out.indices, [[0, 1, 2], [2, 3, 0]]);
    assert!(edit::apply(&src, &[], Some(&look(1)))
        .unwrap_err()
        .message
        .contains("no face"));
}

#[test]
fn valid_paint_and_texture_only_change_low_bits() {
    for id in [0, 1, PAINT_BITS] {
        for act in [
            Act::Paint(id),
            Act::Texture {
                paint: id,
                per_meter: 4.,
            },
        ] {
            let mut m = sheet();
            m.mat_slots = vec![!PAINT_BITS | 9, 0x4002];
            let out = edit::apply(&[(m, None)], &steps(act), None).unwrap();
            let mut slots = out.mat_slots;
            slots.sort_unstable();
            assert_eq!(slots, [0x4000 | id, !PAINT_BITS | id]);
        }
    }
}

#[test]
fn invalid_later_source_is_identified() {
    let src = [(sheet(), Some(1)), (sheet(), Some(127))];
    let err = edit::apply(&src, &[], None).unwrap_err();
    assert!(err.message.starts_with("edit source 2: "));
    assert!(err.message.contains("127") && err.message.contains("0..=63"));
}

#[test]
fn override_replaces_missing_slots_and_respects_exclusions() {
    let mut m = sheet();
    m.mat_slots.truncate(1);
    for id in [0, PAINT_BITS] {
        let src = [(m.clone(), Some(id))];
        let base = |others| {
            edit::apply(
                &src,
                &[],
                Some(&OnlyLook {
                    paint: None,
                    others,
                }),
            )
        };
        let out = base(vec![1, 2, 64, u16::MAX]).unwrap();
        assert_eq!(out.mat_slots, [0x8000 | id, id]);
        assert!(base(vec![id]).unwrap_err().message.contains("no face"));
        assert!(edit::apply(&src, &[], Some(&look(64)))
            .unwrap_err()
            .message
            .contains("no face"));
    }
}

#[test]
fn sparse_and_dense_look_splits_use_the_same_first_corner_order() {
    // Both sides of the sparse threshold, with unused positions at either end.
    for n in [383, 384, 1024] {
        let mut m = sheet();
        m.positions.resize(n, [0., 0., 0.]);
        m.normals.truncate(2);
        m.uvs.truncate(1);
        m.colors = vec![[1., 0., 0., 1.]; n];
        m.uvs1 = vec![[0., 0.]; n];
        m.positions[n - 2] = [0., 1., 0.];
        m.colors[n - 2] = [-0., 1., 0., 0.5];
        m.uvs1[n - 2] = [0.5, 0.25];
        m.indices = vec![[2, (n - 2) as u32, 0], [u32::MAX; 3], [0, 1, 2]];
        // Ignore the broken, unselected triangle and a trailing slot without a face.
        m.mat_slots = vec![0x8001, 2, 0xffc1, 1];
        let src = [(m, None)];
        let out = edit::apply(&src, &[], Some(&look(1))).unwrap();
        out.validate().unwrap();
        assert_eq!(out.mat_slots, [0x8001, 0xffc1]);
        assert_eq!(out.indices, [[0, 1, 2], [2, 3, 0]]);
        let m = &src[0].0;
        for (i, v) in [2, n - 2, 0, 1].into_iter().enumerate() {
            assert_eq!(out.positions[i], m.positions[v]);
            assert_eq!(
                out.normals[i],
                m.normals.get(v).copied().unwrap_or([0., 1., 0.])
            );
            assert_eq!(out.uvs[i], m.uvs.get(v).copied().unwrap_or([0.; 2]));
            assert_eq!(out.uvs1[i], m.uvs1[v]);
            assert_eq!(
                out.colors[i].map(f32::to_bits),
                m.colors[v].map(f32::to_bits)
            );
        }
    }
}

#[test]
fn malformed_implicit_face_fails_only_when_selected() {
    for n in [4, 512] {
        let mut m = sheet();
        m.positions.resize(n, [0.; 3]);
        m.mat_slots.truncate(1);
        m.indices[1][1] = n as u32;
        let src = [(m, None)];
        let out = edit::apply(&src, &[], Some(&look(1))).unwrap();
        assert_eq!(out.mat_slots, [0x8001]);
        assert!(edit::apply(&src, &[], Some(&look(9)))
            .unwrap_err()
            .message
            .contains("no face"));
        let err = edit::apply(&src, &[], Some(&look(0))).unwrap_err();
        assert_eq!(
            err.message,
            format!("edit: triangle 1 references vertex {n}, but the mesh has {n} positions")
        );
    }
}

#[test]
fn filter_keeps_all_mark_combinations_and_never_aliases_reads() {
    let mut m = sheet();
    let marks = (0..1024)
        .map(|i| (i << 6) | PAINT_BITS)
        .collect::<Vec<u16>>();
    m.indices = vec![m.indices[0]; marks.len()];
    m.mat_slots = marks.clone();
    let src = [(m, None)];
    assert_eq!(
        edit::apply(&src, &[], Some(&look(PAINT_BITS)))
            .unwrap()
            .mat_slots,
        marks
    );
    for id in [64, 127, u16::MAX] {
        assert!(edit::apply(&src, &[], Some(&look(id)))
            .unwrap_err()
            .message
            .contains("no face"));
        let base = OnlyLook {
            paint: None,
            others: vec![id, id],
        };
        assert_eq!(
            edit::apply(&src, &[], Some(&base)).unwrap().mat_slots,
            marks
        );
    }
}

#[test]
fn a_selection_step_does_not_disable_the_final_look_filter() {
    let choose = steps(Act::Faces(Pick::All));
    let out = edit::apply(&[(sheet(), None)], &choose[..1], Some(&look(1))).unwrap();
    out.validate().unwrap();
    assert_eq!(out.indices.len(), 1);
    assert_eq!(out.mat_slots, [0x8001]);
    assert_eq!(out.positions.len(), 3);
}

#[test]
fn only_uses_the_looks_left_after_the_last_paint() {
    let of = [(sheet(), None)];
    let paint = steps(Act::Paint(3));
    let err = edit::apply(&of, &paint, Some(&look(1))).unwrap_err();
    assert!(err.message.contains("no face"));
    let out = edit::apply(&of, &paint, Some(&look(3))).unwrap();
    out.validate().unwrap();
    let mut tags = out.mat_slots;
    tags.sort_unstable();
    assert_eq!(tags, [0x0043, 0x8003]);
}

#[test]
fn only_filters_all_sources_and_the_base_look() {
    let mut right = sheet();
    for p in &mut right.positions {
        p[0] += 2.;
    }
    let of = [(sheet(), Some(5)), (right, Some(1))];
    for (only, expected, x) in [
        (look(5), 5, 0.),
        (
            OnlyLook {
                paint: None,
                others: vec![5],
            },
            1,
            2.,
        ),
    ] {
        let out = edit::apply(&of, &[], Some(&only)).unwrap();
        out.validate().unwrap();
        assert_eq!(out.indices.len(), 2);
        assert!(out.mat_slots.iter().all(|s| s & PAINT_BITS == expected));
        assert_eq!(out.bounds(), ([x, 0., 0.], [x + 1., 1., 0.]));
    }
    let err = edit::apply(&of, &[], Some(&look(7))).unwrap_err();
    assert!(err.message.contains("no face"));
}
