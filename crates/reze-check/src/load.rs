//! A .glb as rigid groups that move against each other.
//!
//! All corners are stored in the world position of the rest pose, so a group's pose is simply how
//! far it has moved from there, and hinge points and axes are plain world coordinates.

mod attributes;
#[cfg(test)]
mod instance_tests;
mod instances;
mod lods;
mod names;

use std::collections::HashMap;

use glam::{DMat3, DMat4, DQuat, DVec3};
use reze_qa::glb::{self, ParsedGlb};

use self::attributes::Attribute;
use crate::skin::{Bone, Skin};
use serde::Deserialize;
use serde_json::Value;

pub type Rigid = (DQuat, DVec3);
pub const STILL: Rigid = (DQuat::IDENTITY, DVec3::ZERO);
pub fn put(g: Rigid, p: DVec3) -> DVec3 {
    g.0 * p + g.1
}
pub fn after(a: Rigid, b: Rigid) -> Rigid {
    ((a.0 * b.0).normalize(), a.0 * b.1 + a.1)
}
pub fn undo(g: Rigid) -> Rigid {
    let q = g.0.conjugate();
    (q, -(q * g.1))
}

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct Notes {
    pub parts: Vec<PartNote>,
    pub pins: Vec<PinNote>,
    pub rams: Vec<RamNote>,
    pub touch: Vec<TouchNote>,
    pub clips: Vec<ClipNote>,
    pub tracks: Vec<TrackNote>,
}
/// Links on a closed path. Each may end a loop where another one began.
#[derive(Deserialize, Clone, Debug)]
pub struct TrackNote {
    pub name: String,
    pub links: Vec<LinkNote>,
    /// How much two pins of a link close up on the tightest wheel, in meters.
    #[serde(default)]
    pub slack: f64,
}
#[derive(Deserialize, Clone, Debug)]
pub struct LinkNote {
    pub name: String,
    pub turn: [f64; 4],
}
#[derive(Deserialize, Clone, Debug)]
pub struct PartNote {
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    pub kind: String,
    pub at: [f64; 3],
    #[serde(default)]
    pub axis: Option<[f64; 3]>,
    /// Moved by a drive, pin or ram, not by a clip.
    #[serde(default)]
    pub led: bool,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}
impl PartNote {
    pub fn moves(&self) -> bool {
        !matches!(self.kind.as_str(), "none" | "fixed")
    }
}
#[derive(Deserialize, Clone, Debug)]
pub struct PinNote {
    pub a: String,
    pub b: String,
    pub at: [f64; 3],
}
#[derive(Deserialize, Clone, Debug)]
pub struct RamNote {
    pub a: String,
    pub b: String,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}
#[derive(Deserialize, Clone, Debug)]
pub struct TouchNote {
    pub a: String,
    pub b: String,
    #[serde(default)]
    pub on: Option<String>,
    #[serde(default)]
    pub near: Option<[f64; 3]>,
    #[serde(default)]
    pub axis: Option<[f64; 3]>,
    #[serde(default)]
    pub within: Option<f64>,
}
#[derive(Deserialize, Clone, Debug)]
pub struct ClipNote {
    pub name: String,
    #[serde(default, rename = "loop")]
    pub repeats: bool,
}

/// A node that moves by itself.
pub struct Mover {
    pub node: usize,
    pub parent: Option<usize>,
    pub name: String,
    /// The hinge point in the rest pose.
    pub pivot: DVec3,
    pub note: Option<PartNote>,
}

#[derive(Default)]
pub struct Course<T> {
    pub t: Vec<f64>,
    pub v: Vec<T>,
    pub step: bool,
    /// Speed over each gap between keys.
    pub rate: Vec<f64>,
}
impl<T: Copy> Course<T> {
    pub fn at(&self, t: f64, zero: T, mix: impl Fn(T, T, f64) -> T) -> T {
        let n = self.t.partition_point(|k| *k <= t);
        match (n, n == self.t.len()) {
            (_, true) => self.v.last().copied().unwrap_or(zero),
            (0, _) => self.v[0],
            _ if self.step => self.v[n - 1],
            _ => {
                let (a, b) = (self.t[n - 1], self.t[n]);
                mix(self.v[n - 1], self.v[n], (t - a) / (b - a))
            }
        }
    }
    pub fn top_rate(&self, t0: f64, t1: f64) -> f64 {
        if self.rate.is_empty() {
            return 0.0;
        }
        let a = self.t.partition_point(|k| *k <= t0).saturating_sub(1).min(self.rate.len() - 1);
        let b = self.t.partition_point(|k| *k < t1).clamp(a + 1, self.rate.len().max(a + 1));
        self.rate[a..b.min(self.rate.len())].iter().fold(0.0, |m, r| r.max(m))
    }
}

