//! Copied vertices retain their rig indices and weights.
use reze_geom::{
    eval_geom_op,
    modify::apply,
    ops::{make_linear_array, make_polar_array, merge_meshes},
    primitives::make_box,
};
use reze_ops::{Axis, GeomOp, Modifier};
use reze_types::MeshData;

fn bound() -> MeshData {
    let mut mesh = make_box(1., 1., 1., [1; 3]).unwrap();
    mesh.uvs1 = mesh.uvs.clone();
    // Vertices on the two sides of a paint seam carry different joint numbers.
    for i in 0..mesh.positions.len() {
        mesh.joints.push([i as u16, 300 + i as u16, 30, 31]);
        let small = 1. / 4096.;
        mesh.weights.push([0.5, small, 0.25, 0.25 - small]);
        mesh.colors
            .push([0.5, 1., 0.25, i as f32 / mesh.positions.len() as f32]);
    }
    mesh.validate().unwrap();
    mesh
}

fn copies(out: MeshData, base: &MeshData, n: usize) {
    out.validate().unwrap();
    assert_eq!(out.positions.len(), n * base.positions.len());
    assert_eq!(out.joints, base.joints.repeat(n));
    assert_eq!(out.weights, base.weights.repeat(n));
    assert_eq!(out.colors, base.colors.repeat(n));
    assert_eq!(out.uvs1, base.uvs1.repeat(n));
}

fn raw(mesh: &MeshData) -> GeomOp {
    GeomOp::RawMesh { mesh: mesh.clone() }
}

#[test]
fn a_single_part_merge_preserves_the_binding() {
    let m = bound();
    let op = GeomOp::Merge { ops: vec![raw(&m)] };
    let (out, warnings) = eval_geom_op(&op, false).unwrap();
    assert!(warnings.is_empty());
    copies(out, &m, 1);
}

#[test]
fn joined_placements_and_reflections_keep_influences_in_vertex_order() {
    let m = bound();
    let pair = GeomOp::Placed {
        inner: Box::new(raw(&m)),
        places: vec![
            [0., 1., 0., 0., 0., 0., 1., 1., 1.],
            [3., 1., 0., 0., 0., 0., -1., 1., 1.],
        ],
    };
    let op = GeomOp::Merge {
        ops: vec![raw(&m), pair],
    };
    let (out, warnings) = eval_geom_op(&op, false).unwrap();
    assert!(warnings.is_empty());
    copies(out, &m, 3);
}

#[test]
fn arrays_and_native_copies_preserve_even_small_weights() {
    let m = bound();
    for n in [1, 74] {
        let linear = make_linear_array(&m, n, &[2., 0., 0.].map(Into::into)).unwrap();
        copies(linear, &m, n as usize);
        let polar = make_polar_array(&m, n, Axis::Z, 20., std::f64::consts::TAU, true).unwrap();
        copies(polar, &m, n as usize);
        let op = Modifier::Ring {
            count: n,
            radius: 20.0.into(),
        };
        let ring = apply(&m, None, &op, &mut Vec::new()).unwrap();
        copies(ring, &m, n as usize);
    }
}

#[test]
fn mixed_bindings_return_a_diagnostic_instead_of_inventing_influences() {
    let m = bound();
    let mut plain = m.clone();
    plain.joints.clear();
    plain.weights.clear();
    for parts in [[m.clone(), plain.clone()], [plain, m]] {
        let op = GeomOp::Merge {
            ops: parts.iter().map(raw).collect(),
        };
        let err = eval_geom_op(&op, false).unwrap_err().to_string();
        assert!(err.contains("skin"), "{err}");
        let err = merge_meshes(&parts).unwrap_err().to_string();
        assert!(err.contains("skin"), "{err}");
    }
}

#[test]
fn skin_checks_allow_missing_generated_normals_but_reject_incomplete_bindings() {
    let mut mesh = bound();
    mesh.normals.clear();
    let out = merge_meshes(std::slice::from_ref(&mesh)).unwrap();
    assert!(out.normals.is_empty());
    assert_eq!(out.joints, mesh.joints);
    assert_eq!(out.weights, mesh.weights);

    for bad in 0..3 {
        let mut mesh = bound();
        match bad {
            0 => mesh.joints.clear(),
            1 => {
                mesh.weights.pop();
            }
            _ => mesh.weights[0][0] = f32::NAN,
        }
        let err = merge_meshes(std::slice::from_ref(&mesh))
            .unwrap_err()
            .to_string();
        assert!(err.contains("skin"), "{err}");
        let op = Modifier::Ring {
            count: 5,
            radius: 3.0.into(),
        };
        assert!(apply(&mesh, None, &op, &mut Vec::new()).is_err());
    }
}
