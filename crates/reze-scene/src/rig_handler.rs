//! `rig`: binds a body to a skeleton, makes shape keys and adds them to the exported .glb.

use crate::{MeshEntry, SceneData, SceneStore};
use glam::{DMat4, DVec3};
use rayon::prelude::*;
use reze_creature::face_shapes::{apply_face_preset, blendshape_from_deformed, FacePreset};
use reze_creature::glb::{add_morphs_into_with_weights, add_morphs_stream_with_weights, MeshWeights, Morph, MorphClip, WeightSampler};
use reze_creature::skin::{place_key, Field, Middle, Piece, Segment, Weights};
use reze_creature::weights::{apply_edits_report, validate_weights, MirrorReport};
use reze_geom::formula::Formula;
use reze_protocol::{RigBone, RigCmd};
use reze_types::{MeshData, RezeError, RezeResult, SkeletonDef};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Kept beside the scene, because the plain exporter does not know shape keys.
#[derive(Debug, Clone, Default)]
pub struct RigExtras {
    pub(crate) morphs: BTreeMap<String, Arc<Vec<Morph>>>,
    pub(crate) imported_weights: BTreeMap<String, Arc<reze_types::morph::Binding>>,
    pub(crate) clips: BTreeMap<String, MorphClip>,
    /// Reports from `weight_mirror` runs so unmatched points are never skipped silently.
    pub mirror_reports: Vec<MirrorReport>,
}

impl RigExtras {
    /// Start a new key at zero without moving any imported expression.
    /// Cubic samples have three rows per time, all in target order.
    fn put_key(&mut self, mesh: &str, key: Morph) {
        let keys = Arc::make_mut(self.morphs.entry(mesh.to_owned()).or_default());
        if let Some(existing) = keys.iter_mut().find(|m| m.name == key.name) {
            *existing = key;
            return;
        }
        if let Some(binding) = self.imported_weights.get_mut(mesh) {
            let binding = Arc::make_mut(binding);
            let width = binding.weights.len();
            binding.weights.push(0.);
            if let Some(weights) = &mut binding.node_weights {
                weights.push(0.);
            }
            for track in &mut binding.tracks {
                let rows = track.values.chunks_exact(width);
                let mut values = Vec::with_capacity(track.values.len() + rows.len());
                for row in rows {
                    values.extend_from_slice(row);
                    values.push(0.);
                }
                track.values = values;
            }
        }
        keys.push(key);
    }

    /// Authored names can drive several meshes. Imported channels instead
    /// belong to one node and pack all its targets into each sample.
    fn clip_keys(
        &mut self, clip: &str, duration: f64, times: &[f64], keys: &[reze_protocol::RigKey],
    ) -> RezeResult<Vec<(String, Vec<f64>)>> {
        use reze_types::morph::WeightTrack;

        let mut named = Vec::new();
        let mut edits = BTreeMap::new();
        for key in keys {
            let mut matches = self.morphs.iter().flat_map(|(id, morphs)| {
                morphs.iter().enumerate().filter_map(move |(i, m)| (m.name == key.name).then_some((id, i)))
            });
            // Do not animate an unrelated import that happens to use an
            // existing authored name, even if it appears first in the map.
            if matches.clone().any(|(id, _)| !self.imported_weights.contains_key(id)) {
                named.push((key.name.clone(), key.values.clone()));
                continue;
            }
            let Some((id, column)) = matches.next() else {
                return Err(RezeError::not_found(format!("shape key '{}' not found", key.name)));
            };
            if matches.next().is_some() {
                return Err(RezeError::invalid(format!(
                    "more than one imported shape key is named '{}'. Use a unique name", key.name
                )));
            }
            if times.iter().any(|t| *t < 0. || !(*t as f32).is_finite())
                || times.windows(2).any(|w| w[0] as f32 >= w[1] as f32)
                || key.values.iter().any(|v| !(*v as f32).is_finite())
            {
                return Err(RezeError::invalid(format!("invalid shape samples for clip '{clip}' at GLB precision")));
            }
            let binding = &self.imported_weights[id];
            let width = binding.weights.len();
            let track = edits.entry(id).or_insert_with(|| {
                binding.tracks.iter().find(|t| t.clip == clip).cloned().unwrap_or_else(|| WeightTrack {
                    clip: clip.to_owned(),
                    interpolation: "LINEAR".into(),
                    times: times.iter().map(|t| *t as f32).collect(),
                    values: binding.node_weights.as_ref().unwrap_or(&binding.weights).repeat(times.len()),
                })
            });
            if track.interpolation != "LINEAR" || !track.times.iter().copied().eq(times.iter().map(|t| *t as f32)) {
                return Err(RezeError::invalid(format!(
                    "clip '{clip}' on mesh '{id}' needs matching LINEAR sample times. Its current track uses {} interpolation. Use a new clip for this edit",
                    track.interpolation
                )));
            }
            check_end(track, duration)?;
            for (row, value) in track.values.chunks_exact_mut(width).zip(&key.values) {
                row[column] = *value as f32;
            }
        }
        // Commit only after every target and sample has been checked.
        for (id, track) in edits {
            let binding = Arc::make_mut(self.imported_weights.get_mut(id).unwrap());
            if let Some(original) = binding.tracks.iter_mut().find(|t| t.clip == clip) {
                *original = track;
            } else {
                binding.tracks.push(track);
            }
        }
        Ok(named)
    }

