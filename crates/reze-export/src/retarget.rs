//! Rest-pose-compensated quaternion motion retargeting across heterogeneous skeletons.
//!
//! Features:
//! - World-space rest-pose compensation (`q_dst_world = q_src_world_delta * q_dst_rest_world`)
//!   preserving limb orientations across T-pose/A-pose and differing local bone axes.
//! - Root hip translation scaling by `target_hip_height / source_hip_height`.
//! - Optional foot-floor grounding clamp (`min_foot_y >= floor_y`) via forward kinematics.
//! - Fuzzy bone-name alias matcher (Mixamo, Blender Rigify, Unreal Mannequin, generic).

use reze_types::{
    ClipDef, ClipId, ClipInterpolation, ClipKeyframe, ClipPath, ClipTrack, JointDef, RezeError,
    RezeResult, SkeletonDef,
};
use std::collections::{BTreeMap, HashMap};

/// Options controlling motion retargeting.
#[derive(Debug, Clone)]
pub struct RetargetOptions {
    /// Explicit `source_joint_name -> target_joint_name` overrides (merged over auto-matching,
    /// or used exclusively when `auto_match` is false).
    pub bone_map: BTreeMap<String, String>,
    /// Automatically match unmapped bones using canonical humanoid aliases and normalized names.
    pub auto_match: bool,
    /// Clamp target root Y upward whenever any foot/joint dips below `floor_y`.
    pub clamp_floor: bool,
    /// Floor elevation in meters (default `0.0`).
    pub floor_y: f64,
    /// Optional explicit hip translation scale override; when `None`, uses
    /// `target_hip_height / source_hip_height`.
    pub hip_scale_override: Option<f64>,
}

impl Default for RetargetOptions {
    fn default() -> Self {
        Self {
            bone_map: BTreeMap::new(),
            auto_match: true,
            clamp_floor: true,
            floor_y: 0.0,
            hip_scale_override: None,
        }
    }
}

/// Summary returned alongside the retargeted clip.
#[derive(Debug, Clone)]
pub struct RetargetResult {
    pub clip: ClipDef,
    pub mapped_bones: Vec<(String, String)>,
    pub hip_scale: f64,
    pub max_floor_lift: f64,
}

#[derive(Clone, Copy, Debug)]
struct Quat {
    x: f64,
    y: f64,
    z: f64,
    w: f64,
}

impl Quat {
    const IDENTITY: Self = Self { x: 0.0, y: 0.0, z: 0.0, w: 1.0 };

    fn from_xyzw(q: [f64; 4], what: &str) -> RezeResult<Self> {
        if q.iter().any(|v| !v.is_finite()) {
            return Err(RezeError::invalid(format!("retarget: non-finite quaternion in {what}")));
        }
        let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
        if len < 1e-6 {
            return Err(RezeError::invalid(format!("retarget: zero-norm quaternion in {what}")));
        }
        Ok(Self {
            x: q[0] / len,
            y: q[1] / len,
            z: q[2] / len,
            w: q[3] / len,
        })
    }

