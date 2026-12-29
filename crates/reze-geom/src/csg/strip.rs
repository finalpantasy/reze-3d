//! Cuts two heavy solids by handing the kernel only the strips of triangles along the seam.
//!
//! Away from the seam a cut changes nothing: whole patches are kept, turned over or dropped. So
//! the triangles whose boxes meet are found first, the strips around them are closed with fans the
//! kernel is kept from seeing as surface, and which side a patch is on is counted once per patch.
//! Anything out of the ordinary returns `None`, and the cut is made the usual way.

use super::*;
use manifold_rust::boolean3::{Boolean3, Intersections};
use manifold_rust::boolean_result::boolean_result;
use manifold_rust::impl_mesh::ManifoldImpl;
use manifold_rust::robust::soup::has_self_intersections;
use manifold_rust::types::Box as KernelBox;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Together the solids must have this many triangles, or finding the strips is not worth it.
const HEAVY: usize = 40_000;
/// Pieces of strip, and patches that touch no seam, are each placed by a count over the whole
/// other solid; more than this many of them is scattered dust, better left to the kernel.
const LOOSE: usize = 4000;
const NONE: u32 = u32::MAX;

pub(super) type Small = ([f32; 3], [f32; 3], u32);

fn meet(a: &Small, b: &Small, pad: f32) -> bool {
    (0..3).all(|k| a.0[k] - pad <= b.1[k] && b.0[k] - pad <= a.1[k])
}

fn around(list: &[Small]) -> Small {
    let mut b = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3], 0);
    for s in list {
        for k in 0..3 {
            b.0[k] = b.0[k].min(s.0[k]);
            b.1[k] = b.1[k].max(s.1[k]);
        }
    }
    b
}

pub(super) fn reach(b: &Aabb) -> Small {
    (b.min.as_vec3().to_array(), b.max.as_vec3().to_array(), 0)
}

/// The box of every triangle, of those that reach into `zone` if there is one.
pub(super) fn boxes(m: &MeshData, zone: Option<(&Small, f32)>) -> Vec<Small> {
    let one = |(t, tri): (usize, &[u32; 3])| {
        let [a, b, c] = tri.map(|i| m.positions[i as usize]);
        let min = [0, 1, 2].map(|k| a[k].min(b[k]).min(c[k]));
        let max = [0, 1, 2].map(|k| a[k].max(b[k]).max(c[k]));
        (min, max, t as u32)
    };
    let all = m.indices.par_iter().enumerate().map(one);
    match zone {
        Some((z, pad)) => all.filter(|b| meet(b, z, pad)).collect(),
        None => all.collect(),
    }
}

/// Calls `hit` for every pair, one from each list, whose boxes meet; some pairs come up twice.
/// Space is halved until few are left on one side, and halves with nothing on one side are dropped,
/// so the work follows the seam and not the size of the solids.
pub(super) fn pairs(a: &[Small], b: &[Small], pad: f32, depth: u32, hit: &(impl Fn(u32, u32) + Sync)) {
    let plain = || {
        for s in a {
            for t in b.iter().filter(|t| meet(s, t, pad)) {
                hit(s.2, t.2);
            }
        }
    };
    if a.len().min(b.len()) <= 4 || a.len() * b.len() <= 1024 || depth > 48 {
        return plain();
    }
    let (x, y) = (around(a), around(b));
    let both = ([0, 1, 2].map(|k| x.0[k].max(y.0[k]) - pad), [0, 1, 2].map(|k| x.1[k].min(y.1[k]) + pad), 0);
    if (0..3).any(|k| both.0[k] > both.1[k]) {
        return;
    }
    let axis = (0..3).fold(0, |m, k| if both.1[k] - both.0[k] > both.1[m] - both.0[m] { k } else { m });
    let (mut low, mut high) = (both, both);
    low.1[axis] = (both.0[axis] + both.1[axis]) * 0.5;
    high.0[axis] = low.1[axis];
    // where two boxes meet lies in one half or the other, and both reach there
    let within = |list: &[Small], half: &Small| -> Vec<Small> {
        if list.len() > 50_000 {
            list.par_chunks(10_000).flat_map_iter(|c| c.iter().filter(|s| meet(s, half, pad)).copied()).collect()
        } else {
            list.iter().filter(|s| meet(s, half, pad)).copied().collect()
        }
    };
    let size = a.len() + b.len();
    let half = |half: &Small| {
        let a = within(a, half);
        if a.is_empty() {
            return;
        }
        let b = within(b, half);
        // large triangles that lie on both sides of every cut are compared as they are
        let depth = if (a.len() + b.len()) * 10 > size * 9 { depth + 24 } else { depth + 1 };
        pairs(&a, &b, pad, depth, hit);
    };
    if size > 4000 {
        rayon::join(|| half(&low), || half(&high));
    } else {
        half(&low);
        half(&high);
    }
}

fn flags(n: usize) -> Vec<AtomicBool> {
    (0..n).map(|_| AtomicBool::new(false)).collect()
}

