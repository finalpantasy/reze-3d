//! Image textures of imported materials, copied into the .glb exactly as the model file has them.

use std::{collections::HashMap, sync::Arc};

use reze_types::{ExportSceneView, RezeError, RezeResult};
use serde_json::json;

use crate::{textures::TextureExportResult, BinBuilder};

pub(crate) fn add(scene: &ExportSceneView<'_>, bin: &mut BinBuilder, out: &mut TextureExportResult) -> RezeResult<()> {
    let mut ids: Vec<&str> = scene.materials.iter().filter(|m| m.1.imported.is_none()).filter_map(|m| m.1.texture_id.as_deref()).filter(|t| t.starts_with("file:")).collect();
    ids.sort_unstable();
    ids.dedup();
    add_files(&ids, bin, out, reze_io::textured_material)
}

fn add_files(
    ids: &[&str],
    bin: &mut BinBuilder,
    out: &mut TextureExportResult,
    mut resolve: impl FnMut(&str) -> Result<(Arc<reze_io::Model>, usize), String>,
) -> RezeResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    if out.samplers.is_empty() {
        out.samplers.push(json!({"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497}));
    }
    // Several materials may share an image. The reader can evict a model
    // before this export ends. Keep a Weak so its Arc address cannot be
    // reused as another model's key, without retaining mesh or image data.
    let mut written = HashMap::new();
    for &id in ids {
        let (model, material) = resolve(id).map_err(RezeError::invalid)?;
        let m = &model.materials[material];
        let mut slots = Vec::new();
        for (slot, image) in [
            ("baseColorTexture", m.base_texture),
            ("metallicRoughnessTexture", m.metal_rough_texture),
            ("normalTexture", m.normal_texture),
            ("emissiveTexture", m.emissive_texture),
            ("occlusionTexture", m.occlusion_texture),
        ] {
            let Some(image) = image else { continue };
            let key = (Arc::as_ptr(&model), image);
            let at = match written.get(&key) {
                Some((_, at)) => *at,
                None => {
                    let found = &model.images[image];
                    let view = bin.push_bytes(&found.data, None);
                    out.images.push(json!({"name": found.name, "bufferView": view, "mimeType": found.mime}));
                    out.textures.push(json!({"sampler": 0, "source": out.images.len() - 1}));
                    written.insert(key, (Arc::downgrade(&model), out.textures.len() - 1));
                    out.textures.len() - 1
                }
            };
            slots.push((slot, at));
        }
        out.imported.insert(id.to_string(), slots);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use reze_io::{Image, Material, Model};

    #[test]
    fn image_keys_reserve_the_address_without_keeping_the_model_alive() {
        let source = Arc::new(Model {
            images: vec![Image {
                name: "paint".into(),
                mime: "image/png",
                data: reze_ktx::encode_rgba_to_png(&[1, 2, 3, 255], 1, 1).unwrap(),
            }],
            materials: vec![Material {
                base_texture: Some(0),
                ..Default::default()
            }],
            ..Default::default()
        });
        let mut out = TextureExportResult::default();
        let mut bin = BinBuilder::new();
        add_files(&["first", "again"], &mut bin, &mut out, |id| {
            if id == "again" {
                // The first binding is still in the table. Eviction must be free
                // to release the model, but its address cannot be recycled yet.
                assert_eq!(Arc::strong_count(&source), 1);
                assert!(Arc::weak_count(&source) > 0);
            }
            Ok((source.clone(), 0))
        })
        .unwrap();
        assert_eq!(Arc::weak_count(&source), 0);
        assert_eq!(out.imported["first"], [("baseColorTexture", 0)]);
        assert_eq!(out.imported["again"], out.imported["first"]);
        assert_eq!(out.images.len(), 1);
        assert_eq!(out.textures.len(), 1);
    }
}
