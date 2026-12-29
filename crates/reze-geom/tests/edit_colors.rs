//! Vertex colors are face-varying, even at a welded position with identical UVs.
use reze_geom::edit;
use reze_ops::edit::{Act, EditStep, OnlyLook, Pick};
use reze_types::MeshData;

fn field([x, y, _]: [f32; 3]) -> [f32; 4] {
    [x, y, 0.125 + 0.25 * (x + y), 0.75 - 0.5 * x + 0.25 * y]
}

fn sheet() -> MeshData {
    let positions = vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
    MeshData {
        colors: positions.iter().copied().map(field).collect(),
        uvs: positions.iter().map(|p| [p[0], p[1]]).collect(),
        positions,
        normals: vec![[0., 0., 1.]; 4],
        indices: vec![[0, 1, 2], [2, 3, 0]],
        mat_slots: vec![0x8041; 2],
        ..Default::default()
    }
}

fn apply(mesh: MeshData, actions: &[Act]) -> MeshData {
    let steps: Vec<_> = actions
        .iter()
        .cloned()
        .map(|act| EditStep {
            line: 1,
            file: None,
            act,
        })
        .collect();
    let out = edit::apply(&[(mesh, None)], &steps, None).unwrap();
    out.validate().unwrap();
    out
}

fn check_field(m: &MeshData) {
    assert_eq!(m.colors.len(), m.positions.len());
    for (&p, &c) in m.positions.iter().zip(&m.colors) {
        for (a, b) in c.into_iter().zip(field(p)) {
            assert!(
                (a - b).abs() < 2e-6,
                "at {p:?}, got {c:?}, expected {:?}",
                field(p)
            );
        }
    }
}

fn cut() -> Act {
    Act::CutPlane {
        at: [0.375, 0., 0.],
        normal: [1., 0., 0.],
    }
}

#[test]
fn split_looks_reindexes_rgba_with_both_uv_sets_and_keeps_marks() {
    let mut m = sheet();
    m.mat_slots[1] = 0x4042;
    m.uvs1 = vec![[0.5, 0.4], [0.8, 0.4], [0.7, 0.6], [0.3, 0.7]];
    m.colors[0] = [-0., 0.25, 0.125, 0.];
    for (paint, t) in [(Some(2), 1), (None, 0)] {
        let look = OnlyLook {
            paint,
            others: vec![2],
        };
        let out = edit::apply(&[(m.clone(), None)], &[], Some(&look)).unwrap();
        out.validate().unwrap();
        assert_eq!(out.mat_slots, [m.mat_slots[t]]);
        assert_eq!(out.indices, [[0, 1, 2]]);
        assert_eq!(out.colors.len(), 3);
        for (i, v) in m.indices[t].map(|v| v as usize).into_iter().enumerate() {
            assert_eq!(out.positions[i], m.positions[v]);
            assert_eq!(out.uvs[i], m.uvs[v]);
            assert_eq!(out.uvs1[i], m.uvs1[v]);
            assert_eq!(
                out.colors[i].map(f32::to_bits),
                m.colors[v].map(f32::to_bits)
            );
        }
    }
}

#[test]
fn split_looks_handles_high_marks_missing_slots_and_out_of_range_ids() {
    let mut m = sheet();
    m.mat_slots = vec![u16::MAX];
    m.normals.clear();
    m.uvs.truncate(1);
    m.uvs[0] = [0.25, 0.75];
    let keep =
        |paint, others| edit::apply(&[(m.clone(), None)], &[], Some(&OnlyLook { paint, others }));
    let marked = keep(Some(63), vec![63]).unwrap();
    assert_eq!(marked.mat_slots, [u16::MAX]);
    assert_eq!(marked.colors, &m.colors[..3]);
    let rest = keep(None, vec![63, 63, 64, u16::MAX]).unwrap();
    assert_eq!(rest.mat_slots, [0]);
    assert_eq!(rest.indices, [[0, 1, 2]]);
    assert_eq!(rest.normals, [[0., 1., 0.]; 3]);
    assert_eq!(rest.uvs, [[0.; 2], [0.; 2], [0.25, 0.75]]);
    assert_eq!(rest.colors, [m.colors[2], m.colors[3], m.colors[0]]);
    let all = keep(None, vec![64, u16::MAX]).unwrap();
    assert_eq!(all.indices, m.indices);
    assert_eq!(all.colors, m.colors);
    assert_eq!(all.mat_slots, [u16::MAX, 0]);
    for missing in [
        keep(Some(64), vec![]),
        keep(Some(u16::MAX), vec![]),
        keep(None, vec![0, 63]),
    ] {
        assert!(missing.unwrap_err().message.contains("no face"));
    }
}

