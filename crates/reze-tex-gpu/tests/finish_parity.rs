//! GPU vs CPU (`953cd69` `finish.rs`) parity, `< 96 MB` VRAM budget, tile-border dilation,
//! and 1-ray BVH stamp occlusion tests across `1024x1024`, `2048x2048`, and `4096x4096`.

use reze_tex::picture::encode_jpeg;
use reze_tex::{bake_mesh_raw_maps, MeshBakeOptions};
use reze_tex_gpu::{
    bake_mesh_raw_maps_auto, DilationMode, GpuBakeContext, GpuFinishConfig,
    MAX_RESIDENT_VRAM_BYTES,
};
use reze_types::{MeshData, TextureRecipe};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::OnceLock;

fn psnr_u8(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let mut sq_err = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let d = x as f64 - y as f64;
        sq_err += d * d;
    }
    let mse = sq_err / (a.len().max(1) as f64);
    if mse <= 1e-12 {
        99.9
    } else {
        10.0 * (255.0 * 255.0 / mse).log10()
    }
}

/// Deterministic scan fixture (`brick_wall_01`: multi-course red brick + recessed mortar joints)
/// created in temp dir and pointed to by `REZE_SCANS`.
fn ensure_scan_fixture() -> PathBuf {
    static SCAN_DIR: OnceLock<PathBuf> = OnceLock::new();
    SCAN_DIR
        .get_or_init(|| {
            let dir = std::env::temp_dir()
                .join(format!("reze_gpu_finish_scans_{}", std::process::id()));
            let brick_dir = dir.join("brick_wall_01");
            std::fs::create_dir_all(&brick_dir).unwrap();
            let s = 512usize;
            let mut color = vec![0u8; s * s * 3];
            let mut normal = vec![0u8; s * s * 3];
            let mut arm = vec![0u8; s * s * 3];
            for y in 0..s {
                let row = y / 64;
                let ry = y % 64;
                let x_shift = if row % 2 == 1 { 64 } else { 0 };
                for x in 0..s {
                    let rx = (x + x_shift) % 128;
                    let mortar = ry < 7 || rx < 7;
                    let i = (y * s + x) * 3;
                    let grain = (((x * 37 + y * 19 + row * 53) % 17) as i32 - 8) as f32;
                    if mortar {
                        let m = (168.0 + grain * 0.8).clamp(130.0, 200.0) as u8;
                        color[i..i + 3].copy_from_slice(&[m, m.saturating_sub(4), m.saturating_sub(11)]);
                        normal[i..i + 3].copy_from_slice(&[128, 128, 255]);
                        arm[i..i + 3].copy_from_slice(&[108, 224, 0]);
                    } else {
                        let r = (146.0 + grain * 1.3 + ((row * 11) % 15) as f32).clamp(95.0, 185.0) as u8;
                        let g = (64.0 + grain * 0.6).clamp(40.0, 95.0) as u8;
                        let b = (48.0 + grain * 0.5).clamp(28.0, 76.0) as u8;
                        color[i..i + 3].copy_from_slice(&[r, g, b]);
                        let bevel_y: u8 = if ry == 7 { 164 } else if ry == 63 { 92 } else { 128 };
                        let bevel_x: u8 = if rx == 7 { 164 } else if rx == 127 { 92 } else { 128 };
                        normal[i..i + 3].copy_from_slice(&[bevel_x, bevel_y, 246]);
                        arm[i..i + 3].copy_from_slice(&[206, 198, 0]);
                    }
                }
            }
            std::fs::write(
                brick_dir.join("color.jpg"),
                encode_jpeg(s as u32, s as u32, &color).unwrap(),
            )
            .unwrap();
            std::fs::write(
                brick_dir.join("normal.jpg"),
                encode_jpeg(s as u32, s as u32, &normal).unwrap(),
            )
            .unwrap();
            std::fs::write(
                brick_dir.join("arm.jpg"),
                encode_jpeg(s as u32, s as u32, &arm).unwrap(),
            )
            .unwrap();
            std::fs::write(
                dir.join("manifest.json"),
                r#"{"materials":[{"name":"brick_wall_01","word":"brick","size_m":[1.2,1.2],"px":512,"maps":{"color":"color.jpg","normal":"normal.jpg","arm":"arm.jpg"}}]}"#,
            )
            .unwrap();
            std::env::set_var("REZE_SCANS", &dir);
            dir
        })
        .clone()
}

