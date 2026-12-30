//! Round trips with exact counts and sizes, and normals that survive the engine.

use std::{fs, path::{Path, PathBuf}};

use reze_io::{convert, load, Channel, Clip, Material, Mesh, Model, Node, Options, Prim, Skin};
use reze_protocol::Request;
use reze_scene::SceneStore;
use serde_json::{json, Value};

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("reze_io_{}_{name}", std::process::id()));
    fs::create_dir_all(&d).unwrap();
    d
}

fn open(p: &Path) -> Model {
    load(p, Options::default()).unwrap()
}

/// Converts to .glb and reads that back.
fn round(p: &Path) -> Model {
    let out = p.with_extension("out.glb");
    convert(p, &out, Options::default()).unwrap();
    open(&out)
}

fn check(m: &Model, triangles: usize, size: [f64; 3]) {
    assert_eq!(m.triangles(), triangles);
    let (lo, hi) = m.bounds().unwrap();
    for i in 0..3 {
        assert!((hi[i] - lo[i] - size[i]).abs() < 1e-6, "axis {i}: {} instead of {}", hi[i] - lo[i], size[i]);
    }
}

/// Outward box triangles, x y z = w h d, lower corner at 0.
fn box_triangles(w: f32, h: f32, d: f32) -> (Vec<[f32; 3]>, Vec<[usize; 3]>) {
    let p: Vec<[f32; 3]> = (0..8).map(|i| [(i & 1) as f32 * w, (i >> 1 & 1) as f32 * h, (i >> 2 & 1) as f32 * d]).collect();
    let quads = [[0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4], [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6]];
    (p, quads.iter().flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]).collect())
}

const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0, 0x90, 0x77, 0x53, 0xDE,
];

#[test]
fn obj_with_materials_and_texture() {
    let d = dir("obj");
    fs::write(d.join("t.png"), PNG).unwrap();
    fs::write(d.join("m.mtl"), "newmtl red\nKd 1 0 0\nnewmtl wood\nmap_Kd t.png\n").unwrap();
    let (p, t) = box_triangles(2.0, 1.0, 3.0);
    let mut s = String::from("mtllib m.mtl\n");
    p.iter().for_each(|v| s += &format!("v {} {} {}\n", v[0], v[1], v[2]));
    s += "vt 0 0\no lid\nusemtl red\n";
    t[..4].iter().for_each(|f| s += &format!("f {}/1 {}/1 {}/1\n", f[0] + 1, f[1] + 1, f[2] + 1));
    s += "o rest\nusemtl wood\n";
    t[4..].iter().for_each(|f| s += &format!("f {} {} {}\n", f[0] as i64 - 8, f[1] as i64 - 8, f[2] as i64 - 8));
    fs::write(d.join("a.obj"), s).unwrap();
    for m in [open(&d.join("a.obj")), round(&d.join("a.obj"))] {
        check(&m, 12, [2.0, 1.0, 3.0]);
        assert_eq!(m.materials.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["red", "wood"]);
        assert_eq!(m.meshes.len(), 2);
        assert_eq!(m.images[0].data, PNG);
        assert_eq!(m.materials[1].base_texture, Some(0));
    }
    let mm = load(&d.join("a.obj"), Options { unit: Some(0.001), up: Some(reze_io::Up::Z) }).unwrap();
    check(&mm, 12, [0.002, 0.003, 0.001]);
}

#[test]
fn stl_binary_and_text_are_millimeters_z_up() {
    let d = dir("stl");
    let (p, t) = box_triangles(40.0, 20.0, 10.0);
    let mut bin = vec![0u8; 80];
    bin.extend(12u32.to_le_bytes());
    let mut text = String::from("solid box\n");
    for f in &t {
        bin.extend([0u8; 12]);
        text += "facet normal 0 0 0\n outer loop\n";
        for &i in f {
            p[i].iter().for_each(|c| bin.extend(c.to_le_bytes()));
            text += &format!("  vertex {} {} {}\n", p[i][0], p[i][1], p[i][2]);
        }
        bin.extend([0u8; 2]);
        text += " endloop\nendfacet\n";
    }
    text += "endsolid box\n";
    fs::write(d.join("b.stl"), &bin).unwrap();
    fs::write(d.join("t.stl"), text).unwrap();
    for f in ["b.stl", "t.stl"] {
        for m in [open(&d.join(f)), round(&d.join(f))] {
            check(&m, 12, [0.04, 0.01, 0.02]);
        }
    }
    fs::write(d.join("cut.stl"), &bin[..bin.len() - 7]).unwrap();
    assert!(load(&d.join("cut.stl"), Options::default()).is_err());
}

