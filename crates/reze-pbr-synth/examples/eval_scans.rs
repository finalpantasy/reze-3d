//! Evaluate `reze-pbr-synth` on 10 real CC0 scan photos (including hard stress cases).
//!
//! Usage:
//!   cargo run --release -p reze-pbr-synth --example eval_scans -- \
//!     --scans-dir <SCANS_DIR> --out-dir <OUT_DIR> [--size 512]

use std::path::PathBuf;
use std::process::ExitCode;

use reze_pbr_synth::{
    build_preview_glb, delight, encode_png_gray8, encode_png_rgb8, encode_pbr_pngs,
    load_image_linear, load_image_u8, maps, resize_area, save_png_srgb, synthesize, tile,
    write_diagnostic_sheet, write_pbr_bundle, MaterialClass, PbrPngBytes, RgbImage, SynthConfig,
    SynthError,
};
use serde::Serialize;

#[derive(Clone, Copy)]
enum Transform {
    Raw,
    HardShadow,
    WetSpecular,
    SlantedView,
}

struct CaseDef {
    id: &'static str,
    scan_dir: &'static str,
    source_kind: &'static str,
    class: MaterialClass,
    transform: Transform,
    has_arm: bool,
    has_ao: bool,
    has_rough: bool,
    has_metal: bool,
    has_height: bool,
    gt_is_dx: bool,
    crop_x0: f32,
    crop_y0: f32,
    crop_frac: f32,
}

