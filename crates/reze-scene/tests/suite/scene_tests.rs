use reze_export::export_glb_bytes;
use reze_ops::{GeomOp, OriginMode};
use reze_protocol::{
    AnchorKind, AttachSpec, InspectMode, Request, RotationInput, TransformMode,
};
use reze_scene::SceneStore;
use reze_types::scene::{ClipInterpolation, ClipKeyframe, ClipPath, ClipTrack};
use reze_types::units::parse_length;
use reze_types::{ErrorCode, ScalarInput};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn seed_demo_store() -> SceneStore {
    let mut store = SceneStore::new();
    assert!(store
        .apply(Request::CreateMaterial {
            id: "steel".into(),
            base_color: [0.7, 0.72, 0.75, 1.0],
            metallic: 0.85,
            roughness: 0.3,
            emissive: [0.0; 3],
            alpha_mode: Default::default(),
            clearcoat: None,
            double_sided: false,
            texture_id: None,
        })
        .ok);
    assert!(store
        .apply(Request::CreateMesh {
            id: "bolt_mesh".into(),
            closed: true,
            recipe: GeomOp::Cylinder {
                r: ScalarInput::Number(0.01),
                h: ScalarInput::Number(0.03),
                segs: 12,
            },
            material_id: Some("steel".into()),
        })
        .ok);
    assert!(store
        .apply(Request::CreateMesh {
            id: "mount_mesh".into(),
            closed: true,
            recipe: GeomOp::Box {
                w: ScalarInput::Number(0.2),
                h: ScalarInput::Number(0.1),
                d: ScalarInput::Number(0.2),
                segs: [1, 1, 1],
            },
            material_id: Some("steel".into()),
        })
        .ok);
    assert!(store
        .apply(Request::CreateNode {
            id: "mount".into(),
            parent: None,
            pivot: [0.0.into(), 0.0.into(), 0.0.into()],
            translation: [0.0.into(), 1.0.into(), 0.0.into()],
            rotation: None,
            scale: [1.0, 1.0, 1.0],
            mesh_id: Some("mount_mesh".into()),
            material_override: None,
        })
        .ok);
    for i in 0..6 {
        assert!(store
            .apply(Request::CreateNode {
                id: format!("lug_bolt_{i}"),
                parent: Some("mount".into()),
                pivot: [0.0.into(), 0.0.into(), 0.0.into()],
                translation: [ScalarInput::Number((i as f64) * 0.05), 0.0.into(), 0.0.into()],
                rotation: None,
                scale: [1.0, 1.0, 1.0],
                mesh_id: Some("bolt_mesh".into()),
                material_override: None,
            })
            .ok);
    }
    store
}