/// How one mover travels in one clip, measured from the rest pose.
#[derive(Default)]
pub struct Travel {
    pub shift: Course<DVec3>,
    pub turn: Course<DQuat>,
    /// The one axis it turns about in this clip, if there is one.
    pub axis: Option<DVec3>,
    /// The one line it slides along, if there is one and it does not turn on the way.
    pub way: Option<DVec3>,
    /// When it is switched off (size zero): from, to.
    pub off: Vec<(f64, f64)>,
    /// It gets another size than at rest, which its triangles do not follow.
    pub resized: bool,
}
impl Travel {
    pub fn shift_at(&self, t: f64) -> DVec3 {
        self.shift.at(t, DVec3::ZERO, |a, b, u| a.lerp(b, u))
    }
    pub fn turn_at(&self, t: f64) -> DQuat {
        self.turn.at(t, DQuat::IDENTITY, |a, b, u| a.slerp(b, u).normalize())
    }
}

pub struct Clip {
    pub name: String,
    pub length: f64,
    pub repeats: bool,
    pub travel: Vec<Option<Travel>>,
    /// Moments where something jumps.
    pub jumps: Vec<f64>,
}

#[derive(Default)]
pub struct Soup {
    pub tris: Vec<[DVec3; 3]>,
    pub part: Vec<u32>,
}

pub struct Model {
    pub notes: Notes,
    pub part_names: Vec<String>,
    pub movers: Vec<Mover>,
    /// Triangles of group 0 (everything that stands still) and then of each mover.
    pub soups: Vec<Soup>,
    pub clips: Vec<Clip>,
    pub skipped: Vec<String>,
    pub skins: Vec<Skin>,
    pub flaws: Vec<Flaw>,
    pub shown: Vec<Shown>,
}

/// A mesh of the file that is looked at, on which part, and where its first copy stands.
pub struct Shown {
    pub mesh: usize,
    pub part: u32,
    pub world: DMat4,
}

/// Bad triangles of one part: without area, or facing the other way than their normals.
pub struct Flaw {
    pub part: u32,
    pub flipped: bool,
    pub count: usize,
    pub at: DVec3,
}

impl Model {
    /// Pose of a mover's group at `t`.
    pub fn pose(&self, clip: &Clip, mover: Option<usize>, t: f64) -> Rigid {
        let Some(m) = mover else { return STILL };
        let up = self.pose(clip, self.movers[m].parent, t);
        let Some(tr) = &clip.travel[m] else { return up };
        let (q, o, p) = (tr.turn_at(t), tr.shift_at(t), self.movers[m].pivot);
        after(up, (q, p + o - q * p))
    }
    /// Whether a mover is switched off at `t`, itself or by what carries it.
    pub fn is_off(&self, clip: &Clip, mut mover: Option<usize>, t: f64) -> bool {
        while let Some(m) = mover {
            if clip.travel[m].as_ref().is_some_and(|tr| tr.off.iter().any(|(a, b)| (*a..*b).contains(&t))) {
                return true;
            }
            mover = self.movers[m].parent;
        }
        false
    }
    pub fn chain(&self, mut mover: Option<usize>) -> Vec<usize> {
        let mut out = Vec::new();
        while let Some(m) = mover {
            out.push(m);
            mover = self.movers[m].parent;
        }
        out
    }
    pub fn mover_of(&self, part: &str) -> Option<usize> {
        // a part without a joint moves with the first moving part above it
        let mut name = part;
        for _ in 0..=self.notes.parts.len() {
            if let Some(m) = self.movers.iter().position(|m| m.name == name) {
                return Some(m);
            }
            name = self.notes.parts.iter().find(|p| p.name == name)?.parent.as_deref()?;
        }
        None
    }
}

