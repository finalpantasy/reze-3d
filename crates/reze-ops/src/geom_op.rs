use reze_types::mesh::MeshData;
use reze_types::units::ScalarInput;
use serde::{Deserialize, Serialize};

fn default_formula_crease() -> f64 {
    38.0
}

/// Optional directional grooming for surface_cards. Omission preserves the
/// exact legacy recipe encoding and mesh generation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceGroom {
    /// Direction in source recipe coordinates, projected to each root tangent.
    pub flow: [f64; 3],
    /// Tangent fraction of physical guide length; 0 upright, 0.98 shallow.
    pub lay: f64,
    #[serde(default)]
    pub topology: GroomTopology,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroomTopology {
    #[default]
    Quad,
    Ribbon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    X,
    Y,
    Z,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OriginMode {
    #[default]
    Center,
    Base,
    Top,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextFont {
    #[default]
    IbmPlexSansBold,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CornerRadiiInput {
    Uniform(ScalarInput),
    PerCorner([ScalarInput; 4]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UvMode {
    Box,
    Planar,
    Cylindrical,
    Spherical,
    /// Flat projection along the named axis, centred on the part: UV (0.5, 0.5) lies on the
    /// axis and, at scale 1, the widest radius reaches the sheet edge. For round parts that
    /// use radial texture recipes.
    RadialX,
    RadialY,
    RadialZ,
    /// Box projection with pictures upright and unmirrored on every side.
    BoxUpright,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarpMode {
    Wave,
    Bulge,
    TwistWave,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BooleanOp {
    Union,
    Difference,
    Intersection,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubdivCrease {
    pub edge: [u32; 2],
    #[serde(default = "default_crease_weight")]
    pub weight: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LodConfig {
    #[serde(default = "default_lod_ratios")]
    pub ratios: Vec<f32>,
    #[serde(default = "default_lod_error")]
    pub target_error: f32,
    #[serde(default = "default_true")]
    pub lock_borders: bool,
}

impl Default for LodConfig {
    fn default() -> Self {
        Self {
            ratios: default_lod_ratios(),
            target_error: default_lod_error(),
            lock_borders: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollisionProxyKind {
    #[default]
    Auto,
    ConvexHull,
    Capsule,
    Obb,
}

fn default_segs_box() -> [u32; 3] {
    [1, 1, 1]
}
fn default_segs_radial() -> u32 {
    24
}
fn default_bevel_segs() -> u32 {
    1
}
fn default_true() -> bool {
    true
}
fn default_scale_one() -> [f64; 3] {
    [1.0, 1.0, 1.0]
}
fn default_uv_scale() -> f64 {
    1.0
}
fn default_crease_weight() -> f32 {
    1.0
}
fn default_lod_ratios() -> Vec<f32> {
    vec![1.0, 0.5, 0.25]
}
fn default_lod_error() -> f32 {
    0.02
}
fn default_unwrap_angle() -> f32 {
    45.0
}
fn default_tex_size() -> u32 {
    1024
}
fn default_uv_padding() -> u32 {
    4
}
fn default_cable_samples() -> u32 {
    32
}
fn default_fillet_segs() -> u32 {
    4
}
fn default_hose_radial_segs() -> u32 {
    12
}
fn default_weighted_angle() -> f64 {
    45.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "GeomOpWire")]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GeomOp {
    Box {
        w: ScalarInput,
        h: ScalarInput,
        d: ScalarInput,
        #[serde(default = "default_segs_box")]
        segs: [u32; 3],
    },
    BoxPro {
        w: ScalarInput,
        h: ScalarInput,
        d: ScalarInput,
        #[serde(default = "default_segs_box")]
        segs: [u32; 3],
        #[serde(default)]
        corner_radii: Option<CornerRadiiInput>,
        #[serde(default)]
        rim_bevel: Option<ScalarInput>,
        #[serde(default)]
        origin: OriginMode,
    },
    Cylinder {
        r: ScalarInput,
        h: ScalarInput,
        #[serde(default = "default_segs_radial")]
        segs: u32,
    },
    CylinderPro {
        r: ScalarInput,
        h: ScalarInput,
        #[serde(default = "default_segs_radial")]
        segs: u32,
        #[serde(default)]
        origin: OriginMode,
    },
    Cone {
        r1: ScalarInput,
        r2: ScalarInput,
        h: ScalarInput,
        #[serde(default = "default_segs_radial")]
        segs: u32,
    },
    ConePro {
        r1: ScalarInput,
        r2: ScalarInput,
        h: ScalarInput,
        #[serde(default = "default_segs_radial")]
        segs: u32,
        #[serde(default)]
        origin: OriginMode,
    },
    Sphere {
        r: ScalarInput,
        #[serde(default = "default_segs_radial")]
        segs: u32,
    },
    Torus {
        major_r: ScalarInput,
        minor_r: ScalarInput,
        #[serde(default = "default_segs_radial")]
        maj_segs: u32,
        #[serde(default = "default_segs_radial")]
        min_segs: u32,
    },
    /// Single-line embedded-font, extruded XY text. Height is nominal cap height.
    Text {
        text: String,
        height: ScalarInput,
        depth: ScalarInput,
        #[serde(default)]
        spacing: Option<ScalarInput>,
        #[serde(default)]
        align: TextAlign,
        #[serde(default)]
        font: TextFont,
    },
    ExtrudeProfile {
        outer: Vec<[ScalarInput; 2]>,
        #[serde(default)]
        holes: Vec<Vec<[ScalarInput; 2]>>,
        depth: ScalarInput,
    },
    ExtrudeProfilePro {
        outer: Vec<[ScalarInput; 2]>,
        #[serde(default)]
        holes: Vec<Vec<[ScalarInput; 2]>>,
        depth: ScalarInput,
        #[serde(default)]
        rim_bevel: Option<ScalarInput>,
        #[serde(default = "default_bevel_segs")]
        bevel_segs: u32,
        #[serde(default)]
        origin: OriginMode,
    },
    Lathe {
        profile: Vec<[ScalarInput; 2]>,
        angle: ScalarInput,
        #[serde(default = "default_segs_radial")]
        segs: u32,
        #[serde(default = "default_true")]
        cap_ends: bool,
    },
    Loft {
        sections: Vec<Vec<[ScalarInput; 3]>>,
        #[serde(default)]
        closed: bool,
    },
    Tube {
        path: Vec<[ScalarInput; 3]>,
        radii: Vec<ScalarInput>,
        #[serde(default = "default_segs_radial")]
        radial_segs: u32,
        #[serde(default = "default_true")]
        cap_ends: bool,
    },
    LinearArray {
        inner: Box<GeomOp>,
        count: u32,
        step: [ScalarInput; 3],
    },
    PolarArray {
        inner: Box<GeomOp>,
        count: u32,
        axis: Axis,
        radius: ScalarInput,
        total_angle: ScalarInput,
        #[serde(default = "default_true")]
        rotate_instances: bool,
    },
    Mirror {
        inner: Box<GeomOp>,
        axis: Axis,
    },
    Transform {
        inner: Box<GeomOp>,
        #[serde(default)]
        translation: [ScalarInput; 3],
        #[serde(default)]
        rotation: [ScalarInput; 3],
        #[serde(default = "default_scale_one")]
        scale: [f64; 3],
    },
    Merge {
        ops: Vec<GeomOp>,
    },
    Twist {
        inner: Box<GeomOp>,
        axis: Axis,
        angle: ScalarInput,
        #[serde(default)]
        range: Option<[ScalarInput; 2]>,
    },
    Taper {
        inner: Box<GeomOp>,
        axis: Axis,
        factor: f64,
        #[serde(default)]
        range: Option<[ScalarInput; 2]>,
    },
    Bend {
        inner: Box<GeomOp>,
        axis: Axis,
        bend_axis: Axis,
        angle: ScalarInput,
    },
    Warp {
        inner: Box<GeomOp>,
        mode: WarpMode,
        amplitude: ScalarInput,
        frequency: f64,
    },
    FormulaWarp {
        inner: Box<GeomOp>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        z: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_edge: Option<ScalarInput>,
        /// How far a flat piece may stray from the bent shape before it is split; 0, or no
        /// `max_edge` and no `max_bend`: automatic, relative to the size of the shape.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_bend: Option<ScalarInput>,
        #[serde(default = "default_formula_crease")]
        crease_deg: f64,
    },
    CreaseNormals {
        inner: Box<GeomOp>,
        angle_deg: f64,
    },
    ProjectUv {
        inner: Box<GeomOp>,
        mode: UvMode,
        #[serde(default = "default_uv_scale")]
        scale: f64,
    },
    UnwrapUv {
        inner: Box<GeomOp>,
        #[serde(default = "default_unwrap_angle")]
        angle_threshold_deg: f32,
        #[serde(default = "default_tex_size")]
        tex_size: u32,
        #[serde(default = "default_uv_padding")]
        padding_px: u32,
        /// Islands no eye can reach get half the texels. Only for opaque, closed, unmoving surfaces.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        hidden: bool,
        /// Islands of faces marked unseen get half the texels.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        marked: bool,
    },
    Bevel {
        inner: Box<GeomOp>,
        width: ScalarInput,
        #[serde(default = "default_bevel_segs")]
        segments: u32,
        angle_threshold_deg: f64,
    },
    Boolean {
        #[serde(alias = "mode")]
        kind: BooleanOp,
        lhs: Box<GeomOp>,
        rhs: Box<GeomOp>,
    },
    SubdivCage {
        vertices: Vec<[ScalarInput; 3]>,
        faces: Vec<Vec<u32>>,
        levels: u32,
        #[serde(default)]
        creases: Vec<SubdivCrease>,
        #[serde(default = "default_true")]
        closed: bool,
    },
    Subdiv {
        inner: Box<GeomOp>,
        levels: u32,
        #[serde(default)]
        creases: Vec<SubdivCrease>,
        #[serde(default = "default_true")]
        preserve_uvs: bool,
    },
    SweepProfile {
        profile: Vec<[ScalarInput; 2]>,
        path: Vec<[ScalarInput; 3]>,
        #[serde(default)]
        scales: Vec<[f64; 2]>,
        #[serde(default)]
        twists_deg: Vec<f64>,
        #[serde(default = "default_cable_samples")]
        curve_samples: u32,
        #[serde(default = "default_true")]
        cap_ends: bool,
        #[serde(default)]
        corner_fillet: Option<ScalarInput>,
        #[serde(default = "default_fillet_segs")]
        fillet_segs: u32,
        #[serde(default)]
        closed_curve: bool,
        /// Degrees of lean at each path point; the path then is a `route`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        banks: Option<Vec<f64>>,
        /// Only this piece of a route, in meters from its start.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        span: Option<[f64; 2]>,
    },
    ProfileFillet {
        outer: Vec<[ScalarInput; 2]>,
        #[serde(default)]
        holes: Vec<Vec<[ScalarInput; 2]>>,
        radius: ScalarInput,
        #[serde(default = "default_fillet_segs")]
        fillet_segs: u32,
        depth: ScalarInput,
        #[serde(default)]
        rim_bevel: Option<ScalarInput>,
        #[serde(default = "default_bevel_segs")]
        bevel_segs: u32,
        #[serde(default)]
        origin: OriginMode,
    },
    RouteCable {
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
    },
    WeightedNormals {
        inner: Box<GeomOp>,
        #[serde(default = "default_weighted_angle")]
        angle_deg: f64,
        #[serde(default = "default_true")]
        area_weighted: bool,
    },
    OutlineSolid {
        corners: Vec<[ScalarInput; 3]>,
        depth: ScalarInput,
        #[serde(default)]
        edge: Option<ScalarInput>,
        #[serde(default)]
        max_slice: Option<ScalarInput>,
        /// How far the rounding may stray from a true arc; left out: fixed steps.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<ScalarInput>,
    },
    Skin(crate::surface::SkinOp),
    Panel(crate::surface::PanelOp),
    Shell(crate::surface::ShellOp),
    Edit {
        of: Vec<crate::edit::EditSource>,
        #[serde(default)]
        steps: Vec<crate::edit::EditStep>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        only: Option<crate::edit::OnlyLook>,
    },
    /// Copies of one shape joined into one mesh. A place is move x y z (m), turn x y z (degrees),
    /// scale x y z; a negative scale mirrors.
    Placed {
        inner: Box<GeomOp>,
        places: Vec<[f64; 9]>,
    },
    /// Blended bodies, rocks and plants; reze-organic reads the recipe.
    Organic {
        recipe: serde_json::Value,
    },
    Modify {
        inner: Box<GeomOp>,
        #[serde(flatten)]
        with: crate::modifier::Modifier,
    },
    SurfaceCards {
        inner: Box<GeomOp>,
        density: f64,
        length: ScalarInput,
        width: ScalarInput,
        spread: f64,
        seed: u64,
        tiles: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        groom: Option<SurfaceGroom>,
    },
    RawMesh {
        mesh: MeshData,
    },
    /// The triangles of one material of a model file (see reze-io).
    File {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        material: Option<usize>,
        /// Meters in one file unit, for files that do not say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<f64>,
        /// "y" or "z"
        #[serde(default, skip_serializing_if = "Option::is_none")]
        up: Option<String>,
        /// Size and time of the file, so a changed file is read again.
        #[serde(default)]
        stamp: String,
    },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum GeomOpWire {
    Box {
        w: ScalarInput,
        h: ScalarInput,
        d: ScalarInput,
        #[serde(default = "default_segs_box")]
        segs: [u32; 3],
        #[serde(default)]
        corner_radii: Option<CornerRadiiInput>,
        #[serde(default)]
        rim_bevel: Option<ScalarInput>,
        #[serde(default)]
        origin: OriginMode,
    },
    BoxPro {
        w: ScalarInput,
        h: ScalarInput,
        d: ScalarInput,
        #[serde(default = "default_segs_box")]
        segs: [u32; 3],
        #[serde(default)]
        corner_radii: Option<CornerRadiiInput>,
        #[serde(default)]
        rim_bevel: Option<ScalarInput>,
        #[serde(default)]
        origin: OriginMode,
    },
    Cylinder {
        r: ScalarInput,
        h: ScalarInput,
        #[serde(default = "default_segs_radial")]
        segs: u32,
        #[serde(default)]
        origin: OriginMode,
    },
    CylinderPro {
        r: ScalarInput,
        h: ScalarInput,
        #[serde(default = "default_segs_radial")]
        segs: u32,
        #[serde(default)]
        origin: OriginMode,
    },
    Cone {
        r1: ScalarInput,
        r2: ScalarInput,
        h: ScalarInput,
        #[serde(default = "default_segs_radial")]
        segs: u32,
        #[serde(default)]
        origin: OriginMode,
    },
    ConePro {
        r1: ScalarInput,
        r2: ScalarInput,
        h: ScalarInput,
        #[serde(default = "default_segs_radial")]
        segs: u32,
        #[serde(default)]
        origin: OriginMode,
    },
    Sphere {
        r: ScalarInput,
        #[serde(default = "default_segs_radial")]
        segs: u32,
    },
    Torus {
        major_r: ScalarInput,
        minor_r: ScalarInput,
        #[serde(default = "default_segs_radial")]
        maj_segs: u32,
        #[serde(default = "default_segs_radial")]
        min_segs: u32,
    },
    /// Single-line embedded-font, extruded XY text. Height is nominal cap height.
    Text {
        text: String,
        height: ScalarInput,
        depth: ScalarInput,
        #[serde(default)]
        spacing: Option<ScalarInput>,
        #[serde(default)]
        align: TextAlign,
        #[serde(default)]
        font: TextFont,
    },
    ExtrudeProfile {
        outer: Vec<[ScalarInput; 2]>,
        #[serde(default)]
        holes: Vec<Vec<[ScalarInput; 2]>>,
        depth: ScalarInput,
        #[serde(default)]
        rim_bevel: Option<ScalarInput>,
        #[serde(default = "default_bevel_segs")]
        bevel_segs: u32,
        #[serde(default)]
        origin: OriginMode,
    },
    ExtrudeProfilePro {
        outer: Vec<[ScalarInput; 2]>,
        #[serde(default)]
        holes: Vec<Vec<[ScalarInput; 2]>>,
        depth: ScalarInput,
        #[serde(default)]
        rim_bevel: Option<ScalarInput>,
        #[serde(default = "default_bevel_segs")]
        bevel_segs: u32,
        #[serde(default)]
        origin: OriginMode,
    },
    Lathe {
        profile: Vec<[ScalarInput; 2]>,
        angle: ScalarInput,
        #[serde(default = "default_segs_radial")]
        segs: u32,
        #[serde(default = "default_true")]
        cap_ends: bool,
    },
    Loft {
        sections: Vec<Vec<[ScalarInput; 3]>>,
        #[serde(default)]
        closed: bool,
    },
    Tube {
        path: Vec<[ScalarInput; 3]>,
        radii: Vec<ScalarInput>,
        #[serde(default = "default_segs_radial")]
        radial_segs: u32,
        #[serde(default = "default_true")]
        cap_ends: bool,
    },
    LinearArray {
        inner: Box<GeomOp>,
        count: u32,
        step: [ScalarInput; 3],
    },
    PolarArray {
        inner: Box<GeomOp>,
        count: u32,
        axis: Axis,
        radius: ScalarInput,
        total_angle: ScalarInput,
        #[serde(default = "default_true")]
        rotate_instances: bool,
    },
    Mirror {
        inner: Box<GeomOp>,
        axis: Axis,
    },
    Transform {
        inner: Box<GeomOp>,
        #[serde(default)]
        translation: [ScalarInput; 3],
        #[serde(default)]
        rotation: [ScalarInput; 3],
        #[serde(default = "default_scale_one")]
        scale: [f64; 3],
    },
    Merge {
        ops: Vec<GeomOp>,
    },
    Twist {
        inner: Box<GeomOp>,
        axis: Axis,
        angle: ScalarInput,
        #[serde(default)]
        range: Option<[ScalarInput; 2]>,
    },
    Taper {
        inner: Box<GeomOp>,
        axis: Axis,
        factor: f64,
        #[serde(default)]
        range: Option<[ScalarInput; 2]>,
    },
    Bend {
        inner: Box<GeomOp>,
        axis: Axis,
        bend_axis: Axis,
        angle: ScalarInput,
    },
    Warp {
        inner: Box<GeomOp>,
        mode: WarpMode,
        amplitude: ScalarInput,
        frequency: f64,
    },
    FormulaWarp {
        inner: Box<GeomOp>,
        #[serde(default)]
        x: Option<String>,
        #[serde(default)]
        y: Option<String>,
        #[serde(default)]
        z: Option<String>,
        #[serde(default)]
        max_edge: Option<ScalarInput>,
        #[serde(default)]
        max_bend: Option<ScalarInput>,
        #[serde(default = "default_formula_crease")]
        crease_deg: f64,
    },
    CreaseNormals {
        inner: Box<GeomOp>,
        angle_deg: f64,
    },
    ProjectUv {
        inner: Box<GeomOp>,
        mode: UvMode,
        #[serde(default = "default_uv_scale")]
        scale: f64,
    },
    UnwrapUv {
        inner: Box<GeomOp>,
        #[serde(default = "default_unwrap_angle")]
        angle_threshold_deg: f32,
        #[serde(default = "default_tex_size")]
        tex_size: u32,
        #[serde(default = "default_uv_padding")]
        padding_px: u32,
        /// Islands no eye can reach get half the texels. Only for opaque, closed, unmoving surfaces.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        hidden: bool,
        /// Islands of faces marked unseen get half the texels.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        marked: bool,
    },
    Bevel {
        inner: Box<GeomOp>,
        width: ScalarInput,
        #[serde(default = "default_bevel_segs")]
        segments: u32,
        angle_threshold_deg: f64,
    },
    Boolean {
        #[serde(alias = "mode")]
        kind: BooleanOp,
        lhs: Box<GeomOp>,
        rhs: Box<GeomOp>,
    },
    SubdivCage {
        vertices: Vec<[ScalarInput; 3]>,
        faces: Vec<Vec<u32>>,
        levels: u32,
        #[serde(default)]
        creases: Vec<SubdivCrease>,
        #[serde(default = "default_true")]
        closed: bool,
    },
    Subdiv {
        inner: Box<GeomOp>,
        levels: u32,
        #[serde(default)]
        creases: Vec<SubdivCrease>,
        #[serde(default = "default_true")]
        preserve_uvs: bool,
    },
    SweepProfile {
        profile: Vec<[ScalarInput; 2]>,
        path: Vec<[ScalarInput; 3]>,
        #[serde(default)]
        scales: Vec<[f64; 2]>,
        #[serde(default)]
        twists_deg: Vec<f64>,
        #[serde(default = "default_cable_samples")]
        curve_samples: u32,
        #[serde(default = "default_true")]
        cap_ends: bool,
        #[serde(default)]
        corner_fillet: Option<ScalarInput>,
        #[serde(default = "default_fillet_segs")]
        fillet_segs: u32,
        #[serde(default)]
        closed_curve: bool,
        /// Degrees of lean at each path point; the path then is a `route`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        banks: Option<Vec<f64>>,
        /// Only this piece of a route, in meters from its start.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        span: Option<[f64; 2]>,
    },
    ProfileFillet {
        outer: Vec<[ScalarInput; 2]>,
        #[serde(default)]
        holes: Vec<Vec<[ScalarInput; 2]>>,
        radius: ScalarInput,
        #[serde(default = "default_fillet_segs")]
        fillet_segs: u32,
        depth: ScalarInput,
        #[serde(default)]
        rim_bevel: Option<ScalarInput>,
        #[serde(default = "default_bevel_segs")]
        bevel_segs: u32,
        #[serde(default)]
        origin: OriginMode,
    },
    RouteCable {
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
    },
    WeightedNormals {
        inner: Box<GeomOp>,
        #[serde(default = "default_weighted_angle")]
        angle_deg: f64,
        #[serde(default = "default_true")]
        area_weighted: bool,
    },
    OutlineSolid {
        corners: Vec<[ScalarInput; 3]>,
        depth: ScalarInput,
        #[serde(default)]
        edge: Option<ScalarInput>,
        #[serde(default)]
        max_slice: Option<ScalarInput>,
        #[serde(default)]
        detail: Option<ScalarInput>,
    },
    Skin(crate::surface::SkinOp),
    Panel(crate::surface::PanelOp),
    Shell(crate::surface::ShellOp),
    Edit {
        of: Vec<crate::edit::EditSource>,
        #[serde(default)]
        steps: Vec<crate::edit::EditStep>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        only: Option<crate::edit::OnlyLook>,
    },
    /// Copies of one shape joined into one mesh. A place is move x y z (m), turn x y z (degrees),
    /// scale x y z; a negative scale mirrors.
    Placed {
        inner: Box<GeomOp>,
        places: Vec<[f64; 9]>,
    },
    /// Blended bodies, rocks and plants; reze-organic reads the recipe.
    Organic {
        recipe: serde_json::Value,
    },
    Modify {
        inner: Box<GeomOp>,
        #[serde(flatten)]
        with: crate::modifier::Modifier,
    },
    SurfaceCards {
        inner: Box<GeomOp>,
        density: f64,
        length: ScalarInput,
        width: ScalarInput,
        spread: f64,
        seed: u64,
        tiles: u32,
        #[serde(default)]
        groom: Option<SurfaceGroom>,
    },
    RawMesh {
        mesh: MeshData,
    },
    File {
        path: String,
        #[serde(default)]
        material: Option<usize>,
        #[serde(default)]
        unit: Option<f64>,
        #[serde(default)]
        up: Option<String>,
        #[serde(default)]
        stamp: String,
    },
}

impl From<GeomOpWire> for GeomOp {
    fn from(w: GeomOpWire) -> Self {
        match w {
            GeomOpWire::Box {
                w,
                h,
                d,
                segs,
                corner_radii,
                rim_bevel,
                origin,
            } => {
                if corner_radii.is_none() && rim_bevel.is_none() && origin == OriginMode::Center {
                    GeomOp::Box { w, h, d, segs }
                } else {
                    GeomOp::BoxPro {
                        w,
                        h,
                        d,
                        segs,
                        corner_radii,
                        rim_bevel,
                        origin,
                    }
                }
            }
            GeomOpWire::BoxPro {
                w,
                h,
                d,
                segs,
                corner_radii,
                rim_bevel,
                origin,
            } => GeomOp::BoxPro {
                w,
                h,
                d,
                segs,
                corner_radii,
                rim_bevel,
                origin,
            },
            GeomOpWire::Cylinder { r, h, segs, origin } => {
                if origin == OriginMode::Center {
                    GeomOp::Cylinder { r, h, segs }
                } else {
                    GeomOp::CylinderPro { r, h, segs, origin }
                }
            }
            GeomOpWire::CylinderPro { r, h, segs, origin } => {
                GeomOp::CylinderPro { r, h, segs, origin }
            }
            GeomOpWire::Cone {
                r1,
                r2,
                h,
                segs,
                origin,
            } => {
                if origin == OriginMode::Center {
                    GeomOp::Cone { r1, r2, h, segs }
                } else {
                    GeomOp::ConePro {
                        r1,
                        r2,
                        h,
                        segs,
                        origin,
                    }
                }
            }
            GeomOpWire::ConePro {
                r1,
                r2,
                h,
                segs,
                origin,
            } => GeomOp::ConePro {
                r1,
                r2,
                h,
                segs,
                origin,
            },
            GeomOpWire::Sphere { r, segs } => GeomOp::Sphere { r, segs },
            GeomOpWire::Torus {
                major_r,
                minor_r,
                maj_segs,
                min_segs,
            } => GeomOp::Torus {
                major_r,
                minor_r,
                maj_segs,
                min_segs,
            },
            GeomOpWire::Text { text, height, depth, spacing, align, font } =>
                GeomOp::Text { text, height, depth, spacing, align, font },
            GeomOpWire::ExtrudeProfile {
                outer,
                holes,
                depth,
                rim_bevel,
                bevel_segs,
                origin,
            } => {
                if rim_bevel.is_none() && origin == OriginMode::Center {
                    GeomOp::ExtrudeProfile {
                        outer,
                        holes,
                        depth,
                    }
                } else {
                    GeomOp::ExtrudeProfilePro {
                        outer,
                        holes,
                        depth,
                        rim_bevel,
                        bevel_segs,
                        origin,
                    }
                }
            }
            GeomOpWire::ExtrudeProfilePro {
                outer,
                holes,
                depth,
                rim_bevel,
                bevel_segs,
                origin,
            } => GeomOp::ExtrudeProfilePro {
                outer,
                holes,
                depth,
                rim_bevel,
                bevel_segs,
                origin,
            },
            GeomOpWire::Lathe {
                profile,
                angle,
                segs,
                cap_ends,
            } => GeomOp::Lathe {
                profile,
                angle,
                segs,
                cap_ends,
            },
            GeomOpWire::Loft { sections, closed } => GeomOp::Loft { sections, closed },
            GeomOpWire::Tube {
                path,
                radii,
                radial_segs,
                cap_ends,
            } => GeomOp::Tube {
                path,
                radii,
                radial_segs,
                cap_ends,
            },
            GeomOpWire::LinearArray { inner, count, step } => {
                GeomOp::LinearArray { inner, count, step }
            }
            GeomOpWire::PolarArray {
                inner,
                count,
                axis,
                radius,
                total_angle,
                rotate_instances,
            } => GeomOp::PolarArray {
                inner,
                count,
                axis,
                radius,
                total_angle,
                rotate_instances,
            },
            GeomOpWire::Mirror { inner, axis } => GeomOp::Mirror { inner, axis },
            GeomOpWire::Transform {
                inner,
                translation,
                rotation,
                scale,
            } => GeomOp::Transform {
                inner,
                translation,
                rotation,
                scale,
            },
            GeomOpWire::Merge { ops } => GeomOp::Merge { ops },
            GeomOpWire::Twist {
                inner,
                axis,
                angle,
                range,
            } => GeomOp::Twist {
                inner,
                axis,
                angle,
                range,
            },
            GeomOpWire::Taper {
                inner,
                axis,
                factor,
                range,
            } => GeomOp::Taper {
                inner,
                axis,
                factor,
                range,
            },
            GeomOpWire::Bend {
                inner,
                axis,
                bend_axis,
                angle,
            } => GeomOp::Bend {
                inner,
                axis,
                bend_axis,
                angle,
            },
            GeomOpWire::Warp {
                inner,
                mode,
                amplitude,
                frequency,
            } => GeomOp::Warp {
                inner,
                mode,
                amplitude,
                frequency,
            },
            GeomOpWire::FormulaWarp {
                inner,
                x,
                y,
                z,
                max_edge,
                max_bend,
                crease_deg,
            } => GeomOp::FormulaWarp {
                inner,
                x,
                y,
                z,
                max_edge,
                max_bend,
                crease_deg,
            },
            GeomOpWire::CreaseNormals { inner, angle_deg } => {
                GeomOp::CreaseNormals { inner, angle_deg }
            }
            GeomOpWire::ProjectUv { inner, mode, scale } => {
                GeomOp::ProjectUv { inner, mode, scale }
            }
            GeomOpWire::UnwrapUv {
                inner,
                angle_threshold_deg,
                tex_size,
                padding_px,
                hidden,
                marked,
            } => GeomOp::UnwrapUv {
                inner,
                angle_threshold_deg,
                tex_size,
                padding_px,
                hidden,
                marked,
            },
            GeomOpWire::Bevel {
                inner,
                width,
                segments,
                angle_threshold_deg,
            } => GeomOp::Bevel {
                inner,
                width,
                segments,
                angle_threshold_deg,
            },
            GeomOpWire::Boolean { kind, lhs, rhs } => GeomOp::Boolean { kind, lhs, rhs },
            GeomOpWire::SubdivCage {
                vertices,
                faces,
                levels,
                creases,
                closed,
            } => GeomOp::SubdivCage {
                vertices,
                faces,
                levels,
                creases,
                closed,
            },
            GeomOpWire::Subdiv {
                inner,
                levels,
                creases,
                preserve_uvs,
            } => GeomOp::Subdiv {
                inner,
                levels,
                creases,
                preserve_uvs,
            },
            GeomOpWire::SweepProfile {
                profile,
                path,
                scales,
                twists_deg,
                curve_samples,
                cap_ends,
                corner_fillet,
                fillet_segs,
                closed_curve,
                banks,
                span,
            } => GeomOp::SweepProfile {
                profile,
                path,
                scales,
                twists_deg,
                curve_samples,
                cap_ends,
                corner_fillet,
                fillet_segs,
                closed_curve,
                banks,
                span,
            },
            GeomOpWire::ProfileFillet {
                outer,
                holes,
                radius,
                fillet_segs,
                depth,
                rim_bevel,
                bevel_segs,
                origin,
            } => GeomOp::ProfileFillet {
                outer,
                holes,
                radius,
                fillet_segs,
                depth,
                rim_bevel,
                bevel_segs,
                origin,
            },
            GeomOpWire::RouteCable {
                path,
                radius,
                min_bend_radius,
                radial_segs,
                curve_samples,
                clip_positions_t,
                add_fittings,
                add_clips,
            } => GeomOp::RouteCable {
                path,
                radius,
                min_bend_radius,
                radial_segs,
                curve_samples,
                clip_positions_t,
                add_fittings,
                add_clips,
            },
            GeomOpWire::WeightedNormals {
                inner,
                angle_deg,
                area_weighted,
            } => GeomOp::WeightedNormals {
                inner,
                angle_deg,
                area_weighted,
            },
            GeomOpWire::OutlineSolid {
                corners,
                depth,
                edge,
                max_slice,
                detail,
            } => GeomOp::OutlineSolid {
                corners,
                depth,
                edge,
                max_slice,
                detail,
            },
            GeomOpWire::Skin(s) => GeomOp::Skin(s),
            GeomOpWire::Panel(p) => GeomOp::Panel(p),
            GeomOpWire::Shell(s) => GeomOp::Shell(s),
            GeomOpWire::Edit { of, steps, only } => GeomOp::Edit { of, steps, only },
            GeomOpWire::Placed { inner, places } => GeomOp::Placed { inner, places },
            GeomOpWire::Organic { recipe } => GeomOp::Organic { recipe },
            GeomOpWire::Modify { inner, with } => GeomOp::Modify { inner, with },
            GeomOpWire::SurfaceCards { inner, density, length, width, spread, seed, tiles, groom } =>
                GeomOp::SurfaceCards { inner, density, length, width, spread, seed, tiles, groom },
            GeomOpWire::RawMesh { mesh } => GeomOp::RawMesh { mesh },
            GeomOpWire::File { path, material, unit, up, stamp } => GeomOp::File { path, material, unit, up, stamp },
        }
    }
}
