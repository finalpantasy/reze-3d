//! Scans from a small library of our own. One test, because the library folder is a setting of the
//! whole process.

use reze_tex::picture::{encode_jpeg, jpeg_frame, Picture};
use reze_tex::{bake_mesh_textures, generate_textures, hash_sources, recipe_content_hash, MeshBakeOptions, TextureCache};
use reze_types::{MeshData, TextureDef, TextureRecipe};
use sha2::{Digest, Sha256};

const N: u32 = 256;

/// Stripes across the picture, `tone` bright.
fn stripes(tone: u8) -> Vec<u8> {
    let rgb: Vec<u8> = (0..N * N).flat_map(|i| if i % N / 16 % 2 == 0 { [tone; 3] } else { [tone / 3; 3] }).collect();
    encode_jpeg(N, N, &rgb).unwrap()
}

/// Two squares meeting in a sharp edge, on the left and right half of the picture.
fn corner() -> MeshData {
    let mut m = MeshData::default();
    let faces = [
        ([0.0, 0.0, 1.0], [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]], 0.05),
        ([1.0, 0.0, 0.0], [[1.0, 0.0, 0.0], [1.0, 0.0, -1.0], [1.0, 1.0, -1.0], [1.0, 1.0, 0.0]], 0.55),
    ];
    for (normal, places, left) in faces {
        let at = m.positions.len() as u32;
        m.positions.extend(places);
        m.normals.extend([normal; 4]);
        m.uvs.extend([[left, 0.9], [left + 0.4, 0.9], [left + 0.4, 0.1], [left, 0.1]]);
        m.indices.extend([[at, at + 1, at + 2], [at, at + 2, at + 3]]);
    }
    m
}

/// Mean difference of two pictures, in steps of 255.
fn apart(a: &[u8], b: &[u8]) -> f64 {
    let (a, b) = (Picture::decode(a, "a").unwrap(), Picture::decode(b, "b").unwrap());
    let sum: u64 = a.rgba.iter().zip(&b.rgba).map(|(a, b)| (0..3).map(|k| u64::from(a[k].abs_diff(b[k]))).sum::<u64>()).sum();
    sum as f64 / (a.rgba.len() * 3) as f64
}

