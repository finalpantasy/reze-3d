//! C1-C10. Every failure says what was measured, what was allowed and where.

use crate::mesh::{Aabb, Mesh};
use crate::model::{Clip, Model, Path};
use crate::spec::{expand, expand_all, RotationMotionRule, Spec};
use glam::{DMat3, DMat4, DQuat, DVec3};
use rayon::prelude::*;
use serde::Serialize;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

#[derive(Serialize, Clone)]
pub struct Fail {
    pub check: String,
    pub measured: String,
    pub allowed: String,
    pub at: String,
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FAIL {}: measured {}, allowed {}, at {}", self.check, self.measured, self.allowed, self.at)
    }
}

#[derive(Default)]
pub struct Report {
    pub fails: Vec<Fail>,
}

impl Report {
    pub fn fail(&mut self, check: &str, measured: impl Into<String>, allowed: impl Into<String>, at: impl Into<String>) {
        self.fails.push(Fail { check: check.into(), measured: measured.into(), allowed: allowed.into(), at: at.into() });
    }
}

pub struct Ctx<'a> {
    pub m: &'a Model,
    pub spec: &'a Spec,
    /// Part name (or own node name for other geometry) to its mesh nodes.
    pub parts: BTreeMap<String, Vec<usize>>,
    pub rest: Vec<DMat4>,
    pub rest_mesh: BTreeMap<String, Mesh>,
}

pub fn axis(a: &str) -> usize {
    match a {
        "x" => 0,
        "y" => 1,
        _ => 2,
    }
}

impl<'a> Ctx<'a> {
    pub fn new(m: &'a Model, spec: &'a Spec) -> Self {
        let named: BTreeSet<String> = expand_all(&spec.parts).into_iter().chain(spec.uncounted.iter().cloned()).collect();
        let mut parts: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for &i in &m.order {
            if m.nodes[i].mesh.is_none() {
                continue;
            }
            let mut p = Some(i);
            while let Some(n) = p.filter(|&n| !named.contains(&m.nodes[n].name)) {
                p = m.nodes[n].parent;
            }
            parts.entry(m.nodes[p.unwrap_or(i)].name.clone()).or_default().push(i);
        }
        let mut c = Ctx { m, spec, parts, rest: m.pose(None, 0.0), rest_mesh: BTreeMap::new() };
        let names: Vec<&String> = c.parts.keys().collect();
        let meshes: Vec<(String, Mesh)> = names.par_iter().map(|n| ((*n).clone(), c.mesh(n, &c.rest))).collect();
        c.rest_mesh = meshes.into_iter().collect();
        c
    }

    /// A part under a pose, reusing the rest mesh's tree.
    pub fn posed(&self, part: &str, world: &[DMat4]) -> Mesh {
        self.rest_mesh[part].moved(self.posed_vertices(part, world))
    }

    // A loop seam compares every vertex in declaration order, even unused ones.
    fn posed_vertices(&self, part: &str, world: &[DMat4]) -> Vec<DVec3> {
        let mut v = Vec::new();
        for &n in self.parts.get(part).into_iter().flatten() {
            for prim in &self.m.meshes[self.m.nodes[n].mesh.unwrap()] {
                v.extend(self.m.world_positions(n, prim, world));
            }
        }
        v
    }

    // Match Mesh::bb on indexed triangles, including an empty mesh, without building a tree.
    fn posed_bounds(&self, part: &str, world: &[DMat4]) -> Aabb {
        let mut bb = Aabb::EMPTY;
        for &n in self.parts.get(part).into_iter().flatten() {
            let mirrored = self.m.nodes[n].skin.is_none() && world[n].determinant() < 0.0;
            for prim in &self.m.meshes[self.m.nodes[n].mesh.unwrap()] {
                let v = self.m.world_positions(n, prim, world);
                for &tri in &prim.tris {
                    let tri = if mirrored { [tri[0], tri[2], tri[1]] } else { tri };
                    let mut bounds = Aabb::EMPTY;
                    for i in tri {
                        bounds.add(v[i as usize]);
                    }
                    bb.union(&bounds);
                }
            }
        }
        bb
    }

    /// World triangles of a part under a pose.
    pub fn mesh(&self, part: &str, world: &[DMat4]) -> Mesh {
        let (mut v, mut t) = (Vec::new(), Vec::new());
        for &n in self.parts.get(part).into_iter().flatten() {
            let mirrored = self.m.nodes[n].skin.is_none() && world[n].determinant() < 0.0;
            for prim in &self.m.meshes[self.m.nodes[n].mesh.unwrap()] {
                let base = v.len() as u32;
                v.extend(self.m.world_positions(n, prim, world));
                t.extend(prim.tris.iter().map(|tri| {
                    let tri = tri.map(|i| i + base);
                    if mirrored { [tri[0], tri[2], tri[1]] } else { tri }
                }));
            }
        }
        Mesh::new(v, t)
    }

    pub fn bb(&self, part: &str) -> Option<Aabb> {
        self.rest_mesh.get(part).filter(|m| !m.t.is_empty()).map(|m| m.bb())
    }

    pub fn whole(&self) -> Aabb {
        let mut b = Aabb::EMPTY;
        self.rest_mesh.iter().filter(|(n, m)| !m.t.is_empty() && !self.spec.uncounted.contains(n)).for_each(|(_, m)| b.union(&m.bb()));
        b
    }

    /// The node with this name, preferring the one that holds geometry.
    pub fn node(&self, name: &str) -> Option<usize> {
        self.m.order.iter().copied().find(|&i| self.m.nodes[i].name == name)
    }

    /// Keyframe times plus `n` even steps.
    pub fn times(&self, clip: &Clip, n: usize) -> Vec<f64> {
        let mut t: Vec<f64> = (0..=n).map(|i| clip.duration * i as f64 / n as f64).collect();
        t.extend(clip.channels.iter().flat_map(|c| c.times.iter().copied()).filter(|&k| k >= 0.0));
        t.sort_by(f64::total_cmp);
        t.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
        t
    }
}

