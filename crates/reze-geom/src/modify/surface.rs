//! Steps that move points and keep the triangles: smooth, displace, lattice, shrinkwrap.

use super::curve::random;
use super::topo::{Deform, Topo};
use super::{bad, point};
use glam::DVec3;
use rayon::prelude::*;
use reze_ops::LatticeMove;
use reze_types::{MeshData, RezeResult};

pub(super) fn smooth(base: &MeshData, strength: f64, times: u32) -> RezeResult<MeshData> {
    if !(0.0..=1.0).contains(&strength) || times > 1000 {
        return Err(bad("smooth: strength must be 0..1 and times at most 1000"));
    }
    let mut shape = Deform::new(base)?;
    let t = &mut shape.topo;
    let mut near = vec![Vec::new(); t.v.len()];
    for &(a, b) in t.edges().keys() {
        near[a as usize].push(b);
        near[b as usize].push(a);
    }
    near.par_iter_mut().for_each(|l| {
        l.sort_unstable();
        l.dedup();
    });
    for _ in 0..times {
        t.v = (0..t.v.len())
            .into_par_iter()
            .map(|i| {
                if near[i].is_empty() {
                    return t.v[i];
                }
                let mid: DVec3 = near[i].iter().map(|&j| t.v[j as usize]).sum::<DVec3>()
                    / near[i].len() as f64;
                t.v[i].lerp(mid, strength)
            })
            .collect();
    }
    shape.mesh()
}

/// Value noise from -1 to 1 with one bump per unit.
fn noise(p: DVec3, seed: u32) -> f64 {
    let cell = p.floor();
    let f = p - cell;
    let w = f * f * (DVec3::splat(3.0) - 2.0 * f);
    let c = cell.as_i64vec3();
    let corner = |k: u64| {
        // Noise can sample a cell at i64::MAX. Use the same wrapping
        // arithmetic for the corner offset as for the rest of the hash.
        let h = |v: i64, bit: u64, m: u64| (v as u64).wrapping_add(bit & 1).wrapping_mul(m);
        random(
            h(c.x, k, 0x8DA6_B343)
                ^ h(c.y, k >> 1, 0xD816_3841_0000_0001)
                ^ h(c.z, k >> 2, 0xCB1A_B31F_0001_0001)
                ^ ((seed as u64) << 32),
        ) * 2.0
            - 1.0
    };
    let mix = |a: f64, b: f64, t: f64| a + (b - a) * t;
    let x = |k: u64| mix(corner(k), corner(k + 1), w.x);
    mix(mix(x(0), x(2), w.y), mix(x(4), x(6), w.y), w.z)
}

fn extent(m: &MeshData) -> f64 {
    let (lo, hi) = m.bounds();
    (0..3).map(|k| (hi[k] - lo[k]) as f64).fold(1e-6, f64::max)
}

pub(super) fn displace(base: &MeshData, amount: f64, size: f64, seed: u32) -> RezeResult<MeshData> {
    let mut shape = Deform::refined(base.clone(), (size / 4.0).max(extent(base) / 400.0))?;
    let t = &mut shape.topo;
    let n = t.vertex_normals();
    t.v.par_iter_mut().zip(n).for_each(|(v, n)| {
        *v += n * amount * noise(*v / size, seed);
    });
    shape.mesh()
}

pub(super) fn lattice(
    base: &MeshData,
    div: [u32; 3],
    moves: &[LatticeMove],
    bounds: Option<[[f64; 3]; 2]>,
) -> RezeResult<MeshData> {
    if div.iter().any(|d| !(2..=16).contains(d)) {
        return Err(bad("lattice: each axis needs 2 to 16 cage points"));
    }
    let mut pulls = Vec::with_capacity(moves.len());
    for m in moves {
        if (0..3).any(|k| m.at[k] >= div[k]) {
            return Err(bad(format!(
                "lattice: cage point {:?} is outside the {:?} cage (counting starts at 0)",
                m.at, div
            )));
        }
        pulls.push((m.at, point(&m.by)?));
    }
    let (lo, hi) = bounds.map_or_else(
        || {
            let (a, b) = base.bounds();
            (a.map(f64::from), b.map(f64::from))
        },
        |b| (b[0], b[1]),
    );
    let (lo, hi) = (DVec3::from_array(lo), DVec3::from_array(hi));
    let size = (hi - lo).max(DVec3::splat(1e-9));
    let mut shape = Deform::refined(base.clone(), extent(base) / 24.0)?;
    // Bernstein weight of control point i out of n at s
    let weight = |i: u32, n: u32, s: f64| {
        let d = n - 1;
        let choose = (0..i).fold(1.0, |c, k| c * (d - k) as f64 / (k + 1) as f64);
        choose * s.powi(i as i32) * (1.0 - s).powi((d - i) as i32)
    };
    shape.topo.v.par_iter_mut().for_each(|v| {
        let s = ((*v - lo) / size).clamp(DVec3::ZERO, DVec3::ONE);
        *v += pulls
            .iter()
            .map(|&(at, by)| {
                by * weight(at[0], div[0], s.x)
                    * weight(at[1], div[1], s.y)
                    * weight(at[2], div[2], s.z)
            })
            .sum::<DVec3>();
    });
    shape.mesh()
}

