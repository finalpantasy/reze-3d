//! Applying a tile should be able to keep a mesh's own UV islands.
use reze_script::{compile, compile_shared_in, Share};
use serde_json::Value;
use std::path::Path;

const STRIP: &str = r#"
let arc = route([0m,0m,0m], [0m,0m,15cm], [3cm,0m,24cm], [14cm,0m,30cm], [21cm,0m,31cm])
let belt = sweep(arc, [[-3cm,-2mm], [3cm,-2mm], [3cm,2mm], [-3cm,2mm]])
"#;

fn build(look: &str) -> reze_scene::SceneStore {
    let commands = compile(&format!("{STRIP}\nshow belt |> {look}"), &[]).unwrap();
    let mut store = reze_scene::SceneStore::new();
    for c in commands {
        let r = store.apply_wire(reze_protocol::parse_wire_request(&c.to_string()).unwrap());
        assert!(r.ok, "{:?}\n{c}", r.message);
    }
    store
}

#[test]
fn following_a_bend_preserves_the_entire_original_stream_and_its_seam() {
    let plain = build(r##"paint("#863125")"##);
    let native = build(r##"texture_uv("cloth", 128mm, "#863125") |> res(256)"##);
    let before = &plain.state.meshes.values().next().unwrap().data;
    let after = &native.state.meshes.values().next().unwrap().data;
    assert_eq!(before.positions, after.positions);
    assert_eq!(before.indices, after.indices);
    assert_eq!(before.normals, after.normals);
    assert_eq!(before.uvs, after.uvs);
    assert_eq!(before.uvs1, after.uvs1);
    assert_eq!(before.tangents, after.tangents);
    assert_eq!(before.mat_slots, after.mat_slots);
    // V advances in perimeter units. The first and last corner meet at the seam.
    // Weighted normals can split corners and change their order in the stream.
    let edge = |u: f32| {
        after
            .uvs
            .iter()
            .zip(&after.positions)
            .filter(|(uv, _)| uv[0] == u)
            .map(|(uv, p)| (uv[1].to_bits(), p.map(f32::to_bits)))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let seam = edge(0.0);
    assert!(seam.iter().any(|&(v, _)| f32::from_bits(v) == 0.0));
    assert!(seam.iter().any(|&(v, _)| f32::from_bits(v) > 2.0));
    assert_eq!(seam, edge(1.0));
    let projected = build(r##"texture("cloth", 128mm, "#863125") |> res(256)"##);
    assert_ne!(
        after.uvs,
        projected.state.meshes.values().next().unwrap().data.uvs
    );
}

// Follow the actual bindings, including nodes that reuse another part's mesh.
fn mesh_for<'a>(all: &'a [Value], part: &str) -> &'a Value {
    let node = all
        .iter()
        .find(|c| c["op"] == "create_node" && c["parent"] == part && c["mesh_id"].is_string())
        .unwrap();
    all.iter()
        .find(|c| c["op"] == "create_mesh" && c["id"] == node["mesh_id"])
        .unwrap()
}

fn tile_for<'a>(all: &'a [Value], part: &str) -> &'a Value {
    let mesh = mesh_for(all, part);
    let material = all
        .iter()
        .find(|c| c["op"] == "create_material" && c["id"] == mesh["material_id"])
        .unwrap();
    all.iter()
        .find(|c| c["op"] == "create_texture" && c["id"] == material["texture_id"])
        .unwrap()
}

#[test]
fn native_tiles_share_with_each_other_but_never_grow_to_fit_projected_parts() {
    let strips = r#"
part short = belt |> texture_uv("cloth", 128mm)
part copy = belt |> move(1m,0m,0m) |> texture_uv("cloth", repeat: 128mm)
part coarse = belt |> move(2m,0m,0m) |> texture_uv("cloth", 128.2mm)"#;
    let wall = r#"part wall = box(1m,1m,1m) |> texture("cloth", 128mm)"#;
    for (first, second) in [(strips, wall), (wall, strips)] {
        let src = format!("{STRIP}\n{first}\n{second}\n");
        for share in [Share::Off, Share::Auto, Share::All] {
            let all = compile_shared_in(&src, &[], Path::new("."), share, false)
                .unwrap()
                .commands;
            let count = |op: &str| all.iter().filter(|c| c["op"] == op).count();
            assert_eq!(count("create_texture"), 3);
            assert_eq!(count("create_material"), 3);
            assert_eq!(count("bake_mesh_textures"), 0);
            assert_eq!(tile_for(&all, "short"), tile_for(&all, "copy"));
            for (part, length) in [
                ("short", 0.128),
                ("copy", 0.128),
                ("coarse", 0.1282),
                ("wall", 1.024),
            ] {
                let tile = tile_for(&all, part);
                let actual = tile["recipe"]["repeat"].as_f64().unwrap();
                assert!((actual - length).abs() < 1e-12, "{share:?} {part} {tile}");
                let mesh = mesh_for(&all, part);
                assert_eq!(
                    mesh["recipe"].to_string().contains("project_uv"),
                    part == "wall",
                    "{mesh}"
                );
            }
        }
    }
}

