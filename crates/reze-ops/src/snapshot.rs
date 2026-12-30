use crate::geom_op::GeomOp;
use reze_types::{
    ClipDef, ExportMeshEntry, ExportSceneView, GeneratedTextureMaps, MatId, MaterialDef, MeshData, MeshId, NodeDef,
    SkelId, SkeletonDef, TexId, TextureDef,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshDefSnapshot {
    pub id: String,
    pub handle: MeshId,
    pub closed: bool,
    pub material_id: Option<String>,
    pub recipe: GeomOp,
    pub data: MeshData,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "target_kind", rename_all = "snake_case")]
pub enum ParamBindingSource {
    Mesh {
        id: String,
        closed: bool,
        material_id: Option<String>,
        recipe_json: serde_json::Value,
    },
    Node {
        id: String,
        raw_request_json: serde_json::Value,
    },
    Material {
        id: String,
        raw_request_json: serde_json::Value,
    },
}

pub use reze_types::morph::Delta as ShapeKey;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShapeTrack {
    pub times: Vec<f64>,
    pub values: Vec<(String, Vec<f64>)>,
    pub speed: Option<f64>,
    /// Move and turn at the end of a clip that plays once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<[f64; 4]>,
    /// Hands and feet that hold on to something.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneSnapshot {
    pub schema: String,
    pub rev: u64,
    pub next_part_id: u64,
    pub next_mesh_id: u64,
    pub next_mat_id: u64,
    pub next_clip_id: u64,
    #[serde(default)]
    pub next_tex_id: u64,
    #[serde(default)]
    pub next_skel_id: u64,
    pub materials: Vec<(MatId, MaterialDef)>,
    #[serde(default)]
    pub textures: Vec<(TexId, TextureDef)>,
    /// Exact mesh-baked maps; recipes alone cannot regenerate them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub baked_texture_maps: BTreeMap<String, GeneratedTextureMaps>,
    pub meshes: Vec<(MeshId, MeshDefSnapshot)>,
    pub nodes: Vec<NodeDef>,
    #[serde(default)]
    pub skeletons: Vec<(SkelId, SkeletonDef)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attached: BTreeMap<String, reze_types::Attachment>,
    pub clips: Vec<ClipDef>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shape_keys: BTreeMap<String, Vec<ShapeKey>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub imported_weights: BTreeMap<String, reze_types::morph::Binding>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shape_tracks: BTreeMap<String, ShapeTrack>,
    #[serde(default)]
    pub params: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub param_sources: Vec<ParamBindingSource>,
}

impl SceneSnapshot {
    pub fn as_export_view(&self) -> ExportSceneView<'_> {
        ExportSceneView {
            materials: self.materials.iter().map(|(id, m)| (*id, m)).collect(),
            textures: Vec::new(),
            meshes: self
                .meshes
                .iter()
                .map(|(_, m)| ExportMeshEntry {
                    id: &m.id,
                    handle: m.handle,
                    material_id: m.material_id.as_deref(),
                    data: &m.data,
                })
                .collect(),
            nodes: self.nodes.iter().collect(),
            skeletons: self.skeletons.iter().map(|(id, s)| (*id, s)).collect(),
            clips: self.clips.iter().collect(),
            attached: Some(&self.attached),
        }
    }
}

impl<'a> From<&'a SceneSnapshot> for ExportSceneView<'a> {
    fn from(snap: &'a SceneSnapshot) -> Self {
        snap.as_export_view()
    }
}