/// The triangles along the seam, with those around them.
struct Strip<'a> {
    whole: &'a Solid<'a>,
    is_near: Vec<bool>,
    /// by strip triangle, the solid's own
    tris: Vec<u32>,
    /// a rim as in [`Part`], in corners of the solid
    rim: Vec<(u32, u32)>,
    mesh: MeshData,
}

impl<'a> Strip<'a> {
    fn new(s: &'a Solid<'a>, hit: Vec<AtomicBool>, tol: f64) -> Self {
        let mut is_near: Vec<bool> = hit.into_iter().map(AtomicBool::into_inner).collect();
        is_near = with_flat_neighbours(s, is_near, tol);
        // every triangle round a corner of these: what the kernel weighs at the seam is all there
        let touched = flags(s.mesh.positions.len());
        (0..is_near.len() as u32).into_par_iter().filter(|&t| is_near[t as usize]).for_each(|t| {
            s.tri(t).iter().for_each(|&c| touched[c as usize].store(true, Relaxed));
        });
        let is_near: Vec<bool> =
            (0..is_near.len() as u32).into_par_iter().map(|t| s.tri(t).iter().any(|&c| touched[c as usize].load(Relaxed))).collect();
        let tris: Vec<u32> = (0..is_near.len() as u32).filter(|&t| is_near[t as usize]).collect();
        let rim = rim(s, &is_near);

        let m = s.mesh;
        let mut mesh = MeshData::default();
        let mut ids: FastMap<u32, u32> = FastMap::default();
        for &t in &tris {
            let new = m.indices[t as usize].map(|v| {
                *ids.entry(v).or_insert_with(|| {
                    let v = v as usize;
                    mesh.positions.push(m.positions[s.corner[v] as usize]);
                    mesh.normals.extend(m.normals.get(v));
                    mesh.uvs.extend(m.uvs.get(v));
                    mesh.colors.extend(m.colors.get(v));
                    mesh.positions.len() as u32 - 1
                })
            });
            mesh.indices.push(new);
            mesh.mat_slots.push(s.slot(t));
        }
        Self { whole: s, is_near, tris, rim, mesh }
    }

    /// The strip as a solid of its own, all but closed.
    fn solid(&self) -> Solid<'_> {
        let corner = equal_points(&self.mesh);
        let edges = Edges::of(&self.mesh, &corner);
        Solid { mesh: &self.mesh, corner, edges, bounds: self.whole.bounds }
    }

    /// Closes every loop of the rim with a fan round a point of its own.
    fn fans(&self) -> Option<Cover> {
        let mut next: FastMap<u32, Vec<u32>> = FastMap::default();
        for &(a, b) in &self.rim {
            next.entry(a).or_default().push(b);
        }
        let s = self.whole;
        let (mut points, mut tris) = (Vec::new(), Vec::new());
        let mut place: FastMap<u32, usize> = FastMap::default();
        let mut path: Vec<u32> = Vec::new();
        let mut close = |ring: &[u32]| {
            let p: Vec<DVec3> = ring.iter().map(|&c| s.at(c)).collect();
            let mid = p.iter().sum::<DVec3>() / p.len() as f64;
            let turn = |k: usize| (p[k], p[(k + 1) % p.len()]);
            let n: DVec3 = (0..p.len()).map(turn).map(|(a, b)| (a - mid).cross(b - mid)).sum();
            let long: f64 = (0..p.len()).map(turn).map(|(a, b)| a.distance(b)).sum();
            let base = points.len() as u32;
            // well off the plane of the ring, so no triangle of the fan is a line
            points.push(mid + n.normalize_or(DVec3::Y) * long * 0.3);
            points.extend(&p);
            let len = p.len() as u32;
            tris.extend((0..len).map(|k| [base + 1 + k, base + 1 + (k + 1) % len, base]));
        };
        for &(start, _) in &self.rim {
            let mut at = start;
            loop {
                if let Some(&k) = place.get(&at) {
                    if path.len() - k < 3 {
                        return no(line!());
                    }
                    close(&path[k..]);
                    path.drain(k + 1..).for_each(|c| {
                        place.remove(&c);
                    });
                } else {
                    place.insert(at, path.len());
                    path.push(at);
                }
                match next.get_mut(&at).and_then(Vec::pop) {
                    Some(b) => at = b,
                    None if path.len() == 1 => break,
                    None => return None,
                }
            }
            path.clear();
            place.clear();
        }
        Some(Cover { points, tris })
    }
}

