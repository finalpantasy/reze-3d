//! Image textures of imported materials, copied into the .glb exactly as the model file has them.

use std::collections::HashMap;

use reze_types::{ExportSceneView, RezeError, RezeResult};
use serde_json::json;

use crate::{textures::TextureExportResult, BinBuilder};

pub(crate) fn add(scene: &ExportSceneView<'_>, bin: &mut BinBuilder, out: &mut TextureExportResult) -> RezeResult<()> {
    let mut ids: Vec<&str> = scene.materials.iter().filter(|m| m.1.imported.is_none()).filter_map(|m| m.1.texture_id.as_deref()).filter(|t| t.starts_with("file:")).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(());
    }
    if out.samplers.is_empty() {
        out.samplers.push(json!({"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497}));
    }
    // two materials may share one image
    let mut written: HashMap<(usize, usize), usize> = HashMap::new();
    for id in ids {
        let (model, material) = reze_io::textured_material(id).map_err(RezeError::invalid)?;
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
            let key = (std::sync::Arc::as_ptr(&model) as usize, image);
            let at = match written.get(&key) {
                Some(&at) => at,
                None => {
                    let found = &model.images[image];
                    let view = bin.push_bytes(&found.data, None);
                    out.images.push(json!({"name": found.name, "bufferView": view, "mimeType": found.mime}));
                    out.textures.push(json!({"sampler": 0, "source": out.images.len() - 1}));
                    written.insert(key, out.textures.len() - 1);
                    out.textures.len() - 1
                }
            };
            slots.push((slot, at));
        }
        out.imported.insert(id.to_string(), slots);
    }
    Ok(())
}
