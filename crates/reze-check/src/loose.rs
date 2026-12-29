//! Things that hang in the air: pieces that touch nothing, straight or through other pieces.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use glam::DVec3;
use rayon::prelude::*;

use crate::load::STILL;
use crate::solid::{kids, nearest, surface, touching_where, tris_near, Node, Solid, View, MIXED};

pub(crate) struct Sets(Vec<AtomicU32>);
impl Sets {
    pub fn new(n: u32) -> Sets {
        Sets((0..n).map(AtomicU32::new).collect())
    }
    pub fn top(&self, mut i: u32) -> u32 {
        loop {
            let up = self.0[i as usize].load(Relaxed);
            if up == i {
                return i;
            }
            i = up;
        }
    }
    pub fn join(&self, a: u32, b: u32) {
        loop {
            let (x, y) = (self.top(a), self.top(b));
            if x == y {
                return;
            }
            let (lo, hi) = (x.min(y), x.max(y));
            if self.0[hi as usize].compare_exchange(hi, lo, Relaxed, Relaxed).is_ok() {
                return;
            }
        }
    }
}

pub struct Island {
    /// The groups it has pieces of, and one triangle of it.
    pub groups: Vec<usize>,
    pub group: usize,
    pub tri: usize,
    pub pieces: usize,
    pub lo: DVec3,
    pub hi: DVec3,
    /// How far the nearest other thing is, and where on this island.
    pub gap: f64,
    pub near: DVec3,
}

/// How far apart two pieces may be and still hold each other, in meters.
#[derive(Clone, Copy)]
pub struct Reach {
    pub gap: f64,
    /// The same for two closed pieces of one group: nothing moves between them, so they need no room.
    pub own: f64,
}
impl From<f64> for Reach {
    fn from(gap: f64) -> Reach {
        Reach { gap, own: gap }
    }
}

/// Islands past this many are found but not measured: their gap is NaN.
const MEASURED: usize = 24;

/// Which island every piece is in. Pieces are numbered through all solids.
pub struct Joined {
    base: Vec<u32>,
    whose: Vec<u32>,
    /// Largest first.
    found: Vec<(u32, Island)>,
}

/// Counting still includes containment but needs no distances to loose islands.
pub(crate) fn count(solid: &Solid, gap: f64) -> usize {
    join(&[solid], gap.into()).found.len()
}

