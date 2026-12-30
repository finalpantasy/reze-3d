//! Authored UVs cover the whole source picture exactly once.
use reze_tex::{picture::Picture, recipe_content_hash, recipes::generate_raw_maps, TextureCache};
use reze_types::TextureDef;
use serde_json::json;
use std::{fs, path::Path};

fn image(path: &Path, name: &str) -> TextureDef {
    TextureDef {
        id: name.to_string(),
        size: 64,
        recipe: serde_json::from_value(json!({
            "kind": "mat", "name": name, "path": path, "repeat": 0.128
        }))
        .unwrap(),
    }
}

fn write_sign(path: &Path, top: [u8; 3]) {
    let mut data = top.repeat(128 * 32);
    data.extend([31, 139, 214].repeat(128 * 32));
    let file = fs::File::create(path).unwrap();
    let mut png = png::Encoder::new(file, 128, 64);
    png.set_color(png::ColorType::Rgb);
    png.write_header().unwrap().write_image_data(&data).unwrap();
}

#[test]
fn a_wide_image_keeps_one_copy_in_authored_uvs_and_two_in_projection() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("uv-image-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sign.png");
    let red = [199, 39, 66];
    write_sign(&path, red);
    let native = image(&path, "image_uv");
    let projected = image(&path, "image");
    let source = Picture::load(path.to_str().unwrap()).unwrap();
    let one = generate_raw_maps(64, &native.recipe);
    let two = generate_raw_maps(64, &projected.recipe);
    for y in 0..64 {
        for x in 0..64 {
            let offset = 3 * (y * 64 + x);
            let rgb = if y < 32 { red } else { [31, 139, 214] };
            assert_eq!(one.albedo_rgb[offset..offset + 3], rgb, "at ({x},{y})");
            let sample = source.sample((x as f32 + 0.5) / 64., (y as f32 + 0.5) / 32.);
            let expected = [0, 1, 2].map(|i| (sample[i] * 255.).round() as u8);
            assert_eq!(two.albedo_rgb[offset..offset + 3], expected, "at ({x},{y})");
        }
    }
    assert!(
        one.normal_rgb == two.normal_rgb,
        "UV mode changed flat normals"
    );
    assert!(one.orm_rgb == two.orm_rgb, "UV mode changed ORM");
    assert_ne!(
        recipe_content_hash(&native).unwrap(),
        recipe_content_hash(&projected).unwrap()
    );

    let mut cache = TextureCache::new();
    let before = cache.get_or_generate(&native).unwrap();
    write_sign(&path, [249, 166, 39]);
    reze_files::new_build();
    let after = cache.get_or_generate(&native).unwrap();
    assert!(before.albedo_png != after.albedo_png, "reused stale albedo");
    assert!(
        before.normal_png == after.normal_png,
        "RGB edit changed normals"
    );
    assert!(before.orm_png == after.orm_png, "RGB edit changed ORM");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn labels_keep_their_rgb_bytes_and_never_bleed_across_edges_on_resize() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("uv-square-{}.png", std::process::id()));
    let bytes: Vec<_> = (0..=255u8).cycle().take(64 * 64 * 3).collect();
    fs::write(
        &path,
        reze_tex::png_enc::encode_rgb8_png(64, &bytes).unwrap(),
    )
    .unwrap();
    let tile = image(&path, "image_uv");
    let source = generate_raw_maps(64, &tile.recipe);
    assert!(source.albedo_rgb == bytes, "same-size sRGB bytes changed");

    let enlarged = generate_raw_maps(128, &tile.recipe);
    for (x, y) in [(0, 0), (127, 0), (127, 127), (0, 127)] {
        let pixel = 3 * (y * 128 + x);
        let original = 3 * (y / 2 * 64 + x / 2);
        assert_eq!(
            enlarged.albedo_rgb[pixel..pixel + 3],
            bytes[original..original + 3]
        );
    }
    fs::remove_file(path).unwrap();
}

