pub mod bake;
pub mod pages;
pub mod composite;
pub mod decals;
pub mod glyphs;
pub mod noise;
pub mod png_enc;
pub mod recipes;
pub mod relief;
pub mod tiles;
mod surface;
mod cards;
mod body;
mod finish;
mod hidden;
mod image_blend;
pub mod mask;
mod memory;
pub mod mat;
mod mat_build;
mod mat_metal;
mod mat_soft;
pub mod mat_vehicle;
pub mod picture;
mod lattice;
mod water;
pub mod scan;
pub mod vfx;

pub use finish::pigments;
pub use memory::{fit_resident_budget, fit_texture_budget, set_texture_size, small_pictures, texture_memory, SheetFootprint};
pub use reze_text::fonts_mark;
pub use bake::{bake_mesh_content_hash, bake_mesh_raw_maps, bake_mesh_textures, MeshBakeOptions};
pub use finish::painted_metal;
pub use finish::repaint::{paint_shape, PaintCache};
use reze_types::{GeneratedTextureMaps, RezeError, RezeResult, TextureDef};
use reze_types::spent::{on, Work};
use sha2::{Digest, Sha256};

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Largest opt-in edge for generated maps. Automatic sizes stay smaller.
pub const MAX_TEXTURE_SIZE: u32 = 8192;

pub fn valid_texture_size(size: u32) -> bool {
    size.is_power_of_two() && (64..=MAX_TEXTURE_SIZE).contains(&size)
}

/// Round a normalized channel to the nearest byte, including half steps.
#[inline]
fn to_u8(v: f32) -> u8 {
    // The cast saturates. Just below the first half step adding 0.5 can
    // round up to 1.0 before the cast, so handle that bin first.
    let x = v * 255.0;
    if x < 0.5 { 0 } else { (x + 0.5) as u8 }
}

/// The scans that drive worn paint: a leak, streaks, dust and two kinds of scratch.
pub const WORN_SCANS: [&str; 5] = ["leaking006", "leaking012a", "surfaceimperfections015", "scratches003", "scratches005"];

/// Why worn paint goes without its scans, if the library lacks one of them.
pub fn worn_scans_missing() -> Option<String> {
    WORN_SCANS.iter().find_map(|name| {
        let map = if *name == "leaking012a" { "rough" } else { "mask" };
        let found = scan::map_path(name, map).and_then(|p| std::fs::File::open(p).map_err(|e| reze_types::RezeError::texture(e.to_string())));
        found.err().map(|e| format!("{name}: {e}"))
    })
}

/// A picture read directly, or the one scan map read by a picture mask.
/// Complete scan materials have a separate key in `scan::hash_files`.
enum PictureFile<'a> {
    Path(&'a str),
    /// A picture laid over a surface, reduced by the area each texel covers.
    Tile(&'a str),
    Map(&'a str, &'a str),
}

fn mask_files<'a>(mask: &'a reze_types::mask::Mask, out: &mut Vec<PictureFile<'a>>) {
    use reze_types::mask::Mask::*;
    match mask {
        Picture { scan, map, .. } => out.push(PictureFile::Map(scan, map)),
        Spots { of, .. } | Chips { of, .. } | Not(of) | Times(_, of) => mask_files(of, out),
        Any(parts) | Both(parts) => parts.iter().for_each(|part| mask_files(part, out)),
        _ => {}
    }
}

fn pictures(recipe: &reze_types::TextureRecipe) -> Vec<PictureFile<'_>> {
    use reze_types::TextureRecipe as R;
    match recipe {
        R::Mat { name, .. } if name == "scan" || name.starts_with("decal_") || name.starts_with("relief_") => Vec::new(),
        R::Mat { name, path, .. } => path.as_deref().into_iter().map(|p| if name == "image" { PictureFile::Tile(p) } else { PictureFile::Path(p) }).collect(),
        R::Finish { base, layers, marks, .. } => {
            let mut all = pictures(base);
            for coat in layers.iter().filter_map(|layer| layer.coat.as_ref()) {
                mask_files(&coat.mask, &mut all);
                if let Some(look) = &coat.look {
                    all.extend(pictures(look));
                }
            }
            all.extend(marks.iter().filter_map(|m| m.image.as_deref()).map(PictureFile::Path));
            all
        }
        R::Composite { base, .. } => pictures(base),
        _ => Vec::new(),
    }
}

