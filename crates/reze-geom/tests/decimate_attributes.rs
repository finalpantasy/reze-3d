use reze_geom::{
    modify::{apply, is_watertight},
    ops::merge_meshes,
};
use reze_ops::Modifier;
use reze_types::{MeshData, RezeResult};

fn reduce(m: &MeshData, ratio: f64) -> RezeResult<MeshData> {
    apply(
        m,
        None,
        &Modifier::Decimate {
            ratio: Some(ratio),
            triangles: None,
        },
        &mut vec![],
    )
}

fn panel(n: u32, materials: bool, paint: bool) -> MeshData {
    let mut m = MeshData::default();
    for side in [0, 1] {
        let start = m.positions.len() as u32;
        let slot = if materials && side == 1 { 7 } else { 3 };
        for j in 0..=n {
            for i in 0..=n {
                let u = (i + side * n) as f32 / (2 * n) as f32;
                let v = j as f32 / n as f32;
                m.positions.push([u * 2. - 1., v, 0.]);
                m.normals.push([0., 0., 1.]);
                m.uvs.push([u, v]);
                if paint {
                    m.colors
                        .push([u, v, 0.25, if side == 0 { 0.375 } else { 0.75 }]);
                }
                if i < n && j < n {
                    let a = start + j * (n + 1) + i;
                    m.indices
                        .extend([[a, a + 1, a + n + 1], [a + 1, a + n + 2, a + n + 1]]);
                    m.mat_slots.extend([slot; 2]);
                }
            }
        }
    }
    m.validate().unwrap();
    m
}

fn check_panel(m: &MeshData, materials: bool, paint: bool) {
    m.validate().unwrap();
    assert_eq!(m.mat_slots.len(), m.indices.len());
    assert_eq!(m.colors.len(), if paint { m.positions.len() } else { 0 });
    let mut area = [0.; 2];
    for (tri, &slot) in m.indices.iter().zip(&m.mat_slots) {
        let [a, b, c] = tri.map(|i| m.positions[i as usize]);
        let side = usize::from(a[0] + b[0] + c[0] > 0.);
        area[side] += ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])) * 0.5;
        assert_eq!(slot, if materials && side == 1 { 7 } else { 3 });
        for &i in tri {
            let i = i as usize;
            let [x, y, _] = m.positions[i];
            assert!(
                if side == 0 { x <= 0. } else { x >= 0. },
                "crossed the seam"
            );
            let uv = [(x + 1.) * 0.5, y];
            assert_eq!(m.uvs[i], uv);
            if paint {
                assert_eq!(
                    m.colors[i],
                    [uv[0], uv[1], 0.25, if side == 0 { 0.375 } else { 0.75 }]
                );
            }
        }
    }
    assert_eq!(area, [1., 1.]);
}

#[test]
fn keeping_all_faces_keeps_paint_and_materials() {
    let m = panel(2, true, true);
    let out = reduce(&m, 1.).unwrap();
    assert_eq!(out.indices.len(), m.indices.len());
    check_panel(&out, true, true);
}

#[test]
fn a_reduced_surface_keeps_an_alpha_only_seam() {
    let m = panel(16, false, true);
    let out = reduce(&m, 0.5).unwrap();
    assert!(out.indices.len() <= m.indices.len() * 3 / 4);
    check_panel(&out, false, true);
}

#[test]
fn a_material_seam_survives_without_vertex_paint() {
    let m = panel(16, true, false);
    let out = reduce(&m, 0.5).unwrap();
    assert!(out.indices.len() <= m.indices.len() * 3 / 4);
    check_panel(&out, true, false);
}

#[test]
fn invalid_colors_are_reported_before_decimation() {
    let mut m = panel(4, false, true);
    m.colors.pop();
    assert!(reduce(&m, 0.5).unwrap_err().message.contains("color"));
    let mut m = panel(4, false, true);
    m.colors[2][3] = f32::NAN;
    assert!(reduce(&m, 0.5).unwrap_err().message.contains("color"));
}

#[test]
fn invalid_references_are_reported_before_decimation() {
    let mut m = panel(4, false, false);
    m.indices[3][2] = u32::MAX;
    assert!(reduce(&m, 0.5).unwrap_err().message.contains("triangle 3"));
}

#[test]
fn a_weld_that_would_erase_a_painted_face_is_refused() {
    let mut m = panel(4, false, true);
    m.positions[1] = m.positions[0];
    m.positions[1][0] += 5e-6;
    assert!(reduce(&m, 0.5).unwrap_err().message.contains("paint"));
}

