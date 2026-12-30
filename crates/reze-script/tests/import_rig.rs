//! Integration tests for rigged & animated `.glb` import through `.rz` scripts.

use glam::{DMat4, DQuat, DVec3};
use reze_protocol::parse_wire_request;
use reze_scene::SceneStore;
use reze_script::{compile_in, compile_shared_in, Share};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);
const TINY_PNG: &[u8] = include_bytes!("../../reze-types/tests/tiny.png");

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "reze-rz-import-rig-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn push_f32s(bin: &mut Vec<u8>, vals: &[f32]) -> (usize, usize) {
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let off = bin.len();
    for v in vals {
        bin.extend_from_slice(&v.to_le_bytes());
    }
    (off, vals.len() * 4)
}

fn push_u16s(bin: &mut Vec<u8>, vals: &[u16]) -> (usize, usize) {
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let off = bin.len();
    for v in vals {
        bin.extend_from_slice(&v.to_le_bytes());
    }
    (off, vals.len() * 2)
}

fn push_bytes(bin: &mut Vec<u8>, data: &[u8]) -> (usize, usize) {
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let off = bin.len();
    bin.extend_from_slice(data);
    (off, data.len())
}

fn write_glb(path: &Path, doc: &Value, bin: &[u8]) {
    let mut j = serde_json::to_vec(doc).unwrap();
    while j.len() % 4 != 0 {
        j.push(b' ');
    }
    let mut b = bin.to_vec();
    while b.len() % 4 != 0 {
        b.push(0);
    }
    let mut out = Vec::with_capacity(28 + j.len() + b.len());
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&((28 + j.len() + b.len()) as u32).to_le_bytes());
    out.extend_from_slice(&(j.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&j);
    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&b);
    fs::write(path, out).unwrap();
}

fn inspect_glb(bytes: &[u8]) -> (Value, &[u8]) {
    assert_eq!(&bytes[..4], b"glTF");
    let json_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let doc: Value = serde_json::from_slice(&bytes[20..20 + json_len]).unwrap();
    let bin_start = 20 + json_len + 8;
    let bin_len = u32::from_le_bytes(bytes[20 + json_len..20 + json_len + 4].try_into().unwrap()) as usize;
    (doc, &bytes[bin_start..bin_start + bin_len])
}

fn accessor_bytes<'a>(doc: &Value, bin: &'a [u8], acc_idx: usize) -> (&'a [u8], usize, u64) {
    let acc = &doc["accessors"][acc_idx];
    let bv = &doc["bufferViews"][acc["bufferView"].as_u64().unwrap() as usize];
    let off = bv["byteOffset"].as_u64().unwrap_or(0) as usize + acc["byteOffset"].as_u64().unwrap_or(0) as usize;
    let len = bv["byteLength"].as_u64().unwrap() as usize - acc["byteOffset"].as_u64().unwrap_or(0) as usize;
    let count = acc["count"].as_u64().unwrap() as usize;
    let comp = acc["componentType"].as_u64().unwrap();
    (&bin[off..off + len], count, comp)
}

fn read_f32_slice(bytes: &[u8], n: usize) -> Vec<f32> {
    (0..n).map(|i| f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())).collect()
}

fn read_u16_vec4(doc: &Value, bin: &[u8], acc_idx: usize) -> Vec<[u16; 4]> {
    let (bytes, count, comp) = accessor_bytes(doc, bin, acc_idx);
    assert_eq!(comp, 5123);
    (0..count)
        .map(|i| std::array::from_fn(|k| u16::from_le_bytes(bytes[i * 8 + k * 2..i * 8 + k * 2 + 2].try_into().unwrap())))
        .collect()
}

fn read_f32_vec4(doc: &Value, bin: &[u8], acc_idx: usize) -> Vec<[f32; 4]> {
    let (bytes, count, comp) = accessor_bytes(doc, bin, acc_idx);
    assert_eq!(comp, 5126);
    let f = read_f32_slice(bytes, count * 4);
    f.chunks_exact(4).map(|c| c.try_into().unwrap()).collect()
}

fn read_f32_mat4(doc: &Value, bin: &[u8], acc_idx: usize) -> Vec<[f32; 16]> {
    let (bytes, count, comp) = accessor_bytes(doc, bin, acc_idx);
    assert_eq!(comp, 5126);
    let f = read_f32_slice(bytes, count * 16);
    f.chunks_exact(16).map(|c| c.try_into().unwrap()).collect()
}

fn read_image_bytes<'a>(doc: &Value, bin: &'a [u8], idx: usize) -> &'a [u8] {
    let bv = &doc["bufferViews"][doc["images"][idx]["bufferView"].as_u64().unwrap() as usize];
    let off = bv["byteOffset"].as_u64().unwrap_or(0) as usize;
    let len = bv["byteLength"].as_u64().unwrap() as usize;
    &bin[off..off + len]
}