/// Keeps the kernel from meeting the fans, and tells which corners are their points.
fn hide_fans(k: &mut ManifoldImpl) -> Vec<bool> {
    let mut tip = vec![true; k.vert_pos.len()];
    let fan = |t: usize| k.mesh_relation.tri_ref[t].face_id >= COVER as i32;
    let faces = k.halfedge.len() / 3;
    let corners = |t: usize| [0, 1, 2].map(|j| k.halfedge[3 * t + j].start_vert as usize);
    let mut boxes = Vec::with_capacity(faces);
    for t in 0..faces {
        if fan(t) {
            boxes.push(KernelBox::new());
            continue;
        }
        let c = corners(t);
        c.iter().for_each(|&v| tip[v] = false);
        let mut b = KernelBox::from_points(k.vert_pos[c[0]], k.vert_pos[c[1]]);
        b.union_point(k.vert_pos[c[2]]);
        boxes.push(b);
    }
    k.collider.update_boxes(boxes);
    tip
}

/// The kernel's own test, on the strip without its fans.
fn crosses_itself(k: &ManifoldImpl, tip: &[bool]) -> bool {
    let mut bare = k.clone();
    for t in bare.halfedge.chunks_exact_mut(3) {
        if let Some(p) = t.iter().map(|h| h.start_vert).find(|&v| tip[v as usize]) {
            t.iter_mut().for_each(|h| (h.start_vert, h.end_vert) = (p, p));
        }
    }
    has_self_intersections(&bare)
}

/// Drops what the fans' edges ran into.
fn only_real(x: &mut Intersections, k: &ManifoldImpl, tip: &[bool], side: usize) {
    let real = |e: i32| {
        let h = &k.halfedge[e as usize];
        !tip[h.start_vert as usize] && !tip[h.end_vert as usize]
    };
    let keep: Vec<bool> = x.p1q2.iter().map(|p| real(p[side])).collect();
    let mut i = keep.iter();
    x.p1q2.retain(|_| *i.next().unwrap());
    let mut i = keep.iter();
    x.x12.retain(|_| *i.next().unwrap());
    let mut i = keep.iter();
    x.v12.retain(|_| *i.next().unwrap());
}

/// How often the other solid winds round each corner of a strip: counted at one corner far from
/// the seam, then followed along the edges; the kernel counts a way out of the solid as one up.
/// `beside` are the boxes of the other strip.
fn windings(k: &ManifoldImpl, tip: &[bool], x: &Intersections, side: usize, other: &Solid, beside: &[Small], pad: f32, rim: &[bool]) -> Option<Vec<i32>> {
    const UNKNOWN: i32 = i32::MIN;
    let mut step: FastMap<u32, i32> = FastMap::default();
    for (p, s) in x.p1q2.iter().zip(&x.x12) {
        *step.entry(p[side] as u32).or_default() -= s;
    }
    let n = k.vert_pos.len();
    let mut out: Vec<Vec<(u32, i32)>> = vec![Vec::with_capacity(6); n];
    let mut fans: Vec<(usize, usize)> = Vec::new();
    for (e, h) in k.halfedge.iter().enumerate().filter(|(_, h)| h.start_vert < h.end_vert && h.start_vert >= 0) {
        let (a, b) = (h.start_vert as usize, h.end_vert as usize);
        if tip[a] || tip[b] {
            fans.push(if tip[a] { (a, b) } else { (b, a) });
            continue;
        }
        let d = step.get(&(e as u32)).copied().unwrap_or(0);
        out[a].push((b as u32, d));
        out[b].push((a as u32, -d));
    }
    // first against the corner each piece is entered by
    let mut w = vec![UNKNOWN; n];
    let mut piece = vec![0u32; n];
    let mut starts = Vec::new();
    let mut stack = Vec::new();
    // A corner that lies on the other solid is on neither side of it. Those of the rim never do.
    let clear = |v: usize| {
        let p = k.vert_pos[v];
        let p = [p.x as f32, p.y as f32, p.z as f32];
        rim[v] || !beside.iter().any(|b| meet(b, &(p, p, 0), pad))
    };
    let seeds = (0..n).filter(|&v| rim[v]).chain(0..n);
    let mut unclear = 0;
    for v in seeds {
        if tip[v] || w[v] != UNKNOWN {
            continue;
        }
        if !clear(v) {
            unclear += 1;
            if unclear > 1000 {
                return no(line!());
            }
            continue;
        }
        let p = k.vert_pos[v];
        w[v] = 0;
        piece[v] = starts.len() as u32;
        starts.push(DVec3::new(p.x, p.y, p.z));
        if starts.len() > LOOSE {
            return no(line!());
        }
        stack.push(v as u32);
        while let Some(a) = stack.pop() {
            for &(b, d) in &out[a as usize] {
                let want = w[a as usize] + d;
                if w[b as usize] == UNKNOWN {
                    w[b as usize] = want;
                    piece[b as usize] = piece[a as usize];
                    stack.push(b);
                } else if w[b as usize] != want {
                    return no(line!());
                }
            }
        }
    }
    if (0..n).any(|v| !tip[v] && w[v] == UNKNOWN) {
        return no(line!());
    }
    let at_start = windings_at(&starts, other);
    (0..n).filter(|&v| !tip[v]).for_each(|v| w[v] += at_start[piece[v] as usize]);
    for (t, v) in fans {
        if w[t] == UNKNOWN {
            w[t] = w[v];
        } else if w[t] != w[v] {
            return no(line!());
        }
    }
    // around a solid that overlaps itself the count goes past one
    w.iter().all(|x| (0..=1).contains(x)).then_some(w)
}

