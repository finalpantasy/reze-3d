//! Image textures of imported materials, copied into the .glb exactly as the model file has them.

use std::{collections::HashMap, sync::Arc};

use reze_types::{ExportSceneView, ImportedSampler, ImportedTextureRole as Role, RezeError, RezeResult};
use serde_json::json;

use crate::{textures::{FileTexture, TextureExportResult}, BinBuilder};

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
    let default = ImportedSampler { mag_filter: Some(9729), min_filter: Some(9987), ..Default::default() };
    let mut textures = reze_io::ImageTextures::new(&mut out.textures, &mut out.samplers);
    // Image bytes are shared independently of the sampler used to read them.
    // The reader can evict a model before this export ends. Keep a Weak so its
    // Arc address cannot be reused as another model's key, without retaining
    // mesh or image data.
    let mut written = HashMap::new();
    for &id in ids {
        let (model, material) = resolve(id).map_err(RezeError::invalid)?;
        let m = &model.materials[material];
        let mut slots = Vec::new();
        for (slot, image, role) in [
            ("baseColorTexture", m.base_texture, Role::BaseColor),
            ("metallicRoughnessTexture", m.metal_rough_texture, Role::MetallicRoughness),
            ("normalTexture", m.normal_texture, Role::Normal),
            ("emissiveTexture", m.emissive_texture, Role::Emissive),
            ("occlusionTexture", m.occlusion_texture, Role::Occlusion),
        ] {
            let Some(image) = image else { continue };
            let key = (Arc::as_ptr(&model), image);
            let at = match written.get(&key) {
                Some((_, at)) => *at,
                None => {
                    let found = &model.images[image];
                    let view = bin.push_bytes(&found.data, None);
                    out.images.push(json!({"name": found.name, "bufferView": view, "mimeType": found.mime}));
                    written.insert(key, (Arc::downgrade(&model), out.images.len() - 1));
                    out.images.len() - 1
                }
            };
            let parameter = match slot {
                "occlusionTexture" if m.occlusion_strength != 1.0 => Some(("strength", m.occlusion_strength)),
                "normalTexture" if m.normal_scale != 1.0 => Some(("scale", m.normal_scale)),
                _ => None,
            };
            let settings = m.sampling(role);
            let sampler = settings.and_then(|s| s.sampler).unwrap_or(default);
            let index = textures.bind(at, Some(sampler));
            let transform = settings.and_then(|s| s.transform);
            let tex_coord = settings.map_or(0, |s| s.tex_coord);
            slots.push(FileTexture { slot, index, parameter, tex_coord, transform });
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
        let bound = |id: &str| out.imported[id].iter().map(|t| (t.slot, t.index)).collect::<Vec<_>>();
        assert_eq!(bound("first"), [("baseColorTexture", 0)]);
        assert_eq!(bound("again"), bound("first"));
        assert_eq!(out.images.len(), 1);
        assert_eq!(out.textures.len(), 1);
    }
}
