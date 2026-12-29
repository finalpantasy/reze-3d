use glam::DVec3;
use reze_geom::bevel::bevel_mesh;
use reze_geom::csg::boolean_csg;
use reze_geom::eval_geom_op;
use reze_geom::extrude_lathe::{make_lathe, make_profile_fillet};
use reze_geom::normals_uv::apply_weighted_normals;
use reze_geom::subdiv::eval_subdiv;
use reze_geom::sweep::{make_route_cable, make_sweep_profile, make_tube};
use reze_ops::{BooleanOp, GeomOp, OriginMode};
use reze_types::{MeshData, ScalarInput};

fn m(v: f64) -> ScalarInput {
    v.into()
}

fn pt2(x: f64, y: f64) -> [ScalarInput; 2] {
    [m(x), m(y)]
}

fn pt3(x: f64, y: f64, z: f64) -> [ScalarInput; 3] {
    [m(x), m(y), m(z)]
}

fn has_non_finite(mesh: &MeshData) -> bool {
    mesh.positions
        .iter()
        .chain(mesh.normals.iter())
        .any(|v| v.iter().any(|x| !x.is_finite()))
        || mesh.uvs.iter().any(|u| u.iter().any(|x| !x.is_finite()))
}

#[test]
fn bug_repro_make_lathe_rejects_nan_angle() {
    let profile = vec![pt2(0.25, 0.0), pt2(0.25, 1.0)];
    assert!(
        make_lathe(&profile, f64::NAN, 8, true).is_err(),
        "lathe must reject a non-finite sweep angle"
    );
}

#[test]
fn probe_make_tube_duplicate_path_radii_alignment_and_extremes() {
    // 1. Duplicate point at index 1: path_in has len 4, path dedups to len 3 ([0,0,0], [0,1,0], [0,2,0]).
    // Expected radii at those 3 points should be [0.4, 0.2, 0.05] (skipping duplicate's radius),
    // NOT truncated from the tail to [0.4, 0.4, 0.2].
    let path = vec![
        pt3(0.0, 0.0, 0.0),
        pt3(0.0, 0.0, 0.0),
        pt3(0.0, 1.0, 0.0),
        pt3(0.0, 2.0, 0.0),
    ];
    let radii = vec![m(0.4), m(0.4), m(0.2), m(0.05)];
    let tube = make_tube(&path, &radii, 12, true).expect("tube with duplicate point succeeds");
    assert!(!has_non_finite(&tube));
    // At y = 2.0, ring radius should be ~0.05 (not 0.20!)
    let top_max_r = tube
        .positions
        .iter()
        .filter(|p| (p[1] - 2.0).abs() < 1e-4)
        .map(|p| (p[0] as f64).hypot(p[2] as f64))
        .fold(0.0f64, f64::max);
    assert!(
        (top_max_r - 0.05).abs() < 1e-3,
        "BUG BH-GEOM-1: make_tube truncated radii from tail instead of skipping duplicate index; top radius={top_max_r:.4}, expected 0.05"
    );

    // 2. All coincident points & NaN inputs should return Err cleanly without panic
    let all_same = vec![pt3(1.0, 2.0, 3.0), pt3(1.0, 2.0, 3.0)];
    assert!(make_tube(&all_same, &[m(0.1), m(0.1)], 8, true).is_err());
    let nan_path = vec![pt3(0.0, 0.0, 0.0), pt3(f64::NAN, 1.0, 0.0)];
    assert!(make_tube(&nan_path, &[m(0.1), m(0.1)], 8, true).is_err());
    let nan_rad = vec![pt3(0.0, 0.0, 0.0), pt3(0.0, 1.0, 0.0)];
    assert!(make_tube(&nan_rad, &[m(f64::NAN), m(0.1)], 8, true).is_err());
}

