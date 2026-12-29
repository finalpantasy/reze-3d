//! Detail levels. Vertices are only removed, never moved, so UVs, normals and
//! skin weights of what remains are exactly the source ones.
use crate::glb::{list, Doc};
use crate::scene::{Prim, Scene};
use glam::{Mat4, Vec3};
use meshoptimizer as meshopt;
use parry3d::math::Vector;
use parry3d::query::PointQuery;
use parry3d::shape::TriMesh;
use rayon::prelude::*;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Source,
    Attributes,
    Prune,
    Permissive,
    Sloppy,
}

#[derive(Debug)]
pub struct Reduction {
    pub indices: Vec<u32>,
    pub stage: Stage,
    /// Largest sampled distance in either direction, in mesh units.
    pub gap: f32,
}

/// Vertices with the same key are one vertex to the simplifier.
fn weld_key(p: &Prim, i: usize) -> [u32; 16] {
    let mut key = [0u32; 16];
    for k in 0..3 {
        key[k] = p.positions[i][k].to_bits();
        key[3 + k] = p.normals.get(i).map_or(0, |v| v[k].to_bits());
    }
    if let Some(uv) = p.uvs.get(i) {
        key[6] = uv[0].to_bits();
        key[7] = uv[1].to_bits();
    }
    if let Some((j, w)) = p.skin.get(i) {
        for k in 0..4 {
            key[8 + k] = j[k];
            key[12 + k] = w[k].to_bits();
        }
    }
    key
}

/// Return indices into the source vertices. Restoration uses level 1 to forbid pruning.
pub fn simplify(p: &Prim, target: usize, max_error: f32, level: usize) -> Vec<u32> {
    simplify_measured(p, target, max_error, level).indices
}

fn stages(p: &Prim, level: usize) -> &'static [Stage] {
    use Stage::*;
    if level <= 1 || !p.skin.is_empty() {
        &[Attributes]
    } else if !p.uvs.is_empty() {
        // Grid clustering ignores the UV chart, even if only its boundary is locked.
        &[Attributes, Prune, Permissive]
    } else {
        &[Attributes, Prune, Permissive, Sloppy]
    }
}