fn join(solids: &[&Solid], Reach { gap, own }: Reach) -> Joined {
    let mut base = vec![0u32];
    for s in solids {
        base.push(base[base.len() - 1] + s.first.len() as u32);
    }
    let total = base[solids.len()];
    let sets = Sets::new(total);
    let mut jobs: Vec<(usize, usize, u32, u32)> = Vec::new();
    for a in 0..solids.len() {
        for b in a..solids.len() {
            if !solids[a].is_empty() && !solids[b].is_empty() {
                jobs.push((a, b, 0, 0));
            }
        }
    }
    let view = View::new(STILL);
    // open the big jobs up a few levels so all cores get some
    for _ in 0..6 {
        let wide = |j: &(usize, usize, u32, u32)| solids[j.0].nodes[j.2 as usize].count + solids[j.1].nodes[j.3 as usize].count > 4000;
        if jobs.len() > 4000 || !jobs.iter().any(wide) {
            break;
        }
        jobs = jobs
            .into_iter()
            .flat_map(|j| {
                if !wide(&j) {
                    return vec![j];
                }
                let mut out = Vec::new();
                split(solids, j, |n| out.push(n));
                out.retain(|j| !view.apart(&solids[j.0].nodes[j.2 as usize], &solids[j.1].nodes[j.3 as usize], gap));
                out
            })
            .collect();
    }
    jobs.par_iter().for_each(|&(a, b, i, j)| {
        let mut stack = vec![(a, b, i, j)];
        while let Some(job) = stack.pop() {
            let (x, y) = (&solids[a].nodes[job.2 as usize], &solids[b].nodes[job.3 as usize]);
            if view.apart(x, y, gap) {
                continue;
            }
            if x.piece != MIXED && y.piece != MIXED && sets.top(base[a] + x.piece) == sets.top(base[b] + y.piece) {
                continue;
            }
            if x.count == 1 && y.count == 1 {
                let (s, t, i, j) = (solids[a], solids[b], x.start as usize, y.start as usize);
                // a sheet (decal, card) lies just off the surface it is seen on
                let still = a == b && s.closed[s.piece[i] as usize] && t.closed[t.piece[j] as usize];
                if tris_near(&s.tris[i], &t.tris[j], if still { own } else { gap }) {
                    sets.join(base[a] + x.piece, base[b] + y.piece);
                }
                continue;
            }
            split(solids, job, |n| stack.push(n));
        }
    });

    let boxes: Vec<(usize, u32, DVec3, DVec3)> = solids
        .par_iter()
        .enumerate()
        .flat_map_iter(|(g, s)| {
            let mut b = vec![(DVec3::INFINITY, DVec3::NEG_INFINITY); s.first.len()];
            for (t, p) in s.tris.iter().zip(&s.piece) {
                for q in t {
                    let b = &mut b[*p as usize];
                    *b = (b.0.min(*q), b.1.max(*q));
                }
            }
            b.into_iter().enumerate().map(move |(p, b)| (g, p as u32, b.0, b.1))
        })
        .collect();
    let group = |sets: &Sets| {
        let mut at = std::collections::BTreeMap::<u32, Island>::new();
        for (g, p, lo, hi) in &boxes {
            let e = at.entry(sets.top(base[*g] + p)).or_insert_with(|| Island {
                groups: vec![],
                group: *g,
                tri: solids[*g].first[*p as usize] as usize,
                pieces: 0,
                lo: *lo,
                hi: *hi,
                gap: f64::NAN,
                near: DVec3::ZERO,
            });
            if !e.groups.contains(g) {
                e.groups.push(*g);
            }
            e.pieces += 1;
            e.lo = e.lo.min(*lo);
            e.hi = e.hi.max(*hi);
        }
        let mut v: Vec<(u32, Island)> = at.into_iter().collect();
        v.sort_by(|a, b| (b.1.hi - b.1.lo).length().total_cmp(&(a.1.hi - a.1.lo).length()));
        v
    };
    // a bolt buried in a block touches no surface but is held all the same
    let found = group(&sets);
    found.par_iter().skip(1).for_each(|(id, i)| {
        let p = solids[i.group].tris[i.tri][0];
        for (g, s) in solids.iter().enumerate() {
            if s.inside_but(p, &|q| sets.top(base[g] + q) == sets.top(*id)) {
                // join with whichever piece surrounds it: the nearest other surface
                if let Some(q) = s.nearest_piece(p, |q| sets.top(base[g] + q) == sets.top(*id)) {
                    sets.join(*id, base[g] + q);
                }
            }
        }
    });
    let found = group(&sets);
    // whose each piece is, looked up once: every triangle asks, for every island
    let whose: Vec<u32> = (0..sets.0.len() as u32).map(|q| sets.top(q)).collect();
    Joined { base, whose, found }
}

// Solid triangles are already in spatial order. Reuse these small blocks for
// both directions of every loose island query, preserving the corner order.
const BLOCK: usize = 32;

struct Block {
    lo: DVec3,
    hi: DVec3,
    island: u32,
    // Exclusive triangle index, including adjacent blocks of the same island.
    end: u32,
}

fn blocks(s: &Solid, whose: &[u32]) -> Vec<Block> {
    let mut result: Vec<_> = s.tris.par_chunks(BLOCK).zip(s.piece.par_chunks(BLOCK))
        .enumerate()
        .map(|(k, (tris, pieces))| {
            let mut lo = DVec3::INFINITY;
            let mut hi = DVec3::NEG_INFINITY;
            for &p in tris.iter().flatten() {
                lo = lo.min(p);
                hi = hi.max(p);
            }
            let id = whose[pieces[0] as usize];
            let island = if pieces.iter().all(|&q| whose[q as usize] == id) { id } else { MIXED };
            Block { lo, hi, island, end: (k * BLOCK + tris.len()) as u32 }
        })
        .collect();
    for k in (1..result.len()).rev() {
        if result[k].island == result[k - 1].island {
            result[k - 1].end = result[k].end;
        }
    }
    result
}

