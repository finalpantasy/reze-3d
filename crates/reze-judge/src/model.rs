//! A .glb as the judge sees it: nodes, triangles, materials, clips, and the pose at any time.

use glam::{DAffine3, DMat4, DQuat, DVec3};
use reze_qa::glb as g;
use reze_qa::receipt::{QaReceipt, Severity};
use std::collections::BTreeMap;

pub struct Prim {
    pub positions: Vec<DVec3>,
    pub normals: Vec<DVec3>,
    pub uvs: Vec<[f64; 2]>,
    pub tris: Vec<[u32; 3]>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub material: Option<usize>,
}

pub struct Node {
    pub name: String,
    pub parent: Option<usize>,
    pub mesh: Option<usize>,
    pub skin: Option<usize>,
    pub t: DVec3,
    pub r: DQuat,
    pub s: DVec3,
    /// Set when the node was written as a matrix.
    pub matrix: Option<DMat4>,
}

pub struct Skin {
    pub joints: Vec<usize>,
    pub inverse_bind: Vec<DMat4>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Path {
    Translation,
    Rotation,
    Scale,
}

pub struct Channel {
    pub node: usize,
    pub path: Path,
    pub times: Vec<f64>,
    /// xyz for translation and scale, xyzw for rotation.
    pub values: Vec<[f64; 4]>,
    pub step: bool,
    pub cubic: bool,
}

pub struct Clip {
    pub name: String,
    pub duration: f64,
    pub channels: Vec<Channel>,
    pub extras: serde_json::Value,
}

pub struct Material {
    pub name: String,
    pub base_texture: Option<usize>,
    pub normal_texture: bool,
    pub orm_texture: bool,
    /// texture indices of the normal, occlusion and metallic-roughness maps
    pub map_textures: Vec<usize>,
    pub alpha_mode: String,
    pub alpha: f64,
    pub transmission: bool,
    pub double_sided: bool,
}

/// A lamp on a node; it shines along the node's -z.
pub struct Lamp {
    pub node: usize,
    pub power: f64,
    /// Half the opening of a spot, none for a bulb that shines all round.
    pub cone: Option<f64>,
    pub range: Option<f64>,
}

pub struct Model {
    pub nodes: Vec<Node>,
    /// Nodes of the shown scene, parents before children.
    pub order: Vec<usize>,
    pub meshes: Vec<Vec<Prim>>,
    pub materials: Vec<Material>,
    /// Raw bytes of each image, or why they could not be read.
    pub images: Vec<Result<Vec<u8>, String>>,
    /// texture index to image index
    pub textures: Vec<Option<usize>>,
    pub skins: Vec<Skin>,
    pub clips: Vec<Clip>,
    /// Problems found while reading (reported under C1).
    pub problems: Vec<[String; 3]>,
    /// Lamps in the file (`KHR_lights_punctual`), sun left out.
    pub lamps: Vec<Lamp>,
    /// Size of the file.
    pub bytes: usize,
}

fn json_chunk(bytes: &[u8]) -> serde_json::Value {
    let len = bytes.get(12..16).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    len.and_then(|l| bytes.get(20..20 + l))
        .and_then(|j| serde_json::from_slice(j).ok())
        .unwrap_or_default()
}

fn lamps(raw: &serde_json::Value) -> Vec<Lamp> {
    let key = "KHR_lights_punctual";
    let nodes = raw["nodes"].as_array().map_or(&[][..], Vec::as_slice);
    let of = |n: &serde_json::Value| {
        let l = &raw["extensions"][key]["lights"][n["extensions"][key]["light"].as_u64()? as usize];
        let spot = match l["type"].as_str()? {
            "spot" => Some(l["spot"]["outerConeAngle"].as_f64().unwrap_or(std::f64::consts::FRAC_PI_4)),
            "point" => None,
            _ => return None,
        };
        Some((l["intensity"].as_f64().unwrap_or(1.0), spot, l["range"].as_f64()))
    };
    nodes.iter().enumerate().filter_map(|(node, n)| of(n).map(|(power, cone, range)| Lamp { node, power, cone, range })).collect()
}

pub fn load(bytes: &[u8]) -> Result<Model, String> {
    let mut receipt = QaReceipt::new(String::new(), None, true);
    let parsed = g::parse_glb(bytes, &mut receipt);
    let mut problems: Vec<[String; 3]> = receipt
        .findings
        .iter()
        .filter(|f| f.severity == Severity::Fail)
        .map(|f| [format!("{}: {}", f.code, f.message), "a valid glTF 2.0 file".into(), f.subject.clone()])
        .collect();
    let Some(p) = parsed else {
        return Err(problems.iter().map(|p| format!("{} at {}", p[0], p[2])).collect::<Vec<_>>().join("; "));
    };
    // Indices out of range would make the rest unsafe to read.
    let root = &p.root;
    if problems.iter().any(|m| m[0].contains("CYCLE") || m[0].contains("PARENT")) {
        return Err(problems.iter().map(|p| format!("{} at {}", p[0], p[2])).collect::<Vec<_>>().join("; "));
    }

    let mut nodes: Vec<Node> = root
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let q = n.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]);
            Node {
                name: n.name.clone().unwrap_or_else(|| format!("node{i}")),
                parent: None,
                mesh: n.mesh.filter(|&m| m < root.meshes.len()),
                skin: n.skin.filter(|&s| s < root.skins.len()),
                t: n.translation.map(DVec3::from_array).unwrap_or(DVec3::ZERO),
                r: DQuat::from_xyzw(q[0], q[1], q[2], q[3]).normalize(),
                s: n.scale.map(DVec3::from_array).unwrap_or(DVec3::ONE),
                matrix: n.matrix.map(|m| DMat4::from_cols_array(&m)),
            }
        })
        .collect();
    for (i, n) in root.nodes.iter().enumerate() {
        for &c in &n.children {
            if c < nodes.len() {
                nodes[c].parent = Some(i);
            }
        }
    }
    let roots: Vec<usize> = root
        .scenes
        .get(root.scene.unwrap_or(0))
        .map(|s| s.nodes.clone())
        .unwrap_or_else(|| (0..nodes.len()).filter(|&i| nodes[i].parent.is_none()).collect());
    let mut order = Vec::new();
    let mut seen = vec![false; nodes.len()];
    let mut stack: Vec<usize> = roots.into_iter().rev().collect();
    while let Some(i) = stack.pop() {
        if i >= nodes.len() || seen[i] {
            continue;
        }
        seen[i] = true;
        order.push(i);
        stack.extend(root.nodes[i].children.iter().rev());
    }

    let mut meshes = Vec::new();
    for (mi, m) in root.meshes.iter().enumerate() {
        let mut prims = Vec::new();
        for (pi, prim) in m.primitives.iter().enumerate() {
            let owner = root.nodes.iter().find(|n| n.mesh == Some(mi)).and_then(|n| n.name.clone()).unwrap_or_default();
            let at = format!("part {owner} (mesh {mi} primitive {pi})");
            let mode = prim.mode.unwrap_or(4);
            if mode != 4 {
                problems.push([format!("draw mode {mode}"), "4 (triangles)".into(), at]);
                continue;
            }
            let Some(&pos) = prim.attributes.get("POSITION") else {
                problems.push(["no POSITION".into(), "one".into(), at]);
                continue;
            };
            let positions: Vec<DVec3> = match g::read_vec3_f32(&p, pos) {
                Ok(v) => v.iter().map(|v| DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64)).collect(),
                Err(e) => {
                    problems.push([format!("unreadable positions ({e})"), "finite, valid data".into(), at]);
                    continue;
                }
            };
            let indices = match prim.indices {
                Some(a) => g::read_indices(&p, a),
                None => Ok((0..positions.len() as u32).collect()),
            };
            let indices = match indices {
                Ok(i) if i.iter().all(|&x| (x as usize) < positions.len()) && i.len() % 3 == 0 => i,
                _ => {
                    problems.push(["bad triangle indices".into(), "indices inside the vertex list, in threes".into(), at]);
                    continue;
                }
            };
            let attr = |n: &str| prim.attributes.get(n).copied();
            let normals = attr("NORMAL")
                .and_then(|a| g::read_vec3_f32(&p, a).ok())
                .map(|v| v.iter().map(|v| DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64)).collect())
                .unwrap_or_default();
            let uvs = attr("TEXCOORD_0")
                .and_then(|a| g::read_vec2_f32(&p, a).ok())
                .map(|v| v.iter().map(|v| [v[0] as f64, v[1] as f64]).collect())
                .unwrap_or_default();
            let joints: Vec<[u16; 4]> = attr("JOINTS_0").and_then(|a| g::read_joints_u16(&p, a).ok()).unwrap_or_default();
            let weights: Vec<[f32; 4]> = attr("WEIGHTS_0").and_then(|a| g::read_weights_f32(&p, a).ok()).unwrap_or_default();
            if attr("JOINTS_1").is_some() {
                problems.push(["a second joint set".into(), "at most 4 bones per vertex".into(), at.clone()]);
            }
            prims.push(Prim {
                positions,
                normals,
                uvs,
                tris: indices.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
                joints,
                weights,
                material: prim.material.filter(|&m| m < root.materials.len()),
            });
        }
        meshes.push(prims);
    }

    let raw = json_chunk(bytes);
    let materials = root
        .materials
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let pbr = m.pbr_metallic_roughness.as_ref();
            Material {
                name: m.name.clone().unwrap_or_else(|| format!("material{i}")),
                base_texture: pbr.and_then(|p| p.base_color_texture.as_ref()).map(|t| t.index),
                normal_texture: m.normal_texture.is_some(),
                orm_texture: m.occlusion_texture.is_some() && pbr.is_some_and(|p| p.metallic_roughness_texture.is_some()),
                map_textures: m.normal_texture.as_ref().map(|t| t.index).into_iter()
                    .chain(m.occlusion_texture.as_ref().map(|t| t.index))
                    .chain(pbr.and_then(|p| p.metallic_roughness_texture.as_ref()).map(|t| t.index))
                    .collect(),
                alpha_mode: m.alpha_mode.clone().unwrap_or_else(|| "OPAQUE".into()),
                alpha: pbr.and_then(|p| p.base_color_factor).map_or(1.0, |c| c[3]),
                transmission: raw["materials"][i]["extensions"]["KHR_materials_transmission"].is_object(),
                double_sided: m.double_sided.unwrap_or(false),
            }
        })
        .collect();

    let skins = root
        .skins
        .iter()
        .map(|s| {
            let ibm = s.inverse_bind_matrices.and_then(|a| g::read_mat4_f32(&p, a).ok()).unwrap_or_default();
            Skin {
                joints: s.joints.iter().map(|&j| j.min(nodes.len().saturating_sub(1))).collect(),
                inverse_bind: (0..s.joints.len())
                    .map(|i| ibm.get(i).map_or(DMat4::IDENTITY, |m| DMat4::from_cols_array(&m.map(|v| v as f64))))
                    .collect(),
            }
        })
        .collect();

    // Clips with the same name (one per object, as some exporters write them) count as one clip.
    let mut clips: BTreeMap<String, Clip> = BTreeMap::new();
    for (ai, a) in root.animations.iter().enumerate() {
        let name = a.name.clone().unwrap_or_else(|| format!("animation{ai}"));
        let extras = raw["animations"][ai]["extras"].clone();
        let clip = clips.entry(name.clone()).or_insert(Clip { name: name.clone(), duration: 0.0, channels: Vec::new(), extras: serde_json::Value::Null });
        if !extras.is_null() {
            clip.extras = extras;
        }
        for c in &a.channels {
            let path = match c.target.path.as_str() {
                "translation" => Path::Translation,
                "rotation" => Path::Rotation,
                "scale" => Path::Scale,
                _ => continue,
            };
            let (Some(node), Some(s)) = (c.target.node.filter(|&n| n < nodes.len()), a.samplers.get(c.sampler)) else {
                continue;
            };
            let times = g::read_f32_scalar(&p, s.input).unwrap_or_default();
            let values: Vec<[f64; 4]> = if path == Path::Rotation {
                g::read_vec4_f32_normalized(&p, s.output)
                    .unwrap_or_default()
                    .iter()
                    .map(|v| v.map(|x| x as f64))
                    .collect()
            } else {
                g::read_vec3_f32(&p, s.output)
                    .unwrap_or_default()
                    .iter()
                    .map(|v| [v[0] as f64, v[1] as f64, v[2] as f64, 0.0])
                    .collect()
            };
            let interp = s.interpolation.as_deref().unwrap_or("LINEAR");
            let cubic = interp == "CUBICSPLINE";
            let need = times.len() * if cubic { 3 } else { 1 };
            if times.is_empty() || values.len() != need || values.iter().flatten().any(|v| !v.is_finite()) {
                problems.push([format!("a broken sampler ({} times, {} values)", times.len(), values.len()), "matching finite data".into(), format!("clip {name}")]);
                continue;
            }
            clip.duration = clip.duration.max(*times.last().unwrap() as f64);
            clip.channels.push(Channel { node, path, times: times.iter().map(|&t| t as f64).collect(), values, step: interp == "STEP", cubic });
        }
    }

    for n in &mut nodes {
        if !n.t.is_finite() || !n.s.is_finite() || !n.r.is_finite() {
            problems.push(["a non-finite transform".into(), "finite numbers".into(), format!("node {}", n.name)]);
            (n.t, n.r, n.s) = (DVec3::ZERO, DQuat::IDENTITY, DVec3::ONE);
        }
    }

    Ok(Model {
        order,
        meshes,
        materials,
        images: (0..root.images.len()).map(|i| g::read_image_bytes(&p, i)).collect(),
        textures: root.textures.iter().map(|t| t.source.filter(|&s| s < root.images.len())).collect(),
        skins,
        clips: clips.into_values().collect(),
        nodes,
        lamps: lamps(&raw),
        bytes: bytes.len(),
        problems,
    })
}

