//! FBX through ufbx (MIT): meshes, materials, textures, node tree, skins and baked animation.

use std::path::Path;


use crate::{map, Channel, Clip, Material, Mesh, Model, Node, Options, Prim, Skin, TextureFiles, Up};

fn f3(v: ufbx::Vec3) -> [f64; 3] {
    [v.x, v.y, v.z]
}

fn matrix(m: &ufbx::Matrix) -> [f32; 16] {
    [m.m00, m.m10, m.m20, 0.0, m.m01, m.m11, m.m21, 0.0, m.m02, m.m12, m.m22, 0.0, m.m03, m.m13, m.m23, 1.0].map(|v| v as f32)
}

fn texture(model: &mut Model, map: &ufbx::MaterialMap, dir: &Path, files: &mut TextureFiles) -> Option<usize> {
    let t = map.texture.as_ref()?;
    let file = t.relative_filename.replace('\\', "/");
    let name = Path::new(&file).file_name().map_or_else(|| "texture".to_string(), |n| n.to_string_lossy().into_owned());
    if !t.content.is_empty() {
        // Separate FBX videos can be embedded under the same filename.
        if let Some(i) = model.images.iter().position(|i| i.name == name && i.data[..] == t.content[..]) {
            return Some(i);
        }
        return model.texture_bytes(name, t.content.to_vec());
    }
    let beside = dir.join(&file);
    files.load(model, &if beside.exists() { beside } else { dir.join(&name) })
}

fn material(model: &mut Model, m: &ufbx::Material, dir: &Path, files: &mut TextureFiles) -> Material {
    let mut out = Material { name: m.element.name.to_string(), ..Default::default() };
    let pbr = &m.pbr;
    if pbr.base_color.has_value {
        let factor = if pbr.base_factor.has_value { pbr.base_factor.value_vec4.x } else { 1.0 };
        let c = f3(ufbx::Vec3 { x: pbr.base_color.value_vec4.x, y: pbr.base_color.value_vec4.y, z: pbr.base_color.value_vec4.z });
        out.base_color = [(c[0] * factor) as f32, (c[1] * factor) as f32, (c[2] * factor) as f32, 1.0];
    }
    if pbr.metalness.has_value {
        out.metallic = pbr.metalness.value_vec4.x as f32;
    }
    if pbr.roughness.has_value {
        out.roughness = (pbr.roughness.value_vec4.x as f32).clamp(0.0, 1.0);
    }
    if pbr.opacity.has_value && pbr.opacity.value_vec4.x < 1.0 {
        out.base_color[3] = pbr.opacity.value_vec4.x as f32;
        out.alpha = "BLEND";
    }
    if pbr.emission_color.has_value {
        let factor = if pbr.emission_factor.has_value { pbr.emission_factor.value_vec4.x } else { 1.0 };
        let c = pbr.emission_color.value_vec4;
        out.emissive = [(c.x * factor) as f32, (c.y * factor) as f32, (c.z * factor) as f32];
    }
    out.base_texture = texture(model, &pbr.base_color, dir, files);
    out.normal_texture = texture(model, &pbr.normal_map, dir, files);
    out.emissive_texture = texture(model, &pbr.emission_color, dir, files);
    if out.base_texture.is_some() {
        out.base_color[..3].copy_from_slice(&[1.0; 3]);
    }
    out
}