fn c1(c: &Ctx, r: &mut Report) {
    for p in &c.m.problems {
        r.fail("C1", p[0].clone(), p[1].clone(), p[2].clone());
    }
    for (name, mesh) in &c.rest_mesh {
        let at = format!("part {name}");
        let bad = mesh.v.iter().filter(|p| !p.is_finite()).count();
        if bad > 0 {
            r.fail("C1", format!("{bad} NaN or infinite vertices"), "0", at.clone());
            continue;
        }
        let zero: Vec<u32> = (0..mesh.t.len() as u32)
            .filter(|&i| {
                let [a, b, d] = mesh.tri(i);
                (b - a).cross(d - a).length() < 2e-11
            })
            .collect();
        if let Some(&i) = zero.first() {
            r.fail("C1", format!("{} zero-area triangles", zero.len()), "0", format!("{at} near {}", pt(mesh.tri(i)[0])));
        }
        // Flipped: two triangles running a shared edge the same way, or an inside-out shell.
        let mut edges: HashMap<(u32, u32), (u32, u32, DVec3)> = HashMap::new();
        for tri in &mesh.t {
            let w = tri.map(|i| mesh.weld()[i as usize]);
            if w[0] == w[1] || w[1] == w[2] || w[0] == w[2] {
                continue;
            }
            for k in 0..3 {
                let (a, b) = (w[k], w[(k + 1) % 3]);
                let e = edges.entry((a.min(b), a.max(b))).or_insert((0, 0, mesh.v[tri[k] as usize]));
                if a < b { e.0 += 1 } else { e.1 += 1 }
            }
        }
        let flipped: Vec<DVec3> = edges.values().filter(|e| e.0 + e.1 == 2 && e.0 != 1).map(|e| e.2).collect();
        if let Some(p) = flipped.iter().min_by(|a, b| a.to_array().partial_cmp(&b.to_array()).unwrap()) {
            r.fail("C1", format!("{} edges with flipped neighbor faces", flipped.len()), "0", format!("{at} near {}", pt(*p)));
        } else if mesh.closed() {
            let shells: Vec<(f64, Aabb)> = mesh
                .components()
                .iter()
                .map(|tris| {
                    let mut bb = Aabb::EMPTY;
                    let o = mesh.tri(tris[0])[0];
                    let vol: f64 = tris
                        .iter()
                        .map(|&i| {
                            let p = mesh.tri(i);
                            p.iter().for_each(|&q| bb.add(q));
                            (p[0] - o).dot((p[1] - o).cross(p[2] - o)) / 6.0
                        })
                        .sum();
                    (vol, bb)
                })
                .collect();
            for (i, (vol, bb)) in shells.iter().enumerate() {
                let inner = shells.iter().enumerate().any(|(j, (v, o))| j != i && *v > 0.0 && o.min.cmple(bb.min).all() && o.max.cmpge(bb.max).all());
                if *vol < -1e-10 && !inner {
                    r.fail("C1", format!("an inside-out shell ({:.1} cm3 negative volume)", -vol * 1e6), "outward faces", format!("{at} near {}", pt(bb.center())));
                }
            }
        }
    }
    // Faces wound against their own vertex normals.
    for (name, nodes) in &c.parts {
        let mut n_bad = 0;
        for &n in nodes {
            for p in &c.m.meshes[c.m.nodes[n].mesh.unwrap()] {
                if p.normals.len() != p.positions.len() {
                    continue;
                }
                n_bad += p
                    .tris
                    .iter()
                    .filter(|t| {
                        let [a, b, d] = t.map(|i| p.positions[i as usize]);
                        let face = (b - a).cross(d - a).normalize_or_zero();
                        t.iter().all(|&i| face.dot(p.normals[i as usize]) < -0.3)
                    })
                    .count();
            }
        }
        if n_bad > 0 {
            r.fail("C1", format!("{n_bad} faces wound against their normals"), "0", format!("part {name}"));
        }
    }
}

pub fn pt(p: DVec3) -> String {
    format!("({:.3}, {:.3}, {:.3})", p.x, p.y, p.z)
}

fn c2(c: &Ctx, r: &mut Report) {
    let bb = c.whole();
    let size = bb.size();
    let tol = c.spec.size_tol;
    for (k, n) in ["x (width)", "y (height)", "z (length)"].iter().enumerate() {
        let want = c.spec.size[k];
        if !((size[k] - want).abs() <= want * tol + 1e-7) {
            r.fail("C2", format!("size {n} {:.4} m", size[k]), format!("{:.4}..{:.4} m", want * (1.0 - tol), want * (1.0 + tol)), "whole model");
        }
    }
    let want_at = |k: usize| -> Option<(f64, f64, &str)> {
        match c.spec.origin.as_str() {
            "ground" if k == 1 => Some((bb.min.y, c.spec.size[1] * 0.01, "bottom")),
            "ground" | "center" => Some((bb.center()[k], c.spec.size[k] * 0.02, "box center")),
            _ => None,
        }
    };
    for k in 0..3 {
        if let Some((v, t, what)) = want_at(k) {
            if v.abs() > t {
                r.fail("C2", format!("{what} {} = {v:.4} m", ["x", "y", "z"][k]), format!("0 +/- {t:.4} m"), "model origin");
            }
        }
    }
}

fn c3(c: &Ctx, r: &mut Report) {
    for group in &c.spec.parts {
        let names = expand(group);
        for n in &names {
            let count = c.m.order.iter().filter(|&&i| c.m.nodes[i].name == *n).count();
            if count != 1 {
                r.fail("C3", format!("{count} nodes named {n}"), "exactly 1", format!("part {n}"));
            } else if c.bb(n).is_none() {
                r.fail("C3", "a node without triangles", "a mesh", format!("part {n}"));
            }
        }
        if let (Some(a), true) = (group.find('{'), group.contains("..")) {
            let prefix = &group[..a];
            for &i in &c.m.order {
                let name = &c.m.nodes[i].name;
                if name.strip_prefix(prefix).is_some_and(|rest| !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit())) && !names.contains(name) {
                    r.fail("C3", format!("an extra node {name}"), format!("only {group}"), format!("node {name}"));
                }
            }
        }
    }
}

