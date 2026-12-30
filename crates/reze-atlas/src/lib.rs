//! Finishing a built scene: vertex colors, baking from a detailed shape, and packing all opaque
//! looks into a few shared texture sheets.

pub mod bvh;
pub mod mesh;
mod paint;
mod sheets;
pub use paint::share_paint;
pub use paint::compact::compact_box_mip1;

use glam::DVec3;
use reze_types::{
    ClipDef, ExportMeshEntry, ExportSceneView, GeneratedTextureMaps, MatId, MaterialDef, MeshData,
    MeshId, NodeDef, SkelId, SkeletonDef,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy, Debug)]
pub enum Tint {
    Region { color: [f64; 3], lo: [f64; 3], hi: [f64; 3], soft: f64 },
    Height { bottom: [f64; 3], top: [f64; 3], y0: f64, y1: f64 },
    Hollow { color: [f64; 3], strength: f64, reach: f64 },
}

#[derive(Clone, Debug)]
pub struct AtlasOptions {
    /// Largest sheet, in pixels.
    pub size: u32,
    /// Most texture sets the model may end up with.
    pub count: u32,
    /// Pixels per meter for surfaces that carry detail.
    pub density: f64,
    /// Give flat colors the same density as patterns.
    pub even: bool,
    /// Let identical and mirrored charts use the same pixels.
    pub share: bool,
    pub pad: u32,
}

impl Default for AtlasOptions {
    fn default() -> Self {
        Self { size: 2048, count: 4, density: 256.0, even: false, share: false, pad: 4 }
    }
}

#[derive(Clone, Debug)]
pub struct Bake {
    pub low: Vec<String>,
    pub high: Vec<String>,
    /// How far outside the light shape rays start; 0 picks it from the shapes.
    pub cage: f64,
}

/// Frozen atlas choices from a generated-texture budget preview.
pub struct SheetBudget {
    bytes: u64,
    kept: Vec<String>,
    scans_tiling: usize,
}

/// Optional store opened only when the finished model was not available.
pub type PatchCache = Box<dyn Fn() -> Option<std::sync::Arc<dyn reze_tex::pages::BakePages>> + Send + Sync>;

#[derive(Default)]
pub struct Plan {
    pub patch_cache: Option<PatchCache>,
    pub atlas: Option<AtlasOptions>,
    pub budget: Option<SheetBudget>,
    /// Meshes of animated parts, which keep their own material.
    pub moving: HashSet<String>,
    /// Looks made from photo scans, which are never painted below their own texel density unsaid.
    pub scans: HashSet<String>,
    pub tints: HashMap<String, Vec<Tint>>,
    pub bakes: Vec<Bake>,
    /// Where each mesh sits in the scene (mesh space + this = scene space).
    pub shift: HashMap<String, [f64; 3]>,
}

fn three(v: &Value) -> [f64; 3] {
    [0, 1, 2].map(|i| v[i].as_f64().unwrap_or(0.0))
}

impl Plan {
    /// Reads the plan a script compiles to.
    pub fn from_json(v: &Value) -> Plan {
        let mut plan = Plan::default();
        if let Some(a) = v.get("atlas").filter(|a| a.is_object()) {
            let mut o = AtlasOptions::default();
            o.size = a["size"].as_u64().map_or(o.size, |x| x as u32);
            o.count = a["count"].as_u64().map_or(o.count, |x| x as u32);
            o.density = a["density"].as_f64().unwrap_or(o.density);
            o.pad = a["pad"].as_u64().map_or(o.pad, |x| x as u32);
            o.even = a["even"].as_bool().unwrap_or(false);
            o.share = a["share"].as_bool().unwrap_or(false);
            plan.atlas = Some(o);
        }
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        for (mesh, list) in v["tints"].as_object().into_iter().flatten() {
            let tints = list.as_array().into_iter().flatten().map(|t| {
                let num = |k: &str| t[k].as_f64().unwrap_or(0.0);
                match t["kind"].as_str() {
                    Some("region") => Tint::Region { color: three(&t["color"]), lo: three(&t["lo"]), hi: three(&t["hi"]), soft: num("soft") },
                    Some("height") => Tint::Height { bottom: three(&t["bottom"]), top: three(&t["top"]), y0: num("y0"), y1: num("y1") },
                    _ => Tint::Hollow { color: three(&t["color"]), strength: num("strength"), reach: num("reach") },
                }
            });
            plan.tints.insert(mesh.clone(), tints.collect());
        }
        for b in v["bakes"].as_array().into_iter().flatten() {
            let list = |k: &str| b[k].as_array().into_iter().flatten().map(text).collect();
            plan.bakes.push(Bake { low: list("low"), high: list("high"), cage: b["cage"].as_f64().unwrap_or(0.0) });
        }
        for (mesh, at) in v["shift"].as_object().into_iter().flatten() {
            plan.shift.insert(mesh.clone(), three(at));
        }
        plan.moving = v["moving"].as_array().into_iter().flatten().map(text).collect();
        plan.scans = v["scans"].as_array().into_iter().flatten().map(text).collect();
        plan
    }

