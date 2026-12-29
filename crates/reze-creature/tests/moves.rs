//! One-way clips, bends that travel, layers, reaching and formulas.

use glam::{DQuat, DVec3};
use reze_creature::moves::Extra;
use reze_creature::{bake, bake_clip, Baked, Decl, DeclKind, Layer, Motion, Rig};
use std::sync::Arc;

const D: f64 = std::f64::consts::PI / 180.0;
const L: (i8, i8) = (1, 0);
const A: (i8, i8) = (0, 1);
const N: (i8, i8) = (0, 0);

fn decl(kind: DeclKind, both: bool, name: &str, count: usize, on: &str, p: &[[f64; 3]]) -> Decl {
    Decl {
        kind,
        both,
        name: name.into(),
        count: (count > 0).then_some(count),
        on: (!on.is_empty()).then(|| on.into()),
        points: p.iter().map(|p| DVec3::from_array(*p)).collect(),
    }
}
fn fish() -> Rig {
    Rig::build("fish", &[decl(DeclKind::Chain, false, "spine", 9, "", &[[0.0, 0.0, 0.2], [0.0, 0.0, -0.2]])]).unwrap()
}
fn dog() -> Rig {
    let leg = |n: &str, z: f64| {
        decl(DeclKind::Leg, true, n, 0, "spine", &[[0.1, 0.5, z], [0.1, 0.27, z + 0.05], [0.1, 0.05, z], [0.1, 0.01, z + 0.06]])
    };
    Rig::build(
        "dog",
        &[
            decl(DeclKind::Chain, false, "spine", 4, "", &[[0.0, 0.55, -0.3], [0.0, 0.55, 0.3]]),
            decl(DeclKind::Chain, false, "neck", 3, "spine", &[[0.0, 0.55, 0.3], [0.0, 0.8, 0.5]]),
            leg("hind", -0.25),
            leg("fore", 0.25),
        ],
    )
    .unwrap()
}
fn m(kind: &str, on: &str, args: &[(&str, f64, (i8, i8))], x: Extra) -> Layer {
    let args: Vec<_> = args.iter().map(|a| (a.0.to_string(), a.1, a.2)).collect();
    let target = (!on.is_empty()).then(|| on.to_string());
    Layer { weight: 1.0, motion: Motion::new(kind, target, None, &args).and_then(|m| m.with(x)).unwrap() }
}
fn play(c: &Arc<Baked>, args: &[(&str, f64, (i8, i8))], only: Option<&str>, weight: f64) -> Layer {
    let x = Extra { clip: Some(c.clone()), only: only.map(str::to_string), ..Extra::default() };
    Layer { weight, ..m("play", "clip", args, x) }
}
/// World turn and both ends of a bone at a share of the clip.
fn bone(rig: &Rig, b: &Baked, name: &str, f: f64) -> (DQuat, DVec3, DVec3) {
    let (local, root) = b.sample(f);
    let mut at: Vec<(DQuat, DVec3)> = Vec::new();
    for (i, x) in rig.bones.iter().enumerate() {
        at.push(match x.parent {
            None => (local[i], x.head + root),
            Some(p) => (at[p].0 * local[i], at[p].1 + at[p].0 * (x.head - rig.bones[p].head)),
        });
    }
    let i = rig.bones.iter().position(|b| b.name == name).unwrap();
    (at[i].0, at[i].1, at[i].1 + at[i].0 * (rig.bones[i].tail - rig.bones[i].head))
}
fn faces(q: DQuat) -> f64 {
    let v = q * DVec3::Z;
    v.x.atan2(v.z) / D
}

