//! Charts for atlases: seams on sharp edges, straight strips for spun parts, unfolding elsewhere,
//! and a skyline packer with exact padding.

use glam::{DVec2, DVec3};
use crate::FastHashMap as HashMap;
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug)]
pub struct ChartOptions {
    /// Edges bending more than this are seams.
    pub sharp_deg: f64,
}

impl Default for ChartOptions {
    fn default() -> Self {
        Self { sharp_deg: 50.0 }
    }
}

/// One island. `uv[i]` are the corners of triangle `tris[i]`, in meters from the chart's corner.
#[derive(Clone, Debug)]
pub struct Chart {
    pub tris: Vec<u32>,
    pub uv: Vec<[[f64; 2]; 3]>,
    pub size: [f64; 2],
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Quality {
    /// Area-weighted mean of the larger of the two stretch factors (1.0 is perfect).
    pub stretch_mean: f64,
    /// 99th percentile of the same, by area.
    pub stretch_p99: f64,
    pub seam_m: f64,
}

struct Mesh {
    weld: Vec<[u32; 3]>,
    pts: Vec<DVec3>,
    nor: Vec<DVec3>,
    area: Vec<f64>,
    /// Neighbor over each edge (corner k to k+1) when exactly two triangles share it.
    adj: Vec<[u32; 3]>,
}

const NONE: u32 = u32::MAX;

fn prepare(positions: &[[f32; 3]], indices: &[[u32; 3]]) -> Mesh {
    let mut ids: HashMap<[i64; 3], u32> = HashMap::with_capacity_and_hasher(positions.len(), Default::default());
    let mut pts = Vec::new();
    let vert: Vec<u32> = positions
        .iter()
        .map(|p| {
            let q = p.map(|x| (x as f64 * 1e5).round() as i64);
            *ids.entry(q).or_insert_with(|| {
                pts.push(DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64));
                pts.len() as u32 - 1
            })
        })
        .collect();
    let weld: Vec<[u32; 3]> = indices.iter().map(|t| t.map(|i| vert[i as usize])).collect();
    let (mut nor, mut area) = (Vec::with_capacity(weld.len()), Vec::with_capacity(weld.len()));
    let mut edges = Vec::with_capacity(weld.len() * 3);
    for (t, w) in weld.iter().enumerate() {
        let [a, b, c] = w.map(|i| pts[i as usize]);
        let n = (b - a).cross(c - a);
        let len = n.length();
        nor.push(if len > 1e-12 { n / len } else { DVec3::ZERO });
        area.push(if len > 1e-12 { len * 0.5 } else { 0.0 });
        for k in 0..3 {
            let (u, v) = (w[k], w[(k + 1) % 3]);
            if u != v && len > 1e-12 {
                edges.push((u.min(v), u.max(v), t as u32, k as u32));
            }
        }
    }
    edges.sort_unstable();
    let mut adj = vec![[NONE; 3]; weld.len()];
    let mut i = 0;
    while i < edges.len() {
        let mut j = i + 1;
        while j < edges.len() && (edges[j].0, edges[j].1) == (edges[i].0, edges[i].1) {
            j += 1;
        }
        if j - i == 2 {
            let (a, b) = (edges[i], edges[i + 1]);
            adj[a.2 as usize][a.3 as usize] = b.2;
            adj[b.2 as usize][b.3 as usize] = a.2;
        }
        i = j;
    }
    Mesh { weld, pts, nor, area, adj }
}

/// Connected groups of `tris` under `join`.
fn groups(m: &Mesh, tris: &[u32], pending: &mut [bool], join: impl Fn(u32, u32) -> bool) -> Vec<Vec<u32>> {
    // Each call drains its subset. A neighbor across the boundary must
    // stay out of this group, even when its normal also satisfies join.
    for &t in tris {
        pending[t as usize] = true;
    }
    let mut out = Vec::new();
    for &s in tris {
        if !pending[s as usize] {
            continue;
        }
        pending[s as usize] = false;
        let mut g = vec![s];
        let mut at = 0;
        while at < g.len() {
            let t = g[at];
            at += 1;
            for n in m.adj[t as usize] {
                if n != NONE && pending[n as usize] && join(t, n) {
                    pending[n as usize] = false;
                    g.push(n);
                }
            }
        }
        out.push(g);
    }
    out
}

fn basis(n: DVec3) -> (DVec3, DVec3) {
    let up = if n.y.abs() < 0.9 { DVec3::Y } else { DVec3::Z };
    let u = up.cross(n).normalize();
    (u, n.cross(u))
}

fn planar(m: &Mesh, tris: Vec<u32>, n: DVec3) -> Chart {
    let (u, v) = basis(n);
    let uv = tris
        .iter()
        .map(|&t| m.weld[t as usize].map(|i| [m.pts[i as usize].dot(u), m.pts[i as usize].dot(v)]))
        .collect();
    Chart { tris, uv, size: [0.0; 2] }
}

