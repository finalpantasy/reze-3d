//! Read real codec output and compare ordinary, packed, and repacked data.
use reze_io::{convert, load, ScriptImportParts};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

const EXT: &str = "EXT_meshopt_compression";
const KHR: &str = "KHR_meshopt_compression";

fn dir(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("reze-meshopt-{name}-{}", std::process::id()));
    fs::create_dir_all(&path).unwrap();
    path
}

fn attributes(bytes: &[u8], stride: usize, version: i32) -> Vec<u8> {
    let n = bytes.len() / stride;
    let cap = meshoptimizer::encode_vertex_buffer_bound(n, stride).unwrap();
    let mut out = vec![0; cap];
    let end = meshoptimizer::encode_vertex_buffer_level(&mut out, cap, bytes, n, stride, 2, version).unwrap();
    out.truncate(end);
    out
}

fn packed(
    doc: &mut Value,
    ext: &str,
    bytes: &mut Vec<u8>,
    encoded: &[u8],
    count: usize,
    stride: usize,
    mode: &str,
    filter: &str,
) {
    let from = doc["buffers"][2]["byteLength"].as_u64().unwrap() as usize;
    let len = count * stride;
    let mut view = json!({"buffer":2,"byteOffset":from,"byteLength":len,"extensions":{(ext):{
        "buffer":1,"byteOffset":bytes.len(),"byteLength":encoded.len(),"byteStride":stride,
        "count":count,"mode":mode,"filter":filter
    }}});
    if mode == "ATTRIBUTES" {
        view["byteStride"] = json!(stride);
    }
    doc["bufferViews"].as_array_mut().unwrap().push(view);
    bytes.extend(encoded);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    doc["buffers"][1]["byteLength"] = json!(bytes.len());
    doc["buffers"][2]["byteLength"] = json!(from + len.next_multiple_of(4));
}

/// Place the encoded data after an unrelated UV buffer, so a repack has to
/// relocate the compressed byte range independently of its placeholder.
fn panel(dir: &Path, ext: &str, indices: &[u32; 3]) -> (Value, Vec<u8>) {
    let uv = [[0f32, 0.], [1., 0.], [0., 1.]];
    fs::write(dir.join("uv.bin"), bytemuck::cast_slice(&uv)).unwrap();
    let mut doc = json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
        "nodes":[{"mesh":0}],"extensionsUsed":[ext],"extensionsRequired":[ext],
        "buffers":[{"uri":"uv.bin","byteLength":24},{"uri":"mesh.bin","byteLength":0},{"byteLength":0}],
        "bufferViews":[{"buffer":0,"byteLength":24}],
        "accessors":[
            {"bufferView":0,"componentType":5126,"count":3,"type":"VEC2"},
            {"bufferView":1,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[2,3,0]},
            {"bufferView":1,"byteOffset":12,"componentType":5126,"count":3,"type":"VEC3"},
            {"bufferView":2,"componentType":(if ext==EXT {5123} else {5125}),"count":3,"type":"SCALAR"}],
        "materials":[{"name":"enamel","pbrMetallicRoughness":{"baseColorFactor":[0.5,0.25,0,1]}}],
        "meshes":[{"primitives":[{"material":0,"attributes":{"POSITION":1,"NORMAL":2,"TEXCOORD_0":0,"TEXCOORD_1":0},"indices":3}]}]
    });
    let mut data = Vec::new();
    let vertices = [[0f32, 0., 0., 0., 0., 1.], [2., 0., 0., 0., 0., 1.], [0., 3., 0., 0., 0., 1.]];
    let encoded = attributes(bytemuck::cast_slice(&vertices), 24, i32::from(ext == KHR));
    packed(&mut doc, ext, &mut data, &encoded, 3, 24, "ATTRIBUTES", "NONE");
    let mut idx = vec![0; 128];
    if ext == EXT {
        let end = meshoptimizer::encode_index_sequence(&mut idx, 128, indices, 3).unwrap();
        packed(&mut doc, ext, &mut data, &idx[..end], 3, 2, "INDICES", "NONE");
    } else {
        let end = meshoptimizer::encode_index_buffer(&mut idx, 128, indices, 3).unwrap();
        packed(&mut doc, ext, &mut data, &idx[..end], 3, 4, "TRIANGLES", "NONE");
    }
    (doc, data)
}

