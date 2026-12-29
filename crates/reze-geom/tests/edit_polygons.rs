//! Public mesh edits should accept large translations and reject invalid topology safely.
use reze_geom::edit;
use reze_types::MeshData;

fn sheet(x: f32) -> MeshData {
    MeshData {
        positions: vec![[x, 0., 0.], [x, 2., 0.], [x, 2., 1.], [x, 0., 1.]],
        normals: vec![[1., 0., 0.]; 4],
        uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        indices: vec![[0, 1, 2], [2, 3, 0]],
        mat_slots: vec![0x8041; 2],
        ..Default::default()
    }
}

fn translated(x: f32) {
    let mut input = sheet(x);
    // Duplicate both ends of the shared edge as happens on import.
    input.positions.extend_from_within(..3);
    input.normals.extend_from_within(..3);
    input.uvs.extend_from_within(..3);
    input.indices[1] = [6, 3, 4];
    input.validate().unwrap();
    let out = edit::apply(&[(input, None)], &[], None).unwrap();
    out.validate().unwrap();
    assert_eq!(out.positions.len(), 4);
    assert!(out.positions.iter().all(|p| p[0] == x));
    assert_eq!(out.mat_slots, [0x8041; 2]);
    assert!(!out.closed);
}

#[test]
fn weld_at_positive_cell_limit() {
    translated(1e20);
}

#[test]
fn weld_at_negative_cell_limit() {
    translated(-1e20);
}

#[test]
fn a_distant_part_cannot_erase_millimeter_details_during_welding() {
    let mut small = sheet(0.);
    for p in &mut small.positions {
        p[1] *= 0.001;
        p[2] *= 0.001;
    }
    let mut far = sheet(5000.);
    far.mat_slots.fill(2);
    for channels in 0..3 {
        if channels == 1 {
            small.colors = vec![[0.25, 0.5, 0.75, 1.]; 4];
        } else if channels == 2 {
            small.colors.clear();
            small.uvs1 = small.uvs.clone();
            far.uvs1 = far.uvs.clone();
        }
        for reverse in [false, true] {
            let mut inputs = [(small.clone(), None), (far.clone(), None)];
            if reverse {
                inputs.reverse();
            }
            let out = edit::apply(&inputs, &[], None).unwrap();
            out.validate().unwrap();
            assert_eq!(out.indices.len(), 4);
            assert_eq!(out.mat_slots.iter().filter(|&&v| v == 0x8041).count(), 2);
            assert_eq!(out.positions.iter().filter(|v| v[0] == 0.).count(), 4);
        }
    }
}

#[test]
fn a_distant_part_does_not_turn_a_narrow_triangle_into_a_sliver() {
    let mut narrow = sheet(0.);
    narrow.positions[2] = [0., 1., 0.00025];
    narrow.indices.truncate(1);
    narrow.mat_slots.truncate(1);
    let alone = edit::apply(&[(narrow.clone(), None)], &[], None).unwrap();
    assert_eq!(alone.indices.len(), 1);
    let both = edit::apply(&[(narrow, None), (sheet(5000.), None)], &[], None).unwrap();
    assert_eq!(both.indices.len(), 3);
}

#[test]
fn a_distant_part_does_not_flatten_a_fold() {
    use reze_ops::edit::{Act, EditStep, Pick};
    let mut folded = sheet(0.);
    folded.positions[2][0] = 0.002;
    let steps = [Act::Faces(Pick::Sided(4)), Act::Paint(3)].map(|act| EditStep { line: 1, file: None, act });
    let out = edit::apply(&[(folded, None), (sheet(5000.), None)], &steps, None).unwrap();
    assert_eq!(out.mat_slots, [0x8041, 0x8041, 0x8043, 0x8043]);
}

#[test]
fn bad_input_index_is_a_diagnostic() {
    for corner in 0..3 {
        let mut input = sheet(0.);
        input.indices[1][corner] = 4;
        let error = edit::apply(&[(input, None)], &[], None).unwrap_err();
        assert!(error.message.contains("triangle 1"), "{error:?}");
        assert!(error.message.contains("vertex 4"), "{error:?}");
    }
}

