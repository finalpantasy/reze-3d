use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AlphaMode {
    Opaque,
    Mask { cutoff: f32 },
    Blend,
}

impl Default for AlphaMode {
    fn default() -> Self {
        AlphaMode::Opaque
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ClearcoatDef {
    pub factor: f32,
    pub roughness: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialDef {
    pub id: String,
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    #[serde(default)]
    pub emissive: [f32; 3],
    #[serde(default)]
    pub alpha_mode: AlphaMode,
    #[serde(default)]
    pub clearcoat: Option<ClearcoatDef>,
    #[serde(default)]
    pub double_sided: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported: Option<crate::ImportedMaterial>,
}

impl Default for MaterialDef {
    fn default() -> Self {
        Self {
            id: "default".to_string(),
            base_color: [0.8, 0.8, 0.8, 1.0],
            metallic: 0.0,
            roughness: 0.5,
            emissive: [0.0, 0.0, 0.0],
            alpha_mode: AlphaMode::Opaque,
            clearcoat: None,
            double_sided: false,
            texture_id: None,
            imported: None,
        }
    }
}

/// On the JSON wire, missing or null leaves either nullable field unchanged.
/// Set it with the existing value format, or send `{"$op":"clear"}` to remove it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MaterialPatch {
    pub base_color: Option<[f32; 4]>,
    pub metallic: Option<f32>,
    pub roughness: Option<f32>,
    pub emissive: Option<[f32; 3]>,
    pub alpha_mode: Option<AlphaMode>,
    #[serde(default, with = "nullable_patch")]
    pub clearcoat: Option<Option<ClearcoatDef>>,
    pub double_sided: Option<bool>,
    #[serde(default, with = "nullable_patch")]
    pub texture_id: Option<Option<String>>,
}

// JSON null was already written for untouched fields in saved operation logs.
// It must never acquire a destructive meaning. Preserve non-text formats too.
mod nullable_patch {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    enum Marker {
        #[serde(rename = "$op")]
        Op(Action),
    }

    #[derive(Serialize, Deserialize)]
    enum Action {
        #[serde(rename = "clear")]
        Clear,
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Present<T> {
        // Try the old payload first, including clearcoats with unknown metadata.
        Set(T),
        Clear(Marker),
    }

    pub(super) fn serialize<T: Serialize, S: Serializer>(
        field: &Option<Option<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() && matches!(field, Some(None)) {
            Marker::Op(Action::Clear).serialize(serializer)
        } else {
            field.serialize(serializer)
        }
    }

    pub(super) fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        if !deserializer.is_human_readable() {
            return Option::<Option<T>>::deserialize(deserializer);
        }
        Ok(
            Option::<Present<T>>::deserialize(deserializer)?.map(|value| match value {
                Present::Set(value) => Some(value),
                Present::Clear(Marker::Op(Action::Clear)) => None,
            }),
        )
    }
}

fn default_tex_size() -> u32 {
    256
}
fn default_tex_seed() -> u64 {
    1
}
fn default_metal_color() -> [f32; 3] {
    [0.72, 0.74, 0.78]
}
fn default_paint_color() -> [f32; 3] {
    [0.68, 0.70, 0.66]
}
fn default_rubber_color() -> [f32; 3] {
    [0.06, 0.06, 0.07]
}
fn default_ti_color() -> [f32; 3] {
    [0.52, 0.55, 0.60]
}
fn default_bronze_color() -> [f32; 3] {
    [0.56, 0.42, 0.24]
}
fn default_patina_color() -> [f32; 3] {
    [0.24, 0.52, 0.44]
}
fn default_fabric_color() -> [f32; 3] {
    [0.88, 0.84, 0.74]
}
fn default_panel_grid() -> [u32; 2] {
    [4, 4]
}
fn default_rivet_spacing() -> u32 {
    16
}
fn default_tread_ribs() -> u32 {
    24
}
fn default_tread_depth() -> f32 {
    0.6
}
fn default_sidewall_rings() -> u32 {
    3
}
fn default_threads_per_tile() -> u32 {
    24
}
fn default_wear() -> f32 {
    0.25
}
fn default_patina() -> f32 {
    0.35
}
fn default_glass_color() -> [f32; 3] {
    [0.42, 0.66, 0.78]
}
fn default_glass_roughness() -> f32 {
    0.12
}
fn default_lens_color() -> [f32; 3] {
    [0.98, 0.94, 0.82]
}
fn default_rib_freq() -> u32 {
    12
}
fn default_hole_grid() -> [u32; 2] {
    [8, 8]
}
fn default_upholstery_color() -> [f32; 3] {
    [0.20, 0.19, 0.18]
}
fn default_stitch_grid() -> [u32; 2] {
    [4, 4]
}
fn default_spoke_count() -> u32 {
    8
}
fn default_radial_brush() -> f32 {
    0.75
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextureFormat {
    #[default]
    Png,
    Ktx2Uastc,
    Ktx2Etc1s,
    Ktx2Bc7,
    Ktx2Rgba8,
}

fn default_decal_angle() -> f32 {
    45.0
}
fn default_stripe_width() -> f32 {
    0.08
}
fn default_warning_yellow() -> [f32; 3] {
    [0.95, 0.72, 0.08]
}
fn default_warning_black() -> [f32; 3] {
    [0.08, 0.08, 0.08]
}
fn default_plate_color() -> [f32; 3] {
    [0.18, 0.20, 0.22]
}
fn default_text_color() -> [f32; 3] {
    [0.92, 0.92, 0.90]
}
fn default_rivet_count() -> u32 {
    8
}
fn default_rivet_radius_px() -> f32 {
    2.5
}
fn default_rivet_margin() -> f32 {
    0.06
}
fn default_stencil_color() -> [f32; 3] {
    [0.92, 0.92, 0.88]
}
fn default_weather_edge_wear() -> f32 {
    0.35
}
fn default_weather_cavity_ao() -> f32 {
    0.5
}
fn default_weather_height_dust() -> f32 {
    0.3
}
fn default_mud_color() -> [f32; 3] {
    [0.34, 0.28, 0.21]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DecalSpec {
    WarningStripes {
        #[serde(default = "default_decal_angle")]
        angle_deg: f32,
        #[serde(default = "default_stripe_width")]
        stripe_width: f32,
        #[serde(default = "default_warning_yellow")]
        color_a: [f32; 3],
        #[serde(default = "default_warning_black")]
        color_b: [f32; 3],
        #[serde(default)]
        region: Option<[f32; 4]>,
    },
    SerialPlate {
        code: String,
        #[serde(default = "default_plate_color")]
        plate_color: [f32; 3],
        #[serde(default = "default_text_color")]
        text_color: [f32; 3],
        #[serde(default)]
        region: Option<[f32; 4]>,
    },
    RivetRow {
        #[serde(default = "default_rivet_count")]
        count: u32,
        #[serde(default = "default_rivet_radius_px")]
        radius_px: f32,
        #[serde(default = "default_rivet_margin")]
        margin: f32,
    },
    StencilLabel {
        text: String,
        #[serde(default = "default_stencil_color")]
        color: [f32; 3],
        #[serde(default)]
        region: Option<[f32; 4]>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatheringSpec {
    #[serde(default = "default_weather_edge_wear")]
    pub edge_wear: f32,
    #[serde(default = "default_weather_cavity_ao")]
    pub cavity_ao: f32,
    #[serde(default = "default_weather_height_dust")]
    pub height_dust: f32,
    #[serde(default = "default_mud_color")]
    pub mud_color: [f32; 3],
    #[serde(default)]
    pub ground_y: f32,
    #[serde(default = "default_tex_seed")]
    pub seed: u64,
}

impl Default for WeatheringSpec {
    fn default() -> Self {
        Self {
            edge_wear: default_weather_edge_wear(),
            cavity_ao: default_weather_cavity_ao(),
            height_dust: default_weather_height_dust(),
            mud_color: default_mud_color(),
            ground_y: 0.0,
            seed: default_tex_seed(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfacePattern {
    Brick,
    Planks,
    Wood,
    Stone,
    Concrete,
    Checker,
    Plaster,
    RoofTile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardKind { Leaf, Hair, Feather }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TextureRecipe {
    CardAtlas { card_kind:CardKind, tiles:u32, base_color:[f32;3], #[serde(default = "default_tex_seed")] seed:u64 },
    BrushedMetal {
        #[serde(default = "default_metal_color")]
        base_color: [f32; 3],
        #[serde(default)]
        roughness_base: Option<f32>,
        #[serde(default)]
        streak_strength: Option<f32>,
        #[serde(default)]
        radial: bool,
        #[serde(default)]
        normal_strength: Option<f32>,
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    WeatheredPaint {
        #[serde(default = "default_paint_color")]
        base_color: [f32; 3],
        #[serde(default = "default_panel_grid")]
        panel_grid: [u32; 2],
        #[serde(default = "default_rivet_spacing")]
        rivet_spacing: u32,
        #[serde(default = "default_wear")]
        edge_wear: f32,
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    MoldedRubber {
        #[serde(default = "default_rubber_color")]
        base_color: [f32; 3],
        #[serde(default = "default_tread_ribs")]
        tread_ribs: u32,
        #[serde(default = "default_tread_depth")]
        tread_depth: f32,
        #[serde(default = "default_sidewall_rings")]
        sidewall_rings: u32,
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    AnodizedTitanium {
        #[serde(default = "default_ti_color")]
        base_color: [f32; 3],
        #[serde(default)]
        metallic: Option<f32>,
        #[serde(default)]
        roughness_base: Option<f32>,
        #[serde(default)]
        radial: bool,
        #[serde(default)]
        normal_strength: Option<f32>,
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    CastBronzePatina {
        #[serde(default = "default_bronze_color")]
        base_color: [f32; 3],
        #[serde(default = "default_patina_color")]
        patina_color: [f32; 3],
        #[serde(default = "default_patina")]
        patina_amount: f32,
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    DiamondPlate {
        #[serde(default = "default_metal_color")]
        base_color: [f32; 3],
        #[serde(default = "default_panel_grid")]
        tile_grid: [u32; 2],
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    WovenFabric {
        #[serde(default = "default_fabric_color")]
        base_color: [f32; 3],
        #[serde(default = "default_threads_per_tile")]
        threads_per_tile: u32,
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    TintedGlass {
        #[serde(default = "default_glass_color")]
        base_color: [f32; 3],
        #[serde(default = "default_glass_roughness")]
        roughness_base: f32,
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    EmissiveLens {
        #[serde(default = "default_lens_color")]
        base_color: [f32; 3],
        #[serde(default = "default_rib_freq")]
        rib_freq: u32,
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    PerforatedHeatShield {
        #[serde(default = "default_metal_color")]
        base_color: [f32; 3],
        #[serde(default = "default_hole_grid")]
        hole_grid: [u32; 2],
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    InteriorUpholstery {
        #[serde(default = "default_upholstery_color")]
        base_color: [f32; 3],
        #[serde(default = "default_stitch_grid")]
        stitch_grid: [u32; 2],
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    MachinedRim {
        #[serde(default = "default_metal_color")]
        base_color: [f32; 3],
        #[serde(default = "default_spoke_count")]
        spoke_count: u32,
        #[serde(default = "default_radial_brush")]
        radial_brush: f32,
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    /// Building surface. `scale` is the metres one repeat covers (default 1).
    Surface {
        pattern: SurfacePattern,
        #[serde(default)]
        color_a: Option<[f32; 3]>,
        #[serde(default)]
        color_b: Option<[f32; 3]>,
        #[serde(default)]
        scale: Option<f32>,
        #[serde(default)]
        normal_strength: Option<f32>,
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    /// A named material from `reze_tex::mat`. `repeat` is the metres one tile covers.
    Mat {
        name: String,
        #[serde(default)]
        colors: Vec<[f32; 3]>,
        repeat: f32,
        #[serde(default)]
        rough: Option<f32>,
        #[serde(default)]
        metal: Option<f32>,
        /// Picture file, for the "image" material.
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        emissive_strength: Option<f32>,
        /// How deep the relief of a scan is, 1 as scanned.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relief: Option<f32>,
        #[serde(default = "default_tex_seed")]
        seed: u64,
    },
    /// A tiled base with layers and marks, baked onto one unwrapped mesh.
    Finish {
        base: Box<TextureRecipe>,
        /// Physical tile length for a base without its own scale, in metres.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repeat_m: Option<f32>,
        #[serde(default)]
        layers: Vec<crate::finish::Layer>,
        #[serde(default)]
        marks: Vec<crate::finish::Mark>,
    },
    Composite {
        base: Box<TextureRecipe>,
        #[serde(default)]
        decals: Vec<DecalSpec>,
        #[serde(default)]
        weathering: Option<WeatheringSpec>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextureDef {
    pub id: String,
    #[serde(default = "default_tex_size")]
    pub size: u32,
    pub recipe: TextureRecipe,
}

/// A missing value must never read the same as any value that can be written.
fn push_optional(out: &mut Vec<u8>, v: Option<f32>) {
    out.push(u8::from(v.is_some()));
    out.extend_from_slice(&v.unwrap_or(0.0).to_bits().to_le_bytes());
}

impl TextureRecipe {
    /// Metres covered by one tile when projecting a finish onto a mesh.
    /// Recipes written before finishes carried a repeat use the base's scale.
    pub fn tile_repeat_m(&self) -> f32 {
        match self {
            Self::Finish { base, repeat_m, .. } => repeat_m
                .filter(|m| m.is_finite() && *m > 0.0)
                .unwrap_or_else(|| base.tile_repeat_m()),
            Self::Composite { base, .. } => base.tile_repeat_m(),
            Self::Mat { repeat, .. } => repeat.clamp(0.005, 50.0),
            Self::Surface { scale, .. } => scale.unwrap_or(1.0).clamp(0.005, 50.0),
            _ => 1.0,
        }
    }

    pub fn contains_card_atlas(&self)->bool {match self {Self::CardAtlas{..}=>true,Self::Composite{base,..}=>base.contains_card_atlas(),_=>false}}
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        match self {
            TextureRecipe::CardAtlas{card_kind,tiles,base_color,seed}=>{out.push(15);out.push(match card_kind{CardKind::Leaf=>0,CardKind::Hair=>1,CardKind::Feather=>2});out.extend_from_slice(&tiles.to_le_bytes());for c in base_color{out.extend_from_slice(&c.to_bits().to_le_bytes());}out.extend_from_slice(&seed.to_le_bytes());}
            TextureRecipe::BrushedMetal {
                base_color,
                roughness_base,
                streak_strength,
                radial,
                normal_strength,
                seed,
            } => {
                out.push(1);
                for c in base_color {
                    out.extend_from_slice(&c.to_bits().to_le_bytes());
                }
                push_optional(&mut out, *roughness_base);
                push_optional(&mut out, *streak_strength);
                if *radial {
                    out.push(1);
                }
                match normal_strength {
                    None => out.push(0),
                    Some(v) => {
                        out.push(1);
                        out.extend_from_slice(&v.to_bits().to_le_bytes());
                    }
                }
                out.extend_from_slice(&seed.to_le_bytes());
            }
            TextureRecipe::WeatheredPaint {
                base_color,
                panel_grid,
                rivet_spacing,
                edge_wear,
                seed,
            } => {
                out.push(2);
                for c in base_color {
                    out.extend_from_slice(&c.to_bits().to_le_bytes());
                }
                out.extend_from_slice(&panel_grid[0].to_le_bytes());
                out.extend_from_slice(&panel_grid[1].to_le_bytes());
                out.extend_from_slice(&rivet_spacing.to_le_bytes());
                out.extend_from_slice(&edge_wear.to_bits().to_le_bytes());
                out.extend_from_slice(&seed.to_le_bytes());
            }
            TextureRecipe::MoldedRubber {
                base_color,
                tread_ribs,
                tread_depth,
                sidewall_rings,
                seed,
            } => {
                out.push(3);
                for c in base_color {
                    out.extend_from_slice(&c.to_bits().to_le_bytes());
                }
                out.extend_from_slice(&tread_ribs.to_le_bytes());
                out.extend_from_slice(&tread_depth.to_bits().to_le_bytes());
                out.extend_from_slice(&sidewall_rings.to_le_bytes());
                out.extend_from_slice(&seed.to_le_bytes());
            }
            TextureRecipe::AnodizedTitanium {
                base_color,
                metallic,
                roughness_base,
                radial,
                normal_strength,
                seed,
            } => {
                out.push(4);
                for c in base_color {
                    out.extend_from_slice(&c.to_bits().to_le_bytes());
                }
                push_optional(&mut out, *metallic);
                push_optional(&mut out, *roughness_base);
                if *radial {
                    out.push(1);
                }
                match normal_strength {
                    None => out.push(0),
                    Some(v) => {
                        out.push(1);
                        out.extend_from_slice(&v.to_bits().to_le_bytes());
                    }
                }
                out.extend_from_slice(&seed.to_le_bytes());
            }
            TextureRecipe::CastBronzePatina {
                base_color,
                patina_color,
                patina_amount,
                seed,
            } => {
                out.push(5);
                for c in base_color {
                    out.extend_from_slice(&c.to_bits().to_le_bytes());
                }
                for c in patina_color {
                    out.extend_from_slice(&c.to_bits().to_le_bytes());
                }
                out.extend_from_slice(&patina_amount.to_bits().to_le_bytes());
                out.extend_from_slice(&seed.to_le_bytes());
            }
            TextureRecipe::DiamondPlate {
                base_color,
                tile_grid,
                seed,
            } => {
                out.push(6);
                for c in base_color {
                    out.extend_from_slice(&c.to_bits().to_le_bytes());
                }
                out.extend_from_slice(&tile_grid[0].to_le_bytes());
                out.extend_from_slice(&tile_grid[1].to_le_bytes());
                out.extend_from_slice(&seed.to_le_bytes());
            }
            TextureRecipe::WovenFabric {
                base_color,
                threads_per_tile,
                seed,
            } => {
                out.push(7);
                for c in base_color {
                    out.extend_from_slice(&c.to_bits().to_le_bytes());
                }
                out.extend_from_slice(&threads_per_tile.to_le_bytes());
                out.extend_from_slice(&seed.to_le_bytes());
            }
            TextureRecipe::TintedGlass {
                base_color,
                roughness_base,
                seed,
            } => {
                out.push(8);
                for c in base_color {
                    out.extend_from_slice(&c.to_bits().to_le_bytes());
                }
                out.extend_from_slice(&roughness_base.to_bits().to_le_bytes());
                out.extend_from_slice(&seed.to_le_bytes());
            }
            TextureRecipe::EmissiveLens {
                base_color,
                rib_freq,
                seed,
            } => {
                out.push(9);
                for c in base_color {
                    out.extend_from_slice(&c.to_bits().to_le_bytes());
                }
                out.extend_from_slice(&rib_freq.to_le_bytes());
                out.extend_from_slice(&seed.to_le_bytes());
            }
            TextureRecipe::PerforatedHeatShield {
                base_color,
                hole_grid,
                seed,
            } => {
                out.push(10);
                for c in base_color {
                    out.extend_from_slice(&c.to_bits().to_le_bytes());
                }
                out.extend_from_slice(&hole_grid[0].to_le_bytes());
                out.extend_from_slice(&hole_grid[1].to_le_bytes());
                out.extend_from_slice(&seed.to_le_bytes());
            }
            TextureRecipe::InteriorUpholstery {
                base_color,
                stitch_grid,
                seed,
            } => {
                out.push(11);
                for c in base_color {
                    out.extend_from_slice(&c.to_bits().to_le_bytes());
                }
                out.extend_from_slice(&stitch_grid[0].to_le_bytes());
                out.extend_from_slice(&stitch_grid[1].to_le_bytes());
                out.extend_from_slice(&seed.to_le_bytes());
            }
            TextureRecipe::MachinedRim {
                base_color,
                spoke_count,
                radial_brush,
                seed,
            } => {
                out.push(12);
                for c in base_color {
                    out.extend_from_slice(&c.to_bits().to_le_bytes());
                }
                out.extend_from_slice(&spoke_count.to_le_bytes());
                out.extend_from_slice(&radial_brush.to_bits().to_le_bytes());
                out.extend_from_slice(&seed.to_le_bytes());
            }
            TextureRecipe::Surface {
                pattern,
                color_a,
                color_b,
                scale,
                normal_strength,
                seed,
            } => {
                out.push(14);
                out.push(*pattern as u8);
                for color in [color_a, color_b] {
                    out.push(color.is_some() as u8);
                    for c in color.iter().flatten() {
                        out.extend_from_slice(&c.to_bits().to_le_bytes());
                    }
                }
                for v in [scale, normal_strength] {
                    out.push(v.is_some() as u8);
                    if let Some(v) = v {
                        out.extend_from_slice(&v.to_bits().to_le_bytes());
                    }
                }
                out.extend_from_slice(&seed.to_le_bytes());
            }
            TextureRecipe::Mat { .. } => {
                out.push(15);
                // left out when not set, so older looks keep their names
                out.extend_from_slice(format!("{self:?}").replace(", relief: None", "").as_bytes());
            }
            TextureRecipe::Finish { base, repeat_m, layers, marks } => {
                if let Some(m) = repeat_m {
                    out.push(17);
                    out.extend_from_slice(&m.to_bits().to_le_bytes());
                } else {
                    out.push(16);
                }
                out.extend_from_slice(&base.canonical_bytes());
                out.extend_from_slice(format!("{layers:?}{marks:?}").as_bytes());
            }
            TextureRecipe::Composite {
                base,
                decals,
                weathering,
            } => {
                out.push(13);
                let base_bytes = base.canonical_bytes();
                out.extend_from_slice(&(base_bytes.len() as u32).to_le_bytes());
                out.extend_from_slice(&base_bytes);
                out.extend_from_slice(&(decals.len() as u32).to_le_bytes());
                for d in decals {
                    match d {
                        DecalSpec::WarningStripes {
                            angle_deg,
                            stripe_width,
                            color_a,
                            color_b,
                            region,
                        } => {
                            out.push(1);
                            out.extend_from_slice(&angle_deg.to_bits().to_le_bytes());
                            out.extend_from_slice(&stripe_width.to_bits().to_le_bytes());
                            for c in color_a {
                                out.extend_from_slice(&c.to_bits().to_le_bytes());
                            }
                            for c in color_b {
                                out.extend_from_slice(&c.to_bits().to_le_bytes());
                            }
                            match region {
                                None => out.push(0),
                                Some(r) => {
                                    out.push(1);
                                    for v in r {
                                        out.extend_from_slice(&v.to_bits().to_le_bytes());
                                    }
                                }
                            }
                        }
                        DecalSpec::SerialPlate {
                            code,
                            plate_color,
                            text_color,
                            region,
                        } => {
                            out.push(2);
                            out.extend_from_slice(&(code.len() as u32).to_le_bytes());
                            out.extend_from_slice(code.as_bytes());
                            for c in plate_color {
                                out.extend_from_slice(&c.to_bits().to_le_bytes());
                            }
                            for c in text_color {
                                out.extend_from_slice(&c.to_bits().to_le_bytes());
                            }
                            match region {
                                None => out.push(0),
                                Some(r) => {
                                    out.push(1);
                                    for v in r {
                                        out.extend_from_slice(&v.to_bits().to_le_bytes());
                                    }
                                }
                            }
                        }
                        DecalSpec::RivetRow {
                            count,
                            radius_px,
                            margin,
                        } => {
                            out.push(3);
                            out.extend_from_slice(&count.to_le_bytes());
                            out.extend_from_slice(&radius_px.to_bits().to_le_bytes());
                            out.extend_from_slice(&margin.to_bits().to_le_bytes());
                        }
                        DecalSpec::StencilLabel {
                            text,
                            color,
                            region,
                        } => {
                            out.push(4);
                            out.extend_from_slice(&(text.len() as u32).to_le_bytes());
                            out.extend_from_slice(text.as_bytes());
                            for c in color {
                                out.extend_from_slice(&c.to_bits().to_le_bytes());
                            }
                            match region {
                                None => out.push(0),
                                Some(r) => {
                                    out.push(1);
                                    for v in r {
                                        out.extend_from_slice(&v.to_bits().to_le_bytes());
                                    }
                                }
                            }
                        }
                    }
                }
                match weathering {
                    None => out.push(0),
                    Some(w) => {
                        out.push(1);
                        out.extend_from_slice(&w.edge_wear.to_bits().to_le_bytes());
                        out.extend_from_slice(&w.cavity_ao.to_bits().to_le_bytes());
                        out.extend_from_slice(&w.height_dust.to_bits().to_le_bytes());
                        for c in w.mud_color {
                            out.extend_from_slice(&c.to_bits().to_le_bytes());
                        }
                        out.extend_from_slice(&w.ground_y.to_bits().to_le_bytes());
                        out.extend_from_slice(&w.seed.to_le_bytes());
                    }
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TextureStats {
    pub roughness_mean: f32,
    pub roughness_std: f32,
    pub metallic_mid_share: f32,
    pub metal_linear_luminance: f32,
    pub ao_mean: f32,
    pub ao_std: f32,
    pub normal_b_mean: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneratedTextureMaps {
    pub size: u32,
    pub albedo_png: Vec<u8>,
    pub normal_png: Vec<u8>,
    pub orm_png: Vec<u8>,
    pub content_hash: String,
    pub stats: TextureStats,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::value::{Error as DeError, MapDeserializer};
    use serde::de::{IntoDeserializer, Visitor};

    #[test]
    fn finish_scale_is_optional_and_part_of_the_bake_key() {
        use serde_json::json;
        use sha2::{Digest, Sha256};

        let mut look = json!({"kind":"finish","base":{"kind":"woven_fabric"},"layers":[{"kind":"coat","coat":{
            "mask":{"ramp":{"dir":[0,1,0],"from":0.2,"to":0.4}},
            "look":{"kind":"finish","base":{"kind":"woven_fabric"}}
        }}]});
        let parse = |v: &serde_json::Value| serde_json::from_value::<TextureRecipe>(v.clone()).unwrap();
        let old = parse(&look);
        assert_eq!(old.tile_repeat_m(), 1.0);
        assert!(!serde_json::to_string(&old).unwrap().contains("repeat_m"));
        // Recorded before repeat_m was added. Includes a finish inside a mask.
        let key = old.canonical_bytes();
        assert_eq!(format!("{:x}", Sha256::digest(&key)),
            "7a7cc93b829b4601c05ccff8857c5e10b446aff4d9e0085965ed62219d8d72fe");

        look["layers"][0]["coat"]["look"]["repeat_m"] = json!(0.02);
        let coated = parse(&look).canonical_bytes();
        assert_ne!(key, coated);
        look["repeat_m"] = json!(0.2);
        let scaled = parse(&look);
        assert_eq!(scaled.tile_repeat_m(), 0.2);
        assert_ne!(coated, scaled.canonical_bytes());
        assert_eq!(scaled, parse(&serde_json::to_value(&scaled).unwrap()));
    }

    #[derive(Clone, Copy)]
    enum TestVal {
        Str(&'static str),
        U64(u64),
        F32(f32),
        Bool(bool),
    }

    struct TestValDe(TestVal);

    impl<'de> serde::Deserializer<'de> for TestValDe {
        type Error = DeError;

        fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
            match self.0 {
                TestVal::Str(s) => visitor.visit_str(s),
                TestVal::U64(u) => visitor.visit_u64(u),
                TestVal::F32(f) => visitor.visit_f32(f),
                TestVal::Bool(b) => visitor.visit_bool(b),
            }
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
            bytes byte_buf option unit unit_struct newtype_struct seq tuple
            tuple_struct map struct enum identifier ignored_any
        }
    }

    impl<'de> IntoDeserializer<'de, DeError> for TestVal {
        type Deserializer = TestValDe;
        fn into_deserializer(self) -> Self::Deserializer {
            TestValDe(self)
        }
    }

    #[test]
    fn texture_recipe_omitted_normal_strength_defaults_to_none() {
        let de = MapDeserializer::new(
            [
                ("kind", TestVal::Str("brushed_metal")),
                ("seed", TestVal::U64(77)),
            ]
            .into_iter(),
        );
        let brushed = TextureRecipe::deserialize(de).expect("brushed_metal deserialize");
        assert_eq!(
            brushed,
            TextureRecipe::BrushedMetal {
                base_color: [0.72, 0.74, 0.78],
                roughness_base: None,
                streak_strength: None,
                radial: false,
                normal_strength: None,
                seed: 77,
            }
        );

        let de_ti = MapDeserializer::new(
            [
                ("kind", TestVal::Str("anodized_titanium")),
                ("metallic", TestVal::F32(0.9)),
                ("radial", TestVal::Bool(false)),
                ("seed", TestVal::U64(88)),
            ]
            .into_iter(),
        );
        let ti = TextureRecipe::deserialize(de_ti).expect("anodized_titanium deserialize");
        assert_eq!(
            ti,
            TextureRecipe::AnodizedTitanium {
                base_color: [0.52, 0.55, 0.60],
                metallic: Some(0.9),
                roughness_base: None,
                radial: false,
                normal_strength: None,
                seed: 88,
            }
        );
    }

    #[test]
    fn canonical_bytes_distinguishes_none_from_some_neg1() {
        let bm_none = TextureRecipe::BrushedMetal {
            base_color: [0.72, 0.74, 0.78],
            roughness_base: None,
            streak_strength: None,
            radial: false,
            normal_strength: None,
            seed: 77,
        };
        let bm_neg1 = TextureRecipe::BrushedMetal {
            base_color: [0.72, 0.74, 0.78],
            roughness_base: None,
            streak_strength: None,
            radial: false,
            normal_strength: Some(-1.0),
            seed: 77,
        };
        assert_ne!(bm_none.canonical_bytes(), bm_neg1.canonical_bytes());

        let ti_none = TextureRecipe::AnodizedTitanium {
            base_color: [0.52, 0.55, 0.60],
            metallic: Some(0.9),
            roughness_base: None,
            radial: false,
            normal_strength: None,
            seed: 88,
        };
        let ti_neg1 = TextureRecipe::AnodizedTitanium {
            base_color: [0.52, 0.55, 0.60],
            metallic: Some(0.9),
            roughness_base: None,
            radial: false,
            normal_strength: Some(-1.0),
            seed: 88,
        };
        assert_ne!(ti_none.canonical_bytes(), ti_neg1.canonical_bytes());
    }
}