/// Verified dimensions: complete bounded PNG decode; JPEG marker framing
/// retains its existing contract.
fn picture_size(b: &[u8]) -> Result<(u32, u32), String> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return reze_qa::geom::checked_png_dimensions(b);
    }
    if b.starts_with(&[0xff, 0xd8]) {
        return reze_qa::geom::jpeg_frame(b).map(|(w, h, _)| (w, h));
    }
    Err("not a PNG or JPEG".into())
}

fn c4(c: &Ctx, r: &mut Report) {
    let mut per: Vec<(usize, &str)> = c
        .parts
        .iter()
        .filter(|(n, _)| !c.spec.uncounted.contains(n))
        .map(|(n, _)| (c.rest_mesh[n].t.len(), n.as_str()))
        .collect();
    per.sort_by(|a, b| b.cmp(a));
    let total: usize = per.iter().map(|p| p.0).sum();
    if total > c.spec.triangles {
        let top = per.first().map_or(String::new(), |p| format!("largest part {} with {}", p.1, p.0));
        r.fail("C4", format!("{total} triangles"), format!("at most {}", c.spec.triangles), top);
    }
    let image_of = |t: &usize| c.m.textures.get(*t).copied().flatten();
    let free: BTreeSet<usize> = if c.spec.maps_free {
        let color: BTreeSet<usize> = c.m.materials.iter().filter_map(|m| m.base_texture.as_ref().and_then(image_of)).collect();
        c.m.materials.iter().flat_map(|m| m.map_textures.iter().filter_map(image_of)).filter(|i| !color.contains(i)).collect()
    } else {
        BTreeSet::new()
    };
    let counted = c.m.images.len() - free.len();
    if counted > c.spec.image_sizes.len() {
        r.fail("C4", format!("{counted} images"), format!("at most {}", c.spec.image_sizes.len()), "image list");
    }
    let mut sizes = Vec::new();
    for (i, img) in c.m.images.iter().enumerate() {
        let at = format!("image {i}");
        let (w, h) = match img.as_ref().map_err(String::clone).and_then(|b| picture_size(b)) {
            Ok(size) => size,
            Err(why) => {
                r.fail("C4", why, "an embedded PNG or JPEG", at);
                continue;
            }
        };
        if w != h || !w.is_power_of_two() {
            r.fail("C4", format!("{w} x {h} px"), "square, power of two", at.clone());
        }
        if free.contains(&i) {
            let max = c.spec.image_sizes.iter().copied().max().unwrap_or(0);
            if w.max(h) > max {
                r.fail("C4", format!("{} px map", w.max(h)), format!("at most {max} px"), at);
            }
        } else {
            sizes.push((w.max(h), i));
        }
    }
    let mut budget = c.spec.image_sizes.clone();
    budget.sort_by(|a, b| b.cmp(a));
    sizes.sort_by(|a, b| b.cmp(a));
    for (k, &(px, i)) in sizes.iter().enumerate() {
        if let Some(&max) = budget.get(k) {
            if px > max {
                r.fail("C4", format!("{px} px image"), format!("at most {max} px"), format!("image {i}"));
            }
        }
    }
}

fn c5(c: &Ctx, r: &mut Report) {
    const GAP: f64 = 0.002;
    let loose = expand_all(&c.spec.loose);
    let list: Vec<(&String, &Mesh)> = c.rest_mesh.iter().filter(|(n, m)| !m.t.is_empty() && !c.spec.uncounted.contains(n)).collect();
    if list.len() < 2 {
        return;
    }
    let gaps: Vec<Option<(String, f64, String)>> = list
        .par_iter()
        .map(|&(name, mesh)| {
            if loose.contains(name) {
                return None;
            }
            let bb = mesh.bb();
            let mut others: Vec<(f64, &String, &Mesh)> = list.iter().filter(|(n, _)| *n != name).map(|&(n, m)| (bb.dist(&m.bb()), n, m)).collect();
            others.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut best = (f64::INFINITY, String::new(), DVec3::ZERO);
            for &(boxd, n, m) in &others {
                if boxd >= best.0 {
                    break;
                }
                let (d, p) = mesh.distance(m, GAP, best.0);
                if d <= GAP || (m.closed() && m.inside(mesh.v[0])) || (mesh.closed() && mesh.inside(m.v[0])) {
                    return None;
                }
                if d < best.0 {
                    best = (d, n.clone(), p);
                }
            }
            Some((name.clone(), best.0, format!("part {name} near {} (nearest is {})", pt(best.2), best.1)))
        })
        .collect();
    for (_, d, at) in gaps.into_iter().flatten() {
        r.fail("C5", format!("a gap of {:.1} mm", d * 1000.0), "at most 2.0 mm to another part", at);
    }
}

fn c6(c: &Ctx, r: &mut Report) {
    let mut seen = BTreeSet::new();
    for (name, nodes) in &c.parts {
        for &n in nodes {
            for p in &c.m.meshes[c.m.nodes[n].mesh.unwrap()] {
                let Some(mi) = p.material else { continue };
                let mat = &c.m.materials[mi];
                if mat.base_texture.is_none() {
                    continue;
                }
                let at = format!("part {name}, material {}", mat.name);
                if p.uvs.len() != p.positions.len() && seen.insert((mi, name, 0)) {
                    r.fail("C6", "a textured surface without UVs", "UVs on every textured surface", at.clone());
                }
                if !mat.normal_texture && seen.insert((mi, name, 1)) {
                    r.fail("C6", "no normal map", "a normal map on textured materials", at.clone());
                }
                if !mat.orm_texture && seen.insert((mi, name, 2)) {
                    r.fail("C6", "no ORM map (occlusion and metallic-roughness)", "both on textured materials", at);
                }
            }
        }
    }
}

/// Node that carries the motion of `node`: itself or the nearest ancestor with a channel of this kind.
pub fn mover(c: &Ctx, clip: &Clip, node: usize, path: Path) -> Option<usize> {
    let mut p = Some(node);
    while let Some(n) = p {
        if clip.channels.iter().any(|ch| ch.node == n && ch.path == path) {
            return Some(n);
        }
        p = c.m.nodes[n].parent;
    }
    None
}

