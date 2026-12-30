//! Public mesh repair behavior across joins and changes of winding.
use reze_geom::edit;
use reze_ops::edit::{Act, EditStep, Pick};
use reze_types::MeshData;

fn apply(mesh: &MeshData, actions: &[Act]) -> MeshData {
    let steps: Vec<_> = actions
        .iter()
        .cloned()
        .map(|act| EditStep {
            line: 1,
            file: None,
            act,
        })
        .collect();
    let out = edit::apply(&[(mesh.clone(), None)], &steps, None).unwrap();
    out.validate().unwrap();
    out
}

fn quad(m: &mut MeshData, points: [[f32; 3]; 4], slot: u16) {
    let i = m.positions.len() as u32;
    m.positions.extend(points);
    m.uvs.extend([[0., 0.], [1., 0.], [1., 1.], [0., 1.]]);
    m.colors
        .extend([[0.5, 0.25, 0., if slot == 0x8012 { 0.25 } else { 0.75 }]; 4]);
    m.indices.extend([[i, i + 1, i + 2], [i, i + 2, i + 3]]);
    m.mat_slots.extend([slot; 2]);
}

const GAP: f32 = 1. / 1024.;
const JOIN: Act = Act::Weld(1. / 512.);

// Perpendicular sheets. The first sheet supplies the surviving point IDs.
// Its optional extra edge ends midway along the other sheet's border.
fn fold(split: bool) -> MeshData {
    let mut m = MeshData::default();
    let h = if split { 0.5 } else { 1. };
    quad(
        &mut m,
        [[-1., 0., 0.], [0., 0., 0.], [0., h, 0.], [-1., h, 0.]],
        0x4001,
    );
    if split {
        quad(
            &mut m,
            [[-1., h, 0.], [0., h, 0.], [0., 1., 0.], [-1., 1., 0.]],
            0x4002,
        );
    }
    quad(
        &mut m,
        [[GAP, 0., 0.], [GAP, 0., 1.], [GAP, 1., 1.], [GAP, 1., 0.]],
        0x8012,
    );
    m
}

fn seam(x: f32) -> Act {
    Act::Edges(Pick::InBox {
        min: [x as f64, 0., 0.],
        max: [x as f64, 1., 0.],
    })
}

fn check_fold(split: bool, first: f64, second: f64) {
    let m = fold(split);
    let sub = Act::Subdivide(2);
    let sharp = first.max(second);
    let control = apply(&m, &[JOIN, seam(0.), Act::Crease(sharp), sub.clone()]);
    let smooth = apply(&m, &[JOIN, sub.clone()]);
    assert_ne!(control.positions, smooth.positions);
    assert!(control.colors.iter().any(|c| c[3] == 0.25));
    assert!(control.colors.iter().any(|c| c[3] == 0.75));
    assert!(control.mat_slots.contains(&0x8012) && control.mat_slots.contains(&0x4001));
    let out = apply(
        &m,
        &[
            seam(0.),
            Act::Crease(first),
            seam(GAP),
            Act::Crease(second),
            JOIN,
            sub,
        ],
    );
    assert!(
        out.positions == control.positions,
        "welding changed the crease ({first}, {second}, split={split})"
    );
    assert_eq!(out, control);
}

#[test]
fn weld_carries_sharp_edges_from_replaced_points() {
    check_fold(false, 0., 1.);
}

#[test]
fn weld_keeps_fractional_sharpness() {
    check_fold(false, 0., 0.45);
}

#[test]
fn weld_keeps_the_stronger_of_two_coincident_creases() {
    check_fold(false, 0.15, 0.75);
    check_fold(false, 0.75, 0.15);
}

#[test]
fn a_creased_border_passes_its_sharpness_to_both_halves() {
    check_fold(true, 0., 1.);
    check_fold(true, 0.25, 0.8);
}

#[test]
fn splitting_a_border_does_not_soften_existing_short_creases() {
    check_fold(true, 0.95, 0.2);
}

