use crate::receipt::{QaReceipt, Severity};
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

pub const GLB_MAGIC: u32 = 0x4654_6C67; // "glTF"
pub const GLB_VERSION: u32 = 2;
pub const CHUNK_JSON: u32 = 0x4E4F_534A; // "JSON"
pub const CHUNK_BIN: u32 = 0x004E_4942; // "BIN\0"

#[derive(Debug, Clone, Deserialize)]
pub struct GltfAsset {
    pub version: String,
    #[serde(default)]
    pub generator: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GltfScene {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub nodes: Vec<usize>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GltfNode {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub children: Vec<usize>,
    #[serde(default)]
    pub mesh: Option<usize>,
    #[serde(default)]
    pub skin: Option<usize>,
    #[serde(default)]
    pub translation: Option<[f64; 3]>,
    #[serde(default)]
    pub rotation: Option<[f64; 4]>,
    #[serde(default)]
    pub scale: Option<[f64; 3]>,
    #[serde(default)]
    pub matrix: Option<[f64; 16]>,
    #[serde(default)]
    pub extras: Option<serde_json::Value>,
    #[serde(default)]
    pub weights: Option<serde_json::Value>,
    #[serde(default)]
    pub extensions: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GltfPrimitive {
    #[serde(default)]
    pub attributes: BTreeMap<String, usize>,
    #[serde(default)]
    pub indices: Option<usize>,
    #[serde(default)]
    pub material: Option<usize>,
    #[serde(default)]
    pub mode: Option<u32>,
    #[serde(default)]
    pub extras: Option<serde_json::Value>,
    #[serde(default)]
    pub targets: Option<serde_json::Value>,
    #[serde(default)]
    pub extensions: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GltfMesh {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub primitives: Vec<GltfPrimitive>,
    #[serde(default)]
    pub extras: Option<serde_json::Value>,
    #[serde(default)]
    pub weights: Option<serde_json::Value>,
    #[serde(default)]
    pub extensions: Option<serde_json::Value>,
}

fn default_one_f64() -> f64 {
    1.0
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GltfTextureInfo {
    pub index: usize,
    #[serde(default)]
    pub tex_coord: usize,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GltfNormalTextureInfo {
    pub index: usize,
    #[serde(default)]
    pub tex_coord: usize,
    #[serde(default = "default_one_f64")]
    pub scale: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GltfOcclusionTextureInfo {
    pub index: usize,
    #[serde(default)]
    pub tex_coord: usize,
    #[serde(default = "default_one_f64")]
    pub strength: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GltfPbrMetallicRoughness {
    #[serde(default)]
    pub base_color_factor: Option<[f64; 4]>,
    #[serde(default)]
    pub base_color_texture: Option<GltfTextureInfo>,
    #[serde(default)]
    pub metallic_factor: Option<f64>,
    #[serde(default)]
    pub roughness_factor: Option<f64>,
    #[serde(default)]
    pub metallic_roughness_texture: Option<GltfTextureInfo>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GltfMaterial {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub pbr_metallic_roughness: Option<GltfPbrMetallicRoughness>,
    #[serde(default)]
    pub normal_texture: Option<GltfNormalTextureInfo>,
    #[serde(default)]
    pub occlusion_texture: Option<GltfOcclusionTextureInfo>,
    #[serde(default)]
    pub emissive_texture: Option<GltfTextureInfo>,
    #[serde(default)]
    pub double_sided: Option<bool>,
    #[serde(default)]
    pub alpha_mode: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GltfImage {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub buffer_view: Option<usize>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GltfSampler {
    #[serde(default)]
    pub mag_filter: Option<u32>,
    #[serde(default)]
    pub min_filter: Option<u32>,
    #[serde(default)]
    pub wrap_s: Option<u32>,
    #[serde(default)]
    pub wrap_t: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GltfKhrTextureBasisu {
    pub source: usize,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GltfTextureExtensions {
    #[serde(rename = "KHR_texture_basisu", default)]
    pub khr_texture_basisu: Option<GltfKhrTextureBasisu>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GltfTexture {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub sampler: Option<usize>,
    #[serde(default)]
    pub source: Option<usize>,
    #[serde(default)]
    pub extensions: Option<GltfTextureExtensions>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GltfSkin {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub inverse_bind_matrices: Option<usize>,
    #[serde(default)]
    pub skeleton: Option<usize>,
    #[serde(default)]
    pub joints: Vec<usize>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GltfAccessor {
    #[serde(default)]
    pub buffer_view: Option<usize>,
    #[serde(default)]
    pub byte_offset: usize,
    pub component_type: u32,
    #[serde(default)]
    pub normalized: bool,
    pub count: usize,
    #[serde(rename = "type")]
    pub accessor_type: String,
    #[serde(default)]
    pub min: Option<Vec<f64>>,
    #[serde(default)]
    pub max: Option<Vec<f64>>,
    #[serde(default)]
    pub sparse: Option<serde_json::Value>,
    #[serde(default)]
    pub extensions: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GltfBufferView {
    pub buffer: usize,
    #[serde(default)]
    pub byte_offset: usize,
    pub byte_length: usize,
    #[serde(default)]
    pub byte_stride: Option<usize>,
    #[serde(default)]
    pub target: Option<u32>,
    #[serde(default)]
    pub extensions: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GltfBuffer {
    pub byte_length: usize,
    #[serde(default)]
    pub uri: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GltfAnimationSampler {
    pub input: usize,
    #[serde(default)]
    pub interpolation: Option<String>,
    pub output: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GltfAnimationTarget {
    #[serde(default)]
    pub node: Option<usize>,
    pub path: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GltfAnimationChannel {
    pub sampler: usize,
    pub target: GltfAnimationTarget,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GltfAnimation {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub samplers: Vec<GltfAnimationSampler>,
    #[serde(default)]
    pub channels: Vec<GltfAnimationChannel>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GltfRoot {
    pub asset: GltfAsset,
    #[serde(default)]
    pub scene: Option<usize>,
    #[serde(default)]
    pub scenes: Vec<GltfScene>,
    #[serde(default)]
    pub nodes: Vec<GltfNode>,
    #[serde(default)]
    pub meshes: Vec<GltfMesh>,
    #[serde(default)]
    pub materials: Vec<GltfMaterial>,
    #[serde(default)]
    pub accessors: Vec<GltfAccessor>,
    #[serde(default)]
    pub buffer_views: Vec<GltfBufferView>,
    #[serde(default)]
    pub buffers: Vec<GltfBuffer>,
    #[serde(default)]
    pub images: Vec<GltfImage>,
    #[serde(default)]
    pub textures: Vec<GltfTexture>,
    #[serde(default)]
    pub samplers: Vec<GltfSampler>,
    #[serde(default)]
    pub skins: Vec<GltfSkin>,
    #[serde(default)]
    pub animations: Vec<GltfAnimation>,
    #[serde(default)]
    pub extensions_used: Vec<String>,
    #[serde(default)]
    pub extensions_required: Vec<String>,
}

pub struct ParsedGlb<'a> {
    pub root: GltfRoot,
    /// Embedded BIN data borrows the declared bytes. Decoded data URIs own their bytes.
    pub buffers: Vec<Cow<'a, [u8]>>,
    pub bin_chunk: Option<&'a [u8]>,
}

fn component_size(component_type: u32) -> Option<usize> {
    match component_type {
        5120 | 5121 => Some(1), // BYTE / UNSIGNED_BYTE
        5122 | 5123 => Some(2), // SHORT / UNSIGNED_SHORT
        5125 | 5126 => Some(4), // UNSIGNED_INT / FLOAT
        _ => None,
    }
}

fn type_component_count(accessor_type: &str) -> Option<usize> {
    match accessor_type {
        "SCALAR" => Some(1),
        "VEC2" => Some(2),
        "VEC3" => Some(3),
        "VEC4" | "MAT2" => Some(4),
        "MAT3" => Some(9),
        "MAT4" => Some(16),
        _ => None,
    }
}

fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in input.bytes() {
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
            _ => return Err(format!("invalid base64 byte: {b}")),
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

pub fn parse_glb<'a>(glb_bytes: &'a [u8], receipt: &mut QaReceipt) -> Option<ParsedGlb<'a>> {
    if glb_bytes.len() < 12 {
        receipt.add_finding(
            Severity::Fail,
            "GLB_HEADER_TOO_SHORT",
            "glb",
            format!("GLB smaller than 12-byte header ({} bytes)", glb_bytes.len()),
        );
        return None;
    }

    let magic = u32::from_le_bytes(glb_bytes[0..4].try_into().unwrap());
    let version = u32::from_le_bytes(glb_bytes[4..8].try_into().unwrap());
    let total_len = u32::from_le_bytes(glb_bytes[8..12].try_into().unwrap()) as usize;

    if magic != GLB_MAGIC {
        receipt.add_finding(
            Severity::Fail,
            "GLB_INVALID_MAGIC",
            "glb",
            format!("expected magic 0x{GLB_MAGIC:08X}, got 0x{magic:08X}"),
        );
        return None;
    }
    if version != GLB_VERSION {
        receipt.add_finding(
            Severity::Fail,
            "GLB_INVALID_VERSION",
            "glb",
            format!("expected GLB version 2, got {version}"),
        );
        return None;
    }
    if total_len != glb_bytes.len() {
        receipt.add_finding(
            Severity::Fail,
            "GLB_LENGTH_MISMATCH",
            "glb",
            format!(
                "header length {total_len} != actual file size {}",
                glb_bytes.len()
            ),
        );
        return None;
    }

    let mut offset = 12usize;
    let mut json_slice: Option<&[u8]> = None;
    let mut bin_slice: Option<&[u8]> = None;
    let mut chunk_idx = 0usize;

    while offset < glb_bytes.len() {
        if offset + 8 > glb_bytes.len() {
            receipt.add_finding(
                Severity::Fail,
                "GLB_TRUNCATED_CHUNK_HEADER",
                "glb",
                format!("truncated chunk header at byte {offset}"),
            );
            return None;
        }
        let chunk_len = u32::from_le_bytes(glb_bytes[offset..offset + 4].try_into().unwrap()) as usize;
        let chunk_type = u32::from_le_bytes(glb_bytes[offset + 4..offset + 8].try_into().unwrap());
        offset += 8;

        if chunk_len % 4 != 0 {
            receipt.add_finding(
                Severity::Fail,
                "GLB_UNALIGNED_CHUNK",
                "glb",
                format!("chunk {chunk_idx} length {chunk_len} is not 4-byte aligned"),
            );
            return None;
        }
        let Some(end) = offset.checked_add(chunk_len) else {
            receipt.add_finding(
                Severity::Fail,
                "GLB_CHUNK_OVERFLOW",
                "glb",
                "chunk length integer overflow",
            );
            return None;
        };
        if end > glb_bytes.len() {
            receipt.add_finding(
                Severity::Fail,
                "GLB_TRUNCATED_CHUNK_DATA",
                "glb",
                format!("chunk {chunk_idx} end {end} exceeds GLB length {}", glb_bytes.len()),
            );
            return None;
        }

        let payload = &glb_bytes[offset..end];
        if chunk_idx == 0 {
            if chunk_type != CHUNK_JSON {
                receipt.add_finding(
                    Severity::Fail,
                    "GLB_FIRST_CHUNK_NOT_JSON",
                    "glb",
                    format!("first chunk must be JSON (0x{CHUNK_JSON:08X}), got 0x{chunk_type:08X}"),
                );
                return None;
            }
            json_slice = Some(payload);
        } else if chunk_type == CHUNK_BIN {
            if bin_slice.is_some() {
                receipt.add_finding(
                    Severity::Fail,
                    "GLB_DUPLICATE_BIN_CHUNK",
                    "glb",
                    "multiple BIN chunks present",
                );
                return None;
            }
            bin_slice = Some(payload);
        } else if chunk_type == CHUNK_JSON {
            receipt.add_finding(
                Severity::Fail,
                "GLB_DUPLICATE_JSON_CHUNK",
                "glb",
                "multiple JSON chunks present",
            );
            return None;
        } else {
            receipt.add_finding(
                Severity::Review,
                "GLB_UNKNOWN_CHUNK",
                "glb",
                format!("unknown GLB chunk type 0x{chunk_type:08X} at index {chunk_idx}"),
            );
        }

        offset = end;
        chunk_idx += 1;
    }

    let Some(raw_json) = json_slice else {
        receipt.add_finding(Severity::Fail, "GLB_MISSING_JSON", "glb", "no JSON chunk found");
        return None;
    };

    let trimmed_json = raw_json
        .iter()
        .rposition(|&b| b != b' ' && b != 0)
        .map(|i| &raw_json[..=i])
        .unwrap_or(&[]);

    let root: GltfRoot = match serde_json::from_slice(trimmed_json) {
        Ok(r) => r,
        Err(e) => {
            receipt.add_finding(
                Severity::Fail,
                "GLTF_INVALID_JSON",
                "glb",
                format!("failed to parse glTF JSON: {e}"),
            );
            return None;
        }
    };

    if !root.asset.version.starts_with("2.") {
        receipt.add_finding(
            Severity::Fail,
            "GLTF_UNSUPPORTED_VERSION",
            "asset",
            format!("expected glTF 2.x, got '{}'", root.asset.version),
        );
        return None;
    }

    // Resolve buffers
    let mut buffers = Vec::with_capacity(root.buffers.len());
    for (bi, buf) in root.buffers.iter().enumerate() {
        if let Some(uri) = &buf.uri {
            if let Some(rest) = uri.strip_prefix("data:") {
                if let Some((_meta, data)) = rest.split_once(";base64,") {
                    match decode_base64(data) {
                        Ok(bytes) => {
                            if bytes.len() < buf.byte_length {
                                receipt.add_finding(
                                    Severity::Fail,
                                    "GLTF_BUFFER_SHORT",
                                    format!("buffer[{bi}]"),
                                    format!("decoded data URI {} < declared {}", bytes.len(), buf.byte_length),
                                );
                                return None;
                            }
                            buffers.push(Cow::Owned(bytes));
                        }
                        Err(e) => {
                            receipt.add_finding(
                                Severity::Fail,
                                "GLTF_BUFFER_BASE64",
                                format!("buffer[{bi}]"),
                                e,
                            );
                            return None;
                        }
                    }
                } else {
                    receipt.add_finding(
                        Severity::Fail,
                        "GLTF_BUFFER_UNSUPPORTED_URI",
                        format!("buffer[{bi}]"),
                        "unsupported non-base64 data URI",
                    );
                    return None;
                }
            } else {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_EXTERNAL_BUFFER_URI",
                    format!("buffer[{bi}]"),
                    format!("GLB references external URI '{uri}'"),
                );
                return None;
            }
        } else if bi == 0 {
            let Some(bin) = bin_slice else {
                receipt.add_finding(
                    Severity::Fail,
                    "GLB_MISSING_BIN_CHUNK",
                    "buffer[0]",
                    "buffer[0] omits uri but GLB has no BIN chunk",
                );
                return None;
            };
            if bin.len() < buf.byte_length {
                receipt.add_finding(
                    Severity::Fail,
                    "GLB_BIN_TOO_SMALL",
                    "buffer[0]",
                    format!("BIN chunk {} < declared byteLength {}", bin.len(), buf.byte_length),
                );
                return None;
            }
            buffers.push(Cow::Borrowed(&bin[..buf.byte_length]));
        } else {
            receipt.add_finding(
                Severity::Fail,
                "GLTF_BUFFER_MISSING_URI",
                format!("buffer[{bi}]"),
                "non-zero buffer without uri",
            );
            return None;
        }
    }

    let parsed = ParsedGlb {
        root,
        buffers,
        bin_chunk: bin_slice,
    };

    validate_schema_and_dag(&parsed, receipt);
    Some(parsed)
}

fn validate_schema_and_dag(parsed: &ParsedGlb<'_>, receipt: &mut QaReceipt) {
    let root = &parsed.root;

    if let Some(s) = root.scene {
        if s >= root.scenes.len() {
            receipt.add_finding(
                Severity::Fail,
                "GLTF_INVALID_SCENE_INDEX",
                "scene",
                format!("default scene {s} out of bounds ({})", root.scenes.len()),
            );
        }
    }

    for (si, sc) in root.scenes.iter().enumerate() {
        let mut seen_roots = HashSet::new();
        for &ni in &sc.nodes {
            if ni >= root.nodes.len() {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_INVALID_SCENE_NODE",
                    format!("scenes[{si}]"),
                    format!("scene root node {ni} out of bounds ({})", root.nodes.len()),
                );
            } else if !seen_roots.insert(ni) {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_DUPLICATE_SCENE_ROOT",
                    format!("scenes[{si}]"),
                    format!("node {ni} listed twice in scene roots"),
                );
            }
        }
    }

    // BufferViews
    for (vi, bv) in root.buffer_views.iter().enumerate() {
        if bv.buffer >= parsed.buffers.len() {
            receipt.add_finding(
                Severity::Fail,
                "GLTF_INVALID_BUFFER_INDEX",
                format!("bufferView[{vi}]"),
                format!("buffer {} out of bounds", bv.buffer),
            );
            continue;
        }
        let buf_len = parsed.buffers[bv.buffer].len();
        let end = bv.byte_offset.checked_add(bv.byte_length);
        if end.map(|e| e > buf_len).unwrap_or(true) {
            receipt.add_finding(
                Severity::Fail,
                "GLTF_BUFFERVIEW_OOB",
                format!("bufferView[{vi}]"),
                format!(
                    "range {}..+{} exceeds buffer length {buf_len}",
                    bv.byte_offset, bv.byte_length
                ),
            );
        }
        if let Some(stride) = bv.byte_stride {
            if !(4..=252).contains(&stride) || stride % 4 != 0 {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_INVALID_STRIDE",
                    format!("bufferView[{vi}]"),
                    format!("invalid byteStride {stride}"),
                );
            }
        }
    }

    // Accessors
    for (ai, acc) in root.accessors.iter().enumerate() {
        let Some(cs) = component_size(acc.component_type) else {
            receipt.add_finding(
                Severity::Fail,
                "GLTF_INVALID_COMPONENT_TYPE",
                format!("accessor[{ai}]"),
                format!("unknown componentType {}", acc.component_type),
            );
            continue;
        };
        let Some(nc) = type_component_count(&acc.accessor_type) else {
            receipt.add_finding(
                Severity::Fail,
                "GLTF_INVALID_ACCESSOR_TYPE",
                format!("accessor[{ai}]"),
                format!("unknown accessor type '{}'", acc.accessor_type),
            );
            continue;
        };
        let elem_size = cs * nc;
        if let Some(bvi) = acc.buffer_view {
            let Some(bv) = root.buffer_views.get(bvi) else {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_INVALID_BUFFERVIEW_INDEX",
                    format!("accessor[{ai}]"),
                    format!("bufferView {bvi} out of bounds"),
                );
                continue;
            };
            // remainders, because the sum of two untrusted offsets can overflow
            if acc.byte_offset % cs != 0 || bv.byte_offset % cs != 0 {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_UNALIGNED_ACCESSOR",
                    format!("accessor[{ai}]"),
                    format!(
                        "accessor offset {} + bv offset {} not aligned to component size {cs}",
                        acc.byte_offset, bv.byte_offset
                    ),
                );
            }
            let stride = bv.byte_stride.unwrap_or(elem_size);
            if stride < elem_size {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_STRIDE_SMALLER_THAN_ELEM",
                    format!("accessor[{ai}]"),
                    format!("stride {stride} < element size {elem_size}"),
                );
                continue;
            }
            if accessor_end(acc, stride, elem_size).is_none_or(|end| end > bv.byte_length) {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_ACCESSOR_OOB",
                    format!("accessor[{ai}]"),
                    format!(
                        "accessor count={} stride={} offset={} exceeds bufferView len {}",
                        acc.count, stride, acc.byte_offset, bv.byte_length
                    ),
                );
            }
        }
    }

    // Meshes & primitives reference validation
    for (mi, mesh) in root.meshes.iter().enumerate() {
        let mname = mesh.name.clone().unwrap_or_else(|| format!("mesh[{mi}]"));
        for (pi, prim) in mesh.primitives.iter().enumerate() {
            if let Some(idx_acc) = prim.indices {
                if idx_acc >= root.accessors.len() {
                    receipt.add_finding(
                        Severity::Fail,
                        "GLTF_INVALID_INDEX_ACCESSOR",
                        format!("{mname}.prim[{pi}]"),
                        format!("indices accessor {idx_acc} out of bounds"),
                    );
                }
            }
            if let Some(mat) = prim.material {
                if mat >= root.materials.len() {
                    receipt.add_finding(
                        Severity::Fail,
                        "GLTF_INVALID_MATERIAL_INDEX",
                        format!("{mname}.prim[{pi}]"),
                        format!("material {mat} out of bounds"),
                    );
                }
            }
            for (attr, &acc_idx) in &prim.attributes {
                if acc_idx >= root.accessors.len() {
                    receipt.add_finding(
                        Severity::Fail,
                        "GLTF_INVALID_ATTR_ACCESSOR",
                        format!("{mname}.prim[{pi}].{attr}"),
                        format!("attribute accessor {acc_idx} out of bounds"),
                    );
                }
            }
        }
    }

    // Textures, images, materials & skins reference validation
    for (ii, img) in root.images.iter().enumerate() {
        if let Some(bvi) = img.buffer_view {
            if bvi >= root.buffer_views.len() {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_INVALID_IMAGE_BUFFERVIEW",
                    format!("image[{ii}]"),
                    format!("image bufferView {bvi} out of bounds"),
                );
            }
        } else if let Some(ref uri) = img.uri {
            if !uri.starts_with("data:") {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_EXTERNAL_IMAGE_URI",
                    format!("image[{ii}]"),
                    format!("GLB image references external URI '{uri}'"),
                );
            }
        } else {
            receipt.add_finding(
                Severity::Fail,
                "GLTF_IMAGE_NO_SOURCE",
                format!("image[{ii}]"),
                "image has neither bufferView nor uri",
            );
        }
    }

    let mut uses_khr_basisu = false;
    for (ti, tex) in root.textures.iter().enumerate() {
        if let Some(si) = tex.source {
            if si >= root.images.len() {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_INVALID_TEXTURE_SOURCE",
                    format!("texture[{ti}]"),
                    format!("texture source image {si} out of bounds ({})", root.images.len()),
                );
            }
        }
        if let Some(ref basisu) = tex.extensions.as_ref().and_then(|e| e.khr_texture_basisu.as_ref()) {
            uses_khr_basisu = true;
            if basisu.source >= root.images.len() {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_INVALID_TEXTURE_SOURCE",
                    format!("texture[{ti}]"),
                    format!(
                        "KHR_texture_basisu source image {} out of bounds ({})",
                        basisu.source,
                        root.images.len()
                    ),
                );
            }
        }
        if let Some(samp) = tex.sampler {
            if samp >= root.samplers.len() {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_INVALID_TEXTURE_SAMPLER",
                    format!("texture[{ti}]"),
                    format!("texture sampler {samp} out of bounds ({})", root.samplers.len()),
                );
            }
        }
    }
    if uses_khr_basisu && !root.extensions_used.iter().any(|e| e == "KHR_texture_basisu") {
        receipt.add_finding(
            Severity::Fail,
            "GLTF_MISSING_EXTENSION_USED",
            "extensionsUsed",
            "textures use KHR_texture_basisu but extensionsUsed omits 'KHR_texture_basisu'",
        );
    }

    for (mi, mat) in root.materials.iter().enumerate() {
        let mname = mat.name.clone().unwrap_or_else(|| format!("material[{mi}]"));
        let mut check_tex = |slot: &str, idx: usize| {
            if idx >= root.textures.len() {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_INVALID_MATERIAL_TEXTURE",
                    format!("{mname}.{slot}"),
                    format!("texture {idx} out of bounds ({})", root.textures.len()),
                );
            }
        };
        if let Some(ref pbr) = mat.pbr_metallic_roughness {
            if let Some(ref bct) = pbr.base_color_texture {
                check_tex("baseColorTexture", bct.index);
            }
            if let Some(ref mrt) = pbr.metallic_roughness_texture {
                check_tex("metallicRoughnessTexture", mrt.index);
            }
        }
        if let Some(ref nt) = mat.normal_texture {
            check_tex("normalTexture", nt.index);
        }
        if let Some(ref ot) = mat.occlusion_texture {
            check_tex("occlusionTexture", ot.index);
        }
        if let Some(ref et) = mat.emissive_texture {
            check_tex("emissiveTexture", et.index);
        }
    }

    for (si, skin) in root.skins.iter().enumerate() {
        let sname = skin.name.clone().unwrap_or_else(|| format!("skin[{si}]"));
        if let Some(ibm_acc) = skin.inverse_bind_matrices {
            if ibm_acc >= root.accessors.len() {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_INVALID_SKIN_IBM_ACCESSOR",
                    &sname,
                    format!("inverseBindMatrices accessor {ibm_acc} out of bounds"),
                );
            }
        }
        if let Some(skel) = skin.skeleton {
            if skel >= root.nodes.len() {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_INVALID_SKIN_SKELETON_NODE",
                    &sname,
                    format!("skeleton root node {skel} out of bounds ({})", root.nodes.len()),
                );
            }
        }
        for &ji in &skin.joints {
            if ji >= root.nodes.len() {
                receipt.add_finding(
                    Severity::Fail,
                    "SKIN_INVALID_JOINT_NODE",
                    &sname,
                    format!("skin joint node {ji} out of bounds ({})", root.nodes.len()),
                );
            }
        }
    }

    // DAG validation: multi-parent & cycles
    let n_nodes = root.nodes.len();
    let mut parents: Vec<Vec<usize>> = vec![Vec::new(); n_nodes];
    for (pi, node) in root.nodes.iter().enumerate() {
        let nname = node.name.clone().unwrap_or_else(|| format!("node[{pi}]"));
        if let Some(mesh_idx) = node.mesh {
            if mesh_idx >= root.meshes.len() {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_INVALID_NODE_MESH",
                    nname.clone(),
                    format!("mesh {mesh_idx} out of bounds ({})", root.meshes.len()),
                );
            }
        }
        if let Some(skin_idx) = node.skin {
            if skin_idx >= root.skins.len() {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_INVALID_NODE_SKIN",
                    nname.clone(),
                    format!("skin {skin_idx} out of bounds ({})", root.skins.len()),
                );
            }
        }
        for &ci in &node.children {
            if ci >= n_nodes {
                receipt.add_finding(
                    Severity::Fail,
                    "GLTF_INVALID_CHILD_INDEX",
                    nname.clone(),
                    format!("child node {ci} out of bounds ({n_nodes})"),
                );
                continue;
            }
            parents[ci].push(pi);
        }
    }

    for (ni, ps) in parents.iter().enumerate() {
        if ps.len() > 1 {
            let cname = root.nodes[ni]
                .name
                .clone()
                .unwrap_or_else(|| format!("node[{ni}]"));
            receipt.add_finding(
                Severity::Fail,
                "MULTI_PARENT_NODE",
                cname,
                format!("node {ni} has {} parents: {ps:?}", ps.len()),
            );
        }
    }

    // Scene root cannot also be a child
    for (si, sc) in root.scenes.iter().enumerate() {
        for &ri in &sc.nodes {
            if ri < n_nodes && !parents[ri].is_empty() {
                let rname = root.nodes[ri]
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("node[{ri}]"));
                receipt.add_finding(
                    Severity::Fail,
                    "ROOT_NODE_HAS_PARENT",
                    format!("scenes[{si}].{rname}"),
                    format!("scene root node {ri} also appears as a child of {:?}", parents[ri]),
                );
            }
        }
    }

    // Cycle check via 3-color DFS
    let mut color = vec![0u8; n_nodes]; // 0 = white, 1 = gray, 2 = black
    fn dfs_cycle(
        u: usize,
        nodes: &[GltfNode],
        color: &mut [u8],
        receipt: &mut QaReceipt,
    ) {
        color[u] = 1;
        for &v in &nodes[u].children {
            if v >= nodes.len() {
                continue;
            }
            if color[v] == 1 {
                let uname = nodes[u].name.clone().unwrap_or_else(|| format!("node[{u}]"));
                let vname = nodes[v].name.clone().unwrap_or_else(|| format!("node[{v}]"));
                receipt.add_finding(
                    Severity::Fail,
                    "CYCLE_DETECTED",
                    format!("{uname}->{vname}"),
                    format!("cycle detected in node hierarchy ({u} -> {v})"),
                );
            } else if color[v] == 0 {
                dfs_cycle(v, nodes, color, receipt);
            }
        }
        color[u] = 2;
    }

    for i in 0..n_nodes {
        if color[i] == 0 {
            dfs_cycle(i, &root.nodes, &mut color, receipt);
        }
    }
}

/// Helper to read raw element slice at index `i` of an accessor.
/// Where the accessor ends inside its buffer view; `None` when that overflows.
fn accessor_end(acc: &GltfAccessor, stride: usize, elem_size: usize) -> Option<usize> {
    let span = match acc.count {
        0 => 0,
        n => (n - 1).checked_mul(stride)?.checked_add(elem_size)?,
    };
    span.checked_add(acc.byte_offset)
}

fn accessor_element_bytes<'a>(
    parsed: &'a ParsedGlb<'a>,
    acc_idx: usize,
) -> Result<(usize, usize, &'a GltfAccessor, &'a [u8]), String> {
    let acc = parsed
        .root
        .accessors
        .get(acc_idx)
        .ok_or_else(|| format!("accessor {acc_idx} out of bounds"))?;
    let bvi = acc
        .buffer_view
        .ok_or_else(|| format!("accessor {acc_idx} has no bufferView"))?;
    let bv = parsed
        .root
        .buffer_views
        .get(bvi)
        .ok_or_else(|| format!("bufferView {bvi} out of bounds"))?;
    let buf = parsed
        .buffers
        .get(bv.buffer)
        .ok_or_else(|| format!("buffer {} out of bounds", bv.buffer))?;
    let cs = component_size(acc.component_type)
        .ok_or_else(|| format!("unsupported componentType {}", acc.component_type))?;
    let nc = type_component_count(&acc.accessor_type)
        .ok_or_else(|| format!("unsupported accessor type {}", acc.accessor_type))?;
    let elem_size = cs * nc;
    let stride = bv.byte_stride.unwrap_or(elem_size);
    if stride < elem_size {
        return Err(format!("stride {stride} < elem_size {elem_size}"));
    }
    let last = accessor_end(acc, stride, elem_size)
        .filter(|&end| end <= bv.byte_length)
        .ok_or_else(|| format!("accessor {acc_idx} out of bufferView bounds"))?;
    let end = bv
        .byte_offset
        .checked_add(last)
        .filter(|&end| end <= buf.len())
        .ok_or_else(|| format!("accessor {acc_idx} out of buffer bounds"))?;
    Ok((stride, elem_size, acc, &buf[bv.byte_offset + acc.byte_offset..end]))
}

pub fn read_f32_scalar(parsed: &ParsedGlb<'_>, acc_idx: usize) -> Result<Vec<f32>, String> {
    let (stride, _es, acc, data) = accessor_element_bytes(parsed, acc_idx)?;
    if acc.component_type != 5126 || acc.accessor_type != "SCALAR" {
        return Err(format!(
            "accessor {acc_idx}: expected FLOAT SCALAR, got ({}, {})",
            acc.component_type, acc.accessor_type
        ));
    }
    let mut out = Vec::with_capacity(acc.count);
    for i in 0..acc.count {
        let off = i * stride;
        let v = f32::from_le_bytes(data[off..off + 4].try_into().unwrap());
        if !v.is_finite() {
            return Err(format!("accessor {acc_idx}[{i}]: non-finite f32 {v}"));
        }
        out.push(v);
    }
    Ok(out)
}

pub fn read_vec2_f32(parsed: &ParsedGlb<'_>, acc_idx: usize) -> Result<Vec<[f32; 2]>, String> {
    let (stride, _es, acc, data) = accessor_element_bytes(parsed, acc_idx)?;
    if acc.component_type != 5126 || acc.accessor_type != "VEC2" {
        return Err(format!(
            "accessor {acc_idx}: expected FLOAT VEC2, got ({}, {})",
            acc.component_type, acc.accessor_type
        ));
    }
    let mut out = Vec::with_capacity(acc.count);
    for i in 0..acc.count {
        let off = i * stride;
        let x = f32::from_le_bytes(data[off..off + 4].try_into().unwrap());
        let y = f32::from_le_bytes(data[off + 4..off + 8].try_into().unwrap());
        if !x.is_finite() || !y.is_finite() {
            return Err(format!("accessor {acc_idx}[{i}]: non-finite VEC2"));
        }
        out.push([x, y]);
    }
    Ok(out)
}

pub fn read_vec3_f32(parsed: &ParsedGlb<'_>, acc_idx: usize) -> Result<Vec<[f32; 3]>, String> {
    let (stride, _es, acc, data) = accessor_element_bytes(parsed, acc_idx)?;
    if acc.component_type != 5126 || acc.accessor_type != "VEC3" {
        return Err(format!(
            "accessor {acc_idx}: expected FLOAT VEC3, got ({}, {})",
            acc.component_type, acc.accessor_type
        ));
    }
    let mut out = Vec::with_capacity(acc.count);
    for i in 0..acc.count {
        let off = i * stride;
        let x = f32::from_le_bytes(data[off..off + 4].try_into().unwrap());
        let y = f32::from_le_bytes(data[off + 4..off + 8].try_into().unwrap());
        let z = f32::from_le_bytes(data[off + 8..off + 12].try_into().unwrap());
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return Err(format!("accessor {acc_idx}[{i}]: non-finite VEC3"));
        }
        out.push([x, y, z]);
    }
    Ok(out)
}

