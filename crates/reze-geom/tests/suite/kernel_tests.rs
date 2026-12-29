use glam::DVec3;
use reze_geom::eval_geom_op;
use reze_ops::{Axis, BooleanOp, CornerRadiiInput, GeomOp, OriginMode, UvMode};
use reze_types::{MeshData, ScalarInput};
use std::collections::HashMap;

fn welded_open_edges(mesh: &MeshData) -> usize {
    welded_open_edge_list(mesh).len()
}

fn welded_open_edge_list(mesh: &MeshData) -> Vec<([i64; 3], [i64; 3], usize)> {
    let quant = |p: [f32; 3]| -> [i64; 3] {
        [
            (p[0] as f64 * 1e5).round() as i64,
            (p[1] as f64 * 1e5).round() as i64,
            (p[2] as f64 * 1e5).round() as i64,
        ]
    };
    let mut counts: HashMap<([i64; 3], [i64; 3]), usize> = HashMap::new();
    for tri in &mesh.indices {
        let q = [
            quant(mesh.positions[tri[0] as usize]),
            quant(mesh.positions[tri[1] as usize]),
            quant(mesh.positions[tri[2] as usize]),
        ];
        for k in 0..3 {
            let a = q[k];
            let b = q[(k + 1) % 3];
            if a != b {
                let key = if a < b { (a, b) } else { (b, a) };
                *counts.entry(key).or_insert(0) += 1;
            }
        }
    }
    counts
        .into_iter()
        .filter(|(_, c)| *c != 2)
        .map(|((a, b), c)| (a, b, c))
        .collect()
}

fn degenerate_tri_count(mesh: &MeshData) -> usize {
    let (mn, mx) = mesh.bounds();
    let diag = DVec3::new(
        (mx[0] - mn[0]) as f64,
        (mx[1] - mn[1]) as f64,
        (mx[2] - mn[2]) as f64,
    )
    .length()
    .max(1e-6);
    let min_alt = 1e-6 * diag;
    let mut deg = 0;
    for tri in &mesh.indices {
        let a = DVec3::from_array(mesh.positions[tri[0] as usize].map(|v| v as f64));
        let b = DVec3::from_array(mesh.positions[tri[1] as usize].map(|v| v as f64));
        let c = DVec3::from_array(mesh.positions[tri[2] as usize].map(|v| v as f64));
        let max_e = (b - a).length().max((c - b).length()).max((a - c).length());
        let alt = if max_e > 0.0 {
            (b - a).cross(c - a).length() / max_e
        } else {
            0.0
        };
        if max_e == 0.0 || alt < min_alt {
            deg += 1;
        }
    }
    deg
}

#[test]
fn test_cone_min_segs() {
    let op = GeomOp::Cylinder {
        r: ScalarInput::Number(0.5),
        h: ScalarInput::Number(1.0),
        segs: 3,
    };
    let (mesh, _) = eval_geom_op(&op, true).expect("cylinder segs=3");
    // 3 * 2 side tris + 3 bottom cap tris + 3 top cap tris = 12
    assert_eq!(mesh.indices.len(), 12);
    assert!(mesh.signed_volume() > 0.0);
}

#[test]
fn test_sphere_min_segs() {
    let op = GeomOp::Sphere {
        r: ScalarInput::Number(1.0),
        segs: 4,
    };
    let (mesh, _) = eval_geom_op(&op, true).expect("sphere segs=4");
    // Clamped to lon_segs=6, lat_segs=4: 6 south + 2*6*2 middle + 6 north = 36 tris
    assert_eq!(mesh.indices.len(), 36);
    assert!(mesh.signed_volume() > 0.0);
}

#[test]
fn test_taper_min_scale() {
    let op = GeomOp::Taper {
        inner: Box::new(GeomOp::Box {
            w: ScalarInput::Number(2.0),
            h: ScalarInput::Number(2.0),
            d: ScalarInput::Number(2.0),
            segs: [1, 1, 1],
        }),
        axis: Axis::Y,
        factor: -2.0,
        range: None,
    };
    let (mesh, _) = eval_geom_op(&op, true).expect("taper");
    let top_max_x = mesh
        .positions
        .iter()
        .filter(|p| p[1] > 0.9)
        .map(|p| p[0].abs())
        .fold(0.0f32, f32::max);
    assert!(
        (top_max_x - 0.01).abs() < 1e-4,
        "expected min taper scale 0.01 at top, got {top_max_x}"
    );
}