const CASES: &[CaseDef] = &[
    CaseDef {
        id: "01_red_brick",
        scan_dir: "red_brick",
        source_kind: "raw (Poly Haven CC0, masonry)",
        class: MaterialClass::Masonry,
        transform: Transform::Raw,
        has_arm: true,
        has_ao: false,
        has_rough: false,
        has_metal: false,
        has_height: true,
        gt_is_dx: false,
        crop_x0: 0.09,
        crop_y0: 0.07,
        crop_frac: 0.78,
    },
    CaseDef {
        id: "02_weathered_brown_planks",
        scan_dir: "weathered_brown_planks",
        source_kind: "raw (Poly Haven CC0, wood)",
        class: MaterialClass::Wood,
        transform: Transform::Raw,
        has_arm: true,
        has_ao: false,
        has_rough: false,
        has_metal: false,
        has_height: true,
        gt_is_dx: false,
        crop_x0: 0.11,
        crop_y0: 0.08,
        crop_frac: 0.78,
    },
    CaseDef {
        id: "03_asphalt_02",
        scan_dir: "asphalt_02",
        source_kind: "raw (Poly Haven CC0, asphalt)",
        class: MaterialClass::Concrete,
        transform: Transform::Raw,
        has_arm: true,
        has_ao: false,
        has_rough: false,
        has_metal: false,
        has_height: true,
        gt_is_dx: false,
        crop_x0: 0.10,
        crop_y0: 0.10,
        crop_frac: 0.78,
    },
    CaseDef {
        id: "04_metal_plate",
        scan_dir: "metal_plate",
        source_kind: "raw (Poly Haven CC0, bare metal)",
        class: MaterialClass::BareMetal,
        transform: Transform::Raw,
        has_arm: true,
        has_ao: false,
        has_rough: false,
        has_metal: false,
        has_height: true,
        gt_is_dx: false,
        crop_x0: 0.08,
        crop_y0: 0.12,
        crop_frac: 0.78,
    },
    CaseDef {
        id: "05_bark_brown_02",
        scan_dir: "bark_brown_02",
        source_kind: "raw (Poly Haven CC0, organic bark)",
        class: MaterialClass::Soil,
        transform: Transform::Raw,
        has_arm: true,
        has_ao: false,
        has_rough: false,
        has_metal: false,
        has_height: true,
        gt_is_dx: false,
        crop_x0: 0.07,
        crop_y0: 0.11,
        crop_frac: 0.78,
    },
    CaseDef {
        id: "06_denim_fabric",
        scan_dir: "denim_fabric",
        source_kind: "raw (Poly Haven CC0, fabric)",
        class: MaterialClass::Fabric,
        transform: Transform::Raw,
        has_arm: true,
        has_ao: false,
        has_rough: false,
        has_metal: false,
        has_height: true,
        gt_is_dx: false,
        crop_x0: 0.12,
        crop_y0: 0.06,
        crop_frac: 0.78,
    },
    CaseDef {
        id: "07_diamondplate008c_pattern",
        scan_dir: "diamondplate008c",
        source_kind: "raw hard-case (ambientCG CC0, stamped geometric pattern)",
        class: MaterialClass::BareMetal,
        transform: Transform::Raw,
        has_arm: false,
        has_ao: true,
        has_rough: true,
        has_metal: true,
        has_height: true,
        gt_is_dx: true,
        crop_x0: 0.08,
        crop_y0: 0.09,
        crop_frac: 0.78,
    },
    CaseDef {
        id: "08_brick_pavement_02_shadow",
        scan_dir: "brick_pavement_02",
        source_kind: "derived hard-case (strong diagonal cast shadow on Poly Haven brick_pavement_02)",
        class: MaterialClass::Masonry,
        transform: Transform::HardShadow,
        has_arm: true,
        has_ao: false,
        has_rough: false,
        has_metal: false,
        has_height: true,
        gt_is_dx: false,
        crop_x0: 0.09,
        crop_y0: 0.09,
        crop_frac: 0.78,
    },
    CaseDef {
        id: "09_blue_metal_plate_wet",
        scan_dir: "blue_metal_plate",
        source_kind: "derived hard-case (wet puddle + glossy specular highlight on Poly Haven blue_metal_plate)",
        class: MaterialClass::PaintedMetal,
        transform: Transform::WetSpecular,
        has_arm: true,
        has_ao: false,
        has_rough: false,
        has_metal: false,
        has_height: true,
        gt_is_dx: false,
        crop_x0: 0.10,
        crop_y0: 0.08,
        crop_frac: 0.78,
    },
    CaseDef {
        id: "10_brick_wall_006_slanted",
        scan_dir: "brick_wall_006",
        source_kind: "derived hard-case (35 deg perspective tilt on Poly Haven brick_wall_006)",
        class: MaterialClass::Masonry,
        transform: Transform::SlantedView,
        has_arm: true,
        has_ao: false,
        has_rough: false,
        has_metal: false,
        has_height: true,
        gt_is_dx: false,
        crop_x0: 0.0,
        crop_y0: 0.0,
        crop_frac: 1.0,
    },
];

