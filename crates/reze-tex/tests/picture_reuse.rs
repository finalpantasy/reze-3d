//! Material IDs and filenames can differ even when the source pixels are identical.
use reze_tex::{generate_textures, png_enc::encode_rgb8_png, recipe_content_hash, TextureCache};
use reze_types::TextureDef;
use serde_json::json;
use std::{fs, path::Path, sync::Arc};

fn picture(id: &str, path: &Path, size: u32, rough: f32) -> TextureDef {
    TextureDef {
        id: id.into(),
        size,
        recipe: serde_json::from_value(json!({
            "kind": "mat", "name": "image", "path": path, "repeat": 0.5, "rough": rough
        }))
        .unwrap(),
    }
}

#[test]
fn copies_share_a_prepared_map_but_still_track_each_source() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("copies-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (a, b) = (dir.join("front.png"), dir.join("back.png"));
    let write = |path: &Path, color: [u8; 3]| {
        fs::write(path, encode_rgb8_png(64, &color.repeat(64 * 64)).unwrap()).unwrap();
    };
    write(&a, [71, 37, 152]);
    fs::copy(&a, &b).unwrap();
    let front = picture("front", &a, 64, 0.3);
    let back = picture("back", &b, 64, 0.3);
    let mut cache = TextureCache::new();
    cache.add_prepared(&front, generate_textures(&front).unwrap());
    let (first, hit) = cache.get_or_generate_tracked(&front).unwrap();
    assert!(!hit);
    let (copy, hit) = cache.get_or_generate_tracked(&back).unwrap();
    assert!(hit && Arc::ptr_eq(&first, &copy));
    assert_eq!(cache.len(), 1);
    assert_eq!(*copy, generate_textures(&back).unwrap());

    for other in [
        picture("large", &b, 128, 0.3),
        picture("gloss", &b, 64, 0.7),
    ] {
        assert_ne!(
            recipe_content_hash(&other).unwrap(),
            recipe_content_hash(&front).unwrap()
        );
        assert!(!cache.get_or_generate_tracked(&other).unwrap().1);
    }

    write(&b, [152, 37, 71]);
    reze_files::new_build();
    let (changed, hit) = cache.get_or_generate_tracked(&back).unwrap();
    assert!(!hit);
    assert_ne!(changed.albedo_png, first.albedo_png);
    assert_eq!(changed.normal_png, first.normal_png);
    assert_eq!(changed.orm_png, first.orm_png);
    assert!(Arc::ptr_eq(&cache.get_or_generate(&front).unwrap(), &first));

    fs::remove_file(&b).unwrap();
    assert!(cache
        .get_or_generate(&back)
        .unwrap_err()
        .message
        .contains("back.png"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_late_prepared_result_cannot_replace_a_newer_picture() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("late-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (a, b) = (dir.join("front.png"), dir.join("back.png"));
    let write = |color: [u8; 3]| {
        fs::write(&a, encode_rgb8_png(64, &color.repeat(64 * 64)).unwrap()).unwrap();
    };
    write([199, 31, 13]);
    let front = picture("front", &a, 64, 0.3);
    let delayed = generate_textures(&front).unwrap();

    // The red result arrives after its source has turned blue.
    // A second path already contains the same blue bytes.
    write([18, 75, 221]);
    fs::copy(&a, &b).unwrap();
    reze_files::new_build();
    let back = picture("back", &b, 64, 0.3);
    let mut cache = TextureCache::new();
    cache.add_prepared(&front, delayed);
    let expected = generate_textures(&back).unwrap();
    let actual = cache.get_or_generate(&back).unwrap();
    assert_eq!(actual.content_hash, expected.content_hash);
    assert_eq!(actual.albedo_png, expected.albedo_png);
    assert!(Arc::ptr_eq(
        &actual,
        &cache.get_or_generate(&front).unwrap()
    ));
    // Valid generated results may also carry exporter extensions.
    let mut glowing = front;
    if let reze_types::TextureRecipe::Mat {
        emissive_strength, ..
    } = &mut glowing.recipe
    {
        *emissive_strength = Some(3.0);
    }
    let prepared = generate_textures(&glowing).unwrap();
    assert!(prepared.content_hash.contains(";emissive_strength="));
    cache.add_prepared(&glowing, prepared);
    assert_eq!(cache.len(), 2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_copied_file_can_share_only_with_the_same_sampling_mode() {
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sampling-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let (a, b) = (root.join("a.png"), root.join("b.png"));
    fs::write(
        &a,
        encode_rgb8_png(64, &[120, 72, 34].repeat(64 * 64)).unwrap(),
    )
    .unwrap();
    fs::copy(&a, &b).unwrap();
    let key = |file: &Path, mode: &str| {
        let mut def = picture("tag", file, 64, 0.4);
        let reze_types::TextureRecipe::Mat { name, .. } = &mut def.recipe else {
            unreachable!()
        };
        *name = mode.to_string();
        recipe_content_hash(&def).unwrap()
    };
    let mut modes = std::collections::HashSet::new();
    for mode in ["image", "image_uv", "image_blend", "image_uv_blend"] {
        let first = key(&a, mode);
        assert_eq!(first, key(&b, mode), "{mode}");
        assert!(modes.insert(first), "shared across modes: {mode}");
    }
    // Other uses of the path field can still depend on filenames.
    assert_ne!(key(&a, "relief_sweat"), key(&b, "relief_sweat"));
    fs::remove_dir_all(&root).unwrap();
}
