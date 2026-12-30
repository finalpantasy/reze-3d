//! Reads common 3D files into one [`Model`] (meters, Y up, +Z forward) and writes it as `.glb`.

mod fbx;
mod fbx_container;
mod fbx_out;
mod blend;
mod gltf;
mod mesh;
mod obj;
mod ply;
mod print_out;
mod stl;
mod texture;
mod usd;
mod write;

use std::{collections::HashMap, fs::File, path::{Path, PathBuf}};

use glam::{DMat3, DMat4, DQuat, DVec3};
use rayon::prelude::*;
use serde_json::{json, Value};

pub use memmap2::Mmap;
pub use mesh::{load_part, part_materials, stamp, PartMaterial, CapturedPart, ScriptImportParts};
pub use gltf::{capture_script_parts, full_materials};
pub use texture::{texture_id, textured_material};
pub use write::write_glb;

/// Kinds of file [`convert`] writes.
pub const WRITES: &[&str] = &["glb", "fbx", "stl", "3mf"];

/// True for the files of 3D printers.
pub fn is_print(path: &Path) -> bool {
    matches!(extension(path).as_str(), "stl" | "3mf")
}

pub const EXTENSIONS: &[&str] = &["glb", "gltf", "obj", "stl", "ply", "fbx", "usd", "usda", "usdc", "usdz", "blend"];

#[derive(Default, Debug, Clone)]
pub struct Model {
    pub format: &'static str,
    /// Where units and up axis came from, for `info`.
    pub units: String,
    pub meshes: Vec<Mesh>,
    pub nodes: Vec<Node>,
    pub materials: Vec<Material>,
    pub images: Vec<Image>,
    pub skins: Vec<Skin>,
    pub clips: Vec<Clip>,
    pub warnings: Vec<String>,
}
#[derive(Default, Debug, Clone)]
pub struct Mesh {
    pub name: String,
    pub prims: Vec<Prim>,
}
/// Triangles with one material. Optional streams are empty when the file has none.
#[derive(Default, Debug, Clone)]
pub struct Prim {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub uvs1: Vec<[f32; 2]>,
    pub colors: Vec<[f32; 4]>,
    pub tangents: Vec<[f32; 4]>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    pub material: Option<usize>,
}
#[derive(Debug, Clone)]
pub struct Node {
    pub name: String,
    pub parent: Option<usize>,
    pub translation: [f64; 3],
    pub rotation: [f64; 4],
    pub scale: [f64; 3],
    pub mesh: Option<usize>,
    pub skin: Option<usize>,
}
impl Default for Node {
    fn default() -> Self {
        Node { name: String::new(), parent: None, translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], mesh: None, skin: None }
    }
}
impl Node {
    pub fn matrix(&self) -> DMat4 {
        let q = DQuat::from_array(self.rotation);
        let q = if q.is_finite() && q.length_squared() > 1e-12 {
            q.normalize()
        } else {
            DQuat::IDENTITY
        };
        let s = DVec3::from_array(self.scale);
        let t = DVec3::from_array(self.translation);
        DMat4::from_scale_rotation_translation(
            if s.is_finite() { s } else { DVec3::ONE },
            q,
            if t.is_finite() { t } else { DVec3::ZERO },
        )
    }
    pub fn set_matrix(&mut self, m: DMat4) {
        let det = m.determinant();
        if det.is_finite() && det.abs() > 1e-18 {
            let (s, r, t) = m.to_scale_rotation_translation();
            (self.scale, self.rotation, self.translation) = (s.to_array(), r.to_array(), t.to_array());
        } else {
            self.translation = m.w_axis.truncate().to_array();
        }
    }
}
#[derive(Debug, Clone)]
pub struct Material {
    pub name: String,
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: [f32; 3],
    /// "OPAQUE", "MASK" or "BLEND"
    pub alpha: &'static str,
    pub double_sided: bool,
    pub base_texture: Option<usize>,
    pub normal_texture: Option<usize>,
    pub metal_rough_texture: Option<usize>,
    pub emissive_texture: Option<usize>,
    pub occlusion_texture: Option<usize>,
}
impl Default for Material {
    fn default() -> Self {
        Material {
            name: "material".into(), base_color: [0.8, 0.8, 0.8, 1.0], metallic: 0.0, roughness: 0.5, emissive: [0.0; 3],
            alpha: "OPAQUE", double_sided: false, base_texture: None, normal_texture: None, metal_rough_texture: None,
            emissive_texture: None, occlusion_texture: None,
        }
    }
}
#[derive(Debug, Clone)]
pub struct Image {
    pub name: String,
    pub mime: &'static str,
    pub data: Vec<u8>,
}
#[derive(Debug, Clone)]
pub struct Skin {
    pub name: String,
    pub joints: Vec<usize>,
    pub inverse_bind: Vec<[f32; 16]>,
}
#[derive(Debug, Clone)]
pub struct Clip {
    pub name: String,
    pub channels: Vec<Channel>,
}
#[derive(Debug, Clone)]
pub struct Channel {
    pub node: usize,
    /// "translation", "rotation", "scale" or "weights"
    pub path: &'static str,
    pub interpolation: &'static str,
    pub times: Vec<f32>,
    pub values: Vec<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Up {
    Y,
    Z,
}

/// Overrides for files that do not say their units: meters in one file unit, and the up axis.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Options {
    pub unit: Option<f64>,
    pub up: Option<Up>,
}

