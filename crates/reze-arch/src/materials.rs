use glam::Vec3;
use rayon::prelude::*;
use reze_tex::{generate_textures, png_enc, recipes, scan};
use reze_types::{GeneratedTextureMaps, MeshData, TextureDef, TextureRecipe};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Once;

/// Architectural PBR material slot constants (5 scanned brick variants + 3 storefront paint
/// variants + trim, iron, roof, glass, interior, striped awning, brass, HVAC steel, asphalt, sidewalk).
pub const MAT_CLADDING_0: u16 = 0; // red_bricks_04 (2.5 m)
pub const MAT_CLADDING_1: u16 = 1; // factory_brick (1.5 m)
pub const MAT_CLADDING_2: u16 = 2; // bricks051 (1.25 m)
pub const MAT_CLADDING_3: u16 = 3; // bricks060 (1.05 m)
pub const MAT_CLADDING_4: u16 = 4; // painted_worn_brick (1.8 m)
pub const MAT_CLADDING: u16 = MAT_CLADDING_0;

pub const MAT_STOREFRONT_0: u16 = 5; // Heritage forest green painted timber
pub const MAT_STOREFRONT_1: u16 = 6; // Deep slate navy painted timber
pub const MAT_STOREFRONT_2: u16 = 7; // Classic oxblood painted timber
pub const MAT_STOREFRONT: u16 = MAT_STOREFRONT_0;

pub const MAT_TRIM: u16 = 8;
pub const MAT_FRAME_METAL: u16 = 9;
pub const MAT_ROOF: u16 = 10;
pub const MAT_GLASS: u16 = 11;
pub const MAT_INTERIOR: u16 = 12;
pub const MAT_AWNING: u16 = 13;
pub const MAT_BRASS: u16 = 14;
pub const MAT_HVAC_METAL: u16 = 15;
pub const MAT_ASPHALT: u16 = 16;
pub const MAT_SIDEWALK: u16 = 17;
pub const MAT_SHIKKUI: u16 = 18; // Clean Kyoto white Japanese lime plaster
pub const MAT_YAKISUGI: u16 = 19; // Dark charred Japanese cedar siding
pub const MAT_CEDAR_DARK: u16 = 20; // Aged dark Japanese sugi/hinoki structural timber
pub const MAT_KAWARA_TILE: u16 = 21; // Smoked silver-charcoal ibushi-kawara clay tile
pub const MAT_SLOT_COUNT: usize = 22;

/// Pick a deterministic cladding material slot and its true physical tile size (meters) from `seed`.
pub fn cladding_for_seed(seed: u64) -> (u16, f32) {
    match seed % 5 {
        0 => (MAT_CLADDING_0, 2.50),
        1 => (MAT_CLADDING_1, 1.50),
        2 => (MAT_CLADDING_2, 1.25),
        3 => (MAT_CLADDING_3, 1.05),
        _ => (MAT_CLADDING_4, 1.80),
    }
}

/// Pick a deterministic storefront timber paint variant from `seed`.
pub fn storefront_for_seed(seed: u64) -> u16 {
    match (seed / 3) % 3 {
        0 => MAT_STOREFRONT_0,
        1 => MAT_STOREFRONT_1,
        _ => MAT_STOREFRONT_2,
    }
}

/// Generated PBR material slot with Albedo, Tangent-Space Normal, and ORM PNG maps.
#[derive(Debug, Clone)]
pub struct ArchMaterialSlot {
    pub slot: u16,
    pub name: &'static str,
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: [f32; 3],
    pub alpha_blend: bool,
    pub used_scan: bool,
    pub maps: Option<GeneratedTextureMaps>,
}

fn proc_mat_def(
    id: &str,
    size: u32,
    name: &str,
    colors: Vec<[f32; 3]>,
    repeat: f32,
    rough: Option<f32>,
    metal: Option<f32>,
    seed: u64,
) -> TextureDef {
    TextureDef {
        id: id.to_string(),
        size,
        recipe: TextureRecipe::Mat {
            name: name.to_string(),
            colors,
            repeat,
            rough,
            metal,
            path: None,
            emissive_strength: None,
            relief: None,
            seed,
        },
    }
}

