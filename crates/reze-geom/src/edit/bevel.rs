//! Bevel of chosen edges only. Every face keeps its plane: its corners slide back, each chosen
//! edge becomes a rounded strip, and corners where strips meet get a rounded patch.

use super::poly::{edge, Edge, Mesh, Poly, Uv};
use super::shape::{miter, uv_out};
use super::{bad, Kind, State};
use glam::DVec3;
use reze_types::RezeResult;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::f64::consts::{PI, TAU};

type Corner = (usize, usize, usize);

fn turn_toward(a: DVec3, b: DVec3, t: f64) -> DVec3 {
    let angle = a.dot(b).clamp(-1.0, 1.0).acos();
    let s = angle.sin();
    if s < 1e-6 {
        return a.lerp(b, t).normalize_or_zero();
    }
    a * (((1.0 - t) * angle).sin() / s) + b * ((t * angle).sin() / s)
}

/// One corner of a face at the point being worked on: next point, previous point.
struct Turn {
    at: Corner,
    q: u32,
    p: u32,
    n: DVec3,
}

struct Work<'a> {
    m: &'a mut Mesh,
    w: f64,
    steps: usize,
    swap: HashMap<Corner, Vec<u32>>,
    rows: HashMap<(u32, u32), Vec<u32>>,
    /// New corner faces, with the face whose look and texture they take.
    patches: Vec<(Vec<u32>, usize)>,
    normal: HashMap<u32, DVec3>,
}

