//! Shapes that would pass through themselves: split finer when that helps, otherwise a warning.
use reze_geom::eval_geom_op;
use reze_types::{MeshData, RezeResult};
use serde_json::{json, Value};

fn run(v: Value) -> RezeResult<(MeshData, Vec<String>)> {
    let op: reze_ops::GeomOp = serde_json::from_value(v).unwrap();
    eval_geom_op(&op, true)
}
fn cube(w: f64, h: f64, d: f64) -> Value {
    json!({"op": "box", "w": w, "h": h, "d": d})
}
fn twist(deg_per_m: f64, inner: Value) -> Value {
    let k = deg_per_m.to_radians();
    json!({"op": "formula_warp", "inner": inner,
        "x": format!("x*cos(y*{k})+z*sin(y*{k})"), "z": format!("z*cos(y*{k})-x*sin(y*{k})")})
}
fn bevel(w: f64, n: u32, inner: Value) -> Value {
    json!({"op": "bevel", "width": w, "segments": n, "angle_threshold_deg": 30.0, "inner": inner})
}

#[test]
fn a_twisted_plate_follows_the_twist() {
    // twelve triangles let one side of the plate through the other, or turn it inside out
    for (d, b, volume) in [(48.0, cube(0.6, 1.24, 0.3), 0.2232), (14.0, cube(0.05, 1.0, 3.0), 0.15)] {
        let (m, notes) = run(twist(d, b)).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert!(m.indices.len() > 12);
        assert!((m.signed_volume() / volume - 1.0).abs() < 0.12, "{}", m.signed_volume());
    }
    // one that hardly bends keeps its triangles
    assert_eq!(run(twist(0.3, cube(1.0, 1.0, 1.0))).unwrap().0.indices.len(), 12);
}

#[test]
fn a_shape_that_must_fold_says_so() {
    let fold = json!({"op": "formula_warp", "inner": cube(1.0, 1.0, 0.1), "x": "x*(0.2-y)", "z": "z+x*0.1"});
    let (_, notes) = run(fold).unwrap();
    assert!(notes.iter().any(|n| n.contains("passes through itself near")), "{notes:?}");
}

#[test]
fn a_bevel_that_is_too_wide_is_made_narrower() {
    let (_, notes) = run(bevel(0.1, 3, bevel(0.067427, 1, cube(0.6, 0.2, 1.0)))).unwrap();
    assert!(notes.iter().any(|n| n.contains("requested bevel") && n.contains("clamped to ")), "{notes:?}");
}

#[test]
fn bevels_on_a_small_box_stay_closed() {
    let b = bevel(0.003, 1, bevel(0.0002, 4, bevel(0.0008, 4, cube(0.03, 0.008, 0.04))));
    let (m, _) = run(b.clone()).unwrap();
    assert!(m.signed_volume() > 0.0);
    // a cut only takes closed solids
    let (cut, _) = run(json!({"op": "boolean", "kind": "union", "lhs": cube(1.0, 1.0, 1.0), "rhs": b})).unwrap();
    assert!(cut.signed_volume() >= 1.0 - 1e-6);
}

#[test]
fn a_lathe_without_a_radius_is_refused() {
    let e = run(json!({"op": "lathe", "profile": [[0, 0], [0, 0.3]], "angle": std::f64::consts::TAU, "segs": 8})).unwrap_err();
    assert!(e.message.contains("no area"), "{}", e.message);
}

#[test]
fn new_points_of_a_bend_have_both_texture_positions() {
    let mut m = reze_geom::primitives::make_box(1.0, 1.0, 1.0, [1, 1, 1]).unwrap();
    m.uvs1 = m.uvs.iter().map(|u| [u[0] * 0.5 + 0.25, u[1]]).collect();
    let out = reze_geom::formula::formula_warp_mesh(&m, [None, None, Some("z+y*y")], None, 38.0).unwrap();
    assert!(out.indices.len() > 12);
    assert_eq!(out.uvs1.len(), out.positions.len());
    for (a, b) in out.uvs.iter().zip(&out.uvs1) {
        assert!((a[0] * 0.5 + 0.25 - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6);
    }
}

#[test]
fn a_cut_leaves_the_walls_of_a_folded_cutter_where_they_are() {
    // The outline crosses itself, so the last triangle of each flat end faces the wrong way. The cut
    // used to swap it with half of the wall beside it, which moved that wall.
    let outline = [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0], [0.5, 2.5f32]];
    let n = outline.len() as u32;
    let mut m = MeshData { closed: true, ..Default::default() };
    for z in [1.0, 0.0] {
        m.positions.extend(outline.map(|p| [p[0], p[1], z]));
    }
    m.normals = vec![[0.0, 0.0, 1.0]; m.positions.len()];
    m.uvs = vec![[0.0; 2]; m.positions.len()];
    m.indices.extend((1..n - 1).flat_map(|i| [[0, i, i + 1], [n, n + i + 1, n + i]]));
    m.indices.extend((0..n).flat_map(|i| {
        let j = (i + 1) % n;
        [[i, n + i, n + j], [i, n + j, j]]
    }));
    m.mat_slots = vec![0; m.indices.len()];
    let (around, _) = run(cube(9.0, 9.0, 9.0)).unwrap();
    let out = reze_geom::csg::boolean_csg(reze_ops::BooleanOp::Intersection, &around, &m).unwrap();
    assert!((out.signed_volume() - m.signed_volume()).abs() < 1e-5, "{} was {}", out.signed_volume(), m.signed_volume());
}