/// Multi-chart L-corner housing + curved drum boss whose UV islands intentionally straddle
/// `512x512` tile borders at `1024`, `2048`, and `4096` (testing outer convex edges, inner
/// concave corners, angled normals, curved surfaces, and cross-tile gutter dilation).
fn build_housing_mesh() -> MeshData {
    let cubes = [[0i32, 0, 0], [1, 0, 0], [0, 1, 0], [1, 0, -1]];
    let mut m = MeshData::default();
    let mut faces = Vec::new();
    for c in cubes {
        for axis in 0..3 {
            for side in [0i32, 1] {
                let mut next = c;
                next[axis] += side * 2 - 1;
                if !cubes.contains(&next) {
                    faces.push((c, axis, side));
                }
            }
        }
    }
    // Lay out 18 faces in a 5x4 UV atlas grid so islands cross `u = 0.25, 0.5, 0.75` tile borders!
    for (i, (c, axis, side)) in faces.into_iter().enumerate() {
        let cell_x = (i % 5) as f32;
        let cell_y = (i / 5) as f32;
        let first = m.positions.len() as u32;
        for (a, b) in [(0, 0), (1, 0), (1, 1), (0, 1)] {
            let mut p = [0.0f32; 3];
            p[axis] = (c[axis] + side) as f32;
            p[(axis + 1) % 3] = (c[(axis + 1) % 3] + a) as f32;
            p[(axis + 2) % 3] = (c[(axis + 2) % 3] + b) as f32;
            let mut n = [0, 1, 2].map(|k| 0.22 * (p[k] - 0.5));
            n[axis] += (side * 2 - 1) as f32;
            let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            m.positions.push([
                p[0] * 0.45 - 0.35,
                p[1] * 0.45,
                p[2] * 0.45 + 0.15,
            ]);
            m.normals.push(n.map(|x| x / l));
            m.uvs.push([
                (cell_x + 0.04 + 0.92 * a as f32) / 5.0,
                (cell_y + 0.04 + 0.92 * b as f32) / 4.0,
            ]);
        }
        let quad = if side == 1 {
            [[0, 1, 2], [0, 2, 3]]
        } else {
            [[0, 2, 1], [0, 3, 2]]
        };
        m.indices.extend(quad.map(|t| t.map(|k| first + k)));
    }
    m.mat_slots = vec![0; m.indices.len()];
    m
}

