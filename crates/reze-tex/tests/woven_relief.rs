//! The same threads should not stand taller on a smaller texture.
use reze_tex::{
    bake_mesh_content_hash, recipe_content_hash, recipes::generate_raw_maps, MeshBakeOptions,
};
use reze_types::{MeshData, TextureDef, TextureRecipe};
use serde_json::json;
use sha2::{Digest, Sha256};

#[test]
fn woven_relief_tracks_thread_width_across_resolutions() {
    let weave: TextureRecipe = serde_json::from_value(json!({"kind":"woven_fabric"})).unwrap();
    for size in [256, 512, 1024] {
        let maps = generate_raw_maps(size, &weave);
        // Measure actual tilt after tangent normal encoding. The default
        // weave used to rise from 18.5 degrees at 1024 to 47 degrees at 256.
        let mean = maps
            .normal_rgb
            .chunks_exact(3)
            .map(|p| {
                let [x, y, z] = [0, 1, 2].map(|i| p[i] as f64 - 127.5);
                x.hypot(y).atan2(z).to_degrees()
            })
            .sum::<f64>()
            / f64::from(size * size);
        assert!((16.0..20.0).contains(&mean), "{size}: mean tilt {mean}");
        if size == 1024 {
            // Keep the pre-correction normal bytes, including both channel signs.
            assert_eq!(
                format!("{:x}", Sha256::digest(&maps.normal_rgb)),
                "2eba962933f148cc1f7d10975eb1d471e0fc1ec9c2f47ddba5ea24f9742f612b"
            );
        }
    }
}

#[test]
fn saved_looks_and_mesh_bakes_only_change_identity_when_the_weave_changes() {
    let weave = json!({"kind":"woven_fabric"});
    let metal = json!({"kind":"brushed_metal"});
    let finish = json!({"kind":"finish","base":weave});
    let coated = json!({"kind":"finish","base":metal, "layers":[{"kind":"coat","coat":{
        "mask":{"ramp":{"dir":[0,1,0],"from":0.2,"to":0.4}},
        "look":finish
    }}]});
    let composite = json!({"kind":"composite","base":weave,"decals":[]});
    for value in [&weave, &finish, &coated, &composite, &metal] {
        let recipe: TextureRecipe = serde_json::from_value(value.clone()).unwrap();
        for size in [256u32, 1024, 2048] {
            let texture = TextureDef {
                id: "look".into(),
                size,
                recipe: recipe.clone(),
            };
            let old = Sha256::new()
                .chain_update(size.to_le_bytes())
                .chain_update(recipe.canonical_bytes());
            assert_eq!(
                recipe_content_hash(&texture).unwrap() == format!("{:x}", old.finalize()),
                size == 1024 || value == &metal,
                "{size}: {value}"
            );
        }
    }

    // Pre-correction hashes of a masked weave on a metal base. No file
    // sources or geometry bytes are needed to test the nested recipe.
    let bake = |size| {
        let opts = MeshBakeOptions {
            size,
            base_recipe: serde_json::from_value(coated.clone()).unwrap(),
            ..Default::default()
        };
        bake_mesh_content_hash(&MeshData::default(), &opts).unwrap()
    };
    assert_ne!(
        bake(256),
        "9a2eadd24d9376dabf6ccdaf659544dca19fe8ab77de66fbe5d1ef3009976c76"
    );
    assert_eq!(
        bake(1024),
        "5df8c19f85327063646ecd1da42200f8cf64399c7f7d88a4fa1d9d89b96556d5"
    );
}
