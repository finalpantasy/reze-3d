//! The main input can be checked before reading, but only the reader knows
//! every external file the print depends on.
use serde_json::json;
use std::fs;

fn check_sidecar(extension: &str) {
    let dir = std::env::temp_dir().join(format!(
        "reze-print-guard-{}-{extension}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("panel.gltf");
    let sidecar = dir.join("geometry.bin");
    let target = dir.join(format!("panel.{extension}"));
    let data: Vec<u8> = [0f32, 0., 0., 1., 0., 0., 0., 1., 0.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    let doc = json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
        "nodes":[{"mesh":0}],
        "buffers":[{"uri":"geometry.bin","byteLength":data.len()}],
        "bufferViews":[{"buffer":0,"byteLength":data.len()}],
        "accessors":[{"bufferView":0,"count":3,"type":"VEC3","componentType":5126,
                      "min":[0,0,0],"max":[1,1,0]}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]
    });
    fs::write(&source, doc.to_string()).unwrap();
    fs::write(&sidecar, &data).unwrap();
    fs::hard_link(&sidecar, &target).unwrap();

    reze_files::guard();
    reze_files::used(&source);
    reze_files::check(&target).unwrap();
    let result = reze_io::convert(&source, &target, Default::default());
    assert_eq!(fs::read(&sidecar).unwrap(), data, "destroyed an input");
    assert_eq!(fs::read(&target).unwrap(), data);
    assert!(result.unwrap_err().contains("would destroy"));

    // A distinct destination still works after the refusal.
    fs::remove_file(&target).unwrap();
    reze_io::convert(&source, &target, Default::default()).unwrap();
    assert!(fs::metadata(target).unwrap().len() > data.len() as u64);
    assert_eq!(fs::read(&sidecar).unwrap(), data);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stl_does_not_overwrite_the_source_buffer() {
    check_sidecar("stl");
}

#[test]
fn three_mf_does_not_overwrite_the_source_buffer() {
    check_sidecar("3mf");
}
