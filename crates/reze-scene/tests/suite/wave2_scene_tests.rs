use reze_export::export_glb_bytes;
use reze_ops::GeomOp;
use reze_protocol::{
    parse_wire_request, AnchorKind, JointInput, Request, Response, SkinBindMode, TransformMode,
};
use reze_scene::wal::WalWriter;
use reze_scene::SceneStore;
use reze_types::{ErrorCode, ScalarInput};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

#[cfg(windows)]
fn current_rss_bytes() -> u64 {
    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(
            process: isize,
            ppsmem_counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
    let mut pmc = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        ..Default::default()
    };
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
    if ok != 0 {
        pmc.working_set_size as u64
    } else {
        0
    }
}

#[cfg(not(windows))]
fn current_rss_bytes() -> u64 {
    0
}

fn send_raw_wire(store: &mut SceneStore, raw_json: &str) -> Response {
    match parse_wire_request(raw_json) {
        Ok(parsed) => store.apply_wire(parsed),
        Err(_) => {
            let val: serde_json::Value = serde_json::from_str(raw_json).unwrap();
            store.apply_raw_expr_json(val, None, None)
        }
    }
}

#[test]
fn skinning_rejects_zero_negative_oob_weights_and_exports_valid_auto_skin() {
    let mut store = SceneStore::new();
    assert!(store
        .apply(Request::CreateMesh {
            id: "bar_m".into(),
            closed: true,
            recipe: GeomOp::Box {
                w: 0.2.into(),
                h: 1.0.into(),
                d: 0.2.into(),
                segs: [1, 4, 1],
            },
            material_id: None,
        })
        .ok);
    assert!(store
        .apply(Request::CreateNode {
            id: "bar".into(),
            parent: None,
            pivot: [0.0.into(), 0.0.into(), 0.0.into()],
            translation: [0.0.into(), 0.0.into(), 0.0.into()],
            rotation: None,
            scale: [1.0, 1.0, 1.0],
            mesh_id: Some("bar_m".into()),
            material_override: None,
        })
        .ok);
    assert!(store
        .apply(Request::CreateSkeleton {
            id: "rig".into(),
            joints: vec![
                JointInput {
                    name: "root".into(),
                    parent: None,
                    translation: [0.0.into(), (-0.5).into(), 0.0.into()],
                    rotation: None,
                    scale: [1.0, 1.0, 1.0],
                },
                JointInput {
                    name: "tip".into(),
                    parent: Some("root".into()),
                    translation: [0.0.into(), 1.0.into(), 0.0.into()],
                    rotation: None,
                    scale: [1.0, 1.0, 1.0],
                },
            ],
        })
        .ok);

    let vcount = store.state.meshes["bar_m"].data.positions.len();

    // 1. All-zero weights rejected
    let r_zero = store.apply(Request::BindSkin {
        node_id: "bar".into(),
        mesh_id: None,
        skeleton_id: "rig".into(),
        mode: SkinBindMode::Explicit {
            joints: vec![[0, 0, 0, 0]; vcount],
            weights: vec![[0.0, 0.0, 0.0, 0.0]; vcount],
        },
    });
    assert!(!r_zero.ok);

    // 2. Negative weights rejected
    let mut neg_w = vec![[1.0, 0.0, 0.0, 0.0]; vcount];
    neg_w[0] = [-0.25, 1.25, 0.0, 0.0];
    let r_neg = store.apply(Request::BindSkin {
        node_id: "bar".into(),
        mesh_id: None,
        skeleton_id: "rig".into(),
        mode: SkinBindMode::Explicit {
            joints: vec![[0, 1, 0, 0]; vcount],
            weights: neg_w,
        },
    });
    assert!(!r_neg.ok);

    // 3. OOB joint index rejected
    let mut oob_j = vec![[0, 0, 0, 0]; vcount];
    oob_j[0] = [7, 0, 0, 0];
    let r_oob = store.apply(Request::BindSkin {
        node_id: "bar".into(),
        mesh_id: None,
        skeleton_id: "rig".into(),
        mode: SkinBindMode::Explicit {
            joints: oob_j,
            weights: vec![[1.0, 0.0, 0.0, 0.0]; vcount],
        },
    });
    assert!(!r_oob.ok);

    // 4. Mismatched length rejected
    let r_len = store.apply(Request::BindSkin {
        node_id: "bar".into(),
        mesh_id: None,
        skeleton_id: "rig".into(),
        mode: SkinBindMode::Explicit {
            joints: vec![[0, 0, 0, 0]; 1],
            weights: vec![[1.0, 0.0, 0.0, 0.0]; 1],
        },
    });
    assert!(!r_len.ok);

    // 5. Explicit weights are relative. Tiny and very large finite pairs
    // both normalize, and only a zero-weight lane can ignore a missing joint.
    let bind = |joints, weights| Request::BindSkin {
        node_id: "bar".into(),
        mesh_id: None,
        skeleton_id: "rig".into(),
        mode: SkinBindMode::Explicit {
            joints: vec![joints; vcount],
            weights: vec![weights; vcount],
        },
    };
    let tiny = 2f32.powi(-20);
    assert!(!store.apply(bind([0, 7, 0, 0], [1.0 - tiny, tiny, 0.0, 0.0])).ok);
    for size in [1e-12, f32::MAX] {
        let response = store.apply(bind([0, 1, 7, 0], [size, size, 0.0, 0.0]));
        assert!(response.ok, "{:?}", response.message);
        let bound = &store.state.meshes["bar_m"].data;
        assert_eq!(bound.joints[0], [0, 1, 0, 0]);
        assert_eq!(bound.weights[0], [0.5, 0.5, 0.0, 0.0]);
    }

    // 6. Valid AutoDistance skin binds & exports valid GLB
    let r_auto = store.apply(Request::BindSkin {
        node_id: "bar".into(),
        mesh_id: None,
        skeleton_id: "rig".into(),
        mode: SkinBindMode::AutoDistance {
            max_influences: 2,
            falloff: 2.0,
        },
    });
    assert!(r_auto.ok, "auto skin failed: {:?}", r_auto.message);
    let glb = export_glb_bytes(&store.state.as_export_view(), true).unwrap();
    assert!(!glb.is_empty());
}

