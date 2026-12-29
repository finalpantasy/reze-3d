//! Export a typed imported material without reopening or re-encoding its image bytes.
use crate::{BinBuilder, textures::TextureExportResult};
use reze_types::{
    ImportedMaterial, ImportedTextureBinding, ImportedTextureRole as R, RezeError, RezeResult,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Default)]
pub(crate) struct State {
    images: BTreeMap<(String, String), (Arc<[u8]>, usize)>,
    samplers: BTreeMap<(u32, u32, Option<u32>, Option<u32>), usize>,
}
fn obj(v: &mut Value) -> &mut Map<String, Value> {
    v.as_object_mut().expect("exporter creates an object")
}
fn ext<'a>(
    o: &'a mut Map<String, Value>,
    key: &'static str,
    used: &mut BTreeSet<&'static str>,
) -> &'a mut Map<String, Value> {
    used.insert(key);
    obj(obj(o
        .entry("extensions".to_owned())
        .or_insert_with(|| json!({})))
    .entry(key.to_owned())
    .or_insert_with(|| json!({})))
}
impl State {
    fn binding(
        &mut self,
        b: &ImportedTextureBinding,
        out: &mut TextureExportResult,
        bin: &mut BinBuilder,
        used: &mut BTreeSet<&'static str>,
    ) -> RezeResult<Value> {
        let im = &b.image;
        if !matches!(im.mime_type.as_str(), "image/png" | "image/jpeg") {
            return Err(RezeError::invalid(format!(
                "unsupported imported image MIME {}",
                im.mime_type
            )));
        }
        let key = (im.id.clone(), im.mime_type.clone());
        let image = if let Some((bytes, index)) = self.images.get(&key) {
            if !Arc::ptr_eq(bytes, &im.bytes) && bytes.as_ref() != im.bytes.as_ref() {
                return Err(RezeError::invalid("imported image digest collision"));
            }
            *index
        } else {
            if format!("{:x}", Sha256::digest(im.bytes.as_ref())) != im.id {
                return Err(RezeError::invalid("imported image digest mismatch"));
            }
            let view = bin.push_shared_image(im.bytes.clone());
            let index = out.images.len();
            out.images
                .push(json!({"name": im.id, "bufferView": view, "mimeType": im.mime_type}));
            self.images.insert(key, (im.bytes.clone(), index));
            index
        };
        let s = &b.sampler;
        let key = (s.wrap_s, s.wrap_t, s.min_filter, s.mag_filter);
        let sampler = *self.samplers.entry(key).or_insert_with(|| {
            let mut s = json!({"wrapS": key.0, "wrapT": key.1});
            if let Some(f) = key.2 {
                s["minFilter"] = json!(f);
            }
            if let Some(f) = key.3 {
                s["magFilter"] = json!(f);
            }
            let i = out.samplers.len();
            out.samplers.push(s);
            i
        });
        // One texture object per binding; encoded image and sampler are deduplicated independently.
        let index = out.textures.len();
        out.textures
            .push(json!({"source": image, "sampler": sampler}));
        let mut info = json!({"index": index, "texCoord": b.tex_coord});
        if let Some(t) = &b.transform {
            let mut v = json!({"offset": t.offset, "scale": t.scale, "rotation": t.rotation});
            if let Some(tc) = t.tex_coord {
                v["texCoord"] = json!(tc);
            }
            info["extensions"] = json!({"KHR_texture_transform": v});
            used.insert("KHR_texture_transform");
        }
        Ok(info)
    }
    pub(crate) fn apply(
        &mut self,
        m: &ImportedMaterial,
        o: &mut Map<String, Value>,
        out: &mut TextureExportResult,
        bin: &mut BinBuilder,
        used: &mut BTreeSet<&'static str>,
    ) -> RezeResult<()> {
        let e = &m.extensions;
        if let Some(c) = &e.clearcoat {
            let x = ext(o, "KHR_materials_clearcoat", used);
            x.insert("clearcoatFactor".into(), json!(c.factor));
            x.insert("clearcoatRoughnessFactor".into(), json!(c.roughness));
        }
        if let Some(s) = &e.specular {
            let x = ext(o, "KHR_materials_specular", used);
            x.insert("specularFactor".into(), json!(s.factor));
            x.insert("specularColorFactor".into(), json!(s.color_factor));
        }
        if let Some(v) = e.ior {
            ext(o, "KHR_materials_ior", used).insert("ior".into(), json!(v));
        }
        if let Some(v) = e.transmission {
            ext(o, "KHR_materials_transmission", used)
                .insert("transmissionFactor".into(), json!(v));
        }
        if let Some(s) = &e.sheen {
            let x = ext(o, "KHR_materials_sheen", used);
            x.insert("sheenColorFactor".into(), json!(s.color_factor));
            x.insert("sheenRoughnessFactor".into(), json!(s.roughness_factor));
        }
        if let Some(a) = &e.anisotropy {
            let x = ext(o, "KHR_materials_anisotropy", used);
            x.insert("anisotropyStrength".into(), json!(a.strength));
            x.insert("anisotropyRotation".into(), json!(a.rotation));
        }
        if let Some(v) = e.emissive_strength {
            ext(o, "KHR_materials_emissive_strength", used)
                .insert("emissiveStrength".into(), json!(v));
        }
        if e.unlit {
            ext(o, "KHR_materials_unlit", used);
        }
        for (role, b) in &m.textures {
            let mut v = self.binding(b, out, bin, used)?;
            match role {
                R::Normal | R::ClearcoatNormal => {
                    if let Some(s) = b.strength {
                        v["scale"] = json!(s);
                    }
                }
                R::Occlusion => {
                    if let Some(s) = b.strength {
                        v["strength"] = json!(s);
                    }
                }
                _ => {}
            }
            let (parent, slot) = match role {
                R::BaseColor => (None, "baseColorTexture"),
                R::MetallicRoughness => (None, "metallicRoughnessTexture"),
                R::Normal => (None, "normalTexture"),
                R::Occlusion => (None, "occlusionTexture"),
                R::Emissive => (None, "emissiveTexture"),
                R::Clearcoat => (Some("KHR_materials_clearcoat"), "clearcoatTexture"),
                R::ClearcoatRoughness => {
                    (Some("KHR_materials_clearcoat"), "clearcoatRoughnessTexture")
                }
                R::ClearcoatNormal => (Some("KHR_materials_clearcoat"), "clearcoatNormalTexture"),
                R::Transmission => (Some("KHR_materials_transmission"), "transmissionTexture"),
                R::Specular => (Some("KHR_materials_specular"), "specularTexture"),
                R::SpecularColor => (Some("KHR_materials_specular"), "specularColorTexture"),
                R::SheenColor => (Some("KHR_materials_sheen"), "sheenColorTexture"),
                R::SheenRoughness => (Some("KHR_materials_sheen"), "sheenRoughnessTexture"),
                R::Anisotropy => (Some("KHR_materials_anisotropy"), "anisotropyTexture"),
            };
            if let Some(parent) = parent {
                ext(o, parent, used).insert(slot.into(), v);
            } else if matches!(role, R::BaseColor | R::MetallicRoughness) {
                obj(o.get_mut("pbrMetallicRoughness").expect("core pbr")).insert(slot.into(), v);
            } else {
                o.insert(slot.into(), v);
            }
        }
        Ok(())
    }
}
