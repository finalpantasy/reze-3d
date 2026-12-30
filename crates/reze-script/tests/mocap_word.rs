use reze_mocap::{
    parse_bvh, retarget_clip, CoordinateConfig, RetargetConfig, SourceBone, SourceRig,
};
use reze_script::compile_in;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reze-mocap-word-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn biped_walk_bvh() -> String {
    let mut s = String::from(
        "HIERARCHY
ROOT Hips
{
  OFFSET 0.0 0.90 0.0
  CHANNELS 6 Xposition Yposition Zposition Zrotation Xrotation Yrotation
  JOINT Spine
  {
    OFFSET 0.0 0.30 0.0
    CHANNELS 3 Zrotation Xrotation Yrotation
    End Site { OFFSET 0.0 0.30 0.0 }
  }
  JOINT LeftUpperLeg
  {
    OFFSET 0.10 0.0 0.0
    CHANNELS 3 Zrotation Xrotation Yrotation
    JOINT LeftLowerLeg
    {
      OFFSET 0.0 -0.45 0.0
      CHANNELS 3 Zrotation Xrotation Yrotation
      JOINT LeftFoot
      {
        OFFSET 0.0 -0.45 0.0
        CHANNELS 3 Zrotation Xrotation Yrotation
        End Site { OFFSET 0.0 0.0 0.12 }
      }
    }
  }
  JOINT RightUpperLeg
  {
    OFFSET -0.10 0.0 0.0
    CHANNELS 3 Zrotation Xrotation Yrotation
    JOINT RightLowerLeg
    {
      OFFSET 0.0 -0.45 0.0
      CHANNELS 3 Zrotation Xrotation Yrotation
      JOINT RightFoot
      {
        OFFSET 0.0 -0.45 0.0
        CHANNELS 3 Zrotation Xrotation Yrotation
        End Site { OFFSET 0.0 0.0 0.12 }
      }
    }
  }
}
MOTION
Frames: 16
Frame Time: 0.05
",
    );
    for i in 0..16 {
        let phase = i as f64 / 16.0 * std::f64::consts::TAU;
        let z = i as f64 * 0.03;
        let l_hip = 18.0 * phase.sin();
        let l_knee = (-15.0 * (phase.sin()).max(0.0)).min(0.0);
        let r_hip = -l_hip;
        let r_knee = (-15.0 * (-phase.sin()).max(0.0)).min(0.0);
        let hip_y = 0.89 + 0.015 * (2.0 * phase).cos().abs();
        s.push_str(&format!(
            "0.0 {hip_y:.4} {z:.4} 0 0 0  0 0 0  0 {l_hip:.2} 0  0 {l_knee:.2} 0  0 0 0  0 {r_hip:.2} 0  0 {r_knee:.2} 0  0 0 0\n"
        ));
    }
    s
}

fn quad_walk_bvh() -> String {
    let mut s = String::from(
        "HIERARCHY
ROOT Hips
{
  OFFSET 0.0 0.50 0.0
  CHANNELS 6 Xposition Yposition Zposition Zrotation Xrotation Yrotation
  JOINT Chest
  {
    OFFSET 0.0 0.0 0.60
    CHANNELS 3 Zrotation Xrotation Yrotation
    JOINT front_upper_l
    {
      OFFSET 0.12 0.0 0.0
      CHANNELS 3 Zrotation Xrotation Yrotation
      JOINT front_lower_l
      {
        OFFSET 0.0 -0.25 0.0
        CHANNELS 3 Zrotation Xrotation Yrotation
        JOINT front_foot_l
        {
          OFFSET 0.0 -0.25 0.0
          CHANNELS 3 Zrotation Xrotation Yrotation
          End Site { OFFSET 0.0 0.0 0.06 }
        }
      }
    }
    JOINT front_upper_r
    {
      OFFSET -0.12 0.0 0.0
      CHANNELS 3 Zrotation Xrotation Yrotation
      JOINT front_lower_r
      {
        OFFSET 0.0 -0.25 0.0
        CHANNELS 3 Zrotation Xrotation Yrotation
        JOINT front_foot_r
        {
          OFFSET 0.0 -0.25 0.0
          CHANNELS 3 Zrotation Xrotation Yrotation
          End Site { OFFSET 0.0 0.0 0.06 }
        }
      }
    }
  }
  JOINT back_upper_l
  {
    OFFSET 0.12 0.0 0.0
    CHANNELS 3 Zrotation Xrotation Yrotation
    JOINT back_lower_l
    {
      OFFSET 0.0 -0.25 0.0
      CHANNELS 3 Zrotation Xrotation Yrotation
      JOINT back_foot_l
      {
        OFFSET 0.0 -0.25 0.0
        CHANNELS 3 Zrotation Xrotation Yrotation
        End Site { OFFSET 0.0 0.0 0.06 }
      }
    }
  }
  JOINT back_upper_r
  {
    OFFSET -0.12 0.0 0.0
    CHANNELS 3 Zrotation Xrotation Yrotation
    JOINT back_lower_r
    {
      OFFSET 0.0 -0.25 0.0
      CHANNELS 3 Zrotation Xrotation Yrotation
      JOINT back_foot_r
      {
        OFFSET 0.0 -0.25 0.0
        CHANNELS 3 Zrotation Xrotation Yrotation
        End Site { OFFSET 0.0 0.0 0.06 }
      }
    }
  }
}
MOTION
Frames: 16
Frame Time: 0.05
",
    );
    for i in 0..16 {
        let phase = i as f64 / 16.0 * std::f64::consts::TAU;
        let z = i as f64 * 0.025;
        let fl = 14.0 * phase.sin();
        let fr = -fl;
        let bl = -fl;
        let br = fl;
        let hip_y = 0.495 + 0.01 * (2.0 * phase).cos().abs();
        s.push_str(&format!(
            "0.0 {hip_y:.4} {z:.4} 0 0 0  0 0 0  0 {fl:.2} 0  0 -8 0  0 0 0  0 {fr:.2} 0  0 -8 0  0 0 0  0 {bl:.2} 0  0 -8 0  0 0 0  0 {br:.2} 0  0 -8 0  0 0 0\n"
        ));
    }
    s
}

