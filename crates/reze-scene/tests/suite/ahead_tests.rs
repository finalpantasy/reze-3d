//! Preparing a script on all cores first must not change anything about its result.
use reze_protocol::{parse_wire_request, Response};
use reze_scene::SceneStore;

const SCRIPT: &[&str] = &[
    r#"{"op":"set_params","params":{"w":0.4}}"#,
    r#"{"op":"create_texture","id":"paint","size":64,"recipe":{"kind":"weathered_paint","base_color":[0.6,0.2,0.1],"panel_grid":[2,2],"rivet_spacing":16,"edge_wear":0.2,"seed":3}}"#,
    r#"{"op":"create_mesh","id":"a","recipe":{"op":"box_pro","w":"$w","h":0.2,"d":0.3}}"#,
    r#"{"op":"create_mesh","id":"b","recipe":{"op":"sphere","r":0.2}}"#,
    r#"{"op":"create_mesh","id":"b_again","recipe":{"op":"sphere","r":0.2}}"#,
    r#"{"op":"set_params","params":{"w":0.9}}"#,
    r#"{"op":"batch","ops":[{"op":"create_mesh","id":"c","recipe":{"op":"box_pro","w":"$w","h":0.2,"d":0.3}}]}"#,
    r#"{"op":"create_mesh","id":"b","recipe":{"op":"sphere","r":0.3}}"#,
    r#"{"op":"create_mesh","id":"bad","recipe":{"op":"sphere","r":-1}}"#,
];

fn run(ahead: bool) -> (SceneStore, Vec<Response>) {
    let mut store = SceneStore::new();
    if ahead {
        store.prepare_ahead(SCRIPT);
    }
    let answers = SCRIPT
        .iter()
        .map(|line| {
            let mut r = match parse_wire_request(line) {
                Ok(parsed) => store.apply_wire(parsed),
                Err(_) => store.apply_raw_expr_json(serde_json::from_str(line).unwrap(), None, None),
            };
            r.dirty_eval_ms = 0.0;
            r
        })
        .collect();
    (store, answers)
}

#[test]
fn same_answers_shapes_and_counters() {
    let (plain, a) = run(false);
    let (early, b) = run(true);
    assert!(a[..7].iter().all(|r| r.ok), "{a:?}");
    assert!(!a[7].ok && !a[8].ok, "{a:?}");
    assert_eq!(a, b);
    assert_eq!(plain.stats(), early.stats());
    assert_eq!(
        serde_json::to_value(plain.state.to_snapshot()).unwrap(),
        serde_json::to_value(early.state.to_snapshot()).unwrap()
    );
    // Changing a setting also updates the shapes already made from it.
    let width = |id: &str| early.state.meshes[id].data.bounds().1[0] * 2.0;
    assert!((width("a") - 0.9).abs() < 1e-5 && (width("c") - 0.9).abs() < 1e-5);
}
