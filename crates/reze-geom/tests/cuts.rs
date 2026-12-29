//! Cuts: few triangles, smooth shading kept, closed results that can be cut again.
use reze_geom::{csg::boolean_csg, eval_geom_op};
use reze_ops::BooleanOp;
use reze_types::MeshData;
use serde_json::{json, Value};
use std::collections::HashMap;

fn build(v: Value) -> MeshData {
    let op: reze_ops::GeomOp = serde_json::from_value(v).unwrap();
    eval_geom_op(&op, true).unwrap().0
}
fn at(p: [f64; 3], inner: Value) -> Value {
    json!({"op": "transform", "translation": p, "inner": inner})
}
fn cut(kind: &str, lhs: Value, rhs: Value) -> Value {
    json!({"op": "boolean", "kind": kind, "lhs": lhs, "rhs": rhs})
}
fn cube(w: f64, h: f64, d: f64) -> Value {
    json!({"op": "box", "w": w, "h": h, "d": d})
}
/// Points along edges that do not run equally often both ways, compared bit for bit.
fn open_edges(m: &MeshData) -> usize {
    let key = |i: u32| m.positions[i as usize].map(|x| (x + 0.0).to_bits());
    let mut n = HashMap::new();
    for t in &m.indices {
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            assert_ne!(a, b, "a triangle is collapsed to a line");
            *n.entry(if a < b { (a, b) } else { (b, a) }).or_insert(0) += if a < b { 1 } else { -1 };
        }
    }
    n.values().filter(|v| **v != 0).count()
}
fn sub(a: [f32; 3], b: [f32; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| a[i] as f64 - b[i] as f64)
}
/// The smallest height of any triangle.
fn thinnest(m: &MeshData) -> f64 {
    let height = |t: &[u32; 3]| {
        let p = t.map(|i| m.positions[i as usize]);
        let (a, b, c) = (sub(p[1], p[0]), sub(p[2], p[0]), sub(p[2], p[1]));
        let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let len = |v: [f64; 3]| v.iter().map(|x| x * x).sum::<f64>().sqrt();
        len(n) / len(a).max(len(b)).max(len(c))
    };
    m.indices.iter().map(height).fold(f64::MAX, f64::min)
}
fn ball(r: f64, n: u32) -> Value {
    json!({"op": "sphere", "r": r, "segs": n})
}

#[test]
fn flat_neighbours_are_joined_after_a_cut() {
    let hole = json!({"op": "transform", "translation": [0, -0.5, 0], "inner": {"op": "cylinder", "r": 0.3, "h": 0.8, "segs": 24}});
    let m = build(cut("difference", cube(1.0, 1.0, 1.0), hole));
    assert!(m.indices.len() <= 120, "round hole: {}", m.indices.len());
    assert_eq!(open_edges(&m), 0);
    assert!(thinnest(&m) > 1e-3, "{}", thinnest(&m));
    let m = build(cut("difference", cube(1.0, 1.0, 0.1), cube(0.8, 0.8, 1.0)));
    assert_eq!(m.indices.len(), 32, "frame");
    // three cuts one after the other through one face do not pile up
    let mut v = cube(4.0, 1.0, 0.1);
    for i in 0..3 {
        v = cut("difference", v, at([i as f64 - 1.03, 0.013, 0.0], cube(0.5, 0.5, 1.0)));
    }
    let m = build(v);
    assert_eq!(m.indices.len(), 8 + 3 * 8 + 2 * 20, "three windows");
    assert_eq!(open_edges(&m), 0);
}

