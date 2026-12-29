//! Clip, SRT track, source-rig, root-motion extraction, loop closure, and key compression.
//!
//! Adapted from `reze-nla` clip/loop_rm primitives; no NLA blending or stacking is included.

use crate::{
    align_hemisphere, check_finite, check_finite3, check_finite4, check_non_empty, check_quat,
    invalid, quat_angle_rad, quat_pow, quat_slerp_shortest, MocapError, EPS_NORM, EPS_TIME,
};
use glam::{DQuat, DVec3};
use reze_types::{ClipDef, ClipId, ClipInterpolation, ClipKeyframe, ClipPath, ClipTrack};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// One joint in a source or target rig hierarchy with constant rest local transform.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceBone {
    pub name: String,
    pub parent_index: Option<usize>,
    /// Rest local offset from parent joint in meters.
    pub rest_translation: [f64; 3],
    /// Rest local orientation `[x, y, z, w]` (unit quaternion).
    pub rest_rotation: [f64; 4],
    /// Optional local rest scale (defaults to `[1, 1, 1]`).
    #[serde(default = "default_scale")]
    pub rest_scale: [f64; 3],
    /// Optional tip offset for leaf/end-site bones (e.g., BVH End Site, toe tip, head top).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_offset: Option<[f64; 3]>,
}

fn default_scale() -> [f64; 3] {
    [1.0, 1.0, 1.0]
}

impl SourceBone {
    pub fn new(
        name: impl Into<String>,
        parent_index: Option<usize>,
        rest_translation: [f64; 3],
        rest_rotation: [f64; 4],
    ) -> Self {
        Self {
            name: name.into(),
            parent_index,
            rest_translation,
            rest_rotation,
            rest_scale: [1.0, 1.0, 1.0],
            end_offset: None,
        }
    }

    pub fn rest_quat(&self) -> DQuat {
        DQuat::from_xyzw(
            self.rest_rotation[0],
            self.rest_rotation[1],
            self.rest_rotation[2],
            self.rest_rotation[3],
        )
        .normalize()
    }

    pub fn rest_pos(&self) -> DVec3 {
        DVec3::from_array(self.rest_translation)
    }

    pub fn rest_scl(&self) -> DVec3 {
        DVec3::from_array(self.rest_scale)
    }
}

/// Unified skeleton hierarchy used for BVH, glTF, and Reze `SkeletonDef` rigs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceRig {
    pub name: String,
    pub bones: Vec<SourceBone>,
}

impl SourceRig {
    pub fn new(name: impl Into<String>, bones: Vec<SourceBone>) -> Result<Self, MocapError> {
        let rig = Self {
            name: name.into(),
            bones,
        };
        rig.validate()?;
        Ok(rig)
    }

    pub fn validate(&self) -> Result<(), MocapError> {
        if self.bones.is_empty() {
            return Err(invalid(format!("rig '{}' has no bones", self.name)));
        }
        let mut names = BTreeSet::new();
        for (i, b) in self.bones.iter().enumerate() {
            check_non_empty(&b.name, "bone.name")?;
            if !names.insert(&b.name) {
                return Err(invalid(format!(
                    "rig '{}' has duplicate bone '{}'",
                    self.name, b.name
                )));
            }
            if let Some(p) = b.parent_index {
                if p >= self.bones.len() || p == i {
                    return Err(invalid(format!(
                        "bone '{}' has invalid parent_index {p}",
                        b.name
                    )));
                }
            }
            check_finite3(b.rest_translation, &format!("bone '{}'.rest_translation", b.name))?;
            check_quat(b.rest_rotation, &format!("bone '{}'.rest_rotation", b.name))?;
            check_finite3(b.rest_scale, &format!("bone '{}'.rest_scale", b.name))?;
            if let Some(end) = b.end_offset {
                check_finite3(end, &format!("bone '{}'.end_offset", b.name))?;
            }
        }
        // Check for hierarchy cycles.
        let n = self.bones.len();
        for start in 0..n {
            let mut cur = self.bones[start].parent_index;
            let mut steps = 0usize;
            while let Some(p) = cur {
                steps += 1;
                if steps > n {
                    return Err(invalid(format!(
                        "rig '{}' contains a cycle involving bone '{}'",
                        self.name, self.bones[start].name
                    )));
                }
                cur = self.bones[p].parent_index;
            }
        }
        Ok(())
    }

    /// Returns a topological traversal order where every parent appears before its children.
    pub fn topo_order(&self) -> Vec<usize> {
        let n = self.bones.len();
        let mut visited = vec![0u8; n];
        let mut order = Vec::with_capacity(n);
        fn visit(i: usize, bones: &[SourceBone], visited: &mut [u8], order: &mut Vec<usize>) {
            if visited[i] != 0 {
                return;
            }
            visited[i] = 1;
            if let Some(p) = bones[i].parent_index {
                visit(p, bones, visited, order);
            }
            visited[i] = 2;
            order.push(i);
        }
        for i in 0..n {
            visit(i, &self.bones, &mut visited, &mut order);
        }
        order
    }

    pub fn bone_index(&self, name: &str) -> Option<usize> {
        self.bones.iter().position(|b| b.name == name)
    }

