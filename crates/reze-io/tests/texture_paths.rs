//! Two image files can share a display name without sharing their pixels.
use reze_io::{convert, load, stamp, Model, Options};
use std::{fs, path::PathBuf};

const RED: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2,
    0, 0, 0, 3, 8, 2, 0, 0, 0, 54, 136, 73, 214, 0, 0, 0, 19, 73, 68, 65,
    84, 120, 156, 99, 252, 207, 192, 192, 192, 192, 192, 196, 128, 76, 1, 0, 20, 64, 1, 5,
    221, 35, 121, 14, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
const BLUE: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2,
    0, 0, 0, 3, 8, 2, 0, 0, 0, 54, 136, 73, 214, 0, 0, 0, 20, 73, 68, 65,
    84, 120, 156, 99, 100, 96, 248, 207, 192, 192, 192, 196, 192, 192, 128, 160, 0, 18, 66, 1,
    5, 145, 253, 67, 168, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

fn source(test: &str, second: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reze_textures_{}_{test}", std::process::id()));
    fs::create_dir_all(dir.join("red")).unwrap();
    fs::create_dir_all(dir.join("blue")).unwrap();
    fs::write(dir.join("red/diff.png"), RED).unwrap();
    fs::write(dir.join("blue").join(second), BLUE).unwrap();
    let mtl = format!(
        "newmtl primer\nmap_Kd red/diff.png\nmap_Ke red/diff.png\nnewmtl enamel\nmap_Kd blue/{second}\n"
    );
    fs::write(dir.join("paint.mtl"), mtl).unwrap();
    let obj = "mtllib paint.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nv 1 1 0\n\
               vt 0 0\nvt 1 0\nvt 0 1\nvt 1 1\n\
               usemtl primer\nf 1/1 2/2 3/3\nusemtl enamel\nf 2/2 4/4 3/3\n";
    fs::write(dir.join("paint.obj"), obj).unwrap();
    dir
}

fn check_images(model: &Model) {
    assert_eq!(model.images.len(), 2);
    for (name, expected) in [("primer", RED), ("enamel", BLUE)] {
        let mat = model.materials.iter().find(|m| m.name == name).unwrap();
        assert_eq!(model.images[mat.base_texture.unwrap()].data, expected, "{name}");
    }
}

#[test]
fn same_named_files_keep_separate_pixels_and_cache_dependencies() {
    let dir = source("obj", "diff.png");
    let obj = dir.join("paint.obj");
    let glb = dir.join("paint.glb");
    let (loaded, read) = reze_files::noting(|| convert(&obj, &glb, Options::default()).unwrap());
    check_images(&loaded);
    assert!(read.contains_key(&dir.join("red/diff.png")) && read.contains_key(&dir.join("blue/diff.png")));
    assert_eq!(loaded.materials[0].base_texture, loaded.materials[0].emissive_texture);
    check_images(&load(&glb, Options::default()).unwrap());
    let old = stamp(&obj, Options::default()).unwrap();
    fs::remove_file(dir.join("blue/diff.png")).unwrap();
    assert_ne!(old, stamp(&obj, Options::default()).unwrap());
    let missing = load(&obj, Options::default()).unwrap();
    assert!(missing.materials[1].base_texture.is_none());
    assert!(missing.warnings.iter().any(|w| w.contains("diff.png")));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn distinct_embedded_fbx_videos_can_have_the_same_filename() {
    let dir = source("fbx", "tint.png");
    let fbx = dir.join("paint.fbx");
    convert(&dir.join("paint.obj"), &fbx, Options::default()).unwrap();
    // Blender can embed separate Video IDs under one filename. Preserve the
    // length-prefixed FBX strings while giving both videos that same name.
    let mut bytes = fs::read(&fbx).unwrap();
    let old = b"tint_1.png";
    let mut changed = 0;
    for i in 0..=bytes.len() - old.len() {
        if bytes[i..].starts_with(old) {
            bytes[i..i + old.len()].copy_from_slice(b"diff_0.png");
            changed += 1;
        }
    }
    assert!(changed > 0);
    fs::write(&fbx, bytes).unwrap();
    check_images(&load(&fbx, Options::default()).unwrap());
    fs::remove_dir_all(dir).unwrap();
}
