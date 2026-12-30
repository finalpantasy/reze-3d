//! Joint weights interpolate in the original face, even where positions
//! move inward or the output splits a vertex to keep a seam.
use reze_geom::subdiv::eval_subdiv;
use reze_types::MeshData;

fn panel() -> MeshData {
    MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]],
        normals: vec![[0., 0., 1.]; 4],
        uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        mat_slots: vec![0; 2],
        joints: vec![[41, 0, 0, 0], [115, 0, 0, 0], [u16::MAX, 0, 0, 0], [0; 4]],
        weights: vec![[1., 0., 0., 0.]; 4],
        ..Default::default()
    }
}

fn influence(mesh: &MeshData, vertex: usize, joint: u16) -> f32 {
    mesh.joints[vertex]
        .iter()
        .zip(mesh.weights[vertex])
        .filter_map(|(&j, w)| (j == joint).then_some(w))
        .sum()
}

fn check_skin(mesh: &MeshData) {
    mesh.validate().unwrap();
    assert_eq!(mesh.joints.len(), mesh.positions.len());
    assert_eq!(mesh.weights.len(), mesh.positions.len());
    for row in &mesh.weights {
        assert!((row.iter().sum::<f32>() - 1.).abs() < 1e-6);
    }
}

#[test]
fn recovered_quads_interpolate_weights_by_joint_id() {
    for n in [1, 2, 3] {
        let out = eval_subdiv(&panel(), n, &[], true).unwrap();
        check_skin(&out);
        assert_eq!(out.indices.len(), 8 * 4usize.pow(n - 1));
        for (i, &[u, v]) in out.uvs.iter().enumerate() {
            let expected = [(1. - u) * (1. - v), u * (1. - v), u * v, (1. - u) * v];
            for (joint, weight) in [41, 115, u16::MAX, 0].into_iter().zip(expected) {
                assert_eq!(influence(&out, i, joint), weight);
            }
        }
    }
}

#[test]
fn triangle_weights_follow_barycentric_coordinates() {
    let mut m = panel();
    m.indices.truncate(1);
    m.mat_slots.truncate(1);
    m.positions.pop();
    m.normals.pop();
    m.uvs.pop();
    m.joints.pop();
    m.weights.pop();
    for n in [1, 2, 3] {
        let out = eval_subdiv(&m, n, &[], true).unwrap();
        check_skin(&out);
        for (i, &[u, v]) in out.uvs.iter().enumerate() {
            for (joint, weight) in [41, 115, u16::MAX].into_iter().zip([1. - u, u - v, v]) {
                assert!((influence(&out, i, joint) - weight).abs() < 1e-6);
            }
        }
    }
}

fn split_panel() -> MeshData {
    let mut m = panel();
    for i in [0, 2] {
        m.positions.push(m.positions[i]);
        m.normals.push(m.normals[i]);
        m.uvs.push(m.uvs[i]);
        m.joints.push(m.joints[i]);
        m.weights.push(m.weights[i]);
    }
    m.indices[1] = [4, 5, 3];
    m
}

#[test]
fn weight_seams_keep_each_side_and_do_not_split_a_matching_assignment() {
    let mut m = split_panel();
    for i in [4, 5] {
        let j = m.joints[i][0];
        m.joints[i] = [2, j, j, 3];
        m.weights[i] = [0., 0.25, 0.75, 0.];
    }
    let joined = eval_subdiv(&m, 1, &[], true).unwrap();
    check_skin(&joined);
    assert_eq!(joined.indices.len(), 8);
    for i in 0..m.positions.len() {
        m.joints[i] = [if i < 3 { 41 } else { 73 }, 0, 0, 0];
        m.weights[i] = [1., 0., 0., 0.];
    }
    let out = eval_subdiv(&m, 2, &[], true).unwrap();
    check_skin(&out);
    assert_eq!(out.indices.len(), 48);
    for tri in &out.indices {
        let d = tri
            .iter()
            .map(|&i| out.uvs[i as usize][0] - out.uvs[i as usize][1])
            .sum::<f32>();
        let joint = if d > 0. { 41 } else { 73 };
        for &v in tri {
            assert_eq!(influence(&out, v as usize, joint), 1.);
        }
    }
}

fn expect_sample(m: &MeshData, uv: [f32; 2], joints: [u16; 4], weights: [f32; 4]) {
    let i = m.uvs.iter().position(|p| *p == uv).unwrap();
    assert_eq!(m.joints[i], joints);
    for (actual, expected) in m.weights[i].into_iter().zip(weights) {
        assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
    }
}