    fn from_axis_angle(axis: [f64; 3], rad: f64, what: &str) -> RezeResult<Self> {
        if axis.iter().any(|v| !v.is_finite()) || !rad.is_finite() {
            return Err(RezeError::invalid(format!("retarget: non-finite axis-angle in {what}")));
        }
        let len = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
        if len < 1e-6 {
            return Err(RezeError::invalid(format!("retarget: zero-length axis in {what}")));
        }
        let (s, c) = (rad * 0.5).sin_cos();
        Ok(Self {
            x: axis[0] / len * s,
            y: axis[1] / len * s,
            z: axis[2] / len * s,
            w: c,
        })
    }

    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self {
            x: self.w * rhs.x + self.x * rhs.w + self.y * rhs.z - self.z * rhs.y,
            y: self.w * rhs.y - self.x * rhs.z + self.y * rhs.w + self.z * rhs.x,
            z: self.w * rhs.z + self.x * rhs.y - self.y * rhs.x + self.z * rhs.w,
            w: self.w * rhs.w - self.x * rhs.x - self.y * rhs.y - self.z * rhs.z,
        }
    }

    #[inline]
    fn conj(self) -> Self {
        Self { x: -self.x, y: -self.y, z: -self.z, w: self.w }
    }

    #[inline]
    fn dot(self, rhs: Self) -> f64 {
        self.x * rhs.x + self.y * rhs.y + self.z * rhs.z + self.w * rhs.w
    }

    #[inline]
    fn neg(self) -> Self {
        Self { x: -self.x, y: -self.y, z: -self.z, w: -self.w }
    }

    #[inline]
    fn normalize(self) -> Self {
        let len = (self.x * self.x + self.y * self.y + self.z * self.z + self.w * self.w).sqrt();
        if len > 1e-12 {
            Self { x: self.x / len, y: self.y / len, z: self.z / len, w: self.w / len }
        } else {
            Self::IDENTITY
        }
    }

    #[inline]
    fn rotate_vec(self, v: [f64; 3]) -> [f64; 3] {
        let qv = Self { x: v[0], y: v[1], z: v[2], w: 0.0 };
        let r = self.mul(qv).mul(self.conj());
        [r.x, r.y, r.z]
    }

    fn slerp(self, mut rhs: Self, t: f64) -> Self {
        let mut d = self.dot(rhs);
        if d < 0.0 {
            rhs = rhs.neg();
            d = -d;
        }
        if d > 0.9995 {
            return Self {
                x: self.x + (rhs.x - self.x) * t,
                y: self.y + (rhs.y - self.y) * t,
                z: self.z + (rhs.z - self.z) * t,
                w: self.w + (rhs.w - self.w) * t,
            }
            .normalize();
        }
        let theta = d.clamp(-1.0, 1.0).acos();
        let sin_t = theta.sin();
        let a = ((1.0 - t) * theta).sin() / sin_t;
        let b = (t * theta).sin() / sin_t;
        Self {
            x: self.x * a + rhs.x * b,
            y: self.y * a + rhs.y * b,
            z: self.z * a + rhs.z * b,
            w: self.w * a + rhs.w * b,
        }
        .normalize()
    }

    #[inline]
    fn to_vec(self) -> Vec<f64> {
        let clean = |v: f64| if v == 0.0 { 0.0 } else { v };
        vec![clean(self.x), clean(self.y), clean(self.z), clean(self.w)]
    }
}

fn check_vec3(v: [f64; 3], what: &str) -> RezeResult<[f64; 3]> {
    if v.iter().any(|x| !x.is_finite()) {
        return Err(RezeError::invalid(format!("retarget: non-finite vector in {what}")));
    }
    Ok(v)
}

/// Normalize a raw bone name into snake_case tokens without rig prefixes.
fn normalize_bone_name(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    // Strip namespace like "mixamorig:" or "armature:"
    if let Some(pos) = s.rfind(':') {
        s = s[pos + 1..].to_string();
    }
    // Insert underscores before camelCase humps
    let mut spaced = String::with_capacity(s.len() + 4);
    let chars: Vec<char> = s.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        if ch.is_ascii_uppercase() && i > 0 {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|c| c.is_ascii_lowercase());
            if prev.is_ascii_lowercase() || (prev.is_ascii_uppercase() && next_lower) {
                spaced.push('_');
            }
        }
        if ch.is_ascii_alphanumeric() {
            spaced.push(ch.to_ascii_lowercase());
        } else {
            spaced.push('_');
        }
    }
    // Collapse repeated underscores and strip common rig prefixes
    let mut parts: Vec<&str> = spaced.split('_').filter(|p| !p.is_empty()).collect();
    while let Some(&first) = parts.first() {
        if matches!(
            first,
            "mixamorig" | "def" | "org" | "mch" | "bip01" | "bip001" | "valvebiped" | "cc" | "base" | "j" | "bip"
        ) {
            parts.remove(0);
        } else {
            break;
        }
    }
    parts.join("_")
}