#[derive(Serialize)]
struct CaseReport {
    id: String,
    scan_dir: String,
    source_kind: String,
    material_class: String,
    size: usize,
    input_illum_cov: f32,
    output_illum_cov: f32,
    input_quad_spread: f32,
    output_quad_spread: f32,
    chroma_shift: f32,
    baseline_wrap_ratio: f32,
    synth_wrap_ratio: f32,
    cut_seam_ratio: f32,
    gt_normal_convention: String,
    gt_normal_err_deg_baseline: Option<f32>,
    gt_normal_err_deg_synth: Option<f32>,
    gt_normal_err_deg_median_synth: Option<f32>,
    gt_normal_err_deg_dx_check: Option<f32>,
    gt_rough_mae_baseline: Option<f32>,
    gt_rough_mae_synth: Option<f32>,
    gt_rough_mean_gt: Option<f32>,
    gt_rough_mean_synth: Option<f32>,
    gt_ao_mae_baseline: Option<f32>,
    gt_ao_mae_synth: Option<f32>,
    gt_height_pearson: Option<f32>,
    gt_metal_mae_baseline: Option<f32>,
    gt_metal_mae_synth: Option<f32>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("eval_scans error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), SynthError> {
    let mut scans_dir: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut size = 512usize;

    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--scans-dir" => scans_dir = Some(PathBuf::from(it.next().ok_or_else(|| SynthError::InvalidParam("missing --scans-dir value".into()))?)),
            "--out-dir" => out_dir = Some(PathBuf::from(it.next().ok_or_else(|| SynthError::InvalidParam("missing --out-dir value".into()))?)),
            "--size" => {
                let s = it.next().ok_or_else(|| SynthError::InvalidParam("missing --size value".into()))?;
                size = s.parse().map_err(|_| SynthError::InvalidParam("bad --size".into()))?;
            }
            "--help" | "-h" => {
                println!("usage: eval_scans --scans-dir DIR --out-dir DIR [--size 512]");
                return Ok(());
            }
            other => return Err(SynthError::InvalidParam(format!("unknown arg '{other}'"))),
        }
    }

    let scans_dir = scans_dir.ok_or_else(|| SynthError::InvalidParam("--scans-dir required".into()))?;
    let out_dir = out_dir.ok_or_else(|| SynthError::InvalidParam("--out-dir required".into()))?;
    std::fs::create_dir_all(&out_dir).map_err(|e| SynthError::Io {
        path: out_dir.display().to_string(),
        source: e,
    })?;

    let mut reports = Vec::with_capacity(CASES.len());

    println!(
        "{:<28} {:<13} {:>6} {:>6} {:>6} {:>6} {:>6} {:>7} {:>7} {:>6} {:>6}",
        "CASE", "CLASS", "CoV_i", "CoV_o", "WrapI", "WrapO", "CutR", "NrmBase", "NrmSyn", "RghMAE", "H_r"
    );

    for case in CASES {
        let dir = scans_dir.join(case.scan_dir);
        let full_color = load_image_linear(&dir.join("color.jpg"))?;
        let cropped_color = crop_rgb(&full_color, case.crop_x0, case.crop_y0, case.crop_frac);
        let clean_input = resize_area(&cropped_color, size, size);
        let input = apply_transform(&clean_input, case.transform);

        let cfg = SynthConfig::for_class(case.class);
        let result = synthesize(&input, &cfg)?;

        let case_out = out_dir.join(case.id);
        std::fs::create_dir_all(&case_out).map_err(|e| SynthError::Io {
            path: case_out.display().to_string(),
            source: e,
        })?;
        let pngs = write_pbr_bundle(&case_out, &result, case.class)?;
        save_png_srgb(&case_out.join("input_raw.png"), &input)?;
        let glb = build_preview_glb(&pngs)?;
        std::fs::write(case_out.join("preview.glb"), &glb).map_err(|e| SynthError::Io {
            path: case_out.join("preview.glb").display().to_string(),
            source: e,
        })?;
        let base_pngs = encode_baseline_pngs(&input)?;
        let base_glb = build_preview_glb(&base_pngs)?;
        std::fs::write(case_out.join("baseline.glb"), &base_glb).map_err(|e| SynthError::Io {
            path: case_out.join("baseline.glb").display().to_string(),
            source: e,
        })?;
        write_diagnostic_sheet(&case_out.join("sheet_internal.png"), &input, &result, None, 384)?;

        // Aligned evaluation (delight -> synthesize_maps, same coordinates as GT crop)
        // so pixel-by-pixel normal/roughness/AO/height errors are unconfounded by quilting shift.
        let (delighted_aligned, _) = delight::delight(&input, cfg.delight);
        let aligned_maps = maps::synthesize_maps(&delighted_aligned, cfg.class.profile());

        let gt_ok = !matches!(case.transform, Transform::SlantedView);
        let mut gt_nrm_conv = "n/a".to_string();
        let mut gt_nrm_base = None;
        let mut gt_nrm_syn = None;
        let mut gt_nrm_med = None;
        let mut gt_nrm_dx = None;
        let mut gt_rgh_base = None;
        let mut gt_rgh_syn = None;
        let mut gt_rgh_mean_gt = None;
        let mut gt_rgh_mean_syn = None;
        let mut gt_ao_base = None;
        let mut gt_ao_syn = None;
        let mut gt_h_r = None;
        let mut gt_met_base = None;
        let mut gt_met_syn = None;

        if gt_ok {
            let normal_path = dir.join("normal.jpg");
            if normal_path.exists() {
                let (nw, nh, npx) = load_image_u8(&normal_path)?;
                let crop = crop_u8(&npx, nw, nh, case.crop_x0, case.crop_y0, case.crop_frac);
                let rs = resize_area_u8(&crop.2, crop.0, crop.1, size, size);
                let (err_gl, med_gl) = normal_angular_error_deg(&aligned_maps.normals, &rs, false);
                let (err_dx, med_dx) = normal_angular_error_deg(&aligned_maps.normals, &rs, true);
                let use_dx = case.gt_is_dx;
                gt_nrm_conv = if use_dx { "dx_minus_y".into() } else { "opengl_plus_y".into() };
                gt_nrm_base = Some(flat_normal_error_deg(&rs, use_dx));
                gt_nrm_syn = Some(if use_dx { err_dx } else { err_gl });
                gt_nrm_med = Some(if use_dx { med_dx } else { med_gl });
                gt_nrm_dx = Some(err_dx);
            }

            if case.has_arm {
                let (aw, ah, apx) = load_image_u8(&dir.join("arm.jpg"))?;
                let crop = crop_u8(&apx, aw, ah, case.crop_x0, case.crop_y0, case.crop_frac);
                let rs = resize_area_u8(&crop.2, crop.0, crop.1, size, size);
                let ao_gt: Vec<f32> = rs.iter().map(|p| p[0] as f32 / 255.0).collect();
                let rgh_gt: Vec<f32> = rs.iter().map(|p| p[1] as f32 / 255.0).collect();
                let met_gt: Vec<f32> = rs.iter().map(|p| p[2] as f32 / 255.0).collect();
                gt_ao_base = Some(mae_const(&ao_gt, 1.0));
                gt_ao_syn = Some(mae(&aligned_maps.ao, &ao_gt));
                gt_rgh_base = Some(mae_const(&rgh_gt, 0.5));
                gt_rgh_syn = Some(mae(&aligned_maps.roughness, &rgh_gt));
                gt_rgh_mean_gt = Some(mean(&rgh_gt));
                gt_rgh_mean_syn = Some(mean(&aligned_maps.roughness));
                gt_met_base = Some(mae_const(&met_gt, 0.0));
                gt_met_syn = Some(mae(&aligned_maps.metallic, &met_gt));
            } else {
                if case.has_ao && dir.join("ao.jpg").exists() {
                    let (w, h, px) = load_image_u8(&dir.join("ao.jpg"))?;
                    let crop = crop_u8(&px, w, h, case.crop_x0, case.crop_y0, case.crop_frac);
                    let rs = resize_area_u8(&crop.2, crop.0, crop.1, size, size);
                    let ao_gt: Vec<f32> = rs.iter().map(|p| p[0] as f32 / 255.0).collect();
                    gt_ao_base = Some(mae_const(&ao_gt, 1.0));
                    gt_ao_syn = Some(mae(&aligned_maps.ao, &ao_gt));
                }
                if case.has_rough && dir.join("rough.jpg").exists() {
                    let (w, h, px) = load_image_u8(&dir.join("rough.jpg"))?;
                    let crop = crop_u8(&px, w, h, case.crop_x0, case.crop_y0, case.crop_frac);
                    let rs = resize_area_u8(&crop.2, crop.0, crop.1, size, size);
                    let rgh_gt: Vec<f32> = rs.iter().map(|p| p[0] as f32 / 255.0).collect();
                    gt_rgh_base = Some(mae_const(&rgh_gt, 0.5));
                    gt_rgh_syn = Some(mae(&aligned_maps.roughness, &rgh_gt));
                    gt_rgh_mean_gt = Some(mean(&rgh_gt));
                    gt_rgh_mean_syn = Some(mean(&aligned_maps.roughness));
                }
                if case.has_metal && dir.join("metal.jpg").exists() {
                    let (w, h, px) = load_image_u8(&dir.join("metal.jpg"))?;
                    let crop = crop_u8(&px, w, h, case.crop_x0, case.crop_y0, case.crop_frac);
                    let rs = resize_area_u8(&crop.2, crop.0, crop.1, size, size);
                    let met_gt: Vec<f32> = rs.iter().map(|p| p[0] as f32 / 255.0).collect();
                    gt_met_base = Some(mae_const(&met_gt, 0.0));
                    gt_met_syn = Some(mae(&aligned_maps.metallic, &met_gt));
                }
            }

            if case.has_height && dir.join("height.jpg").exists() {
                let (w, h, px) = load_image_u8(&dir.join("height.jpg"))?;
                let crop = crop_u8(&px, w, h, case.crop_x0, case.crop_y0, case.crop_frac);
                let rs = resize_area_u8(&crop.2, crop.0, crop.1, size, size);
                let h_gt: Vec<f32> = rs.iter().map(|p| p[0] as f32 / 255.0).collect();
                gt_h_r = Some(pearson(&aligned_maps.height_map, &h_gt));
            }
        }

        let base_wrap = tile::boundary_wrap_metrics(&input).0;
        let rep = CaseReport {
            id: case.id.into(),
            scan_dir: case.scan_dir.into(),
            source_kind: case.source_kind.into(),
            material_class: case.class.profile().name.into(),
            size,
            input_illum_cov: result.delight_report.input_illum_cov,
            output_illum_cov: result.delight_report.output_illum_cov,
            input_quad_spread: result.delight_report.input_quadrant_spread,
            output_quad_spread: result.delight_report.output_quadrant_spread,
            chroma_shift: result.delight_report.mean_chromaticity_shift,
            baseline_wrap_ratio: base_wrap,
            synth_wrap_ratio: result.tile_report.output_wrap_ratio,
            cut_seam_ratio: result.tile_report.cut_seam_ratio,
            gt_normal_convention: gt_nrm_conv,
            gt_normal_err_deg_baseline: gt_nrm_base,
            gt_normal_err_deg_synth: gt_nrm_syn,
            gt_normal_err_deg_median_synth: gt_nrm_med,
            gt_normal_err_deg_dx_check: gt_nrm_dx,
            gt_rough_mae_baseline: gt_rgh_base,
            gt_rough_mae_synth: gt_rgh_syn,
            gt_rough_mean_gt: gt_rgh_mean_gt,
            gt_rough_mean_synth: gt_rgh_mean_syn,
            gt_ao_mae_baseline: gt_ao_base,
            gt_ao_mae_synth: gt_ao_syn,
            gt_height_pearson: gt_h_r,
            gt_metal_mae_baseline: gt_met_base,
            gt_metal_mae_synth: gt_met_syn,
        };

        let fmt_opt = |v: Option<f32>| match v {
            Some(x) => format!("{x:.2}"),
            None => "n/a".into(),
        };
        println!(
            "{:<28} {:<13} {:>6.3} {:>6.3} {:>6.2} {:>6.2} {:>6.2} {:>7} {:>7} {:>6} {:>6}",
            rep.id,
            rep.material_class,
            rep.input_illum_cov,
            rep.output_illum_cov,
            rep.baseline_wrap_ratio,
            rep.synth_wrap_ratio,
            rep.cut_seam_ratio,
            fmt_opt(rep.gt_normal_err_deg_baseline),
            fmt_opt(rep.gt_normal_err_deg_synth),
            fmt_opt(rep.gt_rough_mae_synth),
            fmt_opt(rep.gt_height_pearson),
        );
        let _ = encode_pbr_pngs(&result)?; // sanity check roundtrip not failing
        reports.push(rep);
    }

    let json = serde_json::to_vec_pretty(&reports).map_err(|e| SynthError::InvalidParam(e.to_string()))?;
    std::fs::write(out_dir.join("report.json"), &json).map_err(|e| SynthError::Io {
        path: out_dir.join("report.json").display().to_string(),
        source: e,
    })?;
    Ok(())
}