pub fn read_vec4_f32_normalized(parsed: &ParsedGlb<'_>, acc_idx: usize) -> Result<Vec<[f32; 4]>, String> {
    let (stride, _es, acc, data) = accessor_element_bytes(parsed, acc_idx)?;
    if acc.accessor_type != "VEC4" {
        return Err(format!(
            "accessor {acc_idx}: expected VEC4, got {}",
            acc.accessor_type
        ));
    }
    let mut out = Vec::with_capacity(acc.count);
    for i in 0..acc.count {
        let off = i * stride;
        let q = match acc.component_type {
            5126 => [
                f32::from_le_bytes(data[off..off + 4].try_into().unwrap()),
                f32::from_le_bytes(data[off + 4..off + 8].try_into().unwrap()),
                f32::from_le_bytes(data[off + 8..off + 12].try_into().unwrap()),
                f32::from_le_bytes(data[off + 12..off + 16].try_into().unwrap()),
            ],
            5120 => {
                // normalized i8
                let conv = |b: i8| (b as f32 / 127.0).max(-1.0);
                [
                    conv(data[off] as i8),
                    conv(data[off + 1] as i8),
                    conv(data[off + 2] as i8),
                    conv(data[off + 3] as i8),
                ]
            }
            5121 => {
                let conv = |b: u8| b as f32 / 255.0;
                [
                    conv(data[off]),
                    conv(data[off + 1]),
                    conv(data[off + 2]),
                    conv(data[off + 3]),
                ]
            }
            5122 => {
                let conv = |s: i16| (s as f32 / 32767.0).max(-1.0);
                [
                    conv(i16::from_le_bytes(data[off..off + 2].try_into().unwrap())),
                    conv(i16::from_le_bytes(data[off + 2..off + 4].try_into().unwrap())),
                    conv(i16::from_le_bytes(data[off + 4..off + 6].try_into().unwrap())),
                    conv(i16::from_le_bytes(data[off + 6..off + 8].try_into().unwrap())),
                ]
            }
            5123 => {
                let conv = |s: u16| s as f32 / 65535.0;
                [
                    conv(u16::from_le_bytes(data[off..off + 2].try_into().unwrap())),
                    conv(u16::from_le_bytes(data[off + 2..off + 4].try_into().unwrap())),
                    conv(u16::from_le_bytes(data[off + 4..off + 6].try_into().unwrap())),
                    conv(u16::from_le_bytes(data[off + 6..off + 8].try_into().unwrap())),
                ]
            }
            other => return Err(format!("accessor {acc_idx}: unsupported VEC4 componentType {other}")),
        };
        if !q.iter().all(|v| v.is_finite()) {
            return Err(format!("accessor {acc_idx}[{i}]: non-finite VEC4"));
        }
        out.push(q);
    }
    Ok(out)
}

