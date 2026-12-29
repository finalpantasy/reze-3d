use glam::{DQuat, DVec3};
use reze_export::export_glb_bytes;
use reze_protocol::{parse_wire_request, JointInput, Request, Response};
use reze_qa::{verify_glb, GateStatus, IntentSpec};
use reze_scene::wal::WalWriter;
use reze_scene::SceneStore;
use reze_types::scene::{ClipInterpolation, ClipKeyframe, ClipPath, ClipTrack};
use reze_types::ErrorCode;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn apply_json(store: &mut SceneStore, val: serde_json::Value) -> Response {
    let raw = serde_json::to_string(&val).unwrap();
    match parse_wire_request(&raw) {
        Ok(parsed) => store.apply_wire(parsed),
        Err(_) => store.apply_raw_expr_json(val, None, None),
    }
}

#[test]
fn clevis_linkage_adversarial_failures_and_zero_mm_bore_pin_alignment() {
    let mut store = SceneStore::new();
    assert!(store
        .apply(Request::PbrPreset {
            id: "steel".into(),
            preset: "steel".into(),
            base_color: None,
        })
        .ok);

    // 1. Zero-length / degenerate rod (anchor_a == anchor_b) -> InvalidParameter, rev unchanged
    let rev0 = store.state.rev;
    let r_zero = apply_json(
        &mut store,
        json!({
            "op": "clevis_linkage",
            "id_prefix": "deg",
            "anchor_a": [0.1, 0.2, 0.0],
            "anchor_b": [0.1, 0.2, 0.0],
            "axis": "z",
            "rod_radius": "4 mm",
            "clevis_width": "16 mm",
            "ear_radius": "9 mm",
            "pin_radius": "4 mm"
        }),
    );
    assert!(!r_zero.ok);
    assert_eq!(r_zero.code, Some(ErrorCode::InvalidParameter));
    assert_eq!(store.state.rev, rev0);
    assert!(!store.state.nodes.contains_key("deg_rod"));

    // 2. Unreachable endpoints (|b-a| = 0.25 m vs link_length = 0.10 m) -> InvalidParameter
    let r_unreach = apply_json(
        &mut store,
        json!({
            "op": "clevis_linkage",
            "id_prefix": "unreach",
            "anchor_a": [0.0, 0.0, 0.0],
            "anchor_b": [0.25, 0.0, 0.0],
            "axis": "z",
            "rod_radius": "4 mm",
            "clevis_width": "16 mm",
            "ear_radius": "9 mm",
            "pin_radius": "4 mm",
            "link_length": "100 mm"
        }),
    );
    assert!(!r_unreach.ok);
    assert_eq!(r_unreach.code, Some(ErrorCode::InvalidParameter));
    assert_eq!(store.state.rev, rev0);

    // 3. Out-of-plane animated endpoint failure: rest is planar (Z=0), t=0.5 moves along pin axis Z -> fails closed
    assert!(apply_json(&mut store, json!({"op":"create_node","id":"na","translation":[0,0,0]})).ok);
    assert!(apply_json(&mut store, json!({"op":"create_node","id":"nb_oop","translation":[0.12,0,0]})).ok);
    assert!(store
        .apply(Request::CreateClip {
            id: "oop_clip".into(),
            duration_s: 1.0,
            tracks: vec![ClipTrack {
                node_id: "nb_oop".into(),
                path: ClipPath::Translation,
                interpolation: ClipInterpolation::Linear,
                keyframes: vec![
                    ClipKeyframe { time_s: 0.0, value: vec![0.12, 0.0, 0.0] },
                    ClipKeyframe { time_s: 0.5, value: vec![0.12, 0.0, 0.04] },
                    ClipKeyframe { time_s: 1.0, value: vec![0.12, 0.0, 0.0] },
                ],
            }],
        })
        .ok);
    let rev_pre_oop = store.state.rev;
    let r_oop = apply_json(
        &mut store,
        json!({
            "op": "clevis_linkage",
            "id_prefix": "oop_lnk",
            "anchor_a": [0, 0, 0],
            "anchor_b": [0.12, 0, 0],
            "node_a": "na",
            "node_b": "nb_oop",
            "axis": "z",
            "rod_radius": "4 mm",
            "clevis_width": "16 mm",
            "ear_radius": "9 mm",
            "pin_radius": "4 mm",
            "link_length": "120 mm",
            "clip_id": "oop_clip",
            "samples": 11
        }),
    );
    assert!(!r_oop.ok, "out-of-plane animated clevis_linkage must fail closed");
    assert_eq!(r_oop.code, Some(ErrorCode::InvalidParameter));
    assert_eq!(store.state.rev, rev_pre_oop);
    assert_eq!(store.state.clips["oop_clip"].tracks.len(), 1);
    assert!(!store.state.nodes.contains_key("oop_lnk_rod"));

    // 4. Animated node_a / node_b clamp: 0.000 mm bore-to-pin center offset across all samples
    let link_len = 0.14_f64;
    let crank_r = 0.09_f64;
    let mut kfs_a = Vec::new();
    let mut kfs_b = Vec::new();
    let samples = 25usize;
    for i in 0..samples {
        let t = i as f64 / (samples - 1) as f64;
        let th = t * std::f64::consts::PI; // full 180 deg sweep
        let bx = crank_r * th.cos();
        let by = crank_r * th.sin();
        let ax = bx - (link_len * link_len - by * by).sqrt();
        kfs_a.push(ClipKeyframe { time_s: t, value: vec![ax, 0.0, 0.0] });
        kfs_b.push(ClipKeyframe {
            time_s: t,
            value: DQuat::from_rotation_z(th).to_array().to_vec(),
        });
    }
    assert!(apply_json(&mut store, json!({"op":"create_node","id":"slider_a","translation":[crank_r - link_len, 0, 0]})).ok);
    assert!(apply_json(&mut store, json!({"op":"create_node","id":"crank_b","translation":[0, 0, 0]})).ok);
    assert!(store
        .apply(Request::CreateClip {
            id: "stroke25".into(),
            duration_s: 1.0,
            tracks: vec![
                ClipTrack {
                    node_id: "slider_a".into(),
                    path: ClipPath::Translation,
                    interpolation: ClipInterpolation::Linear,
                    keyframes: kfs_a.clone(),
                },
                ClipTrack {
                    node_id: "crank_b".into(),
                    path: ClipPath::Rotation,
                    interpolation: ClipInterpolation::Linear,
                    keyframes: kfs_b,
                },
            ],
        })
        .ok);

    let r_ok = apply_json(
        &mut store,
        json!({
            "op": "clevis_linkage",
            "id_prefix": "cl_ok",
            "anchor_a": [crank_r - link_len, 0, 0],
            "anchor_b": [crank_r, 0, 0],
            "node_a": "slider_a",
            "node_b": "crank_b",
            "offset_b": [crank_r, 0, 0],
            "axis": "z",
            "rod_radius": "4 mm",
            "clevis_width": "16 mm",
            "ear_radius": "9 mm",
            "pin_radius": "4 mm",
            "link_length": "140 mm",
            "material_rod": "steel",
            "material_pin": "steel",
            "clip_id": "stroke25",
            "samples": 25
        }),
    );
    assert!(r_ok.ok, "valid animated clevis_linkage failed: {:?}", r_ok.message);

    let clip = &store.state.clips["stroke25"];
    let rod_t = clip.tracks.iter().find(|t| t.node_id == "cl_ok_rod" && t.path == ClipPath::Translation).unwrap();
    let rod_r = clip.tracks.iter().find(|t| t.node_id == "cl_ok_rod" && t.path == ClipPath::Rotation).unwrap();
    assert_eq!(rod_t.keyframes.len(), 25);
    assert_eq!(rod_r.keyframes.len(), 25);

    let pin_a_local = DVec3::from_array(store.state.nodes["cl_ok_pin_a"].translation);
    let pin_b_local = DVec3::from_array(store.state.nodes["cl_ok_pin_b"].translation);
    assert_eq!(pin_a_local, DVec3::ZERO);
    assert!((pin_b_local.x - link_len).abs() < 1e-9);

    for k in 0..samples {
        let th = (k as f64 / (samples - 1) as f64) * std::f64::consts::PI;
        let a_expected = DVec3::new(kfs_a[k].value[0], 0.0, 0.0);
        let b_expected = DVec3::new(crank_r * th.cos(), crank_r * th.sin(), 0.0);
        let rod_pos = DVec3::from_slice(&rod_t.keyframes[k].value);
        let rod_q = DQuat::from_slice(&rod_r.keyframes[k].value).normalize();

        let pin_a_world = rod_pos + rod_q * pin_a_local;
        let pin_b_world = rod_pos + rod_q * pin_b_local;
        assert!(
            (pin_a_world - a_expected).length() < 1e-6,
            "sample {k}: bore_a-to-pin_a offset {:.6} mm > 0.001 mm",
            (pin_a_world - a_expected).length() * 1000.0
        );
        assert!(
            (pin_b_world - b_expected).length() < 1e-6,
            "sample {k}: bore_b-to-pin_b offset {:.6} mm > 0.001 mm",
            (pin_b_world - b_expected).length() * 1000.0
        );
        if k > 0 {
            let dot: f64 = (0..4)
                .map(|c| rod_r.keyframes[k - 1].value[c] * rod_r.keyframes[k].value[c])
                .sum();
            assert!(dot >= 0.0, "quaternion discontinuity at sample {k}: dot={dot}");
        }
    }
}

