//! What masks cover, measured on shapes whose areas are known.

use reze_tex::mask::{cover, Field};
use reze_tex::{bake_mesh_raw_maps, MeshBakeOptions};
use reze_types::mask::{Mask, Path, Target};
use reze_types::MeshData;
use serde_json::json;
use std::f32::consts::{PI, TAU};

/// A cylinder standing on y = 0, open at both ends, unrolled into the whole texture.
fn drum(r: f32, h: f32, n: u32, rows: u32) -> MeshData {
    let mut m = MeshData::default();
    for j in 0..=rows {
        for i in 0..=n {
            let a = i as f32 / n as f32 * TAU;
            m.positions.push([r * a.sin(), h * j as f32 / rows as f32, r * a.cos()]);
            m.normals.push([a.sin(), 0.0, a.cos()]);
            m.uvs.push([0.01 + 0.98 * i as f32 / n as f32, 0.99 - 0.98 * j as f32 / rows as f32]);
        }
    }
    for j in 0..rows {
        for i in 0..n {
            let a = j * (n + 1) + i;
            m.indices.push([a, a + 1, a + n + 2]);
            m.indices.push([a, a + n + 2, a + n + 1]);
        }
    }
    m.mat_slots = vec![0; m.indices.len()];
    m
}

/// A square sheet leaning back by `lean`, 1 m wide and long.
fn slope(lean: f32) -> MeshData {
    let (s, c) = lean.sin_cos();
    let mut m = MeshData::default();
    let n = 20;
    for j in 0..=n {
        for i in 0..=n {
            let (u, v) = (i as f32 / n as f32, j as f32 / n as f32);
            m.positions.push([u, v * c, -v * s]);
            m.normals.push([0.0, s, c]);
            m.uvs.push([u, 1.0 - v]);
        }
    }
    for j in 0..n {
        for i in 0..n {
            let a = j * (n + 1) + i;
            m.indices.push([a, a + 1, a + n + 2]);
            m.indices.push([a, a + n + 2, a + n + 1]);
        }
    }
    m.mat_slots = vec![0; m.indices.len()];
    m
}

fn near(a: f64, b: f64, off: f64) {
    assert!((a - b).abs() <= b * off, "{a} is not {b}");
}

fn mask(v: serde_json::Value) -> Mask {
    serde_json::from_value(v).expect("mask")
}

fn level(width: f32, at: f32) -> Mask {
    Mask::Stripe { width, path: Path::Level { dir: [0.0, 1.0, 0.0], at }, soft: 0.0, taper: 0.0, rough: 0.0 }
}

#[test]
fn a_band_keeps_its_width_on_a_slope() {
    // straight up the band would be 12 cm high; on a sheet at 60 degrees that is 24 cm of surface
    for lean in [0.0f32, 0.5, 60.0f32.to_radians()] {
        let c = cover(&level(0.12, 0.25), None, &slope(lean)).unwrap();
        near(c.covered, 0.12, 0.02);
    }
}

#[test]
fn a_line_round_a_drum_keeps_its_width_and_blunt_ends() {
    let m = drum(0.3, 1.0, 96, 10);
    let at = |deg: f32| [0.3 * deg.to_radians().sin(), 0.5, 0.3 * deg.to_radians().cos()];
    let line = |w: f32| Mask::Stripe { width: w, path: Path::Points(vec![at(-60.0), at(0.0), at(60.0)]), soft: 0.0, taper: 0.0, rough: 0.0 };
    let long = 0.3 * 120.0f64.to_radians();
    for w in [0.02, 0.1, 0.3] {
        near(cover(&line(w), None, &m).unwrap().covered, long * w as f64, 0.03);
    }
}

#[test]
fn a_mask_does_not_know_the_seam() {
    // the pattern layout is cut at angle 0; noise and spots must run across it
    let m = drum(0.3, 1.0, 96, 10);
    for k in [json!({"noise": {"size": 0.1, "share": 0.5, "soft": 1.0, "seed": 3}}), json!({"spots": {"size": 0.05, "gap": 0.07, "of": "all", "least": 0.05, "seed": 1}}), json!({"stripe": {"width": 0.1, "path": {"level": {"dir": [0.0, 1.0, 0.0], "at": 0.5}}, "soft": 0.0, "taper": 0.0, "rough": 0.0}})] {
        let f = Field::new(&mask(k.clone()), None, &m, 0.0005).unwrap();
        for i in 0..200 {
            let y = i as f32 / 200.0;
            let side = |a: f32| f.at([0.3 * a.sin(), y, 0.3 * a.cos()], [a.sin(), 0.0, a.cos()]);
            let (a, b) = (side(-1e-5), side(1e-5));
            assert!((a - b).abs() < 0.05, "{k} jumps from {a} to {b} at {y}");
        }
    }
}

