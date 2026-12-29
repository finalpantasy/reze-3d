// A few lines follow Rust3D (crates/r3d-io/src/blend/nodes.rs), commit 086a3a6. Licence: MIT OR Apache-2.0 (see THIRD-PARTY.md).
//! `.blend` without Blender: meshes, materials with their pictures, and the object tree.
//! The container reader is in `file.rs`; field names are the ones each file describes itself with.
//! Everything not carried over is named in the model's warnings.

mod file;
mod mesh;

use std::{collections::{BTreeMap, HashMap}, path::Path};

use glam::{DMat4, DQuat, DVec3};

use crate::{Material, Model, Node, TextureFiles};
use file::{At, File};

/// Warnings gathered by kind, so a thousand objects give one line.
#[derive(Default)]
struct Lost(BTreeMap<String, Vec<String>>);
impl Lost {
    fn add(&mut self, what: impl Into<String>, who: &str) {
        let list = self.0.entry(what.into()).or_default();
        if !list.iter().any(|n| n == who) {
            list.push(who.into());
        }
    }
    fn into_warnings(self) -> impl Iterator<Item = String> {
        self.0.into_iter().map(|(what, who)| {
            let shown = who.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
            let more = if who.len() > 5 { format!(" and {} more", who.len() - 5) } else { String::new() };
            format!("{what}: {shown}{more}")
        })
    }
}

fn v3(a: &At, path: &str, or: f64) -> DVec3 {
    a.floats::<3>(path).map_or(DVec3::splat(or), |v| DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64))
}
fn quat(a: &At, path: &str) -> DQuat {
    // stored w, x, y, z
    let q = a.floats::<4>(path).map_or(DQuat::IDENTITY, |q| DQuat::from_xyzw(q[1] as f64, q[2] as f64, q[3] as f64, q[0] as f64));
    if q.length_squared() > 1e-12 { q.normalize() } else { DQuat::IDENTITY }
}

/// The object's own transform: rotation mode, and the "delta" transforms on top.
fn basis(a: &At) -> DMat4 {
    let euler = |v: DVec3, mode: i64| {
        let order: [usize; 3] = match mode { 2 => [0, 2, 1], 3 => [1, 0, 2], 4 => [1, 2, 0], 5 => [2, 0, 1], 6 => [2, 1, 0], _ => [0, 1, 2] };
        order.iter().fold(DQuat::IDENTITY, |q, &k| {
            let mut axis = DVec3::ZERO;
            axis[k] = 1.0;
            DQuat::from_axis_angle(axis, v[k]) * q
        })
    };
    let mode = a.i("rotmode");
    let (turn, delta) = match mode {
        0 => (quat(a, "quat"), quat(a, "dquat")),
        -1 => {
            let axis = v3(a, "rotAxis", 0.0).try_normalize().unwrap_or(DVec3::Y);
            (DQuat::from_axis_angle(axis, a.f("rotAngle") as f64), DQuat::IDENTITY)
        }
        m => (euler(v3(a, "rot", 0.0), m), euler(v3(a, "drot", 0.0), m)),
    };
    let scale = v3(a, if a.has("size") { "size" } else { "scale" }, 1.0);
    let more = if a.has("dscale") { v3(a, "dscale", 1.0) } else { DVec3::ONE };
    DMat4::from_scale_rotation_translation(scale * more, delta * turn, v3(a, "loc", 0.0) + v3(a, "dloc", 0.0))
}

/// The socket of a node by its identifier.
fn socket<'a>(node: &At<'a>, name: &str) -> Option<At<'a>> {
    node.list("inputs").into_iter().find(|s| s.str("identifier") == name)
}

struct Reader<'a> {
    model: Model,
    lost: Lost,
    materials: HashMap<u64, usize>,
    textures: TextureFiles,
    _file: std::marker::PhantomData<&'a File>,
}

