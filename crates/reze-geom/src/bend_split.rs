//! Gives a bend points to move: splits only the edges that the bend takes away from a straight line,
//! so faces that stay flat keep their few triangles.

use std::collections::HashSet;
use std::sync::OnceLock;

use glam::DVec3;
use rayon::prelude::*;
use reze_types::{MeshData, RezeError, RezeResult};

use crate::formula::split_marked_edges;

/// Share of the shape's size a flat piece may stray from the bent shape when nobody says.
const AUTO: f64 = 0.004;
const MAX_TRIS: usize = 4_000_000;

fn size(m: &MeshData) -> f64 {
    let (lo, hi) = m.bounds();
    (0..3)
        .map(|k| (hi[k] - lo[k]) as f64)
        .map(|d| d * d)
        .sum::<f64>()
        .sqrt()
}

/// How far a face may stray when nobody says.
pub fn automatic(m: &MeshData) -> f64 {
    size(m) * AUTO
}

#[derive(Clone, Copy, Hash, Eq, PartialEq)]
enum Edge {
    Exact([u32; 3], [u32; 3]),
    Seam([u32; 3], [u32; 3]),
}

// The trial has no authored attributes. Use its interpolated four-float channel
// for a second position, snapped to the same cells as weld_positions. Both
// copies of a midpoint then inherit the same key even if they fall on opposite
// sides of a cell boundary. Subtract a common origin before rounding to f32.
fn seam_labels(m: &MeshData, per_meter: f64) -> Vec<[f32; 4]> {
    let cell = |p: [f32; 3]| p.map(|v| (f64::from(v) * per_meter).round());
    let origin = cell(m.positions[0]);
    m.positions
        .iter()
        .map(|&p| {
            let q = cell(p);
            [
                (q[0] - origin[0]) as f32,
                (q[1] - origin[1]) as f32,
                (q[2] - origin[2]) as f32,
                1.,
            ]
        })
        .collect()
}

// A physical edge can have different indices and opposite directions across a
// material or UV seam. Normalize signed zeros before comparing its endpoints.
fn edge(m: &MeshData, labels: &[[f32; 4]], t: &[u32; 3], e: usize) -> Edge {
    let (i, j) = (t[e] as usize, t[(e + 1) % 3] as usize);
    let bits = |p: [f32; 3]| p.map(|v| (v + 0.0).to_bits());
    if !labels.is_empty() {
        let key = |[x, y, z, _]: [f32; 4]| bits([x, y, z]);
        let (a, b) = (key(labels[i]), key(labels[j]));
        if a != b {
            return Edge::Seam(a.min(b), a.max(b));
        }
    }
    // Do not conflate every tiny edge contained in a single weld cell.
    let (a, b) = (bits(m.positions[i]), bits(m.positions[j]));
    Edge::Exact(a.min(b), a.max(b))
}

fn mark_shared(m: &MeshData, labels: &[[f32; 4]], marks: &mut [[bool; 3]], cuts: &HashSet<Edge>) {
    marks
        .par_iter_mut()
        .zip(&m.indices)
        .with_min_len(256)
        .for_each(|(mask, t)| {
            for (e, bit) in mask.iter_mut().enumerate() {
                *bit |= cuts.contains(&edge(m, labels, t, e));
            }
        });
}

fn longest(p: &[DVec3; 3]) -> (usize, f64) {
    let lengths = [0, 1, 2].map(|e| p[e].distance_squared(p[(e + 1) % 3]));
    let i = if lengths[0] > lengths[1] { 0 } else { 1 };
    let i = if lengths[i] > lengths[2] { i } else { 2 };
    (i, lengths[i])
}

// A dense, well-shaped mesh can be finished in one scan, without allocating
// endpoint locks or a cut mask. A single thin face still needs the chord test.
fn all_short(m: &MeshData, shortest: f64) -> bool {
    let short2 = shortest * shortest;
    let small = |t: &[u32; 3]| {
        let [a, b, c] = t.map(|i| DVec3::from_array(m.positions[i as usize].map(f64::from)));
        let (ab, ac) = (b - a, c - a);
        let longest = ab
            .length_squared()
            .max(ac.length_squared())
            .max(b.distance_squared(c));
        longest <= short2 && ab.cross(ac).length_squared() >= 1e-6 * longest * longest
    };
    let Some((first, rest)) = m.indices.split_first() else {
        return true;
    };
    small(first) && rest.par_iter().with_min_len(1024).all(small)
}

