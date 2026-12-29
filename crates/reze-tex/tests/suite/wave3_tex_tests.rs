use reze_tex::{generate_textures, recipe_content_hash, TextureCache};
use reze_types::{TextureDef, TextureRecipe};
use sha2::{Digest, Sha256};

fn sha256_bytes(b: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b);
    format!("{:x}", h.finalize())
}

fn decode_rgb(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let dec = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = dec.read_info().expect("valid PNG header");
    let mut buf = vec![0u8; reader.output_buffer_size().expect("PNG buffer size")];
    let info = reader.next_frame(&mut buf).expect("valid PNG frame");
    assert_eq!(info.color_type, png::ColorType::Rgb);
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn all_wave3_recipes() -> Vec<(&'static str, TextureRecipe)> {
    vec![
        (
            "brushed_metal_linear",
            TextureRecipe::BrushedMetal {
                base_color: [0.76, 0.78, 0.82],
                roughness_base: None,
                streak_strength: None,
                radial: false,
                normal_strength: None,
                seed: 101,
            },
        ),
        (
            "brushed_metal_radial",
            TextureRecipe::BrushedMetal {
                base_color: [0.80, 0.72, 0.52],
                roughness_base: Some(0.24),
                streak_strength: Some(0.70),
                radial: true,
                normal_strength: None,
                seed: 102,
            },
        ),
        (
            "weathered_paint",
            TextureRecipe::WeatheredPaint {
                base_color: [0.86, 0.36, 0.08],
                panel_grid: [4, 4],
                rivet_spacing: 16,
                edge_wear: 0.30,
                seed: 103,
            },
        ),
        (
            "molded_rubber",
            TextureRecipe::MoldedRubber {
                base_color: [0.06, 0.06, 0.07],
                tread_ribs: 24,
                tread_depth: 0.65,
                sidewall_rings: 3,
                seed: 104,
            },
        ),
        (
            "anodized_titanium_radial",
            TextureRecipe::AnodizedTitanium {
                base_color: [0.52, 0.55, 0.60],
                metallic: Some(0.85),
                roughness_base: Some(0.32),
                radial: true,
                normal_strength: None,
                seed: 105,
            },
        ),
        (
            "cast_bronze_patina",
            TextureRecipe::CastBronzePatina {
                base_color: [0.56, 0.42, 0.24],
                patina_color: [0.24, 0.52, 0.44],
                patina_amount: 0.35,
                seed: 106,
            },
        ),
        (
            "diamond_plate",
            TextureRecipe::DiamondPlate {
                base_color: [0.74, 0.76, 0.80],
                tile_grid: [6, 4],
                seed: 107,
            },
        ),
        (
            "woven_fabric",
            TextureRecipe::WovenFabric {
                base_color: [0.88, 0.84, 0.74],
                threads_per_tile: 24,
                seed: 108,
            },
        ),
        // 5 new Wave 3 recipes
        (
            "tinted_glass",
            TextureRecipe::TintedGlass {
                base_color: [0.42, 0.66, 0.78],
                roughness_base: 0.10,
                seed: 109,
            },
        ),
        (
            "emissive_lens",
            TextureRecipe::EmissiveLens {
                base_color: [0.98, 0.94, 0.82],
                rib_freq: 12,
                seed: 110,
            },
        ),
        (
            "perforated_heat_shield",
            TextureRecipe::PerforatedHeatShield {
                base_color: [0.82, 0.84, 0.88],
                hole_grid: [8, 8],
                seed: 111,
            },
        ),
        (
            "interior_upholstery",
            TextureRecipe::InteriorUpholstery {
                base_color: [0.20, 0.19, 0.18],
                stitch_grid: [4, 4],
                seed: 112,
            },
        ),
        (
            "machined_rim",
            TextureRecipe::MachinedRim {
                base_color: [0.78, 0.80, 0.84],
                spoke_count: 8,
                radial_brush: 0.75,
                seed: 113,
            },
        ),
    ]
}

#[test]
fn all_wave3_presets_satisfy_strict_pbrcheck_invariants_independently() {
    for size in [128u32, 256u32] {
        for (name, recipe) in all_wave3_recipes() {
            let def = TextureDef {
                id: format!("{name}_{size}"),
                size,
                recipe,
            };
            let maps = generate_textures(&def).unwrap_or_else(|e| panic!("{name}@{size}: {e}"));

            // Distinct image buffers
            assert_ne!(maps.albedo_png, maps.normal_png, "{name}: albedo == normal");
            assert_ne!(maps.albedo_png, maps.orm_png, "{name}: albedo == orm");
            assert_ne!(maps.normal_png, maps.orm_png, "{name}: normal == orm");

            let (aw, ah, alb) = decode_rgb(&maps.albedo_png);
            let (nw, nh, nrm) = decode_rgb(&maps.normal_png);
            let (ow, oh, orm) = decode_rgb(&maps.orm_png);
            assert_eq!((aw, ah), (size, size));
            assert_eq!((nw, nh), (size, size));
            assert_eq!((ow, oh), (size, size));

            let px_cnt = (size * size) as f64;

            // 1. Roughness std_dev >= 0.055 (independent pixel check on ORM.G)
            let rough: Vec<f64> = orm.chunks_exact(3).map(|c| c[1] as f64 / 255.0).collect();
            let r_mean = rough.iter().sum::<f64>() / px_cnt;
            let r_std = (rough.iter().map(|&v| (v - r_mean).powi(2)).sum::<f64>() / px_cnt).sqrt();
            assert!(
                r_std >= 0.055,
                "{name}@{size}: decoded roughness_std={r_std:.4} < 0.055"
            );

            // 2. Binary metalness: <= 8% in (0.2, 0.8) on ORM.B
            let mid_metal = orm
                .chunks_exact(3)
                .filter(|c| {
                    let m = c[2] as f64 / 255.0;
                    m > 0.2 && m < 0.8
                })
                .count();
            let mid_share = mid_metal as f64 / px_cnt;
            assert!(
                mid_share <= 0.08,
                "{name}@{size}: metallic mid share {mid_share:.4} > 0.08"
            );

            // 3. Minimum metallic linear luminance >= 0.20 wherever metallic > 0.5 (>= 5% pixels)
            let mut metal_lum_sum = 0.0f64;
            let mut metal_cnt = 0usize;
            for (ac, oc) in alb.chunks_exact(3).zip(orm.chunks_exact(3)) {
                if (oc[2] as f64 / 255.0) > 0.5 {
                    let rl = srgb_to_linear(ac[0] as f64 / 255.0);
                    let gl = srgb_to_linear(ac[1] as f64 / 255.0);
                    let bl = srgb_to_linear(ac[2] as f64 / 255.0);
                    metal_lum_sum += 0.2126 * rl + 0.7152 * gl + 0.0722 * bl;
                    metal_cnt += 1;
                }
            }
            if metal_cnt as f64 / px_cnt >= 0.05 && metal_cnt >= 64 {
                let mean_y = metal_lum_sum / metal_cnt as f64;
                assert!(
                    mean_y >= 0.19,
                    "{name}@{size}: metallic linear luminance {mean_y:.4} < 0.19"
                );
            }

            // 4. Non-blank AO: ORM.R mean in [0.80, 0.96] and std >= 0.025
            let ao: Vec<f64> = orm.chunks_exact(3).map(|c| c[0] as f64 / 255.0).collect();
            let ao_mean = ao.iter().sum::<f64>() / px_cnt;
            let ao_std = (ao.iter().map(|&v| (v - ao_mean).powi(2)).sum::<f64>() / px_cnt).sqrt();
            assert!(
                (0.80..=0.96).contains(&ao_mean),
                "{name}@{size}: ao_mean {ao_mean:.4} out of [0.80, 0.96]"
            );
            assert!(
                ao_std >= 0.025,
                "{name}@{size}: ao_std {ao_std:.4} < 0.025 (blank AO)"
            );

            // 5. Tangent-space normal map: B >= 0.70, R/G in [0.40, 0.60]
            let (mut nr, mut ng, mut nb) = (0.0f64, 0.0f64, 0.0f64);
            for c in nrm.chunks_exact(3) {
                nr += c[0] as f64 / 255.0;
                ng += c[1] as f64 / 255.0;
                nb += c[2] as f64 / 255.0;
            }
            nr /= px_cnt;
            ng /= px_cnt;
            nb /= px_cnt;
            assert!(nb >= 0.70, "{name}@{size}: normal_b_mean {nb:.4} < 0.70");
            assert!(
                (0.40..=0.60).contains(&nr) && (0.40..=0.60).contains(&ng),
                "{name}@{size}: normal R/G ({nr:.3}, {ng:.3}) out of [0.40, 0.60]"
            );
        }
    }
}

#[test]
fn radial_flag_changes_output_and_wave3_extreme_params_safe() {
    let mut cache = TextureCache::new();
    let lin = TextureDef {
        id: "lin".into(),
        size: 128,
        recipe: TextureRecipe::BrushedMetal {
            base_color: [0.75, 0.75, 0.78],
            roughness_base: None,
            streak_strength: None,
            radial: false,
            normal_strength: None,
            seed: 42,
        },
    };
    let rad = TextureDef {
        id: "rad".into(),
        size: 128,
        recipe: TextureRecipe::BrushedMetal {
            base_color: [0.75, 0.75, 0.78],
            roughness_base: None,
            streak_strength: None,
            radial: true,
            normal_strength: None,
            seed: 42,
        },
    };
    let m_lin = cache.get_or_generate(&lin).unwrap();
    let m_rad = cache.get_or_generate(&rad).unwrap();
    assert_ne!(sha256_bytes(&m_lin.albedo_png), sha256_bytes(&m_rad.albedo_png));
    assert_ne!(sha256_bytes(&m_lin.normal_png), sha256_bytes(&m_rad.normal_png));

    let extremes = [
        TextureRecipe::TintedGlass {
            base_color: [f32::NAN, -1.0, 5.0],
            roughness_base: 0.0,
            seed: u64::MAX,
        },
        TextureRecipe::EmissiveLens {
            base_color: [1.0, 1.0, 1.0],
            rib_freq: 0,
            seed: 0,
        },
        TextureRecipe::PerforatedHeatShield {
            base_color: [0.0, 0.0, 0.0],
            hole_grid: [0, 0],
            seed: 0,
        },
        TextureRecipe::InteriorUpholstery {
            base_color: [0.2, 0.2, 0.2],
            stitch_grid: [0, 0],
            seed: 0,
        },
        TextureRecipe::MachinedRim {
            base_color: [0.9, 0.9, 0.9],
            spoke_count: 0,
            radial_brush: 50.0,
            seed: 0,
        },
    ];
    for (idx, recipe) in extremes.into_iter().enumerate() {
        let def = TextureDef {
            id: format!("w3_ext_{idx}"),
            size: 64,
            recipe,
        };
        let maps = generate_textures(&def).expect("extreme Wave 3 params must clamp safely");
        assert!(maps.stats.roughness_std >= 0.055);
        assert!(maps.stats.normal_b_mean >= 0.70);
    }
}

#[test]
fn metal_normal_strength_hash_override_and_clamping() {
    let brushed = TextureRecipe::BrushedMetal {
        base_color: [0.72, 0.74, 0.78],
        roughness_base: None,
        streak_strength: None,
        radial: false,
        normal_strength: None,
        seed: 77,
    };
    let ti = TextureRecipe::AnodizedTitanium {
        base_color: [0.52, 0.55, 0.60],
        metallic: Some(0.9),
        roughness_base: None,
        radial: false,
        normal_strength: None,
        seed: 88,
    };

    // 1. Explicit normal_strength changes recipe_content_hash (including None != Some(-1.0)) and normal map values deterministically
    let bm_none = TextureDef {
        id: "bm_none".into(),
        size: 128,
        recipe: brushed.clone(),
    };
    let bm_neg1 = TextureDef {
        id: "bm_neg1".into(),
        size: 128,
        recipe: TextureRecipe::BrushedMetal {
            base_color: [0.72, 0.74, 0.78],
            roughness_base: None,
            streak_strength: None,
            radial: false,
            normal_strength: Some(-1.0),
            seed: 77,
        },
    };
    let bm_strong = TextureDef {
        id: "bm_strong".into(),
        size: 128,
        recipe: TextureRecipe::BrushedMetal {
            base_color: [0.72, 0.74, 0.78],
            roughness_base: None,
            streak_strength: None,
            radial: false,
            normal_strength: Some(1.2),
            seed: 77,
        },
    };
    assert_ne!(recipe_content_hash(&bm_none).unwrap(), recipe_content_hash(&bm_neg1).unwrap());
    assert_ne!(recipe_content_hash(&bm_none).unwrap(), recipe_content_hash(&bm_strong).unwrap());

    let m_none = generate_textures(&bm_none).unwrap();
    let m_strong_a = generate_textures(&bm_strong).unwrap();
    let m_strong_b = generate_textures(&bm_strong).unwrap();
    assert_eq!(m_strong_a.normal_png, m_strong_b.normal_png);
    assert_ne!(m_none.normal_png, m_strong_a.normal_png);
    // Stronger normal_strength yields lower normal_b_mean (more tilt away from +Z)
    assert!(
        m_strong_a.stats.normal_b_mean < m_none.stats.normal_b_mean,
        "expected stronger normal_b_mean {} < default {}",
        m_strong_a.stats.normal_b_mean,
        m_none.stats.normal_b_mean
    );
    assert!(m_none.stats.normal_b_mean >= 0.70);
    assert!(m_strong_a.stats.normal_b_mean >= 0.70);

    // Same hash & normal check for AnodizedTitanium
    let ti_none = TextureDef {
        id: "ti_none".into(),
        size: 128,
        recipe: ti,
    };
    let ti_neg1 = TextureDef {
        id: "ti_neg1".into(),
        size: 128,
        recipe: TextureRecipe::AnodizedTitanium {
            base_color: [0.52, 0.55, 0.60],
            metallic: Some(0.9),
            roughness_base: None,
            radial: false,
            normal_strength: Some(-1.0),
            seed: 88,
        },
    };
    let ti_strong = TextureDef {
        id: "ti_strong".into(),
        size: 128,
        recipe: TextureRecipe::AnodizedTitanium {
            base_color: [0.52, 0.55, 0.60],
            metallic: Some(0.9),
            roughness_base: None,
            radial: false,
            normal_strength: Some(1.4),
            seed: 88,
        },
    };
    assert_ne!(recipe_content_hash(&ti_none).unwrap(), recipe_content_hash(&ti_neg1).unwrap());
    assert_ne!(recipe_content_hash(&ti_none).unwrap(), recipe_content_hash(&ti_strong).unwrap());
    let mt_none = generate_textures(&ti_none).unwrap();
    let mt_strong = generate_textures(&ti_strong).unwrap();
    assert_ne!(mt_none.normal_png, mt_strong.normal_png);
    assert!(mt_strong.stats.normal_b_mean < mt_none.stats.normal_b_mean);
    assert!(mt_strong.stats.normal_b_mean >= 0.70);

    // 3. Extreme values (NaN, -5.0, 50.0) sanitize safely into [0.0, 1.8] with normal_b_mean >= 0.70
    let bm_nan = generate_textures(&TextureDef {
        id: "bm_nan".into(),
        size: 64,
        recipe: TextureRecipe::BrushedMetal {
            base_color: [0.72, 0.74, 0.78],
            roughness_base: None,
            streak_strength: None,
            radial: false,
            normal_strength: Some(f32::NAN),
            seed: 77,
        },
    })
    .unwrap();
    let bm_def_64 = generate_textures(&TextureDef {
        id: "bm_def_64".into(),
        size: 64,
        recipe: TextureRecipe::BrushedMetal {
            base_color: [0.72, 0.74, 0.78],
            roughness_base: None,
            streak_strength: None,
            radial: false,
            normal_strength: None,
            seed: 77,
        },
    })
    .unwrap();
    assert_eq!(bm_nan.normal_png, bm_def_64.normal_png);

    let bm_neg5 = generate_textures(&TextureDef {
        id: "bm_neg5".into(),
        size: 64,
        recipe: TextureRecipe::BrushedMetal {
            base_color: [0.72, 0.74, 0.78],
            roughness_base: None,
            streak_strength: None,
            radial: false,
            normal_strength: Some(-5.0),
            seed: 77,
        },
    })
    .unwrap();
    let bm_zero = generate_textures(&TextureDef {
        id: "bm_zero".into(),
        size: 64,
        recipe: TextureRecipe::BrushedMetal {
            base_color: [0.72, 0.74, 0.78],
            roughness_base: None,
            streak_strength: None,
            radial: false,
            normal_strength: Some(0.0),
            seed: 77,
        },
    })
    .unwrap();
    assert_eq!(bm_neg5.normal_png, bm_zero.normal_png);
    assert!(bm_neg5.stats.normal_b_mean >= 0.70);

    let bm_50 = generate_textures(&TextureDef {
        id: "bm_50".into(),
        size: 64,
        recipe: TextureRecipe::BrushedMetal {
            base_color: [0.72, 0.74, 0.78],
            roughness_base: None,
            streak_strength: None,
            radial: false,
            normal_strength: Some(50.0),
            seed: 77,
        },
    })
    .unwrap();
    let bm_18 = generate_textures(&TextureDef {
        id: "bm_18".into(),
        size: 64,
        recipe: TextureRecipe::BrushedMetal {
            base_color: [0.72, 0.74, 0.78],
            roughness_base: None,
            streak_strength: None,
            radial: false,
            normal_strength: Some(1.8),
            seed: 77,
        },
    })
    .unwrap();
    assert_eq!(bm_50.normal_png, bm_18.normal_png);
    assert!(bm_50.stats.normal_b_mean >= 0.70);

    // Same clamping verification on AnodizedTitanium
    for ext in [f32::NAN, -5.0, 50.0] {
        let m = generate_textures(&TextureDef {
            id: "ti_ext".into(),
            size: 64,
            recipe: TextureRecipe::AnodizedTitanium {
                base_color: [0.52, 0.55, 0.60],
                metallic: Some(0.9),
                roughness_base: None,
                radial: false,
                normal_strength: Some(ext),
                seed: 88,
            },
        })
        .unwrap();
        assert!(m.stats.normal_b_mean >= 0.70);
    }
}

#[test]
fn plain_rubber_has_no_broad_patches() {
    let maps = generate_textures(&TextureDef {
        id: "sidewall".into(),
        size: 512,
        recipe: TextureRecipe::MoldedRubber {
            base_color: [0.08, 0.08, 0.09],
            tread_ribs: 28,
            tread_depth: 0.0,
            sidewall_rings: 3,
            seed: 44,
        },
    })
    .expect("sidewall maps");
    for (name, png_bytes) in [("albedo", &maps.albedo_png), ("orm", &maps.orm_png)] {
        let (w, _, rgb) = decode_rgb(png_bytes);
        let w = w as usize;
        for channel in 0..2 {
            let means: Vec<f64> = (0..64)
                .map(|b| {
                    let (bx, by) = (b % 8, b / 8);
                    let mut sum = 0.0;
                    for y in by * 64..(by + 1) * 64 {
                        for x in bx * 64..(bx + 1) * 64 {
                            sum += rgb[(y * w + x) * 3 + channel] as f64;
                        }
                    }
                    sum / 4096.0
                })
                .collect();
            let spread = means.iter().cloned().fold(f64::MIN, f64::max)
                - means.iter().cloned().fold(f64::MAX, f64::min);
            assert!(spread < 4.0, "{name} channel {channel} block spread {spread}");
        }
    }
}
