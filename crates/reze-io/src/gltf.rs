//! .glb and .gltf: read into a Model, or repack into one .glb without losing anything.

use std::{borrow::Cow, path::{Path,PathBuf,Component},collections::HashMap,io::Read};

mod basis;
mod instances;

use glam::DMat4;
use rayon::prelude::*;
use serde_json::{json, Value};

use crate::{image_mime, map, Channel, Clip, Material, Mesh, Model, Node, Options, Prim, Skin, Up};

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// JSON and BIN chunk of a .glb.
fn chunks(b: &[u8]) -> Result<(&[u8], &[u8]), String> {
    if u32_at(b, 0) != Some(0x4654_6C67) || u32_at(b, 4) != Some(2) {
        return Err("not a glTF 2 binary file".into());
    }
    let (mut at, mut json, mut bin) = (12, None, &b[..0]);
    while let (Some(len), Some(kind)) = (u32_at(b, at), u32_at(b, at + 4)) {
        let data = b.get(at + 8..at + 8 + len as usize).ok_or("the file is cut short")?;
        match kind {
            0x4E4F_534A => json = Some(data),
            0x004E_4942 => bin = data,
            _ => {}
        }
        at += 8 + len as usize;
    }
    Ok((json.ok_or("no JSON chunk")?, bin))
}

fn base64(text: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' => continue,
            _ => return Err("bad base64 data".into()),
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

fn uri_bytes(uri: &str, dir: &Path) -> Result<Vec<u8>, String> {
    if let Some(rest) = uri.strip_prefix("data:") {
        return base64(rest.split_once("base64,").ok_or("only base64 data URIs are read")?.1);
    }
    let bytes = uri.as_bytes();
    let mut name = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| uri.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        name.push(hex.unwrap_or(bytes[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    let name = String::from_utf8_lossy(&name).into_owned();
    reze_files::used(dir.join(&name));
    std::fs::read(dir.join(&name)).map_err(|e| format!("cannot read '{name}' used by the file: {e}"))
}

struct Doc<'a> {
    root: Value,
    buffers: Vec<Cow<'a, [u8]>>,
}

fn open<'a>(file: &'a [u8], path: &Path) -> Result<Doc<'a>, String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let (json, bin) = if file.starts_with(b"glTF") { chunks(file)? } else { (file, &file[..0]) };
    let root: Value = serde_json::from_slice(json).map_err(|e| format!("bad JSON: {e}"))?;
    let mut buffers = Vec::new();
    for (i, b) in root["buffers"].as_array().into_iter().flatten().enumerate() {
        buffers.push(match b["uri"].as_str() {
            Some(uri) => Cow::Owned(uri_bytes(uri, dir)?),
            None if i == 0 => Cow::Borrowed(bin),
            None => return Err(format!("buffer {i} has no data")),
        });
    }
    Ok(Doc { root, buffers })
}

fn view<'a>(doc: &'a Doc, index: &Value) -> Result<(&'a [u8], usize), String> {
    let v = &doc.root["bufferViews"][index.as_u64().ok_or("an accessor has no data")? as usize];
    let buffer = doc.buffers.get(v["buffer"].as_u64().unwrap_or(0) as usize).ok_or("missing buffer")?;
    let from = v["byteOffset"].as_u64().unwrap_or(0) as usize;
    let len = v["byteLength"].as_u64().ok_or("missing bufferView")? as usize;
    let data = from.checked_add(len).and_then(|to| buffer.get(from..to)).ok_or("bufferView past the end of its buffer")?;
    Ok((data, v["byteStride"].as_u64().unwrap_or(0) as usize))
}

fn component_size(c: u64) -> Result<usize, String> {
    match c {
        5120 | 5121 => Ok(1),
        5122 | 5123 => Ok(2),
        5125 | 5126 => Ok(4),
        _ => Err(format!("unknown componentType {c}")),
    }
}

/// `count` elements of `width` numbers each, as `T`. Tightly packed data of the same type is copied.
fn read<T: bytemuck::Pod + Send + Sync>(doc: &Doc, index: &Value, width: usize, native: u64, one: impl Fn(&[u8], u64, bool) -> T + Sync) -> Result<Vec<T>, String> {
    let a = &doc.root["accessors"][index.as_u64().ok_or("missing accessor")? as usize];
    let count = a["count"].as_u64().ok_or("missing accessor")? as usize;
    let component = a["componentType"].as_u64().ok_or("accessor without componentType")?;
    let normalized = a["normalized"].as_bool().unwrap_or(false);
    let size = component_size(component)?;
    let element = size * width;
    let total = count.checked_mul(width).filter(|t| *t <= 1 << 30).ok_or("accessor is far too large")?;
    let mut out: Vec<T> = if a["bufferView"].is_null() {
        vec![T::zeroed(); total]
    } else {
        let (data, stride) = view(doc, &a["bufferView"])?;
        let data = data.get(a["byteOffset"].as_u64().unwrap_or(0) as usize..).ok_or("accessor past its bufferView")?;
        let step = if stride == 0 { element } else { stride };
        if step < element || count > 0 && (count - 1).checked_mul(step).and_then(|x| x.checked_add(element)).is_none_or(|need| need > data.len()) {
            return Err("accessor past the end of its bufferView".into());
        }
        if component == native && step == element && size == std::mem::size_of::<T>() {
            // one copy from the mapped file
            bytemuck::allocation::pod_collect_to_vec(&data[..count * element])
        } else {
            (0..total)
                .into_par_iter()
                .with_min_len(1 << 14)
                .map(|i| {
                    let from = i / width * step + i % width * size;
                    one(&data[from..from + size], component, normalized)
                })
                .collect()
        }
    };
    let sparse = &a["sparse"];
    if !sparse.is_null() {
        let n = sparse["count"].as_u64().unwrap_or(0) as usize;
        let (at, how) = (&sparse["indices"], sparse["indices"]["componentType"].as_u64().unwrap_or(0));
        if n == 0 || n > count || !matches!(how, 5121 | 5123 | 5125) {
            return Err("invalid sparse index type or count".into());
        }
        let (indices, _) = view(doc, &at["bufferView"])?;
        let (values, _) = view(doc, &sparse["values"]["bufferView"])?;
        let indices = indices.get(at["byteOffset"].as_u64().unwrap_or(0) as usize..).ok_or("bad sparse data")?;
        let values = values.get(sparse["values"]["byteOffset"].as_u64().unwrap_or(0) as usize..).ok_or("bad sparse data")?;
        let width_of_index = component_size(how)?;
        let mut previous = None;
        for k in 0..n {
            let i = integer(indices.get(k * width_of_index..(k + 1) * width_of_index).ok_or("bad sparse data")?, how) as usize;
            if i >= count || previous.is_some_and(|p| i <= p) {
                return Err("sparse indices must increase and stay within the accessor".into());
            }
            previous = Some(i);
            for j in 0..width {
                let v = values.get((k * width + j) * size..(k * width + j + 1) * size).ok_or("bad sparse data")?;
                *out.get_mut(i * width + j).ok_or("bad sparse index")? = one(v, component, normalized);
            }
        }
    }
    Ok(out)
}

