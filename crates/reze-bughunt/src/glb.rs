//! Standalone GLB parser and mesh quality auditor.
//!
//! Checks binary framing, NaN/Inf values, open/non-manifold edges, winding,
//! signed volume, normals, tangents, and world-space bounding boxes without
//! panicking on malformed outputs.

use std::collections::HashMap;

use glam::{DMat4, DQuat, DVec3};
use serde_json::Value;

pub type Fault = (String, String);

#[derive(Debug, Clone)]
pub struct GlbSummary {
    pub triangle_count: usize,
    pub bbox_min: [f64; 3],
    pub bbox_max: [f64; 3],
    pub size: [f64; 3],
}

type V = [f64; 3];

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Where a node puts its children. A list that is missing or too short leaves things where they are.
fn placed(node: &Value) -> DMat4 {
    let read = |key: &str, still: &[f64]| -> Vec<f64> {
        let given: Vec<f64> = node[key].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
        if given.len() == still.len() { given } else { still.to_vec() }
    };
    let whole = read("matrix", &DMat4::IDENTITY.to_cols_array());
    if node["matrix"].is_array() {
        return DMat4::from_cols_slice(&whole);
    }
    DMat4::from_scale_rotation_translation(
        DVec3::from_slice(&read("scale", &[1.0; 3])),
        DQuat::from_slice(&read("rotation", &[0.0, 0.0, 0.0, 1.0])),
        DVec3::from_slice(&read("translation", &[0.0; 3])),
    )
}

fn accessor_slice<'a>(
    j: &'a Value,
    bin: &'a [u8],
    accessor_idx: usize,
) -> Result<(&'a Value, &'a [u8], usize, usize), String> {
    let acc = j["accessors"]
        .as_array()
        .and_then(|a| a.get(accessor_idx))
        .ok_or_else(|| format!("missing accessor {accessor_idx}"))?;
    if acc.get("sparse").is_some() {
        return Err(format!("sparse accessor {accessor_idx} unsupported"));
    }
    let bv_idx = acc["bufferView"]
        .as_u64()
        .ok_or_else(|| format!("accessor {accessor_idx} missing bufferView"))? as usize;
    let bv = j["bufferViews"]
        .as_array()
        .and_then(|a| a.get(bv_idx))
        .ok_or_else(|| format!("missing bufferView {bv_idx}"))?;
    let count = acc["count"]
        .as_u64()
        .ok_or_else(|| format!("accessor {accessor_idx} missing count"))? as usize;
    let offset = bv["byteOffset"].as_u64().unwrap_or(0) as usize
        + acc["byteOffset"].as_u64().unwrap_or(0) as usize;
    let bv_len = bv["byteLength"].as_u64().unwrap_or(0) as usize;
    let end = (bv["byteOffset"].as_u64().unwrap_or(0) as usize).saturating_add(bv_len);
    if offset > bin.len() || end > bin.len() {
        return Err(format!("accessor {accessor_idx} out of bounds"));
    }
    let stride = bv["byteStride"].as_u64().unwrap_or(0) as usize;
    Ok((acc, &bin[offset..end], count, stride))
}

fn read_f32_vec<const N: usize>(
    j: &Value,
    bin: &[u8],
    accessor_idx: usize,
) -> Result<Vec<[f32; N]>, String> {
    let (acc, data, count, stride) = accessor_slice(j, bin, accessor_idx)?;
    let comp = acc["componentType"].as_u64().unwrap_or(0);
    if comp != 5126 {
        return Err(format!("unexpected float componentType {comp}"));
    }
    let elem = N * 4;
    let step = if stride == 0 { elem } else { stride };
    if count > 0 && (count - 1).saturating_mul(step).saturating_add(elem) > data.len() {
        return Err(format!("accessor {accessor_idx} truncated"));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = i * step;
        let mut v = [0.0f32; N];
        for (k, slot) in v.iter_mut().enumerate() {
            let o = base + k * 4;
            *slot = f32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
        }
        out.push(v);
    }
    Ok(out)
}

