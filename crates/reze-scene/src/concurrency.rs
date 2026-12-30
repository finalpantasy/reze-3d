use crate::SceneData;
use reze_expr::ParamGraph;
use reze_protocol::Request;
use reze_types::{RezeError, RezeResult};
use std::collections::BTreeSet;

#[derive(Debug, Default)]
struct AccessSet {
    parts: BTreeSet<String>,
    meshes: BTreeSet<String>,
    mats: BTreeSet<String>,
    clips: BTreeSet<String>,
    texs: BTreeSet<String>,
    skels: BTreeSet<String>,
    global_required: bool,
}

fn collect_access_set(
    state: &SceneData,
    param_graph: &ParamGraph,
    req: &Request,
    out: &mut AccessSet,
) {
    match req {
        Request::Ping
        | Request::Stats
        | Request::BeginBatch
        | Request::Rollback
        | Request::Shutdown
        | Request::SetConfig { .. }
        | Request::SaveScene { .. }
        | Request::ExportGlb { .. }
        | Request::ExportLodChain { .. }
        | Request::BudgetAudit { .. }
        | Request::DiffScene { .. }
        | Request::QueryRaycast { .. } => {}
        Request::Undo | Request::Redo | Request::LoadScene { .. } | Request::ReplayLog { .. } | Request::Commit => {
            out.global_required = true;
        }
        Request::Batch { ops } | Request::BatchEx { ops, .. } => {
            for op in ops {
                collect_access_set(state, param_graph, op, out);
            }
        }
        Request::CreateImportedMaterial { material } => { out.mats.insert(material.id.clone()); }
        Request::CreateMaterial { id, texture_id, .. } => {
            out.mats.insert(id.clone());
            if let Some(tid) = texture_id {
                out.texs.insert(tid.clone());
            }
        }
        Request::CreateMaterialUpsert { id, texture_id, .. } => {
            out.mats.insert(id.clone());
            if let Some(tid) = texture_id {
                out.texs.insert(tid.clone());
            }
            if state.materials.contains_key(id) {
                for n in state.nodes.values() {
                    let uses_override = n.material_override.as_deref() == Some(id.as_str());
                    let uses_mesh_mat = n.material_override.is_none()
                        && n.mesh_id
                            .as_ref()
                            .and_then(|mid| state.meshes.get(mid))
                            .and_then(|m| m.material_id.as_deref())
                            == Some(id.as_str());
                    if uses_override || uses_mesh_mat {
                        out.parts.insert(n.id.clone());
                    }
                }
            }
        }
        Request::UpdateMaterial { id, patch } => {
            out.mats.insert(id.clone());
            if let Some(Some(tid)) = &patch.texture_id {
                out.texs.insert(tid.clone());
            }
        }
        Request::PbrPreset { id, .. } => {
            out.mats.insert(id.clone());
        }
        Request::CreateTexture { id, .. } | Request::UpdateTexture { id, .. } => {
            out.texs.insert(id.clone());
        }
        Request::CreateMesh { id, material_id, .. }
        | Request::CreateMeshEx { id, material_id, .. } => {
            out.meshes.insert(id.clone());
            if let Some(mid) = material_id {
                out.mats.insert(mid.clone());
            }
        }
        Request::CreateMeshUpsert {
            id,
            material_id,
            validate_only,
            ..
        } => {
            out.meshes.insert(id.clone());
            if let Some(mid) = material_id {
                out.mats.insert(mid.clone());
            }
            if !*validate_only && state.meshes.contains_key(id) {
                for n in state.nodes.values() {
                    if n.mesh_id.as_deref() == Some(id.as_str()) {
                        out.parts.insert(n.id.clone());
                    }
                }
            }
        }
        Request::EditMesh { id, .. } | Request::ApplyKernelSculpt { mesh_id: id } => {
            out.meshes.insert(id.clone());
            for n in state.nodes.values() {
                if n.mesh_id.as_deref() == Some(id.as_str()) {
                    out.parts.insert(n.id.clone());
                }
            }
        }
        Request::CreateNode {
            id,
            parent,
            mesh_id,
            material_override,
            ..
        } => {
            out.parts.insert(id.clone());
            if let Some(p) = parent {
                out.parts.insert(p.clone());
            }
            if let Some(mid) = mesh_id {
                out.meshes.insert(mid.clone());
            }
            if let Some(mat) = material_override {
                out.mats.insert(mat.clone());
            }
        }
        Request::CreateNodeEx {
            id,
            parent,
            mesh_id,
            material_override,
            attach,
            ..
        } => {
            out.parts.insert(id.clone());
            if let Some(p) = parent {
                out.parts.insert(p.clone());
            }
            if let Some(mid) = mesh_id {
                out.meshes.insert(mid.clone());
            }
            if let Some(mat) = material_override {
                out.mats.insert(mat.clone());
            }
            if let Some(att) = attach {
                out.parts.insert(att.to.clone());
                if let Some(tn) = state.nodes.get(&att.to) {
                    if let Some(ref tmid) = tn.mesh_id {
                        out.meshes.insert(tmid.clone());
                    }
                }
            }
        }
        Request::TransformNode { id, .. } => {
            out.parts.insert(id.clone());
        }
        Request::DeleteNode { id } => {
            out.parts.extend(state.subtree_ids(id));
            for (cid, clip) in &state.clips {
                if clip.tracks.iter().any(|t| out.parts.contains(&t.node_id)) {
                    out.clips.insert(cid.clone());
                }
            }
        }
        Request::ReparentNode { id, parent } => {
            out.parts.insert(id.clone());
            if let Some(p) = parent {
                out.parts.insert(p.clone());
            }
        }
        Request::Rig { cmd } => match cmd {
            reze_protocol::RigCmd::Skin { skeleton_id, nodes, .. } => {
                out.skels.insert(skeleton_id.clone());
                out.parts.extend(nodes.iter().cloned());
                out.meshes.extend(state.meshes.keys().cloned());
            }
            reze_protocol::RigCmd::ImportedMorphs { mesh_id, binding, .. } => {
                out.parts.insert(binding.node_id.clone());
                out.meshes.insert(mesh_id.clone());
                out.clips.extend(binding.tracks.iter().map(|t| t.clip.clone()));
            }
            reze_protocol::RigCmd::Morph { nodes, .. } => {
                out.parts.extend(nodes.iter().cloned());
                out.meshes.extend(state.meshes.keys().cloned());
            }
            reze_protocol::RigCmd::WeightEdits { skeleton_id, nodes, .. } => {
                out.skels.insert(skeleton_id.clone());
                out.parts.extend(nodes.iter().cloned());
                out.meshes.extend(state.meshes.keys().cloned());
            }
            reze_protocol::RigCmd::FaceShape { nodes, .. } => {
                out.parts.extend(nodes.iter().cloned());
                out.meshes.extend(state.meshes.keys().cloned());
            }
            reze_protocol::RigCmd::Blendshape { nodes, deformed_mesh, .. } => {
                out.parts.extend(nodes.iter().cloned());
                out.meshes.extend(state.meshes.keys().cloned());
                out.meshes.insert(deformed_mesh.clone());
            }
            reze_protocol::RigCmd::Binds { skeleton_id, .. } => {
                out.skels.insert(skeleton_id.clone());
            }
            reze_protocol::RigCmd::Flex { id, node, from, to, .. } => {
                out.skels.insert(id.clone());
                out.parts.extend([node, &from.node, &to.node].map(String::clone));
                out.meshes.extend(state.meshes.keys().cloned());
            }
            reze_protocol::RigCmd::Clip { clip_id, .. } => {
                out.clips.insert(clip_id.clone());
            }
        },
        Request::CreateSkeleton { id, .. } => {
            out.skels.insert(id.clone());
        }
        Request::BindSkin {
            node_id,
            mesh_id,
            skeleton_id,
            ..
        } => {
            out.parts.insert(node_id.clone());
            out.skels.insert(skeleton_id.clone());
            if let Some(mid) = mesh_id {
                out.meshes.insert(mid.clone());
            } else if let Some(n) = state.nodes.get(node_id) {
                if let Some(ref mid) = n.mesh_id {
                    out.meshes.insert(mid.clone());
                }
            }
        }
        Request::CreateClip { id, tracks, .. } | Request::CreateClipUpsert { id, tracks, .. } => {
            out.clips.insert(id.clone());
            for tr in tracks {
                if let Some((sid, _)) = tr.node_id.split_once("::") {
                    out.skels.insert(sid.to_string());
                } else {
                    out.parts.insert(tr.node_id.clone());
                }
            }
        }
        Request::UpdateClip { id, tracks, .. } => {
            out.clips.insert(id.clone());
            if let Some(trs) = tracks {
                for tr in trs {
                    if let Some((sid, _)) = tr.node_id.split_once("::") {
                        out.skels.insert(sid.to_string());
                    } else {
                        out.parts.insert(tr.node_id.clone());
                    }
                }
            }
        }
        Request::AttachLight { node, .. } | Request::AttachCamera { node, .. } => {
            out.parts.insert(node.clone());
        }
        Request::DeleteClip { id } => {
            out.clips.insert(id.clone());
        }
        Request::GenerateLodChain { mesh_id, .. } => {
            out.meshes.insert(mesh_id.clone());
        }
        Request::GenerateCollisionProxy {
            target,
            out_mesh_id,
            ..
        } => {
            if let Some(n) = state.nodes.get(target) {
                out.parts.insert(target.clone());
                if let Some(ref mid) = n.mesh_id {
                    out.meshes.insert(mid.clone());
                }
            } else {
                out.meshes.insert(target.clone());
            }
            if let Some(omid) = out_mesh_id {
                out.meshes.insert(omid.clone());
            }
        }
        Request::SnapContact {
            node_id, target, ..
        } => {
            out.parts.insert(node_id.clone());
            out.parts.insert(target.clone());
            if let Some(n) = state.nodes.get(node_id) {
                if let Some(ref mid) = n.mesh_id {
                    out.meshes.insert(mid.clone());
                }
            }
            if let Some(t) = state.nodes.get(target) {
                if let Some(ref mid) = t.mesh_id {
                    out.meshes.insert(mid.clone());
                }
            }
        }
        Request::QueryBbox { target: Some(t), .. }
        | Request::InspectPart { id: t }
        | Request::Inspect { target: Some(t) }
        | Request::InspectEx { target: Some(t), .. } => {
            if state.nodes.contains_key(t) {
                out.parts.insert(t.clone());
            } else if state.meshes.contains_key(t) {
                out.meshes.insert(t.clone());
            }
        }
        Request::QueryBbox { target: None, .. }
        | Request::Inspect { target: None }
        | Request::InspectEx { target: None, .. }
        | Request::RenderPreview { .. } => {
            out.global_required = true;
        }
        Request::QueryClearance { a, b, clip_id, .. } => {
            out.parts.insert(a.clone());
            out.parts.insert(b.clone());
            if let Some(cid) = clip_id {
                out.clips.insert(cid.clone());
            }
        }
        Request::SetParam { name, .. } => {
            for t in param_graph.affected_targets_transitive(&[name.clone()], &state.params) {
                if let Some(id) = t.strip_prefix("mesh:") {
                    out.meshes.insert(id.to_string());
                } else if let Some(id) = t.strip_prefix("node:") {
                    out.parts.insert(id.to_string());
                } else if let Some(id) = t.strip_prefix("mat:") {
                    out.mats.insert(id.to_string());
                }
            }
        }
        Request::SetParams { params } => {
            let names: Vec<String> = params.keys().cloned().collect();
            for t in param_graph.affected_targets_transitive(&names, &state.params) {
                if let Some(id) = t.strip_prefix("mesh:") {
                    out.meshes.insert(id.to_string());
                } else if let Some(id) = t.strip_prefix("node:") {
                    out.parts.insert(id.to_string());
                } else if let Some(id) = t.strip_prefix("mat:") {
                    out.mats.insert(id.to_string());
                }
            }
        }
        Request::PolarInstancedArray {
            id_prefix,
            parent,
            mesh_id,
            count,
            material_override,
            ..
        } => {
            for i in 0..*count {
                out.parts.insert(format!("{id_prefix}_{i}"));
            }
            if let Some(p) = parent {
                out.parts.insert(p.clone());
            }
            out.meshes.insert(mesh_id.clone());
            if let Some(mat) = material_override {
                out.mats.insert(mat.clone());
            }
        }
        Request::BoltCircle {
            id_prefix,
            parent,
            count,
            material_id,
            ..
        } => {
            out.meshes.insert(format!("{id_prefix}_bolt_mesh"));
            for i in 0..*count {
                out.parts.insert(format!("{id_prefix}_{i}"));
            }
            if let Some(p) = parent {
                out.parts.insert(p.clone());
            }
            if let Some(mat) = material_id {
                out.mats.insert(mat.clone());
            }
        }
        Request::HingeAssembly {
            id_prefix,
            parent,
            material_ear,
            material_pin,
            ..
        } => {
            insert_macro_prefix(state, out, id_prefix, parent.as_deref(), &[material_ear.as_deref(), material_pin.as_deref()]);
        }
        Request::TrunnionMount {
            id_prefix,
            parent,
            material_shaft,
            material_cap,
            ..
        } => {
            insert_macro_prefix(state, out, id_prefix, parent.as_deref(), &[material_shaft.as_deref(), material_cap.as_deref()]);
        }
        Request::RecessedBezel {
            id_prefix,
            parent,
            material_bezel,
            material_optic,
            ..
        } => {
            insert_macro_prefix(state, out, id_prefix, parent.as_deref(), &[material_bezel.as_deref(), material_optic.as_deref()]);
        }
        Request::BoltedFlange {
            id_prefix,
            parent,
            material_flange,
            material_bolt,
            ..
        } => {
            insert_macro_prefix(state, out, id_prefix, parent.as_deref(), &[material_flange.as_deref(), material_bolt.as_deref()]);
        }
        Request::CoiledHose {
            id_prefix,
            parent,
            material_hose,
            material_coupler,
            ..
        } => {
            insert_macro_prefix(state, out, id_prefix, parent.as_deref(), &[material_hose.as_deref(), material_coupler.as_deref()]);
        }
        Request::RouteCable {
            id_prefix,
            parent,
            material_hose,
            material_fitting,
            material_clip,
            ..
        } => {
            insert_macro_prefix(
                state,
                out,
                id_prefix,
                parent.as_deref(),
                &[
                    material_hose.as_deref(),
                    material_fitting.as_deref(),
                    material_clip.as_deref(),
                ],
            );
        }
        Request::BakeMeshTextures {
            mesh_id,
            out_texture_id,
            out_material_id,
            base_texture_id,
            ..
        } => {
            out.meshes.insert(mesh_id.clone());
            out.texs.insert(out_texture_id.clone());
            if let Some(om) = out_material_id {
                out.mats.insert(om.clone());
            }
            if let Some(bt) = base_texture_id {
                // An explicit base texture bypasses the mesh's material.
                out.texs.insert(bt.clone());
            } else if let Some(mat_id) = state.meshes.get(mesh_id)
                .and_then(|mesh| mesh.material_id.as_ref())
            {
                // The implicit bake reads material.base_color as a fallback
                // and material.texture_id to select a bound texture recipe.
                // Mirror tex_handler's lookup, including a missing texture ID.
                out.mats.insert(mat_id.clone());
                if let Some(texture_id) = state.materials.get(mat_id)
                    .and_then(|(_, mat)| mat.texture_id.as_ref())
                {
                    out.texs.insert(texture_id.clone());
                }
            }
        }
        Request::WheelAssembly {
            id_prefix,
            parent,
            material_tire,
            material_rim,
            material_lug,
            ..
        } => {
            insert_macro_prefix(
                state,
                out,
                id_prefix,
                parent.as_deref(),
                &[material_tire.as_deref(), material_rim.as_deref(), material_lug.as_deref()],
            );
        }
        Request::ClevisLinkage {
            id_prefix,
            parent,
            node_a,
            node_b,
            material_rod,
            material_pin,
            clip_id,
            rod_node_parent,
            ..
        } => {
            insert_macro_prefix(
                state,
                out,
                id_prefix,
                parent.as_deref(),
                &[material_rod.as_deref(), material_pin.as_deref()],
            );
            out.meshes.insert(format!("{id_prefix}_rod_mesh"));
            out.meshes.insert(format!("{id_prefix}_pin_mesh"));
            out.parts.insert(format!("{id_prefix}_rod"));
            out.parts.insert(format!("{id_prefix}_pin_a"));
            out.parts.insert(format!("{id_prefix}_pin_b"));
            if let Some(rp) = rod_node_parent {
                out.parts.insert(rp.clone());
            }
            if let Some(na) = node_a {
                out.parts.insert(na.clone());
            }
            if let Some(nb) = node_b {
                out.parts.insert(nb.clone());
            }
            if let Some(cid) = clip_id {
                out.clips.insert(cid.clone());
            }
        }
        Request::Solve2BoneIk {
            node_a,
            node_b,
            end_node,
            clip_id,
            ..
        } => {
            for t in [node_a, node_b, end_node].into_iter().flatten() {
                if let Some((sid, _)) = t.split_once("::") {
                    out.skels.insert(sid.to_string());
                } else {
                    out.parts.insert(t.clone());
                }
            }
            if let Some(cid) = clip_id {
                out.clips.insert(cid.clone());
            }
        }
        Request::ImportGlb { .. } | Request::ReloadKernel { .. } => {
            out.global_required = true;
        }
    }
}

