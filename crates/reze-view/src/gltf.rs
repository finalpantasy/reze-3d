//! Reads .glb and .gltf files. Every offset and count is checked: a broken file gives an error, never a crash.

use std::path::Path;

use serde_json::Value;

pub type Res<T> = Result<T, String>;

pub struct Doc {
    pub json: Value,
    file: Vec<u8>,
    buffers: Vec<Buf>,
    /// Buffer views that had to be unpacked (EXT_meshopt_compression).
    unpacked: Vec<Option<Vec<u8>>>,
}

enum Buf {
    /// A range of the file itself.
    Inside(usize, usize),
    Own(Vec<u8>),
}

const KNOWN: &[&str] = &[
    "KHR_materials_clearcoat",
    "KHR_materials_emissive_strength",
    "KHR_materials_ior",
    "KHR_materials_specular",
    "KHR_materials_transmission",
    "KHR_materials_unlit",
    "KHR_materials_volume",
    "KHR_mesh_quantization",
    "KHR_texture_basisu",
    "KHR_texture_transform",
    "EXT_meshopt_compression",
    "EXT_mesh_gpu_instancing",
];

/// Necessary codec structure checks before any destination/scratch allocation.
/// Keep synchronized with the pinned meshoptimizer decoder.
fn packed_preflight(src:&[u8], count:usize, stride:usize, mode:&str, filter:&str)->Res<usize>{
    let size=count.checked_mul(stride).filter(|n| *n as u64 <= 1u64<<32 && stride<=256)
        .ok_or("bad size")?;
    let (tag,min)=match mode {
        "TRIANGLES" if matches!(stride,2|4) => {
            if count%3!=0 {return Err("packed TRIANGLES count is not a multiple of 3".into());}
            (0xe0, (count/3).checked_add(17).ok_or("packed minimum length overflow")?)
        }
        "INDICES" if matches!(stride,2|4) =>
            (0xd0,count.checked_add(5).ok_or("packed minimum length overflow")?),
        "ATTRIBUTES" if stride>0 && stride%4==0 => {
            let h=*src.first().ok_or("packed ATTRIBUTES header is missing")?;
            if h&0xf0!=0xa0 || h&15>1 {return Err("packed ATTRIBUTES header/version is not supported".into());}
            let v=h&15;
            let block=((8192/stride)&!15).min(256);
            // stride<=256 and divisible by 4 => block>=32; safe div_ceil.
            let per_block=if v==0 {stride} else {stride/4};
            let tail=if v==0 {stride.max(32)} else {(stride+stride/4).max(24)};
            let min=count.div_ceil(block).checked_mul(per_block)
                .and_then(|n|n.checked_add(tail)?.checked_add(1))
                .ok_or("packed minimum length overflow")?;
            (0xa0,min)
        }
        "TRIANGLES"|"INDICES"|"ATTRIBUTES" =>
            return Err(format!("packed {mode} has invalid byteStride {stride}")),
        other=>return Err(format!("unknown packing {other}")),
    };
    let h=*src.first().ok_or_else(||format!("packed {mode} header is missing"))?;
    if h&0xf0!=tag || h&15>1 { return Err(format!("packed {mode} header/version is not supported")); }
    if src.len()<min {
        return Err(format!("packed {mode} declares {count} items with stride {stride}; needs at least {min} encoded bytes, only {} available (before allocation)",src.len()));
    }
    let valid_filter=match filter {
        "OCTAHEDRAL"=>matches!(stride,4|8),
        "QUATERNION"=>stride==8,
        "EXPONENTIAL"=>stride>0&&stride%4==0,
        _=>true,
    };
    if !valid_filter { return Err(format!("packed {filter} has invalid byteStride {stride}")); }
    Ok(size)
}

