use reze_tex::vfx::{
    generate_flipbook, water_flow_maps, write_flipbook_png, write_water_flow_maps, VfxKind,
};
use std::path::PathBuf;

#[test]
fn vfx_flipbooks_are_loop_seamless_and_have_valid_alpha_and_color() {
    for kind in [VfxKind::Smoke, VfxKind::Fire, VfxKind::Steam] {
        let atlas = generate_flipbook(kind, 512, 7).expect("flipbook");
        assert_eq!(atlas.grid, 8);
        assert_eq!(atlas.frames, 64);
        assert_eq!(atlas.rgba.len(), 512 * 512 * 4);

        let s = 512usize;
        let cell = 64usize;
        // Compare frame 0 (top-left) vs frame 63 (bottom-right) and frame 0 vs frame 1:
        // loop continuity requires frame 63 -> frame 0 step to be comparable to frame 0 -> frame 1!
        let frame_diff = |f0: usize, f1: usize| -> f32 {
            let (fx0, fy0) = ((f0 % 8) * cell, (f0 / 8) * cell);
            let (fx1, fy1) = ((f1 % 8) * cell, (f1 / 8) * cell);
            let mut sum = 0.0f32;
            for y in 0..cell {
                for x in 0..cell {
                    let a = ((fy0 + y) * s + (fx0 + x)) * 4;
                    let b = ((fy1 + y) * s + (fx1 + x)) * 4;
                    for c in 0..4 {
                        sum += (atlas.rgba[a + c] as f32 - atlas.rgba[b + c] as f32).abs();
                    }
                }
            }
            sum / (cell * cell * 4) as f32
        };

        let d_adj = frame_diff(0, 1);
        let d_wrap = frame_diff(63, 0);
        assert!(d_adj > 0.1, "{kind:?}: flipbook appears static (d_adj={d_adj:.3})");
        assert!(
            d_wrap <= d_adj * 1.6 + 1.5,
            "{kind:?}: loop discontinuity frame 63->0 ({d_wrap:.2}) >> frame 0->1 ({d_adj:.2})"
        );

        // Verify non-trivial alpha and hot blackbody core for fire.
        let max_alpha = atlas.rgba.chunks_exact(4).map(|p| p[3]).max().unwrap_or(0);
        let min_alpha = atlas.rgba.chunks_exact(4).map(|p| p[3]).min().unwrap_or(255);
        assert!(max_alpha >= 120 && min_alpha == 0, "{kind:?}: alpha range [{min_alpha}, {max_alpha}]");
        if kind == VfxKind::Fire {
            let has_hot_core = atlas.rgba.chunks_exact(4).any(|p| p[0] > 235 && p[1] > 180 && p[3] > 150);
            assert!(has_hot_core, "fire flipbook missing hot yellow-white core");
        }
    }

    assert!(generate_flipbook(VfxKind::Smoke, 300, 1).is_err());
    assert!(VfxKind::from_name("lava_invalid").is_err());
}

#[test]
fn water_flow_maps_are_exact_periodic_and_valid_normals() {
    let maps = water_flow_maps(256, [0.8, 0.6], 11).expect("water flow maps");
    let s = 256usize;

    for px in maps.normal_rgb.chunks_exact(3) {
        assert!(px[2] >= 140, "water normal Z invalid: {px:?}");
    }
    let max_foam = maps.foam_rgb.iter().copied().max().unwrap_or(0);
    assert!(max_foam >= 40, "water foam map unexpectedly empty (max={max_foam})");

    let diff = |buf: &[u8], x0: usize, y0: usize, x1: usize, y1: usize| -> f32 {
        let a = (y0 * s + x0) * 3;
        let b = (y1 * s + x1) * 3;
        (buf[a] as f32 - buf[b] as f32)
            .abs()
            .max((buf[a + 1] as f32 - buf[b + 1] as f32).abs())
            .max((buf[a + 2] as f32 - buf[b + 2] as f32).abs())
    };
    for (label, buf) in [("normal", &maps.normal_rgb), ("foam", &maps.foam_rgb), ("flow", &maps.flow_rgb)] {
        let seam_u: f32 = (0..s).map(|y| diff(buf, s - 1, y, 0, y)).sum::<f32>() / s as f32;
        let max_int_u: f32 = (0..s - 1)
            .map(|x| (0..s).map(|y| diff(buf, x, y, x + 1, y)).sum::<f32>() / s as f32)
            .fold(0.0f32, f32::max);
        let seam_v: f32 = (0..s).map(|x| diff(buf, x, s - 1, x, 0)).sum::<f32>() / s as f32;
        let max_int_v: f32 = (0..s - 1)
            .map(|y| (0..s).map(|x| diff(buf, x, y, x, y + 1)).sum::<f32>() / s as f32)
            .fold(0.0f32, f32::max);
        assert!(
            seam_u <= max_int_u.max(1.0) * 1.15 + 2.0,
            "water {label} u-seam={seam_u:.2} vs max_interior={max_int_u:.2}"
        );
        assert!(
            seam_v <= max_int_v.max(1.0) * 1.15 + 2.0,
            "water {label} v-seam={seam_v:.2} vs max_interior={max_int_v:.2}"
        );
    }

    // Invalid inputs refused cleanly
    assert!(water_flow_maps(256, [0.0, 0.0], 1).is_err());
    assert!(water_flow_maps(256, [f32::NAN, 1.0], 1).is_err());
    assert!(water_flow_maps(300, [1.0, 0.0], 1).is_err());

    // Optional preview export when REZE_VFX_PREVIEW_DIR is set
    if let Some(dir) = std::env::var_os("REZE_VFX_PREVIEW_DIR") {
        let root = PathBuf::from(dir);
        write_flipbook_png(VfxKind::Smoke, 1024, 7, &root.join("smoke_flipbook.png")).unwrap();
        write_flipbook_png(VfxKind::Fire, 1024, 7, &root.join("fire_flipbook.png")).unwrap();
        write_water_flow_maps(1024, [0.8, 0.6], 11, &root).unwrap();
    }
}
