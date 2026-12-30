//! How much video memory the textures of a script's commands take.

use serde_json::Value;
use std::collections::{BinaryHeap, HashMap, HashSet};

// Recipe-only inputs and solid lamps never send maps to the GPU.
fn exported(c: &Value) -> bool {
    c["op"] == "bake_mesh_textures"
        || (c["op"] == "create_texture"
            && !c["id"].as_str().is_some_and(|s| s.starts_with('~'))
            && !(c["recipe"]["name"] == "paint" && !c["recipe"]["emissive_strength"].is_null()))
}

/// (number of texture sets, bytes): three RGBA8 maps each, with mip levels.
pub fn texture_memory(commands: &[Value]) -> (usize, u64) {
    let (mut sets, mut bytes) = (0, 0u64);
    for c in commands {
        if exported(c) {
            let s = c["size"].as_u64().unwrap_or(256);
            sets += 1;
            bytes += s * s * 16;
        }
    }
    (sets, bytes)
}

/// Smallest useful edge. A card sheet below 64 px a card falls back to one card.
fn least(c: &Value) -> u64 {
    let r = &c["recipe"];
    64 * if r["card_kind"].is_null() { 1 } else { r["tiles"].as_u64().unwrap_or(1).max(1) }
}

/// Reduce the largest sets first. Break ties in favor of keeping labels sharp, then
/// in command order. Plan before writing so an impossible budget changes nothing.
pub fn fit_texture_budget(commands: &mut [Value], limit: u64) -> Result<(), String> {
    fit(commands, limit, |_| true, SheetFootprint::default()).map(|_| ())
}

/// Cost of the chosen layout, not the maximum number of sheets allowed.
#[derive(Clone, Copy, Default)]
pub struct SheetFootprint {
    pub side: u32,
    pub count: usize,
    /// Smallest allocation that still fits all the charts and their gutters.
    pub minimum_bytes: u64,
}

/// Only surviving looks compete with the sheets. A texture used as a bake
/// input alone must retain the resolution requested by the artist. Return
/// the actual space available for the final packing pass.
pub fn fit_resident_budget(commands: &mut [Value], limit: u64, retained: &HashSet<String>, sheets: SheetFootprint) -> Result<u64, String> {
    fit(commands, limit, |c| {
        let id = if c["op"] == "bake_mesh_textures" { &c["out_texture_id"] } else { &c["id"] };
        id.as_str().is_some_and(|id| retained.contains(id))
    }, sheets)
}

fn fit(commands: &mut [Value], limit: u64, keep_map: impl Fn(&Value) -> bool, sheets: SheetFootprint) -> Result<u64, String> {
    let mut queue = BinaryHeap::new();
    let mut sizes = vec![0; commands.len()];
    let mut marked = HashSet::new();
    let mut maps = 0u64;
    let mut minimum = sheets.minimum_bytes;
    for (i, c) in commands.iter().enumerate() {
        let r = &c["recipe"];
        let label = r["name"].as_str().is_some_and(|n| n.starts_with("decal_"))
            || r["marks"].as_array().is_some_and(|marks| !marks.is_empty());
        if c["op"] == "create_texture" && label {
            marked.insert(c["id"].as_str().unwrap_or_default());
        }
        if exported(c) && keep_map(c) {
            let edge = c["size"].as_u64().unwrap_or(256);
            let keep = label || c["base_texture_id"].as_str().is_some_and(|id| marked.contains(id));
            queue.push((edge, !keep, i));
            maps += 16 * edge * edge;
            minimum += 16 * least(c).pow(2);
        }
    }
    let mut side = u64::from(sheets.side);
    let mut pages = 16 * side * side * sheets.count as u64;
    let sets = queue.len() + sheets.count;
    if maps + pages <= limit { return Ok(limit - maps); }
    if minimum > limit {
        let mib = minimum.div_ceil(1 << 20);
        return Err(format!(
            "{sets} texture sets need at least {mib} MiB at their smallest size. Raise --texture-budget-mb or reuse a look"
        ));
    }
    // Compare the sheet edge to the next largest independent look. Allow a
    // tighter repack before sacrificing a label at the same resolution.
    while maps + pages > limit {
        if pages > sheets.minimum_bytes && queue.peek().is_none_or(|&(edge, plain, _)| (side, false) >= (edge, plain)) {
            side /= 2;
            pages = (pages / 4).max(sheets.minimum_bytes);
            continue;
        }
        let Some((edge, plain, i)) = queue.pop() else {
            return Err("texture sets cannot fit --texture-budget-mb at their minimum sizes".into());
        };
        let smaller = edge / 2;
        if smaller < least(&commands[i]) {
            continue;
        }
        maps -= 16 * (edge * edge - smaller * smaller);
        sizes[i] = smaller;
        queue.push((smaller, plain, i));
    }

    // The unwrap's pixel gutter must use the same resolution as the subsequent bake.
    let mut meshes = HashMap::new();
    for (c, edge) in commands.iter_mut().zip(sizes) {
        if edge != 0 {
            c["size"] = edge.into();
            if let Some(id) = c["mesh_id"].as_str() {
                meshes.insert(id.to_owned(), edge);
            }
        }
    }
    match_unwrap_sizes(commands, &meshes);
    Ok(limit - maps)
}