#[test]
fn solve_2bone_ik_adversarial_edge_cases() {
    let mut store = SceneStore::new();
    let rev0 = store.state.rev;

    // 1. Zero-length bone failure -> InvalidParameter
    let r_zero = apply_json(
        &mut store,
        json!({
            "op": "solve_2bone_ik",
            "root": [0, 0, 0],
            "target": [0, 0.5, 0],
            "pole": [0, 0.5, 1],
            "len_a": "0.05 mm",
            "len_b": "0.4 m"
        }),
    );
    assert!(!r_zero.ok);
    assert_eq!(r_zero.code, Some(ErrorCode::InvalidParameter));
    assert_eq!(store.state.rev, rev0);

    // 2. Unreachable target -> clamped == true
    let r_unreach = apply_json(
        &mut store,
        json!({
            "op": "solve_2bone_ik",
            "root": [0, 0, 0],
            "target": [0, 1.8, 0],
            "pole": [0, 0.5, 1],
            "len_a": "0.4 m",
            "len_b": "0.4 m"
        }),
    );
    assert!(r_unreach.ok);
    let du = r_unreach.data.unwrap();
    assert_eq!(du["clamped"], true);
    assert!(du["reach_err_m"].as_f64().unwrap() > 0.99);
    let mid_u = DVec3::new(du["mid_pos"][0].as_f64().unwrap(), du["mid_pos"][1].as_f64().unwrap(), du["mid_pos"][2].as_f64().unwrap());
    let end_u = DVec3::new(du["end_pos"][0].as_f64().unwrap(), du["end_pos"][1].as_f64().unwrap(), du["end_pos"][2].as_f64().unwrap());
    assert!((mid_u.length() - 0.4).abs() < 1e-5);
    assert!(((end_u - mid_u).length() - 0.4).abs() < 1e-5);

    // 3. target == root (d < 1e-6) -> deterministic non-NaN clamped solve
    let r_same = apply_json(
        &mut store,
        json!({
            "op": "solve_2bone_ik",
            "root": [1.0, 2.0, 0.0],
            "target": [1.0, 2.0, 0.0],
            "pole": [1.0, 2.0, 1.0],
            "len_a": "0.5 m",
            "len_b": "0.3 m"
        }),
    );
    assert!(r_same.ok, "target==root failed: {:?}", r_same.message);
    let ds = r_same.data.unwrap();
    assert_eq!(ds["clamped"], true);
    let root_s = DVec3::new(1.0, 2.0, 0.0);
    let mid_s = DVec3::new(ds["mid_pos"][0].as_f64().unwrap(), ds["mid_pos"][1].as_f64().unwrap(), ds["mid_pos"][2].as_f64().unwrap());
    let end_s = DVec3::new(ds["end_pos"][0].as_f64().unwrap(), ds["end_pos"][1].as_f64().unwrap(), ds["end_pos"][2].as_f64().unwrap());
    assert!(((mid_s - root_s).length() - 0.5).abs() < 1e-5);
    assert!(((end_s - mid_s).length() - 0.3).abs() < 1e-5);

    // 4. Parented vs unparented nodes + clip keyframe upsert, sorting, and loop continuity
    assert!(apply_json(&mut store, json!({"op":"create_node","id":"p_a","translation":[0,0.9,0]})).ok);
    assert!(apply_json(&mut store, json!({"op":"create_node","id":"p_b","parent":"p_a","translation":[0,-0.45,0]})).ok);
    assert!(apply_json(&mut store, json!({"op":"create_node","id":"p_end","parent":"p_b","translation":[0,-0.45,0]})).ok);

    assert!(apply_json(&mut store, json!({"op":"create_node","id":"u_a","translation":[2,0.9,0]})).ok);
    assert!(apply_json(&mut store, json!({"op":"create_node","id":"u_b","translation":[2,0.45,0]})).ok);
    assert!(apply_json(&mut store, json!({"op":"create_node","id":"u_end","translation":[2,0.0,0]})).ok);

    let r_p = apply_json(
        &mut store,
        json!({
            "op": "solve_2bone_ik",
            "root": [0, 0.9, 0],
            "target": [0, 0.15, 0.30],
            "pole": [0, 0.5, 1.0],
            "len_a": "0.45 m",
            "len_b": "0.45 m",
            "aim_axis": [0, -1, 0],
            "node_a": "p_a",
            "node_b": "p_b",
            "end_node": "p_end"
        }),
    );
    assert!(r_p.ok);
    // Parented p_b preserves local translation [0, -0.45, 0]
    assert!((store.state.nodes["p_b"].translation[1] - (-0.45)).abs() < 1e-9);

    let r_u = apply_json(
        &mut store,
        json!({
            "op": "solve_2bone_ik",
            "root": [2, 0.9, 0],
            "target": [2, 0.15, 0.30],
            "pole": [2, 0.5, 1.0],
            "len_a": "0.45 m",
            "len_b": "0.45 m",
            "aim_axis": [0, -1, 0],
            "node_a": "u_a",
            "node_b": "u_b",
            "end_node": "u_end"
        }),
    );
    assert!(r_u.ok);
    let du2 = r_u.data.unwrap();
    let mid_u2 = DVec3::new(du2["mid_pos"][0].as_f64().unwrap(), du2["mid_pos"][1].as_f64().unwrap(), du2["mid_pos"][2].as_f64().unwrap());
    // Unparented u_b gets world mid_pos as translation
    assert!((DVec3::from_array(store.state.nodes["u_b"].translation) - mid_u2).length() < 1e-6);

    // Clip keyframe insertion out-of-order (1.0, 0.0, 0.5, replace 0.5) -> sorted & loop-continuous
    assert!(store.apply(Request::CreateClip { id: "ik_loop".into(), duration_s: 1.0, tracks: vec![] }).ok);
    for (t, tz) in [(1.0, 0.2), (0.0, 0.2), (0.5, 0.45), (0.5, 0.35)] {
        let resp = apply_json(
            &mut store,
            json!({
                "op": "solve_2bone_ik",
                "root": [0, 0.9, 0],
                "target": [0, 0.15, tz],
                "pole": [0, 0.5, 1.0],
                "len_a": "0.45 m",
                "len_b": "0.45 m",
                "aim_axis": [0, -1, 0],
                "node_a": "p_a",
                "node_b": "p_b",
                "clip_id": "ik_loop",
                "time_s": t
            }),
        );
        assert!(resp.ok);
    }
    let tr = store.state.clips["ik_loop"]
        .tracks
        .iter()
        .find(|t| t.node_id == "p_a" && t.path == ClipPath::Rotation)
        .unwrap();
    assert_eq!(tr.keyframes.len(), 3);
    assert!((tr.keyframes[0].time_s - 0.0).abs() < 1e-9);
    assert!((tr.keyframes[1].time_s - 0.5).abs() < 1e-9);
    assert!((tr.keyframes[2].time_s - 1.0).abs() < 1e-9);
    for w in tr.keyframes.windows(2) {
        let dot: f64 = (0..4).map(|i| w[0].value[i] * w[1].value[i]).sum();
        assert!(dot >= 0.0, "IK clip quaternion jump dot={dot}");
    }
    let loop_dot: f64 = (0..4).map(|i| tr.keyframes[0].value[i] * tr.keyframes[2].value[i]).sum();
    assert!(loop_dot > 0.9999, "t=0 and t=1 same target should match, dot={loop_dot}");
}

