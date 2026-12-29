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
fn replay_keeps_a_parameter_in_a_numeric_material_field() {
    let mut s = SceneStore::new();
    ok(&mut s, r#"{"op":"set_param","name":"x","value":1}"#);
    ok(&mut s, r#"{"op":"create_material","id":"m","metallic":"$x"}"#);
    let path = std::env::temp_dir().join(format!("reze-binding-{}.jsonl", std::process::id()));
    std::fs::write(&path, s.op_log().join("\n")).unwrap();
    let mut s = SceneStore::new();
    ok(&mut s, &serde_json::json!({"op":"replay_log","path":path}).to_string());
    std::fs::remove_file(path).unwrap();
    ok(&mut s, r#"{"op":"set_param","name":"x","value":0.5}"#);
    assert_eq!(s.state.materials["m"].1.metallic, 0.5);
}
