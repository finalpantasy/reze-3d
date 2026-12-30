//! Model -> binary FBX 7.4, meters, Y up. The record layout follows Rust3D's writer (MIT OR Apache-2.0).
//! Read back by ufbx in the tests.

use std::{collections::{BTreeMap, BTreeSet, HashMap}, io::Write, path::Path};

use glam::{DMat4, DQuat, EulerRot, Mat4, Quat};

use crate::fbx_container::{write, Node as R, Prop};
use crate::{Channel, Model, Node};

const TICKS: f64 = 46_186_158_000.0;

fn rec(name: &str, props: Vec<Prop>, kids: Vec<R>) -> R {
    R { name: name.into(), props, kids }
}
fn p(name: &str, kind: &str, label: &str, flags: &str, v: Vec<Prop>) -> R {
    let mut props: Vec<Prop> = vec![name.into(), kind.into(), label.into(), flags.into()];
    props.extend(v);
    rec("P", props, vec![])
}
fn three(name: &str, kind: &str, v: [f64; 3]) -> R {
    p(name, kind, "", "A", v.map(Prop::from).to_vec())
}
fn value(name: &str, v: f64) -> R {
    p(name, "Number", "", "A", vec![v.into()])
}
fn int(name: &str, v: i32) -> R {
    p(name, "int", "Integer", "", vec![v.into()])
}
fn block(kids: Vec<R>) -> R {
    rec("Properties70", vec![], kids)
}
/// Degrees about X, then Y, then Z, written as close as possible to `to`.
fn angles(q: DQuat, to: [f64; 3]) -> [f64; 3] {
    let (z, y, x) = q.normalize().to_euler(EulerRot::ZYX);
    let v = [x.to_degrees(), y.to_degrees(), z.to_degrees()];
    let wrap = |v: [f64; 3]| [0, 1, 2].map(|i| v[i] - ((v[i] - to[i]) / 360.0).round() * 360.0);
    let far = |v: [f64; 3]| (0..3).map(|i| (v[i] - to[i]).abs()).sum::<f64>();
    let (a, b) = (wrap(v), wrap([v[0] + 180.0, 180.0 - v[1], v[2] + 180.0]));
    if far(b) < far(a) { b } else { a }
}

#[derive(Default)]
struct Out {
    next: i64,
    objects: Vec<R>,
    links: Vec<R>,
    count: BTreeMap<&'static str, i32>,
}
impl Out {
    fn object(&mut self, kind: &'static str, class: &str, name: &str, sub: &str, kids: Vec<R>) -> i64 {
        self.next += 1;
        *self.count.entry(kind).or_default() += 1;
        self.objects.push(rec(kind, vec![self.next.into(), format!("{name}\0\x01{class}").into(), sub.into()], kids));
        self.next
    }
    fn link(&mut self, a: i64, b: i64) {
        self.links.push(rec("C", vec!["OO".into(), a.into(), b.into()], vec![]));
    }
    fn link_to(&mut self, a: i64, b: i64, prop: &str) {
        self.links.push(rec("C", vec!["OP".into(), a.into(), b.into(), prop.into()], vec![]));
    }
    fn curve(&mut self, to: i64, axis: &str, times: &[i64], values: &[f64], step: bool) {
        let c = self.object("AnimationCurve", "AnimCurve", "", "", vec![
            R::of("Default", values[0]),
            R::of("KeyVer", 4008),
            R::of("KeyTime", times.to_vec()),
            R::of("KeyValueFloat", values.iter().map(|v| *v as f32).collect::<Vec<f32>>()),
            R::of("KeyAttrFlags", vec![if step { 0x02i32 } else { 0x04 }]),
            R::of("KeyAttrDataFloat", vec![0.0f32; 4]),
            R::of("KeyAttrRefCount", vec![values.len() as i32]),
        ]);
        self.link_to(c, to, axis);
    }
}

fn element(kind: &str, index: i32, name: &str, map: &str, how: &str, data: Vec<R>) -> R {
    let mut kids = vec![R::of("Version", 101), R::of("Name", name), R::of("MappingInformationType", map), R::of("ReferenceInformationType", how)];
    kids.extend(data);
    rec(kind, vec![index.into()], kids)
}