    pub fn is_empty(&self) -> bool {
        self.atlas.is_none() && self.tints.is_empty() && self.bakes.is_empty()
    }
}

impl AtlasOptions {
    /// Drafts cap the sheet size. Masters increase the sampling density
    /// per meter, limited by the source picture's own detail.
    pub fn cap(&mut self, px: u32) {
        if px >= 4096 {
            let edge = if px >= 8192 { 8192 } else { 4096 };
            self.size = edge;
            self.density *= f64::from(edge) / 1024.0;
        } else {
            self.size = self.size.min(px);
        }
    }
}

#[derive(Clone)]
pub struct Mesh {
    pub id: String,
    pub handle: MeshId,
    pub material: Option<String>,
    pub data: MeshData,
}

/// An owned copy of a scene that the finish steps change.
pub struct Model {
    pub materials: Vec<(MatId, MaterialDef)>,
    pub textures: BTreeMap<String, GeneratedTextureMaps>,
    pub meshes: Vec<Mesh>,
    pub nodes: Vec<NodeDef>,
    pub skeletons: Vec<(SkelId, SkeletonDef)>,
    pub clips: Vec<ClipDef>,
    /// Lights and cameras by node id. A part that carries one keeps its node.
    pub attached: BTreeMap<String, reze_types::Attachment>,
}

impl Model {
    pub fn new(v: &ExportSceneView<'_>) -> Model {
        Self::with_textures(v, v.textures.iter().map(|(k, t)| (k.to_string(), (*t).clone())).collect())
    }

    fn with_textures(v: &ExportSceneView<'_>, textures: BTreeMap<String, GeneratedTextureMaps>) -> Model {
        Model {
            materials: v.materials.iter().map(|(i, m)| (*i, (*m).clone())).collect(),
            textures,
            meshes: v
                .meshes
                .iter()
                .map(|m| Mesh { id: m.id.to_string(), handle: m.handle, material: m.material_id.map(String::from), data: m.data.clone() })
                .collect(),
            nodes: v.nodes.iter().map(|n| (*n).clone()).collect(),
            skeletons: v.skeletons.iter().map(|(i, s)| (*i, (*s).clone())).collect(),
            clips: v.clips.iter().map(|c| (*c).clone()).collect(),
            attached: v.attached.cloned().unwrap_or_default(),
        }
    }