/// Do two triangles share more than a border?
fn overlap(a: &[DVec2; 3], b: &[DVec2; 3]) -> bool {
    for t in [a, b] {
        for k in 0..3 {
            let e = t[(k + 1) % 3] - t[k];
            let n = DVec2::new(-e.y, e.x).normalize_or_zero();
            let span = |p: &[DVec2; 3]| {
                let d = p.map(|x| x.dot(n));
                (d[0].min(d[1]).min(d[2]), d[0].max(d[1]).max(d[2]))
            };
            let (a0, a1) = span(a);
            let (b0, b1) = span(b);
            if a1 <= b0 + 1e-5 || b1 <= a0 + 1e-5 {
                return false;
            }
        }
    }
    true
}

struct Grid {
    cell: f64,
    cells: HashMap<(i64, i64), Vec<u32>>,
    // Very wide triangles are checked separately, never cut off partway.
    wide: Vec<u32>,
    tris: Vec<[DVec2; 3]>,
}

impl Grid {
    fn new(cell: f64) -> Grid {
        Grid { cell: cell.max(1e-4), cells: HashMap::default(), wide: Vec::new(), tris: Vec::new() }
    }

    /// Adds the triangle unless it would cover another one.
    fn add(&mut self, t: [DVec2; 3]) -> bool {
        let lo = t[0].min(t[1]).min(t[2]);
        let hi = t[0].max(t[1]).max(t[2]);
        let (x0, y0) = ((lo.x / self.cell).floor() as i64, (lo.y / self.cell).floor() as i64);
        let (x1, y1) = ((hi.x / self.cell).floor() as i64, (hi.y / self.cell).floor() as i64);
        let hits = |other: &[DVec2; 3]| {
            // Most triangles in a common cell only share a corner or an edge.
            let min = other[0].min(other[1]).min(other[2]);
            let max = other[0].max(other[1]).max(other[2]);
            min.cmplt(hi).all() && max.cmpgt(lo).all() && overlap(other, &t)
        };
        let id = self.tris.len() as u32;
        if x1.saturating_sub(x0) > 64 || y1.saturating_sub(y0) > 64 {
            if self.tris.iter().any(hits) {
                return false;
            }
            self.wide.push(id);
        } else {
            let intersects = |&o: &u32| hits(&self.tris[o as usize]);
            if self.wide.iter().any(intersects) {
                return false;
            }
            for x in x0..=x1 {
                for y in y0..=y1 {
                    if self.cells.get(&(x, y)).is_some_and(|c| c.iter().any(intersects)) {
                        return false;
                    }
                }
            }
            for x in x0..=x1 {
                for y in y0..=y1 {
                    self.cells.entry((x, y)).or_default().push(id);
                }
            }
        }
        self.tris.push(t);
        true
    }
}

fn cell_size(m: &Mesh, tris: &[u32]) -> f64 {
    let a: f64 = tris.iter().map(|&t| m.area[t as usize]).sum();
    (a / tris.len() as f64).sqrt() * 2.0
}

/// In a finished strip all the triangles are known. Sweep across narrow
/// horizontal bands so a face leaves consideration as soon as its right
/// edge is behind the next face. Use the incremental grid for sparse strips.
fn strip_overlap(m: &Mesh, c: &Chart, cell: f64) -> Option<bool> {
    struct Span {
        lo: DVec2,
        hi: DVec2,
        index: usize,
    }
    let mut spans = Vec::with_capacity(c.tris.len());
    let (mut bottom, mut top) = (f64::INFINITY, f64::NEG_INFINITY);
    for (index, (&ti, uv)) in c.tris.iter().zip(&c.uv).enumerate() {
        let [a, b, d] = uv.map(DVec2::from);
        let area2 = (b - a).perp_dot(d - a).abs();
        let area = m.area[ti as usize];
        if area > 0.0 && area2 <= area * 1e-4 {
            return Some(true);
        }
        if area2 > 1e-18 {
            let (lo, hi) = (a.min(b).min(d), a.max(b).max(d));
            if hi.y - lo.y > 32.0 * cell {
                return None;
            }
            bottom = bottom.min(lo.y);
            top = top.max(hi.y);
            spans.push(Span { lo, hi, index });
        }
    }
    let row = |v: f64| ((v - bottom) / cell) as usize;
    let last = row(top);
    if last > spans.len() {
        return None;
    }
    spans.sort_unstable_by(|a, b| a.lo.x.total_cmp(&b.lo.x));
    let mut rows = vec![Vec::<usize>::new(); last + 1];
    for (i, s) in spans.iter().enumerate() {
        let first = row(s.lo.y);
        for y in first..=row(s.hi.y) {
            let active = &mut rows[y];
            let mut j = 0;
            while j < active.len() {
                let other = &spans[active[j]];
                if other.hi.x <= s.lo.x {
                    active.swap_remove(j);
                    continue;
                }
                // Compare only in the first common row, excluding shared borders.
                if s.lo.y < other.hi.y && other.lo.y < s.hi.y && y == first.max(row(other.lo.y))
                    && overlap(&c.uv[s.index].map(DVec2::from), &c.uv[other.index].map(DVec2::from))
                {
                    return Some(true);
                }
                j += 1;
            }
            active.push(i);
        }
    }
    Some(false)
}

fn covers_itself(m: &Mesh, c: &Chart) -> bool {
    let cell = cell_size(m, &c.tris).max(1e-4);
    if c.tris.len() >= 512 {
        if let Some(found) = strip_overlap(m, c, cell) {
            return found;
        }
    }
    let mut g = Grid::new(cell);
    c.tris.iter().zip(&c.uv).any(|(&ti, t)| {
        let t = t.map(|p| DVec2::new(p[0], p[1]));
        let area2 = (t[1] - t[0]).perp_dot(t[2] - t[0]).abs();
        (m.area[ti as usize] > 0.0 && area2 <= m.area[ti as usize] * 1e-4)
            || (area2 > 1e-18 && !g.add(t))
    })
}