fn build_2bone_rig_glb(path: &Path, use_cubicspline: bool) -> (Vec<[f32; 16]>, Vec<[u16; 4]>, Vec<[f32; 4]>) {
    let mut bin = Vec::new();
    let positions: [f32; 12] = [
        -0.1, 0.0, 0.0,
         0.1, 0.0, 0.0,
         0.1, 1.0, 0.0,
        -0.1, 1.0, 0.0,
    ];
    let normals: [f32; 12] = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0];
    let uvs: [f32; 8] = [0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0];
    let joints: Vec<[u16; 4]> = vec![[0, 0, 0, 0], [0, 0, 0, 0], [0, 1, 0, 0], [1, 0, 0, 0]];
    let weights: Vec<[f32; 4]> = vec![
        [1.0, 0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0, 0.0],
        [0.4, 0.6, 0.0, 0.0],
        [1.0, 0.0, 0.0, 0.0],
    ];
    let indices: [u16; 6] = [0, 1, 2, 0, 2, 3];

    // Bone 0 at (0,0,0), Bone 1 child at local (0, 0.5, 0) rotated 0.
    let j0_world = DMat4::from_translation(DVec3::new(0.0, 0.0, 0.0));
    let j1_local = DMat4::from_translation(DVec3::new(0.0, 0.5, 0.0));
    let j1_world = j0_world * j1_local;
    let ibms: Vec<[f32; 16]> = vec![
        j0_world.inverse().to_cols_array().map(|x| x as f32),
        j1_world.inverse().to_cols_array().map(|x| x as f32),
    ];

    let (pos_off, pos_len) = push_f32s(&mut bin, &positions);
    let (nrm_off, nrm_len) = push_f32s(&mut bin, &normals);
    let (uv_off, uv_len) = push_f32s(&mut bin, &uvs);
    let flat_j: Vec<u16> = joints.iter().flat_map(|x| *x).collect();
    let (j_off, j_len) = push_u16s(&mut bin, &flat_j);
    let flat_w: Vec<f32> = weights.iter().flat_map(|x| *x).collect();
    let (w_off, w_len) = push_f32s(&mut bin, &flat_w);
    let (idx_off, idx_len) = push_u16s(&mut bin, &indices);
    let flat_ibm: Vec<f32> = ibms.iter().flat_map(|x| *x).collect();
    let (ibm_off, ibm_len) = push_f32s(&mut bin, &flat_ibm);

    let times = [0.0f32, 0.5, 1.0];
    let q0 = DQuat::IDENTITY;
    let q1 = DQuat::from_rotation_z(0.5);
    let q2 = DQuat::from_rotation_z(0.0);
    let t_vals = [0.0f32, 0.0, 0.0, 0.0, 0.25, 0.0, 0.0, 0.0, 0.0];
    let r_vals = [
        q0.x as f32, q0.y as f32, q0.z as f32, q0.w as f32,
        q1.x as f32, q1.y as f32, q1.z as f32, q1.w as f32,
        q2.x as f32, q2.y as f32, q2.z as f32, q2.w as f32,
    ];
    let s_vals = [1.0f32, 1.0, 1.0, 1.0, 1.2, 1.0, 1.0, 1.0, 1.0];
    let t_cubic = [
        0.0f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0,
        0.0, 0.0, 0.0, 0.0, 0.25, 0.0, 0.0, 0.0, 0.0,
        0.0, -0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
    ];

    let (tm_off, tm_len) = push_f32s(&mut bin, &times);
    let (tv_off, tv_len) = push_f32s(&mut bin, if use_cubicspline { &t_cubic } else { &t_vals });
    let (rv_off, rv_len) = push_f32s(&mut bin, &r_vals);
    let (sv_off, sv_len) = push_f32s(&mut bin, &s_vals);
    let (img_off, img_len) = push_bytes(&mut bin, TINY_PNG);

    let interp_t = if use_cubicspline { "CUBICSPLINE" } else { "LINEAR" };
    let t_count = if use_cubicspline { 9 } else { 3 };

    let doc = json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0, 1]}],
        "nodes": [
            {"name": "ArmatureRoot", "children": [2]},
            {"name": "SkinnedMesh", "mesh": 0, "skin": 0},
            {"name": "RootBone", "translation": [0.0, 0.0, 0.0], "children": [3]},
            {"name": "TipBone", "translation": [0.0, 0.5, 0.0]},
        ],
        "skins": [{
            "name": "HeroRig",
            "joints": [2, 3],
            "inverseBindMatrices": 6,
            "skeleton": 2,
        }],
        "images": [{"bufferView": 11, "mimeType": "image/png"}],
        "textures": [{"source": 0}],
        "materials": [{
            "name": "SkinMat",
            "pbrMetallicRoughness": {
                "baseColorTexture": {"index": 0},
                "metallicFactor": 0.1,
                "roughnessFactor": 0.6,
            }
        }],
        "meshes": [{
            "name": "Ribbon",
            "primitives": [{
                "material": 0,
                "attributes": {
                    "POSITION": 0,
                    "NORMAL": 1,
                    "TEXCOORD_0": 2,
                    "JOINTS_0": 3,
                    "WEIGHTS_0": 4,
                },
                "indices": 5,
            }]
        }],
        "animations": [
            {
                "name": "Wave",
                "samplers": [
                    {"input": 7, "interpolation": interp_t, "output": 8},
                    {"input": 7, "interpolation": "LINEAR", "output": 9},
                    {"input": 7, "interpolation": "STEP", "output": 10},
                ],
                "channels": [
                    {"sampler": 0, "target": {"node": 2, "path": "translation"}},
                    {"sampler": 1, "target": {"node": 3, "path": "rotation"}},
                    {"sampler": 2, "target": {"node": 3, "path": "scale"}},
                ]
            },
            {
                "name": "Idle",
                "samplers": [
                    {"input": 7, "interpolation": "LINEAR", "output": 9},
                ],
                "channels": [
                    {"sampler": 0, "target": {"node": 2, "path": "rotation"}},
                ]
            }
        ],
        "buffers": [{"byteLength": bin.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": pos_off, "byteLength": pos_len},
            {"buffer": 0, "byteOffset": nrm_off, "byteLength": nrm_len},
            {"buffer": 0, "byteOffset": uv_off, "byteLength": uv_len},
            {"buffer": 0, "byteOffset": j_off, "byteLength": j_len},
            {"buffer": 0, "byteOffset": w_off, "byteLength": w_len},
            {"buffer": 0, "byteOffset": idx_off, "byteLength": idx_len},
            {"buffer": 0, "byteOffset": ibm_off, "byteLength": ibm_len},
            {"buffer": 0, "byteOffset": tm_off, "byteLength": tm_len},
            {"buffer": 0, "byteOffset": tv_off, "byteLength": tv_len},
            {"buffer": 0, "byteOffset": rv_off, "byteLength": rv_len},
            {"buffer": 0, "byteOffset": sv_off, "byteLength": sv_len},
            {"buffer": 0, "byteOffset": img_off, "byteLength": img_len},
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2"},
            {"bufferView": 3, "componentType": 5123, "count": 4, "type": "VEC4"},
            {"bufferView": 4, "componentType": 5126, "count": 4, "type": "VEC4"},
            {"bufferView": 5, "componentType": 5123, "count": 6, "type": "SCALAR"},
            {"bufferView": 6, "componentType": 5126, "count": 2, "type": "MAT4"},
            {"bufferView": 7, "componentType": 5126, "count": 3, "type": "SCALAR"},
            {"bufferView": 8, "componentType": 5126, "count": t_count, "type": "VEC3"},
            {"bufferView": 9, "componentType": 5126, "count": 3, "type": "VEC4"},
            {"bufferView": 10, "componentType": 5126, "count": 3, "type": "VEC3"},
        ]
    });
    write_glb(path, &doc, &bin);
    (ibms, joints, weights)
}

fn run_and_export(source: &str, dir: &Path, delete_glb: Option<&Path>) -> (Value, Vec<u8>) {
    let made = compile_in(source, &[], dir).unwrap_or_else(|e| panic!("compile failed: {e}"));
    if let Some(p) = delete_glb {
        fs::remove_file(p).unwrap();
    }
    let mut store = SceneStore::new();
    for cmd in made.commands {
        let req = parse_wire_request(&cmd.to_string()).unwrap_or_else(|e| panic!("parse failed: {e}\n{cmd}"));
        let resp = store.apply_wire(req);
        assert!(resp.ok, "apply failed: {:?}\n{cmd}", resp.message);
    }
    let out = dir.join("out.glb");
    let resp = store.apply_wire(
        parse_wire_request(&json!({"op": "export_glb", "path": out, "deterministic": true, "texture_format": "png"}).to_string()).unwrap(),
    );
    assert!(resp.ok, "export failed: {:?}", resp.message);
    let bytes = fs::read(&out).unwrap();
    let (doc, _) = inspect_glb(&bytes);
    (doc, bytes)
}

