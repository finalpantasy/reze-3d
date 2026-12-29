//! The words for grown shapes, from script text to commands.
use reze_script::compile;
use serde_json::Value;

fn recipe(s: &str) -> Value {
    let out = compile(s, &[]).unwrap();
    let mut r = out.iter().find(|c| c["op"] == "create_mesh").unwrap()["recipe"].clone();
    while r["op"] == "transform" {
        r = r["inner"].clone();
    }
    assert_eq!(r["op"], "organic");
    r["recipe"].clone()
}
fn error(s: &str) -> String {
    compile(s, &[]).unwrap_err()
}

#[test]
fn a_blend_collects_shapes_from_lets_loops_and_functions() {
    let r = recipe(
        r##"fn leg(x) = limb(x,0m,0m,2cm, x,20cm,0m,3cm) + (ball(3cm) |> move(x,0m,0m))
show blend(2cm, 5mm) {
  let w = 10cm
  ball(w)
  for i in 0..3: leg(i * 5cm)
  ball(1cm, 2cm, 3cm) |> tint("#ff0000") |> carve(2mm) |> mirror("x")
  ball(2cm) |> dye("#0000ff", 3mm)
} |> move(1m,0m,0m) |> paint("#ffffff")"##,
    );
    let items = r["items"].as_array().unwrap();
    assert_eq!(items.len(), 1 + 6 + 2 + 1);
    assert_eq!(r["size"], 0.005);
    assert_eq!(items[7]["mode"], "carve");
    assert_eq!(items[7]["tint"][0], 1.0);
    assert_eq!(items[8]["place"][0], -1.0);
    assert_eq!((&items[9]["mode"], &items[9]["radius"], &items[9]["tint"][2]), (&"dye".into(), &0.003.into(), &1.0.into()));
}

#[test]
fn a_stroke_after_a_move_still_lands_on_the_body() {
    let r = recipe("show blend(1cm) { ball(10cm) } |> scale(2) |> move(1m,0m,0m) |> press(1cm, 4cm, 1m,20cm,0m)");
    let place = r["items"][1]["place"].as_array().unwrap();
    assert_eq!(place[0], 0.5);
    assert_eq!(place[3], -0.5);
}

#[test]
fn a_tree_has_closed_wood_and_two_sided_leaves() {
    let out = compile(r#"show tree("broadleaf", 8m, 2)"#, &[]).unwrap();
    let meshes: Vec<&Value> = out.iter().filter(|c| c["op"] == "create_mesh").collect();
    assert_eq!(meshes.len(), 2);
    assert!(meshes[0]["closed"].is_null());
    assert_eq!(meshes[1]["closed"], false);
    let leaf = out.iter().find(|c| c["id"] == meshes[1]["material_id"]).unwrap();
    assert_eq!(leaf["double_sided"], true);
}

#[test]
fn mistakes_say_how_to_fix_them() {
    assert!(error("show blend(1cm) { box(1m,1m,1m) }").contains("a blend holds ball"));
    assert!(error("show ball(1m)").contains("go inside blend"));
    assert!(error("show blend(1cm) { limb(0m,0m,0m) }").contains("x, y, z, radius for each point"));
    assert!(error("show blend(1cm) { ball(2) }").contains("should be a length"));
    assert!(error("show box(1m,1m,1m) |> press(1cm,2cm, 0m,0m,0m)").contains("works on a blend"));
    assert!(error(r#"show tree("oak", 3m)"#).contains("try broadleaf"));
    assert!(error("show blend(1cm)").contains("blend looks like"));
    assert!(error(r##"show blend(1cm) { ball(2cm) |> paint("#ffffff") }"##).contains("inside a blend is tint"));
}
