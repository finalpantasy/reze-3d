use reze_tex::mat::{self, Ctx};
use reze_tex::recipes::generate_raw_maps;
use reze_types::TextureRecipe;

#[test]
fn all_named_materials_are_exact_unit_periodic() {
    let mut bad = Vec::new();
    for info in &mat::ALL {
        if matches!(info.name, "image" | "clear_glass") {
            continue;
        }
        let repeats = [info.repeat, (info.repeat * 0.2).max(0.005), 0.02, 0.004];
        for repeat in repeats {
            let ctx = Ctx {
                a: mat::rgb(info.a),
                b: mat::rgb(info.b),
                repeat,
                seed: 42,
                texel_m: repeat / 512.0,
            };
            let mut max_u_err = 0.0f32;
            let mut max_v_err = 0.0f32;
            for step in 0..32 {
                let t = (step as f32 + 0.37) / 32.0;
                // Check u -> u + 1 periodicity at u = 0.0, 0.01, 0.5, 0.99
                for u in [0.0f32, 0.002, 0.5, 0.998] {
                    let p0 = mat::texel(info.name, &ctx, u, t);
                    let p1 = mat::texel(info.name, &ctx, u + 1.0, t);
                    let err = (p0.c[0] - p1.c[0])
                        .abs()
                        .max((p0.c[1] - p1.c[1]).abs())
                        .max((p0.c[2] - p1.c[2]).abs())
                        .max((p0.h - p1.h).abs())
                        .max((p0.r - p1.r).abs());
                    max_u_err = max_u_err.max(err);
                }
                // Check v -> v + 1 periodicity at v = 0.0, 0.01, 0.5, 0.99
                for v in [0.0f32, 0.002, 0.5, 0.998] {
                    let p0 = mat::texel(info.name, &ctx, t, v);
                    let p1 = mat::texel(info.name, &ctx, t, v + 1.0);
                    let err = (p0.c[0] - p1.c[0])
                        .abs()
                        .max((p0.c[1] - p1.c[1]).abs())
                        .max((p0.c[2] - p1.c[2]).abs())
                        .max((p0.h - p1.h).abs())
                        .max((p0.r - p1.r).abs());
                    max_v_err = max_v_err.max(err);
                }
            }
            if max_u_err > 1e-3 || max_v_err > 1e-3 {
                bad.push(format!(
                    "{} (repeat={repeat:.4}): max_u_err={max_u_err:.4}, max_v_err={max_v_err:.4}",
                    info.name
                ));
                break;
            }
        }
    }
    assert!(bad.is_empty(), "non-periodic materials:\n{}", bad.join("\n"));
}

#[test]
fn baked_maps_wrap_cleanly_at_tile_borders() {
    let cases = [
        ("canvas", 0.048),
        ("canvas", 0.2),
        ("knit", 0.10f32),
        ("knit", 0.02),
        ("denim", 0.004),
        ("denim", 0.016),
        ("denim", 0.08),
        ("aged_brass", 0.3),
        ("brushed_steel", 0.25),
        ("brushed_steel", 0.02),
        ("wood", 1.0),
        ("scales", 0.12),
        ("feathers", 0.20),
    ];
    let size = 128u32;
    let s = size as usize;
    for (name, repeat) in cases {
        let recipe = TextureRecipe::Mat {
            name: name.to_string(),
            colors: Vec::new(),
            repeat,
            rough: None,
            metal: None,
            path: None,
            seed: 42,
            emissive_strength: None,
            relief: None,
        };
        let raw = generate_raw_maps(size, &recipe);
        let diff = |buf: &[u8], x0: usize, y0: usize, x1: usize, y1: usize| -> f32 {
            let a = (y0 * s + x0) * 3;
            let b = (y1 * s + x1) * 3;
            (buf[a] as f32 - buf[b] as f32)
                .abs()
                .max((buf[a + 1] as f32 - buf[b + 1] as f32).abs())
                .max((buf[a + 2] as f32 - buf[b + 2] as f32).abs())
        };
        for (label, buf) in [("albedo", &raw.albedo_rgb), ("normal", &raw.normal_rgb), ("orm", &raw.orm_rgb)] {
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
                "{name} (repeat={repeat}) {label} u-border seam: seam={seam_u:.2} vs max_interior={max_int_u:.2}"
            );
            assert!(
                seam_v <= max_int_v.max(1.0) * 1.15 + 2.0,
                "{name} (repeat={repeat}) {label} v-border seam: seam={seam_v:.2} vs max_interior={max_int_v:.2}"
            );
        }
    }
}