#[test]
fn a_partial_border_keeps_its_own_strength_after_two_welds() {
    // The long side contributes 0.4 everywhere. Of the three shorter
    // segments, only the first (0.9, unmarked, 0.125) should override it.
    let segment = |y| {
        Act::Edges(Pick::InBall {
            at: [0., y, 0.],
            r: 0.01,
        })
    };
    for order in 0..8 {
        let mut m = MeshData::default();
        let mut long = [[GAP, 0., 0.], [GAP, 0., 1.], [GAP, 1., 1.], [GAP, 1., 0.]];
        let mut spans = [(0., 0.25), (0.25, 0.75), (0.75, 1.)];
        if order & 1 != 0 {
            spans.reverse();
        }
        if order & 2 != 0 {
            long.reverse();
        }
        if order & 4 != 0 {
            quad(&mut m, long, 0x8012);
        }
        for (a, b) in spans {
            let mut short = [[-1., a, 0.], [0., a, 0.], [0., b, 0.], [-1., b, 0.]];
            if order & 2 != 0 {
                short.reverse();
            }
            quad(&mut m, short, 0x4001);
        }
        if order & 4 == 0 {
            quad(&mut m, long, 0x8012);
        }
        let repaired = apply(
            &m,
            &[
                segment(0.125),
                Act::Crease(0.9),
                segment(0.875),
                Act::Crease(0.125),
                seam(GAP),
                Act::Crease(0.4),
                JOIN,
                JOIN,
                Act::Subdivide(2),
            ],
        );
        let expected = apply(
            &m,
            &[
                JOIN,
                JOIN,
                segment(0.125),
                Act::Crease(0.9),
                segment(0.5),
                Act::Crease(0.4),
                segment(0.875),
                Act::Crease(0.4),
                Act::Subdivide(2),
            ],
        );
        assert_eq!(repaired, expected, "input order {order}");
    }
}

#[test]
fn weld_splits_a_long_border_in_order_on_each_axis() {
    let mut panel = MeshData::default();
    const N: u16 = 64;
    let h = N as f32;
    quad(
        &mut panel,
        [[-1., 0., 0.], [0., 0., 0.], [0., h, 0.], [-1., h, 0.]],
        0x8012,
    );
    // Reverse input order, keeping each short strip a separate face.
    for i in (0..N).rev() {
        let a = i as f32;
        let b = a + 1.;
        quad(
            &mut panel,
            [[0., a, 0.], [1., a, 0.], [1., b, 0.], [0., b, 0.]],
            0x4000 | i,
        );
    }
    for _ in 0..3 {
        let out = apply(&panel, &[JOIN]);
        assert_eq!(out.indices.len(), 3 * N as usize + 1);
        assert_eq!(out, apply(&panel, &[JOIN, JOIN]));
        for i in 1..N {
            let p = panel.positions[(4 * (N - i)) as usize];
            let u = out
                .positions
                .iter()
                .enumerate()
                .find(|&(j, q)| *q == p && out.colors[j][3] == 0.25)
                .unwrap()
                .0;
            assert_eq!(out.uvs[u], [1., i as f32 / h]);
        }
        panel.positions.iter_mut().for_each(|p| p.rotate_left(1));
    }
}

fn tetra(m: &mut MeshData, x: f32, size: f32, reversed: u8) {
    let start = m.positions.len() as u32;
    let b = x + size;
    m.positions
        .extend([[x, x, x], [b, x, x], [x, b, x], [x, x, b]]);
    for (i, mut t) in [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]]
        .into_iter()
        .enumerate()
    {
        if reversed & (1 << i) != 0 {
            t.reverse();
        }
        m.indices.push(t.map(|v| v + start));
        m.mat_slots.push(0x4001 + i as u16);
    }
}

#[test]
fn facing_corrects_every_tetrahedron_winding_and_preserves_corner_data() {
    for mask in 0..16 {
        let mut m = MeshData::default();
        tetra(&mut m, 4., 3., mask);
        m.uvs = vec![[0., 0.], [0., 1.], [1., 1.], [1., 0.]];
        m.uvs1 = vec![[1., 0.], [1., 1.], [0., 1.], [0., 0.]];
        m.colors = (0..4).map(|i| [0., 1., 0., i as f32 / 4.]).collect();
        let out = apply(&m, &[Act::FixFacing]);
        assert!(out.closed);
        assert_eq!(out.signed_volume(), 4.5);
        assert_eq!(out.mat_slots, m.mat_slots);
        for (j, p) in out.positions.iter().enumerate() {
            let i = m.positions.iter().position(|q| q == p).unwrap();
            assert_eq!(out.uvs[j], m.uvs[i]);
            assert_eq!(out.uvs1[j], m.uvs1[i]);
            assert_eq!(out.colors[j], m.colors[i]);
        }
    }
}