fn integer(b: &[u8], component: u64) -> u32 {
    match component {
        5121 => b[0] as u32,
        5123 => u16::from_le_bytes([b[0], b[1]]) as u32,
        _ => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
    }
}

fn number(b: &[u8], component: u64, normalized: bool) -> f32 {
    let (v, max) = match component {
        5126 => return f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        5120 => (b[0] as i8 as f32, 127.0),
        5121 => (b[0] as f32, 255.0),
        5122 => (i16::from_le_bytes([b[0], b[1]]) as f32, 32767.0),
        5123 => (u16::from_le_bytes([b[0], b[1]]) as f32, 65535.0),
        _ => (integer(b, component) as f32, u32::MAX as f32),
    };
    if normalized {
        (v / max).max(-1.0)
    } else {
        v
    }
}

fn floats(doc: &Doc, index: &Value, width: usize) -> Result<Vec<f32>, String> {
    read(doc, index, width, 5126, number)
}

fn cast_floats<const N: usize>(flat: Vec<f32>) -> Vec<[f32; N]>
where
    [f32; N]: bytemuck::Pod,
{
    match bytemuck::allocation::try_cast_vec::<f32, [f32; N]>(flat) {
        Ok(arrays) => arrays,
        Err((_, flat)) => bytemuck::cast_slice::<f32, [f32; N]>(&flat).to_vec(),
    }
}

fn arrays<const N: usize>(doc: &Doc, index: &Value) -> Result<Vec<[f32; N]>, String>
where
    [f32; N]: bytemuck::Pod,
{
    // tightly packed floats go straight from the file into the result
    let a = &doc.root["accessors"][index.as_u64().ok_or("missing accessor")? as usize];
    if a["componentType"] == 5126 && a["sparse"].is_null() && !a["bufferView"].is_null() {
        let (data, stride) = view(doc, &a["bufferView"])?;
        let from = a["byteOffset"].as_u64().unwrap_or(0) as usize;
        let len = (a["count"].as_u64().unwrap_or(0) as usize).checked_mul(N * 4);
        if let Some(tight) = len.filter(|_| stride == 0 || stride == N * 4).and_then(|len| data.get(from..from.checked_add(len)?)) {
            return Ok(bytemuck::allocation::pod_collect_to_vec(tight));
        }
    }
    let flat = floats(doc, index, N)?;
    Ok(cast_floats::<N>(flat))
}

fn vec_of<const N: usize>(doc: &Doc, attribute: &Value) -> Result<Vec<[f32; N]>, String>
where
    [f32; N]: bytemuck::Pod,
{
    if attribute.is_null() {
        Ok(Vec::new())
    } else {
        arrays(doc, attribute)
    }
}

/// Only unsigned components have a valid decoding in `integer`. Check the
/// accessor before interpreting its bytes, including data supplied sparsely.
fn unsigned_stream(doc: &Doc, index: &Value, name: &str, shape: &str, allowed: &[u64]) -> Result<(), String> {
    let a = &doc.root["accessors"][index.as_u64().ok_or("missing accessor")? as usize];
    if a["type"] != shape || !a["componentType"].as_u64().is_some_and(|c| allowed.contains(&c))
        || a.get("normalized").is_some_and(|v| v.as_bool() != Some(false))
    {
        return Err(format!("{name} requires an unnormalized unsigned {shape} accessor"));
    }
    Ok(())
}

fn primitive(doc: &Doc, p: &Value) -> Result<Option<Prim>, String> {
    let at = &p["attributes"];
    if p["extensions"]["KHR_draco_mesh_compression"].is_object() {
        return Err("Draco-compressed meshes are not read; export without compression".into());
    }
    let mode = p["mode"].as_u64().unwrap_or(4);
    if !(4..=6).contains(&mode) || at["POSITION"].is_null() {
        return Ok(None);
    }
    let positions: Vec<[f32; 3]> = arrays(doc, &at["POSITION"])?;
    let colors = match &at["COLOR_0"] {
        Value::Null => Vec::new(),
        c if doc.root["accessors"][c.as_u64().unwrap_or(0) as usize]["type"] == "VEC3" => {
            arrays::<3>(doc, c)?.into_iter().map(|c| [c[0], c[1], c[2], 1.0]).collect()
        }
        c => arrays::<4>(doc, c)?,
    };
    let joints = if at["JOINTS_0"].is_null() {
        Vec::new()
    } else {
        unsigned_stream(doc, &at["JOINTS_0"], "JOINTS_0", "VEC4", &[5121, 5123])?;
        let flat: Vec<u16> = read(doc, &at["JOINTS_0"], 4, 5123, |b, c, _| integer(b, c) as u16)?;
        flat.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect()
    };
    let mut indices = match &p["indices"] {
        Value::Null => (0..positions.len() as u32).collect(),
        i => {
            unsigned_stream(doc, i, "indices", "SCALAR", &[5121, 5123, 5125])?;
            read(doc, i, 1, 5125, |b, c, _| integer(b, c))?
        }
    };
    if mode != 4 {
        let s = std::mem::take(&mut indices);
        for i in 2..s.len() {
            indices.extend(match (mode, i % 2) {
                (6, _) => [s[0], s[i - 1], s[i]],
                (5, 0) => [s[i - 2], s[i - 1], s[i]],
                _ => [s[i - 1], s[i - 2], s[i]],
            });
        }
    }
    indices.truncate(indices.len() / 3 * 3);
    Ok(Some(Prim {
        positions,
        normals: vec_of(doc, &at["NORMAL"])?,
        uvs: vec_of(doc, &at["TEXCOORD_0"])?,
        uvs1: vec_of(doc, &at["TEXCOORD_1"])?,
        colors,
        tangents: vec_of(doc, &at["TANGENT"])?,
        joints,
        weights: vec_of(doc, &at["WEIGHTS_0"])?,
        indices,
        material: p["material"].as_u64().map(|m| m as usize),
    }))
}

fn numbers<const N: usize>(v: &Value, or: [f64; N]) -> [f64; N] {
    match v.as_array() {
        Some(a) if a.len() == N => std::array::from_fn(|i| a[i].as_f64().unwrap_or(or[i])),
        _ => or,
    }
}

fn name(v: &Value, what: &str, i: usize) -> String {
    v["name"].as_str().map_or_else(|| format!("{what}{i}"), str::to_string)
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// Geometry users only need placements. Rebuilding an asset must also
/// account for instance data that an ordinary node cannot represent.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Use {
    Geometry,
    Rebuild,
    Repack,
}

pub(super) fn load(path: &Path, options: Options, usage: Use) -> Result<Model, String> {
    let file = map(path)?;
    let doc = open(&file, path)?;
    let (mut model, _) = read_model(&doc, path, options, file.starts_with(b"glTF"), false, usage)?;
    if usage == Use::Rebuild {
        model.warnings.extend(left_out(&doc.root));
    }
    Ok(model)
}

