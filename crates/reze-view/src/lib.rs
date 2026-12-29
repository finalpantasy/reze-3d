//! `reze shot` and `reze view`: pictures of models drawn by the graphics card.

pub mod driver;
pub mod gltf;
pub mod gpu;
pub mod model;
pub mod shot;
pub mod sky;
pub mod text;
pub mod tiles;
pub mod texture;
pub mod view;

use std::path::Path;

/// Turns a script into the bytes of a .glb. The command line gives one, so this crate needs no knowledge of scripts.
pub type Compile = fn(&Path) -> Result<Vec<u8>, String>;

pub use shot::cmd_shot;
pub use view::cmd_view;

/// The bytes of a model file; anything but .glb and .gltf goes through `compile`.
pub fn read(path: &Path, compile: Compile) -> Result<Vec<u8>, String> {
    reze_files::used(path);
    let end = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    match end.as_str() {
        "glb" | "gltf" => std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display())),
        "rz" => compile(path),
        _ => Err(format!("{}: give a .rz, .glb or .gltf file", path.display())),
    }
}
