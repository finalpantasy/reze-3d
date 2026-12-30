//! A malformed animation must be rejected before any converter opens its output.
use reze_io::{convert, load, Options};
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

fn fixture(name: &str) -> (PathBuf, Value, Vec<u8>) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("clip_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut bin: Vec<u8> = [
        0f32, 0., 0., 1., 0., 0., 0., 1., 0., // triangle
        0., 1., // two sample times
    ].into_iter().flat_map(f32::to_le_bytes).collect();
    for _ in 0..2 {
        for q in [[0f32; 4], [0., 0., 0., 1.], [0.; 4]] {
            bin.extend(q.into_iter().flat_map(f32::to_le_bytes));
        }
    }
    let doc = json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
        "nodes":[{"mesh":0}], "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
        "buffers":[{"uri":"data.bin","byteLength":bin.len()}],
        "bufferViews":[{"buffer":0,"byteLength":36}, {"buffer":0,"byteOffset":36,"byteLength":8},
            {"buffer":0,"byteOffset":44,"byteLength":96}],
        "accessors":[
            {"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]},
            {"bufferView":1,"componentType":5126,"type":"SCALAR","count":2,"min":[0],"max":[1]},
            {"bufferView":2,"componentType":5126,"type":"VEC4","count":6}
        ],
        "animations":[{"channels":[{"sampler":0,"target":{"node":0,"path":"rotation"}}],
            "samplers":[{"input":1,"output":2,"interpolation":"CUBICSPLINE"}]}]
    });
    (dir, doc, bin)
}

#[test]
fn target_must_exist_before_adding_the_units_root() {
    let (dir, mut doc, bin) = fixture("range");
    fs::write(dir.join("data.bin"), bin).unwrap();
    let input = dir.join("turn.gltf");
    let dst = dir.join("turn.fbx");
    fs::write(&dst, b"previous").unwrap();
    for bad in [json!(1), json!(-1), json!("0")] {
        doc["animations"][0]["channels"][0]["target"]["node"] = bad;
        fs::write(&input, doc.to_string()).unwrap();
        for unit in [None, Some(0.01)] {
            let err = convert(&input, &dst, Options { unit, ..Default::default() }).err().expect("invalid target");
            assert!(err.contains("animation") && err.contains("node"), "{err}");
            assert_eq!(fs::read(&dst).unwrap(), b"previous");
        }
    }
}

#[test]
fn invalid_curve_layouts_do_not_fabricate_keys() {
    let (dir, original, bin) = fixture("layout");
    fs::write(dir.join("data.bin"), bin).unwrap();
    let path = dir.join("turn.gltf");
    let read = |doc: &Value| {
        fs::write(&path, doc.to_string()).unwrap();
        load(&path, Options::default())
    };
    let valid = read(&original).unwrap();
    assert_eq!(valid.clips[0].channels[0].values.len(), 24);
    for (key, bad) in [
        ("/animations/0/channels/0/sampler", json!(9)),
        ("/animations/0/samplers/0/interpolation", json!("unknown")),
        ("/accessors/1/type", json!("VEC2")),
        ("/accessors/2/type", json!("SCALAR")),
        ("/accessors/2/count", json!(2)),
        ("/accessors/1/componentType", json!(5123)),
    ] {
        let mut doc = original.clone();
        *doc.pointer_mut(key).unwrap() = bad;
        let err = read(&doc).err().unwrap_or_else(|| panic!("accepted {key}"));
        assert!(err.contains("animation"), "{key}: {err}");
    }
    // Normalized integer quaternion outputs are legal.
    let mut doc = original;
    doc["animations"][0]["samplers"][0]["interpolation"] = json!("STEP");
    doc["accessors"][2] = json!({"bufferView":2,"componentType":5120,"normalized":true,"type":"VEC4","count":2});
    let mut bin = fs::read(dir.join("data.bin")).unwrap();
    bin[44..52].copy_from_slice(&[0,0,0,127,0,127,0,0]);
    fs::write(dir.join("data.bin"), bin).unwrap();
    assert_eq!(read(&doc).unwrap().clips[0].channels[0].values, [0., 0., 0., 1., 0., 1., 0., 0.]);
}

#[test]
fn reject_invalid_times_and_nonfinite_output() {
    let (dir, doc, bin) = fixture("times");
    let path = dir.join("turn.gltf");
    fs::write(&path, doc.to_string()).unwrap();
    for (at, value) in [(36, -1f32), (40, 0.), (40, f32::INFINITY), (44, f32::NAN)] {
        let mut bad = bin.clone();
        bad[at..at + 4].copy_from_slice(&value.to_le_bytes());
        fs::write(dir.join("data.bin"), bad).unwrap();
        let msg = load(&path, Options::default()).err().expect("invalid animation");
        assert!(msg.contains("animation"), "{msg}");
    }
}

#[test]
fn cubic_weights_have_three_rows_per_key_in_target_order() {
    let (dir, mut doc, bin) = fixture("weights");
    fs::write(dir.join("data.bin"), bin).unwrap();
    let input = dir.join("animated.gltf");
    doc["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":0},{"POSITION":0}]);
    doc["animations"][0]["channels"][0]["target"]["path"] = json!("weights");
    doc["accessors"][2]["type"] = json!("SCALAR");
    doc["accessors"][2]["count"] = json!(12);
    fs::write(&input, doc.to_string()).unwrap();
    let model = load(&input, Options::default()).unwrap();
    assert_eq!(model.clips[0].channels[0].values.len(), 12);
    doc["accessors"][2]["count"] = json!(6);
    fs::write(&input, doc.to_string()).unwrap();
    let err = load(&input, Options::default()).err().expect("half a cubic weights track");
    assert!(err.contains("animation") && err.contains("weights"), "{err}");
}
