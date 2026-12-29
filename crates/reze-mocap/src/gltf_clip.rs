//! Clean-room glTF 2.0 / GLB skeleton and animation clip loader plus `reze_types` conversions.

use crate::clip::{AnimClip, Interpolation, SourceBone, SourceRig, SrtKey, SrtTrack};
use crate::{invalid, CoordinateConfig, MocapError, EPS_NORM};
use glam::{DMat4, DQuat, DVec3};
use reze_types::{ClipDef, ClipId, JointDef, SkelId, SkeletonDef};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

const GLB_MAGIC: u32 = 0x4654_6C67; // "glTF"
const GLB_JSON_CHUNK: u32 = 0x4E4F_534A; // "JSON"
const GLB_BIN_CHUNK: u32 = 0x004E_4942; // "BIN\0"
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ACCESSOR_COUNT: usize = 1_000_000;

/// Skeletons and clips extracted from a `.glb` or `.gltf` file.
#[derive(Debug, Clone)]
pub struct GltfAsset {
    pub rigs: Vec<SourceRig>,
    pub clips: Vec<AnimClip>,
    /// Full scene node rig (useful when animations target non-skinned node hierarchies).
    pub node_rig: SourceRig,
}

/// Converts a `reze_types::SkeletonDef` into a `SourceRig`.
pub fn source_rig_from_skeleton_def(def: &SkeletonDef) -> Result<SourceRig, MocapError> {
    let bones = def
        .joints
        .iter()
        .map(|j| SourceBone {
            name: j.name.clone(),
            parent_index: j.parent_index,
            rest_translation: j.translation,
            rest_rotation: j.rotation,
            rest_scale: j.scale,
            end_offset: None,
        })
        .collect();
    SourceRig::new(def.id.clone(), bones)
}

/// Converts a `SourceRig` into a `reze_types::SkeletonDef` with exact inverse bind matrices.
pub fn skeleton_def_from_source_rig(
    rig: &SourceRig,
    id: impl Into<String>,
    handle: SkelId,
) -> Result<SkeletonDef, MocapError> {
    rig.validate()?;
    let (w_pos, w_rot) = rig.rest_world_transforms();
    let joints = rig
        .bones
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let bind = DMat4::from_rotation_translation(w_rot[i], w_pos[i]);
            let inv = bind.inverse().to_cols_array().map(|v| v as f32);
            JointDef {
                name: b.name.clone(),
                parent_index: b.parent_index,
                translation: b.rest_translation,
                rotation: b.rest_rotation,
                scale: b.rest_scale,
                inverse_bind_matrix: inv,
                on_node: None,
            }
        })
        .collect();
    Ok(SkeletonDef {
        id: id.into(),
        handle,
        joints,
    })
}

/// Converts a `reze_types::ClipDef` into an `AnimClip`.
pub fn clip_from_reze_def(def: &ClipDef) -> Result<AnimClip, MocapError> {
    AnimClip::from_reze_clip_def(def)
}

/// Converts an `AnimClip` into a `reze_types::ClipDef` (baking `CubicSpline` to `Linear` if needed).
pub fn clip_to_reze_def(
    clip: &AnimClip,
    handle: ClipId,
    bake_hz: f64,
) -> Result<ClipDef, MocapError> {
    let needs_bake = clip
        .tracks
        .iter()
        .any(|t| t.interpolation == Interpolation::CubicSpline);
    if needs_bake {
        clip.resample_linear(bake_hz)?.to_reze_clip_def(handle)
    } else {
        clip.to_reze_clip_def(handle)
    }
}

/// Reads and parses a `.glb` or `.gltf` file from disk.
pub fn parse_gltf_file(
    path: impl AsRef<Path>,
    coords: CoordinateConfig,
) -> Result<GltfAsset, MocapError> {
    let p = path.as_ref();
    let meta = std::fs::metadata(p)
        .map_err(|e| MocapError::Io(format!("cannot stat '{}': {e}", p.display())))?;
    if meta.len() > MAX_FILE_BYTES {
        return Err(invalid(format!(
            "glTF file '{}' exceeds {} MiB limit",
            p.display(),
            MAX_FILE_BYTES / (1024 * 1024)
        )));
    }
    let bytes = std::fs::read(p)
        .map_err(|e| MocapError::Io(format!("cannot read '{}': {e}", p.display())))?;
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("gltf_clip")
        .to_string();
    parse_gltf_bytes(&bytes, &stem, coords)
}