/// True when the maps depend on files that may change, so a save has to hold the maps themselves.
pub fn uses_pictures(recipe: &reze_types::TextureRecipe) -> bool {
    reads_images(recipe)
}

/// A small output may still decode several large sources, including scans
/// in coats whose base is entirely procedural.
pub fn reads_images(recipe: &reze_types::TextureRecipe) -> bool {
    scan::has_scan(recipe) || finish::has_worn(recipe) || !pictures(recipe).is_empty()
}

// Keep the original relief and hashes at the standard tile resolution.
const WOVEN_REFERENCE_SIZE: u32 = 1024;

// Saved bakes retain their old images and hashes across engine versions.
// Distinguish new woven normals even when the weave is inside a masked coat.
fn hash_woven_relief(h: &mut Sha256, size: u32, recipe: &reze_types::TextureRecipe) {
    use reze_types::TextureRecipe as R;
    fn woven(recipe: &R) -> bool {
        match recipe {
            R::WovenFabric { .. } => true,
            R::Composite { base, .. } => woven(base),
            R::Finish { base, layers, .. } => {
                woven(base) || layers.iter().filter_map(|l| l.coat.as_ref()?.look.as_deref()).any(woven)
            }
            _ => false,
        }
    }
    if size != WOVEN_REFERENCE_SIZE && woven(recipe) {
        h.update(b"woven-relief-v2");
    }
}

/// Adds what is in the picture files now. A recipe without pictures keeps its old hash. A file
/// that can not be read is an error: maps made without it must not get a name that looks good.
pub(crate) fn hash_pictures(recipe: &reze_types::TextureRecipe, h: &mut Sha256) -> RezeResult<()> {
    // Earlier UV tiles could cache a fallback color after a decode failure.
    if recipes::uv_image::source(recipe).is_some() {
        h.update(b"uv-picture-2");
    }
    if let Some(name) = scan::name_of(recipe) {
        scan::hash_files(name, h)?;
    }
    if finish::has_worn(recipe) && worn_scans_missing().is_none() {
        // Older reductions lost the last row or column on odd-sized scans.
        h.update(b"worn-scan-area-v1");
        for name in WORN_SCANS {
            scan::hash_files(name, h)?;
        }
    }
    for picture in pictures(recipe) {
        match picture {
            PictureFile::Path(path) | PictureFile::Tile(path) => {
                // Area-filtered tiles never share a key with older center-sampled maps.
                h.update([if matches!(picture, PictureFile::Tile(_)) { 4 } else { 1 }]);
                h.update(file_digest(std::path::Path::new(path)).map_err(|e| {
                    RezeError::texture(format!("picture '{path}': {e} (use a PNG or JPEG file)"))
                })?);
            }
            PictureFile::Map(scan, map) => {
                let path = scan::map_path(scan, map)?;
                h.update([3]);
                h.update(file_digest(&path).map_err(|e| {
                    RezeError::texture(format!("picture mask '{scan}' map '{map}': {e}"))
                })?);
            }
        }
    }
    Ok(())
}

/// SHA-256 of a file, read once in a build.
pub(crate) fn file_digest(path: &std::path::Path) -> std::io::Result<[u8; 32]> {
    reze_files::used(path);
    reze_files::digest(path)
}

/// Adds every file the maps of `recipe` are made from: its pictures, and the scans of the look itself
/// and of each coat laid on it. [`recipe_content_hash`] leaves out the scans of coats, so maps kept
/// from one run to the next need this as well.
pub fn hash_sources(recipe: &reze_types::TextureRecipe, h: &mut Sha256) -> RezeResult<()> {
    use reze_types::TextureRecipe as R;
    hash_pictures(recipe, h)?;
    let mut below = recipe;
    while let R::Composite { base, .. } | R::Finish { base, .. } = below {
        if let R::Finish { layers, .. } = below {
            for look in layers.iter().filter_map(|l| l.coat.as_ref()?.look.as_deref()) {
                h.update([2]);
                hash_sources(look, h)?;
            }
        }
        below = base;
    }
    Ok(())
}

