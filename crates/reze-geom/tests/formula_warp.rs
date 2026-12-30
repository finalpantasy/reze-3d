//! `formula_warp` bends points by formulas without opening cracks.
use reze_geom::eval_geom_op;
use reze_geom::formula::{formula_warp_mesh, Formula};
use reze_geom::primitives::make_box;
use reze_ops::GeomOp;
use reze_types::MeshData;
use std::collections::HashMap;

/// Every edge (by position) is used once in each direction.
fn assert_closed(m: &MeshData) {
    let key = |i: u32| m.positions[i as usize].map(|v| (v as f64 * 1e5).round() as i64);
    let mut edges: HashMap<([i64; 3], [i64; 3]), i32> = HashMap::new();
    for t in &m.indices {
        for e in 0..3 {
            let (a, b) = (key(t[e]), key(t[(e + 1) % 3]));
            *edges.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
        }
    }
    assert!(edges.values().all(|&n| n == 0), "open or cracked edges");
}

fn longest_edge(m: &MeshData) -> f64 {
    let p = |i: u32| glam::DVec3::from_array(m.positions[i as usize].map(f64::from));
    m.indices
        .iter()
        .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
        .map(|(a, b)| p(a).distance(p(b)))
        .fold(0.0, f64::max)
}

fn cube() -> MeshData {
    make_box(1.0, 1.0, 1.0, [1, 1, 1]).unwrap()
}

#[test]
fn identity_leaves_points_alone() {
    let base = cube();
    for axes in [[None, None, None], [Some("x"), Some("y"), Some("z")]] {
        let out = formula_warp_mesh(&base, axes, None, 38.0).unwrap();
        assert_eq!(out.indices.len(), base.indices.len());
        for (t, u) in base.indices.iter().zip(&out.indices) {
            for k in 0..3 {
                assert_eq!(base.positions[t[k] as usize], out.positions[u[k] as usize]);
                assert_eq!(base.uvs[t[k] as usize], out.uvs[u[k] as usize]);
            }
        }
    }
}

#[test]
fn known_bend_matches_hand_math() {
    let f = |s: &str, v| Formula::compile(s).unwrap().eval(v);
    let v = [0.5, 2.0, -1.0];
    assert!((f("x*(1-y*0.2)", v) - 0.3).abs() < 1e-12);
    assert!((f("z + 0.1*sin(x*3)", v) - (-1.0 + 0.1 * 1.5f64.sin())).abs() < 1e-12);
    assert_eq!(f("-x + 2*3 - 8/4/2", v), 4.5);
    assert_eq!(f("max(min(x, y), z) + abs(-2) + sqrt(16) + cos(pi)", v), 5.5);
    assert_eq!(f("2e-1 * --y", v), 0.4);

    let base = cube();
    let out = formula_warp_mesh(&base, [Some("x*(1-y*0.2)"), None, Some("z+y*y")], None, 38.0)
        .unwrap();
    let (mn, mx) = out.bounds();
    assert!((mx[0] - 0.55).abs() < 1e-6 && (mn[0] + 0.55).abs() < 1e-6);
    // the faces are split, so the middle of the parabola is there too
    assert!((mn[2] + 0.5).abs() < 1e-6 && (mx[2] - 0.75).abs() < 1e-6);
}

#[test]
fn closed_box_stays_closed_after_max_edge() {
    let base = make_box(2.0, 0.3, 0.7, [3, 1, 2]).unwrap();
    let axes = [None, Some("y+0.2*sin(x*3)*(1-z*z)"), Some("z*(1-0.1*x)")];
    for max_edge in [0.9, 0.31, 0.06] {
        let flat = formula_warp_mesh(&base, [None; 3], Some(max_edge), 38.0).unwrap();
        assert_closed(&flat);
        assert!(longest_edge(&flat) <= max_edge + 1e-6);
        assert!((flat.signed_volume() - base.signed_volume()).abs() < 1e-5);
        assert_eq!(flat.mat_slots.len(), flat.indices.len());
        let out = formula_warp_mesh(&base, axes, Some(max_edge), 38.0).unwrap();
        assert_closed(&out);
        assert!(out.signed_volume() > 0.0);
    }
}

#[test]
fn mirroring_formula_keeps_faces_outward() {
    let out = formula_warp_mesh(&cube(), [Some("-x"), None, None], None, 38.0).unwrap();
    assert!((out.signed_volume() - 1.0).abs() < 1e-6);
}

#[test]
fn tangents_are_rebuilt_when_present() {
    let mut base = cube();
    base.tangents = vec![[1.0, 0.0, 0.0, 1.0]; base.positions.len()];
    let out = formula_warp_mesh(&base, [Some("x+y"), None, None], Some(0.4), 38.0).unwrap();
    assert_eq!(out.tangents.len(), out.positions.len());
}

