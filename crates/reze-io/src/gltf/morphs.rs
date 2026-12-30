//! Optional sidecar for callers that need editable glTF shape keys. Ordinary
//! Model consumers pay neither the allocation nor a change to their mesh API.
use super::*;
use reze_types::morph::Delta;

#[derive(Debug, Default)]
pub struct MorphData {
    /// Indices match the returned Model. Morph meshes require triangle primitives.
    pub meshes: Vec<Option<MeshMorphs>>,
    pub node_weights: Vec<Option<Vec<f32>>>,
    pub decoded_bytes: usize,
}

#[derive(Debug)]
pub struct MeshMorphs {
    pub weights: Vec<f32>,
    pub prims: Vec<Vec<Delta>>,
}

fn defaults(object: &Value, count: usize) -> Result<Option<Vec<f32>>, String> {
    let Some(raw) = object.get("weights") else {
        return Ok(None);
    };
    let values = raw
        .as_array()
        .filter(|v| v.len() == count && count > 0)
        .ok_or("morph weights must have one value per target")?;
    values
        .iter()
        .map(|v| {
            v.as_f64()
                .map(|x| x as f32)
                .filter(|x| x.is_finite())
                .ok_or_else(|| "non-finite morph weight".into())
        })
        .collect::<Result<_, _>>()
        .map(Some)
}

fn accessor(root: &Value, index: &Value, kind: &str) -> Result<usize, String> {
    let a = &root["accessors"][index.as_u64().ok_or("missing morph accessor")? as usize];
    if a["type"] != kind
        || a["componentType"] != 5126
        || a.get("normalized").is_some_and(|v| v.as_bool() != Some(false))
    {
        return Err(format!("morph accessor {index} must contain float {kind} values"));
    }
    a["count"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| "missing morph accessor count".into())
}

