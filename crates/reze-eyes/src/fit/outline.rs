//! Compare *areas* in a fixed grid. A depth buffer sampled at pixel centers
//! gives a zero derivative for most small edits to a box. Instead, intersect
//! projected triangles with a set of rows and union the resulting intervals.
//! Their endpoints are continuous. Repeat down columns to see horizontal
//! edges just as well. No depth, materials or hidden surface removal needed.
use super::Score;
use glam::{Vec2, Vec4};

type Span = (f32, f32);

/// Both inputs have disjoint spans in order. Clip away occluders with this
/// same operation on the reference and each candidate.
fn intersect(a: &[Span], b: &[Span], mut take: impl FnMut(Span)) {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let left = a[i].0.max(b[j].0);
        let right = a[i].1.min(b[j].1);
        if right > left {
            take((left, right));
        }
        if a[i].1 < b[j].1 {
            i += 1;
        } else {
            j += 1;
        }
    }
}

fn runs(width: usize, sample: impl Fn(usize) -> u8) -> Vec<Span> {
    let mut spans = Vec::new();
    let (mut prev, mut left) = (0, 0.0);
    for x in 0..=width {
        let p = if x == width { 0 } else { sample(x) };
        if (p >= 128) != (prev >= 128) {
            // Interpolate the half coverage point between pixel centers.
            let edge = x as f32 - 0.5 + (127.5 - prev as f32) / (p as f32 - prev as f32);
            if p >= 128 {
                left = edge;
            } else {
                spans.push((left, edge));
            }
        }
        prev = p;
    }
    spans
}

struct Row {
    visible: Vec<Span>,
    target: Vec<Span>,
}

pub(super) struct Outline {
    rows: [Vec<Row>; 2],
    lo: Vec2,
    hi: Vec2,
    aspect_weight: f64,
    grid: Grid,
    target: Area,
}

const FINE: usize = 16;
const COARSE: usize = 4;

// Four signs for each of these slopes, in addition to ordinary X/Y bounds.
const SLOPES: [f32; 3] = [1.0, 0.5, 2.0];

struct Grid {
    origin: Vec2,
    pitch: Vec2,
}

struct Area {
    bins: Vec<f64>,
    extremes: Option<[Vec4; SLOPES.len()]>,
    total: f64,
    lo: Vec2,
    hi: Vec2,
}

impl Grid {
    fn empty(&self, coarse: bool) -> Area {
        Area {
            bins: vec![0.0; FINE * FINE],
            extremes: coarse.then_some([Vec4::NEG_INFINITY; SLOPES.len()]),
            total: 0.0,
            lo: Vec2::INFINITY,
            hi: Vec2::NEG_INFINITY,
        }
    }

    fn add(&self, area: &mut Area, axis: usize, y: f32, (left, right): Span) {
        area.total += f64::from(right - left);
        area.lo[axis] = area.lo[axis].min(left);
        area.hi[axis] = area.hi[axis].max(right);
        // Track the farthest visible point in several directions. The top
        // of a roof and its eaves can move independently even if the overall
        // width and height stay constant. Never include ignored intervals.
        if let Some(extremes) = &mut area.extremes {
            let (l, r, t, b) = if axis == 0 { (left, right, y, y) } else { (y, y, left, right) };
            let x = Vec4::new(r, -l, r, -l);
            let y = Vec4::new(b, -t, -t, b);
            for (v, slope) in extremes.iter_mut().zip(SLOPES) {
                *v = v.max(x + y * slope);
            }
        }
        let cell = |d: usize, x: f32| (((x - self.origin[d]) / self.pitch[d]) as usize).min(FINE - 1);
        let row = cell(1 - axis, y);
        let mut start = left;
        let end = cell(axis, right);
        for col in cell(axis, left)..=end {
            let next = if col == end { right } else { self.origin[axis] + self.pitch[axis] * (col + 1) as f32 };
            let bin = if axis == 0 { row * FINE + col } else { col * FINE + row };
            area.bins[bin] += f64::from(next - start);
            start = next;
        }
    }
}

