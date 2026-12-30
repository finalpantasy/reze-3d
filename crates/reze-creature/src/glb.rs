//! Reads what the checks need from a .glb, and writes shape keys into a finished one.

use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom, Write};

pub struct Glb {
    pub root: Value,
    pub bin: Vec<u8>,
}

struct ChunkLayout {
    json: (usize, usize),
    bin: Option<(usize, usize)>,
}

fn word(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

fn scan_chunks(bytes: &[u8]) -> Result<ChunkLayout, String> {
    if bytes.get(..4) != Some(b"glTF") {
        return Err("this is not a .glb file".into());
    }
    let cut = || "this .glb is cut short".to_string();
    let (mut at, mut json, mut bin) = (12usize, None, None);
    while at + 8 <= bytes.len() {
        let len = word(bytes, at).ok_or_else(cut)?;
        let start = at + 8;
        let end = start.checked_add(len).filter(|e| *e <= bytes.len()).ok_or_else(cut)?;
        match &bytes[at + 4..start] {
            b"JSON" => json = Some((start, len)),
            b"BIN\0" => bin = Some((start, len)),
            _ => {}
        }
        at = end;
    }
    Ok(ChunkLayout {
        json: json.ok_or("this .glb has no JSON part")?,
        bin,
    })
}

fn read_header_and_json(file: &mut std::fs::File) -> Result<(Value, Option<(u64, usize)>), String> {
    let io = |e: std::io::Error| e.to_string();
    let file_len = file.metadata().map_err(io)?.len();
    let mut head = [0u8; 12];
    if file_len < 12 {
        return Err("this is not a .glb file".into());
    }
    file.read_exact(&mut head).map_err(io)?;
    if &head[..4] != b"glTF" {
        return Err("this is not a .glb file".into());
    }
    let cut = || "this .glb is cut short".to_string();
    let (mut at, mut json, mut bin) = (12u64, None, None);
    while at + 8 <= file_len {
        file.seek(SeekFrom::Start(at)).map_err(io)?;
        let mut ch = [0u8; 8];
        file.read_exact(&mut ch).map_err(io)?;
        let len = u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]) as u64;
        let start = at.checked_add(8).ok_or_else(cut)?;
        let end = start.checked_add(len).filter(|e| *e <= file_len).ok_or_else(cut)?;
        match &ch[4..8] {
            b"JSON" => json = Some((start, usize::try_from(len).map_err(|_| cut())?)),
            b"BIN\0" => bin = Some((start, usize::try_from(len).map_err(|_| cut())?)),
            _ => {}
        }
        at = end;
    }
    let (json_start, json_len) = json.ok_or("this .glb has no JSON part")?;
    file.seek(SeekFrom::Start(json_start)).map_err(io)?;
    let mut json_bytes = vec![0u8; json_len];
    file.read_exact(&mut json_bytes).map_err(io)?;
    let root = serde_json::from_slice(&json_bytes).map_err(|e| format!("bad JSON in the .glb: {e}"))?;
    Ok((root, bin))
}

fn finalize_json(root: &mut Value, bin_len: usize) -> Result<(Vec<u8>, usize), String> {
    if bin_len > 0 {
        root["buffers"] = json!([{ "byteLength": bin_len }]);
    }
    let mut text = serde_json::to_vec(root).map_err(|e| e.to_string())?;
    while text.len() % 4 != 0 {
        text.push(b' ');
    }
    let total = 20u64 + text.len() as u64 + if bin_len > 0 { 8 + bin_len as u64 } else { 0 };
    if total > u32::MAX as u64 {
        return Err("this model with its shape keys is over the 4 GB a .glb can hold".into());
    }
    Ok((text, total as usize))
}

fn glb_head(text: &[u8], bin_len: usize, total: usize) -> Vec<u8> {
    let has = bin_len > 0;
    let mut head = Vec::with_capacity(20 + text.len() + if has { 8 } else { 0 });
    head.extend_from_slice(b"glTF");
    for n in [2u32, total as u32, text.len() as u32] {
        head.extend_from_slice(&n.to_le_bytes());
    }
    head.extend_from_slice(b"JSON");
    head.extend_from_slice(text);
    if has {
        head.extend_from_slice(&(bin_len as u32).to_le_bytes());
        head.extend_from_slice(b"BIN\0");
    }
    head
}

