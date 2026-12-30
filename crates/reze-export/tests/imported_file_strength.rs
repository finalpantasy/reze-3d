//! A file-backed material can use a single packed image on multiple channels.
use reze_io::{texture_id, write_glb, Image, Material, Model, TextureSettings};
use reze_types::{
    ExportSceneView, ImportedSampler, ImportedTextureRole as Role, ImportedTextureTransform, MatId,
    MaterialDef,
};

fn mapping(x: f32) -> ImportedTextureTransform {
    ImportedTextureTransform {
        offset: [x, -x],
        scale: [-1.0, x],
        rotation: -x,
        tex_coord: Some(0),
    }
}

#[test]
fn shared_image_keeps_each_file_materials_map_settings() {
    let path = std::env::temp_dir().join(format!("reze_file_ao_{}.glb", std::process::id()));
    let strengths = [0.0, 0.25, 1.0];
    let source = Model {
        images: vec![Image {
            name: "ORM".into(),
            mime: "image/png",
            data: reze_ktx::encode_rgba_to_png(&[0, 127, 211, 255], 1, 1).unwrap(),
        }],
        materials: strengths
            .map(|occlusion_strength| Material {
                metal_rough_texture: Some(0),
                occlusion_texture: Some(0),
                occlusion_strength,
                normal_texture: Some(0),
                normal_scale: 1.0 - occlusion_strength,
                texture_settings: [
                    TextureSettings {
                        role: Role::Occlusion,
                        tex_coord: 1,
                        sampler: None,
                        transform: Some(mapping(occlusion_strength)),
                    },
                    TextureSettings {
                        role: Role::Normal,
                        tex_coord: 0,
                        sampler: Some(ImportedSampler {
                            wrap_s: 33648,
                            wrap_t: 33071,
                            min_filter: Some(9984),
                            mag_filter: Some(9728),
                        }),
                        transform: Some(mapping(1.0 - occlusion_strength)),
                    },
                ]
                .into(),
                ..Default::default()
            })
            .to_vec(),
        ..Default::default()
    };
    write_glb(&source, &path).unwrap();
    let paints: Vec<_> = (0..strengths.len())
        .map(|i| MaterialDef {
            id: format!("panel{i}"),
            texture_id: Some(texture_id(&path, i, Default::default())),
            ..Default::default()
        })
        .collect();
    let scene = ExportSceneView {
        materials: paints
            .iter()
            .enumerate()
            .map(|(i, p)| (MatId((i + 1).try_into().unwrap()), p))
            .collect(),
        textures: vec![],
        meshes: vec![],
        nodes: vec![],
        skeletons: vec![],
        clips: vec![],
        attached: None,
    };
    let bytes = reze_export::export_glb_bytes(&scene, true).unwrap();
    std::fs::remove_file(&path).unwrap();
    let size = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let root: serde_json::Value = serde_json::from_slice(&bytes[20..20 + size]).unwrap();
    assert_eq!(root["images"].as_array().unwrap().len(), 1);
    assert_eq!(root["textures"].as_array().unwrap().len(), 2);
    assert_eq!(root["samplers"].as_array().unwrap().len(), 2);
    assert!(
        root["extensionsUsed"]
            .as_array()
            .is_some_and(|used| used.iter().any(|x| x == "KHR_texture_transform")),
        "{root}"
    );
    for (i, expected) in strengths.iter().enumerate() {
        let mat = &root["materials"][i];
        let occlusion = &mat["occlusionTexture"];
        assert_eq!(occlusion["texCoord"], 1);
        let packed = &mat["pbrMetallicRoughness"]["metallicRoughnessTexture"];
        assert_eq!(occlusion["index"], 0);
        assert_eq!(packed["index"], occlusion["index"]);
        assert!(packed.get("strength").is_none());
        let normal = &mat["normalTexture"];
        assert_ne!(normal["index"], occlusion["index"]);
        let texture = &root["textures"][normal["index"].as_u64().unwrap() as usize];
        assert_eq!(texture["source"], 0);
        let sampler = &root["samplers"][texture["sampler"].as_u64().unwrap() as usize];
        assert_eq!(
            sampler,
            &serde_json::json!({"wrapS":33648,"wrapT":33071,"minFilter":9984,"magFilter":9728})
        );
        assert!(packed.get("extensions").is_none());
        for (slot, x) in [(occlusion, *expected), (normal, 1.0 - *expected)] {
            let transform = &slot["extensions"]["KHR_texture_transform"];
            assert_eq!(transform["offset"], serde_json::json!([x, -x]));
            assert_eq!(transform["scale"], serde_json::json!([-1., x]));
            assert_eq!(transform["rotation"], serde_json::json!(-x));
            assert_eq!(transform["texCoord"], 0);
        }
        assert!(normal.get("strength").is_none() && occlusion.get("scale").is_none());
        assert_eq!(
            normal["scale"].as_f64().unwrap_or(1.) as f32,
            1.0 - *expected,
            "{mat}"
        );
        assert_eq!(
            occlusion["strength"].as_f64().unwrap_or(1.) as f32,
            *expected,
            "{mat}"
        );
    }
}
