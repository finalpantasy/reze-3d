//! From distances to a first closed skin: one point per piece of surface in each small cube.
//!
//! Two cubes that touch only across a diagonal would share an edge between four faces, so such
//! corners are filled in first. After that every edge belongs to exactly two triangles.

use std::sync::OnceLock;

use glam::{DMat3, DVec3, IVec3};
use rayon::prelude::*;

use crate::body::Skin;
use crate::field::{Field, Near};

const B: i32 = 8;
const N: usize = (B * B * B) as usize;
const FAR: f32 = 1e9;

/// Corner k of a cube sits at (k&1, k>>1&1, k>>2&1). Edges: 4 along x, 4 along y, 4 along z.
const EDGES: [(usize, usize); 12] = [
    (0, 1), (2, 3), (4, 5), (6, 7),
    (0, 2), (1, 3), (4, 6), (5, 7),
    (0, 4), (1, 5), (2, 6), (3, 7),
];

struct Cases {
    /// For each sign pattern: the surface piece each edge belongs to (255: none) and how many.
    piece: [[u8; 12]; 256],
    count: [u8; 256],
}

fn cases() -> &'static Cases {
    static T: OnceLock<Cases> = OnceLock::new();
    T.get_or_init(|| {
        let mut c = Cases { piece: [[255; 12]; 256], count: [0; 256] };
        for m in 0..256usize {
            let mut group: [usize; 12] = std::array::from_fn(|i| i);
            let cut = |e: usize| (m >> EDGES[e].0 & 1) != (m >> EDGES[e].1 & 1);
            for axis in 0..3 {
                for side in 0..2 {
                    // the cut edges lying in this face belong together
                    let on = |k: usize| k >> axis & 1 == side;
                    let hit: Vec<usize> =
                        (0..12).filter(|&e| on(EDGES[e].0) && on(EDGES[e].1) && cut(e)).collect();
                    if hit.len() == 2 {
                        let (a, b) = (group[hit[0]], group[hit[1]]);
                        group.iter_mut().filter(|g| **g == b).for_each(|g| *g = a);
                    }
                }
            }
            let mut names = Vec::new();
            for e in (0..12).filter(|&e| cut(e)) {
                let i = names.iter().position(|n| *n == group[e]).unwrap_or_else(|| {
                    names.push(group[e]);
                    names.len() - 1
                });
                c.piece[m][e] = i as u8;
            }
            c.count[m] = names.len() as u8;
        }
        c
    })
}

struct Block {
    at: IVec3,
    near: Near,
    v: Vec<f32>,
}

struct Grid {
    dims: IVec3,
    /// Block number + 1, or 0 for empty space, or -1 for solid inside.
    map: Vec<i32>,
    blocks: Vec<Block>,
}

fn slot(c: IVec3) -> usize {
    (c.x + B * (c.y + B * c.z)) as usize
}

impl Grid {
    fn block_index(&self, b: IVec3) -> Option<usize> {
        let ok = b.cmpge(IVec3::ZERO).all() && b.cmplt(self.dims).all();
        ok.then(|| (b.x + self.dims.x * (b.y + self.dims.y * b.z)) as usize)
    }
    fn value(&self, c: IVec3) -> f32 {
        let b = c >> 3;
        match self.block_index(b).map(|i| self.map[i]) {
            Some(i) if i > 0 => self.blocks[i as usize - 1].v[slot(c & 7)],
            Some(-1) => -FAR,
            _ => FAR,
        }
    }
    fn fill(&mut self, b: IVec3, near: Near) -> Option<usize> {
        let i = self.block_index(b)?;
        if self.map[i] <= 0 {
            let v = if self.map[i] == 0 { FAR } else { -FAR };
            self.blocks.push(Block { at: b, near, v: vec![v; N] });
            self.map[i] = self.blocks.len() as i32;
        }
        Some(self.map[i] as usize - 1)
    }
}