impl Outline {
    pub(super) fn new(w: usize, h: usize, alpha: &[u8], ignore: &[bool]) -> Result<Self, String> {
        let (mut lo, mut hi) = (Vec2::INFINITY, Vec2::NEG_INFINITY);
        let rows = std::array::from_fn(|axis| {
            let (width, height) = if axis == 0 { (w, h) } else { (h, w) };
            let mut lines = Vec::with_capacity(height);
            for y in 0..height {
                let index = |x: usize| if axis == 0 { y * w + x } else { x * w + y };
                let visible = runs(width, |x| if ignore[index(x)] { 0 } else { 255 });
                let object = runs(width, |x| alpha[index(x)]);
                let mut target = Vec::new();
                intersect(&object, &visible, |span| {
                    lo[axis] = lo[axis].min(span.0);
                    hi[axis] = hi[axis].max(span.1);
                    target.push(span);
                });
                lines.push(Row { visible, target });
            }
            lines
        });
        let span = hi - lo;
        if span.min_element() < 2.0 {
            return Err("not enough visible object in the reference. Check mask and ignore".into());
        }
        // Place extreme edges near cell centers. The outermost cells
        // continue to collect excess foreground up to the image border.
        let pitch = span / (FINE - 1) as f32;
        let grid = Grid { origin: lo - pitch * 0.5, pitch };
        let mut target = grid.empty(true);
        for (axis, lines) in rows.iter().enumerate() {
            for (j, row) in lines.iter().enumerate() {
                for &s in &row.target {
                    grid.add(&mut target, axis, j as f32 + 0.5, s);
                }
            }
        }
        // A pixel on the short side of a slender object can change the
        // aspect ratio disproportionately. Scale its weight by the product
        // of the two normalized dimensions. Only use the reference to set
        // this weight, so clipping a candidate cannot reduce its penalty.
        let partial = ignore.contains(&true) || lo.min_element() <= 0.5 || hi.x >= w as f32 - 0.5 || hi.y >= h as f32 - 0.5;
        let aspect_weight = (if partial { 0.1 } else { 0.2 }) * f64::from(span.x * span.y / span.length_squared());
        Ok(Self { rows, lo, hi, aspect_weight, grid, target })
    }

    pub(super) fn diagonal(&self) -> f64 {
        f64::from((self.hi - self.lo).length())
    }

