use crate::{SceneData, SceneStore};
use glam::{DMat3, DMat4, DQuat, DVec3};
use reze_types::units::{normalize_f64, normalize_quat};
use reze_types::{
    ClipDef, ClipInterpolation, ClipKeyframe, ClipPath, ClipTrack, RezeError, RezeResult,
    ScalarInput, SkeletonDef,
};
use serde_json::json;
use std::collections::BTreeMap;

#[inline]
fn safe_normalize_quat(q: DQuat) -> DQuat {
    let lsq = q.length_squared();
    if lsq.is_finite() && lsq > 1e-24 {
        q.normalize()
    } else {
        DQuat::IDENTITY
    }
}

#[derive(Clone, Debug)]
enum IkTarget {
    Node(String),
    Joint {
        skel_id: String,
        joint_idx: usize,
        full_id: String,
    },
}

fn parse_ik_target(state: &SceneData, raw: &str) -> RezeResult<IkTarget> {
    if let Some((sid, jname)) = raw.split_once("::") {
        let sk = state
            .skeletons
            .get(sid)
            .ok_or_else(|| RezeError::not_found(format!("skeleton '{sid}' not found")))?;
        let jidx = sk
            .joints
            .iter()
            .position(|j| j.name == jname)
            .ok_or_else(|| {
                RezeError::not_found(format!("joint '{jname}' not found in skeleton '{sid}'"))
            })?;
        Ok(IkTarget::Joint {
            skel_id: sid.to_string(),
            joint_idx: jidx,
            full_id: raw.to_string(),
        })
    } else {
        if !state.nodes.contains_key(raw) {
            return Err(RezeError::not_found(format!("node '{raw}' not found")));
        }
        Ok(IkTarget::Node(raw.to_string()))
    }
}