/// Static import places the default scene (first scene when unspecified).
/// Follow ordinary child edges. Detached MSFT_lod alternatives stay out
/// unless the scene explicitly places them.
/// Keep the source indices and mesh table for validation and repacking.
fn select_static_scene(root: &Value, model: &mut Model) -> Result<(), String> {
    let scenes = list(root, "scenes");
    // Files without a scene graph retain the loose-mesh fallback. Animated
    // graphs need the original mesh bindings for skins and weight channels.
    if scenes.is_empty() || model.nodes.is_empty() || !model.skins.is_empty() || !model.clips.is_empty() {
        return Ok(());
    }
    let index = |v: &Value| v.as_u64().and_then(|i| usize::try_from(i).ok());
    let scene = root.get("scene").map(|v| index(v).ok_or("invalid default scene")).transpose()?.unwrap_or(0);
    let selected = scenes.get(scene).ok_or("missing default scene")?;
    if !selected.is_object() || selected.get("nodes").is_some_and(|v| !v.is_array()) {
        return Err("invalid scene node list".into());
    }
    let nodes = list(root, "nodes");
    let mut active = vec![false; nodes.len()];
    let mut stack = Vec::new();
    for v in list(selected, "nodes") {
        let i = index(v).ok_or("invalid scene node")?;
        if model.nodes.get(i).ok_or("scene node out of range")?.parent.is_some() {
            return Err("scene root has a parent".into());
        }
        stack.push(i);
    }
    while let Some(i) = stack.pop() {
        if std::mem::replace(&mut active[i], true) {
            return Err("duplicate scene node".into());
        }
        // The parent pass has already checked every child index.
        for child in list(&nodes[i], "children") {
            stack.push(index(child).ok_or("bad child index")?);
        }
    }
    let mesh_count = model.meshes.len();
    for (node, placed) in model.nodes.iter_mut().zip(active) {
        // Leave an invalid binding for Model::check, even outside the scene.
        if !placed && node.mesh.is_some_and(|m| m < mesh_count) {
            node.mesh = None;
        }
    }
    Ok(())
}

fn model_from_doc(doc: &Doc<'_>, path: &Path, options: Options, is_glb: bool, strict_capture: bool) -> Result<Model, String> {
    read_model(doc, path, options, is_glb, strict_capture, Use::Geometry).map(|(model, _)| model)
}

fn read_model(doc: &Doc<'_>, path: &Path, options: Options, is_glb: bool, strict_capture: bool, usage: Use) -> Result<(Model, Vec<Option<usize>>), String> {
    let root = &doc.root;
    let dir = path.parent().unwrap_or(Path::new("."));
    for required in list(root, "extensionsRequired") {
        if matches!(required.as_str(), Some("EXT_meshopt_compression" | "KHR_draco_mesh_compression")) {
            return Err(format!("{required} is not read; export without compression"));
        }
    }
    let mut model = Model { format: if is_glb { "glb" } else { "gltf" }, units: "meters, Y up (glTF)".into(), ..Default::default() };

    // textures name images; the model keeps only images
    let mut image_of = Vec::new();
    if !strict_capture { for (i, image) in list(root, "images").iter().enumerate() {
        let data = match image["uri"].as_str() {
            Some(uri) if usage == Use::Repack => {
                let data = uri_bytes(uri, dir)?;
                if image_mime(&data).is_none() {
                    return Err(format!("image '{uri}' is not PNG or JPEG"));
                }
                Ok(data)
            }
            Some(uri) => uri_bytes(uri, dir),
            None => view(&doc, &image["bufferView"]).map(|(d, _)| d.to_vec()),
        };
        image_of.push(match data {
            Ok(d) if image_mime(&d).is_some() => model.texture_bytes(name(image, "image", i), d),
            _ => {
                model.warnings.push(format!("image {i} is not a PNG or JPEG that can be read"));
                None
            }
        });
    }
    }
    let texture = |t: &Value| -> Option<usize> {
        let source = &root["textures"][t["index"].as_u64()? as usize]["source"];
        *image_of.get(source.as_u64()? as usize)?
    };
    for (i, m) in list(root, "materials").iter().enumerate() {
        let pbr = &m["pbrMetallicRoughness"];
        let glow = m["extensions"]["KHR_materials_emissive_strength"]["emissiveStrength"].as_f64().unwrap_or(1.0);
        model.materials.push(Material {
            name: name(m, "material", i),
            base_color: numbers(&pbr["baseColorFactor"], [1.0; 4]).map(|v| v as f32),
            metallic: pbr["metallicFactor"].as_f64().unwrap_or(1.0) as f32,
            roughness: pbr["roughnessFactor"].as_f64().unwrap_or(1.0) as f32,
            emissive: numbers(&m["emissiveFactor"], [0.0; 3]).map(|v| (v * glow) as f32),
            alpha: match m["alphaMode"].as_str() {
                Some("MASK") => "MASK",
                Some("BLEND") => "BLEND",
                _ => "OPAQUE",
            },
            double_sided: m["doubleSided"].as_bool().unwrap_or(false),
            base_texture: texture(&pbr["baseColorTexture"]),
            metal_rough_texture: texture(&pbr["metallicRoughnessTexture"]),
            normal_texture: texture(&m["normalTexture"]),
            emissive_texture: texture(&m["emissiveTexture"]),
            occlusion_texture: texture(&m["occlusionTexture"]),
        });
    }
    model.meshes = list(root, "meshes")
        .par_iter()
        .enumerate()
        .map(|(i, m)| {
            let prims: Result<Vec<_>, String> = list(m, "primitives").par_iter().map(|p| primitive(&doc, p)).collect();
            Ok(Mesh { name: name(m, "mesh", i), prims: prims?.into_iter().flatten().collect() })
        })
        .collect::<Result<_, String>>()?;
    for (i, n) in list(root, "nodes").iter().enumerate() {
        let mut node = Node {
            name: name(n, "node", i),
            translation: numbers(&n["translation"], [0.0; 3]),
            rotation: numbers(&n["rotation"], [0.0, 0.0, 0.0, 1.0]),
            scale: numbers(&n["scale"], [1.0; 3]),
            mesh: n["mesh"].as_u64().map(|m| m as usize),
            skin: n["skin"].as_u64().map(|s| s as usize),
            parent: None,
        };
        if n["matrix"].is_array() {
            node.set_matrix(DMat4::from_cols_array(&numbers(&n["matrix"], DMat4::IDENTITY.to_cols_array())));
        }
        model.nodes.push(node);
    }
    for (p, n) in list(root, "nodes").iter().enumerate() {
        for child in list(n, "children") {
            let c = child.as_u64().ok_or("bad child index")? as usize;
            let node = model.nodes.get_mut(c).ok_or("child node out of range")?;
            if node.parent.replace(p).is_some() {
                return Err(format!("node {c} has two parents"));
            }
        }
    }
    for (i, s) in list(root, "skins").iter().enumerate() {
        let joints: Vec<usize> = list(s, "joints").iter().filter_map(|j| j.as_u64().map(|j| j as usize)).collect();
        if joints.iter().any(|&j| j >= model.nodes.len()) {
            return Err("a skin joint is out of range".into());
        }
        let inverse_bind = match &s["inverseBindMatrices"] {
            Value::Null => vec![DMat4::IDENTITY.to_cols_array().map(|v| v as f32); joints.len()],
            a => floats(&doc, a, 16)?.chunks_exact(16).map(|c| c.try_into().unwrap()).collect(),
        };
        model.skins.push(Skin { name: name(s, "skin", i), joints, inverse_bind });
    }
    for (i, a) in list(root, "animations").iter().enumerate() {
        let mut channels = Vec::new();
        for c in list(a, "channels") {
            let sampler = &a["samplers"][c["sampler"].as_u64().ok_or("animation channel without sampler")? as usize];
            let Some(node) = c["target"]["node"].as_u64() else { continue };
            let (path, width) = match c["target"]["path"].as_str() {
                Some("translation") => ("translation", 3),
                Some("rotation") => ("rotation", 4),
                Some("scale") => ("scale", 3),
                Some("weights") => ("weights", 1),
                _ => continue,
            };
            channels.push(Channel {
                node: node as usize,
                path,
                interpolation: match sampler["interpolation"].as_str() {
                    Some("STEP") => "STEP",
                    Some("CUBICSPLINE") => "CUBICSPLINE",
                    _ => "LINEAR",
                },
                times: floats(&doc, &sampler["input"], 1)?,
                values: floats(&doc, &sampler["output"], width)?,
            });
        }
        model.clips.push(Clip { name: name(a, "clip", i), channels });
    }
    select_static_scene(root, &mut model)?;
    instances::place(doc, &mut model, usage)?;
    if let Some(unit) = options.unit {
        model.units = format!("glTF scaled by {unit}");
    }
    if basis::changed(options) && model.nodes.is_empty() && list(root, "scenes").is_empty() {
        // Keep Model::placed's loose-mesh fallback when a units node is added.
        model.nodes.extend((0..model.meshes.len()).map(|i| Node { mesh: Some(i), ..Default::default() }));
    }
    model.add_root(options.unit.unwrap_or(1.0), options.up == Some(Up::Z));
    Ok((model, image_of))
}

