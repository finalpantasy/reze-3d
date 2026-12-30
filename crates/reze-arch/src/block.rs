use glam::Vec3;
use reze_types::MeshData;
use serde::{Deserialize, Serialize};

use crate::facade::{
    build_building_mesh, ArchMeshBuilder, MAT_ASPHALT, MAT_AWNING, MAT_BRASS, MAT_FRAME_METAL,
    MAT_GLASS, MAT_HVAC_METAL, MAT_INTERIOR, MAT_SIDEWALK, MAT_STOREFRONT, MAT_TRIM,
};
use crate::grammar::{derive_building_plan, BayKind, BuildingArchetype, BuildingPlan, BuildingSpec};
use crate::ArchError;

/// Shared instanced architectural kit mesh kinds for `>= 80%` city-block draw reduction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KitAssetKind {
    UpperWindowKit,
    StorefrontWindowKit,
    EntryDoorKit,
    HvacUnitKit,
    StreetlampKit,
    BollardKit,
    AwningKit,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct InstancePlacement {
    pub kit: KitAssetKind,
    pub position: [f32; 3],
    pub scale: [f32; 3],
}

#[derive(Debug, Clone)]
pub struct PlacedBuilding {
    pub id: String,
    pub plan: BuildingPlan,
    pub offset: [f32; 3],
    pub shell_mesh: MeshData,
}

/// Complete instanced main-street city block with sidewalks, curbs, streetlamps, bollards,
/// shared reusable window/door/HVAC kit meshes, and per-building structural shells.
#[derive(Debug, Clone)]
pub struct CityBlock {
    pub buildings: Vec<PlacedBuilding>,
    pub streetscape: MeshData,
    pub kit_meshes: Vec<(KitAssetKind, MeshData)>,
    pub instances: Vec<InstancePlacement>,
}

impl CityBlock {
    /// Fraction of placed architectural objects served by shared instanced kits (`0.0..=1.0`).
    /// E.g., `7` unique kit meshes serving `150+` placed windows/doors/HVAC/lamps => `~95%` reduction!
    pub fn instancing_draw_reduction(&self) -> f32 {
        let total = self.instances.len();
        if total == 0 {
            return 0.0;
        }
        let unique = self.kit_meshes.len();
        (1.0 - (unique as f32 / total as f32)).clamp(0.0, 1.0)
    }

    /// Bake the entire city block (shells + streetscape + all instanced kits) into one `MeshData`
    /// for unified GLB export / `shape-lint` inspection.
    pub fn bake_combined_mesh(&self) -> MeshData {
        let mut mb = ArchMeshBuilder::new();
        mb.append_transformed(&self.streetscape, Vec3::ZERO);
        for bld in &self.buildings {
            mb.append_transformed(&bld.shell_mesh, Vec3::from_array(bld.offset));
        }
        for inst in &self.instances {
            if let Some((_, kit_md)) = self.kit_meshes.iter().find(|(k, _)| *k == inst.kit) {
                let base = mb.positions.len() as u32;
                let pos = Vec3::from_array(inst.position);
                let scl = Vec3::from_array(inst.scale);
                for p in &kit_md.positions {
                    mb.positions.push([
                        p[0] * scl.x + pos.x,
                        p[1] * scl.y + pos.y,
                        p[2] * scl.z + pos.z,
                    ]);
                }
                // Normals transform by the inverse transpose of positive
                // scale, not by the position transform. Keep the old path
                // for uniform/invalid scales, and avoid a round trip when
                // the active components have the same scale already.
                let [sx, sy, sz] = inst.scale;
                if inst.scale.iter().all(|v| v.is_finite() && *v > 0.0)
                    && !(sx == sy && sy == sz)
                {
                    for &n in &kit_md.normals {
                        let direction_changes =
                            (n[0] != 0.0 && n[1] != 0.0 && sx != sy)
                            || (n[0] != 0.0 && n[2] != 0.0 && sx != sz)
                            || (n[1] != 0.0 && n[2] != 0.0 && sy != sz);
                        if direction_changes && n.iter().all(|v| v.is_finite()) {
                            // f64 avoids intermediate overflow/underflow at
                            // finite but strongly anisotropic f32 scales.
                            let x = f64::from(n[0]) / f64::from(sx);
                            let y = f64::from(n[1]) / f64::from(sy);
                            let z = f64::from(n[2]) / f64::from(sz);
                            let len = x.hypot(y).hypot(z);
                            mb.normals.push([(x / len) as f32, (y / len) as f32, (z / len) as f32]);
                        } else {
                            mb.normals.push(n);
                        }
                    }
                } else {
                    mb.normals.extend_from_slice(&kit_md.normals);
                }
                mb.uvs.extend_from_slice(&kit_md.uvs);
                for tri in &kit_md.indices {
                    mb.indices.push([tri[0] + base, tri[1] + base, tri[2] + base]);
                }
                mb.mat_slots.extend_from_slice(&kit_md.mat_slots);
            }
        }
        mb.finish(false)
    }
}

