//! Small, defensive reader for the geometry needed by bore inspection.
//!
//! Only GLB 2.0 files with an embedded buffer are read. Geometry is expanded
//! to world-space millimetre triangles so callers do not need to reproduce
//! glTF node traversal or primitive topology rules.

use crate::Part;
use glam::{DMat4, DQuat, DVec3};
use serde_json::Value;

const GLB_MAGIC: u32 = 0x4654_6c67;
const GLB_VERSION: u32 = 2;
const JSON_CHUNK: u32 = 0x4e4f_534a;
const BIN_CHUNK: u32 = 0x004e_4942;

// These limits keep a malformed or unexpectedly large file from turning the
// geometry expansion into unbounded allocations.
pub const MAX_FILE_BYTES: usize = 512 * 1024 * 1024;
const MAX_JSON_BYTES: usize = 64 * 1024 * 1024;
const MAX_NODES: usize = 100_000;
const MAX_VERTICES_PER_ACCESSOR: usize = 1_000_000;
const MAX_INDICES_PER_PRIMITIVE: usize = 3_000_000;
const MAX_PARTS: usize = 50_000;
const MAX_TRIANGLES: usize = 1_000_000;

/// Load active-scene triangle geometry from a self-contained GLB.
///
/// Each mesh-bearing node becomes one part. Positions are transformed by the
/// full node hierarchy and converted from glTF metres to millimetres.
pub fn load(bytes: &[u8]) -> Result<Vec<Part>, String> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!(
            "GLB is too large ({} bytes, limit is {MAX_FILE_BYTES})",
            bytes.len()
        ));
    }

    let (root, binary) = parse_glb(bytes)?;
    if !root.is_object() {
        return Err("GLB JSON root is not an object".into());
    }
    let asset = root
        .get("asset")
        .and_then(Value::as_object)
        .ok_or("GLB JSON is missing its asset object")?;
    if asset.get("version").and_then(Value::as_str) != Some("2.0") {
        return Err("GLB asset version is not 2.0".into());
    }
    let nodes = array(&root, "nodes")?;
    if nodes.len() > MAX_NODES {
        return Err(format!("GLB has too many nodes ({})", nodes.len()));
    }

    let scenes = array(&root, "scenes")?;
    let scene_index = match optional_index(&root, "scene", "default scene")? {
        Some(index) => index,
        None if scenes.len() == 1 => 0,
        None if scenes.is_empty() => {
            return Err("GLB has no scene to inspect".into());
        }
        None => {
            return Err("GLB has multiple scenes but no default; set the glTF scene index".into());
        }
    };
    let scene = scenes
        .get(scene_index)
        .ok_or_else(|| format!("default scene index {scene_index} is out of range"))?;
    if !scene.is_object() {
        return Err(format!("scene {scene_index} is not an object"));
    }
    let roots = array(scene, "nodes")?;

    let buffers = array(&root, "buffers")?;
    let buffer_length = match buffers {
        [] => 0,
        [buffer] => {
            if buffer.get("uri").is_some() {
                return Err("external or data-URI buffers are not supported".into());
            }
            usize_field(buffer, "byteLength", "buffer[0]")?
        }
        _ => return Err("multiple GLB buffers are not supported".into()),
    };
    if buffer_length > binary.len() {
        return Err(format!(
            "embedded BIN chunk is too short ({} bytes, buffer declares {buffer_length})",
            binary.len()
        ));
    }
    if binary.len().saturating_sub(buffer_length) > 3 {
        return Err("embedded BIN chunk has more than three padding bytes".into());
    }
    let binary = &binary[..buffer_length];

    let quantization_used = array(&root, "extensionsUsed")?
        .iter()
        .any(|extension| extension.as_str() == Some("KHR_mesh_quantization"))
        || array(&root, "extensionsRequired")?
            .iter()
            .any(|extension| extension.as_str() == Some("KHR_mesh_quantization"));
    for extension in array(&root, "extensionsRequired")? {
        let name = extension
            .as_str()
            .ok_or("extensionsRequired contains a non-string value")?;
        if !required_extension_is_readable(name) {
            return Err(format!(
                "required glTF extension '{name}' is not supported by the geometry reader"
            ));
        }
    }

    let meshes = array(&root, "meshes")?;
    let mut seen = vec![false; nodes.len()];
    let mut stack = Vec::new();
    for root_node in roots.iter().rev() {
        stack.push((
            index_value(root_node, "scene node")?,
            DMat4::IDENTITY,
            1usize,
        ));
    }

    let source = Source {
        root: &root,
        binary,
        quantization_used,
    };
    let mut parts = Vec::new();
    let mut triangle_total = 0usize;
    let mut primitive_total = 0usize;
    while let Some((node_index, parent_transform, depth)) = stack.pop() {
        if node_index >= nodes.len() {
            return Err(format!("scene node index {node_index} is out of range"));
        }
        if depth > MAX_NODES {
            return Err("node hierarchy is too deep".into());
        }
        if seen[node_index] {
            return Err(format!(
                "node {node_index} occurs more than once in the active scene"
            ));
        }
        seen[node_index] = true;

        let node = &nodes[node_index];
        if node.get("skin").is_some() {
            return Err(format!(
                "node {node_index} is skinned and cannot be measured statically"
            ));
        }
        reject_gpu_instances(node, node_index)?;
        reject_weights(node, "node", node_index)?;

        let local = node_transform(node, node_index)?;
        let world = parent_transform * local;
        if !matrix_is_finite(world) {
            return Err(format!(
                "node {node_index} has a non-finite world transform"
            ));
        }

        if let Some(mesh_index) = optional_index(node, "mesh", &format!("node {node_index}"))? {
            let mesh = meshes
                .get(mesh_index)
                .ok_or_else(|| format!("node {node_index} references missing mesh {mesh_index}"))?;
            reject_weights(mesh, "mesh", mesh_index)?;
            if parts.len() >= MAX_PARTS {
                return Err(format!(
                    "GLB has more than {MAX_PARTS} mesh nodes in its active scene"
                ));
            }

            let mut part = Part {
                name: node_name(node, mesh, node_index)?,
                triangles: Vec::new(),
            };
            for (primitive_index, primitive) in array(mesh, "primitives")?.iter().enumerate() {
                primitive_total = primitive_total.saturating_add(1);
                if primitive_total > MAX_PARTS * 8 {
                    return Err("GLB has too many active mesh primitives".into());
                }
                load_primitive(
                    &source,
                    primitive,
                    mesh_index,
                    primitive_index,
                    world,
                    &mut part,
                    &mut triangle_total,
                )?;
            }
            parts.push(part);
        }

        for child in array(node, "children")?.iter().rev() {
            stack.push((index_value(child, "node child")?, world, depth + 1));
        }
        if stack.len() > MAX_NODES {
            return Err("active scene has too many queued node references".into());
        }
    }
    Ok(parts)
}

