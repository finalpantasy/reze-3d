//! Physics shapes (cloth, drape, flag, rope, cable, chain, swing, drop) and their animations.

use std::collections::BTreeMap;
use std::rc::Rc;

use reze_sim::{cloth, rigid, rope, solid::World, Mesh, Pose, Rotation, Vector};
use reze_types::MeshData;
use serde_json::{json, Value};

use super::{dim_name, Mat, Piece, Res, Shape, Val, IDENTITY};
use crate::parse::{Dim, LENGTH, PLAIN};

/// What moves a piece, in the space of its recipe (before its placement).
pub enum Anim {
    /// The piece moves as one body about `pivot`.
    Node { clip: String, pivot: Vector, keys: Vec<Pose>, end_s: f64 },
    /// The piece bends with bones.
    Skin {
        clip: String,
        duration: f64,
        bones: Vec<Vector>,
        /// (rest point, four bones, weights)
        points: Vec<(Vector, [u16; 4], [f32; 4])>,
        keys: Vec<Vec<Pose>>,
    },
}

/// 30 keys a second.
const KEY: f64 = 1.0 / 30.0;

// ---------- placement of animations ----------

fn apply(m: &Mat, p: Vector) -> Vector {
    let p = [p.x as f64, p.y as f64, p.z as f64];
    let row = |i: usize| (m[i * 4] * p[0] + m[i * 4 + 1] * p[1] + m[i * 4 + 2] * p[2] + m[i * 4 + 3]) as f32;
    Vector::new(row(0), row(1), row(2))
}

/// A turn as seen after the placement `m`.
fn turned(m: &Mat, q: Rotation) -> Rotation {
    use reze_sim::Vector as V;
    let col = |j: usize| V::new(m[j] as f32, m[4 + j] as f32, m[8 + j] as f32).normalize_or_zero();
    let a = [col(0), col(1), col(2)];
    let rows = |v: V| V::new(a[0].dot(v), a[1].dot(v), a[2].dot(v));
    let full = |v: V| a[0] * v.x + a[1] * v.y + a[2] * v.z;
    let axis = |v: V| full(q * rows(v));
    let (x, y, z) = (axis(V::X), axis(V::Y), axis(V::Z));
    // columns of A R A^T
    Rotation::from_mat3(&reze_sim::Matrix::from_cols(x, y, z)).normalize()
}

fn placed(m: &Mat, k: &Pose) -> Pose {
    Pose { at: apply(m, k.at), turn: turned(m, k.turn) }
}

impl Anim {
    pub fn placed(&self, m: &Mat) -> Anim {
        let keys = |k: &[Pose]| k.iter().map(|k| placed(m, k)).collect::<Vec<_>>();
        match self {
            Anim::Node { clip, pivot, keys: k, end_s } => {
                Anim::Node { clip: clip.clone(), pivot: apply(m, *pivot), keys: keys(k), end_s: *end_s }
            }
            Anim::Skin { clip, bones, points, keys: k, duration } => Anim::Skin {
                clip: clip.clone(),
                duration: *duration,
                bones: bones.iter().map(|b| apply(m, *b)).collect(),
                points: points.iter().map(|p| (apply(m, p.0), p.1, p.2)).collect(),
                keys: k.iter().map(|k| keys(k)).collect(),
            },
        }
    }
}

// ---------- meshes in and out ----------

fn mesh_of(p: &Piece) -> Res<Mesh> {
    let d = data_of(p.recipe())?;
    Ok(Mesh { v: d.positions.iter().map(|p| Vector::from_array(*p)).collect(), t: d.indices })
}

fn data_of(mut recipe: Value) -> Res<MeshData> {
    crate::places::strip(&mut recipe);
    let op = serde_json::from_value(recipe).map_err(|e| format!("could not read a shape: {e}"))?;
    Ok(reze_geom::eval_geom_op(&op, false).map_err(|e| e.to_string())?.0)
}

fn meshes(s: &[Piece]) -> Res<Vec<Mesh>> {
    s.iter().filter(|p| p.extra.is_none()).map(mesh_of).collect()
}