#[test]
fn shrinking_a_fine_print_keeps_its_ink_coverage_and_brightness() {
    let path =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("uv-lines-{}.png", std::process::id()));
    // Four texels per output pixel. Every fourth yarn is a different
    // color. A point sample loses one stripe and doubles another.
    let stripes = [[255, 0, 0], [0, 255, 0], [0, 0, 0], [0, 0, 0]];
    let bytes: Vec<u8> = stripes
        .into_iter()
        .flatten()
        .cycle()
        .take(256 * 256 * 3)
        .collect();
    fs::write(
        &path,
        reze_tex::png_enc::encode_rgb8_png(256, &bytes).unwrap(),
    )
    .unwrap();
    let source = generate_raw_maps(64, &image(&path, "image_uv").recipe);
    fs::remove_file(path).unwrap();
    // One quarter in linear light encodes to 137 in sRGB.
    for rgb in source.albedo_rgb.chunks_exact(3) {
        assert_eq!(rgb, [137, 137, 0]);
    }
}

#[test]
fn partial_pixels_and_mixed_resize_directions_preserve_a_fine_cross() {
    // A one-texel red vertical and green horizontal line, blue paper.
    // Include a row block boundary, tall and wide strips, and a 1px axis.
    let path =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("uv-cross-{}.png", std::process::id()));
    for (w, h) in [
        (1, 193),
        (193, 1),
        (97, 49),
        (49, 97),
        (127, 131),
        (64, 3),
        (33, 17),
    ] {
        let ink = |i: usize, len: usize| if i == len / 2 { 255 } else { 0 };
        let mut bytes = Vec::new();
        for y in 0..h {
            for x in 0..w {
                bytes.extend([ink(x, w), ink(y, h), 53u8]);
            }
        }
        let mut png = png::Encoder::new(fs::File::create(&path).unwrap(), w as u32, h as u32);
        png.set_color(png::ColorType::Rgb);
        png.write_header()
            .unwrap()
            .write_image_data(&bytes)
            .unwrap();
        let tile = generate_raw_maps(64, &image(&path, "image_uv").recipe);
        let expected = |i: usize, len: usize| {
            let size = len as f64 / 64.;
            let a = i as f64 * size;
            let pen = (len / 2) as f64;
            let coverage = if len == 1 {
                1.
            } else if size >= 1. {
                ((a + size).min(pen + 1.) - a.max(pen)).max(0.) / size
            } else {
                (1. - (a + (size - 1.) * 0.5 - pen).abs()).max(0.)
            };
            (255. * reze_tex::noise::linear_to_srgb(coverage as f32)).round() as u8
        };
        for (i, pixel) in tile.albedo_rgb.chunks_exact(3).enumerate() {
            assert_eq!(
                pixel,
                [expected(i % 64, w), expected(i / 64, h), 53],
                "{w}x{h} pixel {i}"
            );
        }
    }
    fs::remove_file(path).unwrap();
}

#[test]
fn a_truncated_uv_tile_never_enters_the_cache_and_repairing_it_works() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("uv-repair-{}.png", std::process::id()));
    let rgb = [17, 41, 173].repeat(64 * 64);
    let png = reze_tex::png_enc::encode_rgb8_png(64, &rgb).unwrap();
    // A readable file with valid dimensions, cut off inside the image data.
    fs::write(&path, &png[..png.len() / 2]).unwrap();
    let tile = image(&path, "image_uv");
    let mut cache = TextureCache::new();
    for _ in 0..2 {
        let err = cache
            .get_or_generate(&tile)
            .err()
            .expect("a corrupt label must not turn into a successful magenta bake");
        assert!(err.to_string().contains("uv-repair-"), "{err}");
        assert!(cache.is_empty());
    }
    fs::write(&path, &png).unwrap();
    reze_files::new_build();
    let (fixed, reused) = cache.get_or_generate_tracked(&tile).unwrap();
    assert!(!reused);
    assert_eq!(fixed.albedo_png, png);
    let (again, reused) = cache.get_or_generate_tracked(&tile).unwrap();
    assert!(reused && std::sync::Arc::ptr_eq(&fixed, &again));
    assert_eq!(cache.len(), 1);
    fs::remove_file(path).unwrap();
}
