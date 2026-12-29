use glam::DVec3;
use reze_geom::{eval_geom_op, generate_collision_proxy, generate_lod_chain};
use reze_ops::{CollisionProxyKind, GeomOp, LodConfig, SubdivCrease};
use reze_types::MeshData;
use std::collections::{BTreeMap, HashMap};

fn cube_cage() -> (Vec<[reze_types::ScalarInput; 3]>, Vec<Vec<u32>>) {
    let verts = vec![
        [(-0.5).into(), (-0.5).into(), (-0.5).into()],
        [(0.5).into(), (-0.5).into(), (-0.5).into()],
        [(0.5).into(), (0.5).into(), (-0.5).into()],
        [(-0.5).into(), (0.5).into(), (-0.5).into()],
        [(-0.5).into(), (-0.5).into(), (0.5).into()],
        [(0.5).into(), (-0.5).into(), (0.5).into()],
        [(0.5).into(), (0.5).into(), (0.5).into()],
        [(-0.5).into(), (0.5).into(), (0.5).into()],
    ];
    let faces = vec![
        vec![3, 2, 1, 0], // -Z
        vec![4, 5, 6, 7], // +Z
        vec![0, 1, 5, 4], // -Y
        vec![2, 3, 7, 6], // +Y
        vec![0, 4, 7, 3], // -X
        vec![1, 2, 6, 5], // +X
    ];
    (verts, faces)
}

