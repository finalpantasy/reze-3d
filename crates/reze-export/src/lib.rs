pub mod pack;
pub mod attach;
pub mod models;
pub mod retarget;
pub mod skinning;
mod imported;
mod imported_material;
pub mod stream;
mod material_ext;
mod texture_attributes;
pub mod textures;
pub mod usda;

pub use pack::Options;
pub use stream::Glb;
pub use usda::{
    export_usda_file, export_usda_string, is_usd_path, is_usda_path, reject_usd_glb_target,
    verify_usda_text, UsdaExportOptions, UsdaExportReport, UsdaMeshSummary, UsdaSummary,
};

use reze_ktx::{encode_batch_png_to_ktx2, EncodeOptions, MapRole, KTX2_MAGIC};
use reze_types::{
    AlphaMode, ClipInterpolation, ClipPath, ErrorCode, ExportSceneView, MaterialDef, MeshData,
    NodeDef, RezeError, RezeResult, TextureFormat,
};
use serde_json::{json, Map, Value};
use rayon::prelude::*;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
struct FastExportHasher(u64);

impl Hasher for FastExportHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0 ^ 0xcbf29ce484222325;
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        self.0 = h;
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.0 = (self.0 ^ (i as u64)).wrapping_mul(0x9e3779b97f4a7c15);
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastExportHasher>>;
type FastSet<K> = std::collections::HashSet<K, BuildHasherDefault<FastExportHasher>>;

pub use reze_ktx::{sha256_hex, Supercompression};

pub fn ktx_crate_ready() -> bool {
    reze_ktx::crate_ready()
}

const GLB_MAGIC: u32 = 0x4654_6C67; // "glTF"
const GLB_VERSION: u32 = 2;
const CHUNK_JSON: u32 = 0x4E4F_534A; // "JSON"
const CHUNK_BIN: u32 = 0x004E_4942; // "BIN\0"

#[inline]
pub(crate) fn norm_f32(v: f32) -> f32 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

#[inline]
fn norm_f64_as_f32(v: f64) -> f32 {
    let f = v as f32;
    if f == 0.0 {
        0.0
    } else {
        f
    }
}

#[inline]
fn norm_f64(v: f64) -> f64 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

pub(crate) struct BinBuilder<'a> {
    /// Finished stretches of the file, then `tail`, which is still growing.
    segs: Vec<stream::Seg<'a>>,
    done: usize,
    tail: Vec<u8>,
    /// Size the packed meshes unpack to.
    pub(crate) unpacked: usize,
    pub(crate) buffer_views: Vec<Value>,
    pub(crate) accessors: Vec<Value>,
}

impl<'a> BinBuilder<'a> {
    fn new() -> Self {
        Self {
            segs: Vec::new(),
            done: 0,
            tail: Vec::new(),
            unpacked: 0,
            buffer_views: Vec::new(),
            accessors: Vec::new(),
        }
    }

    fn len(&self) -> usize {
        self.done + self.tail.len()
    }

    /// Adds a stretch without copying it; gives its place and size.
    pub(crate) fn push_seg(&mut self, seg: stream::Seg<'a>) -> (usize, usize) {
        self.align4();
        if !self.tail.is_empty() {
            self.done += self.tail.len();
            self.segs.push(stream::Seg::Bytes(std::mem::take(&mut self.tail)));
        }
        let at = (self.done, seg.len());
        self.done += seg.len();
        self.segs.push(seg);
        at
    }

    /// A vertex stream (`stride` bytes each) that is written straight from the mesh.
    pub(crate) fn push_late(&mut self, seg: stream::Seg<'a>, kind: u32, shape: &str, stride: usize) -> usize {
        let (offset, len) = self.push_seg(seg);
        let target = if shape == "SCALAR" { 34963 } else { 34962 };
        let bv = self.push_buffer_view(offset, len, Some(target));
        self.accessors.push(json!({"bufferView": bv, "componentType": kind, "count": len / stride, "type": shape}));
        self.accessors.len() - 1
    }

    /// Vertex colors as normalized bytes; nothing for a mesh without them.
    pub(crate) fn push_colors(&mut self, colors: &[[f32; 4]]) -> Option<usize> {
        if colors.is_empty() {
            return None;
        }
        let bytes = colors.iter().flatten().map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8).collect();
        let i = self.push_late(stream::Seg::Bytes(bytes), 5121, "VEC4", 4);
        self.accessors[i]["normalized"] = json!(true);
        Some(i)
    }

    pub(crate) fn align4(&mut self) {
        while self.len() % 4 != 0 {
            self.tail.push(0);
        }
    }

    #[inline]
    fn push_buffer_view(&mut self, offset: usize, len: usize, target: Option<u32>) -> usize {
        let mut bv = Map::new();
        bv.insert("buffer".into(), json!(0));
        bv.insert("byteOffset".into(), json!(offset));
        bv.insert("byteLength".into(), json!(len));
        if let Some(t) = target {
            bv.insert("target".into(), json!(t));
        }
        let idx = self.buffer_views.len();
        self.buffer_views.push(Value::Object(bv));
        idx
    }

    /// Stream an already encoded immutable import image, retaining its Arc.
    pub(crate) fn push_shared_image(&mut self, bytes: std::sync::Arc<[u8]>) -> usize {
        let (offset, len) = self.push_seg(stream::Seg::SharedBytes(bytes));
        self.push_buffer_view(offset, len, None)
    }

    /// Stream immutable borrowed texture bytes without copying them into `tail`.
    pub(crate) fn push_borrowed_bytes(&mut self, bytes: &'a [u8], target: Option<u32>) -> usize {
        let (offset, len) = self.push_seg(stream::Seg::BorrowedBytes(bytes));
        self.push_buffer_view(offset, len, target)
    }

    /// Stream an owned byte buffer without copying it into `tail`.
    pub(crate) fn push_owned_bytes(&mut self, bytes: Vec<u8>, target: Option<u32>) -> usize {
        let (offset, len) = self.push_seg(stream::Seg::Bytes(bytes));
        self.push_buffer_view(offset, len, target)
    }

    pub(crate) fn push_bytes(&mut self, bytes: &[u8], target: Option<u32>) -> usize {
        self.align4();
        let offset = self.len();
        self.tail.extend_from_slice(bytes);
        self.push_buffer_view(offset, bytes.len(), target)
    }

    pub(crate) fn push_f32_vec3(&mut self, vecs: &[[f32; 3]], target: Option<u32>, with_minmax: bool) -> usize {
        self.align4();
        let offset = self.len();
        let byte_len = vecs.len() * 12;
        self.tail.reserve(byte_len);
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        if with_minmax {
            for v in vecs {
                let x0 = norm_f32(v[0]);
                let x1 = norm_f32(v[1]);
                let x2 = norm_f32(v[2]);
                min[0] = min[0].min(x0);
                min[1] = min[1].min(x1);
                min[2] = min[2].min(x2);
                max[0] = max[0].max(x0);
                max[1] = max[1].max(x1);
                max[2] = max[2].max(x2);
                self.tail.extend_from_slice(&x0.to_le_bytes());
                self.tail.extend_from_slice(&x1.to_le_bytes());
                self.tail.extend_from_slice(&x2.to_le_bytes());
            }
        } else {
            for v in vecs {
                self.tail.extend_from_slice(&norm_f32(v[0]).to_le_bytes());
                self.tail.extend_from_slice(&norm_f32(v[1]).to_le_bytes());
                self.tail.extend_from_slice(&norm_f32(v[2]).to_le_bytes());
            }
        }
        let bv = self.push_buffer_view(offset, byte_len, target);
        let mut acc = Map::new();
        acc.insert("bufferView".into(), json!(bv));
        acc.insert("componentType".into(), json!(5126)); // FLOAT
        acc.insert("count".into(), json!(vecs.len()));
        acc.insert("type".into(), json!("VEC3"));
        if with_minmax && !vecs.is_empty() {
            acc.insert("min".into(), json!([norm_f32(min[0]), norm_f32(min[1]), norm_f32(min[2])]));
            acc.insert("max".into(), json!([norm_f32(max[0]), norm_f32(max[1]), norm_f32(max[2])]));
        }
        let idx = self.accessors.len();
        self.accessors.push(Value::Object(acc));
        idx
    }

    pub(crate) fn push_f32_vec4(&mut self, vecs: &[[f32; 4]], target: Option<u32>) -> usize {
        self.align4();
        let offset = self.len();
        let byte_len = vecs.len() * 16;
        self.tail.reserve(byte_len);
        for v in vecs {
            self.tail.extend_from_slice(&norm_f32(v[0]).to_le_bytes());
            self.tail.extend_from_slice(&norm_f32(v[1]).to_le_bytes());
            self.tail.extend_from_slice(&norm_f32(v[2]).to_le_bytes());
            self.tail.extend_from_slice(&norm_f32(v[3]).to_le_bytes());
        }
        let bv = self.push_buffer_view(offset, byte_len, target);
        let acc = json!({
            "bufferView": bv,
            "componentType": 5126,
            "count": vecs.len(),
            "type": "VEC4"
        });
        let idx = self.accessors.len();
        self.accessors.push(acc);
        idx
    }

    pub(crate) fn push_u16_vec4(&mut self, vecs: &[[u16; 4]], target: Option<u32>) -> usize {
        self.align4();
        let offset = self.len();
        let byte_len = vecs.len() * 8;
        self.tail.reserve(byte_len);
        for v in vecs {
            self.tail.extend_from_slice(&v[0].to_le_bytes());
            self.tail.extend_from_slice(&v[1].to_le_bytes());
            self.tail.extend_from_slice(&v[2].to_le_bytes());
            self.tail.extend_from_slice(&v[3].to_le_bytes());
        }
        let bv = self.push_buffer_view(offset, byte_len, target);
        let acc = json!({
            "bufferView": bv,
            "componentType": 5123, // UNSIGNED_SHORT
            "count": vecs.len(),
            "type": "VEC4"
        });
        let idx = self.accessors.len();
        self.accessors.push(acc);
        idx
    }

    #[allow(dead_code)]
    pub(crate) fn push_f32_mat4(&mut self, mats: &[[f32; 16]]) -> usize {
        self.align4();
        let offset = self.len();
        let byte_len = mats.len() * 64;
        self.tail.reserve(byte_len);
        for m in mats {
            for &x in m {
                self.tail.extend_from_slice(&norm_f32(x).to_le_bytes());
            }
        }
        let bv = self.push_buffer_view(offset, byte_len, None);
        let acc = json!({
            "bufferView": bv,
            "componentType": 5126,
            "count": mats.len(),
            "type": "MAT4"
        });
        let idx = self.accessors.len();
        self.accessors.push(acc);
        idx
    }

    fn push_f32_scalar(&mut self, vals: &[f32], with_minmax: bool) -> usize {
        self.align4();
        let offset = self.len();
        let byte_len = vals.len() * 4;
        self.tail.reserve(byte_len);
        let mut min = f32::INFINITY;
        let mut max = f32::NEG_INFINITY;
        for &v in vals {
            let x = norm_f32(v);
            min = min.min(x);
            max = max.max(x);
            self.tail.extend_from_slice(&x.to_le_bytes());
        }
        let bv = self.push_buffer_view(offset, byte_len, None);
        let mut acc = Map::new();
        acc.insert("bufferView".into(), json!(bv));
        acc.insert("componentType".into(), json!(5126));
        acc.insert("count".into(), json!(vals.len()));
        acc.insert("type".into(), json!("SCALAR"));
        if with_minmax && !vals.is_empty() {
            acc.insert("min".into(), json!([norm_f32(min)]));
            acc.insert("max".into(), json!([norm_f32(max)]));
        }
        let idx = self.accessors.len();
        self.accessors.push(Value::Object(acc));
        idx
    }

}