impl Doc {
    pub fn parse(file: Vec<u8>, dir: &Path) -> Res<Doc> {
        let (json, bin) = if file.starts_with(b"glTF") { chunks(&file)? } else { ((0, file.len()), None) };
        let json: Value = serde_json::from_slice(&file[json.0..json.1])
            .map_err(|e| format!("not a readable glTF file: {e}"))?;
        for e in arr(&json["extensionsRequired"]) {
            let name = e.as_str().unwrap_or("?");
            if !KNOWN.contains(&name) {
                return Err(format!("the file needs the extension {name}, which this viewer cannot read; export it without"));
            }
        }
        let mut buffers = Vec::new();
        for (i, b) in arr(&json["buffers"]).iter().enumerate() {
            let need = num(&b["byteLength"]);
            buffers.push(match b["uri"].as_str() {
                None => match bin {
                    Some((from, to)) if i == 0 => Buf::Inside(from, to),
                    // Only a stand-in for packed data; reading it is refused later.
                    _ => Buf::Own(Vec::new()),
                },
                Some(uri) => {
                    let data = fetch(uri, dir)?;
                    if data.len() < need {
                        return Err(format!("buffer {i} is {} bytes, the file says {need}", data.len()));
                    }
                    Buf::Own(data)
                }
            });
        }
        let mut doc = Doc { json, file, buffers, unpacked: Vec::new() };
        doc.unpacked = arr(&doc.json["bufferViews"])
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let m = &v["extensions"]["EXT_meshopt_compression"];
                if m.is_object() { doc.unpack(m).map(Some).map_err(|e| format!("buffer view {i}: {e}")) } else { Ok(None) }
            })
            .collect::<Res<_>>()?;
        Ok(doc)
    }

    /// Optional extensions in the file that have no effect here.
    pub fn ignored(&self) -> Vec<String> {
        arr(&self.json["extensionsUsed"])
            .iter()
            .filter_map(Value::as_str)
            .filter(|n| !KNOWN.contains(n))
            .map(|n| format!("{n} is not shown"))
            .collect()
    }

    fn range(&self, v: &Value) -> Res<&[u8]> {
        let data: &[u8] = match self.buffers.get(num(&v["buffer"])).ok_or("no such buffer")? {
            Buf::Inside(a, b) => &self.file[*a..*b],
            Buf::Own(d) => d,
        };
        let from = num(&v["byteOffset"]);
        let to = from.checked_add(num(&v["byteLength"])).ok_or("bad length")?;
        data.get(from..to).ok_or_else(|| "reaches past the end of its buffer".into())
    }

    fn unpack(&self, m: &Value) -> Res<Vec<u8>> {
        let src = self.range(m)?;
        let (count, stride) = (num(&m["count"]), num(&m["byteStride"]));
        let size = packed_preflight(src,count,stride,m["mode"].as_str().unwrap_or(""),m["filter"].as_str().unwrap_or("NONE"))?;
        let mut out = vec![0u8; size];
        let bad = |e| format!("packed data is damaged: {e:?}");
        match (m["mode"].as_str().unwrap_or(""), stride) {
            ("ATTRIBUTES", _) => meshoptimizer::decode_vertex_buffer(&mut out, count, stride, src, src.len()).map_err(bad)?,
            (mode @ ("TRIANGLES" | "INDICES"), 2 | 4) => {
                let mut idx = vec![0u32; count];
                if mode == "TRIANGLES" {
                    meshoptimizer::decode_index_buffer(&mut idx, count, src, src.len()).map_err(bad)?;
                } else {
                    meshoptimizer::decode_index_sequence(&mut idx, count, src, src.len()).map_err(bad)?;
                }
                for (o, i) in out.chunks_exact_mut(stride).zip(idx) {
                    o.copy_from_slice(&i.to_le_bytes()[..stride]);
                }
            }
            (other, _) => return Err(format!("unknown packing {other}")),
        }
        use meshoptimizer::{decode_filter_exp, decode_filter_oct, decode_filter_quat};
        match m["filter"].as_str().unwrap_or("NONE") {
            "OCTAHEDRAL" => decode_filter_oct(&mut out, count, stride).map_err(bad)?,
            "QUATERNION" => decode_filter_quat(&mut out, count, stride).map_err(bad)?,
            "EXPONENTIAL" => decode_filter_exp(&mut out, count, stride).map_err(bad)?,
            _ => {}
        }
        Ok(out)
    }

    pub fn view(&self, i: usize) -> Res<&[u8]> {
        if let Some(Some(d)) = self.unpacked.get(i) {
            return Ok(d);
        }
        let v = self.json["bufferViews"].get(i).ok_or_else(|| format!("no buffer view {i}"))?;
        self.range(v).map_err(|e| format!("buffer view {i}: {e}"))
    }

    pub fn count(&self, i: usize) -> usize {
        num(&self.json["accessors"][i]["count"])
    }

    /// Calls `each(element, component, raw bytes)` for one accessor, with sparse changes applied last.
    fn walk(&self, i: usize, mut each: impl FnMut(usize, &[u8], usize, u64)) -> Res<(usize, usize)> {
        let a = self.json["accessors"].get(i).ok_or_else(|| format!("no accessor {i}"))?;
        let fail = |w: &str| format!("accessor {i}: {w}");
        let kind = num(&a["componentType"]) as u64;
        let size = match kind {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            _ => return Err(fail("unknown number type")),
        };
        let parts = match a["type"].as_str().unwrap_or("") {
            "SCALAR" => 1,
            "VEC2" => 2,
            "VEC3" => 3,
            "VEC4" => 4,
            "MAT4" => 16,
            _ => return Err(fail("type not supported")),
        };
        let count = num(&a["count"]);
        let item = size * parts;
        if count > 1 << 32 {
            return Err(fail("too many items"));
        }
        if let Some(v) = a["bufferView"].as_u64() {
            let data = self.view(v as usize)?;
            let stride = match num(&self.json["bufferViews"][v as usize]["byteStride"]) {
                0 => item,
                s => s,
            };
            let from = num(&a["byteOffset"]);
            let end = (count.max(1) - 1).checked_mul(stride).and_then(|n| n.checked_add(from)?.checked_add(item));
            if count > 0 && end.is_none_or(|e| e > data.len()) {
                return Err(fail("reaches past the end of its data"));
            }
            for n in 0..count {
                let at = from + n * stride;
                each(n, &data[at..at + item], size, kind);
            }
        }
        let s = &a["sparse"];
        if s.is_object() {
            let n = num(&s["count"]);
            let (ix, vals) = (&s["indices"], &s["values"]);
            let wide = match num(&ix["componentType"]) {
                5121 => 1,
                5123 => 2,
                5125 => 4,
                _ => return Err(fail("bad sparse index type")),
            };
            let places = self.view(num(&ix["bufferView"]))?.get(num(&ix["byteOffset"])..).ok_or(fail("bad sparse data"))?;
            let values = self.view(num(&vals["bufferView"]))?.get(num(&vals["byteOffset"])..).ok_or(fail("bad sparse data"))?;
            if n > count || places.len() < n * wide || values.len() < n * item {
                return Err(fail("bad sparse data"));
            }
            for k in 0..n {
                let mut b = [0u8; 4];
                b[..wide].copy_from_slice(&places[k * wide..(k + 1) * wide]);
                let to = u32::from_le_bytes(b) as usize;
                if to < count {
                    each(to, &values[k * item..(k + 1) * item], size, kind);
                }
            }
        }
        Ok((count, parts))
    }

    /// All numbers of an accessor as floats, `parts` to an item. Whole numbers are scaled if marked normalized.
    pub fn floats(&self, i: usize, parts: usize) -> Res<Vec<f32>> {
        let a = &self.json["accessors"][i];
        let normal = a["normalized"].as_bool().unwrap_or(false);
        let have = match a["type"].as_str().unwrap_or("") {
            "SCALAR" => 1,
            "VEC2" => 2,
            "VEC3" => 3,
            "VEC4" => 4,
            "MAT4" => 16,
            _ => 0,
        };
        // A color may have three parts where four are asked for.
        if have != parts && !(have == 3 && parts == 4) {
            return Err(format!("accessor {i}: {have} numbers per item where {parts} were expected"));
        }
        self.check_size(i)?;
        let mut out = vec![0.0; self.count(i) * parts];
        // Actual accessor components are zero when no base view exists.
        // Only the *synthesized* fourth component of a VEC3 color is 1.
        if have == 3 && parts == 4 {
            for color in out.chunks_exact_mut(4) { color[3] = 1.0; }
        }
        self.walk(i, |n, b, size, kind| {
            for (o, c) in out[n * parts..(n + 1) * parts].iter_mut().zip(b.chunks_exact(size)) {
                let (v, top) = match kind {
                    5120 => (c[0] as i8 as f32, 127.0),
                    5121 => (c[0] as f32, 255.0),
                    5122 => (i16::from_le_bytes([c[0], c[1]]) as f32, 32767.0),
                    5123 => (u16::from_le_bytes([c[0], c[1]]) as f32, 65535.0),
                    5125 => (u32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32, u32::MAX as f32),
                    _ => (f32::from_le_bytes([c[0], c[1], c[2], c[3]]), 1.0),
                };
                let v = if normal && kind != 5126 { (v / top).max(-1.0) } else { v };
                *o = if v.is_finite() { v } else { 0.0 };
            }
        })?;
        Ok(out)
    }

    pub fn whole(&self, i: usize) -> Res<Vec<u32>> {
        self.check_size(i)?;
        let mut out = Vec::new();
        let mut parts = 0;
        let (count, actual_parts) = self.walk(i, |n, b, size, _| {
            if out.is_empty() {
                parts = b.len() / size;
                out = vec![0u32; self.count(i) * parts];
            }
            for (o, c) in out[n * parts..(n + 1) * parts].iter_mut().zip(b.chunks_exact(size)) {
                *o = match size {
                    1 => c[0] as u32,
                    2 => u16::from_le_bytes([c[0], c[1]]) as u32,
                    _ => u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                };
            }
        })?;
        // No backing data is a legitimate implicit zero accessor.
        if out.is_empty() {
            let len = count.checked_mul(actual_parts).ok_or_else(||format!("accessor {i}: whole value count overflow"))?;
            out.try_reserve_exact(len).map_err(|_|format!("accessor {i}: not enough host memory for {len} whole values"))?;
            out.resize(len, 0);
        }
        Ok(out)
    }

    /// A count the data cannot hold must not make a huge allocation.
    fn check_size(&self, i: usize) -> Res<()> {
        let a = self.json["accessors"].get(i).ok_or_else(|| format!("no accessor {i}"))?;
        let count = num(&a["count"]);
        let most = match a["bufferView"].as_u64() {
            Some(v) => self.view(v as usize)?.len(),
            None => 1 << 28,
        };
        if count > most { Err(format!("accessor {i}: says {count} items, more than its data holds")) } else { Ok(()) }
    }

    /// The encoded bytes of an image.
    pub fn image(&self, i: usize, dir: &Path) -> Res<std::borrow::Cow<'_, [u8]>> {
        let im = self.json["images"].get(i).ok_or_else(|| format!("no image {i}"))?;
        match (im["bufferView"].as_u64(), im["uri"].as_str()) {
            (Some(v), _) => Ok(self.view(v as usize)?.into()),
            (_, Some(uri)) => Ok(fetch(uri, dir)?.into()),
            _ => Err(format!("image {i} has no data")),
        }
    }
}