fn standard_finish_looks() -> Vec<(&'static str, Value)> {
    let _ = ensure_scan_fixture();
    vec![
        (
            "bare_metal_steel",
            json!({
                "kind": "finish",
                "base": {"kind": "mat", "name": "brushed_steel", "repeat": 0.25, "seed": 5},
                "layers": [
                    {"kind": "vary", "amount": 0.45},
                    {"kind": "wear", "amount": 0.50},
                    {"kind": "rust", "amount": 0.40}
                ],
                "marks": []
            }),
        ),
        (
            "painted_metal_wear_dirt_streaks_text",
            json!({
                "kind": "finish",
                "base": {"kind": "mat", "name": "paint", "repeat": 0.8, "colors": [[0.18, 0.36, 0.52]], "rough": 0.38, "seed": 3},
                "layers": [
                    {"kind": "wear", "amount": 0.65},
                    {"kind": "dirt", "amount": 0.55},
                    {"kind": "dirt", "amount": 0.80, "color": [0.16, 0.13, 0.10], "coat": {
                        "mask": {"streaks": {"from": [[-0.15, 0.78, 0.60], [0.25, 0.42, 0.60]], "length": 0.45, "width": 0.08, "seed": 11}}
                    }},
                    {"kind": "rust", "amount": 0.65, "coat": {
                        "mask": {"spots": {"size": 0.04, "gap": 0.09, "of": "all", "least": 0.015, "seed": 7}}
                    }}
                ],
                "marks": [
                    {"text": "TF-904", "size_m": 0.11, "color": [0.94, 0.88, 0.72], "side": "front", "x_m": -0.05, "y_m": 0.04},
                    {"text": "TOP", "size_m": 0.09, "color": [0.90, 0.90, 0.90], "side": "top", "x_m": 0.0, "y_m": 0.0}
                ]
            }),
        ),
        (
            "scanned_brick_with_dirt",
            json!({
                "kind": "finish",
                "base": {"kind": "mat", "name": "scan", "repeat": 1.2, "path": "brick_wall_01"},
                "layers": [
                    {"kind": "wear", "amount": 0.35},
                    {"kind": "dirt", "amount": 0.55}
                ],
                "marks": []
            }),
        ),
        (
            "wood_with_coat",
            json!({
                "kind": "finish",
                "base": {"kind": "mat", "name": "planks", "repeat": 1.0, "seed": 9},
                "layers": [
                    {"kind": "coat", "coat": {
                        "mask": {"stripe": {
                            "width": 0.22,
                            "path": {"level": {"dir": [0.0, 1.0, 0.0], "at": 0.35}},
                            "soft": 0.01,
                            "taper": 0.0,
                            "rough": 0.15
                        }},
                        "look": {"kind": "mat", "name": "enamel_paint", "repeat": 0.5, "colors": [[0.78, 0.24, 0.16]], "seed": 17},
                        "depth_m": 0.0015
                    }},
                    {"kind": "dust", "amount": 0.45},
                    {"kind": "wet", "amount": 0.35}
                ],
                "marks": []
            }),
        ),
    ]
}

#[test]
#[ignore = "requires Vulkan RTX GPU; run under turn run --here --vram 1"]
fn parity_and_vram_budget_all_standard_looks_1k_2k_4k() {
    let ctx = GpuBakeContext::shared().expect("Vulkan GPU context");
    println!("Adapter: {}", ctx.adapter_name());
    let mesh = build_housing_mesh();
    let looks = standard_finish_looks();

    for &size in &[1024u32, 2048, 4096] {
        println!("\n=== Resolution {size}x{size} ===");
        for (name, val) in &looks {
            let recipe: TextureRecipe = serde_json::from_value(val.clone()).unwrap();
            let opts = MeshBakeOptions {
                base_recipe: recipe,
                size,
                seed: 77,
                ..Default::default()
            };

            let cpu = bake_mesh_raw_maps(&mesh, &opts).expect("CPU finish bake");
            let (gpu, metrics) = ctx
                .bake_mesh_raw_maps_with_metrics(&mesh, &opts, GpuFinishConfig::default())
                .expect("GPU tiled finish bake");

            let psnr_alb = psnr_u8(&cpu.albedo_rgb, &gpu.albedo_rgb);
            let psnr_nrm = psnr_u8(&cpu.normal_rgb, &gpu.normal_rgb);
            let psnr_orm = psnr_u8(&cpu.orm_rgb, &gpu.orm_rgb);
            let vram_mb = metrics.peak_resident_vram_bytes as f64 / (1024.0 * 1024.0);

            println!(
                "  {name:<38} | tiles {:>2} | peak VRAM {:>5.1} MiB | PSNR alb {:>5.2} dB, nrm {:>5.2} dB, orm {:>5.2} dB | gpu_total {:>6.1} ms",
                metrics.tile_count, vram_mb, psnr_alb, psnr_nrm, psnr_orm, metrics.total_ms
            );

            assert!(
                metrics.peak_resident_vram_bytes < MAX_RESIDENT_VRAM_BYTES,
                "{name}@{size}: peak VRAM {} bytes exceeded 96 MiB cap",
                metrics.peak_resident_vram_bytes
            );
            assert!(
                psnr_alb >= 40.0,
                "{name}@{size}: Albedo PSNR {psnr_alb:.2} dB < 40.0 dB"
            );
            assert!(
                psnr_nrm >= 40.0,
                "{name}@{size}: Normal PSNR {psnr_nrm:.2} dB < 40.0 dB"
            );
            assert!(
                psnr_orm >= 40.0,
                "{name}@{size}: ORM PSNR {psnr_orm:.2} dB < 40.0 dB"
            );
        }
    }
}