pub fn mesh(field: &Field, h: f64) -> Result<Skin, String> {
    let lo = field.lo - h * 3.0;
    let cells = ((field.hi - lo) / h).ceil() + 4.0;
    let dims = (cells / B as f64).ceil();
    if dims.x * dims.y * dims.z > 3.0e7 {
        let long = (field.hi - field.lo).max_element();
        return Err(format!(
            "blend: triangles of {:.4} m are too small for a body {long:.2} m long; use {:.4} m or more",
            h,
            long / 2000.0
        ));
    }
    let dims = dims.as_ivec3();
    let at = |c: IVec3| lo + c.as_dvec3() * h;
    let half = h * B as f64 * 0.5;
    let all = field.everything();

    // big blocks first, then small ones, keeping only what is near the skin
    const G: i32 = 4;
    let coarse = (dims + G - 1) / G;
    let big: Vec<IVec3> = (0..coarse.x * coarse.y * coarse.z)
        .map(|i| IVec3::new(i % coarse.x, i / coarse.x % coarse.y, i / (coarse.x * coarse.y)))
        .collect();
    enum Found {
        Inside(IVec3),
        Near(Block),
    }
    let evaluate = |b: IVec3, near: Near| {
        let mut v = vec![0f32; N];
        const H: i32 = B / 2;
        for k in 0..8 {
            let first = IVec3::new(k & 1, k >> 1 & 1, k >> 2 & 1) * H;
            // a corner of the block that the skin cannot reach only needs its side
            let mid = field.value(at(b * B + first) + h * 0.5 * (H - 1) as f64, &near);
            let whole = mid.abs() > field.bound(&near, h * 0.5 * (H - 1) as f64 * 1.74);
            for i in 0..H * H * H {
                let c = first + IVec3::new(i % H, i / H % H, i / (H * H));
                v[slot(c)] = if whole { mid } else { field.value(at(b * B + c), &near) } as f32;
            }
        }
        Block { at: b, near, v }
    };
    let found: Vec<Vec<Found>> = big
        .par_iter()
        .map(|&c| {
            let mut out = Vec::new();
            let reach = half * G as f64 * 3f64.sqrt() + h * 4.0;
            let (near, v) = field.near(at(c * G * B) + half * G as f64, reach, &all);
            let first = c * G;
            let last = (first + G).min(dims);
            let whole = (v.abs() > field.bound(&near, reach)).then_some(v < 0.0);
            for z in first.z..last.z {
                for y in first.y..last.y {
                    for x in first.x..last.x {
                        let b = IVec3::new(x, y, z);
                        if let Some(inside) = whole {
                            if inside {
                                out.push(Found::Inside(b));
                            }
                            continue;
                        }
                        let reach = half * 3f64.sqrt() + h * 4.0;
                        let (own, v) = field.near(at(b * B) + half, reach, &near);
                        if v.abs() > field.bound(&own, half * 3f64.sqrt() + h) {
                            if v < 0.0 {
                                out.push(Found::Inside(b));
                            }
                        } else {
                            out.push(Found::Near(evaluate(b, own)));
                        }
                    }
                }
            }
            out
        })
        .collect();
    let mut g = Grid { dims, map: vec![0; (dims.x * dims.y * dims.z) as usize], blocks: Vec::new() };
    for f in found.into_iter().flatten() {
        match f {
            Found::Inside(b) => {
                let i = g.block_index(b).unwrap();
                g.map[i] = -1;
            }
            Found::Near(b) => {
                let i = g.block_index(b.at).unwrap();
                g.blocks.push(b);
                g.map[i] = g.blocks.len() as i32;
            }
        }
    }

    // a skipped block must agree with every neighbor it touches
    let mut from = 0;
    while from < g.blocks.len() {
        let missing: Vec<IVec3> = g.blocks[from..]
            .par_iter()
            .flat_map_iter(|b| {
                let mut out = Vec::new();
                for k in 0..27 {
                    let d = IVec3::new(k % 3 - 1, k / 3 % 3 - 1, k / 9 - 1);
                    let Some(i) = g.block_index(b.at + d) else { continue };
                    if g.map[i] > 0 {
                        continue;
                    }
                    let inside = g.map[i] == -1;
                    let span = |d: i32| match d {
                        -1 => 0..1,
                        0 => 0..B,
                        _ => B - 1..B,
                    };
                    let clash = span(d.z).any(|z| {
                        span(d.y).any(|y| {
                            span(d.x).any(|x| (b.v[slot(IVec3::new(x, y, z))] < 0.0) != inside)
                        })
                    });
                    if clash {
                        out.push(b.at + d);
                    }
                }
                out
            })
            .collect();
        from = g.blocks.len();
        let mut missing = missing;
        missing.sort_by_key(|b| (b.z, b.y, b.x));
        missing.dedup();
        let more: Vec<Block> = missing
            .par_iter()
            .map(|&b| {
                let near = field.near(at(b * B) + half, half * 3f64.sqrt() + h * 4.0, &all).0;
                evaluate(b, near)
            })
            .collect();
        for b in more {
            let i = g.block_index(b.at).unwrap();
            g.blocks.push(b);
            g.map[i] = g.blocks.len() as i32;
        }
    }

    fill_diagonals(&mut g);

    // points
    let t = cases();
    struct Cells {
        /// Pattern and first point for each cube that the skin passes.
        first: Vec<(u8, u32)>,
        p: Vec<DVec3>,
        n: Vec<DVec3>,
        fixed: Vec<bool>,
    }
    let eps = h * 1e-3;
    let cells: Vec<Cells> = g
        .blocks
        .par_iter()
        .map(|b| {
            let mut out = Cells { first: vec![(0, 0); N], p: Vec::new(), n: Vec::new(), fixed: Vec::new() };
            let base = b.at * B;
            let sharp = field.sharp_near(&b.near);
            // this block's corners and one more layer from the neighbors
            const M: usize = 9;
            let mut v = [0f32; M * M * M];
            for z in 0..M {
                for y in 0..M {
                    for x in 0..M {
                        let c = IVec3::new(x as i32, y as i32, z as i32);
                        v[x + M * (y + M * z)] =
                            if c.max_element() < B { b.v[slot(c)] } else { g.value(base + c) };
                    }
                }
            }
            for i in 0..N as i32 {
                let c = IVec3::new(i % B, i / B % B, i / (B * B));
                let j = c.x as usize + M * (c.y as usize + M * c.z as usize);
                let val: [f32; 8] = std::array::from_fn(|k| v[j + (k & 1) + M * ((k >> 1 & 1) + M * (k >> 2 & 1))]);
                let mut m = 0usize;
                for (k, v) in val.iter().enumerate() {
                    m |= ((*v < 0.0) as usize) << k;
                }
                if m == 0 || m == 255 {
                    continue;
                }
                out.first[i as usize] = (m as u8, out.p.len() as u32);
                let corner = at(base + c);
                for piece in 0..t.count[m] {
                    let mut cross = [(DVec3::ZERO, DVec3::ZERO); 12];
                    let mut count = 0;
                    for (e, (a, z)) in EDGES.iter().enumerate() {
                        if t.piece[m][e] != piece {
                            continue;
                        }
                        let spot = |k: usize| DVec3::new((k & 1) as f64, (k >> 1 & 1) as f64, (k >> 2 & 1) as f64);
                        let (pa, pz) = (corner + spot(*a) * h, corner + spot(*z) * h);
                        let (va, vz) = (val[*a] as f64, val[*z] as f64);
                        let mut u = (va / (va - vz)).clamp(0.001, 0.999);
                        let mut n = DVec3::ZERO;
                        if sharp {
                            // walk to the real crossing; a sharp edge bends the straight guess
                            let (mut lo, mut hi, mut flo, mut fhi) = (0.0, 1.0, va, vz);
                            for _ in 0..6 {
                                let f = field.value(pa.lerp(pz, u), &b.near);
                                if f.abs() < h * 1e-5 {
                                    break;
                                }
                                if (f < 0.0) == (flo < 0.0) {
                                    (lo, flo) = (u, f);
                                } else {
                                    (hi, fhi) = (u, f);
                                }
                                u = (lo + (hi - lo) * flo / (flo - fhi)).clamp(lo + 0.05 * (hi - lo), hi - 0.05 * (hi - lo));
                            }
                            n = field.slope_at(pa.lerp(pz, u), &b.near, eps).1.normalize_or_zero();
                        }
                        cross[count] = (pa.lerp(pz, u), n);
                        count += 1;
                    }
                    let cross = &cross[..count];
                    let mid = cross.iter().map(|c| c.0).sum::<DVec3>() / count as f64;
                    let mut fixed = false;
                    let mut p = mid;
                    if sharp {
                        let widest = cross
                            .iter()
                            .flat_map(|a| cross.iter().map(move |b| a.1.dot(b.1)))
                            .fold(1.0, f64::min);
                        if widest < 0.88 {
                            if let Some(q) = edge_point(field, &b.near, cross, mid, h) {
                                let kept = q.clamp(corner + 0.005 * h, corner + 0.995 * h);
                                if (q - kept).length() < 0.4 * h && field.value(kept, &b.near).abs() < 0.04 * h {
                                    p = kept;
                                    fixed = true;
                                }
                            }
                        }
                    }
                    let mut n = DVec3::ZERO;
                    if !fixed {
                        (p, n) = settle(field, &b.near, mid, h, if sharp { 3 } else { 1 });
                    }
                    if n == DVec3::ZERO {
                        n = field.slope_at(p, &b.near, eps).1.normalize_or(DVec3::Y);
                    }
                    out.p.push(p);
                    out.n.push(n);
                    out.fixed.push(fixed);
                }
            }
            out
        })
        .collect();
    let mut base = Vec::with_capacity(cells.len());
    let mut total = 0u32;
    for c in &cells {
        base.push(total);
        total += c.p.len() as u32;
    }

    // four cubes around each cut edge make a quad
    let quads: Vec<Vec<[u32; 4]>> = g
        .blocks
        .par_iter()
        .map(|b| {
            let mut out = Vec::new();
            let origin = b.at * B;
            let point = |c: IVec3, edge: usize| -> u32 {
                let i = g.block_index(c >> 3).map_or(0, |i| g.map[i]);
                if i <= 0 {
                    return u32::MAX;
                }
                let (m, first) = cells[i as usize - 1].first[slot(c & 7)];
                let piece = t.piece[m as usize][edge];
                if piece == 255 {
                    return u32::MAX;
                }
                base[i as usize - 1] + first + piece as u32
            };
            for i in 0..N as i32 {
                let c = IVec3::new(i % B, i / B % B, i / (B * B));
                let here = b.v[i as usize] < 0.0;
                for axis in 0..3 {
                    let mut step = IVec3::ZERO;
                    step[axis] = 1;
                    let n = c + step;
                    let there = if n[axis] < B { b.v[slot(n)] } else { g.value(origin + n) } < 0.0;
                    if here == there {
                        continue;
                    }
                    let (u, w) = ((axis + 1) % 3, (axis + 2) % 3);
                    let mut q = [0; 4];
                    for (k, (du, dw)) in [(0, 0), (1, 0), (1, 1), (0, 1)].into_iter().enumerate() {
                        let mut cell = origin + c;
                        cell[u] -= du;
                        cell[w] -= dw;
                        // which edge of that cube this is
                        let (lo, hi) = (u.min(w), u.max(w));
                        let (dl, dh) = if u < w { (du, dw) } else { (dw, du) };
                        debug_assert!(lo < hi);
                        q[k] = point(cell, axis * 4 + (dl + 2 * dh) as usize);
                    }
                    if !here {
                        q.swap(1, 3);
                    }
                    if q.contains(&u32::MAX) {
                        continue;
                    }
                    out.push(q);
                }
            }
            out
        })
        .collect();
    let mut s = Skin {
        p: Vec::with_capacity(total as usize),
        n: Vec::with_capacity(total as usize),
        fixed: Vec::with_capacity(total as usize),
        zone: Vec::with_capacity(total as usize),
        near: Vec::with_capacity(g.blocks.len()),
        tris: Vec::new(),
    };
    for (i, c) in cells.into_iter().enumerate() {
        s.zone.extend(std::iter::repeat(i as u32).take(c.p.len()));
        s.p.extend(c.p);
        s.n.extend(c.n);
        s.fixed.extend(c.fixed);
    }
    s.near = g.blocks.into_iter().map(|b| b.near).collect();
    s.tris = quads
        .par_iter()
        .flat_map_iter(|q| q.iter())
        .flat_map_iter(|q| {
            let p = q.map(|i| s.p[i as usize]);
            // along a sharp edge the fold follows the edge, elsewhere the shorter way
            let f = q.map(|i| s.fixed[i as usize]);
            let a = if f[0] && f[2] && !(f[1] && f[3]) {
                true
            } else if f[1] && f[3] && !(f[0] && f[2]) {
                false
            } else {
                (p[0] - p[2]).length_squared() <= (p[1] - p[3]).length_squared()
            };
            if a {
                [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]
            } else {
                [[q[0], q[1], q[3]], [q[1], q[2], q[3]]]
            }
        })
        .collect();
    if s.tris.is_empty() {
        return Err("blend: nothing is left; shapes thinner than the triangle size vanish, so use a smaller size".into());
    }
    Ok(s)
}