// Keep external allocations and mapped BIN slices alive through the write.
// Buffer views are four-byte aligned, including after odd-sized images.
fn append<'a>(parts: &mut Vec<Cow<'a, [u8]>>, len: &mut usize, data: Cow<'a, [u8]>) -> usize {
    let from = *len;
    let pad = (4 - data.len() % 4) % 4;
    *len += data.len() + pad;
    parts.push(data);
    if pad != 0 {
        parts.push(Cow::Borrowed(&[0; 3][..pad]));
    }
    from
}

/// Embed external resources and preserve source indices, including animation targets.
pub(super) fn repack(input: &Path, output: &Path, options: Options) -> Result<Model, String> {
    let fail = |e: String| format!("{}: {e}", input.display());
    let file = map(input).map_err(fail)?;
    let doc = open(&file, input).map_err(fail)?;
    let (mut model, image_of) = read_model(&doc, input, options, file.starts_with(b"glTF"), false, Use::Repack).map_err(fail)?;
    model.check().map_err(fail)?;
    let outside = doc.root["images"].as_array().into_iter().flatten().any(|i| i["uri"].is_string())
        || doc.root["buffers"].as_array().into_iter().flatten().any(|b| b["uri"].is_string());
    let mut root = doc.root;
    if basis::changed(options) {
        basis::wrap(&mut root, options)?;
    }
    if file.starts_with(b"glTF") && !outside {
        if !basis::changed(options) {
            reze_files::write(output, &file[..]).map_err(|e| format!("cannot write '{}': {e}", output.display()))?;
        } else {
            let (_, bin) = chunks(&file)?;
            crate::write::write_chunks(output, &root, &[Cow::Borrowed(bin)], bin.len())?;
        }
        return Ok(model);
    }
    let mut parts = Vec::new();
    let mut len = 0;
    let starts: Vec<_> = doc.buffers.into_iter().map(|b| append(&mut parts, &mut len, b)).collect();
    for v in root["bufferViews"].as_array_mut().into_iter().flatten() {
        let b = v["buffer"].as_u64().unwrap_or(0) as usize;
        let from = v["byteOffset"].as_u64().unwrap_or(0) as usize;
        v["byteOffset"] = json!(starts.get(b).ok_or("missing buffer")? + from);
        v["buffer"] = json!(0);
    }
    let count = root["images"].as_array().map_or(0, Vec::len);
    for i in 0..count {
        if !root["images"][i]["uri"].is_string() {
            continue;
        }
        // Model image indices can differ when an embedded codec was skipped.
        let source = &model.images[image_of[i].ok_or("missing external image")?];
        let mime = source.mime;
        let size = source.data.len();
        let from = append(&mut parts, &mut len, Cow::Borrowed(&source.data));
        if root["bufferViews"].is_null() {
            root["bufferViews"] = json!([]);
        }
        let views = root["bufferViews"].as_array_mut().ok_or("bad bufferViews")?;
        views.push(json!({"buffer": 0, "byteOffset": from, "byteLength": size}));
        let at = views.len() - 1;
        let image = root["images"][i].as_object_mut().ok_or("bad image")?;
        image.remove("uri");
        image.insert("bufferView".into(), json!(at));
        image.insert("mimeType".into(), json!(mime));
    }
    if len > 0 {
        root["buffers"] = json!([{"byteLength": len}]);
    }
    crate::write::write_chunks(output, &root, &parts, len)?;
    Ok(model)
}

