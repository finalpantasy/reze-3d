use glam::DVec3;
use reze_geom::eval_geom_op;
use reze_ops::{BooleanOp, GeomOp};
use reze_types::{MeshData, ScalarInput};
use std::collections::HashMap;

fn check_manifold_watertight(mesh: &MeshData, label: &str) {
    assert!(mesh.closed, "{label}: mesh.closed must be true");
    assert!(!mesh.indices.is_empty(), "{label}: empty indices");
    let vol = mesh.signed_volume();
    assert!(vol > 0.0, "{label}: signed_volume {vol} <= 0");

    let (mn, mx) = mesh.bounds();
    let diag = DVec3::new(
        (mx[0] - mn[0]) as f64,
        (mx[1] - mn[1]) as f64,
        (mx[2] - mn[2]) as f64,
    )
    .length()
    .max(1e-6);
    let inv = (1e5 / diag).clamp(1e4, 1e9);

    let q = |p: [f32; 3]| -> [i64; 3] {
        [
            (p[0] as f64 * inv).round() as i64,
            (p[1] as f64 * inv).round() as i64,
            (p[2] as f64 * inv).round() as i64,
        ]
    };

    let mut edges: HashMap<([i64; 3], [i64; 3]), Vec<([i64; 3], [i64; 3])>> =
        HashMap::with_capacity(mesh.indices.len() * 2);

    for tri in &mesh.indices {
        let qs = [
            q(mesh.positions[tri[0] as usize]),
            q(mesh.positions[tri[1] as usize]),
            q(mesh.positions[tri[2] as usize]),
        ];
        for k in 0..3 {
            let u = qs[k];
            let v = qs[(k + 1) % 3];
            assert_ne!(u, v, "{label}: collapsed edge in triangle");
            let key = if u < v { (u, v) } else { (v, u) };
            edges.entry(key).or_default().push((u, v));
        }
    }

    let mut open = 0usize;
    let mut non_manifold = 0usize;
    let mut bad_winding = 0usize;
    for dirs in edges.values() {
        match dirs.len() {
            1 => open += 1,
            2 => {
                if dirs[0] == dirs[1] {
                    bad_winding += 1;
                }
            }
            _ => non_manifold += 1,
        }
    }
    assert_eq!(open, 0, "{label}: {open} open welded boundary edges");
    assert_eq!(non_manifold, 0, "{label}: {non_manifold} non-manifold edges");
    assert_eq!(bad_winding, 0, "{label}: {bad_winding} inconsistent winding edges");
}

#[test]
fn csg_100k_tri_local_cut_boundary_1ring_manifold() {
    // Sphere segs=320 produces 2 * 320 * (160 - 1) = 101,760 triangles.
    let lhs = GeomOp::Sphere {
        r: ScalarInput::Number(1.0),
        segs: 320,
    };
    let rhs = GeomOp::Transform {
        inner: Box::new(GeomOp::Cylinder {
            r: ScalarInput::Number(0.22),
            h: ScalarInput::Number(0.8),
            segs: 24,
        }),
        translation: [
            ScalarInput::Number(0.85),
            ScalarInput::Number(0.0),
            ScalarInput::Number(0.0),
        ],
        rotation: [0.0.into(), 0.0.into(), 0.0.into()],
        scale: [1.0, 1.0, 1.0],
    };

    let (m_lhs, _) = eval_geom_op(&lhs, true).unwrap();
    assert!(
        m_lhs.indices.len() >= 100_000,
        "expected >= 100k tris, got {}",
        m_lhs.indices.len()
    );

    let (res_diff, _) = eval_geom_op(
        &GeomOp::Boolean {
            kind: BooleanOp::Difference,
            lhs: Box::new(lhs.clone()),
            rhs: Box::new(rhs.clone()),
        },
        true,
    )
    .expect("100k-tri Boolean Difference");
    check_manifold_watertight(&res_diff, "100k_diff");
    assert!(res_diff.signed_volume() < m_lhs.signed_volume());

    let (res_union, _) = eval_geom_op(
        &GeomOp::Boolean {
            kind: BooleanOp::Union,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        },
        true,
    )
    .expect("100k-tri Boolean Union");
    check_manifold_watertight(&res_union, "100k_union");
    assert!(res_union.signed_volume() > m_lhs.signed_volume());
}

