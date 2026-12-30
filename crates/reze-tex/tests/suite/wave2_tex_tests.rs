use reze_tex::{generate_textures, recipe_content_hash, TextureCache};
use reze_types::{TextureDef, TextureRecipe};
use sha2::{Digest, Sha256};

fn sha256_bytes(b: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b);
    format!("{:x}", h.finalize())
}

fn all_wave2_recipes() -> Vec<(&'static str, TextureRecipe)> {
    vec![
        (
            "brushed_metal",
            TextureRecipe::BrushedMetal {
                base_color: [0.74, 0.76, 0.80],
                roughness_base: None,
                streak_strength: None,
                radial: false,
                normal_strength: None,
                seed: 11,
            },
        ),
        (
            "weathered_paint",
            TextureRecipe::WeatheredPaint {
                base_color: [0.68, 0.70, 0.66],
                panel_grid: [4, 4],
                rivet_spacing: 16,
                edge_wear: 0.35,
                seed: 22,
            },
        ),
        (
            "molded_rubber",
            TextureRecipe::MoldedRubber {
                base_color: [0.06, 0.06, 0.07],
                tread_ribs: 24,
                tread_depth: 0.6,
                sidewall_rings: 3,
                seed: 33,
            },
        ),
        (
            "anodized_titanium_dark",
            TextureRecipe::AnodizedTitanium {
                base_color: [0.08, 0.09, 0.11],
                metallic: Some(0.30),
                roughness_base: None,
                radial: false,
                normal_strength: None,
                seed: 44,
            },
        ),
        (
            "anodized_titanium_bright",
            TextureRecipe::AnodizedTitanium {
                base_color: [0.55, 0.58, 0.64],
                metallic: Some(0.92),
                roughness_base: None,
                radial: false,
                normal_strength: None,
                seed: 45,
            },
        ),
        (
            "cast_bronze_patina",
            TextureRecipe::CastBronzePatina {
                base_color: [0.56, 0.42, 0.24],
                patina_color: [0.24, 0.52, 0.44],
                patina_amount: 0.35,
                seed: 55,
            },
        ),
        (
            "diamond_plate",
            TextureRecipe::DiamondPlate {
                base_color: [0.72, 0.74, 0.78],
                tile_grid: [4, 4],
                seed: 66,
            },
        ),
        (
            "woven_fabric",
            TextureRecipe::WovenFabric {
                base_color: [0.88, 0.84, 0.74],
                threads_per_tile: 24,
                seed: 77,
            },
        ),
    ]
}

