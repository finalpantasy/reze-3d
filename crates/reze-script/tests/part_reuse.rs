//! Identical geometry on separate lines keeps each named part and its pose.
use reze_script::{compile_shared_in, Share};
use serde_json::{json, Value};

fn parts(script: &str, share: Share) -> Vec<Value> {
    compile_shared_in(script, &[], ".".as_ref(), share, false)
        .unwrap()
        .commands
}

fn meshes(commands: &[Value]) -> usize {
    commands.iter().filter(|c| c["op"] == "create_mesh").count()
}

#[test]
fn separately_written_posts_keep_their_names_and_share_one_mesh() {
    let script = r##"part left = box(20cm,60cm,20cm) |> move(-1m,0m,0m) |> paint("#a83b27")
part right = box(20cm,60cm,20cm) |> move(1m,0m,0m) |> paint("#a83b27")"##;
    for mode in [Share::Auto, Share::All] {
        let commands = parts(script, mode);
        assert_eq!(meshes(&commands), 1, "{commands:?}");
        let child = |parent: &str| commands.iter().find(|c| c["parent"] == parent).unwrap();
        assert_ne!(child("left")["id"], child("right")["id"]);
        assert_eq!(child("left")["mesh_id"], child("right")["mesh_id"]);
        assert_eq!(child("right")["translation"], json!([2., 0., 0.]));
    }
    assert_eq!(meshes(&parts(script, Share::Off)), 2);
}

#[test]
fn shared_bodies_still_require_the_same_geometry_and_paint() {
    let script = r##"part first = box(1m, 1m, 1m) |> paint("#a83b27")
part bigger = box(1m, 1m, 1m) |> scale(1.000002, 1, 1) |> paint("#a83b27")
part thinner = box(1m, 1m, 99cm) |> paint("#a83b27")
part blue = box(1m, 1m, 1m) |> paint("#276392")"##;
    assert_eq!(meshes(&parts(script, Share::Auto)), 4);
    let pair = "part a = box(1m,1m,1m) + (box(1m,1m,1m) |> move(2m,0m,0m))
part b = box(1m,1m,1m) + (box(1m,1m,1m) |> move(2.000002m,0m,0m))";
    assert_eq!(meshes(&parts(pair, Share::Auto)), 2);
    assert_eq!(
        meshes(&parts(&pair.replace("2.000002m", "2m"), Share::Auto)),
        1
    );
}

#[test]
fn a_command_target_keeps_its_own_mesh() {
    let script = r##"part a = box(1m,1m,1m) |> paint("#a83b27")
part b = box(1m,1m,1m) |> paint("#a83b27")
@ {"op":"create_node","id":"c","mesh_id":"b_paint"}"##;
    assert_eq!(meshes(&parts(script, Share::All)), 2);
}
