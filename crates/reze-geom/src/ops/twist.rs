//! A chord test at halves and quarters can see four whole turns as a straight line.
//! Give it axial bands first. Each cut adds one triangle per crossed edge, even
//! on a very long, thin face. The two boundaries of a clamped twist are cuts too.

use crate::formula::MAX_TRIS;
use reze_ops::Axis;
use reze_types::{MeshData, RezeError, RezeResult};
use std::{collections::HashMap, f64::consts::TAU};

const STEPS_PER_TURN: f64 = 32.0;

pub(super) fn sample(
    base: &mut MeshData,
    axis: Axis,
    min: f64,
    max: f64,
    angle: f64,
    ranged: bool,
) -> RezeResult<()> {
    if !angle.is_finite() {
        return Err(RezeError::invalid("twist angle must be finite"));
    }
    if angle.abs() <= 2.0 * TAU && (!ranged || angle.abs() < TAU) {
        return Ok(());
    }
    if base.positions.iter().flatten().any(|v| !v.is_finite())
        || base
            .indices
            .iter()
            .flatten()
            .any(|&i| i as usize >= base.positions.len())
    {
        return Err(RezeError::geom(
            "twist requires finite positions and valid triangle indices",
        ));
    }
    let (lo, hi) = if ranged {
        super::axis_bounds(base, axis)
    } else {
        (min, max)
    };
    let (start, end) = (min.max(lo), max.min(hi));
    if start >= end {
        return Ok(());
    }
    let too_many = || {
        RezeError::geom(format!(
            "twist exceeds {MAX_TRIS} triangles. Use fewer turns or a coarser mesh"
        ))
    };
    let turns = angle.abs() / TAU * ((end - start) / (max - min));
    let steps = (turns * STEPS_PER_TURN).ceil().max(1.0) as usize;
    if steps > MAX_TRIS || base.indices.len() > MAX_TRIS {
        return Err(too_many());
    }
    let height = |mesh: &MeshData, i: u32| mesh.positions[i as usize][axis as usize];
    // A fine mesh may already sample the entire turn. Keep its triangles
    // for the usual chord test rather than superimposing a second grid.
    let step = (end - start) / steps as f64;
    if !ranged
        && base.indices.iter().all(|tri| {
            let [a, b, c] = tri.map(|i| height(base, i));
            f64::from(a.max(b).max(c)) - f64::from(a.min(b).min(c)) <= step
        })
    {
        return Ok(());
    }
    let planes: Vec<_> = (0..=steps)
        .map(|i| (start + (end - start) * (i as f64 / steps as f64)) as f32)
        .collect();
    if planes.windows(2).any(|p| p[0] >= p[1]) {
        return Err(RezeError::geom(
            "twist samples are too close for mesh precision. Use fewer turns or a wider range",
        ));
    }
    let between = |mesh: &MeshData, a: u32, b: u32| {
        let (x, y) = (height(mesh, a), height(mesh, b));
        let first = planes.partition_point(|&h| h <= x.min(y));
        let last = planes.partition_point(|&h| h < x.max(y));
        &planes[first..last.max(first)]
    };
    let mut count = base.indices.len();
    for &[a, b, c] in &base.indices {
        count += between(base, a, b).len() + between(base, b, c).len() + between(base, c, a).len();
        if count > MAX_TRIS {
            return Err(too_many());
        }
    }
    if count - base.indices.len() > (u32::MAX as usize).saturating_sub(base.positions.len()) {
        return Err(RezeError::geom("twist exceeds the mesh index limit"));
    }
    if count == base.indices.len() {
        return Ok(());
    }
    let out = base;
    let indices = std::mem::replace(&mut out.indices, Vec::with_capacity(count));
    let slots = std::mem::replace(&mut out.mat_slots, Vec::with_capacity(count));
    // Share an indexed edge, never a position. Two sides of a UV seam may
    // have different attributes, but both interpolate from low to high.
    // Store one starting index per edge, independent of the number of turns.
    let mut first = HashMap::new();
    let mut edge = |out: &mut MeshData, a, b| {
        let cuts = between(out, a, b);
        if cuts.is_empty() {
            return 0..0;
        }
        let start = *first.entry((a, b)).or_insert_with(|| {
            let start = out.positions.len() as u32;
            let lo = f64::from(height(out, a));
            let span = f64::from(height(out, b)) - lo;
            for &h in cuts {
                let t = (f64::from(h) - lo) / span;
                let i = interpolate(out, a as usize, b as usize, t);
                out.positions[i as usize][axis as usize] = h;
            }
            start
        });
        start..start + cuts.len() as u32
    };
    for (idx, &tri) in indices.iter().enumerate() {
        let mut abc = tri;
        let mut flip = false;
        for (i, j) in [(0, 1), (1, 2), (0, 1)] {
            if height(out, abc[i]) > height(out, abc[j]) {
                abc.swap(i, j);
                flip = !flip;
            }
        }
        let [a, b, c] = abc;
        let slot = slots.get(idx).copied().unwrap_or_default();
        let cuts = between(out, a, c);
        if cuts.is_empty() {
            out.indices.push(tri);
            out.mat_slots.push(slot);
            continue;
        }
        let emit = |out: &mut MeshData, x, y, z| {
            if x != z {
                out.indices.push(if flip { [z, y, x] } else { [x, y, z] });
            }
        };
        // Walk a-b-c and a-c together. Include b on its own side even if
        // its height falls strictly between two planes.
        let mut via_b = edge(out, a, b).chain(edge(out, b, c));
        let across = edge(out, a, c);
        let middle = height(out, b);
        let (mut left, mut right) = (a, a);
        let mut passed = false;
        for (&h, r) in cuts.iter().zip(across) {
            if !passed && h > middle {
                emit(out, left, b, right);
                left = b;
            }
            passed = h >= middle;
            let l = if h == middle {
                b
            } else {
                via_b
                    .next()
                    .ok_or_else(|| RezeError::geom("twist could not align edge samples"))?
            };
            emit(out, left, l, r);
            emit(out, left, r, right);
            (left, right) = (l, r);
        }
        if !passed {
            emit(out, left, b, right);
            left = b;
        }
        emit(out, left, c, right);
        out.mat_slots.resize(out.indices.len(), slot);
    }
    debug_assert_eq!(count, out.indices.len());
    Ok(())
}

