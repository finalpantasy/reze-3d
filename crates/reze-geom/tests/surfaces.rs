//! Skins, panels, shells: closed, exact in size, smooth, and never crossing.

use std::collections::HashMap;

use reze_geom::eval_geom_op;
use reze_ops::GeomOp;
use reze_types::MeshData;
use serde_json::{json, Value};

fn build(v: Value) -> Result<MeshData, String> {
    let op: GeomOp = serde_json::from_value(v).map_err(|e| e.to_string())?;
    eval_geom_op(&op, true).map(|m| m.0).map_err(|e| e.to_string())
}
fn at(z: f64) -> Value {
    json!([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, z])
}
fn oval(w: f64, h: f64, z: f64) -> Value {
    json!({"shape": {"kind": "oval", "w": w, "h": h, "n": 2.0}, "place": at(z)})
}
fn body() -> Value {
    let s = |x: f64, z: f64| json!({"shape": {"kind": "corners", "half": true, "bow": 0.03,
        "corners": [[0.7 * x, 0.2, 0.08], [0.85 * x, 0.55, 0.3], [0.6 * x, 1.2, 0.2]]}, "place": at(z)});
    json!({"op": "skin", "ends": [0.1, 0.1], "sections": [s(0.8, -2.0), s(1.0, -1.0), s(1.0, 0.8), s(0.75, 2.0)]})
}
/// Facing +x, 1.2 m wide and 0.5 m high.
fn door(r: f64) -> Value {
    json!({"shape": {"kind": "corners", "corners": [[-0.6, 0.35, r], [0.6, 0.35, r], [0.6, 0.85, r], [-0.6, 0.85, r]]},
        "place": [0, 0, 1, 2, 0, 1, 0, 0, -1, 0, 0, 0]})
}
fn cut(part: &str, inner: &Value, outline: Value) -> Value {
    json!({"op": "panel", "part": part, "inner": inner, "outline": outline, "gap": 0.004, "depth": 0.03})
}

/// Every edge is used once in each direction, going by place.
fn assert_closed(m: &MeshData) {
    let mut edges: HashMap<([u32; 3], [u32; 3]), i32> = HashMap::new();
    let key = |i: u32| m.positions[i as usize].map(|x| (x + 0.0).to_bits());
    for t in &m.indices {
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            assert_ne!(a, b);
            *edges.entry((a, b)).or_default() += 1;
            *edges.entry((b, a)).or_default() -= 1;
        }
    }
    let open = edges.values().filter(|n| **n != 0).count();
    assert_eq!(open, 0, "open edges");
    assert!(m.signed_volume() > 0.0);
}

/// Shading normals agree with the triangles they sit on.
fn assert_shaded(m: &MeshData) {
    for t in &m.indices {
        let p = t.map(|i| glam(m.positions[i as usize]));
        let c = cross(sub(p[1], p[0]), sub(p[2], p[0]));
        let l = dot(c, c).sqrt();
        if l < 1e-7 {
            continue;
        }
        for i in t {
            let n = glam(m.normals[*i as usize]);
            assert!(dot(c, n) / l > 0.6, "normal off its triangle by {}", dot(c, n) / l);
        }
    }
}
type V = [f64; 3];
fn glam(a: [f32; 3]) -> V {
    a.map(f64::from)
}
fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

#[test]
fn a_skin_is_closed_and_keeps_its_straight_part_exact() {
    let m = build(json!({"op": "skin", "ends": [0.5, 0.0], "sections":
        [oval(1.0, 1.0, 0.0), oval(2.0, 2.0, 2.0), oval(2.0, 2.0, 8.0), oval(0.5, 0.5, 11.0)]}))
    .unwrap();
    assert_closed(&m);
    assert_shaded(&m);
    let (lo, hi) = m.bounds();
    assert!((lo[2] + 0.5).abs() < 1e-5 && (hi[2] - 11.0).abs() < 1e-5);
    for p in m.positions.iter().filter(|p| p[2] >= 1.999 && p[2] <= 8.001) {
        assert!((p[0].hypot(p[1]) - 1.0).abs() < 1e-5, "{p:?}");
    }
    // it never swells past the straight part by more than a hair next to it
    let widest = m.positions.iter().map(|p| p[0].hypot(p[1])).fold(0.0, f32::max);
    assert!(widest < 1.02, "{widest}");
}

#[test]
fn outlines_with_creases_airfoils_and_mixed_sections_close() {
    let sharp = json!({"kind": "corners", "bow": 0.02, "corners": [[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.8, 0.7, 0.2], [-0.8, 0.7, 0.2]]});
    let one = |s: &Value, z: f64, crease: bool| json!({"shape": s, "place": at(z), "crease": crease});
    for sections in [
        json!([one(&sharp, 0.0, false), one(&sharp, 2.0, true), one(&sharp, 3.0, false)]),
        json!([one(&sharp, 0.0, false), oval(1.0, 1.0, 2.0)]),
        json!([one(&json!({"kind": "airfoil", "code": "2412", "chord": 2.0}), 0.0, false),
               one(&json!({"kind": "airfoil", "code": "0010", "chord": 1.0}), 5.0, false)]),
    ] {
        for ends in [[0.0, 0.0], [0.2, 0.1]] {
            let m = build(json!({"op": "skin", "ends": ends, "sections": sections})).unwrap();
            assert_closed(&m);
            assert_shaded(&m);
        }
    }
}

