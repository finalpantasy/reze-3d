//! Sizes, gaps between parts and what is at a point, from the built triangles.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use glam::{DMat4, DQuat, DVec3};
use rayon::prelude::*;
use reze_scene::SceneStore;
use serde_json::Value;

pub(crate) mod batch;

type Tri = [DVec3; 3];

#[derive(Clone, Copy)]
struct Aabb {
    lo: DVec3,
    hi: DVec3,
}

impl Aabb {
    const EMPTY: Aabb = Aabb { lo: DVec3::INFINITY, hi: DVec3::NEG_INFINITY };
    fn of(tris: &[Tri]) -> Aabb {
        tris.iter().flatten().fold(Aabb::EMPTY, |b, p| Aabb { lo: b.lo.min(*p), hi: b.hi.max(*p) })
    }
    fn join(self, o: Aabb) -> Aabb {
        Aabb { lo: self.lo.min(o.lo), hi: self.hi.max(o.hi) }
    }
    /// Squared distance to another box, 0 when they meet.
    fn gap2(&self, o: &Aabb) -> f64 {
        (self.lo - o.hi).max(o.lo - self.hi).max(DVec3::ZERO).length_squared()
    }
}

/// A part and its own triangles in world space; parts sitting on it are listed on their own.
#[derive(Clone)]
pub struct Part {
    pub name: String,
    pivot: DVec3,
    pub(crate) tris: Vec<Tri>,
}

fn node_local_mat(n: &reze_types::NodeDef) -> DMat4 {
    let [x, y, z, w] = n.rotation;
    let q = DQuat::from_xyzw(x, y, z, w);
    let q = if q.length_squared() > 1e-24 { q.normalize() } else { DQuat::IDENTITY };
    let piv = DVec3::from(n.pivot);
    let trs = DMat4::from_scale_rotation_translation(DVec3::from(n.scale), q, DVec3::from(n.translation) + piv);
    if piv == DVec3::ZERO { trs } else { trs * DMat4::from_translation(-piv) }
}

/// Where a node stands in the world.
pub fn world(store: &SceneStore, from: &str) -> DMat4 {
    let mut id = from;
    let mut m = DMat4::IDENTITY;
    // A valid chain may span the whole scene. Stop even if a parent loops.
    for _ in 0..store.state.nodes.len() {
        let Some(n) = store.state.nodes.get(id) else { break };
        m = node_local_mat(n) * m;
        match &n.parent {
            Some(p) => id = p,
            None => break,
        }
    }
    m
}

// Script meshes live on child nodes named after their part, including shared copies.
fn owner(node: &reze_types::NodeDef) -> &str {
    if let Some(p) = &node.parent {
        if node.id.ends_with("_node") || node.id.strip_prefix(p.as_str()).is_some_and(|s| s.starts_with('_')) {
            return p;
        }
    }
    &node.id
}

fn part_pivot(store: &SceneStore, name: &str) -> DVec3 {
    let pivot = store.state.nodes.get(name).map_or(DVec3::ZERO, |n| DVec3::from(n.pivot));
    world(store, name).transform_point3(pivot)
}

pub(crate) fn world_meshes(store: &SceneStore) -> impl Iterator<Item = (&str, &reze_types::MeshData, DMat4)> {
    store.state.nodes.values().filter_map(move |node| {
        let mesh = store.state.meshes.get(node.mesh_id.as_ref()?)?;
        Some((owner(node), mesh.data.as_ref(), world(store, &node.id)))
    })
}

/// A reflection reverses triangle winding. Keep the outside facing out
/// so ray crossings of overlapping instances count in the same direction.
pub(crate) fn placed(data: &reze_types::MeshData, m: DMat4) -> impl Iterator<Item = Tri> + '_ {
    let reflected = m.determinant() < 0.;
    data.indices.iter().map(move |t| {
        let mut tri = t.map(|i| m.transform_point3(DVec3::from(data.positions[i as usize].map(f64::from))));
        if reflected {
            tri.swap(1, 2);
        }
        tri
    })
}

pub fn parts(store: &SceneStore) -> Vec<Part> {
    selected_parts(store, |_| true)
}

fn selected_parts(store: &SceneStore, include: impl Fn(&str) -> bool) -> Vec<Part> {
    let state = &store.state;
    let mut out: Vec<Part> = Vec::new();
    let mut owner_indices = HashMap::<&str, usize>::new();
    for node in state.nodes.values() {
        let Some(mesh) = node.mesh_id.as_ref().and_then(|id| state.meshes.get(id))
        else {
            continue;
        };
        let owner = owner(node);
        let at = if let Some(&at) = owner_indices.get(owner) {
            at
        } else if !include(owner) {
            continue;
        } else {
            let pivot = part_pivot(store, owner);
            let at = out.len();
            out.push(Part { name: owner.to_string(), pivot, tris: Vec::new() });
            owner_indices.insert(owner, at);
            at
        };
        let m = world(store, &node.id);
        out[at].tris.extend(placed(&mesh.data, m));
    }
    out.sort_by(|a, b| (a.name != "body", &a.name).cmp(&(b.name != "body", &b.name)));
    out
}

/// Keep micrometer clearances visible and retain half-thicknesses for
/// thin sheets. Round only the displayed number, after measuring in meters.
fn shown(m: f64, units_per_m: f64) -> f64 {
    let scale = if m.abs() < 0.001 { 1e7 } else { 1e6 };
    let ticks = (m * scale).round();
    if ticks == 0.0 { 0.0 } else { ticks / (scale / units_per_m) }
}

pub(crate) fn mm(m: f64) -> f64 {
    shown(m, 1000.)
}

pub(crate) fn meters(m: f64) -> f64 {
    shown(m, 1.)
}

fn point(p: DVec3) -> String {
    format!("({}, {}, {})", meters(p.x), meters(p.y), meters(p.z))
}

fn whole(parts: &[Part]) -> Aabb {
    parts.iter().map(|p| Aabb::of(&p.tris)).fold(Aabb::EMPTY, Aabb::join)
}

/// The same size and part order as an expanded build report.
pub(crate) fn shape_summary(shapes: &crate::changes::Shapes) -> (String, String) {
    let mut whole = Aabb::EMPTY;
    let mut names = Vec::with_capacity(shapes.len());
    let body = shapes.get_key_value("body");
    for (name, shape) in body.into_iter().chain(shapes.iter().filter(|(name, _)| *name != "body")) {
        let (lo, hi, _) = shape.bounds();
        whole = whole.join(Aabb { lo: lo.into(), hi: hi.into() });
        names.push(name.as_str());
    }
    (box_size(whole), names.join(", "))
}

pub fn size_text(parts: &[Part]) -> String {
    box_size(whole(parts))
}

fn box_size(b: Aabb) -> String {
    if b.lo.x > b.hi.x {
        return "0 0 0".into();
    }
    let s = b.hi - b.lo;
    format!("{} {} {}", meters(s.x), meters(s.y), meters(s.z))
}

/// The size of everything and where it lies, as x y z in meters: ("2 1 1", "from -1 0 0 to 1 1 1").
/// Goes over the points of each copy in place, so a scene of many copies costs no memory.
pub fn extent_text(store: &SceneStore) -> (String, String) {
    extent_text_with(store, &[])
}

/// The same with boxes that are not in the store: lowest and highest corner of placed models.
pub fn extent_text_with(store: &SceneStore, more: &[([f64; 3], [f64; 3])]) -> (String, String) {
    let b = extent(store, more);
    if b.lo.x > b.hi.x {
        return ("0 0 0".into(), "nothing".into());
    }
    let three = |p: DVec3| format!("{} {} {}", meters(p.x), meters(p.y), meters(p.z));
    (three(b.hi - b.lo), format!("from {} to {}", three(b.lo), three(b.hi)))
}

fn boxed(all: &[([f64; 3], [f64; 3])]) -> Aabb {
    all.iter().fold(Aabb::EMPTY, |b, (lo, hi)| b.join(Aabb { lo: (*lo).into(), hi: (*hi).into() }))
}

/// `size 1 2 3; from (..) to (..)` around these boxes, and around the store too if one is given.
pub fn boxes_text(store: Option<&SceneStore>, all: &[([f64; 3], [f64; 3])]) -> String {
    let b = store.map_or_else(|| boxed(all), |s| extent(s, all));
    format!("size {}; from {} to {}", box_size(b), point(b.lo), point(b.hi))
}

