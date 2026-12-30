//! Declared scan maps are sources. A failed read must not become a default material.
use reze_tex::picture::{encode_jpeg, Picture};
use reze_tex::recipes::try_generate_raw_maps;
use reze_tex::{bake_mesh_raw_maps, generate_textures, generate_with_fits, MeshBakeOptions, TextureCache};
use reze_types::{MeshData, TextureDef, TextureRecipe};
use serde_json::json;
use std::path::PathBuf;

struct Library(PathBuf);

impl Library {
    fn new(case: &str) -> Self {
        let path = std::env::temp_dir().join(format!("reze-scan-{case}-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        std::fs::create_dir(path.join("wall")).unwrap();
        std::fs::write(path.join("wall/invalid.jpg"), b"not a jpeg").unwrap();
        let valid = encode_jpeg(64, 64, &[57, 92, 103].repeat(64 * 64)).unwrap();
        std::fs::write(path.join("wall/valid.jpg"), valid).unwrap();
        Self(path)
    }

    fn recipe(&self, maps: serde_json::Value, tint: bool) -> TextureRecipe {
        let manifest = json!({"materials":[{"name":"wall","size_m":[1,1],"px":64,"maps":maps}]});
        std::fs::write(self.0.join("manifest.json"), manifest.to_string()).unwrap();
        let path = self.0.join("wall").to_string_lossy().replace('\\', "/");
        let mut recipe = json!({"kind":"mat","name":"scan","path":path,"repeat":1.0});
        if tint { recipe["colors"] = json!([[0.2, 0.5, 0.1]]); }
        serde_json::from_value(recipe).unwrap()
    }
}

impl Drop for Library {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

#[test]
fn only_missing_or_unused_roles_may_use_defaults() {
    let files = Library::new("roles");
    for role in ["color", "normal", "arm", "ao", "rough", "metal", "height"] {
        let recipe = files.recipe(json!({(role):"invalid.jpg"}), false);
        let def = TextureDef { size: 64, id: "swatch".into(), recipe };
        let err = generate_textures(&def).err().expect("corrupt scan was accepted");
        let msg = err.to_string();
        assert!(msg.contains("invalid.jpg") && msg.contains(role), "{msg}");
    }

    // A normal and a packed map supersede height. Absent optional roles
    // are allowed, and unused maps remain protected from overwrites.
    let recipe = files.recipe(json!({
        "normal":"valid.jpg","arm":"valid.jpg","height":"invalid.jpg"
    }), false);
    let maps = try_generate_raw_maps(64, &recipe).unwrap();
    assert_eq!(maps.albedo_rgb, [128; 3].repeat(64 * 64));
}

#[test]
fn repaired_scan_never_reuses_a_failed_fit_or_cache_entry() {
    let files = Library::new("fits");
    let recipe = files.recipe(json!({"color":"invalid.jpg"}), true);
    let def = TextureDef { size: 64, id: "wall".into(), recipe };
    let mut cache = TextureCache::new();
    let _shared = reze_tex::tiles::Shared::new();
    let fits = reze_tex::scan::Fits::new([64, 64]).with_bake("wall", 128);
    for _ in 0..2 {
        assert!(generate_with_fits(&def, Some(&fits)).is_err());
        assert!(cache.get_or_generate(&def).is_err());
    }
    std::fs::copy(files.0.join("wall/valid.jpg"), files.0.join("wall/invalid.jpg")).unwrap();
    let repaired = generate_with_fits(&def, Some(&fits)).unwrap();
    let (maps, hit) = cache.get_or_generate_tracked(&def).unwrap();
    assert!(!hit);
    assert_eq!(maps.albedo_png, repaired.albedo_png);
    let p = Picture::decode(&maps.albedo_png, "repaired").unwrap();
    assert_ne!(p.rgba[0], [128, 128, 128, 255]);
}

#[test]
fn invalid_scan_stops_compositing_and_mesh_baking() {
    let files = Library::new("bake");
    let base = files.recipe(json!({"normal":"invalid.jpg"}), false);
    let recipe = TextureRecipe::Composite { base: Box::new(base), decals: vec![], weathering: None };
    assert!(try_generate_raw_maps(64, &recipe).is_err());
    let mesh = MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        normals: vec![[0., 0., 1.]; 3],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
        indices: vec![[0, 1, 2]],
        ..Default::default()
    };
    let finish = TextureRecipe::Finish {
        base: Box::new(files.recipe(json!({"normal":"invalid.jpg"}), false)),
        repeat_m: None,
        layers: vec![],
        marks: vec![],
    };
    let _shared = reze_tex::tiles::Shared::new();
    for base_recipe in [recipe, finish.clone(), finish] {
        let opts = MeshBakeOptions { base_recipe, size: 64, ..Default::default() };
        let err = bake_mesh_raw_maps(&mesh, &opts).err().expect("invalid scan was baked");
        assert!(err.to_string().contains("invalid.jpg"), "{err}");
    }
}