/// Every island but the biggest, largest first, and which piece is in which.
pub fn islands_of(solids: &[&Solid], reach: impl Into<Reach>) -> (Vec<Island>, Joined) {
    let mut all = join(solids, reach.into());
    let mut rest = all.found.split_off(all.found.len().min(1));
    if rest.is_empty() {
        return (Vec::new(), all);
    }
    let groups: Vec<_> = solids.iter().enumerate()
        .map(|(g, s)| blocks(s, &all.whose[all.base[g] as usize..])).collect();
    rest.iter_mut().take(MEASURED).for_each(|(id, i)| {
        // from corners only: enough to say where something far away is, and much quicker than `measure`
        // every piece of the island, not only the first: the hub may be near when the rim is not
        let ours = |g: usize, q: u32| all.whose[(all.base[g] + q) as usize] == *id;
        let mine: Vec<DVec3> = i.groups.iter().flat_map(|&g| solids[g].tris.iter().zip(&solids[g].piece).filter(move |(_, q)| ours(g, **q)).flat_map(|(t, _)| *t)).collect();
        let nearer = |a: (f64, DVec3), b: (f64, DVec3)| if b.0 < a.0 { b } else { a };
        let best = AtomicU64::new(f64::MAX.to_bits());
        // a hair more than the best so far, so equal distances still compete and the first one always wins
        let limit = || (f64::from_bits(best.load(Relaxed)) * (1.0 + 1e-9) + 1e-12).min(f64::MAX);
        // positive numbers sort the same way as their bits
        let found = |d: f64, p: DVec3| {
            best.fetch_min(d.to_bits(), Relaxed);
            (d, p)
        };
        // A box over different pieces can still be entirely on this island.
        let skip = |g: usize, n: &Node| {
            if n.piece != MIXED {
                return ours(g, n.piece);
            }
            let block = &groups[g][n.start as usize / BLOCK];
            block.island == *id && n.start + n.count <= block.end
        };
        let out = mine
            .par_iter()
            .step_by(mine.len().div_ceil(600).max(1))
            .map(|&p| found(solids.iter().enumerate().fold(limit(), |m, (g, o)| o.distance_skipping(p, m, |n| skip(g, n))), p))
            .reduce(|| (f64::MAX, i.lo), nearer);
        // and the other way round: a thin end that points at the middle of a flat face
        // against a tree of this island alone: in the tree of everything, each point would wade through all that is not ours
        let island = surface(mine.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect());
        let back = solids
            .par_iter()
            .enumerate()
            .flat_map(|(g, s)| {
                s.tris.par_chunks(BLOCK).zip(s.piece.par_chunks(BLOCK)).zip(&groups[g])
                    .filter(|(_, b)| {
                        let lower = (b.lo - i.hi).max(i.lo - b.hi).max(DVec3::ZERO).length();
                        b.island != *id && lower <= limit()
                    })
                    .flat_map_iter(move |((ts, qs), _)| {
                        ts.iter().zip(qs).filter(move |(_, q)| !ours(g, **q)).flat_map(|(t, _)| *t)
                    })
            })
            .filter(|p| p.clamp(i.lo, i.hi).distance(*p) < limit())
            .map(|p| found(island.distance(p, limit(), |_| false), p))
            .reduce(|| out, nearer);
        (i.gap, i.near) = back;
    });
    (rest.into_iter().map(|x| x.1).collect(), all)
}
pub fn islands(solids: &[&Solid], reach: impl Into<Reach>) -> Vec<Island> {
    islands_of(solids, reach).0
}

/// Of one island, exactly: how far the nearest other piece is, where, which, and the shortest move that makes them touch.
struct Measure {
    gap: f64,
    near: DVec3,
    push: DVec3,
    to: (usize, u32),
}