#[test]
fn initial_weld_refuses_to_discard_a_painted_triangle() {
    let mut m = sheet();
    m.positions[1] = [0.000001, 0., 0.];
    let error = edit::apply(&[(m, None)], &[], None).expect_err("one painted triangle vanished");
    assert!(error.message.contains("initial weld") && error.message.contains("color"));
}

#[test]
fn automatic_cleanup_keeps_painted_slivers_with_distinct_corners() {
    let mut m = sheet();
    m.positions[1] = [0.5, 0.49999997, 0.];
    let edited = apply(m.clone(), &[]);
    assert_eq!(edited.indices.len(), 2);
    assert!(edited.colors.contains(&m.colors[1]));
}

#[test]
fn affine_paint_keeps_quad_selection_after_reprojection() {
    let m = apply(
        sheet(),
        &[
            Act::Faces(Pick::Sided(4)),
            Act::Texture {
                paint: 7,
                per_meter: 3.,
            },
        ],
    );
    check_field(&m);
    assert_eq!(m.mat_slots, [0x8047; 2]);
    assert!(m.uvs.contains(&[3., 3.]));
    let split = edit::apply(
        &[(m, None)],
        &[],
        Some(&OnlyLook {
            paint: Some(7),
            others: vec![],
        }),
    )
    .unwrap();
    assert_eq!(split.colors.len(), 4);
    check_field(&split);
}

#[test]
fn knife_interpolates_rgba_with_or_without_uv1() {
    for second in [false, true] {
        let mut m = sheet();
        if second {
            m.uvs1 = m.uvs.iter().map(|u| [1. - u[0], u[1] * 0.5]).collect();
        }
        let m = apply(m, &[Act::Faces(Pick::All), cut()]);
        assert!(m.indices.len() > 2);
        check_field(&m);
        assert_eq!(m.uvs1.is_empty(), !second);
        for (u, p) in m.uvs1.iter().zip(&m.positions) {
            assert_eq!(*u, [1. - p[0], p[1] * 0.5]);
        }
    }
}

#[test]
fn alpha_seam_at_equal_positions_and_uvs_survives_motion_and_cut() {
    let mut m = sheet();
    for v in [2, 0] {
        m.positions.push(m.positions[v]);
        m.uvs.push(m.uvs[v]);
        m.normals.push(m.normals[v]);
    }
    m.indices[1] = [4, 3, 5];
    let low = [0.5, 0., 0.25, 0.];
    let high = [0.5, 0., 0.25, 1.];
    m.colors = vec![low, low, low, high, high, high];
    let m = apply(
        m,
        &[
            Act::Faces(Pick::All),
            Act::Move {
                by: [0., 0., 2.],
                soft: 0.,
            },
            cut(),
        ],
    );
    assert_eq!(m.colors.len(), m.positions.len());
    for t in &m.indices {
        let side = t
            .iter()
            .map(|&v| {
                let [x, y, z] = m.positions[v as usize];
                assert_eq!(z, 2.);
                y - x
            })
            .sum::<f32>();
        let expected = if side > 0. { high } else { low };
        for &i in t {
            assert_eq!(m.colors[i as usize], expected);
        }
    }
    assert_eq!(
        m.positions
            .iter()
            .filter(|p| **p == [0.375, 0.375, 2.])
            .count(),
        2
    );
}

#[test]
fn non_affine_paint_keeps_the_original_diagonal() {
    for triangles in [[[0, 1, 2], [2, 3, 0]], [[0, 1, 3], [1, 2, 3]]] {
        let mut m = sheet();
        m.indices = triangles.to_vec();
        m.colors[2][3] = 0.;
        let out = apply(m.clone(), &[Act::Faces(Pick::All), Act::Paint(4)]);
        assert_eq!(out.colors.len(), 4);
        let corners = |mesh: &MeshData| {
            let mut all: Vec<_> = mesh
                .indices
                .iter()
                .map(|t| {
                    let mut c = t.map(|i| {
                        (
                            mesh.positions[i as usize].map(f32::to_bits),
                            mesh.colors[i as usize].map(f32::to_bits),
                        )
                    });
                    c.sort();
                    c
                })
                .collect();
            all.sort();
            all
        };
        assert_eq!(corners(&m), corners(&out));
    }
}

