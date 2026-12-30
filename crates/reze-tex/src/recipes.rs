use rayon::prelude::*;
use crate::to_u8;
use crate::noise::{
    derive_calibrated_ao, ensure_metal_srgb_luminance, height_to_normals, linear_luminance,
    srgb_luminance, srgb_to_linear,
    tile_noise_xy, Fbm,
};
use reze_types::{RezeResult, TextureRecipe, TextureStats};

pub(crate) mod uv_image;

pub struct RawMaps {
    pub albedo_rgb: Vec<u8>,
    pub normal_rgb: Vec<u8>,
    pub orm_rgb: Vec<u8>,
    pub stats: TextureStats,
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)]
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn sanitize_f32(v: f32, fallback: f32, lo: f32, hi: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback.clamp(lo, hi)
    }
}

#[inline]
fn sanitize_rgb(rgb: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    [
        sanitize_f32(rgb[0], fallback[0], 0.0, 1.0),
        sanitize_f32(rgb[1], fallback[1], 0.0, 1.0),
        sanitize_f32(rgb[2], fallback[2], 0.0, 1.0),
    ]
}

/// Infallible previews keep a visible placeholder for a missing scan.
/// Use the checked path for bakes, exports and shared tiles.
pub fn generate_raw_maps(size: u32, recipe: &TextureRecipe) -> RawMaps {
    try_generate_raw_maps(size, recipe).unwrap_or_else(|_| crate::scan::missing(size))
}

pub fn try_generate_raw_maps(size: u32, recipe: &TextureRecipe) -> RezeResult<RawMaps> {
    // Self-contained generators do not use the procedural scratch maps.
    if let Some(tile) = uv_image::source(recipe) {
        return Ok(tile.preview(size));
    }
    match recipe {
        TextureRecipe::Mat { name, .. } if name == "scan" => return crate::scan::maps_with(size, recipe, None),
        TextureRecipe::Mat { .. } => return Ok(crate::finish::mat_maps(size, recipe)),
        TextureRecipe::CardAtlas { card_kind, tiles, base_color, seed } => {
            return Ok(crate::cards::generate(size, *card_kind, *tiles, *base_color, *seed).1);
        }
        TextureRecipe::Finish { base, .. } => return try_generate_raw_maps(size, base),
        TextureRecipe::Composite { base, decals, weathering } => {
            let base = try_generate_raw_maps(size, base)?;
            return Ok(crate::composite::generate_composite_maps(size, base, decals, weathering.as_ref()));
        }
        _ => {}
    }
    // These recipes never participate in the metallic luminance correction.
    // Other recipes keep float colors until that decision has been made.
    let direct = matches!(recipe,
        TextureRecipe::WovenFabric { .. } | TextureRecipe::MoldedRubber { .. }
        | TextureRecipe::TintedGlass { .. } | TextureRecipe::EmissiveLens { .. }
        | TextureRecipe::InteriorUpholstery { .. } | TextureRecipe::Surface { .. });
    Ok(procedural(size, recipe, direct))
}

fn pack_row(colors: &[[f32; 3]], rgb: &mut [u8]) {
    for (color, out) in colors.iter().zip(rgb.chunks_exact_mut(3)) {
        out.copy_from_slice(&color.map(to_u8));
    }
}

