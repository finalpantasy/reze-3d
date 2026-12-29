//! Which equal solids become one mesh.

use reze_script::{compile_shared_in, Share};
use serde_json::Value;

fn run(script: &str, share: Share) -> Vec<Value> {
    compile_shared_in(script, &[], ".".as_ref(), share, false).unwrap().commands
}
fn count(c: &[Value], op: &str) -> usize {
    c.iter().filter(|c| c["op"] == op).count()
}

const BALLS: &str = "show for i in 0..30: sphere(10cm) |> move(i*1m, 0m, 0m)";

#[test]
fn enough_equal_solids_share_and_a_cut_one_does_not() {
    let c = run(BALLS, Share::Auto);
    let copies = c.iter().find(|c| c["op"] == "batch").unwrap();
    assert_eq!(copies["ops"].as_array().unwrap().len(), 30);
    assert_eq!(count(&c, "create_mesh"), 1);
    // the last ball loses a corner and becomes its own mesh
    let cut = format!("{} \nshow (sphere(10cm) |> move(40m,0m,0m)) - (box(10cm,10cm,10cm) |> move(40m,0m,0m))", BALLS);
    assert_eq!(count(&run(&cut, Share::Auto), "create_mesh"), 2);
    assert_eq!(count(&run("show for i in 0..3: sphere(10cm) |> move(i*1m,0m,0m)", Share::Auto), "batch"), 0);
}

#[test]
fn a_part_named_by_a_command_keeps_its_one_mesh() {
    let named = format!("{BALLS}\n@ {{\"op\":\"transform_node\",\"id\":\"body\"}}");
    let c = run(&named, Share::All);
    assert_eq!((count(&c, "batch"), count(&c, "create_mesh")), (0, 1));
}

#[test]
fn draw_cost_rejects_small_savings_even_above_the_old_triangle_threshold() {
    let src = "show for i in 0..55: cylinder(1cm, 3cm, 52) |> move(i*6cm, 0m, 0m)";
    let plan = |mode, gpu| compile_shared_in(src, &[], ".".as_ref(), mode, gpu).unwrap().sharing;
    let all = plan(Share::All, false);
    assert_eq!((all.joined_draws, all.draws), (1, 55));
    assert!(all.joined_geometry_bytes > all.geometry_bytes && !all.worthwhile());
    let auto = plan(Share::Auto, false);
    assert_eq!((auto.draws, auto.joined_groups), (1, 1));
    assert_eq!(auto.geometry_bytes, auto.joined_geometry_bytes);
    let gpu = plan(Share::Auto, true);
    assert_eq!((gpu.draws, gpu.shared_groups), (1, 1));
    assert!(gpu.geometry_bytes < auto.geometry_bytes / 10 && gpu.worthwhile());
}

#[test]
fn a_large_saving_pays_for_extra_draws_and_a_remaining_joined_shape() {
    let src = format!("{BALLS}\nshow box(1m, 1m, 1m)");
    let plan = |mode| compile_shared_in(&src, &[], ".".as_ref(), mode, false).unwrap().sharing;
    let dense = plan(Share::Auto);
    assert!(dense.worthwhile() && dense.geometry_bytes < dense.joined_geometry_bytes / 10);
    assert_eq!((dense.joined_draws, dense.draws, dense.shared_groups), (1, 31, 1));
    assert_eq!(plan(Share::Off).draws, 1);
}

#[test]
fn mirrored_instances_use_two_draws() {
    let src = format!("{BALLS} |> mirror(\"x\")");
    let plan = compile_shared_in(&src, &[], ".".as_ref(), Share::Auto, true).unwrap().sharing;
    assert_eq!((plan.draws, plan.shared_groups), (2, 1));
}

#[test]
fn a_crowd_that_would_weigh_many_megabytes_is_shared_without_being_asked() {
    let src = "let b = cylinder(2cm, 5cm, 24) |> bevel(2mm, 2)\nshow for i in 0..10000: b |> move(i*6cm, 0m, 0m)";
    let auto = compile_shared_in(src, &[], ".".as_ref(), Share::Auto, false).unwrap().sharing;
    assert_eq!(auto.shared_groups, 1);
    assert!(auto.worthwhile() && auto.geometry_bytes < auto.joined_geometry_bytes / 50);
}

#[test]
fn light_repeats_are_shared_when_the_graphics_card_draws_them_together() {
    let src = "let post = cylinder(24cm, 90cm, 24) |> paint(\"#d0a020\", 0.5)\n\
               let band = cylinder(24.6cm, 8cm, 24) |> move(0m, 60cm, 0m) |> paint(\"#202020\", 0.7)\n\
               show (post + band) |> grid(10, 1, 10, 2m)";
    let plan = |gpu| compile_shared_in(src, &[], ".".as_ref(), Share::Auto, gpu).unwrap().sharing;
    assert_eq!((plan(false).shared_groups, plan(false).draws), (0, 2));
    assert_eq!((plan(true).shared_groups, plan(true).draws), (2, 2));
    assert!(plan(true).geometry_bytes * 10 < plan(true).joined_geometry_bytes);
}

#[test]
fn imported_triangles_count_their_actual_vertices_and_placements() {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let script = r#"let tile = import("core.glb")
show for i in 0..6: tile |> move(i*4m, 0m, 0m)"#;
    for file in ["core.glb", "plain.glb"] {
        let script = script.replace("core.glb", file);
        let plan = |mode, gpu| {
            let made = compile_shared_in(&script, &[], &fixtures, mode, gpu).unwrap();
            assert!(!made.commands.iter().any(|c| c.to_string().contains("~mesh_counts")));
            made.sharing
        };
        // Two material primitives. Each has three positions and one triangle.
        let bytes = 3 * 32 + 12;
        let joined = plan(Share::Auto, false);
        assert_eq!(joined.joined_geometry_bytes, 2 * 6 * bytes);
        assert_eq!((joined.shared_groups, joined.draws), (0, 2));
        let gpu = plan(Share::Auto, true);
        assert_eq!((gpu.shared_groups, gpu.draws), (2, 2));
        assert_eq!(gpu.geometry_bytes, 2 * (bytes + 6 * 40));
        assert!(gpu.worthwhile());
    }
}

#[test]
fn repeated_botanical_meshes_can_pay_for_their_own_draws() {
    let script = r#"let plant = potted_plant(0.95m, 7, "ceramic")
show for i in 0..12: plant |> move(i*1m, 0m, 0m)"#;
    let auto = compile_shared_in(script, &[], ".".as_ref(), Share::Auto, false).unwrap().sharing;
    assert!(auto.shared_groups > 0);
    assert!(auto.geometry_bytes < auto.joined_geometry_bytes);
    assert!(auto.worthwhile());
}
