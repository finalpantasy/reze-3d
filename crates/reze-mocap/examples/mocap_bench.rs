//! Benchmark and side-by-side GLB exporter comparing naive copy vs `reze-mocap` on 3 mismatched rigs.

use glam::DQuat;
use reze_mocap::{
    clip_to_reze_def, evaluate_against_contacts, parse_bvh, retarget_clip, retarget_clip_naive,
    write_comparison_glb, write_pose_strip_glb, CoordinateConfig, PreviewRig, PreviewStyle,
    RetargetConfig, SourceBone, SourceRig,
};
use reze_types::ClipId;
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;

fn make_human_walk_bvh(frames: usize, frame_time_s: f64) -> String {
    let mut s = format!(
        "HIERARCHY
ROOT Hips
{{
  OFFSET 0.0 0.95 0.0
  CHANNELS 6 Xposition Yposition Zposition Zrotation Xrotation Yrotation
  JOINT Spine
  {{
    OFFSET 0.0 0.14 0.0
    CHANNELS 3 Zrotation Xrotation Yrotation
    JOINT Chest
    {{
      OFFSET 0.0 0.24 0.0
      CHANNELS 3 Zrotation Xrotation Yrotation
      JOINT Neck
      {{
        OFFSET 0.0 0.16 0.0
        CHANNELS 3 Zrotation Xrotation Yrotation
        JOINT Head
        {{
          OFFSET 0.0 0.12 0.0
          CHANNELS 3 Zrotation Xrotation Yrotation
          End Site {{ OFFSET 0.0 0.18 0.0 }}
        }}
      }}
      JOINT LeftUpperArm
      {{
        OFFSET 0.20 0.10 0.0
        CHANNELS 3 Zrotation Xrotation Yrotation
        JOINT LeftLowerArm
        {{
          OFFSET 0.28 0.0 0.0
          CHANNELS 3 Zrotation Xrotation Yrotation
          JOINT LeftHand
          {{
            OFFSET 0.25 0.0 0.0
            CHANNELS 3 Zrotation Xrotation Yrotation
            End Site {{ OFFSET 0.08 0.0 0.0 }}
          }}
        }}
      }}
      JOINT RightUpperArm
      {{
        OFFSET -0.20 0.10 0.0
        CHANNELS 3 Zrotation Xrotation Yrotation
        JOINT RightLowerArm
        {{
          OFFSET -0.28 0.0 0.0
          CHANNELS 3 Zrotation Xrotation Yrotation
          JOINT RightHand
          {{
            OFFSET -0.25 0.0 0.0
            CHANNELS 3 Zrotation Xrotation Yrotation
            End Site {{ OFFSET -0.08 0.0 0.0 }}
          }}
        }}
      }}
    }}
  }}
  JOINT LeftUpLeg
  {{
    OFFSET 0.10 -0.03 0.0
    CHANNELS 3 Zrotation Xrotation Yrotation
    JOINT LeftLeg
    {{
      OFFSET 0.0 -0.44 0.0
      CHANNELS 3 Zrotation Xrotation Yrotation
      JOINT LeftFoot
      {{
        OFFSET 0.0 -0.43 0.0
        CHANNELS 3 Zrotation Xrotation Yrotation
        JOINT LeftToeBase
        {{
          OFFSET 0.0 -0.05 0.14
          CHANNELS 3 Zrotation Xrotation Yrotation
          End Site {{ OFFSET 0.0 0.0 0.06 }}
        }}
      }}
    }}
  }}
  JOINT RightUpLeg
  {{
    OFFSET -0.10 -0.03 0.0
    CHANNELS 3 Zrotation Xrotation Yrotation
    JOINT RightLeg
    {{
      OFFSET 0.0 -0.44 0.0
      CHANNELS 3 Zrotation Xrotation Yrotation
      JOINT RightFoot
      {{
        OFFSET 0.0 -0.43 0.0
        CHANNELS 3 Zrotation Xrotation Yrotation
        JOINT RightToeBase
        {{
          OFFSET 0.0 -0.05 0.14
          CHANNELS 3 Zrotation Xrotation Yrotation
          End Site {{ OFFSET 0.0 0.0 0.06 }}
        }}
      }}
    }}
  }}
}}
MOTION
Frames: {frames}
Frame Time: {frame_time_s:.6}
"
    );

    let stride_len = 0.72_f64;
    let cycles = 2.0_f64;
    let l1 = 0.44_f64;
    let l2 = 0.43_f64;
    let hip_off_y = -0.03_f64;
    let ankle_ground_y = 0.05_f64;

    let foot_traj = |u: f64, phase_shift: f64| -> (f64, f64) {
        let uc = u * cycles + phase_shift;
        let s = uc.rem_euclid(1.0);
        let cycle = uc.floor();
        if s < 0.55 {
            let t = s / 0.55;
            let drift = 0.025 * (t * std::f64::consts::PI).sin();
            (cycle * stride_len + drift, ankle_ground_y)
        } else {
            let t = (s - 0.55) / 0.45;
            let smooth = t * t * (3.0 - 2.0 * t);
            let lift = 0.13 * (t * std::f64::consts::PI).sin();
            (cycle * stride_len + smooth * stride_len, ankle_ground_y + lift)
        }
    };

    let leg_angles_deg = |hip_y: f64, hip_z: f64, foot_y: f64, foot_z: f64| -> (f64, f64, f64) {
        let dz = foot_z - hip_z;
        let dy = foot_y - hip_y;
        let dist = (dz * dz + dy * dy).sqrt().clamp((l1 - l2).abs() + 1e-4, (l1 + l2) - 1e-4);
        let base_ang = dz.atan2(-dy);
        let cos_a = ((l1 * l1 + dist * dist - l2 * l2) / (2.0 * l1 * dist)).clamp(-1.0, 1.0);
        let cos_b = ((l1 * l1 + l2 * l2 - dist * dist) / (2.0 * l1 * l2)).clamp(-1.0, 1.0);
        let a = cos_a.acos();
        let knee_bend = std::f64::consts::PI - cos_b.acos();
        let hip_rx = -(base_ang + a);
        let knee_rx = knee_bend;
        let ankle_rx = -(hip_rx + knee_rx);
        (hip_rx.to_degrees(), knee_rx.to_degrees(), ankle_rx.to_degrees())
    };

    for i in 0..frames {
        let u = i as f64 / (frames.saturating_sub(1).max(1)) as f64;
        let phase = u * std::f64::consts::TAU * cycles;
        let z = u * stride_len * cycles;
        let y = 0.87 + 0.015 * (2.0 * phase).cos();
        let x = 0.015 * phase.sin();

        let (lf_z, lf_y) = foot_traj(u, 0.0);
        let (rf_z, rf_y) = foot_traj(u, 0.5);
        let (l_hip_x, l_knee_x, l_ankle_x) = leg_angles_deg(y + hip_off_y, z, lf_y, lf_z);
        let (r_hip_x, r_knee_x, r_ankle_x) = leg_angles_deg(y + hip_off_y, z, rf_y, rf_z);

        let row = [
            x, y, z,
            1.0 * phase.sin(), 1.5 * phase.sin(), 3.0 * phase.cos(), // Hips
            0.0, 2.0, -3.0 * phase.cos(), // Spine
            0.0, 1.5, -4.0 * phase.cos(), // Chest
            0.0, -1.0, 2.0 * phase.cos(), // Neck
            0.0, -1.0, 2.0 * phase.cos(), // Head
            -68.0, 16.0 * phase.sin(), 0.0, // L upper arm
            0.0, -15.0 - 10.0 * phase.sin().max(0.0), 0.0, // L lower arm
            0.0, 0.0, 0.0, // L hand
            68.0, -16.0 * phase.sin(), 0.0, // R upper arm
            0.0, -15.0 + 10.0 * phase.sin().min(0.0), 0.0, // R lower arm
            0.0, 0.0, 0.0, // R hand
            0.0, l_hip_x, 0.0,
            0.0, l_knee_x, 0.0,
            0.0, l_ankle_x, 0.0,
            0.0, 0.0, 0.0,
            0.0, r_hip_x, 0.0,
            0.0, r_knee_x, 0.0,
            0.0, r_ankle_x, 0.0,
            0.0, 0.0, 0.0,
        ];
        s.push_str(&row.iter().map(|v| format!("{v:.4}")).collect::<Vec<_>>().join(" "));
        s.push('\n');
    }
    s
}

