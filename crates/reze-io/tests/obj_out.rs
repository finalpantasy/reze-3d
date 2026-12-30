//! Wavefront readback, including placement, winding and material side files.
use reze_io::{convert, load, write_glb, Image, Material, Mesh, Model, Node, Prim};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn scene(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("reze_obj_out_{}_{name}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    (dir.join("paint.glb"), dir.join("my asset.OBJ"))
}

fn triangle() -> Model {
    let n = 0.5f32.sqrt();
    let p = Prim {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 1.]],
        indices: vec![0, 1, 2],
        normals: vec![[0., -n, n]; 3],
        uvs: vec![[0.125, 0.875], [1., 0.25], [0.5, 0.5]],
        material: Some(0),
        ..Prim::default()
    };
    Model {
        meshes: vec![Mesh {
            name: "fin".into(),
            prims: vec![p],
        }],
        materials: vec![Material {
            name: "red #1\nnewmtl stray".into(),
            base_color: [0.4, 0.25, 0.8, 0.6],
            alpha: "BLEND",
            metallic: 0.4,
            roughness: 0.3,
            ..Material::default()
        }],
        nodes: vec![
            Node {
                translation: [10., 0., 0.],
                ..Node::default()
            },
            Node {
                name: "fin\nmtllib stray.mtl".into(),
                parent: Some(0),
                mesh: Some(0),
                scale: [-2., 3., 4.],
                ..Node::default()
            },
            Node {
                name: "fin".into(),
                mesh: Some(0),
                ..Node::default()
            },
        ],
        ..Model::default()
    }
}

fn library(output: &Path) -> PathBuf {
    let obj = fs::read_to_string(output).unwrap();
    let mut refs = obj.lines().filter_map(|s| s.strip_prefix("mtllib "));
    let name = refs.next().unwrap();
    assert!(refs.next().is_none());
    assert!(!name.contains([' ', '#', '/', '\\']));
    output.with_file_name(name)
}

#[test]
fn reflected_instances_keep_winding_inverse_transpose_normals_uvs_and_materials() {
    let (source, output) = scene("mirror");
    write_glb(&triangle(), &source).unwrap();
    convert(&source, &output, Default::default()).unwrap();
    let back = load(&output, Default::default()).unwrap();
    assert_eq!(back.bounds(), Some(([0., 0., 0.], [10., 3., 4.])));
    assert_eq!(back.triangles(), 2);
    assert_eq!(back.meshes.len(), 2);
    assert_eq!(back.materials.len(), 1);
    let m = &back.materials[0];
    assert_eq!(m.base_color, [0.4, 0.25, 0.8, 0.6]);
    assert_eq!((m.metallic, m.roughness), (0.4, 0.3));
    let p = &back.meshes[0].prims[0];
    let [a, b, c] = [0, 1, 2].map(|i| glam::Vec3::from(p.positions[p.indices[i] as usize]));
    let n = glam::Vec3::from(p.normals[0]);
    assert!(n.distance(glam::vec3(0., -0.8, 0.6)) < 1e-6);
    assert!((b - a).cross(c - a).dot(n) > 0.);
    assert_eq!(p.uvs[p.indices[0] as usize], [0.125, 0.875]);
    assert_eq!(
        fs::read_to_string(library(&output))
            .unwrap()
            .matches("newmtl ")
            .count(),
        1
    );
}

#[test]
fn texture_paths_are_portable_and_a_repeat_export_keeps_unrelated_files() {
    let (source, output) = scene("texture");
    let mut model = triangle();
    model.images.push(Image {
        name: "../a picture.png".into(),
        mime: "image/png",
        data: b"\x89PNG\r\n\x1a\n".to_vec(),
    });
    model.materials[0].base_texture = Some(0);
    model.materials[0].base_color = [1.; 4];
    write_glb(&model, &source).unwrap();
    let export = || convert(&source, &output, Default::default()).unwrap();
    export();
    let old = library(&output);
    let mtl = fs::read_to_string(&old).unwrap();
    let photo = mtl.lines().find_map(|s| s.strip_prefix("map_Kd ")).unwrap();
    assert!(!photo.contains([' ', '#', '/', '\\']));
    let image = output.with_file_name(photo);
    assert_eq!(fs::read(&image).unwrap(), model.images[0].data);
    fs::write(&old, "user edits").unwrap();
    fs::write(&image, "a different image").unwrap();
    export();
    assert_eq!(fs::read(&old).unwrap(), b"user edits");
    assert_eq!(fs::read(&image).unwrap(), b"a different image");
    let revised = library(&output);
    let back = load(&output, Default::default()).unwrap();
    assert_eq!(back.images[0].data, model.images[0].data);
    export();
    assert_eq!(library(&output), revised);
}