fn build_shared_kits() -> Vec<(KitAssetKind, MeshData)> {
    // Unit-normalized upper window kit (limestone sill, keystone lintel, cream sash frame, mullions, glass)
    let make_upper_window_kit = || -> MeshData {
        let mut b = ArchMeshBuilder::new();
        let ft = 0.055;
        b.push_box(Vec3::new(-0.5, 0.0, 0.0), Vec3::new(-0.5 + ft, 1.0, 0.14), MAT_TRIM, 1.0);
        b.push_box(Vec3::new(0.5 - ft, 0.0, 0.0), Vec3::new(0.5, 1.0, 0.14), MAT_TRIM, 1.0);
        b.push_box(Vec3::new(-0.5 + ft, 1.0 - ft, 0.0), Vec3::new(0.5 - ft, 1.0, 0.14), MAT_TRIM, 1.0);
        b.push_box(Vec3::new(-0.5 + ft, 0.0, 0.0), Vec3::new(0.5 - ft, ft, 0.14), MAT_TRIM, 1.0);
        b.push_box(Vec3::new(-0.018, ft, 0.02), Vec3::new(0.018, 1.0 - ft, 0.14), MAT_TRIM, 1.0);
        b.push_box(Vec3::new(-0.5 + ft, 0.48, 0.02), Vec3::new(0.5 - ft, 0.52, 0.14), MAT_TRIM, 1.0);
        b.push_box(Vec3::new(-0.5 + ft, ft, 0.01), Vec3::new(0.5 - ft, 1.0 - ft, 0.03), MAT_GLASS, 1.0);
        // Projecting limestone sill + keystone lintel (offset 4 mm off opening ledges, proud of wall!)
        b.push_box(Vec3::new(-0.55, -0.074, 0.322), Vec3::new(0.55, -0.004, 0.45), MAT_TRIM, 2.0);
        b.push_box(Vec3::new(-0.54, 1.004, 0.322), Vec3::new(0.54, 1.104, 0.42), MAT_TRIM, 2.0);
        b.push_box(Vec3::new(-0.09, 1.004, 0.422), Vec3::new(0.09, 1.144, 0.46), MAT_TRIM, 2.0);
        b.finish(true)
    };

    // Unit-normalized storefront display window kit (dark iron mullions + high transom bar + glazing)
    let make_storefront_window_kit = || -> MeshData {
        let mut b = ArchMeshBuilder::new();
        let ft = 0.045;
        b.push_box(Vec3::new(-0.5, 0.0, 0.0), Vec3::new(-0.5 + ft, 1.0, 0.14), MAT_FRAME_METAL, 0.5);
        b.push_box(Vec3::new(0.5 - ft, 0.0, 0.0), Vec3::new(0.5, 1.0, 0.14), MAT_FRAME_METAL, 0.5);
        b.push_box(Vec3::new(-0.5 + ft, 1.0 - ft, 0.0), Vec3::new(0.5 - ft, 1.0, 0.14), MAT_FRAME_METAL, 0.5);
        b.push_box(Vec3::new(-0.5 + ft, 0.0, 0.0), Vec3::new(0.5 - ft, ft, 0.14), MAT_FRAME_METAL, 0.5);
        b.push_box(Vec3::new(-0.016, ft, 0.02), Vec3::new(0.016, 1.0 - ft, 0.14), MAT_FRAME_METAL, 0.5);
        b.push_box(Vec3::new(-0.5 + ft, 0.74, 0.02), Vec3::new(0.5 - ft, 0.77, 0.14), MAT_FRAME_METAL, 0.5);
        b.push_box(Vec3::new(-0.5 + ft, ft, 0.01), Vec3::new(0.5 - ft, 1.0 - ft, 0.03), MAT_GLASS, 1.0);
        b.push_box(Vec3::new(-0.52, -0.04, 0.0), Vec3::new(0.52, 0.0, 0.40), MAT_STOREFRONT, 1.0);
        b.finish(true)
    };

    // Unit-normalized recessed entry door kit (heritage green leaf, brass kickplate, brass pull handle, stone step)
    let make_entry_door_kit = || -> MeshData {
        let mut b = ArchMeshBuilder::new();
        b.push_box(Vec3::new(-0.55, 0.0, 0.22), Vec3::new(0.55, 0.04, 0.66), MAT_TRIM, 1.0);
        b.push_box(Vec3::new(-0.5, 0.04, 0.0), Vec3::new(-0.42, 1.0, 0.14), MAT_STOREFRONT, 1.0);
        b.push_box(Vec3::new(0.42, 0.04, 0.0), Vec3::new(0.5, 1.0, 0.14), MAT_STOREFRONT, 1.0);
        b.push_box(Vec3::new(-0.42, 0.94, 0.0), Vec3::new(0.42, 1.0, 0.14), MAT_STOREFRONT, 1.0);
        b.push_box(Vec3::new(-0.42, 0.80, 0.0), Vec3::new(0.42, 0.84, 0.14), MAT_STOREFRONT, 1.0);
        b.push_box(Vec3::new(-0.42, 0.04, 0.02), Vec3::new(0.42, 0.28, 0.10), MAT_STOREFRONT, 1.0);
        b.push_box(Vec3::new(-0.36, 0.06, 0.10), Vec3::new(0.36, 0.13, 0.12), MAT_BRASS, 0.5);
        b.push_box(Vec3::new(0.30, 0.34, 0.10), Vec3::new(0.35, 0.56, 0.17), MAT_BRASS, 0.3);
        b.push_box(Vec3::new(-0.42, 0.28, 0.03), Vec3::new(0.42, 0.80, 0.05), MAT_GLASS, 1.0);
        b.push_box(Vec3::new(-0.42, 0.84, 0.03), Vec3::new(0.42, 0.94, 0.05), MAT_GLASS, 1.0);
        b.finish(true)
    };

    // Galvanized HVAC mechanical package unit + top fan grille + horizontal duct run
    let mut hvac = ArchMeshBuilder::new();
    hvac.push_box(Vec3::new(-0.80, 0.0, -0.60), Vec3::new(0.80, 0.92, 0.60), MAT_HVAC_METAL, 0.6);
    hvac.push_box(Vec3::new(-0.48, 0.92, -0.42), Vec3::new(0.48, 0.98, 0.42), MAT_FRAME_METAL, 0.4);
    hvac.push_box(Vec3::new(-0.22, 0.18, -1.35), Vec3::new(0.22, 0.56, -0.60), MAT_HVAC_METAL, 0.5);
    hvac.push_box(Vec3::new(-0.26, 0.0, -1.40), Vec3::new(0.26, 0.22, -0.98), MAT_HVAC_METAL, 0.5);

    // Heritage wrought-iron streetlamp (base plinth, collar, tapered pole, arm, lantern hood + warm globe)
    let mut lamp = ArchMeshBuilder::new();
    lamp.push_box(Vec3::new(-0.18, 0.0, -0.18), Vec3::new(0.18, 0.16, 0.18), MAT_FRAME_METAL, 0.4);
    lamp.push_box(Vec3::new(-0.13, 0.16, -0.13), Vec3::new(0.13, 0.72, 0.13), MAT_FRAME_METAL, 0.4);
    lamp.push_box(Vec3::new(-0.15, 0.72, -0.15), Vec3::new(0.15, 0.80, 0.15), MAT_BRASS, 0.3);
    lamp.push_box(Vec3::new(-0.06, 0.80, -0.06), Vec3::new(0.06, 4.65, 0.06), MAT_FRAME_METAL, 0.4);
    lamp.push_box(Vec3::new(-0.045, 4.50, 0.06), Vec3::new(0.045, 4.60, 0.98), MAT_FRAME_METAL, 0.4);
    lamp.push_box(Vec3::new(-0.20, 4.44, 0.72), Vec3::new(0.20, 4.52, 1.12), MAT_FRAME_METAL, 0.4);
    lamp.push_box(Vec3::new(-0.15, 4.22, 0.77), Vec3::new(0.15, 4.44, 1.07), MAT_INTERIOR, 0.4);

    // Collared wrought-iron bollard with brushed brass accent band
    let mut bollard = ArchMeshBuilder::new();
    bollard.push_box(Vec3::new(-0.11, 0.0, -0.11), Vec3::new(0.11, 0.08, 0.11), MAT_FRAME_METAL, 0.4);
    bollard.push_box(Vec3::new(-0.085, 0.08, -0.085), Vec3::new(0.085, 0.78, 0.085), MAT_FRAME_METAL, 0.4);
    bollard.push_box(Vec3::new(-0.09, 0.78, -0.09), Vec3::new(0.09, 0.84, 0.09), MAT_BRASS, 0.3);
    bollard.push_box(Vec3::new(-0.085, 0.84, -0.085), Vec3::new(0.085, 0.92, 0.085), MAT_FRAME_METAL, 0.4);

    // Sloped striped canvas awning kit with hemmed front valance + wrought-iron side support arms
    let mut awning = ArchMeshBuilder::new();
    awning.push_sloped_awning(-0.5, 0.5, 0.0, 1.18, 0.04, -0.34, 0.07, 0.16, MAT_AWNING);
    for sx in [-0.46, 0.42] {
        awning.push_box(Vec3::new(sx, -0.42, 0.0), Vec3::new(sx + 0.04, -0.37, 1.12), MAT_FRAME_METAL, 0.4);
        awning.push_box(Vec3::new(sx - 0.01, -0.62, 0.0), Vec3::new(sx + 0.05, -0.37, 0.06), MAT_FRAME_METAL, 0.4);
    }

    vec![
        (KitAssetKind::UpperWindowKit, make_upper_window_kit()),
        (KitAssetKind::StorefrontWindowKit, make_storefront_window_kit()),
        (KitAssetKind::EntryDoorKit, make_entry_door_kit()),
        (KitAssetKind::HvacUnitKit, hvac.finish(true)),
        (KitAssetKind::StreetlampKit, lamp.finish(true)),
        (KitAssetKind::BollardKit, bollard.finish(true)),
        (KitAssetKind::AwningKit, awning.finish(true)),
    ]
}

