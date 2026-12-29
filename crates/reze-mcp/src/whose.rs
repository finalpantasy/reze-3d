//! Which lines of a script made the faces at a place, so a finding can name what to change.

use glam::Vec3;
use rayon::prelude::*;
use reze_script::{places, split, Known};
use reze_types::MeshData;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// A place in the model where faces meet.
pub struct Spot {
    pub at: Vec3,
    /// The way the faces look.
    pub dir: Vec3,
    /// Part and material of each face. No material: whatever is on that part itself, not on the parts it carries.
    pub of: Vec<(String, String)>,
}

/// Where a solid was written.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
struct Mark {
    /// The line of the script; 0 when nobody knows.
    line: usize,
    /// `line 4 of front.rz`, when a used file made it.
    from: Option<String>,
}

impl Mark {
    /// The mark of `v`, which lies inside a recipe marked like this.
    fn within(&self, v: &Value) -> Mark {
        let from = v[places::FROM].as_str().map(String::from);
        match v[places::LINE].as_u64() {
            Some(line) => Mark { line: line as usize, from },
            None => Mark { line: self.line, from: from.or_else(|| self.from.clone()) },
        }
    }
}

/// One solid as the script wrote it, and the steps around it that put it where it ends up.
struct Solid<'a> {
    core: &'a Value,
    around: Vec<Value>,
    mark: Mark,
}

/// Steps that only place what is inside them.
const PLACING: [&str; 3] = ["transform", "mirror", "placed"];
/// Steps for textures and shading, which leave every face where it is.
const DRESSING: [&str; 4] = ["unwrap_uv", "project_uv", "crease_normals", "weighted_normals"];

/// Takes a recipe apart where shapes were joined with `+`.
fn solids<'a>(v: &'a Value, around: &mut Vec<Value>, mark: &Mark, out: &mut Vec<Solid<'a>>) {
    let mark = mark.within(v);
    let op = v["op"].as_str().unwrap_or_default();
    if let ("merge", Some(ops)) = (op, v["ops"].as_array()) {
        ops.iter().for_each(|o| solids(o, around, &mark, out));
    } else if DRESSING.contains(&op) {
        solids(&v["inner"], around, &mark, out);
    } else if PLACING.contains(&op) {
        let step = v.as_object().into_iter().flatten().filter(|(k, _)| *k != "inner").map(|(k, v)| (k.clone(), v.clone()));
        around.push(Value::Object(step.collect()));
        solids(&v["inner"], around, &mark, out);
        around.pop();
    } else {
        out.push(Solid { core: v, around: around.clone(), mark });
    }
}

impl Solid<'_> {
    /// None when it can't be built, such as a piece that a cut takes away whole.
    fn mesh(&self) -> Option<MeshData> {
        let mut recipe = self.around.iter().rev().fold(self.core.clone(), |inner, step| {
            let mut step = step.clone();
            step["inner"] = inner;
            step
        });
        places::strip(&mut recipe);
        let mesh = Known::default().meshes(&[&recipe]).ok()?.pop()?;
        Some(std::sync::Arc::unwrap_or_clone(mesh))
    }

    /// The mark of the shape a face comes from: a cut leaves faces of the body and of the cutter.
    fn origin(&self, spot: &Spot, near: f32) -> Mark {
        if self.core["op"] == "boolean" {
            for side in ["lhs", "rhs"] {
                let mut inside = Vec::new();
                solids(&self.core[side], &mut self.around.clone(), &self.mark, &mut inside);
                if let Some(s) = inside.iter().find(|s| s.mesh().is_some_and(|m| has_face(&m, spot, near, true))) {
                    return s.origin(spot, near);
                }
            }
        }
        // a rounding or a bend is written where the shape is used; the shape itself is inside
        let mut mark = self.mark.clone();
        let mut v = self.core;
        while v["inner"].is_object() && v["op"] != "boolean" {
            v = &v["inner"];
            mark = mark.within(v);
        }
        mark
    }
}

