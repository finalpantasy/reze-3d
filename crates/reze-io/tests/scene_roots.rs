//! Static glTF placements are determined by scene roots, even with shared meshes and LODs.

use reze_io::{capture_script_parts, convert, load, load_part, Options, ScriptImportParts};
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

fn fixture(name: &str) -> (PathBuf, Value) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("scene_roots_{name}"));
    fs::create_dir_all(&dir).unwrap();
    let pos = [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    fs::write(dir.join("tri.bin"), pos.into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>()).unwrap();
    let doc = json!({
        "asset":{"version":"2.0"}, "scene":1, "scenes":[{"nodes":[1]}, {"nodes":[0,4]}],
        "buffers":[{"uri":"tri.bin","byteLength":36}],
        "bufferViews":[{"buffer":0,"byteLength":36}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
        "extensionsUsed":["MSFT_lod"],
        "nodes":[
            {"name":"frame","translation":[3,0,0],"children":[2]},
            {"name":"far","translation":[-50,0,0],"mesh":0,"children":[3]},
            {"name":"primary","translation":[1,0,0],"mesh":0,"extensions":{"MSFT_lod":{"ids":[1]}}},
            {"name":"other","translation":[-2,0,0],"mesh":0},
            {"name":"tail","translation":[8,0,0],"mesh":0}
        ]
    });
    (dir, doc)
}

#[test]
fn inactive_placements_stay_out_of_static_import_and_print_but_survive_repacking() {
    let (dir, doc) = fixture("lod");
    let src = dir.join("tri.gltf");
    let packed = dir.join("tri.glb");
    fs::write(&src, doc.to_string()).unwrap();
    convert(&src, &packed, Options::default()).unwrap();
    let bytes = fs::read(&packed).unwrap();
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let raw: Value = serde_json::from_slice(&bytes[20..20 + len]).unwrap();
    for field in ["scene", "scenes", "nodes", "meshes"] {
        assert_eq!(raw[field], doc[field]);
    }
    for file in [&src, &packed] {
        let m = load(file, Options::default()).unwrap();
        assert_eq!(m.nodes.len(), 5);
        assert_eq!(m.nodes[2].parent, Some(0));
        assert_eq!(m.triangles(), 2);
        assert_eq!(m.bounds(), Some(([4.0, 0.0, 0.0], [9.0, 1.0, 0.0])));
        assert_eq!(load_part(file, None, Options::default()).unwrap().indices.len(), 2);
        let ScriptImportParts::Legacy(parts) = capture_script_parts(file, Options::default()).unwrap() else {
            panic!("unexpected strict capture");
        };
        assert_eq!((parts[0].lo[0], parts[0].hi[0]), (4.0, 9.0));
    }
    let stl = dir.join("placed.stl");
    let printed = convert(&packed, &stl, Options::default()).unwrap();
    let bytes = fs::read(&stl).unwrap();
    assert_eq!(u32::from_le_bytes(bytes[80..84].try_into().unwrap()), 2);
    assert!(printed.warnings.iter().any(|w| w.contains("primary (3 edges)") && w.contains("tail (3 edges)")));
}

#[test]
fn use_the_first_scene_or_fall_back_to_all_placements_when_scenes_are_absent() {
    let (dir, mut doc) = fixture("roots");
    let src = dir.join("tri.gltf");
    let read = |j: &Value| {
        fs::write(&src, j.to_string()).unwrap();
        load(&src, Options::default())
    };
    doc.as_object_mut().unwrap().remove("scene");
    // The alternative node is explicitly placed in the first scene.
    assert_eq!(read(&doc).unwrap().bounds(), Some(([-52.0, 0.0, 0.0], [-49.0, 1.0, 0.0])));
    doc["scenes"][0]["nodes"] = json!([9]);
    assert!(read(&doc).unwrap_err().contains("scene node out of range"));
    doc["scenes"][0]["nodes"] = json!([]);
    assert_eq!(read(&doc).unwrap().triangles(), 0);
    doc["nodes"][1]["mesh"] = json!(9);
    assert!(read(&doc).unwrap_err().contains("points at something missing"));
    doc["nodes"][1]["mesh"] = json!(0);
    doc.as_object_mut().unwrap().remove("scenes");
    assert_eq!(read(&doc).unwrap().triangles(), 4);
}

#[test]
fn animated_lod_channels_keep_their_original_mesh_bindings() {
    let (dir, mut doc) = fixture("weights");
    let src = dir.join("animated.gltf");
    let glb = dir.join("animated.glb");
    let mut bin = fs::read(dir.join("tri.bin")).unwrap();
    bin.extend([0.0f32, 1.0].into_iter().flat_map(f32::to_le_bytes));
    fs::write(dir.join("tri.bin"), &bin).unwrap();
    doc["buffers"][0]["byteLength"] = json!(bin.len());
    doc["bufferViews"].as_array_mut().unwrap().push(json!({"buffer":0,"byteOffset":36,"byteLength":8}));
    doc["accessors"].as_array_mut().unwrap().push(json!({
        "bufferView":1,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]
    }));
    doc["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":0}]);
    doc["animations"] = json!([{"samplers":[{"input":1,"output":1}],"channels":[
        {"sampler":0,"target":{"node":2,"path":"weights"}},
        {"sampler":0,"target":{"node":1,"path":"weights"}}
    ]}]);
    fs::write(&src, doc.to_string()).unwrap();
    convert(&src, &glb, Options::default()).unwrap();
    let m = load(&glb, Options::default()).unwrap();
    let targets: Vec<_> = m.clips[0].channels.iter().map(|c| (c.node, c.path, m.nodes[c.node].mesh)).collect();
    assert_eq!(targets, [(2, "weights", Some(0)), (1, "weights", Some(0))]);
}