    pub(super) fn score(&self, points: &[Vec2], triangles: &[[u32; 3]], coarse: bool) -> Score {
        let mut candidate = self.grid.empty(coarse);
        let mut common = 0.0;
        let samples = self.rows[0].len().max(self.rows[1].len());
        let reduced = reduce(points, triangles, samples);
        let (faces, edges) = match &reduced {
            Some(parts) => (parts.loose.as_slice(), parts.edges.as_slice()),
            None => (triangles, &[][..]),
        };
        for (axis, rows) in self.rows.iter().enumerate() {
            scan(points, faces, edges, axis, rows.len(), |j, spans| {
                intersect(spans, &rows[j].visible, |s| {
                    self.grid.add(&mut candidate, axis, j as f32 + 0.5, s);
                });
                // Target intervals are already clipped to the visible region.
                intersect(spans, &rows[j].target, |(a, b)| common += f64::from(b - a));
            });
        }
        let target = &self.target;
        let iou = (common / (candidate.total + target.total - common)).clamp(0.0, 1.0);
        let diag = self.diagonal();
        // Average the two sweeps and normalize by the object diagonal
        // so padding cannot dilute a view's error.
        let scale = 0.5 * (FINE as f64).sqrt() / diag.powi(2);
        let mut residuals = candidate.bins;
        for (r, t) in residuals.iter_mut().zip(&target.bins) {
            *r = (*r - t) * scale;
        }
        // Preserve a penalty for small holes or details moving in one cell.
        residuals.push(0.1 * (1.0 - iou));
        let mut truth = self.hi - self.lo;
        let mut got = Vec2::ZERO;
        for axis in 0..2 {
            if candidate.hi[axis] > candidate.lo[axis] && target.hi[axis] > target.lo[axis] {
                truth[axis] = target.hi[axis] - target.lo[axis];
                got[axis] = candidate.hi[axis] - candidate.lo[axis];
                residuals.push(0.5 * f64::from(candidate.lo[axis] - target.lo[axis]) / diag);
                residuals.push(0.5 * f64::from(candidate.hi[axis] - target.hi[axis]) / diag);
            } else {
                residuals.extend([-0.25, 0.25]);
            }
        }
        // Positive if too wide for its height. Cross multiply to compare
        // ratios without dividing by either projected height.
        let (a, b) = (got.x * truth.y, truth.x * got.y);
        let aspect = if a.max(b) > 0.0 { f64::from((a - b) / a.max(b)) } else { 0.0 };
        residuals.push(self.aspect_weight * aspect);
        let proportion_error = if got.min_element() == 0.0 { 1.0 } else { aspect.abs() };
        let coarse = candidate.extremes.map(|extremes| {
            let mut r = downsample(&residuals);
            for ((got, want), slope) in extremes.into_iter().zip(target.extremes.unwrap()).zip(SLOPES) {
                let norm = 0.5 / (diag * (1.0 + f64::from(slope).powi(2)).sqrt());
                for delta in (got - want).to_array() {
                    r.push(if delta.is_finite() { norm * f64::from(delta) } else { -0.5 });
                }
            }
            r
        });
        Score { loss: 0.0, iou, residuals, coarse, landmark_px: None, proportion_error }
    }
}

/// Bilinear weights distribute each fine area difference across its four
/// neighbors. Large moves see a smooth error without a second projection.
/// The overlap, bounds and aspect residuals follow the spatial grid.
fn downsample(fine: &[f64]) -> Vec<f64> {
    let weights = |i: usize| {
        let t = (i * (COARSE - 1)) as f64 / (FINE - 1) as f64;
        let j = (t as usize).min(COARSE - 2);
        let a = t - j as f64;
        [(j, 1.0 - a), (j + 1, a)]
    };
    let mut coarse = vec![0.0; COARSE * COARSE];
    let scale = (COARSE as f64 / FINE as f64).sqrt();
    for (i, &area) in fine[..FINE * FINE].iter().enumerate() {
        if area == 0.0 {
            continue;
        }
        for (y, wy) in weights(i / FINE) {
            for (x, wx) in weights(i % FINE) {
                coarse[y * COARSE + x] += wx * wy * scale * area;
            }
        }
    }
    coarse.extend_from_slice(&fine[FINE * FINE..]);
    coarse
}

type Edge = (Vec2, Vec2, i32);

struct Reduced {
    edges: Vec<Edge>,
    loose: Vec<[u32; 3]>,
}