pub fn read_indices(parsed: &ParsedGlb<'_>, acc_idx: usize) -> Result<Vec<u32>, String> {
    let (stride, _es, acc, data) = accessor_element_bytes(parsed, acc_idx)?;
    if acc.accessor_type != "SCALAR" {
        return Err(format!(
            "index accessor {acc_idx}: expected SCALAR, got {}",
            acc.accessor_type
        ));
    }
    let mut out = Vec::with_capacity(acc.count);
    for i in 0..acc.count {
        let off = i * stride;
        let idx = match acc.component_type {
            5121 => data[off] as u32,
            5123 => u16::from_le_bytes(data[off..off + 2].try_into().unwrap()) as u32,
            5125 => u32::from_le_bytes(data[off..off + 4].try_into().unwrap()),
            other => return Err(format!("index accessor {acc_idx}: invalid componentType {other}")),
        };
        out.push(idx);
    }
    Ok(out)
}

pub fn read_vec4_f32(parsed: &ParsedGlb<'_>, acc_idx: usize) -> Result<Vec<[f32; 4]>, String> {
    let (stride, _es, acc, data) = accessor_element_bytes(parsed, acc_idx)?;
    if acc.component_type != 5126 || acc.accessor_type != "VEC4" {
        return Err(format!(
            "accessor {acc_idx}: expected FLOAT VEC4, got ({}, {})",
            acc.component_type, acc.accessor_type
        ));
    }
    let mut out = Vec::with_capacity(acc.count);
    for i in 0..acc.count {
        let off = i * stride;
        let x = f32::from_le_bytes(data[off..off + 4].try_into().unwrap());
        let y = f32::from_le_bytes(data[off + 4..off + 8].try_into().unwrap());
        let z = f32::from_le_bytes(data[off + 8..off + 12].try_into().unwrap());
        let w = f32::from_le_bytes(data[off + 12..off + 16].try_into().unwrap());
        if !x.is_finite() || !y.is_finite() || !z.is_finite() || !w.is_finite() {
            return Err(format!("accessor {acc_idx}[{i}]: non-finite VEC4"));
        }
        out.push([x, y, z, w]);
    }
    Ok(out)
}

