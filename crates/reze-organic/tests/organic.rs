//! Grown shapes are closed, true to size, keep sharp edges and never run tubes through each other.
use std::collections::HashMap;

use glam::DVec3;
use reze_types::MeshData;
use serde_json::{json, Value};

fn make(v: Value) -> MeshData {
    let m = reze_organic::build(&v).unwrap();
    m.validate().unwrap();
    m
}

fn points(m: &MeshData) -> Vec<DVec3> {
    m.positions.iter().map(|p| DVec3::from_array(p.map(|x| x as f64))).collect()
}

/// Every edge between two places is used once each way.
fn assert_closed(m: &MeshData) {
    let key = |i: u32| m.positions[i as usize].map(f32::to_bits);
    let mut edges: HashMap<_, [u32; 2]> = HashMap::new();
    for t in &m.indices {
        for e in 0..3 {
            let (a, b) = (key(t[e]), key(t[(e + 1) % 3]));
            assert_ne!(a, b, "a triangle without area");
            edges.entry((a.min(b), a.max(b))).or_default()[(a < b) as usize] += 1;
        }
    }
    let bad = edges.values().filter(|n| **n != [1, 1]).count();
    assert_eq!(bad, 0, "edges that are open or shared by more than two triangles");
}

fn volume(m: &MeshData) -> f64 {
    let p = points(m);
    m.indices.iter().map(|t| p[t[0] as usize].dot(p[t[1] as usize].cross(p[t[2] as usize])) / 6.0).sum()
}

fn worst_angle(m: &MeshData) -> f64 {
    let p = points(m);
    let mut worst = f64::MAX;
    for t in &m.indices {
        let q = t.map(|i| p[i as usize]);
        for k in 0..3 {
            worst = worst.min((q[(k + 1) % 3] - q[k]).angle_between(q[(k + 2) % 3] - q[k]).to_degrees());
        }
    }
    worst
}

#[test]
fn a_ball_lies_exactly_on_its_radius_with_exact_normals() {
    let m = make(json!({"kind": "blend", "radius": 0.02, "size": 0.01, "flat": 0.02, "items": [{"shape": "ball", "r": [0.2, 0.2, 0.2]}]}));
    assert_closed(&m);
    for (p, n) in points(&m).iter().zip(&m.normals) {
        assert!((p.length() - 0.2).abs() < 2e-6, "{}", p.length());
        let n = DVec3::from_array(n.map(|x| x as f64));
        assert!(n.dot(p.normalize()) > 0.99999);
    }
    assert!(worst_angle(&m) > 15.0, "{}", worst_angle(&m));
}

#[test]
fn an_ellipsoid_is_true_to_size() {
    let r = [0.3, 0.05, 0.12];
    let m = make(json!({"kind": "blend", "radius": 0.02, "size": 0.008, "items": [{"shape": "ball", "r": r}]}));
    assert_closed(&m);
    for p in points(&m) {
        let k = (p / DVec3::from_array(r)).length();
        assert!((k - 1.0).abs() < 1e-3, "{p} {k}");
    }
}

#[test]
fn melted_shapes_make_one_closed_skin_with_a_soft_neck() {
    let two = |radius: f64| {
        make(json!({"kind": "blend", "radius": radius, "size": 0.01, "items": [
            {"shape": "ball", "r": [0.1, 0.1, 0.1]},
            {"shape": "limb", "points": [[0.1, 0.0, 0.0, 0.05], [0.3, 0.05, 0.0, 0.03], [0.4, 0.2, 0.0, 0.02]]}]}))
    };
    let (sharp, soft) = (two(0.0), two(0.06));
    assert_closed(&sharp);
    assert_closed(&soft);
    assert!(volume(&soft) > volume(&sharp) * 1.01);
}

#[test]
fn sharp_edges_stay_sharp() {
    let m = make(json!({"kind": "blend", "radius": 0.0, "size": 0.02, "items": [
        {"shape": "block", "size": [0.4, 0.2, 0.3], "round": 0.0, "place": [0.8,-0.6,0.0,0.01, 0.6,0.8,0.0,0.02, 0.0,0.0,1.0,0.03]}]}));
    assert_closed(&m);
    assert!((volume(&m) / 0.024 - 1.0).abs() < 0.002, "{}", volume(&m));
}