fn parse_glb(bytes: &[u8]) -> Result<(Value, &[u8]), String> {
    if bytes.len() < 12 {
        return Err("GLB header is shorter than 12 bytes".into());
    }
    let magic = u32_at(bytes, 0)?;
    let version = u32_at(bytes, 4)?;
    let declared_length = usize::try_from(u32_at(bytes, 8)?)
        .map_err(|_| "GLB declared length does not fit this platform")?;
    if magic != GLB_MAGIC {
        return Err("input is not a GLB file".into());
    }
    if version != GLB_VERSION {
        return Err(format!("unsupported GLB version {version}, expected 2"));
    }
    if declared_length != bytes.len() {
        return Err(format!(
            "GLB length mismatch (header says {declared_length}, file has {} bytes)",
            bytes.len()
        ));
    }

    let mut offset = 12usize;
    let mut chunk_index = 0usize;
    let mut json = None;
    let mut binary = None;
    while offset < bytes.len() {
        let header_end = offset
            .checked_add(8)
            .ok_or("GLB chunk header offset overflow")?;
        if header_end > bytes.len() {
            return Err("GLB ends inside a chunk header".into());
        }
        let chunk_length = usize::try_from(u32_at(bytes, offset)?)
            .map_err(|_| "GLB chunk length does not fit this platform")?;
        let chunk_type = u32_at(bytes, offset + 4)?;
        if chunk_length % 4 != 0 {
            return Err("GLB chunk length is not four-byte aligned".into());
        }
        let chunk_end = header_end
            .checked_add(chunk_length)
            .ok_or("GLB chunk length overflow")?;
        if chunk_end > bytes.len() {
            return Err("GLB ends inside chunk data".into());
        }
        let payload = &bytes[header_end..chunk_end];
        if chunk_index == 0 && chunk_type != JSON_CHUNK {
            return Err("the first GLB chunk is not JSON".into());
        }
        match chunk_type {
            JSON_CHUNK => {
                if json.is_some() {
                    return Err("GLB contains more than one JSON chunk".into());
                }
                if payload.len() > MAX_JSON_BYTES {
                    return Err("GLB JSON chunk is too large".into());
                }
                let parsed = serde_json::from_slice(payload)
                    .map_err(|error| format!("invalid GLB JSON: {error}"))?;
                json = Some(parsed);
            }
            BIN_CHUNK => {
                if binary.is_some() {
                    return Err("GLB contains more than one BIN chunk".into());
                }
                if chunk_index != 1 {
                    return Err("GLB BIN chunk does not immediately follow JSON".into());
                }
                binary = Some(payload);
            }
            _ => {}
        }
        offset = chunk_end;
        chunk_index += 1;
    }
    let json = json.ok_or("GLB has no JSON chunk")?;
    Ok((json, binary.unwrap_or(&[])))
}

