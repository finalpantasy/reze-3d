//! The ready parts in fasteners, pipes, machine, vehicle, house and masonry: every one built at two sizes.
//! `docs/parts/parts.txt` lists them, one line each: `call | call at another size`.

use glam::DVec3 as V;
use reze_geom::eval_geom_op;
use reze_script::{compile, compile_shared_in, library, Share};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

const LIST: &str = include_str!("../../../docs/parts/parts.txt");
const FILES: [&str; 6] = ["fasteners", "pipes", "machine", "vehicle", "house", "masonry"];

struct Made {
    size: V,
    triangles: usize,
}

/// Builds one call and checks that every mesh is closed and the right way out.
fn make(call: &str) -> Made {
    let out = compile(&format!("use \"parts\"\nshow {call}"), &[]).unwrap_or_else(|e| panic!("{call}: {e}"));
    let nodes: HashMap<&str, V> = out
        .iter()
        .filter(|c| c["op"] == "create_node")
        .map(|n| (n["id"].as_str().unwrap(), V::from_array([0, 1, 2].map(|k| n["translation"][k].as_f64().unwrap_or(0.0)))))
        .collect();
    let (mut lo, mut hi, mut triangles) = (V::INFINITY, V::NEG_INFINITY, 0);
    for c in out.iter().filter(|c| c["op"] == "create_mesh") {
        let id = c["id"].as_str().unwrap();
        let (m, _) = eval_geom_op(&serde_json::from_value(c["recipe"].clone()).unwrap(), true).unwrap_or_else(|e| panic!("{call}: {}", e.message));
        assert_eq!(open_edges(&m), 0, "{call}: {id} is not closed");
        assert!(m.signed_volume() > 0.0, "{call}: {id} is inside out");
        let at = nodes.iter().filter(|(n, _)| id.starts_with(&format!("{n}_"))).max_by_key(|(n, _)| n.len()).map_or(V::ZERO, |(_, t)| *t);
        for p in &m.positions {
            let p = V::from_array(p.map(f64::from)) + at;
            (lo, hi) = (lo.min(p), hi.max(p));
        }
        triangles += m.indices.len();
    }
    assert!(triangles > 0, "{call} is empty");
    Made { size: hi - lo, triangles }
}

fn open_edges(m: &reze_types::MeshData) -> usize {
    let key = |i: u32| m.positions[i as usize].map(|x| (x as f64 * 1e6).round() as i64);
    let mut edges = HashMap::new();
    for t in &m.indices {
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            if a != b {
                *edges.entry((a.min(b), a.max(b))).or_insert(0i32) += if a < b { 1 } else { -1 };
            }
        }
    }
    edges.values().filter(|n| **n != 0).count()
}

fn calls() -> Vec<(&'static str, &'static str)> {
    LIST.lines().filter(|l| !l.is_empty()).map(|l| l.split_once('|').expect("two calls on a line")).collect()
}
fn name(call: &str) -> &str {
    call.split('(').next().unwrap()
}

#[test]
fn every_part_is_closed_at_two_sizes_and_cheaper_with_less_detail() {
    for (one, two) in calls() {
        let (a, b) = (make(one), make(two));
        // screw_coupling has one real size; its second line only asks for more detail
        assert!((a.size - b.size).length() > 1e-3 || name(one) == "screw_coupling", "{one} and {two} are the same size");
        let all = one.strip_suffix(')').unwrap();
        let low = make(&format!("{all}{}detail: 0.5)", if all.ends_with('(') { "" } else { ", " }));
        assert!(low.triangles <= a.triangles, "{one}: {} triangles at half detail, {} at full", low.triangles, a.triangles);
        assert!((low.size - a.size).abs().max_element() < a.size.max_element() * 0.06, "{one}: half detail changes the size from {} to {}", a.size, low.size);
        assert!(a.triangles < 13_000, "{one}: {} triangles", a.triangles);
    }
}

#[test]
fn every_part_is_on_the_list_and_every_line_is_a_part() {
    let help = library();
    let mut listed = HashSet::new();
    for file in FILES {
        let section = help.split(&format!("\n{file}\n")).nth(1).unwrap_or_else(|| panic!("no {file} in the help"));
        listed.extend(section.lines().take_while(|l| !l.is_empty()).map(|l| name(l.trim())));
    }
    let tested: HashSet<&str> = calls().iter().map(|(a, _)| name(a)).collect();
    // helpers with a help line that give a number or a piece of another part
    let extra: HashSet<&str> = listed.difference(&tested).copied().collect();
    assert!(tested.is_subset(&listed), "no help line for {:?}", tested.difference(&listed));
    assert!(extra.iter().all(|n| ["gear_gap", "sprocket_radius", "sprocket_track", "sprocket_turn", "ram_shut", "toggle_latch_pin", "panel_door_pin", "lamp_pod", "front_at"].contains(n)), "no test for {extra:?}");
}

/// Sizes from the standards and makers' tables named in `docs/parts.md`, in millimeters.
#[test]
fn sizes_are_the_real_ones() {
    for (call, axis, want) in [
        ("hex_bolt(12mm, 40mm)", 'y', 50.0),        // ISO 4014 head 7.5, ISO 7089 washer 2.5
        ("hex_nut(12mm)", 'y', 10.8),               // ISO 4032
        ("flat_washer(12mm)", 'x', 24.0),           // ISO 7089
        ("pipe_flange(50mm)", 'x', 165.0),          // EN 1092-1 PN 16
        ("pipe_flange(100mm)", 'x', 220.0),
        ("truck_tyre()", 'y', 1044.0),              // 295/80 R22.5
        ("car_tyre()", 'y', 632.0),                 // 205/55 R16
        ("spur_gear(2mm, 20)", 'x', 44.0),          // module 2: 20 teeth and two addenda
    ] {
        let s = make(call).size * 1000.0;
        let got = match axis { 'x' => s.x, 'y' => s.y, _ => s.z };
        assert!((got - want).abs() < want * 0.012, "{call}: {axis} is {got:.2} mm, not {want} (size {s})");
    }
}