/// [`winding`] at many places, in one pass over the solid.
fn windings_at(at: &[DVec3], s: &Solid) -> Vec<i32> {
    let mut order: Vec<usize> = (0..at.len()).collect();
    order.sort_by(|&i, &j| at[i].x.total_cmp(&at[j].x));
    let xs: Vec<f64> = order.iter().map(|&i| at[i].x).collect();
    let n = s.mesh.indices.len() as u32;
    let step = 1 << 15;
    let part = |c: u32| {
        let mut sum = vec![0; at.len()];
        for t in c * step..n.min((c + 1) * step) {
            let t = s.points(t);
            let (lo, hi) = (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]));
            let from = xs.partition_point(|&x| x < lo.x);
            for &i in order[from..].iter().take_while(|&&i| at[i].x <= hi.x) {
                if at[i].y >= lo.y && at[i].y <= hi.y && at[i].z <= hi.z {
                    sum[i] += winding(at[i], std::iter::once(t));
                }
            }
        }
        sum
    };
    let add = |mut a: Vec<i32>, b: Vec<i32>| {
        a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
        a
    };
    (0..n.div_ceil(step)).into_par_iter().map(part).reduce(|| vec![0; at.len()], add)
}

/// By triangle, the connected patch it is in; `NONE` in the strip. And a triangle of each patch.
fn patches(s: &Solid, is_near: &[bool]) -> (Vec<u32>, Vec<u32>) {
    let mut up: Vec<u32> = (0..is_near.len() as u32).collect();
    fn root(up: &mut [u32], mut t: u32) -> u32 {
        while up[t as usize] != t {
            up[t as usize] = up[up[t as usize] as usize];
            t = up[t as usize];
        }
        t
    }
    for (_, run) in s.edges.runs() {
        let mut far = run.iter().map(|e| e.1 >> 1).filter(|&t| !is_near[t as usize]);
        let Some(first) = far.next() else { continue };
        for t in far {
            let (a, b) = (root(&mut up, first), root(&mut up, t));
            // the lowest number leads, so the outcome is the same every time
            up[a.max(b) as usize] = a.min(b);
        }
    }
    let mut of = vec![NONE; up.len()];
    let mut firsts = Vec::new();
    for t in 0..up.len() as u32 {
        if is_near[t as usize] {
            continue;
        }
        let r = root(&mut up, t);
        if r == t {
            of[t as usize] = firsts.len() as u32;
            firsts.push(t);
        } else {
            of[t as usize] = of[r as usize];
        }
    }
    (of, firsts)
}

/// Do separate shells of one solid run into each other within `zone`? Also true when there are too
/// many of them side by side to tell quickly.
fn shells_cross(s: &Solid, all: Vec<Small>, zone: &Small) -> bool {
    let (of, firsts) = patches(s, &vec![false; s.mesh.indices.len()]);
    if firsts.len() < 2 {
        return false;
    }
    let mut shells: Vec<Vec<Small>> = vec![Vec::new(); firsts.len()];
    all.into_iter().filter(|t| meet(t, zone, 0.0)).for_each(|t| shells[of[t.2 as usize] as usize].push(t));
    let mut order: Vec<(Small, Vec<Small>)> = shells.into_iter().filter(|l| !l.is_empty()).map(|l| (around(&l), l)).collect();
    order.sort_by(|a, b| a.0 .0[0].total_cmp(&b.0 .0[0]));
    let crossed = AtomicBool::new(false);
    let mut tries = 0;
    for (i, (box_a, a)) in order.iter().enumerate() {
        for (_, b) in order[i + 1..].iter().take_while(|o| o.0 .0[0] <= box_a.1[0]).filter(|o| meet(&o.0, box_a, 0.0)) {
            tries += 1;
            pairs(a, b, 0.0, 0, &|t, u| {
                if !crossed.load(Relaxed) && fold::line(&s.points(t), &s.points(u), 0.0, 0.0).is_some() {
                    crossed.store(true, Relaxed);
                }
            });
            if tries > 64 || crossed.load(Relaxed) {
                return true;
            }
        }
    }
    false
}

