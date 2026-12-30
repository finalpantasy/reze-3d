//! Fewer triangles (decimate) and even triangles (remesh).

use super::surface::Bvh;
use super::topo::{is_watertight, Deform, Topo, CREASE_DEG};
use super::{bad, budget};
use crate::csg::{each_edge_has_two_sides, equal_points, Edges, FastMap};
use crate::normals_uv::{apply_crease_normals, apply_project_uv};
use glam::DVec3;
use rayon::prelude::*;
use reze_ops::UvMode;
use reze_types::{MeshData, RezeError, RezeResult};
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};

pub(super) fn decimate(
    base: &MeshData,
    ratio: Option<f64>,
    triangles: Option<u32>,
    warnings: &mut Vec<String>,
) -> RezeResult<MeshData> {
    if !base.mat_slots.is_empty() && base.mat_slots.len() != base.indices.len() {
        return Err(bad(format!(
            "decimate received {} material slots for {} triangles",
            base.mat_slots.len(), base.indices.len()
        )));
    }
    let start = warnings.len();
    let (mut out, want, mut missing) = reduced(base, ratio, triangles, warnings)?;
    // Some imported surfaces have inward winding despite the flag.
    // Only carry the closed flag when the input meets its volume contract.
    let solid = base.closed && base.signed_volume() > 0.0;
    let usable = |m: &MeshData| {
        if m.indices.is_empty() {
            return base.indices.is_empty();
        }
        if solid {
            return m.signed_volume() > 0.0 && is_watertight(m);
        }
        is_watertight(m) || !is_watertight(base)
    };
    if missing.is_none() && usable(&out) {
        out.closed = solid;
        return Ok(out);
    }
    let reason = |slot| match slot {
        Some(s) => format!("preserve material slot {s} on a retained piece"),
        None => "keep the surface intact".to_owned(),
    };
    drop(out);
    warnings.truncate(start);

    // An aggressive target can flatten a solid into two coincident sheets,
    // or remove every piece. Retry halfway back on a logarithmic scale.
    let more = (want as f64 * base.indices.len() as f64).sqrt().ceil() as usize;
    if want < more && more < base.indices.len() {
        let (mut safer, _, retry_missing) = reduced(base, None, Some(more as u32), warnings)?;
        if retry_missing.is_none() && usable(&safer) {
            safer.closed = solid;
            warnings.push(format!(
                "decimate kept {} triangles to {} (requested {want})", safer.indices.len(), reason(missing)
            ));
            return Ok(safer);
        }
        missing = missing.or(retry_missing);
        warnings.truncate(start);
    }
    base.validate()?;
    warnings.push(format!(
        "decimate kept the original to {} (requested {want} triangles)", reason(missing)
    ));
    Ok(base.clone())
}

fn reduced(
    base: &MeshData,
    ratio: Option<f64>,
    triangles: Option<u32>,
    warnings: &mut Vec<String>,
) -> RezeResult<(MeshData, usize, Option<u16>)> {
    let (mut buf, mut corner) = Deform::new(base)?.for_reduction();
    let want = match (ratio, triangles) {
        (Some(r), None) if r > 0.0 && r <= 1.0 => (buf.indices.len() as f64 * r).round() as usize,
        (None, Some(n)) if n > 0 => n as usize,
        _ => return Err(bad("decimate needs a ratio in (0, 1] or a triangle count")),
    }
    .clamp(4, buf.indices.len().max(4));
    if buf.indices.len() < base.indices.len() && !base.mat_slots.is_empty() {
        let retained: HashSet<_> = buf.mat_slots.iter().copied().collect();
        if let Some(slot) = base.mat_slots.iter().find(|&s| !retained.contains(s)) {
            return Err(bad(format!("decimate: the initial weld would erase material slot {slot}")));
        }
    }
    let first = buf.mat_slots.first().copied().unwrap_or(0);
    let slots = split_materials(&mut buf, &mut corner);
    let mut out = unfolded(&buf.positions, &buf.indices, want, fewer(&buf.positions, &buf.indices, want, PART)?)?;
    if out.len() > want + want / 10 {
        // many loose pieces (bolts, chain links) can't each go below a few triangles: leave out the smallest
        let less = simplify(&buf.positions, &out, want, f32::MAX, meshoptimizer::SIMPLIFY_PRUNE)?.0;
        if less.len() < out.len() && less.len() >= (want / 2).max(4) {
            out = less;
        }
    }
    let piece = pieces(corner, &buf.indices);
    out = unpressed(&buf.positions, &buf.indices, &piece, want, out)?;
    let all = pieces_in(&piece, &buf.indices).0;
    let (kept, alive) = pieces_in(&piece, &out);
    let gone = all - kept;
    // Removed loose parts are reported below. On each retained part,
    // preserve at least one face of every assigned material.
    let check_labels = !slots.is_empty() || kept > 1;
    let mut needed = FastMap::default();
    if check_labels {
        let mut previous = None;
        for (t, &slot) in buf.indices.iter().zip(&buf.mat_slots) {
            let p = piece[t[0] as usize];
            if previous != Some((p, slot)) && alive[p as usize] {
                needed.insert((p, slot), ());
                previous = Some((p, slot));
            }
        }
    }
    drop(alive);
    if gone > 0 {
        warnings.push(format!(
            "decimate left out {gone} of {all} loose pieces to come down to {} triangles; ask for more to keep them",
            out.len()
        ));
    }
    let mut remap = vec![u32::MAX; buf.positions.len()];
    let mut m = MeshData::default();
    let mut labels = Vec::new();
    for tri in out {
        if !slots.is_empty() {
            let [a, b, c] = tri.map(|v| slots[v as usize]);
            if a != b || b != c {
                return Err(bad("decimate would cross a material seam; ask for more triangles"));
            }
        }
        let t = [0, 1, 2].map(|k| {
            let i = tri[k] as usize;
            if remap[i] == u32::MAX {
                remap[i] = m.positions.len() as u32;
                m.positions.push(buf.positions[i]);
                m.normals.push(buf.normals[i]);
                m.uvs.push(buf.uvs[i]);
                if !buf.colors.is_empty() {
                    m.colors.push(buf.colors[i]);
                }
                if check_labels {
                    labels.push((piece[i], slots.get(i).copied().unwrap_or(first)));
                }
            }
            remap[i]
        });
        m.indices.push(t);
    }
    drop((buf, remap, slots, piece));
    if m.indices.len() > want + want / 10 {
        warnings.push(format!(
            "decimate stopped at {} triangles; the shape can't go down to {want}",
            m.indices.len()
        ));
    }
    let full = m.indices.clone();
    if drop_slivers(&mut m) && !(each_edge_has_two_sides(base, &equal_points(base)) && m.indices.len() >= 4) {
        // parts that touch along an edge came with the shape
        m.indices = full;
    }
    if check_labels {
        // Sliver cleanup may have removed the last face of a material or
        // an entire small piece after the loose-piece count was taken.
        m.mat_slots = m.indices.iter().map(|t| {
            let label = labels[t[0] as usize];
            if !needed.is_empty() {
                needed.remove(&label);
            }
            label.1
        }).collect();
        if let Some(missing) = needed.keys().map(|k| k.1).min() {
            return Ok((m, want, Some(missing)));
        }
    } else {
        m.mat_slots = vec![first; m.indices.len()];
    }
    let m = apply_crease_normals(&m, CREASE_DEG)?;
    Ok((m, want, None))
}

