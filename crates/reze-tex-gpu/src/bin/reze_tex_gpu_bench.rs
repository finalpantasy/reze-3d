//! Same-PC 3-run whole-bake benchmark comparing `reze-tex-gpu` (`512x512` VRAM-tiled Vulkan
//! compute baker, including mesh/BVH prep + upload + GPU tiles + host readback) against
//! `953cd69` CPU `reze_tex::bake_mesh_raw_maps` across all standard `finish` looks at
//! `1024x1024`, `2048x2048`, and `4096x4096`.

use reze_tex::picture::encode_jpeg;
use reze_tex::{bake_mesh_raw_maps, MeshBakeOptions};
use reze_tex_gpu::{
    bake_mesh_raw_maps_auto, DilationMode, GpuBakeContext, GpuFinishConfig,
    MAX_RESIDENT_VRAM_BYTES,
};
use reze_types::{MeshData, TextureRecipe};
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

#[cfg(windows)]
mod sys {
    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    #[allow(non_snake_case)]
    struct ProcessMemoryCounters {
        cb: u32,
        PageFaultCount: u32,
        PeakWorkingSetSize: usize,
        WorkingSetSize: usize,
        QuotaPeakPagedPoolUsage: usize,
        QuotaPagedPoolUsage: usize,
        QuotaPeakNonPagedPoolUsage: usize,
        QuotaNonPagedPoolUsage: usize,
        PagefileUsage: usize,
        PeakPagefileUsage: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(
            h: isize,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn K32GetProcessMemoryInfo(
            h: isize,
            ppsmem_counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
    fn ft_sec(ft: &FileTime) -> f64 {
        (((ft.high as u64) << 32) | (ft.low as u64)) as f64 * 1e-7
    }
    pub fn cpu_time_sec() -> f64 {
        unsafe {
            let mut c = FileTime { low: 0, high: 0 };
            let mut e = FileTime { low: 0, high: 0 };
            let mut k = FileTime { low: 0, high: 0 };
            let mut u = FileTime { low: 0, high: 0 };
            if GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) != 0 {
                ft_sec(&k) + ft_sec(&u)
            } else {
                0.0
            }
        }
    }
    pub fn peak_ws_mib() -> f64 {
        unsafe {
            let mut pmc = std::mem::zeroed::<ProcessMemoryCounters>();
            pmc.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
            if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 {
                pmc.PeakWorkingSetSize as f64 / (1024.0 * 1024.0)
            } else {
                0.0
            }
        }
    }
}

#[cfg(not(windows))]
mod sys {
    pub fn cpu_time_sec() -> f64 {
        0.0
    }
    pub fn peak_ws_mib() -> f64 {
        0.0
    }
}

fn psnr_u8(a: &[u8], b: &[u8]) -> f64 {
    let mut sq = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let d = x as f64 - y as f64;
        sq += d * d;
    }
    let mse = sq / (a.len().max(1) as f64);
    if mse <= 1e-12 {
        99.9
    } else {
        10.0 * (255.0 * 255.0 / mse).log10()
    }
}

fn setup_scan_library() -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("reze_gpu_bench_scans_{}", std::process::id()));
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
}