impl Options {
    /// The bake applied by formats without units: rotate Z up to Y up, then scale to meters.
    pub(crate) fn basis(&self, unit: f64, up: Up) -> (f32, bool) {
        (self.unit.unwrap_or(unit) as f32, self.up.unwrap_or(up) == Up::Z)
    }
}

pub(crate) fn convert_point(p: [f32; 3], scale: f32, z_up: bool) -> [f32; 3] {
    let p = if z_up { [p[0], p[2], 0.0 - p[1]] } else { p };
    [p[0] * scale, p[1] * scale, p[2] * scale]
}

pub(crate) fn unit_name(scale: f32, z_up: bool, assumed: bool) -> String {
    let unit = match scale {
        s if s == 1.0 => "m".to_string(),
        s if s == 0.001 => "mm".into(),
        s if s == 0.01 => "cm".into(),
        s => format!("{s} m"),
    };
    format!("1 file unit = {unit}, {} up{}", if z_up { "Z" } else { "Y" }, if assumed { " (assumed)" } else { "" })
}

pub(crate) fn extension(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

/// Memory-maps a file.
pub(crate) fn map(path: &Path) -> Result<memmap2::Mmap, String> {
    reze_files::used(path);
    map_readonly(path)
}

/// Memory-maps an already-written file read-only without recording it as a build input.
pub fn map_readonly(path: &Path) -> Result<memmap2::Mmap, String> {
    let file = File::open(path).map_err(|e| format!("cannot open '{}': {e}; check the path", path.display()))?;
    // SAFETY: the file is only read; another program truncating it while we read is not supported.
    unsafe { memmap2::Mmap::map(&file) }.map_err(|e| format!("cannot read '{}': {e}", path.display()))
}

/// Opens any supported file.
pub fn load(path: &Path, options: Options) -> Result<Model, String> {
    load_for(path, options, gltf::Use::Geometry)
}

fn load_for(path: &Path, options: Options, usage: gltf::Use) -> Result<Model, String> {
    let ext = extension(path);
    let fail = |e: String| format!("{}: {e}", path.display());
    let mut model = match ext.as_str() {
        "glb" | "gltf" => gltf::load(path, options, usage),
        "obj" => obj::load(path, options),
        "stl" => stl::load(path, options),
        "ply" => ply::load(path, options),
        "fbx" => fbx::load(path, options),
        "usd" | "usda" | "usdc" | "usdz" => usd::load(path, options),
        "blend" => blend::load(path),
        _ => Err(format!("unknown file type '.{ext}'; use one of {}", EXTENSIONS.join(", "))),
    }
    .map_err(fail)?;
    model.check().map_err(fail)?;
    Ok(model)
}

/// `IN -> OUT.glb`, `.fbx`, `.stl` or `.3mf`. GLB and glTF inputs are repacked for GLB output, including changes of units and up axis.
pub fn convert(input: &Path, output: &Path, options: Options) -> Result<Model, String> {
    let to = extension(output);
    if !WRITES.contains(&to.as_str()) {
        return Err(format!("output must end in .glb, .fbx, .stl or .3mf, not '{}'", output.display()));
    }
    if to == "glb" && matches!(extension(input).as_str(), "glb" | "gltf") {
        // The same document supplies the validated summary and original morph data.
        return gltf::repack(input, output, options);
    }
    let usage = if is_print(output) { gltf::Use::Geometry } else { gltf::Use::Rebuild };
    let mut model = load_for(input, options, usage)?;
    if is_print(output) {
        let told = if to == "stl" { print_out::write_stl(&model, output)? } else { print_out::write_3mf(&model, output)? };
        model.warnings.extend(told);
    } else if to == "fbx" {
        let lost = fbx_out::write_fbx(&model, output)?;
        model.warnings.extend(lost);
    } else {
        write_glb(&model, output)?;
    }
    Ok(model)
}

impl Model {
    /// Rejects what would make later code panic.
    fn check(&mut self) -> Result<(), String> {
        for mesh in &self.meshes {
            for p in &mesh.prims {
                let n = p.positions.len();
                if p.indices.par_iter().with_min_len(1 << 14).any(|&i| i as usize >= n) {
                    return Err(format!("mesh '{}' has a face that points past its {n} vertices", mesh.name));
                }
                if p.positions.par_iter().with_min_len(1 << 14).any(|v| !v.iter().all(|c| c.is_finite())) {
                    return Err(format!("mesh '{}' has a vertex that is not a number", mesh.name));
                }
                let streams = [p.normals.len(), p.uvs.len(), p.uvs1.len(), p.colors.len(), p.tangents.len(), p.joints.len(), p.weights.len()];
                if streams.iter().any(|&l| l != 0 && l != n) {
                    return Err(format!("mesh '{}' has vertex data of the wrong length", mesh.name));
                }
                if p.material.is_some_and(|m| m >= self.materials.len()) {
                    return Err(format!("mesh '{}' names a material that is not there", mesh.name));
                }
            }
        }
        let count = self.nodes.len();
        for n in &self.nodes {
            if n.mesh.is_some_and(|m| m >= self.meshes.len()) || n.skin.is_some_and(|s| s >= self.skins.len()) {
                return Err(format!("node '{}' points at something missing", n.name));
            }
            let (mut at, mut steps) = (n.parent, 0);
            while let Some(p) = at {
                steps += 1;
                if p >= count || steps > count {
                    return Err(format!("node '{}' has a broken parent chain", n.name));
                }
                at = self.nodes[p].parent;
            }
        }
        Ok(())
    }

    /// World matrix of every node.
    pub fn world(&self) -> Vec<DMat4> {
        (0..self.nodes.len())
            .map(|i| {
                let mut m = self.nodes[i].matrix();
                let mut at = self.nodes[i].parent;
                while let Some(p) = at {
                    m = self.nodes[p].matrix() * m;
                    at = self.nodes[p].parent;
                }
                m
            })
            .collect()
    }

    /// Every placed mesh with the matrix its vertices need. Skinned meshes stand in bind pose.
    pub(crate) fn placed(&self) -> Vec<(usize, DMat4)> {
        if self.nodes.is_empty() {
            return (0..self.meshes.len()).map(|m| (m, DMat4::IDENTITY)).collect();
        }
        let world = self.world();
        let rest = |skin: usize| {
            // the bind pose of a skin is what its first joint does to its bind matrix
            let s = &self.skins[skin];
            match (s.joints.first(), s.inverse_bind.first()) {
                (Some(&j), Some(ib)) if j < world.len() => world[j] * DMat4::from_cols_array(&ib.map(f64::from)),
                _ => DMat4::IDENTITY,
            }
        };
        self.nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| n.mesh.map(|m| (m, n.skin.map_or(world[i], rest))))
            .collect()
    }

    pub fn triangles(&self) -> usize {
        self.placed().iter().map(|(m, _)| self.meshes[*m].prims.iter().map(|p| p.indices.len() / 3).sum::<usize>()).sum()
    }

    /// Lowest and highest corner in meters, or None when there is nothing.
    pub fn bounds(&self) -> Option<([f64; 3], [f64; 3])> {
        let empty = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        let join = |a: (DVec3, DVec3), b: (DVec3, DVec3)| (a.0.min(b.0), a.1.max(b.1));
        let mut all = empty;
        for (m, matrix) in self.placed() {
            for p in &self.meshes[m].prims {
                let found = p
                    .positions
                    .par_iter()
                    .with_min_len(1 << 14)
                    .fold(|| empty, |a, v| {
                        let v = matrix.transform_point3(DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64));
                        join(a, (v, v))
                    })
                    .reduce(|| empty, join);
                all = join(all, found);
            }
        }
        all.0.x.is_finite().then(|| (all.0.to_array(), all.1.to_array()))
    }

    /// Faces whose UV triangle has almost no area: a normal map cannot work on them.
    pub fn degenerate_uv_faces(&self) -> usize {
        self.meshes
            .iter()
            .flat_map(|m| &m.prims)
            .filter(|p| !p.uvs.is_empty())
            .map(|p| {
                p.indices
                    .par_chunks_exact(3)
                    .with_min_len(1 << 12)
                    .filter(|t| {
                        let [a, b, c] = [p.uvs[t[0] as usize], p.uvs[t[1] as usize], p.uvs[t[2] as usize]];
                        let area = (b[0] - a[0]) as f64 * (c[1] - a[1]) as f64 - (c[0] - a[0]) as f64 * (b[1] - a[1]) as f64;
                        area.abs() < 1e-10
                    })
                    .count()
            })
            .sum()
    }

    pub fn info(&self) -> Value {
        let parts: Vec<Value> = self
            .nodes
            .iter()
            .map(|n| {
                let tris = n.mesh.map_or(0, |m| self.meshes[m].prims.iter().map(|p| p.indices.len() / 3).sum::<usize>());
                json!({"name": n.name, "parent": n.parent.map(|p| self.nodes[p].name.clone()), "triangles": tris, "skinned": n.skin.is_some()})
            })
            .collect();
        let clips: Vec<Value> = self
            .clips
            .iter()
            .map(|c| {
                let seconds = c.channels.iter().filter_map(|h| h.times.last()).fold(0.0f32, |a, &b| a.max(b));
                json!({"name": c.name, "seconds": seconds, "channels": c.channels.len()})
            })
            .collect();
        let size = self.bounds().map_or([0.0; 3], |(lo, hi)| [0, 1, 2].map(|i| ((hi[i] - lo[i]) * 1e6).round() / 1e6));
        json!({
            "format": self.format,
            "units": self.units,
            "parts": parts,
            "triangles": self.triangles(),
            "size": size,
            "materials": self.materials.iter().map(|m| m.name.clone()).collect::<Vec<_>>(),
            "textures": self.images.len(),
            "skins": self.skins.len(),
            "clips": clips,
            "degenerate_uv_faces": self.degenerate_uv_faces(),
            "warnings": self.warnings,
        })
    }

    /// Wraps the whole scene in a root node when the file's own axes or unit need changing.
    pub(crate) fn add_root(&mut self, scale: f64, z_up: bool) {
        if scale == 1.0 && !z_up {
            return;
        }
        let at = self.nodes.len();
        for n in &mut self.nodes {
            n.parent = n.parent.or(Some(at));
        }
        let rotation = if z_up { DQuat::from_rotation_x(-std::f64::consts::FRAC_PI_2).to_array() } else { [0.0, 0.0, 0.0, 1.0] };
        self.nodes.push(Node { name: "units".into(), rotation, scale: [scale; 3], ..Default::default() });
    }
}