/// Which patches away from the seam lie inside the other solid. `at` is the count at rim corners.
fn insides(s: &Solid, st: &Strip, at: &FastMap<u32, i32>, other: &Solid) -> Option<(Vec<u32>, Vec<bool>)> {
    let (of, firsts) = patches(s, &st.is_near);
    let mut w: Vec<Option<i32>> = vec![None; firsts.len()];
    let on: FastMap<u32, ()> = st.rim.iter().flat_map(|e| [(e.0, ()), (e.1, ())]).collect();
    let mut is_on = vec![false; s.mesh.positions.len()];
    on.keys().for_each(|&c| is_on[c as usize] = true);
    for (t, &p) in of.iter().enumerate().filter(|x| *x.1 != NONE) {
        for c in s.tri(t as u32) {
            if is_on[c as usize] {
                let here = *at.get(&c)?;
                if *w[p as usize].get_or_insert(here) != here {
                    return no(line!());
                }
            }
        }
    }
    let loose: Vec<usize> = (0..w.len()).filter(|&p| w[p].is_none()).collect();
    if loose.len() > LOOSE {
        return no(line!());
    }
    let at: Vec<DVec3> = loose.iter().map(|&p| s.points(firsts[p])[0]).collect();
    if !at.is_empty() {
        loose.iter().zip(windings_at(&at, other)).for_each(|(&p, x)| w[p] = Some(x));
    }
    let inside = w.into_iter().map(|w| match w {
        Some(0) => Some(false),
        Some(1) => Some(true),
        _ => None,
    });
    Some((of, inside.collect::<Option<_>>()?))
}

/// The cut, and how many of its triangles, counted from the first, are not plain copies.
pub(super) fn cut(op: BooleanOp, a: &Solid, b: &Solid, tol: f64, near: f64) -> Option<(MeshData, usize)> {
    let count = a.mesh.indices.len() + b.mesh.indices.len();
    if count < HEAVY {
        return no(line!());
    }
    let hits = [flags(a.mesh.indices.len()), flags(b.mesh.indices.len())];
    let pad = (4.0 * tol).max(2.0 * near) as f32;
    let zone = (reach(&a.bounds), reach(&b.bounds));
    let (ba, bb) = rayon::join(|| boxes(a.mesh, Some((&zone.1, pad))), || boxes(b.mesh, Some((&zone.0, pad))));
    pairs(&ba, &bb, pad, 0, &|s, t| {
        hits[0][s as usize].store(true, Relaxed);
        hits[1][t as usize].store(true, Relaxed);
    });
    // the usual way melts shells that run into each other wherever the other solid's box reaches
    let (mixed_a, mixed_b) = rayon::join(|| shells_cross(a, ba, &zone.1), || shells_cross(b, bb, &zone.0));
    if mixed_a || mixed_b {
        return no(line!());
    }
    let [ha, hb] = hits;
    let (sa, sb) = rayon::join(|| Strip::new(a, ha, tol), || Strip::new(b, hb, tol));
    // no seam to speak of, or hardly anything but seam
    if sa.tris.is_empty() || sb.tris.is_empty() || (sa.tris.len() + sb.tris.len()) * 2 > count {
        return no(line!());
    }
    let (fa, fb) = (sa.fans()?, sb.fans()?);
    let (small_a, small_b) = rayon::join(|| sa.solid(), || sb.solid());
    let colors = !a.mesh.colors.is_empty() || !b.mesh.colors.is_empty();
    let walls = op != BooleanOp::Union;
    let base = sa.tris.len() as u32;
    let all = |s: &Strip| (0..s.tris.len() as u32).collect::<Vec<_>>();
    // faces to bring into one plane first: the usual way does that
    if flush::frame((&small_a, &all(&sa)), (&small_b, &all(&sb)), near).is_some() {
        return no(line!());
    }
    let (ka, kb) = rayon::join(
        || import(&small_a, &all(&sa), Some(&fa), 0, true, tol, colors, None),
        || import(&small_b, &all(&sb), Some(&fb), base, !walls, tol, colors, None),
    );
    if ka.solid.status() != KernelError::NoError || kb.solid.status() != KernelError::NoError {
        return no(line!());
    }
    let (mut p, mut q) = (ka.solid.into_impl(), kb.solid.into_impl());
    let (tip_p, tip_q) = (hide_fans(&mut p), hide_fans(&mut q));
    let (bad_p, bad_q) = rayon::join(|| crosses_itself(&p, &tip_p), || crosses_itself(&q, &tip_q));
    if bad_p || bad_q {
        return no(line!());
    }

    let kind = kernel_op(op);
    let mut seam = Boolean3::new(&p, &q, kind);
    if !seam.valid {
        return no(line!());
    }
    only_real(&mut seam.xv12, &p, &tip_p, 0);
    only_real(&mut seam.xv21, &q, &tip_q, 1);
    let place = |v: DVec3| [v.x, v.y, v.z].map(|x| (x + 0.0).to_bits());
    let spots = |s: &Strip| -> FastMap<[u64; 3], u32> {
        s.rim.iter().flat_map(|e| [e.0, e.1]).map(|c| (place(s.whole.at(c)), c)).collect()
    };
    let (rim_p, rim_q) = (spots(&sa), spots(&sb));
    let own = |k: &ManifoldImpl, rim: &FastMap<[u64; 3], u32>| -> Vec<Option<u32>> {
        k.vert_pos.iter().map(|v| rim.get(&place(DVec3::new(v.x, v.y, v.z))).copied()).collect()
    };
    let (own_p, own_q) = (own(&p, &rim_p), own(&q, &rim_q));
    let yes = |o: &[Option<u32>]| o.iter().map(|x| x.is_some()).collect::<Vec<_>>();
    seam.w03 = windings(&p, &tip_p, &seam.xv12, 0, b, &boxes(&sb.mesh, None), pad, &yes(&own_p))?;
    seam.w30 = windings(&q, &tip_q, &seam.xv21, 1, a, &boxes(&sa.mesh, None), pad, &yes(&own_q))?;
    let counts = |o: &[Option<u32>], w: &[i32]| -> FastMap<u32, i32> {
        o.iter().zip(w).filter_map(|(c, w)| c.map(|c| (c, *w))).collect()
    };
    let (at_p, at_q) = (counts(&own_p, &seam.w03), counts(&own_q, &seam.w30));
    let (far_a, far_b) = rayon::join(|| insides(a, &sa, &at_p, b), || insides(b, &sb, &at_q, a));
    let (far_a, far_b) = (far_a?, far_b?);
    let done = Manifold::from_impl(boolean_result(&p, &q, kind, &seam));
    if done.status() != KernelError::NoError {
        return no(line!());
    }
    drop((p, q, seam));

    let mut out = Output::default();
    out.mesh.closed = true;
    let mut edges = Net(Vec::new());
    let look = common_look(a, &sa.tris);
    let plan = Plan { op, base, scale: if walls { texture_scale(a.mesh) } else { 1.0 }, look, colors };
    let mut looks = (walls && (0..a.mesh.indices.len() as u32).any(|t| a.slot(t) & PAINT_BITS != look)).then(Looks::default);
    if looks.is_some() {
        // walls take the look they touch along the whole seam: that needs all of them at once
        return no(line!());
    }
    take(&mut out, &mut edges, &mut looks, &done.get_mesh_glp::<f64, u32>(-1), &ka.faces, &kb.faces, &plan);
    drop(done);
    let worked = out.mesh.indices.len();

    // what is kept of each solid away from the seam
    let keep = |(of, inside): &(Vec<u32>, Vec<bool>), want: bool| -> Vec<bool> {
        of.iter().map(|&p| p != NONE && inside[p as usize] == want).collect()
    };
    let keep_a = keep(&far_a, op == BooleanOp::Intersection);
    let keep_b = keep(&far_b, op != BooleanOp::Union);
    let more = |k: &[bool]| k.iter().filter(|x| **x).count();
    let extra = more(&keep_a) + more(&keep_b);
    let m = &mut out.mesh;
    m.indices.reserve_exact(extra);
    m.mat_slots.reserve_exact(extra);
    m.positions.reserve(extra / 2);
    m.normals.reserve(extra / 2);
    m.uvs.reserve(extra / 2);
    add_kept(&mut out, &mut edges, a, &sa.rim, &keep_a, colors);
    if walls {
        add_walls(&mut out, &mut edges, b, &sb, &keep_b, tol, &plan);
    } else {
        add_kept(&mut out, &mut edges, b, &sb.rim, &keep_b, colors);
    }
    if out.mesh.indices.is_empty() || edges.open().is_some() {
        return no(line!());
    }
    Some((out.mesh, worked))
}