#[test]
fn a_carved_hollow_is_closed_and_removes_the_right_amount() {
    let m = make(json!({"kind": "blend", "radius": 0.0, "size": 0.012, "items": [
        {"shape": "block", "size": [0.4, 0.4, 0.4], "round": 0.0},
        {"shape": "ball", "r": [0.1, 0.1, 0.1], "place": [1.,0.,0.,0., 0.,1.,0.,0.2, 0.,0.,1.,0.], "mode": "carve"}]}));
    assert_closed(&m);
    let want = 0.064 - 2.0 / 3.0 * std::f64::consts::PI * 1e-3;
    assert!((volume(&m) / want - 1.0).abs() < 0.004, "{} {want}", volume(&m));
}

#[test]
fn strokes_move_the_skin_by_their_depth() {
    let ball = |stroke: Value| {
        make(json!({"kind": "blend", "radius": 0.0, "size": 0.006, "items": [{"shape": "ball", "r": [0.2, 0.2, 0.2]}, stroke]}))
    };
    // a fold is read at its lowest point, a bump at its highest
    let top = |m: &MeshData, up: bool| {
        let y = points(m).into_iter().filter(|p| p.y > 0.0 && p.x.hypot(p.z) < 0.005).map(|p| p.y);
        if up { y.fold(f64::MIN, f64::max) } else { y.fold(f64::MAX, f64::min) }
    };
    for (how, want) in [("press", 0.18), ("raise", 0.22), ("pinch", 0.22), ("crease", 0.18)] {
        let m = ball(json!({"shape": "stroke", "how": how, "amount": 0.02, "width": 0.05, "count": 1, "points": [[-0.1, 0.17, 0.0], [0.0, 0.21, 0.0], [0.1, 0.17, 0.0]]}));
        assert_closed(&m);
        assert!((top(&m, want > 0.2) - want).abs() < 0.0015, "{how}: {}", top(&m, want > 0.2));
    }
    let m = ball(json!({"shape": "stroke", "how": "wrinkle", "amount": 0.006, "width": 0.05, "count": 4, "points": [[-0.1, 0.17, 0.0], [0.1, 0.17, 0.0]]}));
    assert_closed(&m);
}

#[test]
fn many_random_bodies_stay_closed() {
    for seed in 0..12 {
        let r = |k: u64| (((seed * 97 + k * 31 + 7) * 2654435761u64) >> 7 & 1023) as f64 / 1023.0;
        let items: Vec<Value> = (0..14)
            .map(|k| {
                let a = [r(k * 9) - 0.5, r(k * 9 + 1) - 0.5, r(k * 9 + 2) - 0.5];
                let b = [r(k * 9 + 3) - 0.5, r(k * 9 + 4) - 0.5, r(k * 9 + 5) - 0.5];
                let w = 0.03 + 0.05 * r(k * 9 + 6);
                let mode = if k % 5 == 4 { "carve" } else { "add" };
                json!({"shape": "limb", "mode": mode, "points": [[a[0], a[1], a[2], w], [b[0], b[1], b[2], w * 0.6]]})
            })
            .collect();
        for radius in [0.0, 0.04] {
            assert_closed(&make(json!({"kind": "blend", "radius": radius, "size": 0.02, "items": items})));
        }
    }
}

#[test]
fn rocks_differ_by_seed_and_repeat_exactly() {
    let rock = |seed: u64| make(json!({"kind": "blend", "radius": 0.0, "size": 0.03, "items": [{"shape": "rock", "size": [1.0, 0.7, 0.8], "seed": seed, "rough": 1.0}]}));
    let (a, b, c) = (rock(1), rock(1), rock(2));
    assert_closed(&a);
    assert_closed(&c);
    assert_eq!(a, b);
    assert_ne!(a.positions, c.positions);
}