fn encode_baseline_pngs(input: &RgbImage) -> Result<PbrPngBytes, SynthError> {
    let w = input.width as u32;
    let h = input.height as u32;
    let n = input.pixels.len();
    let mut alb = Vec::with_capacity(n * 3);
    for &p in &input.pixels {
        alb.push(to_srgb_u8(p[0]));
        alb.push(to_srgb_u8(p[1]));
        alb.push(to_srgb_u8(p[2]));
    }
    let mut nrm = Vec::with_capacity(n * 3);
    let mut orm = Vec::with_capacity(n * 3);
    for _ in 0..n {
        nrm.extend_from_slice(&[128, 128, 255]);
        orm.extend_from_slice(&[255, 128, 0]);
    }
    let hgt = vec![128u8; n];
    Ok(PbrPngBytes {
        albedo: encode_png_rgb8(w, h, &alb)?,
        normal: encode_png_rgb8(w, h, &nrm)?,
        orm: encode_png_rgb8(w, h, &orm)?,
        height: encode_png_gray8(w, h, &hgt)?,
    })
}

fn apply_transform(img: &RgbImage, t: Transform) -> RgbImage {
    let w = img.width;
    let h = img.height;
    match t {
        Transform::Raw => img.clone(),
        Transform::HardShadow => {
            // Crisp diagonal cast shadow (0.20x) + soft penumbra + directional light gradient.
            let mut out = RgbImage::new(w, h);
            for y in 0..h {
                let v = y as f32 / (h - 1).max(1) as f32;
                for x in 0..w {
                    let u = x as f32 / (w - 1).max(1) as f32;
                    let d = (u * 0.85 + v * 0.52) - 0.62;
                    let penumbra = (d / 0.025).clamp(-1.0, 1.0) * 0.5 + 0.5;
                    let shadow = 1.0 - 0.78 * penumbra;
                    let sun_grad = 1.15 - 0.25 * u;
                    let p = img.get(x, y);
                    // Cool sky tint in shadow vs warm sun.
                    let (sr, sg, sb) = (
                        (shadow * (1.0 - 0.12 * penumbra)) * sun_grad,
                        shadow * sun_grad,
                        (shadow * (1.0 + 0.18 * penumbra)) * sun_grad,
                    );
                    out.set(
                        x,
                        y,
                        [
                            (p[0] * sr).clamp(0.0, 1.0),
                            (p[1] * sg).clamp(0.0, 1.0),
                            (p[2] * sb).clamp(0.0, 1.0),
                        ],
                    );
                }
            }
            out
        }
        Transform::WetSpecular => {
            // Wet puddle darkening + crisp mirror-like specular lobe reflection.
            let mut out = RgbImage::new(w, h);
            for y in 0..h {
                let v = y as f32 / (h - 1).max(1) as f32;
                for x in 0..w {
                    let u = x as f32 / (w - 1).max(1) as f32;
                    let dx = u - 0.45;
                    let dy = v - 0.42;
                    let puddle_r = (dx * dx * 1.4 + dy * dy * 2.1).sqrt();
                    let wet = (1.0 - ((puddle_r - 0.26) / 0.07).clamp(0.0, 1.0)).powi(2);
                    let spec_dx = u - 0.38;
                    let spec_dy = v - 0.34;
                    let spec = (-(spec_dx * spec_dx * 95.0 + spec_dy * spec_dy * 140.0)).exp() * 0.85;
                    let streak = (-(v - 0.68).powi(2) * 180.0 - (u - 0.66).powi(2) * 12.0).exp() * 0.55;
                    let darken = 1.0 - 0.48 * wet;
                    let p = img.get(x, y);
                    let add = spec + streak;
                    out.set(
                        x,
                        y,
                        [
                            (p[0] * darken + add).clamp(0.0, 1.0),
                            (p[1] * darken + add * 0.99).clamp(0.0, 1.0),
                            (p[2] * darken + add * 1.02).clamp(0.0, 1.0),
                        ],
                    );
                }
            }
            out
        }
        Transform::SlantedView => {
            // Simulate ~35-degree perspective foreshortening of a flat wall shot from below-left.
            let mut out = RgbImage::new(w, h);
            for y in 0..h {
                let v = y as f32 / (h - 1).max(1) as f32;
                // Bottom edge sees wider span, top edge pinches inward -> strong keystone distortion.
                let persp_w = 0.42 + 0.58 * v;
                let src_v = (v.powf(0.72)).clamp(0.0, 1.0);
                for x in 0..w {
                    let u = x as f32 / (w - 1).max(1) as f32;
                    let src_u = (0.5 + (u - 0.5) / persp_w).rem_euclid(1.0);
                    let p = sample_bilinear(img, src_u, src_v);
                    // Subtle sky falloff on upper tilted rows.
                    let light = 0.88 + 0.24 * (1.0 - v);
                    out.set(
                        x,
                        y,
                        [
                            (p[0] * light).clamp(0.0, 1.0),
                            (p[1] * light).clamp(0.0, 1.0),
                            (p[2] * light).clamp(0.0, 1.0),
                        ],
                    );
                }
            }
            out
        }
    }
}