#[test]
fn ply_text_and_both_byte_orders() {
    let d = dir("ply");
    let (p, t) = box_triangles(1.0, 2.0, 3.0);
    let header = |format: &str| {
        format!("ply\nformat {format} 1.0\nelement vertex 8\nproperty float x\nproperty float y\nproperty float z\nelement face 6\nproperty list uchar int vertex_indices\nend_header\n")
    };
    // six quads, so faces go through the general path; twelve triangles take the fast one
    let quads: Vec<[usize; 4]> = t.chunks(2).map(|c| [c[0][0], c[0][1], c[0][2], c[1][2]]).collect();
    let mut text = header("ascii");
    p.iter().for_each(|v| text += &format!("{} {} {}\n", v[0], v[1], v[2]));
    quads.iter().for_each(|q| text += &format!("4 {} {} {} {}\n", q[0], q[1], q[2], q[3]));
    fs::write(d.join("a.ply"), text).unwrap();
    for (file, big, triangles) in [("le.ply", false, false), ("be.ply", true, true)] {
        let mut out = header(if big { "binary_big_endian" } else { "binary_little_endian" });
        if triangles {
            out = out.replace("element face 6", "element face 12");
        }
        let mut out = out.into_bytes();
        let word = |v: [u8; 4]| if big { [v[3], v[2], v[1], v[0]] } else { v };
        p.iter().flatten().for_each(|c| out.extend(word(c.to_le_bytes())));
        let faces: Vec<Vec<usize>> = if triangles { t.iter().map(|f| f.to_vec()).collect() } else { quads.iter().map(|q| q.to_vec()).collect() };
        for f in faces {
            out.push(f.len() as u8);
            f.iter().for_each(|&i| out.extend(word((i as i32).to_le_bytes())));
        }
        fs::write(d.join(file), out).unwrap();
    }
    for f in ["a.ply", "le.ply", "be.ply"] {
        for m in [open(&d.join(f)), round(&d.join(f))] {
            check(&m, 12, [1.0, 2.0, 3.0]);
            // smooth below 40 degrees only, so every box corner splits in three
            assert_eq!(m.meshes[0].prims[0].positions.len(), 24, "{f}");
        }
    }
}

#[test]
fn explicit_gltf_defaults_repack_morph_targets_with_their_weight_channels() {
    let d = dir("gltf_morph_defaults");
    let src = d.join("shape.gltf");
    let packed = d.join("shape.glb");
    let out = d.join("copy.glb");
    let floats = [
        0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 2.0, 0.0, // triangle
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, // lift its top
        0.0, 1.0, 0.0, 1.0, // times and weights
    ];
    fs::write(d.join("shape.bin"), floats.into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>()).unwrap();
    let doc = json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
        "buffers":[{"uri":"shape.bin","byteLength":88}],
        "bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":36},
            {"buffer":0,"byteOffset":72,"byteLength":8},{"buffer":0,"byteOffset":80,"byteLength":8}],
        "accessors":[
            {"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,2,0]},
            {"bufferView":1,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[0,1,0]},
            {"bufferView":2,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]},
            {"bufferView":3,"componentType":5126,"count":2,"type":"SCALAR"}],
        "nodes":[{"mesh":0,"weights":[0.5]}],
        "meshes":[{"weights":[0.25],"extras":{"targetNames":["lift"]},
            "primitives":[{"attributes":{"POSITION":0},"targets":[{"POSITION":1}]}]}],
        "animations":[{"channels":[{"sampler":0,"target":{"node":0,"path":"weights"}}],
            "samplers":[{"input":2,"output":3}]}]
    });
    fs::write(&src, doc.to_string()).unwrap();
    convert(&src, &packed, Options::default()).unwrap();
    let bytes = fs::read(&packed).unwrap();
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let root: Value = serde_json::from_slice(&bytes[20..20 + len]).unwrap();
    for field in ["meshes", "nodes", "animations"] {
        assert_eq!(root[field], doc[field]);
    }
    for input in [&src, &packed] {
        for (unit, up) in [(Some(1.0), None), (None, Some(reze_io::Up::Y)), (Some(1.0), Some(reze_io::Up::Y))] {
            convert(input, &out, Options { unit, up }).unwrap();
            assert_eq!(fs::read(&out).unwrap(), bytes);
        }
    }
    // A real change of scale or axis still transforms the base triangle.
    let mut plain = doc;
    plain.as_object_mut().unwrap().remove("animations");
    plain["nodes"][0] = json!({"mesh": 0});
    plain["meshes"][0] = json!({"primitives": [{"attributes": {"POSITION": 0}}]});
    fs::write(&src, plain.to_string()).unwrap();
    convert(&src, &out, Options { unit: Some(2.0), up: None }).unwrap();
    check(&open(&out), 1, [2.0, 4.0, 0.0]);
    convert(&src, &out, Options { unit: None, up: Some(reze_io::Up::Z) }).unwrap();
    check(&open(&out), 1, [1.0, 0.0, 2.0]);
}