#[test]
fn test_lug_bolt_cap_normals_and_winding() {
    let op = GeomOp::CreaseNormals {
        inner: Box::new(GeomOp::Transform {
            inner: Box::new(GeomOp::Cylinder {
                r: ScalarInput::Number(0.01),
                h: ScalarInput::Number(0.022),
                segs: 6,
            }),
            translation: [
                ScalarInput::Number(0.0),
                ScalarInput::Number(0.0),
                ScalarInput::Number(0.0),
            ],
            rotation: [
                ScalarInput::Number(0.0),
                ScalarInput::Number(0.0),
                ScalarInput::Text("90 deg".into()),
            ],
            scale: [1.0, 1.0, 1.0],
        }),
        angle_deg: 35.0,
    };
    let (mesh, _) = eval_geom_op(&op, true).expect("lug_bolt");
    assert!(mesh.signed_volume() > 0.0, "lug bolt volume must be > 0");
    for (ti, tri) in mesh.indices.iter().enumerate() {
        let a = DVec3::from_array(mesh.positions[tri[0] as usize].map(|v| v as f64));
        let b = DVec3::from_array(mesh.positions[tri[1] as usize].map(|v| v as f64));
        let c = DVec3::from_array(mesh.positions[tri[2] as usize].map(|v| v as f64));
        let fnrm = (b - a).cross(c - a).normalize_or_zero();
        assert!(fnrm.length_squared() > 0.5, "degenerate tri {ti}");
        for &vi in tri {
            let vn = DVec3::from_array(mesh.normals[vi as usize].map(|v| v as f64));
            assert!(
                (vn.length() - 1.0).abs() <= 1e-4,
                "non-unit normal at v={vi}"
            );
            assert!(
                vn.dot(fnrm) > 0.1,
                "inverted vertex normal at tri {ti} v={vi}: vn={vn:?}, fn={fnrm:?}"
            );
        }
    }
}

#[test]
fn test_metamorphic_and_core_ops() {
    // 1. Scale invariance: 2x box has 8x volume
    let b1 = GeomOp::Box {
        w: ScalarInput::Number(1.0),
        h: ScalarInput::Number(1.0),
        d: ScalarInput::Number(1.0),
        segs: [1, 1, 1],
    };
    let b2 = GeomOp::Box {
        w: ScalarInput::Number(2.0),
        h: ScalarInput::Number(2.0),
        d: ScalarInput::Number(2.0),
        segs: [1, 1, 1],
    };
    let (m1, _) = eval_geom_op(&b1, true).unwrap();
    let (m2, _) = eval_geom_op(&b2, true).unwrap();
    assert!(((m2.signed_volume() / m1.signed_volume()) - 8.0).abs() < 1e-5);

    // 2. Mirror preserves positive outward volume
    let mir = GeomOp::Mirror {
        inner: Box::new(b1.clone()),
        axis: Axis::X,
    };
    let (mmir, _) = eval_geom_op(&mir, true).unwrap();
    assert!((mmir.signed_volume() - m1.signed_volume()).abs() < 1e-5);

    // 3. Bishop-frame 3D tube closed positive volume
    let tube = GeomOp::Tube {
        path: vec![
            [0.0.into(), 0.0.into(), 0.0.into()],
            [0.0.into(), 0.2.into(), 0.0.into()],
            [0.15.into(), 0.35.into(), 0.1.into()],
            [0.3.into(), 0.4.into(), 0.25.into()],
        ],
        radii: vec![0.03.into(), 0.025.into(), 0.02.into(), 0.02.into()],
        radial_segs: 12,
        cap_ends: true,
    };
    let (mtube, _) = eval_geom_op(&tube, true).unwrap();
    assert!(mtube.signed_volume() > 0.0);

    // 4. Extrude profile with hole + UV projection
    let ext = GeomOp::ProjectUv {
        inner: Box::new(GeomOp::ExtrudeProfile {
            outer: vec![
                [(-0.5).into(), (-0.5).into()],
                [0.5.into(), (-0.5).into()],
                [0.5.into(), 0.5.into()],
                [(-0.5).into(), 0.5.into()],
            ],
            holes: vec![vec![
                [(-0.2).into(), (-0.2).into()],
                [0.2.into(), (-0.2).into()],
                [0.2.into(), 0.2.into()],
                [(-0.2).into(), 0.2.into()],
            ]],
            depth: 0.2.into(),
        }),
        mode: UvMode::Box,
        scale: 1.0,
    };
    let (mext, _) = eval_geom_op(&ext, true).unwrap();
    assert!(mext.signed_volume() > 0.0);
    assert!(mext.uvs.iter().all(|uv| uv[0].is_finite() && uv[1].is_finite()));
}