fn json_chunk(bytes: &[u8]) -> Result<(usize, Value), String> {
    let bad = || "this is not a .glb file".to_string();
    if bytes.len() < 20 || &bytes[..4] != b"glTF" || &bytes[16..20] != b"JSON" {
        return Err(bad());
    }
    let n = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
    let text = bytes[20..].get(..n).ok_or_else(bad)?;
    Ok((n, serde_json::from_slice(text).map_err(|e| format!("the .glb header is broken: {e}"))?))
}

/// Inputs to `check` for a Reze export. Include both values and the check
/// options in the cache key. The returned slice borrows the entire binary tail.
///
/// Ignore only the generated paint name and plain PBR factors. Shading checks
/// depend on sidedness, normal maps and the texture coordinate bindings.
pub fn check_inputs(bytes: &[u8]) -> Option<(Value, &[u8])> {
    let (n, mut root) = json_chunk(bytes).ok()?;
    if n % 4 != 0 || bytes[4..8] != 2u32.to_le_bytes() || bytes[8..12] != u32::try_from(bytes.len()).ok()?.to_le_bytes() {
        return None;
    }
    if let Some(materials) = root.as_object_mut()?.get_mut("materials") {
        for material in materials.as_array_mut()? {
            // A broken paint field must not match a previously valid export.
            glb::GltfMaterial::deserialize(&*material).ok()?;
            let material = material.as_object_mut()?;
            material.remove("name");
            if let Some(pbr) = material.get_mut("pbrMetallicRoughness") {
                let pbr = pbr.as_object_mut()?;
                pbr.remove("baseColorFactor");
                pbr.remove("metallicFactor");
                pbr.remove("roughnessFactor");
            }
        }
    }
    Some((root, &bytes[20 + n..]))
}

/// Stores joint notes in a .glb JSON chunk without touching any binary payload.
pub fn attach_json(json_bytes: &[u8], notes: &Value) -> Result<Vec<u8>, String> {
    let mut root: Value = serde_json::from_slice(json_bytes).map_err(|e| format!("bad gltf json: {e}"))?;
    root["extras"]["reze_motion"] = notes.clone();
    let loops = notes["clips"].as_array().into_iter().flatten().filter(|c| c["loop"] == true);
    for c in loops {
        for a in root["animations"].as_array_mut().into_iter().flatten().filter(|a| a["name"] == c["name"]) {
            a["extras"]["loop"] = true.into();
        }
    }
    let mut text = serde_json::to_vec(&root).map_err(|e| e.to_string())?;
    text.resize(text.len().next_multiple_of(4), b' ');
    Ok(text)
}

/// Stores joint notes in a .glb, and marks looping clips. Other viewers ignore them.
pub fn attach(bytes: &[u8], notes: &Value) -> Result<Vec<u8>, String> {
    let (n, _) = json_chunk(bytes)?;
    let text = attach_json(&bytes[20..20 + n], notes)?;
    let rest = &bytes[20 + n..];
    let mut out = Vec::with_capacity(20 + text.len() + rest.len());
    out.extend_from_slice(&bytes[..8]);
    out.extend_from_slice(&((20 + text.len() + rest.len()) as u32).to_le_bytes());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&text);
    out.extend_from_slice(rest);
    Ok(out)
}

fn local(n: &glb::GltfNode) -> (DVec3, DQuat, DVec3) {
    if let Some(m) = n.matrix {
        let (s, q, t) = DMat4::from_cols_array(&m).to_scale_rotation_translation();
        return (t, q, s);
    }
    let q = n.rotation.map_or(DQuat::IDENTITY, DQuat::from_array);
    (
        n.translation.map_or(DVec3::ZERO, DVec3::from),
        if q.length_squared() > 1e-12 { q.normalize() } else { DQuat::IDENTITY },
        n.scale.map_or(DVec3::ONE, DVec3::from),
    )
}

pub fn load(bytes: &[u8]) -> Result<Model, String> {
    with_shading(bytes).map(|(model, _, _)| model)
}

