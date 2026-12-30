//! Texture sizes from real size: pixels per metre of surface, never larger than the source.
use crate::glb::{for_each, list, named_texture_slots, texture_infos, Doc};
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

/// Each texture binding can select a different set, even in a single material.
struct Binding {
    image: usize,
    set: u64,
    area_scale: f64,
}

/// UV coverage before a slot's own transform. The scene's first UV channel
/// has already been scaled for simplification on raw integer meshes. Read
/// those stored values once per set to avoid applying a different slot's scale.
fn uv_area(d: &Doc, p: &crate::scene::Prim, attrs: &Value, set: u64) -> Result<f64, String> {
    let key = format!("TEXCOORD_{set}");
    let Some(id) = attrs[&key].as_u64() else {
        // Missing UV0 has its own rule in the ship report.
        if set == 0 { return Ok(0.0); }
        return Err(format!("a textured mesh needs {key} but does not have it"));
    };
    let acc = &d.json["accessors"][id as usize];
    if acc["type"] != "VEC2" {
        return Err(format!("{key} must contain two numbers per vertex"));
    }
    let stored;
    let coords = if set == 0 && (acc["componentType"] == 5126 || acc["normalized"] == true) {
        p.uvs.as_slice()
    } else {
        stored = d.floats(id as usize)?.0;
        stored.as_chunks::<2>().0
    };
    if coords.len() != p.positions.len() {
        return Err(format!("{key} has {} pairs for {} vertices", coords.len(), p.positions.len()));
    }
    Ok(p.indices.chunks_exact(3).map(|t| {
        let [a,b,c] = std::array::from_fn(|k| glam::Vec2::from(coords[t[k] as usize]));
        (b - a).perp_dot(c - a).abs() as f64
    }).sum())
}

/// UV area per square metre. The ratio cancels the triangle area factor 1/2.
/// Plan for the least dense actual use of a shared image, so a small copy or
/// a different material cannot reduce the detail on a larger panel.
fn coverage(d: &Doc, scene: &Scene, metres: f64) -> Result<BTreeMap<usize, (f64, MapRole)>, String> {
    let mut uses = BTreeMap::new();
    let mut materials = Vec::new();
    for m in list(&d.json, "materials") {
        let mut bindings = Vec::new();
        texture_infos(&mut m.clone(), &mut |slot, info| {
            let Some(t) = info["index"].as_u64() else { return };
            let tex = &d.json["textures"][t as usize];
            let Some(index) = tex["source"].as_u64().or_else(|| tex.pointer("/extensions/KHR_texture_basisu/source").and_then(Value::as_u64)) else { return };
            let image = index as usize;
            let transform = &info["extensions"]["KHR_texture_transform"];
            let set = transform["texCoord"].as_u64().or_else(|| info["texCoord"].as_u64()).unwrap_or(0);
            // Offset and rotation do not change area. Reflection changes its sign only.
            let scale = |i: usize| transform["scale"][i].as_f64().unwrap_or(1.0);
            bindings.push(Binding { image, set, area_scale: (scale(0) * scale(1)).abs() });
            uses.entry(image).or_insert((0.0, role(slot)));
        });
        materials.push(bindings);
    }
    let mut largest = BTreeMap::<(usize, usize), f64>::new();
    for n in &scene.nodes {
        let Some(mesh) = n.mesh else { continue };
        for (pi, p) in scene.meshes[mesh].iter().enumerate() {
            if p.material.and_then(|m| materials.get(m)).is_none_or(Vec::is_empty) { continue; }
            let mut area = 0.0;
            for t in p.indices.chunks_exact(3) {
                let [a, b, c] = std::array::from_fn(|k| p.positions[t[k] as usize]);
                let ab = n.world.transform_vector3(b - a);
                let ac = n.world.transform_vector3(c - a);
                area += ab.cross(ac).length() as f64;
            }
            let entry = largest.entry((mesh, pi)).or_default();
            *entry = entry.max(area * metres * metres);
        }
    }
    for ((mesh, pi), surface) in largest {
        let p = &scene.meshes[mesh][pi];
        let attrs = &d.json["meshes"][mesh]["primitives"][pi]["attributes"];
        let mut areas = BTreeMap::new();
        for binding in &materials[p.material.unwrap()] {
            let area = match areas.entry(binding.set) {
                std::collections::btree_map::Entry::Occupied(e) => *e.get(),
                std::collections::btree_map::Entry::Vacant(e) => *e.insert(uv_area(d, p, attrs, binding.set)?),
            };
            if surface <= 0.0 { continue; }
            let ratio = area * binding.area_scale / surface;
            let required = &mut uses.get_mut(&binding.image).unwrap().0;
            if ratio > 0.0 && (*required == 0.0 || ratio < *required) {
                *required = ratio;
            }
        }
    }
    Ok(uses)
}

pub fn plan(d: &Doc, scene: &Scene, kind: &Kind, metres_per_unit: f64) -> Result<Vec<Image>, String> {
    let uses = coverage(d, scene, metres_per_unit)?;
    uses.into_iter()
        .collect::<Vec<_>>()
        .into_par_iter()
        .map(|(index, (ratio, role))| {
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
            let per_pixel = ratio.sqrt();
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

mod resize;
use resize::resize;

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
        let full = if (w, h) == (img.width, img.height) { Cow::Borrowed(&img.rgba) } else { Cow::Owned(resize(img, w, h)) };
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
