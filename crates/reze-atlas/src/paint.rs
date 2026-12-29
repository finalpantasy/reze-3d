//! Reuse complete UV islands of a worn finish. Copy changed islands, including their
//! gutters, into the same sheet. No new vertices, draw calls or runtime shader.
use crate::{sheets::Image, Model};
use reze_types::{GeneratedTextureMaps, MeshData};
use reze_uv::charts::pack_unturned;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

pub(crate) mod compact;
mod packing;

struct Part {
    mesh: usize,
    material: usize,
    texture: String,
}

fn groups(model: &Model, commands: &[Value]) -> BTreeMap<(String, u32), Vec<Part>> {
    let mut recipes = HashMap::new();
    for c in commands.iter().filter(|c| c["op"] == "create_texture") {
        let r = &c["recipe"];
        if r["kind"] == "finish"
            && (r["base"]["name"] == "paint" || r["base"]["name"] == "lacquer")
            && r["layers"].as_array().is_some_and(|a| a.iter().any(|l| l["kind"] == "wear"))
        {
            recipes.insert(c["id"].as_str().unwrap_or_default(), r["base"].to_string());
        }
    }
    // Only rewrite a private mesh and its private finish. Another use of either
    // one would sample the wrong area after changing the texture coordinates.
    let mut by_mesh = HashMap::new();
    let mut by_material = HashMap::new();
    let mut by_texture = HashMap::new();
    let mut materials = HashMap::new();
    for (i, (_, mat)) in model.materials.iter().enumerate() {
        materials.insert(mat.id.as_str(), i);
        if let Some(id) = &mat.texture_id {
            *by_texture.entry(id.as_str()).or_insert(0) += 1;
        }
    }
    let meshes: HashMap<_, _> = model.meshes.iter().enumerate().map(|(i, m)| (m.id.as_str(), i)).collect();
    for n in &model.nodes {
        let Some(id) = n.mesh_id.as_deref() else { continue };
        let mat = n
            .material_override
            .as_deref()
            .or_else(|| model.meshes[*meshes.get(id)?].material.as_deref());
        by_mesh.entry(id).and_modify(|m| *m = None).or_insert(mat);
        if let Some(m) = mat {
            *by_material.entry(m).or_insert(0) += 1;
        }
    }
    let mut out = BTreeMap::new();
    let mut seen = HashSet::new();
    for c in commands.iter().filter(|c| c["op"] == "bake_mesh_textures") {
        let name = c["mesh_id"].as_str().unwrap_or_default();
        let tex = c["out_texture_id"].as_str().unwrap_or_default();
        let Some(base) = recipes.get(c["base_texture_id"].as_str().unwrap_or_default()) else {
            continue;
        };
        let (Some(&mesh), Some(&Some(mat)), Some(maps)) = (meshes.get(name), by_mesh.get(name), model.textures.get(tex))
        else {
            continue;
        };
        let Some(&material) = materials.get(mat) else { continue };
        let m = &model.materials[material].1;
        if m.imported.is_some()
            || m.texture_id.as_deref() != Some(tex)
            || by_texture.get(tex) != Some(&1)
            || by_material.get(mat) != Some(&1)
            || maps.content_hash.contains(';')
            || !seen.insert(mesh)
        {
            continue;
        }
        out.entry((base.clone(), maps.size)).or_insert_with(Vec::new).push(Part {
            mesh,
            material,
            texture: tex.into(),
        });
    }
    out
}

/// The bake already split UV seams. Never move just one end of an edge.
fn islands(mesh: &MeshData) -> Option<Vec<Vec<usize>>> {
    if mesh.uvs.len() != mesh.positions.len()
        || mesh.indices.is_empty()
        || mesh.uvs.iter().flatten().any(|x| !(0.0..=1.0).contains(x))
    {
        return None;
    }
    let mut edges = vec![Vec::new(); mesh.uvs.len()];
    for t in &mesh.indices {
        let [a, b, c] = t.map(|v| v as usize);
        for (i, j) in [(a, b), (b, c), (c, a)] {
            edges.get_mut(i)?.push(j);
        }
    }
    let mut out = Vec::new();
    for v in 0..edges.len() {
        if edges[v].is_empty() {
            continue;
        }
        let mut todo = vec![v];
        let mut vertices = Vec::new();
        while let Some(i) = todo.pop() {
            if !edges[i].is_empty() {
                vertices.push(i);
                todo.append(&mut edges[i]);
            }
        }
        out.push(vertices);
    }
    Some(out)
}

struct Patch {
    wh: [u32; 2],
    maps: [Vec<u8>; 3],
}

