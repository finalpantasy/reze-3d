use super::{arrays, integer, list, read, unsigned_stream, Doc, Use, Value};
use crate::{Model, SkinSet};

/// Numbered sets are consecutive. Count the attributes rather than allocating
/// from an untrusted suffix such as JOINTS_999999999.
fn pair_count(at: &Value) -> usize {
    at.as_object()
        .into_iter()
        .flat_map(|attrs| attrs.keys())
        .filter(|key| key.starts_with("JOINTS_") || key.starts_with("WEIGHTS_"))
        .count()
        .div_ceil(2)
}

/// Every primitive decodes its own arrays even if the same accessor is
/// referenced by many sets. Check the aggregate before parallel decoding.
pub(super) fn preflight(root: &Value, usage: Use) -> Result<(), String> {
    let mut budget = usage.skin_budget();
    for p in list(root, "meshes")
        .iter()
        .flat_map(|m| list(m, "primitives"))
    {
        let at = &p["attributes"];
        if !(4..=6).contains(&p["mode"].as_u64().unwrap_or(4)) || at["POSITION"].is_null() {
            continue;
        }
        let pairs = pair_count(at);
        if pairs <= budget.skip {
            continue;
        }
        let count = at["POSITION"]
            .as_u64()
            .and_then(|i| usize::try_from(i).ok())
            .and_then(|i| root["accessors"][i]["count"].as_u64())
            .and_then(|n| usize::try_from(n).ok())
            .ok_or("invalid POSITION count on a skinned primitive")?;
        budget.charge(count, pairs)?;
    }
    Ok(())
}

pub(super) fn sets(
    doc: &Doc<'_>,
    at: &Value,
    count: usize,
) -> Result<(SkinSet, Vec<SkinSet>), String> {
    let n = pair_count(at);
    let mut first = SkinSet::default();
    let mut extra = Vec::with_capacity(n.saturating_sub(1));
    for i in 0..n {
        let j = format!("JOINTS_{i}");
        let w = format!("WEIGHTS_{i}");
        let (Some(js), Some(ws)) = (at.get(&j), at.get(&w)) else {
            return Err(format!("missing {j} or {w} in skin attributes"));
        };
        let accessor = |index: &Value, name: &str| {
            index
                .as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .and_then(|i| doc.root["accessors"].get(i))
                .ok_or_else(|| format!("invalid {name} accessor"))
        };
        let ja = accessor(js, &j)?;
        let wa = accessor(ws, &w)?;
        unsigned_stream(doc, js, &j, "VEC4", &[5121, 5123])?;
        if ja["count"] != count || wa["count"] != count {
            return Err(format!("{j} and {w} must match the POSITION count"));
        }
        let valid = match wa["componentType"].as_u64() {
            Some(5126) => wa.get("normalized").is_none_or(|v| v == false),
            Some(5121 | 5123) => wa["normalized"] == true,
            _ => false,
        };
        if wa["type"] != "VEC4" || !valid {
            return Err(format!(
                "{w} requires floats or normalized unsigned VEC4 data"
            ));
        }
        let flat: Vec<u16> = read(doc, js, 4, 5123, |b, c, _| integer(b, c) as u16)?;
        let joints = bytemuck::allocation::try_cast_vec(flat)
            .unwrap_or_else(|(_, flat)| bytemuck::cast_slice(&flat).to_vec());
        let weights = arrays::<4>(doc, ws)?;
        if weights.iter().flatten().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(format!("{w} contains an invalid skin weight"));
        }
        let set = SkinSet { joints, weights };
        if i == 0 {
            first = set;
        } else {
            extra.push(set);
        }
    }
    Ok((first, extra))
}

/// A mesh can be placed with different skeletons. Check its weights once
/// against the shortest bound joint list before a writer can drop a bone.
pub(super) fn check_bindings(model: &Model) -> Result<(), String> {
    if model.skins.is_empty() {
        return Ok(());
    }
    let mut limits = vec![usize::MAX; model.meshes.len()];
    for n in &model.nodes {
        if let (Some(m), Some(s)) = (n.mesh, n.skin) {
            let limit = limits.get_mut(m).ok_or("skin node names a missing mesh")?;
            let skin = model.skins.get(s).ok_or("mesh node names a missing skin")?;
            *limit = (*limit).min(skin.joints.len());
        }
    }
    for (mesh, limit) in model.meshes.iter().zip(limits) {
        if limit == usize::MAX {
            continue;
        }
        for p in &mesh.prims {
            for (i, (joints, weights)) in p.skin_sets().enumerate() {
                for (&j, &w) in joints.as_flattened().iter().zip(weights.as_flattened()) {
                    if w > 0.0 && j as usize >= limit {
                        return Err(format!(
                            "mesh '{}' JOINTS_{i} names joint {j} outside a skin with {limit} joints",
                            mesh.name
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}
