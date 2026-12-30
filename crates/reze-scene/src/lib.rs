pub mod ahead;
mod declarations;
pub mod bare;
mod attach;
pub mod concurrency;
pub mod disk_cache;
pub mod glb_import;
pub mod ik;
pub mod laying;
pub mod macros;
pub mod nothing;
mod flex;
pub mod rig_handler;
pub mod skin_lod_handler;
pub mod spatial;
pub mod tex_handler;
pub mod undo;
pub mod wal;
mod wal_stage;
pub mod wal_blob;
pub mod win32_loader;

pub use reze_expr;

use glam::{DMat4, DQuat, DVec3};
use reze_geom::eval_geom_op;
use reze_kernel_abi::REZE_OK;
use reze_ops::{GeomOp, MeshDefSnapshot, ParamBindingSource, SceneSnapshot};
use reze_protocol::{
    AnchorKind, AttachSpec, InspectMode, ParsedWireRequest, PreviewMode, Request, Response,
    RotationInput, SceneStats, TransformMode,
};
use reze_types::units::{axis_angle_to_quat, normalize_f64, normalize_quat, parse_rotation_quat};
use reze_types::{
    ClipDef, ClipId, ClipPath, ClipTrack, ErrorCode, ExportMeshEntry, ExportSceneView,
    GeneratedTextureMaps, IdMap, MatId, MaterialDef, MeshData, MeshId, NodeDef, PartId,
    RezeError, RezeResult, ScalarInput, SkelId, SkeletonDef, TexId, TextureDef, SCENE_SCHEMA_V1,
};
use rayon::prelude::*;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct MeshEntry {
    pub id: String,
    pub handle: MeshId,
    pub closed: bool,
    pub material_id: Option<String>,
    pub recipe: Arc<GeomOp>,
    pub data: Arc<MeshData>,
}

#[derive(Debug, Clone, Default)]
pub struct SceneData {
    pub rev: u64,
    pub mat_ids: IdMap<MatId>,
    pub mesh_ids: IdMap<MeshId>,
    pub node_ids: IdMap<PartId>,
    pub clip_ids: IdMap<ClipId>,
    pub tex_ids: IdMap<TexId>,
    pub skel_ids: IdMap<SkelId>,
    pub materials: BTreeMap<String, (MatId, MaterialDef)>,
    pub textures: BTreeMap<String, (TexId, TextureDef, Arc<GeneratedTextureMaps>)>,
    pub meshes: BTreeMap<String, MeshEntry>,
    pub nodes: BTreeMap<String, NodeDef>,
    pub skeletons: BTreeMap<String, SkeletonDef>,
    pub clips: BTreeMap<String, ClipDef>,
    /// Lights and cameras by node.
    pub attached: BTreeMap<String, reze_types::Attachment>,
    pub params: BTreeMap<String, serde_json::Value>,
    pub param_sources: Vec<ParamBindingSource>,
    pub part_revs: BTreeMap<String, u64>,
    pub mesh_revs: BTreeMap<String, u64>,
    pub mat_revs: BTreeMap<String, u64>,
    pub clip_revs: BTreeMap<String, u64>,
    pub tex_revs: BTreeMap<String, u64>,
    pub skel_revs: BTreeMap<String, u64>,
    pub dirty_meshes: BTreeSet<String>,
    pub dirty_nodes: BTreeSet<String>,
    pub rig: rig_handler::RigExtras,
    /// The most triangles the model may have. Brick scans stay flat when their courses would pass it.
    pub triangle_limit: Option<usize>,
}

