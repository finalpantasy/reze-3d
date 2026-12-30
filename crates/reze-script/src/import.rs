//! `import("file.glb", unit?, up?, rig?)`: a model file as a shape. Static files emit one solid
//! per material; `.glb`/`.gltf` files with skins or animation clips preserve their node hierarchy,
//! textures, skeletons, skin bindings, and clips by default (`rig: false` or `still()` drops them).

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::Path;
use std::rc::Rc;

use glam::{DMat3, DMat4, DQuat, DVec3};
use reze_io::{Options, ScriptImportParts, Up};
use reze_types::morph::{Binding, Delta, WeightTrack};
use reze_types::{
    AlphaMode, ImportedImage, ImportedMaterial, ImportedSampler, ImportedTextureBinding,
    ImportedTextureRole, MaterialDef, MeshData,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::emit::free;
use crate::eval::{times, Look, Mat, Piece, IDENTITY};

const PEEK_JSON_LIMIT: usize = 64 << 20;
/// Maximum memory budget (512 MB) for a rigged glTF/GLB import.
pub const MAX_RIG_IMPORT_BYTES: usize = 512 << 20;
const BIND_EPS: f64 = 1e-4;

/// Recipe, material, bounds and watertightness of each static solid, plus the rig it belongs to.
pub type Imported = Vec<(serde_json::Value, Option<Look>, [f64; 3], [f64; 3], bool, Option<RigRef>)>;

/// The place of a piece in the rigged file it came from.
#[derive(Clone)]
pub struct RigRef {
    asset: Rc<RiggedAsset>,
    /// The number of its primitive; none has it in a file with clips and no mesh.
    prim: usize,
    /// How it was placed before its own placement was written into the recipe.
    base: Mat,
}

impl RigRef {
    pub(crate) fn settled(&self, place: &Mat) -> RigRef {
        RigRef { base: times(place, &self.base), ..self.clone() }
    }
}

/// Imported glTF scene graph, skins, and animation clips kept on a script `Piece` until emit time.
pub struct RiggedAsset {
    stem: String,
    /// What `unit` and `up` do to the whole file.
    units: DMat4,
    nodes: Vec<RigNode>,
    skeletons: Vec<RigSkeleton>,
    clips: Vec<RigClip>,
}

struct RigNode {
    source: usize,
    name: String,
    parent: Option<usize>,
    translation: [f64; 3],
    rotation: [f64; 4],
    scale: [f64; 3],
    /// Primitives placed directly on this node (`[0]`) and extra child nodes (`[1..]`).
    prims: Vec<RigPrim>,
    skeleton: Option<usize>,
}

struct RigPrim {
    number: usize,
    /// In the space of the node, or with a skeleton where the binds of the joints have it.
    mesh: MeshData,
    morphs: Vec<Delta>,
    defaults: Vec<f32>,
    node_weights: Option<Vec<f32>>,
    skin_joints: Vec<[u16; 4]>,
    skin_weights: Vec<[f32; 4]>,
}

/// The joints of a skin, then the other nodes that move them or hang on them.
struct RigSkeleton {
    name: String,
    joints: Vec<RigJoint>,
    /// Where the joints stood when the skin was drawn, if the file rests in another pose.
    binds: Option<Vec<DMat4>>,
}

struct RigJoint {
    name: String,
    parent_pos: Option<usize>,
    translation: [f64; 3],
    rotation: [f64; 4],
    scale: [f64; 3],
}

struct RigClip {
    name: String,
    duration_s: f64,
    tracks: Vec<RigTrack>,
    weights: HashMap<usize, WeightTrack>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrackTarget {
    Node(usize),
    Joint(usize, usize),
}

struct RigTrack {
    targets: Vec<TrackTarget>,
    path: &'static str,
    interpolation: &'static str,
    keyframes: Vec<(f64, Vec<f64>)>,
}

pub fn import(
    base: &Path,
    file: &str,
    unit: Option<f64>,
    up: Option<&str>,
    keep_rig: bool,
    notes: &mut Vec<String>,
) -> Result<Imported, String> {
    let fail = |m: String| format!("import: {m}");
    let up = match up {
        None => None,
        Some("y" | "Y") => Some(Up::Y),
        Some("z" | "Z") => Some(Up::Z),
        Some(other) => return Err(fail(format!("the up axis is \"y\" or \"z\", not \"{other}\""))),
    };
    if unit.is_some_and(|u| u <= 0.0 || !u.is_finite()) {
        return Err(fail("the size of one file unit must be more than zero, for example 1mm".into()));
    }
    let options = Options { unit, up };
    let path = base.join(file);
    let path = std::path::absolute(&path).unwrap_or(path);
    std::fs::metadata(&path).map_err(|e| {
        fail(format!("cannot open '{}': {e}; the path is relative to the script file", path.display()))
    })?;
    let stem = path.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    let ext = path.extension().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();

    let json = if matches!(ext.as_str(), "glb" | "gltf") { peek_json(&path) } else { None };
    // an imported shape holds no lamp, so say that it stayed behind
    if json.as_ref().is_some_and(|root| on_nodes(root, "KHR_lights_punctual")) {
        notes.push(format!("import: lamps (KHR_lights_punctual) in '{file}' are not carried over"));
    }
    if json.as_ref().is_some_and(has_rig_json) {
        return import_with_budget(&path, &stem, options, keep_rig, MAX_RIG_IMPORT_BYTES).map_err(fail);
    }

    let materials = if matches!(ext.as_str(), "glb" | "gltf") {
        let parts = reze_io::capture_script_parts_with_instance_check(&path, options, |model, image_bytes| {
            let estimate = estimate_model_bytes(model, false, image_bytes);
            check_model_budget(estimate, "import", &path, MAX_RIG_IMPORT_BYTES).map(|_| ())
        }).map_err(fail)?;
        match parts {
            ScriptImportParts::Legacy(parts) => parts,
            ScriptImportParts::Captured(parts) => {
                let mut out = Vec::new();
                for part in parts {
                    let mut mat = serde_json::to_value(&part.look).map_err(|e| fail(e.to_string()))?;
                    let id = hashed_material_id(&stem, &part.look.id, part.material, &mat).map_err(fail)?;
                    mat["id"] = json!(id);
                    mat["op"] = json!("create_imported_material");
                    let look = Look { id, texture: None, material: mat, base: None };
                    let (lo, hi) = part.mesh.bounds();
                    let closed = part.mesh.closed;
                    out.push((json!({"op": "raw_mesh", "mesh": part.mesh}), Some(look), lo.map(f64::from), hi.map(f64::from), closed, None));
                }
                if out.is_empty() {
                    return Err(fail(format!("'{file}' has no triangles")));
                }
                return Ok(out);
            }
        }
    } else {
        reze_io::part_materials(&path, options).map_err(fail)?
    };
    // names what the files hold, so a changed one is never taken for what was made before
    let stamp = reze_io::stamp(&path, options).map_err(fail)?;
    let mut out = Vec::new();
    for reze_io::PartMaterial { material, look: found, lo, hi, closed, vertices, triangles } in materials {
        let mut recipe = json!({"op": "file", "path": path.to_string_lossy(), "stamp": stamp});
        // Keep the measured size for the sharing plan without opening the file again.
        recipe[crate::places::MESH_COUNTS] = json!([vertices, triangles]);
        if let Some(m) = material {
            recipe["material"] = json!(m);
        }
        if let Some(unit) = unit {
            recipe["unit"] = json!(unit);
        }
        if let Some(up) = up {
            recipe["up"] = json!(if up == Up::Z { "z" } else { "y" });
        }
        let look = found.map(|m| {
            let mut made = json!({
                "base_color": m.base_color,
                "metallic": m.metallic,
                "roughness": m.roughness,
                "emissive": m.emissive,
                "double_sided": m.double_sided,
            });
            match m.alpha {
                "BLEND" => made["alpha_mode"] = json!(AlphaMode::Blend),
                "MASK" => made["alpha_mode"] = json!(AlphaMode::Mask { cutoff: m.alpha_cutoff }),
                _ => {}
            }
            if let Some(coat) = m.clearcoat {
                made["clearcoat"] = json!(coat);
            }
            let clean = sanitize(&format!("{stem}_{}", m.name));
            let textured = [
                m.base_texture,
                m.metal_rough_texture,
                m.normal_texture,
                m.emissive_texture,
                m.occlusion_texture,
            ]
            .iter()
            .any(Option::is_some);
            if let (true, Some(at)) = (textured, material) {
                made["texture_id"] = json!(reze_io::texture_id(&path, at, options));
            }
            let tag = path
                .to_string_lossy()
                .bytes()
                .fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
            Look {
                id: format!("{clean}_{}_{:04x}", material.unwrap_or(0), tag & 0xffff),
                texture: None,
                material: made,
                base: None,
            }
        });
        out.push((recipe, look, lo, hi, closed, None));
    }
    if out.is_empty() {
        return Err(fail(format!("'{file}' has no triangles")));
    }
    Ok(out)
}

fn sanitize(s: &str) -> String {
    let out: String = s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if out.is_empty() { "item".into() } else { out }
}

fn hashed_material_id(stem: &str, name: &str, slot: Option<usize>, mat: &Value) -> Result<String, String> {
    struct HashWriter<'a>(&'a mut Sha256);
    impl std::io::Write for HashWriter<'_> {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.update(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let clean = sanitize(&format!("{stem}_{name}"));
    let mut hasher = Sha256::new();
    serde_json::to_writer(HashWriter(&mut hasher), mat).map_err(|e| e.to_string())?;
    Ok(format!("{clean}_{}_{:x}", slot.map_or_else(|| "default".into(), |i| i.to_string()), hasher.finalize()))
}

/// Fast header-only peek at the JSON of a `.glb`/`.gltf` (without mmap or modifying static
/// capture behavior).
fn peek_json(path: &Path) -> Option<Value> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 20];
    f.read_exact(&mut head).ok()?;
    let json_bytes = if &head[0..4] == b"glTF" && u32::from_le_bytes(head[4..8].try_into().unwrap()) == 2 {
        let len = u32::from_le_bytes(head[12..16].try_into().unwrap()) as usize;
        let kind = u32::from_le_bytes(head[16..20].try_into().unwrap());
        if kind != 0x4E4F_534A || len == 0 || len > PEEK_JSON_LIMIT {
            return None;
        }
        let mut buf = vec![0u8; len];
        f.read_exact(&mut buf).ok()?;
        buf
    } else {
        let mut buf = head.to_vec();
        f.take(PEEK_JSON_LIMIT as u64).read_to_end(&mut buf).ok()?;
        buf
    };
    serde_json::from_slice(&json_bytes).ok()
}

