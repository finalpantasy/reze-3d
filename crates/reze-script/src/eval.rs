//! Runs the tree: numbers with units become numbers, shapes become Reze recipes.

use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use reze_geom::known::Known;
use reze_geom::outline::arc_steps;
use serde_json::{json, Value};

use crate::parse::{self, Dim, Expr, Item, Kind, Program, ANGLE, LENGTH, PLAIN};

#[path = "surfaces.rs"]
mod surfaces;
#[path = "eval_sim.rs"]
pub mod sim;
#[path = "eval_plant.rs"]
mod plant;
#[path = "eval_props.rs"]
mod props;
#[path = "eval_arch.rs"]
mod eval_arch;
#[path = "eval_svg.rs"]
mod eval_svg;
#[path = "eval_thread.rs"]
mod eval_thread;
#[path = "organic.rs"]
mod organic;
#[path = "creature_eval.rs"]
mod creature;
mod ask;
mod models;
mod files;
mod lists;
mod names;
pub(crate) mod paint;
mod place;
mod coast;
mod fuse;
mod route;
pub use files::PARTS;
pub use fineness::brief;

type Res<T> = Result<T, String>;

#[path = "motion_solve.rs"]
mod motion;
#[path = "edit_steps.rs"]
mod edit_steps;
mod heights;
mod terrain;
mod missed;
#[path = "eval/worm.rs"]
mod worm_thread;
#[path = "modify_steps.rs"]
mod steps;
#[path = "fineness.rs"]
mod fineness;

/// Curved shapes stay smooth and anything sharper than this stays an edge.
const CREASE_DEG: f64 = 38.0;
/// Limit on shapes in one script, so a runaway loop ends with a message.
const MAX_PIECES: usize = 200_000;
/// Separate work limit for the sum of all loop iterations in one script.
/// A loop that emits no solids still uses the evaluator.
const MAX_SCRIPT_LOOP_ITERATIONS: usize = 1_000_000;

// ---------- placement ----------

/// A 3x4 matrix, row by row.
pub type Mat = [f64; 12];
pub(crate) const IDENTITY: Mat = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.];

pub(crate) fn times(b: &Mat, a: &Mat) -> Mat {
    let mut r = [0.0; 12];
    for i in 0..3 {
        for j in 0..4 {
            r[i * 4 + j] = (0..3).map(|k| b[i * 4 + k] * a[k * 4 + j]).sum::<f64>()
                + if j == 3 { b[i * 4 + 3] } else { 0.0 };
        }
    }
    r
}

/// Rotation, scale and move, or None if the matrix also skews.
/// Placement `p` as seen from placement `base`, or None where `base` is flat.
pub(crate) fn seen_from(base: &Mat, p: &Mat) -> Option<Mat> {
    let b = |i: usize, j: usize| base[4 * i + j];
    let minor = |i: usize, j: usize| {
        let (r, c) = ([(i + 1) % 3, (i + 2) % 3], [(j + 1) % 3, (j + 2) % 3]);
        b(r[0], c[0]) * b(r[1], c[1]) - b(r[0], c[1]) * b(r[1], c[0])
    };
    let det: f64 = (0..3).map(|j| b(0, j) * minor(0, j)).sum();
    if det.abs() < 1e-12 {
        return None;
    }
    let mut inv = IDENTITY;
    for i in 0..3 {
        for j in 0..3 {
            inv[4 * i + j] = minor(j, i) / det;
        }
    }
    for i in 0..3 {
        inv[4 * i + 3] = -(0..3).map(|k| inv[4 * i + k] * base[4 * k + 3]).sum::<f64>();
    }
    Some(times(&inv, p))
}

/// The turn (degrees) that carries a solid at `a` onto one at `b`, and the whole move; None if
/// it takes more than turning and shifting.
pub(crate) fn rigid(a: &Mat, b: &Mat) -> Option<([f64; 3], Mat)> {
    // b * a⁻¹, from the inverse of a
    let back = seen_from(a, &IDENTITY)?;
    let t = times(b, &back);
    let (turn, scale, flipped) = split(&t)?;
    (!flipped && scale.iter().all(|s| (s - 1.0).abs() < 1e-9)).then(|| (turn.map(f64::to_degrees), t))
}