/// A mesh as a piece, smooth where faces meet gently and sharp where they don't.
fn piece_of(m: &Mesh, uvs: &[[f32; 2]], material: Option<usize>) -> Piece {
    let face: Vec<Vector> = m
        .t
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| m.v[i as usize]);
            (b - a).cross(c - a)
        })
        .collect();
    let mut around: Vec<Vec<usize>> = vec![Vec::new(); m.v.len()];
    for (k, t) in m.t.iter().enumerate() {
        t.iter().for_each(|&i| around[i as usize].push(k));
    }
    let limit = (super::CREASE_DEG as f32 + 20.0).to_radians().cos();
    let (mut positions, mut normals, mut tex) = (Vec::new(), Vec::new(), Vec::new());
    let mut made: std::collections::HashMap<(u32, [i32; 3]), u32> = Default::default();
    let indices: Vec<[u32; 3]> = m
        .t
        .iter()
        .enumerate()
        .map(|(k, t)| {
            let mine = face[k].normalize_or_zero();
            t.map(|i| {
                let n: Vector = around[i as usize]
                    .iter()
                    .filter(|&&j| face[j].normalize_or_zero().dot(mine) > limit)
                    .map(|&j| face[j])
                    .sum();
                let n = n.try_normalize().or_else(|| mine.try_normalize()).unwrap_or(Vector::Y);
                let key = (i, [n.x, n.y, n.z].map(|c| (c * 1000.0).round() as i32));
                *made.entry(key).or_insert_with(|| {
                    positions.push(m.v[i as usize].to_array());
                    normals.push(n.to_array());
                    tex.push(uvs.get(i as usize).copied().unwrap_or([0.0; 2]));
                    positions.len() as u32 - 1
                })
            })
        })
        .collect();
    let (lo, hi) = m.bounds();
    let data = MeshData { mat_slots: vec![0; indices.len()], positions, indices, normals, uvs: tex, ..Default::default() };
    let d = |v: Vector| [v.x as f64, v.y as f64, v.z as f64];
    let mut p = Piece::new(json!({"op": "raw_mesh", "mesh": data}), d(lo), d(hi));
    p.material = material;
    p
}

fn fabric_of(name: Option<String>) -> Res<cloth::Fabric> {
    let Some(name) = name else { return Ok(cloth::FABRICS[0]) };
    cloth::fabric(&name).ok_or(format!(
        "drape: no fabric called \"{name}\"; use {}",
        cloth::FABRICS.map(|f| f.name).join(", ")
    ))
}

/// The four corners of a `cloth(...)` wherever it has been moved, and its point spacing. The
/// cloth's UVs still say where each point sits on the flat sheet.
fn corners_of(p: &Piece) -> Res<([Vector; 4], f32)> {
    let d = data_of(p.recipe())?;
    let not = || "drape: the first value should be a sheet from cloth(width, depth)".to_string();
    if d.uvs.len() != d.positions.len() || d.uvs.len() < 4 {
        return Err(not());
    }
    let [us, vs] = [0, 1].map(|k| {
        let mut list: Vec<f32> = d.uvs.iter().map(|u| u[k]).collect();
        list.sort_by(f32::total_cmp);
        list.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
        list
    });
    let at = |u: f32, v: f32| {
        d.uvs
            .iter()
            .position(|t| (t[0] - u).abs() < 1e-5 && (t[1] - v).abs() < 1e-5)
            .map(|i| Vector::from_array(d.positions[i]))
            .ok_or_else(not)
    };
    let (u0, u1, v0, v1) = (us[0], us[us.len() - 1], vs[0], vs[vs.len() - 1]);
    let c = [at(u0, v0)?, at(u1, v0)?, at(u0, v1)?, at(u1, v1)?];
    let spacing = c[0].distance(c[1]) / (us.len().max(2) - 1) as f32;
    Ok((c, spacing))
}

/// A flat sheet's UVs are its own size in meters, so a pattern drapes with the cloth.
fn flat_uvs(m: &Mesh) -> Vec<[f32; 2]> {
    m.v.iter().map(|p| [p.x, p.z]).collect()
}

// ---------- the builtins ----------

struct Args {
    name: &'static str,
    v: std::vec::IntoIter<Val>,
    n: usize,
}

