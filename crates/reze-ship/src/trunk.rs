//! Collision for plants: the trunk and the biggest limbs, not the leaves.
//! Leaves are what the model says they are: cut-out paint, or open and paper-thin sheets. The rest is
//! followed upwards from the ground, always into the heavier branch, and the thickest runs get a shape each.
use crate::collide::{self, Fit, Shape};
use crate::glb::{list, Doc};
use crate::lod::Soup;
use crate::profile::Kind;
use crate::scene::Scene;
use glam::{Mat4, Vec3};
use parry3d::math::Vector;
use parry3d::query::PointQuery;
use parry3d::shape::ConvexPolyhedron;
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap};

pub struct Wood {
    /// (part node, its shapes), trunk first
    pub shapes: Vec<(usize, Fit)>,
    /// what has a shape and what has none, in plain words
    pub text: String,
    /// there is nothing here to collide with
    pub none: bool,
}

/// Limbs thinner than this (radius, metres) are pushed aside, not walked into.
const THIN: f32 = 0.02;

fn vec(p: Vector) -> Vec3 {
    Vec3::new(p.x, p.y, p.z)
}

/// One number per place: corners split by a seam are one.
fn weld(points: &[Vec3]) -> Vec<usize> {
    let mut at = HashMap::with_capacity(points.len());
    points.iter().enumerate().map(|(i, p)| *at.entry((*p + 0.0).to_array().map(f32::to_bits)).or_insert(i)).collect()
}