#[test]
fn the_sheet_is_inside_the_square_and_does_not_overlap() {
    let m = make(json!({"kind": "blend", "radius": 0.03, "size": 0.012, "items": [
        {"shape": "limb", "points": [[0.0, 0.0, 0.0, 0.05], [0.3, 0.1, 0.0, 0.04], [0.3, 0.4, 0.1, 0.03], [0.0, 0.4, 0.0, 0.05]]}]}));
    const N: i32 = 700;
    let mut used = vec![0u32; (N * N) as usize];
    let mut twice = 0;
    for (i, t) in m.indices.iter().enumerate() {
        let q = t.map(|i| m.uvs[i as usize].map(|x| x as f64 * N as f64));
        assert!(q.iter().flatten().all(|x| (0.0..=N as f64).contains(x)));
        let side = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        let all = side(q[0], q[1], q[2]);
        let lo = |k: usize| q.iter().map(|p| p[k]).fold(f64::MAX, f64::min) as i32;
        let hi = |k: usize| q.iter().map(|p| p[k]).fold(f64::MIN, f64::max) as i32;
        for y in lo(1)..=hi(1).min(N - 1) {
            for x in lo(0)..=hi(0).min(N - 1) {
                let c = [x as f64 + 0.5, y as f64 + 0.5];
                if (0..3).all(|k| side(q[k], q[(k + 1) % 3], c) * all.signum() > 1e-9) {
                    let u = &mut used[(y * N + x) as usize];
                    twice += (*u != 0) as usize;
                    *u = i as u32 + 1;
                }
            }
        }
    }
    let covered = used.iter().filter(|u| **u > 0).count();
    assert!(twice * 200 < covered, "{twice} of {covered} spots are used twice");
}

/// Pairs of triangles that cut through each other and share no corner.
fn crossings(m: &MeshData, cell: f64) -> usize {
    let p = points(m);
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    for (i, t) in m.indices.iter().enumerate() {
        let q = t.map(|i| p[i as usize]);
        let lo = (q[0].min(q[1]).min(q[2]) / cell).floor().as_i64vec3();
        let hi = (q[0].max(q[1]).max(q[2]) / cell).floor().as_i64vec3();
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                for x in lo.x..=hi.x {
                    grid.entry([x, y, z]).or_default().push(i);
                }
            }
        }
    }
    let stabs = |a: DVec3, b: DVec3, t: [DVec3; 3]| {
        let n = (t[1] - t[0]).cross(t[2] - t[0]);
        let (da, db) = (n.dot(a - t[0]), n.dot(b - t[0]));
        if da * db >= 0.0 {
            return false;
        }
        let c = a + (b - a) * (da / (da - db));
        (0..3).all(|k| (t[(k + 1) % 3] - t[k]).cross(c - t[k]).dot(n) > 1e-9 * n.length_squared())
    };
    let mut hits = std::collections::HashSet::new();
    for list in grid.values() {
        for (k, &i) in list.iter().enumerate() {
            for &j in &list[k + 1..] {
                let (a, b) = (m.indices[i].map(|v| p[v as usize]), m.indices[j].map(|v| p[v as usize]));
                if a.iter().any(|x| b.contains(x)) {
                    continue;
                }
                if (0..3).any(|k| stabs(a[k], a[(k + 1) % 3], b) || stabs(b[k], b[(k + 1) % 3], a)) {
                    hits.insert((i, j));
                }
            }
        }
    }
    hits.len()
}

#[test]
fn trees_are_one_closed_skin_without_crossing_tubes() {
    for kind in ["broadleaf", "conifer", "palm", "bush", "dead"] {
        for seed in 1..5 {
            let m = make(json!({"kind": "tree", "tree": kind, "height": 8.0, "seed": seed, "triangles": 15000, "part": "wood"}));
            assert_closed(&m);
            assert!(volume(&m) > 0.0);
            let n = crossings(&m, 0.15);
            assert_eq!(n, 0, "{kind} {seed}: {n} crossings in {} triangles", m.indices.len());
        }
    }
}