impl Args {
    fn next(&mut self, what: &str) -> Res<Val> {
        self.n += 1;
        self.v.next().ok_or(format!("{} needs more values: {what} is missing", self.name))
    }
    fn shape(&mut self, what: &str) -> Res<Shape> {
        match self.next(what)? {
            Val::Shape(s) => Ok(s),
            _ => Err(format!("{}: value {} should be a shape ({what})", self.name, self.n)),
        }
    }
    fn num(&mut self, what: &str, dim: Dim) -> Res<f32> {
        match self.next(what)? {
            Val::Num(x, d) if d == dim || (x == 0.0 && d == PLAIN) => Ok(x as f32),
            _ => Err(format!("{}: value {} should be {} ({what})", self.name, self.n, dim_name(dim))),
        }
    }
    fn number_or(&mut self, dim: Dim, or: f32) -> Res<f32> {
        match self.v.as_slice().first() {
            Some(Val::Num(..)) => self.num("a number", dim),
            _ => Ok(or),
        }
    }
    fn text(&mut self) -> Option<String> {
        match self.v.as_slice().first() {
            Some(Val::Text(t)) => {
                let t = t.clone();
                self.v.next();
                self.n += 1;
                Some(t)
            }
            _ => None,
        }
    }
    fn points(&mut self) -> Res<Vec<Vector>> {
        let mut out = Vec::new();
        while self.v.len() > 0 {
            out.push(Vector::new(
                self.num("x of a point", LENGTH)?,
                self.num("y of a point", LENGTH)?,
                self.num("z of a point", LENGTH)?,
            ));
        }
        Ok(out)
    }
    fn done(&mut self) -> Res<()> {
        match self.v.len() {
            0 => Ok(()),
            _ => Err(format!("{}: too many values", self.name)),
        }
    }
}

fn shape(p: Vec<Piece>) -> Res<Val> {
    Ok(Val::Shape(p.into()))
}

fn positive(name: &str, x: &[f32]) -> Res<()> {
    if x.iter().all(|x| *x > 0.0 && x.is_finite()) {
        Ok(())
    } else {
        Err(format!("{name}: sizes and times must be more than zero"))
    }
}

const POKES: &str = "NAME: something it rests on pokes through; make that part thicker or move it";

pub const NAMES: [&str; 8] = ["cloth", "drape", "flag", "rope", "cable", "chain", "swing", "drop"];

// Drape replaces the mesh. An animated drop emits its own mesh and clip,
// in addition to any imported rig. Colliders and final placements are safe.
fn static_source(name: &str, pieces: &[Piece]) -> Res<()> {
    if pieces.iter().any(|p| p.imported_rig.is_some()) {
        return Err(format!("{name} cannot replace an imported rig or animation. Use still() before {name} or import(..., rig: false)"));
    }
    Ok(())
}

