use reze_protocol::Request;
use reze_scene::SceneStore;
use reze_types::ErrorCode;
use serde_json::json;
use std::fs;
use std::path::PathBuf;

fn temp_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("usd_guard_{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn populated_store() -> SceneStore {
    let mut store = SceneStore::new();
    for op in [
        json!({"op": "create_material", "id": "m", "base_color": [0.8, 0.2, 0.1, 1.0]}),
        json!({"op": "create_mesh", "id": "box_m", "material_id": "m", "recipe": {"op": "box", "w": 1.0, "h": 1.0, "d": 1.0}}),
        json!({"op": "create_node", "id": "root", "mesh_id": "box_m"}),
    ] {
        let req: Request = serde_json::from_value(op).unwrap();
        let r = store.apply(req);
        assert!(r.ok, "setup op failed: {:?}", r.message);
    }
    store
}

#[test]
fn export_glb_refuses_usd_paths_case_insensitively_without_touching_disk() {
    let dir = temp_dir("direct");
    let mut store = populated_store();
    let sentinel = b"#usda 1.0\n(\n    defaultPrim = \"Sentinel\"\n)\n";

    for ext in ["usda", "USDA", "UsDa", "usd", "USD", "usdc", "USDC", "usdz", "USDZ"] {
        let existing = dir.join(format!("sentinel.{ext}"));
        fs::write(&existing, sentinel).unwrap();

        let resp = store.apply(Request::ExportGlb {
            path: existing.to_string_lossy().into_owned(),
            deterministic: true,
            texture_format: Default::default(),
        });
        assert!(!resp.ok, "export_glb must refuse .{ext}");
        assert_eq!(resp.code, Some(ErrorCode::InvalidParameter));
        assert_eq!(
            fs::read(&existing).unwrap(),
            sentinel,
            "existing .{ext} file must remain byte-for-byte untouched"
        );

        let missing = dir.join(format!("missing.{ext}"));
        let resp_missing = store.apply(Request::ExportGlb {
            path: missing.to_string_lossy().into_owned(),
            deterministic: true,
            texture_format: Default::default(),
        });
        assert!(!resp_missing.ok, "export_glb must refuse missing .{ext}");
        assert!(!missing.exists(), "refused export_glb must not create .{ext}");
    }

    // Positive control: normal .glb still exports cleanly.
    let valid_glb = dir.join("ok.glb");
    let ok_resp = store.apply(Request::ExportGlb {
        path: valid_glb.to_string_lossy().into_owned(),
        deterministic: true,
        texture_format: Default::default(),
    });
    assert!(ok_resp.ok, "valid .glb export failed: {:?}", ok_resp.message);
    assert_eq!(&fs::read(&valid_glb).unwrap()[0..4], b"glTF");
}

#[test]
fn replay_log_refuses_legacy_export_glb_to_usda_leaving_sentinel_untouched() {
    let dir = temp_dir("replay");
    let sentinel_bytes = b"#usda 1.0\n(\n    defaultPrim = \"KeepMe\"\n)\ndef Xform \"KeepMe\" {}\n";

    for fname in ["sentinel.usda", "sentinel.USDA", "sentinel.usd", "sentinel.usdc"] {
        let sentinel_path = dir.join(fname);
        fs::write(&sentinel_path, sentinel_bytes).unwrap();

        let log_path = dir.join(format!("{fname}.jsonl"));
        let log_text = [
            json!({"op": "create_material", "id": "m"}).to_string(),
            json!({"op": "create_mesh", "id": "b", "material_id": "m", "recipe": {"op": "box", "w": 1.0, "h": 1.0, "d": 1.0}}).to_string(),
            json!({"op": "create_node", "id": "n", "mesh_id": "b"}).to_string(),
            json!({"op": "export_glb", "path": sentinel_path.to_string_lossy()}).to_string(),
        ]
        .join("\n")
            + "\n";
        fs::write(&log_path, log_text).unwrap();

        let mut store = SceneStore::new();
        let resp = store.apply(Request::ReplayLog {
            path: log_path.to_string_lossy().into_owned(),
        });
        assert!(!resp.ok, "replay_log must refuse legacy export_glb targeting {fname}");
        assert_eq!(resp.code, Some(ErrorCode::InvalidParameter));
        assert_eq!(resp.op_index, Some(3), "failure must occur specifically on line 4 (export_glb)");
        assert_eq!(
            fs::read(&sentinel_path).unwrap(),
            sentinel_bytes,
            "{fname} must remain byte-for-byte untouched after refused replay"
        );
    }

    // Positive control: identical 4-line script targeting .glb succeeds.
    let ok_glb = dir.join("replay_ok.glb");
    let ok_log = dir.join("replay_ok.jsonl");
    let ok_text = [
        json!({"op": "create_material", "id": "m"}).to_string(),
        json!({"op": "create_mesh", "id": "b", "material_id": "m", "recipe": {"op": "box", "w": 1.0, "h": 1.0, "d": 1.0}}).to_string(),
        json!({"op": "create_node", "id": "n", "mesh_id": "b"}).to_string(),
        json!({"op": "export_glb", "path": ok_glb.to_string_lossy()}).to_string(),
    ]
    .join("\n")
        + "\n";
    fs::write(&ok_log, ok_text).unwrap();
    let mut store = SceneStore::new();
    let ok_resp = store.apply(Request::ReplayLog {
        path: ok_log.to_string_lossy().into_owned(),
    });
    assert!(ok_resp.ok, "positive replay control failed: {:?}", ok_resp.message);
    assert_eq!(&fs::read(&ok_glb).unwrap()[0..4], b"glTF");
}