/// (net turn, widest swing from the start, total turning off the axis) in degrees.
pub fn turning(c: &Ctx, clip: &Clip, node: usize, ax: Option<usize>) -> (f64, f64, f64) {
    let parent = c.m.nodes[node].parent.map_or(DQuat::IDENTITY, |p| c.rest[p].to_scale_rotation_translation().1);
    let times = c.times(clip, 256);
    let mut prev = c.m.local(node, Some(clip), times[0]).1;
    let (mut sum, mut peak, mut free) = (DVec3::ZERO, 0.0f64, 0.0f64);
    for &t in &times[1..] {
        let q = c.m.local(node, Some(clip), t).1;
        let mut d = q * prev.inverse();
        if d.w < 0.0 {
            d = -d;
        }
        let v = DVec3::new(d.x, d.y, d.z);
        if v.length() > 1e-9 {
            sum += parent * (v.normalize() * (2.0 * v.length().atan2(d.w)).to_degrees());
        }
        prev = q;
        let now = ax.map_or(sum.length(), |k| sum[k].abs());
        peak = peak.max(now);
        if let Some(k) = ax {
            let mut off = sum;
            off[k] = 0.0;
            free = free.max(off.length());
        }
    }
    (ax.map_or(sum.length(), |k| sum[k].abs()), peak, free)
}

/// World position of the node at each sample time.
pub fn track(c: &Ctx, clip: &Clip, node: usize, times: &[f64]) -> Vec<DVec3> {
    times.iter().map(|&t| c.m.pose(Some(clip), t)[node].w_axis.truncate()).collect()
}

/// Where a part (its box center) is at each time.
pub fn centers(c: &Ctx, clip: &Clip, part: &str, times: &[f64]) -> Vec<DVec3> {
    times.par_iter().map(|&t| c.posed_bounds(part, &c.m.pose(Some(clip), t)).center()).collect()
}

/// Extract a sampled relative orientation from an actual evaluated pose.
/// Translation and scale magnitude are not rotation. Do not guess at a
/// rotation from a singular, non-affine or sheared relative basis.
fn relative_rotation(part: DMat4, reference: DMat4) -> Result<(DQuat, bool), &'static str> {
    let affine = |m: DMat4| {
        m.is_finite()
            && m.x_axis.w.abs() <= 1e-9
            && m.y_axis.w.abs() <= 1e-9
            && m.z_axis.w.abs() <= 1e-9
            && (m.w_axis.w - 1.0).abs() <= 1e-9
    };
    if !affine(part) || !affine(reference) {
        return Err("non-finite or non-affine frame");
    }
    let det = reference.determinant();
    if !det.is_finite() || det == 0.0 {
        return Err("singular reference frame");
    }
    let rel = reference.inverse() * part;
    if !affine(rel) {
        return Err("invalid relative frame");
    }
    let mut axes = [rel.x_axis.truncate(), rel.y_axis.truncate(), rel.z_axis.truncate()];
    for axis in &mut axes {
        let len = axis.length();
        if !len.is_finite() || len <= 0.0 {
            return Err("singular relative frame");
        }
        *axis /= len;
    }
    const ORTHO_TOL: f64 = 1e-5;
    let [x, y, z] = axes;
    let handedness = x.cross(y).dot(z);
    if !handedness.is_finite()
        || x.dot(y).abs().max(x.dot(z).abs()).max(y.dot(z).abs()) > ORTHO_TOL
        || (handedness.abs() - 1.0).abs() > ORTHO_TOL
    {
        return Err("sheared or degenerate relative frame");
    }
    // The sign of a fixed reflection is not rotation. Normalize consistently
    // to a proper rotation, then refuse if handedness changes during the clip.
    let mirrored = handedness < 0.0;
    if mirrored {
        axes[0] = -axes[0];
    }
    let q = DQuat::from_mat3(&DMat3::from_cols(axes[0], axes[1], axes[2])).normalize();
    if !q.is_finite() || !q.is_normalized() {
        return Err("unreadable relative orientation");
    }
    Ok((q, mirrored))
}

#[cfg(test)]
mod sampled_relative_rotation_tests {
    use super::relative_rotation;
    use glam::{DMat4, DQuat, DVec3};

    fn trs(s: DVec3, q: DQuat, t: DVec3) -> DMat4 {
        DMat4::from_scale_rotation_translation(s, q, t)
    }

    #[test]
    fn relative_orientation_is_invariant_to_common_affine_and_scale_magnitude() {
        let common = trs(DVec3::new(2., 0.5, 3.), DQuat::from_rotation_y(0.2), DVec3::new(4., 5., 6.));
        let q = DQuat::from_rotation_z(0.7);
        let part = trs(DVec3::new(0.5, 2., 1.2), q, DVec3::new(1., -2., 3.));
        let (got, mirrored) = relative_rotation(common * part, common).unwrap();
        assert!(!mirrored);
        assert!((got.dot(q).abs() - 1.0).abs() < 1e-10);
        let changed = trs(DVec3::new(4., 1., 0.2), q, DVec3::new(2., 0., 1.));
        let (same, _) = relative_rotation(common * changed, common).unwrap();
        assert!((same.dot(got).abs() - 1.0).abs() < 1e-10);
    }

    #[test]
    fn relative_orientation_refuses_singular_or_sheared_basis_and_identifies_mirror() {
        let identity = DMat4::IDENTITY;
        let singular = trs(DVec3::new(0., 1., 1.), DQuat::IDENTITY, DVec3::ZERO);
        assert!(relative_rotation(identity, singular).is_err());
        assert!(relative_rotation(singular, identity).is_err());
        let scale = trs(DVec3::new(2., 1., 1.), DQuat::IDENTITY, DVec3::ZERO);
        let rotation = trs(DVec3::ONE, DQuat::from_rotation_z(0.7), DVec3::ZERO);
        assert!(relative_rotation(scale * rotation, identity).is_err());
        let mirror = trs(DVec3::new(-2., 1., 1.), DQuat::IDENTITY, DVec3::ZERO);
        let (q, mirrored) = relative_rotation(mirror, identity).unwrap();
        assert!(mirrored && q.dot(DQuat::IDENTITY).abs() > 1.0 - 1e-10);
    }
}