/// Orient every triangle alike *after* projection. Its interior then adds
/// one to the winding number, independent of normals, overlapping shells or
/// non-manifold topology. Opposite traversals of a shared edge cancel, so
/// most of a curved mesh need never enter the scanline loop.
fn reduce(points: &[Vec2], triangles: &[[u32; 3]], samples: usize) -> Option<Reduced> {
    // For dense meshes sampled on few lines, sorting three edges per face
    // costs more than intersecting the triangles directly. Also bound the
    // scratch space by the resolution, independent of the input mesh size.
    if triangles.len() < 16 || triangles.len() > samples * samples / 3 {
        return None;
    }
    // Match exact projected endpoints, including vertices split at seams.
    let key = |p: Vec2| (u64::from(p.x.to_bits()) << 32) | u64::from(p.y.to_bits());
    let mut edges = Vec::with_capacity(3 * triangles.len());
    let mut loose = Vec::new();
    for t in triangles {
        let [a, b, c] = t.map(|v| points[v as usize]);
        let lo = a.min(b).min(c);
        let hi = a.max(b).max(c);
        let span = hi - lo;
        if span.min_element() == 0.0 || a == b || b == c || a == c {
            continue;
        }
        let cross = (b.as_dvec2() - a.as_dvec2()).perp_dot(c.as_dvec2() - a.as_dvec2());
        // Very thin spans can round to reversed endpoints. Keep the direct
        // unsigned test if a span could be within interpolation roundoff.
        // At least 'gap' from either extreme, the width is bounded below
        // by |cross| * gap / height². Check rows and columns.
        let gap = ((lo - 0.5).floor() + 1.5 - lo).min(hi + 0.5 - (hi - 0.5).ceil());
        let eps = lo.abs().max(hi.abs()) * (16.0 * f32::EPSILON);
        if (cross.abs() as f32 * gap).cmple(span * span * Vec2::new(eps.y, eps.x)).any() {
            loose.push(*t);
            continue;
        }
        let sign = if cross > 0.0 { 1 } else { -1 };
        for (u, v) in [(a, b), (b, c), (c, a)] {
            edges.push(if key(u) < key(v) { (u, v, sign) } else { (v, u, -sign) });
        }
    }
    edges.sort_unstable_by_key(|&(a, b, _)| (key(a), key(b)));
    edges.dedup_by(|next, prev| {
        if next.0 != prev.0 || next.1 != prev.1 {
            return false;
        }
        prev.2 += next.2;
        true
    });
    edges.retain(|&(_, _, delta)| delta != 0);
    // Disconnected faces with no shared edges are cheaper as triangles.
    (edges.len() + loose.len() < triangles.len()).then_some(Reduced { edges, loose })
}

/// Queue a triangle or edge once at the first line it meets. Memory stays
/// linear in triangle count even when all faces cover the whole picture.
struct Sweep<T> {
    heads: Vec<usize>,
    events: Vec<(T, usize)>,
    active: Vec<usize>,
}

impl<T: Copy> Sweep<T> {
    fn new(height: usize, n: usize) -> Self {
        Self { heads: vec![usize::MAX; height], events: Vec::with_capacity(n), active: Vec::new() }
    }
    fn add(&mut self, lo: f32, hi: f32, event: T) {
        if hi <= 0.5 || lo >= self.heads.len() as f32 {
            return;
        }
        let j = (lo - 0.5).ceil() as usize;
        if j < self.heads.len() && (j as f32 + 0.5) < hi {
            self.events.push((event, self.heads[j]));
            self.heads[j] = self.events.len() - 1;
        }
    }
    fn visit(&mut self, j: usize, mut f: impl FnMut(T) -> bool) {
        let mut next = self.heads[j];
        while next != usize::MAX {
            self.active.push(next);
            next = self.events[next].1;
        }
        self.active.retain(|&i| f(self.events[i].0));
    }
}

