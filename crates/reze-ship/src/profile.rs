//! Asset profiles: plain TOML files. `engine-a` and `engine-b` are built in; others are found by name or path.
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const BUILT_IN: [(&str, &str); 2] = [
    ("engine-a", include_str!("../profiles/engine-a.toml")),
    ("engine-b", include_str!("../profiles/engine-b.toml")),
];

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    pub facing: String,
    pub units: String,
    pub origin: String,
    pub layout: String,
    pub collision: String,
    pub texture_format: String,
    /// Format of the normal picture; empty: the same as the others.
    #[serde(default)]
    pub normal_format: String,
    /// Pictures are halved as long as no patch of them changes by more than this, of 255. 0: only by size on the model.
    #[serde(default)]
    pub texture_loss: f64,
    pub extensions: Vec<String>,
    pub naming: Naming,
    pub screen: Screen,
    pub kind: BTreeMap<String, Kind>,
    #[serde(default)]
    pub importer: Importer,
}

/// Things the target's importer does on its own. Empty (the default): nothing to warn about.
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Importer {
    /// Node name ending -> what happens to the node.
    pub node: BTreeMap<String, String>,
    /// Mesh name ending -> what happens to the mesh.
    pub mesh: BTreeMap<String, String>,
    /// Why our detail levels are not used; empty when they are.
    pub levels: String,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Naming {
    pub lod_node: String,
    pub lod_file: String,
    pub model_file: String,
    pub collision_file: String,
    #[serde(rename = "box")]
    pub box_: String,
    pub capsule: String,
    pub hull: String,
    pub socket_prefix: String,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    pub height_px: f64,
    pub fov_deg: f64,
    pub error_px: f64,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Kind {
    pub triangles: usize,
    pub lods: Vec<f64>,
    pub max_error: f64,
    pub collision_pieces: u32,
    pub collision_error_cm: f64,
    pub px_per_m: f64,
    pub texture_min: u32,
    pub texture_max: u32,
    pub materials: usize,
    pub file_mb: f64,
}

/// Folders searched for NAME.toml: the one named by REZE_PROFILES, then `profiles` beside the program.
fn folders() -> Vec<PathBuf> {
    let named = std::env::var_os("REZE_PROFILES").filter(|v| !v.is_empty()).map(PathBuf::from);
    let beside = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join("profiles")));
    named.into_iter().chain(beside).collect()
}

/// The file `which` stands for: a path, or a name in one of the profile folders. None for a built-in or unknown one.
pub fn file(which: &str) -> Option<PathBuf> {
    if BUILT_IN.iter().any(|(n, _)| *n == which) {
        return None;
    }
    let path = Path::new(which);
    if path.is_file() {
        return Some(path.into());
    }
    let plain = !which.is_empty() && !which.contains(['/', '\\', ':']);
    let name = format!("{}.toml", which.strip_suffix(".toml").unwrap_or(which));
    folders().into_iter().filter(|_| plain).map(|f| f.join(&name)).find(|f| f.is_file())
}

fn unknown(which: &str) -> String {
    let built_in = BUILT_IN.map(|(n, _)| n).join(", ");
    let mut text = format!("profile '{which}' was not found. Built in: {built_in}.");
    for folder in folders() {
        let mut names: Vec<String> = std::fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "toml") && p.is_file())
            .filter_map(|p| Some(p.file_stem()?.to_str()?.to_string()))
            .collect();
        names.sort_unstable();
        let names = if names.is_empty() { "none".into() } else { names.join(", ") };
        text += &format!(" In {}: {names}.", folder.display());
    }
    text + " A profile of your own is NAME.toml in the folder named by REZE_PROFILES or in a 'profiles' folder beside the reze program, or give the path of a .toml file"
}

/// The text of a profile, notes and all: a start for one of your own.
pub fn text(which: &str) -> Result<String, String> {
    if let Some((_, t)) = BUILT_IN.iter().find(|(n, _)| *n == which) {
        return Ok(t.to_string());
    }
    let file = file(which).ok_or_else(|| unknown(which))?;
    reze_files::used(&file);
    std::fs::read_to_string(&file).map_err(|e| format!("profile '{}': {e}", file.display()))
}

/// A built-in name, the name of a file in a profile folder, or a path to a .toml file.
pub fn load(which: &str) -> Result<Profile, String> {
    let text = text(which)?;
    parse(&text).map_err(|e| format!("profile '{which}': {e}"))
}

pub fn parse(text: &str) -> Result<Profile, String> {
    let p: Profile = toml::from_str(text).map_err(|e| e.to_string())?;
    let one_of = |field: &str, v: &str, ok: &[&str]| {
        if ok.contains(&v) {
            Ok(())
        } else {
            Err(format!("{field} = \"{v}\" must be one of {}", ok.join(", ")))
        }
    };
    one_of("facing", &p.facing, &["+z", "-z"])?;
    one_of("units", &p.units, &["m", "cm", "mm"])?;
    one_of("origin", &p.origin, &["ground-center", "center", "keep"])?;
    one_of("layout", &p.layout, &["files", "nodes", "kit"])?;
    one_of("collision", &p.collision, &["separate", "model"])?;
    one_of("texture_format", &p.texture_format, &["png", "ktx2_uastc", "ktx2_etc1s", "ktx2_bc7"])?;
    one_of("normal_format", &p.normal_format, &["", "ktx2_bc5"])?;
    if !(0.0..=32.0).contains(&p.texture_loss) {
        return Err(format!("texture_loss = {} must be from 0 (off) to 32 of 255; 2 cannot be seen", p.texture_loss));
    }
    let kit = p.layout == "kit";
    if kit && p.texture_format == "png" {
        return Err("layout = \"kit\" writes loose .ktx2 pictures: set texture_format to ktx2_bc7, ktx2_uastc or ktx2_etc1s".into());
    }
    if kit && p.collision == "model" {
        return Err("layout = \"kit\" holds bare detail meshes only: set collision = \"separate\"".into());
    }
    if !kit && !p.normal_format.is_empty() {
        return Err("normal_format = \"ktx2_bc5\" needs layout = \"kit\": BC5 pictures are not allowed inside a .glb".into());
    }
    for (name, k) in &p.kind {
        if !k.max_error.is_finite() || k.max_error < 0.0 {
            return Err(format!("kind.{name}.max_error must be finite and nonnegative"));
        }
        if k.lods.first() != Some(&1.0) || k.lods.windows(2).any(|w| !(w[1] > 0.0 && w[1] < w[0])) {
            return Err(format!("kind.{name}.lods must start at 1.0 and fall, for example [1.0, 0.4, 0.1]"));
        }
        if !(k.texture_min.is_power_of_two() && k.texture_max.is_power_of_two() && k.texture_min <= k.texture_max) {
            return Err(format!("kind.{name}: texture_min and texture_max must be powers of two, min first"));
        }
    }
    Ok(p)
}
