use glam::{DQuat, DVec3};
use reze_mocap::{
    auto_map_bones, clip_from_reze_def, clip_to_reze_def, compress_track,
    evaluate_against_contacts, extract_root_motion, make_seamless_loop, parse_bvh,
    parse_gltf_bytes, quat_angle_rad, quat_slerp_shortest, retarget_clip, retarget_clip_naive,
    skeleton_def_from_source_rig, solve_two_bone_ik, source_rig_from_skeleton_def, AnimClip,
    CoordinateConfig, Interpolation, LockAxes, RetargetConfig, SourceBone, SourceRig, SrtKey,
    SrtTrack, UnitScale, UpAxis,
};
use reze_types::{ClipId, SkelId};
use serde_json::json;
use std::collections::BTreeMap;

/// Generates a synthetic 1.8m humanoid BVH walk cycle with distinct stance/swing phases.
fn make_human_walk_bvh(frames: usize, frame_time_s: f64, rot_order: &str) -> String {
    let ch = match rot_order {
        "XYZ" => "Xrotation Yrotation Zrotation",
        "YXZ" => "Yrotation Xrotation Zrotation",
        "ZXY" => "Zrotation Xrotation Yrotation",
        "ZYX" => "Zrotation Yrotation Xrotation",
        _ => panic!("unsupported order"),
    };
    let mut s = format!(
        "HIERARCHY
ROOT Hips
{{
  OFFSET 0.0 0.95 0.0
  CHANNELS 6 Xposition Yposition Zposition {ch}
  JOINT Spine
  {{
    OFFSET 0.0 0.14 0.0
    CHANNELS 3 {ch}
    JOINT Chest
    {{
      OFFSET 0.0 0.24 0.0
      CHANNELS 3 {ch}
      JOINT Neck
      {{
        OFFSET 0.0 0.16 0.0
        CHANNELS 3 {ch}
        JOINT Head
        {{
          OFFSET 0.0 0.12 0.0
          CHANNELS 3 {ch}
          End Site
          {{
            OFFSET 0.0 0.18 0.0
          }}
        }}
      }}
      JOINT LeftShoulder
      {{
        OFFSET 0.08 0.10 0.0
        CHANNELS 3 {ch}
        JOINT LeftUpperArm
        {{
          OFFSET 0.12 0.0 0.0
          CHANNELS 3 {ch}
          JOINT LeftLowerArm
          {{
            OFFSET 0.28 0.0 0.0
            CHANNELS 3 {ch}
            JOINT LeftHand
            {{
              OFFSET 0.25 0.0 0.0
              CHANNELS 3 {ch}
              End Site
              {{
                OFFSET 0.08 0.0 0.0
              }}
            }}
          }}
        }}
      }}
      JOINT RightShoulder
      {{
        OFFSET -0.08 0.10 0.0
        CHANNELS 3 {ch}
        JOINT RightUpperArm
        {{
          OFFSET -0.12 0.0 0.0
          CHANNELS 3 {ch}
          JOINT RightLowerArm
          {{
            OFFSET -0.28 0.0 0.0
            CHANNELS 3 {ch}
            JOINT RightHand
            {{
              OFFSET -0.25 0.0 0.0
              CHANNELS 3 {ch}
              End Site
              {{
                OFFSET -0.08 0.0 0.0
              }}
            }}
          }}
        }}
      }}
    }}
  }}
  JOINT LeftUpLeg
  {{
    OFFSET 0.10 -0.03 0.0
    CHANNELS 3 {ch}
    JOINT LeftLeg
    {{
      OFFSET 0.0 -0.44 0.0
      CHANNELS 3 {ch}
      JOINT LeftFoot
      {{
        OFFSET 0.0 -0.43 0.0
        CHANNELS 3 {ch}
        JOINT LeftToeBase
        {{
          OFFSET 0.0 -0.05 0.14
          CHANNELS 3 {ch}
          End Site
          {{
            OFFSET 0.0 0.0 0.06
          }}
        }}
      }}
    }}
  }}
  JOINT RightUpLeg
  {{
    OFFSET -0.10 -0.03 0.0
    CHANNELS 3 {ch}
    JOINT RightLeg
    {{
      OFFSET 0.0 -0.44 0.0
      CHANNELS 3 {ch}
      JOINT RightFoot
      {{
        OFFSET 0.0 -0.43 0.0
        CHANNELS 3 {ch}
        JOINT RightToeBase
        {{
          OFFSET 0.0 -0.05 0.14
          CHANNELS 3 {ch}
          End Site
          {{
            OFFSET 0.0 0.0 0.06
          }}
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

    let put_rot = |out: &mut Vec<f64>, order: &str, rx: f64, ry: f64, rz: f64| {
        for c in order.chars() {
            match c {
                'X' => out.push(rx),
                'Y' => out.push(ry),
                'Z' => out.push(rz),
                _ => unreachable!(),
            }
        }
    };

    let stride_len = 0.72_f64;
    let l1 = 0.44_f64;
    let l2 = 0.43_f64;
    let hip_off_y = -0.03_f64;
    let ankle_ground_y = 0.05_f64;

    let foot_traj = |u: f64, phase_shift: f64| -> (f64, f64) {
        // Each step cycles every 1.0 of u; stance takes 55% of cycle with slight realistic mocap drift.
        let s = (u + phase_shift).rem_euclid(1.0);
        let cycle = (u + phase_shift).floor();
        if s < 0.55 {
            let t = s / 0.55;
            // Subtle mocap noise/drift (~25 mm) during stance so retargeting must truly lock it.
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
        let base_ang = dz.atan2(-dy); // +Z forward from straight down (-Y)
        let cos_a = ((l1 * l1 + dist * dist - l2 * l2) / (2.0 * l1 * dist)).clamp(-1.0, 1.0);
        let cos_b = ((l1 * l1 + l2 * l2 - dist * dist) / (2.0 * l1 * l2)).clamp(-1.0, 1.0);
        let a = cos_a.acos();
        let knee_bend = std::f64::consts::PI - cos_b.acos(); // >= 0 flexion
        // In right-handed Y-up +Z forward, negative X rotation swings down-vector (-Y) toward +Z.
        let hip_rx = -(base_ang + a);
        let knee_rx = knee_bend;
        let ankle_rx = -(hip_rx + knee_rx);
        (hip_rx.to_degrees(), knee_rx.to_degrees(), ankle_rx.to_degrees())
    };

    for i in 0..frames {
        let u = i as f64 / (frames.saturating_sub(1).max(1)) as f64;
        let phase = u * std::f64::consts::TAU;
        let z = u * stride_len;
        let y = 0.87 + 0.015 * (2.0 * phase).cos();
        let x = 0.015 * phase.sin();

        let (lf_z, lf_y) = foot_traj(u, 0.0);
        let (rf_z, rf_y) = foot_traj(u, 0.5);
        let (l_hip_x, l_knee_x, l_ankle_x) = leg_angles_deg(y + hip_off_y, z, lf_y, lf_z);
        let (r_hip_x, r_knee_x, r_ankle_x) = leg_angles_deg(y + hip_off_y, z, rf_y, rf_z);

        let mut row = Vec::with_capacity(57);
        row.extend_from_slice(&[x, y, z]);
        put_rot(&mut row, rot_order, 1.5 * phase.sin(), 3.0 * phase.cos(), 1.0 * phase.sin()); // Hips
        put_rot(&mut row, rot_order, 2.0, -3.0 * phase.cos(), 0.0); // Spine
        put_rot(&mut row, rot_order, 1.5, -4.0 * phase.cos(), 0.0); // Chest
        put_rot(&mut row, rot_order, -1.0, 2.0 * phase.cos(), 0.0); // Neck
        put_rot(&mut row, rot_order, -1.0, 2.0 * phase.cos(), 0.0); // Head
        put_rot(&mut row, rot_order, 0.0, 0.0, 0.0); // L shoulder
        put_rot(&mut row, rot_order, 16.0 * phase.sin(), 0.0, -68.0); // L upper arm
        put_rot(&mut row, rot_order, -15.0 - 10.0 * phase.sin().max(0.0), 0.0, 0.0); // L lower arm
        put_rot(&mut row, rot_order, 0.0, 0.0, 0.0); // L hand
        put_rot(&mut row, rot_order, 0.0, 0.0, 0.0); // R shoulder
        put_rot(&mut row, rot_order, -16.0 * phase.sin(), 0.0, 68.0); // R upper arm
        put_rot(&mut row, rot_order, -15.0 + 10.0 * phase.sin().min(0.0), 0.0, 0.0); // R lower arm
        put_rot(&mut row, rot_order, 0.0, 0.0, 0.0); // R hand
        put_rot(&mut row, rot_order, l_hip_x, 0.0, 0.0); // L thigh
        put_rot(&mut row, rot_order, l_knee_x, 0.0, 0.0); // L shin
        put_rot(&mut row, rot_order, l_ankle_x, 0.0, 0.0); // L foot
        put_rot(&mut row, rot_order, 0.0, 0.0, 0.0); // L toe
        put_rot(&mut row, rot_order, r_hip_x, 0.0, 0.0); // R thigh
        put_rot(&mut row, rot_order, r_knee_x, 0.0, 0.0); // R shin
        put_rot(&mut row, rot_order, r_ankle_x, 0.0, 0.0); // R foot
        put_rot(&mut row, rot_order, 0.0, 0.0, 0.0); // R toe

        let line: Vec<String> = row.iter().map(|v| format!("{v:.4}")).collect();
        s.push_str(&line.join(" "));
        s.push('\n');
    }
    s
}

fn build_short_rig() -> SourceRig {
    // 1.2 m character using snake_case `thigh_l`/`shin_l`/`foot_l` naming.
    let bones = vec![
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
    ];
    SourceRig::new("short_1p2m", bones).unwrap()
}

fn build_titan_rig() -> SourceRig {
    // 2.1 m mech/titan using `mixamorig:` prefix + extra intermediate `Spine1`.
    let bones = vec![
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
    ];
    SourceRig::new("titan_2p1m", bones).unwrap()
}

fn build_apose_rig() -> SourceRig {
    // 1.75 m A-pose rig: arms tilted down 35 degrees at rest, `Bip01_` naming.
    let q_l_arm = DQuat::from_rotation_z(-35.0_f64.to_radians()).to_array();
    let q_r_arm = DQuat::from_rotation_z(35.0_f64.to_radians()).to_array();
    let bones = vec![
        SourceBone::new("Bip01_Pelvis", None, [0.0, 0.93, 0.0], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_Spine", Some(0), [0.0, 0.15, 0.0], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_Chest", Some(1), [0.0, 0.23, 0.0], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_Neck", Some(2), [0.0, 0.15, 0.0], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_Head", Some(3), [0.0, 0.12, 0.0], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_LeftUpperArm", Some(2), [0.20, 0.10, 0.0], q_l_arm),
        SourceBone::new("Bip01_LeftForeArm", Some(5), [0.27, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_RightUpperArm", Some(2), [-0.20, 0.10, 0.0], q_r_arm),
        SourceBone::new("Bip01_RightForeArm", Some(7), [-0.27, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_LeftThigh", Some(0), [0.10, -0.03, 0.0], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_LeftCalf", Some(9), [0.0, -0.43, 0.0], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_LeftFoot", Some(10), [0.0, -0.42, 0.0], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_LeftToe", Some(11), [0.0, -0.05, 0.14], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_RightThigh", Some(0), [-0.10, -0.03, 0.0], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_RightCalf", Some(13), [0.0, -0.43, 0.0], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_RightFoot", Some(14), [0.0, -0.42, 0.0], [0.0, 0.0, 0.0, 1.0]),
        SourceBone::new("Bip01_RightToe", Some(15), [0.0, -0.05, 0.14], [0.0, 0.0, 0.0, 1.0]),
    ];
    SourceRig::new("apose_1p75m", bones).unwrap()
}

#[test]
fn bvh_euler_order_parity_and_unit_up_conversion() {
    let orders = ["XYZ", "YXZ", "ZXY", "ZYX"];
    let mut ref_q = None;
    for order in orders {
        let ch = match order {
            "XYZ" => "Xrotation Yrotation Zrotation",
            "YXZ" => "Yrotation Xrotation Zrotation",
            "ZXY" => "Zrotation Xrotation Yrotation",
            "ZYX" => "Zrotation Yrotation Xrotation",
            _ => unreachable!(),
        };
        let (a, b, c) = (25.0_f64, -37.0_f64, 14.0_f64);
        let bvh = format!(
            "HIERARCHY
ROOT Hips
{{
  OFFSET 0 100 0
  CHANNELS 6 Xposition Yposition Zposition {ch}
  End Site {{ OFFSET 0 10 0 }}
}}
MOTION
Frames: 1
Frame Time: 0.033333
0 100 0 {a} {b} {c}
"
        );
        let parsed = parse_bvh(&bvh, "euler_test", CoordinateConfig::CENTIMETERS_Y_UP).unwrap();
        assert!((parsed.rig.bones[0].rest_translation[1] - 1.0).abs() < 1e-9);
        let expected = order.chars().zip([a, b, c]).fold(DQuat::IDENTITY, |acc, (ax, deg)| {
            let r = deg.to_radians();
            acc * match ax {
                'X' => DQuat::from_rotation_x(r),
                'Y' => DQuat::from_rotation_y(r),
                'Z' => DQuat::from_rotation_z(r),
                _ => unreachable!(),
            }
        });
        let got = parsed.clip.tracks[0].rotations[0].value;
        let q_got = DQuat::from_array(got);
        assert!(quat_angle_rad(q_got, expected) < 1e-9, "order {order} mismatch");
        if ref_q.is_none() {
            ref_q = Some(q_got);
        }
    }

    // Z-up -> Y-up conversion maps (0, 0, 1) -> (0, 1, 0) while preserving exact length.
    let z_up_bvh = "HIERARCHY
ROOT Hips
{
  OFFSET 0 0 1.2
  CHANNELS 6 Xposition Yposition Zposition Zrotation Xrotation Yrotation
  End Site { OFFSET 0 0.3 0 }
}
MOTION
Frames: 1
Frame Time: 0.033333
0 0 1.2 0 0 0
";
    let parsed_z = parse_bvh(
        z_up_bvh,
        "zup",
        CoordinateConfig {
            unit_scale: UnitScale::METERS,
            up_axis: UpAxis::Z,
        },
    )
    .unwrap();
    let off = DVec3::from_array(parsed_z.rig.bones[0].rest_translation);
    assert!((off - DVec3::new(0.0, 1.2, 0.0)).length() < 1e-9);
}

#[test]
fn bvh_rejects_malformed_inputs() {
    let cases = [
        ("empty", ""),
        ("no_motion", "HIERARCHY\nROOT Hips {\n OFFSET 0 0 0\n CHANNELS 3 Xposition Yposition Zposition\n End Site { OFFSET 0 1 0 }\n}\n"),
        ("zero_frametime", "HIERARCHY\nROOT Hips {\n OFFSET 0 0 0\n CHANNELS 3 Xposition Yposition Zposition\n End Site { OFFSET 0 1 0 }\n}\nMOTION\nFrames: 1\nFrame Time: 0\n0 0 0\n"),
        ("neg_frametime", "HIERARCHY\nROOT Hips {\n OFFSET 0 0 0\n CHANNELS 3 Xposition Yposition Zposition\n End Site { OFFSET 0 1 0 }\n}\nMOTION\nFrames: 1\nFrame Time: -0.033\n0 0 0\n"),
        ("nan_value", "HIERARCHY\nROOT Hips {\n OFFSET 0 0 0\n CHANNELS 3 Xposition Yposition Zposition\n End Site { OFFSET 0 1 0 }\n}\nMOTION\nFrames: 1\nFrame Time: 0.033\n0 NaN 0\n"),
        ("inf_value", "HIERARCHY\nROOT Hips {\n OFFSET 0 0 0\n CHANNELS 3 Xposition Yposition Zposition\n End Site { OFFSET 0 1 0 }\n}\nMOTION\nFrames: 1\nFrame Time: 0.033\n0 inf 0\n"),
        ("truncated_frames", "HIERARCHY\nROOT Hips {\n OFFSET 0 0 0\n CHANNELS 3 Xposition Yposition Zposition\n End Site { OFFSET 0 1 0 }\n}\nMOTION\nFrames: 2\nFrame Time: 0.033\n0 0 0\n"),
        ("wrong_channel_count", "HIERARCHY\nROOT Hips {\n OFFSET 0 0 0\n CHANNELS 3 Xposition Yposition Zposition\n End Site { OFFSET 0 1 0 }\n}\nMOTION\nFrames: 1\nFrame Time: 0.033\n0 0\n"),
        ("dup_rot_axis", "HIERARCHY\nROOT Hips {\n OFFSET 0 0 0\n CHANNELS 3 Xrotation Xrotation Zrotation\n End Site { OFFSET 0 1 0 }\n}\nMOTION\nFrames: 1\nFrame Time: 0.033\n0 0 0\n"),
        ("dup_joint", "HIERARCHY\nROOT Hips {\n OFFSET 0 0 0\n CHANNELS 3 Xrotation Yrotation Zrotation\n JOINT Hips {\n OFFSET 0 1 0\n CHANNELS 3 Xrotation Yrotation Zrotation\n End Site { OFFSET 0 1 0 }\n }\n}\nMOTION\nFrames: 1\nFrame Time: 0.033\n0 0 0 0 0 0\n"),
        ("trailing_garbage", "HIERARCHY\nROOT Hips {\n OFFSET 0 0 0\n CHANNELS 3 Xposition Yposition Zposition\n End Site { OFFSET 0 1 0 }\n}\nMOTION\nFrames: 1\nFrame Time: 0.033\n0 0 0\nextra line\n"),
    ];
    for (label, text) in cases {
        assert!(
            parse_bvh(text, label, CoordinateConfig::METERS_Y_UP).is_err(),
            "expected error for malformed BVH case '{label}'"
        );
    }
}

#[test]
fn retarget_beats_naive_on_all_three_mismatched_rigs() {
    let bvh_text = make_human_walk_bvh(49, 1.0 / 30.0, "ZXY");
    let src = parse_bvh(&bvh_text, "human_walk", CoordinateConfig::METERS_Y_UP).unwrap();
    let cfg = RetargetConfig::default();

    let rigs = [build_short_rig(), build_titan_rig(), build_apose_rig()];
    for tgt in &rigs {
        let full = retarget_clip(&src.rig, &src.clip, tgt, &cfg).unwrap();
        let naive = retarget_clip_naive(&src.rig, &src.clip, tgt, &cfg).unwrap();

        let d = &full.diagnostics;
        // Evaluate naive on the exact same stance segments as full for apples-to-apples comparison.
        let nd = evaluate_against_contacts(
            tgt,
            &naive.poses,
            &naive.frame_times_s,
            &full.left_contacts,
            &full.right_contacts,
            cfg.foot_lock.contact.floor_y,
            cfg.foot_lock.sole_offset_y,
            naive.diagnostics.mapped_bones,
            naive.diagnostics.leg_length_ratio,
        );

        println!(
            "[{}] mapped={}/{} ratio={:.3} contacts=({}/{}) | FULL slip={:.4}mm (max {:.4}mm/f) drift={:.6}mm pen={:.4}mm h_err={:.4}mm knee={:.2}deg pelvis_drop={:.2}mm | NAIVE slip={:.2}mm (max {:.2}mm/f) pen={:.2}mm h_err={:.2}mm",
            tgt.name, d.mapped_bones, d.total_target_bones, d.leg_length_ratio,
            d.left_contact_frames, d.right_contact_frames,
            d.stance_foot_slip_total_mm, d.stance_foot_slip_max_mm_per_frame,
            d.max_bone_length_drift_mm, d.floor_penetration_max_mm, d.stance_sole_height_err_max_mm,
            d.knee_angle_max_deg_per_frame, d.pelvis_drop_max_mm,
            nd.stance_foot_slip_total_mm, nd.stance_foot_slip_max_mm_per_frame,
            nd.floor_penetration_max_mm, nd.stance_sole_height_err_max_mm
        );
        // Bone length preservation: exact constant rest lengths every frame (< 0.01 mm).
        assert!(
            d.max_bone_length_drift_mm < 0.01,
            "{}: bone drift {:.6} mm >= 0.01 mm",
            tgt.name,
            d.max_bone_length_drift_mm
        );
        // Zero floor penetration.
        assert!(
            d.floor_penetration_max_mm < 1e-3,
            "{}: floor pen {:.4} mm",
            tgt.name,
            d.floor_penetration_max_mm
        );
        // Stance foot slip strictly < 1 mm/frame!
        assert!(
            d.stance_foot_slip_max_mm_per_frame < 1.0,
            "{}: foot slip {:.4} mm/frame >= 1 mm",
            tgt.name,
            d.stance_foot_slip_max_mm_per_frame
        );
        // Planted foot sole stays strictly on the floor plane (< 1 mm vertical error).
        assert!(
            d.stance_sole_height_err_max_mm < 1.0,
            "{}: stance sole height err {:.4} mm >= 1 mm",
            tgt.name,
            d.stance_sole_height_err_max_mm
        );
        // Must detect actual planted foot stance segments.
        assert!(
            d.left_contact_frames + d.right_contact_frames >= 10,
            "{}: too few contact frames ({}/{})",
            tgt.name,
            d.left_contact_frames,
            d.right_contact_frames
        );
        // Knee continuity: no 180-deg flip or violent pop.
        assert!(
            d.knee_angle_max_deg_per_frame < 40.0,
            "{}: knee jump {:.2} deg/frame too high",
            tgt.name,
            d.knee_angle_max_deg_per_frame
        );
        // Regression proof: naive baseline fails stance foot slip, floor pen, or hover error.
        let naive_bad = nd.floor_penetration_max_mm > 10.0
            || nd.stance_foot_slip_total_mm > 10.0
            || nd.stance_sole_height_err_max_mm > 10.0;
        assert!(
            naive_bad,
            "{}: expected naive baseline to fail, got slip={:.2}mm floor_pen={:.2}mm height_err={:.2}mm",
            tgt.name, nd.stance_foot_slip_total_mm, nd.floor_penetration_max_mm, nd.stance_sole_height_err_max_mm
        );
    }
}

#[test]
fn apose_rest_pose_delta_preserves_rest_orientation() {
    let bvh_rest = "HIERARCHY
ROOT Hips
{
  OFFSET 0 0.95 0
  CHANNELS 6 Xposition Yposition Zposition Zrotation Xrotation Yrotation
  JOINT LeftUpperArm
  {
    OFFSET 0.20 0.45 0
    CHANNELS 3 Zrotation Xrotation Yrotation
    End Site { OFFSET 0.28 0 0 }
  }
}
MOTION
Frames: 1
Frame Time: 0.033333
0 0.95 0 0 0 0 0 0 0
";
    let src = parse_bvh(bvh_rest, "rest", CoordinateConfig::METERS_Y_UP).unwrap();
    let tgt = build_apose_rig();
    let mut cfg = RetargetConfig::default();
    cfg.foot_lock.enabled = false;

    let res = retarget_clip(&src.rig, &src.clip, &tgt, &cfg).unwrap();
    let naive = retarget_clip_naive(&src.rig, &src.clip, &tgt, &cfg).unwrap();

    let arm_idx = tgt.bone_index("Bip01_LeftUpperArm").unwrap();
    let (_, tgt_rest_rot) = tgt.rest_world_transforms();

    let err_full_deg = quat_angle_rad(res.poses[0].rotations[arm_idx], tgt_rest_rot[arm_idx]).to_degrees();
    let err_naive_deg = quat_angle_rad(naive.poses[0].rotations[arm_idx], tgt_rest_rot[arm_idx]).to_degrees();

    assert!(err_full_deg < 1e-6, "retarget altered A-pose rest arm by {err_full_deg} deg");
    assert!(err_naive_deg > 30.0, "naive should lose 35-deg A-pose offset, got {err_naive_deg} deg");
}

#[test]
fn two_bone_ik_exact_lengths_and_pole_stability() {
    let hip = DVec3::new(0.0, 0.9, 0.0);
    let (l1, l2) = (0.44, 0.43);
    for z in [-0.25, 0.0, 0.20] {
        let goal = DVec3::new(0.02, 0.12, z);
        let ik = solve_two_bone_ik(hip, l1, l2, goal, DVec3::Z, DVec3::Z);
        assert!(ik.reached);
        assert!((ik.knee_world.distance(hip) - l1).abs() < 1e-10);
        assert!((ik.ankle_world.distance(ik.knee_world) - l2).abs() < 1e-10);
        assert!(ik.ankle_world.distance(goal) < 1e-10);
        assert!(ik.knee_world.z >= goal.z.min(hip.z) - 1e-6, "knee bent backward!");
    }
}

#[test]
fn clip_def_and_skeleton_def_round_trip() {
    let bvh_text = make_human_walk_bvh(10, 1.0 / 30.0, "ZXY");
    let src = parse_bvh(&bvh_text, "rt_clip", CoordinateConfig::METERS_Y_UP).unwrap();
    let skel_def = skeleton_def_from_source_rig(&src.rig, "src_skel", SkelId(42)).unwrap();
    let rig_back = source_rig_from_skeleton_def(&skel_def).unwrap();
    assert_eq!(rig_back.bones.len(), src.rig.bones.len());

    let clip_def = clip_to_reze_def(&src.clip, ClipId(7), 30.0).unwrap();
    let clip_back = clip_from_reze_def(&clip_def).unwrap();
    assert_eq!(clip_back.tracks.len(), src.clip.tracks.len());
    assert!((clip_back.duration_s - src.clip.duration_s).abs() < 1e-9);
}

#[test]
fn gltf_cubic_spline_and_validation() {
    // Minimal embedded-base64 glTF with 2 keyframes: times [0.0, 1.0], translation CUBICSPLINE.
    let mut bin = Vec::<u8>::new();
    let times = [0.0_f32, 1.0_f32];
    for t in times {
        bin.extend_from_slice(&t.to_le_bytes());
    }
    // 2 keys * (in_tangent, value, out_tangent) * 3 floats
    let vals = [
        0.0_f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0,
        0.0_f32, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0,
    ];
    for v in vals {
        bin.extend_from_slice(&v.to_le_bytes());
    }
    let b64 = encode_b64(&bin);
    let doc = json!({
        "asset": {"version": "2.0"},
        "nodes": [{"name": "Hips", "translation": [0.0, 1.0, 0.0]}],
        "buffers": [{"uri": format!("data:application/octet-stream;base64,{b64}"), "byteLength": bin.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 8},
            {"buffer": 0, "byteOffset": 8, "byteLength": vals.len() * 4}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 2, "type": "SCALAR"},
            {"bufferView": 1, "componentType": 5126, "count": 6, "type": "VEC3"}
        ],
        "animations": [{
            "name": "bob",
            "samplers": [{"input": 0, "output": 1, "interpolation": "CUBICSPLINE"}],
            "channels": [{"sampler": 0, "target": {"node": 0, "path": "translation"}}]
        }]
    });
    let asset = parse_gltf_bytes(doc.to_string().as_bytes(), "bob", CoordinateConfig::METERS_Y_UP).unwrap();
    assert_eq!(asset.clips.len(), 1);
    let mid = asset.clips[0].sample_bone("Hips", 0.5).unwrap().unwrap();
    assert!((mid.translation[1] - 1.5).abs() < 1e-6);

    // Reject corrupt GLB header.
    let bad = b"glTF\x02\x00\x00\x00\xff\xff\x00\x00";
    assert!(parse_gltf_bytes(bad, "bad", CoordinateConfig::METERS_Y_UP).is_err());
}

#[test]
fn reused_nla_primitives_loop_root_motion_compress_and_slerp() {
    let q0 = DQuat::from_rotation_y(0.1);
    let q1 = -DQuat::from_rotation_y(0.2); // antipodal hemisphere
    let mid = quat_slerp_shortest(q0, q1, 0.5);
    assert!(quat_angle_rad(mid, DQuat::from_rotation_y(0.15)) < 1e-9);

    let mut tr = SrtTrack::new("Hips", Interpolation::Linear);
    for i in 0..=20 {
        let t = i as f64 * 0.05;
        tr.translations.push(SrtKey::new(t, [0.0, 0.9 + 0.05 * (t * 6.0).sin(), t * 1.2]));
        tr.rotations.push(SrtKey::new(t, DQuat::from_rotation_y(0.4 * t).to_array()));
    }
    let clip = AnimClip::new("walk", 1.0, vec![tr.clone()]).unwrap();
    let rm = extract_root_motion(&clip, "Hips", LockAxes::HORIZONTAL_YAW).unwrap();
    let end_p = rm.in_place_clip.sample_bone("Hips", 1.0).unwrap().unwrap();
    assert!(end_p.translation[2].abs() < 1e-9, "Z drift not removed");
    assert!(rm.root_trajectory.sample(1.0).unwrap().translation[2] > 1.19);

    let looped = make_seamless_loop(&clip, 0.25).unwrap();
    let s0 = looped.sample_bone("Hips", 0.0).unwrap().unwrap();
    let s1 = looped.sample_bone("Hips", 1.0).unwrap().unwrap();
    assert!((DVec3::from_array(s0.translation) - DVec3::from_array(s1.translation)).length() < 1e-6);

    let comp = compress_track(&tr, 0.002, 0.5, 0.001).unwrap();
    assert!(comp.translations.len() < tr.translations.len());
}

#[test]
fn explicit_override_mapping_works() {
    let src = SourceRig::new(
        "s",
        vec![SourceBone::new("weird_root", None, [0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0])],
    )
    .unwrap();
    let tgt = SourceRig::new(
        "t",
        vec![SourceBone::new("custom_pelvis", None, [0.0, 0.8, 0.0], [0.0, 0.0, 0.0, 1.0])],
    )
    .unwrap();
    let mut ov = BTreeMap::new();
    ov.insert("custom_pelvis".into(), "weird_root".into());
    let map = auto_map_bones(&src, &tgt, &ov).unwrap();
    assert_eq!(map.target_to_source.get(&0), Some(&0));
}

fn encode_b64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let a = c[0];
        let b = *c.get(1).unwrap_or(&0);
        let d = *c.get(2).unwrap_or(&0);
        out.push(TABLE[(a >> 2) as usize] as char);
        out.push(TABLE[(((a & 3) << 4) | (b >> 4)) as usize] as char);
        out.push(if c.len() > 1 { TABLE[(((b & 15) << 2) | (d >> 6)) as usize] as char } else { '=' });
        out.push(if c.len() > 2 { TABLE[(d & 63) as usize] as char } else { '=' });
    }
    out
}