#[test]
fn native_stone_and_roof_tiles_keep_the_requested_scale() {
    for pattern in ["stone", "roof_tile"] {
        let source = format!(
            r#"
let block = box(6cm,6cm,6cm)
part fine = block |> texture_uv("{pattern}", 25cm)
part coarse = block |> texture_uv("{pattern}", 50cm)
part projected = block |> texture("{pattern}", 25cm)
"#
        );
        let all = compile_shared_in(&source, &[], Path::new("."), Share::Auto, false)
            .unwrap()
            .commands;
        assert_eq!(tile_for(&all, "fine")["recipe"]["scale"], 0.25);
        assert_eq!(tile_for(&all, "coarse")["recipe"]["scale"], 0.5);
        // The projected version historically changes UVs alone on this short part.
        assert!(tile_for(&all, "projected")["recipe"].get("scale").is_none());
    }
}

#[test]
fn a_native_tile_needs_a_real_physical_length() {
    assert!(compile(r#"show box(1m,1m,1m) |> texture_uv("wood")"#, &[]).is_err());
    for bad in ["0cm", "-2mm", "3", "90deg"] {
        let src = format!(r#"show box(1m,1m,1m) |> texture_uv("wood", {bad})"#);
        assert!(compile(&src, &[]).is_err(), "{bad}");
    }
}

#[test]
fn same_file_names_in_two_folders_keep_their_own_tiles() {
    use std::fs;
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("uv-art-{}", std::process::id()));
    for dir in ["a", "b"] {
        fs::create_dir_all(root.join(dir)).unwrap();
        // Compilation checks readability. Decoding is covered in reze-tex.
        fs::write(root.join(dir).join("band.png"), b"label").unwrap();
    }
    for (first, second) in [("a", "b"), ("b", "a")] {
        let src = format!(
            r#"{STRIP}
part x = belt |> texture_uv("image", 128mm, "{first}/band.png")
part y = belt |> texture_uv("image", 128mm, "{second}/band.png")
part z = belt |> texture_uv("image", 128mm, "{first}/band.png")
part projected = belt |> texture("image", 128mm, "{first}/band.png")"#
        );
        let all = compile_shared_in(&src, &[], &root, Share::Auto, false).unwrap();
        let tiles: Vec<_> = all
            .commands
            .iter()
            .filter(|v| v["op"] == "create_texture")
            .collect();
        assert_eq!(tiles.len(), 3);
        let projected = tile_for(&all.commands, "projected");
        assert_eq!(projected["recipe"]["name"], "image");
        for (part, folder) in [("x", first), ("y", second), ("z", first)] {
            let tile = tile_for(&all.commands, part);
            assert_eq!(tile["recipe"]["name"], "image_uv");
            assert_eq!(
                Path::new(tile["recipe"]["path"].as_str().unwrap()),
                root.join(folder).join("band.png")
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_retextured_copy_keeps_uv1_and_leaves_both_original_materials_alone() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let all = compile_shared_in(
        r#"
let patch = import("advanced.glb")
part original = patch
part copy = patch |> texture_uv("cloth", 12cm) |> move(5m, 0m, 0m)
"#,
        &[],
        &root,
        Share::Off,
        false,
    )
    .unwrap()
    .commands;
    let saved: Vec<_> = all
        .iter()
        .filter(|c| c["op"] == "create_imported_material")
        .map(|c| &c["material"]["id"])
        .collect();
    assert_eq!(saved.len(), 2);
    let new = all
        .iter()
        .find(|c| c["op"] == "create_material" && c["texture_id"].is_string())
        .unwrap();
    let meshes = |part: &str| {
        all.iter()
            .filter(|c| c["op"] == "create_node" && c["parent"] == part)
            .map(|node| {
                all.iter()
                    .find(|c| c["op"] == "create_mesh" && c["id"] == node["mesh_id"])
                    .unwrap()
            })
            .collect::<Vec<_>>()
    };
    let original = meshes("original");
    let copy = meshes("copy");
    assert_eq!(original.len(), 2);
    for id in saved {
        assert!(original.iter().any(|m| m["material_id"] == *id));
    }
    assert!(!copy.is_empty());
    for mesh in copy {
        assert_eq!(mesh["material_id"], new["id"]);
        assert!(!mesh["recipe"].to_string().contains("project_uv"));
        assert!(mesh["recipe"].to_string().contains("uvs1"));
    }
}
