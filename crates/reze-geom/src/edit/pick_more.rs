//! Rules that count or walk: every nth, a random share, rings of edges, shortest ways.

use super::pick::{Chooser, Links};
use super::{bad, Kind};
use reze_types::RezeResult;
use smallvec::SmallVec;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

type Near = Vec<SmallVec<[u32; 4]>>;

fn pairs_to_near(count: usize, pairs: impl Iterator<Item = (u32, u32)>) -> Near {
    let mut near: Near = vec![SmallVec::new(); count];
    for (a, b) in pairs {
        if a != b {
            near[a as usize].push(b);
            near[b as usize].push(a);
        }
    }
    for l in &mut near {
        l.sort_unstable();
        l.dedup();
    }
    near
}

impl Links {
    fn touching(&self, k: Kind, count: usize) -> Near {
        match k {
            Kind::Faces => pairs_to_near(count, self.sides.iter().filter(|s| s.len() == 2).map(|s| (s[0], s[1]))),
            Kind::Edges => unreachable!("edge walks use the endpoint lists"),
            _ => pairs_to_near(count, self.edges.iter().copied()),
        }
    }
}

/// Count by graph distance from the first end in breadth-first order. On a ring
/// whose length is divisible by n, either direction gives the same multiples of n.
fn count_every(
    set: &[bool],
    k: Kind,
    n: u32,
    degree: impl Fn(u32) -> usize,
    mut neighbors: impl FnMut(u32, u8, &mut dyn FnMut(u32)),
) -> RezeResult<Vec<bool>> {
    let mut out = vec![false; set.len()];
    let mut seen = vec![0u8; set.len()];
    let mut group = Vec::new();
    for s in 0..set.len() {
        if !set[s] || seen[s] != 0 {
            continue;
        }
        let mut start = s as u32;
        for pass in 1..=2 {
            group.clear();
            group.push(start);
            seen[start as usize] = pass;
            let (mut i, mut distance) = (0, 0u32);
            while i < group.len() {
                let end = group.len();
                while i < end {
                    let v = group[i];
                    out[v as usize] = distance % n == 0;
                    let first = group.len();
                    neighbors(v, pass, &mut |o| {
                        if set[o as usize] && seen[o as usize] != pass {
                            seen[o as usize] = pass;
                            group.push(o);
                        }
                    });
                    // The two endpoint lists may interleave. Keep the original tie order.
                    group[first..].sort_unstable();
                    i += 1;
                }
                distance += 1;
            }
            if pass == 2 {
                break;
            }
            if let Some(&end) = group.iter().find(|&&v| degree(v) == 1) {
                if end != start {
                    start = end;
                    continue;
                }
            } else if group.len() > 2 && group.len() as u32 % n != 0 && group.iter().all(|&v| degree(v) == 2) {
                let fits = (2..=group.len() / 2).filter(|d| group.len().is_multiple_of(*d)).map(|d| d.to_string()).collect::<Vec<_>>();
                return Err(bad(format!(
                    "every {n}th does not come out even on a closed ring of {} {}; {}",
                    group.len(),
                    k.many(),
                    if fits.is_empty() { "change the number of sides".into() } else { format!("these do: {}", fits.join(", ")) }
                )));
            }
            break;
        }
    }
    Ok(out)
}

