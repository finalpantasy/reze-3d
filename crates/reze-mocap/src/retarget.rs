//! Semantic bone mapping, rest-pose delta retargeting, naive baseline, and quantitative metrics.

use crate::clip::{AnimClip, Interpolation, SourceRig, SrtKey, SrtTrack};
use crate::ik::{build_lock_schedule, detect_foot_contacts, solve_two_bone_ik, ContactSegment, FootLockConfig};
use crate::{invalid, quat_arc, quat_slerp_shortest, MocapError};
use glam::{DQuat, DVec3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Side {
    Center,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CanonicalBone {
    Hips,
    Spine,
    Spine1,
    Chest,
    UpperChest,
    Neck,
    Head,
    LeftShoulder,
    LeftUpperArm,
    LeftLowerArm,
    LeftHand,
    RightShoulder,
    RightUpperArm,
    RightLowerArm,
    RightHand,
    LeftUpperLeg,
    LeftLowerLeg,
    LeftFoot,
    LeftToe,
    RightUpperLeg,
    RightLowerLeg,
    RightFoot,
    RightToe,
    FrontLeftUpperLeg,
    FrontLeftLowerLeg,
    FrontLeftFoot,
    FrontLeftToe,
    FrontRightUpperLeg,
    FrontRightLowerLeg,
    FrontRightFoot,
    FrontRightToe,
    BackLeftUpperLeg,
    BackLeftLowerLeg,
    BackLeftFoot,
    BackLeftToe,
    BackRightUpperLeg,
    BackRightLowerLeg,
    BackRightFoot,
    BackRightToe,
}

impl CanonicalBone {
    pub fn leg_chain(side: Side) -> Option<(Self, Self, Self, Self)> {
        match side {
            Side::Left => Some((
                Self::LeftUpperLeg,
                Self::LeftLowerLeg,
                Self::LeftFoot,
                Self::LeftToe,
            )),
            Side::Right => Some((
                Self::RightUpperLeg,
                Self::RightLowerLeg,
                Self::RightFoot,
                Self::RightToe,
            )),
            Side::Center => None,
        }
    }

    pub fn quad_leg_chains() -> [(Self, Self, Self, Self); 4] {
        [
            (Self::FrontLeftUpperLeg, Self::FrontLeftLowerLeg, Self::FrontLeftFoot, Self::FrontLeftToe),
            (Self::FrontRightUpperLeg, Self::FrontRightLowerLeg, Self::FrontRightFoot, Self::FrontRightToe),
            (Self::BackLeftUpperLeg, Self::BackLeftLowerLeg, Self::BackLeftFoot, Self::BackLeftToe),
            (Self::BackRightUpperLeg, Self::BackRightLowerLeg, Self::BackRightFoot, Self::BackRightToe),
        ]
    }
}

/// Forward-kinematics world-space snapshot for one frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FkPose {
    pub positions: Vec<DVec3>,
    pub rotations: Vec<DQuat>,
}

/// Resolved target-to-source bone mapping with detected leg chains.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoneMapping {
    /// Target bone index -> Source bone index.
    pub target_to_source: BTreeMap<usize, usize>,
    /// Target bone index -> canonical role (if recognized).
    pub target_roles: BTreeMap<usize, CanonicalBone>,
    /// Target hips/root bone index.
    pub target_hips: Option<usize>,
    /// Source hips/root bone index.
    pub source_hips: Option<usize>,
    /// Leg-length ratio `target_leg_len / source_leg_len`.
    pub leg_length_ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetargetConfig {
    /// Optional explicit override map: `target_bone_name -> source_bone_name`.
    #[serde(default)]
    pub bone_overrides: BTreeMap<String, String>,
    /// Resample clip uniformly at this rate (Hz). `None` keeps source frame timestamps.
    #[serde(default)]
    pub sample_rate_hz: Option<f64>,
    /// Scale root/hips translation by target/source leg length ratio.
    #[serde(default = "default_true")]
    pub scale_root_translation: bool,
    /// Shift target vertical root height so rest foot sole touches `foot_lock.contact.floor_y`.
    #[serde(default = "default_true")]
    pub normalize_ground_height: bool,
    /// Automatic contact detection, pelvis reach clamp, and 2-bone analytic leg IK.
    #[serde(default)]
    pub foot_lock: FootLockConfig,
}

fn default_true() -> bool {
    true
}

impl Default for RetargetConfig {
    fn default() -> Self {
        Self {
            bone_overrides: BTreeMap::new(),
            sample_rate_hz: None,
            scale_root_translation: true,
            normalize_ground_height: true,
            foot_lock: FootLockConfig::default(),
        }
    }
}

/// Quantitative quality report comparing retargeted motion against constraints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetargetDiagnostics {
    pub frame_count: usize,
    pub mapped_bones: usize,
    pub total_target_bones: usize,
    pub leg_length_ratio: f64,
    pub left_contact_segments: usize,
    pub right_contact_segments: usize,
    pub left_contact_frames: usize,
    pub right_contact_frames: usize,
    /// Worst bone length drift across every frame and non-root bone (millimeters).
    pub max_bone_length_drift_mm: f64,
    /// Cumulative horizontal foot slide during detected stance intervals (millimeters).
    pub stance_foot_slip_total_mm: f64,
    /// Worst single-frame horizontal foot slide during detected stance intervals (millimeters).
    pub stance_foot_slip_max_mm_per_frame: f64,
    /// Worst foot sole penetration below `floor_y` across all frames (millimeters).
    pub floor_penetration_max_mm: f64,
    /// Worst absolute vertical height error `|sole_y - floor_y|` during stance (millimeters).
    pub stance_sole_height_err_max_mm: f64,
    /// Worst single-frame knee flexion angle jump (degrees/frame) — detects knee pops/flips.
    pub knee_angle_max_deg_per_frame: f64,
    /// Maximum vertical pelvis drop applied to satisfy stance leg reach (millimeters).
    pub pelvis_drop_max_mm: f64,
    /// True if all planted frames achieved exact reach without hyperextension clamp.
    pub all_stance_reachable: bool,
}

#[derive(Debug, Clone)]
pub struct RetargetResult {
    pub clip: AnimClip,
    pub mapping: BoneMapping,
    pub left_contacts: Vec<ContactSegment>,
    pub right_contacts: Vec<ContactSegment>,
    pub diagnostics: RetargetDiagnostics,
    pub poses: Vec<FkPose>,
    pub frame_times_s: Vec<f64>,
}

