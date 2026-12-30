//! Texels where they are seen: which islands no eye can reach, and where to cut a strip so long that
//! it alone sets the scale of the sheet.
use super::{ChartProjection, FastHashMap};
use glam::DVec3;
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The bit of a material slot that says a face gets half the texels: the tenth face mark.
pub const HALF_SLOT: u16 = 1 << 15;
const RAYS: usize = 128;

struct Node {
    lo: DVec3,
    hi: DVec3,
    /// Leaf: first triangle and count. Inner: first of two children and 0.
    from: u32,
    count: u32,
}

/// What can hide a face: the triangles of the same mesh, which never move against each other.
pub(super) struct Walls {
    tris: Vec<[DVec3; 3]>,
    nodes: Vec<Node>,
    rays: Vec<DVec3>,
    lift: f64,
    step: f64,
}

fn at(p: [f32; 3]) -> DVec3 {
    DVec3::from_array(p.map(f64::from))
}

fn split(nodes: &mut Vec<Node>, node: usize, t: &mut [[DVec3; 3]], base: usize) {
    let (lo, hi) = t.iter().flatten().fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |(a, b), p| (a.min(*p), b.max(*p)));
    nodes[node] = Node { lo, hi, from: base as u32, count: t.len() as u32 };
    if t.len() <= 4 {
        return;
    }
    let size = hi - lo;
    let k = if size.x >= size.y && size.x >= size.z { 0 } else if size.y >= size.z { 1 } else { 2 };
    let half = t.len() / 2;
    let mid = |t: &[DVec3; 3]| t[0][k] + t[1][k] + t[2][k];
    t.select_nth_unstable_by(half, |a, b| mid(a).total_cmp(&mid(b)));
    let first = nodes.len();
    nodes.push(Node { lo, hi, from: 0, count: 0 });
    nodes.push(Node { lo, hi, from: 0, count: 0 });
    nodes[node] = Node { lo, hi, from: first as u32, count: 0 };
    let (a, b) = t.split_at_mut(half);
    split(nodes, first, a, base);
    split(nodes, first + 1, b, base + half);
}

impl Walls {
    pub(super) fn new(positions: &[[f32; 3]], indices: &[[u32; 3]]) -> Walls {
        let mut tris: Vec<[DVec3; 3]> = indices.iter().map(|t| t.map(|i| at(positions[i as usize]))).collect();
        let mut nodes = vec![Node { lo: DVec3::ZERO, hi: DVec3::ZERO, from: 0, count: 0 }];
        split(&mut nodes, 0, &mut tris, 0);
        let diag = (nodes[0].hi - nodes[0].lo).length().max(1e-4);
        // spread the same way each run
        let rays = (0..RAYS)
            .map(|i| {
                let y = 1.0 - 2.0 * (i as f64 + 0.5) / RAYS as f64;
                let r = (1.0 - y * y).sqrt();
                let a = i as f64 * 2.399963229728653;
                DVec3::new(r * a.cos(), y, r * a.sin())
            })
            .collect();
        Walls { tris, nodes, rays, lift: 1e-6 + 1e-6 * diag, step: (diag / 150.0).max(0.002) }
    }

    fn blocked(&self, o: DVec3, d: DVec3) -> bool {
        let inv = d.recip();
        let mut stack = [0u32; 64];
        let mut top = 1;
        while top > 0 {
            top -= 1;
            let n = &self.nodes[stack[top] as usize];
            let (a, b) = ((n.lo - o) * inv, (n.hi - o) * inv);
            let near = a.min(b).max_element().max(0.0);
            let far = a.max(b).min_element();
            if near > far + 1e-9 {
                continue;
            }
            if n.count == 0 {
                stack[top] = n.from;
                stack[top + 1] = n.from + 1;
                top += 2;
                continue;
            }
            for &[a, b, c] in &self.tris[n.from as usize..(n.from + n.count) as usize] {
                let (e1, e2, s) = (b - a, c - a, o - a);
                let h = d.cross(e2);
                let det = e1.dot(h);
                if det.abs() < 1e-18 {
                    continue;
                }
                let u = s.dot(h) / det;
                let q = s.cross(e1);
                let v = d.dot(q) / det;
                // a hair wide, so that no ray slips between two triangles that share an edge
                if u >= -1e-7 && v >= -1e-7 && u + v <= 1.0 + 2e-7 && e2.dot(q) / det > 0.0 {
                    return true;
                }
            }
        }
        false
    }

