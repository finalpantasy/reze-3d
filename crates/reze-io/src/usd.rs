//! USD, USDA, USDC and USDZ through openusd (MIT): meshes, transforms, moving parts, material colors.
//! Not read: textures, skeletons, moving points, instancers. The file info names what was left out.

use std::{collections::HashMap, path::Path};

use glam::{DMat4, DQuat, DVec3};
use openusd::{usd::Prim as UsdPrim, usd::Stage, usd::TimeCode, vt::Value};

use crate::{mesh::fill_normals, Channel, Clip, Material, Mesh, Model, Node, Options, Prim, Up};

/// The still value, or the first one of a value that only has time samples.
fn value(prim: &UsdPrim, name: &str) -> Option<Value> {
    let a = prim.attribute(name);
    a.get::<Value>().ok().flatten().or_else(|| {
        let first = *a.time_sample_times().ok()?.first()?;
        value_at(prim, name, Some(first))
    })
}

fn value_at(prim: &UsdPrim, name: &str, time: Option<f64>) -> Option<Value> {
    match time {
        None => value(prim, name),
        Some(t) => prim.attribute(name).get_at::<Value>(TimeCode::new(t)).ok().flatten(),
    }
}

/// Any number, vector or matrix (or an array of them) as a flat list.
fn numbers(v: Option<Value>) -> Vec<f64> {
    match v {
        Some(Value::Int(x)) => vec![x as f64],
        Some(Value::Float(x)) => vec![x as f64],
        Some(Value::Double(x)) => vec![x],
        Some(Value::IntVec(x)) => x.iter().map(|&v| v as f64).collect(),
        Some(Value::FloatVec(x)) => x.iter().map(|&v| v as f64).collect(),
        Some(Value::Vec2f(v)) => vec![v.x as f64, v.y as f64],
        Some(Value::Vec3f(v)) => vec![v.x as f64, v.y as f64, v.z as f64],
        Some(Value::Vec3d(v)) => vec![v.x, v.y, v.z],
        Some(Value::Vec2fVec(a)) => a.iter().flat_map(|v| [v.x as f64, v.y as f64]).collect(),
        Some(Value::Vec3fVec(a)) => a.iter().flat_map(|v| [v.x as f64, v.y as f64, v.z as f64]).collect(),
        Some(Value::Vec3dVec(a)) => a.iter().flat_map(|v| [v.x, v.y, v.z]).collect(),
        Some(Value::Matrix4d(m)) => m.0.to_vec(),
        Some(Value::Quatf(q)) => vec![q.x as f64, q.y as f64, q.z as f64, q.w as f64],
        Some(Value::Quatd(q)) => vec![q.x, q.y, q.z, q.w],
        _ => Vec::new(),
    }
}

fn token(v: Option<Value>) -> String {
    match v {
        Some(Value::Token(t)) => t.as_str().to_string(),
        Some(Value::String(s)) => s,
        _ => String::new(),
    }
}

fn tokens(v: Option<Value>) -> Vec<String> {
    match v {
        Some(Value::TokenVec(t)) => t.iter().map(|t| t.as_str().to_string()).collect(),
        _ => Vec::new(),
    }
}

const RESET: &str = "!resetXformStack!";
/// More frames than this in one part's motion is taken for a broken file.
const MOST_FRAMES: f64 = 100_000.0;
/// Degrees between two keys. Well under half a turn, and small enough that a part on an arm keeps its circle.
const MOST_TURN: f64 = 30.0;