/// Map a bone name from Mixamo / Blender Rigify / Unreal / generic rigs to a canonical humanoid key.
pub fn canonical_bone_name(raw: &str) -> Option<&'static str> {
    let norm = normalize_bone_name(raw);
    let tokens: Vec<&str> = norm.split('_').filter(|t| !t.is_empty()).collect();
    if tokens.is_empty() {
        return None;
    }

    // Detect side token (left / l / right / r) at start or end
    let mut side: Option<char> = None;
    let mut core_tokens: Vec<&str> = Vec::with_capacity(tokens.len());
    for (i, &tok) in tokens.iter().enumerate() {
        let at_edge = i == 0 || i + 1 == tokens.len();
        if at_edge && matches!(tok, "l" | "left") && side.is_none() {
            side = Some('l');
        } else if at_edge && matches!(tok, "r" | "right") && side.is_none() {
            side = Some('r');
        } else {
            core_tokens.push(tok);
        }
    }
    let core = core_tokens.join("_");

    match (side, core.as_str()) {
        (None, "hips" | "pelvis" | "hip" | "root_hips" | "spine" | "spine_00") => {
            // Note: Blender Rigify names the pelvis `DEF-spine`, while `DEF-spine.001`..`003` are spine1..3
            if core == "spine" && raw.to_ascii_lowercase().contains("def") {
                Some("hips")
            } else if core == "spine" {
                Some("spine")
            } else {
                Some("hips")
            }
        }
        (None, "spine1" | "spine_1" | "spine_01" | "spine_001") => Some("spine1"),
        (None, "spine2" | "spine_2" | "spine_02" | "spine_002" | "chest" | "upper_chest") => Some("spine2"),
        (None, "spine3" | "spine_3" | "spine_03" | "spine_003") => Some("spine3"),
        (None, "neck" | "neck_01" | "spine_004") => Some("neck"),
        (None, "head" | "spine_006") => Some("head"),

        (Some('l'), "shoulder" | "clavicle") => Some("left_shoulder"),
        (Some('r'), "shoulder" | "clavicle") => Some("right_shoulder"),
        (Some('l'), "arm" | "upper_arm" | "upperarm" | "u_arm") => Some("left_upper_arm"),
        (Some('r'), "arm" | "upper_arm" | "upperarm" | "u_arm") => Some("right_upper_arm"),
        (Some('l'), "forearm" | "fore_arm" | "lower_arm" | "lowerarm" | "elbow") => Some("left_forearm"),
        (Some('r'), "forearm" | "fore_arm" | "lower_arm" | "lowerarm" | "elbow") => Some("right_forearm"),
        (Some('l'), "hand" | "wrist") => Some("left_hand"),
        (Some('r'), "hand" | "wrist") => Some("right_hand"),

        (Some('l'), "up_leg" | "upleg" | "upper_leg" | "upperleg" | "thigh") => Some("left_thigh"),
        (Some('r'), "up_leg" | "upleg" | "upper_leg" | "upperleg" | "thigh") => Some("right_thigh"),
        (Some('l'), "leg" | "lower_leg" | "lowerleg" | "shin" | "calf" | "knee") => Some("left_shin"),
        (Some('r'), "leg" | "lower_leg" | "lowerleg" | "shin" | "calf" | "knee") => Some("right_shin"),
        (Some('l'), "foot" | "ankle") => Some("left_foot"),
        (Some('r'), "foot" | "ankle") => Some("right_foot"),
        (Some('l'), "toe" | "toe_base" | "toebase" | "ball") => Some("left_toe"),
        (Some('r'), "toe" | "toe_base" | "toebase" | "ball") => Some("right_toe"),
        _ => None,
    }
}

/// Build an automatic `source_joint -> target_joint` map using canonical aliases and normalized names.
pub fn auto_bone_map(src: &SkeletonDef, dst: &SkeletonDef) -> BTreeMap<String, String> {
    let mut dst_by_canon: HashMap<&'static str, &str> = HashMap::new();
    let mut dst_by_norm: HashMap<String, &str> = HashMap::new();
    for j in &dst.joints {
        if let Some(c) = canonical_bone_name(&j.name) {
            dst_by_canon.entry(c).or_insert(&j.name);
        }
        let n = normalize_bone_name(&j.name);
        if !n.is_empty() {
            dst_by_norm.entry(n).or_insert(&j.name);
        }
    }

    let mut out = BTreeMap::new();
    let mut used_dst = std::collections::HashSet::new();
    for j in &src.joints {
        let matched = canonical_bone_name(&j.name)
            .and_then(|c| dst_by_canon.get(c).copied())
            .or_else(|| dst_by_norm.get(&normalize_bone_name(&j.name)).copied());
        if let Some(target_name) = matched {
            if used_dst.insert(target_name) {
                out.insert(j.name.clone(), target_name.to_string());
            }
        }
    }
    out
}