/// The rim edges beside kept triangles, as the far side runs them.
fn rim_beside(s: &Solid, rim: &[(u32, u32)], keep: &[bool]) -> Vec<(u32, u32)> {
    let find = |&(a, b): &(u32, u32)| s.edges.along(a, b).iter().any(|e| keep[(e.1 >> 1) as usize]);
    rim.iter().filter(|e| find(e)).copied().collect()
}

fn add_kept(out: &mut Output, edges: &mut Net, s: &Solid, rim: &[(u32, u32)], keep: &[bool], colors: bool) {
    let rim = rim_beside(s, rim, keep);
    let leave: Vec<bool> = keep.iter().map(|k| !k).collect();
    add_far(out, edges, s, &leave, &rim, colors);
}

/// Patches of the cutter that become walls of the body, turned over when it was cut away.
fn add_walls(out: &mut Output, edges: &mut Net, s: &Solid, st: &Strip, keep: &[bool], tol: f64, plan: &Plan) {
    let flip = plan.op == BooleanOp::Difference;
    for (a, b) in rim_beside(s, &st.rim, keep) {
        let (a, b) = if flip { (b, a) } else { (a, b) };
        edges.edge(bits(s.mesh.positions[a as usize]), bits(s.mesh.positions[b as usize]));
    }
    let tris: Vec<u32> = (0..keep.len() as u32).filter(|&t| keep[t as usize]).collect();
    if tris.is_empty() {
        return;
    }
    let (face, faces) = name_faces(s, &tris, false, tol);
    // by corner and by the side its texture is thrown from
    let mut known = vec![[NONE; 3]; s.mesh.positions.len()];
    for (&t, &f) in tris.iter().zip(&face) {
        let f = faces[f as usize];
        let mut new = s.mesh.indices[t as usize].map(|v| {
            let id = &mut known[v as usize][f.axis as usize];
            if *id == NONE {
                let p = s.mesh.positions[s.corner[v as usize] as usize];
                let n = if flip { -s.normal(v) } else { s.normal(v) };
                let color = plan.colors.then(|| s.color(v));
                *id = out.vertex(p, n.as_vec3().to_array(), plan.wall_uv(f, dvec(p)), color);
            }
            *id
        });
        if flip {
            new.swap(1, 2);
        }
        out.mesh.indices.push(new);
        out.mesh.mat_slots.push(plan.wall_slot(f));
    }
}