/// Blender removes polygons using the same set of control points, even for a
/// different winding or material. Give each overlapping sheet its own points
/// while keeping shared edges welded within a sheet.
fn separate_overlaps(index: &mut [i32], points: &mut Vec<f64>, weights: &mut Vec<BTreeMap<u16, f64>>) {
    if index.len() < 6 || weights.len() == index.len() {
        return;
    }
    let mut seen = HashMap::with_capacity(index.len() / 3);
    let mut copies = HashMap::new();
    for triangle in index.chunks_exact_mut(3) {
        // FBX complements the final index of each polygon.
        let mut key = [triangle[0], triangle[1], !triangle[2]];
        key.sort_unstable();
        let layer = seen.entry(key).or_insert(0u32);
        if *layer > 0 {
            triangle[2] = !triangle[2];
            for v in triangle.iter_mut() {
                let original = *v;
                *v = *copies.entry((original, *layer)).or_insert_with(|| {
                    let start = 3 * original as usize;
                    points.extend_from_within(start..start + 3);
                    weights.push(weights[original as usize].clone());
                    weights.len() as i32 - 1
                });
            }
            triangle[2] = !triangle[2];
        }
        *layer += 1;
    }
}

/// One FBX geometry from the parts of a mesh. Returns it, its materials in slot order, and per welded point its
/// joint weights.
fn geometry(model: &Model, mesh: usize) -> (Vec<R>, Vec<Option<usize>>, Vec<BTreeMap<u16, f64>>) {
    let prims = &model.meshes[mesh].prims;
    let has = |f: fn(&crate::Prim) -> bool| prims.iter().any(f);
    let (normals, uvs, uvs1, colors) = (has(|p| !p.normals.is_empty()), has(|p| !p.uvs.is_empty()), has(|p| !p.uvs1.is_empty()), has(|p| !p.colors.is_empty()));
    let mut welded: HashMap<([u32; 3], [u16; 4], [u32; 4]), i32> = HashMap::new();
    let mut extended = HashMap::new();
    let (mut points, mut index, mut weights) = (Vec::<f64>::new(), Vec::<i32>::new(), Vec::new());
    let (mut n, mut u, mut u1, mut c, mut slot) = (Vec::<f64>::new(), Vec::<f64>::new(), Vec::<f64>::new(), Vec::<f64>::new(), Vec::<i32>::new());
    let mut slots: Vec<Option<usize>> = Vec::new();
    for prim in prims {
        let at = slots.iter().position(|s| *s == prim.material).unwrap_or_else(|| {
            slots.push(prim.material);
            slots.len() - 1
        });
        // Weld each indexed vertex once. Corners of adjacent triangles
        // can then reuse its control point without hashing the skin again.
        let mut control = vec![-1; prim.positions.len()];
        for t in prim.indices.chunks_exact(3) {
            for (k, &i) in t.iter().enumerate() {
                let i = i as usize;
                if control[i] < 0 {
                    let position = prim.positions[i];
                    let add_point = || {
                        points.extend(position.map(f64::from));
                        let mut held = BTreeMap::new();
                        for (joints, weights) in prim.skin_sets() {
                            for (j, w) in joints[i].into_iter().zip(weights[i]) {
                                if w > 0.0 {
                                    *held.entry(j).or_insert(0.0) += w as f64;
                                }
                            }
                        }
                        weights.push(held);
                        weights.len() as i32 - 1
                    };
                    // Keep the common key compact. All sets must agree before
                    // vertices on a skinned seam can share an FBX control point.
                    let p = position.map(f32::to_bits);
                    control[i] = if prim.extra_skin.is_empty() {
                        let joints = prim.joints.get(i).copied().unwrap_or_default();
                        let weight = prim.weights.get(i).copied().unwrap_or_default();
                        *welded.entry((p, joints, weight.map(f32::to_bits))).or_insert_with(add_point)
                    } else {
                        let sets: Vec<_> = prim.skin_sets().map(|(j, w)| (j[i], w[i].map(f32::to_bits))).collect();
                        *extended.entry((p, sets)).or_insert_with(add_point)
                    };
                }
                let v = control[i];
                index.push(if k == 2 { !v } else { v });
                if normals {
                    n.extend(prim.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]).map(f64::from));
                }
                let flip = |v: Option<&[f32; 2]>| v.map_or([0.0, 0.0], |v| [v[0] as f64, 1.0 - v[1] as f64]);
                if uvs {
                    u.extend(flip(prim.uvs.get(i)));
                }
                if uvs1 {
                    u1.extend(flip(prim.uvs1.get(i)));
                }
                if colors {
                    c.extend(prim.colors.get(i).copied().unwrap_or([1.0; 4]).map(f64::from));
                }
            }
            slot.push(at as i32);
        }
    }
    drop(welded);
    separate_overlaps(&mut index, &mut points, &mut weights);
    let corner = "ByPolygonVertex";
    let mut kids = vec![R::of("GeometryVersion", 124), R::of("Vertices", points), R::of("PolygonVertexIndex", index)];
    let mut layer = Vec::new();
    if normals {
        kids.push(element("LayerElementNormal", 0, "", corner, "Direct", vec![R::of("Normals", n)]));
        layer.push("LayerElementNormal");
    }
    if uvs {
        kids.push(element("LayerElementUV", 0, "UVMap", corner, "Direct", vec![R::of("UV", u)]));
        layer.push("LayerElementUV");
    }
    if uvs1 {
        kids.push(element("LayerElementUV", 1, "UVMap2", corner, "Direct", vec![R::of("UV", u1)]));
    }
    if colors {
        kids.push(element("LayerElementColor", 0, "Color", corner, "Direct", vec![R::of("Colors", c)]));
        layer.push("LayerElementColor");
    }
    kids.push(element("LayerElementMaterial", 0, "", "ByPolygon", "IndexToDirect", vec![R::of("Materials", slot)]));
    layer.push("LayerElementMaterial");
    let entry = |k: &str, i: i32| rec("LayerElement", vec![], vec![R::of("Type", k), R::of("TypedIndex", i)]);
    let mut first = vec![R::of("Version", 100)];
    first.extend(layer.iter().map(|k| entry(k, 0)));
    kids.push(rec("Layer", vec![0i32.into()], first));
    if uvs1 {
        kids.push(rec("Layer", vec![1i32.into()], vec![R::of("Version", 100), entry("LayerElementUV", 1)]));
    }
    (kids, slots, weights)
}

