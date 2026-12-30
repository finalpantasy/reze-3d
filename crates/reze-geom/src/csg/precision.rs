//! Preserve details smaller than the rounding tolerance of a distant part.
use super::{
    combine_here, empty, left_nothing, merge_meshes, BooleanOp, MeshData, RezeResult, Solid, Way,
};

/// Check one coordinate at a time. A false positive only costs a search for gaps.
pub(super) fn small_edge(s: &Solid, limit: f64) -> bool {
    let d = limit as f32;
    // Every edge of a checked solid has equally many sides in both
    // directions. Visit each pair once, including at touching shells.
    for (i, range) in s.edges.start.windows(2).enumerate() {
        let p = s.mesh.positions[i];
        let sides = &s.edges.sides[range[0] as usize..range[1] as usize];
        for pair in sides.chunks_exact(2) {
            let v = pair[0].0;
            let q = s.mesh.positions[v as usize];
            if (p[0] - q[0]).abs() <= d && (p[1] - q[1]).abs() <= d && (p[2] - q[2]).abs() <= d {
                return true;
            }
        }
    }
    false
}

/// Cut disconnected regions at their own precision. An empty slab
/// separates whole solids, keeping any cavities with their outer shells.
pub(super) fn bands(
    a: &Solid,
    b: &Solid,
    limit: f64,
    axes: u8,
) -> Option<(u8, Vec<[MeshData; 2]>)> {
    let span = a.bounds.max.max(b.bounds.max) - a.bounds.min.min(b.bounds.min);
    let mut order = [0, 1, 2];
    order.sort_by(|&i, &j| span[j].total_cmp(&span[i]));
    let mut ranges: Vec<(f64, f64)> = Vec::new();
    for axis in order {
        let bit = 1 << axis;
        if axes & bit == 0 || span[axis] <= limit {
            continue;
        }
        ranges.clear();
        for s in [a, b] {
            for t in 0..s.mesh.indices.len() as u32 {
                let [x, y, z] = s.points(t).map(|v| v[axis]);
                let (lo, hi) = (x.min(y).min(z), x.max(y).max(z));
                // Adjacent triangles often arrive together. Fold each run
                // before sorting to avoid a range per triangle on dense parts.
                if let Some(last) = ranges.last_mut() {
                    if lo - last.1 <= limit && last.0 - hi <= limit {
                        last.0 = last.0.min(lo);
                        last.1 = last.1.max(hi);
                        continue;
                    }
                }
                ranges.push((lo, hi));
            }
        }
        ranges.sort_unstable_by(|x, y| x.0.total_cmp(&y.0));
        let mut breaks = Vec::new();
        let mut end = ranges[0].1;
        for &(lo, hi) in &ranges[1..] {
            if lo - end > limit {
                breaks.push(lo);
            }
            end = end.max(hi);
        }
        if breaks.is_empty() {
            continue;
        }
        drop(ranges);
        let mut groups: Vec<[MeshData; 2]> = vec![Default::default(); breaks.len() + 1];
        for (side, s) in [a, b].into_iter().enumerate() {
            // Preserve vertex order: the first copy of a rounded seam wins.
            let band = |i: usize| {
                let x = s.at(s.corner[i])[axis];
                breaks.partition_point(|&v| v <= x)
            };
            let mut ids = vec![u32::MAX; s.mesh.positions.len()];
            for &v in s.mesh.indices.iter().flatten() {
                ids[v as usize] = 0;
            }
            for (i, id) in ids.iter_mut().enumerate() {
                if *id == u32::MAX {
                    continue;
                }
                let m = &mut groups[band(i)][side];
                *id = m.positions.len() as u32;
                m.positions.push(s.mesh.positions[i]);
                m.normals.push(s.normal(i as u32).as_vec3().to_array());
                m.uvs.push(s.uv(i as u32).as_vec2().to_array());
                if !s.mesh.colors.is_empty() {
                    m.colors.push(s.color(i as u32));
                }
            }
            for (t, tri) in s.mesh.indices.iter().enumerate() {
                let m = &mut groups[band(tri[0] as usize)][side];
                m.closed = true;
                m.indices.push(tri.map(|v| ids[v as usize]));
                m.mat_slots.push(s.slot(t as u32));
            }
        }
        // Each recursive cut can split only along the remaining axes.
        return Some((axes ^ bit, groups));
    }
    None
}

/// Keep untouched pieces according to the operation. An empty answer
/// in one band says nothing about what remains in the others.
pub(super) fn separate_cut(
    op: BooleanOp,
    groups: Vec<[MeshData; 2]>,
    may_part: bool,
    axes: u8,
) -> RezeResult<(MeshData, Way)> {
    let mut keep = Vec::new();
    let mut way = Way::Whole;
    for [a, b] in groups {
        if a.indices.is_empty() {
            if op == BooleanOp::Union {
                keep.push(b);
            }
        } else if b.indices.is_empty() {
            if op != BooleanOp::Intersection {
                keep.push(a);
            }
        } else {
            match combine_here(op, &a, &b, may_part, axes) {
                Ok((m, how)) => {
                    if matches!(how, Way::Near | Way::Strip(_)) {
                        way = Way::Near;
                    }
                    keep.push(m);
                }
                Err(e) if left_nothing(&e) => {}
                Err(e) => return Err(e),
            }
        }
    }
    match keep.len() {
        0 => Err(empty()),
        1 => Ok((keep.pop().unwrap(), way)),
        _ => Ok((merge_meshes(&keep)?, way)),
    }
}