fn coincident(forward: usize, backward: usize) -> MeshData {
    let mut part = sheet(0.);
    part.indices = vec![[0, 1, 2]; forward];
    part.indices.extend(vec![[2, 1, 0]; backward]);
    part.mat_slots = vec![65; part.indices.len()];
    edit::apply(&[(part, None)], &[], None).unwrap()
}

#[test]
fn closure_requires_matching_multiplicities() {
    for n in 1..=4 {
        assert!(coincident(n, n).closed);
        assert!(!coincident(n, n - 1).closed);
        assert!(!coincident(n - 1, n).closed);
    }
}

#[test]
fn repeated_directions_prevent_joining_from_either_side() {
    for duplicate in 0..=1 {
        let mut input = sheet(0.);
        input.indices.push(input.indices[duplicate]);
        input.mat_slots.push(input.mat_slots[duplicate]);
        let out = edit::apply(&[(input, None)], &[], None).unwrap();
        out.validate().unwrap();
        assert_eq!(out.indices.len(), 3);
        assert_eq!(out.indices[2], out.indices[duplicate]);
        assert!(!out.closed);
    }
}

fn paint_matching(input: MeshData, pick: reze_ops::edit::Pick) -> MeshData {
    use reze_ops::edit::{Act, EditStep};
    let steps = [Act::Faces(pick), Act::Paint(3)].map(|act| EditStep { line: 1, file: None, act });
    let out = edit::apply(&[(input, None)], &steps, None).unwrap();
    out.validate().unwrap();
    out
}

#[test]
fn joined_pair_keeps_first_boundary_side_and_first_corner_samples() {
    use reze_ops::edit::Pick;
    for (rotation, start) in [0, 1, 0].into_iter().enumerate() {
        let mut input = sheet(0.);
        input.uvs[0][1] = -0.;
        input.colors = vec![[0., 0.25, 1., 0.5]; 4];
        input.colors[2][0] = -0.;
        let order = [0, 1, 2, 3].map(|i| (i + start) % 4);
        let expected = order.map(|i| (input.positions[i], input.uvs[i].map(f32::to_bits), input.colors[i].map(f32::to_bits)));
        for i in [0, 2] {
            input.positions.push(input.positions[i]);
            input.normals.push(input.normals[i]);
            input.uvs.push([input.uvs[i][0] + 0.0001, input.uvs[i][1].abs()]);
            input.colors.push(input.colors[i].map(f32::abs));
        }
        input.indices[0].rotate_left(rotation);
        input.indices[1] = [5, 3, 4];
        let out = paint_matching(input, Pick::Sided(4));
        assert_eq!(out.mat_slots, [0x8043; 2]);
        assert_eq!(out.indices, [[0, 1, 2], [0, 2, 3]]);
        for (i, (p, uv, color)) in expected.into_iter().enumerate() {
            assert_eq!(out.positions[i], p);
            assert_eq!(out.uvs[i].map(f32::to_bits), uv);
            assert_eq!(out.colors[i].map(f32::to_bits), color);
        }
    }
}

#[test]
fn material_boundaries_and_second_uvs_keep_triangles_independent() {
    use reze_ops::edit::Pick;
    let mut split = sheet(0.);
    split.mat_slots[1] = 0x4042;
    assert_eq!(paint_matching(split, Pick::Sided(3)).mat_slots, [0x8043, 0x4043]);

    let mut mapped = sheet(0.);
    let uv1 = vec![[0., 0.], [0.25, 0.], [1., 0.75], [0., 1.]];
    mapped.uvs1 = uv1.clone();
    let out = paint_matching(mapped, Pick::Sided(3));
    assert_eq!(out.mat_slots, [0x8043; 2]);
    assert_eq!(out.uvs1, uv1);
}

#[test]
fn flat_grid_preserves_cell_order_and_interior_points() {
    use reze_ops::edit::Pick;
    let mut grid = MeshData::default();
    for y in 0..4 {
        for x in 0..4 {
            grid.positions.push([x as f32, y as f32, 0.]);
            grid.normals.push([0., 0., 1.]);
            grid.uvs.push([x as f32, y as f32]);
            if x < 3 && y < 3 {
                let i = 4 * y + x;
                grid.indices.extend([[i, i + 1, i + 5], [i + 5, i + 4, i]]);
                grid.mat_slots.extend([65; 2]);
            }
        }
    }
    let out = paint_matching(grid, Pick::Sided(4));
    assert_eq!(out.positions.len(), 16);
    assert_eq!(out.mat_slots, [67; 18]);
    for (cell, tris) in out.indices.chunks_exact(2).enumerate() {
        let x = (cell % 3) as f32;
        let y = (cell / 3) as f32;
        let corners = |t: [u32; 3]| t.map(|v| out.uvs[v as usize]);
        assert_eq!(corners(tris[0]), [[x, y], [x + 1., y], [x + 1., y + 1.]]);
        assert_eq!(corners(tris[1]), [[x, y], [x + 1., y + 1.], [x, y + 1.]]);
    }
}

