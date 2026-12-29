//! A modifier moves welded points, but color and alpha can differ on either side of a seam.
use reze_geom::{eval_geom_op, modify};
use reze_ops::{GeomOp, LatticeMove, Modifier};
use reze_types::{MeshData, RezeResult};

fn paint([u, v]: [f32; 2], slot: u16) -> [f32; 4] {
    [
        u,
        v,
        1.0 - u,
        if slot == 2 { v * 0.5 } else { 1.0 - u * 0.25 },
    ]
}

// Same positions and both UVs along the diagonal. Only alpha separates the two sheets.
fn sheet() -> MeshData {
    let uvs = vec![[0., 0.], [1., 1.], [1., 0.], [0., 0.], [0., 1.], [1., 1.]];
    MeshData {
        positions: uvs.iter().map(|&[u, v]| [u - 0.5, 0.125, v]).collect(),
        normals: vec![[0., 1., 0.]; 6],
        uvs1: uvs.iter().map(|&[u, v]| [0.25 * u, 1.0 - v]).collect(),
        colors: uvs
            .iter()
            .enumerate()
            .map(|(i, &uv)| paint(uv, if i < 3 { 2 } else { 5 }))
            .collect(),
        uvs,
        indices: vec![[0, 1, 2], [3, 4, 5]],
        mat_slots: vec![2, 5],
        ..MeshData::default()
    }
}

fn stand_upright(m: &mut MeshData) {
    for p in &mut m.positions {
        *p = [p[0], p[2] - 0.5, p[1]];
    }
    m.normals.fill([0., 0., 1.]);
    for t in &mut m.indices {
        t.swap(1, 2);
    }
}

fn target(vertical: bool) -> Box<GeomOp> {
    let mut m = sheet();
    for p in &mut m.positions {
        *p = [p[0] * 4.0, 0.0, (p[2] - 0.5) * 4.0];
    }
    if vertical {
        stand_upright(&mut m);
    }
    m.colors.fill([0.875; 4]);
    Box::new(GeomOp::RawMesh { mesh: m })
}

fn run(base: MeshData, with: Modifier) -> MeshData {
    let inner = Box::new(GeomOp::RawMesh { mesh: base });
    let (m, warnings) = eval_geom_op(&GeomOp::Modify { inner, with }, false).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    m.validate().unwrap();
    m
}

fn direct(base: &MeshData, with: Modifier) -> RezeResult<MeshData> {
    modify::apply(base, None, &with, &mut vec![])
}

fn smooth() -> Modifier {
    Modifier::Smooth {
        strength: 0.125,
        times: 2,
    }
}

fn displace(size: f64) -> Modifier {
    Modifier::Displace {
        amount: 0.02.into(),
        size: size.into(),
        seed: 37,
    }
}

fn path(on_ground: bool) -> Modifier {
    Modifier::BendAlong {
        points: vec![
            [0., 0., 0.].map(Into::into),
            [0.125, 0., 1.].map(Into::into),
        ],
        on: on_ground.then(|| target(false)),
        banks: None,
    }
}

fn check(m: &MeshData, refined: bool) {
    assert_eq!(m.colors.len(), m.positions.len());
    assert_eq!(m.uvs1.len(), m.positions.len());
    assert_eq!(m.mat_slots.len(), m.indices.len());
    assert!(m.mat_slots.contains(&2) && m.mat_slots.contains(&5));
    let mut mid = false;
    for (tri, &slot) in m.indices.iter().zip(&m.mat_slots) {
        for i in tri.map(|i| i as usize) {
            let [u, v] = m.uvs[i];
            assert_eq!(m.colors[i], paint([u, v], slot));
            assert_eq!(m.uvs1[i], [0.25 * u, 1.0 - v]);
            mid |= u == 0.5 && v == 0.5;
        }
    }
    if refined {
        assert!(m.indices.len() > 2 && mid);
    }
}

#[test]
fn smoothing_preserves_both_sides_of_alpha_only_seams() {
    let m = run(sheet(), smooth());
    check(&m, false);
    assert_eq!(m.positions.len(), 6);
    assert_ne!(m.positions, sheet().positions);
    assert_eq!(m.positions[0], m.positions[3]);
    assert_eq!(m.positions[1], m.positions[5]);
}

#[test]
fn displace_interpolates_alpha_per_side() {
    check(&run(sheet(), displace(0.875)), true);
}

#[test]
fn lattice_pulls_move_points_without_moving_paint_between_faces() {
    let m = run(
        sheet(),
        Modifier::Lattice {
            divisions: [2; 3],
            moves: vec![LatticeMove {
                at: [1, 0, 1],
                by: [0., 0.25, 0.].map(Into::into),
            }],
            bounds: None,
        },
    );
    check(&m, true);
    assert!(m.positions.iter().any(|p| p[1] > 0.25));
}

#[test]
fn shrinkwrap_keeps_the_detail_paint_instead_of_the_target_paint() {
    check(
        &run(
            sheet(),
            Modifier::Shrinkwrap {
                onto: target(false),
                offset: 0.01.into(),
            },
        ),
        true,
    );
}