fn insert_macro_prefix(
    state: &SceneData,
    out: &mut AccessSet,
    id_prefix: &str,
    parent: Option<&str>,
    mats: &[Option<&str>],
) {
    out.parts.insert(id_prefix.to_string());
    out.meshes.insert(id_prefix.to_string());
    let pfx = format!("{id_prefix}_");
    for k in state.nodes.keys() {
        if k == id_prefix || k.starts_with(&pfx) {
            out.parts.insert(k.clone());
        }
    }
    for k in state.meshes.keys() {
        if k == id_prefix || k.starts_with(&pfx) {
            out.meshes.insert(k.clone());
        }
    }
    if let Some(p) = parent {
        out.parts.insert(p.to_string());
    }
    for m in mats.iter().flatten() {
        out.mats.insert((*m).to_string());
    }
}

/// Optimistic concurrency & read/write-set conflict checks.
pub(crate) fn check_request_revision(
    state: &SceneData,
    param_graph: &ParamGraph,
    req: &Request,
    expected_rev: Option<u64>,
    base_rev: Option<u64>,
) -> RezeResult<()> {
    if let Some(exp) = expected_rev {
        if state.rev != exp {
            return Err(RezeError::stale(format!(
                "expected_rev {exp} does not match current rev {}",
                state.rev
            )));
        }
    }

    let Some(base) = base_rev else {
        return Ok(());
    };

    let mut access = AccessSet::default();
    collect_access_set(state, param_graph, req, &mut access);

    if access.global_required && state.rev > base {
        return Err(RezeError::stale(format!(
            "global scene rev {} > base_rev {base}",
            state.rev
        )));
    }

    for id in &access.parts {
        if let Some(&r) = state.part_revs.get(id) {
            if r > base {
                return Err(RezeError::stale(format!(
                    "conflict on part '{id}': entity rev {r} > base_rev {base}"
                )));
            }
        }
    }
    for id in &access.meshes {
        if let Some(&r) = state.mesh_revs.get(id) {
            if r > base {
                return Err(RezeError::stale(format!(
                    "conflict on mesh '{id}': entity rev {r} > base_rev {base}"
                )));
            }
        }
    }
    for id in &access.mats {
        if let Some(&r) = state.mat_revs.get(id) {
            if r > base {
                return Err(RezeError::stale(format!(
                    "conflict on material '{id}': entity rev {r} > base_rev {base}"
                )));
            }
        }
    }
    for id in &access.clips {
        if let Some(&r) = state.clip_revs.get(id) {
            if r > base {
                return Err(RezeError::stale(format!(
                    "conflict on clip '{id}': entity rev {r} > base_rev {base}"
                )));
            }
        }
    }
    for id in &access.texs {
        if let Some(&r) = state.tex_revs.get(id) {
            if r > base {
                return Err(RezeError::stale(format!(
                    "conflict on texture '{id}': entity rev {r} > base_rev {base}"
                )));
            }
        }
    }
    for id in &access.skels {
        if let Some(&r) = state.skel_revs.get(id) {
            if r > base {
                return Err(RezeError::stale(format!(
                    "conflict on skeleton '{id}': entity rev {r} > base_rev {base}"
                )));
            }
        }
    }

    Ok(())
}