    pub(crate) fn check_duration(&self, id: &str, duration: f64) -> RezeResult<()> {
        for binding in self.imported_weights.values() {
            for track in binding.tracks.iter().filter(|t| t.clip == id) {
                check_end(track, duration)?;
            }
        }
        Ok(())
    }

    /// Human-readable warnings for any unmatched points from `weight_mirror`.
    pub fn weight_warnings(&self) -> Vec<String> {
        self.mirror_reports.iter().filter_map(MirrorReport::summary).collect()
    }
}

/// Triangles are split where the skin changes hands faster than this from corner to corner.
const MAX_CHANGE: f32 = 0.3;
pub(crate) const MAX_TRIS: usize = 2_000_000;

fn check_end(track: &reze_types::morph::WeightTrack, duration: f64) -> RezeResult<()> {
    // Compare at glTF sampler precision, including decimal clip durations.
    if track.times.last().is_some_and(|&t| t > (duration + 1e-9) as f32) {
        return Err(RezeError::invalid(format!(
            "clip '{}' has shape key samples past duration_s {duration}", track.clip
        )));
    }
    Ok(())
}

impl SceneData {
    pub(crate) fn check_imported_weights(
        &self, mesh: &str, binding: &reze_types::morph::Binding, width: usize,
    ) -> RezeResult<()> {
        if self.nodes.get(&binding.node_id).and_then(|n| n.mesh_id.as_deref()) != Some(mesh) {
            return Err(RezeError::invalid(format!("morph node '{}' does not hold mesh '{mesh}'", binding.node_id)));
        }
        let valid = |row: &[f32]| row.len() == width && row.iter().all(|x| x.is_finite());
        if width == 0 || !valid(&binding.weights) || binding.node_weights.as_deref().is_some_and(|w| !valid(w)) {
            return Err(RezeError::invalid(format!("mesh '{mesh}' needs one finite weight per shape key")));
        }
        let mut seen = std::collections::HashSet::new();
        for t in &binding.tracks {
            let factor = match t.interpolation.as_str() {
                "LINEAR" | "STEP" => 1,
                "CUBICSPLINE" => 3,
                _ => return Err(RezeError::invalid("unsupported shape key interpolation")),
            };
            if !seen.insert(t.clip.as_str()) || !self.clips.contains_key(&t.clip) || t.times.is_empty()
                || t.times.iter().any(|x| !x.is_finite() || *x < 0.) || t.times.windows(2).any(|w| w[0] >= w[1])
                || !t.values.iter().all(|x| x.is_finite())
                || t.times.len().checked_mul(width).and_then(|n| n.checked_mul(factor)) != Some(t.values.len())
            {
                return Err(RezeError::invalid(format!("mesh '{mesh}' has invalid shape key samples for clip '{}'", t.clip)));
            }
            check_end(t, self.clips[&t.clip].duration_s)?;
        }
        Ok(())
    }

    fn shape_streams(&self) -> impl Iterator<Item = (&str, &[Morph], Option<MeshWeights<'_>>)> {
        self.rig.morphs.iter().map(|(id, keys)| {
            let binding = self.rig.imported_weights.get(id).map(|b| MeshWeights {
                node: &b.node_id,
                defaults: &b.weights,
                override_weights: b.node_weights.as_deref(),
                tracks: b.tracks.iter().filter(|t| self.clips.contains_key(&t.clip)).map(|t| WeightSampler {
                    clip: &t.clip, times: &t.times, values: &t.values, interpolation: &t.interpolation,
                }).collect(),
            });
            (id.as_str(), keys.as_slice(), binding)
        })
    }

    /// A finished .glb with the shape keys and ground speeds of this scene.
    pub fn finish_glb(&self, bytes: Vec<u8>) -> RezeResult<Vec<u8>> {
        if !self.has_glb_extras() {
            return Ok(bytes);
        }
        let meshes = self.shape_streams();
        let clips: Vec<MorphClip> = self
            .rig
            .clips
            .values()
            .filter(|c| self.clips.contains_key(&c.clip))
            .cloned()
            .collect();
        add_morphs_into_with_weights(bytes, meshes, &clips).map_err(RezeError::invalid)
    }
}

use reze_ops::snapshot::{ShapeKey, ShapeTrack};

/// Why a key can not sit on a mesh of `n` points.
fn unfit(k: &Morph, n: usize) -> Option<String> {
    if k.name.trim().is_empty() {
        Some("it has no name".into())
    } else if k.positions.len() != n || k.normals.len() != n {
        Some(format!("it was made for {} points and the mesh has {n}", k.positions.len()))
    } else if !k.positions.iter().chain(&k.normals).flatten().all(|v| v.is_finite()) {
        Some("it moves a point to infinity".into())
    } else {
        None
    }
}