#[test]
fn probe_sweep_profile_degenerate_splines_concave_and_nan() {
    let tri_profile = vec![pt2(-0.1, -0.1), pt2(0.1, -0.1), pt2(0.0, 0.1)];

    // 1. Coincident intermediate points in spline path
    let dup_path = vec![
        pt3(0.0, 0.0, 0.0),
        pt3(0.0, 0.0, 0.0),
        pt3(0.0, 1.0, 0.0),
        pt3(1.0, 1.0, 0.0),
    ];
    let res_dup = make_sweep_profile(&tri_profile, &dup_path, &[], &[], 8, true, None, 4, false);
    if let Ok(mesh) = &res_dup {
        assert!(!has_non_finite(mesh), "coincident sweep path produced NaN");
        mesh.validate().expect("coincident sweep path valid mesh");
    }

    // 2. 180-deg hairpin turn (pts[i+1] folds onto pts[i-1])
    let hairpin = vec![
        pt3(0.0, 0.0, 0.0),
        pt3(0.0, 1.0, 0.0),
        pt3(0.0, 0.0, 0.0),
    ];
    let res_hairpin = make_sweep_profile(&tri_profile, &hairpin, &[], &[], 8, true, None, 4, false);
    if let Ok(mesh) = &res_hairpin {
        assert!(!has_non_finite(mesh), "hairpin sweep produced NaN");
    }

    // 3. Collinear path points
    let collinear = vec![
        pt3(0.0, 0.0, 0.0),
        pt3(0.0, 0.5, 0.0),
        pt3(0.0, 1.0, 0.0),
    ];
    let col_mesh = make_sweep_profile(&tri_profile, &collinear, &[], &[], 8, true, None, 4, false)
        .expect("collinear sweep should succeed");
    assert!(!has_non_finite(&col_mesh));
    col_mesh.validate().expect("collinear sweep valid");

    // 4. Concave L-shape profile
    let l_prof = vec![
        pt2(-0.2, -0.2),
        pt2(0.2, -0.2),
        pt2(0.2, 0.0),
        pt2(0.0, 0.0),
        pt2(0.0, 0.2),
        pt2(-0.2, 0.2),
    ];
    let l_mesh = make_sweep_profile(&l_prof, &collinear, &[], &[], 4, true, None, 4, false)
        .expect("concave L sweep succeeds");
    assert!(!has_non_finite(&l_mesh));
    l_mesh.validate().expect("concave L sweep valid");

    // 5. Extreme twist + extreme scale + corner_fillet larger than segment
    let res_extreme = make_sweep_profile(
        &tri_profile,
        &[pt3(0.0, 0.0, 0.0), pt3(0.5, 0.0, 0.0), pt3(0.5, 0.5, 0.0)],
        &[[1.0, 1.0], [0.0, 0.0], [1.0, 1.0]],
        &[0.0, 720.0, 1440.0],
        8,
        true,
        Some(10.0),
        4,
        false,
    );
    if let Ok(mesh) = &res_extreme {
        assert!(!has_non_finite(mesh), "zero scale / huge fillet produced NaN");
    }

    // 6. Self-intersecting bowtie profile & NaN inputs
    let bowtie = vec![pt2(-0.1, -0.1), pt2(0.1, 0.1), pt2(-0.1, 0.1), pt2(0.1, -0.1)];
    let res_bowtie = make_sweep_profile(&bowtie, &collinear, &[], &[], 4, true, None, 4, false);
    if let Ok(mesh) = &res_bowtie {
        assert!(!has_non_finite(mesh), "bowtie sweep produced NaN");
    }
    let nan_path = vec![pt3(0.0, 0.0, 0.0), pt3(f64::NAN, 1.0, 0.0)];
    assert!(make_sweep_profile(&tri_profile, &nan_path, &[], &[], 4, true, None, 4, false).is_err());
    let nan_prof = vec![pt2(f64::NAN, 0.0), pt2(0.1, 0.0), pt2(0.0, 0.1)];
    assert!(make_sweep_profile(&nan_prof, &collinear, &[], &[], 4, true, None, 4, false).is_err());
}