impl<'a> Reader<'a> {
    /// The picture that feeds a socket, through normal map and similar pass-through nodes.
    fn picture(&mut self, links: &[At<'a>], socket: &At<'a>, material: &str) -> Option<usize> {
        let mut at = socket.address_of();
        for _ in 0..8 {
            let link = links.iter().find(|l| l.key("tosock") == at)?;
            let node = link.ptr("fromnode")?;
            let kind = node.str("idname");
            match kind.as_str() {
                "ShaderNodeTexImage" => {
                    if node.ptr("storage").is_some_and(|s| s.i("projection") != 0) {
                        self.lost.add("picture projections other than flat are read as flat", material);
                    }
                    return self.image(&node.ptr("id")?, material);
                }
                "ShaderNodeNormalMap" | "NodeReroute" => {
                    let next = if kind == "NodeReroute" { node.list("inputs").into_iter().next() } else { self::socket(&node, "Color") };
                    at = next?.address_of();
                }
                _ => break,
            }
        }
        self.lost.add("material inputs made by other nodes are not baked, the fixed value is used", material);
        None
    }

    fn image(&mut self, a: &At<'a>, material: &str) -> Option<usize> {
        let name = a.id();
        let packed = a.list("packedfiles").first().and_then(|p| p.ptr("packedfile")).or_else(|| a.ptr("packedfile"));
        if let Some(bytes) = packed.map(|p| p.raw("data")).filter(|b| !b.is_empty()) {
            return self.model.texture_bytes(name, bytes.to_vec());
        }
        let stored = a.str(if a.has("filepath") { "filepath" } else { "name" });
        let path = a.file(&stored);
        if stored.is_empty() || !path.is_file() {
            self.lost.add(format!("picture '{name}' was not found (neither packed nor beside the file)"), material);
            return None;
        }
        self.textures.load(&mut self.model, &path)
    }

    fn material(&mut self, a: &At<'a>) -> usize {
        let key = a.address_of();
        if let Some(&i) = self.materials.get(&key) {
            return i;
        }
        let name = a.id();
        let mut m = Material { name: name.clone(), double_sided: a.i("blend_flag") & 4 == 0, ..Default::default() };
        m.base_color = [a.f("r"), a.f("g"), a.f("b"), 1.0];
        m.metallic = a.f("metallic");
        if a.has("roughness") {
            m.roughness = a.f("roughness");
        }
        let tree = a.ptr("nodetree").filter(|t| (a.i("use_nodes") != 0 || a.version() >= 500) && !t.list("nodes").is_empty());
        if let Some(tree) = tree {
            let nodes = tree.list("nodes");
            let links = tree.list("links");
            match nodes.iter().find(|n| n.str("idname") == "ShaderNodeBsdfPrincipled") {
                None => self.lost.add("materials without a Principled shader keep only their viewport color", &name),
                Some(p) => {
                    let linked = |s: &At| links.iter().any(|l| l.key("tosock") == s.address_of());
                    let color = |s: &At| s.ptr("default_value").and_then(|v| v.floats::<4>("value"));
                    let number = |s: &At| s.ptr("default_value").map(|v| v.f("value"));
                    let mut strength = 1.0;
                    let mut emission = [0.0f32; 3];
                    for s in p.list("inputs") {
                        let id = s.str("identifier");
                        let is = linked(&s);
                        match id.as_str() {
                            "Base Color" => {
                                if let Some(c) = color(&s) {
                                    m.base_color = c;
                                }
                                if is {
                                    m.base_texture = self.picture(&links, &s, &name);
                                    if m.base_texture.is_some() {
                                        m.base_color = [1.0; 4];
                                    }
                                }
                            }
                            "Metallic" => m.metallic = number(&s).unwrap_or(m.metallic),
                            "Roughness" => m.roughness = number(&s).unwrap_or(m.roughness),
                            "Alpha" => m.base_color[3] = number(&s).unwrap_or(1.0),
                            "Emission Strength" => strength = number(&s).unwrap_or(1.0),
                            "Emission Color" | "Emission" => {
                                if let Some(c) = color(&s) {
                                    emission = [c[0], c[1], c[2]];
                                }
                                if is {
                                    m.emissive_texture = self.picture(&links, &s, &name);
                                    if m.emissive_texture.is_some() {
                                        emission = [1.0; 3];
                                    }
                                }
                            }
                            "Normal" if is => m.normal_texture = self.picture(&links, &s, &name),
                            _ => {}
                        }
                        if is && matches!(id.as_str(), "Metallic" | "Roughness" | "Alpha" | "Emission Strength") {
                            self.lost.add(format!("pictures on {id} are not carried over"), &name);
                        }
                        let coat = matches!(id.as_str(), "Transmission" | "Transmission Weight" | "Coat" | "Coat Weight" | "Clearcoat" | "Sheen" | "Sheen Weight" | "Subsurface" | "Subsurface Weight");
                        if coat && (is || number(&s).is_some_and(|v| v > 0.0)) {
                            self.lost.add(format!("{id} is not carried over"), &name);
                        }
                    }
                    m.emissive = emission.map(|c| c * strength);
                }
            }
        }
        if m.base_color[3] < 1.0 {
            m.alpha = "BLEND";
        }
        self.model.materials.push(m);
        self.materials.insert(key, self.model.materials.len() - 1);
        self.model.materials.len() - 1
    }
}

pub fn load(path: &Path) -> Result<Model, String> {
    reze_files::used(path);
    let file = File::open(path).map_err(|e| format!("cannot read .blend: {e:#}"))?;
    let mut r = Reader {
        model: Model { format: "blend", ..Default::default() },
        lost: Lost::default(),
        materials: HashMap::new(),
        textures: TextureFiles::default(),
        _file: std::marker::PhantomData,
    };
    r.model.warnings.extend(file.notes.iter().cloned());
    let scale = file.ids("SC").next().map_or(1.0, |s| s.f("unit.scale_length") as f64);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    r.model.units = format!("1 file unit = {} m, turned from Z up to Y up", (scale * 1e6).round() / 1e6);

    let objects: Vec<At> = file.ids("OB").collect();
    let index: HashMap<u64, usize> = objects.iter().enumerate().map(|(i, o)| (o.address_of(), i)).collect();
    let mut meshes: HashMap<(u64, Vec<Option<usize>>), Option<usize>> = HashMap::new();
    for (i, o) in objects.iter().enumerate() {
        let name = o.id();
        let kind = o.i("type");
        let data = o.ptr("data");
        let mut local = basis(o);
        let parent = index.get(&o.key("parent")).copied().filter(|&p| p != i);
        if parent.is_some() {
            if let Some(m) = o.floats::<16>("parentinv") {
                local = DMat4::from_cols_array(&m.map(f64::from)) * local;
            }
            if o.i("partype") & 15 >= 4 {
                r.lost.add("parented to a bone or vertex: placed relative to the parent object only", &name);
            }
        }
        let mut node = Node { name: name.clone(), parent, ..Default::default() };
        node.set_matrix(local);
        if !node.matrix().abs_diff_eq(local, 1e-4) {
            r.lost.add("sheared transforms cannot be kept", &name);
        }
        match (kind, &data) {
            (1, Some(d)) => {
                // materials sit on the mesh, unless the object says it has its own
                let count = d.i("totcol").clamp(0, 32767) as usize;
                let own = o.raw("matbits");
                let on_object = o.pointers("mat", count);
                let on_mesh = d.pointers("mat", count);
                let slots: Vec<Option<usize>> = (0..count)
                    .map(|k| {
                        let from = if own.get(k).is_some_and(|b| *b != 0) { &on_object } else { &on_mesh };
                        from.get(k).copied().flatten().map(|m| r.material(&m))
                    })
                    .collect();
                let key = (d.address_of(), slots.clone());
                node.mesh = match meshes.get(&key) {
                    Some(m) => *m,
                    None => {
                        let made = mesh::read(d, &slots, scale as f32, &mut r.lost).map_err(|e| format!("mesh '{}': {e}", d.id()))?;
                        let at = made.map(|m| {
                            r.model.meshes.push(m);
                            r.model.meshes.len() - 1
                        });
                        meshes.insert(key, at);
                        at
                    }
                };
            }
            (0, _) => {}
            (k, _) => {
                let what = match k { 2 => "curve", 3 => "surface", 4 => "text", 5 => "metaball", 10 => "light", 11 => "camera", 25 => "armature", _ => "other" };
                r.lost.add(format!("{what} objects come over as empty nodes"), &name);
            }
        }
        for m in o.list("modifiers") {
            let called = m.str(if m.has("modifier.name") { "modifier.name" } else { "name" });
            r.lost.add(format!("modifier '{called}' is not applied"), &name);
        }
        if !o.list("constraints").is_empty() {
            r.lost.add("constraints are not applied", &name);
        }
        if o.ptr("instance_collection").or_else(|| o.ptr("dup_group")).is_some() {
            r.lost.add("collection instances are not expanded", &name);
        }
        if o.ptr("adt").is_some_and(|a| a.ptr("action").is_some()) {
            r.lost.add("animation is not carried over", &name);
        }
        if o.i(if o.has("visibility_flag") { "visibility_flag" } else { "restrictflag" }) & 1 != 0 {
            r.lost.add("hidden objects are included", &name);
        }
        // translation in metres
        node.translation = node.translation.map(|v| v * scale);
        r.model.nodes.push(node);
    }
    if objects.is_empty() {
        r.model.warnings.push("the file has no objects".into());
    }
    let used: std::collections::HashSet<u64> = meshes.keys().map(|k| k.0).collect();
    for m in file.ids("ME").filter(|m| !used.contains(&m.address_of())) {
        r.lost.add("meshes no object shows are left out", &m.id());
    }
    let Reader { mut model, lost, .. } = r;
    model.warnings.extend(lost.into_warnings());
    model.add_root(1.0, true);
    Ok(model)
}