fn extent(store: &SceneStore, more: &[([f64; 3], [f64; 3])]) -> Aabb {
    use std::collections::HashMap;
    let state = &store.state;
    let nodes: HashMap<&str, _> = state.nodes.values().map(|n| (n.id.as_str(), n)).collect();
    let used: std::collections::HashSet<&str> = state.nodes.values().filter_map(|n| n.mesh_id.as_deref()).collect();
    let meshes: HashMap<&str, _> = state
        .meshes
        .values()
        .filter(|m| used.contains(m.id.as_str()))
        .map(|m| {
            let own = m.data.positions.iter().fold(Aabb::EMPTY, |b, p| {
                let p = DVec3::from(p.map(f64::from));
                Aabb { lo: b.lo.min(p), hi: b.hi.max(p) }
            });
            (m.id.as_str(), (&m.data.positions, own))
        })
        .collect();
    let all: Vec<_> = state.nodes.values().filter(|n| n.mesh_id.is_some()).collect();
    all.par_iter()
        .map(|node| {
            let Some((points, own)) = node.mesh_id.as_deref().and_then(|id| meshes.get(id)) else { return Aabb::EMPTY };
            if own.lo.x > own.hi.x {
                return Aabb::EMPTY;
            }
            let (mut at, mut m) = (Some(node.id.as_str()), DMat4::IDENTITY);
            // As in world(), include every ancestor of a valid chain.
            for _ in 0..nodes.len() {
                let Some(n) = at.and_then(|id| nodes.get(id)) else { break };
                m = node_local_mat(n) * m;
                at = n.parent.as_deref();
            }
            let grow = |b: Aabb, p: DVec3| {
                let p = m.transform_point3(p);
                Aabb { lo: b.lo.min(p), hi: b.hi.max(p) }
            };
            // straight copies: the 8 corners of the box are enough even under 90-deg turns or mirrors
            let straight = [m.x_axis, m.y_axis, m.z_axis].iter().all(|c| c.truncate().to_array().iter().filter(|x| x.abs() > 1e-12).count() <= 1);
            if straight {
                (0..8).fold(Aabb::EMPTY, |b, k| {
                    grow(
                        b,
                        DVec3::new(
                            if k & 1 == 0 { own.lo.x } else { own.hi.x },
                            if k & 2 == 0 { own.lo.y } else { own.hi.y },
                            if k & 4 == 0 { own.lo.z } else { own.hi.z },
                        ),
                    )
                })
            } else {
                points.iter().map(|p| DVec3::from(p.map(f64::from))).fold(Aabb::EMPTY, grow)
            }
        })
        .reduce(|| Aabb::EMPTY, Aabb::join)
        .join(boxed(more))
}

fn has_mesh(store: &SceneStore, node: &reze_types::NodeDef) -> bool {
    node.mesh_id.as_ref().is_some_and(|id| store.state.meshes.contains_key(id))
}

pub fn is_part(store: &SceneStore, name: &str) -> bool {
    store.state.nodes.values().any(|n| owner(n) == name && has_mesh(store, n))
}

/// A named part takes precedence over a mesh, node or material with the same name.
fn visit_named(store: &SceneStore, name: &str, mut visit: impl FnMut(Tri)) -> Result<(DVec3, bool), String> {
    let exact = is_part(store, name);
    let state = &store.state;
    let mut pivot = None;
    for node in state.nodes.values() {
        if exact && owner(node) != name {
            continue;
        }
        let Some(mesh) = node.mesh_id.as_ref().and_then(|id| state.meshes.get(id)) else { continue };
        if !exact {
            let look = node.material_override.as_deref().or(mesh.material_id.as_deref());
            if node.id != name && mesh.id != name && node.parent.as_deref() != Some(name) && look != Some(name) {
                continue;
            }
        }
        let m = world(store, &node.id);
        if !exact && pivot.is_none() && !mesh.data.indices.is_empty() {
            pivot = Some(m.transform_point3(DVec3::from(node.pivot)));
        }
        for tri in placed(&mesh.data, m) {
            visit(tri);
        }
    }
    if exact {
        return Ok((part_pivot(store, name), true));
    }
    if let Some(pivot) = pivot {
        return Ok((pivot, false));
    }
    let mut have: Vec<_> = state.nodes.values().filter(|n| has_mesh(store, n)).map(owner).collect();
    have.sort_unstable_by_key(|&s| (s != "body", s));
    have.dedup();
    let near = reze_script::diag::closest(name, have.iter().copied())
        .map(|c| format!("; did you mean '{c}'?"))
        .unwrap_or_default();
    Err(format!("there is no part '{name}'{near} (have: {})", have.join(", ")))
}

fn named_part(store: &SceneStore, name: &str) -> Result<Part, String> {
    let mut tris = Vec::new();
    let (pivot, _) = visit_named(store, name, |tri| tris.push(tri))?;
    Ok(Part { name: name.to_owned(), pivot, tris })
}

/// Only visit the selected triangles and keep their bounds, even for a shared mesh.
fn named_bounds(store: &SceneStore, name: &str) -> Result<(Aabb, DVec3, usize, bool), String> {
    let mut bounds = Aabb::EMPTY;
    let mut count = 0;
    let (pivot, exact) = visit_named(store, name, |tri| {
        count += 1;
        for p in tri {
            bounds.lo = bounds.lo.min(p);
            bounds.hi = bounds.hi.max(p);
        }
    })?;
    Ok((bounds, pivot, count, exact))
}

/// A successful build already measured every named part in world space.
/// Mesh, node and material aliases still need a selection from the scene.
fn built_bounds(shapes: Option<&crate::changes::Shapes>, name: &str) -> Option<(Aabb, usize)> {
    let (lo, hi, count) = shapes?.get(name)?.bounds();
    Some((Aabb { lo: lo.into(), hi: hi.into() }, count))
}

/// Center and radius that frame one part, or anything else with a name.
pub fn focus(store: &SceneStore, name: &str) -> Result<([f32; 3], f32), String> {
    focus_for_look(store, name, None).map(|(focus, _)| focus)
}

pub(crate) fn focus_for_look(
    store: &SceneStore, name: &str, shapes: Option<&crate::changes::Shapes>,
) -> Result<(([f32; 3], f32), bool), String> {
    let (b, exact) = if let Some((bounds, _)) = built_bounds(shapes, name) {
        (bounds, true)
    } else {
        let (bounds, _, _, exact) = named_bounds(store, name)?;
        (bounds, exact)
    };
    let center = (b.lo + b.hi) / 2.0;
    let radius = ((b.hi - b.lo).length() / 2.0) as f32 * 1.1;
    Ok(((center.as_vec3().to_array(), radius), exact))
}

#[cfg(test)]
fn describe(p: &Part) -> String {
    describe_bounds(&p.name, Aabb::of(&p.tris), p.pivot, p.tris.len())
}

fn describe_bounds(name: &str, b: Aabb, pivot: DVec3, count: usize) -> String {
    let s = b.hi - b.lo;
    format!(
        "{}: size {} {} {}; from {} to {}; pivot {}; {} triangles",
        name, meters(s.x), meters(s.y), meters(s.z), point(b.lo), point(b.hi), point(pivot), count
    )
}

fn indexed_bounds(data: &reze_types::MeshData, transform: impl Fn(DVec3) -> DVec3) -> Aabb {
    data.indices.iter().flatten().fold(Aabb::EMPTY, |b, &i| {
        let p = transform(DVec3::from(data.positions[i as usize].map(f64::from)));
        Aabb { lo: b.lo.min(p), hi: b.hi.max(p) }
    })
}

/// Measure every instance, retaining only the 40 owners printed in the report.
fn scene_summary(store: &SceneStore, compact: bool) -> String {
    const LIMIT: usize = 40;
    let mut shown = std::collections::BTreeMap::new();
    let mut whole = Aabb::EMPTY;
    let mut last: Option<(&reze_types::MeshData, Aabb)> = None;
    for node in store.state.nodes.values() {
        let Some(mesh) = node.mesh_id.as_ref().and_then(|id| store.state.meshes.get(id)) else { continue };
        let data = mesh.data.as_ref();
        let m = world(store, &node.id);
        // Two opposite corners suffice only when each world coordinate
        // depends on at most one local coordinate. Even a tiny rotation
        // can make a box overestimate the bounds of a large sparse mesh.
        let straight = (0..3).all(|i| {
            let (x, y, z) = (m.x_axis[i], m.y_axis[i], m.z_axis[i]);
            if x == 0.0 { y == 0.0 || z == 0.0 } else { y == 0.0 && z == 0.0 }
        });
        let b = if straight && !data.indices.is_empty() {
            // Consecutive copies of the same mesh share one indexed local box.
            let local = match last {
                Some((previous, b)) if std::ptr::eq(previous, data) => b,
                _ => {
                    let b = indexed_bounds(data, |p| p);
                    last = Some((data, b));
                    b
                }
            };
            let (a, b) = (m.transform_point3(local.lo), m.transform_point3(local.hi));
            Aabb { lo: a.min(b), hi: a.max(b) }
        } else {
            indexed_bounds(data, |p| m.transform_point3(p))
        };
        whole = whole.join(b);
        if compact { continue; }
        let name = owner(node);
        let key = (name != "body", name);
        // A late child may introduce an earlier owner. Once displaced, a
        // name cannot return because the last visible key only decreases.
        if shown.len() == LIMIT && shown.last_key_value().is_some_and(|(&last, _)| key > last) {
            continue;
        }
        let (bounds, count) = shown.entry(key).or_insert((Aabb::EMPTY, 0usize));
        *bounds = bounds.join(b);
        *count += data.indices.len();
        if shown.len() > LIMIT {
            shown.pop_last();
        }
    }
    if compact { return format!("whole: {} m", box_size(whole)); }
    let mut out = vec![format!(
        "whole: size {}; from {} to {}",
        box_size(whole),
        point(whole.lo),
        point(whole.hi)
    )];
    out.extend(shown.into_iter().map(|((_, name), (b, count))| {
        describe_bounds(name, b, part_pivot(store, name), count)
    }));
    out.join("\n")
}

