//! What is in the model: nodes, meshes, moving parts; and the facing/unit/origin change.
use crate::glb::{for_each, list, Doc};
use glam::{Mat4, Quat, Vec3};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

#[derive(Clone)]
pub struct Prim {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<[f32; 2]>,
    /// (joint numbers, weights) per vertex for skinned meshes
    pub skin: Vec<([u32; 4], [f32; 4])>,
    pub indices: Vec<u32>,
    pub material: Option<usize>,
}

pub struct Node {
    pub name: String,
    pub parent: Option<usize>,
    pub world: Mat4,
    pub mesh: Option<usize>,
    pub skin: Option<usize>,
    pub animated: bool,
}

pub struct Scene {
    pub nodes: Vec<Node>,
    pub meshes: Vec<Vec<Prim>>,
}

fn vec3s(d: &Doc, i: &Value) -> Result<Vec<Vec3>, String> {
    let Some(i) = i.as_u64() else { return Ok(Vec::new()) };
    let (f, n) = d.floats(i as usize)?;
    Ok(f.chunks_exact(n.max(3)).map(|c| Vec3::new(c[0], c[1], c[2])).collect())
}

pub fn local_matrix(n: &Value) -> Mat4 {
    let get = |k: &str, i: usize, d: f32| {
        n[k][i]
            .as_f64()
            .map(|v| v as f32)
            .filter(|v| v.is_finite())
            .unwrap_or(d)
    };
    if n["matrix"].is_array() {
        let arr: [f32; 16] = std::array::from_fn(|i| get("matrix", i, 0.0));
        let m = Mat4::from_cols_array(&arr);
        return if m.is_finite() { m } else { Mat4::IDENTITY };
    }
    let q = Quat::from_xyzw(
        get("rotation", 0, 0.0),
        get("rotation", 1, 0.0),
        get("rotation", 2, 0.0),
        get("rotation", 3, 1.0),
    );
    let q = if q.is_finite() && q.length_squared() > 1e-12 {
        q.normalize()
    } else {
        Quat::IDENTITY
    };
    Mat4::from_scale_rotation_translation(
        Vec3::new(get("scale", 0, 1.0), get("scale", 1, 1.0), get("scale", 2, 1.0)),
        q,
        Vec3::new(get("translation", 0, 0.0), get("translation", 1, 0.0), get("translation", 2, 0.0)),
    )
}

