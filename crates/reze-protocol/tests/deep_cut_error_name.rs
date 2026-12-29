use reze_protocol::parse_wire_request;
use serde_json::json;

fn deeply_nested_cuts_json(mesh_id: &str, cuts: usize) -> String {
    let mut recipe = json!({
        "op": "box",
        "w": 0.1,
        "h": 0.1,
        "d": 0.1,
        "segs": [1, 1, 1]
    });
    let cutter = json!({
        "op": "box",
        "w": 0.01,
        "h": 0.01,
        "d": 0.01,
        "segs": [1, 1, 1]
    });
    for _ in 0..cuts {
        recipe = json!({
            "op": "boolean",
            "kind": "difference",
            "lhs": recipe,
            "rhs": cutter
        });
    }
    json!({
        "op": "create_mesh",
        "id": mesh_id,
        "recipe": recipe
    })
    .to_string()
}

#[test]
fn deep_cut_recursion_error_names_shape_and_gives_hint() {
    // 135 chained boolean cuts exceed serde_json's 128-level recursion limit.
    let line = deeply_nested_cuts_json("main_gear", 135);
    let err = parse_wire_request(&line).expect_err("135 nested cuts should hit recursion limit");
    assert!(
        err.message.contains("main_gear"),
        "error must name the failing shape 'main_gear', got: {}",
        err.message
    );
    assert!(
        err.message.contains("create_mesh"),
        "error must name the op 'create_mesh', got: {}",
        err.message
    );
    assert!(
        err.message.contains("merge"),
        "recursion limit error should suggest grouping cutters with merge, got: {}",
        err.message
    );
}

#[test]
fn invalid_create_mesh_request_error_names_shape() {
    let line = json!({
        "op": "create_mesh",
        "id": "pinion_shaft",
        "recipe": {"op": "not_a_real_op"}
    })
    .to_string();
    let err = parse_wire_request(&line).expect_err("invalid recipe should fail");
    assert!(
        err.message.contains("pinion_shaft"),
        "error must name the failing shape 'pinion_shaft', got: {}",
        err.message
    );
    assert!(
        err.message.contains("create_mesh"),
        "error must name the op 'create_mesh', got: {}",
        err.message
    );
}
