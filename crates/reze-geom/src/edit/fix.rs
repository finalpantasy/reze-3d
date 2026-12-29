//! Repair: weld, close holes, remove inner faces, turn faces outward, drop faces without area.

use super::bvh::Tree;
use super::pick::Links;
use super::poly::{edge, weld_points, Edge, Uv};
use super::{bad, State};
use glam::DVec3;
use rayon::prelude::*;
use reze_types::RezeResult;
use std::collections::{BTreeMap, BTreeSet, HashSet};

impl State {
    pub fn weld(&mut self, d: f64) -> RezeResult<()> {
        if !(d > 0.0 && d.is_finite()) {
            return Err(bad("the distance must be more than zero"));
        }
        let m = &mut self.mesh;
        let used: BTreeSet<u32> = m.f.iter().flat_map(|f| f.corners().map(|c| c.0)).collect();
        let ids: Vec<u32> = used.into_iter().collect();
        let at: Vec<DVec3> = ids.iter().map(|&i| m.at(i)).collect();
        let to = weld_points(&at, d);
        let mut map: Vec<u32> = (0..m.v.len() as u32).collect();
        for (i, r) in to.iter().enumerate() {
            map[ids[i] as usize] = ids[*r];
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
        // points of one open border that lie on an open edge of another
        for _ in 0..4 {
            let open: BTreeSet<Edge> = m.open_edges().into_iter().map(|(a, b)| edge(a, b)).collect();
            if open.is_empty() {
                break;
            }
            let mut pts: Vec<u32> = open.iter().flat_map(|e| [e.0, e.1]).collect::<BTreeSet<_>>().into_iter().collect();
            pts.sort_by(|&a, &b| m.at(a).x.total_cmp(&m.at(b).x).then(a.cmp(&b)));
            let mut cuts: BTreeMap<Edge, Vec<(f64, u32)>> = BTreeMap::new();
            for &e in &open {
                let (a, b) = (m.at(e.0), m.at(e.1));
                let l = a.distance(b);
                if l < d {
                    continue;
                }
                let from = pts.partition_point(|&p| m.at(p).x < a.x.min(b.x) - d);
                for &p in pts[from..].iter().take_while(|&&p| m.at(p).x <= a.x.max(b.x) + d) {
                    if p == e.0 || p == e.1 {
                        continue;
                    }
                    let q = m.at(p);
                    let t = (q - a).dot(b - a) / (l * l);
                    if t > 0.0 && t < 1.0 && q.distance(a.lerp(b, t)) <= d {
                        cuts.entry(e).or_default().push((t, p));
                    }
                }
            }
            if cuts.is_empty() {
                break;
            }
            m.split_edges(&mut cuts);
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
        let l = Links::new(&self.mesh);
        let m = &mut self.mesh;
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
                let mine: HashSet<(u32, u32)> = m.f[f].sides().collect();
                for &e in &l.of_face[f] {
                    let [x, y] = l.sides[e as usize][..] else { continue };
                    let o = if x as usize == f { y } else { x } as usize;
                    if body[o] != usize::MAX {
                        continue;
                    }
                    let (a, b) = l.edges[e as usize];
                    let same = m.f[o].sides().any(|(p, q)| edge(p, q) == (a, b) && mine.contains(&(p, q)));
                    flip[o] = flip[f] ^ same;
                    turned |= same;
                    body[o] = bodies.len();
                    g.push(o);
                }
            }
            bodies.push((g, turned));
        }
        // turn every body so that it holds a positive volume; a clean cavity inside another stays
        let tree = (bodies.len() > 1).then(|| self.tree());
        let m = &mut self.mesh;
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
                    && tree.as_ref().is_some_and(|t| t.depth(m.inner_point(f) + f.n * (m.size * 1e-6), f.n) == 0);
                if !cavity {
                    g.iter().for_each(|&i| flip[i] ^= true);
                }
            }
        }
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