/// True when a face within `near` meters goes through the spot, looking its way or, when `back`, against it.
fn has_face(m: &MeshData, spot: &Spot, near: f32, back: bool) -> bool {
    let at = spot.at;
    m.indices.iter().any(|t| {
        let [a, b, c] = t.map(|i| Vec3::from(m.positions[i as usize]));
        if at.cmplt(a.min(b).min(c) - near).any() || at.cmpgt(a.max(b).max(c) + near).any() {
            return false;
        }
        let n = (b - a).cross(c - a).normalize_or_zero();
        let along = n.dot(spot.dir);
        (if back { along.abs() } else { along }) > 0.999
            && (at - a).dot(n).abs() < near
            && [(a, b), (b, c), (c, a)].iter().all(|(p, q)| (*q - *p).normalize_or_zero().cross(at - *p).dot(n) > -near)
    })
}

/// The solids of each mesh that has a wanted part and material, in world coordinates.
fn wanted<'a>(commands: &'a [Value], spots: &[Spot]) -> Vec<Solid<'a>> {
    let named = |op: &str| -> HashMap<&str, &'a Value> { commands.iter().filter(|c| c["op"] == op).filter_map(|c| Some((c["id"].as_str()?, c))).collect() };
    let (nodes, meshes) = (named("create_node"), named("create_mesh"));
    let materials: HashSet<&str> = meshes.values().filter_map(|m| m["material_id"].as_str()).collect();
    let mut out = Vec::new();
    for c in commands.iter().filter(|c| c["op"] == "create_node") {
        let Some(mesh) = c["mesh_id"].as_str().and_then(|id| meshes.get(id)) else { continue };
        let (mut around, mut above, mut at) = (Vec::new(), Vec::new(), Some(c));
        while let Some(n) = at {
            let mut step = json!({"op": "transform"});
            for k in ["translation", "rotation", "scale"] {
                if !n[k].is_null() {
                    step[k] = n[k].clone();
                }
            }
            around.push(step);
            above.push(n["id"].as_str().unwrap_or_default());
            at = n["parent"].as_str().and_then(|p| nodes.get(p)).copied().filter(|_| around.len() < 100);
        }
        let look = c["material_override"].as_str().or(mesh["material_id"].as_str()).unwrap_or_default();
        // a part is a node without a mesh, which carries its meshes and other parts
        let own = above.iter().find(|n| nodes.get(*n).is_some_and(|n| n["mesh_id"].is_null()));
        let is = |(part, mat): &(String, String)| {
            if mat.is_empty() {
                return own == Some(&part.as_str());
            }
            above.contains(&part.as_str()) && (mat == look || !materials.contains(mat.as_str()))
        };
        if spots.iter().any(|s| s.of.iter().any(is)) {
            around.reverse();
            solids(&mesh["recipe"], &mut around, &Mark::default().within(c), &mut out);
        }
    }
    out
}

/// The name around `line` of a script, if a named line made it.
fn name_at(written: &[split::Statement], line: usize) -> Option<&str> {
    let s = written.iter().find(|s| (s.line..=s.last_line).contains(&line))?;
    (!s.name.is_empty()).then_some(s.name.as_str())
}

/// Says where a mark points, in words.
struct Names<'a> {
    dir: &'a Path,
    written: Vec<split::Statement>,
    files: HashMap<String, Vec<split::Statement>>,
}

impl Names<'_> {
    fn new<'a>(source: &str, dir: &'a Path) -> Names<'a> {
        Names { dir, written: split::statements(source), files: HashMap::new() }
    }
    fn say(&mut self, m: &Mark) -> String {
        let here = name_at(&self.written, m.line).map_or(format!("line {}", m.line), |n| format!("{n} (line {})", m.line));
        let Some((line, file)) = m.from.as_ref().and_then(|f| f.strip_prefix("line ")?.split_once(" of ")) else { return here };
        // a built-in part is not a file to change: say which line asked for it
        if file == "parts.rz" && !self.dir.join(file).exists() {
            return here;
        }
        let inside = self.files.entry(file.to_string()).or_insert_with(|| split::statements(&std::fs::read_to_string(self.dir.join(file)).unwrap_or_default()));
        match line.parse().ok().and_then(|l| name_at(inside, l)) {
            Some(n) => format!("{n} ({file} line {line})"),
            None => format!("{file} line {line}"),
        }
    }
}