#[test]
fn test_box_pro_corner_radii_and_rim_bevel() {
    let op_uniform = GeomOp::BoxPro {
        w: ScalarInput::Number(0.4),
        h: ScalarInput::Number(0.2),
        d: ScalarInput::Number(0.3),
        segs: [1, 1, 1],
        corner_radii: Some(CornerRadiiInput::Uniform(ScalarInput::Text("20 mm".into()))),
        rim_bevel: Some(ScalarInput::Text("8 mm".into())),
        origin: OriginMode::Center,
    };
    let (m_uni, w_uni) = eval_geom_op(&op_uniform, true).expect("box_pro uniform");
    assert!(w_uni.is_empty(), "unexpected warnings: {w_uni:?}");
    let open_u = welded_open_edge_list(&m_uni);
    assert!(open_u.is_empty(), "non-manifold/open edges: {open_u:?}");
    assert_eq!(degenerate_tri_count(&m_uni), 0);
    assert!(m_uni.signed_volume() > 0.0);

    let op_per_corner = GeomOp::BoxPro {
        w: ScalarInput::Number(0.4),
        h: ScalarInput::Number(0.2),
        d: ScalarInput::Number(0.3),
        segs: [1, 1, 1],
        corner_radii: Some(CornerRadiiInput::PerCorner([
            ScalarInput::Text("10 mm".into()),
            ScalarInput::Text("25 mm".into()),
            ScalarInput::Text("15 mm".into()),
            ScalarInput::Text("5 mm".into()),
        ])),
        rim_bevel: Some(ScalarInput::Text("6 mm".into())),
        origin: OriginMode::Base,
    };
    let (m_pc, _) = eval_geom_op(&op_per_corner, true).expect("box_pro per-corner");
    assert_eq!(welded_open_edges(&m_pc), 0);
    assert_eq!(degenerate_tri_count(&m_pc), 0);
    assert!(m_pc.signed_volume() > 0.0);
    let (mn, _) = m_pc.bounds();
    assert!((mn[1] as f64).abs() < 1e-5, "Base origin min_y={}", mn[1]);
}

#[test]
fn test_extrude_profile_pro_rim_bevel() {
    let op = GeomOp::ExtrudeProfilePro {
        outer: vec![
            [(-0.2).into(), (-0.15).into()],
            [0.2.into(), (-0.15).into()],
            [0.2.into(), 0.15.into()],
            [(-0.2).into(), 0.15.into()],
        ],
        holes: vec![],
        depth: ScalarInput::Number(0.1),
        rim_bevel: Some(ScalarInput::Text("5 mm".into())),
        bevel_segs: 2,
        origin: OriginMode::Center,
    };
    let (mesh, _) = eval_geom_op(&op, true).expect("extrude_profile_pro rim_bevel");
    assert_eq!(welded_open_edges(&mesh), 0);
    assert_eq!(degenerate_tri_count(&mesh), 0);
    assert!(mesh.signed_volume() > 0.0);
}

#[test]
fn test_bevel_clean_and_clamped_warning() {
    let box_op = GeomOp::Box {
        w: ScalarInput::Number(0.2),
        h: ScalarInput::Number(0.2),
        d: ScalarInput::Number(0.2),
        segs: [1, 1, 1],
    };
    let clean = GeomOp::Bevel {
        inner: Box::new(box_op.clone()),
        width: ScalarInput::Text("15 mm".into()),
        segments: 2,
        angle_threshold_deg: 30.0,
    };
    let (mc, wc) = eval_geom_op(&clean, true).expect("clean bevel");
    assert!(wc.is_empty(), "unexpected warnings on clean bevel: {wc:?}");
    assert_eq!(welded_open_edges(&mc), 0);
    assert_eq!(degenerate_tri_count(&mc), 0);
    assert!(mc.signed_volume() > 0.0 && mc.signed_volume() < 0.008);

    // Excessive bevel width on 0.2m box must clamp and emit explicit BevelWarning
    let clamped = GeomOp::Bevel {
        inner: Box::new(box_op),
        width: ScalarInput::Text("450 mm".into()),
        segments: 1,
        angle_threshold_deg: 30.0,
    };
    let (mcl, wcl) = eval_geom_op(&clamped, true).expect("clamped bevel");
    assert!(
        wcl.iter().any(|w| w.contains("BevelWarning")),
        "expected BevelWarning when clamping oversized bevel, got {wcl:?}"
    );
    assert_eq!(welded_open_edges(&mcl), 0);
    assert!(mcl.signed_volume() > 0.0);
}