/// One prim for each material part. Only share vertices whose corner attributes agree.
fn prims(m: &ufbx::Mesh, materials: &[usize]) -> Vec<Prim> {
    let skin = m.skin_deformers.iter().next();
    let uv1 = m.uv_sets.iter().nth(1).map(|set| &set.vertex_uv).filter(|uv| uv.exists);
    let uv = |t: &ufbx::Vec2| [t.x as f32, 1.0 - t.y as f32];
    m.material_parts
        .iter()
        .enumerate()
        .filter(|(_, part)| part.num_triangles > 0)
        .map(|(slot, part)| {
            let mut p = Prim { material: materials.get(slot).copied(), ..Default::default() };
            let mut head = vec![u32::MAX; m.num_vertices];
            let mut next: Vec<u32> = Vec::new();
            let mut keys: Vec<[u32; 3]> = Vec::new();
            let mut tri = vec![0u32; m.max_face_triangles * 3];
            for &face in part.face_indices.iter() {
                let n = m.triangulate_face(&mut tri, m.faces[face as usize]) as usize;
                for &corner in &tri[..n * 3] {
                    let c = corner as usize;
                    let key = [
                        m.vertex_indices[c],
                        if m.vertex_normal.exists { m.vertex_normal.indices[c] } else { 0 },
                        if m.vertex_uv.exists { m.vertex_uv.indices[c] } else { 0 },
                    ];
                    // Compare values rather than indices for the optional layers.
                    // Direct FBX data can repeat a value at each triangle corner.
                    let chart = uv1.map(|layer| uv(&layer[c]));
                    let paint = m.vertex_color.exists.then(|| {
                        let v = m.vertex_color[c];
                        [v.x, v.y, v.z, v.w].map(|x| x as f32)
                    });
                    let matches = |i: usize| keys[i] == key
                        && chart.is_none_or(|t| p.uvs1[i] == t)
                        && paint.is_none_or(|c| p.colors[i] == c);
                    let slot = key[0] as usize;
                    let mut at = head[slot];
                    while at != u32::MAX && !matches(at as usize) {
                        at = next[at as usize];
                    }
                    if at == u32::MAX {
                        at = keys.len() as u32;
                        keys.push(key);
                        next.push(head[slot]);
                        head[slot] = at;
                        let v = m.vertices[slot];
                        p.positions.push([v.x as f32, v.y as f32, v.z as f32]);
                        if m.vertex_normal.exists {
                            let n = m.vertex_normal.values[key[1] as usize];
                            let v = glam::DVec3::new(n.x, n.y, n.z).normalize_or_zero();
                            p.normals.push(if v == glam::DVec3::ZERO { [0.0, 1.0, 0.0] } else { v.as_vec3().to_array() });
                        }
                        if m.vertex_uv.exists {
                            p.uvs.push(uv(&m.vertex_uv.values[key[2] as usize]));
                        }
                        if let Some(t) = chart {
                            p.uvs1.push(t);
                        }
                        if let Some(c) = paint {
                            p.colors.push(c);
                        }
                        if let Some(skin) = skin {
                            let (mut joints, mut weights) = ([0u16; 4], [0.0f32; 4]);
                            let sv = skin.vertices[slot];
                            // ufbx lists the strongest weights first
                            let from = sv.weight_begin as usize;
                            for (k, w) in skin.weights.as_ref()[from..from + sv.num_weights as usize].iter().take(4).enumerate() {
                                joints[k] = w.cluster_index as u16;
                                weights[k] = w.weight as f32;
                            }
                            let sum: f32 = weights.iter().sum();
                            if sum > 0.0 {
                                weights = weights.map(|w| w / sum);
                            } else {
                                weights[0] = 1.0;
                            }
                            p.joints.push(joints);
                            p.weights.push(weights);
                        }
                    }
                    p.indices.push(at);
                }
            }
            p
        })
        .collect()
}