/// Topological order (parents always before children) + validated rest transforms.
struct ValidRig {
    order: Vec<usize>,
    rest_t: Vec<[f64; 3]>,
    rest_q: Vec<Quat>,
    rest_s: Vec<[f64; 3]>,
    rest_world_q: Vec<Quat>,
    rest_world_pos: Vec<[f64; 3]>,
}

fn validate_skeleton(skel: &SkeletonDef, label: &str) -> RezeResult<ValidRig> {
    let n = skel.joints.len();
    if n == 0 {
        return Err(RezeError::invalid(format!("retarget: {label} skeleton has no joints")));
    }
    let mut rest_t = Vec::with_capacity(n);
    let mut rest_q = Vec::with_capacity(n);
    let mut rest_s = Vec::with_capacity(n);
    for (i, j) in skel.joints.iter().enumerate() {
        if let Some(p) = j.parent_index {
            if p >= n || p == i {
                return Err(RezeError::invalid(format!(
                    "retarget: {label} joint '{}' has invalid parent_index {p}",
                    j.name
                )));
            }
        }
        rest_t.push(check_vec3(j.translation, &format!("{label} joint '{}' translation", j.name))?);
        rest_q.push(Quat::from_xyzw(j.rotation, &format!("{label} joint '{}' rotation", j.name))?);
        rest_s.push(check_vec3(j.scale, &format!("{label} joint '{}' scale", j.name))?);
    }

    // Topological sort & cycle detection.
    let mut state = vec![0u8; n]; // 0=unvisited, 1=visiting, 2=done
    let mut order = Vec::with_capacity(n);
    fn visit(
        i: usize,
        joints: &[JointDef],
        state: &mut [u8],
        order: &mut Vec<usize>,
        label: &str,
    ) -> RezeResult<()> {
        if state[i] == 2 {
            return Ok(());
        }
        if state[i] == 1 {
            return Err(RezeError::invalid(format!(
                "retarget: cycle in {label} skeleton at joint '{}'",
                joints[i].name
            )));
        }
        state[i] = 1;
        if let Some(p) = joints[i].parent_index {
            visit(p, joints, state, order, label)?;
        }
        state[i] = 2;
        order.push(i);
        Ok(())
    }
    for i in 0..n {
        visit(i, &skel.joints, &mut state, &mut order, label)?;
    }

    let mut rest_world_q = vec![Quat::IDENTITY; n];
    let mut rest_world_pos = vec![[0.0; 3]; n];
    for &i in &order {
        if let Some(p) = skel.joints[i].parent_index {
            rest_world_q[i] = rest_world_q[p].mul(rest_q[i]).normalize();
            let scaled = [
                rest_t[i][0] * rest_s[p][0],
                rest_t[i][1] * rest_s[p][1],
                rest_t[i][2] * rest_s[p][2],
            ];
            let rot = rest_world_q[p].rotate_vec(scaled);
            rest_world_pos[i] = [
                rest_world_pos[p][0] + rot[0],
                rest_world_pos[p][1] + rot[1],
                rest_world_pos[p][2] + rot[2],
            ];
        } else {
            rest_world_q[i] = rest_q[i];
            rest_world_pos[i] = rest_t[i];
        }
    }

    Ok(ValidRig {
        order,
        rest_t,
        rest_q,
        rest_s,
        rest_world_q,
        rest_world_pos,
    })
}

fn sample_rot_track(track: &ClipTrack, t: f64) -> RezeResult<Quat> {
    let kfs = &track.keyframes;
    if kfs.is_empty() {
        return Err(RezeError::invalid(format!("retarget: empty track on '{}'", track.node_id)));
    }
    let parse_q = |kf: &ClipKeyframe| -> RezeResult<Quat> {
        if kf.value.len() != 4 {
            return Err(RezeError::invalid(format!(
                "retarget: rotation keyframe on '{}' needs 4 values, got {}",
                track.node_id,
                kf.value.len()
            )));
        }
        match track.path {
            ClipPath::Rotation => {
                Quat::from_xyzw([kf.value[0], kf.value[1], kf.value[2], kf.value[3]], &track.node_id)
            }
            ClipPath::AxisAngle => {
                Quat::from_axis_angle([kf.value[0], kf.value[1], kf.value[2]], kf.value[3], &track.node_id)
            }
            _ => Err(RezeError::invalid("expected rotation track")),
        }
    };
    let pos = kfs.partition_point(|k| k.time_s <= t);
    if pos == 0 {
        return parse_q(&kfs[0]);
    }
    if pos >= kfs.len() || track.interpolation == ClipInterpolation::Step {
        return parse_q(&kfs[pos - 1]);
    }
    let a = &kfs[pos - 1];
    let b = &kfs[pos];
    let dt = (b.time_s - a.time_s).max(1e-12);
    let u = ((t - a.time_s) / dt).clamp(0.0, 1.0);
    Ok(parse_q(a)?.slerp(parse_q(b)?, u))
}

