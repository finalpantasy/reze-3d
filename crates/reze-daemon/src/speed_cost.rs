//! Count what the default scene in the staged GLB will draw. Packing can
//! replace many nodes with one instanced call. Reuse is by image index, so
//! materials can share pictures, including a single combined ORM texture.
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Debug, Default)]
struct Counts {
    draw_calls: u64,
    placements: u64,
    materials: BTreeSet<usize>,
    texture_sets: BTreeSet<Vec<usize>>,
    images: BTreeSet<usize>,
}

pub(super) fn measure(path: &Path, render: &mut Value) -> Result<(), String> {
    let mut file = File::open(path).map_err(|e| format!("opening staged GLB: {e}"))?;
    inspect(&mut file, render)
}

pub(super) fn inspect(file: &mut (impl Read + Seek), render: &mut Value) -> Result<(), String> {
    let (root, bin) = read_glb(file)?;
    let counts = analyze(&root)?;
    let (mut rgba, mut bc7) = (0u64, 0u64);
    let mut edges = BTreeMap::new();
    for &image in &counts.images {
        if let Some((w, h)) = dimensions(file, bin, &root, image)? {
            let (a, b) = mip_bytes(w, h)?;
            rgba = rgba.checked_add(a).ok_or("RGBA8 texture memory overflow")?;
            bc7 = bc7.checked_add(b).ok_or("BC7 texture memory overflow")?;
            edges.insert(image, w.max(h));
        }
    }
    let mut sizes = BTreeMap::<u32, usize>::new();
    for set in &counts.texture_sets {
        if let Some(&size) = set.iter().filter_map(|i| edges.get(i)).max() {
            *sizes.entry(size).or_default() += 1;
        }
    }
    let known = edges.len() == counts.images.len();
    let mb = |bytes: u64| (bytes as f64 * 10.0 / 1048576.0).round() / 10.0;
    // Keep the traditional 16-byte aligned budget field for a full set of
    // three square maps. Also expose exact mip totals, including tiny tails.
    let aligned = rgba.checked_add(15).ok_or("texture memory overflow")? & !15;
    *render = json!({
        "draw_calls": counts.draw_calls, "placements": counts.placements,
        "materials": counts.materials.len(), "texture_sets": counts.texture_sets.len(),
        "texture_sizes": known.then_some(sizes), "referenced_images": counts.images.len(),
        "unknown_images": counts.images.len() - edges.len(),
        "texture_bytes_rgba8": known.then_some(aligned), "texture_bytes_bc7": known.then_some(bc7),
        "texture_mip_bytes_rgba8": known.then_some(rgba),
        "texture_mb_rgba8": known.then(|| mb(rgba)), "texture_mb_bc7": known.then(|| mb(bc7))
    });
    Ok(())
}

// Only read JSON and the image headers. Never load the mesh or decode pixels.
fn read_at(file: &mut (impl Read + Seek), at: u64, bytes: &mut [u8]) -> Result<(), String> {
    file.seek(SeekFrom::Start(at)).and_then(|_| file.read_exact(bytes))
        .map_err(|e| format!("reading staged GLB at {at}: {e}"))
}

type Bin = Option<(u64, u64)>;

fn read_glb(file: &mut (impl Read + Seek)) -> Result<(Value, Bin), String> {
    let length = file.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    let mut head = [0; 20];
    read_at(file, 0, &mut head)?;
    if &head[..8] != b"glTF\x02\0\0\0" || le(&head[8..]) != length || &head[16..] != b"JSON" {
        return Err("invalid staged GLB header or length".into());
    }
    let json_len = le(&head[12..]);
    let mut at = 20 + json_len;
    if at > length { return Err("GLB JSON extends past the file".into()); }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(json_len as usize).map_err(|e| e.to_string())?;
    bytes.resize(json_len as usize, 0);
    read_at(file, 20, &mut bytes)?;
    let root = serde_json::from_slice(&bytes).map_err(|e| format!("invalid GLB JSON: {e}"))?;
    let mut bin = None;
    while at < length {
        let mut chunk = [0; 8];
        read_at(file, at, &mut chunk)?;
        let size = le(&chunk);
        at += 8;
        if at + size > length { return Err("GLB chunk extends past the file".into()); }
        if &chunk[4..] == b"BIN\0" && bin.replace((at, size)).is_some() {
            return Err("duplicate GLB BIN".into());
        }
        at += size;
    }
    Ok((root, bin))
}

