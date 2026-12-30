//! Cotton webbing uses the dye in both directions. Rubs remove dye and
//! change roughness together. Changing colours leaves the weave intact.
use reze_tex::{mat, recipes::generate_raw_maps};
use reze_types::TextureRecipe;

fn canvas(repeat: f32, dye: f32) -> TextureRecipe {
    serde_json::from_value(serde_json::json!({
        "kind":"mat", "name":"canvas", "repeat":repeat, "seed":190,
        "colors": [[dye, 0.13, 0.09], [0.86, 0.8, 0.75]]
    }))
    .unwrap()
}

#[test]
fn a_change_of_dye_only_affects_colour() {
    let a = generate_raw_maps(256, &canvas(0.089, 0.45));
    let b = generate_raw_maps(256, &canvas(0.089, 0.15));
    assert!(a.albedo_rgb != b.albedo_rgb);
    assert!(a.normal_rgb == b.normal_rgb && a.orm_rgb == b.orm_rgb);
    assert!(a.normal_rgb.chunks_exact(3).all(|n| n[2] > 128));
    assert!(a
        .normal_rgb
        .chunks_exact(3)
        .any(|n| n[0].abs_diff(128) >= 10));
    let mut worn = (0u32, 0u32);
    let mut dyed = (0u32, 0u32);
    for (c, orm) in a.albedo_rgb.chunks_exact(3).zip(a.orm_rgb.chunks_exact(3)) {
        assert_eq!(orm[2], 0);
        if c[1] > 145 {
            worn.0 += 1;
            worn.1 += orm[1] as u32;
        } else if c[1] < 60 {
            dyed.0 += 1;
            dyed.1 += orm[1] as u32;
        }
    }
    assert!(worn.0 > 500 && dyed.0 > 32768, "{worn:?} {dyed:?}");
    assert!(worn.1 / worn.0 > dyed.1 / dyed.0 + 8);
}

#[test]
fn resolved_wear_is_concentrated_on_yarns() {
    // Large, solid bleached areas make the tile repeat visible on long straps.
    // The 16 mm neighborhood should retain most of the contrast within it.
    let ctx = mat::Ctx {
        a: [0.45, 0.13, 0.09],
        b: [0.86, 0.8, 0.75],
        seed: 1,
        repeat: 0.128,
        texel_m: 0.128 / 512.0,
    };
    let mut blocks = [0.0f64; 64];
    let mut squares = 0.0;
    for y in 0..512 {
        for x in 0..512 {
            let p = mat::texel("canvas", &ctx, x as f32 / 512.0, y as f32 / 512.0);
            let c = p.c[1] as f64;
            blocks[y / 64 * 8 + x / 64] += c / 4096.0;
            squares += c * c;
        }
    }
    let mean = blocks.iter().sum::<f64>() / 64.0;
    let total = squares / (512.0 * 512.0) - mean * mean;
    let between = blocks.iter().map(|c| (c - mean).powi(2)).sum::<f64>() / 64.0;
    assert!(total > 0.01 && between < 0.1 * total, "{between} of {total}");
}

#[test]
fn coarse_tiles_drop_unresolved_yarns_without_losing_wear() {
    // The sub-texel pattern should not appear as an over-sized checker.
    let ctx = mat::Ctx {
        a: [0.45, 0.13, 0.09],
        b: [0.86, 0.8, 0.75],
        seed: 190,
        repeat: 0.25,
        texel_m: 0.25 / 128.0,
    };
    let coarser = mat::Ctx {
        texel_m: 0.25 / 64.0,
        ..ctx
    };
    let mut range = (1.0f32, 0.0f32);
    for y in 0..64 {
        for x in 0..64 {
            let (u, v) = (x as f32 / 64.0, y as f32 / 64.0);
            let a = mat::texel("canvas", &ctx, u, v);
            let b = mat::texel("canvas", &coarser, u, v);
            assert_eq!((a.c, a.h, a.r), (b.c, b.h, b.r));
            range = (range.0.min(a.c[1]), range.1.max(a.c[1]));
        }
    }
    assert!(range.1 - range.0 > 0.4);
}

#[test]
fn brass_keeps_bright_metal_and_dull_nonmetallic_deposits() {
    let brass = serde_json::from_value(serde_json::json!({
        "kind":"mat", "name":"aged_brass", "repeat":0.30, "seed":42
    }))
    .unwrap();
    let maps = generate_raw_maps(256, &brass);
    let mut metal = 0;
    let mut oxide = 0;
    for (rgb, orm) in maps
        .albedo_rgb
        .chunks_exact(3)
        .zip(maps.orm_rgb.chunks_exact(3))
    {
        if orm[2] == 255 {
            assert!(rgb[0] > rgb[1] && rgb[1] > rgb[2]);
            assert!(orm[1] < 160);
            metal += 1;
        } else if orm[2] == 0 {
            assert!(rgb[1] > rgb[0] && rgb[1] > rgb[2]);
            assert!(orm[1] > 165);
            oxide += 1;
        }
    }
    assert!(metal > 49000 && oxide > 64, "{metal} metal, {oxide} oxide");
}