#[test]
fn probe_profile_fillet_collinear_concave_extreme_radii_and_nan() {
    let mut warnings = Vec::new();
    // 1. Collinear vertex on polygon edge
    let col_poly = vec![
        pt2(0.0, 0.0),
        pt2(0.5, 0.0),
        pt2(1.0, 0.0),
        pt2(1.0, 1.0),
        pt2(0.0, 1.0),
    ];
    let res_col = make_profile_fillet(&col_poly, &[], 0.1, 4, 0.2, Some(0.02), 2, OriginMode::Center, &mut warnings);
    if let Ok(mesh) = &res_col {
        assert!(!has_non_finite(mesh));
        mesh.validate().expect("collinear fillet valid");
    }

    // 2. Narrow U-channel where huge fillet radius tries to collapse non-adjacent walls
    let u_channel = vec![
        pt2(0.0, 0.0),
        pt2(1.0, 0.0),
        pt2(1.0, 1.0),
        pt2(0.6, 1.0),
        pt2(0.6, 0.15),
        pt2(0.4, 0.15),
        pt2(0.4, 1.0),
        pt2(0.0, 1.0),
    ];
    let res_u = make_profile_fillet(&u_channel, &[], 0.5, 4, 0.2, Some(0.05), 2, OriginMode::Center, &mut warnings);
    if let Ok(mesh) = &res_u {
        assert!(!has_non_finite(mesh));
        mesh.validate().expect("U-channel fillet valid");
        assert!(
            mesh.signed_volume() > 0.0,
            "BUG BH-GEOM-3: U-channel profile_fillet inverted volume: {}",
            mesh.signed_volume()
        );
    }

    // 2b. Concave L-shape with rim_bevel larger than flange width -> self-intersection / negative volume?
    let thin_l = vec![
        pt2(0.0, 0.0),
        pt2(1.0, 0.0),
        pt2(1.0, 0.06),
        pt2(0.06, 0.06),
        pt2(0.06, 1.0),
        pt2(0.0, 1.0),
    ];
    let res_thin_l = make_profile_fillet(&thin_l, &[], 0.01, 4, 0.2, Some(0.15), 2, OriginMode::Center, &mut warnings);
    if let Ok(mesh) = &res_thin_l {
        assert!(!has_non_finite(mesh));
        mesh.validate().expect("thin-L fillet valid");
        assert!(
            mesh.signed_volume() > 0.0,
            "BUG BH-GEOM-4: thin-L profile_fillet with large rim_bevel inverted volume: {}",
            mesh.signed_volume()
        );
    }

    // 3. NaN / zero / negative radius & depth
    assert!(make_profile_fillet(&col_poly, &[], f64::NAN, 4, 0.2, None, 1, OriginMode::Center, &mut warnings).is_err());
    assert!(make_profile_fillet(&col_poly, &[], -0.1, 4, 0.2, None, 1, OriginMode::Center, &mut warnings).is_err());
    assert!(make_profile_fillet(&col_poly, &[], 0.1, 4, 0.0, None, 1, OriginMode::Center, &mut warnings).is_err());
}

#[test]
fn probe_route_cable_collinear_hairpin_extreme_bend_and_nan() {
    // 1. Coincident & collinear cable points
    let col = vec![pt3(0.0, 0.0, 0.0), pt3(0.0, 0.0, 0.0), pt3(0.5, 0.0, 0.0), pt3(1.0, 0.0, 0.0)];
    let res_col = make_route_cable(&col, 0.02, Some(0.1), 8, 12, &[0.5], true, true);
    if let Ok(mesh) = &res_col {
        assert!(!has_non_finite(mesh));
        mesh.validate().expect("collinear cable valid");
    }

    // 2. Hairpin 180-deg turn + extreme min_bend_radius
    let hairpin = vec![pt3(0.0, 0.0, 0.0), pt3(0.5, 0.0, 0.0), pt3(0.0, 0.05, 0.0)];
    let res_hp = make_route_cable(&hairpin, 0.02, Some(5.0), 8, 16, &[0.2, 0.8], true, true);
    if let Ok(mesh) = &res_hp {
        assert!(!has_non_finite(mesh));
        mesh.validate().expect("hairpin cable valid");
    }

    // 3. Very short cable with fittings enabled + OOB/NaN clip_positions_t
    let short = vec![pt3(0.0, 0.0, 0.0), pt3(0.01, 0.0, 0.0)];
    let res_short = make_route_cable(&short, 0.02, None, 8, 8, &[-0.5, 1.5, f64::NAN], true, true);
    if let Ok(mesh) = &res_short {
        assert!(!has_non_finite(mesh), "short cable produced NaN");
    }

    // 4. NaN radius / NaN bend radius / NaN path
    assert!(make_route_cable(&short, f64::NAN, None, 8, 8, &[], false, false).is_err());
    assert!(make_route_cable(&short, 0.02, Some(f64::NAN), 8, 8, &[], false, false).is_err());
    assert!(make_route_cable(&[pt3(0.0, 0.0, 0.0), pt3(f64::NAN, 0.0, 0.0)], 0.02, None, 8, 8, &[], false, false).is_err());
}

