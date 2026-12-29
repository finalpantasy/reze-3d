//! Motion-capture loading, skeleton retargeting, foot-contact locking, and 2-bone analytic IK.
//!
//! Reuses clip, track, hemisphere-safe SLERP, Y-swing-twist root-motion extraction, and C2 loop
//! closure primitives from `reze-nla` (NLA clip blending/stacking stays intentionally parked).

pub mod bvh;
pub mod clip;
pub mod glb_preview;
pub mod gltf_clip;
pub mod ik;
pub mod retarget;

pub use bvh::{parse_bvh, parse_bvh_file, BvhClip, BvhJoint, BvhMotion, ChannelKind};
pub use clip::{
    compress_track, extract_root_motion, make_seamless_loop, AnimClip, Interpolation, LockAxes,
    RootMotionResult, SourceBone, SourceRig, SrtKey, SrtPose, SrtTrack,
};
pub use glb_preview::{write_comparison_glb, write_pose_strip_glb, PreviewRig, PreviewStyle};
pub use gltf_clip::{
    clip_from_reze_def, clip_to_reze_def, parse_gltf_bytes, parse_gltf_file,
    skeleton_def_from_source_rig, source_rig_from_skeleton_def, GltfAsset,
};
pub use ik::{
    detect_foot_contacts, solve_two_bone_ik, ContactConfig, ContactSegment, FootLockConfig,
    TwoBoneIkResult,
};
pub use retarget::{
    auto_map_bones, canonicalize_bone_name, compute_fk, evaluate_against_contacts, retarget_clip,
    retarget_clip_naive, BoneMapping, CanonicalBone, FkPose, RetargetConfig, RetargetDiagnostics,
    RetargetResult, Side,
};

use glam::{DQuat, DVec3};
use serde::{Deserialize, Serialize};
use std::error::Error;
use std::fmt;

pub(crate) const EPS_NORM: f64 = 1e-12;
pub(crate) const EPS_TIME: f64 = 1e-9;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MocapError {
    InvalidInput(String),
    Io(String),
}

impl fmt::Display for MocapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MocapError::InvalidInput(msg) => write!(f, "invalid mocap input: {msg}"),
            MocapError::Io(msg) => write!(f, "mocap I/O error: {msg}"),
        }
    }
}

impl Error for MocapError {}

pub(crate) fn invalid(msg: impl Into<String>) -> MocapError {
    MocapError::InvalidInput(msg.into())
}

/// Source up-axis convention. Reze canonical space is right-handed, Y-up, +Z forward, meters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpAxis {
    #[default]
    Y,
    Z,
}

/// Scale factor converting source linear units into meters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct UnitScale {
    /// Meters per source unit (e.g., `1.0` for m, `0.01` for cm, `0.0254` for inch).
    pub meters_per_unit: f64,
}

impl Default for UnitScale {
    fn default() -> Self {
        Self::METERS
    }
}

impl UnitScale {
    pub const METERS: Self = Self { meters_per_unit: 1.0 };
    pub const CENTIMETERS: Self = Self { meters_per_unit: 0.01 };
    pub const MILLIMETERS: Self = Self { meters_per_unit: 0.001 };
    pub const INCHES: Self = Self { meters_per_unit: 0.0254 };

    pub fn validate(self) -> Result<f64, MocapError> {
        if !self.meters_per_unit.is_finite() || self.meters_per_unit <= 0.0 {
            return Err(invalid(format!(
                "unit scale must be finite and > 0, got {}",
                self.meters_per_unit
            )));
        }
        Ok(self.meters_per_unit)
    }
}

/// Unit and axis conversion applied during BVH / glTF import.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct CoordinateConfig {
    pub unit_scale: UnitScale,
    pub up_axis: UpAxis,
}

impl CoordinateConfig {
    pub const METERS_Y_UP: Self = Self {
        unit_scale: UnitScale::METERS,
        up_axis: UpAxis::Y,
    };

    pub const CENTIMETERS_Y_UP: Self = Self {
        unit_scale: UnitScale::CENTIMETERS,
        up_axis: UpAxis::Y,
    };

    pub const METERS_Z_UP: Self = Self {
        unit_scale: UnitScale::METERS,
        up_axis: UpAxis::Z,
    };

    pub fn validate(self) -> Result<f64, MocapError> {
        self.unit_scale.validate()
    }

    /// Basis-change rotation taking source Z-up `(x, y, z)` to Y-up `(x, z, -y)` (Rx(-90 deg)).
    pub fn basis_rotation(self) -> DQuat {
        match self.up_axis {
            UpAxis::Y => DQuat::IDENTITY,
            UpAxis::Z => DQuat::from_rotation_x(-std::f64::consts::FRAC_PI_2),
        }
    }

    /// Converts a position vector from source units/up-axis into canonical meters, Y-up.
    pub fn convert_position(self, p: DVec3) -> DVec3 {
        let s = self.unit_scale.meters_per_unit;
        let q = self.basis_rotation();
        (q * p) * s
    }