pub fn read(d: &Doc) -> Result<Scene, String> {
    let j = &d.json;
    let mut meshes = Vec::new();
    for m in list(j, "meshes") {
        let mut prims = Vec::new();
        for p in list(m, "primitives") {
            if p["mode"].as_u64().unwrap_or(4) != 4 {
                return Err("only triangle meshes can be shipped; triangulate the model".into());
            }
            if p.pointer("/extensions/KHR_draco_mesh_compression").is_some() || p.pointer("/extensions/EXT_meshopt_compression").is_some() {
                return Err("the input mesh is already compressed; export it uncompressed".into());
            }
            let a = &p["attributes"];
            let positions = vec3s(d, &a["POSITION"])?;
            let indices = match p["indices"].as_u64() {
                Some(i) => d.ints(i as usize)?.0,
                None => (0..positions.len() as u32).collect(),
            };
            if indices.len() % 3 != 0 || indices.iter().any(|&i| i as usize >= positions.len()) {
                return Err("a mesh has indices that point past its vertices".into());
            }
            let uvs = match a["TEXCOORD_0"].as_u64() {
                Some(i) => {
                    let k = uv_scale(d, i as usize, &p["material"]);
                    d.floats(i as usize)?.0.chunks_exact(2).map(|c| [c[0] * k[0], c[1] * k[1]]).collect()
                }
                None => Vec::new(),
            };
            let skin = match (a["JOINTS_0"].as_u64(), a["WEIGHTS_0"].as_u64()) {
                (Some(ji), Some(wi)) => {
                    let (js, _) = d.ints(ji as usize)?;
                    let (ws, _) = d.floats(wi as usize)?;
                    js.chunks_exact(4).zip(ws.chunks_exact(4)).map(|(j, w)| ([j[0], j[1], j[2], j[3]], [w[0], w[1], w[2], w[3]])).collect()
                }
                _ => Vec::new(),
            };
            let normals = vec3s(d, &a["NORMAL"])?;
            for (len, what) in [(normals.len(), "normals"), (uvs.len(), "UVs"), (skin.len(), "skin weights")] {
                if len != 0 && len != positions.len() {
                    return Err(format!("a mesh has {len} {what} for {} vertices", positions.len()));
                }
            }
            prims.push(Prim { positions, normals, uvs, skin, indices, material: p["material"].as_u64().map(|v| v as usize) });
        }
        meshes.push(prims);
    }

    let raw = list(j, "nodes");
    let mut parent = vec![None; raw.len()];
    for (i, n) in raw.iter().enumerate() {
        for c in list(n, "children") {
            let c = c.as_u64().unwrap_or(u64::MAX) as usize;
            if c >= raw.len() || parent[c].is_some() || c == i {
                return Err("the node tree is broken (bad or shared child)".into());
            }
            parent[c] = Some(i);
        }
    }
    let animated: HashSet<u64> = list(j, "animations")
        .iter()
        .flat_map(|a| list(a, "channels"))
        .filter_map(|c| c["target"]["node"].as_u64())
        .collect();
    let mut nodes = Vec::new();
    for (i, n) in raw.iter().enumerate() {
        let mut world = local_matrix(n);
        let (mut up, mut steps) = (parent[i], 0);
        while let Some(p) = up {
            world = local_matrix(&raw[p]) * world;
            up = parent[p];
            steps += 1;
            if steps > raw.len() {
                return Err("the node tree has a loop".into());
            }
        }
        let mesh = n["mesh"].as_u64().map(|v| v as usize);
        if mesh.is_some_and(|m| m >= meshes.len()) {
            return Err("a node points to a missing mesh".into());
        }
        nodes.push(Node {
            name: n["name"].as_str().map_or_else(|| format!("node{i}"), str::to_string),
            parent: parent[i],
            world,
            mesh,
            skin: n["skin"].as_u64().map(|v| v as usize),
            animated: animated.contains(&(i as u64)),
        });
    }
    Ok(Scene { nodes, meshes })
}

impl Scene {
    /// The node that moves this mesh node: itself if animated, else the nearest named group.
    pub fn part_of(&self, mut i: usize) -> usize {
        loop {
            let n = &self.nodes[i];
            let Some(p) = n.parent else { return i };
            if n.animated {
                return i;
            }
            if n.mesh.is_none() && !self.nodes[p].animated {
                return i;
            }
            i = p;
        }
    }

    pub fn bounds(&self) -> (Vec3, Vec3) {
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for n in &self.nodes {
            for prim in n.mesh.map_or(&[][..], |m| &self.meshes[m]) {
                // skinned vertices are already in model space
                let world = if n.skin.is_some() { Mat4::IDENTITY } else { n.world };
                for &p in &prim.positions {
                    let p = world.transform_point3(p);
                    lo = lo.min(p);
                    hi = hi.max(p);
                }
            }
        }
        (lo, hi)
    }

    /// Triangles drawn (an instanced mesh counts every time).
    pub fn triangles(&self) -> usize {
        self.nodes.iter().filter_map(|n| n.mesh).flat_map(|m| &self.meshes[m]).map(|p| p.indices.len() / 3).sum()
    }
}