/// Turns normals by the inverse transpose of `m`, keeping them unit length.
pub(crate) fn normal_matrix(m: DMat4) -> DMat3 {
    let l = DMat3::from_mat4(m);
    if l.determinant().abs() > 1e-18 {
        l.inverse().transpose()
    } else {
        DMat3::IDENTITY
    }
}

pub(crate) fn image_mime(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("image/png")
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else {
        None
    }
}

/// Per-import identity for external images. The name written into a model is
/// only a label and may repeat across material libraries or subdirectories.
#[derive(Default)]
struct TextureFiles(HashMap<PathBuf, usize>);

impl TextureFiles {
    fn load(&mut self, model: &mut Model, path: &Path) -> Option<usize> {
        if let Some(&i) = self.0.get(path) {
            return Some(i);
        }
        let name = path.file_name()?.to_string_lossy().into_owned();
        reze_files::used(path);
        let Ok(data) = std::fs::read(path) else {
            model.warnings.push(format!("texture '{name}' was not found next to the model"));
            return None;
        };
        let i = model.texture_bytes(name, data)?;
        self.0.insert(path.to_owned(), i);
        Some(i)
    }
}

impl Model {
    pub(crate) fn texture_bytes(&mut self, name: String, data: Vec<u8>) -> Option<usize> {
        let Some(mime) = image_mime(&data) else {
            self.warnings.push(format!("texture '{name}' skipped: a .glb takes only PNG or JPEG"));
            return None;
        };
        self.images.push(Image { name, mime, data });
        Some(self.images.len() - 1)
    }
}

#[cfg(test)]
mod safety_tests {
    use super::*;

    #[test]
    fn node_matrix_handles_zero_quaternion_without_nan() {
        let n = Node {
            translation: [1.0, 2.0, 3.0],
            rotation: [0.0, 0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            ..Default::default()
        };
        let m = n.matrix();
        assert!(m.is_finite(), "zero quaternion must not produce NaN matrix: {m:?}");
        assert_eq!(m.w_axis.truncate(), DVec3::new(1.0, 2.0, 3.0));
    }
}