/// Shading uses the same header and embedded BIN as geometry. Release
/// decoded data URI buffers before building the acceleration structures.
pub(super) fn with_shading(bytes: &[u8]) -> Result<(Model, glb::GltfRoot, &[u8]), String> {
    let (_, header) = json_chunk(bytes)?;
    let notes: Notes = match header.pointer("/extras/reze_motion") {
        Some(v) => Notes::deserialize(v).map_err(|e| format!("the joint notes in this .glb are broken: {e}"))?,
        None => Notes::default(),
    };
    // The shared parser checks offsets. Release the raw tree before building the typed one.
    drop(header);
    let mut receipt = reze_qa::QaReceipt::new(String::new(), None, true);
    let parsed = glb::parse_glb(bytes, &mut receipt).ok_or_else(|| {
        let why = receipt.findings.first().map_or("unreadable".into(), |f| format!("{f:?}"));
        format!("this .glb can't be read: {why}")
    })?;
    let nodes = &parsed.root.nodes;
    let n = nodes.len();
    let mut parent = vec![None; n];
    for (i, node) in nodes.iter().enumerate() {
        for &c in &node.children {
            if c >= n || c == i || parent[c].replace(i).is_some() {
                return Err(format!("the node tree of this .glb is broken at child {c} of node {i}"));
            }
        }
    }
    let order = lods::order(&parsed.root, &parent)?;
    let layouts = instances::plan(&parsed, &order)?;
    let locals: Vec<_> = nodes.iter().map(local).collect();
    let mut world = vec![DMat4::IDENTITY; n];
    for &i in &order {
        let (t, q, s) = locals[i];
        let m = DMat4::from_scale_rotation_translation(s, q, t);
        world[i] = parent[i].map_or(m, |p| world[p] * m);
    }

    let animated: Vec<bool> = {
        let mut a = vec![false; n];
        for (s, c) in parsed.root.animations.iter().flat_map(|a| a.channels.iter().map(|c| (a.samplers.get(c.sampler), c))) {
            if let Some(i) = c.target.node.filter(|&i| i < n && c.target.path != "weights") {
                // switched on and off is not moved
                a[i] |= c.target.path != "scale" || s.is_none_or(|s| off_times(&parsed, s, locals[i].2).is_none());
            }
        }
        a
    };
    let mut by_name = HashMap::new();
    for part in &notes.parts {
        by_name.entry(part.name.as_str()).or_insert(part);
    }
    let labels = names::resolve(nodes, &by_name);
    let name = |i: usize| labels[i].text.map_or_else(|| format!("node {i}"), str::to_owned);
    let note = |i: usize| {
        if labels[i].geometry { None } else { by_name.get(labels[i].text?).copied() }
    };
    let all_static = !order.iter().any(|&i| animated[i] || note(i).is_some_and(PartNote::moves));
    let mut skipped = Vec::new();
    // A repacker may fold separate authored parts into one instanced node.
    // GLB instances have no part names. Never invent identities for them,
    // and distinguish a missing part from one placed in a different scene.
    if !layouts.is_empty() && !notes.parts.is_empty() {
        let names: std::collections::HashSet<_> = labels.iter()
            .filter(|n| !n.geometry).filter_map(|n| n.text).collect();
        let mut absent = notes.parts.iter().filter(|p| !names.contains(p.name.as_str()));
        if let Some(p) = absent.next() {
            let n = absent.count();
            let more = if n == 0 { String::new() } else { format!(" and {n} more") };
            skipped.push(format!("separate contacts for {}{more}: no matching part node in this instanced model", p.name));
        }
    }
    let mut movers: Vec<Mover> = Vec::new();
    let mut mover_of = vec![None; n];
    let mut part_names: Vec<String> = Vec::new();
    let mut part_ids: HashMap<String, u32> = HashMap::new();
    let mut part_of = vec![0u32; n];
    for &i in &order {
        let up = parent[i];
        mover_of[i] = up.and_then(|p: usize| mover_of[p]);
        let mine = note(i);
        if animated[i] || mine.is_some_and(PartNote::moves) {
            movers.push(Mover {
                node: i,
                parent: mover_of[i],
                name: name(i),
                pivot: world[i].w_axis.truncate(),
                note: mine.cloned(),
            });
            mover_of[i] = Some(movers.len() - 1);
        }
        // `post_steel` under `post` is the shape of that part in one material, not a part
        let shape = !animated[i] && up.is_some_and(|p| {
            nodes[p].mesh.is_none() && labels[i].text.zip(labels[p].text)
                .is_some_and(|(child, parent)| child.strip_prefix(parent).is_some_and(|r| r.starts_with('_')))
        });
        // A raw create_node can add its own named mesh outside the script's part list.
        // A packed mesh can sit on an anonymous child so its scale does not affect siblings.
        let raw = all_static && labels[i].text.is_some_and(|s| !s.is_empty())
            && (nodes[i].mesh.is_some() || nodes[i].children.iter().any(|&c| {
                nodes[c].mesh.is_some() && labels[c].text.is_none_or(str::is_empty)
            }));
        let independent = notes.parts.is_empty() && (animated[i] || mover_of[i].is_none() || up.is_none());
        let named = mine.is_some() || (!labels[i].geometry && !shape && (raw || independent));
        part_of[i] = match up {
            Some(p) if !named => part_of[p],
            _ => *part_ids.entry(name(i)).or_insert_with(|| {
                part_names.push(name(i));
                part_names.len() as u32 - 1
            }),
        };
    }

    let mut soups: Vec<Soup> = (0..=movers.len()).map(|_| Soup::default()).collect();
    let mut skins: Vec<Skin> = Vec::new();
    let mut meshes: HashMap<usize, Vec<Surface>> = HashMap::new();
    let mut blind: Vec<(String, String)> = Vec::new();
    let mut flaws: Vec<Flaw> = Vec::new();
    let mut flaw = |part: u32, flipped: bool, at: DVec3| match flaws.iter_mut().find(|f| (f.part, f.flipped) == (part, flipped)) {
        Some(f) => f.count += 1,
        None => flaws.push(Flaw { part, flipped, count: 1, at }),
    };
    let mut transformed = Vec::new();
    let mut shown: Vec<Shown> = Vec::new();
    for &i in &order {
        let layout = layouts.get(&i);
        let Some(mesh) = nodes[i].mesh.filter(|&m| m < parsed.root.meshes.len()) else {
            continue;
        };
        if let Some(k) = nodes[i].skin.filter(|&k| k < parsed.root.skins.len()) {
            // bones place a skin, its node does not
            shown.push(Shown { mesh, part: part_of[i], world: DMat4::IDENTITY });
            // a skin split by material is still one body
            let at = skins.iter().position(|s| s.id == k).map_or_else(|| new_skin(&parsed, k, name(i), &parent, &world, &mover_of).map(|s| { skins.push(s); skins.len() - 1 }), Ok)?;
            let part = &part_names[part_of[i] as usize];
            if !skins[at].parts.contains(part) {
                skins[at].parts.push(part.clone());
            }
            if !add_skin(&parsed, mesh, &mut skins[at])? {
                skipped.push(format!("{} has a skin without bone weights", name(i)));
            }
            continue;
        }
        if !meshes.contains_key(&mesh) {
            let (surfaces, unread) = primitives(&parsed, mesh)?;
            if let Some(why) = unread {
                blind.push((name(i), why));
            }
            meshes.insert(mesh, surfaces);
        }
        let soup = &mut soups[mover_of[i].map_or(0, |m| m + 1)];
        let surfaces = &meshes[&mesh];
        let copies = match layout {
            None => instances::Instances::default(),
            Some(layout) => layout.read(&parsed)
                .map_err(|e| format!("{} on {}: {e}", instances::EXT, name(i)))?,
        };
        shown.extend(copies.worlds(world[i]).next().map(|world| Shown { mesh, part: part_of[i], world }));
        for matrix in copies.worlds(world[i]) {
            let flip = matrix.determinant() < 0.0;
            for (pos, idx, back) in surfaces {
                // An index range can use only a few corners of a large shared
                // vertex buffer. Bound the work per copy by its triangle count.
                let direct = pos.len() > idx.len();
                transformed.clear();
                if !direct {
                    transformed.extend(pos.iter().map(|p| matrix.transform_point3(*p)));
                }
                let face = |t: &[u32]| {
                    if direct {
                        corners(pos, t).map(|pts| pts.map(|p| matrix.transform_point3(p)))
                    } else {
                        corners(&transformed, t)
                    }
                };
                for t in idx.chunks_exact(3) {
                    let Some(mut t) = face(t) else {
                        if layout.is_some() {
                            return Err(format!("{} on {} has an invalid triangle corner", instances::EXT, name(i)));
                        }
                        continue;
                    };
                    if flip {
                        t.swap(1, 2);
                    }
                    let area2 = (t[1] - t[0]).cross(t[2] - t[0]).length_squared();
                    if layout.is_some() && !area2.is_finite() {
                        return Err(format!("{} on {} has a non-finite triangle", instances::EXT, name(i)));
                    }
                    if area2 < NO_AREA * NO_AREA {
                        flaw(part_of[i], false, t[0]);
                    }
                    // a sliver without area has no surface to hit
                    if area2 > 1e-24 {
                        soup.tris.push(t);
                        soup.part.push(part_of[i]);
                    }
                }
                for t in back {
                    if let Some(t) = face(t) {
                        flaw(part_of[i], true, t[0]);
                    }
                }
            }
        }
    }
    if let Some((first, why)) = blind.first() {
        let more = if blind.len() > 1 { format!(" and {} more", blind.len() - 1) } else { String::new() };
        skipped.push(format!("triangles facing the wrong way on {first}{more}: the normals could not be read ({why})"));
    }

    let mut clips = Vec::new();
    for (k, a) in parsed.root.animations.iter().enumerate() {
        let name = a.name.clone().unwrap_or(format!("clip {k}"));
        let mut clip = Clip {
            repeats: notes.clips.iter().any(|c| c.name == name && c.repeats),
            name,
            length: 0.0,
            travel: movers.iter().map(|_| None).collect(),
            jumps: Vec::new(),
        };
        for c in &a.channels {
            let (Some(node), Some(s)) = (c.target.node, a.samplers.get(c.sampler)) else { continue };
            let Some(m) = movers.iter().position(|m| m.node == node) else { continue };
            let t: Vec<f64> = glb::read_f32_scalar(&parsed, s.input)?.into_iter().map(f64::from).collect();
            let how = s.interpolation.as_deref().unwrap_or("LINEAR");
            clip.length = t.last().copied().unwrap_or(0.0).max(clip.length);
            let above = parent[node].map_or(DMat4::IDENTITY, |p| world[p]);
            let (_, up, _) = above.to_scale_rotation_translation();
            let (rest_t, rest_q, _) = locals[node];
            let tr = clip.travel[m].get_or_insert_with(Travel::default);
            match c.target.path.as_str() {
                "translation" => {
                    let linear = DMat3::from_mat4(above);
                    let v: Vec<[f64; 3]> = glb::read_vec3_f32(&parsed, s.output)?.into_iter().map(|v| v.map(f64::from)).collect();
                    let (t, v) = spread(t, v, how)?;
                    let v: Vec<DVec3> = v.into_iter().map(|v| linear * (DVec3::from(v) - rest_t)).collect();
                    tr.way = one_way(&v);
                    tr.shift = course(t, v, how, |a, b| a.distance(b));
                }
                "rotation" => {
                    let v: Vec<[f64; 4]> =
                        glb::read_vec4_f32_normalized(&parsed, s.output)?.into_iter().map(|v| v.map(f64::from)).collect();
                    let (t, v) = spread(t, v, how)?;
                    let v: Vec<DQuat> = v
                        .into_iter()
                        .map(|q| (up * DQuat::from_array(q).normalize() * rest_q.conjugate() * up.conjugate()).normalize())
                        .collect();
                    tr.axis = one_axis(&v);
                    tr.turn = course(t, v, how, turned);
                }
                "scale" => {
                    if let Some(off) = off_times(&parsed, s, locals[node].2) {
                        clip.travel[m].get_or_insert_with(Travel::default).off = off;
                        continue;
                    }
                    let v = glb::read_vec3_f32(&parsed, s.output)?;
                    let rest = locals[node].2;
                    if v.iter().any(|x| (DVec3::from(x.map(f64::from)) - rest).abs().cmpgt(rest.abs() * 1e-5).any()) {
                        tr.resized = true;
                        skipped.push(format!("{} changes size in clip {}, which was not followed", movers[m].name, clip.name));
                    }
                }
                _ => {}
            }
            if let Some(tr) = &clip.travel[m] {
                for t in [(&tr.shift.t, tr.shift.step), (&tr.turn.t, tr.turn.step)].iter().filter(|x| x.1).flat_map(|x| x.0) {
                    clip.jumps.push(*t);
                }
            }
        }
        clip.jumps.sort_by(f64::total_cmp);
        clip.jumps.dedup();
        clips.push(clip);
    }
    let model = Model { notes, part_names, movers, soups, clips, skipped, skins, flaws, shown };
    Ok((model, parsed.root, parsed.bin_chunk.unwrap_or_default()))
}

