use reze_geom::modify::{apply, is_watertight};
use reze_geom::normals_uv::apply_crease_normals;
use reze_ops::Modifier;
use reze_types::MeshData;

fn make_uv_sphere(stacks: u32, slices: u32) -> MeshData {
    let mut m = MeshData::default();
    for i in 0..=stacks {
        let v = i as f32 / stacks as f32;
        let phi = v * std::f32::consts::PI;
        let (sp, cp) = phi.sin_cos();
        for j in 0..=slices {
            let u = j as f32 / slices as f32;
            let theta = u * std::f32::consts::TAU;
            let (st, ct) = theta.sin_cos();
            let n = [sp * ct, cp, sp * st];
            m.positions.push(n);
            m.normals.push(n);
            m.uvs.push([u, v]);
        }
    }
    let row = slices + 1;
    for i in 0..stacks {
        for j in 0..slices {
            let a = i * row + j;
            let b = a + 1;
            let c = a + row;
            let d = c + 1;
            if i > 0 {
                m.indices.push([a, c, b]);
            }
            if i + 1 < stacks {
                m.indices.push([b, c, d]);
            }
        }
    }
    m.mat_slots = vec![0; m.indices.len()];
    m.closed = true;
    m
}

#[test]
fn decimate_sphere_preserves_valid_unit_normals_and_crease_parity() {
    let sphere = make_uv_sphere(32, 32);
    assert!(is_watertight(&sphere));
    let mut warnings = Vec::new();
    let out = apply(
        &sphere,
        None,
        &Modifier::Decimate {
            ratio: Some(0.25),
            triangles: None,
        },
        &mut warnings,
    )
    .unwrap();

    assert!(out.indices.len() <= sphere.indices.len() / 2);
    assert_eq!(out.positions.len(), out.normals.len());
    assert_eq!(out.positions.len(), out.uvs.len());
    for n in &out.normals {
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        assert!((len - 1.0).abs() < 1e-3, "non-unit normal {n:?}");
    }

    // Crease normals from fast single-threaded path must match bulk::crease_normals.
    let ref_mesh = apply_crease_normals(&out, 38.0).unwrap();
    assert_eq!(out.positions.len(), ref_mesh.positions.len());
    assert_eq!(out.indices.len(), ref_mesh.indices.len());
    for (a, b) in out.normals.iter().zip(&ref_mesh.normals) {
        let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        assert!(dot > 0.9999, "normal mismatch: {a:?} vs {b:?}");
    }
}

#[test]
fn decimate_rejects_bad_params_and_handles_degenerate_input_tris() {
    let mut sphere = make_uv_sphere(10, 10);
    // Inject a degenerate triangle (repeated vertex index)
    sphere.indices.push([0, 0, 1]);
    sphere.mat_slots.push(0);

    let mut warnings = Vec::new();
    let err = apply(
        &sphere,
        None,
        &Modifier::Decimate {
            ratio: Some(0.0),
            triangles: None,
        },
        &mut warnings,
    );
    assert!(err.is_err());

    let out = apply(
        &sphere,
        None,
        &Modifier::Decimate {
            ratio: None,
            triangles: Some(40),
        },
        &mut warnings,
    )
    .unwrap();
    assert!(out.indices.len() >= 4 && out.indices.len() <= 80);
}