/// The ops of `xformOpOrder`, first one outermost, at one time code.
fn transform(prim: &UsdPrim, time: Option<f64>) -> Result<DMat4, String> {
    let mut m = DMat4::IDENTITY;
    for op in tokens(value(prim, "xformOpOrder")) {
        if op == RESET {
            m = DMat4::IDENTITY;
            continue;
        }
        let (name, inverse) = op.strip_prefix("!invert!").map_or((op.as_str(), false), |n| (n, true));
        let v = numbers(value_at(prim, name, time));
        let v3 = || (v.len() == 3).then(|| DVec3::new(v[0], v[1], v[2]));
        let kind = name.split(':').nth(1).unwrap_or("");
        let turn = |axis: char, degrees: f64| match axis {
            'X' => DMat4::from_rotation_x(degrees.to_radians()),
            'Y' => DMat4::from_rotation_y(degrees.to_radians()),
            _ => DMat4::from_rotation_z(degrees.to_radians()),
        };
        let one = match kind {
            "translate" => v3().map(DMat4::from_translation),
            "scale" => v3().map(DMat4::from_scale),
            "rotateX" | "rotateY" | "rotateZ" => v.first().map(|&a| turn(kind.chars().last().unwrap(), a)),
            k if k.len() == 9 && k.starts_with("rotate") => v3().map(|a| {
                // rotateXYZ turns about X first
                k[6..].chars().fold(DMat4::IDENTITY, |m, axis| turn(axis, a["XYZ".find(axis).unwrap_or(0)]) * m)
            }),
            "orient" => (v.len() == 4).then(|| {
                let q = DQuat::from_xyzw(v[0], v[1], v[2], v[3]);
                let q = if q.is_finite() && q.length_squared() > 1e-12 { q.normalize() } else { DQuat::IDENTITY };
                DMat4::from_quat(q)
            }),
            // USD matrices multiply row vectors, so their rows are glam's columns
            "transform" => <[f64; 16]>::try_from(v.as_slice()).ok().map(|a| DMat4::from_cols_array(&a)),
            _ => return Err(format!("unknown transform '{name}'")),
        };
        if let Some(one) = one {
            m *= if inverse { one.inverse() } else { one };
        }
    }
    Ok(m)
}

/// The time codes at which a part's own transform has to be read; empty when it never moves.
fn move_times(prim: &UsdPrim) -> Result<Vec<f64>, String> {
    let (mut times, mut turning) = (Vec::new(), Vec::new());
    for op in tokens(value(prim, "xformOpOrder")) {
        let name = op.strip_prefix("!invert!").unwrap_or(&op);
        let found = if name == RESET { Vec::new() } else { prim.attribute(name).time_sample_times().unwrap_or_default() };
        if found.len() > 1 && name.contains(":rotate") {
            turning.push(name.to_string());
        }
        times.extend(found);
    }
    times.sort_by(f64::total_cmp);
    times.dedup();
    if times.len() < 2 {
        return Ok(Vec::new());
    }
    if !turning.is_empty() {
        // angles may run past half a turn between two keys, which one rotation cannot say: read every frame,
        // and more often where a part turns fast
        let (from, to) = (times[0], times[times.len() - 1]);
        if !(to - from <= MOST_FRAMES) {
            return Err(format!("a motion of {} frames is too long", to - from));
        }
        times.extend((1..).map(|i| from.floor() + i as f64).take_while(|&t| t < to).filter(|&t| t > from));
        times.sort_by(f64::total_cmp);
        times.dedup();
        let angles = |t: f64| -> Vec<f64> { turning.iter().flat_map(|name| numbers(value_at(prim, name, Some(t)))).collect() };
        let (mut all, mut before) = (vec![from], angles(from));
        for pair in times.windows(2) {
            let after = angles(pair[1]);
            let turn: f64 = before.iter().zip(&after).map(|(a, b)| (b - a).abs()).sum();
            let steps = (turn / MOST_TURN).ceil().max(1.0);
            if !(all.len() as f64 + steps <= MOST_FRAMES) {
                return Err(format!("the motion of '{}' is too long: it turns {turn} degrees at once", prim.path()));
            }
            all.extend((1..steps as usize).map(|i| pair[0] + (pair[1] - pair[0]) * i as f64 / steps));
            all.push(pair[1]);
            before = after;
        }
        times = all;
    }
    Ok(times)
}

struct Reader<'a> {
    stage: &'a Stage,
    model: Model,
    materials: HashMap<String, usize>,
    /// Time codes and the channel that uses them.
    channels: Vec<(Vec<f64>, Channel)>,
}

