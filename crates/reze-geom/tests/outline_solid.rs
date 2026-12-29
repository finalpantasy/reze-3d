//! `outline_solid` gives a closed, right-sized solid with rounded corners and rims.
use reze_geom::eval_geom_op;
use reze_ops::GeomOp;
use reze_types::MeshData;
use std::collections::HashMap;

fn make(extra: &str) -> MeshData {
    let json = format!(
        r#"{{"op":"outline_solid","corners":[[0,0,0.05],[1,0,0.1],[1,0.6,0],[0.5,0.3,0.05],[0,0.6,0.05]],"depth":0.2{extra}}}"#
    );
    let op: GeomOp = serde_json::from_str(&json).unwrap();
    eval_geom_op(&op, true).unwrap().0
}

fn assert_closed(m: &MeshData) {
    let key = |i: u32| m.positions[i as usize].map(|v| (v as f64 * 1e5).round() as i64);
    let mut edges: HashMap<_, i32> = HashMap::new();
    for t in &m.indices {
        for e in 0..3 {
            let (a, b) = (key(t[e]), key(t[(e + 1) % 3]));
            *edges.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
        }
    }
    assert!(edges.values().all(|&n| n == 0), "open or cracked edges");
}

fn volume(m: &MeshData) -> f64 {
    let p = |i: u32| m.positions[i as usize].map(|v| v as f64);
    m.indices
        .iter()
        .map(|t| {
            let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
            (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]))
                / 6.0
        })
        .sum()
}

#[test]
fn closed_and_right_size_with_and_without_rounded_rims() {
    // The outline with a notch covers 0.45 m2 before its corners are rounded.
    for extra in ["", r#","edge":"8 mm""#, r#","edge":"8 mm","max_slice":0.05"#] {
        let m = make(extra);
        assert_closed(&m);
        let (lo, hi) = m.bounds();
        assert!((lo[2] + 0.1).abs() < 1e-5 && (hi[2] - 0.1).abs() < 1e-5, "{extra}: {lo:?} {hi:?}");
        assert!(lo[0] > -1e-5 && hi[0] < 1.0 + 1e-5, "{extra}: {lo:?} {hi:?}");
        let v = volume(&m);
        assert!((0.085..0.0901).contains(&v), "{extra}: volume {v}");
    }
}

#[test]
fn max_slice_adds_points_through_the_thickness() {
    let levels = |m: &MeshData| {
        let mut z: Vec<i64> = m.positions.iter().map(|p| (p[2] as f64 * 1e5).round() as i64).collect();
        z.sort_unstable();
        z.dedup();
        z.len()
    };
    assert_eq!(levels(&make("")), 2);
    assert!(levels(&make(r#","max_slice":0.05"#)) >= 5);
}

#[test]
fn bad_input_is_refused() {
    for bad in [
        r#"{"op":"outline_solid","corners":[[0,0,0],[1,0,0]],"depth":0.1}"#,
        r#"{"op":"outline_solid","corners":[[0,0,0],[1,0,0],[1,1,0]],"depth":0}"#,
    ] {
        let op: GeomOp = serde_json::from_str(bad).unwrap();
        assert!(eval_geom_op(&op, true).is_err(), "{bad}");
    }
}