/// C7 nonstatic orientation proof: sample the actual part relative to its
/// reference, including inherited pivots. Shared assembly motion and constant
/// quaternion channels (including q/-q aliases) do not count.
fn rotating_parts(c: &Ctx, clip: &Clip, rules: &[RotationMotionRule], r: &mut Report) {
    if rules.is_empty() {
        return;
    }
    // This is only a numeric noise floor (~0.006 deg), not a prescribed
    // operational swing, rotation count, axis, or RPM.
    const ROT_EPS_RAD: f64 = 1e-4;
    struct Frame {
        node: usize,
        area: f64,
        first: Option<(DQuat, bool)>,
        peak: f64,
    }
    struct Sample {
        reference: usize,
        frames: Vec<Frame>,
        at: String,
        want: String,
        error: Option<String>,
    }
    let unique_part = |name: &str| {
        let mut nodes = c.m.order.iter().copied().filter(|&i| c.m.nodes[i].name == name);
        let node = nodes.next()?;
        (nodes.next().is_none() && c.bb(name).is_some()).then_some(node)
    };
    let rest_area = |n: usize| {
        let mut area = 0.0;
        if let Some(mesh) = c.m.nodes[n].mesh {
            let world = c.rest[n];
            for prim in &c.m.meshes[mesh] {
                for tri in &prim.tris {
                    let [a, b, d] = tri.map(|i| world.transform_point3(prim.positions[i as usize]));
                    // Twice the surface area; the factor is common to all nodes.
                    area += (b - a).cross(d - a).length();
                }
            }
        }
        area
    };
    let mut samples = Vec::new();
    for rule in rules {
        let at = format!("clip {}, node {} relative to {}", clip.name, rule.node, rule.relative_to);
        let want = "nonstatic sampled orientation of a largest-area rigid mesh frame relative to the named part";
        let (Some(node), Some(reference)) = (unique_part(&rule.node), unique_part(&rule.relative_to)) else {
            r.fail("C7", "missing or ambiguous part/reference geometry", want, at);
            continue;
        };
        if node == reference {
            r.fail("C7", "part is its own rotation reference", want, at);
            continue;
        }
        // A named part may be an empty wrapper around mesh children. Sample
        // actual rigid mesh frames, not just a wrapper that might rotate while
        // its geometry counter-rotates. Conversely, a child rotor can really
        // move without an animation on the named wrapper.
        let frames: Vec<Frame> = c.parts[&rule.node]
            .iter().copied()
            .filter(|&n| c.m.nodes[n].mesh.is_some_and(|m| c.m.meshes[m].iter().any(|p| !p.tris.is_empty())))
            .map(|node| Frame { node, area: rest_area(node), first: None, peak: 0.0 })
            .collect();
        if frames.is_empty() || frames.iter().any(|f| c.m.nodes[f.node].skin.is_some()) {
            r.fail("C7", "no unambiguous rigid mesh-frame orientation (skinning is not covered)", want, at);
            continue;
        }
        if frames.iter().any(|f| !f.area.is_finite()) || !frames.iter().any(|f| f.area > 0.0) {
            r.fail("C7", "no finite nonzero-area rotor geometry", want, at);
            continue;
        }
        samples.push(Sample {
            reference, frames, at, want: want.into(), error: None,
        });
    }
    if samples.is_empty() {
        return;
    }
    if !clip.duration.is_finite() || clip.duration <= 0.0 {
        for sample in samples {
            r.fail("C7", "invalid duration for sampled orientation", sample.want, sample.at);
        }
        return;
    }
    let times = c.times(clip, 256);
    if times.iter().any(|&t| !t.is_finite() || t < 0.0 || t > clip.duration + 1e-9) {
        for sample in samples {
            r.fail("C7", "invalid sample time for orientation", sample.want, sample.at);
        }
        return;
    }
    // Evaluate each pose once for all rules. Both regular samples and
    // keyframes matter; matching loop endpoints alone cannot prove motion.
    for t in times {
        let pose = c.m.pose(Some(clip), t);
        for sample in samples.iter_mut().filter(|s| s.error.is_none()) {
            for frame in &mut sample.frames {
                let name = &c.m.nodes[frame.node].name;
                match relative_rotation(pose[frame.node], pose[sample.reference]) {
                    Err(why) => sample.error = Some(format!("{why}, mesh node {name} at {t:.6} s")),
                    Ok((q, mirrored)) => {
                        if let Some((initial, initial_mirror)) = frame.first {
                            if mirrored != initial_mirror {
                                sample.error = Some(format!("relative frame changed handedness, mesh node {name} at {t:.6} s"));
                            } else {
                                // |dot| makes quaternion sign aliases equivalent.
                                let angle = 2.0 * initial.dot(q).abs().clamp(0.0, 1.0).acos();
                                frame.peak = frame.peak.max(angle);
                            }
                        } else {
                            frame.first = Some((q, mirrored));
                        }
                    }
                }
                if sample.error.is_some() {
                    break;
                }
            }
        }
    }
    for sample in samples {
        if let Some(why) = sample.error {
            r.fail("C7", why, sample.want, sample.at);
        } else {
            // Require evidence on a dominant mesh, rather than allow a tiny
            // animated decorative child to make a stationary fan pass.
            // No required percentage, angle or turn count is inferred.
            let largest = sample.frames.iter().map(|f| f.area).fold(0.0, f64::max);
            let peak = sample.frames.iter()
                .filter(|f| f.area >= largest * (1.0 - 1e-6)) // numeric ties
                .map(|f| f.peak).fold(0.0, f64::max);
            if !(peak > ROT_EPS_RAD) {
                let any = sample.frames.iter().any(|f| f.peak > ROT_EPS_RAD);
                let why = if any {
                    format!("only smaller mesh frames rotate; largest-area frame peak {:.6} deg", peak.to_degrees())
                } else {
                    format!("no sampled relative rotation (peak {:.6} deg)", peak.to_degrees())
                };
                r.fail("C7", why, sample.want, sample.at);
            }
        }
    }
}