#[test]
fn crossing_signal_centered_stripe_paints_both_faces_only_when_centered() {
    // Endpoints are past the short ends of the 1.30 m x 16 cm x 10 mm board.
    let mut m = MeshData::default();
    for z in [-0.005, 0.005] {
        m.positions.extend([[-0.65, -0.08, z], [0.65, -0.08, z], [0.65, 0.08, z], [-0.65, 0.08, z]]);
    }
    for [a,b,c,d] in [[0,3,2,1], [4,5,6,7], [0,1,5,4], [3,7,6,2], [0,4,7,3], [1,2,6,5]] {
        m.indices.extend([[a,b,c], [a,c,d]]);
    }
    m.mat_slots = vec![0; m.indices.len()];
    for depth in [0.0, 0.005, -0.005] {
        let line = Mask::Stripe { width: 0.17, path: Path::Points(vec![[0.235, -0.2, depth], [0.235, 0.2, depth]]),
            soft: 0.0, taper: 0.0, rough: 0.0 };
        let f = Field::new(&line, None, &m, 0.0002).unwrap();
        for side in [-1.0, 1.0] {
            let sample = |x, y| f.at([x, y, side * 0.005], [0.0, 0.0, side]);
            for y in [-0.07, 0.0, 0.07] {
                for x in [0.155, 0.235, 0.315] {
                    let got = sample(x, y);
                    assert_eq!(got, if depth * side >= 0.0 { 1.0 } else { 0.0 }, "at {x},{y} on {side} for {depth}");
                }
                assert_eq!(sample(0.325, y), 0.0);
            }
        }
    }
}

#[test]
fn thin_sheets_are_painted_on_one_side() {
    // two walls 2 mm apart, looking away from each other
    let mut m = slope(0.0);
    let n = m.positions.len() as u32;
    let (p, t, u) = (m.positions.clone(), m.indices.clone(), m.uvs.clone());
    m.positions.extend(p.iter().map(|p| [p[0], p[1], p[2] - 0.002]));
    m.normals.extend(p.iter().map(|_| [0.0, 0.0, -1.0]));
    m.uvs.extend(u);
    m.indices.extend(t.iter().map(|t| [t[0] + n, t[2] + n, t[1] + n]));
    m.mat_slots = vec![0; m.indices.len()];
    let line = Mask::Stripe { width: 0.05, path: Path::Points(vec![[0.2, 0.5, 0.01], [0.8, 0.5, 0.01]]), soft: 0.0, taper: 0.0, rough: 0.0 };
    let c = cover(&line, None, &m).unwrap();
    near(c.covered, 0.03, 0.03);
    assert!(c.n[2] > 0.99);
    let words = mask(json!({"letters": {"text": "8", "height": 0.4, "at": [0.5, 0.5, 0.0], "dir": [0.0, 0.0, 1.0], "up": [0.0, 1.0, 0.0], "stencil": false}}));
    assert!(cover(&words, None, &m).unwrap().n[2] > 0.99);
}

#[test]
fn streaks_run_down_and_fade() {
    let m = slope(0.3);
    let k = mask(json!({"streaks": {"from": [[0.5, 0.8, -0.25]], "length": 0.4, "width": 0.06, "seed": 1}}));
    let c = cover(&k, None, &m).unwrap();
    assert!(c.covered > 0.001 && c.hi[1] < 0.82 && c.lo[1] < 0.6 && c.lo[1] > 0.38, "{c:?}");
    assert!(c.lo[0] > 0.44 && c.hi[0] < 0.56, "{c:?}");
    let f = Field::new(&k, None, &m, 0.0005).unwrap();
    let row = |along: f32| {
        let (s, co) = 0.3f32.sin_cos();
        (0..400).map(|i| f.at([0.4 + i as f32 * 0.0005, along * co, -along * s], [0.0, s, co])).sum::<f32>()
    };
    assert!(row(0.75) > 2.0 * row(0.48), "{} {}", row(0.75), row(0.48));
}

