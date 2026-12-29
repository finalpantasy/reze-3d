//! Rigged imports, weight edits and face shapes, checked by working out where every point stands:
//! the file that went in and the .glb that came out are posed with the same small evaluator.

use glam::{DMat4, DQuat, DVec3, DVec4};
use reze_protocol::parse_wire_request;
use reze_scene::SceneStore;
use reze_script::compile_in;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);
const TINY_PNG: &[u8] = include_bytes!("../../reze-types/tests/tiny.png");

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("reze-rz-rig-fixes-{}-{n}", std::process::id()));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// ---- a .glb by hand

#[derive(Default)]
struct Glb {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Glb {
    fn raw(&mut self, bytes: Vec<u8>, component: u32, count: usize, kind: &str) -> usize {
        while self.bin.len() % 4 != 0 {
            self.bin.push(0);
        }
        self.views.push(json!({"buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len()}));
        self.bin.extend(bytes);
        self.accessors.push(json!({"bufferView": self.views.len() - 1, "componentType": component, "count": count, "type": kind}));
        self.accessors.len() - 1
    }
    fn floats(&mut self, v: &[f32], kind: &str) -> usize {
        self.raw(v.iter().flat_map(|x| x.to_le_bytes()).collect(), 5126, v.len() / width(kind), kind)
    }
    fn shorts(&mut self, v: &[u16], kind: &str) -> usize {
        self.raw(v.iter().flat_map(|x| x.to_le_bytes()).collect(), 5123, v.len() / width(kind), kind)
    }
    fn write(mut self, path: &Path, mut doc: Value) {
        while self.bin.len() % 4 != 0 {
            self.bin.push(0);
        }
        doc["asset"] = json!({"version": "2.0"});
        doc["buffers"] = json!([{"byteLength": self.bin.len()}]);
        doc["bufferViews"] = self.views.into();
        doc["accessors"] = self.accessors.into();
        let mut j = serde_json::to_vec(&doc).unwrap();
        while j.len() % 4 != 0 {
            j.push(b' ');
        }
        let mut out = b"glTF".to_vec();
        out.extend(2u32.to_le_bytes());
        out.extend((28 + j.len() as u32 + self.bin.len() as u32).to_le_bytes());
        out.extend((j.len() as u32).to_le_bytes());
        out.extend(b"JSON");
        out.extend(j);
        out.extend((self.bin.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(self.bin);
        fs::write(path, out).unwrap();
    }
}

fn width(kind: &str) -> usize {
    match kind {
        "SCALAR" => 1,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" => 4,
        "MAT4" => 16,
        k => panic!("{k}"),
    }
}

/// What differs from a plain two-bone figure, 3 m tall in two colors.
#[derive(Clone)]
struct Hero {
    armature: DMat4,
    /// The mesh is drawn in the space of the armature, so the binds hold its transform.
    own_space: bool,
    /// Turn the armature node itself in a clip called Whole.
    whole: bool,
    /// A plain node between Root and Tip.
    between: Option<DMat4>,
    /// A mesh without a skin below Tip.
    sword: bool,
    /// A second skin on the same bones.
    clothes: bool,
    /// Tip stands turned in the file, which its bind does not know.
    posed: f64,
    /// Red is cut out by a picture with settings of its own.
    textured: bool,
}
impl Default for Hero {
    fn default() -> Self {
        Hero { armature: DMat4::IDENTITY, own_space: false, whole: false, between: None, sword: false, clothes: false, posed: 0.0, textured: false }
    }
}

/// Points carry a number of their own in u, so they are found again whatever their order is.
fn prim(g: &mut Glb, id: &mut usize, at: DMat4, y: [f64; 2], skin: Option<[usize; 2]>, material: usize) -> Value {
    let points = [[-0.5, y[0], 0.0], [0.5, y[0], 0.2], [0.5, y[1], 0.0], [-0.5, y[1], 0.3]];
    let pos: Vec<f32> = points.iter().flat_map(|p| at.transform_point3(DVec3::from_array(*p)).as_vec3().to_array()).collect();
    let uv: Vec<f32> = (0..4).flat_map(|k| [(*id + k) as f32 / 64.0, 0.25]).collect();
    *id += 4;
    let mut attributes = json!({"POSITION": g.floats(&pos, "VEC3"), "TEXCOORD_0": g.floats(&uv, "VEC2")});
    if let Some([low, high]) = skin {
        let w = [[1.0f32, 0.0], [0.75, 0.25], [0.25, 0.75], [0.0, 1.0]];
        let weights: Vec<f32> = w.iter().flat_map(|w| [w[0], w[1], 0.0, 0.0]).collect();
        let joints: Vec<u16> = (0..4).flat_map(|_| [low as u16, high as u16, 0, 0]).collect();
        attributes["JOINTS_0"] = json!(g.shorts(&joints, "VEC4"));
        attributes["WEIGHTS_0"] = json!(g.floats(&weights, "VEC4"));
    }
    json!({"attributes": attributes, "indices": g.shorts(&[0, 1, 2, 0, 2, 3], "SCALAR"), "material": material})
}

fn matrix_node(name: &str, m: DMat4) -> Value {
    let (s, r, t) = m.to_scale_rotation_translation();
    json!({"name": name, "translation": t.to_array(), "rotation": r.to_array(), "scale": s.to_array()})
}

fn write_hero(path: &Path, h: &Hero) {
    let mut g = Glb::default();
    let up = DMat4::from_translation(DVec3::Y);
    let mut nodes = vec![
        matrix_node("Armature", h.armature),
        matrix_node("Root", up),
        matrix_node("Tip", up * DMat4::from_rotation_z(h.posed)),
        json!({"name": "Body", "mesh": 0, "skin": 0}),
    ];
    let mut scene = vec![0, 3];
    nodes[0]["children"] = json!([1]);
    nodes[1]["children"] = json!([2]);
    let mut tip = h.armature * up;
    if let Some(m) = h.between {
        nodes[1]["children"] = json!([4]);
        nodes.push(matrix_node("Between", m));
        nodes[4]["children"] = json!([2]);
        tip *= m;
    }
    tip *= up;
    let space = if h.own_space { h.armature } else { DMat4::IDENTITY };
    let drawn = if h.own_space { DMat4::IDENTITY } else { h.armature };
    let binds: Vec<f32> = [h.armature * up, tip].iter().flat_map(|m| (m.inverse() * space).to_cols_array().map(|x| x as f32)).collect();
    let binds = g.floats(&binds, "MAT4");
    let id = &mut 0;
    let red = prim(&mut g, id, drawn, [0.0, 2.0], Some([0, 1]), 0);
    let blue = prim(&mut g, id, drawn, [2.0, 3.0], Some([0, 1]), 1);
    let mut meshes = vec![json!({"name": "Body", "primitives": [red, blue]})];
    let mut skins = vec![json!({"name": "Rig", "joints": [1, 2], "inverseBindMatrices": binds})];
    if h.sword {
        meshes.push(json!({"name": "Sword", "primitives": [prim(&mut g, id, DMat4::IDENTITY, [0.0, 1.0], None, 1)]}));
        let mut n = matrix_node("Sword", DMat4::from_rotation_translation(DQuat::from_rotation_x(0.4), DVec3::new(0.3, 0.2, 0.1)));
        n["mesh"] = json!(meshes.len() - 1);
        nodes.push(n);
        nodes[2]["children"] = json!([nodes.len() - 1]);
    }
    if h.clothes {
        meshes.push(json!({"name": "Coat", "primitives": [prim(&mut g, id, drawn, [1.0, 2.5], Some([0, 1]), 0)]}));
        skins.push(json!({"name": "CoatRig", "joints": [1, 2], "inverseBindMatrices": binds}));
        nodes.push(json!({"name": "Coat", "mesh": meshes.len() - 1, "skin": 1}));
        scene.push(nodes.len() - 1);
    }
    let times = g.floats(&[0.0, 1.0], "SCALAR");
    let turn = |axis: DVec3, a: f64| DQuat::from_axis_angle(axis, a).to_array().map(|x| x as f32);
    let quats = |a: [f32; 4], b: [f32; 4]| [a, b].concat();
    let still = [0.0, 0.0, 0.0, 1.0];
    let move_out = g.floats(&[0.0, 1.0, 0.0, 1.0, 1.0, 2.0], "VEC3");
    let turn_out = g.floats(&quats(still, turn(DVec3::X, 1.2)), "VEC4");
    let scale_out = g.floats(&[1.0, 1.0, 1.0, 2.0, 2.0, 2.0], "VEC3");
    let tip_out = g.floats(&quats(still, turn(DVec3::Z, 1.0)), "VEC4");
    let (_, r, _) = h.armature.to_scale_rotation_translation();
    let r0 = r.to_array().map(|x| x as f32);
    let r1 = (DQuat::from_rotation_z(0.8) * r).to_array().map(|x| x as f32);
    let whole_out = g.floats(&quats(r0, r1), "VEC4");
    let clip = |name: &str, node: usize, path: &str, out: usize| {
        json!({"name": name, "samplers": [{"input": times, "output": out}], "channels": [{"sampler": 0, "target": {"node": node, "path": path}}]})
    };
    let mut clips = vec![
        clip("Move", 1, "translation", move_out),
        clip("Turn", 1, "rotation", turn_out),
        clip("Scale", 1, "scale", scale_out),
        clip("Tip", 2, "rotation", tip_out),
    ];
    if h.whole {
        clips.push(clip("Whole", 0, "rotation", whole_out));
    }
    let color = |name: &str, c: [f64; 4]| json!({"name": name, "pbrMetallicRoughness": {"baseColorFactor": c}});
    let mut doc = json!({
        "scene": 0, "scenes": [{"nodes": scene}], "nodes": nodes, "meshes": meshes, "skins": skins, "animations": clips,
        "materials": [color("Red", [1.0, 0.0, 0.0, 1.0]), color("Blue", [0.0, 0.0, 1.0, 1.0])],
    });
    if h.textured {
        g.views.push(json!({"buffer": 0, "byteOffset": g.bin.len(), "byteLength": TINY_PNG.len()}));
        g.bin.extend(TINY_PNG);
        doc["images"] = json!([{"bufferView": g.views.len() - 1, "mimeType": "image/png"}]);
        doc["samplers"] = json!([{"wrapS": 33071, "wrapT": 33648, "magFilter": 9728}]);
        doc["textures"] = json!([{"source": 0, "sampler": 0}]);
        doc["extensionsUsed"] = json!(["KHR_texture_transform"]);
        let red = &mut doc["materials"][0];
        red["alphaMode"] = json!("MASK");
        red["alphaCutoff"] = json!(0.2);
        red["pbrMetallicRoughness"]["baseColorTexture"] = json!({"index": 0, "extensions": {"KHR_texture_transform": {"offset": [0.25, 0.5]}}});
        red["normalTexture"] = json!({"index": 0, "scale": 0.3});
    }
    g.write(path, doc);
}

// ---- reading one back

struct File {
    doc: Value,
    bin: Vec<u8>,
}

fn at(v: &Value) -> usize {
    v.as_u64().unwrap() as usize
}

impl File {
    fn read(path: &Path) -> File {
        let b = fs::read(path).unwrap();
        let n = u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize;
        File { doc: serde_json::from_slice(&b[20..20 + n]).unwrap(), bin: b[28 + n..].to_vec() }
    }
    fn numbers(&self, accessor: &Value) -> Vec<Vec<f64>> {
        let a = &self.doc["accessors"][at(accessor)];
        let view = &self.doc["bufferViews"][at(&a["bufferView"])];
        let start = (view["byteOffset"].as_u64().unwrap_or(0) + a["byteOffset"].as_u64().unwrap_or(0)) as usize;
        let size = match at(&a["componentType"]) {
            5121 => 1,
            5123 => 2,
            _ => 4,
        };
        let w = width(a["type"].as_str().unwrap());
        let stride = view["byteStride"].as_u64().map_or(size * w, |s| s as usize);
        let one = |o: usize| match at(&a["componentType"]) {
            5121 => self.bin[o] as f64,
            5123 => u16::from_le_bytes(self.bin[o..o + 2].try_into().unwrap()) as f64,
            5125 => u32::from_le_bytes(self.bin[o..o + 4].try_into().unwrap()) as f64,
            _ => f32::from_le_bytes(self.bin[o..o + 4].try_into().unwrap()) as f64,
        };
        (0..at(&a["count"])).map(|i| (0..w).map(|k| one(start + i * stride + k * size)).collect()).collect()
    }
    fn list(&self, key: &str) -> &[Value] {
        self.doc[key].as_array().map_or(&[], Vec::as_slice)
    }
    /// The world matrix of every node, at `t` seconds of a clip or at rest.
    fn world(&self, clip: Option<(&str, f64)>) -> Vec<DMat4> {
        let mut local: Vec<[Vec<f64>; 3]> = self
            .list("nodes")
            .iter()
            .map(|n| {
                let get = |k: &str, d: &[f64]| n[k].as_array().map_or(d.to_vec(), |a| a.iter().map(|x| x.as_f64().unwrap()).collect());
                [get("translation", &[0.0; 3]), get("rotation", &[0.0, 0.0, 0.0, 1.0]), get("scale", &[1.0; 3])]
            })
            .collect();
        if let Some((name, t)) = clip {
            let c = self.list("animations").iter().find(|a| a["name"] == name).unwrap_or_else(|| panic!("no clip {name}"));
            for ch in c["channels"].as_array().unwrap() {
                let s = &c["samplers"][at(&ch["sampler"])];
                let (times, values) = (self.numbers(&s["input"]), self.numbers(&s["output"]));
                let k = (0..times.len() - 1).rfind(|k| times[*k][0] <= t).unwrap_or(0);
                let f = ((t - times[k][0]) / (times[k + 1][0] - times[k][0])).clamp(0.0, 1.0);
                let (a, b) = (&values[k], &values[k + 1]);
                let path = ch["target"]["path"].as_str().unwrap();
                let v = if path == "rotation" {
                    let q = |v: &[f64]| DQuat::from_slice(v).normalize();
                    q(a).slerp(q(b), f).to_array().to_vec()
                } else {
                    a.iter().zip(b).map(|(a, b)| a + (b - a) * f).collect()
                };
                local[at(&ch["target"]["node"])][["translation", "rotation", "scale"].iter().position(|p| *p == path).unwrap()] = v;
            }
        }
        let own: Vec<DMat4> = local
            .iter()
            .map(|[t, r, s]| DMat4::from_scale_rotation_translation(DVec3::from_slice(s), DQuat::from_slice(r).normalize(), DVec3::from_slice(t)))
            .collect();
        let mut parent = vec![None; own.len()];
        for (i, n) in self.list("nodes").iter().enumerate() {
            for c in n["children"].as_array().into_iter().flatten() {
                parent[at(c)] = Some(i);
            }
        }
        (0..own.len())
            .map(|i| {
                let (mut m, mut p) = (own[i], parent[i]);
                while let Some(q) = p {
                    m = own[q] * m;
                    p = parent[q];
                }
                m
            })
            .collect()
    }
    /// Where each numbered point stands, for every copy of it.
    fn pose(&self, clip: Option<(&str, f64)>) -> BTreeMap<i64, Vec<DVec3>> {
        let world = self.world(clip);
        let mut out: BTreeMap<i64, Vec<DVec3>> = BTreeMap::new();
        for (i, n) in self.list("nodes").iter().enumerate().filter(|(_, n)| n["mesh"].is_u64()) {
            let skin: Option<Vec<DMat4>> = n["skin"].as_u64().map(|s| {
                let s = &self.doc["skins"][s as usize];
                let binds = self.numbers(&s["inverseBindMatrices"]);
                s["joints"].as_array().unwrap().iter().zip(binds).map(|(j, b)| world[at(j)] * DMat4::from_cols_slice(&b)).collect()
            });
            for p in self.doc["meshes"][at(&n["mesh"])]["primitives"].as_array().unwrap() {
                let a = &p["attributes"];
                let (pos, uv) = (self.numbers(&a["POSITION"]), self.numbers(&a["TEXCOORD_0"]));
                let held = skin.as_ref().map(|s| (s, self.numbers(&a["JOINTS_0"]), self.numbers(&a["WEIGHTS_0"])));
                for v in 0..pos.len() {
                    let p = DVec3::from_slice(&pos[v]).extend(1.0);
                    let q: DVec4 = match &held {
                        Some((s, j, w)) => (0..4).map(|k| s[j[v][k] as usize] * p * w[v][k]).sum(),
                        None => world[i] * p,
                    };
                    out.entry((uv[v][0] * 64.0).round() as i64).or_default().push(q.truncate());
                }
            }
        }
        out
    }
    /// Highest weight of `bone` on the points of the mesh in this color.
    fn bone_range(&self, bone: &str, color: [f64; 3]) -> (f64, f64) {
        let (mut lo, mut hi) = (f64::MAX, f64::MIN);
        for n in self.list("nodes").iter().filter(|n| n["mesh"].is_u64() && n["skin"].is_u64()) {
            let joints = self.doc["skins"][at(&n["skin"])]["joints"].as_array().unwrap();
            let want = joints.iter().position(|j| self.doc["nodes"][at(j)]["name"] == bone).unwrap();
            for p in self.doc["meshes"][at(&n["mesh"])]["primitives"].as_array().unwrap() {
                if !self.is_color(p, color) {
                    continue;
                }
                let (j, w) = (self.numbers(&p["attributes"]["JOINTS_0"]), self.numbers(&p["attributes"]["WEIGHTS_0"]));
                for v in 0..j.len() {
                    let sum: f64 = (0..4).filter(|k| j[v][*k] as usize == want).map(|k| w[v][k]).sum();
                    (lo, hi) = (lo.min(sum), hi.max(sum));
                }
            }
        }
        assert!(lo <= hi, "no skinned mesh in color {color:?}");
        (lo, hi)
    }
    fn is_color(&self, prim: &Value, color: [f64; 3]) -> bool {
        let m = &self.doc["materials"][at(&prim["material"])]["pbrMetallicRoughness"]["baseColorFactor"];
        (0..3).all(|k| (m[k].as_f64().unwrap_or(1.0) - color[k]).abs() < 0.02)
    }
    /// The shape keys on the meshes in this color.
    fn keys(&self, color: [f64; 3]) -> Vec<String> {
        let mut out = Vec::new();
        let mut found = false;
        for m in self.list("meshes").iter().filter(|m| self.is_color(&m["primitives"][0], color)) {
            found = true;
            out.extend(m["extras"]["targetNames"].as_array().into_iter().flatten().map(|n| n.as_str().unwrap().to_string()));
        }
        assert!(found, "no mesh in color {color:?}");
        out
    }
}

const RED: [f64; 3] = [1.0, 0.0, 0.0];
const BLUE: [f64; 3] = [0.0, 0.0, 1.0];

fn build(source: &str, dir: &Path) -> Result<File, String> {
    let made = compile_in(source, &[], dir)?;
    let mut store = SceneStore::new();
    for cmd in made.commands {
        let r = store.apply_wire(parse_wire_request(&cmd.to_string()).map_err(|e| format!("{e}: {cmd}"))?);
        if !r.ok {
            return Err(format!("{:?}", r.message));
        }
    }
    let out = dir.join("out.glb");
    let r = store.apply_wire(parse_wire_request(&json!({"op": "export_glb", "path": out, "deterministic": true}).to_string()).unwrap());
    assert!(r.ok, "{:?}", r.message);
    Ok(File::read(&out))
}

/// The largest distance between the source, moved by `x`, and the result; both have the same points.
fn off(source: &File, made: &File, clip: Option<(&str, f64)>, x: DMat4) -> f64 {
    let (a, b) = (source.pose(clip), made.pose(clip));
    assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>(), "points went missing");
    let mut worst = 0.0f64;
    for (id, p) in &a {
        assert_eq!(p.len(), b[id].len(), "copies of point {id}");
        worst = worst.max(x.transform_point3(p[0]).distance(b[id][0]));
    }
    worst
}

/// Rest and every clip at two times land where `x` puts the source.
fn same(hero: &Hero, script: &str, x: DMat4, what: &str) {
    let t = Temp::new();
    let path = t.0.join("hero.glb");
    write_hero(&path, hero);
    let source = File::read(&path);
    let made = build(script, &t.0).unwrap_or_else(|e| panic!("{what}: {e}"));
    let mut wrong = Vec::new();
    let clips: Vec<&str> = source.list("animations").iter().map(|a| a["name"].as_str().unwrap()).collect();
    let times = clips.iter().flat_map(|c| [Some((*c, 0.5)), Some((*c, 1.0))]);
    for clip in std::iter::once(None).chain(times) {
        let d = off(&source, &made, clip, x);
        if d > 2e-4 {
            wrong.push(format!("{clip:?} off {d:.4} m"));
        }
    }
    assert!(wrong.is_empty(), "{what}: {}", wrong.join(", "));
}

const SHOW: &str = "show import(\"hero.glb\")\n";

fn armatures() -> Vec<(&'static str, DMat4)> {
    let turn = DQuat::from_rotation_x(-std::f64::consts::FRAC_PI_2);
    vec![
        ("plain", DMat4::IDENTITY),
        ("moved", DMat4::from_translation(DVec3::X * 5.0)),
        ("small", DMat4::from_scale(DVec3::splat(0.01))),
        ("turned", DMat4::from_quat(turn)),
        ("all three", DMat4::from_scale_rotation_translation(DVec3::splat(0.01), turn, DVec3::new(1.0, 2.0, 3.0))),
        ("stretched", DMat4::from_scale(DVec3::new(1.0, 2.0, 0.5))),
    ]
}

// ---- 1

#[test]
fn clips_play_right_under_a_placed_armature() {
    for (what, armature) in armatures() {
        for own_space in [false, true] {
            same(&Hero { armature, own_space, ..Hero::default() }, SHOW, DMat4::IDENTITY, &format!("{what}, own space {own_space}"));
        }
    }
}

#[test]
fn a_clip_on_the_armature_moves_the_bones() {
    for (what, armature) in armatures().into_iter().take(5) {
        same(&Hero { armature, whole: true, ..Hero::default() }, SHOW, DMat4::IDENTITY, what);
    }
}

// ---- 2

#[test]
fn unit_and_up_place_a_rigged_import() {
    let turn = DMat4::from_rotation_x(-std::f64::consts::FRAC_PI_2);
    let small = DMat4::from_scale(DVec3::splat(0.01));
    for armature in [DMat4::IDENTITY, DMat4::from_translation(DVec3::X * 5.0)] {
        let h = Hero { armature, sword: true, ..Hero::default() };
        same(&h, "show import(\"hero.glb\", 1cm)\n", small, "1cm");
        same(&h, "show import(\"hero.glb\", 1m, \"z\")\n", turn, "z up");
        same(&h, "show import(\"hero.glb\", 1cm, \"z\")\n", small * turn, "1cm, z up");
        same(&h, "show import(\"hero.glb\", 1cm) |> move(1m, 0m, 0m)\n", DMat4::from_translation(DVec3::X) * small, "1cm, moved");
    }
}

// ---- 3

#[test]
fn a_part_pivot_does_not_move_a_rigged_import() {
    let h = Hero { sword: true, ..Hero::default() };
    same(&h, "part hero at [1m, 1m, 0m] = import(\"hero.glb\")\n", DMat4::IDENTITY, "skinned");
}

#[test]
fn a_part_pivot_does_not_move_an_animated_import_without_a_skin() {
    let t = Temp::new();
    let path = t.0.join("door.glb");
    let mut g = Glb::default();
    let p = prim(&mut g, &mut 0, DMat4::IDENTITY, [0.0, 2.0], None, 0);
    let (input, output) = (g.floats(&[0.0, 1.0], "SCALAR"), g.floats(&[0.0, 0.0, 1.0, 0.0, 2.0, 1.0], "VEC3"));
    g.write(&path, json!({
        "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"name": "Door", "mesh": 0, "translation": [0.0, 0.0, 1.0]}],
        "meshes": [{"primitives": [p]}], "materials": [{"name": "Red"}],
        "animations": [{"name": "Open", "samplers": [{"input": input, "output": output}], "channels": [{"sampler": 0, "target": {"node": 0, "path": "translation"}}]}],
    }));
    let made = build("part door at [1m, 1m, 0m] = import(\"door.glb\")\n", &t.0).unwrap();
    let source = File::read(&path);
    for clip in [None, Some(("Open", 0.5))] {
        let d = off(&source, &made, clip, DMat4::IDENTITY);
        assert!(d < 1e-4, "{clip:?} off {d:.4} m");
    }
}

// ---- 4

#[test]
fn plain_nodes_between_bones_keep_the_chain() {
    let turned = DMat4::from_rotation_translation(DQuat::from_rotation_z(0.5), DVec3::new(0.2, 0.1, 0.0));
    for m in [DMat4::IDENTITY, turned] {
        same(&Hero { between: Some(m), ..Hero::default() }, SHOW, DMat4::IDENTITY, "between");
    }
}

#[test]
fn a_mesh_held_by_a_bone_goes_with_it() {
    for (what, armature) in armatures().into_iter().take(5) {
        same(&Hero { armature, sword: true, ..Hero::default() }, SHOW, DMat4::IDENTITY, what);
    }
}

// ---- 5

#[test]
fn a_rigged_import_can_be_painted() {
    let t = Temp::new();
    write_hero(&t.0.join("hero.glb"), &Hero::default());
    let made = build("show import(\"hero.glb\") |> paint(\"#00ff00\")\n", &t.0).unwrap();
    assert_eq!(made.list("skins").len(), 1);
    for m in made.list("meshes") {
        for p in m["primitives"].as_array().unwrap() {
            assert!(made.is_color(p, [0.0, 1.0, 0.0]), "{}", made.doc["materials"]);
        }
    }
}

#[test]
fn a_part_may_be_called_like_a_node_of_an_import() {
    let t = Temp::new();
    write_hero(&t.0.join("hero.glb"), &Hero::default());
    for (first, second) in [("hero", "Armature"), ("Armature", "hero")] {
        let lines = [format!("part {first} = import(\"hero.glb\")"), format!("part {second} = box(1m, 1m, 1m)")];
        let made = build(&lines.join("\n"), &t.0).unwrap_or_else(|e| panic!("{first}, {second}: {e}"));
        assert_eq!(made.list("skins").len(), 1);
    }
    let script = "part hero = import(\"hero.glb\")\npart Armature = import(\"hero.glb\") |> move(3m, 0m, 0m)\n";
    assert_eq!(build(script, &t.0).unwrap().list("skins").len(), 2);
}

#[test]
fn one_import_on_two_parts_is_there_twice() {
    let t = Temp::new();
    write_hero(&t.0.join("hero.glb"), &Hero::default());
    let made = build("let r = import(\"hero.glb\")\npart a = r\npart b = r\n", &t.0).unwrap();
    assert!(made.pose(None).values().all(|p| p.len() == 2), "{:?}", made.pose(None));
    assert_eq!(made.list("skins").len(), 2);
}

// ---- 7

const ARMS: &str = r#"
skeleton rig on body {
  bone spine = [0cm, 10cm, 0cm] [0cm, 90cm, 0cm]
  both bone arm on spine = [5cm, 50cm, 0cm] [25cm, 50cm, 0cm]
}
"#;

#[test]
fn weight_edits_stay_on_the_shape_they_are_written_on() {
    let t = Temp::new();
    let shapes = |edit: &str| {
        format!(
            "show box(20cm, 1m, 20cm) |> move(0m, 50cm, 0m) |> paint(\"#ff0000\"){edit}\nshow box(20cm, 1m, 20cm) |> move(0m, 50cm, 40cm) |> paint(\"#0000ff\")\n{ARMS}"
        )
    };
    let before = build(&shapes(""), &t.0).unwrap();
    let after = build(&shapes(" |> weight_paint(\"arm_l\", 1.0)"), &t.0).unwrap();
    assert_eq!(after.bone_range("arm_l", RED), (1.0, 1.0));
    assert_eq!(after.bone_range("arm_l", BLUE), before.bone_range("arm_l", BLUE));
    // edits of two shapes do not mix
    let two = format!(
        "show box(20cm, 1m, 20cm) |> move(0m, 50cm, 0m) |> paint(\"#ff0000\") |> weight_paint(\"arm_l\", 1.0)\nshow box(20cm, 1m, 20cm) |> move(0m, 50cm, 40cm) |> paint(\"#0000ff\") |> weight_paint(\"arm_r\", 1.0)\n{ARMS}"
    );
    let two = build(&two, &t.0).unwrap();
    assert_eq!(two.bone_range("arm_l", RED), (1.0, 1.0));
    assert_eq!(two.bone_range("arm_r", BLUE), (1.0, 1.0));
}

#[test]
fn face_shapes_stay_on_the_shape_they_are_written_on() {
    let t = Temp::new();
    let made = build(
        r##"
let head = sphere(12cm, 24) |> move(0m, 12cm, 0m) |> paint("#ff0000")
show head |> face_shape("smile") |> blendshape("wide", head |> scale(1.2, 1, 1))
show box(30cm, 30cm, 2cm) |> move(0m, 12cm, -20cm) |> paint("#0000ff")
"##,
        &t.0,
    )
    .unwrap();
    assert_eq!(made.keys(RED), ["smile", "wide"]);
    assert!(made.keys(BLUE).is_empty(), "{:?}", made.keys(BLUE));
}

#[test]
fn a_blendshape_on_a_part_with_a_pivot_keeps_its_place() {
    let t = Temp::new();
    let made = build(
        "let b = box(1m, 1m, 1m)\npart p at [3m, 0m, 0m] = b |> blendshape(\"wide\", b |> scale(1.2, 1, 1))\n",
        &t.0,
    )
    .unwrap();
    let key = &made.list("meshes")[0]["primitives"][0]["targets"][0]["POSITION"];
    let far = made.numbers(key).iter().flatten().fold(0.0f64, |a, x| a.max(x.abs()));
    assert!((far - 0.1).abs() < 1e-4, "the key moves points by {far} m");
}

#[test]
fn a_rigged_import_can_have_a_face_shape() {
    let t = Temp::new();
    write_hero(&t.0.join("hero.glb"), &Hero::default());
    let made = build("show import(\"hero.glb\") |> face_shape(\"puff\")\n", &t.0).unwrap();
    assert_eq!(made.keys(RED), ["puff"]);
    assert_eq!(made.keys(BLUE), ["puff"]);
}

// ---- 8

#[test]
fn weight_paint_lowers_a_bone_that_holds_points_alone() {
    let t = Temp::new();
    let script = |edits: &str| format!("show box(20cm, 1m, 20cm) |> move(0m, 50cm, 0m) |> paint(\"#ff0000\") |> weight_paint(\"arm_l\", 1.0){edits}\n{ARMS}");
    for (edit, want) in [("0.5", 0.5), ("0.5, mode: \"mul\"", 0.5), ("0", 0.0)] {
        let made = build(&script(&format!(" |> weight_paint(\"arm_l\", {edit})")), &t.0).unwrap();
        let ((a, b), (c, d)) = (made.bone_range("arm_l", RED), made.bone_range("spine", RED));
        for (have, want) in [(a, want), (b, want), (c, 1.0 - want), (d, 1.0 - want)] {
            assert!((have - want).abs() < 1e-5, "{edit}: arm {a}..{b}, spine {c}..{d}");
        }
    }
    let alone = format!("show box(20cm, 1m, 20cm) |> move(0m, 50cm, 0m) |> weight_paint(\"root\", 1.0) |> weight_paint(\"root\", 0.5)\n{ARMS}");
    let e = build(&alone, &t.0).err().expect("a root bone has no parent to give the rest to");
    assert!(e.contains("'root'") && e.contains("parent"), "{e}");
}

// ---- 10 and 12, which the fixes above cover

#[test]
fn two_skins_may_share_their_bones() {
    same(&Hero { clothes: true, sword: true, ..Hero::default() }, SHOW, DMat4::IDENTITY, "coat");
}

#[test]
fn scaled_and_mirrored_imports_play_right() {
    let h = Hero { sword: true, ..Hero::default() };
    for s in [[2.0, 2.0, 2.0], [-1.0, 1.0, 1.0], [1.0, 2.0, 1.0]] {
        let script = format!("show import(\"hero.glb\") |> scale({}, {}, {})\n", s[0], s[1], s[2]);
        same(&h, &script, DMat4::from_scale(DVec3::from_array(s)), &format!("{s:?}"));
    }
}

// ---- 9

/// Every skinned point: where it is, and its weight on each bone by name.
fn skinned(f: &File) -> Vec<(DVec3, BTreeMap<String, f64>)> {
    let mut out = Vec::new();
    for n in f.list("nodes").iter().filter(|n| n["mesh"].is_u64() && n["skin"].is_u64()) {
        let joints = f.doc["skins"][at(&n["skin"])]["joints"].as_array().unwrap();
        for p in f.doc["meshes"][at(&n["mesh"])]["primitives"].as_array().unwrap() {
            let a = &p["attributes"];
            let (pos, j, w) = (f.numbers(&a["POSITION"]), f.numbers(&a["JOINTS_0"]), f.numbers(&a["WEIGHTS_0"]));
            for v in 0..pos.len() {
                let mut on = BTreeMap::new();
                for k in 0..4 {
                    let name = f.doc["nodes"][at(&joints[j[v][k] as usize])]["name"].as_str().unwrap();
                    *on.entry(name.to_string()).or_insert(0.0) += w[v][k];
                }
                out.push((DVec3::from_slice(&pos[v]), on));
            }
        }
    }
    out
}

#[test]
fn smoothing_keeps_seams_between_colors_shut() {
    let t = Temp::new();
    let script = format!(
        "show ((cylinder(10cm, 50cm, 24) |> move(0m, 25cm, 0m) |> paint(\"#ff0000\")) + (cylinder(10cm, 50cm, 24) |> move(0m, 75cm, 0m) |> paint(\"#0000ff\"))) |> weight_smooth(20, 1.0)\n{ARMS}"
    );
    let points = skinned(&build(&script, &t.0).unwrap());
    let (mut pairs, mut worst) = (0, 0.0f64);
    for (i, a) in points.iter().enumerate() {
        for b in points[..i].iter().filter(|b| b.0.distance(a.0) < 1e-6) {
            pairs += 1;
            for bone in a.1.keys().chain(b.1.keys()) {
                worst = worst.max((a.1.get(bone).unwrap_or(&0.0) - b.1.get(bone).unwrap_or(&0.0)).abs());
            }
        }
    }
    assert!(pairs > 100, "{pairs} touching pairs");
    assert!(worst < 1e-5, "{pairs} pairs differ by up to {worst}");
}

#[test]
fn mirroring_crosses_colors() {
    let t = Temp::new();
    let script = format!(
        "let arm = box(20cm, 10cm, 10cm, 8)\nshow ((box(20cm, 1m, 20cm, 20) |> move(0m, 50cm, 0m) |> paint(\"#00ff00\")) + (arm |> move(20cm, 50cm, 0m) |> paint(\"#ff0000\") |> weight_paint(\"spine\", 0.7, \"left\")) + (arm |> move(-20cm, 50cm, 0m) |> paint(\"#0000ff\"))) |> weight_mirror()\n{ARMS}"
    );
    let made = build(&script, &t.0).unwrap();
    for color in [RED, BLUE] {
        let (lo, hi) = made.bone_range("spine", color);
        assert!((lo - 0.7).abs() < 1e-5 && (hi - 0.7).abs() < 1e-5, "{color:?}: {lo}..{hi}");
    }
}

// ---- 11

#[test]
fn a_posed_file_opens_as_it_stands() {
    for armature in [DMat4::IDENTITY, DMat4::from_scale(DVec3::splat(0.01))] {
        let h = Hero { armature, posed: std::f64::consts::FRAC_PI_4, sword: true, ..Hero::default() };
        same(&h, SHOW, DMat4::IDENTITY, "posed");
        same(&h, "show import(\"hero.glb\") |> move(1m, 0m, 0m)\n", DMat4::from_translation(DVec3::X), "posed and moved");
    }
}

// ---- 13

#[test]
fn a_rigged_import_keeps_its_material_settings() {
    let t = Temp::new();
    write_hero(&t.0.join("hero.glb"), &Hero { textured: true, ..Hero::default() });
    reze_io::full_materials(&t.0.join("hero.glb")).unwrap();
    let made = build(SHOW, &t.0).unwrap();
    let red = made.list("materials").iter().find(|m| m["alphaMode"] == "MASK").expect("cut out material");
    assert!((red["alphaCutoff"].as_f64().unwrap_or(0.5) - 0.2).abs() < 1e-6, "{red}");
    assert!((red["normalTexture"]["scale"].as_f64().unwrap_or(1.0) - 0.3).abs() < 1e-6, "{red}");
    let base = &red["pbrMetallicRoughness"]["baseColorTexture"];
    assert_eq!(base["extensions"]["KHR_texture_transform"]["offset"], json!([0.25, 0.5]), "{red}");
    let sampler = &made.doc["samplers"][at(&made.doc["textures"][at(&base["index"])]["sampler"])];
    assert_eq!((&sampler["wrapS"], &sampler["wrapT"], &sampler["magFilter"]), (&json!(33071), &json!(33648), &json!(9728)));
}

// ---- 14

#[test]
fn a_blendshape_follows_a_later_move() {
    let t = Temp::new();
    let script = "let b = box(1m, 1m, 1m)\nshow b |> blendshape(\"wide\", b |> scale(1.2, 1, 1)) |> move(3m, 0m, 0m)\n";
    let made = build(script, &t.0).unwrap();
    let key = &made.list("meshes")[0]["primitives"][0]["targets"][0]["POSITION"];
    let far = made.numbers(key).iter().flatten().fold(0.0f64, |a, x| a.max(x.abs()));
    assert!((far - 0.1).abs() < 1e-4, "the key moves points by {far} m");
}