// ---------- distances ----------

/// A gap expectation needs only the minimum distance, so ties can be skipped.
/// Try the closest pair of boxes first, then test any pair that could still improve it.
/// Storage is linear in the lengths of the two selections.
pub(crate) fn nearest_gap(left: &[&Part], right: &[&Part]) -> f64 {
    if let ([a], [b]) = (left, right) {
        if a.name == b.name {
            return f64::INFINITY;
        }
        return sparse_gap(&a.tris, &b.tris).unwrap_or_else(|| closest(&a.tris, &b.tris).0);
    }
    fn bounded<'a>(parts: &[&'a Part]) -> Vec<(&'a Part, Aabb)> {
        parts.iter().filter(|p| !p.tris.is_empty()).map(|&p| (p, Aabb::of(&p.tris))).collect()
    }
    let (left, right) = (bounded(left), bounded(right));
    let pairs = left.iter().flat_map(|&(a, x)| {
        right.iter().filter_map(move |&(b, y)| {
            (a.name != b.name).then(|| (x.gap2(&y), a, b))
        })
    });
    let mut scan = pairs.clone();
    let Some(mut seed) = scan.next() else { return f64::INFINITY };
    for pair in scan {
        if seed.0 == 0.0 {
            break;
        }
        if pair.0 < seed.0 {
            seed = pair;
        }
    }
    let (lower2, a, b) = seed;
    let mut best = closest(&a.tris, &b.tris).0;
    let lower = lower2.sqrt();
    if best <= lower {
        return best;
    }
    for (bound2, p, q) in pairs {
        if bound2.sqrt() >= best || (std::ptr::eq(p, a) && std::ptr::eq(q, b)) {
            continue;
        }
        best = best.min(closest(&p.tris, &q.tris).0);
        if best <= lower {
            break;
        }
    }
    best
}

/// Try the scene triangles whose boxes come closest to the smaller part.
/// For example, only two pavement triangles may approach a vehicle. Keep
/// the next lower bound to prove the result or fall back to the full tree.
fn sparse_gap(a: &[Tri], b: &[Tri]) -> Option<f64> {
    if a.is_empty() || b.is_empty() || a.len().max(b.len()) <= 32 {
        return None;
    }
    let (x, y) = (Aabb::of(a), Aabb::of(b));
    let reverse = (x.hi - x.lo).length_squared() > (y.hi - y.lo).length_squared();
    let (part, scene, bounds) = if reverse { (b, a, y) } else { (a, b, x) };
    let mut lower = f64::INFINITY;
    let mut omitted = f64::INFINITY;
    let mut candidates = Vec::new();
    let mut area = Aabb::EMPTY;
    for tri in scene {
        let bb = Aabb::of(std::slice::from_ref(tri));
        let d = bounds.gap2(&bb).sqrt();
        if d < lower {
            omitted = lower;
            lower = d;
            candidates.clear();
            area = Aabb::EMPTY;
        }
        if d == lower && candidates.len() < 32 {
            candidates.push((tri, bb));
            area = area.join(bb);
        } else {
            omitted = omitted.min(d);
            if omitted == 0.0 {
                return None; // dense overlap, use the hierarchy
            }
        }
    }
    let mut best = f64::INFINITY;
    for t in part {
        let mine = Aabb::of(std::slice::from_ref(t));
        if mine.gap2(&area).sqrt() > omitted.min(best) {
            continue;
        }
        for &(other, bb) in &candidates {
            if mine.gap2(&bb).sqrt() <= omitted.min(best) {
                // Keep the original operand order, even with the scene first.
                let (p, q) = if reverse { (other, t) } else { (t, other) };
                best = best.min(tri_tri(p, q).0);
                if best == 0.0 {
                    return Some(0.0);
                }
            }
        }
    }
    (best.is_finite() && best <= omitted).then_some(best)
}

fn closest_on_tri(p: DVec3, t: &Tri) -> DVec3 {
    let [a, b, c] = *t;
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let all = va + vb + vc;
    // Face weights scale with the fourth power of the edge length.
    // A small, valid face can have arbitrarily small positive weights.
    if all <= 0.0 {
        return a;
    }
    a + ab * (vb / all) + ac * (vc / all)
}

fn closest_segments(p: DVec3, q: DVec3, r: DVec3, s: DVec3) -> (DVec3, DVec3) {
    let (u, v, w) = (q - p, s - r, p - r);
    let (a, e, f) = (u.length_squared(), v.length_squared(), v.dot(w));
    let (c, b) = (u.dot(w), u.dot(v));
    let den = a * e - b * b;
    let mut x = if den > 0.0 { ((b * f - c * e) / den).clamp(0.0, 1.0) } else { 0.0 };
    let mut y = if e > 0.0 { (b * x + f) / e } else { 0.0 };
    if !(0.0..=1.0).contains(&y) {
        y = y.clamp(0.0, 1.0);
        x = if a > 0.0 { ((b * y - c) / a).clamp(0.0, 1.0) } else { 0.0 };
    }
    (p + u * x, r + v * y)
}

/// Where the ray from `from` along `dir` meets the triangle, as a distance in `dir` lengths.
fn hit(from: DVec3, dir: DVec3, t: &Tri) -> Option<f64> {
    let (ab, ac) = (t[1] - t[0], t[2] - t[0]);
    let h = dir.cross(ac);
    let det = ab.dot(h);
    // Compare the angle independently of triangle size and ray length.
    // In tri_tri the ray itself is an edge and can be very short.
    let scale2 = ab.length_squared() * ac.length_squared() * dir.length_squared();
    if det * det <= 1e-28 * scale2 {
        return None;
    }
    let s = from - t[0];
    let u = s.dot(h) / det;
    let q = s.cross(ab);
    let v = dir.dot(q) / det;
    (u >= 0.0 && v >= 0.0 && u + v <= 1.0).then(|| ac.dot(q) / det)
}

/// Distance between two triangles with the two nearest points; 0 when they cross or touch.
fn tri_tri(a: &Tri, b: &Tri) -> (f64, DVec3, DVec3) {
    let edges = [(0, 1), (1, 2), (2, 0)];
    for (x, y) in [(a, b), (b, a)] {
        for (i, j) in edges {
            if let Some(t) = hit(x[i], x[j] - x[i], y) {
                if (0.0..=1.0).contains(&t) {
                    let p = x[i] + (x[j] - x[i]) * t;
                    return (0.0, p, p);
                }
            }
        }
    }
    let mut best = (f64::INFINITY, DVec3::ZERO, DVec3::ZERO);
    let mut offer = |p: DVec3, q: DVec3| {
        let d = p.distance_squared(q);
        if d < best.0 {
            best = (d, p, q);
        }
    };
    for p in a {
        offer(*p, closest_on_tri(*p, b));
    }
    for q in b {
        offer(closest_on_tri(*q, a), *q);
    }
    for (i, j) in edges {
        for (k, l) in edges {
            let (p, q) = closest_segments(a[i], a[j], b[k], b[l]);
            offer(p, q);
        }
    }
    (best.0.sqrt(), best.1, best.2)
}

type GapTarget = (Vec<(usize, Aabb)>, Vec<Group>);

/// A rejected box skips its subtree via `end`. Partition only the
/// target references, retaining original indices for equal distances.
struct Group {
    bounds: Aabb,
    end: usize,
    range: std::ops::Range<usize>,
}

fn groups(order: &mut [(usize, Aabb)], first: usize, out: &mut Vec<Group>) {
    let bounds = order.iter().fold(Aabb::EMPTY, |b, &(_, bounds)| b.join(bounds));
    let here = out.len();
    out.push(Group { bounds, end: here + 1, range: first..first + order.len() });
    if order.len() <= 32 {
        return;
    }
    let s = bounds.hi - bounds.lo;
    let k = if s.x >= s.y && s.x >= s.z { 0 } else if s.y >= s.z { 1 } else { 2 };
    let mid = order.len() / 2;
    let along = |(_, b): &(usize, Aabb)| b.lo[k] + b.hi[k];
    order.select_nth_unstable_by(mid, |a, b| along(a).total_cmp(&along(b)));
    let (left, right) = order.split_at_mut(mid);
    groups(left, first, out);
    groups(right, first + mid, out);
    out[here].end = out.len();
}

pub(crate) fn closest(a: &[Tri], b: &[Tri]) -> (f64, DVec3, DVec3) {
    closest_reusing(a, b, &mut None)
}