    pub fn view(&self) -> ExportSceneView<'_> {
        ExportSceneView {
            materials: self.materials.iter().map(|(i, m)| (*i, m)).collect(),
            textures: self.textures.iter().map(|(k, t)| (k.as_str(), t)).collect(),
            meshes: self
                .meshes
                .iter()
                .map(|m| ExportMeshEntry { id: &m.id, handle: m.handle, material_id: m.material.as_deref(), data: &m.data })
                .collect(),
            nodes: self.nodes.iter().collect(),
            skeletons: self.skeletons.iter().map(|(i, s)| (*i, s)).collect(),
            clips: self.clips.iter().collect(),
            attached: Some(&self.attached),
        }
    }

    pub fn material(&self, id: Option<&str>) -> Option<&MaterialDef> {
        self.materials.iter().map(|m| &m.1).find(|m| Some(m.id.as_str()) == id)
    }

    fn imported(&self, id: Option<&str>) -> bool {
        self.material(id).is_some_and(|m| m.imported.is_some())
    }

    /// Finished paint is stored on the node by the script compiler. A shared
    /// sheet changes a mesh's UVs, so every placement must agree on one
    /// generated, opaque look. Work on the export copy only. Cache callers
    /// should snapshot the normalized nodes before finishing.
    pub fn prepare_paint(&mut self, plan: &Plan) -> usize {
        if plan.atlas.is_none() || !self.nodes.iter().any(|n| n.material_override.is_some()) {
            return 0;
        }
        let animated: HashSet<_> = self.clips.iter()
            .flat_map(|c| c.tracks.iter().map(|t| t.node_id.as_str())).collect();
        let baking: HashSet<_> = plan.bakes.iter()
            .flat_map(|b| b.high.iter().chain(&b.low)).collect();
        let mut users = HashMap::new();
        for n in &self.nodes {
            let Some(mesh) = n.mesh_id.as_deref() else { continue };
            let mat = n.material_override.as_deref()
                .filter(|_| n.skin_id.is_none() && !animated.contains(n.id.as_str()));
            users.entry(mesh).and_modify(|prev| {
                if *prev != mat { *prev = None; }
            }).or_insert(mat);
        }
        let mut promoted = HashMap::new();
        for m in &self.meshes {
            let Some(&Some(id)) = users.get(m.id.as_str()) else { continue };
            if plan.moving.contains(&m.id) || baking.contains(&m.id)
                || self.imported(m.material.as_deref()) || !m.data.joints.is_empty()
                || m.data.uvs.len() != m.data.positions.len()
            {
                continue;
            }
            let Some(look) = self.material(Some(id)) else { continue };
            let Some(maps) = look.texture_id.as_ref().and_then(|t| self.textures.get(t)) else { continue };
            if look.imported.is_none() && sheets::eligible(Some(look), Some(maps)) {
                promoted.insert(m.id.clone(), id.to_owned());
            }
        }
        if !promoted.is_empty() {
            for m in &mut self.meshes {
                if let Some(id) = promoted.get(&m.id) { m.material = Some(id.clone()); }
            }
            for n in &mut self.nodes {
                if n.mesh_id.as_ref().is_some_and(|m| promoted.contains_key(m)) {
                    n.material_override = None;
                }
            }
        }
        promoted.len()
    }

    /// Draw calls, texture sets and the memory they take with mipmaps.
    pub fn stats(v: &ExportSceneView<'_>) -> Value {
        let draws = v.nodes.iter().filter(|n| n.mesh_id.is_some()).count();
        let mats: HashSet<&str> = v
            .nodes
            .iter()
            .filter_map(|n| {
                let mesh = n.mesh_id.as_deref()?;
                n.material_override.as_deref().or_else(|| v.meshes.iter().find(|m| m.id == mesh)?.material_id)
            })
            .collect();
        let tex: HashSet<&str> = v
            .materials
            .iter()
            .filter(|m| mats.contains(m.1.id.as_str()))
            .filter_map(|m| m.1.texture_id.as_deref())
            .collect();
        // a lamp of one flat color is written as numbers, without pictures
        let flat = |m: &reze_types::GeneratedTextureMaps| {
            m.content_hash.contains(";lamp=1")
        };
        let mut sizes = BTreeMap::<u32, usize>::new();
        let mut bytes = [0u64; 2];
        for (_, maps) in v.textures.iter().filter(|t| tex.contains(t.0) && !flat(t.1)) {
            *sizes.entry(maps.size).or_default() += 1;
            if maps.content_hash.starts_with("compact_") {
                use paint::compact::pixels::{dimensions, mip_cost};
                for data in paint::pictures(maps) {
                    let cost = mip_cost(dimensions(data).unwrap_or([maps.size; 2]));
                    for i in 0..2 { bytes[i] += cost[i]; }
                }
            } else {
                let area = u64::from(maps.size).pow(2);
                bytes[0] += area * 16;
                bytes[1] += area * 4;
            }
        }
        let mb = |bytes: u64| (bytes as f64 / 1048576.0 * 10.0).round() / 10.0;
        json!({"draw_calls": draws, "materials": mats.len(), "texture_sets": sizes.values().sum::<usize>(),
            "texture_sizes": sizes, "texture_bytes_rgba8": bytes[0],
            "texture_mb_rgba8": mb(bytes[0]), "texture_mb_bc7": mb(bytes[1])})
    }

    /// Private, stationary leaves. A moving ancestor is fine because we
    /// never join across its boundary or change the ancestor's transform.
    fn stationary(v: &ExportSceneView<'_>, accept_override: bool) -> Vec<(usize, usize)> {
        let moving: HashSet<&str> = v
            .clips
            .iter()
            .flat_map(|c| c.tracks.iter().map(|t| t.node_id.as_str()))
            .collect();
        let parents: HashSet<&str> = v.nodes.iter().filter_map(|n| n.parent.as_deref()).collect();
        let index: HashMap<&str, usize> = v.meshes.iter().enumerate().map(|(i, m)| (m.id, i)).collect();
        let imported: HashSet<_> = v.materials.iter().filter(|(_, m)| m.imported.is_some()).map(|(_, m)| m.id.as_str()).collect();
        let mut shown: HashMap<&str, usize> = HashMap::new();
        for m in v.nodes.iter().filter_map(|n| n.mesh_id.as_deref()) {
            *shown.entry(m).or_default() += 1;
        }
        let mut out = Vec::new();
        for (k, n) in v.nodes.iter().enumerate() {
            let Some(&mi) = n.mesh_id.as_deref().and_then(|m| index.get(m)) else { continue };
            let still = n.translation == [0.0; 3]
                && n.pivot == [0.0; 3]
                && n.scale == [1.0; 3]
                && n.rotation == [0.0, 0.0, 0.0, 1.0]
                && n.skin_id.is_none()
                && (accept_override || n.material_override.is_none())
                && shown[v.meshes[mi].id] == 1
                && !moving.contains(n.id.as_str())
                && !v.attached.is_some_and(|a| a.contains_key(&n.id))
                && !v.meshes[mi].material_id.is_some_and(|id| imported.contains(id))
                && !parents.contains(n.id.as_str())
                && v.meshes[mi].data.joints.is_empty();
            if still {
                out.push((k, mi));
            }
        }
        out
    }

    /// Joins meshes of one material that hang still on the same part.
    fn merge(&mut self) {
        let mut groups: BTreeMap<(Option<String>, Option<String>), Vec<usize>> = BTreeMap::new();
        for (k, mi) in Self::stationary(&self.view(), false) {
            groups.entry((self.nodes[k].parent.clone(), self.meshes[mi].material.clone())).or_default().push(k);
        }
        self.join_groups(groups.values());
    }

    fn join_groups<'a>(&mut self, groups: impl Iterator<Item = &'a Vec<usize>>) {
        let index: HashMap<&str, usize> = self.meshes.iter().enumerate().map(|(i, m)| (m.id.as_str(), i)).collect();
        let mut gone = HashSet::new();
        let mut joined = Vec::new();
        for nodes in groups.filter(|g| g.len() > 1) {
            let ids: Vec<usize> = nodes.iter().map(|&k| index[self.nodes[k].mesh_id.as_deref().unwrap_or_default()]).collect();
            let mut data = MeshData { closed: true, ..Default::default() };
            let colored = ids.iter().any(|&i| !self.meshes[i].data.colors.is_empty());
            let tangent = ids.iter().all(|&i| !self.meshes[i].data.tangents.is_empty());
            // only an imported look reads UV1, and those are never joined: keep it when all have it
            let second = ids.iter().all(|&i| !self.meshes[i].data.uvs1.is_empty());
            for &i in &ids {
                let d = &self.meshes[i].data;
                let base = data.positions.len() as u32;
                data.positions.extend_from_slice(&d.positions);
                data.normals.extend_from_slice(&d.normals);
                data.uvs.extend_from_slice(&d.uvs);
                if second {
                    data.uvs1.extend_from_slice(&d.uvs1);
                }
                if tangent {
                    data.tangents.extend_from_slice(&d.tangents);
                }
                if colored {
                    if d.colors.is_empty() {
                        data.colors.extend(std::iter::repeat_n([1.0; 4], d.positions.len()));
                    } else {
                        data.colors.extend_from_slice(&d.colors);
                    }
                }
                data.indices.extend(d.indices.iter().map(|t| t.map(|v| v + base)));
                data.closed &= d.closed;
            }
            joined.push((ids[0], data));
            gone.extend(nodes[1..].iter().copied());
        }
        drop(index);
        let mut dead = HashSet::new();
        for &k in &gone {
            dead.extend(self.nodes[k].mesh_id.clone());
        }
        for (i, data) in joined {
            self.meshes[i].data = data;
        }
        let mut k = 0;
        self.nodes.retain(|_| {
            k += 1;
            !gone.contains(&(k - 1))
        });
        let used: HashSet<&str> = self.nodes.iter().filter_map(|n| n.mesh_id.as_deref()).collect();
        self.meshes.retain(|m| !dead.contains(&m.id) || used.contains(m.id.as_str()));
    }
}