pub fn read_joints_u16(parsed: &ParsedGlb<'_>, acc_idx: usize) -> Result<Vec<[u16; 4]>, String> {
    let (stride, _es, acc, data) = accessor_element_bytes(parsed, acc_idx)?;
    if acc.accessor_type != "VEC4" {
        return Err(format!(
            "accessor {acc_idx}: expected VEC4 for JOINTS_0, got {}",
            acc.accessor_type
        ));
    }
    let mut out = Vec::with_capacity(acc.count);
    for i in 0..acc.count {
        let off = i * stride;
        let j = match acc.component_type {
            5121 => [
                data[off] as u16,
                data[off + 1] as u16,
                data[off + 2] as u16,
                data[off + 3] as u16,
            ],
            5123 => [
                u16::from_le_bytes(data[off..off + 2].try_into().unwrap()),
                u16::from_le_bytes(data[off + 2..off + 4].try_into().unwrap()),
                u16::from_le_bytes(data[off + 4..off + 6].try_into().unwrap()),
                u16::from_le_bytes(data[off + 6..off + 8].try_into().unwrap()),
            ],
            other => {
                return Err(format!(
                    "accessor {acc_idx}: invalid JOINTS_0 componentType {other}"
                ))
            }
        };
        out.push(j);
    }
    Ok(out)
}

