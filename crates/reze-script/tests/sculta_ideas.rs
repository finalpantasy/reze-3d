//! `wrap_on`, the gears and height fields.

use reze_geom::eval_geom_op;
use reze_script::{compile, compile_in};
use reze_types::MeshData;
use serde_json::Value;


fn meshes(commands: &[Value]) -> Vec<MeshData> {
    commands
        .iter()
        .filter(|c| c["op"] == "create_mesh")
        .map(|c| eval_geom_op(&serde_json::from_value(c["recipe"].clone()).unwrap(), true).unwrap_or_else(|e| panic!("{}", e.message)).0)
        .collect()
}

fn built(source: &str) -> Vec<MeshData> {
    meshes(&compile(source, &[]).unwrap_or_else(|e| panic!("{source}: {e}")))
}

fn fails(source: &str) -> String {
    match compile(source, &[]) {
        Err(e) => e,
        Ok(c) => c
            .iter()
            .filter(|c| c["op"] == "create_mesh")
            .find_map(|c| eval_geom_op(&serde_json::from_value(c["recipe"].clone()).unwrap(), true).err())
            .unwrap_or_else(|| panic!("{source} did not fail"))
            .message,
    }
}

#[test]
fn a_flat_bar_follows_a_cylinder() {
    for (side, call) in [("front", "\"+z\""), ("round", "\"around\"")] {
        let m = built(&format!("show box(30mm, 4mm, 1mm) |> move(0mm, 20mm, 0.5mm) |> wrap_on(cylinder(20mm, 40mm, 128), {call})"));
        for p in &m[0].positions {
            let r = (p[0] * p[0] + p[2] * p[2]).sqrt();
            assert!((0.0199..0.0212).contains(&r), "{side}: a point is {r} m from the axis");
        }
    }
}

#[test]
fn wrap_on_says_what_is_wrong() {
    let e = fails("show box(80mm, 4mm, 1mm) |> move(0mm, 20mm, 0mm) |> wrap_on(cylinder(20mm, 40mm), \"+z\")");
    assert!(e.contains("miss the body"), "{e}");
    let e = fails("show box(200mm, 4mm, 1mm) |> move(0mm, 20mm, 0mm) |> wrap_on(cylinder(20mm, 40mm), \"around\")");
    assert!(e.contains("overlap itself"), "{e}");
    let e = fails("show box(1cm, 1cm, 1cm) |> wrap_on(box(1mm, 1mm, 1mm), \"+z\")");
    assert!(e.contains("miss the body"), "{e}");
    let e = fails("show box(1cm, 1cm, 1cm) |> wrap_on(box(1m, 1m, 1m))");
    assert!(e.contains("side"), "{e}");
}

#[test]
fn every_gear_builds_closed() {
    for call in [
        "helical_gear()",
        "helical_gear(herringbone: 1)",
        "ring_gear()",
        "ring_gear(helix: 20deg)",
        "bevel_gear()",
        "bevel_gear(2mm, 12, 36, mesh: 1)",
        "worm()",
        "worm(starts: 3, bore: 6mm)",
    ] {
        for m in built(&format!("use \"gears\"\nshow {call}")) {
            assert!(open_edges(&m) == 0, "{call} is open");
            assert!(m.signed_volume() > 0.0, "{call} is inside out");
            assert!(m.indices.len() < 60_000, "{call}: {} triangles", m.indices.len());
        }
    }
    assert!(fails("use \"gears\"\nshow worm(5mm, 10mm)").contains("2.5 x module"));
}