impl Glb {
    pub fn parse(bytes: &[u8]) -> Result<Glb, String> {
        let layout = scan_chunks(bytes)?;
        let root = serde_json::from_slice(&bytes[layout.json.0..layout.json.0 + layout.json.1])
            .map_err(|e| format!("bad JSON in the .glb: {e}"))?;
        let bin = match layout.bin {
            Some((start, len)) => bytes[start..start + len].to_vec(),
            None => Vec::new(),
        };
        Ok(Glb { root, bin })
    }

    pub fn write(mut self) -> Result<Vec<u8>, String> {
        self.pad();
        let bin_len = self.bin.len();
        let (text, total) = finalize_json(&mut self.root, bin_len)?;
        let head = glb_head(&text, bin_len, total);
        if bin_len == 0 {
            return Ok(head);
        }
        let head_len = head.len();
        self.bin.reserve_exact(head_len);
        self.bin.resize(head_len + bin_len, 0);
        self.bin.copy_within(..bin_len, head_len);
        self.bin[..head_len].copy_from_slice(&head);
        Ok(self.bin)
    }

    fn pad(&mut self) {
        pad_tail(0, &mut self.bin);
    }

    pub fn list(&self, key: &str) -> &[Value] {
        self.root[key].as_array().map_or(&[], Vec::as_slice)
    }

    /// All numbers of an accessor, and how many make up one entry.
    pub fn numbers(&self, accessor: usize) -> Result<(Vec<f64>, usize), String> {
        let bad = |what: &str| format!("accessor {accessor}: {what}");
        let a = self.list("accessors").get(accessor).ok_or_else(|| bad("missing"))?;
        let int = |v: &Value, k: &str| v[k].as_u64().unwrap_or(0) as usize;
        let wide = match a["type"].as_str() {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4") => 4,
            Some("MAT4") => 16,
            _ => return Err(bad("unknown type")),
        };
        let kind = int(a, "componentType");
        let size = match kind {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            _ => return Err(bad("unknown number format")),
        };
        if a.get("sparse").is_some() {
            return Err(bad("sparse data is not supported"));
        }
        let view = a["bufferView"]
            .as_u64()
            .and_then(|v| self.list("bufferViews").get(v as usize))
            .ok_or_else(|| bad("no buffer view"))?;
        let step = match int(view, "byteStride") {
            0 => size * wide,
            s => s,
        };
        let start = int(view, "byteOffset") + int(a, "byteOffset");
        let count = int(a, "count");
        let end = count
            .saturating_sub(1)
            .checked_mul(step)
            .and_then(|e| e.checked_add(start + size * wide))
            .ok_or_else(|| bad("too large"))?;
        if count > 0 && end > self.bin.len() {
            return Err(bad("runs past the end of the file"));
        }
        let unit = a["normalized"].as_bool().unwrap_or(false);
        let mut out = Vec::with_capacity(count * wide);
        for i in 0..count {
            for k in 0..wide {
                let b = &self.bin[start + i * step + k * size..];
                let (x, top) = match kind {
                    5120 => (b[0] as i8 as f64, 127.0),
                    5121 => (b[0] as f64, 255.0),
                    5122 => (i16::from_le_bytes([b[0], b[1]]) as f64, 32767.0),
                    5123 => (u16::from_le_bytes([b[0], b[1]]) as f64, 65535.0),
                    5125 => (u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64, 1.0),
                    _ => (f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64, 1.0),
                };
                out.push(if unit { (x / top).max(-1.0) } else { x });
            }
        }
        Ok((out, wide))
    }
}

fn pad_tail(bin_base: usize, tail: &mut Vec<u8>) {
    while (bin_base + tail.len()) % 4 != 0 {
        tail.push(0);
    }
}

fn json_list<'a>(root: &'a Value, key: &str) -> &'a [Value] {
    root[key].as_array().map_or(&[], Vec::as_slice)
}

fn push_json(root: &mut Value, list: &str, v: Value) -> usize {
    if !root[list].is_array() {
        root[list] = json!([]);
    }
    let a = root[list].as_array_mut().unwrap();
    a.push(v);
    a.len() - 1
}