/// Generate a deterministic 10-building main-street city block with sidewalks, curbs,
/// streetlamps, bollards, and shared instanced architectural kits (`>= 80%` draw reduction).
pub fn generate_main_street_block(num_buildings: usize, seed: u64) -> Result<CityBlock, ArchError> {
    if num_buildings == 0 || num_buildings > 200 {
        return Err(ArchError::InvalidSpec(
            "num_buildings must be in 1..=200".into(),
        ));
    }
    let count = num_buildings;
    let archetypes = [
        BuildingArchetype::Storefront,
        BuildingArchetype::Townhouse,
        BuildingArchetype::Storefront,
        BuildingArchetype::BrickWarehouse,
        BuildingArchetype::MidriseOffice,
        BuildingArchetype::Storefront,
        BuildingArchetype::Townhouse,
        BuildingArchetype::IndustrialDepot,
        BuildingArchetype::Storefront,
        BuildingArchetype::MidriseOffice,
    ];

    let kit_meshes = build_shared_kits();
    let mut buildings = Vec::with_capacity(count);
    let mut instances = Vec::new();

    let mut cursor_x = 0.0f32;
    // 0.60 m lot gap cleanly clears adjacent 0.22 m gabled roof overhangs (0.44 m < 0.60 m -> zero roof overlap!).
    let lot_gap = 0.60f32;

    for i in 0..count {
        let arch = archetypes[i % archetypes.len()];
        let mut spec = BuildingSpec::preset(arch, seed.wrapping_add(i as u64));
        // Slight deterministic variation per lot
        let var = ((seed.wrapping_add(i as u64 * 131) % 3) as f32 - 1.0) * 1.2;
        spec.width_m = (spec.width_m + var).max(6.5);

        let plan = derive_building_plan(&spec)?;
        // Align every building's front facade along z = 0 (`offset.z = -spec.depth_m * 0.5`)!
        let cx = cursor_x + spec.width_m * 0.5;
        let cz = -spec.depth_m * 0.5;
        let offset = [cx, 0.0, cz];

        // Build structural shell WITHOUT baked kit details — kits are instanced below!
        let shell_mesh = build_building_mesh(&plan, false);

        // Emit instanced window/door/awning/HVAC placements for this building
        let wall_t = 0.32f32;
        let front_z = -wall_t; // since building front face is at world z = 0
        for floor in &plan.floors {
            let fh = floor.y_top - floor.y_bottom;
            for bay in &floor.front_bays {
                let bw = bay.x_max - bay.x_min;
                let pier_w = (bw * 0.14).clamp(0.22, 0.45);
                let ow = (bw - 2.0 * pier_w).max(0.5);
                let bx = cx + 0.5 * (bay.x_min + bay.x_max);
                let (oy0, oy1, kit) = match bay.kind {
                    BayKind::StorefrontWindow => (floor.y_bottom + 0.72, floor.y_top - 0.84, KitAssetKind::StorefrontWindowKit),
                    BayKind::RecessedEntryDoor => (floor.y_bottom, floor.y_top - 0.84, KitAssetKind::EntryDoorKit),
                    BayKind::LoadingBayDoor => (floor.y_bottom, (floor.y_bottom + 3.4).min(floor.y_top - 0.4), KitAssetKind::EntryDoorKit),
                    BayKind::UpperWindow => (floor.y_bottom + fh * 0.25, floor.y_top - fh * 0.21, KitAssetKind::UpperWindowKit),
                };
                instances.push(InstancePlacement {
                    kit,
                    position: [bx, oy0, front_z],
                    scale: [ow, (oy1 - oy0).max(0.5), 1.0],
                });
                if spec.has_awning && bay.kind == BayKind::StorefrontWindow {
                    instances.push(InstancePlacement {
                        kit: KitAssetKind::AwningKit,
                        position: [bx, oy1, 0.0],
                        scale: [ow + 0.16, 1.0, 1.0],
                    });
                }
            }
        }
        for &[hx, hy, hz] in &plan.hvac_positions {
            instances.push(InstancePlacement {
                kit: KitAssetKind::HvacUnitKit,
                position: [cx + hx, hy, cz + hz],
                scale: [1.0, 1.0, 1.0],
            });
        }

        buildings.push(PlacedBuilding {
            id: format!("building_{i:02}_{arch:?}"),
            plan,
            offset,
            shell_mesh,
        });
        cursor_x += spec.width_m + lot_gap;
    }

    let total_w = (cursor_x - lot_gap).max(10.0);

    // Scanned concrete pavers sidewalk + raised limestone curb + drainage gutter + scanned asphalt street
    let mut st = ArchMeshBuilder::new();
    st.push_box(Vec3::new(-2.0, -0.18, 0.0), Vec3::new(total_w + 2.0, 0.0, 3.60), MAT_SIDEWALK, 1.92);
    st.push_box(Vec3::new(-2.0, -0.22, 3.60), Vec3::new(total_w + 2.0, 0.03, 3.86), MAT_TRIM, 2.0);
    st.push_box(Vec3::new(-2.0, -0.26, 3.86), Vec3::new(total_w + 2.0, -0.14, 4.30), MAT_SIDEWALK, 1.92);
    st.push_box(Vec3::new(-2.0, -0.34, 4.30), Vec3::new(total_w + 2.0, -0.15, 11.5), MAT_ASPHALT, 2.5);

    // Instanced streetlamps every 18 m and bollards every 9 m along sidewalk curb
    let mut lx = 4.0f32;
    while lx < total_w - 2.0 {
        instances.push(InstancePlacement {
            kit: KitAssetKind::StreetlampKit,
            position: [lx, 0.0, 3.25],
            scale: [1.0, 1.0, 1.0],
        });
        lx += 18.0;
    }
    let mut bx = 2.0f32;
    while bx < total_w - 1.0 {
        instances.push(InstancePlacement {
            kit: KitAssetKind::BollardKit,
            position: [bx, 0.0, 3.45],
            scale: [1.0, 1.0, 1.0],
        });
        bx += 9.0;
    }

    Ok(CityBlock {
        buildings,
        streetscape: st.finish(true),
        kit_meshes,
        instances,
    })
}