fn sample_bilinear(img: &RgbImage, u: f32, v: f32) -> [f32; 3] {
    let x = u * (img.width - 1) as f32;
    let y = v * (img.height - 1) as f32;
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(img.width - 1);
    let y1 = (y0 + 1).min(img.height - 1);
    let tx = x - x0 as f32;
    let ty = y - y0 as f32;
    let a = img.get(x0, y0);
    let b = img.get(x1, y0);
    let c = img.get(x0, y1);
    let d = img.get(x1, y1);
    [0, 1, 2].map(|k| {
        let top = a[k] * (1.0 - tx) + b[k] * tx;
        let bot = c[k] * (1.0 - tx) + d[k] * tx;
        top * (1.0 - ty) + bot * ty
    })
}

fn crop_rgb(img: &RgbImage, x0f: f32, y0f: f32, frac: f32) -> RgbImage {
    let cw = ((img.width as f32 * frac).round() as usize).clamp(16, img.width);
    let ch = ((img.height as f32 * frac).round() as usize).clamp(16, img.height);
    let x0 = ((img.width as f32 * x0f).round() as usize).min(img.width - cw);
    let y0 = ((img.height as f32 * y0f).round() as usize).min(img.height - ch);
    let mut out = RgbImage::new(cw, ch);
    for y in 0..ch {
        for x in 0..cw {
            out.set(x, y, img.get(x0 + x, y0 + y));
        }
    }
    out
}

