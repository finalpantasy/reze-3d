use reze_arch::{
    build_building_mesh, build_kawara_roof_mesh, build_machiya_mesh, derive_building_plan,
    encode_textured_glb, generate_arch_material_suite, generate_main_street_block, ArchError,
    BuildingArchetype, BuildingSpec, KawaraRoofSpec, MachiyaSpec, MAT_GLASS, MAT_INTERIOR,
    MAT_SLOT_COUNT,
};
use reze_types::MeshData;
use std::collections::HashMap;

fn check_watertight_boxes(md: &MeshData) -> (usize, usize) {
    // Weld split-normal box corners at 1e-4 m to verify every emitted sub-solid is closed.
    let inv = 1e4f64;
    let mut map: HashMap<(i64, i64, i64), u32> = HashMap::new();
    let mut remap = vec![0u32; md.positions.len()];
    let mut next_id = 0u32;
    for (i, p) in md.positions.iter().enumerate() {
        let k = (
            (p[0] as f64 * inv).round() as i64,
            (p[1] as f64 * inv).round() as i64,
            (p[2] as f64 * inv).round() as i64,
        );
        let id = *map.entry(k).or_insert_with(|| {
            let id = next_id;
            next_id += 1;
            id
        });
        remap[i] = id;
    }
    let mut edge_counts: HashMap<(u32, u32), usize> = HashMap::new();
    for &[a, b, c] in &md.indices {
        let ra = remap[a as usize];
        let rb = remap[b as usize];
        let rc = remap[c as usize];
        for (u, v) in [(ra, rb), (rb, rc), (rc, ra)] {
            let key = if u < v { (u, v) } else { (v, u) };
            *edge_counts.entry(key).or_insert(0) += 1;
        }
    }
    let open = edge_counts.values().filter(|&&c| c == 1).count();
    let nm = edge_counts.values().filter(|&&c| c > 2).count();
    (open, nm)
}

#[test]
fn test_all_five_building_archetypes_watertight_and_interior_rooms() {
    let archetypes = [
        BuildingArchetype::Storefront,
        BuildingArchetype::BrickWarehouse,
        BuildingArchetype::IndustrialDepot,
        BuildingArchetype::MidriseOffice,
        BuildingArchetype::Townhouse,
    ];

    for arch in archetypes {
        let spec = BuildingSpec::preset(arch, 42);
        let plan = derive_building_plan(&spec).expect("plan");
        let md = build_building_mesh(&plan, true);
        md.validate().expect("building MeshData valid");
        assert!(md.signed_volume() > 0.0, "{arch:?} must have positive volume");

        // Real watertightness proof on every built archetype mesh (0 open edges!)
        let (open, _) = check_watertight_boxes(&md);
        assert_eq!(open, 0, "{arch:?} built mesh must be 100% watertight (open=0), got {open}");

        let (min_b, _) = md.bounds();
        assert!(
            min_b[1].abs() < 1e-4,
            "{arch:?} must sit strictly on y=0 ground plane, got min_y={}",
            min_b[1]
        );

        let glass_tris = md.mat_slots.iter().filter(|&&s| s == MAT_GLASS).count();
        let interior_tris = md.mat_slots.iter().filter(|&&s| s == MAT_INTERIOR).count();
        assert!(glass_tris > 0, "{arch:?} must include recessed glazing");
        assert!(
            interior_tris > 0,
            "{arch:?} must include 3D boxed interior rooms behind glass"
        );
    }
}

#[test]
fn test_city_block_instancing_determinism_and_kit_watertightness() {
    let b1 = generate_main_street_block(10, 2026).expect("block 1");
    let b2 = generate_main_street_block(10, 2026).expect("block 2");
    assert_eq!(b1.buildings.len(), 10);
    assert_eq!(b1.instances, b2.instances, "city block instances must be deterministic");
    assert_eq!(b1.streetscape.positions, b2.streetscape.positions);

    let reduction = b1.instancing_draw_reduction();
    assert!(
        reduction >= 0.80,
        "expected >= 80% instancing draw reduction, got {:.1}% (kits={}, instances={})",
        reduction * 100.0,
        b1.kit_meshes.len(),
        b1.instances.len()
    );

    b1.streetscape.validate().expect("streetscape valid");
    for (kind, kit) in &b1.kit_meshes {
        kit.validate().expect("kit valid");
        let (open, _) = check_watertight_boxes(kit);
        assert_eq!(open, 0, "kit {kind:?} must be closed watertight");
    }
    for bld in &b1.buildings {
        bld.shell_mesh.validate().expect("building shell valid");
        let (open, _) = check_watertight_boxes(&bld.shell_mesh);
        assert_eq!(open, 0, "{} shell must be watertight", bld.id);
    }

    // Verify zero overlapping roofs/eaves between adjacent buildings in the 10-building block!
    for pair in b1.buildings.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let (_, a_max) = a.shell_mesh.bounds();
        let (b_min, _) = b.shell_mesh.bounds();
        let a_right = a.offset[0] + a_max[0];
        let b_left = b.offset[0] + b_min[0];
        assert!(
            a_right < b_left - 1e-3,
            "adjacent buildings {} (right={a_right:.3}) and {} (left={b_left:.3}) must not overlap roofs!",
            a.id,
            b.id
        );
    }

    let combined = b1.bake_combined_mesh();
    combined.validate().expect("combined city block MeshData valid");
}