#[test]
fn five_joints_keep_the_quad_and_renormalize_its_four_strongest() {
    let mut m = panel();
    m.joints[1] = [115, 73, 0, 0];
    m.weights[1] = [0.25, 0.75, 0., 0.];
    let out = eval_subdiv(&m, 1, &[], true).unwrap();
    check_skin(&out);
    assert_eq!(out.indices.len(), 8);
    expect_sample(
        &out,
        [0.5, 0.5],
        [0, 41, 73, u16::MAX],
        [4. / 15., 4. / 15., 3. / 15., 4. / 15.],
    );
}

#[test]
fn a_triangle_can_span_more_than_four_joints() {
    let mut m = panel();
    m.indices.truncate(1);
    m.mat_slots.truncate(1);
    m.joints[..3].copy_from_slice(&[[2, 4, 0, 0], [7, 9, 0, 0], [8, 0, 0, 0]]);
    m.weights[0] = [0.75, 0.25, 0., 0.];
    m.weights[1] = [0.5, 0.5, 0., 0.];
    let out = eval_subdiv(&m, 1, &[], true).unwrap();
    check_skin(&out);
    expect_sample(
        &out,
        [2. / 3., 1. / 3.],
        [2, 7, 8, 9],
        [3. / 11., 2. / 11., 4. / 11., 2. / 11.],
    );
}

#[test]
fn tied_joints_use_smallest_ids_regardless_of_face_and_lane_order() {
    let mut m = panel();
    m.joints = vec![
        [16, 5, 4, 7],
        [9, 13, 8, 12],
        [14, 3, 1, 6],
        [11, 2, 15, 10],
    ];
    m.weights.fill([0.25; 4]);
    for _ in 0..2 {
        let out = eval_subdiv(&m, 1, &[], true).unwrap();
        check_skin(&out);
        expect_sample(&out, [0.5, 0.5], [1, 2, 3, 4], [0.25; 4]);
        expect_sample(&out, [0.5, 0.], [4, 5, 7, 8], [0.25; 4]);
        m.indices.reverse();
        for joints in &mut m.joints {
            joints.reverse();
        }
    }
}

#[test]
fn add_shared_weights_before_ranking_even_if_neither_is_large() {
    let mut m = panel();
    m.joints[0] = [98, 1, 2, 3];
    m.joints[1] = [98, 4, 5, 6];
    m.weights[..2].fill([0.1875, 0.3125, 0.25, 0.25]);
    let out = eval_subdiv(&m, 1, &[], true).unwrap();
    check_skin(&out);
    expect_sample(&out, [0.5, 0.], [1, 2, 4, 98], [0.25, 0.2, 0.25, 0.3]);
}

#[test]
fn non_unit_input_normalizes_each_vertex_before_mixing() {
    let mut m = panel();
    m.weights[0] = [f32::MAX, f32::MAX, 0., 0.];
    m.joints[0] = [41, 41, 0, 0];
    m.weights[1] = [0.125, 0., 0., 0.];
    let out = eval_subdiv(&m, 1, &[], true).unwrap();
    check_skin(&out);
    expect_sample(&out, [0.5, 0.], [41, 115, 0, 0], [0.5, 0.5, 0., 0.]);
    m.weights.fill([0.; 4]);
    let unbound = eval_subdiv(&m, 1, &[], true).unwrap();
    assert_eq!(unbound.weights, vec![[0.; 4]; unbound.positions.len()]);
}

#[test]
fn missing_or_invalid_skin_samples_are_rejected() {
    let mut m = panel();
    m.joints.pop();
    assert!(eval_subdiv(&m, 1, &[], true).is_err());
    let mut m = panel();
    m.weights.clear();
    assert!(eval_subdiv(&m, 1, &[], false).is_err());
    for bad in [-0.001, f32::NAN, f32::INFINITY] {
        let mut m = panel();
        m.weights[1][3] = bad;
        assert!(eval_subdiv(&m, 1, &[], false).is_err());
    }
}

#[test]
fn raw_mesh_subdivision_retains_rig_and_paint_together() {
    use reze_ops::GeomOp;
    let mut m = panel();
    m.colors = m.uvs.iter().map(|p| [p[0], p[1], 0.25, 1.]).collect();
    let operation = GeomOp::Subdiv {
        inner: Box::new(GeomOp::RawMesh { mesh: m }),
        levels: 2,
        preserve_uvs: true,
        creases: vec![],
    };
    let (out, _) = reze_geom::eval_geom_op(&operation, false).unwrap();
    check_skin(&out);
    assert_eq!(out.colors.len(), out.positions.len());
    for (i, &[u, v]) in out.uvs.iter().enumerate() {
        assert_eq!(out.colors[i], [u, v, 0.25, 1.]);
        assert_eq!(influence(&out, i, u16::MAX), u * v);
    }
}