fn sample_vec3_track(track: &ClipTrack, t: f64) -> RezeResult<[f64; 3]> {
    let kfs = &track.keyframes;
    if kfs.is_empty() {
        return Err(RezeError::invalid(format!("retarget: empty track on '{}'", track.node_id)));
    }
    let parse_v = |kf: &ClipKeyframe| -> RezeResult<[f64; 3]> {
        if kf.value.len() != 3 {
            return Err(RezeError::invalid(format!(
                "retarget: translation keyframe on '{}' needs 3 values, got {}",
                track.node_id,
                kf.value.len()
            )));
        }
        check_vec3([kf.value[0], kf.value[1], kf.value[2]], &track.node_id)
    };
    let pos = kfs.partition_point(|k| k.time_s <= t);
    if pos == 0 {
        return parse_v(&kfs[0]);
    }
    if pos >= kfs.len() || track.interpolation == ClipInterpolation::Step {
        return parse_v(&kfs[pos - 1]);
    }
    let a = &kfs[pos - 1];
    let b = &kfs[pos];
    let dt = (b.time_s - a.time_s).max(1e-12);
    let u = ((t - a.time_s) / dt).clamp(0.0, 1.0);
    let va = parse_v(a)?;
    let vb = parse_v(b)?;
    Ok([0, 1, 2].map(|k| va[k] + (vb[k] - va[k]) * u))
}

