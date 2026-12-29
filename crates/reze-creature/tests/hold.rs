//! Hands and feet that hold on to things that move.

use glam::{DQuat, DVec3};
use reze_creature::moves::Extra;
use reze_creature::{bake_clip, Baked, Decl, DeclKind, Layer, Motion, Rig};

const N: (i8, i8) = (0, 0);
const A: (i8, i8) = (0, 1);

fn person(hand: bool) -> Rig {
    let d = |kind, both, name: &str, count, on: &str, p: &[[f64; 3]]| Decl {
        kind,
        both,
        name: name.into(),
        count,
        on: (!on.is_empty()).then(|| on.into()),
        points: p.iter().map(|p| DVec3::from_array(*p)).collect(),
    };
    let mut all = vec![
        d(DeclKind::Chain, false, "spine", Some(3), "", &[[0.0, 0.94, 0.0], [0.0, 1.4, 0.0]]),
        d(DeclKind::Chain, true, "arm", Some(2), "spine_3", &[[0.18, 1.41, 0.0], [0.3, 1.155, -0.02], [0.41, 0.92, 0.0]]),
        d(DeclKind::Leg, true, "leg", None, "root", &[[0.09, 0.9, 0.0], [0.095, 0.49, 0.02], [0.095, 0.09, -0.02], [0.095, 0.02, 0.07], [0.095, 0.02, 0.14]]),
    ];
    if hand {
        all.push(d(DeclKind::Bone, true, "hand", None, "arm", &[[0.41, 0.92, 0.0], [0.486, 0.756, 0.0]]));
    }
    Rig::build("person", &all).unwrap()
}

const SECONDS: f64 = 4.0;
fn over(f: impl Fn(f64) -> DVec3) -> Vec<DVec3> {
    (0..=480).map(|k| f(SECONDS * k as f64 / 480.0)).collect()
}
fn try_hold(on: &str, args: &[(&str, f64)], x: Extra) -> Result<Layer, String> {
    let args: Vec<_> = args.iter().map(|a| (a.0.to_string(), a.1, N)).collect();
    Ok(Layer { weight: 1.0, motion: Motion::new("hold", Some(on.into()), None, &args)?.with(x)? })
}
fn hold(on: &str, args: &[(&str, f64)], x: Extra) -> Layer {
    try_hold(on, args, x).unwrap()
}
fn plant() -> Layer {
    Layer { weight: 1.0, motion: Motion::new("plant", None, None, &[]).unwrap() }
}
/// World turn and place of every bone.
fn pose(rig: &Rig, b: &Baked, t: f64) -> Vec<(DQuat, DVec3)> {
    let (local, root) = b.sample(t / b.seconds);
    let mut at: Vec<(DQuat, DVec3)> = Vec::new();
    for (i, x) in rig.bones.iter().enumerate() {
        at.push(match x.parent {
            None => (local[i], x.head + root),
            Some(p) => (at[p].0 * local[i], at[p].1 + at[p].0 * (x.head - rig.bones[p].head)),
        });
    }
    at
}
/// Worst distance and turn from where the contact should be, between the keys.
fn worst(rig: &Rig, b: &Baked, c: usize) -> (f64, f64) {
    let c = &b.contacts[c];
    let i = rig.bones.iter().position(|b| b.name == c.joint).unwrap();
    let (mut far, mut twist) = (0.0f64, 0.0f64);
    for (k, t) in c.times.iter().enumerate() {
        let (q, p) = pose(rig, b, *t)[i];
        let (to, turn) = c.path[k.min(c.path.len() - 1)];
        far = far.max((p + q * (c.grip - rig.bones[i].head)).distance(to));
        twist = twist.max(q.angle_between(turn).min(1.0));
    }
    (far, twist)
}
fn bar(t: f64) -> DVec3 {
    let s = (t * 2.0).sin();
    DVec3::new(0.3 + 0.1 * s, 1.55 + 0.2 * (t * 1.5).sin(), 0.3 + 0.05 * s)
}

