use reze_arch::{
    build_kawara_roof_mesh, build_machiya_mesh, encode_textured_glb, generate_arch_material_suite,
    KawaraRoofSpec, MachiyaSpec,
};
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let export_dir = args
        .windows(2)
        .find(|w| w[0] == "--export-dir")
        .map(|w| PathBuf::from(&w[1]));

    let t0 = Instant::now();
    let roof_md = build_kawara_roof_mesh(&KawaraRoofSpec::default()).expect("kawara roof");
    let roof_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "Curved Sori Kawara Roof (3D tiles + rafters + onigawara): {:.3} ms ({} tris, {} verts)",
        roof_ms,
        roof_md.indices.len(),
        roof_md.positions.len()
    );

    let t1 = Instant::now();
    let machiya_md = build_machiya_mesh(&MachiyaSpec::default()).expect("machiya");
    let machiya_ms = t1.elapsed().as_secs_f64() * 1000.0;
    println!(
        "Machiya Townhouse (kawara + hisashi + koshi + shoji): {:.3} ms ({} tris, {} verts)",
        machiya_ms,
        machiya_md.indices.len(),
        machiya_md.positions.len()
    );

    if let Some(dir) = &export_dir {
        roof_md.validate().expect("roof valid");
        machiya_md.validate().expect("machiya valid");
        let tex_size = 1024u32;
        let suite = generate_arch_material_suite(tex_size, 2026);
        let scanned = suite.iter().filter(|m| m.used_scan).count();
        println!(
            "PBR Suite: {} slots ({} real CC0 scans, embedded {}x{} PNG maps)",
            suite.len(),
            scanned,
            tex_size,
            tex_size
        );

        std::fs::create_dir_all(dir).expect("mkdir");
        let glb = encode_textured_glb("hero_kawara_roof", &machiya_md, &suite);
        let path = dir.join("hero_kawara_roof.glb");
        std::fs::write(&path, &glb).expect("write glb");
        println!(
            "  exported PBR GLB: {} ({:.1} KB)",
            path.display(),
            glb.len() as f64 / 1024.0
        );
    }
}