// Script import capture, separate from the legacy general reader/converter.
// Strict material validation shares the raw importer parser in reze-types.
// The main bytes and referenced external files are captured once, no mmap
// or mtime cache. No external URI escapes the model directory in this path.
const CAPTURE_BYTES:usize=512<<20;
fn read_capture_file(path:&Path,max:usize)->Result<Vec<u8>,String>{
    let meta=std::fs::symlink_metadata(path).map_err(|e|format!("cannot read '{}': {e}",path.display()))?;
    if !meta.file_type().is_file()||meta.len()>max as u64{return Err(format!("'{}' is not a bounded regular file",path.display()))}
    reze_files::used(path);
    let mut f=std::fs::File::open(path).map_err(|e|e.to_string())?;
    let opened=f.metadata().map_err(|e|e.to_string())?;
    if !same_capture_file(&meta,&opened){return Err(format!("'{}' changed before capture",path.display()))}
    let mut b=Vec::new();(&mut f).take(max as u64+1).read_to_end(&mut b).map_err(|e|e.to_string())?;
    let after=f.metadata().map_err(|e|e.to_string())?;
    let current=std::fs::symlink_metadata(path).map_err(|e|e.to_string())?;
    if b.len()>max||b.len()as u64!=opened.len()||!same_capture_file(&opened,&after)||!same_capture_file(&after,&current){return Err(format!("'{}' changed or exceeded capture budget",path.display()))}
    Ok(b)
}
fn same_capture_file(a:&std::fs::Metadata,b:&std::fs::Metadata)->bool{
    if !a.is_file()||!b.is_file()||a.len()!=b.len()||a.modified().ok()!=b.modified().ok(){return false}
    #[cfg(unix)]{use std::os::unix::fs::MetadataExt;if a.dev()!=b.dev()||a.ino()!=b.ino()||a.ctime()!=b.ctime()||a.ctime_nsec()!=b.ctime_nsec(){return false}}
    true
}
fn strict_chunks(b:&[u8])->Result<(&[u8],&[u8]),String>{
    if u32_at(b,0)!=Some(0x46546c67)||u32_at(b,4)!=Some(2)||u32_at(b,8).map(|n|n as usize)!=Some(b.len()){return Err("invalid GLB version/header length".into())}
    let len=u32_at(b,12).ok_or("missing GLB JSON chunk")? as usize;
    if u32_at(b,16)!=Some(0x4e4f534a)||len%4!=0{return Err("invalid GLB JSON framing".into())}
    let end=20usize.checked_add(len).ok_or("GLB JSON overflow")?;
    let j=b.get(20..end).ok_or("truncated GLB JSON")?;
    if end==b.len(){return Ok((j,&b[..0]))}
    let n=u32_at(b,end).ok_or("truncated GLB BIN header")?as usize;
    if u32_at(b,end+4)!=Some(0x004e4942)||n%4!=0{return Err("unsupported GLB chunk framing".into())}
    let from=end.checked_add(8).ok_or("GLB BIN overflow")?;
    if from.checked_add(n)!=Some(b.len()){return Err("invalid GLB BIN length/trailing chunk".into())}
    Ok((j,&b[from..]))
}
fn confined_uri(uri:&str)->Result<PathBuf,String>{
    // Relative UTF-8 path only. No remote URI, absolute paths, traversal,
    // Windows alternate separators/drive syntax, query or fragment.
    let mut out=Vec::with_capacity(uri.len());let b=uri.as_bytes();let mut i=0;
    while i<b.len(){
        if b[i]==b'%'{
            let h=uri.get(i+1..i+3).and_then(|s|u8::from_str_radix(s,16).ok()).ok_or("invalid URI percent escape")?;
            out.push(h);i+=3;
        }else{out.push(b[i]);i+=1}
    }
    let s=String::from_utf8(out).map_err(|_|"URI path not valid UTF-8")?;
    if s.is_empty()||s.contains(['\\',':','?','#','\0']){return Err("unsupported external URI path".into())}
    let path=PathBuf::from(s);
    if !path.components().all(|p|matches!(p,Component::Normal(_)|Component::CurDir)){return Err("external URI escapes model directory".into())}
    Ok(path)
}
struct CaptureFiles{root:PathBuf,remaining:usize,files:HashMap<PathBuf,Vec<u8>>}
impl CaptureFiles{
    fn charge(&mut self,n:usize)->Result<(),String>{self.remaining=self.remaining.checked_sub(n).ok_or("glTF capture byte budget exceeded")?;Ok(())}
    fn uri(&mut self,uri:&str)->Result<(Option<String>,Vec<u8>),String>{
        if let Some(rest)=uri.strip_prefix("data:"){
            let (mime,encoded)=rest.split_once(";base64,").ok_or("only base64 data URIs supported")?;
            if encoded.len()%4!=0||encoded.bytes().any(|b|!b.is_ascii_alphanumeric()&&b!=b'+'&&b!=b'/'&&b!=b'='){return Err("invalid base64 data URI length/alphabet".into())}
            let pad=encoded.bytes().rev().take_while(|&b|b==b'=').count();
            if pad>2||encoded[..encoded.len()-pad].contains('='){return Err("invalid base64 data URI padding".into())}
            if pad>0{
                let v=b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".iter().position(|&c|c==encoded.as_bytes()[encoded.len()-pad-1]).ok_or("invalid base64 data URI alphabet")?;
                if (pad==2&&v&15!=0)||(pad==1&&v&3!=0){return Err("noncanonical base64 data URI padding bits".into())}
            }
            let size=encoded.len()/4*3-pad;self.charge(size)?;
            let data=base64(encoded)?;if data.len()!=size{return Err("invalid data URI decoded size".into())}
            return Ok((Some(mime.to_owned()),data))
        }
        let relative=confined_uri(uri)?;let path=self.root.join(relative);
        if !std::fs::symlink_metadata(&path).map_err(|e|format!("cannot read URI {uri:?}: {e}"))?.file_type().is_file(){return Err(format!("URI {uri:?} is not a regular file"))}
        let canonical=path.canonicalize().map_err(|e|e.to_string())?;
        if !canonical.starts_with(&self.root){return Err(format!("URI {uri:?} escaped model directory"))}
        if let Some(b)=self.files.get(&canonical){let n=b.len();self.charge(n)?;return Ok((None,self.files[&canonical].clone()))}
        let b=read_capture_file(&canonical,self.remaining)?;self.charge(b.len())?;
        self.files.insert(canonical,b.clone());Ok((None,b))
    }
}
fn captured_doc<'a>(file:&'a[u8],is_glb:bool,files:&mut CaptureFiles)->Result<Doc<'a>,String>{
    let (json,bin)=if is_glb{strict_chunks(file)?}else{(file,&file[..0])};
    let root=reze_types::imported::parse_unique_json(json)?;
    let mut buffers=Vec::new();
    if let Some(bs)=root.get("buffers"){
        for (i,b) in bs.as_array().ok_or("buffers must be array")?.iter().enumerate(){
            let n=b["byteLength"].as_u64().and_then(|v|usize::try_from(v).ok()).ok_or("invalid buffer byteLength")?;
            let data=match b.get("uri"){
                Some(u)=>{
                    let u=u.as_str().ok_or("buffer URI must be string")?;let (_,mut b)=files.uri(u)?;
                    if n>b.len(){return Err(format!("buffer {i} shorter than declared length"))}b.truncate(n);Cow::Owned(b)
                },
                None if i==0&&is_glb=>{
                    if n>bin.len()||bin.len()-n>3{return Err("GLB BIN length disagrees with buffer".into())}
                    Cow::Borrowed(&bin[..n])
                },
                None=>return Err(format!("buffer {i} has no data")),
            };
            buffers.push(data);
        }
    }
    Ok(Doc{root,buffers})
}
fn capture_image(doc:&Doc<'_>,files:&mut CaptureFiles,index:usize,image:&Value)->Result<(String,Vec<u8>),String>{
    let explicit=image.get("mimeType").map(|v|v.as_str().ok_or("image mimeType must be string")).transpose()?;
    let (uri_mime,bytes)=match (image.get("uri"),image.get("bufferView")){
        (Some(u),None)=>files.uri(u.as_str().ok_or("image URI must be string")?)?,
        (None,Some(v))=>{
            let i=v.as_u64().and_then(|n|usize::try_from(n).ok()).ok_or("image bufferView must be index")?;
            let view_def=list(&doc.root,"bufferViews").get(i).ok_or("missing image bufferView")?;
            if view_def["buffer"].as_u64().is_none()||view_def["byteLength"].as_u64().is_none()
                ||view_def.get("byteOffset").is_some_and(|v|v.as_u64().is_none())
                ||view_def.get("byteStride").is_some()||view_def.get("extensions").is_some(){
                return Err(format!("image {index} has invalid/unsupported bufferView metadata"))
            }
            let (b,_)=view(doc,v)?;files.charge(b.len())?;(None,b.to_vec())
        },
        _=>return Err(format!("image {index} requires exactly one URI or bufferView")),
    };
    if let (Some(a),Some(b))=(explicit,uri_mime.as_deref()){if a!=b{return Err(format!("image {index} MIME disagrees with data URI"))}}
    let mime=explicit.or(uri_mime.as_deref()).or_else(||image_mime(&bytes)).ok_or_else(||format!("image {index} has unsupported MIME"))?;
    Ok((mime.to_owned(),bytes))
}
fn strict_static_geometry(root:&Value,model:&Model,materials:&[reze_types::MaterialDef])->Result<(),String>{
    if !model.skins.is_empty()||model.nodes.iter().any(|n|n.skin.is_some())||!model.clips.is_empty(){
        return Err("textured .rz capture supports static geometry; skin/animation unsupported".into())
    }
    for (mi,m) in list(root,"meshes").iter().enumerate(){for (pi,p) in list(m,"primitives").iter().enumerate(){
        let name=p["material"].as_u64().and_then(|i|materials.get(i as usize)).map_or("default",|m|m.id.as_str());
        if p.get("targets").is_some()||m.get("weights").is_some(){return Err(format!("material '{name}', mesh {mi} primitive {pi}: morph targets unsupported in static .rz capture"))}
        if !(4..=6).contains(&p["mode"].as_u64().unwrap_or(4))||p["attributes"]["POSITION"].is_null(){return Err(format!("material '{name}', mesh {mi} primitive {pi}: unsupported non-triangle geometry"))}
        // All source textured parts require engine's mandatory UV0; UV1
        // remains independent, never substituted for a missing UV0.
        if p["material"].as_u64().and_then(|i|materials.get(i as usize)).and_then(|m|m.imported.as_ref()).is_some_and(|m|!m.textures.is_empty())&&p["attributes"]["TEXCOORD_0"].is_null(){
            return Err(format!("material '{name}', mesh {mi} primitive {pi}: strict .rz capture requires source TEXCOORD_0"))
        }
    }}
    Ok(())
}
/// The materials of a .glb or .gltf with every setting they have, in file order. Points without
/// normals are fine here, since a reader can make them; a missing second UV set is not.
pub fn full_materials(path: &Path) -> Result<Vec<reze_types::MaterialDef>, String> {
    let canonical = path.canonicalize().map_err(|e| format!("cannot open '{}': {e}", path.display()))?;
    let file = read_capture_file(&canonical, CAPTURE_BYTES)?;
    let root = path.parent().ok_or("model has no parent")?.canonicalize().map_err(|e| e.to_string())?;
    let mut files = CaptureFiles { root, remaining: CAPTURE_BYTES - file.len(), files: HashMap::new() };
    let doc = captured_doc(&file, file.starts_with(b"glTF"), &mut files)?;
    let mut only = doc.root.clone();
    let meshes = only.as_object_mut().and_then(|o| o.remove("meshes")).unwrap_or_default();
    let materials = reze_types::imported::parse_materials(&only, |i, v| capture_image(&doc, &mut files, i, v))?;
    for p in meshes.as_array().into_iter().flatten().flat_map(|m| list(m, "primitives")) {
        let Some(m) = p["material"].as_u64().and_then(|i| materials.get(i as usize)) else { continue };
        for b in m.imported.iter().flat_map(|i| i.textures.values()) {
            let uv = b.effective_tex_coord();
            if uv > 0 && p["attributes"].get(format!("TEXCOORD_{uv}")).is_none() {
                return Err(format!("material '{}' uses TEXCOORD_{uv}, which a mesh lacks", m.id));
            }
        }
    }
    Ok(materials)
}

