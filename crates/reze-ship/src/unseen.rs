//! Parts that are drawn but never show: `look-check`'s test for hidden pieces, on what stands still
//! and can't be looked through.
use crate::glb::{list, Doc};
use crate::scene::Scene;
use glam::Vec3;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub struct Unseen {
    pub part: String,
    /// triangles that never show, and all the part has
    pub hidden: usize,
    pub whole: usize,
}

/// Can something behind this paint show? Cut-out paint has holes.
fn see_through(m: &Value) -> bool {
    m["alphaMode"].as_str().is_some_and(|a| a != "OPAQUE")
        || m.pointer("/extensions/KHR_materials_transmission/transmissionFactor").and_then(Value::as_f64).is_some_and(|f| f > 0.0)
}

/// Does a clip, a bone or a shape key move this node?
fn moves(d: &Doc, sc: &Scene, node: usize) -> bool {
    let n = &sc.nodes[node];
    let bends = n.mesh.is_some_and(|m| list(&d.json["meshes"][m], "primitives").iter().any(|p| !list(p, "targets").is_empty()));
    n.skin.is_some() || bends || std::iter::successors(Some(node), |&i| sc.nodes[i].parent).any(|i| sc.nodes[i].animated)
}

/// Parts with pieces nobody can see from outside, the most triangles first. What moves and what can be
/// looked through is left out altogether: it is never named, and it hides nothing.
pub fn find(d: &Doc, sc: &Scene) -> Result<Vec<Unseen>, String> {
    let materials = list(&d.json, "materials");
    let mut still = Doc { json: json!({"asset": {"version": "2.0"}, "scene": 0}), bin: Vec::new() };
    let mut whole: BTreeMap<usize, usize> = BTreeMap::new();
    let mut drawn = Vec::new();
    for (i, n) in sc.nodes.iter().enumerate() {
        let Some(m) = n.mesh else { continue };
        *whole.entry(sc.part_of(i)).or_default() += sc.meshes[m].iter().map(|p| p.indices.len() / 3).sum::<usize>();
        if moves(d, sc, i) {
            continue;
        }
        let mut prims = Vec::new();
        for p in sc.meshes[m].iter().filter(|p| !p.indices.is_empty() && !p.material.and_then(|m| materials.get(m)).is_some_and(see_through)) {
            let at: Vec<f32> = p.positions.iter().flat_map(|&v: &Vec3| n.world.transform_point3(v).to_array()).collect();
            prims.push(json!({"attributes": {"POSITION": still.add_floats(&at, "VEC3")}, "indices": still.add_indices(&p.indices)}));
        }
        if !prims.is_empty() {
            let mesh = still.push("meshes", json!({"primitives": prims}));
            // the name says which node it was
            drawn.push(still.push("nodes", json!({"name": i.to_string(), "mesh": mesh})));
        }
    }
    if drawn.is_empty() {
        return Ok(Vec::new());
    }
    still.json["scenes"] = json!([{"nodes": drawn}]);
    let model = reze_eyes::scene::from_bytes(&still.write()?)?;
    let mut hidden: BTreeMap<usize, usize> = BTreeMap::new();
    for piece in reze_eyes::look::unseen(&model).iter().flat_map(|i| &i.pieces) {
        let piece = &model.pieces[*piece as usize];
        let node: usize = model.parts[piece.part as usize].name.parse().map_err(|_| "a part lost its number")?;
        *hidden.entry(sc.part_of(node)).or_default() += piece.tris.len();
    }
    let mut out: Vec<Unseen> = hidden.into_iter().map(|(part, hidden)| Unseen { part: sc.nodes[part].name.clone(), hidden, whole: whole[&part] }).collect();
    out.sort_by(|a, b| b.hidden.cmp(&a.hidden).then(a.part.cmp(&b.part)));
    Ok(out)
}

/// What to tell a person: nothing if every part may show.
pub fn say(found: &[Unseen], all: usize) -> Option<String> {
    if found.is_empty() {
        return None;
    }
    let mut names: Vec<String> = found
        .iter()
        .take(8)
        .map(|u| if u.hidden == u.whole { format!("{} (all {})", u.part, u.hidden) } else { format!("{} ({} of its {})", u.part, u.hidden, u.whole) })
        .collect();
    if found.len() > names.len() {
        names.push(format!("and {} more parts", found.len() - names.len()));
    }
    Some(format!("{} of {all} triangles are sunk inside other parts and show from no side: {}", found.iter().map(|u| u.hidden).sum::<usize>(), names.join(", ")))
}
