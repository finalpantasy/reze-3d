//! Finished models put whole into a scene: the bytes of each file go in once, and every copy is a few nodes
//! that point at them. Nothing is decoded, so whatever a material says stays as its file has it.

use std::collections::HashMap;
use std::fs::File;
use std::io::{copy, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

/// A copy of a model: the node of the scene that holds its place, and the file.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub node: String,
    pub file: PathBuf,
    /// The script line that asked for it.
    pub line: usize,
}

/// Extensions a model may insist on: the ones whose numbers are moved below, or that hold none.
const KNOWN: [&str; 12] = [
    "KHR_mesh_quantization", "KHR_texture_transform", "KHR_texture_basisu", "EXT_texture_webp", "KHR_lights_punctual",
    "EXT_mesh_gpu_instancing", "MSFT_lod", "EXT_meshopt_compression", "KHR_draco_mesh_compression", "KHR_materials_unlit",
    "KHR_materials_transmission", "KHR_materials_volume",
];

const NO_ROOM: &str = "the scene would be over 4 GB, the most one .glb holds; use fewer different models, or smaller ones (reze make --textures 2k)";

struct Model {
    path: PathBuf,
    /// Where its binary part starts in its file, and how long it is.
    from: u64,
    long: u64,
    nodes: Vec<Value>,
    roots: Vec<u64>,
    skins: Vec<Value>,
    /// Its clips in the joined file: the number there, and the channels one copy adds.
    clips: Vec<(usize, Vec<Value>)>,
}

fn list(v: &Value, key: &str) -> Vec<Value> {
    v[key].as_array().cloned().unwrap_or_default()
}

fn count(root: &Value, key: &str) -> u64 {
    root[key].as_array().map_or(0, |a| a.len() as u64)
}

fn append(root: &mut Value, key: &str, more: Vec<Value>) {
    if more.is_empty() {
        return;
    }
    match root[key].as_array_mut() {
        Some(a) => a.extend(more),
        None => root[key] = more.into(),
    }
}

/// Moves the number at `key`, if there is one.
fn shift(v: &mut Value, key: &str, by: u64) {
    if let Some(n) = v.get(key).and_then(Value::as_u64) {
        v[key] = json!(n + by);
    }
}

fn shift_all(v: Option<&mut Value>, by: u64) {
    let each = |x: &mut Value| if let Some(n) = x.as_u64() { *x = json!(n + by) };
    match v {
        Some(Value::Object(o)) => o.values_mut().for_each(each),
        Some(Value::Array(a)) => a.iter_mut().for_each(each),
        _ => {}
    }
}

/// Every `...Texture: {index}` of a material, however deep an extension keeps it.
fn shift_pictures(v: &mut Value, by: u64) {
    match v {
        Value::Object(o) => o.iter_mut().for_each(|(k, x)| {
            if k.ends_with("Texture") { shift(x, "index", by) }
            shift_pictures(x, by);
        }),
        Value::Array(a) => a.iter_mut().for_each(|x| shift_pictures(x, by)),
        _ => {}
    }
}

fn number(b: &[u8]) -> u64 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64
}

/// The JSON of a .glb, where its binary part starts and how long it is.
pub fn head(file: &mut (impl Read + Seek)) -> Result<(Value, u64, u64), String> {
    let bad = |_| "the file ends too soon".to_string();
    let end = file.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut h = [0u8; 20];
    file.read_exact(&mut h).map_err(bad)?;
    let long = number(&h[12..]);
    if &h[..4] != b"glTF" || number(&h[4..]) != 2 || &h[16..] != b"JSON" || 20 + long > end {
        return Err("this is not a whole .glb file".into());
    }
    let mut text = vec![0; long as usize];
    file.read_exact(&mut text).map_err(bad)?;
    let json = serde_json::from_slice(&text).map_err(|e| format!("its description can't be read: {e}"))?;
    let mut c = [0u8; 8];
    if 28 + long > end {
        return Ok((json, 20 + long, 0));
    }
    file.read_exact(&mut c).map_err(bad)?;
    let bin = number(&c);
    if &c[4..] != b"BIN\0" || 28 + long + bin > end {
        return Err("its binary part is damaged".into());
    }
    Ok((json, 28 + long, bin))
}

