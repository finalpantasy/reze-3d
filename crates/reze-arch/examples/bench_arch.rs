use reze_arch::{
    build_building_mesh, derive_building_plan, encode_textured_glb, generate_arch_material_suite,
    generate_main_street_block, BuildingArchetype, BuildingSpec,
};
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let export_dir = args
        .windows(2)
        .find(|w| w[0] == "--export-dir")
        .map(|w| PathBuf::from(&w[1]));

    // 1. Hero Storefront building
    let t0 = Instant::now();
    let spec = BuildingSpec::preset(BuildingArchetype::Storefront, 42);
    let plan = derive_building_plan(&spec).expect("storefront plan");
    let hero_md = build_building_mesh(&plan, true);
    let hero_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "Hero Storefront (CGA + 360-deg joinery + interior rooms): {:.3} ms ({} tris, {} verts)",
        hero_ms,
        hero_md.indices.len(),
        hero_md.positions.len()
    );

    // 2. 10-Building Main-Street City Block with Instanced Kits
    let t1 = Instant::now();
    let block = generate_main_street_block(10, 2026).expect("city block");
    let block_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let combined = block.bake_combined_mesh();
    println!(
        "10-Building Instanced Main-Street Block: {:.3} ms | {} shared kits -> {} placed instances ({:.1}% draw reduction) | {} baked tris",
        block_ms,
        block.kit_meshes.len(),
        block.instances.len(),
        block.instancing_draw_reduction() * 100.0,
        combined.indices.len()
    );

    if let Some(dir) = &export_dir {
        hero_md.validate().expect("hero valid");
        combined.validate().expect("block valid");

        let t2 = Instant::now();
        let suite = generate_arch_material_suite(512, 2026);
        let tex_ms = t2.elapsed().as_secs_f64() * 1000.0;
        let tex_maps = suite.iter().filter(|m| m.maps.is_some()).count();
        let scanned = suite.iter().filter(|m| m.used_scan).count();
        println!(
            "PBR Material Suite ({} slots, {} textured Albedo+Normal+ORM @ 512px, {} real CC0 scans): {:.1} ms",
            suite.len(),
            tex_maps,
            scanned,
            tex_ms
        );

        std::fs::create_dir_all(dir).expect("mkdir");
        let hero_glb = encode_textured_glb("hero_storefront", &hero_md, &suite);
        let hero_path = dir.join("hero_storefront.glb");
        std::fs::write(&hero_path, &hero_glb).expect("write hero glb");
        println!(
            "  exported PBR GLB: {} ({:.1} KB)",
            hero_path.display(),
            hero_glb.len() as f64 / 1024.0
        );

        let block_glb = encode_textured_glb("main_street_block", &combined, &suite);
        let block_path = dir.join("main_street_block.glb");
        std::fs::write(&block_path, &block_glb).expect("write block glb");
        println!(
            "  exported PBR GLB: {} ({:.1} KB)",
            block_path.display(),
            block_glb.len() as f64 / 1024.0
        );
    }
}
