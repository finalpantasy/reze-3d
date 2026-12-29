use serde::{Deserialize, Serialize};

use crate::ArchError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BuildingArchetype {
    Storefront,
    BrickWarehouse,
    IndustrialDepot,
    MidriseOffice,
    Townhouse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoofStyle {
    FlatParapet,
    SteppedParapet,
    GabledPitched,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BayKind {
    StorefrontWindow,
    RecessedEntryDoor,
    UpperWindow,
    LoadingBayDoor,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildingSpec {
    pub archetype: BuildingArchetype,
    pub width_m: f32,
    pub depth_m: f32,
    pub floors: usize,
    pub ground_floor_h: f32,
    pub upper_floor_h: f32,
    pub bay_width_m: f32,
    pub parapet_h: f32,
    pub roof_style: RoofStyle,
    pub has_awning: bool,
    pub has_fire_escape: bool,
    pub has_loading_dock: bool,
    pub seed: u64,
}

impl BuildingSpec {
    pub fn preset(archetype: BuildingArchetype, seed: u64) -> Self {
        match archetype {
            BuildingArchetype::Storefront => Self {
                archetype,
                width_m: 12.0,
                depth_m: 10.0,
                floors: 3,
                ground_floor_h: 4.2,
                upper_floor_h: 3.3,
                bay_width_m: 3.0,
                parapet_h: 0.9,
                roof_style: RoofStyle::SteppedParapet,
                has_awning: true,
                has_fire_escape: true,
                has_loading_dock: false,
                seed,
            },
            BuildingArchetype::BrickWarehouse => Self {
                archetype,
                width_m: 18.0,
                depth_m: 14.0,
                floors: 3,
                ground_floor_h: 4.5,
                upper_floor_h: 3.8,
                bay_width_m: 3.6,
                parapet_h: 0.75,
                roof_style: RoofStyle::FlatParapet,
                has_awning: false,
                has_fire_escape: true,
                has_loading_dock: true,
                seed,
            },
            BuildingArchetype::IndustrialDepot => Self {
                archetype,
                width_m: 16.0,
                depth_m: 12.0,
                floors: 2,
                ground_floor_h: 5.0,
                upper_floor_h: 3.5,
                bay_width_m: 4.0,
                parapet_h: 0.5,
                roof_style: RoofStyle::GabledPitched,
                has_awning: false,
                has_fire_escape: false,
                has_loading_dock: true,
                seed,
            },
            BuildingArchetype::MidriseOffice => Self {
                archetype,
                width_m: 16.0,
                depth_m: 14.0,
                floors: 5,
                ground_floor_h: 4.6,
                upper_floor_h: 3.5,
                bay_width_m: 3.2,
                parapet_h: 1.1,
                roof_style: RoofStyle::FlatParapet,
                has_awning: false,
                has_fire_escape: false,
                has_loading_dock: false,
                seed,
            },
            BuildingArchetype::Townhouse => Self {
                archetype,
                width_m: 7.5,
                depth_m: 11.0,
                floors: 3,
                ground_floor_h: 3.4,
                upper_floor_h: 3.0,
                bay_width_m: 2.5,
                parapet_h: 0.45,
                roof_style: RoofStyle::GabledPitched,
                has_awning: false,
                has_fire_escape: false,
                has_loading_dock: false,
                seed,
            },
        }
    }

    pub fn total_wall_height(&self) -> f32 {
        if self.floors == 0 {
            0.0
        } else {
            self.ground_floor_h + (self.floors - 1) as f32 * self.upper_floor_h
        }
    }
}

/// One rhythmic facade bay produced by CGA horizontal subdivision.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct FacadeBay {
    pub x_min: f32,
    pub x_max: f32,
    pub y_min: f32,
    pub y_max: f32,
    pub kind: BayKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FloorPlan {
    pub floor_index: usize,
    pub y_bottom: f32,
    pub y_top: f32,
    pub front_bays: Vec<FacadeBay>,
}

/// Complete CGA-derived architectural layout for one building.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildingPlan {
    pub spec: BuildingSpec,
    pub floors: Vec<FloorPlan>,
    pub wall_top_y: f32,
    pub roof_peak_y: f32,
    pub hvac_positions: Vec<[f32; 3]>,
    pub vent_positions: Vec<[f32; 3]>,
}

// Keep the legacy 3 m and taller facade geometry byte-for-byte.
const MIN_GROUND_FLOOR_H: f32 = 2.4;

#[derive(Clone, Copy)]
pub(crate) struct CompactStorefront {
    pub door_head: f32,
    pub transom: f32,
    pub sign_bottom: f32,
    pub sign_top: f32,
}

/// Fit a short storefront around the fixed-size door hardware. The fascia
/// and display stock are decorative, so they can be compacted instead.
pub(crate) fn compact_storefront(spec: &BuildingSpec) -> Option<CompactStorefront> {
    let h = spec.ground_floor_h;
    if spec.archetype != BuildingArchetype::Storefront || !(MIN_GROUND_FLOOR_H..3.0).contains(&h) {
        return None;
    }
    let door_head = 2.24f32.max(h - 0.84);
    let sign_bottom = (h - 0.82).max(door_head + 0.01);
    let sign_top = (h - 0.18).max(sign_bottom + 0.15).min(h);
    Some(CompactStorefront {
        door_head,
        transom: (door_head - 0.44).max(0.13 + 1.95).min(door_head - 0.22),
        sign_bottom,
        sign_top,
    })
}

/// Derive a deterministic CGA architectural shape-grammar plan from `spec`.
pub fn derive_building_plan(spec: &BuildingSpec) -> Result<BuildingPlan, ArchError> {
    if !spec.width_m.is_finite() || !(4.0..=120.0).contains(&spec.width_m) {
        return Err(ArchError::InvalidSpec(
            "building width_m must be finite and in 4.0..=120.0 m".into(),
        ));
    }
    if !spec.depth_m.is_finite() || !(4.0..=120.0).contains(&spec.depth_m) {
        return Err(ArchError::InvalidSpec(
            "building depth_m must be finite and in 4.0..=120.0 m".into(),
        ));
    }
    if spec.floors == 0 || spec.floors > 24 {
        return Err(ArchError::InvalidSpec("floors must be in 1..=24".into()));
    }
    if !spec.ground_floor_h.is_finite() || !(MIN_GROUND_FLOOR_H..=10.0).contains(&spec.ground_floor_h) {
        return Err(ArchError::InvalidSpec(
            "ground_floor_h must be finite and in 2.4..=10.0 m".into(),
        ));
    }
    if !spec.upper_floor_h.is_finite() || !(2.4..=8.0).contains(&spec.upper_floor_h) {
        return Err(ArchError::InvalidSpec(
            "upper_floor_h must be finite and in 2.4..=8.0 m".into(),
        ));
    }
    if !spec.parapet_h.is_finite() || !(0.0..=4.0).contains(&spec.parapet_h) {
        return Err(ArchError::InvalidSpec(
            "parapet_h must be finite and in 0.0..=4.0 m".into(),
        ));
    }
    if !spec.bay_width_m.is_finite() || !(1.5..=20.0).contains(&spec.bay_width_m) {
        return Err(ArchError::InvalidSpec(
            "bay_width_m must be finite and in 1.5..=20.0 m".into(),
        ));
    }

    let half_w = spec.width_m * 0.5;
    let corner_margin = 0.65f32;
    let usable_w = (spec.width_m - 2.0 * corner_margin).max(2.0);
    let num_bays = ((usable_w / spec.bay_width_m.max(1.8)).round() as usize).max(2);
    let bay_w = usable_w / num_bays as f32;
    let entry_bay = num_bays / 2;

    let mut floors = Vec::with_capacity(spec.floors);
    let mut y_cur = 0.0f32;

    for fi in 0..spec.floors {
        let fh = if fi == 0 {
            spec.ground_floor_h
        } else {
            spec.upper_floor_h
        };
        let y_top = y_cur + fh;
        let mut front_bays = Vec::with_capacity(num_bays);

        for bi in 0..num_bays {
            let x_min = -half_w + corner_margin + bi as f32 * bay_w;
            let x_max = x_min + bay_w;
            let kind = if fi == 0 {
                if bi == entry_bay {
                    BayKind::RecessedEntryDoor
                } else if spec.archetype == BuildingArchetype::IndustrialDepot && bi == 0 {
                    BayKind::LoadingBayDoor
                } else {
                    BayKind::StorefrontWindow
                }
            } else {
                BayKind::UpperWindow
            };
            front_bays.push(FacadeBay {
                x_min,
                x_max,
                y_min: y_cur,
                y_max: y_top,
                kind,
            });
        }

        floors.push(FloorPlan {
            floor_index: fi,
            y_bottom: y_cur,
            y_top,
            front_bays,
        });
        y_cur = y_top;
    }

    let wall_top_y = y_cur;
    let roof_peak_y = match spec.roof_style {
        RoofStyle::FlatParapet => wall_top_y + spec.parapet_h,
        RoofStyle::SteppedParapet => wall_top_y + spec.parapet_h * 1.45,
        RoofStyle::GabledPitched => wall_top_y + (spec.depth_m * 0.24).clamp(1.5, 4.0),
    };

    // Deterministic rooftop HVAC & vent placement (only on flat/stepped parapet roofs)
    let mut hvac_positions = Vec::new();
    let mut vent_positions = Vec::new();
    if spec.roof_style != RoofStyle::GabledPitched {
        let hvac_count = ((spec.width_m * spec.depth_m) / 90.0).ceil() as usize;
        let hvac_count = hvac_count.clamp(1, 3);
        for i in 0..hvac_count {
            let frac = (i as f32 + 0.5) / hvac_count as f32;
            let x = -half_w * 0.55 + frac * spec.width_m * 0.55;
            let z = -spec.depth_m * 0.12 + ((spec.seed.wrapping_add(i as u64) % 3) as f32 - 1.0) * 0.8;
            hvac_positions.push([x, wall_top_y, z]);
        }
        vent_positions.push([half_w * 0.55, wall_top_y, -spec.depth_m * 0.25]);
        vent_positions.push([-half_w * 0.55, wall_top_y, -spec.depth_m * 0.25]);
    }

    Ok(BuildingPlan {
        spec: spec.clone(),
        floors,
        wall_top_y,
        roof_peak_y,
        hvac_positions,
        vent_positions,
    })
}