impl RigExtras {
    /// The keys that will open again; `lost_keys` names the others.
    pub(crate) fn saved_keys(&self, meshes: &BTreeMap<String, MeshEntry>) -> BTreeMap<String, Vec<ShapeKey>> {
        self.morphs.iter().filter_map(|(id, keys)| {
            let n = meshes.get(id)?.data.positions.len();
            let keys: Vec<_> = keys.iter().filter(|k| unfit(k, n).is_none()).map(|k| ShapeKey {
                name: k.name.clone(),
                positions: k.positions.clone(),
                normals: k.normals.clone(),
            }).collect();
            (!keys.is_empty()).then(|| (id.clone(), keys))
        }).collect()
    }

    pub(crate) fn lost_keys(&self, meshes: &BTreeMap<String, MeshEntry>) -> Vec<String> {
        let mut out = Vec::new();
        for (id, keys) in &self.morphs {
            let n = meshes.get(id).map(|m| m.data.positions.len());
            for k in keys.iter() {
                let why = n.map_or_else(|| Some("the mesh is gone".into()), |n| unfit(k, n));
                if let Some(why) = why {
                    out.push(format!("shape key '{}' of mesh '{id}' was left out: {why}", k.name));
                }
            }
        }
        out
    }

    /// The meshes with shape keys as they are now, for `drop_stale`.
    pub(crate) fn keyed(&self, meshes: &BTreeMap<String, MeshEntry>) -> Vec<(String, Arc<Vec<Morph>>, Option<Arc<MeshData>>)> {
        self.morphs.iter().map(|(id, keys)| (id.clone(), keys.clone(), meshes.get(id).map(|m| m.data.clone()))).collect()
    }

    /// A shape key goes by point number, so one command later it only stays on a mesh with the same
    /// points and triangles. Says which keys went.
    pub(crate) fn drop_stale(
        &mut self,
        before: Vec<(String, Arc<Vec<Morph>>, Option<Arc<MeshData>>)>,
        meshes: &BTreeMap<String, MeshEntry>,
        warnings: &mut Vec<String>,
    ) -> BTreeSet<String> {
        let mut detached = BTreeSet::new();
        for (id, keys, old) in before {
            let same = match (&old, meshes.get(&id).map(|m| &m.data)) {
                (Some(a), Some(b)) => {
                    Arc::ptr_eq(a, b) || a.positions.len() == b.positions.len() && a.indices == b.indices
                }
                _ => false,
            };
            if !same {
                self.morphs.remove(&id);
            }
            if !self.morphs.contains_key(&id) {
                if let Some(binding) = self.imported_weights.remove(&id) {
                    detached.extend(binding.tracks.iter().map(|t| t.clip.clone()));
                }
                let names: Vec<&str> = keys.iter().map(|k| k.name.as_str()).collect();
                warnings.push(format!(
                    "mesh '{id}' has new points, so its shape keys were dropped: {}; make them again after the last change to the mesh",
                    names.join(", ")
                ));
            }
        }
        detached
    }

    pub(crate) fn saved_tracks(
        &self, clips: &BTreeMap<String, reze_types::ClipDef>,
    ) -> BTreeMap<String, ShapeTrack> {
        self.clips.iter().filter(|(id, _)| clips.contains_key(*id)).map(|(id, c)| {
            (id.clone(), ShapeTrack {
                times: c.times.clone(),
                values: c.values.clone(),
                speed: c.speed,
                end: c.end,
                contacts: c.contacts.clone(),
            })
        }).collect()
    }
}

impl SceneData {
    /// Puts saved keys back. A damaged one is left out and named, so the rest of the scene opens.
    pub(crate) fn restore_shapes(
        &mut self,
        keys: BTreeMap<String, Vec<ShapeKey>>,
        tracks: BTreeMap<String, ShapeTrack>,
    ) -> Vec<String> {
        for (id, keys) in keys {
            let list = keys
                .into_iter()
                .map(|k| Morph { name: k.name, positions: k.positions, normals: k.normals })
                .collect();
            self.rig.morphs.insert(id, Arc::new(list));
        }
        let mut notes = self.rig.lost_keys(&self.meshes);
        let meshes = &self.meshes;
        self.rig.morphs.retain(|id, keys| {
            let Some(m) = meshes.get(id) else { return false };
            Arc::make_mut(keys).retain(|k| unfit(k, m.data.positions.len()).is_none());
            !keys.is_empty()
        });
        for (id, c) in tracks {
            if !self.clips.contains_key(&id) || c.times.windows(2).any(|w| w[0] >= w[1])
                || c.values.iter().any(|(_, v)| v.len() != c.times.len() || v.is_empty())
            {
                notes.push(format!("the shape key track of clip '{id}' was left out: its times or values are damaged"));
                continue;
            }
            self.rig.clips.insert(id.clone(), MorphClip {
                clip: id, times: c.times, values: c.values, speed: c.speed, end: c.end, contacts: c.contacts,
            });
        }
        notes
    }
}