#[test]
fn errors_are_clear() {
    let err = |s: &str| Formula::compile(s).unwrap_err().to_string();
    assert!(err("x + w").contains("unknown name 'w'"));
    assert!(err("tan(x)").contains("unknown name 'tan'"));
    assert!(err("(x + 1").contains("missing ')'"));
    assert!(err("x + 1)").contains("extra ')'"));
    assert!(err("min(x)").contains("two arguments"));
    assert!(err("sin x").contains("needs '('"));
    assert!(err("").contains("unexpected end"));
    assert!(err("$k*x").contains("unexpected '$'"));
    assert!(err("1.2.3").contains("invalid number"));
    assert!(Formula::compile(&format!("{}x{}", "(".repeat(2000), ")".repeat(2000))).is_err());
    for bad in ["x/(y-y)", "sqrt(-1)", "max(sqrt(-1), 1)", "1e300*1e300"] {
        let e = formula_warp_mesh(&cube(), [None, Some(bad), None], None, 38.0).unwrap_err();
        assert!(e.to_string().contains("y formula gives a non-finite value"), "{bad}: {e}");
    }
    assert!(formula_warp_mesh(&cube(), [None; 3], Some(0.0), 38.0).is_err());
    assert!(formula_warp_mesh(&cube(), [None; 3], Some(1e-5), 38.0).is_err());
}

#[test]
fn json_op_round_trips_and_evaluates() {
    let op: GeomOp = serde_json::from_str(
        r#"{"op":"formula_warp","inner":{"op":"box","w":1,"h":1,"d":1},"x":"x*2","max_edge":"300 mm"}"#,
    )
    .unwrap();
    let again: GeomOp = serde_json::from_str(&serde_json::to_string(&op).unwrap()).unwrap();
    assert_eq!(op, again);
    let (m, _) = eval_geom_op(&op, true).unwrap();
    assert_closed(&m);
    assert!((m.signed_volume() - 2.0).abs() < 1e-5);
}

/// `cargo test --release -p reze-geom --test formula_warp -- --ignored --nocapture`
#[test]
#[ignore]
fn time_one_million_points() {
    let base = make_box(2.0, 1.0, 1.0, [640, 320, 320]).unwrap();
    let axes = [Some("x*(1-y*0.2)"), Some("y"), Some("z + 0.1*sin(x*3)")];
    let f = reze_geom::formula::compile_axes(axes).unwrap();
    let t = std::time::Instant::now();
    let mut sum = 0.0;
    for i in 0..1_000_000u32 {
        let v = [i as f64 * 1e-6, 0.5, -0.5];
        sum += f.iter().flatten().map(|f| f.eval(v)).sum::<f64>();
    }
    println!("formulas only, 1000000 points: {:?} ({sum:.1})", t.elapsed());
    let t = std::time::Instant::now();
    formula_warp_mesh(&base, axes, None, 38.0).unwrap();
    println!("whole op with normals, {} points: {:?}", base.positions.len(), t.elapsed());
}

/// A box whose corners share one averaged normal.
fn smeared_box() -> MeshData {
    let mut m = make_box(1.0, 1.0, 1.0, [1, 1, 1]).unwrap();
    m.normals = m
        .positions
        .iter()
        .map(|p| p.map(|x| x.signum() / 3f32.sqrt()))
        .collect();
    m
}

fn worst_shading(m: &MeshData) -> f32 {
    let mut worst = 1f32;
    for t in &m.indices {
        let [a, b, c] = t.map(|i| glam::Vec3::from(m.positions[i as usize]));
        let face = (b - a).cross(c - a).normalize_or_zero();
        for i in t {
            worst = worst.min(face.dot(glam::Vec3::from(m.normals[*i as usize])));
        }
    }
    worst
}

#[test]
fn a_warp_does_not_keep_shading_averaged_over_hard_edges() {
    let still = formula_warp_mesh(&smeared_box(), [Some("x"), Some("y"), Some("z")], None, 38.0).unwrap();
    assert!(worst_shading(&still) > 0.999, "{}", worst_shading(&still));
    let bent = formula_warp_mesh(&smeared_box(), [Some("x+0.1*y"), None, None], None, 38.0).unwrap();
    assert!(worst_shading(&bent) > 0.999, "{}", worst_shading(&bent));
}

#[test]
fn far_too_fine_an_edge_is_refused_soon() {
    let plank = make_box(20.0, 0.02, 1.0, [1, 1, 1]).unwrap();
    let start = std::time::Instant::now();
    let e = formula_warp_mesh(&plank, [None, Some("y+0.1*x*x"), None], Some(0.002), 38.0).unwrap_err().to_string();
    assert!(e.contains("max_edge"), "{e}");
    assert!(start.elapsed().as_secs() < 60, "took {:?}", start.elapsed());
}

#[test]
fn rebuilt_bitangents_follow_green_up_on_both_sides_of_a_uv_mirror() {
    for (v, sign) in [(1., -1.), (-1., 1.)] {
        let mesh = MeshData {
            positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            indices: vec![[0, 1, 2]],
            normals: vec![[0., 0., 1.]; 3],
            uvs: vec![[0., 0.], [1., 0.], [0., v]],
            tangents: vec![[0., 1., 0., 1.]; 3],
            ..Default::default()
        };
        let out = formula_warp_mesh(&mesh, [Some("x+0.1*y"), None, None], None, 38.).unwrap();
        // The exporter and Blender both use cross(N,T)*w along decreasing V.
        assert_eq!(out.tangents, [[1., 0., 0., sign]; 3]);
    }
}
