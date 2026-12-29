//! Count retained textures and final sheets, never the temporary images
//! used to paint them. Only budgeted sheet builds need a geometry preview.
use super::{execute, next_store, Clock, Compiled, SceneStore};
use reze_atlas::{Model, Plan};
use reze_types::TextureRecipe;
use serde_json::Value;
use std::collections::HashMap;

pub(super) fn fit(made: &mut Compiled, store: &mut SceneStore, plan: &mut Plan, limit: u64) -> Result<(), String> {
    if plan.atlas.is_none() && plan.bakes.is_empty() {
        return reze_tex::fit_texture_budget(&mut made.commands, limit);
    }

    let commands = made.commands.clone();
    crate::bare::bare(&mut made.commands);
    let lines: Vec<_> = made.commands.iter().map(Value::to_string).collect();
    let preview = execute(store, made, &lines, &mut Vec::new(), &mut Clock::off(), true);
    made.commands = commands;
    preview.map_err(|(i, why)| {
        let line = made.lines.get(i).copied().unwrap_or_default();
        format!("line {line}: {}: {why}", made.commands[i]["op"].as_str().unwrap_or("texture budget"))
    })?;
    let mut model = Model::new(&store.state.as_export_view());
    let triangles = store.state.triangle_limit;
    next_store(store);
    store.state.triangle_limit = triangles;

    // The bare scene has authentic geometry, materials and UVs. Replace
    // only the dimensions and extension flags used to select the sheets.
    let mut recipes = HashMap::new();
    for c in &made.commands {
        let (id, base) = match c["op"].as_str() {
            Some("create_texture") => {
                let Some(id) = c["id"].as_str() else { continue };
                let recipe: TextureRecipe = serde_json::from_value(c["recipe"].clone()).map_err(|e| e.to_string())?;
                recipes.insert(id, reze_tex::with_extensions(String::new(), &recipe));
                (Some(id), Some(id))
            }
            Some("bake_mesh_textures") => (c["out_texture_id"].as_str(), c["base_texture_id"].as_str()),
            _ => continue,
        };
        if let Some(t) = id.and_then(|k| model.textures.get_mut(k)) {
            t.size = c["size"].as_u64().unwrap_or(256) as u32;
            if let Some(hash) = base.and_then(|k| recipes.get(k)) {
                t.content_hash.clone_from(hash);
            }
        }
    }
    let key = plan.fit_budget(model, &mut made.commands, limit)?;
    if !key.is_null() { made.plan["sheet_budget"] = key; }
    Ok(())
}