pub(crate) fn handle(
    store: &mut SceneStore,
    cmd: &RigCmd,
    changed_meshes: &mut Vec<String>,
    changed_nodes: &mut Vec<String>,
) -> RezeResult<()> {
    match cmd {
        RigCmd::Skin {
            skeleton_id,
            nodes,
            bones,
            bends,
            detail,
        } => {
            let users = below(&store.state, nodes)?;
            let made = {
                let skeleton = store.state.skeletons.get(skeleton_id).ok_or_else(|| {
                    RezeError::not_found(format!("skeleton '{skeleton_id}' not found"))
                })?;
                skin(&store.state, skeleton, &users, bones, bends, *detail as usize)?
            };
            for (id, data) in made {
                if let Some(m) = store.state.meshes.get_mut(&id) {
                    m.data = Arc::new(data);
                }
                store.state.rig.morphs.remove(&id);
                store.state.dirty_meshes.insert(id.clone());
                changed_meshes.push(id);
            }
            for (node, _) in users {
                if let Some(n) = store.state.nodes.get_mut(&node) {
                    n.skin_id = Some(skeleton_id.clone());
                }
                store.state.dirty_nodes.insert(node.clone());
                changed_nodes.push(node);
            }
            Ok(())
        }
        RigCmd::ImportedMorphs { mesh_id, targets, binding } => {
            store.state.check_imported_weights(mesh_id, binding, targets.len())?;
            let mesh = store.state.meshes.get(mesh_id).ok_or_else(|| RezeError::not_found("missing morph mesh"))?;
            let mut keys = Vec::with_capacity(targets.len());
            for t in targets {
                let key = Morph { name: t.name.clone(), positions: t.positions.clone(), normals: t.normals.clone() };
                if let Some(why) = unfit(&key, mesh.data.positions.len()) {
                    return Err(RezeError::invalid(format!("shape key '{}': {why}", key.name)));
                }
                keys.push(key);
            }
            store.state.rig.morphs.insert(mesh_id.clone(), Arc::new(keys));
            store.state.rig.imported_weights.insert(mesh_id.clone(), Arc::new(binding.clone()));
            store.state.dirty_meshes.insert(mesh_id.clone());
            changed_meshes.push(mesh_id.clone());
            Ok(())
        }
        RigCmd::Morph { name, nodes, x, y, z } => {
            if name.trim().is_empty() {
                return Err(RezeError::invalid("a shape key needs a name"));
            }
            let f = [Formula::compile(x)?, Formula::compile(y)?, Formula::compile(z)?];
            let mut ids: Vec<String> = below(&store.state, nodes)?.into_iter().map(|u| u.1).collect();
            ids.sort();
            ids.dedup();
            for id in ids {
                let data = store.state.meshes[&id].data.clone();
                let key = morph(name, &f, &data)?;
                store.state.rig.put_key(&id, key);
                store.state.dirty_meshes.insert(id.clone());
                changed_meshes.push(id);
            }
            Ok(())
        }
        RigCmd::WeightEdits {
            skeleton_id,
            nodes,
            edits,
        } => {
            if edits.is_empty() {
                return Ok(());
            }
            let users = below(&store.state, nodes)?;
            let joints = &store
                .state
                .skeletons
                .get(skeleton_id)
                .ok_or_else(|| RezeError::not_found(format!("skeleton '{skeleton_id}' not found")))?
                .joints;
            let bone_names: Vec<String> = joints.iter().map(|j| j.name.clone()).collect();
            let parents: Vec<Option<usize>> = joints.iter().map(|j| j.parent_index).collect();
            let bone_refs: Vec<&str> = bone_names.iter().map(String::as_str).collect();
            let mut ids: Vec<String> = users.into_iter().map(|u| u.1).collect();
            ids.sort();
            ids.dedup();
            // all meshes at once, so a seam between two colors stays shut and a mirror finds its other side
            let (mut positions, mut normals, mut indices) = (Vec::new(), Vec::new(), Vec::new());
            let mut w: Vec<Weights> = Vec::new();
            for id in &ids {
                let data = &store.state.meshes[id].data;
                let n = data.positions.len();
                if data.joints.len() != n || data.weights.len() != n {
                    return Err(RezeError::invalid(format!(
                        "mesh '{id}' has no skin weights to edit; run rig.skin before weight_edits"
                    )));
                }
                let first = positions.len() as u32;
                positions.extend_from_slice(&data.positions);
                normals.extend_from_slice(&data.normals);
                indices.extend(data.indices.iter().map(|t| t.map(|i| i + first)));
                w.extend(data.joints.iter().copied().zip(data.weights.iter().copied()));
            }
            let report = apply_edits_report(&positions, &normals, &indices, &mut w, &bone_refs, &parents, edits)
                .map_err(RezeError::invalid)?;
            for mr in &report.mirror_reports {
                if let Some(msg) = mr.summary() {
                    eprintln!("{msg}");
                }
            }
            store.state.rig.mirror_reports.extend(report.mirror_reports);
            validate_weights(&w, positions.len(), bone_refs.len()).map_err(RezeError::invalid)?;
            let mut made = w.into_iter();
            for id in ids {
                let mut data = (*store.state.meshes[&id].data).clone();
                (data.joints, data.weights) = made.by_ref().take(data.positions.len()).unzip();
                data.validate()?;
                if let Some(m) = store.state.meshes.get_mut(&id) {
                    m.data = Arc::new(data);
                }
                store.state.dirty_meshes.insert(id.clone());
                changed_meshes.push(id);
            }
            Ok(())
        }
        RigCmd::FaceShape {
            name,
            nodes,
            preset,
            strength,
        } => {
            let preset = FacePreset::parse(preset).map_err(RezeError::invalid)?;
            let key_name = if name.trim().is_empty() {
                preset.canonical_name()
            } else {
                name.as_str()
            };
            let mut ids: Vec<String> = below(&store.state, nodes)?.into_iter().map(|u| u.1).collect();
            ids.sort();
            ids.dedup();
            for id in ids {
                let data = store.state.meshes[&id].data.clone();
                let key = apply_face_preset(
                    &data.positions,
                    &data.normals,
                    &data.indices,
                    preset,
                    *strength as f32,
                    Some(key_name),
                )
                .map_err(RezeError::invalid)?;
                store.state.rig.put_key(&id, key);
                store.state.dirty_meshes.insert(id.clone());
                changed_meshes.push(id);
            }
            Ok(())
        }
        RigCmd::Blendshape {
            name,
            nodes,
            deformed_mesh,
        } => {
            if name.trim().is_empty() {
                return Err(RezeError::invalid("a shape key needs a name"));
            }
            let deformed = store
                .state
                .meshes
                .get(deformed_mesh)
                .ok_or_else(|| RezeError::not_found(format!("deformed mesh '{deformed_mesh}' not found")))?
                .data
                .clone();
            // a shape made only for this goes again, also when it does not fit
            if !store.state.nodes.values().any(|n| n.mesh_id.as_deref() == Some(deformed_mesh.as_str())) {
                store.state.meshes.remove(deformed_mesh);
            }
            let mut ids: Vec<String> = below(&store.state, nodes)?.into_iter().map(|u| u.1).collect();
            ids.sort();
            ids.dedup();
            for id in ids {
                let data = store.state.meshes[&id].data.clone();
                let key = blendshape_from_deformed(
                    name,
                    &data.positions,
                    &data.normals,
                    &data.indices,
                    &deformed.positions,
                    &deformed.normals,
                    &deformed.indices,
                )
                .map_err(RezeError::invalid)?;
                store.state.rig.put_key(&id, key);
                store.state.dirty_meshes.insert(id.clone());
                changed_meshes.push(id);
            }
            Ok(())
        }
        RigCmd::Binds { skeleton_id, inverse } => {
            let rev = store.state.rev + 1;
            let skeleton = store
                .state
                .skeletons
                .get_mut(skeleton_id)
                .ok_or_else(|| RezeError::not_found(format!("skeleton '{skeleton_id}' not found")))?;
            if inverse.len() != skeleton.joints.len() {
                return Err(RezeError::invalid(format!(
                    "skeleton '{skeleton_id}' has {} joints, not {}",
                    skeleton.joints.len(),
                    inverse.len()
                )));
            }
            if !inverse.iter().flatten().all(|x| x.is_finite()) {
                return Err(RezeError::invalid("an inverse bind matrix has a value that is not a number"));
            }
            for (j, m) in skeleton.joints.iter_mut().zip(inverse) {
                j.inverse_bind_matrix = m.map(|x| x as f32);
            }
            store.state.skel_revs.insert(skeleton_id.clone(), rev);
            Ok(())
        }
        RigCmd::Flex { id, node, from, to, even } => {
            crate::flex::handle(store, (id, node, *even), [from, to], changed_meshes, changed_nodes)
        }
        RigCmd::Clip {
            clip_id,
            times,
            keys,
            ground_speed,
            end,
            contacts,
        } => {
            if !store.state.clips.contains_key(clip_id) {
                return Err(RezeError::not_found(format!("clip '{clip_id}' not found")));
            }
            let fine = |v: &[f64]| v.iter().all(|x| x.is_finite());
            if !fine(times) || times.windows(2).any(|w| w[1] <= w[0]) {
                return Err(RezeError::invalid("the times of a clip have to go up"));
            }
            for k in keys {
                if k.values.len() != times.len() || times.is_empty() || !fine(&k.values) {
                    return Err(RezeError::invalid(format!(
                        "shape key '{}' needs one number for each of the {} times",
                        k.name,
                        times.len()
                    )));
                }
            }
            let duration = store.state.clips[clip_id].duration_s;
            let values = store.state.rig.clip_keys(clip_id, duration, times, keys)?;
            store.state.rig.clips.insert(
                clip_id.clone(),
                MorphClip {
                    clip: clip_id.clone(),
                    times: times.clone(),
                    values,
                    speed: ground_speed.filter(|s| s.is_finite()),
                    end: end.filter(|e| fine(e)),
                    contacts: contacts.iter().filter_map(|c| serde_json::to_value(c).ok()).collect(),
                },
            );
            Ok(())
        }
    }
}

