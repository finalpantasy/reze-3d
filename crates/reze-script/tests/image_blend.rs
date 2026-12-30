use reze_script::compile_in;
use std::fs;
use std::path::Path;

#[test]
fn image_blend_is_local_to_the_material_that_asked_for_it() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("blend-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("ink.png"),
        reze_tex::png_enc::encode_rgba8_png(1, &[12, 55, 101, 98]).unwrap(),
    )
    .unwrap();
    let source = r#"
let tile = box(8cm, 8cm, 1mm)
part front = tile |> texture("image", 8cm, "ink.png", "blend")
part back = tile |> move(12cm, 0m, 0m) |> texture("image", 8cm, "ink.png")
part copy = tile |> move(24cm, 0m, 0m) |> texture("image", 8cm, "ink.png", "blend")
"#;
    let commands = compile_in(source, &[], &dir).unwrap().commands;
    let textures: Vec<_> = commands
        .iter()
        .filter(|c| c["op"] == "create_texture")
        .collect();
    let materials: Vec<_> = commands
        .iter()
        .filter(|c| c["op"] == "create_material")
        .collect();
    assert_eq!(textures.len(), 2);
    assert_eq!(materials.len(), 2);
    assert_ne!(textures[0]["id"], textures[1]["id"]);
    for name in ["image", "image_blend"] {
        let t = textures
            .iter()
            .find(|t| t["recipe"]["name"] == name)
            .unwrap();
        let m = materials
            .iter()
            .find(|m| m["texture_id"] == t["id"])
            .unwrap();
        assert_eq!(m["alpha_mode"]["mode"] == "blend", name == "image_blend");
        assert_eq!(t["recipe"]["repeat"], 0.08);
        assert_eq!(
            Path::new(t["recipe"]["path"].as_str().unwrap()),
            dir.join("ink.png")
        );
    }
    let bad = r#"show box(1m, 1m, 1m) |> texture("image", 1m, "ink.png", "blned")"#;
    assert!(compile_in(bad, &[], &dir).err().unwrap().contains("blend"));
    fs::remove_dir_all(dir).unwrap();
}
