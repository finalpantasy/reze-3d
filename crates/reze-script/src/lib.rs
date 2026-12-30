//! Short scripts for Reze: text with units in, ordinary Reze commands out.
//!
//! [`compile`] turns a `.rz` script into the JSON commands of `run-script`. Every shape goes
//! through the normal engine, its cache, its checks and its exporter. Geometry is only built here
//! when the script asks about a shape, and [`Compiled::known`] hands that on to the build.
//! Every error starts with `line N:`.

pub mod budget;
pub mod diag;
pub mod foreign;
mod emit;
mod eval;
mod fit;
mod looks;
mod scans;
mod import;
mod library;
mod now;
mod parse;
pub mod places;
mod raw;
mod share;
pub mod split;

pub use raw::RawMeshes;
pub use reze_geom::known::Known;
use serde_json::Value;
use std::path::Path;

pub use fit::{fit_values, fit_variant};
pub use library::{library, part_help};
pub use parse::variant::materialize;
pub use now::{forget_line, line_now};
pub use eval::brief;
pub use share::{Share, Sharing};

/// The language on one page, for people and for AI.
pub const GUIDE: &str = include_str!("../GUIDE.md");

pub struct Compiled {
    pub commands: Vec<Value>,
    /// Estimated static geometry and draws before and after sharing equal solids.
    pub sharing: Sharing,
    /// The script line of each command; 0 where no single line made it.
    pub lines: Vec<usize>,
    /// Things worth knowing that are no errors, such as rounding that did not fit.
    pub notes: Vec<String>,
    /// What the `print` lines of the script showed.
    pub printed: Vec<String>,
    /// The `max_triangles` of the script. The caller looks for the `detail` that keeps it.
    pub max_triangles: Option<usize>,
    /// The `detail` it was compiled with to keep a triangle target.
    pub detail: Option<f64>,
    /// Shapes already built to answer questions.
    pub known: Known,
    /// What `reze make` does to the built scene before writing it (`atlas`, `bake_from`, `tint_*`);
    /// `{}` when the script asks for none.
    pub plan: Value,
    /// Joints, limits and allowed contacts, for `reze check`.
    pub motion: Option<Value>,
    /// Finished models to put into the written file, see `reze_export::models::join`.
    pub models: Vec<ModelAt>,
}

/// A copy of a finished model: the node that holds its place, its file and the script line.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelAt {
    pub node: String,
    pub file: std::path::PathBuf,
    pub line: usize,
    /// What the script calls it, and the file name as written there.
    pub called: String,
    pub asked: String,
}

/// Makes the .glb of a .rz that `model("..rz")` names. Set by the program that can build.
pub static MODEL_BUILDER: std::sync::OnceLock<fn(&Path) -> Result<std::path::PathBuf, String>> = std::sync::OnceLock::new();

/// The `film` lines of a script: options for `reze film`, each with its line.
pub fn film_lines(source: &str) -> Result<Vec<(usize, String)>, String> {
    let all = parse::program(source)?.items;
    Ok(all.into_iter().filter_map(|i| if let parse::Item::Film(t, l) = i { Some((l, t)) } else { None }).collect())
}

/// Compiles `source`. `settings` are `(name, value)` pairs such as `("height", "2.4m")` that
/// replace the `let` of that name. An error lists everything wrong, see [`diag::check`].
pub fn compile(source: &str, settings: &[(String, String)]) -> Result<Vec<Value>, String> {
    Ok(compile_in(source, settings, Path::new("."))?.commands)
}

/// The same for a script in folder `dir`, where `use "file.rz"` looks for files.
pub fn compile_in(
    source: &str,
    settings: &[(String, String)],
    dir: &Path,
) -> Result<Compiled, String> {
    compile_shared_in(source, settings, dir, Share::Off, false)
}

/// [`compile_in`], with equal solids turned into one mesh and many nodes. `crowds`: the nodes will
/// be drawn as one (GPU instancing), so sharing small solids pays too.
pub fn compile_shared_in(
    source: &str,
    settings: &[(String, String)],
    dir: &Path,
    share: Share,
    crowds: bool,
) -> Result<Compiled, String> {
    compile_given(source, (settings, dir, (share, crowds, false)))
}

/// [`compile_shared_in`] with all its choices in one. The last of them gives every piece named with
/// `name` a node of its own (`reze make --pieces`).
pub fn compile_given(source: &str, given: diag::Given) -> Result<Compiled, String> {
    reze_files::new_build();
    diag::check(source, given).map_err(|all| all.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"))
}

/// The same with curves no finer than `detail` (meters), for a caller that looks for a triangle target.
pub fn compile_at(source: &str, given: diag::Given, detail: f64) -> Result<Compiled, String> {
    build(source, given, Some(detail), None).map(finished)
}

/// The commands with the marks that [`places::fault`] reads, for messages.
pub fn marked(source: &str, given: diag::Given, detail: Option<f64>) -> Vec<Value> {
    build(source, given, detail, None).map(|c| c.commands).unwrap_or_default()
}

/// The scene in grey with one mask painted on it. `mask` is a name in the script or a whole mask.
pub fn show_mask(source: &str, settings: &[(String, String)], dir: &Path, mask: &str) -> Result<Compiled, String> {
    compile_shared_in(source, settings, dir, Share::Off, false)?;
    build(source, (settings, dir, (Share::Off, false, false)), None, Some(mask)).map(finished)
}

/// Compiles and stops at the first error.
fn compile_first(source: &str, given: diag::Given) -> Result<Compiled, String> {
    build(source, given, None, None).map(finished)
}

fn finished(mut c: Compiled) -> Compiled {
    c.lines = c.commands.iter_mut().map(places::strip).collect();
    c
}

fn build(
    source: &str,
    given: diag::Given,
    detail: Option<f64>,
    mask: Option<&str>,
) -> Result<Compiled, String> {
    on_script_stack(|| build_here(source, given, detail, mask))
}

fn build_here(
    source: &str,
    (settings, dir, how): diag::Given,
    detail: Option<f64>,
    mask: Option<&str>,
) -> Result<Compiled, String> {
    let program = parse::program(source)?;
    let scene = eval::run(&program, settings, dir, detail, mask)?;
    finish_scene(scene, how, detail)
}

fn finish_scene(scene: eval::Scene, how: (Share, bool, bool), detail: Option<f64>) -> Result<Compiled, String> {
    let (mut commands, mut plan, sharing, models) = emit::commands(&scene, how)?;
    if !scene.held.is_empty() {
        commands.iter_mut().chain([&mut plan]).for_each(|c| eval::paint::fill(c, &scene.held));
    }
    Ok(Compiled {
        commands,
        sharing,
        plan,
        lines: Vec::new(),
        notes: scene.notes.iter().map(|(l, n)| format!("line {l}: {n}")).collect(),
        printed: scene.printed,
        max_triangles: scene.max_triangles,
        detail,
        known: scene.known,
        motion: scene.motion,
        models,
    })
}

fn on_script_stack<T: Send>(work: impl FnOnce() -> Result<T, String> + Send) -> Result<T, String> {
    // deep scripts need more stack than a main thread has; it is only used when needed
    std::thread::scope(|s| {
        let t = std::thread::Builder::new().stack_size(256 << 20).spawn_scoped(s, work);
        t.map_err(|e| format!("can't start: {e}"))?
            .join()
            .unwrap_or_else(|_| Err("the script broke the compiler; please report it".into()))
    })
}
