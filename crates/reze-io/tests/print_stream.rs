//! Keep per-piece geometry, colors, warnings and transactional output when
//! printing repeated instances without building the entire expanded mesh.
use reze_io::{convert, write_glb, Material, Mesh, Model, Node, Prim};
use std::{fs, io::Read, path::Path};

fn panel() -> Model {
    let prim = Prim {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0.2, 1., 0.]],
        indices: vec![0, 1, 2, 1, 3, 2],
        ..Default::default()
    };
    Model {
        meshes: vec![Mesh {
            prims: vec![prim],
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn placed(name: &str, scale: f64) -> Node {
    Node {
        name: name.into(),
        mesh: Some(0),
        scale: [scale, 1., 1.],
        ..Default::default()
    }
}

fn with_input(tag: &str, model: &Model, check: impl FnOnce(&Path)) {
    let dir = std::env::temp_dir().join(format!("reze-print-{tag}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("part.glb");
    write_glb(model, &src).unwrap();
    check(&src);
    fs::remove_dir_all(dir).unwrap();
}

fn xml(path: &Path) -> String {
    let mut zip = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut data = String::new();
    zip.by_name("3D/3dmodel.model")
        .unwrap()
        .read_to_string(&mut data)
        .unwrap();
    data
}

#[test]
fn welding_changes_edge_and_triangle_counts_per_instance() {
    let mut model = panel();
    model.nodes = vec![
        placed("wide", 1.),
        placed("reflected", -1.),
        placed("narrow", 2e-7),    // the last two vertices weld together
        placed("collapsed", 1e-9), // both triangles disappear
        placed("restored", 1.),
        placed("fifth", 1.),
        placed("sixth", 1.),
    ];
    with_input("grid", &model, |src| {
        for ext in ["stl", "3mf"] {
            let target = src.with_extension(ext);
            let result = convert(src, &target, Default::default()).unwrap();
            let expected = "wide (4 edges), reflected (4 edges), narrow (3 edges), restored (4 edges), fifth (4 edges) and 1 more";
            assert!(
                result.warnings.iter().any(|s| s.ends_with(expected)),
                "{:?}",
                result.warnings
            );
            if ext == "stl" {
                let stl = fs::read(target).unwrap();
                assert_eq!(u32::from_le_bytes(stl[80..84].try_into().unwrap()), 11);
                assert_eq!(stl.len(), 84 + 11 * 50);
                for f in stl[84..].chunks_exact(50) {
                    assert_eq!(f32::from_le_bytes(f[4..8].try_into().unwrap()), -1.);
                }
            } else {
                let data = xml(&target);
                assert_eq!(data.matches("<triangle ").count(), 11);
                assert_eq!(data.matches("<component ").count(), 6);
                assert!(data.contains(r#"<build><item objectid="7""#));
                assert!(!data.contains("collapsed"));
            }
        }
    });
}

#[test]
fn interleaved_painted_children_share_one_set_of_vertices() {
    let mut model = panel();
    let left = &mut model.meshes[0].prims[0];
    left.positions.truncate(3);
    left.indices.truncate(3);
    left.material = Some(0);
    let right = Prim {
        positions: vec![[1., 0., 0.], [1., 1., 0.], [0., 1., 0.]],
        indices: vec![0, 1, 2],
        material: Some(1),
        ..Default::default()
    };
    model.meshes.push(Mesh {
        prims: vec![right],
        ..Default::default()
    });
    model.materials = vec![
        Material {
            name: "red".into(),
            base_color: [1., 0., 0., 1.],
            ..Default::default()
        },
        Material {
            name: "blue".into(),
            base_color: [0., 0., 1., 1.],
            ..Default::default()
        },
    ];
    model.nodes = vec![
        Node {
            name: "Body".into(),
            translation: [-1., -2., 3.],
            ..Default::default()
        },
        Node {
            parent: Some(0),
            ..placed("Body_left", 1.)
        },
        placed("Loose", 1.),
        Node {
            parent: Some(0),
            mesh: Some(1),
            ..placed("Body_right", 1.)
        },
    ];
    with_input("paint", &model, |src| {
        let target = src.with_extension("3mf");
        let result = convert(src, &target, Default::default()).unwrap();
        assert!(result
            .warnings
            .iter()
            .any(|s| s.ends_with("Body (4 edges), Loose (3 edges)")));
        let data = xml(&target);
        assert!(data.contains(r##"name="red" displaycolor="#FF0000FF""##));
        assert!(data.contains(r##"name="blue" displaycolor="#0000FFFF""##));
        let (body, rest) = data.split_once("</mesh>").unwrap();
        assert!(body.contains(r#"name="Body" pid="1" pindex="0""#));
        assert_eq!(body.matches("<vertex ").count(), 4);
        assert_eq!(body.matches("<triangle ").count(), 2);
        assert!(body.contains(r#"v1="1" v2="3" v3="2" pid="1" p1="1""#));
        assert!(rest.contains(r#"name="Loose""#));
        assert_eq!(rest.matches("<component ").count(), 2);
        assert!(rest.contains(r#"transform="1 0 0 0 1 0 0 0 1 1000 3000 2000""#));
    });
}

#[test]
fn failures_leave_the_previous_print_and_no_temporary_files() {
    let mut model = panel();
    let mut huge = placed("distant", 1.);
    huge.translation[0] = 3e8;
    for (label, nodes, reason) in [
        ("late", vec![placed("first", 1.), huge], "too large"),
        ("empty", vec![placed("gone", 1e-9)], "nothing solid"),
    ] {
        model.nodes = nodes;
        with_input(label, &model, |src| {
            for ext in ["stl", "3mf"] {
                let target = src.with_extension(ext);
                fs::write(&target, b"previous").unwrap();
                let error = convert(src, &target, Default::default()).unwrap_err();
                assert!(error.contains(reason), "{error}");
                assert_eq!(fs::read(target).unwrap(), b"previous");
            }
            assert_eq!(fs::read_dir(src.parent().unwrap()).unwrap().count(), 3);
        });
    }
}

#[cfg(unix)]
#[test]
fn stl_can_write_to_a_device_without_seeking_or_syncing() {
    let mut model = panel();
    model.nodes = vec![placed("panel", 1.)];
    with_input("device", &model, |src| {
        let target = src.with_extension("stl");
        std::os::unix::fs::symlink("/dev/null", &target).unwrap();
        convert(src, &target, Default::default()).unwrap();
    });
}