fn le(b: &[u8]) -> u64 { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64 }

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match value.get(key) {
        None => Ok(&[]),
        Some(Value::Array(values)) => Ok(values),
        Some(_) => Err(format!("invalid GLB '{key}' array")),
    }
}

fn index(v: &Value, name: &str) -> Result<usize, String> {
    v.as_u64().and_then(|i| i.try_into().ok()).ok_or_else(|| format!("invalid GLB {name} index"))
}

fn analyze(root: &Value) -> Result<Counts, String> {
    let mut counts = Counts::default();
    let scenes = array(root, "scenes")?;
    let nodes = array(root, "nodes")?;
    let meshes = array(root, "meshes")?;
    let accessors = array(root, "accessors")?;
    let selected = root.get("scene").map(|v| index(v, "scene")).transpose()?.unwrap_or(0);
    if scenes.is_empty() && root.get("scene").is_none() && root.is_object() { return Ok(counts); }
    let scene = scenes.get(selected).ok_or("missing default scene")?;
    let mut stack: Vec<_> = array(scene, "nodes")?.iter().collect();
    let mut seen = HashSet::new();
    while let Some(id) = stack.pop() {
        let i = index(id, "node")?;
        if !seen.insert(i) { return Err("cycle or repeated GLB node".into()); }
        let node = nodes.get(i).ok_or("missing GLB node")?;
        stack.extend(array(node, "children")?);
        let Some(mesh) = node.get("mesh") else { continue };
        let mesh = meshes.get(index(mesh, "mesh")?).ok_or("missing GLB mesh")?;
        let primitives = array(mesh, "primitives")?;
        if primitives.is_empty() { return Err("mesh with no primitives".into()); }
        counts.placements = counts.placements.checked_add(instancing_count(node, accessors)?)
            .ok_or("placement count overflow")?;
        counts.draw_calls = counts.draw_calls.checked_add(primitives.len() as u64)
            .ok_or("draw count overflow")?;
        for p in primitives {
            if let Some(mat) = p.get("material") { counts.materials.insert(index(mat, "material")?); }
        }
    }
    let materials = array(root, "materials")?;
    let textures = array(root, "textures")?;
    let images = array(root, "images")?;
    for &i in &counts.materials {
        let mat = materials.get(i).ok_or("missing GLB material")?;
        let mut sources = BTreeSet::new();
        // Only texture-info slots in the material, PBR fields or material
        // extensions are bindings. Artist metadata in extras is opaque.
        let extensions = mat["extensions"].as_object().into_iter().flat_map(|obj| obj.iter())
            .filter(|(name, _)| name.starts_with("KHR_materials_")).map(|(_, v)| v);
        for parent in [mat, &mat["pbrMetallicRoughness"]].into_iter().chain(extensions) {
            let Some(fields) = parent.as_object() else { continue };
            for (field, binding) in fields {
                if !field.ends_with("Texture") { continue; }
                let tex = textures.get(index(&binding["index"], "texture")?).ok_or("missing GLB texture")?;
                // A fallback PNG and its KTX2 alternative are not both resident.
                let source = tex.pointer("/extensions/KHR_texture_basisu/source")
                    .or_else(|| tex.get("source")).ok_or("missing GLB texture source")?;
                let image = index(source, "image")?;
                if image >= images.len() { return Err("missing GLB image".into()); }
                sources.insert(image);
            }
        }
        if !sources.is_empty() {
            counts.images.extend(&sources);
            counts.texture_sets.insert(sources.into_iter().collect());
        }
    }
    Ok(counts)
}

fn instancing_count(node: &Value, accessors: &[Value]) -> Result<u64, String> {
    let Some(ext) = node.pointer("/extensions/EXT_mesh_gpu_instancing") else { return Ok(1) };
    let attributes = ext["attributes"].as_object().ok_or("missing instance attributes")?;
    let mut count = None;
    for a in attributes.values() {
        let acc = accessors.get(index(a, "instance accessor")?).ok_or("missing instance accessor")?;
        let n = acc["count"].as_u64().filter(|&v| v > 0).ok_or("invalid instance count")?;
        if count.replace(n).is_some_and(|old| old != n) { return Err("instance counts disagree".into()); }
    }
    count.ok_or_else(|| "empty instance attributes".into())
}

