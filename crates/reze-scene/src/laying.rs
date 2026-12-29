//! Brick scans laid course by course (`reze_geom::courses`), which happens only as a scene is
//! written out or drawn. The scene itself, and so every cache, keeps its plain box projection.

use std::collections::BTreeMap;

use reze_types::{Courses, ExportSceneView, MeshData, NodeDef, TextureRecipe};

use crate::SceneData;

/// How one mesh is to be laid.
struct Laying {
    look: String,
    courses: Courses,
    per_meter: f32,
    lift: f64,
}

/// The meshes of a scene that wear a brick scan.
pub struct Layings {
    meshes: BTreeMap<String, Laying>,
    /// The most triangles the whole model may have.
    limit: Option<usize>,
}

/// Meshes as they are laid, by name.
pub type Laid = BTreeMap<String, MeshData>;

impl Layings {
    pub fn of(scene: &SceneData) -> Layings {
        let mut bricks: BTreeMap<&str, Option<(Courses, f32)>> = BTreeMap::new();
        let mut out = BTreeMap::new();
        for node in scene.nodes.values() {
            let Some(mesh) = node.mesh_id.as_ref().and_then(|id| scene.meshes.get(id)) else { continue };
            let Some(look) = node.material_override.as_ref().or(mesh.material_id.as_ref()) else { continue };
            let found = bricks.entry(look).or_insert_with(|| courses(scene, look));
            let Some((courses, per_meter)) = found else { continue };
            out.entry(mesh.id.clone()).or_insert_with(|| Laying {
                look: look.clone(),
                courses: courses.clone(),
                per_meter: *per_meter,
                lift: height(scene, node),
            });
        }
        Layings { meshes: out, limit: scene.triangle_limit }
    }

    pub fn lay(&self, id: &str, mesh: &MeshData) -> Option<MeshData> {
        let l = self.meshes.get(id)?;
        reze_geom::courses::lay(mesh, &l.courses, l.per_meter, l.lift)
    }

    /// The meshes of `view` that change. A mesh that has got another look since (an atlas) does not.
    /// None do when the model would then have more triangles than it may.
    pub fn all(&self, view: &ExportSceneView<'_>) -> Laid {
        let same = |id: &str, look: Option<&str>| self.meshes.get(id).is_some_and(|l| look.is_none_or(|m| m == l.look));
        let meshes = view.meshes.iter().filter(|m| same(m.id, m.material_id));
        let laid: Laid = meshes.filter_map(|m| Some((m.id.to_string(), self.lay(m.id, m.data)?))).collect();
        let Some(limit) = self.limit.filter(|_| !laid.is_empty()) else { return laid };
        let plain: BTreeMap<&str, usize> = view.meshes.iter().map(|m| (m.id, m.data.indices.len())).collect();
        let used = view.nodes.iter().filter_map(|n| n.mesh_id.as_deref());
        let count: usize = used.map(|id| laid.get(id).map_or(plain.get(id).copied().unwrap_or(0), |m| m.indices.len())).sum();
        if count > limit { Laid::new() } else { laid }
    }
}

/// Puts the laid meshes in the place of the plain ones.
pub fn show<'a>(view: &mut ExportSceneView<'a>, laid: &'a Laid) {
    for m in &mut view.meshes {
        if let Some(data) = laid.get(m.id) {
            m.data = data;
        }
    }
}

impl SceneData {
    /// The meshes with a brick scan as they are written, for `laid_view`.
    pub fn laid(&self) -> Laid {
        Layings::of(self).all(&self.as_export_view())
    }

    /// The scene as it is written and drawn: `as_export_view` with the laid meshes in place.
    pub fn laid_view<'a>(&'a self, laid: &'a Laid) -> ExportSceneView<'a> {
        let mut view = self.as_export_view();
        show(&mut view, laid);
        view
    }
}

/// How high a node stands, so that walls of different parts share their courses.
fn height(scene: &SceneData, node: &NodeDef) -> f64 {
    let mut out = node.translation[1];
    let mut at = node;
    for _ in 0..64 {
        let Some(up) = at.parent.as_ref().and_then(|p| scene.nodes.get(p)) else { break };
        out += up.translation[1];
        at = up;
    }
    out
}

fn courses(scene: &SceneData, look: &str) -> Option<(Courses, f32)> {
    let texture = scene.materials.get(look)?.1.texture_id.as_ref()?;
    let TextureRecipe::Mat { name, path: Some(path), .. } = &scene.textures.get(texture)?.1.recipe else {
        return None;
    };
    let side = (name == "scan").then(|| reze_tex::scan::find(path).ok()).flatten()?.side();
    Some((reze_tex::scan::courses(path)?, 1.0 / side))
}