fn torus(x: f32, slot: u16) -> MeshData {
    let mut m = MeshData::default();
    let (n, r) = (24, 16);
    for i in 0..n {
        let u = i as f32 / n as f32;
        let (s, c) = (u * std::f32::consts::TAU).sin_cos();
        for j in 0..r {
            let v = j as f32 / r as f32;
            let (t, w) = (v * std::f32::consts::TAU).sin_cos();
            m.positions
                .push([x + (1. + 0.2 * w) * c, (1. + 0.2 * w) * s, 0.2 * t]);
            m.normals.push([c * w, s * w, t]);
            m.uvs.push([u, v]);
            m.colors.push([u, v, 0.25, slot as f32 / 8.]);
            let (a, b, c, d) = (
                i * r + j,
                i * r + (j + 1) % r,
                ((i + 1) % n) * r + j,
                ((i + 1) % n) * r + (j + 1) % r,
            );
            m.indices.extend([[a, c, b], [b, c, d]]);
            m.mat_slots.extend([slot; 2]);
        }
    }
    m.closed = true;
    m
}
#[test]
fn disconnected_painted_bodies_keep_their_own_materials() {
    let m = merge_meshes(&[torus(-4., 3), torus(4., 7)]).unwrap();
    m.validate().unwrap();
    let out = reduce(&m, 0.4).unwrap();
    assert!(out.indices.len() < m.indices.len() * 3 / 4);
    out.validate().unwrap();
    assert!(is_watertight(&out));
    assert!(out.mat_slots.contains(&3) && out.mat_slots.contains(&7));
    assert_eq!(out.colors.len(), out.positions.len());
    for (t, &slot) in out.indices.iter().zip(&out.mat_slots) {
        for &i in t {
            let i = i as usize;
            assert_eq!(slot, if out.positions[i][0] < 0. { 3 } else { 7 });
            let [u, v] = out.uvs[i];
            assert_eq!(out.colors[i], [u, v, 0.25, slot as f32 / 8.]);
        }
    }
}
#[test]
fn aggressive_reduction_does_not_flatten_or_erase_a_solid() {
    for panels in [1, 6] {
        let mut m = torus(0., 3);
        for (t, slot) in m.mat_slots.iter_mut().enumerate() {
            *slot = (t * panels / m.indices.len()) as u16 + 1;
        }
        for ratio in [0.001, 0.01, 0.025] {
            let out = reduce(&m, ratio).unwrap();
            out.validate().unwrap();
            assert!(out.closed && is_watertight(&out) && out.signed_volume() > 0.);
            assert!(out.indices.len() < m.indices.len());
        }
    }
}

#[test]
fn missing_material_assignments_are_not_filled_with_another_look() {
    let mut m = panel(4, true, false);
    m.mat_slots.pop();
    assert!(reduce(&m, 0.5).unwrap_err().message.contains("material"));
}

#[test]
fn a_closed_body_stays_marked_closed_after_simplification() {
    let m = torus(0., 3);
    let out = reduce(&m, 0.5).unwrap();
    assert!(out.closed && is_watertight(&out));
    out.validate().unwrap();
}

#[test]
fn a_single_face_material_does_not_disappear_from_a_remaining_piece() {
    let mut m = torus(0., 3);
    m.mat_slots[0] = 7;
    for ratio in [0.2, 0.025, 0.001] {
        let mut warnings = Vec::new();
        let op = Modifier::Decimate {
            ratio: Some(ratio),
            triangles: None,
        };
        let out = apply(&m, None, &op, &mut warnings).unwrap();
        out.validate().unwrap();
        assert!(out.closed && is_watertight(&out));
        assert!(out.mat_slots.contains(&3) && out.mat_slots.contains(&7));
        assert!(
            warnings.iter().any(|w| w.contains("material slot 7")),
            "{warnings:?}"
        );
    }
}

#[test]
fn cleanup_cannot_silently_remove_a_small_body_sharing_the_same_material() {
    let mut small = torus(0., 3);
    for p in &mut small.positions {
        *p = [4. + p[0] * 0.1, p[1] * 0.1, p[2] * 0.1];
    }
    let m = merge_meshes(&[torus(0., 3), small]).unwrap();
    for ratio in [0.2, 0.1, 0.005] {
        let mut warnings = Vec::new();
        let op = Modifier::Decimate {
            ratio: Some(ratio),
            triangles: None,
        };
        let mut out = apply(&m, None, &op, &mut warnings).unwrap();
        out.validate().unwrap();
        assert!(out.closed && is_watertight(&out));
        out.indices
            .retain(|t| t.iter().all(|&i| out.positions[i as usize][0] > 2.));
        if out.indices.is_empty() {
            assert!(
                warnings
                    .iter()
                    .any(|s| s.contains("left out 1 of 2 loose pieces")),
                "{warnings:?}"
            );
        } else {
            assert!(out.signed_volume() > 0.);
        }
    }
}

#[test]
fn welding_cannot_erase_the_only_triangle_of_a_material() {
    let mut m = panel(4, false, false);
    m.positions[1] = m.positions[0];
    m.positions[1][0] += 5e-6;
    m.mat_slots[0] = 7;
    m.validate().unwrap();
    assert!(reduce(&m, 1.)
        .unwrap_err()
        .message
        .contains("material slot 7"));
}
