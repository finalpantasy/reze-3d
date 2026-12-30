//! The triangles of one rigid group in a box tree, with the questions the checks ask:
//! is this point inside, how far is the surface, which triangles are near each other.

use glam::{DMat3, DVec3};
use rayon::prelude::*;

use crate::load::{undo, Rigid, Soup};

pub const MIXED: u32 = u32::MAX;

/// A box over a run of triangles. The left child is the next node; a node of one triangle is a leaf.
#[derive(Clone, Copy)]
pub struct Node {
    pub mid: DVec3,
    pub half: DVec3,
    pub radius: f64,
    pub start: u32,
    pub count: u32,
    /// The one connected piece below this node, or [`MIXED`].
    pub piece: u32,
}

#[derive(Default)]
pub struct Solid {
    pub tris: Vec<[DVec3; 3]>,
    pub corner: Vec<[u32; 3]>,
    pub part: Vec<u32>,
    /// Diagnostic fallback for a fixed group, before the BVH reorders its triangles.
    pub source_first_part: Option<u32>,
    pub piece: Vec<u32>,
    pub points: Vec<DVec3>,
    pub nodes: Vec<Node>,
    pub closed: Vec<bool>,
    pub any_closed: bool,
    pub all_closed: bool,
    /// One triangle of each piece.
    pub first: Vec<u32>,
    piece_bounds: Vec<(DVec3, DVec3, bool)>,
    all_watertight: bool,
    near_from: Vec<u32>,
    near: Vec<u32>,
}

pub(crate) fn corner_key(p: DVec3) -> [i64; 3] {
    (p * 1e6).round().to_array().map(|x| x as i64)
}

pub(crate) fn find(up: &mut [u32], mut i: u32) -> u32 {
    while up[i as usize] != i {
        up[i as usize] = up[up[i as usize] as usize];
        i = up[i as usize];
    }
    i
}

/// Branches still to visit, last in first out. The first `N` need no memory of their own.
pub(crate) struct Pile<T, const N: usize> {
    near: [T; N],
    len: usize,
    more: Vec<T>,
}

impl<T: Copy + Default, const N: usize> Pile<T, N> {
    pub(crate) fn of(first: &[T]) -> Self {
        let mut p = Pile { near: [T::default(); N], len: 0, more: Vec::new() };
        first.iter().for_each(|t| p.push(*t));
        p
    }
    #[inline]
    fn push(&mut self, t: T) {
        // never past what already spilled, or the order would change
        if self.len < N && self.more.is_empty() {
            self.near[self.len] = t;
            self.len += 1;
        } else {
            self.more.push(t);
        }
    }
    #[inline]
    pub(crate) fn extend<const K: usize>(&mut self, all: [T; K]) {
        all.into_iter().for_each(|t| self.push(t));
    }
    #[inline]
    pub(crate) fn pop(&mut self) -> Option<T> {
        if let Some(t) = self.more.pop() {
            return Some(t);
        }
        self.len = self.len.checked_sub(1)?;
        Some(self.near[self.len])
    }
}

/// Small models still use exactly the same rounded micrometre grid. At
/// ±2 km every ordinate fits in i32, with room to spare at the bounds.
/// The original i64 keys handle distant models and large terrain.
fn welded(tris: &[[DVec3; 3]], root: &Node) -> (Vec<DVec3>, Vec<[u32; 3]>) {
    if (root.mid.abs() + root.half).cmple(DVec3::splat(2000.0)).all() {
        weld_by(tris, |p| corner_key(p).map(|x| x as i32))
    } else {
        weld_by(tris, corner_key)
    }
}

fn weld_by<K: Ord + Send>(
    tris: &[[DVec3; 3]],
    key: impl Fn(DVec3) -> K + Sync,
) -> (Vec<DVec3>, Vec<[u32; 3]>) {
    // Each triangle contributes exactly three entries. An indexed parallel
    // collect can fill the final allocation directly, including at seams.
    let mut keys = tris
        .par_iter()
        .enumerate()
        .map(|(i, t)| [0, 1, 2].map(|k| (key(t[k]), (i * 3 + k) as u32)))
        .collect::<Vec<_>>()
        .into_flattened();
    keys.par_sort_unstable();
    let mut corner = vec![[0u32; 3]; tris.len()];
    let mut points = Vec::new();
    for (k, (key, at)) in keys.iter().enumerate() {
        let (i, c) = (*at as usize / 3, *at as usize % 3);
        if k == 0 || keys[k - 1].0 != *key {
            points.push(tris[i][c]);
        }
        corner[i][c] = points.len() as u32 - 1;
    }
    (points, corner)
}

impl Solid {
    /// Pass an owned soup when later checks do not need its source order.
    pub fn new(source: impl std::borrow::Borrow<Soup>) -> Solid {
        let soup = source.borrow();
        let n = soup.tris.len();
        if n == 0 {
            return Solid::default();
        }
        let (order, nodes) = grow_tree(&soup.tris);
        let tris: Vec<[DVec3; 3]> = order.iter().map(|&i| soup.tris[i as usize]).collect();
        let part = order.iter().map(|&i| soup.part[i as usize]).collect();
        let source_first_part = soup.part.first().copied();
        drop(order);
        drop(source);
        Self::finish(tris, part, nodes, source_first_part)
    }