/// The reducer respects attribute seams represented by distinct indices.
/// Give each vertex one material, splitting only vertices on a boundary.
/// A uniform material needs no per-vertex table.
fn split_materials(m: &mut MeshData, corner: &mut Vec<u32>) -> Vec<u16> {
    let first = m.mat_slots.first().copied().unwrap_or(0);
    if m.mat_slots.iter().all(|&s| s == first) {
        return Vec::new();
    }
    let mut slots = vec![0; m.positions.len()];
    for (t, &slot) in m.indices.iter().zip(&m.mat_slots) {
        for &i in t {
            slots[i as usize] = slot;
        }
    }
    let mut extra = FastMap::default();
    for (t, &slot) in m.indices.iter_mut().zip(&m.mat_slots) {
        for v in t {
            let i = *v as usize;
            if slots[i] == slot {
                continue;
            }
            *v = *extra.entry((*v, slot)).or_insert_with(|| {
                let next = m.positions.len() as u32;
                m.positions.push(m.positions[i]);
                m.normals.push(m.normals[i]);
                m.uvs.push(m.uvs[i]);
                if !m.colors.is_empty() {
                    m.colors.push(m.colors[i]);
                }
                slots.push(slot);
                corner.push(corner[i]);
                next
            });
        }
    }
    slots
}

/// The lowest corner of the piece each corner belongs to. Pieces share no corner.
fn pieces(mut piece: Vec<u32>, tris: &[[u32; 3]]) -> Vec<u32> {
    fn top(piece: &mut [u32], mut c: u32) -> u32 {
        while piece[c as usize] != c {
            piece[c as usize] = piece[piece[c as usize] as usize];
            c = piece[c as usize];
        }
        c
    }
    for t in tris {
        for (a, b) in [(t[0], t[1]), (t[1], t[2])] {
            let (a, b) = (top(&mut piece, a), top(&mut piece, b));
            piece[a.max(b) as usize] = a.min(b);
        }
    }
    for c in 0..piece.len() {
        piece[c] = top(&mut piece, c as u32);
    }
    piece
}

/// Count and mark the pieces that have triangles here.
fn pieces_in(piece: &[u32], tris: &[[u32; 3]]) -> (usize, Vec<bool>) {
    let mut seen = vec![false; piece.len()];
    let count = tris.iter().filter(|t| !std::mem::replace(&mut seen[piece[t[0] as usize] as usize], true)).count();
    (count, seen)
}

/// Taking an edge from a small solid can press it flat: two triangles back to back, which flicker.
/// The largest of those get a solid shape back while the triangles last, and the others go.
fn unpressed(
    p: &[[f32; 3]],
    full: &[[u32; 3]],
    piece: &[u32],
    want: usize,
    mut out: Vec<[u32; 3]>,
) -> RezeResult<Vec<[u32; 3]>> {
    let of = |t: &[u32; 3]| piece[t[0] as usize];
    let mut left: FastMap<u32, Vec<[u32; 3]>> = FastMap::default();
    for t in &out {
        let kept = left.entry(of(t)).or_default();
        if kept.len() < 3 {
            kept.push(*t);
        }
    }
    let pressed = |t: &[[u32; 3]]| t.len() == 2 && t[0].iter().all(|c| t[1].contains(c));
    left.retain(|_, t| pressed(t));
    if left.is_empty() {
        return Ok(out);
    }
    let mut whole: FastMap<u32, Vec<[u32; 3]>> = FastMap::default();
    for t in full.iter().filter(|t| left.contains_key(&of(t))) {
        whole.entry(of(t)).or_default().push(*t);
    }
    // the room a solid takes; a sheet with two sides was flat from the start and stays
    let mut flat: Vec<(f64, u32)> = Vec::new();
    for (&k, tris) in &whole {
        let at = |c: u32| DVec3::from_array(p[c as usize].map(f64::from));
        let o = at(tris[0][0]);
        let size = tris.iter().flatten().map(|&c| at(c).distance(o)).fold(0.0, f64::max);
        let room = tris.iter().map(|t| (at(t[0]) - o).dot((at(t[1]) - o).cross(at(t[2]) - o)) / 6.0).sum::<f64>();
        if room.abs() > size.powi(3) * 1e-6 {
            flat.push((room.abs(), k));
        }
    }
    flat.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let gone: HashSet<u32> = flat.iter().map(|f| f.1).collect();
    out.retain(|t| !gone.contains(&of(t)));
    for (_, k) in flat {
        if out.len() + 4 > want {
            break;
        }
        for few in [4, 6, 8, 12] {
            let solid = simplify(p, &whole[&k], few, f32::MAX, 0)?.0;
            if solid.len() >= 4 && !pressed(&solid) {
                if out.len() + solid.len() <= want {
                    out.extend(solid);
                }
                break;
            }
        }
    }
    Ok(out)
}

