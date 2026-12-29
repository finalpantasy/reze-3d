//! Finishes of real vehicles: what the maps hold and what the exporter is told.

use reze_tex::{generate_textures, recipes::generate_raw_maps};
use reze_types::{TextureDef, TextureRecipe};

fn def(recipe: serde_json::Value) -> TextureDef {
    TextureDef { id: "t".into(), size: 512, recipe: serde_json::from_value(recipe).unwrap() }
}

fn slope(normal: &[u8]) -> f64 {
    let one = |p: &[u8]| (0..2).map(|k| (p[k] as f64 / 127.5 - 1.0).powi(2)).sum::<f64>();
    (normal.chunks(3).map(one).sum::<f64>() * 3.0 / normal.len() as f64).sqrt()
}

/// The lacquer ripple is too shallow for 8 bits, so the maps hold it 32 times too steep and the
/// material scales it back. True slope: a few thousandths, as on a sprayed body.
#[test]
fn lacquer_ripple_survives_eight_bits_at_its_true_depth() {
    let mat = serde_json::json!({"kind": "mat", "name": "tint_orange_peel", "repeat": 0.4});
    let made = generate_textures(&def(mat.clone())).unwrap();
    assert!(made.content_hash.contains("coat_normal=1") && made.content_hash.contains("normal_scale=0.03125"));
    let mut reader = png::Decoder::new(std::io::Cursor::new(&made.normal_png)).read_info().unwrap();
    let mut img = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut img).unwrap();
    let stored = slope(&img);
    assert!((0.02..0.35).contains(&stored), "stored slope {stored}");
    let real = stored / 32.0;
    assert!((0.0008..0.012).contains(&real), "real slope {real}");
    // under wear or dirt the relief is baked at its true depth, and stays in the base layer
    let worn = serde_json::json!({"kind": "finish", "base": {"kind": "mat", "name": "dyed_orange_peel", "repeat": 0.4, "colors": [[0.8, 0.4, 0.0]]}});
    let recipe: TextureRecipe = serde_json::from_value(worn).unwrap();
    let tag = reze_tex::with_extensions("h".into(), &recipe);
    assert!(tag.contains("coat=1") && !tag.contains("coat_normal") && !tag.contains("normal_scale"), "{tag}");
}

/// Relief you can feel, none so deep that it reads as pebbles.
#[test]
fn grain_depth_is_in_the_range_of_the_real_thing() {
    for (name, repeat) in [("molded_plastic", 0.1), ("dash_skin", 0.1), ("tire_rubber", 0.1), ("cast_aluminum", 0.1), ("velour", 0.1), ("felt", 0.1)] {
        let recipe = serde_json::from_value(serde_json::json!({"kind": "mat", "name": name, "repeat": repeat})).unwrap();
        let s = slope(&generate_raw_maps(512, &recipe).normal_rgb);
        assert!((0.04..0.6).contains(&s), "{name}: slope {s}");
    }
}