/// Parses raw `.glb` or JSON `.gltf` bytes (embedded data-URI buffers supported).
pub fn parse_gltf_bytes(
    bytes: &[u8],
    default_name: &str,
    coords: CoordinateConfig,
) -> Result<GltfAsset, MocapError> {
    coords.validate()?;
    if bytes.is_empty() {
        return Err(invalid("glTF input is empty"));
    }

    let (root, embedded_bin): (Value, Vec<u8>) = if bytes.len() >= 12
        && u32::from_le_bytes(bytes[0..4].try_into().unwrap()) == GLB_MAGIC
    {
        parse_glb_chunks(bytes)?
    } else {
        let root: Value = serde_json::from_slice(bytes)
            .map_err(|e| invalid(format!("invalid glTF JSON: {e}")))?;
        (root, Vec::new())
    };

    let buffers = load_buffers(&root, &embedded_bin)?;
    let nodes = root
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("glTF missing 'nodes' array"))?;
    if nodes.is_empty() {
        return Err(invalid("glTF has 0 nodes"));
    }

    let mut parent_of = vec![None::<usize>; nodes.len()];
    for (p, n) in nodes.iter().enumerate() {
        if let Some(children) = n.get("children").and_then(Value::as_array) {
            for ch in children {
                let idx = ch
                    .as_u64()
                    .ok_or_else(|| invalid("node child index must be integer"))?
                    as usize;
                if idx >= nodes.len() {
                    return Err(invalid(format!("node child index {idx} out of range")));
                }
                if parent_of[idx].replace(p).is_some() {
                    return Err(invalid(format!("node {idx} has multiple parents")));
                }
            }
        }
    }

    let mut node_names = Vec::with_capacity(nodes.len());
    let mut node_bones = Vec::with_capacity(nodes.len());
    let mut used_names: BTreeMap<String, usize> = BTreeMap::new();
    for (i, n) in nodes.iter().enumerate() {
        let base_name = n
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("node_{i}"));
        let count = used_names.entry(base_name.clone()).or_insert(0);
        let unique = if *count == 0 {
            base_name
        } else {
            format!("{base_name}_{}", *count)
        };
        *count += 1;

        let (t, r, s) = parse_node_trs(n, coords)?;
        node_names.push(unique.clone());
        node_bones.push(SourceBone {
            name: unique,
            parent_index: parent_of[i],
            rest_translation: t.to_array(),
            rest_rotation: r.to_array(),
            rest_scale: s.to_array(),
            end_offset: None,
        });
    }
    let node_rig = SourceRig::new(default_name, node_bones.clone())?;

    // Extract skin rigs if present.
    let mut rigs = Vec::new();
    if let Some(skins) = root.get("skins").and_then(Value::as_array) {
        for (si, s) in skins.iter().enumerate() {
            let joint_nodes: Vec<usize> = s
                .get("joints")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid(format!("skin {si} missing 'joints' array")))?
                .iter()
                .map(|v| {
                    v.as_u64()
                        .ok_or_else(|| invalid("skin joint index must be integer"))
                        .map(|u| u as usize)
                })
                .collect::<Result<Vec<_>, _>>()?;
            if joint_nodes.is_empty() {
                continue;
            }
            let mut node_to_joint = BTreeMap::new();
            for (ji, &ni) in joint_nodes.iter().enumerate() {
                if ni >= nodes.len() {
                    return Err(invalid(format!("skin {si} joint {ni} out of range")));
                }
                node_to_joint.insert(ni, ji);
            }
            let skin_name = s
                .get("name")
                .and_then(Value::as_str)
                .filter(|x| !x.trim().is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("{default_name}_skin_{si}"));
            let mut skin_bones = Vec::with_capacity(joint_nodes.len());
            for &ni in &joint_nodes {
                let mut b = node_bones[ni].clone();
                // Walk up until hitting another joint in this skin (or root).
                let mut p = parent_of[ni];
                let mut skin_parent = None;
                while let Some(pi) = p {
                    if let Some(&ji) = node_to_joint.get(&pi) {
                        skin_parent = Some(ji);
                        break;
                    }
                    p = parent_of[pi];
                }
                b.parent_index = skin_parent;
                skin_bones.push(b);
            }
            rigs.push(SourceRig::new(skin_name, skin_bones)?);
        }
    }

    // Extract animations.
    let mut clips = Vec::new();
    if let Some(anims) = root.get("animations").and_then(Value::as_array) {
        for (ai, anim) in anims.iter().enumerate() {
            let clip_name = anim
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("{default_name}_clip_{ai}"));
            let samplers = anim
                .get("samplers")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid(format!("animation {ai} missing 'samplers'")))?;
            let channels = anim
                .get("channels")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid(format!("animation {ai} missing 'channels'")))?;

            let mut by_node: BTreeMap<usize, SrtTrack> = BTreeMap::new();
            let mut max_time = 0.0_f64;

            for ch in channels {
                let sampler_idx = ch
                    .get("sampler")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| invalid("animation channel missing sampler index"))?
                    as usize;
                let sampler = samplers
                    .get(sampler_idx)
                    .ok_or_else(|| invalid("animation sampler index out of range"))?;
                let target = ch
                    .get("target")
                    .ok_or_else(|| invalid("animation channel missing target"))?;
                let Some(node_idx) = target.get("node").and_then(Value::as_u64).map(|u| u as usize)
                else {
                    continue;
                };
                if node_idx >= nodes.len() {
                    return Err(invalid(format!("animation target node {node_idx} out of range")));
                }
                let path = target
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let width = match path {
                    "translation" | "scale" => 3,
                    "rotation" => 4,
                    _ => continue,
                };
                let interp = match sampler.get("interpolation").and_then(Value::as_str) {
                    Some("STEP") => Interpolation::Step,
                    Some("CUBICSPLINE") => Interpolation::CubicSpline,
                    Some("LINEAR") | None => Interpolation::Linear,
                    Some(other) => {
                        return Err(invalid(format!("unsupported glTF interpolation '{other}'")));
                    }
                };
                let in_acc = sampler
                    .get("input")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| invalid("sampler missing input accessor"))?
                    as usize;
                let out_acc = sampler
                    .get("output")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| invalid("sampler missing output accessor"))?
                    as usize;
                let times = read_f32_accessor(&root, &buffers, in_acc, 1)?;
                let vals = read_f32_accessor(&root, &buffers, out_acc, width)?;
                let expected = if interp == Interpolation::CubicSpline {
                    times.len().checked_mul(width * 3)
                } else {
                    times.len().checked_mul(width)
                };
                if expected != Some(vals.len()) {
                    return Err(invalid(format!(
                        "animation channel '{path}' output len {} mismatch for {} keyframes",
                        vals.len(),
                        times.len()
                    )));
                }
                if times.is_empty() {
                    continue;
                }
                for w in times.windows(2) {
                    if !w[0].is_finite() || !w[1].is_finite() || w[1] <= w[0] {
                        return Err(invalid("glTF animation key times must be strictly increasing finite values"));
                    }
                }
                max_time = max_time.max(*times.last().unwrap() as f64);

                let track = by_node
                    .entry(node_idx)
                    .or_insert_with(|| SrtTrack::new(node_names[node_idx].clone(), interp));
                if track.interpolation != interp {
                    // Promote to matching interpolation conservatively by overwriting only if empty.
                    if track.translations.is_empty()
                        && track.rotations.is_empty()
                        && track.scales.is_empty()
                    {
                        track.interpolation = interp;
                    } else if track.interpolation != Interpolation::Linear
                        || interp != Interpolation::Linear
                    {
                        return Err(invalid(format!(
                            "node '{}' mixes glTF interpolation modes across channels",
                            node_names[node_idx]
                        )));
                    }
                }

                match path {
                    "translation" => {
                        for (i, &t) in times.iter().enumerate() {
                            if interp == Interpolation::CubicSpline {
                                let base = i * 9;
                                let in_t = coords.convert_position(DVec3::new(
                                    vals[base] as f64,
                                    vals[base + 1] as f64,
                                    vals[base + 2] as f64,
                                ));
                                let v = coords.convert_position(DVec3::new(
                                    vals[base + 3] as f64,
                                    vals[base + 4] as f64,
                                    vals[base + 5] as f64,
                                ));
                                let out_t = coords.convert_position(DVec3::new(
                                    vals[base + 6] as f64,
                                    vals[base + 7] as f64,
                                    vals[base + 8] as f64,
                                ));
                                track.translations.push(SrtKey::cubic(
                                    t as f64,
                                    v.to_array(),
                                    in_t.to_array(),
                                    out_t.to_array(),
                                ));
                            } else {
                                let base = i * 3;
                                let v = coords.convert_position(DVec3::new(
                                    vals[base] as f64,
                                    vals[base + 1] as f64,
                                    vals[base + 2] as f64,
                                ));
                                track.translations.push(SrtKey::new(t as f64, v.to_array()));
                            }
                        }
                    }
                    "scale" => {
                        for (i, &t) in times.iter().enumerate() {
                            if interp == Interpolation::CubicSpline {
                                let base = i * 9;
                                let in_t = [vals[base] as f64, vals[base + 1] as f64, vals[base + 2] as f64];
                                let v = [vals[base + 3] as f64, vals[base + 4] as f64, vals[base + 5] as f64];
                                let out_t = [vals[base + 6] as f64, vals[base + 7] as f64, vals[base + 8] as f64];
                                track.scales.push(SrtKey::cubic(t as f64, v, in_t, out_t));
                            } else {
                                let base = i * 3;
                                let v = [vals[base] as f64, vals[base + 1] as f64, vals[base + 2] as f64];
                                track.scales.push(SrtKey::new(t as f64, v));
                            }
                        }
                    }
                    "rotation" => {
                        for (i, &t) in times.iter().enumerate() {
                            if interp == Interpolation::CubicSpline {
                                let base = i * 12;
                                let raw_q = DQuat::from_xyzw(
                                    vals[base + 4] as f64,
                                    vals[base + 5] as f64,
                                    vals[base + 6] as f64,
                                    vals[base + 7] as f64,
                                );
                                if raw_q.length_squared() < EPS_NORM * EPS_NORM {
                                    return Err(invalid("glTF rotation key has near-zero norm"));
                                }
                                let q = coords.convert_rotation(raw_q.normalize());
                                let b = coords.basis_rotation();
                                let conv_tan = |off: usize| {
                                    let tq = DQuat::from_xyzw(
                                        vals[off] as f64,
                                        vals[off + 1] as f64,
                                        vals[off + 2] as f64,
                                        vals[off + 3] as f64,
                                    );
                                    (b * tq * b.inverse()).to_array()
                                };
                                track.rotations.push(SrtKey::cubic(
                                    t as f64,
                                    q.to_array(),
                                    conv_tan(base),
                                    conv_tan(base + 8),
                                ));
                            } else {
                                let base = i * 4;
                                let raw_q = DQuat::from_xyzw(
                                    vals[base] as f64,
                                    vals[base + 1] as f64,
                                    vals[base + 2] as f64,
                                    vals[base + 3] as f64,
                                );
                                if raw_q.length_squared() < EPS_NORM * EPS_NORM {
                                    return Err(invalid("glTF rotation key has near-zero norm"));
                                }
                                let q = coords.convert_rotation(raw_q.normalize());
                                track.rotations.push(SrtKey::new(t as f64, q.to_array()));
                            }
                        }
                    }
                    _ => {}
                }
            }

            let mut tracks: Vec<SrtTrack> = by_node.into_values().collect();
            for tr in &mut tracks {
                tr.canonicalize_hemispheres();
            }
            clips.push(AnimClip::new(clip_name, max_time, tracks)?);
        }
    }

    Ok(GltfAsset {
        rigs,
        clips,
        node_rig,
    })
}