/// Says how many meshes the atlas did not take, and why.
fn say_left_out(model: &Model, plan: &Plan, report: &mut Value) {
    let (mut imported, mut finished) = (HashSet::new(), HashSet::new());
    for n in &model.nodes {
        let Some(mesh) = n.mesh_id.as_deref().filter(|m| !plan.moving.contains(*m)) else { continue };
        let own = model.meshes.iter().find(|m| m.id == mesh).and_then(|m| m.material.as_deref());
        if model.imported(n.material_override.as_deref().or(own)) {
            imported.insert(mesh);
        } else if n.material_override.is_some() {
            finished.insert(mesh);
        }
    }
    let why: Vec<String> = [(plan.moving.len(), "moving"), (finished.len(), "finished-look"), (imported.len(), "imported-material")]
        .iter()
        .filter(|c| c.0 > 0)
        .map(|c| format!("{} {}", c.0, c.1))
        .collect();
    report["left_out_imported"] = json!(imported.len());
    report["left_out_finished"] = json!(finished.len());
    report["left_out_moving"] = json!(plan.moving.len());
    if !why.is_empty() {
        report["left_out"] = json!(format!("atlas: meshes left out, keeping their own maps: {}", why.join(", ")));
    }
}

/// Explicit Vulkan experiments must bypass both finished and projection
/// caches. Ordinary warm builds and the disabled path still use both.
pub fn visibility_trial(plan: &Plan) -> bool {
    !plan.bakes.is_empty() && matches!(std::env::var("REZE_ATLAS_GPU").as_deref(), Ok("try" | "verify"))
        && !matches!(std::env::var("REZE_GPU").as_deref(), Ok("off" | "0"))
}

