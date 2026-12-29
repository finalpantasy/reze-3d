//! `shape |> scan("red_brick_04", "#tint"?, relief?)`: a scanned surface laid on at its real size.

use std::path::Path;

use serde_json::json;

use crate::eval::{color, neat, Look};

/// The look and the metres one tile covers. `t` is the name and an optional tint; `relief` is 0 flat
/// to 1 as scanned; `folder` is where the script is.
pub(crate) fn scan_look(t: &[String], relief: Option<f64>, folder: Option<&Path>) -> Result<(Look, f64), String> {
    let (found, path) = reze_tex::scan::find_beside(folder, &t[0]).map_err(|e| format!("scan: {e}"))?;
    let tile = neat(f64::from(found.side()));
    let mut recipe = json!({"kind": "mat", "name": "scan", "repeat": tile, "path": path});
    let mut id = format!("scan_{}", found.name);
    // `""` leaves the colour as scanned, to reach the relief after it
    if let Some(hex) = t.get(1).filter(|h| !h.is_empty()) {
        recipe["colors"] = json!([color(hex, false).map_err(|e| format!("scan: {e}"))?]);
        id += &format!("_{}", hex.trim_start_matches('#').to_lowercase());
    }
    if let Some(depth) = relief.map(|r| neat(r.clamp(0.0, 2.0))).filter(|r| *r != 1.0) {
        recipe["relief"] = json!(depth);
        id += &format!("_relief{}", (depth * 100.0).round());
    }
    // the scan's own size; res() and `make --textures` pick another
    let size = found.px.clamp(512, 4096).next_power_of_two();
    let mut material = json!({"base_color": [1.0, 1.0, 1.0, 1.0], "metallic": 1.0, "roughness": 1.0});
    if found.word == reze_tex::scan::GLASS_DIRT {
        // the colour picture carries the opacity
        material["alpha_mode"] = json!({"mode": "blend"});
    }
    let look = Look {
        id,
        texture: Some(json!({"size": size, "recipe": recipe})),
        material,
        base: None,
    };
    Ok((look, tile))
}