#[test]
fn a_turn_ends_straight_on_the_new_heading_and_the_head_leads() {
    let rig = fish();
    for left in [90.0, -90.0, 170.0] {
        let b = bake_clip(&rig, 1.0, &[m("turn", "spine", &[("left", left * D, A)], Extra::default())], true).unwrap();
        for i in 1..=9 {
            let (q, ..) = bone(&rig, &b, &format!("spine_{i}"), 1.0);
            assert!((faces(q) - left).abs() < 0.01, "spine_{i} faces {}", faces(q));
        }
        let (nose, tail) = (bone(&rig, &b, "spine_1", 0.45).0, bone(&rig, &b, "spine_9", 0.45).0);
        assert!((faces(nose) - faces(tail)) * left.signum() > 20.0, "the head leads: {} {}", faces(nose), faces(tail));
        let (to, turn) = b.end(&rig).unwrap();
        assert!((turn / D - left).abs() < 1e-9 && to.length() < 1e-9, "{to} {turn}");
        // the end move takes the resting creature to where the clip ends
        let rest = DQuat::from_rotation_y(turn) * rig.bones[9].tail + to;
        assert!(rest.distance(bone(&rig, &b, "spine_9", 1.0).2) < 1e-9);
    }
    let e = bake(&rig, 1.0, &[m("turn", "spine", &[], Extra::default())]).unwrap_err();
    assert!(e.contains("write once"), "{e}");
}

#[test]
fn a_fast_start_curls_then_kicks_from_nose_to_tail() {
    let rig = fish();
    let args = [("left", 80.0 * D, A), ("bend", 120.0 * D, A), ("dash", 0.3, L)];
    let b = bake_clip(&rig, 0.5, &[m("start", "spine", &args, Extra::default())], true).unwrap();
    let curl = |f: f64| faces(bone(&rig, &b, "spine_1", f).0) - faces(bone(&rig, &b, "spine_9", f).0);
    assert!(curl(0.35) > 100.0, "{}", curl(0.35));
    // the joint that is still bent moves back along the body
    let joint = |i: usize, f: f64| {
        faces(bone(&rig, &b, &format!("spine_{i}"), f).0) - faces(bone(&rig, &b, &format!("spine_{}", i + 1), f).0)
    };
    let half = |i: usize| (35..=100).find(|k| joint(i, *k as f64 / 100.0) < 0.5 * joint(i, 0.35)).unwrap();
    assert!(half(8) > half(1) + 5, "front lets go at {}, back at {}", half(1), half(8));
    let (to, turn) = b.end(&rig).unwrap();
    assert!((turn / D - 80.0).abs() < 1e-9 && (to.length() - 0.3).abs() < 1e-9 && to.x > 0.29);
    assert!(curl(1.0).abs() < 0.01);
}

#[test]
fn a_bend_travels_down_the_chain_and_loops() {
    let rig = fish();
    let b = bake(&rig, 1.0, &[m("bend", "spine", &[("left", 90.0 * D, A)], Extra::default())]).unwrap();
    assert_eq!(b.rotations[3][0], *b.rotations[3].last().unwrap());
    let top = |i: usize| (0..b.times.len()).max_by(|x, y| b.rotations[i][*x].y.abs().total_cmp(&b.rotations[i][*y].y.abs())).unwrap();
    assert!((2..=9).all(|i| top(i) > top(i - 1)), "each bone peaks after the one before it");
}

/// Farthest any foot slides while it is on the ground.
fn slide(rig: &Rig, b: &Baked) -> f64 {
    let mut worst = 0.0f64;
    for side in ["l", "r"] {
        for leg in ["hind", "fore"] {
            let at = |k: usize| bone(rig, b, &format!("{leg}_foot_{side}"), k as f64 / 400.0).2;
            let ground = at(0).y;
            let mut from: Option<DVec3> = None;
            for k in 0..=400 {
                let p = at(k);
                if p.y > ground + 0.0005 {
                    from = None;
                    continue;
                }
                let f = *from.get_or_insert(p);
                worst = worst.max(p.distance(f));
            }
        }
    }
    worst
}