#[test]
fn a_door_and_its_hole_fit_with_an_even_gap() {
    let body = body();
    let panel = build(cut("panel", &body, door(0.05))).unwrap();
    let hole = build(cut("opening", &body, door(0.05))).unwrap();
    for m in [&panel, &hole] {
        assert_closed(m);
        assert_shaded(m);
    }
    // the outside of the door still lies on the body
    let whole = build(body.clone()).unwrap();
    assert!(panel.signed_volume() + hole.signed_volume() < whole.signed_volume());
    // the wall of the door is one gap away from the wall of the hole, everywhere
    let wall = |m: &MeshData| -> Vec<V> {
        m.positions.iter().zip(&m.normals)
            .filter(|(p, n)| n[0].abs() < 1e-3 && p[0] > 0.6 && p[2].abs() < 0.63 && p[1] > 0.3 && p[1] < 0.9)
            .map(|(p, _)| glam(*p))
            .collect()
    };
    let (a, b) = (wall(&panel), wall(&hole));
    assert!(a.len() > 40 && b.len() > 40);
    for p in &a {
        let near = b.iter().map(|q| sub(*p, *q)).map(|d| d[1].hypot(d[2])).fold(f64::MAX, f64::min);
        assert!(near > 0.0025, "gap only {near}");
    }
}

#[test]
fn a_shell_has_even_walls_and_an_opening_goes_through() {
    let bottle = json!({"op": "skin", "ends": [0.0, 0.0], "sections":
        [oval(0.07, 0.07, 0.0), oval(0.07, 0.07, 0.11), oval(0.03, 0.03, 0.16), oval(0.03, 0.03, 0.19)]});
    let shell = json!({"op": "shell", "inner": bottle, "thickness": 0.002});
    let m = build(shell.clone()).unwrap();
    assert_closed(&m);
    let inner = m.positions.iter().zip(&m.normals).filter(|(p, n)| p[2] > 0.01 && p[2] < 0.1 && p[0] * n[0] + p[1] * n[1] < 0.0);
    let mut seen = 0;
    for (p, _) in inner {
        assert!((p[0].hypot(p[1]) - 0.033).abs() < 1e-5);
        seen += 1;
    }
    assert!(seen > 0 || m.positions.iter().any(|p| (p[2] - 0.002).abs() < 1e-5));
    let open = build(json!({"op": "panel", "part": "opening", "inner": shell, "outline": oval(0.02, 0.02, 1.0), "gap": 0.0006, "depth": 0.002})).unwrap();
    assert_closed(&open);
    // nothing is left over the mouth
    assert!(!open.positions.iter().any(|p| p[2] > 0.18 && p[0].hypot(p[1]) < 0.009));
    assert!(build(json!({"op": "shell", "inner": bottle, "thickness": 0.05})).unwrap_err().contains("thinner"));
}

#[test]
fn bad_input_says_what_to_do() {
    let body = body();
    let far = json!({"shape": {"kind": "oval", "w": 0.5, "h": 3.0, "n": 2}, "place": [0, 0, 1, 2, 0, 1, 0, 0, -1, 0, 0, 0]});
    assert!(build(cut("panel", &body, far)).unwrap_err().contains("move it in"));
    let same = json!({"op": "skin", "sections": [oval(1.0, 1.0, 0.0), oval(1.0, 1.0, 0.0)]});
    assert!(build(same).unwrap_err().contains("same place"));
    let code = json!({"op": "skin", "sections": [{"shape": {"kind": "airfoil", "code": "24", "chord": 1}}, oval(1.0, 1.0, 0.0)]});
    assert!(build(code).unwrap_err().contains("2412"));
}

#[test]
fn many_outlines_cut_cleanly() {
    let body = body();
    for i in 0..14 {
        let k = i as f64;
        let r = [0.0, 0.03, 0.12][i % 3];
        let mut o = door(r);
        o["place"][7] = json!((k * 2.7).sin() * 0.04);
        o["place"][11] = json!((k * 3.3).cos() * 0.5);
        for part in ["panel", "opening"] {
            let m = build(cut(part, &body, o.clone())).unwrap_or_else(|e| panic!("{i} {part}: {e}"));
            assert_closed(&m);
        }
    }
}