#[test]
fn test_boolean_csg_union_difference_intersection_and_fail_closed() {
    let lhs = GeomOp::Box {
        w: ScalarInput::Number(0.4),
        h: ScalarInput::Number(0.2),
        d: ScalarInput::Number(0.4),
        segs: [1, 1, 1],
    };
    let rhs = GeomOp::Cylinder {
        r: ScalarInput::Number(0.1),
        h: ScalarInput::Number(0.3),
        segs: 16,
    };
    let (m_lhs, _) = eval_geom_op(&lhs, true).unwrap();
    let (m_rhs, _) = eval_geom_op(&rhs, true).unwrap();

    for (kind, min_v, max_v) in [
        (BooleanOp::Difference, 0.0, m_lhs.signed_volume()),
        (BooleanOp::Union, m_lhs.signed_volume(), m_lhs.signed_volume() + m_rhs.signed_volume()),
        (BooleanOp::Intersection, 0.0, m_rhs.signed_volume()),
    ] {
        let op = GeomOp::Boolean {
            kind,
            lhs: Box::new(lhs.clone()),
            rhs: Box::new(rhs.clone()),
        };
        let (res, _) = eval_geom_op(&op, true).unwrap_or_else(|e| panic!("{kind:?} failed: {e}"));
        assert_eq!(welded_open_edges(&res), 0, "{kind:?} not watertight");
        assert_eq!(degenerate_tri_count(&res), 0, "{kind:?} has degenerate tris");
        let vol = res.signed_volume();
        assert!(
            vol > min_v && vol < max_v,
            "{kind:?} volume {vol} outside ({min_v}, {max_v})"
        );
    }

    // Open-shell operand must fail closed
    let mut open_mesh = m_lhs.clone();
    open_mesh.indices.pop();
    open_mesh.mat_slots.pop();
    open_mesh.closed = false;
    let bad_csg = GeomOp::Boolean {
        kind: BooleanOp::Difference,
        lhs: Box::new(GeomOp::RawMesh { mesh: open_mesh }),
        rhs: Box::new(rhs),
    };
    assert!(
        eval_geom_op(&bad_csg, true).is_err(),
        "boolean on open shell must fail closed"
    );
}

#[test]
fn test_bevel_fails_closed_on_open_and_non_manifold_meshes() {
    let box_op = GeomOp::Box {
        w: ScalarInput::Number(0.2),
        h: ScalarInput::Number(0.2),
        d: ScalarInput::Number(0.2),
        segs: [1, 1, 1],
    };
    let (base, _) = eval_geom_op(&box_op, true).unwrap();

    // Open mesh (drop 1 triangle -> boundary edges) must fail closed
    let mut open_mesh = base.clone();
    open_mesh.indices.pop();
    open_mesh.mat_slots.pop();
    open_mesh.closed = false;
    let bevel_open = GeomOp::Bevel {
        inner: Box::new(GeomOp::RawMesh { mesh: open_mesh }),
        width: ScalarInput::Text("5 mm".into()),
        segments: 1,
        angle_threshold_deg: 30.0,
    };
    assert!(
        eval_geom_op(&bevel_open, false).is_err(),
        "bevel on open mesh must fail closed"
    );

    // Non-manifold mesh (extra fin triangle sharing an edge -> 3 incident faces) must fail closed
    let mut non_manifold = base;
    let fin_v = non_manifold.positions.len() as u32;
    non_manifold.positions.push([0.0, 0.3, 0.0]);
    non_manifold.normals.push([0.0, 1.0, 0.0]);
    non_manifold.uvs.push([0.5, 0.5]);
    let e0 = non_manifold.indices[0][0];
    let e1 = non_manifold.indices[0][1];
    non_manifold.indices.push([e0, e1, fin_v]);
    non_manifold.mat_slots.push(0);
    let bevel_nm = GeomOp::Bevel {
        inner: Box::new(GeomOp::RawMesh { mesh: non_manifold }),
        width: ScalarInput::Text("5 mm".into()),
        segments: 1,
        angle_threshold_deg: 30.0,
    };
    assert!(
        eval_geom_op(&bevel_nm, true).is_err(),
        "bevel on non-manifold mesh must fail closed"
    );
}