/// `(node, mesh)` for all meshes on or below the given nodes.
/// Uses memoized ancestor lookup so deeply nested scenes stay `O(N)` instead of `O(N * D)`.
fn below(state: &SceneData, nodes: &[String]) -> RezeResult<Vec<(String, String)>> {
    let mut targets = std::collections::HashSet::with_capacity(nodes.len());
    for n in nodes {
        if !state.nodes.contains_key(n) {
            return Err(RezeError::not_found(format!("node '{n}' not found")));
        }
        targets.insert(n.as_str());
    }
    let is_moved = |n: &reze_types::NodeDef| {
        n.translation != [0.0; 3]
            || n.rotation != [0.0, 0.0, 0.0, 1.0]
            || n.scale != [1.0; 3]
            || n.pivot != [0.0; 3]
    };
    // Maps node id -> Some((matched_target, any_moved_up_to_target)) or None if not under any target.
    let mut cache: std::collections::HashMap<&str, Option<(&str, bool)>> =
        std::collections::HashMap::with_capacity(state.nodes.len());
    let mut path: Vec<(&str, bool)> = Vec::new();
    let max_steps = state.nodes.len() + 1;
    let mut out = Vec::new();
    for (id, node) in &state.nodes {
        let Some(mesh) = &node.mesh_id else { continue };
        path.clear();
        let mut at = Some(id.as_str());
        let mut resolved: Option<(&str, bool)> = None;
        let mut steps = 0usize;
        while let Some(cur) = at {
            if let Some(&cached) = cache.get(cur) {
                resolved = cached;
                break;
            }
            let Some(n) = state.nodes.get(cur) else { break };
            let mv = is_moved(n);
            if targets.contains(cur) {
                resolved = Some((cur, mv));
                cache.insert(cur, resolved);
                break;
            }
            path.push((cur, mv));
            steps += 1;
            if steps >= max_steps {
                break;
            }
            at = n.parent.as_deref();
        }
        // Fold back along the walked segment so every ancestor is cached once.
        let mut acc = resolved;
        for &(cur, mv) in path.iter().rev() {
            acc = acc.map(|(t, tmv)| (t, tmv || mv));
            cache.insert(cur, acc);
        }
        if let Some((target, moved)) = acc {
            if moved {
                return Err(RezeError::invalid(format!(
                    "'{target}' stands off the origin; a skinned shape is moved by its bones, so draw it in place and leave out 'at'"
                )));
            }
            out.push((id.clone(), mesh.clone()));
        }
    }
    if out.is_empty() {
        return Err(RezeError::invalid(format!("there is no shape in '{}'", nodes.join(", "))));
    }
    Ok(out)
}