/// Closest point search over triangles (or segments, written as `[a, b, b]`).
pub(super) struct Bvh {
    items: Vec<([DVec3; 3], u32)>,
    nodes: Vec<(DVec3, DVec3, u32, u32)>,
}

impl Bvh {
    pub fn new(tris: impl Iterator<Item = [DVec3; 3]>) -> Bvh {
        let mut b = Bvh {
            items: tris.zip(0..).collect(),
            nodes: Vec::new(),
        };
        let n = b.items.len();
        b.build(0, n);
        b
    }

    /// A leaf is (lo, hi, start, count); an inner node has count 0 and `start` = right child.
    fn build(&mut self, from: usize, to: usize) -> u32 {
        let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for (t, _) in &self.items[from..to] {
            for p in t {
                lo = lo.min(*p);
                hi = hi.max(*p);
            }
        }
        let me = self.nodes.len() as u32;
        self.nodes.push((lo, hi, from as u32, (to - from) as u32));
        if to - from > 4 {
            let e = hi - lo;
            let axis = if e.x >= e.y && e.x >= e.z {
                0
            } else if e.y >= e.z {
                1
            } else {
                2
            };
            let mid = (from + to) / 2;
            let key = |t: &[DVec3; 3]| t[0][axis] + t[1][axis] + t[2][axis];
            self.items[from..to].select_nth_unstable_by(mid - from, |a, b| {
                key(&a.0).total_cmp(&key(&b.0)).then(a.1.cmp(&b.1))
            });
            self.build(from, mid);
            let right = self.build(mid, to);
            self.nodes[me as usize].2 = right;
            self.nodes[me as usize].3 = 0;
        }
        me
    }

    /// The closest point on any item, and that item's number.
    pub fn closest(&self, p: DVec3) -> (DVec3, u32) {
        let mut best = (f64::INFINITY, p, 0);
        if !self.items.is_empty() {
            self.search(0, p, &mut best);
        }
        (best.1, best.2)
    }

    fn search(&self, n: usize, p: DVec3, best: &mut (f64, DVec3, u32)) {
        let (_, _, start, count) = self.nodes[n];
        if count > 0 {
            for (t, id) in &self.items[start as usize..(start + count) as usize] {
                let q = closest_on(p, t);
                let d = p.distance_squared(q);
                if d < best.0 {
                    *best = (d, q, *id);
                }
            }
            return;
        }
        let gap = |i: usize| {
            let (lo, hi, ..) = self.nodes[i];
            p.distance_squared(p.clamp(lo, hi))
        };
        let (mut a, mut b) = (n + 1, start as usize);
        let (mut da, mut db) = (gap(a), gap(b));
        if db < da {
            std::mem::swap(&mut a, &mut b);
            std::mem::swap(&mut da, &mut db);
        }
        if da < best.0 {
            self.search(a, p, best);
        }
        if db < best.0 {
            self.search(b, p, best);
        }
    }
}

fn closest_on(p: DVec3, t: &[DVec3; 3]) -> DVec3 {
    let [a, b, c] = *t;
    let segment = |a: DVec3, b: DVec3| {
        let d = b - a;
        a + d * ((p - a).dot(d) / d.length_squared().max(1e-30)).clamp(0.0, 1.0)
    };
    let n = (b - a).cross(c - a);
    let nn = n.length_squared();
    if nn > 1e-24 {
        let q = p - n * ((p - a).dot(n) / nn);
        let inside = [(a, b), (b, c), (c, a)]
            .iter()
            .all(|&(u, v)| (v - u).cross(q - u).dot(n) >= 0.0);
        if inside {
            return q;
        }
    }
    [segment(a, b), segment(b, c), segment(c, a)]
        .into_iter()
        .min_by(|x, y| p.distance_squared(*x).total_cmp(&p.distance_squared(*y)))
        .unwrap_or(a)
}

pub(super) fn shrinkwrap(base: &MeshData, onto: &MeshData, offset: f64) -> RezeResult<MeshData> {
    let target = Topo::of(onto);
    if target.t.is_empty() {
        return Err(bad("shrinkwrap: the target shape is empty"));
    }
    let tree = Bvh::new((0..target.t.len()).map(|i| target.t[i].map(|v| target.v[v as usize])));
    let normals = target.vertex_normals();
    let mut shape = Deform::refined(base.clone(), extent(base) / 48.0)?;
    shape.topo.v.par_iter_mut().for_each(|v| {
        let (q, id) = tree.closest(*v);
        // blend the corner normals, so the offset surface does not split at target edges
        let tri = target.t[id as usize];
        let [a, b, c] = tri.map(|i| target.v[i as usize]);
        let area = (b - a).cross(c - a);
        let nn = area.length_squared().max(1e-30);
        let wb = (q - a).cross(c - a).dot(area) / nn;
        let wc = (b - a).cross(q - a).dot(area) / nn;
        let n = normals[tri[0] as usize] * (1.0 - wb - wc)
            + normals[tri[1] as usize] * wb
            + normals[tri[2] as usize] * wc;
        let n = n.normalize_or(area.normalize_or_zero());
        // many points can share one closest point; keeping 1% of their sideways spread
        // stops them from fusing, so a closed shape stays closed
        let d = *v - q;
        *v = q + (d - n * d.dot(n)) * 0.01 + n * offset;
    });
    shape.mesh()
}
