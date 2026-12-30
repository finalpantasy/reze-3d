//! A bevel keeps every strip and cap bound to the original corner.
use reze_geom::{bevel::bevel_mesh, eval_geom_op};
use reze_ops::GeomOp;
use reze_types::MeshData;

fn cube(segs: u32) -> MeshData {
    let op = GeomOp::Box {
        w: 1.0.into(),
        h: 1.0.into(),
        d: 1.0.into(),
        segs: [segs; 3],
    };
    let (mut m, _) = eval_geom_op(&op, true).unwrap();
    for &p in &m.positions {
        m.joints.push([1, 3, 5, 7]);
        m.weights.push(weights(p));
    }
    m.validate().unwrap();
    m
}

fn weights(p: [f32; 3]) -> [f32; 4] {
    let [x, y, z] = p.map(|x| if x > 0. { 0.25 } else { 0.125 });
    [x, y, z, 1. - x - y - z]
}

fn bevel(m: &MeshData, steps: u32) -> MeshData {
    bevel_mesh(m, 0.02, steps, 30., &mut Vec::new()).unwrap()
}

fn check(m: &MeshData) {
    m.validate().unwrap();
    assert_eq!(m.joints.len(), m.positions.len());
    assert_eq!(m.weights.len(), m.positions.len());
    for (i, &p) in m.positions.iter().enumerate() {
        assert_eq!(m.joints[i], [1, 3, 5, 7]);
        assert_eq!(m.weights[i], weights(p), "{p:?}");
    }
}

#[test]
fn bevel_steps_keep_every_corner_weight_through_paint_and_normal_splits() {
    let mut m = cube(1);
    m.colors = m
        .normals
        .iter()
        .map(|n| [n[0].abs(), n[1].abs(), n[2].abs(), 0.75])
        .collect();
    for steps in [1, 2, 5] {
        let out = bevel(&m, steps);
        assert!(out.indices.len() > m.indices.len());
        assert_eq!(out.colors.len(), out.positions.len());
        check(&out);
    }
}

#[test]
fn raw_mesh_recipe_keeps_the_influences_of_each_beveled_corner() {
    let m = cube(1);
    let op = GeomOp::Bevel {
        inner: Box::new(GeomOp::RawMesh { mesh: m }),
        width: 0.02.into(),
        segments: 3,
        angle_threshold_deg: 30.,
    };
    let out = eval_geom_op(&op, true).unwrap().0;
    check(&out);
}

#[test]
fn an_unchanged_bevel_keeps_the_original_skin() {
    let m = cube(1);
    let out = bevel_mesh(&m, 0.02, 2, 120., &mut Vec::new()).unwrap();
    assert_eq!(out.joints, m.joints);
    assert_eq!(out.weights, m.weights);
}

#[test]
fn equivalent_joint_order_on_a_split_corner_does_not_prevent_a_bevel() {
    let mut m = cube(1);
    m.joints[0].swap(0, 3);
    m.weights[0].swap(0, 3);
    let out = bevel(&m, 3);
    assert_eq!(out.joints.len(), out.positions.len());
    for (i, &p) in out.positions.iter().enumerate() {
        for (j, joint) in [1, 3, 5, 7].into_iter().enumerate() {
            let k = out.joints[i].iter().position(|&v| v == joint).unwrap();
            assert_eq!(out.weights[i][k], weights(p)[j]);
        }
    }
}

#[test]
fn ambiguous_or_incomplete_skin_is_reported_instead_of_discarded() {
    let mut m = cube(1);
    m.joints[0][1] = 9;
    let err = bevel_mesh(&m, 0.02, 2, 30., &mut Vec::new()).unwrap_err();
    assert!(err.message.contains("weight"), "{err:?}");
    for side in [0, 1] {
        let mut m = cube(1);
        if side == 0 {
            m.joints.pop();
        } else {
            m.weights.clear();
        }
        assert!(bevel_mesh(&m, 0.02, 2, 30., &mut Vec::new()).is_err());
    }
}

#[test]
fn a_flat_face_keeps_an_interior_bone_control_near_its_rim() {
    let mut m = cube(1);
    let [a, b, c] = m.indices[0];
    let v = m.positions.len() as u32;
    let [p, q, r] = [a, b, c].map(|i| m.positions[i as usize]);
    let at = std::array::from_fn(|k| p[k] + ((q[k] - p[k]) + (r[k] - p[k])) * 0.001);
    m.positions.push(at);
    m.normals.push(m.normals[a as usize]);
    m.uvs.push([0.; 2]);
    m.joints.push([12, 0, 0, 0]);
    m.weights.push([1., 0., 0., 0.]);
    m.indices[0] = [a, b, v];
    m.indices.extend([[b, c, v], [c, a, v]]);
    m.mat_slots.extend([0, 0]);
    m.validate().unwrap();
    let out = bevel(&m, 2);
    out.validate().unwrap();
    assert!(out.indices.iter().flatten().any(|&i| {
        out.positions[i as usize] == at
            && out.joints[i as usize][0] == 12
            && out.weights[i as usize][0] == 1.
    }));
}

#[test]
fn a_shared_row_keeps_a_small_positive_weight_and_ignores_unused_slots() {
    let mut m = cube(2);
    m.weights.fill([0.25, 0.75, 1e-20, 0.]);
    m.joints[0][3] = 81;
    let out = bevel(&m, 4);
    out.validate().unwrap();
    assert_eq!(out.weights.len(), out.positions.len());
    for (j, w) in out.joints.iter().zip(&out.weights) {
        assert_eq!(j[2], 5);
        assert_eq!(*w, [0.25, 0.75, 1e-20, 0.]);
    }
}