#[test]
fn recovering_a_flat_face_must_not_erase_an_interior_uv_sample() {
    use reze_ops::edit::Pick;
    for rim in [
        vec![[0., 0.], [1., 0.], [0.5, 1.]],
        vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
    ] {
        let sides = rim.len() as u32;
        for reverse in [false, true] {
            for sample in [[0.5, 0.5], [0.5, 0.75], [0.25, 0.5]] {
                let mut uv = rim.clone();
                uv.push([0.5, 0.5]);
                let mut m = MeshData {
                    positions: uv.iter().map(|&[x, y]| [x, y, 0.]).collect(),
                    normals: vec![[0., 0., 1.]; uv.len()],
                    uvs: uv,
                    indices: (0..sides).map(|i| [i, (i + 1) % sides, sides]).collect(),
                    mat_slots: vec![0; sides as usize],
                    ..Default::default()
                };
                m.uvs[sides as usize] = sample;
                if reverse {
                    m.indices.reverse();
                }
                let out = paint_matching(m, Pick::All);
                assert!(out.mat_slots.iter().all(|&slot| slot == 3));
                if sample == [0.5, 0.5] {
                    // A regular planar cap still recovers its original outline.
                    assert_eq!(out.indices.len(), sides as usize - 2);
                } else {
                    let center = out.positions.iter().position(|&p| p == [0.5, 0.5, 0.]).expect("lost center sample");
                    assert_eq!(out.uvs[center], sample);
                    assert_eq!(out.indices.len(), sides as usize);
                    assert!(out.indices.iter().all(|t| t.contains(&(center as u32))));
                }
            }
        }
    }
}

#[test]
fn a_non_affine_hexagon_keeps_its_authored_triangles() {
    use reze_ops::edit::Pick;
    let rim = [[1., 0.], [0.5, 1.], [-0.5, 1.], [-1., 0.], [-0.5, -1.], [0.5, -1.]];
    for fan in [true, false] {
        for reverse in [true, false] {
            let mut m = MeshData {
                positions: rim.iter().map(|&[x, y]| [x, y, 0.]).collect(),
                normals: vec![[0., 0., 1.]; 6],
                uvs: rim.to_vec(),
                indices: if fan {
                    vec![[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 5]]
                } else {
                    vec![[1, 2, 3], [3, 4, 5], [5, 0, 1], [1, 3, 5]]
                },
                mat_slots: vec![0; 4],
                ..Default::default()
            };
            m.uvs[0][1] += 0.25;
            if reverse {
                m.indices.reverse();
            }
            let pick = if fan { Pick::Sided(6) } else { Pick::All };
            let out = paint_matching(m.clone(), pick);
            assert_eq!(out.mat_slots, [3; 4]);
            // Vertex numbers may change. Matching corners and triangles imply
            // the same interpolation anywhere on the patch.
            for t in &out.indices {
                let mut ids = t.map(|v| {
                    let i = m.positions.iter().position(|&p| p == out.positions[v as usize]).unwrap();
                    assert_eq!(m.uvs[i], out.uvs[v as usize]);
                    i as u32
                });
                ids.sort_unstable();
                assert!(m.indices.iter().copied().any(|mut original| {
                    original.sort_unstable();
                    original == ids
                }), "unexpected triangle {ids:?}");
            }
        }
    }
}