#[test]
fn a_cut_keeps_the_smooth_shading_of_the_body() {
    let window = at([0.0, 0.1, 1.0], cube(0.3, 0.4, 1.0));
    let whole = build(ball(1.0, 32));
    let m = build(cut("difference", ball(1.0, 32), window));
    assert_eq!(open_edges(&m), 0);
    let mut skin = 0;
    for t in &m.indices {
        let p = t.map(|i| m.positions[i as usize]);
        let mid = [0, 1, 2].map(|k| (p[0][k] + p[1][k] + p[2][k]) / 3.0);
        // the skin of a ball this fine is never deeper than this
        if mid.iter().map(|x| x * x).sum::<f32>().sqrt() < 0.985 {
            continue;
        }
        for &i in t {
            let (p, n) = (m.positions[i as usize], m.normals[i as usize]);
            let r = p.iter().map(|x| x * x).sum::<f32>().sqrt();
            let dot: f32 = (0..3).map(|k| p[k] * n[k]).sum::<f32>() / r;
            assert!(dot > 0.9995, "normal is {} degrees off at {p:?}", dot.acos().to_degrees());
            skin += 1;
        }
    }
    assert!(skin > whole.indices.len() * 2);
}

#[test]
fn a_cut_keeps_the_texture_position_and_material_slots_of_the_body() {
    let mut a = build(json!({"op": "project_uv", "mode": "box", "scale": 3.0, "inner": cube(1.0, 1.0, 1.0)}));
    for (t, s) in a.indices.iter().zip(&mut a.mat_slots) {
        *s = t.iter().all(|&i| a.positions[i as usize][1] > 0.4) as u16;
    }
    let b = build(at([0.21, 0.5, 0.17], cube(0.3, 0.4, 0.2)));
    let m = boolean_csg(BooleanOp::Difference, &a, &b).unwrap();
    let top = |m: &MeshData| {
        let mut v = Vec::new();
        for (t, s) in m.indices.iter().zip(&m.mat_slots) {
            if t.iter().all(|&i| m.positions[i as usize][1] > 0.499) {
                assert_eq!(*s, 1);
                v.extend(t.iter().map(|&i| (m.positions[i as usize], m.uvs[i as usize])));
            }
        }
        v
    };
    // the texture is still the same straight-line function of the position
    let (old, new) = (top(&a), top(&m));
    assert!(new.len() > old.len());
    for (p, uv) in new {
        assert!((uv[0].abs() - 3.0 * p[0].abs()).abs() < 1e-5 && (uv[1].abs() - 3.0 * p[2].abs()).abs() < 1e-5, "{p:?} {uv:?}");
    }
}

#[test]
fn cuts_can_follow_each_other() {
    let shell = |r: f64| cut("difference", ball(r, 24), ball(r - 0.03, 24));
    let post = cut("difference", cube(0.7, 3.0, 0.5), cube(0.66, 2.9, 0.46));
    let mut v = cut("intersection", shell(1.0), post);
    for i in 0..5 {
        v = cut("difference", v, at([0.05 * i as f64, 0.95 - 0.01 * i as f64, 0.21], cube(0.07, 0.2, 0.3)));
        let m = build(v.clone());
        assert_eq!(open_edges(&m), 0, "after cut {i}");
        assert!(m.signed_volume() > 0.0);
    }
}

#[test]
fn many_tiles_trimmed_to_one_outline_stay() {
    let tiles: Vec<Value> = (0..60)
        .map(|i| at([(i % 10) as f64 * 0.45, 0.0, (i / 10) as f64 * 0.45], cube(0.446, 0.01, 0.446)))
        .collect();
    let area = at([2.0, 0.0, 1.0], cube(3.0, 1.0, 1.6));
    let m = build(cut("intersection", json!({"op": "merge", "ops": tiles}), area));
    assert_eq!(open_edges(&m), 0);
    assert!((m.signed_volume() - 3.0 * 1.6 * 0.01).abs() < 1e-3, "{}", m.signed_volume());
}