/// Lays triangles flat one edge at a time; nothing is stretched.
fn unfold(m: &Mesh, tris: &[u32], cos_sharp: f64, out: &mut Vec<Chart>) {
    let mut free: HashMap<u32, bool> = tris.iter().map(|&t| (t, true)).collect();
    let mut order: Vec<u32> = tris.to_vec();
    order.sort_by(|&a, &b| m.area[b as usize].total_cmp(&m.area[a as usize]).then(a.cmp(&b)));
    let cell = cell_size(m, tris);
    for seed in order {
        if !free[&seed] {
            continue;
        }
        free.insert(seed, false);
        let p = m.weld[seed as usize].map(|i| m.pts[i as usize]);
        let x = (p[1] - p[0]).normalize_or_zero();
        let y = m.nor[seed as usize].cross(x);
        let first = p.map(|q| DVec2::new((q - p[0]).dot(x), (q - p[0]).dot(y)));
        let mut grid = Grid::new(cell);
        grid.add(first);
        let mut c = Chart { tris: vec![seed], uv: vec![first.map(|v| [v.x, v.y])], size: [0.0; 2] };
        let mut queue = VecDeque::from([(seed, first)]);
        while let Some((t, at)) = queue.pop_front() {
            for k in 0..3 {
                let n = m.adj[t as usize][k];
                if n == NONE || free.get(&n) != Some(&true) || m.nor[t as usize].dot(m.nor[n as usize]) < cos_sharp {
                    continue;
                }
                let (w, nw) = (m.weld[t as usize], m.weld[n as usize]);
                let (a, b) = (w[k], w[(k + 1) % 3]);
                // the neighbor runs the shared edge the other way round
                let Some(j) = (0..3).find(|&j| nw[j] == b && nw[(j + 1) % 3] == a) else { continue };
                let (pa, pb) = (m.pts[b as usize], m.pts[a as usize]);
                let pc = m.pts[nw[(j + 2) % 3] as usize];
                let (qa, qb) = (at[(k + 1) % 3], at[k]);
                let e = (pb - pa).normalize_or_zero();
                let along = (pc - pa).dot(e);
                let off = ((pc - pa) - e * along).length();
                let d = (qb - qa).normalize_or_zero();
                let qc = qa + d * along + DVec2::new(-d.y, d.x) * off;
                let mut new = [DVec2::ZERO; 3];
                new[j] = qa;
                new[(j + 1) % 3] = qb;
                new[(j + 2) % 3] = qc;
                if !grid.add(new) {
                    continue;
                }
                free.insert(n, false);
                c.tris.push(n);
                c.uv.push(new.map(|v| [v.x, v.y]));
                queue.push_back((n, new));
            }
        }
        out.push(c);
    }
}

fn eigenvectors(mut a: [[f64; 3]; 3]) -> [DVec3; 3] {
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..24 {
        let (mut p, mut q) = (0, 1);
        for (i, j) in [(0, 2), (1, 2)] {
            if a[i][j].abs() > a[p][q].abs() {
                (p, q) = (i, j);
            }
        }
        if a[p][q].abs() < 1e-14 {
            break;
        }
        let th = 0.5 * (2.0 * a[p][q]).atan2(a[q][q] - a[p][p]);
        let (s, c) = th.sin_cos();
        for k in 0..3 {
            let (x, y) = (a[k][p], a[k][q]);
            (a[k][p], a[k][q]) = (c * x - s * y, s * x + c * y);
        }
        for k in 0..3 {
            let (x, y) = (a[p][k], a[q][k]);
            (a[p][k], a[q][k]) = (c * x - s * y, s * x + c * y);
            let (x, y) = (v[k][p], v[k][q]);
            (v[k][p], v[k][q]) = (c * x - s * y, s * x + c * y);
        }
    }
    [0, 1, 2].map(|i| DVec3::new(v[0][i], v[1][i], v[2][i]))
}

