use reze_tex::recipes::generate_raw_maps;
use reze_types::{SurfacePattern, TextureRecipe};
use SurfacePattern::*;

const ALL: [SurfacePattern; 8] = [
    Brick, Planks, Wood, Stone, Concrete, Checker, Plaster, RoofTile,
];

fn recipe(pattern: SurfacePattern, seed: u64) -> TextureRecipe {
    TextureRecipe::Surface {
        pattern,
        color_a: None,
        color_b: None,
        scale: None,
        normal_strength: None,
        seed,
    }
}

/// Mean difference between column (or row) `i` and the one after it, wrapping.
fn step(img: &[u8], s: usize, i: usize, rows: bool) -> f64 {
    let at = |i: usize, j: usize| {
        let (x, y) = if rows { (j, i) } else { (i, j) };
        &img[(y * s + x) * 3..][..3]
    };
    let j = (i + 1) % s;
    (0..s)
        .flat_map(|k| at(i, k).iter().zip(at(j, k)))
        .map(|(&a, &b)| (a as f64 - b as f64).abs())
        .sum::<f64>()
        / (s * 3) as f64
}

#[test]
fn surface_maps_have_no_seam_at_the_edges() {
    for p in ALL {
        let m = generate_raw_maps(256, &recipe(p, 3));
        for (name, img) in [("albedo", &m.albedo_rgb), ("normal", &m.normal_rgb)] {
            for rows in [false, true] {
                let inside = (0..255).map(|i| step(img, 256, i, rows)).fold(0.0, f64::max);
                let across = step(img, 256, 255, rows);
                assert!(
                    across <= inside * 1.1 + 0.5,
                    "{p:?} {name} rows={rows}: {across:.2} across the edge, {inside:.2} inside"
                );
            }
        }
    }
}

#[test]
fn surface_maps_are_not_flat_and_are_deterministic() {
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for p in ALL {
        let m = generate_raw_maps(256, &recipe(p, 1));
        let again = generate_raw_maps(256, &recipe(p, 1));
        assert_eq!(m.albedo_rgb, again.albedo_rgb, "{p:?}");
        assert_eq!(m.normal_rgb, again.normal_rgb, "{p:?}");
        assert_eq!(m.orm_rgb, again.orm_rgb, "{p:?}");
        assert_ne!(m.albedo_rgb, generate_raw_maps(256, &recipe(p, 2)).albedo_rgb, "{p:?} seed");
        for (name, img) in [("albedo", &m.albedo_rgb), ("normal", &m.normal_rgb)] {
            let (lo, hi) = img.chunks_exact(3).fold((255, 0), |(lo, hi), c| (c[0].min(lo), c[0].max(hi)));
            assert!(hi - lo > if name == "normal" { 6 } else { 12 }, "{p:?} {name} is flat: {lo}..{hi}");
        }
        assert!(m.stats.roughness_std >= 0.05, "{p:?} roughness");
        assert!(m.stats.normal_b_mean >= 0.85, "{p:?} relief too strong: {}", m.stats.normal_b_mean);
        assert_eq!(m.stats.metallic_mid_share, 0.0);
        assert!(!seen.contains(&m.albedo_rgb), "{p:?} repeats another pattern");
        seen.push(m.albedo_rgb);
    }
}

#[test]
fn surface_recipe_bytes_differ_by_every_field() {
    let base = recipe(Brick, 1).canonical_bytes();
    assert_ne!(base, recipe(Stone, 1).canonical_bytes());
    let with = |color_a, color_b, scale, normal_strength| {
        TextureRecipe::Surface {
            pattern: Brick,
            color_a,
            color_b,
            scale,
            normal_strength,
            seed: 1,
        }
        .canonical_bytes()
    };
    let c = Some([0.5; 3]);
    let all = [
        base,
        with(c, None, None, None),
        with(None, c, None, None),
        with(None, None, Some(2.0), None),
        with(None, None, None, Some(2.0)),
    ];
    for (i, a) in all.iter().enumerate() {
        assert!(all[i + 1..].iter().all(|b| a != b), "field {i}");
    }
}

#[test]
fn named_materials_have_no_seam_at_the_edges() {
    let mut bad = Vec::new();
    for info in reze_tex::mat::ALL.iter().filter(|m| m.name != "image") {
        let m = generate_raw_maps(256, &TextureRecipe::Mat {
            name: info.name.into(), colors: vec![], repeat: info.repeat, rough: None, metal: None,
            path: None, relief: None, emissive_strength: None, seed: 5,
        });
        for (map, img) in [("albedo", &m.albedo_rgb), ("normal", &m.normal_rgb), ("orm", &m.orm_rgb)] {
            for rows in [false, true] {
                let inside = (0..255).map(|i| step(img, 256, i, rows)).fold(0.0, f64::max);
                let across = step(img, 256, 255, rows);
                if across > inside * 1.1 + 0.5 {
                    bad.push(format!("{} {map} rows={rows}: {across:.2} across the edge, {inside:.2} inside", info.name));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
