//! A corner radius no larger than the rounded rim: the corner's rim points meet in one point.
use reze_geom::eval_geom_op;
use reze_types::MeshData;
use serde_json::{json, Value};
use std::collections::HashMap;

fn build(corners: Value, depth: f64, edge: f64) -> MeshData {
    let v = json!({"op": "outline_solid", "corners": corners, "depth": depth, "edge": edge});
    eval_geom_op(&serde_json::from_value(v).unwrap(), true).unwrap().0
}
/// Triangles without area, and edges that are not used once each way.
fn faults(m: &MeshData) -> (usize, usize) {
    let (mut flat, mut edges) = (0, HashMap::new());
    for t in &m.indices {
        let p = t.map(|i| m.positions[i as usize]);
        let [a, b] = [1, 2].map(|k| [0, 1, 2].map(|i| (p[k][i] - p[0][i]) as f64));
        let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        flat += (n.iter().map(|x| x * x).sum::<f64>().sqrt() < 2e-11) as usize;
        for k in 0..3 {
            let (x, y) = (p[k].map(|v| (v + 0.0).to_bits()), p[(k + 1) % 3].map(|v| (v + 0.0).to_bits()));
            *edges.entry(if x < y { (x, y) } else { (y, x) }).or_insert(0) += if x < y { 1 } else { -1 };
        }
    }
    (flat, edges.values().filter(|n| **n != 0).count())
}

#[test]
fn small_corners_leave_no_empty_triangles() {
    let mut bad = Vec::new();
    for r in [0.0002, 0.0009, 0.001, 0.00102, 0.00105, 0.0012, 0.005] {
        for back in [false, true] {
            let mut c = vec![[0.023, 0.007, r], [0.023, 0.078, r], [-0.025, 0.007, r]];
            if back {
                c.reverse();
            }
            let m = build(json!(c), 0.008, 0.001);
            if faults(&m) != (0, 0) {
                bad.push((r, back, faults(&m)));
            }
        }
    }
    // an inner corner too, where the rim grows instead
    let l = json!([[0, 0, 0.001], [0.04, 0, 0.001], [0.04, 0.02, 0.001], [0.02, 0.02, 0.001], [0.02, 0.04, 0.001], [0, 0.04, 0.001]]);
    let m = build(l, 0.01, 0.001);
    if faults(&m) != (0, 0) {
        bad.push((0.001, false, faults(&m)));
    }
    // both rims still reach the full thickness and the flat front keeps its size
    let front = m.positions.iter().filter(|p| p[2] > 0.005 - 1e-6).map(|p| p[0]).fold(0.0, f32::max);
    assert!((front - 0.039).abs() < 1e-5, "{front}");
    assert!(bad.is_empty(), "(radius, reversed, (empty triangles, open edges)): {bad:?}");
}
