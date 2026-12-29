//! `+` and then `bevel`: solids that share a face are rounded as one solid.
use reze_geom::eval_geom_op;
use reze_types::MeshData;
use std::collections::HashMap;

const LOW: &str = "(box(16cm, 10cm, 2cm) |> move(0m, 5cm, 0m))";
const TOP: &str = "(box(16cm, 6cm, 2cm) |> move(0m, 13cm, 0m))";
const ROUND: &str = "((cylinder(8cm, 2cm, 96) |> rotate_x(90deg) |> move(0m, 10cm, -1cm)) |> common(box(1m, 50cm, 1m) |> move(0m, 35cm, 0m)))";
const BEVEL: &str = "|> bevel(2mm, 2)";

/// The meshes of a script, one for each paint.
fn meshes(src: &str) -> Vec<MeshData> {
    let commands = reze_script::compile(src, &[]).unwrap_or_else(|e| panic!("{e}\n{src}"));
    let recipes = commands.iter().filter(|c| c["recipe"]["op"].is_string());
    let made = recipes.map(|c| eval_geom_op(&serde_json::from_value(c["recipe"].clone()).unwrap(), true).unwrap_or_else(|e| panic!("{e:?}\n{src}")).0);
    made.collect()
}
fn mesh(src: &str) -> MeshData {
    let mut all = meshes(src);
    assert_eq!(all.len(), 1, "{src}");
    all.remove(0)
}
fn volume(src: &str) -> f64 {
    meshes(src).iter().map(|m| m.signed_volume()).sum()
}
/// How many separate closed surfaces there are; every edge must have one triangle on each side.
fn shells(m: &MeshData) -> usize {
    let place = |i: u32| m.positions[i as usize].map(|x| (x + 0.0).to_bits());
    let mut sides = HashMap::new();
    for (t, tri) in m.indices.iter().enumerate() {
        for k in 0..3 {
            let edge = (place(tri[k]), place(tri[(k + 1) % 3]));
            assert!(sides.insert(edge, t).is_none(), "an edge is run twice the same way");
        }
    }
    let mut seen = vec![false; m.indices.len()];
    let mut count = 0;
    for first in 0..seen.len() {
        count += !seen[first] as usize;
        let mut todo = vec![first];
        while let Some(t) = todo.pop() {
            if !std::mem::replace(&mut seen[t], true) {
                let p = m.indices[t].map(place);
                todo.extend((0..3).map(|k| sides.get(&(p[(k + 1) % 3], p[k])).copied().expect("an edge is open")));
            }
        }
    }
    count
}
fn close(got: f64, want: f64, off: f64) {
    assert!((got - want).abs() <= off * want, "volume {got}, not {want}");
}
/// Corners and edges in the plane y = 10 cm inside its outline, whose four corners are rounded by 2 mm.
fn left_in_plane(m: &MeshData) -> usize {
    let within = |p: [f64; 3], x: f64, z: f64| p[0].abs() < x - 1e-5 && p[2].abs() < z - 1e-5;
    let inside = |p: [f64; 3]| (p[1] - 0.1).abs() < 1e-6 && (within(p, 0.078, 0.01) || within(p, 0.08, 0.008));
    let at = |i: u32| m.positions[i as usize].map(f64::from);
    let points = m.positions.iter().filter(|p| inside(p.map(f64::from))).count();
    let edges = m.indices.iter().flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])]).filter(|&(a, b)| {
        let (a, b) = (at(a), at(b));
        (a[1] - b[1]).abs() < 1e-6 && inside([0, 1, 2].map(|k| (a[k] + b[k]) / 2.0))
    });
    points + edges.count()
}

#[test]
fn a_box_on_a_box_is_one_box() {
    let m = mesh(&format!("show ({LOW} + {TOP}) {BEVEL}"));
    assert_eq!((shells(&m), left_in_plane(&m)), (1, 0));
    close(m.signed_volume(), volume(&format!("show box(16cm, 16cm, 2cm) {BEVEL}")), 1e-4);
}

#[test]
fn a_half_round_on_a_box_is_one_body() {
    let m = mesh(&format!("show {LOW} + {ROUND} {BEVEL}"));
    assert_eq!((shells(&m), left_in_plane(&m)), (1, 0));
    // the front stays flat across the plane: no groove
    let front = |p: &&[f32; 3]| (p[1] - 0.1).abs() < 0.004 && p[0].abs() < 0.07;
    assert!(m.positions.iter().filter(front).all(|p| (p[2].abs() - 0.01).abs() < 1e-6));
    let plain = volume(&format!("show {LOW} + {ROUND}"));
    close(plain, volume(&format!("show {LOW}")) + volume(&format!("show {ROUND}")), 1e-5);
    assert!(m.signed_volume() < plain && m.signed_volume() > 0.97 * plain);
}

/// The order, a longer row, a loop and thirds that no number holds exactly make no difference.
#[test]
fn any_row_of_flush_boxes_is_one() {
    let whole = volume(&format!("show box(16cm, 16cm, 2cm) {BEVEL}"));
    for src in [
        format!("show ({TOP} + {LOW}) {BEVEL}"),
        format!("show (for i in 0..4: box(16cm, 4cm, 2cm) |> move(0m, i*4cm + 2cm, 0m)) {BEVEL}"),
        format!("show (for i in 0..3: box(16cm, 16cm/3, 2cm) |> move(0m, i*16cm/3 + 8cm/3, 0m)) {BEVEL}"),
        format!("show (for i in 0..7: box(16cm, 16cm/7, 2cm) |> move(0m, i*16cm/7 + 8cm/7, 0m)) {BEVEL}"),
    ] {
        let m = mesh(&src);
        assert_eq!(shells(&m), 1, "{src}");
        close(m.signed_volume(), whole, 1e-4);
    }
}