#[test]
fn a_painted_interior_vertex_survives_flat_face_recovery() {
    let mut m = sheet();
    m.positions.push([0.375, 0.5, 0.]);
    m.uvs.push([0.375, 0.5]);
    m.normals.push([0., 0., 1.]);
    m.colors.push([1., 0., 0., 0.]);
    m.indices = vec![[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]];
    m.mat_slots = vec![0; 4];
    let out = apply(m, &[]);
    let center = out
        .positions
        .iter()
        .position(|p| *p == [0.375, 0.5, 0.])
        .unwrap();
    assert_eq!(out.colors[center], [1., 0., 0., 0.]);
}

#[test]
fn newly_created_inset_corners_follow_the_paint_plane() {
    let out = apply(
        sheet(),
        &[
            Act::Faces(Pick::All),
            Act::Inset {
                width: 0.125,
                each: false,
            },
        ],
    );
    assert!(out.positions.len() > 4);
    check_field(&out);
}

#[test]
fn extrusion_extends_edge_colors_without_texture_drift() {
    let out = apply(
        sheet(),
        &[
            Act::Faces(Pick::All),
            Act::Extrude {
                by: 2.,
                taper: None,
                each: false,
            },
        ],
    );
    assert!(out.positions.iter().any(|p| p[2] == 2.));
    assert!(out.positions.iter().any(|p| p[2] == 0.));
    check_field(&out);
}

#[test]
fn subdivision_averages_edges_and_face_centers_including_alpha() {
    let out = apply(sheet(), &[Act::Subdivide(1)]);
    assert!(out.positions.contains(&[0.5, 0.5, 0.]));
    assert!(out.positions.contains(&[0.5, 0., 0.]));
    check_field(&out);
}

#[test]
fn mixed_inputs_only_pad_unpainted_vertices_with_white() {
    let mut bare = sheet();
    bare.colors.clear();
    for p in &mut bare.positions {
        p[0] += 3.;
    }
    for swap in [false, true] {
        let mut inputs = [(sheet(), Some(3)), (bare.clone(), Some(5))];
        if swap {
            inputs.reverse();
        }
        let out = edit::apply(&inputs, &[], None).unwrap();
        out.validate().unwrap();
        assert_eq!(out.colors.len(), 8);
        for (&p, &c) in out.positions.iter().zip(&out.colors) {
            assert_eq!(c, if p[0] >= 3. { [1.; 4] } else { field(p) });
        }
    }
}

#[test]
fn bare_edits_and_splits_do_not_create_a_color_channel() {
    let mut bare = sheet();
    bare.colors.clear();
    let out = apply(bare, &[Act::Faces(Pick::Sided(4)), Act::Paint(3), cut()]);
    assert!(out.colors.is_empty());
    let look = OnlyLook {
        paint: Some(3),
        others: vec![],
    };
    let only = edit::apply(&[(out, None)], &[], Some(&look)).unwrap();
    assert!(only.colors.is_empty());
}

#[test]
fn malformed_paint_is_rejected_before_either_edit_path() {
    let look = OnlyLook {
        paint: Some(1),
        others: vec![],
    };
    for only in [None, Some(&look)] {
        for i in 0..6 {
            let mut m = sheet();
            match i {
                0 => {
                    m.colors.pop();
                }
                1 => m.colors.push([1.; 4]),
                2 => m.colors[1][3] = f32::NAN,
                3 => m.colors[2][0] = -0.01,
                4 => m.colors[2][1] = 1.01,
                _ => m.colors[0][2] = f32::INFINITY,
            }
            let error = edit::apply(&[(m, None)], &[], only).unwrap_err();
            assert!(error.message.contains("color"), "{}", error.message);
        }
    }
}

#[test]
fn color_does_not_relax_uv1_restrictions() {
    let mut m = sheet();
    m.uvs1 = m.uvs.clone();
    let step = EditStep {
        line: 1,
        file: None,
        act: Act::Subdivide(1),
    };
    let error = edit::apply(&[(m, None)], &[step], None).unwrap_err();
    assert!(error.message.contains("TEXCOORD_1"));
}