/// Normalizes common rig naming conventions (`mixamorig:`, `Bip01_`, `CC_Base_`, `_l`/`_r`, `.L`/`.R`).
pub fn canonicalize_bone_name(raw: &str) -> Option<CanonicalBone> {
    let mut s = raw.trim().to_string();
    for prefix in [
        "mixamorig:",
        "mixamorig_",
        "mixamorig",
        "ValveBiped.Bip01_",
        "ValveBiped_",
        "CC_Base_",
        "J_Bip_C_",
        "J_Bip_L_",
        "J_Bip_R_",
        "Bip01 ",
        "Bip01_",
        "Bip001 ",
        "Bip001_",
        "DEF-",
        "ORG-",
        "MCH-",
        "Armature_",
        "Armature|",
    ] {
        if let Some(stripped) = strip_prefix_ci(&s, prefix) {
            if prefix == "J_Bip_L_" {
                s = format!("Left_{stripped}");
            } else if prefix == "J_Bip_R_" {
                s = format!("Right_{stripped}");
            } else {
                s = stripped.to_string();
            }
            break;
        }
    }

    let lower = s.to_ascii_lowercase();
    let (side, core) = extract_side(&lower);
    let compact: String = core
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();

    match (side, compact.as_str()) {
        (_, "hips" | "hip" | "pelvis" | "cog" | "roothip" | "hipsjoint") => {
            Some(CanonicalBone::Hips)
        }
        (_, "spine" | "spine0" | "spine01" | "lowerback" | "abdomen" | "waist") => {
            Some(CanonicalBone::Spine)
        }
        (_, "spine1" | "spine02" | "spine2" | "midspine" | "abdomen2") => {
            Some(CanonicalBone::Spine1)
        }
        (_, "chest" | "spine3" | "spine03" | "thorax" | "ribcage" | "torso") => {
            Some(CanonicalBone::Chest)
        }
        (_, "upperchest" | "spine4" | "spine04") => Some(CanonicalBone::UpperChest),
        (_, "neck" | "neck0" | "neck1" | "neck01") => Some(CanonicalBone::Neck),
        (_, "head" | "head0" | "skull" | "cranium") => Some(CanonicalBone::Head),

        (Side::Left, "shoulder" | "clavicle" | "collar") => Some(CanonicalBone::LeftShoulder),
        (Side::Right, "shoulder" | "clavicle" | "collar") => Some(CanonicalBone::RightShoulder),

        (Side::Left, "upperarm" | "arm" | "armupper" | "bicep" | "humerus") => {
            Some(CanonicalBone::LeftUpperArm)
        }
        (Side::Right, "upperarm" | "arm" | "armupper" | "bicep" | "humerus") => {
            Some(CanonicalBone::RightUpperArm)
        }

        (Side::Left, "lowerarm" | "forearm" | "armlower" | "elbow") => {
            Some(CanonicalBone::LeftLowerArm)
        }
        (Side::Right, "lowerarm" | "forearm" | "armlower" | "elbow") => {
            Some(CanonicalBone::RightLowerArm)
        }

        (Side::Left, "hand" | "wrist") => Some(CanonicalBone::LeftHand),
        (Side::Right, "hand" | "wrist") => Some(CanonicalBone::RightHand),

        (Side::Left, "upleg" | "upperleg" | "thigh" | "legupper" | "femur" | "hipleg") => {
            Some(CanonicalBone::LeftUpperLeg)
        }
        (Side::Right, "upleg" | "upperleg" | "thigh" | "legupper" | "femur" | "hipleg") => {
            Some(CanonicalBone::RightUpperLeg)
        }

        (Side::Left, "leg" | "lowerleg" | "shin" | "calf" | "knee" | "leglower" | "tibia") => {
            Some(CanonicalBone::LeftLowerLeg)
        }
        (Side::Right, "leg" | "lowerleg" | "shin" | "calf" | "knee" | "leglower" | "tibia") => {
            Some(CanonicalBone::RightLowerLeg)
        }

        (Side::Left, "foot" | "ankle" | "legfoot") => Some(CanonicalBone::LeftFoot),
        (Side::Right, "foot" | "ankle" | "legfoot") => Some(CanonicalBone::RightFoot),

        (Side::Left, "toe" | "toes" | "toebase" | "ball" | "foottoe" | "toetip" | "legtoes" | "legtoe") => {
            Some(CanonicalBone::LeftToe)
        }
        (Side::Right, "toe" | "toes" | "toebase" | "ball" | "foottoe" | "toetip" | "legtoes" | "legtoe") => {
            Some(CanonicalBone::RightToe)
        }

        // Quadruped front legs (e.g. front_upper_l, fore_thigh_r, fl_upper, frontleg_lower_l).
        (Side::Left, "frontupper" | "frontlegupper" | "frontthigh" | "foreupper" | "forelegupper" | "forethigh" | "flupper" | "flthigh") => {
            Some(CanonicalBone::FrontLeftUpperLeg)
        }
        (Side::Right, "frontupper" | "frontlegupper" | "frontthigh" | "foreupper" | "forelegupper" | "forethigh" | "frupper" | "frthigh") => {
            Some(CanonicalBone::FrontRightUpperLeg)
        }
        (Side::Left, "frontlower" | "frontleglower" | "frontshin" | "forelower" | "foreleglower" | "foreshin" | "fllower" | "flshin") => {
            Some(CanonicalBone::FrontLeftLowerLeg)
        }
        (Side::Right, "frontlower" | "frontleglower" | "frontshin" | "forelower" | "foreleglower" | "foreshin" | "frlower" | "frshin") => {
            Some(CanonicalBone::FrontRightLowerLeg)
        }
        (Side::Left, "frontfoot" | "frontlegfoot" | "frontankle" | "frontpaw" | "forefoot" | "forelegfoot" | "forepaw" | "flfoot" | "flpaw") => {
            Some(CanonicalBone::FrontLeftFoot)
        }
        (Side::Right, "frontfoot" | "frontlegfoot" | "frontankle" | "frontpaw" | "forefoot" | "forelegfoot" | "forepaw" | "frfoot" | "frpaw") => {
            Some(CanonicalBone::FrontRightFoot)
        }
        (Side::Left, "fronttoe" | "fronttoes" | "frontlegtoes" | "foretoe" | "foretoes" | "fltoe" | "fltoes") => {
            Some(CanonicalBone::FrontLeftToe)
        }
        (Side::Right, "fronttoe" | "fronttoes" | "frontlegtoes" | "foretoe" | "foretoes" | "frtoe" | "frtoes") => {
            Some(CanonicalBone::FrontRightToe)
        }

        // Quadruped back/hind legs (e.g. back_upper_l, hind_thigh_r, rear_lower_l).
        (Side::Left, "backupper" | "backlegupper" | "backthigh" | "hindupper" | "hindlegupper" | "hindthigh" | "rearupper" | "rearlegupper" | "rearthigh" | "blupper" | "blthigh") => {
            Some(CanonicalBone::BackLeftUpperLeg)
        }
        (Side::Right, "backupper" | "backlegupper" | "backthigh" | "hindupper" | "hindlegupper" | "hindthigh" | "rearupper" | "rearlegupper" | "rearthigh" | "brupper" | "brthigh") => {
            Some(CanonicalBone::BackRightUpperLeg)
        }
        (Side::Left, "backlower" | "backleglower" | "backshin" | "hindlower" | "hindleglower" | "hindshin" | "rearlower" | "rearleglower" | "rearshin" | "bllower" | "blshin") => {
            Some(CanonicalBone::BackLeftLowerLeg)
        }
        (Side::Right, "backlower" | "backleglower" | "backshin" | "hindlower" | "hindleglower" | "hindshin" | "rearlower" | "rearleglower" | "rearshin" | "brlower" | "brshin") => {
            Some(CanonicalBone::BackRightLowerLeg)
        }
        (Side::Left, "backfoot" | "backlegfoot" | "backankle" | "backpaw" | "hindfoot" | "hindlegfoot" | "hindpaw" | "rearfoot" | "rearlegfoot" | "rearpaw" | "blfoot" | "blpaw") => {
            Some(CanonicalBone::BackLeftFoot)
        }
        (Side::Right, "backfoot" | "backlegfoot" | "backankle" | "backpaw" | "hindfoot" | "hindlegfoot" | "hindpaw" | "rearfoot" | "rearlegfoot" | "rearpaw" | "brfoot" | "brpaw") => {
            Some(CanonicalBone::BackRightFoot)
        }
        (Side::Left, "backtoe" | "backtoes" | "backlegtoes" | "hindtoe" | "hindtoes" | "reartoe" | "reartoes" | "bltoe" | "bltoes") => {
            Some(CanonicalBone::BackLeftToe)
        }
        (Side::Right, "backtoe" | "backtoes" | "backlegtoes" | "hindtoe" | "hindtoes" | "reartoe" | "reartoes" | "brtoe" | "brtoes") => {
            Some(CanonicalBone::BackRightToe)
        }
        _ => None,
    }
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len())
        .filter(|h| h.eq_ignore_ascii_case(prefix))
        .map(|_| &s[prefix.len()..])
}