fn procedural(size: u32, recipe: &TextureRecipe, direct: bool) -> RawMaps {
    let s = size as usize;
    let n = s * s;
    let mut albedo_f = if direct { Vec::new() } else { vec![[0.5f32; 3]; n] };
    let mut albedo_rgb = if direct { vec![0; n * 3] } else { Vec::new() };
    let mut height = vec![0.5f32; n];
    let mut rough = vec![0.5f32; n];
    let mut metal_bin = vec![0u8; n];
    let normal_strength;
    let seed_used;
    let mut rows = |row: &(dyn Fn(usize, &mut [f32], &mut [[f32; 3]], &mut [f32], &mut [u8]) + Sync)| {
        let planes = (height.par_chunks_mut(s), rough.par_chunks_mut(s), metal_bin.par_chunks_mut(s))
            .into_par_iter().enumerate();
        if direct {
            // Each worker only needs one full-precision color row.
            planes.zip(albedo_rgb.par_chunks_mut(s * 3)).for_each_init(
                || vec![[0.5; 3]; s],
                |scratch, ((y, (h, r, m)), rgb)| {
                    row(y, h, scratch, r, m);
                    debug_assert!(m.iter().all(|&v| v == 0));
                    pack_row(scratch, rgb);
                },
            );
        } else {
            planes.zip(albedo_f.par_chunks_mut(s))
                .for_each(|((y, (h, r, m)), a)| row(y, h, a, r, m));
        }
    };

    match recipe {
        TextureRecipe::Mat { .. } | TextureRecipe::CardAtlas { .. }
        | TextureRecipe::Composite { .. } | TextureRecipe::Finish { .. } => unreachable!(),
        TextureRecipe::BrushedMetal {
            base_color,
            roughness_base,
            streak_strength,
            radial,
            normal_strength: ns_override,
            seed,
        } => {
            seed_used = *seed;
            let safe_col = sanitize_rgb(*base_color, [0.72, 0.74, 0.78]);
            let base = ensure_metal_srgb_luminance(safe_col, 0.22);
            let r_base = sanitize_f32(roughness_base.unwrap_or(0.28), 0.28, 0.14, 0.58);
            let s_str = sanitize_f32(streak_strength.unwrap_or(0.75), 0.75, 0.1, 1.5);
            let default_ns = if *radial { 0.10 } else { 0.11 };
            normal_strength = match ns_override {
                Some(v) => sanitize_f32(*v, default_ns, 0.0, 1.8),
                None => default_ns,
            };

            let isotropic_field = Fbm::<2>::new(s, 56, seed.wrapping_add(91));
            let streaks_field = Fbm::<3>::directional(s, 4, 128, *seed);
            let fine_streaks_field = Fbm::<2>::directional(s, 8, 192, seed.wrapping_add(17));
            let grain_field = Fbm::<2>::new(s, 24, seed.wrapping_add(91));
            rows(&|y, height, albedo_f, rough, metal_bin| {
                let v = y as f32 / s as f32;
                for x in 0..s {
                    let u = x as f32 / s as f32;
                    let idx = x;
                    let (streak, fine, grain) = if *radial {
                        // Concentric polar lathe turning & fine radial micro-grain (zero vertical stripes or angular seam)
                        let dx = u - 0.5;
                        let dy = v - 0.5;
                        let r = (dx * dx + dy * dy).sqrt() * 2.0;
                        let ring_c = tile_noise_xy(r, 0.25, 84, 1, *seed);
                        let ring_f = tile_noise_xy(r, 0.75, 210, 1, seed.wrapping_add(17));
                        let iso = isotropic_field.at(x, y);
                        (ring_c, ring_f, iso)
                    } else {
                        let st = streaks_field.at(x, y);
                        let fn_ = fine_streaks_field.at(x, y);
                        let gr = grain_field.at(x, y);
                        (st, fn_, gr)
                    };
                    let h = (0.55 * streak + 0.30 * fine + 0.15 * grain).clamp(0.0, 1.0);
                    height[idx] = h;

                    let shade = 0.92 + 0.14 * (h - 0.5) * s_str;
                    albedo_f[idx] = [
                        (base[0] * shade).clamp(0.42, 1.0),
                        (base[1] * shade).clamp(0.42, 1.0),
                        (base[2] * shade).clamp(0.42, 1.0),
                    ];
                    rough[idx] = (r_base + (0.5 - streak) * 0.24 + (grain - 0.5) * 0.16)
                        .clamp(0.08, 0.72);
                    metal_bin[idx] = 255;
                }
            });
        }

        TextureRecipe::WeatheredPaint {
            base_color,
            panel_grid,
            rivet_spacing,
            edge_wear,
            seed,
        } => {
            seed_used = *seed;
            let safe_col = sanitize_rgb(*base_color, [0.68, 0.70, 0.66]);
            let px = panel_grid[0].max(1) as f32;
            let py = panel_grid[1].max(1) as f32;
            let r_sp = (*rivet_spacing).max(6) as f32;
            let wear_amt = sanitize_f32(*edge_wear, 0.25, 0.0, 1.0);
            let bare_metal = [0.74f32, 0.76f32, 0.79f32];
            let grime_col = [
                safe_col[0] * 0.62,
                safe_col[1] * 0.60,
                safe_col[2] * 0.56,
            ];
            // Crisp panel grooves & rivets without wavy macro plastic wobble
            normal_strength = 2.2;

            let grime_field = Fbm::<3>::new(s, 8, *seed);
            let micro_field = Fbm::<2>::new(s, 48, seed.wrapping_add(31));
            let chip_noise_field = Fbm::<3>::new(s, 20, seed.wrapping_add(77));
            rows(&|y, height, albedo_f, rough, metal_bin| {
                let v = y as f32 / s as f32;
                for x in 0..s {
                    let u = x as f32 / s as f32;
                    let idx = x;

                    let gu = (u * px).fract();
                    let gv = (v * py).fract();
                    let dist_edge_u = gu.min(1.0 - gu) * (s as f32 / px);
                    let dist_edge_v = gv.min(1.0 - gv) * (s as f32 / py);
                    let dist_seam = dist_edge_u.min(dist_edge_v);

                    let seam = 1.0 - smoothstep(0.6, 2.2, dist_seam);
                    let grime = grime_field.at(x, y);
                    let micro = micro_field.at(x, y);

                    // Rivets placed cleanly inside panel borders
                    let rivet_band =
                        smoothstep(2.8, 4.5, dist_seam) * (1.0 - smoothstep(7.5, 9.5, dist_seam));
                    let rx_p = ((x as f32) / r_sp).fract() - 0.5;
                    let ry_p = ((y as f32) / r_sp).fract() - 0.5;
                    let r_dist = (rx_p * rx_p + ry_p * ry_p).sqrt() * r_sp;
                    let rivet = rivet_band * (1.0 - smoothstep(1.6, 2.8, r_dist));

                    // Edge wear exposing bare primer/metal along panel seams and rivet crowns
                    let chip_noise = chip_noise_field.at(x, y);
                    let wear_zone =
                        (1.0 - smoothstep(2.0, 6.5, dist_seam)) * (chip_noise + 0.35 * wear_amt);
                    let is_bare = (wear_zone > (1.06 - 0.52 * wear_amt))
                        || (rivet > 0.65 && wear_amt > 0.12);

                    let mut col = lerp3(
                        safe_col,
                        grime_col,
                        (seam * (0.26 + 0.28 * wear_amt) + (1.0 - grime) * 0.28).clamp(0.0, 0.80),
                    );
                    col = lerp3(
                        col,
                        [col[0] * 1.06, col[1] * 1.06, col[2] * 1.06],
                        (micro - 0.5) * 0.14,
                    );
                    if is_bare {
                        col = bare_metal;
                        metal_bin[idx] = 255;
                        rough[idx] = (0.24 + 0.12 * micro).clamp(0.14, 0.42);
                    } else {
                        metal_bin[idx] = 0;
                        rough[idx] = (0.44
                            + 0.26 * (1.0 - grime)
                            + 0.20 * seam
                            + 0.14 * (micro - 0.5))
                            .clamp(0.24, 0.88);
                    }
                    albedo_f[idx] = col;

                    // Keep flat panels crisp with fine paint micro-grain, recessed seams, and dome rivets
                    let h = 0.64 - 0.48 * seam + 0.30 * rivet + 0.052 * (micro - 0.5);
                    height[idx] = h.clamp(0.0, 1.0);
                }
            });
        }

        TextureRecipe::MoldedRubber {
            base_color,
            tread_ribs,
            tread_depth,
            sidewall_rings,
            seed,
        } => {
            seed_used = *seed;
            let safe_col = sanitize_rgb(*base_color, [0.06, 0.06, 0.07]);
            let ribs = (*tread_ribs).max(4) as f32;
            let depth = sanitize_f32(*tread_depth, 0.6, 0.0, 1.0);
            let rings = (*sidewall_rings).max(1) as f32;
            normal_strength = 3.2;

            let grain_field = Fbm::<2>::new(s, 192, *seed);
            let micro_field = Fbm::<3>::new(s, 40, *seed);
            let wear_field = Fbm::<2>::new(s, 8, seed.wrapping_add(13));
            rows(&|y, height, albedo_f, rough, metal_bin| {
                let v = y as f32 / s as f32;
                for x in 0..s {
                    let u = x as f32 / s as f32;
                    let idx = x;

                    let chevron = (u * ribs + (v - 0.5).abs() * 3.0).fract();
                    let groove_c =
                        smoothstep(0.14, 0.22, chevron) * (1.0 - smoothstep(0.78, 0.86, chevron));
                    let circ_rib = ((v * rings * 4.0).fract() - 0.5).abs() * 2.0;
                    let rib_val = smoothstep(0.18, 0.32, circ_rib);
                    let tread = (0.65 * groove_c + 0.35 * rib_val) * depth;

                    if depth <= 0.0 {
                        // Plain sidewall rubber: fine even grain, no broad patches.
                        let grain = grain_field.at(x, y);
                        height[idx] = 0.25 + 0.01 * grain;
                        let shade = 0.78 + 0.05 * (grain - 0.5);
                        albedo_f[idx] = [
                            (safe_col[0] * shade).clamp(0.03, 0.35),
                            (safe_col[1] * shade).clamp(0.03, 0.35),
                            (safe_col[2] * shade).clamp(0.03, 0.35),
                        ];
                        rough[idx] = 0.66 + 0.14 * (grain - 0.5);
                        metal_bin[idx] = 0;
                        continue;
                    }

                    let micro = micro_field.at(x, y);
                    let wear = wear_field.at(x, y);
                    let h = (0.25 + 0.65 * tread + 0.08 * micro).clamp(0.0, 1.0);
                    height[idx] = h;

                    let shade = 0.78 + 0.42 * tread + 0.16 * (wear - 0.5);
                    albedo_f[idx] = [
                        (safe_col[0] * shade).clamp(0.03, 0.35),
                        (safe_col[1] * shade).clamp(0.03, 0.35),
                        (safe_col[2] * shade).clamp(0.03, 0.35),
                    ];
                    rough[idx] = (0.64 + 0.24 * tread + 0.14 * (micro - 0.5)).clamp(0.46, 0.96);
                    metal_bin[idx] = 0;
                }
            });
        }

        TextureRecipe::AnodizedTitanium {
            base_color,
            metallic,
            roughness_base,
            radial,
            normal_strength: ns_override,
            seed,
        } => {
            seed_used = *seed;
            let safe_col = sanitize_rgb(*base_color, [0.52, 0.55, 0.60]);
            let req_m = sanitize_f32(metallic.unwrap_or(0.35), 0.35, 0.0, 1.0);
            let is_metal = req_m > 0.5;
            let col_base = if is_metal {
                ensure_metal_srgb_luminance(safe_col, 0.22)
            } else {
                safe_col
            };
            let r_base = sanitize_f32(roughness_base.unwrap_or(0.34), 0.34, 0.16, 0.62);
            let default_ns = if *radial { 0.12 } else { 0.14 };
            normal_strength = match ns_override {
                Some(v) => sanitize_f32(*v, default_ns, 0.0, 1.8),
                None => default_ns,
            };

            let fine_bead_field = Fbm::<3>::new(s, 72, seed.wrapping_add(59));
            let beads_field = Fbm::<3>::new(s, 52, *seed);
            let mottling_field = Fbm::<2>::new(s, 8, seed.wrapping_add(59));
            rows(&|y, height, albedo_f, rough, metal_bin| {
                let v = y as f32 / s as f32;
                for x in 0..s {
                    let u = x as f32 / s as f32;
                    let idx = x;
                    let (bead, mottle) = if *radial {
                        // Radial bead-blasted concentric finish (zero corrugated waves or angular blotches)
                        let dx = u - 0.5;
                        let dy = v - 0.5;
                        let r = (dx * dx + dy * dy).sqrt() * 2.0;
                        let ring = tile_noise_xy(r, 0.5, 96, 1, *seed);
                        let fine_bead = fine_bead_field.at(x, y);
                        (fine_bead, ring)
                    } else {
                        let b = beads_field.at(x, y);
                        let m = mottling_field.at(x, y);
                        (b, m)
                    };
                    let h = (0.62 * bead + 0.38 * mottle).clamp(0.0, 1.0);
                    height[idx] = h;

                    let shade = 0.88 + 0.22 * (mottle - 0.5) + 0.10 * (bead - 0.5);
                    albedo_f[idx] = [
                        (col_base[0] * shade).clamp(0.04, 1.0),
                        (col_base[1] * shade).clamp(0.04, 1.0),
                        (col_base[2] * shade).clamp(0.04, 1.0),
                    ];
                    rough[idx] = (r_base + (mottle - 0.5) * 0.24 + (bead - 0.5) * 0.16)
                        .clamp(0.12, 0.78);
                    metal_bin[idx] = if is_metal { 255 } else { 0 };
                }
            });
        }

        TextureRecipe::CastBronzePatina {
            base_color,
            patina_color,
            patina_amount,
            seed,
        } => {
            seed_used = *seed;
            let safe_col = sanitize_rgb(*base_color, [0.56, 0.42, 0.24]);
            let safe_pat = sanitize_rgb(*patina_color, [0.24, 0.52, 0.44]);
            let bronze_safe = ensure_metal_srgb_luminance(safe_col, 0.22);
            let pat_amt = sanitize_f32(*patina_amount, 0.35, 0.0, 1.0);
            normal_strength = 1.15;

            let macro_noise_field = Fbm::<3>::new(s, 14, *seed);
            let fine_noise_field = Fbm::<3>::new(s, 44, seed.wrapping_add(41));
            rows(&|y, height, albedo_f, rough, metal_bin| {
                for x in 0..s {
                    let idx = x;

                    let macro_n = macro_noise_field.at(x, y);
                    let fine_n = fine_noise_field.at(x, y);
                    let pat_mask =
                        (macro_n * 0.72 + fine_n * 0.28 + (pat_amt - 0.35) * 0.65).clamp(0.0, 1.0);
                    let pat_blend = smoothstep(0.50, 0.62, pat_mask);
                    let is_patina = pat_blend >= 0.5;

                    let h = (0.40 * macro_n + 0.60 * fine_n).clamp(0.0, 1.0);
                    height[idx] = h;

                    let pat_shade = 0.85 + 0.28 * (fine_n - 0.5);
                    let pat_rgb = [
                        (safe_pat[0] * pat_shade).clamp(0.08, 0.95),
                        (safe_pat[1] * pat_shade).clamp(0.08, 0.95),
                        (safe_pat[2] * pat_shade).clamp(0.08, 0.95),
                    ];
                    let br_shade = 0.90 + 0.22 * (h - 0.5);
                    let br_rgb = [
                        (bronze_safe[0] * br_shade).clamp(0.30, 1.0),
                        (bronze_safe[1] * br_shade).clamp(0.24, 1.0),
                        (bronze_safe[2] * br_shade).clamp(0.14, 1.0),
                    ];
                    albedo_f[idx] = lerp3(br_rgb, pat_rgb, pat_blend);

                    if is_patina {
                        rough[idx] = (0.64 + 0.22 * (fine_n - 0.5)).clamp(0.45, 0.90);
                        metal_bin[idx] = 0;
                    } else {
                        rough[idx] = (0.28 + 0.16 * (1.0 - fine_n)).clamp(0.16, 0.52);
                        metal_bin[idx] = 255;
                    }
                }
            });
        }

        TextureRecipe::DiamondPlate {
            base_color,
            tile_grid,
            seed,
        } => {
            seed_used = *seed;
            let safe_col = sanitize_rgb(*base_color, [0.72, 0.74, 0.78]);
            let base = ensure_metal_srgb_luminance(safe_col, 0.22);
            let gx = tile_grid[0].max(2) as f32;
            let gy = tile_grid[1].max(2) as f32;
            normal_strength = 3.4;

            let micro_field = Fbm::<3>::new(s, 28, *seed);
            rows(&|y, height, albedo_f, rough, metal_bin| {
                let v = y as f32 / s as f32;
                for x in 0..s {
                    let u = x as f32 / s as f32;
                    let idx = x;

                    let cu = (u * gx).floor() as i32;
                    let cv = (v * gy).floor() as i32;
                    let fu = (u * gx).fract() - 0.5;
                    let fv = (v * gy).fract() - 0.5;

                    let alt = (cu + cv).rem_euclid(2) == 0;
                    let (lu, lv) = if alt {
                        ((fu + fv) * 0.7071, (-fu + fv) * 0.7071)
                    } else {
                        ((fu - fv) * 0.7071, (fu + fv) * 0.7071)
                    };
                    let d = (lu / 0.28).abs() + (lv / 0.10).abs();
                    let ridge = 1.0 - smoothstep(0.75, 1.08, d);
                    let micro = micro_field.at(x, y);
                    let grime = tile_noise_xy(u, v, 8, 8, seed.wrapping_add(19));

                    height[idx] = (0.20 + 0.72 * ridge + 0.08 * micro).clamp(0.0, 1.0);
                    let shade = 0.84 + 0.26 * ridge + 0.12 * (micro - 0.5);
                    albedo_f[idx] = [
                        (base[0] * shade).clamp(0.42, 1.0),
                        (base[1] * shade).clamp(0.42, 1.0),
                        (base[2] * shade).clamp(0.42, 1.0),
                    ];
                    rough[idx] =
                        lerp(0.52 + 0.16 * (1.0 - grime), 0.22 + 0.10 * micro, ridge).clamp(0.14, 0.76);
                    metal_bin[idx] = 255;
                }
            });
        }

        TextureRecipe::WovenFabric {
            base_color,
            threads_per_tile,
            seed,
        } => {
            seed_used = *seed;
            let safe_col = sanitize_rgb(*base_color, [0.88, 0.84, 0.74]);
            let threads = (*threads_per_tile).clamp(6, 128) as f32;
            // The Sobel stencil spans a fixed number of texels. Doubling the
            // tile resolution halves its physical span for the same weave.
            normal_strength = 1.4 * (size as f32 / crate::WOVEN_REFERENCE_SIZE as f32);

            let slub_field = Fbm::<3>::new(s, 12, *seed);
            rows(&|y, height, albedo_f, rough, metal_bin| {
                let v = y as f32 / s as f32;
                for x in 0..s {
                    let u = x as f32 / s as f32;
                    let idx = x;

                    let tx = u * threads;
                    let ty = v * threads;
                    let ix = tx.floor() as i32;
                    let iy = ty.floor() as i32;
                    let fx = (tx.fract() - 0.5).abs() * 2.0;
                    let fy = (ty.fract() - 0.5).abs() * 2.0;

                    let warp_on_top = (ix + iy).rem_euclid(2) == 0;
                    let warp_h = (1.0 - fx * fx).max(0.0) * if warp_on_top { 1.0 } else { 0.45 };
                    let weft_h = (1.0 - fy * fy).max(0.0) * if !warp_on_top { 1.0 } else { 0.45 };
                    let weave = warp_h.max(weft_h);

                    let slub = slub_field.at(x, y);
                    let fiber = tile_noise_xy(
                        u,
                        v,
                        threads as u32 * 2,
                        threads as u32 * 2,
                        seed.wrapping_add(53),
                    );

                    height[idx] = (0.20 + 0.70 * weave + 0.10 * fiber).clamp(0.0, 1.0);
                    let shade = 0.93 + 0.09 * weave + 0.08 * (slub - 0.5);
                    albedo_f[idx] = [
                        (safe_col[0] * shade).clamp(0.05, 1.0),
                        (safe_col[1] * shade).clamp(0.05, 1.0),
                        (safe_col[2] * shade).clamp(0.05, 1.0),
                    ];
                    rough[idx] = (0.86 - 0.22 * weave + 0.14 * (slub - 0.5)).clamp(0.52, 0.96);
                    metal_bin[idx] = 0;
                }
            });
        }

        TextureRecipe::TintedGlass {
            base_color,
            roughness_base,
            seed,
        } => {
            seed_used = *seed;
            let safe_col = sanitize_rgb(*base_color, [0.42, 0.66, 0.78]);
            let r_base = sanitize_f32(*roughness_base, 0.12, 0.08, 0.35);
            // Very smooth normal (mean B >= 0.94) so specular reflections on glass stay crisp
            normal_strength = 0.28;

            let wipe_field = Fbm::<2>::directional(s, 6, 36, *seed);
            let smudge_field = Fbm::<3>::new(s, 10, seed.wrapping_add(29));
            rows(&|y, height, albedo_f, rough, metal_bin| {
                let v = y as f32 / s as f32;
                for x in 0..s {
                    let u = x as f32 / s as f32;
                    let idx = x;
                    // Micro-wiper / subtle diagonal polish streaks + soft edge gasket tint
                    let wipe = wipe_field.at(x, y);
                    let smudge = smudge_field.at(x, y);
                    let edge_d = u.min(1.0 - u).min(v).min(1.0 - v);
                    let edge_seal = 1.0 - smoothstep(0.015, 0.06, edge_d);

                    height[idx] = (0.50 + 0.06 * (wipe - 0.5) - 0.18 * edge_seal).clamp(0.0, 1.0);
                    let shade = (0.94 + 0.10 * (smudge - 0.5)) * (1.0 - 0.22 * edge_seal);
                    albedo_f[idx] = [
                        (safe_col[0] * shade).clamp(0.05, 1.0),
                        (safe_col[1] * shade).clamp(0.05, 1.0),
                        (safe_col[2] * shade).clamp(0.05, 1.0),
                    ];
                    // Ensure roughness_std >= 0.062 while keeping glossy glass feel
                    rough[idx] = (r_base
                        + (wipe - 0.5) * 0.18
                        + (smudge - 0.5) * 0.14
                        + 0.16 * edge_seal)
                        .clamp(0.06, 0.55);
                    metal_bin[idx] = 0;
                }
            });
        }

        TextureRecipe::EmissiveLens {
            base_color,
            rib_freq,
            seed,
        } => {
            seed_used = *seed;
            let safe_col = sanitize_rgb(*base_color, [0.98, 0.94, 0.82]);
            let freq = (*rib_freq).clamp(2, 48) as f32;
            normal_strength = 1.75;

            let micro_field = Fbm::<2>::new(s, 24, *seed);
            rows(&|y, height, albedo_f, rough, metal_bin| {
                let v = y as f32 / s as f32;
                for x in 0..s {
                    let u = x as f32 / s as f32;
                    let idx = x;
                    let dx = u - 0.5;
                    let dy = v - 0.5;
                    let r = (dx * dx + dy * dy).sqrt() * 2.0;

                    // Fresnel concentric rings + vertical fluted prism ribs
                    let fresnel = ((r * freq * 0.5).fract() - 0.5).abs() * 2.0;
                    let flute = ((u * freq * std::f32::consts::PI).sin()).abs();
                    let optic = (0.55 * fresnel + 0.45 * flute).clamp(0.0, 1.0);
                    let micro = micro_field.at(x, y);

                    height[idx] = (0.20 + 0.70 * optic + 0.10 * micro).clamp(0.0, 1.0);
                    let shade = 0.84 + 0.22 * optic;
                    albedo_f[idx] = [
                        (safe_col[0] * shade).clamp(0.06, 1.0),
                        (safe_col[1] * shade).clamp(0.06, 1.0),
                        (safe_col[2] * shade).clamp(0.06, 1.0),
                    ];
                    // Smooth glass optic crowns (~0.10) vs frosted prism valleys (~0.36)
                    rough[idx] = lerp(0.36, 0.10, optic) + (micro - 0.5) * 0.08;
                    rough[idx] = rough[idx].clamp(0.07, 0.52);
                    metal_bin[idx] = 0;
                }
            });
        }

        TextureRecipe::PerforatedHeatShield {
            base_color,
            hole_grid,
            seed,
        } => {
            seed_used = *seed;
            let safe_col = sanitize_rgb(*base_color, [0.80, 0.82, 0.86]);
            let chrome_col = ensure_metal_srgb_luminance(safe_col, 0.26);
            let gx = hole_grid[0].clamp(2, 32) as f32;
            let gy = hole_grid[1].clamp(2, 32) as f32;
            normal_strength = 2.6;

            let streak_field = Fbm::<3>::directional(s, 4, 96, *seed);
            let soot_field = Fbm::<2>::new(s, 20, seed.wrapping_add(37));
            rows(&|y, height, albedo_f, rough, metal_bin| {
                let v = y as f32 / s as f32;
                for x in 0..s {
                    let u = x as f32 / s as f32;
                    let idx = x;

                    let row = (v * gy).floor() as i32;
                    let stagger = if row.rem_euclid(2) == 1 { 0.5 } else { 0.0 };
                    let cu = (u * gx + stagger).fract() - 0.5;
                    let cv = (v * gy).fract() - 0.5;
                    let d = (cu * cu + cv * cv).sqrt();

                    // Hole interior d < 0.25, chamfered bevel 0.25..0.33, chrome land > 0.33
                    let land_mask = smoothstep(0.24, 0.33, d);
                    let streak = streak_field.at(x, y);
                    let soot = soot_field.at(x, y);

                    height[idx] = (0.08 + 0.84 * land_mask + 0.06 * (streak - 0.5)).clamp(0.0, 1.0);
                    if land_mask >= 0.5 {
                        let shade = 0.90 + 0.16 * (streak - 0.5);
                        albedo_f[idx] = [
                            (chrome_col[0] * shade).clamp(0.45, 1.0),
                            (chrome_col[1] * shade).clamp(0.45, 1.0),
                            (chrome_col[2] * shade).clamp(0.45, 1.0),
                        ];
                        rough[idx] = (0.20 + 0.14 * (0.5 - streak) + 0.08 * soot).clamp(0.10, 0.44);
                        metal_bin[idx] = 255;
                    } else {
                        // Soot-darkened interior cavity behind heat shield
                        let soot_shade = 0.06 + 0.05 * soot;
                        albedo_f[idx] = [soot_shade, soot_shade, soot_shade + 0.01];
                        rough[idx] = (0.80 + 0.12 * soot).clamp(0.68, 0.95);
                        metal_bin[idx] = 0;
                    }
                }
            });
        }

        TextureRecipe::InteriorUpholstery {
            base_color,
            stitch_grid,
            seed,
        } => {
            seed_used = *seed;
            let safe_col = sanitize_rgb(*base_color, [0.20, 0.19, 0.18]);
            let sx = stitch_grid[0].clamp(1, 24) as f32;
            let sy = stitch_grid[1].clamp(1, 24) as f32;
            normal_strength = 2.0;

            let pebble_field = Fbm::<3>::new(s, 52, *seed);
            let macro_wear_field = Fbm::<2>::new(s, 8, seed.wrapping_add(61));
            rows(&|y, height, albedo_f, rough, metal_bin| {
                let v = y as f32 / s as f32;
                for x in 0..s {
                    let u = x as f32 / s as f32;
                    let idx = x;

                    let gu = (u * sx).fract();
                    let gv = (v * sy).fract();
                    let du = gu.min(1.0 - gu) * (s as f32 / sx);
                    let dv = gv.min(1.0 - gv) * (s as f32 / sy);
                    let d_seam = du.min(dv);
                    let seam_groove = 1.0 - smoothstep(0.6, 3.0, d_seam);

                    // Quilted leather pillow contour + pebble grain
                    let puff = ((gu * std::f32::consts::PI).sin()
                        * (gv * std::f32::consts::PI).sin())
                    .clamp(0.0, 1.0)
                    .powf(0.45);
                    let pebble = pebble_field.at(x, y);
                    let macro_wear = macro_wear_field.at(x, y);

                    height[idx] = (0.28 + 0.50 * puff - 0.36 * seam_groove + 0.12 * pebble)
                        .clamp(0.0, 1.0);
                    let shade = (0.86 + 0.20 * puff + 0.14 * (macro_wear - 0.5))
                        * (1.0 - 0.28 * seam_groove);
                    albedo_f[idx] = [
                        (safe_col[0] * shade).clamp(0.03, 0.95),
                        (safe_col[1] * shade).clamp(0.03, 0.95),
                        (safe_col[2] * shade).clamp(0.03, 0.95),
                    ];
                    rough[idx] = (0.64 + 0.22 * seam_groove - 0.14 * puff + 0.14 * (pebble - 0.5))
                        .clamp(0.40, 0.94);
                    metal_bin[idx] = 0;
                }
            });
        }

        TextureRecipe::MachinedRim {
            base_color,
            spoke_count,
            radial_brush,
            seed,
        } => {
            seed_used = *seed;
            let safe_col = sanitize_rgb(*base_color, [0.78, 0.80, 0.84]);
            let alu_col = ensure_metal_srgb_luminance(safe_col, 0.26);
            let spokes = (*spoke_count).clamp(3, 24) as f32;
            let brush_amt = sanitize_f32(*radial_brush, 0.75, 0.0, 1.5);
            normal_strength = 1.05;

            let micro_field = Fbm::<2>::new(s, 36, seed.wrapping_add(73));
            rows(&|y, height, albedo_f, rough, metal_bin| {
                let v = y as f32 / s as f32;
                for x in 0..s {
                    let u = x as f32 / s as f32;
                    let idx = x;

                    let dx = u - 0.5;
                    let dy = v - 0.5;
                    let r = (dx * dx + dy * dy).sqrt() * 2.0;
                    let ang = dy.atan2(dx);

                    // CNC concentric lathe grooves + spoke/lug pocket relief
                    let lathe_fine = tile_noise_xy(r, 0.5, 180, 1, *seed);
                    let lathe_band = tile_noise_xy(r, 0.25, 48, 1, seed.wrapping_add(11));
                    let spoke_wave = ((ang * spokes).cos() * 0.5 + 0.5)
                        * smoothstep(0.18, 0.35, r)
                        * (1.0 - smoothstep(0.75, 0.92, r));
                    let micro = micro_field.at(x, y);

                    let h = (0.35
                        + 0.28 * spoke_wave
                        + 0.035 * lathe_fine * brush_amt.min(1.0)
                        + 0.02 * micro)
                        .clamp(0.0, 1.0);
                    height[idx] = h;

                    let shade = 0.88 + 0.16 * spoke_wave + 0.12 * (lathe_band - 0.5);
                    albedo_f[idx] = [
                        (alu_col[0] * shade).clamp(0.45, 1.0),
                        (alu_col[1] * shade).clamp(0.45, 1.0),
                        (alu_col[2] * shade).clamp(0.45, 1.0),
                    ];
                    rough[idx] = (0.24
                        + (0.5 - lathe_fine) * 0.20 * brush_amt
                        + (1.0 - spoke_wave) * 0.12
                        + (micro - 0.5) * 0.10)
                        .clamp(0.09, 0.62);
                    metal_bin[idx] = 255;
                }
            });
        }
        TextureRecipe::Surface {
            pattern,
            color_a,
            color_b,
            scale,
            normal_strength: ns_override,
            seed,
        } => {
            seed_used = *seed;
            let (def_a, def_b) = crate::surface::default_colors(*pattern);
            let a = sanitize_rgb(color_a.unwrap_or(def_a), def_a);
            let b = sanitize_rgb(color_b.unwrap_or(def_b), def_b);
            let tile = sanitize_f32(scale.unwrap_or(1.0), 1.0, 0.1, 20.0);
            let surface = crate::surface::Surface::new(*pattern, tile, size, *seed);
            // True slope of the relief, whatever the size and scale; the user value multiplies it.
            normal_strength = sanitize_f32(ns_override.unwrap_or(1.0), 1.0, 0.0, 4.0)
                * crate::surface::relief_m(*pattern)
                * size as f32
                / (8.0 * tile);

            rows(&|y, height, albedo, rough, _| {
                let v = y as f32 / s as f32;
                for x in 0..s {
                    let t = surface.texel(x as f32 / s as f32, v);
                    let col = lerp3(a, b, t.mix.clamp(0.0, 1.0));
                    albedo[x] = [0, 1, 2].map(|i| (col[i] * t.light[i]).clamp(0.0, 1.0));
                    height[x] = t.height.clamp(0.0, 1.0);
                    rough[x] = t.rough.clamp(0.08, 0.98);
                }
            });
        }
    }

    // Calibrate roughness std_dev >= 0.064 so flat_rough_maps == 0 under strict pbrcheck
    let r_mean = rough.iter().map(|&v| v as f64).sum::<f64>() / n as f64;
    let r_var = rough
        .iter()
        .map(|&v| (v as f64 - r_mean).powi(2))
        .sum::<f64>()
        / n as f64;
    let r_std = r_var.sqrt();
    if r_std < 0.064 {
        let boost = if r_std < 1e-4 {
            1.0
        } else {
            (0.074 / r_std).min(6.0)
        };
        let noise = (r_std < 1e-4).then(|| Fbm::<3>::new(s, 8, seed_used ^ 0x5555));
        rough.par_iter_mut().enumerate().for_each(|(i, rough)| {
            let v = if let Some(field) = &noise {
                r_mean + (field.at(i % s, i / s) as f64 - 0.5) * 0.28
            } else {
                r_mean + (*rough as f64 - r_mean) * boost
            };
            *rough = v.clamp(0.06, 0.96) as f32;
        });
    }

    // Check metallic texel linear luminance >= 0.20 (pbrcheck METAL_ALBEDO_MIN = 0.18)
    if !direct && metal_bin.iter().any(|&m| m > 127) {
        // Skip three sRGB conversions for every non-metal pixel. Keep the
        // original summation order so the threshold decision cannot change.
        let lum: Vec<f32> = albedo_f.par_iter().zip(&metal_bin)
            .map(|(&c, &m)| if m > 127 { srgb_luminance(c) } else { 0.0 })
            .collect();
        let metal_cnt = metal_bin.iter().filter(|&&m| m > 127).count();
        let avg_y = (lum.iter().map(|&l| l as f64).sum::<f64>() / metal_cnt as f64) as f32;
        if avg_y < 0.21 {
            albedo_f.par_iter_mut().zip(&metal_bin).for_each(|(albedo, &metal)| {
                if metal > 127 {
                    *albedo = ensure_metal_srgb_luminance(*albedo, 0.22);
                }
            });
        }
    }

    if !direct {
        albedo_rgb = vec![0; n * 3];
        albedo_rgb.par_chunks_mut(3 * s).zip(albedo_f.par_chunks(s))
            .for_each(|(out, colors)| pack_row(colors, out));
    }
    drop(albedo_f);

    // Finish roughness and metal before allocating any AO or normal scratch.
    let mut orm_rgb = vec![0u8; n * 3];
    orm_rgb.par_chunks_exact_mut(3).enumerate().for_each(|(i, orm)| {
        orm[1] = to_u8(rough[i]);
        orm[2] = metal_bin[i];
    });
    drop(rough);
    drop(metal_bin);

    // Plain rubber: the shared AO pass adds broad patches, so use the fine grain instead.
    let plain_rubber = matches!(recipe, TextureRecipe::MoldedRubber { tread_depth, .. } if *tread_depth <= 0.0);
    let ao_u8 = if plain_rubber {
        height
            .par_iter()
            .map(|&h| to_u8(0.89 + (h - 0.255) * 24.0))
            .collect()
    } else {
        derive_calibrated_ao(&height, size, seed_used)
    };

    orm_rgb.par_chunks_exact_mut(3).zip(ao_u8.par_iter())
        .for_each(|(orm, &ao)| orm[0] = ao);
    drop(ao_u8);
    let normal_rgb = height_to_normals(&height, size, normal_strength);
    drop(height);

    let stats = compute_stats(&albedo_rgb, &normal_rgb, &orm_rgb);
    RawMaps {
        albedo_rgb,
        normal_rgb,
        orm_rgb,
        stats,
    }
}