#[test]
fn scans_are_baked_and_named_by_their_files() {
    let dir = std::env::temp_dir().join(format!("reze_scan_files_{}", std::process::id()));
    let at = dir.join("wall");
    std::fs::create_dir_all(&at).unwrap();
    std::fs::write(
        dir.join("manifest.json"),
        r#"{"materials":[{"name":"wall","word":"brick","size_m":[1,1],"px":256,
            "maps":{"color":"color.jpg","normal":"normal.jpg","arm":"arm.jpg","height":"height.jpg","ao":"ao.jpg"}}]}"#,
    )
    .unwrap();
    std::fs::write(at.join("color.jpg"), stripes(210)).unwrap();
    std::fs::write(at.join("normal.jpg"), encode_jpeg(N, N, &[128, 128, 255].repeat((N * N) as usize)).unwrap()).unwrap();
    std::fs::write(at.join("arm.jpg"), encode_jpeg(N, N, &[255, 150, 0].repeat((N * N) as usize)).unwrap()).unwrap();
    std::fs::write(at.join("height.jpg"), stripes(180)).unwrap();
    std::fs::write(at.join("ao.jpg"), stripes(120)).unwrap();
    std::env::set_var("REZE_SCANS", &dir);

    let recipe: TextureRecipe =
        serde_json::from_value(serde_json::json!({"kind": "mat", "name": "scan", "repeat": 1.0, "path": "wall"})).unwrap();
    let def = TextureDef { id: "t".into(), size: N, recipe: recipe.clone() };
    let files = ["color.jpg", "normal.jpg", "arm.jpg"].map(|f| std::fs::read(at.join(f)).unwrap());

    // A scan used as a coat can be sampled before any file check or hashing.
    // Even unused fallbacks remain source files that an output must not replace.
    reze_files::guard();
    reze_tex::recipes::generate_raw_maps(N, &recipe);
    for file in ["height.jpg", "ao.jpg"] {
        assert_eq!(reze_files::check(at.join(file)).unwrap_err().kind(), std::io::ErrorKind::InvalidInput, "{file}");
    }

    // nothing baked in: the files of the library as they are
    let plain = generate_textures(&def).unwrap();
    assert!([&plain.albedo_png, &plain.normal_png, &plain.orm_png] == files.each_ref());

    // baked on a mesh: moved onto its unwrapping, and worn along the edge
    let bake = |wear: f64| {
        let opts = MeshBakeOptions {
            size: N, base_recipe: recipe.clone(), edge_wear: wear as _, cavity_ao: wear as _, height_weathering: wear as _,
            ..Default::default()
        };
        bake_mesh_textures(&corner(), &opts).unwrap()
    };
    let (clean, worn) = (bake(0.0), bake(1.0));
    for baked in [&clean, &worn] {
        assert_ne!(baked.albedo_png, files[0]);
        assert_ne!(baked.normal_png, files[1]);
        assert_ne!(baked.orm_png, files[2]);
        assert_eq!(jpeg_frame(&baked.albedo_png), Some((N, N, 3)));
    }
    assert!(apart(&worn.albedo_png, &clean.albedo_png) > 1.0, "no wear in the colour");
    assert!(apart(&worn.orm_png, &clean.orm_png) > 1.0, "no wear in the gloss");

    // a new file under the same name is a new picture, also in a cache that knows the old one
    let mut cache = TextureCache::new();
    let old = cache.get_or_generate(&def).unwrap();
    assert!(cache.get_or_generate_tracked(&def).unwrap().1, "the same files are found again");
    // also when the scan is only the look of a coat, for what is kept on disk
    let coated: TextureRecipe = serde_json::from_value(serde_json::json!({"kind": "finish", "base": {"kind": "mat", "name": "paint", "repeat": 1.0},
        "layers": [{"kind": "coat", "coat": {"mask": "all", "look": recipe}}]})).unwrap();
    let sources = || {
        let mut h = Sha256::new();
        hash_sources(&coated, &mut h).unwrap();
        h.finalize()
    };
    for (file, bytes) in [("color.jpg", stripes(90)), ("arm.jpg", stripes(200))] {
        let (name, worn_name, before) = (recipe_content_hash(&def).unwrap(), bake(1.0).content_hash, sources());
        std::fs::write(at.join(file), bytes).unwrap();
        assert_ne!(recipe_content_hash(&def).unwrap(), name, "{file}");
        assert_ne!(bake(1.0).content_hash, worn_name, "{file}");
        assert_ne!(sources(), before, "{file} under a coat");
    }
    let new = cache.get_or_generate(&def).unwrap();
    assert!(old.albedo_png != new.albedo_png && old.orm_png != new.orm_png);

    // a file that can not be read has no name
    std::fs::remove_file(at.join("arm.jpg")).unwrap();
    let why = recipe_content_hash(&def).unwrap_err().to_string();
    assert!(why.contains("wall") && why.contains("arm.jpg"), "{why}");
    assert!(cache.get_or_generate(&def).is_err());
    let label = TextureRecipe::Composite { base: Box::new(recipe), decals: vec![], weathering: None };
    assert!(generate_textures(&TextureDef { id: "l".into(), size: N, recipe: label }).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A lake deeper than ten metres is still a different lake.
#[test]
fn deep_water_keeps_its_depth() {
    let mut pond = MeshData::default();
    pond.positions.extend([[0.0, 0.0, 0.0], [0.0, 0.0, 60.0], [60.0, 0.0, 60.0], [60.0, 0.0, 0.0]]);
    pond.normals.extend([[0.0, 1.0, 0.0]; 4]);
    pond.uvs.extend([[0.05, 0.05], [0.05, 0.95], [0.95, 0.95], [0.95, 0.05]]);
    pond.indices.extend([[0, 1, 2], [0, 2, 3]]);
    let lake = |metres: f32| {
        let base_recipe = serde_json::from_value(serde_json::json!({
            "kind": "finish", "layers": [{"kind": "lake", "amount": metres / 10.0}],
            "base": {"kind": "mat", "name": "paint", "repeat": 1.0, "colors": [[0.08, 0.14, 0.15]]}
        }))
        .unwrap();
        let opts = MeshBakeOptions {
            size: 128, base_recipe, edge_wear: 0.0, cavity_ao: 0.0, height_weathering: 0.0, ..Default::default()
        };
        bake_mesh_textures(&pond, &opts).unwrap().albedo_png
    };
    assert!(apart(&lake(10.0), &lake(12.0)) > 0.3);
    assert!(apart(&lake(12.0), &lake(40.0)) > 3.0);
}

fn check_flat_scan(size: u32) {
    let root = std::env::temp_dir().join(format!("reze-color-only-{}-{size}", std::process::id()));
    let folder = root.join("paint");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(root.join("manifest.json"), r#"{"materials":[
        {"name":"paint","size_m":[1,1],"px":256,"maps":{"color":"tone.jpg"}}
    ]}"#).unwrap();
    std::fs::write(folder.join("tone.jpg"), stripes(210)).unwrap();
    let path = folder.to_string_lossy().replace('\\', "/");
    let recipe = serde_json::from_value(serde_json::json!({
        "kind":"mat", "name":"scan", "path":path, "repeat":1.0
    })).unwrap();
    let maps = reze_tex::recipes::generate_raw_maps(size, &recipe);
    std::fs::remove_dir_all(root).unwrap();
    let s = size as usize;
    let first = s / 32 * 3;
    assert_ne!(maps.albedo_rgb[first], maps.albedo_rgb[3 * first]);
    assert_eq!(maps.normal_rgb.len(), s * s * 3);
    assert!(maps.normal_rgb.chunks_exact(3).all(|v| v == [128, 128, 255]));
}

#[test]
fn color_only_scan_has_neutral_normals() {
    check_flat_scan(256);
}

#[test]
#[ignore = "4K color-only scan capacity probe, run with one Rayon worker"]
fn four_k_scan_without_height_has_a_flat_normal_at_every_texel() {
    check_flat_scan(4096);
}
