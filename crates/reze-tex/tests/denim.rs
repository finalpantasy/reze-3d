use reze_tex::{mat, recipes::generate_raw_maps, with_extensions};
use reze_types::TextureRecipe;

fn denim(repeat: f32) -> TextureRecipe {
    serde_json::from_value(serde_json::json!({
        "kind": "mat", "name": "denim", "repeat": repeat, "seed": 12
    }))
    .unwrap()
}

#[test]
fn twill_moves_one_pick_per_end_and_returns_after_four() {
    let ctx = mat::Ctx {
        a: [0.10, 0.18, 0.30],
        b: [0.78, 0.74, 0.65],
        repeat: 0.08,
        seed: 47,
        texel_m: 0.08 / 4096.0,
    };
    for row in 0..12 {
        let mut exposed = Vec::new();
        for col in 0..12 {
            let p = mat::texel(
                "denim",
                &ctx,
                (col as f32 + 0.5) / 200.,
                (row as f32 + 0.5) / 160.,
            );
            if p.c[0] > p.c[2] {
                exposed.push(col);
            }
            assert_eq!(p.m, 0.);
            assert!((0.45..0.98).contains(&p.r));
        }
        let offset = row % 4;
        assert_eq!(exposed, [offset, offset + 4, offset + 8]);
    }
}

#[test]
fn cotton_has_sheen_and_fine_relief_but_subpixel_threads_do_not_alias() {
    assert!(with_extensions("h".into(), &denim(0.08)).contains("sheen="));
    let close = generate_raw_maps(512, &denim(0.016));
    assert!(close.stats.roughness_std > 0.02);
    assert!(close.stats.normal_b_mean < 0.999);
    assert!(close.orm_rgb.chunks_exact(3).all(|p| p[2] == 0));
    let far = generate_raw_maps(128, &denim(0.32));
    assert!(far.normal_rgb.chunks_exact(3).all(|p| p == [128, 128, 255]));
    assert!(far
        .albedo_rgb
        .chunks_exact(3)
        .any(|p| *p != far.albedo_rgb[..3]));
}
