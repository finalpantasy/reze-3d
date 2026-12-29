//! Smooth subdivision (Catmull-Clark) with creases of any sharpness, inside an edit.

use super::poly::{edge, Edge, Mesh, Poly, Uv};
use super::{bad, Kind, State};
use glam::DVec3;
use rayon::prelude::*;
use reze_types::RezeResult;
use std::collections::HashMap;

/// Levels an edge with a crease between 0 and 1 stays sharp; 1 stays sharp for good.
fn levels(crease: f64) -> f64 {
    if crease >= 1.0 { f64::INFINITY } else { crease * 3.0 }
}

impl Mesh {
    /// Every face with one outline that its middle can see: anything else is cut into triangles.
    fn star_faces(&mut self) -> RezeResult<()> {
        let m = &*self;
        let cut: Vec<Option<Vec<[u32; 3]>>> = m
            .f
            .par_iter()
            .map(|f| {
                let r = &f.rings[0];
                if f.rings.len() == 1 && r.len() < 5 {
                    return Ok(None);
                }
                let c = r.iter().map(|c| m.at(c.0)).sum::<DVec3>() / r.len() as f64;
                let seen = |i: usize| {
                    let (a, b) = (m.at(r[i].0) - c, m.at(r[(i + 1) % r.len()].0) - c);
                    a.cross(b).dot(f.n) > 0.0
                };
                if f.rings.len() == 1 && (0..r.len()).all(seen) {
                    return Ok(None);
                }
                m.triangles(f).map(Some).ok_or_else(|| {
                    let c = m.center(f);
                    bad(format!("the face near ({:.3}, {:.3}, {:.3}) m has an outline that crosses itself", c.x, c.y, c.z))
                })
            })
            .collect::<RezeResult<_>>()?;
        if cut.iter().all(Option::is_none) {
            return Ok(());
        }
        let old = std::mem::take(&mut self.f);
        for (f, t) in old.into_iter().zip(cut) {
            let Some(t) = t else {
                self.f.push(f);
                continue;
            };
            let uv: HashMap<u32, Uv> = f.corners().collect();
            self.f.extend(t.into_iter().map(|t| Poly { rings: vec![t.iter().map(|v| (*v, uv[v])).collect()], ..f.clone() }));
        }
        Ok(())
    }

    /// One level: every face becomes one four-sided face per corner.
    fn subdivide_once(&mut self) {
        struct Rim {
            e: Edge,
            faces: u32,
            sum: DVec3,
        }
        #[derive(Clone, Copy, Default)]
        struct At {
            faces: DVec3,
            mids: DVec3,
            nf: u32,
            ne: u32,
            ends: DVec3,
            sharp: u32,
            level: f64,
        }
        let mids: Vec<DVec3> = self
            .f
            .par_iter()
            .map(|f| f.rings[0].iter().map(|c| self.at(c.0)).sum::<DVec3>() / f.rings[0].len() as f64)
            .collect();
        let mut id: HashMap<Edge, u32> = HashMap::with_capacity(self.f.len() * 2);
        let mut edges: Vec<Rim> = Vec::with_capacity(self.f.len() * 2);
        let mut at = vec![At::default(); self.v.len()];
        for (f, &c) in self.f.iter().zip(&mids) {
            for (a, b) in f.sides() {
                let e = *id.entry(edge(a, b)).or_insert_with(|| {
                    edges.push(Rim { e: edge(a, b), faces: 0, sum: DVec3::ZERO });
                    edges.len() as u32 - 1
                });
                edges[e as usize].faces += 1;
                edges[e as usize].sum += c;
                at[a as usize].faces += c;
                at[a as usize].nf += 1;
            }
        }
        let level = |r: &Rim| if r.faces == 2 { self.hard.get(&r.e).copied().unwrap_or(0.0) } else { f64::INFINITY };
        let first = self.v.len() as u32;
        let mut new: Vec<DVec3> = Vec::with_capacity(edges.len() + mids.len());
        let mut hard: HashMap<Edge, f64> = HashMap::new();
        for (i, r) in edges.iter().enumerate() {
            let (a, b) = (self.at(r.e.0), self.at(r.e.1));
            let (mid, s) = ((a + b) / 2.0, level(r));
            new.push(if s >= 1.0 { mid } else { ((a + b + r.sum) / 4.0).lerp(mid, s) });
            for (v, o) in [(r.e.0, b), (r.e.1, a)] {
                let k = &mut at[v as usize];
                k.mids += mid;
                k.ne += 1;
                if s > 0.0 {
                    k.sharp += 1;
                    k.ends += o;
                    k.level += s;
                }
                if s > 1.0 {
                    hard.insert(edge(v, first + i as u32), s - 1.0);
                }
            }
        }
        let moved: Vec<DVec3> = self
            .v
            .par_iter()
            .zip(&at)
            .map(|(&p, k)| {
                if k.nf == 0 {
                    return p;
                }
                let n = k.ne as f64;
                let smooth = (k.faces / k.nf as f64 + k.mids / n * 2.0 + p * (n - 3.0)) / n;
                // the corner of a sheet stays a corner
                let held = match k.sharp {
                    0 | 1 => return smooth,
                    2 if k.nf > 1 => (p * 6.0 + k.ends) / 8.0,
                    _ => p,
                };
                let s = k.level / k.sharp as f64;
                if s >= 1.0 { held } else { smooth.lerp(held, s) }
            })
            .collect();
        self.v = moved;
        self.v.extend(new);
        self.v.extend(&mids);
        let middle = first + edges.len() as u32;
        self.f = self
            .f
            .par_iter()
            .enumerate()
            .flat_map_iter(|(k, f)| {
                let r = &f.rings[0];
                let n = r.len();
                let half = |i: usize| {
                    let (a, b) = (r[i % n], r[(i + 1) % n]);
                    (first + id[&edge(a.0, b.0)], a.1.midpoint(b.1))
                };
                let mean = Uv::mean(r);
                (0..n)
                    .map(|i| Poly {
                        rings: vec![vec![r[i], half(i), (middle + k as u32, mean), half(i + n - 1)]],
                        slot: f.slot,
                        sel: f.sel,
                        made: true,
                        ..Default::default()
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        self.hard = hard;
    }
}

impl State {
    /// Chosen edges keep this much of their edge when the shape is subdivided: 0 round, 1 sharp.
    pub fn crease_edges(&mut self, crease: f64) -> RezeResult<()> {
        self.need(Kind::Edges)?;
        if !(0.0..=1.0).contains(&crease) {
            return Err(bad(format!("the sharpness must be from 0 (round) to 1 (stays sharp), not {crease}")));
        }
        for &e in &self.edges {
            if crease > 0.0 {
                self.mesh.hard.insert(e, levels(crease));
            } else {
                self.mesh.hard.remove(&e);
            }
        }
        Ok(())
    }

    pub fn subdivide(&mut self, times: u32) -> RezeResult<()> {
        if !(1..=6).contains(&times) {
            return Err(bad(format!("the number of times must be 1 to 6, not {times}")));
        }
        self.mesh.star_faces()?;
        let corners: usize = self.mesh.f.iter().map(|f| f.rings[0].len()).sum();
        let total = corners.saturating_mul(4usize.pow(times - 1));
        if total > super::MAX_FACES {
            return Err(bad(format!(
                "{times} times would make {total} faces (limit {}); use fewer times",
                super::MAX_FACES
            )));
        }
        for _ in 0..times {
            self.mesh.subdivide_once();
        }
        // old edges and points are gone; chosen faces stay chosen with their parts
        if self.kind != Kind::Faces {
            self.clear();
        }
        Ok(())
    }
}
