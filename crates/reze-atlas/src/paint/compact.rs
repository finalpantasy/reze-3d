//! Compact the export copy only. A material sheet is local to one parent.
//! Retain the original UV density and orientation on every color map.
use crate::{Model, Plan};
use reze_tex::pages::BakePages;
use reze_types::{AlphaMode, ExportSceneView, MaterialDef};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

mod layout;
pub(crate) mod pixels;
mod jpeg;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Detail,
    Paint,
    Lettering,
    Solid,
}

struct Leaf {
    node: usize,
    mesh: usize,
    material: usize,
    texture: Option<usize>,
    size: u32,
    tiles: Vec<layout::Tile>,
}

fn sources(commands: &[Value]) -> HashMap<&str, Kind> {
    let mut out = HashMap::new();
    for c in commands.iter().filter(|c| c["op"] == "create_texture") {
        let Some(id) = c["id"].as_str() else { continue };
        let r = &c["recipe"];
        let kind = match (r["kind"].as_str(), r["name"].as_str()) {
            (Some("mat"), Some("decal_plate" | "decal_warning")) => Kind::Lettering,
            // A scan laid in brick courses still needs its original projection at write time.
            (Some("mat"), Some("scan")) if r["path"].as_str().and_then(reze_tex::scan::courses).is_none() => Kind::Detail,
            (Some("finish"), _) if r["base"]["name"] == "paint" || r["base"]["name"] == "lacquer" => {
                if r["layers"].as_array().is_some_and(|a| a.iter().any(|l| l.get("coat").is_some())) {
                    Kind::Lettering
                } else {
                    Kind::Paint
                }
            }
            (Some("finish"), _) if r["base"]["name"] == "scan"
                && r["base"]["path"].as_str().and_then(reze_tex::scan::courses).is_none() => Kind::Detail,
            _ => continue,
        };
        out.insert(id, kind);
    }
    for c in commands.iter().filter(|c| c["op"] == "bake_mesh_textures") {
        if let (Some(&kind), Some(id)) = (c["base_texture_id"].as_str().and_then(|s| out.get(s)), c["out_texture_id"].as_str()) {
            out.insert(id, kind);
        }
    }
    out
}

fn plain(m: &MaterialDef) -> bool {
    m.imported.is_none() && m.clearcoat.is_none() && !m.double_sided
        && m.emissive == [0.0; 3] && matches!(m.alpha_mode, AlphaMode::Opaque)
        && m.base_color[3] == 1.0 && m.base_color.iter().chain([&m.metallic, &m.roughness]).all(|v| (0.0..=1.0).contains(v))
}

fn groups(model: &ExportSceneView<'_>, plan: &Plan, kinds: &HashMap<&str, Kind>) -> BTreeMap<(String, Kind), Vec<Leaf>> {
    let mut references = HashMap::new();
    let mut textures = HashMap::new();
    let mut materials = HashMap::new();
    for (i, (_, m)) in model.materials.iter().enumerate() {
        materials.insert(m.id.as_str(), i);
        if let Some(id) = &m.texture_id { *textures.entry(id).or_insert(0) += 1; }
    }
    for id in model.meshes.iter().filter_map(|m| m.material_id)
        .chain(model.nodes.iter().filter_map(|n| n.material_override.as_deref()))
    {
        *references.entry(id).or_insert(0) += 1;
    }
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    let index: HashMap<_, _> = model.textures.iter().enumerate().map(|(i, (id, _))| (*id, i)).collect();
    for (node, mesh) in Model::stationary(model, true) {
        let (n, m) = (&model.nodes[node], &model.meshes[mesh]);
        let Some(parent) = &n.parent else { continue };
        let d = m.data;
        if n.id != m.id || plan.moving.contains(m.id) || !d.uvs1.is_empty() || !d.colors.is_empty()
            || !d.weights.is_empty() || d.indices.is_empty()
            || (!d.tangents.is_empty() && d.tangents.len() != d.positions.len())
            || d.indices.iter().flatten().any(|&v| v as usize >= d.positions.len())
            || d.normals.len() != d.positions.len()
        {
            continue;
        }
        let Some(&material) = n.material_override.as_deref().or(m.material_id).and_then(|id| materials.get(id)) else { continue };
        let mat = &model.materials[material].1;
        if !plain(mat) { continue; }
        let (kind, texture, size, tiles) = if let Some(id) = &mat.texture_id {
            let Some(&kind) = kinds.get(id.as_str()) else { continue };
            let Some(&i) = index.get(id.as_str()) else { continue };
            let t = model.textures[i].1;
            if id.starts_with('~') || mat.base_color != [1.0; 4] || t.content_hash.contains(';')
                || textures.get(id) != Some(&1) || references.get(mat.id.as_str()) != Some(&1)
            {
                continue;
            }
            let Some(tiles) = layout::regions(d, t.size) else { continue };
            (kind, Some(i), t.size, tiles)
        } else {
            (Kind::Solid, None, 0, vec![layout::Tile::swatch()])
        };
        groups.entry((parent.clone(), kind)).or_default().push(Leaf { node, mesh, material, texture, size, tiles });
    }
    // Store small uniform colors with the paint, when there is paint.
    let solids: Vec<_> = groups.keys().filter(|(_, k)| *k == Kind::Solid).cloned().collect();
    for key in solids {
        let flat = groups.remove(&key).unwrap_or_default();
        if let Some(paint) = groups.get_mut(&(key.0, Kind::Paint)) {
            paint.extend(flat);
        }
    }
    groups
}