/// When a node is switched off: its size jumps between nothing and what it is at rest. None for any other change of size.
fn off_times(parsed: &ParsedGlb, s: &glb::GltfAnimationSampler, rest: DVec3) -> Option<Vec<(f64, f64)>> {
    if s.interpolation.as_deref() != Some("STEP") {
        return None;
    }
    let (t, v) = (glb::read_f32_scalar(parsed, s.input).ok()?, glb::read_vec3_f32(parsed, s.output).ok()?);
    let mut out = Vec::new();
    for (k, x) in v.iter().map(|v| DVec3::from(v.map(f64::from))).enumerate() {
        if x.length() < 1e-9 {
            let from = if k == 0 { 0.0 } else { f64::from(*t.get(k)?) };
            out.push((from, t.get(k + 1).map_or(f64::INFINITY, |t| f64::from(*t))));
        } else if x.distance(rest) > 1e-5 {
            return None;
        }
    }
    Some(out)
}

/// Angle between two turns.
pub fn turned(a: DQuat, b: DQuat) -> f64 {
    2.0 * (a.conjugate() * b).xyz().length().min(1.0).asin()
}

fn one_way(v: &[DVec3]) -> Option<DVec3> {
    let far = v.iter().map(|p| *p - v[0]).max_by(|a, b| a.length_squared().total_cmp(&b.length_squared()))?;
    let way = far.try_normalize()?;
    v.iter().all(|p| ((*p - v[0]) - way * (*p - v[0]).dot(way)).length() < 1e-6).then_some(way)
}

