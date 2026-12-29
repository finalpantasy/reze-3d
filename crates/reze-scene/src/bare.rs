//! The commands of a script without the work of its pictures, for commands that only look at shapes.

use reze_types::TextureRecipe;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Puts the smallest plain picture in the place of every made texture and of every bake. Shapes, their
/// UVs, parts and materials stay as they are. A texture that could not be made keeps its command, so
/// that the mistake is told as before.
pub fn bare(commands: &mut [Value]) {
    // a command that changes a texture later needs the real one
    if commands.iter().any(|c| c["op"] == "update_texture") {
        return;
    }
    let plain = || json!({"kind": "brushed_metal"});
    for c in commands.iter_mut() {
        match c["op"].as_str() {
            Some("create_texture") if sound(c) => {
                c["recipe"] = plain();
                c["size"] = json!(64);
            }
            Some("bake_mesh_textures") if c["out_material_id"].is_null() && c["out_texture_id"].is_string() => {
                *c = json!({"op": "create_texture", "id": c["out_texture_id"], "size": 64, "recipe": plain()});
            }
            _ => {}
        }
    }
}

/// Whether this texture can be made: its size and settings are right and its files are there.
fn sound(c: &Value) -> bool {
    let size = c["size"].as_u64().unwrap_or(256) as u32;
    let Ok(recipe) = serde_json::from_value::<TextureRecipe>(c["recipe"].clone()) else { return false };
    size.is_power_of_two() && (64..=4096).contains(&size) && !recipe.contains_card_atlas() && reze_tex::hash_sources(&recipe, &mut Sha256::new()).is_ok()
}