struct Source<'a> {
    root: &'a Value,
    binary: &'a [u8],
    quantization_used: bool,
}

fn load_primitive(
    source: &Source<'_>,
    primitive: &Value,
    mesh_index: usize,
    primitive_index: usize,
    world: DMat4,
    part: &mut Part,
    triangle_total: &mut usize,
) -> Result<(), String> {
    let Source {
        root,
        binary,
        quantization_used,
    } = *source;
    let context = format!("mesh {mesh_index} primitive {primitive_index}");
    let mode = match primitive.get("mode") {
        None => 4,
        Some(value) => u32::try_from(index_value(value, &format!("{context} mode"))?)
            .map_err(|_| format!("{context} has an invalid primitive mode"))?,
    };
    if mode <= 3 {
        // Points and line primitives do not contribute surfaces for bore tests.
        return Ok(());
    }
    if !(4..=6).contains(&mode) {
        return Err(format!("{context} uses unsupported primitive mode {mode}"));
    }
    reject_primitive_extensions(primitive, &context)?;
    reject_targets(primitive, &context)?;

    let attributes = object_field(primitive, "attributes", &context)?;
    let position_index = attributes
        .get("POSITION")
        .ok_or_else(|| format!("{context} has no POSITION attribute"))
        .and_then(|value| index_value(value, &format!("{context} POSITION accessor")))?;
    let accessors = array(root, "accessors")?;
    let position_accessor = accessors.get(position_index).ok_or_else(|| {
        format!("{context} references missing POSITION accessor {position_index}")
    })?;
    let positions = read_positions(root, binary, position_accessor, quantization_used, &context)?;

    let indices = match primitive.get("indices") {
        None => None,
        Some(value) => {
            let accessor_index = index_value(value, &format!("{context} indices accessor"))?;
            let accessor = accessors.get(accessor_index).ok_or_else(|| {
                format!("{context} references missing index accessor {accessor_index}")
            })?;
            Some(read_indices(
                root,
                binary,
                accessor,
                positions.len(),
                &context,
            )?)
        }
    };
    let index_count = indices.as_ref().map_or(positions.len(), Vec::len);
    let triangle_count = match mode {
        4 => {
            if index_count % 3 != 0 {
                return Err(format!(
                    "{context} has {index_count} triangle-list indices, which is not divisible by 3"
                ));
            }
            index_count / 3
        }
        5 | 6 => index_count.saturating_sub(2),
        _ => 0,
    };
    let new_total = triangle_total
        .checked_add(triangle_count)
        .ok_or("triangle count overflow")?;
    if new_total > MAX_TRIANGLES {
        return Err(format!(
            "active scene exceeds the {MAX_TRIANGLES}-triangle output limit"
        ));
    }
    *triangle_total = new_total;

    let determinant = world.determinant();
    if !determinant.is_finite() {
        return Err(format!("{context} has an unbounded world transform"));
    }
    let mut vertices = positions;
    for p in &mut vertices {
        *p = world.transform_point3(*p) * 1000.;
        if !p.is_finite() || p.abs().max_element() > 1e10 {
            return Err(format!(
                "{context} has a non-finite or excessive world position"
            ));
        }
    }
    // read_indices already checked every index against this position array.
    let vertex = |i: usize| vertices[indices.as_ref().map_or(i, |v| v[i] as usize)];
    part.triangles.reserve(triangle_count);
    for i in 0..triangle_count {
        let offsets = match mode {
            4 => [3 * i, 3 * i + 1, 3 * i + 2],
            5 if i % 2 == 1 => [i + 1, i, i + 2],
            5 => [i, i + 1, i + 2],
            _ => [0, i + 1, i + 2],
        };
        let mut tri = offsets.map(vertex);
        if determinant < 0. {
            tri.swap(1, 2);
        }
        part.triangles.push(tri);
    }
    Ok(())
}

