//! Image masks participate in both saved textures and the mesh bake cache.
use reze_tex::{
    bake_mesh_content_hash, bake_mesh_textures, hash_sources, reads_images, recipe_content_hash,
    uses_pictures, MeshBakeOptions,
};
use reze_types::{MeshData, TextureDef, TextureRecipe};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn paint(layer: Value) -> TextureRecipe {
    serde_json::from_value(json!({
        "kind": "finish", "base": {"kind": "mat", "name": "paint", "repeat": 1.0, "colors": [[0.1, 0.1, 0.1]]},
        "layers": [layer]
    })).unwrap()
}

fn coat(mask: Value) -> TextureRecipe {
    paint(json!({"kind": "coat", "coat": {"mask": mask,
        "look": {"kind": "mat", "name": "paint", "repeat": 1.0, "colors": [[0.95,0.1,0.05]]}}}))
}

fn mask(scan: &str) -> Value {
    json!({"picture":{"scan":scan,"map":"mask","size":1.0,"turn":0.0,"seed":0}})
}

#[test]
fn mask_dependencies_follow_combinations_and_inner_coats() {
    let input = mask("panel");
    for branch in [
        input.clone(),
        json!({"not":{"both":["all", {"any":[{"times":[0.6,input]}]}]}}),
        json!({"spots":{"size":0.1,"gap":0.2,"least":0.0,"seed":0,"of":input}}),
        json!({"chips":{"size":0.03,"seed":0,"of":input}}),
    ] {
        let r = coat(branch);
        let inside = paint(json!({"kind":"coat","coat":{"mask":"all","look":r}}));
        for recipe in [r, inside] {
            assert!(uses_pictures(&recipe), "{recipe:?}");
            assert!(reads_images(&recipe));
        }
    }
    let plain = coat(json!({"not":"all"}));
    assert!(!reads_images(&plain));
    assert!(!uses_pictures(&plain));
}

#[test]
fn worn_paint_can_read_large_scans_even_on_a_plain_base() {
    let r = paint(json!({"kind":"worn","amount":0.4}));
    let inner = paint(json!({"kind":"coat","coat":{"mask":"all","look":r}}));
    for recipe in [r, inner] {
        assert!(reads_images(&recipe));
        assert!(uses_pictures(&recipe));
    }
}

#[test]
fn replacing_the_mask_changes_the_actual_bake_and_its_keys() {
    let root = std::env::temp_dir().join(format!("reze-picture-sources-{}", std::process::id()));
    let folder = root.join("panel");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        root.join("manifest.json"),
        r#"{"materials":[{"name":"panel","size_m":[1,1],"maps":{"mask":"input.png","rough":"other.png"}}]}"#,
    )
    .unwrap();
    let path = folder.join("input.png");
    let source = folder.to_string_lossy().replace('\\', "/");
    let mesh = MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        normals: vec![[0., 0., 1.]; 3],
        uvs: vec![[0.05, 0.05], [0.95, 0.05], [0.05, 0.95]],
        indices: vec![[0, 1, 2]],
        mat_slots: vec![0],
        ..Default::default()
    };
    let def = TextureDef {
        id: "panel".into(),
        size: 64,
        recipe: coat(json!({"not": mask(&source)})),
    };
    let opts = MeshBakeOptions {
        size: def.size,
        base_recipe: def.recipe.clone(),
        ..Default::default()
    };
    let sample = |v| {
        let pixels = reze_tex::png_enc::encode_rgb8_png(4, &[v; 48]).unwrap();
        std::fs::write(&path, pixels).unwrap();
        reze_files::new_build();
        let baked = bake_mesh_textures(&mesh, &opts).unwrap();
        let mut h = Sha256::new();
        hash_sources(&def.recipe, &mut h).unwrap();
        (
            baked.albedo_png,
            bake_mesh_content_hash(&mesh, &opts).unwrap(),
            recipe_content_hash(&def).unwrap(),
            h.finalize(),
        )
    };
    let dark = sample(0);
    let (key, inputs) = reze_files::noting(|| bake_mesh_content_hash(&mesh, &opts).unwrap());
    let light = sample(255);
    let changed = !reze_files::unchanged(&inputs);
    // Another map in the library changes, with no effect on this mask.
    std::fs::write(
        folder.join("other.png"),
        reze_tex::png_enc::encode_rgb8_png(4, &[99; 48]).unwrap(),
    )
    .unwrap();
    let again = sample(255);
    std::fs::remove_file(&path).unwrap();
    let absent = bake_mesh_content_hash(&mesh, &opts);
    std::fs::remove_dir_all(&root).unwrap();
    assert_ne!(dark.0, light.0, "the effective paint changed");
    assert_eq!(light, again);
    assert_ne!(dark.1, light.1, "mesh bake");
    assert_ne!(dark.2, light.2, "texture recipe");
    assert_ne!(dark.3, light.3, "on-disk cache");
    assert!(absent.is_err(), "a missing map cannot reuse an older bake");
    assert_eq!(key, dark.1);
    assert!(inputs.contains_key(&path));
    assert!(inputs.contains_key(&root.join("manifest.json")));
    assert!(!inputs.contains_key(&folder.join("other.png")));
    assert!(changed, "the next build must notice the map changed");
}