/// A chord can cross the tip of a thin face even inside the bend tolerance.
/// Test its exported normal against the local image of the source face. A
/// reflection or rotation changes both normals together. Refuse an optional
/// repair if a new face collapses at the precision the caller actually stores.
fn guard_chords(
    m: &MeshData,
    bend: &(impl Fn([f64; 3]) -> [f64; 3] + Sync),
    mapped: &(impl Fn(usize) -> [f64; 3] + Sync),
    checked: usize,
    shortest: f64,
    limit: f64,
    marks: &mut [[bool; 3]],
) -> Result<bool, ()> {
    let inspect = |t: &[u32; 3]| {
        if t.iter().all(|&i| (i as usize) < checked) {
            return None;
        }
        let p = t.map(|i| DVec3::from_array(m.positions[i as usize].map(f64::from)));
        let (i, length2) = longest(&p);
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        let side = p[j] - p[i];
        let tip = p[k] - p[i];
        let narrow = side.cross(tip).length_squared() < length2 * length2 * 1e-6;
        // As with distance sampling, ordinary sub-resolution faces take no
        // formula calls. Check slivers and every new face of a trial.
        if checked == 0 && !narrow && length2 <= shortest * shortest {
            return None;
        }
        let q = t.map(|id| DVec3::from_array(mapped(id as usize).map(|x| x as f32 as f64)));
        let chord = q[j] - q[i];
        let face = chord.cross(q[k] - q[i]);
        if checked != 0 && (!face.is_finite() || face.length_squared() == 0.0) {
            return Some(Err(()));
        }
        // The opposite corner is safely outside the chord's tolerance band.
        if !narrow && face.length_squared() > 4. * limit * limit * chord.length_squared() {
            return None;
        }
        let f = side.dot(tip) / length2;
        let height = tip - f * side;
        if !(0.0..=1.0).contains(&f) || height.length_squared() <= 1e-14 * length2 {
            return None;
        }
        // Probe both tangent directions at one interior point. Using the
        // whole chord as one tangent gives the wrong sign after a shear.
        let center = p[i] + (side + tip) / 3.0;
        let at = DVec3::from_array(bend(center.to_array()));
        let tangent = |d: DVec3| DVec3::from_array(bend((center + 1e-4 * d).to_array())) - at;
        let expected = tangent(side).cross(tangent(height));
        (expected.length_squared() > 0.0 && face.dot(expected) <= 0.0).then_some(Ok(i))
    };
    marks
        .par_iter_mut()
        .zip(&m.indices)
        .with_min_len(256)
        .try_for_each(|(mask, t)| {
            if let Some(i) = inspect(t) {
                mask[i?] = true;
            }
            Ok(())
        })?;
    Ok(marks.iter().flatten().any(|&bit| bit))
}

/// A regularly sampled wave already satisfies its distance bound.
/// Return only the extra cuts needed to keep narrow faces oriented.
pub(crate) fn chord_cuts(
    m: &MeshData,
    bend: &(impl Fn([f64; 3]) -> [f64; 3] + Sync),
    at: &(impl Fn(usize) -> [f64; 3] + Sync),
    checked: usize,
    limit: f64,
) -> RezeResult<Option<Vec<[bool; 3]>>> {
    let mut marks = vec![[false; 3]; m.indices.len()];
    if !guard_chords(m, bend, at, checked, 0., limit, &mut marks)
        .map_err(|()| RezeError::geom("wave: a sample collapses at this precision"))?
    {
        return Ok(None);
    }
    let mut cuts = HashSet::new();
    for (mask, t) in marks.iter().zip(&m.indices) {
        for (e, &cut) in mask.iter().enumerate() {
            if cut {
                cuts.insert(edge(m, &[], t, e));
            }
        }
    }
    mark_shared(m, &[], &mut marks, &cuts);
    needles(m, &[], &mut marks);
    Ok(Some(marks))
}

/// Marks the longest edge of every needle that is split. Cutting only a shorter edge of three points
/// in a line leaves a new edge as long as the one that went, and that could go on for ever.
fn needles(m: &MeshData, labels: &[[f32; 4]], marks: &mut [[bool; 3]]) {
    let thin: Vec<(usize, usize)> = m
        .indices
        .par_iter()
        .enumerate()
        .with_min_len(1024)
        .filter_map(|(i, t)| {
            let p = t.map(|i| DVec3::from_array(m.positions[i as usize].map(f64::from)));
            let (e, length2) = longest(&p);
            // twice the area over the longest edge is the height
            ((p[1] - p[0]).cross(p[2] - p[0]).length() < length2 * 1e-3).then_some((i, e))
        })
        .collect();
    loop {
        let more: HashSet<_> = thin
            .iter()
            .filter(|&&(i, e)| !marks[i][e] && marks[i].contains(&true))
            .map(|&(i, e)| edge(m, labels, &m.indices[i], e))
            .collect();
        if more.is_empty() {
            return;
        }
        mark_shared(m, labels, marks, &more);
    }
}