/// Taking corners away can leave a flap that passes through its neighbors, most often on small lumpy
/// shapes. Then other ways down are tried, to at most a tenth more, and the first clean one is taken.
/// A result that is clean or large stays as it is, and so does one from a large shape that was folded
/// before. A small one often has a graze in its fine mesh that thinning takes away.
fn unfolded(p: &[[f32; 3]], t: &[[u32; 3]], want: usize, first: Vec<[u32; 3]>) -> RezeResult<Vec<[u32; 3]>> {
    const MOST: usize = 4096;
    let folds = |t: &[[u32; 3]], most: usize| {
        let m = MeshData { positions: p.to_vec(), indices: t.to_vec(), ..Default::default() };
        crate::fold::crossing(&m, most).is_some()
    };
    if first.len() == t.len() || t.len() > MOST * 64 || !folds(&first, MOST) || folds(t, MOST * 64) && t.len() > MOST * 8 {
        return Ok(first);
    }
    // Edges always go in the same order, so a nearby count mostly brings the same flap back. Stopping
    // on the way starts the order anew and gives another surface.
    for percent in [100, 105, 110] {
        let n = (want * percent / 100).max(4);
        for stop in [0, 4, 3, 6, 2, 8, 5, 10] {
            let next = match n * stop {
                0 => simplify(p, t, n, f32::MAX, 0)?.0,
                stop if stop < t.len() => simplify(p, &simplify(p, t, stop, f32::MAX, 0)?.0, n, f32::MAX, 0)?.0,
                _ => continue,
            };
            if !folds(&next, MOST * 2) {
                return Ok(next);
            }
        }
    }
    Ok(first)
}

/// Triangles in one part when a large mesh is reduced on all cores.
const PART: usize = 1 << 16;

/// About `want` of the triangles, chosen so the shape changes least. A large mesh is first cut into
/// parts that are reduced side by side with their borders held, then finished as one piece.
fn fewer(p: &[[f32; 3]], t: &[[u32; 3]], want: usize, part: usize) -> RezeResult<Vec<[u32; 3]>> {
    if t.len() < part * 4 || want * 3 > t.len() {
        return Ok(simplify(p, t, want, f32::MAX, 0)?.0);
    }
    let options = meshoptimizer::SIMPLIFY_LOCK_BORDER
        | meshoptimizer::SIMPLIFY_SPARSE
        | meshoptimizer::SIMPLIFY_ERROR_ABSOLUTE;
    let middle: Vec<[f32; 3]> = t
        .par_iter()
        .map(|t| [0, 1, 2].map(|k| t.iter().map(|&i| p[i as usize][k]).sum()))
        .collect();
    let mut order: Vec<u32> = (0..t.len() as u32).collect();
    let parts: Vec<Vec<[u32; 3]>> = halves(&mut order, &middle, part)
        .into_par_iter()
        .map(|part| {
            part.sort_unstable();
            part.iter().map(|&i| t[i as usize]).collect()
        })
        .collect();
    drop((middle, order));
    // Every part goes to twice its share.
    let keep = 2.0 * want as f64 / t.len() as f64;
    let rough = parts
        .par_iter()
        .map(|t| simplify(p, t, (t.len() as f64 * keep) as usize, f32::MAX, options))
        .collect::<RezeResult<Vec<_>>>()?;
    // A part's error falls as fast as its triangle count grows, which gives the error the whole mesh
    // will end up with. A part that is already near it has fine detail and gets more triangles.
    let end = rough.iter().map(|(t, e)| *e as f64 * t.len() as f64).sum::<f64>() / want as f64;
    let limit = (end * 0.5) as f32;
    let joined = parts
        .par_iter()
        .zip(rough)
        .map(|(t, (done, error))| {
            if error <= limit {
                return Ok(done);
            }
            Ok(simplify(p, t, (t.len() as f64 * keep) as usize, limit, options)?.0)
        })
        .collect::<RezeResult<Vec<_>>>()?
        .concat();
    Ok(simplify(p, &joined, want.min(joined.len()), f32::MAX, 0)?.0)
}

fn simplify(p: &[[f32; 3]], t: &[[u32; 3]], want: usize, error: f32, options: u32) -> RezeResult<(Vec<[u32; 3]>, f32)> {
    let mut out = vec![[0u32; 3]; t.len()];
    let mut got = 0.0;
    let count = meshoptimizer::simplify(
        out.as_flattened_mut(),
        t.as_flattened(),
        t.len() * 3,
        p.as_flattened(),
        p.len(),
        std::mem::size_of::<[f32; 3]>(),
        want * 3,
        error,
        options,
        Some(&mut got),
    )
    .map_err(|e| RezeError::geom(format!("decimate failed: {e:?}")))?;
    out.truncate(count / 3);
    Ok((out, got))
}