fn match_unwrap_sizes(commands: &mut [Value], meshes: &HashMap<String, u64>) {
    if meshes.is_empty() { return; }
    for c in commands.iter_mut().filter(|c| c["op"] == "create_mesh" && c["recipe"]["op"] == "unwrap_uv") {
        if let Some(edge) = c["id"].as_str().and_then(|id| meshes.get(id)) {
            c["recipe"]["tex_size"] = (*edge).into();
        }
    }
}

/// Fixed 4K and 8K masters are generated at the requested size. Smaller
/// choices only cap existing maps. Recipe inputs and lamps stay small.
pub fn set_texture_size(commands: &mut [Value], px: u64) {
    let mut meshes = HashMap::new();
    for c in &mut *commands {
        let op = c["op"].as_str().unwrap_or("");
        let hidden = c["id"].as_str().is_some_and(|i| i.starts_with('~'));
        if (op == "create_texture" && !hidden) || op == "bake_mesh_textures" {
            let now = c["size"].as_u64().unwrap_or(256);
            let lamp = c["recipe"]["name"] == "paint" && !c["recipe"]["emissive_strength"].is_null();
            let edge = if px >= 4096 && !lamp { px } else { now.min(px) };
            if let Some(id) = c["mesh_id"].as_str() {
                meshes.insert(id.to_owned(), edge);
            }
            c["size"] = Value::from(edge);
        }
    }
    match_unwrap_sizes(commands, &meshes);
}

/// Read image width from PNG IHDR or JPEG SOF header without decoding pixel data.
fn picture_width(path: &str) -> Option<usize> {
    use std::io::Read;
    reze_files::used(path);
    let mut file = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 64 * 1024];
    let mut n = 0usize;
    while n < head.len() {
        match file.read(&mut head[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) => return None,
        }
    }
    let buf = &head[..n];
    if buf.len() >= 24 && &buf[..8] == b"\x89PNG\r\n\x1a\n" && &buf[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([buf[16], buf[17], buf[18], buf[19]]) as usize;
        let h = u32::from_be_bytes([buf[20], buf[21], buf[22], buf[23]]) as usize;
        return (w > 0 && h > 0).then_some(w);
    }
    if crate::picture::is_jpeg(buf) {
        if let Some((w, h, _)) = crate::picture::jpeg_frame(buf) {
            return (w > 0 && h > 0).then_some(w as usize);
        }
        if let Ok(all) = std::fs::read(path) {
            if let Some((w, h, _)) = crate::picture::jpeg_frame(&all) {
                return (w > 0 && h > 0).then_some(w as usize);
            }
        }
    }
    crate::picture::Picture::load(path).ok().map(|p| p.w)
}