/// Update per-entity revision maps by comparing `before` and `after` states.
pub(crate) fn update_entity_revs_from_diff(before: &SceneData, after: &mut SceneData) {
    let rev = after.rev;
    for (k, v) in &after.nodes {
        if before.nodes.get(k) != Some(v) {
            after.part_revs.insert(k.clone(), rev);
        }
    }
    for k in before.nodes.keys() {
        if !after.nodes.contains_key(k) {
            after.part_revs.insert(k.clone(), rev);
        }
    }

    for (k, v) in &after.meshes {
        let changed = match before.meshes.get(k) {
            Some(bv) => {
                bv.closed != v.closed
                    || bv.material_id != v.material_id
                    || bv.recipe != v.recipe
                    || !std::sync::Arc::ptr_eq(&bv.data, &v.data)
            }
            None => true,
        };
        if changed {
            after.mesh_revs.insert(k.clone(), rev);
        }
    }
    for k in before.meshes.keys() {
        if !after.meshes.contains_key(k) {
            after.mesh_revs.insert(k.clone(), rev);
        }
    }

    for (k, v) in &after.materials {
        if before.materials.get(k) != Some(v) {
            after.mat_revs.insert(k.clone(), rev);
        }
    }
    for k in before.materials.keys() {
        if !after.materials.contains_key(k) {
            after.mat_revs.insert(k.clone(), rev);
        }
    }

    for (k, v) in &after.clips {
        if before.clips.get(k) != Some(v) {
            after.clip_revs.insert(k.clone(), rev);
        }
    }
    for k in before.clips.keys() {
        if !after.clips.contains_key(k) {
            after.clip_revs.insert(k.clone(), rev);
        }
    }

    for (k, v) in &after.textures {
        let changed = match before.textures.get(k) {
            Some(bv) => bv.1 != v.1 || bv.2.content_hash != v.2.content_hash,
            None => true,
        };
        if changed {
            after.tex_revs.insert(k.clone(), rev);
        }
    }
    for k in before.textures.keys() {
        if !after.textures.contains_key(k) {
            after.tex_revs.insert(k.clone(), rev);
        }
    }

    for (k, v) in &after.skeletons {
        if before.skeletons.get(k) != Some(v) {
            after.skel_revs.insert(k.clone(), rev);
        }
    }
    for k in before.skeletons.keys() {
        if !after.skeletons.contains_key(k) {
            after.skel_revs.insert(k.clone(), rev);
        }
    }
}