#[test]
fn turned_solids_join_as_well() {
    let whole = volume(&format!("show box(16cm, 16cm, 2cm) {BEVEL}"));
    for turn in ["rotate_z(37deg)", "rotate_x(12.5deg) |> rotate_y(71deg)", "rotate_y(3deg) |> move(1.3m, 0.7m, -2.1m)"] {
        for src in [format!("show ({LOW} + {TOP}) |> {turn} {BEVEL}"), format!("show ({LOW} |> {turn}) + ({TOP} |> {turn}) {BEVEL}")] {
            let m = mesh(&src);
            assert_eq!(shells(&m), 1, "{src}");
            close(m.signed_volume(), whole, 1e-4);
        }
    }
}

/// A small box on a big one: as if the two were drawn as one outline.
#[test]
fn part_of_a_face_is_enough() {
    let m = mesh(&format!("show ((box(10cm, 2cm, 4cm) |> move(0m, 1cm, 0m)) + (box(4cm, 3cm, 4cm) |> move(-3cm, 3.5cm, 0m))) {BEVEL}"));
    assert_eq!(shells(&m), 1);
    let drawn = volume(&format!("show prism(4cm, 0m, -5cm,0m,0m, 5cm,0m,0m, 5cm,2cm,0m, -1cm,2cm,0m, -1cm,5cm,0m, -5cm,5cm,0m) {BEVEL}"));
    close(m.signed_volume(), drawn, 1e-4);
    // away from every edge of the big face
    let m = mesh(&format!("show ((box(10cm, 2cm, 10cm) |> move(0m, 1cm, 0m)) + (box(4cm, 3cm, 4cm) |> move(0m, 3.5cm, 0m))) {BEVEL}"));
    assert_eq!(shells(&m), 1);
    let under = |p: &&[f32; 3]| (p[1] - 0.02).abs() < 1e-6 && p[0].abs() < 0.0199 && p[2].abs() < 0.0199;
    assert_eq!(m.positions.iter().filter(under).count(), 0);
}

#[test]
fn an_edge_a_point_or_a_gap_leaves_two() {
    let one = volume(&format!("show box(10cm, 10cm, 10cm) {BEVEL}"));
    for at in ["10cm, 10cm, 0m", "10cm, 10cm, 10cm", "10cm, -10cm, 3cm", "0m, 10.001cm, 0m", "0m, 10.0001cm, 0m", "11cm, 0m, 0m"] {
        let m = mesh(&format!("show (box(10cm, 10cm, 10cm) + (box(10cm, 10cm, 10cm) |> move({at}))) {BEVEL}"));
        assert_eq!(shells(&m), 2, "{at}");
        close(m.signed_volume(), 2.0 * one, 1e-6);
    }
}

/// Solids that run into each other are rounded one by one, as before.
#[test]
fn overlapping_solids_stay_as_they_were() {
    let full = "(cylinder(8cm, 2cm, 96) |> rotate_x(90deg) |> move(0m, 10cm, -1cm))";
    let m = mesh(&format!("show ({LOW} + {full}) {BEVEL}"));
    close(m.signed_volume(), volume(&format!("show {LOW} {BEVEL}")) + volume(&format!("show {full} {BEVEL}")), 1e-9);
}

#[test]
fn two_paints_side_by_side_keep_both() {
    let all = meshes(&format!("show (({LOW} |> paint(\"#ff0000\")) + ({TOP} |> paint(\"#0000ff\"))) {BEVEL}"));
    // one mesh for each paint, each from the lowest to the highest point of its own box
    let reach = |m: &MeshData| {
        let y = || m.positions.iter().map(|p| (p[1] * 1000.0).round());
        [y().fold(f32::MAX, f32::min), y().fold(f32::MIN, f32::max)]
    };
    assert_eq!(all.iter().map(reach).collect::<Vec<_>>(), [[0.0, 100.0], [100.0, 160.0]]);
    close(all[0].signed_volume(), volume(&format!("show {LOW} {BEVEL}")), 1e-6);
    close(all[1].signed_volume(), volume(&format!("show {TOP} {BEVEL}")), 1e-6);
}

#[test]
fn the_same_script_gives_the_same_shape() {
    let src = format!("show {LOW} + {ROUND} {BEVEL}");
    let first = mesh(&src);
    for _ in 0..3 {
        let again = mesh(&src);
        assert_eq!((&again.positions, &again.indices), (&first.positions, &first.indices));
    }
}

/// Mirrored copies meet in the middle.
#[test]
fn a_solid_and_its_mirror_image_are_one() {
    let m = mesh(&format!("show ((box(8cm, 16cm, 2cm) |> move(4cm, 8cm, 0m)) |> mirror(\"x\")) {BEVEL}"));
    assert_eq!(shells(&m), 1);
    close(m.signed_volume(), volume(&format!("show box(16cm, 16cm, 2cm) {BEVEL}")), 1e-4);
}