fn boundary_edge_positions(mesh: &MeshData) -> Vec<([i64; 3], [i64; 3])> {
    let q = |p: [f32; 3]| -> [i64; 3] {
        [
            (p[0] as f64 * 1e5).round() as i64,
            (p[1] as f64 * 1e5).round() as i64,
            (p[2] as f64 * 1e5).round() as i64,
        ]
    };
    let mut counts: BTreeMap<([i64; 3], [i64; 3]), usize> = BTreeMap::new();
    for tri in &mesh.indices {
        let pts = [
            q(mesh.positions[tri[0] as usize]),
            q(mesh.positions[tri[1] as usize]),
            q(mesh.positions[tri[2] as usize]),
        ];
        for k in 0..3 {
            let a = pts[k];
            let b = pts[(k + 1) % 3];
            let key = if a < b { (a, b) } else { (b, a) };
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .filter_map(|(k, c)| (c == 1).then_some(k))
        .collect()
}

#[test]
fn subdiv_rejects_non_manifold_oob_and_invalid_levels_fail_closed() {
    let (verts, faces) = cube_cage();

    // 1. Out-of-bounds vertex index
    let mut oob_faces = faces.clone();
    oob_faces[0][2] = 99;
    assert!(eval_geom_op(
        &GeomOp::SubdivCage {
            vertices: verts.clone(),
            faces: oob_faces,
            levels: 1,
            creases: vec![],
            closed: true,
        },
        true
    )
    .is_err());

    // 2. Invalid levels (0, and too many triangles)
    for bad_lvl in [0u32, 12u32] {
        assert!(eval_geom_op(
            &GeomOp::SubdivCage {
                vertices: verts.clone(),
                faces: faces.clone(),
                levels: bad_lvl,
                creases: vec![],
                closed: true,
            },
            true
        )
        .is_err());
    }

    // 3. Non-manifold edge shared by 3 faces
    let mut nm_verts = verts.clone();
    nm_verts.push([(0.0).into(), (0.0).into(), (1.2).into()]);
    let mut nm_faces = faces.clone();
    nm_faces.push(vec![4, 5, 8]); // shares edge (4, 5) with 2 existing faces -> 3 faces!
    assert!(eval_geom_op(
        &GeomOp::SubdivCage {
            vertices: nm_verts,
            faces: nm_faces,
            levels: 1,
            creases: vec![],
            closed: false,
        },
        false
    )
    .is_err());

    // 4. Duplicate directed half-edge (incompatible winding)
    let mut bad_wind_faces = faces.clone();
    bad_wind_faces[1].reverse(); // flips +Z so half-edges collide
    assert!(eval_geom_op(
        &GeomOp::SubdivCage {
            vertices: verts.clone(),
            faces: bad_wind_faces,
            levels: 1,
            creases: vec![],
            closed: true,
        },
        true
    )
    .is_err());

    // 5. Open shell declared closed -> fails closed
    let open_faces = faces[..5].to_vec();
    assert!(eval_geom_op(
        &GeomOp::SubdivCage {
            vertices: verts.clone(),
            faces: open_faces,
            levels: 1,
            creases: vec![],
            closed: true,
        },
        true
    )
    .is_err());
}

#[test]
fn subdiv_crease_sharpness_and_positive_closed_volume() {
    let (verts, faces) = cube_cage();

    let (smooth, _) = eval_geom_op(
        &GeomOp::SubdivCage {
            vertices: verts.clone(),
            faces: faces.clone(),
            levels: 2,
            creases: vec![],
            closed: true,
        },
        true,
    )
    .unwrap();
    let v_smooth = smooth.signed_volume();
    assert!(v_smooth > 0.25 && v_smooth < 0.85, "smooth cube vol={v_smooth}");
    assert!(boundary_edge_positions(&smooth).is_empty());

    // Mark all 12 cube edges sharp with weight=10.0 -> preserves ~1.0 cube volume
    let sharp_edges = vec![
        [0, 1], [1, 2], [2, 3], [3, 0],
        [4, 5], [5, 6], [6, 7], [7, 4],
        [0, 4], [1, 5], [2, 6], [3, 7],
    ];
    let creases_hard: Vec<SubdivCrease> = sharp_edges
        .iter()
        .map(|&e| SubdivCrease {
            edge: e,
            weight: 10.0,
        })
        .collect();
    let (hard, _) = eval_geom_op(
        &GeomOp::SubdivCage {
            vertices: verts.clone(),
            faces: faces.clone(),
            levels: 2,
            creases: creases_hard,
            closed: true,
        },
        true,
    )
    .unwrap();
    let v_hard = hard.signed_volume();
    assert!((v_hard - 1.0).abs() < 0.05, "hard creased cube vol={v_hard}");

    // Semi-sharp crease (weight=1.0) strictly between smooth and hard
    let creases_semi: Vec<SubdivCrease> = sharp_edges
        .iter()
        .map(|&e| SubdivCrease {
            edge: e,
            weight: 1.0,
        })
        .collect();
    let (semi, _) = eval_geom_op(
        &GeomOp::SubdivCage {
            vertices: verts.clone(),
            faces,
            levels: 2,
            creases: creases_semi,
            closed: true,
        },
        true,
    )
    .unwrap();
    let v_semi = semi.signed_volume();
    assert!(
        v_semi > v_smooth && v_semi < v_hard,
        "expected v_smooth ({v_smooth}) < v_semi ({v_semi}) < v_hard ({v_hard})"
    );

    // GeomOp::Subdiv on Box
    let (sub_box, _) = eval_geom_op(
        &GeomOp::Subdiv {
            inner: Box::new(GeomOp::Box {
                w: 0.8.into(),
                h: 0.4.into(),
                d: 0.6.into(),
                segs: [1, 1, 1],
            }),
            levels: 2,
            creases: vec![],
            preserve_uvs: true,
        },
        true,
    )
    .unwrap();
    assert!(sub_box.signed_volume() > 0.0);
    assert!(sub_box.normals.iter().all(|n| {
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        (l - 1.0).abs() < 1e-3
    }));
}

#[test]
fn lod_preserves_seams_uvs_normals_and_compacts_vertices() {
    // Closed sphere with synthetic UV, tangent, and skinning data
    let (mut base, _) = eval_geom_op(
        &GeomOp::Sphere {
            r: 0.6.into(),
            segs: 36,
        },
        true,
    )
    .unwrap();
    let vcnt = base.positions.len();
    base.tangents = vec![[1.0, 0.0, 0.0, 1.0]; vcnt];
    base.joints = vec![[0, 1, 0, 0]; vcnt];
    base.weights = vec![[0.6, 0.4, 0.0, 0.0]; vcnt];

    let lods = generate_lod_chain(
        &base,
        &LodConfig {
            ratios: vec![1.0, 0.5, 0.25],
            target_error: 0.03,
            lock_borders: true,
        },
    )
    .unwrap();

    assert_eq!(lods.len(), 3);
    assert_eq!(lods[0].indices.len(), base.indices.len());
    assert!(lods[1].indices.len() < lods[0].indices.len());
    assert!(lods[2].indices.len() < lods[1].indices.len());

    let mut orig_uv_map: HashMap<[i64; 3], Vec<[f32; 2]>> = HashMap::new();
    for (p, uv) in base.positions.iter().zip(base.uvs.iter()) {
        let key = [
            (p[0] as f64 * 1e5).round() as i64,
            (p[1] as f64 * 1e5).round() as i64,
            (p[2] as f64 * 1e5).round() as i64,
        ];
        orig_uv_map.entry(key).or_default().push(*uv);
    }

    for (li, lod) in lods.iter().enumerate() {
        assert_eq!(lod.normals.len(), lod.positions.len());
        assert_eq!(lod.uvs.len(), lod.positions.len());
        assert_eq!(lod.tangents.len(), lod.positions.len());
        assert_eq!(lod.joints.len(), lod.positions.len());
        assert_eq!(lod.weights.len(), lod.positions.len());

        let mut used = vec![false; lod.positions.len()];
        for tri in &lod.indices {
            for &idx in tri {
                used[idx as usize] = true;
            }
        }
        assert!(used.into_iter().all(|u| u), "LOD{li} has uncompacted vertices");

        for n in &lod.normals {
            let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!((l - 1.0).abs() <= 1e-3, "LOD{li} non-unit normal len={l}");
        }
        for uv in &lod.uvs {
            assert!(uv[0].is_finite() && uv[1].is_finite());
        }
    }

    // Open cylinder shell (uncapped lathe) with lock_borders=true preserves boundary loop edges
    let (open_shell, _) = eval_geom_op(
        &GeomOp::Lathe {
            profile: vec![
                [0.4.into(), (-0.4).into()],
                [0.45.into(), 0.0.into()],
                [0.4.into(), 0.4.into()],
            ],
            angle: "360 deg".into(),
            segs: 32,
            cap_ends: false,
        },
        false,
    )
    .unwrap();
    let base_bounds = boundary_edge_positions(&open_shell);
    assert!(!base_bounds.is_empty());
    let open_lods = generate_lod_chain(
        &open_shell,
        &LodConfig {
            ratios: vec![0.5],
            target_error: 0.05,
            lock_borders: true,
        },
    )
    .unwrap();
    let lod_bounds = boundary_edge_positions(&open_lods[0]);
    assert!(
        !lod_bounds.is_empty(),
        "border-locked LOD must preserve open boundary loop"
    );
}

#[test]
fn collision_proxies_positive_volume_and_containment() {
    // Non-convex L-shaped assembly
    let (src, _) = eval_geom_op(
        &GeomOp::Merge {
            ops: vec![
                GeomOp::Box {
                    w: 1.0.into(),
                    h: 0.2.into(),
                    d: 0.3.into(),
                    segs: [1, 1, 1],
                },
                GeomOp::Transform {
                    inner: Box::new(GeomOp::Box {
                        w: 0.2.into(),
                        h: 0.8.into(),
                        d: 0.3.into(),
                        segs: [1, 1, 1],
                    }),
                    translation: [(-0.4).into(), 0.5.into(), 0.0.into()],
                    rotation: [0.0.into(), 0.0.into(), 0.0.into()],
                    scale: [1.0, 1.0, 1.0],
                },
            ],
        },
        true,
    )
    .unwrap();

    let (bmin, bmax) = src.bounds();
    let diag = ((bmax[0] - bmin[0]).powi(2)
        + (bmax[1] - bmin[1]).powi(2)
        + (bmax[2] - bmin[2]).powi(2))
    .sqrt() as f64;

    for kind in [
        CollisionProxyKind::ConvexHull,
        CollisionProxyKind::Obb,
        CollisionProxyKind::Capsule,
        CollisionProxyKind::Auto,
    ] {
        let proxy = generate_collision_proxy(&src, kind).expect("collision proxy");
        assert!(proxy.closed, "{kind:?} proxy must be closed");
        proxy.validate().expect("proxy valid");
        assert!(
            proxy.signed_volume() > 0.0,
            "{kind:?} proxy must have positive signed volume"
        );

        let (pmin, pmax) = proxy.bounds();
        for axis in 0..3 {
            assert!(
                pmin[axis] as f64 <= bmin[axis] as f64 + 1e-3 * diag,
                "{kind:?} proxy pmin[{axis}] {} > src bmin {}",
                pmin[axis],
                bmin[axis]
            );
            assert!(
                pmax[axis] as f64 >= bmax[axis] as f64 - 1e-3 * diag,
                "{kind:?} proxy pmax[{axis}] {} < src bmax {}",
                pmax[axis],
                bmax[axis]
            );
        }

        if matches!(kind, CollisionProxyKind::ConvexHull | CollisionProxyKind::Obb) {
            for tri in &proxy.indices {
                let a = DVec3::from_array(proxy.positions[tri[0] as usize].map(|v| v as f64));
                let b = DVec3::from_array(proxy.positions[tri[1] as usize].map(|v| v as f64));
                let c = DVec3::from_array(proxy.positions[tri[2] as usize].map(|v| v as f64));
                let n = (b - a).cross(c - a).normalize_or_zero();
                if n.length_squared() < 1e-12 {
                    continue;
                }
                for vp in &src.positions {
                    let v = DVec3::from_array(vp.map(|x| x as f64));
                    let signed_dist = n.dot(v - a);
                    assert!(
                        signed_dist <= 2e-3 * diag,
                        "{kind:?} source vertex escapes hull face by {signed_dist}"
                    );
                }
            }
        }
    }
}

/// Share of surface area whose texture is squashed to (nearly) a line.
fn squashed_share(m: &MeshData) -> f64 {
    let (mut bad, mut total) = (0.0, 0.0);
    for t in &m.indices {
        let p = t.map(|v| DVec3::from_array(m.positions[v as usize].map(f64::from)));
        let u = t.map(|v| m.uvs[v as usize].map(f64::from));
        let area = (p[1] - p[0]).cross(p[2] - p[0]).length() / 2.0;
        let uv_area = ((u[1][0] - u[0][0]) * (u[2][1] - u[0][1])
            - (u[2][0] - u[0][0]) * (u[1][1] - u[0][1]))
            .abs()
            / 2.0;
        total += area;
        // Box projection at scale 1 keeps at least 1/sqrt(3) of a face's area.
        if uv_area < 0.5 * area {
            bad += area;
        }
    }
    bad / total
}

fn build_geom_json(json: &str) -> MeshData {
    let op: GeomOp = serde_json::from_str(json).expect("recipe");
    eval_geom_op(&op, true).expect("build").0
}

#[test]
fn beveled_box_walls_keep_texture_area() {
    let m = build_geom_json(r#"{"op":"bevel","width":0.01,"segments":2,"angle_threshold_deg":30,"inner":{"op":"box","w":0.4,"h":0.3,"d":0.2}}"#);
    assert!(squashed_share(&m) < 1e-6, "{}", squashed_share(&m));
}

#[test]
fn boolean_walls_keep_texture_area() {
    let m = build_geom_json(r#"{"op":"boolean","kind":"difference","lhs":{"op":"box","w":0.4,"h":0.3,"d":0.2},"rhs":{"op":"box","w":0.2,"h":0.1,"d":0.5}}"#);
    assert!(squashed_share(&m) < 1e-6, "{}", squashed_share(&m));
}

#[test]
fn rounded_box_and_rounded_extrusion_walls_keep_texture_area() {
    for r in [
        r#"{"op":"box_pro","w":0.4,"h":0.3,"d":0.2,"corner_radii":0.02,"rim_bevel":0.008}"#,
        r#"{"op":"extrude_profile_pro","outer":[[-0.2,-0.1],[0.2,-0.1],[0.2,0.1],[-0.2,0.1]],"depth":0.1,"rim_bevel":0.008}"#,
    ] {
        let m = build_geom_json(r);
        assert!(squashed_share(&m) < 1e-6, "{r}: {}", squashed_share(&m));
    }
}

#[test]
fn explicit_box_projection_of_a_smooth_ball_keeps_texture_area_and_normals() {
    let plain = build_geom_json(r#"{"op":"sphere","r":0.2,"segs":24}"#);
    let m = build_geom_json(r#"{"op":"project_uv","mode":"box","scale":1.0,"inner":{"op":"sphere","r":0.2,"segs":24}}"#);
    assert!(squashed_share(&m) < 1e-6, "{}", squashed_share(&m));
    assert_eq!(m.indices.len(), plain.indices.len());
    assert!((m.signed_volume() - plain.signed_volume()).abs() < 1e-9);
    assert!(m.normals.iter().all(|n| (n.iter().map(|v| v * v).sum::<f32>() - 1.0).abs() < 1e-3));
}

#[test]
fn subdiv_is_limited_by_triangles_not_levels() {
    let (verts, faces) = cube_cage();
    let make = |levels| {
        eval_geom_op(
            &GeomOp::SubdivCage { vertices: verts.clone(), faces: faces.clone(), levels, creases: vec![], closed: true },
            true,
        )
    };
    // 6 faces, 6 levels: 6 * 4^6 quads
    assert_eq!(make(6).expect("six levels").0.indices.len(), 49_152);
    let err = make(10).expect_err("too large").to_string();
    assert!(err.contains("12582912 triangles") && err.contains("4000000"), "{err}");
}