/// Halves the triangles across their longest side until no part is larger than `part`.
fn halves<'a>(order: &'a mut [u32], middle: &[[f32; 3]], part: usize) -> Vec<&'a mut [u32]> {
    if order.len() <= part {
        return vec![order];
    }
    let (low, high) = order.iter().fold(([f32::MAX; 3], [f32::MIN; 3]), |(l, h), &i| {
        let m = middle[i as usize];
        ([0, 1, 2].map(|k| l[k].min(m[k])), [0, 1, 2].map(|k| h[k].max(m[k])))
    });
    let size = [0, 1, 2].map(|k| high[k] - low[k]);
    let k = (0..3).max_by(|&a, &b| size[a].total_cmp(&size[b])).unwrap_or(0);
    let half = order.len() / 2;
    order.select_nth_unstable_by(half, |&a, &b| {
        middle[a as usize][k].total_cmp(&middle[b as usize][k]).then(a.cmp(&b))
    });
    let (a, b) = order.split_at_mut(half);
    let (mut a, b) = rayon::join(|| halves(a, middle, part), || halves(b, middle, part));
    a.extend(b);
    a
}

/// Taking an edge away can pinch a sliver of a few triangles off the surface, which then hangs on
/// it by one edge with four triangles around it. Those slivers go. True if there were any.
fn drop_slivers(m: &mut MeshData) -> bool {
    const MOST: u32 = 16;
    let edges = Edges::of(m, &equal_points(m));
    if edges.runs().all(|(_, e)| e.len() <= 2) {
        return false;
    }
    // pieces of surface, joined where an edge has two triangles
    let mut piece: Vec<u32> = (0..m.indices.len() as u32).collect();
    fn top(piece: &mut [u32], mut t: u32) -> u32 {
        while piece[t as usize] != t {
            piece[t as usize] = piece[piece[t as usize] as usize];
            t = piece[t as usize];
        }
        t
    }
    for (_, e) in edges.runs().filter(|e| e.1.len() == 2) {
        let (a, b) = (top(&mut piece, e[0].1 >> 1), top(&mut piece, e[1].1 >> 1));
        piece[a.max(b) as usize] = a.min(b);
    }
    let of: Vec<u32> = (0..m.indices.len() as u32).map(|t| top(&mut piece, t)).collect();
    let mut size = vec![0u32; of.len()];
    for &p in &of {
        size[p as usize] += 1;
    }
    // only a piece that closes up without the others can go
    let mut sliver = vec![false; of.len()];
    let mut whole = vec![true; of.len()];
    for (_, e) in edges.runs().filter(|e| e.1.len() != 2) {
        for (_, t) in e {
            let p = of[*t as usize >> 1];
            let sides = e.iter().filter(|x| of[x.1 as usize >> 1] == p);
            let way = sides.map(|x| if x.1 & 1 == 1 { 1 } else { -1 }).sum::<i32>();
            sliver[p as usize] |= e.len() > 2;
            whole[p as usize] &= way == 0;
        }
    }
    // and never the largest, however small the model
    let main = (0..size.len() as u32).max_by_key(|&p| (size[p as usize], std::cmp::Reverse(p)));
    let goes = |p: u32| {
        sliver[p as usize] && whole[p as usize] && size[p as usize] <= MOST && Some(p) != main
    };
    let before = m.indices.len();
    let mut t = 0;
    m.indices.retain(|_| {
        t += 1;
        !goes(of[t - 1])
    });
    m.mat_slots.truncate(m.indices.len());
    m.indices.len() < before
}

type Edge = (u32, u32);
fn key(a: u32, b: u32) -> Edge {
    (a.min(b), a.max(b))
}

/// Adds the lines along roundings too tight for triangles of `size`, which would flatten them. Only
/// long edges and those that run on in a line count, so fine bumps are still evened out.
fn round_lines(topo: &Topo, sides: &FastMap<Edge, Vec<usize>>, size: f64, feature: &mut HashSet<Edge>) {
    let tight = |(&(a, b), f): &(&Edge, &Vec<usize>)| {
        let [f, g] = f[..] else { return false };
        let turn = topo.normal(f).angle_between(topo.normal(g));
        let long = topo.v[a as usize].distance(topo.v[b as usize]).max(1e-12);
        let wide = topo.area_normal(f).length().min(topo.area_normal(g).length()) / long;
        turn > 0.08 && wide > 0.02 * size && wide < turn * size
    };
    let found: Vec<Edge> = sides.iter().filter(tight).map(|(&e, _)| e).filter(|e| !feature.contains(e)).collect();
    let mut at: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(a, b) in &found {
        at.entry(a).or_default().push(b);
        at.entry(b).or_default().push(a);
    }
    let way = |a: u32, b: u32| (topo.v[b as usize] - topo.v[a as usize]).normalize_or_zero();
    let runs_on = |a: u32, b: u32| matches!(at[&a][..], [c, d] if way(a, c).dot(way(a, d)) < -0.8 && (c == b || d == b));
    let line = |a: u32, b: u32| topo.v[a as usize].distance(topo.v[b as usize]) >= size;
    feature.extend(found.iter().filter(|&&(a, b)| line(a, b) || runs_on(a, b) || runs_on(b, a)));
}

/// Triangles around a point, or points around it. Most have six and stay off the heap.
type Ring = SmallVec<[u32; 8]>;

/// Points changed since the edges were judged: 1 if triangles around them did, 2 if they moved or
/// went themselves.
struct Touched(Vec<u8>);

impl Touched {
    fn none(points: usize) -> Touched {
        Touched(vec![0; points])
    }
    fn mark(&mut self, v: u32, how: u8) {
        self.0[v as usize] |= how;
    }
    fn any(&self, v: [u32; 4], least: u8) -> bool {
        v.iter().any(|&v| v != NONE && self.0[v as usize] >= least)
    }
}

const NONE: u32 = u32::MAX;

