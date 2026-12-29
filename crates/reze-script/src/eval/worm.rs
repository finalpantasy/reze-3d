//! `worm_thread`: the threaded body of a worm, a trapezoid rack profile wound round y.
//! Built directly, because twisting a flat section needs far too many triangles.

use super::*;
use glam::Vec3;
use reze_types::MeshData;

const AROUND: usize = 72;

/// Module `m`, pitch diameter `d`, from y = 0 to `long`, right handed.
pub(super) fn call(m: f64, d: f64, long: f64, starts: f64) -> Res<Val> {
    if !(m > 0.0 && d > 0.0 && long > 0.0) {
        return Err("worm: module, d and long must be more than zero".into());
    }
    if starts.fract() != 0.0 || !(1.0..=8.0).contains(&starts) {
        return Err("worm: starts is a whole number from 1 to 8".into());
    }
    let (p, rp) = (std::f64::consts::PI * m, d / 2.0);
    let (tip, root) = (rp + m, rp - 1.25 * m);
    if root <= 0.0 {
        return Err(format!("worm: d must be more than 2.5 x module ({:.2} mm here)", 2500.0 * m));
    }
    if long / p > 200.0 {
        return Err("worm: long is more than 200 pitches; use a larger module or a shorter worm".into());
    }
    let slope = 20f64.to_radians().tan();
    let a = (p * 0.25 - (tip - rp) * slope) / p;
    let b = (p * 0.25 - (root - rp) * slope) / p;
    // the four creases in one pitch: up the first flank, along the crest, down, along the root
    let creases = [0.5 - b, 0.5 - a, 0.5 + a, 0.5 + b];
    let radius = |u: f64| (rp + (p * 0.25 - (u.rem_euclid(1.0) - 0.5).abs() * p) / slope).clamp(root, tip);
    let first = -(starts as i64) - 2;
    let last = (long / p) as i64 + 1;
    let marks: Vec<f64> = (first..=last).flat_map(|k| creases.map(|u| k as f64 + u)).collect();
    // row `j` is a helix: the same crease at every angle
    let point = |i: usize, j: usize| {
        let turn = starts * i as f64 / AROUND as f64;
        let y = (p * (marks[j] + turn)).clamp(0.0, long);
        let (s, c) = (std::f64::consts::TAU * (i % AROUND) as f64 / AROUND as f64).sin_cos();
        let r = radius(y / p - turn);
        Vec3::new((r * c) as f32, y as f32, (-r * s) as f32)
    };
    let mut mesh = MeshData::default();
    // one band between two creases at a time, so creases stay sharp and flanks smooth
    for j in 0..marks.len() - 1 {
        let at = mesh.positions.len() as u32;
        let ends: Vec<[Vec3; 2]> = (0..=AROUND).map(|i| [point(i, j), point(i, j + 1)]).collect();
        if ends.iter().all(|[l, h]| l.distance_squared(*h) < 1e-14) {
            continue;
        }
        for (i, pair) in ends.iter().enumerate() {
            for (v, q) in pair.iter().enumerate() {
                let other = pair[1 - v];
                let slant = if v == 0 { other - *q } else { *q - other };
                let t = std::f32::consts::TAU * (i % AROUND) as f32 / AROUND as f32;
                let out = Vec3::new(t.cos(), 0.0, -t.sin());
                let tangent = Vec3::new(-t.sin(), 0.0, -t.cos());
                let n = tangent.cross(slant).normalize_or(out);
                mesh.positions.push(q.to_array());
                mesh.normals.push(n.to_array());
                mesh.uvs.push([i as f32 / AROUND as f32, q.y / long as f32]);
            }
        }
        for i in 0..AROUND as u32 {
            let (lo, hi, next, up) = (at + 2 * i, at + 2 * i + 1, at + 2 * i + 2, at + 2 * i + 3);
            for t in [[lo, next, up], [lo, up, hi]] {
                let [x, y, z] = t.map(|k| Vec3::from_array(mesh.positions[k as usize]));
                if x != y && y != z && x != z {
                    mesh.indices.push(t);
                }
            }
        }
    }
    for (y, n, row) in [(0.0, -1.0, 0), (long as f32, 1.0, marks.len() - 1)] {
        let at = mesh.positions.len() as u32;
        let rim = (0..AROUND).map(|i| point(i, row));
        for q in std::iter::once(Vec3::new(0.0, y, 0.0)).chain(rim) {
            mesh.positions.push(q.to_array());
            mesh.normals.push([0.0, n, 0.0]);
            mesh.uvs.push([q.x / d as f32 + 0.5, q.z / d as f32 + 0.5]);
        }
        for i in 0..AROUND as u32 {
            let (p, q) = (at + 1 + i, at + 1 + (i + 1) % AROUND as u32);
            mesh.indices.push(if n > 0.0 { [at, p, q] } else { [at, q, p] });
        }
    }
    mesh.mat_slots = vec![0; mesh.indices.len()];
    mesh.closed = true;
    let (lo, hi) = mesh.bounds();
    solid(json!({"op": "raw_mesh", "mesh": mesh}), lo.map(f64::from), hi.map(f64::from))
}