/// Multi-part L-housing with 8x8 subdivided faces (2,304 triangles, convex & concave sharp edges,
/// 18 UV islands straddling `512x512` tile boundaries).
fn build_bench_mesh() -> MeshData {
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
    let sub = 8u32;
    for (fi, (c, axis, side)) in faces.into_iter().enumerate() {
        let cell_x = (fi % 5) as f32;
        let cell_y = (fi / 5) as f32;
        let base_v = m.positions.len() as u32;
        for iy in 0..=sub {
            let fb = iy as f32 / sub as f32;
            for ix in 0..=sub {
                let fa = ix as f32 / sub as f32;
                let mut p = [0.0f32; 3];
                p[axis] = (c[axis] + side) as f32;
                p[(axis + 1) % 3] = c[(axis + 1) % 3] as f32 + fa;
                p[(axis + 2) % 3] = c[(axis + 2) % 3] as f32 + fb;
                let mut n = [0, 1, 2].map(|k| 0.20 * (p[k] - 0.5));
                n[axis] += (side * 2 - 1) as f32;
                let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                m.positions
                    .push([p[0] * 0.45 - 0.35, p[1] * 0.45, p[2] * 0.45 + 0.15]);
                m.normals.push(n.map(|x| x / l));
                m.uvs.push([
                    (cell_x + 0.04 + 0.92 * fa) / 5.0,
                    (cell_y + 0.04 + 0.92 * fb) / 4.0,
                ]);
            }
        }
        let stride = sub + 1;
        for iy in 0..sub {
            for ix in 0..sub {
                let v0 = base_v + iy * stride + ix;
                let v1 = v0 + 1;
                let v2 = v0 + stride + 1;
                let v3 = v0 + stride;
                if side == 1 {
                    m.indices.push([v0, v1, v2]);
                    m.indices.push([v0, v2, v3]);
                } else {
                    m.indices.push([v0, v2, v1]);
                    m.indices.push([v0, v3, v2]);
                }
            }
        }
    }
    m.mat_slots = vec![0; m.indices.len()];
    m
}

