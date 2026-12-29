//! Shadow in the hollows of a made material follows how deep they really are.
use reze_tex::{mat, recipes::generate_raw_maps};
use reze_types::TextureRecipe;

fn darkest(name: &str) -> u8 {
    let recipe: TextureRecipe =
        serde_json::from_value(serde_json::json!({"kind": "mat", "name": name, "repeat": mat::info(name).unwrap().repeat}))
            .unwrap();
    generate_raw_maps(256, &recipe).orm_rgb.chunks(3).map(|p| p[0]).min().unwrap()
}

#[test]
fn a_film_of_paint_has_no_dark_spots() {
    for name in ["paint", "powder_coat", "enamel_paint"] {
        assert!(darkest(name) >= 240, "{name}: {}", darkest(name));
    }
}

#[test]
fn deep_surfaces_keep_their_shadows() {
    for name in ["gravel", "brick", "soil", "wood", "leather"] {
        assert!(darkest(name) < 220, "{name}: {}", darkest(name));
    }
}