impl SceneData {
    pub fn as_export_view(&self) -> ExportSceneView<'_> {
        ExportSceneView {
            materials: self
                .materials
                .values()
                .map(|(id, m)| (*id, m))
                .collect(),
            textures: self
                .textures
                .iter()
                .map(|(k, (_, _, maps))| (k.as_str(), &**maps))
                .collect(),
            meshes: self
                .meshes
                .values()
                .map(|m| ExportMeshEntry {
                    id: &m.id,
                    handle: m.handle,
                    material_id: m.material_id.as_deref(),
                    data: &m.data,
                })
                .collect(),
            nodes: self.nodes.values().collect(),
            skeletons: self
                .skeletons
                .values()
                .map(|s| (s.handle, s))
                .collect(),
            clips: self.clips.values().collect(),
            attached: Some(&self.attached),
        }
    }

    pub fn to_snapshot(&self) -> SceneSnapshot {
        let mut materials: Vec<(MatId, MaterialDef)> =
            self.materials.values().cloned().collect();
        materials.sort_by_key(|(id, _)| *id);

        let mut textures: Vec<(TexId, TextureDef)> = self
            .textures
            .values()
            .map(|(id, def, _)| (*id, def.clone()))
            .collect();
        textures.sort_by_key(|(id, _)| *id);

        // Procedural hashes depend on recipes; baked hashes include mesh inputs.
        let baked_texture_maps = self.textures.iter()
            .filter(|(_, (_, def, maps))| {
                reze_tex::uses_pictures(&def.recipe) || reze_tex::recipe_content_hash(def)
                    .map_or(true, |h| maps.content_hash != reze_tex::with_extensions(h, &def.recipe))
            })
            .map(|(id, (_, _, maps))| (id.clone(), (**maps).clone()))
            .collect();

        let mut meshes: Vec<(MeshId, MeshDefSnapshot)> = self
            .meshes
            .values()
            .map(|m| {
                (
                    m.handle,
                    MeshDefSnapshot {
                        id: m.id.clone(),
                        handle: m.handle,
                        closed: m.closed,
                        material_id: m.material_id.clone(),
                        recipe: (*m.recipe).clone(),
                        data: (*m.data).clone(),
                    },
                )
            })
            .collect();
        meshes.sort_by_key(|(id, _)| *id);

        let mut nodes: Vec<NodeDef> = self.nodes.values().cloned().collect();
        nodes.sort_by_key(|n| n.handle);

        let mut skeletons: Vec<(SkelId, SkeletonDef)> = self
            .skeletons
            .values()
            .map(|s| (s.handle, s.clone()))
            .collect();
        skeletons.sort_by_key(|(id, _)| *id);

        let mut clips: Vec<ClipDef> = self.clips.values().cloned().collect();
        clips.sort_by_key(|c| c.handle);

        SceneSnapshot {
            schema: SCENE_SCHEMA_V1.to_string(),
            rev: self.rev,
            next_part_id: self.node_ids.next_raw,
            next_mesh_id: self.mesh_ids.next_raw,
            next_mat_id: self.mat_ids.next_raw,
            next_clip_id: self.clip_ids.next_raw,
            next_tex_id: self.tex_ids.next_raw,
            next_skel_id: self.skel_ids.next_raw,
            materials,
            textures,
            baked_texture_maps,
            meshes,
            nodes,
            skeletons,
            clips,
            shape_keys: self.rig.saved_keys(&self.meshes),
            imported_weights: self.rig.imported_weights.iter().map(|(id, w)| (id.clone(), (**w).clone())).collect(),
            shape_tracks: self.rig.saved_tracks(&self.clips),
            attached: self.attached.clone(),
            params: self.params.clone(),
            param_sources: self.param_sources.clone(),
        }
    }

    // Reject damaged/mismatched embedded maps rather than substituting procedural content.
    fn validate_saved_texture_maps(def: &TextureDef, maps: &GeneratedTextureMaps) -> RezeResult<()> {
        let invalid = |detail: &str| RezeError::texture(format!("saved texture '{}': {detail}", def.id));
        if maps.size != def.size || !reze_tex::valid_texture_size(maps.size) {
            return Err(invalid("map size does not match a supported texture size"));
        }
        let digest = maps.content_hash.split(';').next().unwrap_or_default();
        // The recipe of a texture with pictures may match or not: the files can have changed since.
        let pictures = reze_tex::uses_pictures(&def.recipe);
        let procedural = !pictures && reze_tex::recipe_content_hash(def).is_ok_and(|h| digest == h);
        let named_by = |r: &reze_types::TextureRecipe| maps.content_hash == reze_tex::with_extensions(digest.to_owned(), r);
        let known = match &def.recipe {
            // Older saves included procedural maps whose extension suffix changed the key.
            r if procedural => maps.content_hash != digest && named_by(r),
            // Mesh bakes store a synthetic composite but take extensions from its base.
            r @ reze_types::TextureRecipe::Composite { base, .. } => maps.content_hash == digest || named_by(r) || named_by(base),
            r => maps.content_hash == digest || named_by(r),
        };
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) || !known {
            return Err(invalid("invalid baked texture content hash"));
        }
        for (role, bytes) in [("albedo", &maps.albedo_png), ("normal", &maps.normal_png), ("orm", &maps.orm_png)] {
            if reze_tex::picture::is_jpeg(bytes) {
                if reze_tex::picture::jpeg_frame(bytes) != Some((maps.size, maps.size, 3)) {
                    return Err(invalid(&format!("{role} JPEG must be matching RGB8")));
                }
                reze_tex::picture::Picture::decode(bytes, role).map_err(|e| invalid(&e.to_string()))?;
                continue;
            }
            let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
            let mut reader = decoder.read_info().map_err(|e| invalid(&format!("{role} PNG header: {e}")))?;
            let info = reader.info();
            // Only the albedo can carry opacity or a one-channel tintable
            // grain. Normals and packed material data always require RGB.
            let channels = match (role, info.color_type) {
                (_, png::ColorType::Rgb) => 3,
                ("albedo", png::ColorType::Rgba) => 4,
                ("albedo", png::ColorType::Grayscale) if procedural && matches!(&def.recipe,
                    reze_types::TextureRecipe::Mat { name, path: None, .. } if name.starts_with("tint_")) => 1,
                _ => return Err(invalid(&format!("unsupported {role} PNG channels"))),
            };
            let expected = maps.size as usize * maps.size as usize * channels;
            if info.width != maps.size || info.height != maps.size
                || info.bit_depth != png::BitDepth::Eight || reader.output_buffer_size() != Some(expected) {
                return Err(invalid(&format!("{role} PNG must have matching dimensions and 8-bit samples")));
            }
            let mut raw = vec![0; expected];
            reader.next_frame(&mut raw).map_err(|e| invalid(&format!("{role} PNG frame: {e}")))?;
            reader.finish().map_err(|e| invalid(&format!("{role} PNG end: {e}")))?;
        }
        Ok(())
    }

    pub fn from_snapshot(snap: SceneSnapshot) -> RezeResult<Self> {
        Self::open_snapshot(snap).map(|(data, _)| data)
    }

    /// The scene, and what in the file was damaged and left out.
    pub fn open_snapshot(snap: SceneSnapshot) -> RezeResult<(Self, Vec<String>)> {
        if snap.schema != SCENE_SCHEMA_V1 {
            return Err(RezeError::parse(format!(
                "unsupported scene schema '{}', expected '{SCENE_SCHEMA_V1}'",
                snap.schema
            )));
        }
        let mut data = SceneData {
            rev: snap.rev,
            ..Default::default()
        };
        data.mat_ids.next_raw = snap.next_mat_id.max(1);
        data.mesh_ids.next_raw = snap.next_mesh_id.max(1);
        data.node_ids.next_raw = snap.next_part_id.max(1);
        data.clip_ids.next_raw = snap.next_clip_id.max(1);
        data.tex_ids.next_raw = snap.next_tex_id.max(1);
        data.skel_ids.next_raw = snap.next_skel_id.max(1);

        for (mid, mat) in snap.materials {
            if mat.imported.is_some() { mat.validate_imported().map_err(RezeError::parse)?; }
            data.mat_ids.insert_existing(mat.id.clone(), mid, mid.0)?;
            data.mat_revs.insert(mat.id.clone(), snap.rev);
            data.materials.insert(mat.id.clone(), (mid, mat));
        }
        let mut baked = snap.baked_texture_maps;
        let texture_inputs: Vec<_> = snap.textures.into_iter().map(|(tid, tdef)| {
            let saved = baked.remove(&tdef.id);
            (tid, tdef, saved)
        }).collect();
        if let Some(id) = baked.keys().next() {
            return Err(RezeError::parse(format!("baked texture '{id}' has no texture definition")));
        }
        let made: Vec<_> = texture_inputs.into_par_iter().map(|(tid, tdef, saved)| {
            let maps = match saved {
                Some(maps) => {
                    Self::validate_saved_texture_maps(&tdef, &maps)?;
                    maps
                }
                None => reze_tex::generate_textures(&tdef)?,
            };
            Ok((tid, tdef, maps))
        }).collect::<Vec<RezeResult<_>>>();
        for made in made {
            let (tid, tdef, maps) = made?;
            data.tex_ids.insert_existing(tdef.id.clone(), tid, tid.0)?;
            data.tex_revs.insert(tdef.id.clone(), snap.rev);
            data.textures.insert(tdef.id.clone(), (tid, tdef, maps.into()));
        }
        for (mesh_id, msnap) in snap.meshes {
            msnap.data.validate()?;
            data.mesh_ids
                .insert_existing(msnap.id.clone(), mesh_id, mesh_id.0)?;
            data.mesh_revs.insert(msnap.id.clone(), snap.rev);
            data.meshes.insert(
                msnap.id.clone(),
                MeshEntry {
                    id: msnap.id,
                    handle: mesh_id,
                    closed: msnap.closed,
                    material_id: msnap.material_id,
                    recipe: Arc::new(msnap.recipe),
                    data: Arc::new(msnap.data),
                },
            );
        }
        for n in snap.nodes {
            data.node_ids
                .insert_existing(n.id.clone(), n.handle, n.handle.0)?;
            data.part_revs.insert(n.id.clone(), snap.rev);
            data.nodes.insert(n.id.clone(), n);
        }
        // Validate DAG on loaded nodes
        for id in data.nodes.keys() {
            data.check_dag_node(id)?;
        }
        for (sid, sdef) in snap.skeletons {
            data.skel_ids.insert_existing(sdef.id.clone(), sid, sid.0)?;
            data.skel_revs.insert(sdef.id.clone(), snap.rev);
            data.skeletons.insert(sdef.id.clone(), sdef);
        }
        for c in snap.clips {
            data.clip_ids
                .insert_existing(c.id.clone(), c.handle, c.handle.0)?;
            data.clip_revs.insert(c.id.clone(), snap.rev);
            data.clips.insert(c.id.clone(), c);
        }
        // older versions kept the light of a deleted part
        data.attached = snap.attached;
        data.attached.retain(|part, _| data.nodes.contains_key(part));
        data.params = snap.params;
        data.param_sources = snap.param_sources;
        let notes = data.restore_shapes(snap.shape_keys, snap.shape_tracks);
        for (mesh, binding) in snap.imported_weights {
            data.check_imported_weights(&mesh, &binding, data.rig.morphs.get(&mesh).map_or(0, |m| m.len()))?;
            data.rig.imported_weights.insert(mesh, Arc::new(binding));
        }
        Ok((data, notes))
    }

    // Traversal is local to this delete, independent of prior accesses in the batch.
    fn subtree_ids(&self, root: &str) -> Vec<String> {
        let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for node in self.nodes.values() {
            if let Some(parent) = node.parent.as_deref() {
                children.entry(parent).or_default().push(&node.id);
            }
        }
        let mut ids = vec![root.to_owned()];
        let mut i = 0;
        while i < ids.len() {
            if let Some(group) = children.remove(ids[i].as_str()) {
                ids.extend(group.into_iter().map(str::to_owned));
            }
            i += 1;
        }
        ids
    }

    fn check_dag_node(&self, start_id: &str) -> RezeResult<()> {
        let mut cur = Some(start_id);
        let mut steps = 0usize;
        let max_steps = self.nodes.len() + 1;
        while let Some(nid) = cur {
            let node = self
                .nodes
                .get(nid)
                .ok_or_else(|| RezeError::not_found(format!("missing node '{nid}'")))?;
            steps += 1;
            if steps > max_steps {
                return Err(RezeError::new(
                    ErrorCode::CycleDetected,
                    format!("cycle detected in node hierarchy at '{nid}'"),
                ));
            }
            cur = node.parent.as_deref();
        }
        Ok(())
    }

    fn would_create_cycle(&self, child_id: &str, proposed_parent: Option<&str>) -> RezeResult<()> {
        let mut cur = proposed_parent;
        let mut steps = 0usize;
        let limit = self.nodes.len() + 2;
        while let Some(pid) = cur {
            if pid == child_id {
                return Err(RezeError::new(
                    ErrorCode::CycleDetected,
                    format!("reparenting '{child_id}' under '{pid}' creates a cycle"),
                ));
            }
            let pnode = self
                .nodes
                .get(pid)
                .ok_or_else(|| RezeError::not_found(format!("parent node '{pid}' not found")))?;
            steps += 1;
            if steps > limit {
                return Err(RezeError::new(
                    ErrorCode::CycleDetected,
                    "cycle detected in parent chain",
                ));
            }
            cur = pnode.parent.as_deref();
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct ActiveBatch {
    checkpoint: SceneData,
    op_log_len: usize,
    raw_ops: Vec<serde_json::Value>,
    changed_meshes: BTreeSet<String>,
    changed_nodes: BTreeSet<String>,
    warnings: Vec<String>,
    start_rev: u64,
}

struct SendKernelHost(Option<win32_loader::KernelHost>);
// SAFETY: Win32 HMODULE / GetProcAddress pointers are process-global; `SceneStore` requires `&mut self` (or external Mutex) for access.
unsafe impl Send for SendKernelHost {}

pub struct SceneStore {
    pub state: SceneData,
    pub undo_ring: undo::UndoRing<undo::UndoDeltaEntry>,
    redo_ring: undo::UndoRing<undo::RedoDeltaEntry>,
    active_batch: Option<ActiveBatch>,
    op_log: Vec<String>,
    pub record_op_log: bool,
    /// True while a kept log is read back: glow below 0, which older versions took, becomes 0 with a warning.
    pub reading_old_log: bool,
    pub max_undo: usize,
    pub last_committed_wal_frame: Option<String>,
    /// Imported immutable material payloads need a durable WAL blob scheme (not implemented yet).
    wal_import_refusal: bool,
    wal_pending: Option<wal_stage::PendingWal>,
    wal_captured_glbs: BTreeMap<String, Arc<[u8]>>,
    pub texture_cache: reze_tex::TextureCache,
    texture_inputs: tex_handler::TextureInputs,
    ahead: ahead::Shapes,
    pub param_graph: reze_expr::ParamGraph,
    kernel_host: SendKernelHost,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub kernel_abi_version: u32,
    pub build_tool_invocations: u64,
    /// Highest revision ever issued. Never rewinds, so one number never names two different scenes.
    max_rev: u64,
}

impl Default for SceneStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SceneStore {
    /// Glow an export has to change, for its answer.
    pub fn glow_warnings(&self) -> Vec<String> {
        reze_export::glow_warnings(self.state.materials.values().map(|(_, m)| m))
    }

    pub fn new() -> Self {
        Self {
            state: SceneData::default(),
            undo_ring: undo::UndoRing::new(128),
            redo_ring: undo::UndoRing::new(128),
            active_batch: None,
            op_log: Vec::new(),
            record_op_log: true,
            reading_old_log: false,
            max_undo: 128,
            last_committed_wal_frame: None,
            wal_import_refusal: false,
            wal_pending: None,
            wal_captured_glbs: BTreeMap::new(),
            texture_cache: reze_tex::TextureCache::new(),
            texture_inputs: Default::default(),
            ahead: ahead::Shapes::default(),
            param_graph: reze_expr::ParamGraph::new(),
            kernel_host: SendKernelHost(win32_loader::KernelHost::new().ok()),
            cache_hits: 0,
            cache_misses: 0,
            kernel_abi_version: 1,
            build_tool_invocations: 0,
            max_rev: 0,
        }
    }

    /// Session policy set by the daemon before WAL recovery or mutation.
    /// Not persisted in scene snapshots; SaveScene and standalone no-WAL imports remain supported.
    pub fn set_wal_import_refusal(&mut self, enabled: bool) {
        self.wal_import_refusal = enabled;
    }

    /// Install only verified internal captures on the isolated WAL stage/replay.
    /// The daemon invokes this after hashing sidecar content; raw import will
    /// consume the exact Arc, never reopen the original caller path.
    pub fn install_wal_captured_imports(&mut self, captures: BTreeMap<String, Arc<[u8]>>) -> RezeResult<()> {
        use sha2::{Digest, Sha256};
        for (name, bytes) in &captures {
            if name != &format!("wal:{:x}", Sha256::digest(bytes.as_ref())) {
                return Err(RezeError::invalid(format!("WAL captured GLB '{}' digest mismatch", name)));
            }
        }
        self.wal_captured_glbs = captures;
        Ok(())
    }
    pub fn clear_wal_captured_imports(&mut self) {
        self.wal_captured_glbs.clear();
    }

    /// Revision numbers only go up, so one number never names two scenes.
    fn bump_rev(&mut self) {
        self.max_rev = self.max_rev.max(self.state.rev) + 1;
        self.state.rev = self.max_rev;
    }

    fn publish_replacement(&mut self, mut next: SceneData, rev: u64) {
        macro_rules! stamp_all {
            ($map:ident, $items:ident) => {
                for name in self.state.$map.keys().chain(self.state.$items.keys()) {
                    next.$map.insert(name.clone(), rev);
                }
                for name in next.$items.keys() { next.$map.insert(name.clone(), rev); }
                for stamp in next.$map.values_mut() { *stamp = rev; }
            };
        }
        stamp_all!(part_revs, nodes);
        stamp_all!(mesh_revs, meshes);
        stamp_all!(mat_revs, materials);
        stamp_all!(clip_revs, clips);
        stamp_all!(tex_revs, textures);
        stamp_all!(skel_revs, skeletons);
        next.rev = rev;
        self.max_rev = rev;
        self.state = next;
    }

    pub fn rebuild_param_graph(&mut self) {
        self.param_graph.clear();
        for src in &self.state.param_sources {
            let (key, raw) = match src {
                ParamBindingSource::Mesh { id, recipe_json, .. } => {
                    (format!("mesh:{id}"), recipe_json)
                }
                ParamBindingSource::Node { id, raw_request_json } => {
                    (format!("node:{id}"), raw_request_json)
                }
                ParamBindingSource::Material { id, raw_request_json } => {
                    (format!("mat:{id}"), raw_request_json)
                }
            };
            let mut refs = BTreeSet::new();
            reze_expr::collect_param_refs(raw, &mut refs);
            self.param_graph.register_target(&key, refs);
        }
    }

    fn record_commit_delta(&mut self, before: &SceneData, op_log_len: usize) {
        concurrency::update_entity_revs_from_diff(before, &mut self.state);
        let undo_delta = undo::SceneDelta::from_to(&self.state, before);
        let redo_delta = undo::SceneDelta::from_to(before, &self.state);
        self.undo_ring.push(undo::UndoDeltaEntry {
            undo: undo_delta,
            redo: redo_delta,
            op_log_len,
        });
        self.redo_ring.clear();
    }

    pub fn apply_wire(&mut self, parsed: ParsedWireRequest) -> Response {
        let t0 = Instant::now();
        if let Err(err) = concurrency::check_request_revision(
            &self.state,
            &self.param_graph,
            &parsed.request,
            parsed.expected_rev,
            parsed.base_rev,
        ) {
            let rolled = self.rollback_if_in_batch();
            let _ = rolled;
            let mut resp = Response::err(self.state.rev, None, err.code, err.message, true);
            resp.dirty_eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
            return resp;
        }
        self.apply_with_raw(parsed.request, Some(&parsed.raw_value))
    }

    /// Execute a raw JSON wire object that may contain `$param` expressions in non-ScalarInput fields.
    pub fn apply_raw_expr_json(
        &mut self,
        mut raw_val: serde_json::Value,
        expected_rev: Option<u64>,
        base_rev: Option<u64>,
    ) -> Response {
        let t0 = Instant::now();
        if let Some(obj) = raw_val.as_object_mut() {
            obj.remove("expected_rev");
            obj.remove("base_rev");
        }
        let op_str = raw_val
            .get("op")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if op_str == "batch" || op_str == "batch_ex" {
            let validate_only = raw_val
                .get("validate_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let ops_arr = match raw_val.get("ops").and_then(|v| v.as_array()) {
                Some(a) => a.clone(),
                None => {
                    let mut resp = Response::err(
                        self.state.rev,
                        None,
                        ErrorCode::ParseError,
                        "batch requires ops array",
                        self.rollback_if_in_batch(),
                    );
                    resp.dirty_eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    return resp;
                }
            };
            if let Some(exp) = expected_rev {
                if self.state.rev != exp {
                    let _ = self.rollback_if_in_batch();
                    let mut resp = Response::err(
                        self.state.rev,
                        None,
                        ErrorCode::StaleRevision,
                        format!("expected_rev {exp} does not match current rev {}", self.state.rev),
                        true,
                    );
                    resp.dirty_eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    return resp;
                }
            }
            if let Some(base) = base_rev {
                if self.state.rev > base {
                    let _ = self.rollback_if_in_batch();
                    let mut resp = Response::err(
                        self.state.rev,
                        None,
                        ErrorCode::StaleRevision,
                        format!("global scene rev {} > base_rev {base}", self.state.rev),
                        true,
                    );
                    resp.dirty_eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    return resp;
                }
            }
            return match self.exec_raw_batch_values(&ops_arr, validate_only, t0) {
                Ok(mut resp) => {
                    resp.dirty_eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    resp
                }
                Err((err, op_idx, rolled)) => {
                    let mut resp =
                        Response::err(self.state.rev, op_idx, err.code, err.message, rolled);
                    resp.dirty_eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    resp
                }
            };
        }

        let resolved_val = match reze_expr::eval_expr_json(&raw_val, &self.state.params) {
            Ok(v) => v,
            Err(err) => {
                let rolled = self.rollback_if_in_batch();
                let mut resp =
                    Response::err(self.state.rev, None, err.code, err.message, rolled);
                resp.dirty_eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
                return resp;
            }
        };
        let req: Request = match serde_json::from_value(resolved_val) {
            Ok(r) => r,
            Err(e) => {
                let rolled = self.rollback_if_in_batch();
                let mut resp = Response::err(
                    self.state.rev,
                    None,
                    ErrorCode::ParseError,
                    format!("invalid request: {e}"),
                    rolled,
                );
                resp.dirty_eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
                return resp;
            }
        };
        if let Err(err) = concurrency::check_request_revision(
            &self.state,
            &self.param_graph,
            &req,
            expected_rev,
            base_rev,
        ) {
            let _ = self.rollback_if_in_batch();
            let mut resp = Response::err(self.state.rev, None, err.code, err.message, true);
            resp.dirty_eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
            return resp;
        }
        self.apply_with_raw(req, Some(&raw_val))
    }

    fn push_op_log(&mut self, req: &Request) {
        if self.record_op_log {
            if let Ok(line) = serde_json::to_string(req) {
                self.op_log.push(line);
            }
        }
    }

    // Numeric fields such as metallic can only hold the evaluated number in Request.
    fn log_edit(&mut self, req: &Request, raw: Option<&serde_json::Value>) {
        if !self.record_op_log {
            return;
        }
        if let Some(value) = raw.filter(|v| reze_expr::contains_param_expr(v)) {
            let mut value = value.clone();
            if let Some(obj) = value.as_object_mut() {
                obj.remove("expected_rev");
                obj.remove("base_rev");
            }
            self.op_log.push(value.to_string());
        } else {
            self.push_op_log(req);
        }
    }

    pub fn in_batch(&self) -> bool {
        self.active_batch.is_some()
    }

    pub fn op_log(&self) -> &[String] {
        &self.op_log
    }

    pub fn rollback_if_in_batch(&mut self) -> bool {
        if let Some(batch) = self.active_batch.take() {
            self.wal_pending = None;
            self.state = batch.checkpoint;
            self.op_log.truncate(batch.op_log_len);
            self.rebuild_param_graph();
            true
        } else {
            false
        }
    }

    pub fn stats(&self) -> SceneStats {
        let total_triangles: usize = self
            .state
            .nodes
            .values()
            .filter_map(|n| n.mesh_id.as_ref())
            .filter_map(|mid| self.state.meshes.get(mid))
            .map(|m| m.data.indices.len())
            .sum();
        SceneStats {
            rev: self.state.rev,
            materials: self.state.materials.len(),
            meshes: self.state.meshes.len(),
            nodes: self.state.nodes.len(),
            clips: self.state.clips.len(),
            total_triangles,
            cache_hits: self.cache_hits,
            cache_misses: self.cache_misses,
            dirty_meshes: self.state.dirty_meshes.len(),
            dirty_nodes: self.state.dirty_nodes.len(),
            kernel_abi_version: self.kernel_abi_version,
            build_tool_invocations: self.build_tool_invocations,
        }
    }

    pub fn apply(&mut self, req: Request) -> Response {
        self.apply_with_raw(req, None)
    }

    pub fn apply_with_raw(
        &mut self,
        req: Request,
        raw_val: Option<&serde_json::Value>,
    ) -> Response {
        let t0 = Instant::now();
        self.last_committed_wal_frame = None;
        self.texture_inputs.next_request();
        match self.apply_inner(req, raw_val, t0) {
            Ok(mut resp) => {
                resp.dirty_eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
                resp
            }
            Err((err, op_idx, rolled_back)) => {
                let mut resp =
                    Response::err(self.state.rev, op_idx, err.code, err.message, rolled_back);
                resp.dirty_eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
                resp
            }
        }
    }

    fn apply_inner(
        &mut self,
        req: Request,
        raw_val: Option<&serde_json::Value>,
        _t0: Instant,
    ) -> Result<Response, (RezeError, Option<usize>, bool)> {
        match req {
            Request::Ping => {
                let mut r = Response::ok(self.state.rev);
                r.data = Some(json!({"pong": true, "build_tool_invocations": self.build_tool_invocations}));
                Ok(r)
            }
            Request::Shutdown => {
                let rolled = self.rollback_if_in_batch();
                let mut r = Response::ok(self.state.rev);
                if rolled {
                    r.rolled_back = Some(true);
                }
                r.data = Some(json!({ "shutdown": true }));
                Ok(r)
            }
            Request::Stats => {
                let mut r = Response::ok(self.state.rev);
                r.data = Some(serde_json::to_value(self.stats()).unwrap_or(json!({})));
                Ok(r)
            }
            Request::BeginBatch => {
                if self.active_batch.is_some() {
                    // Fail closed WITHOUT corrupting the outer transaction
                    return Err((
                        RezeError::new(
                            ErrorCode::BatchNesting,
                            "nested begin_batch is forbidden",
                        ),
                        None,
                        false,
                    ));
                }
                self.active_batch = Some(ActiveBatch {
                    checkpoint: self.state.clone(),
                    op_log_len: self.op_log.len(),
                    raw_ops: Vec::new(),
                    changed_meshes: BTreeSet::new(),
                    changed_nodes: BTreeSet::new(),
                    warnings: Vec::new(),
                    start_rev: self.state.rev,
                });
                Ok(Response::ok(self.state.rev))
            }
            Request::Rollback => {
                if let Some(batch) = self.active_batch.take() {
                    self.wal_pending = None;
                    self.state = batch.checkpoint;
                    self.op_log.truncate(batch.op_log_len);
                    self.rebuild_param_graph();
                    let mut r = Response::ok(self.state.rev);
                    r.rolled_back = Some(true);
                    Ok(r)
                } else {
                    Err((
                        RezeError::new(ErrorCode::NoActiveBatch, "no active batch to roll back"),
                        None,
                        false,
                    ))
                }
            }
            Request::Commit => {
                let Some(batch) = self.active_batch.take() else {
                    return Err((
                        RezeError::new(ErrorCode::NoActiveBatch, "no active batch to commit"),
                        None,
                        false,
                    ));
                };
                if self.state.rev == batch.start_rev && !batch.raw_ops.is_empty() {
                    self.bump_rev();
                }
                self.record_commit_delta(&batch.checkpoint, batch.op_log_len);
                let durable_pending = self.wal_pending.take().is_some();
                if !durable_pending && !batch.raw_ops.is_empty() {
                    if let Ok(line) =
                        serde_json::to_string(&json!({"op": "batch", "ops": batch.raw_ops}))
                    {
                        self.last_committed_wal_frame = Some(line);
                    }
                }
                let mut r = Response::ok(self.state.rev);
                r.changed_meshes = batch.changed_meshes.into_iter().collect();
                r.changed_nodes = batch.changed_nodes.into_iter().collect();
                r.warnings = batch.warnings;
                Ok(r)
            }
            Request::BatchEx { ops, validate_only } => {
                if validate_only {
                    if self.active_batch.is_some() {
                        return Err((
                            RezeError::new(
                                ErrorCode::BatchNesting,
                                "nested batch inside active begin_batch is forbidden",
                            ),
                            None,
                            false,
                        ));
                    }
                    let mut dry = SceneStore {
                        state: self.state.clone(),
                        undo_ring: undo::UndoRing::new(1),
                        redo_ring: undo::UndoRing::new(1),
                        active_batch: None,
                        op_log: Vec::new(),
                        record_op_log: false,
                        reading_old_log: self.reading_old_log,
                        max_rev: self.max_rev,
                        max_undo: 1,
                        last_committed_wal_frame: None,
                        wal_import_refusal: self.wal_import_refusal,
                        wal_pending: self.wal_pending.clone(),
                        wal_captured_glbs: self.wal_captured_glbs.clone(),
                        texture_cache: reze_tex::TextureCache::new(),
                        texture_inputs: Default::default(),
                        ahead: ahead::Shapes::default(),
                        param_graph: self.param_graph.clone(),
                        kernel_host: SendKernelHost(None),
                        cache_hits: self.cache_hits,
                        cache_misses: self.cache_misses,
                        kernel_abi_version: self.kernel_abi_version,
                        build_tool_invocations: self.build_tool_invocations,
                    };
                    let mut resp = dry.apply_with_raw(Request::Batch { ops }, raw_val);
                    resp.rev = self.state.rev;
                    resp.data = Some(json!({ "validate_only": true, "valid": resp.ok }));
                    if !resp.ok {
                        resp.rolled_back = Some(false);
                    }
                    return Ok(resp);
                }
                self.apply_inner(Request::Batch { ops }, raw_val, _t0)
            }
            Request::Batch { ops } => {
                if self.active_batch.is_some() {
                    return Err((
                        RezeError::new(
                            ErrorCode::BatchNesting,
                            "nested batch inside active begin_batch is forbidden",
                        ),
                        None,
                        false,
                    ));
                }
                let checkpoint = self.state.clone();
                let op_log_len = self.op_log.len();
                let mut agg_meshes = BTreeSet::new();
                let mut agg_nodes = BTreeSet::new();
                let mut agg_warnings = Vec::new();
                let raw_ops_arr = raw_val
                    .and_then(|v| v.get("ops"))
                    .and_then(|v| v.as_array());

                for (idx, sub_op) in ops.into_iter().enumerate() {
                    if matches!(
                        sub_op,
                        Request::BeginBatch
                            | Request::Commit
                            | Request::Rollback
                            | Request::Batch { .. }
                            | Request::BatchEx { .. }
                            | Request::Shutdown
                    ) {
                        self.state = checkpoint;
                        self.op_log.truncate(op_log_len);
                        self.rebuild_param_graph();
                        return Err((
                            RezeError::new(
                                ErrorCode::BatchNesting,
                                "batch control ops cannot be nested inside batch",
                            ),
                            Some(idx),
                            true,
                        ));
                    }
                    let sub_raw = raw_ops_arr.and_then(|a| a.get(idx));
                    let (resolved_op, captured_src) =
                        match self.prepare_param_op(&sub_op, sub_raw) {
                            Ok(pair) => pair,
                            Err(e) => {
                                self.state = checkpoint;
                                self.op_log.truncate(op_log_len);
                                self.rebuild_param_graph();
                                return Err((e, Some(idx), true));
                            }
                        };
                    let mut cm = Vec::new();
                    let mut cn = Vec::new();
                    let mut w = Vec::new();
                    if let Err(e) =
                        self.exec_mutating_or_query(&resolved_op, &mut cm, &mut cn, &mut w, &mut None)
                    {
                        self.state = checkpoint;
                        self.op_log.truncate(op_log_len);
                        self.rebuild_param_graph();
                        return Err((e, Some(idx), true));
                    }
                    self.commit_param_source(captured_src, &resolved_op);
                    self.log_edit(&sub_op, sub_raw);
                    agg_meshes.extend(cm);
                    agg_nodes.extend(cn);
                    agg_warnings.extend(w);
                }

                self.bump_rev();
                self.record_commit_delta(&checkpoint, op_log_len);

                let mut r = Response::ok(self.state.rev);
                r.changed_meshes = agg_meshes.into_iter().collect();
                r.changed_nodes = agg_nodes.into_iter().collect();
                r.warnings = agg_warnings;
                Ok(r)
            }
            Request::Undo => {
                if self.active_batch.is_some() {
                    return Err((
                        RezeError::invalid("cannot undo while a batch is open"),
                        None,
                        false,
                    ));
                }
                let Some(entry) = self.undo_ring.pop() else {
                    return Err((
                        RezeError::new(ErrorCode::NothingToUndo, "undo stack is empty"),
                        None,
                        false,
                    ));
                };
                let delta_ops = if self.op_log.len() >= entry.op_log_len {
                    self.op_log.split_off(entry.op_log_len)
                } else {
                    Vec::new()
                };
                self.bump_rev();
                entry.undo.apply_live(&mut self.state);
                self.redo_ring.push(undo::RedoDeltaEntry {
                    undo: entry.undo,
                    redo: entry.redo,
                    delta_ops,
                });
                self.rebuild_param_graph();
                Ok(Response::ok(self.state.rev))
            }
            Request::Redo => {
                if self.active_batch.is_some() {
                    return Err((
                        RezeError::invalid("cannot redo while a batch is open"),
                        None,
                        false,
                    ));
                }
                let Some(mut entry) = self.redo_ring.pop() else {
                    return Err((
                        RezeError::new(ErrorCode::NothingToRedo, "redo stack is empty"),
                        None,
                        false,
                    ));
                };
                let prev_log_len = self.op_log.len();
                if self.record_op_log {
                    self.op_log.extend(entry.delta_ops);
                }
                entry.undo.rev = self.state.rev;
                self.bump_rev();
                entry.redo.apply_live(&mut self.state);
                self.undo_ring.push(undo::UndoDeltaEntry {
                    undo: entry.undo,
                    redo: entry.redo,
                    op_log_len: prev_log_len,
                });
                self.rebuild_param_graph();
                Ok(Response::ok(self.state.rev))
            }
            Request::Inspect { target } => {
                let info = self
                    .inspect_value(target.as_deref(), InspectMode::Default)
                    .map_err(|e| (e, None, false))?;
                let mut r = Response::ok(self.state.rev);
                r.data = Some(info);
                Ok(r)
            }
            Request::InspectEx { target, mode } => {
                let info = self
                    .inspect_value(target.as_deref(), mode)
                    .map_err(|e| (e, None, false))?;
                let mut r = Response::ok(self.state.rev);
                r.data = Some(info);
                Ok(r)
            }
            Request::ExportGlb {
                path,
                deterministic,
                texture_format: _,
            } => {
                reze_export::reject_usd_glb_target(Path::new(&path))
                    .map_err(|e| (e, None, false))?;
                let laid = self.state.laid();
                let glb = reze_export::layout_glb(
                    &self.state.laid_view(&laid),
                    deterministic,
                    Default::default(),
                    None,
                    &Default::default(),
                )
                .map_err(|e| (e, None, false))?;
                let (size, sha_hex) =
                    self.state.save_glb(glb, Path::new(&path)).map_err(|e| (e, None, false))?;
                let mut r = Response::ok(self.state.rev);
                r.data = Some(json!({
                    "path": path,
                    "bytes": size,
                    "sha256": sha_hex,
                }));
                r.warnings = self.glow_warnings();
                Ok(r)
            }
            Request::SaveScene { ref path } => {
                let snap = self.state.to_snapshot();
                let json_str = serde_json::to_string_pretty(&snap)
                    .map_err(|e| (RezeError::io(e.to_string()), None, false))?;
                if let Some(parent) = Path::new(path).parent() {
                    if !parent.as_os_str().is_empty() {
                        fs::create_dir_all(parent)
                            .map_err(|e| (RezeError::io(e.to_string()), None, false))?;
                    }
                }
                reze_files::write(path, &json_str)
                    .map_err(|e| (RezeError::io(e.to_string()), None, false))?;
                self.push_op_log(&Request::SaveScene { path: path.clone() });
                let mut r = Response::ok(self.state.rev);
                r.data = Some(json!({ "path": path, "bytes": json_str.len() }));
                r.warnings = self.state.rig.lost_keys(&self.state.meshes);
                Ok(r)
            }
            Request::LoadScene { ref path } => {
                if self.active_batch.is_some() {
                    return Err((
                        RezeError::invalid("cannot load_scene inside open batch"),
                        None,
                        false,
                    ));
                }
                reze_files::used(path);
                let text = fs::read_to_string(path)
                    .map_err(|e| (RezeError::io(e.to_string()), None, false))?;
                let snap: SceneSnapshot = serde_json::from_str(&text)
                    .map_err(|e| (RezeError::parse(e.to_string()), None, false))?;
                let (new_state, notes) = SceneData::open_snapshot(snap).map_err(|e| (e, None, false))?;
                let rev = self.max_rev.max(self.state.rev).max(new_state.rev)
                    .checked_add(1)
                    .ok_or_else(|| (RezeError::invalid("scene revision exhausted"), None, false))?;
                self.publish_replacement(new_state, rev);
                self.undo_ring.clear();
                self.redo_ring.clear();
                self.rebuild_param_graph();
                self.push_op_log(&Request::LoadScene { path: path.clone() });
                let mut r = Response::ok(self.state.rev);
                r.warnings = notes;
                Ok(r)
            }
            Request::ReplayLog { path } => {
                if self.active_batch.is_some() {
                    return Err((
                        RezeError::invalid("cannot replay_log inside open batch"),
                        None,
                        false,
                    ));
                }
                reze_files::used(&path);
                let text = fs::read_to_string(&path)
                    .map_err(|e| (RezeError::io(e.to_string()), None, false))?;
                let mut temp = SceneStore::new();
                temp.reading_old_log = true;
                let mut warnings = Vec::new();
                let mut count = 0usize;
                for (li, line) in text.lines().enumerate() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let resp = match serde_json::from_str::<Request>(trimmed) {
                        Ok(op) => temp.apply(op),
                        Err(_) => {
                            let raw = serde_json::from_str(trimmed).map_err(|e| {
                                (RezeError::parse(format!("line {}: {e}", li + 1)), Some(li), false)
                            })?;
                            temp.apply_raw_expr_json(raw, None, None)
                        }
                    };
                    if !resp.ok {
                        return Err((
                            RezeError::new(
                                resp.code.unwrap_or(ErrorCode::InternalError),
                                resp.message.unwrap_or_else(|| "replay failed".into()),
                            ),
                            Some(li),
                            false,
                        ));
                    }
                    warnings.extend(resp.warnings);
                    count += 1;
                }
                if temp.in_batch() {
                    return Err((
                        RezeError::parse("replay_log ended with uncommitted batch"),
                        None,
                        false,
                    ));
                }
                // Keep replay history numbers disjoint from already issued ones.
                let offset = self.max_rev.max(self.state.rev).checked_add(1)
                    .ok_or_else(|| (RezeError::invalid("scene revision exhausted"), None, false))?;
                let rev = offset.checked_add(temp.max_rev.max(temp.state.rev))
                    .and_then(|r| r.checked_add(1))
                    .ok_or_else(|| (RezeError::invalid("scene revision exhausted"), None, false))?;
                for entry in &mut temp.undo_ring.entries {
                    entry.undo.rev += offset;
                    entry.redo.rev += offset;
                }
                for entry in &mut temp.redo_ring.entries {
                    entry.undo.rev += offset;
                    entry.redo.rev += offset;
                }
                self.publish_replacement(temp.state, rev);
                self.undo_ring = temp.undo_ring;
                self.redo_ring = temp.redo_ring;
                self.op_log = temp.op_log;
                self.rebuild_param_graph();
                let mut r = Response::ok(self.state.rev);
                r.warnings = warnings;
                r.data = Some(json!({ "replayed_ops": count }));
                Ok(r)
            }
            Request::ReloadKernel { cdylib_path } => {
                let host = self.kernel_host.0.as_mut().ok_or_else(|| {
                    (
                        RezeError::io("failed initializing shadow-copy directory for kernel host"),
                        None,
                        false,
                    )
                })?;
                match host.reload(Path::new(&cdylib_path)) {
                    Ok(metrics) => {
                        if let Some(vt) = host.vtable() {
                            self.kernel_abi_version = vt.abi_version;
                        }
                        let mut r = Response::ok(self.state.rev);
                        r.data = Some(json!({
                            "generation": metrics.generation,
                            "loaded_path": metrics.loaded_path.display().to_string(),
                            "param_tag": metrics.param_tag,
                            "shadow_copy_ms": metrics.shadow_copy_ms,
                            "load_ms": metrics.load_ms,
                            "validate_ms": metrics.validate_ms,
                            "total_ms": metrics.total_ms,
                            "abi_version": self.kernel_abi_version,
                        }));
                        Ok(r)
                    }
                    Err(err) => {
                        let code = match err {
                            win32_loader::LoadError::Abi(_) => ErrorCode::AbiMismatch,
                            win32_loader::LoadError::SourceMissing(_)
                            | win32_loader::LoadError::CopyFailed(_) => ErrorCode::IoError,
                            _ => ErrorCode::AbiMismatch,
                        };
                        Err((RezeError::new(code, err.to_string()), None, false))
                    }
                }
            }
            Request::CreateMeshEx {
                id,
                closed,
                recipe,
                material_id,
                validate_only,
            } => {
                if validate_only {
                    if self.state.meshes.contains_key(&id) {
                        return Err((
                            RezeError::duplicate(format!("duplicate id '{id}'")),
                            None,
                            false,
                        ));
                    }
                    if let Some(ref mid) = material_id {
                        if !self.state.materials.contains_key(mid) {
                            return Err((
                                RezeError::not_found(format!("material '{mid}' not found")),
                                None,
                                false,
                            ));
                        }
                    }
                    let (data, warnings) =
                        eval_geom_op(&recipe, closed).map_err(|e| (e, None, false))?;
                    let mut r = Response::ok(self.state.rev);
                    r.warnings = warnings;
                    r.data = Some(json!({
                        "validate_only": true,
                        "valid": true,
                        "vertices": data.positions.len(),
                        "triangles": data.indices.len(),
                        "signed_volume": data.signed_volume(),
                    }));
                    return Ok(r);
                }
                self.apply_inner(
                    Request::CreateMesh {
                        id,
                        closed,
                        recipe,
                        material_id,
                    },
                    raw_val,
                    _t0,
                )
            }
            Request::CreateMeshUpsert {
                id: _,
                closed,
                recipe,
                material_id,
                validate_only: true,
            } => {
                if let Some(ref mid) = material_id {
                    if !self.state.materials.contains_key(mid) {
                        return Err((
                            RezeError::not_found(format!("material '{mid}' not found")),
                            None,
                            false,
                        ));
                    }
                }
                let (data, warnings) =
                    eval_geom_op(&recipe, closed).map_err(|e| (e, None, false))?;
                let mut r = Response::ok(self.state.rev);
                r.warnings = warnings;
                r.data = Some(json!({
                    "validate_only": true,
                    "valid": true,
                    "vertices": data.positions.len(),
                    "triangles": data.indices.len(),
                    "signed_volume": data.signed_volume(),
                }));
                Ok(r)
            }
            Request::SetConfig {
                max_undo,
                record_op_log,
            } => {
                if let Some(mu) = max_undo {
                    self.max_undo = mu.max(1);
                    self.undo_ring.set_max_len(self.max_undo);
                    self.redo_ring.set_max_len(self.max_undo);
                }
                if let Some(rec) = record_op_log {
                    self.record_op_log = rec;
                }
                let mut r = Response::ok(self.state.rev);
                r.data = Some(json!({
                    "max_undo": self.max_undo,
                    "record_op_log": self.record_op_log,
                }));
                Ok(r)
            }
            Request::QueryBbox { target, space } => {
                let data = spatial::handle_query_bbox(self, target.as_deref(), space)
                    .map_err(|e| (e, None, false))?;
                let mut r = Response::ok(self.state.rev);
                r.data = Some(data);
                Ok(r)
            }
            Request::QueryClearance {
                a,
                b,
                clip_id,
                time_s,
            } => {
                let data = spatial::handle_query_clearance(
                    self,
                    &a,
                    &b,
                    clip_id.as_deref(),
                    time_s,
                )
                .map_err(|e| (e, None, false))?;
                let mut r = Response::ok(self.state.rev);
                r.data = Some(data);
                Ok(r)
            }
            Request::QueryRaycast {
                origin,
                dir,
                max_dist,
            } => {
                let data = spatial::handle_query_raycast(self, &origin, dir, max_dist)
                    .map_err(|e| (e, None, false))?;
                let mut r = Response::ok(self.state.rev);
                r.data = Some(data);
                Ok(r)
            }
            Request::InspectPart { id } => {
                let data =
                    spatial::handle_inspect_part(self, &id).map_err(|e| (e, None, false))?;
                let mut r = Response::ok(self.state.rev);
                r.data = Some(data);
                Ok(r)
            }
            Request::DiffScene {
                against_path,
                against_rev,
            } => {
                let data = spatial::handle_diff_scene(
                    self,
                    against_path.as_deref(),
                    against_rev,
                )
                .map_err(|e| (e, None, false))?;
                let mut r = Response::ok(self.state.rev);
                r.data = Some(data);
                Ok(r)
            }
            Request::BudgetAudit { limits } => {
                let data = skin_lod_handler::handle_budget_audit(self, limits.as_ref())
                    .map_err(|e| (e, None, false))?;
                let mut r = Response::ok(self.state.rev);
                r.data = Some(data);
                Ok(r)
            }
            Request::ExportLodChain {
                out_dir,
                stem,
                ratios,
                target_error,
                deterministic,
            } => {
                let data = skin_lod_handler::handle_export_lod_chain(
                    self,
                    &out_dir,
                    &stem,
                    ratios.as_deref(),
                    target_error,
                    deterministic,
                )
                .map_err(|e| (e, None, false))?;
                let mut r = Response::ok(self.state.rev);
                r.data = Some(data);
                r.warnings = self.glow_warnings();
                Ok(r)
            }
            Request::RenderPreview {
                path,
                width,
                height,
                clip_id,
                time_s,
                mode,
            } => {
                let rmode = match mode {
                    PreviewMode::Sheet2x2 => reze_render::RenderMode::Sheet2x2,
                    PreviewMode::Pbr => reze_render::RenderMode::Pbr,
                    PreviewMode::Normal => reze_render::RenderMode::Normal,
                    PreviewMode::Wireframe => reze_render::RenderMode::Wireframe,
                    PreviewMode::Depth => reze_render::RenderMode::Depth,
                    PreviewMode::Clash => reze_render::RenderMode::Clash,
                };
                let laid = self.state.laid();
                let report = reze_render::render_preview(
                    &self.state.laid_view(&laid),
                    Path::new(&path),
                    width,
                    height,
                    clip_id.as_deref(),
                    time_s,
                    rmode,
                )
                .map_err(|e| (e, None, false))?;
                let mut r = Response::ok(self.state.rev);
                r.data = Some(json!({
                    "path": path,
                    "width": report.width,
                    "height": report.height,
                    "clash_triangles": report.clash_triangles,
                    "render_ms": report.render_ms,
                }));
                Ok(r)
            }
            other => {
                if self.active_batch.is_some() {
                    let (resolved_op, captured_src) = self
                        .prepare_param_op(&other, raw_val)
                        .map_err(|e| {
                            let rolled_back = self.rollback_if_in_batch();
                            (e, None, rolled_back)
                        })?;
                    let mut cm = Vec::new();
                    let mut cn = Vec::new();
                    let mut w = Vec::new();
                    let mut extra_data = None;
                    if let Err(e) = self.exec_mutating_or_query(
                        &resolved_op,
                        &mut cm,
                        &mut cn,
                        &mut w,
                        &mut extra_data,
                    ) {
                        let rolled_back = self.rollback_if_in_batch();
                        return Err((e, None, rolled_back));
                    }
                    self.commit_param_source(captured_src, &resolved_op);
                    self.log_edit(&other, raw_val);
                    if let Some(ref mut batch) = self.active_batch {
                        if let Some(rv) = raw_val {
                            batch.raw_ops.push(rv.clone());
                        } else if let Ok(v) = serde_json::to_value(&other) {
                            batch.raw_ops.push(v);
                        }
                        batch.changed_meshes.extend(cm.iter().cloned());
                        batch.changed_nodes.extend(cn.iter().cloned());
                        batch.warnings.extend(w.iter().cloned());
                    }
                    let mut r = Response::ok(self.state.rev);
                    r.changed_meshes = cm;
                    r.changed_nodes = cn;
                    r.warnings = w;
                    r.data = extra_data;
                    Ok(r)
                } else {
                    let checkpoint = self.state.clone();
                    let op_log_len = self.op_log.len();
                    let (resolved_op, captured_src) =
                        self.prepare_param_op(&other, raw_val).map_err(|e| (e, None, true))?;
                    let mut cm = Vec::new();
                    let mut cn = Vec::new();
                    let mut w = Vec::new();
                    let mut extra_data = None;
                    if let Err(e) = self.exec_mutating_or_query(
                        &resolved_op,
                        &mut cm,
                        &mut cn,
                        &mut w,
                        &mut extra_data,
                    ) {
                        self.state = checkpoint;
                        self.op_log.truncate(op_log_len);
                        self.rebuild_param_graph();
                        return Err((e, None, true));
                    }
                    self.commit_param_source(captured_src, &resolved_op);
                    self.bump_rev();
                    self.record_commit_delta(&checkpoint, op_log_len);
                    self.log_edit(&other, raw_val);
                    let mut r = Response::ok(self.state.rev);
                    r.changed_meshes = cm;
                    r.changed_nodes = cn;
                    r.warnings = w;
                    r.data = extra_data;
                    Ok(r)
                }
            }
        }
    }

    fn exec_raw_batch_values(
        &mut self,
        ops_arr: &[serde_json::Value],
        validate_only: bool,
        t0: Instant,
    ) -> Result<Response, (RezeError, Option<usize>, bool)> {
        if self.active_batch.is_some() {
            return Err((
                RezeError::new(
                    ErrorCode::BatchNesting,
                    "nested batch inside active begin_batch is forbidden",
                ),
                None,
                false,
            ));
        }
        if validate_only {
            let mut dry = SceneStore {
                state: self.state.clone(),
                undo_ring: undo::UndoRing::new(1),
                redo_ring: undo::UndoRing::new(1),
                active_batch: None,
                op_log: Vec::new(),
                record_op_log: false,
                reading_old_log: self.reading_old_log,
                max_rev: self.max_rev,
                max_undo: 1,
                last_committed_wal_frame: None,
                wal_import_refusal: self.wal_import_refusal,
                wal_pending: self.wal_pending.clone(),
                        wal_captured_glbs: self.wal_captured_glbs.clone(),
                texture_cache: reze_tex::TextureCache::new(),
                texture_inputs: Default::default(),
                ahead: ahead::Shapes::default(),
                param_graph: self.param_graph.clone(),
                kernel_host: SendKernelHost(None),
                cache_hits: self.cache_hits,
                cache_misses: self.cache_misses,
                kernel_abi_version: self.kernel_abi_version,
                build_tool_invocations: self.build_tool_invocations,
            };
            let mut resp = match dry.exec_raw_batch_values(ops_arr, false, t0) {
                Ok(r) => r,
                Err((e, idx, _)) => Response::err(self.state.rev, idx, e.code, e.message, false),
            };
            resp.rev = self.state.rev;
            resp.data = Some(json!({ "validate_only": true, "valid": resp.ok }));
            if !resp.ok {
                resp.rolled_back = Some(false);
            }
            return Ok(resp);
        }

        let checkpoint = self.state.clone();
        let op_log_len = self.op_log.len();
        let mut agg_meshes = BTreeSet::new();
        let mut agg_nodes = BTreeSet::new();
        let mut agg_warnings = Vec::new();

        // Expression batches bypass apply_with_raw.
        self.texture_inputs.next_request();
        for (idx, sub_raw) in ops_arr.iter().enumerate() {
            let resolved_val = reze_expr::eval_expr_json(sub_raw, &self.state.params)
                .map_err(|e| {
                    self.state = checkpoint.clone();
                    self.op_log.truncate(op_log_len);
                    self.rebuild_param_graph();
                    (e, Some(idx), true)
                })?;
            let sub_op: Request = serde_json::from_value(resolved_val).map_err(|e| {
                self.state = checkpoint.clone();
                self.op_log.truncate(op_log_len);
                self.rebuild_param_graph();
                (RezeError::parse(format!("invalid batch op: {e}")), Some(idx), true)
            })?;
            if matches!(
                sub_op,
                Request::BeginBatch
                    | Request::Commit
                    | Request::Rollback
                    | Request::Batch { .. }
                    | Request::BatchEx { .. }
                    | Request::Shutdown
            ) {
                self.state = checkpoint;
                self.op_log.truncate(op_log_len);
                self.rebuild_param_graph();
                return Err((
                    RezeError::new(
                        ErrorCode::BatchNesting,
                        "batch control ops cannot be nested inside batch",
                    ),
                    Some(idx),
                    true,
                ));
            }
            let (resolved_op, captured_src) = self
                .prepare_param_op(&sub_op, Some(sub_raw))
                .map_err(|e| {
                    self.state = checkpoint.clone();
                    self.op_log.truncate(op_log_len);
                    self.rebuild_param_graph();
                    (e, Some(idx), true)
                })?;
            let mut cm = Vec::new();
            let mut cn = Vec::new();
            let mut w = Vec::new();
            if let Err(e) =
                self.exec_mutating_or_query(&resolved_op, &mut cm, &mut cn, &mut w, &mut None)
            {
                self.state = checkpoint;
                self.op_log.truncate(op_log_len);
                self.rebuild_param_graph();
                return Err((e, Some(idx), true));
            }
            self.commit_param_source(captured_src, &resolved_op);
            self.log_edit(&sub_op, Some(sub_raw));
            agg_meshes.extend(cm);
            agg_nodes.extend(cn);
            agg_warnings.extend(w);
        }

        self.bump_rev();
        self.record_commit_delta(&checkpoint, op_log_len);
        let mut r = Response::ok(self.state.rev);
        r.changed_meshes = agg_meshes.into_iter().collect();
        r.changed_nodes = agg_nodes.into_iter().collect();
        r.warnings = agg_warnings;
        Ok(r)
    }

    fn prepare_param_op(
        &self,
        req: &Request,
        raw_val: Option<&serde_json::Value>,
    ) -> RezeResult<(Request, Option<ParamBindingSource>)> {
        let raw_owned;
        let raw = match raw_val {
            Some(v) => v,
            None => {
                if !matches!(
                    req,
                    Request::CreateMesh { .. }
                        | Request::CreateMeshEx { .. }
                        | Request::CreateMeshUpsert { .. }
                        | Request::EditMesh { .. }
                        | Request::CreateNode { .. }
                        | Request::CreateNodeEx { .. }
                        | Request::TransformNode { .. }
                        | Request::CreateMaterial { .. }
                        | Request::CreateMaterialUpsert { .. }
                        | Request::UpdateMaterial { .. }
                        | Request::ClevisLinkage { .. }
                        | Request::Solve2BoneIk { .. }
                ) {
                    return Ok((req.clone(), None));
                }
                raw_owned = serde_json::to_value(req)
                    .map_err(|e| RezeError::parse(e.to_string()))?;
                &raw_owned
            }
        };

        if !reze_expr::contains_param_expr(raw) {
            return Ok((req.clone(), None));
        }

        let captured = match req {
            Request::CreateMesh {
                id,
                closed,
                material_id,
                ..
            }
            | Request::CreateMeshEx {
                id,
                closed,
                material_id,
                ..
            }
            | Request::CreateMeshUpsert {
                id,
                closed,
                material_id,
                validate_only: false,
                ..
            } => raw.get("recipe").cloned().map(|recipe_json| {
                ParamBindingSource::Mesh {
                    id: id.clone(),
                    closed: *closed,
                    material_id: material_id.clone(),
                    recipe_json,
                }
            }),
            Request::EditMesh { id, closed, .. } => {
                let existing = self.state.meshes.get(id);
                let eff_closed = closed.unwrap_or_else(|| existing.map(|m| m.closed).unwrap_or(true));
                let eff_mat = existing.and_then(|m| m.material_id.clone());
                raw.get("recipe").cloned().map(|recipe_json| {
                    ParamBindingSource::Mesh {
                        id: id.clone(),
                        closed: eff_closed,
                        material_id: eff_mat,
                        recipe_json,
                    }
                })
            }
            Request::CreateNode { id, .. }
            | Request::CreateNodeEx { id, .. }
            | Request::TransformNode { id, .. } => Some(ParamBindingSource::Node {
                id: id.clone(),
                raw_request_json: raw.clone(),
            }),
            Request::CreateMaterial { id, .. }
            | Request::CreateMaterialUpsert { id, .. }
            | Request::UpdateMaterial { id, .. } => Some(ParamBindingSource::Material {
                id: id.clone(),
                raw_request_json: raw.clone(),
            }),
            _ => None,
        };

        let resolved_json = reze_expr::eval_expr_json(raw, &self.state.params)?;
        let resolved_req: Request = serde_json::from_value(resolved_json)
            .map_err(|e| RezeError::expr(format!("failed deserializing resolved expression: {e}")))?;
        Ok((resolved_req, captured))
    }

    fn commit_param_source(&mut self, captured: Option<ParamBindingSource>, resolved_req: &Request) {
        if let Some(src) = captured {
            let (target_key, same_fn): (String, fn(&ParamBindingSource, &str) -> bool) = match &src {
                ParamBindingSource::Mesh { id, .. } => (format!("mesh:{id}"), |s, k| {
                    matches!(s, ParamBindingSource::Mesh { id, .. } if id == k)
                }),
                ParamBindingSource::Node { id, .. } => (format!("node:{id}"), |s, k| {
                    matches!(s, ParamBindingSource::Node { id, .. } if id == k)
                }),
                ParamBindingSource::Material { id, .. } => (format!("mat:{id}"), |s, k| {
                    matches!(s, ParamBindingSource::Material { id, .. } if id == k)
                }),
            };
            let entity_id = match &src {
                ParamBindingSource::Mesh { id, .. }
                | ParamBindingSource::Node { id, .. }
                | ParamBindingSource::Material { id, .. } => id.clone(),
            };
            let raw_ref = match &src {
                ParamBindingSource::Mesh { recipe_json, .. } => recipe_json,
                ParamBindingSource::Node { raw_request_json, .. }
                | ParamBindingSource::Material { raw_request_json, .. } => raw_request_json,
            };
            let mut refs = BTreeSet::new();
            reze_expr::collect_param_refs(raw_ref, &mut refs);
            self.state.param_sources.retain(|s| !same_fn(s, &entity_id));
            self.state.param_sources.push(src);
            self.param_graph.register_target(&target_key, refs);
        } else {
            // Clear stale binding if an entity was explicitly overwritten without expressions
            match resolved_req {
                Request::EditMesh { id, .. }
                | Request::CreateMesh { id, .. }
                | Request::CreateMeshUpsert {
                    id,
                    validate_only: false,
                    ..
                } => {
                    self.state.param_sources.retain(|s| !matches!(s, ParamBindingSource::Mesh { id: sid, .. } if sid == id));
                    self.param_graph.unregister_target(&format!("mesh:{id}"));
                }
                Request::CreateMaterial { id, .. } | Request::CreateMaterialUpsert { id, .. } => {
                    self.state.param_sources.retain(|s| !matches!(s, ParamBindingSource::Material { id: sid, .. } if sid == id));
                    self.param_graph.unregister_target(&format!("mat:{id}"));
                }
                Request::TransformNode { id, mode: TransformMode::Set, .. } => {
                    self.state.param_sources.retain(|s| !matches!(s, ParamBindingSource::Node { id: sid, .. } if sid == id));
                    self.param_graph.unregister_target(&format!("node:{id}"));
                }
                _ => {}
            }
        }
    }

    /// Every command that changes the scene comes through here, so this is where shape keys are held
    /// to the points of their meshes.
    fn exec_mutating_or_query(
        &mut self,
        req: &Request,
        changed_meshes: &mut Vec<String>,
        changed_nodes: &mut Vec<String>,
        warnings: &mut Vec<String>,
        extra_data: &mut Option<serde_json::Value>,
    ) -> RezeResult<()> {
        let keyed = self.state.rig.keyed(&self.state.meshes);
        self.exec_op(req, changed_meshes, changed_nodes, warnings, extra_data)?;
        let detached = self.state.rig.drop_stale(keyed, &self.state.meshes, warnings);
        self.remove_empty_clips(detached, warnings);
        Ok(())
    }

    /// Only clips that just lost a track are candidates. Keep placeholders,
    /// channels on other nodes, and samplers on other primitives intact.
    fn remove_empty_clips(&mut self, mut candidates: BTreeSet<String>, warnings: &mut Vec<String>) {
        if candidates.is_empty() {
            return;
        }
        for binding in self.state.rig.imported_weights.values() {
            for track in &binding.tracks {
                candidates.remove(&track.clip);
            }
        }
        for id in candidates {
            if self.state.clips.get(&id).is_some_and(|c| c.tracks.is_empty())
                && self.state.rig.clips.get(&id).is_none_or(|c| c.values.is_empty())
            {
                self.state.clips.remove(&id);
                self.state.clip_ids.remove_by_name(&id);
                self.state.rig.clips.remove(&id);
                warnings.push(format!("clip '{id}' had no tracks left and was removed"));
            }
        }
    }

    fn exec_op(
        &mut self,
        req: &Request,
        changed_meshes: &mut Vec<String>,
        changed_nodes: &mut Vec<String>,
        warnings: &mut Vec<String>,
        extra_data: &mut Option<serde_json::Value>,
    ) -> RezeResult<()> {
        // Read the actual raw asset exactly once. A WAL check must not probe a
        // source path and then admit a different file at mutation time.
        let captures = &self.wal_captured_glbs;
        let read_import = |path: &str, prefix: &Option<String>| -> RezeResult<glb_import::ImportedGlb> {
            if path.starts_with("wal:") {
                let bytes = captures.get(path).ok_or_else(||RezeError::invalid(format!("WAL captured GLB '{}' missing verified payload", path)))?;
                return glb_import::parse_glb(bytes.as_ref(), prefix.as_deref().unwrap_or(""));
            }
            reze_files::used(path);
            let bytes = fs::read(path).map_err(|e| RezeError::io(e.to_string()))?;
            glb_import::parse_glb(&bytes, prefix.as_deref().unwrap_or(""))
        };
        let wal_refused = |what: &str| RezeError::invalid(format!(
            "WAL_IMPORT_UNSUPPORTED: {what} cannot be durably replayed with --wal yet; run without --wal and use save_scene/load_scene to preserve the captured data."
        ));
        let preflight_import = if self.wal_import_refusal {
            match req {
                Request::CreateImportedMaterial { material } =>
                    return Err(wal_refused(&format!("imported material '{}'", material.id))),
                Request::ImportGlb { path, prefix } => {
                    let imported = read_import(path, prefix)?;
                    if let Some(mat) = imported.materials.iter().find(|m| m.imported.is_some()) {
                        return Err(wal_refused(&format!("raw imported material '{}'", mat.id)));
                    }
                    if let Some((id, _, _)) = imported.meshes.iter().find(|(_, _, m)| !m.uvs1.is_empty()) {
                        return Err(wal_refused(&format!("raw imported mesh '{id}' with captured UV1")));
                    }
                    Some(imported)
                }
                _ => None,
            }
        } else { None };
        self.state.dirty_meshes.clear();
        self.state.dirty_nodes.clear();

        match req {
            Request::CreateImportedMaterial { material } => {
                material.validate_imported().map_err(RezeError::invalid)?;
                let handle = self.state.mat_ids.insert_with(material.id.clone(), MatId)?;
                self.state.materials.insert(material.id.clone(), (handle, material.clone()));
                Ok(())
            }
            Request::CreateMaterial {
                id,
                base_color,
                metallic,
                roughness,
                emissive,
                alpha_mode,
                clearcoat,
                double_sided,
                texture_id,
            } => {
                for &v in base_color
                    .iter()
                    .chain(emissive.iter())
                    .chain([metallic, roughness])
                {
                    if !v.is_finite() {
                        return Err(RezeError::invalid("non-finite material parameter"));
                    }
                }
                if let Some(ref tid) = texture_id {
                    if !tid.starts_with("file:") && !self.state.textures.contains_key(tid) {
                        return Err(RezeError::not_found(format!("texture '{tid}' not found")));
                    }
                }
                check_unit_range(base_color.iter().chain([metallic, roughness]))?;
                let emissive = &checked_glow(id, *emissive, self.reading_old_log, warnings)?;
                let handle = self.state.mat_ids.insert_with(id.clone(), MatId)?;
                let def = MaterialDef {
                    id: id.clone(),
                    base_color: *base_color,
                    metallic: *metallic,
                    roughness: *roughness,
                    emissive: *emissive,
                    alpha_mode: *alpha_mode,
                    clearcoat: *clearcoat,
                    double_sided: *double_sided,
                    texture_id: texture_id.clone(),
                    imported: None,
                };
                self.state.materials.insert(id.clone(), (handle, def));
                Ok(())
            }
            Request::CreateMaterialUpsert {
                id,
                base_color,
                metallic,
                roughness,
                emissive,
                alpha_mode,
                clearcoat,
                double_sided,
                texture_id,
            } => {
                for &v in base_color
                    .iter()
                    .chain(emissive.iter())
                    .chain([metallic, roughness])
                {
                    if !v.is_finite() {
                        return Err(RezeError::invalid("non-finite material parameter"));
                    }
                }
                if let Some(ref tid) = texture_id {
                    if !tid.starts_with("file:") && !self.state.textures.contains_key(tid) {
                        return Err(RezeError::not_found(format!("texture '{tid}' not found")));
                    }
                }
                check_unit_range(base_color.iter().chain([metallic, roughness]))?;
                let emissive = &checked_glow(id, *emissive, self.reading_old_log, warnings)?;
                let existed = self.state.materials.contains_key(id);
                if let Some((_h, mat)) = self.state.materials.get_mut(id) {
                    mat.base_color = *base_color;
                    mat.metallic = *metallic;
                    mat.roughness = *roughness;
                    mat.emissive = *emissive;
                    mat.alpha_mode = *alpha_mode;
                    mat.clearcoat = *clearcoat;
                    mat.double_sided = *double_sided;
                    mat.texture_id = texture_id.clone();
                    mat.imported = None;
                } else {
                    let handle = self.state.mat_ids.insert_with(id.clone(), MatId)?;
                    let def = MaterialDef {
                        id: id.clone(),
                        base_color: *base_color,
                        metallic: *metallic,
                        roughness: *roughness,
                        emissive: *emissive,
                        alpha_mode: *alpha_mode,
                        clearcoat: *clearcoat,
                        double_sided: *double_sided,
                        texture_id: texture_id.clone(),
                        imported: None,
                    };
                    self.state.materials.insert(id.clone(), (handle, def));
                }
                if existed {
                    for n in self.state.nodes.values() {
                        let uses_override = n.material_override.as_deref() == Some(id.as_str());
                        let uses_mesh_mat = n.material_override.is_none()
                            && n.mesh_id
                                .as_ref()
                                .and_then(|mid| self.state.meshes.get(mid))
                                .and_then(|m| m.material_id.as_deref())
                                == Some(id.as_str());
                        if uses_override || uses_mesh_mat {
                            self.state.dirty_nodes.insert(n.id.clone());
                            changed_nodes.push(n.id.clone());
                        }
                    }
                }
                Ok(())
            }
            Request::UpdateMaterial { id, patch } => {
                if let Some(Some(ref tid)) = patch.texture_id {
                    if !tid.starts_with("file:") && !self.state.textures.contains_key(tid) {
                        return Err(RezeError::not_found(format!("texture '{tid}' not found")));
                    }
                }
                let (_h, mat) = self
                    .state
                    .materials
                    .get_mut(id)
                    .ok_or_else(|| RezeError::not_found(format!("material '{id}' not found")))?;
                if let Some(bc) = patch.base_color {
                    if !bc.iter().all(|v| v.is_finite()) {
                        return Err(RezeError::invalid("non-finite base_color"));
                    }
                    mat.base_color = bc;
                }
                if let Some(m) = patch.metallic {
                    if !m.is_finite() {
                        return Err(RezeError::invalid("non-finite metallic"));
                    }
                    mat.metallic = m;
                }
                if let Some(r) = patch.roughness {
                    if !r.is_finite() {
                        return Err(RezeError::invalid("non-finite roughness"));
                    }
                    mat.roughness = r;
                }
                if let Some(e) = patch.emissive {
                    if !e.iter().all(|v| v.is_finite()) {
                        return Err(RezeError::invalid("non-finite emissive"));
                    }
                    mat.emissive = checked_glow(id, e, self.reading_old_log, warnings)?;
                }
                if let Some(am) = patch.alpha_mode {
                    mat.alpha_mode = am;
                }
                if let Some(cc) = patch.clearcoat {
                    mat.clearcoat = cc;
                    if let Some(imported) = &mut mat.imported {
                        imported.extensions.clearcoat = cc;
                        if cc.is_none() {
                            use reze_types::ImportedTextureRole::{Clearcoat,ClearcoatRoughness,ClearcoatNormal};
                            imported.textures.remove(&Clearcoat);
                            imported.textures.remove(&ClearcoatRoughness);
                            imported.textures.remove(&ClearcoatNormal);
                        }
                    }
                }
                if let Some(ds) = patch.double_sided {
                    mat.double_sided = ds;
                }
                if let Some(ref tid_opt) = patch.texture_id {
                    mat.texture_id = tid_opt.clone();
                    mat.imported = None; // Explicit texture replacement removes the old imported look.
                }
                if mat.imported.is_some(){mat.validate_imported().map_err(RezeError::invalid)?;}
                check_unit_range(mat.base_color.iter().chain([&mat.metallic, &mat.roughness]))?;
                // Flag only nodes referencing this material
                for n in self.state.nodes.values() {
                    let uses_override = n.material_override.as_deref() == Some(id.as_str());
                    let uses_mesh_mat = n.material_override.is_none()
                        && n.mesh_id
                            .as_ref()
                            .and_then(|mid| self.state.meshes.get(mid))
                            .and_then(|m| m.material_id.as_deref())
                            == Some(id.as_str());
                    if uses_override || uses_mesh_mat {
                        self.state.dirty_nodes.insert(n.id.clone());
                        changed_nodes.push(n.id.clone());
                    }
                }
                Ok(())
            }
            Request::CreateTexture { id, size, recipe } => {
                tex_handler::handle_create_texture(self, id, *size, recipe, changed_nodes)
            }
            Request::UpdateTexture { id, size, recipe } => {
                tex_handler::handle_update_texture(self, id, *size, recipe, changed_nodes)
            }
            Request::CreateMesh {
                id,
                closed,
                recipe,
                material_id,
            } => {
                if let Some(ref mid) = material_id {
                    if !self.state.materials.contains_key(mid) {
                        return Err(RezeError::not_found(format!(
                            "material '{mid}' not found"
                        )));
                    }
                }
                self.cache_misses += 1;
                let (data, mut w) = self.ahead.build(recipe, *closed)?;
                warnings.append(&mut w);
                let handle = self.state.mesh_ids.insert_with(id.clone(), MeshId)?;
                self.state.meshes.insert(
                    id.clone(),
                    MeshEntry {
                        id: id.clone(),
                        handle,
                        closed: *closed,
                        material_id: material_id.clone(),
                        recipe: Arc::new(recipe.clone()),
                        data: Arc::new(data),
                    },
                );
                self.state.dirty_meshes.insert(id.clone());
                changed_meshes.push(id.clone());
                Ok(())
            }
            Request::CreateMeshUpsert {
                id,
                closed,
                recipe,
                material_id,
                validate_only: false,
            } => {
                if let Some(ref mid) = material_id {
                    if !self.state.materials.contains_key(mid) {
                        return Err(RezeError::not_found(format!(
                            "material '{mid}' not found"
                        )));
                    }
                }
                self.cache_misses += 1;
                let (data, mut w) = self.ahead.build(recipe, *closed)?;
                warnings.append(&mut w);
                let existed = self.state.meshes.contains_key(id);
                if let Some(entry) = self.state.meshes.get_mut(id) {
                    entry.closed = *closed;
                    entry.material_id = material_id.clone();
                    entry.recipe = Arc::new(recipe.clone());
                    entry.data = Arc::new(data);
                } else {
                    let handle = self.state.mesh_ids.insert_with(id.clone(), MeshId)?;
                    self.state.meshes.insert(
                        id.clone(),
                        MeshEntry {
                            id: id.clone(),
                            handle,
                            closed: *closed,
                            material_id: material_id.clone(),
                            recipe: Arc::new(recipe.clone()),
                            data: Arc::new(data),
                        },
                    );
                }
                self.state.dirty_meshes.insert(id.clone());
                changed_meshes.push(id.clone());
                if existed {
                    for n in self.state.nodes.values() {
                        if n.mesh_id.as_deref() == Some(id.as_str()) {
                            self.state.dirty_nodes.insert(n.id.clone());
                            changed_nodes.push(n.id.clone());
                        }
                    }
                }
                Ok(())
            }
            Request::EditMesh { id, recipe, closed } => {
                let entry = self
                    .state
                    .meshes
                    .get_mut(id)
                    .ok_or_else(|| RezeError::not_found(format!("mesh '{id}' not found")))?;
                let target_closed = closed.unwrap_or(entry.closed);
                self.cache_misses += 1;
                let (data, mut w) = self.ahead.build(recipe, target_closed)?;
                warnings.append(&mut w);
                entry.closed = target_closed;
                entry.recipe = Arc::new(recipe.clone());
                entry.data = Arc::new(data);

                self.state.dirty_meshes.insert(id.clone());
                changed_meshes.push(id.clone());

                // Mark only dependent node instances dirty; unrelated nodes/meshes stay untouched
                for n in self.state.nodes.values() {
                    if n.mesh_id.as_deref() == Some(id.as_str()) {
                        self.state.dirty_nodes.insert(n.id.clone());
                        changed_nodes.push(n.id.clone());
                    }
                }
                Ok(())
            }
            Request::CreateNodeEx {
                id,
                parent,
                pivot,
                translation,
                rotation,
                scale,
                mesh_id,
                material_override,
                attach,
            } => {
                if let Some(ref p) = parent {
                    if !self.state.nodes.contains_key(p) {
                        return Err(RezeError::not_found(format!("parent node '{p}' not found")));
                    }
                }
                if let Some(ref mid) = mesh_id {
                    if !self.state.meshes.contains_key(mid) {
                        return Err(RezeError::not_found(format!("mesh '{mid}' not found")));
                    }
                }
                if let Some(ref mat) = material_override {
                    if !self.state.materials.contains_key(mat) {
                        return Err(RezeError::not_found(format!("material '{mat}' not found")));
                    }
                }
                let piv = parse_vec3_len(pivot)?;
                let mut tr = parse_vec3_len(translation)?;
                let rot = parse_rot(rotation.as_ref())?;
                let scl = parse_scale(*scale)?;

                if let Some(att) = attach {
                    tr = self.resolve_attach_translation(
                        att,
                        parent.as_deref(),
                        piv,
                        rot,
                        scl,
                        mesh_id.as_deref(),
                    )?;
                }

                self.state.would_create_cycle(id, parent.as_deref())?;
                let handle = self.state.node_ids.insert_with(id.clone(), PartId)?;
                self.cache_hits += 1;
                self.state.nodes.insert(
                    id.clone(),
                    NodeDef {
                        id: id.clone(),
                        handle,
                        parent: parent.clone(),
                        pivot: piv,
                        translation: tr,
                        rotation: rot,
                        scale: scl,
                        mesh_id: mesh_id.clone(),
                        material_override: material_override.clone(),
                        skin_id: None,
                    },
                );
                self.state.dirty_nodes.insert(id.clone());
                changed_nodes.push(id.clone());
                Ok(())
            }
            Request::CreateNode {
                id,
                parent,
                pivot,
                translation,
                rotation,
                scale,
                mesh_id,
                material_override,
            } => {
                if let Some(ref p) = parent {
                    if !self.state.nodes.contains_key(p) {
                        return Err(RezeError::not_found(format!("parent node '{p}' not found")));
                    }
                }
                if let Some(ref mid) = mesh_id {
                    if !self.state.meshes.contains_key(mid) {
                        return Err(RezeError::not_found(format!("mesh '{mid}' not found")));
                    }
                }
                if let Some(ref mat) = material_override {
                    if !self.state.materials.contains_key(mat) {
                        return Err(RezeError::not_found(format!("material '{mat}' not found")));
                    }
                }
                let piv = parse_vec3_len(pivot)?;
                let tr = parse_vec3_len(translation)?;
                let rot = parse_rot(rotation.as_ref())?;
                let scl = parse_scale(*scale)?;

                self.state
                    .would_create_cycle(id, parent.as_deref())?;
                let handle = self.state.node_ids.insert_with(id.clone(), PartId)?;
                self.cache_hits += 1;
                self.state.nodes.insert(
                    id.clone(),
                    NodeDef {
                        id: id.clone(),
                        handle,
                        parent: parent.clone(),
                        pivot: piv,
                        translation: tr,
                        rotation: rot,
                        scale: scl,
                        mesh_id: mesh_id.clone(),
                        material_override: material_override.clone(),
                        skin_id: None,
                    },
                );
                self.state.dirty_nodes.insert(id.clone());
                changed_nodes.push(id.clone());
                Ok(())
            }
            Request::TransformNode {
                id,
                mode,
                translation,
                rotation,
                scale,
                pivot,
            } => {
                let node = self
                    .state
                    .nodes
                    .get_mut(id)
                    .ok_or_else(|| RezeError::not_found(format!("node '{id}' not found")))?;
                if let Some(t_in) = translation {
                    let t = parse_vec3_len(t_in)?;
                    match mode {
                        TransformMode::Set => node.translation = t,
                        TransformMode::Delta => {
                            node.translation = [
                                normalize_f64(node.translation[0] + t[0])?,
                                normalize_f64(node.translation[1] + t[1])?,
                                normalize_f64(node.translation[2] + t[2])?,
                            ];
                        }
                    }
                }
                if let Some(p_in) = pivot {
                    let p = parse_vec3_len(p_in)?;
                    match mode {
                        TransformMode::Set => node.pivot = p,
                        TransformMode::Delta => {
                            node.pivot = [
                                normalize_f64(node.pivot[0] + p[0])?,
                                normalize_f64(node.pivot[1] + p[1])?,
                                normalize_f64(node.pivot[2] + p[2])?,
                            ];
                        }
                    }
                }
                if let Some(r_in) = rotation {
                    let q = parse_rot(Some(r_in))?;
                    match mode {
                        TransformMode::Set => node.rotation = q,
                        TransformMode::Delta => {
                            let q_old = DQuat::from_xyzw(
                                node.rotation[0],
                                node.rotation[1],
                                node.rotation[2],
                                node.rotation[3],
                            );
                            let q_delta = DQuat::from_xyzw(q[0], q[1], q[2], q[3]);
                            let q_new = (q_delta * q_old).normalize();
                            node.rotation = normalize_quat(q_new.to_array())?;
                        }
                    }
                }
                if let Some(s_in) = scale {
                    let s = parse_scale(*s_in)?;
                    match mode {
                        TransformMode::Set => node.scale = s,
                        TransformMode::Delta => {
                            node.scale = [
                                normalize_f64(node.scale[0] * s[0])?,
                                normalize_f64(node.scale[1] * s[1])?,
                                normalize_f64(node.scale[2] * s[2])?,
                            ];
                        }
                    }
                }
                self.cache_hits += 1;
                self.state.dirty_nodes.insert(id.clone());
                changed_nodes.push(id.clone());
                Ok(())
            }
            Request::DeleteNode { id } => {
                if !self.state.nodes.contains_key(id) {
                    return Err(RezeError::not_found(format!("node '{id}' not found")));
                }
                let to_remove = self.state.subtree_ids(id);
                for nid in &to_remove {
                    self.state.nodes.remove(nid);
                    self.state.attached.remove(nid);
                    self.state.node_ids.remove_by_name(nid);
                    changed_nodes.push(nid.clone());
                }
                // Else a parameter would move a new part that takes one of these names.
                let nodes = &self.state.nodes;
                self.state.param_sources.retain(|s| !matches!(s, ParamBindingSource::Node { id, .. } if !nodes.contains_key(id)));
                for nid in &to_remove {
                    self.param_graph.unregister_target(&format!("node:{nid}"));
                }
                // Tracks on deleted parts would make every later export fail, while skeleton joint tracks stay valid.
                let nodes = &self.state.nodes;
                let skeletons = &self.state.skeletons;
                let mut detached = BTreeSet::new();
                self.state.rig.imported_weights.retain(|_, binding| {
                    if nodes.contains_key(&binding.node_id) { return true; }
                    detached.extend(binding.tracks.iter().map(|t| t.clip.clone()));
                    false
                });
                for (cid, clip) in self.state.clips.iter_mut() {
                    let before = clip.tracks.len();
                    clip.tracks.retain(|t| {
                        nodes.contains_key(&t.node_id)
                            || t.node_id
                                .split_once("::")
                                .and_then(|(sid, jname)| {
                                    skeletons
                                        .get(sid)
                                        .map(|sk| sk.joints.iter().any(|j| j.name == jname))
                                })
                                .unwrap_or(false)
                    });
                    let dropped = before - clip.tracks.len();
                    if dropped > 0 {
                        warnings.push(format!(
                            "delete_node '{id}' removed {dropped} track(s) from clip '{cid}'"
                        ));
                        detached.insert(cid.clone());
                    }
                }
                self.remove_empty_clips(detached, warnings);
                Ok(())
            }
            Request::ReparentNode { id, parent } => {
                if !self.state.nodes.contains_key(id) {
                    return Err(RezeError::not_found(format!("node '{id}' not found")));
                }
                self.state.would_create_cycle(id, parent.as_deref())?;
                if let Some(node) = self.state.nodes.get_mut(id) {
                    node.parent = parent.clone();
                }
                self.state.dirty_nodes.insert(id.clone());
                changed_nodes.push(id.clone());
                Ok(())
            }
            Request::CreateClip {
                id,
                duration_s,
                tracks,
            } => {
                let mut tracks = tracks.clone();
                validate_clip_spec(&self.state, id, *duration_s, &mut tracks)?;
                let handle = self.state.clip_ids.insert_with(id.clone(), ClipId)?;
                self.state.clips.insert(
                    id.clone(),
                    ClipDef {
                        id: id.clone(),
                        handle,
                        duration_s: *duration_s,
                        tracks,
                    },
                );
                Ok(())
            }
            Request::CreateClipUpsert {
                id,
                duration_s,
                tracks,
            } => {
                let mut tracks = tracks.clone();
                validate_clip_spec(&self.state, id, *duration_s, &mut tracks)?;
                if let Some(existing) = self.state.clips.get_mut(id) {
                    existing.duration_s = *duration_s;
                    existing.tracks = tracks;
                } else {
                    let handle = self.state.clip_ids.insert_with(id.clone(), ClipId)?;
                    self.state.clips.insert(
                        id.clone(),
                        ClipDef {
                            id: id.clone(),
                            handle,
                            duration_s: *duration_s,
                            tracks,
                        },
                    );
                }
                Ok(())
            }
            Request::UpdateClip {
                id,
                duration_s,
                tracks,
                upsert,
            } => {
                if let Some(existing) = self.state.clips.get(id) {
                    let eff_dur = duration_s.unwrap_or(existing.duration_s);
                    let mut eff_tracks_owned = tracks.as_deref().unwrap_or(&existing.tracks).to_vec();
                    validate_clip_spec(&self.state, id, eff_dur, &mut eff_tracks_owned)?;
                    let clip_mut = self.state.clips.get_mut(id).expect("checked above");
                    clip_mut.duration_s = eff_dur;
                    clip_mut.tracks = eff_tracks_owned;
                    Ok(())
                } else if *upsert {
                    let dur = duration_s.ok_or_else(|| {
                        RezeError::invalid(
                            "update_clip with upsert=true on a new clip requires duration_s",
                        )
                    })?;
                    let trs = tracks.as_ref().ok_or_else(|| {
                        RezeError::invalid(
                            "update_clip with upsert=true on a new clip requires tracks",
                        )
                    })?;
                    let mut trs_owned = trs.clone();
                    validate_clip_spec(&self.state, id, dur, &mut trs_owned)?;
                    let handle = self.state.clip_ids.insert_with(id.clone(), ClipId)?;
                    self.state.clips.insert(
                        id.clone(),
                        ClipDef {
                            id: id.clone(),
                            handle,
                            duration_s: dur,
                            tracks: trs_owned,
                        },
                    );
                    Ok(())
                } else {
                    Err(RezeError::not_found(format!("clip '{id}' not found")))
                }
            }
            Request::AttachLight { node, light } => {
                self.attach(node, reze_types::Attachment::Light(light.clone()), changed_nodes)
            }
            Request::AttachCamera { node, camera } => {
                self.attach(node, reze_types::Attachment::Camera(camera.clone()), changed_nodes)
            }
            Request::DeleteClip { id } => {
                if self.state.clips.remove(id).is_none() {
                    return Err(RezeError::not_found(format!("clip '{id}' not found")));
                }
                // Shape samplers and motion metadata are keyed by clip name.
                // A later clip with the same name must start without either.
                self.state.rig.clips.remove(id);
                self.state.clip_ids.remove_by_name(id);
                for b in self.state.rig.imported_weights.values_mut() {
                    if b.tracks.iter().any(|t| &t.clip == id) {
                        Arc::make_mut(b).tracks.retain(|t| &t.clip != id);
                    }
                }
                Ok(())
            }
            Request::ImportGlb { path, prefix } => {
                let imported = match preflight_import {
                    Some(imported) => imported,
                    None => read_import(path, prefix)?,
                };
                // Stage every identifier before mutating any map or node. A late
                // collision cannot publish earlier imported material or mesh entries.
                let mut mat_ids = self.state.mat_ids.clone();
                let mut mesh_ids = self.state.mesh_ids.clone();
                let mut node_ids = self.state.node_ids.clone();
                for mat in &imported.materials {
                    mat.validate_imported().map_err(RezeError::invalid)?;
                    mat_ids.insert_with(mat.id.clone(), MatId)?;
                }
                for (mid, _, mdata) in &imported.meshes {
                    mdata.validate()?;
                    mesh_ids.insert_with(mid.clone(), MeshId)?;
                }
                for node in &imported.nodes { node_ids.insert_with(node.id.clone(), PartId)?; }
                for mat in imported.materials {
                    let h = mat_ids.get_handle(&mat.id).ok_or_else(||RezeError::invalid("import material identifier missing"))?;
                    self.state.materials.insert(mat.id.clone(), (h, mat));
                }
                for (mid, mat_id, mdata) in imported.meshes {
                    let h = mesh_ids.get_handle(&mid).ok_or_else(||RezeError::invalid("import mesh identifier missing"))?;
                    let closed = mdata.closed;
                    let recipe = GeomOp::RawMesh { mesh: mdata.clone() };
                    self.state.meshes.insert(
                        mid.clone(),
                        MeshEntry {
                            id: mid.clone(),
                            handle: h,
                            closed,
                            material_id: mat_id,
                            recipe: Arc::new(recipe),
                            data: Arc::new(mdata),
                        },
                    );
                    changed_meshes.push(mid);
                }
                for node in imported.nodes {
                    let h = node_ids.get_handle(&node.id).ok_or_else(||RezeError::invalid("import node identifier missing"))?;
                    self.state.nodes.insert(
                        node.id.clone(),
                        NodeDef {
                            id: node.id.clone(),
                            handle: h,
                            parent: node.parent,
                            pivot: [0.0; 3],
                            translation: node.translation,
                            rotation: node.rotation,
                            scale: node.scale,
                            mesh_id: node.mesh_id,
                            material_override: None,
                            skin_id: None,
                        },
                    );
                    changed_nodes.push(node.id);
                }
                self.state.mat_ids=mat_ids;
                self.state.mesh_ids=mesh_ids;
                self.state.node_ids=node_ids;
                Ok(())
            }
            Request::ApplyKernelSculpt { mesh_id } => {
                let host = self.kernel_host.0.as_ref().ok_or_else(|| {
                    RezeError::new(ErrorCode::AbiMismatch, "no kernel host initialized")
                })?;
                let vtable = host.vtable().ok_or_else(|| {
                    RezeError::new(
                        ErrorCode::AbiMismatch,
                        "no cdylib kernel loaded; call reload_kernel first",
                    )
                })?;
                let entry = self
                    .state
                    .meshes
                    .get_mut(mesh_id)
                    .ok_or_else(|| RezeError::not_found(format!("mesh '{mesh_id}' not found")))?;
                let mut mdata = (*entry.data).clone();
                let vcount = mdata.positions.len();
                let flat_pos: &mut [f32] = unsafe {
                    core::slice::from_raw_parts_mut(
                        mdata.positions.as_mut_ptr() as *mut f32,
                        vcount * 3,
                    )
                };
                let flat_nrm: &mut [f32] = unsafe {
                    core::slice::from_raw_parts_mut(
                        mdata.normals.as_mut_ptr() as *mut f32,
                        vcount * 3,
                    )
                };
                let flat_idx: &[u32] = unsafe {
                    core::slice::from_raw_parts(
                        mdata.indices.as_ptr() as *const u32,
                        mdata.indices.len() * 3,
                    )
                };
                let rc = unsafe {
                    (vtable.apply_live_sculpt_step)(
                        flat_pos.as_mut_ptr(),
                        flat_nrm.as_mut_ptr(),
                        vcount,
                        flat_idx.as_ptr(),
                        flat_idx.len(),
                    )
                };
                if rc != REZE_OK {
                    return Err(RezeError::geom(format!(
                        "hot-reloaded kernel returned error status {rc}"
                    )));
                }
                entry.data = Arc::new(mdata);
                self.state.dirty_meshes.insert(mesh_id.clone());
                changed_meshes.push(mesh_id.clone());
                for n in self.state.nodes.values() {
                    if n.mesh_id.as_deref() == Some(mesh_id.as_str()) {
                        self.state.dirty_nodes.insert(n.id.clone());
                        changed_nodes.push(n.id.clone());
                    }
                }
                Ok(())
            }
            Request::Rig { cmd } => {
                rig_handler::handle(self, cmd, changed_meshes, changed_nodes)
            }
            Request::CreateSkeleton { id, joints } => {
                skin_lod_handler::handle_create_skeleton(self, id, joints)
            }
            Request::BindSkin {
                node_id,
                mesh_id,
                skeleton_id,
                mode,
            } => skin_lod_handler::handle_bind_skin(
                self,
                node_id,
                mesh_id.as_deref(),
                skeleton_id,
                mode,
                changed_meshes,
                changed_nodes,
            ),
            Request::GenerateLodChain {
                mesh_id,
                config,
                out_prefix,
            } => {
                let _ = skin_lod_handler::handle_generate_lod_chain(
                    self,
                    mesh_id,
                    config.as_ref(),
                    out_prefix.as_deref(),
                    changed_meshes,
                )?;
                Ok(())
            }
            Request::GenerateCollisionProxy {
                target,
                kind,
                out_mesh_id,
            } => {
                let _ = skin_lod_handler::handle_generate_collision_proxy(
                    self,
                    target,
                    *kind,
                    out_mesh_id.as_deref(),
                    changed_meshes,
                )?;
                Ok(())
            }
            Request::SnapContact {
                node_id,
                target,
                my_anchor,
                target_anchor,
                gap,
            } => {
                let res = spatial::handle_snap_contact(
                    self,
                    node_id,
                    target,
                    *my_anchor,
                    *target_anchor,
                    gap,
                    changed_nodes,
                )?;
                *extra_data = Some(res);
                Ok(())
            }
            Request::SetParam { name, value } => {
                self.state.params.insert(name.clone(), value.clone());
                self.apply_param_updates(
                    &[name.clone()],
                    changed_meshes,
                    changed_nodes,
                    warnings,
                )
            }
            Request::SetParams { params } => {
                let mut names = Vec::with_capacity(params.len());
                for (k, v) in params {
                    self.state.params.insert(k.clone(), v.clone());
                    names.push(k.clone());
                }
                self.apply_param_updates(&names, changed_meshes, changed_nodes, warnings)
            }
            Request::PolarInstancedArray {
                id_prefix,
                parent,
                mesh_id,
                count,
                axis,
                radius,
                start_angle,
                total_angle,
                offset,
                material_override,
            } => {
                if *count == 0 {
                    return Err(RezeError::invalid("polar_instanced_array count must be >= 1"));
                }
                if let Some(ref p) = parent {
                    if !self.state.nodes.contains_key(p) {
                        return Err(RezeError::not_found(format!("parent node '{p}' not found")));
                    }
                }
                if !self.state.meshes.contains_key(mesh_id) {
                    return Err(RezeError::not_found(format!("mesh '{mesh_id}' not found")));
                }
                if let Some(ref mat) = material_override {
                    if !self.state.materials.contains_key(mat) {
                        return Err(RezeError::not_found(format!("material '{mat}' not found")));
                    }
                }
                let r_m = radius.as_length_m()?;
                let start_rad = start_angle.as_angle_rad()?;
                let total_rad = total_angle.as_angle_rad()?;
                let off = parse_vec3_len(offset)?;
                let full_circle = (total_rad.abs() - std::f64::consts::TAU).abs() < 1e-5;
                let denom = if full_circle || *count == 1 {
                    *count as f64
                } else {
                    (*count - 1) as f64
                };
                let radial = match axis {
                    reze_ops::Axis::X => DVec3::new(0.0, r_m, 0.0),
                    reze_ops::Axis::Y | reze_ops::Axis::Z => DVec3::new(r_m, 0.0, 0.0),
                };
                for i in 0..*count {
                    let th = start_rad + (i as f64 / denom) * total_rad;
                    let q = match axis {
                        reze_ops::Axis::X => DQuat::from_rotation_x(th),
                        reze_ops::Axis::Y => DQuat::from_rotation_y(th),
                        reze_ops::Axis::Z => DQuat::from_rotation_z(th),
                    };
                    let pos = q * radial + DVec3::from_array(off);
                    let nid = format!("{id_prefix}_{i}");
                    self.state.would_create_cycle(&nid, parent.as_deref())?;
                    let handle = self.state.node_ids.insert_with(nid.clone(), PartId)?;
                    self.state.nodes.insert(
                        nid.clone(),
                        NodeDef {
                            id: nid.clone(),
                            handle,
                            parent: parent.clone(),
                            pivot: [0.0; 3],
                            translation: [
                                normalize_f64(pos.x)?,
                                normalize_f64(pos.y)?,
                                normalize_f64(pos.z)?,
                            ],
                            rotation: normalize_quat(q.to_array())?,
                            scale: [1.0, 1.0, 1.0],
                            mesh_id: Some(mesh_id.clone()),
                            material_override: material_override.clone(),
                            skin_id: None,
                        },
                    );
                    self.state.dirty_nodes.insert(nid.clone());
                    changed_nodes.push(nid);
                }
                Ok(())
            }
            Request::BoltCircle {
                id_prefix,
                parent,
                radius_bolt,
                bolt_r,
                bolt_h,
                count,
                axis,
                center_offset,
                material_id,
            } => {
                if *count == 0 {
                    return Err(RezeError::invalid("bolt_circle count must be >= 1"));
                }
                if let Some(ref p) = parent {
                    if !self.state.nodes.contains_key(p) {
                        return Err(RezeError::not_found(format!("parent node '{p}' not found")));
                    }
                }
                if let Some(ref mat) = material_id {
                    if !self.state.materials.contains_key(mat) {
                        return Err(RezeError::not_found(format!("material '{mat}' not found")));
                    }
                }
                let rb = radius_bolt.as_length_m()?;
                let br = bolt_r.as_length_m()?;
                let bh = bolt_h.as_length_m()?;
                let off = parse_vec3_len(center_offset)?;
                let mesh_id = format!("{id_prefix}_bolt_mesh");
                let base_cyl = GeomOp::Cylinder {
                    r: ScalarInput::Number(br),
                    h: ScalarInput::Number(bh),
                    segs: 12,
                };
                let recipe = match axis {
                    reze_ops::Axis::Y => base_cyl,
                    reze_ops::Axis::X => GeomOp::Transform {
                        inner: Box::new(base_cyl),
                        translation: [0.0.into(), 0.0.into(), 0.0.into()],
                        rotation: [0.0.into(), 0.0.into(), "90 deg".into()],
                        scale: [1.0, 1.0, 1.0],
                    },
                    reze_ops::Axis::Z => GeomOp::Transform {
                        inner: Box::new(base_cyl),
                        translation: [0.0.into(), 0.0.into(), 0.0.into()],
                        rotation: ["90 deg".into(), 0.0.into(), 0.0.into()],
                        scale: [1.0, 1.0, 1.0],
                    },
                };
                let (mdata, mut w) = eval_geom_op(&recipe, true)?;
                warnings.append(&mut w);
                let mhandle = self.state.mesh_ids.insert_with(mesh_id.clone(), MeshId)?;
                self.state.meshes.insert(
                    mesh_id.clone(),
                    MeshEntry {
                        id: mesh_id.clone(),
                        handle: mhandle,
                        closed: true,
                        material_id: material_id.clone(),
                        recipe: recipe.into(),
                        data: Arc::new(mdata),
                    },
                );
                self.state.dirty_meshes.insert(mesh_id.clone());
                changed_meshes.push(mesh_id.clone());

                let radial = match axis {
                    reze_ops::Axis::X => DVec3::new(0.0, rb, 0.0),
                    reze_ops::Axis::Y | reze_ops::Axis::Z => DVec3::new(rb, 0.0, 0.0),
                };
                for i in 0..*count {
                    let th = (i as f64 / *count as f64) * std::f64::consts::TAU;
                    let q = match axis {
                        reze_ops::Axis::X => DQuat::from_rotation_x(th),
                        reze_ops::Axis::Y => DQuat::from_rotation_y(th),
                        reze_ops::Axis::Z => DQuat::from_rotation_z(th),
                    };
                    let pos = q * radial + DVec3::from_array(off);
                    let nid = format!("{id_prefix}_{i}");
                    self.state.would_create_cycle(&nid, parent.as_deref())?;
                    let handle = self.state.node_ids.insert_with(nid.clone(), PartId)?;
                    self.state.nodes.insert(
                        nid.clone(),
                        NodeDef {
                            id: nid.clone(),
                            handle,
                            parent: parent.clone(),
                            pivot: [0.0; 3],
                            translation: [
                                normalize_f64(pos.x)?,
                                normalize_f64(pos.y)?,
                                normalize_f64(pos.z)?,
                            ],
                            rotation: normalize_quat(q.to_array())?,
                            scale: [1.0, 1.0, 1.0],
                            mesh_id: Some(mesh_id.clone()),
                            material_override: None,
                            skin_id: None,
                        },
                    );
                    self.state.dirty_nodes.insert(nid.clone());
                    changed_nodes.push(nid);
                }
                Ok(())
            }
            Request::PbrPreset {
                id,
                preset,
                base_color,
            } => {
                let def = reze_expr::pbr_preset_material(id, preset, *base_color)?;
                let handle = self.state.mat_ids.insert_with(id.clone(), MatId)?;
                self.state.materials.insert(id.clone(), (handle, def));
                Ok(())
            }
            Request::HingeAssembly {
                id_prefix,
                parent,
                pivot,
                axis,
                width,
                ear_radius,
                pin_radius,
                pin_length,
                ear_gap,
                plate_thickness,
                material_ear,
                material_pin,
                create_hinge_node,
            } => {
                *extra_data = macros::handle_hinge_assembly(
                    self,
                    id_prefix,
                    parent.as_deref(),
                    pivot,
                    *axis,
                    width,
                    ear_radius,
                    pin_radius,
                    pin_length.as_ref(),
                    ear_gap.as_ref(),
                    plate_thickness.as_ref(),
                    material_ear.as_deref(),
                    material_pin.as_deref(),
                    *create_hinge_node,
                    changed_meshes,
                    changed_nodes,
                    warnings,
                )?;
                Ok(())
            }
            Request::TrunnionMount {
                id_prefix,
                parent,
                center,
                span,
                axis,
                shaft_radius,
                collar_radius,
                bearing_width,
                inner_reach,
                pod_radius,
                material_shaft,
                material_cap,
            } => {
                *extra_data = macros::handle_trunnion_mount(
                    self,
                    id_prefix,
                    parent.as_deref(),
                    center,
                    span,
                    *axis,
                    shaft_radius,
                    collar_radius,
                    bearing_width,
                    inner_reach.as_ref(),
                    pod_radius.as_ref(),
                    material_shaft.as_deref(),
                    material_cap.as_deref(),
                    changed_meshes,
                    changed_nodes,
                    warnings,
                )?;
                Ok(())
            }
            Request::RecessedBezel {
                id_prefix,
                parent,
                translation,
                rotation,
                outer_radius,
                inner_radius,
                depth,
                rim_bevel,
                optic_depth,
                material_bezel,
                material_optic,
            } => {
                *extra_data = macros::handle_recessed_bezel(
                    self,
                    id_prefix,
                    parent.as_deref(),
                    translation,
                    rotation.as_ref(),
                    outer_radius,
                    inner_radius,
                    depth,
                    rim_bevel.as_ref(),
                    optic_depth.as_ref(),
                    material_bezel.as_deref(),
                    material_optic.as_deref(),
                    changed_meshes,
                    changed_nodes,
                    warnings,
                )?;
                Ok(())
            }
            Request::BoltedFlange {
                id_prefix,
                parent,
                center,
                axis,
                outer_radius,
                inner_radius,
                thickness,
                bolt_circle_radius,
                bolt_radius,
                bolt_height,
                bolt_count,
                material_flange,
                material_bolt,
            } => {
                *extra_data = macros::handle_bolted_flange(
                    self,
                    id_prefix,
                    parent.as_deref(),
                    center,
                    *axis,
                    outer_radius,
                    inner_radius.as_ref(),
                    thickness,
                    bolt_circle_radius,
                    bolt_radius,
                    bolt_height,
                    *bolt_count,
                    material_flange.as_deref(),
                    material_bolt.as_deref(),
                    changed_meshes,
                    changed_nodes,
                    warnings,
                )?;
                Ok(())
            }
            Request::CoiledHose {
                id_prefix,
                parent,
                start,
                end,
                coil_radius,
                wire_radius,
                turns,
                sag,
                radial_segs,
                add_couplers,
                material_hose,
                material_coupler,
            } => {
                *extra_data = macros::handle_coiled_hose(
                    self,
                    id_prefix,
                    parent.as_deref(),
                    start,
                    end,
                    coil_radius,
                    wire_radius,
                    *turns,
                    sag.as_ref(),
                    *radial_segs,
                    *add_couplers,
                    material_hose.as_deref(),
                    material_coupler.as_deref(),
                    changed_meshes,
                    changed_nodes,
                    warnings,
                )?;
                Ok(())
            }
            Request::RouteCable {
                id_prefix,
                parent,
                path,
                radius,
                min_bend_radius,
                radial_segs,
                curve_samples,
                clip_positions_t,
                add_fittings,
                add_clips,
                material_hose,
                material_fitting,
                material_clip,
            } => {
                *extra_data = macros::handle_route_cable(
                    self,
                    id_prefix,
                    parent.as_deref(),
                    path,
                    radius,
                    min_bend_radius.as_ref(),
                    *radial_segs,
                    *curve_samples,
                    clip_positions_t,
                    *add_fittings,
                    *add_clips,
                    material_hose.as_deref(),
                    material_fitting.as_deref(),
                    material_clip.as_deref(),
                    changed_meshes,
                    changed_nodes,
                    warnings,
                )?;
                Ok(())
            }
            Request::BakeMeshTextures {
                mesh_id,
                out_texture_id,
                out_material_id,
                base_texture_id,
                size,
                edge_wear,
                cavity_ao,
                height_weathering,
                ground_y,
                decals,
                seed,
            } => {
                *extra_data = tex_handler::handle_bake_mesh_textures_ex(
                    self,
                    &tex_handler::BakeMeshParams {
                        mesh_id,
                        out_texture_id,
                        out_material_id: out_material_id.as_deref(),
                        base_texture_id: base_texture_id.as_deref(),
                        size: *size,
                        edge_wear: *edge_wear,
                        cavity_ao: *cavity_ao,
                        height_weathering: *height_weathering,
                        ground_y: *ground_y,
                        decals,
                        seed: *seed,
                    },
                )?;
                Ok(())
            }
            Request::WheelAssembly {
                id_prefix,
                parent,
                center,
                axis,
                tire_radius,
                rim_radius,
                width,
                lug_count,
                material_tire,
                material_rim,
                material_lug,
            } => {
                *extra_data = macros::handle_wheel_assembly(
                    self,
                    id_prefix,
                    parent.as_deref(),
                    center,
                    *axis,
                    tire_radius,
                    rim_radius,
                    width,
                    *lug_count,
                    material_tire.as_deref(),
                    material_rim.as_deref(),
                    material_lug.as_deref(),
                    changed_meshes,
                    changed_nodes,
                    warnings,
                )?;
                Ok(())
            }
            Request::ClevisLinkage {
                id_prefix,
                parent,
                anchor_a,
                anchor_b,
                node_a,
                node_b,
                offset_a,
                offset_b,
                axis,
                rod_radius,
                clevis_width,
                ear_radius,
                pin_radius,
                link_length,
                material_rod,
                material_pin,
                clip_id,
                samples,
                rod_node_parent,
            } => {
                *extra_data = macros::handle_clevis_linkage(
                    self,
                    id_prefix,
                    parent.as_deref(),
                    anchor_a,
                    anchor_b,
                    node_a.as_deref(),
                    node_b.as_deref(),
                    offset_a.as_ref(),
                    offset_b.as_ref(),
                    *axis,
                    rod_radius,
                    clevis_width,
                    ear_radius,
                    pin_radius,
                    link_length.as_ref(),
                    material_rod.as_deref(),
                    material_pin.as_deref(),
                    clip_id.as_deref(),
                    *samples,
                    rod_node_parent.as_deref(),
                    changed_meshes,
                    changed_nodes,
                    warnings,
                )?;
                Ok(())
            }
            Request::Solve2BoneIk {
                root,
                target,
                pole,
                len_a,
                len_b,
                aim_axis,
                node_a,
                node_b,
                end_node,
                clip_id,
                time_s,
                apply_rest,
            } => {
                *extra_data = Some(ik::handle_solve_2bone_ik(
                    self,
                    root,
                    target,
                    pole,
                    len_a,
                    len_b,
                    *aim_axis,
                    node_a.as_deref(),
                    node_b.as_deref(),
                    end_node.as_deref(),
                    clip_id.as_deref(),
                    *time_s,
                    *apply_rest,
                    changed_nodes,
                )?);
                Ok(())
            }
            _ => Err(RezeError::invalid("unexpected request variant")),
        }
    }

    fn apply_param_updates(
        &mut self,
        changed_params: &[String],
        changed_meshes: &mut Vec<String>,
        changed_nodes: &mut Vec<String>,
        warnings: &mut Vec<String>,
    ) -> RezeResult<()> {
        reze_expr::validate_params_acyclic(&self.state.params)?;
        let affected: BTreeSet<String> = self
            .param_graph
            .affected_targets_transitive(changed_params, &self.state.params)
            .into_iter()
            .collect();
        if affected.is_empty() {
            return Ok(());
        }

        let sources = self.state.param_sources.clone();

        // Phase 1: Materials
        for src in &sources {
            if let ParamBindingSource::Material {
                id,
                raw_request_json,
            } = src
            {
                if !affected.contains(&format!("mat:{id}")) || !self.state.materials.contains_key(id)
                {
                    continue;
                }
                let resolved = reze_expr::eval_expr_json(raw_request_json, &self.state.params)?;
                let req: Request = serde_json::from_value(resolved)
                    .map_err(|e| RezeError::expr(format!("material re-eval failed: {e}")))?;
                match req {
                    Request::CreateMaterial {
                        base_color,
                        metallic,
                        roughness,
                        emissive,
                        alpha_mode,
                        clearcoat,
                        double_sided,
                        texture_id,
                        ..
                    }
                    | Request::CreateMaterialUpsert {
                        base_color,
                        metallic,
                        roughness,
                        emissive,
                        alpha_mode,
                        clearcoat,
                        double_sided,
                        texture_id,
                        ..
                    } => {
                        for &v in base_color
                            .iter()
                            .chain(emissive.iter())
                            .chain([&metallic, &roughness])
                        {
                            if !v.is_finite() {
                                return Err(RezeError::invalid("non-finite material parameter"));
                            }
                        }
                        check_unit_range(base_color.iter().chain([&metallic, &roughness]))?;
                        let emissive = checked_glow(id, emissive, self.reading_old_log, warnings)?;
                        if let Some((_, mat)) = self.state.materials.get_mut(id) {
                            mat.base_color = base_color;
                            mat.metallic = metallic;
                            mat.roughness = roughness;
                            mat.emissive = emissive;
                            mat.alpha_mode = alpha_mode;
                            mat.clearcoat = clearcoat;
                            mat.double_sided = double_sided;
                            mat.texture_id = texture_id;
                            mat.imported = None;
                        }
                    }
                    Request::UpdateMaterial { patch, .. } => {
                        if let Some(bc) = patch.base_color {
                            if !bc.iter().all(|v| v.is_finite()) {
                                return Err(RezeError::invalid("non-finite base_color"));
                            }
                        }
                        if let Some(m) = patch.metallic {
                            if !m.is_finite() {
                                return Err(RezeError::invalid("non-finite metallic"));
                            }
                        }
                        if let Some(r) = patch.roughness {
                            if !r.is_finite() {
                                return Err(RezeError::invalid("non-finite roughness"));
                            }
                        }
                        if let Some(e) = patch.emissive {
                            if !e.iter().all(|v| v.is_finite()) {
                                return Err(RezeError::invalid("non-finite emissive"));
                            }
                        }
                        if let Some((_, mat)) = self.state.materials.get(id) {
                            let bc = patch.base_color.unwrap_or(mat.base_color);
                            let m = patch.metallic.unwrap_or(mat.metallic);
                            let r = patch.roughness.unwrap_or(mat.roughness);
                            check_unit_range(bc.iter().chain([&m, &r]))?;
                        }
                        if let Some((_, mat)) = self.state.materials.get_mut(id) {
                            if let Some(bc) = patch.base_color {
                                mat.base_color = bc;
                            }
                            if let Some(m) = patch.metallic {
                                mat.metallic = m;
                            }
                            if let Some(r) = patch.roughness {
                                mat.roughness = r;
                            }
                            if let Some(e) = patch.emissive {
                                mat.emissive = checked_glow(id, e, self.reading_old_log, warnings)?;
                            }
                            if let Some(am) = patch.alpha_mode {
                                mat.alpha_mode = am;
                            }
                            if let Some(cc) = patch.clearcoat {
                                mat.clearcoat = cc;
                                if let Some(imported)=&mut mat.imported {
                                    imported.extensions.clearcoat=cc;
                                    if cc.is_none(){use reze_types::ImportedTextureRole::{Clearcoat,ClearcoatRoughness,ClearcoatNormal};imported.textures.remove(&Clearcoat);imported.textures.remove(&ClearcoatRoughness);imported.textures.remove(&ClearcoatNormal);}
                                }
                            }
                            if let Some(ds) = patch.double_sided {
                                mat.double_sided = ds;
                            }
                            if let Some(tid) = patch.texture_id {
                                mat.texture_id = tid;
                                mat.imported = None;
                            }
                            if mat.imported.is_some(){mat.validate_imported().map_err(RezeError::invalid)?;}
                        }
                    }
                    _ => {}
                }
                for n in self.state.nodes.values() {
                    let uses_override = n.material_override.as_deref() == Some(id.as_str());
                    let uses_mesh = n.material_override.is_none()
                        && n.mesh_id
                            .as_ref()
                            .and_then(|mid| self.state.meshes.get(mid))
                            .and_then(|m| m.material_id.as_deref())
                            == Some(id.as_str());
                    if uses_override || uses_mesh {
                        self.state.dirty_nodes.insert(n.id.clone());
                        if !changed_nodes.contains(&n.id) {
                            changed_nodes.push(n.id.clone());
                        }
                    }
                }
            }
        }

        // Phase 2: Meshes
        for src in &sources {
            if let ParamBindingSource::Mesh {
                id,
                closed,
                recipe_json,
                ..
            } = src
            {
                if !affected.contains(&format!("mesh:{id}")) || !self.state.meshes.contains_key(id) {
                    continue;
                }
                let resolved = reze_expr::eval_expr_json(recipe_json, &self.state.params)?;
                let recipe: GeomOp = serde_json::from_value(resolved)
                    .map_err(|e| RezeError::expr(format!("mesh '{id}' re-eval failed: {e}")))?;
                let (data, mut w) = eval_geom_op(&recipe, *closed)?;
                warnings.append(&mut w);
                if let Some(entry) = self.state.meshes.get_mut(id) {
                    entry.recipe = recipe.into();
                    entry.data = Arc::new(data);
                }
                self.state.dirty_meshes.insert(id.clone());
                if !changed_meshes.contains(id) {
                    changed_meshes.push(id.clone());
                }
                for n in self.state.nodes.values() {
                    if n.mesh_id.as_deref() == Some(id.as_str()) {
                        self.state.dirty_nodes.insert(n.id.clone());
                        if !changed_nodes.contains(&n.id) {
                            changed_nodes.push(n.id.clone());
                        }
                    }
                }
            }
        }

        // Phase 3: Nodes
        for src in &sources {
            if let ParamBindingSource::Node {
                id,
                raw_request_json,
            } = src
            {
                if !affected.contains(&format!("node:{id}")) || !self.state.nodes.contains_key(id) {
                    continue;
                }
                let resolved = reze_expr::eval_expr_json(raw_request_json, &self.state.params)?;
                let req: Request = serde_json::from_value(resolved)
                    .map_err(|e| RezeError::expr(format!("node '{id}' re-eval failed: {e}")))?;
                match req {
                    Request::CreateNode {
                        pivot,
                        translation,
                        rotation,
                        scale,
                        mesh_id,
                        material_override,
                        ..
                    } => {
                        let piv = parse_vec3_len(&pivot)?;
                        let tr = parse_vec3_len(&translation)?;
                        let rot = parse_rot(rotation.as_ref())?;
                        let scl = parse_scale(scale)?;
                        if let Some(node) = self.state.nodes.get_mut(id) {
                            node.pivot = piv;
                            node.translation = tr;
                            node.rotation = rot;
                            node.scale = scl;
                            node.mesh_id = mesh_id;
                            node.material_override = material_override;
                        }
                    }
                    Request::CreateNodeEx {
                        parent,
                        pivot,
                        translation,
                        rotation,
                        scale,
                        mesh_id,
                        material_override,
                        attach,
                        ..
                    } => {
                        let piv = parse_vec3_len(&pivot)?;
                        let mut tr = parse_vec3_len(&translation)?;
                        let rot = parse_rot(rotation.as_ref())?;
                        let scl = parse_scale(scale)?;
                        if let Some(ref att) = attach {
                            tr = self.resolve_attach_translation(
                                att,
                                parent.as_deref(),
                                piv,
                                rot,
                                scl,
                                mesh_id.as_deref(),
                            )?;
                        }
                        if let Some(node) = self.state.nodes.get_mut(id) {
                            node.pivot = piv;
                            node.translation = tr;
                            node.rotation = rot;
                            node.scale = scl;
                            node.mesh_id = mesh_id;
                            node.material_override = material_override;
                        }
                    }
                    Request::TransformNode {
                        mode,
                        translation,
                        rotation,
                        scale,
                        pivot,
                        ..
                    } => {
                        if let Some(node) = self.state.nodes.get_mut(id) {
                            if let Some(ref t_in) = translation {
                                let t = parse_vec3_len(t_in)?;
                                if mode == TransformMode::Set {
                                    node.translation = t;
                                }
                            }
                            if let Some(ref p_in) = pivot {
                                let p = parse_vec3_len(p_in)?;
                                if mode == TransformMode::Set {
                                    node.pivot = p;
                                }
                            }
                            if let Some(ref r_in) = rotation {
                                let q = parse_rot(Some(r_in))?;
                                if mode == TransformMode::Set {
                                    node.rotation = q;
                                }
                            }
                            if let Some(s_in) = scale {
                                let s = parse_scale(s_in)?;
                                if mode == TransformMode::Set {
                                    node.scale = s;
                                }
                            }
                        }
                    }
                    _ => {}
                }
                self.state.dirty_nodes.insert(id.clone());
                if !changed_nodes.contains(id) {
                    changed_nodes.push(id.clone());
                }
            }
        }

        Ok(())
    }

    fn resolve_attach_translation(
        &self,
        att: &AttachSpec,
        parent: Option<&str>,
        pivot: [f64; 3],
        rotation: [f64; 4],
        scale: [f64; 3],
        mesh_id: Option<&str>,
    ) -> RezeResult<[f64; 3]> {
        let world_mats = self.compute_world_matrices();
        let target_node = self
            .state
            .nodes
            .get(&att.to)
            .ok_or_else(|| RezeError::not_found(format!("attach target '{}' not found", att.to)))?;
        let target_wm = world_mats.get(&att.to).copied().unwrap_or(DMat4::IDENTITY);
        let (t_min, t_max) = if let Some(ref mid) = target_node.mesh_id {
            if let Some(m) = self.state.meshes.get(mid) {
                world_mesh_aabb(&m.data, target_wm)
            } else {
                let p = target_wm.transform_point3(DVec3::ZERO);
                (p, p)
            }
        } else {
            let p = target_wm.transform_point3(DVec3::ZERO);
            (p, p)
        };
        let target_pt = anchor_point(t_min, t_max, att.target_anchor);

        let tp = DMat4::from_translation(DVec3::from_array(pivot));
        let r = DMat4::from_quat(DQuat::from_xyzw(
            rotation[0],
            rotation[1],
            rotation[2],
            rotation[3],
        ));
        let s = DMat4::from_scale(DVec3::from_array(scale));
        let tnp = DMat4::from_translation(-DVec3::from_array(pivot));
        let local_no_trans = tp * r * s * tnp;

        let (m_min, m_max) = if let Some(mid) = mesh_id {
            let m = self
                .state
                .meshes
                .get(mid)
                .ok_or_else(|| RezeError::not_found(format!("mesh '{mid}' not found")))?;
            world_mesh_aabb(&m.data, local_no_trans)
        } else {
            (DVec3::ZERO, DVec3::ZERO)
        };
        let my_anchor_local = anchor_point(m_min, m_max, att.my_anchor);
        let offset = DVec3::new(
            att.offset[0].as_length_m()?,
            att.offset[1].as_length_m()?,
            att.offset[2].as_length_m()?,
        );

        let parent_wm = match parent {
            Some(pid) => world_mats.get(pid).copied().unwrap_or(DMat4::IDENTITY),
            None => DMat4::IDENTITY,
        };
        // Desired world anchor: target_pt + offset = parent_wm * (T_local * my_anchor_local)
        // => T_local + my_anchor_local = parent_wm.inverse() * (target_pt + offset)
        let desired_in_parent = parent_wm.inverse().transform_point3(target_pt + offset);
        let local_t = desired_in_parent - my_anchor_local;
        Ok([
            normalize_f64(local_t.x)?,
            normalize_f64(local_t.y)?,
            normalize_f64(local_t.z)?,
        ])
    }

    fn inspect_value(&self, target: Option<&str>, mode: InspectMode) -> RezeResult<serde_json::Value> {
        if let Some(id) = target {
            if let Some(m) = self.state.meshes.get(id) {
                let (bmin, bmax) = m.data.bounds();
                return Ok(json!({
                    "kind": "mesh",
                    "id": m.id,
                    "handle": m.handle.0,
                    "closed": m.closed,
                    "vertices": m.data.positions.len(),
                    "triangles": m.data.indices.len(),
                    "signed_volume": m.data.signed_volume(),
                    "bounds": [bmin, bmax],
                }));
            }
            if let Some(n) = self.state.nodes.get(id) {
                let instances = n
                    .mesh_id
                    .as_ref()
                    .map(|mid| {
                        self.state
                            .nodes
                            .values()
                            .filter(|x| x.mesh_id.as_deref() == Some(mid.as_str()))
                            .count()
                    })
                    .unwrap_or(0);
                return Ok(json!({
                    "kind": "node",
                    "id": n.id,
                    "handle": n.handle.0,
                    "parent": n.parent,
                    "pivot": n.pivot,
                    "translation": n.translation,
                    "rotation": n.rotation,
                    "scale": n.scale,
                    "mesh_id": n.mesh_id,
                    "mesh_instance_count": instances,
                }));
            }
            return Err(RezeError::not_found(format!("target '{id}' not found")));
        }

        // Whole-scene bounds in world space
        let world_mats = self.compute_world_matrices();
        let mut wmin = [f64::INFINITY; 3];
        let mut wmax = [f64::NEG_INFINITY; 3];
        let mut total_tris = 0usize;
        let mut mesh_nodes = 0usize;
        for (nid, n) in &self.state.nodes {
            if let Some(ref mid) = n.mesh_id {
                if let Some(m) = self.state.meshes.get(mid) {
                    mesh_nodes += 1;
                    total_tris += m.data.indices.len();
                    let wm = world_mats.get(nid).copied().unwrap_or(DMat4::IDENTITY);
                    for p in &m.data.positions {
                        let wp = wm.transform_point3(DVec3::new(
                            p[0] as f64,
                            p[1] as f64,
                            p[2] as f64,
                        ));
                        for i in 0..3 {
                            wmin[i] = wmin[i].min(wp[i]);
                            wmax[i] = wmax[i].max(wp[i]);
                        }
                    }
                }
            }
        }
        if mesh_nodes == 0 {
            wmin = [0.0; 3];
            wmax = [0.0; 3];
        }
        if mode == InspectMode::Summary {
            let mut node_summaries = Vec::new();
            let mut aabbs: Vec<(String, DVec3, DVec3)> = Vec::new();
            let mut mesh_metrics: BTreeMap<&str, (usize, f64)> = BTreeMap::new();
            for (nid, n) in &self.state.nodes {
                if let Some(ref mid) = n.mesh_id {
                    if let Some(m) = self.state.meshes.get(mid) {
                        let wm = world_mats.get(nid).copied().unwrap_or(DMat4::IDENTITY);
                        let (mn, mx) = world_mesh_aabb(&m.data, wm);
                        let det = wm.determinant().abs();
                        let (open_edges, mesh_volume) = *mesh_metrics
                            .entry(mid.as_str())
                            .or_insert_with(|| {
                                (count_welded_open_edges(&m.data), m.data.signed_volume())
                            });
                        node_summaries.push(json!({
                            "id": nid,
                            "mesh_id": mid,
                            "world_aabb": [mn.to_array(), mx.to_array()],
                            "signed_volume": mesh_volume * det,
                            "open_edges": open_edges,
                            "triangles": m.data.indices.len(),
                        }));
                        aabbs.push((nid.clone(), mn, mx));
                    }
                }
            }
            let mut min_gap_mm = f64::INFINITY;
            let mut closest_pair: Option<(String, String)> = None;
            let mut pairwise_gaps = Vec::new();
            for i in 0..aabbs.len() {
                for j in (i + 1)..aabbs.len() {
                    let g_m = aabb_distance(aabbs[i].1, aabbs[i].2, aabbs[j].1, aabbs[j].2);
                    let g_mm = g_m * 1000.0;
                    if g_mm < min_gap_mm {
                        min_gap_mm = g_mm;
                        closest_pair = Some((aabbs[i].0.clone(), aabbs[j].0.clone()));
                    }
                    pairwise_gaps.push(json!({
                        "a": aabbs[i].0,
                        "b": aabbs[j].0,
                        "min_gap_mm": g_mm,
                    }));
                }
            }
            let mut summary = serde_json::Map::new();
            summary.insert("kind".into(), json!("scene_summary"));
            summary.insert("rev".into(), json!(self.state.rev));
            summary.insert("bounds".into(), json!([wmin, wmax]));
            summary.insert("total_triangles".into(), json!(total_tris));
            summary.insert("nodes".into(), serde_json::Value::Array(node_summaries));
            summary.insert(
                "min_gap_mm".into(),
                json!(if min_gap_mm.is_finite() {
                    Some(min_gap_mm)
                } else {
                    None
                }),
            );
            summary.insert("closest_pair".into(), json!(closest_pair));
            summary.insert(
                "pairwise_gaps".into(),
                serde_json::Value::Array(pairwise_gaps),
            );
            return Ok(serde_json::Value::Object(summary));
        }
        Ok(json!({
            "kind": "scene",
            "rev": self.state.rev,
            "stats": self.stats(),
            "mesh_defs": self.state.meshes.len(),
            "mesh_nodes": mesh_nodes,
            "total_triangles": total_tris,
            "bounds": [wmin, wmax],
            "dirty_meshes": self.state.dirty_meshes.iter().collect::<Vec<_>>(),
            "dirty_nodes": self.state.dirty_nodes.iter().collect::<Vec<_>>(),
        }))
    }

    fn compute_world_matrices(&self) -> BTreeMap<String, DMat4> {
        let mut cache: BTreeMap<String, DMat4> = BTreeMap::new();
        fn local_mat(n: &NodeDef) -> DMat4 {
            let t = DMat4::from_translation(DVec3::from_array(n.translation));
            let tp = DMat4::from_translation(DVec3::from_array(n.pivot));
            let r = DMat4::from_quat(DQuat::from_xyzw(
                n.rotation[0],
                n.rotation[1],
                n.rotation[2],
                n.rotation[3],
            ));
            let s = DMat4::from_scale(DVec3::from_array(n.scale));
            let tnp = DMat4::from_translation(-DVec3::from_array(n.pivot));
            t * tp * r * s * tnp
        }
        fn resolve(
            id: &str,
            nodes: &BTreeMap<String, NodeDef>,
            cache: &mut BTreeMap<String, DMat4>,
        ) -> DMat4 {
            if let Some(&m) = cache.get(id) {
                return m;
            }
            let Some(n) = nodes.get(id) else {
                return DMat4::IDENTITY;
            };
            let lm = local_mat(n);
            let wm = match n.parent.as_deref() {
                Some(pid) => resolve(pid, nodes, cache) * lm,
                None => lm,
            };
            cache.insert(id.to_string(), wm);
            wm
        }
        for id in self.state.nodes.keys() {
            resolve(id, &self.state.nodes, &mut cache);
        }
        cache
    }
}

fn validate_clip_spec(
    state: &SceneData,
    id: &str,
    duration_s: f64,
    tracks: &mut [ClipTrack],
) -> RezeResult<()> {
    if !duration_s.is_finite() || duration_s <= 0.0 {
        return Err(RezeError::invalid(
            "clip duration_s must be positive and finite",
        ));
    }
    if state.clips.get(id).is_some_and(|old| duration_s < old.duration_s) {
        state.rig.check_duration(id, duration_s)?;
    }
    let mut seen: Vec<(String, ClipPath)> = Vec::new();
    for tr in tracks {
        if seen.iter().any(|(n, p)| *n == tr.node_id && *p == tr.path) {
            return Err(RezeError::invalid(format!(
                "clip '{id}' has two tracks for the same property of '{}'",
                tr.node_id
            )));
        }
        seen.push((tr.node_id.clone(), tr.path));
        let valid_target = state.nodes.contains_key(&tr.node_id)
            || tr
                .node_id
                .split_once("::")
                .and_then(|(sid, jname)| {
                    state
                        .skeletons
                        .get(sid)
                        .map(|sk| sk.joints.iter().any(|j| j.name == jname))
                })
                .unwrap_or(false);
        if !valid_target {
            return Err(RezeError::not_found(format!(
                "clip '{id}' track references unknown node or joint '{}'",
                tr.node_id
            )));
        }
        if tr.keyframes.is_empty() {
            return Err(RezeError::invalid(format!(
                "clip '{id}' track for '{}' has empty keyframes",
                tr.node_id
            )));
        }
        let mut prev_t = -1.0f64;
        for kf in &mut tr.keyframes {
            if !kf.time_s.is_finite() || kf.time_s < 0.0 || kf.time_s <= prev_t {
                return Err(RezeError::invalid(format!(
                    "clip '{id}' keyframe times must be strictly increasing >= 0"
                )));
            }
            if kf.time_s > duration_s + 1e-9 {
                return Err(RezeError::invalid(format!(
                    "clip '{id}' keyframe at {} s is past duration_s {duration_s}",
                    kf.time_s
                )));
            }
            prev_t = kf.time_s;
            for &v in &kf.value {
                if !v.is_finite() {
                    return Err(RezeError::invalid("non-finite keyframe value"));
                }
            }
            match tr.path {
                ClipPath::Translation | ClipPath::Scale => {
                    if kf.value.len() != 3 {
                        return Err(RezeError::invalid(
                            "translation/scale keyframe must have 3 values",
                        ));
                    }
                }
                ClipPath::Rotation => {
                    if kf.value.len() != 4 {
                        return Err(RezeError::invalid(
                            "rotation keyframe must have 4 values [x,y,z,w]",
                        ));
                    }
                    let q = normalize_quat([kf.value[0], kf.value[1], kf.value[2], kf.value[3]])?;
                    kf.value = q.to_vec();
                }
                ClipPath::AxisAngle => {
                    if kf.value.len() != 4 {
                        return Err(RezeError::invalid(
                            "axis_angle keyframe must have 4 values [ax,ay,az,angle_rad]",
                        ));
                    }
                    let _ = axis_angle_to_quat([kf.value[0], kf.value[1], kf.value[2]], kf.value[3])?;
                }
            }
        }
    }
    Ok(())
}

/// Glow below 0 is refused, except from a kept log, where it becomes 0.
fn checked_glow(id: &str, glow: [f32; 3], old_log: bool, warnings: &mut Vec<String>) -> RezeResult<[f32; 3]> {
    if glow.iter().all(|&v| v >= 0.0) {
        return Ok(glow);
    }
    if !old_log {
        return Err(RezeError::invalid(format!("material '{id}': glow (emissive) must be 0 or more, got {glow:?}")));
    }
    warnings.push(format!("material '{id}': the log holds glow below 0, read as 0"));
    Ok(glow.map(|v| v.max(0.0)))
}

fn check_unit_range<'a>(vals: impl Iterator<Item = &'a f32>) -> RezeResult<()> {
    for v in vals {
        if !(0.0..=1.0).contains(v) {
            return Err(RezeError::invalid(format!(
                "base_color, metallic and roughness must be within 0..1, got {v}"
            )));
        }
    }
    Ok(())
}

