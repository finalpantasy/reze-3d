//! Close-up metals. Each one stacks three sizes of detail (stains over a hand's width, wear of
//! a centimetre or two, grain down to the texel) and lets them drive colour and gloss together.

use crate::lattice;
use crate::mat::{mix, mul, sm, Ctx, Px};
use std::f32::consts::PI;

/// Grain from `from` metres down to about two texels, centred on 0 (about -0.5..0.5).
pub(crate) fn grain(x: &Ctx, u: f32, v: f32, from: f32, k: u64) -> f32 {
    let octaves = (from / (2.0 * x.texel_m.max(1e-6))).log2().floor().clamp(0.0, 6.0) as u32 + 1;
    x.f(u, v, from, octaves, k) - 0.5
}

/// Short random lines, `cell` metres apart, `len` cells long, `width` metres thick, lying
/// within `spread` radians of `angle`. 1 on a line.
#[allow(clippy::too_many_arguments)]
pub(crate) fn strokes(x: &Ctx, u: f32, v: f32, cell: f32, len: f32, width: f32, angle: f32, spread: f32, keep: f32, k: u64) -> f32 {
    let n = x.n(cell);
    let (gx, gy) = (u * n as f32, v * n as f32);
    let per_cell = n as f32 / x.repeat;
    let w = (width * per_cell).max(x.texel_m * per_cell * 0.7);
    // a line thinner than a texel shows fainter, not broken
    let strength = (width / x.texel_m.max(1e-6)).min(1.0);
    let reach = len.ceil() as i32;
    let make = |i, j| {
        let r = |q: u64| x.hash(i, j, n, k.wrapping_add(q));
        if r(0) > keep {
            return [0.0; 6];
        }
        let (sn, cs) = (angle + (r(1) - 0.5) * spread).sin_cos();
        [sn, cs, r(2), r(3), len * (0.35 + 0.65 * r(4)), 0.35 + 0.65 * r(5)]
    };
    lattice::with_strokes(x.seed.wrapping_add(k), n, [len, angle, spread, keep], make, |lines| {
        let mut best = 0.0f32;
        for j in gy.floor() as i32 - reach..=gy.floor() as i32 + reach {
            for i in gx.floor() as i32 - reach..=gx.floor() as i32 + reach {
                let [sn, cs, ox, oy, half, alpha] = lines.at(i, j);
                let (dx, dy) = (gx - i as f32 - ox, gy - j as f32 - oy);
                let along = dx * cs + dy * sn;
                if along.abs() >= half {
                    continue;
                }
                let across = (-dx * sn + dy * cs).abs();
                if across >= w {
                    continue;
                }
                let taper = 1.0 - (along / half).powi(2);
                let a = (1.0 - sm(w * 0.4, w, across)) * taper * alpha;
                best = best.max(a);
            }
        }
        best * strength
    })
}

pub(crate) fn brushed_steel(x: &Ctx, u: f32, v: f32) -> Px {
    let r = x.repeat;
    let fine = x.texel_m.max(0.00012) * 1.6;
    let long = x.streak(u, v, 0.09f32.min(r * 0.45), 0.0012f32.min(r * 0.12), 1) - 0.5;
    let mid = x.streak(u, v, 0.03f32.min(r * 0.25), 0.0005f32.min(r * 0.06), 2) - 0.5;
    let hair = x.streak(u, v, 0.008f32.min(r * 0.12), fine, 3) - 0.5;
    let cloud = grain(x, u, v, 0.09f32.min(r * 0.45), 4);
    let smudge = sm(0.55, 0.75, x.f(u, v, 0.05f32.min(r * 0.35), 5, 5));
    let deep = strokes(x, u, v, 0.03f32.min(r * 0.25), 1.4, 0.00025, 0.0, 0.08, 0.5, 6);
    let stray = strokes(x, u, v, 0.07f32.min(r * 0.35), 0.9, 0.00018, 0.6, PI, 0.45, 20);
    let tone = 1.0 + long * 0.12 + mid * 0.11 + hair * 0.16 + cloud * 0.08 + deep * 0.12 + stray * 0.16
        + grain(x, u, v, 0.001, 7) * 0.05;
    Px {
        c: mul(x.a, tone * (1.0 - 0.05 * smudge)),
        h: (0.5 + hair * 0.8 + mid * 0.5 - deep * 0.3 - stray * 0.4).clamp(0.0, 1.0),
        r: (0.3 + mid * 0.18 + hair * 0.2 + cloud * 0.16 + smudge * 0.14 + stray * 0.1).clamp(0.12, 0.65),
        m: 1.0,
    }
}