fn crop_u8(src: &[[u8; 3]], w: usize, h: usize, x0f: f32, y0f: f32, frac: f32) -> (usize, usize, Vec<[u8; 3]>) {
    let cw = ((w as f32 * frac).round() as usize).clamp(16, w);
    let ch = ((h as f32 * frac).round() as usize).clamp(16, h);
    let x0 = ((w as f32 * x0f).round() as usize).min(w - cw);
    let y0 = ((h as f32 * y0f).round() as usize).min(h - ch);
    let mut out = Vec::with_capacity(cw * ch);
    for y in 0..ch {
        for x in 0..cw {
            out.push(src[(y0 + y) * w + (x0 + x)]);
        }
    }
    (cw, ch, out)
}

fn resize_area_u8(src: &[[u8; 3]], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<[u8; 3]> {
    let mut out = Vec::with_capacity(dw * dh);
    let sx = sw as f32 / dw as f32;
    let sy = sh as f32 / dh as f32;
    for y in 0..dh {
        let y0 = (y as f32 * sy).floor() as usize;
        let y1 = (((y + 1) as f32 * sy).ceil() as usize).clamp(y0 + 1, sh);
        for x in 0..dw {
            let x0 = (x as f32 * sx).floor() as usize;
            let x1 = (((x + 1) as f32 * sx).ceil() as usize).clamp(x0 + 1, sw);
            let mut acc = [0u32; 3];
            let mut cnt = 0u32;
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let p = src[yy * sw + xx];
                    acc[0] += p[0] as u32;
                    acc[1] += p[1] as u32;
                    acc[2] += p[2] as u32;
                    cnt += 1;
                }
            }
            out.push([(acc[0] / cnt) as u8, (acc[1] / cnt) as u8, (acc[2] / cnt) as u8]);
        }
    }
    out
}

