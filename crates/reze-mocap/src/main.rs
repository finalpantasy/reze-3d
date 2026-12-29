//! Small CLI for `reze-mocap`: inspect, retarget BVH/glTF clips to `reze_types::ClipDef`, and export reports.

use reze_mocap::{
    clip_to_reze_def, parse_bvh_file, parse_gltf_file, retarget_clip, retarget_clip_naive,
    source_rig_from_skeleton_def, write_pose_strip_glb, CoordinateConfig, RetargetConfig,
    SourceRig, UnitScale, UpAxis,
};
use reze_types::{ClipId, SkeletonDef};
use std::path::Path;
use std::process::ExitCode;

fn usage() {
    eprintln!(
        "usage:
  reze-mocap inspect --input FILE [--unit-scale F] [--up y|z]
  reze-mocap retarget --input FILE --target SKEL.json --out CLIP.json [--report REPORT.json] [--preview-glb OUT.glb] [--naive] [--no-foot-lock] [--floor-y F] [--unit-scale F] [--up y|z]"
    );
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        usage();
        return Err("missing subcommand".into());
    };

    let mut input: Option<String> = None;
    let mut target: Option<String> = None;
    let mut out: Option<String> = None;
    let mut report: Option<String> = None;
    let mut preview_glb: Option<String> = None;
    let mut naive = false;
    let mut no_foot_lock = false;
    let mut floor_y = 0.0_f64;
    let mut unit_scale = 1.0_f64;
    let mut up_axis = UpAxis::Y;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--input" => {
                i += 1;
                input = Some(args.get(i).ok_or("--input needs a value")?.clone());
            }
            "--target" => {
                i += 1;
                target = Some(args.get(i).ok_or("--target needs a value")?.clone());
            }
            "--out" => {
                i += 1;
                out = Some(args.get(i).ok_or("--out needs a value")?.clone());
            }
            "--report" => {
                i += 1;
                report = Some(args.get(i).ok_or("--report needs a value")?.clone());
            }
            "--preview-glb" => {
                i += 1;
                preview_glb = Some(args.get(i).ok_or("--preview-glb needs a value")?.clone());
            }
            "--naive" => naive = true,
            "--no-foot-lock" => no_foot_lock = true,
            "--floor-y" => {
                i += 1;
                floor_y = args
                    .get(i)
                    .ok_or("--floor-y needs a value")?
                    .parse()
                    .map_err(|_| "invalid --floor-y")?;
            }
            "--unit-scale" => {
                i += 1;
                unit_scale = args
                    .get(i)
                    .ok_or("--unit-scale needs a value")?
                    .parse()
                    .map_err(|_| "invalid --unit-scale")?;
            }
            "--up" => {
                i += 1;
                up_axis = match args.get(i).ok_or("--up needs a value")?.to_ascii_lowercase().as_str() {
                    "y" => UpAxis::Y,
                    "z" => UpAxis::Z,
                    other => return Err(format!("invalid --up '{other}', use y or z")),
                };
            }
            "-h" | "--help" => {
                usage();
                return Ok(());
            }
            other => return Err(format!("unknown flag '{other}'")),
        }
        i += 1;
    }

    let coords = CoordinateConfig {
        unit_scale: UnitScale {
            meters_per_unit: unit_scale,
        },
        up_axis,
    };
    let input_path = input.ok_or("missing --input")?;
    let (src_rig, src_clip) = load_source(&input_path, coords)?;

    match cmd {
        "inspect" => {
            println!(
                "clip={} duration_s={:.4} joints={} tracks={}",
                src_clip.name,
                src_clip.duration_s,
                src_rig.bones.len(),
                src_clip.tracks.len()
            );
            for b in &src_rig.bones {
                println!(
                    "  joint={} parent={:?} offset={:?}",
                    b.name, b.parent_index, b.rest_translation
                );
            }
            Ok(())
        }
        "retarget" => {
            let target_path = target.ok_or("missing --target")?;
            let out_path = out.ok_or("missing --out")?;
            let tgt_rig = load_target_rig(&target_path)?;
            let mut cfg = RetargetConfig::default();
            cfg.foot_lock.contact.floor_y = floor_y;
            if no_foot_lock {
                cfg.foot_lock.enabled = false;
            }

            let res = if naive {
                retarget_clip_naive(&src_rig, &src_clip, &tgt_rig, &cfg)
            } else {
                retarget_clip(&src_rig, &src_clip, &tgt_rig, &cfg)
            }
            .map_err(|e| e.to_string())?;

            let clip_def = clip_to_reze_def(&res.clip, ClipId(1), 60.0).map_err(|e| e.to_string())?;
            let json = serde_json::to_string_pretty(&clip_def)
                .map_err(|e| format!("failed to serialize ClipDef: {e}"))?;
            write_text(&out_path, &json)?;

            if let Some(rp) = report {
                let rj = serde_json::to_string_pretty(&res.diagnostics)
                    .map_err(|e| format!("failed to serialize report: {e}"))?;
                write_text(&rp, &rj)?;
            }

            if let Some(pg) = preview_glb {
                let base = retarget_clip_naive(&src_rig, &src_clip, &tgt_rig, &cfg)
                    .map_err(|e| e.to_string())?;
                let n = res.poses.len();
                let picks: Vec<usize> = (0..5)
                    .map(|k| if n <= 1 { 0 } else { (k * (n - 1)) / 4 })
                    .collect();
                write_pose_strip_glb(
                    &tgt_rig,
                    &base.poses,
                    &res.poses,
                    &picks,
                    floor_y,
                    0.04,
                    0.95,
                    pg,
                )
                .map_err(|e| e.to_string())?;
            }

            println!(
                "wrote {} ({} bytes) | mapped={}/{} slip_total={:.4}mm slip_max={:.4}mm bone_drift={:.6}mm floor_pen={:.4}mm knee_jump={:.2}deg",
                out_path,
                json.len(),
                res.diagnostics.mapped_bones,
                res.diagnostics.total_target_bones,
                res.diagnostics.stance_foot_slip_total_mm,
                res.diagnostics.stance_foot_slip_max_mm_per_frame,
                res.diagnostics.max_bone_length_drift_mm,
                res.diagnostics.floor_penetration_max_mm,
                res.diagnostics.knee_angle_max_deg_per_frame
            );
            Ok(())
        }
        other => {
            usage();
            Err(format!("unknown subcommand '{other}'"))
        }
    }
}