pub(crate) fn cast_iron(x: &Ctx, u: f32, v: f32) -> Px {
    let (wu, wv) = x.warp(u, v, 0.004, 0.0015, 1);
    // sand grains pressed into the skin of the casting, two sizes
    let sand = x.cells(wu, wv, 0.0016, 0.0016, 1.0, 2);
    let bump = x.cells(wu, wv, 0.0045, 0.0045, 1.0, 3);
    let lump = x.f(u, v, 0.022, 4, 4) - 0.5;
    let micro = grain(x, u, v, 0.0012, 5);
    let (pu, pv) = x.warp(wu, wv, 0.002, 0.0022, 40);
    let pores = x.cells(pu, pv, 0.011, 0.011, 1.0, 6);
    let pore = sm(0.84, 0.9, pores.id) * (1.0 - sm(0.02, 0.16, pores.d1 + micro * 0.5));
    let stain = sm(0.5, 0.72, x.f(wu, wv, 0.11, 5, 7));
    let oxide = sm(0.6, 0.78, x.f(wu, wv, 0.035, 5, 8));
    let height = (0.45 + 0.28 * (0.7 - sand.d1) + 0.2 * (0.7 - bump.d1) + 0.5 * lump + 0.35 * micro
        - 0.5 * pore)
        .clamp(0.0, 1.0);
    // high spots are rubbed bright and smooth
    let rubbed = sm(0.66, 0.86, height + 0.25 * x.f(u, v, 0.05, 3, 9) - 0.12);
    let mut c = mix(x.b, x.a, (0.5 + lump * 1.4 + 0.5 * (sand.id - 0.5)).clamp(0.0, 1.0));
    c = mul(c, 1.0 + 0.55 * micro - 0.3 * pore - 0.18 * stain + 0.45 * rubbed);
    c = mix(c, [0.3, 0.2, 0.14], oxide * 0.45);
    Px {
        c,
        h: height,
        r: (0.62 + 0.3 * micro + 0.12 * (bump.id - 0.5) - 0.2 * stain - 0.24 * rubbed + 0.18 * oxide)
            .clamp(0.2, 0.95),
        m: 1.0 - 0.35 * oxide,
    }
}

// Mesh finishes project world positions across many repeats. Reduce once for
// all the noise octaves. A tiny negative can round to 1.0, in which case
// leave the single reduction to tile_noise_xy.
fn noise_coord(t: f32) -> f32 {
    if (0.0..1.0).contains(&t) { return t }
    let wrapped = t.rem_euclid(1.0);
    if wrapped < 1.0 { wrapped } else { t }
}