pub(crate) struct MeshAccessors {
    pos_acc: usize,
    norm_acc: usize,
    uv_acc: usize,
    uv1_acc: Option<usize>,
    tangent_acc: Option<usize>,
    color_acc: Option<usize>,
    joints_acc: Option<usize>,
    weights_acc: Option<usize>,
    idx_acc: usize,
    fit: Option<pack::Fit>,
}

fn push_mesh_data<'a>(
    bin: &mut BinBuilder<'a>,
    data: &'a MeshData,
    needs_tangents: bool,
    shared: &mut texture_attributes::Shared<'a>,
) -> MeshAccessors {
    use texture_attributes::Kind;
    use stream::Seg;
    let pos_acc = bin.push_late(Seg::Floats(data.positions.as_flattened()), 5126, "VEC3", 12);
    if !data.positions.is_empty() {
        let (lo, hi) = stream::reach(&data.positions);
        bin.accessors[pos_acc]["min"] = json!(lo.map(norm_f32));
        bin.accessors[pos_acc]["max"] = json!(hi.map(norm_f32));
    }
    let norm_acc = bin.push_late(Seg::Floats(data.normals.as_flattened()), 5126, "VEC3", 12);
    let uv_acc = shared.push(bin, Kind::Uv0, &data.uvs);
    let uv1_acc = (!data.uvs1.is_empty()).then(|| shared.push(bin, Kind::Uv1, &data.uvs1));
    let tangent_acc = textures::push_tangent_accessor(bin, data, needs_tangents, shared);
    let (joints_acc, weights_acc) = skinning::push_skin_vertex_accessors(bin, data);
    let color_acc = bin.push_colors(&data.colors);
    let idx_acc = bin.push_late(Seg::Ints(data.indices.as_flattened()), 5125, "SCALAR", 4);
    MeshAccessors {
        pos_acc,
        norm_acc,
        uv_acc,
        uv1_acc,
        tangent_acc,
        color_acc,
        joints_acc,
        weights_acc,
        idx_acc,
        fit: None,
    }
}

fn material_to_gltf(
    mat: &MaterialDef,
    uses_clearcoat: &mut bool,
    used: &mut std::collections::BTreeSet<&'static str>,
    tex_res: &mut textures::TextureExportResult,
    bin: &mut BinBuilder,
    imported_state: &mut imported_material::State,
) -> RezeResult<Value> {
    let mut obj = Map::new();
    obj.insert("name".into(), json!(mat.id));
    let bc = mat.base_color.map(norm_f32);
    obj.insert(
        "pbrMetallicRoughness".into(),
        json!({
            "baseColorFactor": bc,
            "metallicFactor": norm_f32(mat.metallic),
            "roughnessFactor": norm_f32(mat.roughness),
        }),
    );
    if mat.emissive.iter().any(|v| !v.is_finite()) {
        return Err(RezeError::invalid(format!("material '{}': glow is not a number", mat.id)));
    }
    // old scenes may hold glow below 0; `glow_warnings` tells the user
    let mut em = mat.emissive.map(|v| norm_f32(v.max(0.0)));
    // glTF keeps each channel in 0..=1; the rest of the brightness goes into the strength
    let peak = em.into_iter().fold(1.0_f32, f32::max);
    if peak > 1.0 && mat.imported.is_none() {
        em = em.map(|v| v / peak);
        let strength = "KHR_materials_emissive_strength";
        obj.insert("extensions".into(), json!({ strength: { "emissiveStrength": peak } }));
        used.insert(strength);
    }
    if em.iter().any(|&v| v > 0.0) {
        obj.insert("emissiveFactor".into(), json!(em));
    }
    match mat.alpha_mode {
        AlphaMode::Opaque => {}
        AlphaMode::Mask { cutoff } => {
            obj.insert("alphaMode".into(), json!("MASK"));
            obj.insert("alphaCutoff".into(), json!(norm_f32(cutoff)));
        }
        AlphaMode::Blend => {
            obj.insert("alphaMode".into(), json!("BLEND"));
        }
    }
    if mat.double_sided {
        obj.insert("doubleSided".into(), json!(true));
    }
    if let Some(imported) = &mat.imported {
        mat.validate_imported().map_err(|e| RezeError::invalid(format!("material '{}': {e}", mat.id)))?;
        imported_state.apply(imported, &mut obj, tex_res, bin, used).map_err(|e| RezeError::invalid(format!("material '{}': {e}", mat.id)))?;
        return Ok(Value::Object(obj));
    }
    if let Some(cc) = mat.clearcoat {
        *uses_clearcoat = true;
        obj.entry("extensions").or_insert_with(|| json!({}))["KHR_materials_clearcoat"] = json!({
            "clearcoatFactor": norm_f32(cc.factor),
            "clearcoatRoughnessFactor": norm_f32(cc.roughness),
        });
    }
    textures::apply_material_textures(mat, &mut obj, tex_res, used)?;
    if let Some(b) = mat.texture_id.as_ref().and_then(|t| tex_res.bindings_by_id.get(t)) {
        used.extend(material_ext::apply(&b.extensions, &mut obj));
    }
    Ok(Value::Object(obj))
}

/// What an export changes in materials that older versions let through.
pub fn glow_warnings<'a>(materials: impl IntoIterator<Item = &'a MaterialDef>) -> Vec<String> {
    let below = materials.into_iter().filter(|m| m.emissive.iter().any(|&v| v < 0.0));
    below.map(|m| format!("material '{}': glow below 0 was exported as 0", m.id)).collect()
}

fn is_non_zero_pivot(p: [f64; 3]) -> bool {
    p[0].abs() > 1e-12 || p[1].abs() > 1e-12 || p[2].abs() > 1e-12
}