fn read_indices(j: &Value, bin: &[u8], accessor_idx: usize) -> Result<Vec<u32>, String> {
    let (acc, data, count, stride) = accessor_slice(j, bin, accessor_idx)?;
    let comp = acc["componentType"].as_u64().unwrap_or(0);
    let elem = match comp {
        5121 => 1, // UNSIGNED_BYTE
        5123 => 2, // UNSIGNED_SHORT
        5125 => 4, // UNSIGNED_INT
        _ => return Err(format!("unexpected index componentType {comp}")),
    };
    let step = if stride == 0 { elem } else { stride };
    if count > 0 && (count - 1).saturating_mul(step).saturating_add(elem) > data.len() {
        return Err(format!("index accessor {accessor_idx} truncated"));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let o = i * step;
        let idx = match comp {
            5121 => u32::from(data[o]),
            5123 => u32::from(u16::from_le_bytes([data[o], data[o + 1]])),
            5125 => u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]),
            _ => unreachable!(),
        };
        out.push(idx);
    }
    Ok(out)
}

fn welded(p: &[V], r: f64) -> Vec<u32> {
    if r <= 0.0 || !r.is_finite() {
        return (0..p.len() as u32).collect();
    }
    let mut grid: HashMap<[i64; 3], Vec<u32>> = HashMap::new();
    let mut id = vec![0u32; p.len()];
    for (i, q) in p.iter().enumerate() {
        let c = [0, 1, 2].map(|k| (q[k] / r).floor().clamp(-1e12, 1e12) as i64);
        let mut found = None;
        'look: for d in 0..27 {
            let k = [c[0] + d / 9 - 1, c[1] + (d / 3) % 3 - 1, c[2] + d % 3 - 1];
            for &j in grid.get(&k).into_iter().flatten() {
                let e = sub(p[j as usize], *q);
                if dot(e, e) <= r * r {
                    found = Some(j);
                    break 'look;
                }
            }
        }
        match found {
            Some(j) => id[i] = id[j as usize],
            None => {
                id[i] = i as u32;
                grid.entry(c).or_default().push(i as u32);
            }
        }
    }
    id
}

fn edge_stats(tris: &[[u32; 3]], id: &[u32]) -> (usize, usize, usize) {
    let mut counts: HashMap<(u32, u32), (i32, u32)> = HashMap::new();
    for t in tris {
        for k in 0..3 {
            let (a, b) = (id[t[k] as usize], id[t[(k + 1) % 3] as usize]);
            if a == b {
                continue;
            }
            let key = (a.min(b), a.max(b));
            let entry = counts.entry(key).or_insert((0, 0));
            entry.0 += if a < b { 1 } else { -1 };
            entry.1 += 1;
        }
    }
    let open = counts.values().filter(|(bal, _)| *bal != 0).count();
    let non_manifold = counts.values().filter(|(_, total)| *total > 2).count();
    (open, non_manifold, counts.len())
}

fn signed_volume(positions: &[V], tris: &[[u32; 3]]) -> f64 {
    let mut sum = 0.0;
    for t in tris {
        let a = positions[t[0] as usize];
        let b = positions[t[1] as usize];
        let c = positions[t[2] as usize];
        sum += dot(a, cross(b, c));
    }
    sum / 6.0
}

/// Does segment `p q` pierce the strict interior of triangle `t` by more than `eps`?
fn pierces(p: V, q: V, t: &[V; 3], eps: f64) -> bool {
    let n = cross(sub(t[1], t[0]), sub(t[2], t[0]));
    let len = dot(n, n).sqrt();
    if len <= 0.0 {
        return false;
    }
    let n = n.map(|x| x / len);
    let (dp, dq) = (dot(sub(p, t[0]), n), dot(sub(q, t[0]), n));
    if !((dp > eps && dq < -eps) || (dp < -eps && dq > eps)) {
        return false;
    }
    let s = dp / (dp - dq);
    let x = [0, 1, 2].map(|i| p[i] + (q[i] - p[i]) * s);
    (0..3).all(|k| {
        let e = sub(t[(k + 1) % 3], t[k]);
        let inward = cross(n, e);
        let l = dot(inward, inward).sqrt();
        l > 0.0 && dot(sub(x, t[k]), inward) / l > eps
    })
}