pub(crate) fn rust(x: &Ctx, u: f32, v: f32) -> Px {
    // Always add offsets and locate jittered cells in the original frame.
    let [pu, pv] = [u, v].map(noise_coord);
    let (du, dv) = x.warp_offset(pu, pv, 0.03, 0.007, 1);
    let (wu, wv) = (u + du, v + dv);
    let [wide_u, wide_v] = [wu, wv].map(noise_coord);
    let (du, dv) = x.warp_offset(wide_u, wide_v, 0.003, 0.0006, 30);
    let (su, sv) = (wu + du, wv + dv);
    let [fine_u, fine_v] = [su, sv].map(noise_coord);
    let field = x.f(wide_u, wide_v, 0.13, 6, 2);
    let blot = x.f(fine_u, fine_v, 0.025, 5, 3);
    let flake = x.cells(su, sv, 0.006, 0.006, 1.0, 4);
    let crumb = x.cells(su, sv, 0.0017, 0.0017, 1.0, 5);
    let micro = grain(x, pu, pv, 0.0016, 6);
    let run = x.streak(wide_u, pv, 0.012, 0.09, 7) - 0.5;
    let pin = x.cells(su, sv, 0.0032, 0.0032, 1.0, 11);
    let pinhole = sm(0.7, 0.85, pin.id) * (1.0 - sm(0.15, 0.45, pin.d1 + micro * 0.5));
    // black pits gather where the metal has gone deepest
    let pit = sm(0.62, 0.7, x.f(fine_u, fine_v, 0.006, 5, 8));
    let deep = if pit == 0.0 { pit } else { pit * sm(0.45, 0.62, x.f(wide_u, wide_v, 0.07, 3, 9)) };
    let fresh = sm(0.56, 0.7, x.f(fine_u, fine_v, 0.04, 6, 10));
    let lifted = sm(0.55, 0.8, flake.id) * sm(0.05, 0.2, flake.edge) * sm(0.42, 0.6, blot);
    let t = (0.5 + (field - 0.5) * 1.5 + (blot - 0.5) * 0.55 + run * 0.3).clamp(0.0, 1.0);
    let mut c = mix(x.b, x.a, t);
    c = mix(c, [0.55, 0.3, 0.12], fresh * (0.3 + 0.35 * crumb.id));
    c = mul(c, 1.0 + 0.18 * (crumb.id - 0.5) + 0.36 * micro + 0.05 * lifted);
    c = mix(c, [0.19, 0.095, 0.05], pinhole * 0.3);
    c = mix(c, [0.14, 0.075, 0.045], deep * 0.35);
    let speck = sm(0.93, 0.96, crumb.id) * (1.0 - sm(0.2, 0.5, crumb.d1));
    c = mix(c, [0.8, 0.55, 0.28], speck * 0.4);
    Px {
        c,
        h: (0.5 + 0.12 * lifted + 0.14 * (0.7 - crumb.d1) + 0.3 * micro + 0.25 * (blot - 0.5) - 0.18 * deep - 0.12 * pinhole)
            .clamp(0.0, 1.0),
        r: (0.78 + 0.16 * fresh - 0.22 * sm(0.5, 0.2, t) + 0.3 * micro - 0.1 * lifted).clamp(0.4, 0.97),
        m: 0.15 * sm(0.3, 0.0, t),
    }
}

/// A dry film pulls apart before flakes of paint come loose. The exposed
/// steel and primer sit below the paint, with a raised lip on each side.
pub(crate) fn cracked_paint(x: &Ctx, u: f32, v: f32) -> Px {
    let [u, v] = [u, v].map(noise_coord);
    let aged = sm(0.31, 0.66, x.f(u, v, 0.079, 4, 71));
    let fleck = x.f(u, v, 0.0047, 3, 72);
    let micro = grain(x, u, v, 0.0011, 73);
    // Bend the crack network at two scales. Uneven adhesion leaves some
    // patches unbroken while neighbouring ones split into smaller flakes.
    let (u, v) = x.warp(u, v, 0.008, 0.0045, 74);
    let (u, v) = x.warp(u, v, 0.0012, 0.00065, 76);
    let plate = x.cells(u, v, 0.012, 0.010, 1.0, 78);
    let distance = 0.5 * plate.edge * x.repeat / x.n(0.011) as f32;
    let stress = aged * 0.65 + fleck * 0.35 + micro * 0.2;
    let split = sm(0.28, 0.55, stress);
    let lost = sm(0.735, 0.84, 0.40 * aged + 0.6 * fleck + 0.3 * micro + 0.37 * (plate.d1 - 0.5));
    let width = 0.000075 + 0.00019 * stress + 0.00096 * lost * lost;
    // Integrate a narrow line over a texel so sub-pixel fissures fade
    // instead of turning into dotted black strokes at a distance.
    let line = |d: f32, w: f32| {
        let aa = x.texel_m.max(0.00004);
        let end = 0.5 * (w + aa);
        (1.0 - sm(0.5 * (w - aa).abs(), end, d)) * (w / aa).min(1.0)
    };
    let fine = if aged > 0.55 {
        let sub = x.cells(u, v, 0.0041, 0.0056, 1.0, 79);
        let d = 0.5 * sub.edge * x.repeat / x.n(0.0048) as f32;
        line(d, 0.000073) * sm(0.55, 0.95, aged) * sm(0.33, 0.63, fleck)
    } else { 0.0 };
    let gap = line(distance, width) * split;
    let bare = sm(0.32, 0.84, lost) * gap;
    let primer = line(distance, width + 0.00032) * lost;
    let lip = line(distance, width + 0.00087) * split * (1.0 - gap);
    let paint = mix(x.a, [0.75, 0.74, 0.68], 0.18 * aged);
    let paint = mul(paint, 1.0 + 0.12 * (fleck - 0.5) + 0.12 * micro);
    let under = mix(mul(x.b, 0.56 + 0.32 * fleck), [0.46, 0.42, 0.33], 0.3);
    let c = mix(mul(paint, 1.0 + 0.14 * lip), under, primer);
    let c = mul(c, 1.0 - 0.72 * gap.max(fine * 0.7));
    Px {
        c: mix(c, mul(x.b, 0.46 + 0.35 * fleck + 0.35 * micro), bare),
        h: (0.56 + 0.24 * lip + 0.06 * micro - 0.42 * gap - 0.19 * fine - 0.09 * primer).clamp(0.0, 1.0),
        r: (0.29 + 0.22 * aged + 0.08 * micro + 0.31 * gap + 0.14 * fine - 0.36 * bare).clamp(0.1, 0.95),
        m: bare,
    }
}

