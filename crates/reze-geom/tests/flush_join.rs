//! Solids set against each other and joined: one solid where they share a face, two where not.
use glam::DVec3;
use reze_geom::{csg::boolean_csg, eval_geom_op};
use reze_ops::BooleanOp::{Difference, Intersection, Union};
use reze_types::MeshData;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

fn build(v: Value) -> MeshData {
    eval_geom_op(&serde_json::from_value(v).unwrap(), true).unwrap().0
}
fn cube(size: [f64; 3], at: [f64; 3]) -> MeshData {
    let b = json!({"op": "box", "w": size[0], "h": size[1], "d": size[2]});
    build(json!({"op": "transform", "translation": at, "inner": b}))
}
type Place = [u32; 3];
fn place(p: [f32; 3]) -> Place {
    p.map(|x| (x + 0.0).to_bits())
}
/// How many separate closed surfaces there are; every edge must have one triangle on each side.
fn shells(m: &MeshData) -> usize {
    let mut sides: HashMap<(Place, Place), usize> = HashMap::new();
    for (t, tri) in m.indices.iter().enumerate() {
        let p = tri.map(|i| place(m.positions[i as usize]));
        for k in 0..3 {
            assert!(sides.insert((p[k], p[(k + 1) % 3]), t).is_none(), "an edge is run twice the same way");
        }
    }
    let mut seen = vec![false; m.indices.len()];
    let mut count = 0;
    for first in 0..seen.len() {
        if seen[first] {
            continue;
        }
        count += 1;
        let mut todo = vec![first];
        while let Some(t) = todo.pop() {
            if std::mem::replace(&mut seen[t], true) {
                continue;
            }
            let p = m.indices[t].map(|i| place(m.positions[i as usize]));
            todo.extend((0..3).map(|k| *sides.get(&(p[(k + 1) % 3], p[k])).expect("an edge is open")));
        }
    }
    count
}
fn close(got: f64, want: f64, off: f64) {
    assert!((got - want).abs() <= off * want, "volume {got}, not {want}");
}

/// The upper one starts one rounding step above the lower one.
fn a_step_apart() -> (MeshData, MeshData) {
    let (a, mut b) = (cube([0.16, 0.1, 0.02], [0.0, 0.05, 0.0]), cube([0.16, 0.06, 0.02], [0.0, 0.13, 0.0]));
    let top = a.positions.iter().map(|p| p[1]).fold(f32::MIN, f32::max);
    for p in b.positions.iter_mut().filter(|p| p[1] < 0.11) {
        p[1] = top.next_up();
    }
    (a, b)
}

#[test]
fn boxes_a_rounding_step_apart_are_one() {
    let (a, b) = a_step_apart();
    for (a, b) in [(&a, &b), (&b, &a)] {
        let m = boolean_csg(Union, a, b).unwrap();
        assert_eq!(shells(&m), 1);
        close(m.signed_volume(), a.signed_volume() + b.signed_volume(), 1e-5);
    }
}

/// Only joining looks across a rounding step: a cut or an overlap of two such solids is what it was.
#[test]
fn cuts_and_overlaps_stay() {
    let (a, b) = a_step_apart();
    let cut = boolean_csg(Difference, &a, &b).unwrap();
    assert_eq!((cut.positions, cut.indices), (a.positions.clone(), a.indices.clone()));
    assert!(boolean_csg(Intersection, &a, &b).is_err());
}

/// The same for many heights, whichever way the last digit fell.
#[test]
fn every_height_joins() {
    let mut apart = Vec::new();
    for i in 1..60 {
        let (h, up) = (i as f64 * 0.0137, i as f64 * 0.0071);
        let (a, b) = (cube([0.1, h, 0.1], [0.0, h / 2.0, 0.0]), cube([0.1, up, 0.1], [0.0, h + up / 2.0, 0.0]));
        let m = boolean_csg(Union, &a, &b).unwrap();
        if shells(&m) != 1 {
            apart.push(i);
        }
        close(m.signed_volume(), a.signed_volume() + b.signed_volume(), 1e-5);
    }
    assert!(apart.is_empty(), "two solids at {apart:?}");
}

#[test]
fn a_real_gap_stays() {
    let a = cube([0.1; 3], [0.0; 3]);
    for gap in [1e-6, 1e-5, 1e-3] {
        let b = cube([0.1; 3], [0.0, 0.1 + gap, 0.0]);
        let m = boolean_csg(Union, &a, &b).unwrap();
        assert_eq!(shells(&m), 2, "gap {gap}");
        assert_eq!(m.indices.len(), 24);
    }
}

#[test]
fn an_edge_or_a_point_joins_nothing() {
    let a = cube([0.1; 3], [0.0; 3]);
    for at in [[0.1, 0.1, 0.0], [0.1, 0.1, 0.1], [0.1, -0.1, 0.03]] {
        let b = cube([0.1; 3], at);
        let m = boolean_csg(Union, &a, &b).unwrap();
        close(m.signed_volume(), 0.002, 1e-5);
        assert!(m.positions.iter().all(|p| a.positions.contains(p) || b.positions.contains(p)));
    }
}

/// A big cutter side: the far part of a fine solid is left out of the work, the seam is not.
#[test]
fn a_fine_solid_joins_too() {
    let fine = |y: f64| build(json!({"op": "transform", "translation": [0.0, y, 0.0], "inner": {"op": "box", "w": 0.16, "h": 0.1, "d": 0.12, "segs": [24, 24, 24]}}));
    let (a, b) = (fine(0.05), cube([0.16, 0.06, 0.12], [0.0, 0.13, 0.0]));
    for (a, b) in [(&a, &b), (&b, &a)] {
        let m = boolean_csg(Union, a, b).unwrap();
        assert_eq!(shells(&m), 1);
        close(m.signed_volume(), 0.16 * 0.16 * 0.12, 1e-5);
    }
}

#[test]
fn the_same_on_one_core_and_on_many() {
    let (a, b) = (cube([0.16, 0.1, 0.02], [0.0, 0.05, 0.0]), cube([0.16, 0.06, 0.02], [0.0, 0.13, 0.0]));
    let on = |n: usize| {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(n).build().unwrap();
        let m = pool.install(|| boolean_csg(Union, &a, &b).unwrap());
        (m.positions.iter().map(|p| place(*p)).collect::<Vec<_>>(), m.indices, m.normals.iter().map(|p| place(*p)).collect::<Vec<_>>())
    };
    let one = on(1);
    assert!([1, 2, 5, 12].iter().all(|n| on(*n) == one));
    // nothing of the two shared faces is left
    let inner: HashSet<_> = one.0.iter().filter(|p| {
        let p = DVec3::from(p.map(|x| f32::from_bits(x) as f64));
        (p.y - 0.1).abs() < 1e-6 && p.x.abs() < 0.0799 && p.z.abs() < 0.0099
    }).collect();
    assert!(inner.is_empty());
}

/// Numbers in a script end at a tenth of a micron, so sevenths leave a little more than a rounding step.
#[test]
fn sevenths_join_in_light_and_heavy_solids() {
    let part = |n: u32, y: f64| build(json!({"op": "transform", "translation": [0.0, y, 0.0], "inner": {"op": "box", "w": 0.16, "h": 0.0228571, "d": 0.12, "segs": [n, n, n]}}));
    for n in [1, 12, 70] {
        let (a, b) = (part(n, 0.0114286), part(n, 0.0342858));
        let m = boolean_csg(Union, &a, &b).unwrap();
        assert_eq!(shells(&m), 1, "{n} parts to a side");
        close(m.signed_volume(), a.signed_volume() + b.signed_volume(), 2e-5);
    }
}
