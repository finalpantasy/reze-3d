//! .blend opening and FBX writing. `data/shapes.blend` is a test file of Rust3D (MIT OR Apache-2.0).

use std::{fs, path::PathBuf};

use reze_io::{convert, load, write_glb, Channel, Clip, Material, Mesh, Model, Node, Options, Prim, Skin};

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("reze_io_{}_{name}", std::process::id()));
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn blend_opens() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/shapes.blend");
    let m = load(&path, Options::default()).unwrap();
    assert!(!m.nodes.is_empty() && m.triangles() > 0, "{}", m.info());
    println!("{}", m.info());
}

#[test]
fn fbx_round_trip_keeps_mesh_material_skin_and_clip() {
    let d = dir("fbx");
    let identity = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    let prim = Prim {
        positions: vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
        joints: vec![[0, 0, 0, 0]; 3],
        weights: vec![[1.0, 0.0, 0.0, 0.0]; 3],
        indices: vec![0, 1, 2],
        material: Some(0),
        ..Default::default()
    };
    let half = std::f32::consts::FRAC_1_SQRT_2;
    let model = Model {
        meshes: vec![Mesh { name: "tri".into(), prims: vec![prim] }],
        nodes: vec![
            Node { name: "body".into(), mesh: Some(0), skin: Some(0), ..Default::default() },
            Node { name: "bone".into(), ..Default::default() },
        ],
        materials: vec![Material { name: "red".into(), base_color: [0.8, 0.1, 0.1, 1.0], roughness: 0.36, ..Default::default() }],
        skins: vec![Skin { name: "skin".into(), joints: vec![1], inverse_bind: vec![identity] }],
        clips: vec![Clip {
            name: "turn".into(),
            channels: vec![Channel { node: 1, path: "rotation", interpolation: "LINEAR", times: vec![0.0, 1.0], values: vec![0.0, 0.0, 0.0, 1.0, 0.0, half, 0.0, half] }],
        }],
        ..Default::default()
    };
    let (glb, fbx) = (d.join("in.glb"), d.join("out.fbx"));
    write_glb(&model, &glb).unwrap();
    convert(&glb, &fbx, Options::default()).unwrap();
    let back = load(&fbx, Options::default()).unwrap();
    assert_eq!(back.triangles(), 1);
    let (lo, hi) = back.bounds().unwrap();
    assert!((hi[0] - lo[0] - 2.0).abs() < 1e-4 && (hi[1] - lo[1] - 1.0).abs() < 1e-4, "{lo:?} {hi:?}");
    let red = back.materials.iter().find(|m| m.name == "red").unwrap();
    assert!((red.base_color[0] - 0.8).abs() < 1e-3 && (red.roughness - 0.36).abs() < 1e-2, "{red:?}");
    assert_eq!(back.skins.len(), 1);
    assert_eq!(back.nodes[back.skins[0].joints[0]].name, "bone");
    let turn = back.clips.iter().find(|c| c.name == "turn").expect("clip");
    let rotation = turn.channels.iter().find(|c| c.path == "rotation").unwrap();
    let last = &rotation.values[rotation.values.len() - 4..];
    assert!((last[1].abs() - half).abs() < 1e-3 && (last[3].abs() - half).abs() < 1e-3, "{last:?}");
}

#[test]
fn model_properties_declare_enums_for_blender() {
    // The regular ufbx round trip accepts "int" for an enum. Inspect the
    // serialized property declarations too, as Blender checks their types.
    let d = dir("enums");
    let path = d.join("nodes.fbx");
    let model = Model {
        nodes: vec![Node { name: "part".into(), ..Default::default() }],
        ..Default::default()
    };
    let glb = d.join("nodes.glb");
    write_glb(&model, &glb).unwrap();
    convert(&glb, &path, Options::default()).unwrap();
    let opts = ufbx::LoadOpts { retain_dom: true, ..Default::default() };
    let scene = ufbx::load_memory(&fs::read(path).unwrap(), opts).unwrap();
    let root = scene.dom_root.as_ref().unwrap();
    let model = root.find("Objects").unwrap().find("Model").unwrap();
    let props = model.find("Properties70").unwrap();
    for (name, kind, value) in [("RotationOrder", "enum", 0), ("RotationActive", "bool", 1), ("InheritType", "enum", 1)] {
        let prop = props.children.iter().find(|p| &*p.values[0].value_str == name).unwrap();
        let v = &prop.values;
        assert_eq!((&*v[1].value_str, &*v[2].value_str, &*v[3].value_str, v[4].value_int), (kind, "", "", value), "{name}");
    }
}
