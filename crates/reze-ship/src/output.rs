//! The whole run, and building the output files.
use crate::glb::{for_each, list, Doc};
use crate::lod::{self, Level, Soup};
use crate::profile::{self, Kind, Profile};
use crate::report::{rule, warn, Rule};
use crate::scene::{self, Scene};
use crate::{collide, texture, trunk, unseen};
use glam::{Mat3, Mat4, Vec3};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::collections::{btree_map::Entry, BTreeMap};
use std::time::Instant;

pub struct Options {
    /// file stem of the outputs
    pub name: String,
    pub kind: String,
    /// also write NAME.preview_lods.glb and NAME.preview_col.glb
    pub preview: bool,
}

pub struct Shipped {
    /// (file name, bytes); the .ship.json manifest is last
    pub files: Vec<(String, Vec<u8>)>,
    pub rules: Vec<Rule>,
    pub manifest: Value,
    pub pass: bool,
    pub text: String,
}

struct LodInfo {
    level: Level,
    triangles: usize,
    error: f32,
    gap: f32,
    distance: f32,
}

struct PartShapes {
    node: usize,
    fit: collide::Fit,
}

fn count(scene: &Scene, level: &Level) -> usize {
    scene.nodes.iter().filter_map(|n| n.mesh).flat_map(|m| &level[m]).map(|i| i.len() / 3).sum()
}

fn fill(template: &str, name: &str, n: usize) -> String {
    template.replace("{name}", name).replace("{nn}", &format!("{n:02}")).replace("{n}", &n.to_string())
}

/// Replace a mesh's geometry with the vertices `indices` still use. Returns None if nothing is left.
fn reduced_mesh(d: &mut Doc, mesh: usize, level: &[Vec<u32>]) -> Result<Option<Value>, String> {
    let mut m = d.json["meshes"][mesh].clone();
    let mut prims = Vec::new();
    for (pi, p) in list(&d.json["meshes"][mesh], "primitives").to_vec().into_iter().enumerate() {
        let indices = &level[pi];
        if indices.is_empty() {
            continue;
        }
        let mut new_of = std::collections::HashMap::new();
        let mut old: Vec<usize> = Vec::new();
        let new_indices: Vec<u32> = indices
            .iter()
            .map(|&i| {
                *new_of.entry(i).or_insert_with(|| {
                    old.push(i as usize);
                    old.len() as u32 - 1
                })
            })
            .collect();
        let mut gather = |a: &Value| -> Result<Value, String> {
            let ai = a.as_u64().ok_or("bad attribute")? as usize;
            let (bytes, ct, _, count) = d.raw(ai)?;
            let size = bytes.len() / count.max(1);
            let mut out = Vec::with_capacity(old.len() * size);
            for &v in &old {
                out.extend_from_slice(bytes.get(v * size..(v + 1) * size).ok_or("an attribute is shorter than the mesh")?);
            }
            let source = d.json["accessors"][ai].clone();
            let kind = source["type"].as_str().unwrap_or("VEC3").to_string();
            let new = d.add_accessor(&out, ct, &kind, old.len());
            // glTF bounds use stored components, even for normalized data.
            // Measure only the retained vertices before restoring the flag.
            let bounded = source.get("min").is_some() || source.get("max").is_some();
            if bounded && matches!(ct, 5120..=5123 | 5126) {
                let (f, n) = d.floats(new)?;
                let (mut lo, mut hi) = (vec![f32::MAX; n], vec![f32::MIN; n]);
                for row in f.chunks_exact(n) {
                    for k in 0..n {
                        lo[k] = lo[k].min(row[k]);
                        hi[k] = hi[k].max(row[k]);
                    }
                }
                let bounds = |values: Vec<f32>| match ct {
                    5126 => json!(values),
                    _ => json!(values.into_iter().map(|v| v as i32).collect::<Vec<_>>()),
                };
                d.json["accessors"][new]["min"] = bounds(lo);
                d.json["accessors"][new]["max"] = bounds(hi);
            }
            if source["normalized"] == true {
                d.json["accessors"][new]["normalized"] = json!(true);
            }
            Ok(json!(new))
        };
        let mut q = p.clone();
        if let Some(a) = q["attributes"].as_object_mut() {
            for v in a.values_mut() {
                *v = gather(v)?;
            }
        }
        if let Some(targets) = q["targets"].as_array_mut() {
            for t in targets {
                if let Some(a) = t.as_object_mut() {
                    for v in a.values_mut() {
                        *v = gather(v)?;
                    }
                }
            }
        }
        q["indices"] = json!(d.add_indices(&new_indices));
        prims.push(q);
    }
    if prims.is_empty() {
        return Ok(None);
    }
    m["primitives"] = json!(prims);
    Ok(Some(m))
}

/// A copy of the model with every mesh at one level.
fn at_level(base: &Doc, level: &Level) -> Result<Doc, String> {
    let mut d = base.clone();
    let mut gone = Vec::new();
    for m in 0..list(&base.json, "meshes").len() {
        match reduced_mesh(&mut d, m, &level[m])? {
            Some(v) => d.json["meshes"][m] = v,
            None => gone.push(m as u64),
        }
    }
    for_each(&mut d.json, "nodes", |n| {
        if n["mesh"].as_u64().is_some_and(|m| gone.contains(&m)) {
            if let Some(o) = n.as_object_mut() {
                o.remove("mesh");
                o.remove("skin");
                o.remove("weights");
            }
        }
    });
    Ok(d)
}

fn material(d: &mut Doc, color: [f32; 4]) -> usize {
    d.push("materials", json!({"alphaMode": "BLEND", "doubleSided": true,
        "pbrMetallicRoughness": {"baseColorFactor": color, "metallicFactor": 0.0, "roughnessFactor": 0.8}}))
}

fn shape_mesh(d: &mut Doc, name: &str, s: &collide::Shape, material: Option<usize>) -> usize {
    let mid = s.points.iter().fold(Vec3::ZERO, |a, &b| a + b) / s.points.len().max(1) as f32;
    let (mut pos, mut nor) = (Vec::new(), Vec::new());
    for t in &s.tris {
        let [a, mut b, mut c] = t.map(|i| s.points[i as usize]);
        if (b - a).cross(c - a).dot((a + b + c) / 3.0 - mid) < 0.0 {
            std::mem::swap(&mut b, &mut c);
        }
        let n = (b - a).cross(c - a).normalize_or(Vec3::Y);
        for p in [a, b, c] {
            pos.extend(p.to_array());
            nor.extend(n.to_array());
        }
    }
    let indices: Vec<u32> = (0..pos.len() as u32 / 3).collect();
    let mut prim = json!({"attributes": {"POSITION": d.add_floats(&pos, "VEC3"), "NORMAL": d.add_floats(&nor, "VEC3")}, "indices": d.add_indices(&indices)});
    if let Some(m) = material {
        prim["material"] = json!(m);
    }
    d.push("meshes", json!({"name": name, "primitives": [prim]}))
}