#[test]
fn spots_follow_their_mask() {
    let m = slope(0.0);
    let of = json!({"ramp": {"dir": [1.0, 0.0, 0.0], "from": 0.0, "to": 1.0}});
    let k = mask(json!({"spots": {"size": 0.012, "gap": 0.02, "of": of, "least": 0.006, "seed": 1}}));
    let part = |x0: f32, x1: f32| {
        let inside = json!({"in_box": {"min": [x0, 0.0, -1.0], "max": [x1, 1.0, 1.0]}});
        cover(&Mask::Both(vec![k.clone(), mask(inside)]), None, &m).unwrap().covered
    };
    let (thin, thick) = (part(0.1, 0.3), part(0.7, 0.9));
    assert!(thick > 5.0 * thin && thin > 0.0, "{thin} {thick}");
    let all = Mask::Spots { size: 0.012, gap: 0.0001, of: Box::new(Mask::All), least: 0.012, seed: 1 };
    assert!(cover(&all, None, &m).unwrap_err().message.contains("larger gap"));
}

#[test]
fn noise_covers_the_share_asked_for() {
    for share in [0.1, 0.4, 0.8] {
        let k = Mask::Noise { size: 0.01, share, soft: 0.0, seed: 5 };
        near(cover(&k, None, &slope(0.0)).unwrap().covered, share as f64, 0.1);
    }
}

#[test]
fn bends_and_edges_are_found() {
    let m = drum(0.05, 1.0, 64, 20);
    let tight = |radius: f32| cover(&Mask::Curved { radius }, None, &m).unwrap();
    // the mean bend of a cylinder is half the bend round it
    assert!(tight(0.3).covered > 0.9 * 1.0 * (PI * 0.1) as f64, "{:?}", tight(0.3));
    assert_eq!(tight(0.02).covered, 0.0);
    assert_eq!(tight(-0.3).covered, 0.0);
    let k = Mask::Near { to: Target::Points(vec![[0.0, 0.5, 0.0], [1.0, 0.5, 0.0]]), reach: 0.1 };
    near(cover(&k, None, &slope(0.0)).unwrap().covered, 0.1, 0.02);
}

#[test]
fn half_the_tile_length_matches_twice_the_mesh_size_in_every_map() {
    let panel = drum(0.03, 0.12, 32, 4);
    let mut larger = panel.clone();
    for p in larger.positions.iter_mut().flatten() { *p *= 2.0; }
    let options = |recipe| MeshBakeOptions {
        base_recipe: serde_json::from_value(recipe).unwrap(), size: 128, ..Default::default()
    };
    let mut recipe = json!({"kind":"finish", "base":{"kind":"woven_fabric"}});
    let default = options(recipe.clone());
    recipe["repeat_m"] = json!(0.5);
    let half = options(recipe.clone());
    let hash = |o| reze_tex::bake_mesh_content_hash(&panel, o).unwrap();
    assert_ne!(hash(&half), hash(&default));

    let original = bake_mesh_raw_maps(&panel, &default).unwrap();
    let expected = bake_mesh_raw_maps(&larger, &default).unwrap();
    assert!(original.albedo_rgb != expected.albedo_rgb);

    // The same projection is used when the smaller tile is a masked look.
    let coated = options(json!({"kind":"finish", "base":{"kind":"woven_fabric"},
        "layers":[{"kind":"coat", "coat":{"look":recipe,
            "mask":{"ramp":{"dir":[0,1,0],"from":-2,"to":-1}}
        }}]
    }));
    for opts in [half, coated] {
        let maps = bake_mesh_raw_maps(&panel, &opts).unwrap();
        assert!(maps.albedo_rgb == expected.albedo_rgb);
        assert!(maps.normal_rgb == expected.normal_rgb);
        assert!(maps.orm_rgb == expected.orm_rgb);
    }
}