/// The same bolt four times is stored once: four of them add no triangles to the file.
#[test]
fn repeated_parts_share_their_meshes() {
    let stored = |s: &str| -> usize {
        let c = compile_shared_in(&format!("use \"parts\"\n{s}"), &[], Path::new("."), Share::All, true).unwrap();
        let meshes = c.commands.iter().filter(|c| c["op"] == "create_mesh");
        meshes.map(|c| eval_geom_op(&serde_json::from_value(c["recipe"].clone()).unwrap(), true).unwrap().0.indices.len()).sum()
    };
    for part in ["hex_bolt()", "stud_nut()", "truck_tyre()", "louvre_vent()"] {
        let one = stored(&format!("show {part}"));
        let four = stored(&format!("show for i in 0..4: {part} |> move(i*3m, 0m, 0m)"));
        assert!(four <= one, "{part}: {one} triangles stored for one, {four} for four");
    }
}

/// Values that must not depend on how a part is drawn.
fn value(x: &str) -> f64 {
    let out = compile(&format!("use \"parts\"\nshow box(1m, 100m + {x}, 1m)"), &[]).unwrap_or_else(|e| panic!("{x}: {e}"));
    out.iter().find(|c: &&Value| c["op"] == "create_mesh").unwrap()["recipe"]["h"].as_f64().unwrap() - 100.0
}

#[test]
fn gears_and_chains_line_up() {
    // module 2, 20 and 31 teeth: axles (20 + 31) * 2 / 2 apart
    assert!((value("gear_gap(2mm, 20, 31)") - 0.051).abs() < 1e-6);
    // pitch radius = pitch / (2 sin(180 / teeth))
    assert!((value("sprocket_radius(12.7mm, 19)") - 0.0127 / 2.0 / (std::f64::consts::PI / 19.0).sin()).abs() < 1e-5);
}

/// The outer rear wheel of a pair is dished the other way, so both signs of `bulge` must cut cleanly.
#[test]
fn truck_disc_builds_dished_either_way() {
    for bulge in ["-13cm", "-6cm", "6cm", "13cm"] {
        make(&format!("disc_wheel(bulge: {bulge})"));
    }
}

/// The recipe of `reze guide headlamp`: the cover follows the body, the bowls face straight ahead behind it.
#[test]
fn a_lamp_pod_follows_the_body_and_its_bowls_face_ahead() {
    let page = include_str!("../../../docs/headlamp.md");
    let script = page.split("```").nth(1).unwrap();
    let out = compile(script, &[]).unwrap_or_else(|e| panic!("{e}"));
    let named = |part: &str, look: &str| -> Vec<[(V, V); 3]> {
        let ids = out.iter().filter(|c| c["op"] == "create_mesh" && c["id"].as_str().unwrap().starts_with(&format!("{part}_{look}")));
        ids.flat_map(|c| {
            let (m, _) = eval_geom_op(&serde_json::from_value(c["recipe"].clone()).unwrap(), true).unwrap();
            assert_eq!(open_edges(&m), 0, "{} is not closed", c["id"]);
            let v = |i: u32| (V::from_array(m.positions[i as usize].map(f64::from)), V::from_array(m.normals[i as usize].map(f64::from)));
            m.indices.iter().map(|t| t.map(v)).collect::<Vec<_>>()
        })
        .collect()
    };
    let cover = named("pod", "glass");
    assert!(!cover.is_empty());
    for (part, x, y) in [("bowl_1", 0.57, 0.0), ("bowl_2", 0.74, 0.02)] {
        let bowl: Vec<V> = named(part, "paint").iter().flatten().map(|c| c.0).collect();
        // a round thing whose axis is not z is not round seen from the front, and thicker
        let axis = V::new(x, y, 0.0);
        let (lo, hi) = bowl.iter().fold((V::INFINITY, V::NEG_INFINITY), |b, p| (b.0.min(*p - axis), b.1.max(*p - axis)));
        assert!((lo.truncate() + hi.truncate()).length() < 1e-5 && (hi.x - 0.063).abs() < 1e-5 && (hi.y - 0.063).abs() < 1e-5, "{part}: {lo} to {hi}");
        assert!((hi.z - lo.z - 0.034).abs() < 1e-5, "{part} is tilted: {} deep", hi.z - lo.z);
        // room between each point of the bowl and the back of the cover before it
        let (mut room, mut lean) = (f64::INFINITY, 0.0f64);
        for p in &bowl {
            let mut above = f64::INFINITY;
            for t in &cover {
                let [a, b, c] = t.map(|c| c.0);
                let n = (b - a).cross(c - a);
                let inside = |a: V, b: V| (b - a).truncate().perp_dot((*p - a).truncate()) * n.z.signum() >= 0.0;
                if n.z.abs() > 1e-12 && inside(a, b) && inside(b, c) && inside(c, a) {
                    above = above.min((a - *p).dot(n) / n.z);
                    if n.z > 0.0 {
                        lean = lean.max(n.normalize().angle_between(V::Z).to_degrees());
                    }
                }
            }
            assert!(above.is_finite(), "{part}: no cover in front of {p}");
            room = room.min(above);
        }
        println!("{part}: {:.1} mm behind the cover, which leans up to {lean:.0} deg", room * 1e3);
        assert!(room > 0.002, "{part} is only {room} m behind the cover");
        assert!(part == "bowl_1" || lean > 20.0, "the cover is not curved here: {lean}");
    }
}