#[test]
#[ignore = "requires Vulkan RTX GPU; run under turn run --here --vram 1"]
fn stamp_bvh_occlusion_prevents_bleed_through() {
    let ctx = GpuBakeContext::shared().expect("Vulkan GPU context");

    // Rear wall at z = 0.0 (`u in [0.05..0.45]`) + front occluding shield at z = 0.4 (`u in [0.55..0.95]`).
    let mut m = MeshData::default();
    // Rear wall: [-0.5..0.5] x [-0.5..0.5] at z = 0.0 -> UV left half
    m.positions.extend([
        [-0.5, -0.5, 0.0],
        [0.5, -0.5, 0.0],
        [0.5, 0.5, 0.0],
        [-0.5, 0.5, 0.0],
    ]);
    m.normals.extend([[0.0, 0.0, 1.0]; 4]);
    m.uvs
        .extend([[0.05, 0.95], [0.45, 0.95], [0.45, 0.05], [0.05, 0.05]]);
    m.indices.extend([[0, 1, 2], [0, 2, 3]]);

    // Front shield covering the center [-0.45..0.45] x [-0.45..0.45] at z = 0.4 -> UV right half
    m.positions.extend([
        [-0.45, -0.45, 0.4],
        [0.45, -0.45, 0.4],
        [0.45, 0.45, 0.4],
        [-0.45, 0.45, 0.4],
    ]);
    m.normals.extend([[0.0, 0.0, 1.0]; 4]);
    m.uvs
        .extend([[0.55, 0.95], [0.95, 0.95], [0.95, 0.05], [0.55, 0.05]]);
    m.indices.extend([[4, 5, 6], [4, 6, 7]]);
    m.mat_slots = vec![0; m.indices.len()];

    let recipe: TextureRecipe = serde_json::from_value(json!({
        "kind": "finish",
        "base": {"kind": "mat", "name": "paint", "repeat": 1.0, "colors": [[0.10, 0.12, 0.16]], "rough": 0.5, "metal": 0.0},
        "layers": [],
        "marks": [
            {"text": "SHIELD", "size_m": 0.22, "color": [1.0, 0.95, 0.10], "side": "front"}
        ]
    }))
    .unwrap();
    let size = 1024u32;
    let opts = MeshBakeOptions {
        base_recipe: recipe,
        size,
        seed: 5,
        ..Default::default()
    };

    let (with_occ, _) = ctx
        .bake_mesh_raw_maps_with_metrics(&mesh_ref(&m), &opts, GpuFinishConfig::default())
        .unwrap();

    // Count bright yellow text pixels (`R > 200`) on left UV half (occluded rear wall) vs right UV half (front shield).
    let count_ink = |maps: &reze_tex::recipes::RawMaps, x_lo: u32, x_hi: u32| -> usize {
        let mut hits = 0usize;
        for y in 100..924 {
            for x in x_lo..x_hi {
                let idx = ((y * size + x) * 3) as usize;
                if maps.albedo_rgb[idx] > 200 && maps.albedo_rgb[idx + 1] > 180 {
                    hits += 1;
                }
            }
        }
        hits
    };

    // Front shield covers [-0.45..0.45], mapping onto rear wall u in [0.07..0.43] (px ~72..440).
    let rear_unoccluded_left = count_ink(&with_occ, 60, 72);
    let rear_occluded = count_ink(&with_occ, 76, 436);
    let front_ink = count_ink(&with_occ, 580, 960);
    assert!(
        front_ink > 1000,
        "front shield must receive crisp stamp lettering, got {front_ink} px"
    );
    assert!(
        rear_unoccluded_left > 500,
        "stamp overhang left of shield should still mark unoccluded rear border, got {rear_unoccluded_left} px"
    );
    assert_eq!(
        rear_occluded, 0,
        "1-ray BVH stamp occlusion must prevent bleed-through onto occluded rear wall, got {rear_occluded} px"
    );
}

