use reze_pbr_synth::{
    build_preview_glb, decode_png_linear, delight, encode_pbr_pngs, generate_demo_photo, maps,
    synthesize, tile, DemoKind, DelightParams, MaterialClass, RgbImage, SynthConfig, SynthError,
    TileParams, MATERIAL_PROFILES,
};

fn scalar_wrap_ratio(data: &[f32], w: usize, h: usize) -> f32 {
    let mut edge = 0.0_f64;
    for y in 0..h {
        edge += (data[y * w] - data[y * w + (w - 1)]).abs() as f64;
    }
    let ex = edge / h as f64;
    let mut edy = 0.0_f64;
    for x in 0..w {
        edy += (data[x] - data[(h - 1) * w + x]).abs() as f64;
    }
    let ey = edy / w as f64;
    let e_max = ex.max(ey) as f32;

    let mut interior = Vec::new();
    let mut sum = 0.0_f64;
    let stride = (w.min(h) / 64).max(1);
    for y in (1..h - 1).step_by(stride) {
        for x in (1..w - 1).step_by(stride) {
            let v = data[y * w + x];
            let gx = (v - data[y * w + x + 1]).abs();
            let gy = (v - data[(y + 1) * w + x]).abs();
            interior.push(gx);
            interior.push(gy);
            sum += gx as f64 + gy as f64;
        }
    }
    let mean = (sum / interior.len().max(1) as f64) as f32;
    if mean < 1e-4 && e_max < 1e-4 {
        return 1.0;
    }
    interior.sort_by(|a, b| a.total_cmp(b));
    let med = interior[interior.len() / 2];
    e_max / med.max(mean * 0.25).max(1e-4)
}

fn normal_wrap_ratio(normals: &[[f32; 3]], w: usize, h: usize) -> f32 {
    let dist = |a: [f32; 3], b: [f32; 3]| {
        ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
    };
    let mut ex = 0.0_f64;
    for y in 0..h {
        ex += dist(normals[y * w], normals[y * w + w - 1]) as f64;
    }
    ex /= h as f64;
    let mut ey = 0.0_f64;
    for x in 0..w {
        ey += dist(normals[x], normals[(h - 1) * w + x]) as f64;
    }
    ey /= w as f64;
    let e_max = ex.max(ey) as f32;

    let mut interior = Vec::new();
    let mut sum = 0.0_f64;
    let stride = (w.min(h) / 64).max(1);
    for y in (1..h - 1).step_by(stride) {
        for x in (1..w - 1).step_by(stride) {
            let v = normals[y * w + x];
            let gx = dist(v, normals[y * w + x + 1]);
            let gy = dist(v, normals[(y + 1) * w + x]);
            interior.push(gx);
            interior.push(gy);
            sum += gx as f64 + gy as f64;
        }
    }
    let mean = (sum / interior.len().max(1) as f64) as f32;
    if mean < 1e-4 && e_max < 1e-4 {
        return 1.0;
    }
    interior.sort_by(|a, b| a.total_cmp(b));
    let med = interior[interior.len() / 2];
    e_max / med.max(mean * 0.25).max(1e-4)
}

#[test]
fn delight_removes_diagonal_40pct_gradient_and_preserves_hue() {
    let raw = generate_demo_photo(DemoKind::Brick, 256, 0.40);
    let (out, rep) = delight::delight(&raw, DelightParams::default());
    assert_eq!(out.width, 256);
    assert_eq!(out.height, 256);
    assert!(
        rep.input_illum_cov > 0.15,
        "expected strong input gradient, got cov={}",
        rep.input_illum_cov
    );
    assert!(
        rep.output_illum_cov < 0.06,
        "expected delighted illum CoV < 0.06, got {}",
        rep.output_illum_cov
    );
    assert!(
        rep.output_quadrant_spread < 0.06,
        "expected quadrant spread < 0.06, got {}",
        rep.output_quadrant_spread
    );
    assert!(
        rep.mean_chromaticity_shift < 0.005,
        "expected hue/chromaticity preserved, got shift={}",
        rep.mean_chromaticity_shift
    );
}

