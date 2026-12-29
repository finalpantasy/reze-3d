//! Faults found by random scripts and code review.
use reze_geom::{csg::boolean_csg, eval_geom_op};
use reze_ops::BooleanOp;
use reze_types::MeshData;

fn cube(x: f64) -> MeshData {
    let op: reze_ops::GeomOp = serde_json::from_str(&format!(
        r#"{{"op":"transform","translation":[{x},0,0],"inner":{{"op":"box","w":1,"h":1,"d":1}}}}"#
    ))
    .unwrap();
    eval_geom_op(&op, true).unwrap().0
}

/// Edges not run equally often both ways.
fn unbalanced(m: &MeshData) -> usize {
    let key = |i: u32| m.positions[i as usize].map(|x| (x * 1e5).round() as i64);
    let mut n = std::collections::HashMap::new();
    for t in &m.indices {
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            if a != b {
                *n.entry(if a < b { (a, b) } else { (b, a) }).or_insert(0) += if a < b { 1 } else { -1 };
            }
        }
    }
    n.values().filter(|v| **v != 0).count()
}

#[test]
fn a_hair_of_a_gap_leaves_the_union_closed() {
    let m = boolean_csg(BooleanOp::Union, &cube(0.0), &cube(1.000_000_5)).unwrap();
    assert_eq!(unbalanced(&m), 0);
    assert!((m.signed_volume() - 2.0).abs() < 1e-4, "{}", m.signed_volume());
}

#[test]
fn one_triangle_turned_over_is_not_closed() {
    let mut bad = cube(0.0);
    bad.indices[0].swap(1, 2);
    let e = boolean_csg(BooleanOp::Union, &bad, &cube(5.0)).unwrap_err();
    assert!(e.message.contains("closed"), "{}", e.message);
}