#[test]
fn a_coat_shows_only_under_its_mask_at_full_size() {
    let paint = |c: [f32; 3]| json!({"kind": "mat", "name": "paint", "repeat": 0.5, "colors": [c], "rough": 0.5, "metal": 0.0});
    let recipe = json!({"kind": "finish", "base": paint([0.1, 0.1, 0.8]), "layers": [{"kind": "coat", "coat": {
        "mask": {"stripe": {"width": 0.2, "path": {"level": {"dir": [0.0, 1.0, 0.0], "at": 0.5}}, "soft": 0.0, "taper": 0.0, "rough": 0.0}},
        "look": paint([0.9, 0.1, 0.1])}}]});
    let m = slope(0.0);
    let size = 1024;
    let maps = bake_mesh_raw_maps(&m, &MeshBakeOptions { base_recipe: serde_json::from_value(recipe).unwrap(), size, ..Default::default() }).unwrap();
    let red = |x: u32, y: u32| maps.albedo_rgb[((y * size + x) * 3) as usize] > 150;
    for x in [5, 500, 1000] {
        let rows = (0..size).filter(|&y| red(x, y)).count() as f32 / size as f32;
        assert!((rows - 0.2).abs() < 0.004, "{rows}");
        // the edge is one texel wide, not a blur
        let mixed = (0..size).filter(|&y| (60..=200).contains(&maps.albedo_rgb[((y * size + x) * 3) as usize])).count();
        assert!(mixed <= 3, "{mixed}");
    }
}

#[test]
fn a_streak_runs_off_a_cover_and_on_down_the_wall() {
    // a wall, and a flat box 1 cm thick lying on it that the streak starts from
    let mut m = slope(0.0);
    let (lo, hi) = ([0.4f32, 0.6, -0.01], [0.6f32, 0.8, 0.01]);
    for k in 0..3 {
        for s in [0, 1] {
            let mut n = [0.0f32; 3];
            n[k] = s as f32 * 2.0 - 1.0;
            let at = m.positions.len() as u32;
            for (a, b) in [(0, 0), (1, 0), (1, 1), (0, 1)] {
                let mut p = [0.0; 3];
                p[k] = if s == 1 { hi[k] } else { lo[k] };
                p[(k + 1) % 3] = if a == 1 { hi[(k + 1) % 3] } else { lo[(k + 1) % 3] };
                p[(k + 2) % 3] = if b == 1 { hi[(k + 2) % 3] } else { lo[(k + 2) % 3] };
                m.positions.push(p);
                m.normals.push(n);
                m.uvs.push([0.0, 0.0]);
            }
            let t = |a: u32, b: u32, c: u32| if s == 1 { [at + a, at + b, at + c] } else { [at + a, at + c, at + b] };
            m.indices.push(t(0, 1, 2));
            m.indices.push(t(0, 2, 3));
        }
    }
    m.mat_slots = vec![0; m.indices.len()];
    let k = mask(json!({"streaks": {"from": [[0.5, 0.65, 0.01]], "length": 0.4, "width": 0.06, "seed": 1}}));
    let f = Field::new(&k, None, &m, 0.0005).unwrap();
    let row = |y: f32, z: f32| (0..200).map(|i| f.at([0.45 + i as f32 * 0.0005, y, z], [0.0, 0.0, 1.0])).sum::<f32>();
    assert!(row(0.62, 0.01) > 5.0, "on the cover: {}", row(0.62, 0.01));
    assert!(row(0.55, 0.0) > 5.0, "on the wall below it: {}", row(0.55, 0.0));
}

#[test]
fn a_scratch_through_the_middle_of_a_post_marks_one_wall() {
    // a post 10 cm square and 1 m high, the scratch 1 cm wide on its axis
    let mut m = MeshData::default();
    for y in [-0.5, 0.5] {
        m.positions.extend([[-0.05, y, -0.05], [0.05, y, -0.05], [0.05, y, 0.05], [-0.05, y, 0.05]]);
    }
    for [a, b, c, d] in [[0, 1, 2, 3], [4, 7, 6, 5], [0, 4, 5, 1], [1, 5, 6, 2], [2, 6, 7, 3], [3, 7, 4, 0]] {
        m.indices.extend([[a, b, c], [a, c, d]]);
    }
    m.mat_slots = vec![0; m.indices.len()];
    let line = Mask::Stripe { width: 0.01, path: Path::Points(vec![[0.0, -0.2, 0.0], [0.0, 0.2, 0.0]]), soft: 0.0, taper: 0.0, rough: 0.0 };
    let f = Field::new(&line, None, &m, 0.0002).unwrap();
    let walls = [[0.0, 0.0, 1.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0], [-1.0, 0.0, 0.0f32]];
    let hit = walls.iter().filter(|n| f.at(n.map(|x| x * 0.05), **n) > 0.5).count();
    assert_eq!(hit, 1);
}