fn trs(node: &mut Value, m: Mat4) {
    let (s, r, t) = m.to_scale_rotation_translation();
    node["translation"] = json!(t.to_array());
    node["rotation"] = json!(r.to_array());
    node["scale"] = json!(s.to_array());
}

/// Add collision nodes to `d`. `parent` false: a flat file, each part group at its world place.
fn add_collision(d: &mut Doc, sc: &Scene, parts: &[PartShapes], p: &Profile, inside: bool, color: bool) -> Vec<usize> {
    let mut roots = Vec::new();
    let mats: Vec<Option<usize>> = [[0.1, 0.9, 0.3, 0.35], [0.1, 0.5, 1.0, 0.35], [1.0, 0.6, 0.05, 0.35], [0.9, 0.15, 0.6, 0.35]]
        .into_iter()
        .map(|c| color.then(|| material(d, c)))
        .collect();
    let mut number = 0;
    for part in parts {
        let name = &sc.nodes[part.node].name;
        let mut kids = Vec::new();
        for (i, s) in part.fit.shapes.iter().enumerate() {
            let template = match s.kind {
                "box" => &p.naming.box_,
                "capsule" => &p.naming.capsule,
                _ => &p.naming.hull,
            };
            let node_name = fill(template, name, i);
            let mesh = shape_mesh(d, &node_name, s, mats[number % 4]);
            number += 1;
            kids.push(d.push("nodes", json!({"name": node_name, "mesh": mesh})));
        }
        if inside {
            let parent = &mut d.json["nodes"][part.node]["children"];
            if !parent.is_array() {
                *parent = json!([]);
            }
            parent.as_array_mut().expect("array").extend(kids.iter().map(|&k| json!(k)));
        } else {
            let mut group = json!({"name": name, "children": kids});
            trs(&mut group, sc.nodes[part.node].world);
            roots.push(d.push("nodes", group));
        }
    }
    roots
}

fn collision_file(sc: &Scene, parts: &[PartShapes], p: &Profile) -> Result<Vec<u8>, String> {
    let mut d = Doc { json: json!({"asset": {"version": "2.0", "generator": "reze ship"}}), bin: Vec::new() };
    let roots = add_collision(&mut d, sc, parts, p, false, false);
    d.json["scenes"] = json!([{"nodes": roots}]);
    d.json["scene"] = json!(0);
    d.write()
}

/// All levels in one file: each mesh node gets `_LOD0..n` children; MSFT_lod links them.
fn nodes_file(base: &Doc, sc: &Scene, levels: &[LodInfo], textures: &(Vec<texture::Image>, Vec<Vec<Vec<u8>>>), p: &Profile, coverage: &[f32]) -> Result<Doc, String> {
    let mut d = base.clone();
    let format = p.texture_format.as_str();
    texture::apply(&mut d, &textures.0, &textures.1[0], format);
    // Only nodes with animated morph weights need a record of their new meshes.
    let mut weight_lods: BTreeMap<u64, Vec<usize>> = list(&d.json, "animations")
        .iter()
        .flat_map(|a| list(a, "channels"))
        .filter(|c| c["target"]["path"] == "weights")
        .filter_map(|c| c["target"]["node"].as_u64())
        .map(|node| (node, Vec::new()))
        .collect();
    // A reduction depends on the source mesh and level alone. Keep the
    // placement, skin, weights and animation targets on distinct nodes.
    let mut reduced = BTreeMap::new();
    for (ni, node) in sc.nodes.iter().enumerate() {
        let Some(m) = node.mesh else { continue };
        let keys = ["mesh", "skin", "weights"];
        let taken: Vec<(&str, Value)> = keys.iter().filter_map(|&k| d.json["nodes"][ni].as_object_mut()?.remove(k).map(|v| (k, v))).collect();
        let mut ids = Vec::new();
        for (l, info) in levels.iter().enumerate() {
            let mi = match reduced.entry((m, l)) {
                Entry::Occupied(e) => *e.get(),
                Entry::Vacant(e) => {
                    let mesh = reduced_mesh(&mut d, m, &info.level[m])?;
                    *e.insert(mesh.map(|mesh| d.push("meshes", mesh)))
                }
            };
            let Some(mi) = mi else { continue };
            let mut child = json!({"name": fill(&p.naming.lod_node, &node.name, l), "extras": {"lod": l, "switch_distance": info.distance}});
            for (k, v) in &taken {
                child[*k] = v.clone();
            }
            child["mesh"] = json!(mi);
            ids.push(d.push("nodes", child));
        }
        let Some(&first) = ids.first() else { continue };
        if ids.len() > 1 {
            d.json["nodes"][first]["extensions"]["MSFT_lod"] = json!({"ids": ids[1..]});
            d.json["nodes"][first]["extras"]["MSFT_screencoverage"] = json!(coverage[..ids.len()]);
        }
        let children = &mut d.json["nodes"][ni]["children"];
        if !children.is_array() {
            *children = json!([]);
        }
        children.as_array_mut().expect("array").push(json!(first));
        if let Some(lods) = weight_lods.get_mut(&(ni as u64)) {
            *lods = ids;
        }
    }
    // Transforms still belong to the parent. Weights act on a mesh, so each
    // retained level needs its own channel pointing to the original sampler.
    if let Some((node, _)) = weight_lods.iter().find(|(_, lods)| lods.is_empty()) {
        return Err(format!("animated morph weights on node {node} have no mesh level to drive"));
    }
    for_each(&mut d.json, "animations", |a| {
        let Some(channels) = a.get_mut("channels").and_then(Value::as_array_mut) else { return };
        let mut extra = Vec::new();
        for channel in channels.iter_mut() {
            if channel["target"]["path"] != "weights" {
                continue;
            }
            let Some(node) = channel["target"]["node"].as_u64() else { continue };
            let Some((first, rest)) = weight_lods.get(&node).and_then(|ids| ids.split_first()) else { continue };
            channel["target"]["node"] = json!(first);
            for id in rest {
                let mut copy = channel.clone();
                copy["target"]["node"] = json!(id);
                extra.push(copy);
            }
        }
        channels.extend(extra);
    });
    if levels.len() > 1 && !list(&d.json, "extensionsUsed").iter().any(|e| e == "MSFT_lod") {
        d.push("extensionsUsed", json!("MSFT_lod"));
    }
    Ok(d)
}