fn one_axis(v: &[DQuat]) -> Option<DVec3> {
    let axis = v.iter().map(|q| q.xyz()).max_by(|a, b| a.length_squared().total_cmp(&b.length_squared()))?.try_normalize()?;
    v.iter().all(|q| (q.xyz() - axis * q.xyz().dot(axis)).length() < 1e-5).then_some(axis)
}

fn course<T: Copy>(t: Vec<f64>, v: Vec<T>, how: &str, far: impl Fn(T, T) -> f64) -> Course<T> {
    let n = t.len().min(v.len());
    let step = how == "STEP";
    let rate = (1..n).map(|k| if step { 0.0 } else { far(v[k - 1], v[k]) / (t[k] - t[k - 1]).max(1e-9) }).collect();
    Course { t: t[..n].to_vec(), v: v[..n].to_vec(), step, rate }
}

/// Curved keys become 16 straight pieces each.
fn spread<const N: usize>(t: Vec<f64>, v: Vec<[f64; N]>, how: &str) -> Result<(Vec<f64>, Vec<[f64; N]>), String> {
    if t.windows(2).any(|w| w[1] <= w[0]) || t.is_empty() {
        return Err("a clip has key times that do not go up".into());
    }
    if how != "CUBICSPLINE" {
        return if v.len() == t.len() { Ok((t, v)) } else { Err("a clip has a different number of times and values".into()) };
    }
    if v.len() != t.len() * 3 {
        return Err("a curved clip needs three values per key".into());
    }
    let (mut ot, mut ov) = (vec![t[0]], vec![v[1]]);
    for k in 1..t.len() {
        let d = t[k] - t[k - 1];
        let (a, ta, tb, b) = (v[3 * k - 2], v[3 * k - 1], v[3 * k], v[3 * k + 1]);
        for s in 1..=16 {
            let u = s as f64 / 16.0;
            let (u2, u3) = (u * u, u * u * u);
            let mut x = [0.0; N];
            for c in 0..N {
                x[c] = (2.0 * u3 - 3.0 * u2 + 1.0) * a[c]
                    + (u3 - 2.0 * u2 + u) * d * ta[c]
                    + (3.0 * u2 - 2.0 * u3) * b[c]
                    + (u3 - u2) * d * tb[c];
            }
            ot.push(t[k - 1] + d * u);
            ov.push(x);
        }
    }
    Ok((ot, ov))
}