impl Patch {
    fn new(images: &[Image; 3], origin: [i32; 2], wh: [u32; 2]) -> Patch {
        let s = images[0].size as i32;
        let maps = images.each_ref().map(|image| {
            let mut data = Vec::with_capacity((wh[0] * wh[1] * 3) as usize);
            for y in 0..wh[1] as i32 {
                let row = (y + origin[1]).rem_euclid(s) * s;
                let mut x = origin[0].rem_euclid(s);
                let mut left = wh[0] as i32;
                while left > 0 {
                    let len = left.min(s - x);
                    let i = ((row + x) * 3) as usize;
                    data.extend_from_slice(&image.rgb[i..i + len as usize * 3]);
                    left -= len;
                    x = 0;
                }
            }
            data
        });
        Patch { wh, maps }
    }

    fn same(&self, other: &Patch) -> bool {
        if self.wh != other.wh || self.maps[0] != other.maps[0] {
            return false;
        }
        // Moving a part to its local pivot can round a few linear samples on
        // opposite sides of an 8-bit step. Never substitute color or metal.
        let mut changes = 0;
        for k in 1..=2 {
            for (i, (&a, &b)) in self.maps[k].iter().zip(&other.maps[k]).enumerate() {
                if a == b {
                    continue;
                }
                if a.abs_diff(b) > 1 || (k == 2 && i % 3 == 2) {
                    return false;
                }
                changes += 1;
            }
        }
        changes * 1000 <= self.maps[0].len() / 3
    }
}

struct Island {
    mesh: usize,
    vertices: Vec<usize>,
    origin: [i32; 2],
    patch: usize,
}

pub(crate) fn pictures(t: &GeneratedTextureMaps) -> [&[u8]; 3] {
    [&t.albedo_png, &t.normal_png, &t.orm_png]
}

// Deduct pictures already deduplicated by the GLB writer, including any
// still in use outside this group.
fn exclusive_images(model: &Model, parts: &[Part]) -> usize {
    let names: HashSet<_> = parts.iter().map(|p| p.texture.as_str()).collect();
    let mut images: HashSet<_> = parts.iter().flat_map(|p| pictures(&model.textures[&p.texture])).collect();
    for (name, maps) in &model.textures {
        if !names.contains(name.as_str()) && !name.starts_with('~') {
            for png in pictures(maps) {
                images.remove(png);
            }
        }
    }
    images.len()
}

fn sheet(model: &mut Model, parts: &[Part], size: u32) -> Result<Option<Value>, String> {
    if parts.len() < 2 || !(16..=4096).contains(&size) || size % 4 != 0 {
        return Ok(None);
    }
    let images = exclusive_images(model, parts);
    let before = (images as u64) * u64::from(size).pow(2);
    // With the PNG viewer's box filter, each mip L tap averages a 2^L
    // square of source pixels. Wider filters such as KTX2's need more.
    // Copy the half-block margin then round out to whole blocks. Keep the
    // wrap period, page and every translation on the same grid, so sampling
    // at the edge still sees the original neighbors through that level.
    let mut grid = 4;
    while size >= grid * 256 && size % (2 * grid) == 0 { grid *= 2; }
    let mut borders = (size % (grid * 2) == 0).then(packing::Borders::default);
    let step = grid as i32;
    let gutter = step / 2;
    let mut patches: Vec<Patch> = Vec::new();
    let mut uses = Vec::new();
    let mut lookup = HashMap::<u64, Vec<usize>>::new();
    let mut area = 0u64;
    for p in parts {
        let mesh = &model.meshes[p.mesh].data;
        let Some(components) = islands(mesh) else { return Ok(None) };
        let [a, n, o] = pictures(&model.textures[&p.texture]).map(Image::decode);
        let source = [a?, n?, o?];
        if source
            .iter()
            .any(|m| m.size != size || m.rgb.len() != 3 * (size as usize).pow(2))
        {
            return Err("paint: expected square baked maps".into());
        }
        // The exporter can replace a flat material with numbers.
        let rgb = &source[0].rgb;
        if rgb.iter().enumerate().all(|(i, x)| x.abs_diff(rgb[i % 3]) <= 1) {
            return Ok(None);
        }
        for vertices in components {
            let mut lo = [size as i32; 2];
            let mut hi = [0; 2];
            for &v in &vertices {
                for k in 0..2 {
                    let x = mesh.uvs[v][k] * size as f32;
                    let first = (x.floor() as i32 - gutter).div_euclid(step);
                    let end = (x.ceil() as i32 + gutter + step - 1) / step;
                    lo[k] = lo[k].min(first * step);
                    hi[k] = hi[k].max(end * step);
                }
            }
            let wh = [0, 1].map(|k| (hi[k] - lo[k]) as u32);
            // The padded patch must fit the largest page. Reject it before
            // allocating up to three more full-size RGB buffers.
            if wh.iter().any(|&d| d > 4096) {
                return Ok(None);
            }
            let patch = Patch::new(&source, lo, wh);
            let mut hash = DefaultHasher::new();
            wh.hash(&mut hash);
            patch.maps[0].hash(&mut hash);
            let bucket = lookup.entry(hash.finish()).or_default();
            let id = if let Some(&i) = bucket.iter().find(|&&i| patches[i].same(&patch)) {
                i
            } else {
                area += u64::from(wh[0]) * u64::from(wh[1]);
                if area * 3 >= before || area > 4096 * 4096 {
                    return Ok(None);
                }
                bucket.push(patches.len());
                patches.push(patch);
                patches.len() - 1
            };
            if borders.as_mut().is_some_and(|b| !b.record(id, &source, lo, wh, grid * 2)) {
                borders = None;
            }
            uses.push(Island {
                mesh: p.mesh,
                vertices,
                origin: lo,
                patch: id,
            });
        }
    }
    if patches.len() == uses.len() {
        return Ok(None);
    }
    let shared = uses.len() - patches.len();
    let Some((edge, spots, pages)) = packing::render(patches, borders, grid, before) else {
        return Ok(None);
    };
    let [a, n, o] = pages
        .each_ref()
        .map(|d| reze_tex::png_enc::encode_rgb8_png(edge, d).map_err(|e| e.to_string()));
    let maps = GeneratedTextureMaps {
        size: edge,
        albedo_png: a?,
        normal_png: n?,
        orm_png: o?,
        content_hash: format!("paint_sheet_{}", parts[0].mesh),
        stats: reze_tex::recipes::compute_stats(&pages[0], &pages[1], &pages[2]),
    };
    for island in &uses {
        let s = spots[island.patch];
        for &v in &island.vertices {
            let uv = &mut model.meshes[island.mesh].data.uvs[v];
            for (k, dst) in [s.x, s.y].into_iter().enumerate() {
                let delta = dst as i32 - island.origin[k];
                uv[k] = (uv[k] * size as f32 + delta as f32) / edge as f32;
            }
        }
    }
    let name = &parts[0].texture;
    for p in &parts[1..] {
        model.materials[p.material].1.texture_id = Some(name.clone());
        model.textures.remove(&p.texture);
    }
    model.textures.insert(name.clone(), maps);
    Ok(Some(
        json!({"parts": parts.len(), "islands": uses.len(), "shared_islands": shared,
        "before_images": images, "source_size": size, "sheet_size": edge, "box_mip_alignment": grid.ilog2()}),
    ))
}

