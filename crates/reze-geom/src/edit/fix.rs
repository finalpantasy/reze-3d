//! Repair: weld, close holes, remove inner faces, turn faces outward, drop faces without area.

use super::bvh::Tree;
use super::poly::{edge, weld_points, Edge, Mesh, Uv};
use super::{bad, State};
use glam::DVec3;
use rayon::prelude::*;
use reze_types::RezeResult;
use std::collections::{BTreeMap, HashMap};

// Several welded borders can name the same edge. Never weaken an existing
// crease, whichever side supplies the surviving vertex IDs.
fn keep_crease(hard: &mut HashMap<Edge, f64>, a: u32, b: u32, sharpness: f64) {
    if a != b {
        let h = hard.entry(edge(a, b)).or_default();
        *h = h.max(sharpness);
    }
}

// A border needs the directions present. Facing also needs the two face IDs,
// but never follows edges with a third side. Neither needs full selection links.
#[derive(Default)]
struct Incidence {
    faces: [u32; 2],
    count: u8,
    directions: u8,
}

fn incidences(m: &Mesh) -> HashMap<Edge, Incidence> {
    let mut sides = HashMap::with_capacity(m.f.len() * 2);
    for (i, f) in m.f.iter().enumerate() {
        for (a, b) in f.sides() {
            let s: &mut Incidence = sides.entry(edge(a, b)).or_default();
            if s.count < 2 {
                s.faces[s.count as usize] = i as u32;
            }
            s.count = s.count.saturating_add(1);
            s.directions |= if a < b { 1 } else { 2 };
        }
    }
    sides
}

// A single X sweep visits every border point for every edge of a YZ sheet.
// Split on each range's widest axis instead. Median splits bound recursion
// even with many identical coordinates or a distant loose part.
struct Point {
    id: u32,
    axis: u8,
}

impl Point {
    const LEAF: usize = 16;

    fn partition(m: &Mesh, points: &mut [Point]) {
        if points.len() <= Self::LEAF {
            return;
        }
        let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for p in points.iter() {
            let q = m.at(p.id);
            (lo, hi) = (lo.min(q), hi.max(q));
        }
        let d = hi - lo;
        let k = if d.x >= d.y && d.x >= d.z { 0 } else if d.y >= d.z { 1 } else { 2 };
        let mid = points.len() / 2;
        let (left, pivot, right) = points.select_nth_unstable_by(mid, |a, b| m.at(a.id)[k].total_cmp(&m.at(b.id)[k]));
        pivot.axis = k as u8;
        Self::partition(m, left);
        Self::partition(m, right);
    }

    fn visit(m: &Mesh, points: &[Point], lo: DVec3, hi: DVec3, hit: &mut impl FnMut(u32)) {
        if points.len() <= Self::LEAF {
            for p in points {
                hit(p.id);
            }
            return;
        }
        let mid = points.len() / 2;
        let p = &points[mid];
        let k = p.axis as usize;
        let plane = m.at(p.id)[k];
        if lo[k] <= plane {
            Self::visit(m, &points[..mid], lo, hi, hit);
        }
        if hi[k] >= plane {
            Self::visit(m, &points[mid + 1..], lo, hi, hit);
        }
        if lo[k] <= plane && hi[k] >= plane {
            hit(p.id);
        }
    }
}

fn border_cuts(m: &Mesh, d: f64, used: &mut [bool]) -> BTreeMap<Edge, Vec<(f64, u32)>> {
    // As in open_edges, any reverse side closes the edge. Repeated sides
    // in one direction still form a single candidate.
    let mut open = Vec::new();
    used.fill(false);
    for ((a, b), s) in incidences(m) {
        if a != b && s.directions != 3 {
            open.push((a, b));
            used[a as usize] = true;
            used[b as usize] = true;
        }
    }
    let mut cuts: BTreeMap<Edge, Vec<(f64, u32)>> = BTreeMap::new();
    if open.is_empty() {
        return cuts;
    }
    let mut points: Vec<_> = used.iter().enumerate()
        .filter(|(_, yes)| **yes)
        .map(|(i, _)| Point { id: i as u32, axis: 0 }).collect();
    Point::partition(m, &mut points);
    for e in open {
        let (a, b) = (m.at(e.0), m.at(e.1));
        let l = a.distance(b);
        if l < d {
            continue;
        }
        let (lo, hi) = (a.min(b) - d, a.max(b) + d);
        // Only prune well outside the segment box. Retain the original X
        // interval and projection test, including points exactly at d.
        let pad = a.abs().max(b.abs()).max(DVec3::splat(d.max(1.0))) * (8.0 * f64::EPSILON);
        Point::visit(m, &points, lo - pad, hi + pad, &mut |p| {
            if p == e.0 || p == e.1 {
                return;
            }
            let q = m.at(p);
            if q.x < lo.x || q.x > hi.x {
                return;
            }
            let t = (q - a).dot(b - a) / (l * l);
            if t > 0.0 && t < 1.0 && q.distance(a.lerp(b, t)) <= d {
                cuts.entry(e).or_default().push((t, p));
            }
        });
    }
    // Equal projections must retain the old X / vertex ID order when
    // split_edges stably orders the cuts along each edge.
    for list in cuts.values_mut() {
        list.sort_unstable_by(|&(_, a), &(_, b)| m.at(a).x.total_cmp(&m.at(b).x).then(a.cmp(&b)));
    }
    cuts
}

