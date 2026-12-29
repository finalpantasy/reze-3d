//! `reze shot`, `reze view` and `reze film`: scripts are built in memory, then drawn by reze-view or reze-film.

use std::path::Path;

pub fn cmd_shot(args: &[String]) -> i32 {
    reze_view::cmd_shot(args, compile)
}

pub fn cmd_film(args: &[String]) -> i32 {
    crate::scene_models::film(args, compile)
}

pub fn cmd_view(args: &[String]) -> i32 {
    reze_view::cmd_view(args, compile)
}

pub(super) fn compile(path: &Path) -> Result<Vec<u8>, String> {
    let name = path.display();
    reze_files::used(path);
    let source = std::fs::read_to_string(path).map_err(|e| format!("cannot read {name}: {e}"))?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let (store, made) = crate::make::built_beside(&source, &[], dir).map_err(|e| format!("{name}: {e}"))?;
    let glb = reze_export::export_glb_bytes(&store.state.laid_view(&store.state.laid()), false).map_err(|e| format!("{name}: {}", e.message))?;
    if made.models.is_empty() {
        return Ok(glb);
    }
    drop(store);
    let mut whole = Vec::new();
    crate::scene_models::join(&glb, &made.models, &mut whole).map_err(|e| format!("{name}: {e}"))?;
    Ok(whole)
}