pub fn load(path: &Path, options: Options) -> Result<Model, String> {
    let file = map(path)?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut opts = ufbx::LoadOpts {
        target_axes: ufbx::CoordinateAxes::right_handed_y_up(),
        target_unit_meters: 1.0,
        space_conversion: ufbx::SpaceConversion::ModifyGeometry,
        geometry_transform_handling: ufbx::GeometryTransformHandling::ModifyGeometry,
        generate_missing_normals: true,
        ..Default::default()
    };
    if options.unit.is_some() {
        // the override says what one file unit is, whatever the file claims
        opts.target_unit_meters = 0.0;
    }
    if options.up.is_some() {
        opts.target_axes = ufbx::CoordinateAxes::default();
    }
    let scene = ufbx::load_memory(&file, opts).map_err(|e| format!("cannot read FBX: {}", &*e.description))?;
    let mut model = Model { format: "fbx", units: format!("1 file unit = {} m, turned to Y up", scene.settings.unit_meters), ..Default::default() };

    let mut files = TextureFiles::default();
    for m in &scene.materials {
        let made = material(&mut model, m, dir, &mut files);
        model.materials.push(made);
    }
    for mesh in &scene.meshes {
        let materials: Vec<usize> = mesh.materials.iter().map(|m| m.element.typed_id as usize).collect();
        let name = if mesh.element.name.is_empty() {
            mesh.element.instances.iter().next().map_or_else(|| "mesh".to_string(), |n| n.element.name.to_string())
        } else {
            mesh.element.name.to_string()
        };
        model.meshes.push(Mesh { name, prims: prims(mesh, &materials) });
    }
    // the root node is left out unless it carries a transform
    let root = &scene.nodes[0];
    let t = &root.local_transform;
    let plain = f3(t.translation) == [0.0; 3] && f3(t.scale) == [1.0; 3] && (t.rotation.w.abs() - 1.0).abs() < 1e-9;
    let skip = usize::from(plain);
    let index = |n: &ufbx::Node| (n.element.typed_id as usize).checked_sub(skip);
    for n in scene.nodes.iter().skip(skip) {
        let t = &n.local_transform;
        model.nodes.push(Node {
            name: if n.element.name.is_empty() { "root".into() } else { n.element.name.to_string() },
            parent: n.parent.as_ref().and_then(|p| index(p)),
            translation: f3(t.translation),
            rotation: [t.rotation.x, t.rotation.y, t.rotation.z, t.rotation.w],
            scale: f3(t.scale),
            mesh: n.mesh.as_ref().map(|m| m.element.typed_id as usize),
            skin: None,
        });
    }
    for (mi, mesh) in scene.meshes.iter().enumerate() {
        let Some(deformer) = mesh.skin_deformers.iter().next() else { continue };
        let (mut joints, mut inverse_bind) = (Vec::new(), Vec::new());
        for cluster in &deformer.clusters {
            let joint = cluster.bone_node.as_ref().and_then(|b| index(b)).ok_or("a skin cluster has no bone")?;
            joints.push(joint);
            inverse_bind.push(matrix(&cluster.geometry_to_bone));
        }
        if joints.is_empty() {
            continue;
        }
        let skin = model.skins.len();
        model.skins.push(Skin { name: deformer.element.name.to_string(), joints, inverse_bind });
        for node in model.nodes.iter_mut().filter(|n| n.mesh == Some(mi)) {
            node.skin = Some(skin);
        }
    }
    for (lost, what) in [
        (!scene.blend_deformers.is_empty(), "shape keys are not carried over"),
        (!scene.lights.is_empty(), "lights are not carried over"),
        (!scene.cameras.is_empty(), "cameras are not carried over"),
        (scene.meshes.iter().any(|m| m.color_sets.len() > 1), "only the first vertex color layer is carried over"),
        (scene.meshes.iter().any(|m| m.uv_sets.len() > 2), "only the first two UV maps are carried over"),
        (scene.meshes.iter().any(|m| m.skin_deformers.iter().next().is_some_and(|s| s.max_weights_per_vertex > 4)), "skin weights beyond the 4 strongest are dropped"),
    ] {
        if lost {
            model.warnings.push(what.into());
        }
    }
    for stack in &scene.anim_stacks {
        let baked = ufbx::bake_anim(&scene, &stack.anim, ufbx::BakeOpts { trim_start_time: true, ..Default::default() })
            .map_err(|e| format!("cannot bake animation: {}", &*e.description))?;
        let mut channels = Vec::new();
        for n in baked.nodes.iter() {
            let Some(node) = (n.typed_id as usize).checked_sub(skip).filter(|&i| i < model.nodes.len()) else { continue };
            let rest = model.nodes[node].clone();
            let mut add = |path: &'static str, times: Vec<f32>, values: Vec<f32>, rest: &[f64]| {
                let moves = values.chunks_exact(rest.len()).any(|v| v.iter().zip(rest).any(|(a, b)| (*a as f64 - b).abs() > 1e-5));
                if moves {
                    channels.push(Channel { node, path, interpolation: "LINEAR", times, values });
                }
            };
            add(
                "translation",
                n.translation_keys.iter().map(|k| k.time as f32).collect(),
                n.translation_keys.iter().flat_map(|k| f3(k.value).map(|v| v as f32)).collect(),
                &rest.translation,
            );
            add(
                "rotation",
                n.rotation_keys.iter().map(|k| k.time as f32).collect(),
                n.rotation_keys.iter().flat_map(|k| [k.value.x, k.value.y, k.value.z, k.value.w].map(|v| v as f32)).collect(),
                &rest.rotation,
            );
            add(
                "scale",
                n.scale_keys.iter().map(|k| k.time as f32).collect(),
                n.scale_keys.iter().flat_map(|k| f3(k.value).map(|v| v as f32)).collect(),
                &rest.scale,
            );
        }
        if !channels.is_empty() {
            model.clips.push(Clip { name: stack.element.name.to_string(), channels });
        }
    }
    if let Some(unit) = options.unit {
        model.units = format!("1 file unit = {unit} m (given)");
    }
    model.add_root(options.unit.unwrap_or(1.0), options.up == Some(Up::Z));
    Ok(model)
}