/// Is this connected bit of skin a leaf: a sheet with an open rim all round, or one with no room inside?
fn sheet(points: &[Vec3], id: &[usize], tris: &[[u32; 3]]) -> bool {
    let mut rims: HashMap<(usize, usize), u32> = HashMap::new();
    let (mut area, mut room) = (0.0f32, 0.0f32);
    let mid = tris.iter().flatten().map(|&i| points[i as usize]).sum::<Vec3>() / (tris.len() * 3).max(1) as f32;
    for t in tris {
        let [a, b, c] = t.map(|i| points[i as usize] - mid);
        area += (b - a).cross(c - a).length() / 2.0;
        room += a.dot(b.cross(c)) / 6.0;
        let w = t.map(|i| id[i as usize]);
        for (a, b) in [(w[0], w[1]), (w[1], w[2]), (w[2], w[0])] {
            *rims.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    let rim: f32 = rims.iter().filter(|(_, n)| **n == 1).map(|((a, b), _)| points[*a].distance(points[*b])).sum();
    // a square sheet has 16, a round one 12.6; a tube open at both ends less, the longer it is
    rim * rim > 6.0 * area || 4.0 * room.abs() < 0.02 * area.powf(1.5)
}

/// A slice of wood between two distances from the ground.
struct Slice {
    points: Vec<usize>,
    mid: Vec3,
    radius: f32,
    up: Vec<usize>,
    /// the wood in it and in all that grows from it
    weight: f32,
}

/// A run of slices from thick to thin, without a fork.
struct Limb {
    path: Vec<usize>,
    volume: f32,
    radius: f32,
}

fn off_line(p: Vec3, a: Vec3, b: Vec3) -> f32 {
    let d = b - a;
    p.distance(a + d * ((p - a).dot(d) / d.length_squared().max(1e-12)).clamp(0.0, 1.0))
}

/// Cut the wood into slices by the way along its skin from its lowest place; returns the slices and the lowest ones.
fn slices(points: &[Vec3], id: &[usize], tris: &[[u32; 3]]) -> (Vec<Slice>, Vec<usize>) {
    let n = points.len();
    let mut next: Vec<Vec<usize>> = vec![Vec::new(); n];
    for t in tris {
        let w = t.map(|i| id[i as usize]);
        for (a, b) in [(w[0], w[1]), (w[1], w[2]), (w[2], w[0])] {
            next[a].push(b);
            next[b].push(a);
        }
    }
    for list in &mut next {
        list.sort_unstable();
        list.dedup();
    }
    let label = groups(&next);
    let mut span: BTreeMap<usize, (Vec3, Vec3)> = BTreeMap::new();
    for i in (0..n).filter(|&i| !next[i].is_empty()) {
        let s = span.entry(label[i]).or_insert((points[i], points[i]));
        *s = (s.0.min(points[i]), s.1.max(points[i]));
    }
    // the way from the foot of each island, along the skin
    let mut far = vec![f32::MAX; n];
    let mut todo = std::collections::BinaryHeap::new();
    let key = |d: f32| std::cmp::Reverse(d.to_bits());
    for i in (0..n).filter(|&i| !next[i].is_empty()) {
        let (lo, hi) = span[&label[i]];
        if points[i].y <= lo.y + 0.01 * (hi - lo).max_element() {
            far[i] = 0.0;
            todo.push((key(0.0), i));
        }
    }
    while let Some((d, i)) = todo.pop() {
        if d.0 != far[i].to_bits() {
            continue;
        }
        for &k in &next[i] {
            let to = far[i] + points[i].distance(points[k]);
            if to < far[k] {
                far[k] = to;
                todo.push((key(to), k));
            }
        }
    }
    let ring = |i: usize| {
        let (lo, hi) = span[&label[i]];
        (far[i] / ((hi - lo).max_element() / 40.0).max(1e-9)) as usize
    };
    // corners of the same ring that touch are one slice
    let same: Vec<Vec<usize>> = (0..n).map(|i| next[i].iter().copied().filter(|&k| ring(k) == ring(i)).collect()).collect();
    let part = groups(&same);
    let mut order: Vec<usize> = (0..n).filter(|&i| !next[i].is_empty()).collect();
    order.sort_by_key(|&i| (ring(i), part[i], i));
    let mut of = vec![usize::MAX; n];
    let mut raw: Vec<Vec<usize>> = Vec::new();
    for &i in &order {
        if raw.last().is_none_or(|s| part[s[0]] != part[i]) {
            raw.push(Vec::new());
        }
        of[i] = raw.len() - 1;
        raw[of[i]].push(i);
    }
    // a skin of few triangles breaks a ring into pieces that touch only higher up: branches never grow
    // together again, so what meets above is one slice
    let mut to: Vec<usize> = (0..raw.len()).collect();
    fn root(to: &[usize], mut s: usize) -> usize {
        while to[s] != s {
            s = to[s];
        }
        s
    }
    let level: Vec<usize> = raw.iter().map(|s| ring(s[0])).collect();
    let mut end = raw.len();
    while end > 0 {
        let start = level.partition_point(|&l| l < level[end - 1]);
        // (a slice of this ring, a ring below it) -> a slice there
        let mut met: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        for s in start..end {
            for &k in raw[s].iter().flat_map(|&i| &next[i]).filter(|&&k| of[k] < start) {
                let low = root(&to, of[k]);
                let first = root(&to, *met.entry((root(&to, s), level[of[k]])).or_insert(low));
                to[low.max(first)] = low.min(first);
            }
        }
        end = start;
    }
    // a bit that nothing grows from and that lies within the slice below it is a part of that one
    let reach = |s: &[usize], mid: Vec3| s.iter().map(|&i| points[i].distance(mid)).fold(0.0, f32::max);
    let mut whole: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (s, own) in raw.iter().enumerate() {
        whole.entry(root(&to, s)).or_default().extend(own);
    }
    for (&s, own) in whole.iter().rev() {
        let touched = || own.iter().flat_map(|&i| &next[i]).map(|&k| root(&to, of[k])).filter(|&t| t != s);
        let Some(low) = touched().filter(|&t| level[t] < level[s]).max() else { continue };
        let mid = whole[&low].iter().map(|&i| points[i]).sum::<Vec3>() / whole[&low].len() as f32;
        if touched().all(|t| level[t] < level[s]) && reach(own, mid) <= 1.3 * reach(&whole[&low], mid) {
            to[s] = low;
        }
    }
    let mut number: BTreeMap<usize, usize> = BTreeMap::new();
    let mut out: Vec<Slice> = Vec::new();
    let mut rings = Vec::new();
    for &i in &order {
        let r = root(&to, of[i]);
        let s = *number.entry(r).or_insert_with(|| {
            out.push(Slice { points: Vec::new(), mid: Vec3::ZERO, radius: 0.0, up: Vec::new(), weight: 0.0 });
            rings.push(level[r]);
            out.len() - 1
        });
        out[s].points.push(i);
    }
    for (s, slice) in out.iter().enumerate() {
        slice.points.iter().for_each(|&i| of[i] = s);
    }
    for s in &mut out {
        s.mid = s.points.iter().map(|&i| points[i]).sum::<Vec3>() / s.points.len() as f32;
    }
    // each slice hangs on the lower one it touches most
    let mut below = vec![usize::MAX; out.len()];
    for (s, slice) in out.iter().enumerate() {
        let mut touch: BTreeMap<usize, usize> = BTreeMap::new();
        for &k in slice.points.iter().flat_map(|&i| &next[i]) {
            if of[k] < s && rings[of[k]] < rings[s] {
                *touch.entry(of[k]).or_default() += 1;
            }
        }
        below[s] = touch.into_iter().max_by_key(|&(k, n)| (n, std::cmp::Reverse(k))).map_or(usize::MAX, |x| x.0);
    }
    for s in 0..out.len() {
        if below[s] != usize::MAX {
            out[below[s]].up.push(s);
        }
    }
    for s in 0..out.len() {
        let from = if below[s] != usize::MAX { out[below[s]].mid } else { out[s].mid };
        let to = out[s].up.first().map_or(out[s].mid, |&u| out[u].mid);
        let along = (to - from).normalize_or(Vec3::Y);
        let mut r: Vec<f32> = out[s].points.iter().map(|&i| (points[i] - out[s].mid).reject_from_normalized(along).length()).collect();
        r.sort_by(f32::total_cmp);
        out[s].radius = r[r.len() / 2];
    }
    for s in (0..out.len()).rev() {
        let long = if below[s] != usize::MAX { out[s].mid.distance(out[below[s]].mid) } else { 0.0 };
        out[s].weight = std::f32::consts::PI * out[s].radius.powi(2) * long + out[s].up.iter().map(|&u| out[u].weight).sum::<f32>();
    }
    let feet = (0..out.len()).filter(|&s| below[s] == usize::MAX).collect();
    (out, feet)
}

/// Which connected group each place is in (its lowest number).
fn groups(next: &[Vec<usize>]) -> Vec<usize> {
    let mut label = vec![usize::MAX; next.len()];
    for i in 0..next.len() {
        if label[i] != usize::MAX {
            continue;
        }
        let mut todo = vec![i];
        label[i] = i;
        while let Some(k) = todo.pop() {
            for &o in &next[k] {
                if label[o] == usize::MAX {
                    label[o] = i;
                    todo.push(o);
                }
            }
        }
    }
    label
}

/// Follow the wood from each foot, always into the heavier branch; what forks off is a limb of its own.
fn limbs(s: &[Slice], feet: &[usize], thin: f32) -> Vec<Limb> {
    let mut out = Vec::new();
    let mut todo: Vec<usize> = feet.to_vec();
    while let Some(first) = todo.pop() {
        let mut path = vec![first];
        while let Some(&up) = s[path[path.len() - 1]].up.iter().max_by(|&&a, &&b| s[a].weight.total_cmp(&s[b].weight).then(b.cmp(&a))) {
            let at = path[path.len() - 1];
            todo.extend(s[at].up.iter().copied().filter(|&u| u != up));
            path.push(up);
        }
        // the first slices are wide where roots flare or a branch opens its parent
        let base = s[path[(path.len() / 8).max(1).min(path.len() - 1)]].radius;
        let end = path.iter().rposition(|&k| s[k].radius >= (0.35 * base).max(thin));
        let Some(end) = end.filter(|_| base >= thin) else { continue };
        path.truncate(end + 1);
        let volume = path.windows(2).map(|w| std::f32::consts::PI * s[w[1]].radius.powi(2) * s[w[0]].mid.distance(s[w[1]].mid)).sum();
        if path.len() > 1 {
            out.push(Limb { path, volume, radius: base });
        }
    }
    out
}

/// The place where a run bends farthest from the straight line between its ends, and how far that is.
fn bend(s: &[Slice], path: &[usize]) -> (usize, f32) {
    let (a, b) = (s[path[0]].mid, s[path[path.len() - 1]].mid);
    (1..path.len().saturating_sub(1)).map(|i| (i, off_line(s[path[i]].mid, a, b))).max_by(|x, y| x.1.total_cmp(&y.1)).unwrap_or((0, 0.0))
}

/// The runs that get a shape, at most `most`: the trunk, straightened by a cut where it bends by more
/// than its own thickness, then the biggest limbs, then finer cuts with what is left.
fn choose(s: &[Slice], mut all: Vec<Limb>, most: usize) -> (Vec<(Vec<usize>, f32)>, usize) {
    // the trunk stands on the ground
    let ground = all.iter().map(|l| s[l.path[0]].mid.y).fold(f32::MAX, f32::min);
    let tall = s.iter().map(|x| x.mid.y).fold(f32::MIN, f32::max) - ground;
    let stands = |l: &Limb| s[l.path[0]].mid.y <= ground + 0.05 * tall;
    all.sort_by(|a, b| stands(b).cmp(&stands(a)).then(b.volume.total_cmp(&a.volume)));
    if all.len() > 1 {
        all[1..].sort_by(|a, b| b.volume.total_cmp(&a.volume));
    }
    let mut runs: Vec<(Vec<usize>, f32)> = Vec::new();
    let cut = |runs: &mut Vec<(Vec<usize>, f32)>, share: f32| {
        let worst = (0..runs.len()).map(|i| (i, bend(s, &runs[i].0))).filter(|(i, b)| b.1 > share * runs[*i].1).max_by(|a, b| a.1 .1.total_cmp(&b.1 .1));
        let Some((i, (at, _))) = worst else { return false };
        let rest = runs[i].0.split_off(at);
        runs[i].0.push(rest[0]);
        let r = runs[i].1;
        runs.insert(i + 1, (rest, r));
        true
    };
    let mut limbs = all.into_iter();
    let mut taken = 0;
    while runs.len() < most {
        // a crooked trunk leaves half of the budget to the limbs
        if (runs.len() < most.div_ceil(2) || limbs.len() == 0) && cut(&mut runs, 1.0) {
            continue;
        }
        let Some(l) = limbs.next() else { break };
        runs.push((l.path, l.radius));
        taken += 1;
    }
    while runs.len() < most && cut(&mut runs, 0.35) {}
    (runs, taken)
}

/// Shapes for one part. Everything in the part's own space.
fn part(wood: &Soup, most: usize, thin: f32, tolerance: f32) -> Option<(Fit, usize)> {
    let points: Vec<Vec3> = wood.points.iter().map(|&p| vec(p)).collect();
    let id = weld(&points);
    let (s, feet) = slices(&points, &id, &wood.tris);
    let (runs, taken) = choose(&s, limbs(&s, &feet, thin), most);
    let mut of = vec![usize::MAX; points.len()];
    for (k, slice) in s.iter().enumerate() {
        slice.points.iter().for_each(|&i| of[i] = k);
    }
    let made: Vec<Option<(Shape, f32)>> = runs
        .par_iter()
        .map(|(path, radius)| {
            let own = |t: &[u32; 3]| t.iter().all(|&i| path.contains(&of[id[i as usize]]));
            let limb = Soup { points: wood.points.clone(), tris: wood.tris.iter().copied().filter(own).collect() };
            let limb = compact(&limb)?;
            // only the wood round about matters, and it measures finer
            let (lo, hi) = limb.points.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), &p| (lo.min(vec(p)), hi.max(vec(p))));
            let room = Vec3::splat(tolerance * 1.5);
            let near = |t: &[u32; 3]| {
                let c = t.map(|i| points[i as usize]);
                c[0].min(c[1]).min(c[2]).cmple(hi + room).all() && c[0].max(c[1]).max(c[2]).cmpge(lo - room).all()
            };
            let round = compact(&Soup { points: wood.points.clone(), tris: wood.tris.iter().copied().filter(near).collect() })?;
            let mut fit = collide::fit(&limb, &round, 1, (radius * 0.25).min(tolerance))?;
            Some((fit.shapes.pop()?, fit.error))
        })
        .collect();
    let (shapes, errors): (Vec<Shape>, Vec<f32>) = made.into_iter().flatten().unzip();
    if shapes.is_empty() {
        return None;
    }
    let solid: Vec<ConvexPolyhedron> = shapes.iter().filter_map(|s| ConvexPolyhedron::from_convex_hull(&s.points.iter().map(|p| Vector::new(p.x, p.y, p.z)).collect::<Vec<_>>())).collect();
    let uncovered = wood.samples(1500).par_iter().map(|&p| solid.iter().map(|s| s.distance_to_local_point(p, true)).fold(f32::MAX, f32::min)).reduce(|| 0.0, f32::max);
    Some((Fit { shapes, error: errors.into_iter().fold(0.0, f32::max), uncovered }, taken))
}

