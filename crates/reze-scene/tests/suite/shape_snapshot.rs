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
    assert_eq!(state.to_snapshot().imported_weights, s.state.to_snapshot().imported_weights);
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

fn imported() -> SceneStore {
    let mut s = SceneStore::new();
    ok(&mut s, &format!(r#"{{"op":"create_mesh","id":"m","recipe":{BOX}}}"#));
    ok(&mut s, r#"{"op":"create_node","id":"n","mesh_id":"m"}"#);
    for id in ["step", "linear", "cubic"] {
        ok(&mut s, &format!(r#"{{"op":"create_clip","id":"{id}","duration_s":1,"tracks":[]}}"#));
    }
    let count = s.state.meshes["m"].data.positions.len();
    let key = |name: &str| serde_json::json!({
        "name":name, "positions":vec![[0.1, 0., 0.];count], "normals":vec![[0.;3];count]
    });
    let cmd = serde_json::json!({"op":"rig", "cmd":{"imported_morphs":{
        "mesh_id":"m","targets":[key("smile"),key("blink")],
        "binding":{"node_id":"n","weights":[0.25,0.5],"node_weights":[0.75,1.0],"tracks":[
            {"clip":"step","interpolation":"STEP","times":[0,1],"values":[0,1,1,0]},
            {"clip":"linear","interpolation":"LINEAR","times":[0,1],"values":[1,0,0,1]},
            {"clip":"cubic","interpolation":"CUBICSPLINE","times":[0,1],"values":[1,2,3,4,5,6,7,8,9,10,11,12]}
        ]}
    }}});
    ok(&mut s, &cmd.to_string());
    s
}

#[test]
fn adding_a_key_keeps_imported_rows_and_tangents_aligned() {
    let mut s = imported();
    let before = s.state.to_snapshot();
    let new_key = r#"{"op":"rig","cmd":{"morph":{"name":"brow","nodes":["n"],"x":"x","y":"y+1","z":"z"}}}"#;
    ok(&mut s, new_key);
    let now = s.state.to_snapshot();
    let b = &now.imported_weights["m"];
    assert_eq!(b.weights, [0.25, 0.5, 0.]);
    assert_eq!(b.node_weights.as_deref().unwrap(), [0.75, 1., 0.]);
    for (track, original) in b.tracks.iter().zip(&before.imported_weights["m"].tracks) {
        assert_eq!(track.times, original.times);
        assert_eq!(track.interpolation, original.interpolation);
        let expected: Vec<_> = original.values.chunks_exact(2).flat_map(|r| [r[0], r[1], 0.]).collect();
        assert_eq!(track.values, expected);
    }
    reopens(&s);
    ok(&mut s, r#"{"op":"undo"}"#);
    assert_eq!(s.state.to_snapshot().imported_weights, before.imported_weights);
    ok(&mut s, r#"{"op":"redo"}"#);
    assert_eq!(s.state.to_snapshot().imported_weights, now.imported_weights);
    // Replacing a key changes its shape but must not change the sampler width.
    ok(&mut s, r#"{"op":"rig","cmd":{"morph":{"name":"smile","nodes":["n"],"x":"x+1","y":"y","z":"z"}}}"#);
    assert_eq!(s.state.to_snapshot().imported_weights, now.imported_weights);
    reopens(&s);
}

#[test]
fn an_imported_curve_cannot_outlive_its_clip() {
    let mut s = imported();
    let r = send(&mut s, r#"{"op":"update_clip","id":"cubic","duration_s":0.5}"#);
    assert!(!r.ok && format!("{:?}", r.message).contains("duration"), "{:?}", r.message);
    assert_eq!(s.state.clips["cubic"].duration_s, 1.);
    ok(&mut s, r#"{"op":"update_clip","id":"cubic","duration_s":1.5}"#);
    let mut snapshot = s.state.to_snapshot();
    snapshot.imported_weights.get_mut("m").unwrap().tracks[2].times[1] = 2.;
    assert!(reze_scene::SceneData::from_snapshot(snapshot).is_err());
}

#[test]
fn changing_topology_removes_only_the_clips_left_empty_by_lost_keys() {
    let mut s = imported();
    ok(&mut s, r#"{"op":"create_clip","id":"empty","duration_s":1,"tracks":[]}"#);
    ok(&mut s, r#"{"op":"update_clip","id":"linear","tracks":[{"node_id":"n","path":"translation","keyframes":[{"time_s":0,"value":[1,0,0]}]}]}"#);
    let cache = s.state.to_snapshot().imported_weights;
    ok(&mut s, &format!(r#"{{"op":"edit_mesh","id":"m","recipe":{BALL}}}"#));
    assert!(s.state.to_snapshot().imported_weights.is_empty());
    assert!(s.state.clips.contains_key("linear"));
    assert!(s.state.clips.contains_key("empty"));
    assert!(!s.state.clips.contains_key("cubic"));
    assert!(!s.state.clips.contains_key("step"));
    ok(&mut s, r#"{"op":"undo"}"#);
    assert_eq!(s.state.to_snapshot().imported_weights, cache);
    reopens(&s);
}

#[test]
fn glb_export_after_inserting_a_shape_preserves_every_weight_sample() {
    let mut s = imported();
    let before = s.state.to_snapshot();
    ok(&mut s, r#"{"op":"rig","cmd":{"morph":{"name":"brow","nodes":["n"],"x":"x","y":"y+1","z":"z"}}}"#);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("edited-keys-{}.glb", std::process::id()));
    ok(&mut s, &serde_json::json!({"op":"export_glb","path":path,"deterministic":true,"texture_format":"png"}).to_string());
    let bytes = std::fs::read(path).unwrap();
    let end = 20 + u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let doc: serde_json::Value = serde_json::from_slice(&bytes[20..end]).unwrap();
    let read = |index: &serde_json::Value| {
        let a = &doc["accessors"][index.as_u64().unwrap() as usize];
        assert_eq!(a["type"], "SCALAR");
        assert_eq!(a["componentType"], 5126);
        let view = &doc["bufferViews"][a["bufferView"].as_u64().unwrap() as usize];
        let offset = view["byteOffset"].as_u64().unwrap_or(0) + a["byteOffset"].as_u64().unwrap_or(0);
        let start = end + 8 + offset as usize;
        let len = a["count"].as_u64().unwrap() as usize;
        bytes[start..start + 4 * len].chunks_exact(4).map(|v| f32::from_le_bytes(v.try_into().unwrap())).collect::<Vec<_>>()
    };
    let mesh = &doc["meshes"][0];
    assert_eq!(mesh["extras"]["targetNames"], serde_json::json!(["smile","blink","brow"]));
    assert_eq!(mesh["weights"], serde_json::json!([0.25,0.5,0.0]));
    let clips = doc["animations"].as_array().unwrap();
    assert_eq!(clips.len(), 3);
    for track in &before.imported_weights["m"].tracks {
        let clip = clips.iter().find(|c| c["name"] == track.clip).unwrap();
        let channels = clip["channels"].as_array().unwrap();
        assert_eq!(channels.len(), 1);
        let target = &channels[0]["target"];
        assert_eq!(target["path"], "weights");
        let node = &doc["nodes"][target["node"].as_u64().unwrap() as usize];
        assert_eq!(node["weights"], serde_json::json!([0.75,1.0,0.0]));
        let sampler = &clip["samplers"][channels[0]["sampler"].as_u64().unwrap() as usize];
        assert_eq!(sampler["interpolation"], track.interpolation);
        assert_eq!(read(&sampler["input"]), track.times);
        let expected: Vec<_> = track.values.chunks_exact(2).flat_map(|r| [r[0], r[1], 0.]).collect();
        assert_eq!(read(&sampler["output"]), expected);
    }
}

#[test]
fn an_authored_clip_on_an_imported_node_uses_its_other_default_weights() {
    let mut s = imported();
    ok(&mut s, r#"{"op":"rig","cmd":{"morph":{"name":"brow","nodes":["n"],"x":"x","y":"y+1","z":"z"}}}"#);
    ok(&mut s, r#"{"op":"create_clip","id":"raise","duration_s":1,"tracks":[]}"#);
    let before = s.state.to_snapshot();
    ok(&mut s, r#"{"op":"rig","cmd":{"clip":{"clip_id":"raise","times":[0,0.5,1],"keys":[{"name":"brow","values":[0,1,0]}],"ground_speed":2}}}"#);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("raise-{}.glb", std::process::id()));
    ok(&mut s, &serde_json::json!({"op":"export_glb","path":path,"deterministic":true,"texture_format":"png"}).to_string());
    let bytes = std::fs::read(path).unwrap();
    let end = 20 + u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let doc: serde_json::Value = serde_json::from_slice(&bytes[20..end]).unwrap();
    let clips = doc["animations"].as_array().unwrap();
    assert_eq!(clips.len(), 4);
    let raise = clips.iter().find(|a| a["name"] == "raise").expect("missing authored clip");
    assert_eq!(raise["channels"].as_array().unwrap().len(), 1);
    assert_eq!(raise["channels"][0]["target"]["path"], "weights");
    assert_eq!(raise["extras"]["ground_speed_mps"], 2.);
    let after = s.state.to_snapshot();
    let tracks = &after.imported_weights["m"].tracks;
    assert_eq!(&tracks[..3], &before.imported_weights["m"].tracks);
    assert_eq!(tracks[3].interpolation, "LINEAR");
    assert_eq!(tracks[3].times, [0., 0.5, 1.]);
    assert_eq!(tracks[3].values, [0.75, 1., 0., 0.75, 1., 1., 0.75, 1., 0.]);
    reopens(&s);
    ok(&mut s, r#"{"op":"undo"}"#);
    assert_eq!(s.state.to_snapshot().imported_weights, before.imported_weights);
    ok(&mut s, r#"{"op":"redo"}"#);
    assert_eq!(s.state.to_snapshot().imported_weights, after.imported_weights);
}

#[test]
fn changing_one_imported_linear_weight_keeps_the_other_curve() {
    let mut s = imported();
    ok(&mut s, r#"{"op":"rig","cmd":{"clip":{"clip_id":"linear","times":[0,1],"keys":[{"name":"smile","values":[0.25,0.75]}]}}}"#);
    let snap = s.state.to_snapshot();
    let tracks = &snap.imported_weights["m"].tracks;
    assert_eq!(tracks.len(), 3);
    assert_eq!(tracks[1].values, [0.25, 0., 0.75, 1.]);
    reopens(&s);
}

#[test]
fn incompatible_shape_edits_do_not_silently_replace_other_channels() {
    let mut s = imported();
    let before = s.state.to_snapshot();
    for (clip, times) in [("cubic", "0,1"), ("step", "0,1"), ("linear", "0,0.5")] {
        let cmd = format!(r#"{{"op":"rig","cmd":{{"clip":{{"clip_id":"{clip}","times":[{times}],"keys":[{{"name":"blink","values":[1,0]}}]}}}}}}"#);
        let r = send(&mut s, &cmd);
        assert!(!r.ok, "{clip} accepted an incompatible curve");
        let now = s.state.to_snapshot();
        assert_eq!(now.imported_weights, before.imported_weights);
        assert_eq!(now.shape_tracks, before.shape_tracks);
    }
}

#[test]
fn an_authored_key_does_not_move_an_unrelated_import_with_the_same_name() {
    let mut s = imported();
    let before = s.state.to_snapshot();
    ok(&mut s, &format!(r#"{{"op":"create_mesh","id":"own","recipe":{BOX}}}"#));
    ok(&mut s, r#"{"op":"create_node","id":"other","mesh_id":"own"}"#);
    ok(&mut s, r#"{"op":"rig","cmd":{"morph":{"name":"blink","nodes":["other"],"x":"x+1","y":"y","z":"z"}}}"#);
    ok(&mut s, r#"{"op":"rig","cmd":{"clip":{"clip_id":"step","times":[0,1],"keys":[{"name":"blink","values":[0,1]}]}}}"#);
    let now = s.state.to_snapshot();
    assert_eq!(now.imported_weights, before.imported_weights);
    assert_eq!(now.shape_tracks["step"].values, vec![("blink".into(), vec![0., 1.])]);
    reopens(&s);
}

#[test]
fn ambiguous_imported_names_do_not_partially_apply_a_clip() {
    let mut s = imported();
    ok(&mut s, &format!(r#"{{"op":"create_mesh","id":"second","recipe":{BOX}}}"#));
    ok(&mut s, r#"{"op":"create_node","id":"other","mesh_id":"second"}"#);
    let key = s.state.to_snapshot().shape_keys["m"][0].clone();
    let cmd = serde_json::json!({"op":"rig","cmd":{"imported_morphs":{
        "mesh_id":"second", "targets":[key], "binding":{"node_id":"other","weights":[0.],"tracks":[]}
    }}});
    ok(&mut s, &cmd.to_string());
    let before = s.state.to_snapshot();
    let r = send(&mut s, r#"{"op":"rig","cmd":{"clip":{"clip_id":"linear","times":[0,1],"keys":[{"name":"blink","values":[0,0]},{"name":"smile","values":[1,1]}]}}}"#);
    assert!(!r.ok && format!("{:?}", r.message).contains("smile"), "{r:?}");
    let now = s.state.to_snapshot();
    assert_eq!(now.imported_weights, before.imported_weights);
    assert_eq!(now.shape_tracks, before.shape_tracks);
}

#[test]
fn imported_edits_are_checked_at_glb_precision_before_saving() {
    let mut s = imported();
    ok(&mut s, r#"{"op":"create_clip","id":"extra","duration_s":1,"tracks":[]}"#);
    let before = s.state.to_snapshot();
    for (times, values) in [("-0.1,1", "0,1"), ("0,2", "0,1"), ("0.999999999,1", "0,1"), ("0,1", "0,1e90")] {
        let cmd = format!(r#"{{"op":"rig","cmd":{{"clip":{{"clip_id":"extra","times":[{times}],"keys":[{{"name":"blink","values":[{values}]}}]}}}}}}"#);
        let r = send(&mut s, &cmd);
        assert!(!r.ok, "{cmd}");
        assert_eq!(s.state.to_snapshot().imported_weights, before.imported_weights);
    }
}
