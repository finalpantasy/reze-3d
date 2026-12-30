//! Model -> .glb. Vertex data is written straight from the model, without a second buffer.

use std::{borrow::Cow, collections::HashMap, fs::File, io::Write, path::Path};

use rayon::prelude::*;
use serde_json::{json, Map, Value};

use crate::Model;
use reze_types::{ImportedSampler, ImportedTextureRole as Role, ImportedTextureTransform};

/// The KHR_texture_transform payload shared by direct and scene exports.
pub fn texture_transform_json(t: &ImportedTextureTransform) -> Value {
    let mut v = json!({"offset": t.offset, "scale": t.scale, "rotation": t.rotation});
    if let Some(tc) = t.tex_coord {
        v["texCoord"] = json!(tc);
    }
    v
}

/// Each distinct image and sampler pair needs its own glTF texture, even
/// when the pixels are shared. UV transforms belong to the binding instead.
pub struct ImageTextures<'a> {
    textures: &'a mut Vec<Value>,
    samplers: &'a mut Vec<Value>,
    pairs: HashMap<(usize, Option<usize>), usize>,
    settings: HashMap<(u32, u32, Option<u32>, Option<u32>), usize>,
}

impl<'a> ImageTextures<'a> {
    /// Append after any textures already supplied by the scene.
    pub fn new(textures: &'a mut Vec<Value>, samplers: &'a mut Vec<Value>) -> Self {
        Self { textures, samplers, pairs: HashMap::new(), settings: HashMap::new() }
    }

    /// Return the texture index for this use of an encoded image.
    pub fn bind(&mut self, image: usize, sampler: Option<ImportedSampler>) -> usize {
        let sampler = sampler.map(|s| {
            let key = (s.wrap_s, s.wrap_t, s.min_filter, s.mag_filter);
            *self.settings.entry(key).or_insert_with(|| {
                let mut v = json!({"wrapS": s.wrap_s, "wrapT": s.wrap_t});
                if let Some(f) = s.min_filter {
                    v["minFilter"] = json!(f);
                }
                if let Some(f) = s.mag_filter {
                    v["magFilter"] = json!(f);
                }
                // Procedurally generated materials may already use this sampler.
                if let Some(at) = self.samplers.iter().position(|q| q == &v) {
                    return at;
                }
                self.samplers.push(v);
                self.samplers.len() - 1
            })
        });
        *self.pairs.entry((image, sampler)).or_insert_with(|| {
            let mut texture = json!({"source": image});
            if let Some(i) = sampler {
                texture["sampler"] = json!(i);
            }
            self.textures.push(texture);
            self.textures.len() - 1
        })
    }
}

struct Bin<'a> {
    parts: Vec<Cow<'a, [u8]>>,
    len: usize,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl<'a> Bin<'a> {
    fn view(&mut self, bytes: Cow<'a, [u8]>, target: Option<u32>) -> usize {
        let mut v = json!({"buffer": 0, "byteOffset": self.len, "byteLength": bytes.len()});
        if let Some(t) = target {
            v["target"] = json!(t);
        }
        self.len += bytes.len();
        let pad = (4 - self.len % 4) % 4;
        self.parts.push(bytes);
        if pad > 0 {
            self.parts.push(Cow::Borrowed(&[0u8; 3][..pad]));
            self.len += pad;
        }
        self.views.push(v);
        self.views.len() - 1
    }
    fn accessor<T: bytemuck::Pod>(&mut self, data: &'a [T], count: usize, component: u32, kind: &str, target: Option<u32>) -> usize {
        let view = self.view(Cow::Borrowed(bytemuck::cast_slice(data)), target);
        self.accessors.push(json!({"bufferView": view, "componentType": component, "count": count, "type": kind}));
        self.accessors.len() - 1
    }
}

fn min_max(p: &[[f32; 3]]) -> ([f32; 3], [f32; 3]) {
    let empty = ([f32::MAX; 3], [f32::MIN; 3]);
    let join = |a: ([f32; 3], [f32; 3]), b: ([f32; 3], [f32; 3])| {
        ([0, 1, 2].map(|i| a.0[i].min(b.0[i])), [0, 1, 2].map(|i| a.1[i].max(b.1[i])))
    };
    p.par_iter().with_min_len(1 << 14).fold(|| empty, |a, v| join(a, (*v, *v))).reduce(|| empty, join)
}

