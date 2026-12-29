//! Finished models carry 4096x4096 maps. Anything less is a draft and has to be called one.

use std::{io::Cursor, path::Path};

use serde_json::Value;

pub const FULL: u32 = 4096;

fn size(b: &[u8]) -> Option<(u32, u32)> {
    let word = |at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
    if b.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n") { return Some((word(20)?, word(24)?)); }
    image::ImageReader::new(Cursor::new(b)).with_guessed_format().ok()?.into_dimensions().ok()
}

/// The maps of a .glb or .gltf that are not 4096x4096, as `name WxH`. Sizes as they are in the file, whatever is loaded of them.
pub fn too_small(file: &[u8], dir: &Path) -> Vec<String> {
    let word = |at: usize| file.get(at..at + 4).map_or(0, |v| u32::from_le_bytes(v.try_into().unwrap()) as usize);
    let (json, body) = if file.starts_with(b"glTF") { let n = 20usize.saturating_add(word(12)); (file.get(20..n).unwrap_or(&[]), file.get(n.saturating_add(8)..).unwrap_or(&[])) } else { (file, &[][..]) };
    let Ok(j) = serde_json::from_slice::<Value>(json) else { return Vec::new() };   // the loader says what is wrong with it
    let mut out = Vec::new();
    for (i, m) in j["images"].as_array().into_iter().flatten().enumerate() {
        let found = if let Some(v) = m["bufferView"].as_u64() {
            let v = &j["bufferViews"][v as usize];
            let (from, n) = (v["byteOffset"].as_u64().unwrap_or(0) as usize, v["byteLength"].as_u64().unwrap_or(0) as usize);
            body.get(from..from.saturating_add(n)).and_then(size)
        } else { m["uri"].as_str().filter(|u| !u.contains(':')).and_then(|u| std::fs::read(dir.join(u)).ok()).and_then(|b| size(&b)) };
        if found == Some((FULL, FULL)) { continue; }
        let name = m["name"].as_str().map_or(format!("map {i}"), String::from);
        out.push(found.map_or(format!("{name} (size unknown)"), |(w, h)| format!("{name} {w}x{h}")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(sides: &[u32]) -> Vec<u8> {
        let (mut body, mut views, mut images) = (Vec::new(), Vec::new(), Vec::new());
        for (i, s) in sides.iter().enumerate() {
            let mut k = b"\xabKTX 20\xbb\r\n\x1a\n".to_vec();
            for v in [0, 1, *s, *s] { k.extend(u32::to_le_bytes(v)); }
            views.push(serde_json::json!({ "buffer": 0, "byteOffset": body.len(), "byteLength": k.len() })); images.push(serde_json::json!({ "bufferView": i, "name": format!("m{i}") }));
            body.extend(k);
        }
        let mut j = serde_json::json!({ "images": images, "bufferViews": views }).to_string(); while j.len() % 4 != 0 { j.push(' '); }
        let mut f = b"glTF".to_vec();
        for v in [2, (28 + j.len() + body.len()) as u32, j.len() as u32, 0x4e4f534a] { f.extend(v.to_le_bytes()); }
        f.extend(j.bytes()); f.extend((body.len() as u32).to_le_bytes()); f.extend(0x004e4942u32.to_le_bytes()); f.extend(body);
        f
    }

    #[test]
    fn small_maps_are_named_and_full_ones_pass() {
        assert!(too_small(&model(&[4096, 4096]), Path::new("")).is_empty());
        assert!(too_small(&model(&[]), Path::new("")).is_empty(), "a model without maps is no draft");
        assert_eq!(too_small(&model(&[4096, 2048]), Path::new("")), ["m1 2048x2048"]);
    }
}
