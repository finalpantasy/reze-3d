//! Export showcase GLBs for visual inspection of `reze-thread` fasteners.
//! Usage: `cargo run --offline -p reze-thread --example showcase -- <out_dir>`

use std::path::PathBuf;

use reze_export::export_glb_bytes;
use reze_thread::{
    build_cutaway_nut, build_thread_bolt, build_thread_nut, build_threaded_rod, parse_thread_spec,
    BoltDrive, BoltHead, BoltParams, NutParams, RodParams,
};
use reze_types::{
    ExportMeshEntry, ExportSceneView, MatId, MaterialDef, NodeDef, PartId,
};

fn node_rot(id: &str, idx: u64, mesh_id: &str, mat_id: &str, pos: [f64; 3], rot: [f64; 4]) -> NodeDef {
    NodeDef {
        id: id.into(),
        handle: PartId(idx),
        parent: None,
        pivot: [0.0; 3],
        translation: pos,
        rotation: rot,
        scale: [1.0; 3],
        mesh_id: Some(mesh_id.into()),
        material_override: Some(mat_id.into()),
        skin_id: None,
    }
}

fn node(id: &str, idx: u64, mesh_id: &str, mat_id: &str, pos: [f64; 3]) -> NodeDef {
    node_rot(id, idx, mesh_id, mat_id, pos, [0.0, 0.0, 0.0, 1.0])
}

fn main() {
    let out_dir: PathBuf = std::env::args()
        .nth(1)
        .expect("usage: showcase <out_dir>")
        .into();
    std::fs::create_dir_all(&out_dir).expect("create out_dir");

    let m12 = parse_thread_spec("M12x1.75", 1, false).unwrap();
    let acme = parse_thread_spec("ACME-1/2-10", 2, false).unwrap();

    let bolt_hex = build_thread_bolt(&BoltParams {
        spec: m12.clone(),
        length_mm: 36.0,
        head: BoltHead::Hex,
        head_height_mm: None,
        drive: BoltDrive::None,
        sides: 48,
    })
    .unwrap();
    let bolt_sock = build_thread_bolt(&BoltParams {
        spec: m12.clone(),
        length_mm: 32.0,
        head: BoltHead::Socket,
        head_height_mm: None,
        drive: BoltDrive::Torx,
        sides: 48,
    })
    .unwrap();
    let nut_full = build_thread_nut(&NutParams {
        spec: m12.clone(),
        height_mm: None,
        sides: 48,
    })
    .unwrap();
    let nut_cut = build_cutaway_nut(&NutParams {
        spec: m12.clone(),
        height_mm: None,
        sides: 48,
    })
    .unwrap();
    let acme_rod = build_threaded_rod(&RodParams {
        spec: acme,
        length_mm: 46.0,
        sides: 48,
    })
    .unwrap();

    let neck_h = 0.28 * m12.pitch_mm;
    let cs = 0.32 * m12.pitch_mm;
    let nut_y_m = (m12.hex_head_height_mm + neck_h - cs + 6.0 * m12.pitch_mm) * 1e-3;

    let steel = MaterialDef {
        id: "steel".into(),
        base_color: [0.78, 0.80, 0.84, 1.0],
        metallic: 0.94,
        roughness: 0.24,
        ..Default::default()
    };
    let dark_steel = MaterialDef {
        id: "dark_steel".into(),
        base_color: [0.22, 0.24, 0.28, 1.0],
        metallic: 0.90,
        roughness: 0.32,
        ..Default::default()
    };
    let brass = MaterialDef {
        id: "brass".into(),
        base_color: [0.85, 0.64, 0.24, 1.0],
        metallic: 0.92,
        roughness: 0.26,
        ..Default::default()
    };

    // 1. Full lineup showcase GLB (socket bolt flipped head-up to show recessed Torx drive!)
    let sock_top_y = (m12.socket_head_height_mm + 32.0) * 1e-3;
    let nodes = vec![
        node("m12_hex_bolt", 1, "m12_hex_bolt", "steel", [-0.028, 0.0, 0.0]),
        node("m12_cutaway_nut", 2, "m12_cutaway_nut", "brass", [-0.028, nut_y_m, 0.0]),
        node_rot("m12_socket_bolt", 3, "m12_socket_bolt", "dark_steel", [0.0, sock_top_y, 0.0], [1.0, 0.0, 0.0, 0.0]),
        node("m12_full_nut", 4, "m12_full_nut", "brass", [0.026, 0.0, 0.0]),
        node("acme_lead_screw", 5, "acme_lead_screw", "brass", [0.052, 0.0, 0.0]),
    ];
    let scene = ExportSceneView {
        attached: None,
        materials: vec![
            (MatId(1), &steel),
            (MatId(2), &dark_steel),
            (MatId(3), &brass),
        ],
        textures: vec![],
        meshes: vec![
            ExportMeshEntry { id: "m12_hex_bolt", handle: reze_types::MeshId(1), material_id: Some("steel"), data: &bolt_hex },
            ExportMeshEntry { id: "m12_cutaway_nut", handle: reze_types::MeshId(2), material_id: Some("brass"), data: &nut_cut },
            ExportMeshEntry { id: "m12_socket_bolt", handle: reze_types::MeshId(3), material_id: Some("dark_steel"), data: &bolt_sock },
            ExportMeshEntry { id: "m12_full_nut", handle: reze_types::MeshId(4), material_id: Some("brass"), data: &nut_full },
            ExportMeshEntry { id: "acme_lead_screw", handle: reze_types::MeshId(5), material_id: Some("brass"), data: &acme_rod },
        ],
        nodes: nodes.iter().collect(),
        skeletons: vec![],
        clips: vec![],
    };
    let lineup_glb = export_glb_bytes(&scene, true).expect("export lineup");
    std::fs::write(out_dir.join("thread-showcase.glb"), lineup_glb).expect("write lineup");

    // 2. Close-up mated pair GLB (M12x1.75 bolt + half-cutaway nut)
    let nodes_mated = vec![
        node("m12_hex_bolt", 1, "m12_hex_bolt", "steel", [0.0, 0.0, 0.0]),
        node("m12_cutaway_nut", 2, "m12_cutaway_nut", "brass", [0.0, nut_y_m, 0.0]),
    ];
    let mated_scene = ExportSceneView {
        attached: None,
        materials: vec![(MatId(1), &steel), (MatId(2), &brass)],
        textures: vec![],
        meshes: vec![
            ExportMeshEntry { id: "m12_hex_bolt", handle: reze_types::MeshId(1), material_id: Some("steel"), data: &bolt_hex },
            ExportMeshEntry { id: "m12_cutaway_nut", handle: reze_types::MeshId(2), material_id: Some("brass"), data: &nut_cut },
        ],
        nodes: nodes_mated.iter().collect(),
        skeletons: vec![],
        clips: vec![],
    };
    let mated_glb = export_glb_bytes(&mated_scene, true).expect("export mated");
    std::fs::write(out_dir.join("m12-mated-cutaway.glb"), mated_glb).expect("write mated");
    println!("wrote showcase GLBs to {}", out_dir.display());
}
