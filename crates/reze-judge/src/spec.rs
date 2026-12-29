//! The per-task rule file.

use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub task: u32,
    pub name: String,
    /// width, height, length in meters (x, y, z)
    pub size: [f64; 3],
    #[serde(default = "two_percent")]
    pub size_tol: f64,
    /// "ground": on y=0, centered in x and z. "center": box centered. "free": not checked.
    #[serde(default = "ground")]
    pub origin: String,
    pub triangles: usize,
    /// One entry per allowed image: its largest side in pixels.
    pub image_sizes: Vec<u32>,
    /// Normal and ORM images do not count toward the image budget.
    #[serde(default)]
    pub maps_free: bool,
    /// Exact node names; "wheel_{1..6}" expands.
    pub parts: Vec<String>,
    /// Extra nodes not counted in the triangle budget.
    #[serde(default)]
    pub uncounted: Vec<String>,
    #[serde(default)]
    pub loose: Vec<String>,
    #[serde(default)]
    pub skinned: Vec<String>,
    /// Checks the task asks for, e.g. ["C1","C2"]. Unknown IDs are invalid.
    #[serde(deserialize_with = "deserialize_checks")]
    pub checks: Vec<String>,
    #[serde(default)]
    pub clip: Vec<ClipRule>,
    #[serde(default)]
    pub pivot: Vec<PivotRule>,
    #[serde(default)]
    pub pair: Vec<PairRule>,
    #[serde(default)]
    pub x: Vec<toml::Table>,
}

fn deserialize_checks<'de, D>(d: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let ids = Vec::<String>::deserialize(d)?;
    crate::checks::validate_check_ids(&ids).map_err(<D::Error as serde::de::Error>::custom)?;
    Ok(ids)
}

fn two_percent() -> f64 {
    0.02
}
fn ground() -> String {
    "ground".into()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipRule {
    pub name: String,
    pub duration: Option<f64>,
    #[serde(default, rename = "loop")]
    pub looped: bool,
    #[serde(default)]
    pub turn: Vec<TurnRule>,
    /// Require actual sampled rotation relative to a named part, without
    /// prescribing an axis, number of turns, angle or speed.
    #[serde(default)]
    pub rotate_nonstatic: Vec<RotationMotionRule>,
    #[serde(default, rename = "move")]
    pub moves: Vec<MoveRule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnRule {
    pub node: String,
    /// Left out: any axis.
    pub axis: Option<String>,
    pub angle: f64,
    /// true: the net turn over the clip; false: the widest swing from the start.
    #[serde(default)]
    pub net: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotationMotionRule {
    /// Exact named part whose orientation must change.
    pub node: String,
    /// Exact named reference part; shared assembly movement does not count.
    pub relative_to: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoveRule {
    pub node: String,
    pub axis: String,
    /// Distance between the two extremes, meters.
    pub travel: f64,
    pub cycles: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PivotRule {
    pub node: String,
    /// "center" of the part box, "edge" (a side face of it) or "point".
    pub kind: String,
    #[serde(default)]
    pub axes: String,
    #[serde(default)]
    pub point: [f64; 3],
    #[serde(default = "five_mm")]
    pub tol: f64,
}

fn five_mm() -> f64 {
    0.005
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairRule {
    pub a: String,
    pub b: String,
}

pub fn expand(name: &str) -> Vec<String> {
    if let (Some(a), Some(b)) = (name.find('{'), name.find('}')) {
        if let Some((lo, hi)) = name[a + 1..b].split_once("..") {
            if let (Ok(lo), Ok(hi)) = (lo.parse::<u32>(), hi.parse::<u32>()) {
                return (lo..=hi).map(|i| format!("{}{i}{}", &name[..a], &name[b + 1..])).collect();
            }
        }
    }
    vec![name.to_string()]
}

pub fn expand_all(names: &[String]) -> Vec<String> {
    names.iter().flat_map(|n| expand(n)).collect()
}

pub fn load(path: &str) -> Result<Spec, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read task file {path}: {e}"))?;
    toml::from_str(&text).map_err(|e| format!("bad task file {path}: {e}"))
}

macro_rules! built_in {
    ($($f:literal),*) => { &[$(($f, include_str!(concat!("../tasks/", $f, ".toml")))),*] };
}

/// The twelve race tasks, compiled in.
pub const TASKS: &[(&str, &str)] = built_in!(
    "task01-truck", "task02-building", "task03-train", "task04-airliner", "task05-reel", "task06-rod",
    "task07-fish", "task08-dog", "task09-tree", "task10-boat", "task11-street", "task12-crane"
);

/// A rule file path, or a built-in name: "task01", "truck", "task01-truck".
pub fn find(name: &str) -> Result<Spec, String> {
    if std::path::Path::new(name).is_file() {
        return load(name);
    }
    let hit = TASKS.iter().find(|(f, _)| *f == name || f.split_once('-').is_some_and(|(a, b)| a == name || b == name));
    match hit {
        Some((f, text)) => toml::from_str(text).map_err(|e| format!("bad built-in task {f}: {e}")),
        None => Err(format!("no task file or built-in task named {name}; built in: {}", TASKS.iter().map(|t| t.0).collect::<Vec<_>>().join(", "))),
    }
}