/// Moves a point onto the skin.
pub fn settle(field: &Field, near: &Near, start: DVec3, h: f64, steps: usize) -> (DVec3, DVec3) {
    let mut p = start;
    let mut n = DVec3::ZERO;
    for _ in 0..steps {
        let (d, g) = field.slope_at(p, near, h * 1e-3);
        n = g.normalize_or_zero();
        let step = d / g.length().max(0.3);
        p -= n * step.clamp(-0.5 * h, 0.5 * h);
        if step.abs() < h * 2e-4 {
            break;
        }
    }
    if !p.is_finite() || (p - start).length() > 1.2 * h {
        return (start, n);
    }
    (p, n)
}

/// The spot that lies on all the crossing planes at once, as well as possible.
fn corner_of(cross: &[(DVec3, DVec3)], mid: DVec3) -> DVec3 {
    let mut a = DMat3::ZERO;
    let mut b = DVec3::ZERO;
    for (p, n) in cross {
        a += DMat3::from_cols(*n * n.x, *n * n.y, *n * n.z);
        b += *n * n.dot(*p - mid);
    }
    // a small pull to the middle settles the direction along a straight edge
    let pull = 0.012 * cross.len() as f64;
    mid + (a + DMat3::from_diagonal(DVec3::splat(pull))).inverse() * b
}