/// The axis the region is spun around, if it is spun at all.
fn spin_axis(m: &Mesh, tris: &[u32]) -> Option<(DVec3, DVec3)> {
    let mut cov = [[0.0; 3]; 3];
    let (mut mid, mut total) = (DVec3::ZERO, 0.0);
    // Reuse the same contiguous set of faces for all six trial axes.
    let mut faces = Vec::with_capacity(tris.len());
    for &t in tris {
        let (n, a) = (m.nor[t as usize].to_array(), m.area[t as usize]);
        for i in 0..3 {
            for j in 0..3 {
                cov[i][j] += a * n[i] * n[j];
            }
        }
        let sum = m.weld[t as usize].iter().map(|&i| m.pts[i as usize]).sum::<DVec3>();
        mid += a * sum / 3.0;
        faces.push((sum / 3.0, m.nor[t as usize], a));
        total += a;
    }
    mid /= total.max(1e-12);
    let mut best: Option<(f64, DVec3, DVec3)> = None;
    for axis in [DVec3::X, DVec3::Y, DVec3::Z].into_iter().chain(eigenvectors(cov)) {
        let axis = axis.normalize_or_zero();
        let (u, v) = basis(axis);
        // every normal line meets the axis: (n x a) . (c - o) = 0, two unknowns across the axis
        let (mut s, mut r) = ([0.0f64; 3], [0.0f64; 2]);
        for &(c, normal, a) in &faces {
            let g = normal.cross(axis);
            let (x, y, z) = (g.dot(u), g.dot(v), g.dot(c - mid));
            s[0] += a * x * x;
            s[1] += a * x * y;
            s[2] += a * y * y;
            r[0] += a * x * z;
            r[1] += a * y * z;
        }
        let ridge = 1e-6 * total;
        let (a, b, d) = (s[0] + ridge, s[1], s[2] + ridge);
        let det = a * d - b * b;
        let o = mid + u * ((d * r[0] - b * r[1]) / det) + v * ((a * r[1] - b * r[0]) / det);
        let mut err = 0.0;
        for &(c, normal, a) in &faces {
            let out = (c - o) - axis * (c - o).dot(axis);
            let tangent = axis.cross(out).normalize_or_zero();
            err += a * normal.dot(tangent).powi(2);
        }
        err /= total.max(1e-12);
        if best.is_none_or(|b| err < b.0 - 1e-9) {
            best = Some((err, axis, o));
            // The residual is a sum of squares. No later candidate can
            // improve by more than the tie tolerance once we are below it.
            if err <= 1e-9 {
                break;
            }
        }
    }
    best.filter(|b| b.0 < 0.004).map(|b| (b.1, b.2))
}

fn wrap(a: f64) -> f64 {
    let t = std::f64::consts::TAU;
    a - t * (a / t).round()
}