    fn finish(tris: Vec<[DVec3; 3]>, part: Vec<u32>, mut nodes: Vec<Node>, source_first_part: Option<u32>) -> Solid {
        let n = tris.len();
        let (points, corner) = welded(&tris, &nodes[0]);

        // edges: who is connected, and which pieces have an open rim.
        // Pack (min, max, dir) into a single u64 when vertex indices fit in 31 bits (halves peak memory).
        let mut up: Vec<u32> = (0..points.len() as u32).collect();
        let mut from = vec![0u32; points.len() + 1];
        let mut lines: Vec<(u32, u32, bool)> = Vec::with_capacity(n * 3 / 2);
        if points.len() <= (1usize << 31) {
            let mut edges: Vec<u64> = corner
                .par_iter()
                .map(|t| {
                    [(0, 1), (1, 2), (2, 0)].map(|(a, b)| {
                        let (a, b) = (t[a] as u64, t[b] as u64);
                        if a < b { (a << 32) | (b << 1) | 1 } else { (b << 32) | (a << 1) }
                    })
                })
                .collect::<Vec<_>>()
                .into_flattened();
            edges.par_sort_unstable();
            let mut i = 0;
            while i < edges.len() {
                let key = edges[i] >> 1;
                let mut sum = 0i32;
                while i < edges.len() && (edges[i] >> 1) == key {
                    sum += if (edges[i] & 1) != 0 { 1 } else { -1 };
                    i += 1;
                }
                let (a, b) = ((key >> 31) as u32, (key & 0x7fff_ffff) as u32);
                if a != b {
                    lines.push((a, b, sum != 0));
                    from[a as usize + 1] += 1;
                    from[b as usize + 1] += 1;
                    let (x, y) = (find(&mut up, a), find(&mut up, b));
                    up[x.max(y) as usize] = x.min(y);
                }
            }
            drop(edges);
        } else {
            let mut edges: Vec<(u64, i8)> = corner
                .par_iter()
                .map(|t| {
                    [(0, 1), (1, 2), (2, 0)].map(|(a, b)| {
                        let (a, b) = (t[a] as u64, t[b] as u64);
                        if a < b { (a << 32 | b, 1) } else { (b << 32 | a, -1) }
                    })
                })
                .collect::<Vec<_>>()
                .into_flattened();
            edges.par_sort_unstable();
            let mut i = 0;
            while i < edges.len() {
                let key = edges[i].0;
                let mut sum = 0i32;
                while i < edges.len() && edges[i].0 == key {
                    sum += edges[i].1 as i32;
                    i += 1;
                }
                let (a, b) = ((key >> 32) as u32, key as u32);
                if a != b {
                    lines.push((a, b, sum != 0));
                    from[a as usize + 1] += 1;
                    from[b as usize + 1] += 1;
                    let (x, y) = (find(&mut up, a), find(&mut up, b));
                    up[x.max(y) as usize] = x.min(y);
                }
            }
            drop(edges);
        }
        for k in 0..points.len() {
            from[k + 1] += from[k];
        }
        let mut fill = from.clone();
        let mut near = vec![0u32; lines.len() * 2];
        for (a, b, _) in &lines {
            near[fill[*a as usize] as usize] = *b;
            near[fill[*b as usize] as usize] = *a;
            fill[*a as usize] += 1;
            fill[*b as usize] += 1;
        }
        drop(fill);
        let mut number = vec![MIXED; points.len()];
        let mut first = Vec::new();
        let mut piece = Vec::with_capacity(n);
        let mut lean: Vec<(DVec3, f64)> = Vec::new();
        for (i, c) in corner.iter().enumerate() {
            let root = find(&mut up, c[0]) as usize;
            if number[root] == MIXED {
                number[root] = first.len() as u32;
                first.push(i as u32);
                lean.push((DVec3::ZERO, 0.0));
            }
            let p = number[root];
            piece.push(p);
            let a = (tris[i][1] - tris[i][0]).cross(tris[i][2] - tris[i][0]);
            lean[p as usize].0 += a;
            lean[p as usize].1 += a.length();
        }
        let (mut open, mut all) = (vec![0u32; first.len()], vec![0u32; first.len()]);
        for (a, _, rim) in &lines {
            let p = number[find(&mut up, *a) as usize];
            if p != MIXED {
                open[p as usize] += *rim as u32;
                all[p as usize] += 1;
            }
        }
        // a cut can leave unmatched edges on a shell that still has no hole
        let closed: Vec<bool> = (0..first.len())
            .map(|p| open[p] == 0 || (open[p] * 5 < all[p] && lean[p].0.length() < 1e-3 * lean[p].1))
            .collect();
        let any_closed = closed.iter().any(|&c| c);
        let all_closed = closed.iter().all(|&c| c);
        let mut piece_bounds = vec![(DVec3::INFINITY, DVec3::NEG_INFINITY, false); first.len()];
        for (t, &p) in tris.iter().zip(&piece) {
            let b = &mut piece_bounds[p as usize];
            for &q in t {
                b.0 = b.0.min(q);
                b.1 = b.1.max(q);
            }
        }
        let mut all_watertight = true;
        for (p, b) in piece_bounds.iter_mut().enumerate() {
            b.2 = open[p] == 0;
            if closed[p] && !b.2 {
                all_watertight = false;
            }
        }
        for k in (0..nodes.len()).rev() {
            let n = nodes[k];
            nodes[k].piece = if n.count == 1 {
                piece[n.start as usize]
            } else {
                let (a, b) = kids(&nodes, k as u32);
                let (a, b) = (nodes[a as usize].piece, nodes[b as usize].piece);
                if a == b { a } else { MIXED }
            };
        }
        Solid { tris, corner, part, source_first_part, piece, points, nodes, closed, any_closed, all_closed, first, piece_bounds, all_watertight, near_from: from, near }
    }

    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }
    pub fn neighbors(&self, point: u32) -> &[u32] {
        &self.near[self.near_from[point as usize] as usize..self.near_from[point as usize + 1] as usize]
    }

    /// Inside any closed piece: more ways out than in, along two of three slanted rays.
    pub fn inside(&self, p: DVec3) -> bool {
        self.inside_but(p, &|_| false)
    }
    /// The same, as if the pieces `skip` picks were not there.
    pub fn inside_but(&self, p: DVec3, skip: &dyn Fn(u32) -> bool) -> bool {
        if !self.any_closed || self.is_empty() || ((p - self.nodes[0].mid).abs() - self.nodes[0].half).max_element() > 0.0 {
            return false;
        }
        if self.all_watertight && !self.piece_bounds.is_empty() {
            let in_any = self.piece_bounds.iter().enumerate().any(|(i, &(lo, hi, _))| {
                self.closed[i]
                    && !skip(i as u32)
                    && p.cmpge(lo - DVec3::splat(1e-6)).all()
                    && p.cmple(hi + DVec3::splat(1e-6)).all()
            });
            if !in_any {
                return false;
            }
        }
        let ray = |d: DVec3| self.winding(p, d, skip) > 0;
        let d0 = DVec3::new(0.5773, 0.6214, 0.5297).normalize();
        let d1 = DVec3::new(-0.3127, 0.8411, -0.4413).normalize();
        let (a, b) = (ray(d0), ray(d1));
        if a == b { a } else { ray(DVec3::new(0.7071, -0.2913, 0.6442).normalize()) }
    }
    fn winding(&self, p: DVec3, d: DVec3, skip: &dyn Fn(u32) -> bool) -> i32 {
        const STACK_CAP: usize = 64;
        let inv = d.recip();
        let inv_abs = inv.abs();
        let mut sum = 0;
        let mut stack = Pile::<_, STACK_CAP>::of(&[0]);
        while let Some(k) = stack.pop() {
            let n = &self.nodes[k as usize];
            if n.piece != MIXED {
                let pi = n.piece as usize;
                if !self.closed[pi] || skip(n.piece) {
                    continue;
                }
                if let Some(&(lo, hi, true)) = self.piece_bounds.get(pi) {
                    if p.cmplt(lo - DVec3::splat(1e-5)).any() || p.cmpgt(hi + DVec3::splat(1e-5)).any() {
                        continue;
                    }
                }
            }
            let c = (n.mid - p) * inv;
            let e = n.half * inv_abs;
            if (c - e).max_element().max(0.0) > (c + e).min_element() {
                continue;
            }
            if n.count > 1 {
                let (l, r) = kids(&self.nodes, k);
                stack.extend([l, r]);
                continue;
            }
            let i = n.start as usize;
            if !self.closed[self.piece[i] as usize] || skip(self.piece[i]) {
                continue;
            }
            let t = &self.tris[i];
            let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
            let h = d.cross(e2);
            let det = e1.dot(h);
            if det.abs() < 1e-18 {
                continue;
            }
            let s = p - t[0];
            let u = s.dot(h) / det;
            if !(u >= 0.0 && u <= 1.0) {
                continue;
            }
            let q = s.cross(e1);
            let v = d.dot(q) / det;
            if v >= 0.0 && u + v <= 1.0 && e2.dot(q) / det > 0.0 {
                sum += if det < 0.0 { 1 } else { -1 };
            }
        }
        sum
    }

    /// The piece whose surface is nearest, without those `skip` picks. Of two as near, the one stored first.
    pub fn nearest_piece(&self, p: DVec3, skip: impl Fn(u32) -> bool) -> Option<u32> {
        if self.is_empty() {
            return None;
        }
        let gap = |k: u32| {
            let n = &self.nodes[k as usize];
            ((p - n.mid).abs() - n.half).max(DVec3::ZERO).length()
        };
        let mut best = (f64::MAX, u32::MAX);
        let mut stack = vec![(gap(0), 0u32)];
        while let Some((g, k)) = stack.pop() {
            let n = &self.nodes[k as usize];
            // a hair of room, so rounding in the box never hides one that is as near
            if g > best.0 * (1.0 + 1e-9) + 1e-12 || (n.piece != MIXED && skip(n.piece)) {
                continue;
            }
            if n.count == 1 {
                let d = closest(p, &self.tris[n.start as usize]).distance(p);
                if (d, n.start) < best {
                    best = (d, n.start);
                }
                continue;
            }
            let (a, b) = kids(&self.nodes, k);
            let (a, b) = ((gap(a), a), (gap(b), b));
            stack.extend(if a.0 < b.0 { [b, a] } else { [a, b] });
        }
        self.piece.get(best.1 as usize).copied()
    }

    /// Distance to the nearest surface, looking no further than `limit`; `skip` leaves pieces out.
    pub fn distance(&self, p: DVec3, limit: f64, skip: impl Fn(u32) -> bool) -> f64 {
        self.distance_skipping(p, limit, |n| n.piece != MIXED && skip(n.piece))
    }

    /// A caller with a coarser grouping may know that a whole subtree belongs to it.
    pub(crate) fn distance_skipping(&self, p: DVec3, limit: f64, skip: impl Fn(&Node) -> bool) -> f64 {
        const STACK_CAP: usize = 64;
        let mut best = limit;
        if self.is_empty() {
            return best;
        }
        let gap = |k: u32| {
            let n = &self.nodes[k as usize];
            ((p - n.mid).abs() - n.half).max(DVec3::ZERO).length()
        };
        let mut stack = Pile::<_, STACK_CAP>::of(&[(gap(0), 0u32)]);
        while let Some((g, k)) = stack.pop() {
            let n = &self.nodes[k as usize];
            if g >= best || skip(n) {
                continue;
            }
            if n.count == 1 {
                best = best.min(closest(p, &self.tris[n.start as usize]).distance(p));
                continue;
            }
            let (a, b) = kids(&self.nodes, k);
            let (ga, gb) = (gap(a), gap(b));
            let (first, second) = if ga < gb { ((gb, b), (ga, a)) } else { ((ga, a), (gb, b)) };
            stack.extend([first, second]);
        }
        best
    }
}