pub(crate) fn chipped_paint(x: &Ctx, u: f32, v: f32) -> Px {
    let (wu, wv) = x.warp(u, v, 0.022, 0.016, 1);
    let (su, sv) = x.warp(wu, wv, 0.004, 0.0025, 30);
    let micro = grain(x, u, v, 0.0012, 3);
    // chips of three sizes, gathered where the paint is weak
    let weak = x.f(wu, wv, 0.11, 4, 2);
    let n = x.f(su, sv, 0.028, 6, 4) + (weak - 0.5) * 0.9;
    let small = x.f(su, sv, 0.007, 4, 5) + (weak - 0.5) * 0.7;
    let bare = sm(0.712, 0.718, n).max(sm(0.772, 0.782, small));
    let primer = (sm(0.692, 0.698, n).max(sm(0.745, 0.755, small)) - bare).max(0.0);
    let halo = (sm(0.6, 0.71, n) - bare - primer).max(0.0);
    let patch = sm(0.6, 0.7, x.f(su, sv, 0.04, 4, 43));
    let scrape = strokes(x, u, v, 0.008, 1.6, 0.0004, 0.9, 1.1, 0.6, 44) * patch * 0.8;
    let scratch = strokes(x, u, v, 0.022, 1.3, 0.00032, 0.5, PI, 0.65, 6)
        .max(strokes(x, u, v, 0.008, 1.0, 0.00012, 2.0, PI, 0.45, 20))
        .max(strokes(x, u, v, 0.05, 1.4, 0.0005, 2.4, 2.2, 0.4, 45))
        .max(scrape);
    let gouge = strokes(x, u, v, 0.09, 1.1, 0.0009, 1.1, 1.4, 0.45, 40) * sm(0.3, 0.6, x.f(su, sv, 0.01, 4, 41));
    let fade = x.f(wu, wv, 0.14, 4, 7) - 0.5;
    let smudge = x.f(wu, wv, 0.03, 5, 8) - 0.5;
    let brown = sm(0.46, 0.62, x.f(su, sv, 0.016, 5, 9));
    let speck = x.cells(u, v, 0.006, 0.006, 1.0, 10);
    let dirt = sm(0.95, 0.98, speck.id) * (1.0 - sm(0.0, 0.25, speck.d1 + micro * 0.6));
    let mut paint = mul(x.a, 1.0 + fade * 0.35 + smudge * 0.14 + micro * 0.06 - 0.45 * dirt);
    paint = mix(paint, mul(x.a, 0.45), halo * 0.35);
    paint = mix(paint, mix(x.a, [0.85, 0.85, 0.83], 0.55), (scratch * 1.25).min(1.0));
    let steel = mul(x.b, 0.85 + 0.5 * micro + 0.25 * (x.streak(u, v, 0.01, 0.0008, 11) - 0.5));
    let metal = mix(steel, mul([0.42, 0.22, 0.1], 0.8 + 0.9 * micro), brown);
    let under = bare.max(gouge);
    let mut c = mix(paint, [0.62, 0.61, 0.57], primer);
    c = mix(c, metal, under);
    Px {
        c,
        // the paint film stands above the primer, the primer above the metal
        h: (0.7 + 0.025 * micro - 0.2 * primer - 0.4 * under - 0.08 * scratch).clamp(0.0, 1.0),
        r: (0.3 + 0.4 * smudge + 0.25 * fade + 0.2 * halo + 0.25 * scratch + 0.3 * primer
            + under * (0.05 + 0.4 * brown))
            .clamp(0.12, 0.92),
        m: under * (1.0 - brown),
    }
}

