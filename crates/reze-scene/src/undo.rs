use crate::SceneData;
use reze_ops::ParamBindingSource;
use reze_types::{ClipDef, MatId, MaterialDef, SkeletonDef, TexId, TextureDef, GeneratedTextureMaps};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct SceneDelta {
    pub rev: u64,
    pub next_ids: (u64, u64, u64, u64, u64, u64),
    pub materials: Vec<(String, Option<(MatId, MaterialDef)>)>,
    pub textures: Vec<(String, Option<(TexId, TextureDef, Arc<GeneratedTextureMaps>)>)>,
    pub meshes: Vec<(String, Option<crate::MeshEntry>)>,
    pub nodes: Vec<(String, Option<reze_types::NodeDef>)>,
    pub skeletons: Vec<(String, Option<SkeletonDef>)>,
    pub clips: Vec<(String, Option<ClipDef>)>,
    pub attached: Vec<(String, Option<reze_types::Attachment>)>,
    pub(crate) morphs: Vec<(String, Option<Arc<Vec<reze_creature::glb::Morph>>>)>,
    pub(crate) imported_weights: Vec<(String, Option<Arc<reze_types::morph::Binding>>)>,
    pub(crate) morph_clips: Vec<(String, Option<reze_creature::glb::MorphClip>)>,
    pub params: Vec<(String, Option<serde_json::Value>)>,
    pub param_sources: Option<Vec<ParamBindingSource>>,
    pub part_revs: Vec<(String, Option<u64>)>,
    pub mesh_revs: Vec<(String, Option<u64>)>,
    pub mat_revs: Vec<(String, Option<u64>)>,
    pub clip_revs: Vec<(String, Option<u64>)>,
    pub tex_revs: Vec<(String, Option<u64>)>,
    pub skel_revs: Vec<(String, Option<u64>)>,
}

fn diff_map<V: Clone + PartialEq>(
    target_state: &BTreeMap<String, V>,
    other_state: &BTreeMap<String, V>,
) -> Vec<(String, Option<V>)> {
    let mut changes = Vec::new();
    for (k, tv) in target_state {
        match other_state.get(k) {
            Some(ov) if ov == tv => {}
            _ => changes.push((k.clone(), Some(tv.clone()))),
        }
    }
    for k in other_state.keys() {
        if !target_state.contains_key(k) {
            changes.push((k.clone(), None));
        }
    }
    changes
}

/// By pointer: every change to the keys of a mesh makes a new list.
fn diff_shared<V>(
    target_state: &BTreeMap<String, Arc<V>>,
    other_state: &BTreeMap<String, Arc<V>>,
) -> Vec<(String, Option<Arc<V>>)> {
    let kept = target_state
        .iter()
        .filter(|(k, tv)| !other_state.get(*k).is_some_and(|ov| Arc::ptr_eq(ov, tv)))
        .map(|(k, tv)| (k.clone(), Some(tv.clone())));
    let gone = other_state.keys().filter(|k| !target_state.contains_key(*k)).map(|k| (k.clone(), None));
    kept.chain(gone).collect()
}

fn diff_meshes(
    target_state: &BTreeMap<String, crate::MeshEntry>,
    other_state: &BTreeMap<String, crate::MeshEntry>,
) -> Vec<(String, Option<crate::MeshEntry>)> {
    let mut changes = Vec::new();
    for (k, tv) in target_state {
        let same = match other_state.get(k) {
            Some(ov) => {
                ov.id == tv.id
                    && ov.handle == tv.handle
                    && ov.closed == tv.closed
                    && ov.material_id == tv.material_id
                    && (Arc::ptr_eq(&ov.recipe, &tv.recipe) || ov.recipe == tv.recipe)
                    && Arc::ptr_eq(&ov.data, &tv.data)
            }
            None => false,
        };
        if !same {
            changes.push((k.clone(), Some(tv.clone())));
        }
    }
    for k in other_state.keys() {
        if !target_state.contains_key(k) {
            changes.push((k.clone(), None));
        }
    }
    changes
}

fn diff_textures(
    target_state: &BTreeMap<String, (TexId, TextureDef, Arc<GeneratedTextureMaps>)>,
    other_state: &BTreeMap<String, (TexId, TextureDef, Arc<GeneratedTextureMaps>)>,
) -> Vec<(String, Option<(TexId, TextureDef, Arc<GeneratedTextureMaps>)>)> {
    let mut changes = Vec::new();
    for (k, tv) in target_state {
        let same = match other_state.get(k) {
            Some(ov) => ov.0 == tv.0 && ov.1 == tv.1 && ov.2.content_hash == tv.2.content_hash,
            None => false,
        };
        if !same {
            changes.push((k.clone(), Some(tv.clone())));
        }
    }
    for k in other_state.keys() {
        if !target_state.contains_key(k) {
            changes.push((k.clone(), None));
        }
    }
    changes
}