/// A target lives only for searches against the same right-hand triangles.
/// Each search still starts with its own bound and original witness order.
fn closest_reusing(a: &[Tri], b: &[Tri], target: &mut Option<GapTarget>) -> (f64, DVec3, DVec3) {
    let none = (f64::INFINITY, DVec3::ZERO, DVec3::ZERO);
    if a.is_empty() || b.is_empty() {
        return none;
    }
    let (order, tree) = &*target.get_or_insert_with(|| {
        let mut order: Vec<_> = b.iter().enumerate()
            .map(|(i, t)| (i, Aabb::of(std::slice::from_ref(t))))
            .collect();
        let mut tree = Vec::new();
        groups(&mut order, 0, &mut tree);
        (order, tree)
    });
    // Shared so one thread's find narrows the search of the others.
    let limit = AtomicU64::new(f64::INFINITY.to_bits());
    a.par_iter()
        .enumerate()
        .map(|(index, t)| {
            let mine = Aabb::of(std::slice::from_ref(t));
            let mut best = none;
            let mut best_target = usize::MAX;
            let mut i = 0;
            while i < tree.len() {
                let node = &tree[i];
                i += 1;
                let cap = f64::from_bits(limit.load(Ordering::Relaxed)).min(best.0);
                // Compare in the same units as tri_tri. Squaring the rounded
                // cap can round down and prune an earlier, equally good witness.
                if mine.gap2(&node.bounds).sqrt() > cap {
                    i = node.end;
                    continue;
                }
                if node.end != i {
                    continue; // internal node, visit the left child next
                }
                for &(j, bounds) in &order[node.range.clone()] {
                    // A leaf may still contain 32 widely spaced triangles. Keep ties
                    // with the shared cap so an earlier source can win the reduction.
                    if mine.gap2(&bounds).sqrt() > cap.min(best.0) {
                        continue;
                    }
                    let d = tri_tri(t, &b[j]);
                    if d.0 < best.0 || (d.0 == best.0 && j < best_target) {
                        best = d;
                        best_target = j;
                    }
                }
                limit.fetch_min(best.0.to_bits(), Ordering::Relaxed);
            }
            (best, index)
        })
        // Keep the first witness on ties without collecting every result.
        .min_by(|(a, i), (b, j)| a.0.total_cmp(&b.0).then_with(|| i.cmp(j)))
        .map(|(best, _)| best)
        .unwrap_or(none)
}

/// True when `p` is inside the closed surfaces; overlapping solids still count as inside.
fn inside(p: DVec3, tris: &[Tri]) -> bool {
    let dir = DVec3::new(0.577_215_664, 0.618_033_988, 0.533_740_319).normalize();
    let mut depth = 0i64;
    for t in tris {
        if hit(p, dir, t).is_some_and(|d| d > 0.0) {
            let out = (t[1] - t[0]).cross(t[2] - t[0]).dot(dir) > 0.0;
            depth += if out { 1 } else { -1 };
        }
    }
    depth > 0
}

enum Relation {
    TouchOrCross,
    FirstInside,
    SecondInside,
    Apart,
}

fn clearance(a: &Part, b: &Part, target: &mut Option<GapTarget>) -> (f64, DVec3, DVec3, Relation) {
    let (d, p, q) = closest_reusing(&a.tris, &b.tris, target);
    let buried = |one: &Part, other: &Part| one.tris.first().is_some_and(|t| inside(t[0], &other.tris));
    let relation = if d <= 1e-6 {
        Relation::TouchOrCross
    } else if buried(a, b) {
        Relation::FirstInside
    } else if buried(b, a) {
        Relation::SecondInside
    } else {
        Relation::Apart
    };
    (d, p, q, relation)
}

fn gap(a: &Part, b: &Part) -> String {
    let (d, p, q, relation) = clearance(a, b, &mut None);
    let (x, y) = (Aabb::of(&a.tris), Aabb::of(&b.tris));
    // for each axis: space between the boxes, or how far they overlap
    let axis = |k: usize| {
        let space = (y.lo[k] - x.hi[k]).max(x.lo[k] - y.hi[k]);
        if space >= 0.0 {
            format!("{} apart", meters(space))
        } else {
            format!("{} overlap", meters(-space))
        }
    };
    let verdict = match relation {
        Relation::TouchOrCross => "they touch or cross".to_string(),
        Relation::FirstInside => format!("{} is inside {}, {} m from its surface", a.name, b.name, meters(d)),
        Relation::SecondInside => format!("{} is inside {}, {} m from its surface", b.name, a.name, meters(d)),
        Relation::Apart => format!("gap {} m, from {} to {}", meters(d), point(p), point(q)),
    };
    format!(
        "{} - {}: {verdict}\nboxes: x {}, y {}, z {}",
        a.name, b.name, axis(0), axis(1), axis(2)
    )
}

struct Hit<'a> {
    name: &'a str,
    distance: f64,
    near: DVec3,
    inside: bool,
}

fn nearest(parts: &[Part], p: DVec3) -> Vec<Hit<'_>> {
    let mut hits = Vec::with_capacity(parts.len());
    for part in parts {
        let (mut best, mut near) = (f64::INFINITY, p);
        for t in &part.tris {
            let q = closest_on_tri(p, t);
            let d = q.distance(p);
            if d < best {
                (best, near) = (d, q);
            }
        }
        hits.push(Hit { name: &part.name, distance: best, near, inside: inside(p, &part.tris) });
    }
    let rank = |h: &Hit<'_>| if h.inside { -1.0 } else { h.distance };
    hits.sort_by(|a, b| rank(a).total_cmp(&rank(b)));
    hits.truncate(5);
    hits
}

fn at(parts: &[Part], p: DVec3) -> String {
    let lines = nearest(parts, p).into_iter().map(|hit| {
        let what = if hit.inside { "inside" } else { "outside" };
        format!("{}: {what}, {} m from its surface at {}", hit.name, meters(hit.distance), point(hit.near))
    });
    let head = format!("at {}, nearest first:", point(p));
    std::iter::once(head).chain(lines).collect::<Vec<_>>().join("\n")
}

pub fn measure(store: &SceneStore, args: &Value) -> Result<String, String> {
    measure_built(store, args, None)
}

pub(crate) fn measure_built(
    store: &SceneStore, args: &Value, shapes: Option<&crate::changes::Shapes>,
) -> Result<String, String> {
    measure_with(store, args, shapes, crate::Reply::Full)
}

pub(crate) fn measure_with(
    store: &SceneStore, args: &Value, shapes: Option<&crate::changes::Shapes>, reply: crate::Reply,
) -> Result<String, String> {
    if let Some(names) = args["gap"].as_array() {
        let names: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
        let [a, b] = names[..] else {
            return Err("gap needs two part names, such as [\"body\", \"lid\"]".into());
        };
        let first = named_part(store, a)?;
        if a == b {
            return Ok(gap(&first, &first));
        }
        return Ok(gap(&first, &named_part(store, b)?));
    }
    if let Some(p) = args["at"].as_array() {
        let p: Vec<f64> = p.iter().filter_map(Value::as_f64).collect();
        let [x, y, z] = p[..] else {
            return Err("at needs three numbers in meters, such as [0, 0.5, 0]".into());
        };
        return Ok(at(&parts(store), DVec3::new(x, y, z)));
    }
    if let Some(name) = args["part"].as_str() {
        if let Some((bounds, count)) = built_bounds(shapes, name) {
            if reply == crate::Reply::Author { return Ok(box_size(bounds)); }
            if reply.short() { return Ok(format!("{name}: {} m", box_size(bounds))); }
            return Ok(describe_bounds(name, bounds, part_pivot(store, name), count));
        }
        let (b, pivot, count, _) = named_bounds(store, name)?;
        if reply == crate::Reply::Author { return Ok(box_size(b)); }
        if reply.short() { return Ok(format!("{name}: {} m", box_size(b))); }
        return Ok(describe_bounds(name, b, pivot, count));
    }
    Ok(scene_summary(store, reply.short()))
}

#[cfg(test)]
mod tests {
    use super::{node_local_mat, parts, Part};
    use glam::{DMat4, DVec3};
    use reze_scene::SceneStore;
    use reze_types::NodeDef;
    use serde_json::json;

    #[test]
    fn gap_tree_matches_exhaustive_search_and_preserves_first_witness() {
        use super::{closest, tri_tri};
        let triangle = |x, z| {
            let p = DVec3::new(x, 0.0, z);
            [p, p + DVec3::X, p + DVec3::Y]
        };
        for count in [1usize, 32, 33, 64, 65, 257] {
            let b: Vec<_> = (0..count).rev().map(|i| triangle(2.0 * i as f64, 0.0)).collect();
            for x in [0.0, 8.5, 65.5, 266.0, 512.0] {
                let a = [triangle(-8.0, 0.5), triangle(x, 0.125), triangle(24.0, 2.0)];
                let (d, p, q) = closest(&a, &b);
                let mut exact = f64::INFINITY;
                for t in &a {
                    for other in &b {
                        exact = exact.min(tri_tri(t, other).0);
                    }
                }
                assert_eq!(d, exact, "count {count}, x {x}");
                assert_eq!(p.distance(q), d);
            }
            let first = b[0];
            let last = b[count - 1];
            let (d, p, q) = closest(&[first, last], &b);
            assert_eq!(d, 0.0);
            assert_eq!(p, q);
            assert!(p.x >= first[0].x);
            assert!(closest(&[], &b).0.is_infinite());
            assert!(closest(&b, &[]).0.is_infinite());
        }
        // The square of the rounded distance is just below 3.25.
        let a = [triangle(-2.0, 1.5), triangle(2.0, 1.5)];
        let b = [triangle(0.0, 0.0)];
        let (d, p, _) = closest(&a, &b);
        assert_eq!(d, 3.25_f64.sqrt());
        assert!(p.x < 0.0);
    }