/// Report a smaller source once, at the largest size that actually uses
/// it. The hidden 64 px recipe preview can feed a much larger mesh bake.
pub fn small_pictures(commands: &[Value]) -> Vec<String> {
    let mut baked = HashMap::new();
    for c in commands.iter().filter(|c| c["op"] == "bake_mesh_textures") {
        if let (Some(id), Some(edge)) = (c["base_texture_id"].as_str(), c["size"].as_u64()) {
            let largest = baked.entry(id).or_insert(0u64);
            *largest = (*largest).max(edge);
        }
    }
    let mut paths = std::collections::BTreeMap::new();
    for c in commands {
        let edge = c["size"].as_u64().unwrap_or(4096);
        let bake = c["id"].as_str().and_then(|id| baked.get(id)).copied().unwrap_or(0);
        let mut stack = vec![&c["recipe"]];
        while let Some(r) = stack.pop() {
            if r.is_null() { continue; }
            stack.push(&r["base"]);
            for layer in r["layers"].as_array().into_iter().flatten() {
                stack.push(&layer["coat"]["look"]);
            }
            let marks = r["marks"].as_array().into_iter().flatten().map(|m| &m["image"]);
            for path in std::iter::once(&r["path"]).chain(marks).filter_map(Value::as_str) {
                let largest = paths.entry(path).or_insert(0u64);
                *largest = (*largest).max(edge).max(bake);
            }
        }
    }
    paths.into_iter().filter_map(|(path, edge)| {
        picture_width(path).filter(|&w| (w as u64) < edge).map(|_| path.to_string())
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn master_size_keeps_mesh_gutters_in_sync_and_skips_recipe_inputs() {
        let mut commands = [
            json!({"op":"create_texture","id":"~source","size":64}),
            json!({"op":"create_texture","id":"lamp","size":256,"recipe":{"name":"paint","emissive_strength":2}}),
            json!({"op":"create_texture","id":"cloth","size":512}),
            json!({"op":"create_mesh","id":"panel","recipe":{"op":"unwrap_uv","tex_size":512,"padding_px":4}}),
            json!({"op":"create_mesh","id":"other","recipe":{"op":"unwrap_uv","tex_size":256}}),
            json!({"op":"bake_mesh_textures","mesh_id":"panel","base_texture_id":"~source","size":512}),
        ];
        for edge in [8192, 4096, 1024] {
            set_texture_size(&mut commands, edge);
            assert_eq!(commands[0]["size"], 64);
            assert_eq!(commands[1]["size"], 256);
            assert_eq!(commands[2]["size"], edge);
            assert_eq!(commands[3]["recipe"]["tex_size"], edge);
            assert_eq!(commands[3]["recipe"]["padding_px"], 4);
            assert_eq!(commands[4]["recipe"]["tex_size"], 256);
            assert_eq!(commands[5]["size"], edge);
            assert_eq!(texture_memory(&commands), (2, 32 * edge * edge));
        }
    }

    #[test]
    fn budget_can_reduce_a_selected_eight_k_master_without_growing_other_sets() {
        let mut commands = [
            json!({"op":"create_texture","id":"cloth","size":8192}),
            json!({"op":"create_texture","id":"trim","size":256}),
        ];
        assert_eq!(texture_memory(&commands), (2, 1025 << 20));
        fit_texture_budget(&mut commands, 257 << 20).unwrap();
        assert_eq!(commands[0]["size"], 4096);
        assert_eq!(commands[1]["size"], 256);
    }

    #[test]
    fn only_retained_maps_compete_with_sheets() {
        let original = vec![
            json!({"op":"create_texture","id":"bake_input","size":2048}),
            json!({"op":"create_texture","id":"~label","recipe":{"marks":[{}]}}),
            json!({"op":"create_mesh","id":"front","recipe":{"op":"unwrap_uv","tex_size":512}}),
            json!({"op":"bake_mesh_textures","base_texture_id":"~label","out_texture_id":"tag","mesh_id":"front","size":512}),
            json!({"op":"create_texture","id":"plain","size":512}),
            json!({"op":"create_texture","id":"card","size":256,"recipe":{"card_kind":"fern","tiles":4}}),
        ];
        let keep = ["tag", "plain", "card"].map(str::to_owned).into_iter().collect();
        let sheets = SheetFootprint { side: 512, count: 1, minimum_bytes: 1 << 18 };
        let mut commands = original.clone();
        assert!(fit_resident_budget(&mut commands, 1 << 20, &keep, sheets).is_err());
        assert_eq!(commands, original);
        let room = fit_resident_budget(&mut commands, 7 << 20, &keep, sheets).unwrap();
        assert_eq!(room, 1 << 20);
        assert_eq!(commands[0]["size"], 2048);
        assert_eq!(commands[3]["size"], 512);
        assert_eq!(commands[4]["size"], 256);
        assert_eq!(commands[5]["size"], 256);
        let mut commands = original;
        let room = fit_resident_budget(&mut commands, 2 << 20, &keep, sheets).unwrap();
        assert!(room >= 1 << 18);
        assert_eq!(commands[0]["size"], 2048);
        assert_eq!(commands[2]["recipe"]["tex_size"], commands[3]["size"]);
        assert_eq!(commands[5]["size"], 256);
    }

    #[test]
    fn small_pictures_reads_png_and_jpeg_headers_and_dedups_paths() {
        let dir = std::env::temp_dir().join(format!("reze_small_pic_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let small_png = dir.join("small.png");
        let big_png = dir.join("big.png");

        let write_png = |path: &std::path::Path, w: u32, h: u32| {
            let f = std::fs::File::create(path).unwrap();
            let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            let row = vec![128u8; (w as usize) * (h as usize) * 4];
            writer.write_image_data(&row).unwrap();
        };
        write_png(&small_png, 512, 16);
        write_png(&big_png, 4096, 8);

        let sp = small_png.to_string_lossy().to_string();
        let bp = big_png.to_string_lossy().to_string();
        let cmds = vec![
            json!({"recipe": {"path": sp}}),
            json!({"recipe": {"path": sp}}),
            json!({"recipe": {"path": bp}}),
        ];
        assert_eq!(small_pictures(&cmds), vec![sp.clone()]);
        assert_eq!(picture_width(&sp), Some(512));
        assert_eq!(picture_width(&bp), Some(4096));
        let hidden = json!({"op":"create_texture","id":"~wood","size":64,"recipe":{"base":{"path":bp}}});
        let bake = json!({"op":"bake_mesh_textures","base_texture_id":"~wood","size":8192});
        let direct = json!({"op":"create_texture","id":"tile","size":8192,"recipe":{"path":bp}});
        assert_eq!(small_pictures(&[direct.clone()]), vec![bp.clone()]);
        assert_eq!(small_pictures(&[hidden.clone(), bake.clone()]), vec![bp.clone()]);
        assert_eq!(small_pictures(&[hidden, bake, direct]), vec![bp]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn bench_small_pictures_header_vs_full_decode() {
        let dir = std::env::temp_dir().join(format!("reze_bench_pic_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let big_png = dir.join("scan_4k.png");
        {
            let f = std::fs::File::create(&big_png).unwrap();
            let mut enc = png::Encoder::new(std::io::BufWriter::new(f), 2048, 2048);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            let row = vec![128u8; 2048 * 2048 * 4];
            writer.write_image_data(&row).unwrap();
        }
        let p = big_png.to_string_lossy().to_string();
        let cmds: Vec<Value> = (0..12).map(|_| json!({"recipe": {"path": p}})).collect();

        let mut before_ms = Vec::new();
        let mut after_ms = Vec::new();
        for _ in 0..10 {
            let t0 = std::time::Instant::now();
            let mut legacy = Vec::new();
            for c in &cmds {
                if let Some(path) = c["recipe"]["path"].as_str() {
                    if crate::picture::Picture::load(path).is_ok_and(|pic| pic.w < 4096) {
                        legacy.push(path.to_string());
                    }
                }
            }
            legacy.sort();
            legacy.dedup();
            before_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t1 = std::time::Instant::now();
            let fast = small_pictures(&cmds);
            after_ms.push(t1.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(legacy, fast);
        }
        before_ms.sort_by(|a, b| a.total_cmp(b));
        after_ms.sort_by(|a, b| a.total_cmp(b));
        let b_med = before_ms[5];
        let a_med = after_ms[5];
        println!(
            "SMALL_PICTURES_BENCH 10r 12x2048px: before_med={b_med:.3}ms after_med={a_med:.4}ms speedup={:.1}x",
            b_med / a_med.max(1e-6)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