#[cfg(test)]
mod instance_scale_normal_tests {
    use super::*;

    fn awning_fixture() -> (CityBlock,usize,usize,MeshData) {
        let block=generate_main_street_block(1,7).unwrap();
        let idx=block.instances.iter().position(|i|i.kit==KitAssetKind::AwningKit).expect("storefront awning instance");
        let kit=block.kit_meshes.iter().find(|(k,_)|*k==KitAssetKind::AwningKit).unwrap().1.clone();
        let base=block.streetscape.positions.len()+block.buildings.iter().map(|b|b.shell_mesh.positions.len()).sum::<usize>()
            +block.instances[..idx].iter().map(|i|block.kit_meshes.iter().find(|(k,_)|*k==i.kit).unwrap().1.positions.len()).sum::<usize>();
        (block,idx,base,kit)
    }

    #[test]
    fn uneven_public_awning_scale_keeps_surface_normals_aligned() {
        let (mut block,idx,base,kit)=awning_fixture();
        block.instances[idx].scale=[1.0,2.0,0.5];
        let baked=block.bake_combined_mesh();
        // The top awning panel is a pair of triangles with a shared oblique
        // planar normal. Use actual transformed triangle edges, not an assumed slope.
        let mut worst=0.0f32;
        let mut oblique=0;
        for tri in &kit.indices {
            let original=tri.map(|i|Vec3::from_array(kit.normals[i as usize]));
            if original[0]!=original[1] || original[0]!=original[2] || original[0].y<=0.0
                || original[0].z.abs()<1e-5 {continue;}
            let [a,b,c]=tri.map(|i|Vec3::from_array(baked.positions[base+i as usize]));
            let geometric=(b-a).cross(c-a).normalize();
            for &i in tri {
                let n=Vec3::from_array(baked.normals[base+i as usize]);
                assert!((n.length()-1.0).abs()<1e-5);
                worst=worst.max(n.dot(geometric).clamp(-1.0,1.0).acos().to_degrees());
                oblique+=1;
            }
        }
        eprintln!("actual custom awning: {oblique} top-vertex checks, largest normal error {worst:.6} deg");
        assert!(oblique>=6,"fixture must include the real sloping awning face");
        assert!(worst<0.05,"uneven scale misaligns actual awning normals by {worst} degrees");
        // Normals along an axis do not need a float round-trip.
        for (i,&n) in kit.normals.iter().enumerate() {
            if n.iter().filter(|&&x|x!=0.0).count()==1 {
                assert_eq!(baked.normals[base+i].map(f32::to_bits),n.map(f32::to_bits));
            }
        }
    }