fn push_floats(
    root: &mut Value,
    bin_base: usize,
    tail: &mut Vec<u8>,
    data: &[f32],
    wide: usize,
    vertex: bool,
    range: bool,
) -> usize {
    pad_tail(bin_base, tail);
    let start = bin_base + tail.len();
    tail.extend(data.iter().flat_map(|x| x.to_le_bytes()));
    let mut view = json!({"buffer": 0, "byteOffset": start, "byteLength": data.len() * 4});
    if vertex {
        view["target"] = json!(34962);
    }
    let view = push_json(root, "bufferViews", view);
    let mut a = json!({
        "bufferView": view, "componentType": 5126, "count": data.len() / wide,
        "type": if wide == 3 { "VEC3" } else { "SCALAR" },
    });
    if range {
        let edge = |start: f32, f: fn(f32, f32) -> f32| {
            (0..wide)
                .map(|k| data.iter().skip(k).step_by(wide).copied().fold(start, f))
                .collect::<Vec<f32>>()
        };
        a["min"] = json!(edge(f32::INFINITY, f32::min));
        a["max"] = json!(edge(f32::NEG_INFINITY, f32::max));
    }
    push_json(root, "accessors", a)
}

/// One shape key of one mesh: how far every point and normal moves.
#[derive(Clone, Debug, PartialEq)]
pub struct Morph {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
}

/// How strong the keys of a mesh are over a clip.
#[derive(Clone, Debug, PartialEq)]
pub struct MorphClip {
    pub clip: String,
    pub times: Vec<f64>,
    /// key name and one value for each time
    pub values: Vec<(String, Vec<f64>)>,
    /// Meters per second the ground goes back under a walk, written into the clip.
    pub speed: Option<f64>,
    /// The clip plays once; x, y, z and degrees to the left the creature has gone at its end.
    pub end: Option<[f64; 4]>,
    /// Hands and feet that hold on: joint, grip, times and path of each.
    pub contacts: Vec<Value>,
}

/// An imported sampler belongs to one node, unlike authored keys addressed by name.
pub struct WeightSampler<'a> {
    pub clip: &'a str,
    pub interpolation: &'a str,
    pub times: &'a [f32],
    pub values: &'a [f32],
}

pub struct MeshWeights<'a> {
    pub node: &'a str,
    pub defaults: &'a [f32],
    pub override_weights: Option<&'a [f32]>,
    pub tracks: Vec<WeightSampler<'a>>,
}

fn add_weights(
    root: &mut Value, bin_base: usize, tail: &mut Vec<u8>, nodes: &[usize],
    track: &WeightSampler<'_>,
) -> Result<(), String> {
    let input = push_floats(root, bin_base, tail, track.times, 1, false, true);
    let output = push_floats(root, bin_base, tail, track.values, 1, false, false);
    let found = json_list(root, "animations").iter().position(|a| a["name"] == track.clip);
    let clip = found.unwrap_or_else(|| {
        push_json(root, "animations", json!({"name": track.clip, "samplers": [], "channels": []}))
    });
    let a = &mut root["animations"][clip];
    let samplers = a["samplers"].as_array_mut().ok_or("an animation has no samplers")?;
    let sampler = samplers.len();
    samplers.push(json!({"input": input, "interpolation": track.interpolation, "output": output}));
    let channels = a["channels"].as_array_mut().ok_or("an animation has no channels")?;
    for node in nodes {
        channels.push(json!({"sampler": sampler, "target": {"node": node, "path": "weights"}}));
    }
    Ok(())
}

