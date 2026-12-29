//! Local selection is defined over polygon faces, live corners and undirected edges.
use reze_geom::edit;
use reze_ops::edit::{Act, EditStep, Pick};
use reze_types::MeshData;
use std::collections::BTreeSet;

fn run(m: &MeshData, actions: Vec<Act>) -> Result<MeshData, String> {
    let steps: Vec<_> = actions.into_iter().map(|act| EditStep { act, line: 7, file: None }).collect();
    edit::apply(&[(m.clone(), None)], &steps, None).map_err(|e| e.message)
}

fn grid(n: u32) -> MeshData {
    let mut m = MeshData::default();
    for y in 0..=n {
        for x in 0..=n {
            m.positions.push([x as f32, y as f32, 0.0]);
            if x < n && y < n {
                let a = y * (n + 1) + x;
                m.indices.extend([[a, a + 1, a + n + 2], [a + n + 2, a + n + 1, a]]);
                // Keep each square a distinct polygon, with a mark at the center.
                let tag = if x == n / 2 && y == n / 2 { 64 } else { 0 };
                m.mat_slots.extend([tag + 1 + ((x + y) % 2) as u16; 2]);
            }
        }
    }
    m
}

fn marked(bit: u8) -> Pick {
    Pick::Marked { name: "dot".into(), bit }
}

fn mark(bit: u8) -> Act {
    Act::Mark { name: "dot".into(), bit }
}

fn move_up() -> Act {
    Act::Move { by: [0., 0., 0.25], soft: 0. }
}

fn cells(m: &MeshData, mut steps: Vec<Act>) -> BTreeSet<(i32, i32)> {
    steps.push(Act::Paint(37));
    let out = run(m, steps).unwrap();
    out.indices
        .iter()
        .zip(&out.mat_slots)
        .filter_map(|(t, s)| {
            let at = |k| t.iter().map(|&i| out.positions[i as usize][k]).sum::<f32>() as i32 / 3;
            (s & 63 == 37).then(|| (at(0), at(1)))
        })
        .collect()
}

#[test]
fn invalid_mark_read_cannot_alias_a_real_mark() {
    let m = grid(1);
    for bit in [16, 10, 15, 25, 32, 255] {
        let err = run(&m, vec![Act::Faces(marked(bit))]).expect_err("invalid mark matched a real face");
        assert!(err.contains(&format!("line 7: faces: mark bit {bit}")), "{err}");
    }
}

#[test]
fn invalid_mark_write_cannot_change_paint_or_other_marks() {
    let m = grid(1);
    for bit in [10, 15, 16, 25, 32, 255] {
        let err = run(&m, vec![Act::Faces(Pick::All), mark(bit)]).expect_err("invalid mark accepted");
        assert!(err.contains(&format!("line 7: mark: mark bit {bit}")), "{err}");
    }
}

#[test]
fn all_ten_marks_keep_the_low_paint_bits() {
    let mut acts = vec![Act::Faces(Pick::All)];
    for bit in 0..10 {
        acts.extend([mark(bit), Act::Faces(marked(bit))]);
    }
    let out = run(&grid(1), acts).unwrap();
    assert_eq!(out.mat_slots, vec![0xffc1; 2]);
}

#[test]
fn face_growth_crosses_corners_and_shrink_is_its_dual() {
    let m = grid(9);
    let region = |r: i32| (4 - r..=4 + r).flat_map(|x| (4 - r..=4 + r).map(move |y| (x, y))).collect::<BTreeSet<_>>();
    let grown = |times| Pick::Grow { of: marked(0).into(), times };
    for r in [0, 1, 2, 4, 37] {
        assert_eq!(cells(&m, vec![Act::Faces(grown(r))]), region(r.min(4) as i32));
    }
    assert_eq!(cells(&m, vec![Act::Faces(Pick::Shrink { of: grown(3).into(), times: 2 })]), region(1));
    assert_eq!(cells(&m, vec![Act::Faces(marked(0)), Act::Points(Pick::Picked), Act::Faces(Pick::Picked)]), region(1));
}

#[test]
fn growing_points_walks_edges_and_ignores_unused_vertices() {
    let mut m = grid(6);
    m.positions.push([100., 100., 0.]);
    let ball = |x| Pick::InBall { at: [x, x, 0.], r: 0.1 };
    let err = run(&m, vec![Act::Points(ball(100.))]).unwrap_err();
    assert!(err.contains("nearest point") && err.contains("(6.000, 6.000, 0.000)"), "{err}");
    let out = run(&m, vec![Act::Points(Pick::Grow { of: ball(3.).into(), times: 2 }), move_up()]).unwrap();
    for [x, y, z] in out.positions {
        assert_eq!(z > 0., (x - 3.).abs() + (y - 3.).abs() <= 2.);
    }
}