/// Turn the model to face `-z` and/or change units, in every place that holds a position or direction.
pub fn convert(d: &mut Doc, turn: bool, scale: f32) -> Result<(), String> {
    if !turn && scale == 1.0 {
        return Ok(());
    }
    let sign = if turn { [-1.0f32, 1.0, -1.0] } else { [1.0; 3] };
    let mut done: HashMap<(u64, u8), usize> = HashMap::new();
    let mut plan: Vec<(String, u8)> = Vec::new(); // JSON pointers to accessor references and their kind
    const POINT: u8 = 0;
    const DIRECTION: u8 = 1;
    const QUAT: u8 = 2;
    const MATRIX: u8 = 3;
    for (mi, m) in list(&d.json, "meshes").iter().enumerate() {
        for (pi, p) in list(m, "primitives").iter().enumerate() {
            let base = format!("/meshes/{mi}/primitives/{pi}");
            for (name, kind) in [("POSITION", POINT), ("NORMAL", DIRECTION), ("TANGENT", DIRECTION)] {
                plan.push((format!("{base}/attributes/{name}"), kind));
                for t in 0..list(p, "targets").len() {
                    // morph offsets scale like points, normal offsets only turn
                    plan.push((format!("{base}/targets/{t}/{name}"), kind));
                }
            }
        }
    }
    for s in 0..list(&d.json, "skins").len() {
        plan.push((format!("/skins/{s}/inverseBindMatrices"), MATRIX));
    }
    for (ai, a) in list(&d.json, "animations").iter().enumerate() {
        for c in list(a, "channels") {
            let kind = match c["target"]["path"].as_str() {
                Some("translation") => POINT,
                Some("rotation") => QUAT,
                _ => continue,
            };
            plan.push((format!("/animations/{ai}/samplers/{}/output", c["sampler"].as_u64().unwrap_or(0)), kind));
        }
    }
    for (pointer, kind) in plan {
        let Some(old) = d.json.pointer(&pointer).and_then(Value::as_u64) else { continue };
        let new = match done.get(&(old, kind)) {
            Some(&n) => n,
            None => {
                let (mut f, n) = d.floats(old as usize)?;
                for row in f.chunks_exact_mut(n) {
                    match kind {
                        POINT => (0..3).for_each(|k| row[k] *= sign[k] * scale),
                        DIRECTION => (0..3).for_each(|k| row[k] *= sign[k]),
                        QUAT => (0..3).for_each(|k| row[k] *= sign[k]),
                        _ => convert_matrix(row, sign, scale),
                    }
                }
                let t = d.json["accessors"][old as usize]["type"].as_str().unwrap_or("VEC3").to_string();
                let new = d.add_floats(&f, &t);
                done.insert((old, kind), new);
                new
            }
        };
        if let Some(slot) = d.json.pointer_mut(&pointer) {
            *slot = json!(new);
        }
    }
    for_each(&mut d.json, "nodes", |n| {
        if let Some(m) = n["matrix"].as_array() {
            let mut m: Vec<f32> = m.iter().map(|v| v.as_f64().unwrap_or(0.0) as f32).collect();
            if m.len() == 16 {
                convert_matrix(&mut m, sign, scale);
                n["matrix"] = json!(m);
            }
        }
        for (key, s) in [("translation", scale), ("rotation", 1.0)] {
            if let Some(a) = n.get_mut(key).and_then(Value::as_array_mut) {
                for (k, v) in a.iter_mut().enumerate().take(3) {
                    *v = json!(v.as_f64().unwrap_or(0.0) as f32 * sign[k] * s);
                }
            }
        }
    });
    Ok(())
}

fn convert_matrix(m: &mut [f32], sign: [f32; 3], scale: f32) {
    let s = [sign[0], sign[1], sign[2], 1.0];
    for col in 0..4 {
        for row in 0..4 {
            m[col * 4 + row] *= s[row] * s[col] * if col == 3 && row < 3 { scale } else { 1.0 };
        }
    }
}