#[test]
fn wrap_on_keeps_the_detail_paint_after_splitting() {
    let mut base = sheet();
    stand_upright(&mut base);
    check(
        &run(
            base,
            Modifier::WrapOn {
                onto: target(true),
                from: [0., 0., 1.],
            },
        ),
        true,
    );
}

#[test]
fn bending_along_a_path_preserves_paint() {
    check(&run(sheet(), path(false)), true);
}

#[test]
fn laying_on_a_body_preserves_paint() {
    check(&run(sheet(), path(true)), true);
}

#[test]
fn matching_colors_can_share_a_vertex_but_one_ulp_of_alpha_must_survive() {
    let mut base = sheet();
    base.uvs1.clear();
    base.colors.fill([0.5; 4]);
    let alpha = f32::from_bits(0.5_f32.to_bits() + 1);
    base.colors[3][3] = alpha;
    let m = run(base, smooth());
    assert_eq!(m.positions.len(), 5);
    assert!(m.uvs1.is_empty());
    assert_ne!(m.indices[0][0], m.indices[1][0]);
    assert_eq!(m.indices[0][1], m.indices[1][2]);
    assert_eq!(m.colors[m.indices[1][0] as usize][3], alpha);
}

#[test]
fn split_crease_normals_keep_the_source_color() {
    let mut base = sheet();
    base.indices[1] = [0, 4, 1];
    base.positions[4] = [-0.5, 1.125, 0.0];
    base.colors[0][3] = 0.125;
    let m = run(
        base.clone(),
        Modifier::Smooth {
            strength: 0.,
            times: 1,
        },
    );
    assert_eq!(m.colors.len(), 6);
    assert_ne!(m.indices[0][0], m.indices[1][0]);
    for (tri, src) in m.indices.iter().zip(&base.indices) {
        assert_eq!(
            tri.map(|i| m.colors[i as usize]),
            src.map(|i| base.colors[i as usize])
        );
    }
}

#[test]
fn no_paint_does_not_create_a_color_channel_or_extra_vertices() {
    let mut base = sheet();
    base.colors.clear();
    let m = run(base, smooth());
    assert!(m.colors.is_empty());
    assert_eq!(m.positions.len(), 4);
    assert_eq!(m.indices, [[0, 1, 2], [0, 3, 1]]);
    assert_eq!(m.mat_slots, [2, 5]);
}

#[test]
fn paint_does_not_require_normals_uvs_or_materials_on_the_input() {
    let mut base = sheet();
    base.uvs1.clear();
    base.uvs.clear();
    base.normals.clear();
    base.mat_slots.clear();
    let m = direct(&base, smooth()).unwrap();
    m.validate().unwrap();
    assert_eq!(m.colors, base.colors);
    assert_eq!(m.uvs, [[0.; 2]; 6]);
    assert_eq!(m.mat_slots, [0; 2]);
}

#[test]
fn malformed_colors_are_refused_before_a_split_can_hide_the_wrong_length() {
    let mut base = sheet();
    base.colors.extend([[1.; 4]; 2]);
    // Splitting just the two long diagonals would give exactly eight positions.
    assert!(direct(&base, displace(4.5))
        .unwrap_err()
        .to_string()
        .contains("color"));
    base.colors.truncate(5);
    assert!(direct(&base, smooth())
        .unwrap_err()
        .to_string()
        .contains("color"));
}

#[test]
fn invalid_samples_including_unused_vertices_are_refused() {
    let mut base = sheet();
    base.indices.pop();
    base.mat_slots.pop();
    for bad in [f32::NAN, f32::INFINITY, -0.1, 1.01] {
        base.colors[4][3] = bad;
        let err = direct(&base, smooth()).unwrap_err().to_string();
        assert!(err.contains("color") && err.contains('4'), "{err}");
    }
}

#[test]
fn a_weld_must_not_discard_a_painted_triangle() {
    let mut base = sheet();
    base.uvs1.clear();
    base.positions[2] = base.positions[0];
    base.positions[2][0] += 0.000005;
    for op in [smooth(), displace(8.)] {
        let err = direct(&base, op).unwrap_err().to_string();
        assert!(err.contains("weld") && err.contains("paint"), "{err}");
    }
}

#[test]
fn the_uv1_weld_guard_still_applies_without_paint() {
    let mut base = sheet();
    base.colors.clear();
    base.positions[2] = base.positions[0];
    assert!(direct(&base, smooth())
        .unwrap_err()
        .to_string()
        .contains("TEXCOORD_1"));
}

#[test]
fn wrapping_around_a_cylinder_keeps_the_same_paint_as_one_sided_wrapping() {
    let mut m = sheet();
    stand_upright(&mut m);
    for p in &mut m.positions {
        p[1] += 0.75;
    }
    let body = GeomOp::Cylinder {
        r: 0.5.into(),
        h: 3.0.into(),
        segs: 32,
    };
    let op = Modifier::WrapOn {
        onto: Box::new(body),
        from: [0.; 3],
    };
    let out = run(m, op);
    check(&out, true);
    assert!(out.positions.iter().any(|p| p[2] > 0.60));
    assert!(out.positions.iter().any(|p| p[2] < 0.40));
}