fn wheel(n: u32, hub: bool) -> MeshData {
    let mut m = MeshData::default();
    for i in 0..n {
        let (s, c) = (std::f32::consts::TAU * i as f32 / n as f32).sin_cos();
        m.positions.push([c, s, 0.]);
        let j = (i + 1) % n;
        if hub {
            m.indices.push([n, i, j]);
            m.mat_slots.push((1 + i % 2) as u16);
        } else {
            m.indices.extend([[i, j, j + n], [j + n, i + n, i]]);
        }
    }
    if hub {
        m.positions.push([0., 0., 0.]);
    } else {
        for i in 0..n as usize {
            let [x, y, _] = m.positions[i];
            m.positions.push([x, y, 2.]);
        }
    }
    m
}

fn every(of: Pick, n: u32) -> Act {
    Act::Edges(Pick::Every { of: of.into(), n })
}

#[test]
fn sparsely_chosen_rim_keeps_ring_spacing_at_a_dense_hub() {
    let n = 256;
    let out = run(&wheel(n, true), vec![every(Pick::Open, 4), move_up()]).unwrap();
    let mut moved = BTreeSet::new();
    for [x, y, z] in out.positions {
        if x == 0. && y == 0. {
            assert_eq!(z, 0.);
        } else if z > 0. {
            let i = (y.atan2(x) * n as f32 / std::f32::consts::TAU).round() as i32;
            moved.insert(i.rem_euclid(n as i32));
        }
    }
    assert_eq!(moved.len(), 128);
    for i in 0..n as i32 {
        assert_eq!(moved.contains(&i), moved.contains(&((i + 4) % n as i32)));
        assert!(!moved.contains(&i) || !moved.contains(&((i + 2) % n as i32)));
    }
}

#[test]
fn parallel_edges_use_shared_faces_and_report_the_ring_length() {
    let m = wheel(12, false);
    let err = run(&m, vec![every(Pick::Longer(1.5), 5)]).unwrap_err();
    assert!(err.contains("closed ring of 12 edges") && err.contains("2, 3, 4, 6"), "{err}");
    let out = run(&m, vec![every(Pick::Longer(1.5), 3), move_up()]).unwrap();
    let mut columns = BTreeSet::new();
    for [x, y, z] in out.positions {
        if z == 0.25 || z == 2.25 {
            columns.insert((x.to_bits(), y.to_bits()));
        }
    }
    assert_eq!(columns.len(), 4);
}

#[test]
fn alternate_grid_faces_form_a_checkerboard() {
    let out = cells(&grid(7), vec![Act::Faces(Pick::Every { of: Pick::All.into(), n: 2 })]);
    assert_eq!(out.len(), 25);
    assert!(out.iter().all(|&(x, y)| (x + y) % 2 == 0));
}

#[test]
fn row_spacing_starts_at_an_end_even_when_the_middle_edge_comes_first() {
    let mut m = grid(7);
    // Put the second bottom edge first in the mesh. Counting outwards from
    // that edge would miss both ends of this seven-edge row.
    m.indices.rotate_left(2);
    m.mat_slots.rotate_left(2);
    let row = Pick::InBox { min: [0., 0., 0.], max: [7., 0., 0.] };
    let out = run(&m, vec![every(row, 3), move_up()]).unwrap();
    let moved: BTreeSet<i32> = out.positions.iter().filter_map(|&[x, y, z]| {
        if z == 0. {
            return None;
        }
        assert_eq!([y, z], [0., 0.25]);
        Some(x as i32)
    }).collect();
    assert_eq!(moved, BTreeSet::from([0, 1, 3, 4, 6, 7]));
}

#[test]
fn maximum_growth_stays_on_the_seed_component() {
    let mut m = grid(7);
    // Removing column 4 separates the center mark from columns 5 and 6.
    for row in (0..7).rev() {
        let i = 2 * (row * 7 + 4);
        m.indices.drain(i..i + 2);
        m.mat_slots.drain(i..i + 2);
    }
    let grown = Pick::Grow { of: marked(0).into(), times: u32::MAX };
    let shrunk = Pick::Shrink { of: grown.clone().into(), times: u32::MAX };
    let left: BTreeSet<_> = (0..4).flat_map(|x| (0..7).map(move |y| (x, y))).collect();
    assert_eq!(cells(&m, vec![Act::Faces(grown)]), left);
    assert_eq!(cells(&m, vec![Act::Faces(shrunk)]), left);
}