#[test]
fn clip_upsert_wal_replay_and_concurrency_adversarial() {
    let tmp = std::env::temp_dir().join(format!("reze_w4_wal_conc_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let wal_path = tmp.join("w4.wal");

    let mut store = SceneStore::new();
    let mut wal = WalWriter::open(&wal_path).unwrap();

    let mut exec_and_wal = |s: &mut SceneStore, raw: &str, expect_ok: bool| -> Response {
        let parsed = parse_wire_request(raw).ok();
        let resp = match parsed {
            Some(p) => {
                let mutating = WalWriter::is_mutating_op(&p.request);
                let r = s.apply_wire(p);
                if r.ok && mutating {
                    wal.append_frame(raw).unwrap();
                }
                r
            }
            None => {
                let val: serde_json::Value = serde_json::from_str(raw).unwrap();
                let r = s.apply_raw_expr_json(val, None, None);
                if r.ok {
                    wal.append_frame(raw).unwrap();
                }
                r
            }
        };
        assert_eq!(resp.ok, expect_ok, "raw={raw}, resp={resp:?}");
        resp
    };

    exec_and_wal(&mut store, r#"{"op":"set_param","name":"p_w","value":0.3}"#, true);
    exec_and_wal(&mut store, r#"{"op":"set_param","name":"p_m","value":0.8}"#, true);
    exec_and_wal(&mut store, r#"{"op":"create_material","id":"mat1","metallic":"$p_m","roughness":0.25,"upsert":true}"#, true);
    exec_and_wal(&mut store, r#"{"op":"create_mesh","id":"m1","material_id":"mat1","recipe":{"op":"box","w":"$p_w","h":0.2,"d":0.2},"upsert":true}"#, true);
    exec_and_wal(&mut store, r#"{"op":"create_node","id":"n1","mesh_id":"m1"}"#, true);

    // Upsert clearing stale $param bindings on both mat1 and m1
    exec_and_wal(&mut store, r#"{"op":"create_material","id":"mat1","metallic":0.1,"roughness":0.6,"upsert":true}"#, true);
    exec_and_wal(&mut store, r#"{"op":"create_mesh","id":"m1","material_id":"mat1","recipe":{"op":"box","w":0.5,"h":0.2,"d":0.2},"upsert":true}"#, true);
    // Changing $p_m and $p_w must NOT alter mat1 or m1
    exec_and_wal(&mut store, r#"{"op":"set_param","name":"p_m","value":0.99}"#, true);
    exec_and_wal(&mut store, r#"{"op":"set_param","name":"p_w","value":2.0}"#, true);
    assert!((store.state.materials["mat1"].1.metallic - 0.1).abs() < 1e-6);
    assert!((store.state.meshes["m1"].data.bounds().1[0] - 0.25).abs() < 1e-4);

    // Create clip, then attempt atomic invalid update_clip -> must fail without mutating clip or rev
    exec_and_wal(
        &mut store,
        r#"{"op":"create_clip","id":"c1","duration_s":2.0,"tracks":[{"node_id":"n1","path":"translation","keyframes":[{"time_s":0.0,"value":[0,0,0]},{"time_s":2.0,"value":[1,0,0]}]}]}"#,
        true,
    );
    let rev_before_bad_uc = store.state.rev;
    let bad_uc = exec_and_wal(
        &mut store,
        r#"{"op":"update_clip","id":"c1","duration_s":5.0,"tracks":[{"node_id":"missing_node","path":"translation","keyframes":[{"time_s":0.0,"value":[0,0,0]}]}]}"#,
        false,
    );
    assert_eq!(bad_uc.code, Some(ErrorCode::NotFound));
    assert_eq!(store.state.rev, rev_before_bad_uc);
    assert!((store.state.clips["c1"].duration_s - 2.0).abs() < 1e-9);

    // Delete clip + undo/redo checks (outside WAL test sequence, or with recreate via upsert)
    let h_c1 = store.state.clips["c1"].handle;
    assert!(store.apply(Request::DeleteClip { id: "c1".into() }).ok);
    assert!(!store.state.clips.contains_key("c1"));
    assert!(store.apply(Request::Undo).ok);
    assert_eq!(store.state.clips["c1"].handle, h_c1);
    assert!(store.state.clip_revs.contains_key("c1"));
    assert!(store.apply(Request::Redo).ok);
    assert!(!store.state.clips.contains_key("c1"));
    // Restore c1 via Undo so WAL & live stay aligned, then apply WAL-recorded delete_clip + upsert
    assert!(store.apply(Request::Undo).ok);
    exec_and_wal(&mut store, r#"{"op":"delete_clip","id":"c1"}"#, true);
    exec_and_wal(
        &mut store,
        r#"{"op":"update_clip","id":"c2","duration_s":1.5,"upsert":true,"tracks":[{"node_id":"n1","path":"translation","keyframes":[{"time_s":0.0,"value":[0,0,0]},{"time_s":1.5,"value":[0.5,0,0]}]}]}"#,
        true,
    );

    // base_rev StaleRevision on concurrent clip / upsert conflict
    let stale_rev = store.state.rev;
    exec_and_wal(&mut store, r#"{"op":"update_clip","id":"c2","duration_s":2.5}"#, true);
    let r_stale_clip = store.apply_wire(
        parse_wire_request(&format!(
            r#"{{"op":"update_clip","id":"c2","duration_s":9.0,"base_rev":{stale_rev}}}"#
        ))
        .unwrap(),
    );
    assert!(!r_stale_clip.ok);
    assert_eq!(r_stale_clip.code, Some(ErrorCode::StaleRevision));
    assert_eq!(r_stale_clip.rolled_back, Some(true));

    let r_stale_del = store.apply_wire(
        parse_wire_request(&format!(
            r#"{{"op":"delete_clip","id":"c2","base_rev":{stale_rev}}}"#
        ))
        .unwrap(),
    );
    assert!(!r_stale_del.ok);
    assert_eq!(r_stale_del.code, Some(ErrorCode::StaleRevision));
    assert!(store.state.clips.contains_key("c2"));

    // Upsert conflict on mesh m1 vs node n1
    let rev_before_mesh_up = store.state.rev;
    exec_and_wal(
        &mut store,
        r#"{"op":"transform_node","id":"n1","mode":"delta","translation":[0.1,0,0]}"#,
        true,
    );
    let r_stale_mesh_up = store.apply_wire(
        parse_wire_request(&format!(
            r#"{{"op":"create_mesh","id":"m1","material_id":"mat1","upsert":true,"recipe":{{"op":"box","w":1.0,"h":0.2,"d":0.2}},"base_rev":{rev_before_mesh_up}}}"#
        ))
        .unwrap(),
    );
    assert!(!r_stale_mesh_up.ok);
    assert_eq!(r_stale_mesh_up.code, Some(ErrorCode::StaleRevision));
    assert_eq!(r_stale_mesh_up.rolled_back, Some(true));

    // WAL replay parity across restart
    let expected_sha = sha256_hex(&export_glb_bytes(&store.state.as_export_view(), true).unwrap());
    drop(wal);

    let (_w2, frames) = WalWriter::open_and_recover(&wal_path).unwrap();
    let mut recovered = SceneStore::new();
    for f in frames {
        let r = match parse_wire_request(&f) {
            Ok(p) => recovered.apply_wire(p),
            Err(_) => recovered.apply_raw_expr_json(serde_json::from_str(&f).unwrap(), None, None),
        };
        assert!(r.ok, "WAL replay failed on '{f}': {:?}", r.message);
    }
    let recovered_sha = sha256_hex(&export_glb_bytes(&recovered.state.as_export_view(), true).unwrap());
    assert_eq!(expected_sha, recovered_sha);

    let _ = std::fs::remove_dir_all(&tmp);
}

fn review_run(s: &mut SceneStore, v: Value) -> Response {
    s.apply(serde_json::from_value::<Request>(v).unwrap())
}
fn review_ok(s: &mut SceneStore, v: Value) -> Response {
    let r = review_run(s, v.clone());
    assert!(r.ok, "{v}: {:?}", r.message);
    r
}
fn review_boxed(s: &mut SceneStore, id: &str, size: f64, at: [f64; 3]) {
    review_ok(
        s,
        json!({"op":"create_mesh","id":format!("m_{id}"),"recipe":{"op":"box","w":size,"h":size,"d":size}}),
    );
    review_ok(
        s,
        json!({"op":"create_node","id":id,"mesh_id":format!("m_{id}"),"translation":at}),
    );
}
fn review_clip(node: &str, end: [f64; 4]) -> Value {
    json!({"op":"create_clip","id":"c","duration_s":1.0,"tracks":[{"node_id":node,"path":"rotation","interpolation":"LINEAR",
        "keyframes":[{"time_s":0.0,"value":[0.0,0.0,0.0,1.0]},{"time_s":1.0,"value":end}]}]})
}
fn review_glb(s: &SceneStore) -> Vec<u8> {
    export_glb_bytes(&s.state.as_export_view(), true).unwrap()
}
fn review_check(s: &SceneStore, intent: Value) -> reze_qa::QaReceipt {
    let raw = serde_json::to_vec(&intent).unwrap();
    let spec: IntentSpec = serde_json::from_value(intent).unwrap();
    verify_glb(&review_glb(s), Some(&spec), Some(&raw))
}

#[test]
fn deleting_an_animated_part_keeps_the_scene_exportable_and_undoable() {
    let mut s = SceneStore::new();
    review_boxed(&mut s, "a", 1.0, [0.0; 3]);
    review_ok(&mut s, review_clip("a", [0.0, 0.0, 0.7071068, 0.7071068]));
    let before = review_glb(&s);
    let r = review_ok(&mut s, json!({"op":"delete_node","id":"a"}));
    assert!(!r.warnings.is_empty());
    review_glb(&s);
    review_ok(&mut s, json!({"op":"undo"}));
    assert_eq!(review_glb(&s), before);
}

#[test]
fn deleting_unrelated_node_preserves_skeleton_joint_clip_tracks() {
    let mut s = SceneStore::new();
    review_boxed(&mut s, "prop", 0.5, [2.0, 0.0, 0.0]);
    review_boxed(&mut s, "skin_node", 1.0, [0.0; 3]);
    assert!(s
        .apply(Request::CreateSkeleton {
            id: "rig".into(),
            joints: vec![
                JointInput {
                    name: "root".into(),
                    parent: None,
                    translation: [0.0.into(), 0.0.into(), 0.0.into()],
                    rotation: None,
                    scale: [1.0, 1.0, 1.0],
                },
                JointInput {
                    name: "arm".into(),
                    parent: Some("root".into()),
                    translation: [0.0.into(), 0.5.into(), 0.0.into()],
                    rotation: None,
                    scale: [1.0, 1.0, 1.0],
                },
            ],
        })
        .ok);
    review_ok(
        &mut s,
        json!({
            "op":"bind_skin",
            "node_id":"skin_node",
            "skeleton_id":"rig",
            "mode":{"mode":"auto_distance"}
        }),
    );
    review_ok(&mut s, review_clip("rig::arm", [0.0, 0.0, 0.7071068, 0.7071068]));

    let r = review_ok(&mut s, json!({"op":"delete_node","id":"prop"}));
    assert!(
        s.state.clips.contains_key("c"),
        "skeleton clip must survive deleting unrelated node"
    );
    assert_eq!(s.state.clips["c"].tracks.len(), 1);
    assert!(r.warnings.is_empty(), "unexpected warnings: {:?}", r.warnings);
    review_glb(&s);

    // Concurrency: deleting a node referenced by a clip conflicts with a concurrent clip edit
    review_boxed(&mut s, "other", 0.4, [3.0, 0.0, 0.0]);
    review_ok(
        &mut s,
        json!({
            "op":"create_clip",
            "id":"other_clip",
            "duration_s":1.0,
            "tracks":[{"node_id":"other","path":"translation","interpolation":"LINEAR","keyframes":[{"time_s":0.0,"value":[3,0,0]},{"time_s":1.0,"value":[4,0,0]}]}]
        }),
    );
    let base_rev = s.state.rev;
    review_ok(
        &mut s,
        json!({"op":"update_clip","id":"other_clip","duration_s":2.0}),
    );
    let stale_del = s.apply_wire(
        parse_wire_request(&format!(
            r#"{{"op":"delete_node","id":"other","base_rev":{base_rev}}}"#
        ))
        .unwrap(),
    );
    assert!(!stale_del.ok);
    assert_eq!(stale_del.code, Some(ErrorCode::StaleRevision));
}

#[test]
fn bad_clips_and_materials_are_rejected_and_quaternions_stored_unit_length() {
    let mut s = SceneStore::new();
    review_boxed(&mut s, "a", 1.0, [0.0; 3]);
    let mut dup = review_clip("a", [0.0, 0.0, 1.0, 0.0]);
    let t = dup["tracks"][0].clone();
    dup["tracks"].as_array_mut().unwrap().push(t);
    assert!(!review_run(&mut s, dup).ok);
    let mut late = review_clip("a", [0.0, 0.0, 1.0, 0.0]);
    late["duration_s"] = json!(0.1);
    assert!(!review_run(&mut s, late).ok);
    assert!(!review_run(&mut s, json!({"op":"create_material","id":"x","metallic":5.0})).ok);
    assert!(
        !review_run(
            &mut s,
            json!({"op":"create_material","id":"x2","metallic":5.0,"upsert":true})
        )
        .ok
    );
    review_ok(&mut s, review_clip("a", [0.0, 0.0, 2.0, 2.0]));
    assert!(!review_check(&s, json!({"required_clips":["c"]})).has_finding_code("ANIM_NON_UNIT_QUATERNION"));
}

#[test]
fn a_revision_number_never_names_two_scenes() {
    let mut s = SceneStore::new();
    review_boxed(&mut s, "a", 1.0, [0.0; 3]);
    let first = review_ok(
        &mut s,
        json!({"op":"transform_node","id":"a","translation":[1.0,0.0,0.0]}),
    )
    .rev;
    review_ok(&mut s, json!({"op":"undo"}));
    let second = review_ok(
        &mut s,
        json!({"op":"transform_node","id":"a","translation":[9.0,0.0,0.0]}),
    )
    .rev;
    assert_ne!(first, second);
}

#[test]
fn op_log_replays_after_load_undo_and_redo() {
    let dir = std::env::temp_dir().join(format!("reze-review-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let scene = dir.join("s.json").to_string_lossy().into_owned();
    let log = dir.join("ops.jsonl");
    let mut s = SceneStore::new();
    review_boxed(&mut s, "a", 1.0, [0.0; 3]);
    review_ok(&mut s, json!({"op":"save_scene","path":scene}));
    let mut s = SceneStore::new();
    review_ok(&mut s, json!({"op":"load_scene","path":scene}));
    for x in 1..=3 {
        review_ok(
            &mut s,
            json!({"op":"transform_node","id":"a","translation":[x as f64,0.0,0.0]}),
        );
    }
    review_ok(&mut s, json!({"op":"undo"}));
    review_ok(&mut s, json!({"op":"undo"}));
    review_ok(&mut s, json!({"op":"redo"}));
    std::fs::write(&log, s.op_log().join("\n")).unwrap();
    let mut t = SceneStore::new();
    review_ok(&mut t, json!({"op":"replay_log","path":log.to_string_lossy()}));
    assert_eq!(review_glb(&s), review_glb(&t));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn checker_rejects_missing_clip_swallowed_part_lost_joint_and_empty_intent() {
    let mut s = SceneStore::new();
    review_boxed(&mut s, "big", 2.0, [0.0; 3]);
    review_boxed(&mut s, "small", 0.2, [0.0; 3]);
    let r = review_check(
        &s,
        json!({"required_clips":["c"],"clearance_pairs":[{"a":"big","b":"small","min_clearance_m":0.01}]}),
    );
    assert!(r.has_finding_code("REQUIRED_CLIP_MISSING"));
    assert!(r.has_finding_code("CLEARANCE_INTERPENETRATION"));
    assert_ne!(review_check(&s, json!({})).gate, GateStatus::PassScope);

    let mut s = SceneStore::new();
    review_boxed(&mut s, "a", 1.0, [0.0; 3]);
    review_boxed(&mut s, "b", 1.0, [1.001, 0.0, 0.0]);
    review_ok(
        &mut s,
        json!({"op":"create_clip","id":"c","duration_s":1.0,"tracks":[{"node_id":"b","path":"translation","interpolation":"LINEAR",
        "keyframes":[{"time_s":0.0,"value":[1.001,0.0,0.0]},{"time_s":1.0,"value":[50.0,0.0,0.0]}]}]}),
    );
    let r = review_check(
        &s,
        json!({"required_clips":["c"],"contact_pairs":[{"a":"a","b":"b","max_gap_m":0.01}]}),
    );
    assert!(r.has_finding_code("CONTACT_LOST_IN_MOTION"));

    // Valid control: separate parts with a real clip still pass
    let mut s = SceneStore::new();
    review_boxed(&mut s, "a", 1.0, [0.0; 3]);
    review_boxed(&mut s, "b", 0.9, [3.0, 0.0, 0.0]); // different size: identical meshes are flagged for review
    review_ok(&mut s, review_clip("b", [0.0, 0.0, 0.7071068, 0.7071068]));
    let r = review_check(
        &s,
        json!({"required_clips":["c"],"clearance_pairs":[{"a":"a","b":"b","min_clearance_m":0.01}]}),
    );
    assert_eq!(r.gate, GateStatus::PassScope, "{:?}", r.findings);
}

fn two_material_glb() -> Vec<u8> {
    let mut bin = Vec::new();
    for v in [
        0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 2.0, 1.0, 0.0, 2.0, 0.0, 1.0, 2.0,
    ] {
        bin.extend(v.to_le_bytes());
    }
    let prim = |acc: u32, mat: u32| json!({"attributes":{"POSITION":acc},"material":mat});
    let acc = |off: u32, z: f32| {
        json!({"bufferView":0,"byteOffset":off,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,z],"max":[1,1,z]})
    };
    let mut js = json!({
        "asset":{"version":"2.0"},
        "scene":0,
        "scenes":[{"nodes":[0]}],
        "nodes":[{"name":"car","mesh":0,"translation":[5.0,0.0,0.0]}],
        "meshes":[{"name":"body","primitives":[prim(0,0),prim(1,1)]}],
        "materials":[
            {"name":"paint","pbrMetallicRoughness":{"baseColorFactor":[1.0,0.0,0.0,1.0]}},
            {"name":"glass","pbrMetallicRoughness":{"baseColorFactor":[0.0,0.0,1.0,1.0]}}
        ],
        "buffers":[{"byteLength":bin.len()}],
        "bufferViews":[{"buffer":0,"byteLength":bin.len()}],
        "accessors":[acc(0,0.0),acc(36,2.0)]
    })
    .to_string()
    .into_bytes();
    while js.len() % 4 != 0 {
        js.push(b' ');
    }
    let mut out = b"glTF".to_vec();
    for n in [2u32, (28 + js.len() + bin.len()) as u32, js.len() as u32] {
        out.extend(n.to_le_bytes());
    }
    out.extend(b"JSON");
    out.extend(js);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(bin);
    out
}

#[test]
fn every_material_of_a_mesh_survives_import() {
    let path = std::env::temp_dir().join(format!("reze_two_materials_{}.glb", std::process::id()));
    std::fs::write(&path, two_material_glb()).unwrap();
    let mut s = SceneStore::new();
    let r = s.apply(
        serde_json::from_value::<Request>(json!({"op":"import_glb","path":path})).unwrap(),
    );
    std::fs::remove_file(&path).ok();
    assert!(r.ok, "{:?}", r.message);
    let glb = export_glb_bytes(&s.state.as_export_view(), true).unwrap();
    let n = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let g: Value = serde_json::from_slice(&glb[20..20 + n]).unwrap();
    let mut used: Vec<u64> = g["meshes"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|m| m["primitives"].as_array().unwrap())
        .filter_map(|p| p["material"].as_u64())
        .collect();
    used.sort_unstable();
    used.dedup();
    assert_eq!(used.len(), 2, "a material was lost: {}", g["meshes"]);
    // the second material still hangs under the moved node
    assert_eq!(
        g["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["mesh"].is_u64())
            .count(),
        2
    );
}

#[test]
fn wave5_ik_singular_parent_zero_quat_duplicate_targets_and_wal_read() {
    // 1. read_wal_frames must report non-zero truncated_tail_bytes and NOT truncate/mutate disk
    let tmp = std::env::temp_dir().join(format!("reze_w5_wal_read_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let wal_path = tmp.join("test.wal");
    {
        let mut w = WalWriter::open(&wal_path).unwrap();
        w.append_frame(r#"{"op":"create_material","id":"m1"}"#).unwrap();
    }
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&wal_path).unwrap();
        f.write_all(b"RZW1\x10\x00\x00\x00\x00\x00\x00\x00partial").unwrap();
    }
    let orig_len = std::fs::metadata(&wal_path).unwrap().len();
    let (frames, tail) = reze_scene::wal::read_wal_frames(&wal_path).unwrap();
    assert_eq!(frames.len(), 1);
    assert_eq!(tail, 19);
    assert_eq!(std::fs::metadata(&wal_path).unwrap().len(), orig_len);
    let _ = std::fs::remove_dir_all(&tmp);

    // 2. solve_2bone_ik: duplicate target ids rejected; huge coords rejected; singular parent handled cleanly
    let mut store = SceneStore::new();
    assert!(apply_json(&mut store, json!({"op":"create_node","id":"ik_a","translation":[0,0,0]})).ok);
    assert!(apply_json(&mut store, json!({"op":"create_node","id":"ik_b","translation":[0,0.5,0]})).ok);

    let dup_tgt = apply_json(
        &mut store,
        json!({
            "op":"solve_2bone_ik",
            "root":[0,0,0],
            "target":[0,0.6,0.2],
            "pole":[0,0.3,1.0],
            "len_a":"0.5 m",
            "len_b":"0.5 m",
            "node_a":"ik_a",
            "node_b":"ik_a"
        }),
    );
    assert!(!dup_tgt.ok);
    assert_eq!(dup_tgt.code, Some(ErrorCode::InvalidParameter));

    let huge_ik = apply_json(
        &mut store,
        json!({
            "op":"solve_2bone_ik",
            "root":[0,0,0],
            "target":[1e160,0,0],
            "pole":[0,1,0],
            "len_a":"1e160 m",
            "len_b":"1e160 m"
        }),
    );
    assert!(!huge_ik.ok);
    assert_eq!(huge_ik.code, Some(ErrorCode::InvalidParameter));

    // Zero-quat & singular zero-scale parent node must fail closed (InvalidParameter) rather than panicking
    let mut sing_store = SceneStore::new();
    assert!(apply_json(&mut sing_store, json!({"op":"create_node","id":"p_zero"})).ok);
    sing_store.state.nodes.get_mut("p_zero").unwrap().scale = [0.0, 1.0, 1.0];
    sing_store.state.nodes.get_mut("p_zero").unwrap().rotation = [0.0, 0.0, 0.0, 0.0];
    assert!(apply_json(&mut sing_store, json!({"op":"create_node","id":"child_b","parent":"p_zero"})).ok);
    let sing_ik = apply_json(
        &mut sing_store,
        json!({
            "op":"solve_2bone_ik",
            "root":[0,0,0],
            "target":[0,0.5,0.2],
            "pole":[0,0.3,1],
            "len_a":"0.5 m",
            "len_b":"0.5 m",
            "node_b":"child_b"
        }),
    );
    assert!(!sing_ik.ok);
    assert_eq!(sing_ik.code, Some(ErrorCode::InvalidParameter));
}