#[test]
fn a_hand_stays_on_a_bar_that_moves_and_turns() {
    let rig = person(true);
    let tilt: Vec<f64> = (0..=480).map(|k| 0.3 * (SECONDS * k as f64 / 240.0).sin()).collect();
    let x = Extra {
        paths: vec![("to".into(), over(bar))],
        points: vec![("along".into(), DVec3::Z)],
        curves: vec![("roll".into(), tilt, A)],
        ..Extra::default()
    };
    let b = bake_clip(&rig, SECONDS, &[plant(), hold("arm_l", &[("start", 0.5), ("fade", 0.5)], x)], true).unwrap();
    assert_eq!(b.contacts.len(), 1);
    let c = &b.contacts[0];
    assert!(c.joint.contains("hand") && c.times[0] < 1.05 && *c.times.last().unwrap() > 3.95);
    let (far, twist) = worst(&rig, &b, 0);
    assert!(far < 3e-4 && twist < 2e-3, "{far} m, {twist} rad");
    // nothing jumps on the way there
    for k in 1..b.times.len() {
        let step = b.root[k].distance(b.root[k - 1]);
        assert!(step < 0.03, "the body jumps {step} m at {}s", b.times[k]);
        for r in &b.rotations {
            assert!(r[k].angle_between(r[k - 1]) < 0.35, "a bone jumps at {}s", b.times[k]);
        }
    }
}

#[test]
fn the_body_comes_along_and_planted_feet_stay() {
    let rig = person(true);
    let far = DVec3::new(0.55, 1.3, 0.55);
    let x = || Extra { paths: vec![("to".into(), over(|_| far))], ..Extra::default() };
    let b = bake_clip(&rig, SECONDS, &[plant(), hold("arm_l", &[("start", 0.5)], x())], true).unwrap();
    assert!(b.root.last().unwrap().length() > 0.05);
    assert!(worst(&rig, &b, 0).0 < 1e-4);
    for l in &rig.legs {
        let foot = l.foot.unwrap();
        for t in &b.times {
            let (q, p) = pose(&rig, &b, *t)[foot];
            let ball = p + q * (l.contact - rig.bones[foot].head);
            assert!(ball.distance(l.contact) < 3e-4, "a foot slides {} m", ball.distance(l.contact));
        }
    }
    // without the help of the body it says how far off it is
    let e = bake_clip(&rig, SECONDS, &[plant(), hold("arm_l", &[("start", 0.5), ("body", 0.0)], x())], true).unwrap_err();
    assert!(e.contains("misses its place"), "{e}");
}

#[test]
fn feet_ride_a_step_that_rises_and_the_other_foot_is_watched_too() {
    let rig = person(true);
    let step = |t: f64| DVec3::new(0.095, 0.15 + 0.1 * (t * 2.0).sin(), 0.2);
    let x = Extra { paths: vec![("to".into(), over(step))], ..Extra::default() };
    let b = bake_clip(&rig, SECONDS, &[plant(), hold("leg_l", &[("start", 0.2), ("fade", 0.6)], x)], true).unwrap();
    assert_eq!(b.contacts.len(), 2);
    for c in 0..2 {
        let (far, twist) = worst(&rig, &b, c);
        assert!(far < 3e-4 && twist < 1e-3, "{}: {far} m, {twist}", b.contacts[c].joint);
    }
}

#[test]
fn a_later_hold_takes_over_without_a_gap() {
    let rig = person(true);
    let at = |x: f64| Extra { paths: vec![("to".into(), over(move |_| DVec3::new(x, 1.7, 0.3)))], ..Extra::default() };
    let b = bake_clip(&rig, SECONDS, &[hold("arm_l", &[], at(0.2)), hold("arm_l", &[("start", 2.0), ("fade", 0.4)], at(0.45))], true).unwrap();
    assert_eq!(b.contacts.len(), 2);
    assert!((b.contacts[0].times.last().unwrap() - 2.0).abs() < 0.05 && (b.contacts[1].times[0] - 2.4).abs() < 0.05);
    assert!(worst(&rig, &b, 0).0 < 1e-4 && worst(&rig, &b, 1).0 < 1e-4);
}

#[test]
fn mistakes_are_explained() {
    let x = || Extra { points: vec![("along".into(), DVec3::Z)], ..Extra::default() };
    let e = bake_clip(&person(false), 1.0, &[hold("arm_l", &[], x())], true).unwrap_err();
    assert!(e.contains("without a hand"), "{e}");
    let moves = Extra { paths: vec![("to".into(), over(|t| DVec3::new(0.3, 1.5 + 0.02 * t, 0.2)))], ..Extra::default() };
    let e = bake_clip(&person(true), SECONDS, &[hold("arm_l", &[], moves)], false).unwrap_err();
    assert!(e.contains("can't loop"), "{e}");
    let e = bake_clip(&person(true), 1.0, &[hold("spine_1", &[], Extra::default())], true).unwrap_err();
    assert!(e.contains("elbow"), "{e}");
}
