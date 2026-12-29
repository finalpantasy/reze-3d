//! A bevel shades smoothly into flat faces: those keep their exact normal, only the strip bends.
use glam::DVec3;
use reze_geom::eval_geom_op;
use reze_types::MeshData;
use serde_json::{json, Value};

fn build(v: &Value) -> MeshData {
    eval_geom_op(&serde_json::from_value(v.clone()).unwrap(), true).unwrap().0
}
fn at(m: &MeshData, t: &[u32; 3]) -> [DVec3; 3] {
    t.map(|i| DVec3::from_array(m.positions[i as usize].map(f64::from)))
}
fn normal(p: [DVec3; 3]) -> DVec3 {
    (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero()
}

/// The largest angle, in degrees, between a flat face of `base` and the shading of what is left of
/// it in `out`; and the largest between a strip and its shading.
fn leans(base: &MeshData, out: &MeshData) -> (f64, f64) {
    let faces: Vec<([DVec3; 3], DVec3)> = base.indices.iter().map(|t| at(base, t)).map(|p| (p, normal(p))).collect();
    let (mut flat, mut strip) = (0.0f64, 0.0f64);
    for t in &out.indices {
        let p = at(out, t);
        let n = normal(p);
        let lean = t
            .iter()
            .map(|&i| DVec3::from_array(out.normals[i as usize].map(f64::from)).dot(n).clamp(-1.0, 1.0).acos().to_degrees())
            .fold(0.0, f64::max);
        let on = |(q, m): &([DVec3; 3], DVec3)| m.dot(n) > 0.999_99 && p.iter().all(|x| (*x - q[0]).dot(*m).abs() < 1e-5);
        if faces.iter().any(on) {
            flat = flat.max(lean);
        } else {
            strip = strip.max(lean);
        }
    }
    (flat, strip)
}

#[test]
fn flat_faces_keep_their_normal_beside_a_bevel() {
    let cube = |w: f64, h: f64, d: f64| json!({"op": "box", "w": w, "h": h, "d": d});
    let hole = json!({"op": "transform", "translation": [0.1, -0.5, 0.0], "inner": {"op": "cylinder", "r": 0.1, "h": 1.5, "segs": 24}});
    let shapes = [
        ("box", cube(1.0, 0.5, 0.6), 0.03),
        ("track pad", cube(0.1, 0.036, 0.38), 0.005),
        ("thin plate, strips wider than its rim", cube(0.5, 0.012, 0.4), 0.005),
        ("cylinder", json!({"op": "cylinder", "r": 0.2, "h": 0.1, "segs": 32}), 0.01),
        ("prism", json!({"op": "outline_solid", "corners": [[-0.6, -0.2, 0.0], [0.6, -0.2, 0.0], [0.3, 0.4, 0.0], [-0.6, 0.4, 0.0]], "depth": 0.1}), 0.02),
        ("plate with a hole", json!({"op": "boolean", "kind": "difference", "lhs": cube(1.0, 0.2, 0.6), "rhs": hole}), 0.01),
    ];
    let mut bad = Vec::new();
    for (name, base, w) in &shapes {
        for segs in [1, 2, 3] {
            let b = json!({"op": "bevel", "width": w, "segments": segs, "angle_threshold_deg": 30.0, "inner": base});
            let (flat, strip) = leans(&build(base), &build(&b));
            println!("{name}, {segs} steps: flat {flat:.2}, strip {strip:.2}");
            // a cylinder's side is not flat to begin with: half a step of its circle
            if flat > if *name == "cylinder" || name.contains("hole") { 7.6 } else { 0.1 } {
                bad.push(format!("{name}, {segs} steps: {flat:.2}"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
