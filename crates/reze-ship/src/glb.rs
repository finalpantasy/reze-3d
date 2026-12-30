//! A GLB kept as JSON plus one buffer, so that everything it holds survives.
//! Data is added by appending; `write` keeps only what is referenced.
use serde_json::{json, Map, Value};

mod instances;
mod source;

#[derive(Clone)]
pub struct Doc {
    pub json: Value,
    pub bin: Vec<u8>,
}

fn u32_at(b: &[u8], o: usize) -> usize {
    b.get(o..o + 4).map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize)
}

fn comp_size(ct: u64) -> Result<usize, String> {
    match ct {
        5120 | 5121 => Ok(1),
        5122 | 5123 => Ok(2),
        5125 | 5126 => Ok(4),
        _ => Err(format!("unknown accessor component type {ct}")),
    }
}

fn comps(t: &str) -> Result<usize, String> {
    match t {
        "SCALAR" => Ok(1),
        "VEC2" => Ok(2),
        "VEC3" => Ok(3),
        "VEC4" | "MAT2" => Ok(4),
        "MAT3" => Ok(9),
        "MAT4" => Ok(16),
        _ => Err(format!("unknown accessor type {t}")),
    }
}

pub fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map_or(&[], Vec::as_slice)
}

impl Doc {
    pub fn read(bytes: &[u8]) -> Result<Doc, String> {
        if bytes.len() < 20 || &bytes[0..4] != b"glTF" || u32_at(bytes, 4) != 2 {
            return Err("not a .glb (glTF 2.0 binary) file".into());
        }
        let (mut off, mut json, mut bin) = (12, None, Vec::new());
        while off + 8 <= bytes.len() {
            let len = u32_at(bytes, off);
            let chunk = bytes.get(off + 8..off + 8 + len).ok_or("the .glb is cut short; export it again")?;
            match &bytes[off + 4..off + 8] {
                b"JSON" => json = Some(serde_json::from_slice::<Value>(chunk).map_err(|e| format!("bad glTF JSON: {e}"))?),
                b"BIN\0" => bin = chunk.to_vec(),
                _ => {}
            }
            off += 8 + len;
        }
        let json = json.ok_or("the .glb has no JSON chunk")?;
        if list(&json, "buffers").len() > 1 || list(&json, "buffers").iter().any(|b| b.get("uri").is_some()) {
            return Err("the .glb uses outside buffers; export one self-contained .glb".into());
        }
        Ok(Doc { json, bin })
    }

    /// (element bytes tightly packed, component type, components, count)
    pub fn raw(&self, index: usize) -> Result<(Vec<u8>, u64, usize, usize), String> {
        let a = self.json["accessors"].get(index).ok_or(format!("accessor {index} is missing"))?;
        if a.get("sparse").is_some() {
            return Err("sparse accessors are not supported; export without them".into());
        }
        let ct = a["componentType"].as_u64().unwrap_or(0);
        let n = comps(a["type"].as_str().unwrap_or(""))?;
        let number = |object: &Value, key: &str, default: Option<usize>| {
            object.get(key).map_or(default, |v| v.as_u64().and_then(|u| usize::try_from(u).ok()))
                .ok_or_else(|| format!("invalid {key} for accessor {index}"))
        };
        let count = number(a, "count", None)?;
        let size = comp_size(ct)? * n;
        let view = &self.json["bufferViews"][number(a, "bufferView", None)?];
        if number(view, "buffer", None)? != 0 {
            return Err(format!("missing buffer for accessor {index}"));
        }
        let offset = number(view, "byteOffset", Some(0))?;
        let length = number(view, "byteLength", None)?;
        let data = self.bin.get(offset..).and_then(|b| b.get(..length))
            .ok_or_else(|| format!("buffer view for accessor {index} points outside the file"))?;
        let base = number(a, "byteOffset", Some(0))?;
        let stride = number(view, "byteStride", Some(size))?;
        // Check the last element against its own view, even if more data follows.
        let end = count.checked_sub(1).map_or(Some(base), |last| {
            last.checked_mul(stride)?.checked_add(base)?.checked_add(size)
        });
        if stride < size || end.is_none_or(|e| e > data.len()) {
            return Err(format!("accessor {index} has an invalid stride or points outside its buffer view"));
        }
        if stride == size {
            return Ok((data[base..base + count * size].to_vec(), ct, n, count));
        }
        let mut out = Vec::with_capacity(count * size);
        for i in 0..count {
            let at = base + i * stride;
            out.extend_from_slice(&data[at..at + size]);
        }
        Ok((out, ct, n, count))
    }