/// Try loading a real CC0 photo-scanned material from `REZE_SCANS` at its true physical size;
/// fall back cleanly to `reze-tex` procedural material if the scan library is unavailable.
#[allow(clippy::too_many_arguments)]
fn scan_or_proc(
    id: &str,
    size: u32,
    scan_name: &str,
    scan_tint: Option<[f32; 3]>,
    fallback_mat: &str,
    fallback_colors: Vec<[f32; 3]>,
    fallback_repeat: f32,
    rough: Option<f32>,
    metal: Option<f32>,
    seed: u64,
) -> (GeneratedTextureMaps, bool) {
    if let Ok(found) = scan::find(scan_name) {
        let def = TextureDef {
            id: format!("scan_{id}"),
            size,
            recipe: TextureRecipe::Mat {
                name: "scan".to_string(),
                colors: scan_tint.into_iter().collect(),
                repeat: found.side(),
                rough,
                metal,
                path: Some(found.name),
                emissive_strength: None,
                relief: None,
                seed,
            },
        };
        if let Ok(maps) = generate_textures(&def) {
            return (maps, true);
        }
    }
    let def = proc_mat_def(
        id,
        size,
        fallback_mat,
        fallback_colors,
        fallback_repeat,
        rough,
        metal,
        seed,
    );
    (generate_textures(&def).expect("procedural fallback tex"), false)
}

// Keep the long weather gradient while easing it into a periodic boundary.
fn awning_weather(v: f32) -> f32 {
    let base = 1.0 - 0.12 * v;
    let distance = v.min(1.0 - v);
    if distance >= 0.10 {
        return base;
    }
    let t = (distance / 0.10).clamp(0.0, 1.0);
    let blend = t * t * (3.0 - 2.0 * t);
    0.94 + (base - 0.94) * blend
}

fn awning_cloth(size: u32, seed: u64, linen: &str) -> (recipes::RawMaps, bool) {
    if let Ok(found) = scan::find(linen) {
        let base = TextureRecipe::Mat {
            name: "scan".to_string(),
            colors: vec![],
            repeat: found.side(),
            rough: Some(0.84),
            metal: Some(0.0),
            path: Some(linen.to_string()),
            emissive_strength: None,
            relief: None,
            seed,
        };
        if let Ok(raw) = recipes::try_generate_raw_maps(size, &base) {
            return (raw, true);
        }
    }
    let cloth = proc_mat_def(
        "arch_awning_cloth",
        size,
        "cloth",
        vec![[0.78, 0.22, 0.18], [0.56, 0.14, 0.12]],
        0.16,
        Some(0.84),
        Some(0.0),
        seed,
    );
    (recipes::generate_raw_maps(size, &cloth.recipe), false)
}

