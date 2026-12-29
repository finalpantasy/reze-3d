//! Tiny made-up models: an editable scene and a .glb writer.
#![allow(dead_code)]

use serde_json::{json, Value};

pub type V3 = [f32; 3];

#[derive(Clone, Default)]
pub struct Prim {
    pub v: Vec<V3>,
    pub t: Vec<[u32; 3]>,
    pub uv: Vec<[f32; 2]>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub mat: usize,
}

#[derive(Clone, Default)]
pub struct Node {
    pub name: String,
    pub parent: Option<usize>,
    pub t: V3,
    pub prims: Vec<Prim>,
    pub skinned: bool,
}

#[derive(Clone)]
pub struct Mat {
    pub textured: bool,
    pub normal: bool,
    pub orm: bool,
    pub blend: bool,
    pub double: bool,
}

#[derive(Clone)]
pub struct Channel {
    pub node: String,
    pub path: &'static str,
    pub keys: Vec<(f32, Vec<f32>)>,
}

#[derive(Clone, Default)]
pub struct Scene {
    pub nodes: Vec<Node>,
    pub mats: Vec<Mat>,
    /// PNG bytes: base color, normal, ORM.
    pub images: Vec<Vec<u8>>,
    pub clips: Vec<(String, Vec<Channel>)>,
    /// joint node names; inverse binds come from their rest positions
    pub joints: Vec<String>,
}

pub const PLAIN: usize = 0;
pub const TEXTURED: usize = 1;
pub const GLASS: usize = 2;

pub fn png_of(w: u32, h: u32, shade: impl Fn(u32, u32) -> u8) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w, h);
    e.set_color(png::ColorType::Rgb);
    let shade = &shade;
    let data: Vec<u8> = (0..h).flat_map(|y| (0..w).flat_map(move |x| [shade(x, y); 3])).collect();
    e.write_header().unwrap().write_image_data(&data).unwrap();
    out
}

impl Scene {
    pub fn new() -> Scene {
        let m = Mat { textured: false, normal: false, orm: false, blend: false, double: false };
        Scene {
            mats: vec![m.clone(), Mat { textured: true, normal: true, orm: true, ..m.clone() }, Mat { blend: true, ..m }],
            images: vec![png_of(8, 8, |_, _| 120), png_of(8, 8, |_, _| 128), png_of(8, 8, |_, _| 200)],
            ..Default::default()
        }
    }

    pub fn node(&mut self, name: &str, parent: Option<&str>, t: V3, prims: Vec<Prim>) -> &mut Node {
        let parent = parent.map(|p| self.index(p));
        self.nodes.push(Node { name: name.into(), parent, t, prims, skinned: false });
        self.nodes.last_mut().unwrap()
    }

    pub fn index(&self, name: &str) -> usize {
        self.nodes.iter().position(|n| n.name == name).unwrap_or_else(|| panic!("no node {name}"))
    }

    pub fn get(&mut self, name: &str) -> &mut Node {
        let i = self.index(name);
        &mut self.nodes[i]
    }

    pub fn world(&self, i: usize) -> V3 {
        let p = self.nodes[i].parent.map_or([0.0; 3], |p| self.world(p));
        std::array::from_fn(|k| p[k] + self.nodes[i].t[k])
    }

    /// Add a node whose geometry is given in world space, with its pivot at `at` (world).
    pub fn part(&mut self, name: &str, parent: Option<&str>, at: V3, mut prims: Vec<Prim>) {
        let origin = parent.map_or([0.0; 3], |p| self.world(self.index(p)));
        for p in &mut prims {
            p.v.iter_mut().for_each(|v| *v = std::array::from_fn(|k| v[k] - at[k]));
        }
        self.node(name, parent, std::array::from_fn(|k| at[k] - origin[k]), prims);
    }

    pub fn channel(&mut self, clip: &str, c: Channel) {
        match self.clips.iter_mut().find(|k| k.0 == clip) {
            Some(k) => k.1.push(c),
            None => self.clips.push((clip.into(), vec![c])),
        }
    }