fn c7(c: &Ctx, r: &mut Report) {
    for rule in &c.spec.clip {
        let Some(clip) = c.m.clip(&rule.name) else {
            let have: Vec<&str> = c.m.clips.iter().map(|x| x.name.as_str()).collect();
            r.fail("C7", format!("clips [{}]", have.join(", ")), format!("a clip named {}", rule.name), "animation list");
            continue;
        };
        if let Some(d) = rule.duration {
            if (clip.duration - d).abs() > d * 0.05 {
                r.fail("C7", format!("{:.3} s", clip.duration), format!("{d} s +/- 5%"), format!("clip {}", clip.name));
            }
        }
        rotating_parts(c, clip, &rule.rotate_nonstatic, r);
        for t in &rule.turn {
            for name in expand(&t.node) {
                let at = format!("clip {}, node {name}", clip.name);
                let ax = t.axis.as_deref().map(axis);
                let want = format!("{} deg +/- 5%{}", t.angle, t.axis.as_ref().map_or(String::new(), |a| format!(" about {a}")));
                let Some(n) = c.node(&name).and_then(|n| mover(c, clip, n, Path::Rotation)) else {
                    r.fail("C7", "no rotation", want, at);
                    continue;
                };
                let (net, peak, off) = turning(c, clip, n, ax);
                let got = if t.net { net } else { peak };
                if (got - t.angle).abs() > t.angle * 0.05 {
                    r.fail("C7", format!("{got:.1} deg"), want, at);
                } else if off > (t.angle * 0.05).max(2.0) {
                    r.fail("C7", format!("{off:.1} deg of turning off the axis"), format!("at most {:.1} deg", (t.angle * 0.05).max(2.0)), at);
                }
            }
        }
        for m in &rule.moves {
            for name in expand(&m.node) {
                let at = format!("clip {}, part {name}", clip.name);
                if c.bb(&name).is_none() && c.node(&name).is_none() {
                    r.fail("C7", "no such part", "a moving part", at);
                    continue;
                }
                let times = c.times(clip, 96);
                let pos: Vec<f64> = if c.bb(&name).is_some() {
                    centers(c, clip, &name, &times).iter().map(|p| p[axis(&m.axis)]).collect()
                } else {
                    track(c, clip, c.node(&name).unwrap(), &times).iter().map(|p| p[axis(&m.axis)]).collect()
                };
                let (lo, hi) = pos.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, &v| (a.0.min(v), a.1.max(v)));
                if (hi - lo - m.travel).abs() > m.travel * 0.05 {
                    r.fail("C7", format!("travel {:.4} m along {}", hi - lo, m.axis), format!("{} m +/- 5%", m.travel), at.clone());
                }
                if let Some(want) = m.cycles {
                    // Count rises through the middle, with hysteresis, around the loop.
                    let (mid, band) = ((lo + hi) * 0.5, (hi - lo) * 0.25);
                    let mut high = pos.iter().rev().find(|&&v| (v - mid).abs() > band).is_some_and(|&v| v > mid);
                    let mut n = 0;
                    for &v in &pos {
                        if !high && v > mid + band {
                            high = true;
                            n += 1;
                        } else if high && v < mid - band {
                            high = false;
                        }
                    }
                    if n != want {
                        r.fail("C7", format!("{n} back-and-forth cycles"), format!("{want}"), at);
                    }
                }
            }
        }
        if rule.looped {
            seam(c, clip, r);
        }
    }
}

fn seam(c: &Ctx, clip: &Clip, r: &mut Report) {
    let (a, b) = (c.m.pose(Some(clip), 0.0), c.m.pose(Some(clip), clip.duration));
    let at = |n: &str| format!("clip {} loop seam, {n}", clip.name);
    for &i in &c.m.order {
        let (_, qa, ta) = a[i].to_scale_rotation_translation();
        let (_, qb, tb) = b[i].to_scale_rotation_translation();
        let ang = qa.angle_between(qb).to_degrees();
        let ang = ang.min(360.0 - ang);
        if ang > 1.0 || ta.distance(tb) > 0.001 {
            r.fail("C7", format!("{ang:.2} deg and {:.2} mm between first and last pose", ta.distance(tb) * 1000.0), "under 1 deg and 1 mm", at(&format!("node {}", c.m.nodes[i].name)));
            return;
        }
    }
    for part in c.parts.keys() {
        let (va, vb) = (c.posed_vertices(part, &a), c.posed_vertices(part, &b));
        let worst = va.iter().zip(&vb).map(|(x, y)| x.distance(*y)).fold(0.0, f64::max);
        if worst > 0.001 {
            r.fail("C7", format!("a vertex {:.2} mm from its start", worst * 1000.0), "under 1 mm", at(&format!("part {part}")));
            return;
        }
    }
}

/// Does anything that carries this part move in the clip?
fn moves(c: &Ctx, clip: &Clip, part: &str) -> bool {
    let animated = |start: usize| {
        let mut p = Some(start);
        while let Some(n) = p {
            if clip.channels.iter().any(|ch| ch.node == n) {
                return true;
            }
            p = c.m.nodes[n].parent;
        }
        false
    };
    c.parts.get(part).into_iter().flatten().any(|&n| animated(n) || c.m.nodes[n].skin.is_some_and(|s| c.m.skins[s].joints.iter().any(|&j| animated(j))))
}

/// Most samples in a sweep stay far apart. Keep all vertices for the motion
/// bound, but only refit a triangle tree for an exact distance or overlap.
struct SweepPart<'a> {
    rest: &'a Mesh,
    positions: Option<Vec<DVec3>>,
    bounds: Aabb,
    tree: OnceCell<Mesh>,
}

impl<'a> SweepPart<'a> {
    fn new(rest: &'a Mesh, positions: Option<Vec<DVec3>>) -> Self {
        // Unreferenced vertices can only enlarge the box. When that makes
        // the bound inconclusive, the exact test still uses indexed faces.
        let bounds = match &positions {
            Some(v) => {
                let mut bb = Aabb::EMPTY;
                for &p in v {
                    bb.add(p);
                }
                bb
            }
            None => rest.bb(),
        };
        Self { rest, positions, bounds, tree: OnceCell::new() }
    }

