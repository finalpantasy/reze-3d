use reze_tex::{
    generate_textures, picture::Picture, png_enc::encode_rgb8_png, recipes::generate_raw_maps,
};
use reze_types::TextureDef;
use std::io::Cursor;

fn material(name: &str) -> TextureDef {
    TextureDef {
        id: "cover".into(),
        size: 256,
        recipe: serde_json::from_value(serde_json::json!({
            "kind": "mat", "name": name, "repeat": 0.4
        }))
        .unwrap(),
    }
}

fn color_type(bytes: &[u8]) -> png::ColorType {
    png::Decoder::new(Cursor::new(bytes))
        .read_info()
        .unwrap()
        .info()
        .color_type
}

#[test]
fn a_tintable_grain_stores_one_channel_with_the_same_srgb_values() {
    let def = material("tint_leather");
    let raw = generate_raw_maps(def.size, &def.recipe);
    let maps = generate_textures(&def).unwrap();
    let original = encode_rgb8_png(def.size, &raw.albedo_rgb).unwrap();
    assert_eq!(color_type(&maps.albedo_png), png::ColorType::Grayscale);
    assert!(maps.albedo_png.len() < original.len());
    let decoded = Picture::decode(&maps.albedo_png, "albedo").unwrap();
    assert_eq!((decoded.w, decoded.h), (256, 256));
    for (p, rgb) in decoded.rgba.iter().zip(raw.albedo_rgb.chunks_exact(3)) {
        assert_eq!(*p, [rgb[0], rgb[1], rgb[2], 255]);
    }
    assert_eq!(
        maps.normal_png,
        encode_rgb8_png(def.size, &raw.normal_rgb).unwrap()
    );
    assert_eq!(
        maps.orm_png,
        encode_rgb8_png(def.size, &raw.orm_rgb).unwrap()
    );
    assert!(maps.content_hash.contains(";tint=1"));
    assert_eq!(maps, generate_textures(&def).unwrap());
}

#[test]
fn ordinary_and_dyed_materials_keep_rgb_color() {
    for name in ["leather", "dyed_leather", "cast_iron"] {
        let maps = generate_textures(&material(name)).unwrap();
        assert_eq!(color_type(&maps.albedo_png), png::ColorType::Rgb);
    }
}