/// `notes` gets what the person should know about a result that is still usable.
pub(super) fn call(name: &str, v: Vec<Val>, notes: &mut Vec<String>) -> Res<Val> {
    let name = NAMES.iter().find(|n| **n == name).copied().unwrap_or("sim");
    // a point counts as its three numbers
    let v: Vec<Val> = v
        .into_iter()
        .flat_map(|x| match x {
            Val::Spot(p, d, _) => p.map(|n| Val::Num(n, d)).to_vec(),
            x => vec![x],
        })
        .collect();
    let mut a = Args { name, v: v.into_iter(), n: 0 };
    match name {
        "cloth" => {
            let (w, d) = (a.num("width", LENGTH)?, a.num("depth", LENGTH)?);
            let spacing = a.number_or(LENGTH, 0.04)?;
            a.done()?;
            positive(name, &[w, d, spacing])?;
            let m = cloth::sheet(w, d, spacing)?;
            shape(vec![piece_of(&m, &flat_uvs(&m), None)])
        }
        "drape" => {
            let sheet = a.shape("the cloth")?;
            let over = a.shape("what it falls on, or nothing()")?;
            let time = a.num("seconds", PLAIN)?;
            let mut fabric = fabric_of(a.text())?;
            // ties come in threes, so one value over is the thickness
            if a.v.len() % 3 == 1 {
                fabric.thick = a.num("thickness", LENGTH)?;
            }
            let ties = a.points()?;
            positive(name, &[time, fabric.thick])?;
            if sheet.is_empty() {
                return Err("drape: there is no cloth".into());
            }
            static_source(name, &sheet)?;
            let world = World::new(&meshes(&over)?)?;
            let mut out = Vec::new();
            for p in sheet.iter().filter(|p| p.extra.is_none()) {
                let (corners, spacing) = corners_of(p)?;
                let done = cloth::drape(corners, &world, time, (spacing * 1.25).clamp(0.02, 0.12), fabric, &ties)?;
                if world.pierces_sheet(&done.mid, &ties) {
                    notes.push(POKES.replace("NAME", name) + ", or give the cloth a smaller spacing");
                }
                let (solid, from) = done.solid();
                // the pattern is measured on the flat cloth
                let per_meter = p.core["scale"].as_f64().unwrap_or(1.0) as f32;
                let uvs: Vec<[f32; 2]> = from.iter().map(|&i| done.flat[i as usize].map(|c| c * per_meter)).collect();
                out.push(piece_of(&solid, &uvs, p.material));
            }
            shape(out)
        }
        "flag" => {
            let (w, h) = (a.num("width", LENGTH)?, a.num("height", LENGTH)?);
            let time = a.num("seconds", PLAIN)?;
            let wind = a.number_or(PLAIN, 7.0)?;
            // a fabric name, then a clip name; either may be left out
            let (mut fabric, mut clip) = (None, None);
            while let Some(t) = a.text() {
                match cloth::fabric(&t) {
                    Some(f) if fabric.is_none() => fabric = Some(f),
                    _ if clip.is_none() => clip = Some(t),
                    _ => return Err("flag: too many names; give a fabric and a clip".into()),
                }
            }
            // flags are light cloth
            let fabric = fabric.unwrap_or(cloth::FABRICS[1]);
            a.done()?;
            positive(name, &[w, h, time, wind])?;
            let f = cloth::flag(w, h, time, wind, fabric)?;
            // still flags stand where the wind left them; moving ones rest flat
            let sheet = if clip.is_some() { &f.rest } else { &f.last };
            let (solid, from) = sheet.solid();
            let uvs: Vec<[f32; 2]> = from
                .iter()
                .map(|&i| {
                    let [u, v] = f.rest.flat[i as usize];
                    [u, -v]
                })
                .collect();
            let mut p = piece_of(&solid, &uvs, None);
            if let Some(clip) = clip {
                let points = from
                    .iter()
                    .enumerate()
                    .map(|(k, &i)| (solid.v[k], f.weights[i as usize].0, f.weights[i as usize].1))
                    .collect();
                p.anim = Some(Rc::new(Anim::Skin {
                    clip, bones: f.bones, points, keys: f.keys, duration: time as f64,
                }));
            }
            shape(vec![p])
        }
        "rope" | "cable" | "chain" => {
            let r = a.num(if name == "chain" { "wire diameter" } else { "radius" }, LENGTH)?;
            let length = a.num("length", LENGTH)?;
            let over = a.shape("what it rests on, or nothing()")?;
            let points = a.points()?;
            positive(name, &[r, length])?;
            let world = World::new(&meshes(&over)?)?;
            let link = rope::Link::new(r);
            let h = rope::Hang {
                points: &points,
                length,
                spacing: match name {
                    "chain" => link.pitch,
                    _ => (r * 3.0).max(length / 300.0).max(0.015),
                },
                margin: if name == "chain" { link.margin() } else { r + 0.001 },
                stiffness: if name == "cable" { 0.8 } else { 0.0 },
            };
            let line = rope::hang(&h, &world, 6.0)?;
            if world.pierces_line(&line, &points) {
                notes.push(POKES.replace("NAME", name));
            }
            if name != "chain" {
                let sides = if r < 0.002 { 5 } else if r < 0.008 { 8 } else { 14 };
                return shape(vec![piece_of(&rope::tube(&line, r, sides), &[], None)]);
            }
            if line.len() > 600 {
                return Err("chain: more than 600 links; use thicker wire".into());
            }
            let one = piece_of(&link.mesh(8), &[], None);
            let links = rope::link_poses(&line)
                .iter()
                .map(|k| one.moved(&rigid_matrix(k, Vector::ZERO)))
                .collect();
            shape(links)
        }
        "swing" => {
            let r = a.num("radius", LENGTH)?;
            let length = a.num("length", LENGTH)?;
            let time = a.num("seconds", PLAIN)?;
            let wind = a.num("wind push", PLAIN)?;
            let clip = a.text().ok_or("swing: the fifth value is the clip name in quotes")?;
            let points = a.points()?;
            positive(name, &[r, length, time])?;
            let h = rope::Hang {
                points: &points,
                length,
                spacing: (r * 3.0).max(length / 80.0),
                margin: r,
                stiffness: 0.0,
            };
            let frames = rope::swing(&h, time, wind)?;
            let rest = &frames[0];
            let tube = rope::tube(rest, r, 10);
            let step = (rest.len() - 1).div_ceil(24).max(1);
            let mut at: Vec<usize> = (0..rest.len() - 1).step_by(step).collect();
            at.push(rest.len() - 1);
            let points = tube
                .v
                .iter()
                .enumerate()
                .map(|(k, v)| {
                    let i = k / 10;
                    let b = at.windows(2).position(|w| i <= w[1]).unwrap_or(at.len() - 2);
                    let t = (i - at[b]) as f32 / (at[b + 1] - at[b]) as f32;
                    (*v, [b as u16, b as u16 + 1, 0, 0], [1.0 - t, t, 0.0, 0.0])
                })
                .collect();
            let dir = |f: &[Vector], i: usize| {
                (f[(i + 1).min(f.len() - 1)] - f[i.saturating_sub(1)]).try_normalize().unwrap_or(Vector::X)
            };
            let keys = at
                .iter()
                .map(|&i| {
                    frames
                        .iter()
                        .map(|f| Pose { at: f[i], turn: Rotation::from_rotation_arc(dir(rest, i), dir(f, i)) })
                        .collect()
                })
                .collect();
            let bones = at.iter().map(|&i| rest[i]).collect();
            let mut p = piece_of(&tube, &[], None);
            p.anim = Some(Rc::new(Anim::Skin { clip, bones, points, keys, duration: time as f64 }));
            shape(vec![p])
        }
        "drop" => {
            let parts = a.shape("the parts")?;
            let onto = a.shape("what they land on, or nothing()")?;
            let time = a.number_or(PLAIN, 6.0)?;
            let clip = a.text();
            a.done()?;
            positive(name, &[time])?;
            if clip.is_some() {
                static_source(name, &parts)?;
            }
            fall(&parts, &onto, time, clip)
        }
        _ => Err(format!("I don't know how to '{name}'")),
    }
}