/// Bounded x-sweep check for triangle self-intersections (folds) inside one mesh.
fn find_self_intersection(all_p: &[V], all_t: &[[u32; 3]], pos_id: &[u32], eps: f64) -> Option<String> {
    if all_t.len() < 2 || all_t.len() > 8_000 {
        return None;
    }
    let tris: Vec<[V; 3]> = all_t.iter().map(|t| t.map(|i| all_p[i as usize])).collect();
    let boxes: Vec<(V, V)> = tris
        .iter()
        .map(|t| {
            (
                [0, 1, 2].map(|i| t[0][i].min(t[1][i]).min(t[2][i])),
                [0, 1, 2].map(|i| t[0][i].max(t[1][i]).max(t[2][i])),
            )
        })
        .collect();
    let mut order: Vec<usize> = (0..tris.len()).collect();
    order.sort_by(|&a, &b| boxes[a].0[0].total_cmp(&boxes[b].0[0]));
    let mut looked = 0u64;
    let margin = eps * 2.0;
    for (k, &a) in order.iter().enumerate() {
        for &b in &order[k + 1..] {
            if boxes[b].0[0] > boxes[a].1[0] {
                break;
            }
            looked += 1;
            if looked > 2_000_000 {
                return None;
            }
            if (1..3).any(|i| boxes[a].0[i] > boxes[b].1[i] || boxes[b].0[i] > boxes[a].1[i]) {
                continue;
            }
            // Skip triangles that share a welded vertex
            let ta = all_t[a].map(|i| pos_id[i as usize]);
            let tb = all_t[b].map(|i| pos_id[i as usize]);
            if ta.iter().any(|va| tb.contains(va)) {
                continue;
            }
            let hit = |x: usize, y: usize| {
                (0..3).any(|e| {
                    let i = all_t[x][e] as usize;
                    let j = all_t[x][(e + 1) % 3] as usize;
                    pierces(all_p[i], all_p[j], &tris[y], margin)
                })
            };
            if hit(a, b) || hit(b, a) {
                return Some(format!("near {:?}", tris[a][0]));
            }
        }
    }
    None
}

fn collect_mesh_instances(j: &Value) -> Vec<(usize, DMat4)> {
    let mut out = Vec::new();
    let Some(nodes) = j["nodes"].as_array() else {
        return out;
    };
    let scene_idx = j["scene"].as_u64().unwrap_or(0) as usize;
    let roots: Vec<usize> = j["scenes"]
        .as_array()
        .and_then(|s| s.get(scene_idx))
        .and_then(|s| s["nodes"].as_array())
        .map(|a| a.iter().filter_map(|v| v.as_u64().map(|x| x as usize)).collect())
        .unwrap_or_else(|| (0..nodes.len()).collect());

    let mut stack: Vec<(usize, DMat4)> = roots.into_iter().map(|idx| (idx, DMat4::IDENTITY)).collect();
    let mut visited = 0usize;
    while let Some((idx, parent)) = stack.pop() {
        visited += 1;
        if visited > 100_000 {
            break;
        }
        let Some(node) = nodes.get(idx) else { continue };
        let world = parent * placed(node);
        if let Some(m_idx) = node["mesh"].as_u64() {
            out.push((m_idx as usize, world));
        }
        for ch in node["children"].as_array().into_iter().flatten() {
            if let Some(ci) = ch.as_u64() {
                stack.push((ci as usize, world));
            }
        }
    }
    out
}

