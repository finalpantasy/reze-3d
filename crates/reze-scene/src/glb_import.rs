use reze_types::{
    ErrorCode, MaterialDef, MeshData, RezeError, RezeResult,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub struct ImportedGlb {
    pub materials: Vec<MaterialDef>,
    pub meshes: Vec<(String, Option<String>, MeshData)>,
    pub nodes: Vec<ImportedNode>,
}

pub struct ImportedNode {
    pub id: String,
    pub parent: Option<String>,
    pub translation: [f64; 3],
    pub rotation: [f64; 4],
    pub scale: [f64; 3],
    pub mesh_id: Option<String>,
}

fn read_u32_le(bytes: &[u8], off: usize) -> RezeResult<u32> {
    let slice = bytes
        .get(off..off + 4)
        .ok_or_else(|| RezeError::parse("unexpected EOF in GLB"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_f32_le(bytes: &[u8], off: usize) -> RezeResult<f32> {
    let slice = bytes
        .get(off..off + 4)
        .ok_or_else(|| RezeError::parse("unexpected EOF reading f32"))?;
    let v = f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]);
    if !v.is_finite() {
        return Err(RezeError::parse("non-finite float in GLB binary buffer"));
    }
    Ok(v)
}

fn read_u16_le(bytes: &[u8], off: usize) -> RezeResult<u16> {
    let slice = bytes
        .get(off..off + 2)
        .ok_or_else(|| RezeError::parse("unexpected EOF reading u16"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn accessor_slice<'a>(
    gltf: &'a Value,
    bin: &'a [u8],
    acc_idx: usize,
) -> RezeResult<(&'a Value, &'a [u8], usize, usize, u32)> {
    let acc = gltf["accessors"]
        .get(acc_idx)
        .ok_or_else(|| RezeError::parse(format!("missing accessor {acc_idx}")))?;
    let bv_idx = acc["bufferView"]
        .as_u64()
        .ok_or_else(|| RezeError::parse("accessor missing bufferView"))? as usize;
    let bv = gltf["bufferViews"]
        .get(bv_idx)
        .ok_or_else(|| RezeError::parse(format!("missing bufferView {bv_idx}")))?;
    if acc.get("sparse").is_some() { return Err(RezeError::parse("raw import_glb does not support sparse accessor")); }
    if bv["buffer"].as_u64()!=Some(0) { return Err(RezeError::parse("raw import_glb requires embedded buffer 0")); }
    let optional_offset = |v:&Value,k:&str|->RezeResult<usize>{match v.get(k){Some(x)=>x.as_u64().and_then(|n|usize::try_from(n).ok()).ok_or_else(|| RezeError::parse(format!("invalid {k}"))),None=>Ok(0)}};
    let bv_off = optional_offset(bv,"byteOffset")?;
    let bv_len = bv["byteLength"]
        .as_u64()
        .ok_or_else(|| RezeError::parse("bufferView missing byteLength"))? as usize;
    let acc_off = optional_offset(acc,"byteOffset")?;
    let count = acc["count"]
        .as_u64()
        .ok_or_else(|| RezeError::parse("accessor missing count"))? as usize;
    let comp_type = acc["componentType"]
        .as_u64()
        .ok_or_else(|| RezeError::parse("accessor missing componentType"))? as u32;
    let stride = optional_offset(bv,"byteStride")?;
    if acc.get("normalized").is_some_and(|v|!v.is_boolean()) {return Err(RezeError::parse("invalid accessor normalized flag"));}


    let bv_end = bv_off
        .checked_add(bv_len)
        .ok_or_else(|| RezeError::parse("bufferView byte range overflow"))?;
    let slice = bin
        .get(bv_off..bv_end)
        .and_then(|s| s.get(acc_off..))
        .ok_or_else(|| RezeError::parse("accessor byte range out of bounds"))?;
    Ok((acc, slice, count, stride, comp_type))
}

fn validate_accessor_range(slice_len: usize, count: usize, stride: usize, elem_bytes: usize) -> RezeResult<usize> {
    if stride != 0 && stride < elem_bytes {
        return Err(RezeError::parse(format!(
            "accessor byteStride {stride} smaller than element size {elem_bytes}"
        )));
    }
    let step = if stride == 0 { elem_bytes } else { stride };
    let required = if count == 0 {
        0
    } else {
        (count - 1)
            .checked_mul(step)
            .and_then(|x| x.checked_add(elem_bytes))
            .ok_or_else(|| RezeError::parse("accessor byte range overflow"))?
    };
    if required > slice_len {
        return Err(RezeError::parse("accessor element range exceeds bufferView bounds"));
    }
    Ok(step)
}

#[inline]
fn f32_from_4(b: &[u8]) -> RezeResult<f32> {
    let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    if !v.is_finite() {
        return Err(RezeError::parse("non-finite float in GLB binary buffer"));
    }
    Ok(v)
}

fn read_vec3_f32(gltf: &Value, bin: &[u8], acc_idx: usize) -> RezeResult<Vec<[f32; 3]>> {
    let (acc, slice, count, stride, comp) = accessor_slice(gltf, bin, acc_idx)?;
    if acc["type"]!="VEC3"||acc["normalized"].as_bool()==Some(true) {return Err(RezeError::parse("expected non-normalized VEC3 accessor"));}
    if comp != 5126 {
        return Err(RezeError::parse(format!("unsupported VEC3 componentType {comp}")));
    }
    let step = validate_accessor_range(slice.len(), count, stride, 12)?;
    let mut out = Vec::with_capacity(count);
    if step == 12 {
        for chunk in slice[..count * 12].chunks_exact(12) {
            out.push([
                f32_from_4(&chunk[0..4])?,
                f32_from_4(&chunk[4..8])?,
                f32_from_4(&chunk[8..12])?,
            ]);
        }
    } else {
        for i in 0..count {
            let base = i * step;
            out.push([
                read_f32_le(slice, base)?,
                read_f32_le(slice, base + 4)?,
                read_f32_le(slice, base + 8)?,
            ]);
        }
    }
    Ok(out)
}

fn read_vec4_f32(gltf:&Value,bin:&[u8],acc_idx:usize)->RezeResult<Vec<[f32;4]>> {
    let (acc,slice,count,stride,comp)=accessor_slice(gltf,bin,acc_idx)?;
    if acc["type"]!="VEC4"||acc["normalized"].as_bool()==Some(true) {return Err(RezeError::parse("expected non-normalized VEC4 accessor"));}
    if comp!=5126{return Err(RezeError::parse("unsupported VEC4 componentType"));}
    let step=validate_accessor_range(slice.len(),count,stride,16)?;
    let mut out=Vec::with_capacity(count);
    for i in 0..count {let b=i*step;out.push([read_f32_le(slice,b)?,read_f32_le(slice,b+4)?,read_f32_le(slice,b+8)?,read_f32_le(slice,b+12)?]);}
    Ok(out)
}

fn read_vec2_f32(gltf: &Value, bin: &[u8], acc_idx: usize) -> RezeResult<Vec<[f32; 2]>> {
    let (acc,slice,count,stride,comp)=accessor_slice(gltf,bin,acc_idx)?;
    if acc["type"]!="VEC2" { return Err(RezeError::parse("expected TEXCOORD VEC2 accessor")); }
    let normalized=acc["normalized"].as_bool().unwrap_or(false);
    let width=match (comp,normalized) { (5126,false)=>4,(5121,true)=>1,(5123,true)=>2,_=>return Err(RezeError::parse(format!("unsupported TEXCOORD componentType/normalized {comp}/{normalized}"))) };
    let step=validate_accessor_range(slice.len(),count,stride,width*2)?;
    let read=|i|->RezeResult<f32>{ match comp {5126=>read_f32_le(slice,i),5121=>Ok(slice[i] as f32/255.),5123=>Ok(read_u16_le(slice,i)? as f32/65535.),_=>unreachable!()} };
    let mut out=Vec::with_capacity(count);for i in 0..count{let b=i*step;out.push([read(b)?,read(b+width)?]);}Ok(out)
}

fn read_indices_tris(
    gltf: &Value,
    bin: &[u8],
    acc_idx: usize,
    base: u32,
    v_count: usize,
    indices_out: &mut Vec<[u32; 3]>,
) -> RezeResult<()> {
    let (acc, slice, count, stride, comp) = accessor_slice(gltf, bin, acc_idx)?;
    if acc["type"]!="SCALAR"||count%3!=0||acc["normalized"].as_bool()==Some(true){return Err(RezeError::parse("invalid TRIANGLES index accessor"));}
    let width=match comp {5121=>1,5123=>2,5125=>4,_=>return Err(RezeError::parse(format!("unsupported index componentType {comp}")))};
    // Prove the data range before reserving attacker-controlled index count.
    validate_accessor_range(slice.len(),count,stride,width)?;
    let tri_count = count / 3;
    indices_out.try_reserve(tri_count).map_err(|_|RezeError::parse("GLB index allocation exceeds available resources"))?;
    let vc = v_count as u32;
    let check = |idx: u32| -> RezeResult<u32> {
        if idx >= vc {
            return Err(RezeError::parse(format!(
                "GLB index {idx} out of bounds for {v_count} vertices"
            )));
        }
        Ok(base + idx)
    };
    match comp {
        5125 => {
            let step = validate_accessor_range(slice.len(), count, stride, 4)?;
            if step == 4 {
                for tri in slice[..tri_count * 12].chunks_exact(12) {
                    let i0 = u32::from_le_bytes([tri[0], tri[1], tri[2], tri[3]]);
                    let i1 = u32::from_le_bytes([tri[4], tri[5], tri[6], tri[7]]);
                    let i2 = u32::from_le_bytes([tri[8], tri[9], tri[10], tri[11]]);
                    indices_out.push([check(i0)?, check(i1)?, check(i2)?]);
                }
            } else {
                for t in 0..tri_count {
                    let b = t * 3;
                    let i0 = read_u32_le(slice, b * step)?;
                    let i1 = read_u32_le(slice, (b + 1) * step)?;
                    let i2 = read_u32_le(slice, (b + 2) * step)?;
                    indices_out.push([check(i0)?, check(i1)?, check(i2)?]);
                }
            }
        }
        5123 => {
            let step = validate_accessor_range(slice.len(), count, stride, 2)?;
            if step == 2 {
                for tri in slice[..tri_count * 6].chunks_exact(6) {
                    let i0 = u16::from_le_bytes([tri[0], tri[1]]) as u32;
                    let i1 = u16::from_le_bytes([tri[2], tri[3]]) as u32;
                    let i2 = u16::from_le_bytes([tri[4], tri[5]]) as u32;
                    indices_out.push([check(i0)?, check(i1)?, check(i2)?]);
                }
            } else {
                for t in 0..tri_count {
                    let b = t * 3;
                    let i0 = read_u16_le(slice, b * step)? as u32;
                    let i1 = read_u16_le(slice, (b + 1) * step)? as u32;
                    let i2 = read_u16_le(slice, (b + 2) * step)? as u32;
                    indices_out.push([check(i0)?, check(i1)?, check(i2)?]);
                }
            }
        }
        5121 => {
            let step = validate_accessor_range(slice.len(), count, stride, 1)?;
            if step == 1 {
                for tri in slice[..tri_count * 3].chunks_exact(3) {
                    indices_out.push([
                        check(tri[0] as u32)?,
                        check(tri[1] as u32)?,
                        check(tri[2] as u32)?,
                    ]);
                }
            } else {
                for t in 0..tri_count {
                    let b = t * 3;
                    let i0 = slice[b * step] as u32;
                    let i1 = slice[(b + 1) * step] as u32;
                    let i2 = slice[(b + 2) * step] as u32;
                    indices_out.push([check(i0)?, check(i1)?, check(i2)?]);
                }
            }
        }
        _ => return Err(RezeError::parse(format!("unsupported index componentType {comp}"))),
    }
    Ok(())
}

pub fn parse_glb(bytes: &[u8], prefix: &str) -> RezeResult<ImportedGlb> {
    if bytes.len() < 20 {
        return Err(RezeError::parse("GLB too short"));
    }
    let magic = read_u32_le(bytes, 0)?;
    let version = read_u32_le(bytes, 4)?;
    let total_len = read_u32_le(bytes, 8)? as usize;
    if magic != 0x4654_6C67 || version != 2 || total_len != bytes.len() {
        return Err(RezeError::parse("invalid GLB v2 header"));
    }

    let mut off = 12;
    let mut json_bytes: Option<&[u8]> = None;
    let mut bin_bytes: Option<&[u8]> = None;
    while off + 8 <= total_len {
        let clen = read_u32_le(bytes, off)? as usize;
        let ctype = read_u32_le(bytes, off + 4)?;
        if clen%4!=0 {return Err(RezeError::parse("GLB chunk length is not 4-byte aligned"));}
        if off==12 && ctype!=0x4E4F534A {return Err(RezeError::parse("GLB first chunk is not JSON"));}
        off += 8;
        let end = off.checked_add(clen).filter(|&n| n <= total_len)
            .ok_or_else(|| RezeError::parse("GLB chunk exceeds total length"))?;
        let chunk = bytes
            .get(off..end)
            .ok_or_else(|| RezeError::parse("GLB chunk exceeds total length"))?;
        if ctype == 0x4E4F_534A {
            if json_bytes.replace(chunk).is_some() { return Err(RezeError::parse("duplicate GLB JSON chunk")); }
        } else if ctype == 0x004E_4942 {
            if bin_bytes.replace(chunk).is_some() { return Err(RezeError::parse("duplicate GLB BIN chunk")); }
        }
        off += clen;
    }

    if off != total_len { return Err(RezeError::parse("truncated GLB chunk header")); }
    let json_slice = json_bytes.ok_or_else(|| RezeError::parse("GLB missing JSON chunk"))?;
    let bin = bin_bytes.unwrap_or(&[]);
    let gltf: Value =
        reze_types::imported::parse_unique_json(json_slice).map_err(RezeError::parse)?;

    let mut materials = reze_types::imported::parse_materials(&gltf, |i, image| {
        if image.get("uri").is_some() { return Err(format!("image {i}: raw import_glb requires embedded bufferView; external/data URI is unsupported")); }
        let view = image["bufferView"].as_u64().and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| format!("image {i}: missing embedded bufferView"))?;
        let v = gltf["bufferViews"].get(view).ok_or_else(|| format!("image {i}: missing bufferView {view}"))?;
        if v["buffer"].as_u64() != Some(0) { return Err(format!("image {i}: unsupported external buffer")); }
        let offset = match v.get("byteOffset") { Some(v) => v.as_u64().and_then(|n|usize::try_from(n).ok()).ok_or("invalid image byteOffset")?, None=>0 };
        let length = v["byteLength"].as_u64().and_then(|n|usize::try_from(n).ok()).ok_or("invalid image byteLength")?;
        let declared = gltf["buffers"].get(0).and_then(|b| b["byteLength"].as_u64()).and_then(|n|usize::try_from(n).ok()).ok_or("missing GLB declared buffer length")?;
        let end = offset.checked_add(length).filter(|&n|n<=declared).ok_or("image range exceeds declared buffer")?;
        let data = bin.get(offset..end).ok_or("image range outside GLB BIN")?;
        let mime = image["mimeType"].as_str().ok_or("missing embedded image MIME type")?;
        Ok((mime.to_string(), data.to_vec()))
    }).map_err(RezeError::parse)?;
    let mut mat_names = Vec::with_capacity(materials.len());
    for (i, mat) in materials.iter_mut().enumerate() {
        // Legacy raw untextured imports used these defaults, not the glTF
        // defaults. Preserve old ordinary exports byte-for-byte; textured and
        // extension materials are strict and keep the glTF-defined defaults.
        if mat.imported.is_none() {
            let p=&gltf["materials"][i]["pbrMetallicRoughness"];
            if p.get("baseColorFactor").is_none(){mat.base_color=[0.8,0.8,0.8,1.0];}
            if p.get("metallicFactor").is_none(){mat.metallic=0.0;}
            if p.get("roughnessFactor").is_none(){mat.roughness=0.5;}
        }
        mat.id = format!("{prefix}mat_{i}_{}", mat.id);
        mat_names.push(mat.id.clone());
    }

    let mut meshes = Vec::new();
    // One GLB mesh may carry several materials; a scene mesh has one, so each material gets its own.
    let mut mesh_ids_by_idx: HashMap<usize, Vec<String>> = HashMap::new();
    if let Some(raw_meshes) = gltf["meshes"].as_array() {
        for (mi, gm) in raw_meshes.iter().enumerate() {
            let raw_name = gm["name"].as_str().unwrap_or("mesh");
            let mid = format!("{prefix}mesh_{mi}_{raw_name}");
            let mut groups: Vec<(Option<String>, bool, bool, Vec<&Value>)> = Vec::new();
            for prim in gm["primitives"].as_array().into_iter().flatten() {
                let mat_id = prim["material"]
                    .as_u64()
                    .and_then(|m| mat_names.get(m as usize).cloned());
                if let Some(mode)=prim.get("mode") { if mode.as_u64()!=Some(4) { return Err(RezeError::parse(format!("mesh {mi}: unsupported primitive mode (TRIANGLES required)"))); } }
                let uv1=prim["attributes"].get("TEXCOORD_1").is_some();
                let tangent=prim["attributes"].get("TANGENT").is_some();
                match groups.iter_mut().find(|(m, u, t, _)| *m == mat_id && *u == uv1 && *t == tangent) {
                    Some((_, _, _, prims)) => prims.push(prim),
                    None => groups.push((mat_id, uv1, tangent, vec![prim])),
                }
            }
            if groups.is_empty() {
                groups.push((None, false, false, Vec::new()));
            }

            for (gi, (mat_id, has_uv1, has_tangent, prims)) in groups.into_iter().enumerate() {
                let mid = if gi == 0 {
                    mid.clone()
                } else {
                    format!("{mid}_mat{gi}")
                };
                let mut positions = Vec::new();
                let mut normals = Vec::new();
                let mut uvs = Vec::new();
                let mut uvs1 = Vec::new();
                let mut tangents = Vec::new();
                let mut indices = Vec::new();
                for prim in prims {
                    let pos_acc = prim["attributes"]["POSITION"]
                        .as_u64()
                        .ok_or_else(|| RezeError::parse("primitive missing POSITION"))?
                        as usize;
                    let p_vec = read_vec3_f32(&gltf, bin, pos_acc)?;
                    let v_count = p_vec.len();
                    let n_vec = if let Some(na) = prim["attributes"]["NORMAL"].as_u64() {
                        let n = read_vec3_f32(&gltf, bin, na as usize)?;
                        if n.len() != v_count {
                            return Err(RezeError::parse(format!(
                                "GLB NORMAL count {} != POSITION count {v_count}",
                                n.len()
                            )));
                        }
                        n
                    } else {
                        vec![[0.0, 1.0, 0.0]; v_count]
                    };
                    let u_vec = if let Some(ua) = prim["attributes"]["TEXCOORD_0"].as_u64() {
                        let u = read_vec2_f32(&gltf, bin, ua as usize)?;
                        if u.len() != v_count {
                            return Err(RezeError::parse(format!(
                                "GLB TEXCOORD_0 count {} != POSITION count {v_count}",
                                u.len()
                            )));
                        }
                        u
                    } else {
                        vec![[0.0, 0.0]; v_count]
                    };

                    if has_uv1 {
                        let ua = prim["attributes"]["TEXCOORD_1"].as_u64().ok_or_else(||RezeError::parse("invalid TEXCOORD_1 accessor"))?;
                        let u = read_vec2_f32(&gltf, bin, ua as usize)?;
                        if u.len()!=v_count { return Err(RezeError::parse(format!("GLB TEXCOORD_1 count {} != POSITION count {v_count}",u.len()))); }
                        uvs1.extend(u);
                    }
                    if has_tangent {
                        let ta=prim["attributes"]["TANGENT"].as_u64().ok_or_else(|| RezeError::parse("invalid TANGENT accessor"))?;
                        let t=read_vec4_f32(&gltf,bin,ta as usize)?;
                        if t.len()!=v_count {return Err(RezeError::parse("GLB TANGENT count != POSITION count")); }
                        tangents.extend(t);
                    }
                    let base = u32::try_from(positions.len()).map_err(|_|RezeError::parse("GLB vertex count exceeds u32"))?;
                    if positions.len().checked_add(v_count).is_none_or(|n| n>u32::MAX as usize){return Err(RezeError::parse("GLB combined vertex count exceeds u32"));}

                    positions.extend(p_vec);
                    normals.extend(n_vec);
                    uvs.extend(u_vec);

                    if let Some(ia) = prim["indices"].as_u64() {
                        read_indices_tris(&gltf, bin, ia as usize, base, v_count, &mut indices)?;
                    } else {
                        if v_count%3!=0 {return Err(RezeError::parse("unindexed TRIANGLES vertex count is not divisible by 3"));}
                        for k in (0..v_count as u32).step_by(3) {
                            if k + 2 < v_count as u32 {
                                indices.push([base + k, base + k + 1, base + k + 2]);
                            }
                        }
                    }
                }

                let mat_slots = vec![0; indices.len()];
                let mut mdata = MeshData {
                    positions,
                    indices,
                    normals,
                    uvs,
                    uvs1,
                    tangents,
                    mat_slots,
                    closed: false,
                    ..Default::default()
                };
                // Normalize normals so validate passes on external assets
                for n in &mut mdata.normals {
                    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                    if !l.is_finite() || l < 1e-6 {
                        *n = [0.0, 1.0, 0.0];
                    } else {
                        n[0] /= l;
                        n[1] /= l;
                        n[2] /= l;
                    }
                }
                mdata.validate()?;
                mesh_ids_by_idx.entry(mi).or_default().push(mid.clone());
                meshes.push((mid, mat_id, mdata));
            }
        }
    }

    // Parse nodes and reject multi-parent DAG violations (borrow without cloning JSON tree)
    let raw_nodes = gltf["nodes"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut parent_map: HashMap<usize, usize> = HashMap::with_capacity(raw_nodes.len());
    for (pi, node) in raw_nodes.iter().enumerate() {
        if let Some(kids) = node["children"].as_array() {
            for k in kids {
                let ki = k
                    .as_u64()
                    .ok_or_else(|| RezeError::parse("invalid child node index"))?
                    as usize;
                if ki >= raw_nodes.len() {
                    return Err(RezeError::parse(format!("child node index {ki} out of bounds")));
                }
                if parent_map.insert(ki, pi).is_some() {
                    return Err(RezeError::new(
                        ErrorCode::MultiParent,
                        format!("GLB node {ki} has multiple parents"),
                    ));
                }
            }
        }
    }

    // Topological order (parents before children)
    let mut node_names = Vec::with_capacity(raw_nodes.len());
    let mut used_names = HashSet::with_capacity(raw_nodes.len());
    for (i, n) in raw_nodes.iter().enumerate() {
        let base = n["name"].as_str().unwrap_or("node");
        let mut candidate = format!("{prefix}{base}");
        if !used_names.insert(candidate.clone()) {
            candidate = format!("{prefix}n{i}_{base}");
            while !used_names.insert(candidate.clone()) { candidate.push('_'); }
        }
        node_names.push(candidate);
    }

    let mut visited = vec![false; raw_nodes.len()];
    let mut visiting = vec![false; raw_nodes.len()];
    let mut order = Vec::with_capacity(raw_nodes.len());
    fn visit(
        i: usize,
        parent_map: &HashMap<usize, usize>,
        visited: &mut [bool],
        visiting: &mut [bool],
        order: &mut Vec<usize>,
    ) -> RezeResult<()> {
        if visited[i] {
            return Ok(());
        }
        if visiting[i] {
            return Err(RezeError::new(
                ErrorCode::CycleDetected,
                "cycle detected in GLB node hierarchy",
            ));
        }
        visiting[i] = true;
        if let Some(&p) = parent_map.get(&i) {
            visit(p, parent_map, visited, visiting, order)?;
        }
        visiting[i] = false;
        visited[i] = true;
        order.push(i);
        Ok(())
    }
    for i in 0..raw_nodes.len() {
        visit(i, &parent_map, &mut visited, &mut visiting, &mut order)?;
    }

    let mut nodes = Vec::with_capacity(raw_nodes.len());
    for i in order {
        let rn = &raw_nodes[i];
        let parent = parent_map.get(&i).map(|&pi| node_names[pi].clone());
        let (translation, rotation, scale) = if let Some(mat_arr) = rn["matrix"].as_array() {
            if mat_arr.len() == 16 {
                let mut cols = [0.0f64; 16];
                let mut all_finite = true;
                for (k, v) in mat_arr.iter().enumerate() {
                    let val = v.as_f64().unwrap_or(0.0);
                    if !val.is_finite() {
                        all_finite = false;
                        break;
                    }
                    cols[k] = val;
                }
                if all_finite {
                    let m = glam::DMat4::from_cols_array(&cols);
                    let det = m.determinant();
                    let sx = m.x_axis.truncate().length();
                    let sy = m.y_axis.truncate().length();
                    let sz = m.z_axis.truncate().length();
                    if det.is_finite() && det.abs() > 1e-12 && sx > 1e-9 && sy > 1e-9 && sz > 1e-9
                    {
                        let (s, r, t) = m.to_scale_rotation_translation();
                        (t.to_array(), r.to_array(), s.to_array())
                    } else {
                        (m.w_axis.truncate().to_array(), [0.0, 0.0, 0.0, 1.0], [1.0; 3])
                    }
                } else {
                    ([0.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 3])
                }
            } else {
                ([0.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 3])
            }
        } else {
            let t = if let Some(a) = rn["translation"].as_array() {
                [
                    a.first().and_then(|v| v.as_f64()).unwrap_or(0.0),
                    a.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0),
                    a.get(2).and_then(|v| v.as_f64()).unwrap_or(0.0),
                ]
            } else {
                [0.0; 3]
            };
            let r = if let Some(a) = rn["rotation"].as_array() {
                [
                    a.first().and_then(|v| v.as_f64()).unwrap_or(0.0),
                    a.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0),
                    a.get(2).and_then(|v| v.as_f64()).unwrap_or(0.0),
                    a.get(3).and_then(|v| v.as_f64()).unwrap_or(1.0),
                ]
            } else {
                [0.0, 0.0, 0.0, 1.0]
            };
            let s = if let Some(a) = rn["scale"].as_array() {
                [
                    a.first().and_then(|v| v.as_f64()).unwrap_or(1.0),
                    a.get(1).and_then(|v| v.as_f64()).unwrap_or(1.0),
                    a.get(2).and_then(|v| v.as_f64()).unwrap_or(1.0),
                ]
            } else {
                [1.0; 3]
            };
            (t, r, s)
        };
        let mut mesh_ids = rn["mesh"]
            .as_u64()
            .and_then(|mi| mesh_ids_by_idx.get(&(mi as usize)).cloned())
            .unwrap_or_default()
            .into_iter();
        let mesh_id = mesh_ids.next();
        nodes.push(ImportedNode {
            id: node_names[i].clone(),
            parent,
            translation,
            rotation,
            scale,
            mesh_id,
        });
        // The other materials of the same mesh ride along as children that do not move on their own.
        for (k, extra) in mesh_ids.enumerate() {
            let mut id = format!("{}_mat{}", node_names[i], k + 1);
            while !used_names.insert(id.clone()) {
                id.push('_');
            }
            nodes.push(ImportedNode {
                id,
                parent: Some(node_names[i].clone()),
                translation: [0.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
                mesh_id: Some(extra),
            });
        }
    }

    Ok(ImportedGlb {
        materials,
        meshes,
        nodes,
    })
}

#[cfg(test)]
mod tests {
    use super::parse_glb;

    fn make_glb(json_str: &str, bin: &[u8]) -> Vec<u8> {
        let mut json_bytes = json_str.as_bytes().to_vec();
        while json_bytes.len() % 4 != 0 {
            json_bytes.push(b' ');
        }
        let mut bin_bytes = bin.to_vec();
        while bin_bytes.len() % 4 != 0 {
            bin_bytes.push(0);
        }
        let total = 12 + 8 + json_bytes.len() + 8 + bin_bytes.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&0x46546C67u32.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        out.extend_from_slice(&json_bytes);
        out.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004E4942u32.to_le_bytes());
        out.extend_from_slice(&bin_bytes);
        out
    }

    #[test]
    fn rejects_huge_count_and_mismatched_attributes_and_guards_singular_matrix() {
        let huge = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":12}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":12}],"accessors":[{"bufferView":0,"componentType":5126,"count":4294967295,"type":"VEC3"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]}"#;
        assert!(parse_glb(&make_glb(huge, &[0u8; 12]), "t_").is_err());

        // Mismatched NORMAL count vs POSITION count
        let mut bin = Vec::new();
        for f in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            bin.extend_from_slice(&f.to_le_bytes());
        }
        let mismatch = format!(
            r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"byteLength":{}}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":{}}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}},{{"bufferView":0,"componentType":5126,"count":2,"type":"VEC3"}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1}}}}]}}]}}"#,
            bin.len(),
            bin.len()
        );
        assert!(parse_glb(&make_glb(&mismatch, &bin), "t_").is_err());

        // Singular zero matrix must not panic or produce NaN
        let singular = r#"{"asset":{"version":"2.0"},"nodes":[{"name":"s","matrix":[0,0,0,0,0,0,0,0,0,0,0,0,1,2,3,1]}]}"#;
        let parsed = parse_glb(&make_glb(singular, &[]), "t_").expect("singular node fallback");
        assert_eq!(parsed.nodes.len(), 1);
        assert_eq!(parsed.nodes[0].translation, [1.0, 2.0, 3.0]);
        assert!(parsed.nodes[0].rotation.iter().all(|v| v.is_finite()));
        assert!(parsed.nodes[0].scale.iter().all(|v| v.is_finite()));
    }
}

