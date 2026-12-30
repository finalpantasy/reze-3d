use reze_ops::GeomOp;
use reze_protocol::Request;
use reze_scene::{SceneData, SceneStore};
use reze_types::{GeneratedTextureMaps, ScalarInput, TextureDef, TextureRecipe};
use serde_json::json;

fn write(file: &std::path::Path, rgb: [u8; 3]) {
    std::fs::write(file, reze_tex::png_enc::encode_rgb8_png(64, &rgb.repeat(64 * 64)).unwrap()).unwrap();
}

fn picture(file: &std::path::Path) -> TextureRecipe {
    serde_json::from_value(json!({"kind": "mat", "name": "image", "repeat": 1.0, "path": file})).unwrap()
}

/// A plain base with the picture as a mark on its front.
fn marked(file: &std::path::Path) -> TextureRecipe {
    serde_json::from_value(json!({
        "kind": "finish", "base": {"kind": "mat", "name": "paint", "repeat": 1.0},
        "marks": [{"image": file, "size_m": 0.5}]
    }))
    .unwrap()
}

fn same(a: &GeneratedTextureMaps, b: &GeneratedTextureMaps) -> bool {
    a.albedo_png == b.albedo_png && a.normal_png == b.normal_png && a.orm_png == b.orm_png
}

fn baked(s: &mut SceneStore, base: TextureRecipe) -> std::sync::Arc<GeneratedTextureMaps> {
    let one = || ScalarInput::Number(1.0);
    let cube = GeomOp::Box { w: one(), h: one(), d: one(), segs: [1, 1, 1] };
    let recipe = GeomOp::UnwrapUv { inner: Box::new(cube), angle_threshold_deg: 45.0, tex_size: 128, padding_px: 8, hidden: false, marked: false };
    let r = s.apply(Request::CreateMesh { id: "m".into(), closed: true, recipe, material_id: None });
    assert!(r.ok, "{:?}", r.message);
    let r = s.apply(Request::CreateTexture { id: "base".into(), size: 64, recipe: base });
    assert!(r.ok, "{:?}", r.message);
    let r = s.apply(Request::BakeMeshTextures {
        mesh_id: "m".into(), out_texture_id: "t".into(), out_material_id: None, base_texture_id: Some("base".into()),
        size: Some(128), edge_wear: 0.0, cavity_ao: 0.0, height_weathering: 0.0, ground_y: None, decals: vec![], seed: 1,
    });
    assert!(r.ok, "{:?}", r.message);
    s.state.textures["t"].2.clone()
}

#[test]
fn a_replaced_picture_is_read_again_and_an_old_save_keeps_the_old_one() {
    let file = std::env::temp_dir().join(format!("reze-picture-{}.png", std::process::id()));
    let mut s = SceneStore::new();
    write(&file, [255, 0, 0]);
    let recipe = picture(&file);
    assert!(s.apply(Request::CreateTexture { id: "t".into(), recipe: recipe.clone(), size: 64 }).ok);
    let red = s.state.textures["t"].2.clone();
    let save = serde_json::to_vec(&s.state.to_snapshot()).unwrap();
    let open = || SceneData::from_snapshot(serde_json::from_slice(&save).unwrap()).unwrap();
    assert!(same(&open().textures["t"].2, &red));

    // the store is kept, as in a live session: its caches must not bring the old picture back
    write(&file, [0, 0, 255]);
    assert!(s.apply(Request::UpdateTexture { id: "t".into(), recipe: recipe.clone(), size: None }).ok);
    let blue = s.state.textures["t"].2.clone();
    assert_ne!(red.albedo_png, blue.albedo_png);
    assert_ne!(red.content_hash, blue.content_hash);
    assert!(same(&open().textures["t"].2, &red), "the save changed with the file");

    // the same picture again is still found, not made again
    let def = TextureDef { id: "u".into(), size: 64, recipe };
    assert!(s.texture_cache.get_or_generate_tracked(&def).unwrap().1);
    std::fs::remove_file(&file).unwrap();
    assert!(same(&open().textures["t"].2, &red), "the save needs the file");
}

#[test]
fn a_replaced_mark_changes_the_bake_and_its_name() {
    let file = std::env::temp_dir().join(format!("reze-mark-{}.png", std::process::id()));
    write(&file, [255, 0, 0]);
    let def = |file| TextureDef { id: "x".into(), size: 64, recipe: marked(file) };
    let (red, name) = (baked(&mut SceneStore::new(), marked(&file)), reze_tex::recipe_content_hash(&def(&file)).unwrap());
    write(&file, [0, 0, 255]);
    let mut s = SceneStore::new();
    let blue = baked(&mut s, marked(&file));
    assert_ne!(red.albedo_png, blue.albedo_png);
    assert_ne!(red.content_hash, blue.content_hash);
    assert_ne!(name, reze_tex::recipe_content_hash(&def(&file)).unwrap());
    let save = serde_json::to_vec(&s.state.to_snapshot()).unwrap();
    std::fs::remove_file(&file).unwrap();
    let open = SceneData::from_snapshot(serde_json::from_slice(&save).unwrap()).unwrap();
    for id in ["base", "t"] {
        assert!(same(&open.textures[id].2, &s.state.textures[id].2), "{id}");
    }
}