/// What the kit layout takes along: one material's pictures, and what it has to leave behind.
struct Kit {
    /// image numbers of base color, normal and ORM
    maps: [usize; 3],
    /// the metal picture has no shade of its own in red
    no_shade: bool,
    lost: Vec<String>,
}

const KIT_MAPS: [&str; 3] = ["base", "normal", "orm"];

/// A kit is bare meshes with one set of pictures beside them. Says what stands in the way of that.
fn kit(d: &Doc, sc: &Scene) -> Result<Kit, String> {
    let no = |why: String| format!("layout \"kit\" writes bare meshes with one set of pictures: {why}");
    if !list(&d.json, "skins").is_empty() || !list(&d.json, "animations").is_empty() {
        return Err(no("this model has bones or clips, which need layout \"files\" or \"nodes\"".into()));
    }
    let prims = || list(&d.json, "meshes").iter().flat_map(|m| list(m, "primitives"));
    if prims().any(|p| !list(p, "targets").is_empty()) {
        return Err(no("this model has shape keys, which need layout \"files\" or \"nodes\"".into()));
    }
    if sc.meshes.iter().flatten().any(|p| p.normals.is_empty() || p.uvs.is_empty()) {
        return Err(no("every mesh needs normals and UVs".into()));
    }
    // two materials that differ only in name are one set
    let mut sets: Vec<(Value, String)> = Vec::new();
    for p in sc.meshes.iter().flatten() {
        let mut m = p.material.map_or(Value::Null, |m| d.json["materials"][m].clone());
        let name = m.as_object_mut().and_then(|o| o.remove("name")).and_then(|n| n.as_str().map(str::to_string));
        if !sets.iter().any(|(s, _)| *s == m) {
            sets.push((m, name.unwrap_or_else(|| "unnamed".into())));
        }
    }
    if sets.len() != 1 {
        let names: Vec<&str> = sets.iter().take(4).map(|s| s.1.as_str()).collect();
        let more = if sets.len() > 4 { ", ..." } else { "" };
        return Err(no(format!("it needs one material set, this model has {} ({}{more}). Paint it as one surface, or put it on one sheet with make --atlas", sets.len(), names.join(", "))));
    }
    let m = &sets[0].0;
    let slot = |at: &str| -> Result<Option<usize>, String> {
        let Some(t) = m.pointer(at) else { return Ok(None) };
        if t.pointer("/extensions/KHR_texture_transform").is_some() || t["texCoord"].as_u64().unwrap_or(0) != 0 {
            return Err(no(format!("{at} is moved, scaled or on a second UV set, which bare meshes cannot say. Bake it onto the model")));
        }
        let texture = &d.json["textures"][t["index"].as_u64().unwrap_or(0) as usize];
        Ok(texture["source"].as_u64().or_else(|| texture.pointer("/extensions/KHR_texture_basisu/source")?.as_u64()).map(|i| i as usize))
    };
    let found = [slot("/pbrMetallicRoughness/baseColorTexture")?, slot("/normalTexture")?, slot("/pbrMetallicRoughness/metallicRoughnessTexture")?];
    let missing: Vec<&str> = KIT_MAPS.into_iter().zip(&found).filter(|(_, f)| f.is_none()).map(|(n, _)| n).collect();
    let [Some(base), Some(normal), Some(orm)] = found else {
        return Err(no(format!("the material has no {} picture. Give it a baked or scanned surface", missing.join(" and no "))));
    };
    let shade = slot("/occlusionTexture")?;
    if shade.is_some_and(|s| s != orm) {
        return Err(no("shade has to be the red channel of the metal and roughness picture, not a picture of its own".into()));
    }
    let mut lost = Vec::new();
    for (at, plain) in [
        ("/pbrMetallicRoughness/baseColorFactor", json!([1.0, 1.0, 1.0, 1.0])),
        ("/pbrMetallicRoughness/metallicFactor", json!(1.0)),
        ("/pbrMetallicRoughness/roughnessFactor", json!(1.0)),
        ("/normalTexture/scale", json!(1.0)),
        ("/occlusionTexture/strength", json!(1.0)),
        ("/emissiveFactor", json!([0.0, 0.0, 0.0])),
        ("/alphaMode", json!("OPAQUE")),
        ("/doubleSided", json!(false)),
    ] {
        if let Some(v) = m.pointer(at).filter(|v| **v != plain) {
            lost.push(format!("{} {v}", at.rsplit('/').next().unwrap_or(at)));
        }
    }
    lost.extend(m["extensions"].as_object().into_iter().flatten().map(|(k, _)| k.clone()));
    if prims().any(|p| p["attributes"].get("TANGENT").is_none()) {
        lost.push("tangents (some meshes have none, so all go without)".into());
    }
    Ok(Kit { maps: [base, normal, orm], no_shade: shade.is_none(), lost })
}

/// One bare mesh per level, `lod0`, `lod1`, ..: no materials, every node's place baked in.
fn kit_file(base: &Doc, sc: &Scene, levels: &[LodInfo]) -> Result<Doc, String> {
    let mut from = base.clone();
    let mut d = Doc { json: json!({"asset": {"version": "2.0", "generator": "reze ship"}}), bin: Vec::new() };
    let mut roots = Vec::new();
    for (l, info) in levels.iter().enumerate() {
        let (mut pos, mut nor, mut uvs, mut tan, mut indices) = (vec![], vec![], vec![], vec![], Vec::<u32>::new());
        for node in &sc.nodes {
            let Some(m) = node.mesh else { continue };
            let Some(mesh) = reduced_mesh(&mut from, m, &info.level[m])? else { continue };
            let turn = Mat3::from_mat4(node.world);
            let square = turn.inverse().transpose();
            let mirrored = turn.determinant() < 0.0;
            // a node that is only moved leaves every bit of a direction as it was
            let still = turn == Mat3::IDENTITY;
            let turned = |by: Mat3, v: &[f32]| {
                let v = Vec3::from_slice(v);
                if still { v } else { (by * v).normalize_or(v) }
            };
            for p in list(&mesh, "primitives") {
                let first = pos.len() as u32 / 3;
                let read = |name: &str| p["attributes"][name].as_u64().map(|a| from.floats(a as usize)).transpose();
                for v in read("POSITION")?.unwrap_or_default().0.chunks_exact(3) {
                    pos.extend(node.world.transform_point3(Vec3::from_slice(v)).to_array());
                }
                for v in read("NORMAL")?.unwrap_or_default().0.chunks_exact(3) {
                    nor.extend(turned(square, v).to_array());
                }
                uvs.extend(read("TEXCOORD_0")?.unwrap_or_default().0);
                for v in read("TANGENT")?.unwrap_or_default().0.chunks_exact(4) {
                    tan.extend(turned(turn, v).to_array());
                    tan.push(if mirrored { -v[3] } else { v[3] });
                }
                let (mut own, _) = from.ints(p["indices"].as_u64().ok_or("a mesh has no indices")? as usize)?;
                if mirrored {
                    own.chunks_exact_mut(3).for_each(|t| t.swap(1, 2));
                }
                indices.extend(own.iter().map(|i| i + first));
            }
        }
        let mut attributes = json!({"POSITION": d.add_floats(&pos, "VEC3"), "NORMAL": d.add_floats(&nor, "VEC3"), "TEXCOORD_0": d.add_floats(&uvs, "VEC2")});
        if tan.len() / 4 == pos.len() / 3 {
            attributes["TANGENT"] = json!(d.add_floats(&tan, "VEC4"));
        }
        let name = format!("lod{l}");
        let prim = json!({"attributes": attributes, "indices": d.add_indices(&indices)});
        let mesh = d.push("meshes", json!({"name": name, "primitives": [prim]}));
        roots.push(d.push("nodes", json!({"name": name, "mesh": mesh})));
    }
    d.json["scenes"] = json!([{"nodes": roots}]);
    d.json["scene"] = json!(0);
    Ok(d)
}

