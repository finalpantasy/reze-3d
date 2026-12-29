//! Chains that reach for a point, with a pole that says which way they bend.
//!
//! `reach`, `bend` and `fabrik` are adapted from Rust3D 0.1.0 (commit 086a3a6, crates/r3d-rig/src/ik.rs),
//! MIT or Apache-2.0; see THIRD-PARTY.md. Changed: 64-bit numbers, no scene types.

use glam::{DQuat, DVec3};

/// The shortest turn from one direction to another; `spare` is the axis when they are opposite.
pub fn arc(a: DVec3, b: DVec3, spare: DVec3) -> DQuat {
    if a.dot(b) < -0.999_999_99 {
        let axis = (spare - a * a.dot(spare)).normalize_or(a.any_orthonormal_vector());
        return DQuat::from_axis_angle(axis, std::f64::consts::PI);
    }
    DQuat::from_rotation_arc(a, b)
}

/// Distance the end goes to: eased in before the chain is straight, so that it does not snap.
fn soften(d: f64, total: f64, soft: f64) -> f64 {
    let s = soft.clamp(0.0, 1.0) * total;
    if s <= 1e-12 {
        return d.min(total);
    }
    let a = total - s;
    if d <= a {
        d
    } else {
        a + s * (1.0 - (-(d - a) / s).exp())
    }
}

/// World turns, one a bone, that take the end of the chain to `goal`. `joints` has one point more
/// than there are bones; `hinge` is the axis a straight chain bends about.
pub fn reach(joints: &[DVec3], goal: DVec3, pole: Option<DVec3>, hinge: DVec3, soft: f64) -> Vec<DQuat> {
    let n = joints.len() - 1;
    let root = joints[0];
    let len: Vec<f64> = joints.windows(2).map(|w| w[0].distance(w[1])).collect();
    let total: f64 = len.iter().sum();
    let way = goal - root;
    let dir = way.try_normalize().or((joints[n] - root).try_normalize()).unwrap_or(DVec3::Y);
    let old: Vec<DVec3> = joints.windows(2).map(|w| (w[1] - w[0]).normalize_or(DVec3::Y)).collect();
    // first turn the whole chain towards the goal
    let aim = (joints[n] - root).try_normalize().map_or(DQuat::IDENTITY, |e| arc(e, dir, hinge));
    let mut dirs: Vec<DVec3> = old.iter().map(|d| aim * *d).collect();
    // the plane it bends in
    let normal: DVec3 = dirs.windows(2).map(|w| w[0].cross(w[1])).sum();
    let straight = normal.length() < 1e-4 && dirs.iter().all(|d| d.dot(dir) > 0.9999);
    let normal = if straight || normal.length() < 1e-6 { aim * hinge } else { normal };
    let normal = (normal - dir * dir.dot(normal)).normalize_or(dir.any_orthonormal_vector());
    let c = soften(way.length(), total, soft);
    match n {
        1 => dirs[0] = dir,
        2 => {
            let (a, b) = (len[0], len[1]);
            let c = c.clamp((a - b).abs(), a + b).max(1e-9);
            let x = ((a * a + c * c - b * b) / (2.0 * c)).clamp(-a, a);
            let y = (a * a - x * x).max(0.0).sqrt();
            let mid = dir * x + dir.cross(normal) * y;
            dirs[0] = mid.normalize_or(dir);
            dirs[1] = (dir * c - mid).normalize_or(dir);
        }
        _ if c >= total * (1.0 - 1e-9) => dirs.fill(dir),
        _ => bend(&mut dirs, &len, c, dir, normal, straight),
    }
    let mut turns = Vec::with_capacity(n);
    let mut q = aim;
    for i in 0..n {
        q = (arc(q * old[i], dirs[i], normal) * q).normalize();
        turns.push(q);
    }
    if let (Some(p), true) = (pole, n > 1) {
        let (mut side, mut at) = (DVec3::ZERO, DVec3::ZERO);
        for i in 0..n - 1 {
            at += dirs[i] * len[i];
            side += at - dir * dir.dot(at);
        }
        let side = if side.length() > 1e-5 * total { side } else { dir.cross(normal) };
        let want = p - root;
        let want = want - dir * dir.dot(want);
        if want.length() > 1e-6 * total {
            let r = DQuat::from_axis_angle(dir, dir.dot(side.cross(want)).atan2(side.dot(want)));
            turns.iter_mut().for_each(|t| *t = r * *t);
        }
    }
    turns
}