impl Channel {
    fn key(&self, i: usize) -> [f64; 4] {
        self.values[if self.cubic { i * 3 + 1 } else { i }]
    }

    pub fn sample(&self, t: f64) -> [f64; 4] {
        let n = self.times.len();
        let i = self.times.partition_point(|&k| k <= t);
        if i == 0 {
            return self.key(0);
        }
        if i >= n {
            return self.key(n - 1);
        }
        let (a, b) = (i - 1, i);
        if self.step {
            return self.key(a);
        }
        let dt = self.times[b] - self.times[a];
        let u = (t - self.times[a]) / dt;
        if self.cubic {
            let (u2, u3) = (u * u, u * u * u);
            let mut out = [0.0; 4];
            for (k, o) in out.iter_mut().enumerate() {
                *o = (2.0 * u3 - 3.0 * u2 + 1.0) * self.key(a)[k]
                    + (u3 - 2.0 * u2 + u) * dt * self.values[a * 3 + 2][k]
                    + (-2.0 * u3 + 3.0 * u2) * self.key(b)[k]
                    + (u3 - u2) * dt * self.values[b * 3][k];
            }
            return out;
        }
        let (x, y) = (self.key(a), self.key(b));
        if self.path == Path::Rotation {
            let q = DQuat::from_array(x).normalize().slerp(DQuat::from_array(y).normalize(), u);
            return q.to_array();
        }
        std::array::from_fn(|k| x[k] + (y[k] - x[k]) * u)
    }
}

