//! Exact law-of-cosines 2-bone analytic IK, foot contact detection, and stance ankle locking.

use glam::DVec3;
use serde::{Deserialize, Serialize};

/// Parameters controlling hysteresis-based foot stance detection.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ContactConfig {
    /// World Y height of the ground plane (meters).
    pub floor_y: f64,
    /// Height above `floor_y` to enter stance (meters).
    pub touch_height_m: f64,
    /// Height above `floor_y` to release stance (hysteresis >= `touch_height_m`).
    pub release_height_m: f64,
    /// Maximum horizontal foot speed to enter stance (m/s).
    pub lock_speed_mps: f64,
    /// Maximum horizontal foot speed to stay in stance (m/s).
    pub unlock_speed_mps: f64,
    /// Minimum contiguous frames required to keep a contact segment.
    pub min_stance_frames: usize,
    /// Smoothstep blend-in/out frames around touchdown and lift-off.
    pub ease_frames: usize,
}

impl Default for ContactConfig {
    fn default() -> Self {
        Self {
            floor_y: 0.0,
            touch_height_m: 0.045,
            release_height_m: 0.075,
            lock_speed_mps: 0.35,
            unlock_speed_mps: 0.65,
            min_stance_frames: 2,
            ease_frames: 3,
        }
    }
}

/// Top-level configuration for automatic foot locking during retargeting.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FootLockConfig {
    pub enabled: bool,
    pub contact: ContactConfig,
    /// Optional vertical drop from ankle joint down to bottom of foot sole (meters).
    /// When `None`, derived from toe offset if present or `0.0`.
    pub sole_offset_y: Option<f64>,
    /// Allow lowering pelvis slightly during double-stance if a locked ankle exceeds full leg reach.
    pub allow_pelvis_drop: bool,
    /// Keep planted foot flat on the ground plane while locked.
    pub lock_ankle_flat: bool,
}

impl Default for FootLockConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            contact: ContactConfig::default(),
            sole_offset_y: None,
            allow_pelvis_drop: true,
            lock_ankle_flat: true,
        }
    }
}

/// A contiguous planted stance interval for one foot.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ContactSegment {
    pub start_frame: usize,
    pub end_frame: usize,
    /// Pinned world XZ position of the ankle during stance.
    pub anchor_xz: [f64; 2],
    /// Target world Y position of the ankle during stance (`floor_y + sole_drop`).
    pub anchor_ankle_y: f64,
}

/// Result of exact law-of-cosines 2-bone analytic IK.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TwoBoneIkResult {
    pub knee_world: DVec3,
    pub ankle_world: DVec3,
    pub upper_dir: DVec3,
    pub lower_dir: DVec3,
    /// True if the requested ankle goal was inside `[|l1 - l2|, l1 + l2]`.
    pub reached: bool,
    /// Signed knee bend angle in radians `[0, PI]` (`0` = straight leg).
    pub knee_flex_rad: f64,
}

/// Solves exact 2-bone hip-knee-ankle IK using the law of cosines and a pole vector.
///
/// Guarantees `|knee_world - hip| == upper_len` and `|ankle_world - knee_world| == lower_len`
/// (up to floating-point precision) with zero bone stretching and no knee flip when `pole_hint`
/// stays continuous across frames.
pub fn solve_two_bone_ik(
    hip: DVec3,
    upper_len: f64,
    lower_len: f64,
    goal: DVec3,
    pole_hint: DVec3,
    fallback_pole: DVec3,
) -> TwoBoneIkResult {
    let l1 = upper_len.max(1e-6);
    let l2 = lower_len.max(1e-6);
    let min_reach = (l1 - l2).abs() + 1e-6;
    let max_reach = (l1 + l2) - 1e-7;

    let to_goal = goal - hip;
    let raw_dist = to_goal.length();
    let dir = if raw_dist > 1e-9 {
        to_goal / raw_dist
    } else {
        -DVec3::Y
    };
    let c = raw_dist.clamp(min_reach, max_reach);
    let reached = raw_dist >= min_reach && raw_dist <= max_reach;
    let ankle_world = hip + dir * c;

    // Project pole perpendicular to hip->ankle axis so the knee stays in the requested bend plane.
    let mut bend_dir = pole_hint - dir * pole_hint.dot(dir);
    if bend_dir.length_squared() < 1e-10 {
        bend_dir = fallback_pole - dir * fallback_pole.dot(dir);
    }
    if bend_dir.length_squared() < 1e-10 {
        bend_dir = dir.any_orthonormal_vector();
    } else {
        bend_dir = bend_dir.normalize();
    }

    // Law of cosines for hip-knee-ankle triangle.
    let cos_alpha = ((l1 * l1 + c * c - l2 * l2) / (2.0 * l1 * c)).clamp(-1.0, 1.0);
    let sin_alpha = (1.0 - cos_alpha * cos_alpha).max(0.0).sqrt();

    let knee_world = hip + dir * (l1 * cos_alpha) + bend_dir * (l1 * sin_alpha);
    let upper_dir = (knee_world - hip).normalize_or_zero();
    let lower_dir = (ankle_world - knee_world).normalize_or_zero();

    let cos_knee = upper_dir.dot(lower_dir).clamp(-1.0, 1.0);
    let knee_flex_rad = cos_knee.acos();

    TwoBoneIkResult {
        knee_world,
        ankle_world,
        upper_dir,
        lower_dir,
        reached,
        knee_flex_rad,
    }
}