#[test]
fn animated_drop_needs_an_explicit_static_import() {
    let t = Temp::new();
    let source = r#"show drop(box(30cm,30cm,30cm) |> move(0,1m,0),nothing(),0.2,"original")"#;
    let (_, bytes) = run_and_export(source, &t.0, None);
    fs::write(t.0.join("box.glb"), bytes).unwrap();

    // Emitting both imported motion and a new physics clip used to duplicate the mesh.
    let source = r#"show drop(import("box.glb"),nothing(),0.2,"fall")"#;
    let err = compile_in(source, &[], &t.0).err().expect("two animations of the same box");
    assert!(err.contains("drop") && err.contains("animation") && err.contains("still()"), "{err}");

    // A final placement keeps the original clip. A static copy can take a new one.
    for (source, clip) in [
        (r#"show drop(import("box.glb"),nothing(),0.2)"#, "original"),
        (r#"show drop(import("box.glb") |> still(),nothing(),0.2,"fall")"#, "fall"),
        (r#"show drop(import("box.glb", rig: false),nothing(),0.2,"fall")"#, "fall"),
        (r#"show drop(box(10cm,10cm,10cm) |> move(0,2m,0),import("box.glb"),0.2,"fall")"#, "fall"),
    ] {
        let (doc, _) = run_and_export(source, &t.0, None);
        assert_eq!(doc["meshes"].as_array().unwrap().len(), 1, "{source}");
        assert_eq!(doc["animations"].as_array().unwrap().len(), 1, "{source}");
        assert_eq!(doc["animations"][0]["name"], clip, "{source}");
    }
}

#[test]
fn drape_must_not_silently_strip_an_imported_skin() {
    let t = Temp::new();
    build_2bone_rig_glb(&t.0.join("hero.glb"), false);
    let source = r#"show import("hero.glb") |> drape(nothing(),0.1)"#;
    let err = compile_in(source, &[], &t.0).err().expect("lost the imported skin");
    assert!(err.contains("drape") && err.contains("imported rig") && err.contains("rig: false"), "{err}");
    let (doc, _) = run_and_export(r#"show import("hero.glb") |> still() |> drape(nothing(),0.1)"#, &t.0, None);
    assert_eq!(doc["meshes"].as_array().unwrap().len(), 1);
    assert!(doc.get("skins").is_none() && doc.get("animations").is_none());
}

fn write_small_influences(path: &Path, second_joint: u16) {
    build_2bone_rig_glb(path, false);
    let bytes = fs::read(path).unwrap();
    let (doc, bin) = inspect_glb(&bytes);
    let mut data = bin.to_vec();
    let j = doc["bufferViews"][3]["byteOffset"].as_u64().unwrap() as usize;
    let w = doc["bufferViews"][4]["byteOffset"].as_u64().unwrap() as usize;
    for (i, small) in [2f32.powi(-20), 1e-6, 2f32.powi(-24)].into_iter().enumerate() {
        data[j + i * 8 + 2..j + i * 8 + 4].copy_from_slice(&second_joint.to_le_bytes());
        data[w + i * 16..w + i * 16 + 4].copy_from_slice(&(1.0 - small).to_le_bytes());
        data[w + i * 16 + 4..w + i * 16 + 8].copy_from_slice(&small.to_le_bytes());
    }
    write_glb(path, &doc, &data);
}

#[test]
fn imported_skin_retains_small_positive_influences() {
    let t = Temp::new();
    write_small_influences(&t.0.join("hero.glb"), 1);
    let (_, bytes) = run_and_export(r#"show import("hero.glb")"#, &t.0, None);
    let (doc, bin) = inspect_glb(&bytes);
    let attrs = &doc["meshes"][0]["primitives"][0]["attributes"];
    let joints = read_u16_vec4(&doc, bin, attrs["JOINTS_0"].as_u64().unwrap() as usize);
    let weights = read_f32_vec4(&doc, bin, attrs["WEIGHTS_0"].as_u64().unwrap() as usize);
    for (i, small) in [2f32.powi(-20), 1e-6, 2f32.powi(-24)].into_iter().enumerate() {
        assert_eq!(joints[i], [0, 1, 0, 0]);
        assert_eq!(weights[i], [1.0 - small, small, 0.0, 0.0]);
    }
}

#[test]
fn even_a_small_positive_influence_must_reference_a_real_joint() {
    let t = Temp::new();
    write_small_influences(&t.0.join("hero.glb"), 17);
    let err = compile_in(r#"show import("hero.glb")"#, &[], &t.0).err().expect("invalid joint");
    assert!(err.contains("joint 17"), "{err}");
}

fn alternate_scene(dir: &Path, lod: bool) {
    let path = dir.join("hero.glb");
    build_2bone_rig_glb(&path, false);
    let bytes = fs::read(&path).unwrap();
    let (mut doc, bin) = inspect_glb(&bytes);
    doc["nodes"].as_array_mut().unwrap().push(json!({
        "name": "Offstage", "mesh": 0, "translation": [80,0,0]
    }));
    if lod {
        doc["extensionsUsed"] = json!(["MSFT_lod"]);
        doc["nodes"][1]["extensions"] = json!({"MSFT_lod":{"ids":[4]}});
    } else {
        doc["scenes"].as_array_mut().unwrap().push(json!({"nodes":[4]}));
    }
    let mut hidden = doc["animations"][1].clone();
    hidden["name"] = json!("OffstageOnly");
    hidden["channels"][0]["target"]["node"] = json!(4);
    doc["animations"].as_array_mut().unwrap().push(hidden);
    write_glb(&path, &doc, bin);
}

#[test]
fn rig_import_only_emits_active_placements_and_motion() {
    for lod in [false, true] {
        let t = Temp::new();
        alternate_scene(&t.0, lod);
        let (doc, _) = run_and_export(r#"show import("hero.glb")"#, &t.0, None);
        let nodes = doc["nodes"].as_array().unwrap();
        assert_eq!(nodes.iter().filter(|n| n.get("mesh").is_some()).count(), 1);
        assert!(nodes.iter().all(|n| !n["name"].as_str().unwrap_or("").contains("Offstage")));
        assert_eq!(doc["skins"][0]["name"], "HeroRig");
        assert_eq!(doc["animations"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn rig_opt_out_and_still_do_not_flatten_inactive_geometry() {
    let t = Temp::new();
    alternate_scene(&t.0, false);
    for script in [r#"show import("hero.glb",rig:false)"#, r#"show import("hero.glb") |> still()"#] {
        let (doc, _) = run_and_export(script, &t.0, None);
        let placed: usize = doc["nodes"].as_array().unwrap().iter().filter_map(|n| n["mesh"].as_u64())
            .map(|mesh| {
                let p = &doc["meshes"][mesh as usize]["primitives"][0];
                doc["accessors"][p["indices"].as_u64().unwrap() as usize]["count"].as_u64().unwrap() as usize / 3
            }).sum();
        assert_eq!(placed, 2, "{script}");
    }
}

#[test]
fn import_preserves_skin_and_clips_from_glb() {
    let t = Temp::new();
    let src_path = t.0.join("hero.glb");
    let (src_ibms, src_joints, src_weights) = build_2bone_rig_glb(&src_path, false);

    // Default import preserves rig, textures, skeleton, IBMs, vertex skin weights, and all clips.
    let (_doc, out_bytes) = run_and_export("show import(\"hero.glb\")\n", &t.0, Some(&src_path));
    let (dst, dbin) = inspect_glb(&out_bytes);

    // Texture bytes survive even though source GLB was deleted right after compile.
    assert_eq!(dst["images"].as_array().unwrap().len(), 1);
    assert_eq!(read_image_bytes(&dst, dbin, 0), TINY_PNG);

    // Skeleton joints and hierarchy preserved.
    let skins = dst["skins"].as_array().unwrap();
    assert_eq!(skins.len(), 1);
    let skin = &skins[0];
    assert_eq!(skin["name"], "HeroRig");
    let j_nodes: Vec<usize> = skin["joints"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect();
    assert_eq!(j_nodes.len(), 2);
    assert_eq!(dst["nodes"][j_nodes[0]]["name"], "RootBone");
    assert_eq!(dst["nodes"][j_nodes[1]]["name"], "TipBone");
    assert_eq!(dst["nodes"][j_nodes[0]]["children"], json!([j_nodes[1]]));

    // Inverse bind matrices match identically.
    let dst_ibms = read_f32_mat4(&dst, dbin, skin["inverseBindMatrices"].as_u64().unwrap() as usize);
    assert_eq!(dst_ibms.len(), src_ibms.len());
    for (a, b) in src_ibms.iter().zip(&dst_ibms) {
        for k in 0..16 {
            assert!((a[k] - b[k]).abs() < 1e-5, "IBM mismatch at {k}: {} vs {}", a[k], b[k]);
        }
    }

    // Skinned mesh JOINTS_0 and WEIGHTS_0 match vertex-for-vertex.
    let prim = &dst["meshes"][0]["primitives"][0];
    let dst_joints = read_u16_vec4(&dst, dbin, prim["attributes"]["JOINTS_0"].as_u64().unwrap() as usize);
    let dst_weights = read_f32_vec4(&dst, dbin, prim["attributes"]["WEIGHTS_0"].as_u64().unwrap() as usize);
    assert_eq!(dst_joints, src_joints);
    assert_eq!(dst_weights.len(), src_weights.len());
    for (a, b) in src_weights.iter().zip(&dst_weights) {
        for k in 0..4 {
            assert!((a[k] - b[k]).abs() < 1e-5, "weight mismatch at {k}: {} vs {}", a[k], b[k]);
        }
    }

    // Node hierarchy keeps ArmatureRoot and SkinnedMesh bound to skin 0.
    let skinned_node = dst["nodes"].as_array().unwrap().iter().find(|n| n["name"] == "SkinnedMesh").unwrap();
    assert_eq!(skinned_node["skin"], 0);
    assert!(dst["nodes"].as_array().unwrap().iter().any(|n| n["name"] == "ArmatureRoot"));

    // Both clips and all keyframes (times, values, interpolation) survive.
    let anims = dst["animations"].as_array().unwrap();
    assert_eq!(anims.len(), 2);
    let wave = anims.iter().find(|a| a["name"] == "Wave").unwrap();
    assert_eq!(wave["channels"].as_array().unwrap().len(), 3);
    for (idx, (want_node, want_path, want_interp)) in [
        (j_nodes[0], "translation", "LINEAR"),
        (j_nodes[1], "rotation", "LINEAR"),
        (j_nodes[1], "scale", "STEP"),
    ]
    .iter()
    .enumerate()
    {
        let ch = wave["channels"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["target"]["node"] == *want_node && c["target"]["path"] == *want_path)
            .unwrap_or_else(|| panic!("missing channel {idx} ({want_path})"));
        let sampler = &wave["samplers"][ch["sampler"].as_u64().unwrap() as usize];
        assert_eq!(sampler["interpolation"], *want_interp);
        let (t_bytes, t_count, _) = accessor_bytes(&dst, dbin, sampler["input"].as_u64().unwrap() as usize);
        assert_eq!(t_count, 3);
        let ts = read_f32_slice(t_bytes, 3);
        assert!((ts[0] - 0.0).abs() < 1e-5 && (ts[1] - 0.5).abs() < 1e-5 && (ts[2] - 1.0).abs() < 1e-5);
        let (v_bytes, v_count, _) = accessor_bytes(&dst, dbin, sampler["output"].as_u64().unwrap() as usize);
        assert_eq!(v_count, 3);
        let width = if *want_path == "rotation" { 4 } else { 3 };
        let vs = read_f32_slice(v_bytes, 3 * width);
        if *want_path == "translation" {
            assert!((vs[4] - 0.25).abs() < 1e-5, "got {:?}", vs);
        } else if *want_path == "rotation" {
            let q1 = DQuat::from_rotation_z(0.5);
            assert!((vs[6] - q1.z as f32).abs() < 1e-5 && (vs[7] - q1.w as f32).abs() < 1e-5, "got {:?}", vs);
        } else {
            assert!((vs[4] - 1.2).abs() < 1e-5, "got {:?}", vs);
        }
    }
    let idle = anims.iter().find(|a| a["name"] == "Idle").unwrap();
    assert_eq!(idle["channels"].as_array().unwrap().len(), 1);
}

#[test]
fn recipe_wrappers_require_explicit_static_import() {
    let t = Temp::new();
    build_2bone_rig_glb(&t.0.join("hero.glb"), false);
    for (operation, source) in [
        ("smooth", r#"show import("hero.glb") |> smooth(0.25, 1)"#),
        ("decimate", r#"show (box(1m, 1m, 1m) + import("hero.glb", rig: true)) |> decimate(0.5)"#),
        ("slice", r#"show import("hero.glb") |> move(1m, 0m, 0m) |> slice("+y", 50cm)"#),
        ("bevel", r#"show import("hero.glb") |> bevel(1mm)"#),
        ("texture", r#"show import("hero.glb") |> texture("checker", 10cm)"#),
        ("shell", r#"show import("hero.glb") |> shell(5mm)"#),
        ("cut", r#"show import("hero.glb") - box(1m, 1m, 1m)"#),
        ("lean", "warp lean() = [x + y*0.2, y, z]\nshow import(\"hero.glb\") |> lean()"),
    ] {
        let err = compile_in(source, &[], &t.0).err().expect("silently dropped an imported rig");
        assert!(err.contains(operation) && err.contains("imported rig"), "{source}: {err}");
        assert!(err.contains("still()") && err.contains("rig: false"), "{source}: {err}");
    }

    // Both explicit choices run the actual modifier on the static mesh.
    for source in [
        r#"show import("hero.glb") |> still() |> smooth(0.25, 1)"#,
        r#"show import("hero.glb", rig: false) |> smooth(0.25, 1)"#,
    ] {
        let (doc, bytes) = run_and_export(source, &t.0, None);
        assert!(doc.get("skins").is_none() && doc.get("animations").is_none());
        let (_, bin) = inspect_glb(&bytes);
        let pos = doc["meshes"][0]["primitives"][0]["attributes"]["POSITION"].as_u64().unwrap();
        let (data, count, _) = accessor_bytes(&doc, bin, pos as usize);
        assert_eq!(count, 4);
        let points = read_f32_slice(data, count * 3);
        assert!(points.chunks_exact(3).all(|p| p[1] > 0.1 && p[1] < 0.9), "{points:?}");
    }
}

#[test]
fn node_animation_needs_the_same_opt_out_but_a_static_glb_does_not() {
    let t = Temp::new();
    let path = t.0.join("hero.glb");
    build_2bone_rig_glb(&path, false);
    let bytes = fs::read(path).unwrap();
    let (mut doc, bin) = inspect_glb(&bytes);
    doc.as_object_mut().unwrap().remove("skins");
    doc["nodes"][1].as_object_mut().unwrap().remove("skin");
    let attrs = doc["meshes"][0]["primitives"][0]["attributes"].as_object_mut().unwrap();
    attrs.remove("JOINTS_0");
    attrs.remove("WEIGHTS_0");
    for clip in doc["animations"].as_array_mut().unwrap() {
        for channel in clip["channels"].as_array_mut().unwrap() {
            channel["target"]["node"] = json!(1);
        }
    }
    write_glb(&t.0.join("moving.glb"), &doc, bin);
    let moving = compile_in(r#"show import("moving.glb")"#, &[], &t.0).unwrap();
    assert!(!moving.commands.iter().any(|c| c["op"] == "create_skeleton"));
    assert_eq!(moving.commands.iter().filter(|c| c["op"] == "create_clip").count(), 2);

    doc.as_object_mut().unwrap().remove("animations");
    write_glb(&t.0.join("static.glb"), &doc, bin);
    for edit in ["smooth(0.25, 1)", "faces(all())"] {
        let source = format!(r#"show import("moving.glb") |> {edit}"#);
        let err = compile_in(&source, &[], &t.0).err().expect("lost node animation");
        assert!(err.contains("animation") && err.contains("still()"), "{err}");
        let source = format!(r#"show import("static.glb") |> {edit}"#);
        compile_in(&source, &[], &t.0).unwrap();
    }
}

#[test]
fn placement_paint_and_no_op_wrappers_keep_the_imported_rig() {
    let t = Temp::new();
    build_2bone_rig_glb(&t.0.join("hero.glb"), false);
    let source = r##"
let hero = import("hero.glb") |> move(2m, 0m, 0m) |> paint("#883322") |> bevel(0m)
show hero - box(1m, 1m, 1m)
"##;
    let (doc, _) = run_and_export(source, &t.0, None);
    assert_eq!(doc["skins"].as_array().unwrap().len(), 1);
    assert_eq!(doc["animations"].as_array().unwrap().len(), 2);
    let attrs = &doc["meshes"][0]["primitives"][0]["attributes"];
    assert!(attrs["JOINTS_0"].is_number() && attrs["WEIGHTS_0"].is_number());
}

#[test]
fn import_rig_options_move_still_and_cubicspline() {
    let t = Temp::new();
    let src_path = t.0.join("hero.glb");
    build_2bone_rig_glb(&src_path, true);

    // Explicit `rig: true` + CUBICSPLINE bakes smooth interior keyframes cleanly.
    let (_doc, bytes) = run_and_export("show import(\"hero.glb\", rig: true)\n", &t.0, None);
    let (dst, dbin) = inspect_glb(&bytes);
    assert_eq!(dst["skins"].as_array().unwrap().len(), 1);
    let wave = dst["animations"].as_array().unwrap().iter().find(|a| a["name"] == "Wave").unwrap();
    let tr_ch = wave["channels"].as_array().unwrap().iter().find(|c| c["target"]["path"] == "translation").unwrap();
    let sampler = &wave["samplers"][tr_ch["sampler"].as_u64().unwrap() as usize];
    assert_eq!(sampler["interpolation"], "LINEAR");
    let (_, t_count, _) = accessor_bytes(&dst, dbin, sampler["input"].as_u64().unwrap() as usize);
    assert!(t_count > 3, "expected sampled cubicspline keyframes, got {t_count}");

    // `rig: false` drops skins and clips while keeping static geometry and texture.
    let (static_doc, _) = run_and_export("show import(\"hero.glb\", rig: false)\n", &t.0, None);
    assert!(static_doc.get("skins").is_none());
    assert!(static_doc.get("animations").is_none());
    assert_eq!(static_doc["images"].as_array().unwrap().len(), 1);

    // `still()` drops skins and clips while keeping static geometry.
    let (still_doc, _) = run_and_export("show import(\"hero.glb\") |> still()\n", &t.0, None);
    assert!(still_doc.get("skins").is_none());
    assert!(still_doc.get("animations").is_none());

    // Moving a rigged import shifts root joint and skinned mesh vertices together.
    let (_m_doc, m_bytes) = run_and_export("show import(\"hero.glb\") |> move(2m, 0m, 0m)\n", &t.0, None);
    let (mdst, mbin) = inspect_glb(&m_bytes);
    let j0 = mdst["skins"][0]["joints"][0].as_u64().unwrap() as usize;
    assert!((mdst["nodes"][j0]["translation"][0].as_f64().unwrap() - 2.0).abs() < 1e-5);
    let m_ibms = read_f32_mat4(&mdst, mbin, mdst["skins"][0]["inverseBindMatrices"].as_u64().unwrap() as usize);
    assert!((m_ibms[0][12] - (-2.0)).abs() < 1e-5);
    let (p_bytes, p_count, _) = accessor_bytes(&mdst, mbin, mdst["meshes"][0]["primitives"][0]["attributes"]["POSITION"].as_u64().unwrap() as usize);
    assert_eq!(p_count, 4);
    let pos = read_f32_slice(p_bytes, 12);
    assert!((pos[0] - 1.9).abs() < 1e-5);

    // Compile-only check that Share::On also preserves the rig cleanly.
    let shared = compile_shared_in("show import(\"hero.glb\")\n", &[], &t.0, Share::All, false).unwrap();
    assert!(shared.commands.iter().any(|c| c["op"] == "create_skeleton"));
    assert!(shared.commands.iter().any(|c| c["op"] == "bind_skin"));
    assert!(shared.commands.iter().any(|c| c["op"] == "create_clip"));
}

#[test]
fn local_edits_require_explicit_static_import() {
    let t = Temp::new();
    build_2bone_rig_glb(&t.0.join("hero.glb"), false);

    for source in [
        r#"show import("hero.glb") |> faces(all()) |> mark("body")"#,
        r#"show import("hero.glb", rig: true) |> move(2m, 0m, 0m) |> repair()"#,
        r#"show (box(1m, 1m, 1m) + import("hero.glb")) |> edges(all())"#,
    ] {
        let err = compile_in(source, &[], &t.0).err().expect("local edit silently dropped a rig");
        assert!(err.contains("imported rig") && err.contains("still()") && err.contains("rig: false"), "{err}");
    }

    for source in [
        r#"show import("hero.glb") |> still() |> faces(all()) |> mark("body")"#,
        r#"show import("hero.glb", rig: false) |> faces(all()) |> mark("body")"#,
    ] {
        let (doc, _) = run_and_export(source, &t.0, None);
        assert!(doc["meshes"][0]["primitives"][0]["attributes"]["POSITION"].is_number());
        assert!(doc.get("skins").is_none());
        assert!(doc.get("animations").is_none());
    }
}

#[test]
fn end_to_end_weight_edits_execute_in_rig_handler_and_export_glb() {
    let t = Temp::new();
    let base_src = r#"
show cylinder(15cm, 1.0m, 24)
  |> move(0m, 0.5m, 0m)

skeleton rig on body {
  bone spine = [0cm, 10cm, 0cm] [0cm, 90cm, 0cm]
  both bone arm on spine = [4cm, 60cm, 0cm] [14cm, 60cm, 0cm]
}
"#;
    let edited_src = r#"
show cylinder(15cm, 1.0m, 24)
  |> move(0m, 0.5m, 0m)
  |> weight_paint("arm_l", 0.9, in_ball(0.15m, 0.6m, 0m, 0.25m), mode: "set", falloff: 5cm)
  |> weight_smooth(2, 0.5)
  |> weight_limit(4, 0.01)
  |> weight_mirror()

skeleton rig on body {
  bone spine = [0cm, 10cm, 0cm] [0cm, 90cm, 0cm]
  both bone arm on spine = [4cm, 60cm, 0cm] [14cm, 60cm, 0cm]
}
"#;
    let (_base_doc, base_bytes) = run_and_export(base_src, &t.0, None);
    let (_ed_doc, ed_bytes) = run_and_export(edited_src, &t.0, None);
    let (bdoc, bbin) = inspect_glb(&base_bytes);
    let (edoc, ebin) = inspect_glb(&ed_bytes);

    let read_skin = |doc: &Value, bin: &[u8]| {
        let attrs = &doc["meshes"][0]["primitives"][0]["attributes"];
        let (p_bytes, v_count, _) = accessor_bytes(doc, bin, attrs["POSITION"].as_u64().unwrap() as usize);
        let (j_bytes, j_count, _) = accessor_bytes(doc, bin, attrs["JOINTS_0"].as_u64().unwrap() as usize);
        let (w_bytes, w_count, _) = accessor_bytes(doc, bin, attrs["WEIGHTS_0"].as_u64().unwrap() as usize);
        assert_eq!(v_count, j_count);
        assert_eq!(v_count, w_count);
        let pos = read_f32_slice(p_bytes, v_count * 3);
        let weights = read_f32_slice(w_bytes, v_count * 4);
        let j_acc = &doc["accessors"][attrs["JOINTS_0"].as_u64().unwrap() as usize];
        let joints: Vec<u16> = match j_acc["componentType"].as_u64().unwrap() {
            5121 => j_bytes.iter().map(|b| *b as u16).collect(),
            5123 => j_bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect(),
            other => panic!("unexpected JOINTS_0 componentType {other}"),
        };
        (v_count, pos, joints, weights)
    };

    let (bn, _bpos, _bj, bw) = read_skin(&bdoc, bbin);
    let (en, epos, ej, ew) = read_skin(&edoc, ebin);
    assert_eq!(bn, en);

    // Confirm weight_edits actually changed the exported vertex weights.
    let mut max_delta = 0.0f32;
    for i in 0..(en * 4) {
        max_delta = max_delta.max((ew[i] - bw[i]).abs());
    }
    assert!(max_delta > 0.05, "expected weight_edits to change weights, max_delta={max_delta}");

    // Confirm every vertex is finite, non-negative, and normalized to sum == 1.0.
    let skin_joints: Vec<String> = edoc["skins"][0]["joints"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| edoc["nodes"][v.as_u64().unwrap() as usize]["name"].as_str().unwrap().to_string())
        .collect();
    let arm_l = skin_joints.iter().position(|n| n == "arm_l").expect("arm_l joint");
    let arm_r = skin_joints.iter().position(|n| n == "arm_r").expect("arm_r joint");
    let dense = |vi: usize| {
        let mut d = vec![0.0f32; skin_joints.len()];
        for k in 0..4 {
            let w = ew[vi * 4 + k];
            assert!(w.is_finite() && w >= -1e-6);
            d[ej[vi * 4 + k] as usize] += w;
        }
        d
    };
    for vi in 0..en {
        let sum: f32 = (0..4).map(|k| ew[vi * 4 + k]).sum();
        assert!((sum - 1.0).abs() < 1e-4, "vertex {vi} weight sum = {sum}");
    }

    // Confirm L/R mirror symmetry < 1e-5 for matched mirrored vertices across x == 0.
    let mut paired = 0usize;
    let mut max_sym_err = 0.0f32;
    for i in 0..en {
        let (x, y, z) = (epos[i * 3], epos[i * 3 + 1], epos[i * 3 + 2]);
        if x <= 0.01 {
            continue;
        }
        if let Some(j) = (0..en).find(|&j| {
            (epos[j * 3] + x).abs() < 1e-4
                && (epos[j * 3 + 1] - y).abs() < 1e-4
                && (epos[j * 3 + 2] - z).abs() < 1e-4
        }) {
            let dl = dense(i);
            let dr = dense(j);
            max_sym_err = max_sym_err.max((dl[arm_l] - dr[arm_r]).abs());
            max_sym_err = max_sym_err.max((dl[arm_r] - dr[arm_l]).abs());
            paired += 1;
        }
    }
    assert!(paired > 0, "expected mirrored vertex pairs on cylinder");
    assert!(max_sym_err < 1e-5, "expected L/R symmetry < 1e-5, got {max_sym_err} over {paired} pairs");
}

#[test]
fn end_to_end_face_shapes_and_blendshape_export_gltf_morphs_and_animation() {
    let t = Temp::new();
    let src_no_refine = r#"
let base = sphere(12cm, 24) |> move(0m, 12cm, 0m)
let wide = base |> scale(1.12, 1.0, 1.0)
show base
  |> face_shape("smile", 1.0)
  |> face_shape("frown")
  |> face_shape("blink")
  |> face_shape("jaw_open")
  |> face_shape("puff")
  |> blendshape("wide", wide)
"#;
    let (doc, bytes) = run_and_export(src_no_refine, &t.0, None);
    let (doc, bin) = (doc, &bytes[..]);
    let (_d, dbin) = inspect_glb(bin);
    // Temp __blendshape_0 mesh must not leak into exported GLB.
    assert_eq!(doc["meshes"].as_array().unwrap().len(), 1);
    let mesh = &doc["meshes"][0];
    let names = mesh["extras"]["targetNames"].as_array().unwrap();
    assert_eq!(
        names,
        &vec![json!("smile"), json!("frown"), json!("blink"), json!("jaw_open"), json!("puff"), json!("wide")]
    );
    let weights = mesh["weights"].as_array().unwrap();
    assert_eq!(weights.len(), 6);
    assert!(weights.iter().all(|w| w.as_f64() == Some(0.0)));
    let targets = mesh["primitives"][0]["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 6);
    for (i, tgt) in targets.iter().enumerate() {
        let p_acc = tgt["POSITION"].as_u64().unwrap() as usize;
        let (p_bytes, p_count, _) = accessor_bytes(&doc, dbin, p_acc);
        let deltas = read_f32_slice(p_bytes, p_count * 3);
        let max_d = deltas.iter().copied().map(f32::abs).fold(0.0f32, f32::max);
        assert!(max_d.is_finite() && max_d > 1e-4, "target {i} ({}) max_d={max_d}", names[i]);
    }

    // Confirm script with skeleton + face_shape + key(smile, ...) also compiles and exports clip weights!
    let src_anim = r#"
let base = sphere(12cm, 24) |> move(0m, 12cm, 0m)
show base |> face_shape("smile", 1.0)
skeleton rig on body {
  bone head = [0cm, 2cm, 0cm] [0cm, 22cm, 0cm]
}
clip expr 1s = key(smile, from: 0, to: 1)
"#;
    let (adoc, original) = run_and_export(src_anim, &t.0, None);
    let source = t.0.join("face.glb");
    fs::write(&source, &original).unwrap();
    let (copy, exported) = run_and_export(r#"show import("face.glb")"#, &t.0, Some(&source));
    assert!(!source.exists());
    let (_, bin) = inspect_glb(&original);
    let (_, copied_bin) = inspect_glb(&exported);
    let before = &adoc["meshes"][0]["primitives"][0];
    let after = &copy["meshes"][0]["primitives"][0];
    assert_eq!(copy["meshes"][0]["extras"]["targetNames"], json!(["smile"]));
    for key in ["POSITION", "NORMAL"] {
        assert_eq!(floats(&adoc, bin, &before["targets"][0][key], 3), floats(&copy, copied_bin, &after["targets"][0][key], 3));
    }
    for key in ["WEIGHTS_0", "JOINTS_0"] {
        let (a, n, kind) = accessor_bytes(&adoc, bin, before["attributes"][key].as_u64().unwrap() as usize);
        let (b, m, kind2) = accessor_bytes(&copy, copied_bin, after["attributes"][key].as_u64().unwrap() as usize);
        let size = match kind { 5121 => 1, 5123 => 2, 5126 => 4, _ => panic!("unexpected skin type") };
        assert_eq!((n, kind), (m, kind2));
        assert_eq!(&a[..4*n*size], &b[..4*n*size]);
    }
    let binds = |doc: &Value, bin: &[u8]| floats(doc, bin, &doc["skins"][0]["inverseBindMatrices"], 16);
    assert_eq!(binds(&adoc, bin), binds(&copy, copied_bin));

    let deltas = floats(&adoc, bin, &before["targets"][0]["POSITION"], 3);
    let axis = (0..deltas.len()).max_by(|&a, &b| deltas[a].abs().total_cmp(&deltas[b].abs())).unwrap();
    assert!(deltas[axis].abs() > 1e-5);
    let sample = |doc: &Value, bin: &[u8], t: f32| {
        let expr = doc["animations"].as_array().unwrap().iter().find(|a| a["name"] == "expr").unwrap();
        let channel = expr["channels"].as_array().unwrap().iter().find(|c| c["target"]["path"] == "weights").unwrap();
        let node = channel["target"]["node"].as_u64().unwrap() as usize;
        assert_eq!(doc["nodes"][node]["mesh"], 0);
        let sampler = &expr["samplers"][channel["sampler"].as_u64().unwrap() as usize];
        let times = floats(doc, bin, &sampler["input"], 1);
        let values = floats(doc, bin, &sampler["output"], 1);
        let i = times.windows(2).position(|w| t <= w[1]).unwrap();
        let f = (t-times[i])/(times[i+1]-times[i]);
        let w = values[i] + f*(values[i+1]-values[i]);
        let prim = &doc["meshes"][0]["primitives"][0];
        floats(doc, bin, &prim["attributes"]["POSITION"], 3)[axis] + w*floats(doc, bin, &prim["targets"][0]["POSITION"], 3)[axis]
    };
    let neutral = floats(&adoc, bin, &before["attributes"]["POSITION"], 3)[axis];
    assert!((sample(&adoc, bin, 0.) - neutral).abs() < 1e-6);
    for t in [0., 0.5, 1.] {
        assert!((sample(&adoc, bin, t)-sample(&copy, copied_bin, t)).abs() < 1e-6);
    }
    // key(smile) is one full cycle. It reaches "to" halfway through,
    // then returns to "from" at the loop boundary.
    let rest = sample(&copy, copied_bin, 0.);
    assert!((sample(&copy, copied_bin, 0.5) - rest - deltas[axis]).abs() < 1e-6);
    assert!((sample(&copy, copied_bin, 1.) - rest).abs() < 1e-6);
}

fn floats(doc: &Value, bin: &[u8], accessor: &Value, width: usize) -> Vec<f32> {
    let (data, count, kind) = accessor_bytes(doc, bin, accessor.as_u64().unwrap() as usize);
    assert_eq!(kind, 5126);
    read_f32_slice(data, count * width)
}

#[test]
fn simulations_check_the_entire_selection_before_building_physics() {
    let t = Temp::new();
    build_2bone_rig_glb(&t.0.join("hero.glb"), false);
    let (_, bytes) = run_and_export(r#"show drop(box(30cm,30cm,30cm),nothing(),0.2,"side")"#, &t.0, None);
    fs::write(t.0.join("moving.glb"), bytes).unwrap();

    // Check the second piece even when the first would fail as a cloth sheet.
    for (op, source) in [
        ("drop", r#"show (box(1m,1m,1m) + import("hero.glb")) |> drop(nothing(), 1, "fall")"#),
        ("drape", r#"show (sphere(10cm) + import("moving.glb")) |> drape(nothing(), 0.1)"#),
    ] {
        let err = compile_in(source, &[], &t.0).err().expect("simulation accepted a moving piece");
        assert!(err.contains(op) && err.contains("animation"), "{err}");
        assert!(err.contains("still()") && err.contains("rig: false"), "{err}");
    }
}

#[test]
fn drape_keeps_the_original_animated_collider_beside_the_static_copy() {
    let t = Temp::new();
    build_2bone_rig_glb(&t.0.join("hero.glb"), false);
    for sheet in [r#"hero |> still()"#, r#"import("hero.glb", rig: false)"#, "cloth(20cm,1m)"] {
        let source = format!(r#"
let hero = import("hero.glb")
show hero + ({sheet} |> move(0,2m,0) |> drape(hero, 0.1))
"#);
        let (doc, _) = run_and_export(&source, &t.0, None);
        assert_eq!(doc["skins"].as_array().unwrap().len(), 1);
        assert_eq!(doc["animations"].as_array().unwrap().len(), 2);
        let meshes = doc["meshes"].as_array().unwrap();
        assert_eq!(meshes.len(), 2);
        let sheet = meshes.iter().find(|m| m["primitives"][0]["attributes"].get("JOINTS_0").is_none()).unwrap();
        let attrs = &sheet["primitives"][0]["attributes"];
        assert!(attrs.get("WEIGHTS_0").is_none());
        let pos = attrs["POSITION"].as_u64().unwrap() as usize;
        assert!(doc["accessors"][pos]["count"].as_u64().unwrap() > 4);
    }
}

/// Two instances with matching key names. Each has two primitives, one sparse
/// delta and one dense delta. Node B overrides the mesh defaults.
fn morph_pair(path: &Path, animated: bool) {
    let mut bin = vec![];
    let mut views = Vec::new();
    let mut view = |(byte_offset, byte_length)| {
        views.push(json!({"buffer":0,"byteOffset":byte_offset,"byteLength":byte_length}));
        views.len()-1
    };
    let positions = view(push_f32s(&mut bin, &[0.,0.,0., 1.,0.,0., 0.,1.,0.]));
    let index = view(push_bytes(&mut bin, &[1]));
    let sparse = view(push_f32s(&mut bin, &[0.,0.,2.]));
    let dense = view(push_f32s(&mut bin, &[0.,1.,0., 0.,0.,0., 0.,0.,0.]));
    let time = view(push_f32s(&mut bin, &[0.,1.]));
    let step = view(push_f32s(&mut bin, &[0.,1.,1.,0.]));
    let cubic = view(push_f32s(&mut bin, &[0.,0., 1.,0., -2.,1., 0.,1., 0.,1., 0.,0.]));
    let movement = view(push_f32s(&mut bin, &[0.,0.,0., 1.,0.,0.]));
    let prim = json!({"attributes":{"POSITION":0},"targets":[{"POSITION":1},{"POSITION":2}]});
    let mut doc = json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,1]}],
        "nodes":[{"mesh":0,"name":"left"},{"mesh":0,"name":"right","weights":[0.75,0.25]}],
        "meshes":[{"primitives":[prim,prim],"weights":[0.25,0.5],"extras":{"targetNames":["smile","blink"]}}],
        "buffers":[{"byteLength":bin.len()}],"bufferViews":views,
        "accessors":[
            {"bufferView":positions,"type":"VEC3","count":3,"componentType":5126,"min":[0,0,0],"max":[1,1,0]},
            {"type":"VEC3","count":3,"componentType":5126,"min":[0,0,0],"max":[0,0,2],
             "sparse":{"count":1,"indices":{"bufferView":index,"componentType":5121},"values":{"bufferView":sparse}}},
            {"bufferView":dense,"type":"VEC3","count":3,"componentType":5126,"min":[0,0,0],"max":[0,1,0]},
            {"bufferView":time,"type":"SCALAR","count":2,"componentType":5126,"min":[0],"max":[1]},
            {"bufferView":step,"type":"SCALAR","count":4,"componentType":5126},
            {"bufferView":cubic,"type":"SCALAR","count":12,"componentType":5126},
            {"bufferView":movement,"type":"VEC3","count":2,"componentType":5126}
        ]
    });
    if animated {
        doc["animations"] = json!([
            {"name":"expressions","samplers":[
                {"input":3,"output":4,"interpolation":"STEP"},
                {"input":3,"output":5,"interpolation":"CUBICSPLINE"}],
             "channels":[{"sampler":0,"target":{"node":0,"path":"weights"}},
                         {"sampler":1,"target":{"node":1,"path":"weights"}}]},
            {"name":"mixed","samplers":[{"input":3,"output":4},{"input":3,"output":6}],
             "channels":[{"sampler":0,"target":{"node":1,"path":"weights"}},
                         {"sampler":1,"target":{"node":0,"path":"translation"}}]}
        ]);
    }
    write_glb(path, &doc, &bin);
}

#[test]
fn weight_samplers_follow_each_instance_and_all_its_primitives() {
    let t = Temp::new();
    let file = t.0.join("pair.glb");
    morph_pair(&file, true);
    let (doc, bytes) = run_and_export(r#"show import("pair.glb")"#, &t.0, Some(&file));
    let (_, bin) = inspect_glb(&bytes);
    assert_eq!(doc["meshes"].as_array().unwrap().len(), 4);
    let clips = doc["animations"].as_array().unwrap();
    assert_eq!(clips.len(), 2);
    for clip in clips {
        let mixed = clip["name"] == "mixed";
        let channels = clip["channels"].as_array().unwrap();
        assert_eq!(channels.len(), if mixed { 3 } else { 4 });
        let mut seen = std::collections::HashSet::new();
        for c in channels {
            let n = &doc["nodes"][c["target"]["node"].as_u64().unwrap() as usize];
            let right = n["name"].as_str().unwrap().starts_with("right");
            if c["target"]["path"] == "translation" {
                assert!(mixed && !right);
                continue;
            }
            assert_eq!(c["target"]["path"], "weights");
            assert!(!mixed || right);
            assert!(seen.insert(n["mesh"].as_u64().unwrap()));
            let m = &doc["meshes"][n["mesh"].as_u64().unwrap() as usize];
            assert_eq!(m["extras"]["targetNames"], json!(["smile","blink"]));
            assert_eq!(m["weights"], json!([0.25,0.5]));
            if right { assert_eq!(n["weights"], json!([0.75,0.25])); } else { assert!(n.get("weights").is_none()); }
            let targets = &m["primitives"][0]["targets"];
            assert_eq!(floats(&doc, bin, &targets[0]["POSITION"], 3), [0.,0.,0.,0.,0.,2.,0.,0.,0.]);
            assert_eq!(floats(&doc, bin, &targets[1]["POSITION"], 3), [0.,1.,0.,0.,0.,0.,0.,0.,0.]);
            let s = &clip["samplers"][c["sampler"].as_u64().unwrap() as usize];
            assert_eq!(floats(&doc, bin, &s["input"], 1), [0.,1.]);
            let values = floats(&doc, bin, &s["output"], 1);
            if right && !mixed {
                assert_eq!(s["interpolation"], "CUBICSPLINE");
                assert_eq!(values, [0.,0., 1.,0., -2.,1., 0.,1., 0.,1., 0.,0.]);
            } else {
                assert_eq!(s["interpolation"], if mixed { "LINEAR" } else { "STEP" });
                assert_eq!(values, [0.,1.,1.,0.]);
            }
        }
        assert_eq!(seen.len(), if mixed { 2 } else { 4 });
    }
}

#[test]
fn static_copy_uses_node_overrides_and_mesh_defaults_even_without_clips() {
    let t = Temp::new();
    let file = t.0.join("pair.glb");
    morph_pair(&file, false);
    let (doc, _) = run_and_export(r#"show import("pair.glb")"#, &t.0, None);
    assert_eq!(doc["meshes"][0]["primitives"][0]["targets"].as_array().unwrap().len(), 2);
    for source in [r#"show import("pair.glb") |> still()"#, r#"show import("pair.glb", rig: false)"#] {
        let (doc, bytes) = run_and_export(source, &t.0, None);
        let (_, bin) = inspect_glb(&bytes);
        let mut vertices = vec![];
        for m in doc["meshes"].as_array().unwrap() {
            let prim = &m["primitives"][0];
            assert!(prim.get("targets").is_none());
            vertices.extend(floats(&doc, bin, &prim["attributes"]["POSITION"], 3));
        }
        for v in [[1.,0.,0.5], [1.,0.,1.5], [0.,0.5,0.], [0.,0.25,0.]] {
            assert!(vertices.chunks_exact(3).any(|p| p == v), "missing {v:?} in {vertices:?}");
        }
    }
}

#[test]
fn skinned_targets_follow_bind_and_placement_scale_without_translation() {
    let t = Temp::new();
    let file = t.0.join("hero.glb");
    build_2bone_rig_glb(&file, false);
    let bytes = fs::read(&file).unwrap();
    let (mut doc, bin) = inspect_glb(&bytes);
    // Rigidly place both bones with a translated, scaled ancestor. The source
    // bind matrices remain unchanged, so this transform acts on the mesh too.
    doc["nodes"][0]["translation"] = json!([1,2,3]);
    doc["nodes"][0]["scale"] = json!([2,2,2]);
    doc["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":0,"NORMAL":1}]);
    doc["meshes"][0]["extras"] = json!({"targetNames":["stretch"]});
    write_glb(&file, &doc, bin);
    let (out, bytes) = run_and_export(r#"show import("hero.glb") |> scale(3) |> move(5m,0m,0m)"#, &t.0, Some(&file));
    let (_, bin) = inspect_glb(&bytes);
    let p = &out["meshes"][0]["primitives"][0];
    let base = floats(&out, bin, &p["attributes"]["POSITION"], 3);
    let delta = floats(&out, bin, &p["targets"][0]["POSITION"], 3);
    assert!((base[0] - 7.4).abs() < 1e-5, "{base:?}");
    assert!((delta[0] + 0.6).abs() < 1e-5, "{delta:?}");
    assert_eq!(&delta[7..9], &[6.,0.]);
    let normal = floats(&out, bin, &p["targets"][0]["NORMAL"], 3);
    assert_eq!(&normal[..3], &[0.,0.,1.]);
}

#[test]
fn imported_samplers_survive_snapshot_and_undo_without_leaking_to_reused_clips() {
    let t = Temp::new();
    morph_pair(&t.0.join("pair.glb"), true);
    let made = compile_in(r#"show import("pair.glb")"#, &[], &t.0).unwrap();
    let mut s = SceneStore::new();
    let send = |s: &mut SceneStore, raw: Value| {
        let result = s.apply_wire(parse_wire_request(&raw.to_string()).unwrap());
        assert!(result.ok, "{:?}", result.message);
    };
    for c in made.commands { send(&mut s, c); }
    let snap = s.state.to_snapshot();
    assert_eq!(snap.imported_weights.len(), 4);
    let raw = serde_json::to_vec(&snap).unwrap();
    let copy = reze_scene::SceneData::from_snapshot(serde_json::from_slice(&raw).unwrap()).unwrap();
    assert_eq!(copy.to_snapshot().imported_weights, snap.imported_weights);
    send(&mut s, json!({"op":"delete_clip","id":"expressions"}));
    send(&mut s, json!({"op":"undo"}));
    assert_eq!(s.state.to_snapshot().imported_weights, snap.imported_weights);
    send(&mut s, json!({"op":"redo"}));
    send(&mut s, json!({"op":"create_clip","id":"expressions","duration_s":1,"tracks":[]}));
    assert!(s.state.to_snapshot().imported_weights.values()
        .all(|b| b.tracks.iter().all(|t| t.clip != "expressions")));
}