/// Which end of a short edge goes, if one can. This holds while the ends and the points in `on` stay
/// untouched. If `far`, a point in `on` is too far away, which holds until one of them moves: folds
/// only part two neighbours by taking one of them away.
struct Fold {
    gone: u32,
    on: [u32; 2],
    far: bool,
}

/// The two triangles of an edge that is better turned, and the points across from it.
struct Turn {
    how: Option<[u32; 2]>,
    on: [u32; 2],
}

/// Editable triangle soup with vertex to triangle links.
struct Work {
    p: Vec<DVec3>,
    t: Vec<[u32; 3]>,
    slot: Vec<u16>,
    live: Vec<bool>,
    of: Vec<Ring>,
    /// The other ends of every point's sharp edges, open edges and material borders. Those edges
    /// stay where they are.
    lines: Vec<SmallVec<[u32; 4]>>,
    touched: Touched,
}

impl Work {
    fn new(topo: &Topo, size: f64) -> Work {
        let mut of = vec![Ring::new(); topo.v.len()];
        for (i, t) in topo.t.iter().enumerate() {
            for &v in t {
                of[v as usize].push(i as u32);
            }
        }
        let mut sides: FastMap<Edge, Vec<usize>> = FastMap::default();
        for (i, t) in topo.t.iter().enumerate() {
            for k in 0..3 {
                sides.entry(key(t[k], t[(k + 1) % 3])).or_default().push(i);
            }
        }
        let sharp = CREASE_DEG.to_radians().cos();
        let mut feature: HashSet<Edge> = sides
            .iter()
            .filter(|(_, f)| {
                f.len() != 2
                    || topo.slot[f[0]] != topo.slot[f[1]]
                    || topo.normal(f[0]).dot(topo.normal(f[1])) < sharp
            })
            .map(|(&e, _)| e)
            .collect();
        round_lines(topo, &sides, size, &mut feature);
        let mut w = Work {
            p: topo.v.clone(),
            t: topo.t.clone(),
            slot: topo.slot.clone(),
            live: vec![true; topo.t.len()],
            of,
            lines: vec![SmallVec::new(); topo.v.len()],
            touched: Touched::none(0),
        };
        for (a, b) in feature {
            w.add_line(a, b);
        }
        w
    }

    fn is_line(&self, a: u32, b: u32) -> bool {
        self.lines[a as usize].contains(&b)
    }

    fn add_line(&mut self, a: u32, b: u32) {
        if !self.is_line(a, b) {
            self.lines[a as usize].push(b);
            self.lines[b as usize].push(a);
        }
    }

    /// True if there was one.
    fn drop_line(&mut self, a: u32, b: u32) -> bool {
        let was = self.is_line(a, b);
        if was {
            self.lines[a as usize].retain(|v| *v != b);
            self.lines[b as usize].retain(|v| *v != a);
        }
        was
    }

    fn faces(&self, a: u32, b: u32) -> Ring {
        self.of[a as usize]
            .iter()
            .copied()
            .filter(|&f| self.t[f as usize].contains(&b))
            .collect()
    }

    fn near(&self, v: u32) -> SmallVec<[u32; 24]> {
        let mut n: SmallVec<[u32; 24]> = self.of[v as usize]
            .iter()
            .flat_map(|&f| self.t[f as usize])
            .filter(|&w| w != v)
            .collect();
        n.sort_unstable();
        n.dedup();
        n
    }

    /// Every edge for which `keep` has an answer, in order.
    fn edges<T: Send>(&self, keep: impl Fn(Edge) -> Option<T> + Sync) -> Vec<T> {
        (0..self.of.len() as u32)
            .into_par_iter()
            .with_min_len(512)
            .flat_map_iter(|a| {
                let keep = &keep;
                self.near(a).into_iter().filter(move |&b| b > a).filter_map(move |b| keep((a, b)))
            })
            .collect()
    }

    fn length(&self, (a, b): Edge) -> f64 {
        self.p[a as usize].distance(self.p[b as usize])
    }

    fn normal_of(&self, t: [u32; 3]) -> DVec3 {
        let [a, b, c] = t.map(|i| self.p[i as usize]);
        (b - a).cross(c - a).normalize_or_zero()
    }

    fn split(&mut self, long: f64) -> RezeResult<()> {
        let mut todo = self.edges(|e| Some((self.length(e), e)).filter(|e| e.0 > long));
        while !todo.is_empty() {
            todo.par_sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
            todo.dedup();
            budget(self.t.len() + todo.len() * 2, "remesh")?;
            // only an edge made in this round can still be too long after it
            let mut made = Vec::new();
            for (_, (a, b)) in todo {
                let faces = self.faces(a, b);
                if faces.is_empty() {
                    continue;
                }
                let m = self.p.len() as u32;
                self.p.push((self.p[a as usize] + self.p[b as usize]) * 0.5);
                self.of.push(Ring::new());
                self.lines.push(SmallVec::new());
                let mut check = |w: &Work, v: u32| {
                    let far = w.length((v, m));
                    if far > long {
                        made.push((far, (v, m)));
                    }
                };
                check(self, a);
                check(self, b);
                for f in faces {
                    let f = f as usize;
                    let t = self.t[f];
                    let k = (0..3)
                        .find(|&k| key(t[k], t[(k + 1) % 3]) == (a, b))
                        .unwrap_or(0);
                    let (u, v, w) = (t[k], t[(k + 1) % 3], t[(k + 2) % 3]);
                    let new = self.t.len() as u32;
                    self.t[f] = [u, m, w];
                    self.t.push([m, v, w]);
                    self.slot.push(self.slot[f]);
                    self.live.push(true);
                    self.of[v as usize].retain(|x| *x != f as u32);
                    self.of[v as usize].push(new);
                    self.of[w as usize].push(new);
                    self.of[m as usize].extend([f as u32, new]);
                    check(self, w);
                }
                if self.drop_line(a, b) {
                    self.add_line(a, m);
                    self.add_line(m, b);
                }
            }
            todo = made;
        }
        Ok(())
    }