pub fn export_glb_bytes(scene: &ExportSceneView<'_>, deterministic: bool) -> RezeResult<Vec<u8>> {
    export_glb_bytes_with_options(scene, deterministic, TextureFormat::Png, None)
}

pub fn export_glb_bytes_with_format(
    scene: &ExportSceneView<'_>,
    deterministic: bool,
    texture_format: TextureFormat,
) -> RezeResult<Vec<u8>> {
    export_glb_bytes_with_options(scene, deterministic, texture_format, None)
}

pub fn export_glb_bytes_with_options(
    scene: &ExportSceneView<'_>,
    deterministic: bool,
    texture_format: TextureFormat,
    supercompression: Option<Supercompression>,
) -> RezeResult<Vec<u8>> {
    let plain = Options::default();
    Ok(layout_glb(scene, deterministic, texture_format, supercompression, &plain)?.to_vec())
}

/// Works out the whole file without copying the meshes. `Glb::save` streams it to disk.
pub fn layout_glb<'a>(
    scene: &ExportSceneView<'a>,
    deterministic: bool,
    texture_format: TextureFormat,
    supercompression: Option<Supercompression>,
    options: &Options<'a>,
) -> RezeResult<Glb<'a>> {
    let mut bin = BinBuilder::new();
    let mut uses_clearcoat = false;
    let mut used_extensions = std::collections::BTreeSet::new();

    // 0. Textures hook (zero side effects when scene.textures is empty)
    let mut tex_res = textures::export_textures_and_tangents_with_format(
        scene,
        &mut bin,
        deterministic,
        texture_format,
        supercompression,
    )?;

    imported::add(scene, &mut bin, &mut tex_res)?;
    let mut imported_state = imported_material::State::default();

    // 1. Materials (sorted deterministically by MatId if deterministic)
    let mut mat_list: Vec<_> = scene.materials.iter().copied().collect();
    if deterministic {
        mat_list.sort_by_key(|(id, _)| *id);
    }
    let mut gltf_materials = Vec::with_capacity(mat_list.len());
    let mut mat_index_by_name: FastMap<&str, usize> =
        FastMap::with_capacity_and_hasher(mat_list.len(), Default::default());
    let mut mat_has_texture: FastMap<&str, bool> =
        FastMap::with_capacity_and_hasher(mat_list.len(), Default::default());
    // Imported material ID -> whether its effective sampling needs UV1.
    let mut mat_imported: FastMap<&str, bool> = FastMap::default();
    for (_mid, m) in &mat_list {
        let idx = gltf_materials.len();
        mat_index_by_name.insert(m.id.as_str(), idx);
        mat_has_texture.insert(m.id.as_str(), m.imported.is_none() && m.texture_id.is_some());
        if let Some(imported) = &m.imported {
            let needs_uv1 = imported.textures.values().any(|b| b.effective_tex_coord() == 1);
            mat_imported.insert(m.id.as_str(), needs_uv1);
        } else if let Some(slots) = m.texture_id.as_ref().and_then(|id| tex_res.imported.get(id)) {
            // Like typed imports, a file normal on UV1 must not get UV0 tangents.
            if slots.iter().any(|s| s.transform.and_then(|t| t.tex_coord).unwrap_or(s.tex_coord) == 1) {
                mat_imported.insert(m.id.as_str(), true);
            }
        }
        gltf_materials.push(material_to_gltf(m, &mut uses_clearcoat, &mut used_extensions, &mut tex_res, &mut bin, &mut imported_state)?);
    }

    // O(M + N) mesh default material map + tangent requirement check
    let mut mesh_default_mat: FastMap<&str, Option<&str>> =
        FastMap::with_capacity_and_hasher(scene.meshes.len(), Default::default());
    for m in &scene.meshes {
        mesh_default_mat.insert(m.id, m.material_id);
    }
    let mut mesh_needs_tangents: FastSet<&str> =
        FastSet::with_capacity_and_hasher(scene.meshes.len(), Default::default());
    let mut mesh_has_imported: FastSet<&str> = FastSet::default();
    let mut mesh_requires_uv1: FastMap<&str, &str> = FastMap::default();
    let mut note_imported = |mesh_id, material_name| {
        if let Some(&needs_uv1) = mat_imported.get(material_name) {
            mesh_has_imported.insert(mesh_id);
            if needs_uv1 {
                mesh_requires_uv1.insert(mesh_id, material_name);
            }
        }
    };
    for m in &scene.meshes {
        if let Some(name) = m.material_id { note_imported(m.id, name); }
    }
    for n in &scene.nodes {
        if let Some(mid) = n.mesh_id.as_deref() {
            let eff_mat = n
                .material_override
                .as_deref()
                .or_else(|| mesh_default_mat.get(mid).copied().flatten());
            if let Some(mname) = eff_mat {
                note_imported(mid, mname);
                if mat_has_texture.get(mname).copied().unwrap_or(false) {
                    mesh_needs_tangents.insert(mid);
                }
            }
        }
    }

    // 2. Upload unique mesh vertex/index buffers once per MeshDef
    let mut mesh_list: Vec<_> = scene.meshes.iter().collect();
    if deterministic {
        mesh_list.sort_by_key(|m| m.handle);
    }
    let mut mesh_accessors_by_name: FastMap<&str, (MeshAccessors, Option<&str>)> =
        FastMap::with_capacity_and_hasher(mesh_list.len(), Default::default());
    let levels = |id: &str| options.lods.and_then(|l| l.get(id)).map_or(&[][..], Vec::as_slice);
    let special = options.quantize || options.compress || options.lods.is_some();
    let mut jobs: Vec<pack::Job> = Vec::new();
    let mut shared = texture_attributes::Shared::new(mesh_list.len());
    for mdef in &mesh_list {
        mdef.data.validate_uv1()?;
        for level in levels(mdef.id) {
            level.validate_uv1()?;
            if mdef.data.uvs1.is_empty()!=level.uvs1.is_empty() {
                return Err(RezeError::geom(format!("mesh {}: LOD changes TEXCOORD_1 presence; export refused",mdef.id)));
            }
        }
        if let Some(material_name) = mesh_requires_uv1.get(mdef.id) {
            if mdef.data.uvs1.is_empty() || levels(mdef.id).iter().any(|m| m.uvs1.is_empty()) {
                return Err(RezeError::invalid(format!("material '{}' uses TEXCOORD_1 but mesh '{}' or its LOD has no UV1", material_name, mdef.id)));
            }
        }
        // Do not synthesize UV0 tangents for imported geometry: the authored tangent
        // stream is preserved; otherwise the glTF consumer derives the effective basis.
        let needs_t = !mesh_has_imported.contains(mdef.id) &&
            (mesh_needs_tangents.contains(mdef.id)
            || mdef.material_id.and_then(|mn| mat_has_texture.get(mn).copied()).unwrap_or(false));
        if special {
            let fit = pack::fit(mdef.data, options);
            jobs.push((mdef.data, fit, needs_t));
            jobs.extend(levels(mdef.id).iter().map(|m| (m, fit, needs_t)));
            continue;
        }
        let acc = push_mesh_data(&mut bin, mdef.data, needs_t, &mut shared);
        mesh_accessors_by_name.insert(mdef.id, (acc, mdef.material_id));
    }
    drop(shared);
    let mut lod_accessors: FastMap<&str, Vec<MeshAccessors>> = FastMap::default();
    let mut packed = pack::push_all(&mut bin, &jobs, options)?.into_iter();
    for mdef in mesh_list.iter().filter(|_| special) {
        if let Some(acc) = packed.next() {
            mesh_accessors_by_name.insert(mdef.id, (acc, mdef.material_id));
            let lighter = packed.by_ref().take(levels(mdef.id).len()).collect();
            lod_accessors.insert(mdef.id, lighter);
        }
    }
    let mut fits = HashMap::new();
    let mut lods = HashMap::new();

    // Helper: get or create glTF mesh index keyed by (mesh_id, effective_mat_idx)
    let mut gltf_meshes: Vec<Value> = Vec::with_capacity(mesh_list.len());
    let mut gltf_mesh_cache: FastMap<(&str, Option<usize>), usize> =
        FastMap::with_capacity_and_hasher(mesh_list.len(), Default::default());

    // 3. Sort nodes deterministically
    let mut nodes_sorted: Vec<&NodeDef> = scene.nodes.iter().copied().collect();
    if deterministic {
        nodes_sorted.sort_by_key(|n| n.handle);
    }
    let crowds = if options.instancing {
        // parts that move or carry a light or camera need a node of their own
        let moving = scene.clips.iter().flat_map(|c| &c.tracks).map(|t| t.node_id.as_str());
        let own = moving.chain(scene.attached.iter().flat_map(|a| a.keys()).map(String::as_str)).collect();
        pack::crowds(&mut nodes_sorted, &own)
    } else {
        Vec::new()
    };

    // Build parent -> children map without cloning Strings
    let mut children_by_parent: FastMap<&str, Vec<usize>> =
        FastMap::with_capacity_and_hasher(nodes_sorted.len(), Default::default());

    let mut gltf_nodes: Vec<Value> = Vec::with_capacity(nodes_sorted.len());
    let mut outer_idx_by_id: FastMap<&str, usize> =
        FastMap::with_capacity_and_hasher(nodes_sorted.len(), Default::default());
    let mut inner_idx_by_id: FastMap<&str, usize> =
        FastMap::with_capacity_and_hasher(nodes_sorted.len(), Default::default());
    let mut pivot_node_idx_by_id: FastMap<&str, (usize, [f64; 3])> =
        FastMap::with_capacity_and_hasher(nodes_sorted.len() / 4 + 1, Default::default());

    // Pass 1: reserve indices
    for n in &nodes_sorted {
        let out_idx = if is_non_zero_pivot(n.pivot) {
            let p_idx = gltf_nodes.len();
            gltf_nodes.push(Value::Null);
            let g_idx = gltf_nodes.len();
            gltf_nodes.push(Value::Null);
            outer_idx_by_id.insert(n.id.as_str(), p_idx);
            inner_idx_by_id.insert(n.id.as_str(), g_idx);
            pivot_node_idx_by_id.insert(n.id.as_str(), (p_idx, n.pivot));
            p_idx
        } else {
            let idx = gltf_nodes.len();
            gltf_nodes.push(Value::Null);
            outer_idx_by_id.insert(n.id.as_str(), idx);
            inner_idx_by_id.insert(n.id.as_str(), idx);
            idx
        };
        if let Some(pid) = n.parent.as_deref() {
            children_by_parent.entry(pid).or_default().push(out_idx);
        }
    }
    let first_crowd = gltf_nodes.len();
    for (i, c) in crowds.iter().enumerate() {
        gltf_nodes.push(Value::Null);
        if let Some(pid) = c.first.parent.as_deref() {
            children_by_parent.entry(pid).or_default().push(first_crowd + i);
        }
    }

    // 3b. Skins & Joints hook (zero side effects when scene.skeletons is empty)
    let mut root_node_indices = Vec::new();
    let skin_res = skinning::export_skins_and_joints(
        scene,
        &mut bin,
        &mut gltf_nodes,
        &mut children_by_parent,
        &mut root_node_indices,
        deterministic,
    )?;

    // Pass 2: populate node objects
    let crowd_of = |i: usize| i.checked_sub(nodes_sorted.len());
    for (i, n) in nodes_sorted.iter().chain(crowds.iter().map(|c| &c.first)).enumerate() {
        if n.parent.is_none() {
            root_node_indices.push(match crowd_of(i) {
                Some(c) => first_crowd + c,
                None => outer_idx_by_id[n.id.as_str()],
            });
        }

        let gltf_mesh_idx = if let Some(ref mesh_id) = n.mesh_id {
            let (acc, default_mat) = mesh_accessors_by_name.get(mesh_id.as_str()).ok_or_else(|| {
                RezeError::new(
                    ErrorCode::NotFound,
                    format!("node '{}' references unknown mesh '{}'", n.id, mesh_id),
                )
            })?;
            let eff_mat_name = n.material_override.as_deref().or(*default_mat);
            let eff_mat_idx = match eff_mat_name {
                Some(mname) => Some(*mat_index_by_name.get(mname).ok_or_else(|| {
                    RezeError::new(
                        ErrorCode::NotFound,
                        format!("node '{}' references unknown material '{}'", n.id, mname),
                    )
                })?),
                None => None,
            };
            let key = (mesh_id.as_str(), eff_mat_idx);
            let m_idx = if let Some(&existing) = gltf_mesh_cache.get(&key) {
                existing
            } else {
                let new_idx = gltf_meshes.len();
                gltf_meshes.push(mesh_json(acc, mesh_id, eff_mat_idx));
                if let Some(f) = acc.fit {
                    fits.insert(new_idx, f);
                }
                if let Some(l) = lod_accessors.get(mesh_id.as_str()).filter(|l| !l.is_empty()) {
                    lods.insert(new_idx, (gltf_meshes.len()..gltf_meshes.len() + l.len()).collect());
                    for (k, a) in l.iter().enumerate() {
                        let name = format!("{mesh_id}_lod{}", k + 1);
                        gltf_meshes.push(mesh_json(a, &name, eff_mat_idx));
                    }
                }
                gltf_mesh_cache.insert(key, new_idx);
                new_idx
            };
            Some(m_idx)
        } else {
            None
        };
        if let (Some(c), Some(mesh)) = (crowd_of(i), gltf_mesh_idx) {
            gltf_nodes[first_crowd + c] = crowds[c].node(&mut bin, mesh, fits.get(&mesh).copied());
            continue;
        }

        let child_outer_indices = children_by_parent
            .get(n.id.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let node_skin_idx = n
            .skin_id
            .as_deref()
            .and_then(|sid| skin_res.skin_idx_by_id.get(sid).copied());

        if is_non_zero_pivot(n.pivot) {
            let p_idx = outer_idx_by_id[n.id.as_str()];
            let g_idx = inner_idx_by_id[n.id.as_str()];
            let p_trans = [
                norm_f64(n.translation[0] + n.pivot[0]),
                norm_f64(n.translation[1] + n.pivot[1]),
                norm_f64(n.translation[2] + n.pivot[2]),
            ];
            let g_trans = [
                norm_f64(-n.pivot[0]),
                norm_f64(-n.pivot[1]),
                norm_f64(-n.pivot[2]),
            ];
            let rot = n.rotation.map(norm_f64);
            let scl = n.scale.map(norm_f64);
            let piv_meta = n.pivot.map(norm_f64);

            let p_node = json!({
                "name": format!("{}__pivot", n.id),
                "translation": p_trans,
                "rotation": rot,
                "scale": scl,
                "children": [g_idx],
                "extras": {
                    "reze_node_id": n.id,
                    "reze_pivot": piv_meta,
                }
            });

            let mut g_map = Map::new();
            g_map.insert("name".into(), json!(format!("{}__geom", n.id)));
            g_map.insert("translation".into(), json!(g_trans));
            if let Some(m_idx) = gltf_mesh_idx {
                g_map.insert("mesh".into(), json!(m_idx));
            }
            if let Some(s_idx) = node_skin_idx {
                g_map.insert("skin".into(), json!(s_idx));
            }
            if !child_outer_indices.is_empty() {
                g_map.insert("children".into(), json!(child_outer_indices));
            }
            g_map.insert(
                "extras".into(),
                json!({
                    "reze_node_id": n.id,
                    "reze_pivot": piv_meta,
                }),
            );
            gltf_nodes[p_idx] = p_node;
            gltf_nodes[g_idx] = Value::Object(g_map);
        } else {
            let idx = outer_idx_by_id[n.id.as_str()];
            let mut n_map = Map::new();
            n_map.insert("name".into(), json!(n.id));
            n_map.insert("translation".into(), json!(n.translation.map(norm_f64)));
            n_map.insert("rotation".into(), json!(n.rotation.map(norm_f64)));
            n_map.insert("scale".into(), json!(n.scale.map(norm_f64)));
            if let Some(m_idx) = gltf_mesh_idx {
                n_map.insert("mesh".into(), json!(m_idx));
            }
            if let Some(s_idx) = node_skin_idx {
                n_map.insert("skin".into(), json!(s_idx));
            }
            if !child_outer_indices.is_empty() {
                n_map.insert("children".into(), json!(child_outer_indices));
            }
            gltf_nodes[idx] = Value::Object(n_map);
        }
    }

    if special {
        let moving = scene.clips.iter().flat_map(|c| &c.tracks);
        let moving = moving.filter_map(|t| outer_idx_by_id.get(t.node_id.as_str()).copied()).collect();
        let carrying = scene.attached.iter().flat_map(|a| a.keys());
        let carrying = carrying.filter_map(|id| inner_idx_by_id.get(id.as_str()).copied()).collect();
        pack::finish_nodes(&mut gltf_nodes, &fits, &lods, &moving, &carrying);
    }
    // the inner node of a part with a pivot moves with it and stands where the part itself does
    let (lights, cameras) = match scene.attached {
        Some(a) => attach::add(&mut gltf_nodes, a, |id| inner_idx_by_id.get(id).copied())?,
        None => Default::default(),
    };

    // 4. Animations
    let mut clips_sorted: Vec<_> = scene.clips.iter().copied().collect();
    if deterministic {
        clips_sorted.sort_by_key(|c| c.handle);
    }
    let mut gltf_animations = Vec::new();
    for clip in &clips_sorted {
        let mut samplers = Vec::new();
        let mut channels = Vec::new();
        for tr in &clip.tracks {
            let target_node_idx =
                if let Some(&(p_idx, _)) = pivot_node_idx_by_id.get(tr.node_id.as_str()) {
                    p_idx
                } else if let Some(&idx) = outer_idx_by_id.get(tr.node_id.as_str()) {
                    idx
                } else if let Some(&j_idx) = skin_res.joint_node_by_key.get(&tr.node_id) {
                    j_idx
                } else {
                    return Err(RezeError::not_found(format!(
                        "clip '{}' references unknown node '{}'",
                        clip.id, tr.node_id
                    )));
                };

            let pivot_offset = pivot_node_idx_by_id
                .get(tr.node_id.as_str())
                .map(|(_, p)| *p)
                .unwrap_or([0.0, 0.0, 0.0]);

            let times: Vec<f32> = tr
                .keyframes
                .iter()
                .map(|kf| norm_f64_as_f32(kf.time_s))
                .collect();
            let input_acc = bin.push_f32_scalar(&times, true);

            let output_acc = match tr.path {
                ClipPath::Translation => {
                    let mut vals = Vec::with_capacity(tr.keyframes.len());
                    for kf in &tr.keyframes {
                        if kf.value.len() != 3 {
                            return Err(RezeError::invalid("translation keyframe must have 3 values"));
                        }
                        vals.push([
                            norm_f64_as_f32(kf.value[0] + pivot_offset[0]),
                            norm_f64_as_f32(kf.value[1] + pivot_offset[1]),
                            norm_f64_as_f32(kf.value[2] + pivot_offset[2]),
                        ]);
                    }
                    bin.push_f32_vec3(&vals, None, false)
                }
                ClipPath::Scale => {
                    let mut vals = Vec::with_capacity(tr.keyframes.len());
                    for kf in &tr.keyframes {
                        if kf.value.len() != 3 {
                            return Err(RezeError::invalid("scale keyframe must have 3 values"));
                        }
                        vals.push([
                            norm_f64_as_f32(kf.value[0]),
                            norm_f64_as_f32(kf.value[1]),
                            norm_f64_as_f32(kf.value[2]),
                        ]);
                    }
                    bin.push_f32_vec3(&vals, None, false)
                }
                ClipPath::Rotation => {
                    let mut vals = Vec::with_capacity(tr.keyframes.len());
                    for kf in &tr.keyframes {
                        if kf.value.len() != 4 {
                            return Err(RezeError::invalid("rotation keyframe must have 4 values"));
                        }
                        vals.push([
                            norm_f64_as_f32(kf.value[0]),
                            norm_f64_as_f32(kf.value[1]),
                            norm_f64_as_f32(kf.value[2]),
                            norm_f64_as_f32(kf.value[3]),
                        ]);
                    }
                    bin.push_f32_vec4(&vals, None)
                }
                ClipPath::AxisAngle => {
                    let mut vals = Vec::with_capacity(tr.keyframes.len());
                    for kf in &tr.keyframes {
                        if kf.value.len() != 4 {
                            return Err(RezeError::invalid(
                                "axis_angle keyframe must have 4 values [ax, ay, az, angle_rad]",
                            ));
                        }
                        let q = reze_types::axis_angle_to_quat(
                            [kf.value[0], kf.value[1], kf.value[2]],
                            kf.value[3],
                        )?;
                        vals.push([
                            norm_f64_as_f32(q[0]),
                            norm_f64_as_f32(q[1]),
                            norm_f64_as_f32(q[2]),
                            norm_f64_as_f32(q[3]),
                        ]);
                    }
                    bin.push_f32_vec4(&vals, None)
                }
            };

            let interp_str = match tr.interpolation {
                ClipInterpolation::Linear => "LINEAR",
                ClipInterpolation::Step => "STEP",
            };
            let path_str = match tr.path {
                ClipPath::Translation => "translation",
                ClipPath::Rotation | ClipPath::AxisAngle => "rotation",
                ClipPath::Scale => "scale",
            };
            let sampler_idx = samplers.len();
            samplers.push(json!({
                "input": input_acc,
                "interpolation": interp_str,
                "output": output_acc,
            }));
            channels.push(json!({
                "sampler": sampler_idx,
                "target": {
                    "node": target_node_idx,
                    "path": path_str,
                }
            }));
        }
        gltf_animations.push(json!({
            "name": clip.id,
            "samplers": samplers,
            "channels": channels,
        }));
    }

    bin.align4();

    // 5. Assemble glTF root JSON
    let mut root = Map::new();
    root.insert(
        "asset".into(),
        json!({
            "version": "2.0",
            "generator": "reze-export/0.1.0"
        }),
    );
    root.insert("scene".into(), json!(0));
    root.insert("scenes".into(), json!([{ "nodes": root_node_indices }]));
    if !gltf_nodes.is_empty() {
        root.insert("nodes".into(), Value::Array(gltf_nodes));
    }
    if !gltf_meshes.is_empty() {
        root.insert("meshes".into(), Value::Array(gltf_meshes));
    }
    if !gltf_materials.is_empty() {
        root.insert("materials".into(), Value::Array(gltf_materials));
    }
    if !tex_res.textures.is_empty() {
        root.insert("textures".into(), Value::Array(tex_res.textures));
    }
    if !tex_res.images.is_empty() {
        root.insert("images".into(), Value::Array(tex_res.images));
    }
    if !tex_res.samplers.is_empty() {
        root.insert("samplers".into(), Value::Array(tex_res.samplers));
    }
    if !skin_res.skins.is_empty() {
        root.insert("skins".into(), Value::Array(skin_res.skins));
    }
    if !gltf_animations.is_empty() {
        root.insert("animations".into(), Value::Array(gltf_animations));
    }
    let size = bin.len();
    let mut extensions_used: Vec<&str> = Vec::new();
    let mut required: Vec<&str> = Vec::new();
    if uses_clearcoat {
        extensions_used.push("KHR_materials_clearcoat");
    }
    if tex_res.uses_khr_basisu {
        extensions_used.push("KHR_texture_basisu");
    }
    if !fits.is_empty() || options.quantize {
        extensions_used.push("KHR_mesh_quantization");
        required.push("KHR_mesh_quantization");
    }
    if bin.unpacked > 0 {
        extensions_used.push("EXT_meshopt_compression");
        required.push("EXT_meshopt_compression");
    }
    if !crowds.is_empty() {
        extensions_used.push("EXT_mesh_gpu_instancing");
        required.push("EXT_mesh_gpu_instancing");
    }
    if !lods.is_empty() {
        extensions_used.push("MSFT_lod");
    }
    if !cameras.is_empty() {
        root.insert("cameras".into(), Value::Array(cameras));
    }
    if !lights.is_empty() {
        extensions_used.push(attach::LIGHTS);
        root.insert("extensions".into(), json!({ attach::LIGHTS: { "lights": lights } }));
    }
    if !required.is_empty() {
        root.insert("extensionsRequired".into(), json!(required));
    }
    extensions_used.extend(used_extensions.iter().copied());
    extensions_used.sort_unstable();
    extensions_used.dedup();
    if !extensions_used.is_empty() {
        root.insert("extensionsUsed".into(), json!(extensions_used));
    }
    if !bin.accessors.is_empty() {
        root.insert("accessors".into(), Value::Array(bin.accessors));
    }
    if !bin.buffer_views.is_empty() {
        root.insert("bufferViews".into(), Value::Array(bin.buffer_views));
    }
    if bin.unpacked > 0 {
        root.insert(
            "buffers".into(),
            json!([
                { "byteLength": size },
                { "byteLength": bin.unpacked, "extensions": { "EXT_meshopt_compression": { "fallback": true } } }
            ]),
        );
    } else if size > 0 {
        root.insert("buffers".into(), json!([{ "byteLength": size }]));
    }

    let mut json_bytes = serde_json::to_vec(&Value::Object(root))
        .map_err(|e| RezeError::new(ErrorCode::InternalError, e.to_string()))?;
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }

    if !bin.tail.is_empty() {
        bin.segs.push(stream::Seg::Bytes(bin.tail));
    }
    let glb = Glb { json: json_bytes, segs: bin.segs, bin: size };
    if glb.size() > u32::MAX as usize {
        return Err(RezeError::invalid(format!(
            "this model needs {:.1} GB and a .glb can hold 4 GB. Share repeated parts (--share all), \
             store smaller numbers (--quantize or --compress) or split it into several files",
            glb.size() as f64 / (1u64 << 30) as f64
        )));
    }
    Ok(glb)
}

