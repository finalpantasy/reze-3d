//! Local edits from script text to finished mesh: closed stays closed, sizes are exact.

use reze_geom::eval_geom_op;
use reze_ops::GeomOp;
use reze_types::MeshData;
use std::collections::HashMap;

fn build(src: &str) -> Result<Vec<(String, MeshData)>, String> {
    let commands = reze_script::compile(src, &[])?;
    commands
        .iter()
        .filter(|c| c["op"] == "create_mesh")
        .map(|c| {
            let op: GeomOp = serde_json::from_value(c["recipe"].clone()).map_err(|e| e.to_string())?;
            let closed = c["closed"].as_bool().unwrap_or(true);
            let m = eval_geom_op(&op, closed).map_err(|e| e.message)?.0;
            Ok((c["material_id"].as_str().unwrap_or("").to_string(), m))
        })
        .collect()
}

fn one(src: &str) -> MeshData {
    let mut m = build(src).unwrap_or_else(|e| panic!("{e}\n{src}"));
    assert_eq!(m.len(), 1, "{src}");
    m.remove(0).1
}

fn error(src: &str) -> String {
    match build(src) {
        Err(e) => e,
        Ok(_) => panic!("should fail: {src}"),
    }
}

/// Edges that are not shared by two triangles running opposite ways.
fn gaps<'a>(m: impl IntoIterator<Item = &'a MeshData>) -> usize {
    let mut n: HashMap<([i64; 3], [i64; 3]), i32> = HashMap::new();
    for m in m {
        for t in &m.indices {
            let p = t.map(|i| m.positions[i as usize].map(|x| (x as f64 * 1e5).round() as i64));
            assert!(p[0] != p[1] && p[1] != p[2] && p[2] != p[0], "triangle without area");
            for k in 0..3 {
                let (a, b) = (p[k], p[(k + 1) % 3]);
                *n.entry(if a < b { (a, b) } else { (b, a) }).or_default() += if a < b { 1 } else { -1 };
            }
        }
    }
    n.values().filter(|x| **x != 0).count()
}

fn closed(src: &str) -> MeshData {
    let m = one(src);
    assert_eq!(gaps([&m]), 0, "open: {src}");
    m
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() <= 1e-5 * b.abs().max(1.0), "{a} is not {b}");
}

/// Closed, with this volume.
fn volume(src: &str, v: f64) -> MeshData {
    let m = closed(src);
    let got = m.signed_volume();
    assert!((got - v).abs() < 1e-5 * v.abs().max(0.1), "volume {got}, not {v}: {src}");
    m
}

fn size(m: &MeshData) -> [f64; 3] {
    let (lo, hi) = m.bounds();
    [0, 1, 2].map(|k| (hi[k] - lo[k]) as f64)
}

fn area(m: &MeshData) -> f64 {
    m.indices
        .iter()
        .map(|t| {
            let p = t.map(|i| m.positions[i as usize].map(f64::from));
            let (u, v) = ([0, 1, 2].map(|k| p[1][k] - p[0][k]), [0, 1, 2].map(|k| p[2][k] - p[0][k]));
            let c = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt() / 2.0
        })
        .sum()
}