#[test]
fn damaged_linen_uses_the_same_woven_cloth_as_absent_linen() {
    let dir = std::env::temp_dir().join(format!("reze-awning-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let cloth = dir.join("rough_linen");
    std::fs::create_dir(&cloth).unwrap();
    let path = cloth.to_string_lossy().replace('\\', "/");
    let (fallback, scanned) = awning_cloth(64, 167, &path);
    assert!(!scanned);

    let manifest = json!({"materials":[{"name":"rough_linen","size_m":[1,1],"px":64,"maps":{"color":"source.jpg"}}]});
    std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    let source = cloth.join("source.jpg");
    std::fs::write(&source, b"broken jpeg").unwrap();
    assert!(scan::find(&path).is_ok());
    let (damaged, scanned) = awning_cloth(64, 167, &path);
    assert!(!scanned);
    assert_eq!(damaged.albedo_rgb, fallback.albedo_rgb);
    assert_eq!(damaged.normal_rgb, fallback.normal_rgb);
    assert_eq!(damaged.orm_rgb, fallback.orm_rgb);

    let valid = reze_tex::picture::encode_jpeg(64, 64, &[57, 92, 103].repeat(64 * 64)).unwrap();
    std::fs::write(&source, valid).unwrap();
    assert!(awning_cloth(64, 167, &path).1);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Generate a striped woven canvas awning texture (red & cream vertical stripes over
/// scanned `rough_linen` or `reze-tex` woven cloth normal/ORM relief).
fn generate_striped_awning(size: u32, seed: u64) -> (GeneratedTextureMaps, bool) {
    let (raw, used_scan) = awning_cloth(size, seed, "rough_linen");
    let mut striped_rgb = raw.albedo_rgb.clone();
    let s = size as usize;
    let stripes = 8usize;
    for y in 0..s {
        for x in 0..s {
            let idx = (y * s + x) * 3;
            let stripe_idx = (x * stripes) / s;
            let lum = (raw.albedo_rgb[idx] as f32 * 0.35
                + raw.albedo_rgb[idx + 1] as f32 * 0.45
                + raw.albedo_rgb[idx + 2] as f32 * 0.20)
                / 255.0;
            let weave = (0.88 + (lum - 0.5) * 0.36).clamp(0.76, 1.08);
            let weather = awning_weather(y as f32 / s as f32);
            let base = if stripe_idx % 2 == 0 {
                [0.74f32, 0.16, 0.14]
            } else {
                [0.91f32, 0.87, 0.78]
            };
            for c in 0..3 {
                striped_rgb[idx + c] =
                    (base[c] * weave * weather * 255.0).clamp(0.0, 255.0) as u8;
            }
        }
    }
    let albedo_png = png_enc::encode_rgb8_png(size, &striped_rgb).expect("awning albedo png");
    let normal_png = png_enc::encode_rgb8_png(size, &raw.normal_rgb).expect("awning normal png");
    let orm_png = png_enc::encode_rgb8_png(size, &raw.orm_rgb).expect("awning orm png");
    (
        GeneratedTextureMaps {
            size,
            albedo_png,
            normal_png,
            orm_png,
            content_hash: format!("arch-awning-{size}-{seed}"),
            stats: raw.stats,
        },
        used_scan,
    )
}

/// Resolve `REZE_SCANS` if unset or invalid by walking ancestors of `current_dir()` and
/// `current_exe()` for `scans/manifest.json` or `assets/scans/manifest.json`.
fn resolve_reze_scans_dir() -> Option<PathBuf> {
    let has_manifest = |p: &Path| p.join("manifest.json").is_file();
    if let Some(d) = std::env::var_os("REZE_SCANS") {
        let p = PathBuf::from(d);
        if has_manifest(&p) {
            return Some(p);
        }
    }
    let roots = [std::env::current_dir().ok(), std::env::current_exe().ok()];
    for root in roots.into_iter().flatten() {
        for anc in root.ancestors() {
            for sub in ["scans", "assets/scans"] {
                let cand = anc.join(sub);
                if has_manifest(&cand) {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn ensure_reze_scans_env() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        if let Some(dir) = resolve_reze_scans_dir() {
            std::env::set_var("REZE_SCANS", dir);
        }
    });
}

/// Generate the full 22-slot architectural PBR texture suite in parallel using real CC0 photo
/// scans from `REZE_SCANS` at true scale (with automatic `reze-tex` procedural fallback).
pub fn generate_arch_material_suite(size: u32, seed: u64) -> Vec<ArchMaterialSlot> {
    ensure_reze_scans_env();
    (0..MAT_SLOT_COUNT as u16)
        .into_par_iter()
        .map(|slot| match slot {
            MAT_CLADDING_0 => {
                let (maps, used_scan) = scan_or_proc(
                    "brick0", size, "red_bricks_04", None,
                    "brick", vec![[0.64, 0.27, 0.19], [0.76, 0.72, 0.65]], 1.0, None, Some(0.0), seed + 1,
                );
                ArchMaterialSlot {
                    slot, name: "BrickRed04", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_CLADDING_1 => {
                let (maps, used_scan) = scan_or_proc(
                    "brick1", size, "factory_brick", None,
                    "brick", vec![[0.52, 0.28, 0.21], [0.64, 0.60, 0.54]], 1.0, None, Some(0.0), seed + 2,
                );
                ArchMaterialSlot {
                    slot, name: "BrickFactory", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_CLADDING_2 => {
                let (maps, used_scan) = scan_or_proc(
                    "brick2", size, "bricks051", None,
                    "brick", vec![[0.72, 0.56, 0.42], [0.78, 0.74, 0.67]], 1.0, None, Some(0.0), seed + 3,
                );
                ArchMaterialSlot {
                    slot, name: "BrickBuff051", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_CLADDING_3 => {
                let (maps, used_scan) = scan_or_proc(
                    "brick3", size, "bricks060", None,
                    "brick", vec![[0.48, 0.22, 0.18], [0.68, 0.64, 0.58]], 1.0, None, Some(0.0), seed + 4,
                );
                ArchMaterialSlot {
                    slot, name: "BrickAged060", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_CLADDING_4 => {
                let (maps, used_scan) = scan_or_proc(
                    "brick4", size, "painted_worn_brick", None,
                    "brick", vec![[0.78, 0.72, 0.62], [0.62, 0.56, 0.48]], 1.0, None, Some(0.0), seed + 5,
                );
                ArchMaterialSlot {
                    slot, name: "BrickPaintedWorn", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_STOREFRONT_0 => {
                let (maps, used_scan) = scan_or_proc(
                    "store_green", size, "paintedwood005", Some([0.11, 0.27, 0.20]),
                    "wood", vec![[0.10, 0.25, 0.19], [0.06, 0.16, 0.12]], 0.8, Some(0.46), Some(0.0), seed + 6,
                );
                ArchMaterialSlot {
                    slot, name: "StorefrontGreen", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_STOREFRONT_1 => {
                let (maps, used_scan) = scan_or_proc(
                    "store_navy", size, "paintedwood005", Some([0.15, 0.22, 0.34]),
                    "wood", vec![[0.14, 0.21, 0.32], [0.08, 0.13, 0.20]], 0.8, Some(0.46), Some(0.0), seed + 7,
                );
                ArchMaterialSlot {
                    slot, name: "StorefrontNavy", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_STOREFRONT_2 => {
                let (maps, used_scan) = scan_or_proc(
                    "store_oxblood", size, "paintedwood005", Some([0.38, 0.14, 0.15]),
                    "wood", vec![[0.36, 0.13, 0.14], [0.22, 0.08, 0.09]], 0.8, Some(0.46), Some(0.0), seed + 8,
                );
                ArchMaterialSlot {
                    slot, name: "StorefrontOxblood", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_TRIM => {
                let (maps, used_scan) = scan_or_proc(
                    "trim", size, "concrete043a", Some([0.92, 0.88, 0.80]),
                    "concrete", vec![[0.86, 0.82, 0.74], [0.64, 0.60, 0.53]], 1.0, Some(0.76), Some(0.0), seed + 9,
                );
                ArchMaterialSlot {
                    slot, name: "LimestoneTrim", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_FRAME_METAL => {
                let (maps, used_scan) = scan_or_proc(
                    "iron", size, "metal046b", Some([0.16, 0.17, 0.19]),
                    "cast_iron", vec![[0.16, 0.17, 0.19], [0.09, 0.10, 0.11]], 0.4, Some(0.40), Some(0.84), seed + 10,
                );
                ArchMaterialSlot {
                    slot, name: "WroughtIronMetal", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_ROOF => {
                let (maps, used_scan) = scan_or_proc(
                    "roof", size, "roof_slates_03", None,
                    "concrete", vec![[0.26, 0.27, 0.30], [0.16, 0.17, 0.19]], 1.2, Some(0.84), Some(0.02), seed + 11,
                );
                ArchMaterialSlot {
                    slot, name: "SlateRoofing", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_GLASS => ArchMaterialSlot {
                slot,
                name: "ReflectiveTintedGlass",
                base_color: [0.34, 0.48, 0.55, 0.36],
                metallic: 0.18,
                roughness: 0.05,
                emissive: [0.0; 3],
                alpha_blend: true,
                used_scan: false,
                maps: None,
            },
            MAT_INTERIOR => {
                let (maps, used_scan) = scan_or_proc(
                    "interior", size, "white_plaster_02", Some([0.88, 0.82, 0.69]),
                    "plaster", vec![[0.85, 0.78, 0.65], [0.66, 0.59, 0.47]], 1.0, Some(0.90), Some(0.0), seed + 12,
                );
                ArchMaterialSlot {
                    slot, name: "WarmPlasterInterior", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.14, 0.11, 0.06], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_AWNING => {
                let (maps, used_scan) = generate_striped_awning(size, seed + 13);
                ArchMaterialSlot {
                    slot, name: "StripedCanvasAwning", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_BRASS => {
                let (maps, used_scan) = scan_or_proc(
                    "brass", size, "metal009", Some([0.86, 0.68, 0.26]),
                    "brushed_steel", vec![[0.84, 0.66, 0.24], [0.64, 0.48, 0.16]], 0.3, Some(0.26), Some(0.92), seed + 14,
                );
                ArchMaterialSlot {
                    slot, name: "BrushedBrassHardware", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_HVAC_METAL => {
                let (maps, used_scan) = scan_or_proc(
                    "hvac", size, "metal009", Some([0.66, 0.69, 0.72]),
                    "galvanized", vec![[0.64, 0.67, 0.70], [0.45, 0.48, 0.52]], 0.5, Some(0.42), Some(0.78), seed + 15,
                );
                ArchMaterialSlot {
                    slot, name: "GalvanizedSteelMetal", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_ASPHALT => {
                let (maps, used_scan) = scan_or_proc(
                    "asphalt", size, "asphalt012", None,
                    "asphalt", vec![[0.20, 0.20, 0.22], [0.36, 0.35, 0.34]], 1.0, Some(0.90), Some(0.0), seed + 16,
                );
                ArchMaterialSlot {
                    slot, name: "ScannedAsphaltRoad", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_SIDEWALK => {
                let (maps, used_scan) = scan_or_proc(
                    "sidewalk", size, "concrete_pavers", None,
                    "concrete", vec![[0.68, 0.66, 0.62], [0.46, 0.44, 0.41]], 1.2, Some(0.84), Some(0.0), seed + 17,
                );
                ArchMaterialSlot {
                    slot: MAT_SIDEWALK, name: "ScannedConcretePavers", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_SHIKKUI => {
                let (maps, used_scan) = scan_or_proc(
                    "shikkui", size, "paintedplaster017", Some([0.96, 0.95, 0.92]),
                    "plaster", vec![[0.95, 0.94, 0.91], [0.88, 0.86, 0.82]], 1.5, Some(0.88), Some(0.0), seed + 18,
                );
                ArchMaterialSlot {
                    slot, name: "ShikkuiWhitePlaster", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_YAKISUGI => {
                let (maps, used_scan) = scan_or_proc(
                    "yakisugi", size, "woodsiding007", Some([0.16, 0.13, 0.10]),
                    "wood", vec![[0.15, 0.12, 0.10], [0.09, 0.07, 0.06]], 1.2, Some(0.76), Some(0.0), seed + 19,
                );
                ArchMaterialSlot {
                    slot, name: "YakisugiCharredCedar", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            MAT_CEDAR_DARK => {
                let (maps, used_scan) = scan_or_proc(
                    "cedar_dark", size, "wood062", Some([0.25, 0.17, 0.11]),
                    "wood", vec![[0.24, 0.16, 0.10], [0.15, 0.10, 0.06]], 1.0, Some(0.62), Some(0.0), seed + 20,
                );
                ArchMaterialSlot {
                    slot, name: "AgedJapaneseCedar", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
            _ => {
                let (maps, used_scan) = scan_or_proc(
                    "kawara_tile", size, "roof_slates_03", Some([0.26, 0.28, 0.31]),
                    "concrete", vec![[0.24, 0.26, 0.29], [0.16, 0.17, 0.20]], 1.0, Some(0.46), Some(0.08), seed + 21,
                );
                ArchMaterialSlot {
                    slot: MAT_KAWARA_TILE, name: "IbushiKawaraClayTile", base_color: [1.0; 4], metallic: 1.0, roughness: 1.0,
                    emissive: [0.0; 3], alpha_blend: false, used_scan, maps: Some(maps),
                }
            }
        })
        .collect()
}

/// Encode a `MeshData` + generated `ArchMaterialSlot` PBR texture suite into a self-contained
/// glTF 2.0 binary (`.glb`) with embedded Albedo, Normal, and ORM PNG textures.
pub fn encode_textured_glb(name: &str, md: &MeshData, suite: &[ArchMaterialSlot]) -> Vec<u8> {
    let mut bin: Vec<u8> = Vec::new();

    let pos_offset = bin.len();
    let (mut min_p, mut max_p) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for p in &md.positions {
        for k in 0..3 {
            min_p[k] = min_p[k].min(p[k]);
            max_p[k] = max_p[k].max(p[k]);
            bin.extend_from_slice(&p[k].to_le_bytes());
        }
    }
    let pos_len = bin.len() - pos_offset;

    let nrm_offset = bin.len();
    for n in &md.normals {
        for &c in n {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let nrm_len = bin.len() - nrm_offset;

    let uv_offset = bin.len();
    for uv in &md.uvs {
        for &c in uv {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let uv_len = bin.len() - uv_offset;

    // Compute per-vertex unit glTF 2.0 TANGENT (VEC4: [tx, ty, tz, handedness])
    let n_verts = md.positions.len();
    let mut tan1 = vec![Vec3::ZERO; n_verts];
    let mut tan2 = vec![Vec3::ZERO; n_verts];
    for &[i0, i1, i2] in &md.indices {
        let (a, b, c) = (i0 as usize, i1 as usize, i2 as usize);
        if a >= n_verts || b >= n_verts || c >= n_verts {
            continue;
        }
        let p0 = Vec3::from(md.positions[a]);
        let p1 = Vec3::from(md.positions[b]);
        let p2 = Vec3::from(md.positions[c]);
        let uv0 = md.uvs.get(a).copied().unwrap_or([0.0, 0.0]);
        let uv1 = md.uvs.get(b).copied().unwrap_or([0.0, 0.0]);
        let uv2 = md.uvs.get(c).copied().unwrap_or([0.0, 0.0]);
        let dp1 = p1 - p0;
        let dp2 = p2 - p0;
        let du1 = uv1[0] - uv0[0];
        let dv1 = uv1[1] - uv0[1];
        let du2 = uv2[0] - uv0[0];
        let dv2 = uv2[1] - uv0[1];
        let det = du1 * dv2 - du2 * dv1;
        if det.abs() > 1e-8 {
            let inv = 1.0 / det;
            let t = (dp1 * dv2 - dp2 * dv1) * inv;
            let bt = (dp2 * du1 - dp1 * du2) * inv;
            tan1[a] += t;
            tan1[b] += t;
            tan1[c] += t;
            tan2[a] += bt;
            tan2[b] += bt;
            tan2[c] += bt;
        }
    }
    let tan_offset = bin.len();
    for i in 0..n_verts {
        let mut n = Vec3::from(md.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]))
            .normalize_or_zero();
        if n.length_squared() < 0.25 {
            n = Vec3::Y;
        }
        let mut t = (tan1[i] - n * n.dot(tan1[i])).normalize_or_zero();
        if t.length_squared() < 0.25 {
            let up = if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
            t = up.cross(n).normalize();
        }
        let w = if n.cross(t).dot(tan2[i]) < 0.0 {
            -1.0f32
        } else {
            1.0f32
        };
        for c in [t.x, t.y, t.z, w] {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let tan_len = bin.len() - tan_offset;

    let mut buffer_views = vec![
        json!({ "buffer": 0, "byteOffset": pos_offset, "byteLength": pos_len, "target": 34962 }),
        json!({ "buffer": 0, "byteOffset": nrm_offset, "byteLength": nrm_len, "target": 34962 }),
        json!({ "buffer": 0, "byteOffset": uv_offset,  "byteLength": uv_len,  "target": 34962 }),
        json!({ "buffer": 0, "byteOffset": tan_offset, "byteLength": tan_len, "target": 34962 }),
    ];
    let mut accessors = vec![
        json!({ "bufferView": 0, "componentType": 5126, "count": md.positions.len(), "type": "VEC3", "min": min_p, "max": max_p }),
        json!({ "bufferView": 1, "componentType": 5126, "count": md.normals.len(),   "type": "VEC3" }),
        json!({ "bufferView": 2, "componentType": 5126, "count": md.uvs.len(),       "type": "VEC2" }),
        json!({ "bufferView": 3, "componentType": 5126, "count": n_verts,            "type": "VEC4" }),
    ];

    let mut slot_tris: Vec<Vec<u32>> = vec![Vec::new(); MAT_SLOT_COUNT];
    for (ti, tri) in md.indices.iter().enumerate() {
        let slot = md.mat_slots.get(ti).copied().unwrap_or(0) as usize;
        let bucket = slot.min(MAT_SLOT_COUNT - 1);
        slot_tris[bucket].extend_from_slice(tri);
    }

    let mut images = Vec::new();
    let mut textures = Vec::new();
    let mut materials = Vec::new();
    let mut primitives = Vec::new();

    for (slot_idx, idxs) in slot_tris.iter().enumerate() {
        if idxs.is_empty() {
            continue;
        }
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let idx_offset = bin.len();
        for &idx in idxs {
            bin.extend_from_slice(&idx.to_le_bytes());
        }
        let idx_len = bin.len() - idx_offset;
        let bv_idx = buffer_views.len();
        let acc_idx = accessors.len();
        buffer_views.push(
            json!({ "buffer": 0, "byteOffset": idx_offset, "byteLength": idx_len, "target": 34963 }),
        );
        accessors.push(
            json!({ "bufferView": bv_idx, "componentType": 5125, "count": idxs.len(), "type": "SCALAR" }),
        );

        let mat_spec = suite
            .iter()
            .find(|m| m.slot as usize == slot_idx)
            .unwrap_or(&suite[0]);

        let mut pbr = json!({
            "baseColorFactor": mat_spec.base_color,
            "metallicFactor": mat_spec.metallic,
            "roughnessFactor": mat_spec.roughness
        });
        let mut mat_json = json!({
            "name": mat_spec.name,
            "pbrMetallicRoughness": pbr
        });

        if let Some(maps) = &mat_spec.maps {
            let mut push_png = |png_bytes: &[u8]| -> usize {
                while bin.len() % 4 != 0 {
                    bin.push(0);
                }
                let off = bin.len();
                bin.extend_from_slice(png_bytes);
                let len = bin.len() - off;
                let bv = buffer_views.len();
                buffer_views.push(json!({ "buffer": 0, "byteOffset": off, "byteLength": len }));
                let img = images.len();
                images.push(json!({ "bufferView": bv, "mimeType": "image/png" }));
                let tex = textures.len();
                textures.push(json!({ "sampler": 0, "source": img }));
                tex
            };
            let tex_albedo = push_png(&maps.albedo_png);
            let tex_normal = push_png(&maps.normal_png);
            let tex_orm = push_png(&maps.orm_png);

            pbr["baseColorTexture"] = json!({ "index": tex_albedo });
            pbr["metallicRoughnessTexture"] = json!({ "index": tex_orm });
            mat_json["pbrMetallicRoughness"] = pbr;
            mat_json["normalTexture"] = json!({ "index": tex_normal, "scale": 1.0 });
            mat_json["occlusionTexture"] = json!({ "index": tex_orm, "strength": 0.85 });
        }

        if mat_spec.alpha_blend {
            mat_json["alphaMode"] = json!("BLEND");
        }
        if mat_spec.emissive.iter().any(|&v| v > 0.0) {
            mat_json["emissiveFactor"] = json!(mat_spec.emissive);
        }

        let mat_id = materials.len();
        materials.push(mat_json);

        primitives.push(json!({
            "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2, "TANGENT": 3 },
            "indices": acc_idx,
            "material": mat_id,
            "mode": 4
        }));
    }

    while bin.len() % 4 != 0 {
        bin.push(0);
    }

    let gltf = json!({
        "asset": { "version": "2.0", "generator": "reze-arch" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": name, "mesh": 0 }],
        "samplers": [{ "magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497 }],
        "images": images,
        "textures": textures,
        "materials": materials,
        "meshes": [{
            "name": name,
            "primitives": primitives
        }],
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": buffer_views,
        "accessors": accessors
    });

    let mut json_bytes = serde_json::to_vec(&gltf).expect("gltf json");
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }
    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut bytes = Vec::with_capacity(total_len);
    bytes.extend_from_slice(&0x4654_6C67u32.to_le_bytes());
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&(total_len as u32).to_le_bytes());
    bytes.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
    bytes.extend_from_slice(&json_bytes);
    bytes.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&0x004E_4942u32.to_le_bytes());
    bytes.extend_from_slice(&bin);
    bytes
}

#[cfg(test)]
mod awning_weather_tests {
    use super::*;
    use crate::block::{generate_main_street_block, KitAssetKind};
    use reze_tex::picture::Picture;

    fn row_difference(p: &Picture, a: usize, b: usize) -> f64 {
        let mut sum = 0u64;
        for x in 0..p.w {
            let aa = p.rgba[a * p.w + x];
            let bb = p.rgba[b * p.w + x];
            sum += (0..3).map(|c| aa[c].abs_diff(bb[c]) as u64).sum::<u64>();
        }
        sum as f64 / (p.w * 3) as f64
    }

    #[test]
    fn striped_awning_adds_no_weather_jump_to_repeat_boundary() {
        let (maps, scan) = generate_striped_awning(512, 7);
        let p = Picture::decode(&maps.albedo_png, "generated awning").unwrap();
        assert_eq!((p.w, p.h), (512, 512));
        // The underlying weave can itself have a phase discontinuity. Compare
        // the generated edge against that same weave with neutral weathering,
        // not a false assumption that the input texture is perfectly periodic.
        if !scan {
            let recipe = proc_mat_def(
                "arch_awning_cloth", 512, "cloth",
                vec![[0.78, 0.22, 0.18], [0.56, 0.14, 0.12]],
                0.16, Some(0.84), Some(0.0), 7,
            ).recipe;
            let raw = recipes::generate_raw_maps(512, &recipe);
            let neutral_edge = |y: usize, x: usize, c: usize| -> u8 {
                let idx = (y * 512 + x) * 3;
                let lum = (raw.albedo_rgb[idx] as f32 * 0.35
                    + raw.albedo_rgb[idx + 1] as f32 * 0.45
                    + raw.albedo_rgb[idx + 2] as f32 * 0.20) / 255.0;
                let weave = (0.88 + (lum - 0.5) * 0.36).clamp(0.76, 1.08);
                let color = if ((x * 8) / 512) % 2 == 0 {
                    [0.74f32, 0.16, 0.14]
                } else {
                    [0.91f32, 0.87, 0.78]
                };
                (color[c] * weave * 0.94 * 255.0).clamp(0.0, 255.0) as u8
            };
            let mut neutral_sum = 0u64;
            for x in 0..512 {
                for c in 0..3 {
                    neutral_sum += neutral_edge(0, x, c).abs_diff(neutral_edge(511, x, c)) as u64;
                }
            }
            let neutral = neutral_sum as f64 / (512.0 * 3.0);
            let seam = row_difference(&p, 0, 511);
            eprintln!("awning 512 repeat edge: actual={seam:.5}, neutral weave={neutral:.5}");
            assert!((seam - neutral).abs() <= 0.1,
                "weather gradient adds a repeat jump: {seam} vs {neutral}");
        }
    }

    #[test]
    fn weather_field_is_periodic_and_preserves_interior() {
        assert_eq!(awning_weather(0.0).to_bits(), awning_weather(1.0).to_bits());
        let samples: Vec<_> = (0..4096).map(|y| {
            let v = y as f32 / 4096.0;
            let value = awning_weather(v);
            if v.min(1.0 - v) >= 0.10 {
                assert_eq!(value.to_bits(), (1.0f32 - 0.12 * v).to_bits());
            }
            value
        }).collect();
        assert!((samples[0] - samples[4095]).abs() < 0.000002);
        let mean = samples.iter().map(|&v| v as f64).sum::<f64>() / 4096.0;
        assert!((mean - 0.94).abs() < 0.00001);
        let lo = samples.iter().copied().fold(f32::MAX, f32::min);
        let hi = samples.iter().copied().fold(f32::MIN, f32::max);
        assert!(lo >= 0.88 && hi <= 1.0 && hi - lo > 0.095);
    }

    #[test]
    fn actual_awning_kit_crosses_the_v_repeat_boundary() {
        let block = generate_main_street_block(1, 7).unwrap();
        let kit = &block.kit_meshes.iter()
            .find(|(kind, _)| *kind == KitAssetKind::AwningKit)
            .unwrap().1;
        let max_span = kit.indices.iter().zip(&kit.mat_slots)
            .filter(|(_, slot)| **slot == MAT_AWNING)
            .map(|(tri, _)| {
                let v = tri.map(|i| kit.uvs[i as usize][1]);
                v.into_iter().fold(f32::MIN, f32::max)
                    - v.into_iter().fold(f32::MAX, f32::min)
            }).fold(0.0f32, f32::max);
        eprintln!("actual awning canvas maximum V triangle span {max_span:.6}");
        assert!(max_span > 1.0, "fixture must cross a repeat boundary on actual canvas geometry");
    }
}