#[test]
fn trees_keep_their_triangle_budget_and_carry_wind() {
    for kind in ["broadleaf", "conifer", "palm", "bush"] {
        for budget in [2000, 15000, 60000] {
            let part = |p: &str| make(json!({"kind": "tree", "tree": kind, "height": 8.0, "seed": 3, "triangles": budget, "part": p}));
            let (wood, leaves) = (part("wood"), part("leaves"));
            let n = wood.indices.len() + leaves.indices.len();
            assert!(n <= budget * 103 / 100 && (n * 2 > budget || n > 9000), "{kind} {budget}: {n}");
            // still at the foot, loose at the top
            let low = wood.positions.iter().zip(&wood.colors).filter(|(p, _)| p[1] < 0.1).map(|(_, c)| c[3]).fold(0.0, f32::max);
            assert!(low < 0.05, "{kind}: {low}");
            assert!(leaves.colors.iter().all(|c| c[3] > 0.0));
        }
    }
}

#[test]
fn bad_recipes_explain_themselves() {
    let e = |v: Value| reze_organic::build(&v).unwrap_err().to_string();
    assert!(e(json!({"kind": "blend", "radius": 0.1, "items": []})).contains("at least one ball"));
    assert!(e(json!({"kind": "blend", "radius": 0.1, "size": 1e-7, "items": [{"shape": "ball", "r": [1.0, 1.0, 1.0]}]})).contains("too small"));
    assert!(e(json!({"kind": "tree", "tree": "broadleaf", "height": -1.0, "part": "wood"})).contains("height"));
    assert!(e(json!({"kind": "blend", "radius": 0.1, "items": [{"shape": "ball", "r": [0.0, 1.0, 1.0]}]})).contains("more than zero"));
}

#[test]
fn a_fold_on_a_thin_fin_leaves_the_back_alone() {
    let m = make(json!({"kind": "blend", "radius": 0.0, "size": 0.0035, "items": [
        {"shape": "fin", "thick": 0.006, "round": 0.01, "points": [[-0.1, -0.1, 0.0], [0.1, -0.1, 0.0], [0.1, 0.1, 0.0], [-0.1, 0.1, 0.0]]},
        {"shape": "stroke", "how": "crease", "amount": 0.001, "width": 0.009, "count": 1, "points": [[0.0, -0.07, 0.003], [0.0, 0.07, 0.003]]}
    ]}));
    assert_closed(&m);
    let back = points(&m).into_iter().filter(|p| p.x.hypot(p.y) < 0.05 && p.z < 0.0).map(|p| (p.z + 0.003).abs()).fold(0.0, f64::max);
    assert!(back < 1e-4, "the back moved {back}");
}

#[test]
fn dye_colors_the_skin_and_leaves_the_form() {
    let ball = json!({"shape": "ball", "r": [0.2, 0.2, 0.2], "tint": [1.0, 1.0, 1.0]});
    let dye = json!({"shape": "ball", "r": [0.1, 0.1, 0.1], "place": [1.,0.,0.,0., 0.,1.,0.,0.2, 0.,0.,1.,0.],
        "mode": "dye", "radius": 0.02, "tint": [0.0, 0.0, 0.0]});
    let plain = make(json!({"kind": "blend", "radius": 0.0, "size": 0.012, "items": [ball.clone()]}));
    let dyed = make(json!({"kind": "blend", "radius": 0.0, "size": 0.012, "items": [ball, dye.clone()]}));
    assert_closed(&dyed);
    assert!((volume(&dyed) / volume(&plain) - 1.0).abs() < 1e-4);
    let colors = &dyed.colors;
    assert_eq!(colors.len(), dyed.positions.len());
    let (mut fading, mut dark) = (0, 0);
    for (p, c) in points(&dyed).iter().zip(colors) {
        // 0 at the edge of the dye, less inside it
        let edge = (*p - DVec3::new(0.0, 0.2, 0.0)).length() - 0.1;
        if edge > 0.0101 {
            assert!(c[0] > 0.999, "{p} {c:?}");
        } else if edge < -0.0101 {
            assert!(c[0] < 0.001, "{p} {c:?}");
            dark += 1;
        } else {
            fading += 1;
        }
    }
    assert!(dark > 50 && fading > 20, "{dark} {fading}");
    assert!(reze_organic::build(&json!({"kind": "blend", "radius": 0.0, "items": [dye]})).is_err());
}