    pub fn channel_mut(&mut self, clip: &str, node: &str) -> &mut Channel {
        self.clips.iter_mut().find(|k| k.0 == clip).unwrap().1.iter_mut().find(|c| c.node == node).unwrap()
    }

    pub fn glb(&self) -> Vec<u8> {
        let mut bin: Vec<u8> = Vec::new();
        let mut views: Vec<Value> = Vec::new();
        let mut accessors: Vec<Value> = Vec::new();
        fn view(bin: &mut Vec<u8>, views: &mut Vec<Value>, data: &[u8]) -> usize {
            while bin.len() % 4 != 0 {
                bin.push(0);
            }
            views.push(json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": data.len()}));
            bin.extend_from_slice(data);
            views.len() - 1
        }
        macro_rules! acc {
            ($bytes:expr, $kind:expr, $ty:expr, $count:expr, $extra:expr) => {{
                let bytes: Vec<u8> = $bytes;
                let v = view(&mut bin, &mut views, &bytes);
                let mut a = json!({"bufferView": v, "componentType": $kind, "type": $ty, "count": $count});
                let extra: Value = $extra;
                if let Some(o) = extra.as_object() {
                    a.as_object_mut().unwrap().extend(o.clone());
                }
                accessors.push(a);
                accessors.len() - 1
            }};
        }
        let floats = |f: &[f32]| f.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let (mut meshes, mut nodes) = (Vec::new(), Vec::new());
        for (i, n) in self.nodes.iter().enumerate() {
            let children: Vec<usize> = (0..self.nodes.len()).filter(|&c| self.nodes[c].parent == Some(i)).collect();
            let mut node = json!({"name": n.name, "translation": n.t});
            if !children.is_empty() {
                node["children"] = json!(children);
            }
            if !n.prims.is_empty() {
                let mut prims = Vec::new();
                for p in &n.prims {
                    let lo: V3 = std::array::from_fn(|k| p.v.iter().map(|v| v[k]).fold(f32::INFINITY, f32::min));
                    let hi: V3 = std::array::from_fn(|k| p.v.iter().map(|v| v[k]).fold(f32::NEG_INFINITY, f32::max));
                    let finite = p.v.iter().flatten().all(|x| x.is_finite());
                    let extra = if finite { json!({"min": lo, "max": hi}) } else { json!({}) };
                    let mut attrs = json!({"POSITION": acc!(floats(p.v.as_flattened()), 5126, "VEC3", p.v.len(), extra)});
                    let idx: Vec<u8> = p.t.as_flattened().iter().flat_map(|v| v.to_le_bytes()).collect();
                    let idx = acc!(idx, 5125, "SCALAR", p.t.len() * 3, json!({}));
                    if !p.uv.is_empty() {
                        attrs["TEXCOORD_0"] = json!(acc!(floats(p.uv.as_flattened()), 5126, "VEC2", p.uv.len(), json!({})));
                    }
                    if !p.joints.is_empty() {
                        let j: Vec<u8> = p.joints.as_flattened().iter().flat_map(|v| v.to_le_bytes()).collect();
                        attrs["JOINTS_0"] = json!(acc!(j, 5123, "VEC4", p.joints.len(), json!({})));
                        attrs["WEIGHTS_0"] = json!(acc!(floats(p.weights.as_flattened()), 5126, "VEC4", p.weights.len(), json!({})));
                    }
                    prims.push(json!({"attributes": attrs, "indices": idx, "material": p.mat}));
                }
                node["mesh"] = json!(meshes.len());
                meshes.push(json!({"primitives": prims}));
                if n.skinned {
                    node["skin"] = json!(0);
                }
            }
            nodes.push(node);
        }
        let mut skins = Vec::new();
        if !self.joints.is_empty() {
            let ids: Vec<usize> = self.joints.iter().map(|j| self.index(j)).collect();
            let ibm: Vec<f32> = ids
                .iter()
                .flat_map(|&j| {
                    let w = self.world(j);
                    [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -w[0], -w[1], -w[2], 1.0]
                })
                .collect();
            let a = acc!(floats(&ibm), 5126, "MAT4", ids.len(), json!({}));
            skins.push(json!({"joints": ids, "inverseBindMatrices": a}));
        }
        let mut anims = Vec::new();
        for (name, channels) in &self.clips {
            let (mut samplers, mut chans) = (Vec::new(), Vec::new());
            for c in channels {
                let times: Vec<f32> = c.keys.iter().map(|k| k.0).collect();
                let values: Vec<f32> = c.keys.iter().flat_map(|k| k.1.clone()).collect();
                let input = acc!(floats(&times), 5126, "SCALAR", times.len(), json!({"min": [times[0]], "max": [times[times.len() - 1]]}));
                let ty = if c.path == "rotation" { "VEC4" } else { "VEC3" };
                let output = acc!(floats(&values), 5126, ty, times.len(), json!({}));
                chans.push(json!({"sampler": samplers.len(), "target": {"node": self.index(&c.node), "path": c.path}}));
                samplers.push(json!({"input": input, "output": output, "interpolation": "LINEAR"}));
            }
            anims.push(json!({"name": name, "channels": chans, "samplers": samplers}));
        }
        let images: Vec<Value> = self.images.iter().map(|i| json!({"bufferView": view(&mut bin, &mut views, i), "mimeType": if i.starts_with(&[0xff, 0xd8]) { "image/jpeg" } else { "image/png" }})).collect();
        let materials: Vec<Value> = self
            .mats
            .iter()
            .map(|m| {
                let mut pbr = json!({"baseColorFactor": [0.8, 0.8, 0.8, if m.blend { 0.4 } else { 1.0 }]});
                let mut out = json!({"doubleSided": m.double, "alphaMode": if m.blend { "BLEND" } else { "OPAQUE" }});
                if m.textured {
                    pbr["baseColorTexture"] = json!({"index": 0});
                    if m.normal {
                        out["normalTexture"] = json!({"index": 1});
                    }
                    if m.orm {
                        out["occlusionTexture"] = json!({"index": 2});
                        pbr["metallicRoughnessTexture"] = json!({"index": 2});
                    }
                }
                out["pbrMetallicRoughness"] = pbr;
                out
            })
            .collect();
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let mut root = json!({
            "asset": {"version": "2.0"}, "scene": 0,
            "scenes": [{"nodes": (0..self.nodes.len()).filter(|&i| self.nodes[i].parent.is_none()).collect::<Vec<_>>()}],
            "nodes": nodes, "meshes": meshes, "materials": materials,
            "textures": (0..self.images.len()).map(|i| json!({"source": i})).collect::<Vec<_>>(),
            "images": images, "accessors": accessors, "bufferViews": views,
            "buffers": [{"byteLength": bin.len()}]
        });
        if !skins.is_empty() {
            root["skins"] = json!(skins);
        }
        if !anims.is_empty() {
            root["animations"] = json!(anims);
        }
        let mut text = serde_json::to_vec(&root).unwrap();
        while text.len() % 4 != 0 {
            text.push(b' ');
        }
        let mut out = Vec::new();
        for w in [0x4654_6C67u32, 2, (28 + text.len() + bin.len()) as u32, text.len() as u32, 0x4E4F_534A] {
            out.extend(w.to_le_bytes());
        }
        out.extend(text);
        out.extend((bin.len() as u32).to_le_bytes());
        out.extend(0x004E_4942u32.to_le_bytes());
        out.extend(bin);
        out
    }
}

// ---- shapes -----------------------------------------------------------------

/// Box from corner to corner, outward faces, UVs from x and y.
pub fn bx(lo: V3, hi: V3, mat: usize) -> Prim {
    let v: Vec<V3> = (0..8).map(|i| std::array::from_fn(|k| if i >> k & 1 == 1 { hi[k] } else { lo[k] })).collect();
    let q = [[0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4], [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6]];
    let t = q.iter().flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]).collect();
    let uv = v.iter().map(|p| [p[0], p[1]]).collect();
    Prim { v, t, uv, mat, ..Default::default() }
}

