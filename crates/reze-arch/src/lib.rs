//! Procedural architecture from a shape grammar, layered 3D facade
//! joinery with boxed interior rooms, `reze-tex` PBR Albedo+Normal+ORM materials,
//! and instanced city-block generator (`reze-arch`).

pub mod block;
pub mod facade;
pub mod grammar;
pub mod kawara;
pub mod materials;

use thiserror::Error;

pub use block::{
    generate_main_street_block, CityBlock, InstancePlacement, KitAssetKind, PlacedBuilding,
};
pub use facade::{build_building_mesh, ArchMeshBuilder};
pub use grammar::{
    derive_building_plan, BayKind, BuildingArchetype, BuildingPlan, BuildingSpec, FacadeBay,
    FloorPlan, RoofStyle,
};
pub use kawara::{
    append_kawara_roof, append_koshi_lattice, append_shoji_door, build_kawara_roof_mesh,
    build_machiya_mesh, KawaraRoofSpec, MachiyaSpec,
};
pub use materials::{
    cladding_for_seed, encode_textured_glb, generate_arch_material_suite, storefront_for_seed,
    ArchMaterialSlot, MAT_ASPHALT, MAT_AWNING, MAT_BRASS, MAT_CEDAR_DARK, MAT_CLADDING,
    MAT_CLADDING_0, MAT_CLADDING_1, MAT_CLADDING_2, MAT_CLADDING_3, MAT_CLADDING_4,
    MAT_FRAME_METAL, MAT_GLASS, MAT_HVAC_METAL, MAT_INTERIOR, MAT_KAWARA_TILE, MAT_ROOF,
    MAT_SHIKKUI, MAT_SIDEWALK, MAT_SLOT_COUNT, MAT_STOREFRONT, MAT_STOREFRONT_0,
    MAT_STOREFRONT_1, MAT_STOREFRONT_2, MAT_TRIM, MAT_YAKISUGI,
};

#[derive(Debug, Error, Clone, PartialEq)]
pub enum ArchError {
    #[error("invalid building spec: {0}")]
    InvalidSpec(String),
}