fn parse_vec3_len(v: &[ScalarInput; 3]) -> RezeResult<[f64; 3]> {
    Ok([
        v[0].as_length_m()?,
        v[1].as_length_m()?,
        v[2].as_length_m()?,
    ])
}

fn parse_rot(r: Option<&RotationInput>) -> RezeResult<[f64; 4]> {
    match r {
        None => Ok([0.0, 0.0, 0.0, 1.0]),
        Some(RotationInput::Quat(q)) => parse_rotation_quat(Some(*q), None),
        Some(RotationInput::Euler(e)) => parse_rotation_quat(None, Some(e.clone())),
        Some(RotationInput::AxisAngle { axis, angle }) => {
            axis_angle_to_quat(*axis, angle.as_angle_rad()?)
        }
    }
}

fn world_mesh_aabb(mesh: &MeshData, wm: DMat4) -> (DVec3, DVec3) {
    if mesh.positions.is_empty() {
        let p = wm.transform_point3(DVec3::ZERO);
        return (p, p);
    }
    let mut mn = DVec3::splat(f64::INFINITY);
    let mut mx = DVec3::splat(f64::NEG_INFINITY);
    for p in &mesh.positions {
        let wp = wm.transform_point3(DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64));
        mn = mn.min(wp);
        mx = mx.max(wp);
    }
    (mn, mx)
}

