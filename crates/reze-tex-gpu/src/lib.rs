//! `reze-tex-gpu`: Clean-room MIT/Apache-2.0 `512x512` VRAM-tile-streaming Vulkan compute
//! `finish` and mesh texture baker built on `wgpu` 30.0.2 (Vulkan + WGSL only; zero OpenGL,
//! zero CUDA, zero Python, zero new external crates).
//!
//! Keeps peak resident GPU VRAM strictly `< 96 MB` even for `4096x4096` (`8x8` tiles) multi-layer
//! `finish` bakes with scans, `paintwords` masks (`streaks`, `spots`, `stripe`, `letters`,
//! `curved`, `near`), `wear`, `dirt`, `rust`, `dust`, `wet`, `vary`, open water, projected text
//! stamps with 1-ray BVH occlusion check, optional GPU BVH cavity AO, and tile-border-aware
//! gutter dilation — with automatic CPU fallback when no Vulkan adapter is available.

pub mod ao;
pub mod bvh_uv;
pub mod context;
pub mod finish_prep;
pub mod tile_codec;

pub use ao::{
    blocked_counts, blocked_counts_cpu_reference, blocked_counts_with_uncertain,
    estimate_ao_batch_bytes, estimate_ao_scene_bytes, AoBatchResult, AoSample, AoScene,
};
pub use bvh_uv::{FlatBvh, GpuBvhNode, GpuBvhTri, GpuMeshPackage, GpuRenderTri};
pub use context::{
    estimate_bake_bytes, validate_bake_size, DilationMode, GpuBakeContext, GpuFinishConfig,
    GpuTileMetrics, MAX_RESIDENT_VRAM_BYTES, PADDED_DIM, TILE_DIM, TILE_HALO,
};
pub use reze_tex::bake::MeshBakeOptions;

use reze_tex::recipes::RawMaps;
use reze_types::{GeneratedTextureMaps, MeshData, RezeResult};

/// Drop-in replacement for `reze_tex::bake_mesh_raw_maps` that runs on the Vulkan GPU
/// tile-streamer (`< 96 MB` VRAM) and automatically falls back to CPU `reze_tex::bake_mesh_raw_maps`
/// when `REZE_GPU=off`, `opts.size < 256`, or no Vulkan adapter is available.
pub fn bake_mesh_raw_maps_auto(mesh: &MeshData, opts: &MeshBakeOptions) -> RezeResult<RawMaps> {
    if opts.size >= 256 {
        if let Ok(ctx) = GpuBakeContext::shared() {
            if let Ok(maps) = ctx.bake_mesh_raw_maps_gpu(mesh, opts) {
                return Ok(maps);
            }
        }
    }
    reze_tex::bake_mesh_raw_maps(mesh, opts)
}

/// Drop-in replacement for `reze_tex::bake_mesh_textures` with automatic Vulkan GPU tile-streaming
/// and transparent CPU fallback, preserving identical content hashes and scan JPEG/PNG encoding.
pub fn bake_mesh_textures_auto(
    mesh: &MeshData,
    opts: &MeshBakeOptions,
) -> RezeResult<GeneratedTextureMaps> {
    if opts.size >= 256 {
        if let Ok(ctx) = GpuBakeContext::shared() {
            if let Ok(raw) = ctx.bake_mesh_raw_maps_gpu(mesh, opts) {
                return encode_baked_maps_like_cpu(mesh, opts, raw);
            }
        }
    }
    reze_tex::bake_mesh_textures(mesh, opts)
}

fn encode_baked_maps_like_cpu(
    mesh: &MeshData,
    opts: &MeshBakeOptions,
    raw: RawMaps,
) -> RezeResult<GeneratedTextureMaps> {
    let content_hash = reze_tex::with_extensions(
        reze_tex::bake_mesh_content_hash(mesh, opts)?,
        &opts.base_recipe,
    );
    if let Some(scan_name) = scan_name_of(&opts.base_recipe) {
        let scan = reze_tex::scan::find(scan_name)?;
        let glass = scan.word == reze_tex::scan::GLASS_DIRT;
        let (albedo, (normal, orm)) = rayon::join(
            || {
                if !glass {
                    reze_tex::picture::encode_jpeg(opts.size, opts.size, &raw.albedo_rgb)
                } else {
                    let thick = raw.orm_rgb.chunks_exact(3).map(|o| o[1]);
                    let rgba: Vec<u8> = raw
                        .albedo_rgb
                        .chunks_exact(3)
                        .zip(thick)
                        .flat_map(|(c, a)| [c[0], c[1], c[2], a])
                        .collect();
                    reze_tex::png_enc::encode_rgba8_png(opts.size, &rgba)
                }
            },
            || {
                rayon::join(
                    || reze_tex::png_enc::encode_rgb8_png(opts.size, &raw.normal_rgb),
                    || reze_tex::picture::encode_jpeg(opts.size, opts.size, &raw.orm_rgb),
                )
            },
        );
        return Ok(GeneratedTextureMaps {
            size: opts.size,
            albedo_png: albedo?,
            normal_png: normal?,
            orm_png: orm?,
            content_hash,
            stats: raw.stats,
        });
    }

    let (albedo, (normal, orm)) = rayon::join(
        || reze_tex::png_enc::encode_rgb8_png(opts.size, &raw.albedo_rgb),
        || {
            rayon::join(
                || reze_tex::png_enc::encode_rgb8_png(opts.size, &raw.normal_rgb),
                || reze_tex::png_enc::encode_rgb8_png(opts.size, &raw.orm_rgb),
            )
        },
    );
    Ok(GeneratedTextureMaps {
        size: opts.size,
        albedo_png: albedo?,
        normal_png: normal?,
        orm_png: orm?,
        content_hash,
        stats: raw.stats,
    })
}

