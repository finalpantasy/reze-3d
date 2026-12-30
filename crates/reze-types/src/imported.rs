//! Immutable, role-addressed imported glTF material data. No source path is retained.
use crate::{AlphaMode, ClearcoatDef, MaterialDef};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportedTextureRole {
    BaseColor,
    MetallicRoughness,
    Normal,
    Occlusion,
    Emissive,
    Clearcoat,
    ClearcoatRoughness,
    ClearcoatNormal,
    Transmission,
    Specular,
    SpecularColor,
    SheenColor,
    SheenRoughness,
    Anisotropy,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "ImageWire")]
pub struct ImportedImage {
    pub id: String,
    pub mime_type: String,
    #[serde(serialize_with = "encode_bytes")]
    pub bytes: Arc<[u8]>,
    #[serde(skip)]
    validated: (String, String),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImageWire {
    id: String,
    mime_type: String,
    bytes: String,
}
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
fn encode_bytes<S: serde::Serializer>(bytes: &Arc<[u8]>, s: S) -> Result<S::Ok, S::Error> {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for p in bytes.chunks(3) {
        let a = p[0];
        let b = *p.get(1).unwrap_or(&0);
        let c = *p.get(2).unwrap_or(&0);
        out.push(B64[(a >> 2) as usize] as char);
        out.push(B64[(((a & 3) << 4) | (b >> 4)) as usize] as char);
        out.push(if p.len() > 1 {
            B64[(((b & 15) << 2) | (c >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if p.len() > 2 {
            B64[(c & 63) as usize] as char
        } else {
            '='
        });
    }
    s.serialize_str(&out)
}
fn decode_bytes(s: &str) -> Result<Vec<u8>, String> {
    let b = s.as_bytes();
    if b.len() > MAX_ENCODED_IMAGE.div_ceil(3) * 4 {
        return Err("imported image base64 exceeds encoded image limit".into());
    }
    if b.len() % 4 != 0 {
        return Err("invalid image base64 length".into());
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    let v = |x: u8| -> Result<u8, String> {
        match x {
            b'A'..=b'Z' => Ok(x - b'A'),
            b'a'..=b'z' => Ok(x - b'a' + 26),
            b'0'..=b'9' => Ok(x - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("invalid image base64 character".into()),
        }
    };
    for (i, p) in b.chunks_exact(4).enumerate() {
        let last = i + 1 == b.len() / 4;
        let a = v(p[0])?;
        let c = v(p[1])?;
        out.push((a << 2) | (c >> 4));
        if p[2] == b'=' {
            if !last || p[3] != b'=' || c & 15 != 0 {
                return Err("invalid image base64 padding".into());
            }
            continue;
        }
        let d = v(p[2])?;
        out.push((c << 4) | (d >> 2));
        if p[3] == b'=' {
            if !last || d & 3 != 0 {
                return Err("invalid image base64 padding".into());
            }
            continue;
        }
        out.push((d << 6) | v(p[3])?);
    }
    Ok(out)
}
const MAX_ENCODED_IMAGE: usize = 512 * 1024 * 1024;
const MAX_JPEG_OUTPUT: usize = 256 * 1024 * 1024;
// Bound total PNG decode work separately from the full-frame JPEG allocation.
// This admits 8192² RGBA16 and 16384² RGBA8 within the existing pixel limit.
const MAX_PNG_OUTPUT: usize = 1024 * 1024 * 1024;
const MAX_IMAGE_DIMENSION: usize = 16384;
fn image_dimensions(w: usize, h: usize, max_pixels: usize) -> Result<(), String> {
    if w == 0
        || h == 0
        || w > MAX_IMAGE_DIMENSION
        || h > MAX_IMAGE_DIMENSION
        || w.checked_mul(h).is_none_or(|n| n > max_pixels)
    {
        return Err(format!(
            "imported image dimensions {w}x{h} exceed bounded decode admission (max {MAX_IMAGE_DIMENSION} per edge, {max_pixels} pixels)"
        ));
    }
    Ok(())
}
fn decode_image(mime: &str, b: &[u8]) -> Result<(), String> {
    if b.len() > MAX_ENCODED_IMAGE {
        return Err("imported encoded image exceeds 512 MiB limit".into());
    }
    match mime {
        "image/png" => {
            if !b.starts_with(b"\x89PNG\r\n\x1a\n")
                || b.len() < 33
                || b.get(12..16) != Some(b"IHDR")
            {
                return Err("malformed imported PNG header".into());
            }
            let w = u32::from_be_bytes(b[16..20].try_into().unwrap()) as usize;
            let h = u32::from_be_bytes(b[20..24].try_into().unwrap()) as usize;
            image_dimensions(w, h, MAX_IMAGE_DIMENSION * MAX_IMAGE_DIMENSION)?;
            if b.len() < 12 || b.get(b.len() - 8..b.len() - 4) != Some(b"IEND") {
                return Err("malformed imported PNG IEND/trailing data".into());
            }
            let decoder = png::Decoder::new_with_limits(
                std::io::Cursor::new(b),
                png::Limits {
                    bytes: MAX_ENCODED_IMAGE,
                },
            );
            let mut reader = decoder
                .read_info()
                .map_err(|e| format!("malformed imported PNG: {e}"))?;
            if reader.info().animation_control.is_some() {
                return Err("animated PNG is unsupported for imported material image".into());
            }
            if reader.output_buffer_size().is_none_or(|n| n > MAX_PNG_OUTPUT) {
                return Err("PNG decoded output exceeds 1 GiB limit".into());
            }
            // Keep the original file. Drain all scanlines, including every
            // Adam7 pass, before checking the remaining chunks and IEND.
            let malformed = |e| format!("malformed imported PNG: {e}");
            while reader.next_row().map_err(malformed)?.is_some() {}
            reader.finish().map_err(malformed)?;
        }
        "image/jpeg" => {
            if !b.starts_with(&[0xff, 0xd8, 0xff]) || !b.ends_with(&[0xff, 0xd9]) {
                return Err("malformed imported JPEG markers".into());
            }
            use zune_jpeg::{
                JpegDecoder,
                zune_core::{bytestream::ZCursor, options::DecoderOptions},
            };
            let options = DecoderOptions::default()
                .set_max_width(MAX_IMAGE_DIMENSION)
                .set_max_height(MAX_IMAGE_DIMENSION)
                .set_strict_mode(true)
                .jpeg_set_max_scans(64)
                .jpeg_set_max_metadata_size(64 * 1024 * 1024);
            let mut decoder = JpegDecoder::new_with_options(ZCursor::new(b), options);
            decoder
                .decode_headers()
                .map_err(|e| format!("malformed imported JPEG headers: {e:?}"))?;
            let info = decoder.info().ok_or("missing JPEG dimensions")?;
            image_dimensions(
                info.width as usize,
                info.height as usize,
                MAX_JPEG_OUTPUT / 4,
            )?;
            let size = decoder
                .output_buffer_size()
                .filter(|&n| n <= MAX_JPEG_OUTPUT)
                .ok_or("JPEG decoded output exceeds 256 MiB limit")?;
            let mut pixels = vec![0; size];
            decoder
                .decode_into(&mut pixels)
                .map_err(|e| format!("malformed imported JPEG: {e:?}"))?;
        }
        "image/ktx2" => return Err("KHR_texture_basisu / KTX2 image is unsupported".into()),
        _ => return Err(format!("unsupported imported image MIME {mime}")),
    }
    Ok(())
}
impl ImportedImage {
    pub fn new(mime_type: String, bytes: Vec<u8>) -> Result<Self, String> {
        decode_image(&mime_type, &bytes)?;
        let id = format!("{:x}", Sha256::digest(&bytes));
        let validated = (id.clone(), mime_type.clone());
        Ok(Self {
            id,
            mime_type,
            bytes: bytes.into(),
            validated,
        })
    }
    pub fn validate(&self) -> Result<(), String> {
        // Constructor/Deserialize proves a bounded decode. Public fields remain readable;
        // reject changed bytes, MIME or id without trusting a caller-supplied digest.
        if self.bytes.len() > MAX_ENCODED_IMAGE
            || self.validated.0 != self.id
            || self.validated.1 != self.mime_type
            || format!("{:x}", Sha256::digest(&self.bytes)) != self.id
        {
            return Err("imported image SHA/MIME integrity mismatch".into());
        }
        Ok(())
    }
}
impl TryFrom<ImageWire> for ImportedImage {
    type Error = String;
    fn try_from(w: ImageWire) -> Result<Self, String> {
        let made = Self::new(w.mime_type, decode_bytes(&w.bytes)?)?;
        if made.id != w.id {
            return Err("imported image sha256 mismatch".into());
        }
        Ok(made)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportedSampler {
    pub wrap_s: u32,
    pub wrap_t: u32,
    pub min_filter: Option<u32>,
    pub mag_filter: Option<u32>,
}
impl Default for ImportedSampler {
    fn default() -> Self {
        Self {
            wrap_s: 10497,
            wrap_t: 10497,
            min_filter: None,
            mag_filter: None,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportedTextureTransform {
    pub offset: [f32; 2],
    pub scale: [f32; 2],
    pub rotation: f32,
    pub tex_coord: Option<u32>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportedTextureBinding {
    pub image: ImportedImage,
    pub sampler: ImportedSampler,
    pub tex_coord: u32,
    pub transform: Option<ImportedTextureTransform>,
    pub strength: Option<f32>,
}
impl ImportedTextureBinding {
    pub fn effective_tex_coord(&self) -> u32 {
        self.transform
            .and_then(|t| t.tex_coord)
            .unwrap_or(self.tex_coord)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportedSpecular {
    pub factor: f32,
    pub color_factor: [f32; 3],
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportedSheen {
    pub color_factor: [f32; 3],
    pub roughness_factor: f32,
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportedAnisotropy {
    pub strength: f32,
    pub rotation: f32,
}
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportedExtensions {
    pub clearcoat: Option<ClearcoatDef>,
    pub specular: Option<ImportedSpecular>,
    pub ior: Option<f32>,
    pub transmission: Option<f32>,
    pub sheen: Option<ImportedSheen>,
    pub anisotropy: Option<ImportedAnisotropy>,
    pub emissive_strength: Option<f32>,
    pub unlit: bool,
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportedMaterial {
    pub textures: BTreeMap<ImportedTextureRole, ImportedTextureBinding>,
    pub extensions: ImportedExtensions,
}
#[path = "imported_wire.rs"]
mod imported_wire;
fn unit(x: f32) -> bool {
    x.is_finite() && (0.0..=1.0).contains(&x)
}
fn unit3(x: [f32; 3]) -> bool {
    x.into_iter().all(unit)
}
impl ImportedMaterial {
    pub fn validate(&self) -> Result<(), String> {
        let mut seen = std::collections::HashSet::new();
        for b in self.textures.values() {
            let key = (
                b.image.bytes.as_ptr(),
                b.image.bytes.len(),
                b.image.id.as_str(),
                b.image.mime_type.as_str(),
            );
            if seen.insert(key) {
                b.image.validate()?;
            }
        }
        self.validate_metadata()
    }
    fn validate_metadata(&self) -> Result<(), String> {
        use ImportedTextureRole::*;
        let e = &self.extensions;
        if e.clearcoat
            .is_some_and(|c| !unit(c.factor) || !unit(c.roughness))
            || e.specular
                .is_some_and(|s| !unit(s.factor) || !unit3(s.color_factor))
            || e.sheen
                .is_some_and(|s| !unit3(s.color_factor) || !unit(s.roughness_factor))
            || e.anisotropy
                .is_some_and(|a| !unit(a.strength) || !a.rotation.is_finite())
            || e.ior.is_some_and(|v| !v.is_finite() || v < 1.0)
            || e.transmission.is_some_and(|v| !unit(v))
            || e.emissive_strength
                .is_some_and(|v| !v.is_finite() || v < 0.0)
        {
            return Err("invalid imported material extension factor".into());
        }
        for (&r, b) in &self.textures {
            let s = b.sampler;
            if !matches!(s.wrap_s, 33071 | 33648 | 10497)
                || !matches!(s.wrap_t, 33071 | 33648 | 10497)
                || s.min_filter
                    .is_some_and(|v| !matches!(v, 9728 | 9729 | 9984..=9987))
                || s.mag_filter.is_some_and(|v| !matches!(v, 9728 | 9729))
            {
                return Err(format!("{r:?}: invalid imported sampler"));
            }
            if b.tex_coord > 1 || b.effective_tex_coord() > 1 {
                return Err(format!(
                    "{r:?}: unsupported TEXCOORD_{}",
                    b.effective_tex_coord()
                ));
            }
            if let Some(t) = b.transform {
                if t.offset
                    .into_iter()
                    .chain(t.scale)
                    .chain([t.rotation])
                    .any(|x| !x.is_finite())
                {
                    return Err(format!("{r:?}: invalid KHR_texture_transform"));
                }
            }
            if b.strength.is_some_and(|v| match r {
                Normal | ClearcoatNormal => !v.is_finite(),
                Occlusion => !unit(v),
                _ => true,
            }) {
                return Err(format!("{r:?}: invalid texture strength"));
            }
            let parent = match r {
                Clearcoat | ClearcoatRoughness | ClearcoatNormal => e.clearcoat.is_some(),
                Transmission => e.transmission.is_some(),
                Specular | SpecularColor => e.specular.is_some(),
                SheenColor | SheenRoughness => e.sheen.is_some(),
                Anisotropy => e.anisotropy.is_some(),
                _ => true,
            };
            if !parent {
                return Err(format!("{r:?}: missing parent material extension"));
            }
        }
        Ok(())
    }
}
fn object<'a>(v: &'a Value, what: &str) -> Result<&'a serde_json::Map<String, Value>, String> {
    v.as_object()
        .ok_or_else(|| format!("{what}: expected object"))
}
fn opt_obj<'a>(v: &'a Value, k: &str) -> Result<Option<&'a Value>, String> {
    match v.get(k) {
        Some(x) => {
            object(x, k)?;
            Ok(Some(x))
        }
        None => Ok(None),
    }
}
fn f32_value(v: &Value, what: &str) -> Result<f32, String> {
    let x = v
        .as_f64()
        .ok_or_else(|| format!("{what}: expected number"))? as f32;
    if !x.is_finite() {
        return Err(format!("{what}: nonfinite number"));
    }
    Ok(x)
}
fn num(v: &Value, k: &str, d: f32) -> Result<f32, String> {
    match v.get(k) {
        Some(x) => f32_value(x, k),
        None => Ok(d),
    }
}
fn arr<const N: usize>(v: &Value, k: &str, d: [f32; N]) -> Result<[f32; N], String> {
    let Some(x) = v.get(k) else { return Ok(d) };
    let a = x
        .as_array()
        .filter(|a| a.len() == N)
        .ok_or_else(|| format!("{k}: expected {N} numbers"))?;
    let mut o = [0.; N];
    for (i, x) in a.iter().enumerate() {
        o[i] = f32_value(x, k)?;
    }
    Ok(o)
}
fn integer(v: &Value, what: &str) -> Result<u32, String> {
    v.as_u64()
        .and_then(|x| u32::try_from(x).ok())
        .ok_or_else(|| format!("{what}: expected unsigned integer"))
}
fn uint(v: &Value, k: &str, d: u32) -> Result<u32, String> {
    v.get(k)
        .map(|x| integer(x, k))
        .transpose()
        .map(|x| x.unwrap_or(d))
}
fn idx<'a>(doc: &'a Value, k: &str, i: u32) -> Result<&'a Value, String> {
    doc[k]
        .as_array()
        .and_then(|a| a.get(i as usize))
        .ok_or_else(|| format!("missing {k}[{i}]"))
}
fn extension_names(v: &Value, allowed: &[&str]) -> Result<(), String> {
    if let Some(e) = opt_obj(v, "extensions")? {
        for n in object(e, "extensions")?.keys() {
            if !allowed.contains(&n.as_str()) {
                return Err(format!("unsupported extension {n}"));
            }
        }
    }
    Ok(())
}
const EXT: &[&str] = &[
    "KHR_materials_clearcoat",
    "KHR_materials_specular",
    "KHR_materials_ior",
    "KHR_materials_transmission",
    "KHR_materials_sheen",
    "KHR_materials_anisotropy",
    "KHR_materials_emissive_strength",
    "KHR_materials_unlit",
];
fn texture_binding(
    doc: &Value,
    info: &Value,
    role: ImportedTextureRole,
    images: &mut HashMap<usize, ImportedImage>,
    resolve: &mut impl FnMut(usize, &Value) -> Result<(String, Vec<u8>), String>,
) -> Result<ImportedTextureBinding, String> {
    object(info, "textureInfo")?;
    extension_names(info, &["KHR_texture_transform"])?;
    let t = idx(doc, "textures", integer(&info["index"], "texture index")?)?;
    object(t, "texture")?;
    extension_names(t, &[])?;
    let i = integer(&t["source"], "image source")? as usize;
    let im = idx(doc, "images", i as u32)?;
    object(im, "image")?;
    extension_names(im, &[])?;
    let image = if let Some(b) = images.get(&i) {
        b.clone()
    } else {
        let (m, b) = resolve(i, im)?;
        let im = if let Some(old) = images
            .values()
            .find(|x| x.mime_type == m && x.bytes.as_ref() == b.as_slice())
        {
            old.clone()
        } else {
            ImportedImage::new(m, b)?
        };
        images.insert(i, im.clone());
        im
    };
    let sampler = if let Some(s) = t.get("sampler") {
        let v = idx(doc, "samplers", integer(s, "sampler index")?)?;
        object(v, "sampler")?;
        extension_names(v, &[])?;
        let out = ImportedSampler {
            wrap_s: uint(v, "wrapS", 10497)?,
            wrap_t: uint(v, "wrapT", 10497)?,
            min_filter: v
                .get("minFilter")
                .map(|x| integer(x, "minFilter"))
                .transpose()?,
            mag_filter: v
                .get("magFilter")
                .map(|x| integer(x, "magFilter"))
                .transpose()?,
        };
        if !matches!(out.wrap_s, 33071 | 33648 | 10497) {
            return Err("invalid sampler wrapS".into());
        }
        if !matches!(out.wrap_t, 33071 | 33648 | 10497) {
            return Err("invalid sampler wrapT".into());
        }
        if out
            .min_filter
            .is_some_and(|v| !matches!(v, 9728 | 9729 | 9984..=9987))
        {
            return Err("invalid sampler minFilter".into());
        }
        if out.mag_filter.is_some_and(|v| !matches!(v, 9728 | 9729)) {
            return Err("invalid sampler magFilter".into());
        }
        out
    } else {
        ImportedSampler::default()
    };
    let transform = if let Some(v) = info["extensions"].get("KHR_texture_transform") {
        object(v, "KHR_texture_transform")?;
        extension_names(v, &[])?;
        Some(ImportedTextureTransform {
            offset: arr(v, "offset", [0.; 2])?,
            scale: arr(v, "scale", [1.; 2])?,
            rotation: num(v, "rotation", 0.)?,
            tex_coord: v
                .get("texCoord")
                .map(|x| integer(x, "KHR_texture_transform.texCoord"))
                .transpose()?,
        })
    } else {
        None
    };
    let strength = match role {
        ImportedTextureRole::Normal | ImportedTextureRole::ClearcoatNormal => info
            .get("scale")
            .map(|x| f32_value(x, "normal scale"))
            .transpose()?,
        ImportedTextureRole::Occlusion => info
            .get("strength")
            .map(|x| f32_value(x, "occlusion strength"))
            .transpose()?,
        _ => None,
    };
    Ok(ImportedTextureBinding {
        image,
        sampler,
        tex_coord: uint(info, "texCoord", 0)?,
        transform,
        strength,
    })
}
/// Parse every source material before mutation. The resolver is invoked once per source image index.
/// Raw GLB callers resolve only actual embedded images; path-based callers resolve captured allowed local buffers.
pub fn parse_materials(
    doc: &Value,
    mut resolve: impl FnMut(usize, &Value) -> Result<(String, Vec<u8>), String>,
) -> Result<Vec<MaterialDef>, String> {
    use ImportedTextureRole::*;
    let mut out = Vec::new();
    let mut images = HashMap::new();
    if let Some(req) = doc.get("extensionsRequired") {
        for n in req.as_array().ok_or("extensionsRequired must be array")? {
            let s = n.as_str().ok_or("extensionsRequired name must be string")?;
            if !EXT.contains(&s) && s != "KHR_texture_transform" {
                return Err(format!("unsupported required extension {s}"));
            }
        }
    }
    let empty = Vec::new();
    let mats = match doc.get("materials") {
        Some(v) => v.as_array().ok_or("materials must be array")?,
        None => &empty,
    };
    for (i, m) in mats.iter().enumerate() {
        let name = m.get("name").and_then(Value::as_str).unwrap_or("mat");
        let parse = || format!("material {i} '{name}'");
        let res = (|| -> Result<MaterialDef, String> {
            object(m, "material")?;
            extension_names(m, EXT)?;
            let null = Value::Null;
            let p = opt_obj(m, "pbrMetallicRoughness")?.unwrap_or(&null);
            extension_names(p, &[])?;
            let mut imported = ImportedMaterial::default();
            let mut slot = |v: &Value, k: &str, r: ImportedTextureRole| -> Result<(), String> {
                if let Some(info) = v.get(k) {
                    let b = texture_binding(doc, info, r, &mut images, &mut resolve)
                        .map_err(|e| format!("{k}: {e}"))?;
                    imported.textures.insert(r, b);
                }
                Ok(())
            };
            slot(p, "baseColorTexture", BaseColor)?;
            slot(p, "metallicRoughnessTexture", MetallicRoughness)?;
            slot(m, "normalTexture", Normal)?;
            slot(m, "occlusionTexture", Occlusion)?;
            slot(m, "emissiveTexture", Emissive)?;
            let e = m.get("extensions").unwrap_or(&null);
            let mut ext = ImportedExtensions::default();
            if let Some(v) = opt_obj(e, "KHR_materials_clearcoat")? {
                extension_names(v, &[])?;
                ext.clearcoat = Some(ClearcoatDef {
                    factor: num(v, "clearcoatFactor", 0.)?,
                    roughness: num(v, "clearcoatRoughnessFactor", 0.)?,
                });
                slot(v, "clearcoatTexture", Clearcoat)?;
                slot(v, "clearcoatRoughnessTexture", ClearcoatRoughness)?;
                slot(v, "clearcoatNormalTexture", ClearcoatNormal)?;
            }
            if let Some(v) = opt_obj(e, "KHR_materials_specular")? {
                extension_names(v, &[])?;
                ext.specular = Some(ImportedSpecular {
                    factor: num(v, "specularFactor", 1.)?,
                    color_factor: arr(v, "specularColorFactor", [1.; 3])?,
                });
                slot(v, "specularTexture", Specular)?;
                slot(v, "specularColorTexture", SpecularColor)?;
            }
            if let Some(v) = opt_obj(e, "KHR_materials_ior")? {
                extension_names(v, &[])?;
                ext.ior = Some(num(v, "ior", 1.5)?);
            }
            if let Some(v) = opt_obj(e, "KHR_materials_transmission")? {
                extension_names(v, &[])?;
                ext.transmission = Some(num(v, "transmissionFactor", 0.)?);
                slot(v, "transmissionTexture", Transmission)?;
            }
            if let Some(v) = opt_obj(e, "KHR_materials_sheen")? {
                extension_names(v, &[])?;
                ext.sheen = Some(ImportedSheen {
                    color_factor: arr(v, "sheenColorFactor", [0.; 3])?,
                    roughness_factor: num(v, "sheenRoughnessFactor", 0.)?,
                });
                slot(v, "sheenColorTexture", SheenColor)?;
                slot(v, "sheenRoughnessTexture", SheenRoughness)?;
            }
            if let Some(v) = opt_obj(e, "KHR_materials_anisotropy")? {
                extension_names(v, &[])?;
                ext.anisotropy = Some(ImportedAnisotropy {
                    strength: num(v, "anisotropyStrength", 0.)?,
                    rotation: num(v, "anisotropyRotation", 0.)?,
                });
                slot(v, "anisotropyTexture", Anisotropy)?;
            }
            if let Some(v) = opt_obj(e, "KHR_materials_emissive_strength")? {
                extension_names(v, &[])?;
                ext.emissive_strength = Some(num(v, "emissiveStrength", 1.)?);
            }
            if let Some(v) = opt_obj(e, "KHR_materials_unlit")? {
                extension_names(v, &[])?;
                ext.unlit = true;
            }
            imported.extensions = ext;
            imported.validate_metadata()?;
            let base = arr(p, "baseColorFactor", [1.; 4])?;
            let metallic = num(p, "metallicFactor", 1.)?;
            let roughness = num(p, "roughnessFactor", 1.)?;
            let emissive = arr(m, "emissiveFactor", [0.; 3])?;
            if !base.into_iter().all(unit)
                || !unit(metallic)
                || !unit(roughness)
                || !unit3(emissive)
            {
                return Err("material factor outside [0,1]".into());
            }
            let alpha_mode = match m
                .get("alphaMode")
                .map(|v| v.as_str().ok_or("alphaMode must be string"))
                .transpose()?
                .unwrap_or("OPAQUE")
            {
                "OPAQUE" => AlphaMode::Opaque,
                "BLEND" => AlphaMode::Blend,
                "MASK" => {
                    let c = num(m, "alphaCutoff", 0.5)?;
                    if c < 0. {
                        return Err("negative alphaCutoff".into());
                    }
                    AlphaMode::Mask { cutoff: c }
                }
                x => return Err(format!("unsupported alphaMode {x}")),
            };
            let double_sided = m
                .get("doubleSided")
                .map(|v| v.as_bool().ok_or("doubleSided must be bool"))
                .transpose()?
                .unwrap_or(false);
            let clearcoat = imported.extensions.clearcoat;
            let attached = !imported.textures.is_empty()
                || imported.extensions != ImportedExtensions::default();
            Ok(MaterialDef {
                id: name.to_string(),
                base_color: base,
                metallic,
                roughness,
                emissive,
                alpha_mode,
                clearcoat,
                double_sided,
                texture_id: None,
                imported: attached.then_some(imported),
            })
        })();
        out.push(res.map_err(|e| format!("{}: {e}", parse()))?);
    }
    for (mi, m) in doc["meshes"].as_array().into_iter().flatten().enumerate() {
        for (pi, p) in m["primitives"].as_array().into_iter().flatten().enumerate() {
            if let Some(v) = p.get("material") {
                let i = integer(v, "primitive material")? as usize;
                let mat = out
                    .get(i)
                    .ok_or_else(|| format!("mesh {mi} primitive {pi}: missing material {i}"))?;
                if let Some(m) = &mat.imported {
                    if p["attributes"]
                        .get("NORMAL")
                        .and_then(Value::as_u64)
                        .is_none()
                    {
                        return Err(format!(
                            "material '{}', mesh {mi} primitive {pi}: missing source NORMAL (strict imported material shading cannot be preserved)",
                            mat.id
                        ));
                    }
                    for (r, b) in &m.textures {
                        let uv = format!("TEXCOORD_{}", b.effective_tex_coord());
                        if p["attributes"].get(&uv).and_then(Value::as_u64).is_none() {
                            return Err(format!(
                                "material '{}' {r:?}, mesh {mi} primitive {pi}: missing {uv}",
                                mat.id
                            ));
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

impl MaterialDef {
    /// Validates an immutable imported/strict material before scene mutation or export.
    pub fn validate_imported(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("material identifier cannot be empty".into());
        }
        if self.texture_id.is_some() {
            return Err("immutable imported material may not use legacy texture_id".into());
        }
        if !self.base_color.into_iter().all(unit)
            || !unit(self.metallic)
            || !unit(self.roughness)
            || !unit3(self.emissive)
        {
            return Err("invalid imported material core factor".into());
        }
        if let AlphaMode::Mask { cutoff } = self.alpha_mode {
            if !cutoff.is_finite() || cutoff < 0. {
                return Err("invalid imported alphaCutoff".into());
            }
        }
        if self
            .clearcoat
            .is_some_and(|c| !unit(c.factor) || !unit(c.roughness))
        {
            return Err("invalid clearcoat factors".into());
        }
        if let Some(m) = &self.imported {
            m.validate()?;
            if m.extensions.clearcoat != self.clearcoat {
                return Err("conflicting imported clearcoat factors".into());
            }
        }
        Ok(())
    }
}

/// Reject duplicate keys recursively before semantic parse; no ambiguous last-write-wins.
pub fn parse_unique_json(bytes: &[u8]) -> Result<Value, String> {
    struct Unique(Value);
    impl<'de> Deserialize<'de> for Unique {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            use serde::de::{self, MapAccess, SeqAccess, Visitor};
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Unique;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    write!(f, "a JSON value with unique object keys")
                }
                fn visit_bool<E: de::Error>(self, v: bool) -> Result<Unique, E> {
                    Ok(Unique(Value::Bool(v)))
                }
                fn visit_i64<E: de::Error>(self, v: i64) -> Result<Unique, E> {
                    Ok(Unique(v.into()))
                }
                fn visit_u64<E: de::Error>(self, v: u64) -> Result<Unique, E> {
                    Ok(Unique(v.into()))
                }
                fn visit_f64<E: de::Error>(self, v: f64) -> Result<Unique, E> {
                    serde_json::Number::from_f64(v)
                        .map(|n| Unique(Value::Number(n)))
                        .ok_or_else(|| E::custom("nonfinite JSON number"))
                }
                fn visit_str<E: de::Error>(self, v: &str) -> Result<Unique, E> {
                    Ok(Unique(Value::String(v.into())))
                }
                fn visit_string<E: de::Error>(self, v: String) -> Result<Unique, E> {
                    Ok(Unique(Value::String(v)))
                }
                fn visit_none<E: de::Error>(self) -> Result<Unique, E> {
                    Ok(Unique(Value::Null))
                }
                fn visit_unit<E: de::Error>(self) -> Result<Unique, E> {
                    Ok(Unique(Value::Null))
                }
                fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Unique, A::Error> {
                    let mut v = Vec::new();
                    while let Some(Unique(x)) = a.next_element()? {
                        v.push(x)
                    }
                    Ok(Unique(Value::Array(v)))
                }
                fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Unique, A::Error> {
                    let mut v = serde_json::Map::new();
                    while let Some(k) = a.next_key::<String>()? {
                        if v.contains_key(&k) {
                            return Err(de::Error::custom(format!("duplicate JSON key '{k}'")));
                        }
                        let Unique(x) = a.next_value()?;
                        v.insert(k, x);
                    }
                    Ok(Unique(Value::Object(v)))
                }
            }
            d.deserialize_any(V)
        }
    }
    serde_json::from_slice::<Unique>(bytes)
        .map(|v| v.0)
        .map_err(|e| e.to_string())
}