impl Chooser<'_> {
    /// One in `n`, counted along the row, ring or grid the chosen ones form.
    pub fn every(&self, set: &[bool], k: Kind, n: u32) -> RezeResult<Vec<bool>> {
        if n < 2 {
            return Err(bad("every(rule, n) needs n of 2 or more"));
        }
        let l = self.links();
        let on = |v: &u32| set[*v as usize];
        let mut near = if k == Kind::Edges {
            // Count selected edges once per distinct endpoint. Building pairs of
            // spokes at a single hub would require quadratic time and space.
            let mut counts = vec![0usize; l.at_point.len()];
            for (&(a, b), &hit) in l.edges.iter().zip(set) {
                if hit {
                    counts[a as usize] += 1;
                    if a != b {
                        counts[b as usize] += 1;
                    }
                }
            }
            if counts.iter().any(|&n| n > 1) {
                let mut visited = vec![0u8; counts.len()];
                return count_every(set, k, n, |e| {
                    let (a, b) = l.edges[e as usize];
                    counts[a as usize] - 1 + if a != b { counts[b as usize] - 1 } else { 0 }
                }, |e, pass, add| {
                    let (a, b) = l.edges[e as usize];
                    for v in [a, b] {
                        if std::mem::replace(&mut visited[v as usize], pass) != pass {
                            for &o in &l.at_point[v as usize] {
                                add(o);
                            }
                        }
                    }
                });
            }
            // Only when no chosen edges touch, walk side by side across faces.
            pairs_to_near(set.len(), l.of_face.iter().filter_map(|edges| {
                let mut mine = edges.iter().copied().filter(&on);
                let (a, b) = (mine.next()?, mine.next()?);
                mine.next().is_none().then_some((a, b))
            }))
        } else {
            l.touching(k, set.len())
        };
        for list in &mut near {
            list.retain(|v| on(v));
        }
        count_every(set, k, n, |v| near[v as usize].len(), |v, _, add| {
            for &o in &near[v as usize] {
                add(o);
            }
        })
    }

    /// The same share for the same seed, wherever the shape goes.
    pub fn share(&self, set: &[bool], share: f64, seed: u32) -> RezeResult<Vec<bool>> {
        if !(share > 0.0 && share <= 1.0) {
            return Err(bad("the share must be over 0 and up to 1"));
        }
        let mut l: Vec<(u64, usize)> = (0..set.len())
            .filter(|&i| set[i])
            .map(|i| (crate::modify::curve::random((seed as u64) << 32 ^ i as u64).to_bits(), i))
            .collect();
        let n = ((l.len() as f64 * share).round() as usize).max(1);
        if n < l.len() {
            // The index breaks random-key ties, so the prefix is unique.
            l.select_nth_unstable(n);
        }
        let mut out = vec![false; set.len()];
        l.iter().take(n).for_each(|x| out[x.1] = true);
        Ok(out)
    }

    /// The edges met when crossing four-sided faces from side to side.
    pub fn rung(&self, mut set: Vec<bool>) -> Vec<bool> {
        let (l, m) = (self.links(), &self.st.mesh);
        let mut todo: Vec<u32> = (0..set.len() as u32).filter(|i| set[*i as usize]).collect();
        while let Some(e) = todo.pop() {
            for &f in &l.sides[e as usize] {
                let (p, mine) = (&m.f[f as usize], &l.of_face[f as usize]);
                if p.rings.len() != 1 || mine.len() != 4 {
                    continue;
                }
                let i = mine.iter().position(|x| *x == e).unwrap_or(0);
                let o = mine[(i + 2) % 4];
                if !std::mem::replace(&mut set[o as usize], true) {
                    todo.push(o);
                }
            }
        }
        set
    }

    /// The shortest way over the surface from one choice to another, both ends included.
    pub fn route(&self, a: &reze_ops::edit::Pick, b: &reze_ops::edit::Pick, k: Kind) -> RezeResult<Vec<bool>> {
        let (l, m) = (self.links(), &self.st.mesh);
        // edges are walked from point to point
        let node = if k == Kind::Edges { Kind::Points } else { k };
        let (from, to) = (self.eval(a, node)?, self.eval(b, node)?);
        for (p, s) in [(a, &from), (b, &to)] {
            if !s.contains(&true) {
                return Err(bad(format!("one end of the route matched nothing: {}", self.near(p, node))));
            }
        }
        let near = l.touching(node, from.len());
        let centers: Vec<_>;
        let mids = if node == Kind::Faces {
            centers = m.f.iter().map(|f| m.center(f)).collect();
            &centers
        } else {
            &m.v
        };
        let mut best = vec![f64::INFINITY; from.len()];
        let mut back = vec![u32::MAX; from.len()];
        // positive numbers sort the same as their bits
        let mut todo = BinaryHeap::new();
        for i in (0..from.len()).filter(|&i| from[i]) {
            best[i] = 0.0;
            todo.push(Reverse((0u64, i as u32)));
        }
        let mut end = None;
        while let Some(Reverse((d, i))) = todo.pop() {
            let d = f64::from_bits(d);
            if d > best[i as usize] {
                continue;
            }
            if to[i as usize] {
                end = Some(i);
                break;
            }
            for &o in &near[i as usize] {
                let t = d + mids[i as usize].distance(mids[o as usize]);
                if t < best[o as usize] {
                    best[o as usize] = t;
                    back[o as usize] = i;
                    todo.push(Reverse((t.to_bits(), o)));
                }
            }
        }
        let mut at = end.ok_or_else(|| bad("the two ends of the route are on separate bodies"))?;
        let mut way = vec![at];
        while back[at as usize] != u32::MAX {
            at = back[at as usize];
            way.push(at);
        }
        if k != Kind::Edges {
            let mut out = vec![false; from.len()];
            way.iter().for_each(|&i| out[i as usize] = true);
            return Ok(out);
        }
        let run: std::collections::HashSet<_> = way.windows(2).map(|w| super::poly::edge(w[0], w[1])).collect();
        Ok(l.edges.iter().map(|e| run.contains(e)).collect())
    }
}