fn split(m: &Mat) -> Option<([f64; 3], [f64; 3], bool)> {
    let col = |j: usize| [m[j], m[4 + j], m[8 + j]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let mut c = [col(0), col(1), col(2)];
    let scale = c.map(|v| dot(v, v).sqrt());
    if scale.iter().any(|s| *s < 1e-9) {
        return None;
    }
    for (v, s) in c.iter_mut().zip(scale) {
        *v = v.map(|x| x / s);
    }
    if dot(c[0], c[1]).abs() > 1e-6 || dot(c[1], c[2]).abs() > 1e-6 || dot(c[0], c[2]).abs() > 1e-6
    {
        return None;
    }
    let cross = [
        c[0][1] * c[1][2] - c[0][2] * c[1][1],
        c[0][2] * c[1][0] - c[0][0] * c[1][2],
        c[0][0] * c[1][1] - c[0][1] * c[1][0],
    ];
    let flipped = dot(cross, c[2]) < 0.0;
    if flipped {
        c[0] = c[0].map(|x| -x);
    }
    // R = Rx * Ry * Rz, the order the engine uses for three angles
    let sin_y = c[2][0].clamp(-1.0, 1.0);
    let y = sin_y.asin();
    let (x, z) = if sin_y.abs() < 1.0 - 1e-10 {
        ((-c[2][1]).atan2(c[2][2]), (-c[1][0]).atan2(c[0][0]))
    } else {
        (c[1][2].atan2(c[1][1]), 0.0)
    };
    Some(([x, y, z], scale, flipped))
}

/// Shortens numbers so scripts give the same text for the same shape.
pub fn neat(x: f64) -> f64 {
    let r = (x * 1e7).round() / 1e7;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

// ---------- shapes ----------

#[derive(Clone, Copy, Debug)]
struct Bounds {
    lo: [f64; 3],
    hi: [f64; 3],
}
impl Bounds {
    const EVERYWHERE: Bounds = Bounds {
        lo: [f64::NEG_INFINITY; 3],
        hi: [f64::INFINITY; 3],
    };
    fn meets(&self, o: &Bounds) -> bool {
        (0..3).all(|i| self.lo[i] <= o.hi[i] + 1e-6 && o.lo[i] <= self.hi[i] + 1e-6)
    }
    fn shares(&self, o: &Bounds) -> bool {
        (0..3).all(|i| self.lo[i] + 1e-6 < o.hi[i] && o.lo[i] + 1e-6 < self.hi[i])
    }
    fn placed(&self, m: &Mat) -> Bounds {
        if self.lo.iter().chain(&self.hi).any(|x| !x.is_finite()) {
            return Bounds::EVERYWHERE;
        }
        let mut b = Bounds {
            lo: [f64::INFINITY; 3],
            hi: [f64::NEG_INFINITY; 3],
        };
        for k in 0..8 {
            let p = [0, 1, 2].map(|i| if k >> i & 1 == 1 { self.hi[i] } else { self.lo[i] });
            for i in 0..3 {
                let v = m[i * 4] * p[0] + m[i * 4 + 1] * p[1] + m[i * 4 + 2] * p[2] + m[i * 4 + 3];
                b.lo[i] = b.lo[i].min(v);
                b.hi[i] = b.hi[i].max(v);
            }
        }
        b
    }
}

/// One solid: a recipe, where it stands and what it is made of (None: not painted yet).
#[derive(Clone)]
pub struct Piece {
    core: Rc<Value>,
    place: Mat,
    size: Bounds,
    pub material: Option<usize>,
    /// What moves it, if anything does.
    pub anim: Option<Rc<sim::Anim>>,
    /// An imported surface with holes: the mesh must not be checked as a solid.
    pub open: bool,
    /// Leaves and grass: open sheets seen from both sides.
    pub thin: bool,
    /// How the shape moved since each coat was laid on, oldest first.
    frames: Rc<[Mat]>,
    /// Looks of single faces by number, once faces were edited.
    tags: edit_steps::FaceTags,
    /// Names given with `name`, the newest last.
    names: Rc<Vec<String>>,
    /// Not a solid but a light, a camera or a mounting point.
    pub extra: Option<Rc<Value>>,
    /// Vertex colors and baking asked for on this solid.
    pub finish: Finish,
    /// The moving part it belongs to in the file it came from.
    rig: Option<motion::Rig>,
    /// Rigged/animated glTF asset (nodes, skeletons, skins, clips) preserved from `import()`.
    pub imported_rig: Option<crate::import::RigRef>,
}

#[derive(Clone, Default, PartialEq)]
pub struct Finish {
    pub tints: Vec<Value>,
    /// The `bake_from` this solid takes its detail from, and how it was moved since.
    pub bake: Option<(usize, Mat)>,
    /// Pending bone weight edits attached via `weight_paint` / `weight_smooth` / `weight_limit` / `weight_mirror`.
    pub weight_ops: Vec<Value>,
    /// Pending morph targets attached via `face_shape` / `blendshape`.
    pub face_ops: Vec<Value>,
}
/// Why a finished model takes no paint and no cuts.
const WHOLE: &str = "a model(..) is taken whole and can only be moved, turned and sized; use import(..) for one you want to change";
/// Words that give a shape a look.
const LOOK_WORDS: [&str; 14] = ["paint", "metal", "lacquer", "texture", "scan", "finish", "glow", "neon", "glass", "tint", "shade", "coat", "decal", "bake_from"];

impl Piece {
    pub(crate) fn new(core: Value, lo: [f64; 3], hi: [f64; 3]) -> Piece {
        Piece {
            core: core.into(),
            place: IDENTITY,
            size: Bounds { lo, hi },
            material: None,
            anim: None,
            open: false,
            thin: false,
            frames: Rc::new([]),
            tags: None,
            names: Rc::default(),
            extra: None,
            finish: Finish::default(),
            rig: None,
            imported_rig: None,
        }
    }
    fn bounds(&self) -> Bounds {
        if self.extra.is_some() {
            return Bounds { lo: [f64::MAX; 3], hi: [f64::MIN; 3] };
        }
        self.size.placed(&self.place)
    }
    pub fn core(&self) -> &Rc<Value> {
        &self.core
    }
    /// Move (m), turn (degrees) and scale of this copy; mirrored ones have a negative x scale.
    pub fn spot(&self) -> [f64; 9] {
        let (turn, mut scale, flipped) = split(&self.place).expect("placements never skew");
        if flipped {
            scale[0] = -scale[0];
        }
        let (m, t) = (&self.place, turn.map(f64::to_degrees));
        [m[3], m[7], m[11], t[0], t[1], t[2], scale[0], scale[1], scale[2]].map(neat)
    }
    /// The finished model this piece stands for: what its nodes are called, its file and line.
    pub fn model(&self) -> Option<(String, std::path::PathBuf, String, usize)> {
        let e = self.extra.as_ref()?;
        let file = std::path::PathBuf::from(e["model"].as_str()?);
        let label = self.names.last().cloned().unwrap_or_else(|| e["called"].as_str().unwrap_or("model").into());
        Some((label, file, e["asked"].as_str().unwrap_or_default().into(), e["line"].as_u64().unwrap_or(0) as usize))
    }
    fn is_model(&self) -> bool {
        self.extra.as_ref().is_some_and(|e| e["model"].is_string())
    }
    /// [`Self::spot`], or None for a slant that no node can hold.
    pub fn stands(&self) -> Option<[f64; 9]> {
        split(&self.place).map(|_| self.spot())
    }
    pub(crate) fn corners(&self) -> ([f64; 3], [f64; 3]) {
        let b = self.bounds();
        (b.lo, b.hi)
    }
    pub(crate) fn place(&self) -> &Mat {
        &self.place
    }
    /// The same solid in look `material`, whose tile is `new` meters where its own was `old`.
    pub(crate) fn retiled(&self, material: usize, old: f64, new: f64) -> Piece {
        fn walk(v: &mut Value, from: f64, to: f64) {
            if v["op"] == "project_uv" && v["scale"].as_f64() == Some(from) {
                v["scale"] = json!(to);
            }
            // chosen faces carry their repeat in the edit step
            if v["texture"]["per_meter"].as_f64() == Some(from) {
                v["texture"]["per_meter"] = json!(to);
            }
            match v {
                Value::Object(o) => o.values_mut().for_each(|x| walk(x, from, to)),
                Value::Array(a) => a.iter_mut().for_each(|x| walk(x, from, to)),
                _ => {}
            }
        }
        let mut core = (*self.core).clone();
        walk(&mut core, neat(1.0 / old), neat(1.0 / new));
        Piece { core: core.into(), material: Some(material), ..self.clone() }
    }
    /// The finished recipe with its placement.
    pub fn recipe(&self) -> Value {
        let m = &self.place;
        if *m == IDENTITY {
            return (*self.core).clone();
        }
        let (turn, scale, flipped) = split(m).expect("placements never skew");
        let mut inner = (*self.core).clone();
        if flipped {
            inner = json!({"op": "mirror", "axis": "x", "inner": inner});
        }
        let mut o = json!({"op": "transform", "translation": [neat(m[3]), neat(m[7]), neat(m[11])]});
        if turn.iter().any(|a| neat(*a) != 0.0) {
            o["rotation"] = turn.map(|a| format!("{} deg", neat(a.to_degrees()))).to_vec().into();
        }
        if scale.iter().any(|s| neat(*s) != 1.0) {
            o["scale"] = scale.map(neat).to_vec().into();
        }
        o["inner"] = inner;
        o
    }
    /// The same solid with its placement written into the recipe.
    fn settled(&self) -> Piece {
        Piece {
            core: self.recipe().into(),
            place: IDENTITY,
            size: self.bounds(),
            material: self.material,
            open: self.open,
            thin: self.thin,
            frames: self.frames.clone(),
            tags: self.tags.clone(),
            names: self.names.clone(),
            extra: None,
            rig: self.rig.clone(),
            imported_rig: self.imported_rig.as_ref().map(|r| r.settled(&self.place)),
            finish: self.finish.clone(),
            anim: self.anim.as_ref().map(|a| Rc::new(a.placed(&self.place))),
        }
    }
    pub fn moved(&self, m: &Mat) -> Piece {
        // the detailed shape goes wherever the light one goes
        if let Some((id, after)) = self.finish.bake {
            let mut plain = self.clone();
            plain.finish.bake = None;
            let mut p = plain.moved(m);
            p.finish.bake = Some((id, times(m, &after)));
            return p;
        }
        // and a deformed shape stays with the one it is a shape key of
        if self.finish.face_ops.iter().any(|o| o["deformed"].is_object()) {
            let mut plain = self.clone();
            let mut ops = std::mem::take(&mut plain.finish.face_ops);
            for shape in ops.iter_mut().filter_map(|o| o.get_mut("deformed")) {
                *shape = Piece::new(shape.take(), [0.0; 3], [0.0; 3]).moved(m).recipe();
            }
            let mut p = plain.moved(m);
            p.finish.face_ops = ops;
            return p;
        }
        let rig = self.rig.clone().map(|r| motion::Rig { place: times(m, &r.place), ..r });
        let both = times(m, &self.place);
        let frames: Rc<[Mat]> = if self.frames.is_empty() { self.frames.clone() } else { self.frames.iter().map(|f| times(m, f)).collect() };
        if self.extra.is_some() || split(&both).is_some() {
            return Piece {
                place: both,
                rig,
                frames,
                ..self.clone()
            };
        }
        Piece {
            place: *m,
            rig,
            frames,
            ..self.settled()
        }
    }
    /// The same after a bend, which joints can't follow.
    fn bent(mut self) -> Piece {
        if let Some(r) = &mut self.rig {
            r.bent = true;
        }
        self
    }
    /// Wraps the settled recipe; `size` None means it may now be anywhere.
    fn wrapped(&self, name: &str, size: Option<Bounds>, wrap: impl FnOnce(Value) -> Value) -> Res<Piece> {
        if self.is_model() {
            return Err(format!("{name}: {WHOLE}"));
        }
        if self.extra.is_some() {
            return Ok(self.clone());
        }
        // Only the static fallback has a recipe. Keeping the rig while
        // replacing that recipe would silently ignore the requested change.
        if self.imported_rig.is_some() {
            return Err(format!("{name} would discard the imported rig or animation. For a static model, use still() before {name} or import(..., rig: false)"));
        }
        let s = self.settled();
        Ok(Piece {
            core: wrap((*s.core).clone()).into(),
            size: size.unwrap_or(s.size),
            ..s
        })
    }
}

/// The bare triangles of a built solid where `m` puts it.
fn stood(mesh: &reze_types::MeshData, m: &Mat) -> reze_types::MeshData {
    let put = |p: &[f32; 3]| {
        let q = p.map(f64::from);
        [0, 1, 2].map(|r| (m[r * 4] * q[0] + m[r * 4 + 1] * q[1] + m[r * 4 + 2] * q[2] + m[r * 4 + 3]) as f32)
    };
    let col = |j: usize| glam::DVec3::new(m[j], m[4 + j], m[8 + j]);
    let mirrored = col(0).cross(col(1)).dot(col(2)) < 0.0;
    reze_types::MeshData {
        positions: mesh.positions.iter().map(put).collect(),
        indices: mesh.indices.iter().map(|&[a, b, c]| if mirrored { [a, c, b] } else { [a, b, c] }).collect(),
        ..Default::default()
    }
}

pub(crate) type Shape = Rc<Vec<Piece>>;

/// A material or texture as the engine takes it, with a readable id.
#[derive(Clone, PartialEq)]
pub struct Look {
    pub id: String,
    pub texture: Option<Value>,
    pub material: Value,
    /// For plain paint: the recipe that stands in for it when layers are baked on.
    pub base: Option<Value>,
}

pub enum Out {
    Raw(Value, usize),
    Part {
        line: usize,
        name: String,
        pivot: [f64; 3],
        parent: Option<String>,
        pieces: Vec<Piece>,
    },
}

pub struct Scene {
    pub looks: Vec<Look>,
    /// Detailed shapes and cage sizes named by `bake_from`.
    pub bakes: Vec<(Vec<Piece>, f64)>,
    pub atlas: Option<Value>,
    pub out: Vec<Out>,
    pub notes: Vec<(usize, String)>,
    /// The lines `print` asked for.
    pub printed: Vec<String>,
    /// The triangle target, if the script has one.
    pub max_triangles: Option<usize>,
    /// Joints, limits and allowed contacts, for `reze check`.
    pub motion: Option<Value>,
    /// Geometry built to answer questions, ready for the build to use again.
    pub known: Known,
    pub held: paint::Held,
}

// ---------- values ----------

#[derive(Clone)]
enum Val {
    Num(f64, Dim),
    Text(String),
    Bool(bool),
    Shape(Shape),
    Blob(Rc<[organic::Blob]>),
    /// A formula in x, y, z, only inside a warp.
    Formula(String, Dim),
    Point([String; 3]),
    /// A section for skin and panel.
    Outline(surfaces::Outline),
    /// A rule that chooses faces, edges or points.
    Pick(Rc<Value>),
    /// Where paint goes.
    Mask(Rc<Value>),
    /// Three numbers of one unit; a point on a surface also knows which way it faces.
    Spot([f64; 3], Dim, Option<[f64; 3]>),
    /// Values in [ ], or what a loop made.
    List(Rc<Vec<Val>>),
    /// A line that leans, made by route.
    Line(Rc<route::Line>),
    /// How a train rolls along a line, made by coast.
    Trip(Rc<coast::Trip>),
    /// Something ready for a plain command, such as a clip key.
    Json(Rc<Value>),
    /// An argument the call left out.
    Unset,
}

fn dim_name(d: Dim) -> String {
    match d {
        (0, 0) => "a plain number".into(),
        (1, 0) => "a length".into(),
        (2, 0) => "an area".into(),
        (3, 0) => "a volume".into(),
        (0, 1) => "an angle".into(),
        (-1, 1) => "an angle per length".into(),
        (-1, 0) => "a per-length".into(),
        _ => format!("length^{} angle^{}", d.0, d.1),
    }
}

/// A value as `print` and `refuse` write it.
fn said(v: &Val) -> Option<String> {
    let num = |x: f64, d: Dim| {
        let short = |x: f64| (x * 1e3).round() / 1e3 + 0.0;
        match d {
            (1, 0) if x.abs() >= 1.0 => format!("{}m", short(x)),
            (1, 0) if x.abs() >= 0.01 => format!("{}cm", short(x * 100.0)),
            (1, 0) => format!("{}mm", short(x * 1000.0)),
            (0, 1) => format!("{}deg", short(x.to_degrees())),
            (0, 0) => format!("{}", short(x)),
            (2, 0) => format!("{}m2", (x * 1e6).round() / 1e6),
            (3, 0) => format!("{}m3", (x * 1e9).round() / 1e9),
            _ => format!("{} ({})", short(x), dim_name(d)),
        }
    };
    let list = |items: Vec<String>| format!("[{}]", items.join(", "));
    Some(match v {
        Val::Num(x, d) => num(*x, *d),
        Val::Bool(b) => if *b { "yes" } else { "no" }.into(),
        Val::Text(s) => s.clone(),
        Val::Spot(p, d, _) => list(p.iter().map(|x| num(*x, *d)).collect()),
        Val::List(l) => list(l.iter().map(said).collect::<Option<_>>()?),
        _ => return None,
    })
}

fn num_text(n: f64) -> String {
    if n < 0.0 {
        format!("(0-{})", -n)
    } else {
        format!("{n}")
    }
}

/// Only the most recent call at each source location, for this evaluation.
struct LastImport {
    file: String,
    unit: Option<f64>,
    up: Option<String>,
    keep_rig: bool,
    pieces: Vec<StaticPiece>,
}

/// Keep no mesh data alive after the script drops its last placement.
struct StaticPiece {
    core: std::rc::Weak<Value>,
    size: Bounds,
    material: Option<usize>,
    open: bool,
}

impl StaticPiece {
    fn place(&self) -> Option<Piece> {
        Some(Piece {
            core: self.core.upgrade()?,
            material: self.material,
            open: self.open,
            ..Piece::new(Value::Null, self.size.lo, self.size.hi)
        })
    }
}

struct Run {
    /// The script and every file it uses, and which of them is running now.
    files: Vec<files::File>,
    here: usize,
    ask: ask::Asked,
    imports: files::Imports,
    assets: HashMap<(usize, usize), LastImport>,
    /// One unplaced model recipe per source line, for this evaluation only.
    placed: HashMap<(usize, usize), (String, Shape)>,
    looks: Vec<Look>,
    depth: usize,
    /// The line of the function that runs now.
    line: usize,
    /// The script's own line that led into the file that runs now.
    used_on: usize,
    in_warp: bool,
    fine: fineness::Fine,
    /// Things worth saying that are no errors, with their lines.
    notes: Vec<(usize, String)>,
    printed: Vec<String>,
    /// Joints and allowed contacts of the file that ran last, which is the script itself.
    motion: Option<Value>,
    names: edit_steps::Names,
    loop_iterations_left: usize,
    bakes: Vec<(Vec<Piece>, f64)>,
    atlas: Option<Value>,
    missed: missed::Missed,
}

type Env = Vec<(String, Val)>;

/// With `mask` every part is grey and that mask is painted on it.
pub fn run(
    program: &Program,
    settings: &[(String, String)],
    dir: &Path,
    detail: Option<f64>,
    mask: Option<&str>,
) -> Res<Scene> {
    run_with_models(program, settings, dir, detail, mask, None)
}

pub(super) fn inspect(program: &Program, settings: &[(String, String)], dir: &Path) -> Res<Scene> {
    run_with_models(program, settings, dir, None, None, Some(Default::default()))
}

fn run_with_models(
    program: &Program,
    settings: &[(String, String)],
    dir: &Path,
    detail: Option<f64>,
    mask: Option<&str>,
    models: Option<models::Sources>,
) -> Res<Scene> {
    let mut r = Run {
        files: vec![files::File::new(program, 0, "the script".into(), Some(dir.into()))?],
        here: 0,
        ask: Default::default(),
        imports: Default::default(),
        assets: Default::default(),
        placed: Default::default(),
        looks: Vec::new(),
        depth: 0,
        line: 0,
        used_on: 0,
        in_warp: false,
        fine: fineness::Fine::starting(detail),
        notes: Vec::new(),
        printed: Vec::new(),
        motion: None,
        names: Default::default(),
        loop_iterations_left: MAX_SCRIPT_LOOP_ITERATIONS,
        bakes: Vec::new(),
        atlas: None,
        missed: Default::default(),
    };
    r.ask.sources = models;
    let mut set: HashMap<&str, Val> = HashMap::new();
    let mut sources = HashMap::new();
    for (name, value) in settings {
        if let Some(first) = sources.insert(name.as_str(), value.as_str()) {
            return Err(format!("--set {name}: duplicate setting: first {first:?}, then {value:?}"));
        }
        let x = parse::expression(value).map_err(|e| format!("--set {name}: {e}"))?;
        let v = r
            .eval(&x, &mut Vec::new())
            .map_err(|e| format!("--set {name}: {e}"))?;
        set.insert(name, v);
    }
    let (mut out, _) = run_file(&mut r, program, set)?;
    for o in &mut out {
        if let Out::Part { pieces, .. } = o {
            *pieces = edit_steps::by_look(std::mem::take(pieces));
        }
    }
    let mask = mask.map(|m| r.asked_mask(m)).transpose()?;
    r.settle_coats(&mut out, mask.as_ref())?;
    r.tell_missed();
    r.notes.sort();
    r.notes.dedup();
    Ok(Scene {
        notes: r.notes,
        printed: r.printed,
        looks: r.looks,
        bakes: r.bakes,
        atlas: r.atlas,
        out,
        max_triangles: r.fine.max_triangles,
        motion: r.motion,
        known: r.ask.known,
        held: r.ask.held,
    })
}

/// What the lines of one file have made so far.
struct Made {
    moving: motion::Motion,
    out: Vec<Out>,
    shown: Vec<Piece>,
    names: Vec<String>,
    creatures: creature::Creatures,
    /// `@` lines below a skeleton run after it is made.
    late: Vec<Out>,
    boned: bool,
}

fn run_file(r: &mut Run, program: &Program, mut set: HashMap<&str, Val>) -> Res<(Vec<Out>, motion::Motion)> {
    fn shows(items: &[Item]) -> bool {
        items.iter().any(|i| match i {
            Item::Show(_) => true,
            Item::For { items, .. } => shows(items),
            _ => false,
        })
    }
    let mut made = Made {
        moving: motion::Motion::new(r.here),
        out: Vec::new(),
        shown: Vec::new(),
        names: Vec::new(),
        creatures: Default::default(),
        late: Vec::new(),
        boned: false,
    };
    if shows(&program.items) {
        made.names.push("body".into());
        made.moving.body();
    }
    run_items(r, &program.items, &mut set, &mut made, &mut Vec::new(), false)?;
    if let Some(name) = set.keys().min() {
        return Err(format!("--set {name}: the script has no 'let {name}'"));
    }
    let mut out = made.out;
    let mut moving = made.moving;
    let (clips, motion) = moving.finish(r)?;
    r.motion = motion;
    let has_body = made.names.first().is_some_and(|n| n == "body");
    made.creatures.attach_weight_edits(&out, &made.shown, has_body)?;
    made.creatures.attach_face_shapes(&out, &made.shown, has_body)?;
    let mut bones: Vec<Out> = made.creatures.commands().collect();
    for clip in clips {
        // a clip of joints and a clip of bones with the same name play as one
        let same = bones.iter_mut().find_map(|o| match o {
            Out::Raw(b, _) if b["op"] == "create_clip" && b["id"] == clip["id"] => Some(b),
            _ => None,
        });
        let Some(b) = same else {
            out.push(Out::Raw(clip, 0));
            continue;
        };
        if b["duration_s"] != clip["duration_s"] {
            return Err(format!("the two clips called {} have to be equally long, not {} s and {} s", clip["id"], clip["duration_s"], b["duration_s"]));
        }
        let more = clip["tracks"].as_array().cloned().unwrap_or_default();
        if let Some(all) = b["tracks"].as_array_mut() {
            all.extend(more);
        }
    }
    if made.names.first().is_some_and(|n| n == "body") {
        out.insert(
            0,
            Out::Part {
                line: 0,
                name: "body".into(),
                pivot: [0.0; 3],
                parent: None,
                pieces: made.shown,
            },
        );
    }
    out.extend(bones);
    out.extend(made.late);
    Ok((out, moving))
}

/// `env` holds the names of the loops around these lines.
fn run_items(
    r: &mut Run,
    items: &[Item],
    set: &mut HashMap<&str, Val>,
    made: &mut Made,
    env: &mut Env,
    in_loop: bool,
) -> Res<()> {
    for item in items {
        match item {
            Item::Let(name, x) => {
                if in_loop {
                    // A loop-local name must not consume a setting for a later file-level let.
                    let v = r.eval(x, env)?;
                    env.push((name.clone(), v));
                } else {
                    let v = match set.remove(name.as_str()) {
                        Some(v) => v,
                        None => r.eval(x, env)?,
                    };
                    r.globals().insert(name.clone(), v);
                }
            }
            Item::For { name, from, to, items, line } => {
                let n = env.len();
                for v in r.turns(from, to.as_ref(), env).map_err(|e| at_line(*line, e))? {
                    env.push((name.clone(), v));
                    run_items(r, items, set, made, env, true)?;
                    env.truncate(n);
                }
            }
            Item::Use(path, set, alias, line) => r.import(path, set, alias.as_deref(), *line)?,
            Item::Change(pattern, x, line) => r
                .change_all(pattern, x, &mut made.out, &mut made.shown)
                .map_err(|e| at_line(*line, e))?,
            Item::Film(..) => {}
            Item::Print(name, x, line) => {
                let v = r.eval(x, env)?;
                let v = said(&v).ok_or_else(|| at_line(*line, "print shows a number, length, angle, yes/no, text, point or list".into()))?;
                r.printed.push(format!("line {line}: {name} = {v}"));
            }
            Item::Show(x) => match r.eval(x, env)? {
                Val::Shape(s) => {
                    let (stay, parts) = made.moving.take_in(&s, 0, x.line)?;
                    made.shown.extend(stay);
                    r.join(parts, x.line, made);
                }
                Val::Blob(_) => return Err(format!("line {}: ball, limb and the like go inside blend(2cm) {{ }}", x.line)),
                _ => return Err(format!("line {}: show needs a shape", x.line)),
            },
            Item::Part { name: title, pivot, parent, joint, body, line } => {
                let name = r.text(title, env).map_err(|e| at_line(*line, e))?;
                if name.trim().is_empty() {
                    return Err(format!("line {line}: a part needs a name"));
                }
                if name == "body" || made.names.contains(&name) {
                    let tip = if in_loop && title.len() == 1 {
                        "; in a loop give each its own name: part \"wheel_$(i)\""
                    } else {
                        ""
                    };
                    return Err(format!("line {line}: there is already a part called '{name}'{tip}"));
                }
                let parent = parent.as_ref().map(|p| r.text(p, env)).transpose();
                let parent = parent.map_err(|e| at_line(*line, e))?;
                if let Some(p) = &parent {
                    if !made.names.contains(p) {
                        let tip = if p == "body" { " (add a 'show' line before it)" } else { "" };
                        return Err(format!(
                            "line {line}: part '{name}' sits on '{p}', which has to come first{tip}"
                        ));
                    }
                }
                let start = joint.as_ref().and_then(|j| j.start()).filter(|_| pivot.is_empty());
                let mut at = r.pivot(start.map_or(&pivot[..], |s| &s[..]), *line, env)?;
                let ride = joint.as_ref().and_then(|j| j.ride.as_deref()).map(|x| r.rider(x, env)).transpose();
                let ride = ride.map_err(|e| at_line(*line, e))?;
                let Val::Shape(mut s) = r.eval(body, env)? else {
                    return Err(format!("line {line}: part needs a shape"));
                };
                if let Some(ride) = &ride {
                    if !pivot.is_empty() {
                        return Err(format!("line {line}: '{name}' stands where its line says, so leave out 'at'"));
                    }
                    // drawn at the origin, put on its line
                    let (m, start) = ride.start();
                    s = s.iter().map(|p| p.moved(&m)).collect::<Vec<_>>().into();
                    at = start;
                }
                made.names.push(name.clone());
                let joint = joint.as_ref().map(|j| made.moving.filled_joint(r, j, env, *line)).transpose()?;
                made.moving.part(r, &name, parent.as_deref(), at, &s, joint.as_ref().map(|j| (j, ride)), *line)?;
                r.globals().entry(name.clone()).or_insert_with(|| Val::Shape(s.clone()));
                let on = made.moving.find(&name, *line)?;
                let (stay, parts) = made.moving.take_in(&s, on, *line)?;
                made.out.push(Out::Part { line: *line, name, pivot: at, parent, pieces: stay });
                r.join(parts, *line, made);
            }
            Item::Setting(name, x) => {
                r.set_fineness(name, x, env).map_err(|e| at_line(x.line, e))?
            }
            Item::Motion(m, line) => {
                let m = made.moving.filled(r, m, env, *line)?;
                let parse::motion::Line::Track(t) = &m else {
                    made.moving.line(r, &m, *line)?;
                    continue;
                };
                let Val::Shape(s) = r.eval(&t.shape, &mut Vec::new())? else {
                    return Err(format!("line {line}: a track needs a shape for its links"));
                };
                if s.iter().any(|p| p.rig.is_some()) {
                    return Err(format!("line {line}: a link can't have joints of its own; drop them with still()"));
                }
                let (parts, pitch, lap) = made.moving.track(r, t, &s, *line)?;
                r.join(parts, *line, made);
                for (what, long) in [("pitch", pitch), ("lap", lap)] {
                    r.globals().insert(format!("{}_{what}", t.name), Val::Num(long, LENGTH));
                }
            }
            Item::Atlas(args, line) => {
                let mut o = json!({});
                let mut nums = 0;
                for x in args {
                    match r.eval(x, env)? {
                        Val::Num(n, _) if nums < 3 && n > 0.0 => {
                            o[["size", "count", "density"][nums]] = if nums < 2 { json!(n as u64) } else { json!(n) };
                            nums += 1;
                        }
                        Val::Text(t) if t == "even" || t == "share" => o[t] = json!(true),
                        _ => return Err(format!("line {line}: atlas takes size, count, pixels per meter, then \"even\" or \"share\"")),
                    }
                }
                r.atlas = Some(o);
            }
            Item::Creature(c, line) => {
                let names: Vec<&str> = made.names.iter().map(String::as_str).collect();
                made.creatures.register_face_keys(&made.out, &made.shown);
                made.creatures.add(r, c, &names, *line)?;
                made.boned = true;
            }
            Item::Raw(bits, line) => {
                let v = r.command(bits, env).map_err(|e| at_line(*line, e))?;
                let list = if made.boned { &mut made.late } else { &mut made.out };
                list.push(Out::Raw(v, *line));
            }
        }
    }
    Ok(())
}

fn at_line(line: usize, e: String) -> String {
    if e.starts_with("line ") { e } else { format!("line {line}: {e}") }
}

impl Run {
    fn import_shape(&mut self, v: &[Val]) -> Res<Val> {
        if v.is_empty() || v.len() > 4 {
            return Err(format!("import takes 1 to 4 values, got {}", v.len()));
        }
        let Val::Text(file) = &v[0] else {
            return Err("import: value 1 should be text in quotes".into());
        };
        let unit = match v.get(1) {
            None | Some(Val::Unset) => None,
            Some(Val::Num(x, d)) if *d == LENGTH || (*x == 0.0 && *d == PLAIN) => Some(*x),
            Some(Val::Num(_, d)) => return Err(format!("import: value 2 should be a length, not {}", dim_name(*d))),
            Some(_) => return Err("import: value 2 should be a length".into()),
        };
        let up = match v.get(2) {
            None | Some(Val::Unset) => None,
            Some(Val::Text(s)) => Some(s.as_str()),
            Some(_) => return Err("import: value 3 should be text in quotes".into()),
        };
        let keep_rig = match v.get(3) {
            None | Some(Val::Unset) => true,
            Some(Val::Bool(b)) => *b,
            Some(_) => return Err("import: rig should be true or false".into()),
        };
        let dir = self.files[self.here].dir().ok_or("import: built-in parts can't import files")?;
        // The same expression can run hundreds of times inside a loop. Match the
        // defining file and line so diagnostic marks stay local to that expression.
        let site = (self.here, self.line);
        if let Some(old) = self.assets.get(&site) {
            if old.file == *file && old.unit == unit && old.up.as_deref() == up && old.keep_rig == keep_rig {
                if let Some(pieces) = old.pieces.iter().map(StaticPiece::place).collect::<Option<Vec<_>>>() {
                    return Ok(Val::Shape(pieces.into()));
                }
            }
        }
        let mut told = Vec::new();
        let made = crate::import::import(dir, file, unit, up, keep_rig, &mut told)?;
        told.into_iter().for_each(|t| self.note(t));
        let pieces: Vec<Piece> = made
            .into_iter()
            .map(|(recipe, look, lo, hi, closed, imported_rig)| Piece {
                material: look.map(|l| self.look(l)),
                open: !closed,
                imported_rig,
                ..Piece::new(recipe, lo, hi)
            })
            .collect();
        let made = self.marked(Val::Shape(pieces.into()), self.line);
        // A RigRef identifies one animated asset. Sharing it would join independent characters.
        if let Val::Shape(s) = &made {
            if s.iter().all(|p| p.imported_rig.is_none()) {
                self.assets.insert(site, LastImport {
                    file: file.clone(),
                    unit,
                    up: up.map(str::to_owned),
                    keep_rig,
                    pieces: s.iter().map(|p| StaticPiece {
                        core: Rc::downgrade(&p.core), size: p.size, material: p.material, open: p.open,
                    }).collect(),
                });
            }
        }
        Ok(made)
    }

    fn has(&self, name: &str, env: &Env) -> bool {
        env.iter().any(|e| e.0 == name) || self.files[self.here].globals.contains_key(name)
    }

    /// Adds parts that came along with a shape of another file.
    fn join(&mut self, parts: Vec<motion::Joined>, line: usize, made: &mut Made) {
        for (name, pivot, parent, more) in parts {
            let old = made.out.iter_mut().find_map(|o| match o {
                Out::Part { name: n, pieces, .. } if *n == name => Some(pieces),
                _ => None,
            });
            let all = if let Some(pieces) = old {
                pieces.extend(more);
                pieces.clone()
            } else {
                made.names.push(name.clone());
                made.out.push(Out::Part { line, name: name.clone(), pivot, parent: Some(parent), pieces: more.clone() });
                more
            };
            self.globals().insert(name, Val::Shape(all.into()));
        }
    }

    fn eval(&mut self, x: &Expr, env: &mut Env) -> Res<Val> {
        if self.here == 0 {
            crate::now::at(x.line);
        }
        let fail = |m: String| Err(format!("line {}: {m}", x.line));
        let fail_at = |m: String| at_line(x.line, m);
        Ok(match &x.kind {
            Kind::Num(n, d) => Val::Num(*n, *d),
            Kind::Text(s) => Val::Text(s.clone()),
            Kind::Fill(bits) => Val::Text(self.text(bits, env).map_err(fail_at)?),
            Kind::List(items) => self.list(items, env)?,
            Kind::At(list, at) => self.item(list, at, env).map_err(fail_at)?,
            Kind::Name(n) => {
                let local = env.iter().rev().find(|e| e.0 == *n).map(|e| &e.1);
                match local.or(self.files[self.here].globals.get(n)) {
                    Some(v) => v.clone(),
                    None if n == "true" => Val::Bool(true),
                    None if n == "false" => Val::Bool(false),
                    None => {
                        let elsewhere = self.files.iter().find(|f| f.dir().is_some() && f.globals.contains_key(n));
                        return fail(match elsewhere {
                            Some(f) => format!(
                                "I don't know the name '{n}'; {} has one, but a file's own values stay in it: write 'let {n} = ..' here too",
                                f.label()
                            ),
                            None => format!("I don't know the name '{n}'"),
                        });
                    }
                }
            }
            Kind::Neg(a) => match self.eval(a, env)? {
                Val::Num(n, d) => Val::Num(-n, d),
                Val::Formula(f, d) => Val::Formula(format!("(0-{f})"), d),
                Val::Spot(p, d, _) => Val::Spot(p.map(|x| -x), d, None),
                _ => return fail("only numbers can be negative".into()),
            },
            Kind::If(test, yes, no) => match self.eval(test, env)? {
                Val::Bool(true) => self.eval(yes, env)?,
                Val::Bool(false) => self.eval(no, env)?,
                _ => return fail("'if' needs a yes/no test".into()),
            },
            Kind::Block(lets, last) => {
                let n = env.len();
                for (name, v) in lets {
                    let v = self.eval(v, env)?;
                    env.push((name.clone(), v));
                }
                let r = self.eval(last, env);
                env.truncate(n);
                r?
            }
            Kind::Point(p) => {
                if !self.in_warp {
                    let all = self.list(&p[..], env)?;
                    if matches!(&all, Val::List(l) if l.iter().any(|v| !matches!(v, Val::Num(..)))) {
                        return Ok(all);
                    }
                    return self.spot(p, env).map_err(|e| at_line(x.line, e));
                }
                let mut out: [String; 3] = Default::default();
                for (k, e) in p.iter().enumerate() {
                    let (f, d) = match self.eval(e, env)? {
                        Val::Formula(f, d) => (f, d),
                        Val::Num(n, d) => (num_text(n), d),
                        _ => return fail("a warp must give three lengths".into()),
                    };
                    if d != LENGTH {
                        return fail(format!(
                            "a warp must give three lengths, but number {} is {}",
                            k + 1,
                            dim_name(d)
                        ));
                    }
                    out[k] = f;
                }
                Val::Point(out)
            }
            Kind::For(name, from, to, body) => {
                let turns = self.turns(from, Some(to), env).map_err(fail_at)?;
                self.repeat(name, turns, body, env).map_err(fail_at)?
            }
            Kind::Each(name, list, body) => {
                let turns = self.turns(list, None, env).map_err(fail_at)?;
                self.repeat(name, turns, body, env).map_err(fail_at)?
            }
            Kind::Bin(op, a, b) => {
                // `3/m`: a unit straight after a number, unless the script has something called m
                let number = match &a.kind {
                    Kind::Neg(a) => matches!(a.kind, Kind::Num(..)),
                    k => matches!(k, Kind::Num(..)),
                };
                let a = self.eval(a, env)?;
                let b = match &b.kind {
                    Kind::Name(n) if *op == "/" && !self.has(n, env) => match parse::unit(n).filter(|u| u.1 != PLAIN) {
                        Some((k, d)) if number => Val::Num(k, d),
                        Some(_) => {
                            return fail(format!(
                                "I don't know the name '{n}'; for per {n} write /1{n}, or put /{n} straight after a number, as in 3/{n}"
                            ))
                        }
                        None => self.eval(b, env)?,
                    },
                    _ => self.eval(b, env)?,
                };
                if let Some(r) = paint::join(op, &a, &b) {
                    r.or_else(fail)?
                } else if matches!(*op, "and" | "or") {
                    edit_steps::logic(op, a, b).or_else(fail)?
                } else {
                    if let ("-", Val::Shape(a), Val::Shape(b)) = (*op, &a, &b) {
                        self.meets(true, a, b, x.line);
                    }
                    self.marked(binary(op, a, b).or_else(fail)?, x.line)
                }
            }
            Kind::Named(name, _) => return fail(format!("'{name}:' only works between the brackets of a call")),
            Kind::Call(name, args) => {
                if let Some(done) = self.scoped(name, args, env) {
                    return done.map_err(fail_at);
                }
                if name == "change" {
                    return self.change(args, env).map_err(|e| at_line(x.line, e));
                }
                // The stock library also has coat(shape, color). It has no
                // three-argument form. A script's own definition still wins.
                if name == "coat" && self.files[self.here].fns.get(name).is_none_or(|(home, f)| {
                    self.files[*home].dir().is_none() && args.len() > f.args.len()
                }) {
                    return self.coat(args, env).map_err(|e| at_line(x.line, e));
                }
                let (mut v, mut named) = (Vec::with_capacity(args.len()), Vec::new());
                for a in args {
                    match &a.kind {
                        Kind::Named(n, a) => named.push((n.as_str(), self.eval(a, env)?)),
                        _ if !named.is_empty() => return fail("values without a name come first".into()),
                        _ => v.push(self.eval(a, env)?),
                    }
                }
                let made = if let Some((home, f)) = self.files[self.here].fns.get(name).cloned() {
                    if self.depth > 200 {
                        return fail(format!("{name} never stops calling itself"));
                    }
                    self.depth += 1;
                    let r = self.call(name, home, &f, v, named, x.line);
                    self.depth -= 1;
                    r?
                } else if let Some((home, w)) = self.files[self.here].bends.get(name).cloned() {
                    let v = names::fill_bend(name, &w.args, v, named).map_err(|e| at_line(x.line, e))?;
                    self.enter(x.line);
                    let back = std::mem::replace(&mut self.here, home);
                    let r = self.bend(name, &w, v);
                    self.here = back;
                    r.or_else(fail)?
                } else if sim::NAMES.contains(&name.as_str()) && !named.is_empty() {
                    return fail(format!("{name} takes its values in order, without names"));
                } else if paint::is_word(name) {
                    self.mask_word(name, v, named).or_else(fail)?
                } else if name == "worn" {
                    self.worn(v, named).or_else(fail)?
                } else if let Some(r) = paint::not(&v).filter(|_| name == "not") {
                    r.or_else(fail)?
                } else {
                    let v = if name == "weight_mirror" { v } else { lists::spread(name, v) };
                    let early = if named.is_empty() { lists::math(name, &v) } else { None };
                    if let Some(done) = early {
                        done.or_else(fail)?
                    } else if let Some(r) = self.edit_step(name, &v, &named, x.line) {
                        r.or_else(fail)?
                    } else if matches!(name.as_str(), "prism" | "hull" | "lathe" | "tube") {
                        let extra = match name.as_str() {
                            "lathe" => names::take_sweep(&mut named).map_err(fail_at)?,
                            "tube" => names::take_end(&mut named).map_err(fail_at)?,
                            _ => None,
                        };
                        let v = names::fill(name, v, named).map_err(fail_at)?;
                        self.line = x.line;
                        let detail = if name == "lathe" { None } else { self.curve() };
                        let mut notes = Vec::new();
                        let r = from_points(name, v, detail, extra, &mut notes);
                        notes.into_iter().for_each(|n| self.note(n));
                        r.or_else(fail)?
                    } else if names::is_new(name) {
                        let v = names::fill(name, v, named).map_err(fail_at)?;
                        self.line = x.line;
                        self.extra(name, v).or_else(fail)?
                    } else {
                        let v = names::fill(name, v, named).map_err(fail_at)?;
                        self.line = x.line;
                        if name == "import" {
                            return self.import_shape(&v).or_else(fail);
                        }
                        self.builtin(name, v).or_else(fail)?
                    }
                };
                self.marked(made, x.line)
            }
        })
    }

    fn bend(&mut self, name: &str, w: &parse::Def, v: Vec<Val>) -> Res<Val> {
        if v.len() > w.args.len() + 1 {
            let (want, got) = (w.args.len(), v.len().saturating_sub(1));
            return Err(format!("{name} takes {want} values, got {got}"));
        }
        if self.in_warp {
            return Err("a warp can't be used inside a warp".into());
        }
        let mut v = v.into_iter();
        let Some(Val::Shape(s)) = v.next() else {
            return Err(format!("{name} bends a shape; use it after |>"));
        };
        let mut env = Env::new();
        for (arg, default) in w.args.iter().zip(&w.defaults) {
            let value = match v.next().unwrap_or(Val::Unset) {
                Val::Unset => {
                    let Some(expr) = default else {
                        return Err(format!("{name} needs '{arg}'"));
                    };
                    // Defaults can call other functions or even this warp.
                    if self.depth > 200 {
                        return Err(format!("{name} never stops calling itself"));
                    }
                    self.depth += 1;
                    let result = self.eval(expr, &mut env);
                    self.depth -= 1;
                    result?
                }
                value => value,
            };
            env.push((arg.clone(), value));
        }
        for c in ["x", "y", "z"] {
            env.push((c.into(), Val::Formula(c.into(), LENGTH)));
        }
        self.in_warp = true;
        let r = self.eval(&w.body, &mut env);
        self.in_warp = false;
        let Val::Point([x, y, z]) = r? else {
            return Err(format!("{name} must end in [x, y, z]"));
        };
        let limit = reze_geom::formula::MAX_LEN;
        if let Some(long) = [&x, &y, &z].into_iter().map(String::len).find(|n| *n > limit) {
            return Err(format!("warp {name}: the formula is {long} letters long, the limit is {limit}; each use of a fn or let writes it out again, so use it fewer times or split the bend into two warps"));
        }
        let mut op = json!({"op": "formula_warp", "x": x, "y": y, "z": z, "crease_deg": CREASE_DEG});
        self.fit_bend(&mut op);
        let bent = |p: &Piece| {
            p.wrapped(name, Some(Bounds::EVERYWHERE), |inner| {
                let mut op = op.clone();
                op["inner"] = inner;
                op
            }).map(Piece::bent)
        };
        Ok(Val::Shape(s.iter().map(bent).collect::<Res<Vec<_>>>()?.into()))
    }

    /// Solids of one look that lie against each other, face to face, become one. A shape keeps its
    /// solids apart; a step that works on edges would treat the outline of a face two of them share
    /// as edges of both. Solids that touch along an edge only, or run into each other, stay as they are.
    fn fused(&mut self, s: &Shape) -> Shape {
        let plain = |p: &Piece| {
            let moves = p.anim.is_some() || p.rig.is_some() || p.imported_rig.is_some();
            !(p.open || p.thin || moves || p.extra.is_some() || p.tags.is_some() || p.finish.bake.is_some())
        };
        let alike = |a: &Piece, b: &Piece| {
            plain(a) && plain(b) && a.material == b.material && a.names == b.names && a.frames == b.frames && a.finish == b.finish
        };
        let boxes: Vec<Bounds> = s.iter().map(Piece::bounds).collect();
        let mut order: Vec<usize> = (0..s.len()).collect();
        order.sort_by(|&a, &b| boxes[a].lo[0].total_cmp(&boxes[b].lo[0]));
        let mut pairs = Vec::new();
        for (k, &i) in order.iter().enumerate() {
            let beside = order[k + 1..].iter().take_while(|&&j| boxes[j].lo[0] <= boxes[i].hi[0] + 1e-6);
            pairs.extend(beside.filter(|&&j| boxes[i].meets(&boxes[j]) && alike(&s[i], &s[j])).map(|&j| (i.min(j), i.max(j))));
        }
        if pairs.is_empty() {
            return s.clone();
        }
        pairs.sort_unstable();
        // built now and used again by the build, which sees recipes without the line marks
        let bare = |mut recipe: Value| {
            crate::places::strip(&mut recipe);
            recipe
        };
        // copies of one solid are built once
        let used: std::collections::BTreeSet<usize> = pairs.iter().flat_map(|p| [p.0, p.1]).collect();
        let mut cores: Vec<Value> = Vec::new();
        let mut at: HashMap<*const Value, usize> = HashMap::new();
        for &i in &used {
            at.entry(Rc::as_ptr(&s[i].core)).or_insert_with(|| {
                cores.push(bare((*s[i].core).clone()));
                cores.len() - 1
            });
        }
        // all at once on all cores; a solid that can't be built is left for the build to report
        let _ = self.ask.known.meshes(&cores.iter().collect::<Vec<_>>());
        let built: Vec<_> = cores.iter().map(|c| self.ask.known.meshes(&[c]).ok().and_then(|mut m| m.pop())).collect();
        let meshes: HashMap<usize, reze_types::MeshData> = used
            .iter()
            .filter_map(|&i| Some((i, stood(built[at[&Rc::as_ptr(&s[i].core)]].as_ref()?, &s[i].place))))
            .collect();
        // the first solid of the group each one is in
        let mut group: Vec<usize> = (0..s.len()).collect();
        for (i, j) in pairs {
            let (a, b) = (group[i], group[j]);
            let (Some(x), Some(y)) = (meshes.get(&i), meshes.get(&j)) else { continue };
            if a != b && reze_geom::csg::face_to_face(x, y) {
                group.iter_mut().filter(|g| **g == a.max(b)).for_each(|g| *g = a.min(b));
            }
        }
        let mut out = Vec::new();
        for (i, p) in s.iter().enumerate().filter(|(i, _)| group[*i] == *i) {
            let of: Vec<&Piece> = (i..s.len()).filter(|&j| group[j] == i).map(|j| &s[j]).collect();
            if of.len() == 1 {
                out.push(p.clone());
                continue;
            }
            // joined in pairs, as a recipe can only be nested so deep
            let mut parts: Vec<Value> = of.iter().map(|p| p.recipe()).collect();
            while parts.len() > 1 {
                let mut rest = parts.into_iter();
                let mut next = Vec::new();
                while let Some(a) = rest.next() {
                    next.push(match rest.next() {
                        Some(b) => json!({"op": "boolean", "kind": "union", "lhs": a, "rhs": b}),
                        None => a,
                    });
                }
                parts = next;
            }
            let whole = parts.remove(0);
            if self.ask.known.meshes(&[&bare(whole.clone())]).is_err() {
                out.extend(of.into_iter().cloned());
                continue;
            }
            let boxes: Vec<Bounds> = of.iter().map(|p| p.bounds()).collect();
            let size = Bounds {
                lo: [0, 1, 2].map(|k| boxes.iter().map(|b| b.lo[k]).fold(f64::INFINITY, f64::min)),
                hi: [0, 1, 2].map(|k| boxes.iter().map(|b| b.hi[k]).fold(f64::NEG_INFINITY, f64::max)),
            };
            out.push(Piece { core: whole.into(), place: IDENTITY, size, ..p.clone() });
        }
        out.into()
    }

    fn look(&mut self, mut look: Look) -> usize {
        // The readable image ID uses only the filename. Separate folders
        // can have their own label.png, even when the files start identical.
        if look.texture.as_ref().is_some_and(|t| t["recipe"]["name"] == "image")
            && self.looks.iter().any(|l| l.id == look.id && *l != look)
        {
            let stem = look.id.clone();
            let used: HashMap<_, _> = self.looks.iter().filter(|l| l.id.starts_with(&stem))
                .map(|l| (l.id.as_str(), l)).collect();
            for n in 2.. {
                look.id = format!("{stem}_{n}");
                if used.get(look.id.as_str()).is_none_or(|l| **l == look) {
                    break;
                }
            }
        }
        if let Some(i) = self.looks.iter().position(|l| *l == look) {
            return i;
        }
        self.looks.push(look);
        self.looks.len() - 1
    }

    fn builtin(&mut self, name: &str, v: Vec<Val>) -> Res<Val> {
        let v = match surfaces::call(name, v) {
            Ok(made) => return made,
            Err(v) => v,
        };
        if let Some(done) = motion::call(name, &v) {
            return done;
        }
        if name == "still" {
            // the shape alone, without the joints and clips of the file it came from
            let [Val::Shape(s)] = &v[..] else { return Err("write it as still(shape)".into()) };
            if s.iter().any(|p| p.imported_rig.is_some() && p.core["op"].is_null()) {
                return Err("still: that file has clips but no shape".into());
            }
            return Ok(Val::Shape(s.iter().map(|p| Piece { rig: None, imported_rig: None, ..p.clone() }).collect::<Vec<_>>().into()));
        }
        if name == "model" {
            return self.model_shape(&v);
        }
        if let Some(Val::Shape(s)) = v.first() {
            if s.iter().any(Piece::is_model) {
                if name == "scatter" {
                    return self.scatter_models(&s.clone(), &v[1..]);
                }
                if LOOK_WORDS.contains(&name) {
                    return Err(format!("{name}: {WHOLE}"));
                }
            }
        }
        if let Some(r) = self.organic(name, &v) {
            return r;
        }
        if let Some(r) = creature::weight_call(name, &v) {
            return r;
        }
        if let Some(r) = creature::face_call(name, &v) {
            return r;
        }
        if let Some(r) = steps::call(name, &v) {
            return r;
        }
        if sim::NAMES.contains(&name) {
            let mut notes = Vec::new();
            let r = sim::call(name, v, &mut notes);
            notes.into_iter().for_each(|n| self.note(n));
            return r;
        }
        if plant::NAMES.contains(&name) {
            return plant::call(self, name, v);
        }
        if props::NAMES.contains(&name) {
            return props::call(self, name, v);
        }
        if eval_arch::NAMES.contains(&name) {
            return eval_arch::call(self, name, v);
        }
        if eval_svg::NAMES.contains(&name) {
            return eval_svg::call(self, name, v);
        }
        if name == "fuse" {
            return self.fuse_call(v);
        }
        if eval_thread::NAMES.contains(&name) {
            return eval_thread::call(self, name, v);
        }
        // S shape, L length, A angle, N number, T text; lower case may be left out
        let kinds = match name {
            "box" => "LLLn",
            "cylinder" => "LLn",
            "cone" => "LLLn",
            "sphere" => "Ln",
            "torus" => "LLnn",
            "move" => "SLLL",
            "rotate_x" | "rotate_y" | "rotate_z" => "SA",
            "scale" => "SNnn",
            "paint" | "glass" | "lacquer" => "STnn",
            "powder_coat" | "enamel_paint" => "STn",
            "gauge_dial" => "Lntnt",
            "warning_placard" => "LLtttt",
            "decal_plate" => "LLttt",
            "glow" => "STn",
            "neon" => "STn",
            "dark_glass" | "clear_glass" => "St",
            "weathered" => "Sn",
            "grain" => "STL",
            "finish" => "STtnn",
            "wear" | "dirt" | "grime" | "dust" | "rust" | "wet" => "Snt",
            "shade" => "Sn",
            "lake" | "river" | "puddle" => "SLt",
            "res" => "SN",
            "seamless" => "S",
            "text" => "STLttll",
            "decal" => "STLtll",
            "relief_sticker" => "TLLtntn",
            "text3d" => "TLL",
            "mirror" => "ST",
            "sin" | "cos" => "A",
            "sqrt" | "rand" => "N",
            "nothing" => "",
            "height_grid" => "TLll",
            "worm_thread" => "LLLN",
            "cut" | "common" => "SS",
            "bevel" => "SLn",
            "texture" | "texture_uv" => "STLtt",
            "tint_region" => "STLLLLLLl",
            "tint_height" => "STTLL",
            "tint_hollow" => "STnl",
            "bake_from" => "SSl",
            "scan" => "STtn",
            _ => return Err(format!("I don't know how to '{name}'")),
        };
        // a named material without a length repeats at its usual size
        let mut v = v;
        if let ("texture", [Val::Shape(_), Val::Text(kind), rest @ ..]) = (name, &v[..]) {
            // checker and image have none; a kind nobody knows is told below, by its name
            let tile = if matches!(kind.as_str(), "checker" | "image") { None } else { crate::looks::usual_repeat(kind).or(Some(1.0)) };
            if rest.is_empty() && tile.is_none() {
                return Err(format!("texture: \"{kind}\" needs the length of one repeat, such as 20cm"));
            }
            if let (None | Some(Val::Text(_) | Val::Unset), Some(tile)) = (rest.first(), tile) {
                let left_out = matches!(rest.first(), Some(Val::Unset));
                v.splice(2..2 + usize::from(left_out), [Val::Num(tile, LENGTH)]);
            }
        }
        if let ("sin" | "cos" | "sqrt", [Val::Formula(f, d)]) = (name, &v[..]) {
            let half = (d.0 / 2, d.1 / 2);
            return match name {
                "sqrt" if d.0 % 2 == 0 && d.1 % 2 == 0 => {
                    Ok(Val::Formula(format!("sqrt({f})"), half))
                }
                "sin" | "cos" if *d == ANGLE => Ok(Val::Formula(format!("{name}({f})"), PLAIN)),
                _ => Err(format!("{name} doesn't work on {} here", dim_name(*d))),
            };
        }
        // left out side counts follow `detail`
        let curved = matches!(name, "cylinder" | "cone" | "sphere" | "torus" | "bevel");
        let fine = if curved && v.len() < kinds.len() { self.curve() } else { None };
        let need = kinds.chars().filter(|c| c.is_uppercase()).count() - usize::from(name == "texture");
        if v.len() < need || v.len() > kinds.len() {
            let upto = if need < kinds.len() {
                format!(" to {}", kinds.len())
            } else {
                String::new()
            };
            return Err(format!("{name} takes {need}{upto} values, got {}", v.len()));
        }
        let (mut shapes, mut n, mut texts) = (Vec::new(), Vec::new(), Vec::new());
        for (i, (k, v)) in kinds.chars().zip(v).enumerate() {
            let want = match k.to_ascii_uppercase() {
                'L' => LENGTH,
                'A' => ANGLE,
                _ => PLAIN,
            };
            match (k.to_ascii_uppercase(), v) {
                ('S', Val::Shape(s)) => shapes.push(s),
                ('T', Val::Text(s)) => texts.push(s),
                // a tint left out before a named relief
                ('T', Val::Unset) if name == "scan" => texts.push(String::new()),
                ('L' | 'A' | 'N', Val::Num(x, d)) if d == want || (x == 0.0 && d == PLAIN) => {
                    n.push(x)
                }
                (k, v) => {
                    let what = match k {
                        'S' => "a shape".into(),
                        'T' => "text in quotes".into(),
                        _ => dim_name(want),
                    };
                    let got = match v {
                        Val::Num(_, d) => format!(", not {}", dim_name(d)),
                        _ => String::new(),
                    };
                    return Err(format!("{name}: value {} should be {what}{got}", i + 1));
                }
            }
        }
        let opt = |i: usize, d: f64| n.get(i).copied().unwrap_or(d);
        let count = |i: usize, d: f64| opt(i, d).clamp(1.0, 4096.0) as u32;
        let sides = |i: usize, r: f64, usual: f64| match (n.get(i), fine) {
            (None, Some(d)) => fineness::sides(r, d),
            _ => count(i, usual),
        };
        let place = |m: Mat| {
            let moved: Vec<Piece> = shapes[0].iter().map(|p| p.moved(&m)).collect();
            Ok(Val::Shape(moved.into()))
        };
        let positive = |k: usize| {
            if n[..k].iter().all(|x| *x > 0.0) {
                Ok(())
            } else {
                Err(format!("{name}: sizes must be more than zero"))
            }
        };
        // a picture that is not where reze runs may lie beside the script
        let at = match name {
            "decal" => 0,
            "texture" | "texture_uv" if texts[0] == "image" => 1,
            _ => usize::MAX,
        };
        if let (Some(dir), Some(t)) = (self.files[self.here].dir(), texts.get_mut(at)) {
            let near = dir.join(&*t);
            if !Path::new(&*t).is_file() && near.is_file() {
                *t = near.to_string_lossy().replace('\\', "/");
            }
        }
        match name {
            "worm_thread" => worm_thread::call(n[0], n[1], n[2], n[3]),
            "height_grid" => {
                let dir = self.files[self.here].dir().ok_or("height_grid: built-in parts can't read files")?;
                let mut notes = Vec::new();
                let out = heights::call(dir, &texts[0], &n, &mut notes);
                notes.into_iter().for_each(|t| self.note(t));
                out
            }
            "box" => {
                positive(3)?;
                let s = count(3, 1.0);
                let half = [n[0] / 2.0, n[1] / 2.0, n[2] / 2.0];
                solid(
                    json!({"op": "box", "w": neat(n[0]), "h": neat(n[1]), "d": neat(n[2]), "segs": [s, s, s]}),
                    half.map(|x| -x),
                    half,
                )
            }
            "cylinder" | "cone" => {
                let (r1, r2, h, sides) = if name == "cone" {
                    (n[0], n[1], n[2], sides(3, n[0].max(n[1]), 32.0))
                } else {
                    (n[0], n[0], n[1], sides(2, n[0], 32.0))
                };
                if r1 < 0.0 || r2 < 0.0 || r1.max(r2) <= 0.0 || h <= 0.0 {
                    return Err(format!("{name}: sizes must be more than zero"));
                }
                let r = r1.max(r2);
                let core = if name == "cone" {
                    json!({"op": "cone", "r1": neat(r1), "r2": neat(r2), "h": neat(h), "segs": sides})
                } else {
                    json!({"op": "cylinder", "r": neat(r1), "h": neat(h), "segs": sides})
                };
                // the engine centers these; scripts stand them on y = 0
                let p = Piece::new(core, [-r, -h / 2.0, -r], [r, h / 2.0, r]);
                let mut up = IDENTITY;
                up[7] = h / 2.0;
                Ok(Val::Shape(vec![p.moved(&up)].into()))
            }
            "sphere" => {
                positive(1)?;
                solid(
                    json!({"op": "sphere", "r": neat(n[0]), "segs": sides(1, n[0], 32.0)}),
                    [-n[0]; 3],
                    [n[0]; 3],
                )
            }
            "torus" => {
                positive(2)?;
                let o = n[0] + n[1];
                solid(
                    json!({"op": "torus", "major_r": neat(n[0]), "minor_r": neat(n[1]), "maj_segs": sides(2, o, 48.0), "min_segs": sides(3, n[1], 12.0)}),
                    [-o, -n[1], -o],
                    [o, n[1], o],
                )
            }
            "move" => place([1., 0., 0., n[0], 0., 1., 0., n[1], 0., 0., 1., n[2]]),
            "scale" => {
                let (y, z) = (opt(1, n[0]), opt(2, n[0]));
                if [n[0], y, z].iter().any(|s| s.abs() < 1e-9) {
                    return Err("scale: a size can't be zero".into());
                }
                place([n[0], 0., 0., 0., 0., y, 0., 0., 0., 0., z, 0.])
            }
            "rotate_x" => {
                let (s, c) = n[0].sin_cos();
                place([1., 0., 0., 0., 0., c, -s, 0., 0., s, c, 0.])
            }
            "rotate_y" => {
                let (s, c) = n[0].sin_cos();
                place([c, 0., s, 0., 0., 1., 0., 0., -s, 0., c, 0.])
            }
            "rotate_z" => {
                let (s, c) = n[0].sin_cos();
                place([c, -s, 0., 0., s, c, 0., 0., 0., 0., 1., 0.])
            }
            "mirror" => {
                let mut m = IDENTITY;
                let axis = match texts[0].as_str() {
                    "x" => 0,
                    "y" => 1,
                    "z" => 2,
                    _ => return Err("mirror needs \"x\", \"y\" or \"z\"".into()),
                };
                m[axis * 5] = -1.0;
                // a part in the middle gets a copy in its own place: twice the triangles, and it flickers
                let middle = shapes[0].iter().filter(|p| {
                    let b = p.bounds();
                    let (lo, hi) = (b.lo[axis], b.hi[axis]);
                    lo < hi && lo.is_finite() && hi.is_finite() && (lo + hi).abs() <= 1e-6 * (hi - lo)
                }).count();
                if middle > 0 {
                    self.note(format!(
                        "mirror: {middle} of {} pieces already sit centered on {} = 0, so their copies land on top of them. Mirror only what stands to one side",
                        shapes[0].len(), texts[0]
                    ));
                }
                let mut both = shapes[0].to_vec();
                both.extend(shapes[0].iter().map(|p| p.moved(&m)));
                Ok(Val::Shape(both.into()))
            }
            "cut" => {
                self.meets(true, &shapes[0], &shapes[1], self.line);
                Ok(Val::Shape(cut(&shapes[0], &shapes[1])?))
            }
            "common" => {
                self.meets(false, &shapes[0], &shapes[1], self.line);
                let mut out = Vec::new();
                for a in shapes[0].iter() {
                    // solids that only touch share no volume and give nothing
                    for b in shapes[1].iter().filter(|b| a.bounds().shares(&b.bounds())) {
                        let rhs = b.recipe();
                        out.push(a.wrapped(name, None, |lhs| {
                            json!({"op": "boolean", "kind": "intersection", "lhs": lhs, "rhs": rhs})
                        })?);
                    }
                }
                Ok(Val::Shape(out.into()))
            }
            "bevel" => {
                let steps = match (n.get(1), fine) {
                    (None, Some(d)) if n[0] > 0.0 => fineness::steps(n[0], d),
                    _ => opt(1, 3.0),
                };
                if n[0] < 0.0 {
                    return Err("bevel: the size can't be negative".into());
                }
                let most = reze_geom::bevel::MAX_STEPS;
                if !(1.0..=most as f64).contains(&steps) || steps.fract() != 0.0 {
                    return Err(format!("bevel: steps must be a whole number from 1 to {most}, not {steps}"));
                }
                if n[0] == 0.0 {
                    return Ok(Val::Shape(shapes[0].clone()));
                }
                let rounded = |p: &Piece| {
                    p.wrapped(name, None, |inner| {
                        json!({"op": "bevel", "width": neat(n[0]), "segments": steps as u32, "angle_threshold_deg": 30.0, "inner": inner})
                    })
                };
                Ok(Val::Shape(self.fused(&shapes[0]).iter().map(rounded).collect::<Res<Vec<_>>>()?.into()))
            }
            "paint" | "glass" | "lacquer" | "glow" => {
                let look = plain_look(name, &texts[0], &n)?;
                let look = self.look(look);
                Ok(Val::Shape(painted(&shapes[0], look)))
            }
            "powder_coat" | "enamel_paint" => {
                let (mut look, repeat) = crate::looks::paint_preset(name, &texts[0], n.first().copied())?;
                let tile = crate::looks::fit(&mut look, repeat, &shapes[0]);
                let look = self.look(look);
                let per_meter = neat(1.0 / tile);
                let mapped: Vec<Piece> = shapes[0]
                    .iter()
                    .map(|p| {
                        p.wrapped(name, None, |inner| {
                            json!({"op": "project_uv", "mode": "box_upright", "scale": per_meter, "inner": inner})
                        })
                    })
                    .collect::<Res<_>>()?;
                Ok(Val::Shape(painted(&mapped, look)))
            }
            "gauge_dial" => {
                positive(1)?;
                let val = opt(1, 0.65).clamp(0.0, 1.0);
                let unit = texts.first().map_or("kPa", String::as_str);
                let max_val = opt(2, 100.0).max(1.0);
                let label = texts.get(1).map_or("PRESSURE", String::as_str);
                let params = format!("{val:.4}|{unit}|{max_val:.2}|{label}");
                Ok(Val::Shape(crate::looks::decal_piece(
                    &mut self.looks,
                    "decal_gauge",
                    n[0],
                    n[0],
                    params,
                    vec![],
                )?))
            }
            "warning_placard" => {
                positive(2)?;
                let title = texts.first().map_or("CAUTION", String::as_str);
                let subtitle = texts.get(1).map_or("HIGH VOLTAGE", String::as_str);
                let mut colors = Vec::new();
                if let Some(bg) = texts.get(2) {
                    colors.push(color(bg, false).map_err(|e| format!("warning_placard: {e}"))?);
                }
                if let Some(fg) = texts.get(3) {
                    if colors.is_empty() {
                        colors.push([0.95, 0.77, 0.10]);
                    }
                    colors.push(color(fg, false).map_err(|e| format!("warning_placard: {e}"))?);
                }
                let params = format!("{title}|{subtitle}");
                Ok(Val::Shape(crate::looks::decal_piece(
                    &mut self.looks,
                    "decal_warning",
                    n[0],
                    n[1],
                    params,
                    colors,
                )?))
            }
            "decal_plate" => {
                positive(2)?;
                let text = texts.first().map_or("MAIN PANEL", String::as_str);
                let mut colors = Vec::new();
                if let Some(bg) = texts.get(1) {
                    colors.push(color(bg, false).map_err(|e| format!("decal_plate: {e}"))?);
                }
                if let Some(fg) = texts.get(2) {
                    if colors.is_empty() {
                        colors.push([0.13, 0.17, 0.21]);
                    }
                    colors.push(color(fg, false).map_err(|e| format!("decal_plate: {e}"))?);
                }
                Ok(Val::Shape(crate::looks::decal_piece(
                    &mut self.looks,
                    "decal_plate",
                    n[0],
                    n[1],
                    text.to_string(),
                    colors,
                )?))
            }
            "finish" => {
                let (under, relief, length) = crate::looks::finish(&texts[0], texts.get(1).map(String::as_str), &n)?;
                let look = crate::looks::grain(&under, relief, length)?;
                let look = self.look(look);
                let per_meter = neat(1.0 / length);
                let wrap = |p: &Piece| p.wrapped(name, None, |inner| json!({"op": "project_uv", "mode": "box_upright", "scale": per_meter, "inner": inner}));
                let mapped: Vec<Piece> = shapes[0].iter().map(wrap).collect::<Res<_>>()?;
                Ok(Val::Shape(painted(&mapped, look)))
            }
            "grain" => {
                positive(1)?;
                let mut out = Vec::new();
                for p in shapes[0].iter() {
                    let Some(old) = p.material else {
                        return Err("grain: paint the shape first".into());
                    };
                    let look = crate::looks::grain(&self.looks[old], &texts[0], n[0])?;
                    let look = self.look(look);
                    let per_meter = neat(1.0 / n[0]);
                    let mapped = p.wrapped(name, None, |inner| {
                        json!({"op": "project_uv", "mode": "box_upright", "scale": per_meter, "inner": inner})
                    })?;
                    out.extend(painted(&[mapped], look).iter().cloned());
                }
                Ok(Val::Shape(out.into()))
            }
            "res" => Ok(Val::Shape(crate::looks::res(&mut self.looks, &shapes[0], n[0])?)),
            "seamless" => Ok(Val::Shape(crate::looks::add_finish(&mut self.looks, &shapes[0], name, None, None)?)),
            "dark_glass" => {
                let look = plain_look("lacquer", texts.first().map_or("#1b2a33", String::as_str), &[0.04, 0.7])?;
                let look = self.look(look);
                Ok(Val::Shape(painted(&shapes[0], look)))
            }
            // light goes through it and it still shines, which a see-through paint does not
            "clear_glass" => {
                let look = [vec![Val::Shape(shapes[0].clone()), Val::Text(name.into()), Val::Num(1.0, LENGTH)], texts.into_iter().map(Val::Text).collect()];
                self.builtin("texture", look.concat())
            }
            "weathered" => Ok(Val::Shape(crate::looks::weathered(&mut self.looks, &shapes[0], opt(0, 0.4))?)),
            "neon" => {
                let look = crate::looks::neon(&texts[0], opt(0, 4.0))?;
                let look = self.look(look);
                Ok(Val::Shape(painted(&shapes[0], look)))
            }
            "wear" | "dirt" | "grime" | "dust" | "rust" | "wet" | "shade" => Ok(Val::Shape(crate::looks::layer(
                &mut self.looks, &shapes[0], name, opt(0, 0.5), texts.first(),
            )?)),
            "lake" | "river" | "puddle" => Ok(Val::Shape(crate::looks::open_water(
                &mut self.looks, &shapes[0], name, opt(0, 1.5), texts.first(),
            )?)),
            "text" | "decal" => Ok(Val::Shape(crate::looks::mark(&mut self.looks, &shapes[0], name, &texts, &n)?)),
            "relief_sticker" => {
                positive(2)?;
                Ok(Val::Shape(crate::looks::relief_sticker_piece(
                    &mut self.looks,
                    &texts[0],
                    n[0],
                    n[1],
                    texts.get(1).map(String::as_str),
                    opt(2, 2.2),
                    texts.get(2).map(String::as_str),
                    n.get(3).copied(),
                )?))
            }
            "text3d" => Ok(Val::Shape(crate::looks::solid_text(&texts[0], n[0], n[1])?)),
            "scan" => {
                let folder = self.files[self.here].dir();
                let (mut look, tile) = crate::scans::scan_look(&texts, n.first().copied(), folder)?;
                // scripts in two folders can each have a surface of this name
                let path = |l: &Look| l.texture.as_ref().and_then(|t| t["recipe"]["path"].as_str().map(str::to_string));
                let own = look.id.clone();
                let mut k = 2;
                while self.looks.iter().any(|l| l.id == look.id && path(l).is_some_and(|p| Some(p) != path(&look))) {
                    look.id = format!("{own}_{k}");
                    k += 1;
                }
                let look = self.look(look);
                let per_meter = neat(1.0 / tile);
                let mapped: Vec<Piece> = shapes[0]
                    .iter()
                    .map(|p| {
                        p.wrapped(name, None, |inner| {
                            json!({"op": "project_uv", "mode": "box_upright", "scale": per_meter, "inner": inner})
                        })
                    })
                    .collect::<Res<_>>()?;
                Ok(Val::Shape(painted(&mapped, look)))
            }
            "texture" | "texture_uv" => {
                positive(1)?;
                let mut look = textured_look(&texts)?;
                if name == "texture_uv" {
                    crate::looks::fit_uv(&mut look, n[0]);
                    let look = self.look(look);
                    return Ok(Val::Shape(painted(&shapes[0], look)));
                }
                let tile = crate::looks::fit(&mut look, n[0], &shapes[0]);
                let look = self.look(look);
                let per_meter = neat(1.0 / tile);
                // checker has no right way up, so it keeps the plain projection
                let mode = if texts[0] == "checker" { "box" } else { "box_upright" };
                let mapped: Vec<Piece> = shapes[0]
                    .iter()
                    .map(|p| {
                        p.wrapped(name, None, |inner| {
                            json!({"op": "project_uv", "mode": mode, "scale": per_meter, "inner": inner})
                        })
                    })
                    .collect::<Res<_>>()?;
                Ok(Val::Shape(painted(&mapped, look)))
            }
            "tint_region" | "tint_height" | "tint_hollow" => {
                let linear = |i: usize| color(&texts[i], true).map_err(|e| format!("{name}: {e}"));
                let tint = match name {
                    "tint_region" => json!({"kind": "region", "color": linear(0)?, "lo": [n[0].min(n[3]), n[1].min(n[4]), n[2].min(n[5])],
                        "hi": [n[0].max(n[3]), n[1].max(n[4]), n[2].max(n[5])], "soft": opt(6, 0.0)}),
                    "tint_height" => json!({"kind": "height", "bottom": linear(0)?, "top": linear(1)?, "y0": n[0], "y1": n[1]}),
                    _ => json!({"kind": "hollow", "color": linear(0)?, "strength": opt(0, 1.0), "reach": opt(1, 0.3)}),
                };
                let tinted = shapes[0].iter().map(|p| {
                    let mut p = p.clone();
                    p.finish.tints.push(tint.clone());
                    p
                });
                Ok(Val::Shape(tinted.collect::<Vec<_>>().into()))
            }
            "bake_from" => {
                let id = self.bakes.len();
                self.bakes.push((shapes[1].to_vec(), opt(0, 0.0)));
                let low = shapes[0].iter().map(|p| {
                    let mut p = p.clone();
                    p.finish.bake = Some((id, IDENTITY));
                    p
                });
                Ok(Val::Shape(low.collect::<Vec<_>>().into()))
            }
            "sin" => Ok(Val::Num(n[0].sin(), PLAIN)),
            "cos" => Ok(Val::Num(n[0].cos(), PLAIN)),
            "sqrt" if n[0] < 0.0 => Err("sqrt: the number can't be negative".into()),
            "sqrt" => Ok(Val::Num(n[0].sqrt(), PLAIN)),
            "rand" => Ok(Val::Num(random_unit(n[0].to_bits()), PLAIN)),
            _ => Ok(Val::Shape(Vec::new().into())),
        }
    }
}

/// SplitMix64 maps a seed to a repeatable number in [0, 1).
fn random_unit(seed: u64) -> f64 {
    let mut h = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((h ^ (h >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

fn solid(core: Value, lo: [f64; 3], hi: [f64; 3]) -> Res<Val> {
    Ok(Val::Shape(vec![Piece::new(core, lo, hi)].into()))
}

/// A sharp-edged prism from a flat outline.
pub(crate) fn extrude(outline: &[[f32; 2]], depth: f64) -> Res<Shape> {
    let mut v = vec![Val::Num(depth, LENGTH), Val::Num(0.0, LENGTH)];
    for p in outline {
        v.extend([p[0] as f64, p[1] as f64, 0.0].map(|x| Val::Num(neat(x), LENGTH)));
    }
    match from_points("prism", v, None, None, &mut Vec::new())? {
        Val::Shape(s) => Ok(s),
        _ => Err("text3d: not a shape".into()),
    }
}

pub(crate) fn painted(s: &[Piece], look: usize) -> Shape {
    let one = |p: &Piece| Piece {
        material: Some(look),
        tags: None,
        ..p.clone()
    };
    s.iter().map(one).collect::<Vec<_>>().into()
}

/// Cuts every solid of `a` by the solids of `b` that reach it. Cutters that stay clear of each
/// other go into one cut, so ten holes cost about as much as one.
pub(crate) fn cut(a: &[Piece], b: &[Piece]) -> Res<Shape> {
    let cutters: Vec<(Bounds, &Piece)> = b.iter().map(|p| (p.bounds(), p)).collect();
    let one = |p: &Piece| {
        let mine = p.bounds();
        let mut groups: Vec<Vec<(Bounds, &Piece)>> = Vec::new();
        for c in cutters.iter().filter(|c| c.0.meets(&mine)) {
            match groups.iter_mut().find(|g| g.iter().all(|o| !o.0.meets(&c.0))) {
                Some(g) => g.push(*c),
                None => groups.push(vec![*c]),
            }
        }
        if groups.is_empty() {
            return Ok(p.clone());
        }
        p.wrapped("cut", None, |mut lhs| {
            for g in groups {
                let mut ops: Vec<Value> = g.iter().map(|c| c.1.recipe()).collect();
                let rhs = if ops.len() == 1 {
                    ops.remove(0)
                } else {
                    json!({"op": "merge", "ops": ops})
                };
                lhs = json!({"op": "boolean", "kind": "difference", "lhs": lhs, "rhs": rhs});
            }
            shallow(lhs)
        })
    };
    Ok(a.iter().map(one).collect::<Res<Vec<_>>>()?.into())
}

/// Cuts in a row that are kept one inside the other. A recipe can only be nested so deep.
const NESTED_CUTS: usize = 24;

/// A long row of cuts, `((a - b) - c) - d ...`, as one cut by all of them joined in pairs.
fn shallow(mut cut: Value) -> Value {
    let is_cut = |v: &Value| v["op"] == "boolean" && v["kind"] == "difference";
    let row = std::iter::successors(Some(&cut), |v| Some(&v["lhs"])).take_while(|v| is_cut(v)).count();
    if row <= NESTED_CUTS {
        return cut;
    }
    let mut cutters = Vec::new();
    while is_cut(&cut) {
        cutters.push(cut["rhs"].take());
        cut = cut["lhs"].take();
    }
    // joined cutters of an earlier turn come apart again, or the tree grows with every turn
    let mut parts = Vec::with_capacity(cutters.len());
    while let Some(mut c) = cutters.pop() {
        if c["op"] == "boolean" && c["kind"] == "union" {
            cutters.extend([c["rhs"].take(), c["lhs"].take()]);
        } else {
            parts.push(c);
        }
    }
    let mut cutters = parts;
    while cutters.len() > 1 {
        let mut rest = cutters.into_iter();
        let mut pairs = Vec::new();
        while let Some(a) = rest.next() {
            pairs.push(match rest.next() {
                Some(b) => json!({"op": "boolean", "kind": "union", "lhs": a, "rhs": b}),
                None => a,
            });
        }
        cutters = pairs;
    }
    json!({"op": "boolean", "kind": "difference", "lhs": cut, "rhs": cutters.remove(0)})
}

fn binary(op: &str, a: Val, b: Val) -> Res<Val> {
    let differ = |d: Dim, e: Dim| {
        let hint = match (d, e) {
            ((2, 0), LENGTH) | (LENGTH, (2, 0)) => "; sqrt(area) is a length, and length*length an area",
            _ => "",
        };
        Err(format!("can't use '{op}' between {} and {}{hint}", dim_name(d), dim_name(e)))
    };
    let (up, down) = (
        |d: Dim, e: Dim| (d.0.saturating_add(e.0), d.1.saturating_add(e.1)),
        |d: Dim, e: Dim| (d.0.saturating_sub(e.0), d.1.saturating_sub(e.1)),
    );
    if let Some(r) = lists::joined(op, &a, &b) {
        return r;
    }
    if let Some(r) = place::spot_math(op, &a, &b) {
        return r;
    }
    match (a, b) {
        (Val::Blob(a), Val::Blob(b)) if op == "+" => Ok(Val::Blob(a.iter().chain(b.iter()).cloned().collect())),
        (Val::Shape(a), Val::Shape(b)) if op == "+" => {
            Ok(Val::Shape(a.iter().chain(b.iter()).cloned().collect::<Vec<_>>().into()))
        }
        (Val::Shape(a), Val::Shape(b)) if op == "-" => Ok(Val::Shape(cut(&a, &b)?)),
        (Val::Num(a, d), Val::Num(b, e)) => Ok(match op {
            "*" => Val::Num(a * b, up(d, e)),
            "/" if b == 0.0 => return Err("can't divide by zero".into()),
            "/" => Val::Num(a / b, down(d, e)),
            _ if d != e => return differ(d, e),
            "+" => Val::Num(a + b, d),
            "-" => Val::Num(a - b, d),
            "%" if b == 0.0 => return Err("can't divide by zero".into()),
            "%" => Val::Num(a.rem_euclid(b), d),
            "<" => Val::Bool(a < b),
            ">" => Val::Bool(a > b),
            "<=" => Val::Bool(a <= b),
            ">=" => Val::Bool(a >= b),
            _ => Val::Bool(a == b),
        }),
        (a, b) => {
            let text = |v: Val| match v {
                Val::Formula(f, d) => Some((f, d)),
                Val::Num(n, d) => Some((num_text(n), d)),
                _ => None,
            };
            let (Some((a, d)), Some((b, e))) = (text(a), text(b)) else {
                return Err(format!("'{op}' doesn't work on these"));
            };
            let dim = match op {
                "*" => up(d, e),
                "/" => down(d, e),
                "+" | "-" if d == e => d,
                "+" | "-" => return differ(d, e),
                _ => return Err(format!("'{op}' isn't available inside a warp")),
            };
            Ok(Val::Formula(format!("({a}{op}{b})"), dim))
        }
    }
}

/// Shapes that take a list of points. `extra` is the angle of a lathe or the end radius of a tube.
fn from_points(
    name: &str,
    v: Vec<Val>,
    detail: Option<f64>,
    extra: Option<f64>,
    notes: &mut Vec<String>,
) -> Res<Val> {
    let (step, head, least, usage) = match name {
        "lathe" => (2, 1, 2, "lathe needs (sides, then r, y for each of 2 or more points)"),
        "tube" => (3, 2, 2, "tube needs (radius, bend, then x, y, z for each of 2 or more points)"),
        _ => (
            3,
            2,
            3,
            "prism and hull need (depth, edge, then x, y, radius for each of 3 or more corners)",
        ),
    };
    if v.len() < head + step * least || !(v.len() - head).is_multiple_of(step) {
        return Err(usage.into());
    }
    let mut n = Vec::with_capacity(v.len());
    for (i, x) in v.into_iter().enumerate() {
        let want = if name == "lathe" && i == 0 { PLAIN } else { LENGTH };
        match x {
            Val::Num(x, d) if d == want || (x == 0.0 && d == PLAIN) => n.push(x),
            Val::Num(_, d) => {
                return Err(format!(
                    "{name}: value {} should be {}, not {}",
                    i + 1,
                    dim_name(want),
                    dim_name(d)
                ))
            }
            _ => return Err(format!("{name}: value {} should be {}", i + 1, dim_name(want))),
        }
    }
    let list = &n[head..];
    let reach = |k: usize| {
        let along = || list.iter().skip(k).step_by(step).copied();
        (along().fold(f64::MAX, f64::min), along().fold(f64::MIN, f64::max))
    };
    let (x, y) = (reach(0), reach(1));
    match name {
        "lathe" => {
            let mut p: Vec<[f64; 2]> = list.chunks(2).map(|c| [c[0], c[1]]).collect();
            if p.iter().any(|q| q[0] < 0.0) {
                return Err("lathe: a radius can't be negative".into());
            }
            // the engine wants the profile to run upward on the outside
            let turn: f64 = (0..p.len())
                .map(|i| {
                    let (a, b) = (p[i], p[(i + 1) % p.len()]);
                    a[0] * b[1] - b[0] * a[1]
                })
                .sum();
            let ring = p[0] == p[p.len() - 1];
            notes.extend(fineness::open_outline(&p));
            // an open profile is closed along the axis, not straight from end to end
            let axis = if ring { 0.0 } else { closing(p[p.len() - 1], p[0]) };
            if turn + axis < 0.0 {
                p.reverse();
            }
            let p: Vec<[f64; 2]> = p.iter().map(|q| q.map(neat)).collect();
            let r = x.1;
            let segs = (n[0] as u32).clamp(3, 4096);
            let mut lo = [-r, y.0, -r];
            let mut hi = [r, y.1, r];
            // Use the same near-full-turn tolerance as the mesh builder.
            let angle = if let Some(a) = extra.filter(|a| std::f64::consts::TAU - a >= 1e-5) {
                // A sector need not contain its axis. Test just the inner and outer
                // radius at each mesh column, including both flat cuts.
                let inner = if ring { x.0 } else { 0.0 };
                lo = [inner, y.0, 0.0];
                hi = [r, y.1, 0.0];
                for i in 1..=segs {
                    let (s, c) = (i as f64 / segs as f64 * a).sin_cos();
                    for radius in [inner, r] {
                        lo[0] = lo[0].min(radius * c);
                        hi[0] = hi[0].max(radius * c);
                        lo[2] = lo[2].min(-radius * s);
                        hi[2] = hi[2].max(-radius * s);
                    }
                }
                format!("{a} rad")
            } else {
                "360 deg".to_owned()
            };
            solid(json!({"op": "lathe", "profile": p, "angle": angle, "segs": segs, "cap_ends": true}), lo, hi)
        }
        "tube" => {
            let (start, bend) = (n[0], n[1]);
            let end = extra.unwrap_or(start);
            // the thicker end decides the room, the sides and the size
            let r = start.max(end);
            if start <= 0.0 {
                return Err("tube: the radius must be more than zero".into());
            }
            let mut c: Vec<[f64; 3]> = list.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
            if c.len() > 2 && bend <= r {
                return Err("tube: the bend must be larger than the radius; it is value 2, and 1.5 times the radius is a tight corner".into());
            }
            let last = c.len() - 1;
            let looped = last >= 3 && (0..3).all(|i| (c[0][i] - c[last][i]).abs() < 1e-6);
            if looped && end != start {
                return Err("tube: a closed tube has no end, so leave out end: or stop short of the first point".into());
            }
            // a loop that starts halfway along a side would leave the corners there half its length
            if looped && last > 3 && !fineness::tight_bends(&c, bend, true).is_empty() && fineness::straight(c[last - 1], c[0], c[1]) {
                let from_corner = [&c[1..last], &c[1..2]].concat();
                if fineness::tight_bends(&from_corner, bend, true).is_empty() {
                    c = from_corner;
                }
            }
            let last = c.len() - 1;
            if let Some(e) = fineness::short_leg(&c, r, bend, looped) {
                return Err(e);
            }
            let open = fineness::open_legs(&c, bend, looped);
            notes.extend(fineness::tight_bends(&c, bend, looped));
            let mut path = Vec::new();
            if looped {
                // the corner where the loop closes is rounded like the others
                round_corner(c[last - 1], c[0], c[1], bend, open[0], detail, &mut path);
            } else {
                path.push(c[0]);
            }
            for (w, open) in c.windows(3).zip(&open[1..]) {
                round_corner(w[0], w[1], w[2], bend, *open, detail, &mut path);
            }
            path.push(if looped { path[0] } else { c[last] });
            path.dedup_by(|a, b| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-5));
            let path: Vec<[f64; 3]> = path.iter().map(|q| q.map(neat)).collect();
            let sides = match r {
                r if detail.is_some() => fineness::sides(r, detail.unwrap_or(r)),
                r if r < 0.008 => 8,
                r if r < 0.03 => 14,
                _ => 36,
            };
            // thinner by the way travelled, so a straight tube is an exact cone
            let radii = if end == start {
                vec![neat(r)]
            } else {
                let mut way = vec![0.0];
                for w in path.windows(2) {
                    let step = (0..3).map(|i| (w[1][i] - w[0][i]).powi(2)).sum::<f64>().sqrt();
                    way.push(way[way.len() - 1] + step);
                }
                let whole = way[way.len() - 1].max(f64::MIN_POSITIVE);
                way.iter().map(|d| neat(start + (end - start) * d / whole)).collect()
            };
            let z = reach(2);
            solid(
                json!({"op": "tube", "path": path, "radii": radii, "radial_segs": sides, "cap_ends": true}),
                [x.0 - r, y.0 - r, z.0 - r],
                [x.1 + r, y.1 + r, z.1 + r],
            )
        }
        _ => {
            let (depth, edge) = (n[0], n[1]);
            if depth <= 0.0 || edge < 0.0 || list.chunks(3).any(|c| c[2] < 0.0) {
                return Err(format!("{name}: depth must be more than zero, edge and radii not negative"));
            }
            if depth <= 2.0 * edge {
                return Err(format!("{name}: the rounded edge must be under half the depth"));
            }
            let corners: Vec<[f64; 3]> =
                list.chunks(3).map(|c| [neat(c[0]), neat(c[1]), neat(c[2])]).collect();
            notes.extend(fineness::tight_corners(name, &corners, edge));
            let mut core = json!({"op": "outline_solid", "corners": corners, "depth": neat(depth), "edge": neat(edge)});
            if let Some(d) = detail {
                // bends split what they need, so a hull takes no slices here
                core["detail"] = json!(d);
            } else if name == "hull" {
                core["max_slice"] = json!(0.06);
            }
            solid(core, [x.0, y.0, -depth / 2.0], [x.1, y.1, depth / 2.0])
        }
    }
}

/// Difference between closing a profile along the axis and closing it straight.
fn closing(last: [f64; 2], first: [f64; 2]) -> f64 {
    let c = |a: [f64; 2], b: [f64; 2]| a[0] * b[1] - b[0] * a[1];
    let (a, b) = ([0.0, last[1]], [0.0, first[1]]);
    c(last, a) + c(a, b) + c(b, first) - c(last, first)
}

/// Replaces a corner of a path with an arc of radius `r`, smaller where that takes more of the sides
/// than is `open` to it.
fn round_corner(prev: [f64; 3], at: [f64; 3], next: [f64; 3], r: f64, open: [f64; 2], detail: Option<f64>, out: &mut Vec<[f64; 3]>) {
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let mix = |a: [f64; 3], b: [f64; 3], t: f64| [0, 1, 2].map(|i| a[i] + b[i] * t);
    let unit = |a: [f64; 3]| a.map(|x| x / dot(a, a).sqrt().max(1e-20));
    let (a, b) = (mix(prev, at, -1.0), mix(next, at, -1.0));
    let (u, v) = (unit(a), unit(b));
    let inside = dot(u, v).clamp(-1.0, 1.0).acos();
    let turn = std::f64::consts::PI - inside;
    if r <= 0.0 || turn < 0.01 || inside < 0.01 {
        out.push(at);
        return;
    }
    let tan = (inside / 2.0).tan();
    let reach = (r / tan)
        .min(open[0] * 0.998)
        .min(open[1] * 0.998);
    let r = reach * tan;
    let center = mix(at, unit(mix(u, v, 1.0)), r / (inside / 2.0).sin());
    let from = mix(mix(at, u, reach), center, -1.0);
    let to = mix(mix(at, v, reach), center, -1.0);
    let steps = match detail {
        Some(d) => arc_steps(r, turn, d),
        None => (turn / 9f64.to_radians()).ceil().max(1.0) as usize,
    };
    for k in 0..=steps {
        let t = k as f64 / steps as f64;
        let s = turn.sin();
        let (p, q) = if s.abs() < 1e-6 {
            (1.0 - t, t)
        } else {
            (((1.0 - t) * turn).sin() / s, (t * turn).sin() / s)
        };
        out.push(mix(mix(center, from, p), to, q));
    }
}

// ---------- looks ----------

/// "#rrggbb" to 0..1 as written, or as linear light.
pub(crate) fn color(s: &str, linear: bool) -> Res<[f64; 3]> {
    let hex = s.strip_prefix('#').filter(|h| h.len() == 6 && h.is_ascii());
    let Some(n) = hex.and_then(|h| u32::from_str_radix(h, 16).ok()) else {
        return Err(format!("a color should look like \"#ff8800\", not \"{s}\""));
    };
    Ok([16, 8, 0].map(|b| {
        let c = (n >> b & 255) as f64 / 255.0;
        neat(match c {
            c if !linear => c,
            c if c <= 0.04045 => c / 12.92,
            c => ((c + 0.055) / 1.055).powf(2.4),
        })
    }))
}

fn percent(x: f64) -> i64 {
    (x * 100.0).round() as i64
}

pub(crate) fn plain_look(kind: &str, hex: &str, n: &[f64]) -> Res<Look> {
    let [r, g, b] = color(hex, true).map_err(|e| format!("{kind}: {e}"))?;
    let opt = |i: usize, d: f64| n.get(i).copied().unwrap_or(d);
    let share = |x: f64| x.clamp(0.0, 1.0);
    let mut material = json!({"base_color": [r, g, b, 1.0], "metallic": 0.0, "roughness": 0.5});
    let tail = match kind {
        "glass" => {
            let (alpha, rough) = (share(opt(0, 0.35)), share(opt(1, 0.02)));
            material["base_color"][3] = json!(alpha);
            material["roughness"] = json!(rough);
            material["alpha_mode"] = json!({"mode": "blend"});
            format!("{}_{}", percent(alpha), percent(rough))
        }
        "glow" => {
            let power = opt(0, 3.0).max(0.0);
            material["emissive"] = json!([r, g, b].map(|c| neat(c * power)));
            format!("{}", percent(power))
        }
        _ => {
            let lacquer = kind == "lacquer";
            let rough = share(opt(0, if lacquer { 0.35 } else { 0.7 }));
            let metal = share(opt(1, 0.0));
            material["roughness"] = json!(rough);
            material["metallic"] = json!(metal);
            if lacquer {
                material["clearcoat"] = json!({"factor": 1.0, "roughness": 0.03});
            }
            format!("{}_{}", percent(rough), percent(metal))
        }
    };
    let (material_rough, material_metal) = (material["roughness"].clone(), material["metallic"].clone());
    Ok(Look {
        id: format!("{kind}_{}_{tail}", hex.trim_start_matches('#').to_lowercase()),
        texture: None,
        material,
        base: (kind == "paint" || kind == "lacquer").then(|| {
            let srgb = color(hex, false).unwrap_or([0.5; 3]);
            json!({"kind": "mat", "name": "paint", "repeat": 0.5, "colors": [srgb], "rough": material_rough, "metal": material_metal})
        }),
    })
}

/// Surfaces the engine makes from two colors.
// wood, planks, brick, concrete and plaster are named materials now (see looks.rs)
const SURFACES: [&str; 3] = ["stone", "checker", "roof_tile"];
/// The engine's other recipes, which take one color.
const RECIPES: [&str; 10] = [
    "brushed_metal", "weathered_paint", "molded_rubber", "anodized_titanium", "diamond_plate",
    "woven_fabric", "perforated_heat_shield", "interior_upholstery", "cast_bronze_patina",
    "machined_rim",
];

fn textured_look(t: &[String]) -> Res<Look> {
    if let Some(look) = crate::looks::named_look(t) {
        return look;
    }
    let kind = match t[0].as_str() {
        "metal" => "brushed_metal",
        "tread" => "molded_rubber",
        k => k,
    };
    let mut recipe = if SURFACES.contains(&kind) {
        json!({"kind": "surface", "pattern": kind})
    } else if RECIPES.contains(&kind) {
        if t.len() > 2 {
            return Err(format!("texture: \"{kind}\" takes one color"));
        }
        json!({"kind": kind})
    } else {
        let all = [&SURFACES[..], &RECIPES[..]].concat().join(", ");
        return Err(format!("texture: I don't have \"{kind}\" (try {all}, image, {})", crate::looks::NAMED.replace(' ', ", ")));
    };
    let mut id = kind.to_string();
    for (i, hex) in t[1..].iter().enumerate() {
        let c = color(hex, false).map_err(|e| format!("texture: {e}"))?;
        let field = match (SURFACES.contains(&kind), i) {
            (true, 0) => "color_a",
            (true, _) => "color_b",
            _ => "base_color",
        };
        recipe[field] = json!(c);
        id += &format!("_{}", hex.trim_start_matches('#').to_lowercase());
    }
    Ok(Look {
        id,
        texture: Some(json!({"size": 1024, "recipe": recipe})),
        material: json!({"base_color": [1.0, 1.0, 1.0, 1.0], "metallic": 1.0, "roughness": 1.0}),
        base: None,
    })
}

#[cfg(test)]
mod import_reuse {
    use super::*;

    fn load(source: &str) -> Vec<Piece> {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let program = parse::program(source).unwrap();
        let scene = run(&program, &[], &fixtures, None, None).unwrap();
        scene.out.into_iter().flat_map(|out| match out {
            Out::Part { pieces, .. } => pieces,
            Out::Raw(..) => Vec::new(),
        }).collect()
    }

    #[test]
    fn a_row_of_static_imports_shares_geometry_and_keeps_materials_and_placements() {
        let source = r#"show for i in 0..3: import("core.glb") |> move(i*4m,0m,0m)"#;
        let parts = load(source);
        assert_eq!(parts.len(), 6);
        assert_ne!(parts[0].material, parts[1].material);
        for (i, part) in parts.iter().enumerate() {
            let first = &parts[i % 2];
            assert!(Rc::ptr_eq(&part.core, &first.core));
            assert_eq!(part.material, first.material);
            assert_eq!(part.open, first.open);
            assert_eq!(part.place[3], (i / 2) as f64 * 4.);
        }
        // Recompiling the same script starts with fresh file reads.
        assert!(!Rc::ptr_eq(&parts[0].core, &load(source)[0].core));
    }

    #[test]
    fn import_options_are_evaluated_each_time_at_one_source_location() {
        let parts = load(r#"show for i in 1..3: import("core.glb", unit: i*1m)"#);
        assert_eq!(parts.len(), 4);
        for i in 0..2 {
            assert!(!Rc::ptr_eq(&parts[i].core, &parts[i + 2].core));
            let width = |p: &Piece| p.size.hi[0] - p.size.lo[0];
            assert!(width(&parts[i]) > 0.);
            assert!((2. * width(&parts[i]) - width(&parts[i + 2])).abs() < 1e-6);
        }
    }
}