#[test]
fn facing_keeps_a_clean_cavity_and_flips_a_separate_inverted_body() {
    let mut m = MeshData::default();
    tetra(&mut m, 0., 12., 0);
    tetra(&mut m, 1., 2., 15);
    tetra(&mut m, 22., 3., 15);
    let out = apply(&m, &[Act::FixFacing]);
    assert!(out.closed);
    assert_eq!(out.signed_volume(), (1728. - 8. + 27.) / 6.);
    assert_eq!(out, apply(&m, &[Act::FixFacing, Act::FixFacing]));
}

#[test]
fn facing_does_not_cross_an_edge_with_three_incident_faces() {
    let m = MeshData {
        positions: vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [0., 0., 1.],
            [0., -1., -1.],
        ],
        indices: vec![[0, 1, 2], [0, 1, 3], [1, 0, 4]],
        ..Default::default()
    };
    assert_eq!(apply(&m, &[Act::FixFacing]), apply(&m, &[]));
}

#[test]
fn welded_lid_keeps_a_flat_top_after_subdivision() {
    let mut m = MeshData::default();
    let points = |y| {
        [
            [-0.5, y, -0.5],
            [0.5, y, -0.5],
            [0.5, y, 0.5],
            [-0.5, y, 0.5],
        ]
    };
    let bottom = points(-0.5);
    let rim = points(0.5);
    quad(&mut m, bottom, 0);
    for i in 0..4 {
        let j = (i + 1) % 4;
        quad(&mut m, [bottom[i], rim[i], rim[j], bottom[j]], 1);
    }
    let top = 0.5 + GAP;
    let mut lid = points(top);
    lid.reverse();
    quad(&mut m, lid, 2);
    let out = apply(
        &m,
        &[
            Act::Edges(Pick::InBox {
                min: [-1., top as f64, -1.],
                max: [1., top as f64, 1.],
            }),
            Act::Crease(1.),
            JOIN,
            Act::Subdivide(2),
        ],
    );
    assert!(out.closed);
    // A single quad splits into sixteen quads. All thirty-two triangles
    // must remain exactly on the original rim plane.
    let flat = out
        .indices
        .iter()
        .filter(|tri| tri.iter().all(|&i| out.positions[i as usize][1] == 0.5))
        .count();
    assert_eq!(flat, 32);
    assert!(out.positions.iter().all(|p| p[1] <= 0.5));
}

#[test]
fn a_border_includes_the_distance_limit_on_rotated_sheets_with_outliers() {
    let d = 2. * GAP;
    for (offset, expected) in [(d.next_down(), 3), (d, 3), (d.next_up(), 2)] {
        let mut m = MeshData::default();
        quad(
            &mut m,
            [[0., 0., 0.], [2., 0., 0.], [2., 1., 0.], [0., 1., 0.]],
            0x8012,
        );
        quad(
            &mut m,
            [
                [1., 0., offset],
                [0.5, -1., offset],
                [1., -2., offset],
                [1.5, -1., offset],
            ],
            1,
        );
        // Force several median splits and make the longest global axis
        // different from the axis of the nearby strips.
        for i in -20..=20 {
            let x = 2. * i as f32;
            let z = if i == 8 { 256. } else { 0. };
            quad(
                &mut m,
                [[x, 4., z], [x + 1., 4., z], [x + 1., 5., z], [x, 5., z]],
                2,
            );
        }
        for _ in 0..3 {
            let out = apply(&m, &[JOIN]);
            assert_eq!(
                out.mat_slots.iter().filter(|&&s| s == 0x8012).count(),
                expected
            );
            assert_eq!(out.indices.len(), m.indices.len() + expected - 2);
            m.positions.iter_mut().for_each(|p| p.rotate_left(1));
        }
    }
}

#[test]
fn only_an_opposite_side_closes_an_edge_for_welding() {
    for opposite in [false, true] {
        let mut m = MeshData::default();
        quad(
            &mut m,
            [[0., 0., 0.], [2., 0., 0.], [2., 1., 0.], [0., 1., 0.]],
            1,
        );
        let mut wall = [[0., 0., 0.], [2., 0., 0.], [2., 0., 1.], [0., 0., 1.]];
        if opposite {
            wall.reverse();
        }
        quad(&mut m, wall, 2);
        quad(
            &mut m,
            [[1., 0., 0.], [0.5, -1., 0.], [1., -2., 0.], [1.5, -1., 0.]],
            3,
        );
        let out = apply(&m, &[JOIN]);
        for slot in [1, 2] {
            assert_eq!(
                out.mat_slots.iter().filter(|&&s| s == slot).count(),
                if opposite { 2 } else { 3 }
            );
        }
        assert_eq!(out.mat_slots.iter().filter(|&&s| s == 3).count(), 2);
    }
}