fn extract_side(lower: &str) -> (Side, String) {
    for suf in ["_left", ".left", "-left", " left"] {
        if let Some(c) = lower.strip_suffix(suf) {
            return (Side::Left, c.to_string());
        }
    }
    for suf in ["_right", ".right", "-right", " right"] {
        if let Some(c) = lower.strip_suffix(suf) {
            return (Side::Right, c.to_string());
        }
    }
    for suf in ["_l", ".l", "-l", " l"] {
        if let Some(c) = lower.strip_suffix(suf) {
            return (Side::Left, c.to_string());
        }
    }
    for suf in ["_r", ".r", "-r", " r"] {
        if let Some(c) = lower.strip_suffix(suf) {
            return (Side::Right, c.to_string());
        }
    }
    for pre in ["left_", "left.", "left-", "left ", "left"] {
        if let Some(c) = lower.strip_prefix(pre) {
            if !c.is_empty() {
                return (Side::Left, c.to_string());
            }
        }
    }
    for pre in ["right_", "right.", "right-", "right ", "right"] {
        if let Some(c) = lower.strip_prefix(pre) {
            if !c.is_empty() {
                return (Side::Right, c.to_string());
            }
        }
    }
    for pre in ["l_", "l.", "l-"] {
        if let Some(c) = lower.strip_prefix(pre) {
            return (Side::Left, c.to_string());
        }
    }
    for pre in ["r_", "r.", "r-"] {
        if let Some(c) = lower.strip_prefix(pre) {
            return (Side::Right, c.to_string());
        }
    }
    (Side::Center, lower.to_string())
}

/// Maps source bones onto target bones using explicit overrides, canonical semantics, and exact names.
pub fn auto_map_bones(
    src: &SourceRig,
    tgt: &SourceRig,
    overrides: &BTreeMap<String, String>,
) -> Result<BoneMapping, MocapError> {
    src.validate()?;
    tgt.validate()?;

    let mut target_to_source = BTreeMap::new();
    let mut used_src = BTreeSet::new();

    let mut src_roles: BTreeMap<CanonicalBone, usize> = BTreeMap::new();
    for (i, b) in src.bones.iter().enumerate() {
        if let Some(role) = canonicalize_bone_name(&b.name) {
            src_roles.entry(role).or_insert(i);
        }
    }
    let mut target_roles: BTreeMap<usize, CanonicalBone> = BTreeMap::new();
    for (i, b) in tgt.bones.iter().enumerate() {
        if let Some(role) = canonicalize_bone_name(&b.name) {
            target_roles.insert(i, role);
        }
    }

    // 1. Explicit overrides take highest priority.
    for (tgt_name, src_name) in overrides {
        let ti = tgt
            .bone_index(tgt_name)
            .ok_or_else(|| invalid(format!("override target bone '{tgt_name}' not found")))?;
        let si = src
            .bone_index(src_name)
            .ok_or_else(|| invalid(format!("override source bone '{src_name}' not found")))?;
        target_to_source.insert(ti, si);
        used_src.insert(si);
    }

    // 2. Exact case-insensitive name matches.
    for (ti, tb) in tgt.bones.iter().enumerate() {
        if target_to_source.contains_key(&ti) {
            continue;
        }
        if let Some((si, _)) = src
            .bones
            .iter()
            .enumerate()
            .find(|(si, sb)| !used_src.contains(si) && sb.name.eq_ignore_ascii_case(&tb.name))
        {
            target_to_source.insert(ti, si);
            used_src.insert(si);
        }
    }

    // 3. Semantic canonical role matching.
    for (ti, role) in &target_roles {
        if target_to_source.contains_key(ti) {
            continue;
        }
        if let Some(&si) = src_roles.get(role) {
            if !used_src.contains(&si) {
                target_to_source.insert(*ti, si);
                used_src.insert(si);
            }
        }
    }

    // Fallback spine aliasing (e.g., source has Spine+Chest, target has Spine+Spine1+Chest).
    let find_role_target = |r: CanonicalBone| target_roles.iter().find(|(_, v)| **v == r).map(|(k, _)| *k);
    let target_hips = find_role_target(CanonicalBone::Hips)
        .or_else(|| Some(0));
    let source_hips = src_roles
        .get(&CanonicalBone::Hips)
        .copied()
        .or_else(|| Some(0));

    let src_leg_len = average_leg_length(src, &src_roles);
    let tgt_role_map: BTreeMap<CanonicalBone, usize> = target_roles
        .iter()
        .map(|(&ti, &r)| (r, ti))
        .collect();
    let tgt_leg_len = average_leg_length(tgt, &tgt_role_map);
    let leg_length_ratio = match (src_leg_len, tgt_leg_len) {
        (Some(s), Some(t)) if s > 1e-4 && t > 1e-4 => t / s,
        _ => {
            // Fall back to overall rest vertical height ratio.
            let sh = rig_rest_height(src);
            let th = rig_rest_height(tgt);
            if sh > 1e-4 && th > 1e-4 { th / sh } else { 1.0 }
        }
    };

    Ok(BoneMapping {
        target_to_source,
        target_roles,
        target_hips,
        source_hips,
        leg_length_ratio,
    })
}

fn average_leg_length(rig: &SourceRig, roles: &BTreeMap<CanonicalBone, usize>) -> Option<f64> {
    let (w_pos, _) = rig.rest_world_transforms();
    let mut sum = 0.0;
    let mut count = 0usize;
    let all = [
        CanonicalBone::leg_chain(Side::Left),
        CanonicalBone::leg_chain(Side::Right),
    ]
    .into_iter()
    .flatten()
    .chain(CanonicalBone::quad_leg_chains());
    for (thigh, shin, foot, _) in all {
        if let (Some(&u), Some(&l), Some(&f)) = (roles.get(&thigh), roles.get(&shin), roles.get(&foot))
        {
            let len = w_pos[u].distance(w_pos[l]) + w_pos[l].distance(w_pos[f]);
            if len > 1e-4 {
                sum += len;
                count += 1;
            }
        }
    }
    if count > 0 { Some(sum / count as f64) } else { None }
}

