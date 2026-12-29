//! `flex`: a cable, hose or spring whose two ends stay on two parts that move.
//!
//! Each end gets a joint that is a child of the part it follows, so the shape bends with whatever
//! moves those parts: a clip, or a game that sets them itself.

use crate::rig_handler::{refine, MAX_TRIS};
use crate::skin_lod_handler::dmat4_to_f32_cols;
use crate::{SceneData, SceneStore};
use glam::{DMat4, DVec3};
use reze_creature::skin::{place_key, Weights};
use reze_protocol::FlexEnd;
use reze_types::{JointDef, MeshData, RezeError, RezeResult, SkelId, SkeletonDef};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::sync::Arc;

/// So much of the length at each end does not bend, where the clamp or gland holds it.
const HELD: f64 = 0.03;
/// Edges are split until the pull changes less than this from one end to the other.
const STEP: f32 = 0.08;

/// Where a node stands in the rest pose. Only parts that are moved, not turned or scaled as drawn.
fn stands(state: &SceneData, id: &str) -> RezeResult<DVec3> {
    let (mut sum, mut at, mut steps) = (DVec3::ZERO, Some(id), 0);
    while let Some(i) = at {
        let n = state.nodes.get(i).ok_or_else(|| RezeError::not_found(format!("node '{i}' not found")))?;
        if n.rotation != [0.0, 0.0, 0.0, 1.0] || n.scale != [1.0; 3] || n.pivot != [0.0; 3] || steps > 10_000 {
            return Err(RezeError::invalid(format!("flex: '{i}' is turned or scaled in its rest pose")));
        }
        sum += DVec3::from_array(n.translation);
        steps += 1;
        at = n.parent.as_deref();
    }
    Ok(sum)
}

pub(crate) fn handle(
    store: &mut SceneStore,
    (id, node, even): (&str, &str, bool),
    ends: [&FlexEnd; 2],
    changed_meshes: &mut Vec<String>,
    changed_nodes: &mut Vec<String>,
) -> RezeResult<()> {
    let state = &store.state;
    let bad = |m: String| Err(RezeError::invalid(format!("flex '{node}': {m}")));
    if state.skeletons.contains_key(id) {
        return bad(format!("there is already a skeleton '{id}'"));
    }
    if !ends.iter().all(|e| e.at.iter().all(|x| x.is_finite())) {
        return bad("a place is not a number".into());
    }
    let points = ends.map(|e| DVec3::from_array(e.at));
    if points[0].distance(points[1]) < 1e-6 {
        return bad("both ends are at the same place".into());
    }
    let home = stands(state, node)?;
    // the shapes of the part itself, not those of parts that sit on it
    let users: Vec<(String, String)> = state
        .nodes
        .iter()
        .filter(|(i, n)| *i == node || n.parent.as_deref() == Some(node))
        .filter_map(|(i, n)| Some((i.clone(), n.mesh_id.clone()?)))
        .collect();
    if users.is_empty() {
        return bad("there is no shape in it".into());
    }
    let mut meshes = Vec::new();
    let mut places = Vec::new();
    for (i, mesh) in &users {
        if state.nodes.values().filter(|n| n.mesh_id.as_ref() == Some(mesh)).count() > 1 {
            return bad(format!("its shape '{mesh}' is shown in more than one place"));
        }
        if state.nodes[i].skin_id.is_some() {
            return bad("it already bends with a skeleton".into());
        }
        let at = stands(state, i)?;
        let mut m = (*state.meshes[mesh].data).clone();
        for p in &mut m.positions {
            *p = (DVec3::from_array(p.map(f64::from)) + at).to_array().map(|x| x as f32);
        }
        meshes.push(m);
        places.push(at);
    }

    let mut weights = pull(&meshes, points, even)?;
    let long = points[0].distance(points[1]);
    for _ in 0..8 {
        if meshes.iter().map(|m| m.indices.len()).sum::<usize>() > MAX_TRIS {
            break;
        }
        let mut split = false;
        for (m, w) in meshes.iter_mut().zip(&weights) {
            split |= refine(m, w, (long * 0.004).powi(2), STEP);
        }
        if !split {
            break;
        }
        weights = pull(&meshes, points, even)?;
    }

    let mut joints = Vec::new();
    for (k, e) in ends.into_iter().enumerate() {
        joints.push(JointDef {
            name: format!("{id}_{}", ["start", "end"][k]),
            parent_index: None,
            translation: (points[k] - stands(state, &e.node)?).to_array(),
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            inverse_bind_matrix: dmat4_to_f32_cols(DMat4::from_translation(-points[k])),
            on_node: Some(e.node.clone()),
        });
    }

    let state = &mut store.state;
    let handle = state.skel_ids.insert_with(id.to_string(), SkelId)?;
    state.skeletons.insert(id.to_string(), SkeletonDef { id: id.to_string(), handle, joints });
    state.skel_revs.insert(id.to_string(), state.rev + 1);
    // the part itself goes to the origin; what sits on it stays where it was
    if home != DVec3::ZERO {
        for (i, n) in state.nodes.iter_mut() {
            let by = if i == node { -home } else if n.parent.as_deref() == Some(node) { home } else { continue };
            n.translation = (DVec3::from_array(n.translation) + by).to_array();
            state.dirty_nodes.insert(i.clone());
            changed_nodes.push(i.clone());
        }
    }
    for ((((user, mesh), mut data), w), at) in users.into_iter().zip(meshes).zip(weights).zip(places) {
        (data.joints, data.weights) = w.into_iter().unzip();
        data.validate()?;
        if let Some(m) = state.meshes.get_mut(&mesh) {
            m.data = Arc::new(data);
        }
        state.rig.morphs.remove(&mesh);
        if let Some(n) = state.nodes.get_mut(&user) {
            // its points are now places in the world, so a viewer without skins shows it right too
            if user != node {
                n.translation = (DVec3::from_array(n.translation) - at).to_array();
            }
            n.skin_id = Some(id.to_string());
        }
        state.dirty_meshes.insert(mesh.clone());
        state.dirty_nodes.insert(user.clone());
        changed_meshes.push(mesh);
        changed_nodes.push(user);
    }
    Ok(())
}