/// Move the model so its middle is at x = z = 0 and, with `ground`, its base at y = 0. Returns the move.
pub fn recenter(d: &mut Doc, scene: &Scene, tolerance: f32, ground: bool) -> Result<Vec3, String> {
    let (lo, hi) = scene.bounds();
    let offset = Vec3::new(-(lo.x + hi.x) / 2.0, if ground { -lo.y } else { 0.0 }, -(lo.z + hi.z) / 2.0);
    if offset.length() <= tolerance || lo.x > hi.x {
        return Ok(Vec3::ZERO);
    }
    if !list(&d.json, "skins").is_empty() {
        // moving it would leave the bind pose behind: the origin rule reports it instead
        return Ok(Vec3::ZERO);
    }
    let roots: Vec<usize> = (0..scene.nodes.len()).filter(|&i| scene.nodes[i].parent.is_none()).collect();
    for &r in &roots {
        let n = &mut d.json["nodes"][r];
        if n["matrix"].is_array() {
            for k in 0..3 {
                let v = n["matrix"][12 + k].as_f64().unwrap_or(0.0) as f32;
                n["matrix"][12 + k] = json!(v + offset[k]);
            }
        } else {
            let t: [f32; 3] = std::array::from_fn(|k| n["translation"][k].as_f64().unwrap_or(0.0) as f32 + offset[k]);
            n["translation"] = json!(t);
        }
    }
    // clips that move a root must move with it
    for a in 0..list(&d.json, "animations").len() {
        for c in list(&d.json["animations"][a], "channels").to_vec() {
            let node = c["target"]["node"].as_u64().unwrap_or(u64::MAX) as usize;
            if c["target"]["path"] != "translation" || !roots.contains(&node) {
                continue;
            }
            let s = c["sampler"].as_u64().unwrap_or(0) as usize;
            let old = d.json["animations"][a]["samplers"][s]["output"].as_u64().unwrap_or(0) as usize;
            let cubic = d.json["animations"][a]["samplers"][s]["interpolation"] == "CUBICSPLINE";
            let (mut f, _) = d.floats(old)?;
            for (i, row) in f.chunks_exact_mut(3).enumerate() {
                if !cubic || i % 3 == 1 {
                    (0..3).for_each(|k| row[k] += offset[k]);
                }
            }
            let new = d.add_floats(&f, "VEC3");
            d.json["animations"][a]["samplers"][s]["output"] = json!(new);
        }
    }
    Ok(offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_matrix_handles_zero_quaternion_without_nan() {
        let node = json!({
            "translation": [1.0, 2.0, 3.0],
            "rotation": [0.0, 0.0, 0.0, 0.0],
            "scale": [1.0, 1.0, 1.0]
        });
        let m = local_matrix(&node);
        assert!(m.is_finite(), "zero quaternion must not produce NaN matrix: {m:?}");
        assert_eq!(m.w_axis.truncate(), Vec3::new(1.0, 2.0, 3.0));
    }
}

/// Whole-number UVs get their real size from the texture that uses them. The writer keeps
/// the stored numbers; only the size and shape measurements here need the real ones.
fn uv_scale(d: &Doc, accessor: usize, material: &Value) -> [f32; 2] {
    let a = &d.json["accessors"][accessor];
    let max = match a["componentType"].as_u64() {
        Some(5120) => 127.0,
        Some(5121) => 255.0,
        Some(5122) => 32767.0,
        Some(5123) => 65535.0,
        _ => return [1.0; 2],
    };
    if a["normalized"].as_bool().unwrap_or(false) {
        return [1.0; 2];
    }
    let m = material.as_u64().map_or(&Value::Null, |i| &d.json["materials"][i as usize]);
    find_scale(m).unwrap_or([1.0 / max; 2])
}

/// The first texture scale of a material, base color before the others.
fn find_scale(v: &Value) -> Option<[f32; 2]> {
    let of = |t: &Value| {
        let s = t.pointer("/extensions/KHR_texture_transform/scale")?;
        Some([s[0].as_f64()? as f32, s[1].as_f64()? as f32])
    };
    if let Some(s) = v.pointer("/pbrMetallicRoughness/baseColorTexture").and_then(of) {
        return Some(s);
    }
    v.as_object()?.iter().filter(|(k, _)| *k != "extras").find_map(|(_, child)| of(child).or_else(|| find_scale(child)))
}