impl Work<'_> {
    /// Points from `a` to `b` on an arc that touches both faces and bulges toward `tip`.
    fn arc(&mut self, a: u32, b: u32, tip: DVec3, na: DVec3, nb: DVec3) -> Vec<u32> {
        let (pa, pb) = (self.m.at(a), self.m.at(b));
        let turn = na.dot(nb).clamp(-1.0, 1.0).acos();
        let weight = (turn * 0.5).cos();
        let mut row = vec![a];
        for s in 1..self.steps {
            let f = s as f64 / self.steps as f64;
            let (x, y) = ((f * turn * 0.5).sin(), ((1.0 - f) * turn * 0.5).sin());
            let t = if x + y > 1e-9 { x / (x + y) } else { f };
            let (i, j, k) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t) * weight, t * t);
            let v = self.m.add((pa * i + tip * j + pb * k) / (i + j + k));
            self.normal.insert(v, turn_toward(na, nb, f));
            row.push(v);
        }
        row.push(b);
        row
    }

    /// Point between two chosen edges, or between a chosen edge and an open border.
    fn between(&self, v: DVec3, fan: &[Turn], u: &[DVec3], angle: &[f64], i: usize, j: usize) -> DVec3 {
        let same = (i + 1..j).all(|k| fan[k].n.dot(fan[i].n) > 0.9999);
        if same {
            let a = fan[i].n.cross(u[i]).normalize_or_zero();
            let b = -fan[i].n.cross(u[j]).normalize_or_zero();
            return v + miter(a, b) * self.w;
        }
        // slide down the sharpest edge in between
        let t = (i + 1..j)
            .min_by(|&a, &b| fan[a - 1].n.dot(fan[a].n).total_cmp(&fan[b - 1].n.dot(fan[b].n)))
            .unwrap_or(i + 1);
        let long = |s: f64| self.w / s.sin().abs().max(0.2);
        let (a, b) = (long(angle[i..t].iter().sum()), long(angle[t..j].iter().sum()));
        v + u[t] * ((a + b) / 2.0)
    }

    fn point(&mut self, vi: u32, mut fan: Vec<Turn>, chosen: &BTreeSet<Edge>) -> RezeResult<()> {
        let closed = fan[fan.len() - 1].p == fan[0].q;
        let on = |x: u32| chosen.contains(&edge(vi, x));
        if closed {
            let Some(k) = fan.iter().position(|t| on(t.q)) else { return Ok(()) };
            fan.rotate_left(k);
        }
        let n = fan.len();
        let mut e: Vec<u32> = fan.iter().map(|t| t.q).collect();
        e.push(fan[n - 1].p);
        let v = self.m.at(vi);
        let u: Vec<DVec3> = e.iter().map(|&x| (self.m.at(x) - v).normalize_or_zero()).collect();
        let angle: Vec<f64> = (0..n)
            .map(|i| u[i].cross(u[i + 1]).dot(fan[i].n).atan2(u[i].dot(u[i + 1])).rem_euclid(TAU))
            .collect();
        let s: Vec<usize> = (0..if closed { n } else { n + 1 }).filter(|&i| on(e[i])).collect();
        let k = s.len();
        if k == 0 {
            return Ok(());
        }
        if closed && k == 1 {
            self.end(vi, v, &fan, &e, &u, &angle);
            return Ok(());
        }
        // one new point for every stretch of faces between chosen edges
        let mut stretch: Vec<(usize, usize)> = Vec::new();
        if closed {
            stretch.extend((0..k).map(|x| (s[x], if x + 1 < k { s[x + 1] } else { n })));
        } else {
            stretch.push((0, s[0]));
            stretch.extend((0..k).map(|x| (s[x], if x + 1 < k { s[x + 1] } else { n })));
        }
        let mut new = Vec::new();
        for (x, &(i, j)) in stretch.iter().enumerate() {
            let border = !closed && (x == 0 || x == stretch.len() - 1);
            let p = if border {
                let a: f64 = angle[i..j].iter().sum();
                let (along, side) = if x == 0 {
                    (u[0], -fan[j - 1].n.cross(u[j]).normalize_or_zero())
                } else {
                    (u[n], fan[i].n.cross(u[i]).normalize_or_zero())
                };
                if a < PI && a.sin() > 0.3 { v + along * (self.w / a.sin()) } else { v + side * self.w }
            } else {
                self.between(v, &fan, &u, &angle, i, j)
            };
            let id = self.m.add(p);
            let around = fan[i..j].iter().map(|t| t.n).sum::<DVec3>().normalize_or_zero();
            self.normal.insert(id, around);
            for t in &fan[i..j] {
                self.swap.insert(t.at, vec![id]);
            }
            new.push(id);
        }
        // chosen edge number x has stretch `left` on its left and `right` on its right
        let side = |x: usize| if closed { (x, (x + k - 1) % k) } else { (x + 1, x) };
        let faces = |x: usize| (fan[s[x]].n, fan[(s[x] + n - 1) % n].n);
        if closed && k == 2 {
            let (na, nb) = faces(0);
            let row = self.arc(new[0], new[1], v, na, nb);
            self.rows.insert((vi, e[s[1]]), row.iter().rev().copied().collect());
            self.rows.insert((vi, e[s[0]]), row);
            return Ok(());
        }
        let mut ring: Vec<u32> = Vec::new();
        for x in 0..k {
            let (l, r) = side(x);
            let (na, nb) = faces(x);
            let (a, b) = (self.m.at(new[l]), self.m.at(new[r]));
            let along = u[s[x]];
            let tip = if closed { v + along * ((a + b) * 0.5 - v).dot(along) } else { v };
            let row = self.arc(new[l], new[r], tip, na, nb);
            ring.extend(row.iter().skip(1).rev());
            self.rows.insert((vi, e[s[x]]), row);
        }
        if !closed {
            ring.push(new[k]);
        }
        if ring.len() > 2 {
            self.corner(ring, fan[s[0]].at.0);
        }
        Ok(())
    }

    /// The end of a chosen edge where no other chosen edge goes on.
    fn end(&mut self, vi: u32, v: DVec3, fan: &[Turn], e: &[u32], u: &[DVec3], angle: &[f64]) {
        let n = fan.len();
        let slides = |a: f64| n > 2 && a < PI && a.sin() > 0.5;
        let (sl, sr) = (slides(angle[0]), slides(angle[n - 1]));
        let left = if sl { u[1] * (self.w / angle[0].sin()) } else { fan[0].n.cross(u[0]) * self.w };
        let right = if sr {
            u[n - 1] * (self.w / angle[n - 1].sin())
        } else {
            -fan[n - 1].n.cross(u[0]) * self.w
        };
        let (l, r) = (self.m.add(v + left), self.m.add(v + right));
        let (na, nb) = (fan[0].n, fan[n - 1].n);
        let tip = v + u[0] * ((left + right) * 0.5).dot(u[0]);
        let row = self.arc(l, r, tip, na, nb);
        let back: Vec<u32> = row.iter().rev().copied().collect();
        self.rows.insert((vi, e[0]), row);
        self.swap.insert(fan[0].at, if sl { vec![l] } else { vec![vi, l] });
        self.swap.insert(fan[n - 1].at, if sr { vec![r] } else { vec![r, vi] });
        if sl && sr && n == 3 {
            let flat = back.iter().all(|&x| (self.m.at(x) - v).dot(fan[1].n).abs() < self.w * 1e-4);
            if flat {
                self.swap.insert(fan[1].at, back);
            } else {
                self.swap.insert(fan[1].at, vec![r, l]);
                if back.len() > 2 {
                    self.patches.push((back, fan[1].at.0));
                }
            }
            return;
        }
        if sl {
            self.swap.entry(fan[1].at).or_insert_with(|| vec![vi]).push(l);
        }
        if sr {
            self.swap.entry(fan[n - 2].at).or_insert_with(|| vec![vi]).insert(0, r);
        }
        let mut cap = back;
        cap.push(vi);
        self.patches.push((cap, fan[0].at.0));
    }

    /// Fills the opening where three or more strips meet with part of a ball.
    fn corner(&mut self, ring: Vec<u32>, like: usize) {
        let m = ring.len();
        if self.steps == 1 || m == 3 {
            self.patches.push((ring, like));
            return;
        }
        let at: Vec<DVec3> = ring.iter().map(|&i| self.m.at(i)).collect();
        let ns: Vec<DVec3> = ring.iter().map(|i| self.normal.get(i).copied().unwrap_or(DVec3::ZERO)).collect();
        let mid = at.iter().sum::<DVec3>() / m as f64;
        let mean = ns.iter().sum::<DVec3>() / m as f64;
        let top = mean.normalize_or_zero();
        let spread: f64 = ns.iter().map(|n| (*n - mean).length_squared()).sum();
        let radius = if spread > 1e-9 && top != DVec3::ZERO {
            at.iter().zip(&ns).map(|(p, n)| (*p - mid).dot(*n - mean)).sum::<f64>() / spread
        } else {
            0.0
        };
        let center = mid - mean * radius;
        let rings = if radius == 0.0 { 1 } else { self.steps.div_ceil(2) };
        let mut outer = ring;
        for j in 1..rings {
            let t = j as f64 / rings as f64;
            let inner: Vec<u32> = (0..m)
                .map(|k| {
                    let rest = at[k] - center - ns[k] * radius;
                    self.m.add(center + turn_toward(ns[k], top, t) * radius + rest * (1.0 - t))
                })
                .collect();
            for k in 0..m {
                let l = (k + 1) % m;
                self.patches.push((vec![outer[k], outer[l], inner[l], inner[k]], like));
            }
            outer = inner;
        }
        let c = self.m.add(center + top * radius);
        for k in 0..m {
            self.patches.push((vec![c, outer[k], outer[(k + 1) % m]], like));
        }
    }
}

