//! A real change of units must retain data that the editable Model cannot represent.
use reze_io::{convert, load, Options, Up};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn source(name: &str) -> (PathBuf, Value) {
    let dir = std::env::temp_dir().join(format!("reze-basis-{}-{name}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let data = [
        0.0_f32, 0., 0., 1., 0., 0., 0., 2., 0., // base triangle
        0., 0., 0., 0., 0., 0., 0., 1., 0., // lift
        0., 1., 0., 1., // times, weights
    ];
    fs::write(
        dir.join("mesh.bin"),
        data.into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let doc = json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"name":"take","nodes":[0]}],
        "buffers":[{"uri":"mesh.bin","byteLength":88}],
        "bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":36},
            {"buffer":0,"byteOffset":72,"byteLength":8},{"buffer":0,"byteOffset":80,"byteLength":8}],
        "accessors":[
            {"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,2,0]},
            {"bufferView":1,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[0,1,0]},
            {"bufferView":2,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]},
            {"bufferView":3,"componentType":5126,"count":2,"type":"SCALAR"}],
        "nodes":[{"name":"root","translation":[1,2,3],"children":[1]}, {"mesh":0,"weights":[0.5]}],
        "materials":[{"name":"cloth","extensions":{"KHR_materials_unlit":{}}}],
        "extensionsUsed":["KHR_materials_unlit"],
        "meshes":[{"weights":[0.25],"extras":{"targetNames":["lift"]},
            "primitives":[{"attributes":{"POSITION":0},"targets":[{"POSITION":1}],"material":0}]}],
        "animations":[{"channels":[{"sampler":0,"target":{"node":1,"path":"weights"}}],
            "samplers":[{"input":2,"output":3,"interpolation":"STEP"}]}]
    });
    (dir, doc)
}

fn chunks(path: &Path) -> (Value, Vec<u8>) {
    let glb = fs::read(path).unwrap();
    let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    (
        serde_json::from_slice(&glb[20..20 + len]).unwrap(),
        glb[28 + len..].to_vec(),
    )
}

#[test]
fn changed_units_keep_morph_animation_and_materials_in_gltf_and_glb() {
    let (dir, doc) = source("motion");
    let src = dir.join("motion.gltf");
    let packed = dir.join("motion.glb");
    let out = dir.join("rescaled.glb");
    fs::write(&src, doc.to_string()).unwrap();
    convert(&src, &packed, Options::default()).unwrap();
    let (reference, bin) = chunks(&packed);
    for input in [&src, &packed] {
        for (unit, up, expected) in [
            (2., Up::Y, [2., 4., 6.]),
            (1., Up::Z, [1., 3., -2.]),
            (0.01, Up::Z, [0.01, 0.03, -0.02]),
        ] {
            let info = convert(
                input,
                &out,
                Options {
                    unit: Some(unit),
                    up: Some(up),
                },
            )
            .unwrap();
            let (result, data) = chunks(&out);
            for key in [
                "meshes",
                "materials",
                "extensionsUsed",
                "animations",
                "accessors",
                "bufferViews",
            ] {
                assert_eq!(result[key], reference[key], "{key} changed");
            }
            assert_eq!(data, bin);
            assert_eq!(
                &result["nodes"].as_array().unwrap()[..2],
                doc["nodes"].as_array().unwrap()
            );
            let model = load(&out, Options::default()).unwrap();
            assert_eq!(model.triangles(), 1);
            let world = model.world()[1];
            assert!(world.abs_diff_eq(info.world()[1], 1e-10));
            assert!(world.w_axis.truncate().abs_diff_eq(expected.into(), 1e-10));
            let at_one = world.transform_point3([0., 3., 0.].into());
            let moved = if up == Up::Z {
                [1., 3., -5.]
            } else {
                [1., 5., 3.]
            };
            assert!(at_one.abs_diff_eq(glam::DVec3::from_array(moved) * unit, 1e-10));
        }
    }
}