/// Side by side copies of each level (for looking at them).
fn preview_lods(base: &Doc, levels: &[LodInfo], step: f32) -> Result<Vec<u8>, String> {
    let mut d = base.clone();
    d.json.as_object_mut().map(|o| o.remove("animations"));
    let nodes = list(&base.json, "nodes").to_vec();
    let roots: Vec<usize> = (0..nodes.len())
        .filter(|&i| !nodes.iter().any(|n| list(n, "children").iter().any(|c| c.as_u64() == Some(i as u64))))
        .collect();
    let mut scene_roots = Vec::new();
    for (l, info) in levels.iter().enumerate() {
        let first = list(&d.json, "nodes").len();
        for n in &nodes {
            let mut n = n.clone();
            if let Some(c) = n.get_mut("children").and_then(Value::as_array_mut) {
                c.iter_mut().for_each(|v| *v = json!(v.as_u64().unwrap_or(0) as usize + first));
            }
            if let Some(m) = n["mesh"].as_u64() {
                let o = n.as_object_mut().ok_or("bad node")?;
                o.remove("mesh");
                o.remove("skin");
                if let Some(mesh) = reduced_mesh(&mut d, m as usize, &info.level[m as usize])? {
                    n["mesh"] = json!(d.push("meshes", mesh));
                }
            }
            d.push("nodes", n);
        }
        let children: Vec<usize> = roots.iter().map(|r| r + first).collect();
        // front-three-quarter cameras look from +x, so nearest level goes first along -x
        scene_roots.push(d.push("nodes", json!({"name": format!("preview_{l}"), "children": children, "translation": [l as f32 * step, 0.0, 0.0]})));
    }
    d.json.as_object_mut().map(|o| o.remove("skins"));
    d.json["scenes"] = json!([{"nodes": scene_roots}]);
    d.json["scene"] = json!(0);
    d.write()
}

fn sockets(d: &Doc, sc: &Scene, p: &Profile) -> Vec<Value> {
    let prefix = p.naming.socket_prefix.to_lowercase();
    sc.nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.name.to_lowercase().starts_with(&prefix))
        .map(|(i, n)| {
            let local = scene::local_matrix(&d.json["nodes"][i]);
            let (_, r, t) = local.to_scale_rotation_translation();
            let (_, wr, wt) = n.world.to_scale_rotation_translation();
            json!({"name": n.name, "node": i, "parent": n.parent.map(|p| sc.nodes[p].name.clone()),
                "translation": t.to_array(), "rotation": r.to_array(), "model_translation": wt.to_array(), "model_rotation": wr.to_array()})
        })
        .collect()
}

fn clips(d: &Doc, sc: &Scene) -> Vec<Value> {
    list(&d.json, "animations")
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let duration = list(a, "samplers")
                .iter()
                .filter_map(|s| s["input"].as_u64())
                .filter_map(|i| d.floats(i as usize).ok())
                .flat_map(|(f, _)| f)
                .fold(0.0f32, f32::max);
            let mut nodes: Vec<&str> = list(a, "channels")
                .iter()
                .filter_map(|c| c["target"]["node"].as_u64())
                .filter_map(|n| sc.nodes.get(n as usize).map(|n| n.name.as_str()))
                .collect();
            nodes.sort_unstable();
            nodes.dedup();
            json!({"name": a["name"].as_str().map_or_else(|| format!("clip{i}"), str::to_string), "seconds": duration, "nodes": nodes})
        })
        .collect()
}

/// What the importer would do to `name`, by its ending: (ending, effect, where the ending starts).
/// Godot's rule: dots and the like become _, digits, spaces and _ at the end are skipped.
fn acted_on<'a>(name: &str, endings: &'a BTreeMap<String, String>) -> Option<(&'a str, &'a str, usize)> {
    let clean = name.replace(['.', ':', '@', '/', '"', '%'], "_").to_ascii_lowercase();
    let core = clean.trim_end_matches(|c: char| c.is_ascii_digit() || c <= ' ' || c == '_');
    endings.iter().find_map(|(word, effect)| {
        let head = core.strip_suffix(word.as_str())?;
        head.ends_with(['_', '-']).then(|| (word.as_str(), effect.as_str(), head.len()))
    })
}

/// A name close to `name` that the importer leaves alone: the word moves to the front.
fn safe_name(name: &str, at: usize, len: usize, endings: &BTreeMap<String, String>, taken: &[&str]) -> String {
    let (head, word, tail) = (name[..at].trim_end_matches(['_', '-']), &name[at..at + len], &name[at + len..]);
    let moved = if head.is_empty() { format!("{word}{tail}") } else { format!("{word}_{head}{tail}") };
    if acted_on(&moved, endings).is_none() && !taken.contains(&moved.as_str()) { moved } else { format!("{name}_part") }
}

/// One line per node or mesh name the importer acts on. Looks at the source names only: the
/// collision nodes ship adds itself are meant to be acted on.
fn importer_names(d: &Doc, sc: &Scene, importer: &profile::Importer) -> Vec<String> {
    let taken: Vec<&str> = sc.nodes.iter().map(|n| n.name.as_str()).collect();
    let nodes = taken.iter().map(|&n| ("", n, &importer.node));
    let meshes = list(&d.json, "meshes").iter().filter_map(|m| m["name"].as_str()).map(|n| ("mesh ", n, &importer.mesh));
    nodes
        .chain(meshes)
        .filter_map(|(what, name, endings)| {
            let (word, effect, at) = acted_on(name, endings)?;
            let safe = safe_name(name, at, word.len(), endings, &taken);
            Some(format!("{what}'{name}' ends in {word}: {effect}; rename it '{safe}'"))
        })
        .collect()
}

