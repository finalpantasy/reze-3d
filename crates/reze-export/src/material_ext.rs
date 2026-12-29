//! glTF material extensions carried after the `;` of a texture's content hash.

use serde_json::{json, Map, Value};

/// The extensions for one material, merged into what it already has. Returns the names used.
pub(crate) fn apply(hash: &str, material: &mut Map<String, Value>) -> Vec<&'static str> {
    let Some((_, pairs)) = hash.split_once(';') else {
        return Vec::new();
    };
    let get = |key: &str| {
        pairs
            .split(';')
            .filter_map(|p| p.split_once('='))
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.parse::<f64>().ok())
    };
    // a material whose own glow is above 1 already carries a strength
    let own = material
        .get("extensions")
        .and_then(|e| e["KHR_materials_emissive_strength"]["emissiveStrength"].as_f64())
        .unwrap_or(1.0);
    let mut found: Vec<(&'static str, Value)> = Vec::new();
    if let (Some(k), Some(n)) = (get("normal_scale"), material.get_mut("normalTexture")) {
        n["scale"] = json!(k);
    }
    if let Some(c) = get("coat") {
        let mut coat = json!({"clearcoatFactor": c, "clearcoatRoughnessFactor": get("coat_rough").unwrap_or(0.05)});
        if get("coat_normal").is_some() {
            if let Some(n) = material.remove("normalTexture") {
                coat["clearcoatNormalTexture"] = n;
            }
        }
        found.push(("KHR_materials_clearcoat", coat));
    }
    if let Some(f) = get("specular") {
        found.push(("KHR_materials_specular", json!({"specularFactor": f})));
    }
    if let Some(t) = get("transmission") {
        found.push(("KHR_materials_transmission", json!({"transmissionFactor": t})));
    }
    if let Some(i) = get("ior") {
        found.push(("KHR_materials_ior", json!({"ior": i})));
    }
    if let Some(s) = get("sheen") {
        // the fuzz of a dyed cloth is dyed too: without this, dark cloth turns pale
        let dye = &material["pbrMetallicRoughness"]["baseColorFactor"];
        let share = |i: usize| if get("tint").is_some() { dye[i].as_f64().unwrap_or(1.0).clamp(0.0, 1.0).sqrt() } else { 1.0 };
        let sheen = [0, 1, 2].map(|i| (s * share(i) * 1e4).round() / 1e4);
        found.push((
            "KHR_materials_sheen",
            json!({"sheenColorFactor": sheen, "sheenRoughnessFactor": get("sheen_rough").unwrap_or(0.5)}),
        ));
    }
    if let Some(a) = get("aniso") {
        found.push(("KHR_materials_anisotropy", json!({"anisotropyStrength": a})));
    }
    if let Some(e) = get("emissive_strength") {
        found.push(("KHR_materials_emissive_strength", json!({"emissiveStrength": e * own})));
    }
    if found.is_empty() {
        return Vec::new();
    }
    let all = material.entry("extensions").or_insert_with(|| json!({}));
    let mut names = Vec::new();
    for (name, value) in found {
        all[name] = value;
        names.push(name);
    }
    names
}