#[test]
fn gltf_tree_skin_and_clip_survive() {
    let d = dir("gltf");
    let (p, t) = box_triangles(1.0, 1.0, 1.0);
    let mut bin = Vec::new();
    p.iter().flatten().for_each(|c| bin.extend(c.to_le_bytes()));
    t.iter().flatten().for_each(|&i| bin.extend((i as u16).to_le_bytes()));
    fs::write(d.join("box data.bin"), &bin).unwrap();
    fs::write(d.join("t.png"), PNG).unwrap();
    let doc = json!({
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}],
        "buffers": [{"uri": "box%20data.bin", "byteLength": bin.len()}],
        "bufferViews": [{"buffer": 0, "byteLength": 96}, {"buffer": 0, "byteOffset": 96, "byteLength": 72}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 1]},
                      {"bufferView": 1, "componentType": 5123, "count": 36, "type": "SCALAR"}],
        "images": [{"uri": "t.png"}], "textures": [{"source": 0}],
        "materials": [{"name": "m", "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
        "meshes": [{"name": "box", "primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 0}]}],
        "nodes": [{"name": "root", "scale": [2, 2, 2], "children": [1]}, {"name": "box", "mesh": 0, "translation": [5, 0, 0]}],
    });
    fs::write(d.join("a.gltf"), doc.to_string()).unwrap();
    for m in [open(&d.join("a.gltf")), round(&d.join("a.gltf"))] {
        check(&m, 12, [2.0, 2.0, 2.0]);
        assert_eq!(m.nodes[1].parent, Some(0));
        assert_eq!((m.materials.len(), m.images.len()), (1, 1));
    }
    // a skin and a clip through this crate's own writer
    let mut m = open(&d.join("a.gltf"));
    let prim = &mut m.meshes[0].prims[0];
    prim.joints = vec![[0; 4]; 8];
    prim.weights = vec![[1.0, 0.0, 0.0, 0.0]; 8];
    m.nodes[1].skin = Some(0);
    m.skins.push(Skin { name: "s".into(), joints: vec![0], inverse_bind: vec![glam::Mat4::IDENTITY.to_cols_array()] });
    m.clips.push(Clip { name: "lift".into(), channels: vec![Channel { node: 0, path: "translation", interpolation: "LINEAR", times: vec![0.0, 1.5], values: vec![0.0, 0.0, 0.0, 0.0, 1.0, 0.0] }] });
    reze_io::write_glb(&m, &d.join("s.glb")).unwrap();
    let back = open(&d.join("s.glb"));
    assert_eq!(back.skins[0].joints, [0]);
    assert_eq!(back.meshes[0].prims[0].weights.len(), 8);
    assert_eq!(back.info()["clips"][0], json!({"name": "lift", "seconds": 1.5, "channels": 1}));
    // converting a .glb keeps every byte
    convert(&d.join("s.glb"), &d.join("s2.glb"), Options::default()).unwrap();
    assert_eq!(fs::read(d.join("s.glb")).unwrap(), fs::read(d.join("s2.glb")).unwrap());
}

#[test]
fn fbx_centimeters_tree_and_material() {
    let d = dir("fbx");
    let (p, t) = box_triangles(100.0, 200.0, 50.0);
    let list = |v: Vec<String>| v.join(",");
    let points = list(p.iter().flatten().map(f32::to_string).collect());
    let faces = list(t.iter().flat_map(|f| [f[0] as i64, f[1] as i64, -(f[2] as i64) - 1]).map(|i| i.to_string()).collect());
    let text = format!(
        "; FBX 7.4.0 project file\nFBXHeaderExtension: {{\n FBXVersion: 7400\n}}\nGlobalSettings: {{\n Version: 1000\n Properties70: {{\n  P: \"UpAxis\", \"int\", \"Integer\", \"\",1\n  P: \"UpAxisSign\", \"int\", \"Integer\", \"\",1\n  P: \"FrontAxis\", \"int\", \"Integer\", \"\",2\n  P: \"FrontAxisSign\", \"int\", \"Integer\", \"\",1\n  P: \"CoordAxis\", \"int\", \"Integer\", \"\",0\n  P: \"CoordAxisSign\", \"int\", \"Integer\", \"\",1\n  P: \"UnitScaleFactor\", \"double\", \"Number\", \"\",1\n }}\n}}\nObjects: {{\n Geometry: 1, \"Geometry::box\", \"Mesh\" {{\n  Vertices: *24 {{\n   a: {points}\n  }}\n  PolygonVertexIndex: *36 {{\n   a: {faces}\n  }}\n }}\n Model: 2, \"Model::crate\", \"Mesh\" {{\n  Version: 232\n  Properties70: {{\n   P: \"Lcl Translation\", \"Lcl Translation\", \"\", \"A\",100,0,0\n  }}\n }}\n Material: 3, \"Material::steel\", \"\" {{\n  Version: 102\n  ShadingModel: \"phong\"\n  Properties70: {{\n   P: \"DiffuseColor\", \"Color\", \"\", \"A\",0.25,0.5,0.75\n  }}\n }}\n}}\nConnections: {{\n C: \"OO\",2,0\n C: \"OO\",1,2\n C: \"OO\",3,2\n}}\n"
    );
    fs::write(d.join("a.fbx"), text).unwrap();
    for m in [open(&d.join("a.fbx")), round(&d.join("a.fbx"))] {
        check(&m, 12, [1.0, 2.0, 0.5]);
        assert_eq!(m.nodes[0].name, "crate");
        assert!((m.bounds().unwrap().0[0] - 1.0).abs() < 1e-6);
        assert_eq!(m.materials[0].name, "steel");
        assert!((m.materials[0].base_color[2] - 0.75).abs() < 1e-6);
    }
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut c, &b| {
        c ^= b as u32;
        for _ in 0..8 {
            c = (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg());
        }
        c
    })
}

/// A zip with one stored file whose data starts on a 64 byte boundary, as usdz requires.
fn usdz(name: &str, data: &[u8]) -> Vec<u8> {
    let pad = (64 - (30 + name.len()) % 64) % 64;
    let mut common = Vec::new();
    for v in [20u16, 0, 0, 0, 0] {
        common.extend(v.to_le_bytes());
    }
    for v in [crc32(data), data.len() as u32, data.len() as u32] {
        common.extend(v.to_le_bytes());
    }
    common.extend((name.len() as u16).to_le_bytes());
    let mut z = b"PK\x03\x04".to_vec();
    z.extend(&common);
    z.extend((pad as u16).to_le_bytes());
    z.extend(name.as_bytes());
    z.extend(vec![0u8; pad]);
    z.extend(data);
    let central = z.len() as u32;
    z.extend(b"PK\x01\x02\x14\x00");
    z.extend(&common);
    z.extend([0u8; 16]);
    z.extend(name.as_bytes());
    let size = z.len() as u32 - central;
    z.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
    z.extend(size.to_le_bytes());
    z.extend(central.to_le_bytes());
    z.extend([0u8; 2]);
    z
}