/// Collision for every part (skinned meshes: one shape per bone).
fn collisions(d: &Doc, sc: &Scene, soups: &[Soup], parts: &[usize], kind: &Kind, size: f32, tolerance: f32, source: &[Soup]) -> Result<Vec<PartShapes>, String> {
    let skinned = sc.nodes.iter().any(|n| n.skin.is_some() && n.mesh.is_some());
    // (node, what to wrap, what it must stay close to, pieces allowed)
    let mut jobs: Vec<(usize, Soup, Soup, u32)> = Vec::new();
    if skinned {
        let mut bones: std::collections::BTreeMap<usize, Soup> = Default::default();
        for n in &sc.nodes {
            let (Some(m), Some(skin)) = (n.mesh, n.skin) else { continue };
            let s = &d.json["skins"][skin];
            let joints: Vec<usize> = list(s, "joints").iter().filter_map(|v| v.as_u64().map(|v| v as usize)).collect();
            let binds = match s["inverseBindMatrices"].as_u64() {
                Some(i) => d.floats(i as usize)?.0.chunks_exact(16).map(Mat4::from_cols_slice).collect(),
                None => vec![Mat4::IDENTITY; joints.len()],
            };
            for p in &sc.meshes[m] {
                if p.skin.is_empty() {
                    continue;
                }
                let main: Vec<u32> = p.skin.iter().map(|(j, w)| j[(0..4).max_by(|&a, &b| w[a].total_cmp(&w[b])).unwrap_or(0)]).collect();
                let mut per: std::collections::BTreeMap<u32, Vec<u32>> = Default::default();
                for t in p.indices.chunks_exact(3) {
                    per.entry(main[t[0] as usize]).or_default().extend_from_slice(t);
                }
                for (joint, indices) in per {
                    let (Some(&node), Some(&bind)) = (joints.get(joint as usize), binds.get(joint as usize)) else {
                        return Err("skin weights name a joint that does not exist".into());
                    };
                    bones.entry(node).or_insert_with(Soup::new).add(p, &indices, bind);
                }
            }
        }
        jobs = bones.into_iter().map(|(node, soup)| (node, soup.copy(), soup, 4)).collect();
    }
    // unskinned parts share the piece budget by size
    let area: Vec<f32> = soups
        .iter()
        .zip(parts)
        .map(|(s, &node)| {
            if s.tris.is_empty() || (skinned && sc.nodes[node].skin.is_some()) {
                return 0.0;
            }
            let b = parry3d::bounding_volume::Aabb::from_points(s.points.iter().copied());
            let e = b.extents().length() * sc.nodes[node].world.to_scale_rotation_translation().0.abs().max_element();
            e * e
        })
        .collect();
    // parts under 5 % of the model are too small to matter for physics
    let big: Vec<bool> = area.iter().map(|&a| a > 0.0 && a.sqrt() >= size * 0.05).collect();
    let total: f32 = area.iter().zip(&big).filter(|(_, b)| **b).map(|(a, _)| a).sum();
    // every part gets one piece; what is left of the budget goes by size
    let spare = kind.collision_pieces.saturating_sub(big.iter().filter(|b| **b).count() as u32);
    for ((((&node, &a), &is_big), soup), model) in parts.iter().zip(&area).zip(&big).zip(soups).zip(source) {
        if is_big {
            let share = 1 + (spare as f32 * a / total.max(1e-9)).floor() as u32;
            jobs.push((node, soup.copy(), model.copy(), share));
        }
    }
    Ok(jobs
        .into_par_iter()
        .filter_map(|(node, soup, model, pieces)| {
            let scale = sc.nodes[node].world.to_scale_rotation_translation().0.abs().max_element().max(1e-6);
            let mut fit = collide::fit(&soup, &model, pieces, tolerance / scale)?;
            fit.error *= scale;
            fit.uncovered *= scale;
            Some(PartShapes { node, fit })
        })
        .collect())
}