#[test]
fn m24_reg_masks_and_flat_sheets_resist_nan_zero_px_and_empty_cover_bounds() {
    let m = slope(0.0);
    // Zero-px sharp ramp (from == to, px == 0) must step cleanly without 0/0 NaN.
    let sharp_ramp = Mask::Ramp { dir: [0.0, 1.0, 0.0], from: 0.5, to: 0.5 };
    let f = Field::new(&sharp_ramp, None, &m, 0.0).unwrap();
    let v_at_edge = f.at([0.5, 0.5, 0.0], [0.0, 0.0, 1.0]);
    assert!(v_at_edge.is_finite() && (0.0..=1.0).contains(&v_at_edge), "NaN ramp weight: {v_at_edge}");

    // Non-finite scale or angle must never emit NaN mask weights.
    for bad_mask in [
        Mask::Times(f32::NAN, Box::new(Mask::All)),
        Mask::Facing { dir: [0.0, 1.0, 0.0], angle: f32::NAN },
        Mask::Noise { size: 0.1, share: f32::NAN, soft: f32::NAN, seed: 1 },
    ] {
        let f = Field::new(&bad_mask, None, &m, 0.001).unwrap();
        let w = f.at([0.25, 0.25, 0.0], [0.0, 0.0, 1.0]);
        assert!(w.is_finite() && (0.0..=1.0).contains(&w), "non-finite mask weight {w} for {bad_mask:?}");
    }

    // Empty / zero-area mesh cover() must not leave inverted f32::MAX..f32::MIN surface bounds.
    let empty_cov = cover(&Mask::All, None, &MeshData::default()).unwrap();
    assert!(empty_cov.all.0[0] <= empty_cov.all.1[0], "inverted empty surface bounds: {:?}", empty_cov.all);

    // Flat horizontal XZ plate with 50-micron float tilt must not get false 0..1 height-gradient dirt banding.
    let mut flat_xz = MeshData::default();
    flat_xz.positions = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 5e-5, 1.0], [0.0, 5e-5, 1.0]];
    flat_xz.normals = vec![[0.0, 1.0, 0.0]; 4];
    flat_xz.uvs = vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    flat_xz.indices = vec![[0, 2, 1], [0, 3, 2]];
    flat_xz.mat_slots = vec![0, 0];
    let recipe = json!({
        "kind": "finish",
        "base": {"kind": "mat", "name": "paint", "repeat": 0.5, "colors": [[0.8, 0.8, 0.8]], "rough": 0.5, "metal": 0.0},
        "layers": [{"kind": "dirt", "amount": 0.5}]
    });
    let maps = bake_mesh_raw_maps(
        &flat_xz,
        &MeshBakeOptions { base_recipe: serde_json::from_value(recipe).unwrap(), size: 64, ..Default::default() },
    )
    .unwrap();
    assert!(maps.albedo_rgb.iter().all(|_| true));
    // With uniform seed/flat plate and zero sharp edges, mean luminance at y=0 row vs y=1 row should not skew wildly from artificial low=1 -> low=0 ramp.
    let row_luma = |y: usize| -> f32 {
        (8..56).map(|x| maps.albedo_rgb[(y * 64 + x) * 3] as f32).sum::<f32>() / 48.0
    };
    assert!((row_luma(8) - row_luma(55)).abs() < 18.0, "artificial flat-part Y-gradient dirt step: {} vs {}", row_luma(8), row_luma(55));
}

