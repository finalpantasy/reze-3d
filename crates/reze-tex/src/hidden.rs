//! How boxed in each point of a surface is: 0 on an open face, toward 1 deep in a gap.
//! Parts that only touch or pass through each other count too; they need no shared edge.
//! It is worked out once for each small cell the surface runs through and blended between cells.

use crate::finish::{add, dot, norm, scale, sub, V};
use rayon::prelude::*;
use reze_types::MeshData;

/// Cells the grid may hold; a big model gets coarser cells.
const MOST_CELLS: f32 = 8.0e6;
const STEPS: [f32; 5] = [1.0, 2.2, 3.6, 5.4, 7.6];
/// A cell keeps one value for each of the six ways its surface can mostly face.
const NONE: f32 = -1.0;

struct Grid {
    lo: V,
    cell: f32,
    dim: [usize; 3],
    /// 0 where no surface runs, else one more than the cell's place in the lists.
    slot: Vec<u32>,
}

pub(crate) struct Hidden {
    grid: Grid,
    value: Vec<[f32; 6]>,
}

impl Grid {
    fn slot(&self, x: i64, y: i64, z: i64) -> u32 {
        let [a, b, c] = self.dim.map(|d| d as i64);
        if x < 0 || y < 0 || z < 0 || x >= a || y >= b || z >= c {
            return 0;
        }
        self.slot[((z * b + y) * a + x) as usize]
    }

    /// The cell below a point in each direction, and how far the point is into it.
    fn place(&self, p: V) -> ([i64; 3], V) {
        let q = [0, 1, 2].map(|k| (p[k] - self.lo[k]) / self.cell - 0.5);
        let base = q.map(f32::floor);
        (base.map(|v| v as i64), sub(q, base))
    }

    /// Test the whole neighborhood once on interior cells. Keep the x,
    /// then y, then z order of the scalar loop, including the multiplies.
    #[inline]
    fn round(&self, p: V, mut f: impl FnMut(u32, f32)) {
        let ([x, y, z], [u, v, w]) = self.place(p);
        let [a, b, c] = self.dim;
        let xy = [(1.0 - u) * (1.0 - v), u * (1.0 - v), (1.0 - u) * v, u * v];
        if (x as usize) < a.saturating_sub(1) && (y as usize) < b.saturating_sub(1)
            && (z as usize) < c.saturating_sub(1)
        {
            let i = (z as usize * b + y as usize) * a + x as usize;
            for (plane, weight) in [(i, 1.0 - w), (i + a * b, w)] {
                if weight <= 0.0 { continue; }
                let block = &self.slot[plane..plane + a + 2];
                for (s, k) in [block[0], block[1], block[a], block[a + 1]].into_iter().zip(xy) {
                    let k = k * weight;
                    if s != 0 && k > 0.0 { f(s - 1, k); }
                }
            }
        } else if x >= -1 && y >= -1 && z >= -1 && x < a as i64 && y < b as i64 && z < c as i64 {
            for i in 0..8 {
                let s = self.slot(x + (i & 1) as i64, y + ((i >> 1) & 1) as i64, z + (i >> 2) as i64);
                let k = xy[i & 3] * if i < 4 { 1.0 - w } else { w };
                if s != 0 && k > 0.0 { f(s - 1, k); }
            }
        }
    }

    fn fill(&self, p: V) -> f32 {
        let mut sum = 0.0;
        self.round(p, |_, w| sum += w);
        sum
    }

    /// 0 in the open, about 0.4 in a square corner, toward 1 in a slot.
    fn shut(&self, ways: &[V], p: V, n: V) -> f32 {
        let from = add(p, scale(n, self.cell * 1.6));
        let (mut shut, mut all) = (0.0, 0.0);
        for w in ways {
            let up = dot(*w, n);
            if up < 0.22 {
                continue;
            }
            let mut open = 1.0f32;
            for s in STEPS {
                let k = self.fill(add(from, scale(*w, s * self.cell)));
                open = open.min(1.0 - k * (1.0 - s / 11.0));
            }
            shut += (1.0 - open) * up;
            all += up;
        }
        if all > 0.0 { shut / all } else { 0.0 }
    }
}

/// Which of the six ways a direction mostly faces along one axis.
fn side(n: V, axis: usize) -> usize {
    axis * 2 + usize::from(n[axis] < 0.0)
}