/// From an island to the pieces that count, no farther than `within`: past that the gap is `f64::MAX`.
fn measure(solids: &[&Solid], island: &Solid, within: f64, count: impl Fn(usize, u32) -> bool) -> Measure {
    let apart = |x: &Node, y: &Node| ((x.mid - y.mid).abs() - x.half - y.half).max(DVec3::ZERO).length();
    let mut found = Measure { gap: f64::MAX, near: island.nodes[0].mid, push: DVec3::ZERO, to: (0, 0) };
    let mut order: Vec<_> = (0..solids.len()).filter(|&g| !solids[g].is_empty()).map(|g| (apart(&island.nodes[0], &solids[g].nodes[0]), g)).collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    // as near as the best is not nearer: two flat sheets side by side are as near everywhere
    let mut limit = within;
    for (d, g) in order {
        let s = solids[g];
        let mut stack = vec![(d, 0u32, 0u32)];
        while let Some((d, m, n)) = stack.pop() {
            let (x, y) = (&island.nodes[m as usize], &s.nodes[n as usize]);
            if d > limit || (y.piece != MIXED && !count(g, y.piece)) {
                continue;
            }
            if x.count == 1 && y.count == 1 {
                let (p, q) = nearest(&island.tris[x.start as usize], &s.tris[y.start as usize]);
                let gap = p.distance(q);
                if gap <= limit {
                    found = Measure { gap, near: p, push: q - p, to: (g, s.piece[y.start as usize]) };
                    limit = gap * (1.0 - 1e-9) - 1e-12;
                }
                continue;
            }
            let two = if y.count == 1 || (x.count > 1 && x.radius > y.radius) {
                let (l, r) = kids(&island.nodes, m);
                [(l, n), (r, n)]
            } else {
                let (l, r) = kids(&s.nodes, n);
                [(m, l), (m, r)]
            };
            let [l, r] = two.map(|(m, n)| (apart(&island.nodes[m as usize], &s.nodes[n as usize]), m, n));
            // the nearer one is looked at first
            stack.extend(if l.0 <= r.0 { [r, l] } else { [l, r] });
        }
    }
    found
}

/// A piece that stops just short of what holds it.
pub struct Hanging {
    pub gap: f64,
    pub near: DVec3,
    pub push: DVec3,
    pub lo: DVec3,
    pub hi: DVec3,
    /// The parts it has pieces of, the biggest piece's first, and the part it should touch.
    pub parts: Vec<u32>,
    pub to: u32,
    /// Which island it is and which it hangs off: when that one hangs too, the move is right only once it is fixed.
    pub id: u32,
    pub off: u32,
}

/// Hanging pieces measured; more than this are only counted.
const HANGING: usize = 200;

/// What `reach.gap` joins and `reach.own` does not: `far` is what `islands_of` found for `reach.gap`.
/// Each group by itself: what moves on its own is near only for the room it needs, and holds nothing.
/// Also says how many were not measured.
pub fn hanging(solids: &[&Solid], reach: Reach, far: &Joined) -> (Vec<Hanging>, usize) {
    let (mut out, mut missed, mut left) = (Vec::new(), 0, HANGING);
    for (s, w) in solids.iter().zip(far.base.windows(2)) {
        if s.first.len() > 1 {
            let (found, tried, all) = hanging_in(s, reach, &far.whose[w[0] as usize..w[1] as usize], left);
            out.extend(found.into_iter().map(|h| Hanging { id: h.id + w[0], off: h.off + w[0], ..h }));
            left -= tried;
            missed += all - tried;
        }
    }
    (out, missed)
}