fn rig_rest_height(rig: &SourceRig) -> f64 {
    let (w_pos, _) = rig.rest_world_transforms();
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in &w_pos {
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    (max_y - min_y).max(0.0)
}

/// Computes exact forward kinematics using local translations and local rotations.
pub fn compute_fk(rig: &SourceRig, local_t: &[DVec3], local_q: &[DQuat]) -> FkPose {
    let n = rig.bones.len();
    let mut positions = vec![DVec3::ZERO; n];
    let mut rotations = vec![DQuat::IDENTITY; n];
    for i in rig.topo_order() {
        let lt = local_t[i];
        let lq = local_q[i].normalize();
        if let Some(p) = rig.bones[i].parent_index {
            positions[i] = positions[p] + rotations[p] * lt;
            rotations[i] = (rotations[p] * lq).normalize();
        } else {
            positions[i] = lt;
            rotations[i] = lq;
        }
    }
    FkPose {
        positions,
        rotations,
    }
}

/// Full `reze-mocap` retargeting with rest-pose delta correction, leg-length root scaling,
/// exact bone-length preservation, hysteresis foot contact locking, pelvis drop, and 2-bone IK.
pub fn retarget_clip(
    src_rig: &SourceRig,
    src_clip: &AnimClip,
    tgt_rig: &SourceRig,
    cfg: &RetargetConfig,
) -> Result<RetargetResult, MocapError> {
    src_clip.validate()?;
    let mapping = auto_map_bones(src_rig, tgt_rig, &cfg.bone_overrides)?;
    let frame_times_s = collect_frame_times(src_clip, cfg.sample_rate_hz)?;
    let f_count = frame_times_s.len();

    let (src_rest_pos, src_rest_rot) = src_rig.rest_world_transforms();
    let (tgt_rest_pos, tgt_rest_rot) = tgt_rig.rest_world_transforms();
    let tgt_topo = tgt_rig.topo_order();

    let tgt_role_idx: BTreeMap<CanonicalBone, usize> = mapping
        .target_roles
        .iter()
        .map(|(&ti, &r)| (r, ti))
        .collect();

    let sole_drop_l = derive_sole_drop(tgt_rig, &tgt_rest_pos, &tgt_role_idx, Side::Left, cfg.foot_lock.sole_offset_y);
    let sole_drop_r = derive_sole_drop(tgt_rig, &tgt_rest_pos, &tgt_role_idx, Side::Right, cfg.foot_lock.sole_offset_y);
    let sole_drop_avg = 0.5 * (sole_drop_l + sole_drop_r);
    let active_chains = resolve_all_leg_chains(tgt_rig, &tgt_rest_pos, &tgt_role_idx, cfg.foot_lock.sole_offset_y);

    // Optional ground offset so target rest pose places soles on `floor_y`.
    let rest_ground_shift_y = if cfg.normalize_ground_height {
        let floor_y = cfg.foot_lock.contact.floor_y;
        let mut lowest_sole = f64::INFINITY;
        for c in &active_chains {
            lowest_sole = lowest_sole.min(tgt_rest_pos[c.chain.ankle].y - c.sole_drop);
        }
        if lowest_sole.is_finite() {
            floor_y - lowest_sole
        } else {
            0.0
        }
    } else {
        0.0
    };

    // Pass 1: Rest-pose-delta FK retargeting with scaled root displacement & constant bone lengths.
    let mut local_t_frames: Vec<Vec<DVec3>> = Vec::with_capacity(f_count);
    let mut local_q_frames: Vec<Vec<DQuat>> = Vec::with_capacity(f_count);
    let mut fk_frames: Vec<FkPose> = Vec::with_capacity(f_count);

    let src_hips = mapping.source_hips;
    let tgt_hips = mapping.target_hips;
    let src_hips_rest_w = src_hips.map(|i| src_rest_pos[i]).unwrap_or(DVec3::ZERO);
    let root_scale = if cfg.scale_root_translation {
        mapping.leg_length_ratio
    } else {
        1.0
    };

    // Precompute source bone lookup by name for fast sampling.
    let src_track_by_bone: Vec<Option<usize>> = src_rig
        .bones
        .iter()
        .map(|b| src_clip.tracks.iter().position(|t| t.bone == b.name))
        .collect();

    for &t in &frame_times_s {
        // Sample source local SRT.
        let mut src_lt = Vec::with_capacity(src_rig.bones.len());
        let mut src_lq = Vec::with_capacity(src_rig.bones.len());
        for (si, sb) in src_rig.bones.iter().enumerate() {
            if let Some(ti) = src_track_by_bone[si] {
                let pose = src_clip.tracks[ti].sample_with_default(t, sb.rest_translation, sb.rest_rotation);
                src_lt.push(pose.t_vec());
                src_lq.push(pose.q_quat());
            } else {
                src_lt.push(sb.rest_pos());
                src_lq.push(sb.rest_quat());
            }
        }
        let src_fk = compute_fk(src_rig, &src_lt, &src_lq);

        // Compute target local transforms (exact rest lengths on all non-root bones!).
        let mut tgt_lt: Vec<DVec3> = tgt_rig.bones.iter().map(|b| b.rest_pos()).collect();
        let mut tgt_lq: Vec<DQuat> = tgt_rig.bones.iter().map(|b| b.rest_quat()).collect();
        let mut tgt_wp = vec![DVec3::ZERO; tgt_rig.bones.len()];
        let mut tgt_wq = vec![DQuat::IDENTITY; tgt_rig.bones.len()];

        for &ti in &tgt_topo {
            let tb = &tgt_rig.bones[ti];
            let parent_wq = tb.parent_index.map(|p| tgt_wq[p]).unwrap_or(DQuat::IDENTITY);
            let parent_wp = tb.parent_index.map(|p| tgt_wp[p]).unwrap_or(DVec3::ZERO);

            if Some(ti) == tgt_hips {
                if let Some(si) = src_hips {
                    let src_disp = src_fk.positions[si] - src_hips_rest_w;
                    let target_hips_w = tgt_rest_pos[ti]
                        + src_disp * root_scale
                        + DVec3::new(0.0, rest_ground_shift_y, 0.0);
                    tgt_lt[ti] = parent_wq.inverse() * (target_hips_w - parent_wp);
                } else {
                    tgt_lt[ti] = tb.rest_pos() + DVec3::new(0.0, rest_ground_shift_y, 0.0);
                }
            } else if tb.parent_index.is_none() {
                tgt_lt[ti] = tb.rest_pos() + DVec3::new(0.0, rest_ground_shift_y, 0.0);
            } else {
                // Strictly constant rest bone offset -> zero stretching/shrinking.
                tgt_lt[ti] = tb.rest_pos();
            }

            let target_wq = if let Some(&si) = mapping.target_to_source.get(&ti) {
                // World-space rest-frame delta correction: handles T-pose <-> A-pose & differing axes!
                let q_delta_world = (src_fk.rotations[si] * src_rest_rot[si].inverse()).normalize();
                (q_delta_world * tgt_rest_rot[ti]).normalize()
            } else {
                // Unmapped intermediate bone preserves its rest orientation relative to parent.
                (parent_wq * tb.rest_quat()).normalize()
            };

            tgt_lq[ti] = (parent_wq.inverse() * target_wq).normalize();
            tgt_wq[ti] = target_wq;
            tgt_wp[ti] = parent_wp + parent_wq * tgt_lt[ti];
        }

        local_t_frames.push(tgt_lt);
        local_q_frames.push(tgt_lq);
        fk_frames.push(FkPose {
            positions: tgt_wp,
            rotations: tgt_wq,
        });
    }

    // Pass 2: Foot contact detection + optional pelvis reach clamp + 2-bone analytic IK + ankle lock.
    let left_chain = resolve_leg_chain(&tgt_role_idx, Side::Left);
    let right_chain = resolve_leg_chain(&tgt_role_idx, Side::Right);

    let mut left_contacts = Vec::new();
    let mut right_contacts = Vec::new();
    let mut all_chain_contacts: Vec<Vec<ContactSegment>> = vec![Vec::new(); active_chains.len()];
    let mut pelvis_drop_max_m = 0.0_f64;
    let mut all_stance_reachable = true;

    if cfg.foot_lock.enabled && !active_chains.is_empty() {
        // Compute adaptive contact heights relative to leg size so short/tall rigs behave equally well.
        let mut contact_cfg = cfg.foot_lock.contact;
        let first_leg = active_chains[0].chain;
        let leg_len = tgt_rest_pos[first_leg.hip].distance(tgt_rest_pos[first_leg.knee])
            + tgt_rest_pos[first_leg.knee].distance(tgt_rest_pos[first_leg.ankle]);
        let scale = (leg_len / 0.90).clamp(0.4, 2.5);
        contact_cfg.touch_height_m *= scale;
        contact_cfg.release_height_m *= scale;
        contact_cfg.lock_speed_mps *= scale;
        contact_cfg.unlock_speed_mps *= scale;

        for (ci, spec) in active_chains.iter().enumerate() {
            let ankles: Vec<DVec3> = fk_frames.iter().map(|fk| fk.positions[spec.chain.ankle]).collect();
            let segs = detect_foot_contacts(&ankles, &frame_times_s, spec.sole_drop, contact_cfg);
            if spec.side == Side::Left {
                left_contacts.extend_from_slice(&segs);
            } else if spec.side == Side::Right {
                right_contacts.extend_from_slice(&segs);
            }
            all_chain_contacts[ci] = segs;
        }

        let scheds: Vec<Vec<(f64, Option<DVec3>)>> = all_chain_contacts
            .iter()
            .map(|segs| build_lock_schedule(f_count, segs, contact_cfg.ease_frames))
            .collect();

        // Estimate forward knee pole from target rest pose (or +Z default).
        let default_pole_fwd = estimate_forward_axis(
            tgt_rig,
            &tgt_rest_pos,
            active_chains.iter().find(|s| s.side == Side::Left).map(|s| s.chain),
            active_chains.iter().find(|s| s.side == Side::Right).map(|s| s.chain),
        );
        let mut prev_poles = vec![default_pole_fwd; active_chains.len()];

        for f in 0..f_count {
            let raw_fk = fk_frames[f].clone();

            // Optional pelvis drop so double/quad-stance locked anchors stay strictly within leg reach.
            let mut pelvis_drop_y = 0.0_f64;
            if cfg.foot_lock.allow_pelvis_drop {
                for (ci, spec) in active_chains.iter().enumerate() {
                    let (w, anchor_opt) = scheds[ci][f];
                    let Some(anchor) = anchor_opt else { continue };
                    if w <= 0.0 {
                        continue;
                    }
                    let chain = spec.chain;
                    let l1 = tgt_rest_pos[chain.hip].distance(tgt_rest_pos[chain.knee]);
                    let l2 = tgt_rest_pos[chain.knee].distance(tgt_rest_pos[chain.ankle]);
                    let max_reach = (l1 + l2) * 0.998;
                    let goal = raw_fk.positions[chain.ankle].lerp(anchor, w);
                    let hip = raw_fk.positions[chain.hip];
                    let dx = hip.x - goal.x;
                    let dz = hip.z - goal.z;
                    let h2 = dx * dx + dz * dz;
                    if h2 < max_reach * max_reach {
                        let max_dy = (max_reach * max_reach - h2).sqrt();
                        let cur_dy = hip.y - goal.y;
                        if cur_dy > max_dy {
                            pelvis_drop_y = pelvis_drop_y.max(cur_dy - max_dy);
                        }
                    } else if hip.y > goal.y {
                        pelvis_drop_y = pelvis_drop_y.max(hip.y - goal.y);
                    }
                }
            }

            if pelvis_drop_y > 0.0 {
                if let Some(hips_i) = tgt_hips {
                    let parent_wq = tgt_rig.bones[hips_i]
                        .parent_index
                        .map(|p| raw_fk.rotations[p])
                        .unwrap_or(DQuat::IDENTITY);
                    local_t_frames[f][hips_i] += parent_wq.inverse() * DVec3::new(0.0, -pelvis_drop_y, 0.0);
                    pelvis_drop_max_m = pelvis_drop_max_m.max(pelvis_drop_y);
                }
            }

            // Re-run FK after pelvis drop.
            let mut fk = compute_fk(tgt_rig, &local_t_frames[f], &local_q_frames[f]);

            // Solve every active leg (biped 2 legs or quadruped 4 legs) with exact law-of-cosines 2-bone IK.
            for (ci, spec) in active_chains.iter().enumerate() {
                let chain = spec.chain;
                let (w, anchor_opt) = scheds[ci][f];
                let prev_pole = &mut prev_poles[ci];
                let sole_drop = spec.sole_drop;

                let hip = fk.positions[chain.hip];
                let raw_knee = fk.positions[chain.knee];
                let raw_ankle = fk.positions[chain.ankle];
                let raw_dir = (raw_ankle - hip).normalize_or_zero();
                let bend_vec = raw_knee - hip;
                let perp = bend_vec - raw_dir * bend_vec.dot(raw_dir);
                let pole_hint = if perp.length() > 0.015 {
                    let p = perp.normalize();
                    *prev_pole = p;
                    p
                } else {
                    *prev_pole
                };

                // Clamp non-stance foot sole so swing arc never dips below `floor_y`.
                let mut goal_ankle = if let Some(anchor) = anchor_opt {
                    raw_ankle.lerp(anchor, w)
                } else {
                    raw_ankle
                };
                let min_ankle_y = cfg.foot_lock.contact.floor_y + sole_drop;
                if goal_ankle.y < min_ankle_y {
                    goal_ankle.y = min_ankle_y;
                }

                let need_ik = (w > 0.0) || (raw_ankle.y < min_ankle_y);
                if !need_ik {
                    continue;
                }

                let l1 = tgt_rest_pos[chain.hip].distance(tgt_rest_pos[chain.knee]);
                let l2 = tgt_rest_pos[chain.knee].distance(tgt_rest_pos[chain.ankle]);
                let ik = solve_two_bone_ik(hip, l1, l2, goal_ankle, pole_hint, default_pole_fwd);
                if w >= 0.999 && !ik.reached {
                    all_stance_reachable = false;
                }

                // Apply minimal rotation delta onto raw world rotations to preserve limb twist!
                let cur_upper_dir = (fk.positions[chain.knee] - hip).normalize_or_zero();
                let q_hip_delta = quat_arc(cur_upper_dir, ik.upper_dir, pole_hint);
                let new_hip_wq = (q_hip_delta * fk.rotations[chain.hip]).normalize();
                let hip_parent_wq = tgt_rig.bones[chain.hip]
                    .parent_index
                    .map(|p| fk.rotations[p])
                    .unwrap_or(DQuat::IDENTITY);
                local_q_frames[f][chain.hip] = (hip_parent_wq.inverse() * new_hip_wq).normalize();

                // Carry thigh delta down to knee before applying exact shin delta.
                let carried_shin_dir = (q_hip_delta * (fk.positions[chain.ankle] - fk.positions[chain.knee])).normalize_or_zero();
                let carried_knee_wq = (q_hip_delta * fk.rotations[chain.knee]).normalize();
                let q_knee_delta = quat_arc(carried_shin_dir, ik.lower_dir, pole_hint);
                let new_knee_wq = (q_knee_delta * carried_knee_wq).normalize();
                local_q_frames[f][chain.knee] = (new_hip_wq.inverse() * new_knee_wq).normalize();

                // Lock ankle flat on floor plane during stance (blended by weight `w`).
                if cfg.foot_lock.lock_ankle_flat && w > 0.0 {
                    let raw_foot_wq = raw_fk.rotations[chain.ankle];
                    let flat_foot_wq = align_foot_flat(raw_foot_wq, tgt_rest_rot[chain.ankle]);
                    let target_foot_wq = quat_slerp_shortest(raw_foot_wq, flat_foot_wq, w);
                    local_q_frames[f][chain.ankle] = (new_knee_wq.inverse() * target_foot_wq).normalize();
                } else {
                    local_q_frames[f][chain.ankle] = (new_knee_wq.inverse() * raw_fk.rotations[chain.ankle]).normalize();
                }

                // Update FK snapshot for this leg & subsequent checks.
                fk = compute_fk(tgt_rig, &local_t_frames[f], &local_q_frames[f]);
            }

            fk_frames[f] = fk;
        }
    }

    let clip = build_clip_from_frames(
        &format!("{}_retarget", src_clip.name),
        tgt_rig,
        &frame_times_s,
        &local_t_frames,
        &local_q_frames,
    )?;

    let diagnostics = if left_chain.is_none() && right_chain.is_none() && !active_chains.is_empty() {
        evaluate_metrics_multi(
            tgt_rig,
            &fk_frames,
            &active_chains,
            &all_chain_contacts,
            cfg.foot_lock.contact.floor_y,
            mapping.target_to_source.len(),
            mapping.leg_length_ratio,
            pelvis_drop_max_m,
            all_stance_reachable,
        )
    } else {
        evaluate_metrics(
            tgt_rig,
            &fk_frames,
            &frame_times_s,
            left_chain,
            right_chain,
            &left_contacts,
            &right_contacts,
            sole_drop_avg,
            sole_drop_l,
            sole_drop_r,
            cfg.foot_lock.contact.floor_y,
            mapping.target_to_source.len(),
            mapping.leg_length_ratio,
            pelvis_drop_max_m,
            all_stance_reachable,
        )
    };

    Ok(RetargetResult {
        clip,
        mapping,
        left_contacts,
        right_contacts,
        diagnostics,
        poses: fk_frames,
        frame_times_s,
    })
}

/// Naive baseline retargeting for apples-to-apples benchmarking:
/// copies source local rotations directly (NO rest-pose delta), NO leg-length root scaling,
/// NO ground normalization, NO foot contact locking, and NO 2-bone IK.
pub fn retarget_clip_naive(
    src_rig: &SourceRig,
    src_clip: &AnimClip,
    tgt_rig: &SourceRig,
    cfg: &RetargetConfig,
) -> Result<RetargetResult, MocapError> {
    src_clip.validate()?;
    let mapping = auto_map_bones(src_rig, tgt_rig, &cfg.bone_overrides)?;
    let frame_times_s = collect_frame_times(src_clip, cfg.sample_rate_hz)?;
    let (tgt_rest_pos, _) = tgt_rig.rest_world_transforms();
    let tgt_role_idx: BTreeMap<CanonicalBone, usize> = mapping
        .target_roles
        .iter()
        .map(|(&ti, &r)| (r, ti))
        .collect();
    let sole_drop_l = derive_sole_drop(tgt_rig, &tgt_rest_pos, &tgt_role_idx, Side::Left, cfg.foot_lock.sole_offset_y);
    let sole_drop_r = derive_sole_drop(tgt_rig, &tgt_rest_pos, &tgt_role_idx, Side::Right, cfg.foot_lock.sole_offset_y);
    let sole_drop_avg = 0.5 * (sole_drop_l + sole_drop_r);
    let left_chain = resolve_leg_chain(&tgt_role_idx, Side::Left);
    let right_chain = resolve_leg_chain(&tgt_role_idx, Side::Right);

    let src_track_by_bone: Vec<Option<usize>> = src_rig
        .bones
        .iter()
        .map(|b| src_clip.tracks.iter().position(|t| t.bone == b.name))
        .collect();

    let mut local_t_frames = Vec::with_capacity(frame_times_s.len());
    let mut local_q_frames = Vec::with_capacity(frame_times_s.len());
    let mut fk_frames = Vec::with_capacity(frame_times_s.len());

    for &t in &frame_times_s {
        let mut tgt_lt: Vec<DVec3> = tgt_rig.bones.iter().map(|b| b.rest_pos()).collect();
        let mut tgt_lq: Vec<DQuat> = tgt_rig.bones.iter().map(|b| b.rest_quat()).collect();

        for (&ti, &si) in &mapping.target_to_source {
            let sb = &src_rig.bones[si];
            let pose = if let Some(track_i) = src_track_by_bone[si] {
                src_clip.tracks[track_i].sample_with_default(t, sb.rest_translation, sb.rest_rotation)
            } else {
                crate::clip::SrtPose {
                    translation: sb.rest_translation,
                    rotation: sb.rest_rotation,
                    scale: sb.rest_scale,
                }
            };
            // Naive copy: direct local rotation, NO rest-pose delta.
            tgt_lq[ti] = pose.q_quat();
            // Naive root copy: raw unscaled source translation.
            if Some(ti) == mapping.target_hips {
                tgt_lt[ti] = pose.t_vec();
            }
        }
        let fk = compute_fk(tgt_rig, &tgt_lt, &tgt_lq);
        local_t_frames.push(tgt_lt);
        local_q_frames.push(tgt_lq);
        fk_frames.push(fk);
    }

    // Evaluate slip against the true stance intervals (from full retargeting or floor-proximity).
    let mut contact_cfg = cfg.foot_lock.contact;
    if let Some(leg) = left_chain.or(right_chain) {
        let leg_len = tgt_rest_pos[leg.hip].distance(tgt_rest_pos[leg.knee])
            + tgt_rest_pos[leg.knee].distance(tgt_rest_pos[leg.ankle]);
        let scale = (leg_len / 0.90).clamp(0.4, 2.5);
        contact_cfg.touch_height_m *= scale;
        contact_cfg.release_height_m *= scale;
        contact_cfg.lock_speed_mps *= scale;
        contact_cfg.unlock_speed_mps *= scale;
    }
    let left_contacts = left_chain
        .map(|lc| {
            let a: Vec<DVec3> = fk_frames.iter().map(|fk| fk.positions[lc.ankle]).collect();
            detect_foot_contacts(&a, &frame_times_s, sole_drop_l, contact_cfg)
        })
        .unwrap_or_default();
    let right_contacts = right_chain
        .map(|rc| {
            let a: Vec<DVec3> = fk_frames.iter().map(|fk| fk.positions[rc.ankle]).collect();
            detect_foot_contacts(&a, &frame_times_s, sole_drop_r, contact_cfg)
        })
        .unwrap_or_default();

    let clip = build_clip_from_frames(
        &format!("{}_naive", src_clip.name),
        tgt_rig,
        &frame_times_s,
        &local_t_frames,
        &local_q_frames,
    )?;
    let diagnostics = evaluate_metrics(
        tgt_rig,
        &fk_frames,
        &frame_times_s,
        left_chain,
        right_chain,
        &left_contacts,
        &right_contacts,
        sole_drop_avg,
        sole_drop_l,
        sole_drop_r,
        cfg.foot_lock.contact.floor_y,
        mapping.target_to_source.len(),
        mapping.leg_length_ratio,
        0.0,
        false,
    );

    Ok(RetargetResult {
        clip,
        mapping,
        left_contacts,
        right_contacts,
        diagnostics,
        poses: fk_frames,
        frame_times_s,
    })
}

/// Evaluates slip, floor penetration, bone-length drift, and knee continuity against provided contacts.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_against_contacts(
    tgt_rig: &SourceRig,
    fk_frames: &[FkPose],
    frame_times_s: &[f64],
    left_contacts: &[ContactSegment],
    right_contacts: &[ContactSegment],
    floor_y: f64,
    sole_offset_y: Option<f64>,
    mapped_bones: usize,
    leg_length_ratio: f64,
) -> RetargetDiagnostics {
    let (rest_pos, _) = tgt_rig.rest_world_transforms();
    let mut roles = BTreeMap::new();
    for (i, b) in tgt_rig.bones.iter().enumerate() {
        if let Some(r) = canonicalize_bone_name(&b.name) {
            roles.insert(r, i);
        }
    }
    let dl = derive_sole_drop(tgt_rig, &rest_pos, &roles, Side::Left, sole_offset_y);
    let dr = derive_sole_drop(tgt_rig, &rest_pos, &roles, Side::Right, sole_offset_y);
    evaluate_metrics(
        tgt_rig,
        fk_frames,
        frame_times_s,
        resolve_leg_chain(&roles, Side::Left),
        resolve_leg_chain(&roles, Side::Right),
        left_contacts,
        right_contacts,
        0.5 * (dl + dr),
        dl,
        dr,
        floor_y,
        mapped_bones,
        leg_length_ratio,
        0.0,
        true,
    )
}