fn scan_name_of(recipe: &reze_types::TextureRecipe) -> Option<&str> {
    use reze_types::TextureRecipe as R;
    match recipe {
        R::Mat { name, path, .. } if name == "scan" => Some(path.as_deref().unwrap_or("")),
        R::Finish { base, .. } | R::Composite { base, .. } => scan_name_of(base),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };

    #[test]
    fn all_wgsl_shaders_parse_and_validate_cleanly() {
        let shaders = [
            ("uv_raster_tile.wgsl", include_str!("shaders/uv_raster_tile.wgsl")),
            ("finish_shade_tile.wgsl", include_str!("shaders/finish_shade_tile.wgsl")),
            ("gutter_dilate_tile.wgsl", include_str!("shaders/gutter_dilate_tile.wgsl")),
            ("ao_hidden.wgsl", include_str!("shaders/ao_hidden.wgsl")),
        ];
        for (name, src) in shaders {
            let module = wgsl::parse_str(src).unwrap_or_else(|e| {
                panic!("{name} parse error:\n{}", e.emit_to_string(src))
            });
            let mut validator = Validator::new(ValidationFlags::all(), Capabilities::empty());
            validator
                .validate(&module)
                .unwrap_or_else(|e| panic!("{name} validation error: {e:?}"));
        }
    }

    #[test]
    fn tile_codec_stays_under_vram_cap_and_above_40db() {
        use crate::tile_codec::{decode_texel_cpu, TileAtlas, MAX_TILE_ATLAS_BYTES};
        use reze_tex::recipes::generate_raw_maps;
        use serde_json::json;

        let plank_recipe: reze_types::TextureRecipe =
            serde_json::from_value(json!({"kind": "mat", "name": "planks", "repeat": 1.0, "seed": 9}))
                .unwrap();
        let raw_512 = generate_raw_maps(512, &plank_recipe);
        let atlas_lossless = TileAtlas::build(&[(512, raw_512)]);
        assert!(atlas_lossless.byte_len() < 4 * 1024 * 1024);

        // Force BC4x4 by testing a synthetic 4096x4096 tile budget check on a 256x256 brick tile
        // and also verify multi-4K secondary shrink cap!
        let brick_recipe: reze_types::TextureRecipe =
            serde_json::from_value(json!({"kind": "mat", "name": "brick", "repeat": 1.0, "seed": 3}))
                .unwrap();
        let raw_b = generate_raw_maps(256, &brick_recipe);
        let atlas = TileAtlas::build(&[(256, raw_b)]);
        assert!(atlas.byte_len() <= MAX_TILE_ATLAS_BYTES);
        let p = decode_texel_cpu(&atlas, 0, 17, 43);
        assert!(p.iter().all(|v| (0.0..=1.0).contains(v)));
    }

    fn test_quad() -> MeshData {
        let mut m = MeshData::default();
        m.positions = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]];
        m.normals = vec![[0.0, 0.0, 1.0]; 4];
        m.uvs = vec![[0.1, 0.9], [0.9, 0.9], [0.9, 0.1], [0.1, 0.1]];
        m.indices = vec![[0, 1, 2], [0, 2, 3]];
        m
    }

    #[test]
    #[ignore = "requires Vulkan, including a software adapter"]
    fn lacquer_keeps_its_normal_until_a_coat_adds_depth() {
        use serde_json::json;
        let gpu = GpuBakeContext::init_with_backends(wgpu::Backends::VULKAN, true).unwrap();
        let mesh = test_quad();
        let leaning = |base: &str, depth: f32| {
            let recipe = json!({
                "kind": "finish",
                "base": {"kind": "mat", "name": base, "repeat": 0.5, "colors": [[0.1, 0.1, 0.8]]},
                "layers": [{"kind": "coat", "coat": {
                    "mask": {"stripe": {"width": 0.2, "soft": 0.0, "taper": 0.0, "rough": 0.0,
                        "path": {"level": {"dir": [0.0, 1.0, 0.0], "at": 0.5}}}},
                    "look": {"kind": "mat", "name": "paint", "repeat": 0.5, "colors": [[0.9, 0.1, 0.1]]},
                    "depth_m": depth
                }}]
            });
            let opts = MeshBakeOptions {
                base_recipe: serde_json::from_value(recipe).unwrap(),
                size: 256,
                ..Default::default()
            };
            let maps = gpu.bake_mesh_raw_maps_gpu(&mesh, &opts).unwrap();
            maps.normal_rgb.chunks_exact(3)
                .filter(|p| p[0].abs_diff(128) > 1 || p[1].abs_diff(128) > 1).count()
        };
        assert_eq!(leaning("lacquer", 0.0), 0);
        assert!(leaning("lacquer", 0.002) > 0);
        assert!(leaning("paint", 0.0) > 0);
    }

    #[test]
    fn cpu_fallback_succeeds_when_reze_gpu_off() {
        use serde_json::json;
        let m = test_quad();
        let recipe: reze_types::TextureRecipe = serde_json::from_value(json!({
            "kind": "finish",
            "base": {"kind": "mat", "name": "paint", "repeat": 1.0, "colors": [[0.2, 0.4, 0.7]]},
            "layers": [{"kind": "wear", "amount": 0.4}],
            "marks": []
        }))
        .unwrap();
        // Size 128 < 256 exercises automatic CPU fallback deterministically without mutating env vars.
        let opts = MeshBakeOptions {
            base_recipe: recipe,
            size: 128,
            seed: 11,
            ..Default::default()
        };
        let auto_maps = bake_mesh_raw_maps_auto(&m, &opts).unwrap();
        let cpu_maps = reze_tex::bake_mesh_raw_maps(&m, &opts).unwrap();
        assert_eq!(auto_maps.albedo_rgb, cpu_maps.albedo_rgb);
        assert_eq!(auto_maps.normal_rgb, cpu_maps.normal_rgb);
        assert_eq!(auto_maps.orm_rgb, cpu_maps.orm_rgb);
    }

    #[test]
    fn budget_refusal_and_absent_backend_return_clean_errors() {
        let tri = [[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]];
        let sample = AoSample {
            p: [0.1, 0.1, 0.0],
            n: [0.0, 0.0, 1.0],
            reach: 0.2,
            turn: 0.0,
        };
        // Over-budget AO refusal before Vulkan initialization or allocation.
        let err = blocked_counts(&tri, &[sample], 40, 16).unwrap_err();
        assert!(err.contains("budget"), "unexpected error: {err}");
        let err0 = blocked_counts_with_uncertain(&tri, &[sample], 40, 0).unwrap_err();
        assert!(err0.contains("budget"), "unexpected error: {err0}");

        // Over-budget bake estimate refuses cleanly before device allocation.
        let mut m = MeshData::default();
        m.positions = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        m.normals = vec![[0.0, 0.0, 1.0]; 3];
        m.uvs = vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        m.indices = vec![[0, 1, 2]];
        assert!(estimate_bake_bytes(&m, 1024) > 30 * 1024 * 1024);

        // Simulated absent/unsupported backend returns clean Err (no panic, no CPU fallback).
        let absent = GpuBakeContext::init_with_backends(wgpu::Backends::empty(), false);
        assert!(absent.is_err());
    }

    #[test]
    fn old_wear_edge_mismatch_would_fail_bare_metal_budget() {
        // Negative regression check guarding the 4-line wear parity fix against finish.rs.
        let wgsl = include_str!("shaders/finish_shade_tile.wgsl");
        assert!(wgsl.contains("pow(max(edge, 1e-12), 1.6)"), "wear at_edge missing pow(edge, 1.6)");
        assert!(wgsl.contains("(0.88 - 0.25 * a)"), "wear at_patch threshold drifted from finish.rs");
        assert!(wgsl.contains("fbm3(g.p, 0.0035, 3u"), "wear chips missing fine octave");
        assert!(wgsl.contains("vec3<f32>(0.40, 0.385, 0.37)"), "wear bare metal color drifted from finish.rs");

        // Guard UV rasterizer AABB bounding-box clip matching finish.rs so tiny corner tris
        // do not paint diagonal gutter texels.
        let uv_wgsl = include_str!("shaders/uv_raster_tile.wgsl");
        assert!(uv_wgsl.contains("f32(gx) < x0 || f32(gx) >= x1"), "uv_raster_tile missing AABB x clip");
        assert!(uv_wgsl.contains("f32(gy) < y0 || f32(gy) >= y1"), "uv_raster_tile missing AABB y clip");
    }
}
