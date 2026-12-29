use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClearancePair {
    pub a: String,
    pub b: String,
    #[serde(default)]
    pub min_clearance_m: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContactPair {
    pub a: String,
    pub b: String,
    #[serde(default)]
    pub max_gap_m: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExpectedPivot {
    pub node_id: String,
    /// Legacy __pivot/__geom expectations use geometry-local extras.reze_pivot.
    /// Native exported part groups use rest-pose world anchor; translation tracks are valid.
    pub pivot: [f64; 3],
    #[serde(default = "default_pivot_tol")]
    pub tol_m: f64,
}

fn default_pivot_tol() -> f64 {
    1e-4
}

/// A deliberate exemption for one named, disconnected rigid mesh island.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloatingIslandAllowance {
    pub island: String,
    pub reason: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Explicit QA scope; this revision only implements a static pose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AxialJointScope { StaticPose }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AxialBoreSpec {
    /// Exact active GLB mesh-node name (not a logical parent group).
    pub mesh: String,
    /// Intended bore sleeve axial bounds measured on the declared axis (m).
    pub axial_interval_m: [f64; 2],
    pub end_relief_m: f64,
    pub axial_bounds_tolerance_m: f64,
    pub bore_radius_bounds_m: [f64; 2],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequiredAxialJoint {
    pub id: String,
    pub scope: AxialJointScope,
    pub axis_origin_m: [f64; 3],
    pub axis_direction: [f64; 3],
    pub pin_mesh: String,
    pub pin_shaft_radius_bounds_m: [f64; 2],
    pub radial_clearance_bounds_m: [f64; 2],
    pub bores: Vec<AxialBoreSpec>,
    pub max_axial_sample_spacing_m: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntentSpec {
    /// Opt-in named annular axial-joint sampled static geometry checks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_axial_joints: Vec<RequiredAxialJoint>,
    #[serde(default)]
    pub closed_parts: Vec<String>,
    #[serde(default)]
    pub open_parts: Vec<String>,
    #[serde(default)]
    pub clearance_pairs: Vec<ClearancePair>,
    #[serde(default)]
    pub contact_pairs: Vec<ContactPair>,
    #[serde(default)]
    pub expected_pivots: Vec<ExpectedPivot>,
    #[serde(default)]
    pub fixed_mounts: Vec<String>,
    #[serde(default)]
    pub require_textures: bool,
    #[serde(default)]
    pub require_skinning: bool,
    #[serde(default)]
    pub require_unique_uvs: bool,
    #[serde(default)]
    pub require_ktx2: bool,
    /// Opt in to bounded continuous clearance proof for supported convex rigid linear translations.
    /// Unsupported/incomplete animated pair coverage is Review, never an implicit sampled pass.
    #[serde(default, skip_serializing_if = "is_false")]
    pub require_continuous_clearance: bool,
    #[serde(default)]
    pub lod_targets: Vec<f32>,
    /// Animation clips that must exist in the GLB and actually move something.
    #[serde(default)]
    pub required_clips: Vec<String>,
    /// Maximum allowed rest-pose surface gap (in meters) from any rigid mesh part to its nearest neighbor.
    #[serde(default)]
    pub max_floating_gap_m: Option<f64>,
    /// Opt in to checking disconnected islands within rigid parts as well as the
    /// existing whole-part/skinned-island check. Requires max_floating_gap_m.
    #[serde(default, skip_serializing_if = "is_false")]
    pub check_islands_inside_parts: bool,
    /// Explicit, unique rigid island names with documented reasons. Valid only
    /// when check_islands_inside_parts is enabled; never exempts whole parts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_floating: Vec<FloatingIslandAllowance>,
}