/// `commands` is `source` with its marks. For each spot the names and lines of the solids with a face there; empty where none is found.
pub fn whose(source: &str, commands: &[Value], dir: &Path, spots: &[Spot], near: f32) -> Vec<Vec<String>> {
    let solids = wanted(commands, spots);
    let hits: Vec<(usize, usize)> = solids
        .par_iter()
        .enumerate()
        .flat_map_iter(|(i, s)| {
            let mesh = s.mesh();
            let on = |spot: &Spot| mesh.as_ref().is_some_and(|m| has_face(m, spot, near, false));
            spots.iter().enumerate().filter(|(_, spot)| on(spot)).map(|(at, _)| (at, i)).collect::<Vec<_>>()
        })
        .collect();
    let origins: Vec<(usize, Mark)> = hits.par_iter().map(|&(at, i)| (at, solids[i].origin(&spots[at], near))).collect();
    let mut names = Names::new(source, dir);
    let mut say = |m: &Mark| names.say(m);
    (0..spots.len())
        .map(|at| {
            let found: Vec<&Mark> = origins.iter().filter(|o| o.0 == at).map(|o| &o.1).collect();
            // one alone is an answer only when it made both faces, and one unknown makes the rest a guess
            if found.len() < 2 || found.iter().any(|m| m.line == 0 && m.from.is_none()) {
                return Vec::new();
            }
            let mut names: Vec<String> = Vec::new();
            for n in found.into_iter().map(&mut say) {
                if !names.contains(&n) {
                    names.push(n);
                }
            }
            names
        })
        .collect()
}

/// Adds the lines that made the two pieces to the end of every finding about two parts that cut into each other in
/// the rest pose. `given` and `detail` are what the script was compiled with.
pub fn name_cuts(source: &str, given: reze_script::diag::Given, detail: Option<f64>, findings: &mut [reze_check::Finding]) {
    let cuts = |f: &reze_check::Finding| f.clip.is_none() && matches!(f.kind, "overlap" | "crossing");
    if !findings.iter().any(cuts) {
        return;
    }
    let (commands, mut names) = (&reze_script::marked(source, given, detail)[..], Names::new(source, given.1));
    // building the solids is the slow part: each part once, however many findings it is in
    let mut built: HashMap<String, Vec<(MeshData, Mark)>> = HashMap::new();
    for f in findings.iter_mut().filter(|f| cuts(f)).take(20) {
        let Some(b) = f.b.clone() else { continue };
        let (at, near) = (f.at, f.depth_mm * 1e-3 + 1e-4);
        let mut line = |part: &str| {
            let solids = built.entry(part.to_string()).or_insert_with(|| {
                let spot = Spot { at: Vec3::ZERO, dir: Vec3::ZERO, of: vec![(part.to_string(), String::new())] };
                wanted(commands, &[spot]).into_par_iter().filter_map(|s| Some((s.mesh()?, s.mark))).collect()
            });
            let best = solids.par_iter().filter_map(|(m, mark)| Some((off(m, at, near)?, mark))).min_by(|x, y| x.0.total_cmp(&y.0))?;
            (best.1.line > 0 || best.1.from.is_some()).then(|| names.say(best.1))
        };
        if let (Some(x), Some(y)) = (line(&f.a), line(&b)) {
            f.fix += &format!(". Made by {x} and {y}");
        }
    }
}

/// How far the surface of a solid is from a place that lies in or on it; None when it is further off than `near`.
fn off(m: &MeshData, at: glam::DVec3, near: f64) -> Option<f64> {
    let p = |i: u32| Vec3::from(m.positions[i as usize]).as_dvec3();
    let far = m.indices.iter().map(|t| t.map(p)).map(|t| reze_check::closest(at, &t).distance(at)).fold(f64::MAX, f64::min);
    (far <= near).then_some(far)
}