fn load_source(
    path: &str,
    coords: CoordinateConfig,
) -> Result<(SourceRig, reze_mocap::AnimClip), String> {
    let p = Path::new(path);
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "bvh" => {
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("bvh_clip")
                .to_string();
            let bvh = parse_bvh_file(p, stem, coords).map_err(|e| e.to_string())?;
            Ok((bvh.rig, bvh.clip))
        }
        "gltf" | "glb" => {
            let asset = parse_gltf_file(p, coords).map_err(|e| e.to_string())?;
            let rig = asset
                .rigs
                .into_iter()
                .next()
                .unwrap_or(asset.node_rig);
            let clip = asset
                .clips
                .into_iter()
                .next()
                .ok_or_else(|| format!("glTF '{path}' contains no animations"))?;
            Ok((rig, clip))
        }
        _ => Err(format!("unsupported input extension '.{ext}', expected .bvh, .gltf, or .glb")),
    }
}

fn load_target_rig(path: &str) -> Result<SourceRig, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read target skeleton '{path}': {e}"))?;
    if let Ok(rig) = serde_json::from_str::<SourceRig>(&text) {
        rig.validate().map_err(|e| e.to_string())?;
        return Ok(rig);
    }
    let skel: SkeletonDef = serde_json::from_str(&text)
        .map_err(|e| format!("target skeleton '{path}' is neither SourceRig nor SkeletonDef JSON: {e}"))?;
    source_rig_from_skeleton_def(&skel).map_err(|e| e.to_string())
}

fn write_text(path: &str, text: &str) -> Result<(), String> {
    let p = Path::new(path);
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create '{}': {e}", parent.display()))?;
        }
    }
    std::fs::write(p, text).map_err(|e| format!("cannot write '{path}': {e}"))
}