/// Experimental. The caller must ensure box mips, bilinear or trilinear
/// sampling, no anisotropy and a maximum LOD of one on the packed maps.
/// glTF alone cannot express that restriction. See docs/speed.md.
pub fn compact_box_mip1(view: &ExportSceneView<'_>, plan: &Plan, commands: &[Value], pages: Option<&dyn BakePages>) -> Option<(Model, Value)> {
    if !plan.is_empty() || !view.skeletons.is_empty() || view.materials.iter().any(|(_, m)| m.imported.is_some())
        || !commands.iter().any(|c| c["op"] == "bake_mesh_textures")
    {
        return None;
    }
    let kinds = sources(commands);
    if kinds.keys().filter(|id| !id.starts_with('~')).take(2).count() < 2 { return None; }
    let mut joined = Vec::new();
    let mut reports = Vec::new();
    let mut replaced = HashSet::new();
    let mut sources = None;
    let mut candidates = Vec::new();
    let mut tentative = 0usize;
    for ((parent, kind), mut leaves) in groups(view, plan, &kinds) {
        if leaves.len() < 2 || !layout::packable(&leaves) { continue; }
        let Some(wh) = layout::arrange(&mut leaves) else { continue };
        let src = sources.get_or_insert_with(|| pixels::Sources::new(view));
        let Some((maps, report, saved)) = pixels::make(view, &leaves, kind, wh, pages, src) else { continue };
        if saved <= 0 {
            // Bound the extra memory for speculative sheets. A scene made
            // entirely of losing groups should not retain all of their bytes.
            let bytes = super::pictures(&maps).iter().map(|p| p.len()).sum::<usize>();
            if bytes > (16 << 20) - tentative { continue; }
            tentative += bytes;
        }
        candidates.push((saved, parent, leaves, wh, maps, report));
    }
    // A sheet which saves draws and resident memory can add a few file
    // bytes. Spend only savings already secured elsewhere in this same GLB.
    candidates.sort_by_key(|c| std::cmp::Reverse(c.0));
    if candidates.first()?.0 <= 0 { return None; }
    // A declined export never clones the scene. Clone only surviving
    // textures after all overrides have been resolved.
    let mut model = Model::with_textures(view, BTreeMap::new());
    let mut balance = 0;
    for (saved, parent, leaves, wh, maps, report) in candidates {
        if balance + saved <= 0 { break; }
        let first = &model.materials[leaves[0].material].1;
        let name = first.id.clone();
        let Some(texture) = first.texture_id.clone() else { continue };
        balance += saved;
        let mut nodes = Vec::new();
        for leaf in &leaves {
            let mat = &model.materials[leaf.material].1;
            if mat.id != name {
                replaced.insert(mat.id.clone());
            }
            let m = &mut model.meshes[leaf.mesh];
            layout::remap(&mut m.data, leaf, wh);
            m.material = Some(name.clone());
            model.nodes[leaf.node].material_override = None;
            nodes.push(leaf.node);
        }
        model.textures.insert(texture, maps);
        joined.push(nodes);
        reports.push(json!({"parent":parent, "parts":leaves.len(), "maps":report}));
    }
    if joined.is_empty() { return None; }
    model.join_groups(joined.iter());
    // A solid color can still be in use under a different moving part.
    for id in model.meshes.iter().filter_map(|m| m.material.as_ref())
        .chain(model.nodes.iter().filter_map(|n| n.material_override.as_ref()))
    {
        replaced.remove(id);
    }
    model.materials.retain(|(_, m)| !replaced.contains(&m.id));
    let keep: HashSet<_> = model.materials.iter().filter_map(|(_, m)| m.texture_id.as_deref()).collect();
    for &(id, t) in &view.textures {
        if keep.contains(id) && !model.textures.contains_key(id) {
            model.textures.insert(id.to_owned(), t.clone());
        }
    }
    Some((model, json!({"sheets":reports, "requires":{"mip_filter":"box", "max_lod":1, "anisotropy":false}})))
}

#[cfg(test)]
mod tests;
