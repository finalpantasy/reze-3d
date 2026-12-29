//! Exercise both static import recipes through the script compiler and scene exporter.
use reze_io::{
    capture_script_parts, load, write_glb, Material, Mesh, Model, Prim, ScriptImportParts,
};
use reze_protocol::Request;
use reze_scene::SceneStore;
use serde_json::json;
use std::{fs, path::Path};

fn roundtrip(name: &str, write: impl FnOnce(&Path)) -> Model {
    let dir = std::env::temp_dir().join(format!("reze_paint_{}_{name}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let input = dir.join(name);
    write(&input);
    let script = format!("show import(\"{name}\")");
    let mut commands = reze_script::compile_in(&script, &[], &dir)
        .unwrap()
        .commands;
    let out = dir.join("out.glb");
    commands.push(json!({"op":"export_glb","path":out}));
    let mut store = SceneStore::new();
    for cmd in commands {
        let req: Request = serde_json::from_value(cmd).unwrap();
        let result = store.apply(req);
        assert!(result.ok, "{:?}", result.message);
    }
    let result = load(&out, Default::default()).unwrap();
    fs::remove_file(input).unwrap();
    fs::remove_file(out).unwrap();
    fs::remove_dir(dir).unwrap();
    result
}

// Two triangles meet at a right angle. Inputs without normals must split the shared edge.
const XYZ: [[f32; 3]; 4] = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
const RGBA: [[f32; 4]; 4] = [
    [1., 0., 0., 0.],
    [0., 0.5, 0., 0.25],
    [0., 0., 1., 0.5],
    [0.75, 0.25, 0.5, 1.],
];

fn assert_corners(model: &Model, colors: [[f32; 4]; 4]) {
    let mut counts = [0; 4];
    for p in model.meshes.iter().flat_map(|m| &m.prims) {
        assert_eq!(p.colors.len(), p.positions.len());
        for &index in &p.indices {
            let v = index as usize;
            let id = XYZ.iter().position(|pos| *pos == p.positions[v]).unwrap();
            counts[id] += 1;
            // The engine writes normalized bytes.
            let bytes = |rgba: [f32; 4]| rgba.map(|v| (v * 255.).round() as u8);
            assert_eq!(
                bytes(p.colors[v]),
                bytes(colors[id]),
                "corner at {:?}",
                XYZ[id]
            );
        }
    }
    assert_eq!(counts, [2, 2, 1, 1]);
}

#[test]
fn glb_paint_survives_with_and_without_secondary_uvs() {
    for (name, second, normals) in [
        ("plain.glb", false, true),
        ("captured.glb", true, true),
        ("split.glb", false, false),
    ] {
        let result = roundtrip(name, |path| {
            let uv = vec![[0., 0.], [1., 0.], [0., 1.], [1., 1.]];
            let s = std::f32::consts::FRAC_1_SQRT_2;
            let prim = Prim {
                positions: XYZ.to_vec(),
                indices: vec![0, 1, 2, 1, 0, 3],
                normals: if normals {
                    vec![[0., s, s], [0., s, s], [0., 0., 1.], [0., 1., 0.]]
                } else {
                    vec![]
                },
                uvs1: if second { uv.clone() } else { vec![] },
                uvs: uv,
                colors: RGBA.to_vec(),
                material: Some(0),
                ..Default::default()
            };
            let model = Model {
                meshes: vec![Mesh {
                    name: "rim".into(),
                    prims: vec![prim],
                }],
                materials: vec![Material {
                    alpha: "BLEND",
                    ..Default::default()
                }],
                ..Default::default()
            };
            write_glb(&model, path).unwrap();
            let recipe = capture_script_parts(path, Default::default()).unwrap();
            assert_eq!(matches!(recipe, ScriptImportParts::Captured(_)), second);
        });
        assert_corners(&result, RGBA);
    }
}

#[test]
fn obj_paint_survives_with_opaque_alpha() {
    let result = roundtrip("rim.obj", |path| {
        fs::write(path, "v 0 0 0 1 0 0\nv 1 0 0 0 0.5 0\nv 0 1 0 0 0 1\nv 0 0 1 0.75 0.25 0.5\nf 1 2 3\nf 2 1 4\n").unwrap();
    });
    assert_corners(&result, RGBA.map(|[r, g, b, _]| [r, g, b, 1.]));
}