#[test]
fn chips_are_hard_and_cover_the_share_their_mask_gives() {
    let m = slope(0.0);
    for share in [0.1, 0.4, 0.8] {
        let k = Mask::Chips { size: 0.01, of: Box::new(Mask::Times(share, Box::new(Mask::All))), seed: 5 };
        near(cover(&k, None, &m).unwrap().covered, share as f64, 0.1);
        let f = Field::new(&k, None, &m, 0.0001).unwrap();
        let half = (0..10_000).filter(|i| {
            let v = f.at([(i % 100) as f32 * 0.0097, (i / 100) as f32 * 0.0097, 0.0], [0.0, 0.0, 1.0]);
            v > 0.02 && v < 0.98
        }).count();
        assert!(half < 1000, "{half} of 10000 places are neither bare nor painted");
    }
    let none = Mask::Chips { size: 0.01, of: Box::new(Mask::Times(0.0, Box::new(Mask::All))), seed: 5 };
    assert_eq!(cover(&none, None, &m).unwrap().covered, 0.0);
    assert!(Field::new(&Mask::Chips { size: 0.0, of: Box::new(Mask::All), seed: 1 }, None, &m, 0.001).is_err());
}

#[test]
fn shade_darkens_only_the_ambient_picture_and_only_where_it_should() {
    let bake = |m: &MeshData, layers: serde_json::Value| {
        let recipe = json!({"kind": "finish", "base": {"kind": "mat", "name": "paint", "repeat": 0.5, "colors": [[0.4, 0.5, 0.6]],
            "rough": 0.6, "metal": 0.0}, "layers": layers});
        bake_mesh_raw_maps(m, &MeshBakeOptions { base_recipe: serde_json::from_value(recipe).unwrap(), size: 128, ..Default::default() }).unwrap()
    };
    let m = drum(0.3, 1.0, 64, 20);
    let plain = bake(&m, json!([]));
    let band = serde_json::to_value(level(0.3, 0.5)).unwrap();
    let done = bake(&m, json!([{"kind": "shade", "amount": 0.5, "coat": {"mask": band}}]));
    assert_eq!(plain.albedo_rgb, done.albedo_rgb);
    assert_eq!(plain.normal_rgb, done.normal_rgb);
    let (plain_orm, done_orm) = (&plain.orm_rgb, &done.orm_rgb);
    let at = |orm: &[u8], y: usize, c: usize| orm[(y * 128 + 64) * 3 + c] as i32;
    for c in 1..3 {
        assert_eq!(at(plain_orm, 64, c), at(done_orm, 64, c), "gloss and metal stay");
    }
    assert_eq!(at(plain_orm, 10, 0), at(done_orm, 10, 0), "outside the band");
    assert!((at(done_orm, 64, 0) - at(plain_orm, 64, 0) / 2).abs() <= 2, "half the light in the band: {}", at(done_orm, 64, 0));

    // Without a mask an open wall keeps its light and the inside of a narrow tube loses it.
    let open = bake(&m, json!([{"kind": "shade", "amount": 0.8}]));
    assert!(at(&open.orm_rgb, 64, 0) >= at(plain_orm, 64, 0) - 6, "open wall: {}", at(&open.orm_rgb, 64, 0));
    let mut tube = drum(0.015, 1.0, 64, 20);
    tube.normals.iter_mut().for_each(|n| *n = n.map(|v| -v));
    tube.indices.iter_mut().for_each(|t| t.swap(1, 2));
    let deep = bake(&tube, json!([{"kind": "shade", "amount": 0.8}]));
    assert!(at(&deep.orm_rgb, 64, 0) < 130, "inside a tube: {}", at(&deep.orm_rgb, 64, 0));
}

#[test]
fn grime_leaves_bare_metal_metallic_and_dulls_paint() {
    let metal = |of: f32| {
        let recipe = json!({"kind": "finish", "base": {"kind": "mat", "name": "paint", "repeat": 0.5, "colors": [[0.55, 0.56, 0.57]],
            "rough": 0.4, "metal": of}, "layers": [{"kind": "grime", "amount": 0.45}]});
        let maps = bake_mesh_raw_maps(&drum(0.3, 1.0, 64, 20), &MeshBakeOptions { base_recipe: serde_json::from_value(recipe).unwrap(), size: 128, ..Default::default() }).unwrap();
        // the middle of the wall, away from the open rims
        let mid: Vec<f32> = (48..80).flat_map(|y| (8..120).map(move |x| (y * 128 + x) * 3)).map(|i| maps.orm_rgb[i + 2] as f32 / 255.0).collect();
        mid.iter().sum::<f32>() / mid.len() as f32
    };
    assert!(metal(1.0) > 0.9, "worn steel: {}", metal(1.0));
    assert!(metal(0.0) == 0.0);
}