#[test]
fn swept_walls_and_poked_faces_follow_the_source_paint() {
    let sweep = Act::ExtrudeAlong {
        points: vec![[0.5, 0.5, 1.], [0.5, 0.5, 2.]],
        end: 1.,
    };
    let swept = apply(sheet(), &[Act::Faces(Pick::All), sweep]);
    assert!(swept.positions.contains(&[1., 1., 2.]));
    check_field(&swept);
    let poked = apply(sheet(), &[Act::Faces(Pick::All), Act::Poke(0.5)]);
    assert!(poked.positions.contains(&[0.5, 0.5, 0.5]));
    check_field(&poked);
}

fn sealed_box(m: MeshData) -> MeshData {
    apply(
        m,
        &[
            Act::Faces(Pick::All),
            Act::Extrude {
                by: 1.,
                taper: None,
                each: false,
            },
            Act::Edges(Pick::Open),
            Act::Fill,
        ],
    )
}

#[test]
fn filled_cap_uses_the_border_gradient() {
    let m = sealed_box(sheet());
    assert_eq!(m.indices.len(), 12);
    assert_eq!(
        m.indices
            .iter()
            .filter(|t| t.iter().all(|&i| m.positions[i as usize][2] == 0.))
            .count(),
        2
    );
    check_field(&m);
}

#[test]
fn bevel_preserves_constant_paint_on_the_rounded_patches_and_strips() {
    let mut m = sheet();
    let color = [0.25, 0.75, 0.5, 0.125];
    m.colors.fill(color);
    let out = apply(
        sealed_box(m),
        &[
            Act::Edges(Pick::All),
            Act::Bevel {
                width: 0.125,
                steps: 3,
            },
        ],
    );
    assert!(out.indices.len() > 12);
    assert_eq!(out.colors, vec![color; out.positions.len()]);
}

#[test]
fn bridge_keeps_the_color_of_each_end_in_both_selection_modes() {
    let mut top = sheet();
    let mut bottom = sheet();
    let a = [0.25, 0., 0.5, 0.];
    let b = [0., 0.75, 0.5, 1.];
    for p in &mut top.positions {
        p[2] = 2.;
    }
    top.colors.fill(a);
    bottom.colors.fill(b);
    bottom.indices.iter_mut().for_each(|t| t.swap(0, 1));
    bottom.normals.fill([0., 0., -1.]);
    for (choose, n) in [(Act::Edges(Pick::Open), 12), (Act::Faces(Pick::All), 8)] {
        let steps = [choose, Act::Bridge].map(|act| EditStep {
            line: 1,
            file: None,
            act,
        });
        let out =
            edit::apply(&[(bottom.clone(), None), (top.clone(), None)], &steps, None).unwrap();
        out.validate().unwrap();
        assert_eq!(out.indices.len(), n);
        assert_eq!(out.colors.len(), out.positions.len());
        for (p, &c) in out.positions.iter().zip(&out.colors) {
            assert_eq!(c, if p[2] == 2. { a } else { b });
        }
    }
}

#[test]
fn dissolve_allows_a_shared_gradient_but_refuses_a_saddle() {
    let mut m = sheet();
    m.mat_slots[1] = 2;
    let acts = [Act::Faces(Pick::All), Act::Dissolve];
    check_field(&apply(m.clone(), &acts));
    m.colors[2][3] = 0.;
    let steps = acts.map(|act| EditStep {
        line: 33,
        file: None,
        act,
    });
    let err = edit::apply(&[(m, None)], &steps, None).unwrap_err();
    assert!(
        err.message.contains("line 33: dissolve") && err.message.contains("vertex colors"),
        "{}",
        err.message
    );
}

#[test]
fn dissolve_never_swallows_a_one_ulp_shared_corner_seam() {
    let mut m = sheet();
    m.positions.push(m.positions[0]);
    m.normals.push(m.normals[0]);
    m.uvs.push(m.uvs[0]);
    let mut color = m.colors[0];
    color[3] = f32::from_bits(color[3].to_bits() + 1);
    m.colors.push(color);
    m.indices[1][2] = 4;
    let auto = apply(m.clone(), &[]);
    assert!(auto.colors.contains(&color) && auto.colors.contains(&m.colors[0]));
    let steps = [Act::Faces(Pick::All), Act::Dissolve].map(|act| EditStep {
        line: 1,
        file: None,
        act,
    });
    let err = edit::apply(&[(m, None)], &steps, None).unwrap_err();
    assert!(err.message.contains("vertex colors"), "{}", err.message);
}
