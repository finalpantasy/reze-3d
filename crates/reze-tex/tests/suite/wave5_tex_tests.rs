use reze_tex::{
    bake_mesh_textures, generate_textures, recipe_content_hash, MeshBakeOptions, TextureCache,
};
use reze_types::{DecalSpec, MeshData, TextureDef, TextureRecipe, WeatheringSpec};
use sha2::{Digest, Sha256};

fn sha256_bytes(b: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b);
    format!("{:x}", h.finalize())
}

fn decode_rgb(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let dec = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = dec.read_info().expect("valid PNG header");
    let mut buf = vec![0u8; reader.output_buffer_size().expect("PNG buf size")];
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

fn assert_strict_pbrcheck(name: &str, size: u32, albedo_png: &[u8], normal_png: &[u8], orm_png: &[u8]) {
    let (aw, ah, alb) = decode_rgb(albedo_png);
    let (nw, nh, nrm) = decode_rgb(normal_png);
    let (ow, oh, orm) = decode_rgb(orm_png);
    assert_eq!((aw, ah), (size, size), "{name}: albedo dims");
    assert_eq!((nw, nh), (size, size), "{name}: normal dims");
    assert_eq!((ow, oh), (size, size), "{name}: orm dims");

    let px_cnt = (size * size) as f64;
    let rough: Vec<f64> = orm.chunks_exact(3).map(|c| c[1] as f64 / 255.0).collect();
    let r_mean = rough.iter().sum::<f64>() / px_cnt;
    let r_std = (rough.iter().map(|&v| (v - r_mean).powi(2)).sum::<f64>() / px_cnt).sqrt();
    assert!(
        r_std >= 0.05,
        "{name}@{size}: roughness_std={r_std:.4} < 0.05"
    );

    // Binary metalness: every pixel must be 0 or 255
    let non_binary_metal = orm
        .chunks_exact(3)
        .filter(|c| c[2] != 0 && c[2] != 255)
        .count();
    assert_eq!(
        non_binary_metal, 0,
        "{name}@{size}: {non_binary_metal} non-binary metal texels"
    );

    // Metallic linear luminance >= 0.18
    let mut metal_lum_sum = 0.0f64;
    let mut metal_cnt = 0usize;
    for (ac, oc) in alb.chunks_exact(3).zip(orm.chunks_exact(3)) {
        if oc[2] == 255 {
            let rl = srgb_to_linear(ac[0] as f64 / 255.0);
            let gl = srgb_to_linear(ac[1] as f64 / 255.0);
            let bl = srgb_to_linear(ac[2] as f64 / 255.0);
            metal_lum_sum += 0.2126 * rl + 0.7152 * gl + 0.0722 * bl;
            metal_cnt += 1;
        }
    }
    if metal_cnt > 0 {
        let mean_y = metal_lum_sum / metal_cnt as f64;
        assert!(
            mean_y >= 0.18,
            "{name}@{size}: metallic linear Y={mean_y:.4} < 0.18"
        );
    }

    // AO: ao_mean <= 0.985, ao_std >= 0.025
    let ao: Vec<f64> = orm.chunks_exact(3).map(|c| c[0] as f64 / 255.0).collect();
    let ao_mean = ao.iter().sum::<f64>() / px_cnt;
    let ao_std = (ao.iter().map(|&v| (v - ao_mean).powi(2)).sum::<f64>() / px_cnt).sqrt();
    assert!(
        ao_mean <= 0.985,
        "{name}@{size}: ao_mean={ao_mean:.4} > 0.985"
    );
    assert!(ao_std >= 0.025, "{name}@{size}: ao_std={ao_std:.4} < 0.025");

    // Normal B mean >= 0.70
    let nb_mean: f64 = nrm.chunks_exact(3).map(|c| c[2] as f64 / 255.0).sum::<f64>() / px_cnt;
    assert!(
        nb_mean >= 0.70,
        "{name}@{size}: normal_b_mean={nb_mean:.4} < 0.70"
    );
}

/// Build a closed unit box [0, 1]^3 (or scaled) with split face normals and non-overlapping 3x2 UV atlas
/// with clean gutters between face islands.
fn make_atlas_box(w: f32, h: f32, d: f32) -> MeshData {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();

    // 6 faces in a 3x2 grid with gutter margin inside each cell
    let faces: [([f32; 3], [f32; 3], [f32; 3], [f32; 3], usize, usize); 6] = [
        // +Z front
        ([0.0, 0.0, d], [w, 0.0, 0.0], [0.0, h, 0.0], [0.0, 0.0, 1.0], 0, 0),
        // -Z back
        ([w, 0.0, 0.0], [-w, 0.0, 0.0], [0.0, h, 0.0], [0.0, 0.0, -1.0], 1, 0),
        // +X right
        ([w, 0.0, d], [0.0, 0.0, -d], [0.0, h, 0.0], [1.0, 0.0, 0.0], 2, 0),
        // -X left
        ([0.0, 0.0, 0.0], [0.0, 0.0, d], [0.0, h, 0.0], [-1.0, 0.0, 0.0], 0, 1),
        // +Y top
        ([0.0, h, d], [w, 0.0, 0.0], [0.0, 0.0, -d], [0.0, 1.0, 0.0], 1, 1),
        // -Y bottom
        ([0.0, 0.0, 0.0], [w, 0.0, 0.0], [0.0, 0.0, d], [0.0, -1.0, 0.0], 2, 1),
    ];

    for (orig, u_vec, v_vec, nrm, col, row) in faces {
        let base = positions.len() as u32;
        let u0 = col as f32 / 3.0 + 0.04;
        let u1 = (col + 1) as f32 / 3.0 - 0.04;
        let v0 = row as f32 / 2.0 + 0.04;
        let v1 = (row + 1) as f32 / 2.0 - 0.04;

        let corners = [
            (orig, [u0, v0]),
            (
                [orig[0] + u_vec[0], orig[1] + u_vec[1], orig[2] + u_vec[2]],
                [u1, v0],
            ),
            (
                [
                    orig[0] + u_vec[0] + v_vec[0],
                    orig[1] + u_vec[1] + v_vec[1],
                    orig[2] + u_vec[2] + v_vec[2],
                ],
                [u1, v1],
            ),
            (
                [orig[0] + v_vec[0], orig[1] + v_vec[1], orig[2] + v_vec[2]],
                [u0, v1],
            ),
        ];
        for (p, uv) in corners {
            positions.push(p);
            normals.push(nrm);
            uvs.push(uv);
        }
        indices.push([base, base + 1, base + 2]);
        indices.push([base, base + 2, base + 3]);
    }

    MeshData {
        positions,
        indices,
        normals,
        uvs,
        mat_slots: Vec::new(),
        closed: true,
        ..Default::default()
    }
}

/// Build an open L-shaped concave corner mesh: a floor plate (y=0, x in [0,1], z in [0,1])
/// meeting a vertical wall plate (x=0, y in [0,1], z in [0,1]) along the concave crease x=0, y=0.
/// Floor maps to UV left half [0.05..0.45, 0.05..0.95], wall maps to right half [0.55..0.95, 0.05..0.95].
fn make_concave_l_corner() -> MeshData {
    let positions = vec![
        // Floor quad (normal +Y)
        [0.0, 0.0, 0.0], // 0: crease edge
        [1.0, 0.0, 0.0], // 1: outer edge
        [1.0, 0.0, 1.0], // 2: outer edge
        [0.0, 0.0, 1.0], // 3: crease edge
        // Wall quad (normal +X)
        [0.0, 0.0, 0.0], // 4: crease edge
        [0.0, 0.0, 1.0], // 5: crease edge
        [0.0, 1.0, 1.0], // 6: outer edge
        [0.0, 1.0, 0.0], // 7: outer edge
    ];
    let normals = vec![
        [0.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
    ];
    let uvs = vec![
        [0.05, 0.05],
        [0.45, 0.05],
        [0.45, 0.95],
        [0.05, 0.95],
        [0.55, 0.05],
        [0.55, 0.95],
        [0.95, 0.95],
        [0.95, 0.05],
    ];
    let indices = vec![
        [0, 3, 2],
        [0, 2, 1],
        [4, 7, 6],
        [4, 6, 5],
    ];
    MeshData {
        positions,
        indices,
        normals,
        uvs,
        mat_slots: Vec::new(),
        closed: false,
        ..Default::default()
    }
}

#[test]
fn empty_composite_is_byte_identical_to_base_across_all_12_variants() {
    let bases = vec![
        TextureRecipe::BrushedMetal {
            base_color: [0.74, 0.76, 0.80],
            roughness_base: None,
            streak_strength: None,
            radial: false,
            normal_strength: None,
            seed: 1,
        },
        TextureRecipe::WeatheredPaint {
            base_color: [0.68, 0.70, 0.66],
            panel_grid: [4, 4],
            rivet_spacing: 16,
            edge_wear: 0.35,
            seed: 2,
        },
        TextureRecipe::MoldedRubber {
            base_color: [0.06, 0.06, 0.07],
            tread_ribs: 24,
            tread_depth: 0.6,
            sidewall_rings: 3,
            seed: 3,
        },
        TextureRecipe::AnodizedTitanium {
            base_color: [0.55, 0.58, 0.64],
            metallic: Some(0.92),
            roughness_base: None,
            radial: true,
            normal_strength: None,
            seed: 4,
        },
        TextureRecipe::CastBronzePatina {
            base_color: [0.56, 0.42, 0.24],
            patina_color: [0.24, 0.52, 0.44],
            patina_amount: 0.35,
            seed: 5,
        },
        TextureRecipe::DiamondPlate {
            base_color: [0.72, 0.74, 0.78],
            tile_grid: [4, 4],
            seed: 6,
        },
        TextureRecipe::WovenFabric {
            base_color: [0.88, 0.84, 0.74],
            threads_per_tile: 24,
            seed: 7,
        },
        TextureRecipe::TintedGlass {
            base_color: [0.42, 0.66, 0.78],
            roughness_base: 0.12,
            seed: 8,
        },
        TextureRecipe::EmissiveLens {
            base_color: [0.98, 0.94, 0.82],
            rib_freq: 12,
            seed: 9,
        },
        TextureRecipe::PerforatedHeatShield {
            base_color: [0.82, 0.84, 0.88],
            hole_grid: [8, 8],
            seed: 10,
        },
        TextureRecipe::InteriorUpholstery {
            base_color: [0.20, 0.19, 0.18],
            stitch_grid: [4, 4],
            seed: 11,
        },
        TextureRecipe::MachinedRim {
            base_color: [0.78, 0.80, 0.84],
            spoke_count: 8,
            radial_brush: 0.75,
            seed: 12,
        },
    ];

    for (idx, base) in bases.into_iter().enumerate() {
        let base_def = TextureDef {
            id: format!("base_{idx}"),
            size: 128,
            recipe: base.clone(),
        };
        let comp_def = TextureDef {
            id: format!("comp_{idx}"),
            size: 128,
            recipe: TextureRecipe::Composite {
                base: Box::new(base),
                decals: vec![],
                weathering: None,
            },
        };
        let m_base = generate_textures(&base_def).unwrap();
        let m_comp = generate_textures(&comp_def).unwrap();
        assert_eq!(m_base.albedo_png, m_comp.albedo_png, "base {idx} albedo mismatch");
        assert_eq!(m_base.normal_png, m_comp.normal_png, "base {idx} normal mismatch");
        assert_eq!(m_base.orm_png, m_comp.orm_png, "base {idx} orm mismatch");
    }
}

#[test]
fn composite_sdf_decals_and_weathering_strict_pbrcheck_and_deterministic() {
    let decals = vec![
        DecalSpec::WarningStripes {
            angle_deg: 45.0,
            stripe_width: 0.08,
            color_a: [0.95, 0.72, 0.08],
            color_b: [0.08, 0.08, 0.08],
            region: Some([0.0, 0.0, 1.0, 0.22]),
        },
        DecalSpec::SerialPlate {
            code: "WL-05".into(),
            plate_color: [0.24, 0.26, 0.29],
            text_color: [0.94, 0.94, 0.90],
            region: Some([0.05, 0.68, 0.42, 0.90]),
        },
        DecalSpec::RivetRow {
            count: 8,
            radius_px: 3.0,
            margin: 0.06,
        },
        DecalSpec::StencilLabel {
            text: "NO STEP".into(),
            color: [0.94, 0.94, 0.90],
            region: Some([0.46, 0.70, 0.94, 0.88]),
        },
    ];
    let weathering = WeatheringSpec {
        edge_wear: 0.45,
        cavity_ao: 0.50,
        height_dust: 0.35,
        mud_color: [0.34, 0.28, 0.21],
        ground_y: 0.0,
        seed: 77,
    };

    let def = TextureDef {
        id: "hero_composite".into(),
        size: 256,
        recipe: TextureRecipe::Composite {
            base: Box::new(TextureRecipe::WeatheredPaint {
                base_color: [0.85, 0.58, 0.10],
                panel_grid: [4, 4],
                rivet_spacing: 16,
                edge_wear: 0.25,
                seed: 9,
            }),
            decals: decals.clone(),
            weathering: Some(weathering),
        },
    };

    let mut cache = TextureCache::new();
    let (m1, hit1) = cache.get_or_generate_tracked(&def).unwrap();
    assert!(!hit1);
    let (m2, hit2) = cache.get_or_generate_tracked(&def).unwrap();
    assert!(hit2);
    assert_eq!(sha256_bytes(&m1.albedo_png), sha256_bytes(&m2.albedo_png));
    assert_eq!(sha256_bytes(&m1.normal_png), sha256_bytes(&m2.normal_png));
    assert_eq!(sha256_bytes(&m1.orm_png), sha256_bytes(&m2.orm_png));

    assert_strict_pbrcheck("hero_composite", 256, &m1.albedo_png, &m1.normal_png, &m1.orm_png);

    let (_, _, alb) = decode_rgb(&m1.albedo_png);
    let (_, _, nrm) = decode_rgb(&m1.normal_png);
    let (_, _, orm) = decode_rgb(&m1.orm_png);

    // 1. Verify WarningStripes painted diagonal yellow/black inside top band (y in 20..40)
    let mut yellow_hits = 0usize;
    let mut black_hits = 0usize;
    for y in 20..40 {
        for x in 20..230 {
            let idx = (y * 256 + x) * 3;
            let r = alb[idx];
            let g = alb[idx + 1];
            let b = alb[idx + 2];
            if r > 190 && g > 140 && b < 70 {
                yellow_hits += 1;
            } else if r < 55 && g < 55 && b < 55 {
                black_hits += 1;
            }
        }
    }
    assert!(yellow_hits > 100 && black_hits > 100, "warning stripes missing: y={yellow_hits}, b={black_hits}");

    // 2. Verify SerialPlate region has metallic pixels (orm.B == 255) & bright stencil text pixels
    let mut plate_metal = 0usize;
    let mut plate_text_bright = 0usize;
    for y in 182..222 {
        for x in 22..96 {
            let idx = (y * 256 + x) * 3;
            if orm[idx + 2] == 255 {
                plate_metal += 1;
            }
            if alb[idx] > 200 && alb[idx + 1] > 200 && alb[idx + 2] > 190 {
                plate_text_bright += 1;
            }
        }
    }
    assert!(plate_metal > 500, "serial plate must be metallic: {plate_metal}");
    assert!(plate_text_bright > 80, "serial plate code WL-05 text missing: {plate_text_bright}");

    // 3. Verify StencilLabel region has crisp bright lettering
    let mut label_bright = 0usize;
    for y in 184..220 {
        for x in 124..234 {
            let idx = (y * 256 + x) * 3;
            if alb[idx] > 200 && alb[idx + 1] > 200 && alb[idx + 2] > 190 {
                label_bright += 1;
            }
        }
    }
    assert!(label_bright > 80, "stencil label NO STEP missing: {label_bright}");

    // 4. Verify RivetRow created dome normal tilt (nx != 128) along bottom margin (v = 0.94 -> y ~ 241)
    let mut tilted_rivet_px = 0usize;
    for y in 236..246 {
        for x in 10..246 {
            let idx = (y * 256 + x) * 3;
            if (nrm[idx] as i32 - 128).abs() > 25 && orm[idx + 2] == 255 {
                tilted_rivet_px += 1;
            }
        }
    }
    assert!(tilted_rivet_px > 20, "rivet row normal domes missing: {tilted_rivet_px}");

    // 5. Extreme/NaN composite parameters clamp safely
    let extreme_def = TextureDef {
        id: "extreme_comp".into(),
        size: 64,
        recipe: TextureRecipe::Composite {
            base: Box::new(TextureRecipe::BrushedMetal {
                base_color: [0.7, 0.7, 0.7],
                roughness_base: None,
                streak_strength: None,
                radial: false,
                normal_strength: None,
                seed: 1,
            }),
            decals: vec![
                DecalSpec::WarningStripes {
                    angle_deg: f32::NAN,
                    stripe_width: 0.0,
                    color_a: [f32::INFINITY, -1.0, 2.0],
                    color_b: [0.0, 0.0, 0.0],
                    region: Some([0.8, 0.8, 0.2, 0.2]),
                },
                DecalSpec::SerialPlate {
                    code: "".into(),
                    plate_color: [0.0, 0.0, 0.0],
                    text_color: [1.0, 1.0, 1.0],
                    region: Some([0.5, 0.5, 0.5, 0.5]), // degenerate zero-area skipped cleanly
                },
                DecalSpec::RivetRow {
                    count: 0,
                    radius_px: 1000.0,
                    margin: -5.0,
                },
                DecalSpec::StencilLabel {
                    text: "A-Z09_./:+#?".into(),
                    color: [1.0, 1.0, 1.0],
                    region: None,
                },
            ],
            weathering: Some(WeatheringSpec {
                edge_wear: f32::NAN,
                cavity_ao: 99.0,
                height_dust: -10.0,
                mud_color: [0.3, 0.2, 0.1],
                ground_y: f32::NEG_INFINITY,
                seed: u64::MAX,
            }),
        },
    };
    let ext_maps = generate_textures(&extreme_def).expect("extreme composite must clamp safely");
    assert_strict_pbrcheck(
        "extreme_comp",
        64,
        &ext_maps.albedo_png,
        &ext_maps.normal_png,
        &ext_maps.orm_png,
    );
    assert_ne!(recipe_content_hash(&def).unwrap(), recipe_content_hash(&extreme_def).unwrap());
}

#[test]
fn bake_mesh_curvature_wear_hits_only_convex_edges_not_flat_face_interiors() {
    let box_mesh = make_atlas_box(1.0, 1.0, 1.0);
    let opts = MeshBakeOptions {
        base_recipe: TextureRecipe::WeatheredPaint {
            base_color: [0.22, 0.42, 0.62],
            panel_grid: [2, 2],
            rivet_spacing: 64,
            edge_wear: 0.0, // zero procedural wear so ALL metallic wear must come from 3D curvature!
            seed: 5,
        },
        size: 256,
        edge_wear: 0.90,
        cavity_ao: 0.0,
        height_weathering: 0.0,
        ground_y: None,
        decals: vec![],
        seed: 5,
        mud_color: [0.34, 0.28, 0.21],
    };

    let maps1 = bake_mesh_textures(&box_mesh, &opts).expect("bake box");
    let maps2 = bake_mesh_textures(&box_mesh, &opts).expect("bake box det");
    assert_eq!(maps1.albedo_png, maps2.albedo_png);
    assert_eq!(maps1.normal_png, maps2.normal_png);
    assert_eq!(maps1.orm_png, maps2.orm_png);
    assert_eq!(maps1.content_hash, maps2.content_hash);

    assert_strict_pbrcheck("baked_box", 256, &maps1.albedo_png, &maps1.normal_png, &maps1.orm_png);

    let (_, _, orm) = decode_rgb(&maps1.orm_png);
    // Face 0 (+Z front) covers UV u in [0.04 .. 0.293], v in [0.04 .. 0.46].
    // Pixel x in [10 .. 74], y in [10 .. 117].
    // Check edge strip (x in 10..=12, y in 25..100) vs flat center (x in 35..50, y in 50..80, right across the coplanar diagonal!):
    let mut edge_metal = 0usize;
    for y in 25..100 {
        for x in 10..=12 {
            let idx = (y * 256 + x) * 3;
            if orm[idx + 2] == 255 {
                edge_metal += 1;
            }
        }
    }
    let mut center_metal = 0usize;
    let mut center_total = 0usize;
    for y in 50..80 {
        for x in 35..50 {
            let idx = (y * 256 + x) * 3;
            if orm[idx + 2] == 255 {
                center_metal += 1;
            }
            center_total += 1;
        }
    }
    assert!(
        edge_metal >= 30,
        "expected bare steel wear along convex box edge, got {edge_metal}"
    );
    assert_eq!(
        center_metal, 0,
        "flat face center / coplanar diagonal must NOT get curvature edge-wear (got {center_metal}/{center_total})"
    );
}

#[test]
fn bake_mesh_cavity_ao_darkens_concave_corner_and_height_mud_hits_ground() {
    // 1. Concave L-corner Cavity AO check
    let l_mesh = make_concave_l_corner();
    let ao_opts = MeshBakeOptions {
        base_recipe: TextureRecipe::WeatheredPaint {
            base_color: [0.70, 0.70, 0.68],
            panel_grid: [2, 2],
            rivet_spacing: 64,
            edge_wear: 0.0,
            seed: 12,
        },
        size: 128,
        edge_wear: 0.0,
        cavity_ao: 0.90,
        height_weathering: 0.0,
        ground_y: None,
        decals: vec![],
        seed: 12,
        mud_color: [0.34, 0.28, 0.21],
    };
    let ao_maps = bake_mesh_textures(&l_mesh, &ao_opts).expect("bake L corner");
    assert_strict_pbrcheck("l_corner", 128, &ao_maps.albedo_png, &ao_maps.normal_png, &ao_maps.orm_png);
    let (_, _, ao_orm) = decode_rgb(&ao_maps.orm_png);

    // Floor quad maps crease (x=0) to u=0.05 (px ~ 7) and outer edge (x=1) to u=0.45 (px ~ 57).
    let mut crease_ao_sum = 0.0f64;
    let mut outer_ao_sum = 0.0f64;
    let mut samples = 0usize;
    for y in 20..108 {
        let c_idx = (y * 128 + 8) * 3;
        let o_idx = (y * 128 + 54) * 3;
        crease_ao_sum += ao_orm[c_idx] as f64 / 255.0;
        outer_ao_sum += ao_orm[o_idx] as f64 / 255.0;
        samples += 1;
    }
    let crease_ao = crease_ao_sum / samples as f64;
    let outer_ao = outer_ao_sum / samples as f64;
    assert!(
        crease_ao + 0.08 < outer_ao,
        "concave crease AO ({crease_ao:.3}) must be significantly darker than outer face ({outer_ao:.3})"
    );

    // 2. Ground-contact height weathering + decals + gutter dilation check on tall box
    let tall_box = make_atlas_box(1.0, 2.0, 1.0);
    let mud_col = [0.36, 0.24, 0.14];
    let hw_opts = MeshBakeOptions {
        base_recipe: TextureRecipe::WeatheredPaint {
            base_color: [0.82, 0.84, 0.86],
            panel_grid: [2, 2],
            rivet_spacing: 64,
            edge_wear: 0.0,
            seed: 21,
        },
        size: 256,
        edge_wear: 0.45,
        cavity_ao: 0.45,
        height_weathering: 0.90,
        ground_y: Some(0.0),
        decals: vec![DecalSpec::StencilLabel {
            text: "REZE".into(),
            color: [0.95, 0.20, 0.15],
            region: Some([0.36, 0.56, 0.64, 0.94]),
        }],
        seed: 21,
        mud_color: mud_col,
    };
    let hw_maps = bake_mesh_textures(&tall_box, &hw_opts).expect("bake tall box");
    assert_strict_pbrcheck("tall_box", 256, &hw_maps.albedo_png, &hw_maps.normal_png, &hw_maps.orm_png);

    let (_, _, hw_alb) = decode_rgb(&hw_maps.albedo_png);
    let (_, _, hw_orm) = decode_rgb(&hw_maps.orm_png);

    // Bottom face (-Y, y=0) is col=2, row=1 -> u in [0.706..0.96] (x in 182..244), v in [0.54..0.96] (y in 140..244)
    // Top face (+Y, y=2.0) is col=1, row=1 -> u in [0.373..0.626] (x in 97..159), v in [0.54..0.96] (y in 140..244)
    // Wait: Top face also has StencilLabel in [0.36..0.64, 0.56..0.94]; sample top corner away from text (x in 98..110, y in 142..155)
    let mut bot_r = 0.0f64;
    let mut bot_rough = 0.0f64;
    let mut bot_cnt = 0usize;
    for y in 160..220 {
        for x in 195..230 {
            let idx = (y * 256 + x) * 3;
            bot_r += hw_alb[idx] as f64 / 255.0;
            bot_rough += hw_orm[idx + 1] as f64 / 255.0;
            bot_cnt += 1;
        }
    }
    let mut top_r = 0.0f64;
    let mut top_rough = 0.0f64;
    let mut top_cnt = 0usize;
    for y in 142..154 {
        for x in 98..112 {
            let idx = (y * 256 + x) * 3;
            top_r += hw_alb[idx] as f64 / 255.0;
            top_rough += hw_orm[idx + 1] as f64 / 255.0;
            top_cnt += 1;
        }
    }
    let bot_lum = bot_r / bot_cnt as f64;
    let top_lum = top_r / top_cnt as f64;
    let bot_rg = bot_rough / bot_cnt as f64;
    let top_rg = top_rough / top_cnt as f64;
    assert!(
        bot_lum + 0.12 < top_lum,
        "ground contact mud should darken bottom ({bot_lum:.3}) vs top ({top_lum:.3})"
    );
    assert!(
        bot_rg > top_rg + 0.08,
        "ground contact mud should roughen bottom ({bot_rg:.3}) vs top ({top_rg:.3})"
    );

    // 3. UV gutter dilation check: 2 pixels outside UV island border must not be (0, 0, 0) black!
    // Front face island starts at u=0.04 -> x = 10.24 -> x=11 is inside, x=9 is 2px outside in gutter!
    for y in 30..90 {
        let g_idx = (y * 256 + 9) * 3;
        let sum = hw_alb[g_idx] as u32 + hw_alb[g_idx + 1] as u32 + hw_alb[g_idx + 2] as u32;
        assert!(sum > 60, "gutter pixel at (9, {y}) must be dilated, not black: sum={sum}");
    }
}
