//! Texture sizes from real size: pixels per metre of surface, never larger than the source.
use crate::glb::{for_each, list, named_texture_slots, Doc};
use crate::profile::Kind;
use crate::scene::Scene;
use rayon::prelude::*;
use reze_ktx::{decode_png_to_rgba, encode_normal_to_bc5, encode_rgba_to_ktx2, encode_rgba_to_png, EncodeOptions, MapRole};
use reze_types::TextureFormat;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;

pub struct Image {
    pub index: usize,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// the source file when it was a JPEG (a scan's own map)
    pub jpeg: Option<Vec<u8>>,
    pub role: MapRole,
    /// size chosen for the closest level
    pub size: (u32, u32),
    /// pixels per metre at that size
    pub density: f64,
}

fn role(slot: &str) -> MapRole {
    match slot {
        "normalTexture" | "clearcoatNormalTexture" => MapRole::Normal,
        "baseColorTexture" | "emissiveTexture" | "sheenColorTexture" | "specularColorTexture"
        | "diffuseTexture" | "specularGlossinessTexture" | "diffuseTransmissionColorTexture" => MapRole::Color,
        _ => MapRole::Data,
    }
}

// Keep the original index for the first role. Each additional role shares
// one new descriptor, still pointing at the same source bytes until encoding.
fn assign(
    slot: &mut Value,
    role: MapRole,
    entries: &mut Vec<Value>,
    copies: &mut [Vec<(MapRole, usize)>],
) -> Option<()> {
    let source = usize::try_from(slot.as_u64()?).ok()?;
    let roles = copies.get_mut(source)?;
    let index = if let Some((_, index)) = roles.iter().find(|(r, _)| role == *r) {
        *index
    } else {
        let index = if roles.is_empty() {
            source
        } else {
            entries.push(entries[source].clone());
            entries.len() - 1
        };
        roles.push((role, index));
        index
    };
    if index != source {
        *slot = json!(index);
    }
    Some(())
}

/// A glTF texture, or separate textures with different samplers, can share
/// one image. Normal filtering and color transfer need independent encodings.
pub(crate) fn split_roles(d: &mut Doc) -> Result<(), String> {
    let Some(textures) = d.json.get_mut("textures").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let mut textures = std::mem::take(textures);
    let mut bindings = vec![Vec::new(); textures.len()];
    let mut valid = true;
    for_each(&mut d.json, "materials", |m| {
        named_texture_slots(m, &mut |slot, index| {
            valid &= assign(index, role(slot), &mut textures, &mut bindings).is_some();
        });
    });
    if !valid {
        return Err("a material references a missing texture".into());
    }
    let mut copies = vec![Vec::new(); list(&d.json, "images").len()];
    for &(role, t) in bindings.iter().flatten() {
        let tex = &mut textures[t];
        let path = if tex.get("source").is_some() { "/source" } else { "/extensions/KHR_texture_basisu/source" };
        // A texture with no source of its own (WebP extension only, a sampler only) has no image to copy.
        let Some(source) = tex.pointer_mut(path) else { continue };
        let images = d.json["images"].as_array_mut().ok_or("missing texture images")?;
        assign(source, role, images, &mut copies).ok_or("texture references a missing image")?;
    }
    d.json["textures"] = Value::Array(textures);
    Ok(())
}

