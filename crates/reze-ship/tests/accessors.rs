//! Attribute roles are determined after unused accessors have been removed.

use reze_ship::glb::{list, Doc};
use serde_json::json;

fn mixed_streams() -> Doc {
    let mut d = Doc {
        json: json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}]}),
        bin: Vec::new(),
    };
    // The index and animation streams start at 3 and 4, exactly where the
    // two interleaved vertex attributes will end up after compaction.
    for _ in 0..3 {
        d.add_floats(&[0.0], "SCALAR");
    }
    let indices = d.add_indices(&[0, 1, 2]);
    let weights = d.add_accessor(&[0, 255], 5121, "SCALAR", 2);
    let pos = d.add_floats(&[0., 0., 0., 1., 0., 0., 0., 1., 0.], "VEC3");
    let view = d.add_view(&[
        255, 0, 0, 0, 0, 0, 0, 0,
        0, 255, 0, 0, 255, 0, 0, 0,
        0, 0, 255, 0, 0, 255, 0, 0,
    ]);
    d.json["bufferViews"][view]["byteStride"] = json!(8);
    let color = d.push("accessors", json!({"bufferView":view,"componentType":5121,"count":3,"type":"VEC3"}));
    let uv = d.push("accessors", json!({"bufferView":view,"byteOffset":4,"componentType":5121,"count":3,"type":"VEC2"}));
    let time = d.add_floats(&[0., 1.], "SCALAR");
    d.json["accessors"][time]["min"] = json!([0]);
    d.json["accessors"][time]["max"] = json!([1]);
    // These deltas are tightly packed in memory, as returned by reduced_mesh.
    let dc = d.add_accessor(&[0,0, 0,64, 0,0, 0,0, 0,0, 0,64, 0,64, 0,0, 0,0], 5122, "VEC3", 3);
    let duv = d.add_accessor(&[0, 0, 128, 0, 0, 128], 5120, "VEC2", 3);
    let lift = d.add_floats(&[0., 0., 0., 0., 0., 0., 0., 0., 0.5], "VEC3");
    for i in [color, uv, dc, duv, weights] {
        d.json["accessors"][i]["normalized"] = json!(true);
    }
    let prim = json!({
        "attributes":{"POSITION":pos,"COLOR_0":color,"TEXCOORD_0":uv},"indices":indices,
        "targets":[{"POSITION":lift,"COLOR_0":dc,"TEXCOORD_0":duv}]
    });
    d.push("meshes", json!({"primitives":[prim.clone(),prim]}));
    d.push("animations", json!({
        "samplers":[{"input":time,"output":weights}],
        "channels":[{"sampler":0,"target":{"node":0,"path":"weights"}}]
    }));
    d
}

#[test]
fn vertex_stride_uses_the_compacted_accessor_index() {
    let d = mixed_streams();
    let out = Doc::read(&d.write().unwrap()).unwrap();
    let accessors = list(&out.json, "accessors");
    assert_eq!(accessors.len(), 9);
    let prims = list(&out.json["meshes"][0], "primitives");
    assert_eq!(prims.len(), 2);
    for p in prims {
        assert_eq!(p["indices"], 0);
        assert_eq!(p["attributes"], json!({"POSITION":2,"COLOR_0":3,"TEXCOORD_0":4}));
        assert_eq!(p["targets"], json!([{"POSITION":8,"COLOR_0":6,"TEXCOORD_0":7}]));
    }
    assert_eq!(out.json["animations"][0]["samplers"][0], json!({"input":5,"output":1}));
    let strides: [Option<u64>; 9] = [None, None, None, Some(4), Some(4), None, Some(8), Some(4), None];
    for (i, stride) in strides.into_iter().enumerate() {
        let a = &accessors[i];
        let v = &out.json["bufferViews"][a["bufferView"].as_u64().unwrap() as usize];
        assert_eq!(v["byteStride"].as_u64(), stride, "accessor {i}");
        assert_eq!(v["byteOffset"].as_u64().unwrap_or(0) % 4, 0);
        assert!(a.get("byteOffset").is_none());
        assert_eq!(a["normalized"].as_bool().unwrap_or(false), matches!(i, 1 | 3 | 4 | 6 | 7));
        assert_eq!(out.raw(i).unwrap(), d.raw(i + 3).unwrap(), "accessor {i}");
    }
    assert_eq!(out.ints(0).unwrap().0, [0, 1, 2]);
    assert_eq!(out.floats(1).unwrap().0, [0., 1.]);
    assert_eq!(out.floats(3).unwrap().0, [1., 0., 0., 0., 1., 0., 0., 0., 1.]);
    assert_eq!(out.floats(4).unwrap().0, [0., 0., 1., 0., 0., 1.]);
    let again = Doc::read(&out.write().unwrap()).unwrap();
    assert_eq!(again.json, out.json);
    assert_eq!(again.bin, out.bin);
}

#[test]
fn sparse_morph_data_is_still_refused() {
    let mut d = mixed_streams();
    let i = d.add_view(&[0]);
    let v = d.add_view(&[0; 6]);
    let target = d.json["meshes"][0]["primitives"][0]["targets"][0]["COLOR_0"].as_u64().unwrap() as usize;
    d.json["accessors"][target]["sparse"] = json!({
        "count":1,"indices":{"bufferView":i,"componentType":5121},"values":{"bufferView":v}
    });
    assert!(d.write().unwrap_err().contains("sparse accessors"));
}