fn decode_rgb(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let dec = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = dec.read_info().expect("valid png header");
    let mut buf = vec![0u8; reader.output_buffer_size().expect("png buf size")];
    let info = reader.next_frame(&mut buf).expect("valid png frame");
    assert_eq!(info.color_type, png::ColorType::Rgb);
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

#[test]
fn rejects_non_pot_and_out_of_range_sizes_and_handles_extreme_params() {
    for bad in [0, 1, 16, 32, 100, 192, 255, 300, 8191, 8193, 16384] {
        let def = TextureDef {
            id: "bad_size".into(),
            size: bad,
            recipe: TextureRecipe::BrushedMetal {
                base_color: [0.7, 0.7, 0.7],
                roughness_base: None,
                streak_strength: None,
                radial: false,
                normal_strength: None,
                seed: 1,
            },
        };
        assert!(generate_textures(&def).is_err(), "size {bad} must be rejected");
    }

    // Extreme parameter values must never panic, NaN, or divide by zero
    let extremes = vec![
        TextureRecipe::BrushedMetal {
            base_color: [f32::NAN, -5.0, 10.0],
            roughness_base: Some(0.0),
            streak_strength: Some(100.0),
            radial: false,
            normal_strength: None,
            seed: u64::MAX,
        },
        TextureRecipe::WeatheredPaint {
            base_color: [0.5, 0.5, 0.5],
            panel_grid: [0, 0],
            rivet_spacing: 0,
            edge_wear: 50.0,
            seed: 0,
        },
        TextureRecipe::MoldedRubber {
            base_color: [0.05, 0.05, 0.05],
            tread_ribs: 0,
            tread_depth: -2.0,
            sidewall_rings: 0,
            seed: 0,
        },
        TextureRecipe::CastBronzePatina {
            base_color: [0.5, 0.4, 0.2],
            patina_color: [0.2, 0.5, 0.4],
            patina_amount: 99.0,
            seed: 1,
        },
        TextureRecipe::DiamondPlate {
            base_color: [0.7, 0.7, 0.7],
            tile_grid: [0, 0],
            seed: 1,
        },
        TextureRecipe::WovenFabric {
            base_color: [0.9, 0.9, 0.9],
            threads_per_tile: 0,
            seed: 1,
        },
    ];

    for (idx, recipe) in extremes.into_iter().enumerate() {
        let def = TextureDef {
            id: format!("extreme_{idx}"),
            size: 64,
            recipe,
        };
        let maps = generate_textures(&def).expect("extreme params should clamp safely");
        let (w, h, _rgb) = decode_rgb(&maps.albedo_png);
        assert_eq!((w, h), (64, 64));
        assert!(maps.stats.roughness_std.is_finite());
        assert!(maps.stats.normal_b_mean.is_finite());
    }
}

#[test]
fn pbrcheck_invariants_across_all_recipes_and_sizes() {
    for size in [64u32, 256u32] {
        for (name, recipe) in all_wave2_recipes() {
            let def = TextureDef {
                id: format!("{name}_{size}"),
                size,
                recipe,
            };
            let maps = generate_textures(&def).expect(name);
            let st = &maps.stats;

            assert!(
                st.roughness_std >= 0.055,
                "{name}@{size}: roughness std_dev {} < 0.055",
                st.roughness_std
            );
            assert!(
                st.metallic_mid_share <= 0.08,
                "{name}@{size}: metallic mid share {} > 0.08",
                st.metallic_mid_share
            );
            assert!(
                st.ao_mean >= 0.80 && st.ao_mean <= 0.96,
                "{name}@{size}: ao_mean {} out of [0.80, 0.96]",
                st.ao_mean
            );
            assert!(
                st.ao_std >= 0.025,
                "{name}@{size}: ao_std {} < 0.025 (blank AO)",
                st.ao_std
            );
            assert!(
                st.normal_b_mean >= 0.70,
                "{name}@{size}: normal_b_mean {} < 0.70",
                st.normal_b_mean
            );
            if st.metal_linear_luminance > 0.0 {
                assert!(
                    st.metal_linear_luminance >= 0.19,
                    "{name}@{size}: metal_dark linear luminance {} < 0.19",
                    st.metal_linear_luminance
                );
            }

            // Decode actual PNG bytes & independently verify dimensions, channels, distinct buffers
            let (aw, ah, alb) = decode_rgb(&maps.albedo_png);
            let (nw, nh, nrm) = decode_rgb(&maps.normal_png);
            let (ow, oh, orm) = decode_rgb(&maps.orm_png);
            assert_eq!((aw, ah), (size, size));
            assert_eq!((nw, nh), (size, size));
            assert_eq!((ow, oh), (size, size));
            assert_ne!(maps.albedo_png, maps.orm_png);
            assert_ne!(maps.albedo_png, maps.normal_png);

            // Independently compute normal mean_B and ORM roughness std_dev from decoded pixels
            let px = (size * size) as f64;
            let n_b_mean: f64 = nrm.chunks_exact(3).map(|c| c[2] as f64 / 255.0).sum::<f64>() / px;
            assert!(n_b_mean >= 0.70, "{name}@{size}: decoded normal B mean {n_b_mean:.4} < 0.70");

            let r_vals: Vec<f64> = orm.chunks_exact(3).map(|c| c[1] as f64 / 255.0).collect();
            let r_mean: f64 = r_vals.iter().sum::<f64>() / px;
            let r_var: f64 = r_vals.iter().map(|&v| (v - r_mean).powi(2)).sum::<f64>() / px;
            assert!(
                r_var.sqrt() >= 0.055,
                "{name}@{size}: decoded roughness std {:.4} < 0.055",
                r_var.sqrt()
            );
            assert!(!alb.is_empty());
        }
    }
}

#[test]
fn deterministic_png_sha256_and_cache_hit() {
    let mut cache_a = TextureCache::new();
    let mut cache_b = TextureCache::new();

    let def = TextureDef {
        id: "rivet_panel".into(),
        size: 128,
        recipe: TextureRecipe::WeatheredPaint {
            base_color: [0.42, 0.50, 0.44],
            panel_grid: [4, 4],
            rivet_spacing: 16,
            edge_wear: 0.4,
            seed: 999,
        },
    };

    let (m1, hit1) = cache_a.get_or_generate_tracked(&def).unwrap();
    assert!(!hit1);
    let (m2, hit2) = cache_a.get_or_generate_tracked(&def).unwrap();
    assert!(hit2, "second lookup with identical recipe/size must hit cache");
    assert_eq!(cache_a.len(), 1);

    // Independent cache & different id string (content hash keys on size + recipe)
    let def_renamed = TextureDef {
        id: "renamed_panel".into(),
        size: 128,
        recipe: def.recipe.clone(),
    };
    assert_eq!(recipe_content_hash(&def).unwrap(), recipe_content_hash(&def_renamed).unwrap());
    let (m3, hit3) = cache_b.get_or_generate_tracked(&def_renamed).unwrap();
    assert!(!hit3);

    assert_eq!(sha256_bytes(&m1.albedo_png), sha256_bytes(&m2.albedo_png));
    assert_eq!(sha256_bytes(&m1.normal_png), sha256_bytes(&m2.normal_png));
    assert_eq!(sha256_bytes(&m1.orm_png), sha256_bytes(&m2.orm_png));
    assert_eq!(sha256_bytes(&m1.albedo_png), sha256_bytes(&m3.albedo_png));
    assert_eq!(sha256_bytes(&m1.normal_png), sha256_bytes(&m3.normal_png));
    assert_eq!(sha256_bytes(&m1.orm_png), sha256_bytes(&m3.orm_png));

    // Mutated seed invalidates cache & produces different PNG SHA-256
    let mut def_mut = def.clone();
    if let TextureRecipe::WeatheredPaint { ref mut seed, .. } = def_mut.recipe {
        *seed = 1000;
    }
    let (m4, hit4) = cache_a.get_or_generate_tracked(&def_mut).unwrap();
    assert!(!hit4);
    assert_ne!(sha256_bytes(&m1.albedo_png), sha256_bytes(&m4.albedo_png));
}