pub fn ship(input: &[u8], p: &Profile, o: &Options) -> Result<Shipped, String> {
    let start = Instant::now();
    let kind = p.kind.get(&o.kind).ok_or_else(|| {
        format!("profile {} has no kind '{}'; use --kind {}", p.name, o.kind, p.kind.keys().cloned().collect::<Vec<_>>().join("|"))
    })?;
    let mut times: Vec<(&str, f64)> = Vec::new();
    let mut last = Instant::now();
    let mut lap = |name: &'static str, times: &mut Vec<(&str, f64)>| {
        times.push((name, last.elapsed().as_secs_f64()));
        last = Instant::now();
    };

    let mut doc = Doc::read(input)?;
    doc.select_static_scene()?;
    doc.expand_instances()?;
    let units = match p.units.as_str() {
        "cm" => 100.0,
        "mm" => 1000.0,
        _ => 1.0,
    };
    let metres = 1.0 / units;
    scene::convert(&mut doc, p.facing == "-z", units)?;
    let mut sc = scene::read(&doc)?;
    if sc.triangles() == 0 {
        return Err("the model has no triangles".into());
    }
    texture::split_roles(&mut doc)?;
    let kit = if p.layout == "kit" { Some(kit(&doc, &sc)?) } else { None };
    let mut moved = Vec3::ZERO;
    if p.origin != "keep" {
        moved = scene::recenter(&mut doc, &sc, 0.001 * units, p.origin == "ground-center")?;
        if moved != Vec3::ZERO {
            sc = scene::read(&doc)?;
        }
    }
    let (lo, hi) = sc.bounds();
    let size = (hi - lo).length().max(1e-6);
    let source_triangles = sc.triangles();
    let mut parts: Vec<usize> = (0..sc.nodes.len()).filter(|&i| sc.nodes[i].mesh.is_some()).map(|i| sc.part_of(i)).collect();
    parts.sort_unstable();
    parts.dedup();
    let part_scale: Vec<f32> = parts.iter().map(|&i| sc.nodes[i].world.to_scale_rotation_translation().0.abs().max_element()).collect();
    lap("read", &mut times);

    // detail levels
    let max_error = kind.max_error as f32 * size;
    if !max_error.is_finite() || kind.max_error < 0.0 {
        return Err(format!("kind.{}.max_error must be finite and nonnegative at model scale", o.kind));
    }
    let budget_keep = (kind.triangles as f64 / source_triangles as f64).min(1.0);
    let source = lod::part_soups(&sc, None, &parts);
    let morph_splits = lod::MorphSplits::read(&doc, &sc)?;
    let raw: Vec<(Level, (f32, f32))> = kind
        .lods
        .par_iter()
        .enumerate()
        .map(|(i, &ratio)| {
            // a source within budget stays untouched at full detail
            let mut keep = ratio * budget_keep;
            let mut limit = (max_error * (i as f32 + 1.0) / kind.lods.len() as f32).min(max_error);
            loop {
                let mut level = lod::level(&sc, keep, limit, i);
                morph_splits.protect(&sc, &mut level);
                if keep >= 1.0 {
                    return (level, (0.0, 0.0));
                }
                if i > 0 {
                    lod::restore(&sc, &mut level, &parts, keep, max_error * 0.5);
                    morph_splits.protect(&sc, &mut level);
                }
                let error = lod::shape_error(&source, &lod::part_soups(&sc, Some(&level), &parts), &part_scale);
                // too much lost: keep more and prune less
                if error.0 <= max_error || limit < max_error * 0.05 {
                    return (level, error);
                }
                // An exact or underflowed zero cannot shrink again. Even a
                // surface projected onto itself can have a small roundoff gap.
                if limit == 0.0 {
                    return (lod::level(&sc, 1.0, 0.0, i), (0.0, 0.0));
                }
                (keep, limit) = ((keep * 1.5).min(1.0), limit * 0.5);
            }
        })
        .collect();
    let focal = (p.screen.height_px / (2.0 * (p.screen.fov_deg.to_radians() / 2.0).tan())) as f32;
    let mut levels: Vec<LodInfo> = Vec::new();
    for (level, (error, gap)) in raw {
        let triangles = count(&sc, &level);
        // a level that barely differs from the one before is not worth a switch
        if triangles == 0 || levels.last().is_some_and(|prev: &LodInfo| triangles as f64 > prev.triangles as f64 * 0.85) {
            continue;
        }
        let distance = match levels.last() {
            None => 0.0,
            Some(prev) => (error * focal / p.screen.error_px as f32).max(prev.distance * 1.5).max(size),
        };
        levels.push(LodInfo { level, triangles, error, gap, distance });
    }
    lap("levels", &mut times);

    // collision, on a reduced copy when the model is heavy
    let tolerance = (kind.collision_error_cm * 0.01) as f32 * units;
    let proxy = levels.iter().rev().find(|l| l.error <= tolerance * 0.5).unwrap_or(&levels[0]);
    let soups = lod::part_soups(&sc, Some(&proxy.level), &parts);
    let wood = if o.kind == "plant" { trunk::collisions(&doc, &sc, &parts, kind, size, tolerance, units) } else { None };
    let (shapes, wood) = match wood {
        Some(w) => (w.shapes.into_iter().map(|(node, fit)| PartShapes { node, fit }).collect(), Some((w.text, w.none))),
        None => (collisions(&doc, &sc, &soups, &parts, kind, size, tolerance, &source)?, None),
    };
    lap("collision", &mut times);

    // textures
    let format = p.texture_format.as_str();
    let mut images = texture::plan(&doc, &sc, kind, metres as f64)?;
    if let Some(kit) = &kit {
        images.retain(|i| kit.maps.contains(&i.index));
        if let Some(orm) = images.iter_mut().find(|i| kit.no_shade && i.index == kit.maps[2]) {
            orm.rgba.chunks_exact_mut(4).for_each(|p| p[0] = 255);
        }
    }
    // a kit's three pictures stay as large as each other
    let texels = |images: &[texture::Image]| images.iter().map(|i| i.size.0 as u64 * i.size.1 as u64).sum::<u64>();
    let before = texels(&images);
    if p.texture_loss > 0.0 && kit.is_none() {
        texture::spare(&mut images, p.texture_loss, kind.texture_min);
    }
    let spared = 100 - texels(&images) * 100 / before.max(1);
    let file_levels = if p.layout == "files" { levels.len() } else { 1 };
    let encoded = texture::encode(&images, file_levels, format, &p.normal_format, kind.texture_min)?;
    let textures = (images, encoded);
    lap("textures", &mut times);

    // files
    let coverage: Vec<f32> = levels
        .iter()
        .enumerate()
        .map(|(i, _)| {
            levels.get(i + 1).map_or(0.0, |next| (size / (2.0 * next.distance * (p.screen.fov_deg as f32).to_radians().mul_add(0.5, 0.0).tan())).min(1.0))
        })
        .collect();
    let name = o.name.as_str();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let in_model = p.collision == "model";
    if p.layout == "files" {
        let built: Vec<(String, Vec<u8>)> = levels
            .par_iter()
            .enumerate()
            .map(|(i, info)| {
                let mut d = at_level(&doc, &info.level)?;
                texture::apply(&mut d, &textures.0, &textures.1[i], format);
                if in_model && i == 0 {
                    add_collision(&mut d, &sc, &shapes, p, true, false);
                }
                Ok((fill(&p.naming.lod_file, name, i), d.write()?))
            })
            .collect::<Result<_, String>>()?;
        files.extend(built);
    } else if let Some(kit) = &kit {
        files.push((fill(&p.naming.model_file, name, 0), kit_file(&doc, &sc, &levels)?.write()?));
        for (map, index) in KIT_MAPS.iter().zip(kit.maps) {
            let at = textures.0.iter().position(|i| i.index == index).ok_or("a kit picture is missing")?;
            files.push((format!("{map}.ktx2"), textures.1[0][at].clone()));
        }
    } else {
        let mut d = nodes_file(&doc, &sc, &levels, &textures, p, &coverage)?;
        if in_model {
            add_collision(&mut d, &sc, &shapes, p, true, false);
        }
        files.push((fill(&p.naming.model_file, name, 0), d.write()?));
    }
    if !in_model {
        files.push((fill(&p.naming.collision_file, name, 0), collision_file(&sc, &shapes, p)?));
    }
    let asset_bytes: usize = files.iter().map(|f| f.1.len()).sum();
    lap("write", &mut times);
    let hidden = unseen::find(&doc, &sc);
    lap("hidden", &mut times);

    // report
    let cm = 100.0 * metres;
    let sockets = sockets(&doc, &sc, p);
    let clips = clips(&doc, &sc);
    let mut rules = Vec::new();
    let r = &mut rules;
    rule(r, "facing and units", true, format!("{} forward, {} (input read as +z, metres)", p.facing, p.units), "");
    let (lo_m, hi_m) = (lo * metres, hi * metres);
    let centered = ((lo_m.x + hi_m.x) / 2.0).abs() < 0.01 && ((lo_m.z + hi_m.z) / 2.0).abs() < 0.01;
    let stands = match p.origin.as_str() {
        "keep" => true,
        "center" => centered,
        _ => centered && lo_m.y.abs() < 0.01,
    };
    let mut detail = match (moved == Vec3::ZERO, p.origin.as_str()) {
        (true, _) => "on the origin as given".into(),
        (_, "center") => format!("moved {:.1} cm to the middle on x and z, height left alone (lowest point at {:.1} cm)", moved.length() * cm, lo_m.y * 100.0),
        _ => format!("moved {:.1} cm to stand on the origin", moved.length() * cm),
    };
    if stands && moved.y * cm > 0.1 {
        detail += &format!("; its base was {:.1} cm below ground and was lifted out", moved.y * cm);
        warn(r, "origin", detail, "if it belongs in the ground, origin = \"keep\" in the profile leaves it there; origin = \"center\" centers x and z only");
    } else {
        rule(r, "origin", stands, detail, "move the model so the middle of its base is at 0,0,0");
    }
    let size_m = (hi - lo) * metres;
    rule(
        r,
        "real size",
        size_m.max_element() > 0.01 && size_m.max_element() < 2000.0,
        format!("{:.2} x {:.2} x {:.2} m", size_m.x, size_m.y, size_m.z),
        "the input must be in metres; check its units",
    );
    rule(
        r,
        "triangles",
        levels[0].triangles <= kind.triangles,
        format!("{} at full detail, budget {}{}", levels[0].triangles, kind.triangles, if levels[0].triangles < source_triangles { format!(" (reduced from {source_triangles})") } else { String::new() }),
        "lower sides/segments in the source, or raise the budget in the profile",
    );
    let levels_ok = levels.len() >= kind.lods.len().min(2) || source_triangles < 500;
    let detail = format!("{} levels of {} asked: {}", levels.len(), kind.lods.len(), levels.iter().map(|l| l.triangles.to_string()).collect::<Vec<_>>().join(" / "));
    if levels_ok && levels.len() > 1 && !p.importer.levels.is_empty() {
        warn(r, "detail levels", format!("{detail}. {}", p.importer.levels), "");
    } else {
        rule(r, "detail levels", levels_ok, detail, "raise kind.max_error so far levels may change more");
    }
    let worst_lod = levels.iter().map(|l| l.error).fold(0.0, f32::max);
    rule(
        r,
        "detail level shape",
        worst_lod <= max_error && levels.iter().all(|l| l.gap <= max_error),
        format!("99 % of every level within {:.1} cm of the source, allowed {:.1} cm; largest single gap {:.1} cm", worst_lod * cm, max_error * cm, levels.iter().map(|l| l.gap).fold(0.0, f32::max) * cm),
        "thin separate pieces are being dropped: join them to the body or raise kind.max_error",
    );
    let bad_name = sc.nodes.iter().find(|n| !n.name.chars().all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c)));
    let mut names: Vec<&str> = parts.iter().map(|&i| sc.nodes[i].name.as_str()).collect();
    names.sort_unstable();
    let double = names.windows(2).find(|w| w[0] == w[1]).map(|w| w[0]);
    let taken = importer_names(&doc, &sc, &p.importer);
    let plain = bad_name.is_none() && double.is_none();
    if plain && !taken.is_empty() {
        warn(r, "names", taken.join("; "), "");
    } else {
        rule(
            r,
            "names",
            plain,
            match (bad_name, double) {
                (Some(n), _) => format!("'{}' has a character engines may reject", n.name),
                (_, Some(n)) => format!("two parts are called '{n}'"),
                _ => format!("{} parts, unique plain names", parts.len()),
            },
            "rename the part using letters, digits, _ - .",
        );
    }
    let pieces: usize = shapes.iter().map(|s| s.fit.shapes.len()).sum();
    let skinned = !list(&doc.json, "skins").is_empty();
    let allowed = (kind.collision_pieces as usize).max(shapes.len()) + if skinned { list(&doc.json, "nodes").len() } else { 0 };
    let said = format!("{pieces} pieces for {} parts, budget {}", shapes.len(), kind.collision_pieces) + &wood.as_ref().map_or(String::new(), |(text, _)| format!(": {text}"));
    if wood.as_ref().is_some_and(|w| w.1) {
        warn(r, "collision pieces", said, "if a player should bump into it, ship it as --kind prop");
    } else if !skinned && pieces <= allowed && pieces > kind.collision_pieces as usize {
        // every named part keeps a shape of its own, so many parts go over a small budget
        warn(r, "collision pieces", format!("{said}: over it, since each named part gets at least one"), "join parts that never move apart, or raise collision_pieces");
    } else {
        rule(r, "collision pieces", pieces > 0 && pieces <= allowed, said, "raise collision_pieces or join parts");
    }
    match hidden {
        Ok(found) => match unseen::say(&found, source_triangles) {
            Some(said) => warn(r, "hidden parts", said, "leave them out, unless the game opens, breaks or enters the model"),
            None => rule(r, "hidden parts", true, "every part that stands still can be seen".into(), ""),
        },
        Err(e) => warn(r, "hidden parts", format!("not looked for: {e}"), ""),
    }
    let worst = shapes.iter().max_by(|a, b| a.fit.error.total_cmp(&b.fit.error));
    let worst_error = worst.map_or(0.0, |s| s.fit.error);
    rule(
        r,
        "collision fit",
        worst_error <= tolerance,
        if shapes.is_empty() { "nothing to measure".into() } else { format!("no shape sticks out more than {:.1} cm (worst part '{}'), limit {} cm", worst_error * cm, worst.map_or("", |s| &sc.nodes[s.node].name), kind.collision_error_cm) },
        "raise collision_pieces or collision_error_cm, or split that part into named parts",
    );
    let skin_bad = sc.meshes.iter().flatten().flat_map(|p| &p.skin).filter(|(_, w)| (w.iter().sum::<f32>() - 1.0).abs() > 0.01).count();
    if skinned {
        rule(r, "skin weights", skin_bad == 0, format!("{skin_bad} vertices whose weights do not add to 1"), "normalise the skin weights");
    }
    let used_materials: std::collections::BTreeSet<usize> = sc.meshes.iter().flatten().filter_map(|p| p.material).collect();
    rule(r, "materials", used_materials.len() <= kind.materials, format!("{} used, budget {}", used_materials.len(), kind.materials), "share paints between parts or use a texture sheet");
    let missing_uv = sc.meshes.iter().flatten().filter(|p| p.uvs.is_empty() && p.material.is_some_and(|m| {
        let mut textured = false;
        crate::glb::texture_slots(&mut doc.json["materials"][m].clone(), &mut |_| textured = true);
        textured
    })).count();
    rule(r, "UVs", missing_uv == 0, format!("{missing_uv} textured meshes without UVs"), "unwrap or box-project those meshes");
    let biggest = textures.0.iter().map(|i| i.size.0.max(i.size.1)).max().unwrap_or(0);
    let thin: Vec<&texture::Image> = textures.0.iter().filter(|i| i.density > 0.0 && i.density < kind.px_per_m * 0.5 && i.size.0 < kind.texture_max && i.size.1 < kind.texture_max).collect();
    rule(
        r,
        "textures",
        biggest <= kind.texture_max && thin.is_empty(),
        format!("{} textures as {format}{}, largest {biggest} px, {} below half of {} px/m because the source is small{}", textures.0.len(), if p.normal_format.is_empty() { String::new() } else { format!(" (normal {})", p.normal_format) }, thin.len(), kind.px_per_m, if spared > 0 { format!("; {spared} % fewer pixels where the pictures hold no detail") } else { String::new() }),
        "make those textures larger in the source (size 512 or 1024)",
    );
    if let Some(kit) = &kit {
        if kit.lost.is_empty() {
            rule(r, "kit", true, "bare meshes, with base, normal and orm beside them".into(), "");
        } else {
            warn(r, "kit", format!("bare meshes cannot carry: {}", kit.lost.join(", ")), "bake it into the pictures, or set it in the game's own material");
        }
    }
    let mut unknown: Vec<String> = Vec::new();
    for (_, bytes) in files.iter().filter(|f| f.0.ends_with(".glb")) {
        for e in list(&Doc::read(bytes)?.json, "extensionsUsed") {
            let e = e.as_str().unwrap_or("").to_string();
            if !p.extensions.contains(&e) && !unknown.contains(&e) {
                unknown.push(e);
            }
        }
    }
    rule(r, "glTF extensions", unknown.is_empty(), if unknown.is_empty() { "all allowed".into() } else { format!("not allowed: {}", unknown.join(", ")) }, "remove the feature or add the extension to the profile");
    let mb = asset_bytes as f64 / 1e6;
    rule(r, "file size", mb <= kind.file_mb, format!("{mb:.1} MB in all files, budget {} MB", kind.file_mb), "lower triangles or texture sizes (compressed textures help)");
    lap("check", &mut times);
    let pass = rules.iter().all(|r| r.pass);

    if o.preview {
        let step = -(hi.x - lo.x).max((hi.z - lo.z) * 0.8) * 1.25;
        let mut preview = doc.clone();
        let full = if textures.1.is_empty() { &[][..] } else { &textures.1[0][..] };
        // previews keep PNG sources so that any viewer can open them
        if format == "png" {
            texture::apply(&mut preview, &textures.0, full, format);
        }
        files.push((format!("{name}.preview_lods.glb"), preview_lods(&preview, &levels, step)?));
        let mut col = at_level(&preview, &levels[0].level)?;
        add_collision(&mut col, &sc, &shapes, p, true, true);
        files.push((format!("{name}.preview_col.glb"), col.write()?));
    }

    let seconds = start.elapsed().as_secs_f64();
    let lods_json: Vec<Value> = levels
        .iter()
        .enumerate()
        .map(|(i, l)| json!({"level": i, "triangles": l.triangles, "shape_error_cm": l.error * cm, "largest_gap_cm": l.gap * cm, "switch_distance": l.distance,
            "file": (p.layout == "files").then(|| fill(&p.naming.lod_file, name, i))}))
        .collect();
    let parts_json: Vec<Value> = shapes
        .iter()
        .map(|s| json!({"part": sc.nodes[s.node].name, "error_cm": s.fit.error * cm, "uncovered_cm": s.fit.uncovered * cm,
            "shapes": s.fit.shapes.iter().map(|x| json!({"type": x.kind, "data": x.data})).collect::<Vec<_>>()}))
        .collect();
    let textures_json: Vec<Value> = textures
        .0
        .iter()
        .map(|i| json!({"image": i.index, "from": [i.width, i.height], "to": [i.size.0, i.size.1], "px_per_m": i.density.round()}))
        .collect();
    let manifest = json!({
        "asset": name, "kind": o.kind, "profile": p.name, "units": p.units, "facing": p.facing, "pass": pass,
        "size_m": size_m.to_array(), "lods": lods_json, "collision": parts_json, "textures": textures_json,
        "sockets": sockets, "clips": clips, "rules": rules,
    });
    let mut text = format!("{name} ({}, profile {}): {}\n", o.kind, p.name, if pass { "PASS" } else { "FAIL" });
    for x in &rules {
        let state = if x.warn { "warn" } else if x.pass { "pass" } else { "FAIL" };
        text += &format!("  {state} {:<18} {}\n", x.rule, x.detail);
        if !x.fix.is_empty() {
            text += &format!("       fix: {}\n", x.fix);
        }
    }
    for (i, l) in levels.iter().enumerate() {
        text += &format!("  LOD{i}: {:>7} triangles, shape error {:5.1} cm (largest {:5.1}), from {:6.1} {}\n", l.triangles, l.error * cm, l.gap * cm, l.distance, p.units);
    }
    let uncovered = shapes.iter().map(|s| s.fit.uncovered).fold(0.0, f32::max);
    let count_of = |k: &str| shapes.iter().flat_map(|s| &s.fit.shapes).filter(|s| s.kind == k).count();
    text += &format!("  collision: {} box, {} capsule, {} hull; error {:.1} cm, uncovered {:.1} cm\n", count_of("box"), count_of("capsule"), count_of("hull"), worst_error * cm, uncovered * cm);
    text += &format!("  {mb:.2} MB, {seconds:.2} s ({})", times.iter().map(|(n, s)| format!("{n} {s:.2}")).collect::<Vec<_>>().join(", "));
    files.push((format!("{name}.ship.json"), serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?));
    // Check actual file names after deciding which levels, previews and
    // colliders exist. A constant LOD file name is fine for a single level.
    let mut destinations = std::collections::BTreeSet::new();
    for (file, _) in &files {
        let path = std::path::Path::new(file);
        use std::path::Component;
        if path.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
            return Err(format!("ship output '{file}' would leave the output folder. Use names inside it in the profile"));
        }
        // Leading "./" survives Path comparisons, unlike internal "./".
        // Windows takes "A.glb" and "a.glb" for one file.
        if !destinations.insert(path.strip_prefix(".").unwrap_or(path).to_string_lossy().to_lowercase()) {
            return Err(format!("two ship outputs use '{file}'. Choose distinct file names in the profile"));
        }
    }
    Ok(Shipped { files, rules, manifest, pass, text })
}
