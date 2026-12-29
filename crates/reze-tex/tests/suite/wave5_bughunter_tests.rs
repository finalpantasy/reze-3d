use reze_tex::{bake_mesh_textures, generate_textures, MeshBakeOptions};
use reze_types::{DecalSpec, MeshData, TextureDef, TextureRecipe, WeatheringSpec};

fn has_bad_png_or_non_finite_decode(png_bytes: &[u8]) -> bool {
    let dec = png::Decoder::new(std::io::Cursor::new(png_bytes));
    let Ok(mut reader) = dec.read_info() else {
        return true;
    };
    let Some(sz) = reader.output_buffer_size() else {
        return true;
    };
    let mut buf = vec![0u8; sz];
    reader.next_frame(&mut buf).is_err()
}

#[test]
fn probe_bake_mesh_textures_degenerate_tris_nan_uvs_oob_indices_and_sizes() {
    let base_recipe = TextureRecipe::WeatheredPaint {
        base_color: [0.3, 0.5, 0.7],
        panel_grid: [2, 2],
        rivet_spacing: 64,
        edge_wear: 0.2,
        seed: 7,
    };

    // 1. Mesh with zero-area / collinear triangles + OOB UVs ([-5.0, 5.0]) + zero normals
    let deg_mesh = MeshData {
        positions: vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.5, 0.0, 0.0], // collinear with 0..1
            [0.0, 1.0, 0.0],
        ],
        indices: vec![[0, 1, 2], [0, 0, 0], [0, 1, 3]],
        normals: vec![[0.0, 0.0, 0.0]; 4],
        uvs: vec![[-5.0, -5.0], [5.0, -5.0], [0.0, 0.0], [-5.0, 5.0]],
        mat_slots: vec![0, 0, 0],
        closed: false,
        ..Default::default()
    };
    let opts = MeshBakeOptions {
        base_recipe: base_recipe.clone(),
        size: 64,
        edge_wear: 0.8,
        cavity_ao: 0.8,
        height_weathering: 0.8,
        ground_y: Some(0.0),
        decals: vec![DecalSpec::WarningStripes {
            angle_deg: 45.0,
            stripe_width: 0.1,
            color_a: [1.0, 0.8, 0.0],
            color_b: [0.1, 0.1, 0.1],
            region: Some([-1.0, -1.0, 2.0, 2.0]),
        }],
        seed: 11,
        mud_color: [0.3, 0.2, 0.1],
    };
    if let Ok(maps) = bake_mesh_textures(&deg_mesh, &opts) {
        assert!(!has_bad_png_or_non_finite_decode(&maps.albedo_png));
        assert!(!has_bad_png_or_non_finite_decode(&maps.normal_png));
        assert!(!has_bad_png_or_non_finite_decode(&maps.orm_png));
        assert!(maps.stats.roughness_std.is_finite());
        assert!(maps.stats.ao_mean.is_finite());
    }

    // 2. NaN positions / NaN UVs / NaN normals should return Err or not produce garbage/NaN stats
    let nan_mesh = MeshData {
        positions: vec![[f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        indices: vec![[0, 1, 2]],
        normals: vec![[0.0, 0.0, 1.0], [f32::NAN, 0.0, 1.0], [0.0, 0.0, 1.0]],
        uvs: vec![[f32::NAN, 0.0], [1.0, 0.0], [0.0, 1.0]],
        mat_slots: vec![0],
        closed: false,
        ..Default::default()
    };
    let nan_res = bake_mesh_textures(&nan_mesh, &opts);
    assert!(
        nan_res.is_err(),
        "BUG BH-TEX-3: bake_mesh_textures accepted NaN vertex positions/normals/UVs instead of returning Err"
    );

    // 2b. Empty mesh (0 triangles / 0 vertices) should return Err cleanly
    let empty_mesh = MeshData::default();
    let empty_res = bake_mesh_textures(&empty_mesh, &opts);
    assert!(
        empty_res.is_err(),
        "BUG BH-TEX-4: bake_mesh_textures accepted empty mesh instead of returning Err"
    );

    // 3. OOB triangle index should return Err, NOT panic!
    let oob_mesh = MeshData {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        indices: vec![[0, 1, 99]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
        mat_slots: vec![0],
        closed: false,
        ..Default::default()
    };
    let res_oob = bake_mesh_textures(&oob_mesh, &opts);
    assert!(
        res_oob.is_err(),
        "BUG BH-TEX-1: bake_mesh_textures must reject OOB triangle indices with Err rather than panicking"
    );

    // 4. Invalid size=0 or size=17 (non-POT) in MeshBakeOptions should return Err, NOT panic/produce 0x0 PNG
    let valid_tri = MeshData {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        indices: vec![[0, 1, 2]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
        mat_slots: vec![0],
        closed: false,
        ..Default::default()
    };
    let mut zero_opts = opts.clone();
    zero_opts.size = 0;
    assert!(
        bake_mesh_textures(&valid_tri, &zero_opts).is_err(),
        "BUG BH-TEX-2: size=0 should return Err"
    );

    let mut npot_opts = opts;
    npot_opts.size = 17;
    assert!(
        bake_mesh_textures(&valid_tri, &npot_opts).is_err(),
        "BUG BH-TEX-5: bake_mesh_textures accepted non-POT size=17 (unlike generate_textures which requires POT in [64, 2048])"
    );
}

#[test]
fn probe_composite_and_decals_unicode_huge_labels_and_extreme_weathering() {
    let def = TextureDef {
        id: "comp_probe".into(),
        size: 64,
        recipe: TextureRecipe::Composite {
            base: Box::new(TextureRecipe::BrushedMetal {
                base_color: [0.5, 0.2, 0.1],
                roughness_base: None,
                streak_strength: None,
                radial: false,
                normal_strength: None,
                seed: 3,
            }),
            decals: vec![
                DecalSpec::StencilLabel {
                    text: "A-Z_🔥_中文_".repeat(50),
                    color: [f32::NAN, 2.0, -1.0],
                    region: Some([0.9, 0.9, 0.1, 0.1]), // inverted region
                },
                DecalSpec::SerialPlate {
                    code: "SN-000\n\t\0".repeat(20),
                    plate_color: [-1.0, 0.0, 0.0],
                    text_color: [2.0, 2.0, 2.0],
                    region: Some([0.1, 0.1, 0.8, 0.4]),
                },
                DecalSpec::WarningStripes {
                    angle_deg: f32::INFINITY,
                    stripe_width: -0.5,
                    color_a: [1.0, 0.9, 0.0],
                    color_b: [0.0, 0.0, 0.0],
                    region: None,
                },
                DecalSpec::RivetRow {
                    count: 5000,
                    radius_px: -2.0,
                    margin: f32::NAN,
                },
            ],
            weathering: Some(WeatheringSpec {
                edge_wear: f32::INFINITY,
                cavity_ao: -10.0,
                height_dust: f32::NAN,
                mud_color: [f32::NAN, -1.0, 5.0],
                ground_y: f32::NAN,
                seed: 0,
            }),
        },
    };
    let maps = generate_textures(&def).expect("extreme composite should succeed safely");
    assert!(!has_bad_png_or_non_finite_decode(&maps.albedo_png));
    assert!(!has_bad_png_or_non_finite_decode(&maps.normal_png));
    assert!(!has_bad_png_or_non_finite_decode(&maps.orm_png));
    assert!(maps.stats.roughness_std.is_finite());
    assert!(maps.stats.ao_mean.is_finite());
    assert!(maps.stats.normal_b_mean.is_finite());
}

#[test]
fn probe_bake_mesh_multi_mat_and_huge_uv_gutter() {
    // 1. Multi-material mat_slots + mismatched mat_slots.len() + UVs spanning [0..1] boundary + huge UVs [1e6, 1e6]
    let mesh = MeshData {
        positions: vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
        ],
        indices: vec![[0, 1, 2], [0, 2, 3], [0, 1, 4], [1, 5, 4]],
        normals: vec![[0.0, 0.0, 1.0], [0.0, 0.0, 1.0], [0.0, 0.0, 1.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0], [0.0, -1.0, 0.0]],
        uvs: vec![
            [0.0, 0.0],
            [1.0, 0.0],
            [1.0, 1.0],
            [0.0, 1.0],
            [1e6, 0.0],
            [1e6, 1e6],
        ],
        mat_slots: vec![0, 1, 2, 0],
        closed: false,
        ..Default::default()
    };
    let opts = MeshBakeOptions {
        base_recipe: TextureRecipe::WeatheredPaint {
            base_color: [0.4, 0.5, 0.6],
            panel_grid: [2, 2],
            rivet_spacing: 32,
            edge_wear: 0.5,
            seed: 42,
        },
        size: 64,
        edge_wear: 0.6,
        cavity_ao: 0.6,
        height_weathering: 0.6,
        ground_y: Some(0.0),
        decals: vec![],
        seed: 42,
        mud_color: [0.3, 0.25, 0.2],
    };
    let maps = bake_mesh_textures(&mesh, &opts).expect("multi-mat & huge UV bake");
    assert!(!has_bad_png_or_non_finite_decode(&maps.albedo_png));
    assert!(!has_bad_png_or_non_finite_decode(&maps.normal_png));
    assert!(!has_bad_png_or_non_finite_decode(&maps.orm_png));
    assert!(maps.stats.roughness_std.is_finite());
}

#[test]
fn probe_rgb8_png_rejects_dimension_overflow_without_panicking() {
    let result = std::panic::catch_unwind(|| reze_tex::png_enc::encode_rgb8_png(u32::MAX, &[]));

    assert!(
        result.is_ok(),
        "RGB8 PNG size calculation panicked on u32::MAX"
    );
    assert!(
        result.unwrap().is_err(),
        "unrepresentable PNG dimensions should be rejected"
    );
}