/// Adds everything of a model but its nodes, whose numbers are only known copy by copy.
fn take_in(root: &mut Value, path: &Path, at: u64) -> Result<Model, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let (mut j, from, long) = head(&mut file)?;
    if count(&j, "buffers") > 1 || j["buffers"][0]["uri"].is_string() || list(&j, "images").iter().any(|i| i["uri"].is_string()) {
        return Err("a model has to hold all its data in the one .glb, uncompressed; write it again with reze convert or without --compress".into());
    }
    for (key, all) in [("extensionsUsed", false), ("extensionsRequired", true)] {
        for e in list(&j, key) {
            let name = e.as_str().unwrap_or_default().to_string();
            if all && !KNOWN.contains(&name.as_str()) && !name.starts_with("KHR_materials_") {
                return Err(format!("it needs {name}, which can't be put into a scene"));
            }
            if name != "KHR_materials_variants" && !list(root, key).contains(&e) {
                append(root, key, vec![e]);
            }
        }
    }
    let was = |key| count(root, key);
    let (views, places, images, samplers, textures) = (was("bufferViews"), was("accessors"), was("images"), was("samplers"), was("textures"));
    let (materials, meshes) = (was("materials"), was("meshes"));
    let lamps = root["extensions"]["KHR_lights_punctual"]["lights"].as_array().map_or(0, |a| a.len() as u64);

    let mut all = list(&j, "bufferViews");
    for v in &mut all {
        v["byteOffset"] = json!(v["byteOffset"].as_u64().unwrap_or(0) + at);
        if let Some(p) = v.pointer_mut("/extensions/EXT_meshopt_compression") {
            p["byteOffset"] = json!(p["byteOffset"].as_u64().unwrap_or(0) + at);
        }
    }
    append(root, "bufferViews", all);
    let mut all = list(&j, "accessors");
    for a in &mut all {
        shift(a, "bufferView", views);
        for part in ["/sparse/indices", "/sparse/values"] {
            if let Some(p) = a.pointer_mut(part) { shift(p, "bufferView", views) }
        }
    }
    append(root, "accessors", all);
    let mut all = list(&j, "images");
    all.iter_mut().for_each(|i| shift(i, "bufferView", views));
    append(root, "images", all);
    append(root, "samplers", list(&j, "samplers"));
    let mut all = list(&j, "textures");
    for t in &mut all {
        shift(t, "sampler", samplers);
        shift(t, "source", images);
        for e in t.get_mut("extensions").and_then(Value::as_object_mut).into_iter().flat_map(Map::values_mut) { shift(e, "source", images) }
    }
    append(root, "textures", all);
    let mut all = list(&j, "materials");
    for m in &mut all {
        shift_pictures(m, textures);
        shift_all(m.pointer_mut("/extensions/MSFT_lod/ids"), materials);
    }
    append(root, "materials", all);
    let mut all = list(&j, "meshes");
    for p in all.iter_mut().filter_map(|m| m["primitives"].as_array_mut()).flatten() {
        shift_all(p.get_mut("attributes"), places);
        shift(p, "indices", places);
        shift(p, "material", materials);
        for t in p.get_mut("targets").and_then(Value::as_array_mut).into_iter().flatten() { shift_all(Some(t), places) }
        if let Some(e) = p.get_mut("extensions").and_then(Value::as_object_mut) {
            e.remove("KHR_materials_variants");
            if let Some(d) = e.get_mut("KHR_draco_mesh_compression") { shift(d, "bufferView", views) }
        }
    }
    append(root, "meshes", all);
    let more = j.pointer("/extensions/KHR_lights_punctual/lights").and_then(Value::as_array).cloned().unwrap_or_default();
    if !more.is_empty() {
        append(&mut root["extensions"]["KHR_lights_punctual"], "lights", more);
    }

    let mut nodes = list(&j, "nodes");
    let mut below = vec![false; nodes.len()];
    for n in &mut nodes {
        shift(n, "mesh", meshes);
        // a model's own camera has no business in a street
        if let Some(o) = n.as_object_mut() { o.remove("camera"); }
        if let Some(l) = n.pointer_mut("/extensions/KHR_lights_punctual") { shift(l, "light", lamps) }
        shift_all(n.pointer_mut("/extensions/EXT_mesh_gpu_instancing/attributes"), places);
        for c in list(n, "children") {
            if let Some(b) = c.as_u64().and_then(|c| below.get_mut(c as usize)) { *b = true }
        }
    }
    let shown = &j["scenes"][j["scene"].as_u64().unwrap_or(0) as usize];
    let roots = match shown["nodes"].as_array() {
        Some(a) => a.iter().filter_map(Value::as_u64).collect(),
        None => (0..nodes.len()).filter(|i| !below[*i]).map(|i| i as u64).collect(),
    };
    let mut skins = list(&j, "skins");
    skins.iter_mut().for_each(|s| shift(s, "inverseBindMatrices", places));
    let mut clips = Vec::new();
    for mut a in j["animations"].as_array_mut().map(std::mem::take).unwrap_or_default() {
        for s in a["samplers"].as_array_mut().into_iter().flatten() {
            shift(s, "input", places);
            shift(s, "output", places);
        }
        let channels: Vec<Value> = list(&a, "channels").into_iter().filter(|c| c["target"]["node"].is_u64()).collect();
        if !channels.is_empty() {
            a["channels"] = json!([]);
            clips.push((count(root, "animations") as usize, channels));
            append(root, "animations", vec![a]);
        }
    }
    Ok(Model { path: path.into(), from, long, nodes, roots, skins, clips })
}