pub fn read_weights_f32(parsed: &ParsedGlb<'_>, acc_idx: usize) -> Result<Vec<[f32; 4]>, String> {
    let (stride, _es, acc, data) = accessor_element_bytes(parsed, acc_idx)?;
    if acc.accessor_type != "VEC4" {
        return Err(format!(
            "accessor {acc_idx}: expected VEC4 for WEIGHTS_0, got {}",
            acc.accessor_type
        ));
    }
    let mut out = Vec::with_capacity(acc.count);
    for i in 0..acc.count {
        let off = i * stride;
        let w = match acc.component_type {
            5126 => [
                f32::from_le_bytes(data[off..off + 4].try_into().unwrap()),
                f32::from_le_bytes(data[off + 4..off + 8].try_into().unwrap()),
                f32::from_le_bytes(data[off + 8..off + 12].try_into().unwrap()),
                f32::from_le_bytes(data[off + 12..off + 16].try_into().unwrap()),
            ],
            5121 => [
                data[off] as f32 / 255.0,
                data[off + 1] as f32 / 255.0,
                data[off + 2] as f32 / 255.0,
                data[off + 3] as f32 / 255.0,
            ],
            5123 => [
                u16::from_le_bytes(data[off..off + 2].try_into().unwrap()) as f32 / 65535.0,
                u16::from_le_bytes(data[off + 2..off + 4].try_into().unwrap()) as f32 / 65535.0,
                u16::from_le_bytes(data[off + 4..off + 6].try_into().unwrap()) as f32 / 65535.0,
                u16::from_le_bytes(data[off + 6..off + 8].try_into().unwrap()) as f32 / 65535.0,
            ],
            other => {
                return Err(format!(
                    "accessor {acc_idx}: invalid WEIGHTS_0 componentType {other}"
                ))
            }
        };
        if !w.iter().all(|v| v.is_finite()) {
            return Err(format!("accessor {acc_idx}[{i}]: non-finite WEIGHTS_0"));
        }
        out.push(w);
    }
    Ok(out)
}

