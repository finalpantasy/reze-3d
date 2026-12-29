//! Glow under 0 is refused when asked for; old scenes and logs that hold it still open and export.
use reze_scene::SceneStore;
use serde_json::{json, Value};

fn send(s: &mut SceneStore, op: Value) -> reze_protocol::Response {
    match reze_protocol::parse_wire_request(&op.to_string()) {
        Ok(request) => s.apply_wire(request),
        Err(_) => s.apply_raw_expr_json(op, None, None),
    }
}

fn ok(s: &mut SceneStore, op: Value) -> reze_protocol::Response {
    let r = send(s, op.clone());
    assert!(r.ok, "{op} failed: {:?}", r.message);
    r
}

fn file(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("reze-glow-{}-{name}", std::process::id()))
}

#[test]
fn negative_glow_is_refused_by_every_way_to_set_it() {
    let mut s = SceneStore::new();
    ok(&mut s, json!({"op":"set_param","name":"x","value":1}));
    ok(&mut s, json!({"op":"create_material","id":"m","emissive":["$x",0,0]}));
    for op in [
        json!({"op":"create_material","id":"a","emissive":[-1,0,0]}),
        json!({"op":"create_material_upsert","id":"m","emissive":[0,-1,0]}),
        json!({"op":"update_material","id":"m","patch":{"emissive":[0,0,-1]}}),
        json!({"op":"set_param","name":"x","value":-1}),
    ] {
        let r = send(&mut s, op.clone());
        assert!(!r.ok, "{op} was taken");
        assert!(r.message.unwrap().contains("glow"), "{op}");
    }
    assert_eq!(s.state.materials["m"].1.emissive, [1.0, 0.0, 0.0]);

    // the same through a patch that holds a parameter
    let mut s = SceneStore::new();
    ok(&mut s, json!({"op":"set_param","name":"y","value":1}));
    ok(&mut s, json!({"op":"create_material","id":"m"}));
    ok(&mut s, json!({"op":"update_material","id":"m","patch":{"emissive":[0,"$y",0]}}));
    assert!(!send(&mut s, json!({"op":"set_param","name":"y","value":-1})).ok);
}

#[test]
fn an_old_scene_with_negative_glow_exports_without_it_and_says_so() {
    let mut s = SceneStore::new();
    ok(&mut s, json!({"op":"create_material","id":"old","emissive":[0.5,0,0]}));
    s.state.materials.get_mut("old").unwrap().1.emissive[1] = -1.0;
    let path = file("old.glb");
    let r = ok(&mut s, json!({"op":"export_glb","path":path}));
    let glb = std::fs::read(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(r.warnings.iter().any(|w| w.contains("'old'") && w.contains("glow")), "{:?}", r.warnings);
    assert!(String::from_utf8_lossy(&glb).contains(r#""emissiveFactor":[0.5,0.0,0.0]"#));
}

#[test]
fn an_old_log_with_negative_glow_replays_at_zero_and_says_so() {
    let path = file("old.jsonl");
    let lines = [
        json!({"op":"create_material","id":"old","emissive":[-1,0.5,0]}),
        json!({"op":"update_material","id":"old","patch":{"emissive":[0.25,-2,0]}}),
    ];
    std::fs::write(&path, lines.map(|l| l.to_string()).join("\n")).unwrap();
    let mut s = SceneStore::new();
    let r = ok(&mut s, json!({"op":"replay_log","path":path}));
    std::fs::remove_file(path).unwrap();
    assert_eq!(s.state.materials["old"].1.emissive, [0.25, 0.0, 0.0]);
    assert_eq!(r.warnings.len(), 2, "{:?}", r.warnings);
    assert!(!send(&mut s, json!({"op":"create_material","id":"new","emissive":[-1,0,0]})).ok);
}