fn read_positions(
    root: &Value,
    binary: &[u8],
    accessor: &Value,
    quantization_used: bool,
    context: &str,
) -> Result<Vec<DVec3>, String> {
    if accessor.get("sparse").is_some_and(|value| !value.is_null()) {
        return Err(format!("{context} uses a sparse POSITION accessor"));
    }
    if string_field(accessor, "type", context)? != "VEC3" {
        return Err(format!("{context} POSITION accessor is not VEC3"));
    }
    let component_type = usize_field(accessor, "componentType", context)?;
    let count = usize_field(accessor, "count", context)?;
    if count > MAX_VERTICES_PER_ACCESSOR {
        return Err(format!(
            "{context} has too many POSITION values ({count}, limit is {MAX_VERTICES_PER_ACCESSOR})"
        ));
    }
    let normalized = bool_field(accessor, "normalized", false, context)?;
    if component_type == 5126 {
        if normalized {
            return Err(format!(
                "{context} marks floating-point positions normalized"
            ));
        }
    } else if !matches!(component_type, 5120..=5123) || !quantization_used {
        return Err(format!(
            "{context} uses integer positions without supported KHR_mesh_quantization"
        ));
    }
    let component_size = component_size(component_type)?;

    let Some(view_index) = optional_index(accessor, "bufferView", context)? else {
        if count == 0 || accessor.get("sparse").is_none() {
            return Ok(vec![DVec3::ZERO; count]);
        }
        return Err(format!(
            "{context} has an unsupported sparse POSITION accessor"
        ));
    };
    let view = array(root, "bufferViews")?
        .get(view_index)
        .ok_or_else(|| format!("{context} references missing bufferView {view_index}"))?;
    reject_meshopt(view, context)?;
    let (data, offset, stride) = accessor_bytes(
        view,
        accessor,
        binary,
        component_size,
        count,
        false,
        context,
    )?;
    let mut positions = Vec::with_capacity(count);
    for item in 0..count {
        let start = offset + item * stride;
        let x = read_component(data, start, component_type, normalized)?;
        let y = read_component(data, start + component_size, component_type, normalized)?;
        let z = read_component(data, start + component_size * 2, component_type, normalized)?;
        let position = DVec3::new(x, y, z);
        if !position.is_finite() {
            return Err(format!("{context} contains a non-finite POSITION value"));
        }
        positions.push(position);
    }
    Ok(positions)
}

fn read_indices(
    root: &Value,
    binary: &[u8],
    accessor: &Value,
    vertex_count: usize,
    context: &str,
) -> Result<Vec<u32>, String> {
    if accessor.get("sparse").is_some_and(|value| !value.is_null()) {
        return Err(format!("{context} uses a sparse index accessor"));
    }
    if string_field(accessor, "type", context)? != "SCALAR" {
        return Err(format!("{context} index accessor is not SCALAR"));
    }
    let component_type = usize_field(accessor, "componentType", context)?;
    if !matches!(component_type, 5121 | 5123 | 5125) {
        return Err(format!("{context} has an unsupported index component type"));
    }
    if bool_field(accessor, "normalized", false, context)? {
        return Err(format!("{context} marks indices normalized"));
    }
    let count = usize_field(accessor, "count", context)?;
    if count > MAX_INDICES_PER_PRIMITIVE {
        return Err(format!("{context} has too many indices ({count})"));
    }
    let view_index = optional_index(accessor, "bufferView", context)?
        .ok_or_else(|| format!("{context} index accessor has no bufferView"))?;
    let view = array(root, "bufferViews")?
        .get(view_index)
        .ok_or_else(|| format!("{context} references missing index bufferView {view_index}"))?;
    reject_meshopt(view, context)?;
    let element_size = component_size(component_type)?;
    let (data, offset, stride) =
        accessor_bytes(view, accessor, binary, element_size, count, true, context)?;
    let mut indices = Vec::with_capacity(count);
    for item in 0..count {
        let start = offset + item * stride;
        let index = match component_type {
            5121 => u32::from(data[start]),
            5123 => u32::from(read_u16(data, start)?),
            5125 => read_u32(data, start)?,
            _ => return Err(format!("{context} has an unsupported index component type")),
        };
        if index as u64 >= vertex_count as u64 {
            return Err(format!(
                "{context} has index {index}, outside {vertex_count} POSITION values"
            ));
        }
        indices.push(index);
    }
    Ok(indices)
}

fn accessor_bytes<'a>(
    view: &Value,
    accessor: &Value,
    binary: &'a [u8],
    component_size: usize,
    count: usize,
    is_index: bool,
    context: &str,
) -> Result<(&'a [u8], usize, usize), String> {
    let element_size = if is_index {
        component_size
    } else {
        3 * component_size
    };
    let buffer_index = usize_field(view, "buffer", context)?;
    if buffer_index != 0 {
        return Err(format!(
            "{context} references unsupported buffer {buffer_index}"
        ));
    }
    let view_offset = optional_usize_field(view, "byteOffset", 0, context)?;
    let view_length = usize_field(view, "byteLength", context)?;
    let accessor_offset = optional_usize_field(accessor, "byteOffset", 0, context)?;
    let stride = optional_usize_field(view, "byteStride", element_size, context)?;
    if is_index && view.get("byteStride").is_some() {
        return Err(format!("{context} index bufferView uses byteStride"));
    }
    if stride < element_size {
        return Err(format!(
            "{context} bufferView stride is smaller than an element"
        ));
    }
    if view.get("byteStride").is_some() && (!(4..=252).contains(&stride) || stride % 4 != 0) {
        return Err(format!("{context} has an invalid glTF byteStride {stride}"));
    }
    let absolute_start = view_offset
        .checked_add(accessor_offset)
        .ok_or_else(|| format!("{context} accessor offset overflow"))?;
    if absolute_start % component_size != 0 {
        return Err(format!("{context} accessor is not component-aligned"));
    }
    let used_length = if count == 0 {
        accessor_offset
    } else {
        accessor_offset
            .checked_add(
                (count - 1)
                    .checked_mul(stride)
                    .ok_or_else(|| format!("{context} accessor size overflow"))?,
            )
            .and_then(|offset| offset.checked_add(element_size))
            .ok_or_else(|| format!("{context} accessor size overflow"))?
    };
    if used_length > view_length {
        return Err(format!("{context} accessor extends past its bufferView"));
    }
    let absolute_end = view_offset
        .checked_add(view_length)
        .ok_or_else(|| format!("{context} bufferView size overflow"))?;
    if absolute_end > binary.len() {
        return Err(format!("{context} bufferView extends past the BIN chunk"));
    }
    let element_end = absolute_start
        .checked_add(used_length.saturating_sub(accessor_offset))
        .ok_or_else(|| format!("{context} accessor end overflow"))?;
    if element_end > absolute_end {
        return Err(format!("{context} accessor extends past its bufferView"));
    }
    Ok((binary, absolute_start, stride))
}

