//! `fuse`: pieces that meet become one closed solid.

use reze_geom::{eval_geom_op, modify::is_watertight};
use reze_ops::GeomOp;
use reze_types::MeshData;
use serde_json::Value;

fn made(src: &str) -> Vec<Value> {
    reze_script::compile(src, &[]).unwrap_or_else(|e| panic!("{e}\n{src}"))
}

fn meshes(src: &str) -> Vec<MeshData> {
    made(src)
        .iter()
        .filter(|c| c["op"] == "create_mesh")
        .map(|c| {
            let op: GeomOp = serde_json::from_value(c["recipe"].clone()).expect("recipe parses");
            eval_geom_op(&op, true).unwrap_or_else(|e| panic!("{e}\n{src}")).0
        })
        .collect()
}

fn volume(m: &MeshData) -> f64 {
    let p = |i: u32| m.positions[i as usize].map(f64::from);
    let six: f64 = m.indices.iter().map(|t| {
        let [a, b, c] = t.map(p);
        a[0] * (b[1] * c[2] - b[2] * c[1]) + a[1] * (b[2] * c[0] - b[0] * c[2]) + a[2] * (b[0] * c[1] - b[1] * c[0])
    }).sum();
    six / 6.0
}

/// Separate shells: points at the same place count as one.
fn shells(m: &MeshData) -> usize {
    let mut at = std::collections::HashMap::new();
    let ids: Vec<usize> = m.positions.iter().map(|p| {
        let next = at.len();
        *at.entry(p.map(|x| (x * 1e5).round() as i64)).or_insert(next)
    }).collect();
    let mut up: Vec<usize> = (0..at.len()).collect();
    fn top(up: &[usize], mut i: usize) -> usize {
        while up[i] != i {
            i = up[i];
        }
        i
    }
    for t in &m.indices {
        for k in 1..3 {
            let (a, b) = (top(&up, ids[t[0] as usize]), top(&up, ids[t[k] as usize]));
            up[a] = b;
        }
    }
    (0..up.len()).filter(|&i| up[i] == i).count()
}

const BODY: &str = "cylinder(60mm, 12mm, 96), cylinder(32mm, 34mm, 64) |> move(0m, 6mm, 0m)";

#[test]
fn a_flange_body_becomes_one_closed_solid() {
    let one = meshes(&format!("show fuse({BODY})"));
    assert_eq!(one.len(), 1);
    assert!(is_watertight(&one[0]));
    assert_eq!(shells(&one[0]), 1);
    // a prism of n sides inside radius r, plus what the hub adds above the 12 mm plate
    let area = |r: f64, n: f64| 0.5 * n * r * r * (std::f64::consts::TAU / n).sin();
    let want = area(0.060, 96.0) * 0.012 + area(0.032, 64.0) * 0.028;
    assert!((volume(&one[0]) - want).abs() < want * 1e-4, "{} {want}", volume(&one[0]));
    // the pipe form is the same solid
    let piped = meshes(&format!("show [{BODY}] |> fuse()"));
    assert_eq!(piped[0].indices.len(), one[0].indices.len());
}

#[test]
fn two_paints_are_both_kept() {
    let src = "show fuse(box(1m,1m,1m) |> paint(\"#ff0000\"), box(1m,1m,1m) |> paint(\"#0000ff\") |> move(50cm,50cm,0m))";
    let parts = meshes(src);
    assert_eq!(parts.len(), 2);
    let all = made(src);
    let looks: std::collections::HashSet<&str> = all.iter().filter(|c| c["op"] == "create_material").filter_map(|c| c["id"].as_str()).collect();
    assert_eq!(looks.len(), 2, "{looks:?}");
    // together the two skins close the solid, with no face inside it
    let total: f64 = parts.iter().map(volume).sum();
    assert!((total - 1.75).abs() < 1e-5, "{total}");
    // an unpainted piece stays unpainted beside a painted one
    let half = meshes("show fuse(box(1m,1m,1m) |> paint(\"#ff0000\"), box(1m,1m,1m) |> move(50cm,50cm,0m))");
    assert_eq!(half.len(), 2);
}

#[test]
fn shapes_that_touch_along_a_face_are_one() {
    let one = meshes("show fuse(box(1m,1m,1m), box(1m,1m,1m) |> move(1m,0m,0m))");
    assert_eq!(one.len(), 1);
    assert!(is_watertight(&one[0]));
    assert_eq!(shells(&one[0]), 1);
    assert!((volume(&one[0]) - 2.0).abs() < 1e-5, "{}", volume(&one[0]));
}

#[test]
fn pieces_that_do_not_touch_stay_two() {
    let two = meshes("show fuse(box(1m,1m,1m), box(1m,1m,1m) |> move(3m,0m,0m))");
    assert_eq!(two.iter().map(shells).sum::<usize>(), 2);
    assert!((two.iter().map(volume).sum::<f64>() - 2.0).abs() < 1e-5);
}

#[test]
fn a_bevel_follows_the_join() {
    let plain = meshes(&format!("show fuse({BODY})"));
    let soft = meshes(&format!("show fuse({BODY}) |> bevel(2mm, 3)"));
    assert!(is_watertight(&soft[0]));
    assert_eq!(shells(&soft[0]), 1);
    // the inner corner at the hub's foot is filled a little, the outer corners lose more
    assert!(soft[0].indices.len() > plain[0].indices.len());
}

#[test]
fn what_cannot_fuse_is_said() {
    let e = reze_script::compile("show fuse(1m, box(1m,1m,1m))", &[]).expect_err("number");
    assert!(e.contains("fuse takes shapes"), "{e}");
    let e = reze_script::compile("show box(1m,1m,1m) |> union(sphere(60cm, 32))", &[]).expect_err("union");
    assert!(e.contains("`+`") && e.contains("`fuse`"), "{e}");
}