fn bench_looks() -> Vec<(&'static str, Value)> {
    vec![
        (
            "bare_metal",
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
            "painted_metal_full",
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
            "scanned_brick_dirt",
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

fn median(mut a: Vec<f64>) -> f64 {
    a.sort_by(f64::total_cmp);
    a[a.len() / 2]
}

fn verify_feature_invariants(ctx: &GpuBakeContext, housing: &MeshData) {
    // 1. 1-ray BVH stamp occlusion check (no bleed-through onto occluded rear wall!)
    let mut m = MeshData::default();
    m.positions.extend([
        [-0.5, -0.5, 0.0],
        [0.5, -0.5, 0.0],
        [0.5, 0.5, 0.0],
        [-0.5, 0.5, 0.0],
        [-0.45, -0.45, 0.4],
        [0.45, -0.45, 0.4],
        [0.45, 0.45, 0.4],
        [-0.45, 0.45, 0.4],
    ]);
    m.normals.extend([[0.0, 0.0, 1.0]; 8]);
    m.uvs.extend([
        [0.05, 0.95],
        [0.45, 0.95],
        [0.45, 0.05],
        [0.05, 0.05],
        [0.55, 0.95],
        [0.95, 0.95],
        [0.95, 0.05],
        [0.55, 0.05],
    ]);
    m.indices.extend([[0, 1, 2], [0, 2, 3], [4, 5, 6], [4, 6, 7]]);
    m.mat_slots = vec![0; 4];

    let occ_recipe: TextureRecipe = serde_json::from_value(json!({
        "kind": "finish",
        "base": {"kind": "mat", "name": "paint", "repeat": 1.0, "colors": [[0.10, 0.12, 0.16]], "rough": 0.5, "metal": 0.0},
        "layers": [],
        "marks": [{"text": "SHIELD", "size_m": 0.22, "color": [1.0, 0.95, 0.10], "side": "front"}]
    }))
    .unwrap();
    let occ_opts = MeshBakeOptions {
        base_recipe: occ_recipe,
        size: 1024,
        seed: 5,
        ..Default::default()
    };
    let (occ_maps, occ_m) = ctx
        .bake_mesh_raw_maps_with_metrics(&m, &occ_opts, GpuFinishConfig::default())
        .expect("BVH occlusion bake");
    assert!(occ_m.peak_resident_vram_bytes < MAX_RESIDENT_VRAM_BYTES);
    let count_ink = |x_lo: u32, x_hi: u32| -> usize {
        let mut hits = 0usize;
        for y in 100..924 {
            for x in x_lo..x_hi {
                let idx = ((y * 1024 + x) * 3) as usize;
                if occ_maps.albedo_rgb[idx] > 200 && occ_maps.albedo_rgb[idx + 1] > 180 {
                    hits += 1;
                }
            }
        }
        hits
    };
    // Front shield covers [-0.45..0.45] -> rear wall u in [0.07..0.43] (px ~72..440).
    let rear_bleed = count_ink(76, 436);
    let front_ink = count_ink(580, 960);
    assert!(front_ink > 1000, "front shield missing text: {front_ink}");
    assert_eq!(rear_bleed, 0, "rear wall had bleed-through: {rear_bleed}");

    // 2. RPN Mask VM (`both`, `any`, `ramp`, `in_ball`, stencil `letters`) + JFA dilation + BVH cavity AO
    let vm_recipe: TextureRecipe = serde_json::from_value(json!({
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
    let vm_opts = MeshBakeOptions {
        base_recipe: vm_recipe,
        size: 1024,
        seed: 33,
        ..Default::default()
    };
    let vm_cpu = bake_mesh_raw_maps(housing, &vm_opts).unwrap();
    let vm_gpu = bake_mesh_raw_maps_auto(housing, &vm_opts).unwrap();
    let p_a = psnr_u8(&vm_cpu.albedo_rgb, &vm_gpu.albedo_rgb);
    let p_n = psnr_u8(&vm_cpu.normal_rgb, &vm_gpu.normal_rgb);
    let p_o = psnr_u8(&vm_cpu.orm_rgb, &vm_gpu.orm_rgb);
    assert!(p_a >= 42.0 && p_n >= 42.0 && p_o >= 42.0, "Mask VM PSNR low: {p_a}/{p_n}/{p_o}");

    let (_, jfa_m) = ctx
        .bake_mesh_raw_maps_with_metrics(
            housing,
            &vm_opts,
            GpuFinishConfig {
                raycast_ao_strength: 0.45,
                ao_rays: 16,
                dilation: DilationMode::JumpFlood { max_dist: 12 },
                ..Default::default()
            },
        )
        .unwrap();
    assert!(jfa_m.peak_resident_vram_bytes < MAX_RESIDENT_VRAM_BYTES);
    println!(
        "Verified invariants: 1-ray BVH stamp occlusion (front_ink={front_ink} px, rear_bleed={rear_bleed} px), Mask RPN VM PSNR={p_a:.2}/{p_n:.2}/{p_o:.2} dB, BVH cavity AO + JFA dilation OK!\n"
    );
    let _ = std::io::stdout().flush();
}

fn main() {
    let scan_dir = setup_scan_library();
    let ctx = GpuBakeContext::shared().expect("init Vulkan GPU context");
    let mesh = build_bench_mesh();
    let looks = bench_looks();

    println!(
        "# reze-tex-gpu 512x512 VRAM-Tiled Finish Baker Benchmark\nAdapter: {}\nMesh: {} vertices, {} triangles\n",
        ctx.adapter_name(),
        mesh.positions.len(),
        mesh.indices.len()
    );

    // Warm up Vulkan pipeline caches on a tiny 512 bake once before timed 3-run trials.
    {
        let warm_opts = MeshBakeOptions {
            base_recipe: serde_json::from_value(looks[0].1.clone()).unwrap(),
            size: 512,
            seed: 77,
            ..Default::default()
        };
        let _ = ctx.bake_mesh_raw_maps_gpu(&mesh, &warm_opts).unwrap();
    }
    verify_feature_invariants(&ctx, &mesh);

    println!(
        "{:<20} {:>6} {:>7} {:>9} {:>10} {:>10} {:>8} {:>9} {:>9} {:>8} {:>9} {:>9} {:>9}",
        "Look", "Size", "Tiles", "VRAM MiB", "CPU med", "GPU med", "Speedup", "CPU_t(s)", "GPU_t(s)", "CPUx", "PSNR_A", "PSNR_N", "PSNR_O"
    );
    println!("{}", "-".repeat(134));

    let save_dir = std::env::args()
        .skip_while(|a| a != "--save-png")
        .nth(1)
        .map(PathBuf::from);
    if let Some(ref d) = save_dir {
        let _ = std::fs::create_dir_all(d);
    }

    let mut any_fail = false;
    for &size in &[1024u32, 2048, 4096] {
        for (name, val) in &looks {
            let recipe: TextureRecipe = serde_json::from_value(val.clone()).unwrap();
            let opts = MeshBakeOptions {
                base_recipe: recipe,
                size,
                seed: 77,
                ..Default::default()
            };

            // 5 alternated matched pairs (GPU whole-bake including prep + upload + tiles + readback
            // vs CPU whole-bake) so transient PC load affects both equally!
            let n_runs = 5usize;
            let mut gpu_runs = Vec::with_capacity(n_runs);
            let mut cpu_runs = Vec::with_capacity(n_runs);
            let mut gpu_procs = Vec::with_capacity(n_runs);
            let mut cpu_procs = Vec::with_capacity(n_runs);
            let mut last_gpu = None;
            let mut last_cpu = None;
            let mut last_metrics = Default::default();

            for r in 0..n_runs {
                if r % 2 == 0 {
                    let cg0 = sys::cpu_time_sec();
                    let tg = Instant::now();
                    let (g_maps, m) = ctx
                        .bake_mesh_raw_maps_with_metrics(&mesh, &opts, GpuFinishConfig::default())
                        .expect("GPU bake");
                    gpu_runs.push(tg.elapsed().as_secs_f64() * 1000.0);
                    gpu_procs.push(sys::cpu_time_sec() - cg0);
                    last_metrics = m;
                    last_gpu = Some(g_maps);

                    let cc0 = sys::cpu_time_sec();
                    let tc = Instant::now();
                    let c_maps = bake_mesh_raw_maps(&mesh, &opts).expect("CPU bake");
                    cpu_runs.push(tc.elapsed().as_secs_f64() * 1000.0);
                    cpu_procs.push(sys::cpu_time_sec() - cc0);
                    last_cpu = Some(c_maps);
                } else {
                    let cc0 = sys::cpu_time_sec();
                    let tc = Instant::now();
                    let c_maps = bake_mesh_raw_maps(&mesh, &opts).expect("CPU bake");
                    cpu_runs.push(tc.elapsed().as_secs_f64() * 1000.0);
                    cpu_procs.push(sys::cpu_time_sec() - cc0);
                    last_cpu = Some(c_maps);

                    let cg0 = sys::cpu_time_sec();
                    let tg = Instant::now();
                    let (g_maps, m) = ctx
                        .bake_mesh_raw_maps_with_metrics(&mesh, &opts, GpuFinishConfig::default())
                        .expect("GPU bake");
                    gpu_runs.push(tg.elapsed().as_secs_f64() * 1000.0);
                    gpu_procs.push(sys::cpu_time_sec() - cg0);
                    last_metrics = m;
                    last_gpu = Some(g_maps);
                }
            }

            let g_maps = last_gpu.unwrap();
            let c_maps = last_cpu.unwrap();
            let psnr_a = psnr_u8(&c_maps.albedo_rgb, &g_maps.albedo_rgb);
            let psnr_n = psnr_u8(&c_maps.normal_rgb, &g_maps.normal_rgb);
            let psnr_o = psnr_u8(&c_maps.orm_rgb, &g_maps.orm_rgb);

            if let Some(ref d) = save_dir {
                if (*name == "bare_metal" && size == 1024)
                    || (*name == "wood_with_coat" && size == 4096)
                {
                    let s = size as usize;
                    let step = (s / 512).max(1);
                    let panel = s / step;
                    let side = panel * 2;
                    let mut quad = vec![0u8; side * side * 3];
                    // 2x2 quad: TL=CPU albedo, TR=GPU albedo, BL=Albedo diff x12, BR=ORM diff x12.
                    for py in 0..panel {
                        let y = py * step;
                        for px in 0..panel {
                            let x = px * step;
                            let si = (y * s + x) * 3;
                            let d0 = (py * side + px) * 3;
                            let d1 = (py * side + panel + px) * 3;
                            let d2 = ((panel + py) * side + px) * 3;
                            let d3 = ((panel + py) * side + panel + px) * 3;
                            quad[d0..d0 + 3].copy_from_slice(&c_maps.albedo_rgb[si..si + 3]);
                            quad[d1..d1 + 3].copy_from_slice(&g_maps.albedo_rgb[si..si + 3]);
                            let adr = (c_maps.albedo_rgb[si] as i32 - g_maps.albedo_rgb[si] as i32).abs();
                            let adg = (c_maps.albedo_rgb[si + 1] as i32 - g_maps.albedo_rgb[si + 1] as i32).abs();
                            let adb = (c_maps.albedo_rgb[si + 2] as i32 - g_maps.albedo_rgb[si + 2] as i32).abs();
                            quad[d2..d2 + 3].copy_from_slice(&[
                                (adr * 12).min(255) as u8,
                                (adg * 12).min(255) as u8,
                                (adb * 12).min(255) as u8,
                            ]);
                            let odr = (c_maps.orm_rgb[si] as i32 - g_maps.orm_rgb[si] as i32).abs();
                            let odg = (c_maps.orm_rgb[si + 1] as i32 - g_maps.orm_rgb[si + 1] as i32).abs();
                            let odb = (c_maps.orm_rgb[si + 2] as i32 - g_maps.orm_rgb[si + 2] as i32).abs();
                            quad[d3..d3 + 3].copy_from_slice(&[
                                (odr * 12).min(255) as u8,
                                (odg * 12).min(255) as u8,
                                (odb * 12).min(255) as u8,
                            ]);
                        }
                    }
                    if let Ok(png) = reze_tex::png_enc::encode_rgb8_png(side as u32, &quad) {
                        let _ = std::fs::write(d.join(format!("{name}_{size}_cpu_gpu_diff.png")), png);
                    }
                }
            }

            let cpu_med = median(cpu_runs);
            let gpu_med = median(gpu_runs);
            let cpu_p_med = median(cpu_procs);
            let gpu_p_med = median(gpu_procs);
            let speedup = cpu_med / gpu_med.max(0.001);
            let cpu_speedup = cpu_p_med / gpu_p_med.max(0.0001);
            let vram_mib = last_metrics.peak_resident_vram_bytes as f64 / (1024.0 * 1024.0);
            let out_bytes = g_maps.albedo_rgb.len() + g_maps.normal_rgb.len() + g_maps.orm_rgb.len();

            println!(
                "{:<20} {:>6} {:>7} {:>9.2} {:>8.1}ms {:>8.1}ms {:>7.2}x {:>8.3}s {:>8.3}s {:>7.2}x {:>7.2}dB {:>7.2}dB {:>7.2}dB  (n={n_runs}; prep={:.0} up={:.0} gpu+rb={:.0} peak_mem={:.0}MiB out={}B)",
                name,
                size,
                last_metrics.tile_count,
                vram_mib,
                cpu_med,
                gpu_med,
                speedup,
                cpu_p_med,
                gpu_p_med,
                cpu_speedup,
                psnr_a,
                psnr_n,
                psnr_o,
                last_metrics.prep_ms,
                last_metrics.upload_ms,
                last_metrics.gpu_tiles_ms + last_metrics.readback_ms,
                sys::peak_ws_mib(),
                out_bytes,
            );
            let _ = std::io::stdout().flush();

            if last_metrics.peak_resident_vram_bytes >= MAX_RESIDENT_VRAM_BYTES
                || psnr_a < 40.0
                || psnr_n < 40.0
                || psnr_o < 40.0
            {
                any_fail = true;
            }
        }
    }

    let _ = std::fs::remove_dir_all(&scan_dir);
    assert!(!any_fail, "one or more bench rows exceeded VRAM cap or dropped below 40 dB");
}