fn surface(o: &mut Out, model: &Model, at: Option<usize>, videos: &mut HashMap<usize, i64>, lost: &mut BTreeSet<String>) -> i64 {
    let plain = crate::Material::default();
    let m = at.map_or(&plain, |i| &model.materials[i]);
    let c = |v: [f32; 3]| v.map(f64::from);
    let alpha = m.base_color[3] as f64;
    let shine = ((1.0 - m.roughness.clamp(0.0, 1.0) as f64) * 10.0).powi(2);
    let strength = m.emissive.iter().fold(1.0f32, |a, &b| a.max(b));
    let props = vec![
        three("DiffuseColor", "Color", c([m.base_color[0], m.base_color[1], m.base_color[2]])),
        value("DiffuseFactor", 1.0),
        three("EmissiveColor", "Color", c(m.emissive.map(|e| e / strength))),
        value("EmissiveFactor", strength as f64),
        three("TransparentColor", "Color", [1.0; 3]),
        value("TransparencyFactor", 1.0 - alpha),
        value("Opacity", alpha),
        value("Shininess", shine),
        value("ShininessExponent", shine),
        value("ReflectionFactor", m.metallic as f64),
    ];
    let id = o.object("Material", "Material", &m.name, "", vec![R::of("Version", 102), R::of("ShadingModel", "phong"), R::of("MultiLayer", 0), block(props)]);
    if m.metal_rough_texture.is_some() {
        lost.insert(format!("material '{}': FBX has no metallic/roughness picture, only the factors are kept", m.name));
    }
    if m.occlusion_texture.is_some() {
        lost.insert(format!("material '{}': the occlusion picture is not carried over", m.name));
    }
    if m.alpha == "MASK" {
        lost.insert(format!("material '{}': cut-out alpha is not carried over", m.name));
    }
    if m.double_sided {
        lost.insert("FBX cannot say that a material is double sided".into());
    }
    for (picture, to) in [(m.base_texture, "DiffuseColor"), (m.normal_texture, "NormalMap"), (m.emissive_texture, "EmissiveColor")] {
        let Some(i) = picture else { continue };
        let Some(image) = model.images.get(i) else { continue };
        let end = if image.mime == "image/jpeg" { "jpg" } else { "png" };
        let stem = Path::new(&image.name).file_stem().map_or_else(|| "picture".into(), |s| s.to_string_lossy().into_owned());
        let file = format!("{stem}_{i}.{end}");
        let video = *videos.entry(i).or_insert_with(|| {
            o.object("Video", "Video", &file, "Clip", vec![R::of("Type", "Clip"), R::of("Filename", file.as_str()), R::of("RelativeFilename", file.as_str()), R::of("Content", image.data.clone())])
        });
        let t = o.object("Texture", "Texture", &file, "", vec![R::of("Type", "TextureVideoClip"), R::of("Version", 202), R::of("FileName", file.as_str()), R::of("RelativeFilename", file.as_str())]);
        o.link(video, t);
        o.link_to(t, id, to);
    }
    id
}

