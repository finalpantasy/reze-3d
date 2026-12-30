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

// A placement on baked float positions costs several micrometres at 64 m.
// The child can carry that translation without changing its parent's pivot.
#[test]
fn a_distant_bevel_stays_local_under_every_sharing_policy() {
    let script = "show box(16cm,18cm,48cm) |> bevel(0.02mm,4) |> move(64m,64m,64m)";
    for mode in [Share::Off, Share::Auto, Share::All] {
        let commands = parts(script, mode);
        let child = commands.iter().find(|c| c["parent"] == "body").unwrap();
        assert_eq!(child["translation"], json!([64.,64.,64.]));
        let mesh = commands.iter().find(|c| c["op"] == "create_mesh").unwrap();
        assert_eq!(mesh["recipe"]["op"], "bevel");
        assert_eq!(child["mesh_id"], mesh["id"]);
    }
}

#[test]
fn distant_reuse_keeps_world_placement_and_parent_pivots() {
    let script = "let shell = box(16cm,18cm,48cm) |> bevel(0.02mm,4)
part right at (62m,0m,0m) = shell |> move(64m,0m,0m)
part left at (-61m,0m,0m) = shell |> move(-64m,0m,0m)";
    for mode in [Share::Off, Share::Auto, Share::All] {
        let commands = parts(script, mode);
        let child = |part: &str| commands.iter().find(|c| c["parent"] == part).unwrap();
        assert_eq!(child("right")["translation"], json!([2.,0.,0.]));
        assert_eq!(child("left")["translation"], json!([-3.,0.,0.]));
        assert_eq!(meshes(&commands), if mode == Share::Off { 2 } else { 1 });
        for c in commands.iter().filter(|c| c["op"] == "create_mesh") {
            assert_eq!(c["recipe"]["op"], "bevel");
        }
    }
}

#[test]
fn far_translation_does_not_change_local_rotation_or_scale() {
    let local = "show box(16cm,18cm,48cm) |> bevel(0.02mm,4) |> rotate_y(34deg) |> scale(2)";
    let far = format!("{local} |> move(-256m,128m,32m)");
    let recipe = |s| parts(s, Share::Off).into_iter().find(|c| c["op"] == "create_mesh").unwrap();
    assert_eq!(recipe(&far), recipe(local));
}

#[test]
fn a_joined_pair_keeps_fractional_offsets_and_separated_axes() {
    let script = "let r = box(16cm,18cm,48cm) |> bevel(0.02mm,4)
show (r |> move(64.00123m,-12m,0m)) + (r |> move(64.4m,12m,0m))";
    let commands = parts(script, Share::Off);
    let mesh = commands.iter().find(|c| c["op"] == "create_mesh").unwrap();
    let node = commands.iter().find(|c| c["parent"] == "body").unwrap();
    let ops = &mesh["recipe"]["ops"];
    assert_eq!(node["translation"], json!([64.,0.,0.]));
    assert_eq!(ops[0]["translation"], json!([0.00123,-12.,0.]));
    assert_eq!(ops[1]["translation"], json!([0.4,12.,0.]));
}

#[test]
fn commands_referencing_the_mesh_still_get_its_authored_space() {
    let script = r#"part p = box(16cm,18cm,48cm) |> move(64m,0m,0m)
@ {"op":"create_node","id":"copy","mesh_id":"p_unpainted"}"#;
    let commands = parts(script, Share::All);
    let mesh = commands.iter().find(|c| c["op"] == "create_mesh").unwrap();
    assert_eq!(mesh["recipe"]["translation"], json!([64.,0.,0.]));
}

#[test]
fn a_part_centered_on_a_fractional_pivot_keeps_its_local_frame() {
    let script = "part base at (2m,3m,4m) = box(30cm,30cm,30cm) |> move(2m,3m,4m)
part panel at (5m,8.125m,64.5m) on base = box(16cm,18cm,48cm) |> bevel(0.02mm,4) |> move(5m,8.125m,64.5m)";
    let commands = parts(script, Share::Auto);
    let panel = commands.iter().find(|c| c["id"] == "panel").unwrap();
    assert_eq!(panel["translation"], json!([3.,5.125,60.5]));
    let child = commands.iter().find(|c| c["parent"] == "panel").unwrap();
    assert_eq!(child["translation"], json!([0.,0.,0.]));
    let mesh = commands.iter().find(|c| c["op"] == "create_mesh" && c["id"] == child["mesh_id"]).unwrap();
    assert_eq!(mesh["recipe"]["op"], "bevel");
}