#[test]
fn a_standing_animal_steps_round_without_sliding() {
    let rig = dog();
    let b = bake_clip(&rig, 1.6, &[m("turn", "spine", &[("left", 90.0 * D, A)], Extra::default())], true).unwrap();
    assert!(b.stands && b.speed == 0.0);
    assert!(slide(&rig, &b) < 0.003, "slides {}", slide(&rig, &b));
    let (to, turn) = b.end(&rig).unwrap();
    for n in ["hind_foot_l", "fore_foot_r"] {
        let i = rig.bones.iter().position(|b| b.name == n).unwrap();
        let want = DQuat::from_rotation_y(turn) * rig.bones[i].tail + to;
        assert!(want.distance(bone(&rig, &b, n, 1.0).2) < 1e-3, "{n}");
    }
}

#[test]
fn a_played_walk_keeps_its_feet_when_the_body_above_moves() {
    let rig = dog();
    let walk = Arc::new(bake(&rig, 1.0, &[m("walk", "", &[], Extra::default())]).unwrap());
    let same = bake(&rig, 1.0, &[play(&walk, &[], None, 1.0)]).unwrap();
    assert!((same.speed - walk.speed).abs() < 1e-12 && same.stands);
    let look = m("look", "spine", &[("left", 25.0 * D, A), ("start", 0.2, N), ("stop", 0.9, N)], Extra::default());
    let both = bake(&rig, 1.0, &[play(&walk, &[], None, 1.0), look]).unwrap();
    let mut moved = 0.0f64;
    let keys = walk.times.len() - 1;
    assert_eq!(keys, both.times.len() - 1);
    for k in 0..keys * 4 {
        let f = k as f64 / (keys * 4) as f64;
        // exact at the keys; between two keys joints turn on straight lines
        let near = if k % 4 == 0 { 1e-6 } else { 2e-3 };
        for n in ["hind_foot_l", "fore_foot_l", "fore_foot_r", "hind_foot_r"] {
            let w = bone(&rig, &walk, n, f).2;
            assert!(w.distance(bone(&rig, &same, n, f).2) < 1e-6, "{n} at {f}");
            assert!(w.distance(bone(&rig, &both, n, f).2) < near, "{n} at {f}: {}", w.distance(bone(&rig, &both, n, f).2));
        }
        moved = moved.max(bone(&rig, &walk, "spine_4", f).2.distance(bone(&rig, &both, "spine_4", f).2));
    }
    assert!(moved > 0.05, "the body does turn: {moved}");
}

#[test]
fn layers_come_in_go_out_cover_and_keep_to_their_bones() {
    let rig = dog();
    let sway = |x: &[(&str, f64, (i8, i8))]| m("sway", "neck", &[&[("side", 30.0 * D, A)], x].concat(), Extra::default());
    let b = bake(&rig, 2.0, &[sway(&[("start", 0.5, N), ("stop", 1.5, N)])]).unwrap();
    let i = rig.find("neck").unwrap()[0];
    for (t, r) in b.times.iter().zip(&b.rotations[i]) {
        assert!(*t > 0.5 && *t < 1.5 || r.angle_between(DQuat::IDENTITY) < 1e-9, "moves at {t}");
    }
    let still = m("look", "neck", &[("hold", 1.0, N), ("over", 1.0, N)], Extra::default());
    let b = bake(&rig, 2.0, &[sway(&[]), still]).unwrap();
    assert!(b.rotations[i].iter().all(|q| q.angle_between(DQuat::IDENTITY) < 1e-9), "covered");
    let idle = Arc::new(bake(&rig, 2.0, &[sway(&[]), m("sway", "spine", &[("side", 9.0 * D, A)], Extra::default())]).unwrap());
    let b = bake(&rig, 2.0, &[play(&idle, &[], Some("neck"), 1.0)]).unwrap();
    assert!(b.rotations[1].iter().all(|q| q.angle_between(DQuat::IDENTITY) < 1e-9));
    assert!(b.rotations[i].iter().any(|q| q.angle_between(DQuat::IDENTITY) > 0.1));
}