pub fn kids(nodes: &[Node], k: u32) -> (u32, u32) {
    let left = &nodes[k as usize + 1];
    (k + 1, k + 2 * left.count)
}

/// Bare triangles that only `distance` is asked of.
pub fn surface(tris: Vec<[DVec3; 3]>) -> Solid {
    if tris.is_empty() {
        return Solid::default();
    }
    let (order, nodes) = grow_tree(&tris);
    Solid { tris: order.iter().map(|&i| tris[i as usize]).collect(), nodes, ..Solid::default() }
}

/// The order of the triangles and the boxes over them.
pub fn grow_tree(tris: &[[DVec3; 3]]) -> (Vec<u32>, Vec<Node>) {
    let blank = Node { mid: DVec3::ZERO, half: DVec3::ZERO, radius: 0.0, start: 0, count: 0, piece: MIXED };
    let mut nodes = vec![blank; 2 * tris.len() - 1];
    // Keep centers next to their triangle numbers during partitioning. Each
    // child can then scan a contiguous slice to choose its own split axis.
    let mut order: Vec<Center> = tris.par_iter().enumerate().map(|(i, t)| Center {
        id: i as u32,
        point: (t[0] + t[1] + t[2]) / 3.0,
    }).collect();
    // DVec3 min/max take the last equal component. Preserve that ordering
    // for signed zeros, and avoid reassociating comparisons involving NaNs.
    let ordered = tris.iter().flatten().any(|p| {
        p.x.to_bits() == (-0.0f64).to_bits() || p.y.to_bits() == (-0.0f64).to_bits()
            || p.z.to_bits() == (-0.0f64).to_bits() || p.is_nan()
    });
    if ordered {
        grow::<true>(tris, &mut order, &mut nodes, 0);
    } else {
        grow::<false>(tris, &mut order, &mut nodes, 0);
    }
    (order.iter().map(|m| m.id).collect(), nodes)
}

