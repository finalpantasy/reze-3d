//! Expand the in-memory geometry, never the original glTF used by lossless repacking.
use super::{arrays, list, Doc, Model, Node, Use, Value};

pub(super) const EXT: &str = "EXT_mesh_gpu_instancing";

pub(super) fn place(doc: &Doc, model: &mut Model, usage: Use) -> Result<(), String> {
    place_with_budget(doc, model, usage, 512 << 20)
}

fn place_with_budget(doc: &Doc, model: &mut Model, usage: Use, mut budget: usize) -> Result<(), String> {
    for (i, source) in list(&doc.root, "nodes").iter().enumerate() {
        let Some(ext) = source["extensions"].get(EXT) else {
            continue;
        };
        if source["mesh"].as_u64().is_none() {
            return Err(format!("{EXT} node {i} has no mesh"));
        }
        if !model.in_scene(i) {
            continue;
        }
        let mesh = model.nodes[i].mesh.take().ok_or_else(|| format!("{EXT} node {i} has no mesh"))?;
        if mesh >= model.meshes.len() {
            return Err(format!("{EXT} node {i} has no mesh {mesh}"));
        }
        expand(doc, model, i, mesh, ext, usage, &mut budget)
            .map_err(|e| format!("{EXT} node {i}: {e}"))?;
    }
    Ok(())
}

fn expand(
    doc: &Doc,
    model: &mut Model,
    parent: usize,
    mesh: usize,
    ext: &Value,
    usage: Use,
    budget: &mut usize,
) -> Result<(), String> {
    let carrier = &model.nodes[parent];
    // A lossless repack only needs the placement count for its summary.
    // Its payload is copied from the original document, including skins and targets.
    if usage != Use::Repack
        && (carrier.skin.is_some()
            || list(&doc.root["meshes"][mesh], "primitives")
                .iter()
                .any(|p| !list(p, "targets").is_empty()))
    {
        return Err("skinned or morph-target instances require a baked static mesh".into());
    }
    let attrs = ext["attributes"].as_object().ok_or("missing attributes")?;
    let mut count = None;
    for (key, index) in attrs {
        let a = &doc.root["accessors"][index.as_u64().ok_or("invalid accessor index")? as usize];
        let n = a["count"]
            .as_u64()
            .filter(|&n| n > 0)
            .ok_or("missing or empty accessor")?;
        if count.replace(n).is_some_and(|prev| prev != n) {
            return Err("instance attribute counts disagree".into());
        }
        let shape = match key.as_str() {
            "TRANSLATION" | "SCALE" => "VEC3",
            "ROTATION" => "VEC4",
            _ if key.starts_with('_') && usage == Use::Rebuild => {
                return Err(format!("cannot preserve custom instance attribute {key}"));
            }
            _ if key.starts_with('_') => continue, // application data has no placement effect
            _ => return Err(format!("unknown instance attribute {key}")),
        };
        if a.get("normalized").is_some_and(|flag| !flag.is_boolean()) {
            return Err(format!("invalid {key} normalized flag"));
        }
        let valid = match a["componentType"].as_u64() {
            Some(5126) => a["normalized"] != true,
            Some(5120 | 5122) => key == "ROTATION" && a["normalized"] == true,
            _ => false,
        };
        if a["type"] != shape || !valid {
            return Err(format!("invalid {key} accessor"));
        }
    }
    // Even a custom-only stream creates one Node and its name per copy.
    // Count the numeric suffix and up to ten decoded TRS floats. Charge
    // each carrier before reading streams, even if it reuses an accessor.
    let bytes = std::mem::size_of::<Node>() + carrier.name.len() + 24 + std::mem::size_of::<[f32; 10]>();
    let n = usize::try_from(count.ok_or("empty attributes")?).map_err(|_| "too many instances")?;
    *budget = n
        .checked_mul(bytes)
        .and_then(|used| budget.checked_sub(used))
        .ok_or("instance data exceeds the placement budget. Split the model or shorten node names")?;
    let t = attrs
        .get("TRANSLATION")
        .map(|a| arrays::<3>(doc, a))
        .transpose()?;
    let r = attrs.get("ROTATION").map(|a| arrays::<4>(doc, a)).transpose()?;
    let s = attrs.get("SCALE").map(|a| arrays::<3>(doc, a)).transpose()?;
    // Keep the original parent for its ordinary children. Instance TRS is local
    // to it, including the scale that unpacks quantized vertex coordinates.
    let name = carrier.name.clone();
    model.nodes.try_reserve(n).map_err(|_| "too many instances")?;
    for i in 0..n {
        let translation = t.as_ref().map_or([0.; 3], |v| v[i]).map(f64::from);
        let rotation = r.as_ref().map_or([0., 0., 0., 1.], |v| v[i]).map(f64::from);
        let scale = s.as_ref().map_or([1.; 3], |v| v[i]).map(f64::from);
        if !translation
            .iter()
            .chain(&rotation)
            .chain(&scale)
            .all(|x| x.is_finite())
            || glam::DQuat::from_array(rotation).length_squared() <= 1e-12
        {
            return Err(format!("invalid transform at instance {i}"));
        }
        model.nodes.push(Node {
            name: format!("{name}[{i}]"),
            parent: Some(parent),
            mesh: Some(mesh),
            translation,
            rotation: glam::DQuat::from_array(rotation).normalize().to_array(),
            scale,
            skin: None,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn placement_budget_counts_repeated_names_and_custom_only_streams() {
        let name = "pin".repeat(1024);
        let group = json!({"name":name,"mesh":0,"extensions":{(EXT):{"attributes":{"_ID":0}}}});
        let mut doc = Doc {
            root: json!({
                "nodes":[group,group], "meshes":[{"primitives":[]}],
                "accessors":[{"count":2,"componentType":5121,"type":"SCALAR"}]
            }),
            buffers: Vec::new(),
            unpacked: Vec::new(),
        };
        let input = Model {
            nodes: vec![Node { name, mesh: Some(0), ..Default::default() }; 2],
            meshes: vec![crate::Mesh::default()],
            ..Default::default()
        };
        // Both carriers reuse the same stream. The first group's two nodes
        // fit in 10 KiB, but their copies for the second group do not.
        let mut model = input.clone();
        let err = place_with_budget(&doc, &mut model, Use::Geometry, 10 << 10).unwrap_err();
        assert!(err.contains("node 1") && err.contains("placement budget"), "{err}");
        let mut model = input.clone();
        place_with_budget(&doc, &mut model, Use::Geometry, 16 << 10).unwrap();
        assert_eq!(model.nodes.len(), 6);

        // A transform stream must fit before the reader tries to decode it.
        doc.root["nodes"][0]["extensions"][EXT]["attributes"] = json!({"SCALE":0});
        doc.root["accessors"][0] = json!({"count":4,"componentType":5126,"type":"VEC3","bufferView":0});
        let err = place_with_budget(&doc, &mut input.clone(), Use::Geometry, 10 << 10).unwrap_err();
        assert!(err.contains("placement budget"), "{err}");
    }
}