#[test]
fn csg_nested_hollow_difference_preserves_inner_shell() {
    // Build a hollow box: outer 2.0^3 (V = 8.0) minus inner 1.4^3 (V = 2.744) => V = 5.256
    let outer = GeomOp::Box {
        w: 2.0.into(),
        h: 2.0.into(),
        d: 2.0.into(),
        segs: [2, 2, 2],
    };
    let inner = GeomOp::Box {
        w: 1.4.into(),
        h: 1.4.into(),
        d: 1.4.into(),
        segs: [1, 1, 1],
    };
    let hollow = GeomOp::Boolean {
        kind: BooleanOp::Difference,
        lhs: Box::new(outer),
        rhs: Box::new(inner),
    };
    let (m_hollow, _) = eval_geom_op(&hollow, true).expect("hollow shell");
    check_manifold_watertight(&m_hollow, "hollow_shell");
    let v_hollow = m_hollow.signed_volume();
    assert!(
        (v_hollow - (8.0 - 1.4_f64.powi(3))).abs() < 1e-2,
        "hollow volume {v_hollow} != 5.256"
    );

    // Case 1: Local notch cutting ONLY the +X outer wall (x in [0.75, 1.15]), never touching inner cavity (x <= 0.70).
    // Connected-component far classification MUST preserve the disconnected inner cavity shell!
    let local_notch = GeomOp::Transform {
        inner: Box::new(GeomOp::Box {
            w: 0.4.into(),
            h: 0.4.into(),
            d: 0.4.into(),
            segs: [1, 1, 1],
        }),
        translation: [0.95.into(), 0.0.into(), 0.0.into()],
        rotation: [0.0.into(), 0.0.into(), 0.0.into()],
        scale: [1.0, 1.0, 1.0],
    };
    let notched_hollow = GeomOp::Boolean {
        kind: BooleanOp::Difference,
        lhs: Box::new(GeomOp::RawMesh {
            mesh: m_hollow.clone(),
        }),
        rhs: Box::new(local_notch),
    };
    let (m_notched, _) = eval_geom_op(&notched_hollow, true).expect("notched hollow shell");
    check_manifold_watertight(&m_notched, "notched_hollow");
    // Expected cut volume inside x in [0.75, 1.0] * 0.4 * 0.4 = 0.25 * 0.16 = 0.04 => V ≈ 5.216
    let v_notched = m_notched.signed_volume();
    assert!(
        (v_notched - (v_hollow - 0.04)).abs() < 0.02,
        "inner hollow cavity lost or wrong volume! got {v_notched}, expected ~{}",
        v_hollow - 0.04
    );

    // Case 2: Through-bore cutting completely through outer wall + inner cavity
    let through_bore = GeomOp::Transform {
        inner: Box::new(GeomOp::Cylinder {
            r: 0.15.into(),
            h: 2.4.into(),
            segs: 16,
        }),
        translation: [0.0.into(), 0.0.into(), 0.0.into()],
        rotation: [0.0.into(), 0.0.into(), "90 deg".into()],
        scale: [1.0, 1.0, 1.0],
    };
    let bored_hollow = GeomOp::Boolean {
        kind: BooleanOp::Difference,
        lhs: Box::new(GeomOp::RawMesh { mesh: m_hollow }),
        rhs: Box::new(through_bore),
    };
    let (m_bored, _) = eval_geom_op(&bored_hollow, true).expect("through-bored hollow shell");
    check_manifold_watertight(&m_bored, "bored_hollow");
    assert!(m_bored.signed_volume() < v_hollow);
}

#[test]
fn unwrap_uv_geom_op_validates_and_preserves_closed_manifold() {
    let op = GeomOp::UnwrapUv {
        inner: Box::new(GeomOp::Box {
            w: 0.5.into(),
            h: 0.3.into(),
            d: 0.4.into(),
            segs: [1, 1, 1],
        }),
        angle_threshold_deg: 45.0,
        tex_size: 512,
        padding_px: 4,
        hidden: false,
        marked: false,
    };
    let (mesh, _) = eval_geom_op(&op, true).expect("GeomOp::UnwrapUv");
    check_manifold_watertight(&mesh, "unwrap_uv_box");
    assert!(mesh
        .uvs
        .iter()
        .all(|uv| uv[0].is_finite() && uv[1].is_finite() && (0.0..=1.0).contains(&uv[0]) && (0.0..=1.0).contains(&uv[1])));
}

#[test]
fn radial_uv_is_centred_on_the_parts_own_axis_wherever_it_sits() {
    let part: GeomOp = serde_json::from_str(
        r#"{"op":"project_uv","mode":"radial_x","inner":{"op":"transform","translation":[1.0,0.5,1.7],"rotation":[0,0,"90 deg"],"scale":[1,1,1],"inner":{"op":"lathe","profile":[[0,-0.05],[0.2,-0.05],[0.2,0.05],[0,0.05],[0,-0.05]],"segs":48,"angle":"360 deg","cap_ends":true}}}"#,
    )
    .expect("radial_x parses");
    let (mesh, _) = eval_geom_op(&part, true).expect("radial project_uv");
    mesh.validate().expect("valid");
    let mut widest = 0.0f32;
    for (p, uv) in mesh.positions.iter().zip(&mesh.uvs) {
        let r = (p[1] - 0.5).hypot(p[2] - 1.7);
        let ruv = (uv[0] - 0.5).hypot(uv[1] - 0.5);
        assert!((ruv - r / 0.2 * 0.5).abs() < 1e-4, "uv radius follows part radius");
        widest = widest.max(ruv);
    }
    assert!((widest - 0.5).abs() < 1e-4);
}