/// Handled brass with thin tarnish and occasional thicker, dull oxide.
/// The first colour is the rubbed metal and the second the deposit.
pub(crate) fn aged_brass(x: &Ctx, u: f32, v: f32) -> Px {
    let touched = grain(x, u, v, 0.055, 1);
    let bloom = grain(x, u, v, 0.012, 2);
    let speckle = grain(x, u, v, 0.0016, 3);
    let fine = x.streak(u, v, 0.012, 0.00055, 4) - 0.5;
    // Short scoring reveals the metal again. A line below one texel is
    // attenuated by strokes() so previews do not acquire heavy gouges.
    let rubbed = strokes(x, u, v, 0.009, 1.1, 0.00018, 0.0, 0.72, 0.48, 5);
    let age = touched + 0.74 * bloom + 0.5 * speckle - 0.35 * rubbed;
    let film = sm(-0.18, 0.34, age);
    let oxide = sm(0.29, 0.41, age);
    let metal = mul(x.a, 1.0 - 0.40 * film + 0.22 * fine + 0.12 * rubbed);
    Px {
        c: mix(metal, mul(x.b, 0.9 + 0.45 * speckle), oxide),
        h: (0.50 + 0.24 * fine + 0.18 * speckle - 0.32 * rubbed + 0.24 * oxide).clamp(0.0, 1.0),
        r: (0.22 + 0.30 * film + 0.27 * oxide + 0.14 * fine - 0.08 * rubbed).clamp(0.14, 0.94),
        m: 1.0 - oxide,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cracked_paint_keeps_lifted_edges_and_exposes_the_second_color_below_them() {
        let info = crate::mat::info("cracked_paint").expect("named finish");
        let x = Ctx {
            a: [0.72, 0.12, 0.05], b: [0.1, 0.4, 0.8], repeat: info.repeat,
            seed: 21, texel_m: info.repeat / 4096.0,
        };
        let (mut runs, mut exposed, mut raised, mut grooves) = (0, 0, 0, 0);
        // Cross the film at the same sampling rate as a 4K bake.
        for j in 0..8 {
            let mut in_gap = false;
            for i in 0..4096 {
                let (u, v) = (i as f32 / 4096., (j as f32 + 0.25) / 8.);
                let p = crate::mat::texel(info.name, &x, u, v);
                for f in [p.c[0], p.c[1], p.c[2], p.h, p.r, p.m] {
                    assert!((0.0..=1.0).contains(&f));
                }
                if p.m > 0.9 {
                    assert!(p.h < 0.35 && p.c[2] > p.c[0]);
                    exposed += 1;
                }
                if p.h > 0.68 && p.m < 0.1 { raised += 1; }
                let gap = p.h < 0.38 && p.r > 0.55 && p.m < 0.1;
                if gap && !in_gap { runs += 1; }
                if gap { grooves += 1; }
                in_gap = gap;
            }
        }
        assert!(exposed > 20 && exposed < 4096, "{exposed} bare texels");
        assert!(raised > 100 && runs > 24 && grooves < 4096,
            "{raised} lifted texels, {runs} gaps over {grooves} texels");
    }

    #[test]
    fn stroke_edges_match_the_original_at_both_cache_thresholds() {
        let ctx = Ctx { a: [0.5; 3], b: [0.25; 3], repeat: 1., seed: u64::MAX - 5, texel_m: 1. / 512. };
        let coords = [-0.25, 0., 0.1, 0.25, 0.375, 0.5, 0.75, 0.99];
        // Bytes sampled before sharing. Width only affects the footprint,
        // so a second width can use the same lines without copying pixels.
        for (n, width, expected) in [
            (31, 0.008, [114, 25, 0, 0, 101, 0, 114, 150]),
            (32, 0.003, [0, 0, 0, 0, 161, 109, 0, 39]),
            (32, 0.008, [0, 109, 62, 47, 161, 188, 0, 131]),
            (256, 0.008, [164, 222, 181, 166, 168, 192, 164, 146]),
            (257, 0.008, [214, 169, 95, 162, 154, 136, 214, 203]),
        ] {
            let at = |u, v| strokes(&ctx, u, v, 1. / n as f32, 1.6, width, 0.9, 1.1, 0.6, 44);
            assert_eq!(coords.map(|v| crate::to_u8(at(0., v))), expected);
            for p in coords {
                assert_eq!(at(0., p), at(1., p));
                assert_eq!(at(p, 0.), at(p, 1.));
            }
        }
    }

    #[test]
    fn projected_rust_keeps_all_six_channels() {
        // Precomputed with the original per-octave wrap, both outside and inside pits.
        let cases = [
            (0.4, 713, -1e-9, 1.0, [1058599577, 1050908421, 1041585932, 1059634552, 1061868476, 0]),
            (0.4, 713, -0.6875, -5.125, [1054180605, 1046821924, 1037649516, 1054193742, 1061118432, 0]),
            (0.0625, 7, -1234.5, 256.125, [1048067365, 1040074512, 1030971244, 1051386584, 1057895722, 1033229127]),
            (2.0, 0x1348_8765_abbc, 0.99999994, 2.25, [1053492181, 1045778598, 1036082485, 1055350920, 1060945704, 0]),
        ];
        for (repeat, seed, u, v, expected) in cases {
            let x = Ctx { a: crate::mat::rgb(0x9a5326), b: crate::mat::rgb(0x45220f), repeat, seed, texel_m: 0.00003 };
            let p = crate::mat::texel("rust", &x, u, v);
            assert_eq!([p.c[0], p.c[1], p.c[2], p.h, p.r, p.m].map(f32::to_bits), expected);
        }
    }

    #[test]
    fn projected_rust_noise_matches_each_octave_wrapping_itself() {
        let x = Ctx { a: [0.5; 3], b: [0.2; 3], repeat: 0.4, seed: 713, texel_m: 0.00003 };
        let values = [-1024.5, -9.0, -1.0000001, -1.0, -0.99999994, -1e-9, -0.0,
            0.0, 1e-9, 0.49, 0.99999994, 1.0, 1.0000001, 2.25, 1234.5];
        for u in values {
            for v in values {
                let [pu, pv] = [u, v].map(noise_coord);
                let (du, dv) = x.warp_offset(pu, pv, 0.03, 0.007, 1);
                let (wu, wv) = x.warp(u, v, 0.03, 0.007, 1);
                assert_eq!([u + du, v + dv].map(f32::to_bits), [wu, wv].map(f32::to_bits));
                let [a, b] = [wu, wv].map(noise_coord);
                let (du, dv) = x.warp_offset(a, b, 0.003, 0.0006, 30);
                let (su, sv) = x.warp(wu, wv, 0.003, 0.0006, 30);
                assert_eq!([wu + du, wv + dv].map(f32::to_bits), [su, sv].map(f32::to_bits));
                let [s, t] = [su, sv].map(noise_coord);
                assert_eq!(x.f(s, t, 0.04, 6, 10).to_bits(), x.f(su, sv, 0.04, 6, 10).to_bits());
                assert_eq!(x.streak(a, pv, 0.012, 0.09, 7).to_bits(), x.streak(wu, v, 0.012, 0.09, 7).to_bits());
            }
        }
    }
}