fn read_component(
    data: &[u8],
    offset: usize,
    component_type: usize,
    normalized: bool,
) -> Result<f64, String> {
    let value = match component_type {
        5120 => {
            let value = i8::from_le_bytes([*data.get(offset).ok_or("short POSITION data")?]);
            if normalized {
                (f64::from(value) / f64::from(i8::MAX)).max(-1.0)
            } else {
                f64::from(value)
            }
        }
        5121 => {
            let value = *data.get(offset).ok_or("short POSITION data")?;
            if normalized {
                f64::from(value) / f64::from(u8::MAX)
            } else {
                f64::from(value)
            }
        }
        5122 => {
            let value = i16::from_le_bytes([
                *data.get(offset).ok_or("short POSITION data")?,
                *data.get(offset + 1).ok_or("short POSITION data")?,
            ]);
            if normalized {
                (f64::from(value) / f64::from(i16::MAX)).max(-1.0)
            } else {
                f64::from(value)
            }
        }
        5123 => {
            let value = read_u16(data, offset)?;
            if normalized {
                f64::from(value) / f64::from(u16::MAX)
            } else {
                f64::from(value)
            }
        }
        5126 => {
            let value = f32::from_le_bytes([
                *data.get(offset).ok_or("short POSITION data")?,
                *data.get(offset + 1).ok_or("short POSITION data")?,
                *data.get(offset + 2).ok_or("short POSITION data")?,
                *data.get(offset + 3).ok_or("short POSITION data")?,
            ]);
            f64::from(value)
        }
        _ => {
            return Err(format!(
                "unsupported POSITION component type {component_type}"
            ))
        }
    };
    if value.is_finite() {
        Ok(value)
    } else {
        Err("POSITION contains a non-finite value".into())
    }
}

fn component_size(component_type: usize) -> Result<usize, String> {
    match component_type {
        5120 | 5121 => Ok(1),
        5122 | 5123 => Ok(2),
        5125 | 5126 => Ok(4),
        _ => Err(format!(
            "unsupported accessor component type {component_type}"
        )),
    }
}

fn node_transform(node: &Value, node_index: usize) -> Result<DMat4, String> {
    let context = format!("node {node_index}");
    let has_matrix = node.get("matrix").is_some();
    let has_trs = ["translation", "rotation", "scale"]
        .iter()
        .any(|key| node.get(*key).is_some());
    if has_matrix && has_trs {
        return Err(format!("{context} contains both matrix and TRS transforms"));
    }
    let matrix = if has_matrix {
        let values = number_array(node.get("matrix"), 16, &context, "matrix")?;
        let mut columns = [0.0; 16];
        columns.copy_from_slice(&values);
        if columns[3] != 0.0 || columns[7] != 0.0 || columns[11] != 0.0 || columns[15] != 1.0 {
            return Err(format!("{context} matrix is not affine"));
        }
        DMat4::from_cols_array(&columns)
    } else {
        let translation = optional_number_array(node, "translation", 3, &context, [0.0; 3])?;
        let rotation = optional_number_array(node, "rotation", 4, &context, [0.0, 0.0, 0.0, 1.0])?;
        let scale = optional_number_array(node, "scale", 3, &context, [1.0; 3])?;
        let rotation = DQuat::from_xyzw(rotation[0], rotation[1], rotation[2], rotation[3]);
        if !rotation.is_finite() || rotation.length_squared() <= f64::EPSILON {
            return Err(format!("{context} has an invalid rotation quaternion"));
        }
        DMat4::from_scale_rotation_translation(
            DVec3::from_array(scale),
            rotation.normalize(),
            DVec3::from_array(translation),
        )
    };
    if !matrix_is_finite(matrix) {
        return Err(format!("{context} has a non-finite transform"));
    }
    Ok(matrix)
}

fn matrix_is_finite(matrix: DMat4) -> bool {
    matrix.to_cols_array().iter().all(|value| value.is_finite())
}