/// In one group the biggest thing of each far island holds the others. How many were measured, and of how many.
fn hanging_in(solid: &Solid, reach: Reach, far: &[u32], most: usize) -> (Vec<Hanging>, usize, usize) {
    let all = join(&[solid], reach);
    if all.found.len() < 2 {
        return (Vec::new(), 0, 0);
    }
    let whose = &all.whose;
    let mut pieces = std::collections::HashMap::<u32, Vec<u32>>::new();
    let mut parts = std::collections::HashMap::<u32, Vec<u32>>::new();
    for (p, &t) in solid.first.iter().enumerate() {
        pieces.entry(whose[p]).or_default().push(p as u32);
        let v = parts.entry(whose[p]).or_default();
        if !v.contains(&solid.part[t as usize]) {
            v.push(solid.part[t as usize]);
        }
    }
    // largest first: the island that holds each far island up, and the one with the bulk of each part
    let mut holds = std::collections::HashMap::<u32, u32>::new();
    let mut bulk = std::collections::HashMap::<u32, u32>::new();
    for (id, _) in &all.found {
        holds.entry(far[*id as usize]).or_insert(*id);
        for p in &parts[id] {
            bulk.entry(*p).or_insert(*id);
        }
    }
    // a scrap of a part hangs; whether the bulk of one is held is told apart, as `floating`
    let hangs = |id: u32| holds[&far[id as usize]] != id && parts[&id].iter().any(|p| bulk[p] != id);
    let hung: Vec<_> = all.found.iter().filter(|(id, _)| hangs(*id)).collect();
    if hung.is_empty() {
        return (Vec::new(), 0, 0);
    }
    let mut tris = vec![Vec::new(); solid.first.len()];
    for (t, p) in solid.piece.iter().enumerate() {
        if hangs(whose[*p as usize]) {
            tris[*p as usize].push(t as u32);
        }
    }
    let one = |(id, i): &&(u32, Island)| {
        let island = surface(pieces[id].iter().flat_map(|p| &tris[*p as usize]).map(|t| solid.tris[*t as usize]).collect());
        let within = reach.gap * (1.0 + 1e-6);
        let off = |m: &Measure| whose[m.to.1 as usize];
        let mut m = measure(&[solid], &island, within, |_, q| whose[q as usize] != *id);
        if m.gap <= within && hangs(off(&m)) {
            let firm = measure(&[solid], &island, within, |_, q| whose[q as usize] != *id && !hangs(whose[q as usize]));
            if firm.gap <= reach.gap {
                m = firm;
            }
        }
        if m.gap > reach.gap {
            return None;
        }
        let (q, way) = (m.to.1, m.push.normalize_or_zero());
        // the piece moved one way is the rest moved the other
        let meets = |to: DVec3, what: &dyn Fn(u32) -> bool| {
            touching_where(&island, solid, &View::new((STILL.0, to * -reach.gap.max(2.0 * m.gap))), 1e-7, what)
        };
        // a bolt in its guide: the same piece is as close on the far side
        if meets(-way, &|p| p == q) {
            return None;
        }
        // a sash in its frame: held on both sides, and front and back too, so it runs along the third way.
        // Between two walls only it is a shelf that is too short.
        let held = |to: DVec3| meets(to, &|p| whose[p as usize] != *id);
        if way != DVec3::ZERO && held(-way) {
            let (a, b) = way.any_orthonormal_pair();
            if (held(a) && held(-a)) || (held(b) && held(-b)) {
                return None;
            }
        }
        let mut of = parts[id].clone();
        let first = solid.part[i.tri];
        of.sort_by_key(|p| *p != first);
        let to = solid.part[solid.first[q as usize] as usize];
        Some(Hanging { gap: m.gap, near: m.near, push: m.push, lo: i.lo, hi: i.hi, parts: of, to, id: *id, off: off(&m) })
    };
    let out = hung[..hung.len().min(most)].par_iter().filter_map(one).collect();
    (out, hung.len().min(most), hung.len())
}