#[test]
fn probe_weighted_normals_oob_degenerate_nan_and_huge_coords() {
    // 1. Degenerate triangle + valid box via eval_geom_op
    let box_mesh = eval_geom_op(
        &GeomOp::WeightedNormals {
            inner: Box::new(GeomOp::Box {
                w: m(1.0),
                h: m(1.0),
                d: m(1.0),
                segs: [1, 1, 1],
            }),
            angle_deg: 45.0,
            area_weighted: true,
        },
        true,
    )
    .expect("weighted normals on box")
    .0;
    assert!(!has_non_finite(&box_mesh));

    // 2. Direct call with zero-area tri + NaN angle_deg
    let deg_mesh = MeshData {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.5, 0.0, 0.0], [0.0, 1.0, 0.0]],
        indices: vec![[0, 1, 2], [0, 1, 3]],
        normals: vec![[0.0, 0.0, 1.0]; 4],
        uvs: vec![[0.0, 0.0]; 4],
        mat_slots: vec![0, 0],
        closed: false,
        ..Default::default()
    };
    let wn_deg = apply_weighted_normals(&deg_mesh, 45.0, true).expect("degenerate tri weighted normals");
    assert!(!has_non_finite(&wn_deg));

    // 3. Direct call with huge finite coords (1e20) - check for weld collapse / NaN normals
    let huge_mesh = MeshData {
        positions: vec![
            [1e20, 0.0, 0.0],
            [1e20 + 1e14, 0.0, 0.0],
            [1e20, 1e14, 0.0],
        ],
        indices: vec![[0, 1, 2]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0]; 3],
        mat_slots: vec![0],
        closed: false,
        ..Default::default()
    };
    let wn_huge = apply_weighted_normals(&huge_mesh, 45.0, true).expect("huge coords weighted normals");
    assert!(!has_non_finite(&wn_huge));
    for n in &wn_huge.normals {
        let len = DVec3::from_array(n.map(|v| v as f64)).length();
        assert!((len - 1.0).abs() < 1e-3, "huge coord normal not unit: {n:?}");
    }

    // 4. Direct call with OOB triangle index should return Err, NOT panic!
    let oob_mesh = MeshData {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        indices: vec![[0, 1, 99]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0]; 3],
        mat_slots: vec![0],
        closed: false,
        ..Default::default()
    };
    let res_oob = apply_weighted_normals(&oob_mesh, 45.0, true);
    assert!(
        res_oob.is_err(),
        "BUG BH-GEOM-2: apply_weighted_normals panicked or accepted OOB index"
    );
}

#[test]
fn bug_repro_csg_oob_index_panics_in_signed_volume() {
    let oob_mesh = MeshData {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        indices: vec![[0, 1, 99]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0]; 3],
        mat_slots: vec![0],
        closed: true,
        ..Default::default()
    };
    let valid_box = eval_geom_op(
        &GeomOp::Box {
            w: m(1.0),
            h: m(1.0),
            d: m(1.0),
            segs: [1, 1, 1],
        },
        true,
    )
    .unwrap()
    .0;
    assert!(boolean_csg(BooleanOp::Union, &oob_mesh, &valid_box).is_err());
}

#[test]
fn probe_subdiv_and_csg_nan_empty() {
    let nan_mesh = MeshData {
        positions: vec![[f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        indices: vec![[0, 1, 2]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0]; 3],
        mat_slots: vec![0],
        closed: true,
        ..Default::default()
    };
    let valid_box = eval_geom_op(
        &GeomOp::Box {
            w: m(1.0),
            h: m(1.0),
            d: m(1.0),
            segs: [1, 1, 1],
        },
        true,
    )
    .unwrap()
    .0;
    assert!(boolean_csg(BooleanOp::Difference, &valid_box, &nan_mesh).is_err());
    assert!(boolean_csg(BooleanOp::Intersection, &MeshData::default(), &valid_box).is_err());
    assert!(eval_subdiv(&MeshData::default(), 1, &[], true).is_err());
    assert!(eval_subdiv(&nan_mesh, 1, &[], true).is_err());
}

#[test]
fn bug_repro_subdiv_oob_index_panics() {
    let oob_mesh = MeshData {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        indices: vec![[0, 1, 99]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0]; 3],
        mat_slots: vec![0],
        closed: true,
        ..Default::default()
    };
    assert!(eval_subdiv(&oob_mesh, 1, &[], true).is_err());
}

#[test]
fn bug_repro_bevel_oob_index_panics() {
    let mut warnings = Vec::new();
    let oob_mesh = MeshData {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        indices: vec![[0, 1, 99]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0]; 3],
        mat_slots: vec![0],
        closed: true,
        ..Default::default()
    };
    assert!(
        bevel_mesh(&oob_mesh, 0.05, 1, 30.0, &mut warnings).is_err(),
        "BUG BH-GEOM-3: bevel_mesh must reject OOB index rather than panicking"
    );
}

#[test]
fn probe_subdiv_collinear_face_returns_error_or_finite_mesh_without_panicking() {
    let collinear_mesh = MeshData {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
        indices: vec![[0, 1, 2]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0]; 3],
        mat_slots: vec![0],
        closed: false,
        ..Default::default()
    };

    let result = std::panic::catch_unwind(|| eval_subdiv(&collinear_mesh, 1, &[], true));
    assert!(result.is_ok(), "subdivision panicked on a collinear face");
    if let Ok(mesh) = result.unwrap() {
        assert!(
            !has_non_finite(&mesh),
            "subdivision produced non-finite values"
        );
        mesh.validate()
            .expect("subdivision should preserve mesh structure for collinear input");
    }
}
