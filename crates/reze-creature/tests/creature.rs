use glam::DVec3;
use reze_creature::skin::{Field, Piece, Segment};
use reze_creature::{bake, Decl, DeclKind, Layer, Motion, Rig};

fn p(x: f64, y: f64, z: f64) -> DVec3 {
    DVec3::new(x, y, z) / 100.0
}
fn line(kind: DeclKind, name: &str, on: Option<&str>, points: &[DVec3]) -> Decl {
    Decl {
        kind,
        both: kind == DeclKind::Leg,
        name: name.into(),
        count: None,
        on: on.map(str::to_string),
        points: points.to_vec(),
    }
}
fn dog() -> Rig {
    let spine = Decl {
        count: Some(4),
        ..line(DeclKind::Chain, "spine", None, &[p(0., 57., -30.), p(0., 57., 21.)])
    };
    Rig::build(
        "dog",
        &[
            spine,
            line(DeclKind::Chain, "tail", Some("spine"), &[p(0., 57., -30.), p(0., 50., -45.), p(0., 40., -55.)]),
            line(
                DeclKind::Leg,
                "hind",
                Some("spine"),
                &[p(8., 50., -26.), p(8., 34., -17.), p(8., 17., -32.), p(8., 3., -28.), p(8., 2., -20.)],
            ),
            line(
                DeclKind::Leg,
                "fore",
                Some("spine"),
                &[p(8., 48., 19.), p(8., 32., 12.), p(8., 13., 15.), p(8., 3., 17.), p(8., 2., 25.)],
            ),
        ],
    )
    .unwrap()
}
fn motion(kind: &str, target: Option<&str>, args: &[(&str, f64, (i8, i8))]) -> Layer {
    let args: Vec<_> = args.iter().map(|a| (a.0.to_string(), a.1, a.2)).collect();
    Layer {
        weight: 1.0,
        motion: Motion::new(kind, target.map(str::to_string), None, &args).unwrap(),
    }
}
/// Where the ball of each foot is at one key.
fn feet(rig: &Rig, b: &reze_creature::Baked, k: usize) -> Vec<DVec3> {
    let mut world = vec![(glam::DQuat::IDENTITY, DVec3::ZERO); rig.bones.len()];
    for (i, bone) in rig.bones.iter().enumerate() {
        let q = b.rotations[i][k];
        world[i] = match bone.parent {
            None => (q, bone.head + b.root[k]),
            Some(o) => (world[o].0 * q, world[o].1 + world[o].0 * (bone.head - rig.bones[o].head)),
        };
    }
    rig.legs.iter().map(|l| world[l.toes.unwrap()].1).collect()
}

#[test]
fn a_mirrored_leg_gets_two_sides_and_bend_helpers() {
    let rig = dog();
    assert_eq!(rig.legs.len(), 4);
    let at = |n: &str| rig.bones.iter().find(|b| b.name == n).unwrap();
    assert!(at("hind_foot_l").head.x > 0.0 && at("hind_foot_r").head.x < 0.0);
    assert_eq!(rig.bones[at("hind_upper_l").parent.unwrap()].name, "spine_1");
    assert_eq!(rig.bones[at("fore_upper_r").parent.unwrap()].name, "spine_4");
    assert_eq!(rig.bends.len(), 12);
    assert_eq!(rig.find("hind").unwrap().len(), 8);
}

#[test]
fn mistakes_say_what_to_do() {
    let straight = line(DeclKind::Leg, "leg", None, &[p(5., 60., 0.), p(5., 30., 0.), p(5., 0., 0.)]);
    assert!(Rig::build("a", &[straight]).unwrap_err().contains("which way the knee bends"));
    let lost = line(DeclKind::Chain, "tail", Some("back"), &[p(0., 0., 0.), p(0., 0., 9.)]);
    assert!(Rig::build("a", &[lost]).unwrap_err().contains("'back'"));
    let far = motion("walk", None, &[("stride", 4.0, (1, 0))]);
    let e = bake(&dog(), 1.0, &[far]).unwrap_err();
    assert!(e.contains("use a stride of about"), "{e}");
    assert!(Motion::new("walk", None, None, &[("stride".into(), 1.0, (0, 0))]).is_err());
    assert!(Motion::new("idle", None, None, &[("times".into(), 1.5, (0, 0))]).is_err());
}

#[test]
fn planted_feet_go_back_exactly_as_fast_as_the_ground() {
    let rig = dog();
    let half = |k: &str| Layer { weight: 0.5, ..motion(k, None, &[]) };
    for layers in [
        vec![motion("walk", None, &[])],
        vec![motion("trot", None, &[])],
        vec![motion("run", None, &[])],
        vec![half("walk"), half("trot")],
    ] {
        let b = bake(&rig, 0.8, &layers).unwrap();
        assert!(b.speed > 0.2);
        let mut held = 0;
        for k in 1..b.times.len() {
            let step = b.speed * (b.times[k] - b.times[k - 1]);
            for (now, was) in feet(&rig, &b, k).iter().zip(feet(&rig, &b, k - 1)) {
                let rest = 0.03;
                if now.y < rest + 1e-6 && was.y < rest + 1e-6 {
                    held += 1;
                    let slide = (now.z - was.z + step).hypot(now.x - was.x);
                    assert!(slide < 1e-6, "{slide}");
                }
            }
        }
        assert!(held > 20, "{held}");
    }
}

#[test]
fn clips_end_on_the_bits_they_start_with() {
    let b = bake(
        &dog(),
        1.3,
        &[motion("walk", None, &[]), motion("sway", Some("tail"), &[("side", 0.3, (0, 1)), ("times", 3.0, (0, 0))])],
    )
    .unwrap();
    for q in &b.rotations {
        assert_eq!(q[0], q[q.len() - 1]);
    }
    assert_eq!(b.root[0], b.root[b.root.len() - 1]);
}

