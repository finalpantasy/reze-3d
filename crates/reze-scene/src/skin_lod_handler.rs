use crate::{parse_rot, parse_scale, parse_vec3_len, MeshEntry, SceneStore};
use glam::{DMat4, DQuat, DVec3};
use reze_geom::collision::generate_collision_proxy;
use reze_geom::lod::generate_lod_chain;
use reze_ops::{CollisionProxyKind, GeomOp, LodConfig};
use reze_protocol::{BudgetLimits, JointInput, SkinBindMode};
use reze_types::{
    ErrorCode, ExportMeshEntry, ExportSceneView, JointDef, MeshData, MeshId, RezeError,
    RezeResult, SkelId, SkeletonDef,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::sync::Arc;

#[inline]
fn norm_f32(v: f32) -> f32 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

pub(crate) fn dmat4_to_f32_cols(m: DMat4) -> [f32; 16] {
    let c = m.to_cols_array();
    let mut out = [0.0f32; 16];
    for i in 0..16 {
        out[i] = norm_f32(c[i] as f32);
    }
    out
}

fn f32_cols_to_dmat4(c: &[f32; 16]) -> DMat4 {
    let mut d = [0.0f64; 16];
    for i in 0..16 {
        d[i] = c[i] as f64;
    }
    DMat4::from_cols_array(&d)
}

#[inline]
fn dist_sq_to_precomp_segment(p: DVec3, a: DVec3, ab: DVec3, inv_len_sq: f64) -> f64 {
    if inv_len_sq <= 0.0 {
        return (p - a).length_squared();
    }
    let t = ((p - a).dot(ab) * inv_len_sq).clamp(0.0, 1.0);
    (p - (a + ab * t)).length_squared()
}

pub(crate) fn handle_create_skeleton(
    store: &mut SceneStore,
    id: &str,
    joints: &[JointInput],
) -> RezeResult<()> {
    if id.trim().is_empty() {
        return Err(RezeError::invalid("skeleton id cannot be empty"));
    }
    if joints.is_empty() {
        return Err(RezeError::invalid("skeleton must contain at least one joint"));
    }
    if joints.len() > u16::MAX as usize {
        return Err(RezeError::invalid("skeleton joint count exceeds u16 limit"));
    }

    let mut name_to_idx: HashMap<String, usize> = HashMap::with_capacity(joints.len());
    for (idx, j) in joints.iter().enumerate() {
        if j.name.trim().is_empty() {
            return Err(RezeError::invalid("joint name cannot be empty"));
        }
        if name_to_idx.insert(j.name.clone(), idx).is_some() {
            return Err(RezeError::duplicate(format!(
                "duplicate joint name '{}' in skeleton '{id}'",
                j.name
            )));
        }
    }

    let mut parent_indices: Vec<Option<usize>> = Vec::with_capacity(joints.len());
    for (idx, j) in joints.iter().enumerate() {
        let p_idx = match j.parent.as_deref() {
            None => None,
            Some(pname) => {
                let pi = *name_to_idx.get(pname).ok_or_else(|| {
                    RezeError::not_found(format!(
                        "joint '{}' references unknown parent '{pname}'",
                        j.name
                    ))
                })?;
                if pi == idx {
                    return Err(RezeError::new(
                        ErrorCode::CycleDetected,
                        format!("joint '{}' cannot be its own parent", j.name),
                    ));
                }
                Some(pi)
            }
        };
        parent_indices.push(p_idx);
    }

    // Validate acyclic parent chains
    for i in 0..joints.len() {
        let mut cur = parent_indices[i];
        let mut steps = 0usize;
        while let Some(pi) = cur {
            steps += 1;
            if steps > joints.len() {
                return Err(RezeError::new(
                    ErrorCode::CycleDetected,
                    format!("cycle detected in skeleton '{id}' joint hierarchy"),
                ));
            }
            cur = parent_indices[pi];
        }
    }

    let mut locals: Vec<( [f64; 3], [f64; 4], [f64; 3], DMat4 )> = Vec::with_capacity(joints.len());
    for j in joints {
        let t = parse_vec3_len(&j.translation)?;
        let r = parse_rot(j.rotation.as_ref())?;
        let s = parse_scale(j.scale)?;
        let mat = DMat4::from_scale_rotation_translation(
            DVec3::from_array(s),
            DQuat::from_xyzw(r[0], r[1], r[2], r[3]),
            DVec3::from_array(t),
        );
        locals.push((t, r, s, mat));
    }

    fn resolve_world(
        idx: usize,
        parent_indices: &[Option<usize>],
        locals: &[([f64; 3], [f64; 4], [f64; 3], DMat4)],
        cache: &mut [Option<DMat4>],
    ) -> DMat4 {
        if let Some(m) = cache[idx] {
            return m;
        }
        let m = match parent_indices[idx] {
            Some(pi) => resolve_world(pi, parent_indices, locals, cache) * locals[idx].3,
            None => locals[idx].3,
        };
        cache[idx] = Some(m);
        m
    }

    let mut world_cache: Vec<Option<DMat4>> = vec![None; joints.len()];
    let mut joint_defs = Vec::with_capacity(joints.len());
    for (idx, j) in joints.iter().enumerate() {
        let world_m = resolve_world(idx, &parent_indices, &locals, &mut world_cache);
        if world_m.determinant().abs() < 1e-12 {
            return Err(RezeError::invalid(format!(
                "joint '{}' rest transform is singular",
                j.name
            )));
        }
        let ibm = world_m.inverse();
        joint_defs.push(JointDef {
            name: j.name.clone(),
            parent_index: parent_indices[idx],
            translation: locals[idx].0,
            rotation: locals[idx].1,
            scale: locals[idx].2,
            inverse_bind_matrix: dmat4_to_f32_cols(ibm),
            on_node: None,
        });
    }

    let handle = store.state.skel_ids.insert_with(id.to_string(), SkelId)?;
    store.state.skeletons.insert(
        id.to_string(),
        SkeletonDef {
            id: id.to_string(),
            handle,
            joints: joint_defs,
        },
    );
    store
        .state
        .skel_revs
        .insert(id.to_string(), store.state.rev + 1);
    Ok(())
}

pub(crate) fn handle_bind_skin(
    store: &mut SceneStore,
    node_id: &str,
    mesh_id: Option<&str>,
    skeleton_id: &str,
    mode: &SkinBindMode,
    changed_meshes: &mut Vec<String>,
    changed_nodes: &mut Vec<String>,
) -> RezeResult<()> {
    let skel = store
        .state
        .skeletons
        .get(skeleton_id)
        .ok_or_else(|| RezeError::not_found(format!("skeleton '{skeleton_id}' not found")))?
        .clone();

    let node_mesh_id = {
        let node = store
            .state
            .nodes
            .get(node_id)
            .ok_or_else(|| RezeError::not_found(format!("node '{node_id}' not found")))?;
        mesh_id
            .map(str::to_string)
            .or_else(|| node.mesh_id.clone())
            .ok_or_else(|| {
                RezeError::invalid(format!(
                    "bind_skin on node '{node_id}' requires a mesh_id"
                ))
            })?
    };

    let entry = store
        .state
        .meshes
        .get(&node_mesh_id)
        .ok_or_else(|| RezeError::not_found(format!("mesh '{node_mesh_id}' not found")))?;
    let mut mdata = (*entry.data).clone();
    let vcount = mdata.positions.len();
    let n_joints = skel.joints.len();

    let (joints_out, weights_out) = match mode {
        SkinBindMode::Explicit { joints, weights } => {
            if joints.len() != vcount || weights.len() != vcount {
                return Err(RezeError::invalid(format!(
                    "explicit skinning lengths (joints={}, weights={}) must match vertex count ({vcount})",
                    joints.len(),
                    weights.len()
                )));
            }
            let mut j_norm = Vec::with_capacity(vcount);
            let mut w_norm = Vec::with_capacity(vcount);
            for vi in 0..vcount {
                let mut js = joints[vi];
                let mut ws = weights[vi];
                // Explicit weights are relative. Even a very small positive
                // lane can move a vertex far if the joint has a long reach.
                // Four finite f32 values can exceed the range of an f32 sum.
                let mut sum = 0.0f64;
                for k in 0..4 {
                    if !ws[k].is_finite() || ws[k] < 0.0 {
                        return Err(RezeError::invalid(format!(
                            "explicit skin weight at vertex {vi} is invalid: {}",
                            ws[k]
                        )));
                    }
                    if ws[k] > 0.0 {
                        if (js[k] as usize) >= n_joints {
                            return Err(RezeError::invalid(format!(
                                "explicit joint index {} at vertex {vi} out of bounds ({n_joints})",
                                js[k]
                            )));
                        }
                        sum += f64::from(ws[k]);
                    } else {
                        ws[k] = 0.0;
                        js[k] = 0;
                    }
                }
                if sum == 0.0 {
                    return Err(RezeError::invalid(format!(
                        "explicit skin weights at vertex {vi} sum to zero"
                    )));
                }
                for k in 0..4 {
                    ws[k] = (f64::from(ws[k]) / sum) as f32;
                }
                j_norm.push(js);
                w_norm.push(ws);
            }
            (j_norm, w_norm)
        }
        SkinBindMode::AutoDistance {
            max_influences,
            falloff,
        } => {
            let max_inf = (*max_influences).clamp(1, 4) as usize;
            if !falloff.is_finite() || *falloff <= 0.0 {
                return Err(RezeError::invalid(format!(
                    "auto_distance falloff must be finite and > 0, got {falloff}"
                )));
            }

            let mut joint_pos = Vec::with_capacity(n_joints);
            let mut children: Vec<Vec<usize>> = vec![Vec::new(); n_joints];
            for (ji, j) in skel.joints.iter().enumerate() {
                let rest_world = f32_cols_to_dmat4(&j.inverse_bind_matrix).inverse();
                joint_pos.push(rest_world.w_axis.truncate());
                if let Some(pi) = j.parent_index {
                    children[pi].push(ji);
                }
            }

            // Precompute bone segments once outside the vertex loop
            struct Seg {
                a: DVec3,
                ab: DVec3,
                inv_len_sq: f64,
            }
            let mut segs: Vec<Seg> = Vec::with_capacity(n_joints);
            let mut joint_seg_ranges: Vec<(usize, usize)> = Vec::with_capacity(n_joints);
            for (ji, j) in skel.joints.iter().enumerate() {
                let start = segs.len();
                if !children[ji].is_empty() {
                    let a = joint_pos[ji];
                    for &ci in &children[ji] {
                        let ab = joint_pos[ci] - a;
                        let len_sq = ab.length_squared();
                        segs.push(Seg {
                            a,
                            ab,
                            inv_len_sq: if len_sq >= 1e-18 { 1.0 / len_sq } else { 0.0 },
                        });
                    }
                } else if let Some(pi) = j.parent_index {
                    let a = (joint_pos[pi] + joint_pos[ji]) * 0.5;
                    let ab = joint_pos[ji] - a;
                    let len_sq = ab.length_squared();
                    segs.push(Seg {
                        a,
                        ab,
                        inv_len_sq: if len_sq >= 1e-18 { 1.0 / len_sq } else { 0.0 },
                    });
                } else {
                    segs.push(Seg {
                        a: joint_pos[ji],
                        ab: DVec3::ZERO,
                        inv_len_sq: 0.0,
                    });
                }
                joint_seg_ranges.push((start, segs.len()));
            }

            let mut j_out = Vec::with_capacity(vcount);
            let mut w_out = Vec::with_capacity(vcount);
            let half_falloff = 0.5 * (*falloff as f64);
            let is_falloff_two = (*falloff - 2.0).abs() <= 1e-6;

            for p_arr in &mdata.positions {
                let p = DVec3::new(p_arr[0] as f64, p_arr[1] as f64, p_arr[2] as f64);
                // Track top max_inf (<= 4) smallest d_sq on stack (zero heap allocs, zero sort)
                let mut top = [(usize::MAX, f64::INFINITY); 4];
                let mut count = 0usize;

                for (ji, &(s0, s1)) in joint_seg_ranges.iter().enumerate() {
                    let mut min_d_sq = f64::INFINITY;
                    for seg in &segs[s0..s1] {
                        min_d_sq =
                            min_d_sq.min(dist_sq_to_precomp_segment(p, seg.a, seg.ab, seg.inv_len_sq));
                    }
                    if count < max_inf {
                        let mut pos = count;
                        while pos > 0 && min_d_sq < top[pos - 1].1 {
                            top[pos] = top[pos - 1];
                            pos -= 1;
                        }
                        top[pos] = (ji, min_d_sq);
                        count += 1;
                    } else if min_d_sq < top[max_inf - 1].1 {
                        let mut pos = max_inf - 1;
                        while pos > 0 && min_d_sq < top[pos - 1].1 {
                            top[pos] = top[pos - 1];
                            pos -= 1;
                        }
                        top[pos] = (ji, min_d_sq);
                    }
                }

                let mut js = [0u16; 4];
                let mut ws = [0.0f32; 4];
                if count > 0 {
                    // Shifted-exponent ratio relative to closest joint prevents Inf/Inf NaN at high falloff
                    let min_soft_sq = top[0].1 + 1e-4;
                    let mut rel_w = [0.0f64; 4];
                    let mut sum = 0.0f64;
                    for slot in 0..count {
                        let ratio = min_soft_sq / (top[slot].1 + 1e-4);
                        let w = if slot == 0 {
                            1.0
                        } else if is_falloff_two {
                            ratio
                        } else {
                            ratio.powf(half_falloff)
                        };
                        rel_w[slot] = w;
                        sum += w;
                    }
                    let mut norm_sum = 0.0f32;
                    for slot in 0..count {
                        js[slot] = top[slot].0 as u16;
                        ws[slot] = (rel_w[slot] / sum) as f32;
                        norm_sum += ws[slot];
                    }
                    if norm_sum > 0.0 {
                        for k in 0..count {
                            ws[k] /= norm_sum;
                        }
                    }
                } else {
                    js[0] = 0;
                    ws[0] = 1.0;
                }
                j_out.push(js);
                w_out.push(ws);
            }
            (j_out, w_out)
        }
    };

    mdata.joints = joints_out;
    mdata.weights = weights_out;
    mdata.validate()?;

    if let Some(entry) = store.state.meshes.get_mut(&node_mesh_id) {
        entry.data = Arc::new(mdata);
    }
    if let Some(node) = store.state.nodes.get_mut(node_id) {
        node.skin_id = Some(skeleton_id.to_string());
        if node.mesh_id.is_none() {
            node.mesh_id = Some(node_mesh_id.clone());
        }
    }

    store.state.dirty_meshes.insert(node_mesh_id.clone());
    store.state.dirty_nodes.insert(node_id.to_string());
    changed_meshes.push(node_mesh_id);
    changed_nodes.push(node_id.to_string());
    Ok(())
}

pub(crate) fn handle_generate_lod_chain(
    store: &mut SceneStore,
    mesh_id: &str,
    config: Option<&LodConfig>,
    out_prefix: Option<&str>,
    changed_meshes: &mut Vec<String>,
) -> RezeResult<serde_json::Value> {
    let entry = store
        .state
        .meshes
        .get(mesh_id)
        .ok_or_else(|| RezeError::not_found(format!("mesh '{mesh_id}' not found")))?
        .clone();

    let cfg = config.cloned().unwrap_or_default();
    let lods = generate_lod_chain(&entry.data, &cfg)?;
    let prefix = out_prefix.unwrap_or(mesh_id);
    let mut lod_summaries = Vec::with_capacity(lods.len());

    for (li, lod_data) in lods.into_iter().enumerate() {
        let lod_id = format!("{prefix}_lod{li}");
        let verts = lod_data.positions.len();
        let tris = lod_data.indices.len();
        let closed = lod_data.closed;
        let recipe = GeomOp::RawMesh {
            mesh: lod_data.clone(),
        };

        if let Some(existing) = store.state.meshes.get_mut(&lod_id) {
            existing.closed = closed;
            existing.recipe = recipe.into();
            existing.data = Arc::new(lod_data);
        } else {
            let handle = store.state.mesh_ids.insert_with(lod_id.clone(), MeshId)?;
            store.state.meshes.insert(
                lod_id.clone(),
                MeshEntry {
                    id: lod_id.clone(),
                    handle,
                    closed,
                    material_id: entry.material_id.clone(),
                    recipe: recipe.into(),
                    data: Arc::new(lod_data),
                },
            );
        }
        store.state.dirty_meshes.insert(lod_id.clone());
        changed_meshes.push(lod_id.clone());
        lod_summaries.push(json!({
            "id": lod_id,
            "level": li,
            "ratio": cfg.ratios[li],
            "vertices": verts,
            "triangles": tris,
        }));
    }

    Ok(json!({
        "mesh_id": mesh_id,
        "lods": lod_summaries,
    }))
}

pub(crate) fn handle_export_lod_chain(
    store: &SceneStore,
    out_dir: &str,
    stem: &str,
    ratios: Option<&[f32]>,
    target_error: Option<f32>,
    deterministic: bool,
) -> RezeResult<serde_json::Value> {
    let mut cfg = LodConfig::default();
    if let Some(rs) = ratios {
        cfg.ratios = rs.to_vec();
    }
    if let Some(te) = target_error {
        cfg.target_error = te;
    }

    let out_dir_path = Path::new(out_dir);
    fs::create_dir_all(out_dir_path).map_err(|e| RezeError::io(e.to_string()))?;

    // Pre-generate LOD meshes for every mesh in the scene
    let mut mesh_lods: BTreeMap<String, (MeshId, Option<String>, Vec<MeshData>)> = BTreeMap::new();
    for (mid, entry) in &store.state.meshes {
        let lods = generate_lod_chain(&entry.data, &cfg)?;
        mesh_lods.insert(
            mid.clone(),
            (entry.handle, entry.material_id.clone(), lods),
        );
    }

    let materials_vec: Vec<_> = store.state.materials.values().map(|(id, m)| (*id, m)).collect();
    let textures_vec: Vec<_> = store
        .state
        .textures
        .iter()
        .map(|(k, (_, _, maps))| (k.as_str(), &**maps))
        .collect();
    let nodes_vec: Vec<_> = store.state.nodes.values().collect();
    let skeletons_vec: Vec<_> = store
        .state
        .skeletons
        .values()
        .map(|s| (s.handle, s))
        .collect();
    let clips_vec: Vec<_> = store.state.clips.values().collect();

    let mut level_entries = Vec::with_capacity(cfg.ratios.len());

    for (li, &ratio) in cfg.ratios.iter().enumerate() {
        let meshes_view: Vec<ExportMeshEntry<'_>> = mesh_lods
            .iter()
            .map(|(mid, (handle, mat_id, lods))| ExportMeshEntry {
                id: mid.as_str(),
                handle: *handle,
                material_id: mat_id.as_deref(),
                data: &lods[li],
            })
            .collect();

        let total_tris: usize = store
            .state
            .nodes
            .values()
            .filter_map(|n| n.mesh_id.as_ref())
            .filter_map(|mid| mesh_lods.get(mid))
            .map(|(_, _, lods)| lods[li].indices.len())
            .sum();

        let view = ExportSceneView {
            materials: materials_vec.clone(),
            textures: textures_vec.clone(),
            meshes: meshes_view,
            nodes: nodes_vec.clone(),
            skeletons: skeletons_vec.clone(),
            clips: clips_vec.clone(),
            attached: Some(&store.state.attached),
        };

        let bytes = reze_export::export_glb_bytes(&view, deterministic)?;
        let glb_path = out_dir_path.join(format!("{stem}_lod{li}.glb"));
        reze_files::write(&glb_path, &bytes).map_err(|e| RezeError::io(e.to_string()))?;

        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let sha = format!("{:x}", hasher.finalize());

        level_entries.push(json!({
            "level": li,
            "ratio": ratio,
            "path": glb_path.display().to_string(),
            "bytes": bytes.len(),
            "sha256": sha,
            "total_triangles": total_tris,
        }));
    }

    let manifest = json!({
        "stem": stem,
        "ratios": cfg.ratios,
        "target_error": cfg.target_error,
        "lock_borders": cfg.lock_borders,
        "levels": level_entries,
    });
    let manifest_path = out_dir_path.join(format!("{stem}_lod_manifest.json"));
    let manifest_txt = serde_json::to_string_pretty(&manifest)
        .map_err(|e| RezeError::io(e.to_string()))?;
    reze_files::write(&manifest_path, manifest_txt).map_err(|e| RezeError::io(e.to_string()))?;

    Ok(json!({
        "manifest_path": manifest_path.display().to_string(),
        "manifest": manifest,
    }))
}

fn gather_target_mesh(store: &SceneStore, target: &str) -> RezeResult<MeshData> {
    if let Some(m) = store.state.meshes.get(target) {
        return Ok((*m.data).clone());
    }
    if !store.state.nodes.contains_key(target) {
        return Err(RezeError::not_found(format!(
            "collision target '{target}' not found as mesh or node"
        )));
    }

    let world_mats = store.compute_world_matrices();
    let root_wm = world_mats.get(target).copied().unwrap_or(DMat4::IDENTITY);
    let inv_root = root_wm.inverse();

    // Collect target node + all descendants in O(N)
    let mut children_map: HashMap<&str, Vec<&str>> = HashMap::new();
    for n in store.state.nodes.values() {
        if let Some(ref pid) = n.parent {
            children_map.entry(pid.as_str()).or_default().push(n.id.as_str());
        }
    }
    let mut subtree = vec![target.to_string()];
    let mut i = 0;
    while i < subtree.len() {
        if let Some(kids) = children_map.get(subtree[i].as_str()) {
            for &kid in kids {
                subtree.push(kid.to_string());
            }
        }
        i += 1;
    }

    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();

    for nid in &subtree {
        if let Some(n) = store.state.nodes.get(nid) {
            if let Some(ref mid) = n.mesh_id {
                if let Some(m) = store.state.meshes.get(mid) {
                    let wm = world_mats.get(nid).copied().unwrap_or(DMat4::IDENTITY);
                    let rel = if nid == target && subtree.len() == 1 {
                        DMat4::IDENTITY
                    } else {
                        inv_root * wm
                    };
                    let base = positions.len() as u32;
                    for p in &m.data.positions {
                        let tp = rel.transform_point3(DVec3::new(
                            p[0] as f64,
                            p[1] as f64,
                            p[2] as f64,
                        ));
                        positions.push([tp.x as f32, tp.y as f32, tp.z as f32]);
                    }
                    for nrm in &m.data.normals {
                        let tn = rel
                            .transform_vector3(DVec3::new(
                                nrm[0] as f64,
                                nrm[1] as f64,
                                nrm[2] as f64,
                            ))
                            .normalize_or_zero();
                        normals.push(if tn.length_squared() > 1e-12 {
                            [tn.x as f32, tn.y as f32, tn.z as f32]
                        } else {
                            [0.0, 1.0, 0.0]
                        });
                    }
                    uvs.extend_from_slice(&m.data.uvs);
                    let det_neg = rel.determinant() < 0.0;
                    for tri in &m.data.indices {
                        if det_neg {
                            indices.push([base + tri[0], base + tri[2], base + tri[1]]);
                        } else {
                            indices.push([base + tri[0], base + tri[1], base + tri[2]]);
                        }
                    }
                }
            }
        }
    }

    if positions.is_empty() || indices.is_empty() {
        return Err(RezeError::geom(format!(
            "collision target node '{target}' has no mesh geometry"
        )));
    }

    let mat_slots = vec![0; indices.len()];
    Ok(MeshData {
        positions,
        indices,
        normals,
        uvs,
        mat_slots,
        closed: false,
        ..Default::default()
    })
}

pub(crate) fn handle_generate_collision_proxy(
    store: &mut SceneStore,
    target: &str,
    kind: CollisionProxyKind,
    out_mesh_id: Option<&str>,
    changed_meshes: &mut Vec<String>,
) -> RezeResult<serde_json::Value> {
    let input = gather_target_mesh(store, target)?;
    let proxy = generate_collision_proxy(&input, kind)?;
    let proxy_id = out_mesh_id
        .map(str::to_string)
        .unwrap_or_else(|| format!("{target}_collision"));

    let verts = proxy.positions.len();
    let tris = proxy.indices.len();
    let vol = proxy.signed_volume();
    let recipe = GeomOp::RawMesh {
        mesh: proxy.clone(),
    };

    if let Some(existing) = store.state.meshes.get_mut(&proxy_id) {
        existing.closed = true;
        existing.recipe = recipe.into();
        existing.data = Arc::new(proxy);
    } else {
        let handle = store.state.mesh_ids.insert_with(proxy_id.clone(), MeshId)?;
        store.state.meshes.insert(
            proxy_id.clone(),
            MeshEntry {
                id: proxy_id.clone(),
                handle,
                closed: true,
                material_id: None,
                recipe: recipe.into(),
                data: Arc::new(proxy),
            },
        );
    }
    store.state.dirty_meshes.insert(proxy_id.clone());
    changed_meshes.push(proxy_id.clone());

    Ok(json!({
        "mesh_id": proxy_id,
        "target": target,
        "kind": kind,
        "vertices": verts,
        "triangles": tris,
        "signed_volume": vol,
    }))
}

pub(crate) fn handle_budget_audit(
    store: &SceneStore,
    limits: Option<&BudgetLimits>,
) -> RezeResult<serde_json::Value> {
    let mut unique_mesh_ids: BTreeSet<String> = BTreeSet::new();
    let mut unique_draw_batches: BTreeSet<(String, Option<String>)> = BTreeSet::new();
    let mut mesh_instances = 0usize;
    let mut total_triangles = 0usize;

    for node in store.state.nodes.values() {
        let Some(ref mid) = node.mesh_id else {
            continue;
        };
        let Some(entry) = store.state.meshes.get(mid) else {
            continue;
        };
        mesh_instances += 1;
        total_triangles += entry.data.indices.len();
        unique_mesh_ids.insert(mid.clone());
        let eff_mat = node
            .material_override
            .clone()
            .or_else(|| entry.material_id.clone());
        unique_draw_batches.insert((mid.clone(), eff_mat));
    }

    let unique_meshes = unique_mesh_ids.len();
    let draw_calls = unique_draw_batches.len();
    let instanced_draws_saved = mesh_instances.saturating_sub(draw_calls);

    let mut vertex_vram_bytes = 0usize;
    let mut index_vram_bytes = 0usize;
    for mid in &unique_mesh_ids {
        if let Some(entry) = store.state.meshes.get(mid) {
            let d = &entry.data;
            let mut stride = 12 + 12 + 8; // pos + normal + uv
            if !d.tangents.is_empty() {
                stride += 16;
            }
            if !d.joints.is_empty() {
                stride += 8 + 16; // JOINTS_0 (u16x4) + WEIGHTS_0 (f32x4)
            }
            vertex_vram_bytes += d.positions.len() * stride;
            index_vram_bytes += d.indices.len() * 3 * 4;
        }
    }

    let mut texture_vram_bytes = 0usize;
    let mut png_payload_bytes = 0usize;
    for (_tid, tdef, maps) in store.state.textures.values() {
        let px = (tdef.size as usize) * (tdef.size as usize);
        // 3 RGBA8 maps (albedo, normal, orm)
        texture_vram_bytes += px * 4 * 3;
        png_payload_bytes +=
            maps.albedo_png.len() + maps.normal_png.len() + maps.orm_png.len();
    }

    let total_vram_bytes = vertex_vram_bytes + index_vram_bytes + texture_vram_bytes;
    let mut violations: Vec<String> = Vec::new();
    if let Some(lim) = limits {
        if let Some(max_dc) = lim.max_draw_calls {
            if draw_calls > max_dc {
                violations.push(format!("draw_calls {draw_calls} > max_draw_calls {max_dc}"));
            }
        }
        if let Some(max_tris) = lim.max_triangles {
            if total_triangles > max_tris {
                violations.push(format!(
                    "total_triangles {total_triangles} > max_triangles {max_tris}"
                ));
            }
        }
        if let Some(max_vram) = lim.max_vram_bytes {
            if total_vram_bytes > max_vram {
                violations.push(format!(
                    "total_vram_bytes {total_vram_bytes} > max_vram_bytes {max_vram}"
                ));
            }
        }
        if let Some(max_png) = lim.max_png_bytes {
            if png_payload_bytes > max_png {
                violations.push(format!(
                    "png_payload_bytes {png_payload_bytes} > max_png_bytes {max_png}"
                ));
            }
        }
    }

    Ok(json!({
        "draw_calls": draw_calls,
        "unique_meshes": unique_meshes,
        "mesh_instances": mesh_instances,
        "instanced_draws_saved": instanced_draws_saved,
        "total_triangles": total_triangles,
        "vertex_vram_bytes": vertex_vram_bytes,
        "index_vram_bytes": index_vram_bytes,
        "texture_vram_bytes": texture_vram_bytes,
        "total_vram_bytes": total_vram_bytes,
        "png_payload_bytes": png_payload_bytes,
        "passed": violations.is_empty(),
        "violations": violations,
    }))
}

#[cfg(test)]
mod tests {
    use crate::SceneStore;
    use reze_ops::{CollisionProxyKind, GeomOp, LodConfig};
    use reze_protocol::{BudgetLimits, JointInput, Request, SkinBindMode};
    use reze_types::{ClipInterpolation, ClipKeyframe, ClipPath, ClipTrack};

    #[test]
    fn skeleton_skinning_clip_lods_collision_and_budget_audit() {
        let mut store = SceneStore::new();
        assert!(store
            .apply(Request::CreateMesh {
                id: "hose_m".into(),
                closed: true,
                recipe: GeomOp::Cylinder {
                    r: 0.03.into(),
                    h: 0.8.into(),
                    segs: 12,
                },
                material_id: None,
            })
            .ok);
        assert!(store
            .apply(Request::CreateNode {
                id: "hose".into(),
                parent: None,
                pivot: [0.0.into(), 0.0.into(), 0.0.into()],
                translation: [0.0.into(), 0.0.into(), 0.0.into()],
                rotation: None,
                scale: [1.0; 3],
                mesh_id: Some("hose_m".into()),
                material_override: None,
            })
            .ok);

        // Cyclic skeleton fails closed
        let bad_skel = store.apply(Request::CreateSkeleton {
            id: "bad".into(),
            joints: vec![
                JointInput {
                    name: "a".into(),
                    parent: Some("b".into()),
                    translation: [0.0.into(), 0.0.into(), 0.0.into()],
                    rotation: None,
                    scale: [1.0; 3],
                },
                JointInput {
                    name: "b".into(),
                    parent: Some("a".into()),
                    translation: [0.0.into(), 0.0.into(), 0.0.into()],
                    rotation: None,
                    scale: [1.0; 3],
                },
            ],
        });
        assert!(!bad_skel.ok);

        // Valid 3-joint skeleton
        let skel_resp = store.apply(Request::CreateSkeleton {
            id: "hose_rig".into(),
            joints: vec![
                JointInput {
                    name: "j0".into(),
                    parent: None,
                    translation: [0.0.into(), (-0.4).into(), 0.0.into()],
                    rotation: None,
                    scale: [1.0; 3],
                },
                JointInput {
                    name: "j1".into(),
                    parent: Some("j0".into()),
                    translation: [0.0.into(), 0.4.into(), 0.0.into()],
                    rotation: None,
                    scale: [1.0; 3],
                },
                JointInput {
                    name: "j2".into(),
                    parent: Some("j1".into()),
                    translation: [0.0.into(), 0.4.into(), 0.0.into()],
                    rotation: None,
                    scale: [1.0; 3],
                },
            ],
        });
        assert!(skel_resp.ok, "{:?}", skel_resp.message);

        let bind_resp = store.apply(Request::BindSkin {
            node_id: "hose".into(),
            mesh_id: None,
            skeleton_id: "hose_rig".into(),
            mode: SkinBindMode::AutoDistance {
                max_influences: 4,
                falloff: 2.0,
            },
        });
        assert!(bind_resp.ok, "{:?}", bind_resp.message);
        let bound_mesh = &store.state.meshes["hose_m"].data;
        assert_eq!(bound_mesh.joints.len(), bound_mesh.positions.len());
        for w in &bound_mesh.weights {
            let s: f32 = w.iter().sum();
            assert!((s - 1.0).abs() < 1e-4, "weights sum {s}");
        }

        // Clip targeting skeleton joint passes validation
        let clip_resp = store.apply(Request::CreateClip {
            id: "flex".into(),
            duration_s: 1.0,
            tracks: vec![ClipTrack {
                node_id: "hose_rig::j1".into(),
                path: ClipPath::Rotation,
                interpolation: ClipInterpolation::Linear,
                keyframes: vec![
                    ClipKeyframe {
                        time_s: 0.0,
                        value: vec![0.0, 0.0, 0.0, 1.0],
                    },
                    ClipKeyframe {
                        time_s: 1.0,
                        value: vec![0.0, 0.0, 0.258819, 0.9659258],
                    },
                ],
            }],
        });
        assert!(clip_resp.ok, "{:?}", clip_resp.message);

        // Instanced wheel mesh + collision + LODs + budget audit
        assert!(store
            .apply(Request::CreateMesh {
                id: "wheel_m".into(),
                closed: true,
                recipe: GeomOp::Cylinder {
                    r: 0.5.into(),
                    h: 0.3.into(),
                    segs: 24,
                },
                material_id: None,
            })
            .ok);
        for i in 0..10 {
            assert!(store
                .apply(Request::CreateNode {
                    id: format!("wheel_{i}"),
                    parent: None,
                    pivot: [0.0.into(), 0.0.into(), 0.0.into()],
                    translation: [(i as f64 * 1.2).into(), 0.0.into(), 0.0.into()],
                    rotation: None,
                    scale: [1.0; 3],
                    mesh_id: Some("wheel_m".into()),
                    material_override: None,
                })
                .ok);
        }

        let lod_resp = store.apply(Request::GenerateLodChain {
            mesh_id: "wheel_m".into(),
            config: Some(LodConfig::default()),
            out_prefix: None,
        });
        assert!(lod_resp.ok, "{:?}", lod_resp.message);
        assert!(store.state.meshes.contains_key("wheel_m_lod2"));

        let col_resp = store.apply(Request::GenerateCollisionProxy {
            target: "wheel_m".into(),
            kind: CollisionProxyKind::Auto,
            out_mesh_id: Some("wheel_col".into()),
        });
        assert!(col_resp.ok, "{:?}", col_resp.message);
        assert!(store.state.meshes["wheel_col"].data.signed_volume() > 0.0);

        let audit = store.apply(Request::BudgetAudit {
            limits: Some(BudgetLimits {
                max_draw_calls: Some(5),
                max_triangles: Some(10000),
                max_vram_bytes: Some(1_000_000),
                max_png_bytes: Some(1_000_000),
            }),
        });
        assert!(audit.ok);
        let d = audit.data.unwrap();
        assert_eq!(d["unique_meshes"], 2);
        assert_eq!(d["mesh_instances"], 11);
        assert_eq!(d["draw_calls"], 2);
        assert_eq!(d["instanced_draws_saved"], 9);
        assert_eq!(d["passed"], true);
    }

    #[test]
    fn high_falloff_zero_distance_weights_stay_finite() {
        let mut store = SceneStore::new();
        assert!(store
            .apply(Request::CreateMesh {
                id: "box_m".into(),
                closed: true,
                recipe: GeomOp::Box {
                    w: 1.0.into(),
                    h: 1.0.into(),
                    d: 1.0.into(),
                    segs: [1, 1, 1],
                },
                material_id: None,
            })
            .ok);
        assert!(store
            .apply(Request::CreateNode {
                id: "box_n".into(),
                parent: None,
                pivot: [0.0.into(), 0.0.into(), 0.0.into()],
                translation: [0.0.into(), 0.0.into(), 0.0.into()],
                rotation: None,
                scale: [1.0; 3],
                mesh_id: Some("box_m".into()),
                material_override: None,
            })
            .ok);
        assert!(store
            .apply(Request::CreateSkeleton {
                id: "rig".into(),
                joints: vec![
                    JointInput {
                        name: "j0".into(),
                        parent: None,
                        translation: [0.5.into(), 0.5.into(), 0.5.into()],
                        rotation: None,
                        scale: [1.0; 3],
                    },
                    JointInput {
                        name: "j1".into(),
                        parent: Some("j0".into()),
                        translation: [0.0.into(), 1.0.into(), 0.0.into()],
                        rotation: None,
                        scale: [1.0; 3],
                    },
                ],
            })
            .ok);
        let resp = store.apply(Request::BindSkin {
            node_id: "box_n".into(),
            mesh_id: None,
            skeleton_id: "rig".into(),
            mode: SkinBindMode::AutoDistance {
                max_influences: 4,
                falloff: 250.0,
            },
        });
        assert!(resp.ok, "{:?}", resp.message);
        for w in &store.state.meshes["box_m"].data.weights {
            let sum: f32 = w.iter().sum();
            assert!(
                w.iter().all(|x| x.is_finite()) && (sum - 1.0).abs() < 1e-4,
                "invalid weights {w:?}"
            );
        }
    }
}