impl Hidden {
    pub fn for_mesh(mesh: &MeshData) -> Option<Hidden> {
        let (lo, hi) = mesh.bounds();
        // A single sheet with perpendicular normals has no surface in
        // either outward hemisphere. Tilted normals can still see the sheet.
        for axis in 0..3 {
            if lo[axis] == hi[axis] && mesh.normals.iter().all(|n| {
                n[(axis + 1) % 3] == 0.0 && n[(axis + 2) % 3] == 0.0
            }) {
                return None;
            }
        }
        let size = sub(hi, lo);
        let long = size[0].max(size[1]).max(size[2]).max(1e-4);
        let mut cell = (long / 128.0).clamp(0.0008, 0.012);
        let room = |cell: f32| size.map(|x| (x / cell).ceil() + 5.0);
        while room(cell).iter().product::<f32>() > MOST_CELLS {
            cell *= 1.2;
        }
        let dim = room(cell).map(|x| x as usize);
        let mut grid = Grid { lo: sub(lo, [cell * 2.0; 3]), cell, dim, slot: vec![0; dim[0] * dim[1] * dim[2]] };
        // where the surface lies in each cell and how it faces: sums of points and normals
        let mut seen: Vec<[(V, V, f32); 6]> = Vec::new();
        for tri in &mesh.indices {
            let [a, b, c] = tri.map(|v| mesh.positions[v as usize]);
            let face = tri.iter().fold([0.0; 3], |s, v| add(s, mesh.normals[*v as usize]));
            if dot(face, face) < 1e-6 {
                continue;
            }
            let face = norm(face);
            let axis = (0..3).fold(0, |m, k| if face[k].abs() > face[m].abs() { k } else { m });
            // walk along the longest edge and up from it, so a long thin strip costs no more than its area
            let sq = |a: V, b: V| dot(sub(b, a), sub(b, a));
            let (a, b, c) = [(b, c, a), (c, a, b)].into_iter().fold((a, b, c), |m, t| if sq(t.0, t.1) > sq(m.0, m.1) { t } else { m });
            let (e, f) = (sub(b, a), sub(c, a));
            let long = dot(e, e).sqrt();
            let high = (dot(f, f) - (dot(e, f) / long.max(1e-9)).powi(2)).max(0.0).sqrt();
            let rows = (high / (cell * 0.6)).ceil().max(1.0) as usize;
            for j in 0..=rows {
                let up = j as f32 / rows as f32;
                let along = (long * (1.0 - up) / (cell * 0.6)).ceil().max(1.0) as usize;
                for i in 0..=along {
                    let p = add(a, add(scale(e, (1.0 - up) * i as f32 / along as f32), scale(f, up)));
                    let at = [0, 1, 2].map(|k| (((p[k] - grid.lo[k]) / cell) as usize).min(dim[k] - 1));
                    let s = &mut grid.slot[(at[2] * dim[1] + at[1]) * dim[0] + at[0]];
                    if *s == 0 {
                        seen.push([([0.0; 3], [0.0; 3], 0.0); 6]);
                        *s = seen.len() as u32;
                    }
                    let one = &mut seen[*s as usize - 1][side(face, axis)];
                    *one = (add(one.0, p), add(one.1, face), one.2 + 1.0);
                }
            }
        }
        // even directions over the ball
        let count = 26;
        let ways: Vec<V> = (0..count)
            .map(|i| {
                let y = 1.0 - 2.0 * (i as f32 + 0.5) / count as f32;
                let (s, c) = (i as f32 * 2.399_963_2).sin_cos();
                let r = (1.0 - y * y).sqrt();
                [r * c, y, r * s]
            })
            .collect();
        let value = seen
            .par_iter()
            .with_min_len(64)
            .map(|six| six.map(|(p, n, many)| if many > 0.0 { grid.shut(&ways, scale(p, 1.0 / many), norm(n)) } else { NONE }))
            .collect();
        Some(Hidden { grid, value })
    }