/// Splits edges of `m` until none strays more than `max_bend` from what `bend` makes of it.
/// Zero means automatic, which also stops at a few times the starting triangles. With `enough`, a
/// mesh past that many triangles is of no more use to the caller, and the splitting ends there.
pub fn split_for_bend(
    source: &mut MeshData,
    bend: impl Fn([f64; 3]) -> [f64; 3] + Sync,
    max_bend: f64,
    enough: Option<usize>,
) -> RezeResult<()> {
    let refresh = !source.tangents.is_empty() && source.tangents.len() == source.positions.len();
    split_geometry(source, bend, max_bend, enough)?;
    if refresh && source.tangents.len() != source.positions.len() {
        source.tangents = crate::uv_adapter::compute_lengyel_tangents(
            &source.positions,
            &source.normals,
            &source.uvs,
            &source.indices,
        );
    }
    Ok(())
}

// A caller rebuilding tangents after applying the deformation can use the geometry directly.
pub(crate) fn split_geometry(
    source: &mut MeshData,
    bend: impl Fn([f64; 3]) -> [f64; 3] + Sync,
    max_bend: f64,
    enough: Option<usize>,
) -> RezeResult<()> {
    let size = size(source);
    if !size.is_finite() || size <= 0.0 {
        return Ok(());
    }
    let auto = max_bend <= 0.0;
    let limit = if auto { size * AUTO } else { max_bend };
    let most = if auto {
        4 * source.indices.len() + 5000
    } else {
        MAX_TRIS
    };
    // a bend with a jump in it never gets straight; stop at edges this short
    let shortest = if auto {
        size / 200.0
    } else {
        (size / 4096.0).max(limit * 0.5)
    };
    if enough.is_some_and(|n| source.indices.len() > n) || all_short(source, shortest) {
        return Ok(());
    }
    let mix = |a: [f64; 3], b: [f64; 3], t: f64| {
        let s = 1.0 - t;
        [
            a[0] * s + b[0] * t,
            a[1] * s + b[1] * t,
            a[2] * s + b[2] * t,
        ]
    };
    let distance2 = |a: [f64; 3], b: [f64; 3]| {
        let (x, y, z) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
        x * x + y * y + z * z
    };
    let mut welded = false;
    // Limit the extra endpoint cache to 16 MiB, even on multi-million vertex meshes.
    const CACHE_LIMIT: usize = 16 * 1024 * 1024 / std::mem::size_of::<OnceLock<[f64; 3]>>();
    let mut mapped = Vec::new();
    let mut scanned = 0;
    let mut trial: Option<MeshData> = None;
    let mut plan: Vec<Vec<[bool; 3]>> = Vec::new();
    let mut budget = most.min(MAX_TRIS).min(enough.unwrap_or(usize::MAX));
    let mut checked = 0;
    loop {
        let m = trial.as_ref().unwrap_or(source);
        if (trial.is_none() && auto && m.indices.len() >= most)
            || enough.is_some_and(|n| m.indices.len() > n)
        {
            return Ok(());
        }
        // Every new edge includes an appended midpoint. Keep prior decisions
        // and lazily evaluate only vertices needed by long edges or thin faces.
        let start = scanned;
        scanned = m.positions.len();
        let needed = scanned.min(CACHE_LIMIT);
        if needed > mapped.capacity() && mapped.capacity() > CACHE_LIMIT / 2 {
            // Vec normally doubles here, overshooting the cap for the final round.
            mapped.reserve_exact(CACHE_LIMIT - mapped.len());
        }
        mapped.resize_with(needed, OnceLock::new);
        let at = |i: usize| {
            let eval = || bend(m.positions[i].map(f64::from));
            match mapped.get(i) {
                Some(cell) => *cell.get_or_init(eval),
                None => eval(),
            }
        };
        // the answer depends only on the two ends, so both sides of an edge split alike
        let strays = |a: u32, b: u32| {
            let (mut i, mut j) = (a as usize, b as usize);
            if i < start && j < start {
                return false;
            }
            let xyz = |p: [f32; 3]| [p[0] as f64, p[1] as f64, p[2] as f64];
            let mut a = xyz(m.positions[i]);
            let mut b = xyz(m.positions[j]);
            if distance2(a, b) <= shortest * shortest {
                return false;
            }
            if b < a {
                std::mem::swap(&mut i, &mut j);
                std::mem::swap(&mut a, &mut b);
            }
            let (fa, fb) = (at(i), at(j));
            for t in [0.5, 0.25, 0.75] {
                if distance2(bend(mix(a, b, t)), mix(fa, fb, t)) > limit * limit {
                    return true;
                }
            }
            false
        };
        // Adjacent faces usually visit the same edge twice. Reuse the first
        // decision in a small per-worker table. Collisions only cost a miss.
        let mut marks: Vec<[bool; 3]> = m
            .indices
            .par_iter()
            .with_min_len(256)
            .map_init(
                || [([0u32; 2], false); 128],
                |recent, t| {
                    let mut sample = |a: u32, b: u32| {
                        let key = [a.min(b), a.max(b)];
                        let slot = (key[0].wrapping_mul(17) ^ key[1]) as usize % recent.len();
                        let entry = &mut recent[slot];
                        if entry.0 != key {
                            *entry = (key, strays(a, b));
                        }
                        entry.1
                    };
                    [sample(t[0], t[1]), sample(t[1], t[2]), sample(t[2], t[0])]
                },
            )
            .collect();
        if !marks.iter().flatten().any(|x| *x) {
            if checked == 0 && m.indices.len() >= budget {
                return Ok(());
            }
            match guard_chords(m, &bend, &at, checked, shortest, limit, &mut marks) {
                Err(()) => return Ok(()),
                Ok(false) => {
                    // Replay converged corrections with all UV and skin streams.
                    for cuts in plan {
                        split_marked_edges(source, &cuts);
                    }
                    return Ok(());
                }
                Ok(true) => {}
            }
            checked = m.positions.len();
            // Try extra cuts on geometry alone. In particular, do not weld
            // unrelated vertices just because a distant face needs a cut.
            if trial.is_none() {
                budget = budget.min(3 * m.indices.len() + 32);
                if m.indices.len() >= budget {
                    return Ok(());
                }
                trial = Some(MeshData {
                    positions: m.positions.clone(),
                    indices: m.indices.clone(),
                    colors: if welded {
                        Vec::new()
                    } else {
                        seam_labels(m, 1e6 / size)
                    },
                    ..MeshData::default()
                });
            }
        }
        let repairing = trial.is_some();
        let m = trial.as_mut().unwrap_or(source);
        if !welded && !repairing {
            // Retain the original weld only for required distance cuts.
            crate::formula::weld_positions(m, 1e6 / size);
            mapped.clear();
            scanned = 0;
            welded = true;
            continue;
        }
        if repairing && (plan.len() >= 8 || m.indices.len() >= budget) {
            return Ok(());
        }
        let labels = if repairing { m.colors.as_slice() } else { &[] };
        if repairing {
            // Share all trial cuts, including any new distance cuts.
            let mut cuts = HashSet::new();
            for (mask, t) in marks.iter().zip(&m.indices) {
                for (e, &cut) in mask.iter().enumerate() {
                    if cut {
                        cuts.insert(edge(m, labels, t, e));
                    }
                }
            }
            mark_shared(m, labels, &mut marks, &cuts);
        }
        needles(m, labels, &mut marks);
        if repairing {
            // Each marked side adds exactly one triangle in split_marked_edges.
            let extra = marks.iter().flatten().filter(|&&x| x).count();
            if m.indices.len() + extra > budget {
                return Ok(());
            }
            split_marked_edges(m, &marks);
            plan.push(marks);
            continue;
        }
        split_marked_edges(m, &marks);
        if enough.is_some_and(|n| m.indices.len() > n) {
            return Ok(());
        }
        if m.indices.len() > MAX_TRIS {
            return Err(RezeError::invalid(format!(
                "formula_warp: a detail of {limit} m needs more than {MAX_TRIS} triangles; allow more"
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Four points in a line, in two triangles without any width: each cut of a shorter edge left
    /// another one just as long.
    #[test]
    fn points_in_a_line_come_to_an_end() {
        let mut m = MeshData {
            positions: [0.0, 1.0, 2.0, 3.0].map(|x| [x / 3.0, 0.0, 0.0]).to_vec(),
            indices: vec![[1, 2, 0], [2, 3, 0]],
            ..Default::default()
        };
        // straight at the quarters of the whole line, so only its pieces ask to be split
        let wave = |p: [f64; 3]| [p[0], 0.05 * (p[0] * 4.0 * std::f64::consts::PI).sin(), 0.0];
        split_for_bend(&mut m, wave, 0.0, None).unwrap();
        assert!((3..300).contains(&m.indices.len()), "{}", m.indices.len());
    }

    /// A try that can't be used is not worked out to millions of triangles.
    #[test]
    fn splitting_ends_once_there_are_enough() {
        let wave = |p: [f64; 3]| {
            [
                p[0],
                p[1] + 0.1 * (p[0] * 9.0).sin() * (p[2] * 9.0).cos(),
                p[2],
            ]
        };
        let mut m = crate::primitives::make_box(1.0, 1.0, 1.0, [1; 3]).unwrap();
        split_for_bend(&mut m, wave, 1e-6, Some(2000)).unwrap();
        // one round makes at most four of each
        assert!(
            (2001..=8000).contains(&m.indices.len()),
            "{}",
            m.indices.len()
        );
    }
}
