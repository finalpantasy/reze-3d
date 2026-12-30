//! An edge bevel should trim the panels of a textured file in their own UV space.
use reze_geom::{eval_geom_op, primitives::make_box};
use reze_io::{write_glb, Mesh, Model, Node, Prim};
use reze_types::MeshData;
use serde_json::json;
use std::{fs, path::PathBuf};

fn chart([x, y, z]: [f32; 3], n: [f32; 3]) -> [f32; 2] {
    // One tile per side, with mirrored U and swapped axes on opposite sides.
    let (tile, u, v) = if n[0] > 0. {
        (1., -z, y)
    } else if n[0] < 0. {
        (2., y, z)
    } else if n[1] > 0. {
        (3., x, -z)
    } else if n[1] < 0. {
        (4., z, x)
    } else if n[2] > 0. {
        (5., x, y)
    } else {
        (6., y, -x)
    };
    [tile + 0.5 + 0.5 * u, 0.5 + 0.5 * v]
}

fn panel(n: u32) -> MeshData {
    let mut m = make_box(1., 1., 1., [n; 3]).unwrap();
    for i in 0..m.positions.len() {
        m.uvs[i] = chart(m.positions[i], m.normals[i]);
    }
    m
}

fn run(m: MeshData, tag: &str, steps: u32, transform: bool) -> MeshData {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("charts_{tag}_{steps}_{}.glb", std::process::id()));
    let prim = Prim {
        positions: m.positions,
        normals: m.normals,
        uvs: m.uvs,
        colors: m.colors,
        indices: m.indices.into_iter().flatten().collect(),
        ..Default::default()
    };
    let model = Model {
        meshes: vec![Mesh {
            name: "plates".into(),
            prims: vec![prim],
        }],
        nodes: vec![Node {
            name: "plates".into(),
            mesh: Some(0),
            ..Default::default()
        }],
        ..Default::default()
    };
    write_glb(&model, &path).unwrap();
    let mut inner = json!({"op":"file","path":path});
    if transform {
        inner = json!({"op":"transform","translation":[3,-2,1],"rotation":[0,0,"90 deg"],"scale":[2,1,1],"inner":inner});
    }
    let op = json!({"op":"bevel","inner":inner,"width":0.125,"angle_threshold_deg":30.,"segments":steps});
    let (result, _) = eval_geom_op(&serde_json::from_value(op).unwrap(), true).unwrap();
    fs::remove_file(path).unwrap();
    result.validate().unwrap();
    assert!(result.closed);
    result
}

fn check_faces(out: &MeshData, local: impl Fn([f32; 3]) -> [f32; 3]) -> usize {
    let mut panels = 0;
    for t in &out.indices {
        let p = t.map(|i| local(out.positions[i as usize]));
        for axis in 0..3 {
            let side = p[0][axis].signum();
            if p.iter().all(|x| (x[axis] - side * 0.5).abs() < 1e-6) {
                panels += 1;
                let mut n = [0.; 3];
                n[axis] = side;
                for (k, &i) in t.iter().enumerate() {
                    let uv = out.uvs[i as usize];
                    let want = chart(p[k], n);
                    assert!(
                        (0..2).all(|a| (uv[a] - want[a]).abs() < 1e-6),
                        "point {:?} on {n:?} has {uv:?}, expected {want:?}",
                        p[k]
                    );
                }
            }
        }
    }
    assert!(panels >= 12 && panels < out.indices.len());
    panels
}

#[test]
fn moving_the_rim_trims_the_source_charts_in_place() {
    let out = run(panel(1), "trim", 2, false);
    check_faces(&out, |p| p);
}

fn sliver(extra: f32) -> MeshData {
    let mut mesh = panel(1);
    // An interior point very close to the front panel's lower edge.
    let at = [0., -0.49, 0.5];
    let n = [0., 0., 1.];
    let [u, v] = chart(at, n);
    let i = mesh.positions.len() as u32;
    mesh.positions.push(at);
    mesh.normals.push(n);
    mesh.uvs.push([u + extra, v]);
    let [a, b, c] = mesh.indices[0];
    mesh.indices[0] = [a, b, i];
    mesh.indices.extend([[b, c, i], [c, a, i]]);
    mesh.mat_slots.extend([0, 0]);
    mesh
}

#[test]
fn transformed_panels_keep_their_tiles_when_retriangulated() {
    let out = run(sliver(0.), "flat", 3, true);
    let panels = check_faces(&out, |[x, y, z]| [(y + 2.) * 0.5, 3. - x, z - 1.]);
    assert_eq!(panels, 12);
}

