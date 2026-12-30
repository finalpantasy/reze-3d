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

#[test]
fn coincident_fbx_faces_keep_distinct_control_points_materials_and_skin_weights() {
    use std::collections::HashSet;
    let d = dir("fbx_layers");
    let (glb, fbx) = (d.join("panel.glb"), d.join("panel.fbx"));
    let identity = glam::Mat4::IDENTITY.to_cols_array();
    let panel = |material, indices, z| Prim {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]],
        normals: vec![[0., 0., z]; 4],
        uvs: vec![[material as f32 * 0.25, 0.75]; 4],
        joints: vec![[0; 4]; 4],
        weights: vec![[1., 0., 0., 0.]; 4],
        indices,
        material: Some(material),
        ..Default::default()
    };
    let mut model = Model {
        nodes: vec![
            Node { name: "panel".into(), mesh: Some(0), skin: Some(0), ..Default::default() },
            Node { name: "bone".into(), ..Default::default() },
        ],
        skins: vec![Skin { name: "skin".into(), joints: vec![1], inverse_bind: vec![identity] }],
        materials: ["front", "back", "overlay"].map(|name| Material { name: name.into(), ..Default::default() }).into(),
        ..Default::default()
    };
    for copies in [false, true] {
        let prims = if copies {
            vec![
                panel(0, vec![0, 1, 2, 0, 2, 3], 1.),
                panel(1, vec![3, 2, 0, 2, 1, 0], -1.),
                panel(2, vec![1, 2, 0, 2, 3, 0], 1.),
            ]
        } else {
            // Ordinary neighbors across a material boundary stay welded.
            vec![panel(0, vec![0, 1, 2], 1.), panel(1, vec![0, 2, 3], 1.)]
        };
        model.meshes = vec![Mesh { name: "card".into(), prims }];
        write_glb(&model, &glb).unwrap();
        convert(&glb, &fbx, Default::default()).unwrap();
        let scene = ufbx::load_memory(&fs::read(&fbx).unwrap(), Default::default()).unwrap();
        let mesh = &scene.meshes[0];
        // Blender removes polygons based on their set of control points,
        // even when the winding or assigned material is different.
        let mut unique = HashSet::new();
        for face in mesh.vertex_indices.chunks_exact(3) {
            let mut key = [face[0], face[1], face[2]];
            key.sort_unstable();
            assert!(unique.insert(key), "duplicate FBX control triangle {key:?}");
        }
        let layers = if copies { 3 } else { 1 };
        assert_eq!(unique.len(), 2 * layers);
        assert_eq!(mesh.num_vertices, 4 * layers);
        let skin = &mesh.skin_deformers[0];
        assert_eq!(skin.vertices.len(), mesh.num_vertices);
        assert!(skin.vertices.iter().all(|v| v.num_weights == 1));
        assert!(skin.weights.iter().all(|w| w.cluster_index == 0 && w.weight == 1.0));
        assert_eq!(mesh.material_parts.len(), if copies { 3 } else { 2 });
        for (slot, part) in mesh.material_parts.iter().enumerate() {
            assert_eq!(part.num_triangles, if copies { 2 } else { 1 });
            for &face in part.face_indices.iter() {
                let start = mesh.faces[face as usize].index_begin as usize;
                for i in start..start + 3 {
                    let normal = mesh.vertex_normal.values[mesh.vertex_normal.indices[i] as usize];
                    let uv = mesh.vertex_uv.values[mesh.vertex_uv.indices[i] as usize];
                    assert_eq!(normal.z, if copies && slot == 1 { -1. } else { 1. });
                    assert_eq!((uv.x, uv.y), (slot as f64 * 0.25, 0.25));
                }
            }
        }
    }
}