fn split(solids: &[&Solid], (a, b, i, j): (usize, usize, u32, u32), mut add: impl FnMut((usize, usize, u32, u32))) {
    let (x, y) = (&solids[a].nodes[i as usize], &solids[b].nodes[j as usize]);
    if a == b && i == j {
        if x.count > 1 {
            let (l, r) = kids(&solids[a].nodes, i);
            add((a, b, l, l));
            add((a, b, r, r));
            add((a, b, l, r));
        }
    } else if y.count == 1 || (x.count > 1 && x.radius > y.radius) {
        let (l, r) = kids(&solids[a].nodes, i);
        add((a, b, l, j));
        add((a, b, r, j));
    } else {
        let (l, r) = kids(&solids[b].nodes, j);
        add((a, b, i, l));
        add((a, b, i, r));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::Soup;

    fn cube(at: DVec3, half: f64, out: &mut Soup) {
        let c = |i: usize| at + DVec3::new([-half, half][i & 1], [-half, half][i >> 1 & 1], [-half, half][i >> 2 & 1]);
        for f in [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]] {
            for t in [[f[0], f[1], f[2]], [f[0], f[2], f[3]]] {
                out.tris.push(t.map(c));
                out.part.push(0);
            }
        }
    }

    /// The gap of a loose piece is the least one there is, measured from its corners or from those around it.
    #[test]
    fn the_gap_is_the_least_one() {
        let mut soup = Soup::default();
        // a row of boxes that touch, and three loose ones over it
        for i in 0..200 {
            cube(DVec3::new(i as f64 * 0.2, 0.0, 0.0), 0.1, &mut soup);
        }
        let loose = [(DVec3::new(3.03, 0.4, 0.02), 0.15), (DVec3::new(20.0, 0.9, 0.0), 0.5), (DVec3::new(31.0, 0.12, 0.31), 0.01)];
        for (at, half) in loose {
            cube(at, half, &mut soup);
        }
        let solid = Solid::new(&soup);
        let found = islands(&[&solid], 0.002);
        assert_eq!(found.len(), 3);
        for i in found {
            let ours = |t: &[DVec3; 3]| t.iter().all(|p| p.cmpge(i.lo - 1e-9).all() && p.cmple(i.hi + 1e-9).all());
            let (mine, others): (Vec<_>, Vec<_>) = soup.tris.iter().partition(|t| ours(t));
            let least = |a: &[&[DVec3; 3]], b: &[&[DVec3; 3]]| {
                a.iter().flat_map(|t| **t).map(|p| b.iter().map(|t| crate::solid::closest(p, t).distance(p)).fold(f64::MAX, f64::min)).fold(f64::MAX, f64::min)
            };
            let want = least(&mine, &others).min(least(&others, &mine));
            assert!((i.gap - want).abs() < 1e-9, "{} not {want}", i.gap);
        }
    }

    #[test]
    fn repeated_assemblies_keep_their_gaps_across_mixed_blocks_and_groups() {
        // Nine almost-touching cubes form each island. Their 108 triangles
        // span several blocks, with mixed blocks between neighboring islands.
        let mut soups = [Soup::default(), Soup::default()];
        for row in 0..29 {
            for x in 0..9 {
                cube(DVec3::new(x as f64 * 0.201, row as f64, 0.), 0.1, &mut soups[row % 2]);
            }
        }
        let solids = soups.each_ref().map(Solid::new);
        let empty = Solid::default();
        let (found, joined) = islands_of(&[&solids[0], &empty, &solids[1]], 0.002);
        assert_eq!(found.len(), 28);
        let groups = blocks(&solids[0], &joined.whose);
        assert!(groups.iter().any(|b| b.island == MIXED));
        assert!(groups.iter().enumerate().any(|(k, b)| b.island != MIXED && b.end as usize > (k + 1) * BLOCK));
        for (k, island) in found.iter().enumerate() {
            assert_eq!(island.pieces, 9);
            if k < MEASURED {
                assert!((island.gap - 0.8).abs() < 1e-12, "{}", island.gap);
                assert!(island.near.y == island.lo.y || island.near.y == island.hi.y);
            } else {
                assert!(island.gap.is_nan());
            }
        }
    }

    #[test]
    fn reverse_query_keeps_the_tip_facing_a_broad_island() {
        let mut soup = Soup::default();
        // The larger assembly's small tip meets the middle of the loose
        // cube's face. None of the loose cube's corners sees the true gap.
        for i in 0..20 {
            cube(DVec3::new(0., -0.1 * i as f64, 0.), 0.05, &mut soup);
        }
        cube(DVec3::new(0., 0.6, 0.), 0.5, &mut soup);
        let solid = Solid::new(&soup);
        let found = islands(&[&solid], 0.002);
        assert_eq!(found.len(), 1);
        assert!((found[0].gap - 0.05).abs() < 1e-12);
        assert_eq!(found[0].near.y, 0.05);
    }

    /// Two bars that cross have no corner near the gap.
    #[test]
    fn the_gap_between_crossing_bars_is_found() {
        let bar = |at: DVec3, stretch: DVec3| {
            let mut one = Soup::default();
            cube(DVec3::ZERO, 0.2, &mut one);
            one.tris.iter_mut().flatten().for_each(|p| *p = *p * stretch + at);
            Solid::new(&one)
        };
        let (a, b) = (bar(DVec3::ZERO, DVec3::new(1.0, 1.0, 30.0)), bar(DVec3::new(0.05, 0.45, 1.0), DVec3::new(30.0, 1.0, 1.0)));
        let m = measure(&[&b], &a, f64::MAX, |_, _| true);
        assert!((m.gap - 0.05).abs() < 1e-9 && m.push.distance(DVec3::new(0.0, 0.05, 0.0)) < 1e-9, "{} {}", m.gap, m.push);
        assert_eq!(measure(&[&b], &a, 0.04, |_, _| true).gap, f64::MAX);
    }
}
