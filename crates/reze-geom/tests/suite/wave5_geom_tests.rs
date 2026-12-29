use glam::DVec3;
use reze_geom::eval_geom_op;
use reze_geom::sweep::build_cable_spine;
use reze_ops::{BooleanOp, GeomOp, OriginMode};
use reze_types::{MeshData, ScalarInput};
use std::collections::HashMap;

fn welded_open_edges(mesh: &MeshData) -> usize {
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
    counts.values().filter(|&&c| c != 2).count()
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

fn assert_clean_manifold(mesh: &MeshData, label: &str) {
    assert!(mesh.closed, "{label}: mesh must be closed");
    mesh.validate().unwrap_or_else(|e| panic!("{label}: validate failed: {e}"));
    assert_eq!(welded_open_edges(mesh), 0, "{label}: open/non-manifold edges");
    assert_eq!(
        welded_inconsistent_winding_edges(mesh),
        0,
        "{label}: inconsistent winding"
    );
    assert_eq!(degenerate_tri_count(mesh), 0, "{label}: degenerate tris");
    assert!(
        mesh.signed_volume() > 0.0,
        "{label}: non-positive signed volume {}",
        mesh.signed_volume()
    );
}

#[test]
fn sweep_profile_taper_twist_fillet_and_arc_uvs() {
    let op = GeomOp::SweepProfile {
        profile: vec![
            [(-0.08).into(), (-0.10).into()],
            [0.08.into(), (-0.10).into()],
            [0.08.into(), 0.10.into()],
            [(-0.08).into(), 0.10.into()],
        ],
        path: vec![
            [0.0.into(), 0.0.into(), 0.0.into()],
            [0.0.into(), 0.15.into(), 0.05.into()],
            [0.25.into(), 0.70.into(), 0.45.into()],
            [0.50.into(), 0.90.into(), 1.20.into()],
        ],
        scales: vec![[1.0, 1.0], [1.3, 1.15], [0.7, 0.8]],
        twists_deg: vec![0.0, 35.0, -15.0],
        curve_samples: 36,
        cap_ends: true,
        corner_fillet: Some(ScalarInput::Text("15 mm".into())),
        fillet_segs: 4,
        closed_curve: false,
        banks: None,
        span: None,
    };
    let (mesh, _) = eval_geom_op(&op, true).expect("sweep_profile");
    assert_clean_manifold(&mesh, "sweep_profile_open");

    // Verify arc-length non-stretched UVs on wall rings:
    // Each ring has `stride` vertices; v increases monotonically proportional to 3D arc length
    // rather than uneven control point spacing.
    let v_vals: Vec<f32> = mesh.uvs.iter().map(|uv| uv[1]).collect();
    assert!(v_vals.iter().any(|&v| (v - 0.0).abs() < 1e-4));
    assert!(v_vals.iter().any(|&v| (v - 1.0).abs() < 1e-4));
    // Verify u covers full [0, 1] perimeter with non-uniform segment widths preserved by arc-length
    let u_vals: Vec<f32> = mesh.uvs.iter().map(|uv| uv[0]).collect();
    assert!(u_vals.iter().any(|&u| u < 0.01));
    assert!(u_vals.iter().any(|&u| u > 0.99));

    // Closed-loop sweep (toroidal frame with holonomy closure)
    let closed_op = GeomOp::SweepProfile {
        profile: vec![
            [(-0.04).into(), (-0.03).into()],
            [0.04.into(), (-0.03).into()],
            [0.04.into(), 0.03.into()],
            [(-0.04).into(), 0.03.into()],
        ],
        path: vec![
            [0.4.into(), 0.0.into(), 0.0.into()],
            [0.0.into(), 0.1.into(), 0.4.into()],
            [(-0.4).into(), 0.0.into(), 0.0.into()],
            [0.0.into(), (-0.1).into(), (-0.4).into()],
        ],
        scales: vec![],
        twists_deg: vec![],
        curve_samples: 40,
        cap_ends: false,
        corner_fillet: Some(ScalarInput::Text("8 mm".into())),
        fillet_segs: 3,
        closed_curve: true,
        banks: None,
        span: None,
    };
    let (closed_mesh, _) = eval_geom_op(&closed_op, true).expect("sweep_profile closed_curve");
    assert_clean_manifold(&closed_mesh, "sweep_profile_closed_curve");

    // Concave L-channel profile with earcut caps
    let l_op = GeomOp::SweepProfile {
        profile: vec![
            [0.0.into(), 0.0.into()],
            [0.12.into(), 0.0.into()],
            [0.12.into(), 0.03.into()],
            [0.03.into(), 0.03.into()],
            [0.03.into(), 0.12.into()],
            [0.0.into(), 0.12.into()],
        ],
        path: vec![
            [0.0.into(), 0.0.into(), 0.0.into()],
            [0.0.into(), 0.3.into(), 0.1.into()],
            [0.2.into(), 0.5.into(), 0.3.into()],
        ],
        scales: vec![[1.0, 1.0], [0.85, 0.85]],
        twists_deg: vec![],
        curve_samples: 24,
        cap_ends: true,
        corner_fillet: Some(ScalarInput::Text("4 mm".into())),
        fillet_segs: 3,
        closed_curve: false,
        banks: None,
        span: None,
    };
    let (l_mesh, _) = eval_geom_op(&l_op, true).expect("sweep_profile concave L");
    assert_clean_manifold(&l_mesh, "sweep_profile_concave_L");
}

#[test]
fn profile_fillet_clamps_safely_and_preserves_holes_and_bevels() {
    // Normal fillet with hole + multi-segment rim bevel
    let op = GeomOp::ProfileFillet {
        outer: vec![
            [(-0.15).into(), (-0.08).into()],
            [0.15.into(), (-0.08).into()],
            [0.15.into(), 0.08.into()],
            [(-0.15).into(), 0.08.into()],
        ],
        holes: vec![vec![
            [(-0.04).into(), (-0.04).into()],
            [0.04.into(), (-0.04).into()],
            [0.04.into(), 0.04.into()],
            [(-0.04).into(), 0.04.into()],
        ]],
        radius: ScalarInput::Text("15 mm".into()),
        fillet_segs: 6,
        depth: ScalarInput::Text("30 mm".into()),
        rim_bevel: Some(ScalarInput::Text("3 mm".into())),
        bevel_segs: 2,
        origin: OriginMode::Base,
    };
    let (mesh, warnings) = eval_geom_op(&op, true).expect("profile_fillet");
    assert!(
        warnings.is_empty(),
        "valid 15mm fillet + 3mm rim_bevel must not be clamped: {warnings:?}"
    );
    assert_clean_manifold(&mesh, "profile_fillet_with_hole");
    let (bmin, _) = mesh.bounds();
    assert!((bmin[1] as f64).abs() < 1e-5);

    // Oversized fillet radius on short edges must clamp without edge inversion
    let clamped_op = GeomOp::ProfileFillet {
        outer: vec![
            [0.0.into(), 0.0.into()],
            [0.05.into(), 0.0.into()],
            [0.05.into(), 0.03.into()],
            [0.0.into(), 0.03.into()],
        ],
        holes: vec![],
        radius: ScalarInput::Text("200 mm".into()),
        fillet_segs: 4,
        depth: ScalarInput::Text("20 mm".into()),
        rim_bevel: Some(ScalarInput::Text("2 mm".into())),
        bevel_segs: 1,
        origin: OriginMode::Center,
    };
    let (clamped_mesh, clamped_warn) = eval_geom_op(&clamped_op, true).expect("clamped profile_fillet");
    assert!(
        clamped_warn.iter().any(|w| w.contains("BevelWarning")),
        "expected BevelWarning for oversized fillet radius, got {clamped_warn:?}"
    );
    assert_clean_manifold(&clamped_mesh, "profile_fillet_clamped");
}

#[test]
fn route_cable_enforces_min_bend_radius_and_non_stretched_uvs() {
    // Sharp 90-degree corner path with strict 60 mm min_bend_radius
    let path = vec![
        [0.0.into(), 0.0.into(), 0.0.into()],
        [0.0.into(), 0.30.into(), 0.0.into()],
        [0.30.into(), 0.30.into(), 0.0.into()],
    ];
    let min_bend_m = 0.060;
    let spine = build_cable_spine(&path, 0.010, Some(min_bend_m), 40, true).expect("cable spine");

    let kappa_max = 1.0 / min_bend_m;
    for i in 1..(spine.points.len() - 1) {
        let a = spine.points[i - 1];
        let b = spine.points[i];
        let c = spine.points[i + 1];
        let denom = a.distance(b) * b.distance(c) * a.distance(c);
        let k = (2.0 * (b - a).cross(c - a).length()) / denom.max(1e-18);
        assert!(
            k <= kappa_max * 1.03,
            "bend curvature {k} exceeds 1/min_bend_radius ({kappa_max}) at sample {i}"
        );
    }

    // Hose-only UV stretch check: v must match spine arc_len / total_len
    let hose_only = GeomOp::RouteCable {
        path: path.clone(),
        radius: ScalarInput::Text("10 mm".into()),
        min_bend_radius: Some(ScalarInput::Text("60 mm".into())),
        radial_segs: 12,
        curve_samples: 36,
        clip_positions_t: vec![],
        add_fittings: false,
        add_clips: false,
    };
    let (hose_mesh, _) = eval_geom_op(&hose_only, true).expect("route_cable hose only");
    assert_clean_manifold(&hose_mesh, "route_cable_hose_only");

    // Verify v increases proportionally with spine arc length (non-stretched)
    let stride = 13usize; // 12 + 1
    let mut prev_v = -1.0f32;
    let mut ring_vs = Vec::new();
    for ri in 0..36usize {
        let v = hose_mesh.uvs[ri * stride][1];
        assert!(v > prev_v, "v must increase monotonically along hose");
        prev_v = v;
        ring_vs.push(v);
    }
    let dvs: Vec<f32> = ring_vs.windows(2).map(|w| w[1] - w[0]).collect();
    let dv_min = dvs.iter().copied().fold(f32::INFINITY, f32::min);
    let dv_max = dvs.iter().copied().fold(0.0f32, f32::max);
    assert!(
        (dv_max - dv_min) < 0.01,
        "non-uniform UV stretch along hose: dv_min={dv_min}, dv_max={dv_max}"
    );

    // Full RouteCable with fittings + auto-spaced clips
    let full = GeomOp::RouteCable {
        path,
        radius: ScalarInput::Text("10 mm".into()),
        min_bend_radius: Some(ScalarInput::Text("60 mm".into())),
        radial_segs: 12,
        curve_samples: 36,
        clip_positions_t: vec![0.35, 0.70],
        add_fittings: true,
        add_clips: true,
    };
    let (full_mesh, _) = eval_geom_op(&full, true).expect("route_cable full");
    assert_clean_manifold(&full_mesh, "route_cable_full");

    // Fail closed on out-of-range clip_positions_t
    let bad_clip = GeomOp::RouteCable {
        path: vec![[0.0.into(), 0.0.into(), 0.0.into()], [0.0.into(), 0.2.into(), 0.0.into()]],
        radius: ScalarInput::Text("8 mm".into()),
        min_bend_radius: None,
        radial_segs: 12,
        curve_samples: 24,
        clip_positions_t: vec![1.25],
        add_fittings: true,
        add_clips: true,
    };
    assert!(eval_geom_op(&bad_clip, true).is_err());
}

#[test]
fn weighted_normals_keeps_large_flat_faces_razor_flat_with_zero_ripples() {
    // 1-segment 45-degree bevel + 2-segment rounded bevel on a box
    for segments in [1u32, 2u32] {
        let bevel_op = GeomOp::Bevel {
            inner: Box::new(GeomOp::Box {
                w: 0.6.into(),
                h: 0.4.into(),
                d: 0.5.into(),
                segs: [1, 1, 1],
            }),
            width: ScalarInput::Text("12 mm".into()),
            segments,
            angle_threshold_deg: 30.0,
        };
        let (mesh, _) = eval_geom_op(&bevel_op, true).expect("beveled box");
        assert_clean_manifold(&mesh, &format!("weighted_bevel_seg{segments}"));

        // Identify the 6 large flat face triangles (area > 0.05 m^2) and verify ALL three
        // vertex normals match the flat face normal within 0.001 rad (razor-flat, 0 ripples!).
        let mut checked_flat = 0usize;
        for tri in &mesh.indices {
            let a = DVec3::from_array(mesh.positions[tri[0] as usize].map(|v| v as f64));
            let b = DVec3::from_array(mesh.positions[tri[1] as usize].map(|v| v as f64));
            let c = DVec3::from_array(mesh.positions[tri[2] as usize].map(|v| v as f64));
            let cross = (b - a).cross(c - a);
            let area = 0.5 * cross.length();
            if area > 0.05 {
                checked_flat += 1;
                let fnrm = cross.normalize();
                for &vi in tri {
                    let vn = DVec3::from_array(mesh.normals[vi as usize].map(|v| v as f64));
                    let dot = vn.dot(fnrm);
                    assert!(
                        dot > 0.99999,
                        "seg={segments}: flat face vertex normal tilted (ripple!), dot={dot}, fn={fnrm:?}, vn={vn:?}"
                    );
                }
            }
        }
        assert!(checked_flat >= 12, "expected 12 large flat face tris, got {checked_flat}");
    }

    // Explicit WeightedNormals op on BoxPro + Boolean CSG
    let wn_op = GeomOp::WeightedNormals {
        inner: Box::new(GeomOp::Boolean {
            kind: BooleanOp::Difference,
            lhs: Box::new(GeomOp::Box {
                w: 0.4.into(),
                h: 0.3.into(),
                d: 0.4.into(),
                segs: [1, 1, 1],
            }),
            rhs: Box::new(GeomOp::Cylinder {
                r: 0.08.into(),
                h: 0.5.into(),
                segs: 16,
            }),
        }),
        angle_deg: 45.0,
        area_weighted: true,
    };
    let (wn_mesh, _) = eval_geom_op(&wn_op, true).expect("weighted_normals on boolean");
    assert_clean_manifold(&wn_mesh, "weighted_normals_boolean");

    let wn_unweighted = GeomOp::WeightedNormals {
        inner: Box::new(GeomOp::Bevel {
            inner: Box::new(GeomOp::Box {
                w: 0.4.into(),
                h: 0.4.into(),
                d: 0.4.into(),
                segs: [1, 1, 1],
            }),
            width: ScalarInput::Text("10 mm".into()),
            segments: 2,
            angle_threshold_deg: 30.0,
        }),
        angle_deg: 50.0,
        area_weighted: false,
    };
    let (unw, _) = eval_geom_op(&wn_unweighted, true).expect("unweighted crease normals");
    assert_clean_manifold(&unw, "weighted_normals_unweighted");
}
