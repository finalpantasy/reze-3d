//! Count the file that a player receives, independently of the make estimates.
use reze_qa::{glb, sha256_hex, QaReceipt};
use serde_json::{json, Value};
use std::collections::HashSet;

fn size(mut b: &[u8]) -> Option<(u32, u32)> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") && b.get(12..16)? == b"IHDR" {
        let n = |i| Some(u32::from_be_bytes(b.get(i..i+4)?.try_into().ok()?));
        return Some((n(16)?, n(20)?));
    }
    if b.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n") {
        let n = |i| Some(u32::from_le_bytes(b.get(i..i+4)?.try_into().ok()?));
        return Some((n(20)?, n(24)?));
    }
    b = b.strip_prefix(&[0xff, 0xd8])?;
    while b.starts_with(&[0xff]) {
        b = b.strip_prefix(&[0xff])?;
        if b.first()? == &0xff { continue; }
        let n = |i| Some(u16::from_be_bytes(b.get(i..i+2)?.try_into().ok()?));
        match b[0] {
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf =>
                return Some((u32::from(n(6)?), u32::from(n(4)?))),
            0xda | 0xd9 => break,
            _ => b = b.get(1 + usize::from(n(1)?)..)?,
        }
    }
    None
}

// Include 1x1 and every partial 4x4 block, even in the tail.
fn bytes(mut w: u32, mut h: u32) -> Result<(u64, u64), String> {
    if w == 0 || h == 0 || w.max(h) > 65536 { return Err("invalid image size".into()); }
    let (mut rgba, mut bc7) = (0, 0);
    loop {
        rgba += 4 * u64::from(w) * u64::from(h);
        bc7 += 16 * u64::from(w.div_ceil(4)) * u64::from(h.div_ceil(4));
        if w == 1 && h == 1 { return Ok((rgba, bc7)); }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
}

fn draws(root: &glb::GltfRoot) -> Result<usize, String> {
    let mut queue = root.scenes.get(root.scene.unwrap_or(0)).ok_or("missing scene")?.nodes.clone();
    let mut visited = HashSet::new();
    let mut count = 0;
    while let Some(i) = queue.pop() {
        if !visited.insert(i) { return Err("node appears twice".into()); }
        let node = root.nodes.get(i).ok_or("missing node")?;
        if let Some(m) = node.mesh {
            // EXT_mesh_gpu_instancing is still a single draw per primitive.
            count += root.meshes.get(m).ok_or("missing mesh")?.primitives.len();
        }
        queue.extend(&node.children);
    }
    Ok(count)
}

pub fn inspect(data: &[u8]) -> Result<Value, String> {
    let hash = sha256_hex(data);
    let mut qa = QaReceipt::new(hash.clone(), None, false);
    let parsed = glb::parse_glb(data, &mut qa).ok_or("invalid GLB")?;
    let root = &parsed.root;
    let (mut rgba, mut bc7) = (0, 0);
    let mut images = Vec::new();
    for i in 0..root.images.len() {
        let b = glb::read_image_bytes(&parsed, i)?;
        let (w, h) = size(&b).ok_or_else(|| format!("unknown dimensions for image {i}"))?;
        let (r, c) = bytes(w, h)?;
        rgba += r;
        bc7 += c;
        images.push(json!({"width":w,"height":h,"encoded":b.len(),"sha256":sha256_hex(&b)}));
    }
    Ok(json!({"bytes":data.len(),"sha256":hash,"draws":draws(root)?,"materials":root.materials.len(),
        "rgba_bytes":rgba,"bc7_bytes":bc7,"images":images}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mips_and_blocks_include_the_tail() {
        assert_eq!(bytes(5, 2).unwrap(), (52, 64));
        assert_eq!(bytes(1, 1).unwrap(), (4, 16));
        assert!(bytes(0, 4).is_err());
        assert_eq!(size(&[0xff, 0xd8, 0xff, 0xe1, 0, 2, 0xff, 0xc2, 0, 11, 8, 0, 2, 0, 5]), Some((5,2)));
        assert!(size(b"\x89PNG\r\n\x1a\n").is_none());
    }

    #[test]
    fn only_instances_in_the_default_scene_count() {
        let root = serde_json::from_value(json!({
            "asset":{"version":"2.0"}, "meshes":[{"primitives":[{},{}]}],
            "scenes":[{"nodes":[0]}], "nodes":[{"children":[1,2]},
                {"mesh":0,"extensions":{"EXT_mesh_gpu_instancing":{"attributes":{"TRANSLATION":0}}}},
                {"mesh":0},{"mesh":0}]
        })).unwrap();
        assert_eq!(draws(&root).unwrap(), 4);
    }
}