    #[test]
    fn uniform_or_direction_preserving_instances_keep_original_normal_bits() {
        let (mut block,idx,base,kit)=awning_fixture();
        for scale in [[2.0,2.0,2.0],[3.0,1.0,1.0],[-1.0,2.0,1.0],[0.0,2.0,1.0]] {
            block.instances[idx].scale=scale;
            let baked=block.bake_combined_mesh();
            assert_eq!(&baked.normals[base..base+kit.normals.len()],&kit.normals[..],
                "unchanged direction or pre-existing non-positive-scale policy changed at {scale:?}");
        }
    }
    #[test]
    fn finite_extreme_positive_scale_still_produces_finite_unit_normals() {
        let (mut block,idx,base,kit)=awning_fixture();
        block.instances[idx].scale=[1.0,1e-30,1e30];
        let baked=block.bake_combined_mesh();
        let mut oblique=0;
        for (i,n) in kit.normals.iter().enumerate() {
            if n[1]!=0.0 && n[2]!=0.0 {
                let fixed=Vec3::from_array(baked.normals[base+i]);
                assert!(fixed.is_finite() && (fixed.length()-1.0).abs()<1e-5);
                assert!(fixed.y.abs()>0.999);
                oblique+=1;
            }
        }
        assert!(oblique>0);
    }

}
