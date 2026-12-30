//! File-backed materials keep their own pixels when old models leave the I/O cache.
use std::{env::temp_dir, fs};

use reze_io::{load, texture_id, write_glb, Image, Material, Model};
use reze_types::{ExportSceneView, MatId, MaterialDef};

#[test]
fn exporting_many_files_keeps_the_pixels_of_each_source() {
    let dir = temp_dir().join(format!("reze_file_images_{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut pixels = Vec::new();
    let mut paints = Vec::new();
    // More than the model cache can hold, each file containing image zero.
    for i in 0..48u8 {
        let path = dir.join(format!("source_{i:02}.glb"));
        let data = reze_ktx::encode_rgba_to_png(&[i, 103, 217 - i, 255], 1, 1).unwrap();
        pixels.push(data.clone());
        let source = Model {
            images: vec![Image {
                name: "color".into(),
                mime: "image/png",
                data,
            }],
            materials: vec![Material {
                base_texture: Some(0),
                emissive_texture: Some(0),
                ..Default::default()
            }],
            ..Default::default()
        };
        write_glb(&source, &path).unwrap();
        paints.push(MaterialDef {
            id: format!("paint{i:02}"),
            texture_id: Some(texture_id(&path, 0, Default::default())),
            ..Default::default()
        });
    }
    let scene = ExportSceneView {
        materials: paints
            .iter()
            .enumerate()
            .map(|(i, p)| (MatId((i + 1).try_into().unwrap()), p))
            .collect(),
        ..Default::default()
    };
    let bytes = reze_export::export_glb_bytes(&scene, true).unwrap();
    let out = dir.join("combined.glb");
    fs::write(&out, bytes).unwrap();
    let model = load(&out, Default::default()).unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert_eq!(model.images.len(), paints.len());
    assert_eq!(model.materials.len(), paints.len());
    for m in &model.materials {
        let i: usize = m.name.strip_prefix("paint").unwrap().parse().unwrap();
        assert_eq!(m.base_texture, m.emissive_texture);
        assert_eq!(
            model.images[m.base_texture.unwrap()].data,
            pixels[i],
            "{}",
            m.name
        );
    }
}
