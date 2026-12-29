use reze_export::{
    export_glb_bytes, export_glb_bytes_with_format, pack_glb_ktx2, pack_glb_ktx2_with_options,
    Supercompression,
};
use reze_ktx::{encode_rgba_to_png, KTX2_MAGIC};
use reze_types::{
    ExportMeshEntry, ExportSceneView, GeneratedTextureMaps, MatId, MaterialDef, MeshData,
    MeshId, NodeDef, PartId, TextureFormat, TextureStats,
};

fn tiny_mesh() -> MeshData {
    MeshData {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        indices: vec![[0, 1, 2]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
        mat_slots: vec![0],
        closed: false,
        ..Default::default()
    }
}

#[test]
fn probe_export_1x1_npot_and_corrupt_png_across_ktx2_formats() {
    let mesh = tiny_mesh();
    let meshes = vec![ExportMeshEntry {
        id: "m0",
        handle: MeshId(1),
        data: &mesh,
        material_id: Some("mat0"),
    }];
    let mat = MaterialDef {
        id: "mat0".into(),
        texture_id: Some("tex0".into()),
        ..Default::default()
    };
    let node = NodeDef {
        id: "n0".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        mesh_id: Some("m0".into()),
        material_override: None,
        skin_id: None,
    };

    // 1. 1x1 and 3x5 PNG textures exported with Ktx2Bc7 / Ktx2Uastc / Ktx2Etc1s / Ktx2Rgba8
    for (w, h) in [(1u32, 1u32), (3, 5)] {
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for i in 0..(w * h) {
            rgba.extend_from_slice(&[((i * 41) % 255) as u8, 128, 255, 255]);
        }
        let png = encode_rgba_to_png(&rgba, w, h).expect("png");
        let maps = GeneratedTextureMaps {
            size: w.max(h),
            albedo_png: png.clone(),
            normal_png: png.clone(),
            orm_png: png,
            content_hash: format!("h_{w}_{h}"),
            stats: TextureStats::default(),
        };
        let scene = ExportSceneView {
            meshes: meshes.clone(),
            materials: vec![(MatId(1), &mat)],
            textures: vec![("tex0", &maps)],
            skeletons: vec![],
            clips: vec![],
            attached: None,
            nodes: vec![&node],
        };
        for fmt in [
            TextureFormat::Ktx2Bc7,
            TextureFormat::Ktx2Uastc,
            TextureFormat::Ktx2Etc1s,
            TextureFormat::Ktx2Rgba8,
        ] {
            let glb = export_glb_bytes_with_format(&scene, true, fmt)
                .unwrap_or_else(|e| panic!("export {w}x{h} {fmt:?} failed: {e}"));
            assert!(glb.windows(12).any(|win| win == KTX2_MAGIC));

            let repacked = pack_glb_ktx2(&glb, fmt, true)
                .unwrap_or_else(|e| panic!("repack {w}x{h} {fmt:?} failed: {e}"));
            assert!(repacked.windows(12).any(|win| win == KTX2_MAGIC));
        }

        // Also test PNG export followed by pack_glb_ktx2_with_options
        let png_glb = export_glb_bytes(&scene, true).expect("png export");
        let packed = pack_glb_ktx2_with_options(
            &png_glb,
            TextureFormat::Ktx2Uastc,
            Some(Supercompression::Zstd(3)),
            true,
        )
        .expect("pack_glb_ktx2_with_options");
        assert!(packed.windows(12).any(|win| win == KTX2_MAGIC));
    }

    // 2. Corrupted PNG inside GeneratedTextureMaps must fail cleanly with Err, not panic
    let corrupt_maps = GeneratedTextureMaps {
        size: 4,
        albedo_png: b"not_a_png".to_vec(),
        normal_png: vec![],
        orm_png: vec![0x89, 0x50, 0x4E, 0x47],
        content_hash: "bad".into(),
        stats: TextureStats::default(),
    };
    let bad_scene = ExportSceneView {
        meshes,
        materials: vec![(MatId(1), &mat)],
        textures: vec![("tex0", &corrupt_maps)],
        skeletons: vec![],
        clips: vec![],
        attached: None,
        nodes: vec![&node],
    };
    for fmt in [
        TextureFormat::Ktx2Bc7,
        TextureFormat::Ktx2Uastc,
        TextureFormat::Ktx2Etc1s,
        TextureFormat::Ktx2Rgba8,
    ] {
        assert!(
            export_glb_bytes_with_format(&bad_scene, true, fmt).is_err(),
            "corrupt PNG must return Err for {fmt:?}"
        );
    }

    // 3. Corrupted / truncated GLB inputs to pack_glb_ktx2 must return Err cleanly
    assert!(pack_glb_ktx2(&[], TextureFormat::Ktx2Bc7, true).is_err());
    assert!(pack_glb_ktx2(&[0u8; 20], TextureFormat::Ktx2Bc7, true).is_err());
}

#[test]
fn bug_repro_export_pack_glb_ktx2_not_idempotent_and_sets_core_source() {
    let mesh = tiny_mesh();
    let meshes = vec![ExportMeshEntry {
        id: "m0",
        handle: MeshId(1),
        data: &mesh,
        material_id: Some("mat0"),
    }];
    let mat = MaterialDef {
        id: "mat0".into(),
        texture_id: Some("tex0".into()),
        ..Default::default()
    };
    let node = NodeDef {
        id: "n0".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        mesh_id: Some("m0".into()),
        material_override: None,
        skin_id: None,
    };
    let mut rgba = Vec::with_capacity(3 * 5 * 4);
    for i in 0..(3 * 5) {
        rgba.extend_from_slice(&[((i * 41) % 255) as u8, 128, 255, 255]);
    }
    let png = encode_rgba_to_png(&rgba, 3, 5).expect("png");
    let maps = GeneratedTextureMaps {
        size: 5,
        albedo_png: png.clone(),
        normal_png: png.clone(),
        orm_png: png,
        content_hash: "h_3_5".into(),
        stats: TextureStats::default(),
    };
    let scene = ExportSceneView {
        meshes,
        materials: vec![(MatId(1), &mat)],
        textures: vec![("tex0", &maps)],
        skeletons: vec![],
        clips: vec![],
        attached: None,
        nodes: vec![&node],
    };
    let glb = export_glb_bytes_with_format(&scene, true, TextureFormat::Ktx2Bc7).expect("export");
    let repacked = pack_glb_ktx2(&glb, TextureFormat::Ktx2Bc7, true).expect("repack");
    // 1. Repacking an already-KTX2 GLB must be 100% byte-for-byte idempotent.
    assert_eq!(
        repacked, glb,
        "pack_glb_ktx2 must be byte-for-byte idempotent on already-KTX2 GLB"
    );

    // 2. Packing a PNG GLB twice must also converge byte-for-byte on the second pass.
    let png_glb = export_glb_bytes(&scene, true).expect("png export");
    let packed_once = pack_glb_ktx2(&png_glb, TextureFormat::Ktx2Bc7, true).expect("pack once");
    let packed_twice = pack_glb_ktx2(&packed_once, TextureFormat::Ktx2Bc7, true).expect("pack twice");
    assert_eq!(packed_twice, packed_once);

    // 3. What `gltf-rs` and Bevy ask for:
    //    `texture.source` MUST mirror `extensions.KHR_texture_basisu.source` and
    //    `KHR_texture_basisu` MUST stay in `extensionsUsed` (not `extensionsRequired`)
    //    so a strict check of the maps passes.
    let jlen = u32::from_le_bytes(repacked[12..16].try_into().unwrap()) as usize;
    let json_val: serde_json::Value = serde_json::from_slice(&repacked[20..20 + jlen]).expect("gltf json");
    let tex0 = &json_val["textures"][0];
    assert_eq!(
        tex0.get("source").and_then(|v| v.as_u64()),
        tex0["extensions"]["KHR_texture_basisu"]["source"].as_u64()
    );
    assert!(json_val["extensionsUsed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "KHR_texture_basisu"));
    assert!(json_val.get("extensionsRequired").is_none());
}