#[test]
fn delight_preserves_neutral_gray_mortar_and_handles_spotlight() {
    let mut img = RgbImage::new(192, 192);
    for y in 0..192 {
        for x in 0..192 {
            let u = x as f32 / 191.0 - 0.35;
            let v = y as f32 / 191.0 - 0.30;
            let spot = 0.45 + 0.65 * (-(u * u + v * v) * 2.8).exp();
            let g = 0.40 * spot;
            img.set(x, y, [g, g, g]);
        }
    }
    let (out, rep) = delight::delight(&img, DelightParams::default());
    assert!(
        rep.output_illum_cov < 0.04,
        "spotlight residual CoV too high: {}",
        rep.output_illum_cov
    );
    let max_chroma_err = out
        .pixels
        .iter()
        .map(|p| (p[0] - p[1]).abs().max((p[1] - p[2]).abs()))
        .fold(0.0_f32, f32::max);
    assert!(
        max_chroma_err < 1e-5,
        "neutral gray must remain neutral, got {max_chroma_err}"
    );
}

#[test]
fn tile_brick_reduces_wrap_ratio_under_limit() {
    let raw = generate_demo_photo(DemoKind::Brick, 256, 0.0);
    let (tiled, rep) = tile::make_seamless(&raw, TileParams::default());
    assert_eq!(tiled.width, 256);
    assert_eq!(tiled.height, 256);
    assert!(
        rep.input_wrap_ratio > 2.5,
        "raw brick should have strong seam jump, got {}",
        rep.input_wrap_ratio
    );
    assert!(
        rep.output_wrap_ratio <= 1.25,
        "tiled brick wrap ratio {} > 1.25 (cut={})",
        rep.output_wrap_ratio,
        rep.cut_seam_ratio
    );
}

#[test]
fn tile_wood_reduces_wrap_ratio_under_limit() {
    let raw = generate_demo_photo(DemoKind::Wood, 256, 0.0);
    let (_, rep) = tile::make_seamless(&raw, TileParams::default());
    assert!(
        rep.input_wrap_ratio > 2.0,
        "raw wood should show seam jump, got {}",
        rep.input_wrap_ratio
    );
    assert!(
        rep.output_wrap_ratio <= 1.25,
        "tiled wood wrap ratio {} > 1.25",
        rep.output_wrap_ratio
    );
}

#[test]
fn tile_concrete_reduces_wrap_ratio_under_limit() {
    let raw = generate_demo_photo(DemoKind::Concrete, 256, 0.0);
    let (_, rep) = tile::make_seamless(&raw, TileParams::default());
    assert!(
        rep.input_wrap_ratio > 1.8,
        "raw concrete should show seam jump, got {}",
        rep.input_wrap_ratio
    );
    assert!(
        rep.output_wrap_ratio <= 1.25,
        "tiled concrete wrap ratio {} > 1.25",
        rep.output_wrap_ratio
    );
}

#[test]
fn tile_native_size_without_resample_preserves_sharp_edges() {
    let raw = generate_demo_photo(DemoKind::Brick, 256, 0.0);
    let (tiled, rep) = tile::make_seamless(
        &raw,
        TileParams {
            preserve_size: false,
            ..TileParams::default()
        },
    );
    assert!(tiled.width < 256 && tiled.width >= 150);
    assert!(tiled.height < 256 && tiled.height >= 150);
    assert!(
        rep.output_wrap_ratio <= 1.25,
        "native wrap ratio {} > 1.25",
        rep.output_wrap_ratio
    );
}

#[test]
fn all_four_maps_wrap_seamlessly_across_borders() {
    let raw = generate_demo_photo(DemoKind::Concrete, 256, 0.35);
    let cfg = SynthConfig::for_class(MaterialClass::Concrete);
    let res = synthesize(&raw, &cfg).expect("synthesize concrete");
    let w = res.albedo.width;
    let h = res.albedo.height;

    let alb_ratio = tile::boundary_wrap_metrics(&res.albedo).0;
    let nrm_ratio = normal_wrap_ratio(&res.maps.normals, w, h);
    let ao_ratio = scalar_wrap_ratio(&res.maps.ao, w, h);
    let rgh_ratio = scalar_wrap_ratio(&res.maps.roughness, w, h);
    let hgt_ratio = scalar_wrap_ratio(&res.maps.height_map, w, h);

    assert!(alb_ratio <= 1.25, "albedo wrap {alb_ratio}");
    assert!(nrm_ratio <= 1.25, "normal wrap {nrm_ratio}");
    assert!(ao_ratio <= 1.25, "ao wrap {ao_ratio}");
    assert!(rgh_ratio <= 1.25, "roughness wrap {rgh_ratio}");
    assert!(hgt_ratio <= 1.25, "height wrap {hgt_ratio}");
}