fn apply_map_delta<V: Clone>(map: &mut BTreeMap<String, V>, changes: &[(String, Option<V>)]) {
    for (k, v_opt) in changes {
        match v_opt {
            Some(v) => {
                map.insert(k.clone(), v.clone());
            }
            None => {
                map.remove(k);
            }
        }
    }
}

impl SceneDelta {
    /// Produces a delta that transforms `from` into `to` (i.e. applying this delta to `from` yields `to`).
    pub fn from_to(from: &SceneData, to: &SceneData) -> Self {
        Self {
            rev: to.rev,
            next_ids: (
                to.node_ids.next_raw,
                to.mesh_ids.next_raw,
                to.mat_ids.next_raw,
                to.clip_ids.next_raw,
                to.tex_ids.next_raw,
                to.skel_ids.next_raw,
            ),
            materials: diff_map(&to.materials, &from.materials),
            textures: diff_textures(&to.textures, &from.textures),
            meshes: diff_meshes(&to.meshes, &from.meshes),
            nodes: diff_map(&to.nodes, &from.nodes),
            skeletons: diff_map(&to.skeletons, &from.skeletons),
            clips: diff_map(&to.clips, &from.clips),
            attached: diff_map(&to.attached, &from.attached),
            morphs: diff_shared(&to.rig.morphs, &from.rig.morphs),
            imported_weights: diff_shared(&to.rig.imported_weights, &from.rig.imported_weights),
            morph_clips: diff_map(&to.rig.clips, &from.rig.clips),
            params: diff_map(&to.params, &from.params),
            param_sources: if to.param_sources != from.param_sources {
                Some(to.param_sources.clone())
            } else {
                None
            },
            part_revs: diff_map(&to.part_revs, &from.part_revs),
            mesh_revs: diff_map(&to.mesh_revs, &from.mesh_revs),
            mat_revs: diff_map(&to.mat_revs, &from.mat_revs),
            clip_revs: diff_map(&to.clip_revs, &from.clip_revs),
            tex_revs: diff_map(&to.tex_revs, &from.tex_revs),
            skel_revs: diff_map(&to.skel_revs, &from.skel_revs),
        }
    }

    /// Restore historical content and stamps for detached history inspection.
    pub fn apply_to(&self, state: &mut SceneData) {
        self.apply_content(state);
        state.rev = self.rev;
        apply_map_delta(&mut state.part_revs, &self.part_revs);
        apply_map_delta(&mut state.mesh_revs, &self.mesh_revs);
        apply_map_delta(&mut state.mat_revs, &self.mat_revs);
        apply_map_delta(&mut state.clip_revs, &self.clip_revs);
        apply_map_delta(&mut state.tex_revs, &self.tex_revs);
        apply_map_delta(&mut state.skel_revs, &self.skel_revs);
    }

    /// Commit a historical content delta at an already allocated fresh revision.
    pub(crate) fn apply_live(&self, state: &mut SceneData) {
        self.apply_content(state);
        let rev = state.rev;
        macro_rules! stamp {
            ($map:ident, $items:ident, $stamps:ident) => {
                for (name, _) in &self.$items { state.$map.insert(name.clone(), rev); }
                for (name, _) in &self.$stamps { state.$map.insert(name.clone(), rev); }
            };
        }
        stamp!(part_revs, nodes, part_revs);
        stamp!(mesh_revs, meshes, mesh_revs);
        stamp!(mat_revs, materials, mat_revs);
        stamp!(clip_revs, clips, clip_revs);
        stamp!(tex_revs, textures, tex_revs);
        stamp!(skel_revs, skeletons, skel_revs);
    }