#[test]
fn rebuilding_a_frame_preserves_its_hole() {
    use reze_ops::edit::Pick;
    let uv = vec![[0., 0.], [3., 0.], [3., 3.], [0., 3.], [1., 1.], [2., 1.], [2., 2.], [1., 2.]];
    let mut frame = MeshData {
        positions: uv.iter().map(|&[x, y]| [x, y, 0.]).collect(),
        normals: vec![[0., 0., 1.]; 8],
        uvs: uv,
        mat_slots: vec![1; 8],
        ..Default::default()
    };
    for i in 0..4 {
        let j = (i + 1) % 4;
        frame.indices.extend([[i, j, j + 4], [j + 4, i + 4, i]]);
    }
    let out = paint_matching(frame, Pick::Bigger(7.5));
    assert_eq!(out.mat_slots, [3; 8]);
    let mut twice_area = 0.;
    for t in out.indices {
        let [a, b, c] = t.map(|i| out.positions[i as usize]);
        let side = |p: [f32; 3], q: [f32; 3], r: [f32; 3]| {
            (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
        };
        let center = [1.5, 1.5, 0.];
        assert!(side(a, b, center) < 0. || side(b, c, center) < 0. || side(c, a, center) < 0.);
        twice_area += side(a, b, c);
    }
    assert_eq!(twice_area, 16.);
}

#[test]
fn first_and_later_samples_keep_bitwise_seams_even_with_unused_points() {
    // The same triangle, changing just one corner sample at a time, then
    // repeating each variant. Exercise both dense and sparse point ids.
    for skip in [0, 64] {
        let mut part = MeshData::default();
        for i in 0..skip {
            part.positions.push([0., -1. - i as f32, 0.]);
            part.uvs.push([0.; 2]);
            part.uvs1.push([0.; 2]);
            part.colors.push([1.; 4]);
        }
        let order = [0, 1, 2, 3, 3, 1, 0, 2];
        for sample in order {
            let i = part.positions.len() as u32;
            part.indices.push([i, i + 1, i + 2]);
            part.mat_slots.push(1);
            part.positions.extend_from_slice(&sheet(0.).positions[..3]);
            let zero = |k| if k == sample { -0. } else { 0. };
            part.uvs.extend([[zero(1), 0.], [1., 0.], [1., 1.]]);
            part.uvs1.extend([[0., zero(2)], [1., 0.], [1., 1.]]);
            part.colors.extend([[0., 1., zero(3), 1.], [1.; 4], [1.; 4]]);
        }
        part.normals = vec![[1., 0., 0.]; part.positions.len()];
        part.validate().unwrap();
        let out = edit::apply(&[(part, None)], &[], None).unwrap();
        out.validate().unwrap();
        assert_eq!(out.positions.len(), 6);
        assert_eq!(out.indices.len(), order.len());
        for (t, sample) in out.indices.iter().zip(order) {
            let i = t[0] as usize;
            assert_eq!(*t, out.indices[sample]);
            assert_eq!(out.uvs[i][0].is_sign_negative(), sample == 1);
            assert_eq!(out.uvs1[i][1].is_sign_negative(), sample == 2);
            assert_eq!(out.colors[i][2].is_sign_negative(), sample == 3);
        }
    }
}

#[test]
fn straight_edge_cleanup_is_local_to_each_imported_part() {
    let mut parts = Vec::new();
    for i in 0..12 {
        let mut m = sheet(i as f32);
        m.positions.push([i as f32, 1., 0.]);
        m.normals.push([1., 0., 0.]);
        m.uvs.push([0.5, 0.]);
        m.indices = vec![[0, 4, 2], [4, 1, 2], [2, 3, 0]];
        m.mat_slots = vec![0x8041; 3];
        if i % 2 != 0 {
            // Vertex 4 is the second corner along the outline.
            m.colors = m.positions.iter().map(|p| [p[1] * 0.5, 0., 0.25, 1.]).collect();
        }
        parts.push((m, Some(i)));
    }
    let out = edit::apply(&parts, &[], None).unwrap();
    out.validate().unwrap();
    assert_eq!(out.positions.len(), 4 * parts.len());
    assert_eq!(out.indices.len(), 2 * parts.len());
    for (k, (t, &slot)) in out.indices.iter().zip(&out.mat_slots).enumerate() {
        assert_eq!(slot, 0x8040 | (k / 2) as u16);
        for &v in t {
            let [x, y, _] = out.positions[v as usize];
            assert_eq!(x, (k / 2) as f32);
            assert_ne!(y, 1.);
            let color = if k / 2 % 2 == 0 { [1.; 4] } else { [y * 0.5, 0., 0.25, 1.] };
            assert_eq!(out.colors[v as usize], color);
        }
    }
}