#[test]
fn normals_are_unit_length_and_forward_facing() {
    let raw = generate_demo_photo(DemoKind::Brick, 192, 0.25);
    let res = synthesize(&raw, &SynthConfig::for_class(MaterialClass::Masonry)).unwrap();
    for (i, n) in res.maps.normals.iter().enumerate() {
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        assert!((len - 1.0).abs() < 1e-4, "normal[{i}] len={len}");
        assert!(n[2] > 0.0, "normal[{i}] nz={} must be positive", n[2]);
    }
}

#[test]
fn normal_convention_is_opengl_plus_y() {
    // Bump peaking at center: pixels just BELOW the peak (row > cy) face -Y (negative ny).
    let size = 64usize;
    let mut img = RgbImage::new(size, size);
    let c = size as f32 * 0.5;
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 - c) / 10.0;
            let dy = (y as f32 - c) / 10.0;
            let bump = 0.25 + 0.55 * (-(dx * dx + dy * dy)).exp();
            img.set(x, y, [bump, bump, bump]);
        }
    }
    let m = maps::synthesize_maps(&img, MaterialClass::Concrete.profile());
    let right_of_peak = m.normals[(size / 2) * size + (size / 2 + 6)];
    let below_peak = m.normals[(size / 2 + 6) * size + (size / 2)];
    assert!(
        right_of_peak[0] > 0.05,
        "right slope must tilt +X, got {:?}",
        right_of_peak
    );
    assert!(
        below_peak[1] < -0.05,
        "bottom slope in OpenGL +Y must tilt -Y, got {:?}",
        below_peak
    );
}

#[test]
fn flat_input_produces_flat_neutral_normal_and_open_ao() {
    let mut img = RgbImage::new(64, 64);
    for p in &mut img.pixels {
        *p = [0.42, 0.42, 0.42];
    }
    let m = maps::synthesize_maps(&img, MaterialClass::Concrete.profile());
    for n in &m.normals {
        assert!((n[0]).abs() < 1e-4 && (n[1]).abs() < 1e-4 && (n[2] - 1.0).abs() < 1e-4);
    }
    for &ao in &m.ao {
        assert!(ao > 0.99, "flat surface AO must be 1.0, got {ao}");
    }
}

#[test]
fn material_class_pbr_bounds_for_all_seven_classes() {
    let raw = generate_demo_photo(DemoKind::Metal, 128, 0.2);
    for prof in &MATERIAL_PROFILES {
        let m = maps::synthesize_maps(&raw, prof);
        for &ao in &m.ao {
            assert!((0.18..=1.0).contains(&ao), "{} AO out of range: {ao}", prof.name);
        }
        for &r in &m.roughness {
            assert!(
                r >= prof.roughness_min - 1e-5 && r <= prof.roughness_max + 1e-5,
                "{} roughness {r} outside [{}, {}]",
                prof.name,
                prof.roughness_min,
                prof.roughness_max
            );
        }
        for &met in &m.metallic {
            assert!(
                met >= prof.metallic_min - 1e-5 && met <= prof.metallic_max + 1e-5,
                "{} metallic {met} outside [{}, {}]",
                prof.name,
                prof.metallic_min,
                prof.metallic_max
            );
        }
    }
}

#[test]
fn dielectric_vs_bare_metal_separation() {
    let raw = generate_demo_photo(DemoKind::Metal, 128, 0.1);
    let masonry = maps::synthesize_maps(&raw, MaterialClass::Masonry.profile());
    let bare = maps::synthesize_maps(&raw, MaterialClass::BareMetal.profile());
    let painted = maps::synthesize_maps(&raw, MaterialClass::PaintedMetal.profile());
    assert!(masonry.metallic.iter().all(|&m| m == 0.0));
    assert!(bare.metallic.iter().all(|&m| m >= 0.85));
    assert!(painted.metallic.iter().all(|&m| m <= 0.35));
    let mean_r_masonry: f32 = masonry.roughness.iter().sum::<f32>() / masonry.roughness.len() as f32;
    let mean_r_bare: f32 = bare.roughness.iter().sum::<f32>() / bare.roughness.len() as f32;
    assert!(mean_r_masonry > mean_r_bare + 0.30);
}