#[test]
fn a_cut_body_can_be_cut_again() {
    // many cuts leave no hair-thin edges that a boolean would refuse
    let mut m = body();
    for i in 0..5 {
        let mut o = door(0.05);
        o["shape"]["corners"] = json!([[-0.2, 0.35, 0.05], [0.2, 0.35, 0.05], [0.2, 0.75, 0.05], [-0.2, 0.75, 0.05]]);
        o["place"][11] = json!(-1.2 + 0.5 * i as f64);
        m = cut("opening", &m, o);
    }
    let block = json!({"op": "box", "w": 3.0, "h": 0.3, "d": 0.4});
    let m = build(json!({"op": "boolean", "kind": "difference", "lhs": m, "rhs": block})).unwrap();
    assert_closed(&m);
}

/// A tapered horn that changes from an oval to a soft box, with a mouth at the wide end.
fn horn() -> Value {
    let a = json!({"kind": "oval", "w": 0.4, "h": 0.3, "n": 2.0});
    let b = json!({"kind": "corners", "bow": 0.02, "corners": [[-0.15, -0.1, 0.04], [0.15, -0.1, 0.04], [0.15, 0.1, 0.04], [-0.15, 0.1, 0.04]]});
    let s: Vec<Value> = (0..7)
        .map(|i| {
            let (t, k) = (i as f64 / 6.0, 1.0 - i as f64 / 9.0);
            json!({"shape": {"kind": "between", "a": a, "b": b, "share": t},
                "place": [k, 0, 0, 0.3 * t * t, 0, k, 0, 0, 0, 0, 1, t]})
        })
        .collect();
    json!({"op": "skin", "ends": [0.0, 0.05], "open": [true, false], "sections": s})
}

#[test]
fn an_open_end_becomes_a_mouth_when_hollowed() {
    let solid = build(horn()).unwrap();
    assert_closed(&solid);
    assert_shaded(&solid);
    let moved = json!({"op": "transform", "inner": horn(), "translation": [0, 0, 2]});
    for (inner, z) in [(horn(), 0.0f32), (moved, 2.0)] {
        let m = build(json!({"op": "shell", "thickness": 0.005, "inner": inner})).unwrap();
        assert_closed(&m);
        assert_shaded(&m);
        assert!(m.signed_volume() < solid.signed_volume() * 0.25);
        // no lid: nothing lies across the middle of the mouth
        let lid = m.indices.iter().any(|t| {
            let c = |k: usize| t.iter().map(|i| m.positions[*i as usize][k]).sum::<f32>() / 3.0;
            c(2) < z + 1e-4 && c(0).abs() < 0.1 && c(1).abs() < 0.1
        });
        assert!(!lid);
    }
    let cut = json!({"op": "boolean", "kind": "difference", "lhs": horn(), "rhs": {"op": "box", "w": 0.1, "h": 1, "d": 0.1}});
    let e = build(json!({"op": "shell", "thickness": 0.01, "inner": cut})).unwrap_err();
    assert!(e.contains("right after skin"), "{e}");
}

#[test]
fn details_follow_a_round_body() {
    let ball = json!({"op": "sphere", "r": 0.5, "segs": 64});
    let path = json!([[0, 0.5, 0], [0.3, 0.4, 0], [0.5, 0, 0]]);
    let far = |p: &[f32; 3]| p.iter().map(|x| x * x).sum::<f32>().sqrt();
    // a flat bar 6 cm wide and 1 cm thick, bottom at y = 0
    let bar = json!({"op": "transform", "inner": {"op": "box", "w": 0.06, "h": 0.01, "d": 0.2}, "translation": [0, 0.005, 0]});
    let m = build(json!({"op": "modify", "kind": "bend_along", "on": ball, "points": path, "inner": bar})).unwrap();
    assert_closed(&m);
    let (lo, hi) = m.positions.iter().map(far).fold((9.0f32, 0.0f32), |a, r| (a.0.min(r), a.1.max(r)));
    assert!(lo > 0.496 && lo < 0.5 && hi > 0.508 && hi < 0.5105, "{lo} {hi}");
    let (top, side) = (m.positions.iter().map(|p| p[1]).fold(0.0, f32::max), m.positions.iter().map(|p| p[0]).fold(0.0, f32::max));
    assert!(top > 0.5 && side > 0.5, "it reaches both ends: {top} {side}");

    // stiff plates sink until their corners touch
    let plate = json!({"op": "transform", "inner": {"op": "box", "w": 0.1, "h": 0.02, "d": 0.1}, "translation": [0, 0.01, 0]});
    let m = build(json!({"op": "modify", "kind": "along", "on": ball, "count": 4, "points": path, "inner": plate})).unwrap();
    assert_eq!(m.indices.len(), 48);
    for p in m.positions.chunks(24) {
        let low = p.iter().filter(|p| far(p) < 0.507).count();
        assert_eq!(low, 12, "the four lower corners are in the ball");
        assert!(p.iter().all(|p| far(p) > 0.48));
    }
}
