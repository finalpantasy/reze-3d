use reze_export::export_glb_bytes;
use reze_ops::Axis;
use reze_protocol::{parse_wire_request, PreviewMode, Request, Response};
use reze_render::{render_preview, RenderMode};
use reze_scene::SceneStore;
use reze_types::ScalarInput;
use serde_json::json;

fn apply_json(store: &mut SceneStore, val: serde_json::Value) -> Response {
    let raw = serde_json::to_string(&val).unwrap();
    match parse_wire_request(&raw) {
        Ok(parsed) => store.apply_wire(parsed),
        Err(_) => store.apply_raw_expr_json(val, None, None),
    }
}

#[test]
fn all_six_joinery_macros_zero_self_clashes_exact_pivots_and_valid_glb() {
    let mut store = SceneStore::new();

    // Shared materials
    for (id, col, met, rgh) in [
        ("mat_steel", [0.72, 0.74, 0.78, 1.0], 0.90, 0.25),
        ("mat_brass", [0.82, 0.66, 0.32, 1.0], 0.92, 0.28),
        ("mat_rubber", [0.07, 0.07, 0.08, 1.0], 0.0, 0.82),
        ("mat_optic", [0.96, 0.94, 0.82, 1.0], 0.0, 0.12),
    ] {
        assert!(store
            .apply(Request::CreateMaterial {
                id: id.into(),
                base_color: col,
                metallic: met,
                roughness: rgh,
                emissive: [0.0; 3],
                alpha_mode: Default::default(),
                clearcoat: None,
                double_sided: false,
                texture_id: None,
            })
            .ok);
    }

    // 1. hinge_assembly (at origin, with create_hinge_node=true)
    let r_hinge = store.apply(Request::HingeAssembly {
        id_prefix: "h1".into(),
        parent: None,
        pivot: [0.0.into(), 0.2.into(), 0.0.into()],
        axis: Axis::X,
        width: 0.16.into(),
        ear_radius: 0.024.into(),
        pin_radius: 0.010.into(),
        pin_length: Some(0.18.into()),
        ear_gap: Some("2 mm".into()),
        plate_thickness: Some(0.014.into()),
        material_ear: Some("mat_steel".into()),
        material_pin: Some("mat_brass".into()),
        create_hinge_node: true,
    });
    assert!(r_hinge.ok, "hinge_assembly failed: {:?}", r_hinge.message);
    assert!(!r_hinge.changed_nodes.is_empty());

    // Verify exact hinge pivot if hinge node was created
    let hinge_nodes: Vec<String> = store
        .state
        .nodes
        .keys()
        .filter(|k| k.starts_with("h1"))
        .cloned()
        .collect();
    assert!(
        hinge_nodes.len() >= 3,
        "hinge_assembly should emit ears + pin (+ hinge node), got {hinge_nodes:?}"
    );
    let any_pivot_ok = store
        .state
        .nodes
        .values()
        .filter(|n| n.id.starts_with("h1"))
        .any(|n| (n.pivot[1] - 0.2).abs() < 1e-5 || (n.translation[1] - 0.2).abs() < 1e-5);
    assert!(any_pivot_ok, "hinge_assembly must preserve pivot y=0.2");

    // 2. trunnion_mount (offset at x=0.5)
    let r_trun = store.apply(Request::TrunnionMount {
        id_prefix: "t1".into(),
        parent: None,
        center: [0.5.into(), 0.2.into(), 0.0.into()],
        span: 0.18.into(),
        axis: Axis::X,
        shaft_radius: 0.014.into(),
        collar_radius: 0.024.into(),
        bearing_width: 0.020.into(),
        inner_reach: None,
        pod_radius: None,
        material_shaft: Some("mat_steel".into()),
        material_cap: Some("mat_brass".into()),
    });
    assert!(r_trun.ok, "trunnion_mount failed: {:?}", r_trun.message);
    assert!(store.state.nodes.keys().filter(|k| k.starts_with("t1")).count() >= 2);

    // 3. recessed_bezel (offset at x=1.0)
    let r_bez = store.apply(Request::RecessedBezel {
        id_prefix: "b1".into(),
        parent: None,
        translation: [1.0.into(), 0.2.into(), 0.0.into()],
        rotation: None,
        outer_radius: 0.06.into(),
        inner_radius: 0.042.into(),
        depth: 0.03.into(),
        rim_bevel: Some("2 mm".into()),
        optic_depth: Some("6 mm".into()),
        material_bezel: Some("mat_steel".into()),
        material_optic: Some("mat_optic".into()),
    });
    assert!(r_bez.ok, "recessed_bezel failed: {:?}", r_bez.message);
    assert!(store.state.nodes.keys().filter(|k| k.starts_with("b1")).count() >= 2);

    // 4. bolted_flange (offset at x=1.5)
    let r_flg = store.apply(Request::BoltedFlange {
        id_prefix: "f1".into(),
        parent: None,
        center: [1.5.into(), 0.2.into(), 0.0.into()],
        axis: Axis::Y,
        outer_radius: 0.10.into(),
        inner_radius: Some(0.03.into()),
        thickness: 0.02.into(),
        bolt_circle_radius: 0.078.into(),
        bolt_radius: 0.008.into(),
        bolt_height: 0.012.into(),
        bolt_count: 8,
        material_flange: Some("mat_steel".into()),
        material_bolt: Some("mat_brass".into()),
    });
    assert!(r_flg.ok, "bolted_flange failed: {:?}", r_flg.message);
    let flg_nodes: Vec<_> = store.state.nodes.keys().filter(|k| k.starts_with("f1")).collect();
    assert!(flg_nodes.len() >= 9, "expected flange + 8 bolts, got {flg_nodes:?}");

    // 5. coiled_hose (offset at x=2.0)
    let r_hose = store.apply(Request::CoiledHose {
        id_prefix: "c1".into(),
        parent: None,
        start: [2.0.into(), 0.1.into(), (-0.15).into()],
        end: [2.0.into(), 0.3.into(), 0.15.into()],
        coil_radius: 0.022.into(),
        wire_radius: 0.006.into(),
        turns: 5,
        sag: Some(0.03.into()),
        radial_segs: 12,
        add_couplers: true,
        material_hose: Some("mat_rubber".into()),
        material_coupler: Some("mat_brass".into()),
    });
    assert!(r_hose.ok, "coiled_hose failed: {:?}", r_hose.message);
    assert!(store.state.nodes.keys().filter(|k| k.starts_with("c1")).count() >= 3);

    // 6. wheel_assembly (offset at x=2.8)
    let r_whl = store.apply(Request::WheelAssembly {
        id_prefix: "w1".into(),
        parent: None,
        center: [2.8.into(), 0.52.into(), 0.0.into()],
        axis: Axis::X,
        tire_radius: 0.50.into(),
        rim_radius: 0.28.into(),
        width: 0.26.into(),
        lug_count: 8,
        material_tire: Some("mat_rubber".into()),
        material_rim: Some("mat_steel".into()),
        material_lug: Some("mat_brass".into()),
    });
    assert!(r_whl.ok, "wheel_assembly failed: {:?}", r_whl.message);
    let whl_nodes: Vec<_> = store.state.nodes.keys().filter(|k| k.starts_with("w1")).collect();
    assert!(whl_nodes.len() >= 10, "expected tire + rim + 8 lugs, got {whl_nodes:?}");

    // Check every generated mesh is valid and has positive volume when closed
    for (mid, m) in &store.state.meshes {
        m.data.validate().unwrap_or_else(|e| panic!("mesh {mid} invalid: {e}"));
        if m.closed {
            assert!(
                m.data.signed_volume() > 0.0,
                "macro mesh {mid} has non-positive volume"
            );
        }
    }

    // Check 0 self-clashes across all nodes via render_preview(Clash)
    let tmp = std::env::temp_dir().join(format!("reze_macros_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let clash_png = tmp.join("macros_clash.png");
    let rep = render_preview(
        &store.state.as_export_view(),
        &clash_png,
        320,
        240,
        None,
        None,
        RenderMode::Clash,
    )
    .unwrap();
    assert_eq!(
        rep.clash_triangles, 0,
        "joinery macros generated self-clashing geometry ({} clash tris)",
        rep.clash_triangles
    );

    // Verify RenderPreview Request also works cleanly
    let preview_png = tmp.join("macros_sheet.png");
    let r_prev = store.apply(Request::RenderPreview {
        path: preview_png.to_str().unwrap().into(),
        width: 320,
        height: 240,
        clip_id: None,
        time_s: None,
        mode: PreviewMode::Sheet2x2,
    });
    assert!(r_prev.ok, "render_preview failed: {:?}", r_prev.message);

    // Verify GLB export produces valid GLB v2 bytes
    let glb = export_glb_bytes(&store.state.as_export_view(), true).expect("export macro GLB");
    assert!(glb.len() > 128);
    assert_eq!(&glb[0..4], b"glTF");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn macros_reject_invalid_parameters_fail_closed() {
    let mut store = SceneStore::new();
    let rev0 = store.state.rev;

    let bad_ops = vec![
        // recessed_bezel with inner_radius >= outer_radius
        json!({
            "op": "recessed_bezel",
            "id_prefix": "bad_bez",
            "outer_radius": 0.03,
            "inner_radius": 0.05,
            "depth": 0.02
        }),
        // bolted_flange with bolt_count == 0
        json!({
            "op": "bolted_flange",
            "id_prefix": "bad_flg",
            "outer_radius": 0.1,
            "thickness": 0.02,
            "bolt_circle_radius": 0.07,
            "bolt_radius": 0.008,
            "bolt_height": 0.01,
            "bolt_count": 0
        }),
        // coiled_hose with zero turns or negative wire_radius
        json!({
            "op": "coiled_hose",
            "id_prefix": "bad_hose",
            "start": [0.0, 0.0, 0.0],
            "end": [0.0, 0.2, 0.0],
            "coil_radius": 0.02,
            "wire_radius": -0.005,
            "turns": 4
        }),
        // wheel_assembly with rim_radius >= tire_radius
        json!({
            "op": "wheel_assembly",
            "id_prefix": "bad_whl",
            "tire_radius": 0.2,
            "rim_radius": 0.3,
            "width": 0.2
        }),
    ];

    for op in bad_ops {
        let resp = apply_json(&mut store, op);
        assert!(!resp.ok, "invalid macro op unexpectedly succeeded");
    }
    assert_eq!(store.state.rev, rev0, "failed macro ops must not advance scene rev");
    let _ = ScalarInput::Number(1.0);
}

#[test]
fn trunnion_mount_pod_radius_and_inner_reach_reach_pod_cleanly() {
    let mut store = SceneStore::new();
    for (id, col, met, rgh) in [
        ("mat_steel", [0.72, 0.74, 0.78, 1.0], 0.90, 0.25),
        ("mat_brass", [0.82, 0.66, 0.32, 1.0], 0.92, 0.28),
    ] {
        assert!(store
            .apply(Request::CreateMaterial {
                id: id.into(),
                base_color: col,
                metallic: met,
                roughness: rgh,
                emissive: [0.0; 3],
                alpha_mode: Default::default(),
                clearcoat: None,
                double_sided: false,
                texture_id: None,
            })
            .ok);
    }

    // Pod cylinder centered at origin with radius 0.06 m along Y, trunnion spans 0.22 m along X
    let pod_r = 0.06;
    assert!(apply_json(
        &mut store,
        json!({
            "op": "create_mesh",
            "id": "pod_mesh",
            "recipe": {"op":"cylinder","r":pod_r,"h":0.16,"segs":32},
            "material_id": "mat_steel"
        }),
    )
    .ok);
    assert!(apply_json(
        &mut store,
        json!({"op":"create_node","id":"pod","mesh_id":"pod_mesh","translation":[0,0.3,0]}),
    )
    .ok);

    let r_trun = apply_json(
        &mut store,
        json!({
            "op": "trunnion_mount",
            "id_prefix": "tr_pod",
            "center": [0.0, 0.3, 0.0],
            "span": "220 mm",
            "axis": "x",
            "shaft_radius": "12 mm",
            "collar_radius": "20 mm",
            "bearing_width": "20 mm",
            "pod_radius": pod_r,
            "material_shaft": "mat_steel",
            "material_cap": "mat_brass"
        }),
    );
    assert!(r_trun.ok, "trunnion_mount with pod_radius failed: {:?}", r_trun.message);

    // Shafts must contact pod flush (gap_mm == 0, non-interpenetrating) and stay clear of bearing caps
    for sfx in ["l", "r"] {
        let shaft = format!("tr_pod_shaft_{sfx}");
        let cap = format!("tr_pod_cap_{sfx}");
        let qc_pod = store.apply(Request::QueryClearance {
            a: shaft.clone(),
            b: "pod".into(),
            clip_id: None,
            time_s: None,
        });
        assert!(qc_pod.ok);
        let d_pod = qc_pod.data.unwrap();
        assert_eq!(d_pod["interpenetrating"], false, "{shaft} interpenetrated pod: {d_pod}");
        assert!(
            d_pod["gap_mm"].as_f64().unwrap() < 0.05,
            "{shaft} should contact pod flush, got gap_mm={}",
            d_pod["gap_mm"]
        );

        let qc_cap = store.apply(Request::QueryClearance {
            a: shaft.clone(),
            b: cap.clone(),
            clip_id: None,
            time_s: None,
        });
        assert!(qc_cap.ok);
        let d_cap = qc_cap.data.unwrap();
        assert_eq!(d_cap["interpenetrating"], false, "{shaft} clashed {cap}: {d_cap}");
        assert!(d_cap["gap_mm"].as_f64().unwrap() >= 0.45);
    }

    // Small positive inner_reach <= shaft_bevel must produce valid positive-volume geometry without folded bevel
    let r_small = apply_json(
        &mut store,
        json!({
            "op": "trunnion_mount",
            "id_prefix": "tr_small",
            "center": [0.5, 0.3, 0.0],
            "span": "200 mm",
            "axis": "x",
            "shaft_radius": "20 mm",
            "collar_radius": "28 mm",
            "bearing_width": "20 mm",
            "inner_reach": "1 mm",
            "material_shaft": "mat_steel",
            "material_cap": "mat_brass"
        }),
    );
    assert!(r_small.ok, "small inner_reach failed: {:?}", r_small.message);
    let m_small = &store.state.meshes["tr_small_shaft_mesh"];
    m_small.data.validate().unwrap();
    assert!(m_small.data.signed_volume() > 0.0);

    // Over-reach (crosses center or violates pod_radius) must fail closed
    let rev_before = store.state.rev;
    let r_bad_reach = apply_json(
        &mut store,
        json!({
            "op": "trunnion_mount",
            "id_prefix": "tr_bad",
            "center": [1.0, 0.3, 0.0],
            "span": "100 mm",
            "axis": "x",
            "shaft_radius": "10 mm",
            "collar_radius": "16 mm",
            "bearing_width": "16 mm",
            "inner_reach": "49 mm"
        }),
    );
    assert!(!r_bad_reach.ok);
    assert_eq!(store.state.rev, rev_before);

    let r_bad_combo = apply_json(
        &mut store,
        json!({
            "op": "trunnion_mount",
            "id_prefix": "tr_bad2",
            "center": [1.0, 0.3, 0.0],
            "span": "200 mm",
            "axis": "x",
            "shaft_radius": "10 mm",
            "collar_radius": "16 mm",
            "bearing_width": "16 mm",
            "inner_reach": "60 mm",
            "pod_radius": "50 mm"
        }),
    );
    assert!(!r_bad_combo.ok);
    assert_eq!(store.state.rev, rev_before);

    // Valid GLB export
    let glb = export_glb_bytes(&store.state.as_export_view(), true).unwrap();
    assert_eq!(&glb[0..4], b"glTF");
}