/// Captures strict glTF material descriptors and baked static material parts
/// once. Plain legacy material-only imports retain their prior file recipe
/// and look, while any texture/extension/MASK/UV1 requires immutable capture.
pub fn capture_script_parts(path:&Path,options:Options)->Result<crate::mesh::ScriptImportParts,String>{
    if options.unit.is_some_and(|u|!u.is_finite()||u<=0.){return Err("import unit must be positive finite".into())}
    let canonical=path.canonicalize().map_err(|e|format!("cannot open '{}': {e}",path.display()))?;
    let file=read_capture_file(&canonical,CAPTURE_BYTES)?;
    let is_glb=file.starts_with(b"glTF");
    let mut files=CaptureFiles{root:path.parent().ok_or("model has no parent")?.canonicalize().map_err(|e|e.to_string())?,remaining:CAPTURE_BYTES-file.len(),files:HashMap::new()};
    let doc=captured_doc(&file,is_glb,&mut files)?;
    let materials=reze_types::imported::parse_materials(&doc.root,|i,v|capture_image(&doc,&mut files,i,v))?;
    let strict=materials.iter().any(|m|m.imported.is_some()||m.clearcoat.is_some()||matches!(m.alpha_mode,reze_types::AlphaMode::Mask{..}))
        ||list(&doc.root,"meshes").iter().flat_map(|m|list(m,"primitives")).any(|p|p["attributes"].get("TEXCOORD_1").is_some());
    if strict{preflight_capture_geometry(&doc.root,&materials)?;}
    let mut model=model_from_doc(&doc,path,options,is_glb,true)?;
    model.check()?;
    if strict{
        strict_static_geometry(&doc.root,&model,&materials)?;
        Ok(crate::mesh::ScriptImportParts::Captured(crate::mesh::captured_parts_from_model(&model,&materials)?))
    }else{
        Ok(crate::mesh::ScriptImportParts::Legacy(crate::mesh::part_materials_from_model(&model)?))
    }
}