#[derive(Clone, Copy)]
struct Center {
    id: u32,
    point: DVec3,
}

fn ordered_bounds(tris: &[[DVec3; 3]], order: &[Center]) -> (DVec3, DVec3) {
    let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
    for center in order {
        for p in &tris[center.id as usize] {
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
    }
    (lo, hi)
}

fn grow<const ORDERED: bool>(tris: &[[DVec3; 3]], order: &mut [Center], nodes: &mut [Node], start: u32) -> (DVec3, DVec3) {
    let (lo, hi) = if order.len() == 1 {
        let [a, b, c] = tris[order[0].id as usize];
        (a.min(b).min(c), a.max(b).max(c))
    } else {
        let original = ORDERED.then(|| ordered_bounds(tris, order));
        let (mut clo, mut chi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for center in order.iter() {
            clo = clo.min(center.point);
            chi = chi.max(center.point);
        }
        let size = chi - clo;
        let axis = if size.x >= size.y && size.x >= size.z { 0 } else if size.y >= size.z { 1 } else { 2 };
        let half = order.len() / 2;
        order.select_nth_unstable_by(half, |a, b| {
            a.point[axis].total_cmp(&b.point[axis]).then(a.id.cmp(&b.id))
        });
        let big = order.len() > 4096;
        let (a, b) = order.split_at_mut(half);
        let (na, nb) = nodes[1..].split_at_mut(2 * half - 1);
        let mut left = || grow::<ORDERED>(tris, a, na, start);
        let mut right = || grow::<ORDERED>(tris, b, nb, start + half as u32);
        let ((a_lo, a_hi), (b_lo, b_hi)) = if big { rayon::join(left, right) } else { (left(), right()) };
        // Combine raw endpoints. Reconstructing them from a child's midpoint
        // and half-size would round twice and could shrink the parent's box.
        original.unwrap_or_else(|| (a_lo.min(b_lo), a_hi.max(b_hi)))
    };
    let half = (hi - lo) / 2.0;
    nodes[0] = Node { mid: (lo + hi) / 2.0, half, radius: half.length(), start, count: order.len() as u32, piece: MIXED };
    (lo, hi)
}

/// Where B stands seen from A, ready for box tests.
pub struct View {
    pub to_a: Rigid,
    pub to_b: Rigid,
    m: DMat3,
    turned: DMat3,
    size: DMat3,
    size_t: DMat3,
}
impl View {
    pub fn new(b_in_a: Rigid) -> View {
        let m = DMat3::from_quat(b_in_a.0);
        let size = DMat3::from_cols(m.x_axis.abs(), m.y_axis.abs(), m.z_axis.abs());
        View { to_a: b_in_a, to_b: undo(b_in_a), m, turned: m.transpose(), size, size_t: size.transpose() }
    }
    /// Half size in A of a box of B.
    pub fn spread(&self, half: DVec3) -> DVec3 {
        self.size * half
    }
    /// True when the boxes are more than `gap` apart along one of their six directions.
    pub fn apart(&self, a: &Node, b: &Node, gap: f64) -> bool {
        let d = self.m * b.mid + self.to_a.1 - a.mid;
        let along_a = d.abs() - a.half - self.size * b.half;
        if along_a.max_element() > gap {
            return true;
        }
        let along_b = (self.turned * d).abs() - b.half - self.size_t * a.half;
        along_b.max_element() > gap
    }
    /// Separating gap when `<= early_cut`, else returns `> early_cut` immediately.
    #[inline]
    pub fn sep_or_over(&self, a: &Node, b: &Node, early_cut: f64) -> f64 {
        let d = self.m * b.mid + self.to_a.1 - a.mid;
        let along_a = (d.abs() - a.half - self.size * b.half).max_element();
        if along_a > early_cut {
            return along_a;
        }
        let along_b = ((self.turned * d).abs() - b.half - self.size_t * a.half).max_element();
        along_a.max(along_b)
    }
    pub fn tri(&self, t: &[DVec3; 3]) -> [DVec3; 3] {
        t.map(|p| self.m * p + self.to_a.1)
    }
}

/// True when some direction keeps the triangles more than `gap` apart.
pub fn tris_apart(a: &[DVec3; 3], b: &[DVec3; 3], gap: f64) -> bool {
    if gap >= 0.0 {
        let alo = a[0].min(a[1]).min(a[2]);
        let ahi = a[0].max(a[1]).max(a[2]);
        let blo = b[0].min(b[1]).min(b[2]);
        let bhi = b[0].max(b[1]).max(b[2]);
        if ((alo - bhi).max(blo - ahi)).max_element() > gap {
            return true;
        }
    }
    let ea = [a[1] - a[0], a[2] - a[1], a[0] - a[2]];
    let eb = [b[1] - b[0], b[2] - b[1], b[0] - b[2]];
    let (na, nb) = (ea[0].cross(ea[1]), eb[0].cross(eb[1]));
    if gap >= 0.0 {
        let gap_sq = gap * gap;
        let split_sq = |n: DVec3| {
            let len_sq = n.length_squared();
            if len_sq < 1e-28 {
                return false;
            }
            let (x, y) = (a.map(|p| p.dot(n)), b.map(|p| p.dot(n)));
            let (alo, ahi) = (x[0].min(x[1]).min(x[2]), x[0].max(x[1]).max(x[2]));
            let (blo, bhi) = (y[0].min(y[1]).min(y[2]), y[0].max(y[1]).max(y[2]));
            let d = (blo - ahi).max(alo - bhi);
            d > 0.0 && d * d > gap_sq * len_sq
        };
        return split_sq(na)
            || split_sq(nb)
            || ea.iter().any(|x| eb.iter().any(|y| split_sq(x.cross(*y))))
            || ea.iter().any(|x| split_sq(na.cross(*x)))
            || eb.iter().any(|x| split_sq(nb.cross(*x)));
    }
    let split = |n: DVec3| {
        let len = n.length();
        if len < 1e-14 {
            return false;
        }
        let (x, y) = (a.map(|p| p.dot(n)), b.map(|p| p.dot(n)));
        let (alo, ahi) = (x[0].min(x[1]).min(x[2]), x[0].max(x[1]).max(x[2]));
        let (blo, bhi) = (y[0].min(y[1]).min(y[2]), y[0].max(y[1]).max(y[2]));
        (blo - ahi).max(alo - bhi) > gap * len
    };
    split(na)
        || split(nb)
        || ea.iter().any(|x| eb.iter().any(|y| split(x.cross(*y))))
        || ea.iter().any(|x| split(na.cross(*x)))
        || eb.iter().any(|x| split(nb.cross(*x)))
}

/// Points where an edge of one triangle goes through the other, with how far its shorter end
/// sticks out. Touching counts.
pub fn pierce(a: &[DVec3; 3], b: &[DVec3; 3], mut found: impl FnMut(DVec3, f64)) {
    let mut one = |t: &[DVec3; 3], by: &[DVec3; 3]| {
        let n = (t[1] - t[0]).cross(t[2] - t[0]);
        let len = n.length();
        if len < 1e-14 {
            return;
        }
        let n = n / len;
        let d = by.map(|p| (p - t[0]).dot(n));
        for k in 0..3 {
            let (p, q, x, y) = (by[k], by[(k + 1) % 3], d[k], d[(k + 1) % 3]);
            if x * y > 0.0 || (x - y).abs() < 1e-12 {
                continue;
            }
            let c = p + (q - p) * (x / (x - y));
            let edge = |i: usize| (t[(i + 1) % 3] - t[i]).cross(c - t[i]).dot(n) >= -1e-9 * len.sqrt();
            if edge(0) && edge(1) && edge(2) {
                found(c, x.abs().min(y.abs()));
            }
        }
    };
    one(a, b);
    one(b, a);
}

pub fn closest(p: DVec3, t: &[DVec3; 3]) -> DVec3 {
    let (a, b, c) = (t[0], t[1], t[2]);
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let k = 1.0 / (va + vb + vc);
    a + ab * (vb * k) + ac * (vc * k)
}

/// True when the triangles come within `gap`.
pub fn tris_near(a: &[DVec3; 3], b: &[DVec3; 3], gap: f64) -> bool {
    if tris_apart(a, b, gap) {
        return false;
    }
    let mut hit = false;
    pierce(a, b, |_, _| hit = true);
    if hit || a.iter().any(|p| closest(*p, b).distance(*p) <= gap) || b.iter().any(|p| closest(*p, a).distance(*p) <= gap) {
        return true;
    }
    (0..3).any(|i| (0..3).any(|j| lines_gap(a[i], a[(i + 1) % 3], b[j], b[(j + 1) % 3]) <= gap))
}

pub fn lines_gap(p: DVec3, p2: DVec3, q: DVec3, q2: DVec3) -> f64 {
    lines_nearest(p, p2, q, q2).map_or(f64::INFINITY, |(x, y)| x.distance(y))
}

/// The nearest points of two lines; none when one of them is a point, which the corner tests cover.
fn lines_nearest(p: DVec3, p2: DVec3, q: DVec3, q2: DVec3) -> Option<(DVec3, DVec3)> {
    let (d, e, r) = (p2 - p, q2 - q, p - q);
    let (a, c, f) = (d.length_squared(), e.length_squared(), e.dot(r));
    if a < 1e-18 || c < 1e-18 {
        return None;
    }
    let (b, g) = (d.dot(e), d.dot(r));
    let den = a * c - b * b;
    let mut s = if den > 1e-12 * a * c { ((b * f - g * c) / den).clamp(0.0, 1.0) } else { 0.0 };
    let mut t = (b * s + f) / c;
    if !(0.0..=1.0).contains(&t) {
        t = t.clamp(0.0, 1.0);
        s = ((b * t - g) / a).clamp(0.0, 1.0);
    }
    Some((p + d * s, q + e * t))
}

/// The nearest points of two triangles that do not cross, on the first and on the second.
pub fn nearest(a: &[DVec3; 3], b: &[DVec3; 3]) -> (DVec3, DVec3) {
    let corners = a.iter().map(|p| (*p, closest(*p, b))).chain(b.iter().map(|p| (closest(*p, a), *p)));
    let lines = (0..9).filter_map(|k| lines_nearest(a[k / 3], a[(k / 3 + 1) % 3], b[k % 3], b[(k % 3 + 1) % 3]));
    // corners first: they win a tie
    corners.chain(lines).min_by(|x, y| x.0.distance_squared(x.1).total_cmp(&y.0.distance_squared(y.1))).unwrap()
}

/// Whether two groups come within `gap` anywhere.
pub fn touching(a: &Solid, b: &Solid, view: &View, gap: f64) -> bool {
    touching_where(a, b, view, gap, |_| true)
}

/// The same, for the pieces of the second that `count`.
pub fn touching_where(a: &Solid, b: &Solid, view: &View, gap: f64, count: impl Fn(u32) -> bool) -> bool {
    const STACK_CAP: usize = 128;
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let mut stack = Pile::<_, STACK_CAP>::of(&[(0, 0)]);
    while let Some((i, j)) = stack.pop() {
        let (x, y) = (&a.nodes[i as usize], &b.nodes[j as usize]);
        if (y.piece != MIXED && !count(y.piece)) || view.apart(x, y, gap) {
            continue;
        }
        if x.count == 1 && y.count == 1 {
            if tris_near(&a.tris[x.start as usize], &view.tri(&b.tris[y.start as usize]), gap) {
                return true;
            }
        } else if y.count == 1 || (x.count > 1 && x.radius > y.radius) {
            let (l, r) = kids(&a.nodes, i);
            stack.extend([(l, j), (r, j)]);
        } else {
            let (l, r) = kids(&b.nodes, j);
            stack.extend([(i, l), (i, r)]);
        }
    }
    false
}

#[cfg(test)]
mod fast_query_tests {
    use super::*;

    #[test]
    fn tree_matches_direct_extrema_and_centroid_partition_at_every_node() {
        // Odd size above the parallel split, repeated centers and widely
        // separated endpoints that lose precision if round-tripped via mid.
        let tris: Vec<_> = (0..4103).map(|i| {
            let p = DVec3::new((i % 31) as f64 * 0.1, (i % 7) as f64, (i % 5) as f64);
            [p, p + DVec3::Y, p + DVec3::Z * if i % 47 == 0 { 1.0e16 } else { 0.3 }]
        }).collect();
        let (order, nodes) = grow_tree(&tris);
        let mut ids = order.clone();
        ids.sort_unstable();
        assert!(ids.into_iter().eq(0..tris.len() as u32));
        assert_eq!(nodes.len(), 2 * tris.len() - 1);
        let center = |i: &u32| {
            let [a, b, c] = tris[*i as usize];
            (a + b + c) / 3.0
        };
        for (k, node) in nodes.iter().enumerate() {
            let from = node.start as usize;
            let run = &order[from..from + node.count as usize];
            let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
            let (mut a, mut b) = (lo, hi);
            for i in run {
                for p in tris[*i as usize] {
                    lo = lo.min(p);
                    hi = hi.max(p);
                }
                a = a.min(center(i));
                b = b.max(center(i));
            }
            let half = (hi - lo) / 2.0;
            assert_eq!(node.mid, (lo + hi) / 2.0);
            assert_eq!(node.half, half);
            assert_eq!(node.radius, half.length());
            assert_eq!(node.piece, MIXED);
            if run.len() == 1 {
                continue;
            }
            let (left, right) = kids(&nodes, k as u32);
            let (left, right) = (nodes[left as usize], nodes[right as usize]);
            assert_eq!((left.start, left.count), (node.start, node.count / 2));
            assert_eq!((right.start, right.count), (node.start + left.count, node.count - left.count));
            let span = b - a;
            let axis = (0..3).find(|&j| span[j] == span.max_element()).unwrap();
            let by_center = |i: &u32, j: &u32| center(i)[axis].total_cmp(&center(j)[axis]).then(i.cmp(j));
            let (l, r) = run.split_at(left.count as usize);
            let last = l.iter().copied().max_by(by_center).unwrap();
            let first = r.iter().copied().min_by(by_center).unwrap();
            assert!(by_center(&last, &first).is_lt());
        }
    }

    #[test]
    fn flat_box_keeps_zero_sign_from_before_partitioning() {
        let tri = |x, z| [DVec3::new(x, 0.0, z), DVec3::new(x + 1.0, 0.0, z), DVec3::new(x, 1.0, z)];
        let (order, nodes) = grow_tree(&[tri(3.0, 0.0), tri(1.0, -0.0)]);
        assert_eq!(order, [1, 0]);
        assert_eq!(nodes[0].mid.z.to_bits(), (-0.0f64).to_bits());
        assert_eq!(nodes[0].half.z.to_bits(), 0.0f64.to_bits());
    }

    #[test]
    fn a_pile_keeps_the_order_of_a_vec_past_its_own_room() {
        let start: Vec<u32> = (0..7).collect();
        let (mut p, mut v) = (Pile::<u32, 4>::of(&start), start);
        for i in 0..400u32 {
            if i * i % 7 < 3 {
                p.extend([i, i + 1, i + 2]);
                v.extend([i, i + 1, i + 2]);
            }
            assert_eq!(p.pop(), v.pop(), "{i}");
        }
        while let Some(x) = v.pop() {
            assert_eq!(p.pop(), Some(x));
        }
        assert_eq!(p.pop(), None);
    }

    fn tris_apart_ref(a: &[DVec3; 3], b: &[DVec3; 3], gap: f64) -> bool {
        let ea = [a[1] - a[0], a[2] - a[1], a[0] - a[2]];
        let eb = [b[1] - b[0], b[2] - b[1], b[0] - b[2]];
        let split = |n: DVec3| {
            let len = n.length();
            if len < 1e-14 {
                return false;
            }
            let (x, y) = (a.map(|p| p.dot(n)), b.map(|p| p.dot(n)));
            let (alo, ahi) = (x[0].min(x[1]).min(x[2]), x[0].max(x[1]).max(x[2]));
            let (blo, bhi) = (y[0].min(y[1]).min(y[2]), y[0].max(y[1]).max(y[2]));
            (blo - ahi).max(alo - bhi) > gap * len
        };
        let (na, nb) = (ea[0].cross(ea[1]), eb[0].cross(eb[1]));
        split(na)
            || split(nb)
            || ea.iter().any(|x| eb.iter().any(|y| split(x.cross(*y))))
            || ea.iter().any(|x| split(na.cross(*x)))
            || eb.iter().any(|x| split(nb.cross(*x)))
    }

    #[test]
    fn tris_apart_squared_matches_sqrt_reference() {
        let a = [DVec3::new(0.0, 0.0, 0.0), DVec3::new(1.0, 0.0, 0.0), DVec3::new(0.0, 1.0, 0.0)];
        for off in [-0.2, 0.0, 1e-9, 0.0005, 0.01, 0.5] {
            let b = [
                DVec3::new(0.1, 0.1, off),
                DVec3::new(0.9, 0.1, off + 0.05),
                DVec3::new(0.2, 0.8, off + 0.1),
            ];
            for gap in [-0.01, 0.0, 1e-9, 0.001, 0.05, 0.5] {
                assert_eq!(tris_apart(&a, &b, gap), tris_apart_ref(&a, &b, gap), "off={off} gap={gap}");
            }
        }
        let degen = [DVec3::ZERO, DVec3::ZERO, DVec3::new(1e-16, 0.0, 0.0)];
        assert_eq!(tris_apart(&a, &degen, 0.001), tris_apart_ref(&a, &degen, 0.001));
    }

    #[test]
    fn packed_edges_mark_closed_and_open_identically() {
        let p = [
            DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::Z,
        ];
        let closed_tet = Solid::new(&Soup {
            tris: vec![[p[0], p[2], p[1]], [p[0], p[3], p[2]], [p[0], p[1], p[3]], [p[1], p[2], p[3]]],
            part: vec![0; 4],
        });
        assert!(closed_tet.any_closed && closed_tet.all_closed);
        assert!(closed_tet.inside(DVec3::new(0.1, 0.1, 0.1)));
        assert!(!closed_tet.inside(DVec3::new(2.0, 2.0, 2.0)));

        let open_tri = Solid::new(&Soup {
            tris: vec![[p[0], p[1], p[2]]],
            part: vec![0],
        });
        assert!(!open_tri.any_closed && !open_tri.all_closed);
        assert!(!open_tri.inside(DVec3::new(0.1, 0.1, 0.0)));
    }

    #[test]
    fn watertight_piece_bounds_and_sep_or_over_preserve_queries() {
        let cube = |off: DVec3, part: u32| {
            let v = [
                DVec3::new(0.0, 0.0, 0.0),
                DVec3::new(1.0, 0.0, 0.0),
                DVec3::new(1.0, 1.0, 0.0),
                DVec3::new(0.0, 1.0, 0.0),
                DVec3::new(0.0, 0.0, 1.0),
                DVec3::new(1.0, 0.0, 1.0),
                DVec3::new(1.0, 1.0, 1.0),
                DVec3::new(0.0, 1.0, 1.0),
            ]
            .map(|p| p + off);
            let idx = [
                [0, 2, 1], [0, 3, 2],
                [4, 5, 6], [4, 6, 7],
                [0, 1, 5], [0, 5, 4],
                [2, 3, 7], [2, 7, 6],
                [0, 4, 7], [0, 7, 3],
                [1, 2, 6], [1, 6, 5],
            ];
            (idx.map(|[a, b, c]| [v[a], v[b], v[c]]).to_vec(), vec![part; 12])
        };
        let (mut tris, mut parts) = cube(DVec3::ZERO, 0);
        let (t2, p2) = cube(DVec3::new(5.0, 5.0, 5.0), 1);
        tris.extend(t2);
        parts.extend(p2);
        let solid = Solid::new(&Soup { tris, part: parts });
        assert!(solid.inside(DVec3::new(0.5, 0.5, 0.5)));
        assert!(solid.inside(DVec3::new(5.5, 5.5, 5.5)));
        assert!(!solid.inside(DVec3::new(2.5, 2.5, 2.5)));
        assert!(!solid.inside_but(DVec3::new(5.5, 5.5, 5.5), &|p| p == 1));
        assert!(solid.inside_but(DVec3::new(0.5, 0.5, 0.5), &|p| p == 1));

        let view = View::new((glam::DQuat::from_rotation_y(0.4), DVec3::new(1.5, 0.2, -0.3)));
        for cut in [0.0, 0.1, 0.5, 2.0, 10.0] {
            let s = view.sep_or_over(&solid.nodes[0], &solid.nodes[0], cut);
            assert_eq!(s > cut, view.apart(&solid.nodes[0], &solid.nodes[0], cut));
        }
    }
}

#[cfg(test)]
mod welded_corner_tests {
    use super::*;

    fn compare(tris: &[[DVec3; 3]]) {
        let (_, nodes) = grow_tree(tris);
        let (points, corners) = welded(tris, &nodes[0]);

        // Independent reference using the original wide key, with ties
        // resolved in triangle order, including the sign of the first zero.
        let mut by_key = std::collections::BTreeMap::new();
        for p in tris.iter().flatten() {
            by_key.entry(corner_key(*p)).or_insert(*p);
        }
        let bits = |v: &DVec3| v.to_array().map(f64::to_bits);
        assert!(points.iter().map(bits).eq(by_key.values().map(bits)));
        let ids: std::collections::BTreeMap<_, _> = by_key
            .keys()
            .enumerate()
            .map(|(i, &k)| (k, i as u32))
            .collect();
        assert_eq!(corners.len(), tris.len());
        for (corners, tri) in corners.iter().zip(tris) {
            assert_eq!(*corners, tri.map(|p| ids[&corner_key(p)]));
        }
    }

    #[test]
    fn compact_weld_preserves_half_micrometre_ties_and_first_points() {
        let p = |x| DVec3::new(x, 17.0, -3.0);
        compare(&[
            [p(-0.0), p(0.0), p(0.49e-6)],
            [p(0.5e-6), p(-0.5e-6), p(-0.49e-6)],
            [p(1e-6), p(1.49e-6), p(1.50e-6)],
            [p(2000.0), p(-2000.0), p(100.0)],
        ]);
    }

    #[test]
    fn far_corners_that_collide_in_32_bits_stay_distinct_on_each_axis() {
        for axis in [DVec3::X, DVec3::Y, DVec3::Z] {
            let p = |x: f64| x * axis;
            compare(&[
                [p(-2147.483648), p(2147.483648), p(0.0)],
                [p(4294.967296), p(-4294.967296), p(1e-6)],
            ]);
            compare(&[[p(1e6), p(1e6 + 1e-6), p(1e6 + 2e-6)]]);
        }
    }
}