impl Reader<'_> {
    /// Says which values change over time although only one of them is read.
    fn stands_still<'n>(&mut self, prim: &UsdPrim, names: impl IntoIterator<Item = &'n str>) {
        for name in names {
            if prim.attribute(name).time_sample_times().is_ok_and(|t| t.len() > 1) {
                self.model.warnings.push(format!("'{}' changes its {name} over time, which is not read: it stands still", prim.path()));
            }
        }
    }

    fn material(&mut self, prim: &UsdPrim) -> Option<usize> {
        let target = prim.relationship("material:binding").targets().ok()?.into_iter().next()?;
        let key = target.to_string();
        if let Some(&i) = self.materials.get(&key) {
            return Some(i);
        }
        let mut out = Material { name: target.name().unwrap_or("material").to_string(), ..Default::default() };
        let surface = self.stage.prim(target).ok();
        for shader in surface.iter().flat_map(|m| m.children().unwrap_or_default()) {
            let inputs = shader.authored_attributes().unwrap_or_default();
            self.stands_still(&shader, inputs.iter().map(|a| a.name()).filter(|n| n.starts_with("inputs:")));
            if token(value(&shader, "info:id")) != "UsdPreviewSurface" {
                continue;
            }
            let color = numbers(value(&shader, "inputs:diffuseColor"));
            if color.len() == 3 {
                out.base_color = [color[0] as f32, color[1] as f32, color[2] as f32, 1.0];
            }
            let glow = numbers(value(&shader, "inputs:emissiveColor"));
            if glow.len() == 3 {
                out.emissive = [0, 1, 2].map(|k| glow[k] as f32);
            }
            let one = |name: &str, or: f32| numbers(value(&shader, name)).first().map_or(or, |&v| v as f32);
            out.metallic = one("inputs:metallic", 0.0);
            out.roughness = one("inputs:roughness", 0.5);
            out.base_color[3] = one("inputs:opacity", 1.0);
            if out.base_color[3] < 1.0 {
                out.alpha = "BLEND";
            }
        }
        self.materials.insert(key, self.model.materials.len());
        self.model.materials.push(out);
        Some(self.model.materials.len() - 1)
    }

    fn mesh(&mut self, prim: &UsdPrim, name: &str) -> Result<Mesh, String> {
        self.stands_still(prim, ["points", "faceVertexIndices", "normals", "primvars:normals", "primvars:st"]);
        let points = numbers(value(prim, "points"));
        let counts = numbers(value(prim, "faceVertexCounts"));
        let corners = numbers(value(prim, "faceVertexIndices"));
        if corners.iter().chain(&counts).any(|&v| v < 0.0) {
            return Err(format!("mesh '{name}' has a negative corner or face size"));
        }
        let corners: Vec<usize> = corners.iter().map(|&v| v as usize).collect();
        if points.len() % 3 != 0 || corners.iter().any(|&i| i >= points.len() / 3) || counts.iter().map(|&c| c as usize).sum::<usize>() != corners.len() {
            return Err(format!("mesh '{name}' has inconsistent points and faces"));
        }
        let mut normals = numbers(value(prim, "primvars:normals"));
        if normals.is_empty() {
            normals = numbers(value(prim, "normals"));
        }
        let uvs = numbers(value(prim, "primvars:st"));
        // which value of a primvar a face corner takes
        let lookup = |len: usize, indices: Vec<f64>| -> Option<Vec<usize>> {
            let by = |n: usize| -> Option<Vec<usize>> {
                if n == corners.len() {
                    Some((0..n).collect())
                } else if n == points.len() / 3 {
                    Some(corners.clone())
                } else {
                    None
                }
            };
            if indices.is_empty() {
                by(len)
            } else {
                let found: Vec<usize> = by(indices.len())?.into_iter().map(|i| indices[i] as usize).collect();
                found.iter().all(|&i| i < len).then_some(found)
            }
        };
        let normal_at = lookup(normals.len() / 3, numbers(value(prim, "primvars:normals:indices")));
        let uv_at = lookup(uvs.len() / 2, numbers(value(prim, "primvars:st:indices")));
        let left = token(value(prim, "orientation")) == "leftHanded";

        // faces by material: subsets first, the rest takes the mesh's own binding
        let mut face_material = vec![self.material(prim); counts.len()];
        for child in prim.children().unwrap_or_default() {
            if child.type_name().ok().flatten().is_some_and(|t| t.as_str() == "GeomSubset") {
                if let Some(m) = self.material(&child) {
                    for face in numbers(value(&child, "indices")) {
                        if let Some(slot) = face_material.get_mut(face as usize) {
                            *slot = Some(m);
                        }
                    }
                }
            }
        }
        let mut prims: Vec<(Prim, HashMap<(usize, usize, usize), u32>)> = Vec::new();
        let mut from = 0;
        for (face, &count) in counts.iter().enumerate() {
            let count = count as usize;
            let material = face_material[face];
            let at = prims.iter().position(|p| p.0.material == material).unwrap_or_else(|| {
                prims.push((Prim { material, ..Default::default() }, HashMap::new()));
                prims.len() - 1
            });
            let (p, seen) = &mut prims[at];
            let mut ids = Vec::with_capacity(count);
            for c in from..from + count {
                let key = (corners[c], normal_at.as_ref().map_or(0, |n| n[c]), uv_at.as_ref().map_or(0, |u| u[c]));
                let next = p.positions.len() as u32;
                let id = *seen.entry(key).or_insert(next);
                if id == next {
                    p.positions.push([0, 1, 2].map(|k| points[key.0 * 3 + k] as f32));
                    if normal_at.is_some() {
                        let n = DVec3::new(normals[key.1 * 3], normals[key.1 * 3 + 1], normals[key.1 * 3 + 2]).normalize_or_zero();
                        p.normals.push(if n == DVec3::ZERO { [0.0, 1.0, 0.0] } else { n.as_vec3().to_array() });
                    }
                    if uv_at.is_some() {
                        p.uvs.push([uvs[key.2 * 2] as f32, 1.0 - uvs[key.2 * 2 + 1] as f32]);
                    }
                }
                ids.push(id);
            }
            for i in 2..ids.len() {
                let (b, c) = if left { (ids[i], ids[i - 1]) } else { (ids[i - 1], ids[i]) };
                p.indices.extend([ids[0], b, c]);
            }
            from += count;
        }
        let prims = prims
            .into_iter()
            .map(|(mut p, _)| {
                fill_normals(&mut p);
                p
            })
            .collect();
        Ok(Mesh { name: name.to_string(), prims })
    }

    /// Reads one part at every time code; times stay in time codes until the whole file is read.
    fn moves(&mut self, prim: &UsdPrim, times: &[f64], node: usize) -> Result<(), String> {
        let mut keys: [Vec<f32>; 3] = Default::default();
        let mut last = DQuat::IDENTITY;
        for &t in times {
            let mut at = Node::default();
            at.set_matrix(transform(prim, Some(t))?);
            let mut q = DQuat::from_array(at.rotation);
            if q.dot(last) < 0.0 {
                q = -q;
            }
            last = q;
            keys[0].extend(at.translation.map(|v| v as f32));
            keys[1].extend(q.to_array().map(|v| v as f32));
            keys[2].extend(at.scale.map(|v| v as f32));
        }
        for ((path, width), values) in [("translation", 3), ("rotation", 4), ("scale", 3)].into_iter().zip(keys) {
            let moves = values.chunks(width).any(|v| v.iter().zip(&values).any(|(a, b)| (a - b).abs() > 1e-5));
            if moves {
                self.channels.push((times.to_vec(), Channel { node, path, interpolation: "LINEAR", times: Vec::new(), values }));
            }
        }
        Ok(())
    }

    fn walk(&mut self, prim: &UsdPrim, parent: Option<usize>, depth: usize) -> Result<(), String> {
        let kind = prim.type_name().ok().flatten().map(|t| t.as_str().to_string()).unwrap_or_default();
        if matches!(kind.as_str(), "Material" | "Shader" | "GeomSubset") || depth > 256 {
            return Ok(());
        }
        if matches!(kind.as_str(), "Skeleton" | "PointInstancer") {
            self.model.warnings.push(format!("{kind} '{}' is not read", prim.path()));
        }
        let name = prim.path().name().unwrap_or("prim").to_string();
        let mut node = Node { name: name.clone(), parent, ..Default::default() };
        node.set_matrix(transform(prim, None)?);
        // a part that resets its transform stands in the world, not in its parent
        if tokens(value(prim, "xformOpOrder")).iter().any(|op| op == RESET) {
            node.parent = None;
        }
        let times = move_times(prim)?;
        if !times.is_empty() {
            self.moves(prim, &times, self.model.nodes.len())?;
            node.set_matrix(transform(prim, Some(times[0]))?);
        }
        if kind == "Mesh" {
            let mesh = self.mesh(prim, &name)?;
            node.mesh = Some(self.model.meshes.len());
            self.model.meshes.push(mesh);
        }
        let at = self.model.nodes.len();
        self.model.nodes.push(node);
        for child in prim.children().map_err(|e| e.to_string())? {
            self.walk(&child, Some(at), depth + 1)?;
        }
        Ok(())
    }
}