#[test]
fn usd_and_usdz_units_axes_and_material() {
    let d = dir("usd");
    let (p, t) = box_triangles(100.0, 200.0, 300.0);
    let points: Vec<String> = p.iter().map(|v| format!("({},{},{})", v[0], v[1], v[2])).collect();
    let indices: Vec<String> = t.iter().flatten().map(usize::to_string).collect();
    let text = format!(
        "#usda 1.0\n(\n metersPerUnit = 0.01\n upAxis = \"Z\"\n)\ndef Xform \"world\" {{\n double3 xformOp:translate = (0, 0, 50)\n uniform token[] xformOpOrder = [\"xformOp:translate\"]\n def Mesh \"box\" {{\n  point3f[] points = [{}]\n  int[] faceVertexCounts = [3,3,3,3,3,3,3,3,3,3,3,3]\n  int[] faceVertexIndices = [{}]\n  rel material:binding = </world/paint>\n }}\n def Material \"paint\" {{\n  def Shader \"s\" {{\n   uniform token info:id = \"UsdPreviewSurface\"\n   color3f inputs:diffuseColor = (0.1, 0.2, 0.3)\n  }}\n }}\n}}\n",
        points.join(","),
        indices.join(",")
    );
    fs::write(d.join("a.usda"), &text).unwrap();
    fs::write(d.join("z.usdz"), usdz("a.usda", text.as_bytes())).unwrap();
    for f in ["a.usda", "z.usdz"] {
        for m in [open(&d.join(f)), round(&d.join(f))] {
            check(&m, 12, [1.0, 3.0, 2.0]);
            assert!((m.bounds().unwrap().0[1] - 0.5).abs() < 1e-6, "Z up must become Y up");
            assert_eq!(m.materials[0].name, "paint");
            assert!((m.materials[0].base_color[1] - 0.2).abs() < 1e-6);
        }
    }
}

// ---------- through the engine ----------

/// A flat square whose normals all point straight up, with a bent rim: 4 straight and 2 tilted.
const RIM: &str = "v 0 0 0\nv 0 0 1\nv 1 0 1\nv 1 0 0\nv 1.2 -0.2 1\nv 1.2 -0.2 0\nvn 0 1 0\nvn 0.7071 0.7071 0\nf 1//1 2//1 3//1 4//1\nf 4//1 3//1 5//2 6//2\n";

fn run(d: &Path, commands: &[Value]) -> Model {
    let mut store = SceneStore::new();
    let out = d.join("engine.glb");
    let export = json!({"op": "export_glb", "path": out});
    for c in commands.iter().chain([&export]) {
        let request: Request = serde_json::from_value(c.clone()).unwrap();
        let r = store.apply(request);
        assert!(r.ok, "{c}: {:?}", r.message);
    }
    open(&out)
}

fn script(d: &Path, source: &str) -> Model {
    run(d, &reze_script::compile_in(source, &[], d).unwrap().commands)
}

fn normals(m: &Model) -> Vec<[f32; 3]> {
    m.meshes.iter().flat_map(|m| &m.prims).flat_map(|p| p.normals.clone()).collect()
}

fn count(m: &Model, want: [f32; 3]) -> usize {
    normals(m).iter().filter(|n| (0..3).all(|i| (n[i] - want[i]).abs() < 1e-3)).count()
}

/// No triangle faces away from its own normals.
fn winding_agrees(m: &Model) {
    for p in m.meshes.iter().flat_map(|m| &m.prims) {
        for t in p.indices.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|i| glam::Vec3::from_array(p.positions[t[i] as usize]));
            let face = (b - a).cross(c - a);
            assert!(t.iter().all(|&i| face.dot(glam::Vec3::from_array(p.normals[i as usize])) > 0.0));
        }
    }
}

#[test]
fn file_normals_survive_join_move_rotate_mirror_and_paint() {
    let d = dir("normals");
    fs::write(d.join("a.obj"), RIM).unwrap();
    let (s, c) = (0.7071, 0.7071);
    let twice = script(&d, "let a = import(\"a.obj\")\nshow a + (a |> move(2m,0m,0m))");
    assert_eq!((count(&twice, [0.0, 1.0, 0.0]), count(&twice, [s, c, 0.0]), normals(&twice).len()), (8, 4, 12));
    winding_agrees(&twice);
    let turned = script(&d, "show import(\"a.obj\") |> rotate_z(90deg) |> paint(\"#ff0000\")");
    assert_eq!((count(&turned, [-1.0, 0.0, 0.0]), count(&turned, [-c, s, 0.0])), (4, 2));
    winding_agrees(&turned);
    let both = script(&d, "show import(\"a.obj\") |> move(3m,0m,0m) |> mirror(\"x\")");
    assert_eq!((count(&both, [0.0, 1.0, 0.0]), count(&both, [s, c, 0.0]), count(&both, [-s, c, 0.0])), (8, 2, 2));
    winding_agrees(&both);
    check(&both, 8, [8.4, 0.2, 1.0]);
    let under = script(&d, "show import(\"a.obj\") |> move(0m,-5m,0m)");
    assert_eq!(count(&under, [0.0, 1.0, 0.0]), 4);
}