/// Retarget `src_clip` from `src_skel` onto `dst_skel`.
pub fn retarget_clip(
    src_skel: &SkeletonDef,
    dst_skel: &SkeletonDef,
    src_clip: &ClipDef,
    opts: &RetargetOptions,
) -> RezeResult<RetargetResult> {
    if !src_clip.duration_s.is_finite() || src_clip.duration_s < 0.0 {
        return Err(RezeError::invalid("retarget: clip duration_s must be finite and >= 0"));
    }
    if !opts.floor_y.is_finite() {
        return Err(RezeError::invalid("retarget: floor_y must be finite"));
    }
    if let Some(s) = opts.hip_scale_override {
        if !s.is_finite() || s <= 0.0 {
            return Err(RezeError::invalid("retarget: hip_scale_override must be finite and > 0"));
        }
    }

    let src_rig = validate_skeleton(src_skel, "source")?;
    let dst_rig = validate_skeleton(dst_skel, "target")?;

    let src_idx: HashMap<&str, usize> = src_skel
        .joints
        .iter()
        .enumerate()
        .map(|(i, j)| (j.name.as_str(), i))
        .collect();
    let dst_idx: HashMap<&str, usize> = dst_skel
        .joints
        .iter()
        .enumerate()
        .map(|(i, j)| (j.name.as_str(), i))
        .collect();

    // Build effective bone map: auto-match first, then explicit overrides.
    let mut bone_map = if opts.auto_match {
        auto_bone_map(src_skel, dst_skel)
    } else {
        BTreeMap::new()
    };
    for (s_name, d_name) in &opts.bone_map {
        if !src_idx.contains_key(s_name.as_str()) {
            return Err(RezeError::invalid(format!(
                "retarget: bone_map source joint '{s_name}' not found in source skeleton"
            )));
        }
        if !dst_idx.contains_key(d_name.as_str()) {
            return Err(RezeError::invalid(format!(
                "retarget: bone_map target joint '{d_name}' not found in target skeleton"
            )));
        }
        bone_map.insert(s_name.clone(), d_name.clone());
    }
    if bone_map.is_empty() {
        return Err(RezeError::invalid(
            "retarget: bone map is empty (no matching joints between source and target skeletons)",
        ));
    }

    // Map target joint index -> source joint index.
    let mut dst_to_src: Vec<Option<usize>> = vec![None; dst_skel.joints.len()];
    let mut mapped_bones = Vec::with_capacity(bone_map.len());
    for (s_name, d_name) in &bone_map {
        let si = src_idx[s_name.as_str()];
        let di = dst_idx[d_name.as_str()];
        dst_to_src[di] = Some(si);
        mapped_bones.push((s_name.clone(), d_name.clone()));
    }

    // Index source tracks & collect unified sorted sample timestamps.
    let mut src_rot_tracks: HashMap<usize, &ClipTrack> = HashMap::new();
    let mut src_trans_tracks: HashMap<usize, &ClipTrack> = HashMap::new();
    let mut times: Vec<f64> = Vec::new();
    for tr in &src_clip.tracks {
        for kf in &tr.keyframes {
            if !kf.time_s.is_finite() || kf.time_s < 0.0 {
                return Err(RezeError::invalid(format!(
                    "retarget: invalid keyframe time {} on '{}'",
                    kf.time_s, tr.node_id
                )));
            }
            times.push(kf.time_s);
        }
        if let Some(&si) = src_idx.get(tr.node_id.as_str()) {
            match tr.path {
                ClipPath::Rotation | ClipPath::AxisAngle => {
                    src_rot_tracks.insert(si, tr);
                }
                ClipPath::Translation => {
                    src_trans_tracks.insert(si, tr);
                }
                ClipPath::Scale => {}
            }
        }
    }
    if times.is_empty() {
        times.push(0.0);
    }
    times.sort_by(f64::total_cmp);
    times.dedup_by(|a, b| (*a - *b).abs() < 1e-7);

    // Find mapped root joint (hips) for translation scaling & floor clamp.
    let dst_root = dst_rig
        .order
        .iter()
        .copied()
        .find(|&di| dst_to_src[di].is_some())
        .ok_or_else(|| RezeError::invalid("retarget: no mapped root joint"))?;
    let src_root = dst_to_src[dst_root].unwrap();

    let hip_scale = if let Some(s) = opts.hip_scale_override {
        s
    } else {
        let src_h = src_rig.rest_world_pos[src_root][1];
        let dst_h = dst_rig.rest_world_pos[dst_root][1];
        if src_h > 1e-4 && dst_h > 1e-4 {
            (dst_h / src_h).clamp(0.1, 10.0)
        } else {
            1.0
        }
    };

    // Identify foot/toe joints on target skeleton for floor grounding (fallback to all joints).
    let foot_joints: Vec<usize> = dst_skel
        .joints
        .iter()
        .enumerate()
        .filter(|(_, j)| {
            matches!(
                canonical_bone_name(&j.name),
                Some("left_foot" | "right_foot" | "left_toe" | "right_toe")
            )
        })
        .map(|(i, _)| i)
        .collect();
    let ground_joints: Vec<usize> = if foot_joints.is_empty() {
        (0..dst_skel.joints.len()).collect()
    } else {
        foot_joints
    };

    let n_src = src_skel.joints.len();
    let n_dst = dst_skel.joints.len();
    let mut dst_rot_kfs: Vec<Vec<ClipKeyframe>> = vec![Vec::with_capacity(times.len()); n_dst];
    let mut dst_root_trans_kfs: Vec<ClipKeyframe> = Vec::with_capacity(times.len());
    let mut prev_dst_q: Vec<Option<Quat>> = vec![None; n_dst];
    let mut max_floor_lift = 0.0f64;

    let has_root_trans = src_trans_tracks.contains_key(&src_root) || opts.clamp_floor;

    for &t in &times {
        // 1. Evaluate source world rotations at time t.
        let mut src_world_q = vec![Quat::IDENTITY; n_src];
        for &si in &src_rig.order {
            let local_q = match src_rot_tracks.get(&si) {
                Some(tr) => sample_rot_track(tr, t)?,
                None => src_rig.rest_q[si],
            };
            src_world_q[si] = match src_skel.joints[si].parent_index {
                Some(p) => src_world_q[p].mul(local_q).normalize(),
                None => local_q,
            };
        }

        // 2. Compute target world & local rotations using rest-pose compensation.
        let mut dst_world_q = vec![Quat::IDENTITY; n_dst];
        let mut dst_local_q = vec![Quat::IDENTITY; n_dst];
        for &di in &dst_rig.order {
            let parent_wq = match dst_skel.joints[di].parent_index {
                Some(p) => dst_world_q[p],
                None => Quat::IDENTITY,
            };
            if let Some(si) = dst_to_src[di] {
                let src_world_delta = src_world_q[si].mul(src_rig.rest_world_q[si].conj()).normalize();
                let target_wq = src_world_delta.mul(dst_rig.rest_world_q[di]).normalize();
                let mut local_q = parent_wq.conj().mul(target_wq).normalize();
                if let Some(prev) = prev_dst_q[di] {
                    if prev.dot(local_q) < 0.0 {
                        local_q = local_q.neg();
                    }
                }
                prev_dst_q[di] = Some(local_q);
                dst_world_q[di] = target_wq;
                dst_local_q[di] = local_q;
                dst_rot_kfs[di].push(ClipKeyframe {
                    time_s: t,
                    value: local_q.to_vec(),
                });
            } else {
                dst_local_q[di] = dst_rig.rest_q[di];
                dst_world_q[di] = parent_wq.mul(dst_rig.rest_q[di]).normalize();
            }
        }

        // 3. Scaled root hip translation + optional floor grounding clamp.
        if has_root_trans {
            let src_root_t = match src_trans_tracks.get(&src_root) {
                Some(tr) => sample_vec3_track(tr, t)?,
                None => src_rig.rest_t[src_root],
            };
            let mut root_t = [0, 1, 2].map(|k| {
                dst_rig.rest_t[dst_root][k] + (src_root_t[k] - src_rig.rest_t[src_root][k]) * hip_scale
            });

            if opts.clamp_floor {
                let mut dst_world_pos = vec![[0.0; 3]; n_dst];
                for &di in &dst_rig.order {
                    let lt = if di == dst_root { root_t } else { dst_rig.rest_t[di] };
                    if let Some(p) = dst_skel.joints[di].parent_index {
                        let scaled = [
                            lt[0] * dst_rig.rest_s[p][0],
                            lt[1] * dst_rig.rest_s[p][1],
                            lt[2] * dst_rig.rest_s[p][2],
                        ];
                        let rot = dst_world_q[p].rotate_vec(scaled);
                        dst_world_pos[di] = [
                            dst_world_pos[p][0] + rot[0],
                            dst_world_pos[p][1] + rot[1],
                            dst_world_pos[p][2] + rot[2],
                        ];
                    } else {
                        dst_world_pos[di] = lt;
                    }
                }
                let min_y = ground_joints
                    .iter()
                    .map(|&j| dst_world_pos[j][1])
                    .fold(f64::INFINITY, f64::min);
                if min_y < opts.floor_y {
                    let lift = opts.floor_y - min_y;
                    root_t[1] += lift;
                    max_floor_lift = max_floor_lift.max(lift);
                }
            }

            dst_root_trans_kfs.push(ClipKeyframe {
                time_s: t,
                value: vec![root_t[0], root_t[1], root_t[2]],
            });
        }
    }

    let mut tracks = Vec::new();
    if has_root_trans && !dst_root_trans_kfs.is_empty() {
        tracks.push(ClipTrack {
            node_id: dst_skel.joints[dst_root].name.clone(),
            path: ClipPath::Translation,
            interpolation: ClipInterpolation::Linear,
            keyframes: dst_root_trans_kfs,
        });
    }
    for &di in &dst_rig.order {
        if !dst_rot_kfs[di].is_empty() {
            tracks.push(ClipTrack {
                node_id: dst_skel.joints[di].name.clone(),
                path: ClipPath::Rotation,
                interpolation: ClipInterpolation::Linear,
                keyframes: std::mem::take(&mut dst_rot_kfs[di]),
            });
        }
    }

    Ok(RetargetResult {
        clip: ClipDef {
            id: format!("{}_retargeted", src_clip.id),
            handle: ClipId(src_clip.handle.0),
            duration_s: src_clip.duration_s,
            tracks,
        },
        mapped_bones,
        hip_scale,
        max_floor_lift,
    })
}
