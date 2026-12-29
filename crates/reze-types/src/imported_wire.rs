//! Canonical per-material imported image wire table. Internal role bindings are
//! unchanged, and retain Arc-backed exact original image bytes.
use super::*;
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::ser::{self, SerializeStruct};
use std::fmt;

const MAX_ROLES: usize = 14;

// Explicit absent vs present; JSON null is not a version, image or ID.
enum Present<T> {
    Missing,
    Value(T),
}
impl<T> Default for Present<T> {
    fn default() -> Self {
        Self::Missing
    }
}
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Present<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        T::deserialize(d).map(Self::Value)
    }
}
#[derive(Serialize)]
struct BindingRef<'a> {
    image_id: &'a str,
    sampler: ImportedSampler,
    tex_coord: u32,
    transform: Option<ImportedTextureTransform>,
    strength: Option<f32>,
}
fn match_image(a: &ImportedImage, b: &ImportedImage) -> Result<(), String> {
    if a.id != b.id
        || a.mime_type != b.mime_type
        || (!Arc::ptr_eq(&a.bytes, &b.bytes) && a.bytes.as_ref() != b.bytes.as_ref())
    {
        return Err("conflicting imported image ID/MIME/bytes".into());
    }
    Ok(())
}
fn intern(
    pool: &mut BTreeMap<String, ImportedImage>,
    image: ImportedImage,
) -> Result<ImportedImage, String> {
    if let Some(old) = pool.get(&image.id) {
        match_image(old, &image)?;
        Ok(old.clone())
    } else {
        let key = image.id.clone();
        pool.insert(key, image.clone());
        Ok(image)
    }
}
impl Serialize for ImportedMaterial {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.validate().map_err(ser::Error::custom)?;
        let mut table: BTreeMap<&str, &ImportedImage> = BTreeMap::new();
        let mut refs = BTreeMap::new();
        for (&role, b) in &self.textures {
            if let Some(old) = table.get(b.image.id.as_str()) {
                match_image(old, &b.image).map_err(ser::Error::custom)?;
            } else {
                table.insert(&b.image.id, &b.image);
            }
            refs.insert(
                role,
                BindingRef {
                    image_id: &b.image.id,
                    sampler: b.sampler,
                    tex_coord: b.tex_coord,
                    transform: b.transform,
                    strength: b.strength,
                },
            );
        }
        // Stable image SHA sort, stable role sort, stable top-level field order.
        let mut st = s.serialize_struct("ImportedMaterial", 4)?;
        st.serialize_field("version", &1u32)?;
        st.serialize_field("images", &table.values().copied().collect::<Vec<_>>())?;
        st.serialize_field("textures", &refs)?;
        st.serialize_field("extensions", &self.extensions)?;
        st.end()
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BindingWire {
    #[serde(default)]
    image: Present<ImportedImage>,
    #[serde(default)]
    image_id: Present<String>,
    sampler: ImportedSampler,
    tex_coord: u32,
    transform: Option<ImportedTextureTransform>,
    strength: Option<f32>,
}
struct UniqueBindings(BTreeMap<ImportedTextureRole, BindingWire>);
impl<'de> Deserialize<'de> for UniqueBindings {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = UniqueBindings;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("unique imported texture roles")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Self::Value, A::Error> {
                let mut result = BTreeMap::new();
                let mut old_images = BTreeMap::new();
                while let Some(r) = a.next_key::<ImportedTextureRole>()? {
                    // Reject duplicate keys before decoding an expensive second payload.
                    if result.contains_key(&r) {
                        return Err(de::Error::custom("duplicate imported texture role"));
                    }
                    if result.len() >= MAX_ROLES {
                        return Err(de::Error::custom("too many imported texture roles"));
                    }
                    let mut b = a.next_value::<BindingWire>()?;
                    if let Present::Value(im) = b.image {
                        // Legacy input still sends repeated bytes, but decoded duplicates
                        // are interned immediately; no N large resident Arc allocations.
                        b.image =
                            Present::Value(intern(&mut old_images, im).map_err(de::Error::custom)?);
                    }
                    result.insert(r, b);
                }
                Ok(UniqueBindings(result))
            }
        }
        d.deserialize_map(V)
    }
}
struct ImageTable(BTreeMap<String, ImportedImage>);
impl<'de> Deserialize<'de> for ImageTable {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ImageTable;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("bounded unique imported image table")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Self::Value, A::Error> {
                if a.size_hint().is_some_and(|n| n > MAX_ROLES) {
                    return Err(de::Error::custom("too many imported images"));
                }
                let mut table = BTreeMap::new();
                while table.len() < MAX_ROLES {
                    let Some(im) = a.next_element::<ImportedImage>()? else {
                        return Ok(ImageTable(table));
                    };
                    // Even identical duplicate table IDs are noncanonical/ambiguous.
                    if table.contains_key(&im.id) {
                        return Err(de::Error::custom("duplicate imported image ID"));
                    }
                    table.insert(im.id.clone(), im);
                }
                if a.next_element::<de::IgnoredAny>()?.is_some() {
                    return Err(de::Error::custom("too many imported images"));
                }
                Ok(ImageTable(table))
            }
        }
        d.deserialize_seq(V)
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MaterialWire {
    #[serde(default)]
    version: Present<u32>,
    #[serde(default)]
    images: Present<ImageTable>,
    textures: UniqueBindings,
    extensions: ImportedExtensions,
}
impl<'de> Deserialize<'de> for ImportedMaterial {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let w = MaterialWire::deserialize(d)?;
        let table = match (w.version, w.images) {
            (Present::Missing, Present::Missing) => None, // legacy embedded image, read only
            (Present::Value(1), Present::Value(ImageTable(images))) => Some(images),
            _ => {
                return Err(de::Error::custom(
                    "invalid imported material wire version/image table",
                ));
            }
        };
        let mut textures = BTreeMap::new();
        let mut used = std::collections::BTreeSet::new();
        for (role, b) in w.textures.0 {
            let image = match (table.as_ref(), b.image, b.image_id) {
                (None, Present::Value(im), Present::Missing) => im,
                (Some(images), Present::Missing, Present::Value(id)) => {
                    let im = images
                        .get(&id)
                        .ok_or_else(|| de::Error::custom("missing imported image reference"))?;
                    used.insert(id);
                    im.clone()
                }
                _ => {
                    return Err(de::Error::custom(
                        "mixed/invalid imported texture image representation",
                    ));
                }
            };
            textures.insert(
                role,
                ImportedTextureBinding {
                    image,
                    sampler: b.sampler,
                    tex_coord: b.tex_coord,
                    transform: b.transform,
                    strength: b.strength,
                },
            );
        }
        if table.as_ref().is_some_and(|t| t.len() != used.len()) {
            return Err(de::Error::custom("unreferenced imported image table entry"));
        }
        let m = Self {
            textures,
            extensions: w.extensions,
        };
        m.validate().map_err(de::Error::custom)?;
        Ok(m)
    }
}