/// The placement that carries a point `center` of the start to the pose `k`.
fn rigid_matrix(k: &Pose, center: Vector) -> Mat {
    let q = [k.turn.x as f64, k.turn.y as f64, k.turn.z as f64, k.turn.w as f64];
    let l = q.iter().map(|x| x * x).sum::<f64>().sqrt();
    let [x, y, z, w] = q.map(|v| v / l);
    let mut m = IDENTITY;
    let r = [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ];
    let c = [center.x as f64, center.y as f64, center.z as f64];
    let at = [k.at.x as f64, k.at.y as f64, k.at.z as f64];
    for i in 0..3 {
        for j in 0..3 {
            m[i * 4 + j] = r[i][j];
        }
        m[i * 4 + 3] = at[i] - (0..3).map(|j| r[i][j] * c[j]).sum::<f64>();
    }
    m
}

/// Solids that touch or overlap fall as one body.
fn fall(parts: &[Piece], onto: &[Piece], time: f32, clip: Option<String>) -> Res<Val> {
    // lights and mounting points stay where they are
    let extras: Vec<Piece> = parts.iter().filter(|p| p.extra.is_some()).cloned().collect();
    let parts: Vec<Piece> = parts.iter().filter(|p| p.extra.is_none()).cloned().collect();
    let parts = &parts[..];
    let all = meshes(parts)?;
    let boxes: Vec<(Vector, Vector)> = all.iter().map(Mesh::bounds).collect();
    let mut group: Vec<usize> = (0..all.len()).collect();
    fn root(g: &mut [usize], mut i: usize) -> usize {
        while g[i] != i {
            g[i] = g[g[i]];
            i = g[i];
        }
        i
    }
    for i in 0..all.len() {
        for j in 0..i {
            let near = Vector::splat(0.0005);
            let ((a, b), (c, d)) = (boxes[i], boxes[j]);
            if (a - near).cmple(d).all() && (c - near).cmple(b).all() && rigid::touching(&all[i], &all[j]) {
                let (x, y) = (root(&mut group, i), root(&mut group, j));
                group[x.max(y)] = x.min(y);
            }
        }
    }
    let mut bodies: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..all.len() {
        bodies.entry(root(&mut group, i)).or_default().push(i);
    }
    let list: Vec<rigid::Body> = bodies
        .values()
        .map(|ids| rigid::Body { meshes: ids.iter().map(|&i| all[i].clone()).collect() })
        .collect();
    let done = rigid::drop(&list, &meshes(onto)?, time)?;
    let mut out: Vec<Piece> = parts.to_vec();
    for (b, ids) in bodies.values().enumerate() {
        let center = done.centers[b];
        let keys = &done.keys[b];
        match &clip {
            Some(clip) => {
                let anim = Rc::new(Anim::Node {
                    clip: clip.clone(), pivot: center, keys: keys.clone(), end_s: done.end_s,
                });
                for &i in ids {
                    let mut p = parts[i].settled();
                    p.anim = Some(anim.clone());
                    out[i] = p;
                }
            }
            None => {
                let m = rigid_matrix(&keys[keys.len() - 1], center);
                for &i in ids {
                    out[i] = parts[i].moved(&m);
                }
            }
        }
    }
    out.extend(extras);
    shape(out)
}

