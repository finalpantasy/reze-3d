//! Validate integer streams before passing a component to the binary reader.
use reze_io::{convert, load, Options};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn triangle(name: &str) -> (PathBuf, Value) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("gltf_indices_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut data = vec![0u8; 156];
    let vertices = [0f32, 0., 0., 1., 0., 0., 0., 1., 0.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    data[..36].copy_from_slice(&vertices);
    data[36..39].copy_from_slice(&[0, 1, 2]);
    data[96..99].copy_from_slice(&[0, 1, 2]);
    data[108..144].copy_from_slice(&vertices);
    data[144..].copy_from_slice(&[255, 0, 0, 0].repeat(3));
    fs::write(dir.join("mesh.bin"), data).unwrap();
    let doc = json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0,1]}],
        "nodes":[{"mesh":0,"skin":0},{"children":[2]},{}],
        "skins":[{"joints":[1,2]}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0,"JOINTS_0":2,"WEIGHTS_0":3},"indices":1}]}],
        "buffers":[{"uri":"mesh.bin","byteLength":156}],
        "bufferViews":[
            {"buffer":0,"byteLength":36},
            {"buffer":0,"byteOffset":36,"byteLength":12},
            {"buffer":0,"byteOffset":48,"byteLength":48},
            {"buffer":0,"byteOffset":96,"byteLength":12},
            {"buffer":0,"byteOffset":108,"byteLength":36},
            {"buffer":0,"byteOffset":144,"byteLength":12}
        ],
        "accessors":[
            {"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]},
            {"bufferView":1,"componentType":5121,"type":"SCALAR","count":3},
            {"bufferView":2,"componentType":5121,"type":"VEC4","count":3},
            {"bufferView":5,"componentType":5121,"type":"VEC4","count":3,"normalized":true}
        ]
    });
    (dir, doc)
}

fn reject(dir: &Path, doc: &Value, why: &str) {
    let src = dir.join("triangle.gltf");
    let dst = dir.join("existing.stl");
    fs::write(&src, doc.to_string()).unwrap();
    fs::write(&dst, b"unchanged").unwrap();
    let error = convert(&src, &dst, Options::default()).unwrap_err();
    assert!(error.contains(why), "{error}");
    assert_eq!(fs::read(&dst).unwrap(), b"unchanged");
}

#[test]
fn invalid_triangle_indices_are_errors() {
    let (dir, mut doc) = triangle("faces");
    for component in [5120, 5122, 5126] {
        doc["accessors"][1]["componentType"] = json!(component);
        reject(&dir, &doc, "indices");
    }
    doc["accessors"][1]["componentType"] = json!(5121);
    doc["accessors"][1]["type"] = json!("VEC3");
    reject(&dir, &doc, "indices");
    doc["accessors"][1]["type"] = json!("SCALAR");
    doc["accessors"][1]["normalized"] = json!(true);
    reject(&dir, &doc, "indices");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn invalid_joint_indices_are_errors() {
    let (dir, mut doc) = triangle("joints");
    for component in [5120, 5122, 5125, 5126] {
        doc["accessors"][2]["componentType"] = json!(component);
        reject(&dir, &doc, "JOINTS_0");
    }
    doc["accessors"][2]["componentType"] = json!(5123);
    doc["accessors"][2]["type"] = json!("SCALAR");
    reject(&dir, &doc, "JOINTS_0");
    doc["accessors"][2]["type"] = json!("VEC4");
    doc["accessors"][2]["normalized"] = json!(true);
    reject(&dir, &doc, "JOINTS_0");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sparse_replacements_require_unsigned_ordered_indices() {
    let (dir, mut doc) = triangle("sparse");
    let src = dir.join("triangle.gltf");
    doc["accessors"][0].as_object_mut().unwrap().remove("bufferView");
    doc["accessors"][0]["sparse"] = json!({
        "count":3,"indices":{"bufferView":3,"componentType":5121},"values":{"bufferView":4}
    });
    fs::write(&src, doc.to_string()).unwrap();
    let model = load(&src, Options::default()).unwrap();
    assert_eq!(model.triangles(), 1);
    assert_eq!(model.bounds(), Some(([0.; 3], [1., 1., 0.])));
    for component in [5120, 5122, 5126] {
        doc["accessors"][0]["sparse"]["indices"]["componentType"] = json!(component);
        reject(&dir, &doc, "sparse index type");
    }
    doc["accessors"][0]["sparse"]["indices"]["componentType"] = json!(5121);
    for count in [0, 4] {
        doc["accessors"][0]["sparse"]["count"] = json!(count);
        reject(&dir, &doc, "sparse index type or count");
    }
    doc["accessors"][0]["sparse"]["count"] = json!(3);
    let path = dir.join("mesh.bin");
    let mut bytes = fs::read(&path).unwrap();
    for order in [[0, 0, 2], [0, 2, 1], [0, 1, 3]] {
        bytes[96..99].copy_from_slice(&order);
        fs::write(&path, &bytes).unwrap();
        reject(&dir, &doc, "sparse indices must increase");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unsigned_triangle_and_joint_widths_preserve_indices() {
    let (dir, mut doc) = triangle("valid");
    let src = dir.join("triangle.gltf");
    let path = dir.join("mesh.bin");
    let mut data = fs::read(&path).unwrap();
    for (indices, step) in [(5121, 1), (5123, 2), (5125, 4)] {
        doc["accessors"][1]["componentType"] = json!(indices);
        data[36..48].fill(0);
        data[36 + step] = 1;
        data[36 + 2 * step] = 2;
        for (joints, width) in [(5121, 1), (5123, 2)] {
            doc["accessors"][2]["componentType"] = json!(joints);
            data[48..96].fill(0);
            data[48 + 3 * width] = 1;
            fs::write(&path, &data).unwrap();
            fs::write(&src, doc.to_string()).unwrap();
            let model = load(&src, Options::default()).unwrap();
            let prim = &model.meshes[0].prims[0];
            assert_eq!(prim.indices, [0, 1, 2]);
            assert_eq!(prim.joints[0], [0, 0, 0, 1]);
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