#[test]
fn shared_scene_roots_are_transformed_once_without_revealing_inactive_nodes() {
    let (dir, mut doc) = source("scenes");
    doc.as_object_mut().unwrap().remove("animations");
    doc["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"mesh":0,"translation":[50,0,0]}));
    doc["scenes"] = json!([{"nodes":[0,2]},{"nodes":[0],"name":"selected"},{"name":"empty"}]);
    doc["scene"] = json!(1);
    let input = dir.join("many.gltf");
    let output = dir.join("many.glb");
    fs::write(&input, doc.to_string()).unwrap();
    convert(
        &input,
        &output,
        Options {
            unit: Some(2.),
            up: None,
        },
    )
    .unwrap();
    let (r, _) = chunks(&output);
    assert_eq!(r["scene"], 1);
    assert_eq!(r["scenes"][2], doc["scenes"][2]);
    assert_eq!(r["scenes"][0]["nodes"][0], r["scenes"][1]["nodes"][0]);
    assert_eq!(r["scenes"][1]["name"], "selected");
    let m = load(&output, Options::default()).unwrap();
    assert_eq!(m.triangles(), 1);
    assert_eq!(m.bounds(), Some(([2., 4., 6.], [4., 8., 6.])));
    assert_eq!(m.world()[2].w_axis.x, 100.);
}

#[test]
fn invalid_scene_root_does_not_overwrite_an_existing_output() {
    let (dir, mut doc) = source("invalid");
    let input = dir.join("bad.gltf");
    let output = dir.join("kept.glb");
    fs::write(&output, b"kept").unwrap();
    for nodes in [json!([99]), json!([1]), json!([0, 0]), json!(false)] {
        doc["scenes"][0]["nodes"] = nodes;
        fs::write(&input, doc.to_string()).unwrap();
        assert!(convert(
            &input,
            &output,
            Options {
                unit: Some(2.),
                up: None
            }
        )
        .is_err());
        assert_eq!(fs::read(&output).unwrap(), b"kept");
    }
}

#[test]
fn loose_mesh_conversion_keeps_geometry_and_reports_the_same_bounds() {
    let (dir, mut doc) = source("unplaced");
    for key in ["animations", "nodes", "scene", "scenes"] {
        doc.as_object_mut().unwrap().remove(key);
    }
    let input = dir.join("unplaced.gltf");
    let output = dir.join("unplaced.glb");
    fs::write(&input, doc.to_string()).unwrap();
    let info = convert(
        &input,
        &output,
        Options {
            unit: Some(2.),
            up: None,
        },
    )
    .unwrap();
    let result = load(&output, Options::default()).unwrap();
    assert_eq!(info.triangles(), 1);
    assert_eq!(result.bounds(), Some(([0., 0., 0.], [2., 4., 0.])));
    assert_eq!(info.bounds(), result.bounds());
}

#[test]
fn invalid_conversion_settings_preserve_destination() {
    let (dir, mut doc) = source("settings");
    let input = dir.join("source.gltf");
    let output = dir.join("kept.glb");
    fs::write(&output, b"kept").unwrap();
    fs::write(&input, doc.to_string()).unwrap();
    for unit in [0., -1., f64::NAN, f64::INFINITY, 1e100, 1e-100] {
        let err = convert(
            &input,
            &output,
            Options {
                unit: Some(unit),
                up: None,
            },
        )
        .err()
        .unwrap();
        assert!(err.contains("unit"), "{err}");
        assert_eq!(fs::read(&output).unwrap(), b"kept");
    }
    doc["scene"] = json!(1);
    fs::write(&input, doc.to_string()).unwrap();
    assert!(convert(
        &input,
        &output,
        Options {
            unit: Some(2.),
            up: None
        }
    )
    .is_err());
    assert_eq!(fs::read(&output).unwrap(), b"kept");
}

#[test]
fn external_buffers_and_images_keep_their_alignment_and_source_indices() {
    let (dir, mut doc) = source("alignment");
    let input = dir.join("multi.gltf");
    let out = dir.join("multi.glb");
    let prefix = [0x42, 0x43, 0x44];
    // A codec the summary skips occupies slot 0. The two external images
    // still have to land in their original slots in the output document.
    let png = b"\x89PNG\r\n\x1a\nA";
    let jpg = b"\xff\xd8\xff\xe0\x00\x01";
    fs::write(dir.join("lead.bin"), prefix).unwrap();
    fs::write(dir.join("paint.png"), png).unwrap();
    fs::write(dir.join("logo.jpg"), jpg).unwrap();
    doc["buffers"].as_array_mut().unwrap().insert(0, json!({"uri":"lead.bin","byteLength":3}));
    for view in doc["bufferViews"].as_array_mut().unwrap() {
        view["buffer"] = json!(1);
    }
    doc["bufferViews"].as_array_mut().unwrap().push(json!({"buffer":0,"byteLength":3}));
    doc["images"] = json!([
        {"bufferView":4,"mimeType":"image/webp"},
        {"uri":"paint.png"},
        {"uri":"logo.jpg"}
    ]);
    fs::write(&input, doc.to_string()).unwrap();
    let model = convert(&input, &out, Options::default()).unwrap();
    assert_eq!(model.images.len(), 2);
    assert_eq!(model.images[0].data, png);
    assert_eq!(model.images[1].data, jpg);
    let (root, bin) = chunks(&out);
    assert_eq!(root["bufferViews"][0]["byteOffset"], 4);
    assert_eq!(root["images"][0], doc["images"][0]);
    assert_eq!(root["images"][1], json!({"bufferView":5,"mimeType":"image/png"}));
    assert_eq!(root["images"][2], json!({"bufferView":6,"mimeType":"image/jpeg"}));
    let mut expected = vec![0x42, 0x43, 0x44, 0];
    expected.extend(fs::read(dir.join("mesh.bin")).unwrap());
    expected.extend(png);
    expected.extend([0; 3]);
    expected.extend(jpg);
    expected.extend([0; 2]);
    assert_eq!(bin, expected);
    let good = fs::read(&out).unwrap();
    fs::write(dir.join("paint.png"), b"invalid").unwrap();
    let bad = convert(&input, &out, Options::default()).unwrap_err();
    assert!(bad.contains("paint.png"), "{bad}");
    assert_eq!(fs::read(&out).unwrap(), good);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn repack_uses_only_the_declared_prefix_of_each_buffer() {
    let (dir, mut doc) = source("buffer-prefix");
    let input = dir.join("source.gltf");
    let out = dir.join("packed.glb");
    fs::write(dir.join("lead file.bin"), b"ABCSECRET").unwrap();
    let mut expected = b"ABC\0".to_vec();
    expected.extend(fs::read(dir.join("mesh.bin")).unwrap());
    doc["buffers"].as_array_mut().unwrap().insert(0, json!({"byteLength":3}));
    for view in doc["bufferViews"].as_array_mut().unwrap() {
        view["buffer"] = json!(1);
    }
    doc["bufferViews"].as_array_mut().unwrap().push(json!({"buffer":0,"byteLength":3}));
    for uri in ["lead%20file.bin", "data:application/octet-stream;base64,QUJDU0VDUkVU"] {
        doc["buffers"][0]["uri"] = json!(uri);
        fs::write(&input, doc.to_string()).unwrap();
        convert(&input, &out, Options::default()).unwrap();
        let (root, bin) = chunks(&out);
        assert_eq!(root["bufferViews"][0]["byteOffset"], 4);
        assert_eq!(bin, expected);
        assert_eq!(load(&out, Options::default()).unwrap().triangles(), 1);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn inconsistent_buffer_lengths_leave_the_destination_untouched() {
    let (dir, mut doc) = source("buffer-length");
    let input = dir.join("source.gltf");
    let out = dir.join("packed.glb");
    fs::write(&out, b"previous").unwrap();
    for size in [json!(24), json!(96), json!(-1), Value::Null] {
        doc["buffers"][0]["byteLength"] = size.clone();
        fs::write(&input, doc.to_string()).unwrap();
        let err = convert(&input, &out, Options::default()).unwrap_err();
        assert!(err.contains("buffer"), "{size}: {err}");
        assert_eq!(fs::read(&out).unwrap(), b"previous");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unused_views_cannot_reach_the_next_buffer_after_repacking() {
    let (dir, mut doc) = source("buffer-boundary");
    let input = dir.join("source.gltf");
    let out = dir.join("packed.glb");
    fs::write(&out, b"previous").unwrap();
    fs::write(dir.join("other.bin"), b"ABCD").unwrap();
    doc["buffers"].as_array_mut().unwrap().push(json!({"uri":"other.bin","byteLength":4}));
    // An extension may use a view even when the ordinary model reader does not.
    doc["bufferViews"].as_array_mut().unwrap().push(json!({"buffer":0,"byteOffset":88,"byteLength":4}));
    fs::write(&input, doc.to_string()).unwrap();
    let err = convert(&input, &out, Options::default()).unwrap_err();
    assert!(err.contains("bufferView"), "{err}");
    assert_eq!(fs::read(&out).unwrap(), b"previous");
    fs::remove_dir_all(dir).unwrap();
}