fn anchor_point(mn: DVec3, mx: DVec3, anchor: AnchorKind) -> DVec3 {
    let mid = (mn + mx) * 0.5;
    match anchor {
        AnchorKind::Center => mid,
        AnchorKind::MinX => DVec3::new(mn.x, mid.y, mid.z),
        AnchorKind::MaxX => DVec3::new(mx.x, mid.y, mid.z),
        AnchorKind::MinY => DVec3::new(mid.x, mn.y, mid.z),
        AnchorKind::MaxY => DVec3::new(mid.x, mx.y, mid.z),
        AnchorKind::MinZ => DVec3::new(mid.x, mid.y, mn.z),
        AnchorKind::MaxZ => DVec3::new(mid.x, mid.y, mx.z),
    }
}

fn aabb_distance(a_min: DVec3, a_max: DVec3, b_min: DVec3, b_max: DVec3) -> f64 {
    let dx = (a_min.x - b_max.x).max(b_min.x - a_max.x).max(0.0);
    let dy = (a_min.y - b_max.y).max(b_min.y - a_max.y).max(0.0);
    let dz = (a_min.z - b_max.z).max(b_min.z - a_max.z).max(0.0);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn count_welded_open_edges(mesh: &MeshData) -> usize {
    let q = |p: [f32; 3]| -> [i64; 3] {
        [
            (p[0] as f64 * 1e5).round() as i64,
            (p[1] as f64 * 1e5).round() as i64,
            (p[2] as f64 * 1e5).round() as i64,
        ]
    };
    let mut counts: std::collections::HashMap<([i64; 3], [i64; 3]), usize> =
        std::collections::HashMap::new();
    for tri in &mesh.indices {
        let pts = [
            q(mesh.positions[tri[0] as usize]),
            q(mesh.positions[tri[1] as usize]),
            q(mesh.positions[tri[2] as usize]),
        ];
        for k in 0..3 {
            let a = pts[k];
            let b = pts[(k + 1) % 3];
            let key = if a < b { (a, b) } else { (b, a) };
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    counts.values().filter(|&&c| c == 1).count()
}

fn parse_scale(s: [f64; 3]) -> RezeResult<[f64; 3]> {
    for c in s {
        if !c.is_finite() || c.abs() < 1e-9 {
            return Err(RezeError::invalid("scale must be finite and non-zero"));
        }
    }
    Ok([normalize_f64(s[0])?, normalize_f64(s[1])?, normalize_f64(s[2])?])
}

#[cfg(test)]
mod track3_tests {
    use super::*;
    use reze_protocol::{parse_wire_request, QuerySpace};

    #[test]
    fn spatial_queries_snap_contact_and_diff_scene() {
        let mut store = SceneStore::new();
        assert!(store
            .apply(Request::CreateMesh {
                id: "box_m".into(),
                closed: true,
                recipe: GeomOp::Box {
                    w: 0.2.into(),
                    h: 0.2.into(),
                    d: 0.2.into(),
                    segs: [1, 1, 1],
                },
                material_id: None,
            })
            .ok);
        assert!(store
            .apply(Request::CreateNode {
                id: "base".into(),
                parent: None,
                pivot: [0.0.into(), 0.0.into(), 0.0.into()],
                translation: [0.0.into(), 0.1.into(), 0.0.into()],
                rotation: None,
                scale: [1.0, 1.0, 1.0],
                mesh_id: Some("box_m".into()),
                material_override: None,
            })
            .ok);
        assert!(store
            .apply(Request::CreateNode {
                id: "top".into(),
                parent: None,
                pivot: [0.0.into(), 0.0.into(), 0.0.into()],
                translation: [0.0.into(), 1.0.into(), 0.0.into()],
                rotation: None,
                scale: [1.0, 1.0, 1.0],
                mesh_id: Some("box_m".into()),
                material_override: None,
            })
            .ok);

        let rev_before_snap = store.state.rev;

        // 1. Snap top MinY flush onto base MaxY (0.000 mm)
        let snap = store.apply(Request::SnapContact {
            node_id: "top".into(),
            target: "base".into(),
            my_anchor: AnchorKind::MinY,
            target_anchor: AnchorKind::MaxY,
            gap: ScalarInput::Text("0 mm".into()),
        });
        assert!(snap.ok, "snap_contact failed: {:?}", snap.message);
        let snap_data = snap.data.unwrap();
        let clr = &snap_data["clearance"];
        assert!(clr["gap_mm"].as_f64().unwrap().abs() < 1e-6);
        assert_eq!(clr["interpenetrating"], false);

        // 2. query_clearance confirms 0.000 mm and not interpenetrating
        let qc = store.apply(Request::QueryClearance {
            a: "base".into(),
            b: "top".into(),
            clip_id: None,
            time_s: None,
        });
        assert!(qc.ok);
        assert!(qc.data.as_ref().unwrap()["gap_mm"].as_f64().unwrap().abs() < 1e-6);
        assert_eq!(qc.data.as_ref().unwrap()["interpenetrating"], false);

        // 3. query_bbox
        let qb = store.apply(Request::QueryBbox {
            target: Some("top".into()),
            space: QuerySpace::World,
        });
        assert!(qb.ok);
        let qbd = qb.data.unwrap();
        assert!((qbd["min"][1].as_f64().unwrap() - 0.2).abs() < 1e-6);
        assert!((qbd["max"][1].as_f64().unwrap() - 0.4).abs() < 1e-6);

        // 4. query_raycast hit & miss
        let ray_hit = store.apply(Request::QueryRaycast {
            origin: [0.0.into(), 0.3.into(), 2.0.into()],
            dir: [0.0, 0.0, -1.0],
            max_dist: Some(10.0),
        });
        assert!(ray_hit.ok);
        let rhd = ray_hit.data.unwrap();
        assert_eq!(rhd["hit"], true);
        assert_eq!(rhd["node_id"], "top");
        assert!((rhd["distance_m"].as_f64().unwrap() - 1.9).abs() < 1e-6);

        let ray_miss = store.apply(Request::QueryRaycast {
            origin: [5.0.into(), 5.0.into(), 2.0.into()],
            dir: [0.0, 0.0, -1.0],
            max_dist: None,
        });
        assert_eq!(ray_miss.data.unwrap()["hit"], false);

        // 5. inspect_part
        let ip = store.apply(Request::InspectPart { id: "top".into() });
        assert!(ip.ok);
        let ipd = ip.data.unwrap();
        assert_eq!(ipd["triangles"], 12);
        assert_eq!(ipd["open_edges"], 0);
        assert_eq!(ipd["nearest_neighbor"]["node_id"], "base");
        assert!(ipd["nearest_neighbor"]["gap_mm"].as_f64().unwrap().abs() < 1e-6);

        // 6. diff_scene against rev
        let diff = store.apply(Request::DiffScene {
            against_path: None,
            against_rev: Some(rev_before_snap),
        });
        assert!(diff.ok, "diff_scene failed: {:?}", diff.message);
        let dd = diff.data.unwrap();
        assert_eq!(dd["modified_nodes"], json!(["top"]));
        assert_eq!(dd["delta_triangles"], 0);
    }

    #[test]
    fn reactive_param_sources_persist_across_save_load_and_macros_work() {
        let mut store = SceneStore::new();
        assert!(store
            .apply_wire(
                parse_wire_request(r#"{"op":"set_param","name":"wheelbase","value":"3.8 m"}"#)
                    .unwrap()
            )
            .ok);
        assert!(store
            .apply_wire(
                parse_wire_request(
                    r#"{"op":"pbr_preset","id":"steel_mat","preset":"steel"}"#
                )
                .unwrap()
            )
            .ok);
        assert!(store
            .apply_wire(
                parse_wire_request(
                    r#"{"op":"create_mesh","id":"chassis","recipe":{"op":"box","w":2.2,"h":0.3,"d":"$wheelbase + 1.2"},"material_id":"steel_mat"}"#
                )
                .unwrap()
            )
            .ok);
        assert!(store
            .apply_wire(
                parse_wire_request(
                    r#"{"op":"create_node","id":"chassis_n","mesh_id":"chassis","translation":[0,0.5,0]}"#
                )
                .unwrap()
            )
            .ok);
        assert!(store
            .apply_wire(
                parse_wire_request(
                    r#"{"op":"create_node","id":"rear_axle","translation":[0,0.4,"-$wheelbase * 0.5"]}"#
                )
                .unwrap()
            )
            .ok);
        assert!(store
            .apply_wire(
                parse_wire_request(
                    r#"{"op":"bolt_circle","id_prefix":"lug","parent":"rear_axle","radius_bolt":"120 mm","bolt_r":"10 mm","bolt_h":"25 mm","count":6,"axis":"z","material_id":"steel_mat"}"#
                )
                .unwrap()
            )
            .ok);
        assert_eq!(store.state.nodes.len(), 8); // chassis_n + rear_axle + 6 lug bolts
        assert_eq!(store.state.param_sources.len(), 2);

        // Save and reload in fresh store
        let tmp = std::env::temp_dir().join(format!("reze_expr_persist_{}", std::process::id()));
        fs::create_dir_all(&tmp).unwrap();
        let scene_file = tmp.join("scene.json");
        assert!(store
            .apply(Request::SaveScene {
                path: scene_file.to_str().unwrap().into()
            })
            .ok);

        let mut loaded = SceneStore::new();
        assert!(loaded
            .apply(Request::LoadScene {
                path: scene_file.to_str().unwrap().into()
            })
            .ok);
        assert_eq!(loaded.state.param_sources.len(), 2);

        // Stretch wheelbase +300 mm -> 4.1 m after reload
        let sp = loaded.apply(Request::SetParam {
            name: "wheelbase".into(),
            value: json!("4.1 m"),
        });
        assert!(sp.ok, "set_param failed: {:?}", sp.message);
        assert!(sp.changed_meshes.contains(&"chassis".to_string()));
        assert!(sp.changed_nodes.contains(&"chassis_n".to_string()));
        assert!(sp.changed_nodes.contains(&"rear_axle".to_string()));
        assert!(!sp.changed_nodes.contains(&"lug_0".to_string()));
        let (_, bmax) = loaded.state.meshes["chassis"].data.bounds();
        assert!((bmax[2] - 2.65).abs() < 1e-4, "expected d/2 = 2.65, got {}", bmax[2]);
        assert!((loaded.state.nodes["rear_axle"].translation[2] - (-2.05)).abs() < 1e-6);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn undo_redo_revisions_are_fresh_and_stamp_tombstones() {
        let mut store = SceneStore::new();
        fn wire(store: &mut SceneStore, req: serde_json::Value) -> Response {
            store.apply_wire(parse_wire_request(&req.to_string()).unwrap())
        }
        assert!(wire(&mut store, json!({"op":"create_node","id":"n"})).ok);
        assert!(wire(&mut store, json!({"op":"create_node","id":"other"})).ok);
        let disjoint_rev = store.state.part_revs["other"];
        assert!(wire(&mut store, json!({"op":"transform_node","id":"n","translation":[1,0,0]})).ok);
        let transformed = store.state.rev;
        assert!(wire(&mut store, json!({"op":"undo"})).ok);
        let undone = store.state.rev;
        assert!(undone > transformed, "undo reused historical rev {undone}");
        assert_eq!(store.state.nodes["n"].translation[0], 0.0);
        assert_eq!(store.state.part_revs["n"], undone);
        assert_eq!(store.state.part_revs["other"], disjoint_rev);
        for guard in ["expected_rev","base_rev"] {
            let mut req = json!({"op":"transform_node","id":"n","translation":[2,0,0]});
            req[guard] = json!(transformed);
            assert_eq!(wire(&mut store, req).code, Some(ErrorCode::StaleRevision));
        }
        assert!(wire(&mut store, json!({"op":"redo","expected_rev":undone})).ok);
        let redone = store.state.rev;
        assert!(redone > undone);
        assert_eq!(store.state.nodes["n"].translation[0], 1.0);
        assert_eq!(store.state.part_revs["n"], redone);
        let diff = wire(&mut store, json!({"op":"diff_scene","against_rev":undone}));
        assert!(diff.ok, "redo discarded live predecessor: {:?}", diff.message);
        assert_eq!(diff.data.unwrap()["modified_nodes"], json!(["n"]));
        assert_eq!(wire(&mut store, json!({"op":"transform_node","id":"n","translation":[3,0,0],"base_rev":undone})).code, Some(ErrorCode::StaleRevision));
        assert!(wire(&mut store, json!({"op":"delete_node","id":"n","base_rev":redone})).ok);
        let deleted = store.state.rev;
        assert!(!store.state.nodes.contains_key("n"));
        assert!(wire(&mut store, json!({"op":"undo"})).ok);
        let resurrected = store.state.rev;
        assert!(resurrected > deleted);
        assert!(store.state.nodes.contains_key("n"));
        assert_eq!(store.state.part_revs["n"], resurrected);
        assert_eq!(wire(&mut store, json!({"op":"delete_node","id":"n","base_rev":deleted})).code, Some(ErrorCode::StaleRevision));
        assert!(wire(&mut store, json!({"op":"redo"})).ok);
        let redeleted = store.state.rev;
        assert!(redeleted > resurrected);
        assert!(!store.state.nodes.contains_key("n"));
        assert_eq!(store.state.part_revs["n"], redeleted);
        assert_eq!(wire(&mut store, json!({"op":"create_node","id":"n","base_rev":resurrected})).code, Some(ErrorCode::StaleRevision));
        assert!(wire(&mut store, json!({"op":"create_node","id":"n","base_rev":redeleted})).ok);
    }

    #[test]
    fn replacement_scene_does_not_reuse_published_revisions() {
        let mut store = SceneStore::new();
        fn wire(store: &mut SceneStore, req: serde_json::Value) -> Response {
            store.apply_wire(parse_wire_request(&req.to_string()).unwrap())
        }
        let root = std::env::temp_dir().join(format!("reze_revision_replacement_{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let snap = root.join("scene.json");
        let log = root.join("replay.jsonl");
        assert!(wire(&mut store, json!({"op":"create_node","id":"n"})).ok);
        assert!(wire(&mut store, json!({"op":"save_scene","path":snap})).ok);
        assert!(wire(&mut store, json!({"op":"create_node","id":"removed_by_load"})).ok);
        let prior = store.state.rev;
        assert!(wire(&mut store, json!({"op":"load_scene","path":snap})).ok);
        let loaded = store.state.rev;
        assert!(loaded > prior);
        assert_eq!(store.state.part_revs["n"], loaded);
        assert_eq!(store.state.part_revs["removed_by_load"], loaded);
        assert_eq!(wire(&mut store, json!({"op":"create_node","id":"removed_by_load","base_rev":prior})).code, Some(ErrorCode::StaleRevision));
        fs::write(&log, "{\"op\":\"create_node\",\"id\":\"x\"}\n").unwrap();
        assert!(wire(&mut store, json!({"op":"replay_log","path":log})).ok);
        let replayed = store.state.rev;
        assert!(replayed > loaded);
        assert_eq!(store.state.part_revs["x"], replayed);
        assert_eq!(store.state.part_revs["n"], replayed);
        assert_eq!(wire(&mut store, json!({"op":"diff_scene","against_rev":loaded})).code, Some(ErrorCode::NotFound));
        assert_eq!(wire(&mut store, json!({"op":"transform_node","id":"x","translation":[1,0,0],"base_rev":loaded})).code, Some(ErrorCode::StaleRevision));
        assert!(wire(&mut store, json!({"op":"undo"})).ok);
        assert!(store.state.rev > replayed);
        assert!(!store.state.nodes.contains_key("x"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bounded_undo_ring_and_optimistic_concurrency() {
        let mut store = SceneStore::new();
        assert!(store
            .apply(Request::SetConfig {
                max_undo: Some(4),
                record_op_log: Some(false),
            })
            .ok);
        assert!(store
            .apply(Request::CreateMesh {
                id: "b".into(),
                closed: true,
                recipe: GeomOp::Box {
                    w: 0.1.into(),
                    h: 0.1.into(),
                    d: 0.1.into(),
                    segs: [1, 1, 1],
                },
                material_id: None,
            })
            .ok);
        assert!(store
            .apply(Request::CreateNode {
                id: "n1".into(),
                parent: None,
                pivot: [0.0.into(), 0.0.into(), 0.0.into()],
                translation: [0.0.into(), 0.0.into(), 0.0.into()],
                rotation: None,
                scale: [1.0, 1.0, 1.0],
                mesh_id: Some("b".into()),
                material_override: None,
            })
            .ok);
        assert!(store
            .apply(Request::CreateNode {
                id: "n2".into(),
                parent: None,
                pivot: [0.0.into(), 0.0.into(), 0.0.into()],
                translation: [1.0.into(), 0.0.into(), 0.0.into()],
                rotation: None,
                scale: [1.0, 1.0, 1.0],
                mesh_id: Some("b".into()),
                material_override: None,
            })
            .ok);

        let base_rev = store.state.rev; // rev = 3
        // Disjoint edit 1 on n1 with base_rev = 3 -> succeeds, rev becomes 4
        let p1 = parse_wire_request(&format!(
            r#"{{"op":"transform_node","id":"n1","mode":"set","translation":[0,0.5,0],"base_rev":{base_rev}}}"#
        ))
        .unwrap();
        assert!(store.apply_wire(p1).ok);

        // Disjoint edit 2 on n2 with SAME base_rev = 3 -> succeeds!
        let p2 = parse_wire_request(&format!(
            r#"{{"op":"transform_node","id":"n2","mode":"set","translation":[1,0.5,0],"base_rev":{base_rev}}}"#
        ))
        .unwrap();
        assert!(store.apply_wire(p2).ok);

        // Read-set conflict: snap_contact n2 onto n1 with stale base_rev = 3 -> n1 was modified at rev 4 -> StaleRevision!
        let p_conflict = parse_wire_request(&format!(
            r#"{{"op":"snap_contact","node_id":"n2","target":"n1","my_anchor":"min_y","target_anchor":"max_y","base_rev":{base_rev}}}"#
        ))
        .unwrap();
        let rc = store.apply_wire(p_conflict);
        assert!(!rc.ok);
        assert_eq!(rc.code, Some(ErrorCode::StaleRevision));
        assert_eq!(rc.rolled_back, Some(true));

        // expected_rev mismatch -> StaleRevision
        let p_exp = parse_wire_request(
            r#"{"op":"transform_node","id":"n1","mode":"delta","translation":[0.1,0,0],"expected_rev":1}"#,
        )
        .unwrap();
        let re = store.apply_wire(p_exp);
        assert!(!re.ok);
        assert_eq!(re.code, Some(ErrorCode::StaleRevision));
        assert_eq!(re.rolled_back, Some(true));

        // Undo ring stays capped at max_undo = 4 and op_log stays empty
        for _ in 0..10 {
            assert!(store
                .apply(Request::TransformNode {
                    id: "n1".into(),
                    mode: TransformMode::Delta,
                    translation: Some([0.01.into(), 0.0.into(), 0.0.into()]),
                    rotation: None,
                    scale: None,
                    pivot: None,
                })
                .ok);
        }
        assert_eq!(store.undo_ring.len(), 4);
        assert!(store.op_log().is_empty());
    }

    #[test]
    fn wal_crc32_recovery_truncates_torn_tail_and_ignores_uncommitted_batch() {
        let tmp = std::env::temp_dir().join(format!("reze_wal_unit_{}", std::process::id()));
        fs::create_dir_all(&tmp).unwrap();
        let wal_path = tmp.join("scene.wal");
        {
            let mut w = wal::WalWriter::open(&wal_path).unwrap();
            w.append_frame(r#"{"op":"create_material","id":"m1"}"#).unwrap();
            w.append_frame(r#"{"op":"create_mesh","id":"box1","recipe":{"op":"box","w":1,"h":1,"d":1}}"#).unwrap();
        }
        // Append corrupt torn bytes at tail
        use std::io::Write;
        {
            let mut f = fs::OpenOptions::new().append(true).open(&wal_path).unwrap();
            f.write_all(b"RZW1\x20\x00\x00\x00\xde\xad\xbe\xef{\"op\":\"corrupt").unwrap();
        }
        let (writer, frames) = wal::WalWriter::open_and_recover(&wal_path).unwrap();
        assert_eq!(frames.len(), 2);
        assert!(writer.truncated_tail_bytes > 0);
        // Re-opening after truncation sees 0 torn bytes (release exclusive writer first).
        drop(writer);
        let (writer2, frames2) = wal::WalWriter::open_and_recover(&wal_path).unwrap();
        assert_eq!(frames2.len(), 2);
        assert_eq!(writer2.truncated_tail_bytes, 0);

        let _ = fs::remove_dir_all(&tmp);
    }
}

#[cfg(test)]
mod wave4_tests {
    use super::*;
    use reze_protocol::{parse_wire_request, JointInput};
    use reze_types::{ClipInterpolation, ClipKeyframe};

    #[test]
    fn wave4_upsert_update_delete_clip_and_shutdown() {
        let mut store = SceneStore::new();
        assert!(store
            .apply_wire(parse_wire_request(r#"{"op":"set_param","name":"r","value":0.3}"#).unwrap())
            .ok);

        // create_material with $param then upsert without $param clears stale mat binding
        assert!(store
            .apply_raw_expr_json(
                serde_json::json!({
                    "op": "create_material",
                    "id": "m1",
                    "roughness": "$r",
                    "upsert": true
                }),
                None,
                None,
            )
            .ok);
        let h_mat = store.state.materials["m1"].0;
        assert!(store.state.param_sources.iter().any(|s| matches!(s, ParamBindingSource::Material { id, .. } if id == "m1")));

        assert!(store
            .apply_wire(
                parse_wire_request(
                    r#"{"op":"create_mesh","id":"box1","material_id":"m1","recipe":{"op":"box","w":0.2,"h":0.2,"d":0.2},"upsert":true}"#
                )
                .unwrap()
            )
            .ok);
        let h_mesh = store.state.meshes["box1"].handle;
        assert!(store
            .apply_wire(
                parse_wire_request(r#"{"op":"create_node","id":"n1","mesh_id":"box1"}"#).unwrap()
            )
            .ok);

        // Overwrite m1 via upsert:true without $param -> handle preserved, node dirty, param source cleared
        let r_mat_up = store.apply_wire(
            parse_wire_request(
                r#"{"op":"create_material","id":"m1","metallic":0.9,"roughness":0.2,"upsert":true}"#,
            )
            .unwrap(),
        );
        assert!(r_mat_up.ok);
        assert_eq!(store.state.materials["m1"].0, h_mat);
        assert!(r_mat_up.changed_nodes.contains(&"n1".to_string()));
        assert!(!store.state.param_sources.iter().any(|s| matches!(s, ParamBindingSource::Material { id, .. } if id == "m1")));

        // validate_only on existing mesh with upsert:true succeeds
        let r_mesh_val = store.apply_wire(
            parse_wire_request(
                r#"{"op":"create_mesh","id":"box1","recipe":{"op":"box","w":0.4,"h":0.4,"d":0.4},"validate_only":true,"upsert":true}"#,
            )
            .unwrap(),
        );
        assert!(r_mesh_val.ok);
        assert!((store.state.meshes["box1"].data.bounds().1[0] - 0.1).abs() < 1e-4);

        // Overwrite existing mesh with upsert:true -> handle preserved, dependent node dirty
        let r_mesh_up = store.apply_wire(
            parse_wire_request(
                r#"{"op":"create_mesh","id":"box1","material_id":"m1","recipe":{"op":"box","w":0.4,"h":0.4,"d":0.4},"upsert":true}"#,
            )
            .unwrap(),
        );
        assert!(r_mesh_up.ok);
        assert_eq!(store.state.meshes["box1"].handle, h_mesh);
        assert!(r_mesh_up.changed_nodes.contains(&"n1".to_string()));

        // create_clip + create_clip upsert + update_clip + delete_clip + undo/redo
        let clip_json = r#"{"op":"create_clip","id":"c1","duration_s":1.0,"tracks":[{"node_id":"n1","path":"translation","keyframes":[{"time_s":0.0,"value":[0,0,0]},{"time_s":1.0,"value":[1,0,0]}]}]}"#;
        assert!(store.apply_wire(parse_wire_request(clip_json).unwrap()).ok);
        let h_clip = store.state.clips["c1"].handle;
        // Duplicate without upsert fails
        assert_eq!(
            store.apply_wire(parse_wire_request(clip_json).unwrap()).code,
            Some(ErrorCode::DuplicateId)
        );
        // Upsert overwrites preserving ClipId
        let clip_up = r#"{"op":"create_clip","id":"c1","duration_s":2.0,"upsert":true,"tracks":[{"node_id":"n1","path":"translation","keyframes":[{"time_s":0.0,"value":[0,0,0]},{"time_s":2.0,"value":[2,0,0]}]}]}"#;
        assert!(store.apply_wire(parse_wire_request(clip_up).unwrap()).ok);
        assert_eq!(store.state.clips["c1"].handle, h_clip);
        assert!((store.state.clips["c1"].duration_s - 2.0).abs() < 1e-9);

        // update_clip partial duration_s
        let r_uc = store.apply_wire(
            parse_wire_request(r#"{"op":"update_clip","id":"c1","duration_s":3.0}"#).unwrap(),
        );
        assert!(r_uc.ok);
        assert_eq!(store.state.clips["c1"].handle, h_clip);
        assert!((store.state.clips["c1"].duration_s - 3.0).abs() < 1e-9);

        // update_clip missing without upsert -> NotFound; with upsert missing tracks -> InvalidParameter
        assert_eq!(
            store
                .apply_wire(
                    parse_wire_request(r#"{"op":"update_clip","id":"missing","duration_s":1.0}"#)
                        .unwrap()
                )
                .code,
            Some(ErrorCode::NotFound)
        );
        assert_eq!(
            store
                .apply_wire(
                    parse_wire_request(
                        r#"{"op":"update_clip","id":"missing","duration_s":1.0,"upsert":true}"#
                    )
                    .unwrap()
                )
                .code,
            Some(ErrorCode::InvalidParameter)
        );

        // delete_clip + undo restores clip_ids & clip_revs
        assert!(store
            .apply_wire(parse_wire_request(r#"{"op":"delete_clip","id":"c1"}"#).unwrap())
            .ok);
        assert!(!store.state.clips.contains_key("c1"));
        assert!(store.state.clip_ids.get_handle("c1").is_none());
        assert!(store.apply(Request::Undo).ok);
        assert!(store.state.clips.contains_key("c1"));
        assert_eq!(store.state.clip_ids.get_handle("c1"), Some(h_clip));
        assert!(store.apply(Request::Redo).ok);
        assert!(!store.state.clips.contains_key("c1"));

        // shutdown rolls back open batch
        assert!(store.apply(Request::BeginBatch).ok);
        assert!(store
            .apply_wire(parse_wire_request(r#"{"op":"create_material","id":"tmp_m"}"#).unwrap())
            .ok);
        let sd = store.apply_wire(parse_wire_request(r#"{"op":"shutdown"}"#).unwrap());
        assert!(sd.ok);
        assert_eq!(sd.data.unwrap()["shutdown"], true);
        assert!(!store.in_batch());
        assert!(!store.state.materials.contains_key("tmp_m"));
    }

    #[test]
    fn wave4_clevis_linkage_static_animated_and_fail_closed() {
        let mut store = SceneStore::new();
        assert!(store
            .apply(Request::PbrPreset {
                id: "steel".into(),
                preset: "steel".into(),
                base_color: None,
            })
            .ok);

        // Create crank arm node rotating around Z by 90 deg across [0, 1] s; anchor_b at offset [0.1, 0, 0]
        assert!(store
            .apply_wire(
                parse_wire_request(
                    r#"{"op":"create_node","id":"crank","translation":[0,0,0]}"#
                )
                .unwrap()
            )
            .ok);
        // Crosshead anchor_a moves horizontally along X to keep exact distance L = 0.12 m from crank tip!
        // At t=0: crank tip = (0.1, 0, 0); anchor_a = (-0.02, 0, 0) -> dist = 0.12 m
        // At t=1: crank rot +90 deg around Z -> tip = (0, 0.1, 0); anchor_a = (-sqrt(0.12^2 - 0.1^2), 0, 0) = (-0.0663324958, 0, 0)
        // Use 25-sample exact analytic path via node_a + node_b!
        let mut a_kfs = Vec::new();
        let mut b_kfs = Vec::new();
        let link_l = 0.12f64;
        let crank_r = 0.08f64;
        for i in 0..=16 {
            let t = i as f64 / 16.0;
            let th = t * std::f64::consts::FRAC_PI_2;
            let bx = crank_r * th.cos();
            let by = crank_r * th.sin();
            let ax = bx - (link_l * link_l - by * by).sqrt();
            let q = DQuat::from_rotation_z(th).to_array().to_vec();
            a_kfs.push(ClipKeyframe {
                time_s: t,
                value: vec![ax, 0.0, 0.0],
            });
            b_kfs.push(ClipKeyframe {
                time_s: t,
                value: q,
            });
        }
        assert!(store
            .apply_wire(
                parse_wire_request(
                    r#"{"op":"create_node","id":"slider","translation":[-0.04,0,0]}"#
                )
                .unwrap()
            )
            .ok);
        assert!(store
            .apply(Request::CreateClip {
                id: "stroke".into(),
                duration_s: 1.0,
                tracks: vec![
                    ClipTrack {
                        node_id: "slider".into(),
                        path: ClipPath::Translation,
                        interpolation: ClipInterpolation::Linear,
                        keyframes: a_kfs,
                    },
                    ClipTrack {
                        node_id: "crank".into(),
                        path: ClipPath::Rotation,
                        interpolation: ClipInterpolation::Linear,
                        keyframes: b_kfs,
                    },
                ],
            })
            .ok);

        let r = store.apply_wire(
            parse_wire_request(
                r#"{"op":"clevis_linkage","id_prefix":"drv","anchor_a":[-0.04,0,0],"anchor_b":[0.08,0,0],"node_a":"slider","node_b":"crank","offset_b":[0.08,0,0],"axis":"z","rod_radius":"4 mm","clevis_width":"16 mm","ear_radius":"9 mm","pin_radius":"4 mm","link_length":"120 mm","material_rod":"steel","material_pin":"steel","clip_id":"stroke","samples":17}"#,
            )
            .unwrap(),
        );
        assert!(r.ok, "clevis_linkage failed: {:?}", r.message);

        // Verify closed positive-volume meshes and UVs
        for mid in ["drv_rod_mesh", "drv_pin_mesh"] {
            let m = &store.state.meshes[mid];
            assert!(m.data.closed);
            assert!(m.data.signed_volume() > 0.0);
            assert!(!m.data.uvs.is_empty());
        }

        // Verify clearance across stroke >= 0.5 mm and zero interpenetration
        for t in [0.0, 0.5, 1.0] {
            for pin in ["drv_pin_a", "drv_pin_b"] {
                let qc = store.apply(Request::QueryClearance {
                    a: "drv_rod".into(),
                    b: pin.into(),
                    clip_id: Some("stroke".into()),
                    time_s: Some(t),
                });
                assert!(qc.ok, "clearance failed at t={t}: {:?}", qc.message);
                let d = qc.data.unwrap();
                assert_eq!(d["interpenetrating"], false, "clash at t={t}: {d}");
                assert!(
                    d["gap_mm"].as_f64().unwrap() >= 0.5,
                    "gap < 0.5 mm at t={t}: {d}"
                );
            }
        }

        // Verify shortest-path quaternion continuity on drv_rod rotation track
        let rod_rot_tr = store.state.clips["stroke"]
            .tracks
            .iter()
            .find(|tr| tr.node_id == "drv_rod" && tr.path == ClipPath::Rotation)
            .unwrap();
        for w in rod_rot_tr.keyframes.windows(2) {
            let dot: f64 = (0..4).map(|i| w[0].value[i] * w[1].value[i]).sum();
            assert!(dot >= 0.0, "quaternion sign jump dot={dot}");
        }

        // Fail-closed rigid-length check on bad link_length
        let rev_before = store.state.rev;
        let bad = store.apply_wire(
            parse_wire_request(
                r#"{"op":"clevis_linkage","id_prefix":"bad_cl","anchor_a":[0,0,0],"anchor_b":[0.12,0,0],"axis":"z","rod_radius":"4 mm","clevis_width":"16 mm","ear_radius":"9 mm","pin_radius":"4 mm","link_length":"200 mm"}"#,
            )
            .unwrap(),
        );
        assert!(!bad.ok);
        assert_eq!(bad.code, Some(ErrorCode::InvalidParameter));
        assert_eq!(store.state.rev, rev_before);
        assert!(!store.state.nodes.contains_key("bad_cl_rod"));
    }

    #[test]
    fn wave4_solve_2bone_ik_parented_unparented_skeleton_and_clip() {
        let mut store = SceneStore::new();
        assert!(store
            .apply_wire(
                parse_wire_request(
                    r#"{"op":"create_node","id":"thigh","translation":[0,0.9,0]}"#
                )
                .unwrap()
            )
            .ok);
        assert!(store
            .apply_wire(
                parse_wire_request(
                    r#"{"op":"create_node","id":"shin","parent":"thigh","translation":[0,-0.45,0]}"#
                )
                .unwrap()
            )
            .ok);
        assert!(store
            .apply_wire(
                parse_wire_request(
                    r#"{"op":"create_node","id":"foot","parent":"shin","translation":[0,-0.45,0]}"#
                )
                .unwrap()
            )
            .ok);

        // Parented rest solve
        let ik1 = store.apply_wire(
            parse_wire_request(
                r#"{"op":"solve_2bone_ik","root":[0,0.9,0],"target":[0,0.1,0.25],"pole":[0,0.5,1.0],"len_a":"0.45 m","len_b":"0.45 m","aim_axis":[0,-1,0],"node_a":"thigh","node_b":"shin","end_node":"foot"}"#,
            )
            .unwrap(),
        );
        assert!(ik1.ok, "solve_2bone_ik failed: {:?}", ik1.message);
        let d1 = ik1.data.unwrap();
        assert_eq!(d1["clamped"], false);
        assert!(d1["reach_err_m"].as_f64().unwrap() < 1e-5);
        // Preserves parented shin translation
        assert!((store.state.nodes["shin"].translation[1] - (-0.45)).abs() < 1e-9);
        // Verify world foot position matches end_pos!
        let wm = store.compute_world_matrices();
        let foot_w = wm["foot"].w_axis.truncate();
        let end_p = DVec3::new(
            d1["end_pos"][0].as_f64().unwrap(),
            d1["end_pos"][1].as_f64().unwrap(),
            d1["end_pos"][2].as_f64().unwrap(),
        );
        assert!((foot_w - end_p).length() < 1e-5, "foot world {foot_w} != {end_p}");

        // Unparented nodes + $param + reach clamp
        assert!(store
            .apply_wire(parse_wire_request(r#"{"op":"set_param","name":"la","value":0.5}"#).unwrap())
            .ok);
        assert!(store
            .apply_wire(
                parse_wire_request(r#"{"op":"create_node","id":"u_a","translation":[0,0,0]}"#).unwrap()
            )
            .ok);
        assert!(store
            .apply_wire(
                parse_wire_request(r#"{"op":"create_node","id":"u_b","translation":[0,0.5,0]}"#).unwrap()
            )
            .ok);
        assert!(store
            .apply_wire(
                parse_wire_request(r#"{"op":"create_node","id":"u_end","translation":[0,1.0,0]}"#).unwrap()
            )
            .ok);
        let ik2 = store
            .apply_raw_expr_json(
                serde_json::json!({
                    "op": "solve_2bone_ik",
                    "root": [0, 0, 0],
                    "target": [0, 2.0, 0],
                    "pole": [0, 0.5, 1.0],
                    "len_a": "$la",
                    "len_b": "0.5 m",
                    "node_a": "u_a",
                    "node_b": "u_b",
                    "end_node": "u_end"
                }),
                None,
                None,
            );
        assert!(ik2.ok, "unparented IK failed: {:?}", ik2.message);
        let d2 = ik2.data.unwrap();
        assert_eq!(d2["clamped"], true);
        let mid2 = DVec3::new(
            d2["mid_pos"][0].as_f64().unwrap(),
            d2["mid_pos"][1].as_f64().unwrap(),
            d2["mid_pos"][2].as_f64().unwrap(),
        );
        assert!((DVec3::from_array(store.state.nodes["u_b"].translation) - mid2).length() < 1e-6);

        // Skeleton joint rest update recomputes IBMs + clip keyframe upsert preserves rest
        assert!(store
            .apply(Request::CreateSkeleton {
                id: "sk".into(),
                joints: vec![
                    JointInput {
                        name: "hip".into(),
                        parent: None,
                        translation: [0.0.into(), 0.9.into(), 0.0.into()],
                        rotation: None,
                        scale: [1.0, 1.0, 1.0],
                    },
                    JointInput {
                        name: "knee".into(),
                        parent: Some("hip".into()),
                        translation: [0.0.into(), (-0.45).into(), 0.0.into()],
                        rotation: None,
                        scale: [1.0, 1.0, 1.0],
                    },
                    JointInput {
                        name: "ankle".into(),
                        parent: Some("knee".into()),
                        translation: [0.0.into(), (-0.45).into(), 0.0.into()],
                        rotation: None,
                        scale: [1.0, 1.0, 1.0],
                    },
                ],
            })
            .ok);
        let ibm_before = store.state.skeletons["sk"].joints[2].inverse_bind_matrix;
        let ik_sk = store.apply_wire(
            parse_wire_request(
                r#"{"op":"solve_2bone_ik","root":[0,0.9,0],"target":[0,0.1,0.3],"pole":[0,0.5,1],"len_a":"0.45 m","len_b":"0.45 m","aim_axis":[0,-1,0],"node_a":"sk::hip","node_b":"sk::knee","end_node":"sk::ankle"}"#,
            )
            .unwrap(),
        );
        assert!(ik_sk.ok);
        assert_ne!(
            store.state.skeletons["sk"].joints[2].inverse_bind_matrix,
            ibm_before
        );

        // Clip mode: apply_rest defaults false; upserts/replaces keyframes sorted & sign-continuous
        assert!(store
            .apply(Request::CreateClip {
                id: "walk".into(),
                duration_s: 1.0,
                tracks: vec![ClipTrack {
                    node_id: "sk::hip".into(),
                    path: ClipPath::Rotation,
                    interpolation: ClipInterpolation::Linear,
                    keyframes: vec![
                        ClipKeyframe {
                            time_s: 0.0,
                            value: vec![0.0, 0.0, 0.0, 1.0],
                        },
                        ClipKeyframe {
                            time_s: 1.0,
                            value: vec![0.0, 0.0, 0.0, 1.0],
                        },
                    ],
                }],
            })
            .ok);
        let ik_clip = store.apply_wire(
            parse_wire_request(
                r#"{"op":"solve_2bone_ik","root":[0,0.9,0],"target":[0,0.2,0.4],"pole":[0,0.5,1],"len_a":"0.45 m","len_b":"0.45 m","aim_axis":[0,-1,0],"node_a":"sk::hip","node_b":"sk::knee","clip_id":"walk","time_s":0.5}"#,
            )
            .unwrap(),
        );
        assert!(ik_clip.ok);
        let hip_tr = store.state.clips["walk"]
            .tracks
            .iter()
            .find(|tr| tr.node_id == "sk::hip" && tr.path == ClipPath::Rotation)
            .unwrap();
        assert_eq!(hip_tr.keyframes.len(), 3);
        assert!((hip_tr.keyframes[1].time_s - 0.5).abs() < 1e-9);
    }
}

#[cfg(test)]
mod flow_summary_tests {
    use super::*;

    #[test]
    fn flow_summary_reuses_mesh_metrics_but_keeps_instance_transforms() {
        let mut store = SceneStore::new();
        assert!(store
            .apply(Request::CreateMesh {
                id: "shared".into(),
                closed: false,
                recipe: GeomOp::Box {
                    w: 1.0.into(),
                    h: 1.0.into(),
                    d: 1.0.into(),
                    segs: [1, 1, 1],
                },
                material_id: None,
            })
            .ok);

        // A single open triangle has nonzero signed volume relative to the origin.
        store.state.meshes.get_mut("shared").unwrap().data = Arc::new(MeshData {
            positions: vec![[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            indices: vec![[0, 1, 2]],
            closed: false,
            ..MeshData::default()
        });

        let mut add_node = |id: &str, translation: [f64; 3], scale: [f64; 3]| {
            store.apply(Request::CreateNode {
                id: id.into(),
                parent: None,
                pivot: [0.0.into(), 0.0.into(), 0.0.into()],
                translation: [
                    translation[0].into(),
                    translation[1].into(),
                    translation[2].into(),
                ],
                rotation: None,
                scale,
                mesh_id: Some("shared".into()),
                material_override: None,
            })
        };
        assert!(add_node("negative", [0.0; 3], [-2.0, 3.0, 4.0]).ok);
        assert!(add_node("positive", [10.0, 0.0, 0.0], [1.0; 3]).ok);
        drop(add_node);

        let summary = store.inspect_value(None, InspectMode::Summary).unwrap();
        assert_eq!(
            summary["bounds"],
            serde_json::json!([[-2.0, 0.0, 0.0], [11.0, 3.0, 4.0]])
        );
        assert_eq!(summary["total_triangles"], 2);
        assert_eq!(summary["nodes"].as_array().unwrap().len(), 2);

        let negative = &summary["nodes"][0];
        assert_eq!(negative["id"], "negative");
        assert_eq!(
            negative["world_aabb"],
            serde_json::json!([[-2.0, 0.0, 0.0], [0.0, 3.0, 4.0]])
        );
        assert!((negative["signed_volume"].as_f64().unwrap() - 4.0).abs() < 1e-12);
        assert_eq!(negative["open_edges"], 3);

        let positive = &summary["nodes"][1];
        assert_eq!(positive["id"], "positive");
        assert_eq!(
            positive["world_aabb"],
            serde_json::json!([[10.0, 0.0, 0.0], [11.0, 1.0, 1.0]])
        );
        assert!((positive["signed_volume"].as_f64().unwrap() - (1.0 / 6.0)).abs() < 1e-12);
        assert_eq!(positive["open_edges"], 3);

        assert_eq!(summary["closest_pair"], serde_json::json!(["negative", "positive"]));
        assert_eq!(summary["pairwise_gaps"].as_array().unwrap().len(), 1);
        assert_eq!(summary["pairwise_gaps"][0]["a"], "negative");
        assert_eq!(summary["pairwise_gaps"][0]["b"], "positive");
        assert_eq!(summary["pairwise_gaps"][0]["min_gap_mm"], 10_000.0);
    }
}