/// True if the file lists non-empty `skins` or `animations`.
fn has_rig_json(root: &Value) -> bool {
    let non_empty = |k: &str| root.get(k).and_then(Value::as_array).is_some_and(|a| !a.is_empty());
    non_empty("skins") || non_empty("animations")
        || root["nodes"].as_array().into_iter().flatten().any(|n| n.get("weights").is_some())
        || root["meshes"].as_array().into_iter().flatten().any(|m| {
            m.get("weights").is_some()
                || m["primitives"].as_array().into_iter().flatten().any(|p| p.get("targets").is_some())
        })
}

fn format_mb(bytes: usize) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn check_file_budget(path: &Path, max_bytes: usize) -> Result<(), String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("cannot inspect '{}': {e}", path.display()))?;
    let file_len = meta.len() as usize;
    if meta.len() > max_bytes as u64 {
        return Err(format!(
            "rigged import '{}' is {:.1} MB, over the {:.1} MB import budget; simplify or split the model before importing",
            path.display(),
            format_mb(file_len),
            format_mb(max_bytes),
        ));
    }
    let ext = path.extension().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if ext == "gltf" {
        if let Ok(f) = std::fs::File::open(path) {
            let mut buf = Vec::new();
            let _ = f.take(PEEK_JSON_LIMIT as u64).read_to_end(&mut buf);
            if let Ok(root) = serde_json::from_slice::<Value>(&buf) {
                let mut total: u64 = meta.len();
                if let Some(buffers) = root.get("buffers").and_then(Value::as_array) {
                    for b in buffers {
                        if let Some(bl) = b.get("byteLength").and_then(Value::as_u64) {
                            total = total.saturating_add(bl);
                        }
                    }
                }
                if total > max_bytes as u64 {
                    return Err(format!(
                        "rigged import '{}' needs {:.1} MB (file + buffers), over the {:.1} MB import budget; simplify or split the model before importing",
                        path.display(),
                        total as f64 / (1024.0 * 1024.0),
                        format_mb(max_bytes),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn estimate_model_bytes(model: &reze_io::Model, keep_rig: bool, captured_image_bytes: usize) -> (usize, &'static str) {
    let img_bytes: usize = model.images.iter().map(|i| i.data.len()).fold(captured_image_bytes, usize::saturating_add);
    // each node that places a mesh gets its own copy of it
    let mut placed = vec![0usize; model.meshes.len()];
    for mi in model.nodes.iter().filter_map(|n| n.mesh) {
        if let Some(count) = placed.get_mut(mi) {
            *count += 1;
        }
    }
    let mut mesh_bytes: usize = 0;
    for (m, &count) in model.meshes.iter().zip(&placed) {
        for p in &m.prims {
            let n = p.positions.len();
            let one = n.saturating_mul(12 + 12 + 8 + 8 + 16 + 16)
                .saturating_add(p.uvs1.len().saturating_mul(8))
                .saturating_add(p.colors.len().saturating_mul(16))
                .saturating_add(p.tangents.len().saturating_mul(16))
                .saturating_add(p.indices.len().saturating_mul(4))
                .saturating_add(p.joints.len().saturating_mul(8))
                .saturating_add(p.weights.len().saturating_mul(16));
            // `keep_rig` keeps both `RigPrim.mesh` and the static fallback copy.
            let one = if keep_rig { one.saturating_mul(2) } else { one };
            mesh_bytes = mesh_bytes.saturating_add(one.saturating_mul(count.max(1)));
            // Additional glTF sets stay on the source model. Editable copies
            // pack their active joints into the four slots charged above.
            for set in &p.extra_skin {
                mesh_bytes = mesh_bytes.saturating_add(set.joints.len().saturating_mul(8))
                    .saturating_add(set.weights.len().saturating_mul(16));
            }
        }
    }
    let node_bytes = model.nodes.len().saturating_mul(std::mem::size_of::<RigNode>() + 64);
    let skin_bytes: usize = model
        .skins
        .iter()
        .map(|s| s.joints.len().saturating_mul(std::mem::size_of::<RigJoint>() + std::mem::size_of::<DMat4>() + 16))
        .fold(0usize, usize::saturating_add);
    let clip_bytes: usize = model
        .clips
        .iter()
        .flat_map(|c| &c.channels)
        .map(|ch| {
            let raw = ch.times.len().saturating_mul(4).saturating_add(ch.values.len().saturating_mul(4));
            let decoded = ch.values.len().saturating_mul(8).saturating_add(ch.times.len().saturating_mul(32));
            raw.saturating_add(decoded)
        })
        .fold(0usize, usize::saturating_add);

    let total = img_bytes
        .saturating_add(mesh_bytes)
        .saturating_add(node_bytes)
        .saturating_add(skin_bytes)
        .saturating_add(clip_bytes);
    let biggest = [
        (img_bytes, "images"),
        (mesh_bytes, "meshes"),
        (clip_bytes, "animations"),
        (node_bytes, "nodes"),
        (skin_bytes, "skeletons"),
    ]
    .into_iter()
    .max_by_key(|x| x.0)
    .map_or("data", |x| x.1);
    (total, biggest)
}

/// A script places only the selected scene. Preserve source node indices
/// for the skin joints and animation channels while pruning dormant bindings.
fn select_rig_scene(model: &mut reze_io::Model) -> Result<(), String> {
    if model.scene_nodes.is_empty() {
        return Ok(());
    }
    let selected = |i: usize| model.scene_nodes.get(i).copied().unwrap_or(true);
    let mut skins = HashMap::new();
    for (i, n) in model.nodes.iter_mut().enumerate() {
        if !selected(i) {
            n.mesh = None;
            n.skin = None;
        } else if let Some(si) = n.skin {
            skins.insert(si, 0);
        }
    }
    for (i, skin) in std::mem::take(&mut model.skins).into_iter().enumerate() {
        let Some(index) = skins.get_mut(&i) else { continue };
        if skin.joints.iter().any(|&j| !selected(j)) {
            return Err(format!("skin '{}' has a joint outside the selected scene", skin.name));
        }
        *index = model.skins.len();
        model.skins.push(skin);
    }
    for n in &mut model.nodes {
        if let Some(i) = n.skin {
            n.skin = Some(skins[&i]);
        }
    }
    for clip in &mut model.clips {
        clip.channels.retain(|c| selected(c.node));
    }
    model.clips.retain(|c| !c.channels.is_empty());
    Ok(())
}

/// Computes world transforms in a single `O(N)` pass over topological `order`
/// (replaces the `O(N * D)` parent-chain walk in `reze_io::Model::world`).
fn compute_world(nodes: &[reze_io::Node], order: &[usize]) -> Vec<DMat4> {
    let mut world = vec![DMat4::IDENTITY; nodes.len()];
    for &i in order {
        let m = nodes[i].matrix();
        world[i] = match nodes[i].parent {
            Some(p) => world[p] * m,
            None => m,
        };
    }
    world
}

/// True if a node of the file holds this extension.
fn on_nodes(root: &Value, extension: &str) -> bool {
    root["nodes"].as_array().is_some_and(|all| all.iter().any(|n| n["extensions"].get(extension).is_some()))
}

/// The estimated memory of the model, or the plain refusal when it is over the budget.
fn check_model_budget(
    (est_bytes, biggest): (usize, &str),
    what: &str,
    path: &Path,
    max_bytes: usize,
) -> Result<usize, String> {
    if est_bytes > max_bytes {
        return Err(format!(
            "{what} '{}' is estimated at {:.1} MB (mostly {biggest}), over the {:.1} MB import budget; simplify or split the model before importing",
            path.display(),
            format_mb(est_bytes),
            format_mb(max_bytes),
        ));
    }
    Ok(est_bytes)
}

/// Imports a rigged/animated glTF or GLB with an explicit memory budget (`MAX_RIG_IMPORT_BYTES`
/// by default), refusing cleanly with a plain reason if exceeded.
pub fn import_with_budget(
    path: &Path,
    stem: &str,
    options: Options,
    keep_rig: bool,
    max_bytes: usize,
) -> Result<Imported, String> {
    check_file_budget(path, max_bytes)?;
    // a rig keeps the file as it is, and `unit` and `up` place the whole of it at the end
    let (mut model, shapes) = reze_io::load_with_morphs(path, if keep_rig { Options::default() } else { options }, max_bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let (base_bytes, biggest) = estimate_model_bytes(&model, keep_rig, 0);
    let biggest = if shapes.decoded_bytes > base_bytes { "morph targets" } else { biggest };
    let estimate = (base_bytes.saturating_add(shapes.decoded_bytes), biggest);
    let est_bytes = check_model_budget(estimate, "rigged import", path, max_bytes)?;
    select_rig_scene(&mut model)?;
    let looks = build_model_looks(&model, path, stem)?;
    let look = |prim: &reze_io::Prim| prim.material.and_then(|m| looks.get(m).cloned().flatten());
    let mut order = parents_first(&model.nodes);
    order.retain(|&i| model.in_scene(i));
    let world = compute_world(&model.nodes, &order);

    if !keep_rig {
        let mut out = Vec::new();
        for (ni, node) in model.nodes.iter().enumerate() {
            let Some(mi) = node.mesh else { continue };
            let wm = node.skin.map_or(world[ni], |si| {
                let s = &model.skins[si];
                match (s.joints.first(), s.inverse_bind.first()) {
                    (Some(&j), Some(ib)) if j < world.len() => world[j] * DMat4::from_cols_array(&ib.map(f64::from)),
                    _ => DMat4::IDENTITY,
                }
            });
            for (pi, prim) in model.meshes[mi].prims.iter().enumerate() {
                if prim.indices.is_empty() {
                    continue;
                }
                let mut mesh = prim_to_mesh_data(prim, &model.meshes[mi].name)?;
                if let Some(m) = &shapes.meshes[mi] {
                    apply_defaults(&mut mesh, &m.prims[pi], shapes.node_weights[ni].as_deref().unwrap_or(&m.weights))?;
                }
                transform_mesh_data(&mut mesh, wm)?;
                let (lo, hi) = mesh.bounds();
                out.push((json!({"op": "raw_mesh", "mesh": mesh}), look(prim), lo.map(f64::from), hi.map(f64::from), false, None));
            }
        }
        if out.is_empty() {
            return Err(format!("'{}' has no triangles", path.display()));
        }
        return Ok(out);
    }

    let turn = if options.up == Some(Up::Z) { DQuat::from_rotation_x(-std::f64::consts::FRAC_PI_2) } else { DQuat::IDENTITY };
    let units = DMat4::from_scale_rotation_translation(DVec3::splat(options.unit.unwrap_or(1.0)), turn, DVec3::ZERO);
    let bones = Bones::of(&model, &world, &order)?;

    // Precompute O(N) ancestor maps once instead of walking up the hierarchy per node/channel.
    let mut non_joint_ancestor: Vec<Option<usize>> = vec![None; model.nodes.len()];
    for &ni in &order {
        non_joint_ancestor[ni] = match model.nodes[ni].parent {
            Some(p) if bones.is_joint(p) || bones.is_attached(p) => non_joint_ancestor[p],
            other => other,
        };
    }

    let mut nodes = Vec::new();
    let mut node_idx_map: HashMap<usize, usize> = HashMap::new();
    let mut solids = Vec::new();
    for &ni in &order {
        let rn = &model.nodes[ni];
        let joint = bones.is_joint(ni);
        let attached_empty = bones.is_attached(ni);
        // the skeleton a mesh follows: that of its skin, or that of the bone it hangs on
        let held = rn.mesh.filter(|_| rn.skin.is_none()).and_then(|_| bones.holder(&model.nodes, ni));
        let skeleton = rn.mesh.and_then(|_| rn.skin.map(|si| bones.of_skin[si]).or(held.map(|h| h.0)));
        if (joint || attached_empty) && skeleton.is_none() {
            if rn.mesh.is_some_and(|m| shapes.meshes[m].is_some()) {
                return Err(format!("node '{}': cannot preserve morph targets on this skeleton joint", rn.name));
            }
            continue;
        }
        // SceneStore parents must be scene nodes, not skeleton joints or bone-attached sockets.
        let parent_src = non_joint_ancestor[ni];
        let (translation, rotation, scale) = if joint || (held.is_some() && bones.in_skeleton(ni)) {
            NO_MOVE
        } else if parent_src == rn.parent {
            (rn.translation, norm_quat(rn.rotation, &rn.name)?, rn.scale)
        } else {
            let local = match parent_src {
                Some(ps) => world[ps].inverse() * world[ni],
                None => world[ni],
            };
            match decompose_trs(local, &rn.name) {
                // its joint places it, not this node
                Err(_) if held.is_some() => NO_MOVE,
                made => made?,
            }
        };
        let mut prims = Vec::new();
        if let Some(mi) = rn.mesh {
            let gm = &model.meshes[mi];
            for (pi, prim) in gm.prims.iter().enumerate() {
                if prim.indices.is_empty() {
                    continue;
                }
                let mut mesh = prim_to_mesh_data(prim, &gm.name)?;
                let (mut morphs, defaults) = shapes.meshes[mi].as_ref()
                    .map(|m| (m.prims[pi].clone(), m.weights.clone())).unwrap_or_default();
                let node_weights = shapes.node_weights[ni].clone();
                let mut still = mesh.clone();
                apply_defaults(&mut still, &morphs, node_weights.as_deref().unwrap_or(&defaults))?;
                let (mut skin_joints, mut skin_weights) = (Vec::new(), Vec::new());
                if let Some(si) = rn.skin {
                    (skin_joints, skin_weights) = validate_skin_streams(prim, mesh.positions.len(), model.skins[si].joints.len(), &gm.name)?;
                    let drawn = bones.drawn[bones.of_skin[si]];
                    transform_with_morphs(&mut mesh, &mut morphs, drawn)?;
                    transform_mesh_data(&mut still, units * drawn)?;
                } else {
                    if let Some((_, pos, place)) = held {
                        transform_with_morphs(&mut mesh, &mut morphs, place)?;
                        skin_joints = vec![[pos as u16, 0, 0, 0]; mesh.positions.len()];
                        skin_weights = vec![[1.0, 0.0, 0.0, 0.0]; mesh.positions.len()];
                    }
                    transform_mesh_data(&mut still, units * world[ni])?;
                }
                prims.push(RigPrim { number: solids.len(), mesh, morphs, defaults, node_weights, skin_joints, skin_weights });
                solids.push((still, look(prim)));
            }
        }
        if !joint && !attached_empty {
            node_idx_map.insert(ni, nodes.len());
        }
        nodes.push(RigNode {
            source: ni,
            name: if rn.name.trim().is_empty() { format!("node_{ni}") } else { rn.name.clone() },
            parent: if joint || attached_empty { None } else { parent_src.and_then(|p| node_idx_map.get(&p).copied()) },
            translation,
            rotation,
            scale,
            prims,
            skeleton,
        });
    }

    // Build O(1) lookup from source node -> skeleton joint positions once for all clips.
    let mut node_to_joints: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
    for (k, place) in bones.place.iter().enumerate() {
        for (&node_idx, &pos) in place {
            node_to_joints.entry(node_idx).or_default().push((k, pos));
        }
    }
    let mut clips = Vec::with_capacity(model.clips.len());
    let mut decoded_clip_bytes = est_bytes.min(max_bytes);
    for clip in &model.clips {
        let mut tracks = Vec::new();
        let mut weights = HashMap::new();
        let mut seen = HashSet::new();
        let mut max_t = 0.0f64;
        for ch in &clip.channels {
            if ch.path == "weights" {
                // Keep all cubic tangents and preserve STEP exactly. The emitted node
                // and the final clip name are known only after placement.
                max_t = max_t.max(*ch.times.last().ok_or("empty weights sampler")? as f64);
                weights.insert(ch.node, WeightTrack {
                    clip: clip.name.clone(), interpolation: ch.interpolation.into(),
                    times: ch.times.clone(), values: ch.values.clone(),
                });
                continue;
            }
            if ch.times.is_empty() || ch.node >= model.nodes.len() {
                continue;
            }
            let mut targets: Vec<TrackTarget> = node_to_joints
                .get(&ch.node)
                .map(|v| v.iter().map(|&(k, pos)| TrackTarget::Joint(k, pos)).collect())
                .unwrap_or_default();
            // below a bone the joint does it all; above one the other things on the node move too
            if targets.is_empty() || !bones.below_joint[ch.node] {
                targets.extend(node_idx_map.get(&ch.node).map(|n| TrackTarget::Node(*n)));
            }
            if targets.is_empty() || !seen.insert((ch.node, ch.path)) {
                continue;
            }
            let (interpolation, keyframes) = decode_channel(ch)?;
            if keyframes.is_empty() {
                continue;
            }
            let extra_bytes: usize = keyframes
                .iter()
                .map(|(_, v)| 16 + std::mem::size_of::<Vec<f64>>() + v.len().saturating_mul(8))
                .sum();
            let raw_est = ch.values.len().saturating_mul(8).saturating_add(ch.times.len().saturating_mul(32));
            if extra_bytes > raw_est {
                decoded_clip_bytes = decoded_clip_bytes.saturating_add(extra_bytes - raw_est);
                if decoded_clip_bytes > max_bytes {
                    return Err(format!(
                        "rigged import '{}' animation data expanded to {:.1} MB, over the {:.1} MB import budget; simplify or split the model before importing",
                        path.display(),
                        format_mb(decoded_clip_bytes),
                        format_mb(max_bytes),
                    ));
                }
            }
            if let Some(&(last_t, _)) = keyframes.last() {
                max_t = max_t.max(last_t);
            }
            tracks.push(RigTrack { targets, path: ch.path, interpolation, keyframes });
        }
        if !tracks.is_empty() || !weights.is_empty() {
            clips.push(RigClip { name: clip.name.clone(), duration_s: max_t.max(1e-3), tracks, weights });
        }
    }

    // Static fallback Pieces (used by `still()`, bounds queries, and `emit.rs` material marking).
    let asset = Rc::new(RiggedAsset { stem: stem.to_string(), units, nodes, skeletons: bones.skeletons, clips });
    let rig = |prim: usize| Some(RigRef { asset: asset.clone(), prim, base: IDENTITY });
    let mut out: Imported = Vec::new();
    for (number, (mesh, look)) in solids.into_iter().enumerate() {
        let (lo, hi) = mesh.bounds();
        out.push((json!({"op": "raw_mesh", "mesh": mesh}), look, lo.map(f64::from), hi.map(f64::from), false, rig(number)));
    }
    if out.is_empty() {
        out.push((json!({}), None, [0.0; 3], [0.0; 3], false, rig(usize::MAX)));
    }
    Ok(out)
}

type Trs = ([f64; 3], [f64; 4], [f64; 3]);
const NO_MOVE: Trs = ([0.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 3]);

/// The nodes in an order with every parent before its children.
fn parents_first(nodes: &[reze_io::Node]) -> Vec<usize> {
    let mut seen = vec![false; nodes.len()];
    let mut order = Vec::with_capacity(nodes.len());
    for i in 0..nodes.len() {
        let first = order.len();
        let mut at = Some(i);
        while let Some(n) = at.filter(|n| !seen[*n]) {
            seen[n] = true;
            order.push(n);
            at = nodes[n].parent;
        }
        order[first..].reverse();
    }
    order
}

fn above(nodes: &[reze_io::Node], node: usize) -> impl Iterator<Item = usize> + '_ {
    std::iter::successors(nodes[node].parent, |n| nodes[*n].parent)
}

/// Whether two transforms are the same, for a model about as large as they say.
fn close(a: DMat4, b: DMat4, reach: f64) -> bool {
    let (a, b) = (a.to_cols_array(), b.to_cols_array());
    let size = b[..12].iter().fold(0.0f64, |s, x| s.max(x.abs()));
    (0..16).all(|i| (a[i] - b[i]).abs() <= BIND_EPS * if i < 12 { size } else { size.max(reach) })
}

fn singular(m: DMat4) -> bool {
    let size: f64 = [m.x_axis, m.y_axis, m.z_axis].iter().map(|c| c.length()).product();
    !m.is_finite() || size < 1e-30 || m.determinant().abs() < size * 1e-9
}

/// The skeletons of a file: the joints of each skin in their order, then what the bones hang on
/// and what hangs on them, as far as it moves or places anything.
struct Bones {
    skeletons: Vec<RigSkeleton>,
    /// The skeleton of each skin; skins with the same bones share one.
    of_skin: Vec<usize>,
    /// The joint of each node, by skeleton.
    place: Vec<HashMap<usize, usize>>,
    /// What the binds of a skeleton do to its skin.
    drawn: Vec<DMat4>,
    /// Where each joint stands for the skin as it is kept.
    stand: Vec<Vec<DMat4>>,
    /// The skeleton of each joint of a skin.
    owner: HashMap<usize, usize>,
    /// Empty/socket nodes below a bone, kept inside their parent bone's skeleton so they move with every clip.
    attached: HashSet<usize>,
    /// Source nodes that lie strictly below a joint (precomputed in O(N)).
    below_joint: Vec<bool>,
}

impl Bones {
    fn is_joint(&self, node: usize) -> bool {
        self.owner.contains_key(&node)
    }
    fn is_attached(&self, node: usize) -> bool {
        self.attached.contains(&node)
    }
    fn in_skeleton(&self, node: usize) -> bool {
        self.place.iter().any(|p| p.contains_key(&node))
    }
    /// The skeleton and joint that hold a node, and where the node stands for them.
    fn holder(&self, nodes: &[reze_io::Node], node: usize) -> Option<(usize, usize, DMat4)> {
        let k = std::iter::once(node)
            .chain(above(nodes, node))
            .find_map(|n| self.owner.get(&n).copied().or_else(|| self.place.iter().position(|p| p.contains_key(&n))))?;
        let mut local = DMat4::IDENTITY;
        for n in std::iter::once(node).chain(above(nodes, node)) {
            if let Some(&pos) = self.place[k].get(&n) {
                return Some((k, pos, self.stand[k][pos] * local));
            }
            local = nodes[n].matrix() * local;
        }
        None
    }

    fn of(model: &reze_io::Model, world: &[DMat4], order: &[usize]) -> Result<Bones, String> {
        let nodes = &model.nodes;
        let moving: HashSet<usize> =
            model.clips.iter().flat_map(|c| &c.channels).filter(|c| c.path != "weights" && !c.times.is_empty()).map(|c| c.node).collect();
        let idle = |n: usize| !moving.contains(&n) && nodes[n].matrix().abs_diff_eq(DMat4::IDENTITY, 1e-9);

        let mut bones = Bones {
            skeletons: Vec::new(),
            of_skin: Vec::new(),
            place: Vec::new(),
            drawn: Vec::new(),
            stand: Vec::new(),
            owner: HashMap::new(),
            attached: HashSet::new(),
            below_joint: vec![false; nodes.len()],
        };
        let mut first_skin: Vec<usize> = Vec::new();
        let mut skin_buckets: HashMap<u64, Vec<usize>> = HashMap::new();
        for (si, skin) in model.skins.iter().enumerate() {
            if skin.joints.is_empty() {
                return Err(format!("skin '{}' has no joints", skin.name));
            }
            if skin.inverse_bind.len() != skin.joints.len() {
                return Err(format!("skin '{}' has {} joints but {} inverseBindMatrices", skin.name, skin.joints.len(), skin.inverse_bind.len()));
            }
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            skin.joints.hash(&mut hasher);
            for m in &skin.inverse_bind {
                for &x in m {
                    x.to_bits().hash(&mut hasher);
                }
            }
            let h = hasher.finish();
            let same = skin_buckets.get(&h).and_then(|bucket| {
                bucket.iter().copied().find(|&fs_idx| {
                    let s = &model.skins[first_skin[fs_idx]];
                    s.joints == skin.joints && s.inverse_bind == skin.inverse_bind
                })
            });
            let idx = same.unwrap_or(first_skin.len());
            bones.of_skin.push(idx);
            if same.is_none() {
                for j in &skin.joints {
                    bones.owner.entry(*j).or_insert(idx);
                }
                first_skin.push(si);
                skin_buckets.entry(h).or_default().push(idx);
            }
        }

        // Single O(N) pass to find the nearest ancestor joint for every node.
        let mut nearest_joint_ancestor: Vec<Option<usize>> = vec![None; nodes.len()];
        for &ni in order {
            if let Some(p) = nodes[ni].parent {
                nearest_joint_ancestor[ni] = if bones.is_joint(p) {
                    Some(p)
                } else {
                    nearest_joint_ancestor[p]
                };
            }
            bones.below_joint[ni] = nearest_joint_ancestor[ni].is_some();
        }

        // Keep moving nodes between a bone and a held mesh, AND keep all empties/sockets
        // parented below a bone inside that bone's skeleton so they move in every clip.
        let mut extra_children: Vec<Vec<usize>> = vec![Vec::new(); first_skin.len()];
        let mut extra_seen: Vec<HashSet<usize>> = vec![HashSet::new(); first_skin.len()];
        for &ni in order {
            let rn = &nodes[ni];
            if rn.skin.is_some() || bones.is_joint(ni) {
                continue;
            }
            let Some(ancestor_j) = nearest_joint_ancestor[ni] else { continue };
            let skel_idx = bones.owner[&ancestor_j];
            if rn.mesh.is_none() {
                let mut seg = Vec::new();
                let mut at = Some(ni);
                while let Some(cur) = at {
                    if cur == ancestor_j || bones.is_joint(cur) {
                        break;
                    }
                    seg.push(cur);
                    at = nodes[cur].parent;
                }
                for &a in seg.iter().rev() {
                    if extra_seen[skel_idx].insert(a) {
                        extra_children[skel_idx].push(a);
                        if nodes[a].mesh.is_none() {
                            bones.attached.insert(a);
                        }
                    }
                }
            } else {
                let mut at = rn.parent;
                while let Some(cur) = at {
                    if cur == ancestor_j || bones.is_joint(cur) {
                        break;
                    }
                    if moving.contains(&cur) && extra_seen[skel_idx].insert(cur) {
                        extra_children[skel_idx].push(cur);
                    }
                    at = nodes[cur].parent;
                }
            }
        }

        for (si, extras) in first_skin.into_iter().zip(extra_children) {
            let skin = &model.skins[si];
            let mut all = skin.joints.clone();
            let mut place: HashMap<usize, usize> = all.iter().enumerate().map(|(i, n)| (*n, i)).collect();
            if place.len() != all.len() {
                return Err(format!("skin '{}' lists a joint twice", skin.name));
            }
            let mut done = HashSet::new();
            for n in skin.joints.iter().copied().chain(extras.iter().copied()) {
                for a in std::iter::once(n).chain(above(nodes, n)) {
                    if !done.insert(a) {
                        break;
                    }
                    if !place.contains_key(&a) && !idle(a) {
                        place.insert(a, all.len());
                        all.push(a);
                    }
                }
            }
            // Ensure every attached empty/socket below a bone is kept even if its local TRS is idle.
            for n in extras {
                if !place.contains_key(&n) {
                    place.insert(n, all.len());
                    all.push(n);
                }
            }
            if all.len() > u16::MAX as usize {
                return Err(format!("skin '{}' has too many joints", skin.name));
            }
            let mut used = HashSet::with_capacity(all.len());
            let mut next_suffix: HashMap<String, usize> = HashMap::new();
            let names: Vec<String> = all
                .iter()
                .enumerate()
                .map(|(pos, n)| {
                    if nodes[*n].name.trim().is_empty() {
                        unique_name_fast(&format!("joint_{pos}"), &mut used, &mut next_suffix)
                    } else {
                        unique_name_fast(&nodes[*n].name, &mut used, &mut next_suffix)
                    }
                })
                .collect();
            // O(N) nearest-in-place lookup instead of walking ancestors per joint.
            let mut nearest_in_place: Vec<Option<usize>> = vec![None; nodes.len()];
            for &ni in order {
                nearest_in_place[ni] = match nodes[ni].parent {
                    Some(p) => place.get(&p).copied().or(nearest_in_place[p]),
                    None => None,
                };
            }
            let parent_pos: Vec<Option<usize>> = all.iter().map(|n| nearest_in_place[*n]).collect();

            // The skin is kept where its binds put it at rest. Then a joint stands for the skin
            // where it stands in the scene, except in a file that rests in another pose.
            let bind: Vec<DMat4> = skin.inverse_bind.iter().map(|ib| DMat4::from_cols_array(&ib.map(f64::from))).collect();
            let flat = all.iter().any(|n| singular(world[*n]));
            let mut drawn = skin.joints.iter().zip(&bind).find(|(n, _)| !singular(world[**n])).map_or(DMat4::IDENTITY, |(n, b)| world[*n] * *b);
            let reach = all.iter().fold(0.0f64, |r, n| r.max(world[*n].w_axis.truncate().abs().max_element()));
            if close(drawn, DMat4::IDENTITY, reach.min(1.0)) {
                drawn = DMat4::IDENTITY;
            }
            let rests = !flat && skin.joints.iter().zip(&bind).all(|(n, b)| close(world[*n] * *b, drawn, reach));
            let mut stand: Vec<DMat4> = all.iter().map(|n| world[*n]).collect();
            if !rests {
                for (pos, b) in bind.iter().enumerate() {
                    if singular(*b) {
                        return Err(format!("skin '{}' joint '{}' has singular inverseBindMatrix", skin.name, names[pos]));
                    }
                    stand[pos] = drawn * b.inverse();
                }
            }
            if flat {
                // a joint shrunk to nothing can't be bound where it rests: open in the bind pose
                for &n in order {
                    if let Some(&pos) = place.get(&n).filter(|p| **p >= bind.len()) {
                        stand[pos] = parent_pos[pos].map_or(DMat4::IDENTITY, |p| stand[p]) * nodes[n].matrix();
                    }
                }
            }
            let mut joints = Vec::with_capacity(all.len());
            for (pos, n) in all.iter().enumerate() {
                let (translation, rotation, scale) = if flat {
                    decompose_trs(parent_pos[pos].map_or(DMat4::IDENTITY, |p| stand[p].inverse()) * stand[pos], &names[pos])?
                } else {
                    // the nodes left out between two joints do nothing
                    (nodes[*n].translation, norm_quat(nodes[*n].rotation, &names[pos])?, nodes[*n].scale)
                };
                joints.push(RigJoint { name: names[pos].clone(), parent_pos: parent_pos[pos], translation, rotation, scale });
            }
            bones.skeletons.push(RigSkeleton { name: skin.name.clone(), joints, binds: (!rests && !flat).then(|| stand.clone()) });
            bones.place.push(place);
            bones.drawn.push(drawn);
            bones.stand.push(stand);
        }
        Ok(bones)
    }
}

/// The materials of a file. The full ones are kept as they are; where the strict reader can't take
/// them, the common settings are.
fn build_model_looks(model: &reze_io::Model, path: &Path, stem: &str) -> Result<Vec<Option<Look>>, String> {
    let full = reze_io::full_materials(path).ok().filter(|f| f.len() == model.materials.len());
    let mut cached_images: HashMap<usize, ImportedImage> = HashMap::new();
    let mut looks = Vec::with_capacity(model.materials.len());
    for (mi, m) in model.materials.iter().enumerate() {
        if let Some(def) = full.as_ref().map(|f| &f[mi]).filter(|d| d.imported.is_some() || d.clearcoat.is_some() || matches!(d.alpha_mode, AlphaMode::Mask { .. })) {
            let mut mat = serde_json::to_value(def).map_err(|e| e.to_string())?;
            let id = hashed_material_id(stem, &m.name, Some(mi), &mat)?;
            mat["id"] = json!(id);
            mat["op"] = json!("create_imported_material");
            looks.push(Some(Look { id, texture: None, material: mat, base: None }));
            continue;
        }
        let slots = [
            (ImportedTextureRole::BaseColor, m.base_texture),
            (ImportedTextureRole::MetallicRoughness, m.metal_rough_texture),
            (ImportedTextureRole::Normal, m.normal_texture),
            (ImportedTextureRole::Occlusion, m.occlusion_texture),
            (ImportedTextureRole::Emissive, m.emissive_texture),
        ];
        let textured = slots.iter().any(|(_, idx)| idx.is_some());
        if textured || m.alpha == "MASK" {
            let mut imported = ImportedMaterial::default();
            for (role, idx) in slots {
                let Some(img_idx) = idx else { continue };
                let image = if let Some(img) = cached_images.get(&img_idx) {
                    img.clone()
                } else {
                    let src = model.images.get(img_idx).ok_or_else(|| format!("missing image {img_idx}"))?;
                    let img = ImportedImage::new(src.mime.to_string(), src.data.clone())?;
                    cached_images.insert(img_idx, img.clone());
                    img
                };
                imported.textures.insert(
                    role,
                    ImportedTextureBinding {
                        image,
                        sampler: ImportedSampler::default(),
                        tex_coord: 0,
                        transform: None,
                        strength: None,
                    },
                );
            }
            let alpha_mode = match m.alpha {
                "BLEND" => AlphaMode::Blend,
                "MASK" => AlphaMode::Mask { cutoff: m.alpha_cutoff },
                _ => AlphaMode::Opaque,
            };
            let def = MaterialDef {
                id: m.name.clone(),
                base_color: m.base_color,
                metallic: m.metallic,
                roughness: m.roughness,
                emissive: m.emissive,
                alpha_mode,
                clearcoat: None,
                double_sided: m.double_sided,
                texture_id: None,
                imported: (!imported.textures.is_empty()).then_some(imported),
            };
            def.validate_imported()?;
            let mut mat = serde_json::to_value(&def).map_err(|e| e.to_string())?;
            let id = hashed_material_id(stem, &m.name, Some(mi), &mat)?;
            mat["id"] = json!(id);
            mat["op"] = json!("create_imported_material");
            looks.push(Some(Look { id, texture: None, material: mat, base: None }));
        } else {
            let mut made = json!({
                "base_color": m.base_color,
                "metallic": m.metallic,
                "roughness": m.roughness,
                "emissive": m.emissive,
                "double_sided": m.double_sided,
            });
            match m.alpha {
                "BLEND" => made["alpha_mode"] = json!(AlphaMode::Blend),
                "MASK" => made["alpha_mode"] = json!(AlphaMode::Mask { cutoff: m.alpha_cutoff }),
                _ => {}
            }
            let clean = sanitize(&format!("{stem}_{}", m.name));
            let tag = path
                .to_string_lossy()
                .bytes()
                .fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
            looks.push(Some(Look {
                id: format!("{clean}_{mi}_{:04x}", tag & 0xffff),
                texture: None,
                material: made,
                base: None,
            }));
        }
    }
    Ok(looks)
}

fn prim_to_mesh_data(prim: &reze_io::Prim, mesh_name: &str) -> Result<MeshData, String> {
    let n = prim.positions.len();
    let indices: Vec<[u32; 3]> = prim.indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect();
    let mut normals = if prim.normals.len() == n {
        prim.normals.clone()
    } else {
        flat_vertex_normals(&prim.positions, &indices)
    };
    for nrm in &mut normals {
        let len = (nrm[0] * nrm[0] + nrm[1] * nrm[1] + nrm[2] * nrm[2]).sqrt();
        if !len.is_finite() || len < 1e-6 {
            *nrm = [0.0, 1.0, 0.0];
        } else {
            *nrm = [nrm[0] / len, nrm[1] / len, nrm[2] / len];
        }
    }
    let uvs = if prim.uvs.len() == n { prim.uvs.clone() } else { vec![[0.0; 2]; n] };
    let uvs1 = if prim.uvs1.len() == n { prim.uvs1.clone() } else { Vec::new() };
    let colors = if prim.colors.len() == n { prim.colors.clone() } else { Vec::new() };
    let tangents = if prim.tangents.len() == n { prim.tangents.clone() } else { Vec::new() };
    let mat_slots = vec![0; indices.len()];
    let mesh = MeshData {
        positions: prim.positions.clone(),
        indices,
        normals,
        uvs,
        uvs1,
        mat_slots,
        closed: false,
        tangents,
        joints: Vec::new(),
        weights: Vec::new(),
        colors,
    };
    mesh.validate().map_err(|e| format!("mesh '{mesh_name}': {}", e.message))?;
    Ok(mesh)
}

fn flat_vertex_normals(positions: &[[f32; 3]], indices: &[[u32; 3]]) -> Vec<[f32; 3]> {
    let mut acc = vec![DVec3::ZERO; positions.len()];
    for &[a, b, c] in indices {
        let [pa, pb, pc] = [a, b, c].map(|i| DVec3::from_array(positions[i as usize].map(f64::from)));
        let n = (pb - pa).cross(pc - pa);
        acc[a as usize] += n;
        acc[b as usize] += n;
        acc[c as usize] += n;
    }
    acc.into_iter()
        .map(|n| {
            let n = n.normalize_or_zero();
            if n == DVec3::ZERO { [0.0, 1.0, 0.0] } else { [n.x as f32, n.y as f32, n.z as f32] }
        })
        .collect()
}

fn validate_skin_streams(
    prim: &reze_io::Prim,
    vcount: usize,
    n_joints: usize,
    mesh_name: &str,
) -> Result<(Vec<[u16; 4]>, Vec<[f32; 4]>), String> {
    if prim.joints.len() != vcount || prim.weights.len() != vcount {
        return Err(format!("skinned mesh '{mesh_name}' is missing JOINTS_0 or WEIGHTS_0"));
    }
    let (mut joints, mut weights) = (prim.joints.clone(), prim.weights.clone());
    for vi in 0..vcount {
        if !prim.extra_skin.is_empty() {
            let mut js = [0; 4];
            let mut ws = [0.0; 4];
            let mut used = 0;
            for (ids, values) in prim.skin_sets() {
                for (j, w) in ids[vi].into_iter().zip(values[vi]) {
                    if w == 0.0 {
                        continue;
                    }
                    let k = if let Some(k) = js[..used].iter().position(|&id| id == j) {
                        k
                    } else if used < 4 {
                        js[used] = j;
                        used += 1;
                        used - 1
                    } else {
                        return Err(format!("skinned mesh '{mesh_name}' vertex {vi} uses more than four joints. Use rig: false for a static copy"));
                    };
                    ws[k] += w;
                }
            }
            joints[vi] = js;
            weights[vi] = ws;
        }
        let (js, ws) = (joints[vi], weights[vi]);
        let mut sum = 0.0f32;
        for k in 0..4 {
            if !ws[k].is_finite() || ws[k] < 0.0 {
                return Err(format!("skinned mesh '{mesh_name}' vertex {vi} has invalid weight {}", ws[k]));
            }
            if ws[k] > 0.0 {
                if js[k] as usize >= n_joints {
                    return Err(format!("skinned mesh '{mesh_name}' vertex {vi} joint {} out of range ({n_joints})", js[k]));
                }
                sum += ws[k];
            }
        }
        if sum == 0.0 {
            return Err(format!("skinned mesh '{mesh_name}' vertex {vi} has zero total skin weight"));
        }
    }
    Ok((joints, weights))
}

/// The static proxy (including still() and explicit rig:false) uses the glTF
/// rest weights. Animation time zero need not be the rest pose.
fn apply_defaults(mesh: &mut MeshData, targets: &[Delta], weights: &[f32]) -> Result<(), String> {
    if targets.is_empty() || weights.iter().all(|w| *w == 0.) { return Ok(()); }
    for (target, &w) in targets.iter().zip(weights) {
        for i in 0..mesh.positions.len() {
            for k in 0..3 {
                mesh.positions[i][k] += w * target.positions[i][k];
                mesh.normals[i][k] += w * target.normals[i][k];
            }
        }
    }
    for n in &mut mesh.normals {
        *n = glam::Vec3::from_array(*n).normalize_or_zero().to_array();
    }
    mesh.validate().map_err(|e| format!("invalid default morph pose: {}", e.message))
}

/// Raw imported vertices stay in source order. A delta is a vector, never a point.
/// Match the normalization of each transformed base normal with the same divisor
/// on its deltas so intermediate blends keep the correct direction.
fn transform_with_morphs(mesh: &mut MeshData, shapes: &mut [Delta], m: DMat4) -> Result<(), String> {
    if m != DMat4::IDENTITY && !shapes.is_empty() {
        let normal = DMat3::from_mat4(m).inverse().transpose();
        for target in shapes {
            for p in &mut target.positions {
                *p = m.transform_vector3(DVec3::from_array(p.map(f64::from))).as_vec3().to_array();
            }
            for (n, base) in target.normals.iter_mut().zip(&mesh.normals) {
                let length = (normal * DVec3::from_array(base.map(f64::from))).length();
                *n = (normal * DVec3::from_array(n.map(f64::from)) / length).as_vec3().to_array();
            }
            if !target.positions.iter().chain(&target.normals).flatten().all(|v| v.is_finite()) {
                return Err(format!("invalid transformed morph target '{}'", target.name));
            }
        }
    }
    transform_mesh_data(mesh, m)
}

fn transform_mesh_data(mesh: &mut MeshData, m: DMat4) -> Result<(), String> {
    if m == DMat4::IDENTITY {
        return Ok(());
    }
    if !m.is_finite() || m.determinant().abs() < 1e-18 {
        return Err("singular or non-finite transform on imported mesh".into());
    }
    let linear = DMat3::from_mat4(m);
    let turn = linear.inverse().transpose();
    let flipped = m.determinant() < 0.0;
    for p in &mut mesh.positions {
        *p = m.transform_point3(DVec3::from_array(p.map(f64::from))).as_vec3().to_array();
    }
    for n in &mut mesh.normals {
        let v = (turn * DVec3::from_array(n.map(f64::from))).normalize_or_zero();
        *n = if v == DVec3::ZERO { [0.0, 1.0, 0.0] } else { v.as_vec3().to_array() };
    }
    for (i, t) in mesh.tangents.iter_mut().enumerate() {
        let v = m.transform_vector3(DVec3::new(t[0] as f64, t[1] as f64, t[2] as f64));
        let n = DVec3::from_array(mesh.normals[i].map(f64::from));
        let v = (v - n * v.dot(n)).normalize_or_zero();
        if v == DVec3::ZERO {
            return Err("invalid transformed tangent on imported mesh".into());
        }
        *t = [v.x as f32, v.y as f32, v.z as f32, t[3] * if flipped { -1.0 } else { 1.0 }];
    }
    if flipped {
        for tri in &mut mesh.indices {
            tri.swap(1, 2);
        }
    }
    Ok(())
}

fn norm_quat(q: [f64; 4], name: &str) -> Result<[f64; 4], String> {
    let q = DQuat::from_xyzw(q[0], q[1], q[2], q[3]);
    let len = q.length();
    if !len.is_finite() || len < 1e-8 {
        return Err(format!("node '{name}' has invalid rotation quaternion"));
    }
    Ok((q / len).to_array())
}

fn decompose_trs(m: DMat4, name: &str) -> Result<([f64; 3], [f64; 4], [f64; 3]), String> {
    if !m.is_finite() || m.determinant().abs() < 1e-18 {
        return Err(format!("node '{name}' has singular or non-finite transform"));
    }
    let (s, r, t) = m.to_scale_rotation_translation();
    let check = DMat4::from_scale_rotation_translation(s, r, t);
    if !check.is_finite()
        || m.to_cols_array().iter().zip(check.to_cols_array()).any(|(a, b)| (a - b).abs() > 1e-4 * a.abs().max(1.0))
    {
        return Err(format!("node '{name}' transform has shear or perspective that cannot be decomposed"));
    }
    Ok((t.to_array(), r.normalize().to_array(), s.to_array()))
}

fn decode_channel(ch: &reze_io::Channel) -> Result<(&'static str, Vec<(f64, Vec<f64>)>), String> {
    let width = if ch.path == "rotation" { 4 } else { 3 };
    let norm_val = |v: &[f64]| -> Result<Vec<f64>, String> {
        if width == 4 {
            let q = norm_quat([v[0], v[1], v[2], v[3]], "animation")?;
            Ok(q.to_vec())
        } else {
            Ok(v.to_vec())
        }
    };
    if ch.interpolation == "CUBICSPLINE" {
        if ch.values.len() != ch.times.len() * 3 * width {
            return Err(format!("CUBICSPLINE channel '{}' has unexpected value count", ch.path));
        }
        let mut out: Vec<(f64, Vec<f64>)> = Vec::new();
        for w in 0..ch.times.len() {
            let t0 = ch.times[w] as f64;
            if !t0.is_finite() || t0 < 0.0 {
                continue;
            }
            let b0 = w * 3 * width;
            let val0: Vec<f64> = ch.values[b0 + width..b0 + 2 * width].iter().map(|&x| x as f64).collect();
            if out.last().is_none_or(|(p, _)| t0 > *p) {
                out.push((t0, norm_val(&val0)?));
            }
            if w + 1 >= ch.times.len() {
                continue;
            }
            let t1 = ch.times[w + 1] as f64;
            let dt = t1 - t0;
            if !t1.is_finite() || dt <= 1e-6 {
                continue;
            }
            let b1 = (w + 1) * 3 * width;
            let out_t: Vec<f64> = ch.values[b0 + 2 * width..b0 + 3 * width].iter().map(|&x| x as f64).collect();
            let in_t: Vec<f64> = ch.values[b1..b1 + width].iter().map(|&x| x as f64).collect();
            let val1: Vec<f64> = ch.values[b1 + width..b1 + 2 * width].iter().map(|&x| x as f64).collect();
            let curved = out_t.iter().chain(&in_t).any(|v| v.abs() > 1e-6);
            if curved {
                for step in 1..4 {
                    let s = step as f64 / 4.0;
                    let s2 = s * s;
                    let s3 = s2 * s;
                    let h00 = 2.0 * s3 - 3.0 * s2 + 1.0;
                    let h10 = s3 - 2.0 * s2 + s;
                    let h01 = -2.0 * s3 + 3.0 * s2;
                    let h11 = s3 - s2;
                    let sample: Vec<f64> = (0..width)
                        .map(|k| h00 * val0[k] + h10 * dt * out_t[k] + h01 * val1[k] + h11 * dt * in_t[k])
                        .collect();
                    let t = t0 + s * dt;
                    if out.last().is_none_or(|(p, _)| t > *p) {
                        out.push((t, norm_val(&sample)?));
                    }
                }
            }
        }
        return Ok(("LINEAR", out));
    }

    if ch.values.len() != ch.times.len() * width {
        return Err(format!("animation channel '{}' has {} values for {} keyframes", ch.path, ch.values.len(), ch.times.len()));
    }
    let interp = if ch.interpolation == "STEP" { "STEP" } else { "LINEAR" };
    let mut out: Vec<(f64, Vec<f64>)> = Vec::with_capacity(ch.times.len());
    for (i, &t) in ch.times.iter().enumerate() {
        let t = t as f64;
        if !t.is_finite() || t < 0.0 || out.last().is_some_and(|(p, _)| t <= *p) {
            continue;
        }
        let slice: Vec<f64> = ch.values[i * width..(i + 1) * width].iter().map(|&x| x as f64).collect();
        if slice.iter().any(|x| !x.is_finite()) {
            return Err(format!("animation channel '{}' has non-finite keyframe value", ch.path));
        }
        out.push((t, norm_val(&slice)?));
    }
    Ok((interp, out))
}

fn unique_name(base: &str, used: &mut HashSet<String>) -> String {
    let mut next_suffix = HashMap::new();
    unique_name_fast(base, used, &mut next_suffix)
}

fn unique_name_fast(base: &str, used: &mut HashSet<String>, next_suffix: &mut HashMap<String, usize>) -> String {
    let base = if base.trim().is_empty() { "item" } else { base.trim() };
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let next = next_suffix.entry(base.to_string()).or_insert(2);
    loop {
        let cand = format!("{base}_{}", *next);
        *next += 1;
        if used.insert(cand.clone()) {
            return cand;
        }
    }
}

fn mat_to_dmat4(m: &Mat) -> DMat4 {
    DMat4::from_cols_array(&[
        m[0], m[4], m[8], 0.0,
        m[1], m[5], m[9], 0.0,
        m[2], m[6], m[10], 0.0,
        m[3], m[7], m[11], 1.0,
    ])
}

/// How a rig is placed: moved, turned and evenly scaled, which goes into the first joints and nodes
/// and their keys, or a stretch or mirror, which needs a joint and a node of its own.
struct Placed {
    all: DMat4,
    even: Option<(f64, DQuat)>,
}

impl Placed {
    fn new(all: DMat4) -> Placed {
        let [x, y, z] = [all.x_axis, all.y_axis, all.z_axis].map(|c| c.truncate());
        let s = x.length();
        let even = [y.length() - s, z.length() - s].iter().all(|d| d.abs() < 1e-6 * s)
            && [x.dot(y), y.dot(z), x.dot(z)].iter().all(|d| d.abs() < 1e-6 * s * s)
            && all.determinant() > 0.0;
        Placed { all, even: even.then(|| (s, DQuat::from_mat3(&DMat3::from_cols(x / s, y / s, z / s)).normalize())) }
    }
    fn stays(&self) -> bool {
        self.all == DMat4::IDENTITY
    }
    fn apart(&self) -> bool {
        self.even.is_none()
    }
    /// A key, or a rest value, of the first joint or node.
    fn key(&self, path: &str, val: &[f64]) -> Vec<f64> {
        let Some((size, turn)) = self.even.filter(|_| !self.stays()) else { return val.to_vec() };
        match path {
            "translation" => self.all.transform_point3(DVec3::from_slice(val)).to_array().to_vec(),
            "rotation" => (turn * DQuat::from_slice(val)).normalize().to_array().to_vec(),
            _ => val.iter().map(|v| v * size).collect(),
        }
    }
}

/// Emits skeletons, raw meshes, node hierarchy, explicit skin bindings, and animation clips for
/// every rig and placement in `pieces`. `taken` holds the names of nodes and meshes, `reserved`
/// those of skeletons and clips. Gives each mesh node with its source piece.
pub fn emit_rigs<'a>(
    part: &str,
    pivot: [f64; 3],
    pieces: &'a [Piece],
    material: impl Fn(Option<usize>) -> String,
    out: &mut Vec<Value>,
    taken: &mut HashSet<String>,
    reserved: &HashSet<String>,
) -> Result<Vec<(String, &'a Piece)>, String> {
    let mut made = Vec::new();
    // one rig for each file and place, with the solids that are left of it
    let mut rigs: Vec<(&RigRef, Mat, HashMap<usize, &Piece>)> = Vec::new();
    for p in pieces {
        let Some(rig) = &p.imported_rig else { continue };
        let place = times(p.place(), &rig.base);
        let at = rigs.iter().position(|r| Rc::ptr_eq(&r.0.asset, &rig.asset) && r.1 == place).unwrap_or_else(|| {
            rigs.push((rig, place, HashMap::new()));
            rigs.len() - 1
        });
        rigs[at].2.entry(rig.prim).or_insert(p);
    }
    if rigs.is_empty() {
        return Ok(made);
    }
    let (mut used_skels, mut used_clips) = (reserved.clone(), reserved.clone());
    for c in out.iter() {
        let Some(id) = c["id"].as_str() else { continue };
        match c["op"].as_str() {
            Some("create_node" | "create_mesh") => taken.insert(id.to_string()),
            Some("create_skeleton") => used_skels.insert(id.to_string()),
            Some("create_clip") => used_clips.insert(id.to_string()),
            _ => continue,
        };
    }
    for (rig, place, solids) in rigs {
        let rig = &rig.asset;
        // bones and skinned meshes stand in the scene, other nodes on the part and its pivot
        let world = Placed::new(mat_to_dmat4(&place) * rig.units);
        let local = Placed::new(DMat4::from_translation(-DVec3::from_array(pivot)) * world.all);
        let skewed = |_| format!("{part}: a rigged import can't be stretched at an angle to its own axes; stretch it before you turn it, or use import(.., rig: false)");

        // 1. Skeletons (joint order preserved verbatim for JOINTS_0).
        let mut skel_ids = Vec::with_capacity(rig.skeletons.len());
        for skel in &rig.skeletons {
            let sid = unique_name(&skel.name, &mut used_skels);
            let mut names: HashSet<String> = skel.joints.iter().map(|j| j.name.clone()).collect();
            let holder = world.apart().then(|| unique_name("placement", &mut names));
            let mut joints = Vec::with_capacity(skel.joints.len() + 1);
            for j in &skel.joints {
                let key = |path, v: &[f64]| if j.parent_pos.is_none() { world.key(path, v) } else { v.to_vec() };
                let mut obj = json!({
                    "name": j.name,
                    "translation": key("translation", &j.translation),
                    "rotation": key("rotation", &j.rotation),
                    "scale": key("scale", &j.scale),
                });
                if let Some(p) = j.parent_pos.map(|p| &skel.joints[p].name).or(holder.as_ref()) {
                    obj["parent"] = json!(p);
                }
                joints.push(obj);
            }
            if let Some(name) = &holder {
                let (t, r, s) = decompose_trs(world.all, name).map_err(skewed)?;
                joints.push(json!({"name": name, "translation": t, "rotation": r, "scale": s}));
            }
            out.push(json!({"op": "create_skeleton", "id": sid, "joints": joints}));
            if let Some(binds) = &skel.binds {
                let held = holder.iter().map(|_| DMat4::IDENTITY);
                let inverse: Vec<[f64; 16]> = binds.iter().copied().chain(held).map(|b| (world.all * b).inverse().to_cols_array()).collect();
                out.push(json!({"op": "rig", "cmd": {"binds": {"skeleton_id": sid, "inverse": inverse}}}));
            }
            skel_ids.push(sid);
        }

        // 2. Nodes + meshes + explicit skin bindings (topological order).
        let mut stand = part.to_string();
        if local.apart() && !rig.nodes.is_empty() {
            stand = free(taken, &format!("{part}_placement"));
            let (t, r, s) = decompose_trs(local.all, &stand).map_err(skewed)?;
            out.push(json!({"op": "create_node", "id": stand, "parent": part, "translation": t, "rotation": r, "scale": s}));
        }
        let has_children: HashSet<usize> = rig.nodes.iter().filter_map(|n| n.parent).collect();
        let mut node_ids: Vec<String> = Vec::with_capacity(rig.nodes.len());
        let mut binds = Vec::new();
        let mut imported_keys = Vec::new();
        let visible: HashSet<_> = rig.nodes.iter().filter(|n| n.prims.iter().any(|p| solids.contains_key(&p.number)))
            .map(|n| n.source).collect();
        let clips: Vec<_> = rig.clips.iter()
            .filter(|c| !c.tracks.is_empty() || c.weights.keys().any(|i| visible.contains(i)))
            .map(|c| (c, unique_name(&c.name, &mut used_clips))).collect();
        for (ni, node) in rig.nodes.iter().enumerate() {
            let base = if node.name.trim().is_empty() { "item" } else { node.name.trim() };
            let nid = free(taken, base);
            let parent = node.parent.map_or(stand.as_str(), |pi| node_ids[pi].as_str()).to_string();
            // bones place a skinned mesh; its node only matters for what hangs on it
            let bare = node.skeleton.is_some() && !has_children.contains(&ni);
            let (t, r, s) = if bare { NO_MOVE } else { (node.translation, node.rotation, node.scale) };
            let key = |path, v: &[f64]| if node.parent.is_none() && !bare { local.key(path, v) } else { v.to_vec() };
            let node_at = out.len();
            out.push(json!({
                "op": "create_node",
                "id": nid,
                "parent": parent,
                "translation": key("translation", &t),
                "rotation": key("rotation", &r),
                "scale": key("scale", &s),
            }));
            let mut meshes = Vec::new();
            let mut children = Vec::new();
            for (pi, prim) in node.prims.iter().enumerate() {
                let Some(piece) = solids.get(&prim.number) else { continue };
                let mid = free(taken, &format!("{}_{}_{pi}", rig.stem, sanitize(&node.name)));
                let mut mesh = prim.mesh.clone();
                let mut morphs = std::borrow::Cow::Borrowed(prim.morphs.as_slice());
                if node.skeleton.is_some() && world.all != DMat4::IDENTITY {
                    transform_with_morphs(&mut mesh, morphs.to_mut(), world.all)?;
                }
                meshes.push(json!({"op": "create_mesh", "id": mid, "material_id": material(piece.material), "recipe": {"op": "raw_mesh", "mesh": mesh}, "closed": false}));
                let holder = if meshes.len() == 1 {
                    out[node_at]["mesh_id"] = json!(mid);
                    nid.clone()
                } else {
                    let cid = free(taken, &format!("{nid}_mat{pi}"));
                    children.push(json!({"op": "create_node", "id": cid, "parent": nid, "mesh_id": mid}));
                    cid
                };
                if let Some(k) = node.skeleton {
                    binds.push(json!({
                        "op": "bind_skin",
                        "node_id": holder,
                        "mesh_id": mid,
                        "skeleton_id": skel_ids[k],
                        "mode": {"mode": "explicit", "joints": prim.skin_joints, "weights": prim.skin_weights},
                    }));
                }
                if !morphs.is_empty() {
                    let tracks = clips.iter().filter_map(|(clip, id)| {
                        clip.weights.get(&node.source).map(|w| WeightTrack { clip: id.clone(), ..w.clone() })
                    }).collect();
                    let binding = Binding {
                        node_id: holder.clone(), weights: prim.defaults.clone(),
                        node_weights: prim.node_weights.clone(), tracks,
                    };
                    imported_keys.push(json!({"op": "rig", "cmd": {"imported_morphs": {
                        "mesh_id": mid, "targets": morphs, "binding": binding,
                    }}}));
                }
                made.push((holder, piece));
            }
            // a mesh is there before the node that shows it
            out.splice(node_at..node_at, meshes);
            out.extend(children);
            node_ids.push(nid);
        }
        out.extend(binds);

        // 3. Animation clips.
        for (clip, cid) in clips {
            let mut tracks = Vec::with_capacity(clip.tracks.len());
            for tr in &clip.tracks {
                for target in &tr.targets {
                    let (id, first) = match *target {
                        TrackTarget::Joint(k, pos) => {
                            let j = &rig.skeletons[k].joints[pos];
                            (format!("{}::{}", skel_ids[k], j.name), j.parent_pos.is_none().then_some(&world))
                        }
                        TrackTarget::Node(ni) => (node_ids[ni].clone(), rig.nodes[ni].parent.is_none().then_some(&local)),
                    };
                    let keyframes: Vec<Value> = tr
                        .keyframes
                        .iter()
                        .map(|(t, val)| json!({"time_s": t, "value": first.map_or_else(|| val.clone(), |f| f.key(tr.path, val))}))
                        .collect();
                    tracks.push(json!({
                        "node_id": id,
                        "path": tr.path,
                        "interpolation": tr.interpolation,
                        "keyframes": keyframes,
                    }));
                }
            }
            out.push(json!({"op": "create_clip", "id": cid, "duration_s": clip.duration_s, "tracks": tracks}));
        }
        out.extend(imported_keys);
    }
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_skin_accessors_are_charged_per_set_before_decoding() {
        let dir = std::env::temp_dir().join(format!("reze-skin-budget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("panel.gltf");
        // 384 vertices. All additional sets alias the same two accessors.
        let mut bin = [0f32, 0., 0., 1., 0., 0., 0., 1., 0.]
            .into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>().repeat(128);
        bin.extend([0u8; 4].repeat(384));
        bin.extend([255u8, 0, 0, 0].repeat(384));
        std::fs::write(dir.join("panel.bin"), &bin).unwrap();
        let mut attrs = json!({"POSITION":0, "JOINTS_0":1, "WEIGHTS_0":2});
        for i in 1..12 {
            attrs[format!("JOINTS_{i}")] = json!(1);
            attrs[format!("WEIGHTS_{i}")] = json!(3);
        }
        let mut doc = json!({
            "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0,1]}],
            "nodes":[{"mesh":0,"skin":0},{}], "skins":[{"joints":[1]}],
            "meshes":[{"primitives":[{"attributes":attrs}]}],
            "buffers":[{"uri":"panel.bin","byteLength":bin.len()}],
            "bufferViews":[{"buffer":0,"byteLength":4608},
                {"buffer":0,"byteOffset":4608,"byteLength":1536},
                {"buffer":0,"byteOffset":6144,"byteLength":1536}],
            "accessors":[
                {"bufferView":0,"componentType":5126,"type":"VEC3","count":384,"min":[0,0,0],"max":[1,1,0]},
                {"bufferView":1,"componentType":5121,"type":"VEC4","count":384},
                {"bufferView":2,"componentType":5121,"type":"VEC4","count":384,"normalized":true},
                {"bufferView":1,"componentType":5121,"type":"VEC4","count":384,"normalized":true}]
        });
        let import = |limit| import_with_budget(&path, "panel", Options::default(), true, limit);
        std::fs::write(&path, doc.to_string()).unwrap();
        assert!(import(1 << 20).is_ok());
        // One primitive's decoded sets cost 108 KiB. Two cost 216 KiB even
        // though the shared source buffer is only 7.5 KiB. A broken payload
        // must not be read when the budget is already exceeded.
        let second = doc["meshes"][0]["primitives"][0].clone();
        doc["meshes"][0]["primitives"].as_array_mut().unwrap().push(second);
        for truncated in [false, true] {
            if truncated {
                doc["bufferViews"][1]["byteLength"] = json!(1);
            }
            std::fs::write(&path, doc.to_string()).unwrap();
            let err = import(180 << 10).err().expect("decoded both primitives");
            assert!(err.contains("skin") && err.contains("budget") && err.contains("before decoding"), "{err}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn budget_refusal_is_plain_and_enforces_512mb_limit() {
        assert_eq!(MAX_RIG_IMPORT_BYTES, 512 << 20);
        let dir = std::env::temp_dir().join(format!("reze-import-budget-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let gltf = dir.join("huge.gltf");
        let doc = json!({
            "asset": {"version": "2.0"},
            "buffers": [{"byteLength": 600_000_000u64}],
            "skins": [{"name": "rig", "joints": [0]}],
            "nodes": [{"name": "root"}]
        });
        std::fs::write(&gltf, doc.to_string()).unwrap();
        let err = import_with_budget(&gltf, "huge", Options::default(), true, MAX_RIG_IMPORT_BYTES)
            .err()
            .expect("must refuse >512 MB glTF buffer declaration");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(err.contains("512.0 MB") && err.contains("budget"), "unexpected refusal: {err}");
    }

    fn textured_glb(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
        let glb: &[u8] = include_bytes!("../tests/fixtures/core.glb");
        let n = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let mut doc: Value = serde_json::from_slice(&glb[20..20 + n]).unwrap();
        edit(&mut doc);
        let mut text = serde_json::to_vec(&doc).unwrap();
        text.resize(text.len().next_multiple_of(4), b' ');
        let rest = &glb[20 + n..];
        let mut out = b"glTF".to_vec();
        for word in [2, (20 + text.len() + rest.len()) as u32, text.len() as u32, 0x4E4F_534A] {
            out.extend(word.to_le_bytes());
        }
        out.extend(text);
        out.extend(rest);
        out
    }

    /// The textured fixture, with `extension` added to the node that holds its mesh.
    fn with_node_extension(extension: &str) -> Vec<u8> {
        textured_glb(|doc| {
            let nodes = doc["nodes"].as_array_mut().unwrap();
            let node = nodes.iter_mut().find(|n| n["mesh"].is_u64()).unwrap();
            node["extensions"] = json!({ extension: {"light": 0} });
            doc["extensionsUsed"].as_array_mut().map(|a| a.push(json!(extension)));
        })
    }

    #[test]
    fn instanced_capture_reads_only_images_referenced_by_its_materials() {
        let dir = std::env::temp_dir().join(format!("reze-instance-images-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("panels.glb");
        let mut image_bytes = 0;
        let glb = textured_glb(|doc| {
            let ext = "EXT_mesh_gpu_instancing";
            doc["extensionsUsed"] = json!([ext]);
            // The first three positions also make three distinct translations.
            doc["nodes"][0]["extensions"] = json!({(ext): {"attributes": {"TRANSLATION": 0}}});
            for image in doc["images"].as_array().unwrap() {
                let view = image["bufferView"].as_u64().unwrap() as usize;
                image_bytes += doc["bufferViews"][view]["byteLength"].as_u64().unwrap() as usize;
            }
            doc["images"].as_array_mut().unwrap().push(json!({"uri": "unused.png"}));
        });
        std::fs::write(&path, glb).unwrap();
        let (parts, read) = reze_files::noting(|| import(&dir, "panels.glb", None, None, true, &mut Vec::new()));
        let parts = parts.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(parts.len(), 2);
        for (recipe, ..) in &parts {
            assert_eq!(recipe["mesh"]["indices"].as_array().unwrap().len(), 3);
        }
        assert!(!read.keys().any(|p| p.ends_with("unused.png")), "{read:?}");

        // Five images are bound to ten material slots. Charge all five, once each.
        let result = reze_io::capture_script_parts_with_instance_check(&path, Options::default(), |model, bytes| {
            assert_eq!(bytes, image_bytes);
            assert_eq!(model.nodes.iter().filter(|n| n.mesh.is_some()).count(), 3);
            let (base, _) = estimate_model_bytes(model, false, 0);
            let estimate = estimate_model_bytes(model, false, bytes);
            assert_eq!(estimate.0, base + image_bytes);
            check_model_budget(estimate, "import", &path, base).map(|_| ())
        });
        assert!(result.err().expect("must refuse before baking").contains("budget"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_model_with_a_lamp_comes_in_without_it_and_says_so() {
        let dir = std::env::temp_dir().join(format!("reze-import-lamp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("plain.glb"), include_bytes!("../tests/fixtures/core.glb")).unwrap();
        std::fs::write(dir.join("lamp.glb"), with_node_extension("KHR_lights_punctual")).unwrap();
        let parts = |file: &str| {
            let mut notes = Vec::new();
            let made = import(&dir, file, None, None, true, &mut notes).unwrap_or_else(|e| panic!("{e}"));
            let meshes: Vec<Value> = made.into_iter().map(|part| part.0).collect();
            (meshes, notes)
        };
        let (plain, quiet) = parts("plain.glb");
        let (lamp, told) = parts("lamp.glb");
        assert_eq!(plain, lamp, "the same triangles with and without the lamp");
        assert!(quiet.is_empty() && told.len() == 1 && told[0].contains("lamp"), "{quiet:?} {told:?}");
        let made = crate::compile_in("show import(\"lamp.glb\")\n", &[], &dir).unwrap();
        assert!(made.notes.iter().any(|n| n.contains("lamps (KHR_lights_punctual)")), "{:?}", made.notes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unknown_node_extension_stays_refused() {
        let dir = std::env::temp_dir().join(format!("reze-import-unknown-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("odd.glb"), with_node_extension("EXT_not_known")).unwrap();
        let err = import(&dir, "odd.glb", None, None, true, &mut Vec::new()).err().expect("must refuse");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(err.contains("unsupported node extension or malformed node geometry references"), "{err}");
    }

    #[test]
    fn every_gpu_instance_counts_against_the_budget() {
        let dir = std::env::temp_dir().join(format!("reze-import-instances-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 200 triangles and 20,000 places: under 0.1 MB once, about 900 MB when each is a copy
        let (points, places) = (600usize, 20_000usize);
        let mut bin: Vec<u8> = (0..points)
            .flat_map(|i| [(i % 3 == 1) as u8 as f32, (i % 3 == 2) as u8 as f32, (i / 3) as f32])
            .flat_map(f32::to_le_bytes)
            .collect();
        bin.resize(bin.len() + places * 12, 0);
        std::fs::write(dir.join("many.bin"), &bin).unwrap();
        let mut doc = json!({
            "asset": {"version": "2.0"},
            "extensionsUsed": ["EXT_mesh_gpu_instancing"],
            "buffers": [{"uri": "many.bin", "byteLength": bin.len()}],
            "bufferViews": [
                {"buffer": 0, "byteLength": points * 12},
                {"buffer": 0, "byteOffset": points * 12, "byteLength": places * 12}
            ],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": points, "type": "VEC3",
                 "min": [0, 0, 0], "max": [1, 1, 199]},
                {"bufferView": 1, "componentType": 5126, "count": places, "type": "VEC3"}
            ],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}}]}],
            "nodes": [{"mesh": 0, "extensions": {"EXT_mesh_gpu_instancing": {"attributes": {"TRANSLATION": 1}}}}],
            "scenes": [{"nodes": [0]}]
        });
        // a still file, then one with a skin, which takes the rigged route
        for rigged in [false, true] {
            if rigged {
                doc["nodes"].as_array_mut().unwrap().push(json!({"name": "bone"}));
                doc["skins"] = json!([{"joints": [1]}]);
            }
            std::fs::write(dir.join("many.gltf"), doc.to_string()).unwrap();
            let err = import(&dir, "many.gltf", None, None, false, &mut Vec::new()).err().expect("must refuse 20,000 copies");
            assert!(err.contains("512.0 MB") && err.contains("mostly meshes"), "rigged {rigged}: {err}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