    /// 0 in the open, about 0.4 in a square corner, toward 1 in a slot.
    pub fn at(&self, p: V, n: V) -> f32 {
        let (mut sum, mut all) = (0.0, 0.0);
        self.grid.round(p, |s, w| {
            for axis in 0..3 {
                let v = self.value[s as usize][side(n, axis)];
                if v != NONE {
                    let w = w * n[axis] * n[axis];
                    sum += v * w;
                    all += w;
                }
            }
        });
        if all > 1e-6 { sum / all } else { 0.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two plates that only pass through each other: a floor and a wall, no shared points.
    fn floor_and_wall() -> MeshData {
        let mut m = MeshData {
            positions: vec![
                [-0.5, 0.0, -0.5], [0.5, 0.0, -0.5], [0.5, 0.0, 0.5], [-0.5, 0.0, 0.5],
                [-0.5, -0.1, 0.0], [0.5, -0.1, 0.0], [0.5, 0.5, 0.0], [-0.5, 0.5, 0.0],
            ],
            ..Default::default()
        };
        m.normals = [[[0.0, 1.0, 0.0]; 4], [[0.0, 0.0, 1.0]; 4]].concat();
        m.indices = vec![[0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7]];
        m
    }

    #[test]
    fn cells_keep_the_same_order_and_bits_at_faces_edges_and_corners() {
        let grid = Grid {
            lo: [-2.5, -2.5, -2.5], cell: 0.25, dim: [8, 5, 3],
            slot: (1..=120).map(|i| if i % 5 == 0 { 0 } else { i }).collect(),
        };
        for z in -2..=5 {
            for y in -2..=7 {
                for x in -2..=10 {
                    for offset in [[0.0; 3], [0.87, 0.23, 0.41], [0.1, 0., 0.9]] {
                        let p = [0, 1, 2].map(|a| grid.lo[a] +
                            ([x, y, z][a] as f32 + 0.5 + offset[a]) * grid.cell);
                        let ([x, y, z], t) = grid.place(p);
                        let mut expected = Vec::new();
                        for i in 0..8 {
                            let on = [i & 1, (i >> 1) & 1, i >> 2];
                            let w: f32 = (0..3).map(|k| if on[k] == 1 { t[k] } else { 1.0 - t[k] }).product();
                            let s = grid.slot(x + on[0], y + on[1], z + on[2]);
                            if s != 0 && w > 0.0 { expected.push((s - 1, w.to_bits())); }
                        }
                        let mut got = Vec::new();
                        grid.round(p, |s, w| got.push((s, w.to_bits())));
                        assert_eq!(got, expected, "{p:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn corners_between_unjoined_parts_are_hidden_and_open_faces_are_not() {
        let h = Hidden::for_mesh(&floor_and_wall()).unwrap();
        let up = [0.0, 1.0, 0.0];
        let (corner, open) = (h.at([0.0, 0.0, 0.01], up), h.at([0.0, 0.0, 0.35], up));
        assert!(corner > 0.25, "corner {corner}");
        assert!(open < 0.03, "open {open}");
        assert!(h.at([0.2, 0.3, 0.0], [0.0, 0.0, 1.0]) < 0.05);
    }

    #[test]
    fn an_open_flat_sheet_needs_no_occlusion_grid() {
        for axis in 0..3 {
            let mut mesh = floor_and_wall();
            mesh.indices.truncate(2);
            mesh.positions.truncate(4);
            mesh.normals.truncate(4);
            for v in mesh.positions.iter_mut().chain(&mut mesh.normals) {
                v.swap(1, axis);
            }
            assert!(Hidden::for_mesh(&mesh).is_none());
            mesh.normals[2][axis] = -1.0;
            assert!(Hidden::for_mesh(&mesh).is_none());
            // A flat mesh can carry custom normals. Keep its actual ray directions.
            mesh.normals[2][(axis + 1) % 3] = 0.5;
            assert!(Hidden::for_mesh(&mesh).is_some());
        }
        assert!(Hidden::for_mesh(&floor_and_wall()).is_some());
    }

    #[test]
    fn parallel_sheets_can_still_shade_each_other() {
        let mut m = floor_and_wall();
        for i in 0..4 {
            m.positions[i + 4] = m.positions[i];
            m.positions[i + 4][1] = 0.03;
            m.normals[i + 4] = [0., -1., 0.];
        }
        let h = Hidden::for_mesh(&m).unwrap();
        assert!(h.at([0.; 3], [0., 1., 0.]) > 0.25);
    }

    /// Strips 30 m long and 5 mm wide: sampled by their area, not by the square of their length.
    #[test]
    fn long_thin_strips_are_quick() {
        let mut m = MeshData::default();
        for k in 0..5000u32 {
            let (z, at) = (k as f32 * 0.005, k * 4);
            m.positions.extend([[-15.0, 0.0, z], [15.0, 0.0, z], [15.0, 0.0, z + 0.005], [-15.0, 0.0, z + 0.005]]);
            m.indices.extend([[at, at + 2, at + 1], [at, at + 3, at + 2]]);
        }
        m.normals = vec![[0.0, 1.0, 0.0]; m.positions.len()];
        let begun = std::time::Instant::now();
        let h = Hidden::for_mesh(&m);
        assert!(h.as_ref().map_or(0.0, |h| h.at([3.0, 0.0, 12.0], [0.0, 1.0, 0.0])) < 0.03);
        assert!(begun.elapsed().as_secs_f32() < 40.0, "{:?}", begun.elapsed());
    }
}
