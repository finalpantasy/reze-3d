//! Masks at work: `Field` answers how much paint a point of the mesh gets.

use crate::body::{place, turn, Body, Hit};
use crate::finish::{add, cross, dot, fbm3, norm, scale, sm, sub, V};
use rayon::prelude::*;
use reze_types::mask::{Mask, Path, Target};
use reze_types::{MeshData, RezeError, RezeResult};
use std::collections::HashMap;

const FAR: f32 = 1e9;
const JOINT: f32 = -2.0 * FAR;

fn along(a: V, b: V) -> f32 {
    let d = sub(b, a);
    dot(d, d).sqrt()
}

/// A stretch of a line on the surface.
struct Seg {
    a: V,
    b: V,
    n: V,
    /// Share of the whole line at both ends, and half its width there.
    s: [f32; 2],
    w: [f32; 2],
    /// The line ends here: at `a`, at `b`.
    end: [bool; 2],
}

/// Line stretches or spots, filed in a grid by where they are.
struct Grid {
    cell: f32,
    /// Only looked up by key or put in order after, so the hasher can not change a result.
    at: HashMap<[i32; 3], Vec<u32>, std::hash::BuildHasherDefault<crate::bake::FastBakeHasher>>,
}

impl Grid {
    fn new(cell: f32) -> Grid {
        Grid { cell: cell.max(1e-6), at: HashMap::default() }
    }
    fn key(&self, p: V) -> [i32; 3] {
        p.map(|x| (x / self.cell).floor() as i32)
    }
    fn put(&mut self, p: V, i: usize) {
        let list = self.at.entry(self.key(p)).or_default();
        if list.last() != Some(&(i as u32)) {
            list.push(i as u32);
        }
    }
    fn line(&mut self, a: V, b: V, i: usize) {
        let steps = (along(a, b) / (self.cell * 0.5)).ceil().clamp(1.0, 4000.0) as usize;
        for k in 0..=steps {
            self.put(add(a, scale(sub(b, a), k as f32 / steps as f32)), i);
        }
    }
    fn near(&self, p: V, mut f: impl FnMut(usize)) {
        self.any(p, |i| { f(i); false });
    }
    fn any(&self, p: V, mut test: impl FnMut(usize) -> bool) -> bool {
        let c = self.key(p);
        // key() saturates at the ends of i32. Clip the interval there
        // so the last cell is visited once and the opposite end never is.
        let neighbors = |i: i32| i.saturating_sub(1)..=i.saturating_add(1);
        for z in neighbors(c[2]) {
            for y in neighbors(c[1]) {
                for x in neighbors(c[0]) {
                    for &i in self.at.get(&[x, y, z]).into_iter().flatten() {
                        if test(i as usize) { return true; }
                    }
                }
            }
        }
        false
    }
}

/// Immutable line grids have many more queries than insertions. For small ones,
/// put each segment in all the cells that can see it, just once per cell.
/// Large grids keep the compact index and do the original neighborhood search.
pub(crate) struct SegmentGrid {
    grid: Grid,
    expanded: bool,
    lo: [i32; 3],
    hi: [i32; 3],
}

impl SegmentGrid {
    pub(crate) fn new(reach: f32, lines: impl Iterator<Item = (V, V)>) -> Self {
        let mut grid = Grid::new(reach);
        for (i, (a, b)) in lines.enumerate() {
            grid.line(a, b, i);
        }
        Self::from_grid(grid)
    }

    // Once spot placement or stroke construction is complete the set never changes.
    fn from_grid(mut grid: Grid) -> Self {
        // Bound even the disjoint case to fewer than half a million indices.
        let expanded = grid.at.values().map(Vec::len).sum::<usize>() <= 16_384;
        if expanded {
            for ([x, y, z], ids) in std::mem::take(&mut grid.at) {
                for dz in -1..=1 {
                    for dy in -1..=1 {
                        for dx in -1..=1 {
                            let key = [x.saturating_add(dx), y.saturating_add(dy), z.saturating_add(dz)];
                            grid.at.entry(key).or_default().extend_from_slice(&ids);
                        }
                    }
                }
            }
            for list in grid.at.values_mut() {
                list.sort_unstable();
                list.dedup();
            }
        }
        let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
        if expanded {
            for key in grid.at.keys() {
                for i in 0..3 {
                    lo[i] = lo[i].min(key[i]);
                    hi[i] = hi[i].max(key[i]);
                }
            }
        }
        Self { grid, expanded, lo, hi }
    }

    pub(crate) fn near(&self, p: V, mut visit: impl FnMut(usize)) {
        if !self.expanded {
            return self.grid.near(p, visit);
        }
        let key = self.grid.key(p);
        // A short scratch covers very little of the sheet. Skip the hash
        // lookup when this cell lies outside every expanded bucket.
        if (0..3).any(|i| key[i] < self.lo[i] || key[i] > self.hi[i]) {
            return;
        }
        if let Some(ids) = self.grid.at.get(&key) {
            for &i in ids {
                visit(i as usize);
            }
        }
    }
}

#[cfg(test)]
mod segment_tests {
    use super::*;

    #[test]
    fn early_rejection_stops_at_the_first_blocking_center() {
        let mut grid = Grid::new(0.25);
        for i in 0..30 { grid.put([0.; 3], i); }
        let mut seen = Vec::new();
        assert!(grid.any([0.; 3], |i| { seen.push(i); i == 2 }));
        assert_eq!(seen, [0, 1, 2]);
        assert!(!grid.any([0.5, 0., 0.], |_| panic!("distant cell")));
    }

    #[test]
    fn compact_queries_never_wrap_to_the_other_side_of_the_grid() {
        // A fine pattern on a mesh offset by a few kilometres can saturate
        // a cell coordinate even though all positions and widths are finite.
        for axis in 0..3 {
            let mut grid = Grid::new(1e-6);
            let mut ends = [[0.; 3]; 2];
            ends[0][axis] = -3000.;
            ends[1][axis] = 3000.;
            for (i, &p) in ends.iter().enumerate() { grid.put(p, i); }
            for (i, p) in ends.into_iter().enumerate() {
                let mut found = Vec::new();
                grid.near(p, |j| found.push(j));
                assert_eq!(found, [i]);
            }
        }
    }

    #[test]
    fn packed_spots_visit_each_center_once_at_the_same_boundaries() {
        let spot = |x, y, z| Spot { at: [x, y, z], n: [0., 0., 1.], r: 0.2 };
        let list = [spot(0., 0., 0.), spot(-0.25, 0.1, 0.), spot(0.4, 0.3, -0.1), spot(0.1, 0., 0.)];
        let index = SpotIndex::new(&list, 0.25);
        assert!(matches!(index, SpotIndex::Packed { .. }));
        let mut grid = Grid::new(0.25);
        for (i, s) in list.iter().enumerate() { grid.put(s.at, i); }
        for x in -6..=8 {
            for y in -4..=8 {
                for z in -6..=4 {
                    let p = [x, y, z].map(|v| v as f32 / 8.0);
                    let mut expected = Vec::new();
                    grid.near(p, |i| expected.push(i));
                    expected.sort_unstable();
                    let mut hits = Vec::new();
                    index.near(p, |i| hits.push(i));
                    assert_eq!(hits, expected, "{p:?}");
                }
            }
        }
        for x in [1e3, 1e20] {
            let distant = [spot(-x, 1., 0.), spot(x, 0., 0.)];
            let index = SpotIndex::new(&distant, 0.25);
            assert!(matches!(index, SpotIndex::Sparse(_)));
            let mut found = Vec::new();
            index.near(distant[1].at, |i| found.push(i));
            assert_eq!(found, [1]);
        }
    }