fn node_name(node: &Value, mesh: &Value, node_index: usize) -> Result<String, String> {
    if let Some(name) = optional_string(node, "name", &format!("node {node_index}"))? {
        if !name.is_empty() {
            return Ok(name.to_owned());
        }
    }
    if let Some(name) = optional_string(mesh, "name", "mesh")? {
        if !name.is_empty() {
            return Ok(name.to_owned());
        }
    }
    Ok(format!("node_{node_index}"))
}

fn reject_gpu_instances(node: &Value, node_index: usize) -> Result<(), String> {
    if has_extension(node, "EXT_mesh_gpu_instancing")? {
        return Err(format!(
            "node {node_index} uses EXT_mesh_gpu_instancing, which is not supported"
        ));
    }
    Ok(())
}

fn required_extension_is_readable(name: &str) -> bool {
    name == "KHR_mesh_quantization"
        || name == "KHR_lights_punctual"
        || name.starts_with("KHR_materials_")
        || name.starts_with("KHR_texture_")
        || name.starts_with("EXT_texture_")
}

fn reject_primitive_extensions(primitive: &Value, context: &str) -> Result<(), String> {
    if has_extension(primitive, "KHR_draco_mesh_compression")? {
        return Err(format!("{context} uses unsupported Draco compression"));
    }
    if has_extension(primitive, "EXT_meshopt_compression")? {
        return Err(format!("{context} uses unsupported meshopt compression"));
    }
    Ok(())
}

fn reject_meshopt(view: &Value, context: &str) -> Result<(), String> {
    if has_extension(view, "EXT_meshopt_compression")? {
        return Err(format!(
            "{context} uses unsupported meshopt-compressed data"
        ));
    }
    Ok(())
}

fn reject_targets(primitive: &Value, context: &str) -> Result<(), String> {
    if let Some(targets) = primitive.get("targets") {
        match targets {
            Value::Array(values) if !values.is_empty() => {
                return Err(format!(
                    "{context} has morph targets that are not evaluated"
                ));
            }
            Value::Array(_) | Value::Null => {}
            _ => return Err(format!("{context} has malformed morph targets")),
        }
    }
    Ok(())
}

fn reject_weights(owner: &Value, kind: &str, index: usize) -> Result<(), String> {
    if let Some(weights) = owner.get("weights") {
        match weights {
            Value::Array(values) if !values.is_empty() => {
                return Err(format!(
                    "{kind} {index} has morph weights that are not evaluated"
                ));
            }
            Value::Array(_) | Value::Null => {}
            _ => return Err(format!("{kind} {index} has malformed morph weights")),
        }
    }
    Ok(())
}

fn has_extension(value: &Value, name: &str) -> Result<bool, String> {
    let Some(extensions) = value.get("extensions") else {
        return Ok(false);
    };
    let extensions = extensions
        .as_object()
        .ok_or("glTF extensions field is not an object")?;
    Ok(extensions.contains_key(name))
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let end = offset.checked_add(4).ok_or("integer offset overflow")?;
    let raw = bytes
        .get(offset..end)
        .ok_or("GLB integer field is truncated")?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, String> {
    let a = *bytes.get(offset).ok_or("short accessor data")?;
    let b = *bytes
        .get(offset.checked_add(1).ok_or("accessor offset overflow")?)
        .ok_or("short accessor data")?;
    Ok(u16::from_le_bytes([a, b]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let end = offset.checked_add(4).ok_or("accessor offset overflow")?;
    let raw = bytes.get(offset..end).ok_or("short accessor data")?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match value.get(key) {
        None => Ok(&[]),
        Some(Value::Array(values)) => Ok(values),
        Some(_) => Err(format!("glTF field '{key}' is not an array")),
    }
}

fn object_field<'a>(
    value: &'a Value,
    key: &str,
    context: &str,
) -> Result<&'a serde_json::Map<String, Value>, String> {
    value
        .get(key)
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{context} has no valid {key} object"))
}

fn index_value(value: &Value, context: &str) -> Result<usize, String> {
    let index = value
        .as_u64()
        .ok_or_else(|| format!("{context} is not a nonnegative integer"))?;
    usize::try_from(index).map_err(|_| format!("{context} is too large"))
}

fn optional_index(value: &Value, key: &str, context: &str) -> Result<Option<usize>, String> {
    match value.get(key) {
        None => Ok(None),
        Some(value) => index_value(value, &format!("{context} {key}")).map(Some),
    }
}

fn usize_field(value: &Value, key: &str, context: &str) -> Result<usize, String> {
    optional_index(value, key, context)?.ok_or_else(|| format!("{context} is missing {key}"))
}

fn optional_usize_field(
    value: &Value,
    key: &str,
    default: usize,
    context: &str,
) -> Result<usize, String> {
    match value.get(key) {
        None => Ok(default),
        Some(value) => index_value(value, &format!("{context} {key}")),
    }
}

fn string_field<'a>(value: &'a Value, key: &str, context: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{context} is missing string field {key}"))
}