// Geometry validation limited to the static capture path. Check known stream
// widths/component types and work sizes before the permissive general reader
// could allocate or reinterpret malformed accessor data.
fn preflight_capture_geometry(root:&Value,materials:&[reze_types::MaterialDef])->Result<(),String>{
    let source_label=materials.iter().map(|m|m.id.as_str()).next().unwrap_or("default");
    if list(root,"skins").len()>0||list(root,"animations").len()>0||list(root,"nodes").iter().any(|n|n.get("skin").is_some()){
        return Err(format!("material '{source_label}': textured .rz capture supports static geometry; skin/animation unsupported"))
    }
    for k in ["nodes","scenes","meshes","accessors","bufferViews"]{if root.get(k).is_some_and(|v|!v.is_array()){return Err(format!("material '{source_label}': invalid {k} list"))}}
    for (i,node) in list(root,"nodes").iter().enumerate(){
        let bad=|feature:&str|format!("material '{source_label}', node {i}: {feature}");
        // only what the reader knows: instances are placed, a lamp is left behind
        let strange=|e:&Value|e.as_object().is_none_or(|o|o.keys().any(|k|k!="KHR_lights_punctual"&&k!=instances::EXT));
        if !node.is_object()||node.get("extensions").is_some_and(strange)||node.get("mesh").is_some_and(|v|v.as_u64().is_none())||node.get("children").is_some_and(|v|!v.is_array()){
            return Err(bad("unsupported node extension or malformed node geometry references"))
        }
        for (key,n) in [("translation",3),("rotation",4),("scale",3),("matrix",16)]{
            if let Some(v)=node.get(key){
                if v.as_array().is_none_or(|a|a.len()!=n||a.iter().any(|f|f.as_f64().is_none_or(|x|!x.is_finite()))){return Err(bad("invalid node TRS/matrix"))}
            }
        }
        if let Some(v)=node.get("matrix"){
            if ["translation","rotation","scale"].iter().any(|k|node.get(*k).is_some()){return Err(bad("matrix plus TRS unsupported"))}
            let m=DMat4::from_cols_array(&numbers(v,DMat4::IDENTITY.to_cols_array()));
            if !m.is_finite()||m.determinant().abs()<1e-18{return Err(bad("singular/nonfinite matrix"))}
            let (scale,rotation,translation)=m.to_scale_rotation_translation();
            let check=DMat4::from_scale_rotation_translation(scale,rotation,translation);
            if !check.is_finite()||m.to_cols_array().iter().zip(check.to_cols_array()).any(|(a,b)|(a-b).abs()>1e-8*a.abs().max(1.)){return Err(bad("matrix shear/perspective not losslessly representable"))}
        }
        if let Some(v)=node.get("rotation"){
            let q=numbers(v,[0.,0.,0.,1.]);let len=q.iter().map(|x|x*x).sum::<f64>();
            if (len-1.).abs()>1e-5{return Err(bad("invalid node quaternion"))}
        }
    }
    // Static shape import must not silently pull in mesh nodes from an
    // inactive scene. A single active chart of the source graph is supported.
    let nodes=list(root,"nodes");let scenes=list(root,"scenes");
    if !scenes.is_empty()&&!nodes.is_empty(){
        let scene=root.get("scene").map(|v|v.as_u64().and_then(|n|usize::try_from(n).ok()).ok_or("invalid default scene")).transpose()?.unwrap_or(0);
        let selected=scenes.get(scene).ok_or("missing default scene")?;
        let roots=list(selected,"nodes");let mut stack=Vec::new();let mut reached=vec![false;nodes.len()];
        for v in roots{stack.push(v.as_u64().and_then(|i|usize::try_from(i).ok()).ok_or("invalid scene node")?);}
        while let Some(i)=stack.pop(){let n=nodes.get(i).ok_or("scene node out of range")?;if reached[i]{continue}reached[i]=true;
            for child in list(n,"children"){stack.push(child.as_u64().and_then(|i|usize::try_from(i).ok()).ok_or("invalid child node")?);}
        }
        if nodes.iter().enumerate().any(|(i,n)|n.get("mesh").is_some()&&!reached[i]){return Err(format!("material '{source_label}': inactive scene mesh nodes unsupported by static .rz capture"))}
    }
    let accessors=list(root,"accessors");let views=list(root,"bufferViews");let mut work=0usize;
    let checked_view=|index:&Value|->Result<(),String>{
        let i=index.as_u64().and_then(|n|usize::try_from(n).ok()).ok_or("invalid bufferView index")?;
        let v=views.get(i).ok_or("missing bufferView")?;
        if v.get("extensions").is_some(){return Err("unsupported bufferView extension in static capture".into())}
        for k in ["buffer","byteLength"]{if v[k].as_u64().is_none(){return Err(format!("invalid bufferView {k}"))}}
        for k in ["byteOffset","byteStride"]{if v.get(k).is_some_and(|v|v.as_u64().is_none()){return Err(format!("invalid bufferView {k}"))}}
        Ok(())
    };
    for m in list(root,"meshes"){for p in list(m,"primitives"){
        let name=p["material"].as_u64().and_then(|i|materials.get(i as usize)).map_or("default",|m|m.id.as_str());
        let check=(||->Result<(),String>{
            if p.get("targets").is_some()||m.get("weights").is_some(){return Err("morph targets unsupported".into())}
            if m.get("extensions").is_some(){return Err("unsupported mesh extension".into())}
            if p.get("extensions").is_some(){return Err("unsupported primitive extension".into())}
            if p.get("mode").is_some_and(|m|m.as_u64().is_none())||!(4..=6).contains(&p["mode"].as_u64().unwrap_or(4)){return Err("unsupported non-triangle geometry".into())}
            let at=p["attributes"].as_object().ok_or("missing primitive attributes")?;
            if !at.contains_key("POSITION"){return Err("missing POSITION".into())}
            // All strict captured parts preserve authored geometry; plain
            // legacy imports never enter this preflight and retain defaults.
            if !at.contains_key("NORMAL"){return Err("strict .rz capture requires source NORMAL; refusing generated smoothing".into())}
            if at.contains_key("TANGENT")&&!at.contains_key("NORMAL"){return Err("TANGENT requires source NORMAL".into())}
            if at.keys().any(|k|k.starts_with("JOINTS_")||k.starts_with("WEIGHTS_")){return Err("skin vertex streams unsupported in static capture".into())}
            let mut vertex_count=None;
            let mut read_stream=|key:&str,index:&Value|->Result<(),String>{
                let i=index.as_u64().and_then(|n|usize::try_from(n).ok()).ok_or("invalid accessor index")?;
                let a=accessors.get(i).ok_or("missing accessor")?;
                if a.get("extensions").is_some(){return Err("unsupported accessor extension".into())}
                let ty=a["type"].as_str().ok_or("invalid accessor type")?;
                let c=a["componentType"].as_u64().ok_or("invalid componentType")?;
                let norm=a.get("normalized").map(|v|v.as_bool().ok_or("invalid normalized flag")).transpose()?.unwrap_or(false);
                let width=match key{
                    "POSITION"|"NORMAL" if ty=="VEC3"&&c==5126&&!norm=>3,
                    "TANGENT" if ty=="VEC4"&&c==5126&&!norm=>4,
                    "TEXCOORD_0"|"TEXCOORD_1" if ty=="VEC2"&&((c==5126&&!norm)||([5121,5123].contains(&c)&&norm))=>2,
                    "COLOR_0" if (ty=="VEC3"||ty=="VEC4")&&((c==5126&&!norm)||([5121,5123].contains(&c)&&norm))=>if ty=="VEC3"{3}else{4},
                    "indices" if ty=="SCALAR"&&[5121,5123,5125].contains(&c)&&!norm=>1,
                    _=>return Err(format!("unsupported {key} accessor type/component")),
                };
                let count=a["count"].as_u64().and_then(|n|usize::try_from(n).ok()).filter(|n|*n>0).ok_or("invalid accessor count")?;
                if key=="POSITION"{
                    vertex_count=Some(count);
                    if p.get("indices").is_none()&&p["mode"].as_u64().unwrap_or(4)==4&&count%3!=0{return Err("non-indexed triangle vertex count not divisible by three".into())}
                }else if key!="indices"&&vertex_count!=Some(count){return Err(format!("{key} count differs from POSITION"))}
                if key=="indices"&&p["mode"].as_u64().unwrap_or(4)==4&&count%3!=0{return Err("triangle index count not divisible by three".into())}
                let bytes=count.checked_mul(width).and_then(|n|n.checked_mul(4)).ok_or("geometry capture size overflow")?;
                work=work.checked_add(bytes).filter(|n|*n<=CAPTURE_BYTES).ok_or("decoded geometry capture budget exceeded")?;
                if let Some(v)=a.get("bufferView"){checked_view(v)?;}
                if a.get("byteOffset").is_some_and(|v|v.as_u64().is_none()){return Err("invalid accessor byteOffset".into())}
                if let Some(s)=a.get("sparse"){
                    let n=s["count"].as_u64().and_then(|n|usize::try_from(n).ok()).filter(|n|*n<=count).ok_or("invalid sparse count")?;
                    if n==0||!s["indices"]["componentType"].as_u64().is_some_and(|c|[5121,5123,5125].contains(&c)){return Err("invalid sparse indices".into())}
                    for k in ["indices","values"]{checked_view(&s[k]["bufferView"])?;if s[k].get("byteOffset").is_some_and(|v|v.as_u64().is_none()){return Err("invalid sparse byteOffset".into())}}
                }
                Ok(())
            };
            read_stream("POSITION",&at["POSITION"])?;
            for key in ["NORMAL","TANGENT","TEXCOORD_0","TEXCOORD_1","COLOR_0"]{if let Some(v)=at.get(key){read_stream(key,v)?}}
            if let Some(v)=p.get("indices"){read_stream("indices",v)?;}
            Ok(())
        })();
        check.map_err(|e|format!("material '{name}': {e}"))?;
    }}
    Ok(())
}