    #[test]
    fn partitioning_preserves_both_witnesses_on_ties() {
        use super::{closest_reusing, tri_tri};
        let face = |z| {
            let p = DVec3::Z * z;
            [p, p + DVec3::X, p + DVec3::Y]
        };
        for count in [2, 32, 33, 64, 65, 257] {
            let mut targets = vec![face(1.), face(-1.)];
            targets.extend((2..count).map(|i| {
                let z = (i + 1) as f64;
                face(if i % 2 == 0 { z } else { -z })
            }));
            for _ in 0..2 {
                let mut tree = None;
                for z in [0., 0.002, 1., 0.] {
                    // Both sources meet a target at the same distance, at different points.
                    let sources = [face(z).map(|p| p + DVec3::X * 0.25), face(z)];
                    let first = sources.iter()
                        .flat_map(|s| targets.iter().map(move |t| tri_tri(s, t)))
                        .min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
                    assert_eq!(closest_reusing(&sources, &targets, &mut tree), first, "count {count}, z {z}");
                }
                targets.swap(0, 1);
            }
        }
    }

    #[test]
    fn gap_leaf_preserves_witness_order_and_checks_overlapping_boxes() {
        use super::{closest, tri_tri};
        let triangle = |p| [p, p + DVec3::X, p + DVec3::Y];
        let a = triangle(DVec3::ZERO);
        let far = triangle(DVec3::new(0.8, 0.8, 0.0)); // overlapping boxes, disjoint surfaces
        let crossing = [DVec3::new(0.25, 0.25, -1.0), DVec3::Z, DVec3::ONE];
        for z in [0.125, 0.127, 0.0] {
            let above = triangle(DVec3::Z * z);
            let below = triangle(-DVec3::Z * z);
            for targets in [[far, above, below], [far, below, above], [above, far, crossing]] {
                // Below the partition threshold, target order is the input order.
                let exact = targets.iter().map(|t| tri_tri(&a, t)).min_by(|x, y| x.0.total_cmp(&y.0)).unwrap();
                assert_eq!(closest(&[a], &targets), exact);
            }
        }
    }

    // Retains the pre-optimization implementation as an equivalence oracle and a paired baseline.
    fn parts_reference(store: &SceneStore) -> Vec<Part> {
        let state = &store.state;
        let world = |from: &str| {
            let mut id = from.to_string();
            let mut m = DMat4::IDENTITY;
            for _ in 0..state.nodes.len() {
                let Some(n) = state.nodes.values().find(|n| n.id == id) else { break };
                m = node_local_mat(n) * m;
                match &n.parent {
                    Some(p) => id = p.clone(),
                    None => break,
                }
            }
            m
        };
        let mut out: Vec<Part> = Vec::new();
        for node in state.nodes.values() {
            let Some(mesh) = node.mesh_id.as_ref().and_then(|id| state.meshes.values().find(|m| m.id == *id))
            else {
                continue;
            };
            let owner = match &node.parent {
                Some(p) if node.id.ends_with("_node") || node.id.starts_with(&format!("{p}_")) => p.as_str(),
                _ => node.id.as_str(),
            };
            let at = match out.iter().position(|p| p.name == owner) {
                Some(at) => at,
                None => {
                    let own_piv = state
                        .nodes
                        .values()
                        .find(|n| n.id == owner)
                        .map_or(DVec3::ZERO, |n| DVec3::from(n.pivot));
                    let pivot = world(owner).transform_point3(own_piv);
                    out.push(Part { name: owner.to_string(), pivot, tris: Vec::new() });
                    out.len() - 1
                }
            };
            let m = world(&node.id);
            let point = |i: u32| m.transform_point3(DVec3::from(mesh.data.positions[i as usize].map(f64::from)));
            let (x, y, z) = (m.x_axis.truncate(), m.y_axis.truncate(), m.z_axis.truncate());
            let reversed = x.cross(y).dot(z) < 0.;
            out[at].tris.extend(mesh.data.indices.iter().map(|&[a, b, c]| {
                if reversed { [a, c, b] } else { [a, b, c] }.map(point)
            }));
        }
        out.sort_by(|a, b| (a.name != "body", &a.name).cmp(&(b.name != "body", &b.name)));
        out
    }

    fn add_shared_box(store: &mut SceneStore) {
        let response = store.apply_raw_expr_json(
            json!({
                "op": "create_mesh",
                "id": "shared_box",
                "recipe": { "op": "box", "w": 1.0, "h": 1.0, "d": 1.0 }
            }),
            None,
            None,
        );
        assert!(response.ok, "could not create fixture mesh: {:?}", response.message);
    }

    fn add_node(
        store: &mut SceneStore,
        id: &str,
        parent: Option<&str>,
        pivot: [f64; 3],
        translation: [f64; 3],
        scale: [f64; 3],
        mesh_id: Option<&str>,
    ) {
        let id = id.to_owned();
        let handle = store
            .state
            .node_ids
            .insert_with(id.clone(), reze_types::PartId)
            .expect("fixture node IDs are unique");
        store.state.nodes.insert(
            id.clone(),
            NodeDef {
                id,
                handle,
                parent: parent.map(str::to_owned),
                pivot,
                translation,
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale,
                mesh_id: mesh_id.map(str::to_owned),
                material_override: None,
                skin_id: None,
            },
        );
    }

    #[test]
    fn surface_gaps_scale_with_the_geometry() {
        for scale in [1e-9, 1e-8, 1e-5, 1e-3, 1.0, 1e4] {
            let p = |x, y, z| DVec3::new(x, y, z) * scale;
            let a = [p(0., 0., 0.), p(1., 0., 0.), p(0., 1., 0.)];
            let pierce = [p(0.15, 0.15, -0.3), p(0.15, 0.15, 0.25), p(0.6, 0.15, 0.25)];
            let above = [p(0.25, 0.25, 0.1), p(0.35, 0.25, 0.1), p(0.25, 0.35, 0.1)];
            // Coplanar edge crossings without either face containing a vertex.
            let up = [p(0., 0., 0.), p(2., 0., 0.), p(1., 2., 0.)];
            let down = [p(0., 1.5, 0.), p(2., 1.5, 0.), p(1., -0.5, 0.)];
            for (x, y, expected) in [(a, pierce, 0.0), (a, above, 0.1), (up, down, 0.0)] {
                for (first, second) in [(x, y), (y, x)] {
                    let (d, from, to) = super::closest(&[first], &[second]);
                    assert!((d / scale - expected).abs() < 1e-12, "scale {scale}, got {d}");
                    assert!((from.distance(to) - d).abs() <= 1e-12 * scale);
                }
            }
        }
    }

    fn assert_same_parts(actual: &[Part], expected: &[Part]) {
        assert_eq!(actual.len(), expected.len());
        for (actual, expected) in actual.iter().zip(expected) {
            assert_eq!(actual.name, expected.name);
            assert_eq!(actual.pivot, expected.pivot, "pivot for {}", actual.name);
            assert_eq!(actual.tris, expected.tris, "triangles for {}", actual.name);
        }
    }

    fn sheet(name: &str, shift: DVec3) -> Part {
        Part {
            name: name.to_owned(),
            pivot: DVec3::ZERO,
            tris: vec![[shift, shift + DVec3::X, shift + DVec3::Y]],
        }
    }

    // The original Cartesian product, including directed pairs and excluding self.
    fn exhaustive_gap(left: &[&Part], right: &[&Part]) -> f64 {
        let mut best = f64::INFINITY;
        for a in left {
            for b in right.iter().filter(|b| b.name != a.name) {
                best = best.min(super::closest(&a.tris, &b.tris).0);
            }
        }
        best
    }

    #[test]
    fn sparse_gap_keeps_exact_contact_and_nonzero_clearances_in_both_orders() {
        let mut scene = sheet("scene", DVec3::ZERO);
        // Repeated ties fill the candidate list before a closer surface appears.
        scene.tris = vec![sheet("", DVec3::Z * 3.).tris[0]; 64];
        scene.tris.push(sheet("", DVec3::ZERO).tris[0]);
        for z in [0., 1.728534759770639e-9, 0.002, 1.5, 3.2] {
            let item = sheet("item", DVec3::Z * z);
            for (a, b) in [(&item, &scene), (&scene, &item)] {
                let full = super::closest(&a.tris, &b.tris).0;
                assert_eq!(super::nearest_gap(&[a], &[b]).to_bits(), full.to_bits());
                if z < 1. {
                    assert_eq!(super::sparse_gap(&a.tris, &b.tris), Some(z));
                }
            }
        }
    }