#[test]
fn png_roundtrip_and_glb_structure_valid() {
    let raw = generate_demo_photo(DemoKind::Brick, 128, 0.4);
    let res = synthesize(&raw, &SynthConfig::for_class(MaterialClass::Masonry)).unwrap();
    let pngs = encode_pbr_pngs(&res).unwrap();
    let decoded_alb = decode_png_linear(&pngs.albedo).unwrap();
    assert_eq!(decoded_alb.width, 128);
    assert_eq!(decoded_alb.height, 128);
    assert!(pngs.normal.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(pngs.orm.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(pngs.height.starts_with(b"\x89PNG\r\n\x1a\n"));

    let glb = build_preview_glb(&pngs).unwrap();
    assert_eq!(&glb[0..4], b"glTF");
    let version = u32::from_le_bytes(glb[4..8].try_into().unwrap());
    let total_len = u32::from_le_bytes(glb[8..12].try_into().unwrap()) as usize;
    assert_eq!(version, 2);
    assert_eq!(total_len, glb.len());
}

#[test]
fn corrupt_and_empty_png_rejected() {
    assert!(matches!(
        decode_png_linear(&[]),
        Err(SynthError::InvalidPng(_))
    ));
    assert!(matches!(
        decode_png_linear(b"not a png at all"),
        Err(SynthError::InvalidPng(_))
    ));
    assert!(matches!(
        decode_png_linear(b"\x89PNG\r\n\x1a\n\x00\x00"),
        Err(SynthError::InvalidPng(_))
    ));
}

#[test]
fn jpeg_detection_and_corrupt_rejection() {
    assert!(reze_pbr_synth::is_jpeg(&[0xff, 0xd8, 0xff, 0xe0]));
    assert!(!reze_pbr_synth::is_jpeg(b"\x89PNG\r\n\x1a\n"));
    assert!(matches!(
        reze_pbr_synth::decode_jpeg_linear(&[]),
        Err(SynthError::InvalidJpeg(_))
    ));
    assert!(matches!(
        reze_pbr_synth::decode_jpeg_linear(&[0xff, 0xd8, 0xff, 0x00, 0x01]),
        Err(SynthError::InvalidJpeg(_))
    ));
    assert!(matches!(
        reze_pbr_synth::decode_image_linear(&[0xff, 0xd8, 0xde, 0xad]),
        Err(SynthError::InvalidJpeg(_))
    ));
}

#[test]
fn resize_area_preserves_mean_luminance() {
    let raw = generate_demo_photo(DemoKind::Brick, 256, 0.25);
    let small = reze_pbr_synth::resize_area(&raw, 64, 64);
    assert_eq!(small.width, 64);
    assert_eq!(small.height, 64);
    let mean_lum = |img: &RgbImage| -> f32 {
        img.pixels.iter().map(|&p| delight::luminance(p)).sum::<f32>() / img.pixels.len() as f32
    };
    let diff = (mean_lum(&raw) - mean_lum(&small)).abs();
    assert!(diff < 0.01, "resize_area mean luminance drift: {diff}");
}

#[test]
fn undersized_image_and_unknown_class_rejected() {
    let tiny = RgbImage::new(8, 8);
    assert!(matches!(
        synthesize(&tiny, &SynthConfig::for_class(MaterialClass::Concrete)),
        Err(SynthError::InvalidParam(_))
    ));
    assert!(matches!(
        MaterialClass::parse("unobtainium"),
        Err(SynthError::InvalidParam(_))
    ));
    assert_eq!(MaterialClass::parse("painted-metal").unwrap(), MaterialClass::PaintedMetal);
}

#[test]
fn masonry_normals_stay_within_realistic_tilt_on_brick() {
    // Regression test: uncalibrated high normal_strength turned brick walls into
    // overly steep (>20 deg mean tilt) normals relative to scanned ground truth.
    let raw = generate_demo_photo(DemoKind::Brick, 256, 0.25);
    let res = synthesize(&raw, &SynthConfig::for_class(MaterialClass::Masonry)).unwrap();
    let mean_tilt_deg: f32 = res
        .maps
        .normals
        .iter()
        .map(|n| n[2].clamp(-1.0, 1.0).acos().to_degrees())
        .sum::<f32>()
        / res.maps.normals.len() as f32;
    assert!(
        mean_tilt_deg < 12.0,
        "masonry mean normal tilt too steep: {mean_tilt_deg:.2} deg"
    );
}

#[test]
fn full_pipeline_on_corrugated_metal_with_gradient() {
    let raw = generate_demo_photo(DemoKind::Metal, 256, 0.40);
    let res = synthesize(&raw, &SynthConfig::for_class(MaterialClass::BareMetal)).unwrap();
    assert!(res.delight_report.output_illum_cov < 0.06);
    assert!(
        res.tile_report.output_wrap_ratio <= 1.25,
        "metal wrap ratio {}",
        res.tile_report.output_wrap_ratio
    );
    assert!(res.maps.ao.iter().copied().fold(1.0_f32, f32::min) < 0.99);
}