#[test]
fn independent_corner_indices_and_duplicate_material_names_survive() {
    let (source, output) = scene("mixed");
    let mut model = triangle();
    let mesh = &mut model.meshes[0];
    let mut p = mesh.prims[0].clone();
    model.materials.push(Material {
        base_color: [0.3; 4],
        ..model.materials[0].clone()
    });
    p.uvs.clear();
    p.material = Some(1);
    mesh.prims.push(p.clone());
    p.material = None;
    p.normals.clear();
    mesh.prims.push(p);
    write_glb(&model, &source).unwrap();
    convert(&source, &output, Default::default()).unwrap();
    let back = load(&output, Default::default()).unwrap();
    assert_eq!(back.triangles(), 6);
    assert_eq!(back.materials.len(), 3);
    for mesh in &back.meshes {
        assert_eq!(mesh.prims.len(), 3);
        assert_eq!(mesh.prims[0].uvs.len(), 3);
        assert!(mesh.prims[1].uvs.is_empty());
        assert_ne!(mesh.prims[0].material, mesh.prims[1].material);
    }
}

#[test]
fn an_empty_scene_leaves_the_previous_obj_untouched() {
    let (source, output) = scene("empty");
    write_glb(&Model::default(), &source).unwrap();
    fs::write(&output, "old").unwrap();
    assert!(convert(&source, &output, Default::default()).is_err());
    assert_eq!(fs::read(&output).unwrap(), b"old");
}

#[test]
fn vertex_color_is_srgb_for_blender_and_linear_when_read_back() {
    let (source, output) = scene("vertex");
    let mut model = triangle();
    model.meshes[0].prims[0].colors = vec![[0.25, 0.002, 0.5, 0.2]; 3];
    write_glb(&model, &source).unwrap();
    let exported = convert(&source, &output, Default::default()).unwrap();
    assert!(exported.warnings.iter().any(|w| w.contains("alpha")));
    let text = fs::read_to_string(&output).unwrap();
    let r: f32 = text
        .lines()
        .find(|s| s.starts_with("v "))
        .unwrap()
        .split_ascii_whitespace()
        .nth(4)
        .unwrap()
        .parse()
        .unwrap();
    assert!((r - 0.537099).abs() < 1e-5);
    let back = load(&output, Default::default()).unwrap();
    for c in &back.meshes[0].prims[0].colors {
        for (actual, expected) in c.iter().zip([0.25, 0.002, 0.5, 1.]) {
            assert!((actual - expected).abs() < 1e-6, "{c:?}");
        }
    }
}

#[test]
fn an_existing_obj_is_never_replaced_by_itself() {
    let (_, output) = scene("alias");
    let data = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n";
    fs::write(&output, data).unwrap();
    assert!(convert(&output, &output, Default::default()).is_err());
    assert_eq!(fs::read(&output).unwrap(), data);
}

#[test]
fn a_lacquered_material_keeps_its_coat_and_warns_about_morphs() {
    use serde_json::json;
    let (source, output) = scene("lacquer");
    let source = source.with_extension("gltf");
    let bin: Vec<u8> = [0f32, 0., 0., 1., 0., 0., 0., 1., 0.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    fs::write(source.with_file_name("a.bin"), bin).unwrap();
    fs::write(&source,json!({
        "asset":{"version":"2.0"},"nodes":[{"mesh":0}],
        "scenes":[{"nodes":[0]}],"scene":0,
        "extensionsUsed":["KHR_materials_clearcoat"],
        "buffers":[{"uri":"a.bin","byteLength":36}],
        "bufferViews":[{"buffer":0,"byteLength":36}],
        "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]}],
        "materials":[{"extensions":{"KHR_materials_clearcoat":{"clearcoatFactor":1,"clearcoatRoughnessFactor":0.03}}}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0,"targets":[{"POSITION":0}]}]}]
    }).to_string()).unwrap();
    let exported = convert(&source, &output, Default::default()).unwrap();
    let text = fs::read_to_string(library(&output)).unwrap();
    assert!(text.contains("\nPc 4\nPcr 0.03\n"), "{text}");
    assert!(exported.warnings.iter().any(|w| w.contains("morph")));
}

#[test]
fn nonfinite_uvs_leave_the_previous_obj_and_folder_untouched() {
    let (source, output) = scene("invalid_attribute");
    let mut model = triangle();
    model.meshes[0].prims[0].uvs[2][0] = f32::NAN;
    write_glb(&model, &source).unwrap();
    fs::write(&output, "old").unwrap();
    let count = || fs::read_dir(output.parent().unwrap()).unwrap().count();
    let before = count();
    let result = convert(&source, &output, Default::default());
    assert!(result.is_err(), "wrote a non-finite UV");
    assert_eq!(fs::read(&output).unwrap(), b"old");
    assert_eq!(count(), before);
}

#[test]
fn directories_are_rejected_before_creating_a_material_library() {
    let (source, output) = scene("directory");
    write_glb(&triangle(), &source).unwrap();
    fs::create_dir(&output).unwrap();
    let count = || fs::read_dir(output.parent().unwrap()).unwrap().count();
    let before = count();
    assert!(convert(&source, &output, Default::default()).is_err());
    assert_eq!(count(), before);
}

#[test]
fn unmarked_obj_colors_keep_their_original_interpretation() {
    let (_, input) = scene("unmarked");
    fs::write(
        &input,
        "v 0 0 0 0.25 0.5 1\nv 1 0 0 0 1 0\nv 0 1 0 1 0 0\nf 1 2 3\n",
    )
    .unwrap();
    let model = load(&input, Default::default()).unwrap();
    assert_eq!(model.meshes[0].prims[0].colors[0], [0.25, 0.5, 1., 1.]);
}