#[test]
fn snap_contact_zero_mm_gap_verified_by_query_clearance() {
    let mut store = SceneStore::new();
    assert!(store
        .apply(Request::CreateMesh {
            id: "blk".into(),
            closed: true,
            recipe: GeomOp::Box {
                w: 0.4.into(),
                h: 0.4.into(),
                d: 0.4.into(),
                segs: [1, 1, 1],
            },
            material_id: None,
        })
        .ok);
    assert!(store
        .apply(Request::CreateNode {
            id: "base".into(),
            parent: None,
            pivot: [0.0.into(), 0.0.into(), 0.0.into()],
            translation: [0.0.into(), 0.2.into(), 0.0.into()],
            rotation: None,
            scale: [1.0, 1.0, 1.0],
            mesh_id: Some("blk".into()),
            material_override: None,
        })
        .ok);
    assert!(store
        .apply(Request::CreateNode {
            id: "top".into(),
            parent: None,
            pivot: [0.0.into(), 0.0.into(), 0.0.into()],
            translation: [0.05.into(), 2.0.into(), 0.0.into()],
            rotation: None,
            scale: [1.0, 1.0, 1.0],
            mesh_id: Some("blk".into()),
            material_override: None,
        })
        .ok);

    let r_snap = store.apply(Request::SnapContact {
        node_id: "top".into(),
        target: "base".into(),
        my_anchor: AnchorKind::MinY,
        target_anchor: AnchorKind::MaxY,
        gap: 0.0.into(),
    });
    assert!(r_snap.ok, "snap_contact failed: {:?}", r_snap.message);

    let r_clr = store.apply(Request::QueryClearance {
        a: "base".into(),
        b: "top".into(),
        clip_id: None,
        time_s: None,
    });
    assert!(r_clr.ok, "query_clearance failed: {:?}", r_clr.message);
    let data = r_clr.data.unwrap();
    let gap_mm = data["gap_mm"].as_f64().unwrap();
    let interpenetrating = data["interpenetrating"].as_bool().unwrap();
    assert!(gap_mm.abs() <= 1e-3, "expected 0.000 mm gap, got {gap_mm}");
    assert!(!interpenetrating, "flush 0.000 mm contact must not report interpenetration");

    // Snap with explicit 5 mm gap
    assert!(store
        .apply(Request::SnapContact {
            node_id: "top".into(),
            target: "base".into(),
            my_anchor: AnchorKind::MinY,
            target_anchor: AnchorKind::MaxY,
            gap: "5 mm".into(),
        })
        .ok);
    let r_clr5 = store.apply(Request::QueryClearance {
        a: "base".into(),
        b: "top".into(),
        clip_id: None,
        time_s: None,
    });
    let d5 = r_clr5.data.unwrap();
    assert!((d5["gap_mm"].as_f64().unwrap() - 5.0).abs() <= 1e-2);
    assert!(!d5["interpenetrating"].as_bool().unwrap());
}

