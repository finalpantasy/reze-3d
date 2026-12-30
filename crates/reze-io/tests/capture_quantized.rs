//! A static .rz import must be able to reopen files exported with
//! --quantize and --instancing, including painted and textured geometry.
use reze_io::{capture_script_parts, full_materials, load_part, ScriptImportParts};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

const QUANT: &str = "KHR_mesh_quantization";
const INST: &str = "EXT_mesh_gpu_instancing";

fn panel(name: &str) -> (PathBuf, Value) {
    let dir = std::env::temp_dir().join(format!(
        "reze-capture-quantized-{name}-{}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let mut bytes = Vec::new();
    for (i, (x, y)) in [(0u16, 0u16), (2, 0), (0, 3)].into_iter().enumerate() {
        bytes.extend([x, y, 0, 0].into_iter().flat_map(u16::to_le_bytes));
        bytes.extend([90, 90, 0, 0]); // signed normalized directions need renormalizing
        bytes.extend([90, (-90i8) as u8, 0, (-127i8) as u8]);
        bytes.extend([[129, 0, 0, 0], [127, 0, 0, 0], [0, 127, 0, 0]][i]);
        bytes.extend(
            [[4i16, -3], [5, -3], [4, -2]][i]
                .into_iter()
                .flat_map(i16::to_le_bytes),
        );
        bytes.extend([0, 64, 255, 127]);
    }
    bytes.extend(
        [0f32, 0., 0., 4., 0., 0.]
            .into_iter()
            .flat_map(f32::to_le_bytes),
    );
    fs::write(dir.join("panel.bin"), &bytes).unwrap();
    let doc = json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
        "extensionsUsed":[QUANT,INST],"extensionsRequired":[QUANT,INST],
        "buffers":[{"byteLength":bytes.len(),"uri":"panel.bin"}],
        "bufferViews":[{"buffer":0,"byteLength":84,"byteStride":28},{"buffer":0,"byteOffset":84,"byteLength":24}],
        "accessors":[
            {"bufferView":0,"componentType":5123,"count":3,"type":"VEC3","min":[0,0,0],"max":[2,3,0]},
            {"bufferView":0,"byteOffset":8,"componentType":5120,"normalized":true,"count":3,"type":"VEC3"},
            {"bufferView":0,"byteOffset":12,"componentType":5120,"normalized":true,"count":3,"type":"VEC4"},
            {"bufferView":0,"byteOffset":16,"componentType":5120,"normalized":true,"count":3,"type":"VEC2"},
            {"bufferView":0,"byteOffset":20,"componentType":5122,"count":3,"type":"VEC2"},
            {"bufferView":0,"byteOffset":24,"componentType":5121,"normalized":true,"count":3,"type":"VEC4"},
            {"bufferView":1,"componentType":5126,"count":2,"type":"VEC3"}
        ],
        "materials":[{"name":"paint","pbrMetallicRoughness":{"baseColorFactor":[0.5,0.25,0.125,1]}}],
        "meshes":[{"primitives":[{"material":0,"attributes":{
            "POSITION":0,"NORMAL":1,"TANGENT":2,"TEXCOORD_0":3,"TEXCOORD_1":4,"COLOR_0":5
        }}]}],
        "nodes":[{"mesh":0,"extensions":{(INST):{"attributes":{"TRANSLATION":6}}}}]
    });
    (dir, doc)
}
fn write(dir: &Path, doc: &Value) -> PathBuf {
    let file = dir.join("panel.gltf");
    fs::write(&file, doc.to_string()).unwrap();
    file
}

#[test]
fn a_static_capture_keeps_both_placements_and_their_quantized_streams() {
    let (dir, mut doc) = panel("static");
    let png = include_bytes!("../../reze-types/tests/tiny.png");
    fs::write(dir.join("ink.png"), png).unwrap();
    doc["images"] = json!([{"uri":"ink.png"}]);
    doc["textures"] = json!([{"source":0}]);
    doc["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"] =
        json!({"index":0,"texCoord":1});
    let source = write(&dir, &doc);
    let glb = dir.join("panel.glb");
    reze_io::convert(&source, &glb, Default::default()).unwrap();
    for file in [&source, &glb] {
        let parts = capture_script_parts(file, Default::default()).unwrap();
        let ScriptImportParts::Captured(parts) = parts else {
            panic!("missing immutable capture")
        };
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].look, full_materials(file).unwrap()[0]);
        let imported = parts[0].look.imported.as_ref().unwrap();
        let ink = &imported.textures[&reze_types::ImportedTextureRole::BaseColor];
        assert_eq!(ink.effective_tex_coord(), 1);
        assert_eq!(ink.image.bytes.as_ref(), png);
        let m = &parts[0].mesh;
        m.validate().unwrap();
        assert_eq!(m.indices, [[0, 1, 2], [3, 4, 5]]);
        assert_eq!(m.bounds(), ([0.; 3], [6., 3., 0.]));
        assert_eq!(m.uvs, [[-1., 0.], [1., 0.], [0., 1.]].repeat(2));
        assert_eq!(m.uvs1, [[4., -3.], [5., -3.], [4., -2.]].repeat(2));
        assert_eq!(m.colors, [[0., 64. / 255., 1., 127. / 255.]; 6]);
        assert_eq!(m.tangents.len(), 6);
        for (n, t) in m.normals.iter().zip(&m.tangents) {
            assert!((n[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
            assert_eq!(n[0], n[1]);
            assert!((t[0] - n[0]).abs() < 1e-6 && (t[1] + n[1]).abs() < 1e-6);
            assert_eq!(t[3], -1.);
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn plain_material_import_keeps_the_placed_bounds() {
    let (dir, mut doc) = panel("plain");
    doc["meshes"][0]["primitives"][0]["attributes"]
        .as_object_mut()
        .unwrap()
        .remove("TEXCOORD_1");
    let source = write(&dir, &doc);
    let ScriptImportParts::Legacy(parts) =
        capture_script_parts(&source, Default::default()).unwrap()
    else {
        panic!("unexpected capture")
    };
    assert_eq!(parts.len(), 1);
    assert_eq!((parts[0].lo, parts[0].hi), ([0.; 3], [6., 3., 0.]));
    let m = load_part(&source, Some(0), Default::default()).unwrap();
    m.validate().unwrap();
    assert_eq!(m.indices.len(), 2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn required_geometry_extensions_do_not_bypass_material_or_stream_validation() {
    let (dir, doc) = panel("invalid");
    let reject = |d: &Value, expected: &str| {
        let message = capture_script_parts(&write(&dir, d), Default::default())
            .err()
            .expect("must reject");
        assert!(message.contains(expected), "{message}");
    };
    let mut bad = doc.clone();
    bad["extensionsRequired"]
        .as_array_mut()
        .unwrap()
        .push(json!("KHR_not_supported"));
    reject(&bad, "KHR_not_supported");
    let mut bad = doc.clone();
    bad["extensionsUsed"] = json!([QUANT]);
    reject(&bad, INST);
    let mut bad = doc.clone();
    bad["extensionsUsed"] = json!([INST]);
    bad["extensionsRequired"] = json!([INST]);
    reject(&bad, "POSITION");
    for (index, attr) in [(1, "NORMAL"), (2, "TANGENT")] {
        let mut bad = doc.clone();
        bad["accessors"][index]["normalized"] = json!(false);
        reject(&bad, attr);
        bad["accessors"][index]["normalized"] = json!(true);
        bad["accessors"][index]["componentType"] = json!(5121);
        reject(&bad, attr);
    }
    fs::remove_dir_all(dir).unwrap();
}
