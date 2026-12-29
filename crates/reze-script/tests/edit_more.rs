//! The second set of local edits, from script text to finished mesh: closed stays closed.

use reze_geom::eval_geom_op;
use reze_ops::GeomOp;
use reze_types::MeshData;
use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, TAU};

fn build(src: &str) -> Result<MeshData, String> {
    let commands = reze_script::compile(src, &[])?;
    let mut made = commands.iter().filter(|c| c["op"] == "create_mesh");
    let c = made.next().ok_or("no mesh")?;
    assert!(made.next().is_none(), "more than one mesh: {src}");
    let op: GeomOp = serde_json::from_value(c["recipe"].clone()).map_err(|e| e.to_string())?;
    Ok(eval_geom_op(&op, false).map_err(|e| e.message)?.0)
}

fn error(src: &str, says: &str) {
    match build(src) {
        Err(e) => assert!(e.contains(says), "{e}\nshould say '{says}': {src}"),
        Ok(_) => panic!("should fail: {src}"),
    }
}

/// Edges that are not shared by exactly two triangles running opposite ways.
fn gaps(m: &MeshData) -> usize {
    let mut n: HashMap<([i64; 3], [i64; 3]), [i32; 2]> = HashMap::new();
    for t in &m.indices {
        let p = t.map(|i| m.positions[i as usize].map(|x| (x as f64 * 1e5).round() as i64));
        assert!(p[0] != p[1] && p[1] != p[2] && p[2] != p[0], "triangle without area at {:?}", p);
        for k in 0..3 {
            let (a, b) = (p[k], p[(k + 1) % 3]);
            n.entry(if a < b { (a, b) } else { (b, a) }).or_default()[usize::from(a < b)] += 1;
        }
    }
    n.values().filter(|x| **x != [1, 1]).count()
}

fn closed(src: &str) -> MeshData {
    let m = build(src).unwrap_or_else(|e| panic!("{e}\n{src}"));
    assert_eq!(gaps(&m), 0, "open: {src}");
    m
}

fn volume(src: &str, v: f64) -> MeshData {
    let m = closed(src);
    let got = m.signed_volume();
    assert!((got - v).abs() < 1e-5 * v.abs().max(0.1), "volume {got}, not {v}: {src}");
    m
}

fn top(m: &MeshData, axis: usize) -> f64 {
    m.bounds().1[axis] as f64
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() <= 1e-5 * b.abs().max(1.0), "{a} is not {b}");
}

