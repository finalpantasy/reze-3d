use reze_export::retarget::{auto_bone_map, canonical_bone_name, retarget_clip, RetargetOptions};
use reze_types::{
    ClipDef, ClipId, ClipInterpolation, ClipKeyframe, ClipPath, ClipTrack, JointDef, SkelId,
    SkeletonDef,
};
use std::f64::consts::FRAC_PI_2;

fn quat_axis(axis: [f64; 3], rad: f64) -> [f64; 4] {
    let (s, c) = (rad * 0.5).sin_cos();
    [axis[0] * s, axis[1] * s, axis[2] * s, c]
}

fn joint(name: &str, parent: Option<usize>, t: [f64; 3], r: [f64; 4]) -> JointDef {
    JointDef {
        name: name.to_string(),
        parent_index: parent,
        translation: t,
        rotation: r,
        scale: [1.0, 1.0, 1.0],
        inverse_bind_matrix: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        on_node: None,
    }
}

fn mixamo_tpose_rig() -> SkeletonDef {
    SkeletonDef {
        id: "src_mixamo".into(),
        handle: SkelId(1),
        joints: vec![
            joint("mixamorig:Hips", None, [0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
            joint("mixamorig:Spine", Some(0), [0.0, 0.25, 0.0], [0.0, 0.0, 0.0, 1.0]),
            joint("mixamorig:LeftArm", Some(1), [0.2, 0.2, 0.0], [0.0, 0.0, 0.0, 1.0]), // T-pose
            joint("mixamorig:LeftUpLeg", Some(0), [0.1, -0.05, 0.0], [0.0, 0.0, 0.0, 1.0]),
            joint("mixamorig:LeftFoot", Some(3), [0.0, -0.95, 0.0], [0.0, 0.0, 0.0, 1.0]),
        ],
    }
}

fn unreal_apose_tall_rig() -> SkeletonDef {
    // 1.5x taller rig with A-pose (-30 deg Z on upperarm_l) and Unreal bone names
    let apose_arm = quat_axis([0.0, 0.0, 1.0], (-30.0f64).to_radians());
    SkeletonDef {
        id: "dst_unreal".into(),
        handle: SkelId(2),
        joints: vec![
            joint("pelvis", None, [0.0, 1.5, 0.0], [0.0, 0.0, 0.0, 1.0]),
            joint("spine_01", Some(0), [0.0, 0.375, 0.0], [0.0, 0.0, 0.0, 1.0]),
            joint("upperarm_l", Some(1), [0.3, 0.3, 0.0], apose_arm),
            joint("thigh_l", Some(0), [0.15, -0.075, 0.0], [0.0, 0.0, 0.0, 1.0]),
            joint("foot_l", Some(3), [0.0, -1.425, 0.0], [0.0, 0.0, 0.0, 1.0]),
        ],
    }
}

#[test]
fn fuzzy_bone_matcher_handles_mixamo_blender_unreal_and_generic() {
    assert_eq!(canonical_bone_name("mixamorig:Hips"), Some("hips"));
    assert_eq!(canonical_bone_name("DEF-spine"), Some("hips"));
    assert_eq!(canonical_bone_name("pelvis"), Some("hips"));
    assert_eq!(canonical_bone_name("thigh_l"), Some("left_thigh"));
    assert_eq!(canonical_bone_name("left_upper_leg"), Some("left_thigh"));
    assert_eq!(canonical_bone_name("mixamorig:RightForeArm"), Some("right_forearm"));
    assert_eq!(canonical_bone_name("DEF-shin.R"), Some("right_shin"));

    let src = mixamo_tpose_rig();
    let dst = unreal_apose_tall_rig();
    let map = auto_bone_map(&src, &dst);
    assert_eq!(map.get("mixamorig:Hips").map(String::as_str), Some("pelvis"));
    assert_eq!(map.get("mixamorig:LeftArm").map(String::as_str), Some("upperarm_l"));
    assert_eq!(map.get("mixamorig:LeftUpLeg").map(String::as_str), Some("thigh_l"));
    assert_eq!(map.get("mixamorig:LeftFoot").map(String::as_str), Some("foot_l"));
}

#[test]
fn identical_rig_retarget_reproduces_exact_source_rotations() {
    let rig = mixamo_tpose_rig();
    let q_arm = quat_axis([1.0, 0.0, 0.0], FRAC_PI_2);
    let q_leg = quat_axis([1.0, 0.0, 0.0], -0.45);
    let clip = ClipDef {
        id: "walk".into(),
        handle: ClipId(1),
        duration_s: 1.0,
        tracks: vec![
            ClipTrack {
                node_id: "mixamorig:LeftArm".into(),
                path: ClipPath::Rotation,
                interpolation: ClipInterpolation::Linear,
                keyframes: vec![
                    ClipKeyframe { time_s: 0.0, value: vec![0.0, 0.0, 0.0, 1.0] },
                    ClipKeyframe { time_s: 1.0, value: q_arm.to_vec() },
                ],
            },
            ClipTrack {
                node_id: "mixamorig:LeftUpLeg".into(),
                path: ClipPath::Rotation,
                interpolation: ClipInterpolation::Linear,
                keyframes: vec![
                    ClipKeyframe { time_s: 0.0, value: vec![0.0, 0.0, 0.0, 1.0] },
                    ClipKeyframe { time_s: 1.0, value: q_leg.to_vec() },
                ],
            },
        ],
    };

    let res = retarget_clip(&rig, &rig, &clip, &RetargetOptions { clamp_floor: false, ..Default::default() }).unwrap();
    assert!((res.hip_scale - 1.0).abs() < 1e-6);

    for (name, expected) in [("mixamorig:LeftArm", q_arm), ("mixamorig:LeftUpLeg", q_leg)] {
        let tr = res
            .clip
            .tracks
            .iter()
            .find(|t| t.node_id == name && t.path == ClipPath::Rotation)
            .expect("retargeted track");
        let got = &tr.keyframes[1].value;
        let dot = got[0] * expected[0] + got[1] * expected[1] + got[2] * expected[2] + got[3] * expected[3];
        assert!(1.0 - dot.abs() < 1e-5, "{name}: expected {expected:?}, got {got:?}");
    }
}

#[test]
fn tpose_to_apose_tall_rig_scales_stride_and_clamps_floor() {
    let src = mixamo_tpose_rig();
    let dst = unreal_apose_tall_rig();
    // Source dips hips down by 0.20 m (pushing foot below y=0) and strides +1.0 m along Z.
    let clip = ClipDef {
        id: "stride_dip".into(),
        handle: ClipId(2),
        duration_s: 1.0,
        tracks: vec![
            ClipTrack {
                node_id: "mixamorig:Hips".into(),
                path: ClipPath::Translation,
                interpolation: ClipInterpolation::Linear,
                keyframes: vec![
                    ClipKeyframe { time_s: 0.0, value: vec![0.0, 1.0, 0.0] },
                    ClipKeyframe { time_s: 1.0, value: vec![0.0, 0.8, 1.0] },
                ],
            },
            ClipTrack {
                node_id: "mixamorig:LeftArm".into(),
                path: ClipPath::Rotation,
                interpolation: ClipInterpolation::Linear,
                keyframes: vec![
                    ClipKeyframe { time_s: 0.0, value: vec![0.0, 0.0, 0.0, 1.0] },
                    ClipKeyframe { time_s: 1.0, value: quat_axis([1.0, 0.0, 0.0], FRAC_PI_2).to_vec() },
                ],
            },
        ],
    };

    let res = retarget_clip(&src, &dst, &clip, &RetargetOptions::default()).unwrap();
    assert!((res.hip_scale - 1.5).abs() < 1e-6, "expected 1.5x hip scale, got {}", res.hip_scale);
    // Floor clamp must have lifted the dipping foot back to y >= 0.0.
    assert!(res.max_floor_lift >= 0.29, "expected ~0.30m floor lift, got {}", res.max_floor_lift);

    let root_tr = res
        .clip
        .tracks
        .iter()
        .find(|t| t.node_id == "pelvis" && t.path == ClipPath::Translation)
        .expect("pelvis translation");
    let end_pos = &root_tr.keyframes[1].value;
    // Z stride scaled 1.5x (0.0 -> 1.5 m), Y clamped so foot stays on y = 0.0 (pelvis >= 1.5 m).
    assert!((end_pos[2] - 1.5).abs() < 1e-5, "expected Z=1.5, got {}", end_pos[2]);
    assert!(end_pos[1] >= 1.5 - 1e-5, "pelvis dipped so foot went underground: y={}", end_pos[1]);
}

#[test]
fn retarget_refuses_zero_quat_nan_and_empty_map() {
    let src = mixamo_tpose_rig();
    let dst = unreal_apose_tall_rig();

    // 1. Empty map (auto_match = false, empty bone_map)
    let ok_clip = ClipDef { id: "c".into(), handle: ClipId(1), duration_s: 1.0, tracks: Vec::new() };
    assert!(retarget_clip(
        &src,
        &dst,
        &ok_clip,
        &RetargetOptions { auto_match: false, ..Default::default() }
    )
    .is_err());

    // 2. Zero quaternion in track
    let zero_q_clip = ClipDef {
        id: "bad_q".into(),
        handle: ClipId(2),
        duration_s: 1.0,
        tracks: vec![ClipTrack {
            node_id: "mixamorig:LeftArm".into(),
            path: ClipPath::Rotation,
            interpolation: ClipInterpolation::Linear,
            keyframes: vec![ClipKeyframe { time_s: 0.0, value: vec![0.0, 0.0, 0.0, 0.0] }],
        }],
    };
    assert!(retarget_clip(&src, &dst, &zero_q_clip, &RetargetOptions::default()).is_err());

    // 3. NaN translation in source skeleton
    let mut nan_src = src.clone();
    nan_src.joints[0].translation[1] = f64::NAN;
    assert!(retarget_clip(&nan_src, &dst, &ok_clip, &RetargetOptions::default()).is_err());
}