fn rig_short() -> SourceRig {
    SourceRig::new(
        "short_1p2m",
        vec![
            SourceBone::new("pelvis", None, [0.0, 0.62, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("spine", Some(0), [0.0, 0.12, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("chest", Some(1), [0.0, 0.18, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("neck", Some(2), [0.0, 0.10, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("head", Some(3), [0.0, 0.09, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("upper_arm_l", Some(2), [0.15, 0.08, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("forearm_l", Some(5), [0.18, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("upper_arm_r", Some(2), [-0.15, 0.08, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("forearm_r", Some(7), [-0.18, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("thigh_l", Some(0), [0.08, -0.02, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("shin_l", Some(9), [0.0, -0.29, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("foot_l", Some(10), [0.0, -0.27, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("toe_l", Some(11), [0.0, -0.04, 0.10], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("thigh_r", Some(0), [-0.08, -0.02, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("shin_r", Some(13), [0.0, -0.29, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("foot_r", Some(14), [0.0, -0.27, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("toe_r", Some(15), [0.0, -0.04, 0.10], [0.0, 0.0, 0.0, 1.0]),
        ],
    )
    .unwrap()
}

fn rig_titan() -> SourceRig {
    SourceRig::new(
        "titan_2p1m",
        vec![
            SourceBone::new("mixamorig:Hips", None, [0.0, 1.15, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:Spine", Some(0), [0.0, 0.16, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:Spine1", Some(1), [0.0, 0.14, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:Chest", Some(2), [0.0, 0.22, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:Neck", Some(3), [0.0, 0.16, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:Head", Some(4), [0.0, 0.14, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:LeftArm", Some(3), [0.28, 0.12, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:LeftForeArm", Some(6), [0.34, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:LeftHand", Some(7), [0.30, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:RightArm", Some(3), [-0.28, 0.12, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:RightForeArm", Some(9), [-0.34, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:RightHand", Some(10), [-0.30, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:LeftUpLeg", Some(0), [0.16, -0.04, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:LeftLeg", Some(12), [0.0, -0.53, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:LeftFoot", Some(13), [0.0, -0.52, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:LeftToeBase", Some(14), [0.0, -0.06, 0.18], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:RightUpLeg", Some(0), [-0.16, -0.04, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:RightLeg", Some(16), [0.0, -0.53, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:RightFoot", Some(17), [0.0, -0.52, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("mixamorig:RightToeBase", Some(18), [0.0, -0.06, 0.18], [0.0, 0.0, 0.0, 1.0]),
        ],
    )
    .unwrap()
}

fn rig_apose() -> SourceRig {
    let ql = DQuat::from_rotation_z(-35.0_f64.to_radians()).to_array();
    let qr = DQuat::from_rotation_z(35.0_f64.to_radians()).to_array();
    SourceRig::new(
        "apose_1p75m",
        vec![
            SourceBone::new("Bip01_Pelvis", None, [0.0, 0.93, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_Spine", Some(0), [0.0, 0.15, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_Chest", Some(1), [0.0, 0.23, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_Neck", Some(2), [0.0, 0.15, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_Head", Some(3), [0.0, 0.12, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_LeftUpperArm", Some(2), [0.20, 0.10, 0.0], ql),
            SourceBone::new("Bip01_LeftForeArm", Some(5), [0.27, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_RightUpperArm", Some(2), [-0.20, 0.10, 0.0], qr),
            SourceBone::new("Bip01_RightForeArm", Some(7), [-0.27, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_LeftThigh", Some(0), [0.10, -0.03, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_LeftCalf", Some(9), [0.0, -0.43, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_LeftFoot", Some(10), [0.0, -0.42, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_LeftToe", Some(11), [0.0, -0.05, 0.14], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_RightThigh", Some(0), [-0.10, -0.03, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_RightCalf", Some(13), [0.0, -0.43, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_RightFoot", Some(14), [0.0, -0.42, 0.0], [0.0, 0.0, 0.0, 1.0]),
            SourceBone::new("Bip01_RightToe", Some(15), [0.0, -0.05, 0.14], [0.0, 0.0, 0.0, 1.0]),
        ],
    )
    .unwrap()
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut mode = "all".to_string();
    let mut rig_name = "all".to_string();
    let mut out_dir: Option<PathBuf> = None;
    let mut export_glb = false;
    let mut frames = 121usize;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--mode" => {
                i += 1;
                mode = args[i].clone();
            }
            "--rig" => {
                i += 1;
                rig_name = args[i].clone();
            }
            "--out-dir" => {
                i += 1;
                out_dir = Some(PathBuf::from(&args[i]));
            }
            "--export-glb" => export_glb = true,
            "--frames" => {
                i += 1;
                frames = args[i].parse().unwrap_or(121);
            }
            _ => {}
        }
        i += 1;
    }

    let bvh_text = make_human_walk_bvh(frames, 1.0 / 30.0);
    let src = parse_bvh(&bvh_text, "human_walk", CoordinateConfig::METERS_Y_UP).unwrap();
    let cfg = RetargetConfig::default();

    let rigs: Vec<SourceRig> = match rig_name.as_str() {
        "short" => vec![rig_short()],
        "titan" => vec![rig_titan()],
        "apose" => vec![rig_apose()],
        _ => vec![rig_short(), rig_titan(), rig_apose()],
    };

    if let Some(ref d) = out_dir {
        std::fs::create_dir_all(d).unwrap();
    }

    let mut summary = Vec::new();
    for tgt in &rigs {
        let mut out_bytes = 0usize;
        if mode == "naive" || mode == "all" {
            let base = retarget_clip_naive(&src.rig, &src.clip, tgt, &cfg).unwrap();
            let def = clip_to_reze_def(&base.clip, ClipId(1), 30.0).unwrap();
            let encoded = serde_json::to_vec(&def).unwrap();
            out_bytes += encoded.len();
            if let Some(ref d) = out_dir {
                std::fs::write(d.join(format!("{}_naive.json", tgt.name)), &encoded).unwrap();
            }
            let diag = if mode == "all" {
                let ref_full = retarget_clip(&src.rig, &src.clip, tgt, &cfg).unwrap();
                evaluate_against_contacts(
                    tgt,
                    &base.poses,
                    &base.frame_times_s,
                    &ref_full.left_contacts,
                    &ref_full.right_contacts,
                    cfg.foot_lock.contact.floor_y,
                    cfg.foot_lock.sole_offset_y,
                    base.diagnostics.mapped_bones,
                    base.diagnostics.leg_length_ratio,
                )
            } else {
                base.diagnostics
            };
            summary.push(json!({
                "rig": tgt.name,
                "mode": "naive",
                "output_bytes": encoded.len(),
                "diagnostics": diag
            }));
        }
        if mode == "retarget" || mode == "all" {
            let full = retarget_clip(&src.rig, &src.clip, tgt, &cfg).unwrap();
            let def = clip_to_reze_def(&full.clip, ClipId(2), 30.0).unwrap();
            let encoded = serde_json::to_vec(&def).unwrap();
            out_bytes += encoded.len();
            if let Some(ref d) = out_dir {
                std::fs::write(d.join(format!("{}_retarget.json", tgt.name)), &encoded).unwrap();
            }
            if export_glb {
                if let Some(ref d) = out_dir {
                    let base = retarget_clip_naive(&src.rig, &src.clip, tgt, &cfg).unwrap();
                    let n = full.poses.len();
                    let picks: Vec<usize> = (0..5)
                        .map(|k| (k * (n.saturating_sub(1))) / 4)
                        .collect();
                    let sole_drop = match tgt.name.as_str() {
                        "short_1p2m" => 0.04,
                        "titan_2p1m" => 0.06,
                        _ => 0.05,
                    };
                    write_pose_strip_glb(
                        tgt,
                        &base.poses,
                        &full.poses,
                        &picks,
                        0.0,
                        sole_drop,
                        1.05,
                        d.join(format!("{}_compare.glb", tgt.name)),
                    )
                    .unwrap();
                    let mid = full
                        .left_contacts
                        .first()
                        .map(|c| (c.start_frame + c.end_frame) / 2)
                        .unwrap_or(n / 2);
                    write_comparison_glb(
                        &[
                            PreviewRig {
                                rig: tgt,
                                pose: &base.poses[mid],
                                offset: glam::DVec3::new(-0.75, 0.0, 0.0),
                                style: PreviewStyle::BASELINE,
                                sole_drop_m: sole_drop,
                            },
                            PreviewRig {
                                rig: tgt,
                                pose: &full.poses[mid],
                                offset: glam::DVec3::new(0.75, 0.0, 0.0),
                                style: PreviewStyle::RETARGETED,
                                sole_drop_m: sole_drop,
                            },
                        ],
                        0.0,
                        d.join(format!("{}_closeup.glb", tgt.name)),
                    )
                    .unwrap();
                }
            }
            summary.push(json!({
                "rig": tgt.name,
                "mode": "retarget",
                "output_bytes": encoded.len(),
                "diagnostics": full.diagnostics
            }));
        }
        let _ = out_bytes;
    }

    println!("{}", serde_json::to_string_pretty(&summary).unwrap());
    ExitCode::SUCCESS
}