/// Read the shape keys and animation in the same document as the ordinary mesh.
/// Charge dense storage even for a tiny sparse accessor, before expanding it.
pub fn load_with_morphs(path: &Path, options: Options, budget: usize) -> Result<(Model, MorphData), String> {
    let file = map(path)?;
    let doc = open(&file, path)?;
    let root = &doc.root;
    // GPU instance expansion creates new nodes. A source-node sampler cannot
    // be attached to the carrier alone without losing the copies' expressions.
    let instanced = list(root, "nodes")
        .iter()
        .any(|n| n["extensions"].get("EXT_mesh_gpu_instancing").is_some());
    if instanced
        && list(root, "meshes")
            .iter()
            .flat_map(|m| list(m, "primitives"))
            .any(|p| !list(p, "targets").is_empty())
    {
        return Err(
            "glTF combines GPU instancing with morph targets; expand the instances to ordinary nodes before importing"
                .into(),
        );
    }
    let mut data = MorphData::default();
    let mut used = 0usize;
    let mut charge = |bytes: usize| -> Result<(), String> {
        used = used
            .checked_add(bytes)
            .filter(|n| *n <= budget)
            .ok_or_else(|| format!("morph data exceeds the {} byte import budget", budget))?;
        Ok(())
    };
    let mut copies = vec![1usize; list(root, "meshes").len()];
    for node in list(root, "nodes") {
        if let Some(i) = node["mesh"].as_u64() {
            *copies.get_mut(i as usize).ok_or("node refers to missing mesh")? += 1;
        }
    }
    for (mi, mesh) in list(root, "meshes").iter().enumerate() {
        let primitives = list(mesh, "primitives");
        let count = primitives.first().map_or(0, |p| list(p, "targets").len());
        if primitives
            .iter()
            .any(|p| list(p, "targets").len() != count || p.get("targets").is_some_and(|v| !v.is_array()))
        {
            return Err(format!("mesh {mi} has inconsistent morph target counts"));
        }
        let weights = defaults(mesh, count)?;
        if count == 0 {
            data.meshes.push(None);
            continue;
        }
        let names = &mesh["extras"]["targetNames"];
        if !names.is_null()
            && !names
                .as_array()
                .is_some_and(|a| a.len() == count && a.iter().all(|n| n.as_str().is_some_and(|n| !n.trim().is_empty())))
        {
            return Err(format!("mesh {mi} needs one name per morph target"));
        }
        let mut prims = Vec::new();
        for (pi, p) in primitives.iter().enumerate() {
            if !(4..=6).contains(&p["mode"].as_u64().unwrap_or(4)) {
                return Err(format!("mesh {mi} primitive {pi}: morphs require triangles"));
            }
            let pos = p["attributes"]["POSITION"]
                .as_u64()
                .ok_or("morph mesh has no positions")?;
            let n = root["accessors"][pos as usize]["count"]
                .as_u64()
                .ok_or("missing position count")? as usize;
            let vertices = match p.get("indices") {
                Some(i) => root["accessors"][i.as_u64().ok_or("invalid morph mesh indices")? as usize]["count"]
                    .as_u64()
                    .unwrap_or(0) as usize,
                None => n,
            };
            if n == 0 || vertices < 3 {
                return Err(format!("mesh {mi} has empty morph geometry"));
            }
            let mut targets = Vec::new();
            for (i, t) in list(p, "targets").iter().enumerate() {
                let attrs = t.as_object().filter(|v| !v.is_empty()).ok_or("empty morph target")?;
                for (key, a) in attrs {
                    if !matches!(key.as_str(), "POSITION" | "NORMAL") {
                        return Err(format!("mesh {mi} morph target {i}: unsupported attribute {key}"));
                    }
                    if accessor(root, a, "VEC3")? != n {
                        return Err(format!("mesh {mi} morph target {i}: {key} needs {n} deltas"));
                    }
                }
                let name = names[i]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("target_{i}"));
                charge(
                    n.saturating_mul(24)
                        .saturating_add(name.len())
                        .saturating_mul(copies[mi]),
                )?;
                let read_delta = |key: &str| -> Result<Vec<[f32; 3]>, String> {
                    let Some(a) = attrs.get(key) else {
                        return Ok(vec![[0.; 3]; n]);
                    };
                    let values = arrays::<3>(&doc, a)?;
                    if !values.iter().flatten().all(|x| x.is_finite()) {
                        return Err(format!("mesh {mi} morph target {i}: non-finite {key} delta"));
                    }
                    Ok(values)
                };
                targets.push(Delta {
                    name,
                    positions: read_delta("POSITION")?,
                    normals: read_delta("NORMAL")?,
                });
            }
            prims.push(targets);
        }
        data.meshes.push(Some(MeshMorphs {
            weights: weights.unwrap_or_else(|| vec![0.; count]),
            prims,
        }));
    }
    let mesh_at = |node: usize| {
        root["nodes"][node]["mesh"]
            .as_u64()
            .and_then(|mi| data.meshes.get(mi as usize)?.as_ref())
    };
    for (ni, node) in list(root, "nodes").iter().enumerate() {
        data.node_weights
            .push(defaults(node, mesh_at(ni).map_or(0, |m| m.weights.len()))?);
    }
    for a in list(root, "animations") {
        let mut seen = std::collections::HashSet::new();
        for c in list(a, "channels").iter().filter(|c| c["target"]["path"] == "weights") {
            let node = c["target"]["node"].as_u64().ok_or("weights channel without a node")? as usize;
            let m = mesh_at(node).ok_or("weights channel targets a node without morph targets")?;
            if !seen.insert(node) {
                return Err(format!("duplicate weights channels for node {node}"));
            }
            let s = &a["samplers"][c["sampler"].as_u64().ok_or("missing weights sampler")? as usize];
            let factor = match s.get("interpolation") {
                None => 1,
                Some(v) if v == "LINEAR" || v == "STEP" => 1,
                Some(v) if v == "CUBICSPLINE" => 3,
                Some(v) => return Err(format!("unsupported weights interpolation {v}")),
            };
            let keys = accessor(root, &s["input"], "SCALAR")?;
            let values = accessor(root, &s["output"], "SCALAR")?;
            if keys == 0 || keys.checked_mul(m.weights.len()).and_then(|v| v.checked_mul(factor)) != Some(values) {
                return Err(format!(
                    "node {node}: weights sampler has the wrong number of values for its morph targets"
                ));
            }
            charge(
                keys.saturating_add(values)
                    .saturating_mul(4)
                    .saturating_mul(1 + m.prims.len()),
            )?;
        }
    }
    data.decoded_bytes = used;
    let (mut model, _) = read_model(&doc, path, options, file.starts_with(b"glTF"), false, Use::RigImport(budget.saturating_sub(used)))?;
    model.check()?;
    data.node_weights.resize(model.nodes.len(), None);
    for ch in model
        .clips
        .iter()
        .flat_map(|c| &c.channels)
        .filter(|c| c.path == "weights")
    {
        if ch.times.iter().any(|t| !t.is_finite() || *t < 0.)
            || ch.times.windows(2).any(|w| w[0] >= w[1])
            || ch.values.iter().any(|x| !x.is_finite())
        {
            return Err(format!("node {}: invalid morph weight values or sample times", ch.node));
        }
    }
    Ok((model, data))
}