pub fn read_mat4_f32(parsed: &ParsedGlb<'_>, acc_idx: usize) -> Result<Vec<[f32; 16]>, String> {
    let (stride, _es, acc, data) = accessor_element_bytes(parsed, acc_idx)?;
    if acc.component_type != 5126 || acc.accessor_type != "MAT4" {
        return Err(format!(
            "accessor {acc_idx}: expected FLOAT MAT4, got ({}, {})",
            acc.component_type, acc.accessor_type
        ));
    }
    let mut out = Vec::with_capacity(acc.count);
    for i in 0..acc.count {
        let off = i * stride;
        let mut m = [0.0f32; 16];
        for k in 0..16 {
            let v = f32::from_le_bytes(data[off + k * 4..off + (k + 1) * 4].try_into().unwrap());
            if !v.is_finite() {
                return Err(format!("accessor {acc_idx}[{i}]: non-finite MAT4 element {k}"));
            }
            m[k] = v;
        }
        out.push(m);
    }
    Ok(out)
}

pub fn read_image_bytes(parsed: &ParsedGlb<'_>, img_idx: usize) -> Result<Vec<u8>, String> {
    image_bytes(parsed, img_idx).map(Cow::into_owned)
}

/// Embedded bytes live as long as the parsed GLB. Only data URIs need a new buffer.
pub(crate) fn image_bytes<'a>(parsed: &'a ParsedGlb<'_>, img_idx: usize) -> Result<Cow<'a, [u8]>, String> {
    let img = parsed
        .root
        .images
        .get(img_idx)
        .ok_or_else(|| format!("image {img_idx} out of bounds"))?;
    if let Some(bvi) = img.buffer_view {
        let bv = parsed
            .root
            .buffer_views
            .get(bvi)
            .ok_or_else(|| format!("image[{img_idx}] bufferView {bvi} out of bounds"))?;
        let buf = parsed
            .buffers
            .get(bv.buffer)
            .ok_or_else(|| format!("image[{img_idx}] buffer {} out of bounds", bv.buffer))?;
        let end = bv
            .byte_offset
            .checked_add(bv.byte_length)
            .ok_or_else(|| format!("image[{img_idx}] bufferView offset overflow"))?;
        if end > buf.len() {
            return Err(format!(
                "image[{img_idx}] bufferView range {}..{} exceeds buffer len {}",
                bv.byte_offset,
                end,
                buf.len()
            ));
        }
        return Ok(Cow::Borrowed(&buf[bv.byte_offset..end]));
    }
    if let Some(ref uri) = img.uri {
        if let Some(rest) = uri.strip_prefix("data:") {
            if let Some((_meta, data)) = rest.split_once(";base64,") {
                return decode_base64(data).map(Cow::Owned);
            }
            return Err(format!("image[{img_idx}] unsupported non-base64 data URI"));
        }
        return Err(format!("image[{img_idx}] external URI '{uri}' not allowed"));
    }
    Err(format!("image[{img_idx}] has no bufferView or uri"))
}

