//! Deleting a part ends the parameter links of everything under it.
use reze_scene::SceneStore;

fn send(s: &mut SceneStore, raw: &str) -> reze_protocol::Response {
    match reze_protocol::parse_wire_request(raw) {
        Ok(request) => s.apply_wire(request),
        Err(_) => s.apply_raw_expr_json(serde_json::from_str(raw).unwrap(), None, None),
    }
}

fn ok(s: &mut SceneStore, raw: &str) -> Vec<String> {
    let r = send(s, raw);
    assert!(r.ok, "{raw} failed: {:?}", r.message);
    r.changed_nodes
}

fn x(s: &SceneStore, id: &str) -> f64 {
    s.state.nodes[id].translation[0] as f64
}

const LINKED: &str = r#"{"op":"create_node","id":"child","parent":"root","translation":["$length",0,0]}"#;
const GRANDCHILD: &str = r#"{"op":"create_node","id":"grand","parent":"child","translation":["$length",0,0]}"#;
const DELETE: &str = r#"{"op":"delete_node","id":"root"}"#;
const PLAIN: &str = r#"{"op":"create_node","id":"child","translation":[10,0,0]}"#;
const PLAIN_GRAND: &str = r#"{"op":"create_node","id":"grand","translation":[20,0,0]}"#;
const LONGER: &str = r#"{"op":"set_param","name":"length","value":"3m"}"#;

/// `root` with a child and a grandchild, both placed by `$length`.
fn linked() -> SceneStore {
    let mut s = SceneStore::new();
    ok(&mut s, r#"{"op":"set_param","name":"length","value":"2m"}"#);
    ok(&mut s, r#"{"op":"create_node","id":"root"}"#);
    ok(&mut s, LINKED);
    ok(&mut s, GRANDCHILD);
    assert_eq!((x(&s, "child"), x(&s, "grand")), (2.0, 2.0));
    s
}

#[test]
fn a_new_part_with_a_deleted_name_keeps_its_place() {
    let mut s = linked();
    ok(&mut s, DELETE);
    assert!(s.state.param_sources.is_empty());
    ok(&mut s, PLAIN);
    ok(&mut s, PLAIN_GRAND);
    assert!(ok(&mut s, LONGER).is_empty(), "nothing uses the parameter now");
    assert_eq!((x(&s, "child"), x(&s, "grand")), (10.0, 20.0));
}

#[test]
fn parts_outside_the_deleted_one_keep_their_links() {
    let mut s = linked();
    ok(&mut s, r#"{"op":"create_node","id":"other","translation":["$length",0,0]}"#);
    ok(&mut s, DELETE);
    assert_eq!(ok(&mut s, LONGER), ["other"]);
    assert_eq!(x(&s, "other"), 3.0);
}

#[test]
fn a_new_link_on_a_deleted_name_is_the_only_one() {
    let mut s = linked();
    ok(&mut s, r#"{"op":"set_param","name":"wide","value":"10m"}"#);
    ok(&mut s, DELETE);
    ok(&mut s, r#"{"op":"create_node","id":"child","translation":["$wide",0,0]}"#);
    ok(&mut s, LONGER);
    assert_eq!(x(&s, "child"), 10.0);
    ok(&mut s, r#"{"op":"set_param","name":"wide","value":"12m"}"#);
    assert_eq!(x(&s, "child"), 12.0);
}

#[test]
fn undo_brings_the_links_back_and_redo_ends_them_again() {
    let mut s = linked();
    ok(&mut s, DELETE);
    ok(&mut s, r#"{"op":"undo"}"#);
    ok(&mut s, LONGER);
    assert_eq!((x(&s, "child"), x(&s, "grand")), (3.0, 3.0));
    ok(&mut s, r#"{"op":"undo"}"#);
    // the first undo's redo is gone, so delete, undo and redo afresh
    ok(&mut s, DELETE);
    ok(&mut s, r#"{"op":"undo"}"#);
    ok(&mut s, r#"{"op":"redo"}"#);
    ok(&mut s, PLAIN);
    ok(&mut s, LONGER);
    assert_eq!(x(&s, "child"), 10.0);
}

#[test]
fn a_batch_deletes_and_reuses_or_changes_nothing() {
    let mut s = linked();
    let r = send(&mut s, &format!(r#"{{"op":"batch","ops":[{DELETE},{PLAIN},{{"op":"delete_node","id":"missing"}}]}}"#));
    assert!(!r.ok);
    ok(&mut s, r#"{"op":"set_param","name":"length","value":"4m"}"#);
    assert_eq!((x(&s, "child"), x(&s, "grand")), (4.0, 4.0), "the links came back with the parts");

    ok(&mut s, r#"{"op":"begin_batch"}"#);
    ok(&mut s, DELETE);
    ok(&mut s, r#"{"op":"rollback"}"#);
    ok(&mut s, r#"{"op":"set_param","name":"length","value":"5m"}"#);
    assert_eq!((x(&s, "child"), x(&s, "grand")), (5.0, 5.0));

    ok(&mut s, &format!(r#"{{"op":"batch","ops":[{DELETE},{PLAIN},{LONGER}]}}"#));
    assert_eq!(x(&s, "child"), 10.0);
}

#[test]
fn a_replayed_log_and_a_saved_scene_give_the_same() {
    let mut s = linked();
    ok(&mut s, DELETE);
    ok(&mut s, PLAIN);
    let path = std::env::temp_dir().join(format!("reze-links-{}.jsonl", std::process::id()));
    std::fs::write(&path, s.op_log().join("\n")).unwrap();
    let mut again = SceneStore::new();
    ok(&mut again, &serde_json::json!({"op":"replay_log","path":path}).to_string());
    std::fs::remove_file(path).unwrap();
    ok(&mut again, LONGER);
    assert_eq!(x(&again, "child"), 10.0);

    let raw = serde_json::to_vec(&s.state.to_snapshot()).unwrap();
    let mut opened = SceneStore::new();
    opened.state = reze_scene::SceneData::from_snapshot(serde_json::from_slice(&raw).unwrap()).unwrap();
    opened.rebuild_param_graph();
    ok(&mut opened, LONGER);
    assert_eq!(x(&opened, "child"), 10.0);
}
