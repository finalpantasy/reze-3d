use reze_ops::{Axis, CollisionProxyKind, GeomOp, LodConfig};
use reze_types::{
    AlphaMode, ClearcoatDef, ClipTrack, DecalSpec, ErrorCode, MaterialDef, MaterialPatch, RezeError,
    RezeResult, ScalarInput, TextureFormat, TextureRecipe,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransformMode {
    Delta,
    Set,
}

impl Default for TransformMode {
    fn default() -> Self {
        TransformMode::Set
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InspectMode {
    #[default]
    Default,
    Summary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorKind {
    Center,
    #[serde(alias = "left")]
    MinX,
    #[serde(alias = "right")]
    MaxX,
    #[serde(alias = "bottom")]
    MinY,
    #[serde(alias = "top")]
    MaxY,
    #[serde(alias = "back")]
    MinZ,
    #[serde(alias = "front")]
    MaxZ,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttachSpec {
    pub to: String,
    pub my_anchor: AnchorKind,
    pub target_anchor: AnchorKind,
    #[serde(default)]
    pub offset: [ScalarInput; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RotationInput {
    Quat([f64; 4]),
    Euler([ScalarInput; 3]),
    AxisAngle {
        axis: [f64; 3],
        angle: ScalarInput,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SkinBindMode {
    AutoDistance {
        #[serde(default = "default_max_influences")]
        max_influences: u8,
        #[serde(default = "default_skin_falloff")]
        falloff: f32,
    },
    Explicit {
        joints: Vec<[u16; 4]>,
        weights: Vec<[f32; 4]>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JointInput {
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub translation: [ScalarInput; 3],
    #[serde(default)]
    pub rotation: Option<RotationInput>,
    #[serde(default = "default_scale")]
    pub scale: [f64; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewMode {
    #[default]
    Sheet2x2,
    Pbr,
    Normal,
    Wireframe,
    Depth,
    Clash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuerySpace {
    #[default]
    World,
    Local,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BudgetLimits {
    #[serde(default)]
    pub max_draw_calls: Option<usize>,
    #[serde(default)]
    pub max_triangles: Option<usize>,
    #[serde(default)]
    pub max_vram_bytes: Option<usize>,
    #[serde(default)]
    pub max_png_bytes: Option<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DiffReport {
    pub added_nodes: Vec<String>,
    pub removed_nodes: Vec<String>,
    pub modified_nodes: Vec<String>,
    pub modified_meshes: Vec<String>,
    pub modified_materials: Vec<String>,
    pub modified_clips: Vec<String>,
    pub delta_triangles: i64,
}

fn default_base_color() -> [f32; 4] {
    [0.8, 0.8, 0.8, 1.0]
}
fn default_roughness() -> f32 {
    0.5
}
fn default_scale() -> [f64; 3] {
    [1.0, 1.0, 1.0]
}
fn default_true() -> bool {
    true
}
fn default_tex_size() -> u32 {
    256
}
fn default_max_influences() -> u8 {
    4
}
fn default_skin_falloff() -> f32 {
    2.0
}
fn default_preview_width() -> u32 {
    1024
}
fn default_preview_height() -> u32 {
    768
}
fn default_full_circle() -> ScalarInput {
    ScalarInput::Text("360 deg".into())
}
fn default_axis_y() -> Axis {
    Axis::Y
}
fn default_axis_x() -> Axis {
    Axis::X
}
fn default_hose_radial_segs() -> u32 {
    12
}
fn default_lug_count() -> u32 {
    6
}
fn default_clevis_samples() -> u32 {
    25
}
fn default_aim_axis_y() -> Option<[f64; 3]> {
    Some([0.0, 1.0, 0.0])
}
fn default_cable_samples() -> u32 {
    32
}
fn default_edge_wear() -> f32 {
    0.35
}
fn default_cavity_ao() -> f32 {
    0.5
}
fn default_height_weathering() -> f32 {
    0.3
}
fn default_bake_seed() -> u64 {
    1
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "RequestWire")]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Ping,
    Stats,
    BeginBatch,
    Batch {
        ops: Vec<Request>,
    },
    BatchEx {
        ops: Vec<Request>,
        #[serde(default)]
        validate_only: bool,
    },
    Commit,
    Rollback,
    CreateImportedMaterial { material: MaterialDef },
    CreateMaterial {
        id: String,
        #[serde(default = "default_base_color")]
        base_color: [f32; 4],
        #[serde(default)]
        metallic: f32,
        #[serde(default = "default_roughness")]
        roughness: f32,
        #[serde(default)]
        emissive: [f32; 3],
        #[serde(default)]
        alpha_mode: AlphaMode,
        #[serde(default)]
        clearcoat: Option<ClearcoatDef>,
        #[serde(default)]
        double_sided: bool,
        #[serde(default)]
        texture_id: Option<String>,
    },
    CreateMaterialUpsert {
        id: String,
        #[serde(default = "default_base_color")]
        base_color: [f32; 4],
        #[serde(default)]
        metallic: f32,
        #[serde(default = "default_roughness")]
        roughness: f32,
        #[serde(default)]
        emissive: [f32; 3],
        #[serde(default)]
        alpha_mode: AlphaMode,
        #[serde(default)]
        clearcoat: Option<ClearcoatDef>,
        #[serde(default)]
        double_sided: bool,
        #[serde(default)]
        texture_id: Option<String>,
    },
    UpdateMaterial {
        id: String,
        patch: MaterialPatch,
    },
    CreateTexture {
        id: String,
        #[serde(default = "default_tex_size")]
        size: u32,
        recipe: TextureRecipe,
    },
    UpdateTexture {
        id: String,
        #[serde(default)]
        size: Option<u32>,
        recipe: TextureRecipe,
    },
    CreateMesh {
        id: String,
        #[serde(default = "default_true")]
        closed: bool,
        recipe: GeomOp,
        #[serde(default)]
        material_id: Option<String>,
    },
    CreateMeshEx {
        id: String,
        #[serde(default = "default_true")]
        closed: bool,
        recipe: GeomOp,
        #[serde(default)]
        material_id: Option<String>,
        #[serde(default)]
        validate_only: bool,
    },
    CreateMeshUpsert {
        id: String,
        #[serde(default = "default_true")]
        closed: bool,
        recipe: GeomOp,
        #[serde(default)]
        material_id: Option<String>,
        #[serde(default)]
        validate_only: bool,
    },
    EditMesh {
        id: String,
        #[serde(alias = "geom_op", alias = "spec")]
        recipe: GeomOp,
        #[serde(default)]
        closed: Option<bool>,
    },
    CreateNode {
        id: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        pivot: [ScalarInput; 3],
        #[serde(default)]
        translation: [ScalarInput; 3],
        #[serde(default)]
        rotation: Option<RotationInput>,
        #[serde(default = "default_scale")]
        scale: [f64; 3],
        #[serde(default)]
        mesh_id: Option<String>,
        #[serde(default)]
        material_override: Option<String>,
    },
    CreateNodeEx {
        id: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        pivot: [ScalarInput; 3],
        #[serde(default)]
        translation: [ScalarInput; 3],
        #[serde(default)]
        rotation: Option<RotationInput>,
        #[serde(default = "default_scale")]
        scale: [f64; 3],
        #[serde(default)]
        mesh_id: Option<String>,
        #[serde(default)]
        material_override: Option<String>,
        #[serde(default)]
        attach: Option<AttachSpec>,
    },
    TransformNode {
        id: String,
        #[serde(default)]
        mode: TransformMode,
        #[serde(default)]
        translation: Option<[ScalarInput; 3]>,
        #[serde(default)]
        rotation: Option<RotationInput>,
        #[serde(default)]
        scale: Option<[f64; 3]>,
        #[serde(default)]
        pivot: Option<[ScalarInput; 3]>,
    },
    DeleteNode {
        id: String,
    },
    ReparentNode {
        id: String,
        parent: Option<String>,
    },
    Rig {
        cmd: crate::rig::RigCmd,
    },
    CreateSkeleton {
        id: String,
        joints: Vec<JointInput>,
    },
    BindSkin {
        node_id: String,
        #[serde(default)]
        mesh_id: Option<String>,
        skeleton_id: String,
        mode: SkinBindMode,
    },
    CreateClip {
        id: String,
        duration_s: f64,
        tracks: Vec<ClipTrack>,
    },
    CreateClipUpsert {
        id: String,
        duration_s: f64,
        tracks: Vec<ClipTrack>,
    },
    UpdateClip {
        id: String,
        #[serde(default)]
        duration_s: Option<f64>,
        #[serde(default)]
        tracks: Option<Vec<ClipTrack>>,
        #[serde(default)]
        upsert: bool,
    },
    DeleteClip {
        id: String,
    },
    AttachLight {
        node: String,
        light: reze_types::LightDef,
    },
    AttachCamera {
        node: String,
        camera: reze_types::CameraDef,
    },
    GenerateLodChain {
        mesh_id: String,
        #[serde(default)]
        config: Option<LodConfig>,
        #[serde(default)]
        out_prefix: Option<String>,
    },
    ExportLodChain {
        out_dir: String,
        stem: String,
        #[serde(default)]
        ratios: Option<Vec<f32>>,
        #[serde(default)]
        target_error: Option<f32>,
        #[serde(default = "default_true")]
        deterministic: bool,
    },
    GenerateCollisionProxy {
        target: String,
        #[serde(default)]
        kind: CollisionProxyKind,
        #[serde(default)]
        out_mesh_id: Option<String>,
    },
    BudgetAudit {
        #[serde(default)]
        limits: Option<BudgetLimits>,
    },
    RenderPreview {
        path: String,
        #[serde(default = "default_preview_width")]
        width: u32,
        #[serde(default = "default_preview_height")]
        height: u32,
        #[serde(default)]
        clip_id: Option<String>,
        #[serde(default)]
        time_s: Option<f64>,
        #[serde(default)]
        mode: PreviewMode,
    },
    QueryBbox {
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        space: QuerySpace,
    },
    QueryClearance {
        a: String,
        b: String,
        #[serde(default)]
        clip_id: Option<String>,
        #[serde(default)]
        time_s: Option<f64>,
    },
    QueryRaycast {
        origin: [ScalarInput; 3],
        dir: [f64; 3],
        #[serde(default)]
        max_dist: Option<f64>,
    },
    SnapContact {
        node_id: String,
        target: String,
        my_anchor: AnchorKind,
        target_anchor: AnchorKind,
        #[serde(default)]
        gap: ScalarInput,
    },
    InspectPart {
        id: String,
    },
    DiffScene {
        #[serde(default)]
        against_path: Option<String>,
        #[serde(default)]
        against_rev: Option<u64>,
    },
    SetParam {
        name: String,
        value: serde_json::Value,
    },
    SetParams {
        params: BTreeMap<String, serde_json::Value>,
    },
    PolarInstancedArray {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        mesh_id: String,
        count: u32,
        axis: Axis,
        radius: ScalarInput,
        #[serde(default)]
        start_angle: ScalarInput,
        #[serde(default = "default_full_circle")]
        total_angle: ScalarInput,
        #[serde(default)]
        offset: [ScalarInput; 3],
        #[serde(default)]
        material_override: Option<String>,
    },
    BoltCircle {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        radius_bolt: ScalarInput,
        bolt_r: ScalarInput,
        bolt_h: ScalarInput,
        count: u32,
        #[serde(default = "default_axis_y")]
        axis: Axis,
        #[serde(default)]
        center_offset: [ScalarInput; 3],
        #[serde(default)]
        material_id: Option<String>,
    },
    HingeAssembly {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        pivot: [ScalarInput; 3],
        #[serde(default = "default_axis_x")]
        axis: Axis,
        width: ScalarInput,
        ear_radius: ScalarInput,
        pin_radius: ScalarInput,
        #[serde(default)]
        pin_length: Option<ScalarInput>,
        #[serde(default)]
        ear_gap: Option<ScalarInput>,
        #[serde(default)]
        plate_thickness: Option<ScalarInput>,
        #[serde(default)]
        material_ear: Option<String>,
        #[serde(default)]
        material_pin: Option<String>,
        #[serde(default)]
        create_hinge_node: bool,
    },
    TrunnionMount {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        center: [ScalarInput; 3],
        span: ScalarInput,
        #[serde(default = "default_axis_x")]
        axis: Axis,
        shaft_radius: ScalarInput,
        collar_radius: ScalarInput,
        bearing_width: ScalarInput,
        #[serde(default)]
        inner_reach: Option<ScalarInput>,
        #[serde(default)]
        pod_radius: Option<ScalarInput>,
        #[serde(default)]
        material_shaft: Option<String>,
        #[serde(default)]
        material_cap: Option<String>,
    },
    RecessedBezel {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        translation: [ScalarInput; 3],
        #[serde(default)]
        rotation: Option<RotationInput>,
        outer_radius: ScalarInput,
        inner_radius: ScalarInput,
        depth: ScalarInput,
        #[serde(default)]
        rim_bevel: Option<ScalarInput>,
        #[serde(default)]
        optic_depth: Option<ScalarInput>,
        #[serde(default)]
        material_bezel: Option<String>,
        #[serde(default)]
        material_optic: Option<String>,
    },
    BoltedFlange {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        center: [ScalarInput; 3],
        #[serde(default = "default_axis_y")]
        axis: Axis,
        outer_radius: ScalarInput,
        #[serde(default)]
        inner_radius: Option<ScalarInput>,
        thickness: ScalarInput,
        bolt_circle_radius: ScalarInput,
        bolt_radius: ScalarInput,
        bolt_height: ScalarInput,
        bolt_count: u32,
        #[serde(default)]
        material_flange: Option<String>,
        #[serde(default)]
        material_bolt: Option<String>,
    },
    CoiledHose {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        start: [ScalarInput; 3],
        end: [ScalarInput; 3],
        coil_radius: ScalarInput,
        wire_radius: ScalarInput,
        turns: u32,
        #[serde(default)]
        sag: Option<ScalarInput>,
        #[serde(default = "default_hose_radial_segs")]
        radial_segs: u32,
        #[serde(default = "default_true")]
        add_couplers: bool,
        #[serde(default)]
        material_hose: Option<String>,
        #[serde(default)]
        material_coupler: Option<String>,
    },
    RouteCable {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        path: Vec<[ScalarInput; 3]>,
        radius: ScalarInput,
        #[serde(default)]
        min_bend_radius: Option<ScalarInput>,
        #[serde(default = "default_hose_radial_segs")]
        radial_segs: u32,
        #[serde(default = "default_cable_samples")]
        curve_samples: u32,
        #[serde(default)]
        clip_positions_t: Vec<f64>,
        #[serde(default = "default_true")]
        add_fittings: bool,
        #[serde(default = "default_true")]
        add_clips: bool,
        #[serde(default)]
        material_hose: Option<String>,
        #[serde(default)]
        material_fitting: Option<String>,
        #[serde(default)]
        material_clip: Option<String>,
    },
    BakeMeshTextures {
        mesh_id: String,
        out_texture_id: String,
        #[serde(default)]
        out_material_id: Option<String>,
        #[serde(default)]
        base_texture_id: Option<String>,
        #[serde(default)]
        size: Option<u32>,
        #[serde(default = "default_edge_wear")]
        edge_wear: f32,
        #[serde(default = "default_cavity_ao")]
        cavity_ao: f32,
        #[serde(default = "default_height_weathering")]
        height_weathering: f32,
        #[serde(default)]
        ground_y: Option<f32>,
        #[serde(default)]
        decals: Vec<DecalSpec>,
        #[serde(default = "default_bake_seed")]
        seed: u64,
    },
    WheelAssembly {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        center: [ScalarInput; 3],
        #[serde(default = "default_axis_x")]
        axis: Axis,
        tire_radius: ScalarInput,
        rim_radius: ScalarInput,
        width: ScalarInput,
        #[serde(default = "default_lug_count")]
        lug_count: u32,
        #[serde(default)]
        material_tire: Option<String>,
        #[serde(default)]
        material_rim: Option<String>,
        #[serde(default)]
        material_lug: Option<String>,
    },
    ClevisLinkage {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        anchor_a: [ScalarInput; 3],
        anchor_b: [ScalarInput; 3],
        #[serde(default)]
        node_a: Option<String>,
        #[serde(default)]
        node_b: Option<String>,
        #[serde(default)]
        offset_a: Option<[ScalarInput; 3]>,
        #[serde(default)]
        offset_b: Option<[ScalarInput; 3]>,
        #[serde(default = "default_axis_x")]
        axis: Axis,
        rod_radius: ScalarInput,
        clevis_width: ScalarInput,
        ear_radius: ScalarInput,
        pin_radius: ScalarInput,
        #[serde(default)]
        link_length: Option<ScalarInput>,
        #[serde(default)]
        material_rod: Option<String>,
        #[serde(default)]
        material_pin: Option<String>,
        #[serde(default)]
        clip_id: Option<String>,
        #[serde(default = "default_clevis_samples")]
        samples: u32,
        #[serde(default)]
        rod_node_parent: Option<String>,
    },
    #[serde(rename = "solve_2bone_ik")]
    Solve2BoneIk {
        root: [ScalarInput; 3],
        target: [ScalarInput; 3],
        pole: [ScalarInput; 3],
        len_a: ScalarInput,
        len_b: ScalarInput,
        #[serde(default = "default_aim_axis_y")]
        aim_axis: Option<[f64; 3]>,
        #[serde(default)]
        node_a: Option<String>,
        #[serde(default)]
        node_b: Option<String>,
        #[serde(default)]
        end_node: Option<String>,
        #[serde(default)]
        clip_id: Option<String>,
        #[serde(default)]
        time_s: Option<f64>,
        #[serde(default)]
        apply_rest: bool,
    },
    Shutdown,
    PbrPreset {
        id: String,
        preset: String,
        #[serde(default)]
        base_color: Option<[f32; 4]>,
    },
    SetConfig {
        #[serde(default)]
        max_undo: Option<usize>,
        #[serde(default)]
        record_op_log: Option<bool>,
    },
    Undo,
    Redo,
    SaveScene {
        path: String,
    },
    LoadScene {
        path: String,
    },
    ReplayLog {
        path: String,
    },
    ExportGlb {
        path: String,
        #[serde(default = "default_true")]
        deterministic: bool,
        #[serde(default)]
        texture_format: TextureFormat,
    },
    ImportGlb {
        path: String,
        #[serde(default)]
        prefix: Option<String>,
    },
    Inspect {
        #[serde(default)]
        target: Option<String>,
    },
    InspectEx {
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        mode: InspectMode,
    },
    ReloadKernel {
        cdylib_path: String,
    },
    ApplyKernelSculpt {
        mesh_id: String,
    },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum RequestWire {
    Ping,
    Stats,
    BeginBatch,
    Batch {
        ops: Vec<Request>,
        #[serde(default)]
        validate_only: bool,
    },
    BatchEx {
        ops: Vec<Request>,
        #[serde(default)]
        validate_only: bool,
    },
    Commit,
    Rollback,
    CreateImportedMaterial { material: MaterialDef },
    CreateMaterial {
        id: String,
        #[serde(default = "default_base_color")]
        base_color: [f32; 4],
        #[serde(default)]
        metallic: f32,
        #[serde(default = "default_roughness")]
        roughness: f32,
        #[serde(default)]
        emissive: [f32; 3],
        #[serde(default)]
        alpha_mode: AlphaMode,
        #[serde(default)]
        clearcoat: Option<ClearcoatDef>,
        #[serde(default)]
        double_sided: bool,
        #[serde(default)]
        texture_id: Option<String>,
        #[serde(default)]
        upsert: bool,
    },
    CreateMaterialUpsert {
        id: String,
        #[serde(default = "default_base_color")]
        base_color: [f32; 4],
        #[serde(default)]
        metallic: f32,
        #[serde(default = "default_roughness")]
        roughness: f32,
        #[serde(default)]
        emissive: [f32; 3],
        #[serde(default)]
        alpha_mode: AlphaMode,
        #[serde(default)]
        clearcoat: Option<ClearcoatDef>,
        #[serde(default)]
        double_sided: bool,
        #[serde(default)]
        texture_id: Option<String>,
    },
    UpdateMaterial {
        id: String,
        patch: MaterialPatch,
    },
    CreateTexture {
        id: String,
        #[serde(default = "default_tex_size")]
        size: u32,
        recipe: TextureRecipe,
    },
    UpdateTexture {
        id: String,
        #[serde(default)]
        size: Option<u32>,
        recipe: TextureRecipe,
    },
    CreateMesh {
        id: String,
        #[serde(default = "default_true")]
        closed: bool,
        recipe: GeomOp,
        #[serde(default)]
        material_id: Option<String>,
        #[serde(default)]
        validate_only: bool,
        #[serde(default)]
        upsert: bool,
    },
    CreateMeshEx {
        id: String,
        #[serde(default = "default_true")]
        closed: bool,
        recipe: GeomOp,
        #[serde(default)]
        material_id: Option<String>,
        #[serde(default)]
        validate_only: bool,
        #[serde(default)]
        upsert: bool,
    },
    CreateMeshUpsert {
        id: String,
        #[serde(default = "default_true")]
        closed: bool,
        recipe: GeomOp,
        #[serde(default)]
        material_id: Option<String>,
        #[serde(default)]
        validate_only: bool,
    },
    EditMesh {
        id: String,
        #[serde(alias = "geom_op", alias = "spec")]
        recipe: GeomOp,
        #[serde(default)]
        closed: Option<bool>,
    },
    CreateNode {
        id: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        pivot: [ScalarInput; 3],
        #[serde(default)]
        translation: [ScalarInput; 3],
        #[serde(default)]
        rotation: Option<RotationInput>,
        #[serde(default = "default_scale")]
        scale: [f64; 3],
        #[serde(default)]
        mesh_id: Option<String>,
        #[serde(default)]
        material_override: Option<String>,
        #[serde(default)]
        attach: Option<AttachSpec>,
    },
    CreateNodeEx {
        id: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        pivot: [ScalarInput; 3],
        #[serde(default)]
        translation: [ScalarInput; 3],
        #[serde(default)]
        rotation: Option<RotationInput>,
        #[serde(default = "default_scale")]
        scale: [f64; 3],
        #[serde(default)]
        mesh_id: Option<String>,
        #[serde(default)]
        material_override: Option<String>,
        #[serde(default)]
        attach: Option<AttachSpec>,
    },
    TransformNode {
        id: String,
        #[serde(default)]
        mode: TransformMode,
        #[serde(default)]
        translation: Option<[ScalarInput; 3]>,
        #[serde(default)]
        rotation: Option<RotationInput>,
        #[serde(default)]
        scale: Option<[f64; 3]>,
        #[serde(default)]
        pivot: Option<[ScalarInput; 3]>,
    },
    DeleteNode {
        id: String,
    },
    ReparentNode {
        id: String,
        parent: Option<String>,
    },
    Rig {
        cmd: crate::rig::RigCmd,
    },
    CreateSkeleton {
        id: String,
        joints: Vec<JointInput>,
    },
    BindSkin {
        node_id: String,
        #[serde(default)]
        mesh_id: Option<String>,
        skeleton_id: String,
        mode: SkinBindMode,
    },
    CreateClip {
        id: String,
        duration_s: f64,
        tracks: Vec<ClipTrack>,
        #[serde(default)]
        upsert: bool,
    },
    CreateClipUpsert {
        id: String,
        duration_s: f64,
        tracks: Vec<ClipTrack>,
    },
    UpdateClip {
        id: String,
        #[serde(default)]
        duration_s: Option<f64>,
        #[serde(default)]
        tracks: Option<Vec<ClipTrack>>,
        #[serde(default)]
        upsert: bool,
    },
    DeleteClip {
        id: String,
    },
    AttachLight {
        node: String,
        light: reze_types::LightDef,
    },
    AttachCamera {
        node: String,
        camera: reze_types::CameraDef,
    },
    GenerateLodChain {
        mesh_id: String,
        #[serde(default)]
        config: Option<LodConfig>,
        #[serde(default)]
        out_prefix: Option<String>,
    },
    ExportLodChain {
        out_dir: String,
        stem: String,
        #[serde(default)]
        ratios: Option<Vec<f32>>,
        #[serde(default)]
        target_error: Option<f32>,
        #[serde(default = "default_true")]
        deterministic: bool,
    },
    GenerateCollisionProxy {
        target: String,
        #[serde(default)]
        kind: CollisionProxyKind,
        #[serde(default)]
        out_mesh_id: Option<String>,
    },
    BudgetAudit {
        #[serde(default)]
        limits: Option<BudgetLimits>,
    },
    RenderPreview {
        path: String,
        #[serde(default = "default_preview_width")]
        width: u32,
        #[serde(default = "default_preview_height")]
        height: u32,
        #[serde(default)]
        clip_id: Option<String>,
        #[serde(default)]
        time_s: Option<f64>,
        #[serde(default)]
        mode: PreviewMode,
    },
    QueryBbox {
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        space: QuerySpace,
    },
    QueryClearance {
        a: String,
        b: String,
        #[serde(default)]
        clip_id: Option<String>,
        #[serde(default)]
        time_s: Option<f64>,
    },
    QueryRaycast {
        origin: [ScalarInput; 3],
        dir: [f64; 3],
        #[serde(default)]
        max_dist: Option<f64>,
    },
    SnapContact {
        node_id: String,
        target: String,
        my_anchor: AnchorKind,
        target_anchor: AnchorKind,
        #[serde(default)]
        gap: ScalarInput,
    },
    InspectPart {
        id: String,
    },
    DiffScene {
        #[serde(default)]
        against_path: Option<String>,
        #[serde(default)]
        against_rev: Option<u64>,
    },
    SetParam {
        name: String,
        value: serde_json::Value,
    },
    SetParams {
        params: BTreeMap<String, serde_json::Value>,
    },
    PolarInstancedArray {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        mesh_id: String,
        count: u32,
        axis: Axis,
        radius: ScalarInput,
        #[serde(default)]
        start_angle: ScalarInput,
        #[serde(default = "default_full_circle")]
        total_angle: ScalarInput,
        #[serde(default)]
        offset: [ScalarInput; 3],
        #[serde(default)]
        material_override: Option<String>,
    },
    BoltCircle {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        radius_bolt: ScalarInput,
        bolt_r: ScalarInput,
        bolt_h: ScalarInput,
        count: u32,
        #[serde(default = "default_axis_y")]
        axis: Axis,
        #[serde(default)]
        center_offset: [ScalarInput; 3],
        #[serde(default)]
        material_id: Option<String>,
    },
    HingeAssembly {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        pivot: [ScalarInput; 3],
        #[serde(default = "default_axis_x")]
        axis: Axis,
        width: ScalarInput,
        ear_radius: ScalarInput,
        pin_radius: ScalarInput,
        #[serde(default)]
        pin_length: Option<ScalarInput>,
        #[serde(default)]
        ear_gap: Option<ScalarInput>,
        #[serde(default)]
        plate_thickness: Option<ScalarInput>,
        #[serde(default)]
        material_ear: Option<String>,
        #[serde(default)]
        material_pin: Option<String>,
        #[serde(default)]
        create_hinge_node: bool,
    },
    TrunnionMount {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        center: [ScalarInput; 3],
        span: ScalarInput,
        #[serde(default = "default_axis_x")]
        axis: Axis,
        shaft_radius: ScalarInput,
        collar_radius: ScalarInput,
        bearing_width: ScalarInput,
        #[serde(default)]
        inner_reach: Option<ScalarInput>,
        #[serde(default)]
        pod_radius: Option<ScalarInput>,
        #[serde(default)]
        material_shaft: Option<String>,
        #[serde(default)]
        material_cap: Option<String>,
    },
    RecessedBezel {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        translation: [ScalarInput; 3],
        #[serde(default)]
        rotation: Option<RotationInput>,
        outer_radius: ScalarInput,
        inner_radius: ScalarInput,
        depth: ScalarInput,
        #[serde(default)]
        rim_bevel: Option<ScalarInput>,
        #[serde(default)]
        optic_depth: Option<ScalarInput>,
        #[serde(default)]
        material_bezel: Option<String>,
        #[serde(default)]
        material_optic: Option<String>,
    },
    BoltedFlange {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        center: [ScalarInput; 3],
        #[serde(default = "default_axis_y")]
        axis: Axis,
        outer_radius: ScalarInput,
        #[serde(default)]
        inner_radius: Option<ScalarInput>,
        thickness: ScalarInput,
        bolt_circle_radius: ScalarInput,
        bolt_radius: ScalarInput,
        bolt_height: ScalarInput,
        bolt_count: u32,
        #[serde(default)]
        material_flange: Option<String>,
        #[serde(default)]
        material_bolt: Option<String>,
    },
    CoiledHose {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        start: [ScalarInput; 3],
        end: [ScalarInput; 3],
        coil_radius: ScalarInput,
        wire_radius: ScalarInput,
        turns: u32,
        #[serde(default)]
        sag: Option<ScalarInput>,
        #[serde(default = "default_hose_radial_segs")]
        radial_segs: u32,
        #[serde(default = "default_true")]
        add_couplers: bool,
        #[serde(default)]
        material_hose: Option<String>,
        #[serde(default)]
        material_coupler: Option<String>,
    },
    RouteCable {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        path: Vec<[ScalarInput; 3]>,
        radius: ScalarInput,
        #[serde(default)]
        min_bend_radius: Option<ScalarInput>,
        #[serde(default = "default_hose_radial_segs")]
        radial_segs: u32,
        #[serde(default = "default_cable_samples")]
        curve_samples: u32,
        #[serde(default)]
        clip_positions_t: Vec<f64>,
        #[serde(default = "default_true")]
        add_fittings: bool,
        #[serde(default = "default_true")]
        add_clips: bool,
        #[serde(default)]
        material_hose: Option<String>,
        #[serde(default)]
        material_fitting: Option<String>,
        #[serde(default)]
        material_clip: Option<String>,
    },
    BakeMeshTextures {
        mesh_id: String,
        out_texture_id: String,
        #[serde(default)]
        out_material_id: Option<String>,
        #[serde(default)]
        base_texture_id: Option<String>,
        #[serde(default)]
        size: Option<u32>,
        #[serde(default = "default_edge_wear")]
        edge_wear: f32,
        #[serde(default = "default_cavity_ao")]
        cavity_ao: f32,
        #[serde(default = "default_height_weathering")]
        height_weathering: f32,
        #[serde(default)]
        ground_y: Option<f32>,
        #[serde(default)]
        decals: Vec<DecalSpec>,
        #[serde(default = "default_bake_seed")]
        seed: u64,
    },
    WheelAssembly {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        center: [ScalarInput; 3],
        #[serde(default = "default_axis_x")]
        axis: Axis,
        tire_radius: ScalarInput,
        rim_radius: ScalarInput,
        width: ScalarInput,
        #[serde(default = "default_lug_count")]
        lug_count: u32,
        #[serde(default)]
        material_tire: Option<String>,
        #[serde(default)]
        material_rim: Option<String>,
        #[serde(default)]
        material_lug: Option<String>,
    },
    ClevisLinkage {
        id_prefix: String,
        #[serde(default)]
        parent: Option<String>,
        anchor_a: [ScalarInput; 3],
        anchor_b: [ScalarInput; 3],
        #[serde(default)]
        node_a: Option<String>,
        #[serde(default)]
        node_b: Option<String>,
        #[serde(default)]
        offset_a: Option<[ScalarInput; 3]>,
        #[serde(default)]
        offset_b: Option<[ScalarInput; 3]>,
        #[serde(default = "default_axis_x")]
        axis: Axis,
        rod_radius: ScalarInput,
        clevis_width: ScalarInput,
        ear_radius: ScalarInput,
        pin_radius: ScalarInput,
        #[serde(default)]
        link_length: Option<ScalarInput>,
        #[serde(default)]
        material_rod: Option<String>,
        #[serde(default)]
        material_pin: Option<String>,
        #[serde(default)]
        clip_id: Option<String>,
        #[serde(default = "default_clevis_samples")]
        samples: u32,
        #[serde(default)]
        rod_node_parent: Option<String>,
    },
    #[serde(rename = "solve_2bone_ik")]
    Solve2BoneIk {
        root: [ScalarInput; 3],
        target: [ScalarInput; 3],
        pole: [ScalarInput; 3],
        len_a: ScalarInput,
        len_b: ScalarInput,
        #[serde(default = "default_aim_axis_y")]
        aim_axis: Option<[f64; 3]>,
        #[serde(default)]
        node_a: Option<String>,
        #[serde(default)]
        node_b: Option<String>,
        #[serde(default)]
        end_node: Option<String>,
        #[serde(default)]
        clip_id: Option<String>,
        #[serde(default)]
        time_s: Option<f64>,
        #[serde(default)]
        apply_rest: Option<bool>,
    },
    Shutdown,
    PbrPreset {
        id: String,
        preset: String,
        #[serde(default)]
        base_color: Option<[f32; 4]>,
    },
    SetConfig {
        #[serde(default)]
        max_undo: Option<usize>,
        #[serde(default)]
        record_op_log: Option<bool>,
    },
    Undo,
    Redo,
    SaveScene {
        path: String,
    },
    LoadScene {
        path: String,
    },
    ReplayLog {
        path: String,
    },
    ExportGlb {
        path: String,
        #[serde(default = "default_true")]
        deterministic: bool,
        #[serde(default)]
        texture_format: TextureFormat,
    },
    ImportGlb {
        path: String,
        #[serde(default)]
        prefix: Option<String>,
    },
    Inspect {
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        mode: InspectMode,
    },
    InspectEx {
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        mode: InspectMode,
    },
    ReloadKernel {
        cdylib_path: String,
    },
    ApplyKernelSculpt {
        mesh_id: String,
    },
}

impl From<RequestWire> for Request {
    fn from(w: RequestWire) -> Self {
        match w {
            RequestWire::Ping => Request::Ping,
            RequestWire::Stats => Request::Stats,
            RequestWire::BeginBatch => Request::BeginBatch,
            RequestWire::Batch { ops, validate_only } => {
                if validate_only {
                    Request::BatchEx { ops, validate_only }
                } else {
                    Request::Batch { ops }
                }
            }
            RequestWire::BatchEx { ops, validate_only } => {
                Request::BatchEx { ops, validate_only }
            }
            RequestWire::Commit => Request::Commit,
            RequestWire::Rollback => Request::Rollback,
            RequestWire::CreateImportedMaterial { material } => Request::CreateImportedMaterial { material },
            RequestWire::CreateMaterial {
                id,
                base_color,
                metallic,
                roughness,
                emissive,
                alpha_mode,
                clearcoat,
                double_sided,
                texture_id,
                upsert,
            } => {
                if upsert {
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
                    }
                } else {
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
                    }
                }
            }
            RequestWire::CreateMaterialUpsert {
                id,
                base_color,
                metallic,
                roughness,
                emissive,
                alpha_mode,
                clearcoat,
                double_sided,
                texture_id,
            } => Request::CreateMaterialUpsert {
                id,
                base_color,
                metallic,
                roughness,
                emissive,
                alpha_mode,
                clearcoat,
                double_sided,
                texture_id,
            },
            RequestWire::UpdateMaterial { id, patch } => Request::UpdateMaterial { id, patch },
            RequestWire::CreateTexture { id, size, recipe } => {
                Request::CreateTexture { id, size, recipe }
            }
            RequestWire::UpdateTexture { id, size, recipe } => {
                Request::UpdateTexture { id, size, recipe }
            }
            RequestWire::CreateMesh {
                id,
                closed,
                recipe,
                material_id,
                validate_only,
                upsert,
            } => {
                if upsert {
                    Request::CreateMeshUpsert {
                        id,
                        closed,
                        recipe,
                        material_id,
                        validate_only,
                    }
                } else if validate_only {
                    Request::CreateMeshEx {
                        id,
                        closed,
                        recipe,
                        material_id,
                        validate_only,
                    }
                } else {
                    Request::CreateMesh {
                        id,
                        closed,
                        recipe,
                        material_id,
                    }
                }
            }
            RequestWire::CreateMeshEx {
                id,
                closed,
                recipe,
                material_id,
                validate_only,
                upsert,
            } => {
                if upsert {
                    Request::CreateMeshUpsert {
                        id,
                        closed,
                        recipe,
                        material_id,
                        validate_only,
                    }
                } else {
                    Request::CreateMeshEx {
                        id,
                        closed,
                        recipe,
                        material_id,
                        validate_only,
                    }
                }
            }
            RequestWire::CreateMeshUpsert {
                id,
                closed,
                recipe,
                material_id,
                validate_only,
            } => Request::CreateMeshUpsert {
                id,
                closed,
                recipe,
                material_id,
                validate_only,
            },
            RequestWire::EditMesh { id, recipe, closed } => Request::EditMesh { id, recipe, closed },
            RequestWire::CreateNode {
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
                if attach.is_some() {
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
                    }
                } else {
                    Request::CreateNode {
                        id,
                        parent,
                        pivot,
                        translation,
                        rotation,
                        scale,
                        mesh_id,
                        material_override,
                    }
                }
            }
            RequestWire::CreateNodeEx {
                id,
                parent,
                pivot,
                translation,
                rotation,
                scale,
                mesh_id,
                material_override,
                attach,
            } => Request::CreateNodeEx {
                id,
                parent,
                pivot,
                translation,
                rotation,
                scale,
                mesh_id,
                material_override,
                attach,
            },
            RequestWire::TransformNode {
                id,
                mode,
                translation,
                rotation,
                scale,
                pivot,
            } => Request::TransformNode {
                id,
                mode,
                translation,
                rotation,
                scale,
                pivot,
            },
            RequestWire::DeleteNode { id } => Request::DeleteNode { id },
            RequestWire::ReparentNode { id, parent } => Request::ReparentNode { id, parent },
            RequestWire::Rig { cmd } => Request::Rig { cmd },
            RequestWire::CreateSkeleton { id, joints } => Request::CreateSkeleton { id, joints },
            RequestWire::BindSkin {
                node_id,
                mesh_id,
                skeleton_id,
                mode,
            } => Request::BindSkin {
                node_id,
                mesh_id,
                skeleton_id,
                mode,
            },
            RequestWire::CreateClip {
                id,
                duration_s,
                tracks,
                upsert,
            } => {
                if upsert {
                    Request::CreateClipUpsert {
                        id,
                        duration_s,
                        tracks,
                    }
                } else {
                    Request::CreateClip {
                        id,
                        duration_s,
                        tracks,
                    }
                }
            }
            RequestWire::CreateClipUpsert {
                id,
                duration_s,
                tracks,
            } => Request::CreateClipUpsert {
                id,
                duration_s,
                tracks,
            },
            RequestWire::UpdateClip {
                id,
                duration_s,
                tracks,
                upsert,
            } => Request::UpdateClip {
                id,
                duration_s,
                tracks,
                upsert,
            },
            RequestWire::DeleteClip { id } => Request::DeleteClip { id },
            RequestWire::AttachLight { node, light } => Request::AttachLight { node, light },
            RequestWire::AttachCamera { node, camera } => Request::AttachCamera { node, camera },
            RequestWire::GenerateLodChain {
                mesh_id,
                config,
                out_prefix,
            } => Request::GenerateLodChain {
                mesh_id,
                config,
                out_prefix,
            },
            RequestWire::ExportLodChain {
                out_dir,
                stem,
                ratios,
                target_error,
                deterministic,
            } => Request::ExportLodChain {
                out_dir,
                stem,
                ratios,
                target_error,
                deterministic,
            },
            RequestWire::GenerateCollisionProxy {
                target,
                kind,
                out_mesh_id,
            } => Request::GenerateCollisionProxy {
                target,
                kind,
                out_mesh_id,
            },
            RequestWire::BudgetAudit { limits } => Request::BudgetAudit { limits },
            RequestWire::RenderPreview {
                path,
                width,
                height,
                clip_id,
                time_s,
                mode,
            } => Request::RenderPreview {
                path,
                width,
                height,
                clip_id,
                time_s,
                mode,
            },
            RequestWire::QueryBbox { target, space } => Request::QueryBbox { target, space },
            RequestWire::QueryClearance {
                a,
                b,
                clip_id,
                time_s,
            } => Request::QueryClearance {
                a,
                b,
                clip_id,
                time_s,
            },
            RequestWire::QueryRaycast {
                origin,
                dir,
                max_dist,
            } => Request::QueryRaycast {
                origin,
                dir,
                max_dist,
            },
            RequestWire::SnapContact {
                node_id,
                target,
                my_anchor,
                target_anchor,
                gap,
            } => Request::SnapContact {
                node_id,
                target,
                my_anchor,
                target_anchor,
                gap,
            },
            RequestWire::InspectPart { id } => Request::InspectPart { id },
            RequestWire::DiffScene {
                against_path,
                against_rev,
            } => Request::DiffScene {
                against_path,
                against_rev,
            },
            RequestWire::SetParam { name, value } => Request::SetParam { name, value },
            RequestWire::SetParams { params } => Request::SetParams { params },
            RequestWire::PolarInstancedArray {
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
            } => Request::PolarInstancedArray {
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
            },
            RequestWire::BoltCircle {
                id_prefix,
                parent,
                radius_bolt,
                bolt_r,
                bolt_h,
                count,
                axis,
                center_offset,
                material_id,
            } => Request::BoltCircle {
                id_prefix,
                parent,
                radius_bolt,
                bolt_r,
                bolt_h,
                count,
                axis,
                center_offset,
                material_id,
            },
            RequestWire::HingeAssembly {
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
            } => Request::HingeAssembly {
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
            },
            RequestWire::TrunnionMount {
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
            } => Request::TrunnionMount {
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
            },
            RequestWire::RecessedBezel {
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
            } => Request::RecessedBezel {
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
            },
            RequestWire::BoltedFlange {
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
            } => Request::BoltedFlange {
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
            },
            RequestWire::CoiledHose {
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
            } => Request::CoiledHose {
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
            },
            RequestWire::RouteCable {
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
            } => Request::RouteCable {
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
            },
            RequestWire::BakeMeshTextures {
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
            } => Request::BakeMeshTextures {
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
            },
            RequestWire::WheelAssembly {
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
            } => Request::WheelAssembly {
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
            },
            RequestWire::ClevisLinkage {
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
            } => Request::ClevisLinkage {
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
            },
            RequestWire::Solve2BoneIk {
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
                let resolved_apply_rest = apply_rest.unwrap_or_else(|| clip_id.is_none());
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
                    apply_rest: resolved_apply_rest,
                }
            }
            RequestWire::Shutdown => Request::Shutdown,
            RequestWire::PbrPreset {
                id,
                preset,
                base_color,
            } => Request::PbrPreset {
                id,
                preset,
                base_color,
            },
            RequestWire::SetConfig {
                max_undo,
                record_op_log,
            } => Request::SetConfig {
                max_undo,
                record_op_log,
            },
            RequestWire::Undo => Request::Undo,
            RequestWire::Redo => Request::Redo,
            RequestWire::SaveScene { path } => Request::SaveScene { path },
            RequestWire::LoadScene { path } => Request::LoadScene { path },
            RequestWire::ReplayLog { path } => Request::ReplayLog { path },
            RequestWire::ExportGlb {
                path,
                deterministic,
                texture_format,
            } => Request::ExportGlb {
                path,
                deterministic,
                texture_format,
            },
            RequestWire::ImportGlb { path, prefix } => Request::ImportGlb { path, prefix },
            RequestWire::Inspect { target, mode } => {
                if mode == InspectMode::Default {
                    Request::Inspect { target }
                } else {
                    Request::InspectEx { target, mode }
                }
            }
            RequestWire::InspectEx { target, mode } => Request::InspectEx { target, mode },
            RequestWire::ReloadKernel { cdylib_path } => Request::ReloadKernel { cdylib_path },
            RequestWire::ApplyKernelSculpt { mesh_id } => Request::ApplyKernelSculpt { mesh_id },
        }
    }
}

/// Top-level JSONL envelope parsed without `#[serde(flatten)]` to avoid conflicts
/// with `#[serde(from = "RequestWire")]`, `#[serde(tag = "op")]`, and untagged enums.
#[derive(Debug, Clone)]
pub struct ParsedWireRequest {
    pub request: Request,
    pub expected_rev: Option<u64>,
    pub base_rev: Option<u64>,
    pub raw_value: serde_json::Value,
}

fn extract_optional_u64(
    obj: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> RezeResult<Option<u64>> {
    match obj.remove(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| RezeError::parse(format!("'{key}' must be a non-negative integer"))),
        Some(_) => Err(RezeError::parse(format!(
            "'{key}' must be a non-negative integer"
        ))),
    }
}

/// Scan a JSON object string at brace depth 1 for a simple string field `"key": "value"`.
/// Works even when the payload exceeds `serde_json`'s recursion limit so errors still name
/// the failing `op` and shape `id`.
fn scan_top_level_str_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escape = false;
    let needle = format!("\"{key}\"");
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b'"' => {
                if depth == 1 && line[i..].starts_with(&needle) {
                    let mut j = i + needle.len();
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b':' {
                        j += 1;
                        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < bytes.len() && bytes[j] == b'"' {
                            let start = j + 1;
                            let mut k = start;
                            while k < bytes.len() && bytes[k] != b'"' && bytes[k] != b'\\' {
                                k += 1;
                            }
                            if k < bytes.len() && bytes[k] == b'"' {
                                return Some(&line[start..k]);
                            }
                        }
                    }
                }
                in_str = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// Extract a human-readable `"op 'id'"` label from a wire JSON line without recursing.
pub fn extract_wire_context(line: &str) -> Option<String> {
    let op = scan_top_level_str_field(line, "op");
    let id = scan_top_level_str_field(line, "id");
    match (op, id) {
        (Some(o), Some(i)) if !i.is_empty() => Some(format!("{o} '{i}'")),
        (Some(o), _) => Some(o.to_string()),
        (None, Some(i)) if !i.is_empty() => Some(format!("'{i}'")),
        _ => None,
    }
}

/// Format a `serde_json` parse/deserialization error with shape/op context and an actionable hint
/// when deeply nested boolean/modifier trees hit the JSON recursion limit.
pub fn format_wire_parse_error(line: &str, kind: &str, err: &serde_json::Error) -> String {
    let msg = err.to_string();
    let hint = if msg.contains("recursion limit exceeded") {
        " (too many nested operations such as chained cuts; group cutters with merge(...) first)"
    } else {
        ""
    };
    match extract_wire_context(line) {
        Some(ctx) => format!("{kind} for {ctx}: {msg}{hint}"),
        None => format!("{kind}: {msg}{hint}"),
    }
}

pub fn parse_wire_request(line: &str) -> RezeResult<ParsedWireRequest> {
    let mut val: serde_json::Value = serde_json::from_str(line)
        .map_err(|e| RezeError::parse(format_wire_parse_error(line, "malformed JSON", &e)))?;
    let obj = val
        .as_object_mut()
        .ok_or_else(|| RezeError::parse("JSONL request must be a JSON object"))?;
    let expected_rev = extract_optional_u64(obj, "expected_rev")?;
    let base_rev = extract_optional_u64(obj, "base_rev")?;
    let raw_value = val.clone();
    let request: Request = serde_json::from_value(val)
        .map_err(|e| RezeError::parse(format_wire_parse_error(line, "invalid request", &e)))?;
    Ok(ParsedWireRequest {
        request,
        expected_rev,
        base_rev,
        raw_value,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneStats {
    pub rev: u64,
    pub materials: usize,
    pub meshes: usize,
    pub nodes: usize,
    pub clips: usize,
    pub total_triangles: usize,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub dirty_meshes: usize,
    pub dirty_nodes: usize,
    pub kernel_abi_version: u32,
    pub build_tool_invocations: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    pub rev: u64,
    #[serde(default)]
    pub changed_meshes: Vec<String>,
    #[serde(default)]
    pub changed_nodes: Vec<String>,
    #[serde(default)]
    pub dirty_eval_ms: f64,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<ErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rolled_back: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl Response {
    pub fn ok(rev: u64) -> Self {
        Self {
            ok: true,
            rev,
            changed_meshes: Vec::new(),
            changed_nodes: Vec::new(),
            dirty_eval_ms: 0.0,
            warnings: Vec::new(),
            op_index: None,
            code: None,
            message: None,
            rolled_back: None,
            data: None,
        }
    }

    pub fn err(
        rev: u64,
        op_index: Option<usize>,
        code: ErrorCode,
        message: impl Into<String>,
        rolled_back: bool,
    ) -> Self {
        Self {
            ok: false,
            rev,
            changed_meshes: Vec::new(),
            changed_nodes: Vec::new(),
            dirty_eval_ms: 0.0,
            warnings: Vec::new(),
            op_index,
            code: Some(code),
            message: Some(message.into()),
            rolled_back: Some(rolled_back),
            data: None,
        }
    }
}