fn apply_morphs<'a>(
    root: &mut Value,
    bin_base: usize,
    tail: &mut Vec<u8>,
    meshes: impl Iterator<Item = (&'a str, &'a [Morph], Option<MeshWeights<'a>>)>,
    clips: &[MorphClip],
) -> Result<(), String> {
    // A character may have many material primitives and many copies. Resolve
    // emitted meshes and their holders once instead of scanning per primitive.
    let mut by_name = std::collections::HashMap::<String, Vec<usize>>::new();
    for (i, m) in json_list(root, "meshes").iter().enumerate() {
        if let Some(name) = m["name"].as_str() {
            by_name.entry(name.into()).or_default().push(i);
        }
    }
    let mut users = vec![Vec::new(); json_list(root, "meshes").len()];
    for (i, n) in json_list(root, "nodes").iter().enumerate() {
        if let Some(group) = n["mesh"].as_u64().and_then(|m| users.get_mut(m as usize)) {
            group.push(i);
        }
    }
    for (name, morphs, weights) in meshes {
        for &mesh in by_name.get(name).into_iter().flatten() {
            let position = root["meshes"][mesh]["primitives"][0]["attributes"]["POSITION"].as_u64();
            let count = position
                .and_then(|a| json_list(root, "accessors").get(a as usize))
                .and_then(|a| a["count"].as_u64())
                .unwrap_or(0);
            let mut targets = Vec::new();
            for m in morphs {
                if m.positions.len() as u64 != count {
                    return Err(format!(
                        "shape key '{}' was made for {} points but mesh '{name}' now has {count}; make the key after the last change to the mesh",
                        m.name,
                        m.positions.len()
                    ));
                }
                let p = push_floats(root, bin_base, tail, m.positions.as_flattened(), 3, true, true);
                let n = push_floats(root, bin_base, tail, m.normals.as_flattened(), 3, true, false);
                targets.push(json!({"POSITION": p, "NORMAL": n}));
            }
            let names: Vec<&str> = morphs.iter().map(|m| m.name.as_str()).collect();
            let m = &mut root["meshes"][mesh];
            m["primitives"][0]["targets"] = json!(targets);
            if !m["extras"].is_object() { m["extras"] = json!({}); }
            m["extras"]["targetNames"] = json!(names);
            let nodes = &users[mesh];
            if let Some(w) = &weights {
                if w.defaults.len() != morphs.len() || w.override_weights.is_some_and(|v| v.len() != morphs.len()) {
                    return Err(format!("mesh '{name}' has changed shape keys since import"));
                }
                root["meshes"][mesh]["weights"] = json!(w.defaults);
                let node = nodes.iter().copied().find(|&n| {
                    let id = &root["nodes"][n]["name"];
                    id == w.node || id.as_str().and_then(|s| s.strip_suffix("__geom")) == Some(w.node)
                }).ok_or_else(|| format!("missing morph node '{}' for mesh '{name}'", w.node))?;
                if let Some(values) = w.override_weights {
                    root["nodes"][node]["weights"] = json!(values);
                }
                for track in &w.tracks {
                    add_weights(root, bin_base, tail, &[node], track)?;
                }
                // An unrelated authored expression may have the same display name.
                continue;
            }
            root["meshes"][mesh]["weights"] = json!(vec![0.0; morphs.len()]);
            for c in clips {
                let mut rows = vec![0.0f32; c.times.len() * morphs.len()];
                let mut used = false;
                for (k, values) in &c.values {
                    let Some(i) = names.iter().position(|n| n == k) else { continue };
                    used = true;
                    for (t, x) in values.iter().enumerate().take(c.times.len()) {
                        rows[t * morphs.len() + i] = *x as f32;
                    }
                }
                if !used || nodes.is_empty() {
                    continue;
                }
                let times: Vec<f32> = c.times.iter().map(|t| *t as f32).collect();
                add_weights(root, bin_base, tail, nodes, &WeightSampler {
                    clip: &c.clip, interpolation: "LINEAR", times: &times, values: &rows,
                })?;
            }
        }
    }
    for c in clips {
        let found = json_list(root, "animations").iter().position(|a| a["name"] == c.clip.as_str());
        let Some(i) = found else { continue };
        if let Some(v) = c.speed {
            root["animations"][i]["extras"] = json!({ "ground_speed_mps": v });
        }
        if let Some([x, y, z, turn]) = c.end {
            let e = &mut root["animations"][i]["extras"];
            e["loop"] = json!(false);
            e["end_move_m"] = json!([x, y, z]);
            e["end_turn_deg"] = json!(turn);
        }
        if !c.contacts.is_empty() {
            root["animations"][i]["extras"]["contacts"] = json!(c.contacts);
        }
    }
    Ok(())
}

/// Adds the shape keys, given by mesh name, to a finished .glb.
pub fn add_morphs<'a>(
    bytes: &[u8],
    meshes: impl Iterator<Item = (&'a str, &'a [Morph])>,
    clips: &[MorphClip],
) -> Result<Vec<u8>, String> {
    let mut g = Glb::parse(bytes)?;
    apply_morphs(&mut g.root, 0, &mut g.bin, meshes.map(|(k, m)| (k, m, None)), clips)?;
    g.write()
}

/// Adds the shape keys in place, reusing the input buffer's BIN allocation.
pub fn add_morphs_into<'a>(
    bytes: Vec<u8>,
    meshes: impl Iterator<Item = (&'a str, &'a [Morph])>,
    clips: &[MorphClip],
) -> Result<Vec<u8>, String> {
    add_morphs_into_with_weights(bytes, meshes.map(|(k, m)| (k, m, None)), clips)
}