/// Key times and values of one channel; rotations get keys in between, since FBX turns are three angles.
fn keys(h: &Channel, rest: &Node) -> (Vec<i64>, [Vec<f64>; 3]) {
    let width = if h.path == "rotation" { 4 } else { 3 };
    let cubic = h.interpolation == "CUBICSPLINE";
    let value = |k: usize| {
        let from = if cubic { (k * 3 + 1) * width } else { k * width };
        h.values.get(from..from + width).unwrap_or(&[0.0, 0.0, 0.0, 1.0][..width])
    };
    let (mut times, mut out) = (Vec::new(), [Vec::new(), Vec::new(), Vec::new()]);
    let mut before = angles(DQuat::from_array(rest.rotation), [0.0; 3]);
    let mut put = |t: f64, v: [f64; 3]| {
        times.push((t * TICKS).round() as i64);
        (0..3).for_each(|a| out[a].push(v[a]));
    };
    for k in 0..h.times.len() {
        let t = h.times[k] as f64;
        if h.path != "rotation" {
            let v = value(k);
            put(t, [v[0], v[1], v[2]].map(f64::from));
            continue;
        }
        let q = |k: usize| {
            let v = value(k);
            Quat::from_xyzw(v[0], v[1], v[2], v[3]).normalize().as_dquat()
        };
        if k > 0 && h.interpolation != "STEP" {
            let from = h.times[k - 1] as f64;
            let parts = ((t - from) * 30.0).ceil().max(1.0) as usize;
            for i in 1..parts {
                let x = i as f64 / parts as f64;
                before = angles(q(k - 1).slerp(q(k), x), before);
                put(from + (t - from) * x, before);
            }
        }
        before = angles(q(k), before);
        put(t, before);
    }
    (times, out)
}