    /// Converts a local rotation quaternion from source frame into canonical Y-up frame.
    pub fn convert_rotation(self, r: DQuat) -> DQuat {
        let q = self.basis_rotation();
        match self.up_axis {
            UpAxis::Y => r.normalize(),
            UpAxis::Z => (q * r * q.inverse()).normalize(),
        }
    }
}

pub(crate) fn check_finite(v: f64, ctx: &str) -> Result<f64, MocapError> {
    if !v.is_finite() {
        return Err(invalid(format!("{ctx} must be finite, got {v}")));
    }
    Ok(v)
}

pub(crate) fn check_non_empty(s: &str, ctx: &str) -> Result<(), MocapError> {
    if s.trim().is_empty() {
        return Err(invalid(format!("{ctx} must not be empty")));
    }
    Ok(())
}

pub(crate) fn check_finite3(v: [f64; 3], ctx: &str) -> Result<DVec3, MocapError> {
    let out = DVec3::from_array(v);
    if !out.is_finite() {
        return Err(invalid(format!("{ctx} must be finite")));
    }
    Ok(out)
}

pub(crate) fn check_finite4(v: [f64; 4], ctx: &str) -> Result<[f64; 4], MocapError> {
    if !v.iter().all(|c| c.is_finite()) {
        return Err(invalid(format!("{ctx} must be finite")));
    }
    Ok(v)
}

pub(crate) fn check_quat(v: [f64; 4], ctx: &str) -> Result<DQuat, MocapError> {
    check_finite4(v, ctx)?;
    let q = DQuat::from_xyzw(v[0], v[1], v[2], v[3]);
    let n2 = q.length_squared();
    if n2 < EPS_NORM * EPS_NORM {
        return Err(invalid(format!("{ctx} quaternion norm is near zero")));
    }
    Ok(q / n2.sqrt())
}

/// Aligns `q` into the same double-cover hemisphere as `reference`.
pub(crate) fn align_hemisphere(q: DQuat, reference: DQuat) -> DQuat {
    if q.dot(reference) < 0.0 {
        -q
    } else {
        q
    }
}

/// Double-cover-safe unsigned geodesic angle in `[0, PI]` radians.
pub fn quat_angle_rad(a: DQuat, b: DQuat) -> f64 {
    let qa = a.normalize();
    let qb = align_hemisphere(b.normalize(), qa);
    let diff = qa.inverse() * qb;
    let v_len = DVec3::new(diff.x, diff.y, diff.z).length();
    2.0 * v_len.atan2(diff.w.abs())
}

/// Hemisphere-shortest-path SLERP; safe against antipodal `q` vs `-q`.
pub fn quat_slerp_shortest(a: DQuat, b: DQuat, t: f64) -> DQuat {
    let qa = a.normalize();
    let qb = align_hemisphere(b.normalize(), qa);
    let dot = qa.dot(qb).clamp(0.0, 1.0);
    if dot > 1.0 - 1e-10 {
        return quat_nlerp_shortest(qa, qb, t);
    }
    qa.slerp(qb, t).normalize()
}

/// Hemisphere-shortest-path normalized lerp (NLERP).
pub fn quat_nlerp_shortest(a: DQuat, b: DQuat, t: f64) -> DQuat {
    let qa = a.normalize();
    let qb = align_hemisphere(b.normalize(), qa);
    let sum = DQuat::from_xyzw(
        qa.x + (qb.x - qa.x) * t,
        qa.y + (qb.y - qa.y) * t,
        qa.z + (qb.z - qa.z) * t,
        qa.w + (qb.w - qa.w) * t,
    );
    let n = sum.length();
    if n < EPS_NORM {
        qa
    } else {
        sum / n
    }
}

/// Geodesic power `q^w` on the shortest arc (positive-w sheet).
pub fn quat_pow(q: DQuat, w: f64) -> DQuat {
    let mut u = q.normalize();
    if u.w < 0.0 {
        u = -u;
    }
    if w == 0.0 {
        return DQuat::IDENTITY;
    }
    let v = DVec3::new(u.x, u.y, u.z);
    let v_len = v.length();
    if v_len < EPS_NORM {
        return DQuat::IDENTITY;
    }
    let half_angle = v_len.atan2(u.w);
    DQuat::from_axis_angle(v / v_len, 2.0 * half_angle * w).normalize()
}

/// Shortest-arc rotation taking unit direction `a` to unit direction `b`, with stable opposite axis.
pub fn quat_arc(a: DVec3, b: DVec3, spare_axis: DVec3) -> DQuat {
    let na = a.normalize_or_zero();
    let nb = b.normalize_or_zero();
    if na == DVec3::ZERO || nb == DVec3::ZERO {
        return DQuat::IDENTITY;
    }
    if na.dot(nb) < -0.999_999_99 {
        let axis = (spare_axis - na * na.dot(spare_axis))
            .try_normalize()
            .unwrap_or_else(|| na.any_orthonormal_vector());
        return DQuat::from_axis_angle(axis, std::f64::consts::PI);
    }
    DQuat::from_rotation_arc(na, nb)
}