fn glb_sha(store: &SceneStore) -> String {
    let view = store.state.as_export_view();
    let bytes = export_glb_bytes(&view, true).expect("export_glb_bytes");
    let digest = Sha256::digest(&bytes);
    let mut s = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

#[test]
fn test_default_segs_radial_via_json() {
    let recipe: GeomOp = serde_json::from_str(r#"{"op":"cylinder","r":1,"h":1}"#).unwrap();
    let mut store = SceneStore::new();
    let resp = store.apply(Request::CreateMesh {
        id: "cyl".into(),
        closed: true,
        recipe,
        material_id: None,
    });
    assert!(resp.ok);
    let tris = store.state.meshes.get("cyl").unwrap().data.indices.len();
    assert_eq!(tris, 96);
}

#[test]
fn test_parse_length_units() {
    let in_m = parse_length("10 in").unwrap();
    assert!((in_m - 0.254).abs() < 1e-12, "got {in_m}");
    let ft_m = parse_length("1 ft").unwrap();
    assert!((ft_m - 0.3048).abs() < 1e-12, "got {ft_m}");
}

#[test]
fn test_atomic_batch_rollback_glb_sha_match() {
    let mut store = seed_demo_store();
    let pre_rev = store.state.rev;
    let pre_sha = glb_sha(&store);

    let batch = Request::Batch {
        ops: vec![
            Request::TransformNode {
                id: "mount".into(),
                mode: TransformMode::Delta,
                translation: Some([0.1524.into(), 0.0.into(), 0.0.into()]),
                rotation: None,
                scale: None,
                pivot: None,
            },
            Request::TransformNode {
                id: "lug_bolt_0".into(),
                mode: TransformMode::Delta,
                translation: Some([0.05.into(), 0.0.into(), 0.0.into()]),
                rotation: None,
                scale: None,
                pivot: None,
            },
            // Op #3 (index 2) intentionally invalid
            Request::DeleteNode {
                id: "missing_node_xyz".into(),
            },
            Request::TransformNode {
                id: "lug_bolt_1".into(),
                mode: TransformMode::Delta,
                translation: Some([0.05.into(), 0.0.into(), 0.0.into()]),
                rotation: None,
                scale: None,
                pivot: None,
            },
        ],
    };
    let resp = store.apply(batch);
    assert!(!resp.ok);
    assert_eq!(resp.rolled_back, Some(true));
    assert_eq!(resp.op_index, Some(2));
    assert_eq!(store.state.rev, pre_rev);
    assert_eq!(glb_sha(&store), pre_sha);
}

#[test]
fn test_nested_begin_batch_rejected() {
    let mut store = seed_demo_store();
    assert!(store.apply(Request::BeginBatch).ok);
    assert!(store
        .apply(Request::TransformNode {
            id: "mount".into(),
            mode: TransformMode::Delta,
            translation: Some([0.1.into(), 0.0.into(), 0.0.into()]),
            rotation: None,
            scale: None,
            pivot: None,
        })
        .ok);

    let nested = store.apply(Request::BeginBatch);
    assert!(!nested.ok);
    assert_eq!(nested.code, Some(ErrorCode::BatchNesting));
    assert!(store.in_batch(), "outer batch must remain intact");
    assert!(store.apply(Request::Commit).ok);
}

#[test]
fn test_undo_redo_glb_sha_equality() {
    let mut store = seed_demo_store();
    let rev0 = store.state.rev;
    let sha0 = glb_sha(&store);

    assert!(store
        .apply(Request::TransformNode {
            id: "mount".into(),
            mode: TransformMode::Delta,
            translation: Some(["152.4 mm".into(), 0.0.into(), 0.0.into()]),
            rotation: None,
            scale: None,
            pivot: None,
        })
        .ok);
    let rev1 = store.state.rev;
    let sha1 = glb_sha(&store);
    assert_ne!(sha0, sha1);

    assert!(rev1 > rev0);
    assert!(store.apply(Request::Undo).ok);
    let undo_rev = store.state.rev;
    assert!(undo_rev > rev1);
    assert_eq!(glb_sha(&store), sha0);

    assert!(store.apply(Request::Redo).ok);
    assert!(store.state.rev > undo_rev);
    assert_eq!(glb_sha(&store), sha1);
}

#[test]
fn test_save_load_replay_determinism() {
    let mut store = seed_demo_store();
    assert!(store
        .apply(Request::TransformNode {
            id: "mount".into(),
            mode: TransformMode::Delta,
            translation: Some(["152.4 mm".into(), 0.0.into(), 0.0.into()]),
            rotation: None,
            scale: None,
            pivot: None,
        })
        .ok);
    let expected_sha = glb_sha(&store);

    let tmp = std::env::temp_dir().join(format!("reze_scene_test_{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let scene_path = tmp.join("scene.json");
    let log_path = tmp.join("op_log.jsonl");

    assert!(store
        .apply(Request::SaveScene {
            path: scene_path.to_str().unwrap().into()
        })
        .ok);
    fs::write(&log_path, store.op_log().join("\n") + "\n").unwrap();

    let mut loaded = SceneStore::new();
    assert!(loaded
        .apply(Request::LoadScene {
            path: scene_path.to_str().unwrap().into()
        })
        .ok);
    assert_eq!(glb_sha(&loaded), expected_sha);

    let mut replayed = SceneStore::new();
    assert!(replayed
        .apply(Request::ReplayLog {
            path: log_path.to_str().unwrap().into()
        })
        .ok);
    assert_eq!(glb_sha(&replayed), expected_sha);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn test_shared_mesh_dirty_tracking_and_dag_rejection() {
    let mut store = seed_demo_store();
    let resp = store.apply(Request::EditMesh {
        id: "bolt_mesh".into(),
        recipe: GeomOp::Cylinder {
            r: ScalarInput::Number(0.012),
            h: ScalarInput::Number(0.035),
            segs: 16,
        },
        closed: None,
    });
    assert!(resp.ok);
    assert_eq!(resp.changed_meshes, vec!["bolt_mesh".to_string()]);
    for i in 0..6 {
        assert!(resp.changed_nodes.contains(&format!("lug_bolt_{i}")));
    }
    assert!(!resp.changed_nodes.contains(&"mount".to_string()));

    // Reparenting mount under its own child lug_bolt_0 creates a cycle -> rejected
    let cyc = store.apply(Request::ReparentNode {
        id: "mount".into(),
        parent: Some("lug_bolt_0".into()),
    });
    assert!(!cyc.ok);
    assert_eq!(cyc.code, Some(ErrorCode::CycleDetected));
}

#[test]
fn test_origin_modes_base_top_center() {
    let mut store = SceneStore::new();
    for (id, origin) in [
        ("m_base", OriginMode::Base),
        ("m_top", OriginMode::Top),
        ("m_center", OriginMode::Center),
    ] {
        assert!(store
            .apply(Request::CreateMesh {
                id: id.into(),
                closed: true,
                recipe: GeomOp::BoxPro {
                    w: 0.2.into(),
                    h: 0.4.into(),
                    d: 0.2.into(),
                    segs: [1, 1, 1],
                    corner_radii: None,
                    rim_bevel: None,
                    origin,
                },
                material_id: None,
            })
            .ok);
    }

    let (b_mn, b_mx) = store.state.meshes["m_base"].data.bounds();
    assert!((b_mn[1] - 0.0).abs() < 1e-5 && (b_mx[1] - 0.4).abs() < 1e-5);

    let (t_mn, t_mx) = store.state.meshes["m_top"].data.bounds();
    assert!((t_mn[1] + 0.4).abs() < 1e-5 && (t_mx[1] - 0.0).abs() < 1e-5);

    let (c_mn, c_mx) = store.state.meshes["m_center"].data.bounds();
    assert!((c_mn[1] + 0.2).abs() < 1e-5 && (c_mx[1] - 0.2).abs() < 1e-5);
}

#[test]
fn test_attach_relative_node_placement() {
    let mut store = SceneStore::new();
    assert!(store
        .apply(Request::CreateMesh {
            id: "blk".into(),
            closed: true,
            recipe: GeomOp::BoxPro {
                w: 0.2.into(),
                h: 0.4.into(),
                d: 0.2.into(),
                segs: [1, 1, 1],
                corner_radii: None,
                rim_bevel: None,
                origin: OriginMode::Base,
            },
            material_id: None,
        })
        .ok);
    assert!(store
        .apply(Request::CreateNode {
            id: "base_node".into(),
            parent: None,
            pivot: [0.0.into(), 0.0.into(), 0.0.into()],
            translation: [0.0.into(), 0.0.into(), 0.0.into()],
            rotation: None,
            scale: [1.0, 1.0, 1.0],
            mesh_id: Some("blk".into()),
            material_override: None,
        })
        .ok);
    let r = store.apply(Request::CreateNodeEx {
        id: "cap_node".into(),
        parent: None,
        pivot: [0.0.into(), 0.0.into(), 0.0.into()],
        translation: [0.0.into(), 0.0.into(), 0.0.into()],
        rotation: None,
        scale: [1.0, 1.0, 1.0],
        mesh_id: Some("blk".into()),
        material_override: None,
        attach: Some(AttachSpec {
            to: "base_node".into(),
            my_anchor: AnchorKind::MinY,
            target_anchor: AnchorKind::MaxY,
            offset: [0.0.into(), ScalarInput::Text("5 mm".into()), 0.0.into()],
        }),
    });
    assert!(r.ok, "attach failed: {:?}", r.message);
    let cap_y = store.state.nodes["cap_node"].translation[1];
    assert!((cap_y - 0.405).abs() < 1e-5, "expected cap min_y 0.405, got {cap_y}");
}

#[test]
fn test_axis_angle_rotation_and_clip_path() {
    let mut store = seed_demo_store();
    let r_node = store.apply(Request::TransformNode {
        id: "mount".into(),
        mode: TransformMode::Set,
        translation: None,
        rotation: Some(RotationInput::AxisAngle {
            axis: [0.0, 1.0, 0.0],
            angle: ScalarInput::Text("90 deg".into()),
        }),
        scale: None,
        pivot: None,
    });
    assert!(r_node.ok);
    let q = store.state.nodes["mount"].rotation;
    let half = std::f64::consts::FRAC_PI_4;
    assert!((q[1] - half.sin()).abs() < 1e-6 && (q[3] - half.cos()).abs() < 1e-6);

    // ClipPath::AxisAngle via JSON wire format
    let clip_req: Request = serde_json::from_str(
        r#"{
            "op": "create_clip",
            "id": "aa_clip",
            "duration_s": 1.0,
            "tracks": [{
                "node_id": "mount",
                "path": "axis_angle",
                "interpolation": "LINEAR",
                "keyframes": [
                    {"time_s": 0.0, "axis": [1.0, 0.0, 0.0], "angle": "0 deg"},
                    {"time_s": 1.0, "axis": [1.0, 0.0, 0.0], "angle": "45 deg"}
                ]
            }]
        }"#,
    )
    .unwrap();
    let r_clip = store.apply(clip_req);
    assert!(r_clip.ok, "axis_angle clip failed: {:?}", r_clip.message);
    let view = store.state.as_export_view();
    let glb = export_glb_bytes(&view, true).unwrap();
    assert!(!glb.is_empty());

    // Keep unused ClipInterpolation/ClipKeyframe/ClipPath/ClipTrack imports active
    let _direct = ClipTrack {
        node_id: "mount".into(),
        path: ClipPath::AxisAngle,
        interpolation: ClipInterpolation::Linear,
        keyframes: vec![ClipKeyframe {
            time_s: 0.0,
            value: vec![1.0, 0.0, 0.0, 0.0],
        }],
    };
}

#[test]
fn test_validate_only_dry_run() {
    let mut store = seed_demo_store();
    let rev_before = store.state.rev;
    let sha_before = glb_sha(&store);
    let mesh_count_before = store.state.meshes.len();

    let r_mesh = store.apply(Request::CreateMeshEx {
        id: "dry_box".into(),
        closed: true,
        recipe: GeomOp::Box {
            w: 0.3.into(),
            h: 0.3.into(),
            d: 0.3.into(),
            segs: [1, 1, 1],
        },
        material_id: Some("steel".into()),
        validate_only: true,
    });
    assert!(r_mesh.ok);
    assert_eq!(r_mesh.data.as_ref().unwrap()["validate_only"], true);
    assert_eq!(r_mesh.data.as_ref().unwrap()["valid"], true);
    assert_eq!(store.state.rev, rev_before);
    assert_eq!(store.state.meshes.len(), mesh_count_before);
    assert_eq!(glb_sha(&store), sha_before);

    let r_batch = store.apply(Request::BatchEx {
        ops: vec![
            Request::TransformNode {
                id: "mount".into(),
                mode: TransformMode::Delta,
                translation: Some([0.5.into(), 0.0.into(), 0.0.into()]),
                rotation: None,
                scale: None,
                pivot: None,
            },
            Request::CreateNode {
                id: "dry_node".into(),
                parent: Some("mount".into()),
                pivot: [0.0.into(), 0.0.into(), 0.0.into()],
                translation: [0.0.into(), 0.0.into(), 0.0.into()],
                rotation: None,
                scale: [1.0, 1.0, 1.0],
                mesh_id: Some("mount_mesh".into()),
                material_override: None,
            },
        ],
        validate_only: true,
    });
    assert!(r_batch.ok);
    assert_eq!(r_batch.data.as_ref().unwrap()["validate_only"], true);
    assert_eq!(store.state.rev, rev_before);
    assert!(!store.state.nodes.contains_key("dry_node"));
    assert_eq!(glb_sha(&store), sha_before);
}

#[test]
fn test_inspect_summary_fields() {
    let mut store = seed_demo_store();
    let resp = store.apply(Request::InspectEx {
        target: None,
        mode: InspectMode::Summary,
    });
    assert!(resp.ok);
    let data = resp.data.unwrap();
    assert_eq!(data["kind"], "scene_summary");
    assert!(data["min_gap_mm"].as_f64().is_some());
    let nodes = data["nodes"].as_array().unwrap();
    assert!(!nodes.is_empty());
    for n in nodes {
        assert!(n["world_aabb"].is_array());
        assert!(n["signed_volume"].as_f64().unwrap() > 0.0);
        assert_eq!(n["open_edges"], 0);
    }
}

fn build_cdylib_variant(proto_root: &PathBuf, tmp_target: &PathBuf, feature: Option<&str>) -> PathBuf {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(proto_root)
        .arg("build")
        .arg("-p")
        .arg("reze-kernel-cdylib")
        .arg("--offline")
        .arg("--target-dir")
        .arg(tmp_target);
    if let Some(f) = feature {
        cmd.arg("--features").arg(f);
    }
    let out = cmd.output().expect("spawn cargo for kernel cdylib");
    assert!(
        out.status.success(),
        "cargo build reze-kernel-cdylib ({feature:?}) failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    tmp_target.join("debug").join(format!("{}reze_kernel_cdylib{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX))
}

#[test]
fn test_reload_kernel_and_stale_abi_rejection() {
    let proto_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let tmp_base = std::env::temp_dir().join(format!("reze_abi_test_{}", std::process::id()));
    fs::create_dir_all(&tmp_base).unwrap();

    // Build valid + 3 stale-ABI cdylibs in a single shared temp target_dir (1 cold + 3 incremental feature flips)
    let shared_target = tmp_base.join("shared_target");
    let valid_dll = build_cdylib_variant(&proto_root, &shared_target, None);

    // Two hosts in one process own independent shadows: a failed candidate
    // and dropping a sibling must not remove the first host's active module.
    {
        use reze_scene::win32_loader::KernelHost;
        let mut first = KernelHost::new().unwrap();
        let mut second = KernelHost::new().unwrap();
        let active_first = first.reload(&valid_dll).unwrap();
        let active_second = second.reload(&valid_dll).unwrap();
        assert_ne!(active_first.loaded_path, active_second.loaded_path);
        let malformed = tmp_base.join("malformed_kernel");
        fs::write(&malformed, b"not a dynamic library").unwrap();
        assert!(second.reload(&malformed).is_err());
        assert!(active_first.loaded_path.exists());
        assert!(active_second.loaded_path.exists());
        assert_eq!((second.vtable().unwrap().kernel_param_tag)(), active_second.param_tag);
        drop(second);
        assert!(!active_second.loaded_path.exists());
        assert!(active_first.loaded_path.exists());
        assert_eq!((first.vtable().unwrap().kernel_param_tag)(), active_first.param_tag);
        let next = first.reload(&valid_dll).unwrap();
        assert_eq!(next.generation, 2);
    }

    let mut store = seed_demo_store();
    let r_load = store.apply(Request::ReloadKernel {
        cdylib_path: valid_dll.to_str().unwrap().into(),
    });
    assert!(r_load.ok, "valid reload failed: {:?}", r_load.message);
    assert_eq!(r_load.data.as_ref().unwrap()["abi_version"], 1);

    // Apply live sculpt step to mount_mesh and confirm mesh updates cleanly
    let pre_pos = store.state.meshes["mount_mesh"].data.positions.clone();
    let r_sculpt = store.apply(Request::ApplyKernelSculpt {
        mesh_id: "mount_mesh".into(),
    });
    assert!(r_sculpt.ok, "apply_kernel_sculpt failed: {:?}", r_sculpt.message);
    assert_ne!(store.state.meshes["mount_mesh"].data.positions, pre_pos);
    let rev_after_valid = store.state.rev;
    let sha_after_valid = glb_sha(&store);

    // All three stale-ABI variants must fail closed with ErrorCode::AbiMismatch without altering kernel or scene
    for feat in ["stale-abi-version", "stale-abi-size", "stale-abi-magic"] {
        let stale_dll = build_cdylib_variant(&proto_root, &shared_target, Some(feat));
        let r_bad = store.apply(Request::ReloadKernel {
            cdylib_path: stale_dll.to_str().unwrap().into(),
        });
        assert!(!r_bad.ok, "stale kernel {feat} should be rejected");
        assert_eq!(r_bad.code, Some(ErrorCode::AbiMismatch), "for {feat}: {:?}", r_bad.message);
        assert_eq!(store.state.rev, rev_after_valid);
        assert_eq!(glb_sha(&store), sha_after_valid);
    }

    // Previous valid kernel remains active and callable
    let r_sculpt2 = store.apply(Request::ApplyKernelSculpt {
        mesh_id: "mount_mesh".into(),
    });
    assert!(r_sculpt2.ok);

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn test_100_undo_redo_op_log_and_sha_stability() {
    let mut store = seed_demo_store();
    let base_log_len = store.op_log().len();
    let mut log_lens = vec![base_log_len];
    let mut shas = vec![glb_sha(&store)];

    for i in 1..=100 {
        let r = store.apply(Request::TransformNode {
            id: "mount".into(),
            mode: TransformMode::Delta,
            translation: Some([ScalarInput::Number(0.001 * (i as f64)), 0.0.into(), 0.0.into()]),
            rotation: None,
            scale: None,
            pivot: None,
        });
        assert!(r.ok, "step {i} failed: {:?}", r.message);
        assert_eq!(store.op_log().len(), base_log_len + i);
        log_lens.push(store.op_log().len());
        shas.push(glb_sha(&store));
    }

    for i in (0..100).rev() {
        let u = store.apply(Request::Undo);
        assert!(u.ok, "undo to {i} failed: {:?}", u.message);
        assert_eq!(store.op_log().len(), log_lens[i], "op_log len mismatch at undo {i}");
        assert_eq!(glb_sha(&store), shas[i], "GLB SHA mismatch at undo {i}");
    }

    for i in 1..=100 {
        let r = store.apply(Request::Redo);
        assert!(r.ok, "redo to {i} failed: {:?}", r.message);
        assert_eq!(store.op_log().len(), log_lens[i], "op_log len mismatch at redo {i}");
        assert_eq!(glb_sha(&store), shas[i], "GLB SHA mismatch at redo {i}");
    }
}

#[test]
fn test_load_scene_then_edits_replay_determinism() {
    let tmp = std::env::temp_dir().join(format!("reze_load_replay_test_{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let base_scene_path = tmp.join("base.scene.json");
    let log_path = tmp.join("post_load.oplog.jsonl");

    // 1. Save initial scene snapshot
    let mut seed = seed_demo_store();
    assert!(seed
        .apply(Request::SaveScene {
            path: base_scene_path.to_str().unwrap().into()
        })
        .ok);

    // 2. Fresh store: load_scene followed by varied edits
    let mut live = SceneStore::new();
    assert!(live
        .apply(Request::LoadScene {
            path: base_scene_path.to_str().unwrap().into()
        })
        .ok);
    assert!(live
        .apply(Request::TransformNode {
            id: "mount".into(),
            mode: TransformMode::Delta,
            translation: Some([ScalarInput::Text("25 mm".into()), 0.0.into(), 0.0.into()]),
            rotation: Some(RotationInput::AxisAngle {
                axis: [0.0, 1.0, 0.0],
                angle: ScalarInput::Text("15 deg".into()),
            }),
            scale: None,
            pivot: None,
        })
        .ok);
    assert!(live
        .apply(Request::EditMesh {
            id: "bolt_mesh".into(),
            recipe: GeomOp::Cylinder {
                r: ScalarInput::Number(0.015),
                h: ScalarInput::Number(0.04),
                segs: 16,
            },
            closed: None,
        })
        .ok);
    assert!(live
        .apply(Request::CreateNode {
            id: "extra_lug".into(),
            parent: Some("mount".into()),
            pivot: [0.0.into(), 0.0.into(), 0.0.into()],
            translation: [0.1.into(), 0.0.into(), 0.0.into()],
            rotation: None,
            scale: [1.0, 1.0, 1.0],
            mesh_id: Some("bolt_mesh".into()),
            material_override: None,
        })
        .ok);

    let live_sha = glb_sha(&live);
    fs::write(&log_path, live.op_log().join("\n") + "\n").unwrap();

    // 3. Replay op_log from a fresh store and confirm identical GLB SHA-256
    let mut replayed = SceneStore::new();
    let rr = replayed.apply(Request::ReplayLog {
        path: log_path.to_str().unwrap().into(),
    });
    assert!(rr.ok, "replay after load_scene failed: {:?}", rr.message);
    assert_eq!(glb_sha(&replayed), live_sha);

    let _ = fs::remove_dir_all(&tmp);
}