fn parse_glb_chunks(bytes: &[u8]) -> Result<(Value, Vec<u8>), MocapError> {
    if bytes.len() < 12 {
        return Err(invalid("truncated GLB header"));
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if version != 2 {
        return Err(invalid(format!("unsupported GLB version {version}, expected 2")));
    }
    let total_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    if total_len > bytes.len() || total_len < 12 {
        return Err(invalid("GLB header length exceeds file size"));
    }
    let mut offset = 12usize;
    let mut json_bytes: Option<&[u8]> = None;
    let mut bin_bytes = Vec::new();
    while offset < total_len {
        if offset + 8 > total_len {
            return Err(invalid("truncated GLB chunk header"));
        }
        let chunk_len = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        let chunk_type = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap());
        offset += 8;
        if offset + chunk_len > total_len {
            return Err(invalid("GLB chunk extends beyond declared file length"));
        }
        let slice = &bytes[offset..offset + chunk_len];
        offset += chunk_len;
        match chunk_type {
            GLB_JSON_CHUNK => json_bytes = Some(slice),
            GLB_BIN_CHUNK => bin_bytes = slice.to_vec(),
            _ => {}
        }
    }
    let json_raw = json_bytes.ok_or_else(|| invalid("GLB missing JSON chunk"))?;
    let root: Value = serde_json::from_slice(json_raw)
        .map_err(|e| invalid(format!("invalid GLB JSON chunk: {e}")))?;
    Ok((root, bin_bytes))
}