pub fn write_glb(model: &Model, path: &Path) -> Result<(), String> {
    const FLOAT: u32 = 5126;
    const ARRAY: Option<u32> = Some(34962);
    let mut bin = Bin { parts: Vec::new(), len: 0, views: Vec::new(), accessors: Vec::new() };
    let mut meshes = Vec::new();
    // glTF has no empty meshes
    let mut mesh_index = Vec::new();
    for mesh in &model.meshes {
        let mut prims = Vec::new();
        for p in mesh.prims.iter().filter(|p| !p.indices.is_empty()) {
            let n = p.positions.len();
            let mut attributes = Map::new();
            let pos = bin.accessor(&p.positions, n, FLOAT, "VEC3", ARRAY);
            let (lo, hi) = min_max(&p.positions);
            bin.accessors[pos]["min"] = json!(lo);
            bin.accessors[pos]["max"] = json!(hi);
            attributes.insert("POSITION".into(), json!(pos));
            if !p.normals.is_empty() {
                attributes.insert("NORMAL".into(), json!(bin.accessor(&p.normals, n, FLOAT, "VEC3", ARRAY)));
            }
            if !p.uvs.is_empty() {
                attributes.insert("TEXCOORD_0".into(), json!(bin.accessor(&p.uvs, n, FLOAT, "VEC2", ARRAY)));
            }
            if !p.uvs1.is_empty() {
                attributes.insert("TEXCOORD_1".into(), json!(bin.accessor(&p.uvs1,n,FLOAT,"VEC2",ARRAY)));
            }
            if !p.colors.is_empty() {
                attributes.insert("COLOR_0".into(), json!(bin.accessor(&p.colors, n, FLOAT, "VEC4", ARRAY)));
            }
            if !p.tangents.is_empty() {
                attributes.insert("TANGENT".into(), json!(bin.accessor(&p.tangents, n, FLOAT, "VEC4", ARRAY)));
            }
            if p.joints.is_empty() != p.weights.is_empty() || (!p.extra_skin.is_empty() && p.joints.is_empty()) {
                return Err(format!("mesh '{}' is missing JOINTS_0 or WEIGHTS_0", mesh.name));
            }
            for (i, (joints, weights)) in p.skin_sets().enumerate() {
                if joints.len() != n || weights.len() != n {
                    return Err(format!("JOINTS_{i} and WEIGHTS_{i} must match the POSITION count"));
                }
                attributes.insert(format!("JOINTS_{i}"), json!(bin.accessor(joints, n, 5123, "VEC4", ARRAY)));
                attributes.insert(format!("WEIGHTS_{i}"), json!(bin.accessor(weights, n, FLOAT, "VEC4", ARRAY)));
            }
            let idx = bin.accessor(&p.indices, p.indices.len(), 5125, "SCALAR", Some(34963));
            let mut prim = json!({"attributes": attributes, "indices": idx});
            if let Some(m) = p.material {
                prim["material"] = json!(m);
            }
            prims.push(prim);
        }
        if prims.is_empty() {
            mesh_index.push(None);
        } else {
            mesh_index.push(Some(meshes.len()));
            meshes.push(json!({"name": mesh.name, "primitives": prims}));
        }
    }

    // Retain the implicit one-texture-per-image path for ordinary materials.
    let has_samplers = model.materials.iter().any(|m| m.texture_settings.iter().any(|s| s.sampler.is_some()));
    let mut textures = if has_samplers { Vec::new() } else { (0..model.images.len()).map(|i| json!({"source": i})).collect() };
    let mut samplers = Vec::new();
    let mut bindings = ImageTextures::new(&mut textures, &mut samplers);
    let mut has_transform = false;
    let materials: Vec<Value> = model
        .materials
        .iter()
        .map(|m| {
            let mut tex = |i: usize, role| {
                let settings = m.sampling(role);
                let index = if has_samplers { bindings.bind(i, settings.and_then(|s| s.sampler)) } else { i };
                let mut info = json!({"index": index});
                if let Some(s) = settings.filter(|s| s.tex_coord != 0) {
                    info["texCoord"] = json!(s.tex_coord);
                }
                if let Some(t) = settings.and_then(|s| s.transform.as_ref()) {
                    info["extensions"] = json!({"KHR_texture_transform": texture_transform_json(t)});
                    has_transform = true;
                }
                info
            };
            let mut pbr = json!({"baseColorFactor": m.base_color, "metallicFactor": m.metallic, "roughnessFactor": m.roughness});
            if let Some(i) = m.base_texture {
                pbr["baseColorTexture"] = tex(i, Role::BaseColor);
            }
            if let Some(i) = m.metal_rough_texture {
                pbr["metallicRoughnessTexture"] = tex(i, Role::MetallicRoughness);
            }
            let glow = m.emissive.map(|e| if e.is_finite() { e.max(0.0) } else { 0.0 });
            let peak = glow.into_iter().fold(1.0, f32::max);
            let mut o = json!({"name": m.name, "pbrMetallicRoughness": pbr, "emissiveFactor": glow.map(|e| e / peak),
                "alphaMode": m.alpha, "doubleSided": m.double_sided});
            if m.alpha == "MASK" && m.alpha_cutoff.is_finite() && m.alpha_cutoff != 0.5 {
                o["alphaCutoff"] = json!(m.alpha_cutoff.max(0.0));
            }
            if peak > 1.0 {
                o["extensions"] = json!({"KHR_materials_emissive_strength": {"emissiveStrength": peak}});
            }
            if let Some(c) = m.clearcoat.filter(|c| c.factor.is_finite() && c.roughness.is_finite()) {
                o["extensions"]["KHR_materials_clearcoat"] = json!({
                    "clearcoatFactor": c.factor.clamp(0.0, 1.0),
                    "clearcoatRoughnessFactor": c.roughness.clamp(0.0, 1.0)
                });
            }
            if let Some(i) = m.normal_texture {
                o["normalTexture"] = tex(i, Role::Normal);
                if m.normal_scale.is_finite() && m.normal_scale != 1.0 {
                    o["normalTexture"]["scale"] = json!(m.normal_scale);
                }
            }
            if let Some(i) = m.emissive_texture {
                o["emissiveTexture"] = tex(i, Role::Emissive);
            }
            if let Some(i) = m.occlusion_texture {
                o["occlusionTexture"] = tex(i, Role::Occlusion);
                if m.occlusion_strength.is_finite() && m.occlusion_strength != 1.0 {
                    o["occlusionTexture"]["strength"] = json!(m.occlusion_strength.clamp(0.0, 1.0));
                }
            }
            o
        })
        .collect();

    let mut images = Vec::new();
    for image in &model.images {
        let view = bin.view(Cow::Borrowed(&image.data), None);
        images.push(json!({"name": image.name, "mimeType": image.mime, "bufferView": view}));
    }

    let mut skins = Vec::new();
    for s in &model.skins {
        let ibm = bin.accessor(&s.inverse_bind, s.inverse_bind.len(), FLOAT, "MAT4", None);
        skins.push(json!({"name": s.name, "joints": s.joints, "inverseBindMatrices": ibm}));
    }

    let mut animations = Vec::new();
    for clip in &model.clips {
        let (mut samplers, mut channels) = (Vec::new(), Vec::new());
        for c in clip.channels.iter().filter(|c| !c.times.is_empty()) {
            let input = bin.accessor(&c.times, c.times.len(), FLOAT, "SCALAR", None);
            bin.accessors[input]["min"] = json!([c.times[0]]);
            bin.accessors[input]["max"] = json!([c.times[c.times.len() - 1]]);
            let (kind, width) = match c.path {
                "rotation" => ("VEC4", 4),
                "weights" => ("SCALAR", 1),
                _ => ("VEC3", 3),
            };
            let output = bin.accessor(&c.values, c.values.len() / width, FLOAT, kind, None);
            channels.push(json!({"sampler": samplers.len(), "target": {"node": c.node, "path": c.path}}));
            samplers.push(json!({"input": input, "output": output, "interpolation": c.interpolation}));
        }
        if !channels.is_empty() {
            animations.push(json!({"name": clip.name, "samplers": samplers, "channels": channels}));
        }
    }

    // a file with meshes but no nodes (obj, stl, ply) still needs one node to show them
    let mut nodes: Vec<Value> = model
        .nodes
        .iter()
        .map(|n| {
            let mut o = json!({"name": n.name});
            if n.translation != [0.0; 3] {
                o["translation"] = json!(n.translation);
            }
            if n.rotation != [0.0, 0.0, 0.0, 1.0] {
                o["rotation"] = json!(n.rotation);
            }
            if n.scale != [1.0; 3] {
                o["scale"] = json!(n.scale);
            }
            if let Some(Some(m)) = n.mesh.map(|m| mesh_index[m]) {
                o["mesh"] = json!(m);
                if let Some(s) = n.skin {
                    o["skin"] = json!(s);
                }
            }
            o
        })
        .collect();
    if nodes.is_empty() {
        for (m, mesh) in model.meshes.iter().enumerate() {
            let mut o = json!({"name": mesh.name});
            if let Some(i) = mesh_index[m] {
                o["mesh"] = json!(i);
            }
            nodes.push(o);
        }
    }
    let mut roots = Vec::new();
    for i in 0..nodes.len() {
        match model.nodes.get(i).and_then(|n| n.parent) {
            // A synthetic units parent can span roots of several scenes.
            Some(p) if model.in_scene(p) && !model.in_scene(i) => {}
            Some(p) => match nodes[p].as_object_mut().and_then(|o| o.entry("children").or_insert_with(|| json!([])).as_array_mut()) {
                Some(kids) => kids.push(json!(i)),
                None => return Err("broken node tree".into()),
            },
            None if model.nodes.is_empty() || model.in_scene(i) => roots.push(i),
            None => {}
        }
    }

    let mut root = json!({"asset": {"version": "2.0", "generator": "reze-io"}, "scene": 0, "scenes": [{"nodes": roots}]});
    let mut used = Vec::new();
    for key in ["KHR_materials_emissive_strength", "KHR_materials_clearcoat"] {
        if materials.iter().any(|m| m["extensions"][key].is_object()) {
            used.push(key);
        }
    }
    if has_transform {
        used.push("KHR_texture_transform");
    }
    if !used.is_empty() {
        root["extensionsUsed"] = json!(used);
    }
    for (key, list) in [
        ("samplers", samplers),
        ("nodes", nodes), ("meshes", meshes), ("materials", materials), ("images", images), ("textures", textures),
        ("skins", skins), ("animations", animations), ("accessors", std::mem::take(&mut bin.accessors)),
        ("bufferViews", std::mem::take(&mut bin.views)),
    ] {
        if !list.is_empty() {
            root[key] = Value::Array(list);
        }
    }
    if root["scenes"][0]["nodes"].as_array().is_some_and(Vec::is_empty) {
        root["scenes"] = json!([{}]);
    }
    if bin.len > 0 {
        root["buffers"] = json!([{"byteLength": bin.len}]);
    }
    write_chunks(path, &root, &bin.parts, bin.len)
}