#[test]
fn subdivide_rounds_and_creases_hold() {
    // one level on a cube: corners go to 5/9, edge middles to 3/4, face middles stay
    let m = closed("show box(2m,2m,2m) |> subdivide(1)");
    assert_eq!(m.indices.len(), 6 * 4 * 2);
    near(top(&m, 1), 1.0);
    let far = m.positions.iter().map(|p| p.map(|x| x.abs() as f64)).filter(|p| p.iter().all(|x| *x > 0.1)).collect::<Vec<_>>();
    assert!(!far.is_empty() && far.iter().flatten().all(|x| (x - 5.0 / 9.0).abs() < 1e-5), "{far:?}");
    // every edge creased: still the same box
    volume("show box(2m,2m,2m) |> edges(sharp()) |> crease_edges() |> subdivide(3)", 8.0);
    // a creased top rim stays flat at full height, the bottom goes round
    let m = closed(r#"show box(2m,2m,2m) |> edges(border("+y")) |> crease_edges(1) |> subdivide(3)"#);
    near(top(&m, 1), 1.0);
    assert!(m.bounds().0[1] > -0.9);
    // more sharpness, more of the box left
    let v = |s: &str| closed(&format!("show box(2m,2m,2m) |> edges(sharp()) |> crease_edges({s}) |> subdivide(3)")).signed_volume();
    let (a, b, c, d) = (v("0"), v("0.3"), v("0.6"), v("1"));
    assert!(a < b && b < c && c < d, "{a} {b} {c} {d}");
    // creases stay with an edge that is cut afterwards
    volume(r#"show box(2m,2m,2m) |> edges(sharp()) |> crease_edges() |> edges(between("+x","+z")) |> loop_cut(3) |> subdivide(2)"#, 8.0);
    // faces with holes, concave faces and seams between parts
    closed(r#"show box(1m,1m,1m) |> faces("+z" or "-z") |> inset(20cm) |> bridge() |> subdivide(2)"#);
    closed("show box(1m,1m,1m) - cylinder(20cm,3m,24) |> subdivide(2)");
    closed("show (box(1m,1m,1m) - (box(60cm,60cm,3m) |> move(40cm,40cm,0m))) |> subdivide(2)");
    closed("show cylinder(50cm,1m,12) |> subdivide(2)");
    error("show box(1m,1m,1m) |> subdivide(9)", "1 to 6");
    error("show box(1m,1m,1m) |> edges(all()) |> crease_edges(2)", "from 0 (round) to 1");
    error("show box(1m,1m,1m) |> crease_edges(1)", "edges");
}

#[test]
fn symmetrize_mirrors_one_side() {
    // a block on the right side comes back on the left
    let side = r#"box(2m,1m,1m) |> faces("+x") |> inset(20cm) |> extrude(50cm)"#;
    let m = volume(&format!(r#"show {side} |> symmetrize("+x")"#), 2.0 + 2.0 * 0.36 * 0.5);
    near(m.bounds().0[0] as f64, -1.5);
    // the plain side wins when it is kept
    volume(&format!(r#"show {side} |> symmetrize("-x")"#), 2.0);
    // off the middle, both ways round
    volume(r#"show box(2m,1m,1m) |> symmetrize("+x", 50cm)"#, 1.0);
    volume(r#"show box(2m,1m,1m) |> symmetrize("-x", 50cm)"#, 3.0);
    // through facets, a hole and a face lying in the middle
    closed(r#"show sphere(1m, 24) |> move(20cm,0m,0m) |> symmetrize("+x")"#);
    closed(r#"show box(1m,1m,1m) - cylinder(20cm,3m,24) |> symmetrize("+z", 10cm)"#);
    let m = volume(r#"show box(1m,1m,1m) |> move(50cm,0m,0m) |> symmetrize("+x")"#, 2.0);
    near(m.bounds().0[0] as f64, -1.0);
    // creases come along
    volume(r#"show box(2m,2m,2m) |> edges(sharp()) |> crease_edges() |> symmetrize("+x") |> subdivide(2)"#, 8.0);
    error(r#"show box(1m,1m,1m) |> symmetrize("+x", 3m)"#, "nothing lies on the side");
}

#[test]
fn spin_makes_elbows_and_springs() {
    // a quarter turn of a 1 x 1 face round an axis 1 m away from its middle (Pappus, by chords)
    let bend = |steps: f64, reach: f64| {
        let a = FRAC_PI_2 / steps;
        // wedge between two frames, per step, for a section from reach - 0.5 to reach + 0.5
        let (lo, hi) = (reach - 0.5, reach + 0.5);
        steps * a.sin() / 2.0 * (hi * hi - lo * lo)
    };
    let m = volume(r#"show box(1m,1m,1m) |> faces("+y") |> spin_sel(1m,50cm,0m, "z", -90deg, 8)"#, 1.0 + bend(8.0, 1.0));
    near(top(&m, 1), 2.0);
    // round the edge of the face itself
    volume(r#"show box(1m,1m,1m) |> faces("+y") |> spin_sel(50cm,50cm,0m, "z", -90deg, 8)"#, 1.0 + bend(8.0, 0.5));
    // a spring: three turns that climb more than the wire is thick
    let m = closed(r#"show box(10cm,10cm,10cm) |> move(1m,0m,0m) |> faces("-z") |> spin_sel(0m,0m,0m, "y", 1080deg, 96, 60cm)"#);
    near(top(&m, 1), 0.65);
    // looks through a hole in the face
    closed(r#"show box(1m,1m,1m) - cylinder(20cm,3m,24) |> faces("+y") |> spin_sel(1m,50cm,0m, "z", -60deg)"#);
    error(r#"show box(1m,1m,1m) |> faces("+y") |> spin_sel(1m,50cm,0m, "z", 90deg)"#, "opposite angle");
    error(r#"show box(1m,1m,1m) |> faces("+y") |> spin_sel(0m,50cm,0m, "z", -90deg)"#, "outside the faces");
    error(r#"show box(10cm,10cm,10cm) |> move(1m,0m,0m) |> faces("-z") |> spin_sel(0m,0m,0m, "y", 720deg, 64, 10cm)"#, "climbs");
}

#[test]
fn extrude_along_a_path() {
    // straight on it equals a plain extrude, with or without a smaller end
    volume(r#"show box(1m,1m,1m) |> faces("+y") |> extrude_along(0m,2m,0m)"#, 2.5);
    let cone = |a: f64, b: f64, h: f64| h * (a * a + a * b + b * b) / 3.0;
    volume(r#"show box(1m,1m,1m) |> faces("+y") |> extrude_along(0m,2m,0m, 0.5)"#, 1.0 + cone(1.0, 0.5, 1.5));
    // a bent handle ends where the path does, square to it
    let m = closed(r#"show box(1m,1m,1m) |> faces("+y") |> inset(40cm) |> extrude_along(0m,1.5m,0m, 1m,2m,0m, 2m,2m,0m)"#);
    assert!((1.99..2.1).contains(&top(&m, 0)), "{}", top(&m, 0));
    // the first point off to one side still leaves the face straight on
    closed(r#"show box(1m,1m,1m) |> faces("+y") |> inset(45cm) |> extrude_along(1m,1.5m,0m, 0.3)"#);
    closed(r#"show cylinder(10cm,50cm,24) |> faces("+y") |> extrude_along(0m,80cm,0m, 40cm,1.2m,20cm)"#);
    error(r#"show box(1m,1m,1m) |> faces("+y") |> extrude_along(0m,70cm,0m, 20cm,70cm,0m)"#, "tightly");
    error(r#"show box(1m,1m,1m) |> faces("+y") |> extrude_along(0m,-2m,0m)"#, "into the body");
}

#[test]
fn round_a_patch_to_a_circle() {
    let ngon = |n: f64, r: f64| n * r * r * (TAU / n).sin() / 2.0;
    // 4 x 4 cells of 10 cm: 16 border points on the circle
    let m = volume(
        r#"show box(1m,1m,1m) |> faces("+y") |> divide(10cm) |> faces(in_box(-20cm,50cm,-20cm, 20cm,50cm,20cm)) |> round_sel(20cm) |> extrude(30cm)"#,
        1.0 + 0.3 * ngon(16.0, 0.2),
    );
    let rim: Vec<f64> = m.positions.iter().filter(|p| p[1] > 0.79).map(|p| (p[0] as f64).hypot(p[2] as f64)).collect();
    assert!(rim.iter().all(|r| *r < 0.2 + 1e-5) && rim.iter().filter(|r| (*r - 0.2).abs() < 1e-5).count() >= 16);
    // a whole square end becomes round, its sides follow
    closed(r#"show box(1m,1m,1m) |> faces("+y") |> divide(25cm) |> round_sel()"#);
    error(r#"show box(1m,1m,1m) |> faces("+y") |> round_sel()"#, "divide");
    // larger than the cells around it allow
    error(
        r#"show box(1m,1m,1m) |> faces("+y") |> divide(10cm) |> faces(in_box(-20cm,50cm,-20cm, 20cm,50cm,20cm)) |> round_sel(45cm)"#,
        "smaller radius",
    );
}

#[test]
fn poke_collapse_smooth() {
    volume(r#"show box(1m,1m,1m) |> faces("+y") |> poke(30cm)"#, 1.1);
    volume("show box(1m,1m,1m) |> faces(all()) |> poke(-30cm)", 0.4);
    error(r#"show box(1m,1m,1m) |> faces("+y") |> stamp_circle(0m,0m,0m, 20cm, 16) |> faces(facing("+y") and not picked()) |> poke(10cm)"#, "corners");
    // the top closes to one point: a pyramid
    volume(r#"show box(1m,1m,1m) |> faces("+y") |> collapse()"#, 1.0 / 3.0);
    // one upright edge gone: a wedge with a triangle as base
    volume(r#"show box(1m,1m,1m) |> edges(between("+x","+z") or between("+x","-z")) |> points(picked() and facing("+y")) |> collapse()"#, 5.0 / 6.0);
    closed("show sphere(1m, 24) |> faces(in_ball(0m,1m,0m, 40cm)) |> collapse()");
    error("show box(1m,1m,1m) |> points(all()) |> collapse()", "whole shape");
    error("show box(1m,1m,1m) |> points(in_ball(50cm,50cm,50cm, 1cm)) |> collapse()", "share an edge");
    let bump = r#"box(1m,1m,1m) |> faces("+y") |> divide(5cm) |> points(highest() and in_ball(0m,50cm,0m, 1cm)) |> move_sel(0m,30cm,0m)"#;
    let (a, b) = (closed(&format!("show {bump}")), closed(&format!("show {bump} |> points(grow(picked(),3)) |> smooth_sel(0.5, 5)")));
    assert!(top(&b, 1) < top(&a, 1) - 0.1 && top(&b, 1) > 0.5, "{}", top(&b, 1));
}

#[test]
fn knife_along_a_path() {
    // a zigzag from side to side: one part of the face can then be raised
    let cut = r#"box(1m,1m,1m) |> faces("+z") |> knife_path(-50cm,0m,0m, 0m,20cm,0m, 50cm,0m,0m)"#;
    volume(&format!("show {cut}"), 1.0);
    let m = volume(&format!(r#"show {cut} |> faces(highest("+z")) |> extrude(10cm)"#), 1.0 + 0.1 * (0.5 - 0.1));
    near(top(&m, 2), 0.6);
    // past the sides, over many facets, and closed on itself
    closed(r#"show cylinder(50cm,1m,48) |> faces("+z", 50deg) |> knife_path(-1m,30cm,0m, 0m,70cm,0m, 1m,30cm,0m)"#);
    volume(r#"show box(1m,1m,1m) |> faces("+z") |> knife_path(0m,0m,0m, 20cm,0m,0m, 0m,20cm,0m, 0m,0m,0m)"#, 1.0);
    error(r#"show box(1m,1m,1m) |> faces("+z") |> knife_path(-50cm,0m,0m, 0m,20cm,0m)"#, "middle of a face");
    error(r#"show box(1m,1m,1m) |> faces("+z") |> knife_path(5m,0m,0m, 6m,0m,0m)"#, "misses");
}

#[test]
fn rules_that_count_and_walk() {
    let side = |r: &str| format!("show cylinder(50cm,1m,24) |> faces({r}) |> extrude_each(5cm)");
    // the 24 sides: every second makes 12 teeth, every third 8
    let base = closed("show cylinder(50cm,1m,24)").signed_volume();
    let tooth = 2.0 * 0.5 * (TAU / 48.0).sin() * 0.05;
    volume(&side("every(sided(4), 2)"), base + 12.0 * tooth);
    volume(&side("every(sided(4), 3)"), base + 8.0 * tooth);
    volume(&side("some_of(sided(4), 0.25, 7)"), base + 6.0 * tooth);
    error(&side("every(sided(4), 5)"), "2, 3, 4, 6, 8, 12");
    error(&side("sided(7)"), "4, 24");
    // a checkerboard of 25 cells
    volume(r#"show box(1m,1m,1m) |> faces("+y") |> divide(20cm) |> faces(every("+y", 2)) |> inset_each(2cm) |> extrude_each(10cm)"#, 1.0 + 13.0 * 0.00256);
    // upright edges stand side by side
    let n = |r: &str| closed(&format!("show cylinder(50cm,1m,24) |> edges({r}) |> loop_cut(0.5)")).indices.len();
    assert_eq!(n("every(longer(90cm), 2)"), n("longer(90cm)"));
    // the ring of upright edges found from one, and a way over the top of a grid
    let one = "longer(90cm) and in_box(49cm,-1m,-1cm, 51cm,1m,1cm)";
    let ring = closed(&format!("show cylinder(50cm,1m,24) |> edges(edge_ring({one})) |> crease_edges() |> subdivide(1)"));
    assert_eq!(gaps(&ring), 0);
    let m = closed(
        r#"show box(1m,1m,1m) |> faces("+y") |> divide(20cm)
        |> faces(edge_path(in_ball(-40cm,50cm,-40cm,1cm), in_ball(40cm,50cm,-40cm,1cm))) |> extrude(10cm)"#,
    );
    near(m.signed_volume(), 1.0 + 0.02);
    closed(r#"show box(1m,1m,1m) |> faces("+y") |> divide(20cm) |> edges(edge_path(in_ball(-50cm,50cm,-50cm,1cm), in_ball(50cm,50cm,50cm,1cm))) |> move_sel(0m,2cm,0m)"#);
}

#[test]
fn the_page_examples_work() {
    let page = include_str!("../../../docs/edit.md");
    let shown: Vec<&str> = page.split('`').filter(|c| c.starts_with("show ") && !c.contains("body")).collect();
    assert!(shown.len() >= 7, "{}", shown.len());
    for src in shown.iter().filter(|s| !s.contains("glass_sel")) {
        closed(src);
    }
}
