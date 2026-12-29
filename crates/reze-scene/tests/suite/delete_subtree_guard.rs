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
fn a_touched_parent_does_not_hide_a_stale_grandchild() {
    let mut s = SceneStore::new();
    ok(&mut s, r#"{"op":"create_node","id":"r"}"#);
    ok(&mut s, r#"{"op":"create_node","id":"c","parent":"r"}"#);
    ok(&mut s, r#"{"op":"create_node","id":"g","parent":"c"}"#);
    ok(&mut s, r#"{"op":"transform_node","id":"g","translation":[4,0,0]}"#);
    let r = send(&mut s, r#"{"op":"batch","base_rev":3,"ops":[{"op":"transform_node","id":"c","translation":[4,0,0]},{"op":"delete_node","id":"r"}]}"#);
    assert_eq!(r.code, Some(reze_types::ErrorCode::StaleRevision));
    assert_eq!(s.state.rev, 4);
    assert_eq!(s.state.nodes.len(), 3);
    assert_eq!(s.state.nodes["g"].translation, [4.0, 0.0, 0.0]);
}