fn load_buffers(root: &Value, embedded_bin: &[u8]) -> Result<Vec<Vec<u8>>, MocapError> {
    let Some(bufs) = root.get("buffers").and_then(Value::as_array) else {
        return Ok(vec![embedded_bin.to_vec()]);
    };
    let mut out = Vec::with_capacity(bufs.len());
    for (i, b) in bufs.iter().enumerate() {
        if let Some(uri) = b.get("uri").and_then(Value::as_str) {
            if let Some(b64) = uri.split_once(";base64,").map(|(_, d)| d) {
                out.push(decode_base64(b64)?);
            } else {
                return Err(invalid(format!(
                    "glTF buffer {i} uses unsupported external URI; embed buffer or use GLB"
                )));
            }
        } else if i == 0 {
            out.push(embedded_bin.to_vec());
        } else {
            return Err(invalid(format!("glTF buffer {i} missing uri and not BIN chunk")));
        }
    }
    Ok(out)
}

fn decode_base64(s: &str) -> Result<Vec<u8>, MocapError> {
    let b: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    if b.len() % 4 != 0 {
        return Err(invalid("invalid base64 length in glTF buffer"));
    }
    let val = |x: u8| -> Result<u8, MocapError> {
        match x {
            b'A'..=b'Z' => Ok(x - b'A'),
            b'a'..=b'z' => Ok(x - b'a' + 26),
            b'0'..=b'9' => Ok(x - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(invalid("invalid base64 character in glTF buffer")),
        }
    };
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for (i, p) in b.chunks_exact(4).enumerate() {
        let last = i + 1 == b.len() / 4;
        let a = val(p[0])?;
        let c = val(p[1])?;
        out.push((a << 2) | (c >> 4));
        if p[2] == b'=' {
            if !last || p[3] != b'=' {
                return Err(invalid("invalid base64 padding in glTF buffer"));
            }
            break;
        }
        let d = val(p[2])?;
        out.push((c << 4) | (d >> 2));
        if p[3] == b'=' {
            if !last {
                return Err(invalid("invalid base64 padding in glTF buffer"));
            }
            break;
        }
        out.push((d << 6) | val(p[3])?);
    }
    Ok(out)
}

fn parse_node_trs(node: &Value, coords: CoordinateConfig) -> Result<(DVec3, DQuat, DVec3), MocapError> {
    let (t, r, s) = if let Some(mat_arr) = node.get("matrix").and_then(Value::as_array) {
        if mat_arr.len() != 16 {
            return Err(invalid("glTF node matrix must have 16 elements"));
        }
        let mut m = [0.0_f64; 16];
        for (i, v) in mat_arr.iter().enumerate() {
            let f = v
                .as_f64()
                .ok_or_else(|| invalid("glTF node matrix entry must be number"))?;
            if !f.is_finite() {
                return Err(invalid("glTF node matrix contains non-finite value"));
            }
            m[i] = f;
        }
        let dm = DMat4::from_cols_array(&m);
        let (s, r, t) = dm.to_scale_rotation_translation();
        (t, r.normalize(), s)
    } else {
        let t = parse_opt_vec3(node.get("translation"), DVec3::ZERO)?;
        let r = parse_opt_quat(node.get("rotation"))?;
        let s = parse_opt_vec3(node.get("scale"), DVec3::ONE)?;
        (t, r, s)
    };
    Ok((coords.convert_position(t), coords.convert_rotation(r), s))
}

fn parse_opt_vec3(v: Option<&Value>, default: DVec3) -> Result<DVec3, MocapError> {
    let Some(arr) = v.and_then(Value::as_array) else {
        return Ok(default);
    };
    if arr.len() != 3 {
        return Err(invalid("glTF vec3 must have 3 elements"));
    }
    let out = DVec3::new(
        arr[0].as_f64().ok_or_else(|| invalid("glTF vec3 element not number"))?,
        arr[1].as_f64().ok_or_else(|| invalid("glTF vec3 element not number"))?,
        arr[2].as_f64().ok_or_else(|| invalid("glTF vec3 element not number"))?,
    );
    if !out.is_finite() {
        return Err(invalid("glTF vec3 contains non-finite value"));
    }
    Ok(out)
}

fn parse_opt_quat(v: Option<&Value>) -> Result<DQuat, MocapError> {
    let Some(arr) = v.and_then(Value::as_array) else {
        return Ok(DQuat::IDENTITY);
    };
    if arr.len() != 4 {
        return Err(invalid("glTF rotation must have 4 elements"));
    }
    let q = DQuat::from_xyzw(
        arr[0].as_f64().ok_or_else(|| invalid("glTF quat element not number"))?,
        arr[1].as_f64().ok_or_else(|| invalid("glTF quat element not number"))?,
        arr[2].as_f64().ok_or_else(|| invalid("glTF quat element not number"))?,
        arr[3].as_f64().ok_or_else(|| invalid("glTF quat element not number"))?,
    );
    if !q.is_finite() || q.length_squared() < EPS_NORM * EPS_NORM {
        return Err(invalid("glTF rotation is invalid or near zero"));
    }
    Ok(q.normalize())
}

fn read_f32_accessor(
    root: &Value,
    buffers: &[Vec<u8>],
    accessor_idx: usize,
    expected_width: usize,
) -> Result<Vec<f32>, MocapError> {
    let acc = root
        .get("accessors")
        .and_then(Value::as_array)
        .and_then(|a| a.get(accessor_idx))
        .ok_or_else(|| invalid(format!("accessor {accessor_idx} out of range")))?;
    let comp_type = acc.get("componentType").and_then(Value::as_u64).unwrap_or(0);
    if comp_type != 5126 {
        return Err(invalid(format!(
            "accessor {accessor_idx} has componentType {comp_type}, expected FLOAT (5126)"
        )));
    }
    let width = match acc.get("type").and_then(Value::as_str) {
        Some("SCALAR") => 1,
        Some("VEC2") => 2,
        Some("VEC3") => 3,
        Some("VEC4") => 4,
        Some("MAT4") => 16,
        other => {
            return Err(invalid(format!(
                "accessor {accessor_idx} has unsupported type {other:?}"
            )));
        }
    };
    if width != expected_width {
        return Err(invalid(format!(
            "accessor {accessor_idx} width {width} != expected {expected_width}"
        )));
    }
    let count = acc
        .get("count")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid("accessor missing count"))? as usize;
    if count > MAX_ACCESSOR_COUNT {
        return Err(invalid(format!("accessor count {count} exceeds limit")));
    }
    let bv_idx = acc
        .get("bufferView")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid("accessor missing bufferView"))? as usize;
    let bv = root
        .get("bufferViews")
        .and_then(Value::as_array)
        .and_then(|a| a.get(bv_idx))
        .ok_or_else(|| invalid(format!("bufferView {bv_idx} out of range")))?;
    let buf_idx = bv.get("buffer").and_then(Value::as_u64).unwrap_or(0) as usize;
    let buf = buffers
        .get(buf_idx)
        .ok_or_else(|| invalid(format!("buffer {buf_idx} out of range")))?;
    let bv_off = bv.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let bv_len = bv
        .get("byteLength")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid("bufferView missing byteLength"))? as usize;
    let acc_off = acc.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let elem_bytes = width * 4;
    let stride = bv
        .get("byteStride")
        .and_then(Value::as_u64)
        .map(|u| u as usize)
        .unwrap_or(elem_bytes);
    if stride < elem_bytes {
        return Err(invalid("bufferView byteStride smaller than element size"));
    }
    if bv_off.checked_add(bv_len).is_none_or(|e| e > buf.len()) {
        return Err(invalid("bufferView exceeds buffer bounds"));
    }
    let base = bv_off + acc_off;
    let mut out = Vec::with_capacity(count * width);
    for i in 0..count {
        let start = base + i * stride;
        let end = start + elem_bytes;
        if end > bv_off + bv_len {
            return Err(invalid("accessor exceeds bufferView bounds"));
        }
        for c in 0..width {
            let o = start + c * 4;
            let f = f32::from_le_bytes(buf[o..o + 4].try_into().unwrap());
            if !f.is_finite() {
                return Err(invalid(format!("accessor {accessor_idx} contains non-finite float")));
            }
            out.push(f);
        }
    }
    Ok(out)
}