fn scan(
    points: &[Vec2],
    triangles: &[[u32; 3]],
    edges: &[Edge],
    axis: usize,
    height: usize,
    mut visit: impl FnMut(usize, &[Span]),
) {
    let along = |p: Vec2| Vec2::new(p[axis], p[1 - axis]);
    let mut faces = Sweep::new(height, triangles.len());
    for t in triangles {
        let [mut a, mut b, mut c] = t.map(|i| along(points[i as usize]));
        if a.y > b.y {
            std::mem::swap(&mut a, &mut b);
        }
        if b.y > c.y {
            std::mem::swap(&mut b, &mut c);
        }
        if a.y > b.y {
            std::mem::swap(&mut a, &mut b);
        }
        faces.add(a.y, c.y, [a, b, c]);
    }
    let mut sides = Sweep::new(height, edges.len());
    for &(a, b, d) in edges {
        let (a, b) = (along(a), along(b));
        // Swapping the scan axes reverses every sign. Only zero versus
        // nonzero matters.
        if a.y < b.y {
            sides.add(a.y, b.y, (a, b, d));
        } else {
            sides.add(b.y, a.y, (b, a, -d));
        }
    }
    let mut crossings = Vec::new();
    let mut spans: Vec<Span> = Vec::new();
    for j in 0..height {
        let y = j as f32 + 0.5;
        let at = |a: Vec2, b: Vec2| a.x + (b.x - a.x) * ((y - a.y) / (b.y - a.y));
        spans.clear();
        faces.visit(j, |[a, b, c]| {
            if y >= c.y {
                return false;
            }
            let x = at(a, c);
            let z = if y < b.y { at(a, b) } else { at(b, c) };
            if x != z {
                spans.push((x.min(z), x.max(z)));
            }
            true
        });
        crossings.clear();
        sides.visit(j, |(a, b, d)| {
            if y >= b.y {
                return false;
            }
            crossings.push((at(a, b), d));
            true
        });
        // Apply coincident crossings together before testing for a change
        // between background and any number of overlapping surfaces.
        crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut count = 0;
        let mut left = 0.0;
        for same in crossings.chunk_by(|a, b| a.0 == b.0) {
            let prev = count;
            let x = same[0].0;
            count += same.iter().map(|c| c.1).sum::<i32>();
            if prev == 0 && count != 0 {
                left = x;
            }
            if prev != 0 && count == 0 {
                spans.push((left, x));
            }
        }
        spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut n = 0;
        for i in 0..spans.len() {
            let (a, b) = spans[i];
            if n > 0 && a <= spans[n - 1].1 {
                spans[n - 1].1 = spans[n - 1].1.max(b);
            } else {
                spans[n] = (a, b);
                n += 1;
            }
        }
        visit(j, &spans[..n]);
    }
}

#[test]
fn cancelling_shared_edges_preserves_exact_intervals() {
    let mut points = Vec::new();
    let mut triangles = Vec::new();
    let mut push = |face: [Vec2; 3]| {
        let n = points.len() as u32;
        points.extend(face); // Deliberately split every shared vertex.
        triangles.push([n, n + 1, n + 2]);
    };
    // A concavity, a hole, and overlapping sheets of opposite winding.
    for (dx, reverse) in [(0., false), (0., true), (2.75, true)] {
        let p = |x: i32, y: i32| Vec2::new((9 * x + 2 * y) as f32 + 0.5 + dx, (9 * y - x) as f32 + 13.5);
        for y in 0..6 {
            for x in 0..6 {
                if (x == 2 && y == 2) || (x > 3 && y > 3) {
                    continue;
                }
                let (a, b, c, d) = (p(x, y), p(x + 1, y), p(x + 1, y + 1), p(x, y + 1));
                push(if reverse { [a, c, b] } else { [a, b, c] });
                push(if reverse { [a, d, c] } else { [a, c, d] });
            }
        }
    }
    // An extra incident face, a disconnected component, then a zero-area
    // diagonal and a near-collinear sliver where interpolation could flip.
    push([Vec2::new(0.5, 13.5), Vec2::new(9.5, 12.5), Vec2::new(7., 1.)]);
    push([Vec2::new(72., 24.), Vec2::new(82., 24.), Vec2::new(82., 28.)]);
    for mid in [37.0, 37.00001] {
        push([Vec2::new(72., 30.), Vec2::new(79., mid), Vec2::new(93., 51.)]);
    }
    let reduced = reduce(&points, &triangles, 96).unwrap();
    assert!(!reduced.edges.is_empty() && reduced.loose.len() >= 2);
    assert!(reduce(&points, &triangles, 12).is_none()); // Too few samples for this mesh.
    for axis in 0..2 {
        for height in [32, 63, 96] {
            let sweep = |faces: &[[u32; 3]], edges: &[Edge]| {
                let mut lines = Vec::new();
                scan(&points, faces, edges, axis, height, |_, spans| lines.push(spans.to_vec()));
                lines
            };
            assert_eq!(sweep(&reduced.loose, &reduced.edges), sweep(&triangles, &[]));
        }
    }
}