    fn apply_content(&self, state: &mut SceneData) {
        state.node_ids.next_raw = self.next_ids.0;
        state.mesh_ids.next_raw = self.next_ids.1;
        state.mat_ids.next_raw = self.next_ids.2;
        state.clip_ids.next_raw = self.next_ids.3;
        state.tex_ids.next_raw = self.next_ids.4;
        state.skel_ids.next_raw = self.next_ids.5;

        apply_map_delta(&mut state.materials, &self.materials);
        for (k, v_opt) in &self.materials {
            state.mat_ids.remove_by_name(k);
            if let Some((h, _)) = v_opt {
                let _ = state.mat_ids.insert_existing(k.clone(), *h, h.0);
            }
        }

        apply_map_delta(&mut state.textures, &self.textures);
        for (k, v_opt) in &self.textures {
            state.tex_ids.remove_by_name(k);
            if let Some((h, _, _)) = v_opt {
                let _ = state.tex_ids.insert_existing(k.clone(), *h, h.0);
            }
        }

        apply_map_delta(&mut state.meshes, &self.meshes);
        for (k, v_opt) in &self.meshes {
            state.mesh_ids.remove_by_name(k);
            if let Some(m) = v_opt {
                let _ = state.mesh_ids.insert_existing(k.clone(), m.handle, m.handle.0);
            }
        }

        apply_map_delta(&mut state.nodes, &self.nodes);
        for (k, v_opt) in &self.nodes {
            state.node_ids.remove_by_name(k);
            if let Some(n) = v_opt {
                let _ = state.node_ids.insert_existing(k.clone(), n.handle, n.handle.0);
            }
        }

        apply_map_delta(&mut state.skeletons, &self.skeletons);
        for (k, v_opt) in &self.skeletons {
            state.skel_ids.remove_by_name(k);
            if let Some(s) = v_opt {
                let _ = state.skel_ids.insert_existing(k.clone(), s.handle, s.handle.0);
            }
        }

        apply_map_delta(&mut state.attached, &self.attached);
        apply_map_delta(&mut state.clips, &self.clips);
        for (k, v_opt) in &self.clips {
            state.clip_ids.remove_by_name(k);
            if let Some(c) = v_opt {
                let _ = state.clip_ids.insert_existing(k.clone(), c.handle, c.handle.0);
            }
        }

        apply_map_delta(&mut state.rig.morphs, &self.morphs);
        apply_map_delta(&mut state.rig.imported_weights, &self.imported_weights);
        apply_map_delta(&mut state.rig.clips, &self.morph_clips);
        apply_map_delta(&mut state.params, &self.params);
        if let Some(ref ps) = self.param_sources {
            state.param_sources = ps.clone();
        }

        state.dirty_meshes.clear();
        state.dirty_nodes.clear();
        for k in self.meshes.iter().map(|(k, _)| k).chain(self.morphs.iter().map(|(k, _)| k)) {
            state.dirty_meshes.insert(k.clone());
        }
        for (k, _) in &self.nodes {
            state.dirty_nodes.insert(k.clone());
        }
    }
}

#[derive(Debug, Clone)]
pub struct UndoDeltaEntry {
    pub undo: SceneDelta,
    pub redo: SceneDelta,
    pub op_log_len: usize,
}

#[derive(Debug, Clone)]
pub struct RedoDeltaEntry {
    pub undo: SceneDelta,
    pub redo: SceneDelta,
    pub delta_ops: Vec<String>,
}

/// Bounded delta-compacted CoW undo ring.
#[derive(Debug, Clone)]
pub struct UndoRing<T> {
    pub max_len: usize,
    pub entries: VecDeque<T>,
}

impl<T> Default for UndoRing<T> {
    fn default() -> Self {
        Self::new(128)
    }
}

impl<T> UndoRing<T> {
    pub fn new(max_len: usize) -> Self {
        Self {
            max_len: max_len.max(1),
            entries: VecDeque::new(),
        }
    }

    pub fn set_max_len(&mut self, max_len: usize) {
        self.max_len = max_len.max(1);
        while self.entries.len() > self.max_len {
            self.entries.pop_front();
        }
    }

    pub fn push(&mut self, item: T) {
        while self.entries.len() >= self.max_len {
            self.entries.pop_front();
        }
        self.entries.push_back(item);
    }

    pub fn pop(&mut self) -> Option<T> {
        self.entries.pop_back()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod default_capacity_tests {
    #[test]
    fn undo_ring_default_is_bounded_and_supports_push_pop() {
        let mut ring = super::UndoRing::<usize>::default();
        assert_eq!(ring.max_len, 128);

        for value in 0..=ring.max_len {
            ring.push(value);
        }

        assert_eq!(ring.len(), ring.max_len);
        assert_eq!(ring.entries.front(), Some(&1));
        assert_eq!(ring.pop(), Some(ring.max_len));
    }
}