    #[test]
    fn sparse_gap_retries_if_the_nearest_box_hides_a_better_surface() {
        let item = sheet("item", DVec3::ZERO);
        let mut scene = sheet("scene", DVec3::new(0.8, 0.8, 0.));
        // The first triangle's box overlaps but its face is farther than
        // the parallel face. Pad with distant geometry to require a tree.
        scene.tris.push(sheet("", DVec3::Z * 0.02).tris[0]);
        scene.tris.extend(vec![sheet("", DVec3::Z * 10.).tris[0]; 64]);
        assert!(super::sparse_gap(&item.tris, &scene.tris).is_none());
        assert_eq!(super::nearest_gap(&[&item], &[&scene]), 0.02);
        let report = crate::expect::report_parts("# expect item: gap scene 0", &[item, scene]).unwrap();
        assert_eq!(report.failed, 1);
        assert!(report.text.contains("measured 0.02 m"), "{}", report.text);
    }

    #[test]
    fn sparse_gap_matches_full_search_on_rotated_scattered_surfaces() {
        let surface = |n, scale: f64, offset: DVec3| {
            (0..n).map(|k| {
                let u = k as f64 * 2.39996;
                let p = DVec3::new(u.sin(), (3. * u).cos(), u.cos()) * scale + offset;
                let turn = DMat4::from_rotation_y(u) * DMat4::from_rotation_x(u * 0.3);
                [p, p + turn.transform_vector3(DVec3::X), p + turn.transform_vector3(DVec3::Z)]
            }).collect()
        };
        let mut scene = sheet("scene", DVec3::ZERO);
        scene.tris = surface(65, 3., DVec3::ZERO);
        for x in [-2.7, -1., 0., 0.35, 2.5, 8.] {
            let mut item = sheet("item", DVec3::ZERO);
            item.tris = surface(7, 0.2, DVec3::X * x);
            for (a, b) in [(&item, &scene), (&scene, &item)] {
                assert_eq!(super::nearest_gap(&[a], &[b]), super::closest(&a.tris, &b.tris).0);
            }
        }
    }

    #[test]
    #[ignore = "set REZE_GAP_SCENE to an absolute .rz path containing truck and body"]
    fn truck_body_gap_paired_timings() {
        use std::time::Instant;
        let file = std::env::var("REZE_GAP_SCENE").unwrap();
        let out = std::env::temp_dir().join(format!("reze-truck-gap-{}.glb", std::process::id()));
        let mut server = crate::Server::default();
        server.make(&json!({"file":file, "out":out, "picture":false})).unwrap();
        let all = parts(server.scene().unwrap());
        std::fs::remove_file(out).unwrap();
        let find = |name| all.iter().find(|p| p.name == name).unwrap();
        let (a, b) = (find("truck"), find("body"));
        let mut full = Vec::new();
        let mut sparse = Vec::new();
        for i in 0..=11 {
            let start = Instant::now();
            let expected = super::closest(&a.tris, &b.tris).0;
            let before = start.elapsed();
            let start = Instant::now();
            let actual = super::nearest_gap(&[a], &[b]);
            let after = start.elapsed();
            assert_eq!(actual.to_bits(), expected.to_bits());
            if i > 0 {
                full.push(before);
                sparse.push(after);
            }
        }
        full.sort_unstable();
        sparse.sort_unstable();
        eprintln!("{} x {} triangles, median full {:?}, bounded {:?}", a.tris.len(), b.tris.len(), full[5], sparse[5]);
    }

    #[test]
    fn wildcard_gap_does_not_mistake_box_contact_for_surface_contact() {
        let a = sheet("a", DVec3::ZERO);
        let b = sheet("b", DVec3::new(0.8, 0.8, 0.0));
        let mut empty = sheet("empty", DVec3::ZERO);
        empty.tris.clear();
        assert!(super::nearest_gap(&[&a], &[&b, &empty]) > 0.4);
        assert_eq!(super::nearest_gap(&[&a], &[&a, &empty]), f64::INFINITY);
        assert_eq!(super::nearest_gap(&[&a], &[&a]), f64::INFINITY);

        for dz in [0.125, 0.127, 0.0] {
            let c = sheet("c", DVec3::Z * dz);
            let d = sheet("d", -DVec3::Z * dz);
            let left = [&a, &empty];
            let right = [&b, &c, &a, &d];
            assert_eq!(super::nearest_gap(&left, &right), dz);
            assert_eq!(super::nearest_gap(&right, &left), exhaustive_gap(&right, &left));
            assert_eq!(super::nearest_gap(&right, &right), exhaustive_gap(&right, &right));
        }
    }

    #[test]
    fn reflected_instances_still_contain_their_interior() {
        use super::{clearance, nearest, Relation};
        for (parent_x, child_x) in [(-2., 1.), (2., -1.), (-2., -1.)] {
            let mut store = SceneStore::new();
            add_shared_box(&mut store);
            add_node(&mut store, "frame", None, [0.; 3], [0.; 3], [parent_x, 0.75, 1.], None);
            add_node(&mut store, "body", Some("frame"), [0.; 3], [0.; 3], [child_x, 1., 1.], Some("shared_box"));
            add_node(&mut store, "pin", None, [0.; 3], [0.; 3], [0.25; 3], Some("shared_box"));
            for overlap in [false, true] {
                if overlap {
                    // Two overlapping copies of opposite handedness must not cancel.
                    add_node(&mut store, "body_copy", Some("body"), [0.; 3], [0.; 3], [-1., 1., 1.], Some("shared_box"));
                }
                let at = super::measure(&store, &json!({"at":[0,0,0]})).unwrap();
                let gap = super::measure(&store, &json!({"gap":["pin","body"]})).unwrap();
                assert!(at.contains("body: inside"), "{at}");
                assert!(gap.contains("pin is inside body, 0.25 m"), "{gap}");
                let all = parts(&store);
                let [body, pin] = &all[..] else { panic!("expected two owners") };
                assert!(nearest(&all, DVec3::X * 3.).iter().all(|h| !h.inside));
                let (d, _, _, relation) = clearance(pin, body, &mut None);
                assert!(matches!(relation, Relation::FirstInside));
                assert_eq!(d, 0.25);
                let (d, _, _, relation) = clearance(body, pin, &mut None);
                assert!(matches!(relation, Relation::SecondInside));
                assert_eq!(d, 0.25);
            }
        }
    }

    #[test]
    fn wildcard_gap_matches_exhaustive_transformed_instances() {
        let mut store = SceneStore::new();
        add_shared_box(&mut store);
        for (i, x) in [0.0, 2.5, 5.002, 5.5].into_iter().enumerate() {
            add_node(&mut store, &format!("wheel{i}"), None, [0.0; 3], [x, 0.0, 0.0],
                [-2.0, 0.75, 1.0], Some("shared_box"));
        }
        let parts = parts(&store);
        let all: Vec<_> = parts.iter().collect();
        assert_eq!(all.len(), 4);
        for n in 1..=all.len() {
            for m in 0..all.len() {
                let (a, b) = (&all[..n], &all[m..]);
                assert_eq!(super::nearest_gap(a, b), exhaustive_gap(a, b));
            }
        }
        let report = crate::expect::report_parts("# expect wheel*: gap wheel* 0mm\n# expect wheel0: gap wheel* 50cm", &parts).unwrap();
        assert_eq!(report.failed, 0, "{}", report.text);
    }

    #[test]
    #[ignore = "paired timings for exact wildcard gap expectations"]
    fn wildcard_gap_paired_timings() {
        let row = |prefix: &str, z: f64| {
            (0..128).map(|i| sheet(&format!("{prefix}{i}"), DVec3::new(i as f64 * 2.0, 0.0, z))).collect::<Vec<_>>()
        };
        let a = row("a", 0.0);
        let b = row("b", 0.125);
        timed("two aligned rows", &a, &b);
        // Worst case: every box overlaps but the triangular surfaces stay apart.
        let dense = |prefix: &str, shift| {
            (0..128).map(|i| sheet(&format!("{prefix}{i}"), shift)).collect::<Vec<_>>()
        };
        timed("all boxes overlap", &dense("a", DVec3::ZERO), &dense("b", DVec3::new(0.8, 0.8, 0.0)));
    }

    fn timed(label: &str, a: &[Part], b: &[Part]) {
        use std::time::Instant;
        let (left, right) = (a.iter().collect::<Vec<_>>(), b.iter().rev().collect::<Vec<_>>());
        let mut old = Vec::new();
        let mut new = Vec::new();
        for i in 0..=20 {
            let start = Instant::now();
            let expected = exhaustive_gap(&left, &right);
            let before = start.elapsed();
            let start = Instant::now();
            let actual = super::nearest_gap(&left, &right);
            let after = start.elapsed();
            assert_eq!(actual, expected);
            if i != 0 {
                old.push(before);
                new.push(after);
            }
        }
        old.sort_unstable();
        new.sort_unstable();
        eprintln!("{label}, 128 x 128 sheets, p50/p95: exhaustive {:?}/{:?}, bounded {:?}/{:?}", old[9], old[18], new[9], new[18]);
    }

