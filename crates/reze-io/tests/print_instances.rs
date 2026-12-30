//! Compare actual print payloads with the equivalent ordinary glTF hierarchy.
use serde_json::{json, Value};
use std::{fs, io::Read, path::Path};

fn write_scene(dir: &Path) -> Value {
    // One triangle, two translations, then two signed normalized rotations.
    let mut data: Vec<u8> = [0f32, 0., 0., 1., 0., 0., 0., 1., 0., 3., 0., 0., 6., 0., 0.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    data.extend([0, 0, 0, 127, 0, 0, 127, 0]);
    fs::write(dir.join("data.bin"), data).unwrap();
    json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
        "buffers":[{"uri":"data.bin","byteLength":68}],
        "bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":24},
                       {"buffer":0,"byteOffset":60,"byteLength":8}],
        "accessors":[
            {"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
            {"bufferView":1,"componentType":5126,"count":2,"type":"VEC3"},
            {"bufferView":2,"componentType":5120,"count":2,"type":"VEC4","normalized":true}
        ],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
        "extensionsUsed":["EXT_mesh_gpu_instancing"],
        "nodes":[
            {"translation":[10,1,2],"children":[1]},
            {"mesh":0,"scale":[-2,1,1],"children":[2],
             "extensions":{"EXT_mesh_gpu_instancing":{"attributes":{"TRANSLATION":1,"ROTATION":2}}}},
            {"mesh":0,"translation":[0,5,0]}
        ]
    })
}

fn geometry(path: &Path) -> Vec<String> {
    let mut zip = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut xml = String::new();
    zip.by_name("3D/3dmodel.model")
        .unwrap()
        .read_to_string(&mut xml)
        .unwrap();
    xml.lines()
        .filter(|l| {
            l.starts_with("<vertex ")
                || l.starts_with("<triangle ")
                || l.starts_with("<component ")
                || l.contains("<build>")
        })
        .map(String::from)
        .collect()
}