pub fn add_morphs_into_with_weights<'a>(
    mut bytes: Vec<u8>,
    meshes: impl Iterator<Item = (&'a str, &'a [Morph], Option<MeshWeights<'a>>)>,
    clips: &[MorphClip],
) -> Result<Vec<u8>, String> {
    let layout = scan_chunks(&bytes)?;
    let mut root = serde_json::from_slice(&bytes[layout.json.0..layout.json.0 + layout.json.1])
        .map_err(|e| format!("bad JSON in the .glb: {e}"))?;
    match layout.bin {
        Some((start, len)) => {
            bytes.truncate(start + len);
            bytes.drain(..start);
        }
        None => bytes.clear(),
    }
    let orig_len = bytes.len();
    let lead_pad = (4 - (orig_len % 4)) % 4;
    let bin_base = orig_len.checked_add(lead_pad).ok_or("this model is too large for a .glb")?;
    let mut tail = Vec::new();
    apply_morphs(&mut root, bin_base, &mut tail, meshes, clips)?;
    pad_tail(bin_base, &mut tail);
    let total_bin = bin_base
        .checked_add(tail.len())
        .ok_or("this model with its shape keys is over the 4 GB a .glb can hold")?;
    let (text, total) = finalize_json(&mut root, total_bin)?;
    let head = glb_head(&text, total_bin, total);
    if total_bin == 0 {
        return Ok(head);
    }
    let head_len = head.len();
    bytes.reserve_exact(head_len + lead_pad + tail.len());
    bytes.resize(head_len + orig_len + lead_pad, 0);
    bytes.copy_within(..orig_len, head_len);
    bytes[..head_len].copy_from_slice(&head);
    if lead_pad > 0 {
        bytes[head_len + orig_len..head_len + orig_len + lead_pad].fill(0);
    }
    bytes.extend_from_slice(&tail);
    Ok(bytes)
}

/// Streams a .glb from `src` to `dst` with shape keys appended, never loading the base BIN into
/// memory. Calls `also` with every byte written in order. Returns the finished byte count.
pub fn add_morphs_stream<'a>(
    src: &std::path::Path,
    dst: impl Write,
    meshes: impl Iterator<Item = (&'a str, &'a [Morph])>,
    clips: &[MorphClip],
    also: impl FnMut(&[u8]),
) -> Result<usize, String> {
    add_morphs_stream_with_weights(src, dst, meshes.map(|(k, m)| (k, m, None)), clips, also)
}

pub fn add_morphs_stream_with_weights<'a>(
    src: &std::path::Path,
    mut dst: impl Write,
    meshes: impl Iterator<Item = (&'a str, &'a [Morph], Option<MeshWeights<'a>>)>,
    clips: &[MorphClip],
    mut also: impl FnMut(&[u8]),
) -> Result<usize, String> {
    let io = |e: std::io::Error| e.to_string();
    let mut reader = std::fs::File::open(src).map_err(io)?;
    let (mut root, bin) = read_header_and_json(&mut reader)?;
    let (orig_offset, orig_len) = bin.unwrap_or((0, 0));
    let lead_pad = (4 - (orig_len % 4)) % 4;
    let bin_base = orig_len.checked_add(lead_pad).ok_or("this model is too large for a .glb")?;
    let mut tail = Vec::new();
    apply_morphs(&mut root, bin_base, &mut tail, meshes, clips)?;
    pad_tail(bin_base, &mut tail);
    let total_bin = bin_base
        .checked_add(tail.len())
        .ok_or("this model with its shape keys is over the 4 GB a .glb can hold")?;
    let (text, total) = finalize_json(&mut root, total_bin)?;
    let head = glb_head(&text, total_bin, total);
    dst.write_all(&head).map_err(io)?;
    also(&head);
    if orig_len > 0 {
        reader.seek(SeekFrom::Start(orig_offset)).map_err(io)?;
        let mut left = orig_len;
        let mut buf = vec![0u8; (1 << 20).min(left)];
        while left > 0 {
            let want = buf.len().min(left);
            reader.read_exact(&mut buf[..want]).map_err(io)?;
            dst.write_all(&buf[..want]).map_err(io)?;
            also(&buf[..want]);
            left -= want;
        }
    }
    if lead_pad > 0 {
        let zeros = [0u8; 4];
        dst.write_all(&zeros[..lead_pad]).map_err(io)?;
        also(&zeros[..lead_pad]);
    }
    if !tail.is_empty() {
        dst.write_all(&tail).map_err(io)?;
        also(&tail);
    }
    Ok(total)
}