    fn vertices(&self) -> &[DVec3] {
        self.positions.as_deref().unwrap_or(&self.rest.v)
    }

    /// Try a vertex on the side facing the other box. A single real
    /// point pair can prove we need another step. Failure proves nothing.
    fn within(&self, other: &Self, limit: f64) -> bool {
        let a = self.bounds;
        let b = other.bounds;
        let Some(axis) = (0..3).find(|&i| a.max[i] < b.min[i] || b.max[i] < a.min[i]) else {
            return false;
        };
        let side = if a.max[axis] < b.min[axis] { a.max[axis] } else { a.min[axis] };
        let v = self.vertices();
        // Unreferenced vertices do not belong to the surface.
        self.rest.t.iter().flatten().map(|&k| v[k as usize])
            .find(|p| p[axis] == side)
            .is_some_and(|p| other.mesh().distance_to_point(p, limit) < limit)
    }

    fn mesh(&self) -> &Mesh {
        match &self.positions {
            Some(v) => self.tree.get_or_init(|| self.rest.moved(v.clone())),
            None => self.rest,
        }
    }
}

/// Deepest overlap of two parts over one clip, checked between the samples too.
fn sweep(c: &Ctx, clip: &Clip, a: &str, b: &str) -> Option<(f64, f64, DVec3)> {
    const LIMIT: f64 = 0.001;
    struct At<'a> {
        t: f64,
        a: SweepPart<'a>,
        b: SweepPart<'a>,
        /// Undo each part's own motion, so shared motion does not count.
        inv_a: DMat4,
        inv_b: DMat4,
    }
    let (ma, mb) = (moves(c, clip, a), moves(c, clip, b));
    let (rest_a, rest_b) = (&c.rest_mesh[a], &c.rest_mesh[b]);
    // Settle closedness once; posed copies inherit it.
    let _ = (rest_a.closed(), rest_b.closed());
    let frame = |p: &str| c.parts.get(p).and_then(|v| v.first().copied()).filter(|&n| c.m.nodes[n].skin.is_none());
    let (frame_a, frame_b) = (frame(a), frame(b));
    let at = |t: f64| {
        let w = c.m.pose(Some(clip), t);
        let a_now = SweepPart::new(rest_a, ma.then(|| c.posed_vertices(a, &w)));
        let b_now = SweepPart::new(rest_b, mb.then(|| c.posed_vertices(b, &w)));
        let inv = |n: Option<usize>| n.map_or(DMat4::IDENTITY, |n| w[n].inverse());
        Rc::new(At { t, a: a_now, b: b_now, inv_a: inv(frame_a), inv_b: inv(frame_b) })
    };
    let check = |s: &At| {
        if s.a.bounds.dist(&s.b.bounds) > 0.0 {
            return None;
        }
        let (d, p) = s.a.mesh().overlap(s.b.mesh(), LIMIT);
        (d > LIMIT).then_some((d, s.t, p))
    };
    if !ma && !mb {
        return check(&at(0.0));
    }
    let skinned = [a, b].iter().any(|p| c.parts.get(*p).into_iter().flatten().any(|&n| c.m.nodes[n].skin.is_some()));
    let mut evals = 0;
    let mut times: Vec<f64> = c.times(clip, 24);
    times.truncate(4000);
    let mut prev = at(times[0]);
    if let Some(hit) = check(&prev) {
        return Some(hit);
    }
    for &t1 in &times[1..] {
        let end = at(t1);
        if let Some(hit) = check(&end) {
            return Some(hit);
        }
        // Halve until the parts provably cannot reach each other or the step is under 2 mm.
        let mut stack = vec![(prev, end.clone(), 0u32)];
        while let Some((s0, s1, depth)) = stack.pop() {
            let step = |x: &At, y: &At| {
                let far = |p: &[DVec3], q: &[DVec3]| p.iter().zip(q).map(|(p, q)| p.distance_squared(*q)).fold(0.0, f64::max).sqrt();
                let (ax, ay) = (x.a.vertices(), y.a.vertices());
                let (bx, by) = (x.b.vertices(), y.b.vertices());
                if skinned {
                    far(ax, ay) + far(bx, by)
                } else if !mb {
                    far(ax, ay)
                } else if !ma {
                    far(bx, by)
                } else {
                    // Both move: whichever part's frame shows less motion bounds the approach.
                    let seen = |p: &[DVec3], mx: &DMat4, q: &[DVec3], my: &DMat4| p.iter().zip(q).map(|(p, q)| mx.transform_point3(*p).distance_squared(my.transform_point3(*q))).fold(0.0, f64::max).sqrt();
                    seen(bx, &x.inv_a, by, &y.inv_a).min(seen(ax, &x.inv_b, ay, &y.inv_b))
                }
            };
            let mid = at((s0.t + s1.t) * 0.5);
            evals += 1;
            let motion = step(&s0, &mid) + step(&mid, &s1);
            let done = motion <= 2.0 * LIMIT || depth >= 9 || evals > 1500 || {
                let need = motion * 1.1;
                let boxes = |s: &At| s.a.bounds.dist(&s.b.bounds);
                let close = |s: &At| if ma { s.a.within(&s.b, need * 0.5) } else { s.b.within(&s.a, need * 0.5) };
                let apart = |s: &At| s.a.mesh().distance(s.b.mesh(), 0.0, need).0;
                // Box gaps are lower bounds. Two witnesses below half the
                // threshold force another split. Resolve the rest exactly.
                boxes(&s0) + boxes(&s1) >= need || (!(close(&s0) && close(&s1)) && apart(&s0) + apart(&s1) >= need)
            };
            if let Some(hit) = check(&mid) {
                return Some(hit);
            }
            if !done {
                stack.push((mid.clone(), s1, depth + 1));
                stack.push((s0, mid, depth + 1));
            }
        }
        prev = end;
    }
    None
}