impl Model {
    pub fn clip(&self, name: &str) -> Option<&Clip> {
        self.clips.iter().find(|c| c.name == name)
    }

    /// Local (translation, rotation, scale) of a node, in a clip at time t.
    pub fn local(&self, node: usize, clip: Option<&Clip>, t: f64) -> (DVec3, DQuat, DVec3) {
        let n = &self.nodes[node];
        let (mut tr, mut r, mut s) = (n.t, n.r, n.s);
        if let Some(c) = clip {
            for ch in c.channels.iter().filter(|c| c.node == node) {
                let v = ch.sample(t);
                match ch.path {
                    Path::Translation => tr = DVec3::new(v[0], v[1], v[2]),
                    Path::Rotation => r = DQuat::from_array(v).normalize(),
                    Path::Scale => s = DVec3::new(v[0], v[1], v[2]),
                }
            }
        }
        (tr, r, s)
    }

    /// World matrix of every node.
    pub fn pose(&self, clip: Option<&Clip>, t: f64) -> Vec<DMat4> {
        let mut local: Vec<DMat4> = self
            .nodes
            .iter()
            .map(|n| n.matrix.unwrap_or_else(|| DMat4::from_scale_rotation_translation(n.s, n.r, n.t)))
            .collect();
        if let Some(c) = clip {
            for ch in &c.channels {
                let (tr, r, s) = self.local(ch.node, clip, t);
                local[ch.node] = DMat4::from_scale_rotation_translation(s, r, tr);
            }
        }
        let mut world = local.clone();
        for &i in &self.order {
            if let Some(p) = self.nodes[i].parent {
                world[i] = world[p] * local[i];
            }
        }
        world
    }