fn default_bones(s: &SkeletonDef) -> Vec<Segment> {
    let place: Vec<DVec3> = s
        .joints
        .iter()
        .map(|j| {
            let m = DMat4::from_cols_array(&j.inverse_bind_matrix.map(f64::from));
            m.inverse().w_axis.truncate()
        })
        .collect();
    let mut out = Vec::new();
    for (i, j) in s.joints.iter().enumerate() {
        let kids: Vec<usize> = (0..place.len()).filter(|k| s.joints[*k].parent_index == Some(i)).collect();
        for k in &kids {
            if place[i].distance(place[*k]) > 1e-6 {
                out.push(Segment { joint: i as u16, a: place[i], b: place[*k] });
            }
        }
        if let (true, Some(p)) = (kids.is_empty(), j.parent_index) {
            // the last joint of a chain reaches a little further the same way
            let b = place[i] + (place[i] - place[p]) * 0.3;
            if b.distance(place[i]) > 1e-6 {
                out.push(Segment { joint: i as u16, a: place[i], b });
            }
        }
    }
    out
}

fn skin(
    state: &SceneData,
    skeleton: &SkeletonDef,
    users: &[(String, String)],
    bones: &[RigBone],
    bends: &[[String; 3]],
    detail: usize,
) -> RezeResult<Vec<(String, MeshData)>> {
    let joint = |name: &str| {
        skeleton
            .joints
            .iter()
            .position(|j| j.name == name)
            .map(|i| i as u16)
            .ok_or_else(|| RezeError::not_found(format!("skeleton '{}' has no joint '{name}'", skeleton.id)))
    };
    let segments = if bones.is_empty() {
        default_bones(skeleton)
    } else {
        bones
            .iter()
            .map(|b| {
                if b.from.iter().chain(&b.to).any(|x| !x.is_finite()) {
                    return Err(RezeError::invalid(format!("bone '{}' has a place that is not a number", b.joint)));
                }
                Ok(Segment { joint: joint(&b.joint)?, a: b.from.into(), b: b.to.into() })
            })
            .collect::<RezeResult<_>>()?
    };
    let middles = bends
        .iter()
        .map(|[m, p, c]| Ok(Middle { middle: joint(m)?, parent: joint(p)?, child: joint(c)? }))
        .collect::<RezeResult<Vec<_>>>()?;
    let mut ids: Vec<&String> = users.iter().map(|u| &u.1).collect();
    ids.sort();
    ids.dedup();
    let mut meshes: Vec<MeshData> = ids.iter().map(|i| (*state.meshes[*i].data).clone()).collect();
    let names = |j: u16| skeleton.joints[j as usize].name.clone();
    let field = Field::build(&pieces(&meshes), &segments, &middles, &names, detail).map_err(RezeError::invalid)?;
    let mut weights = field.weights(&pieces(&meshes));
    // finer triangles where the skin bends; the borders of all meshes split alike
    for _ in 0..5 {
        let total: usize = meshes.iter().map(|m| m.indices.len()).sum();
        if total > MAX_TRIS {
            break;
        }
        let least = (field.size() * 1.5).powi(2);
        let split: Vec<bool> = meshes
            .par_iter_mut()
            .zip(&weights)
            .map(|(m, w)| refine(m, w, least, MAX_CHANGE))
            .collect();
        if !split.contains(&true) {
            break;
        }
        weights = field.weights(&pieces(&meshes));
    }
    let mut out = Vec::new();
    for ((id, mut m), w) in ids.into_iter().zip(meshes).zip(weights) {
        (m.joints, m.weights) = w.into_iter().unzip();
        m.validate()?;
        out.push((id.clone(), m));
    }
    Ok(out)
}