/// The same triangles without the corners nobody uses.
fn compact(s: &Soup) -> Option<Soup> {
    let mut new = HashMap::new();
    let mut points = Vec::new();
    let tris: Vec<[u32; 3]> = s
        .tris
        .iter()
        .map(|t| {
            t.map(|i| {
                *new.entry(i).or_insert_with(|| {
                    points.push(s.points[i as usize]);
                    points.len() as u32 - 1
                })
            })
        })
        .collect();
    (!tris.is_empty()).then_some(Soup { points, tris })
}

/// Collision for a plant. `None`: it has bones, which carry their own shapes.
pub fn collisions(d: &Doc, sc: &Scene, parts: &[usize], kind: &Kind, size: f32, tolerance: f32, metre: f32) -> Option<Wood> {
    if sc.nodes.iter().any(|n| n.skin.is_some() && n.mesh.is_some()) {
        return None;
    }
    let mut wood: Vec<Soup> = parts.iter().map(|_| Soup::new()).collect();
    let mut leaves = 0;
    for (i, n) in sc.nodes.iter().enumerate() {
        let Some(m) = n.mesh else { continue };
        let part = sc.part_of(i);
        let slot = parts.iter().position(|&p| p == part).expect("part list");
        let to_part: Mat4 = sc.nodes[part].world.inverse() * n.world;
        for p in &sc.meshes[m] {
            let paint = p.material.map(|m| &list(&d.json, "materials")[m]["alphaMode"]).and_then(|a| a.as_str());
            if paint.is_some_and(|a| a != "OPAQUE") {
                leaves += p.indices.len() / 3;
                continue;
            }
            let id = weld(&p.positions);
            let mut next: Vec<Vec<usize>> = vec![Vec::new(); id.len()];
            for t in p.indices.chunks_exact(3) {
                let w = [t[0], t[1], t[2]].map(|i| id[i as usize]);
                next[w[0]].extend([w[1], w[2]]);
                next[w[1]].push(w[0]);
                next[w[2]].push(w[0]);
            }
            let label = groups(&next);
            let mut bits: BTreeMap<usize, Vec<[u32; 3]>> = BTreeMap::new();
            for t in p.indices.chunks_exact(3) {
                bits.entry(label[id[t[0] as usize]]).or_default().push([t[0], t[1], t[2]]);
            }
            let solid: Vec<u32> = bits
                .into_values()
                .filter(|tris| {
                    let leaf = sheet(&p.positions, &id, tris);
                    leaves += if leaf { tris.len() } else { 0 };
                    !leaf
                })
                .flatten()
                .flatten()
                .collect();
            wood[slot].add(p, &solid, to_part);
        }
    }
    let scale: Vec<f32> = parts.iter().map(|&p| sc.nodes[p].world.to_scale_rotation_translation().0.abs().max_element().max(1e-6)).collect();
    // as for other kinds: nothing for what is under 5 % of the model, the rest shares the budget by size
    let span: Vec<f32> = wood
        .iter()
        .zip(&scale)
        .map(|(s, k)| {
            let (lo, hi) = s.points.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), &p| (lo.min(vec(p)), hi.max(vec(p))));
            if s.tris.is_empty() { 0.0 } else { (hi - lo).length() * k }
        })
        .map(|s| if s >= size * 0.05 { s * s } else { 0.0 })
        .collect();
    let total: f32 = span.iter().sum();
    let spare = (kind.collision_pieces as usize).saturating_sub(span.iter().filter(|s| **s > 0.0).count());
    let found: Vec<(usize, Fit, usize)> = (0..parts.len())
        .into_par_iter()
        .filter(|&i| span[i] > 0.0)
        .filter_map(|i| {
            let most = 1 + (spare as f32 * span[i] / total) as usize;
            let (mut fit, taken) = part(&wood[i], most, THIN * metre / scale[i], tolerance / scale[i])?;
            fit.error *= scale[i];
            fit.uncovered *= scale[i];
            Some((parts[i], fit, taken))
        })
        .collect();
    let none = found.is_empty();
    let mut bare = if leaves > 0 { vec![format!("leaves have no collision ({leaves} triangles)")] } else { Vec::new() };
    let text = if none {
        bare.insert(0, format!("no wood thicker than {:.0} cm, so a player walks through it", THIN * 200.0));
        bare.join("; ")
    } else {
        let limbs = found.iter().map(|f| f.2).sum::<usize>() - found.len();
        let bare_wood = found.iter().map(|f| f.1.uncovered).fold(0.0, f32::max) / metre;
        if bare_wood > 0.1 {
            bare.push(format!("branches without collision reach {bare_wood:.1} m from the nearest shape"));
        }
        bare.insert(0, format!("the trunk{}", match limbs { 0 => String::new(), 1 => " and the biggest limb".into(), n => format!(" and the {n} biggest limbs") }));
        bare.join("; ")
    };
    Some(Wood { shapes: found.into_iter().map(|(p, f, _)| (p, f)).collect(), text, none })
}