impl State {
    pub fn weld(&mut self, d: f64) -> RezeResult<()> {
        if !(d > 0.0 && d.is_finite()) {
            return Err(bad("the distance must be more than zero"));
        }
        let m = &mut self.mesh;
        // Keep the original vertex order: weld_points chooses an earlier
        // representative. Removed faces may have left unused points behind.
        let mut used = vec![false; m.v.len()];
        for f in &m.f {
            for (i, _) in f.corners() {
                used[i as usize] = true;
            }
        }
        let mut map: Vec<u32> = (0..m.v.len() as u32).collect();
        if used.iter().all(|&x| x) {
            for (id, r) in map.iter_mut().zip(weld_points(&m.v, d)) {
                *id = r as u32;
            }
        } else {
            let ids: Vec<_> = map.iter().copied().filter(|&i| used[i as usize]).collect();
            let at: Vec<_> = ids.iter().map(|&i| m.at(i)).collect();
            for (&id, r) in ids.iter().zip(weld_points(&at, d)) {
                map[id as usize] = ids[r];
            }
        }
        if !m.hard.is_empty() {
            for ((a, b), h) in std::mem::take(&mut m.hard) {
                keep_crease(&mut m.hard, map[a as usize], map[b as usize], h);
            }
        }
        for f in &mut m.f {
            for r in &mut f.rings {
                r.iter_mut().for_each(|c| c.0 = map[c.0 as usize]);
                clean(r);
            }
            if f.rings[0].len() < 3 {
                f.rings.clear();
            }
            f.rings.retain(|r| r.len() > 2);
        }
        m.f.retain(|f| !f.rings.is_empty());
        if m.f.is_empty() {
            return Err(bad(format!("{d} m is larger than the whole shape; use a smaller distance")));
        }
        drop(map);
        // points of one open border that lie on an open edge of another
        for _ in 0..4 {
            let mut cuts = border_cuts(m, d, &mut used);
            if cuts.is_empty() {
                break;
            }
            // A long border can land on shorter edges that already have
            // creases. Combine them after split_edges has ordered the cuts.
            let hard = std::mem::take(&mut m.hard);
            m.split_edges(&mut cuts);
            for ((mut a, b), h) in hard {
                if let Some(points) = cuts.get(&(a, b)) {
                    for &(_, p) in points {
                        keep_crease(&mut m.hard, a, p, h);
                        a = p;
                    }
                }
                keep_crease(&mut m.hard, a, b, h);
            }
        }
        m.refresh_all();
        m.drop_slivers(m.size * 1e-7);
        self.clear();
        Ok(())
    }

    pub fn close_holes(&mut self, longest: Option<f64>) -> RezeResult<()> {
        let open = self.mesh.open_edges();
        if open.is_empty() {
            self.clear();
            return Ok(());
        }
        let (loops, _) = State::loops(&open);
        let around = |l: &Vec<u32>| {
            (0..l.len()).map(|i| self.mesh.at(l[i]).distance(self.mesh.at(l[(i + 1) % l.len()]))).sum::<f64>()
        };
        let sizes: Vec<f64> = loops.iter().map(around).collect();
        let fit: Vec<Vec<u32>> = loops
            .into_iter()
            .zip(&sizes)
            .filter(|(_, s)| longest.is_none_or(|x| **s <= x))
            .map(|x| x.0)
            .collect();
        if fit.is_empty() {
            return Err(bad(match sizes.iter().copied().reduce(f64::min) {
                Some(s) => format!("the smallest hole is {s:.4} m around; allow at least that"),
                None => "the open borders do not run around a hole; try |> weld(0.1mm) first".into(),
            }));
        }
        self.cap(fit);
        self.choose_made();
        Ok(())
    }