fn welded_inconsistent_winding_edges(mesh: &MeshData) -> usize {
    let quant = |p: [f32; 3]| -> [i64; 3] {
        [
            (p[0] as f64 * 1e5).round() as i64,
            (p[1] as f64 * 1e5).round() as i64,
            (p[2] as f64 * 1e5).round() as i64,
        ]
    };
    let mut edges: HashMap<([i64; 3], [i64; 3]), Vec<([i64; 3], [i64; 3])>> = HashMap::new();
    for tri in &mesh.indices {
        let q = [
            quant(mesh.positions[tri[0] as usize]),
            quant(mesh.positions[tri[1] as usize]),
            quant(mesh.positions[tri[2] as usize]),
        ];
        for k in 0..3 {
            let u = q[k];
            let v = q[(k + 1) % 3];
            if u != v {
                let key = if u < v { (u, v) } else { (v, u) };
                edges.entry(key).or_default().push((u, v));
            }
        }
    }
    edges
        .values()
        .filter(|dirs| dirs.len() == 2 && dirs[0] == dirs[1])
        .count()
}

#[test]
fn test_boolean_union_then_bevel_manifold_and_consistent_winding() {
    let b1 = GeomOp::Box {
        w: ScalarInput::Number(0.2),
        h: ScalarInput::Number(0.2),
        d: ScalarInput::Number(0.2),
        segs: [1, 1, 1],
    };
    let b2 = GeomOp::Transform {
        inner: Box::new(GeomOp::Box {
            w: ScalarInput::Number(0.16),
            h: ScalarInput::Number(0.16),
            d: ScalarInput::Number(0.16),
            segs: [1, 1, 1],
        }),
        translation: [
            ScalarInput::Number(0.08),
            ScalarInput::Number(0.04),
            ScalarInput::Number(0.0),
        ],
        rotation: [0.0.into(), 0.0.into(), 0.0.into()],
        scale: [1.0, 1.0, 1.0],
    };
    let csg_union = GeomOp::Boolean {
        kind: BooleanOp::Union,
        lhs: Box::new(b1),
        rhs: Box::new(b2),
    };
    let beveled = GeomOp::Bevel {
        inner: Box::new(csg_union),
        width: ScalarInput::Text("3 mm".into()),
        segments: 1,
        angle_threshold_deg: 30.0,
    };
    let (mesh, _) = eval_geom_op(&beveled, true).expect("Boolean Union -> Bevel");
    assert_eq!(welded_open_edges(&mesh), 0, "open edges after Union -> Bevel");
    assert_eq!(
        welded_inconsistent_winding_edges(&mesh),
        0,
        "inconsistent winding edges after Union -> Bevel"
    );
    assert_eq!(degenerate_tri_count(&mesh), 0);
    assert!(mesh.signed_volume() > 0.0);
}

#[test]
fn test_boolean_micro_scale_1e_5_succeeds() {
    let lhs = GeomOp::Box {
        w: ScalarInput::Number(2e-5),
        h: ScalarInput::Number(1e-5),
        d: ScalarInput::Number(2e-5),
        segs: [1, 1, 1],
    };
    let rhs = GeomOp::Cylinder {
        r: ScalarInput::Number(0.5e-5),
        h: ScalarInput::Number(2e-5),
        segs: 12,
    };
    let diff = GeomOp::Boolean {
        kind: BooleanOp::Difference,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
    };
    let (mesh, _) = eval_geom_op(&diff, true).expect("1e-5 m boolean difference must succeed");
    assert!(!mesh.indices.is_empty());
    assert!(mesh.signed_volume() > 0.0);
    // Scale-aware quantization at 1e10 (~1e-5 * 1e5) for 1e-5 m geometry
    let mut counts: HashMap<([i64; 3], [i64; 3]), usize> = HashMap::new();
    let q = |p: [f32; 3]| -> [i64; 3] {
        [
            (p[0] as f64 * 1e10).round() as i64,
            (p[1] as f64 * 1e10).round() as i64,
            (p[2] as f64 * 1e10).round() as i64,
        ]
    };
    for tri in &mesh.indices {
        let qs = [
            q(mesh.positions[tri[0] as usize]),
            q(mesh.positions[tri[1] as usize]),
            q(mesh.positions[tri[2] as usize]),
        ];
        for k in 0..3 {
            let a = qs[k];
            let b = qs[(k + 1) % 3];
            if a != b {
                let key = if a < b { (a, b) } else { (b, a) };
                *counts.entry(key).or_insert(0) += 1;
            }
        }
    }
    assert_eq!(counts.values().filter(|&&c| c != 2).count(), 0);
}