#[derive(Clone, Copy)]
struct LegChain {
    hip: usize,
    knee: usize,
    ankle: usize,
}

#[derive(Clone, Copy)]
struct ActiveLegSpec {
    chain: LegChain,
    side: Side,
    sole_drop: f64,
}

fn resolve_all_leg_chains(
    rig: &SourceRig,
    rest_pos: &[DVec3],
    roles: &BTreeMap<CanonicalBone, usize>,
    override_drop: Option<f64>,
) -> Vec<ActiveLegSpec> {
    let mut out = Vec::new();
    let drop_of = |foot_i: usize, toe_opt: Option<usize>| -> f64 {
        if let Some(d) = override_drop {
            return d.max(0.0);
        }
        if let Some(ti) = toe_opt {
            return (rest_pos[foot_i].y - rest_pos[ti].y).max(0.0);
        }
        if let Some(end) = rig.bones[foot_i].end_offset {
            return (-end[1]).max(0.0);
        }
        0.0
    };
    for side in [Side::Left, Side::Right] {
        if let Some((u, l, f, t)) = CanonicalBone::leg_chain(side) {
            if let (Some(&hip), Some(&knee), Some(&ankle)) = (roles.get(&u), roles.get(&l), roles.get(&f)) {
                out.push(ActiveLegSpec {
                    chain: LegChain { hip, knee, ankle },
                    side,
                    sole_drop: drop_of(ankle, roles.get(&t).copied()),
                });
            }
        }
    }
    if out.is_empty() {
        for (idx, (u, l, f, t)) in CanonicalBone::quad_leg_chains().into_iter().enumerate() {
            if let (Some(&hip), Some(&knee), Some(&ankle)) = (roles.get(&u), roles.get(&l), roles.get(&f)) {
                let side = if idx % 2 == 0 { Side::Left } else { Side::Right };
                out.push(ActiveLegSpec {
                    chain: LegChain { hip, knee, ankle },
                    side,
                    sole_drop: drop_of(ankle, roles.get(&t).copied()),
                });
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn evaluate_metrics_multi(
    tgt_rig: &SourceRig,
    fk_frames: &[FkPose],
    chains: &[ActiveLegSpec],
    contacts: &[Vec<ContactSegment>],
    floor_y: f64,
    mapped_bones: usize,
    leg_length_ratio: f64,
    pelvis_drop_max_m: f64,
    all_stance_reachable: bool,
) -> RetargetDiagnostics {
    let mut max_bone_length_drift_m = 0.0_f64;
    for fk in fk_frames {
        for (i, b) in tgt_rig.bones.iter().enumerate() {
            let Some(p) = b.parent_index else { continue };
            let rest_len = b.rest_pos().length();
            let cur_len = fk.positions[i].distance(fk.positions[p]);
            max_bone_length_drift_m = max_bone_length_drift_m.max((cur_len - rest_len).abs());
        }
    }
    let mut slip_total_m = 0.0_f64;
    let mut slip_max_m = 0.0_f64;
    let mut left_segs = 0usize;
    let mut right_segs = 0usize;
    let mut left_frames = 0usize;
    let mut right_frames = 0usize;
    let mut floor_pen_max_m = 0.0_f64;
    let mut stance_height_err_max_m = 0.0_f64;
    let mut max_knee_delta_deg = 0.0_f64;
    for (spec, segs) in chains.iter().zip(contacts) {
        if spec.side == Side::Left {
            left_segs += segs.len();
        } else {
            right_segs += segs.len();
        }
        for seg in segs {
            let s = seg.start_frame.min(fk_frames.len());
            let e = seg.end_frame.min(fk_frames.len().saturating_sub(1));
            if e < s {
                continue;
            }
            if spec.side == Side::Left {
                left_frames += e - s + 1;
            } else {
                right_frames += e - s + 1;
            }
            for f in s..e {
                let p0 = fk_frames[f].positions[spec.chain.ankle];
                let p1 = fk_frames[f + 1].positions[spec.chain.ankle];
                let d = ((p1.x - p0.x).powi(2) + (p1.z - p0.z).powi(2)).sqrt();
                slip_total_m += d;
                slip_max_m = slip_max_m.max(d);
            }
            for f in s..=e {
                let sole_y = fk_frames[f].positions[spec.chain.ankle].y - spec.sole_drop;
                stance_height_err_max_m = stance_height_err_max_m.max((sole_y - floor_y).abs());
            }
        }
        let mut prev_deg: Option<f64> = None;
        for fk in fk_frames {
            let sole_y = fk.positions[spec.chain.ankle].y - spec.sole_drop;
            if sole_y < floor_y {
                floor_pen_max_m = floor_pen_max_m.max(floor_y - sole_y);
            }
            let u = (fk.positions[spec.chain.knee] - fk.positions[spec.chain.hip]).normalize_or_zero();
            let l = (fk.positions[spec.chain.ankle] - fk.positions[spec.chain.knee]).normalize_or_zero();
            let deg = u.dot(l).clamp(-1.0, 1.0).acos().to_degrees();
            if let Some(p) = prev_deg {
                max_knee_delta_deg = max_knee_delta_deg.max((deg - p).abs());
            }
            prev_deg = Some(deg);
        }
    }
    RetargetDiagnostics {
        frame_count: fk_frames.len(),
        mapped_bones,
        total_target_bones: tgt_rig.bones.len(),
        leg_length_ratio,
        left_contact_segments: left_segs,
        right_contact_segments: right_segs,
        left_contact_frames: left_frames,
        right_contact_frames: right_frames,
        max_bone_length_drift_mm: max_bone_length_drift_m * 1000.0,
        stance_foot_slip_total_mm: slip_total_m * 1000.0,
        stance_foot_slip_max_mm_per_frame: slip_max_m * 1000.0,
        floor_penetration_max_mm: floor_pen_max_m * 1000.0,
        stance_sole_height_err_max_mm: stance_height_err_max_m * 1000.0,
        knee_angle_max_deg_per_frame: max_knee_delta_deg,
        pelvis_drop_max_mm: pelvis_drop_max_m * 1000.0,
        all_stance_reachable,
    }
}

fn resolve_leg_chain(roles: &BTreeMap<CanonicalBone, usize>, side: Side) -> Option<LegChain> {
    let (u, l, f, _) = CanonicalBone::leg_chain(side)?;
    Some(LegChain {
        hip: *roles.get(&u)?,
        knee: *roles.get(&l)?,
        ankle: *roles.get(&f)?,
    })
}

fn derive_sole_drop(
    rig: &SourceRig,
    rest_pos: &[DVec3],
    roles: &BTreeMap<CanonicalBone, usize>,
    side: Side,
    override_drop: Option<f64>,
) -> f64 {
    if let Some(d) = override_drop {
        return d.max(0.0);
    }
    let Some((_, _, foot_r, toe_r)) = CanonicalBone::leg_chain(side) else {
        return 0.0;
    };
    let Some(&fi) = roles.get(&foot_r) else {
        return 0.0;
    };
    if let Some(&ti) = roles.get(&toe_r) {
        return (rest_pos[fi].y - rest_pos[ti].y).max(0.0);
    }
    if let Some(end) = rig.bones[fi].end_offset {
        return (-end[1]).max(0.0);
    }
    0.0
}

fn estimate_forward_axis(
    rig: &SourceRig,
    rest_pos: &[DVec3],
    left: Option<LegChain>,
    right: Option<LegChain>,
) -> DVec3 {
    // Use toe direction if available, otherwise cross(up, left_to_right), fallback +Z.
    if let (Some(l), Some(r)) = (left, right) {
        let lr = rest_pos[r.hip] - rest_pos[l.hip];
        let fwd = lr.cross(DVec3::Y);
        if fwd.length_squared() > 1e-8 {
            return fwd.normalize();
        }
    }
    let _ = rig;
    DVec3::Z
}

/// Removes pitch/roll tilt relative to rest foot pose while keeping horizontal heading (yaw).
fn align_foot_flat(cur_wq: DQuat, rest_wq: DQuat) -> DQuat {
    let fwd_rest = (rest_wq * DVec3::Z).normalize_or_zero();
    let cur_fwd = cur_wq * DVec3::Z;
    let cur_horiz = DVec3::new(cur_fwd.x, 0.0, cur_fwd.z);
    let rest_horiz = DVec3::new(fwd_rest.x, 0.0, fwd_rest.z);
    let yaw = if cur_horiz.length_squared() > 1e-8 && rest_horiz.length_squared() > 1e-8 {
        let c = cur_horiz.normalize();
        let r = rest_horiz.normalize();
        let angle = r.cross(c).y.atan2(r.dot(c));
        DQuat::from_rotation_y(angle)
    } else {
        DQuat::IDENTITY
    };
    (yaw * rest_wq).normalize()
}

fn collect_frame_times(clip: &AnimClip, sample_rate_hz: Option<f64>) -> Result<Vec<f64>, MocapError> {
    if let Some(hz) = sample_rate_hz {
        if !hz.is_finite() || hz <= 0.0 {
            return Err(invalid(format!("sample_rate_hz must be finite and > 0, got {hz}")));
        }
        return Ok(crate::clip::uniform_sample_times(clip.duration_s, hz));
    }
    let mut times = Vec::new();
    for tr in &clip.tracks {
        times.extend(tr.translations.iter().map(|k| k.time_s));
        times.extend(tr.rotations.iter().map(|k| k.time_s));
        times.extend(tr.scales.iter().map(|k| k.time_s));
    }
    if times.is_empty() {
        times.push(0.0);
    }
    times.sort_by(|a, b| a.total_cmp(b));
    let mut dedup: Vec<f64> = Vec::with_capacity(times.len());
    for t in times {
        if dedup.last().is_none_or(|&prev| (t - prev).abs() > crate::EPS_TIME) {
            dedup.push(t);
        }
    }
    Ok(dedup)
}

fn build_clip_from_frames(
    name: &str,
    rig: &SourceRig,
    frame_times_s: &[f64],
    local_t: &[Vec<DVec3>],
    local_q: &[Vec<DQuat>],
) -> Result<AnimClip, MocapError> {
    let mut tracks = Vec::with_capacity(rig.bones.len());
    for (bi, b) in rig.bones.iter().enumerate() {
        let mut tr = SrtTrack::new(b.name.clone(), Interpolation::Linear);
        for (fi, &t) in frame_times_s.iter().enumerate() {
            // Emit translations for root bones (or any bone whose offset changed).
            if b.parent_index.is_none() {
                tr.translations.push(SrtKey::new(t, local_t[fi][bi].to_array()));
            }
            tr.rotations.push(SrtKey::new(t, local_q[fi][bi].normalize().to_array()));
        }
        tr.canonicalize_hemispheres();
        tracks.push(tr);
    }
    let duration_s = frame_times_s.last().copied().unwrap_or(0.0);
    AnimClip::new(name, duration_s, tracks)
}

#[allow(clippy::too_many_arguments)]
fn evaluate_metrics(
    tgt_rig: &SourceRig,
    fk_frames: &[FkPose],
    _frame_times_s: &[f64],
    left_chain: Option<LegChain>,
    right_chain: Option<LegChain>,
    left_contacts: &[ContactSegment],
    right_contacts: &[ContactSegment],
    _sole_drop_avg: f64,
    sole_drop_l: f64,
    sole_drop_r: f64,
    floor_y: f64,
    mapped_bones: usize,
    leg_length_ratio: f64,
    pelvis_drop_max_m: f64,
    all_stance_reachable: bool,
) -> RetargetDiagnostics {
    let mut max_bone_length_drift_m = 0.0_f64;
    for fk in fk_frames {
        for (i, b) in tgt_rig.bones.iter().enumerate() {
            let Some(p) = b.parent_index else { continue };
            let rest_len = b.rest_pos().length();
            let cur_len = fk.positions[i].distance(fk.positions[p]);
            max_bone_length_drift_m = max_bone_length_drift_m.max((cur_len - rest_len).abs());
        }
    }

    let mut slip_total_m = 0.0_f64;
    let mut slip_max_m = 0.0_f64;
    let mut left_contact_frames = 0usize;
    let mut right_contact_frames = 0usize;
    for (chain_opt, segs, count_out) in [
        (left_chain, left_contacts, &mut left_contact_frames),
        (right_chain, right_contacts, &mut right_contact_frames),
    ] {
        let Some(chain) = chain_opt else { continue };
        for seg in segs {
            let s = seg.start_frame.min(fk_frames.len());
            let e = seg.end_frame.min(fk_frames.len().saturating_sub(1));
            if e < s {
                continue;
            }
            *count_out += e - s + 1;
            for f in s..e {
                let p0 = fk_frames[f].positions[chain.ankle];
                let p1 = fk_frames[f + 1].positions[chain.ankle];
                let dx = p1.x - p0.x;
                let dz = p1.z - p0.z;
                let d = (dx * dx + dz * dz).sqrt();
                slip_total_m += d;
                slip_max_m = slip_max_m.max(d);
            }
        }
    }

    let mut floor_pen_max_m = 0.0_f64;
    for fk in fk_frames {
        for (chain_opt, sole_drop) in [(left_chain, sole_drop_l), (right_chain, sole_drop_r)] {
            if let Some(chain) = chain_opt {
                let sole_y = fk.positions[chain.ankle].y - sole_drop;
                if sole_y < floor_y {
                    floor_pen_max_m = floor_pen_max_m.max(floor_y - sole_y);
                }
            }
        }
    }

    let mut stance_height_err_max_m = 0.0_f64;
    for (chain_opt, segs, sole_drop) in [
        (left_chain, left_contacts, sole_drop_l),
        (right_chain, right_contacts, sole_drop_r),
    ] {
        let Some(chain) = chain_opt else { continue };
        for seg in segs {
            let s = seg.start_frame.min(fk_frames.len());
            let e = seg.end_frame.min(fk_frames.len().saturating_sub(1));
            if e < s {
                continue;
            }
            for f in s..=e {
                let sole_y = fk_frames[f].positions[chain.ankle].y - sole_drop;
                stance_height_err_max_m = stance_height_err_max_m.max((sole_y - floor_y).abs());
            }
        }
    }

    let mut max_knee_delta_deg = 0.0_f64;
    for chain in [left_chain, right_chain].into_iter().flatten() {
        let mut prev_deg: Option<f64> = None;
        for fk in fk_frames {
            let u = (fk.positions[chain.knee] - fk.positions[chain.hip]).normalize_or_zero();
            let l = (fk.positions[chain.ankle] - fk.positions[chain.knee]).normalize_or_zero();
            let deg = u.dot(l).clamp(-1.0, 1.0).acos().to_degrees();
            if let Some(p) = prev_deg {
                max_knee_delta_deg = max_knee_delta_deg.max((deg - p).abs());
            }
            prev_deg = Some(deg);
        }
    }

    RetargetDiagnostics {
        frame_count: fk_frames.len(),
        mapped_bones,
        total_target_bones: tgt_rig.bones.len(),
        leg_length_ratio,
        left_contact_segments: left_contacts.len(),
        right_contact_segments: right_contacts.len(),
        left_contact_frames,
        right_contact_frames,
        max_bone_length_drift_mm: max_bone_length_drift_m * 1000.0,
        stance_foot_slip_total_mm: slip_total_m * 1000.0,
        stance_foot_slip_max_mm_per_frame: slip_max_m * 1000.0,
        floor_penetration_max_mm: floor_pen_max_m * 1000.0,
        stance_sole_height_err_max_mm: stance_height_err_max_m * 1000.0,
        knee_angle_max_deg_per_frame: max_knee_delta_deg,
        pelvis_drop_max_mm: pelvis_drop_max_m * 1000.0,
        all_stance_reachable,
    }
}

#[cfg(test)]
mod unicode_tests {
    use super::*;

    #[test]
    fn strip_prefix_ci_never_panics_on_utf8_boundaries() {
        assert_eq!(strip_prefix_ci("L_足", "left"), None);
        assert_eq!(strip_prefix_ci("骨盤", "pelvis"), None);
        assert_eq!(strip_prefix_ci("左", "l_"), None);
        assert_eq!(strip_prefix_ci("L_足", "l_"), Some("足"));
        assert_eq!(strip_prefix_ci("Left_足", "left_"), Some("足"));
        assert_eq!(canonicalize_bone_name("L_足"), None);
        assert_eq!(canonicalize_bone_name("骨盤"), None);
    }
}