#[test]
fn a_half_micrometre_gap_keeps_both_faces() {
    let m = build(cut("union", cube(1.0, 1.0, 1.0), at([1.000_000_5, 0.0, 0.0], cube(1.0, 1.0, 1.0))));
    let faces = |s: f32| {
        let inner = |t: &&[u32; 3]| t.iter().all(|&i| (m.positions[i as usize][0] - 0.5).abs() < 1e-5 && m.normals[i as usize][0] * s > 0.9);
        m.indices.iter().filter(inner).count()
    };
    assert_eq!((faces(1.0), faces(-1.0)), (2, 2));
    assert_eq!(open_edges(&m), 0);
}

#[test]
fn a_small_cut_in_a_large_body_leaves_the_rest_alone() {
    let body = build(ball(1.0, 96));
    let b = build(at([0.0, 0.0, 1.0], cube(0.05, 0.05, 0.2)));
    let m = boolean_csg(BooleanOp::Difference, &body, &b).unwrap();
    assert_eq!(open_edges(&m), 0);
    assert!(m.indices.len() < body.indices.len() + 100, "{} -> {}", body.indices.len(), m.indices.len());
    let again = boolean_csg(BooleanOp::Difference, &body, &b).unwrap();
    assert_eq!(m, again);
    // and the piece that comes out is the piece that was taken
    let bit = boolean_csg(BooleanOp::Intersection, &body, &b).unwrap();
    let back = boolean_csg(BooleanOp::Intersection, &b, &body).unwrap();
    let gone = body.signed_volume() - m.signed_volume();
    assert!((bit.signed_volume() - gone).abs() < 1e-7 && (back.signed_volume() - gone).abs() < 1e-7);
}

#[test]
fn a_piece_that_a_cut_takes_away_whole_does_not_stop_the_others() {
    let corner = |x: f64| at([x, 0.0, 0.0], cube(0.2, 0.2, 0.2));
    // inside the box around the ball, but outside the ball
    let outside = at([0.9, 0.9, 0.9], cube(0.15, 0.15, 0.15));
    let both = json!({"op": "merge", "ops": [
        cut("intersection", outside.clone(), ball(1.0, 24)),
        cut("intersection", corner(0.0), ball(1.0, 24)),
    ]});
    let m = build(both);
    assert!((m.signed_volume() - 0.008).abs() < 1e-6);
    // and cutting with nothing changes nothing
    let m = build(cut("difference", corner(0.0), cut("intersection", outside, ball(1.0, 24))));
    assert!((m.signed_volume() - 0.008).abs() < 1e-6);
}

#[test]
fn rounded_plate_with_a_slot() {
    let pill = |d: f64, r: f64| json!({"op": "cylinder", "r": r, "h": d, "segs": 48});
    let m = build(cut("difference", at([0.0, -0.002, 0.0], pill(0.004, 0.05)), at([0.0, -0.01, 0.0], pill(0.02, 0.02))));
    // two rings of 96 and two walls of 96
    assert_eq!(m.indices.len(), 384);
    assert_eq!(open_edges(&m), 0);
}

#[test]
fn many_cuts_at_once_give_the_same_result_every_time() {
    let body = build(ball(1.0, 40));
    let other = build(at([0.4, 0.3, 0.2], ball(0.9, 40)));
    let first = boolean_csg(BooleanOp::Difference, &body, &other).unwrap();
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..25 {
                    assert!(boolean_csg(BooleanOp::Difference, &body, &other).unwrap() == first);
                }
            });
        }
    });
}