    #[test]
    fn built_bounds_match_direct_measurements_with_shared_meshes_and_aliases() {
        let mut store = flow_fixture();
        for dz in [0., 0.002] {
            let arm = store.state.nodes.get_mut("arm").unwrap();
            arm.scale = [-2., 0.5, 1.];
            arm.rotation = [0., 0., 0.6, 0.8];
            arm.translation[2] = dz;
            let shapes = crate::changes::shapes(&store);
            for name in ["arm", "body", "shared_box", "arm_copy", "missing_parent", "absent"] {
                let args = json!({"part": name});
                assert_eq!(super::measure_built(&store, &args, Some(&shapes)), super::measure(&store, &args));
                assert_eq!(
                    super::focus_for_look(&store, name, Some(&shapes)),
                    super::focus_for_look(&store, name, None),
                );
            }
            use super::batch::{answer, Query::Part};
            let queries = [Part("body"), Part("arm"), Part("missing_parent"), Part("arm")];
            assert_eq!(answer(&store, &queries, Some(&shapes)).unwrap(), answer(&store, &queries, None).unwrap());
            let unknown = [Part("body"), Part("shared_box")];
            assert_eq!(answer(&store, &unknown, Some(&shapes)).unwrap_err(), answer(&store, &unknown, None).unwrap_err());
        }
    }

    #[test]
    #[ignore = "paired timings for named measurements on ten 100k-triangle instances"]
    fn built_bounds_paired_timings() {
        use std::{hint::black_box, time::Instant};
        fn compare<T: PartialEq>(name: &str, run: impl Fn(bool) -> T) {
            assert!(run(false) == run(true));
            let mut samples = [Vec::new(), Vec::new()];
            for i in 0..21 {
                for cached in [i % 2 == 0, i % 2 != 0] {
                    let start = Instant::now();
                    black_box(run(cached));
                    samples[cached as usize].push(start.elapsed());
                }
            }
            for (i, mut times) in samples.into_iter().enumerate() {
                times.sort();
                eprintln!("{name}, cached={}, p50 {:?}, p95 {:?}", i == 1, times[10], times[19]);
            }
        }
        let mut store = SceneStore::new();
        add_shared_box(&mut store);
        let mut positions = Vec::with_capacity(300_000);
        let mut indices = Vec::with_capacity(100_000);
        for i in 0..100_000 {
            let x = 2. * (i % 400) as f32;
            let y = 2. * (i / 400) as f32;
            positions.extend([[x, y, 0.], [x + 1., y, 0.], [x, y + 1., 0.]]);
            indices.push([3 * i, 3 * i + 1, 3 * i + 2]);
        }
        shared_triangle(&mut store, positions);
        let mesh = store.state.meshes.get_mut("shared_box").unwrap();
        std::sync::Arc::make_mut(&mut mesh.data).indices = indices;
        mesh.data.validate().unwrap();
        for i in 0..10 {
            let name = format!("grid{i}");
            add_node(&mut store, &name, None, [0.; 3], [0., 0., i as f64 * 0.125], [1.; 3], Some("shared_box"));
        }
        let shapes = crate::changes::shapes(&store);
        let args = json!({"part": "grid1"});
        let queries = [super::batch::Query::Part("grid0"), super::batch::Query::Part("grid1")];
        compare("part", |c| super::measure_built(&store, &args, c.then_some(&shapes)).unwrap());
        compare("focus", |c| super::focus_for_look(&store, "grid1", c.then_some(&shapes)).unwrap());
        compare("batch", |c| super::batch::answer(&store, &queries, c.then_some(&shapes)).unwrap());
        compare("shape index, separate vertices", |stream| {
            if stream {
                crate::changes::shapes(&store)
            } else {
                crate::changes::shapes_from_parts(&super::parts(&store))
            }
        });
        let mesh = store.state.meshes.get_mut("shared_box").unwrap();
        let data = std::sync::Arc::make_mut(&mut mesh.data);
        data.positions = (0..=200).flat_map(|y| {
            (0..=250).map(move |x| [x as f32, y as f32, 0.])
        }).collect();
        data.indices.clear();
        for y in 0..200 {
            for x in 0..250 {
                let a = y * 251 + x;
                let b = a + 251;
                data.indices.extend([[a, a + 1, b], [b, a + 1, b + 1]]);
            }
        }
        data.normals.resize(data.positions.len(), [0., 0., 1.]);
        data.uvs.resize(data.positions.len(), [0.; 2]);
        data.validate().unwrap();
        compare("shape index, shared vertices", |stream| {
            if stream {
                crate::changes::shapes(&store)
            } else {
                crate::changes::shapes_from_parts(&super::parts(&store))
            }
        });
    }

    #[test]
    fn streamed_changes_keep_the_same_bits_as_expanded_world_triangles() {
        let mut store = flow_fixture();
        let a = store.state.nodes.get_mut("arm_copy").unwrap();
        a.rotation = [0., 0., 0.6, 0.8];
        a.scale = [-1., 0.125, 2.];
        add_node(&mut store, "arm_more", Some("arm"), [0.; 3], [1.; 3], [-1., 1., 1.], Some("shared_box"));
        let check = |store: &SceneStore| {
            let expanded = super::parts(store);
            let reference = crate::changes::shapes_from_parts(&expanded);
            let streamed = crate::changes::shapes(store);
            assert_eq!(crate::changes::keep(&reference), crate::changes::keep(&streamed));
            let names = expanded.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");
            assert_eq!(super::shape_summary(&streamed), (super::size_text(&expanded), names));
        };
        check(&store);
        // The unused point must not affect either side of the hash-buffer cutoff.
        shared_triangle(&mut store, vec![[0.; 3], [3., 0., 0.], [0., 2., 0.], [1e9; 3]]);
        for count in [1, 63, 64, 65, 0] {
            let data = std::sync::Arc::make_mut(&mut store.state.meshes.get_mut("shared_box").unwrap().data);
            data.indices = vec![[0, 1, 2]; count];
            data.validate().unwrap();
            check(&store);
        }
        check(&SceneStore::new());
    }