    #[test]
    fn an_overfull_spot_cell_keeps_full_width_ids() {
        let list: Vec<_> = (0..=u16::MAX as usize + 1)
            .map(|_| Spot { at: [0.; 3], n: [0., 0., 1.], r: 0.1 })
            .collect();
        let index = SpotIndex::new(&list, 0.25);
        assert!(matches!(index, SpotIndex::Sparse(_)));
        let mut next = 0;
        index.near([0.25, -0.25, 0.], |i| {
            assert_eq!(i, next);
            next += 1;
        });
        assert_eq!(next, list.len());
        index.near([0.5, 0., 0.], |_| panic!("outside the neighborhood"));
    }

    #[test]
    fn a_stroke_crossing_cells_is_visited_once_per_sample() {
        let seg = Seg {
            a: [-0.35, 0.0, 0.0], b: [0.35, 0.0, 0.0],
            n: [0.0, 0.0, 1.0], s: [0.0, 1.0], w: [0.01; 2], end: [true; 2],
        };
        let path = Lines::new(vec![seg], 0.1);
        let mut visits = 0;
        path.each([0.0; 3], [0.0, 0.0, 1.0], 0.01, |_, _, _, _, _| visits += 1);
        assert_eq!(visits, 1);
    }

    #[test]
    fn spot_cutoff_preserves_surface_distances_through_the_boundary() {
        let n = [0.0, 0.0, 1.0];
        for reach in [1e-25f32, 1e-18, 1e-7, 0.01, 1.0, 1e18, 1e26] {
            for delta in -20..=20 {
                let chord = f32::from_bits((reach.to_bits() as i32 + delta) as u32);
                let squared = chord * chord;
                for angle in [0.0f32, 0.039, 0.041, 0.9, 1.56] {
                    let d = over(squared.sqrt(), n, [0., angle.sin(), angle.cos()]);
                    assert!(d >= reach || squared <= reach_squared(reach));
                }
            }
        }
    }

    #[test]
    fn distance_queries_discard_unreachable_segments_but_keep_end_cuts() {
        let path = Lines::new(vec![Seg {
            a: [-0.35, 0.0, 0.0], b: [0.35, 0.0, 0.0],
            n: [0.0, 0.0, 1.0], s: [0.0, 1.0], w: [0.01; 2], end: [true; 2],
        }], 0.1);
        let count = |p| {
            let mut visits = 0;
            path.each(p, [0.0, 0.0, 1.0], 0.01, |_, _, _, _, _| visits += 1);
            visits
        };
        assert_eq!(count([0.0, 0.01, 0.0]), 1);
        assert_eq!(count([0.0, 0.07, 0.0]), 0);
        // End cuts can still change a round join on a neighboring segment.
        assert_eq!(count([0.36, 0.07, 0.0]), 1);
    }

    #[test]
    fn a_large_index_keeps_the_compact_neighborhood_search() {
        let index = SegmentGrid::new(0.01, (0..16_385).map(|i| {
            let p = [i as f32, 0.0, 0.0];
            (p, p)
        }));
        assert!(!index.expanded);
        for i in [0, 40, 16_384] {
            let mut found = Vec::new();
            index.near([i as f32, 0.0, 0.0], |id| found.push(id));
            assert_eq!(found, [i]);
        }
    }

    #[test]
    fn expanded_lines_find_the_same_segments_once_across_cell_boundaries() {
        let segments = [
            ([-1.0, 0.1, 0.0], [0.6, 0.1, 0.0]),
            ([0.0, -0.5, 0.0], [0.6, 0.6, 0.5]),
            ([0.0; 3], [0.0; 3]),
        ];
        let mut reference = Grid::new(0.25);
        for (i, &(a, b)) in segments.iter().enumerate() {
            reference.line(a, b, i);
        }
        let index = SegmentGrid::new(0.25, segments.into_iter());
        assert!(index.expanded);
        for x in -12..=12 {
            for y in -9..=9 {
                for z in -5..=8 {
                    let p = [x, y, z].map(|a| a as f32 / 8.0);
                    let mut expected = Vec::new();
                    reference.near(p, |i| expected.push(i));
                    expected.sort_unstable();
                    expected.dedup();
                    let mut found = Vec::new();
                    index.near(p, |i| found.push(i));
                    assert_eq!(found, expected, "{p:?}");
                }
            }
        }
    }
}


/// Distance over the surface from a straight one, on a surface that turned from `n` to `m`.
fn over(d: f32, n: V, m: V) -> f32 {
    let half = dot(n, m).clamp(-1.0, 1.0).acos() / 2.0;
    if half < 0.02 { d } else { d * half / half.sin() }
}

// A surface arc cannot be shorter than its chord. Pad the cutoff for
// rounding at the boundary and for squared radii close to underflow.
fn reach_squared(reach: f32) -> f32 {
    (reach * reach * (1.0 + 16.0 * f32::EPSILON)).max(f32::MIN_POSITIVE)
}

struct Lines {
    seg: Vec<Seg>,
    grid: SegmentGrid,
}

impl Lines {
    fn new(seg: Vec<Seg>, reach: f32) -> Lines {
        let grid = SegmentGrid::new(reach, seg.iter().map(|s| (s.a, s.b)));
        Lines { seg, grid }
    }

    /// Distance to every stretch in reach that faces the same way: (stretch, distance, share, half width, how far past an end; -FAR beside the stretch, JOINT round its corner).
    fn each(&self, p: V, n: V, reach: f32, mut f: impl FnMut(&Seg, f32, f32, f32, f32)) {
        let reach2 = reach_squared(reach);
        self.grid.near(p, |i| {
            let g = &self.seg[i];
            // the far side of a thin sheet is close by, but not on this side
            if dot(n, g.n) < -0.3 {
                return;
            }
            let d = sub(g.b, g.a);
            let l = dot(d, d).max(1e-20);
            let free = dot(sub(p, g.a), d) / l;
            let t = free.clamp(0.0, 1.0);
            let past = if free < 0.0 && g.end[0] {
                -free * l.sqrt()
            } else if free > 1.0 && g.end[1] {
                (free - 1.0) * l.sqrt()
            } else if free == t {
                -FAR
            } else {
                JOINT
            };
            let offset = sub(p, add(g.a, scale(d, t)));
            let squared = dot(offset, offset);
            // A cut past an open end affects joins even beyond this stroke's width.
            if past < 0.0 && squared > reach2 {
                return;
            }
            let far = over(squared.sqrt(), n, g.n);
            let mix = |v: [f32; 2]| v[0] + (v[1] - v[0]) * t;
            f(g, far, mix(g.s), mix(g.w), past);
        });
    }
}

struct Spot {
    at: V,
    n: V,
    r: f32,
}

/// A spot has exactly one center. Scatter its ID to the neighboring cells
/// in two passes, without a separate allocation and hash lookup per bucket.
enum SpotIndex {
    Sparse(SegmentGrid),
    Packed { cell: f32, lo: [i32; 3], dim: [usize; 3], starts: Vec<u32>, ids: Vec<u16> },
}

impl SpotIndex {
    fn new(list: &[Spot], cell: f32) -> Self {
        let mut grid = Grid::new(cell);
        if let Some(index) = Self::pack(list, &grid) {
            return index;
        }
        for (id, s) in list.iter().enumerate() { grid.put(s.at, id); }
        Self::Sparse(if grid.at.len() <= 2048 {
            SegmentGrid::from_grid(grid)
        } else {
            SegmentGrid { grid, expanded: false, lo: [0; 3], hi: [0; 3] }
        })
    }

