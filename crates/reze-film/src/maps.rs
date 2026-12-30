//! Finished maps have at least 4096 pixels on each side.

use std::{io::Cursor, path::Path};

use reze_view::gltf::Doc;

pub const FULL: u32 = 4096;

fn size(b: &[u8]) -> Option<(u32, u32)> {
    let word = |at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
    if b.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n") { return Some((word(20)?, word(24)?)); }
    image::ImageReader::new(Cursor::new(b)).with_guessed_format().ok()?.into_dimensions().ok()
}

/// The maps of a .glb or .gltf below the minimum on either axis or of unknown size, as `name WxH`. Sizes as they are in the file, whatever is loaded of them.
pub fn too_small(doc: &Doc, dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for (i, m) in doc.json["images"].as_array().into_iter().flatten().enumerate() {
        let found = doc.image(i, dir).ok().and_then(|bytes| size(&bytes));
        if found.is_some_and(|(w, h)| w >= FULL && h >= FULL) { continue; }
        let name = m["name"].as_str().map_or(format!("map {i}"), String::from);
        out.push(found.map_or(format!("{name} (size unknown)"), |(w, h)| format!("{name} {w}x{h}")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn too_small(file: &[u8], dir: &Path) -> Vec<String> {
        super::too_small(&Doc::parse(file.to_vec(), dir).unwrap(), dir)
    }

    fn model(sides: &[u32]) -> Vec<u8> {
        let (mut body, mut views, mut images) = (Vec::new(), Vec::new(), Vec::new());
        for (i, s) in sides.iter().enumerate() {
            let mut k = b"\xabKTX 20\xbb\r\n\x1a\n".to_vec();
            for v in [0, 1, *s, *s] { k.extend(u32::to_le_bytes(v)); }
            views.push(serde_json::json!({ "buffer": 0, "byteOffset": body.len(), "byteLength": k.len() })); images.push(serde_json::json!({ "bufferView": i, "name": format!("m{i}") }));
            body.extend(k);
        }
        let mut j = serde_json::json!({
            "images": images, "bufferViews": views, "buffers": [{"byteLength": body.len()}]
        }).to_string(); while j.len() % 4 != 0 { j.push(' '); }
        let mut f = b"glTF".to_vec();
        for v in [2, (28 + j.len() + body.len()) as u32, j.len() as u32, 0x4e4f534a] { f.extend(v.to_le_bytes()); }
        f.extend(j.bytes()); f.extend((body.len() as u32).to_le_bytes()); f.extend(0x004e4942u32.to_le_bytes()); f.extend(body);
        f
    }

    #[test]
    fn finished_maps_can_exceed_the_minimum_on_either_axis() {
        let mut bytes = model(&[4096, 8192, 16384, 8192, 8192]);
        let start = bytes.len() - 5 * 28;
        let set = |bytes: &mut [u8], at: usize, side: u32| {
            bytes[at..at + 4].copy_from_slice(&side.to_le_bytes());
        };
        set(&mut bytes, start + 3 * 28 + 20, 4096);
        set(&mut bytes, start + 4 * 28 + 24, 4095);
        assert_eq!(too_small(&bytes, Path::new("")), ["m4 8192x4095"]);
    }

    #[test]
    fn small_maps_are_named_and_full_ones_pass() {
        assert!(too_small(&model(&[4096, 4096]), Path::new("")).is_empty());
        assert!(too_small(&model(&[]), Path::new("")).is_empty(), "a model without maps is no draft");
        assert_eq!(too_small(&model(&[4096, 2048]), Path::new("")), ["m1 2048x2048"]);
    }

    #[test]
    fn external_buffer_views_respect_their_buffer_and_offset() {
        let dir = std::env::temp_dir().join(format!("reze-film-maps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = model(&[2048, 4096]);
        std::fs::write(dir.join("tile data.bin"), &file[file.len()-56..]).unwrap();
        let file = serde_json::json!({
            "buffers":[
                {"uri": "data:application/octet-stream;base64,AAAAAA==", "byteLength":4},
                {"uri":"tile%20data.bin","byteLength":56}
            ],
            "bufferViews":[
                {"buffer":1,"byteOffset":28,"byteLength":28},
                {"buffer":1,"byteOffset":0,"byteLength":28},
                {"buffer":0,"byteOffset":0,"byteLength":4}
            ],
            "images":[{"bufferView":0},{"bufferView":1,"name":"half"},{"bufferView":2}]
        });
        let maps = too_small(&serde_json::to_vec(&file).unwrap(), &dir);
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(maps, ["half 2048x2048", "map 2 (size unknown)"]);
    }
}