#[test]
fn wheelbase_cascade_and_save_load_scene_persistence() {
    let tmp = std::env::temp_dir().join(format!("reze_scene_expr_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let scene_path = tmp.join("truck.scene.json");

    let mut store = SceneStore::new();
    assert!(send_raw_wire(&mut store, r#"{"op":"set_param","name":"wheelbase","value":3.8}"#).ok);
    assert!(send_raw_wire(
        &mut store,
        r#"{"op":"create_mesh","id":"chassis","closed":true,"recipe":{"op":"box","w":2.4,"h":0.3,"d":"$wheelbase + 1.2"}}"#
    )
    .ok);
    assert!(send_raw_wire(
        &mut store,
        r#"{"op":"create_node","id":"chassis_node","mesh_id":"chassis"}"#
    )
    .ok);
    assert!(send_raw_wire(
        &mut store,
        r#"{"op":"create_node","id":"rear_axle","translation":[0,0.4,"-$wheelbase * 0.5"]}"#
    )
    .ok);

    let (bmin0, bmax0) = store.state.meshes["chassis"].data.bounds();
    assert!(((bmax0[2] - bmin0[2]) as f64 - 5.0).abs() < 1e-4);
    assert!((store.state.nodes["rear_axle"].translation[2] - (-1.9)).abs() < 1e-6);

    assert!(store
        .apply(Request::SaveScene {
            path: scene_path.to_str().unwrap().to_string(),
        })
        .ok);

    // Load into a brand-new SceneStore and stretch wheelbase by +300 mm -> 4.1 m
    let mut loaded = SceneStore::new();
    assert!(loaded
        .apply(Request::LoadScene {
            path: scene_path.to_str().unwrap().to_string(),
        })
        .ok);
    let r_set = send_raw_wire(&mut loaded, r#"{"op":"set_param","name":"wheelbase","value":4.1}"#);
    assert!(r_set.ok, "set_param after load_scene failed: {:?}", r_set.message);

    let (bmin1, bmax1) = loaded.state.meshes["chassis"].data.bounds();
    assert!(
        ((bmax1[2] - bmin1[2]) as f64 - 5.3).abs() < 1e-4,
        "chassis length did not cascade after load_scene: {:?}",
        (bmin1, bmax1)
    );
    assert!(
        (loaded.state.nodes["rear_axle"].translation[2] - (-2.05)).abs() < 1e-6,
        "rear_axle translation did not cascade after load_scene"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn bounded_undo_1000_edits_keeps_rss_flat() {
    let mut store = SceneStore::new();
    store.record_op_log = false; // default daemon mode when --save-op-log is absent
    assert!(store
        .apply(Request::CreateMaterial {
            id: "mat".into(),
            base_color: [0.5, 0.5, 0.5, 1.0],
            metallic: 0.2,
            roughness: 0.5,
            emissive: [0.0; 3],
            alpha_mode: Default::default(),
            clearcoat: None,
            double_sided: false,
            texture_id: None,
        })
        .ok);
    assert!(store
        .apply(Request::CreateMesh {
            id: "m0".into(),
            closed: true,
            recipe: GeomOp::Box {
                w: 0.2.into(),
                h: 0.2.into(),
                d: 0.2.into(),
                segs: [2, 2, 2],
            },
            material_id: Some("mat".into()),
        })
        .ok);
    for i in 0..200 {
        assert!(store
            .apply(Request::CreateNode {
                id: format!("n_{i}"),
                parent: None,
                pivot: [0.0.into(), 0.0.into(), 0.0.into()],
                translation: [ScalarInput::Number((i as f64) * 0.3), 0.0.into(), 0.0.into()],
                rotation: None,
                scale: [1.0, 1.0, 1.0],
                mesh_id: Some("m0".into()),
                material_override: None,
            })
            .ok);
    }

    // Warm up 50 edits before taking baseline RSS
    for k in 0..50 {
        assert!(store
            .apply(Request::TransformNode {
                id: format!("n_{}", k % 200),
                mode: TransformMode::Delta,
                translation: Some([0.001.into(), 0.0.into(), 0.0.into()]),
                rotation: None,
                scale: None,
                pivot: None,
            })
            .ok);
    }

    let rss_start = current_rss_bytes();
    for k in 0..1000 {
        let resp = store.apply(Request::TransformNode {
            id: format!("n_{}", k % 200),
            mode: TransformMode::Delta,
            translation: Some([0.001.into(), 0.0.into(), 0.0.into()]),
            rotation: None,
            scale: None,
            pivot: None,
        });
        assert!(resp.ok);
    }
    let rss_end = current_rss_bytes();
    let rss_growth_mb = (rss_end.saturating_sub(rss_start)) as f64 / (1024.0 * 1024.0);

    assert!(store.undo_ring.len() <= 128, "undo ring exceeded max_undo=128");
    assert!(store.op_log().is_empty(), "op_log must stay empty when record_op_log=false");
    assert!(
        rss_growth_mb < 16.0,
        "1000 edits on 200-node scene grew RSS by {rss_growth_mb:.2} MB (expected flat < 16 MB)"
    );

    // Undo exactly 128 steps succeeds; 129th fails with NothingToUndo
    for _ in 0..128 {
        assert!(store.apply(Request::Undo).ok);
    }
    let r_empty = store.apply(Request::Undo);
    assert!(!r_empty.ok);
    assert_eq!(r_empty.code, Some(ErrorCode::NothingToUndo));
}

#[test]
fn two_client_tcp_concurrent_disjoint_succeeds_and_conflicting_base_rev_rolls_back() {
    let mut store = SceneStore::new();
    assert!(store
        .apply(Request::CreateMesh {
            id: "box_m".into(),
            closed: true,
            recipe: GeomOp::Box {
                w: 0.2.into(),
                h: 0.2.into(),
                d: 0.2.into(),
                segs: [1, 1, 1],
            },
            material_id: None,
        })
        .ok);
    for (id, x) in [("node_a", -1.0), ("node_b", 1.0), ("target_node", 0.0)] {
        assert!(store
            .apply(Request::CreateNode {
                id: id.into(),
                parent: None,
                pivot: [0.0.into(), 0.0.into(), 0.0.into()],
                translation: [ScalarInput::Number(x), 0.0.into(), 0.0.into()],
                rotation: None,
                scale: [1.0, 1.0, 1.0],
                mesh_id: Some("box_m".into()),
                material_override: None,
            })
            .ok);
    }
    let base_rev_disjoint = store.state.rev;

    struct SendStore(SceneStore);
    unsafe impl Send for SendStore {}

    let shared = Arc::new(Mutex::new(SendStore(store)));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    // Serve 2 concurrent client connections + 1 conflict-check connection
    let shared_srv = Arc::clone(&shared);
    let srv_handle = thread::spawn(move || {
        let mut client_handles = Vec::new();
        for _ in 0..3 {
            let (stream, _) = listener.accept().unwrap();
            let st = Arc::clone(&shared_srv);
            client_handles.push(thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut writer = BufWriter::new(stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        let resp = {
                            let mut guard = st.lock().unwrap();
                            send_raw_wire(&mut guard.0, trimmed)
                        };
                        writeln!(writer, "{}", serde_json::to_string(&resp).unwrap()).unwrap();
                        writer.flush().unwrap();
                    }
                    line.clear();
                }
            }));
        }
        for h in client_handles {
            h.join().unwrap();
        }
    });

    let send_tcp = |addr: std::net::SocketAddr, lines: Vec<String>| -> Vec<Response> {
        let stream = std::net::TcpStream::connect(addr).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = BufWriter::new(stream);
        let mut out = Vec::new();
        for l in lines {
            writeln!(writer, "{l}").unwrap();
            writer.flush().unwrap();
            let mut resp_line = String::new();
            reader.read_line(&mut resp_line).unwrap();
            out.push(serde_json::from_str(&resp_line).unwrap());
        }
        out
    };

    // 1. Two concurrent TCP clients editing disjoint nodes at the SAME base_rev -> BOTH succeed
    let c1 = thread::spawn(move || {
        send_tcp(
            addr,
            vec![json!({
                "op": "transform_node",
                "id": "node_a",
                "mode": "delta",
                "translation": [0.0, 0.5, 0.0],
                "base_rev": base_rev_disjoint
            })
            .to_string()],
        )
    });
    let c2 = thread::spawn(move || {
        send_tcp(
            addr,
            vec![json!({
                "op": "transform_node",
                "id": "node_b",
                "mode": "delta",
                "translation": [0.0, 0.8, 0.0],
                "base_rev": base_rev_disjoint
            })
            .to_string()],
        )
    });

    let r1 = c1.join().unwrap();
    let r2 = c2.join().unwrap();
    assert!(r1[0].ok, "disjoint client 1 failed: {:?}", r1[0].message);
    assert!(r2[0].ok, "disjoint client 2 failed: {:?}", r2[0].message);

    // 2. Conflicting read-set / write-set base_rev -> StaleRevision + rolled_back=true
    let conflict_base = shared.lock().unwrap().0.state.rev;
    let node_a_y_before = shared.lock().unwrap().0.state.nodes["node_a"].translation[1];

    let r_seq = send_tcp(
        addr,
        vec![
            // Client A modifies target_node at conflict_base -> succeeds (target_node rev becomes conflict_base+1)
            json!({
                "op": "transform_node",
                "id": "target_node",
                "mode": "delta",
                "translation": [0.0, 1.0, 0.0],
                "base_rev": conflict_base
            })
            .to_string(),
            // Client B attempts snap_contact reading target_node at stale conflict_base -> MUST fail with StaleRevision
            json!({
                "op": "snap_contact",
                "node_id": "node_a",
                "target": "target_node",
                "my_anchor": "min_y",
                "target_anchor": "max_y",
                "base_rev": conflict_base
            })
            .to_string(),
            // Also verify strict expected_rev fails closed
            json!({
                "op": "transform_node",
                "id": "node_b",
                "mode": "delta",
                "translation": [0.0, 0.1, 0.0],
                "expected_rev": conflict_base
            })
            .to_string(),
        ],
    );
    assert!(r_seq[0].ok);
    assert!(!r_seq[1].ok);
    assert_eq!(r_seq[1].code, Some(ErrorCode::StaleRevision));
    assert_eq!(r_seq[1].rolled_back, Some(true));
    assert!(!r_seq[2].ok);
    assert_eq!(r_seq[2].code, Some(ErrorCode::StaleRevision));

    let node_a_y_after = shared.lock().unwrap().0.state.nodes["node_a"].translation[1];
    assert!(
        (node_a_y_after - node_a_y_before).abs() < 1e-12,
        "stale snap_contact mutated node_a!"
    );

    srv_handle.join().unwrap();
}

#[test]
fn wal_torn_frame_truncation_recovers_exact_committed_state() {
    let tmp = std::env::temp_dir().join(format!("reze_wal_recover_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let wal_path = tmp.join("session.wal");

    let ops = [
        r#"{"op":"create_material","id":"steel","base_color":[0.7,0.7,0.75,1.0],"metallic":0.9,"roughness":0.25}"#,
        r#"{"op":"create_mesh","id":"m1","closed":true,"material_id":"steel","recipe":{"op":"box","w":0.5,"h":0.5,"d":0.5}}"#,
        r#"{"op":"create_node","id":"n1","mesh_id":"m1","translation":[0.0,0.25,0.0]}"#,
        r#"{"op":"transform_node","id":"n1","mode":"delta","translation":[0.1,0.0,0.0]}"#,
    ];

    let mut store = SceneStore::new();
    {
        let (mut wal, frames) = WalWriter::open_and_recover(&wal_path).unwrap();
        assert!(frames.is_empty());
        for op in ops {
            let parsed = parse_wire_request(op).unwrap();
            let resp = store.apply_wire(parsed);
            assert!(resp.ok);
            wal.append_frame(op).unwrap();
        }
    }
    let expected_glb_sha = sha256_hex(&export_glb_bytes(&store.state.as_export_view(), true).unwrap());
    let valid_wal_len = std::fs::metadata(&wal_path).unwrap().len();

    // Simulate crash mid-frame write by appending partial torn frame tail
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&wal_path).unwrap();
        f.write_all(b"RZW1\x40\x00\x00\x00\xde\xad\xbe\xef{\"op\":\"create_node\",\"id\":\"torn")
            .unwrap();
        f.flush().unwrap();
    }
    assert!(std::fs::metadata(&wal_path).unwrap().len() > valid_wal_len);

    // Recover WAL into fresh SceneStore
    let (mut recovered_wal, recovered_frames) = WalWriter::open_and_recover(&wal_path).unwrap();
    assert!(recovered_wal.truncated_tail_bytes > 0);
    assert_eq!(recovered_frames.len(), ops.len());
    assert_eq!(std::fs::metadata(&wal_path).unwrap().len(), valid_wal_len);

    let mut recovered_store = SceneStore::new();
    for f in &recovered_frames {
        let parsed = parse_wire_request(f).unwrap();
        let resp = recovered_store.apply_wire(parsed);
        assert!(resp.ok);
    }
    let recovered_glb_sha =
        sha256_hex(&export_glb_bytes(&recovered_store.state.as_export_view(), true).unwrap());
    assert_eq!(expected_glb_sha, recovered_glb_sha);

    // Verify new valid frame can still append cleanly after truncation
    let extra_op = r#"{"op":"transform_node","id":"n1","mode":"delta","translation":[0.0,0.2,0.0]}"#;
    recovered_wal.append_frame(extra_op).unwrap();
    drop(recovered_wal);
    let (_, frames2) = WalWriter::open_and_recover(&wal_path).unwrap();
    assert_eq!(frames2.len(), ops.len() + 1);

    let _ = std::fs::remove_dir_all(&tmp);
}