fn chunks(file: &[u8]) -> Res<((usize, usize), Option<(usize, usize)>)> {
    let word = |at: usize| file.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if word(4) != Some(2) {
        return Err("not a version 2 GLB file".into());
    }
    let (mut at, mut json, mut bin) = (12, None, None);
    while let (Some(len), Some(kind)) = (word(at), word(at + 4)) {
        let (from, to) = (at + 8, at + 8 + len as usize);
        if to > file.len() {
            return Err("the GLB file is cut off".into());
        }
        match kind {
            0x4E4F_534A if json.is_none() => json = Some((from, to)),
            0x004E_4942 if bin.is_none() => bin = Some((from, to)),
            _ => {}
        }
        at = to.next_multiple_of(4);
    }
    Ok((json.ok_or("the GLB file has no JSON part")?, bin))
}

fn fetch(uri: &str, dir: &Path) -> Res<Vec<u8>> {
    if let Some(data) = uri.strip_prefix("data:") {
        let (_, text) = data.split_once(',').ok_or("bad data address")?;
        return base64(text).ok_or_else(|| "bad base64 data".into());
    }
    if uri.contains("://") {
        return Err(format!("'{uri}' is not a local file"));
    }
    let mut name = Vec::new();
    let b = uri.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| uri.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        name.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    let path = dir.join(String::from_utf8_lossy(&name).as_ref());
    reze_files::used(&path);
    std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' => continue,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

pub fn arr(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// A count, index or offset; 0 when absent or not a whole number.
pub fn num(v: &Value) -> usize {
    v.as_u64().unwrap_or(0) as usize
}

pub fn float(v: &Value, or: f32) -> f32 {
    v.as_f64().map(|x| x as f32).filter(|x| x.is_finite()).unwrap_or(or)
}

pub fn floats<const N: usize>(v: &Value, or: [f32; N]) -> [f32; N] {
    let a = arr(v);
    std::array::from_fn(|i| a.get(i).map_or(or[i], |x| float(x, or[i])))
}

#[cfg(test)]
mod packed_preflight_tests {
    use super::*;
    fn packed_glb(src:&[u8],count:usize,stride:usize,mode:&str)->Vec<u8>{
        let mut j=serde_json::to_vec(&serde_json::json!({
            "asset":{"version":"2.0"},
            "extensionsUsed":["EXT_meshopt_compression"],
            "extensionsRequired":["EXT_meshopt_compression"],
            "buffers":[{"byteLength":src.len()},{"byteLength":count*stride,"extensions":{"EXT_meshopt_compression":{"fallback":true}}}],
            "bufferViews":[{"buffer":1,"byteLength":count*stride,
                "extensions":{"EXT_meshopt_compression":{"buffer":0,"byteLength":src.len(),"byteStride":stride,"count":count,"mode":mode}}}]
        })).unwrap();
        while j.len()%4!=0 {j.push(b' ');}
        let mut bin=src.to_vec();
        while bin.len()%4!=0 {bin.push(0);}
        let mut file=b"glTF".to_vec();
        file.extend(2u32.to_le_bytes());
        file.extend(((28+j.len()+bin.len()) as u32).to_le_bytes());
        file.extend((j.len() as u32).to_le_bytes());
        file.extend(0x4e4f534au32.to_le_bytes());file.extend(j);
        file.extend((bin.len() as u32).to_le_bytes());
        file.extend(0x004e4942u32.to_le_bytes());file.extend(bin);
        file
    }
    #[test]
    fn malformed_packed_count_refuses_before_allocation(){
        let mut a=vec![0u8;17];a[0]=0xe1;
        let old=meshoptimizer::decode_index_buffer(&mut vec![0u32;300],300,&a,a.len());
        assert!(old.is_err()); // old codec error on safe small count; never enormous allocation
        let f=packed_glb(&a,300,4,"TRIANGLES");
        assert!(f.len()<1024);
        let e=Doc::parse(f,Path::new("")).err().unwrap();
        assert!(e.contains("buffer view 0: packed TRIANGLES declares 300 items with stride 4; needs at least 117 encoded bytes, only 17 available (before allocation)"),"{e}");
        // No Doc::parse or codec on immense metadata: pure preflight only.
        #[cfg(target_pointer_width="64")]
        assert!(packed_preflight(&a,1_073_741_823,4,"TRIANGLES","NONE").unwrap_err().contains("357913958"));
        let mut b=vec![0u8;5];b[0]=0xd0;
        assert!(packed_preflight(&b,300,2,"INDICES","NONE").unwrap_err().contains("305 encoded bytes"));
        assert!(packed_preflight(&a,2,4,"TRIANGLES","NONE").unwrap_err().contains("not a multiple"));
        assert!(packed_preflight(&a,3,8,"TRIANGLES","NONE").unwrap_err().contains("invalid byteStride"));
        a[0]=0xe2;
        assert!(packed_preflight(&a,3,4,"TRIANGLES","NONE").unwrap_err().contains("header/version"));
        let mut v=vec![0u8;25];v[0]=0xa1;
        assert!(packed_preflight(&v,257,4,"ATTRIBUTES","NONE").unwrap_err().contains("27 encoded bytes"));
        v[0]=0xa0;v.resize(33,0);
        assert!(packed_preflight(&v,257,4,"ATTRIBUTES","NONE").unwrap_err().contains("41 encoded bytes"));
        assert!(packed_preflight(&v,1,3,"ATTRIBUTES","NONE").unwrap_err().contains("invalid byteStride"));
    }
    #[test]
    fn actual_codec_valid_indices_remain_bit_exact(){
        let tri=[0u32,1,2];
        let mut t=vec![0u8;meshoptimizer::encode_index_buffer_bound(tri.len(),3).unwrap()];
        let cap=t.len();
        let len=meshoptimizer::encode_index_buffer(&mut t,cap,&tri,tri.len()).unwrap();t.truncate(len);
        let seq=[0u32,7,3,42,4,1];
        let mut s=vec![0u8;meshoptimizer::encode_index_sequence_bound(seq.len(),43)];
        let cap=s.len();
        let len=meshoptimizer::encode_index_sequence(&mut s,cap,&seq,seq.len()).unwrap();s.truncate(len);
        for (mode,data,indices) in [("TRIANGLES",t.as_slice(),tri.as_slice()),("INDICES",s.as_slice(),seq.as_slice())] {
            for stride in [2usize,4] {
                let f=packed_glb(data,indices.len(),stride,mode);
                let d=Doc::parse(f,Path::new("")).unwrap();
                let expected:Vec<u8>=indices.iter().flat_map(|&i|i.to_le_bytes()[..stride].to_vec()).collect();
                assert_eq!(d.view(0).unwrap(),expected.as_slice());
            }
        }
    }
    #[test]
    fn actual_codec_vertex_block_boundaries_and_zero_compression(){
        for version in [0,1] {
            for stride in [4usize,12,32,256] {
                for count in [1usize,15,16,17,32,33,255,256,257,513] {
                    for zero in [false,true] {
                        let raw:Vec<u8>=(0..count*stride).map(|i|if zero {0} else {(i.wrapping_mul(71)^i.rotate_left(9)) as u8}).collect();
                        let mut b=vec![0;meshoptimizer::encode_vertex_buffer_bound(count,stride).unwrap()];
                        let cap=b.len();
                        let len=meshoptimizer::encode_vertex_buffer_level(&mut b,cap,&raw,count,stride,2,version).unwrap();b.truncate(len);
                        assert!(packed_preflight(&b,count,stride,"ATTRIBUTES","NONE").is_ok(),"v{version} stride{stride} count{count} len{len}");
                        let d=Doc::parse(packed_glb(&b,count,stride,"ATTRIBUTES"),Path::new("")).unwrap();
                        assert_eq!(d.view(0).unwrap(),raw.as_slice());
                    }
                }
            }
        }
    }
}
#[cfg(test)]
mod sparse_color_defaults_tests {
    use super::*;
    use serde_json::json;
    use crate::model::{Model, Limits, COLOR};

    // layout: positions[0..36], sparse index[36], values[40..44],
    // dense base[44..56]. Last byte of VEC3 color element is stride padding.
    fn triangle_color_glb(parts:usize, sparse:bool, has_base:bool, colored_base:bool)->Vec<u8>{
        assert!(matches!(parts,3|4));
        assert!(sparse||has_base);
        let mut bin=vec![0u8;56];
        for (i,v) in [0f32,0.,0.,1.,0.,0.,0.,1.,0.].into_iter().enumerate() {
            bin[i*4..i*4+4].copy_from_slice(&v.to_le_bytes());
        }
        bin[36]=1;
        let change=[255u8,0,255,128];
        bin[40..40+parts].copy_from_slice(&change[..parts]);
        let base=if colored_base {[0u8,255,0,255]}else{[0u8;4]};
        for k in 0..3 {
            let c=if !sparse&&k==1 {change}else{base};
            bin[44+k*4..44+k*4+parts].copy_from_slice(&c[..parts]);
        }
        let mut color=json!({"componentType":5121,"normalized":true,"count":3,
                             "type":if parts==3{"VEC3"}else{"VEC4"}});
        if has_base {color["bufferView"]=json!(3);}
        if sparse {
            color["sparse"]=json!({"count":1,"indices":{"bufferView":1,"componentType":5121},
                                   "values":{"bufferView":2}});
        }
        let mut j=serde_json::to_vec(&json!({
          "asset":{"version":"2.0"},
          "buffers":[{"byteLength":bin.len()}],
          "bufferViews":[
             {"buffer":0,"byteOffset":0,"byteLength":36,"target":34962},
             {"buffer":0,"byteOffset":36,"byteLength":1},
             {"buffer":0,"byteOffset":40,"byteLength":parts},
             {"buffer":0,"byteOffset":44,"byteLength":12,"byteStride":4,"target":34962}
          ],
          "accessors":[
             {"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
             color
          ],
          "materials":[{"alphaMode":"BLEND","pbrMetallicRoughness":{"baseColorFactor":[1,1,1,1]}}],
          "meshes":[{"primitives":[{"attributes":{"POSITION":0,"COLOR_0":1},"material":0}]}],
          "nodes":[{"mesh":0}],"scenes":[{"nodes":[0]}],"scene":0
        })).unwrap();
        while j.len()%4!=0 {j.push(b' ');}
        let mut file=b"glTF".to_vec();
        file.extend(2u32.to_le_bytes());file.extend(((28+j.len()+bin.len())as u32).to_le_bytes());
        file.extend((j.len()as u32).to_le_bytes());file.extend(0x4e4f534au32.to_le_bytes());file.extend(j);
        file.extend((bin.len()as u32).to_le_bytes());file.extend(0x004e4942u32.to_le_bytes());file.extend(bin);
        file
    }

    fn actual(f:Vec<u8>)->(Vec<f32>,Vec<u32>,Vec<u16>,Vec<u32>){
        let d=Doc::parse(f.clone(),Path::new("")).unwrap();
        let decoded=d.floats(1,4).unwrap();
        let m=Model::load(f,Path::new(""),Limits{texture_pixels:4096,texture_bytes:1<<20,model_bytes:1<<20}).unwrap();
        assert_eq!(m.prims.len(),1);
        assert_eq!(m.prims[0].triangles,1);
        assert_eq!(m.prims[0].shape.flags & COLOR,COLOR);
        assert_eq!(m.prims[0].shape.stride,4);
        let base=m.prims[0].shape.base as usize;
        assert_eq!(m.words.len(),base+12);
        (decoded,m.words,m.short,m.long)
    }

    #[test]
    fn implicit_sparse_color_defaults_match_independent_dense_triangle(){
        for parts in [3usize,4] {
            let base=if parts==3{[0.,0.,0.,1.]}else{[0.;4]};
            let change=[1.,0.,1.,if parts==3{1.}else{128f32/255.}];
            let expected:Vec<f32>=base.into_iter().chain(change).chain(base).collect();
            let dense=actual(triangle_color_glb(parts,false,true,false));
            assert_eq!(dense.0,expected);
            let sparse=actual(triangle_color_glb(parts,true,false,false));
            assert_eq!(sparse.0,expected,"VEC{parts} sparse, no base");
            let colors:Vec<_>=sparse.1.chunks_exact(4).map(|v|v[3]).collect();
            let (empty,hit)=if parts==3{(0xff000000,0xffff00ff)}else{(0,0x80ff00ff)};
            assert_eq!(colors,[empty,hit,empty]);
            assert_eq!(sparse,dense,"entire packed geometry and indices must equal independent dense fixture");
        }
    }

    #[test]
    fn sparse_color_with_explicit_base_retains_unchanged_values(){
        for parts in [3usize,4] {
            let base=[0.,1.,0.,1.];
            let change=[1.,0.,1.,if parts==3{1.}else{128f32/255.}];
            let expected:Vec<f32>=base.into_iter().chain(change).chain(base).collect();
            let dense=actual(triangle_color_glb(parts,false,true,true));
            let sparse=actual(triangle_color_glb(parts,true,true,true));
            assert_eq!(sparse.0,expected);
            assert_eq!(sparse,dense);
            let colors:Vec<_>=sparse.1.chunks_exact(4).map(|v|v[3]).collect();
            assert_eq!(colors,[0xff00ff00,if parts==3{0xffff00ff}else{0x80ff00ff},0xff00ff00]);
        }
    }
}
#[cfg(test)]
mod implicit_whole_tests {
    use super::*;
    use serde_json::json;
    use crate::model::{Model,Limits,SKIN};

    fn glb(mut j:Value, bin:Vec<u8>)->Vec<u8>{
        j["buffers"]=json!([{"byteLength":bin.len()}]);
        let mut j=serde_json::to_vec(&j).unwrap();
        while j.len()%4!=0 {j.push(b' ');}
        assert_eq!(bin.len()%4,0);
        let mut file=b"glTF".to_vec();
        file.extend(2u32.to_le_bytes());file.extend(((28+j.len()+bin.len())as u32).to_le_bytes());
        file.extend((j.len()as u32).to_le_bytes());file.extend(0x4e4f534au32.to_le_bytes());file.extend(j);
        file.extend((bin.len()as u32).to_le_bytes());file.extend(0x004e4942u32.to_le_bytes());file.extend(bin);
        file
    }

    fn rigid_skin(implicit:bool)->Vec<u8>{
        let mut bin=vec![0u8; if implicit{48}else{60}];
        for (i,v) in [0f32,0.,0.,1.,0.,0.,0.,1.,0.].into_iter().enumerate(){
            bin[i*4..i*4+4].copy_from_slice(&v.to_le_bytes());
        }
        for k in 0..3 {bin[36+k*4]=255;}
        let mut views=vec![json!({"buffer":0,"byteOffset":0,"byteLength":36,"target":34962}),
                           json!({"buffer":0,"byteOffset":36,"byteLength":12,"target":34962})];
        let mut joints=json!({"componentType":5121,"count":3,"type":"VEC4"});
        if !implicit {
            joints["bufferView"]=json!(2);
            views.push(json!({"buffer":0,"byteOffset":48,"byteLength":12,"target":34962}));
        }
        glb(json!({
            "asset":{"version":"2.0"},"bufferViews":views,
            "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
                         {"bufferView":1,"componentType":5121,"normalized":true,"count":3,"type":"VEC4"},
                         joints],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0,"WEIGHTS_0":1,"JOINTS_0":2}}]}],
            "skins":[{"joints":[1],"skeleton":1}],
            "nodes":[{"mesh":0,"skin":0},{"translation":[3,0,0]}],"scenes":[{"nodes":[0,1]}],"scene":0
        }),bin)
    }

    #[test]
    fn valid_implicit_joint_zero_skin_equals_explicit_data(){
        let mut result=None;
        for implicit in [false,true] {
            let f=rigid_skin(implicit);
            let d=Doc::parse(f.clone(),Path::new("")).unwrap();
            assert_eq!(d.whole(2).unwrap(),vec![0u32;12],"implicit={implicit}");
            let mut m=Model::load(f,Path::new(""),Limits{texture_pixels:4096,texture_bytes:1<<20,model_bytes:1<<20}).unwrap();
            assert_eq!(m.prims.len(),1);
            let p=&m.prims[0];
            assert_eq!(p.triangles,1);
            assert_eq!(p.shape.flags & SKIN,SKIN);
            assert_eq!(p.shape.stride,6);
            assert_eq!(m.words.len(),18);
            for v in m.words.chunks_exact(6){assert_eq!(&v[3..6],&[0,0,255]);}
            let (pose,changed)=m.pose(None);
            assert!(changed.is_empty());
            assert_eq!(pose.placed.len(),1);
            assert_eq!(pose.placed[0].joints,0);
            assert_eq!(pose.joints,vec![[[1.,0.,0.,3.],[0.,1.,0.,0.],[0.,0.,1.,0.]]]);
            let b=pose.bounds();
            assert_eq!(b.lo.to_array(),[3.,0.,0.]);
            assert_eq!(b.hi.to_array(),[4.,1.,0.]);
            let current=(m.words,m.short,m.long);
            if implicit {assert_eq!(Some(current),result);} else {result=Some(current);}
        }
    }

    #[test]
    fn implicit_integer_scalar_and_sparse_unchanged(){
        let mut bin=vec![0u8;20];
        bin[0]=1; // sparse replacement element index
        bin[4]=1; // replacement values [1,0,0,0]
        bin[12]=1; // explicit dense element1
        let j=json!({
            "asset":{"version":"2.0"},
            "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":1},
                           {"buffer":0,"byteOffset":4,"byteLength":4},
                           {"buffer":0,"byteOffset":8,"byteLength":12}],
            "accessors":[
                {"componentType":5123,"count":3,"type":"SCALAR"},
                {"componentType":5121,"count":3,"type":"VEC4",
                 "sparse":{"count":1,"indices":{"bufferView":0,"componentType":5121},"values":{"bufferView":1}}},
                {"bufferView":2,"componentType":5121,"count":3,"type":"VEC4"}
            ]
        });
        let d=Doc::parse(glb(j,bin),Path::new("")).unwrap();
        assert_eq!(d.whole(0).unwrap(),vec![0u32;3]);
        let expected=vec![0u32,0,0,0,1,0,0,0,0,0,0,0];
        assert_eq!(d.whole(1).unwrap(),expected);
        assert_eq!(d.whole(2).unwrap(),expected);
    }
}
