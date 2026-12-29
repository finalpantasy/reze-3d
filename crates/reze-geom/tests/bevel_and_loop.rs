//! Rounded edges are true arcs, corners are smooth, and closed tubes are joined.
use reze_geom::eval_geom_op;
use reze_types::MeshData;
use std::collections::HashMap;

fn build(json: &str) -> (MeshData, Vec<String>) {
    let op: reze_ops::GeomOp = serde_json::from_str(json).unwrap();
    eval_geom_op(&op, true).unwrap()
}

fn open_edges(m: &MeshData) -> usize {
    let key = |i: u32| m.positions[i as usize].map(|x| (x * 1e6).round() as i64);
    let mut n: HashMap<_, i32> = HashMap::new();
    for t in &m.indices {
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            if a != b {
                *n.entry(if a < b { (a, b) } else { (b, a) }).or_default() += if a < b { 1 } else { -1 };
            }
        }
    }
    n.values().filter(|v| **v != 0).count()
}

#[test]
fn a_beveled_box_is_a_true_rounded_box() {
    for segs in [2, 3, 4, 8] {
        let (m, w) = build(&format!(
            r#"{{"op":"bevel","width":0.02,"segments":{segs},"angle_threshold_deg":30,"inner":{{"op":"box","w":0.2,"h":0.1,"d":0.3}}}}"#
        ));
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(open_edges(&m), 0);
        for p in &m.positions {
            // distance to the inner box is the radius everywhere on the surface
            let d: f32 = [0.08f32, 0.03, 0.13]
                .iter()
                .zip(p)
                .map(|(half, x)| (x.abs() - half).max(0.0).powi(2))
                .sum::<f32>()
                .sqrt();
            assert!((d - 0.02).abs() < 2e-5, "{segs} steps: {p:?} is {d} from the core");
        }
    }
}

#[test]
fn a_fine_cylinder_takes_a_wide_bevel() {
    let (m, w) = build(
        r#"{"op":"bevel","width":0.01,"segments":3,"angle_threshold_deg":30,"inner":{"op":"cylinder","r":0.05,"h":0.1,"radial_segs":64}}"#,
    );
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(open_edges(&m), 0);
    assert!(m.signed_volume() > 0.0);
}

#[test]
fn a_tube_that_returns_to_its_start_is_joined() {
    let (m, _) = build(
        r#"{"op":"tube","path":[[0,0,0],[0.2,0,0],[0.2,0.1,0.05],[0,0.1,0],[0,0,0]],"radii":[0.01],"radial_segs":12,"cap_ends":true}"#,
    );
    assert_eq!(open_edges(&m), 0);
    assert_eq!(m.indices.len(), 4 * 12 * 2, "no caps inside the loop");
    assert!(m.signed_volume() > 0.0);
}
