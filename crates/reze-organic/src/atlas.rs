//! A texture sheet for a grown body: a few large pieces, each seen straight on, none overlapping.

use glam::{DVec2, DVec3};
use rayon::prelude::*;

use crate::body::Skin;

pub struct Charts {
    /// Chart of each triangle.
    pub of: Vec<u32>,
    /// Viewing direction (0..6) and the shift that puts it on the sheet.
    place: Vec<(u8, DVec2)>,
    scale: f64,
}

fn flat(side: u8, p: DVec3) -> DVec2 {
    match side {
        0 => DVec2::new(-p.z, -p.y),
        1 => DVec2::new(p.z, -p.y),
        2 => DVec2::new(p.x, p.z),
        3 => DVec2::new(p.x, -p.z),
        4 => DVec2::new(p.x, -p.y),
        _ => DVec2::new(-p.x, -p.y),
    }
}
fn toward(side: u8, n: DVec3) -> f64 {
    let v = n[side as usize / 2];
    if side % 2 == 0 {
        v
    } else {
        -v
    }
}

impl Charts {
    pub fn uv(&self, chart: u32, p: DVec3) -> [f32; 2] {
        let (side, shift) = self.place[chart as usize];
        let q = (flat(side, p) + shift) * self.scale;
        [q.x.clamp(0.0, 1.0) as f32, q.y.clamp(0.0, 1.0) as f32]
    }
}

pub fn unwrap(s: &Skin, size: f64) -> Charts {
    let n = s.tris.len();
    let normal: Vec<DVec3> = s
        .tris
        .par_iter()
        .map(|t| {
            let p = t.map(|i| s.p[i as usize]);
            (p[1] - p[0]).cross(p[2] - p[0]).normalize_or(DVec3::Y)
        })
        .collect();
    // the three neighbors of each triangle, by sorted edges
    let mut edges: Vec<(u64, u32)> = s
        .tris
        .par_iter()
        .enumerate()
        .flat_map_iter(|(i, t)| {
            let t = *t;
            (0..3).map(move |k| {
                let (a, b) = (t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3]));
                ((a as u64) << 32 | b as u64, (i * 3 + k) as u32)
            })
        })
        .collect();
    edges.par_sort_unstable();
    let mut next = vec![[u32::MAX; 3]; n];
    for w in edges.chunks_exact(2) {
        let (a, b) = (w[0].1 as usize, w[1].1 as usize);
        next[a / 3][a % 3] = b as u32 / 3;
        next[b / 3][b % 3] = a as u32 / 3;
    }
    let mut side: Vec<u8> = normal
        .par_iter()
        .map(|n| (0..6).max_by(|a, b| toward(*a, *n).total_cmp(&toward(*b, *n))).unwrap())
        .collect();
    // borders straighten and islands dissolve when neighbors have a say
    for _ in 0..24 {
        side = (0..n)
            .into_par_iter()
            .with_min_len(256)
            .map(|i| {
                let vote = |d: u8| {
                    let t = toward(d, normal[i]);
                    let same = next[i].iter().filter(|k| **k != u32::MAX && side[**k as usize] == d).count();
                    if t < 0.42 {
                        -1.0
                    } else {
                        t + 0.34 * same as f64
                    }
                };
                (0..6).max_by(|a, b| vote(*a).total_cmp(&vote(*b))).unwrap()
            })
            .collect();
    }
    // connected pieces; where one folds over itself the hidden part becomes its own piece
    let cell = size * 2.0;
    let mut of = vec![u32::MAX; n];
    let mut layer = vec![0u8; n];
    let mut charts: Vec<Vec<u32>> = Vec::new();
    for pass in 0..5u8 {
        of.fill(u32::MAX);
        charts.clear();
        for i in 0..n {
            if of[i] != u32::MAX {
                continue;
            }
            let c = charts.len() as u32;
            of[i] = c;
            let mut list = vec![i as u32];
            let mut k = 0;
            while k < list.len() {
                let t = list[k] as usize;
                for u in next[t] {
                    if u != u32::MAX
                        && of[u as usize] == u32::MAX
                        && side[u as usize] == side[i]
                        && layer[u as usize] == layer[i]
                    {
                        of[u as usize] = c;
                        list.push(u);
                    }
                }
                k += 1;
            }
            charts.push(list);
        }
        if pass == 4 {
            break;
        }
        let hidden: Vec<Vec<u32>> = charts
            .par_iter()
            .map(|list| {
                let d = side[list[0] as usize];
                let spot = |t: u32| {
                    let p = s.tris[t as usize].map(|i| s.p[i as usize]);
                    let c = (p[0] + p[1] + p[2]) / 3.0;
                    ((flat(d, c) / cell).floor().as_ivec2(), toward(d, c))
                };
                let mut top = std::collections::HashMap::with_capacity(list.len());
                for t in list {
                    let (c, z) = spot(*t);
                    let e = top.entry(c).or_insert(z);
                    *e = e.max(z);
                }
                list.iter()
                    .copied()
                    .filter(|t| {
                        let (c, z) = spot(*t);
                        top[&c] - z > cell * 4.5
                    })
                    .collect()
            })
            .collect();
        if hidden.iter().all(|h| h.is_empty()) {
            break;
        }
        for t in hidden.into_iter().flatten() {
            layer[t as usize] += 1;
        }
    }
    // tallest first, in rows on a square sheet
    let boxes: Vec<(DVec2, DVec2)> = charts
        .par_iter()
        .map(|list| {
            let d = side[list[0] as usize];
            let (mut lo, mut hi) = (DVec2::MAX, DVec2::MIN);
            for t in list {
                for i in s.tris[*t as usize] {
                    let q = flat(d, s.p[i as usize]);
                    lo = lo.min(q);
                    hi = hi.max(q);
                }
            }
            (lo, hi - lo)
        })
        .collect();
    let mut order: Vec<usize> = (0..charts.len()).collect();
    order.sort_by(|a, b| boxes[*b].1.y.total_cmp(&boxes[*a].1.y).then(a.cmp(b)));
    let area: f64 = boxes.iter().map(|b| b.1.x * b.1.y).sum();
    let widest = boxes.iter().map(|b| b.1.x.max(b.1.y)).fold(0.0, f64::max);
    let mut sheet = area.sqrt().max(widest) * 1.02;
    loop {
        let gap = sheet * 0.004;
        let mut place = vec![(0, DVec2::ZERO); charts.len()];
        let (mut x, mut y, mut row) = (gap, gap, 0.0f64);
        for &c in &order {
            let (lo, size) = boxes[c];
            if x + size.x + gap > sheet {
                x = gap;
                y += row + gap;
                row = 0.0;
            }
            place[c] = (side[charts[c][0] as usize], DVec2::new(x, y) - lo);
            x += size.x + gap;
            row = row.max(size.y);
        }
        if y + row + gap <= sheet && widest + 2.0 * gap <= sheet {
            return Charts { of, place, scale: 1.0 / sheet };
        }
        sheet *= 1.04;
    }
}