/// The usual way it is.
fn no<T>(line: u32) -> Option<T> {
    if cfg!(test) {
        eprintln!("not by strips: line {line}");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grid closed both ways round, or with its first and last row drawn to a point.
    fn grid(rows: u32, cols: u32, ring: bool, at: impl Fn(f32, f32) -> [f32; 3]) -> MeshData {
        let mut m = MeshData::default();
        for i in 0..=rows {
            for j in 0..=cols {
                let (u, v) = ((i % if ring { rows } else { rows + 1 }) as f32 / rows as f32, (j % cols) as f32 / cols as f32);
                let p = at(u, v);
                m.positions.push(p);
                m.normals.push(DVec3::from_array(p.map(f64::from)).normalize_or(DVec3::Y).as_vec3().to_array());
                m.uvs.push([j as f32 / cols as f32, i as f32 / rows as f32]);
            }
        }
        for i in 0..rows {
            for j in 0..cols {
                let (a, b) = (i * (cols + 1) + j, (i + 1) * (cols + 1) + j);
                m.indices.extend((ring || i > 0).then_some([a, a + 1, b]));
                m.indices.extend((ring || i + 1 < rows).then_some([a + 1, b + 1, b]));
            }
        }
        m.closed = true;
        if m.signed_volume() < 0.0 {
            m.indices.iter_mut().for_each(|t| t.swap(1, 2));
        }
        m
    }

    fn ball(r: f32, at: [f32; 3], bumps: f32) -> MeshData {
        grid(110, 220, false, |u, v| {
            let ((s, c), (t, w)) = ((u * std::f32::consts::PI).sin_cos(), (v * std::f32::consts::TAU).sin_cos());
            let s = if u == 0.0 || u == 1.0 { 0.0 } else { s };
            let r = r * (1.0 + bumps * (s * w * 23.0).sin() * (c * 19.0).cos() * (s * t * 17.0).cos());
            [at[0] + r * s * w, at[1] + r * c, at[2] + r * s * t]
        })
    }

    fn ring(at: [f32; 3]) -> MeshData {
        grid(220, 110, true, |u, v| {
            let ((s, c), (t, w)) = ((u * std::f32::consts::TAU).sin_cos(), (v * std::f32::consts::TAU).sin_cos());
            [at[0] + (1.0 + 0.3 * w) * c, at[1] + 0.3 * t, at[2] + (1.0 + 0.3 * w) * s]
        })
    }

    fn area(m: &MeshData) -> f64 {
        m.indices.iter().map(|t| cross(t.map(|i| dvec(m.positions[i as usize]))).length() * 0.5).sum()
    }

    /// By place and normal of each corner, in an order of its own: how many triangles are in one only.
    fn differ(a: &MeshData, b: &MeshData) -> usize {
        let list = |m: &MeshData| {
            let mut l: Vec<_> = m
                .indices
                .iter()
                .map(|t| {
                    let mut c = t.map(|i| (bits(m.positions[i as usize]), m.normals[i as usize].map(|x| (x * 1e3).round() as i32), m.uvs[i as usize].map(|x| (x * 1e3).round() as i32)));
                    let first = (0..3).min_by_key(|&k| c[k]).unwrap();
                    c.rotate_left(first);
                    c
                })
                .collect();
            l.sort_unstable();
            l
        };
        let (a, b) = (list(a), list(b));
        let (mut i, mut j, mut same) = (0, 0, 0);
        while i < a.len() && j < b.len() {
            match a[i].cmp(&b[j]) {
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
                std::cmp::Ordering::Equal => (i, j, same) = (i + 1, j + 1, same + 1),
            }
        }
        a.len() + b.len() - 2 * same
    }

    fn same_as_whole(a: &MeshData, b: &MeshData) {
        for op in [BooleanOp::Union, BooleanOp::Difference, BooleanOp::Intersection] {
            let (whole, _) = combine(op, a, b, false).unwrap();
            let (part, way) = combine(op, a, b, true).unwrap();
            assert!(matches!(way, Way::Strip(_)), "{op:?} took the usual way");
            assert!(is_closed(&part), "{op:?} is open");
            assert_eq!(part.indices.len(), part.mat_slots.len());
            assert!(part.normals.len() == part.positions.len() && part.uvs.len() == part.positions.len());
            let (v, w) = (part.signed_volume() as f64, whole.signed_volume() as f64);
            assert!((v - w).abs() < 1e-6 * w.abs().max(0.1), "{op:?} volume {v} is not {w}");
            assert!((area(&part) - area(&whole)).abs() < 1e-6 * area(&whole), "{op:?} area");
            let d = differ(&part, &whole);
            assert!(d * 200 <= whole.indices.len(), "{op:?}: {d} of {} triangles differ", whole.indices.len());
            let Way::Strip(new) = way else { unreachable!() };
            assert!(!fold::crosses(&part, new));
            assert!(fold::worse(&part, &[a, b], fold::Step::Cut).is_none());
        }
    }

    #[test]
    fn two_balls_come_out_as_they_do_whole() {
        same_as_whole(&ball(1.0, [0.0; 3], 0.0), &ball(1.0, [1.0, 0.0, 0.0], 0.0));
    }

    #[test]
    fn a_seam_of_many_loops() {
        same_as_whole(&ball(1.0, [0.0; 3], 0.08), &ball(1.0, [0.12, 0.05, 0.03], 0.0));
        same_as_whole(&ring([0.0; 3]), &ring([1.0, 0.1, 0.05]));
        same_as_whole(&ring([0.0; 3]), &ball(0.6, [1.0, 0.1, 0.05], 0.03));
    }

    /// A shell that touches no seam is kept or dropped by where it lies.
    #[test]
    fn loose_shells_go_where_they_belong() {
        let b = ball(1.0, [1.0, 0.0, 0.0], 0.0);
        let two = merge_meshes(&[ball(1.0, [0.0; 3], 0.0), ball(0.2, [1.5, 0.0, 0.0], 0.0), ball(0.2, [0.0, 3.0, 0.0], 0.0)]).unwrap();
        same_as_whole(&two, &b);
        same_as_whole(&b, &two);
    }

    /// A plain rod is all seam and has no rim of its own.
    #[test]
    fn a_small_cutter_in_a_heavy_body() {
        let rod = |r: f32, x: f32| {
            let m = grid(4, 24, false, |u, v| {
                let ((s, c), k) = ((v * std::f32::consts::TAU).sin_cos(), (u * 4.0).round() as usize);
                let r = [0.0, r, r, r, 0.0][k];
                [x + r * c, [-1.5, -1.5, 0.2, 1.5, 1.5][k], r * s]
            });
            m
        };
        same_as_whole(&ball(1.0, [0.0; 3], 0.0), &rod(0.1, 0.4));
        same_as_whole(&ball(1.0, [0.0; 3], 0.0), &merge_meshes(&[rod(0.1, 0.4), rod(0.05, -0.3)]).unwrap());
    }

    /// Solids that overlap themselves need the kernel's own way of counting.
    #[test]
    fn a_solid_that_overlaps_itself_goes_the_usual_way() {
        let twice = merge_meshes(&[ball(1.0, [0.0; 3], 0.0), ball(1.0, [0.1, 0.3, 0.0], 0.0)]).unwrap();
        assert!(!matches!(combine(BooleanOp::Union, &twice, &ball(1.0, [1.0, 0.0, 0.0], 0.0), true).unwrap().1, Way::Strip(_)));
        // also where they meet well away from the seam
        let aside = merge_meshes(&[ball(1.0, [0.0; 3], 0.0), ball(0.1, [0.4, 0.9, 0.0], 0.0)]).unwrap();
        assert!(!matches!(combine(BooleanOp::Union, &aside, &ball(1.0, [1.0, 0.0, 0.0], 0.0), true).unwrap().1, Way::Strip(_)));
    }

    #[test]
    fn something_crossed_is_found() {
        let both = merge_meshes(&[ball(1.0, [0.0; 3], 0.0), ball(1.0, [0.1, 0.3, 0.0], 0.0)]).unwrap();
        assert!(fold::crosses(&both, both.indices.len() / 2));
        assert!(!fold::crosses(&ball(1.0, [0.0; 3], 0.0), 5000));
    }

    /// Two grilles of long bars crossing at a slant: no halving parts them, so it must soon stop
    /// trying. Counted, not timed, so a busy computer cannot fail it.
    #[test]
    fn crossed_grilles_are_not_compared_over_and_over() {
        let grille = |slant: f32| -> Vec<Small> {
            let one = |t: u32| {
                let x = (t / 24) as f32 * 0.04 - 1.2;
                let (low, high) = ((x - slant).min(x + slant), (x - slant).max(x + slant));
                ([low, -0.01, -1.5], [high, 0.01, 1.5], t)
            };
            (0..60 * 24).map(one).collect()
        };
        let (a, b) = (grille(1.0), grille(-1.0));
        let met = a.iter().map(|s| b.iter().filter(|t| meet(s, t, 0.0)).count()).sum::<usize>();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        pairs(&a, &b, 0.0, 0, &|_, _| {
            calls.fetch_add(1, Relaxed);
        });
        let calls = calls.into_inner();
        assert!(met > 100_000 && calls >= met && calls <= met * 8, "{calls} for {met}");
    }
}