fn pieces(meshes: &[MeshData]) -> Vec<Piece<'_>> {
    meshes
        .iter()
        .map(|m| Piece {
            positions: &m.positions,
            normals: &m.normals,
            indices: &m.indices,
        })
        .collect()
}

/// How much of the skin changes hands between two points.
fn change(a: &Weights, b: &Weights) -> f32 {
    let of = |w: &Weights, j: u16| (0..4).filter(|k| w.0[*k] == j).map(|k| w.1[k]).sum::<f32>();
    let mut kept = 0.0;
    for k in 0..4 {
        if a.1[k] > 0.0 {
            kept += a.1[k].min(of(b, a.0[k]));
        }
    }
    1.0 - kept
}

/// Splits the edges along which the weights change a lot. Which edges depends only on the places
/// and weights of their ends, so neighbors agree and the skin stays closed.
pub(crate) fn refine(m: &mut MeshData, w: &[Weights], least: f64, most: f32) -> bool {
    let long = |m: &MeshData, a: u32, b: u32| {
        let (p, q) = (m.positions[a as usize], m.positions[b as usize]);
        let d: f64 = (0..3).map(|k| (p[k] as f64 - q[k] as f64).powi(2)).sum();
        d > least && change(&w[a as usize], &w[b as usize]) > most
    };
    let mut mids: BTreeMap<(u32, u32), u32> = BTreeMap::new();
    let mut tris = Vec::with_capacity(m.indices.len());
    let mut slots = Vec::with_capacity(m.indices.len());
    for (i, t) in std::mem::take(&mut m.indices).into_iter().enumerate() {
        let mut mid = [None; 3];
        for e in 0..3 {
            let (a, b) = (t[e], t[(e + 1) % 3]);
            // the same order from both sides
            let first = place_key(m.positions[a as usize]) <= place_key(m.positions[b as usize]);
            let (a, b) = if first { (a, b) } else { (b, a) };
            if long(m, a, b) {
                mid[e] = Some(*mids.entry((a, b)).or_insert_with(|| halfway(m, a as usize, b as usize)));
            }
        }
        let before = tris.len();
        match mid {
            [None, None, None] => tris.push(t),
            [Some(ab), Some(bc), Some(ca)] => {
                tris.extend([[t[0], ab, ca], [ab, t[1], bc], [ca, bc, t[2]], [ab, bc, ca]])
            }
            _ => {
                let n = mid.iter().flatten().count();
                // one split edge: it is ab; two: ab and bc
                let r = (0..3)
                    .find(|r| mid[*r].is_some() && (n == 1 || mid[(r + 1) % 3].is_some()))
                    .unwrap_or(0);
                let [a, b, c] = [t[r], t[(r + 1) % 3], t[(r + 2) % 3]];
                match (mid[r], mid[(r + 1) % 3]) {
                    (Some(ab), Some(bc)) => tris.extend([[ab, b, bc], [a, ab, bc], [a, bc, c]]),
                    (Some(ab), None) => tris.extend([[a, ab, c], [ab, b, c]]),
                    _ => tris.push(t),
                }
            }
        }
        let slot = m.mat_slots.get(i).copied().unwrap_or(0);
        slots.resize(slots.len() + tris.len() - before, slot);
    }
    m.indices = tris;
    m.mat_slots = slots;
    !mids.is_empty()
}