#[test]
fn an_interior_texture_control_prevents_retriangulation() {
    let out = run(sliver(0.125), "control", 3, false);
    let i = out
        .positions
        .iter()
        .position(|&p| p == [0., -0.49, 0.5])
        .expect("lost texture control");
    assert_eq!(out.uvs[i][0], 5.625);
}

#[test]
fn strips_and_caps_do_not_bridge_unrelated_texture_tiles() {
    for steps in [1, 2, 5] {
        let out = run(panel(1), "seams", steps, false);
        for t in &out.indices {
            let coords = t.map(|i| glam::Vec2::from_array(out.uvs[i as usize]).as_dvec2());
            let [a, b, c] = coords;
            assert!((b - a).perp_dot(c - a).abs() > 0., "collapsed {coords:?}");
            let tile = a.x.floor();
            assert!((1. ..=6.).contains(&tile));
            assert!(
                coords
                    .iter()
                    .all(|uv| uv.x.floor() == tile && (0.25..=0.75).contains(&uv.y)),
                "mixed {coords:?}"
            );
        }
    }
}

#[test]
fn a_stitched_edge_stays_stitched_at_the_original_texture_coordinate() {
    let mut input = panel(1);
    for i in 0..input.positions.len() {
        let [x, y, z] = input.positions[i];
        let n = input.normals[i];
        if n[0] > 0. || n[2] > 0. {
            input.uvs[i] = [if n[0] > 0. { 2. - z } else { 1. + x }, 1. + y];
        }
    }
    let out = run(input, "stitch", 2, false);
    let edge = 0.375 + 0.125 / 2.0_f32.sqrt();
    let mut count = 0;
    for (p, uv) in out.positions.iter().zip(&out.uvs) {
        if (p[0] - edge).abs() < 1e-6 && (p[2] - edge).abs() < 1e-6 {
            assert!(
                (uv[0] - 1.5).abs() < 1e-6 && (uv[1] - (1. + p[1])).abs() < 1e-6,
                "{p:?} {uv:?}"
            );
            count += 1;
        }
    }
    assert!(count >= 2);
}

#[test]
fn mirrored_islands_do_not_flatten_the_center_of_an_odd_strip() {
    let mut input = panel(1);
    for i in 0..input.positions.len() {
        let [x, y, z] = input.positions[i];
        let n = input.normals[i];
        if n[0] > 0. || n[2] > 0. {
            input.uvs[i] = [if n[0] > 0. { 1. + z } else { 1. + x }, 1. + y];
        }
    }
    for steps in [1, 3, 5] {
        let out = run(input.clone(), "mirror", steps, false);
        for t in &out.indices {
            let [a, b, c] = t.map(|i| glam::Vec2::from_array(out.uvs[i as usize]).as_dvec2());
            assert!(
                (b - a).perp_dot(c - a).abs() > 0.,
                "collapsed at {steps} steps on {a:?}, {b:?}, {c:?}"
            );
        }
    }
}

#[test]
fn an_internal_panel_seam_and_its_paint_stay_on_their_own_faces() {
    let mut mesh = panel(1);
    let red = [1., 0., 0., 1.];
    let blue = [0., 0., 1., 1.];
    mesh.colors = vec![red; mesh.positions.len()];
    // A second island across the same planar face. Both the indices and the
    // UVs of the two corners along the diagonal differ across this seam.
    mesh.indices[0] = mesh.indices[0].map(|v| {
        let i = v as usize;
        let [u, t] = mesh.uvs[i];
        mesh.positions.push(mesh.positions[i]);
        mesh.normals.push(mesh.normals[i]);
        mesh.uvs.push([u + 8., t]);
        mesh.colors.push(blue);
        (mesh.positions.len() - 1) as u32
    });
    let out = run(mesh, "inside", 2, false);
    let mut counts = [0, 0];
    for t in &out.indices {
        if t.iter().all(|&v| out.positions[v as usize][2] == 0.5) {
            let blue_side = out.colors[t[0] as usize] == blue;
            counts[usize::from(blue_side)] += 1;
            for i in t.map(|v| v as usize) {
                let [u, v] = chart(out.positions[i], [0., 0., 1.]);
                assert_eq!(out.colors[i], if blue_side { blue } else { red });
                assert_eq!(out.uvs[i], [u + if blue_side { 8. } else { 0. }, v]);
            }
        }
    }
    assert_eq!(counts, [1, 1]);
}