fn corners(pos: &[DVec3], t: &[u32]) -> Option<[DVec3; 3]> {
    let p = [pos.get(t[0] as usize)?, pos.get(t[1] as usize)?, pos.get(t[2] as usize)?].map(|p| *p);
    p.iter().all(|p| p.is_finite()).then_some(p)
}

/// Twice the area, in square meters, under which a triangle counts as empty.
const NO_AREA: f64 = 2e-11;

/// Points, corners, and the triangles that face away from all three of their normals.
type Surface = (Vec<DVec3>, Vec<u32>, Vec<[u32; 3]>);

/// The surfaces of a mesh, and why the normals of some could not be read.
fn primitives(parsed: &ParsedGlb, mesh: usize) -> Result<(Vec<Surface>, Option<String>), String> {
    let mut out = Vec::new();
    let mut unread = None;
    for p in &parsed.root.meshes[mesh].primitives {
        let Some(&acc) = p.attributes.get("POSITION") else { continue };
        if p.mode.unwrap_or(4) != 4 {
            continue;
        }
        let pos = Attribute::Position.read(parsed, acc)?;
        let idx = match p.indices {
            Some(i) => glb::read_indices(parsed, i)?,
            None => (0..pos.len() as u32).collect(),
        };
        let normals: Vec<DVec3> = match p.attributes.get("NORMAL") {
            // An unreadable normal stream must not hide valid contact checks.
            Some(&n) => match Attribute::Normal.read(parsed, n) {
                Ok(v) => v,
                Err(e) => {
                    unread = Some(e);
                    Vec::new()
                }
            },
            None => Vec::new(),
        };
        let back = idx.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).filter(|t| {
            let (Some([a, b, c]), Some(n)) = (corners(&pos, t), corners(&normals, t)) else { return false };
            let face = (b - a).cross(c - a).normalize_or_zero();
            n.iter().all(|n| face.dot(*n) < -0.3)
        });
        let back = back.collect();
        out.push((pos, idx, back));
    }
    Ok((out, unread))
}