// ---------- commands for moving pieces ----------

/// Clips gathered while the parts are written: name to (length, tracks).
pub type Clips = BTreeMap<String, (f64, Vec<Value>)>;

fn add_tracks(
    clips: &mut Clips, clip: &str, target: &str, keys: &[Pose], origin: Vector,
    time: impl Fn(usize) -> f64,
) {
    let c = clips.entry(clip.to_string()).or_insert((0.0, Vec::new()));
    c.0 = c.0.max(time(keys.len() - 1));
    let mut last = Rotation::IDENTITY;
    let (mut at, mut turn) = (Vec::new(), Vec::new());
    for (i, k) in keys.iter().enumerate() {
        let p = k.at - origin;
        at.push(json!({"time_s": time(i), "value": [p.x, p.y, p.z]}));
        // the same turn, on the side nearest the key before it
        let q = if k.turn.dot(last) < 0.0 { -k.turn } else { k.turn };
        last = q;
        turn.push(json!({"time_s": time(i), "value": [q.x, q.y, q.z, q.w]}));
    }
    c.1.push(json!({"node_id": target, "path": "translation", "keyframes": at}));
    c.1.push(json!({"node_id": target, "path": "rotation", "keyframes": turn}));
}

/// Writes the nodes, meshes, bones and tracks of the moving pieces of one part.
pub fn moving(
    part: &str,
    pivot: [f64; 3],
    pieces: &[Piece],
    material: &dyn Fn(Option<usize>) -> String,
    out: &mut Vec<Value>,
    clips: &mut Clips,
) -> Res<()> {
    let mut groups: Vec<(&Rc<Anim>, Mat, Vec<&Piece>)> = Vec::new();
    for p in pieces {
        let Some(a) = &p.anim else { continue };
        match groups.iter_mut().find(|g| Rc::ptr_eq(g.0, a) && g.1 == p.place) {
            Some(g) => g.2.push(p),
            None => groups.push((a, p.place, vec![p])),
        }
    }
    let origin = Vector::new(pivot[0] as f32, pivot[1] as f32, pivot[2] as f32);
    let mut taken = std::collections::HashSet::new();
    for (n, (anim, place, pieces)) in groups.into_iter().enumerate() {
        let anim = anim.placed(&place);
        let mut looks: Vec<Option<usize>> = Vec::new();
        pieces.iter().for_each(|p| {
            if !looks.contains(&p.material) {
                looks.push(p.material)
            }
        });
        let merged = |m: Option<usize>| {
            let mut ops: Vec<Value> = pieces.iter().filter(|p| p.material == m).map(|p| p.recipe()).collect();
            if ops.len() == 1 {
                ops.remove(0)
            } else {
                json!({"op": "merge", "ops": ops})
            }
        };
        match &anim {
            Anim::Node { clip, pivot: center, keys, end_s } => {
                let id = format!("{part}_{clip}{n}");
                let d = *center - origin;
                out.push(json!({"op": "create_node", "id": id, "parent": part, "translation": [d.x, d.y, d.z]}));
                for m in looks {
                    let mesh = crate::emit::free(&mut taken, &format!("{id}_{}", crate::emit::word(&material(m))));
                    let recipe = json!({"op": "transform", "translation": [-center.x, -center.y, -center.z], "inner": merged(m)});
                    out.push(json!({"op": "create_mesh", "id": mesh, "material_id": material(m), "recipe": recipe}));
                    out.push(json!({"op": "create_node", "id": mesh.clone(), "parent": id, "mesh_id": mesh}));
                }
                add_tracks(clips, clip, &id, keys, origin, |i| (i as f64 * KEY).min(*end_s));
            }
            Anim::Skin { clip, bones, points, keys, duration } => {
                let skel = format!("{part}_{clip}{n}_bones");
                let joints: Vec<Value> = bones
                    .iter()
                    .enumerate()
                    .map(|(i, b)| json!({"name": format!("{skel}{i}"), "translation": [b.x, b.y, b.z]}))
                    .collect();
                out.push(json!({"op": "create_skeleton", "id": skel, "joints": joints}));
                for m in looks {
                    let mesh = crate::emit::free(&mut taken, &format!("{part}_{clip}{n}_{}", crate::emit::word(&material(m))));
                    let recipe = merged(m);
                    let data = data_of(recipe.clone())?;
                    let near: Vec<usize> = data
                        .positions
                        .iter()
                        .map(|v| {
                            let v = Vector::from_array(*v);
                            (0..points.len())
                                .min_by(|&a, &b| points[a].0.distance_squared(v).total_cmp(&points[b].0.distance_squared(v)))
                                .unwrap_or(0)
                        })
                        .collect();
                    let j: Vec<[u16; 4]> = near.iter().map(|&i| points[i].1).collect();
                    let w: Vec<[f32; 4]> = near.iter().map(|&i| points[i].2).collect();
                    let node = mesh.clone();
                    out.push(json!({"op": "create_mesh", "id": mesh, "material_id": material(m), "recipe": recipe}));
                    out.push(json!({"op": "create_node", "id": node, "mesh_id": mesh}));
                    out.push(json!({"op": "bind_skin", "node_id": node, "skeleton_id": skel, "mode": {"mode": "explicit", "joints": j, "weights": w}}));
                }
                for (i, k) in keys.iter().enumerate() {
                    let time = |j: usize| *duration * (j as f64 / (k.len() - 1) as f64);
                    add_tracks(clips, clip, &format!("{skel}::{skel}{i}"), k, Vector::ZERO, time);
                }
            }
        }
    }
    Ok(())
}

