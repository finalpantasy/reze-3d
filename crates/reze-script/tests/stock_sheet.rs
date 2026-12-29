//! Strips cut from a textured import, and `max_triangles` on shapes no `detail` can make lighter.

use reze_protocol::parse_wire_request;
use reze_scene::SceneStore;
use reze_script::{budget, compile_in, compile_shared_in, Compiled, Share};
use serde_json::{json, Value};
use std::cell::Cell;
use std::path::Path;

/// Every mesh a recipe holds, and whether a slice still waits for the build.
fn meshes<'a>(v: &'a Value, waits: bool, out: &mut Vec<(&'a Value, bool)>) {
    match v {
        Value::Object(o) => {
            if o.get("op").is_some_and(|op| op == "raw_mesh") {
                out.push((&o["mesh"], waits));
            }
            let waits = waits || o.get("kind").is_some_and(|k| k == "slice");
            o.values().for_each(|v| meshes(v, waits, out));
        }
        Value::Array(a) => a.iter().for_each(|v| meshes(v, waits, out)),
        _ => {}
    }
}

fn compiled(source: &str, dir: &Path) -> Compiled {
    compile_shared_in(source, &[], dir, Share::Off, false).unwrap()
}

fn built(made: &Compiled) -> SceneStore {
    let mut store = SceneStore::new();
    for c in &made.commands {
        let r = store.apply_wire(parse_wire_request(&c.to_string()).unwrap());
        assert!(r.ok, "{:?}", r.message);
    }
    store
}

#[test]
fn a_strip_of_a_textured_sheet_leaves_the_rest_of_the_sheet_behind() {
    let dir = std::env::temp_dir().join(format!("reze-stock-sheet-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // eight painted posts 1 m apart, and balls with another paint beside the last ones only
    let sheet = "fn worn(s, c) = s |> paint(c, 0.6) |> coat(ramp(\"up\", 6cm, 0cm), paint(\"#000000\", 0.9)) |> res(256)\n\
                 show (for i in 0..8: box(20cm, 1m, 20cm) |> move(i*1m, 0m, 0m)) |> worn(\"#a3a294\")\n\
                 show (for i in 5..8: sphere(20cm) |> move(i*1m, 1m, 0m)) |> worn(\"#b04020\")\n";
    let glb = dir.join("sheet.glb");
    let r = built(&compiled(sheet, &dir)).apply_wire(parse_wire_request(&json!({"op": "export_glb", "path": glb}).to_string()).unwrap());
    assert!(r.ok, "{:?}", r.message);

    let strips = compiled(
        "let post = import(\"sheet.glb\") |> slice(\"+x\", 1.5m) |> slice(\"-x\", 2.5m)\n\
         show for i in 0..20: post |> move(0m, 0m, i*1m)\n",
        &dir,
    );
    std::fs::remove_dir_all(&dir).unwrap();
    let all = Value::from(strips.commands.clone());
    let mut found = Vec::new();
    meshes(&all, false, &mut found);
    assert!(!found.is_empty());
    for (m, waits) in found {
        assert!(!waits, "the cut is already made, and the balls it misses are gone");
        for p in m["positions"].as_array().unwrap() {
            assert!((1.5..=2.5).contains(&p[0].as_f64().unwrap()), "{p} is not in the strip");
        }
    }
    // it builds though the sheet is gone
    assert_eq!(built(&strips).stats().total_triangles, 20 * 12);
}

/// Tries `max_triangles` makes with `count` for the triangles of a version, and what it says.
fn tries(source: &str, target: usize, count: impl Fn(&Compiled) -> usize) -> (usize, String) {
    let made = compile_in(source, &[], Path::new(".")).unwrap();
    let n = Cell::new(0);
    let made = budget::fit(source, (&[], Path::new("."), (Share::Off, false, false)), made, target, |c| {
        n.set(n.get() + 1);
        Some(count(c))
    });
    (n.get(), made.notes.join("\n"))
}

#[test]
fn a_target_out_of_reach_is_given_up_after_the_coarsest_try() {
    let (n, said) = tries("show box(1m, 1m, 1m)\n", 5, |_| 12);
    assert_eq!(n, 1, "detail changes nothing on a box");
    assert!(said.contains("it has 12, 7 over, and coarser curves do not make it less"), "{said}");

    let (n, said) = tries("show sphere(1m)\n", 5, |c| c.commands[0].to_string().len() + 100);
    assert_eq!(n, 2, "as it is, and as coarse as it gets");
    assert!(said.contains("over, and coarser curves"), "{said}");
}

#[test]
fn a_piece_of_a_sheet_comes_to_the_middle_at_the_size_asked_for() {
    let made = compile_in(
        "use \"sheet\"\nlet sheet = (box(20cm, 60cm, 10cm) |> move(1m, 40cm, 0m)) + (sphere(20cm) |> move(3m, 0m, 0m))\n\
         let post = sheet |> sheet_piece(50cm, 150cm) |> sized(10cm, 3m, 5cm)\nshow post\n\
         print size = size(post)\nprint middle = center(post)\n",
        &[],
        Path::new("."),
    )
    .unwrap();
    assert_eq!(made.printed, ["line 5: size = [10cm, 3m, 5cm]", "line 6: middle = [0mm, 0mm, 0mm]"]);
}