fn decode_n(px: [u8; 3], flip_y: bool) -> [f32; 3] {
    let nx = px[0] as f32 / 127.5 - 1.0;
    let ny = (px[1] as f32 / 127.5 - 1.0) * if flip_y { -1.0 } else { 1.0 };
    let nz = (px[2] as f32 / 127.5 - 1.0).max(0.01);
    let len = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-5);
    [nx / len, ny / len, nz / len]
}

fn normal_angular_error_deg(pred: &[[f32; 3]], gt_u8: &[[u8; 3]], flip_y: bool) -> (f32, f32) {
    let mut errs = Vec::with_capacity(pred.len());
    let mut sum = 0.0_f64;
    for (p, &g_px) in pred.iter().zip(gt_u8.iter()) {
        let g = decode_n(g_px, flip_y);
        let dot = (p[0] * g[0] + p[1] * g[1] + p[2] * g[2]).clamp(-1.0, 1.0);
        let deg = dot.acos().to_degrees();
        errs.push(deg);
        sum += deg as f64;
    }
    errs.sort_by(|a, b| a.total_cmp(b));
    let mean = (sum / errs.len().max(1) as f64) as f32;
    let med = errs[errs.len() / 2];
    (mean, med)
}

fn flat_normal_error_deg(gt_u8: &[[u8; 3]], flip_y: bool) -> f32 {
    let mut sum = 0.0_f64;
    for &g_px in gt_u8 {
        let g = decode_n(g_px, flip_y);
        sum += g[2].clamp(-1.0, 1.0).acos().to_degrees() as f64;
    }
    (sum / gt_u8.len().max(1) as f64) as f32
}

fn mae(a: &[f32], b: &[f32]) -> f32 {
    let s: f64 = a.iter().zip(b.iter()).map(|(&x, &y)| (x - y).abs() as f64).sum();
    (s / a.len().max(1) as f64) as f32
}

fn mae_const(gt: &[f32], c: f32) -> f32 {
    let s: f64 = gt.iter().map(|&y| (c - y).abs() as f64).sum();
    (s / gt.len().max(1) as f64) as f32
}

fn mean(a: &[f32]) -> f32 {
    (a.iter().map(|&v| v as f64).sum::<f64>() / a.len().max(1) as f64) as f32
}

fn pearson(a: &[f32], b: &[f32]) -> f32 {
    let ma = mean(a) as f64;
    let mb = mean(b) as f64;
    let mut num = 0.0_f64;
    let mut da = 0.0_f64;
    let mut db = 0.0_f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let dx = x as f64 - ma;
        let dy = y as f64 - mb;
        num += dx * dy;
        da += dx * dx;
        db += dy * dy;
    }
    let den = (da * db).sqrt();
    if den < 1e-9 { 0.0 } else { (num / den) as f32 }
}

fn to_srgb_u8(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}