#[test]
fn a_height_file_becomes_a_solid() {
    let dir = &std::env::temp_dir().join("reze-height-grid-test");
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("hill.asc"), "ncols 3\nnrows 2\ncellsize 10\nNODATA_value -9\n5 5 5\n5 15 -9\n").unwrap();
    std::fs::write(dir.join("bad.txt"), "1 2\n3 x\n").unwrap();
    let out = compile_in("show height_grid(\"hill.asc\", 200mm)", &[], dir).unwrap();
    let m = &meshes(&out.commands)[0];
    assert!(open_edges(m) == 0 && m.signed_volume() > 0.0);
    // 10 m of height at 100 mm per 10 m cell, on a base of 2% of the width
    let (lo, hi) = m.bounds();
    assert!(lo[1].abs() < 1e-6 && (hi[1] - 0.104).abs() < 1e-6, "{lo:?} {hi:?}");
    assert!((hi[0] - lo[0] - 0.2).abs() < 1e-6 && (hi[2] - lo[2] - 0.1).abs() < 1e-6);
    for (call, want) in [("height_grid(\"bad.txt\", 1m, 1m)", "line 2"), ("height_grid(\"none.asc\", 1m)", "cannot open")] {
        let e = compile_in(&format!("show {call}"), &[], dir).err().unwrap();
        assert!(e.contains(want), "{e}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

fn open_edges(m: &reze_types::MeshData) -> usize {
    let key = |i: u32| m.positions[i as usize].map(|x| (x as f64 * 1e6).round() as i64);
    let mut edges = std::collections::HashMap::new();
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

fn land(args: &str) -> MeshData {
    let mut meshes = built(&format!("show terrain({args})"));
    assert_eq!(meshes.len(), 1);
    let m = meshes.pop().unwrap();
    assert_eq!(open_edges(&m), 0);
    assert!(m.signed_volume() > 0.0);
    assert!(m.normals.iter().all(|n| (glam::Vec3::from_array(*n).length() - 1.0).abs() < 1e-5));
    m
}

#[test]
fn terrain_keeps_a_level_pad_at_both_budgets() {
    let args = "42m, 6m, 34m, seed: 17, pad: [21m, 25cm, 18m], x: 1m, z: -2m, falloff: 4m";
    for (cells, budget) in [(20, 1_300), (48, 5_000)] {
        let m = land(&format!("{args}, cells: {cells}"));
        assert!(m.indices.len() <= budget, "{}", m.indices.len());
        let (lo, hi) = m.bounds();
        assert_eq!([lo[0], lo[2], hi[0], hi[2]], [-21.0, -17.0, 21.0, 17.0]);
        let mut corners = 0;
        for (&[x, y, z], &n) in m.positions.iter().zip(&m.normals) {
            let (dx, dz) = ((x - 1.0).abs(), (z + 2.0).abs());
            if dx <= 10.5 && dz <= 9.0 && n[1] > 0.0 {
                assert_eq!((y, n), (0.25, [0.0, 1.0, 0.0]));
                corners += usize::from(dx == 10.5 && dz == 9.0);
            }
        }
        assert_eq!(corners, 4);
    }
    let placed = format!("let ground = terrain({args})\nshow box(21m, 1m, 18m) |> move(x: 1m, z: -2m) |> rest_on(ground)");
    let (lo, hi) = built(&placed)[0].bounds();
    assert!((lo[1] - 0.25).abs() < 1e-5 && (hi[1] - 1.25).abs() < 1e-5, "{lo:?} {hi:?}");
}

#[test]
fn terrain_grades_the_edges_and_keeps_a_road_flat_through_the_rim() {
    let road = land("12m, 0m, 8m, cells: 4, pad: [4m, 1m, 8m], falloff: 3m");
    // Even this sparse grid has two intermediate samples on the cubic shoulder.
    for (x, y) in [(0.0, 1.0), (2.0, 1.0), (3.0, 20.0 / 27.0), (4.0, 7.0 / 27.0), (5.0, 0.0)] {
        for z in [-4.0, 4.0] {
            assert!(road.positions.iter().any(|&[a, b, c]| a == x && (b - y).abs() < 1e-6 && c == z), "at {x}, {z}");
        }
    }
    let cut = land("10m, 1m, 8m, cells: 4, pad: [10m, -2m, 8m]");
    let (lo, hi) = cut.bounds();
    assert!(lo[1] < -2.0 && hi[1] == -2.0);
}

#[test]
fn terrain_is_seeded_and_vertex_colors_do_not_subdivide_it() {
    let a = land("14m, 2m, 10m, cells: 16, seed: 99");
    let b = land("14m, 2m, 10m, cells: 16, seed: 99, grass: \"#92ac57\", soil: \"#92593c\"");
    let c = land("14m, 2m, 10m, cells: 16, seed: 100");
    assert_eq!(a.positions, b.positions);
    assert_eq!(a.indices, b.indices);
    assert_ne!(a.positions, c.positions);
    assert!(a.colors.is_empty());
    assert_eq!(b.colors.len(), b.positions.len());
    assert!(b.colors.iter().all(|rgba| rgba.iter().all(|channel| (0.0..=1.0).contains(channel))));
    assert!(b.colors.iter().any(|&rgba| rgba != b.colors[0]));
}

#[test]
fn terrain_rejects_bad_sizes_and_unbounded_counts() {
    for (args, want) in [
        ("0m, 1m, 1m", "positive"),
        ("2m, -1m, 1m", "height"),
        ("4m, 1m, 4m, seed: 1.1", "seed"),
        ("4m, 1m, 4m, cells: 9999999", "cells"),
        ("4m, 1m, 4m, cells: 3.5", "cells"),
        ("4m, 1m, 4m, x: 1m", "need a pad"),
        ("4m, 1m, 4m, pad: [4m, 1m, 4m], z: 1cm", "fit"),
        ("4m, 1m, 4m, pad: [0m, 1m, 4m]", "positive"),
        ("4m, 1m, 4m, pad: [3m, 1m, 4m], falloff: 0m", "falloff"),
        ("4m, 1m, 4m, soil: \"brown\"", "color"),
    ] {
        let e = fails(&format!("show terrain({args})"));
        assert!(e.contains(want), "{args}: {e}");
    }
}

#[test]
fn terrain_examples_fit_their_triangle_budgets() {
    for (source, budget) in [
        (include_str!("../../../docs/terrain/site.rz"), 5_000),
        (include_str!("../../../docs/terrain/pass.rz"), 10_000),
    ] {
        let triangles: usize = built(source).iter().map(|m| m.indices.len()).sum();
        assert!((1..=budget).contains(&triangles), "{triangles} triangles, budget {budget}");
    }
}