pub fn load(path: &Path, options: Options) -> Result<Model, String> {
    reze_files::used(path);
    let text = path.to_str().ok_or("the path is not valid text")?;
    let stage = Stage::open(text).map_err(|e| format!("cannot read USD: {e}"))?;
    let number = |field: &str| stage.field::<Value>("/", field).ok().flatten();
    let authored = numbers(number("metersPerUnit")).first().copied();
    let up_token = token(number("upAxis"));
    let unit = options.unit.or(authored).unwrap_or(0.01);
    let z_up = options.up.map_or(up_token == "Z", |u| u == Up::Z);
    let mut reader = Reader { stage: &stage, model: Model { format: "usd", ..Default::default() }, materials: HashMap::new(), channels: Vec::new() };
    let root = stage.prim("/").map_err(|e| e.to_string())?;
    for child in root.children().map_err(|e| e.to_string())? {
        reader.walk(&child, None, 0)?;
    }
    let mut model = reader.model;
    let start = reader.channels.iter().map(|c| c.0[0]).fold(f64::INFINITY, f64::min);
    let rate = stage.time_codes_per_second();
    if !reader.channels.is_empty() {
        if !(rate > 0.0 && rate.is_finite()) {
            return Err(format!("{rate} time codes in a second is not a speed"));
        }
        let channels = reader.channels.into_iter().map(|(times, c)| Channel { times: times.iter().map(|t| ((t - start) / rate) as f32).collect(), ..c });
        model.clips.push(Clip { name: "animation".into(), channels: channels.collect() });
    }
    model.units = format!("1 file unit = {unit} m, {} up", if z_up { "Z" } else { "Y" });
    model.add_root(unit, z_up);
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usd_load_records_file_read_for_stamp() {
        let dir = std::env::temp_dir().join(format!("reze-io-usd-stamp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tiny.usda");
        std::fs::write(
            &path,
            "#usda 1.0\n(\n    upAxis = \"Y\"\n    metersPerUnit = 1\n)\ndef Mesh \"T\" {\n    int[] faceVertexCounts = [3]\n    int[] faceVertexIndices = [0, 1, 2]\n    point3f[] points = [(0, 0, 0), (1, 0, 0), (0, 1, 0)]\n}\n",
        )
        .unwrap();
        let (res, read) = reze_files::noting(|| load(&path, Options::default()));
        res.expect("valid usda should load");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
        assert!(
            read.values().any(Option::is_some),
            "usd::load did not record file digest via reze_files::used (causes empty stamp)"
        );
    }
}