/// Low six bits: the look. Above them: the name given to a face.
#[test]
fn looks_and_named_faces_come_through_a_cut() {
    let slots = |m: &mut MeshData, f: &dyn Fn([f64; 3]) -> u16| {
        m.mat_slots = m
            .indices
            .iter()
            .map(|t| f([0, 1, 2].map(|k| t.iter().map(|&i| m.positions[i as usize][k] as f64).sum::<f64>() / 3.0)))
            .collect();
    };
    let area = |m: &MeshData, slot: u16| -> f64 {
        let of = |t: &[u32; 3]| {
            let p = t.map(|i| m.positions[i as usize]);
            let (a, b) = (sub(p[1], p[0]), sub(p[2], p[0]));
            let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
            n.iter().map(|x| x * x).sum::<f64>().sqrt() * 0.5
        };
        m.indices.iter().zip(&m.mat_slots).filter(|x| *x.1 == slot).map(|x| of(x.0)).sum()
    };
    const LID: u16 = 1 << 6;
    const DEEP: u16 = 1 << 7;
    // look 1, but the +x side has look 2 and the top is named
    let mut body = build(cube(1.0, 1.0, 1.0));
    slots(&mut body, &|c| if c[0] > 0.49 { 2 } else if c[1] > 0.49 { 1 | LID } else { 1 });
    // a pocket into the +x side; its far wall is named and has a look of its own, which must not come along
    let mut tool = build(at([0.5, 0.0, 0.0], cube(0.4, 0.4, 0.4)));
    slots(&mut tool, &|c| if c[0] < 0.31 { 3 | DEEP } else { 3 });
    let m = boolean_csg(BooleanOp::Difference, &body, &tool).unwrap();
    assert_eq!(open_edges(&m), 0);
    let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-5, "{a} {b}");
    near(area(&m, 1 | LID), 1.0);
    near(area(&m, 1), 4.0);
    // the cut side and the four pocket walls that meet it
    near(area(&m, 2), 1.0 - 0.16 + 4.0 * 0.4 * 0.2);
    near(area(&m, 1 | DEEP) + area(&m, 2 | DEEP), 0.16);
    assert!(m.mat_slots.iter().all(|s| s & 63 != 3));
    // a join keeps what both sides had
    let m = boolean_csg(BooleanOp::Union, &body, &tool).unwrap();
    near(area(&m, 3), 0.16 + 4.0 * 0.4 * 0.2);
}

fn half_cube() -> Value {
    json!({"op": "modify", "kind": "slice", "point": [0, -0.01, 0], "normal": [0, 1, 0], "inner": cube(0.04, 0.04, 0.04)})
}

#[test]
fn a_sliced_shape_can_be_cut_and_can_cut() {
    let m = build(cut("difference", half_cube(), cube(0.02, 0.02, 0.09)));
    assert_eq!(open_edges(&m), 0);
    let n = build(cut("difference", cube(0.09, 0.02, 0.02), half_cube()));
    assert_eq!(open_edges(&n), 0);
    assert!(m.indices.len() > 12 && n.indices.len() > 12);
}

#[test]
fn a_shape_that_cannot_be_cut_is_named() {
    let slab = cube(1.0, 1.0, 1.0);
    let open = json!({"op": "modify", "kind": "slice", "point": [0, 0, 0], "normal": [1, 0, 0],
        "inner": {"op": "raw_mesh", "mesh": {"positions": [[-1, 0, -1], [-1, 0, 1], [1, 0, 1], [1, 0, -1]], "normals": vec![[0, 1, 0]; 4], "uvs": vec![[0, 0]; 4], "mat_slots": [0, 0], "closed": false, "indices": [[0, 1, 2], [0, 2, 3]]}}});
    for (lhs, rhs, role) in [(&open, &slab, "the shape that is cut"), (&slab, &open, "the second shape")] {
        let op = serde_json::from_value(cut("difference", lhs.clone(), rhs.clone())).unwrap();
        let e = eval_geom_op(&op, true).err().expect("an open sheet has no inside").to_string();
        assert!(e.contains(&format!("({role}: slice of raw_mesh)")), "{e}");
    }
}