/// Try successively less conservative settings from the same source. Keep the first
/// hit, or the smallest safe result if all attempts miss the requested triangle count.
pub fn simplify_measured(p: &Prim, target: usize, max_error: f32, level: usize) -> Reduction {
    let n = p.positions.len();
    let tris = p.indices.len() / 3;
    let target = target.max(1);
    let mut best = Reduction { indices: p.indices.clone(), stage: Stage::Source, gap: 0.0 };
    if target >= tris || n == 0 || !max_error.is_finite() || max_error < 0.0 {
        return best;
    }
    // Weld matching base attributes. Shipping also checks morph samples against the source document.
    let mut first: HashMap<[u32; 16], u32> = HashMap::with_capacity(n);
    let remap: Vec<u32> = (0..n).map(|i| *first.entry(weld_key(p, i)).or_insert(i as u32)).collect();
    let indices: Vec<u32> = p.indices.iter().map(|&i| remap[i as usize]).collect();
    let positions: Vec<f32> = p.positions.iter().flat_map(|v| v.to_array()).collect();

    // attributes: normal, UV, and the weight of the four most used joints
    let mut joint_use: HashMap<u32, f32> = HashMap::new();
    for (j, w) in &p.skin {
        for k in 0..4 {
            *joint_use.entry(j[k]).or_default() += w[k];
        }
    }
    let mut joints: Vec<(u32, f32)> = joint_use.into_iter().collect();
    joints.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    joints.truncate(4);
    let mut attrs = Vec::with_capacity(n * 9);
    let mut weights = vec![0.3f32, 0.3, 0.3, 0.2, 0.2];
    weights.extend(joints.iter().map(|_| 0.5));
    for i in 0..n {
        attrs.extend(p.normals.get(i).copied().unwrap_or(Vec3::ZERO).to_array());
        attrs.extend(p.uvs.get(i).copied().unwrap_or([0.0; 2]));
        for &(joint, _) in &joints {
            let (j, w) = p.skin[i];
            attrs.push((0..4).filter(|&k| j[k] == joint).map(|k| w[k]).sum());
        }
    }
    // far levels may collapse across hard edges, but never across a UV seam
    let mut lock = vec![0u8; n];
    if level > 1 && !p.uvs.is_empty() {
        let position_key = |v: Vec3| v.to_array().map(|x| if x == 0.0 { 0 } else { x.to_bits() });
        let mut uv_at: HashMap<[u32; 3], [u32; 2]> = HashMap::with_capacity(n);
        let mut seam = std::collections::HashSet::new();
        for (i, uv) in p.uvs.iter().enumerate() {
            let key = position_key(p.positions[i]);
            let v = uv.map(f32::to_bits);
            if *uv_at.entry(key).or_insert(v) != v {
                seam.insert(key);
            }
        }
        for i in 0..n {
            if seam.contains(&position_key(p.positions[i])) {
                lock[i] = meshopt::SIMPLIFY_VERTEX_PROTECT;
            }
        }
    }
    let mut out = vec![0u32; indices.len()];
    let stride = weights.len();
    let mut source = None;
    for &stage in stages(p, level) {
        let mut estimate = 0.0;
        let count = if stage == Stage::Sloppy {
            let Ok(scale) = meshopt::simplify_scale(&positions, n, 12) else { continue };
            if scale <= 0.0 || !scale.is_finite() || max_error == 0.0 {
                continue;
            }
            let result = meshopt::simplify_sloppy(
                &mut out, &indices, indices.len(), &positions, n, 12, None,
                target * 3, (max_error / scale).min(1.0), Some(&mut estimate),
            );
            estimate *= scale;
            result
        } else {
            let mut options = meshopt::SIMPLIFY_ERROR_ABSOLUTE;
            if stage != Stage::Attributes {
                options |= meshopt::SIMPLIFY_PRUNE;
            }
            if stage == Stage::Permissive {
                options |= meshopt::SIMPLIFY_PERMISSIVE;
            }
            meshopt::simplify_with_attributes(
                &mut out, &indices, indices.len(), &positions, n, 12, &attrs, stride * 4,
                &weights, stride, Some(&lock), target * 3, max_error, options, Some(&mut estimate),
            )
        };
        let Ok(count) = count else { continue };
        if count == 0 || count % 3 != 0 || count >= best.indices.len() || !estimate.is_finite() || estimate > max_error {
            continue;
        }
        let original = source.get_or_insert_with(|| {
            let mut soup = Soup::new();
            soup.add(p, &p.indices, Mat4::IDENTITY);
            (soup.mesh(), soup.samples(12000))
        });
        let Some(gap) = measured_gap(original, p, &out[..count], max_error) else { continue };
        best.indices.clear();
        best.indices.extend_from_slice(&out[..count]);
        best.stage = stage;
        best.gap = gap;
        if count <= target * 3 {
            break;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doubled_face() -> Prim {
        Prim {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
            indices: vec![0, 1, 2, 0, 1, 2],
            normals: vec![Vec3::Z; 3],
            uvs: vec![],
            skin: vec![],
            material: None,
        }
    }

    #[test]
    fn far_grid_removes_duplicate_faces_after_attributes_stall() {
        let p = doubled_face();
        assert_eq!(simplify_measured(&p, 1, 0.01, 1).stage, Stage::Source);
        let far = simplify_measured(&p, 1, 0.01, 2);
        assert_eq!(far.stage, Stage::Sloppy);
        assert_eq!(far.indices.len(), 3);
        assert!(far.gap <= 0.01);
        assert_eq!(simplify(&p, 1, 0.01, 2), far.indices);
    }

    #[test]
    fn morph_splits_preserve_distinct_samples_only_where_needed() {
        use serde_json::json;
        let mut d = Doc { json: json!({"asset":{"version":"2.0"}}), bin: Vec::new() };
        let xyz = [0., 0., 0., 1., 0., 0., 0., 1., 0.];
        let pos = d.add_floats(&xyz.repeat(2), "VEC3");
        let rest = d.add_floats(&[0.; 18], "VEC3");
        let mut lift = [0.; 18];
        lift[17] = 0.25;
        let pose = d.add_floats(&lift, "VEC3");
        let pair = |delta: usize| json!({
            "attributes":{"POSITION":pos}, "targets":[{"POSITION":rest},{"POSITION":delta}]
        });
        d.push("meshes", json!({"primitives":[pair(pose),pair(rest)]}));
        d.push("nodes", json!({"mesh":0}));
        let scene = crate::scene::read(&d).unwrap();
        let splits = MorphSplits::read(&d, &scene).unwrap();
        // A weld lost the raised tip. Only the affected primitive must fall back.
        let mut reduced = vec![vec![vec![0, 1, 2], vec![0, 1, 2]]];
        splits.protect(&scene, &mut reduced);
        assert_eq!(reduced[0][0], vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(reduced[0][1], vec![0, 1, 2]);
        // Both tip indices survive, so the other two coincident pairs can still weld.
        reduced[0][0] = vec![0, 1, 5, 0, 1, 2];
        splits.protect(&scene, &mut reduced);
        assert_eq!(reduced[0][0], vec![0, 1, 5, 0, 1, 2]);
        d.json["accessors"][pose]["count"] = json!(5);
        assert!(MorphSplits::read(&d, &scene).is_err());
    }

    /// A hard edge has one position, two normals and two normal deltas. The pair moves
    /// together, so losing it must not send the whole mesh back to full detail.
    #[test]
    fn a_hard_edge_is_not_a_morph_split() {
        use serde_json::json;
        let mut d = Doc { json: json!({"asset":{"version":"2.0"}}), bin: Vec::new() };
        let pos = d.add_floats(&[0., 0., 0., 1., 0., 0., 0., 1., 0.].repeat(2), "VEC3");
        let nor = d.add_floats(&[[0., 0., 1.].repeat(3), [0., 1., 0.].repeat(3)].concat(), "VEC3");
        let still = d.add_floats(&[0.; 18], "VEC3");
        let mut tilt = [0.; 18];
        tilt[15] = 0.5;
        let turned = d.add_floats(&tilt, "VEC3");
        let mut lift = [0.; 18];
        lift[17] = 0.25;
        let apart = d.add_floats(&lift, "VEC3");
        let prim = |p: usize| json!({"attributes":{"POSITION":pos,"NORMAL":nor}, "targets":[{"POSITION":p,"NORMAL":turned}]});
        d.push("meshes", json!({"primitives":[prim(still), prim(apart)]}));
        d.push("nodes", json!({"mesh":0}));
        let scene = crate::scene::read(&d).unwrap();
        let mut reduced = vec![vec![vec![0, 1, 2], vec![0, 1, 2]]];
        MorphSplits::read(&d, &scene).unwrap().protect(&scene, &mut reduced);
        assert_eq!(reduced[0][0], vec![0, 1, 2]);
        // parted lips have two normals as well, but these points really move apart
        assert_eq!(reduced[0][1], vec![0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn avoid_grid_for_uv_charts_and_rigged_meshes() {
        let mut p = doubled_face();
        p.positions.extend([Vec3::ZERO, Vec3::X, Vec3::Y]);
        p.indices[3..].copy_from_slice(&[3, 4, 5]);
        p.normals.resize(6, Vec3::Z);
        p.uvs = vec![[0., 0.], [1., 0.], [0., 1.], [0.5, 0.5], [0.7, 0.5], [0.5, 0.7]];
        assert_eq!(stages(&p, 2), &[Stage::Attributes, Stage::Prune, Stage::Permissive]);
        assert_eq!(simplify(&p, 1, 0.01, 2), p.indices);
        p.uvs.clear();
        p.skin = vec![([0; 4], [1., 0., 0., 0.]); 6];
        assert_eq!(stages(&p, 3), &[Stage::Attributes]);
    }

    #[test]
    fn gap_checks_both_missing_islands_and_new_bridges() {
        let mut p = doubled_face();
        p.positions.extend([Vec3::X * 5., Vec3::X * 6., Vec3::X * 5. + Vec3::Y]);
        p.indices[3..].copy_from_slice(&[3, 4, 5]);
        let mut source = Soup::new();
        source.add(&p, &p.indices, Mat4::IDENTITY);
        let original = (source.mesh(), source.samples(12000));
        assert!(measured_gap(&original, &p, &[0, 1, 2], 0.1).is_none());
        assert!(measured_gap(&original, &p, &[0, 1, 2, 3, 4, 5, 1, 3, 2], 0.1).is_none());
        assert_eq!(simplify_measured(&p, 1, 0.1, 2).stage, Stage::Source);
    }
}

// A quadric estimate alone can miss a lost island or a new bridge across a hole.
fn measured_gap(original: &(Option<TriMesh>, Vec<Vector>), p: &Prim, indices: &[u32], limit: f32) -> Option<f32> {
    let mut candidate = Soup::new();
    candidate.add(p, indices, Mat4::IDENTITY);
    let mesh = candidate.mesh()?;
    let mut gap = 0.0f32;
    for (samples, target) in [(&original.1, &mesh), (&candidate.samples(12000), original.0.as_ref()?)] {
        for &v in samples {
            let distance = target.project_local_point(v, true).point.distance(v);
            if !distance.is_finite() || distance > limit {
                return None;
            }
            gap = gap.max(distance);
        }
    }
    Some(gap)
}

/// One level of the whole model: new indices for every primitive of every mesh.
pub type Level = Vec<Vec<Vec<u32>>>;

/// The simplifier sees only the base mesh. Keep the source indices where two
/// vertices coincide at rest but disagree in at least one morph stream.
pub(crate) struct MorphSplits(Vec<(usize, usize, Vec<bool>)>);

impl MorphSplits {
    pub(crate) fn read(d: &Doc, scene: &Scene) -> Result<Self, String> {
        let mut splits = Vec::new();
        for (m, mesh) in scene.meshes.iter().enumerate() {
            for (pi, p) in mesh.iter().enumerate() {
                let targets = list(&d.json["meshes"][m]["primitives"][pi], "targets");
                let n = p.positions.len();
                if targets.is_empty() || n < 2 {
                    continue;
                }
                let mut first = HashMap::with_capacity(n);
                let group: Vec<usize> = p.positions.iter().enumerate().map(|(i, v)| {
                    let key = v.to_array().map(|x| if x == 0.0 { 0 } else { x.to_bits() });
                    *first.entry(key).or_insert(i)
                }).collect();
                if first.len() == n {
                    continue;
                }
                drop(first);
                // Points that move apart count wherever they meet. A normal or tangent that
                // turns differently matters only where the weld would join the two vertices.
                let mut same = HashMap::with_capacity(n);
                let welded: Vec<usize> = (0..n).map(|i| *same.entry(weld_key(p, i)).or_insert(i)).collect();
                drop(same);
                let mut different = vec![false; n];
                let mut turned = vec![false; n];
                for target in targets {
                    for (name, a) in target.as_object().ok_or("bad morph target")? {
                        let (bytes, _, _, count) = d.raw(a.as_u64().ok_or("bad morph attribute")? as usize)?;
                        if count != n {
                            return Err(format!("a morph target has {count} samples for {n} vertices"));
                        }
                        let width = bytes.len() / n;
                        let (met, apart) = if name == "POSITION" { (&group, &mut different) } else { (&welded, &mut turned) };
                        for (i, &j) in met.iter().enumerate() {
                            if i != j && bytes[i * width..(i + 1) * width] != bytes[j * width..(j + 1) * width] {
                                apart[j] = true;
                            }
                        }
                    }
                }
                if different.contains(&true) || turned.contains(&true) {
                    let mut required = vec![false; n];
                    for &v in &p.indices {
                        let i = v as usize;
                        required[i] = different[group[i]] || turned[welded[i]];
                    }
                    splits.push((m, pi, required));
                }
            }
        }
        Ok(Self(splits))
    }

    pub(crate) fn protect(&self, scene: &Scene, level: &mut Level) {
        for (m, pi, required) in &self.0 {
            let candidate = &mut level[*m][*pi];
            let mut missing = required.clone();
            for &v in candidate.iter() {
                missing[v as usize] = false;
            }
            if missing.contains(&true) {
                candidate.clone_from(&scene.meshes[*m][*pi].indices);
            }
        }
    }
}

pub fn level(scene: &Scene, keep: f64, max_error: f32, number: usize) -> Level {
    let trace = std::env::var_os("REZE_LOD_TRACE").is_some();
    // `max_error` is in world units; a scaled node makes mesh units larger or smaller
    let mut scale = vec![0.0f32; scene.meshes.len()];
    for n in &scene.nodes {
        if let Some(m) = n.mesh {
            let s = n.world.to_scale_rotation_translation().0.abs().max_element();
            scale[m] = scale[m].max(s);
        }
    }
    scene
        .meshes
        .par_iter()
        .enumerate()
        .map(|(m, prims)| {
            prims
                .par_iter()
                .enumerate()
                .map(|(pi, p)| {
                    let target = (p.indices.len() as f64 / 3.0 * keep).round() as usize;
                    let result = simplify_measured(p, target, max_error / scale[m].max(1e-6), number);
                    if trace {
                        eprintln!(
                            "lod candidate level={number} mesh={m} primitive={pi} target={target} triangles={} stage={:?} gap_world={} limit_world={max_error}",
                            result.indices.len() / 3, result.stage, result.gap * scale[m]
                        );
                    }
                    result.indices
                })
                .collect()
        })
        .collect()
}

/// Triangles of one part, in the part's own space.
pub struct Soup {
    pub points: Vec<Vector>,
    pub tris: Vec<[u32; 3]>,
}

impl Soup {
    pub fn add(&mut self, p: &Prim, indices: &[u32], to_part: Mat4) {
        let mut used = vec![u32::MAX; p.positions.len()];
        for tri in indices.chunks_exact(3) {
            let t = std::array::from_fn(|k| {
                let v = tri[k] as usize;
                if used[v] == u32::MAX {
                    used[v] = self.points.len() as u32;
                    let q = to_part.transform_point3(p.positions[v]);
                    self.points.push(Vector::new(q.x, q.y, q.z));
                }
                used[v]
            });
            self.tris.push(t);
        }
    }

    pub fn copy(&self) -> Soup {
        Soup { points: self.points.clone(), tris: self.tris.clone() }
    }

    pub fn new() -> Soup {
        Soup { points: Vec::new(), tris: Vec::new() }
    }

    pub fn mesh(&self) -> Option<TriMesh> {
        (!self.tris.is_empty()).then(|| TriMesh::new(self.points.clone(), self.tris.clone()).ok()).flatten()
    }

    /// Up to about `want` vertices and face middles, taken evenly.
    pub fn samples(&self, want: usize) -> Vec<Vector> {
        let points = self.points.iter().step_by(self.points.len() / want + 1).copied();
        let faces = self
            .tris
            .iter()
            .step_by(self.tris.len() / want + 1)
            .map(|t| (self.points[t[0] as usize] + self.points[t[1] as usize] + self.points[t[2] as usize]) / 3.0);
        points.chain(faces).collect()
    }
}

/// Meshes of each part for one level (None = the source).
pub fn part_soups(scene: &Scene, level: Option<&Level>, parts: &[usize]) -> Vec<Soup> {
    let mut soups: Vec<Soup> = parts.iter().map(|_| Soup::new()).collect();
    for (i, n) in scene.nodes.iter().enumerate() {
        let Some(m) = n.mesh else { continue };
        let part = scene.part_of(i);
        let slot = parts.iter().position(|&p| p == part).expect("part list");
        let to_part = if n.skin.is_some() { Mat4::IDENTITY } else { scene.nodes[part].world.inverse() * n.world };
        for (pi, p) in scene.meshes[m].iter().enumerate() {
            let indices = level.map_or(&p.indices, |l| &l[m][pi]);
            soups[slot].add(p, indices, to_part);
        }
    }
    soups
}

/// (gap that 99 % of both surfaces are within, largest gap), in world units.
pub fn shape_error(source: &[Soup], reduced: &[Soup], scales: &[f32]) -> (f32, f32) {
    source
        .par_iter()
        .zip(reduced)
        .zip(scales)
        .map(|((a, b), &scale)| {
            let far = |from: &Soup, to: &TriMesh| {
                let mut d: Vec<f32> = from.samples(12000).par_iter().map(|&p| to.project_local_point(p, true).point.distance(p)).collect();
                d.sort_by(f32::total_cmp);
                let at = |q: usize| d.get(d.len().saturating_sub(1) * q / 100).copied().unwrap_or(0.0);
                (at(99), at(100))
            };
            match (a.mesh(), b.mesh()) {
                (Some(ma), Some(mb)) => {
                    let (x, y) = (far(a, &mb), far(b, &ma));
                    (x.0.max(y.0) * scale, x.1.max(y.1) * scale)
                }
                // a part that vanished is wrong by its own size
                (Some(ma), None) => {
                    let size = ma.local_aabb().extents().length() * scale;
                    (size, size)
                }
                _ => (0.0, 0.0),
            }
        })
        .reduce(|| (0.0, 0.0), |a, b| (a.0.max(b.0), a.1.max(b.1)))
}

/// Outline parts (stacks, mirrors, arms) that pruning dropped come back, lightly
/// reduced: every island with a point farther than `limit` from the level.
pub fn restore(scene: &Scene, level: &mut Level, parts: &[usize], keep: f64, limit: f32) {
    let reduced: Vec<Option<TriMesh>> = part_soups(scene, Some(level), parts).iter().map(Soup::mesh).collect();
    let mut done = vec![false; scene.meshes.len()];
    for (i, n) in scene.nodes.iter().enumerate() {
        let Some(m) = n.mesh else { continue };
        if std::mem::replace(&mut done[m], true) {
            continue;
        }
        let part = scene.part_of(i);
        let Some(slot) = parts.iter().position(|&p| p == part) else { continue };
        let Some(target) = &reduced[slot] else { continue };
        let to_part = if n.skin.is_some() { Mat4::IDENTITY } else { scene.nodes[part].world.inverse() * n.world };
        let scale = scene.nodes[part].world.to_scale_rotation_translation().0.abs().max_element().max(1e-6);
        for (pi, p) in scene.meshes[m].iter().enumerate() {
            let tris: Vec<[u32; 3]> = p.indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect();
            let label = crate::collide::islands(&p.positions, &tris, limit / scale * 1e-3);
            let far: Vec<bool> = p
                .positions
                .par_iter()
                .map(|&v| {
                    let q = to_part.transform_point3(v);
                    let q = Vector::new(q.x, q.y, q.z);
                    target.project_local_point(q, true).point.distance(q) * scale > limit
                })
                .collect();
            let lost: std::collections::BTreeSet<usize> =
                tris.iter().zip(&label).filter(|(t, _)| t.iter().any(|&v| far[v as usize])).map(|(_, &l)| l).collect();
            if lost.is_empty() {
                continue;
            }
            let mut owner = vec![usize::MAX; p.positions.len()];
            let mut back = Vec::new();
            for (t, &l) in tris.iter().zip(&label) {
                t.iter().for_each(|&v| owner[v as usize] = l);
                if lost.contains(&l) {
                    back.extend_from_slice(t);
                }
            }
            let mut sub = p.clone();
            sub.indices = back;
            let want = (sub.indices.len() as f64 / 3.0 * keep.max(0.15)).round() as usize;
            // level 1 rules: no pruning
            let again = simplify(&sub, want, limit / scale, 1);
            let mut out: Vec<u32> = level[m][pi].chunks_exact(3).filter(|t| !lost.contains(&owner[t[0] as usize])).flatten().copied().collect();
            out.extend(again);
            level[m][pi] = out;
        }
    }
}