#[cfg(test)]
mod accessor_bounds_tests {
    use super::{parse_glb, read_indices, Cow, CHUNK_BIN, CHUNK_JSON, GLB_MAGIC};
    use crate::receipt::{GateStatus, QaReceipt};

    fn position_accessor_glb(
        count: usize,
        byte_offset: usize,
        view_byte_offset: usize,
    ) -> Vec<u8> {
        let root = serde_json::json!({
            "asset": { "version": "2.0" },
            "buffers": [{ "byteLength": 4 }],
            "bufferViews": [{
                "buffer": 0,
                "byteOffset": view_byte_offset,
                "byteLength": 4
            }],
            "accessors": [{
                "bufferView": 0,
                "byteOffset": byte_offset,
                "componentType": 5126,
                "count": count,
                "type": "VEC3"
            }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "nodes": [{ "mesh": 0 }],
            "scenes": [{ "nodes": [0] }],
            "scene": 0
        });
        four_byte_glb(root, [0; 4])
    }

    fn four_byte_glb(root: serde_json::Value, bin: [u8; 4]) -> Vec<u8> {
        let mut json = serde_json::to_vec(&root).unwrap();
        while json.len() % 4 != 0 {
            json.push(b' ');
        }

        let total_len = 12 + 8 + json.len() + 8 + 4;
        let mut glb = Vec::with_capacity(total_len);
        glb.extend_from_slice(&GLB_MAGIC.to_le_bytes());
        glb.extend_from_slice(&2_u32.to_le_bytes());
        glb.extend_from_slice(&u32::try_from(total_len).unwrap().to_le_bytes());
        glb.extend_from_slice(&u32::try_from(json.len()).unwrap().to_le_bytes());
        glb.extend_from_slice(&CHUNK_JSON.to_le_bytes());
        glb.extend_from_slice(&json);
        glb.extend_from_slice(&4_u32.to_le_bytes());
        glb.extend_from_slice(&CHUNK_BIN.to_le_bytes());
        glb.extend_from_slice(&bin);
        glb
    }

    #[test]
    fn embedded_buffer_borrows_exactly_its_declared_bytes() {
        for len in 1..=4 {
            let root = serde_json::json!({
                "asset": {"version": "2.0"},
                "buffers": [
                    {"byteLength": len},
                    {"byteLength": 3, "uri": "data:application/octet-stream;base64,AQID"}
                ],
                "bufferViews": [{"buffer": 0, "byteLength": len}, {"buffer": 1, "byteLength": 3}],
                "accessors": [
                    {"bufferView": 0, "componentType": 5121, "type": "SCALAR", "count": len},
                    {"bufferView": 1, "componentType": 5121, "type": "SCALAR", "count": 3}
                ]
            });
            let glb = four_byte_glb(root, [7, 0, 0, 0]);
            let mut receipt = QaReceipt::new(String::new(), None, false);
            let parsed = parse_glb(&glb, &mut receipt).unwrap();
            assert!(receipt.findings.is_empty(), "{:?}", receipt.findings);
            let bin = &glb[glb.len() - 4..];
            assert_eq!(parsed.bin_chunk, Some(bin));
            assert_eq!(read_indices(&parsed, 0).unwrap(), [7, 0, 0, 0][..len]);
            assert_eq!(read_indices(&parsed, 1).unwrap(), [1, 2, 3]);
            assert!(matches!(parsed.buffers[0], Cow::Borrowed(_)));
            assert!(std::ptr::eq(parsed.buffers[0].as_ref(), &bin[..len]));
            assert!(matches!(parsed.buffers[1], Cow::Owned(_)));
        }
    }

    #[test]
    fn bin_padding_cannot_complete_a_buffer_view() {
        let root = serde_json::json!({
            "asset": {"version": "2.0"},
            "buffers": [{"byteLength": 3}],
            "bufferViews": [{"buffer": 0, "byteLength": 4}],
            "accessors": [{"bufferView": 0, "componentType": 5121, "type": "SCALAR", "count": 4}]
        });
        let glb = four_byte_glb(root, [1, 2, 3, 0]);
        let mut receipt = QaReceipt::new(String::new(), None, false);
        let parsed = parse_glb(&glb, &mut receipt).unwrap();
        assert!(receipt.has_finding_code("GLTF_BUFFERVIEW_OOB"));
        assert!(read_indices(&parsed, 0).is_err());
    }

    #[test]
    fn short_bin_is_rejected_before_creating_a_slice() {
        let root = serde_json::json!({
            "asset": {"version": "2.0"},
            "buffers": [{"byteLength": 5}]
        });
        let glb = four_byte_glb(root, [1, 2, 3, 4]);
        let mut receipt = QaReceipt::new(String::new(), None, false);
        assert!(parse_glb(&glb, &mut receipt).is_none());
        assert!(receipt.has_finding_code("GLB_BIN_TOO_SMALL"));
    }

    #[test]
    fn huge_position_accessor_count_returns_receipt_without_panicking() {
        let glb = position_accessor_glb(usize::MAX / 4 + 1, 0, 0);
        let result = std::panic::catch_unwind(|| crate::verify_glb(&glb, None, None));

        assert!(result.is_ok(), "huge accessor count panicked in QA");
        assert_eq!(result.unwrap().gate, GateStatus::Fail);
    }

    #[test]
    fn empty_position_accessor_past_buffer_returns_receipt_without_panicking() {
        let glb = position_accessor_glb(0, 5, 0);
        let result = std::panic::catch_unwind(|| crate::verify_glb(&glb, None, None));

        assert!(
            result.is_ok(),
            "out-of-bounds empty accessor panicked in QA"
        );
        assert_eq!(result.unwrap().gate, GateStatus::Fail);
    }

    #[test]
    fn overflowing_buffer_view_accessor_offset_returns_receipt_without_panicking() {
        let glb = position_accessor_glb(0, 4, usize::MAX - 3);
        let result = std::panic::catch_unwind(|| crate::verify_glb(&glb, None, None));

        assert!(result.is_ok(), "overflowing accessor offset panicked in QA");
        assert_eq!(result.unwrap().gate, GateStatus::Fail);
    }
}
