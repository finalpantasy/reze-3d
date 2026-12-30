use reze_scene::SceneStore;

fn send(s: &mut SceneStore, raw: &str) -> reze_protocol::Response {
    match reze_protocol::parse_wire_request(raw) {
        Ok(request) => s.apply_wire(request),
        Err(_) => s.apply_raw_expr_json(serde_json::from_str(raw).unwrap(), None, None),
    }
}

fn ok(s: &mut SceneStore, raw: &str) {
    let r = send(s, raw);
    assert!(r.ok, "{raw} failed: {:?}", r.message);
}

#[test]
fn shape_keys_and_tracks_survive_json() {
    let mut s = SceneStore::new();
    ok(&mut s, r#"{"op":"create_mesh","id":"m","recipe":{"op":"box","w":1,"h":1,"d":1}}"#);
    ok(&mut s, r#"{"op":"create_node","id":"n","mesh_id":"m"}"#);
    ok(&mut s, r#"{"op":"rig","cmd":{"morph":{"name":"k","nodes":["n"],"x":"x+1","y":"y","z":"z"}}}"#);
    ok(&mut s, r#"{"op":"create_clip","id":"c","duration_s":1,"tracks":[]}"#);
    ok(&mut s, r#"{"op":"rig","cmd":{"clip":{"clip_id":"c","times":[0,1],"keys":[{"name":"k","values":[0,1]}],"ground_speed":1}}}"#);
    let before = s.state.to_snapshot();
    assert_eq!(before.shape_keys["m"][0].name, "k");
    assert_eq!(before.shape_tracks["c"].speed, Some(1.0));
    let raw = serde_json::to_vec(&before).unwrap();
    let state = reze_scene::SceneData::from_snapshot(serde_json::from_slice(&raw).unwrap()).unwrap();
    assert!(state.has_shape_keys());
    let after = state.to_snapshot();
    assert_eq!(before.shape_keys, after.shape_keys);
    assert_eq!(before.shape_tracks, after.shape_tracks);
}

const BOX: &str = r#"{"op":"box","w":1,"h":1,"d":1}"#;
const BALL: &str = r#"{"op":"sphere","r":1}"#;

/// A box `m` on node `n` with the shape key `k`, on a clip `c`.
fn keyed() -> SceneStore {
    let mut s = SceneStore::new();
    ok(&mut s, &format!(r#"{{"op":"create_mesh","id":"m","recipe":{BOX}}}"#));
    ok(&mut s, r#"{"op":"create_node","id":"n","mesh_id":"m"}"#);
    ok(&mut s, r#"{"op":"rig","cmd":{"morph":{"name":"k","nodes":["n"],"x":"x+1","y":"y","z":"z"}}}"#);
    ok(&mut s, r#"{"op":"create_clip","id":"c","duration_s":1,"tracks":[]}"#);
    ok(&mut s, r#"{"op":"rig","cmd":{"clip":{"clip_id":"c","times":[0,1],"keys":[{"name":"k","values":[0,1]}]}}}"#);
    s
}

fn reopens(s: &SceneStore) {
    let raw = serde_json::to_vec(&s.state.to_snapshot()).unwrap();
    let (state, notes) = reze_scene::SceneData::open_snapshot(serde_json::from_slice(&raw).unwrap()).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(state.to_snapshot().shape_keys, s.state.to_snapshot().shape_keys);
}

fn told(r: &reze_protocol::Response) -> bool {
    r.warnings.iter().any(|w| w.contains("'m'") && w.contains("shape key") && w.contains('k'))
}

fn animation(s: &SceneStore, id: &str) -> serde_json::Value {
    let base = reze_export::export_glb_bytes(&s.state.as_export_view(), true).unwrap();
    let bytes = s.state.finish_glb(base).unwrap();
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let root: serde_json::Value = serde_json::from_slice(&bytes[20..20 + len]).unwrap();
    root["animations"].as_array().unwrap().iter().find(|a| a["name"] == id).unwrap().clone()
}

#[test]
fn reusing_a_deleted_clip_id_cannot_revive_its_shape_keys_or_speed() {
    let mut s = keyed();
    ok(&mut s, r#"{"op":"rig","cmd":{"clip":{"clip_id":"c","times":[0,1],"keys":[{"name":"k","values":[0,1]}],"ground_speed":3}}}"#);
    ok(&mut s, r#"{"op":"delete_clip","id":"c"}"#);
    ok(&mut s, r#"{"op":"create_clip","id":"c","duration_s":1,"tracks":[{"node_id":"n","path":"translation","keyframes":[{"time_s":0,"value":[0,0,0]},{"time_s":1,"value":[0,1,0]}]}]}"#);
    let a = animation(&s, "c");
    assert_eq!(a["channels"].as_array().unwrap().len(), 1, "{a}");
    assert_eq!(a["channels"][0]["target"]["path"], "translation");
    assert!(a["extras"]["ground_speed_mps"].is_null());
    assert!(!s.state.to_snapshot().shape_tracks.contains_key("c"));
    reopens(&s);
}

#[test]
fn undo_restores_only_the_deleted_shape_track_and_redo_forgets_it() {
    let mut s = keyed();
    ok(&mut s, r#"{"op":"create_clip","id":"keep","duration_s":1,"tracks":[]}"#);
    ok(&mut s, r#"{"op":"rig","cmd":{"clip":{"clip_id":"keep","times":[0,1],"keys":[{"name":"k","values":[1,0]}]}}}"#);
    let before = s.state.to_snapshot();
    ok(&mut s, r#"{"op":"delete_clip","id":"c"}"#);
    ok(&mut s, r#"{"op":"undo"}"#);
    assert_eq!(s.state.to_snapshot().shape_tracks, before.shape_tracks);
    ok(&mut s, r#"{"op":"redo"}"#);
    ok(&mut s, r#"{"op":"create_clip","id":"c","duration_s":1,"tracks":[]}"#);
    let after = s.state.to_snapshot();
    assert_eq!(after.shape_tracks["keep"], before.shape_tracks["keep"]);
    assert!(!after.shape_tracks.contains_key("c"));
    assert_eq!(after.shape_keys, before.shape_keys);
    reopens(&s);
}

#[test]
fn a_mesh_with_new_points_drops_its_shape_keys_and_says_so() {
    for raw in [
        format!(r#"{{"op":"edit_mesh","id":"m","recipe":{BALL}}}"#),
        format!(r#"{{"op":"create_mesh_upsert","id":"m","recipe":{BALL}}}"#),
        format!(r#"{{"op":"batch","ops":[{{"op":"edit_mesh","id":"m","recipe":{BALL}}}]}}"#),
    ] {
        let mut s = keyed();
        let r = send(&mut s, &raw);
        assert!(r.ok, "{raw}: {:?}", r.message);
        assert!(told(&r), "{raw}: {:?}", r.warnings);
        assert!(!s.state.has_shape_keys(), "{raw}");
        reopens(&s);
        for op in ["undo", "redo", "undo"] {
            ok(&mut s, &format!(r#"{{"op":"{op}"}}"#));
            assert_eq!(s.state.has_shape_keys(), op == "undo", "{raw} {op}");
            reopens(&s);
        }
    }
}

#[test]
fn a_changed_parameter_drops_the_keys_of_the_mesh_it_rebuilds() {
    let mut s = SceneStore::new();
    ok(&mut s, r#"{"op":"set_params","params":{"n":8}}"#);
    ok(&mut s, r#"{"op":"create_mesh","id":"m","recipe":{"op":"cylinder","r":1,"h":1,"segs":"$n"}}"#);
    ok(&mut s, r#"{"op":"create_node","id":"n","mesh_id":"m"}"#);
    ok(&mut s, r#"{"op":"rig","cmd":{"morph":{"name":"k","nodes":["n"],"x":"x+1","y":"y","z":"z"}}}"#);
    let r = send(&mut s, r#"{"op":"set_params","params":{"n":12}}"#);
    assert!(r.ok, "{:?}", r.message);
    assert!(told(&r), "{:?}", r.warnings);
    reopens(&s);
}

#[test]
fn a_mesh_that_keeps_its_points_keeps_its_shape_keys() {
    let mut s = keyed();
    let r = send(&mut s, r#"{"op":"edit_mesh","id":"m","recipe":{"op":"box","w":2,"h":1,"d":1}}"#);
    assert!(r.ok && !told(&r), "{:?}", r.warnings);
    assert!(s.state.has_shape_keys());
    reopens(&s);
}

#[test]
fn undo_takes_back_a_shape_key() {
    let mut s = SceneStore::new();
    ok(&mut s, &format!(r#"{{"op":"create_mesh","id":"m","recipe":{BOX}}}"#));
    ok(&mut s, r#"{"op":"create_node","id":"n","mesh_id":"m"}"#);
    ok(&mut s, r#"{"op":"rig","cmd":{"morph":{"name":"k","nodes":["n"],"x":"x+1","y":"y","z":"z"}}}"#);
    ok(&mut s, r#"{"op":"undo"}"#);
    assert!(!s.state.has_shape_keys());
    // without the key the box could be anything, so the undo of its making has to open too
    ok(&mut s, r#"{"op":"undo"}"#);
    ok(&mut s, r#"{"op":"undo"}"#);
    reopens(&s);
    for _ in 0..3 {
        ok(&mut s, r#"{"op":"redo"}"#);
    }
    assert!(s.state.has_shape_keys());
    reopens(&s);
}

#[test]
fn a_file_with_a_bad_key_opens_and_names_it() {
    let s = keyed();
    let good = s.state.to_snapshot();
    let mut bad = good.clone();
    let mut odd = bad.shape_keys["m"][0].clone();
    odd.name = "short".into();
    odd.positions.pop();
    bad.shape_keys.get_mut("m").unwrap().push(odd);
    bad.shape_keys.insert("gone".into(), good.shape_keys["m"].clone());
    bad.shape_tracks.get_mut("c").unwrap().times = vec![1.0, 0.0];
    let path = std::env::temp_dir().join(format!("reze_bad_key_{}.json", std::process::id()));
    std::fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
    let mut s = SceneStore::new();
    let r = send(&mut s, &serde_json::json!({"op": "load_scene", "path": path}).to_string());
    std::fs::remove_file(&path).unwrap();
    assert!(r.ok, "{:?}", r.message);
    for word in ["'short'", "'gone'", "'c'"] {
        assert!(r.warnings.iter().any(|w| w.contains(word)), "{word}: {:?}", r.warnings);
    }
    // the good key beside the bad one stays
    assert_eq!(s.state.to_snapshot().shape_keys, good.shape_keys);
    assert!(s.state.to_snapshot().shape_tracks.is_empty());
}