pub fn recipe_content_hash(def: &TextureDef) -> RezeResult<String> {
    let mut hasher = Sha256::new();
    hasher.update(def.size.to_le_bytes());
    // Share plain pictures by file contents. Preserve projection, opacity
    // and every other setting. Other recipes can depend on the filename.
    use reze_types::TextureRecipe::Mat;
    if matches!(&def.recipe, Mat { name, path: Some(_), .. }
        if matches!(name.as_str(), "image" | "image_uv" | "image_blend" | "image_uv_blend"))
    {
        let mut recipe = def.recipe.clone();
        if let Mat { path, .. } = &mut recipe {
            *path = None;
        }
        hasher.update(recipe.canonical_bytes());
    } else {
        hasher.update(def.recipe.canonical_bytes());
    }
    // Track the original path even when another source provided the maps.
    hash_pictures(&def.recipe, &mut hasher)?;
    hash_woven_relief(&mut hasher, def.size, &def.recipe);
    Ok(format!("{:x}", hasher.finalize()))
}


/// Base color, normal and occlusion/roughness/metal pictures, packed side by side.
fn encode_maps(size: u32, raw: recipes::RawMaps, grain: bool) -> RezeResult<[Vec<u8>; 3]> {
    let color = if grain { png_enc::encode_grain } else { png_enc::encode_rgb8_png };
    // Give each worker ownership of its source. With one worker, release
    // the two data maps before compressing a potentially detailed albedo.
    let encode = |rgb: Vec<u8>| png_enc::encode_rgb8_png(size, &rgb);
    let ((normal, orm), albedo) = rayon::join(
        || rayon::join(|| encode(raw.normal_rgb), || encode(raw.orm_rgb)),
        || color(size, &raw.albedo_rgb),
    );
    Ok([albedo?, normal?, orm?])
}

pub fn generate_textures(def: &TextureDef) -> RezeResult<GeneratedTextureMaps> {
    generate_with_fits(def, None)
}

/// As `generate_textures`, with an optional source group to reuse fitted
/// planes. Cache keys and all checks still refer to this definition.
pub fn generate_with_fits(def: &TextureDef, fits: Option<&scan::Fits>) -> RezeResult<GeneratedTextureMaps> {
    if !valid_texture_size(def.size) {
        return Err(RezeError::texture(format!(
            "texture '{}' size {} must be a power of two in [64, {MAX_TEXTURE_SIZE}]",
            def.id, def.size
        )));
    }
    scan::check(&def.recipe)?;
    let content_hash = recipe_content_hash(def)?;
    if let reze_types::TextureRecipe::Mat { name, path, rough, metal, .. } = &def.recipe {
        if matches!(name.as_str(), "image_blend" | "image_uv_blend") {
            return image_blend::generate(
                def.size, path.as_deref().unwrap_or(""), name == "image_uv_blend",
                *rough, *metal, with_extensions(content_hash, &def.recipe),
            );
        }
    }
    if let Some(tile) = recipes::uv_image::source(&def.recipe) {
        let mut raw = on(Work::Maps, || tile.load(def.size))?;
        let stats = std::mem::take(&mut raw.stats);
        let [albedo_png, normal_png, orm_png] = on(Work::Encode, || encode_maps(def.size, raw, false))?;
        return Ok(GeneratedTextureMaps {
            size: def.size, albedo_png, normal_png, orm_png,
            content_hash: with_extensions(content_hash, &def.recipe),
            stats,
        });
    }
    if let reze_types::TextureRecipe::CardAtlas{card_kind,tiles,base_color,seed}=&def.recipe{
        if !matches!(*tiles,1|2|4)||def.size / *tiles < 64 || base_color.iter().any(|v|!v.is_finite()||!(0.0..=1.0).contains(v)){return Err(RezeError::texture("card atlas requires 1/2/4 tiles per side, >=64 pixels per tile, finite RGB in [0,1]"));}
        let (rgba,raw)=cards::generate(def.size,*card_kind,*tiles,*base_color,*seed);
        let (albedo,(normal,orm))=rayon::join(||png_enc::encode_rgba8_png(def.size,&rgba),||rayon::join(||png_enc::encode_rgb8_png(def.size,&raw.normal_rgb),||png_enc::encode_rgb8_png(def.size,&raw.orm_rgb)));
        return Ok(GeneratedTextureMaps{size:def.size,albedo_png:albedo?,normal_png:normal?,orm_png:orm?,content_hash,stats:raw.stats});
    }
    if def.recipe.contains_card_atlas(){return Err(RezeError::texture("card atlas cannot be a composite base: RGB-only composite loses alpha"));}
    let raw = on(Work::Maps, || {
        if let Some(group) = fits.filter(|_| scan::is_scan(&def.recipe)) {
            let mut base = &def.recipe;
            while let reze_types::TextureRecipe::Finish { base: inside, .. } = base { base = inside; }
            group.prime(&def.id, base);
            scan::maps_with(def.size, base, Some(group))
        } else {
            match &def.recipe {
                reze_types::TextureRecipe::Mat { name, .. } if mat_vehicle::steeper(plain(name)) > 1.0 => {
                    Ok(finish::mat_maps_steep(def.size, &def.recipe, mat_vehicle::steeper(plain(name))))
                }
                recipe => recipes::try_generate_raw_maps(def.size, recipe),
            }
        }
    })?;
    let stats = raw.stats.clone();
    let [albedo_png, normal_png, orm_png] = on(Work::Encode, || {
        if scan::is_scan(&def.recipe) {
            scan::encode(def.size, &def.recipe, &raw)
        } else {
            // Only procedural grain stores grey albedo for a material to tint.
            // Bakes can carry colored wear, lettering or decals.
            let grain = matches!(&def.recipe,
                reze_types::TextureRecipe::Mat { name, path: None, .. } if name.starts_with("tint_"));
            encode_maps(def.size, raw, grain)
        }
    })?;

    Ok(GeneratedTextureMaps {
        size: def.size,
        albedo_png,
        normal_png,
        orm_png,
        content_hash: with_extensions(content_hash, &def.recipe),
        stats,
    })
}