fn halfway(m: &mut MeshData, a: usize, b: usize) -> u32 {
    fn mix<const N: usize>(list: &mut Vec<[f32; N]>, a: usize, b: usize, n: usize, unit: bool) {
        if list.len() != n {
            return;
        }
        let (p, q) = (list[a], list[b]);
        let mut x: [f32; N] = std::array::from_fn(|k| (p[k] + q[k]) * 0.5);
        if unit {
            let l = x[..3].iter().map(|x| x * x).sum::<f32>().sqrt();
            if l > 1e-6 {
                x[..3].iter_mut().for_each(|x| *x /= l);
            } else {
                x = p;
            }
        }
        if N == 4 && unit {
            x[3] = p[3];
        }
        list.push(x);
    }
    let n = m.positions.len();
    mix(&mut m.positions, a, b, n, false);
    mix(&mut m.normals, a, b, n, true);
    mix(&mut m.uvs, a, b, n, false);
    if m.uvs1.len()==n && n>0{let(p,q)=(m.uvs1[a],m.uvs1[b]);m.uvs1.push(std::array::from_fn(|k|((p[k] as f64+q[k] as f64)*0.5)as f32));}
    mix(&mut m.colors, a, b, n, false);
    mix(&mut m.tangents, a, b, n, true);
    m.joints.clear();
    m.weights.clear();
    n as u32
}

fn morph(name: &str, f: &[Formula; 3], m: &MeshData) -> RezeResult<Morph> {
    let at = |p: DVec3| DVec3::from_array([0, 1, 2].map(|k| f[k].eval(p.to_array())));
    let e = 1e-5;
    let moved: Vec<([f32; 3], [f32; 3])> = m
        .positions
        .par_iter()
        .zip(&m.normals)
        .map(|(p, n)| {
            let p = DVec3::from_array(p.map(f64::from));
            let n = DVec3::from_array(n.map(f64::from));
            let q = at(p);
            // a normal turns with the surface around it
            let side = |d: DVec3| (at(p + d * e) - at(p - d * e)) / (2.0 * e);
            let u = n.any_orthonormal_vector();
            let w = n.cross(u);
            let turned = side(u).cross(side(w)).normalize_or(n);
            let small = |v: DVec3| v.to_array().map(|x| if x.abs() < 1e-9 { 0.0 } else { x as f32 });
            (small(q - p), small(turned - n))
        })
        .collect();
    if moved.iter().any(|(p, n)| p.iter().chain(n).any(|x| !x.is_finite())) {
        return Err(RezeError::invalid(format!(
            "shape key '{name}' sends a point to infinity; look for a division by zero or the root of a negative number"
        )));
    }
    let (positions, normals) = moved.into_iter().unzip();
    Ok(Morph {
        name: name.into(),
        positions,
        normals,
    })
}

impl SceneData {
    /// Shape keys go by vertex number, so their meshes must keep every vertex as it is.
    pub fn has_shape_keys(&self) -> bool {
        !self.rig.morphs.is_empty()
    }

    /// Shape keys or clip metadata will change the bytes after the base GLB layout.
    pub fn has_glb_extras(&self) -> bool {
        self.has_shape_keys() || !self.rig.clips.is_empty()
    }

    /// Writes a laid out scene with everything that is added to a finished file, and gives its
    /// size. A scene without additions goes straight to disk.
    pub fn write_glb(&self, glb: reze_export::Glb, path: &std::path::Path) -> RezeResult<usize> {
        reze_export::reject_usd_glb_target(path)?;
        if self.has_glb_extras() {
            return self.write_with_extras(glb, path, |_| {});
        }
        let size = glb.size();
        glb.write(path).map_err(|e| RezeError::io(e.to_string()))?;
        Ok(size)
    }

    /// The same, with the SHA-256 of the file.
    pub fn save_glb(&self, glb: reze_export::Glb, path: &std::path::Path) -> RezeResult<(usize, String)> {
        use sha2::Digest;
        reze_export::reject_usd_glb_target(path)?;
        let io = |e: std::io::Error| RezeError::io(e.to_string());
        if !self.has_glb_extras() {
            return Ok((glb.size(), glb.save(path).map_err(io)?));
        }
        let mut sha = sha2::Sha256::new();
        let size = self.write_with_extras(glb, path, |b| sha.update(b))?;
        Ok((size, format!("{:x}", sha.finalize())))
    }

    fn write_with_extras(
        &self,
        glb: reze_export::Glb,
        path: &std::path::Path,
        mut also: impl FnMut(&[u8]),
    ) -> RezeResult<usize> {
        let io = |e: std::io::Error| RezeError::io(e.to_string());
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let out = reze_files::Out::new(path).map_err(io)?;
        let base = reze_files::Out::new(path).map_err(io)?;
        if base.path() == path {
            let bytes = self.finish_glb(glb.to_vec())?;
            also(&bytes);
            reze_files::write(path, &bytes).map_err(io)?;
            return Ok(bytes.len());
        }
        glb.write(base.path()).map_err(io)?;
        let meshes = self.shape_streams();
        let clips: Vec<MorphClip> = self
            .rig
            .clips
            .values()
            .filter(|c| self.clips.contains_key(&c.clip))
            .cloned()
            .collect();
        let mut file = std::fs::File::create(out.path()).map_err(io)?;
        let size = add_morphs_stream_with_weights(base.path(), &mut file, meshes, &clips, also)
            .map_err(RezeError::invalid)?;
        file.sync_all().map_err(io)?;
        drop(file);
        drop(base);
        out.done().map_err(io)?;
        Ok(size)
    }
}