    pub fn drop_slivers(&mut self) -> RezeResult<()> {
        let m = &mut self.mesh;
        for f in &mut m.f {
            f.rings.iter_mut().for_each(clean);
            if f.rings[0].len() < 3 {
                f.rings.clear();
            }
            f.rings.retain(|r| r.len() > 2);
        }
        m.f.retain(|f| !f.rings.is_empty());
        m.drop_slivers(m.size * 1e-6);
        self.clear();
        Ok(())
    }

    fn tree(&self) -> Tree {
        let m = &self.mesh;
        Tree::new(m.f.iter().flat_map(|f| m.triangles(f).unwrap_or_default()).map(|t| t.map(|v| m.at(v))).collect())
    }

    pub fn remove_inner(&mut self) -> RezeResult<()> {
        let t = self.tree();
        let m = &self.mesh;
        let off = m.size * 1e-6;
        let inner: Vec<bool> = m
            .f
            .par_iter()
            .map(|f| t.depth(m.inner_point(f) + f.n * off, f.n) != 0)
            .collect();
        if inner.iter().all(|x| *x) {
            return Err(bad("every face counts as inside; the faces may be inside out, so use fix_facing() first"));
        }
        let mut k = 0;
        self.mesh.f.retain(|_| {
            k += 1;
            !inner[k - 1]
        });
        // where bodies touched, their open rims now meet
        if inner.iter().any(|x| *x) {
            self.weld(off * 20.0)?;
        }
        self.clear();
        Ok(())
    }

    pub fn fix_facing(&mut self) -> RezeResult<()> {
        let m = &self.mesh;
        let sides = incidences(m);
        let n = m.f.len();
        let mut flip = vec![false; n];
        let mut body = vec![usize::MAX; n];
        let mut bodies: Vec<(Vec<usize>, bool)> = Vec::new();
        for s in 0..n {
            if body[s] != usize::MAX {
                continue;
            }
            body[s] = bodies.len();
            let (mut g, mut k, mut turned) = (vec![s], 0, false);
            while k < g.len() {
                let f = g[k];
                k += 1;
                for (a, b) in m.f[f].sides() {
                    let side = &sides[&edge(a, b)];
                    if side.count != 2 {
                        continue;
                    }
                    let [x, y] = side.faces;
                    let o = if x as usize == f { y } else { x } as usize;
                    if body[o] != usize::MAX {
                        continue;
                    }
                    let same = side.directions != 3;
                    flip[o] = flip[f] ^ same;
                    turned |= same;
                    body[o] = bodies.len();
                    g.push(o);
                }
            }
            bodies.push((g, turned));
        }
        drop(sides);
        // turn every body so that it holds a positive volume; a clean cavity inside another stays
        let mut tree = None;
        for (g, turned) in &bodies {
            let o = m.at(m.f[g[0]].rings[0][0].0);
            let mut volume = 0.0;
            for &i in g {
                let k = if flip[i] { -1.0 } else { 1.0 };
                let f = &m.f[i];
                volume += k * m.area_normal(f).dot(m.at(f.rings[0][0].0) - o);
            }
            if volume < 0.0 {
                let f = &m.f[g[0]];
                // in front of a clean cavity wall is nothing; in front of an inside-out body is its own body
                let cavity = !turned
                    && bodies.len() > 1
                    && tree.get_or_insert_with(|| self.tree()).depth(m.inner_point(f) + f.n * (m.size * 1e-6), f.n) == 0;
                if !cavity {
                    g.iter().for_each(|&i| flip[i] ^= true);
                }
            }
        }
        let m = &mut self.mesh;
        for (f, _) in m.f.iter_mut().zip(&flip).filter(|x| *x.1) {
            for r in &mut f.rings {
                r.reverse();
            }
            f.dirty = true;
        }
        m.refresh_all();
        self.clear();
        Ok(())
    }
}

/// Drops repeated points and there-and-back spikes.
fn clean(r: &mut Vec<(u32, Uv)>) {
    loop {
        let n = r.len();
        if n < 3 {
            return;
        }
        let hit = (0..n).find(|&i| r[i].0 == r[(i + 1) % n].0 || r[i].0 == r[(i + 2) % n].0);
        match hit {
            Some(i) if r[i].0 == r[(i + 1) % n].0 => {
                r.remove((i + 1) % n);
            }
            Some(i) => {
                let (a, b) = ((i + 1) % n, (i + 2) % n);
                r.remove(a.max(b));
                r.remove(a.min(b));
            }
            None => return,
        }
    }
}
