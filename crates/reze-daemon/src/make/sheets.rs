//! A finished sheet is a set of maps AND the meshes that address them.
//! Replay those together, before output packing, LODs and validation.
use reze_atlas::{Mesh, Model, Plan};
use reze_scene::disk_cache::results::{Fingerprint, Record};
use reze_types::{ExportSceneView, MatId, MaterialDef, MeshId, NodeDef, PartId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

fn key(model: &Model, plan: &Plan, raw: &Value) -> Option<Record> {
    let mut hash = Fingerprint::new("make/finished-sheets/1")?;
    // The compiled plan contains the high/low bindings, tints, shifts and
    // exclusions. Budget fitting and --textures can change the options later.
    let effective = plan
        .atlas
        .as_ref()
        .map(|a| (a.size, a.count, a.density.to_bits(), a.even, a.share, a.pad));
    hash.json(&(
        raw,
        effective,
        &model.nodes,
        &model.clips,
        &model.skeletons,
        &model.attached,
    ))?;
    hash.json(&(&model.materials, model.meshes.len(), model.textures.len()))?;
    for mesh in &model.meshes {
        hash.json(&(&mesh.id, mesh.handle, &mesh.material))?;
        hash.mesh(&mesh.data)?;
    }
    for (id, maps) in &model.textures {
        // A label such as "atlas0" alone does not identify the pixels.
        hash.json(&(id, maps.size, &maps.content_hash, &maps.stats))?;
        hash.bytes(&maps.albedo_png);
        hash.bytes(&maps.normal_png);
        hash.bytes(&maps.orm_png);
    }
    Some(hash.finish())
}

// Finishing may remove nodes or split one across sheets. Refer back to the
// exact source transform instead of round-tripping f64 placements through JSON.
#[derive(Deserialize, Serialize)]
struct Placement {
    source: usize,
    id: String,
    handle: PartId,
    mesh: Option<String>,
}

impl Placement {
    fn apply(&self, base: &NodeDef) -> NodeDef {
        NodeDef {
            id: self.id.clone(),
            handle: self.handle,
            mesh_id: self.mesh.clone(),
            ..base.clone()
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Sheets {
    report: Value,
    meshes: Vec<(String, MeshId, Option<String>)>,
    materials: Vec<(MatId, MaterialDef)>,
    textures: Vec<(String, bool)>,
    nodes: Vec<Placement>,
}

fn restore(record: &Record, model: &mut Model) -> Option<Value> {
    let saved: Sheets = record.read()?;
    let nodes = saved
        .nodes
        .iter()
        .map(|n| Some(n.apply(model.nodes.get(n.source)?)))
        .collect::<Option<_>>()?;
    let mut textures = BTreeMap::new();
    for (i, (id, original)) in saved.textures.into_iter().enumerate() {
        let maps = if original {
            model.textures.get(&id)?.clone()
        } else {
            record.read_maps(i)?
        };
        textures.insert(id, maps);
    }
    let mut meshes = Vec::with_capacity(saved.meshes.len());
    for (i, (id, handle, material)) in saved.meshes.into_iter().enumerate() {
        meshes.push(Mesh {
            id,
            handle,
            material,
            data: record.read_mesh(i)?,
        });
    }
    // Commit only after every record passed its checksum and decoded.
    model.materials = saved.materials;
    model.nodes = nodes;
    model.meshes = meshes;
    model.textures = textures;
    Some(saved.report)
}

fn keep(record: &Record, model: &Model, original: &ExportSceneView<'_>, report: &Value) -> Option<()> {
    let input = &original.nodes;
    let by_name: HashMap<_, _> = input.iter().enumerate().map(|(i, n)| (n.id.as_str(), i)).collect();
    let mut nodes = Vec::new();
    for n in &model.nodes {
        let source = *by_name.get(n.id.as_str()).or_else(|| {
            let template = n.id.strip_suffix(n.mesh_id.as_deref()?)?.strip_suffix('_')?;
            by_name.get(template)
        })?;
        let placement = Placement {
            source,
            id: n.id.clone(),
            handle: n.handle,
            mesh: n.mesh_id.clone(),
        };
        if placement.apply(input[source]) != *n {
            return None;
        }
        nodes.push(placement);
    }
    let mut meshes = Vec::new();
    for (i, m) in model.meshes.iter().enumerate() {
        record.write_mesh(i, &m.data)?;
        meshes.push((m.id.clone(), m.handle, m.material.clone()));
    }
    let mut textures = Vec::new();
    for (i, (id, maps)) in model.textures.iter().enumerate() {
        let unchanged = original.textures.iter().any(|&(name, src)| name == id && src == maps);
        if !unchanged {
            record.write_maps(i, maps)?;
        }
        textures.push((id.clone(), unchanged));
    }
    // Publish the manifest last. A full pack or interrupted write is a miss.
    record.write(&Sheets {
        report: report.clone(),
        meshes,
        materials: model.materials.clone(),
        textures,
        nodes,
    });
    Some(())
}

pub(super) fn finish(
    model: &mut Model,
    original: &ExportSceneView<'_>,
    raw: &Value,
    plan: &Plan,
) -> Result<(Value, bool), String> {
    let record = key(model, plan, raw);
    if let Some(report) = record.as_ref().and_then(|r| restore(r, model)) {
        return Ok((report, true));
    }
    let pages = if plan.bakes.is_empty() { None } else { reze_scene::disk_cache::bake_pages() };
    let report = reze_atlas::finish_cached(model, plan, pages.as_deref())?;
    if let Some(record) = record {
        keep(&record, model, original, &report);
    }
    Ok((report, false))
}