pub fn plan(d: &Doc, scene: &Scene, kind: &Kind, metres_per_unit: f64) -> Result<Vec<Image>, String> {
    // surface area and UV area per material, at full detail
    let mut areas = vec![(0.0f64, 0.0f64); list(&d.json, "materials").len()];
    for n in &scene.nodes {
        for p in n.mesh.map_or(&[][..], |m| &scene.meshes[m]) {
            let Some(area) = p.material.and_then(|m| areas.get_mut(m)) else { continue };
            if p.uvs.is_empty() {
                continue;
            }
            for t in p.indices.chunks_exact(3) {
                let q: [glam::Vec3; 3] = std::array::from_fn(|k| n.world.transform_point3(p.positions[t[k] as usize]));
                let u: [glam::Vec2; 3] = std::array::from_fn(|k| p.uvs[t[k] as usize].into());
                area.0 += (q[1] - q[0]).cross(q[2] - q[0]).length() as f64 / 2.0 * metres_per_unit * metres_per_unit;
                area.1 += (u[1] - u[0]).perp_dot(u[2] - u[0]).abs() as f64 / 2.0;
            }
        }
    }
    // image -> (surface, UV area, role)
    let mut uses: BTreeMap<usize, (f64, f64, MapRole)> = BTreeMap::new();
    for (mi, m) in list(&d.json, "materials").iter().enumerate() {
        let mut m = m.clone();
        named_texture_slots(&mut m, &mut |slot, t| {
            let Some(index) = t.as_u64() else { return };
            let tex = &d.json["textures"][index as usize];
            let Some(img) = tex["source"].as_u64().or_else(|| tex.pointer("/extensions/KHR_texture_basisu/source").and_then(Value::as_u64)) else { return };
            let role = role(slot);
            let e = uses.entry(img as usize).or_insert((0.0, 0.0, role));
            e.0 += areas[mi].0;
            e.1 += areas[mi].1;
        });
    }
    uses.into_iter()
        .collect::<Vec<_>>()
        .into_par_iter()
        .map(|(index, (surface, uv, role))| {
            let img = &d.json["images"][index];
            let view = img["bufferView"].as_u64().ok_or("a texture is not inside the .glb; export a self-contained file")?;
            let view = &d.json["bufferViews"][view as usize];
            let at = view["byteOffset"].as_u64().unwrap_or(0) as usize;
            let len = view["byteLength"].as_u64().unwrap_or(0) as usize;
            let bytes = d.bin.get(at..at + len).ok_or("a texture points outside the file")?;
            if img["mimeType"] != "image/png" && img["mimeType"] != "image/jpeg" {
                return Err(format!("texture {index} is {}; only PNG sources are supported, convert it", img["mimeType"]));
            }
            let (width, height, rgba) = decode_png_to_rgba(bytes).map_err(|e| format!("texture {index}: {e}"))?;
            // pixels per metre = sqrt(UV area / surface area) * size
            let per_pixel = if surface > 0.0 { (uv / surface).sqrt() } else { 0.0 };
            let fit = |full: u32| {
                let wanted = if per_pixel > 0.0 { (kind.px_per_m / per_pixel).ceil() } else { full as f64 };
                let ceiling = (1u32 << full.max(1).ilog2()).min(kind.texture_max);
                (wanted.min(ceiling as f64).max(1.0) as u32).next_power_of_two().clamp(kind.texture_min.min(ceiling), ceiling)
            };
            let size = (fit(width), fit(height));
            let density = per_pixel * (size.0 as f64 * size.1 as f64).sqrt();
            let jpeg = (img["mimeType"] == "image/jpeg").then(|| bytes.to_vec());
            Ok(Image { index, width, height, rgba, jpeg, role, size, density })
        })
        .collect()
}