/// Detects planted foot stance intervals using sole height + horizontal speed with hysteresis.
///
/// `ankle_positions` are world-space ankle joint positions per frame.
/// `sole_drop_m` is the non-negative vertical distance from ankle joint down to the sole bottom.
pub fn detect_foot_contacts(
    ankle_positions: &[DVec3],
    frame_times_s: &[f64],
    sole_drop_m: f64,
    cfg: ContactConfig,
) -> Vec<ContactSegment> {
    let n = ankle_positions.len();
    if n == 0 || frame_times_s.len() != n {
        return Vec::new();
    }
    let touch_h = cfg.touch_height_m.max(0.0);
    let release_h = cfg.release_height_m.max(touch_h);
    let lock_v = cfg.lock_speed_mps.max(0.0);
    let unlock_v = cfg.unlock_speed_mps.max(lock_v);
    let min_frames = cfg.min_stance_frames.max(1);

    let mut is_stance = vec![false; n];
    let mut planted = false;
    for i in 0..n {
        let sole_y = ankle_positions[i].y - sole_drop_m;
        let h = sole_y - cfg.floor_y;
        let speed = horiz_speed(ankle_positions, frame_times_s, i);
        if !planted {
            if h <= touch_h && speed <= lock_v {
                planted = true;
            }
        } else if h > release_h || speed > unlock_v {
            planted = false;
        }
        is_stance[i] = planted;
    }

    let anchor_ankle_y = cfg.floor_y + sole_drop_m;
    let mut segments = Vec::new();
    let mut i = 0usize;
    while i < n {
        if !is_stance[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i + 1 < n && is_stance[i + 1] {
            i += 1;
        }
        let end = i;
        if end - start + 1 >= min_frames {
            // Use median XZ inside the stance interval so anchor resists touchdown bounce.
            let mut xs: Vec<f64> = ankle_positions[start..=end].iter().map(|p| p.x).collect();
            let mut zs: Vec<f64> = ankle_positions[start..=end].iter().map(|p| p.z).collect();
            xs.sort_by(|a, b| a.total_cmp(b));
            zs.sort_by(|a, b| a.total_cmp(b));
            let mid = xs.len() / 2;
            segments.push(ContactSegment {
                start_frame: start,
                end_frame: end,
                anchor_xz: [xs[mid], zs[mid]],
                anchor_ankle_y,
            });
        }
        i += 1;
    }
    segments
}

/// Computes per-frame foot-lock blend weight (`1.0` strictly inside stance, C1 smoothstep ease outside)
/// and target anchor position for each frame.
pub fn build_lock_schedule(
    frame_count: usize,
    segments: &[ContactSegment],
    ease_frames: usize,
) -> Vec<(f64, Option<DVec3>)> {
    let mut schedule = vec![(0.0_f64, None::<DVec3>); frame_count];
    for seg in segments {
        let anchor = DVec3::new(seg.anchor_xz[0], seg.anchor_ankle_y, seg.anchor_xz[1]);
        // Locked core: strictly weight 1.0 -> 0.000 mm slip.
        for f in seg.start_frame..=seg.end_frame.min(frame_count.saturating_sub(1)) {
            schedule[f] = (1.0, Some(anchor));
        }
        if ease_frames > 0 {
            // Ease-in before touchdown.
            for k in 1..=ease_frames {
                if let Some(f) = seg.start_frame.checked_sub(k) {
                    let u = 1.0 - (k as f64) / ((ease_frames + 1) as f64);
                    let w = smoothstep(u);
                    if w > schedule[f].0 {
                        schedule[f] = (w, Some(anchor));
                    }
                }
            }
            // Ease-out after lift-off.
            for k in 1..=ease_frames {
                let f = seg.end_frame + k;
                if f < frame_count {
                    let u = 1.0 - (k as f64) / ((ease_frames + 1) as f64);
                    let w = smoothstep(u);
                    if w > schedule[f].0 {
                        schedule[f] = (w, Some(anchor));
                    }
                }
            }
        }
    }
    schedule
}

fn horiz_speed(positions: &[DVec3], times: &[f64], i: usize) -> f64 {
    let n = positions.len();
    if n < 2 {
        return 0.0;
    }
    let (a, b) = if i == 0 {
        (0, 1)
    } else if i + 1 == n {
        (n - 2, n - 1)
    } else {
        (i - 1, i + 1)
    };
    let dt = (times[b] - times[a]).abs();
    if dt <= 1e-9 {
        return 0.0;
    }
    let dx = positions[b].x - positions[a].x;
    let dz = positions[b].z - positions[a].z;
    (dx * dx + dz * dz).sqrt() / dt
}

fn smoothstep(u: f64) -> f64 {
    let x = u.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}