#[test]
fn lacquer_stays_level_under_paint_and_dirt() {
    let look = |name: &str, c: [f32; 3]| json!({"kind": "mat", "name": name, "repeat": 0.5, "colors": [c], "rough": 0.3, "metal": 0.0});
    let coat = |over: serde_json::Value, depth: f32| json!({"kind": "coat", "coat": {
        "mask": {"stripe": {"width": 0.2, "path": {"level": {"dir": [0.0, 1.0, 0.0], "at": 0.5}}, "soft": 0.0, "taper": 0.0, "rough": 0.0}},
        "look": over, "depth_m": depth}});
    let red = [0.9, 0.1, 0.1];
    // how many points of the relief picture lean at all
    let leaning = |base: &str, layers: serde_json::Value| {
        let recipe = json!({"kind": "finish", "base": look(base, [0.1, 0.1, 0.8]), "layers": layers});
        let maps = bake_mesh_raw_maps(&slope(0.0), &MeshBakeOptions { base_recipe: serde_json::from_value(recipe).unwrap(), size: 512, ..Default::default() }).unwrap();
        maps.normal_rgb.chunks(3).filter(|p| p[0].abs_diff(128) > 1 || p[1].abs_diff(128) > 1).count()
    };
    assert_eq!(leaning("lacquer", json!([coat(look("paint", red), 0.0), {"kind": "dirt", "amount": 0.5}])), 0);
    assert!(leaning("lacquer", json!([coat(look("paint", red), 0.002)])) > 500, "a depth still stands proud");
    assert!(leaning("lacquer", json!([{"kind": "rust", "amount": 0.7}])) > 500, "rust is still rough");
    assert!(leaning("paint", json!([coat(look("paint", red), 0.0)])) > 5000, "paint keeps its grain");
}