/// Bends every joint more or less by one factor until the end is `c` away from the root, then
/// turns the end onto `dir`. So a curled tail stays a curled tail.
fn bend(dirs: &mut [DVec3], len: &[f64], c: f64, dir: DVec3, normal: DVec3, straight: bool) {
    let n = dirs.len();
    // turn of each joint against the bone before it, in the frame of the first
    let mut axes = vec![(DVec3::X, 0.0f64); n];
    for i in 1..n {
        axes[i] = if straight {
            (normal, 0.1)
        } else {
            DQuat::from_rotation_arc(dirs[i - 1], dirs[i]).to_axis_angle()
        };
    }
    let first = dirs[0];
    let old = if straight { vec![first; n] } else { dirs.to_vec() };
    let shape = |s: f64, out: &mut [DVec3]| -> DVec3 {
        let mut q = DQuat::IDENTITY;
        let mut p = first * len[0];
        out[0] = first;
        for i in 1..n {
            let (a, w) = axes[i];
            q = DQuat::from_axis_angle((q * a).normalize(), w * s - if straight { 0.0 } else { w }) * q;
            out[i] = (q * old[i]).normalize_or(first);
            p += out[i] * len[i];
        }
        p
    };
    let widest = axes[1..].iter().map(|a| a.1.abs()).fold(1e-6, f64::max);
    let mut tmp = vec![DVec3::ZERO; n];
    let top = if straight { std::f64::consts::TAU / (n as f64 * widest) } else { std::f64::consts::PI / widest };
    // the first factor that is bent enough: the shape nearest to straight
    let steps = 24;
    let mut last = 0.0;
    for k in 1..=steps {
        let s = top * k as f64 / steps as f64;
        if shape(s, &mut tmp).length() > c {
            last = s;
            continue;
        }
        let (mut lo, mut hi) = (last, s);
        for _ in 0..50 {
            let m = 0.5 * (lo + hi);
            if shape(m, &mut tmp).length() > c {
                lo = m
            } else {
                hi = m
            }
        }
        let e = shape(0.5 * (lo + hi), &mut tmp);
        let r = arc(e.normalize_or(dir), dir, normal);
        dirs.iter_mut().zip(&tmp).for_each(|(d, t)| *d = r * *t);
        return;
    }
    fabrik(dirs, len, dir * c);
}

/// Aristidou and Lasenby, "FABRIK: A fast, iterative solver for the Inverse Kinematics problem", 2011.
fn fabrik(dirs: &mut [DVec3], len: &[f64], goal: DVec3) {
    let n = dirs.len();
    let mut p = vec![DVec3::ZERO; n + 1];
    for i in 0..n {
        p[i + 1] = p[i] + dirs[i] * len[i];
    }
    let total: f64 = len.iter().sum();
    for _ in 0..200 {
        if p[n].distance(goal) < 1e-7 * total {
            break;
        }
        p[n] = goal;
        for i in (0..n).rev() {
            p[i] = p[i + 1] + (p[i] - p[i + 1]).normalize_or(dirs[i]) * len[i];
        }
        p[0] = DVec3::ZERO;
        for i in 0..n {
            p[i + 1] = p[i] + (p[i + 1] - p[i]).normalize_or(dirs[i]) * len[i];
        }
    }
    for i in 0..n {
        dirs[i] = (p[i + 1] - p[i]).normalize_or(dirs[i]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tip(joints: &[DVec3], turns: &[DQuat]) -> (DVec3, DVec3) {
        let mut at = joints[0];
        let mut second = at;
        for (i, q) in turns.iter().enumerate() {
            at += *q * (joints[i + 1] - joints[i]);
            if i == 0 {
                second = at;
            }
        }
        (at, second)
    }

    #[test]
    fn chains_of_two_to_nine_bones_reach_and_keep_their_length() {
        for n in 2..=9usize {
            let j: Vec<DVec3> = (0..=n).map(|i| DVec3::new(0.02 * (i * i) as f64 / n as f64, 0.0, -0.1 * i as f64)).collect();
            let goal = DVec3::new(0.05, 0.06 * n as f64, -0.02 * n as f64);
            let (t, _) = tip(&j, &reach(&j, goal, None, DVec3::X, 0.0));
            assert!(t.distance(goal) < 1e-6, "{n} bones miss by {}", t.distance(goal));
        }
    }

    #[test]
    fn the_pole_says_which_way_the_knee_goes() {
        let j = [DVec3::Y, DVec3::new(0.0, 0.5, 0.05), DVec3::ZERO];
        for pole in [DVec3::X, -DVec3::X, DVec3::Z, -DVec3::Z] {
            let goal = DVec3::new(0.0, 0.3, 0.0);
            let (t, knee) = tip(&j, &reach(&j, goal, Some(pole * 3.0), DVec3::X, 0.0));
            assert!(t.distance(goal) < 1e-9);
            assert!(knee.dot(pole) > 0.2, "knee at {knee}, pole {pole}");
        }
    }

    #[test]
    fn too_far_goes_straight_at_it() {
        let j = [DVec3::Y, DVec3::new(0.0, 0.5, 0.05), DVec3::ZERO];
        let (t, _) = tip(&j, &reach(&j, DVec3::new(9.0, 1.0, 0.0), None, DVec3::X, 0.0));
        assert!((t - DVec3::Y).normalize().distance(DVec3::X) < 1e-6);
    }
}
