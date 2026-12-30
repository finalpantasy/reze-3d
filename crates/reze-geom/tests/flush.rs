//! Cuts whose faces lie flush with a part that was turned before: nothing without thickness stays.
use reze_geom::{csg::boolean_csg, eval_geom_op};
use reze_ops::BooleanOp::{self, Difference, Intersection, Union};
use reze_types::MeshData;
use serde_json::{json, Value};

type Turn = ([f64; 3], [f64; 3]);

fn build(v: Value) -> MeshData {
    eval_geom_op(&serde_json::from_value(v).unwrap(), true).unwrap().0
}
/// Turns and moves the corners in single precision, as a script does before a cut.
fn put(mut m: MeshData, (turn, to): Turn) -> MeshData {
    let q = glam::DQuat::from_euler(glam::EulerRot::YXZ, turn[0].to_radians(), turn[1].to_radians(), turn[2].to_radians());
    for p in &mut m.positions {
        *p = (q * glam::DVec3::from(p.map(f64::from)) + glam::DVec3::from(to)).as_vec3().to_array();
    }
    for n in &mut m.normals {
        *n = (q * glam::DVec3::from(n.map(f64::from))).as_vec3().to_array();
    }
    m
}
fn cube(size: [f64; 3], at: [f64; 3]) -> MeshData {
    let b = json!({"op": "box", "w": size[0], "h": size[1], "d": size[2]});
    build(json!({"op": "transform", "translation": at, "inner": b}))
}
fn area(m: &MeshData) -> f64 {
    let at = |i: u32| glam::DVec3::from(m.positions[i as usize].map(f64::from));
    m.indices.iter().map(|t| (at(t[1]) - at(t[0])).cross(at(t[2]) - at(t[0])).length() / 2.0).sum()
}
fn done(op: BooleanOp, a: &MeshData, b: &MeshData, turn: Turn) -> (f64, f64, usize) {
    let m = boolean_csg(op, &put(a.clone(), turn), &put(b.clone(), turn)).unwrap_or_else(|e| panic!("{turn:?}: {e:?}"));
    (area(&m), m.signed_volume(), m.indices.len())
}
fn turns() -> Vec<Turn> {
    let mut all = vec![([0.0; 3], [0.0; 3]), ([30.0, 0.0, 0.0], [0.0; 3]), ([37.0, 11.0, 0.0], [3.1, 0.7, 1.3])];
    for i in 0..60 {
        let f = |k: usize| ((i * 7 + k * 13 + 1) as f64 * 0.618_034).fract();
        all.push(([f(0) * 360.0, f(1) * 360.0, f(2) * 360.0], [f(3) * 4.0 - 2.0, f(4) * 4.0 - 2.0, f(5) * 4.0 - 2.0]));
    }
    all
}
/// Every turn must give the area and volume worked out by hand.
fn all_turns(name: &str, op: BooleanOp, a: &MeshData, b: &MeshData, want: (f64, f64)) {
    let wrong: Vec<String> = turns()
        .into_iter()
        .map(|t| (t, done(op, a, b, t)))
        .filter(|(_, g)| (g.0 - want.0).abs() > 1e-4 * want.0 || (g.1 - want.1).abs() > 1e-4 * want.1)
        .map(|(t, g)| format!("{t:?} gives {g:?}"))
        .collect();
    assert!(wrong.is_empty(), "{name}: {} of {} turns wrong, want {want:?}:\n{}", wrong.len(), turns().len(), wrong[..wrong.len().min(5)].join("\n"));
}

#[test]
fn half_a_turned_box() {
    let (a, b) = (cube([0.2, 0.1, 0.1], [0.0; 3]), cube([0.1; 3], [0.05, 0.0, 0.0]));
    all_turns("cut", Difference, &a, &b, (0.06, 0.001));
    all_turns("common", Intersection, &a, &b, (0.06, 0.001));
    all_turns("join", Union, &a, &b, (0.1, 0.002));
}

#[test]
fn a_fine_chamfer_keeps_the_other_faces_flush() {
    let d = 5e-6;
    let points = [[-1., -0.5], [1., -0.5], [1., 0.5], [-1. + d, 0.5], [-1., 0.5 - d]];
    let outline = points.map(|p| p.map(reze_types::ScalarInput::Number));
    let a = reze_geom::extrude_lathe::make_extrude(&outline, &[], 1.).unwrap();
    let b = cube([1.; 3], [0.5, 0., 0.]);
    // A stray double wall can leave the volume correct and add to the area.
    let volume = 1. - d * d / 2.;
    let surface = 6. - d * d - (2. - 2f64.sqrt()) * d;
    for turn in turns() {
        let m = boolean_csg(Difference, &put(a.clone(), turn), &put(b.clone(), turn)).unwrap();
        assert!(reze_geom::modify::is_watertight(&m), "{turn:?}");
        assert!((m.signed_volume() - volume).abs() < 1e-5, "{turn:?}");
        assert!((area(&m) - surface).abs() < 1e-5, "{turn:?}");
    }
}

#[test]
fn a_slot_and_a_step() {
    let a = cube([0.2, 0.1, 0.1], [0.0; 3]);
    all_turns("slot", Difference, &a, &cube([0.04, 0.04, 0.1], [0.0, 0.03, 0.0]), (0.1048, 0.00184));
    all_turns("step", Difference, &a, &cube([0.1, 0.05, 0.1], [0.05, 0.025, 0.0]), (0.09, 0.0015));
}

#[test]
fn two_boxes_side_by_side() {
    let (a, b) = (cube([0.1; 3], [0.0; 3]), cube([0.1; 3], [0.1, 0.0, 0.0]));
    all_turns("join", Union, &a, &b, (0.1, 0.002));
}

/// Flush faces need not stand square to each other.
#[test]
fn a_wedge_cut_along_its_slope() {
    let wedge = |x0: f64, x1: f64| {
        let m = cube([1.0; 3], [0.0; 3]);
        let mut m = m;
        for p in &mut m.positions {
            let x = if p[0] < 0.0 { x0 } else { x1 };
            *p = [(x + if p[1] > 0.0 { 0.03 } else { 0.0 }) as f32, p[1] * 0.1, p[2] * 0.1];
        }
        m
    };
    let slope = (0.1f64 * 0.1 + 0.03 * 0.03).sqrt();
    all_turns("slope", Difference, &wedge(0.0, 0.2), &wedge(0.1, 0.2), (2.0 * (0.01 + 0.01 + slope * 0.1), 0.001));
}

/// The old corners of a turned part keep their place to the last bit.
#[test]
fn old_corners_stay() {
    let turn = ([37.0, 11.0, 5.0], [3.1, 0.7, 1.3]);
    let a = put(cube([0.2, 0.1, 0.1], [0.0; 3]), turn);
    let m = boolean_csg(Difference, &a, &put(cube([0.04, 0.04, 0.1], [0.0, 0.03, 0.0]), turn)).unwrap();
    assert!(a.positions.iter().all(|p| m.positions.contains(p)));
}
