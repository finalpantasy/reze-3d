//! The images of an imported material, named by a material's `texture_id`:
//! `file:<material>|<meters per unit or nothing>|<y, z or nothing>|<path>`.

use std::{path::Path, sync::Arc};

use crate::{mesh::cached, Model, Options, Up};

pub fn texture_id(path: &Path, material: usize, options: Options) -> String {
    let unit = options.unit.map_or(String::new(), |u| u.to_string());
    let up = match options.up {
        Some(Up::Y) => "y",
        Some(Up::Z) => "z",
        None => "",
    };
    format!("file:{material}|{unit}|{up}|{}", path.display())
}

/// The model and material an id points at.
pub fn textured_material(id: &str) -> Result<(Arc<Model>, usize), String> {
    let bad = || format!("'{id}' does not name the textures of a model file");
    let mut parts = id.strip_prefix("file:").ok_or_else(bad)?.splitn(4, '|');
    let material: usize = parts.next().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let unit = match parts.next().ok_or_else(bad)? {
        "" => None,
        value => Some(
            value.parse::<f64>().ok()
                .filter(|u| *u > 0.0 && u.is_finite())
                .ok_or_else(|| format!("invalid texture id unit '{value}': expected positive finite meters per file unit or empty"))?,
        ),
    };
    let up = match parts.next().ok_or_else(bad)? {
        "y" => Some(Up::Y),
        "z" => Some(Up::Z),
        "" => None,
        value => return Err(format!("invalid texture id up axis '{value}': expected y, z or empty")),
    };
    let model = cached(Path::new(parts.next().ok_or_else(bad)?), Options { unit, up })?;
    if material >= model.materials.len() {
        return Err(bad());
    }
    Ok((model, material))
}
