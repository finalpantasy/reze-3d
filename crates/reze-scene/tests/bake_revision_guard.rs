use reze_protocol::{parse_wire_request, Response};
use reze_scene::SceneStore;
use reze_types::ErrorCode;
use serde_json::{json, Value};

fn apply(store: &mut SceneStore, v: Value) -> Response {
    store.apply_wire(parse_wire_request(&v.to_string()).unwrap())
}
fn ok(store: &mut SceneStore, v: Value) {
    let r = apply(store, v);
    assert!(r.ok, "{:?}", r.message);
}
fn paint(op: &str, id: &str, color: [f64; 3]) -> Value {
    json!({"op":op,"id":id,"size":64,"recipe":{"kind":"weathered_paint","base_color":color,"panel_grid":[2,2],"rivet_spacing":16,"edge_wear":0.2,"seed":3}})
}
fn fixture(textured: bool) -> SceneStore {
    let mut s = SceneStore::new();
    ok(&mut s, paint("create_texture", "bound_tex", [0.6,0.2,0.1]));
    ok(&mut s, paint("create_texture", "other_tex", [0.1,0.2,0.6]));
    let mut material = json!({"op":"create_material","id":"bound_mat","base_color":[0.5,0.6,0.7,1.0]});
    if textured { material["texture_id"] = json!("bound_tex"); }
    ok(&mut s, material);
    ok(&mut s, json!({"op":"create_material","id":"other_mat","base_color":[0.5,0.6,0.7,1.0]}));
    ok(&mut s, json!({"op":"create_mesh","id":"mesh","material_id":"bound_mat","recipe":{"op":"box","w":0.8,"h":0.6,"d":0.5}}));
    s
}
fn bake(base: u64, explicit: Option<&str>) -> Value {
    let mut v = json!({"op":"bake_mesh_textures","mesh_id":"mesh","out_texture_id":"baked","size":64,"base_rev":base});
    if let Some(t) = explicit { v["base_texture_id"] = json!(t); }
    v
}
fn assert_stale(s: &mut SceneStore, req: Value) {
    let rev=s.state.rev;
    let response=apply(s,req);
    assert!(!response.ok, "stale bake succeeded: {:?}",response);
    assert_eq!(response.code, Some(ErrorCode::StaleRevision));
    assert_eq!(s.state.rev,rev);
    assert!(!s.state.textures.contains_key("baked"));
}

#[test]
fn implicit_material_color_update_conflicts() {
    let mut s=fixture(false);
    let base=s.state.rev;
    ok(&mut s,json!({"op":"update_material","id":"bound_mat","patch":{"base_color":[0.1,0.1,0.1,1.0]}}));
    assert_stale(&mut s,bake(base,None));
    let refreshed=s.state.rev;
    ok(&mut s,bake(refreshed,None));
    assert!(s.state.textures.contains_key("baked"));
}
#[test]
fn implicit_texture_update_conflicts() {
    let mut s=fixture(true);
    let base=s.state.rev;
    ok(&mut s,paint("update_texture","bound_tex",[0.3,0.8,0.2]));
    assert_stale(&mut s,bake(base,None));
}
#[test]
fn explicitly_selected_texture_update_conflicts() {
    let mut s=fixture(true);
    let base=s.state.rev;
    ok(&mut s,paint("update_texture","other_tex",[0.3,0.8,0.2]));
    assert_stale(&mut s,bake(base,Some("other_tex")));
}
#[test]
fn unrelated_material_and_texture_changes_are_disjoint() {
    let mut s=fixture(true);
    let base=s.state.rev;
    ok(&mut s,paint("update_texture","other_tex",[0.3,0.8,0.2]));
    ok(&mut s,json!({"op":"update_material","id":"other_mat","patch":{"base_color":[0.1,0.1,0.1,1.0]}}));
    ok(&mut s,bake(base,None));
    assert!(s.state.textures.contains_key("baked"));
}
#[test]
fn explicit_texture_bypasses_mesh_material_and_bound_texture() {
    let mut s=fixture(true);
    let base=s.state.rev;
    ok(&mut s,paint("update_texture","bound_tex",[0.3,0.8,0.2]));
    ok(&mut s,json!({"op":"update_material","id":"bound_mat","patch":{"base_color":[0.1,0.1,0.1,1.0]}}));
    ok(&mut s,bake(base,Some("other_tex")));
    assert!(s.state.textures.contains_key("baked"));
}

#[test]
fn implicit_bake_in_batch_conflicts() {
    let mut s = fixture(true);
    let base = s.state.rev;
    ok(&mut s, paint("update_texture", "bound_tex", [0.3, 0.8, 0.2]));
    let mut op = bake(base, None);
    op.as_object_mut().unwrap().remove("base_rev");
    assert_stale(&mut s, json!({"op":"batch","ops":[op],"base_rev":base}));
}

#[test]
fn implicit_rebinding_conflicts_even_if_new_texture_itself_is_unchanged() {
    let mut s = fixture(true);
    let base = s.state.rev;
    ok(&mut s, json!({"op":"update_material","id":"bound_mat","patch":{"texture_id":"other_tex"}}));
    assert_stale(&mut s,bake(base,None));
}
