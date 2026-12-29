//! One ordinary SceneStore replay and one edit, with history enabled.
//! Run with the JSONL and checked GLB emitted together by `make --emit`
//! for pins or gears. The export path in the input is never written.
use reze_export::export_glb_bytes;
use reze_protocol::{parse_wire_request, Request, TransformMode};
use reze_scene::{undo::SceneDelta, SceneStore};
use serde_json::json;
use std::{env, fs, time::Instant};

fn supported(op: &Request) -> bool {
    match op {
        Request::CreateNode { .. }
        | Request::CreateMesh { .. }
        | Request::CreateMaterial { .. } => true,
        Request::Batch { ops } => ops
            .iter()
            .all(|op| matches!(op, Request::CreateNode { .. })),
        _ => false,
    }
}

fn main() {
    let start = Instant::now();
    let mut args = env::args_os().skip(1);
    let commands = fs::read_to_string(args.next().expect("expected commands.jsonl")).unwrap();
    let checked = fs::read(args.next().expect("expected checked.glb")).unwrap();
    let mut lines = commands.lines().collect::<Vec<_>>();
    let export = parse_wire_request(lines.pop().expect("empty command log")).unwrap();
    assert!(matches!(
        export.request,
        Request::ExportGlb {
            deterministic: true,
            ..
        }
    ));
    let requests = lines
        .iter()
        .map(|line| parse_wire_request(line).unwrap())
        .collect::<Vec<_>>();
    assert!(
        requests.iter().all(|req| supported(&req.request)),
        "expected pins or gears"
    );
    let mut store = SceneStore::new();
    store.prepare_ahead(&lines);
    let apply = Instant::now();
    for request in requests {
        let reply = store.apply_wire(request);
        assert!(reply.ok, "{reply:?}");
    }
    let apply_ns = apply.elapsed().as_nanos();
    let glb = || export_glb_bytes(&store.state.as_export_view(), true).unwrap();
    assert!(glb() == checked, "replayed GLB differs from checked GLB");

    let before = store.state.clone();
    let node = before
        .nodes
        .values()
        .find(|node| node.mesh_id.is_some())
        .unwrap();
    let edit = Instant::now();
    let reply = store.apply(Request::TransformNode {
        id: node.id.clone(),
        mode: TransformMode::Delta,
        translation: Some([0.002, 0.0, 0.0].map(Into::into)),
        rotation: None,
        scale: None,
        pivot: None,
    });
    let edit_ns = edit.elapsed().as_nanos();
    assert!(reply.ok, "{reply:?}");
    let diff = Instant::now();
    let undo = SceneDelta::from_to(&store.state, &before);
    let redo = SceneDelta::from_to(&before, &store.state);
    let diff_pair_ns = diff.elapsed().as_nanos();
    let moved = store.state.nodes[&node.id].clone();
    assert_ne!(moved.translation, node.translation);
    assert_eq!(undo.nodes, [(node.id.clone(), Some(node.clone()))]);
    assert_eq!(redo.nodes, [(node.id.clone(), Some(moved.clone()))]);
    assert!(store.apply(Request::Undo).ok);
    assert!(store.state.nodes == before.nodes);
    assert!(store.apply(Request::Redo).ok);
    assert_eq!(store.state.nodes[&node.id], moved);
    assert_eq!(store.state.rev, before.rev + 3);

    println!(
        "{}",
        json!({
            "nodes": before.nodes.len(), "glb_bytes": checked.len(),
            "apply_ns": apply_ns, "edit_ns": edit_ns, "diff_pair_ns": diff_pair_ns,
            "total_including_checks_ns": start.elapsed().as_nanos(),
        })
    );
}