    /// Where the two points of an edge meet when `gone` folds into `keep`.
    fn meet(&self, keep: u32, gone: u32) -> DVec3 {
        if self.lines[keep as usize].is_empty() && self.lines[gone as usize].is_empty() {
            (self.p[keep as usize] + self.p[gone as usize]) * 0.5
        } else {
            self.p[keep as usize]
        }
    }

    /// Whether `gone` can fold into `keep` with the surface still sound.
    fn may_fold(&self, keep: u32, gone: u32, long: f64) -> Fold {
        let no = Fold { gone: NONE, on: [NONE; 2], far: false };
        let held = self.lines[gone as usize].len();
        if !(held == 0 || (held == 2 && self.is_line(keep, gone))) {
            return no;
        }
        type Tris = SmallVec<[[u32; 3]; 10]>;
        let around = |v: u32| self.of[v as usize].iter().map(|&f| self.t[f as usize]);
        let (shared, ours): (Tris, Tris) = around(keep).partition(|t| t.contains(&gone));
        if shared.len() != 2 {
            return no;
        }
        let theirs: Tris = around(gone).filter(|t| !t.contains(&keep)).collect();
        let to = self.meet(keep, gone);
        let far = |&v: &u32| v != keep && v != gone && to.distance(self.p[v as usize]) > long;
        if let Some(&v) = [&shared, &ours, &theirs].into_iter().flatten().flatten().find(|v| far(v)) {
            return Fold { gone: NONE, on: [v; 2], far: true };
        }
        let across = |t: [u32; 3]| t.into_iter().find(|&v| v != keep && v != gone).unwrap_or(NONE);
        let on = [across(shared[0]), across(shared[1])];
        // no other point may have edges to both
        let twice = |v: u32| v != keep && !on.contains(&v) && ours.iter().any(|t| t.contains(&v));
        if on[0] == on[1] || theirs.iter().any(|t| t.iter().any(|&v| twice(v))) {
            return no;
        }
        if on.iter().any(|&v| self.of[v as usize].len() <= 3) {
            return Fold { on, ..no };
        }
        let turned = |&t: &[u32; 3]| {
            let [a, b, c] = t.map(|i| {
                if i == keep || i == gone {
                    to
                } else {
                    self.p[i as usize]
                }
            });
            self.normal_of(t).dot((b - a).cross(c - a).normalize_or_zero()) < 0.4
        };
        Fold { gone: if ours.iter().chain(&theirs).any(turned) { NONE } else { gone }, on, far: false }
    }

    /// How to fold an edge, if it can be: into its first point, else into its second.
    fn judge_fold(&self, (a, b): Edge, long: f64) -> Fold {
        let one = self.may_fold(a, b, long);
        // without lines both ways are one and the same
        if one.gone != NONE || (self.lines[a as usize].is_empty() && self.lines[b as usize].is_empty()) {
            return one;
        }
        let two = self.may_fold(b, a, long);
        let on = if one.far || one.on[0] == NONE { two.on } else { one.on };
        Fold { gone: two.gone, on, far: false }
    }

    /// Folds `gone` into `keep`.
    fn fold(&mut self, keep: u32, gone: u32) {
        let to = self.meet(keep, gone);
        for v in [keep, gone] {
            for &f in &self.of[v as usize] {
                for v in self.t[f as usize] {
                    self.touched.mark(v, 1);
                }
            }
            self.touched.mark(v, 2);
        }
        for v in std::mem::take(&mut self.lines[gone as usize]) {
            self.lines[v as usize].retain(|x| *x != gone);
            if v != keep {
                self.add_line(keep, v);
            }
        }
        for f in self.faces(keep, gone) {
            self.live[f as usize] = false;
            for v in self.t[f as usize] {
                self.of[v as usize].retain(|x| *x != f);
            }
        }
        for f in std::mem::take(&mut self.of[gone as usize]) {
            for v in &mut self.t[f as usize] {
                if *v == gone {
                    *v = keep;
                }
            }
            self.of[keep as usize].push(f);
        }
        self.p[keep as usize] = to;
    }

    /// Folds short edges, shortest first. A stretch of them at a time is judged side by side, then
    /// gone through in turn and judged again where something done before came close, so the result
    /// is that of one by one.
    fn collapse(&mut self, short: f64, long: f64) {
        /// More would leave less to judge again, but every stretch waits for its slowest thread.
        const STRETCHES: usize = 8;
        let mut todo = self.edges(|e| Some((self.length(e), e)).filter(|e| e.0 < short));
        todo.par_sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        for part in todo.chunks((todo.len() / STRETCHES).max(4096)) {
            self.touched = Touched::none(self.p.len());
            let judge = |&(_, e): &(f64, Edge)| self.judge_fold(e, long);
            let folds: Vec<Fold> = part.par_iter().with_min_len(256).map(judge).collect();
            for (&(_, (a, b)), mut how) in part.iter().zip(folds) {
                if self.touched.any([a, b, how.on[0], how.on[1]], if how.far { 2 } else { 1 }) {
                    how = self.judge_fold((a, b), long);
                }
                if how.gone != NONE && self.length((a, b)) < short {
                    self.fold(if how.gone == a { b } else { a }, how.gone);
                }
            }
        }
    }