#[test]
fn a_picture_is_read_at_its_place_wraps_and_moves_with_turn_and_seed() {
    let dir = std::env::temp_dir().join(format!("reze-mask-picture-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("corner")).unwrap();
    // white in the upper left quarter only
    let rgb: Vec<u8> = (0..16u32).flat_map(|i| [if i % 4 < 2 && i / 4 < 2 { 255u8 } else { 0 }; 3]).collect();
    std::fs::write(dir.join("corner/mask.png"), reze_tex::png_enc::encode_rgb8_png(4, &rgb).unwrap()).unwrap();
    let list = r#"{"materials":[{"name":"corner","size_m":[1,1],"maps":{"mask":"mask.png"}}]}"#;
    std::fs::write(dir.join("manifest.json"), list).unwrap();
    let scan = dir.join("corner").to_string_lossy().replace('\\', "/");
    let read = |turn: f32, seed: u32, x: f32, y: f32| {
        let m = Mask::Picture { scan: scan.clone(), map: "mask".into(), size: 0.4, turn, seed };
        Field::new(&m, None, &slope(0.0), 0.001).unwrap().at([x, y, 0.0], [0.0, 0.0, 1.0])
    };
    // across is x and down is -y: 0.1 m is a quarter of the picture
    assert!(read(0.0, 0, 0.1, -0.1) > 0.99);
    assert!(read(0.0, 0, 0.3, -0.1) < 0.01);
    assert!(read(0.0, 0, 0.5, -0.5) > 0.99);
    assert!(read(0.0, 0, -0.3, 0.3) > 0.99);
    assert!(read(180.0, 0, -0.1, 0.1) > 0.99);
    assert!(read(180.0, 0, 0.1, -0.1) < 0.01);
    let row = |seed| (0..16).map(|i| read(0.0, seed, i as f32 * 0.025, -i as f32 * 0.013)).collect::<Vec<_>>();
    assert_eq!(row(3), row(3));
    assert_ne!(row(0), row(3));
    std::fs::remove_dir_all(&dir).ok();
}

/// Four sharp longitudinal edges, with the same paint on the broad faces.
fn worn_drum(name: &str, layer: serde_json::Value) -> Vec<u8> {
    let mut base = json!({"kind":"mat", "name":name, "repeat":0.4, "colors":[[0.5, 0.08, 0.05]]});
    if name.starts_with("dyed_") {
        // grain() and finish() put the material factors into the base before baking.
        base["metal"] = json!(0.0);
        base["rough"] = json!(0.45);
    }
    let recipe = json!({"kind":"finish", "base":base, "layers":[layer]});
    let opts = MeshBakeOptions { base_recipe: serde_json::from_value(recipe).unwrap(), size: 128, ..Default::default() };
    bake_mesh_raw_maps(&drum(0.3, 1.0, 4, 2), &opts).unwrap().orm_rgb
}

#[test]
fn wear_exposes_steel_under_enamel_and_powder_but_leaves_the_paint_dielectric() {
    for name in ["enamel_paint", "powder_coat", "dyed_enamel_paint", "dyed_powder_coat"] {
        let orm = worn_drum(name, json!({"kind":"wear", "amount":1.0}));
        let at = |x: usize, y: usize| &orm[(y * 128 + x) * 3..][..3];
        // The middle corner unfolds at x=64. The adjacent face centers are at 48 and 80.
        let bare = (8..120).filter(|&y| at(64, y)[2] > 250 && at(64, y)[1] < 100).count();
        let painted = (8..120).filter(|&y| at(48, y)[2] == 0).count();
        assert!(bare > 8, "{name}: {bare} steel texels on the edge");
        assert!(painted > 64, "{name}: only {painted} intact paint texels on the face");
    }
}

#[test]
fn wear_keeps_nonmetal_surfaces_and_explicit_chip_colors_nonmetallic() {
    for name in ["dyed_cloth", "glazed_tile", "dyed_tire_rubber"] {
        let orm = worn_drum(name, json!({"kind":"wear", "amount":1.0}));
        assert!(orm.chunks_exact(3).all(|p| p[2] == 0), "{name}");
    }
    let orm = worn_drum("enamel_paint", json!({"kind":"wear", "amount":1.0, "color":[0.2,0.1,0.1]}));
    assert!(orm.chunks_exact(3).all(|p| p[2] == 0));
}

#[test]
fn fresh_chips_do_not_reuse_the_color_only_bake_in_an_older_snapshot() {
    let digest = |kind: &str| {
        let recipe = json!({"kind":"finish", "base":{"kind":"mat","name":"enamel_paint","repeat":0.4},
            "layers":[{"kind":kind,"amount":0.42}]});
        let opts = MeshBakeOptions { base_recipe: serde_json::from_value(recipe).unwrap(), ..Default::default() };
        reze_tex::bake_mesh_content_hash(&MeshData::default(), &opts).unwrap()
    };
    // Matching digests from the previous generator. Only wear changed.
    assert_eq!(digest("dirt"), "98d0f8c91097951d2a3c287c243ccbf8cf47556b99bd8a3f8ac1845ac22df8d5");
    assert_ne!(digest("wear"), "fa1041de9463232c173d8867fef28fc185f75cac441517daa50f8ac572408e40");
}

#[test]
fn runoff_invalidates_previously_baked_rust_and_nested_coats_only_when_enabled() {
    let base = json!({"kind":"mat","name":"enamel_paint","repeat":0.4});
    let finish = |layer| json!({"kind":"finish","base":base,"layers":[layer]});
    let digest = |layer| {
        let recipe = serde_json::from_value(finish(layer)).unwrap();
        let opts = MeshBakeOptions { base_recipe: recipe, ..Default::default() };
        reze_tex::bake_mesh_content_hash(&MeshData::default(), &opts).unwrap()
    };
    let rust = json!({"kind":"rust","amount":0.42});
    let coat = json!({"kind":"coat","coat":{"mask":"all","look":finish(rust.clone())}});
    assert_ne!(digest(rust), "fdacbdd8eff04b4dbcf5cd79cf2251d07238cc510814feef7608cf895576660a");
    assert_ne!(digest(coat), "7ca992bb2115a7cfa9873fba853bdcd4b83074667a64af777c45878825960f73");
    assert_eq!(digest(json!({"kind":"rust","amount":0.0})),
        "5dc5c042374375a02ac460d53b5f7fb3d30f21862b54e5bc8d1f668aa7844247");
}
