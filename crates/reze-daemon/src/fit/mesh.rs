//! The rest pose as world-space triangles. Keep it in memory and skip GLB
//! encoding, materials, UVs and topology analysis during visual scoring.

use glam::{DMat4, DQuat, DVec3};
use reze_eyes::fit::Mesh;
use reze_scene::SceneStore;
use reze_types::NodeDef;

fn local(node: &NodeDef) -> DMat4 {
    let pivot = DVec3::from(node.pivot);
    let q = DQuat::from_array(node.rotation);
    let rotation = if q.length_squared() > 1e-24 {
        q.normalize()
    } else {
        DQuat::IDENTITY
    };
    DMat4::from_scale_rotation_translation(node.scale.into(), rotation, DVec3::from(node.translation) + pivot)
        * DMat4::from_translation(-pivot)
}

pub fn geometry(store: &SceneStore) -> Result<Mesh, String> {
    let state = &store.state;
    let mut mesh = Mesh::default();
    let mut points = Vec::new();
    for node in state.nodes.values() {
        let Some(id) = &node.mesh_id else { continue };
        let data = &state.meshes.get(id).ok_or_else(|| format!("missing mesh {id}"))?.data;
        let mut world = local(node);
        let mut owner = node;
        let mut child = node;
        let mut depth = 0;
        while let Some(parent) = &child.parent {
            depth += 1;
            if depth > state.nodes.len() {
                return Err(format!("cycle in parents of {}", node.id));
            }
            let up = state
                .nodes
                .get(parent)
                .ok_or_else(|| format!("missing node {parent}"))?;
            // The compiler puts material meshes like wheel_paint directly
            // under wheel. A higher ancestor could be another named part,
            // e.g. wheel_cap mounted on wheel. Keep those distinct.
            if depth == 1 && node.id.strip_prefix(parent).is_some_and(|s| s.starts_with('_')) {
                owner = up;
            }
            world = local(up) * world;
            child = up;
        }
        points.clear();
        points.extend(data.positions.iter().map(|p| {
            world
                .transform_point3(DVec3::from(p.map(f64::from)))
                .as_vec3()
                .to_array()
        }));
        mesh.add_part(&owner.id, &points, &data.indices)?;
    }
    Ok(mesh)
}