pub(crate) fn eval_clip_trs_local(
    target_id: &str,
    base_t: DVec3,
    base_r: DQuat,
    base_s: DVec3,
    clip: Option<&ClipDef>,
    time_s: f64,
) -> (DVec3, DQuat, DVec3) {
    let mut t = base_t;
    let mut r = base_r;
    let mut s = base_s;
    let Some(clip) = clip else {
        return (t, r, s);
    };
    let clamped_t = time_s.clamp(0.0, clip.duration_s.max(0.0));
    for tr in &clip.tracks {
        if tr.node_id != target_id || tr.keyframes.is_empty() {
            continue;
        }
        let kfs = &tr.keyframes;
        let idx = if clamped_t <= kfs[0].time_s || kfs.len() == 1 {
            0
        } else if clamped_t >= kfs[kfs.len() - 1].time_s {
            kfs.len() - 1
        } else {
            kfs.partition_point(|k| k.time_s <= clamped_t)
                .saturating_sub(1)
        };
        let next = (idx + 1).min(kfs.len() - 1);
        let alpha = if tr.interpolation == ClipInterpolation::Step || next == idx {
            0.0
        } else {
            let dt = kfs[next].time_s - kfs[idx].time_s;
            if dt > 1e-12 {
                ((clamped_t - kfs[idx].time_s) / dt).clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        let v0 = &kfs[idx].value;
        let v1 = &kfs[next].value;
        match tr.path {
            ClipPath::Translation if v0.len() >= 3 && v1.len() >= 3 => {
                t = DVec3::new(v0[0], v0[1], v0[2])
                    .lerp(DVec3::new(v1[0], v1[1], v1[2]), alpha);
            }
            ClipPath::Scale if v0.len() >= 3 && v1.len() >= 3 => {
                s = DVec3::new(v0[0], v0[1], v0[2])
                    .lerp(DVec3::new(v1[0], v1[1], v1[2]), alpha);
            }
            ClipPath::Rotation if v0.len() >= 4 && v1.len() >= 4 => {
                let qa = safe_normalize_quat(DQuat::from_xyzw(v0[0], v0[1], v0[2], v0[3]));
                let qb = safe_normalize_quat(DQuat::from_xyzw(v1[0], v1[1], v1[2], v1[3]));
                r = safe_normalize_quat(qa.slerp(qb, alpha));
            }
            ClipPath::AxisAngle if v0.len() >= 4 && v1.len() >= 4 => {
                let qa = reze_types::axis_angle_to_quat([v0[0], v0[1], v0[2]], v0[3])
                    .map(DQuat::from_array)
                    .unwrap_or(DQuat::IDENTITY);
                let qb = reze_types::axis_angle_to_quat([v1[0], v1[1], v1[2]], v1[3])
                    .map(DQuat::from_array)
                    .unwrap_or(DQuat::IDENTITY);
                r = safe_normalize_quat(qa.slerp(qb, alpha));
            }
            _ => {}
        }
    }
    (t, r, s)
}

pub(crate) fn compute_posed_world_mats_for_clip(
    state: &SceneData,
    clip: Option<&ClipDef>,
    time_s: f64,
) -> BTreeMap<String, DMat4> {
    let mut cache = BTreeMap::new();
    fn resolve(
        id: &str,
        state: &SceneData,
        clip: Option<&ClipDef>,
        time_s: f64,
        cache: &mut BTreeMap<String, DMat4>,
        depth: usize,
    ) -> DMat4 {
        if let Some(&m) = cache.get(id) {
            return m;
        }
        if depth > state.nodes.len() + 2 {
            return DMat4::IDENTITY;
        }
        let Some(n) = state.nodes.get(id) else {
            return DMat4::IDENTITY;
        };
        let (t, r, s) = eval_clip_trs_local(
            &n.id,
            DVec3::from_array(n.translation),
            safe_normalize_quat(DQuat::from_array(n.rotation)),
            DVec3::from_array(n.scale),
            clip,
            time_s,
        );
        let piv = DVec3::from_array(n.pivot);
        let lm = DMat4::from_translation(t + piv)
            * DMat4::from_quat(r)
            * DMat4::from_scale(s)
            * DMat4::from_translation(-piv);
        let wm = match n.parent.as_deref() {
            Some(pid) => resolve(pid, state, clip, time_s, cache, depth + 1) * lm,
            None => lm,
        };
        cache.insert(id.to_string(), wm);
        wm
    }
    for id in state.nodes.keys() {
        resolve(id, state, clip, time_s, &mut cache, 0);
    }
    cache
}

fn compute_posed_joint_world_mats(
    sk: &SkeletonDef,
    clip: Option<&ClipDef>,
    time_s: f64,
) -> Vec<DMat4> {
    let jc = sk.joints.len();
    let mut locals = Vec::with_capacity(jc);
    for j in &sk.joints {
        let key = format!("{}::{}", sk.id, j.name);
        let (t, r, s) = eval_clip_trs_local(
            &key,
            DVec3::from_array(j.translation),
            safe_normalize_quat(DQuat::from_array(j.rotation)),
            DVec3::from_array(j.scale),
            clip,
            time_s,
        );
        locals.push(DMat4::from_scale_rotation_translation(s, r, t));
    }
    let mut worlds = vec![DMat4::IDENTITY; jc];
    let mut done = vec![false; jc];
    fn resolve_j(
        i: usize,
        sk: &SkeletonDef,
        locals: &[DMat4],
        worlds: &mut [DMat4],
        done: &mut [bool],
        depth: usize,
    ) -> DMat4 {
        if done[i] {
            return worlds[i];
        }
        if depth > sk.joints.len() + 1 {
            return DMat4::IDENTITY;
        }
        let w = match sk.joints[i].parent_index {
            Some(p) if p < sk.joints.len() => resolve_j(p, sk, locals, worlds, done, depth + 1) * locals[i],
            _ => locals[i],
        };
        worlds[i] = w;
        done[i] = true;
        w
    }
    for i in 0..jc {
        resolve_j(i, sk, &locals, &mut worlds, &mut done, 0);
    }
    worlds
}

fn recompute_skeleton_ibms(sk: &mut SkeletonDef) -> RezeResult<()> {
    let jc = sk.joints.len();
    let mut locals = Vec::with_capacity(jc);
    for j in &sk.joints {
        let r = safe_normalize_quat(DQuat::from_array(j.rotation));
        let t = DVec3::from_array(j.translation);
        let s = DVec3::from_array(j.scale);
        locals.push(DMat4::from_scale_rotation_translation(s, r, t));
    }
    let mut worlds = vec![DMat4::IDENTITY; jc];
    let mut done = vec![false; jc];
    fn resolve_j(
        i: usize,
        sk: &SkeletonDef,
        locals: &[DMat4],
        worlds: &mut [DMat4],
        done: &mut [bool],
        depth: usize,
    ) -> DMat4 {
        if done[i] {
            return worlds[i];
        }
        if depth > sk.joints.len() + 1 {
            return DMat4::IDENTITY;
        }
        let w = match sk.joints[i].parent_index {
            Some(p) if p < sk.joints.len() => resolve_j(p, sk, locals, worlds, done, depth + 1) * locals[i],
            _ => locals[i],
        };
        worlds[i] = w;
        done[i] = true;
        w
    }
    for i in 0..jc {
        let w = resolve_j(i, sk, &locals, &mut worlds, &mut done, 0);
        if w.determinant().abs() < 1e-12 {
            return Err(RezeError::invalid(format!(
                "joint '{}' rest transform is singular",
                sk.joints[i].name
            )));
        }
        let c = w.inverse().to_cols_array();
        for k in 0..16 {
            let v = c[k] as f32;
            sk.joints[i].inverse_bind_matrix[k] = if v == 0.0 { 0.0 } else { v };
        }
    }
    Ok(())
}

fn is_node_ancestor(state: &SceneData, ancestor: &str, descendant: &str) -> bool {
    let mut cur = state.nodes.get(descendant).and_then(|n| n.parent.as_deref());
    let mut steps = 0usize;
    while let Some(pid) = cur {
        if pid == ancestor {
            return true;
        }
        steps += 1;
        if steps > state.nodes.len() + 1 {
            break;
        }
        cur = state.nodes.get(pid).and_then(|n| n.parent.as_deref());
    }
    false
}

fn is_joint_ancestor(sk: &SkeletonDef, ancestor_idx: usize, descendant_idx: usize) -> bool {
    let mut cur = sk.joints.get(descendant_idx).and_then(|j| j.parent_index);
    let mut steps = 0usize;
    while let Some(pi) = cur {
        if pi == ancestor_idx {
            return true;
        }
        steps += 1;
        if steps > sk.joints.len() + 1 {
            break;
        }
        cur = sk.joints.get(pi).and_then(|j| j.parent_index);
    }
    false
}

fn align_bone_quat(aim: DVec3, bone_dir: DVec3, bend_normal: DVec3) -> DQuat {
    let ref_loc = if aim.z.abs() < 0.9 { DVec3::Z } else { DVec3::X };
    let b_loc = (ref_loc - aim * ref_loc.dot(aim)).normalize();
    let n_loc = aim.cross(b_loc).normalize();
    let m_loc = DMat3::from_cols(aim, b_loc, n_loc);

    // `bone_dir` and `bend_normal` are orthogonal by construction of the IK plane.
    let n_world = (bend_normal - bone_dir * bend_normal.dot(bone_dir))
        .try_normalize()
        .unwrap_or_else(|| {
            let fallback = if bone_dir.z.abs() < 0.9 {
                DVec3::Z
            } else {
                DVec3::X
            };
            bone_dir.cross(fallback).normalize()
        });
    let b_world = n_world.cross(bone_dir).normalize();
    let m_world = DMat3::from_cols(bone_dir, b_world, n_world);

    DQuat::from_mat3(&(m_world * m_loc.transpose())).normalize()
}

pub(crate) fn upsert_clip_keyframe(
    clip: &mut ClipDef,
    target_id: &str,
    path: ClipPath,
    time_s: f64,
    mut value: Vec<f64>,
) {
    let track = match clip
        .tracks
        .iter_mut()
        .find(|tr| tr.node_id == target_id && tr.path == path)
    {
        Some(tr) => tr,
        None => {
            clip.tracks.push(ClipTrack {
                node_id: target_id.to_string(),
                path,
                interpolation: ClipInterpolation::Linear,
                keyframes: Vec::new(),
            });
            clip.tracks.last_mut().expect("just pushed")
        }
    };

    let kfs = &mut track.keyframes;
    let pos = if let Some(idx) = kfs.iter().position(|k| (k.time_s - time_s).abs() <= 1e-9) {
        kfs[idx].value = value;
        idx
    } else {
        let idx = kfs.partition_point(|k| k.time_s < time_s);
        kfs.insert(
            idx,
            ClipKeyframe {
                time_s,
                value: std::mem::take(&mut value),
            },
        );
        idx
    };

    if path == ClipPath::Rotation && kfs[pos].value.len() >= 4 {
        if pos > 0 && kfs[pos - 1].value.len() >= 4 {
            let dot = kfs[pos - 1].value[0] * kfs[pos].value[0]
                + kfs[pos - 1].value[1] * kfs[pos].value[1]
                + kfs[pos - 1].value[2] * kfs[pos].value[2]
                + kfs[pos - 1].value[3] * kfs[pos].value[3];
            if dot < 0.0 {
                for c in &mut kfs[pos].value[..4] {
                    *c = if *c == 0.0 { 0.0 } else { -*c };
                }
            }
        } else if pos == 0 && kfs.len() > 1 && kfs[1].value.len() >= 4 {
            let dot = kfs[1].value[0] * kfs[0].value[0]
                + kfs[1].value[1] * kfs[0].value[1]
                + kfs[1].value[2] * kfs[0].value[2]
                + kfs[1].value[3] * kfs[0].value[3];
            if dot < 0.0 {
                for c in &mut kfs[0].value[..4] {
                    *c = if *c == 0.0 { 0.0 } else { -*c };
                }
            }
        }
    }
}

fn mat_rotation(m: DMat4) -> DQuat {
    if m.determinant().abs() < 1e-12 || !m.is_finite() {
        return DQuat::IDENTITY;
    }
    let (_, r, _) = m.to_scale_rotation_translation();
    safe_normalize_quat(r)
}

fn normalize_vec3_arr(v: DVec3) -> RezeResult<[f64; 3]> {
    Ok([
        normalize_f64(v.x)?,
        normalize_f64(v.y)?,
        normalize_f64(v.z)?,
    ])
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_solve_2bone_ik(
    store: &mut SceneStore,
    root: &[ScalarInput; 3],
    target: &[ScalarInput; 3],
    pole: &[ScalarInput; 3],
    len_a: &ScalarInput,
    len_b: &ScalarInput,
    aim_axis: Option<[f64; 3]>,
    node_a: Option<&str>,
    node_b: Option<&str>,
    end_node: Option<&str>,
    clip_id: Option<&str>,
    time_s: Option<f64>,
    apply_rest: bool,
    changed_nodes: &mut Vec<String>,
) -> RezeResult<serde_json::Value> {
    let root_v = DVec3::new(
        root[0].as_length_m()?,
        root[1].as_length_m()?,
        root[2].as_length_m()?,
    );
    let target_v = DVec3::new(
        target[0].as_length_m()?,
        target[1].as_length_m()?,
        target[2].as_length_m()?,
    );
    let pole_v = DVec3::new(
        pole[0].as_length_m()?,
        pole[1].as_length_m()?,
        pole[2].as_length_m()?,
    );
    let la = len_a.as_length_m()?;
    let lb = len_b.as_length_m()?;
    if !la.is_finite() || !lb.is_finite() || la <= 1e-4 || lb <= 1e-4 || la > 1e6 || lb > 1e6 {
        return Err(RezeError::invalid(
            "solve_2bone_ik len_a and len_b must be in (1e-4, 1e6] m",
        ));
    }
    for v in [root_v, target_v, pole_v] {
        if !v.is_finite() || v.abs().max_element() > 1e12 {
            return Err(RezeError::invalid(
                "solve_2bone_ik coordinates must be finite and within [-1e12, 1e12] m",
            ));
        }
    }

    let aim_arr = aim_axis.unwrap_or([0.0, 1.0, 0.0]);
    for c in aim_arr {
        if !c.is_finite() {
            return Err(RezeError::invalid("solve_2bone_ik aim_axis must be finite"));
        }
    }
    let aim_raw = DVec3::from_array(aim_arr);
    let aim_len = aim_raw.length();
    if aim_len < 1e-9 {
        return Err(RezeError::invalid(
            "solve_2bone_ik aim_axis cannot be zero",
        ));
    }
    let aim = aim_raw / aim_len;

    // Validate clip and time_s before solving/mutating
    let clip_snapshot = if let Some(cid) = clip_id {
        let clip = store
            .state
            .clips
            .get(cid)
            .ok_or_else(|| RezeError::not_found(format!("clip '{cid}' not found")))?;
        let t = time_s.ok_or_else(|| {
            RezeError::invalid("solve_2bone_ik with clip_id requires time_s")
        })?;
        if !t.is_finite() || t < 0.0 || t > clip.duration_s {
            return Err(RezeError::invalid(format!(
                "solve_2bone_ik time_s {t} out of range [0, {}]",
                clip.duration_s
            )));
        }
        Some((clip.clone(), t))
    } else {
        None
    };

    let tgt_a = node_a.map(|s| parse_ik_target(&store.state, s)).transpose()?;
    let tgt_b = node_b.map(|s| parse_ik_target(&store.state, s)).transpose()?;
    let tgt_end = end_node
        .map(|s| parse_ik_target(&store.state, s))
        .transpose()?;
    let mut seen_targets = std::collections::BTreeSet::new();
    for raw_t in [node_a, node_b, end_node].into_iter().flatten() {
        if !seen_targets.insert(raw_t) {
            return Err(RezeError::invalid(format!(
                "solve_2bone_ik targets node_a, node_b, end_node must be distinct (duplicate '{raw_t}')"
            )));
        }
    }

    // Analytic Law-of-Cosines solver
    let delta = target_v - root_v;
    let raw_d = delta.length();
    let dir = if raw_d < 1e-6 {
        let pole_delta = pole_v - root_v;
        if pole_delta.length() >= 1e-6 {
            pole_delta.normalize()
        } else {
            aim
        }
    } else {
        delta / raw_d
    };

    let min_d = (la - lb).abs() + 1e-5;
    let max_d = la + lb - 1e-5;
    let d = raw_d.clamp(min_d, max_d);
    let clamped = (d - raw_d).abs() > 1e-7;
    let end_pos = root_v + d * dir;

    let pole_vec = pole_v - root_v;
    let mut pole_ortho = pole_vec - dir * pole_vec.dot(dir);
    if pole_ortho.length_squared() < 1e-12 {
        let fallback = if dir.x.abs() < 0.9 {
            DVec3::X
        } else {
            DVec3::Z
        };
        pole_ortho = fallback.cross(dir);
    }
    let bend_in_plane = pole_ortho.normalize();
    let bend_normal = dir.cross(bend_in_plane).normalize();

    let cos_a = ((la * la + d * d - lb * lb) / (2.0 * la * d)).clamp(-1.0, 1.0);
    let sin_a = (1.0 - cos_a * cos_a).max(0.0).sqrt();
    let mid_pos = root_v + la * (cos_a * dir + sin_a * bend_in_plane);
    let reach_err_m = (end_pos - target_v).length();

    let dir_a = (mid_pos - root_v).normalize();
    let dir_b = (end_pos - mid_pos).normalize();
    let q_a_world = align_bone_quat(aim, dir_a, bend_normal);
    let q_b_world = align_bone_quat(aim, dir_b, bend_normal);

    // Evaluate posed/rest parent transforms
    let eval_clip_ref = clip_snapshot.as_ref().map(|(c, _)| c);
    let eval_time = clip_snapshot.as_ref().map(|(_, t)| *t).unwrap_or(0.0);
    let node_world_mats =
        compute_posed_world_mats_for_clip(&store.state, eval_clip_ref, eval_time);

    let mut joint_world_cache: BTreeMap<String, Vec<DMat4>> = BTreeMap::new();
    for t in [&tgt_a, &tgt_b, &tgt_end].into_iter().flatten() {
        if let IkTarget::Joint { skel_id, .. } = t {
            if !joint_world_cache.contains_key(skel_id) {
                let sk = &store.state.skeletons[skel_id];
                joint_world_cache.insert(
                    skel_id.clone(),
                    compute_posed_joint_world_mats(sk, eval_clip_ref, eval_time),
                );
            }
        }
    }

    // Compute local rotation for node_a
    let q_a_local = match &tgt_a {
        Some(IkTarget::Node(aid)) => {
            let p_wm = store.state.nodes[aid]
                .parent
                .as_deref()
                .and_then(|pid| node_world_mats.get(pid).copied())
                .unwrap_or(DMat4::IDENTITY);
            (mat_rotation(p_wm).inverse() * q_a_world).normalize()
        }
        Some(IkTarget::Joint {
            skel_id, joint_idx, ..
        }) => {
            let sk = &store.state.skeletons[skel_id];
            let p_wm = sk.joints[*joint_idx]
                .parent_index
                .and_then(|pi| joint_world_cache[skel_id].get(pi).copied())
                .unwrap_or(DMat4::IDENTITY);
            (mat_rotation(p_wm).inverse() * q_a_world).normalize()
        }
        None => q_a_world,
    };

    // Determine whether node_b is parented under node_a
    let b_parented_under_a = match (&tgt_a, &tgt_b) {
        (Some(IkTarget::Node(aid)), Some(IkTarget::Node(bid))) => {
            is_node_ancestor(&store.state, aid, bid)
        }
        (
            Some(IkTarget::Joint {
                skel_id: sa,
                joint_idx: ja,
                ..
            }),
            Some(IkTarget::Joint {
                skel_id: sb,
                joint_idx: jb,
                ..
            }),
        ) if sa == sb => is_joint_ancestor(&store.state.skeletons[sa], *ja, *jb),
        _ => false,
    };

    // Compute local rotation & optional local translation for node_b
    let (q_b_local, b_local_pos): (DQuat, Option<DVec3>) = match &tgt_b {
        Some(IkTarget::Node(bid)) => {
            if b_parented_under_a {
                let Some(IkTarget::Node(aid)) = &tgt_a else {
                    unreachable!();
                };
                if store.state.nodes[bid].parent.as_deref() == Some(aid.as_str()) {
                    ((q_a_world.inverse() * q_b_world).normalize(), None)
                } else {
                    let a_wm = node_world_mats.get(aid).copied().unwrap_or(DMat4::IDENTITY);
                    let bp_wm = store.state.nodes[bid]
                        .parent
                        .as_deref()
                        .and_then(|pid| node_world_mats.get(pid).copied())
                        .unwrap_or(DMat4::IDENTITY);
                    let rel_rot = mat_rotation(a_wm).inverse() * mat_rotation(bp_wm);
                    let eff_bp_rot = q_a_world * rel_rot;
                    ((eff_bp_rot.inverse() * q_b_world).normalize(), None)
                }
            } else {
                let bp_wm = store.state.nodes[bid]
                    .parent
                    .as_deref()
                    .and_then(|pid| node_world_mats.get(pid).copied())
                    .unwrap_or(DMat4::IDENTITY);
                if bp_wm.determinant().abs() < 1e-12 {
                    return Err(RezeError::invalid(format!(
                        "solve_2bone_ik parent transform of '{bid}' is singular"
                    )));
                }
                let q_loc = (mat_rotation(bp_wm).inverse() * q_b_world).normalize();
                let t_loc = bp_wm.inverse().transform_point3(mid_pos);
                (q_loc, Some(t_loc))
            }
        }
        Some(IkTarget::Joint {
            skel_id, joint_idx, ..
        }) => {
            let sk = &store.state.skeletons[skel_id];
            if b_parented_under_a {
                let Some(IkTarget::Joint { joint_idx: ja, .. }) = &tgt_a else {
                    unreachable!();
                };
                if sk.joints[*joint_idx].parent_index == Some(*ja) {
                    ((q_a_world.inverse() * q_b_world).normalize(), None)
                } else {
                    let a_wm = joint_world_cache[skel_id][*ja];
                    let bp_wm = sk.joints[*joint_idx]
                        .parent_index
                        .and_then(|pi| joint_world_cache[skel_id].get(pi).copied())
                        .unwrap_or(DMat4::IDENTITY);
                    let rel_rot = mat_rotation(a_wm).inverse() * mat_rotation(bp_wm);
                    let eff_bp_rot = q_a_world * rel_rot;
                    ((eff_bp_rot.inverse() * q_b_world).normalize(), None)
                }
            } else {
                let bp_wm = sk.joints[*joint_idx]
                    .parent_index
                    .and_then(|pi| joint_world_cache[skel_id].get(pi).copied())
                    .unwrap_or(DMat4::IDENTITY);
                if bp_wm.determinant().abs() < 1e-12 {
                    return Err(RezeError::invalid(format!(
                        "solve_2bone_ik parent joint transform in '{skel_id}' is singular"
                    )));
                }
                let q_loc = (mat_rotation(bp_wm).inverse() * q_b_world).normalize();
                let t_loc = bp_wm.inverse().transform_point3(mid_pos);
                (q_loc, Some(t_loc))
            }
        }
        None => (q_b_world, None),
    };

    // Determine optional unparented translation for end_node
    let end_parented_under_chain = match (&tgt_a, &tgt_b, &tgt_end) {
        (_, Some(IkTarget::Node(bid)), Some(IkTarget::Node(eid))) => {
            is_node_ancestor(&store.state, bid, eid)
        }
        (Some(IkTarget::Node(aid)), None, Some(IkTarget::Node(eid))) => {
            is_node_ancestor(&store.state, aid, eid)
        }
        (
            _,
            Some(IkTarget::Joint {
                skel_id: sb,
                joint_idx: jb,
                ..
            }),
            Some(IkTarget::Joint {
                skel_id: se,
                joint_idx: je,
                ..
            }),
        ) if sb == se => is_joint_ancestor(&store.state.skeletons[sb], *jb, *je),
        (
            Some(IkTarget::Joint {
                skel_id: sa,
                joint_idx: ja,
                ..
            }),
            None,
            Some(IkTarget::Joint {
                skel_id: se,
                joint_idx: je,
                ..
            }),
        ) if sa == se => is_joint_ancestor(&store.state.skeletons[sa], *ja, *je),
        _ => false,
    };

    let end_local_pos: Option<DVec3> = if end_parented_under_chain {
        None
    } else {
        match &tgt_end {
            Some(IkTarget::Node(eid)) => {
                let ep_wm = store.state.nodes[eid]
                    .parent
                    .as_deref()
                    .and_then(|pid| node_world_mats.get(pid).copied())
                    .unwrap_or(DMat4::IDENTITY);
                if ep_wm.determinant().abs() < 1e-12 {
                    return Err(RezeError::invalid(format!(
                        "solve_2bone_ik parent transform of '{eid}' is singular"
                    )));
                }
                Some(ep_wm.inverse().transform_point3(end_pos))
            }
            Some(IkTarget::Joint {
                skel_id, joint_idx, ..
            }) => {
                let sk = &store.state.skeletons[skel_id];
                let ep_wm = sk.joints[*joint_idx]
                    .parent_index
                    .and_then(|pi| joint_world_cache[skel_id].get(pi).copied())
                    .unwrap_or(DMat4::IDENTITY);
                if ep_wm.determinant().abs() < 1e-12 {
                    return Err(RezeError::invalid(format!(
                        "solve_2bone_ik parent joint transform in '{skel_id}' is singular"
                    )));
                }
                Some(ep_wm.inverse().transform_point3(end_pos))
            }
            None => None,
        }
    };

    let rot_a_arr = normalize_quat(q_a_local.to_array())?;
    let rot_b_arr = normalize_quat(q_b_local.to_array())?;

    // Apply clip keyframes if clip_id is given
    if let Some((cid, t)) = clip_id.zip(time_s) {
        let clip = store
            .state
            .clips
            .get_mut(cid)
            .ok_or_else(|| RezeError::not_found(format!("clip '{cid}' not found")))?;
        if let Some(ref ta) = tgt_a {
            let tid = match ta {
                IkTarget::Node(id) => id.as_str(),
                IkTarget::Joint { full_id, .. } => full_id.as_str(),
            };
            upsert_clip_keyframe(clip, tid, ClipPath::Rotation, t, rot_a_arr.to_vec());
        }
        if let Some(ref tb) = tgt_b {
            let tid = match tb {
                IkTarget::Node(id) => id.as_str(),
                IkTarget::Joint { full_id, .. } => full_id.as_str(),
            };
            upsert_clip_keyframe(clip, tid, ClipPath::Rotation, t, rot_b_arr.to_vec());
            if let Some(pos) = b_local_pos {
                let arr = normalize_vec3_arr(pos)?;
                upsert_clip_keyframe(clip, tid, ClipPath::Translation, t, arr.to_vec());
            }
        }
        if let (Some(ref te), Some(pos)) = (&tgt_end, end_local_pos) {
            let tid = match te {
                IkTarget::Node(id) => id.as_str(),
                IkTarget::Joint { full_id, .. } => full_id.as_str(),
            };
            let arr = normalize_vec3_arr(pos)?;
            upsert_clip_keyframe(clip, tid, ClipPath::Translation, t, arr.to_vec());
        }
    }

    // Apply rest transforms if apply_rest is true
    if apply_rest {
        let mut modified_skels = std::collections::BTreeSet::new();
        if let Some(ref ta) = tgt_a {
            match ta {
                IkTarget::Node(id) => {
                    if let Some(n) = store.state.nodes.get_mut(id) {
                        n.rotation = rot_a_arr;
                        store.state.dirty_nodes.insert(id.clone());
                        changed_nodes.push(id.clone());
                    }
                }
                IkTarget::Joint {
                    skel_id, joint_idx, ..
                } => {
                    if let Some(sk) = store.state.skeletons.get_mut(skel_id) {
                        sk.joints[*joint_idx].rotation = rot_a_arr;
                        modified_skels.insert(skel_id.clone());
                    }
                }
            }
        }
        if let Some(ref tb) = tgt_b {
            match tb {
                IkTarget::Node(id) => {
                    if let Some(n) = store.state.nodes.get_mut(id) {
                        n.rotation = rot_b_arr;
                        if let Some(pos) = b_local_pos {
                            n.translation = normalize_vec3_arr(pos)?;
                        }
                        store.state.dirty_nodes.insert(id.clone());
                        if !changed_nodes.contains(id) {
                            changed_nodes.push(id.clone());
                        }
                    }
                }
                IkTarget::Joint {
                    skel_id, joint_idx, ..
                } => {
                    if let Some(sk) = store.state.skeletons.get_mut(skel_id) {
                        sk.joints[*joint_idx].rotation = rot_b_arr;
                        if let Some(pos) = b_local_pos {
                            sk.joints[*joint_idx].translation = normalize_vec3_arr(pos)?;
                        }
                        modified_skels.insert(skel_id.clone());
                    }
                }
            }
        }
        if let (Some(ref te), Some(pos)) = (&tgt_end, end_local_pos) {
            match te {
                IkTarget::Node(id) => {
                    if let Some(n) = store.state.nodes.get_mut(id) {
                        n.translation = normalize_vec3_arr(pos)?;
                        store.state.dirty_nodes.insert(id.clone());
                        if !changed_nodes.contains(id) {
                            changed_nodes.push(id.clone());
                        }
                    }
                }
                IkTarget::Joint {
                    skel_id, joint_idx, ..
                } => {
                    if let Some(sk) = store.state.skeletons.get_mut(skel_id) {
                        sk.joints[*joint_idx].translation = normalize_vec3_arr(pos)?;
                        modified_skels.insert(skel_id.clone());
                    }
                }
            }
        }
        for sid in modified_skels {
            if let Some(sk) = store.state.skeletons.get_mut(&sid) {
                recompute_skeleton_ibms(sk)?;
            }
            for n in store.state.nodes.values() {
                if n.skin_id.as_deref() == Some(sid.as_str()) {
                    store.state.dirty_nodes.insert(n.id.clone());
                    if !changed_nodes.contains(&n.id) {
                        changed_nodes.push(n.id.clone());
                    }
                }
            }
        }
    }

    Ok(json!({
        "mid_pos": normalize_vec3_arr(mid_pos)?,
        "end_pos": normalize_vec3_arr(end_pos)?,
        "rot_a_quat": rot_a_arr,
        "rot_b_quat": rot_b_arr,
        "clamped": clamped,
        "reach_err_m": normalize_f64(reach_err_m)?,
    }))
}