/// Surface through `n` rings of `seg` points; `wrap` joins the last ring to the first.
pub fn loft(n: usize, seg: usize, wrap: bool, caps: bool, mat: usize, ring: impl Fn(usize, f32) -> V3) -> Prim {
    let mut p = Prim { mat, ..Default::default() };
    for i in 0..n {
        for s in 0..seg {
            p.v.push(ring(i, s as f32 / seg as f32 * std::f32::consts::TAU));
        }
    }
    let at = |i: usize, s: usize| ((i % n) * seg + s % seg) as u32;
    for i in 0..if wrap { n } else { n - 1 } {
        for s in 0..seg {
            p.t.push([at(i, s), at(i, s + 1), at(i + 1, s + 1)]);
            p.t.push([at(i, s), at(i + 1, s + 1), at(i + 1, s)]);
        }
    }
    if caps {
        for (i, flip) in [(0, true), (n - 1, false)] {
            let c = p.v.len() as u32;
            let mid: V3 = std::array::from_fn(|k| (0..seg).map(|s| p.v[i * seg + s][k]).sum::<f32>() / seg as f32);
            p.v.push(mid);
            for s in 0..seg {
                p.t.push(if flip { [c, at(i, s + 1), at(i, s)] } else { [c, at(i, s), at(i, s + 1)] });
            }
        }
    }
    p.uv = p.v.iter().map(|v| [v[0], v[1]]).collect();
    p
}