/// The largest angle, in degrees, between a triangle and its shading. Splinters under 10 micrometres
/// have no direction worth measuring; `thinnest` watches those.
fn worst_lean(m: &MeshData) -> f64 {
    let unit = |v: [f64; 3]| {
        let l = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        v.map(|x| x / l)
    };
    let mut worst = 0.0f64;
    for t in &m.indices {
        if thinnest(&MeshData { indices: vec![*t], ..m.clone() }) < 1e-5 {
            continue;
        }
        let p = t.map(|i| m.positions[i as usize]);
        let (a, b) = (sub(p[1], p[0]), sub(p[2], p[0]));
        let n = unit([a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]);
        for i in t {
            let s = m.normals[*i as usize];
            let dot: f64 = (0..3).map(|k| n[k] * s[k] as f64).sum();
            worst = worst.max(dot.clamp(-1.0, 1.0).acos().to_degrees());
        }
    }
    worst
}

#[test]
fn no_hairlines_across_a_cut_ring_or_a_shallow_pocket() {
    let lathe = |n: u32, p: &[[f64; 2]]| json!({"op": "lathe", "profile": p, "segs": n, "angle": std::f64::consts::TAU});
    let ring = lathe(40, &[[1.186, 0.861], [1.168, 0.97], [1.135, 1.07], [1.09, 1.14], [1.055, 1.155], [1.02, 1.14], [0.975, 0.98], [0.973, 0.861], [1.186, 0.861]]);
    let skin = |d: f64| lathe(48, &[[0.0, -3.0 + d], [0.6 - d, -2.8 + d], [1.1 - d, -2.2 + d], [1.4 - d, -1.2], [1.5 - d, 0.0], [1.4 - d, 1.2], [1.1 - d, 2.2 - d], [0.6 - d, 2.8 - d], [0.0, 3.0 - d]]);
    let corners = [[-0.4, -0.3, 0.06], [0.4, -0.3, 0.06], [0.3, 0.3, 0.06], [-0.3, 0.3, 0.06]];
    let plug = at([0.0, 0.3, 1.6], json!({"op": "outline_solid", "corners": corners, "depth": 1.0}));
    let shapes = [
        ("ring", ring.clone(), cut("difference", ring, at([0.0, 1.6, 0.0], cube(3.0, 1.0, 3.0)))),
        ("pocket", skin(0.0), cut("difference", skin(0.0), cut("difference", plug, skin(0.005)))),
    ];
    for (name, before, after) in shapes {
        let (before, after) = (build(before), build(after));
        let (was, is) = (worst_lean(&before), worst_lean(&after));
        println!("{name}: thinnest {:.7} m, shading leans {was:.1} before, {is:.1} after", thinnest(&after));
        assert_eq!(open_edges(&after), 0, "{name}");
        assert!(thinnest(&after) > 1e-6, "{name}: {}", thinnest(&after));
        assert!(is < was + 1.0, "{name}: shading leans {is:.1} degrees, {was:.1} before the cut");
    }
}

#[test]
fn drilling_a_turned_part_keeps_its_shading() {
    // short steps beside long ones: the soft shading leans there, also where the drill goes in
    let mut profile = vec![[0.022, 0.0], [0.024, 0.0], [0.024, 0.002]];
    for k in 0..14 {
        profile.push([if k % 2 == 0 { 0.023955 } else { 0.024 }, 0.00212 + 0.00042 * k as f64]);
    }
    profile.extend([[0.024, 0.01], [0.022, 0.01], [0.022, 0.0]]);
    let ring = json!({"op": "lathe", "segs": 128, "angle": std::f64::consts::TAU, "profile": profile});
    let drill = |k: usize| {
        let turn = |r: [f64; 3], inner: Value| json!({"op": "transform", "rotation": r, "inner": inner});
        let bit = turn([0.0, 0.0, -std::f64::consts::FRAC_PI_2], json!({"op": "cylinder", "r": 0.0017, "h": 0.008, "segs": 28}));
        turn([0.0, k as f64 * std::f64::consts::TAU / 12.0, 0.0], at([0.019, 0.005, 0.0], bit))
    };
    let holes: Vec<Value> = (0..12).map(drill).collect();
    let before = build(ring.clone());
    let after = build(cut("difference", ring, json!({"op": "merge", "ops": holes})));
    assert_eq!(open_edges(&after), 0);
    let mut old: HashMap<[u32; 3], Vec<[f32; 3]>> = HashMap::new();
    for (p, n) in before.positions.iter().zip(&before.normals) {
        old.entry(p.map(|x| (x + 0.0).to_bits())).or_default().push(*n);
    }
    let (mut kept, mut worst) = (0, 0.0f64);
    for (p, n) in after.positions.iter().zip(&after.normals) {
        let Some(were) = old.get(&p.map(|x| (x + 0.0).to_bits())) else { continue };
        let off = |w: &[f32; 3]| sub(*n, *w).iter().map(|x| x * x).sum::<f64>().sqrt();
        worst = worst.max(were.iter().map(off).fold(f64::MAX, f64::min));
        kept += 1;
    }
    println!("{kept} points kept, shading off by {worst:.4}");
    assert!(kept > before.positions.len() / 2, "{kept} of {}", before.positions.len());
    assert!(worst < 0.01, "{worst}");
}