    fn pack(list: &[Spot], grid: &Grid) -> Option<Self> {
        if list.is_empty() || list.len() > u16::MAX as usize { return None; }
        let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
        for s in list {
            let p = grid.key(s.at);
            for i in 0..3 {
                lo[i] = lo[i].min(p[i].checked_sub(1)?);
                hi[i] = hi[i].max(p[i].checked_add(1)?);
            }
        }
        let dim = [0, 1, 2].map(|i| (hi[i] as i64 - lo[i] as i64 + 1) as usize);
        let n = dim.into_iter().try_fold(1usize, usize::checked_mul)?;
        // Keep at most 4 MiB of offsets and avoid filling empty space
        // between distant parts of a model.
        if n == 0 || n > 1_048_576 || n > list.len() * 96 { return None; }
        let [w, h, _] = dim;
        let neighbors = |s: &Spot| {
            let p = grid.key(s.at);
            let [x, y, z] = [0, 1, 2].map(|i| (p[i] - lo[i] - 1) as usize);
            let first = (z * h + y) * w + x;
            (0..3).flat_map(move |dz| (0..3).flat_map(move |dy| {
                let row = first + (dz * h + dy) * w;
                row..row + 3
            }))
        };
        let mut starts = vec![0u32; n + 1];
        for s in list {
            for i in neighbors(s) { starts[i] += 1; }
        }
        for i in 1..=n { starts[i] += starts[i - 1]; }
        // Fill backward to leave start offsets and ascending IDs. The
        // last offset stays at the total number of references.
        let mut ids = vec![0; starts[n] as usize];
        for (id, s) in list.iter().enumerate().rev() {
            for i in neighbors(s) {
                starts[i] -= 1;
                ids[starts[i] as usize] = id as u16;
            }
        }
        Some(Self::Packed { cell: grid.cell, lo, dim, starts, ids })
    }

    fn near(&self, p: V, mut visit: impl FnMut(usize)) {
        match self {
            Self::Sparse(grid) => grid.near(p, visit),
            Self::Packed { cell, lo, dim, starts, ids } => {
                let local = |i: usize| ((p[i] / cell).floor() as i32).wrapping_sub(lo[i]) as usize;
                let (x, y, z) = (local(0), local(1), local(2));
                let [w, h, d] = *dim;
                if x >= w || y >= h || z >= d { return; }
                let i = (z * h + y) * w + x;
                for &id in &ids[starts[i] as usize..starts[i + 1] as usize] {
                    visit(id as usize);
                }
            }
        }
    }
}

struct Glyph {
    lo: [f32; 2],
    hi: [f32; 2],
    lines: Vec<Vec<[f32; 2]>>,
    /// Stencil bridges: middle, bottom, top.
    bars: Vec<[f32; 3]>,
}

enum Node {
    Picture(Gray, f32, [f32; 2], [f32; 2]),
    All,
    Ramp(V, f32, f32),
    Facing(V, f32),
    InBox(V, V),
    InBall(V, f32),
    Point(Vec<V>, f32),
    Part(Body, f32),
    Lines(Lines, f32),
    Curved(Body, Vec<f32>, f32),
    Noise(f32, f32, f32, u64),
    Stripe { lines: Lines, soft: f32, rough: f32, width: f32 },
    Streaks(Lines, f32, u64),
    Spots(Vec<Spot>, SpotIndex, u64),
    /// Size, the noise level for each share in even steps, where, seed.
    Chips(f32, Vec<f32>, Box<Node>, u64),
    Letters { glyphs: Vec<Glyph>, at: V, dir: V, right: V, up: V, deep: f32, bar: f32 },
    Any(Vec<Node>),
    Both(Vec<Node>),
    Not(Box<Node>),
    Times(f32, Box<Node>),
}

/// A mask made ready for one mesh.
pub struct Field {
    frame: Option<[f32; 12]>,
    node: Node,
    /// Metres between two texels, which is how soft a crisp edge is.
    px: f32,
}

/// Noise repeats its grid; turned away from the axes no flat side lies along it.
fn aslant(p: V) -> V {
    [0.80 * p[0] + 0.36 * p[1] + 0.48 * p[2], -0.60 * p[0] + 0.48 * p[1] + 0.64 * p[2], -0.80 * p[1] + 0.60 * p[2]]
}