fn dimensions(file: &mut (impl Read + Seek), bin: Bin, root: &Value, image: usize)
    -> Result<Option<(u32, u32)>, String>
{
    let image = &root["images"][image];
    let Some(id) = image.get("bufferView") else { return Ok(None) };
    let view = array(root, "bufferViews")?.get(index(id, "image view")?).ok_or("missing GLB image view")?;
    if view["buffer"].as_u64().unwrap_or(0) != 0 { return Ok(None); }
    let (start, len) = bin.ok_or("missing BIN for image")?;
    let offset = view["byteOffset"].as_u64().unwrap_or(0);
    let size = view["byteLength"].as_u64().ok_or("missing GLB image size")?;
    if offset > len || size > len - offset { return Err("image extends past GLB BIN".into()); }
    let at = start + offset;
    let mut buf = [0; 48];
    let n = size.min(buf.len() as u64) as usize;
    let b = &mut buf[..n];
    read_at(file, at, b)?;
    if n >= 24 && b.starts_with(b"\x89PNG\r\n\x1a\n") && &b[12..16] == b"IHDR" {
        let be = |i: usize| u32::from_be_bytes([b[i], b[i+1], b[i+2], b[i+3]]);
        return Ok(Some((be(16), be(20))));
    }
    if n >= 40 && b.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n") {
        if le(&b[28..]) != 0 || le(&b[32..]) > 1 || le(&b[36..]) != 1 { return Ok(None); }
        return Ok(Some((le(&b[20..]) as u32, le(&b[24..]) as u32)));
    }
    if reze_tex::picture::is_jpeg(b) {
        // Skip long EXIF/ICC segments without allocating or reading the payload.
        let mut pos = 2;
        while pos + 4 <= size {
            let mut h = [0; 4];
            read_at(file, at + pos, &mut h)?;
            if h[0] != 0xff { break; }
            match h[1] {
                0xff => { pos += 1; continue; }
                0xda | 0xd9 => break,
                0x01 | 0xd0..=0xd7 => { pos += 2; continue; }
                _ => {}
            }
            let len = u16::from_be_bytes([h[2], h[3]]) as u64;
            if len < 2 || pos + 2 + len > size { break; }
            if len >= 7 && matches!(h[1], 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
                read_at(file, at + pos + 5, &mut h)?;
                let side = |i: usize| u16::from_be_bytes([h[i], h[i+1]]) as u32;
                return Ok(Some((side(2), side(0))));
            }
            pos += 2 + len;
        }
    }
    Ok(None)
}