fn c8(c: &Ctx, r: &mut Report) {
    let jobs: Vec<(String, String, &Clip)> = c
        .spec
        .pair
        .iter()
        .flat_map(|p| {
            let (a, b) = (expand(&p.a), expand(&p.b));
            a.into_iter().flat_map(move |a| b.clone().into_iter().map(move |b| (a.clone(), b)))
        })
        .filter(|(a, b)| a != b && c.bb(a).is_some() && c.bb(b).is_some())
        .flat_map(|(a, b)| c.spec.clip.iter().filter_map(|k| c.m.clip(&k.name)).map(move |k| (a.clone(), b.clone(), k)))
        .collect();
    let hits: Vec<Option<(f64, f64, DVec3)>> = jobs.par_iter().map(|(a, b, k)| sweep(c, k, a, b)).collect();
    for ((a, b, k), hit) in jobs.iter().zip(hits) {
        if let Some((d, t, p)) = hit {
            r.fail("C8", format!("overlap of at least {:.1} mm", d * 1000.0), "at most 1.0 mm", format!("{a} against {b}, clip {} at {t:.3} s near {}", k.name, pt(p)));
        }
    }
}

fn c9(c: &Ctx, r: &mut Report) {
    for p in &c.spec.pivot {
        for name in expand(&p.node) {
            let (Some(n), Some(bb)) = (c.node(&name), c.bb(&name)) else {
                r.fail("C9", "no such part", "a part with a pivot", format!("node {name}"));
                continue;
            };
            let o = c.rest[n].w_axis.truncate();
            let at = format!("node {name} pivot {}", pt(o));
            let axes: Vec<usize> = p.axes.chars().map(|a| axis(&a.to_string())).collect();
            match p.kind.as_str() {
                "point" => {
                    let want = DVec3::from_array(p.point);
                    let mut d = o - want;
                    if !axes.is_empty() {
                        for k in 0..3 {
                            if !axes.contains(&k) {
                                d[k] = 0.0;
                            }
                        }
                    }
                    if d.length() > p.tol {
                        r.fail("C9", format!("{:.1} mm from {}", d.length() * 1000.0, pt(want)), format!("at most {:.1} mm", p.tol * 1000.0), at);
                    }
                }
                "center" => {
                    let d = axes.iter().map(|&k| (o[k] - bb.center()[k]).powi(2)).sum::<f64>().sqrt();
                    if d > p.tol {
                        r.fail("C9", format!("{:.1} mm off the part's center line", d * 1000.0), format!("at most {:.1} mm", p.tol * 1000.0), at);
                    }
                }
                _ => {
                    // Hinge: at a side face across the part's width (its longest listed axis).
                    let k = axes.iter().copied().max_by(|&a, &b| bb.size()[a].total_cmp(&bb.size()[b])).unwrap_or(0);
                    let d = (o[k] - bb.min[k]).abs().min((o[k] - bb.max[k]).abs());
                    if d > p.tol {
                        r.fail("C9", format!("{:.1} mm from the nearest side edge", d * 1000.0), format!("at most {:.1} mm (hinge on an edge)", p.tol * 1000.0), at);
                    }
                }
            }
        }
    }
}

fn c10(c: &Ctx, r: &mut Report) {
    for part in expand_all(&c.spec.skinned) {
        for &n in c.parts.get(&part).into_iter().flatten() {
            let at = format!("part {part}");
            if c.m.nodes[n].skin.is_none() {
                r.fail("C10", "no skin", "a skinned mesh", at);
                continue;
            }
            for p in &c.m.meshes[c.m.nodes[n].mesh.unwrap()] {
                if p.weights.len() != p.positions.len() || p.joints.len() != p.positions.len() {
                    r.fail("C10", "vertices without joints and weights", "all vertices weighted", at.clone());
                    continue;
                }
                let bad: Vec<(usize, f64)> = p
                    .weights
                    .iter()
                    .enumerate()
                    .map(|(i, w)| (i, w.iter().map(|&x| x as f64).sum::<f64>()))
                    .filter(|(i, s)| (s - 1.0).abs() > 0.01 || p.weights[*i].iter().any(|&x| x < 0.0))
                    .collect();
                if let Some(&(i, s)) = bad.first() {
                    r.fail("C10", format!("weight sum {s:.3} ({} bad vertices)", bad.len()), "1 +/- 0.01, none negative", format!("{at}, vertex {i} at {}", pt(p.positions[i])));
                }
            }
        }
    }
}

// The registry is also the source of truth for validating task check IDs.
const CHECKERS: [(&str, fn(&Ctx<'_>, &mut Report)); 10] = [
    ("C1", c1), ("C2", c2), ("C3", c3), ("C4", c4), ("C5", c5),
    ("C6", c6), ("C7", c7), ("C8", c8), ("C9", c9), ("C10", c10),
];

fn known_check_ids() -> String {
    CHECKERS.iter().map(|(id, _)| *id).collect::<Vec<_>>().join(", ")
}

pub(crate) fn validate_check_ids(ids: &[String]) -> Result<(), String> {
    for id in ids {
        if !CHECKERS.iter().any(|(known, _)| id.as_str() == *known) {
            return Err(format!("unknown check ID {id:?}; expected one of {}", known_check_ids()));
        }
    }
    Ok(())
}

// A caller can construct or mutate a public Spec without going through serde.
pub(crate) fn invalid_task_report(spec: &Spec) -> Option<Report> {
    let why = validate_check_ids(&spec.checks).err()?;
    let mut r = Report::default();
    r.fail("TASK", why, format!("registered checks: {}", known_check_ids()), "task checks");
    Some(r)
}

pub fn run(c: &Ctx) -> Report {
    if let Some(r) = invalid_task_report(c.spec) {
        return r;
    }
    let mut r = Report::default();
    let has = |id: &str| c.spec.checks.iter().any(|x| x == id);
    for (id, f) in CHECKERS {
        if has(id) {
            let t = std::time::Instant::now();
            f(c, &mut r);
            if std::env::var_os("REZE_JUDGE_TIMES").is_some() {
                eprintln!("{id} {:.2} s", t.elapsed().as_secs_f64());
            }
        }
    }
    crate::xlines::run(c, &mut r);
    r
}