#[test]
fn nested_instances_keep_winding_and_ordinary_children_in_both_print_formats() {
    let dir = std::env::temp_dir().join(format!("reze-3mf-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("source.gltf");
    let mut doc = write_scene(&dir);
    let convert = |doc: &Value| {
        fs::write(&input, doc.to_string()).unwrap();
        let stl = dir.join("test.stl");
        let mf = dir.join("test.3mf");
        let m = reze_io::convert(&input, &stl, Default::default()).unwrap();
        assert_eq!(m.triangles(), 3);
        assert_eq!(m.bounds().unwrap(), ([-2., 0., 2.], [10., 7., 2.]));
        reze_io::convert(&input, &mf, Default::default()).unwrap();
        let xml = geometry(&mf);
        assert_eq!(
            xml.iter().filter(|l| l.starts_with("<triangle ")).count(),
            3
        );
        let obj = dir.join("test.obj");
        reze_io::convert(&input, &obj, Default::default()).unwrap();
        let back = reze_io::load(&obj, Default::default()).unwrap();
        assert_eq!(back.triangles(), 3);
        assert_eq!(back.bounds(), m.bounds());
        let geometry: Vec<_> = fs::read_to_string(obj)
            .unwrap()
            .lines()
            .filter(|l| l.starts_with("v ") || l.starts_with("f "))
            .map(String::from)
            .collect();
        (fs::read(stl).unwrap(), xml, geometry)
    };
    let instances = convert(&doc);
    doc.as_object_mut().unwrap().remove("extensionsUsed");
    doc["nodes"][1] = json!({"scale":[-2,1,1],"children":[2,3,4]});
    doc["nodes"].as_array_mut().unwrap().extend([
        json!({"mesh":0,"translation":[3,0,0]}),
        json!({"mesh":0,"translation":[6,0,0],"rotation":[0,0,1,0]}),
    ]);
    assert_eq!(instances, convert(&doc));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn invalid_instances_do_not_touch_the_destination() {
    let dir = std::env::temp_dir().join(format!("reze-invalid-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let input = dir.join("source.gltf");
    let mut doc = write_scene(&dir);
    let reject = |doc: &Value, why: &str| {
        fs::write(&input, doc.to_string()).unwrap();
        for ext in ["stl", "3mf", "fbx", "obj"] {
            let out = dir.join(format!("old.{ext}"));
            fs::write(&out, b"original").unwrap();
            let err = reze_io::convert(&input, &out, Default::default())
                .err()
                .unwrap();
            assert!(err.contains(why), "{err}");
            assert_eq!(fs::read(out).unwrap(), b"original");
        }
    };
    for invalid in [json!("false"), json!(0), Value::Null] {
        let mut malformed = doc.clone();
        malformed["accessors"][1]["normalized"] = invalid;
        reject(&malformed, "invalid TRANSLATION normalized flag");
    }
    doc["accessors"][2]["count"] = json!(1);
    reject(&doc, "counts disagree");
    doc["accessors"][2]["count"] = json!(2);
    doc["accessors"][2]["normalized"] = json!(false);
    reject(&doc, "invalid ROTATION");
    doc["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":0}]);
    reject(&doc, "baked static mesh");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn inspection_and_fbx_match_the_hierarchy_and_keep_one_shared_mesh() {
    let dir = std::env::temp_dir().join(format!("reze-instance-fbx-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut doc = write_scene(&dir);
    let source = dir.join("mirrors.gltf");
    let glb = dir.join("repack.glb");
    let fbx = dir.join("out.fbx");
    let check = |m: &reze_io::Model| {
        assert_eq!(m.triangles(), 3);
        assert_eq!(m.info()["size"], json!([12., 7., 0.]));
        let mut positions = Vec::new();
        let world = m.world();
        for (i, n) in m.nodes.iter().enumerate() {
            let Some(mesh) = n.mesh else { continue };
            for p in &m.meshes[mesh].prims {
                for &index in &p.indices {
                    let v = world[i].transform_point3(glam::DVec3::from_array(p.positions[index as usize].map(f64::from)));
                    positions.push(v.to_array().map(|x| (x * 1e5).round() as i64));
                }
            }
        }
        positions.sort_unstable();
        positions
    };
    fs::write(&source, doc.to_string()).unwrap();
    let model = reze_io::load(&source, Default::default()).unwrap();
    assert_eq!(model.meshes.len(), 1);
    let expected = check(&model);
    let summary = reze_io::convert(&source, &glb, Default::default()).unwrap();
    assert_eq!(check(&summary), expected);
    let repacked = dir.join("same.glb");
    reze_io::convert(&glb, &repacked, Default::default()).unwrap();
    assert_eq!(fs::read(&glb).unwrap(), fs::read(&repacked).unwrap());
    let bytes = fs::read(&glb).unwrap();
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let packed: Value = serde_json::from_slice(&bytes[20..20 + len]).unwrap();
    assert_eq!(packed["nodes"], doc["nodes"]);
    let out = reze_io::convert(&glb, &fbx, Default::default()).unwrap();
    assert!(out.warnings.iter().all(|w| !w.contains("EXT_mesh_gpu_instancing")));
    assert_eq!(check(&reze_io::load(&fbx, Default::default()).unwrap()), expected);
    // An explicit hierarchy is the independent reference for both outputs.
    doc["nodes"][1] = json!({"scale":[-2,1,1],"children":[2,3,4]});
    doc["nodes"].as_array_mut().unwrap().extend([
        json!({"mesh":0,"translation":[3,0,0]}),
        json!({"mesh":0,"translation":[6,0,0],"rotation":[0,0,1,0]}),
    ]);
    fs::write(&source, doc.to_string()).unwrap();
    assert_eq!(check(&reze_io::load(&source, Default::default()).unwrap()), expected);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn repack_retains_custom_instance_data_that_fbx_cannot_represent() {
    let dir = std::env::temp_dir().join(format!("reze-instance-meta-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut doc = write_scene(&dir);
    doc["nodes"][1]["extensions"]["EXT_mesh_gpu_instancing"]["attributes"]["_COLOR"] = json!(1);
    let source = dir.join("color.gltf");
    fs::write(&source, doc.to_string()).unwrap();
    let glb = dir.join("color.glb");
    let fbx = dir.join("out.fbx");
    reze_io::convert(&source, &glb, Default::default()).unwrap();
    let changed = dir.join("changed.glb");
    let options = reze_io::Options { unit: Some(2.), up: Some(reze_io::Up::Z) };
    let model = reze_io::convert(&glb, &changed, options).unwrap();
    let bytes = fs::read(&changed).unwrap();
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let packed: Value = serde_json::from_slice(&bytes[20..20 + len]).unwrap();
    assert_eq!(packed["nodes"][1]["extensions"], doc["nodes"][1]["extensions"]);
    assert_eq!(model.triangles(), 3);
    let reread = reze_io::load(&changed, Default::default()).unwrap();
    assert_eq!(reread.triangles(), 3);
    assert_eq!(model.bounds(), reread.bounds());
    fs::write(&fbx, b"original").unwrap();
    let err = reze_io::convert(&glb, &fbx, Default::default()).unwrap_err();
    assert!(err.contains("_COLOR"), "{err}");
    assert_eq!(fs::read(&fbx).unwrap(), b"original");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn quantized_copies_on_mirrored_carriers_match_plain_positions() {
    let dir = std::env::temp_dir().join(format!("reze-instance-quantized-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("row.gltf");
    let fbx = dir.join("row.fbx");
    for quantized in [false, true] {
        let mut doc = write_scene(&dir);
        let positions: Vec<u8> = if quantized {
            doc["accessors"][0]["componentType"] = json!(5123);
            doc["accessors"][0]["max"] = json!([65535,65535,0]);
            doc["bufferViews"][0]["byteStride"] = json!(8);
            doc["extensionsUsed"].as_array_mut().unwrap().push(json!("KHR_mesh_quantization"));
            [0u16,0,0,0, 65535,0,0,0, 0,65535,0,0].into_iter().flat_map(u16::to_le_bytes).collect()
        } else {
            [0f32,0.,0., 1.,0.,0., 0.,1.,0.].into_iter().flat_map(f32::to_le_bytes).collect()
        };
        let base = positions.len();
        let s = if quantized { 1.0f32 / 65535. } else { 1. };
        let mut data = positions;
        data.extend([0f32,0.,0., 3.,0.,0.].into_iter().flat_map(f32::to_le_bytes));
        data.extend([s; 6].into_iter().flat_map(f32::to_le_bytes));
        fs::write(dir.join("data.bin"), &data).unwrap();
        doc["buffers"][0]["byteLength"] = json!(data.len());
        doc["bufferViews"][0]["byteLength"] = json!(base);
        doc["bufferViews"][1]["byteOffset"] = json!(base);
        doc["bufferViews"][2] = json!({"buffer":0,"byteOffset":base+24,"byteLength":24});
        doc["accessors"][2] = json!({"bufferView":2,"componentType":5126,"count":2,"type":"VEC3"});
        doc["nodes"][0] = json!({"translation":[1,2,3],"children":[1,2]});
        for (index, x, sign) in [(1,0,1), (2,9,-1)] {
            doc["nodes"][index] = json!({"mesh":0,"translation":[x,0,0],"scale":[sign,1,1],
                "extensions":{"EXT_mesh_gpu_instancing":{"attributes":{"TRANSLATION":1,"SCALE":2}}}});
        }
        fs::write(&source, doc.to_string()).unwrap();
        let model = reze_io::convert(&source, &fbx, Default::default()).unwrap();
        for m in [model, reze_io::load(&fbx, Default::default()).unwrap()] {
            assert_eq!(m.triangles(), 4);
            let (lo, hi) = m.bounds().unwrap();
            assert!(glam::DVec3::from_array(lo).abs_diff_eq(glam::dvec3(1., 2., 3.), 1e-5));
            assert!(glam::DVec3::from_array(hi).abs_diff_eq(glam::dvec3(10., 3., 3.), 1e-5));
            let determinants: Vec<_> = m.nodes.iter().zip(m.world())
                .filter_map(|(node, world)| node.mesh.map(|_| world.determinant())).collect();
            assert_eq!(determinants.iter().filter(|&&d| d < 0.).count(), 2);
            assert_eq!(determinants.iter().filter(|&&d| d > 0.).count(), 2);
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn repack_keeps_morph_targets_and_instance_streams_together() {
    let dir = std::env::temp_dir().join(format!("reze-instance-morph-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut doc = write_scene(&dir);
    doc["extensionsRequired"] = doc["extensionsUsed"].clone();
    doc["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":0}]);
    doc["meshes"][0]["weights"] = json!([0.25]);
    doc["nodes"][1]["weights"] = json!([0.5]);
    let source = dir.join("morph.gltf");
    let glb = dir.join("morph.glb");
    let copy = dir.join("identity.glb");
    fs::write(&source, doc.to_string()).unwrap();
    let summary = reze_io::convert(&source, &glb, Default::default()).unwrap();
    assert_eq!(summary.triangles(), 3);
    let bytes = fs::read(&glb).unwrap();
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let packed: Value = serde_json::from_slice(&bytes[20..20 + len]).unwrap();
    for field in ["nodes", "meshes", "accessors", "extensionsRequired"] {
        assert_eq!(packed[field], doc[field], "{field}");
    }
    reze_io::convert(&glb, &copy, Default::default()).unwrap();
    assert_eq!(fs::read(&copy).unwrap(), bytes);
    let err = reze_io::load(&glb, Default::default()).unwrap_err();
    assert!(err.contains("EXT_mesh_gpu_instancing") && err.contains("morph"), "{err}");
    fs::remove_dir_all(dir).unwrap();
}