#[cfg(test)]
mod strict_import_tests {
 use super::parse_glb;
 use reze_protocol::Request;
 use reze_types::{ImportedTextureRole,MaterialDef};
 use serde_json::json;
 fn fixture() -> (serde_json::Value,Vec<u8>) {
  let mut b=Vec::new();
  for f in [0f32,0.,0.,1.,0.,0.,0.,1.,0.,0.,0.,1.,0.,0.,1.,0.,0.,1.,0.,0.,1.,0.,0.,1.,0.25,0.5,0.75,0.5,0.25,0.9] {b.extend(f.to_le_bytes());}
  let png=include_bytes!("../../reze-types/tests/tiny.png");
  let off=b.len();b.extend(png);
  let doc=json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":b.len()}],
    "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":36},{"buffer":0,"byteOffset":72,"byteLength":24},{"buffer":0,"byteOffset":96,"byteLength":24},{"buffer":0,"byteOffset":off,"byteLength":png.len()}],
    "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":1,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":2,"componentType":5126,"count":3,"type":"VEC2"},{"bufferView":3,"componentType":5126,"count":3,"type":"VEC2"}],
    "images":[{"bufferView":4,"mimeType":"image/png"}],"textures":[{"source":0}],
    "materials":[{"name":"A","pbrMetallicRoughness":{"baseColorTexture":{"index":0}}},{"name":"B","normalTexture":{"index":0,"texCoord":1,"scale":0.3}}],
    "meshes":[{"name":"mesh","primitives":[{"material":0,"attributes":{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2,"TEXCOORD_1":3}},{"material":1,"attributes":{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2,"TEXCOORD_1":3}}]}],
    "nodes":[{"name":"node","mesh":0}],"scenes":[{"nodes":[0]}],"scene":0});
  (doc,b)
 }
 fn glb(d:&serde_json::Value,b:&[u8])->Vec<u8>{
  let mut j=serde_json::to_vec(d).unwrap();while j.len()%4!=0{j.push(b' ')}let mut b=b.to_vec();while b.len()%4!=0{b.push(0)}
  let mut out=Vec::new();out.extend(b"glTF");out.extend(2u32.to_le_bytes());out.extend(((28+j.len()+b.len())as u32).to_le_bytes());out.extend((j.len()as u32).to_le_bytes());out.extend(b"JSON");out.extend(j);out.extend((b.len()as u32).to_le_bytes());out.extend(b"BIN\0");out.extend(b);out
 }
 #[test] fn raw_embedded_images_preserve_roles_uv1_and_shared_identity(){
  let (d,b)=fixture();let v=parse_glb(&glb(&d,&b),"audit_").unwrap();assert_eq!(v.materials.len(),2);assert_eq!(v.meshes.len(),2);
  let a=&v.materials[0].imported.as_ref().unwrap().textures[&ImportedTextureRole::BaseColor];
  let n=&v.materials[1].imported.as_ref().unwrap().textures[&ImportedTextureRole::Normal];
  assert!(std::sync::Arc::ptr_eq(&a.image.bytes,&n.image.bytes));assert_eq!(n.tex_coord,1);assert_eq!(n.strength,Some(0.3));
  assert_eq!(v.meshes[1].2.uvs1,vec![[0.25,0.5],[0.75,0.5],[0.25,0.9]]);
 }
 #[test] fn untextured_legacy_missing_factors_unchanged(){
  let (mut d,b)=fixture();d["materials"][0]=json!({"name":"A"});
  let v=parse_glb(&glb(&d,&b),"audit_").unwrap();
  assert!(v.materials[0].imported.is_none());assert_eq!(v.materials[0].base_color,[0.8,0.8,0.8,1.0]);assert_eq!(v.materials[0].metallic,0.0);assert_eq!(v.materials[0].roughness,0.5);
  assert_eq!(v.materials[1].base_color,[1.0;4]);assert_eq!(v.materials[1].metallic,1.0);
 }
 #[test] fn raw_import_refuses_missing_effective_uv_before_mutation(){
  let (mut d,b)=fixture();d["meshes"][0]["primitives"][1]["attributes"].as_object_mut().unwrap().remove("TEXCOORD_1");
  assert!(parse_glb(&glb(&d,&b),"audit_").err().unwrap().message.contains("TEXCOORD_1"));
 }
 #[test]
 fn disposable_import_keeps_captured_images_revision_and_rollback() {
     let (doc, bin) = fixture();
     let material = parse_glb(&glb(&doc, &bin), "audit_").unwrap().materials.remove(0);
     let id = material.id.clone();
     let mut commands = vec![
         json!({"op":"create_node","id":"root"}),
         json!({"op":"create_imported_material","material":material}),
         json!({"op":"create_mesh","id":"block","material_id":id,
                "recipe":{"op":"box_pro","w":1.0,"h":0.2,"d":0.3}}),
         json!({"op":"create_node","id":"part","parent":"root","mesh_id":"block"}),
     ];
     let mut ordinary = crate::SceneStore::new();
     for command in &commands {
         let parsed = reze_protocol::parse_wire_request(&command.to_string()).unwrap();
         assert!(ordinary.apply_wire(parsed).ok);
     }
     let mut scene = crate::SceneStore::new();
     let empty = scene.stats();
     scene.set_wal_import_refusal(true);
     assert!(scene.try_build_declarations(&commands).is_none());
     scene.set_wal_import_refusal(false);
     let good = commands[1].clone();
     commands[1]["material"]["roughness"] = json!(2.0);
     assert!(scene.try_build_declarations(&commands).is_none());
     commands[1] = good.clone();
     commands.push(good);
     assert!(scene.try_build_declarations(&commands).is_none());
     assert_eq!(scene.stats(), empty);
     assert!(scene.state.mat_revs.is_empty());
     commands.pop();
     assert!(scene.try_build_declarations(&commands).is_some());
     assert_eq!(scene.state.mat_revs, ordinary.state.mat_revs);
     assert_eq!(scene.state.materials[&id].1.imported, material.imported);
     assert_eq!(
         serde_json::to_value(scene.state.to_snapshot()).unwrap(),
         serde_json::to_value(ordinary.state.to_snapshot()).unwrap()
     );
 }
 #[test] fn new_material_op_and_explicit_replacement_semantics(){
  let (d,b)=fixture();let parsed=parse_glb(&glb(&d,&b),"audit_").unwrap();
  let material=parsed.materials[0].clone();let mut s=crate::SceneStore::new();
  let op:Request=serde_json::from_value(json!({"op":"create_imported_material","material":material})).unwrap();
  assert!(s.apply(op.clone()).ok);let rev=s.stats().rev;assert!(!s.apply(op).ok);assert_eq!(s.stats().rev,rev);
  let id=material.id.clone();assert!(s.apply(Request::UpdateMaterial{id:id.clone(),patch:reze_types::MaterialPatch{base_color:Some([0.5,0.5,0.5,1.0]),..Default::default()}}).ok);
  assert_eq!(s.state.materials[&id].1.imported,material.imported);
  assert!(s.apply(Request::UpdateMaterial{id:id.clone(),patch:reze_types::MaterialPatch{texture_id:Some(None),..Default::default()}}).ok);
  assert!(s.state.materials[&id].1.imported.is_none());
 }
 #[test] fn wal_import_refusal_preserves_snapshot_revision_and_operation_log(){
  let (d,b)=fixture();let tmp=std::env::temp_dir().join(format!("reze-wal-import-{}-strict.glb",std::process::id()));std::fs::write(&tmp,glb(&d,&b)).unwrap();
  let mut s=crate::SceneStore::new();s.set_wal_import_refusal(true);
  let seed:Request=serde_json::from_value(json!({"op":"create_material","id":"legacy"})).unwrap();assert!(s.apply(seed).ok);
  let before=serde_json::to_vec(&s.state.to_snapshot()).unwrap();let log=s.op_log().to_vec();let rev=s.stats().rev;
  let typed=Request::CreateImportedMaterial{material:parse_glb(&glb(&d,&b),"audit_").unwrap().materials.remove(0)};
  let raw=Request::ImportGlb{path:tmp.to_string_lossy().into(),prefix:Some("audit_".into())};
  for op in [typed.clone(),raw.clone()] {
   let r=s.apply(op);assert!(!r.ok);assert!(r.message.unwrap().contains("--wal"));assert_eq!(s.stats().rev,rev);
   assert_eq!(serde_json::to_vec(&s.state.to_snapshot()).unwrap(),before);assert_eq!(s.op_log(),log);
  }
  let ordinary:Request=serde_json::from_value(json!({"op":"create_material","id":"should_rollback"})).unwrap();
  let r=s.apply(Request::Batch{ops:vec![ordinary,raw.clone()]});assert!(!r.ok);assert_eq!(serde_json::to_vec(&s.state.to_snapshot()).unwrap(),before);assert_eq!(s.op_log(),log);
  let dfr=s.apply(Request::BatchEx{ops:vec![typed.clone()],validate_only:true});assert!(!dfr.ok);assert_eq!(serde_json::to_vec(&s.state.to_snapshot()).unwrap(),before);
  assert!(s.apply(Request::BeginBatch).ok);assert!(!s.apply(typed.clone()).ok);assert!(!s.in_batch());assert_eq!(serde_json::to_vec(&s.state.to_snapshot()).unwrap(),before);assert_eq!(s.op_log(),log);
  let mut no_wal=crate::SceneStore::new();assert!(no_wal.apply(typed).ok); // direct typed allowed
  let mut no_wal_raw=crate::SceneStore::new();assert!(no_wal_raw.apply(raw).ok);
  // Plain legacy source without imported semantics or UV1 remains accepted; UV1-only still refuses.
  let (mut plain,b)=fixture();plain["materials"]=json!([{"name":"A"},{"name":"B"}]);let raw_plain=Request::ImportGlb{path:tmp.to_string_lossy().into(),prefix:Some("plain_".into())};
  std::fs::write(&tmp,glb(&plain,&b)).unwrap();let refused=s.apply(raw_plain.clone());assert!(!refused.ok);assert!(refused.message.unwrap().contains("UV1"));assert_eq!(serde_json::to_vec(&s.state.to_snapshot()).unwrap(),before);assert_eq!(s.op_log(),log);
  for p in plain["meshes"][0]["primitives"].as_array_mut().unwrap(){p["attributes"].as_object_mut().unwrap().remove("TEXCOORD_1");}
  std::fs::write(&tmp,glb(&plain,&b)).unwrap();assert!(s.apply(raw_plain).ok);assert!(s.state.materials["plain_mat_0_A"].1.imported.is_none());
  std::fs::remove_file(tmp).unwrap();
 }
 #[test] fn strict_material_missing_normal_refused_plain_legacy_unchanged(){
  let (mut d,b)=fixture();d["meshes"][0]["primitives"][0]["attributes"].as_object_mut().unwrap().remove("NORMAL");
  let err=parse_glb(&glb(&d,&b),"audit_").err().unwrap();assert!(err.message.contains("NORMAL"));
  d["materials"][0]=json!({"name":"A"});assert!(parse_glb(&glb(&d,&b),"legacy_").is_ok());
 }
 #[test] fn late_node_collision_keeps_scene_unchanged_and_snapshot_owns_images(){
  let (d,b)=fixture();let tmp=std::env::temp_dir().join(format!("reze-import-{}-strict.glb",std::process::id()));std::fs::write(&tmp,glb(&d,&b)).unwrap();
  let mut s=crate::SceneStore::new();
  let create:Request=serde_json::from_value(json!({"op":"create_node","id":"audit_node"})).unwrap();
  assert!(s.apply(create).ok);
  let before=s.stats();
  let op=Request::ImportGlb{path:tmp.to_string_lossy().into(),prefix:Some("audit_".into())};
  let failed=s.apply(op.clone());assert!(!failed.ok);assert_eq!(s.stats().rev,before.rev);assert_eq!(s.stats().materials,before.materials);assert_eq!(s.stats().meshes,before.meshes);assert_eq!(s.stats().nodes,before.nodes);
  let mut clean=crate::SceneStore::new();assert!(clean.apply(op).ok);
  std::fs::remove_file(&tmp).unwrap();
  // Snapshot carries full material bytes, no source path. JSON typed roundtrip validates SHA.
  let before=clean.state.materials.get("audit_mat_0_A").unwrap().1.clone();
  let json=serde_json::to_string(&before).unwrap();let persisted:MaterialDef=serde_json::from_str(&json).unwrap();assert_eq!(persisted,before);
  let snap=tmp.with_extension("scene.json");let path=snap.to_string_lossy().into_owned();
  assert!(clean.apply(Request::SaveScene{path:path.clone()}).ok);
  let mut fresh=crate::SceneStore::new();assert!(fresh.apply(Request::LoadScene{path}).ok);
  assert_eq!(fresh.state.materials.get("audit_mat_0_A").unwrap().1,before);
  assert_eq!(fresh.state.meshes.get("audit_mesh_0_mesh_mat1").unwrap().data.uvs1,vec![[0.25,0.5],[0.75,0.5],[0.25,0.9]]);
  std::fs::remove_file(snap).unwrap();
 }
}
