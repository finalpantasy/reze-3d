use serde_json::Value;

fn ops(src: &str) -> Vec<Value> {
    reze_script::compile(src, &[]).unwrap()
}
fn named<'a>(all: &'a [Value], op: &str) -> Vec<&'a Value> {
    all.iter().filter(|c| c["op"] == op).collect()
}

#[test]
fn cracked_paint_has_a_physical_repeat_and_two_colors() {
    let all = ops(r##"show box(10cm, 2cm, 10cm) |> texture("cracked_paint", "#ff0000", "#0000ff")"##);
    let textures = named(&all, "create_texture");
    assert_eq!(textures.len(), 1);
    let film = &textures[0]["recipe"];
    assert_eq!(film["name"], "cracked_paint");
    assert!((film["repeat"].as_f64().unwrap() - 0.3).abs() < 1e-6);
    assert_eq!(film["colors"], serde_json::json!([[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]]));
}

#[test]
fn layers_and_lettering_bake_onto_the_mesh() {
    let all = ops("show box(20cm, 10cm, 10cm) |> paint(\"#aa3322\") |> text(\"AB\", 3cm) |> wear(0.5) |> rust(0.3)");
    assert_eq!(named(&all, "bake_mesh_textures").len(), 1);
    let textures = named(&all, "create_texture");
    assert_eq!(textures.len(), 1);
    assert_eq!(textures[0]["recipe"]["layers"].as_array().unwrap().len(), 2);
    assert_eq!(textures[0]["recipe"]["marks"][0]["text"], "AB");
}

#[test]
fn a_wall_bigger_than_the_repeat_gets_a_longer_tile_and_a_small_part_a_small_texture() {
    let wall = ops("show box(4m, 3m, 10cm) |> texture(\"concrete\", 1m)");
    assert_eq!(named(&wall, "create_texture")[0]["recipe"]["repeat"], 4.0);
    assert_eq!(named(&wall, "create_texture")[0]["size"], 2048);
    let knob = ops("show box(5cm, 5cm, 5cm) |> texture(\"granite\", 1m)");
    assert_eq!(named(&knob, "create_texture")[0]["size"], 256);
}

#[test]
fn mistakes_say_what_to_do() {
    let e = |src: &str| reze_script::compile(src, &[]).unwrap_err();
    assert!(e("show box(1m,1m,1m) |> wear(0.5)").contains("paint or texture"));
    assert!(e("show box(1m,1m,1m) |> texture(\"image\", 1m, \"nope.png\")").contains("nope.png"));
    assert!(e("show box(1m,1m,1m) |> paint(\"#000000\") |> text(\"A\", 2cm, \"#ffffff\", \"north\")").contains("front, back"));
}

#[test]
fn paints_share_one_grey_set_and_keep_their_colour() {
    let all = ops("show box(1m,1m,1m) |> paint(\"#ff0000\", 0.3) |> grain(\"leather\", 20cm)\nshow box(1m,1m,1m) |> paint(\"#00ff00\") |> grain(\"leather\", 20cm) |> move(2m,0m,0m)");
    assert_eq!(named(&all, "create_texture").len(), 1);
    let paints = named(&all, "create_material");
    assert_eq!(paints.len(), 2);
    assert_eq!(paints[0]["base_color"][1], 0.0);
    assert_eq!(paints[0]["texture_id"], paints[1]["texture_id"]);
}

#[test]
fn water_is_as_deep_as_the_script_says_or_an_error() {
    let look = |depth: &str| reze_script::compile(&format!("show box(60m,1m,60m) |> lake({depth})"), &[]);
    let amount = |depth: &str| {
        let out = look(depth).unwrap();
        let texture = out.iter().find(|c| c["recipe"]["layers"].is_array()).expect("a layered texture");
        texture["recipe"]["layers"][0]["amount"].as_f64().unwrap()
    };
    for (depth, tens) in [("2m", 0.2), ("10m", 1.0), ("12m", 1.2), ("1000m", 100.0)] {
        assert!((amount(depth) - tens).abs() < 1e-6, "{depth}: {}", amount(depth));
    }
    for depth in ["0m", "0m - 1m", "1001m"] {
        let why = look(depth).unwrap_err();
        assert!(why.contains("lake") && why.contains("1000 metres"), "{depth}: {why}");
    }
}

#[test]
fn a_picture_beside_the_script_is_found() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("picture_beside");
    std::fs::create_dir_all(dir.join("art")).unwrap();
    std::fs::write(dir.join("art/beside_only.png"), b"only its place is asked").unwrap();
    std::fs::write(dir.join("used.rz"), "fn lid() = box(1m,1m,1m) |> paint(\"#808080\", 0.5) |> decal(\"art/beside_only.png\", 10cm)\n").unwrap();
    let source = "use \"used.rz\"\nshow lid()\nshow box(2m,1m,1m) |> texture(\"image\", 1m, \"art/beside_only.png\")\n";
    let made = reze_script::compile_in(source, &[], &dir).unwrap();
    let text = made.commands.iter().map(|c| c.to_string()).collect::<String>();
    let full = dir.join("art/beside_only.png").to_string_lossy().replace('\\', "/");
    assert_eq!(text.matches(&full).count(), 2, "{text}");
    let e = reze_script::compile_in("show box(1m,1m,1m) |> paint(\"#808080\", 0.5) |> decal(\"none.png\", 1m)", &[], &dir).err().unwrap();
    assert!(e.contains("beside the script"), "{e}");
}

/// The detailed shape of a bake_from is read through its mesh's material, so that must hold the worn maps.
#[test]
fn bake_from_reads_a_worn_shape() {
    let part = "part a = box(10cm,10cm,10cm) |> paint(\"#aa2222\",0.4) |> bake_from";
    let worn = [
        "weathered(0.4)",
        "wear(0.5)",
        "dirt(0.4)",
        "coat(ramp(\"up\", 0cm, 5cm), paint(\"#222222\"))",
    ];
    for look in worn {
        let all = ops(&format!(
            "{part}((box(10cm,10cm,10cm) |> paint(\"#aa2222\",0.4) |> {look}) + (box(2cm,2cm,2cm) |> paint(\"#2222aa\") |> move(0cm,6cm,0cm)))"
        ));
        let mut store = reze_scene::SceneStore::new();
        for c in &all {
            let r = store.apply_wire(reze_protocol::parse_wire_request(&c.to_string()).unwrap());
            assert!(r.ok, "{look}: {:?}\n{c}", r.message);
        }
        let high = |k: usize| {
            let mesh = &store.state.meshes[&format!("a_bake0_{k}")];
            let material = &store.state.materials[mesh.material_id.as_deref().unwrap()].1;
            assert!(!store.state.nodes.values().any(|n| n.mesh_id.as_ref() == Some(&mesh.id)), "only there to be read");
            material.texture_id.clone()
        };
        assert_eq!(high(0).as_deref(), Some("tex_a_bake0_0"), "{look}");
        assert!(store.state.textures.contains_key("tex_a_bake0_0"));
        // the plain one beside it stays plain
        assert_eq!(high(1), None, "{look}");
    }
}
