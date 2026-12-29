//! Large meshes: placing copies, normals on many cores and detail levels.

use reze_geom::{detail, eval_geom_op};
use reze_types::MeshData;
use serde_json::{json, Value};

fn shape(v: Value) -> MeshData {
    eval_geom_op(&serde_json::from_value(v).unwrap(), true).unwrap().0
}

#[test]
fn placed_equals_a_merge_of_moved_copies() {
    let inner = json!({"op": "torus", "major_r": 0.2, "minor_r": 0.05, "maj_segs": 24, "min_segs": 8});
    let one = |t: [f64; 3], r: f64, s: f64| {
        json!({"op": "transform", "translation": t, "rotation": ["0 deg", format!("{r} deg"), "10 deg"], "scale": [s, 1.0, 1.0], "inner": inner})
    };
    let merged = shape(json!({"op": "merge", "ops": [one([1.0, 2.0, 3.0], 30.0, 2.0), one([-4.0, 0.0, 0.5], 75.0, 1.0)]}));
    let placed = json!({"op": "placed", "inner": inner, "places": [[1, 2, 3, 0, 30, 10, 2, 1, 1], [-4, 0, 0.5, 0, 75, 10, 1, 1, 1]]});
    assert_eq!(shape(placed), merged);
}

#[test]
fn a_mirrored_copy_is_not_inside_out_and_bad_places_are_explained() {
    let of = |p: Value| json!({"op": "placed", "inner": {"op": "box", "w": 1, "h": 2, "d": 3}, "places": p});
    let m = shape(of(json!([[0, 0, 0, 0, 40, 0, -1, 1, 1]])));
    assert!((m.signed_volume() - 6.0).abs() < 1e-5);
    for bad in [json!([]), json!([[0, 0, 0, 0, 0, 0, 0, 1, 1]])] {
        let op = serde_json::from_value(of(bad)).unwrap();
        assert!(eval_geom_op(&op, true).unwrap_err().message.contains("place"));
    }
}

/// The plain way to make crease normals, to check the fast one against.
#[test]
fn crease_normals_match_the_plain_method() {
    let base = json!({"op": "boolean", "kind": "difference",
        "lhs": {"op": "sphere", "r": 1.0, "segs": 40}, "rhs": {"op": "cylinder", "r": 0.4, "h": 3.0, "segs": 24}});
    let m = shape(json!({"op": "crease_normals", "angle_deg": 38.0, "inner": base}));
    let at = |v: u32| glam::DVec3::from_array(m.positions[v as usize].map(f64::from));
    let faces: Vec<_> =
        m.indices.iter().map(|t| (at(t[1]) - at(t[0])).cross(at(t[2]) - at(t[0]))).collect();
    let key = |v: u32| m.positions[v as usize].map(|x| (x as f64 * 1e5).round() as i64);
    for (t, tri) in m.indices.iter().enumerate().step_by(7) {
        let me = faces[t].normalize_or_zero();
        for v in tri {
            let sum: glam::DVec3 = m.indices.iter().zip(&faces)
                .flat_map(|(o, f)| o.iter().filter(|w| key(**w) == key(*v)).map(move |_| f))
                .filter(|f| me.dot(f.normalize_or_zero()) >= 38f64.to_radians().cos() - 1e-9)
                .sum();
            let n = glam::DVec3::from_array(m.normals[*v as usize].map(f64::from));
            assert!(me == glam::DVec3::ZERO || n.distance(sum.normalize()) < 2e-3, "triangle {t}");
        }
    }
}

#[test]
fn detail_levels_halve_the_mesh_and_keep_its_size() {
    // big enough to be worked on in slices
    let m = shape(json!({"op": "box", "w": 2.0, "h": 1.0, "d": 2.0, "segs": [212, 212, 212]}));
    let same = detail::optimize(&m).unwrap();
    assert_eq!(same.indices.len(), m.indices.len());
    let levels = detail::levels(&m, 2).unwrap();
    assert_eq!(levels.len(), 2);
    let mut before = m.indices.len();
    for l in &levels {
        l.validate().unwrap();
        assert!(l.indices.len() * 10 < before * 6, "{} of {before}", l.indices.len());
        assert!((l.signed_volume() - 4.0).abs() < 0.01, "{}", l.signed_volume());
        before = l.indices.len();
    }
}