#[test]
fn swim_is_a_wave_that_grows_toward_the_tail() {
    let spine = Decl {
        count: Some(8),
        ..line(DeclKind::Chain, "spine", None, &[p(0., 0., 20.), p(0., 0., -20.)])
    };
    let rig = Rig::build("fish", &[spine]).unwrap();
    let b = bake(&rig, 1.0, &[motion("swim", Some("spine"), &[("swing", 0.04, (1, 0))])]).unwrap();
    let mut reach = [0.0f64; 9];
    let mut top = [0usize; 9];
    for k in 0..b.times.len() - 1 {
        let (mut at, mut q) = (rig.bones[0].head + b.root[k], glam::DQuat::IDENTITY);
        let mut see = |i: usize, x: f64| {
            if x > reach[i] {
                (reach[i], top[i]) = (x, k);
            }
        };
        see(0, at.x);
        for i in 1..=8 {
            q *= b.rotations[i][k];
            at += q * (rig.bones[i].tail - rig.bones[i].head);
            see(i, at.x);
        }
    }
    assert!((reach[8] - 0.04).abs() < 0.003, "{reach:?}");
    assert!(reach[8] > 2.5 * reach[3], "{reach:?}");
    // the crest comes by each bone a little later than by the one before: it travels back
    let turn = b.times.len() - 1;
    let late: Vec<usize> = top.windows(2).map(|w| (w[1] + turn - w[0]) % turn).collect();
    assert!(late.iter().all(|l| (2..=6).contains(l)), "{top:?}");
}

/// A closed box, corner to corner, with its sides cut into `n` strips along y.
fn post(x0: f32, x1: f32, y0: f32, y1: f32, n: u32) -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[u32; 3]>) {
    let (mut v, mut m, mut t) = (Vec::new(), Vec::new(), Vec::new());
    let mid = (x0 + x1) / 2.0;
    for i in 0..=n {
        let y = y0 + (y1 - y0) * i as f32 / n as f32;
        for (x, z) in [(x0, -0.05), (x1, -0.05), (x1, 0.05), (x0, 0.05)] {
            v.push([x, y, z]);
            m.push([(x - mid).signum() * 0.7071, 0.0, z.signum() * 0.7071]);
        }
    }
    for i in 0..n {
        for k in 0..4 {
            let (a, b) = (i * 4 + k, i * 4 + (k + 1) % 4);
            t.push([a, a + 4, b]);
            t.push([b, a + 4, b + 4]);
        }
    }
    let e = n * 4;
    t.extend([[0, 1, 2], [0, 2, 3], [e, e + 2, e + 1], [e, e + 3, e + 2]]);
    (v, m, t)
}

#[test]
fn weights_do_not_jump_from_leg_to_leg() {
    // two legs 6 mm apart under one hip block, a bone in each
    let parts = [post(-0.103, -0.003, 0.0, 0.82, 40), post(0.003, 0.103, 0.0, 0.82, 40), post(-0.12, 0.12, 0.8, 1.0, 4)];
    let pieces: Vec<Piece> = parts
        .iter()
        .map(|(v, n, t)| Piece { positions: v, normals: n, indices: t })
        .collect();
    let bone = |joint, x: f64, a: f64, b: f64| Segment { joint, a: DVec3::new(x, a, 0.0), b: DVec3::new(x, b, 0.0) };
    let bones = [
        Segment { joint: 0, a: DVec3::new(-0.08, 0.9, 0.0), b: DVec3::new(0.08, 0.9, 0.0) },
        bone(1, -0.053, 0.8, 0.4),
        bone(2, -0.053, 0.4, 0.02),
        bone(3, 0.053, 0.8, 0.4),
        bone(4, 0.053, 0.4, 0.02),
    ];
    let f = Field::build(&pieces, &bones, &[], &|_| String::new(), 200).unwrap();
    let w = f.weights(&pieces);
    let mut last: Option<[f32; 5]> = None;
    for (i, (j, x)) in w[0].iter().enumerate() {
        let sum: f32 = x.iter().sum();
        assert!((sum - 1.0).abs() < 1e-5);
        let mut all = [0.0; 5];
        j.iter().zip(x).for_each(|(j, x)| all[*j as usize] += x);
        if parts[0].0[i][1] < 0.6 {
            assert!(all[3] + all[4] < 1e-3, "leg 1 follows leg 2 at {:?}: {all:?}", parts[0].0[i]);
        }
        // every fourth point is the next one up the same corner, 2 cm on
        if i % 4 == 0 {
            if let Some(l) = last {
                let step: f32 = l.iter().zip(&all).map(|(a, b)| (a - b).abs()).sum::<f32>() / 2.0;
                assert!(step < 0.35, "jump of {step} at {:?}", parts[0].0[i]);
            }
            last = Some(all);
        }
    }
    let low = w[0][0];
    assert!(low.0[0] == 2 && low.1[0] > 0.95, "{low:?}");
}

#[test]
fn a_bone_outside_the_body_is_named() {
    let (v, n, t) = post(-0.05, 0.05, 0.0, 1.0, 4);
    let pieces = [Piece { positions: &v, normals: &n, indices: &t }];
    let far = Segment { joint: 0, a: DVec3::new(2.0, 0.0, 0.0), b: DVec3::new(2.0, 1.0, 0.0) };
    let e = Field::build(&pieces, &[far], &[], &|_| "horn".into(), 64).err().unwrap();
    assert!(e.contains("bone 'horn' is outside the body"), "{e}");
}