fn new_skin(parsed: &glb::ParsedGlb, k: usize, name: String, parent: &[Option<usize>], world: &[DMat4], mover_of: &[Option<usize>]) -> Result<Skin, String> {
    let skin = &parsed.root.skins[k];
    let back = skin.inverse_bind_matrices.map(|a| glb::read_mat4_f32(parsed, a)).transpose()?;
    let bone = |(n, &j): (usize, &usize)| {
        if j >= world.len() {
            return Err(format!("the skin of {name} names a bone that is not there"));
        }
        let back = back.as_ref().and_then(|b| b.get(n)).map_or(DMat4::IDENTITY, |m| DMat4::from_cols_array(&m.map(f64::from)));
        let mut up = parent[j];
        while let Some(p) = up.filter(|p| !skin.joints.contains(p)) {
            up = parent[p];
        }
        Ok(Bone {
            name: parsed.root.nodes[j].name.clone().unwrap_or(format!("bone {n}")),
            parent: up.and_then(|p| skin.joints.iter().position(|&x| x == p)),
            mover: mover_of[j],
            bind: world[j] * back,
        })
    };
    let bones = skin.joints.iter().enumerate().map(bone).collect::<Result<Vec<_>, _>>()?;
    Ok(Skin { id: k, bones, name, ..Skin::default() })
}

/// Adds the triangles of one mesh; false when it has no weights.
fn add_skin(parsed: &glb::ParsedGlb, mesh: usize, skin: &mut Skin) -> Result<bool, String> {
    for p in &parsed.root.meshes[mesh].primitives {
        let (Some(&pos), Some(&j), Some(&w)) = (p.attributes.get("POSITION"), p.attributes.get("JOINTS_0"), p.attributes.get("WEIGHTS_0")) else {
            return Ok(false);
        };
        if p.mode.unwrap_or(4) != 4 {
            continue;
        }
        let pos = glb::read_vec3_f32(parsed, pos)?;
        let (joints, weights) = (glb::read_joints_u16(parsed, j)?, glb::read_weights_f32(parsed, w)?);
        if joints.len() != pos.len() || weights.len() != pos.len() || joints.iter().flatten().any(|&j| j as usize >= skin.bones.len()) {
            return Err(format!("the bone weights of {} are broken", skin.name));
        }
        let base = skin.points.len() as u32;
        let idx = match p.indices {
            Some(i) => glb::read_indices(parsed, i)?,
            None => (0..pos.len() as u32).collect(),
        };
        let fits = |t: &&[u32]| t.iter().all(|&c| (c as usize) < pos.len());
        skin.tris.extend(idx.chunks_exact(3).filter(fits).map(|t| [t[0] + base, t[1] + base, t[2] + base]));
        skin.points.extend(pos.into_iter().map(|v| DVec3::from(v.map(f64::from))));
        skin.pull.extend(joints.iter().zip(&weights).map(|(j, w)| [0, 1, 2, 3].map(|k| (j[k], f64::from(w[k])))));
    }
    Ok(true)
}