    /// Whether any way out of the model is open from this point on a face that looks along `n`.
    fn open(&self, p: DVec3, n: DVec3) -> bool {
        let o = p + n * self.lift;
        self.rays.iter().any(|&d| d.dot(n) > 0.02 && !self.blocked(o, d))
    }

    /// The share of ways out that are open.
    fn exposure(&self, p: DVec3, n: DVec3) -> f64 {
        let o = p + n * self.lift;
        let (mut all, mut free) = (0, 0);
        for &d in self.rays.iter().step_by(2).filter(|d| d.dot(n) > 0.02) {
            all += 1;
            free += usize::from(!self.blocked(o, d));
        }
        free as f64 / all.max(1) as f64
    }

    /// True only when no sample of the triangle has any way out. In doubt, seen.
    pub(super) fn hidden(&self, [a, b, c]: [DVec3; 3]) -> bool {
        let n = (b - a).cross(c - a).normalize_or_zero();
        if n == DVec3::ZERO {
            return true;
        }
        let long = (b - a).length().max((c - b).length()).max((a - c).length());
        let cuts = (long / self.step).ceil().clamp(1.0, 64.0) as usize;
        let spot = |u: f64, v: f64| a + (b - a) * u + (c - a) * v;
        // near the corners first: a face half covered shows there
        if [(0.01, 0.01), (0.98, 0.01), (0.01, 0.98)].iter().any(|&(u, v)| self.open(spot(u, v), n)) {
            return false;
        }
        let k = cuts as f64;
        (0..cuts).all(|i| {
            (0..cuts - i).all(|j| {
                let (i, j) = (i as f64, j as f64);
                !self.open(spot((i + 1.0 / 3.0) / k, (j + 1.0 / 3.0) / k), n)
                    && (i + j + 2.0 > k || !self.open(spot((i + 2.0 / 3.0) / k, (j + 2.0 / 3.0) / k), n))
            })
        })
    }
}

/// The mesh while it may still gain points on its own edges.
#[derive(Clone)]
pub(super) struct Mesh<'a> {
    pub positions: std::borrow::Cow<'a, [[f32; 3]]>,
    pub normals: std::borrow::Cow<'a, [[f32; 3]]>,
    pub indices: std::borrow::Cow<'a, [[u32; 3]]>,
    pub slots: std::borrow::Cow<'a, [u16]>,
    pub welded: Vec<usize>,
    pub next_welded: usize,
    /// Points on a cut: the two sides should be shaded alike there.
    pub seam: BTreeSet<u32>,
}

type Flat = HashMap<u32, [f64; 2]>;

fn flat(c: &ChartProjection) -> Flat {
    c.orig_verts.iter().copied().zip(c.local_uv_m.iter().copied()).collect()
}