fn cap(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

/// Points along a smooth curve through `p`, about `step` apart.
fn curve(p: &[V], step: f32) -> Vec<V> {
    let mut out = Vec::new();
    for i in 0..p.len() - 1 {
        let (a, b) = (p[i], p[i + 1]);
        let l = along(a, b);
        // slopes at both ends, by the lengths of the neighbouring stretches
        let slope = |q: V, m: V, r: V| {
            let (x, y) = (along(q, m).max(1e-9), along(m, r).max(1e-9));
            scale(add(scale(sub(m, q), y / x), scale(sub(r, m), x / y)), 1.0 / (x + y))
        };
        let da = if i > 0 { slope(p[i - 1], a, b) } else { scale(sub(b, a), 1.0 / l.max(1e-9)) };
        let db = if i + 2 < p.len() { slope(a, b, p[i + 2]) } else { scale(sub(b, a), 1.0 / l.max(1e-9)) };
        let n = (l / step).ceil().clamp(1.0, 20_000.0) as usize;
        for k in 0..n {
            let t = k as f32 / n as f32;
            let (t2, t3) = (t * t, t * t * t);
            let h = [2.0 * t3 - 3.0 * t2 + 1.0, t3 - 2.0 * t2 + t, 3.0 * t2 - 2.0 * t3, t3 - t2];
            out.push(add(add(scale(a, h[0]), scale(da, h[1] * l)), add(scale(b, h[2]), scale(db, h[3] * l))));
        }
    }
    out.push(p[p.len() - 1]);
    out
}

/// Lays a drawn line on the surface: halves each stretch and drops the middle on the surface
/// until the pieces are short.
fn drape(body: &Body, from: (V, V), to: (V, V), step: f32, deep: u32, out: &mut Vec<(V, V)>) {
    let l = along(from.0, to.0);
    if l > step && deep < 16 {
        let mid = scale(add(from.0, to.0), 0.5);
        let like = add(from.1, to.1);
        let like = (dot(like, like) > 0.05).then(|| norm(like));
        if let Some(h) = body.nearest(mid, FAR, like).or_else(|| body.nearest(mid, FAR, None)) {
            // no nearer to either end: the way is blocked
            if along(h.at, from.0) < l * 0.98 && along(h.at, to.0) < l * 0.98 {
                drape(body, from, (h.at, h.n), step, deep + 1, out);
                drape(body, (h.at, h.n), to, step, deep + 1, out);
                return;
            }
        }
    }
    out.push(to);
}

/// A straight stroke may start and end beyond a board. Look at its middle,
/// where the two sides can be distinguished from the narrow end faces.
fn board_stroke(body: &Body, points: &[V], width: f32) -> Option<Vec<[(V, V); 2]>> {
    let &[a, b] = points else { return None };
    let mid = scale(add(a, b), 0.5);
    let hit = body.nearest(mid, FAR, None)?;
    let eps = 1e-6;
    if dot(sub(b, a), hit.n).abs() > eps {
        return None;
    }
    let project = |face: &Hit| {
        let end = |p| {
            let q = body.nearest(add(p, sub(face.at, mid)), FAR, Some(face.n))?;
            // At a sharp edge the nearest triangle may belong to the end cap.
            (dot(sub(q.at, face.at), face.n).abs() <= eps).then_some((q.at, face.n))
        };
        Some([end(a)?, end(b)?])
    };
    if hit.far <= eps {
        return Some(vec![project(&hit)?]);
    }
    // A post is not a board: a stroke through its middle is meant for one wall.
    if hit.far * 2.0 > width {
        return None;
    }
    // Only pair opposite, equidistant, outward-facing walls around the
    // stroke. A line drawn near one face, or in a gap, stays one-sided.
    let back = body.nearest(mid, hit.far + eps, Some(scale(hit.n, -1.0)))?;
    if dot(hit.n, back.n) > -0.99999 || dot(sub(hit.at, mid), hit.n) < hit.far - eps
        || along(scale(add(hit.at, back.at), 0.5), mid) > eps {
        return None;
    }
    Some(vec![project(&hit)?, project(&back)?])
}

fn stripe(body: &Body, width: f32, path: &Path, soft: f32, taper: f32) -> Lines {
    let half = width / 2.0;
    let mut seg = Vec::new();
    match path {
        Path::Points(p) if p.len() == 1 => {}
        Path::Points(p) => {
            let step = (width * 0.5).clamp(0.0005, 0.02);
            let mut stroke = |drawn: &[(V, V)]| {
                let mut on: Vec<(V, V)> = Vec::new();
                for &q in drawn {
                    match on.last() {
                        None => on.push(q),
                        Some(&last) if along(last.0, q.0) > 1e-6 => drape(body, last, q, step, 0, &mut on),
                        _ => {}
                    }
                }
                let mut s = vec![0.0f32];
                for w in on.windows(2) {
                    s.push(s[s.len() - 1] + along(w[0].0, w[1].0));
                }
                let all = s[s.len() - 1].max(1e-9);
                let wide = |s: f32| {
                    if taper <= 0.0 {
                        half
                    } else {
                        half * (s.min(1.0 - s) / (taper * 0.5)).clamp(0.0, 1.0).sqrt()
                    }
                };
                let last = on.len().saturating_sub(2);
                for (i, w) in on.windows(2).enumerate() {
                    let e = [s[i] / all, s[i + 1] / all];
                    seg.push(Seg { a: w[0].0, b: w[1].0, n: norm(add(w[0].1, w[1].1)), s: e, w: e.map(wide), end: [i == 0, i == last] });
                }
            };
            if let Some(sides) = board_stroke(body, p, width) {
                for side in sides {
                    stroke(&side);
                }
            } else {
                let drawn = if p.len() > 2 { curve(p, 0.02f32.max(width * 0.5)) } else { p.clone() };
                let points: Vec<_> = drawn.into_iter().filter_map(|q| body.nearest(q, FAR, None).map(|h| (h.at, h.n))).collect();
                stroke(&points);
            }
        }
        Path::Level { dir, at } => {
            for t in 0..body.t.len() {
                let v = body.corners(t);
                let d = v.map(|p| {
                    let d = dot(p, *dir) - at;
                    if d == 0.0 { 1e-7 } else { d }
                });
                let mut cut = Vec::with_capacity(2);
                for k in 0..3 {
                    let j = (k + 1) % 3;
                    if (d[k] > 0.0) != (d[j] > 0.0) {
                        cut.push(add(v[k], scale(sub(v[j], v[k]), d[k] / (d[k] - d[j]))));
                    }
                }
                if let [a, b] = cut[..] {
                    let n = norm(cross(sub(v[1], v[0]), sub(v[2], v[0])));
                    seg.push(Seg { a, b, n, s: [0.5; 2], w: [half; 2], end: [false; 2] });
                }
            }
        }
    }
    Lines::new(seg, half * 1.6 + soft)
}

/// Runs that start at each point and follow the fall of the surface.
fn streaks(body: &Body, from: &[V], length: f32, width: f32, seed: u64) -> Lines {
    let runs: Vec<(usize, u32)> = (0..from.len()).flat_map(|i| (0..5).map(move |k| (i, k))).collect();
    let seg: Vec<Seg> = runs
        .into_par_iter()
        .flat_map_iter(|(i, k)| {
            let rnd = |j: u64| {
                let h = crate::noise::splitmix64(seed ^ (i as u64) << 20 ^ (k as u64) << 8 ^ j);
                (h >> 40) as f32 / 16_777_216.0
            };
            let mut out = Vec::new();
            let Some(start) = body.nearest(from[i], FAR, None) else { return out };
            // a broad faint film first, then thin runs beside each other
            let film = k == 0;
            let side = norm(cross(start.n, [0.0, 1.0, 0.0]));
            let off = if film { 0.0 } else { (k as f32 - 2.5 + (rnd(1) - 0.5) * 0.9) * width * 0.24 };
            let long = length * if film { 0.55 + 0.3 * rnd(2) } else { 0.3 + 0.7 * rnd(2).powf(0.7) };
            let half = width * if film { 0.42 } else { 0.05 + 0.10 * rnd(3) };
            let Some(mut at) = body.nearest(add(start.at, scale(side, off)), FAR, Some(start.n)) else { return out };
            let ds = (length / 60.0).clamp(0.001, 0.03);
            let mut gone = 0.0;
            while gone < long {
                let fall = add([0.0, -1.0, 0.0], scale(at.n, at.n[1]));
                let steep = dot(fall, fall).sqrt();
                if steep < 0.12 || gone > long {
                    break;
                }
                let way = scale(fall, 1.0 / steep);
                let sway = (fbm3([gone, i as f32, k as f32 * 7.0], length * 0.16, 2, seed + 5) - 0.5) * 0.35;
                let way = norm(add(way, scale(cross(at.n, way), sway)));
                let Some(next) = body.nearest(add(at.at, scale(way, ds)), FAR, None) else { break };
                let hidden = |h: &Hit| body.holds(add(h.at, scale(h.n, 5e-4)));
                if along(next.at, at.at) < ds * 0.3 || next.at[1] > at.at[1] || dot(next.n, at.n) < 0.5 || hidden(&next) {
                    // over the edge of a cover: on to what lies below, if that is close and looks the same way
                    let below = (1..=8).filter_map(|j| {
                        let h = body.nearest(add(at.at, [0.0, -ds * j as f32, 0.0]), ds * 4.0, Some(start.n))?;
                        (h.at[1] < at.at[1] - ds * 0.4 && dot(h.n, start.n) > 0.5 && !hidden(&h)).then_some(h)
                    });
                    let Some(h) = { below }.next() else { break };
                    gone += along(h.at, at.at);
                    at = h;
                    continue;
                }
                let s = [gone / long, ((gone + ds) / long).min(1.0)];
                let w = s.map(|s| half * if film { 1.0 - 0.45 * s } else { 1.0 - 0.6 * s });
                out.push(Seg { a: at.at, b: next.at, n: at.n, s, w, end: [false; 2] });
                gone += ds;
                at = next;
            }
            // the run may meet an edge before its full length: let it fade there, not stop
            if let Some(last) = out.last().map(|s| s.s[1]).filter(|l| *l < 0.97) {
                let keep = 0.75;
                for g in &mut out {
                    g.s = g.s.map(|s| s / last * keep);
                }
            }
            // the film marks itself by a share above 2
            if film {
                for g in &mut out {
                    g.s = g.s.map(|s| s + 2.0);
                }
            }
            out
        })
        .collect();
    let reach = seg.iter().map(|s| s.w[0]).fold(1e-4, f32::max);
    Lines::new(seg, reach * 1.6)
}

fn spots(body: &Body, size: f32, gap: f32, of: &Node, least: f32, px: f32, seed: u64) -> RezeResult<(Vec<Spot>, SpotIndex)> {
    let area: f64 = body.areas().iter().map(|a| *a as f64).sum();
    let want = area / (gap as f64 * gap as f64);
    if want > 400_000.0 {
        return Err(RezeError::invalid(format!(
            "spots: a gap of {} mm puts about {:.0} spots on this surface; use a larger gap, or noise() for speckle",
            gap * 1000.0,
            want
        )));
    }
    let mut taken = Grid::new(gap);
    let mut kept: Vec<(V, V)> = Vec::new();
    let tries = body.strew((want * 6.0).ceil() as usize + 8, seed);
    // in a mixed order, so the choice does not run along the triangles
    let mut order: Vec<usize> = (0..tries.len()).collect();
    order.sort_by_key(|&i| crate::noise::splitmix64(seed ^ 0xABCD ^ (i as u64) << 1));
    for i in order {
        let (p, n) = tries[i];
        // A single earlier center can exclude this candidate.
        let blocked = taken.any(p, |j| {
            let (q, m) = kept[j];
            !(along(q, p) >= gap || dot(m, n) < -0.3)
        });
        if !blocked {
            taken.put(p, kept.len());
            kept.push((p, n));
        }
    }
    drop(tries);
    drop(taken);
    let mut out = Vec::new();
    for (i, (p, n)) in kept.into_iter().enumerate() {
        let w = of.at(p, n, px);
        let rnd = |j: u64| (crate::noise::splitmix64(seed ^ 0x51 ^ (i as u64) << 8 ^ j) >> 40) as f32 / 16_777_216.0;
        if rnd(1) >= w {
            continue;
        }
        let r = 0.5 * (least + (size - least) * w) * (0.7 + 0.6 * rnd(2));
        out.push(Spot { at: p, n, r });
    }
    let grid = SpotIndex::new(&out, size * 0.5 * 1.9);
    Ok((out, grid))
}

fn letters(text: &str, height: f32, stencil: bool) -> RezeResult<Vec<Glyph>> {
    let line = reze_text::line(text, height, 10).map_err(RezeError::texture)?;
    Ok(line
        .glyphs
        .into_iter()
        .map(|g| {
            let mut b = [[f32::MAX; 2], [f32::MIN; 2]];
            for p in g.contours.iter().flatten() {
                for k in 0..2 {
                    b[0][k] = b[0][k].min(p[k]);
                    b[1][k] = b[1][k].max(p[k]);
                }
            }
            let mut bars = Vec::new();
            if stencil {
                let deep = reze_text::depths(&g.contours);
                for (c, _) in g.contours.iter().zip(&deep).filter(|(_, d)| **d % 2 == 1) {
                    let range = |k: usize| c.iter().fold((f32::MAX, f32::MIN), |r, p| (r.0.min(p[k]), r.1.max(p[k])));
                    let (x, y) = (range(0), range(1));
                    bars.push([(x.0 + x.1) / 2.0, y.0 - height * 0.27, y.1 + height * 0.27]);
                }
            }
            Glyph { lo: b[0], hi: b[1], lines: g.contours, bars }
        })
        .collect())
}

/// How many steps of share `chips` knows the noise level for.
const STEPS: usize = 64;

/// Places `chips` measures its noise at. Its edges are hard, so an error in the level shows as
/// more or less bare metal; 4096 places leave a tenth off by up to a tenth of itself.
const CHIP_PLACES: usize = 65_536;

/// Heights of the noise at `count` places, lowest first.
fn heights(size: f32, seed: u64, count: usize) -> Vec<f32> {
    let mut v: Vec<f32> = (0..count as u64)
        .into_par_iter()
        .map(|i| {
            let r = |k: u64| (crate::noise::splitmix64(i * 3 + k) >> 40) as f32 / 16_777_216.0 * size * 400.0;
            fbm3([r(0), r(1), r(2)], size, 4, seed)
        })
        .collect();
    v.sort_by(f32::total_cmp);
    v
}

fn ready(mask: &Mask, body: &Body, px: f32) -> RezeResult<Node> {
    let bad = |what: &str| Err(RezeError::invalid(format!("mask: {what}")));
    let all = |v: &[Mask]| v.iter().map(|m| ready(m, body, px)).collect::<RezeResult<Vec<Node>>>();
    Ok(match mask {
        Mask::All => Node::All,
        Mask::Ramp { dir, from, to } => Node::Ramp(norm(*dir), cap(*from), cap(*to)),
        Mask::Facing { dir, angle } => {
            let angle = if angle.is_finite() { angle.max(0.0) } else { 0.0 };
            Node::Facing(norm(*dir), angle)
        }
        Mask::InBox { min, max } => Node::InBox(*min, *max),
        Mask::InBall { at, r } => Node::InBall(*at, if r.is_finite() { *r } else { 0.0 }),
        Mask::Near { reach, .. } if !(*reach > 0.0) || !reach.is_finite() => return bad("near needs a reach above zero"),
        Mask::Near { to, reach } => match to {
            Target::Points(p) => Node::Point(p.clone(), *reach),
            Target::Part(t) => Node::Part(Body::part(t), *reach),
            Target::Edges | Target::Hollows => {
                let (out, inner) = body.sharp();
                let list = if *to == Target::Edges { out } else { inner };
                let seg = list.into_iter().map(|[a, b, n]| Seg { a, b, n, s: [0.5; 2], w: [0.0; 2], end: [false; 2] }).collect();
                Node::Lines(Lines::new(seg, *reach), *reach)
            }
        },
        Mask::Curved { radius } if *radius == 0.0 || !radius.is_finite() => return bad("curved needs a radius"),
        Mask::Curved { radius } => {
            let bend = body.bend();
            Node::Curved(Body::build_like(body), bend, *radius)
        }
        Mask::Noise { size, .. } if !(*size > 0.0) || !size.is_finite() => return bad("noise needs a size above zero"),
        Mask::Noise { size, share, soft, seed } => {
            let share = if share.is_finite() { share.clamp(0.0, 1.0) } else { 0.0 };
            let soft = if soft.is_finite() { soft.max(0.0) } else { 0.0 };
            // the level that this share of the noise lies above
            let v = heights(*size, *seed as u64, 4096);
            let level = v[((1.0 - share) * 4095.0) as usize];
            let level = if share <= 0.0 { 2.0 } else if share >= 1.0 { -1.0 } else { level };
            Node::Noise(*size, level, soft, *seed as u64)
        }
        Mask::Stripe { width, .. } if !(*width > 0.0) || !width.is_finite() => return bad("a stripe needs a width above zero"),
        Mask::Stripe { width, path, soft, taper, rough } => {
            let soft = if soft.is_finite() { soft.max(0.0) } else { 0.0 };
            let taper = if taper.is_finite() { taper.clamp(0.0, 1.0) } else { 0.0 };
            let rough = if rough.is_finite() { rough.clamp(0.0, 1.0) } else { 0.0 };
            Node::Stripe { lines: stripe(body, *width, path, soft, taper), soft, rough, width: *width }
        }
        Mask::Streaks { length, width, .. } if !(*length > 0.0 && *width > 0.0) || !length.is_finite() || !width.is_finite() => {
            return bad("streaks need a length and a width above zero")
        }
        Mask::Streaks { from, length, width, seed } => {
            Node::Streaks(streaks(body, from, *length, *width, *seed as u64), *width, *seed as u64)
        }
        Mask::Spots { size, gap, .. } if !(*size > 0.0 && *gap > 0.0) || !size.is_finite() || !gap.is_finite() => {
            return bad("spots need a size and a gap above zero")
        }
        Mask::Spots { size, gap, of, least, seed } => {
            let least = if least.is_finite() { least.clamp(0.0, *size) } else { *size };
            let of = ready(of, body, px)?;
            let (s, g) = spots(body, *size, *gap, &of, least, px, *seed as u64)?;
            Node::Spots(s, g, *seed as u64)
        }
        Mask::Chips { size, .. } if !(*size > 0.0) || !size.is_finite() => return bad("chips need a size above zero"),
        Mask::Chips { size, of, seed } => {
            let v = heights(*size, *seed as u64, CHIP_PLACES);
            let levels = (0..=STEPS).map(|i| v[(STEPS - i) * (CHIP_PLACES - 1) / STEPS]).collect();
            Node::Chips(*size, levels, ready(of, body, px)?.into(), *seed as u64)
        }
        Mask::Letters { text, height, at, dir, up, stencil } => {
            if !(*height > 0.0) || !height.is_finite() {
                return bad("letters need a height above zero");
            }
            let dir = norm(*dir);
            let right = norm(cross(*up, dir));
            let glyphs = letters(text, *height, *stencil)?;
            let wide = glyphs.iter().map(|g| g.hi[0]).fold(0.0, f32::max) * 2.0;
            Node::Letters { glyphs, at: *at, dir, right, up: cross(dir, right), deep: wide.max(*height) * 0.6, bar: *height * 0.045 }
        }
        Mask::Picture { size, .. } if !(*size > 0.0) || !size.is_finite() => return bad("a picture needs a size above zero"),
        Mask::Picture { scan, map, size, turn, seed } => {
            let h = crate::noise::splitmix64(*seed as u64);
            let shift = [h & 0xffff, (h >> 16) & 0xffff].map(|x| if *seed == 0 { 0.0 } else { x as f32 / 65536.0 });
            let (s, c) = turn.to_radians().sin_cos();
            Node::Picture(Gray::load(scan, map)?, *size, [c, s], shift)
        }
        Mask::Any(v) => Node::Any(all(v)?),
        Mask::Both(v) => Node::Both(all(v)?),
        Mask::Not(m) => Node::Not(ready(m, body, px)?.into()),
        Mask::Times(f, m) => Node::Times(if f.is_finite() { *f } else { 0.0 }, ready(m, body, px)?.into()),
    })
}

/// The gray of a picture, 0 to 1, read between its pixels and wrapping at its sides.
pub(crate) struct Gray {
    pub w: usize,
    pub h: usize,
    pub v: Vec<f32>,
}

impl Gray {
    /// The map `map` of the scan `scan`.
    pub fn load(scan: &str, map: &str) -> RezeResult<Gray> {
        let path = crate::scan::map_path(scan, map)?;
        let p = crate::picture::Picture::load(&path.to_string_lossy())?;
        let v = p.rgba.iter().map(|c| (c[0] as f32 * 0.3 + c[1] as f32 * 0.5 + c[2] as f32 * 0.2) / 255.0).collect();
        Ok(Gray { w: p.w, h: p.h, v })
    }

    /// `u` across and `v` down, in pictures.
    pub fn at(&self, u: f32, v: f32) -> f32 {
        let (x, y) = (u.rem_euclid(1.0) * self.w as f32 - 0.5, v.rem_euclid(1.0) * self.h as f32 - 0.5);
        let (i, j) = (x.floor(), y.floor());
        let (a, b) = (x - i, y - j);
        let get = |i: f32, j: f32| self.v[(j as i64).rem_euclid(self.h as i64) as usize * self.w + (i as i64).rem_euclid(self.w as i64) as usize];
        let top = get(i, j) * (1.0 - a) + get(i + 1.0, j) * a;
        let low = get(i, j + 1.0) * (1.0 - a) + get(i + 1.0, j + 1.0) * a;
        top * (1.0 - b) + low * b
    }

    /// Halve the dimensions while preserving the footprint of the whole scan.
    pub fn halve(&self) -> Gray {
        let (w, h) = ((self.w / 2).max(1), (self.h / 2).max(1));
        if self.w % 2 != 0 || self.h % 2 != 0 {
            // Along 2m + 1 pixels, output i covers three input pixels in
            // proportions (m - i) : m : (i + 1). Keep single-pixel axes intact.
            fn average(n: usize, i: usize, sample: impl Fn(usize) -> f32) -> f32 {
                if n == 1 {
                    return sample(0);
                }
                let a = sample(2 * i);
                let b = sample(2 * i + 1);
                if n % 2 == 0 {
                    return (a + b) * 0.5;
                }
                let m = n / 2;
                let c = sample(2 * i + 2);
                (a * (m - i) as f32 + b * m as f32 + c * (i + 1) as f32) / n as f32
            }
            let v = (0..w * h).map(|k| {
                average(self.h, k / w, |y| average(self.w, k % w, |x| self.v[y * self.w + x]))
            }).collect();
            return Gray { w, h, v };
        }
        let v = (0..w * h).map(|k| {
            let i = (k / w * self.w + k % w) * 2;
            let j = i + self.w;
            (self.v[i] + self.v[i + 1] + self.v[j] + self.v[j + 1]) * 0.25
        }).collect();
        Gray { w, h, v }
    }
}

#[cfg(test)]
mod scan_tests {
    use super::Gray;

    #[test]
    fn shrinking_a_scan_keeps_the_last_row_and_column() {
        let mut scan = Gray { w: 5, h: 3, v: vec![0.0; 15] };
        scan.v[14] = 1.0;
        let half = scan.halve();
        assert_eq!((half.w, half.h), (2, 1));
        assert_eq!(half.v[0], 0.0);
        assert!((half.v[1] - 2.0 / 15.0).abs() < 1e-7, "{:?}", half.v);
        assert!((half.halve().v[0] - 1.0 / 15.0).abs() < 1e-7);

        // The center texel straddles two footprints.
        let row = Gray { w: 5, h: 1, v: vec![0., 0., 1., 0., 0.] };
        assert_eq!(row.halve().v, [0.2, 0.2]);
        let column = Gray { w: 1, h: 5, v: row.v };
        assert_eq!(column.halve().v, [0.2, 0.2]);
    }

    #[test]
    fn repeated_shrinking_preserves_average_scan_coverage() {
        for w in 1..=17 {
            for h in 1..=17 {
                let v: Vec<f32> = (0..w * h).map(|i| ((i * 13 + i / w) % 19) as f32 / 18.).collect();
                let mean = v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
                let mut scan = Gray { w, h, v };
                for _ in 0..4 {
                    scan = scan.halve();
                }
                assert_eq!(scan.v.len(), 1);
                assert!((scan.v[0] as f64 - mean).abs() < 2e-7, "{w} by {h}");
            }
        }
    }

    #[test]
    fn even_sized_scans_still_use_the_same_four_texels() {
        let v: Vec<f32> = (0..24).map(|i| i as f32 / 23.).collect();
        let g = Gray { w: 6, h: 4, v };
        let half = g.halve();
        assert_eq!((half.w, half.h), (3, 2));
        for (out, i) in [0, 2, 4, 12, 14, 16].into_iter().enumerate() {
            let v = &g.v[i..];
            assert_eq!(half.v[out], (v[0] + v[1] + v[6] + v[7]) * 0.25);
        }
    }
}

/// Where a point lies on the flat side that faces most its way: across, and down.
pub(crate) fn flat(p: V, n: V) -> [f32; 2] {
    let a = n.map(f32::abs);
    if a[2] >= a[0] && a[2] >= a[1] {
        [p[0] * n[2].signum(), -p[1]]
    } else if a[0] >= a[1] {
        [-p[2] * n[0].signum(), -p[1]]
    } else {
        [p[0], p[2]]
    }
}

/// 1 well inside, 0 well outside, for a distance `d` inside the edge.
fn edge(d: f32, soft: f32, px: f32) -> f32 {
    if soft > px { sm(-soft / 2.0, soft / 2.0, d) } else { (d / px.max(1e-9) + 0.5).clamp(0.0, 1.0) }
}

impl Node {
    fn at(&self, p: V, n: V, px: f32) -> f32 {
        match self {
            Node::All => 1.0,
            Node::Picture(g, size, [c, s], shift) => {
                let [x, y] = flat(p, n);
                let tall = size * g.h as f32 / g.w as f32;
                g.at((x * c - y * s) / size + shift[0], (x * s + y * c) / tall + shift[1])
            }
            Node::Ramp(d, from, to) => {
                let x = dot(p, *d);
                let p_eff = px.max(1e-7);
                if (to - from).abs() <= p_eff {
                    // Center the one-texel filter on the ramp. Descending ramps must
                    // agree with the script's complement of the ascending mask.
                    let mid = from * 0.5 + to * 0.5;
                    let up = (0.5 + (x - mid) / p_eff).clamp(0.0, 1.0);
                    if to < from { 1.0 - up } else { up }
                } else {
                    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
                    t * t * (3.0 - 2.0 * t)
                }
            }
            Node::Facing(d, angle) => {
                let turned = dot(n, *d).clamp(-1.0, 1.0).acos().to_degrees();
                let w = (angle * 0.25).max(3.0);
                1.0 - sm(angle - w, angle + w, turned)
            }
            Node::InBox(lo, hi) => {
                let d = (0..3).map(|k| (p[k] - lo[k]).min(hi[k] - p[k])).fold(f32::MAX, f32::min);
                edge(d, 0.0, px)
            }
            Node::InBall(c, r) => edge(r - along(p, *c), 0.0, px),
            Node::Point(q, reach) => {
                let d = if q.len() == 1 {
                    along(p, q[0])
                } else {
                    q.windows(2)
                        .map(|w| {
                            let d = sub(w[1], w[0]);
                            let t = (dot(sub(p, w[0]), d) / dot(d, d).max(1e-20)).clamp(0.0, 1.0);
                            along(p, add(w[0], scale(d, t)))
                        })
                        .fold(f32::MAX, f32::min)
                };
                (1.0 - d / reach).max(0.0)
            }
            Node::Part(b, _) if b.holds(p) => 1.0,
            Node::Part(b, reach) => b.nearest(p, *reach, None).map_or(0.0, |h| 1.0 - h.far / reach),
            Node::Lines(l, reach) => {
                let mut best = *reach;
                l.each(p, n, *reach, |_, d, _, _, _| best = best.min(d));
                1.0 - best / reach
            }
            Node::Curved(b, bend, radius) => {
                let k = b.blend(bend, p, n, 0.01) * radius;
                sm(0.6, 1.4, k)
            }
            Node::Noise(size, level, soft, seed) => {
                let v = fbm3(aslant(p), *size, 4, *seed);
                let w = (soft * 0.2).max(px / size * 0.5).max(1e-4);
                sm(level - w, level + w, v)
            }
            Node::Stripe { lines, soft, rough, width } => {
                let (mut beside, mut round, mut cut) = (0.0f32, 0.0f32, 1.0f32);
                let mut ragged = None;
                // The noise term ranges from -0.5 to 0.5 before scaling.
                let reach = width * (0.5 + 0.6 * rough) + 0.5 * soft.max(px).max(1e-9);
                lines.each(p, n, reach, |_, d, _, w, past| {
                    let scale = ragged.get_or_insert_with(|| {
                        if *rough > 0.0 { 1.0 + rough * (fbm3(p, width * 1.2, 3, 41) - 0.5) * 2.4 } else { 1.0 }
                    });
                    let k = edge(w * *scale - d, *soft, px);
                    if past == JOINT {
                        round = round.max(k);
                    } else if past == -FAR {
                        beside = beside.max(k);
                    } else {
                        let stop = edge(-past, *soft, px);
                        cut = cut.min(stop);
                        beside = beside.max(k.min(stop));
                    }
                });
                // corners are filled round, but not out over an end of the line
                let mut best = beside.max(round.min(cut));
                if *rough > 0.0 && best > 0.0 {
                    // a rough stroke skips here and there
                    best *= 1.0 - rough * sm(0.60, 0.72, fbm3(p, width * 5.0, 3, 43));
                }
                best
            }
            Node::Streaks(lines, width, seed) => {
                let (mut run, mut film) = (0.0f32, 0.0f32);
                lines.each(p, n, *width, |_, d, s, w, _| {
                    if d >= w {
                        return;
                    }
                    let across = 1.0 - (d / w).powi(2);
                    if s >= 2.0 {
                        film = film.max(across * across * (1.0 - sm(0.2, 1.0, s - 2.0)) * 0.5);
                    } else {
                        run = run.max(sm(0.0, 0.6, across) * (1.0 - sm(0.35, 1.0, s)));
                    }
                });
                if run == 0.0 && film == 0.0 {
                    return 0.0;
                }
                let drawn = fbm3([p[0], p[1] * 0.06, p[2]], width * 0.10, 3, *seed);
                (1.0 - (1.0 - run * (0.7 + 0.45 * drawn)) * (1.0 - film * (0.45 + 1.1 * drawn))).clamp(0.0, 1.0)
            }
            Node::Spots(list, grid, seed) => {
                let mut best = 0.0f32;
                grid.near(p, |i| {
                    let s = &list[i];
                    let reach = s.r * 1.5;
                    let chord = sub(s.at, p);
                    let squared = dot(chord, chord);
                    if squared > reach_squared(reach) || dot(n, s.n) < 0.0 {
                        return;
                    }
                    let d = over(squared.sqrt(), n, s.n);
                    if d < reach {
                        let r = s.r * (1.0 + (fbm3(p, s.r * 1.3, 2, *seed + 9) - 0.5) * 1.1);
                        best = best.max(edge(r - d, s.r * 0.22, px));
                    }
                });
                best
            }
            Node::Chips(size, levels, of, seed) => {
                let share = of.at(p, n, px).clamp(0.0, 1.0);
                if share < 0.002 {
                    return 0.0;
                }
                let k = share * STEPS as f32;
                let i = (k as usize).min(STEPS - 1);
                let level = levels[i] + (levels[i + 1] - levels[i]) * (k - i as f32);
                let w = (px / size * 0.5).max(0.01);
                sm(level - w, level + w, fbm3(aslant(p), *size, 4, *seed))
            }
            Node::Letters { glyphs, at, dir, right, up, deep, bar } => {
                let d = sub(p, *at);
                if dot(n, *dir) < 0.25 || dot(d, *dir).abs() > *deep {
                    return 0.0;
                }
                let q = [dot(d, *right), dot(d, *up)];
                let mut best = 0.0f32;
                for g in glyphs {
                    if (0..2).any(|k| q[k] < g.lo[k] - px || q[k] > g.hi[k] + px) {
                        continue;
                    }
                    let mut far = f32::MAX;
                    for c in &g.lines {
                        let mut a = c[c.len() - 1];
                        for &b in c {
                            let (e, f) = ([b[0] - a[0], b[1] - a[1]], [q[0] - a[0], q[1] - a[1]]);
                            let t = ((e[0] * f[0] + e[1] * f[1]) / (e[0] * e[0] + e[1] * e[1]).max(1e-20)).clamp(0.0, 1.0);
                            far = far.min((f[0] - e[0] * t).powi(2) + (f[1] - e[1] * t).powi(2));
                            a = b;
                        }
                    }
                    let mut inside = if reze_text::inside(&g.lines, q) { far.sqrt() } else { -far.sqrt() };
                    for b in &g.bars {
                        if q[1] > b[1] && q[1] < b[2] {
                            inside = inside.min((q[0] - b[0]).abs() - bar);
                        }
                    }
                    best = best.max(edge(inside, 0.0, px));
                }
                best
            }
            Node::Any(v) => 1.0 - v.iter().fold(1.0, |k, m| if k <= 0.0 { k } else { k * (1.0 - m.at(p, n, px)) }),
            Node::Both(v) => v.iter().fold(1.0, |k, m| if k <= 0.0 { k } else { k * m.at(p, n, px) }),
            Node::Not(m) => 1.0 - m.at(p, n, px),
            Node::Times(f, m) => {
                if !f.is_finite() || *f <= 0.0 {
                    0.0
                } else {
                    (f * m.at(p, n, px)).clamp(0.0, 1.0)
                }
            }
        }
    }
}

impl Field {
    /// `px`: metres of mesh between two texels.
    pub fn new(mask: &Mask, frame: Option<&[f32; 12]>, mesh: &MeshData, px: f32) -> RezeResult<Field> {
        let body = Body::new(mesh, frame);
        let size = frame.map_or(1.0, |m| {
            let col = |j: usize| [m[j], m[4 + j], m[8 + j]];
            dot(cross(col(0), col(1)), col(2)).abs().cbrt()
        });
        let base_px = if px.is_finite() && px > 0.0 { px } else { 1e-4 };
        let px = (base_px * if size.is_finite() && size > 0.0 { size } else { 1.0 }).max(1e-7);
        Ok(Field { frame: frame.copied(), node: ready(mask, &body, px)?, px })
    }

    /// 0 to 1 at a point of the mesh with this normal.
    pub fn at(&self, p: V, n: V) -> f32 {
        let w = match &self.frame {
            None => self.node.at(p, n, self.px),
            Some(m) => self.node.at(place(m, p), turn(m, n), self.px),
        };
        if w.is_finite() { w.clamp(0.0, 1.0) } else { 0.0 }
    }
}

/// Metres between two texels of a mesh with this pattern layout, on average.
pub fn texel(mesh: &MeshData, size: u32) -> f32 {
    let (mut real, mut flat) = (0.0f64, 0.0f64);
    for t in &mesh.indices {
        let [a, b, c] = t.map(|i| mesh.positions[i as usize]);
        let x = cross(sub(b, a), sub(c, a));
        real += dot(x, x).sqrt() as f64;
        if let Some([a, b, c]) = mesh.uvs.get(..).filter(|u| !u.is_empty()).map(|u| t.map(|i| u[i as usize])) {
            flat += ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() as f64;
        }
    }
    let all = (real / if flat > 0.0 { flat } else { 1.0 }).sqrt() / size.max(1) as f64;
    if all.is_finite() && all > 0.0 { all as f32 } else { 1e-3 }
}

/// What a mask reaches, in the coordinates it was written in.
#[derive(Debug, Clone)]
pub struct Cover {
    /// Square metres of the whole surface and of the covered part.
    pub area: f64,
    pub covered: f64,
    /// Corners of the box round the covered part and round the whole surface.
    pub lo: V,
    pub hi: V,
    pub all: (V, V),
    /// Mean direction the covered part faces, short when it faces all ways.
    pub n: V,
    /// Separate areas.
    pub areas: usize,
}

pub fn cover(mask: &Mask, frame: Option<&[f32; 12]>, mesh: &MeshData) -> RezeResult<Cover> {
    const COUNT: usize = 400_000;
    let body = Body::new(mesh, frame);
    let area: f64 = body.areas().iter().map(|a| *a as f64).sum();
    let px = ((area / COUNT as f64).sqrt() as f32).max(1e-5);
    let node = ready(mask, &body, px * 0.25)?;
    let on: Vec<(V, V, f32)> = body.strew(COUNT, 77).into_par_iter().map(|(p, n)| (p, n, node.at(p, n, px * 0.25))).collect();
    let (mut lo, mut hi, mut all) = ([f32::MAX; 3], [f32::MIN; 3], ([f32::MAX; 3], [f32::MIN; 3]));
    let (mut sum, mut way) = (0.0f64, [0.0f32; 3]);
    let mut grid = Grid::new(px * 2.5);
    let mut hit = 0;
    for &(p, n, k) in &on {
        for j in 0..3 {
            all.0[j] = all.0[j].min(p[j]);
            all.1[j] = all.1[j].max(p[j]);
        }
        let k = if k.is_finite() { k.clamp(0.0, 1.0) } else { 0.0 };
        sum += k as f64;
        if k > 0.3 {
            for j in 0..3 {
                lo[j] = lo[j].min(p[j]);
                hi[j] = hi[j].max(p[j]);
            }
            way = add(way, n);
            hit += 1;
            grid.put(p, 0);
        }
    }
    if all.0[0] > all.1[0] {
        all = ([0.0; 3], [0.0; 3]);
    }
    // cells that touch belong to one area
    let mut left: std::collections::BTreeSet<[i32; 3]> = grid.at.keys().copied().collect();
    let mut areas = 0;
    while let Some(first) = left.pop_first() {
        areas += 1;
        let mut open = vec![first];
        while let Some(c) = open.pop() {
            for i in 0..27 {
                let o = [c[0] + i % 3 - 1, c[1] + i / 3 % 3 - 1, c[2] + i / 9 - 1];
                if left.remove(&o) {
                    open.push(o);
                }
            }
        }
    }
    Ok(Cover {
        area,
        covered: area * sum / COUNT as f64,
        lo,
        hi,
        all,
        n: scale(way, 1.0 / (hit as f32).max(1.0)),
        areas,
    })
}

#[cfg(test)]
mod ramp_tests {
    use super::*;

    #[test]
    fn narrow_descending_ramp_matches_the_script_mask() {
        // JSONL can specify the descending ramp directly. The script emits
        // the complement of an ascending ramp in the same paint frame.
        let ramp = |from, to| Mask::Ramp { dir: [0.0, 1.0, 0.0], from, to };
        let frame = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.088, 0.0, 0.0, 1.0, 0.0];
        let mesh = MeshData::default();
        let field = |mask| Field::new(&mask, Some(&frame), &mesh, 0.001).unwrap();
        let raw = field(ramp(0.31205, 0.312));
        let script = field(Mask::Not(Box::new(ramp(0.312, 0.31205))));
        let n = [0.0, 0.0, 1.0];
        for i in -16..=16 {
            let p = [0.0, 0.224025 + i as f32 * 0.00005, 0.0];
            assert_eq!(raw.at(p, n), script.at(p, n), "at {p:?}");
        }
        assert_eq!(raw.at([0.0, 0.1, 0.0], n), 1.0);
        assert_eq!(raw.at([0.0, 0.4, 0.0], n), 0.0);
    }

    fn sample(from: f32, to: f32, x: f32, px: f32) -> f32 {
        Node::Ramp([1.0, 0.0, 0.0], from, to).at([x, 0.0, 0.0], [0.0, 0.0, 1.0], px)
    }

    #[test]
    fn one_texel_or_less_filters_around_the_midpoint() {
        for center in [-0.25, 0.0, 0.25] {
            for half in [0.03125, 0.0625] {
                let (lo, hi) = (center - half, center + half);
                for i in -2..=2 {
                    let x = center + i as f32 * 0.03125;
                    let up = 0.5 + i as f32 * 0.25;
                    assert_eq!(sample(lo, hi, x, 0.125), up);
                    assert_eq!(sample(hi, lo, x, 0.125), 1.0 - up);
                }
            }
        }
    }

    #[test]
    fn sharp_edges_and_wider_smooth_ramps_keep_their_profiles() {
        assert_eq!(sample(0.25, 0.25, 0.25, 0.0), 0.5);
        assert_eq!(sample(0.25, 0.25, 0.3125, 0.25), 0.75);
        assert_eq!(sample(0.0, 1.0, 0.25, 0.5), 0.15625);
        assert_eq!(sample(1.0, 0.0, 0.25, 0.5), 0.84375);
    }
}