fn optional_string<'a>(
    value: &'a Value,
    key: &str,
    context: &str,
) -> Result<Option<&'a str>, String> {
    match value.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| format!("{context} {key} is not a string")),
    }
}

fn bool_field(value: &Value, key: &str, default: bool, context: &str) -> Result<bool, String> {
    match value.get(key) {
        None => Ok(default),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| format!("{context} {key} is not a boolean")),
    }
}

fn number_array(
    value: Option<&Value>,
    expected: usize,
    context: &str,
    field: &str,
) -> Result<Vec<f64>, String> {
    let values = value
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{context} {field} is not an array"))?;
    if values.len() != expected {
        return Err(format!(
            "{context} {field} has {} values, expected {expected}",
            values.len()
        ));
    }
    values
        .iter()
        .map(|value| {
            let number = value
                .as_f64()
                .ok_or_else(|| format!("{context} {field} contains a non-number"))?;
            if number.is_finite() {
                Ok(number)
            } else {
                Err(format!("{context} {field} contains a non-finite value"))
            }
        })
        .collect()
}

fn optional_number_array<const N: usize>(
    value: &Value,
    key: &str,
    expected: usize,
    context: &str,
    default: [f64; N],
) -> Result<[f64; N], String> {
    if expected != N {
        return Err("internal transform array size mismatch".into());
    }
    let Some(value) = value.get(key) else {
        return Ok(default);
    };
    let values = number_array(Some(value), expected, context, key)?;
    let mut result = default;
    result.copy_from_slice(&values);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn glb(mut root: Value, mut binary: Vec<u8>) -> Vec<u8> {
        if root.get("asset").is_none() {
            root["asset"] = json!({"version": "2.0"});
        }
        if let Some(buffers) = root.get_mut("buffers").and_then(Value::as_array_mut) {
            if let Some(buffer) = buffers.first_mut() {
                buffer["byteLength"] = json!(binary.len());
            }
        }
        let mut json = serde_json::to_vec(&root).expect("test JSON serializes");
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        while !binary.len().is_multiple_of(4) {
            binary.push(0);
        }
        let total = 12 + 8 + json.len() + 8 + binary.len();
        let mut bytes = Vec::with_capacity(total);
        bytes.extend_from_slice(&GLB_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&GLB_VERSION.to_le_bytes());
        bytes.extend_from_slice(&(total as u32).to_le_bytes());
        bytes.extend_from_slice(&(json.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&JSON_CHUNK.to_le_bytes());
        bytes.extend_from_slice(&json);
        bytes.extend_from_slice(&(binary.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&BIN_CHUNK.to_le_bytes());
        bytes.extend_from_slice(&binary);
        bytes
    }

    fn push_f32s(output: &mut Vec<u8>, values: &[f32]) {
        for value in values {
            output.extend_from_slice(&value.to_le_bytes());
        }
    }

    fn fixture_two_primitives() -> (Value, Vec<u8>) {
        let mut binary = Vec::new();
        push_f32s(&mut binary, &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        let positions_bytes = binary.len();
        push_f32s(&mut binary, &[0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0]);
        let second_positions_offset = positions_bytes;
        binary.extend_from_slice(&[0, 0, 1, 0, 2, 0]);
        let indices_offset = second_positions_offset + 36;
        let root = json!({
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{
                "name": "mount",
                "matrix": [1.0,0.0,0.0,0.0, 0.0,1.0,0.0,0.0, 0.0,0.0,1.0,0.0, 0.01,0.0,0.0,1.0],
                "children": [1]
            }, {
                "name": "bore-wall",
                "mesh": 0,
                "translation": [0.0,0.02,0.03],
                "scale": [-1.0,2.0,1.0]
            }],
            "meshes": [{"primitives": [
                {"attributes": {"POSITION": 0}},
                {"attributes": {"POSITION": 1}, "indices": 2}
            ]}],
            "buffers": [{"byteLength": binary.len()}],
            "bufferViews": [
                {"buffer": 0, "byteOffset": 0, "byteLength": 36},
                {"buffer": 0, "byteOffset": second_positions_offset, "byteLength": 36},
                {"buffer": 0, "byteOffset": indices_offset, "byteLength": 6}
            ],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"},
                {"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3"},
                {"bufferView": 2, "componentType": 5123, "count": 3, "type": "SCALAR"}
            ]
        });
        (root, binary)
    }

    #[test]
    fn expands_all_primitives_with_world_transforms_and_mirror_winding() {
        let (root, binary) = fixture_two_primitives();
        let parts = load(&glb(root, binary)).expect("valid fixture loads");
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].name, "bore-wall");
        assert_eq!(parts[0].triangles.len(), 2);
        let first = parts[0].triangles[0];
        assert_eq!(first[0], DVec3::new(10.0, 20.0, 30.0));
        assert_eq!(first[1], DVec3::new(10.0, 2020.0, 30.0));
        assert_eq!(first[2], DVec3::new(-990.0, 20.0, 30.0));
    }

    #[test]
    fn supports_strips_fans_and_skips_lines() {
        let mut binary = Vec::new();
        push_f32s(
            &mut binary,
            &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0],
        );
        let root = json!({
            "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
            "meshes": [{"primitives": [
                {"mode": 1, "attributes": {"POSITION": 0}},
                {"mode": 5, "attributes": {"POSITION": 0}},
                {"mode": 6, "attributes": {"POSITION": 0}}
            ]}],
            "buffers": [{"byteLength": binary.len()}],
            "bufferViews": [{"buffer": 0, "byteLength": 48}],
            "accessors": [{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3"}]
        });
        let parts = load(&glb(root, binary)).expect("strip and fan load");
        assert_eq!(parts[0].triangles.len(), 4);
        assert_eq!(parts[0].triangles[0][0], DVec3::ZERO);
        assert_eq!(parts[0].triangles[1][0], DVec3::new(1000.0, 1000.0, 0.0));
    }

    #[test]
    fn reads_interleaved_and_quantized_positions() {
        let mut interleaved = Vec::new();
        for (x, y, z, spare) in [
            (0.0f32, 0.0f32, 0.0f32, 8.0f32),
            (1.0, 0.0, 0.0, 8.0),
            (0.0, 1.0, 0.0, 8.0),
        ] {
            push_f32s(&mut interleaved, &[x, y, z, spare]);
        }
        let interleaved_root = json!({
            "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}}]}],
            "buffers": [{"byteLength": interleaved.len()}],
            "bufferViews": [{"buffer": 0, "byteLength": 48, "byteStride": 16}],
            "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"}]
        });
        assert_eq!(
            load(&glb(interleaved_root, interleaved)).unwrap()[0]
                .triangles
                .len(),
            1
        );

        let mut quantized = Vec::new();
        for value in [-32767i16, 0, 0, 32767, 0, 0, 0, 32767, 0] {
            quantized.extend_from_slice(&value.to_le_bytes());
        }
        let quantized_root = json!({
            "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}}]}],
            "extensionsUsed": ["KHR_mesh_quantization"],
            "buffers": [{"byteLength": quantized.len()}],
            "bufferViews": [{"buffer": 0, "byteLength": 18}],
            "accessors": [{"bufferView": 0, "componentType": 5122, "normalized": true, "count": 3, "type": "VEC3"}]
        });
        let parts = load(&glb(quantized_root, quantized)).unwrap();
        assert_eq!(parts[0].triangles[0][0], DVec3::new(-1000.0, 0.0, 0.0));
        assert_eq!(parts[0].triangles[0][1], DVec3::new(1000.0, 0.0, 0.0));
    }

    #[test]
    fn follows_only_the_selected_scene_and_returns_one_part_per_node() {
        let (mut root, binary) = fixture_two_primitives();
        root["scene"] = json!(1);
        root["scenes"] = json!([
            {"nodes": [0]},
            {"nodes": [2, 3]}
        ]);
        root["nodes"] = json!([
            {
                "name": "mount",
                "matrix": [1.0,0.0,0.0,0.0, 0.0,1.0,0.0,0.0, 0.0,0.0,1.0,0.0, 0.01,0.0,0.0,1.0],
                "children": [1]
            },
            {"name": "unused", "mesh": 0},
            {"name": "part-a", "mesh": 0},
            {"name": "part-b", "mesh": 0}
        ]);
        let parts = load(&glb(root, binary)).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].name, "part-a");
        assert_eq!(parts[1].name, "part-b");

        let (mut root, binary) = fixture_two_primitives();
        root.as_object_mut().unwrap().remove("scene");
        assert_eq!(load(&glb(root, binary)).unwrap().len(), 1);

        let (mut root, binary) = fixture_two_primitives();
        root.as_object_mut().unwrap().remove("scene");
        root["scenes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"nodes": []}));
        assert!(load(&glb(root, binary))
            .err()
            .unwrap()
            .contains("multiple scenes but no default"));
    }

    #[test]
    fn rejects_unsupported_geometry_and_bad_containers_without_panicking() {
        let (mut root, binary) = fixture_two_primitives();
        root["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION": 4}]);
        assert!(load(&glb(root, binary))
            .unwrap_err()
            .contains("morph targets"));

        let (mut root, binary) = fixture_two_primitives();
        root["nodes"][1]["skin"] = json!(0);
        assert!(load(&glb(root, binary)).unwrap_err().contains("skinned"));

        let mut bytes = glb(json!({"scene": 0, "scenes": [{"nodes": []}]}), Vec::new());
        bytes.truncate(16);
        assert!(load(&bytes).is_err());
        assert!(load(b"not a GLB").is_err());
    }
}