pub fn compute_stats(albedo_rgb: &[u8], normal_rgb: &[u8], orm_rgb: &[u8]) -> TextureStats {
    stats_with_channels::<3>(albedo_rgb, normal_rgb, orm_rgb)
}

/// Opacity does not contribute to metal luminance. Read RGB directly from
/// either layout to avoid allocating another image just for the statistics.
pub(crate) fn stats_with_channels<const N: usize>(albedo: &[u8], normal_rgb: &[u8], orm_rgb: &[u8]) -> TextureStats {
    let n = orm_rgb.len() / 3;
    if n == 0 {
        return TextureStats::default();
    }
    let nf = n as f64;
    let mut r_sum = 0.0f64;
    let mut ao_sum = 0.0f64;
    let mut nb_sum = 0.0f64;
    let mut mid_cnt = 0usize;
    let mut m_lum_sum = 0.0f64;
    let mut m_cnt = 0usize;
    let linear: [f32; 256] = std::array::from_fn(|v| srgb_to_linear(v as f32 / 255.0));

    for i in 0..n {
        let idx = i * 3;
        let ao = orm_rgb[idx] as f64 / 255.0;
        let rg = orm_rgb[idx + 1] as f64 / 255.0;
        let mt = orm_rgb[idx + 2] as f64 / 255.0;
        ao_sum += ao;
        r_sum += rg;
        nb_sum += normal_rgb[idx + 2] as f64 / 255.0;
        if mt > 0.2 && mt < 0.8 {
            mid_cnt += 1;
        }
        if mt > 0.5 {
            let rgb = [0, 1, 2].map(|c| linear[albedo[i * N + c] as usize]);
            m_lum_sum += linear_luminance(rgb) as f64;
            m_cnt += 1;
        }
    }

    let r_mean = r_sum / nf;
    let ao_mean = ao_sum / nf;
    let mut r_var = 0.0f64;
    let mut ao_var = 0.0f64;
    for i in 0..n {
        let idx = i * 3;
        let ao = orm_rgb[idx] as f64 / 255.0;
        let rg = orm_rgb[idx + 1] as f64 / 255.0;
        r_var += (rg - r_mean).powi(2);
        ao_var += (ao - ao_mean).powi(2);
    }

    TextureStats {
        roughness_mean: r_mean as f32,
        roughness_std: (r_var / nf).sqrt() as f32,
        metallic_mid_share: mid_cnt as f32 / nf as f32,
        metal_linear_luminance: if m_cnt > 0 {
            (m_lum_sum / m_cnt as f64) as f32
        } else {
            0.0
        },
        ao_mean: ao_mean as f32,
        ao_std: (ao_var / nf).sqrt() as f32,
        normal_b_mean: (nb_sum / nf) as f32,
    }
}

#[test]
fn immediate_rows_match_full_precision_color_planes() {
    let mut recipes = crate::tests::all_recipes();
    for pattern in ["brick", "wood", "checker", "stone", "roof_tile"] {
        let r = serde_json::json!({"kind":"surface", "pattern":pattern, "seed":41, "scale":0.31});
        recipes.push((pattern, serde_json::from_value(r).unwrap()));
    }
    for (name, recipe) in recipes {
        for size in [64, 79] {
            let actual = generate_raw_maps(size, &recipe);
            let reference = procedural(size, &recipe, false);
            assert!(actual.albedo_rgb == reference.albedo_rgb, "{name} color at {size}");
            assert!(actual.normal_rgb == reference.normal_rgb, "{name} normals at {size}");
            assert!(actual.orm_rgb == reference.orm_rgb, "{name} ORM at {size}");
            assert_eq!(actual.stats, reference.stats, "{name} statistics at {size}");
        }
    }
}
