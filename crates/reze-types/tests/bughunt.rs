use reze_types::TextureRecipe;

#[test]
fn a_missing_roughness_has_its_own_cache_key() {
    let metal = |roughness_base| TextureRecipe::BrushedMetal {
        base_color: [0.7; 3],
        roughness_base,
        streak_strength: None,
        radial: false,
        normal_strength: None,
        seed: 1,
    };
    assert_ne!(metal(None).canonical_bytes(), metal(Some(-1.0)).canonical_bytes());
}