fn mip_bytes(width: u32, height: u32) -> Result<(u64, u64), String> {
    if width == 0 || height == 0 { return Err("empty texture".into()); }
    let (mut w, mut h) = (u64::from(width), u64::from(height));
    let (mut rgba, mut bc7) = (0u64, 0u64);
    loop {
        rgba = (w * h).checked_mul(4).and_then(|n| rgba.checked_add(n)).ok_or("RGBA8 mip overflow")?;
        bc7 = (w.div_ceil(4) * h.div_ceil(4)).checked_mul(16)
            .and_then(|n| bc7.checked_add(n)).ok_or("BC7 mip overflow")?;
        if w == 1 && h == 1 { return Ok((rgba, bc7)); }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
}

#[cfg(test)]
mod tests {
    use super::{analyze, inspect, mip_bytes};
    use serde_json::json;

    #[test]
    fn mixed_regular_and_instanced_nodes_keep_draws_and_placements_separate() {
        let root = json!({
            "scene": 0,
            "scenes": [{"nodes": [0, 1]}],
            "nodes": [
                {"mesh": 0},
                {"mesh": 0, "extensions": {"EXT_mesh_gpu_instancing": {"attributes": {
                    "TRANSLATION": 0,
                    "ROTATION": 1
                }}}}
            ],
            "accessors": [{"count": 3}, {"count": 3}],
            "meshes": [{"primitives": [{}, {}, {}]}]
        });
        let counts = analyze(&root).unwrap();
        assert_eq!(counts.draw_calls, 6);
        assert_eq!(counts.placements, 4);
    }

    #[test]
    fn counts_distinct_reachable_images_and_material_source_sets() {
        let root = json!({
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{"mesh": 0}],
            "meshes": [{"primitives": [{"material": 0}, {"material": 1}, {"material": 2}, {"material": 3}, {"material": 1}]}],
            "materials": [
                {"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}},
                {"normalTexture": {"index": 1}},
                {"emissiveTexture": {"index": 2}},
                {"extras": {"authorTexture": {"index": 999}}}
            ],
            "textures": [
                {"source": 0},
                {"extensions": {"KHR_texture_basisu": {"source": 1}}},
                {"source": 0, "extensions": {"KHR_texture_basisu": {"source": 1}}}
            ],
            "images": [{"bufferView": 0}, {"bufferView": 1}, {"bufferView": 2}],
            "bufferViews": [{"buffer": 0, "byteLength": 24}, {"buffer": 0, "byteLength": 24}, {"buffer": 0, "byteLength": 24}]
        });
        let counts = analyze(&root).unwrap();
        assert_eq!(counts.materials.len(), 4);
        assert_eq!(counts.texture_sets.len(), 2);
        assert_eq!(counts.images.len(), 2);
        assert!(counts.images.contains(&0));
        assert!(counts.images.contains(&1));
    }

    #[test]
    fn odd_image_dimensions_use_ceil_blocks_for_bc7() {
        assert_eq!(mip_bytes(5, 3).unwrap(), (72, 64));
    }

    #[test]
    fn malformed_reachable_references_are_rejected() {
        let root = json!({
            "scene": 0,
            "scenes": [{"nodes": [4]}],
            "nodes": [],
            "meshes": []
        });
        assert!(analyze(&root).is_err());
    }

    fn staged(bytes: &[u8]) -> std::io::Cursor<Vec<u8>> {
        let mut data = bytes.to_vec();
        while data.len() % 4 != 0 { data.push(0); }
        let mut json = json!({
            "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
            "meshes": [{"primitives": [{"material": 0}]}],
            "materials": [{"pbrMetallicRoughness": {"metallicRoughnessTexture": {"index": 0}},
                "occlusionTexture": {"index": 0}, "extensions": {"KHR_materials_clearcoat": {
                    "clearcoatTexture": {"index": 0}
                }}}],
            "textures": [{"source": 0}], "images": [{"bufferView": 0}],
            "bufferViews": [{"buffer": 0, "byteLength": bytes.len()}]
        }).to_string().into_bytes();
        while json.len() % 4 != 0 { json.push(b' '); }
        let mut out = b"glTF\x02\0\0\0".to_vec();
        out.extend(((28 + json.len() + data.len()) as u32).to_le_bytes());
        out.extend((json.len() as u32).to_le_bytes());
        out.extend(b"JSON");
        out.extend(json);
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(data);
        std::io::Cursor::new(out)
    }

    #[test]
    fn staged_images_count_shared_orm_once_and_preserve_unknown_cost() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(5u32.to_be_bytes());
        png.extend(3u32.to_be_bytes());
        let mut ktx = b"\xabKTX 20\xbb\r\n\x1a\n".to_vec();
        for n in [37u32, 1, 5, 3, 0, 0, 1] { ktx.extend(n.to_le_bytes()); }
        let jpg = vec![0xff, 0xd8, 0xff, 0xe1, 0, 2, 0xff, 0xc2, 0, 8, 8, 0, 3, 0, 5, 3];
        let mut render = json!({});
        for bytes in [png, ktx, jpg] {
            inspect(&mut staged(&bytes), &mut render).unwrap();
            assert_eq!(render["texture_mip_bytes_rgba8"], 72);
            assert_eq!(render["texture_bytes_bc7"], 64);
            assert_eq!(render["texture_sizes"]["5"], 1);
            assert_eq!(render["referenced_images"], 1);
            assert_eq!(render["materials"], 1);
        }
        inspect(&mut staged(b"unknown"), &mut render).unwrap();
        assert!(render["texture_bytes_rgba8"].is_null());
        assert_eq!(render["unknown_images"], 1);
        assert!(mip_bytes(u32::MAX, u32::MAX).is_err());
        let mut bad = staged(&[]);
        bad.get_mut().pop();
        assert!(inspect(&mut bad, &mut render).is_err());
    }
}
