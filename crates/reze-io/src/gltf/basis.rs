//! Convert a whole glTF coordinate system without rewriting keyed transforms.
use super::{list, Options, Up};
use serde_json::{json, Value};

pub(super) fn changed(options: Options) -> bool {
    options.unit.unwrap_or(1.) != 1. || options.up == Some(Up::Z)
}

pub(super) fn wrap(root: &mut Value, options: Options) -> Result<(), String> {
    let scale = options.unit.unwrap_or(1.);
    if !(scale as f32).is_finite() || scale as f32 <= 0. {
        return Err("glTF unit must be positive and finite".into());
    }
    // A root joint's parent can become the armature in Blender. Leave it
    // unnamed so the skin keeps its authored name in the imported action.
    let mut transform = json!({});
    if scale != 1. {
        transform["scale"] = json!([scale, scale, scale]);
    }
    if options.up == Some(Up::Z) {
        let q = glam::DQuat::from_rotation_x(-std::f64::consts::FRAC_PI_2);
        transform["rotation"] = json!(q.to_array());
    }
    if let Some(default) = root.get("scene") {
        let i = default.as_u64().ok_or("invalid default scene")?;
        if i >= list(root, "scenes").len() as u64 {
            return Err("missing default scene".into());
        }
    }
    let count = list(root, "meshes").len();
    let object = root.as_object_mut().ok_or("invalid glTF document")?;
    let mut nodes = match object.remove("nodes") {
        Some(Value::Array(nodes)) => nodes,
        None => Vec::new(),
        _ => return Err("invalid glTF nodes".into()),
    };
    let scenes = match object.get_mut("scenes") {
        Some(Value::Array(scenes)) => scenes.as_mut_slice(),
        None => &mut [],
        _ => return Err("invalid glTF scenes".into()),
    };
    if scenes.is_empty() && nodes.is_empty() {
        nodes.extend((0..count).map(|i| json!({"mesh": i})));
    }
    let mut root_node = vec![true; nodes.len()];
    for node in &nodes {
        for child in list(node, "children") {
            let i = child.as_u64().ok_or("bad child index")? as usize;
            *root_node.get_mut(i).ok_or("child node out of range")? = false;
        }
    }

    // A single scene needs only one extra node. Separate scenes can share
    // some roots but not others. Reuse each shared root's wrapper so that
    // the original node never acquires two parents.
    let mut add = |children: Vec<usize>| {
        let index = nodes.len();
        let mut wrapper = transform.clone();
        wrapper["children"] = json!(children);
        nodes.push(wrapper);
        index
    };
    if scenes.is_empty() && !root_node.is_empty() {
        add((0..root_node.len()).filter(|&i| root_node[i]).collect());
    }
    let single = scenes.len() == 1;
    let mut shared = std::collections::HashMap::new();
    for scene in scenes {
        let Some(roots) = scene
            .as_object_mut()
            .ok_or("invalid glTF scene")?
            .get_mut("nodes")
        else {
            continue;
        };
        let roots = roots.as_array_mut().ok_or("invalid scene node list")?;
        let mut seen = std::collections::HashSet::new();
        let mut children = Vec::with_capacity(roots.len());
        for r in roots.iter() {
            let i = r.as_u64().ok_or("bad scene node")? as usize;
            if !root_node.get(i).copied().unwrap_or(false) || !seen.insert(i) {
                return Err(format!("invalid or repeated scene root {i}"));
            }
            children.push(i);
        }
        if single && !children.is_empty() {
            *roots = vec![json!(add(children))];
        } else {
            for (slot, i) in roots.iter_mut().zip(children) {
                *slot = json!(*shared.entry(i).or_insert_with(|| add(vec![i])));
            }
        }
    }
    if !nodes.is_empty() {
        object.insert("nodes".into(), Value::Array(nodes));
    }
    Ok(())
}
