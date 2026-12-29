//! Index for the many edge-distance queries in a wear or grime pass.
//! Build from the same neighborhood lists as the sparse index. A slice per
//! cell avoids hashing each sample and preserves segment order and ties.

use super::{add, sub, Segment, SegmentGrid, V};
#[cfg(target_arch = "x86_64")]
mod blocks;

pub(super) enum Lookup {
    Sparse(SegmentGrid),
    Compact(Cells),
}

impl Lookup {
    pub(super) fn new(lines: &[(V, V)], reach: f32, segments: &[Segment]) -> Self {
        let grid = SegmentGrid::new(reach, lines.iter().copied());
        match Cells::pack(&grid, lines, reach.max(1e-6), segments) {
            Some(index) => Self::Compact(index),
            None => Self::Sparse(grid),
        }
    }

    #[inline]
    pub(super) fn nearest_sq(&self, p: V, limit: f32, distance: impl Fn(usize) -> f32) -> f32 {
        let mut best = limit;
        let mut visit = |i| best = best.min(distance(i));
        match self {
            Self::Sparse(grid) => grid.near(p, visit),
            Self::Compact(index) => {
                let Some(i) = index.locate(p) else { return limit; };
                let ids = index.ids_at(i);
                #[cfg(target_arch = "x86_64")]
                if ids.len() >= blocks::WIDTH {
                    if let Some(blocks) = &index.blocks {
                        return blocks.nearest_sq(i, p, limit);
                    }
                }
                for &id in ids {
                    visit(id as usize);
                }
            }
        }
        best
    }
}

pub(super) struct Cells {
    cell: f32,
    origin: [i32; 3],
    dim: [usize; 3],
    offsets: Vec<u32>,
    ids: Vec<u32>,
    #[cfg(target_arch = "x86_64")]
    blocks: Option<blocks::Packed>,
}

fn key(cell: f32, p: V) -> [i32; 3] {
    p.map(|x| (x / cell).floor() as i32)
}

impl Cells {
    fn pack(grid: &SegmentGrid, lines: &[(V, V)], cell: f32, _segments: &[Segment]) -> Option<Self> {
        // Limit both empty space and the total references, even when every
        // line is in the same cell. Large or widely separated jobs stay sparse.
        const MAX_CELLS: usize = 65_536;
        const MAX_IDS: usize = 27 * 16_384;
        if lines.is_empty() || lines.len() > 16_384 { return None; }
        let mut lo = [i32::MAX; 3];
        let mut hi = [i32::MIN; 3];
        for &(a, b) in lines {
            // Grid::line samples a + (b - a) * t. Use its actual rounded
            // endpoint, which can fall on a different side of a cell boundary.
            for p in [a, add(a, sub(b, a))] {
                if !p.iter().all(|x| x.is_finite()) { return None; }
                let k = key(cell, p);
                for i in 0..3 {
                    lo[i] = lo[i].min(k[i].checked_sub(1)?);
                    hi[i] = hi[i].max(k[i].checked_add(1)?);
                }
            }
        }
        let dim = [0, 1, 2].map(|k| (hi[k] as i64 - lo[k] as i64 + 1) as usize);
        let n = dim.into_iter().try_fold(1usize, usize::checked_mul)?;
        if n == 0 || n > MAX_CELLS { return None; }

        let mut offsets = Vec::with_capacity(n + 1);
        let mut ids = Vec::new();
        offsets.push(0);
        for z in lo[2]..=hi[2] {
            for y in lo[1]..=hi[1] {
                for x in lo[0]..=hi[0] {
                    // SegmentGrid depends only on the cell key. Verify that
                    // this point represents it even at large world offsets.
                    let k = [x, y, z];
                    let p = k.map(|v| (v as f32 + 0.5) * cell);
                    if key(cell, p) != k { return None; }
                    grid.near(p, |id| {
                        if ids.len() <= MAX_IDS { ids.push(id as u32); }
                    });
                    if ids.len() > MAX_IDS { return None; }
                    offsets.push(ids.len() as u32);
                }
            }
        }
        #[cfg(target_arch = "x86_64")]
        let blocks = blocks::Packed::new(&offsets, &ids, _segments);
        Some(Self {
            cell, origin: lo, dim, offsets, ids,
            #[cfg(target_arch = "x86_64")]
            blocks,
        })
    }

    #[inline]
    fn locate(&self, p: V) -> Option<usize> {
        let k = key(self.cell, p);
        let [x, y, z] = [0, 1, 2].map(|i| k[i].wrapping_sub(self.origin[i]) as usize);
        let [w, h, d] = self.dim;
        if x >= w || y >= h || z >= d { return None; }
        Some((z * h + y) * w + x)
    }

