//! The normals and UVs of an imported file belong to its original corners.
//! A small face is still distinct from a nearby corner or a new bevel strip.
use reze_geom::{eval_geom_op, ops::merge_meshes};
use reze_io::{write_glb, Mesh, Model, Node, Prim};
use reze_types::MeshData;
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

fn build(v: Value) -> MeshData {
    eval_geom_op(&serde_json::from_value(v).unwrap(), true)
        .unwrap()
        .0
}
fn panel(w: f32) -> MeshData {
    let mut m = build(json!({"op":"box","w":1.,"h":1.,"d":1.}));
    for p in &mut m.positions {
        *p = p.map(|x| x * w);
    }
    // Offset charts by face orientation so the seams matter.
    for (uv, n) in m.uvs.iter_mut().zip(&m.normals) {
        *uv = [
            uv[0] * 0.5 + 0.5 + 0.1 * n[0],
            uv[1] * 0.5 + 0.5 + 0.1 * n[1],
        ];
    }
    m
}
fn run(name: &str, m: MeshData, width: f64, angle: f64) -> (MeshData, MeshData) {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("bevel_{name}_{}.glb", std::process::id()));
    let prim = Prim {
        positions: m.positions,
        normals: m.normals,
        uvs: m.uvs,
        indices: m.indices.into_iter().flatten().collect(),
        ..Default::default()
    };
    let model = Model {
        meshes: vec![Mesh {
            name: "Part".into(),
            prims: vec![prim],
        }],
        nodes: vec![Node {
            name: "Part".into(),
            mesh: Some(0),
            ..Default::default()
        }],
        ..Default::default()
    };
    write_glb(&model, &path).unwrap();
    let op = json!({"op":"file","path":path});
    let input = build(op.clone());
    let output = build(
        json!({"op":"bevel","width":width,"angle_threshold_deg":angle,"segments":2,"inner":op}),
    );
    fs::remove_file(path).unwrap();
    (input, output)
}

#[test]
fn a_bevel_with_no_selected_edges_preserves_the_imported_charts() {
    let (input, output) = run("idle", panel(8e-6), 1e-6, 120.);
    assert_eq!(output.positions, input.positions);
    assert_eq!(output.indices, input.indices);
    assert_eq!(output.uvs, input.uvs);
    assert_eq!(output.normals, input.normals);
}

#[test]
fn new_faces_keep_their_shading_and_texture_area() {
    let (input, output) = run("cut", panel(8e-6), 1e-6, 30.);
    assert!(output.indices.len() > input.indices.len());
    for t in &output.indices {
        let [a, b, c] = t.map(|i| glam::Vec2::from_array(output.uvs[i as usize]).as_dvec2());
        assert!((b - a).perp_dot(c - a).abs() > 0., "collapsed UVs on {t:?}");
        let [a, b, c] = t.map(|i| glam::Vec3::from_array(output.positions[i as usize]).as_dvec3());
        let face = (b - a).cross(c - a).normalize();
        for &i in t {
            let normal = glam::Vec3::from_array(output.normals[i as usize]).as_dvec3();
            assert!(normal.dot(face) > 0.1, "wrong normal on {t:?}");
        }
    }
}

#[test]
fn unchanged_curved_detail_keeps_its_seam_next_to_a_rounded_box() {
    let mut detail = build(json!({"op":"sphere","r":1.,"segs":24}));
    for p in &mut detail.positions {
        *p = p.map(|x| x * 3e-6);
    }
    let mut body = panel(0.001);
    for p in &mut body.positions {
        p[0] += 0.002;
    }
    let (input, output) = run(
        "partial",
        merge_meshes(&[detail, body]).unwrap(),
        0.00002,
        30.,
    );
    assert!(output.indices.len() > input.indices.len());
    let corners = |m: &MeshData| {
        let mut rows: Vec<_> = m
            .indices
            .iter()
            .flatten()
            .map(|&i| i as usize)
            .filter(|&i| m.positions[i][0].abs() < 0.00025)
            .map(|i| {
                (
                    m.positions[i].map(f32::to_bits),
                    m.uvs[i].map(f32::to_bits),
                    m.normals[i].map(f32::to_bits),
                )
            })
            .collect();
        rows.sort_unstable();
        rows
    };
    let expected = corners(&input);
    let actual = corners(&output);
    assert!(expected.len() > 100);
    assert_eq!(actual.len(), expected.len());
    assert_eq!(
        actual.iter().zip(&expected).filter(|(a, b)| a != b).count(),
        0
    );
}