/// Writes the model; returns what FBX could not take.
pub(crate) fn write_fbx(model: &Model, path: &Path) -> Result<Vec<String>, String> {
    let mut lost = BTreeSet::new();
    let mut o = Out { next: 1_000_000, ..Default::default() };
    // formats without a tree get one node per mesh
    let nodes: Vec<Node> = if model.nodes.is_empty() {
        model.meshes.iter().enumerate().map(|(i, m)| Node { name: m.name.clone(), mesh: Some(i), ..Default::default() }).collect()
    } else {
        // FBX has no scene switch. Keep transforms and indices for joints
        // and channels, but only emit geometry from the selected scene.
        let mut nodes = model.nodes.clone();
        for (i, n) in nodes.iter_mut().enumerate() {
            if !model.in_scene(i) {
                n.mesh = None;
            }
        }
        nodes
    };
    let world: Vec<DMat4> = if model.nodes.is_empty() { vec![DMat4::IDENTITY; nodes.len()] } else { model.world() };
    let mat = |m: DMat4| m.to_cols_array().to_vec();
    let inverse = |skin: usize, k: usize| Mat4::from_cols_array(&model.skins[skin].inverse_bind.get(k).copied().unwrap_or_else(|| Mat4::IDENTITY.to_cols_array())).as_dmat4();
    let mut bone = vec![false; nodes.len()];
    model.skins.iter().flat_map(|s| &s.joints).for_each(|&j| bone[j] = true);

    let mut ids = Vec::with_capacity(nodes.len());
    // a skinned mesh stands where its bind pose is, outside the tree
    let mut bind = vec![None; nodes.len()];
    for (i, n) in nodes.iter().enumerate() {
        let mut stand = n.clone();
        if let (Some(s), Some(_)) = (n.skin, n.mesh) {
            let b = model.skins[s].joints.first().map_or(DMat4::IDENTITY, |&j| world[j] * inverse(s, 0));
            stand.set_matrix(b);
            bind[i] = Some(b);
        }
        let t = stand.translation;
        let r = angles(DQuat::from_array(stand.rotation), [0.0; 3]);
        let props = vec![
            p("RotationOrder", "enum", "", "", vec![0i32.into()]),
            p("RotationActive", "bool", "", "", vec![1i32.into()]),
            p("InheritType", "enum", "", "", vec![1i32.into()]),
            three("Lcl Translation", "Lcl Translation", t),
            three("Lcl Rotation", "Lcl Rotation", r),
            three("Lcl Scaling", "Lcl Scaling", stand.scale),
        ];
        let kind = if n.mesh.is_some() { "Mesh" } else if bone[i] { "LimbNode" } else { "Null" };
        let id = o.object("Model", "Model", &n.name, kind, vec![R::of("Version", 232), block(props)]);
        ids.push(id);
        if kind != "Mesh" {
            let flag = if bone[i] { "Skeleton" } else { "Null" };
            let a = o.object("NodeAttribute", "NodeAttribute", &n.name, kind, vec![R::of("TypeFlags", flag)]);
            o.link(a, id);
        }
    }
    for (i, n) in nodes.iter().enumerate() {
        let up = if bind[i].is_some() { None } else { n.parent };
        o.link(ids[i], up.map_or(0, |p| ids[p]));
        if bind[i].is_some() && nodes.iter().any(|k| k.parent == Some(i)) {
            lost.insert(format!("'{}' is skinned and has children: they may move", n.name));
        }
    }

    let mut materials: HashMap<Option<usize>, i64> = HashMap::new();
    let mut videos = HashMap::new();
    let mut shared: HashMap<usize, (i64, Vec<Option<usize>>)> = HashMap::new();
    for (i, n) in nodes.iter().enumerate() {
        let Some(m) = n.mesh else { continue };
        if model.meshes[m].prims.iter().any(|p| !p.tangents.is_empty()) {
            lost.insert("tangents are not written (programs compute their own)".into());
        }
        // a skinned geometry carries its own skin, so it is not shared
        let (geo, slots, weights) = match shared.get(&m).filter(|_| n.skin.is_none()) {
            Some((geo, slots)) => (*geo, slots.clone(), Vec::new()),
            None => {
                let (kids, slots, weights) = geometry(model, m);
                let geo = o.object("Geometry", "Geometry", &model.meshes[m].name, "Mesh", kids);
                if n.skin.is_none() {
                    shared.insert(m, (geo, slots.clone()));
                }
                (geo, slots, weights)
            }
        };
        o.link(geo, ids[i]);
        if slots.iter().any(Option::is_some) {
            for slot in &slots {
                let id = match materials.get(slot) {
                    Some(id) => *id,
                    None => {
                        let id = surface(&mut o, model, *slot, &mut videos, &mut lost);
                        materials.insert(*slot, id);
                        id
                    }
                };
                o.link(id, ids[i]);
            }
        }
        let Some((s, b)) = n.skin.zip(bind[i]) else { continue };
        let skin = &model.skins[s];
        let deformer = o.object("Deformer", "Deformer", &skin.name, "Skin", vec![R::of("Version", 101), R::of("SkinningType", "Linear")]);
        o.link(deformer, geo);
        let mut pose = vec![R::of("Type", "BindPose"), R::of("Version", 100), R::of("NbPoseNodes", skin.joints.len() as i32 + 1)];
        let mut stand = |id: i64, m: DMat4| pose.push(rec("PoseNode", vec![], vec![R::of("Node", id), R::of("Matrix", mat(m))]));
        stand(ids[i], b);
        for (k, &j) in skin.joints.iter().enumerate() {
            let from = inverse(s, k);
            let (index, weight): (Vec<i32>, Vec<f64>) = weights.iter().enumerate().filter_map(|(v, held)| held.get(&(k as u16)).map(|w| (v as i32, *w))).unzip();
            let mut kids = vec![R::of("Version", 100), rec("UserData", vec!["".into(), "".into()], vec![])];
            if !index.is_empty() {
                kids.extend([R::of("Indexes", index), R::of("Weights", weight)]);
            }
            let joint = b * from.inverse();
            kids.extend([R::of("Transform", mat(from)), R::of("TransformLink", mat(joint))]);
            let cluster = o.object("Deformer", "SubDeformer", &nodes[j].name, "Cluster", kids);
            o.link(cluster, deformer);
            o.link(ids[j], cluster);
            stand(ids[j], joint);
        }
        o.object("Pose", "Pose", &skin.name, "BindPose", pose);
    }

    let mut last = TICKS as i64;
    for clip in &model.clips {
        let stack = o.object("AnimationStack", "AnimStack", &clip.name, "", vec![]);
        let layer = o.object("AnimationLayer", "AnimLayer", "BaseLayer", "", vec![]);
        o.link(layer, stack);
        let mut end = 0;
        for h in clip.channels.iter().filter(|h| !h.times.is_empty()) {
            let (short, long) = match h.path {
                "translation" => ("T", "Lcl Translation"),
                "rotation" => ("R", "Lcl Rotation"),
                "scale" => ("S", "Lcl Scaling"),
                _ => {
                    lost.insert(format!("clip '{}': shape key motion is not carried over", clip.name));
                    continue;
                }
            };
            if h.interpolation == "CUBICSPLINE" {
                lost.insert(format!("clip '{}': curve tangents become straight lines between keys", clip.name));
            }
            let (times, values) = keys(h, &nodes[h.node]);
            end = end.max(times.last().copied().unwrap_or(0));
            let axes = ["d|X", "d|Y", "d|Z"];
            let now = axes.iter().enumerate().map(|(a, n)| value(n, values[a][0])).collect();
            let c = o.object("AnimationCurveNode", "AnimCurveNode", short, "", vec![block(now)]);
            o.link(c, layer);
            o.link_to(c, ids[h.node], long);
            for (a, axis) in axes.iter().enumerate() {
                o.curve(c, axis, &times, &values[a], h.interpolation == "STEP");
            }
        }
        last = last.max(end);
        // the span of the stack, now that it is known
        if let Some(s) = o.objects.iter_mut().find(|r| r.props.first() == Some(&Prop::I64(stack))) {
            s.kids.push(block(["LocalStop", "ReferenceStop"].map(|n| p(n, "KTime", "Time", "", vec![end.into()])).to_vec()));
        }
    }

    let header = rec("FBXHeaderExtension", vec![], vec![R::of("FBXHeaderVersion", 1003), R::of("FBXVersion", 7400)]);
    let mut settings = vec![int("UpAxis", 1), int("UpAxisSign", 1), int("FrontAxis", 2), int("FrontAxisSign", 1), int("CoordAxis", 0), int("CoordAxisSign", 1)];
    settings.push(p("UnitScaleFactor", "double", "Number", "", vec![100.0f64.into()]));
    settings.push(p("TimeSpanStop", "KTime", "Time", "", vec![last.into()]));
    let mut kinds = vec![R::of("Version", 100), R::of("Count", o.count.values().sum::<i32>() + 1)];
    kinds.push(rec("ObjectType", vec!["GlobalSettings".into()], vec![R::of("Count", 1)]));
    kinds.extend(o.count.iter().map(|(k, v)| rec("ObjectType", vec![(*k).into()], vec![R::of("Count", *v)])));
    let mut root = R::default();
    root.put(header)
        .put(rec("GlobalSettings", vec![], vec![R::of("Version", 1000), block(settings)]))
        .put(rec("Definitions", vec![], kinds))
        .put(rec("Objects", vec![], o.objects))
        .put(rec("Connections", vec![], o.links));
    let bytes = write(&root, 7400).map_err(|e| format!("cannot write FBX: {e:#}"))?;
    let fail = |e: std::io::Error| format!("cannot write '{}': {e}", path.display());
    let to = reze_files::Out::new(path).map_err(fail)?;
    std::fs::File::create(to.path()).and_then(|mut f| f.write_all(&bytes)).map_err(fail)?;
    to.done().map_err(fail)?;
    Ok(lost.into_iter().collect())
}
