//! Nonrecursive traversal must work in either node order and preserve source indices.
use reze_io::{load, Mesh, Model, Node, Options, Prim};
use serde_json::json;
use std::fs;

#[test]
fn reversed_deep_chain_and_independent_root() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("deep_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("nested.gltf");
    let n = 20_000;
    let mut nodes = vec![json!({"name":"leaf","translation":[0.125, 0, 0]})];
    for i in 1..n {
        nodes.push(json!({"translation":[0.125,0,0],"children":[i-1]}));
    }
    nodes.push(json!({"translation":[0,1,0]}));
    let scene = json!({"asset":{"version":"2.0"},"nodes":nodes,"scenes":[{"nodes":[n-1,n]}]});
    fs::write(&path, scene.to_string()).unwrap();
    let model = load(&path, Options::default()).unwrap();
    let world = model.world();
    assert_eq!(world.len(), n + 1);
    assert_eq!(world[0].w_axis.x, n as f64 / 8.);
    assert_eq!(world[n - 1].w_axis.x, 0.125);
    assert_eq!(world[n].w_axis.to_array(), [0., 1., 0., 1.]);
}

#[test]
fn rejects_cycles_in_an_unselected_subtree() {
    let path = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("cycle_{}.gltf", std::process::id()));
    for children in [json!([1]), json!([2])] {
        let scene = json!({"asset":{"version":"2.0"},"scenes":[{"nodes":[0]}],
            "nodes":[{},{"children":[2]},{"children":children}]});
        fs::write(&path, scene.to_string()).unwrap();
        let err = load(&path, Options::default()).err().expect("invalid graph");
        assert!(err.contains("parent"), "{err}");
    }
}

#[test]
fn branches_with_mirrors_and_nonuniform_scale_follow_source_transforms() {
    let nodes = [Some(3), Some(4), Some(3), Some(1), None, Some(1), None];
    let mut model = Model::default();
    for (i, parent) in nodes.into_iter().enumerate() {
        let x = (i + 1) as f64;
        model.nodes.push(Node {
            parent,
            rotation: [0., (0.1 * x).sin(), 0., (0.1 * x).cos()],
            translation: [x, -x, 0.25 * x],
            scale: [-1.25, 0.2 * x, 1.5],
            ..Node::default()
        });
    }
    for (i, actual) in model.world().into_iter().enumerate() {
        let mut expected = model.nodes[i].matrix();
        let mut at = model.nodes[i].parent;
        while let Some(parent) = at {
            expected = model.nodes[parent].matrix() * expected;
            at = model.nodes[parent].parent;
        }
        assert!(actual.abs_diff_eq(expected, 1e-12), "node {i}");
    }
}

#[test]
fn triangle_count_uses_placements_without_counting_dormant_bindings() {
    let mut model = Model::default();
    model.meshes.push(Mesh {
        name: "panel".into(),
        prims: vec![Prim {
            indices: vec![0, 1, 2, 0, 2, 3],
            ..Default::default()
        }],
    });
    assert_eq!(model.triangles(), 2);
    model.nodes = vec![
        Node {
            mesh: Some(0),
            ..Node::default()
        };
        3
    ];
    assert_eq!(model.triangles(), 6);
    model.scene_nodes = vec![true, false, true];
    assert_eq!(model.triangles(), 4);
}