/// Opt-in after baking. Unsupported and non-saving groups keep their original maps.
pub fn share_paint(model: &mut Model, commands: &[Value]) -> Result<Value, String> {
    let mut sheets = Vec::new();
    for ((_, size), parts) in groups(model, commands) {
        if let Some(report) = sheet(model, &parts, size)? {
            sheets.push(report);
        }
    }
    Ok(json!({"sheets":sheets}))
}

#[cfg(test)]
mod mips;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuses_gutters_across_repeat_boundaries_without_rotating_normals() {
        let images = [0, 1, 2].map(|_| Image {
            w: 2,
            h: 2,
            size: 2,
            rgb: (0..12).collect(),
        });
        let patch = Patch::new(&images, [-1, -1], [3, 2]);
        assert_eq!(patch.maps[1], [9, 10, 11, 6, 7, 8, 9, 10, 11, 3, 4, 5, 0, 1, 2, 3, 4, 5]);
        assert!(pack_unturned(&[[6, 4], [4, 6], [6, 4]], 10)
            .unwrap()
            .iter()
            .all(|s| !s.turned));
    }

    #[test]
    fn preserves_wear_and_rejects_nontrivial_rounding() {
        let images = [0, 1, 2].map(|_| Image {
            w: 32,
            h: 32,
            size: 32,
            rgb: vec![64; 32 * 32 * 3],
        });
        let p = || Patch::new(&images, [0, 0], [32, 32]);
        let (a, mut b) = (p(), p());
        b.maps[1][0] += 1;
        assert!(a.same(&b));
        b.maps[1][1] += 1;
        assert!(!a.same(&b));
        for (k, i, change) in [(0, 0, 1), (1, 0, 2), (2, 2, 1), (2, 1, 2)] {
            let mut b = p();
            b.maps[k][i] += change;
            assert!(!a.same(&b));
        }
    }

    #[test]
    fn every_connected_triangle_keeps_one_uv_offset() {
        let mut mesh = MeshData {
            positions: vec![[0.0; 3]; 7],
            uvs: vec![[0.0; 2]; 7],
            indices: vec![[0, 1, 2], [3, 4, 5], [6, 0, 2]],
            ..Default::default()
        };
        let mut parts = islands(&mesh).unwrap();
        for p in &mut parts {
            p.sort_unstable();
        }
        assert_eq!(parts, vec![vec![0, 1, 2, 6], vec![3, 4, 5]]);
        mesh.uvs[3][1] = 1.25;
        assert!(islands(&mesh).is_none());
    }
}