#[test]
fn mocap_word_compiles_biped_and_quadruped_with_loop_and_locked_feet() {
    let dir = temp_dir("both");
    let biped_bvh = biped_walk_bvh();
    let quad_bvh = quad_walk_bvh();
    fs::write(dir.join("biped_walk.bvh"), &biped_bvh).unwrap();
    fs::write(dir.join("quad_walk.bvh"), &quad_bvh).unwrap();

    let biped_rz = r#"
let torso = box(30cm, 45cm, 20cm) |> move(0m, 1.12m, 0m)
show torso
skeleton hero on body {
    chain spine 2 = [0m, 0.90m, 0m] [0m, 1.40m, 0m]
    both leg leg on spine_1 = [10cm, 0.90m, 0m] [10cm, 0.45m, 4cm] [10cm, 0.0m, 0m]
}
clip walk on hero = mocap("biped_walk.bvh", loop: true, feet: true)
"#;
    let compiled = compile_in(biped_rz, &[], &dir).expect("biped mocap script should compile");
    let clip = compiled
        .commands
        .iter()
        .find(|c| c["op"] == "create_clip" && c["id"] == "walk")
        .expect("walk clip emitted");
    assert!(clip["tracks"].as_array().unwrap().len() >= 4);

    let quad_rz = r#"
let body_box = box(30cm, 25cm, 70cm) |> move(0m, 0.55m, 0.30m)
show body_box
skeleton dog on body {
    chain spine 2 = [0m, 0.50m, 0m] [0m, 0.50m, 0.60m]
    both leg front on spine_2 = [12cm, 0.50m, 0.60m] [12cm, 0.25m, 0.64m] [12cm, 0.0m, 0.60m]
    both leg back on spine_1 = [12cm, 0.50m, 0m] [12cm, 0.25m, 4cm] [12cm, 0.0m, 0m]
}
clip walk on dog = mocap("quad_walk.bvh", loop: true, feet: true)
"#;
    let compiled_q = compile_in(quad_rz, &[], &dir).expect("quad mocap script should compile");
    let clip_q = compiled_q
        .commands
        .iter()
        .find(|c| c["op"] == "create_clip" && c["id"] == "walk")
        .expect("quad walk clip emitted");
    assert!(clip_q["tracks"].as_array().unwrap().len() >= 8);

    // Check planted foot slip < 2 mm directly via reze_mocap retarget diagnostics.
    let parsed_q = parse_bvh(&quad_bvh, "quad", CoordinateConfig::METERS_Y_UP).unwrap();
    let quad_tgt = SourceRig::new(
        "dog",
        vec![
            SourceBone { name: "spine_0".into(), parent_index: None, rest_translation: [0.0, 0.50, 0.0], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
            SourceBone { name: "spine_1".into(), parent_index: Some(0), rest_translation: [0.0, 0.0, 0.60], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
            SourceBone { name: "front_upper_l".into(), parent_index: Some(1), rest_translation: [0.12, 0.0, 0.0], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
            SourceBone { name: "front_lower_l".into(), parent_index: Some(2), rest_translation: [0.0, -0.25, 0.0], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
            SourceBone { name: "front_foot_l".into(), parent_index: Some(3), rest_translation: [0.0, -0.25, 0.0], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
            SourceBone { name: "front_upper_r".into(), parent_index: Some(1), rest_translation: [-0.12, 0.0, 0.0], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
            SourceBone { name: "front_lower_r".into(), parent_index: Some(5), rest_translation: [0.0, -0.25, 0.0], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
            SourceBone { name: "front_foot_r".into(), parent_index: Some(6), rest_translation: [0.0, -0.25, 0.0], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
            SourceBone { name: "back_upper_l".into(), parent_index: Some(0), rest_translation: [0.12, 0.0, 0.0], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
            SourceBone { name: "back_lower_l".into(), parent_index: Some(8), rest_translation: [0.0, -0.25, 0.0], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
            SourceBone { name: "back_foot_l".into(), parent_index: Some(9), rest_translation: [0.0, -0.25, 0.0], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
            SourceBone { name: "back_upper_r".into(), parent_index: Some(0), rest_translation: [-0.12, 0.0, 0.0], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
            SourceBone { name: "back_lower_r".into(), parent_index: Some(11), rest_translation: [0.0, -0.25, 0.0], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
            SourceBone { name: "back_foot_r".into(), parent_index: Some(12), rest_translation: [0.0, -0.25, 0.0], rest_rotation: [0.0, 0.0, 0.0, 1.0], rest_scale: [1.0; 3], end_offset: None },
        ],
    )
    .unwrap();
    let res = retarget_clip(&parsed_q.rig, &parsed_q.clip, &quad_tgt, &RetargetConfig::default()).unwrap();
    assert!(
        res.diagnostics.stance_foot_slip_max_mm_per_frame < 2.0,
        "quad foot slip too high: {:?}",
        res.diagnostics
    );

    // Negative check: unknown option fails with a line-numbered error.
    let bad = compile_in(
        "show box(10cm, 10cm, 10cm)\nskeleton s on body { chain spine 2 = [0m, 0m, 0m] [0m, 1m, 0m] }\nclip w on s = mocap(\"biped_walk.bvh\", bogus: 1)\n",
        &[],
        &dir,
    );
    let err = bad.err().expect("unknown mocap option should fail");
    assert!(err.contains("unknown option 'bogus'"), "{err}");

    let _ = fs::remove_dir_all(&dir);
    let _: Option<Value> = None;
}

#[test]
fn three_point_biped_respects_floor_height_via_synthetic_ankle() {
    let dir = temp_dir("floor3");
    fs::write(dir.join("biped_walk.bvh"), biped_walk_bvh()).unwrap();
    let make_rz = |floor_arg: &str| {
        format!(
            r#"
let torso = box(30cm, 45cm, 20cm) |> move(0m, 1.12m, 0m)
show torso
skeleton hero on body {{
    chain spine 2 = [0m, 0.90m, 0m] [0m, 1.40m, 0m]
    both leg leg on spine_1 = [10cm, 0.90m, 0m] [10cm, 0.45m, 4cm] [10cm, 0.0m, 0m]
}}
clip walk on hero = mocap("biped_walk.bvh", loop: true, feet: true{floor_arg})
"#
        )
    };
    let root_y = |rz: &str| -> f64 {
        let c = compile_in(rz, &[], &dir).expect("compile");
        let clip = c.commands.iter().find(|v| v["op"] == "create_clip" && v["id"] == "walk").unwrap();
        let tr = clip["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["path"] == "translation" && t["node_id"] == "hero::root")
            .expect("hero::root translation track");
        tr["keyframes"][0]["value"][1].as_f64().unwrap()
    };
    let y0 = root_y(&make_rz(""));
    let y10 = root_y(&make_rz(", floor: 10cm"));
    assert!(
        ((y10 - y0) - 0.10).abs() < 0.02,
        "expected floor: 10cm to raise root Y by ~0.10m on 3-point legs: y0={y0}, y10={y10}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn loop_with_locked_feet_closes_seam_cleanly() {
    let dir = temp_dir("loop_seam");
    fs::write(dir.join("biped_walk.bvh"), biped_walk_bvh()).unwrap();
    let rz = r#"
let torso = box(30cm, 45cm, 20cm) |> move(0m, 1.12m, 0m)
show torso
skeleton hero on body {
    chain spine 2 = [0m, 0.90m, 0m] [0m, 1.40m, 0m]
    both leg leg on spine_1 = [10cm, 0.90m, 0m] [10cm, 0.45m, 4cm] [10cm, 0.0m, 0m]
}
clip walk on hero = mocap("biped_walk.bvh", loop: true, feet: true)
"#;
    let compiled = compile_in(rz, &[], &dir).expect("loop+feet script should compile");
    let clip = compiled
        .commands
        .iter()
        .find(|c| c["op"] == "create_clip" && c["id"] == "walk")
        .expect("walk clip emitted");
    let tracks = clip["tracks"].as_array().expect("tracks array");
    assert!(!tracks.is_empty());
    for tr in tracks {
        let keys = tr["keyframes"].as_array().expect("keyframes");
        let first: Vec<f64> = keys.first().unwrap()["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        let last: Vec<f64> = keys.last().unwrap()["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        let path = tr["path"].as_str().unwrap();
        let err = if path == "rotation" && first.len() == 4 {
            let pos = first.iter().zip(&last).map(|(a, b)| (a - b).abs()).fold(0.0f64, f64::max);
            let neg = first.iter().zip(&last).map(|(a, b)| (a + b).abs()).fold(0.0f64, f64::max);
            pos.min(neg)
        } else {
            first.iter().zip(&last).map(|(a, b)| (a - b).abs()).fold(0.0f64, f64::max)
        };
        assert!(
            err < 1e-4,
            "loop seam mismatch on {} {path}: err={err}, first={first:?}, last={last:?}",
            tr["node_id"]
        );
    }
    let _ = fs::remove_dir_all(&dir);
}
