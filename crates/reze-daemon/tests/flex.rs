//! `flex`: cables and springs whose ends stay on two parts that move.

use glam::{DQuat, DVec3};
use reze_creature::check::Body;
use reze_scene::SceneStore;
use reze_script::{compile_shared_in, Share};
use serde_json::json;
use std::path::PathBuf;

/// An arm that lifts 25 degrees, with a hose over it and two equal springs under it.
const ARM: &str = r#"
use "parts"
show box(60cm, 4cm, 30cm) |> move(0m, 2cm, 0m)
part post on body = box(6cm, 40cm, 6cm) |> move(0m, 22cm, 12cm)
part arm at (0m, 42cm, 0m) on post hinge z 0deg..50deg = box(50cm, 4cm, 18cm) |> move(24cm, 42cm, 0m)
touch arm post
"#;
const HOSE: &str = "
part hose on body = tube(1cm, 6cm, -20cm,4cm,-5cm, -20cm,25cm,-5cm, -10cm,60cm,-5cm, 15cm,62cm,-5cm, 20cm,44cm,-5cm)
flex hose from body at (-20cm, 4cm, -5cm) to arm at (20cm, 44cm, -5cm)
";
const SPRINGS: &str = "
part spring_1 on body = spring(d: 5cm, high: 36cm, wire: 6mm, coils: 8) |> move(12cm, 4cm, 4cm)
part spring_2 on body = spring(d: 5cm, high: 36cm, wire: 6mm, coils: 8) |> move(20cm, 4cm, 4cm)
flex spring_1 from body at (12cm, 4cm, 4cm) to arm at (12cm, 40cm, 4cm) evenly
flex spring_2 from body at (20cm, 4cm, 4cm) to arm at (20cm, 40cm, 4cm) evenly
";
const LIFT: &str = "clip lift(2s) loop { arm 0s: 0deg, 1s: 25deg smooth, 2s: 0deg smooth }\n";

fn dir() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("flex");
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn make(name: &str, script: &str) -> Vec<u8> {
    let mut store = SceneStore::new();
    let d = dir();
    let path = d.join(format!("{name}.glb"));
    for c in compile_shared_in(script, &[], &d, Share::Auto, false).unwrap().commands {
        let r = store.apply(serde_json::from_value(c.clone()).unwrap());
        assert!(r.ok, "{c}: {:?}", r.message);
    }
    let r = store.apply(serde_json::from_value(json!({"op": "export_glb", "path": path})).unwrap());
    assert!(r.ok, "{:?}", r.message);
    std::fs::read(&path).unwrap()
}
/// Where the arm carries a point by the middle of the clip.
fn carried(p: DVec3, by: DVec3) -> DVec3 {
    let hinge = DVec3::new(0.0, 0.42, 0.0) + by;
    hinge + DQuat::from_rotation_z(25f64.to_radians()) * (p - hinge)
}

/// The two ends stay on their parts to a tenth of a millimeter, and the middle bends between them.
fn follows(glb: &[u8], by: DVec3) {
    let body = Body::load(glb).unwrap();
    let rest = body.points(None).unwrap();
    let up = body.points(Some(("lift", 1.0))).unwrap();
    let (a, b) = (DVec3::new(-0.2, 0.04, -0.05) + by, DVec3::new(0.2, 0.44, -0.05) + by);
    let (mut ends, mut middle) = ([0, 0], 0.0f64);
    for (p, q) in rest.iter().zip(&up) {
        if p.distance(a) < 0.0102 {
            ends[0] += 1;
            assert!(p.distance(*q) < 1e-4, "the low end moved from {p} to {q}");
        } else if p.distance(b) < 0.0102 {
            ends[1] += 1;
            assert!(carried(*p, by).distance(*q) < 1e-4, "the high end left the arm: {q}, not {}", carried(*p, by));
        } else {
            middle = middle.max(p.distance(*q));
        }
    }
    assert!(ends[0] > 5 && ends[1] > 5, "{ends:?}");
    assert!(middle > 0.05, "{middle}");
}

#[test]
fn a_hose_stays_on_both_parts() {
    let glb = make("hose", &format!("{ARM}{HOSE}{LIFT}"));
    follows(&glb, DVec3::ZERO);
    let r = reze_check::check(&glb, &reze_check::Options::default()).unwrap();
    assert!(r.findings.is_empty(), "{:?}", r.findings);
}

#[test]
fn a_hose_from_another_file_follows_where_it_is_put() {
    std::fs::write(dir().join("arm.rz"), format!("{ARM}{HOSE}{LIFT}")).unwrap();
    let by = DVec3::new(1.0, 0.0, 0.5);
    follows(&make("used", "use \"arm.rz\"\nshow arm |> move(1m, 0m, 50cm)\n"), by);
}

#[test]
fn equal_springs_each_stretch_by_themselves() {
    let body = Body::load(&make("springs", &format!("{ARM}{SPRINGS}{LIFT}"))).unwrap();
    let (rest, up) = (body.points(None).unwrap(), body.points(Some(("lift", 1.0))).unwrap());
    let lift = |x: f64| {
        let top = |s: &[DVec3]| {
            let own = rest.iter().zip(s).filter(|(p, _)| (p.x - x).abs() < 0.03 && p.y > 0.39).map(|p| p.1.y);
            let own: Vec<f64> = own.collect();
            assert!(!own.is_empty());
            own.iter().sum::<f64>() / own.len() as f64
        };
        top(&up) - top(&rest)
    };
    for x in [0.12, 0.2] {
        let want = carried(DVec3::new(x, 0.4, 0.04), DVec3::ZERO).y - 0.4;
        assert!((lift(x) - want).abs() < 0.003, "{x}: {} not {want}", lift(x));
    }
}

#[test]
fn mistakes_are_named() {
    let e = |s: &str| compile_shared_in(&format!("{ARM}{HOSE}{s}"), &[], &dir(), Share::Auto, false).err().expect("an error");
    assert!(e("flex hose from body at (0m,0m,0m) to arm at (1m,0m,0m)").contains("already flexes"));
    assert!(e("flex arm from body at (0m,0m,0m) to post at (1m,0m,0m)").contains("a joint of its own"));
    assert!(e("flex post from body at (0m,0m,0m) to body at (1m,0m,0m)").contains("nothing would bend"));
    assert!(e("flex post from body at (0m,0m,0m)").contains("write flex post from PART at"));
    assert!(e("flex rope from body at (0m,0m,0m) to arm at (1m,0m,0m)").contains("rope"));
}