/// Audits a raw GLB byte buffer and returns a summary plus any detected faults.
pub fn audit_glb(glb: &[u8], expect_closed: bool) -> (Option<GlbSummary>, Vec<Fault>) {
    let mut faults = Vec::new();
    if glb.len() < 20 {
        faults.push(("invalid_glb".into(), format!("GLB too short: {} bytes", glb.len())));
        return (None, faults);
    }
    let magic = &glb[0..4];
    if magic != b"glTF" {
        faults.push(("invalid_glb".into(), format!("bad magic: {magic:?}")));
        return (None, faults);
    }
    let version = u32::from_le_bytes(glb[4..8].try_into().unwrap());
    let total_len = u32::from_le_bytes(glb[8..12].try_into().unwrap()) as usize;
    if version != 2 || total_len != glb.len() {
        faults.push((
            "invalid_glb".into(),
            format!("version={version}, header_len={total_len}, actual_len={}", glb.len()),
        ));
        return (None, faults);
    }
    let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let json_type = &glb[16..20];
    if json_type != b"JSON" || 20 + json_len > glb.len() {
        faults.push(("invalid_glb".into(), "bad JSON chunk".into()));
        return (None, faults);
    }
    let j: Value = match serde_json::from_slice(&glb[20..20 + json_len]) {
        Ok(v) => v,
        Err(e) => {
            faults.push(("invalid_glb".into(), format!("invalid JSON: {e}")));
            return (None, faults);
        }
    };
    let bin_start = 20 + json_len;
    let bin: &[u8] = if bin_start + 8 <= glb.len() {
        let blen = u32::from_le_bytes(glb[bin_start..bin_start + 4].try_into().unwrap()) as usize;
        if &glb[bin_start + 4..bin_start + 8] == b"BIN\0" && bin_start + 8 + blen <= glb.len() {
            &glb[bin_start + 8..bin_start + 8 + blen]
        } else {
            &[]
        }
    } else {
        &[]
    };

    // Check accessor min/max for NaN/Inf
    for (ai, acc) in j["accessors"].as_array().into_iter().flatten().enumerate() {
        for key in ["min", "max"] {
            if let Some(arr) = acc[key].as_array() {
                if arr.iter().any(|v| v.as_f64().is_none_or(|x| !x.is_finite())) {
                    faults.push(("nan_inf".into(), format!("accessor {ai} {key} non-finite")));
                }
            }
        }
    }

    let instances = collect_mesh_instances(&j);
    let meshes = j["meshes"].as_array();

    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut tri_count = 0usize;

    // First compute world-space bounding box across all mesh instances
    let mut mesh_local_pos_cache: HashMap<usize, Vec<(Vec<[f32; 3]>, Option<Vec<u32>>)>> =
        HashMap::new();
    for (mi, mesh) in meshes.into_iter().flatten().enumerate() {
        let mut prim_data = Vec::new();
        for (pi, prim) in mesh["primitives"].as_array().into_iter().flatten().enumerate() {
            let mode = prim["mode"].as_u64().unwrap_or(4);
            if mode != 4 {
                continue;
            }
            let Some(pos_idx) = prim["attributes"]["POSITION"].as_u64() else {
                continue;
            };
            let pos = match read_f32_vec::<3>(&j, bin, pos_idx as usize) {
                Ok(v) => v,
                Err(e) => {
                    faults.push(("invalid_glb".into(), format!("mesh {mi} prim {pi} POS: {e}")));
                    continue;
                }
            };
            if pos.iter().flatten().any(|x| !x.is_finite()) {
                faults.push(("nan_inf".into(), format!("mesh {mi} prim {pi} POSITION NaN/Inf")));
                continue;
            }
            let indices = if let Some(ii) = prim["indices"].as_u64() {
                match read_indices(&j, bin, ii as usize) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        faults.push(("invalid_glb".into(), format!("mesh {mi} prim {pi} IND: {e}")));
                        continue;
                    }
                }
            } else {
                None
            };
            let idx_seq: Vec<u32> = indices
                .clone()
                .unwrap_or_else(|| (0..pos.len() as u32).collect());
            if idx_seq.iter().any(|&i| i as usize >= pos.len()) {
                faults.push(("invalid_glb".into(), format!("mesh {mi} prim {pi} index out of range")));
                continue;
            }
            let tris: Vec<[u32; 3]> = idx_seq
                .chunks_exact(3)
                .map(|c| [c[0], c[1], c[2]])
                .collect();
            tri_count += tris.len();

            if let Some(ni) = prim["attributes"]["NORMAL"].as_u64() {
                match read_f32_vec::<3>(&j, bin, ni as usize) {
                    Ok(norms) => {
                        if norms.iter().flatten().any(|x| !x.is_finite()) {
                            faults.push(("nan_inf".into(), format!("mesh {mi} prim {pi} NORMAL NaN/Inf")));
                        } else {
                            let mut bad_unit = 0usize;
                            let mut flipped = 0usize;
                            let mut far = 0.0f64;
                            let mut plo = [f64::MAX; 3];
                            let mut phi = [f64::MIN; 3];
                            let pf64: Vec<V> = pos.iter().map(|q| q.map(f64::from)).collect();
                            for q in &pf64 {
                                for k in 0..3 {
                                    plo[k] = plo[k].min(q[k]);
                                    phi[k] = phi[k].max(q[k]);
                                    far = far.max(q[k].abs());
                                }
                            }
                            let diag = {
                                let d = sub(phi, plo);
                                dot(d, d).sqrt()
                            };
                            let eps = (diag * 2e-6).max(far * 4e-7);
                            for t in &tris {
                                let v = t.map(|idx| pf64[idx as usize]);
                                let n = cross(sub(v[1], v[0]), sub(v[2], v[0]));
                                let len = dot(n, n).sqrt();
                                let longest = (0..3)
                                    .map(|k| dot(sub(v[(k + 1) % 3], v[k]), sub(v[(k + 1) % 3], v[k])))
                                    .fold(0.0, f64::max)
                                    .sqrt();
                                let real = len > longest * eps * 20.0;
                                for &vi in t {
                                    let Some(vn) = norms.get(vi as usize) else {
                                        bad_unit += 1;
                                        continue;
                                    };
                                    let vn = vn.map(f64::from);
                                    let l = dot(vn, vn).sqrt();
                                    if (l - 1.0).abs() > 0.02 {
                                        bad_unit += 1;
                                    } else if real && dot(vn, n) / len < -0.1 {
                                        flipped += 1;
                                    }
                                }
                            }
                            if bad_unit > 0 {
                                faults.push((
                                    "zero_normal".into(),
                                    format!("mesh {mi} prim {pi}: {bad_unit} non-unit/zero normals"),
                                ));
                            }
                            if flipped > 0 {
                                faults.push((
                                    "flipped_normal".into(),
                                    format!("mesh {mi} prim {pi}: {flipped} flipped corners"),
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        faults.push(("invalid_glb".into(), format!("mesh {mi} prim {pi} NORM: {e}")));
                    }
                }
            }
            if let Some(ti) = prim["attributes"]["TANGENT"].as_u64() {
                if let Ok(tans) = read_f32_vec::<4>(&j, bin, ti as usize) {
                    if tans.iter().flatten().any(|x| !x.is_finite()) {
                        faults.push(("nan_inf".into(), format!("mesh {mi} prim {pi} TANGENT NaN/Inf")));
                    } else if let Some(bad) = tans.iter().find(|t| {
                        let l = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
                        !((l - 1.0).abs() < 0.02 && (t[3].abs() - 1.0).abs() < 0.02)
                    }) {
                        faults.push(("bad_tangent".into(), format!("mesh {mi} prim {pi}: {bad:?}")));
                    }
                }
            }
            if let Some(ui) = prim["attributes"]["TEXCOORD_0"].as_u64() {
                if let Ok(uvs) = read_f32_vec::<2>(&j, bin, ui as usize) {
                    if uvs.iter().flatten().any(|x| !x.is_finite()) {
                        faults.push(("nan_inf".into(), format!("mesh {mi} prim {pi} UV NaN/Inf")));
                    }
                }
            }
            prim_data.push((pos, indices));
        }

        // Mesh-level topology check across all primitives of a mesh (multi-material parts share edges!)
        if expect_closed && !prim_data.is_empty() {
            let mut all_p: Vec<V> = Vec::new();
            let mut all_t: Vec<[u32; 3]> = Vec::new();
            let mut raw_p: Vec<[f32; 3]> = Vec::new();
            for (pos, ind) in &prim_data {
                let base = all_p.len() as u32;
                raw_p.extend_from_slice(pos);
                all_p.extend(pos.iter().map(|q| q.map(f64::from)));
                let seq: Vec<u32> = ind.clone().unwrap_or_else(|| (0..pos.len() as u32).collect());
                for c in seq.chunks_exact(3) {
                    all_t.push([base + c[0], base + c[1], base + c[2]]);
                }
            }
            if !all_t.is_empty() {
                let mut plo = [f64::MAX; 3];
                let mut phi = [f64::MIN; 3];
                let mut far = 0.0f64;
                for q in &all_p {
                    for k in 0..3 {
                        plo[k] = plo[k].min(q[k]);
                        phi[k] = phi[k].max(q[k]);
                        far = far.max(q[k].abs());
                    }
                }
                let d = sub(phi, plo);
                let eps = (dot(d, d).sqrt() * 2e-6).max(far * 4e-7);

                let mut first: HashMap<[u32; 3], u32> = HashMap::new();
                let exact_id: Vec<u32> = raw_p
                    .iter()
                    .enumerate()
                    .map(|(i, q)| *first.entry(q.map(|x| (x + 0.0).to_bits())).or_insert(i as u32))
                    .collect();
                let (mut open, mut nm, mut total_edges) = edge_stats(&all_t, &exact_id);
                let mut pos_id = exact_id;
                if open > 0 {
                    let wid = welded(&all_p, eps * 0.5);
                    let w = edge_stats(&all_t, &wid);
                    if w.0 < open {
                        open = w.0;
                        nm = w.1;
                        total_edges = w.2;
                        pos_id = wid;
                    }
                }
                if open > 0 {
                    faults.push((
                        "open_mesh".into(),
                        format!("mesh {mi}: {open} open edges of {total_edges}"),
                    ));
                }
                if nm > 0 {
                    faults.push((
                        "non_manifold".into(),
                        format!("mesh {mi}: {nm} edges with >2 incident tris"),
                    ));
                }
                if open == 0 {
                    let vol = signed_volume(&all_p, &all_t);
                    if !(vol > 0.0) {
                        faults.push((
                            "negative_volume".into(),
                            format!("mesh {mi}: signed volume {vol:e}"),
                        ));
                    }
                }
                if let Some(where_at) = find_self_intersection(&all_p, &all_t, &pos_id, eps) {
                    faults.push((
                        "self_intersect".into(),
                        format!("mesh {mi}: {where_at}"),
                    ));
                }
            }
        }
        mesh_local_pos_cache.insert(mi, prim_data);
    }

    // Apply world transforms for bounding box
    if instances.is_empty() {
        for prims in mesh_local_pos_cache.values() {
            for (pos, _) in prims {
                for q in pos {
                    for k in 0..3 {
                        let v = f64::from(q[k]);
                        lo[k] = lo[k].min(v);
                        hi[k] = hi[k].max(v);
                    }
                }
            }
        }
    } else {
        for (mi, world) in &instances {
            if let Some(prims) = mesh_local_pos_cache.get(mi) {
                for (pos, _) in prims {
                    for q in pos {
                        let wp = world.transform_point3(DVec3::from_array(q.map(f64::from))).to_array();
                        if wp.iter().any(|x| !x.is_finite()) {
                            faults.push(("nan_inf".into(), format!("mesh {mi} transformed pos NaN/Inf")));
                            continue;
                        }
                        for k in 0..3 {
                            lo[k] = lo[k].min(wp[k]);
                            hi[k] = hi[k].max(wp[k]);
                        }
                    }
                }
            }
        }
    }

    if !lo[0].is_finite() {
        lo = [0.0; 3];
        hi = [0.0; 3];
    }
    let size = [0, 1, 2].map(|k| (hi[k] - lo[k]).max(0.0));
    let summary = GlbSummary {
        triangle_count: tri_count,
        bbox_min: lo,
        bbox_max: hi,
        size,
    };
    (Some(summary), faults)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_test_glb(positions: &[[f32; 3]], normals: &[[f32; 3]], indices: &[u32]) -> Vec<u8> {
        let mut bin = Vec::new();
        let pos_off = 0usize;
        for p in positions {
            for v in p {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let norm_off = bin.len();
        for n in normals {
            for v in n {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let idx_off = bin.len();
        for i in indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let j = serde_json::json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0, "NORMAL": 1 },
                    "indices": 2,
                    "mode": 4
                }]
            }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": pos_off, "byteLength": norm_off - pos_off },
                { "buffer": 0, "byteOffset": norm_off, "byteLength": idx_off - norm_off },
                { "buffer": 0, "byteOffset": idx_off, "byteLength": indices.len() * 4 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": positions.len(), "type": "VEC3" },
                { "bufferView": 1, "componentType": 5126, "count": normals.len(), "type": "VEC3" },
                { "bufferView": 2, "componentType": 5125, "count": indices.len(), "type": "SCALAR" }
            ]
        });
        let mut jb = serde_json::to_vec(&j).unwrap();
        while jb.len() % 4 != 0 {
            jb.push(b' ');
        }
        let total = 12 + 8 + jb.len() + 8 + bin.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(jb.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&jb);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin);
        out
    }

    fn unit_cube() -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<u32>) {
        // 24 verts, outward CCW triangles for [0,1]x[0,2]x[0,3]
        let mut p = Vec::new();
        let mut n = Vec::new();
        let mut idx = Vec::new();
        let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
            ([0.0, 0.0, 1.0], [[0.0, 0.0, 3.0], [1.0, 0.0, 3.0], [1.0, 2.0, 3.0], [0.0, 2.0, 3.0]]),
            ([0.0, 0.0, -1.0], [[1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 2.0, 0.0], [1.0, 2.0, 0.0]]),
            ([1.0, 0.0, 0.0], [[1.0, 0.0, 3.0], [1.0, 0.0, 0.0], [1.0, 2.0, 0.0], [1.0, 2.0, 3.0]]),
            ([-1.0, 0.0, 0.0], [[0.0, 0.0, 0.0], [0.0, 0.0, 3.0], [0.0, 2.0, 3.0], [0.0, 2.0, 0.0]]),
            ([0.0, 1.0, 0.0], [[0.0, 2.0, 3.0], [1.0, 2.0, 3.0], [1.0, 2.0, 0.0], [0.0, 2.0, 0.0]]),
            ([0.0, -1.0, 0.0], [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 0.0, 3.0], [0.0, 0.0, 3.0]]),
        ];
        for (fnorm, quad) in faces {
            let b = p.len() as u32;
            for v in quad {
                p.push(v);
                n.push(fnorm);
            }
            idx.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
        }
        (p, n, idx)
    }

    #[test]
    fn valid_closed_box_passes_and_reports_exact_size() {
        let (p, n, i) = unit_cube();
        let glb = build_test_glb(&p, &n, &i);
        let (sum, faults) = audit_glb(&glb, true);
        assert!(faults.is_empty(), "unexpected faults: {faults:?}");
        let s = sum.unwrap();
        assert_eq!(s.triangle_count, 12);
        assert!((s.size[0] - 1.0).abs() < 1e-6);
        assert!((s.size[1] - 2.0).abs() < 1e-6);
        assert!((s.size[2] - 3.0).abs() < 1e-6);
    }

    #[test]
    fn detects_nan_open_and_inverted_winding() {
        let (mut p, n, mut i) = unit_cube();
        p[0][0] = f32::NAN;
        let glb = build_test_glb(&p, &n, &i);
        let (_, faults) = audit_glb(&glb, true);
        assert!(faults.iter().any(|f| f.0 == "nan_inf"));

        let (p2, n2, i2) = unit_cube();
        let open_glb = build_test_glb(&p2, &n2, &i2[..i2.len() - 3]);
        let (_, faults) = audit_glb(&open_glb, true);
        assert!(faults.iter().any(|f| f.0 == "open_mesh"));

        for t in i.chunks_exact_mut(3) {
            t.swap(1, 2);
        }
        let inv_glb = build_test_glb(&p2, &n2, &i);
        let (_, faults) = audit_glb(&inv_glb, true);
        assert!(faults.iter().any(|f| f.0 == "negative_volume"));
        assert!(faults.iter().any(|f| f.0 == "flipped_normal"));
    }

    #[test]
    fn detects_self_intersecting_triangles() {
        // Two crossing triangles (no shared vertices)
        let p = vec![
            [-1.0, 0.0, -1.0], [1.0, 0.0, -1.0], [0.0, 0.0, 1.0],
            [0.0, -1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.5],
        ];
        let n = vec![
            [0.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.0, 0.0],
            [1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 0.0, 0.0],
        ];
        let i = vec![0, 1, 2, 3, 4, 5];
        let glb = build_test_glb(&p, &n, &i);
        let (_, faults) = audit_glb(&glb, true);
        assert!(faults.iter().any(|f| f.0 == "self_intersect"), "expected self_intersect, got {faults:?}");
    }
}