/// What `load` does not put into a [`Model`], for writers that rebuild the file from the model.
fn left_out(root: &Value) -> Vec<String> {
    let some = |key: &str| root[key].as_array().is_some_and(|a| !a.is_empty());
    let mut out = Vec::new();
    let meshes = root["meshes"].as_array().into_iter().flatten();
    if meshes.flat_map(|m| m["primitives"].as_array().into_iter().flatten()).any(|p| p.get("targets").is_some()) {
        out.push("morph targets are not carried over".into());
    }
    if some("cameras") {
        out.push("cameras are not carried over".into());
    }
    for used in root["extensionsUsed"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if used != instances::EXT {
            out.push(format!("glTF extension {used} is not carried over"));
        }
    }
    out
}

#[cfg(test)]
mod flow_tests {
    use super::*;

    fn flow_legacy_decoded_arrays<const N: usize>(
        doc: &Doc,
        index: &Value,
    ) -> Result<Vec<[f32; N]>, String>
    where
        [f32; N]: bytemuck::Pod,
    {
        let flat = floats(doc, index, N)?;
        Ok(bytemuck::cast_slice::<f32, [f32; N]>(&flat).to_vec())
    }

    fn flow_bits<const N: usize>(arrays: &[[f32; N]]) -> Vec<u32> {
        arrays.iter().flat_map(|row| row.iter().map(|value| value.to_bits())).collect()
    }

    #[test]
    fn flow_cast_floats_reuses_allocation_and_preserves_bits() {
        let bits: [u32; 6] = [0x3f80_0001, 0x8000_0000, 0x7fc0_1234, 0x0000_0001, 0xff80_0000, 0x7f7f_ffff];
        let mut flat = Vec::with_capacity(bits.len());
        flat.extend(bits.into_iter().map(f32::from_bits));
        let pointer = flat.as_ptr();

        let arrays = cast_floats::<3>(flat);

        assert_eq!(arrays.as_ptr() as *const f32, pointer);
        assert_eq!(arrays.capacity(), 2);
        assert_eq!(flow_bits(&arrays), bits.to_vec());
    }

    #[test]
    fn flow_cast_floats_falls_back_for_capacity_mismatch() {
        let mut flat = Vec::with_capacity(4);
        flat.extend([f32::from_bits(0x8000_0000), f32::from_bits(0x7fc0_1234), 2.5]);
        assert_eq!(flat.capacity(), 4);
        let pointer = flat.as_ptr();

        let arrays = cast_floats::<3>(flat);

        assert_ne!(arrays.as_ptr() as *const f32, pointer);
        assert_eq!(
            flow_bits(&arrays),
            [0x8000_0000, 0x7fc0_1234, 2.5f32.to_bits()].to_vec()
        );
    }

    #[test]
    fn flow_arrays_keep_decoded_bits_and_errors_equivalent() {
        let bits: [u32; 4] = [0x3f80_0001, 0x8000_0000, 0x7fc0_1234, 0x0000_0001];
        let mut buffer = Vec::new();
        for value in [bits[0], bits[1], 0xdead_beef, bits[2], bits[3], 0x1234_5678] {
            buffer.extend_from_slice(&value.to_le_bytes());
        }
        let strided = Doc {
            root: json!({
                "accessors": [{"componentType": 5126, "count": 2, "bufferView": 0}],
                "bufferViews": [{"buffer": 0, "byteLength": 24, "byteStride": 12}]
            }),
            buffers: vec![Cow::Owned(buffer)],
        };
        let actual = arrays::<2>(&strided, &json!(0)).map(|rows| flow_bits(&rows));
        let legacy = flow_legacy_decoded_arrays::<2>(&strided, &json!(0)).map(|rows| flow_bits(&rows));
        assert_eq!(actual, legacy);
        assert_eq!(actual.unwrap(), bits.to_vec());

        let malformed = Doc {
            root: json!({"accessors": [{"componentType": 5134, "count": 1}]}),
            buffers: Vec::new(),
        };
        assert_eq!(
            arrays::<2>(&malformed, &json!(0)),
            flow_legacy_decoded_arrays::<2>(&malformed, &json!(0))
        );
    }
}