/// How much each end pulls on every point: 0 at the start, 1 at the far end.
fn pull(meshes: &[MeshData], [a, b]: [DVec3; 2], even: bool) -> RezeResult<Vec<Vec<Weights>>> {
    let weigh = |u: f64| -> Weights {
        let w = u.clamp(0.0, 1.0) as f32;
        ([0, 1, 0, 0], [1.0 - w, w, 0.0, 0.0])
    };
    let place = |p: &[f32; 3]| DVec3::from_array(p.map(f64::from));
    if even {
        let way = (b - a) / (b - a).length_squared();
        return Ok(meshes.iter().map(|m| m.positions.iter().map(|p| weigh((place(p) - a).dot(way))).collect()).collect());
    }
    // one number for each place, over all meshes: seams and paint borders do not cut the cable
    let mut known = HashMap::new();
    let mut spots: Vec<DVec3> = Vec::new();
    let ids: Vec<Vec<usize>> = meshes
        .iter()
        .map(|m| {
            m.positions
                .iter()
                .map(|p| {
                    *known.entry(place_key(*p)).or_insert_with(|| {
                        spots.push(place(p));
                        spots.len() - 1
                    })
                })
                .collect()
        })
        .collect();
    let mut next: Vec<Vec<u32>> = vec![Vec::new(); spots.len()];
    for (m, id) in meshes.iter().zip(&ids) {
        for t in &m.indices {
            for e in 0..3 {
                let (i, j) = (id[t[e] as usize], id[t[(e + 1) % 3] as usize]);
                next[i].push(j as u32);
                next[j].push(i as u32);
            }
        }
    }
    let from = [walk(&spots, &next, a), walk(&spots, &next, b)];
    let mut share: Vec<Option<f64>> = (0..spots.len())
        .map(|i| match (from[0][i].is_finite(), from[1][i].is_finite()) {
            (true, true) => {
                let u = from[0][i] / (from[0][i] + from[1][i]).max(1e-12);
                let u = ((u - HELD) / (1.0 - 2.0 * HELD)).clamp(0.0, 1.0);
                Some(u * u * (3.0 - 2.0 * u))
            }
            // a plug or clamp round one end
            (true, false) => Some(0.0),
            (false, true) => Some(1.0),
            _ => None,
        })
        .collect();
    let done: Vec<usize> = (0..spots.len()).filter(|i| share[*i].is_some()).collect();
    if done.is_empty() {
        return Err(RezeError::invalid("flex: there is no shape in it"));
    }
    // a loose piece, such as a clip round the middle, goes as one with the cable next to it
    let mut seen = vec![false; spots.len()];
    for i in 0..spots.len() {
        if share[i].is_some() || seen[i] {
            continue;
        }
        let (mut group, mut k) = (vec![i], 0);
        seen[i] = true;
        while k < group.len() {
            for &j in &next[group[k]] {
                if !std::mem::replace(&mut seen[j as usize], true) {
                    group.push(j as usize);
                }
            }
            k += 1;
        }
        let middle = group.iter().map(|g| spots[*g]).sum::<DVec3>() / group.len() as f64;
        let near = done.iter().min_by(|x, y| spots[**x].distance_squared(middle).total_cmp(&spots[**y].distance_squared(middle)));
        let u = near.and_then(|n| share[*n]);
        group.into_iter().for_each(|g| share[g] = u);
    }
    Ok(ids.iter().map(|m| m.iter().map(|i| weigh(share[*i].unwrap_or(0.0))).collect()).collect())
}

/// The way along the surface from the place nearest to `p` to every other place.
fn walk(spots: &[DVec3], next: &[Vec<u32>], p: DVec3) -> Vec<f64> {
    let mut far = vec![f64::INFINITY; spots.len()];
    let Some(first) = (0..spots.len()).min_by(|a, b| spots[*a].distance_squared(p).total_cmp(&spots[*b].distance_squared(p))) else {
        return far;
    };
    far[first] = 0.0;
    // lengths of finite, positive numbers sort the same as their bits
    let mut todo = BinaryHeap::from([Reverse((0u64, first))]);
    while let Some(Reverse((d, i))) = todo.pop() {
        let d = f64::from_bits(d);
        if d > far[i] {
            continue;
        }
        for &j in &next[i] {
            let j = j as usize;
            let to = d + spots[i].distance(spots[j]);
            if to < far[j] {
                far[j] = to;
                todo.push(Reverse((to.to_bits(), j)));
            }
        }
    }
    far
}