/// The point on a sharp edge nearest these crossings, or None when the skin is only rounded here.
/// Looks again from closer by, because the sides of the edge may be curved.
fn edge_point(field: &Field, near: &Near, cross: &[(DVec3, DVec3)], mid: DVec3, h: f64) -> Option<DVec3> {
    let mut c = cross.to_vec();
    let mut q = corner_of(&c, mid);
    for _ in 0..2 {
        if (q - mid).length() > 1.5 * h {
            return None;
        }
        for (p, n) in c.iter_mut() {
            let (s, m) = settle(field, near, p.lerp(q, 0.75), h, 1);
            (*p, *n) = (s, field.slope_at(s, near, h * 1e-3).1.normalize_or(m));
        }
        let widest = c.iter().flat_map(|a| c.iter().map(move |b| a.1.dot(b.1))).fold(1.0, f64::min);
        if widest > 0.9 {
            return None;
        }
        let middle = c.iter().map(|c| c.0).sum::<DVec3>() / c.len() as f64;
        q = corner_of(&c, middle);
    }
    Some(q)
}

/// Fills one corner of every cube face whose two solid corners touch only across the diagonal.
fn fill_diagonals(g: &mut Grid) {
    let face = |c: IVec3, axis: usize| {
        let (mut u, mut w) = (IVec3::ZERO, IVec3::ZERO);
        u[(axis + 1) % 3] = 1;
        w[(axis + 2) % 3] = 1;
        [c, c + u, c + u + w, c + w]
    };
    let crossed = |g: &Grid, f: &[IVec3; 4]| {
        let s = f.map(|c| g.value(c) < 0.0);
        s[0] == s[2] && s[1] == s[3] && s[0] != s[1]
    };
    let mut work: Vec<(IVec3, usize)> = g
        .blocks
        .par_iter()
        .flat_map_iter(|b| {
            let mut out = Vec::new();
            for i in 0..N as i32 {
                let c = IVec3::new(i % B, i / B % B, i / (B * B));
                for axis in 0..3 {
                    let f = face(c, axis);
                    let hit = if f[2].max_element() < B {
                        let s = f.map(|c| b.v[slot(c)] < 0.0);
                        s[0] == s[2] && s[1] == s[3] && s[0] != s[1]
                    } else {
                        crossed(g, &f.map(|c| b.at * B + c))
                    };
                    if hit {
                        out.push((b.at * B + c, axis));
                    }
                }
            }
            out
        })
        .collect();
    work.reverse();
    while let Some((c, axis)) = work.pop() {
        let f = face(c, axis);
        if !crossed(g, &f) {
            continue;
        }
        let outside = f.into_iter().filter(|c| g.value(*c) >= 0.0);
        let pick = outside.min_by(|a, b| g.value(*a).total_cmp(&g.value(*b))).unwrap();
        let home = pick >> 3;
        let near = g.block_index(home).map(|i| g.map[i]).filter(|i| *i > 0);
        let near = near.map_or_else(Near::default, |i| g.blocks[i as usize - 1].near.clone());
        for k in 0..8 {
            let d = IVec3::new(k & 1, k >> 1 & 1, k >> 2 & 1);
            g.fill((pick - d) >> 3, near.clone());
            g.fill((pick + d) >> 3, near.clone());
        }
        if let Some(i) = g.fill(home, near) {
            let deepest = f.iter().map(|c| g.value(*c)).fold(0.0, f32::min);
            g.blocks[i].v[slot(pick & 7)] = deepest.max(-1e6) * 0.02 - 1e-9;
        }
        for axis in 0..3 {
            for k in 0..4 {
                let mut o = pick;
                o[(axis + 1) % 3] -= k & 1;
                o[(axis + 2) % 3] -= k >> 1;
                work.push((o, axis));
            }
        }
    }
}