/// The material behind a grey set's name.
fn plain(name: &str) -> &str {
    name.strip_prefix("tint_").unwrap_or(name)
}

/// The extensions of a look that layers were baked onto: those maps hold the relief at its true
/// depth in the base layer, so nothing scales or moves it.
fn baked_extensions(all: String) -> String {
    all.split(';').filter(|p| !p.starts_with("coat_normal=") && !p.starts_with("normal_scale=")).collect::<Vec<_>>().join(";")
}

/// `hash;key=value;...`: the exporter turns the pairs into glTF material extensions.
pub fn with_extensions(hash: String, recipe: &reze_types::TextureRecipe) -> String {
    use reze_types::TextureRecipe as R;
    let extra = match recipe {
        R::Mat { name, emissive_strength, .. } => match emissive_strength {
            // a lamp of one color: the exporter writes it as numbers, without pictures
            Some(s) if name == "paint" => format!("emissive_strength={s};lamp=1"),
            Some(s) => format!("emissive_strength={s}"),
            None if name.starts_with("dyed_") => baked_extensions(mat::extensions(&name[5..]).to_string()),
            None => match name.strip_prefix("tint_") {
                // plain paint keeps its own flat colour: only gloss and relief are pictures
                Some("paint") => "tint=1;flat=1".to_string(),
                Some(inner) if mat_vehicle::flat(inner) => format!("tint=1;flat=1;{}", mat::extensions(inner)),
                Some(inner) => format!("tint=1;{}", mat::extensions(inner)),
                None => mat::extensions(name).to_string(),
            },
        },
        R::Finish { base, .. } => return baked_extensions(with_extensions(hash, base)),
        _ => String::new(),
    };
    if extra.is_empty() {
        hash
    } else {
        format!("{hash};{extra}")
    }
}

#[derive(Debug, Default, Clone)]
pub struct TextureCache {
    by_hash: HashMap<String, Arc<GeneratedTextureMaps>>,
    /// Made ahead of the command that asks for them; the first use counts as made, not found.
    prepared: HashSet<String>,
}

// A file can change between lookup, baking and admission. A late result
// must never be cached under the new file's key and shared with its copies.
// Material extension pairs follow the recipe hash, separated by semicolons.
fn matches_recipe_key(maps: &GeneratedTextureMaps, key: &str) -> bool {
    maps.content_hash.split(';').next() == Some(key)
}