/// Adds the clips, then carries out the `spring` lines.
pub fn finish(commands: &mut Vec<Value>, clips: Clips) -> Res<()> {
    for (id, (duration, tracks)) in clips {
        commands.push(json!({"op": "create_clip", "id": id, "duration_s": duration, "tracks": tracks}));
    }
    let mut springs = Vec::new();
    commands.retain(|c| {
        let spring = c["op"] == "spring";
        if spring {
            springs.push(c.clone());
        }
        !spring
    });
    for s in &springs {
        reze_sim::spring::apply(commands, s)?;
    }
    Ok(())
}

#[test]
fn physics_tracks_include_the_requested_endpoint() {
    for (source, end) in [
        (r#"show drop(box(1m,1m,1m) |> move(0,1m,0),nothing(),0.125,"c")"#, 0.125),
        (r#"show flag(2cm,2cm,0.55,1,"c")"#, 0.55),
        (r#"show swing(1cm,1m,0.55,1,"c",0,1m,0,1m,1m,0)"#, 0.55),
    ] {
        let commands = crate::compile(source, &[]).unwrap();
        let clip = commands.iter().find(|c| c["op"] == "create_clip").unwrap();
        assert!((clip["duration_s"].as_f64().unwrap() - end).abs() < 1e-6);
        for track in clip["tracks"].as_array().unwrap() {
            let keys = track["keyframes"].as_array().unwrap();
            let last = keys.last().unwrap();
            assert_eq!(last["time_s"], clip["duration_s"]);
            if end == 0.125 {
                assert_eq!(keys.len(), 5);
                assert_eq!(keys[3]["time_s"], 0.1);
            } else {
                assert_eq!(last["value"], keys[0]["value"]);
            }
        }
    }
}

#[test]
fn a_part_too_thin_for_the_cloth_is_a_warning_and_an_ordinary_one_is_not() {
    let notes = |under: &str, spacing: &str| {
        let source = format!("show cloth(60cm, 60cm, {spacing}) |> move(0,40cm,0) |> drape({under}, 1.5)");
        crate::compile_in(&source, &[], std::path::Path::new(".")).unwrap().notes
    };
    assert_eq!(notes("box(20cm,20cm,20cm) |> move(0,10cm,0)", "4cm"), Vec::<String>::new());
    // points further apart than the box can hold up let its corners through
    assert_eq!(notes("box(20cm,20cm,20cm) |> move(0,10cm,0)", "10cm").len(), 1);
    let thin = notes("box(1mm,60cm,1mm) |> move(3cm,30cm,2cm)", "4cm");
    assert!(thin.len() == 1 && thin[0].contains("pokes through"), "{thin:?}");
}