/// Area average; good for shrinking.
fn resize(img: &Image, w: u32, h: u32) -> Vec<u8> {
    let (sw, sh) = (img.width as usize, img.height as usize);
    let mut out = vec![0u8; (w * h * 4) as usize];
    out.par_chunks_mut(w as usize * 4).enumerate().for_each(|(y, row)| {
        let (y0, y1) = (y * sh / h as usize, ((y + 1) * sh).div_ceil(h as usize));
        for x in 0..w as usize {
            let (x0, x1) = (x * sw / w as usize, ((x + 1) * sw).div_ceil(w as usize));
            let mut sum = [0u32; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    for k in 0..4 {
                        sum[k] += img.rgba[(sy * sw + sx) * 4 + k] as u32;
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            let mut px = sum.map(|s| ((s + n / 2) / n) as u8);
            if img.role == MapRole::Normal {
                let v = glam::Vec3::new(px[0] as f32, px[1] as f32, px[2] as f32) / 127.5 - glam::Vec3::ONE;
                let v = (v.normalize_or(glam::Vec3::Z) + glam::Vec3::ONE) * 127.5;
                px = [v.x.round() as u8, v.y.round() as u8, v.z.round() as u8, px[3]];
            }
            row[x * 4..x * 4 + 4].copy_from_slice(&px);
        }
    });
    out
}

/// Side of the patches a loss is looked for in: a small sign must not drown in a large plain wall.
const PATCH: usize = 16;

/// The largest change, of 255, that `small` drawn at the size of `full` makes in any patch and channel.
fn change(full: &[u8], w: u32, h: u32, small: &[u8], sw: u32, sh: u32) -> f64 {
    let (w, h, sw, sh) = (w as usize, h as usize, sw as usize, sh as usize);
    // where a pixel falls between two of the small picture's, and how far
    let between = |at: usize, of: usize, small: usize| {
        let p = ((at as f32 + 0.5) * small as f32 / of as f32 - 0.5).clamp(0.0, (small - 1) as f32);
        (p as usize, (p as usize + 1).min(small - 1), p.fract())
    };
    let xs: Vec<_> = (0..w).map(|x| between(x, w, sw)).collect();
    (0..h.div_ceil(PATCH))
        .into_par_iter()
        .map(|py| {
            let mut sums = vec![([0.0f64; 4], 0u32); w.div_ceil(PATCH)];
            for y in py * PATCH..((py + 1) * PATCH).min(h) {
                let (y0, y1, ky) = between(y, h, sh);
                for (x, &(x0, x1, kx)) in xs.iter().enumerate() {
                    let sum = &mut sums[x / PATCH];
                    for k in 0..4 {
                        let at = |x: usize, y: usize| small[(y * sw + x) * 4 + k] as f32;
                        let (top, low) = (at(x0, y0) + (at(x1, y0) - at(x0, y0)) * kx, at(x0, y1) + (at(x1, y1) - at(x0, y1)) * kx);
                        let off = (top + (low - top) * ky - full[(y * w + x) * 4 + k] as f32) as f64;
                        sum.0[k] += off * off;
                    }
                    sum.1 += 1;
                }
            }
            sums.iter().flat_map(|(s, n)| s.map(|v| (v / *n as f64).sqrt())).fold(0.0, f64::max)
        })
        .reduce(|| 0.0, f64::max)
}

/// Halve every picture, one way or both, as long as no patch of it changes by more than `loss` of 255.
pub fn spare(images: &mut [Image], loss: f64, min: u32) {
    images.par_iter_mut().for_each(|img| {
        // a slope that is off by little already bends a highlight
        let loss = if img.role == MapRole::Normal { loss * 0.5 } else { loss };
        let (w, h) = img.size;
        let full = resize(img, w, h);
        let fits = |(sw, sh): (u32, u32)| sw >= min.min(w) && sh >= min.min(h) && change(&full, w, h, &resize(img, sw, sh), sw, sh) <= loss;
        let mut size = img.size;
        while let Some(next) = [(size.0 / 2, size.1 / 2), (size.0 / 2, size.1), (size.0, size.1 / 2)].into_iter().find(|s| s.0 > 0 && s.1 > 0 && fits(*s)) {
            size = next;
        }
        img.size = size;
    });
}

pub fn level_size(img: &Image, level: usize, min: u32) -> (u32, u32) {
    let half = |s: u32| s.checked_shr(level as u32).unwrap_or(0).max(min.min(s));
    (half(img.size.0), half(img.size.1))
}

/// Encode every image for every level wanted. `normals`: the format of normal pictures, empty for `format`.
/// Result is [level][image].
pub fn encode(images: &[Image], levels: usize, format: &str, normals: &str, min: u32) -> Result<Vec<Vec<Vec<u8>>>, String> {
    let mut jobs: Vec<(usize, (u32, u32))> = (0..levels).flat_map(|l| images.iter().enumerate().map(move |(i, img)| (i, level_size(img, l, min)))).collect();
    jobs.sort_unstable();
    jobs.dedup();
    let mut done: BTreeMap<(usize, (u32, u32)), Vec<u8>> = jobs
        .into_par_iter()
        .map(|(i, (w, h))| {
            let img = &images[i];
            let rgba = if (w, h) == (img.width, img.height) { Cow::Borrowed(&img.rgba) } else { Cow::Owned(resize(img, w, h)) };
            let fmt = match format {
                "ktx2_uastc" => Some(TextureFormat::Ktx2Uastc),
                "ktx2_etc1s" => Some(TextureFormat::Ktx2Etc1s),
                "ktx2_bc7" => Some(TextureFormat::Ktx2Bc7),
                _ => None,
            };
            let bytes = match fmt {
                _ if img.role == MapRole::Normal && normals == "ktx2_bc5" => encode_normal_to_bc5(&rgba, w, h),
                Some(f) => encode_rgba_to_ktx2(&rgba, w, h, f, EncodeOptions::for_role(img.role)),
                // a JPEG source stays a JPEG; untouched, it stays byte for byte
                None => match &img.jpeg {
                    Some(file) if (w, h) == (img.width, img.height) => Ok(file.clone()),
                    Some(_) if img.role != MapRole::Normal => {
                        let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
                        reze_tex::picture::encode_jpeg(w, h, &rgb)
                    }
                    _ => encode_rgba_to_png(&rgba, w, h),
                },
            };
            Ok(((i, (w, h)), bytes.map_err(|e| format!("texture {}: {e}", img.index))?))
        })
        .collect::<Result<_, String>>()?;
    // the last level that uses a file takes it, earlier ones copy it
    let last = |img: &Image, l: usize| (l + 1..levels).all(|k| level_size(img, k, min) != level_size(img, l, min));
    Ok((0..levels)
        .map(|l| {
            let file = |(i, img): (usize, &Image)| {
                let key = (i, level_size(img, l, min));
                let packed = if last(img, l) { done.remove(&key) } else { done.get(&key).cloned() };
                packed.expect("every size was packed above")
            };
            images.iter().enumerate().map(file).collect()
        })
        .collect())
}

/// Put one level's images into the document.
pub fn apply(d: &mut Doc, images: &[Image], encoded: &[Vec<u8>], format: &str) {
    let ktx = format != "png";
    for (img, bytes) in images.iter().zip(encoded) {
        let view = d.add_view(bytes);
        d.json["images"][img.index]["bufferView"] = json!(view);
        let plain = if reze_tex::picture::is_jpeg(bytes) { "image/jpeg" } else { "image/png" };
        d.json["images"][img.index]["mimeType"] = json!(if ktx { "image/ktx2" } else { plain });
    }
    if !ktx || images.is_empty() {
        return;
    }
    let count = list(&d.json, "textures").len();
    for t in 0..count {
        let tex = &mut d.json["textures"][t];
        let Some(source) = tex["source"].as_u64() else { continue };
        if images.iter().any(|i| i.index as u64 == source) {
            tex.as_object_mut().map(|o| o.remove("source"));
            tex["extensions"]["KHR_texture_basisu"] = json!({"source": source});
        }
    }
    for key in ["extensionsUsed", "extensionsRequired"] {
        if !list(&d.json, key).iter().any(|e| e == "KHR_texture_basisu") {
            d.push(key, json!("KHR_texture_basisu"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_slots_share_each_encoding_but_keep_their_own_samplers() {
        let mut d = Doc {
            json: json!({
                "images":[{"bufferView":0,"mimeType":"image/png"}],
                "textures":[{"source":0,"sampler":0},{"source":0,"sampler":1}],
                "materials":[{
                    "normalTexture":{"index":0},
                    "pbrMetallicRoughness":{"baseColorTexture":{"index":0},"metallicRoughnessTexture":{"index":0}},
                    "extensions":{
                        "KHR_materials_clearcoat":{"clearcoatNormalTexture":{"index":1},"clearcoatTexture":{"index":1}},
                        "KHR_materials_sheen":{"sheenColorTexture":{"index":1,"texCoord":1}}
                    },
                    "extras":{"unusedTexture":{"index":123}}
                }]
            }),
            bin: Vec::new(),
        };
        split_roles(&mut d).unwrap();
        assert_eq!(list(&d.json, "textures").len(), 6);
        assert_eq!(list(&d.json, "images").len(), 3);
        let m = &d.json["materials"][0];
        let texture = |slot: &str| &d.json["textures"][m.pointer(slot).unwrap()["index"].as_u64().unwrap() as usize];
        for (core, extension) in [
            ("/normalTexture", "/extensions/KHR_materials_clearcoat/clearcoatNormalTexture"),
            ("/pbrMetallicRoughness/baseColorTexture", "/extensions/KHR_materials_sheen/sheenColorTexture"),
            ("/pbrMetallicRoughness/metallicRoughnessTexture", "/extensions/KHR_materials_clearcoat/clearcoatTexture"),
        ] {
            assert_eq!(texture(core)["sampler"], 0);
            assert_eq!(texture(extension)["sampler"], 1);
            assert_eq!(texture(core)["source"], texture(extension)["source"]);
        }
        assert_eq!(m["extensions"]["KHR_materials_sheen"]["sheenColorTexture"]["texCoord"], 1);
        assert_eq!(m["extras"]["unusedTexture"]["index"], 123);
    }

    #[test]
    fn a_used_texture_without_a_source_is_left_alone() {
        let textures = json!([{"extensions":{"EXT_texture_webp":{"source":0}}},{"sampler":0}]);
        let mut d = Doc {
            json: json!({
                "images":[{"bufferView":0,"mimeType":"image/webp"}],
                "textures":textures.clone(),
                "materials":[{"normalTexture":{"index":0},"occlusionTexture":{"index":1}}]
            }),
            bin: Vec::new(),
        };
        split_roles(&mut d).unwrap();
        assert_eq!(d.json["textures"], textures);
        assert_eq!(list(&d.json, "images").len(), 1);
    }

    fn picture(w: u32, h: u32, role: MapRole, at: impl Fn(u32, u32) -> [u8; 3]) -> Image {
        let rgba = (0..w * h).flat_map(|i| { let c = at(i % w, i / w); [c[0], c[1], c[2], 255] }).collect();
        Image { index: 0, width: w, height: h, rgba, jpeg: None, role, size: (w, h), density: 0.0 }
    }

    #[test]
    fn only_pictures_that_lose_nothing_get_smaller() {
        let mut all = [
            picture(256, 256, MapRole::Color, |_, _| [90, 100, 110]),
            // soft from top to bottom only
            picture(256, 256, MapRole::Color, |_, y| [y as u8, 128, 0]),
            // one small mark on a plain wall
            picture(256, 256, MapRole::Color, |x, y| if (100..103).contains(&x) && (40..60).contains(&y) { [255; 3] } else { [30; 3] }),
            // stripes across
            picture(256, 256, MapRole::Data, |x, _| if x % 4 < 2 { [0; 3] } else { [200; 3] }),
        ];
        spare(&mut all, 2.0, 16);
        assert_eq!(all[0].size, (16, 16));
        assert!(all[1].size.0 == 16 && (16..256).contains(&all[1].size.1), "{:?}", all[1].size);
        assert_eq!(all[2].size, (256, 256));
        assert_eq!(all[3].size, (256, 16));
    }

    #[test]
    fn a_level_past_the_last_bit_is_the_smallest_size_not_a_panic() {
        let img = Image { index: 0, width: 256, height: 256, rgba: Vec::new(), jpeg: None, role: MapRole::Color, size: (256, 256), density: 0.0 };
        assert_eq!(level_size(&img, 40, 4), (4, 4));
    }
}