    fn flow_fixture() -> SceneStore {
        let mut store = SceneStore::new();
        add_shared_box(&mut store);
        add_node(
            &mut store,
            "body",
            None,
            [1.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [2.0, 1.0, 1.0],
            Some("shared_box"),
        );
        add_node(&mut store, "arm", Some("body"), [0.0; 3], [0.0, 2.0, 0.0], [1.0; 3], None);
        add_node(
            &mut store,
            "arm_node",
            Some("arm"),
            [0.0; 3],
            [1.0, 0.0, 0.0],
            [1.0; 3],
            Some("shared_box"),
        );
        add_node(
            &mut store,
            "arm_copy",
            Some("arm"),
            [0.0; 3],
            [-1.0, 0.0, 0.0],
            [1.0; 3],
            Some("shared_box"),
        );
        add_node(
            &mut store,
            "ghost",
            None,
            [0.0; 3],
            [0.0; 3],
            [1.0; 3],
            Some("missing_mesh"),
        );
        add_node(
            &mut store,
            "orphan_node",
            Some("missing_parent"),
            [0.0; 3],
            [2.0, 0.0, 0.0],
            [1.0; 3],
            Some("shared_box"),
        );
        for i in 0..66 {
            let id = format!("chain_{i}");
            let parent = (i > 0).then(|| format!("chain_{}", i - 1));
            add_node(
                &mut store,
                &id,
                parent.as_deref(),
                [0.0; 3],
                [1.0, 0.0, 0.0],
                [1.0; 3],
                None,
            );
        }
        add_node(
            &mut store,
            "leaf_node",
            Some("chain_65"),
            [0.0; 3],
            [0.0; 3],
            [1.0; 3],
            Some("shared_box"),
        );
        store
    }

    #[test]
    fn flow_parts_matches_reference_for_instances_transforms_missing_parents_and_deep_chains() {
        let store = flow_fixture();
        assert!(store.state.nodes.iter().all(|(key, node)| key == &node.id));
        assert!(store.state.meshes.iter().all(|(key, mesh)| key == &mesh.id));

        let actual = parts(&store);
        let expected = parts_reference(&store);
        assert_same_parts(&actual, &expected);
        assert_eq!(
            actual.iter().map(|part| part.name.as_str()).collect::<Vec<_>>(),
            vec!["body", "arm", "chain_65", "missing_parent"]
        );
        // All 66 parents translate one metre. The leaf adds no translation
        // and must have the same world centre as its owner's pivot.
        let leaf = actual.iter().find(|p| p.name == "chain_65").unwrap();
        assert_eq!(leaf.pivot, 66.0 * DVec3::X);
        let bounds = super::Aabb::of(&leaf.tris);
        assert_eq!((bounds.lo.x, bounds.hi.x), (65.5, 66.5));
        assert_eq!(super::extent_text(&store).0, "65 3 1");
    }

    fn summary_reference(parts: &[Part]) -> String {
        let b = super::whole(parts);
        let mut out = vec![format!(
            "whole: size {}; from {} to {}",
            super::box_size(b),
            super::point(b.lo),
            super::point(b.hi)
        )];
        out.extend(parts.iter().take(40).map(super::describe));
        out.join("\n")
    }

    fn shared_triangle(store: &mut SceneStore, positions: Vec<[f32; 3]>) {
        let mesh = store.state.meshes.get_mut("shared_box").unwrap();
        mesh.closed = false;
        mesh.data = std::sync::Arc::new(reze_types::MeshData {
            normals: vec![[0., 0., 1.]; positions.len()],
            uvs: vec![[0., 0.]; positions.len()],
            positions,
            indices: vec![[0, 1, 2]],
            ..Default::default()
        });
        mesh.data.validate().unwrap();
    }

    #[test]
    fn scene_summary_matches_expanded_parts_across_the_display_limit() {
        let check = |store: &SceneStore| {
            let report = super::measure(store, &json!({})).unwrap();
            assert_eq!(report, summary_reference(&parts_reference(store)));
            report
        };
        check(&SceneStore::new());
        let mut store = flow_fixture();
        check(&store);
        let copy = store.state.nodes.get_mut("arm_copy").unwrap();
        copy.rotation = [0.0, 0.0, 0.6, 0.8];
        copy.scale = [-2.0, 0.25, 1.0];
        shared_triangle(&mut store, vec![[0.; 3], [3., 0., 0.], [0., 2., 0.], [1e6; 3]]);
        check(&store);
        for i in 0..45 {
            add_node(&mut store, &format!("x{i:03}"), None, [0.; 3], [i as f64, 0., 0.], [-2., 1., 1.], Some("shared_box"));
        }
        // The first of these late children displaces a part. The second
        // contributes another triangle to the last part still displayed.
        for (id, parent) in [("za_node", "aardvark"), ("zb_node", "x034")] {
            add_node(&mut store, id, Some(parent), [0.; 3], [0., 5., 0.], [1.; 3], Some("shared_box"));
        }
        add_node(&mut store, "zz_hidden", None, [0.; 3], [10000., 0., 0.], [1.; 3], Some("shared_box"));
        let report = check(&store);
        assert_eq!(report.lines().count(), 41);
        assert!(report.lines().next().unwrap().contains("10003"));
        assert!(report.lines().nth(1).unwrap().starts_with("body:"));
        assert!(report.lines().nth(2).unwrap().starts_with("aardvark:"));
        let last = report.lines().last().unwrap();
        assert!(last.starts_with("x034:") && last.ends_with("2 triangles"), "{last}");
    }

    #[test]
    fn scene_summary_uses_indexed_points_for_even_a_small_rotation() {
        let mut store = SceneStore::new();
        add_shared_box(&mut store);
        let second = json!({
            "op": "create_mesh", "id": "other",
            "recipe": { "op": "box", "w": 2., "h": 3., "d": 4. }
        });
        assert!(store.apply_raw_expr_json(second, None, None).ok);
        add_node(&mut store, "first", None, [0.; 3], [0.; 3], [1.; 3], Some("shared_box"));
        add_node(&mut store, "middle", None, [0.; 3], [0.; 3], [1.; 3], Some("other"));
        add_node(&mut store, "tip", None, [0.; 3], [0.; 3], [1.; 3], Some("shared_box"));
        shared_triangle(&mut store, vec![[0.; 3], [3e11, 0., 0.], [0., 2e11, 0.]]);
        assert_eq!(super::scene_summary(&store, false), summary_reference(&parts_reference(&store)));
        store.state.nodes.get_mut("tip").unwrap().rotation = [0., 0., 2e-13, 1.];
        assert_eq!(super::scene_summary(&store, false), summary_reference(&parts_reference(&store)));
        let data = std::sync::Arc::make_mut(&mut store.state.meshes.get_mut("shared_box").unwrap().data);
        data.indices.clear();
        assert_eq!(super::scene_summary(&store, false), summary_reference(&parts_reference(&store)));
    }

    #[test]
    fn named_zoom_and_measure_match_world_triangles_and_aliases() {
        let mut store = flow_fixture();
        let mesh = store.state.meshes.get_mut("shared_box").unwrap();
        mesh.material_id = Some("oak".into());
        // A distant unreferenced vertex must not move the camera.
        std::sync::Arc::make_mut(&mut mesh.data).positions.push([1e6; 3]);
        let copy = store.state.nodes.get_mut("arm_copy").unwrap();
        copy.material_override = Some("body".into()); // the real part wins
        copy.rotation = [0.0, 0.0, 0.6, 0.8];
        copy.scale = [-2.0, 1.0, 1.0];
        store.state.nodes.get_mut("arm_node").unwrap().material_override = Some("glass".into());

        let check = |part: &Part, exact: bool| {
            let name = part.name.as_str();
            let b = super::Aabb::of(&part.tris);
            let center = ((b.lo + b.hi) / 2.0).as_vec3().to_array();
            let radius = ((b.hi - b.lo).length() / 2.0) as f32 * 1.1;
            assert_eq!(super::focus_for_look(&store, name, None), Ok(((center, radius), exact)), "{name}");
            assert_eq!(super::focus(&store, name), Ok((center, radius)), "{name}");
            assert_eq!(super::is_part(&store, name), exact, "{name}");
            assert_eq!(super::measure(&store, &json!({"part": name})), Ok(super::describe(part)));
            assert_same_parts(&[super::named_part(&store, name).unwrap()], std::slice::from_ref(part));
        };
        let all = parts_reference(&store);
        for part in &all {
            check(part, true);
        }
        // Build alias expectations directly from known nodes in scene order.
        let alias = |name: &str, nodes: &[&str]| {
            let first = &store.state.nodes[nodes[0]];
            let pivot = super::world(&store, &first.id).transform_point3(DVec3::from(first.pivot));
            let mut tris = Vec::new();
            for &id in nodes {
                let m = super::world(&store, id);
                let data = &store.state.meshes["shared_box"].data;
                let point = |i: u32| m.transform_point3(DVec3::from(data.positions[i as usize].map(f64::from)));
                tris.extend(data.indices.iter().map(|&[a, b, c]| {
                    // arm_copy is the only mirrored placement in this fixture.
                    if id == "arm_copy" { [a, c, b] } else { [a, b, c] }.map(point)
                }));
            }
            Part { name: name.to_owned(), pivot, tris }
        };
        check(&alias("arm_copy", &["arm_copy"]), false);
        check(&alias("oak", &["body", "leaf_node", "orphan_node"]), false);
        check(&alias("shared_box", &["arm_copy", "arm_node", "body", "leaf_node", "orphan_node"]), false);
        let glass = alias("glass", &["arm_node"]);
        check(&glass, false);
        let gap = super::measure(&store, &json!({"gap": ["body", "glass"]})).unwrap();
        assert!(gap.starts_with("body - glass: "), "{gap}");
        assert!(!super::is_part(&store, "ghost"));
        let error = "there is no part 'armm'; did you mean 'arm'? (have: body, arm, chain_65, missing_parent)";
        assert_eq!(super::focus(&store, "armm").unwrap_err(), error);
        assert_eq!(super::measure(&store, &json!({"part": "armm"})).unwrap_err(), error);
    }

    #[test]
    #[ignore = "manual paired old vs optimized parts benchmark"]
    fn flow_parts_paired_benchmark_many_instances() {
        let mut store = SceneStore::new();
        add_shared_box(&mut store);
        for i in 0..1_024 {
            let id = format!("instance_{i:04}");
            add_node(
                &mut store,
                &id,
                None,
                [0.0; 3],
                [i as f64 * 0.002, 0.0, 0.0],
                [1.0; 3],
                Some("shared_box"),
            );
        }

        let old_start = std::time::Instant::now();
        let old = parts_reference(&store);
        let old_elapsed = old_start.elapsed();
        let new_start = std::time::Instant::now();
        let new = parts(&store);
        let new_elapsed = new_start.elapsed();
        assert_same_parts(&new, &old);
        eprintln!(
            "flow parts paired benchmark: {} instances; old={old_elapsed:?}; optimized={new_elapsed:?}",
            new.len()
        );

        // Same two expansions as look(part) before selecting by node metadata.
        let name = "instance_1023";
        let old_start = std::time::Instant::now();
        let bounds = {
            let all = parts(&store);
            super::Aabb::of(&all.iter().find(|p| p.name == name).unwrap().tris)
        };
        let exact = parts(&store).iter().any(|p| p.name == name);
        let center = ((bounds.lo + bounds.hi) / 2.0).as_vec3().to_array();
        let radius = ((bounds.hi - bounds.lo).length() / 2.0) as f32 * 1.1;
        let old_elapsed = old_start.elapsed();
        let new_start = std::time::Instant::now();
        let zoom = super::focus_for_look(&store, name, None).unwrap();
        let new_elapsed = new_start.elapsed();
        assert_eq!(zoom, ((center, radius), exact));
        eprintln!("look(part) CPU focus: old={old_elapsed:?}; selected={new_elapsed:?}");

        let old_start = std::time::Instant::now();
        let expanded = summary_reference(&parts(&store));
        let old_elapsed = old_start.elapsed();
        let new_start = std::time::Instant::now();
        let summary = super::scene_summary(&store, false);
        let new_elapsed = new_start.elapsed();
        assert_eq!(summary, expanded);
        eprintln!("measure whole scene: expanded={old_elapsed:?}; streamed={new_elapsed:?}");
    }
}