fn spun(m: &Mesh, tris: &[u32], axis: DVec3, o: DVec3, pending: &mut [bool], cos_sharp: f64, out: &mut Vec<Chart>) {
    const CAP: f64 = 0.8;
    let cap = |t: u32| {
        let d = m.nor[t as usize].dot(axis);
        if d > CAP { 1 } else if d < -CAP { -1 } else { 0 }
    };
    // seams go underneath, or at the back of upright parts
    let hidden = if axis.y.abs() < 0.7 { -DVec3::Y } else { -DVec3::Z };
    let e1 = (hidden - axis * hidden.dot(axis)).normalize_or_zero();
    let e2 = axis.cross(e1);
    let project = |p: DVec3| {
        let d = p - o;
        let h = d.dot(axis);
        let across = d - axis * h;
        (across.length(), h, across.dot(e2).atan2(across.dot(e1)))
    };
    // Repeated corners of a large spun surface use the same projection.
    // A small region in a larger mesh must not scan every unrelated vertex.
    let projected = (tris.len() >= 128 && m.pts.len() <= 2 * tris.len())
        .then(|| m.pts.iter().copied().map(project).collect::<Vec<_>>());
    let polar = |i: u32| match &projected {
        Some(coords) => coords[i as usize],
        None => project(m.pts[i as usize]),
    };
    for g in groups(m, tris, pending, |a, b| cap(a) == cap(b)) {
        let side = cap(g[0]);
        if side != 0 {
            out.push(planar(m, g, axis * side as f64));
            continue;
        }
        // distance along the profile (scale-adaptive so sub-millimeter spun parts never collapse)
        let (mut r_min, mut r_max, mut h_min, mut h_max) =
            (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for &t in &g {
            for i in m.weld[t as usize] {
                let (r, h, _) = polar(i);
                (r_min, r_max) = (r_min.min(r), r_max.max(r));
                (h_min, h_max) = (h_min.min(h), h_max.max(h));
            }
        }
        let span = (r_max - r_min).hypot(h_max - h_min).max(1e-9);
        let grid_scale = (4000.0 / span).clamp(2000.0, 2e8);
        let tick = (span * 1e-7).max(1e-12);
        let key = |i: u32| {
            let (r, h, _) = polar(i);
            (((r - r_min) * grid_scale).round() as i64, ((h - h_min) * grid_scale).round() as i64)
        };
        let mut links: HashMap<(i64, i64), Vec<(i64, i64)>> = HashMap::default();
        for &t in &g {
            let w = m.weld[t as usize];
            for k in 0..3 {
                let (a, b) = (key(w[k]), key(w[(k + 1) % 3]));
                if a == b {
                    // Even an isolated key can be the lowest point of the profile.
                    links.entry(a).or_default();
                    continue;
                }
                // A ring repeats the same link at every step around the axis.
                // Limit the duplicate search for irregular, high-valence hubs.
                for (from, to) in [(a, b), (b, a)] {
                    let neighbors = links.entry(from).or_default();
                    if neighbors.len() > 8 || !neighbors.contains(&to) {
                        neighbors.push(to);
                    }
                }
            }
        }
        let start = *links.keys().min_by_key(|k| (k.1, k.0)).unwrap_or(&(0, 0));
        let len = |a: (i64, i64), b: (i64, i64)| {
            (((a.0 - b.0) as f64).hypot((a.1 - b.1) as f64) / (grid_scale * tick)).round() as u64
        };
        let mut dist: HashMap<(i64, i64), u64> = HashMap::from_iter([(start, 0)]);
        let mut heap = std::collections::BinaryHeap::from([std::cmp::Reverse((0u64, start))]);
        while let Some(std::cmp::Reverse((d, a))) = heap.pop() {
            if d > dist[&a] {
                continue;
            }
            for &b in links.get(&a).map_or(&[][..], |v| v) {
                let nd = d + len(a, b);
                if dist.get(&b).is_none_or(|&x| nd < x) {
                    dist.insert(b, nd);
                    heap.push(std::cmp::Reverse((nd, b)));
                }
            }
        }
        let radius = |t: u32| m.weld[t as usize].iter().map(|&i| polar(i).0).sum::<f64>() / 3.0;
        let low = g.iter().map(|&t| radius(t)).fold(f64::INFINITY, f64::min).max(span * 1e-3).max(1e-9);
        let band = |t: u32| ((radius(t).max(low) / low).ln() / 1.3f64.ln() + 1e-6).floor() as i64;
        for part in groups(m, &g, pending, |a, b| band(a) == band(b)) {
            let (mut r, mut a) = (0.0, 0.0);
            let mut angles = Vec::with_capacity(3 * part.len());
            for &t in &part {
                r += radius(t) * m.area[t as usize];
                a += m.area[t as usize];
                angles.extend(m.weld[t as usize].map(|i| polar(i).2));
            }
            r /= a.max(1e-18);
            // a part that does not go all the way round is cut in its gap
            angles.sort_unstable_by(f64::total_cmp);
            let tau = std::f64::consts::TAU;
            let (mut gap, mut cut) = (angles[0] + tau - angles[angles.len() - 1], angles[0]);
            for w in angles.windows(2) {
                if w[1] - w[0] > gap {
                    (gap, cut) = (w[1] - w[0], w[1]);
                }
            }
            if gap < 0.6 {
                cut = 0.0;
            }
            let uv = part
                .iter()
                .map(|&t| {
                    let p = m.weld[t as usize].map(|i| polar(i));
                    let mean = (p.iter().map(|q| q.2.sin()).sum::<f64>()).atan2(p.iter().map(|q| q.2.cos()).sum::<f64>());
                    let base = (mean - cut + 1e-7).rem_euclid(tau);
                    let w = m.weld[t as usize];
                    [0, 1, 2].map(|k| {
                        let v = dist.get(&key(w[k])).copied().unwrap_or(0) as f64 * tick;
                        [(base + wrap(p[k].2 - mean)) * r, v]
                    })
                })
                .collect();
            let c = Chart { tris: part, uv, size: [0.0; 2] };
            if covers_itself(m, &c) {
                unfold(m, &c.tris, cos_sharp, out);
            } else {
                out.push(c);
            }
        }
    }
}

fn hull(mut p: Vec<DVec2>) -> Vec<DVec2> {
    p.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let mut h: Vec<DVec2> = Vec::new();
    for pass in 0..2 {
        let start = h.len();
        for i in 0..p.len() {
            let q = if pass == 0 { p[i] } else { p[p.len() - 1 - i] };
            while h.len() >= start + 2 && (h[h.len() - 1] - h[h.len() - 2]).perp_dot(q - h[h.len() - 2]) <= 0.0 {
                h.pop();
            }
            h.push(q);
        }
        h.pop();
    }
    h
}

/// Turns the chart to its smallest box, long side along u, corner at zero.
fn settle(c: &mut Chart) {
    let pts: Vec<DVec2> = c.uv.iter().flatten().map(|p| DVec2::new(p[0], p[1])).collect();
    let h = hull(pts);
    let span = |d: DVec2| {
        let n = DVec2::new(-d.y, d.x);
        let mut lo = DVec2::splat(f64::INFINITY);
        let mut hi = -lo;
        for &q in &h {
            let v = DVec2::new(q.dot(d), q.dot(n));
            (lo, hi) = (lo.min(v), hi.max(v));
        }
        (lo, hi)
    };
    let mut best = (f64::INFINITY, DVec2::X);
    for i in 0..h.len() {
        let d = (h[(i + 1) % h.len()] - h[i]).normalize_or_zero();
        if d == DVec2::ZERO {
            continue;
        }
        let (lo, hi) = span(d);
        let area = (hi.x - lo.x) * (hi.y - lo.y);
        if area < best.0 - 1e-12 {
            best = (area, d);
        }
    }
    let mut d = best.1;
    let (lo, hi) = span(d);
    if hi.y - lo.y > hi.x - lo.x {
        d = DVec2::new(-d.y, d.x);
    }
    let (lo, hi) = span(d);
    let n = DVec2::new(-d.y, d.x);
    for p in c.uv.iter_mut().flatten() {
        let q = DVec2::new(p[0], p[1]);
        *p = [q.dot(d) - lo.x, q.dot(n) - lo.y];
    }
    c.size = if h.is_empty() { [0.0; 2] } else { [hi.x - lo.x, hi.y - lo.y] };
}

/// A large chart that leaves most of its box empty (a frame, a wide ring) is halved until its pieces
/// pack well.
fn tighten(mut c: Chart, depth: u32, out: &mut Vec<Chart>) {
    let area: f64 = c
        .uv
        .iter()
        .map(|t| (DVec2::from(t[1]) - DVec2::from(t[0])).perp_dot(DVec2::from(t[2]) - DVec2::from(t[0])).abs() * 0.5)
        .sum();
    let boxed = c.size[0] * c.size[1];
    if depth < 5 && c.tris.len() > 1 && boxed > 1.0 && area < boxed * 0.25 {
        let middle = |t: &[[f64; 2]; 3]| (t[0][0] + t[1][0] + t[2][0]) / 3.0;
        let mut order: Vec<usize> = (0..c.tris.len()).collect();
        order.sort_by(|&a, &b| middle(&c.uv[a]).total_cmp(&middle(&c.uv[b])).then(a.cmp(&b)));
        let (low, high) = order.split_at(order.len() / 2);
        for half in [low, high] {
            let mut part = Chart {
                tris: half.iter().map(|&i| c.tris[i]).collect(),
                uv: half.iter().map(|&i| c.uv[i]).collect(),
                size: [0.0; 2],
            };
            settle(&mut part);
            tighten(part, depth + 1, out);
        }
    } else {
        c.tris.shrink_to_fit();
        out.push(c);
    }
}

/// Cuts a mesh into charts. Deterministic. Triangles without area are left out.
pub fn charts(positions: &[[f32; 3]], indices: &[[u32; 3]], opt: &ChartOptions) -> Vec<Chart> {
    let m = prepare(positions, indices);
    let cos_sharp = opt.sharp_deg.clamp(1.0, 89.0).to_radians().cos();
    let cos_flat = 30f64.to_radians().cos();
    let mut pending = vec![false; m.weld.len()];
    let all: Vec<u32> = (0..m.weld.len() as u32).filter(|&t| m.area[t as usize] > 0.0).collect();
    let mut out = Vec::new();
    let smooth = |a: u32, b: u32| m.nor[a as usize].dot(m.nor[b as usize]) >= cos_sharp;
    for region in groups(&m, &all, &mut pending, smooth) {
        let n = region.iter().map(|&t| m.nor[t as usize] * m.area[t as usize]).sum::<DVec3>().normalize_or_zero();
        if n != DVec3::ZERO && region.iter().all(|&t| m.nor[t as usize].dot(n) >= cos_flat) {
            out.push(planar(&m, region, n));
        } else if let Some((axis, o)) = spin_axis(&m, &region) {
            spun(&m, &region, axis, o, &mut pending, cos_sharp, &mut out);
        } else {
            unfold(&m, &region, cos_sharp, &mut out);
        }
    }
    out.iter_mut().for_each(settle);
    let mut packed = Vec::with_capacity(out.len());
    for c in out {
        tighten(c, 0, &mut packed);
    }
    packed
}

/// Stretch and seam length of `charts` for this mesh.
pub fn quality(positions: &[[f32; 3]], indices: &[[u32; 3]], charts: &[Chart]) -> Quality {
    let m = prepare(positions, indices);
    let mut at = vec![(NONE, 0u32); m.weld.len()];
    for (c, chart) in charts.iter().enumerate() {
        for (i, &t) in chart.tris.iter().enumerate() {
            at[t as usize] = (c as u32, i as u32);
        }
    }
    let mut each: Vec<(f64, f64)> = Vec::new();
    let mut seam_m = 0.0;
    for (t, w) in m.weld.iter().enumerate() {
        let (c, i) = at[t];
        if c == NONE {
            continue;
        }
        let uv = charts[c as usize].uv[i as usize].map(|p| DVec2::new(p[0], p[1]));
        let [a, b, d] = w.map(|k| m.pts[k as usize]);
        let x = (b - a).normalize_or_zero();
        let y = m.nor[t].cross(x);
        let (p1, p2) = (DVec2::new((b - a).dot(x), 0.0), DVec2::new((d - a).dot(x), (d - a).dot(y)));
        let det = p1.x * p2.y;
        if det.abs() > 1e-12 {
            // columns of the map from the flat 3D triangle to uv
            let (q1, q2) = (uv[1] - uv[0], uv[2] - uv[0]);
            let ju = q1 / p1.x;
            let jv = (q2 - ju * p2.x) / p2.y;
            let (e, f, g) = (ju.dot(ju), ju.dot(jv), jv.dot(jv));
            let root = ((e - g) * (e - g) + 4.0 * f * f).sqrt();
            let (s1, s2) = (((e + g + root) / 2.0).sqrt(), ((e + g - root) / 2.0).max(0.0).sqrt());
            each.push((s1.max(1.0 / s2.max(1e-3)), m.area[t]));
        }
        for k in 0..3 {
            let n = m.adj[t][k];
            if n == NONE || (n as usize) < t {
                continue;
            }
            let (nc, ni) = at[n as usize];
            let (va, vb) = (w[k], w[(k + 1) % 3]);
            let joined = nc == c && {
                let other = &charts[c as usize].uv[ni as usize];
                [(va, k), (vb, (k + 1) % 3)].iter().all(|&(v, here)| {
                    (0..3).any(|j| m.weld[n as usize][j] == v && DVec2::from(other[j]).distance(uv[here]) < 1e-5)
                })
            };
            if !joined {
                seam_m += m.pts[va as usize].distance(m.pts[vb as usize]);
            }
        }
    }
    each.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total: f64 = each.iter().map(|e| e.1).sum::<f64>().max(1e-12);
    let stretch_mean = each.iter().map(|e| e.0 * e.1).sum::<f64>() / total;
    let mut run = 0.0;
    let stretch_p99 = each
        .iter()
        .find(|e| {
            run += e.1;
            run >= total * 0.99
        })
        .map_or(1.0, |e| e.0);
    Quality { stretch_mean, stretch_p99, seam_m }
}

/// Where a box landed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spot {
    pub sheet: u32,
    pub x: u32,
    pub y: u32,
    /// Stored a quarter turn round: the box covers h x w.
    pub turned: bool,
}