/// Coordinates (u, v, w) with w along `axis`, in right-handed order.
fn along(axis: usize, u: f32, v: f32, w: f32) -> V3 {
    let mut p = [0.0; 3];
    p[(axis + 1) % 3] = u;
    p[(axis + 2) % 3] = v;
    p[axis] = w;
    p
}

fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|k| a[k] + b[k])
}

/// Cylinder along an axis, from `from` to `to` (offsets from `c` along it).
pub fn cyl(c: V3, axis: usize, r: f32, from: f32, to: f32, seg: usize, mat: usize) -> Prim {
    loft(2, seg, false, true, mat, |i, a| add(c, along(axis, r * a.cos(), r * a.sin(), if i == 0 { from } else { to })))
}

/// A thick-walled tube.
pub fn tube(c: V3, axis: usize, inner: f32, outer: f32, from: f32, to: f32, seg: usize) -> Prim {
    let profile = [(outer, from), (outer, to), (inner, to), (inner, from)];
    loft(4, seg, true, false, PLAIN, |i, a| add(c, along(axis, profile[i].0 * a.cos(), profile[i].0 * a.sin(), profile[i].1)))
}

/// Ring of wire around an axis.
pub fn torus(c: V3, axis: usize, r: f32, wire: f32, seg: usize) -> Prim {
    loft(seg, 8, true, false, PLAIN, |i, a| {
        let b = i as f32 / seg as f32 * std::f32::consts::TAU;
        let q = r + wire * a.cos();
        add(c, along(axis, q * b.cos(), q * b.sin(), -wire * a.sin()))
    })
}

/// Rotation keys: angle(t) in degrees about an axis, `n` steps over `dur`.
pub fn turn(node: &str, axis: usize, dur: f32, n: usize, angle: impl Fn(f32) -> f32) -> Channel {
    let keys = (0..=n)
        .map(|i| {
            let f = i as f32 / n as f32;
            let h = angle(f).to_radians() * 0.5;
            let mut q = vec![0.0, 0.0, 0.0, h.cos()];
            q[axis] = h.sin();
            (f * dur, q)
        })
        .collect();
    Channel { node: node.into(), path: "rotation", keys }
}

pub fn slide(node: &str, dur: f32, n: usize, at: impl Fn(f32) -> V3) -> Channel {
    let keys = (0..=n).map(|i| (i as f32 / n as f32 * dur, at(i as f32 / n as f32).to_vec())).collect();
    Channel { node: node.into(), path: "translation", keys }
}