/// Runs the plan on the model and reports what the atlas did.
pub fn finish(model: &mut Model, plan: &Plan) -> Result<Value, String> {
    finish_cached(model, plan, None)
}

impl Plan {
    fn options(&self) -> AtlasOptions {
        self.atlas.clone().unwrap_or(AtlasOptions { size: 1024, count: 4, ..Default::default() })
    }

    /// Preview the same unwrapping and selection as finish, with metadata
    /// in place of the source images. Return effective cache settings.
    pub fn fit_budget(&mut self, mut preview: Model, commands: &mut [Value], limit: u64) -> Result<Value, String> {
        self.budget = None;
        let high = prepare(&mut preview, self);
        sheets::fit_budget(&preview, &high, self, &self.options(), commands, limit)
    }
}

fn prepare(model: &mut Model, plan: &Plan) -> BTreeMap<String, Mesh> {
    model.prepare_paint(plan);
    // the detailed shapes are only there to be read (BTreeMap keeps iteration deterministic)
    let mut high: BTreeMap<String, Mesh> = BTreeMap::new();
    let wanted: HashSet<&String> = plan.bakes.iter().flat_map(|b| &b.high).collect();
    model.meshes.retain(|m| {
        let keep = !wanted.contains(&m.id);
        if !keep {
            high.insert(m.id.clone(), m.clone());
        }
        keep
    });
    if !plan.tints.is_empty() {
        let shift = |id: &str| DVec3::from(plan.shift.get(id).copied().unwrap_or([0.0; 3]));
        let tris = model
            .meshes
            .iter()
            .flat_map(|m| {
                let at = shift(&m.id);
                m.data.indices.iter().map(move |t| t.map(|i| mesh::d3(m.data.positions[i as usize]) + at))
            })
            .collect();
        let tree = bvh::Tree::new(tris);
        let keep: HashSet<String> = model.meshes.iter().filter(|m| model.imported(m.material.as_deref())).map(|m| m.id.clone()).collect();
        for m in &mut model.meshes {
            if let Some(tints) = plan.tints.get(&m.id) {
                // an imported mesh keeps its own vertices and tangents
                if !keep.contains(&m.id) {
                    mesh::refine(&mut m.data, 0.05, tints, shift(&m.id));
                }
                mesh::tint(&mut m.data, tints, shift(&m.id), &tree);
            }
        }
    }
    high
}

/// As `finish`, optionally keeping geometric projections between edits.
/// Material maps, tangent frames and the final sheets are always current.
pub fn finish_cached(model: &mut Model, plan: &Plan, pages: Option<&dyn reze_tex::pages::BakePages>) -> Result<Value, String> {
    let high = prepare(model, plan);
    let mut report = if plan.atlas.is_some() || !plan.bakes.is_empty() {
        let options = plan.options();
        let report = sheets::build(model, &high, plan, &options, pages)?;
        model.merge();
        report
    } else {
        Value::Null
    };
    if plan.atlas.is_some() && report.is_object() {
        say_left_out(model, plan, &mut report);
    }
    let used: HashSet<String> = model
        .meshes
        .iter()
        .filter_map(|m| m.material.clone())
        .chain(model.nodes.iter().filter_map(|n| n.material_override.clone()))
        .collect();
    model.materials.retain(|m| used.contains(&m.1.id));
    let tex: HashSet<String> = model.materials.iter().filter_map(|m| m.1.texture_id.clone()).collect();
    model.textures.retain(|k, _| tex.contains(k));
    Ok(report)
}