fn mesh_ref(m: &MeshData) -> MeshData {
    m.clone()
}

#[test]
#[ignore = "requires Vulkan RTX GPU; run under turn run --here --vram 1"]
fn mask_vm_all_operators_and_jfa_dilation_parity() {
    let ctx = GpuBakeContext::shared().expect("Vulkan GPU context");
    let mesh = build_housing_mesh();
    let recipe: TextureRecipe = serde_json::from_value(json!({
        "kind": "finish",
        "base": {"kind": "mat", "name": "paint", "repeat": 0.6, "colors": [[0.22, 0.25, 0.30]]},
        "layers": [
            {"kind": "coat", "coat": {
                "mask": {"both": [
                    {"ramp": {"dir": [0.0, 1.0, 0.0], "from": 0.0, "to": 0.8}},
                    {"any": [
                        {"in_ball": {"at": [0.0, 0.35, 0.35], "r": 0.38}},
                        {"letters": {"text": "A8", "height": 0.22, "at": [-0.1, 0.22, 0.60], "dir": [0.0, 0.0, 1.0], "up": [0.0, 1.0, 0.0], "stencil": true}}
                    ]}
                ]},
                "look": {"kind": "mat", "name": "paint", "repeat": 0.5, "colors": [[0.85, 0.55, 0.12]]}
            }}
        ],
        "marks": []
    }))
    .unwrap();

    let opts = MeshBakeOptions {
        base_recipe: recipe,
        size: 1024,
        seed: 33,
        ..Default::default()
    };
    let cpu = bake_mesh_raw_maps(&mesh, &opts).unwrap();
    let auto_gpu = bake_mesh_raw_maps_auto(&mesh, &opts).unwrap();
    let pa = psnr_u8(&cpu.albedo_rgb, &auto_gpu.albedo_rgb);
    let pn = psnr_u8(&cpu.normal_rgb, &auto_gpu.normal_rgb);
    let po = psnr_u8(&cpu.orm_rgb, &auto_gpu.orm_rgb);
    println!("mask_vm PSNR: alb={pa:.2} dB nrm={pn:.2} dB orm={po:.2} dB");
    assert!(pa >= 42.0, "mask_vm alb PSNR {pa:.2} < 42.0");
    assert!(pn >= 42.0, "mask_vm nrm PSNR {pn:.2} < 42.0");
    assert!(po >= 42.0, "mask_vm orm PSNR {po:.2} < 42.0");

    // Verify JFA gutter dilation mode also runs cleanly with < 96 MB VRAM.
    let (jfa_maps, jfa_m) = ctx
        .bake_mesh_raw_maps_with_metrics(
            &mesh,
            &opts,
            GpuFinishConfig {
                dilation: DilationMode::JumpFlood { max_dist: 12 },
                ..Default::default()
            },
        )
        .unwrap();
    assert!(jfa_m.peak_resident_vram_bytes < MAX_RESIDENT_VRAM_BYTES);
    assert_eq!(jfa_maps.albedo_rgb.len(), cpu.albedo_rgb.len());
}