impl State {
    pub fn bevel(&mut self, w: f64, steps: u32) -> RezeResult<()> {
        self.need(Kind::Edges)?;
        if !(w > 0.0 && w.is_finite()) {
            return Err(bad("the width must be more than zero"));
        }
        let chosen = std::mem::take(&mut self.edges);
        let m = &mut self.mesh;
        let mut run: HashMap<(u32, u32), Corner> = HashMap::new();
        let mut twice: HashSet<Edge> = HashSet::new();
        let ends: HashSet<u32> = chosen.iter().flat_map(|e| [e.0, e.1]).collect();
        let mut turns: BTreeMap<u32, Vec<Turn>> = BTreeMap::new();
        for (f, poly) in m.f.iter().enumerate() {
            for (r, ring) in poly.rings.iter().enumerate() {
                let n = ring.len();
                for i in 0..n {
                    let (a, b) = (ring[i].0, ring[(i + 1) % n].0);
                    if run.insert((a, b), (f, r, i)).is_some() {
                        twice.insert(edge(a, b));
                    }
                    if ends.contains(&a) {
                        turns.entry(a).or_default().push(Turn {
                            at: (f, r, i),
                            q: b,
                            p: ring[(i + n - 1) % n].0,
                            n: poly.n,
                        });
                    }
                }
            }
        }
        for &(a, b) in &chosen {
            if twice.contains(&(a, b)) {
                return Err(bad("more than two faces meet at a chosen edge; repair the shape first with |> weld(0.1mm) |> remove_inner()"));
            }
            if !run.contains_key(&(a, b)) || !run.contains_key(&(b, a)) {
                return Err(bad("a chosen edge is on an open border, which can't be rounded; add \"and not open()\""));
            }
        }
        let first = m.v.len() as u32;
        let mut work = Work {
            m,
            w,
            steps: steps.clamp(1, 32) as usize,
            swap: HashMap::new(),
            rows: HashMap::new(),
            patches: Vec::new(),
            normal: HashMap::new(),
        };
        for (v, list) in turns {
            // put the corners around the point in order; a pinched point has several rounds
            let mut by_q: BTreeMap<u32, Turn> = BTreeMap::new();
            let ps: HashSet<u32> = list.iter().map(|t| t.p).collect();
            for t in list {
                if by_q.insert(t.q, t).is_some() {
                    return Err(bad("the surface touches itself at a chosen edge; repair the shape first with |> weld(0.1mm) |> remove_inner()"));
                }
            }
            while let Some(&start) = by_q.keys().find(|q| !ps.contains(q)).or(by_q.keys().next()) {
                let mut fan = Vec::new();
                let mut q = start;
                while let Some(t) = by_q.remove(&q) {
                    q = t.p;
                    fan.push(t);
                }
                work.point(v, fan, &chosen)?;
            }
        }
        let Work { swap, rows, patches, .. } = work;
        let m = &mut self.mesh;

        // no side of a face may turn around
        let mut limit = f64::INFINITY;
        let mut place = DVec3::ZERO;
        for (f, r) in swap.keys().map(|c| (c.0, c.1)).collect::<BTreeSet<_>>() {
            let ring = &m.f[f].rings[r];
            let n = ring.len();
            for i in 0..n {
                let j = (i + 1) % n;
                let (a, b) = (m.at(ring[i].0), m.at(ring[j].0));
                let s = swap.get(&(f, r, i)).map_or(a, |c| m.at(c[c.len() - 1]));
                let e = swap.get(&(f, r, j)).map_or(b, |c| m.at(c[0]));
                let long = a.distance(b);
                let left = (e - s).dot((b - a) / long.max(1e-300));
                if left < long * (1.0 - 1e-9) {
                    let fits = w * long / (long - left);
                    if fits < limit {
                        (limit, place) = (fits, (a + b) / 2.0);
                    }
                }
            }
        }
        if limit <= w * (1.0 + 1e-6) {
            return Err(bad(format!(
                "{w} m is too wide: the edge near ({:.3}, {:.3}, {:.3}) m has room for less than {:.4} m",
                place.x, place.y, place.z, limit
            )));
        }

        let mut made = Vec::new();
        for &(a, b) in &chosen {
            let (f, ..) = run[&(a, b)];
            let left = &m.f[f];
            let ra = &rows[&(a, b)];
            let rb: Vec<u32> = rows[&(b, a)].iter().rev().copied().collect();
            let (ua, ub) = (m.uv_at(left, m.at(ra[0])), m.uv_at(left, m.at(rb[0])));
            let out = uv_out(m, left, ua, ub);
            let mut t = 0.0;
            let put = |u: Uv, t: f64| u.offset(out, t);
            for s in 0..ra.len() - 1 {
                let l = t + (m.at(ra[s]).distance(m.at(ra[s + 1])) + m.at(rb[s]).distance(m.at(rb[s + 1]))) / 2.0;
                made.push(Poly::new(
                    vec![(rb[s], put(ub, t)), (ra[s], put(ua, t)), (ra[s + 1], put(ua, l)), (rb[s + 1], put(ub, l))],
                    left.slot,
                ));
                t = l;
            }
        }
        for (ring, like) in patches {
            let f = &m.f[like];
            made.push(Poly::new(ring.iter().map(|&v| (v, m.uv_at(f, m.at(v)))).collect(), f.slot));
        }
        for f in swap.keys().map(|c| c.0).collect::<BTreeSet<_>>() {
            let old = &m.f[f];
            let rings = old
                .rings
                .iter()
                .enumerate()
                .map(|(r, ring)| {
                    let mut out = Vec::with_capacity(ring.len() + 4);
                    for (i, c) in ring.iter().enumerate() {
                        match swap.get(&(f, r, i)) {
                            Some(l) => out.extend(l.iter().map(|&v| (v, if v < first { c.1 } else { m.uv_at(old, m.at(v)) }))),
                            None => out.push(*c),
                        }
                    }
                    out
                })
                .collect();
            m.f[f].rings = rings;
            m.f[f].dirty = true;
        }
        m.f.extend(made);
        self.crease = 50.0;
        self.choose_made();
        Ok(())
    }
}