#[test]
fn repeated_non_primary_samples_share_the_right_seam_variant() {
    let mut m = sheet();
    m.colors.fill([0.; 4]);
    m.colors[3][0] = -0.;
    // Four distinct bit patterns at one point. Revisit the third through
    // both a fresh source index and the same source index.
    for alpha in [0.25, 1., 0.25] {
        let v = m.positions.len() as u32;
        m.positions.push(m.positions[0]);
        m.uvs.push(m.uvs[0]);
        m.uvs1.push(m.uvs1[0]);
        m.normals.push(m.normals[0]);
        m.colors.push([0., 0., 0., alpha]);
        m.indices.push([v, 1, 2]);
        m.mat_slots.push(7);
    }
    m.indices.push([6, 1, 2]);
    m.mat_slots.push(8);
    let out = direct(
        &m,
        Modifier::Smooth {
            strength: 0.,
            times: 0,
        },
    )
    .unwrap();
    out.validate().unwrap();
    assert_eq!(out.positions.len(), 7);
    assert_eq!(out.mat_slots, m.mat_slots);
    for (t, src) in out.indices.iter().zip(&m.indices) {
        assert_eq!(
            t.map(|i| out.colors[i as usize].map(f32::to_bits)),
            src.map(|i| m.colors[i as usize].map(f32::to_bits))
        );
    }
    assert_eq!(out.indices[2], out.indices[4]);
    assert_eq!(out.indices[2], out.indices[5]);
}

#[test]
fn either_uv_can_split_equal_paint() {
    let mut m = sheet();
    m.colors.fill([0.5; 4]);
    m.uvs[3][1] = -0.;
    m.uvs1[5][0] = 0.625;
    let out = run(m.clone(), smooth());
    assert_eq!(out.positions.len(), 6);
    assert_eq!(out.uvs[3][1].to_bits(), (-0.0f32).to_bits());
    assert_eq!(out.uvs1, m.uvs1);
    assert_eq!(out.colors, m.colors);
}

#[test]
fn bare_weld_collapse_keeps_the_surviving_face_material() {
    let mut m = sheet();
    m.colors.clear();
    m.uvs1.clear();
    m.positions[2] = m.positions[1];
    let out = direct(&m, smooth()).unwrap();
    out.validate().unwrap();
    assert_eq!(out.indices, [[0, 1, 2]]);
    assert_eq!(out.mat_slots, [5]);
    assert!(out.colors.is_empty());
}

#[test]
fn bad_vertex_references_are_rejected_before_reading_or_splitting() {
    let mut m = sheet();
    m.indices[1][2] = u32::MAX;
    for op in [smooth(), displace(0.875)] {
        let msg = direct(&m, op).unwrap_err().to_string();
        assert!(
            msg.contains("triangle 1") && msg.contains("bounds"),
            "{msg}"
        );
    }
}

#[test]
fn paint_does_not_change_which_crease_normal_wins() {
    // The small third face contributes to the second normal but not the first.
    // The normal pass rounds those two to the same key at their shared point.
    let mut m = MeshData::default();
    for (i, deg) in [-1.0f32, 1.0, 38.0].into_iter().enumerate() {
        let (s, c) = deg.to_radians().sin_cos();
        let tri = match i {
            0 => [[0.; 3], [0., -c, s], [1., 0., 0.]],
            1 => [[0.; 3], [1., 0., 0.], [0., c, -s]],
            _ => [[0.; 3], [-0.004, 0., 0.], [0., -0.004 * c, 0.004 * s]],
        };
        let start = m.positions.len() as u32;
        m.positions.extend(tri);
        m.normals.extend([[0., s, c]; 3]);
        m.uvs.extend([[0.; 2]; 3]);
        m.colors.extend([[1., 1., 1., 0.25 * i as f32]; 3]);
        m.indices.push([start, start + 1, start + 2]);
    }
    let keep = |m: &MeshData| {
        let op = Modifier::Smooth {
            strength: 0.,
            times: 0,
        };
        modify::apply(m, None, &op, &mut vec![]).unwrap()
    };
    m.validate().unwrap();
    let painted = keep(&m);
    m.colors.clear();
    let bare = keep(&m);
    assert_eq!(bare.indices[0][0], bare.indices[1][0]);
    for (a, b) in bare
        .indices
        .iter()
        .flatten()
        .zip(painted.indices.iter().flatten())
    {
        assert_eq!(
            bare.normals[*a as usize].map(f32::to_bits),
            painted.normals[*b as usize].map(f32::to_bits)
        );
    }
    assert_ne!(painted.indices[0][0], painted.indices[1][0]);
    assert_eq!(painted.colors[painted.indices[1][0] as usize][3], 0.25);
}