impl TextureCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get_or_generate(&mut self, def: &TextureDef) -> RezeResult<Arc<GeneratedTextureMaps>> {
        let (maps, _) = self.get_or_generate_tracked(def)?;
        Ok(maps)
    }

    pub fn get_or_generate_tracked(
        &mut self,
        def: &TextureDef,
    ) -> RezeResult<(Arc<GeneratedTextureMaps>, bool)> {
        let key = recipe_content_hash(def)?;
        if let Some(cached) = self.by_hash.get(&key) {
            return Ok((cached.clone(), !self.prepared.remove(&key)));
        }
        let maps = Arc::new(generate_textures(def)?);
        if matches_recipe_key(&maps, &key) {
            self.by_hash.insert(key, maps.clone());
        }
        Ok((maps, false))
    }

    pub fn add_prepared(&mut self, def: &TextureDef, maps: GeneratedTextureMaps) {
        let Ok(key) = recipe_content_hash(def) else { return };
        if matches_recipe_key(&maps, &key) && !self.by_hash.contains_key(&key) {
            self.by_hash.insert(key.clone(), Arc::new(maps));
            self.prepared.insert(key);
        }
    }

    pub fn len(&self) -> usize {
        self.by_hash.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_hash.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reze_types::TextureRecipe;

    #[test]
    fn only_projected_image_files_move_off_the_old_sampling_key() {
        use serde_json::json;
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let mut old = Sha256::new();
        old.update([1]);
        old.update(file_digest(&path).unwrap());
        let old = old.finalize();
        let key = |spec| {
            let mut h = Sha256::new();
            hash_pictures(&serde_json::from_value(spec).unwrap(), &mut h).unwrap();
            h.finalize()
        };
        let tile = json!({"kind": "mat", "name": "image", "path": path, "repeat": 1.0});
        let paint = json!({"kind": "mat", "name": "paint", "repeat": 1.0});
        let coat = json!({"kind": "coat", "coat": {"mask": "all", "look": tile}});
        let mark = json!({"image": path, "size_m": 0.1});
        assert_ne!(key(tile.clone()), old);
        assert_eq!(key(json!({"kind": "finish", "base": paint, "layers": [coat]})), key(tile));
        assert_eq!(key(json!({"kind": "finish", "base": paint, "marks": [mark]})), old);
    }

    #[test]
    fn byte_conversion_matches_round_at_every_half_step_and_saturates() {
        let old = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        for i in 0..=255 {
            let v = (i as f32 + 0.5) / 255.0;
            for x in [v.next_down().next_down(), v.next_down(), v, v.next_up(), v.next_up().next_up()] {
                assert_eq!(to_u8(x), old(x), "{x}");
            }
        }
        for x in [f32::NAN, f32::NEG_INFINITY, -1.0, -0.0, 0.0, 1.0, 2.0, f32::MAX, f32::INFINITY] {
            assert_eq!(to_u8(x), old(x), "{x}");
        }
    }

    pub(super) fn all_recipes() -> Vec<(&'static str, TextureRecipe)> {
        vec![
            (
                "brushed_metal",
                TextureRecipe::BrushedMetal {
                    base_color: [0.74, 0.76, 0.80],
                    roughness_base: None,
                    streak_strength: None,
                    radial: false,
                    normal_strength: None,
                    seed: 1,
                },
            ),
            (
                "weathered_paint",
                TextureRecipe::WeatheredPaint {
                    base_color: [0.68, 0.70, 0.66],
                    panel_grid: [4, 4],
                    rivet_spacing: 16,
                    edge_wear: 0.35,
                    seed: 2,
                },
            ),
            (
                "molded_rubber",
                TextureRecipe::MoldedRubber {
                    base_color: [0.06, 0.06, 0.07],
                    tread_ribs: 24,
                    tread_depth: 0.6,
                    sidewall_rings: 3,
                    seed: 3,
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
                    seed: 4,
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
                    seed: 5,
                },
            ),
            (
                "cast_bronze_patina",
                TextureRecipe::CastBronzePatina {
                    base_color: [0.56, 0.42, 0.24],
                    patina_color: [0.24, 0.52, 0.44],
                    patina_amount: 0.35,
                    seed: 6,
                },
            ),
            (
                "diamond_plate",
                TextureRecipe::DiamondPlate {
                    base_color: [0.72, 0.74, 0.78],
                    tile_grid: [4, 4],
                    seed: 7,
                },
            ),
            (
                "woven_fabric",
                TextureRecipe::WovenFabric {
                    base_color: [0.88, 0.84, 0.74],
                    threads_per_tile: 24,
                    seed: 8,
                },
            ),
            (
                "brushed_metal_radial",
                TextureRecipe::BrushedMetal {
                    base_color: [0.82, 0.72, 0.48],
                    roughness_base: Some(0.24),
                    streak_strength: Some(0.7),
                    radial: true,
                    normal_strength: None,
                    seed: 9,
                },
            ),
            (
                "anodized_titanium_radial",
                TextureRecipe::AnodizedTitanium {
                    base_color: [0.16, 0.18, 0.22],
                    metallic: Some(0.30),
                    roughness_base: Some(0.34),
                    radial: true,
                    normal_strength: None,
                    seed: 10,
                },
            ),
            (
                "tinted_glass",
                TextureRecipe::TintedGlass {
                    base_color: [0.42, 0.66, 0.78],
                    roughness_base: 0.12,
                    seed: 11,
                },
            ),
            (
                "emissive_lens",
                TextureRecipe::EmissiveLens {
                    base_color: [0.98, 0.94, 0.82],
                    rib_freq: 12,
                    seed: 12,
                },
            ),
            (
                "perforated_heat_shield",
                TextureRecipe::PerforatedHeatShield {
                    base_color: [0.82, 0.84, 0.88],
                    hole_grid: [8, 8],
                    seed: 13,
                },
            ),
            (
                "interior_upholstery",
                TextureRecipe::InteriorUpholstery {
                    base_color: [0.22, 0.19, 0.17],
                    stitch_grid: [4, 4],
                    seed: 14,
                },
            ),
            (
                "machined_rim",
                TextureRecipe::MachinedRim {
                    base_color: [0.78, 0.80, 0.84],
                    spoke_count: 8,
                    radial_brush: 0.75,
                    seed: 15,
                },
            ),
        ]
    }

    #[test]
    fn rejects_invalid_sizes() {
        for bad in [0, 32, 100, 300, 8191, 8193, 16384] {
            let def = TextureDef {
                id: "bad".into(),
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
            assert!(generate_textures(&def).is_err(), "size {bad} must fail");
        }
    }

    #[test]
    fn all_recipes_pbrcheck_compliant_and_deterministic() {
        let mut cache = TextureCache::new();
        for (name, recipe) in all_recipes() {
            let def = TextureDef {
                id: name.into(),
                size: 128,
                recipe,
            };
            let (m1, hit1) = cache.get_or_generate_tracked(&def).expect(name);
            assert!(!hit1);
            let (m2, hit2) = cache.get_or_generate_tracked(&def).expect(name);
            assert!(hit2);
            let fresh = generate_textures(&def).expect(name);

            assert_eq!(m1.albedo_png, fresh.albedo_png, "{name} albedo determinism");
            assert_eq!(m1.normal_png, fresh.normal_png, "{name} normal determinism");
            assert_eq!(m1.orm_png, fresh.orm_png, "{name} orm determinism");
            assert_eq!(m1.content_hash, m2.content_hash);

            let st = &m1.stats;
            assert!(
                st.roughness_std >= 0.06,
                "{name} roughness_std {} < 0.06",
                st.roughness_std
            );
            assert!(
                st.metallic_mid_share <= 0.08,
                "{name} metallic_mid_share {} > 0.08",
                st.metallic_mid_share
            );
            assert!(
                st.ao_mean >= 0.80 && st.ao_mean <= 0.96,
                "{name} ao_mean {} out of [0.80, 0.96]",
                st.ao_mean
            );
            assert!(st.ao_std >= 0.025, "{name} ao_std {} < 0.025", st.ao_std);
            assert!(
                st.normal_b_mean >= 0.70,
                "{name} normal_b_mean {} < 0.70",
                st.normal_b_mean
            );
            // Verify PNG decodes cleanly and R/G normal channels are balanced in [0.40, 0.60]
            let dec = png::Decoder::new(std::io::Cursor::new(&m1.normal_png));
            let mut reader = dec.read_info().expect("normal png header");
            let mut buf = vec![0u8; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut buf).expect("normal png frame");
            assert_eq!((info.width, info.height), (128, 128));
            let px_cnt = (info.width * info.height) as f64;
            let (mut r_sum, mut g_sum) = (0.0f64, 0.0f64);
            for chunk in buf[..info.buffer_size()].chunks_exact(3) {
                r_sum += chunk[0] as f64 / 255.0;
                g_sum += chunk[1] as f64 / 255.0;
            }
            let r_mean = r_sum / px_cnt;
            let g_mean = g_sum / px_cnt;
            assert!(
                (0.40..=0.60).contains(&r_mean) && (0.40..=0.60).contains(&g_mean),
                "{name} normal R/G mean ({r_mean:.3}, {g_mean:.3}) out of [0.40, 0.60]"
            );
            if st.metal_linear_luminance > 0.0 {
                assert!(
                    st.metal_linear_luminance >= 0.20,
                    "{name} metal_linear_luminance {} < 0.20",
                    st.metal_linear_luminance
                );
            }
        }
    }
}