#[test]
fn a_cut_recomputes_only_what_it_touches() {
    let d = dir("cut");
    let (p, t) = box_triangles(1.0, 1.0, 1.0);
    // every corner normal points away from the middle, as no recomputing would make them
    let mut s = String::new();
    p.iter().for_each(|v| s += &format!("v {} {} {}\n", v[0] - 0.5, v[1] - 0.5, v[2] - 0.5));
    p.iter().for_each(|v| s += &format!("vn {} {} {}\n", v[0] - 0.5, v[1] - 0.5, v[2] - 0.5));
    t.iter().for_each(|f| s += &format!("f {0}//{0} {1}//{1} {2}//{2}\n", f[0] + 1, f[1] + 1, f[2] + 1));
    fs::write(d.join("soft.obj"), s).unwrap();
    let soft = |m: &Model| normals(m).iter().filter(|n| n.iter().all(|c| (c.abs() - 0.57735).abs() < 1e-3)).count();
    assert_eq!(soft(&script(&d, "show import(\"soft.obj\")")), 8);
    let cut = script(&d, "show import(\"soft.obj\") - (cylinder(0.2m, 0.5m, 16) |> move(0m,0.3m,0m))");
    let bottom = cut.meshes.iter().flat_map(|m| &m.prims).flat_map(|p| p.positions.iter().zip(&p.normals));
    let kept = bottom.filter(|(p, n)| p[1] < -0.49 && n[1] < 0.0 && (n[1].abs() - 0.57735).abs() < 1e-3).count();
    assert!(kept >= 4, "the bottom face lost its normals: {kept}");
}

#[test]
fn thin_uv_faces_are_counted_and_get_usable_tangents() {
    let d = dir("uv");
    let obj = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0.5 0.5\nf 1/1 2/2 3/3\nf 1/4 3/4 4/4\n";
    fs::write(d.join("a.obj"), obj).unwrap();
    assert_eq!(open(&d.join("a.obj")).degenerate_uv_faces(), 1);
    let mut commands = reze_script::compile("show box(1m,1m,1m) |> texture(\"checker\", 1m, \"#000000\", \"#ffffff\")", &[]).unwrap();
    commands.retain(|c| matches!(c["op"].as_str(), Some("create_texture" | "create_material")));
    let material = commands.last().unwrap()["id"].clone();
    commands.push(json!({"op": "create_mesh", "id": "m", "closed": false, "material_id": material, "recipe": {"op": "file", "path": d.join("a.obj")}}));
    commands.push(json!({"op": "create_node", "id": "n", "mesh_id": "m"}));
    let m = run(&d, &commands);
    let tangents: Vec<[f32; 4]> = m.meshes.iter().flat_map(|m| &m.prims).flat_map(|p| p.tangents.clone()).collect();
    assert!(!tangents.is_empty());
    for t in tangents {
        assert!(t.iter().all(|c| c.is_finite()));
        assert!(((t[0] * t[0] + t[1] * t[1] + t[2] * t[2]) - 1.0).abs() < 1e-3);
    }
}

#[test]
fn bad_input_is_an_error_not_a_panic() {
    let d = dir("bad");
    for (name, data) in [("a.obj", "v 0 0 0\nf 1 2 3\n"), ("b.ply", "ply\n"), ("c.stl", "hello"), ("d.glb", "glTF"), ("e.fbx", "nope"), ("f.usda", "nope"), ("g.blend", "BLENDER")] {
        fs::write(d.join(name), data).unwrap();
        assert!(load(&d.join(name), Options::default()).is_err(), "{name}");
    }
    let e = reze_script::compile_in("show import(\"missing.obj\")", &[], &d).map(|c| c.commands).unwrap_err();
    assert!(e.contains("relative to the script file"), "{e}");
}

#[test]
fn fbx_skin_and_animation() {
    let d = dir("fbxskin");
    let prop = |name: &str, kind: &str, v: &str| format!("P: \"{name}\", \"{kind}\", \"\", \"A\",{v}\n");
    let matrix = "*16 { a: 1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1 }";
    let text = [
        "; FBX 7.4.0 project file\nFBXHeaderExtension: { FBXVersion: 7400\n }\nGlobalSettings: { Version: 1000\n Properties70: {\n",
        "P: \"UnitScaleFactor\", \"double\", \"Number\", \"\",100\n } }\nObjects: {\n",
        "Geometry: 1, \"Geometry::tri\", \"Mesh\" {\n Vertices: *9 { a: 0,0,0,1,0,0,0,1,0 }\n PolygonVertexIndex: *3 { a: 0,1,-3 }\n }\n",
        "Model: 2, \"Model::body\", \"Mesh\" { Version: 232\n }\n",
        "Model: 3, \"Model::bone\", \"LimbNode\" { Version: 232\n }\n",
        "Deformer: 4, \"Deformer::skin\", \"Skin\" { Version: 101\n }\n",
        &format!("Deformer: 5, \"SubDeformer::cluster\", \"Cluster\" {{ Version: 100\n Indexes: *3 {{ a: 0,1,2 }}\n Weights: *3 {{ a: 1,1,1 }}\n Transform: {matrix}\n TransformLink: {matrix}\n }}\n"),
        "AnimationStack: 6, \"AnimStack::wave\", \"\" { Properties70: {\n P: \"LocalStop\", \"KTime\", \"Time\", \"\",46186158000\n } }\n",
        "AnimationLayer: 7, \"AnimLayer::base\", \"\" { }\n",
        &format!("AnimationCurveNode: 8, \"AnimCurveNode::T\", \"\" {{ Properties70: {{\n {}{}{} }} }}\n", prop("d|X", "Number", "0"), prop("d|Y", "Number", "0"), prop("d|Z", "Number", "0")),
        "AnimationCurve: 9, \"AnimCurve::\", \"\" { Default: 0\n KeyVer: 4008\n KeyTime: *2 { a: 0,46186158000 }\n KeyValueFloat: *2 { a: 0,2 }\n KeyAttrFlags: *1 { a: 4 }\n KeyAttrDataFloat: *4 { a: 0,0,0,0 }\n KeyAttrRefCount: *1 { a: 2 }\n }\n",
        "}\nConnections: {\nC: \"OO\",2,0\nC: \"OO\",3,0\nC: \"OO\",1,2\nC: \"OO\",4,1\nC: \"OO\",5,4\nC: \"OO\",3,5\n",
        "C: \"OO\",7,6\nC: \"OO\",8,7\nC: \"OP\",8,3, \"Lcl Translation\"\nC: \"OP\",9,8, \"d|Y\"\n}\n",
    ]
    .concat();
    fs::write(d.join("s.fbx"), text).unwrap();
    for m in [open(&d.join("s.fbx")), round(&d.join("s.fbx"))] {
        check(&m, 1, [1.0, 1.0, 0.0]);
        assert_eq!(m.skins.len(), 1);
        assert_eq!(m.nodes[m.skins[0].joints[0]].name, "bone");
        assert_eq!(m.meshes[0].prims[0].weights, vec![[1.0, 0.0, 0.0, 0.0]; 3]);
        assert_eq!(m.clips[0].name, "wave");
        let lift = &m.clips[0].channels[0];
        assert_eq!((lift.path, *lift.times.last().unwrap(), lift.values[lift.values.len() - 2]), ("translation", 1.0, 2.0));
    }
}