/// Places `boxes` (w, h in pixels) on at most `sheets` square sheets so that any two boxes are at
/// least `pad` pixels apart and `pad / 2` from the border. None when they do not fit.
pub fn pack(boxes: &[[u32; 2]], size: u32, sheets: u32, pad: u32) -> Option<Vec<Spot>> {
    pack_impl(boxes, size, sheets, pad, true)
}

/// Pack already baked islands. A quarter turn would change the tangent frame.
pub fn pack_unturned(boxes: &[[u32; 2]], size: u32) -> Option<Vec<Spot>> {
    pack_impl(boxes, size, 1, 0, false)
}

fn pack_impl(boxes: &[[u32; 2]], size: u32, sheets: u32, pad: u32, rotate: bool) -> Option<Vec<Spot>> {
    if boxes.is_empty() {
        return Some(Vec::new());
    }
    if sheets == 0 || size == 0 {
        return None;
    }
    let edge = pad / 2;
    let room = size.checked_sub(edge.checked_mul(2)?)?.checked_add(pad)?;
    let (mut min_short, mut min_area) = (u32::MAX, u64::MAX);
    for &[w, h] in boxes {
        if w == 0 || h == 0 {
            return None;
        }
        let (pw, ph) = (w.checked_add(pad)?, h.checked_add(pad)?);
        if pw > room || ph > room {
            return None;
        }
        min_short = min_short.min(pw.min(ph));
        min_area = min_area.min(pw as u64 * ph as u64);
    }
    let keep_hole = |gw: u32, gh: u32| gw.min(gh) >= min_short && (gw as u64 * gh as u64) >= min_area;
    let mut order: Vec<usize> = (0..boxes.len()).collect();
    let flat = |i: usize| {
        let [w, h] = boxes[i];
        (w.min(h), w.max(h))
    };
    order.sort_by(|&a, &b| flat(b).cmp(&flat(a)).then(a.cmp(&b)));
    // skylines of (x, y, width)
    let mut lines: Vec<Vec<(u32, u32, u32)>> = Vec::new();
    let mut out = vec![Spot::default(); boxes.len()];
    // gaps left under boxes that bridge a step of the skyline: (sheet, x, y, width, height)
    let mut holes: Vec<(usize, u32, u32, u32, u32)> = Vec::new();
    for i in order {
        let [w, h] = boxes[i];
        let (pw, ph) = (w + pad, h + pad);
        // the smallest gap that takes the box, either way up
        let gap = holes
            .iter()
            .enumerate()
            .flat_map(|(k, g)| [(k, pw, ph, false), (k, ph, pw, true)].into_iter()
                .filter(|c| (rotate || !c.3) && c.1 <= g.3 && c.2 <= g.4))
            .min_by_key(|c| (holes[c.0].3 as u64 * holes[c.0].4 as u64, c.0, c.3));
        if let Some((k, bw, bh, turned)) = gap {
            let (n, x, y, gw, gh) = holes.swap_remove(k);
            out[i] = Spot { sheet: n as u32, x: x + edge, y: y + edge, turned };
            if gw > bw && keep_hole(gw - bw, bh) {
                holes.push((n, x + bw, y, gw - bw, bh));
            }
            if gh > bh && keep_hole(gw, gh - bh) {
                holes.push((n, x, y + bh, gw, gh - bh));
            }
            continue;
        }
        let ways = if pw == ph { [(pw, ph, false); 2] } else { [(pw, ph, false), (ph, pw, true)] };
        let way_count = if pw == ph { 1 } else { 2 };
        let fit = |line: &[(u32, u32, u32)]| {
            let mut best: Option<(u32, u32, usize, u32, u32, bool)> = None;
            for &(bw, bh, turned) in &ways[..way_count] {
                if bw > room || (!rotate && turned) {
                    continue;
                }
                for s in 0..line.len() {
                    let x = line[s].0;
                    if bw > room - x {
                        break;
                    }
                    if best.is_some_and(|b| line[s].1.saturating_add(bh) > b.0) {
                        continue;
                    }
                    let (mut y, mut k) = (0, s);
                    let x_end = x + bw;
                    while k < line.len() && line[k].0 < x_end {
                        y = y.max(line[k].1);
                        k += 1;
                    }
                    if bh <= room - y && best.is_none_or(|b| (y + bh, x) < (b.0, b.1)) {
                        best = Some((y + bh, x, s, bw, bh, turned));
                        if y == 0 {
                            break;
                        }
                    }
                }
            }
            best
        };
        let mut found = lines.iter().enumerate().find_map(|(n, l)| fit(l).map(|f| (n, f)));
        if found.is_none() && (lines.len() as u32) < sheets {
            lines.push(vec![(0, 0, room)]);
            found = fit(&lines[lines.len() - 1]).map(|f| (lines.len() - 1, f));
        }
        let (n, (top, x, s, bw, bh, turned)) = found?;
        out[i] = Spot { sheet: n as u32, x: x + edge, y: top - bh + edge, turned };
        let line = &mut lines[n];
        for l in line[s..].iter().take_while(|l| l.0 < x + bw) {
            let (from, to) = (l.0.max(x), (l.0 + l.2).min(x + bw));
            if top - bh > l.1 && to > from && keep_hole(to - from, top - bh - l.1) {
                holes.push((n, from, l.1, to - from, top - bh - l.1));
            }
        }
        let k = s;
        while k < line.len() && line[k].0 + line[k].2 <= x + bw {
            line.remove(k);
        }
        if k < line.len() && line[k].0 < x + bw {
            let cut = x + bw - line[k].0;
            line[k].0 += cut;
            line[k].2 -= cut;
        }
        line.insert(s, (x, top, bw));
        let mut j = 0;
        while j + 1 < line.len() {
            if line[j].1 == line[j + 1].1 {
                line[j].2 += line[j + 1].2;
                line.remove(j + 1);
            } else {
                j += 1;
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod strip_tests {
    use super::*;

    #[test]
    fn a_group_cannot_cross_an_omitted_neighbor_or_keep_a_previous_call_alive() {
        let m = prepare(
            &[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [1., 1., 0.], [2., 1., 0.]],
            &[[0, 1, 2], [1, 3, 2], [1, 4, 3]],
        );
        let mut pending = vec![false; 3];
        for (set, expected) in [
            (&[2, 1, 0][..], vec![vec![2, 1, 0]]),
            (&[2, 0], vec![vec![2], vec![0]]),
            (&[1], vec![vec![1]]),
        ] {
            assert_eq!(groups(&m, set, &mut pending, |_, _| true), expected);
            assert!(!pending.contains(&true));
        }
    }

    #[test]
    fn a_long_strip_distinguishes_shared_edges_from_interior_contacts() {
        let mut m = prepare(&[], &[]);
        let mut uv = Vec::new();
        for i in -256..256 {
            let x = i as f64;
            let (a, b, c, d) = ([x, -1.5], [x + 1., -1.5], [x + 1., 2.5], [x, 2.5]);
            uv.extend([[a, b, c], [c, d, a]]);
        }
        m.area = vec![2.; uv.len()];
        let mut chart = Chart { tris: (0..uv.len() as u32).rev().collect(), uv, size: [0.; 2] };
        let check = |c: &Chart, expected| {
            let mut grid = Grid::new(0.5);
            let hit = c.uv.iter().any(|t| !grid.add(t.map(DVec2::from)));
            assert_eq!(hit, expected);
            assert_eq!(strip_overlap(&m, c, 0.5), Some(hit));
            assert_eq!(covers_itself(&m, c), expected);
        };
        check(&chart, false);
        chart.uv.reverse();
        check(&chart, false);
        chart.uv[0] = [[-10., 2.49], [-9., 2.49], [-9.5, 3.]];
        check(&chart, true);
        chart.uv[0] = [[-10., 2.5], [-9., 2.5], [-9.5, 3.]];
        check(&chart, false);
        chart.uv[0] = [[0., 0.]; 3];
        assert!(covers_itself(&m, &chart));
        chart.uv[0] = [[0., 0.], [1., 0.], [1., 40.]];
        assert_eq!(strip_overlap(&m, &chart, 0.5), None);
        assert!(covers_itself(&m, &chart));
    }
}

#[cfg(test)]
mod grid_tests {
    use super::*;

    #[test]
    fn find_overlaps_beyond_the_first_sixty_four_cells_in_both_orders() {
        for scale in [DVec2::ONE, DVec2::new(-1.0, 1.0)] {
            let wide = [[0., 0.], [200., 0.], [0., 20.]].map(|v| DVec2::from(v) * scale);
            let tip = [[170., 1.], [171., 1.], [170., 2.]].map(|v| DVec2::from(v) * scale);
            let start = [[3., 1.], [4., 1.], [3., 2.]].map(|v| DVec2::from(v) * scale);
            for small in [start, tip] {
                assert!(overlap(&wide, &small));
                for [a, b] in [[wide, small], [small, wide]] {
                    let mut grid = Grid::new(1.);
                    assert!(grid.add(a));
                    assert!(!grid.add(b), "accepted overlapping triangle {b:?} after {a:?}");
                }
            }
        }
    }

    #[test]
    fn grid_matches_pairwise_overlap_with_outsize_triangles_and_touching_edges() {
        let mut grid = Grid::new(0.5);
        let mut accepted = Vec::new();
        for i in 0..256 {
            let a = DVec2::new((i * 13 % 89) as f64 - 44., (i * 23 % 73) as f64 - 36.);
            let u = if i % 13 == 0 { 60.0 } else { 1. };
            let v = if i % 17 == 0 { 75.0 } else { 1. };
            let (b, c) = (a + DVec2::X * u, a + DVec2::Y * v);
            for t in [[a, b, c], [b, b + c - a, c]] {
                let keep = !accepted.iter().any(|other| overlap(other, &t));
                assert_eq!(grid.add(t), keep, "mismatch at {t:?}");
                if keep {
                    accepted.push(t);
                }
            }
        }
    }
}
