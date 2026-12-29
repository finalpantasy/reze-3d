//! Makes the first skin even: merges points where the skin is flat, turns edges, slides points.

use glam::DVec3;
use rayon::prelude::*;

use crate::body::Skin;
use crate::field::Field;
use crate::grid::settle;
use crate::net::{fans, run, Fan, Job, GONE};

/// The skin may turn this much along one triangle edge.
const TURN: f64 = 0.24;

struct Net<'a> {
    s: &'a mut Skin,
    fans: Vec<Fan>,
}

impl<'a> Net<'a> {
    fn new(s: &'a mut Skin) -> Option<Net<'a>> {
        let fans = fans(s)?;
        Some(Net { s, fans })
    }

    fn neighbors(&self, v: u32, out: &mut Vec<u32>) {
        out.clear();
        for t in self.fans[v as usize].list() {
            for u in self.s.tris[*t as usize] {
                if u != v && !out.contains(&u) {
                    out.push(u);
                }
            }
        }
    }

    /// Merges the ends of short edges until edges are about as long as `want` asks.
    fn merge(&mut self, want: &mut [f64], size: f64) {
        for round in 0..10 {
            // short ones go first, so the result stays even
            let part = if round < 6 { 0.5 + 0.045 * round as f64 } else { 0.74 };
            let n = run(self.s, &mut self.fans, want, size, round % 2 == 1, Job::Merge(part));
            if round >= 7 && n * 300 < self.s.p.len() {
                break;
            }
        }
    }

    /// Turns edges so that triangles get even corners and points about six neighbors.
    fn turn(&mut self, want: &mut [f64], size: f64) {
        for round in 0..3 {
            let n = run(self.s, &mut self.fans, want, size, round % 2 == 1, Job::Turn);
            if round > 0 && n * 300 < self.s.tris.len() {
                break;
            }
        }
    }

    /// Slides points along the skin toward the middle of their neighbors.
    fn slide(&mut self, field: &Field, h: f64, rounds: usize, want: &[f64]) {
        for round in 0..rounds {
            let s = &*self.s;
            let moved: Vec<(DVec3, DVec3)> = (0..s.p.len())
                .into_par_iter()
                .with_min_len(128)
                .map(|i| {
                    let (p, n) = (s.p[i], s.n[i]);
                    let fan = self.fans[i].list();
                    if fan.is_empty() || s.fixed[i] {
                        return (p, n);
                    }
                    let (mut mid, mut all) = (DVec3::ZERO, 0.0);
                    for t in fan {
                        let tri = s.tris[*t as usize];
                        let q = tri.map(|k| s.p[k as usize]);
                        let c = (q[0] + q[1] + q[2]) / 3.0;
                        let goal = tri.iter().map(|k| want[*k as usize]).sum::<f64>();
                        let area = (q[1] - q[0]).cross(q[2] - q[0]).length() / (goal * goal);
                        mid += c * area;
                        all += area;
                    }
                    let d = mid / all.max(1e-30) - p;
                    let d = d - n * n.dot(d);
                    let near = &s.near[s.zone[i] as usize];
                    let steps = if rounds > 1 && round + 1 == rounds { 2 } else { 1 };
                    let q = p + d * 0.75;
                    // stay where the local list of shapes is good
                    let (q, m) = settle(field, near, q, h, steps);
                    if m.dot(n) < 0.5 {
                        return (p, n);
                    }
                    (q, m)
                })
                .collect();
            for (i, (p, n)) in moved.into_iter().enumerate() {
                self.s.p[i] = p;
                self.s.n[i] = n;
            }
        }
    }

    /// Points that ended up in one place step apart again.
    fn part(&mut self, size: f64) {
        let mut near = Vec::new();
        for _ in 0..4 {
            let mut close = 0;
            for a in 0..self.s.p.len() as u32 {
                if self.fans[a as usize].len == 0 {
                    continue;
                }
                self.neighbors(a, &mut near);
                let p = self.s.p[a as usize];
                if near.iter().all(|b| (self.s.p[*b as usize] - p).length_squared() > (0.01 * size).powi(2)) {
                    continue;
                }
                let mid = near.iter().map(|b| self.s.p[*b as usize]).sum::<DVec3>() / near.len() as f64;
                self.s.p[a as usize] = p.lerp(mid, 0.15);
                close += 1;
            }
            if close == 0 {
                break;
            }
        }
    }

    /// The edge length each point asks for: short where the skin turns, long where it is flat.
    fn wanted(&self, size: f64, flat: f64) -> Vec<f64> {
        let s = &*self.s;
        let mut want: Vec<f64> = (0..s.p.len())
            .into_par_iter()
            .with_min_len(256)
            .map(|i| {
                if s.fixed[i] {
                    return size;
                }
                let mut bend: f64 = 0.0;
                for t in self.fans[i].list() {
                    for k in s.tris[*t as usize] {
                        if k as usize != i {
                            let e = (s.p[k as usize] - s.p[i]).length().max(size * 0.3);
                            bend = bend.max((s.n[k as usize] - s.n[i]).length() / e);
                        }
                    }
                }
                (TURN / bend.max(1e-9)).clamp(size, flat)
            })
            .collect();
        // sizes change gradually from one triangle to the next
        for _ in 0..((flat / size).log2().ceil() as usize * 4).clamp(2, 12) {
            want = (0..want.len())
                .into_par_iter()
                .with_min_len(256)
                .map(|i| {
                    let mut w = want[i];
                    for t in self.fans[i].list() {
                        for k in s.tris[*t as usize] {
                            let e = (s.p[k as usize] - s.p[i]).length();
                            w = w.min(want[k as usize] + 0.25 * e);
                        }
                    }
                    w
                })
                .collect();
        }
        want
    }
}

pub fn tidy(skin: &mut Skin, field: &Field, size: f64, flat: f64) {
    let Some(mut net) = Net::new(skin) else { return };
    let mut want = vec![size; net.s.p.len()];
    net.slide(field, size, 1, &want);
    if flat > size * 1.05 {
        want = net.wanted(size, flat);
        net.merge(&mut want, size);
        net.turn(&mut want, size);
        net.slide(field, size, 3, &want);
        net.turn(&mut want, size);
    } else {
        net.turn(&mut want, size);
    }
    net.slide(field, size, 3, &want);
    net.turn(&mut want, size);
    net.slide(field, size, 2, &want);
    net.part(size);
    drop(net);
    // points in use, in order
    skin.tris.retain(|t| *t != GONE);
    let mut to = vec![u32::MAX; skin.p.len()];
    let mut from = Vec::new();
    for t in &mut skin.tris {
        for v in t.iter_mut() {
            let i = *v as usize;
            if to[i] == u32::MAX {
                to[i] = from.len() as u32;
                from.push(i);
            }
            *v = to[i];
        }
    }
    skin.p = from.iter().map(|i| skin.p[*i]).collect();
    skin.n = from.iter().map(|i| skin.n[*i]).collect();
    skin.fixed = from.iter().map(|i| skin.fixed[*i]).collect();
    skin.zone = from.iter().map(|i| skin.zone[*i]).collect();
}