#[test]
fn test_adversarial_invalid_specs() {
    let mut bad_w = BuildingSpec::preset(BuildingArchetype::Storefront, 1);
    bad_w.width_m = 2.0;
    assert!(matches!(derive_building_plan(&bad_w), Err(ArchError::InvalidSpec(_))));

    let mut huge_w = BuildingSpec::preset(BuildingArchetype::Storefront, 1);
    huge_w.width_m = 1e30;
    assert!(matches!(derive_building_plan(&huge_w), Err(ArchError::InvalidSpec(_))));

    let mut bad_f = BuildingSpec::preset(BuildingArchetype::Townhouse, 1);
    bad_f.floors = 0;
    assert!(matches!(derive_building_plan(&bad_f), Err(ArchError::InvalidSpec(_))));

    // NaN / Inf / negative heights must be cleanly refused (never emit open meshes marked closed!)
    for mut bad in [
        { let mut s = BuildingSpec::preset(BuildingArchetype::Storefront, 1); s.ground_floor_h = f32::NAN; s },
        { let mut s = BuildingSpec::preset(BuildingArchetype::Storefront, 1); s.upper_floor_h = f32::INFINITY; s },
        { let mut s = BuildingSpec::preset(BuildingArchetype::Storefront, 1); s.parapet_h = f32::NAN; s },
        { let mut s = BuildingSpec::preset(BuildingArchetype::Storefront, 1); s.parapet_h = -0.5; s },
        { let mut s = BuildingSpec::preset(BuildingArchetype::Storefront, 1); s.width_m = f32::NAN; s },
        { let mut s = BuildingSpec::preset(BuildingArchetype::Storefront, 1); s.depth_m = -10.0; s },
    ] {
        assert!(matches!(derive_building_plan(&bad), Err(ArchError::InvalidSpec(_))));
        bad.floors = 1;
        assert!(matches!(derive_building_plan(&bad), Err(ArchError::InvalidSpec(_))));
    }

    assert!(matches!(generate_main_street_block(0, 1), Err(ArchError::InvalidSpec(_))));
    assert!(matches!(generate_main_street_block(usize::MAX, 1), Err(ArchError::InvalidSpec(_))));
}

#[test]
fn test_pbr_material_suite_and_textured_glb_export() {
    let suite = generate_arch_material_suite(64, 77);
    assert_eq!(suite.len(), MAT_SLOT_COUNT);
    let textured_slots = suite.iter().filter(|m| m.maps.is_some()).count();
    assert!(
        textured_slots >= 11,
        "expected >= 11 textured PBR Albedo+Normal+ORM slots, got {textured_slots}"
    );
    for slot in &suite {
        if let Some(maps) = &slot.maps {
            assert!(!maps.albedo_png.is_empty());
            assert!(!maps.normal_png.is_empty());
            assert!(!maps.orm_png.is_empty());
        }
    }

    let spec = BuildingSpec::preset(BuildingArchetype::Storefront, 42);
    let plan = derive_building_plan(&spec).expect("plan");
    let md = build_building_mesh(&plan, true);
    let glb = encode_textured_glb("hero_storefront", &md, &suite);
    assert!(glb.starts_with(b"glTF"), "must emit valid glTF 2.0 GLB header");
    assert!(glb.len() > 20_000, "textured GLB should embed PBR PNG maps");
    let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let json_str = std::str::from_utf8(&glb[20..20 + json_len]).expect("gltf json utf8");
    assert!(
        json_str.contains("\"TANGENT\":3"),
        "encode_textured_glb must emit TANGENT attribute on every primitive"
    );
}

#[test]
fn test_kawara_roof_and_machiya_watertight_and_nan_guards() {
    let roof = build_kawara_roof_mesh(&KawaraRoofSpec::default()).expect("kawara roof");
    roof.validate().expect("kawara roof MeshData valid");
    let (open_r, _) = check_watertight_boxes(&roof);
    assert_eq!(open_r, 0, "kawara roof must be 100% watertight (open=0), got {open_r}");

    let machiya = build_machiya_mesh(&MachiyaSpec::default()).expect("machiya");
    machiya.validate().expect("machiya MeshData valid");
    let (open_m, _) = check_watertight_boxes(&machiya);
    assert_eq!(open_m, 0, "machiya must be 100% watertight (open=0), got {open_m}");
    let (min_b, _) = machiya.bounds();
    assert!(min_b[1].abs() < 1e-4, "machiya must sit flush on y=0, got {}", min_b[1]);

    // Strict NaN / Inf / out-of-range guards
    let mut bad_r = KawaraRoofSpec::default();
    bad_r.sori = f32::NAN;
    assert!(matches!(build_kawara_roof_mesh(&bad_r), Err(ArchError::InvalidSpec(_))));
    bad_r.sori = 0.3;
    bad_r.width_m = f32::INFINITY;
    assert!(matches!(build_kawara_roof_mesh(&bad_r), Err(ArchError::InvalidSpec(_))));

    let mut bad_m = MachiyaSpec::default();
    bad_m.ridge_h = -1.0;
    assert!(matches!(build_machiya_mesh(&bad_m), Err(ArchError::InvalidSpec(_))));
    bad_m.ridge_h = f32::NAN;
    assert!(matches!(build_machiya_mesh(&bad_m), Err(ArchError::InvalidSpec(_))));
}