    fn judge_flip(&self, (a, b): Edge) -> Turn {
        let no = Turn { how: None, on: [NONE; 2] };
        if self.is_line(a, b) {
            return no;
        }
        let f = self.faces(a, b);
        if f.len() != 2 {
            return no;
        }
        let (mut f0, mut f1) = (f[0], f[1]);
        let runs_ab = |t: [u32; 3]| (0..3).any(|k| t[k] == a && t[(k + 1) % 3] == b);
        if !runs_ab(self.t[f0 as usize]) {
            std::mem::swap(&mut f0, &mut f1);
        }
        let third = |f: u32| self.t[f as usize].into_iter().find(|&v| v != a && v != b);
        let (Some(c), Some(d)) = (third(f0), third(f1)) else {
            return no;
        };
        let no = Turn { how: None, on: [c, d] };
        let val = |v: u32| self.of[v as usize].len() as i64;
        let (va, vb, vc, vd) = (val(a), val(b), val(c), val(d));
        let off = |x: [i64; 4]| x.iter().map(|v| (v - 6).abs()).sum::<i64>();
        if va <= 3 || vb <= 3 || off([va - 1, vb - 1, vc + 1, vd + 1]) >= off([va, vb, vc, vd]) {
            return no;
        }
        if c == d || !self.faces(c, d).is_empty() {
            return no;
        }
        let old = [f0, f1].map(|f| self.normal_of(self.t[f as usize]));
        let ok = [[a, d, c], [d, b, c]]
            .iter()
            .all(|&t| old.iter().all(|o| self.normal_of(t).dot(*o) > 0.8));
        Turn { how: ok.then_some([f0, f1]), on: [c, d] }
    }

    /// Turns edges so that vertices get close to six neighbours. Judged like `collapse`.
    fn flip(&mut self) {
        self.touched = Touched::none(self.p.len());
        for ((a, b), mut turn) in self.edges(|e| Some((e, self.judge_flip(e)))) {
            if self.touched.any([a, b, turn.on[0], turn.on[1]], 1) {
                turn = self.judge_flip((a, b));
            }
            let Some([f0, f1]) = turn.how else { continue };
            let [c, d] = turn.on;
            self.t[f0 as usize] = [a, d, c];
            self.t[f1 as usize] = [d, b, c];
            self.of[a as usize].retain(|x| *x != f1);
            self.of[b as usize].retain(|x| *x != f0);
            self.of[c as usize].push(f1);
            self.of[d as usize].push(f0);
            for v in [a, b, c, d] {
                self.touched.mark(v, 1);
            }
        }
    }

    /// Slides free points toward the middle of their neighbours, then back onto the old surface.
    fn relax(&mut self, surface: &Bvh, lines: &Bvh) {
        let moved: Vec<DVec3> = (0..self.p.len() as u32)
            .into_par_iter()
            .map(|v| {
                let at = self.p[v as usize];
                if self.of[v as usize].is_empty() {
                    return at;
                }
                let near = self.near(v);
                let sharp: Ring = near
                    .iter()
                    .copied()
                    .filter(|&w| self.is_line(v, w))
                    .collect();
                match sharp.len() {
                    0 => {
                        let mid: DVec3 = near.iter().map(|&w| self.p[w as usize]).sum::<DVec3>()
                            / near.len() as f64;
                        let n: DVec3 = self.of[v as usize]
                            .iter()
                            .map(|&f| self.normal_of(self.t[f as usize]))
                            .sum::<DVec3>()
                            .normalize_or_zero();
                        let step = mid - at;
                        surface.closest(at + step - n * step.dot(n)).0
                    }
                    2 => {
                        let [a, b] = [self.p[sharp[0] as usize], self.p[sharp[1] as usize]];
                        let d = (b - a).normalize_or_zero();
                        lines.closest(at + d * ((a + b) * 0.5 - at).dot(d)).0
                    }
                    _ => at,
                }
            })
            .collect();
        self.p = moved;
    }
}