#[test]
fn a_paw_reaches_with_its_elbow_to_the_pole_and_a_neck_aims() {
    let rig = dog();
    let to = DVec3::new(0.15, 0.3, 0.45);
    let x = Extra { points: vec![("to".into(), to), ("pole".into(), DVec3::new(2.0, 0.4, 0.3))], ..Extra::default() };
    let b = bake_clip(&rig, 1.0, &[m("reach", "fore_l", &[("start", 0.2, N)], x)], true).unwrap();
    assert!(bone(&rig, &b, "fore_foot_l", 1.0).2.distance(to) < 1e-6);
    assert!(bone(&rig, &b, "fore_lower_l", 1.0).1.x > 0.12, "the elbow points out");
    assert!(bone(&rig, &b, "fore_foot_l", 0.1).2.distance(DVec3::new(0.1, 0.01, 0.31)) < 1e-6, "not yet");
    let at = DVec3::new(2.0, 0.5, 1.0);
    let x = Extra { points: vec![("at".into(), at)], ..Extra::default() };
    let b = bake(&rig, 1.0, &[m("aim", "neck", &[], x)]).unwrap();
    let (_, p, q) = bone(&rig, &b, "neck_3", 0.5);
    assert!((q - p).normalize().dot((at - p).normalize()) > 0.99999);
}

#[test]
fn formulas_drive_bones_and_must_meet_in_a_loop() {
    let rig = fish();
    let drive = |v: Vec<f64>| m("drive", "spine_9", &[], Extra { curves: vec![("left".into(), v, A)], ..Extra::default() });
    let b = bake_clip(&rig, 1.0, &[drive((0..=100).map(|k| k as f64 * 0.01).collect())], true).unwrap();
    assert!((b.sample(0.5).0[9].to_scaled_axis().y - 0.5).abs() < 1e-6);
    let e = bake(&rig, 1.0, &[drive(vec![0.0, 1.0])]).unwrap_err();
    assert!(e.contains("can't loop"), "{e}");
}

#[test]
fn a_dog_sits_and_no_foot_moves() {
    let rig = dog();
    let key = |on: &str, a: &[(&str, f64, (i8, i8))]| m("pose", on, a, Extra::default());
    let sit = [
        m("plant", "", &[], Extra::default()),
        key("root", &[("at", 1.0, N), ("up", 30.0 * D, A), ("y", -0.28, L), ("z", 0.04, L)]),
        key("hind_foot", &[("at", 1.0, N), ("up", 30.0 * D, A)]),
        key("neck", &[("at", 0.5, N), ("up", 10.0 * D, A)]),
        key("neck", &[("at", 1.0, N), ("up", -25.0 * D, A)]),
    ];
    let b = bake_clip(&rig, 1.4, &sit, true).unwrap();
    assert!(b.stands);
    for n in ["hind_foot_l", "fore_foot_l", "fore_foot_r", "hind_foot_r"] {
        let start = bone(&rig, &b, n, 0.0).2;
        for k in 0..=500 {
            let d = bone(&rig, &b, n, k as f64 / 500.0).2.distance(start);
            assert!(d < 0.001, "{n} slides {d} at {k}");
        }
    }
    assert!((bone(&rig, &b, "spine_1", 1.0).1.y - 0.27).abs() < 1e-9);
    let turn = |t: f64| b.sample(t / 1.4).0[rig.find("neck").unwrap()[0]].to_scaled_axis().x * -3.0 / D;
    assert!((turn(0.5) - 10.0).abs() < 0.1 && (turn(1.2) + 25.0).abs() < 1e-6, "{} {}", turn(0.5), turn(1.2));
    let back = bake(&rig, 1.4, &sit).unwrap();
    assert!(back.rotations.iter().all(|r| r[0] == *r.last().unwrap()));
    let far = [m("plant", "", &[], Extra::default()), key("root", &[("at", 0.7, N), ("y", 0.3, L)])];
    let e = bake_clip(&rig, 1.4, &far, true).unwrap_err();
    assert!(e.contains("can't keep its foot on the floor at"), "{e}");
}