fn stand(root: &mut Value, m: &Model, holder: usize) {
    let (first, skins) = (count(root, "nodes"), count(root, "skins"));
    let mut nodes = m.nodes.clone();
    for n in &mut nodes {
        shift_all(n.get_mut("children"), first);
        shift_all(n.pointer_mut("/extensions/MSFT_lod/ids"), first);
        shift(n, "skin", skins);
    }
    let mut own = m.skins.clone();
    for s in &mut own {
        shift_all(s.get_mut("joints"), first);
        shift(s, "skeleton", first);
    }
    append(root, "nodes", nodes);
    append(root, "skins", own);
    append(&mut root["nodes"][holder], "children", m.roots.iter().map(|r| json!(r + first)).collect());
    for (clip, channels) in &m.clips {
        let mut channels = channels.clone();
        channels.iter_mut().for_each(|c| shift(&mut c["target"], "node", first));
        append(&mut root["animations"][*clip], "channels", channels);
    }
}

fn padded(n: u64, to: u64) -> u64 {
    n.div_ceil(to) * to
}

/// Writes the scene `glb` with every model in its place. Gives the number of bytes and of different models.
/// An error starts with the line of the script.
pub fn join(glb: &[u8], models: &[Placed], out: &mut impl Write) -> Result<(u64, usize), String> {
    let (mut root, from, long) = head(&mut std::io::Cursor::new(glb))?;
    let by_name: HashMap<String, usize> = list(&root, "nodes").iter().enumerate()
        .filter_map(|(i, n)| Some((n["name"].as_str()?.to_string(), i))).collect();
    let mut all: Vec<Model> = Vec::new();
    let mut spans = Vec::new();
    let mut end = long;
    for p in models {
        let fail = |e: String| format!("line {}: model '{}': {e}", p.line, p.file.display());
        let k = match all.iter().position(|m| m.path == p.file) {
            Some(k) => k,
            None => {
                let at = padded(end, 16);
                let m = take_in(&mut root, &p.file, at).map_err(fail)?;
                spans.push(at);
                end = at + m.long;
                all.push(m);
                all.len() - 1
            }
        };
        let holder = *by_name.get(&p.node).ok_or_else(|| fail(format!("its place '{}' is not in the scene", p.node)))?;
        stand(&mut root, &all[k], holder);
    }
    let bin = padded(end, 4);
    if bin > 0 {
        root["buffers"] = json!([{"byteLength": bin}]);
    }
    let mut text = root.to_string().into_bytes();
    text.resize(padded(text.len() as u64, 4) as usize, b' ');
    let total = 28 + text.len() as u64 + bin;
    let size = u32::try_from(total).map_err(|_| NO_ROOM.to_string())?;
    let mut write = |b: &[u8]| out.write_all(b).map_err(|e| e.to_string());
    write(b"glTF")?;
    write(&2u32.to_le_bytes())?;
    write(&size.to_le_bytes())?;
    write(&(text.len() as u32).to_le_bytes())?;
    write(b"JSON")?;
    write(&text)?;
    write(&(bin as u32).to_le_bytes())?;
    write(b"BIN\0")?;
    write(&glb[from as usize..(from + long) as usize])?;
    let mut at = long;
    for (m, start) in all.iter().zip(&spans) {
        out.write_all(&vec![0; (start - at) as usize]).map_err(|e| e.to_string())?;
        let mut file = File::open(&m.path).map_err(|e| e.to_string())?;
        file.seek(SeekFrom::Start(m.from)).map_err(|e| e.to_string())?;
        if copy(&mut file.take(m.long), out).map_err(|e| e.to_string())? != m.long {
            return Err(format!("'{}' changed while it was read", m.path.display()));
        }
        at = start + m.long;
    }
    out.write_all(&vec![0; (bin - at) as usize]).map_err(|e| e.to_string())?;
    Ok((total, all.len()))
}