pub(super) fn remesh(base: &MeshData, size: f64) -> RezeResult<MeshData> {
    let topo = Topo::of(base);
    let area: f64 = (0..topo.t.len()).map(|t| topo.area_normal(t).length() / 2.0).sum();
    budget((area / (0.433 * size * size)) as usize, "remesh")?;
    let mut w = Work::new(&topo, size);
    let surface = Bvh::new(topo.t.iter().map(|t| t.map(|v| topo.v[v as usize])));
    let sharp = w.edges(|(a, b)| w.is_line(a, b).then_some((a, b)));
    let lines = Bvh::new(
        sharp
            .iter()
            .map(|&(a, b)| [topo.v[a as usize], topo.v[b as usize], topo.v[b as usize]]),
    );
    let (long, short) = (size * 4.0 / 3.0, size * 4.0 / 5.0);
    for _ in 0..5 {
        w.split(long)?;
        w.collapse(short, long);
        w.flip();
        w.relax(&surface, &lines);
    }
    // points in the order the triangles use them
    let mut number = vec![NONE; w.p.len()];
    let mut out = MeshData::default();
    for (i, t) in w.t.iter().enumerate().filter(|(i, _)| w.live[*i]) {
        out.indices.push(t.map(|v| {
            let n = &mut number[v as usize];
            if *n == NONE {
                *n = out.positions.len() as u32;
                out.positions.push(w.p[v as usize].as_vec3().to_array());
            }
            *n
        }));
        out.mat_slots.push(w.slot[i]);
    }
    out.normals = vec![[0.0, 1.0, 0.0]; out.positions.len()];
    out.uvs = vec![[0.0; 2]; out.positions.len()];
    let mut out = apply_crease_normals(&out, CREASE_DEG)?;
    apply_project_uv(&mut out, UvMode::Box, 1.0)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ball with fine bumps on one side only.
    fn bumpy(n: usize) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
        let at = |i: usize, j: usize| (i * n + j % n) as u32;
        let mut p = Vec::new();
        for i in 0..=n {
            for j in 0..n {
                let (a, b) = (
                    std::f64::consts::PI * i as f64 / n as f64,
                    std::f64::consts::TAU * j as f64 / n as f64,
                );
                let d = DVec3::new(a.sin() * b.cos(), a.cos(), a.sin() * b.sin());
                let bump = d.x.max(0.0) * 0.03 * ((d.y * 40.0).sin() * (d.z * 40.0).sin());
                p.push((d * (1.0 + bump)).to_array().map(|x| x as f32));
            }
        }
        // one point at each pole
        let pole = |i: usize, j: usize| if i == 0 || i == n { at(i, 0) } else { at(i, j) };
        let mut t = Vec::new();
        for i in 0..n {
            for j in 0..n {
                let q = [pole(i, j), pole(i, j + 1), pole(i + 1, j + 1), pole(i + 1, j)];
                t.extend([[q[0], q[1], q[2]], [q[0], q[2], q[3]]]);
            }
        }
        t.retain(|t| t[0] != t[1] && t[1] != t[2] && t[2] != t[0]);
        (p, t)
    }

    /// Middle and largest distance from the points of the fine mesh to the reduced one.
    fn off(p: &[[f32; 3]], t: &[[u32; 3]]) -> (f64, f64) {
        let v = |i: u32| DVec3::from_array(p[i as usize].map(f64::from));
        let b = Bvh::new(t.iter().map(|t| t.map(v)));
        let d: Vec<f64> = p
            .par_iter()
            .map(|q| {
                let q = DVec3::from_array(q.map(f64::from));
                b.closest(q).0.distance(q)
            })
            .collect();
        (d.iter().sum::<f64>() / d.len() as f64, d.iter().copied().fold(0.0, f64::max))
    }

    #[test]
    fn the_smallest_loose_pieces_go_when_none_can_get_lighter() {
        // one large tetrahedron and forty small ones: 164 triangles, and none can lose an edge and stay solid
        let mut m = MeshData::default();
        for i in 0..41 {
            let (s, x) = if i == 0 { (1.0, 0.0) } else { (0.01 + i as f32 * 1e-4, 2.0 + i as f32 * 0.1) };
            let n = m.positions.len() as u32;
            for q in [[0., 0., 0.], [s, 0., 0.], [0., s, 0.], [0., 0., s]] {
                m.positions.push([q[0] + x, q[1], q[2]]);
                m.normals.push([0., 1., 0.]);
                m.uvs.push([0., 0.]);
            }
            for t in [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]] {
                m.indices.push(t.map(|k: u32| k + n));
                m.mat_slots.push(0);
            }
        }
        let mut w = Vec::new();
        let less = decimate(&m, None, Some(80), &mut w).unwrap();
        assert!((40..=88).contains(&less.indices.len()), "{} {w:?}", less.indices.len());
        assert!(less.positions.iter().any(|p| p[0] == 1.0), "the large one stays");
        assert!(is_watertight(&less));
        let gone = 41 - less.indices.len() / 4;
        assert!(w.len() == 1 && w[0].contains(&format!("left out {gone} of 41 loose pieces")), "{w:?}");
        let mut w = Vec::new();
        assert_eq!(decimate(&m, None, Some(164), &mut w).unwrap().indices.len(), 164);
        assert!(w.is_empty(), "{w:?}");
    }

    #[test]
    fn a_pinched_off_sliver_goes_and_the_rest_stays() {
        let p = |x: f32, y: f32, z: f32| [x, y, z];
        let mut m = MeshData {
            positions: vec![p(0., 0., 0.), p(1., 0., 0.), p(0., 1., 0.), p(0., 0., 1.), p(0.5, -0.1, -0.1)],
            indices: vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3], [0, 1, 4], [1, 0, 4]],
            mat_slots: vec![0; 6],
            ..Default::default()
        };
        assert!(drop_slivers(&mut m));
        assert_eq!(m.indices, [[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]]);
        assert!(!drop_slivers(&mut m));
    }

    #[test]
    fn a_mesh_reduced_in_parts_is_as_close_as_one_reduced_whole() {
        let (p, t) = bumpy(160);
        let want = t.len() / 10;
        let whole = simplify(&p, &t, want, f32::MAX, 0).unwrap().0;
        let parts = fewer(&p, &t, want, 4096).unwrap();
        assert!(parts.len() <= want, "{} of {want}", parts.len());
        assert!(parts.len() * 100 >= whole.len() * 97, "{} against {}", parts.len(), whole.len());
        let (a, b) = (off(&p, &whole), off(&p, &parts));
        println!("whole {a:?}, in parts {b:?}");
        assert!(b.0 < a.0 * 1.1 && b.1 < a.1 * 1.35, "whole {a:?}, in parts {b:?}");
        let m = MeshData { positions: p.clone(), indices: parts.clone(), ..Default::default() };
        assert!(is_watertight(&m));
        assert_eq!(parts, fewer(&p, &t, want, 4096).unwrap(), "same input, same triangles");
    }

    /// Edges are judged side by side, which must not show in the result.
    #[test]
    fn remesh_is_the_same_on_any_number_of_threads() {
        let (positions, indices) = bumpy(40);
        let count = positions.len();
        let ball = MeshData {
            mat_slots: vec![0; indices.len()],
            normals: vec![[0.0, 1.0, 0.0]; count],
            uvs: vec![[0.0; 2]; count],
            positions,
            indices,
            ..Default::default()
        };
        let on = |threads| {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            let m = pool.install(|| remesh(&ball, 0.03)).unwrap();
            let bits = |v: Vec<[f32; 3]>| v.into_iter().map(|p| p.map(f32::to_bits)).collect::<Vec<_>>();
            (m.indices, bits(m.positions), bits(m.normals))
        };
        let one = on(1);
        assert!(one.0.len() > 10_000, "{}", one.0.len());
        assert!(one == on(8) && one == on(3));
    }
}