/// The island of these triangles, laid out as `uv` says.
fn chart(mesh: &Mesh, tris: Vec<usize>, uv: &Flat, like: (bool, bool), settle: bool) -> ChartProjection {
    let (follow_u, half) = like;
    let mut local: FastHashMap<u32, u32> = FastHashMap::default();
    let (mut orig_verts, mut local_uv_m, mut area) = (Vec::new(), Vec::new(), 0.0);
    let local_tris: Vec<[u32; 3]> = tris
        .iter()
        .map(|&ti| {
            let t = mesh.indices[ti];
            let [a, b, c] = t.map(|i| at(mesh.positions[i as usize]));
            area += 0.5 * (b - a).cross(c - a).length();
            t.map(|vi| {
                *local.entry(vi).or_insert_with(|| {
                    orig_verts.push(vi);
                    local_uv_m.push(uv[&vi]);
                    orig_verts.len() as u32 - 1
                })
            })
        })
        .collect();
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    for p in &local_uv_m {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    if settle {
        for p in &mut local_uv_m {
            *p = [p[0] - lo[0], p[1] - lo[1]];
        }
    } else {
        lo = [0.0; 2];
    }
    ChartProjection {
        follow_u,
        half,
        tri_indices: tris,
        local_tris,
        orig_verts,
        local_uv_m,
        width_m: (hi[0] - lo[0]).max(1e-6),
        height_m: (hi[1] - lo[1]).max(1e-6),
        world_area_m2: area,
    }
}

/// Where to cut a long island in two: along edges it has near its middle, else across its faces;
/// of those places the one least open to view. Gives the axis and the place.
fn place(mesh: &Mesh, walls: &Walls, c: &ChartProjection) -> Option<(usize, f64)> {
    let k = usize::from(c.height_m > c.width_m);
    let long = c.width_m.max(c.height_m);
    let eps = long * 1e-6;
    let spans: Vec<(f64, f64)> = c
        .local_tris
        .iter()
        .map(|t| {
            let x = t.map(|i| c.local_uv_m[i as usize][k]);
            (x[0].min(x[1]).min(x[2]), x[0].max(x[1]).max(x[2]))
        })
        .collect();
    // how open to view the line across the island at `x` is
    let shown = |x: f64| {
        let crossed: Vec<usize> = (0..spans.len()).filter(|&i| spans[i].0 < x + eps && spans[i].1 > x - eps).collect();
        let every = (crossed.len() / 16).max(1);
        let (mut sum, mut n) = (0.0, 0);
        for &i in crossed.iter().step_by(every) {
            let t = c.local_tris[i];
            let p = t.map(|v| at(mesh.positions[c.orig_verts[v as usize] as usize]));
            let u = t.map(|v| c.local_uv_m[v as usize][k]);
            let mut ends = Vec::new();
            for e in 0..3 {
                let (i, j) = (e, (e + 1) % 3);
                if (u[i] - x) * (u[j] - x) <= 0.0 && (u[i] - u[j]).abs() > eps {
                    ends.push(p[i].lerp(p[j], (x - u[i]) / (u[j] - u[i])));
                }
            }
            if ends.len() >= 2 {
                let middle = (p[0] + p[1] + p[2]) / 3.0;
                let spot = ((ends[0] + ends[1]) * 0.5).lerp(middle, 0.02);
                sum += walls.exposure(spot, (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero());
                n += 1;
            }
        }
        sum / f64::from(n.max(1))
    };
    let clear = |x: f64| spans.iter().all(|s| s.1 <= x + eps || s.0 >= x - eps);
    let score = |x: f64| shown(x) + 0.2 * (x / long - 0.5).abs();
    let best = |list: Vec<f64>| {
        list.into_iter().map(|x| (score(x), x)).min_by(|a, b| a.0.total_cmp(&b.0))
    };
    let mut edges: Vec<f64> = c.local_uv_m.iter().map(|p| p[k]).filter(|&x| x > long * 0.35 && x < long * 0.65 && clear(x)).collect();
    edges.sort_unstable_by(f64::total_cmp);
    edges.dedup_by(|a, b| (*a - *b).abs() <= eps);
    let on_edge = best(edges);
    let across = best([0.5, 0.47, 0.53, 0.44, 0.56, 0.41, 0.59].map(|s| s * long).to_vec());
    match (on_edge, across) {
        // an edge that is there already is as good a place, unless it shows far more
        (Some(e), Some(a)) if e.0 <= a.0 + 0.1 => Some((k, e.1)),
        (_, Some(a)) => Some((k, a.1)),
        (e, None) => e.map(|e| (k, e.1)),
    }
}

/// Cuts island `ci` at `x` along axis `k`. New points lie on old edges, and every triangle on such an
/// edge is split with it, so the surface is what it was.
fn cut(mesh: &mut Mesh, charts: &mut Vec<ChartProjection>, ci: usize, k: usize, x: f64) -> bool {
    let c = &charts[ci];
    let eps = c.width_m.max(c.height_m) * 1e-6;
    let uv = flat(c);
    // welded edge -> share of the way from its lower end
    let mut edges: BTreeMap<(usize, usize), f64> = BTreeMap::new();
    for &ti in &c.tri_indices {
        let t = mesh.indices[ti];
        for e in 0..3 {
            let (mut i, mut j) = (t[e], t[(e + 1) % 3]);
            if mesh.welded[i as usize] > mesh.welded[j as usize] {
                std::mem::swap(&mut i, &mut j);
            }
            let (a, b) = (uv[&i][k], uv[&j][k]);
            if (a < x - eps && b > x + eps) || (b < x - eps && a > x + eps) {
                edges.entry((mesh.welded[i as usize], mesh.welded[j as usize])).or_insert((x - a) / (b - a));
            }
        }
    }
    if !edges.is_empty() {
        let mut owner = vec![usize::MAX; mesh.indices.len()];
        for (i, c) in charts.iter().enumerate() {
            for &ti in &c.tri_indices {
                owner[ti] = i;
            }
        }
        let welded_new: BTreeMap<(usize, usize), usize> =
            edges.keys().enumerate().map(|(n, &e)| (e, mesh.next_welded + n)).collect();
        mesh.next_welded += edges.len();
        let mut flats: BTreeMap<usize, Flat> = BTreeMap::new();
        let mut lists: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut made: HashMap<(u32, u32), u32> = HashMap::new();
        for ti in 0..mesh.indices.len() {
            let t = mesh.indices[ti];
            let w = t.map(|i| mesh.welded[i as usize]);
            let key = |e: usize| {
                let (a, b) = (w[e], w[(e + 1) % 3]);
                (a.min(b), a.max(b))
            };
            if (0..3).all(|e| w[e] == w[(e + 1) % 3] || !edges.contains_key(&key(e))) {
                continue;
            }
            let chart_of = owner[ti];
            let mut mids = [None; 3];
            for e in 0..3 {
                let Some(&share) = edges.get(&key(e)).filter(|_| w[e] != w[(e + 1) % 3]) else { continue };
                let (mut i, mut j) = (t[e], t[(e + 1) % 3]);
                if mesh.welded[i as usize] > mesh.welded[j as usize] {
                    std::mem::swap(&mut i, &mut j);
                }
                let v = *made.entry((i, j)).or_insert_with(|| {
                    let (p, q) = (at(mesh.positions[i as usize]), at(mesh.positions[j as usize]));
                    let (m, n) = (at(mesh.normals[i as usize]), at(mesh.normals[j as usize]));
                    let normal = if m == n { m } else { m.lerp(n, share).normalize_or(m) };
                    mesh.positions.to_mut().push(p.lerp(q, share).to_array().map(|x| x as f32));
                    mesh.normals.to_mut().push(normal.to_array().map(|x| x as f32));
                    mesh.welded.push(welded_new[&key(e)]);
                    let v = mesh.positions.len() as u32 - 1;
                    mesh.seam.insert(v);
                    v
                });
                if chart_of != usize::MAX {
                    let map = flats.entry(chart_of).or_insert_with(|| flat(&charts[chart_of]));
                    let (a, b) = (map[&i], map[&j]);
                    map.insert(v, [a[0] + (b[0] - a[0]) * share, a[1] + (b[1] - a[1]) * share]);
                }
                mids[e] = Some(v);
            }
            // turned so that one split edge is ab, and two are ab and bc
            let start = match mids.map(|m| m.is_some()) {
                [false, true, false] | [false, true, true] => 1,
                [false, false, true] | [true, false, true] => 2,
                _ => 0,
            };
            let [a, b, c] = [0, 1, 2].map(|i| t[(i + start) % 3]);
            let m = [0, 1, 2].map(|i| mids[(i + start) % 3]);
            let pieces: Vec<[u32; 3]> = match m {
                [Some(p), None, None] => vec![[a, p, c], [p, b, c]],
                [Some(p), Some(q), None] => vec![[p, b, q], [a, p, q], [a, q, c]],
                [Some(p), Some(q), Some(r)] => vec![[a, p, r], [p, b, q], [r, q, c], [p, q, r]],
                _ => continue,
            };
            let slot = mesh.slots.get(ti).copied();
            mesh.indices.to_mut()[ti] = pieces[0];
            for &piece in &pieces[1..] {
                mesh.indices.to_mut().push(piece);
                if let Some(slot) = slot {
                    mesh.slots.to_mut().push(slot);
                }
                if chart_of != usize::MAX {
                    lists.entry(chart_of).or_insert_with(|| charts[chart_of].tri_indices.clone()).push(mesh.indices.len() - 1);
                }
            }
            if chart_of != usize::MAX {
                lists.entry(chart_of).or_insert_with(|| charts[chart_of].tri_indices.clone());
            }
        }
        for (i, tris) in lists {
            let uv = flats.remove(&i).unwrap_or_else(|| flat(&charts[i]));
            charts[i] = chart(mesh, tris, &uv, (charts[i].follow_u, charts[i].half), false);
        }
    }
    let c = &charts[ci];
    let (low, high): (Vec<_>, Vec<_>) = c.tri_indices.iter().zip(&c.local_tris).partition(|(_, t)| {
        t.iter().map(|&i| c.local_uv_m[i as usize][k]).sum::<f64>() < 3.0 * x
    });
    if low.is_empty() || high.is_empty() {
        return false;
    }
    let uv = flat(c);
    let like = (c.follow_u, c.half);
    let verts = |side: &[(&usize, &[u32; 3])]| -> BTreeSet<u32> {
        side.iter().flat_map(|(_, t)| t.iter().map(|&i| c.orig_verts[i as usize])).collect()
    };
    mesh.seam.extend(verts(&low).intersection(&verts(&high)).copied());
    let ids = |side: Vec<(&usize, &[u32; 3])>| side.into_iter().map(|s| *s.0).collect::<Vec<_>>();
    let (low, high) = (ids(low), ids(high));
    let first = chart(mesh, low, &uv, like, true);
    let second = chart(mesh, high, &uv, like, true);
    charts[ci] = first;
    charts.push(second);
    true
}

/// A strip: much longer than it is wide. Only those are cut.
pub(super) fn strip(c: &ChartProjection) -> bool {
    c.width_m.max(c.height_m) >= 4.0 * c.width_m.min(c.height_m)
}

/// Cuts every island that is nearly as long as the longest one. False when nothing could be cut.
pub(super) fn cut_long(mesh: &mut Mesh, walls: &Walls, charts: &mut Vec<ChartProjection>) -> bool {
    let long = |c: &ChartProjection| c.width_m.max(c.height_m);
    let most = charts.iter().map(long).fold(0.0, f64::max);
    let which: Vec<usize> = (0..charts.len()).filter(|&i| long(&charts[i]) >= 0.6 * most && strip(&charts[i])).collect();
    // many long islands fill the sheet by their area: cutting them buys nothing
    if which.len() > 16 {
        return false;
    }
    let mut any = false;
    for i in which {
        if let Some((k, x)) = place(mesh, walls, &charts[i]) {
            any |= cut(mesh, charts, i, k, x);
        }
    }
    any
}

/// Which islands no eye can reach.
pub(super) fn hidden_islands(mesh: &Mesh, walls: &Walls, charts: &[ChartProjection]) -> Vec<bool> {
    charts
        .par_iter()
        .map(|c| {
            c.tri_indices.iter().all(|&ti| walls.hidden(mesh.indices[ti].map(|i| at(mesh.positions[i as usize]))))
        })
        .collect()
}