pub(crate) fn write_chunks(path: &Path, root: &Value, parts: &[Cow<[u8]>], bin_len: usize) -> Result<(), String> {
    let mut json = root.to_string().into_bytes();
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let total = 12 + 8 + json.len() + if bin_len > 0 { 8 + bin_len } else { 0 };
    let total = u32::try_from(total).map_err(|_| "the result is over 4 GB, too big for one .glb; split the model".to_string())?;
    let fail = |e: std::io::Error| format!("cannot write '{}': {e}", path.display());
    let to = reze_files::Out::new(path).map_err(fail)?;
    let mut out = File::create(to.path()).map_err(fail)?;
    let mut head = Vec::with_capacity(json.len() + 28);
    for word in [0x4654_6C67u32, 2, total, json.len() as u32, 0x4E4F_534A] {
        head.extend_from_slice(&word.to_le_bytes());
    }
    head.extend_from_slice(&json);
    if bin_len > 0 {
        head.extend_from_slice(&(bin_len as u32).to_le_bytes());
        head.extend_from_slice(&0x004E_4942u32.to_le_bytes());
    }
    out.write_all(&head).map_err(fail)?;
    for part in parts {
        out.write_all(part).map_err(fail)?;
    }
    drop(out);
    to.done().map_err(fail)
}