    /// World positions of one mesh primitive on a node, skinned if the node has a skin.
    pub fn world_positions(&self, node: usize, prim: &Prim, world: &[DMat4]) -> Vec<DVec3> {
        if let Some(skin) = self.nodes[node].skin.map(|s| &self.skins[s]) {
            if prim.joints.len() == prim.positions.len() && prim.weights.len() == prim.positions.len() {
                let mats: Vec<DAffine3> = skin
                    .joints
                    .iter()
                    .zip(&skin.inverse_bind)
                    .map(|(&j, ib)| DAffine3::from_mat4(world[j] * *ib))
                    .collect();
                return prim
                    .positions
                    .iter()
                    .enumerate()
                    .map(|(i, &p)| {
                        let (mut out, mut sum) = (DVec3::ZERO, 0.0);
                        for k in 0..4 {
                            let w = prim.weights[i][k] as f64;
                            if let Some(m) = mats.get(prim.joints[i][k] as usize).filter(|_| w > 0.0) {
                                out += m.transform_point3(p) * w;
                                sum += w;
                            }
                        }
                        if sum > 1e-6 {
                            out / sum
                        } else {
                            p
                        }
                    })
                    .collect();
            }
        }
        prim.positions.iter().map(|&p| world[node].transform_point3(p)).collect()
    }
}