    /// World-space rest positions and orientations for every bone.
    pub fn rest_world_transforms(&self) -> (Vec<DVec3>, Vec<DQuat>) {
        let n = self.bones.len();
        let mut pos = vec![DVec3::ZERO; n];
        let mut rot = vec![DQuat::IDENTITY; n];
        for i in self.topo_order() {
            let b = &self.bones[i];
            let local_t = b.rest_pos();
            let local_q = b.rest_quat();
            if let Some(p) = b.parent_index {
                pos[i] = pos[p] + rot[p] * local_t;
                rot[i] = (rot[p] * local_q).normalize();
            } else {
                pos[i] = local_t;
                rot[i] = local_q;
            }
        }
        (pos, rot)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Interpolation {
    Step,
    #[default]
    Linear,
    CubicSpline,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SrtPose {
    pub translation: [f64; 3],
    /// Unit quaternion `[x, y, z, w]`.
    pub rotation: [f64; 4],
    pub scale: [f64; 3],
}

impl Default for SrtPose {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl SrtPose {
    pub const IDENTITY: Self = Self {
        translation: [0.0, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
    };

    pub fn validate(&self, ctx: &str) -> Result<(), MocapError> {
        check_finite3(self.translation, &format!("{ctx}.translation"))?;
        check_quat(self.rotation, &format!("{ctx}.rotation"))?;
        check_finite3(self.scale, &format!("{ctx}.scale"))?;
        Ok(())
    }

    pub fn t_vec(&self) -> DVec3 {
        DVec3::from_array(self.translation)
    }

    pub fn q_quat(&self) -> DQuat {
        DQuat::from_xyzw(
            self.rotation[0],
            self.rotation[1],
            self.rotation[2],
            self.rotation[3],
        )
        .normalize()
    }

    pub fn s_vec(&self) -> DVec3 {
        DVec3::from_array(self.scale)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SrtKey<T> {
    pub time_s: f64,
    pub value: T,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_tangent: Option<T>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_tangent: Option<T>,
}

impl<T> SrtKey<T> {
    pub fn new(time_s: f64, value: T) -> Self {
        Self {
            time_s,
            value,
            in_tangent: None,
            out_tangent: None,
        }
    }

    pub fn cubic(time_s: f64, value: T, in_tangent: T, out_tangent: T) -> Self {
        Self {
            time_s,
            value,
            in_tangent: Some(in_tangent),
            out_tangent: Some(out_tangent),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SrtTrack {
    pub bone: String,
    #[serde(default)]
    pub interpolation: Interpolation,
    #[serde(default)]
    pub translations: Vec<SrtKey<[f64; 3]>>,
    #[serde(default)]
    pub rotations: Vec<SrtKey<[f64; 4]>>,
    #[serde(default)]
    pub scales: Vec<SrtKey<[f64; 3]>>,
}

impl SrtTrack {
    pub fn new(bone: impl Into<String>, interpolation: Interpolation) -> Self {
        Self {
            bone: bone.into(),
            interpolation,
            translations: Vec::new(),
            rotations: Vec::new(),
            scales: Vec::new(),
        }
    }

    pub fn validate(&self, duration_s: f64) -> Result<(), MocapError> {
        check_non_empty(&self.bone, "track.bone")?;
        validate_vec3_keys(&self.translations, self.interpolation, duration_s, &self.bone, "translation")?;
        validate_quat_keys(&self.rotations, self.interpolation, duration_s, &self.bone)?;
        validate_vec3_keys(&self.scales, self.interpolation, duration_s, &self.bone, "scale")?;
        Ok(())
    }

    /// Ensures consecutive rotation keys stay on the same quaternion hemisphere.
    pub fn canonicalize_hemispheres(&mut self) {
        let mut prev: Option<DQuat> = None;
        for k in &mut self.rotations {
            let mut q = DQuat::from_xyzw(k.value[0], k.value[1], k.value[2], k.value[3]);
            let n = q.length();
            if n > EPS_NORM {
                q /= n;
            }
            let flip = prev.is_some_and(|p| p.dot(q) < 0.0);
            if flip {
                q = -q;
                k.in_tangent = k.in_tangent.map(|t| [-t[0], -t[1], -t[2], -t[3]]);
                k.out_tangent = k.out_tangent.map(|t| [-t[0], -t[1], -t[2], -t[3]]);
            }
            k.value = q.to_array();
            prev = Some(q);
        }
    }

    pub fn sample_unchecked(&self, t: f64) -> SrtPose {
        SrtPose {
            translation: sample_vec3(&self.translations, self.interpolation, t, [0.0; 3]),
            rotation: sample_quat(&self.rotations, self.interpolation, t),
            scale: sample_vec3(&self.scales, self.interpolation, t, [1.0; 3]),
        }
    }

    pub fn sample(&self, t: f64) -> Result<SrtPose, MocapError> {
        check_finite(t, "sample time")?;
        Ok(self.sample_unchecked(t))
    }

    pub fn sample_with_default(&self, t: f64, default_t: [f64; 3], default_q: [f64; 4]) -> SrtPose {
        SrtPose {
            translation: sample_vec3(&self.translations, self.interpolation, t, default_t),
            rotation: if self.rotations.is_empty() {
                default_q
            } else {
                sample_quat(&self.rotations, self.interpolation, t)
            },
            scale: sample_vec3(&self.scales, self.interpolation, t, [1.0; 3]),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimClip {
    pub name: String,
    pub duration_s: f64,
    pub tracks: Vec<SrtTrack>,
}

impl AnimClip {
    pub fn new(
        name: impl Into<String>,
        duration_s: f64,
        tracks: Vec<SrtTrack>,
    ) -> Result<Self, MocapError> {
        let clip = Self {
            name: name.into(),
            duration_s,
            tracks,
        };
        clip.validate()?;
        Ok(clip)
    }

    pub fn validate(&self) -> Result<(), MocapError> {
        check_non_empty(&self.name, "clip.name")?;
        check_finite(self.duration_s, "clip.duration_s")?;
        if self.duration_s < 0.0 {
            return Err(invalid(format!(
                "clip.duration_s must be >= 0, got {}",
                self.duration_s
            )));
        }
        let mut seen = BTreeSet::new();
        for tr in &self.tracks {
            tr.validate(self.duration_s)?;
            if !seen.insert(&tr.bone) {
                return Err(invalid(format!("duplicate bone track '{}'", tr.bone)));
            }
        }
        Ok(())
    }

    pub fn track(&self, bone: &str) -> Option<&SrtTrack> {
        self.tracks.iter().find(|t| t.bone == bone)
    }

    pub fn canonicalize_hemispheres(&mut self) {
        for tr in &mut self.tracks {
            tr.canonicalize_hemispheres();
        }
    }

    pub fn sample_bone(&self, bone: &str, t: f64) -> Result<Option<SrtPose>, MocapError> {
        check_finite(t, "sample time")?;
        let tc = t.clamp(0.0, self.duration_s);
        Ok(self.track(bone).map(|tr| tr.sample_unchecked(tc)))
    }

    /// Converts to `reze_types::ClipDef` (`Linear` or `Step`; bake `CubicSpline` first).
    pub fn to_reze_clip_def(&self, handle: ClipId) -> Result<ClipDef, MocapError> {
        self.validate()?;
        let mut tracks = Vec::new();
        for tr in &self.tracks {
            let interp = match tr.interpolation {
                Interpolation::Linear => ClipInterpolation::Linear,
                Interpolation::Step => ClipInterpolation::Step,
                Interpolation::CubicSpline => {
                    return Err(invalid(format!(
                        "track '{}' uses CUBICSPLINE; bake to LINEAR before converting to ClipDef",
                        tr.bone
                    )));
                }
            };
            if !tr.translations.is_empty() {
                tracks.push(ClipTrack {
                    node_id: tr.bone.clone(),
                    path: ClipPath::Translation,
                    interpolation: interp,
                    keyframes: tr
                        .translations
                        .iter()
                        .map(|k| ClipKeyframe {
                            time_s: k.time_s,
                            value: k.value.to_vec(),
                        })
                        .collect(),
                });
            }
            if !tr.rotations.is_empty() {
                tracks.push(ClipTrack {
                    node_id: tr.bone.clone(),
                    path: ClipPath::Rotation,
                    interpolation: interp,
                    keyframes: tr
                        .rotations
                        .iter()
                        .map(|k| ClipKeyframe {
                            time_s: k.time_s,
                            value: k.value.to_vec(),
                        })
                        .collect(),
                });
            }
            if !tr.scales.is_empty() {
                tracks.push(ClipTrack {
                    node_id: tr.bone.clone(),
                    path: ClipPath::Scale,
                    interpolation: interp,
                    keyframes: tr
                        .scales
                        .iter()
                        .map(|k| ClipKeyframe {
                            time_s: k.time_s,
                            value: k.value.to_vec(),
                        })
                        .collect(),
                });
            }
        }
        Ok(ClipDef {
            id: self.name.clone(),
            handle,
            duration_s: self.duration_s,
            tracks,
        })
    }

    /// Converts from `reze_types::ClipDef`, converting `AxisAngle` channels to unit quaternions.
    pub fn from_reze_clip_def(def: &ClipDef) -> Result<Self, MocapError> {
        let mut by_bone: BTreeMap<String, SrtTrack> = BTreeMap::new();
        for src in &def.tracks {
            let interp = match src.interpolation {
                ClipInterpolation::Linear => Interpolation::Linear,
                ClipInterpolation::Step => Interpolation::Step,
            };
            let tr = by_bone
                .entry(src.node_id.clone())
                .or_insert_with(|| SrtTrack::new(src.node_id.clone(), interp));
            if tr.interpolation != interp {
                return Err(invalid(format!(
                    "bone '{}' mixes interpolation modes in ClipDef",
                    src.node_id
                )));
            }
            for k in &src.keyframes {
                match src.path {
                    ClipPath::Translation => {
                        let v: [f64; 3] = k
                            .value
                            .as_slice()
                            .try_into()
                            .map_err(|_| invalid("translation keyframe must have 3 values"))?;
                        tr.translations.push(SrtKey::new(k.time_s, v));
                    }
                    ClipPath::Scale => {
                        let v: [f64; 3] = k
                            .value
                            .as_slice()
                            .try_into()
                            .map_err(|_| invalid("scale keyframe must have 3 values"))?;
                        tr.scales.push(SrtKey::new(k.time_s, v));
                    }
                    ClipPath::Rotation => {
                        let v: [f64; 4] = k
                            .value
                            .as_slice()
                            .try_into()
                            .map_err(|_| invalid("rotation keyframe must have 4 values"))?;
                        let q = check_quat(v, "ClipDef rotation")?;
                        tr.rotations.push(SrtKey::new(k.time_s, q.to_array()));
                    }
                    ClipPath::AxisAngle => {
                        let v: [f64; 4] = k
                            .value
                            .as_slice()
                            .try_into()
                            .map_err(|_| invalid("axis_angle keyframe must have 4 values"))?;
                        check_finite4(v, "ClipDef axis_angle")?;
                        let axis = DVec3::new(v[0], v[1], v[2]);
                        let len = axis.length();
                        let q = if len < EPS_NORM {
                            DQuat::IDENTITY
                        } else {
                            DQuat::from_axis_angle(axis / len, v[3]).normalize()
                        };
                        tr.rotations.push(SrtKey::new(k.time_s, q.to_array()));
                    }
                }
            }
        }
        let mut tracks: Vec<SrtTrack> = by_bone.into_values().collect();
        for tr in &mut tracks {
            tr.translations.sort_by(|a, b| a.time_s.total_cmp(&b.time_s));
            tr.rotations.sort_by(|a, b| a.time_s.total_cmp(&b.time_s));
            tr.scales.sort_by(|a, b| a.time_s.total_cmp(&b.time_s));
            tr.canonicalize_hemispheres();
        }
        AnimClip::new(def.id.clone(), def.duration_s, tracks)
    }

    /// Bakes a clip (including `CubicSpline` tracks) onto uniform timestamps as `Linear`.
    pub fn resample_linear(&self, sample_rate_hz: f64) -> Result<AnimClip, MocapError> {
        self.validate()?;
        check_finite(sample_rate_hz, "sample_rate_hz")?;
        if sample_rate_hz <= 0.0 {
            return Err(invalid("sample_rate_hz must be > 0"));
        }
        let times = uniform_sample_times(self.duration_s, sample_rate_hz);
        let mut out_tracks = Vec::with_capacity(self.tracks.len());
        for src in &self.tracks {
            let mut tr = SrtTrack::new(src.bone.clone(), Interpolation::Linear);
            for &t in &times {
                if !src.translations.is_empty() {
                    tr.translations.push(SrtKey::new(
                        t,
                        sample_vec3(&src.translations, src.interpolation, t, [0.0; 3]),
                    ));
                }
                if !src.rotations.is_empty() {
                    tr.rotations.push(SrtKey::new(
                        t,
                        sample_quat(&src.rotations, src.interpolation, t),
                    ));
                }
                if !src.scales.is_empty() {
                    tr.scales.push(SrtKey::new(
                        t,
                        sample_vec3(&src.scales, src.interpolation, t, [1.0; 3]),
                    ));
                }
            }
            tr.canonicalize_hemispheres();
            out_tracks.push(tr);
        }
        AnimClip::new(self.name.clone(), self.duration_s, out_tracks)
    }
}

/// Which root-bone components to split out as root motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LockAxes {
    pub x: bool,
    pub y: bool,
    pub z: bool,
    pub yaw: bool,
}

impl LockAxes {
    pub const HORIZONTAL: Self = Self {
        x: true,
        y: false,
        z: true,
        yaw: false,
    };

    pub const HORIZONTAL_YAW: Self = Self {
        x: true,
        y: false,
        z: true,
        yaw: true,
    };
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RootMotionResult {
    pub in_place_clip: AnimClip,
    pub root_trajectory: SrtTrack,
}

/// Makes a clip seamlessly loop with C2 quintic position/orientation closure over `blend_window_s`.
pub fn make_seamless_loop(clip: &AnimClip, blend_window_s: f64) -> Result<AnimClip, MocapError> {
    clip.validate()?;
    check_finite(blend_window_s, "blend_window_s")?;
    let dur = clip.duration_s;
    if dur <= EPS_TIME {
        return Err(invalid("make_seamless_loop requires duration_s > 0"));
    }
    let w = blend_window_s.clamp(EPS_TIME, dur);
    let blend_start = dur - w;
    let eps = (dur * 1e-4).clamp(1e-6, 1e-3).min(0.25 * w);

    let mut out_tracks = Vec::with_capacity(clip.tracks.len());
    for src in &clip.tracks {
        let mut times = collect_track_times(src, dur);
        let extra_steps = (w * 30.0).ceil().max(8.0) as usize;
        for i in 0..=extra_steps {
            times.push(blend_start + (i as f64 / extra_steps as f64) * w);
        }
        dedup_times(&mut times);

        let p0 = src.sample_unchecked(0.0);
        let p0_plus = src.sample_unchecked(eps);
        let p_end = src.sample_unchecked(dur);
        let p_end_minus = src.sample_unchecked(dur - eps);

        let dp_t = p0.t_vec() - p_end.t_vec();
        let dv_t = ((p0_plus.t_vec() - p0.t_vec()) - (p_end.t_vec() - p_end_minus.t_vec())) / eps;
        let dp_s = p0.s_vec() - p_end.s_vec();
        let dv_s = ((p0_plus.s_vec() - p0.s_vec()) - (p_end.s_vec() - p_end_minus.s_vec())) / eps;

        let q0 = p0.q_quat();
        let q_end = p_end.q_quat();
        let q_err = (q0 * q_end.inverse()).normalize();
        let omega0 = angular_velocity(q0, p0_plus.q_quat(), eps);
        let omega1 = angular_velocity(p_end_minus.q_quat(), q_end, eps);
        let dw_q = omega0 - omega1;

        let mut tr = SrtTrack::new(src.bone.clone(), Interpolation::Linear);
        for &t in &times {
            let raw = src.sample_unchecked(t);
            let is_end = (dur - t).abs() <= EPS_TIME;
            let (pos, rot, scl) = if is_end {
                (p0.translation, q0.to_array(), p0.scale)
            } else if t <= blend_start {
                (raw.translation, raw.rotation, raw.scale)
            } else {
                let u = ((t - blend_start) / w).clamp(0.0, 1.0);
                let hp = c2_quintic(u);
                let hv = u * u * u * (u - 1.0) * (4.0 - 3.0 * u);
                let pos = (raw.t_vec() + dp_t * hp + dv_t * (w * hv)).to_array();
                let scl = (raw.s_vec() + dp_s * hp + dv_s * (w * hv)).to_array();
                let q_vel = DQuat::from_scaled_axis(dw_q * (w * hv));
                let rot = (q_vel * quat_pow(q_err, hp) * raw.q_quat()).normalize().to_array();
                (pos, rot, scl)
            };
            if !src.translations.is_empty() {
                tr.translations.push(SrtKey::new(t, pos));
            }
            if !src.rotations.is_empty() {
                tr.rotations.push(SrtKey::new(t, rot));
            }
            if !src.scales.is_empty() {
                tr.scales.push(SrtKey::new(t, scl));
            }
        }
        tr.canonicalize_hemispheres();
        out_tracks.push(tr);
    }
    AnimClip::new(format!("{}_loop", clip.name), dur, out_tracks)
}

/// Splits locked translation/yaw deltas into a separate root trajectory while zeroing drift on `root_bone`.
pub fn extract_root_motion(
    clip: &AnimClip,
    root_bone: &str,
    lock: LockAxes,
) -> Result<RootMotionResult, MocapError> {
    clip.validate()?;
    check_non_empty(root_bone, "root_bone")?;
    let root_idx = clip
        .tracks
        .iter()
        .position(|t| t.bone == root_bone)
        .ok_or_else(|| invalid(format!("root_bone '{root_bone}' not found in clip")))?;
    let src = &clip.tracks[root_idx];
    let mut times = collect_track_times(src, clip.duration_s);
    if src.interpolation == Interpolation::CubicSpline && clip.duration_s > 0.0 {
        let steps = (clip.duration_s * 60.0).ceil().max(16.0) as usize;
        for i in 0..=steps {
            times.push((i as f64 / steps as f64) * clip.duration_s);
        }
        dedup_times(&mut times);
    }

    let p0 = src.sample_unchecked(0.0);
    let p0_t = p0.t_vec();
    let q_yaw0 = extract_y_twist(p0.q_quat());
    if lock.yaw && times.len() >= 2 {
        let mut refined = Vec::with_capacity(times.len());
        let mut stack: Vec<(f64, f64, u8)> = Vec::new();
        for w in times.windows(2) {
            stack.push((w[0], w[1], 0));
            while let Some((t0, t1, depth)) = stack.pop() {
                let tm = 0.5 * (t0 + t1);
                let q0 = src.sample_unchecked(t0).q_quat();
                let q1 = src.sample_unchecked(t1).q_quat();
                let qm = src.sample_unchecked(tm).q_quat();
                let r0 = (extract_y_twist(q0) * q_yaw0.inverse()).normalize();
                let r1 = (extract_y_twist(q1) * q_yaw0.inverse()).normalize();
                let s0 = (r0.inverse() * q0).normalize();
                let s1 = (r1.inverse() * q1).normalize();
                let rm = quat_slerp_shortest(r0, r1, 0.5);
                let sm = quat_slerp_shortest(s0, s1, 0.5);
                if depth < 8 && quat_angle_rad(rm * sm, qm) > 1e-6 {
                    stack.push((tm, t1, depth + 1));
                    stack.push((t0, tm, depth + 1));
                } else {
                    refined.push(t0);
                }
            }
        }
        if let Some(&last) = times.last() {
            refined.push(last);
        }
        dedup_times(&mut refined);
        times = refined;
    }

    let mut skel_tr = SrtTrack::new(src.bone.clone(), Interpolation::Linear);
    let mut root_tr = SrtTrack::new(format!("{}_root_motion", src.bone), Interpolation::Linear);

    for &t in &times {
        let pose = src.sample_unchecked(t);
        let pt = pose.t_vec();
        let mut root_delta = DVec3::ZERO;
        let mut skel_pos = pt;
        if lock.x {
            root_delta.x = pt.x - p0_t.x;
            skel_pos.x = p0_t.x;
        }
        if lock.y {
            root_delta.y = pt.y - p0_t.y;
            skel_pos.y = p0_t.y;
        }
        if lock.z {
            root_delta.z = pt.z - p0_t.z;
            skel_pos.z = p0_t.z;
        }
        let (root_q, skel_q) = if lock.yaw {
            let q_yaw = extract_y_twist(pose.q_quat());
            let rel_yaw = (q_yaw * q_yaw0.inverse()).normalize();
            let swing = (rel_yaw.inverse() * pose.q_quat()).normalize();
            (rel_yaw, swing)
        } else {
            (DQuat::IDENTITY, pose.q_quat())
        };
        if !src.translations.is_empty() {
            skel_tr.translations.push(SrtKey::new(t, skel_pos.to_array()));
        }
        if !src.rotations.is_empty() {
            skel_tr.rotations.push(SrtKey::new(t, skel_q.to_array()));
        }
        if !src.scales.is_empty() {
            skel_tr.scales.push(SrtKey::new(t, pose.scale));
        }
        root_tr.translations.push(SrtKey::new(t, root_delta.to_array()));
        root_tr.rotations.push(SrtKey::new(t, root_q.to_array()));
        root_tr.scales.push(SrtKey::new(t, [1.0, 1.0, 1.0]));
    }
    skel_tr.canonicalize_hemispheres();
    root_tr.canonicalize_hemispheres();

    let mut tracks = clip.tracks.clone();
    tracks[root_idx] = skel_tr;
    Ok(RootMotionResult {
        in_place_clip: AnimClip::new(format!("{}_in_place", clip.name), clip.duration_s, tracks)?,
        root_trajectory: root_tr,
    })
}

/// Ramer-Douglas-Peucker compression for a `LINEAR` track.
pub fn compress_track(
    track: &SrtTrack,
    max_pos_err: f64,
    max_angle_deg: f64,
    max_scale_err: f64,
) -> Result<SrtTrack, MocapError> {
    check_finite(max_pos_err, "max_pos_err")?;
    check_finite(max_scale_err, "max_scale_err")?;
    check_finite(max_angle_deg, "max_angle_deg")?;
    if max_pos_err < 0.0 || max_scale_err < 0.0 || max_angle_deg < 0.0 {
        return Err(invalid("compression tolerances must be >= 0"));
    }
    if track.interpolation != Interpolation::Linear {
        return Err(invalid("compress_track requires LINEAR interpolation"));
    }
    let mut out = SrtTrack {
        bone: track.bone.clone(),
        interpolation: Interpolation::Linear,
        translations: rdp_vec3(&track.translations, max_pos_err),
        rotations: rdp_quat(&track.rotations, max_angle_deg.to_radians()),
        scales: rdp_vec3(&track.scales, max_scale_err),
    };
    out.canonicalize_hemispheres();
    Ok(out)
}

fn c2_quintic(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    u * u * u * (u * (u * 6.0 - 15.0) + 10.0)
}

pub(crate) fn uniform_sample_times(duration_s: f64, hz: f64) -> Vec<f64> {
    if duration_s <= EPS_TIME {
        return vec![0.0];
    }
    let steps = (duration_s * hz).ceil().max(1.0) as usize;
    (0..=steps).map(|i| (i as f64 / steps as f64) * duration_s).collect()
}

fn validate_vec3_keys(
    keys: &[SrtKey<[f64; 3]>],
    interp: Interpolation,
    duration_s: f64,
    bone: &str,
    path: &str,
) -> Result<(), MocapError> {
    let mut prev_t: Option<f64> = None;
    for k in keys {
        check_finite(k.time_s, &format!("{bone}.{path}.time_s"))?;
        if k.time_s < -EPS_TIME || k.time_s > duration_s + EPS_TIME {
            return Err(invalid(format!(
                "{bone}.{path} key time {} out of [0, {duration_s}]",
                k.time_s
            )));
        }
        if let Some(pt) = prev_t {
            if k.time_s <= pt {
                return Err(invalid(format!(
                    "{bone}.{path} key times must be strictly increasing ({} <= {pt})",
                    k.time_s
                )));
            }
        }
        prev_t = Some(k.time_s);
        check_finite3(k.value, &format!("{bone}.{path}.value"))?;
        if interp == Interpolation::CubicSpline {
            if let Some(t) = k.in_tangent {
                check_finite3(t, &format!("{bone}.{path}.in_tangent"))?;
            }
            if let Some(t) = k.out_tangent {
                check_finite3(t, &format!("{bone}.{path}.out_tangent"))?;
            }
        }
    }
    Ok(())
}

fn validate_quat_keys(
    keys: &[SrtKey<[f64; 4]>],
    interp: Interpolation,
    duration_s: f64,
    bone: &str,
) -> Result<(), MocapError> {
    let mut prev_t: Option<f64> = None;
    for k in keys {
        check_finite(k.time_s, &format!("{bone}.rotation.time_s"))?;
        if k.time_s < -EPS_TIME || k.time_s > duration_s + EPS_TIME {
            return Err(invalid(format!(
                "{bone}.rotation key time {} out of [0, {duration_s}]",
                k.time_s
            )));
        }
        if let Some(pt) = prev_t {
            if k.time_s <= pt {
                return Err(invalid(format!(
                    "{bone}.rotation key times must be strictly increasing ({} <= {pt})",
                    k.time_s
                )));
            }
        }
        prev_t = Some(k.time_s);
        check_quat(k.value, &format!("{bone}.rotation.value"))?;
        if interp == Interpolation::CubicSpline {
            if let Some(t) = k.in_tangent {
                check_finite4(t, &format!("{bone}.rotation.in_tangent"))?;
            }
            if let Some(t) = k.out_tangent {
                check_finite4(t, &format!("{bone}.rotation.out_tangent"))?;
            }
        }
    }
    Ok(())
}

fn find_bracket<T>(keys: &[SrtKey<T>], t: f64) -> usize {
    let mut lo = 0usize;
    let mut hi = keys.len() - 1;
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if keys[mid].time_s <= t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

fn sample_vec3(keys: &[SrtKey<[f64; 3]>], interp: Interpolation, t: f64, default: [f64; 3]) -> [f64; 3] {
    let Some(first) = keys.first() else { return default };
    let last = keys.last().unwrap();
    if keys.len() == 1 || t <= first.time_s {
        return first.value;
    }
    if t >= last.time_s {
        return last.value;
    }
    let i = find_bracket(keys, t);
    let k0 = &keys[i];
    let k1 = &keys[i + 1];
    match interp {
        Interpolation::Step => k0.value,
        Interpolation::Linear => {
            let dt = (k1.time_s - k0.time_s).max(EPS_NORM);
            let u = ((t - k0.time_s) / dt).clamp(0.0, 1.0);
            DVec3::from_array(k0.value)
                .lerp(DVec3::from_array(k1.value), u)
                .to_array()
        }
        Interpolation::CubicSpline => {
            let dt = (k1.time_s - k0.time_s).max(EPS_NORM);
            let u = ((t - k0.time_s) / dt).clamp(0.0, 1.0);
            let u2 = u * u;
            let u3 = u2 * u;
            let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
            let h10 = u3 - 2.0 * u2 + u;
            let h01 = -2.0 * u3 + 3.0 * u2;
            let h11 = u3 - u2;
            let p0 = DVec3::from_array(k0.value);
            let p1 = DVec3::from_array(k1.value);
            let m0 = DVec3::from_array(k0.out_tangent.unwrap_or([0.0; 3])) * dt;
            let m1 = DVec3::from_array(k1.in_tangent.unwrap_or([0.0; 3])) * dt;
            (p0 * h00 + m0 * h10 + p1 * h01 + m1 * h11).to_array()
        }
    }
}

fn sample_quat(keys: &[SrtKey<[f64; 4]>], interp: Interpolation, t: f64) -> [f64; 4] {
    let Some(first) = keys.first() else {
        return [0.0, 0.0, 0.0, 1.0];
    };
    let last = keys.last().unwrap();
    if keys.len() == 1 || t <= first.time_s {
        return DQuat::from_array(first.value).normalize().to_array();
    }
    if t >= last.time_s {
        return DQuat::from_array(last.value).normalize().to_array();
    }
    let i = find_bracket(keys, t);
    let k0 = &keys[i];
    let k1 = &keys[i + 1];
    let q0 = DQuat::from_array(k0.value).normalize();
    let q1 = DQuat::from_array(k1.value).normalize();
    match interp {
        Interpolation::Step => q0.to_array(),
        Interpolation::Linear => {
            let dt = (k1.time_s - k0.time_s).max(EPS_NORM);
            let u = ((t - k0.time_s) / dt).clamp(0.0, 1.0);
            quat_slerp_shortest(q0, q1, u).to_array()
        }
        Interpolation::CubicSpline => {
            let dt = (k1.time_s - k0.time_s).max(EPS_NORM);
            let u = ((t - k0.time_s) / dt).clamp(0.0, 1.0);
            let u2 = u * u;
            let u3 = u2 * u;
            let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
            let h10 = u3 - 2.0 * u2 + u;
            let h01 = -2.0 * u3 + 3.0 * u2;
            let h11 = u3 - u2;
            let flip = q0.dot(q1) < 0.0;
            let q1a = if flip { -q1 } else { q1 };
            let m0 = DQuat::from_array(k0.out_tangent.unwrap_or([0.0; 4])) * dt;
            let m1_raw = DQuat::from_array(k1.in_tangent.unwrap_or([0.0; 4])) * dt;
            let m1 = if flip { -m1_raw } else { m1_raw };
            let res = DQuat::from_xyzw(
                q0.x * h00 + m0.x * h10 + q1a.x * h01 + m1.x * h11,
                q0.y * h00 + m0.y * h10 + q1a.y * h01 + m1.y * h11,
                q0.z * h00 + m0.z * h10 + q1a.z * h01 + m1.z * h11,
                q0.w * h00 + m0.w * h10 + q1a.w * h01 + m1.w * h11,
            );
            let n = res.length();
            if n < EPS_NORM {
                q0.to_array()
            } else {
                (res / n).to_array()
            }
        }
    }
}

fn rdp_vec3(keys: &[SrtKey<[f64; 3]>], tol: f64) -> Vec<SrtKey<[f64; 3]>> {
    if keys.len() <= 2 {
        return keys.to_vec();
    }
    let mut keep = vec![false; keys.len()];
    keep[0] = true;
    keep[keys.len() - 1] = true;
    let mut stack = vec![(0usize, keys.len() - 1)];
    while let Some((lo, hi)) = stack.pop() {
        if hi <= lo + 1 {
            continue;
        }
        let t0 = keys[lo].time_s;
        let span = keys[hi].time_s - t0;
        let p0 = DVec3::from_array(keys[lo].value);
        let p1 = DVec3::from_array(keys[hi].value);
        let mut max_err = -1.0_f64;
        let mut max_idx = lo;
        for (idx, k) in keys.iter().enumerate().take(hi).skip(lo + 1) {
            let u = if span > EPS_NORM { (k.time_s - t0) / span } else { 0.0 };
            let err = DVec3::from_array(k.value).distance(p0.lerp(p1, u));
            if err > max_err {
                max_err = err;
                max_idx = idx;
            }
        }
        if max_err > tol {
            keep[max_idx] = true;
            stack.push((lo, max_idx));
            stack.push((max_idx, hi));
        }
    }
    keys.iter()
        .enumerate()
        .filter_map(|(i, k)| keep[i].then(|| k.clone()))
        .collect()
}

fn rdp_quat(keys: &[SrtKey<[f64; 4]>], tol_rad: f64) -> Vec<SrtKey<[f64; 4]>> {
    if keys.len() <= 2 {
        return keys.to_vec();
    }
    let mut keep = vec![false; keys.len()];
    keep[0] = true;
    keep[keys.len() - 1] = true;
    let mut stack = vec![(0usize, keys.len() - 1)];
    while let Some((lo, hi)) = stack.pop() {
        if hi <= lo + 1 {
            continue;
        }
        let t0 = keys[lo].time_s;
        let span = keys[hi].time_s - t0;
        let q0 = DQuat::from_array(keys[lo].value).normalize();
        let q1 = DQuat::from_array(keys[hi].value).normalize();
        let mut max_err = -1.0_f64;
        let mut max_idx = lo;
        for (idx, k) in keys.iter().enumerate().take(hi).skip(lo + 1) {
            let u = if span > EPS_NORM { (k.time_s - t0) / span } else { 0.0 };
            let q_interp = quat_slerp_shortest(q0, q1, u);
            let err = quat_angle_rad(DQuat::from_array(k.value), q_interp);
            if err > max_err {
                max_err = err;
                max_idx = idx;
            }
        }
        if max_err > tol_rad {
            keep[max_idx] = true;
            stack.push((lo, max_idx));
            stack.push((max_idx, hi));
        }
    }
    keys.iter()
        .enumerate()
        .filter_map(|(i, k)| keep[i].then(|| k.clone()))
        .collect()
}

fn collect_track_times(tr: &SrtTrack, duration_s: f64) -> Vec<f64> {
    let mut times = vec![0.0, duration_s];
    times.extend(tr.translations.iter().map(|k| k.time_s));
    times.extend(tr.rotations.iter().map(|k| k.time_s));
    times.extend(tr.scales.iter().map(|k| k.time_s));
    dedup_times(&mut times);
    times
}

fn dedup_times(times: &mut Vec<f64>) {
    times.sort_by(|a, b| a.total_cmp(b));
    let mut out: Vec<f64> = Vec::with_capacity(times.len());
    for &t in times.iter() {
        if out.last().is_none_or(|&prev| (t - prev).abs() > EPS_TIME) {
            out.push(t);
        }
    }
    *times = out;
}

/// Swing-twist decomposition extracting pure Y-axis yaw rotation.
fn extract_y_twist(q: DQuat) -> DQuat {
    let u = q.normalize();
    let twist = DQuat::from_xyzw(0.0, u.y, 0.0, u.w);
    let n2 = twist.length_squared();
    if n2 < EPS_NORM * EPS_NORM {
        DQuat::IDENTITY
    } else {
        twist / n2.sqrt()
    }
}

fn angular_velocity(q0: DQuat, q1: DQuat, dt: f64) -> DVec3 {
    let q1a = align_hemisphere(q1.normalize(), q0.normalize());
    let delta = (q1a * q0.normalize().inverse()).normalize();
    let d = if delta.w < 0.0 { -delta } else { delta };
    let v = DVec3::new(d.x, d.y, d.z);
    let v_len = v.length();
    if v_len < EPS_NORM || dt <= EPS_NORM {
        DVec3::ZERO
    } else {
        (v / v_len) * (2.0 * v_len.atan2(d.w) / dt)
    }
}
