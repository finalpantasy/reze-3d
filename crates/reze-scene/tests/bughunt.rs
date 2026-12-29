use reze_scene::SceneStore;

#[test]
fn an_empty_commit_changes_nothing() {
    let mut store = SceneStore::new();
    let before = store.state.rev;
    for line in [r#"{"op":"begin_batch"}"#, r#"{"op":"commit"}"#] {
        let r = store.apply_wire(reze_protocol::parse_wire_request(line).unwrap());
        assert!(r.ok, "{:?}", r.message);
    }
    assert_eq!(store.state.rev, before);
}