fn write(dir: &Path, doc: &Value, bytes: &[u8]) -> PathBuf {
    fs::write(dir.join("mesh.bin"), bytes).unwrap();
    let path = dir.join("input.gltf");
    fs::write(&path, doc.to_string()).unwrap();
    path
}

#[test]
fn interleaved_data_and_both_index_codecs_survive_repacking() {
    for ext in [EXT, KHR] {
        let dir = dir(ext);
        let (doc, data) = panel(&dir, ext, &[0, 1, 2]);
        let source = write(&dir, &doc, &data);
        let out = dir.join("packed.glb");
        let again = dir.join("copy.glb");
        let first = convert(&source, &out, Default::default()).unwrap();
        fs::remove_file(dir.join("mesh.bin")).unwrap();
        fs::remove_file(dir.join("uv.bin")).unwrap();
        let second = convert(&out, &again, Default::default()).unwrap();
        assert_eq!(fs::read(&out).unwrap(), fs::read(&again).unwrap());
        for m in [first, second] {
            assert_eq!(m.bounds().unwrap(), ([0.; 3], [2., 3., 0.]));
            let p = &m.meshes[0].prims[0];
            assert_eq!(p.indices, [0, 1, 2]);
            assert_eq!(p.normals, [[0., 0., 1.]; 3]);
            assert_eq!(p.uvs, [[0., 0.], [1., 0.], [0., 1.]]);
            assert_eq!(p.uvs1, p.uvs);
            assert_eq!(m.materials[p.material.unwrap()].name, "enamel");
        }
        let parts = reze_io::capture_script_parts(&out, Default::default()).unwrap();
        let ScriptImportParts::Captured(parts) = parts else { panic!("lost UV1") };
        assert_eq!(parts[0].mesh.uvs1, parts[0].mesh.uvs);
        assert_eq!(parts[0].mesh.indices.len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn filtered_instance_transforms_are_applied_before_printing() {
    let dir = dir("instances");
    let (mut doc, mut data) = panel(&dir, EXT, &[0, 1, 2]);
    doc["buffers"][2]["extensions"] = json!({(EXT):{"fallback":true}});
    for key in ["extensionsUsed", "extensionsRequired"] {
        doc[key]
            .as_array_mut()
            .unwrap()
            .extend([json!("KHR_mesh_quantization"), json!("EXT_mesh_gpu_instancing")]);
    }
    doc["nodes"][0]["scale"] = json!([0.5, 0.5, 0.5]);
    doc["nodes"][0]["extensions"] =
        json!({"EXT_mesh_gpu_instancing":{"attributes":{"TRANSLATION":4,"ROTATION":5}}});
    let mut t = [0; 24];
    meshoptimizer::encode_filter_exp(
        &mut t,
        2,
        12,
        20,
        &[0., 0., 0., 12., 2., 0.],
        meshoptimizer::EncodeExpMode::Separate,
    )
    .unwrap();
    let mut q = [0; 16];
    meshoptimizer::encode_filter_quat(&mut q, 2, 8, 12, &[0., 0., 0., 1., 0., 0., 1., 0.]).unwrap();
    packed(&mut doc, EXT, &mut data, &attributes(&t, 12, 0), 2, 12, "ATTRIBUTES", "EXPONENTIAL");
    packed(&mut doc, EXT, &mut data, &attributes(&q, 8, 0), 2, 8, "ATTRIBUTES", "QUATERNION");
    doc["accessors"].as_array_mut().unwrap().extend([
        json!({"bufferView":3,"componentType":5126,"count":2,"type":"VEC3"}),
        json!({"bufferView":4,"componentType":5122,"normalized":true,"count":2,"type":"VEC4"}),
    ]);
    let xyz = [[0u16; 4], [4, 0, 0, 0], [0, 6, 0, 0]];
    packed(&mut doc, EXT, &mut data, &attributes(bytemuck::cast_slice(&xyz), 8, 0), 3, 8, "ATTRIBUTES", "NONE");
    doc["accessors"][1] =
        json!({"bufferView":5,"componentType":5123,"count":3,"type":"VEC3","min":[0,0,0],"max":[4,6,0]});
    let input = dir.join("compressed.glb");
    convert(&write(&dir, &doc, &data), &input, Default::default()).unwrap();
    let output = dir.join("scene.stl");
    let m = convert(&input, &output, Default::default()).unwrap();
    assert_eq!(m.triangles(), 2);
    assert_eq!(m.bounds().unwrap(), ([0., -2., 0.], [6., 3., 0.]));
    let printed = load(&output, Default::default()).unwrap();
    assert_eq!(printed.triangles(), 2);
    let bytes = fs::read(&output).unwrap();
    let vertices: Vec<_> = bytes[84..]
        .chunks_exact(50)
        .flat_map(|triangle| triangle[12..48].chunks_exact(4))
        .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
        .collect();
    assert_eq!(
        vertices,
        [0., 0., 0., 2000., 0., 0., 0., 0., 3000., 6000., 0., 1000., 4000., 0., 1000., 6000., 0., -2000.]
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn normals_and_vertex_paint_use_their_declared_filters() {
    let dir = dir("paint");
    let (mut doc, mut data) = panel(&dir, KHR, &[0, 1, 2]);
    for key in ["extensionsUsed", "extensionsRequired"] {
        doc[key].as_array_mut().unwrap().push(json!("KHR_mesh_quantization"));
    }
    let mut n = [0; 12];
    meshoptimizer::encode_filter_oct(&mut n, 3, 4, 8, &[0., 0., 1., 1.].repeat(3)).unwrap();
    let mut c = [0; 12];
    meshoptimizer::encode_filter_color(&mut c, 3, 4, 8, &[1., 0., 0., 1.].repeat(3)).unwrap();
    packed(&mut doc, KHR, &mut data, &attributes(&n, 4, 1), 3, 4, "ATTRIBUTES", "OCTAHEDRAL");
    packed(&mut doc, KHR, &mut data, &attributes(&c, 4, 1), 3, 4, "ATTRIBUTES", "COLOR");
    doc["accessors"][2] =
        json!({"bufferView":3,"componentType":5120,"normalized":true,"count":3,"type":"VEC3"});
    doc["accessors"]
        .as_array_mut()
        .unwrap()
        .push(json!({"bufferView":4,"componentType":5121,"normalized":true,"count":3,"type":"VEC4"}));
    doc["meshes"][0]["primitives"][0]["attributes"]["COLOR_0"] = json!(4);
    let m = load(&write(&dir, &doc, &data), Default::default()).unwrap();
    let p = &m.meshes[0].prims[0];
    assert_eq!(p.normals, [[0., 0., 1.]; 3]);
    assert_eq!(p.colors.len(), 3);
    for &[r, g, b, a] in &p.colors {
        assert!(r > 0.98 && g < 0.02 && b < 0.02 && a > 0.98);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn malformed_streams_and_overflowing_indices_leave_outputs_alone() {
    let dir = dir("bad");
    let (doc, data) = panel(&dir, EXT, &[0, 1, 2]);
    let out = dir.join("safe.glb");
    fs::write(&out, b"original").unwrap();
    let reject = |doc: &Value, data: &[u8]| {
        let src = write(&dir, doc, data);
        let err = convert(&src, &out, Default::default()).unwrap_err();
        assert!(err.contains("meshopt_compression"), "{err}");
        assert_eq!(fs::read(&out).unwrap(), b"original");
    };
    for (key, value) in [
        ("mode", json!("INVALID")),
        ("byteStride", json!(16)),
        ("filter", json!("COLOR")),
        ("filter", json!(0)),
        ("byteOffset", json!(u64::MAX)),
        ("count", json!(u64::MAX)),
        ("buffer", json!(2)),
        ("byteLength", json!(2)),
    ] {
        let mut bad = doc.clone();
        bad["bufferViews"][1]["extensions"][EXT][key] = value;
        reject(&bad, &data);
    }
    let mut bad = doc.clone();
    bad["buffers"][2]["byteLength"] = json!(4);
    reject(&bad, &data);
    let mut bad = doc.clone();
    bad["bufferViews"][2]["extensions"][EXT]["filter"] = json!("EXPONENTIAL");
    reject(&bad, &data);
    let mut bad = doc.clone();
    bad["bufferViews"][1]["extensions"][KHR] = json!({});
    reject(&bad, &data);
    let mut bad = doc.clone();
    bad["bufferViews"][2]["byteStride"] = json!(4);
    reject(&bad, &data);
    let mut bad = doc.clone();
    bad["buffers"][2]["extensions"] = json!({(EXT):{"fallback":"true"}});
    reject(&bad, &data);
    let mut bad = data.clone();
    bad[0] = 0;
    reject(&doc, &bad);
    let (bad, data) = panel(&dir, EXT, &[0, 65537, 2]);
    reject(&bad, &data);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn real_uncompressed_fallback_is_kept_alongside_the_packed_stream() {
    let dir = dir("fallback");
    let (mut doc, data) = panel(&dir, EXT, &[0, 1, 2]);
    doc.as_object_mut().unwrap().remove("extensionsRequired");
    doc["buffers"][2]["uri"] = json!("fallback.bin");
    doc["buffers"][2]["extensions"] = json!({(EXT):{"fallback":true}});
    let mut fallback =
        bytemuck::cast_slice(&[[0f32, 0., 0., 0., 0., 1.], [2., 0., 0., 0., 0., 1.], [0., 3., 0., 0., 0., 1.]])
            .to_vec();
    fallback.extend_from_slice(bytemuck::cast_slice(&[0u16, 1, 2, 0]));
    fs::write(dir.join("fallback.bin"), &fallback).unwrap();
    let input = write(&dir, &doc, &data);
    let repacked = dir.join("both.glb");
    convert(&input, &repacked, Default::default()).unwrap();
    let glb = fs::read(&repacked).unwrap();
    let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let out: Value = serde_json::from_slice(&glb[20..20 + len]).unwrap();
    let bin = &glb[28 + len..];
    let view = &out["bufferViews"][1];
    let packed = &view["extensions"][EXT];
    assert_eq!(view["buffer"], 0);
    assert_eq!(packed["buffer"], 0);
    let i = view["byteOffset"].as_u64().unwrap() as usize;
    let j = packed["byteOffset"].as_u64().unwrap() as usize;
    assert_eq!(&bin[i..i + fallback.len()], fallback);
    assert_eq!(&bin[j..j + data.len()], data);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn compressed_animation_samples_survive_external_repacking() {
    let dir = dir("motion");
    let (mut doc, mut data) = panel(&dir, EXT, &[0, 1, 2]);
    let times = [0f32, 1., 2.];
    let values = [0f32, 0., 0., 0.5, 1., 0., 2., 0., 0.];
    for (i, stream, stride) in [(3, &times[..], 4), (4, &values[..], 12)] {
        let encoded = attributes(bytemuck::cast_slice(stream), stride, 0);
        packed(&mut doc, EXT, &mut data, &encoded, 3, stride, "ATTRIBUTES", "NONE");
        doc["bufferViews"][i].as_object_mut().unwrap().remove("byteStride");
    }
    doc["accessors"].as_array_mut().unwrap().extend([
        json!({"bufferView":3,"componentType":5126,"count":3,"type":"SCALAR","min":[0],"max":[2]}),
        json!({"bufferView":4,"componentType":5126,"count":3,"type":"VEC3"}),
    ]);
    doc["animations"] = json!([{"channels":[{"sampler":0,"target":{"node":0,"path":"translation"}}],
        "samplers":[{"input":4,"output":5}]}]);
    let output = dir.join("animation.glb");
    convert(&write(&dir, &doc, &data), &output, Default::default()).unwrap();
    let m = load(&output, Default::default()).unwrap();
    let c = &m.clips[0].channels[0];
    assert_eq!(c.times, times);
    assert_eq!(c.values, values);
    fs::remove_dir_all(dir).unwrap();
}