#[test]
fn import_keeps_textures_through_the_engine() {
    let d = dir("tex");
    fs::write(d.join("t.png"), PNG).unwrap();
    fs::write(d.join("m.mtl"), "newmtl wood\nmap_Kd t.png\n").unwrap();
    fs::write(d.join("a.obj"), "mtllib m.mtl\nusemtl wood\nv 0 0 0\nv 1 0 0\nv 1 1 0\nvt 0 0\nvt 0.25 0\nvt 0.25 0.5\nf 1/1 2/2 3/3\n").unwrap();
    let m = script(&d, "let a = import(\"a.obj\")\nshow a + (a |> move(2m,0m,0m))");
    assert_eq!((m.images.len(), m.images[0].data.as_slice()), (1, PNG));
    assert_eq!(m.materials[0].base_texture, Some(0));
    assert!(m.meshes[0].prims[0].uvs.contains(&[0.25, 0.5]));
    // paint replaces the look, texture and all
    assert!(script(&d, "show import(\"a.obj\") |> paint(\"#ff0000\")").images.is_empty());
}

#[test]
fn a_part_with_no_material_asked_for_is_the_whole_file_and_never_empty() {
    let d = dir("part");
    fs::write(d.join("a.mtl"), "newmtl red\nKd 1 0 0\n").unwrap();
    let obj = d.join("a.obj");
    fs::write(&obj, "mtllib a.mtl\nusemtl red\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
    let whole = reze_io::load_part(&obj, None, Options::default()).unwrap();
    assert_eq!(whole.indices.len(), 1);
    let err = reze_io::load_part(&obj, Some(7), Options::default()).unwrap_err();
    assert!(err.contains("no triangles"), "{err}");
}

#[test]
fn glow_above_one_survives_conversion() {
    let d = dir("glow");
    fs::write(d.join("g.mtl"), "newmtl lamp\nKe 0.8 2.4 3.2\nnewmtl dim\nKe 0 0.5 1\n").unwrap();
    let p = d.join("g.obj");
    fs::write(&p, "mtllib g.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 0 1\nusemtl lamp\nf 1 2 3\nusemtl dim\nf 1 2 4\n").unwrap();
    let m = round(&p);
    let glow = |name: &str| m.materials.iter().find(|m| m.name == name).unwrap().emissive;
    for (got, want) in glow("lamp").iter().zip([0.8, 2.4, 3.2]) {
        assert!((got - want).abs() < 1e-5, "{got} instead of {want}");
    }
    assert_eq!(glow("dim"), [0.0, 0.5, 1.0]);
}

/// Two parts, one turned and one mirrored, the first in two paints; each face with its own corners, as after normals.
fn for_print() -> Model {
    let (p, t) = box_triangles(1.0, 2.0, 0.5);
    let prim = |t: &[[usize; 3]], material| Prim {
        positions: t.iter().flatten().map(|i| p[*i]).collect(),
        indices: (0..t.len() as u32 * 3).collect(),
        material: Some(material),
        ..Default::default()
    };
    let paint = |name: &str, base_color| Material { name: name.into(), base_color, ..Default::default() };
    let node = |name: &str, parent, mesh| Node { name: name.into(), parent, mesh, ..Default::default() };
    Model {
        meshes: vec![
            Mesh { name: "a".into(), prims: vec![prim(&t[..10], 0)] },
            Mesh { name: "b".into(), prims: vec![prim(&t[10..], 1)] },
            Mesh { name: "c".into(), prims: vec![prim(&t, 1)] },
        ],
        nodes: vec![
            Node { translation: [0.0, 3.0, 0.0], ..node("Base <1>", None, None) },
            node("Base <1>_paint", Some(0), Some(0)),
            node("Base <1>_paint_2", Some(0), Some(1)),
            Node { scale: [-1.0, 1.0, 1.0], ..node("Arm", None, Some(2)) },
        ],
        materials: vec![paint("red", [1.0, 0.0, 0.0, 1.0]), paint("gray", [0.2140411, 0.2140411, 0.2140411, 1.0])],
        ..Default::default()
    }
}

fn unzip(p: &Path, name: &str) -> String {
    let mut zip = zip::ZipArchive::new(fs::File::open(p).unwrap()).unwrap();
    let mut s = String::new();
    std::io::Read::read_to_string(&mut zip.by_name(name).unwrap(), &mut s).unwrap();
    s
}

#[test]
fn stl_for_a_printer() {
    let d = dir("print_stl");
    let (glb, stl) = (d.join("m.glb"), d.join("m.STL"));
    reze_io::write_glb(&for_print(), &glb).unwrap();
    let m = convert(&glb, &stl, Options::default()).unwrap();
    assert!(m.warnings[0].contains("prints at 2000.0 x 500.0 x 5000.0 mm"), "{:?}", m.warnings);
    assert!(!m.warnings.iter().any(|w| w.contains("not closed")), "{:?}", m.warnings);
    let back = open(&stl);
    check(&back, 24, [2.0, 5.0, 0.5]);
    // outward everywhere, the mirrored part too: the volumes add up
    let volume: f64 = back.meshes[0].prims[0].positions.chunks_exact(3).map(|t| {
        let [a, b, c] = [0, 1, 2].map(|i| glam::DVec3::from(t[i].map(f64::from)));
        a.dot(b.cross(c)) / 6.0
    }).sum();
    assert!((volume - 2.0).abs() < 1e-5, "{volume}");
}

#[test]
fn threemf_keeps_parts_and_colors() {
    let d = dir("print_3mf");
    let (glb, out, again) = (d.join("m.glb"), d.join("m.3mf"), d.join("n.3mf"));
    reze_io::write_glb(&for_print(), &glb).unwrap();
    let m = convert(&glb, &out, Options::default()).unwrap();
    assert!(!m.warnings.iter().any(|w| w.contains("not closed")), "{:?}", m.warnings);
    convert(&glb, &again, Options::default()).unwrap();
    assert_eq!(fs::read(&out).unwrap(), fs::read(&again).unwrap());
    assert!(unzip(&out, "_rels/.rels").contains("/3D/3dmodel.model"));
    assert!(unzip(&out, "[Content_Types].xml").contains("3dmanufacturing-3dmodel+xml"));
    let x = unzip(&out, "3D/3dmodel.model");
    assert!(x.contains(r#"unit="millimeter""#));
    assert!(x.contains(r##"<base name="red" displaycolor="#FF0000FF"/>"##) && x.contains(r##"displaycolor="#7F7F7FFF"##), "{x}");
    assert!(x.contains(r#"name="Base &lt;1&gt;" pid="1" pindex="0""#) && x.contains(r#"name="Arm" pid="1" pindex="1""#), "{x}");
    // corners shared again, the two gray faces of the red box named
    assert_eq!((x.matches("<vertex ").count(), x.matches("<triangle ").count(), x.matches(r#"pid="1" p1="1""#).count()), (16, 24, 2));
    assert_eq!((x.matches("<component ").count(), x.matches("<item ").count()), (2, 1));
    assert!(x.contains(r#"transform="1 0 0 0 1 0 0 0 1 1000 500 0"/>"#), "{x}");
}

#[test]
fn print_checks_both_directions_even_when_extra_faces_balance() {
    let d = dir("print_edge_incidence");
    let glb = d.join("part.glb");
    // Two tetrahedra touch along 0--1. Each contributes one face in each
    // direction. Exercise the mirrored Arm next to a valid two-paint Base.
    let a: [u32; 12] = [0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3];
    let b = [0, 4, 1, 0, 1, 5, 0, 5, 4, 1, 4, 5];
    let mut flipped = a;
    flipped.swap(0, 1);
    for (faces, expected) in [
        (a.to_vec(), None),
        ([a, b].concat(), Some("Arm (1 edge)")),
        (a.repeat(2), Some("Arm (6 edges)")),
        (a.repeat(257), Some("Arm (6 edges)")),
        (flipped.to_vec(), Some("Arm (3 edges)")),
    ] {
        let mut m = for_print();
        let arm = &mut m.meshes[2].prims[0];
        arm.positions = vec![
            [0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.], [0., -1., 0.], [0., 0., -1.],
        ];
        arm.indices = faces;
        reze_io::write_glb(&m, &glb).unwrap();
        for ext in ["stl", "3mf"] {
            let output = d.join(format!("part.{ext}"));
            let result = convert(&glb, &output, Options::default()).unwrap();
            let note = result.warnings.iter().find(|w| w.contains("not closed"));
            if let Some(name) = expected {
                let message = note.unwrap_or_else(|| panic!("{ext} missing warning for {name}"));
                assert!(message.contains(name) && !message.contains("Base"), "{ext}: {message}");
            } else {
                assert!(note.is_none(), "{ext}: {note:?}");
            }
        }
    }
}

#[test]
fn print_files_say_what_is_open_or_missing() {
    let d = dir("print_open");
    let mut m = for_print();
    m.meshes[2].prims[0].indices.truncate(33);
    let glb = d.join("m.glb");
    reze_io::write_glb(&m, &glb).unwrap();
    let told = convert(&glb, &d.join("m.3mf"), Options::default()).unwrap().warnings;
    assert!(told.iter().any(|w| w.contains("not closed") && w.contains("Arm (3 edges)")), "{told:?}");
    let obj = d.join("m.obj");
    convert(&glb, &obj, Options::default()).unwrap();
    let text = std::fs::read_to_string(&obj).unwrap();
    let faces: usize = m.meshes.iter().flat_map(|mesh| &mesh.prims).map(|p| p.indices.len() / 3).sum();
    assert_eq!(text.lines().filter(|line| line.starts_with("f ")).count(), faces);
    for name in ["m.ply", "m.step", "m"] {
        let e = convert(&glb, &d.join(name), Options::default()).unwrap_err();
        assert!(e.contains(".obj, .stl or .3mf") && !d.join(name).exists(), "{e}");
    }
}

#[test]
fn printing_a_drilled_plate_preserves_facet_locations_and_volume() {
    use glam::DVec3;
    use std::f64::consts::TAU;

    let d = dir("plate_precision");
    let recipe = r#"
let holes = for i in 0..4: for j in 0..3: cylinder(4mm, 12mm, 64) |> move(i*30mm - 45mm, -2mm, j*25mm - 25mm)
show (box(120mm, 8mm, 80mm) |> move(y: 4mm)) - holes
"#;
    script(&d, recipe);
    let stl = d.join("plate.stl");
    let printed = convert(&d.join("engine.glb"), &stl, Options::default()).unwrap();
    assert!(
        !printed.warnings.iter().any(|w| w.contains("not closed")),
        "{:?}",
        printed.warnings
    );

    // Read the delivered binary32 millimetres directly. Loading the STL back
    // into a metre-based f32 mesh would add a second rounding step.
    let data = fs::read(stl).unwrap();
    let count = u32::from_le_bytes(data[80..84].try_into().unwrap()) as usize;
    assert_eq!(data.len(), 84 + count * 50);
    let mut points = std::collections::HashSet::new();
    let mut edges = std::collections::HashSet::new();
    let point = |p: [u32; 3]| DVec3::from_array(p.map(|b| f64::from(f32::from_bits(b))));
    let mut volume = 0.;
    for face in data[84..].chunks_exact(50) {
        let [u, v, w] = [12, 24, 36].map(|start| {
            let p = [start, start + 4, start + 8].map(|i| f32::from_le_bytes(face[i..i + 4].try_into().unwrap()));
            p.map(|x| (x + 0.).to_bits())
        });
        for (i, j) in [(u, v), (v, w), (w, u)] {
            points.insert(i);
            assert!(i != j && edges.insert((i, j)), "zero or repeated directed edge");
        }
        let [a, b, c] = [u, v, w].map(point);
        volume += a.dot(b.cross(c)) / 6.;
    }

    // Opposite winding at every edge, Euler characteristic of twelve open bores.
    assert!(edges.iter().all(|&(i, j)| edges.contains(&(j, i))));
    assert_eq!(
        points.len() as isize - (edges.len() / 2) as isize + count as isize,
        2 - 2 * 12
    );
    let points: Vec<_> = points.into_iter().map(point).collect();
    for x in [-45., -15., 15., 45.] {
        for y in [-25., 0., 25.] {
            for k in 0..64 {
                let (s, c) = (TAU * k as f64 / 64.).sin_cos();
                for z in [0., 8.] {
                    let expected = DVec3::new(x + 4. * c, y + 4. * s, z);
                    assert!(
                        points.iter().any(|p| p.distance(expected) < 2e-5),
                        "missing corner at {expected}"
                    );
                }
            }
        }
    }
    // Use the exact area of each 64-sided bore.
    let bore = 32. * 4. * 4. * (TAU / 64.).sin();
    let expected = (120. * 80. - 12. * bore) * 8.;
    assert!((volume - expected).abs() < 0.01, "{volume} instead of {expected} mm³");
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn morph_reader_rejects_bad_shapes_before_expansion() {
    let path = dir("bad_shapes").join("shape.gltf");
    let source = json!({
        "asset": {"version":"2.0"},
        "nodes": [{"mesh":0}],
        "meshes": [{"primitives":[{"attributes":{"POSITION":0},"targets":[{"POSITION":1}]}]}],
        "accessors":[
            {"componentType":5126,"type":"VEC3","count":3},
            {"componentType":5126,"type":"VEC3","count":3}
        ]
    });
    let reject = |doc: &Value, message: &str| {
        fs::write(&path, doc.to_string()).unwrap();
        let err = reze_io::load_with_morphs(&path, Options::default(), 1024).unwrap_err();
        assert!(err.contains(message), "{err}");
    };
    let mut doc = source.clone();
    doc["nodes"][0]["extensions"] = json!({"EXT_mesh_gpu_instancing":{"attributes":{"TRANSLATION":0}}});
    reject(&doc, "expand the instances");
    let mut doc = source.clone();
    doc["meshes"][0]["primitives"][0]["targets"][0] = json!({"TANGENT":1});
    reject(&doc, "TANGENT");
    let mut doc = source.clone();
    doc["nodes"][0]["weights"] = json!([0.1,0.2]);
    reject(&doc, "one value per target");
    let mut doc = source.clone();
    doc["accessors"][1]["count"] = json!(4);
    reject(&doc, "3 deltas");
    doc["accessors"][0]["count"] = json!(100000000);
    doc["accessors"][1]["count"] = json!(100000000);
    reject(&doc, "budget");
    let mut doc = source;
    doc["meshes"][0]["primitives"].as_array_mut().unwrap().push(json!({"attributes":{"POSITION":0}}));
    reject(&doc, "inconsistent");
}
