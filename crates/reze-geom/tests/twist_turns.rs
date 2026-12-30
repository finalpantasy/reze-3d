use reze_geom::{eval_geom_op, modify::is_watertight, ops::twist_mesh};
use reze_ops::{Axis, GeomOp};
use reze_types::MeshData;
use std::f64::consts::TAU;

fn bar() -> GeomOp {
    GeomOp::Box {
        w: 1.0.into(),
        h: 1.0.into(),
        d: 0.125.into(),
        segs: [1; 3],
    }
}

fn twisted(turns: f64, range: Option<[f64; 2]>) -> MeshData {
    eval_geom_op(
        &GeomOp::Twist {
            inner: Box::new(bar()),
            axis: Axis::Y,
            angle: (turns * TAU).into(),
            range: range.map(|r| r.map(Into::into)),
        },
        true,
    )
    .unwrap()
    .0
}

fn assert_turns(m: &MeshData, turns: f64, lo: f64, hi: f64) {
    let (min, max) = m.bounds();
    assert!(
        max[2] - min[2] >= 0.99,
        "{turns} turns: {} positions, {} triangles, depth {}",
        m.positions.len(),
        m.indices.len(),
        max[2] - min[2]
    );
    // Follow one corner, including the sign of every successive quarter-turn.
    for i in 0..=(turns.abs() * 4.0) as usize {
        let t = i as f64 / (4.0 * turns.abs());
        let y = lo + t * (hi - lo);
        let (s, c) = (t * turns * TAU).sin_cos();
        let expected = [0.5 * c + 0.0625 * s, y, -0.5 * s + 0.0625 * c];
        assert!(
            m.positions
                .iter()
                .any(|p| (0..3).all(|k| (f64::from(p[k]) - expected[k]).abs() < 2e-5)),
            "missing {expected:?} after {i} quarters"
        );
    }
    assert!(
        (m.signed_volume() / 0.125 - 1.0).abs() < 0.02,
        "volume {}",
        m.signed_volume()
    );
    assert!(is_watertight(m));
    m.validate().unwrap();
}

#[test]
fn four_turns_on_a_coarse_box() {
    assert_turns(&twisted(4.0, None), 4.0, -0.5, 0.5);
}

#[test]
fn eight_reverse_turns_on_a_coarse_box() {
    assert_turns(&twisted(-8.0, None), -8.0, -0.5, 0.5);
}

#[test]
fn ranged_turns_keep_both_fixed_ends() {
    let (lo, hi) = (-0.236, 0.144);
    let m = twisted(-4.0, Some([hi, lo]));
    assert_turns(&m, -4.0, lo, hi);
    for &[x, y, z] in &m.positions {
        if y == -0.5 || y == 0.5 {
            assert_eq!([x.abs(), z.abs()], [0.5, 0.0625]);
        }
    }
}

#[test]
fn ordinary_twists_still_split() {
    let (base, _) = eval_geom_op(&bar(), true).unwrap();
    for turns in [1.0, 2.0] {
        let m = twist_mesh(&base, Axis::Y, turns * TAU, None).unwrap();
        let (min, max) = m.bounds();
        assert!(max[2] - min[2] >= 0.99);
        assert!(is_watertight(&m));
    }
}

#[test]
fn split_corners_keep_both_uv_sets_paint_and_skin() {
    let (mut base, _) = eval_geom_op(&bar(), true).unwrap();
    for (i, &p) in base.positions.iter().enumerate() {
        let face = (i / 4) as f32;
        let y = p[1] + 0.5;
        base.uvs[i] = [face, y];
        base.uvs1.push([y, face + 0.25]);
        base.colors.push([face / 8.0, 1.0 - y, y, 1.0]);
        base.joints.push([3, 1, 3, 0]);
        base.weights.push([y * 0.25, 1.0 - y, y * 0.75, 0.0]);
        base.tangents.push([1.0, 0.0, 0.0, 1.0]);
    }
    for (i, slot) in base.mat_slots.iter_mut().enumerate() {
        *slot = (i / 2) as u16;
    }
    let m = twist_mesh(
        &base,
        Axis::Y,
        4.0 * TAU,
        Some(&[(-0.236).into(), 0.144.into()]),
    )
    .unwrap();
    m.validate().unwrap();
    assert!(is_watertight(&m));
    assert_eq!(m.tangents.len(), m.positions.len());
    let mut slots = [0; 6];
    for (tri, &slot) in m.indices.iter().zip(&m.mat_slots) {
        slots[slot as usize] += 1;
        for i in tri.map(|i| i as usize) {
            let y = m.positions[i][1] + 0.5;
            let face = slot as f32;
            assert_eq!(m.uvs[i][0], face);
            assert_eq!(m.uvs1[i][1], face + 0.25);
            assert_eq!(m.colors[i][0], face / 8.0);
            let w: f32 = m.joints[i]
                .into_iter()
                .zip(m.weights[i])
                .filter(|&(j, _)| j == 3)
                .map(|(_, w)| w)
                .sum();
            for value in [
                m.uvs[i][1],
                m.uvs1[i][0],
                m.colors[i][2],
                1.0 - m.colors[i][1],
                w,
            ] {
                assert!((value - y).abs() < 1e-5, "vertex {i}, {value} vs {y}");
            }
            assert!((m.weights[i].iter().sum::<f32>() - 1.0).abs() < 1e-5);
        }
    }
    assert!(slots.into_iter().all(|n| n >= 2));
}

#[test]
fn reject_impossible_twists_before_subdivision() {
    let (base, _) = eval_geom_op(&bar(), true).unwrap();
    for angle in [f64::NAN, f64::INFINITY, f64::MAX, -10_000.0 * TAU] {
        let err = twist_mesh(&base, Axis::Y, angle, None).unwrap_err();
        assert!(err.message.contains("twist"), "{err}");
    }
}

#[test]
fn other_axes_and_partial_turns_stay_closed() {
    for (axis, size) in [(Axis::X, [1.0, 0.125, 1.0]), (Axis::Z, [1.0, 0.125, 1.0])] {
        let base = reze_geom::primitives::make_box(size[0], size[1], size[2], [1; 3]).unwrap();
        let m = twist_mesh(&base, axis, 4.25 * TAU, None).unwrap();
        assert!(is_watertight(&m));
        assert!((m.signed_volume() / base.signed_volume() - 1.0).abs() < 0.02);
        let (lo, hi) = m.bounds();
        assert!(hi[1] - lo[1] >= 0.99);
        m.validate().unwrap();
    }
}