    /// All components as f32 (normalized integers are scaled).
    pub fn floats(&self, index: usize) -> Result<(Vec<f32>, usize), String> {
        let (b, ct, n, _) = self.raw(index)?;
        // Quantized positions and UVs can use the integer range directly.
        // In that case their scale is supplied by the asset.
        let normalized = self.json["accessors"][index]["normalized"].as_bool().unwrap_or(false);
        let integer = |v: f32, max: f32| if normalized { (v / max).max(-1.0) } else { v };
        let out: Vec<f32> = match ct {
            5126 => b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
            5121 => b.iter().map(|&v| integer(v as f32, 255.0)).collect(),
            5123 => b.chunks_exact(2).map(|c| integer(u16::from_le_bytes([c[0], c[1]]) as f32, 65535.0)).collect(),
            5120 => b.iter().map(|&v| integer(v as i8 as f32, 127.0)).collect(),
            5122 => b.chunks_exact(2).map(|c| integer(i16::from_le_bytes([c[0], c[1]]) as f32, 32767.0)).collect(),
            _ => return Err("integer data where numbers were expected".into()),
        };
        if out.iter().any(|v| !v.is_finite()) {
            return Err("the .glb holds a number that is not finite".into());
        }
        Ok((out, n))
    }

    pub fn ints(&self, index: usize) -> Result<(Vec<u32>, usize), String> {
        let (b, ct, n, _) = self.raw(index)?;
        let out = match ct {
            5121 => b.iter().map(|&v| v as u32).collect(),
            5123 => b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]) as u32).collect(),
            5125 => b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
            _ => return Err("expected whole numbers".into()),
        };
        Ok((out, n))
    }

    pub fn push(&mut self, key: &str, value: Value) -> usize {
        if !self.json[key].is_array() {
            self.json[key] = json!([]);
        }
        let a = self.json[key].as_array_mut().expect("array");
        a.push(value);
        a.len() - 1
    }

    pub fn add_view(&mut self, bytes: &[u8]) -> usize {
        while self.bin.len() % 4 != 0 {
            self.bin.push(0);
        }
        let v = json!({"buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len()});
        self.bin.extend_from_slice(bytes);
        self.push("bufferViews", v)
    }

    pub fn add_accessor(&mut self, bytes: &[u8], ct: u64, kind: &str, count: usize) -> usize {
        let view = self.add_view(bytes);
        self.push("accessors", json!({"bufferView": view, "componentType": ct, "type": kind, "count": count}))
    }

    pub fn add_floats(&mut self, data: &[f32], kind: &str) -> usize {
        let n = comps(kind).unwrap_or(1);
        let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
        let i = self.add_accessor(&bytes, 5126, kind, data.len() / n);
        if kind == "VEC3" && !data.is_empty() {
            let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
            for p in data.chunks_exact(3) {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
            self.json["accessors"][i]["min"] = json!(lo);
            self.json["accessors"][i]["max"] = json!(hi);
        }
        i
    }

    pub fn add_indices(&mut self, indices: &[u32]) -> usize {
        if indices.iter().all(|&i| i < 65535) {
            let b: Vec<u8> = indices.iter().flat_map(|&i| (i as u16).to_le_bytes()).collect();
            self.add_accessor(&b, 5123, "SCALAR", indices.len())
        } else {
            let b: Vec<u8> = indices.iter().flat_map(|&i| i.to_le_bytes()).collect();
            self.add_accessor(&b, 5125, "SCALAR", indices.len())
        }
    }

    // Leave the original accessors and buffer in place until final serialization.
    fn retain_mesh_assets(j: &mut Value) {
        // meshes used by any node
        prune(j, "meshes", |j, f| {
            for_each(j, "nodes", |n| f(&mut n["mesh"]));
        });
        prune(j, "materials", |j, f| {
            for_each(j, "meshes", |m| for_each(m, "primitives", |p| f(&mut p["material"])));
        });
        prune(j, "textures", |j, f| {
            for_each(j, "materials", |m| texture_slots(m, f));
        });
        prune(j, "images", |j, f| {
            for_each(j, "textures", |t| {
                f(&mut t["source"]);
                if let Some(e) = t.pointer_mut("/extensions/KHR_texture_basisu/source") {
                    f(e);
                }
            });
        });
        prune(j, "samplers", |j, f| {
            for_each(j, "textures", |t| f(&mut t["sampler"]));
        });
    }

    /// Serialize, keeping only the meshes, materials, textures, images and data in use.
    pub fn write(&self) -> Result<Vec<u8>, String> {
        let mut j = self.json.clone();
        Self::retain_mesh_assets(&mut j);
        // accessors
        prune(&mut j, "accessors", |j, f| {
            for_each(j, "meshes", |m| {
                for_each(m, "primitives", |p| {
                    f(&mut p["indices"]);
                    if let Some(a) = p["attributes"].as_object_mut() {
                        a.values_mut().for_each(&mut *f);
                    }
                    if let Some(targets) = p["targets"].as_array_mut() {
                        for t in targets {
                            if let Some(a) = t.as_object_mut() {
                                a.values_mut().for_each(&mut *f);
                            }
                        }
                    }
                })
            });
            for_each(j, "nodes", |n| {
                if let Some(attrs) = n.pointer_mut("/extensions/EXT_mesh_gpu_instancing/attributes").and_then(Value::as_object_mut) {
                    attrs.values_mut().for_each(&mut *f);
                }
            });
            for_each(j, "skins", |s| f(&mut s["inverseBindMatrices"]));
            for_each(j, "animations", |a| {
                for_each(a, "samplers", |s| {
                    f(&mut s["input"]);
                    f(&mut s["output"]);
                })
            });
        });
        // rebuild the buffer
        let mut out = Doc { json: json!({}), bin: Vec::new() };
        // The primitive references now use compact indices, including morph
        // attributes. Only reading the original payload needs the old index.
        let vertex: std::collections::HashSet<usize> = list(&j, "meshes")
            .iter()
            .flat_map(|m| list(m, "primitives"))
            .flat_map(|p| p.get("attributes").into_iter().chain(list(p, "targets")))
            .filter_map(Value::as_object)
            .flat_map(Map::values)
            .filter_map(|v| v.as_u64().map(|v| v as usize))
            .collect();
        if let Some(accessors) = j.get_mut("accessors").and_then(Value::as_array_mut) {
            for (index, a) in accessors.iter_mut().enumerate() {
                let old = a["_old"].as_u64().unwrap_or(0) as usize;
                let (mut bytes, ct, n, count) = self.raw(old)?;
                let size = comp_size(ct)? * n;
                let view = if vertex.contains(&index) && size % 4 != 0 {
                    let stride = size.div_ceil(4) * 4;
                    let mut wide = vec![0; count * stride];
                    for i in 0..count {
                        wide[i * stride..i * stride + size].copy_from_slice(&bytes[i * size..(i + 1) * size]);
                    }
                    bytes = wide;
                    let v = out.add_view(&bytes);
                    out.json["bufferViews"][v]["byteStride"] = json!(stride);
                    v
                } else {
                    out.add_view(&bytes)
                };
                let o = a.as_object_mut().ok_or("bad accessor")?;
                o.remove("_old");
                o.remove("byteOffset");
                o.insert("bufferView".into(), json!(view));
            }
        }
        if let Some(images) = j.get_mut("images").and_then(Value::as_array_mut) {
            for img in images.iter_mut() {
                img.as_object_mut().map(|o| o.remove("_old"));
                if let Some(v) = img["bufferView"].as_u64() {
                    let view = &self.json["bufferViews"][v as usize];
                    let at = view["byteOffset"].as_u64().unwrap_or(0) as usize;
                    let len = view["byteLength"].as_u64().unwrap_or(0) as usize;
                    let bytes = self.bin.get(at..at + len).ok_or("image points outside the file")?;
                    img["bufferView"] = json!(out.add_view(bytes));
                }
            }
        }
        for key in ["meshes", "materials", "textures", "samplers"] {
            for_each(&mut j, key, |v| {
                v.as_object_mut().map(|o| o.remove("_old"));
            });
        }
        while out.bin.len() % 4 != 0 {
            out.bin.push(0);
        }
        let root = j.as_object_mut().ok_or("bad glTF root")?;
        if out.bin.is_empty() {
            root.remove("bufferViews");
            root.remove("buffers");
        } else {
            root.insert("bufferViews".into(), out.json["bufferViews"].take());
            root.insert("buffers".into(), json!([{"byteLength": out.bin.len()}]));
        }
        root.retain(|_, v| v.as_array().is_none_or(|a| !a.is_empty()));
        let mut text = serde_json::to_vec(&j).map_err(|e| e.to_string())?;
        while text.len() % 4 != 0 {
            text.push(b' ');
        }
        let bin_part = if out.bin.is_empty() { 0 } else { 8 + out.bin.len() };
        let total = 12 + 8 + text.len() + bin_part;
        let mut glb = Vec::with_capacity(total);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total as u32).to_le_bytes());
        glb.extend_from_slice(&(text.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"JSON");
        glb.extend_from_slice(&text);
        if !out.bin.is_empty() {
            glb.extend_from_slice(&(out.bin.len() as u32).to_le_bytes());
            glb.extend_from_slice(b"BIN\0");
            glb.extend_from_slice(&out.bin);
        }
        Ok(glb)
    }
}

pub fn for_each(v: &mut Value, key: &str, mut f: impl FnMut(&mut Value)) {
    if let Some(a) = v.get_mut(key).and_then(Value::as_array_mut) {
        a.iter_mut().for_each(&mut f);
    }
}

/// Every `{"index": n}` texture reference inside a material, extensions included.
pub fn texture_slots(v: &mut Value, f: &mut dyn FnMut(&mut Value)) {
    named_texture_slots(v, &mut |_, index| f(index));
}

pub(crate) fn named_texture_slots(v: &mut Value, f: &mut dyn FnMut(&str, &mut Value)) {
    texture_infos(v, &mut |slot, info| f(slot, &mut info["index"]));
}

/// Visit the whole texture binding, including the UV set and transform.
pub(crate) fn texture_infos(v: &mut Value, f: &mut dyn FnMut(&str, &mut Value)) {
    if let Some(o) = v.as_object_mut() {
        for (k, child) in o.iter_mut() {
            if k.ends_with("Texture") && child.get("index").is_some() {
                f(k, child);
            } else if k != "extras" {
                texture_infos(child, f);
            }
        }
    }
}

/// Drop unused entries of `j[key]` and renumber the references `visit` walks over.
/// Kept entries remember their old number in `_old`.
fn prune(j: &mut Value, key: &str, visit: impl Fn(&mut Value, &mut dyn FnMut(&mut Value))) {
    let count = list(j, key).len();
    let mut used = vec![false; count];
    visit(j, &mut |r| {
        if let Some(i) = r.as_u64() {
            if let Some(u) = used.get_mut(i as usize) {
                *u = true;
            }
        }
    });
    let mut map = vec![0usize; count];
    let mut kept = Vec::new();
    if let Some(a) = j.get_mut(key).and_then(Value::as_array_mut) {
        for (i, mut v) in std::mem::take(a).into_iter().enumerate() {
            if used[i] {
                map[i] = kept.len();
                v["_old"] = json!(i);
                kept.push(v);
            }
        }
        *a = kept;
    }
    visit(j, &mut |r| {
        if let Some(i) = r.as_u64() {
            if let Some(&n) = map.get(i as usize) {
                *r = json!(n);
            }
        }
    });
    // indexing a missing key with [] leaves nulls behind; glTF does not allow them
    strip_nulls(j);
}

fn strip_nulls(v: &mut Value) {
    match v {
        Value::Object(o) => {
            o.retain(|_, v| !v.is_null());
            o.values_mut().for_each(strip_nulls);
        }
        Value::Array(a) => a.iter_mut().for_each(strip_nulls),
        _ => {}
    }
}