#[test]
fn inset_and_extrude() {
    // a 1 m cube with a 0.8 x 0.8 block, 0.5 high, on top
    let m = volume(r#"show box(1m,1m,1m) |> faces("+y") |> inset(10cm) |> extrude(50cm)"#, 1.0 + 0.32);
    near(size(&m)[1], 1.5);
    volume(r#"show box(1m,1m,1m) |> faces("+y") |> inset(10cm) |> extrude(-50cm)"#, 1.0 - 0.32);
    // all six sides at once keep an even thickness
    let m = volume("show box(1m,1m,1m) |> faces(all()) |> push(10cm)", 1.2f64.powi(3));
    near(size(&m)[0], 1.2);
    volume("show box(1m,1m,1m) |> faces(all()) |> extrude_each(10cm)", 1.6);
    volume("show box(1m,1m,1m) |> faces(all()) |> inset_each(10cm) |> extrude_each(10cm)", 1.0 + 6.0 * 0.064);
    // two neighboring sides move as one block
    volume(r#"show box(1m,1m,1m) |> faces("+y" or "+x") |> extrude(10cm)"#, 1.1 * 1.1);
    // a tiled face insets like a plain one, even past its tiles
    volume(r#"show box(1m,1m,1m, 5) |> faces("+y") |> inset(5cm) |> extrude(10cm)"#, 1.081);
    volume(r#"show box(1m,1m,1m, 5) |> faces("+y") |> inset(30cm) |> extrude(10cm)"#, 1.016);
}

#[test]
fn taper_and_direction() {
    let frustum = |a: f64, b: f64, h: f64| h * (a * a + a * b + b * b) / 3.0;
    volume(r#"show box(1m,1m,1m) |> faces("+y") |> extrude(1m, 0.5)"#, 1.0 + frustum(1.0, 0.5, 1.0));
    let lean = 1.0 - 2.0 * 10f64.to_radians().tan();
    volume(r#"show box(1m,1m,1m) |> faces("+y") |> extrude(1m, 10deg)"#, 1.0 + frustum(1.0, lean, 1.0));
    let m = volume(r#"show box(1m,1m,1m) |> faces("+y") |> extrude_to(30cm,1m,0m)"#, 2.0);
    near(size(&m)[0], 1.3);
}

#[test]
fn bevel_only_chosen_edges() {
    // quarter round of radius r takes (1 - pi/4) r^2 off each meter of edge
    let cut = |r: f64, n: u32| {
        let a = std::f64::consts::FRAC_PI_2 / n as f64;
        r * r - n as f64 * 0.5 * r * r * a.sin()
    };
    let m = volume(r#"show box(1m,1m,1m) |> edges(between("+y", "+z")) |> bevel_edges(10cm, 8)"#, 1.0 - cut(0.1, 8));
    near(size(&m)[1], 1.0);
    // one step is a flat chamfer: 4 edges, mitered at the corners
    let r = 0.1;
    volume(r#"show box(1m,1m,1m) |> edges(border("+y")) |> bevel_edges(10cm, 1)"#, {
        let (a, b) = (1.0, 1.0 - 2.0 * r);
        1.0 - r + r * (a * a + a * b + b * b) / 3.0
    });
    let m = closed(r#"show box(1m,1m,1m) |> edges(border("+y")) |> bevel_edges(10cm, 4)"#);
    // the bottom keeps its full size: four sharp corners remain
    let low = m.positions.iter().filter(|p| p[1] < -0.499 && p[0].abs() > 0.499 && p[2].abs() > 0.499).count();
    assert!(low >= 4);
    // every edge: same body as the whole-shape bevel
    let a = closed("show box(1m,1m,1m) |> edges(sharp()) |> bevel_edges(10cm, 4)").signed_volume();
    let b = closed("show box(1m,1m,1m) |> bevel(10cm, 4)").signed_volume();
    assert!((a - b).abs() < 1e-4, "{a} {b}");
    // upright edges only, meeting nothing
    volume(
        r#"show box(1m,1m,1m) |> edges(not (border("+y") or border("-y"))) |> bevel_edges(10cm, 8)"#,
        1.0 - 4.0 * cut(0.1, 8),
    );
    // round rims, inner corners, and an edge that stops halfway
    closed(r#"show cylinder(50cm,1m,32) |> edges(border("+y")) |> bevel_edges(5cm, 3)"#);
    closed(r#"show box(2m,50cm,2m) - (box(1m,50cm,3m) |> move(0m,30cm,0m)) |> edges(ridge()) |> bevel_edges(2cm, 2)"#);
    closed("show box(1m,1m,1m) - box(50cm,50cm,2m) |> edges(groove() or ridge()) |> bevel_edges(3cm, 3)");
    closed(r#"show box(1m,1m,1m) |> knife("+x", 20cm) |> edges(between("+y","+z") and in_box(-1m,-1m,-1m, 0m,1m,1m)) |> bevel_edges(5cm, 3)"#);
    let e = error(r#"show box(1m,1m,20cm) |> edges(border("+y")) |> bevel_edges(15cm, 2)"#);
    assert!(e.contains("too wide") && e.contains("0.1"), "{e}");
}

#[test]
fn bridge_makes_a_hole_and_joins_bodies() {
    volume(r#"show box(1m,1m,1m) |> faces("+z" or "-z") |> inset(20cm) |> bridge()"#, 1.0 - 0.36);
    // two boxes joined by a bar with the size of the insets
    volume(
        r#"show box(1m,1m,1m) + (box(1m,1m,1m) |> move(3m,0m,0m))
        |> faces(facing("+x") and in_box(0m,-1m,-1m, 1m,1m,1m) or facing("-x") and in_box(2m,-1m,-1m, 3m,1m,1m))
        |> inset(25cm) |> bridge()"#,
        2.0 + 2.0 * 0.25,
    );
    // open borders with different point counts
    let m = closed(
        r#"show cylinder(50cm,20cm,24) + (cylinder(30cm,20cm,16) |> move(0m,1m,0m))
        |> faces(facing("+y") and in_ball(0m,20cm,0m,1cm) or facing("-y") and in_ball(0m,1m,0m,1cm))
        |> delete() |> edges(open()) |> bridge()"#,
    );
    near(size(&m)[1], 1.2);
}

#[test]
fn knife_keeps_everything() {
    let m = volume(r#"show box(1m,1m,1m) |> knife("+y", 20cm)"#, 1.0);
    assert!(m.indices.len() > 12);
    let m = volume(r#"show box(1m,1m,1m) |> knife("+y", 20cm) |> faces(facing("+x") and in_box(0m,20cm,-1m, 1m,1m,1m)) |> extrude(10cm)"#, 1.03);
    near(size(&m)[0], 1.1);
    volume("show sphere(1m, 24) |> knife(0m,0m,0m, 1,1,0.3)", closed("show sphere(1m, 24)").signed_volume());
    let e = error(r#"show box(1m,1m,1m) |> knife("+y", 2m)"#);
    assert!(e.contains("misses") && e.contains("-0.5"), "{e}");
}

/// The edges a knife leaves chosen do not get in the way of the next one; edges chosen by hand do.
#[test]
fn a_second_knife_cuts_the_whole_shape_too() {
    let m = volume(r#"show box(1m,1m,1m) |> knife("+y", 10cm) |> knife("+y", 20cm) |> knife("+x", 0m)"#, 1.0);
    let at = |k: usize, d: f32| m.positions.iter().filter(|p| (p[k] - d).abs() < 1e-6).map(|p| p.map(|x| (x * 1e4) as i32)).collect::<std::collections::HashSet<_>>().len();
    // four corners all round each cut along y, and the last cut crosses both
    assert_eq!([at(1, 0.1), at(1, 0.2), at(0, 0.0)], [6, 6, 8]);
    for pick in ["edges(all())", "knife(\"+y\", 0m) |> edges(picked())", "faces(\"+x\") |> knife(\"+y\", 0m)"] {
        let e = error(&format!("show box(1m,1m,1m) |> {pick} |> knife(\"+y\", 20cm)"));
        assert!(e.contains("knife: this cuts chosen faces, or the whole shape if nothing is chosen"), "{pick}: {e}");
    }
}

#[test]
fn stamps() {
    volume(r#"show box(1m,1m,1m) |> faces("+z") |> stamp_rect(0m,0m,0m, 40cm,20cm) |> extrude(-10cm)"#, 1.0 - 0.008);
    volume(r#"show box(4m,3m,1m) |> faces("+z") |> stamp_grid(4,3, 0m,0m,0m, 50cm,60cm, 90cm,90cm) |> extrude(-10cm)"#, 12.0 - 12.0 * 0.03);
    // reaching the lower edge cuts the edge too
    volume(r#"show box(1m,1m,1m) |> faces("+z") |> stamp_rect(0m,-30cm,0m, 40cm,40cm) |> extrude(-10cm)"#, 1.0 - 0.016);
    // hanging over the side only takes what is on the face
    volume(r#"show box(1m,1m,1m) |> faces("+z") |> stamp_rect(50cm,0m,0m, 40cm,40cm) |> extrude(10cm)"#, 1.0 + 0.008);
    let r = 0.2f64;
    let disc = 16.0 * r * r * (std::f64::consts::TAU / 32.0).sin();
    volume(r#"show box(1m,1m,1m) |> faces("+y") |> stamp_circle(0m,0m,0m, 20cm, 32) |> extrude(5cm)"#, 1.0 + 0.05 * disc);
    volume(r#"show box(1m,1m,1m) |> faces("+z") |> stamp(-10cm,0m,0m, 10cm,0m,0m, 0m,20cm,0m) |> extrude(10cm)"#, 1.002);
    // across the facets of a cylinder
    closed(r#"show cylinder(50cm,1m,48) |> faces("+z", 50deg) |> stamp_rect(0m,50cm,0m, 40cm,40cm) |> extrude(5cm)"#);
    assert!(error(r#"show box(1m,1m,1m) |> faces("+z") |> stamp_rect(5m,0m,0m, 40cm,20cm)"#).contains("misses"));
}

#[test]
fn loop_cut_and_divide() {
    let m = volume(r#"show box(1m,1m,1m) |> edges(between("+x","+z")) |> loop_cut(3)"#, 1.0);
    assert_eq!(m.indices.len(), (4 * 4 + 2) * 2);
    let m = volume(
        r#"show box(1m,1m,1m) |> edges(between("+x","+z")) |> loop_cut(20cm) |> faces("+x") |> faces(lowest(picked())) |> extrude(10cm)"#,
        1.02,
    );
    near(size(&m)[0], 1.1);
    volume("show cylinder(50cm,1m,16) |> edges(longer(90cm)) |> loop_cut(0.25)", closed("show cylinder(50cm,1m,16)").signed_volume());
    let m = volume(r#"show box(1m,1m,1m) |> faces("+y") |> divide(10cm)"#, 1.0);
    assert!(m.indices.len() >= 200);
}

#[test]
fn dissolve_delete_fill() {
    let m = volume(r#"show box(1m,1m,1m, 4) |> faces("+y") |> dissolve()"#, 1.0);
    let top = m.indices.iter().filter(|t| t.iter().all(|&i| m.positions[i as usize][1] > 0.499)).count();
    assert!(top <= 14, "{top}");
    let m = volume(r#"show box(1m,1m,1m) |> knife("+y", 0m) |> dissolve()"#, 1.0);
    assert_eq!(m.indices.len(), 12);
    volume(r#"show box(1m,1m,1m) |> faces("+y") |> delete() |> fill()"#, 1.0);
    let m = one(r#"show box(1m,1m,1m) |> faces("+y") |> delete()"#);
    assert_eq!((m.indices.len(), gaps([&m])), (10, 4));
    let m = closed("show sphere(1m, 24) |> faces(in_ball(0m,1m,0m, 40cm)) |> delete() |> fill()");
    assert!(size(&m)[1] < 1.99);
    assert!(error("show box(1m,1m,1m) |> faces(all()) |> dissolve()").contains("flat"));
}

#[test]
fn moving_the_choice() {
    let m = volume(r#"show box(1m,1m,1m) |> faces("+y") |> move_sel(0m,50cm,0m)"#, 1.5);
    near(size(&m)[1], 1.5);
    volume(r#"show box(1m,1m,1m) |> faces("+y") |> scale_sel(0.5)"#, (1.0 + 0.5 + 0.25) / 3.0);
    let m = closed(r#"show box(1m,1m,1m) |> faces("+y") |> turn_sel("y", 45deg)"#);
    near(size(&m)[0], 2f64.sqrt());
    // soft: full height at the point, nothing past the reach
    let m = closed(r#"show box(1m,10cm,1m) |> faces("+y") |> divide(5cm) |> points(highest() and in_ball(0m,5cm,0m,1cm)) |> move_sel(0m,20cm,0m, 30cm)"#);
    near(size(&m)[1], 0.3);
    near(size(&m)[0], 1.0);
    for p in &m.positions {
        assert!(p[1] < 0.0501 || p[0].hypot(p[2]) < 0.3);
    }
    assert!(error(r#"show box(1m,1m,1m) |> points(in_ball(50cm,50cm,50cm,1cm)) |> move_sel(0m,1m,0m, 20cm)"#).contains("divide"));
    let m = closed(r#"show box(1m,1m,1m) |> points(in_ball(50cm,50cm,50cm,1cm)) |> move_sel(0m,1m,0m) |> faces("+y", 80deg) |> flatten("+y", 70cm)"#);
    near(m.bounds().1[1] as f64, 0.7);
}

#[test]
fn paint_and_split_off() {
    let parts = build(r##"show box(1m,1m,1m) |> paint("#808080") |> faces("+y") |> paint_sel("#ff0000")"##).unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(gaps(parts.iter().map(|p| &p.1)), 0);
    let red = &parts.iter().find(|p| p.0.contains("ff0000")).unwrap().1;
    near(area(red), 1.0);
    // looks and marks survive a move, a cut and a bevel
    let parts = build(
        r##"let a = box(1m,1m,1m) |> paint("#808080") |> faces("+y") |> mark("lid") |> paint_sel("#ff0000")
        show (a |> move(0m,1m,0m) |> bevel(2cm)) - cylinder(20cm,4m,16) |> faces(marked("lid")) |> extrude(10cm)"##,
    )
    .unwrap();
    assert_eq!(gaps(parts.iter().map(|p| &p.1)), 0);
    near(parts.iter().map(|p| p.1.bounds().1[1]).fold(0.0, f32::max) as f64, 1.6);
    // chosen by look
    let m = closed(r##"show box(1m,1m,1m) |> paint("#808080") |> faces("+x") |> paint_sel("#00ff00") |> faces(painted("#00ff00")) |> extrude(10cm) |> paint("#ffffff")"##);
    near(size(&m)[0], 1.1);
    // a plate of its own from one side, and the rest without it
    volume(r#"show box(1m,1m,1m) |> faces("+y") |> only(5cm)"#, 0.05);
    volume(r#"show box(1m,1m,1m) |> faces("+y" or "+x") |> only(10cm)"#, 0.19);
    near(area(&one(r#"show box(1m,1m,1m) |> faces("+y") |> only()"#)), 1.0);
}

#[test]
fn rules() {
    let sides = |rule: &str| area(&one(&format!("show box(1m,2m,3m) |> faces({rule}) |> only()")));
    near(sides("largest()"), 12.0);
    near(sides("largest(all(), 3)"), 18.0);
    near(sides(r#"most("+x")"#), 6.0);
    near(sides(r#"not "+x" and not "-x""#), 10.0);
    near(sides(r#"grow("+y")"#), 3.0 + 4.0 + 12.0);
    near(sides(r#"shrink(not "-y")"#), 3.0);
    near(sides("bigger(5m*1m)"), 12.0);
    near(sides("in_box(10cm,-1m,-1m, 1m,1m,1m)"), 6.0);
    near(sides("within(box(1m,1m,1m) |> move(50cm,0m,0m))"), 6.0);
    near(sides(r#"connected("+y")"#), 22.0);
    // a round side is one smooth surface, and its rim one loop
    let m = one("show cylinder(1m,1m,32) |> faces(flat(\"+x\", 15deg)) |> only()");
    assert_eq!(m.indices.len(), 64);
    closed(r#"show cylinder(1m,1m,32) |> edges(loop(most("+x", highest(sharp())))) |> bevel_edges(5cm, 2)"#);
    // rules by meaning hold when the numbers change
    for w in ["80cm", "1m", "3m"] {
        closed(&format!(
            r#"show box({w},1m,1m) - box(20cm,2m,20cm) |> faces("+y") |> inset(3cm) |> extrude(-5cm) |> edges(border(made()) and highest()) |> bevel_edges(5mm)"#
        ));
    }
}

#[test]
fn nothing_matched_says_what_was_near() {
    let e = error("show box(1m,1m,1m)\n |> faces(facing(1,1,0, 10deg))");
    assert!(e.contains("line 2: faces: ") && e.contains("45.0 deg away"), "{e}");
    let e = error("show box(1m,1m,1m) |> edges(sharp(100deg))");
    assert!(e.contains("sharpest edge bends 90.0 deg"), "{e}");
    let e = error("show box(1m,1m,1m) |> faces(in_ball(0m,60cm,0m, 5cm))");
    assert!(e.contains("(0.000, 0.500, 0.000) m, 0.0500 m outside"), "{e}");
    assert!(error("show box(1m,1m,1m) |> edges(open())").contains("closed"));
    let e = error(r#"show box(1m,1m,1m) |> faces("+y" and "+x")"#);
    assert!(e.contains("matches 1 faces and the second 1"), "{e}");
    let e = error(r#"show box(1m,1m,1m) |> faces("+y") |> mark("top") |> faces(marked("lid"))"#);
    assert!(e.contains("there are: top"), "{e}");
    assert!(error("show box(1m,1m,1m) |> inset(1cm)").contains("nothing is chosen"));
    assert!(error("show box(1m,1m,1m) |> edges(sharp()) |> inset(1cm)").contains("works on faces"));
    let e = error(r#"show box(1m,1m,1m) |> faces("+y") |> inset(60cm)"#);
    assert!(e.contains("too wide") && e.contains("0.49"), "{e}");
    let e = error(r#"show box(1m,1m,1m) |> faces("+y") |> extrude(-2m)"#);
    assert!(e.contains("1.0000 m thick"), "{e}");
}

#[test]
fn repair() {
    // two boxes that share a wall become one body
    let m = volume("show box(1m,1m,1m) + (box(1m,1m,1m) |> move(1m,0m,0m)) |> remove_inner()", 2.0);
    near(area(&m), 10.0);
    // a shell inside a body is not visible
    volume("show box(1m,1m,1m) + box(50cm,50cm,50cm) |> remove_inner()", 1.0);
    // a real cavity stays
    volume("show box(1m,1m,1m) - box(50cm,50cm,50cm) |> repair()", 1.0 - 0.125);
    volume(r#"show box(1m,1m,1m) |> faces("+y" or "-y") |> delete() |> close_holes()"#, 1.0);

    // a broken cube: every triangle on its own, one flipped, one missing, one without area
    let raw = |tris: &[[[f32; 3]; 3]]| {
        let p: Vec<[f32; 3]> = tris.iter().flatten().copied().collect();
        let n = p.len();
        let i: Vec<[u32; 3]> = (0..n as u32 / 3).map(|k| [3 * k, 3 * k + 1, 3 * k + 2]).collect();
        serde_json::json!({"op": "raw_mesh", "mesh": {"positions": p, "indices": i, "normals": vec![[0.0, 1.0, 0.0]; n],
            "uvs": vec![[0.0, 0.0]; n], "mat_slots": vec![0; n / 3], "closed": false}})
    };
    let cube = one("show box(1m,1m,1m)");
    let mut t: Vec<[[f32; 3]; 3]> = cube.indices.iter().map(|t| t.map(|i| cube.positions[i as usize])).collect();
    t[4].swap(0, 1);
    t.remove(9);
    t.push([[0.5, 0.5, 0.5], [0.5, 0.0, 0.5], [0.5, -0.5, 0.5]]);
    for c in &mut t[2] {
        c[0] += 0.00003;
    }
    let run = |steps: serde_json::Value| {
        let steps: Vec<_> = steps.as_array().unwrap().iter().map(|s| serde_json::json!({"do": s})).collect();
        let op: GeomOp = serde_json::from_value(serde_json::json!({"op": "edit", "of": [{"shape": raw(&t)}], "steps": steps})).unwrap();
        eval_geom_op(&op, false).unwrap().0
    };
    let m = run(serde_json::json!([{"weld": 0.0001}, "drop_slivers", "fix_facing", "remove_inner", {"close_holes": {"longest": null}}]));
    assert_eq!(gaps([&m]), 0);
    assert!((m.signed_volume() - 1.0).abs() < 1e-3, "{}", m.signed_volume());
}

/// The examples of docs/modifiers.md, with exact volumes, next to this file's richer forms.
#[test]
fn one_meaning_for_faces_push_inset_extrude() {
    volume("show box(1m,1m,1m) |> faces(\"+y\") |> inset(10cm) |> extrude(-20cm)", 1.0 - 0.8 * 0.8 * 0.2);
    volume("show box(1m,1m,1m) |> faces(\"+y\", 50deg) |> push(-10cm)", 0.9);
    volume("show box(1m,1m,1m) |> faces(-1m,0.4m,-1m, 1m,0.6m,1m) |> extrude(50cm)", 1.5);
    volume("show box(1m,1m,1m) |> faces(highest()) |> inset(10cm) |> extrude(-20cm)", 1.0 - 0.8 * 0.8 * 0.2);
    // a frustum: 1 m2 below, a quarter of it on top
    volume("show box(1m,1m,1m) |> faces(\"+y\") |> extrude(30cm, 0.5)", 1.0 + 0.3 / 3.0 * (1.0 + 0.25 + 0.5));
    // straight after a modifier, and a modifier straight after an edit
    volume("show box(1m,1m,1m) |> slice(\"-y\", 30cm) |> faces(\"+y\") |> extrude(20cm)", 1.0);
    volume("show box(1m,1m,1m) |> faces(\"+y\") |> extrude(50cm) |> slice(\"-y\", 70cm)", 1.2);
}

#[test]
fn edits_live_with_the_other_lanes() {
    // the question facing(point) and the rule facing("+y") share a word
    volume("let b = box(1m,1m,1m)\nshow box(y(facing(on(b, \"down\")))*1m, 1m, 1m) |> faces(facing(\"+y\")) |> push(10cm)", 1.1);
    volume("let b = box(1m,1m,1m)\nshow b |> faces(in_ball(on(b, \"down\"), 1cm)) |> push(10cm)", 1.1);
    // sizes are asked of the edited shape
    volume("let b = box(1m,1m,1m) |> faces(\"+y\") |> extrude(50cm)\nshow box(1m, height(b), 1m)", 1.5);
    // names and lights survive
    let src = "show (box(1m,1m,1m) |> name(\"block\")) + sun(\"#ffffff\", 3) |> faces(\"+y\") |> paint_sel(\"#ff0000\") |> pick(\"block\")";
    assert_eq!(build(src).unwrap().len(), 2);
    let src = "show box(1m,1m,1m) + bulb(\"#ffffff\", 100) |> faces(\"+y\") |> push(1cm)";
    assert!(reze_script::compile(src, &[]).unwrap().iter().any(|c| c["op"].as_str().unwrap().contains("light")));
    // face looks survive steps that build new triangles
    for step in ["remesh(20cm)", "slice(\"+x\", 0m)", "bevel(2cm)"] {
        let src = format!("show box(1m,1m,1m) |> faces(\"+y\") |> paint_sel(\"#ff0000\") |> {step}");
        let m = build(&src).unwrap();
        assert_eq!((m.len(), gaps(m.iter().map(|x| &x.1))), (2, 0), "{step}");
        let red = &m.iter().find(|x| x.0.contains("ff0000")).unwrap_or_else(|| panic!("{step}")).1;
        assert!(area(red) > 0.4 && area(red) < 1.1, "{step}: {}", area(red));
    }
}

/// Equal edited copies become one mesh for each look, still allowed to be open.
#[test]
fn edited_copies_share_and_keep_face_looks() {
    let src = "let b = box(1m,1m,1m) |> faces(\"+y\") |> paint_sel(\"#ff0000\")\nshow for i in 0..9: b |> move(i*2m, 0m, 0m)";
    let run = |share| reze_script::compile_shared_in(src, &[], ".".as_ref(), share, false).unwrap().commands;
    let mesh = |c: &serde_json::Value| {
        let op: GeomOp = serde_json::from_value(c["recipe"].clone()).unwrap();
        eval_geom_op(&op, c["closed"].as_bool().unwrap_or(true)).unwrap().0
    };
    let of = |c: &[serde_json::Value], op: &str| c.iter().filter(|c| c["op"] == op).cloned().collect::<Vec<_>>();
    let shared = run(reze_script::Share::All);
    let one: Vec<MeshData> = of(&shared, "create_mesh").iter().map(mesh).collect();
    assert_eq!((one.len(), gaps(&one)), (2, 0));
    assert!(of(&shared, "batch").iter().all(|b| b["ops"].as_array().unwrap().len() == 9));
    // under `Auto` nine small copies are joined with `placed`
    let joined: Vec<MeshData> = of(&run(reze_script::Share::Auto), "create_mesh").iter().map(mesh).collect();
    assert_eq!((joined.len(), gaps(&joined)), (2, 0));
    let mut a: Vec<f64> = joined.iter().map(area).collect();
    a.sort_by(f64::total_cmp);
    near(a[0], 9.0);
    near(a[1], 45.0);
}
