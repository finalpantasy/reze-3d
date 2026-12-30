use reze_tex::{generate_textures, picture::Picture, TextureCache};
use reze_types::TextureDef;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn folder(name: &str) -> PathBuf {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("blend-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn def(name: &str, path: &Path) -> TextureDef {
    serde_json::from_value(json!({
        "id":name, "size":64,
        "recipe":{"kind":"mat", "name":name, "repeat":0.5, "path":path}
    }))
    .unwrap()
}

fn label(path: &Path, alpha: u8) {
    let data: Vec<_> = (0..64 * 32)
        .flat_map(|i| [196, 73, 18, if i % 64 < 32 { alpha } else { 255 }])
        .collect();
    let mut png = Vec::new();
    let mut enc = png::Encoder::new(&mut png, 64, 32);
    enc.set_color(png::ColorType::Rgba);
    enc.write_header().unwrap().write_image_data(&data).unwrap();
    fs::write(path, png).unwrap();
}

#[test]
fn a_blended_picture_keeps_straight_color_and_wrapped_opacity_only_in_the_albedo() {
    let dir = folder("projected");
    let path = dir.join("label.png");
    label(&path, 25);
    let plain = generate_textures(&def("image", &path)).unwrap();
    let maps = generate_textures(&def("image_blend", &path)).unwrap();
    assert_ne!(plain.content_hash, maps.content_hash);
    assert_eq!(plain.normal_png, maps.normal_png);
    assert_eq!(plain.orm_png, maps.orm_png);
    assert_eq!(plain.stats, maps.stats);
    let rgb = Picture::decode(&plain.albedo_png, "opaque").unwrap();
    let out = Picture::decode(&maps.albedo_png, "blend").unwrap();
    assert!(rgb.rgba.iter().all(|p| p[3] == 255));
    for (i, p) in out.rgba.iter().enumerate() {
        // The first and middle columns straddle opposite sides of the step.
        let a = match i % 64 {
            0 | 32 => 140,
            1..32 => 25,
            _ => 255,
        };
        assert_eq!(*p, [196, 73, 18, a], "texel {i}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn authored_uvs_keep_each_edge_and_an_alpha_only_edit_misses_the_cache() {
    let dir = folder("native");
    let path = dir.join("label.png");
    label(&path, 0);
    let mut cache = TextureCache::new();
    let native = def("image_uv_blend", &path);
    let tile = def("image_blend", &path);
    let (maps, hit) = cache.get_or_generate_tracked(&native).unwrap();
    assert!(!hit);
    assert!(cache.get_or_generate_tracked(&native).unwrap().1);
    assert!(!cache.get_or_generate_tracked(&tile).unwrap().1);
    let out = Picture::decode(&maps.albedo_png, "native").unwrap();
    assert_eq!(out.rgba[0], [196, 73, 18, 0]);
    assert_eq!(out.rgba[63], [196, 73, 18, 255]);
    label(&path, 95);
    let (edited, hit) = cache.get_or_generate_tracked(&native).unwrap();
    assert!(!hit);
    assert_ne!(maps.albedo_png, edited.albedo_png);
    assert_eq!(maps.orm_png, edited.orm_png);
    assert_eq!(maps.normal_png, edited.normal_png);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn native_size_keeps_all_four_bytes_and_uses_rgb_only_for_metal_stats() {
    let dir = folder("same-size");
    let path = dir.join("label.png");
    let pixels: Vec<u8> = (0u8..=255).cycle().take(64 * 64 * 4).collect();
    fs::write(
        &path,
        reze_tex::png_enc::encode_rgba8_png(64, &pixels).unwrap(),
    )
    .unwrap();
    let mut native = def("image_uv_blend", &path);
    if let reze_types::TextureRecipe::Mat { metal, .. } = &mut native.recipe {
        *metal = Some(1.0);
    }
    let maps = generate_textures(&native).unwrap();
    let out = Picture::decode(&maps.albedo_png, "native").unwrap();
    assert_eq!(out.rgba.as_flattened(), pixels);
    let rgb: Vec<_> = pixels
        .chunks_exact(4)
        .flat_map(|p| &p[..3])
        .copied()
        .collect();
    let expected = reze_tex::recipes::compute_stats(
        &rgb,
        &[128, 128, 255].repeat(64 * 64),
        &[255, 153, 255].repeat(64 * 64),
    );
    assert_eq!(maps.stats, expected);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn transparent_blue_does_not_tint_a_red_edge_when_tiling_or_resizing() {
    let dir = folder("edge");
    let path = dir.join("border.png");
    let mut png = Vec::new();
    let mut enc = png::Encoder::new(&mut png, 2, 1);
    enc.set_color(png::ColorType::Rgba);
    enc.write_header()
        .unwrap()
        .write_image_data(&[255, 0, 0, 255, 0, 0, 255, 0])
        .unwrap();
    fs::write(&path, png).unwrap();
    let pixel = |name: &str| {
        let m = generate_textures(&def(name, &path)).unwrap();
        Picture::decode(&m.albedo_png, name).unwrap().rgba
    };
    let plain = pixel("image");
    let wrapped = pixel("image_blend");
    let native = pixel("image_uv_blend");
    // The opaque picture is averaged over each pixel, so like the native one its center is half a pixel in.
    assert_eq!(plain[32], [124, 0, 131, 255]);
    assert_eq!(wrapped[32], [255, 0, 0, 128]);
    assert_eq!(wrapped[0], wrapped[32]);
    assert_eq!(native[31], [255, 0, 0, 131]);
    assert_eq!(native[32], [255, 0, 0, 124]);
    for p in wrapped.iter().chain(&native).filter(|p| p[3] != 0) {
        assert_eq!(p[..3], [255, 0, 0], "{p:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}