    #[inline]
    fn ids_at(&self, i: usize) -> &[u32] {
        &self.ids[self.offsets[i] as usize..self.offsets[i + 1] as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{dot, scale, Edges};

    #[test]
    fn packed_visits_match_the_grid_across_boundaries_and_overlapping_lines() {
        let lines = [
            ([-1.0, 0.1, 0.0], [0.6, 0.1, 0.0]),
            ([0.0, -0.5, 0.0], [0.6, 0.6, 0.5]),
            ([0.0; 3], [0.0; 3]),
            ([0.6, 0.1, 0.0], [-1.0, 0.1, 0.0]),
        ];
        for reach in [0.1, 0.25] {
            let sparse = SegmentGrid::new(reach, lines.into_iter());
            let Lookup::Compact(packed) = Edges::new(lines.to_vec(), reach).grid
                else { panic!("expected compact grid"); };
            for x in -14..=10 {
                for y in -9..=9 {
                    for z in -4..=9 {
                        let p = [x, y, z].map(|v| v as f32 * reach);
                        for p in [p, p.map(f32::next_up), p.map(f32::next_down)] {
                            let mut expected = Vec::new();
                            let mut found = Vec::new();
                            sparse.near(p, |i| expected.push(i));
                            if let Some(i) = packed.locate(p) {
                                found.extend(packed.ids_at(i).iter().map(|&id| id as usize));
                            }
                            assert_eq!(found, expected, "{p:?} at {reach}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn distant_points_and_large_coordinates_keep_the_sparse_index() {
        for lines in [
            vec![],
            vec![([0.0; 3], [0.0; 3]), ([4.0; 3], [4.0; 3])],
            vec![([1e20; 3], [1e20; 3])],
            vec![([-1e7; 3], [-1e7; 3]), ([1e7; 3], [1e7; 3])],
        ] {
            assert!(matches!(Edges::new(lines, 0.01).grid, Lookup::Sparse(_)));
        }
    }

    #[test]
    fn nearest_distances_match_scalar_grid_for_dense_tails_and_sparse_fallbacks() {
        let reach = 0.25;
        for count in [1, 7, 8, 9, 15, 16, 17, 65] {
            let mut lines: Vec<_> = (0..count).map(|i| {
                let a = [0.001 * i as f32, 0.04, 0.015];
                let b = if i % 5 == 0 { a } else { [0.1, 0.002 * i as f32, 0.17] };
                (a, b)
            }).collect();
            // One isolated list and a point far enough to force a sparse grid.
            lines.push(([1.0; 3], [1.0; 3]));
            for sparse in [false, true] {
                if sparse { lines.push(([90.0; 3], [90.0; 3])); }
                let reference = SegmentGrid::new(reach, lines.iter().copied());
                let edges = Edges::new(lines.clone(), reach);
                assert_eq!(matches!(edges.grid, Lookup::Sparse(_)), sparse);
                #[cfg(target_arch = "x86_64")]
                if let Lookup::Compact(cells) = &edges.grid {
                    assert_eq!(cells.blocks.is_some(), count >= 8 && is_x86_feature_detected!("avx2"));
                }
                let check = |p| {
                    let mut best = reach * reach;
                    reference.near(p, |id| {
                        let (a, b) = lines[id];
                        let d = sub(b, a);
                        let t = (dot(sub(p, a), d) / dot(d, d).max(1e-20)).clamp(0.0, 1.0);
                        let off = sub(p, add(a, scale(d, t)));
                        best = best.min(dot(off, off));
                    });
                    let found = edges.grid.nearest_sq(p, reach * reach, |id| {
                        let (a, d, len2) = edges.seg[id];
                        let t = (dot(sub(p, a), d) / len2).clamp(0.0, 1.0);
                        let off = sub(p, add(a, scale(d, t)));
                        dot(off, off)
                    });
                    assert_eq!(found.to_bits(), best.to_bits(), "{count} {p:?}");
                    let expected = 1.0 - best.sqrt() / reach;
                    assert_eq!(edges.near(p).to_bits(), expected.to_bits(), "{count} {p:?}");
                };
                for x in -16..=32 {
                    for y in -4..=16 {
                        let p = [x as f32 / 64.0, y as f32 / 64.0, 0.06];
                        check(p);
                        check(p.map(f32::next_down));
                        check(p.map(f32::next_up));
                    }
                }
                for p in [[1.0; 3], [90.0; 3], [-1e20; 3], [1e20; 3]] { check(p); }
            }
        }
    }

    #[test]
    fn compact_grid_keeps_scalar_distances_when_dense_tables_would_be_too_large() {
        // 27 cells with 2,400 point segments each need 8,100 blocks.
        let mut lines = vec![([0.0; 3], [0.0; 3]); 2400];
        lines[2399] = ([0.125; 3], [0.125; 3]);
        let edges = Edges::new(lines, 0.25);
        let Lookup::Compact(cells) = &edges.grid else { panic!("expected compact grid"); };
        assert_eq!(cells.ids.len(), 27 * 2400);
        #[cfg(target_arch = "x86_64")]
        assert!(cells.blocks.is_none());
        assert_eq!(edges.near([0.125, 0.125, 0.25]), 0.5);
    }
}