fn mesh_json(acc: &MeshAccessors, name: &str, material: Option<usize>) -> Value {
    let mut attrs = Map::new();
    attrs.insert("POSITION".into(), json!(acc.pos_acc));
    attrs.insert("NORMAL".into(), json!(acc.norm_acc));
    attrs.insert("TEXCOORD_0".into(), json!(acc.uv_acc));
    for (key, a) in [
        ("TEXCOORD_1", acc.uv1_acc),
        ("COLOR_0", acc.color_acc),
        ("TANGENT", acc.tangent_acc),
        ("JOINTS_0", acc.joints_acc),
        ("WEIGHTS_0", acc.weights_acc),
    ] {
        if let Some(a) = a {
            attrs.insert(key.into(), json!(a));
        }
    }
    let mut prim = Map::new();
    prim.insert("attributes".into(), Value::Object(attrs));
    prim.insert("indices".into(), json!(acc.idx_acc));
    if let Some(m) = material {
        prim.insert("material".into(), json!(m));
    }
    json!({ "name": name, "primitives": [Value::Object(prim)] })
}

fn decode_data_uri_base64(uri: &str) -> RezeResult<Vec<u8>> {
    let rest = uri
        .strip_prefix("data:")
        .ok_or_else(|| RezeError::invalid("unsupported image URI scheme"))?;
    let (_, data) = rest
        .split_once(";base64,")
        .ok_or_else(|| RezeError::invalid("image data URI is not base64"))?;
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in data.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(RezeError::invalid("invalid base64 byte in image URI")),
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

pub fn pack_glb_ktx2(
    glb_bytes: &[u8],
    format: TextureFormat,
    deterministic: bool,
) -> RezeResult<Vec<u8>> {
    pack_glb_ktx2_with_options(glb_bytes, format, None, deterministic)
}

pub fn pack_glb_ktx2_with_options(
    glb_bytes: &[u8],
    format: TextureFormat,
    supercompression: Option<Supercompression>,
    deterministic: bool,
) -> RezeResult<Vec<u8>> {
    pack_ktx2(glb_bytes, format, supercompression, deterministic, None)
}

/// The one place pictures are turned into KTX2, both when a model is written and when a file is
/// packed. A faster encoder (graphics card) goes here, with this CPU one as its fallback.
pub(crate) fn encode_pictures(jobs: &[(&[u8], EncodeOptions)], format: TextureFormat) -> RezeResult<Vec<Vec<u8>>> {
    encode_batch_png_to_ktx2(jobs, format)
}

/// What [`pack_glb_ktx2_smaller`] did.
#[derive(Default, Debug, Clone, Copy)]
pub struct PackNote {
    /// Pictures packed to KTX2.
    pub packed: usize,
    /// Pictures left as they were, because the KTX2 (with its smaller copies) would be bigger.
    pub kept: usize,
    /// Lowest and mean PSNR of the packed pictures against their sources, dB.
    pub worst_db: f64,
    pub mean_db: f64,
}

/// The default packing: BC7 with Zstandard, and only for pictures that get smaller that way. No
/// picture changes size in pixels, and the file never comes out bigger than it went in.
pub fn pack_glb_ktx2_smaller(glb_bytes: &[u8]) -> RezeResult<(Vec<u8>, PackNote)> {
    let mut note = PackNote::default();
    let out = pack_ktx2(glb_bytes, TextureFormat::Ktx2Bc7, Some(Supercompression::Zstd(9)), true, Some(&mut note))?;
    if note.packed == 0 || out.len() >= glb_bytes.len() {
        note = PackNote { kept: note.kept, ..Default::default() };
        return Ok((glb_bytes.to_vec(), note));
    }
    Ok((out, note))
}

const ROLE_COLOR: u8 = 1;
const ROLE_NORMAL: u8 = 2;
const ROLE_DATA: u8 = 4;

const MATERIAL_TEXTURE_SLOTS: &[(&str, u8)] = &[
    ("/pbrMetallicRoughness/baseColorTexture", ROLE_COLOR),
    ("/emissiveTexture", ROLE_COLOR),
    ("/normalTexture", ROLE_NORMAL),
    ("/pbrMetallicRoughness/metallicRoughnessTexture", ROLE_DATA),
    ("/occlusionTexture", ROLE_DATA),
    ("/extensions/KHR_materials_clearcoat/clearcoatTexture", ROLE_DATA),
    ("/extensions/KHR_materials_clearcoat/clearcoatRoughnessTexture", ROLE_DATA),
    ("/extensions/KHR_materials_clearcoat/clearcoatNormalTexture", ROLE_NORMAL),
    ("/extensions/KHR_materials_transmission/transmissionTexture", ROLE_DATA),
    ("/extensions/KHR_materials_volume/thicknessTexture", ROLE_DATA),
    ("/extensions/KHR_materials_specular/specularTexture", ROLE_DATA),
    ("/extensions/KHR_materials_specular/specularColorTexture", ROLE_COLOR),
    ("/extensions/KHR_materials_sheen/sheenColorTexture", ROLE_COLOR),
    ("/extensions/KHR_materials_sheen/sheenRoughnessTexture", ROLE_DATA),
    ("/extensions/KHR_materials_anisotropy/anisotropyTexture", ROLE_DATA),
    ("/extensions/KHR_materials_iridescence/iridescenceTexture", ROLE_DATA),
    ("/extensions/KHR_materials_iridescence/iridescenceThicknessTexture", ROLE_DATA),
];

fn pack_ktx2(
    glb_bytes: &[u8],
    format: TextureFormat,
    supercompression: Option<Supercompression>,
    deterministic: bool,
    mut smaller: Option<&mut PackNote>,
) -> RezeResult<Vec<u8>> {
    if glb_bytes.len() < 12 {
        return Err(RezeError::invalid("input GLB smaller than 12-byte header"));
    }
    let magic = u32::from_le_bytes(glb_bytes[0..4].try_into().unwrap());
    let version = u32::from_le_bytes(glb_bytes[4..8].try_into().unwrap());
    let total_len = u32::from_le_bytes(glb_bytes[8..12].try_into().unwrap()) as usize;
    if magic != GLB_MAGIC || version != GLB_VERSION || total_len > glb_bytes.len() {
        return Err(RezeError::invalid("invalid input GLB v2 header"));
    }

    let mut off = 12usize;
    let mut json_slice: Option<&[u8]> = None;
    let mut bin_slice: &[u8] = &[];
    while off + 8 <= total_len {
        let clen = u32::from_le_bytes(glb_bytes[off..off + 4].try_into().unwrap()) as usize;
        let ctype = u32::from_le_bytes(glb_bytes[off + 4..off + 8].try_into().unwrap());
        off += 8;
        let end = off
            .checked_add(clen)
            .filter(|&e| e <= total_len)
            .ok_or_else(|| RezeError::invalid("GLB chunk exceeds file length"))?;
        if ctype == CHUNK_JSON && json_slice.is_none() {
            json_slice = Some(&glb_bytes[off..end]);
        } else if ctype == CHUNK_BIN && bin_slice.is_empty() {
            bin_slice = &glb_bytes[off..end];
        }
        off = end;
    }
    let raw_json = json_slice.ok_or_else(|| RezeError::invalid("GLB missing JSON chunk"))?;
    let trimmed_json = raw_json
        .iter()
        .rposition(|&b| b != b' ' && b != 0)
        .map(|i| &raw_json[..=i])
        .unwrap_or(&[]);
    let mut root: Value = serde_json::from_slice(trimmed_json)
        .map_err(|e| RezeError::invalid(format!("invalid glTF JSON: {e}")))?;

    if format == TextureFormat::Png {
        return Ok(glb_bytes.to_vec());
    }

    let has_images = root
        .get("images")
        .and_then(|v| v.as_array())
        .is_some_and(|a| !a.is_empty());
    if !has_images {
        return Ok(glb_bytes.to_vec());
    }

    // 1. Identify non-image bufferViews and extract raw image payloads
    let mut non_image_bvs: BTreeSet<usize> = BTreeSet::new();
    if let Some(accs) = root.get("accessors").and_then(|v| v.as_array()) {
        for a in accs {
            if let Some(bv) = a.get("bufferView").and_then(|v| v.as_u64()) {
                non_image_bvs.insert(bv as usize);
            }
            if let Some(sp) = a.get("sparse") {
                if let Some(bv) = sp
                    .get("indices")
                    .and_then(|x| x.get("bufferView"))
                    .and_then(|v| v.as_u64())
                {
                    non_image_bvs.insert(bv as usize);
                }
                if let Some(bv) = sp
                    .get("values")
                    .and_then(|x| x.get("bufferView"))
                    .and_then(|v| v.as_u64())
                {
                    non_image_bvs.insert(bv as usize);
                }
            }
        }
    }

    let orig_images_len = root["images"].as_array().unwrap().len();
    let mut raw_images: Vec<Cow<'_, [u8]>> = Vec::with_capacity(orig_images_len);
    let mut image_only_bvs: BTreeSet<usize> = BTreeSet::new();
    let old_bv_slice = root
        .get("bufferViews")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    for (ii, img) in root["images"].as_array().unwrap().iter().enumerate() {
        if let Some(bvi) = img.get("bufferView").and_then(|v| v.as_u64()) {
            let bvi = bvi as usize;
            let bv = old_bv_slice.get(bvi).ok_or_else(|| {
                RezeError::invalid(format!("image[{ii}] bufferView {bvi} out of bounds"))
            })?;
            let boff = bv.get("byteOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let blen = bv
                .get("byteLength")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| RezeError::invalid(format!("bufferView[{bvi}] missing byteLength")))?
                as usize;
            let end = boff.checked_add(blen).ok_or_else(|| RezeError::invalid("bv overflow"))?;
            if end > bin_slice.len() {
                return Err(RezeError::invalid(format!(
                    "image[{ii}] bufferView exceeds BIN chunk"
                )));
            }
            if !non_image_bvs.contains(&bvi) {
                image_only_bvs.insert(bvi);
            }
            raw_images.push(Cow::Borrowed(&bin_slice[boff..end]));
        } else if let Some(uri) = img.get("uri").and_then(|v| v.as_str()) {
            raw_images.push(Cow::Owned(decode_data_uri_base64(uri)?));
        } else {
            return Err(RezeError::invalid(format!(
                "image[{ii}] has neither bufferView nor uri"
            )));
        }
        let declared_ktx2 = img
            .get("mimeType")
            .and_then(Value::as_str)
            .is_some_and(|m| m.eq_ignore_ascii_case("image/ktx2"));
        if declared_ktx2 || raw_images[ii].starts_with(&KTX2_MAGIC) {
            reze_ktx::validate_ktx2_container(&raw_images[ii])
                .map_err(|e| RezeError::invalid(format!("image[{ii}]: {e}")))?;
        }
    }
    let orig_encodable_count = raw_images.iter().filter(|b| !b.starts_with(&KTX2_MAGIC)).count();

    // 2. Classify image and texture roles (Color sRGB vs Linear Normal/Data) across all glTF slots,
    //    and auto-split any PNG/JPEG image shared across Color and Linear roles so linear mipmaps
    //    never undergo sRGB gamma warping.
    let textures_len = root
        .get("textures")
        .and_then(|v| v.as_array())
        .map_or(0, |a| a.len());
    let mut tex_to_img: Vec<Option<usize>> = Vec::with_capacity(textures_len);
    if let Some(texs) = root.get("textures").and_then(|v| v.as_array()) {
        for t in texs {
            let src = t
                .get("extensions")
                .and_then(|e| e.get("KHR_texture_basisu"))
                .and_then(|b| b.get("source"))
                .and_then(|v| v.as_u64())
                .or_else(|| t.get("source").and_then(|v| v.as_u64()))
                .map(|v| v as usize);
            tex_to_img.push(src);
        }
    }

    let mut tex_roles = vec![0u8; textures_len];
    let mut img_roles = vec![0u8; orig_images_len];
    if let Some(mats) = root.get("materials").and_then(|v| v.as_array()) {
        for m in mats {
            for &(slot, role) in MATERIAL_TEXTURE_SLOTS {
                if let Some(ti) = m
                    .pointer(slot)
                    .and_then(|t| t.get("index"))
                    .and_then(Value::as_u64)
                    .map(|v| v as usize)
                {
                    if let Some(tr) = tex_roles.get_mut(ti) {
                        *tr |= role;
                    }
                    if let Some(ii) = tex_to_img.get(ti).copied().flatten() {
                        if let Some(ir) = img_roles.get_mut(ii) {
                            *ir |= role;
                        }
                    }
                }
            }
        }
    }

    let has_color_linear_conflict =
        |r: u8| (r & ROLE_COLOR != 0) && (r & (ROLE_NORMAL | ROLE_DATA) != 0);
    if img_roles.iter().copied().any(has_color_linear_conflict) {
        let mut split_img_map: HashMap<(usize, u8), usize> = HashMap::new();
        for ii in 0..orig_images_len {
            let r = img_roles[ii];
            if !has_color_linear_conflict(r) {
                continue;
            }
            let declared_ktx2 = root["images"][ii]
                .get("mimeType")
                .and_then(Value::as_str)
                .is_some_and(|m| m.eq_ignore_ascii_case("image/ktx2"));
            if declared_ktx2 || raw_images[ii].starts_with(&KTX2_MAGIC) {
                return Err(RezeError::invalid(format!(
                    "image[{ii}] is pre-encoded KTX2 bound to conflicting color and linear texture roles"
                )));
            }
            // Original image[ii] keeps the Color (sRGB) role; clone linear Normal / Data images.
            img_roles[ii] = ROLE_COLOR;
            split_img_map.insert((ii, ROLE_COLOR), ii);
            for (rbit, suffix) in [(ROLE_NORMAL, "__normal"), (ROLE_DATA, "__data")] {
                if r & rbit == 0 {
                    continue;
                }
                let mut cloned_img = root["images"][ii].clone();
                if let Some(obj) = cloned_img.as_object_mut() {
                    if let Some(name) = obj.get("name").and_then(Value::as_str).map(str::to_owned) {
                        obj.insert("name".into(), json!(format!("{name}{suffix}")));
                    }
                }
                let new_ii = raw_images.len();
                let cloned_bytes = raw_images[ii].clone();
                raw_images.push(cloned_bytes);
                img_roles.push(rbit);
                root["images"].as_array_mut().unwrap().push(cloned_img);
                split_img_map.insert((ii, rbit), new_ii);
            }
        }

        // Rewire single-role textures directly; clone textures that were themselves shared across roles.
        let mut multi_role_tex_primary: HashMap<usize, (usize, u8)> = HashMap::new();
        for ti in 0..textures_len {
            let Some(ii) = tex_to_img[ti] else { continue };
            if !split_img_map.contains_key(&(ii, ROLE_COLOR)) {
                continue;
            }
            let tr = tex_roles[ti];
            if tr == ROLE_NORMAL || tr == ROLE_DATA {
                tex_to_img[ti] = Some(split_img_map[&(ii, tr)]);
            } else if tr.count_ones() > 1 {
                let primary = if tr & ROLE_COLOR != 0 {
                    ROLE_COLOR
                } else if tr & ROLE_NORMAL != 0 {
                    ROLE_NORMAL
                } else {
                    ROLE_DATA
                };
                tex_to_img[ti] = Some(split_img_map[&(ii, primary)]);
                multi_role_tex_primary.insert(ti, (ii, primary));
            }
        }

        if !multi_role_tex_primary.is_empty() {
            let mut split_tex_map: HashMap<(usize, u8), usize> = HashMap::new();
            let mut cloned_textures: Vec<Value> = Vec::new();
            let base_tex_snapshot = root["textures"].as_array().cloned().unwrap_or_default();
            if let Some(mats) = root.get_mut("materials").and_then(Value::as_array_mut) {
                for m in mats {
                    for &(slot, slot_role) in MATERIAL_TEXTURE_SLOTS {
                        let Some(ti) = m
                            .pointer(slot)
                            .and_then(|t| t.get("index"))
                            .and_then(Value::as_u64)
                            .map(|v| v as usize)
                        else {
                            continue;
                        };
                        let Some(&(orig_ii, primary_role)) = multi_role_tex_primary.get(&ti) else {
                            continue;
                        };
                        if slot_role == primary_role {
                            continue;
                        }
                        let new_ti = *split_tex_map.entry((ti, slot_role)).or_insert_with(|| {
                            let target_img = split_img_map[&(orig_ii, slot_role)];
                            let mut cloned_tex = base_tex_snapshot[ti].clone();
                            if let Some(obj) = cloned_tex.as_object_mut() {
                                obj.insert("source".into(), json!(target_img));
                            }
                            let idx = textures_len + cloned_textures.len();
                            cloned_textures.push(cloned_tex);
                            tex_to_img.push(Some(target_img));
                            idx
                        });
                        if let Some(info_obj) = m.pointer_mut(slot).and_then(Value::as_object_mut) {
                            info_obj.insert("index".into(), json!(new_ti));
                        }
                    }
                }
            }
            if !cloned_textures.is_empty() {
                root["textures"]
                    .as_array_mut()
                    .unwrap()
                    .extend(cloned_textures);
            }
        }
    }

    let images_len = raw_images.len();
    let old_bv_slice = root
        .get("bufferViews")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // 3. Encode PNGs/JPEGs to KTX2 in parallel using each image's resolved role
    let mut encode_indices = Vec::new();
    let mut encode_jobs: Vec<(&[u8], EncodeOptions)> = Vec::new();
    let mut final_images: Vec<Cow<'_, [u8]>> = vec![Cow::Borrowed(&[]); images_len];
    for (ii, bytes) in raw_images.iter().enumerate() {
        if bytes.starts_with(&KTX2_MAGIC) {
            final_images[ii] = Cow::Borrowed(bytes.as_ref());
        } else {
            let r = img_roles[ii];
            let role = if r & ROLE_NORMAL != 0 {
                MapRole::Normal
            } else if r & ROLE_COLOR != 0 {
                MapRole::Color
            } else {
                MapRole::Data
            };
            encode_indices.push(ii);
            encode_jobs.push((
                bytes.as_ref(),
                EncodeOptions {
                    supercompression,
                    ..EncodeOptions::for_role(role)
                },
            ));
        }
    }
    // pictures that stay PNG or JPEG
    let mut kept = vec![false; images_len];
    if !encode_jobs.is_empty() {
        let encoded = encode_pictures(&encode_jobs, format)?;
        if let Some(note) = smaller.as_deref_mut() {
            let db: Vec<Option<f64>> = encoded
                .par_iter()
                .zip(&encode_jobs)
                .map(|(ktx, job)| (ktx.len() < job.0.len()).then(|| reze_ktx::bc7_psnr(job.0, ktx)).transpose())
                .collect::<RezeResult<_>>()?;
            note.packed = db.iter().flatten().count();
            note.kept = if note.packed == 0 {
                orig_encodable_count
            } else {
                db.len() - note.packed
            };
            note.worst_db = db.iter().flatten().copied().fold(99.0, f64::min);
            note.mean_db = db.iter().flatten().sum::<f64>() / note.packed.max(1) as f64;
            for (pos, _) in db.iter().enumerate().filter(|(_, d)| d.is_none()) {
                kept[encode_indices[pos]] = true;
            }
        }
        for (pos, ktx) in encoded.into_iter().enumerate() {
            let ii = encode_indices[pos];
            final_images[ii] = if kept[ii] { Cow::Borrowed(raw_images[ii].as_ref()) } else { Cow::Owned(ktx) };
        }
    } else {
        let imgs_canonical = root["images"]
            .as_array()
            .is_some_and(|imgs| {
                imgs.iter().all(|im| {
                    im.get("mimeType").and_then(|v| v.as_str()) == Some("image/ktx2")
                        && im.get("bufferView").is_some()
                        && im.get("uri").is_none()
                })
            });
        let texs_canonical = root
            .get("textures")
            .and_then(|v| v.as_array())
            .is_none_or(|texs| {
                texs.iter().enumerate().all(|(ti, t)| {
                    match tex_to_img.get(ti).copied().flatten() {
                        None => true,
                        Some(src) => {
                            t.get("source").and_then(|v| v.as_u64()) == Some(src as u64)
                                && t.get("extensions")
                                    .and_then(|e| e.get("KHR_texture_basisu"))
                                    .and_then(|b| b.get("source"))
                                    .and_then(|v| v.as_u64())
                                    == Some(src as u64)
                        }
                    }
                })
            });
        let ext_canonical = root
            .get("extensionsUsed")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("KHR_texture_basisu")));
        if imgs_canonical && texs_canonical && ext_canonical {
            return Ok(glb_bytes.to_vec());
        }
    }

    // 4. Rebuild BIN chunk preserving non-image bufferViews verbatim and placing KTX2 payloads cleanly
    let mut new_bin = Vec::with_capacity(bin_slice.len());
    let mut new_bvs = Vec::with_capacity(old_bv_slice.len());
    for (bvi, bv) in old_bv_slice.iter().enumerate() {
        if image_only_bvs.contains(&bvi) {
            new_bvs.push(Value::Null);
            continue;
        }
        // A compressed stream and its fallback have independent buffer addresses.
        let mut updated = bv.clone();
        let mut relocate = |range: &mut Value| -> RezeResult<()> {
            if range["buffer"].as_u64() != Some(0) {
                return Ok(());
            }
            let start = range["byteOffset"].as_u64().unwrap_or(0) as usize;
            let len = range["byteLength"].as_u64().ok_or_else(|| RezeError::invalid("missing byteLength"))? as usize;
            let data = start.checked_add(len).and_then(|end| bin_slice.get(start..end))
                .ok_or_else(|| RezeError::invalid("buffer range exceeds BIN chunk"))?;
            new_bin.resize(new_bin.len().next_multiple_of(4), 0);
            range["byteOffset"] = json!(new_bin.len());
            new_bin.extend_from_slice(data);
            Ok(())
        };
        if let Some(stream) = updated.pointer_mut("/extensions/EXT_meshopt_compression") {
            relocate(stream)?;
        }
        relocate(&mut updated)?;
        new_bvs.push(updated);
    }

    let mut free_image_bvs: Vec<usize> = image_only_bvs.into_iter().collect();
    if deterministic {
        free_image_bvs.sort_unstable();
    }
    let mut free_cursor = 0usize;

    let mut img_bv_indices = Vec::with_capacity(images_len);
    for ktx in &final_images {
        while new_bin.len() % 4 != 0 {
            new_bin.push(0);
        }
        let new_off = new_bin.len();
        new_bin.extend_from_slice(ktx);
        let bv_val = json!({
            "buffer": 0,
            "byteOffset": new_off,
            "byteLength": ktx.len(),
        });
        if free_cursor < free_image_bvs.len() {
            let slot = free_image_bvs[free_cursor];
            free_cursor += 1;
            new_bvs[slot] = bv_val;
            img_bv_indices.push(slot);
        } else {
            let slot = new_bvs.len();
            new_bvs.push(bv_val);
            img_bv_indices.push(slot);
        }
    }
    while new_bin.len() % 4 != 0 {
        new_bin.push(0);
    }

    // 5. Update images, textures, bufferViews, buffers, extensionsUsed/Required
    if let Some(imgs) = root.get_mut("images").and_then(|v| v.as_array_mut()) {
        for (ii, img) in imgs.iter_mut().enumerate() {
            if let Some(obj) = img.as_object_mut() {
                obj.remove("uri");
                obj.insert("bufferView".into(), json!(img_bv_indices[ii]));
                let mime = if !kept[ii] {
                    "image/ktx2"
                } else if final_images[ii].starts_with(b"\x89PNG") {
                    "image/png"
                } else {
                    "image/jpeg"
                };
                obj.insert("mimeType".into(), json!(mime));
            }
        }
    }
    if let Some(texs) = root.get_mut("textures").and_then(|v| v.as_array_mut()) {
        for (ti, tex) in texs.iter_mut().enumerate() {
            if let Some(src) = tex_to_img.get(ti).copied().flatten().filter(|s| !kept.get(*s).copied().unwrap_or(false)) {
                if let Some(obj) = tex.as_object_mut() {
                    obj.insert("source".into(), json!(src));
                    let exts = obj
                        .entry("extensions")
                        .or_insert_with(|| Value::Object(Map::new()));
                    if let Some(ext_obj) = exts.as_object_mut() {
                        ext_obj.insert("KHR_texture_basisu".into(), json!({ "source": src }));
                    }
                }
            }
        }
    }
    if let Some(obj) = root.as_object_mut() {
        obj.insert("bufferViews".into(), Value::Array(new_bvs));
        if let Some(bufs) = obj.get_mut("buffers").and_then(|v| v.as_array_mut()) {
            if let Some(b0) = bufs.first_mut().and_then(|v| v.as_object_mut()) {
                b0.insert("byteLength".into(), json!(new_bin.len()));
            }
        }
        let arr = obj
            .entry("extensionsUsed")
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or_else(|| RezeError::invalid("extensionsUsed must be an array"))?;
        if !arr.iter().any(|v| v.as_str() == Some("KHR_texture_basisu")) {
            arr.push(json!("KHR_texture_basisu"));
        }
    }

    let mut json_bytes = serde_json::to_vec(&root)
        .map_err(|e| RezeError::new(ErrorCode::InternalError, e.to_string()))?;
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }
    let has_out_bin = !new_bin.is_empty();
    let out_total = 12
        + 8
        + json_bytes.len()
        + if has_out_bin { 8 + new_bin.len() } else { 0 };
    let mut out = Vec::with_capacity(out_total);
    out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
    out.extend_from_slice(&GLB_VERSION.to_le_bytes());
    out.extend_from_slice(&(out_total as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    out.extend_from_slice(&json_bytes);
    if has_out_bin {
        out.extend_from_slice(&(new_bin.len() as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_BIN.to_le_bytes());
        out.extend_from_slice(&new_bin);
    }
    Ok(out)
}