#[test]
fn a_hard_colour_border_stays_hard() {
    // two halves of a slab in red and blue, sharing the places but not the corners on the border
    let mut raw = json!({"positions": [], "normals": [], "uvs": [], "colors": [], "indices": [], "mat_slots": [], "closed": true});
    let mut quad = |p: [[f64; 3]; 4], n: [i32; 3], c: [f64; 4]| {
        let at = raw["positions"].as_array().unwrap().len();
        for q in p {
            for (key, v) in [("positions", json!(q)), ("normals", json!(n)), ("uvs", json!([0, 0])), ("colors", json!(c))] {
                raw[key].as_array_mut().unwrap().push(v);
            }
        }
        for t in [[0, 1, 2], [0, 2, 3]] {
            raw["indices"].as_array_mut().unwrap().push(json!(t.map(|i| at + i)));
            raw["mat_slots"].as_array_mut().unwrap().push(json!(0));
        }
    };
    let (red, blue) = ([1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]);
    for (a, b, c) in [(-1.0, 0.0, red), (0.0, 1.0, blue)] {
        quad([[a, 0.0, 1.0], [b, 0.0, 1.0], [b, 1.0, 1.0], [a, 1.0, 1.0]], [0, 0, 1], c);
        quad([[b, 0.0, 0.0], [a, 0.0, 0.0], [a, 1.0, 0.0], [b, 1.0, 0.0]], [0, 0, -1], c);
        quad([[a, 1.0, 1.0], [b, 1.0, 1.0], [b, 1.0, 0.0], [a, 1.0, 0.0]], [0, 1, 0], c);
        quad([[a, 0.0, 0.0], [b, 0.0, 0.0], [b, 0.0, 1.0], [a, 0.0, 1.0]], [0, -1, 0], c);
    }
    quad([[-1.0, 0.0, 0.0], [-1.0, 0.0, 1.0], [-1.0, 1.0, 1.0], [-1.0, 1.0, 0.0]], [-1, 0, 0], red);
    quad([[1.0, 0.0, 1.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [1.0, 1.0, 1.0]], [1, 0, 0], blue);
    let m = build(cut("difference", json!({"op": "raw_mesh", "mesh": raw}), at([0.0, 0.5, 0.5], cube(0.2, 0.2, 4.0))));
    assert_eq!(open_edges(&m), 0);
    for (t, n) in m.indices.iter().map(|t| (t, m.normals[t[0] as usize])) {
        let on_the_hole = n[2].abs() < 0.5 && t.iter().all(|&i| m.positions[i as usize][0].abs() < 0.11);
        let c = t.map(|i| m.colors[i as usize]);
        assert!(on_the_hole || c.iter().all(|x| *x == c[0]), "{c:?} at {:?}", t.map(|i| m.positions[i as usize]));
    }
}