fn interpolate(m: &mut MeshData, a: usize, b: usize, t: f64) -> u32 {
    let i = m.positions.len();
    let mix = |x: f32, y: f32| (f64::from(x) * (1.0 - t) + f64::from(y) * t) as f32;
    m.positions.push(std::array::from_fn(|k| {
        mix(m.positions[a][k], m.positions[b][k])
    }));
    // Formula warps carry the original shading through the deformation.
    if m.normals.len() == i {
        let v = |j: usize| glam::DVec3::from_array(m.normals[j].map(f64::from));
        let n = v(a).lerp(v(b), t).normalize_or_zero();
        m.normals.push(n.to_array().map(|x| x as f32));
    }
    for uv in [&mut m.uvs, &mut m.uvs1] {
        if uv.len() == i {
            uv.push(std::array::from_fn(|k| mix(uv[a][k], uv[b][k])));
        }
    }
    if m.colors.len() == i {
        m.colors
            .push(std::array::from_fn(|k| mix(m.colors[a][k], m.colors[b][k])));
    }
    if m.joints.len() == i && m.weights.len() == i {
        // Combine repeated influences before keeping the four strongest.
        let mut weights = smallvec::SmallVec::<[(u16, f64); 8]>::new();
        for (v, scale) in [(a, 1.0 - t), (b, t)] {
            for (joint, w) in m.joints[v].into_iter().zip(m.weights[v]) {
                let w = f64::from(w) * scale;
                if let Some((_, total)) = weights.iter_mut().find(|(j, _)| *j == joint) {
                    *total += w;
                } else if w > 0.0 {
                    weights.push((joint, w));
                }
            }
        }
        weights.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        weights.resize(4, (0, 0.0));
        let sum: f64 = weights.iter().map(|w| w.1).sum();
        m.joints.push(std::array::from_fn(|k| weights[k].0));
        m.weights.push(std::array::from_fn(|k| {
            if sum > 0.0 {
                (weights[k].1 / sum) as f32
            } else {
                0.0
            }
        }));
    }
    i as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vertex_on_a_cut_is_reused_for_both_windings() {
        let mut mesh = MeshData::default();
        mesh.positions = vec![[-1., 0., 0.], [1., 0.5, 0.], [0., 1., 0.]];
        for (tri, sign) in [([0, 1, 2], 1.), ([1, 0, 2], -1.), ([2, 0, 1], 1.)] {
            mesh.indices = vec![tri];
            let mut m = mesh.clone();
            sample(&mut m, Axis::Y, 0., 1., 4. * TAU, false).unwrap();
            assert_eq!(m.indices.len(), 254);
            assert_eq!(m.positions.iter().filter(|p| p[1] == 0.5).count(), 2);
            let area: f32 = m
                .indices
                .iter()
                .map(|face| {
                    let [a, b, c] = face.map(|i| m.positions[i as usize]);
                    let twice =
                        ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])) * sign;
                    assert!(twice > 0.);
                    twice * 0.5
                })
                .sum();
            assert!((area - 0.75).abs() < 1e-5);
        }
    }

    #[test]
    fn malformed_edges_return_an_error() {
        let mut mesh = crate::primitives::make_box(1., 1., 1., [1; 3]).unwrap();
        mesh.indices[0][0] = u32::MAX;
        assert!(crate::ops::twist_mesh(&mesh, Axis::Y, 4. * TAU, None).is_err());
        mesh.indices[0][0] = 0;
        mesh.positions[0][1] = f32::NAN;
        assert!(crate::ops::twist_mesh(&mesh, Axis::Y, 4. * TAU, None).is_err());
    }

    #[test]
    fn twists_do_not_cross_the_opposite_face() {
        let bar = crate::primitives::make_box(1.0, 1.0, 0.125, [1; 3]).unwrap();
        for (turns, range) in [
            (4.0, None),
            (-8.0, None),
            (-4.0, Some([(-0.236).into(), 0.144.into()])),
        ] {
            let m = crate::ops::twist_mesh(&bar, Axis::Y, turns * TAU, range.as_ref()).unwrap();
            assert!(
                crate::fold::crossing(&m, usize::MAX).is_none(),
                "{turns} turns"
            );
        }
    }
}
