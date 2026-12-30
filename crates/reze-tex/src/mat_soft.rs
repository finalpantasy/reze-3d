//! Close-up soft materials: leather, knit, denim, skin, fur.

use crate::mat::{mix, mul, sm, Ctx, Px};
use crate::mat_metal::{grain, strokes};
use std::f32::consts::{PI, TAU};


pub(crate) fn leather(x: &Ctx, u: f32, v: f32) -> Px {
    leather_at(x, u, v)(x)
}

pub(crate) fn leather_at(x: &Ctx, u: f32, v: f32) -> impl Fn(&Ctx) -> Px {
    // two warps so no pebble keeps a straight side
    let (wu, wv) = x.warp(u, v, 0.006, 0.0026, 1);
    let (wu, wv) = x.warp(wu, wv, 0.0022, 0.0009, 3);
    let dome = |cell: f32, k: u64| {
        let c = x.cells(wu, wv, cell, cell, 1.0, k);
        let top = (1.0 - (c.d1 / 0.78).powi(2)).max(0.0);
        (top * sm(0.0, 0.45, c.edge).max(0.7), c.id)
    };
    let (big, big_id) = dome(0.0042, 5);
    let (small, small_id) = dome(0.0021, 6);
    // coarse and fine grain take turns across the hide
    let coarse = sm(0.38, 0.62, x.f(u, v, 0.022, 3, 7));
    let pebble = big * coarse + small * (1.0 - coarse) * 0.75 + small * 0.25;
    let id = big_id * coarse + small_id * (1.0 - coarse);
    let (cu, cv) = x.warp(u, v, 0.012, 0.006, 8);
    let (cu, cv) = x.warp(cu, cv, 0.006, 0.0022, 9);
    let (cu, cv) = x.warp(cu, cv, 0.0024, 0.0018, 19);
    let net = x.cells(cu, cv, 0.0062, 0.0048, 1.0, 10);
    let shown = sm(0.42, 0.66, x.f(u, v, 0.006, 3, 11));
    let fold = (1.0 - sm(0.0, 0.3, net.edge)) * (0.1 + 0.9 * shown);
    let pores = x.cells(wu, wv, 0.0013, 0.0013, 1.0, 14);
    let pore = sm(0.62, 0.75, pores.id) * (1.0 - sm(0.08, 0.28, pores.d1));
    let micro = grain(x, u, v, 0.0009, 15);
    let mottle = x.f(u, v, 0.03, 4, 16) - 0.5;
    let polish = x.f(u, v, 0.045, 4, 17) - 0.5;
    let low = (1.0 - pebble).clamp(0.0, 1.0);
    let tone = (low * low * 0.3 + fold * 0.35 + pore * 0.25).min(1.0);
    let light = 1.0 + mottle * 0.3 + (id - 0.5) * 0.08 + micro * 0.14;
    move |dye| Px {
        c: mul(mix(dye.a, dye.b, tone), light),
        h: (0.36 + 0.34 * pebble - 0.24 * fold - 0.1 * pore + 0.14 * micro).clamp(0.0, 1.0),
        // tops are burnished, valleys stay matte
        r: (0.46 + 0.2 * low + 0.16 * fold + 0.1 * pore + 0.32 * polish + 0.16 * micro).clamp(0.25, 0.85),
        m: 0.0,
    }
}

/// Warp-faced 3/1 twill. A pale weft passes over every fourth indigo thread,
/// advancing one thread per pick. Multiples of four close the diagonal on both axes.
pub(crate) fn denim(x: &Ctx, u: f32, v: f32) -> Px {
    use crate::noise::tile_noise_xy;
    let count = |pitch| 4 * ((x.n(pitch) + 2) / 4).max(1) as u32;
    let (ends, picks) = (count(0.0004), count(0.0005));
    let pixels = x.repeat / (ends as f32 * x.texel_m);
    let yarn = sm(1.0, 3.0, pixels);
    let fibers = sm(5.0, 18.0, pixels);
    let noise = |i, j, k| tile_noise_xy(u, v, i, j, x.seed.wrapping_add(k)) - 0.5;

    // Slightly irregular spacing and long streaks of uneven dye follow the warp.
    let wash = x.f(u, v, 0.028, 3, 21) - 0.5;
    let streak = noise(ends / 6, picks / 36, 22);
    let a = u * ends as f32 + 0.46 * noise(ends / 8, picks / 14, 23);
    let b = v * picks as f32 + 0.36 * noise(ends / 12, picks / 7, 24);
    let mut warp = mul(x.a, 1.0 + 0.62 * wash + 0.49 * streak);

    // When a thread is smaller than a pixel, keep only the diagonal and its
    // average coverage. Filter the diagonal too before it reaches its Nyquist limit.
    let stripe = if yarn < 1.0 {
        sm(0.55, 1.4, pixels) * ((a - b) * (TAU / 4.0)).cos()
    } else {
        0.0
    };
    let mut under = 0.17 + 0.13 * stripe;
    let mut height = 0.63 - 0.08 * stripe;
    let mut fuzz = 0.0;
    if yarn > 0.0 {
        // Rounded cross sections rise and fall on opposite sides of a crossing.
        let arch = |across: f32, along: f32| {
            let t = 2.0 * across.rem_euclid(1.0) - 1.0;
            let radius = (1.0 - t * t).max(0.0).sqrt();
            let d = ((along - across.floor() + 1.5).rem_euclid(4.0) - 2.0).abs();
            (radius, sm(0.02, 0.99, d))
        };
        let (rw, over) = arch(a, b);
        let (rf, below) = arch(b, a);
        let zw = rw * (0.41 + 0.42 * over);
        let zf = rf * rf * (0.69 - 0.43 * below);
        under += yarn * (sm(-0.14, 0.14, zf - zw) - under);
        height += yarn * (zw.max(zf) - height);
        let dye = noise(ends, picks / 8, 25);
        warp = mul(warp, 1.0 + 0.64 * yarn * dye);

        if fibers > 0.0 {
            // Shear the fine strands along each yarn. Both phase shifts are
            // whole turns across a tile so the twists meet at the borders.
            let fine = |s, t, n, m, k| {
                let v = t / m as f32;
                let u = 4.0 * s / n as f32 + v;
                let twist = tile_noise_xy(u, v, n * 5 / 4, m, x.seed.wrapping_add(k));
                let nap = tile_noise_xy(u, v, n * 11 / 4, m * 6, x.seed.wrapping_add(k + 2));
                twist + 0.72 * (nap - 0.5) - 0.5
            };
            let w = fine(a, b, ends, picks, 26);
            let f = fine(b, a, picks, ends, 27);
            fuzz = fibers * (w + (f - w) * under);
            height += 0.14 * fuzz;
        }
    }
    let mut color = mix(warp, x.b, under * 0.86);
    if yarn < 1.0 {
        // Average unresolved light and dark strands in approximate linear light.
        color = [0, 1, 2].map(|k| {
            let w = warp[k] * warp[k];
            let low = (w + under * (x.b[k] * x.b[k] - w)).sqrt();
            low + yarn * (color[k] - low)
        });
    }
    let shade = 0.61 + 0.44 * height + 0.67 * fuzz;
    Px {
        c: mul(color, shade),
        h: height.clamp(0.0, 1.0),
        r: (0.89 - 0.16 * height + 0.055 * under - 0.18 * fuzz).clamp(0.50, 0.97),
        m: 0.0,
    }
}

/// Dyed cotton duck. Warp and weft show the same dye, with the undyed
/// fibres visible in small rubbed patches across several threads at once.
pub(crate) fn canvas(x: &Ctx, u: f32, v: f32) -> Px {
    // Keep both endpoints of the alternating weave in phase across a tile.
    let count = |pitch| (x.n(pitch) / 2).max(1) * 2;
    let (nx, ny) = (count(0.00115), count(0.00095));
    let texels = x.repeat / (nx.max(ny) as f32 * x.texel_m.max(1e-9));
    let detail = sm(1.65, 3.7, texels);
    let wash = x.f(u, v, 0.041, 3, 1) - 0.5;
    let patch = x.f(u, v, 0.008, 4, 2) - 0.5;
    let (thread, fleck) = if detail > 0.0 {
        // Adjacent yarns meander together. Round the exposed crown and
        // taper it into the crossing, so a colour step cannot draw a grid.
        let (du, dv) = x.warp_offset(u, v, 0.014, 0.00074, 3);
        let (s, t) = ((u + du) * nx as f32, (v + dv) * ny as f32);
        let (i, j) = (s.floor(), t.floor());
        let (a, b) = (s - i, t - j);
        let (across, along) = if (i as i32 + j as i32) & 1 == 0 { (a, b) } else { (b, a) };
        let arch = |q: f32| 4.0 * q * (1.0 - q);
        // Dye lifts most readily on exposed crossings. Tie each fleck to
        // its yarn and fade it out before either edge of the crossing.
        let rub = crate::noise::hash2_u32(i as i32, j as i32, nx, ny, x.seed.wrapping_add(9));
        (
            detail * (arch(across) * (0.64 + 0.36 * arch(along)) - 0.59),
            arch(a) * arch(b) * (rub - 0.5),
        )
    } else {
        (0.0, 0.0)
    };
    // Slubs run lengthwise through a cluster of worn threads. When too
    // small to resolve, fade them out and keep the larger changes of dye.
    let fibres = sm(0.55, 1.8, texels) * (x.streak(u, v, 0.0011, 0.0058, 7) - 0.5);
    let rub = 0.52 * wash + patch + 0.78 * fibres;
    let patch_wear = sm(0.15, 0.33, rub);
    let worn = sm(0.13, 0.32, 0.31 * rub + 0.55 * fibres + 0.57 * fleck + 0.47 * thread);
    let wear = patch_wear * (1.0 - detail * 0.88) + detail * 0.88 * worn;
    let c = mix(x.a, x.b, wear);
    Px {
        c: mul(c, 1.0 + 0.41 * wash + 0.22 * patch + 0.32 * fibres + 0.20 * thread),
        h: (0.52 + 0.53 * thread + 0.24 * fibres + 0.20 * patch - 0.14 * wear).clamp(0.0, 1.0),
        r: (0.74 + 0.15 * wear + 0.15 * wash - 0.11 * thread).clamp(0.5, 0.98),
        m: 0.0,
    }
}

pub(crate) fn knit(x: &Ctx, u: f32, v: f32) -> Px {
    // stockinette: each stitch is two leaning legs that tuck under the row above
    let (nx, ny) = (x.n(0.0072), x.n(0.0054));
    let (wu, wv) = x.warp(u, v, 0.014, 0.0016, 1);
    let (gx, gy) = (wu * nx as f32, wv * ny as f32);
    let fray = grain(x, u, v, 0.0014, 3);
    let (mut top, mut along_at, mut side_at, mut id) = (0.0f32, 0.0f32, 0.0f32, 0.5f32);
    for j in gy.floor() as i32 - 1..=gy.floor() as i32 + 1 {
        for i in gx.floor() as i32 - 1..=gx.floor() as i32 + 1 {
            for (side, k) in [(-1.0f32, 30u64), (1.0, 40)] {
                // from the foot of the V to its outer shoulder, in stitch units (v runs down)
                let foot = [i as f32 + 0.5 + side * 0.07, j as f32 + 1.05];
                let head = [i as f32 + 0.5 + side * 0.29, j as f32 - 0.1];
                let d = [head[0] - foot[0], head[1] - foot[1]];
                let p = [gx - foot[0], gy - foot[1]];
                let t = ((p[0] * d[0] + p[1] * d[1]) / (d[0] * d[0] + d[1] * d[1])).clamp(0.0, 1.0);
                let belly = (t * PI).sin() * 0.07 * side;
                let off = [p[0] - d[0] * t - belly, (p[1] - d[1] * t) * 0.75];
                let dist = off[0].hypot(off[1]);
                let radius = 0.2
                    * (0.86 + 0.28 * crate::noise::hash2_u32(i, j, nx, ny, x.seed.wrapping_add(k)))
                    * (0.8 + 0.2 * (t * PI).sin())
                    + fray * 0.05;
                if dist < radius {
                    // round yarn, and the leg sinks towards both ends
                    let z = (1.0 - (dist / radius).powi(2)).sqrt() * 0.5 + 0.5 * (0.35 + 0.65 * (t * PI).sin());
                    if z > top {
                        top = z;
                        along_at = t;
                        side_at = (off[0] * -d[1] + off[1] / 0.75 * d[0]).signum() * dist / radius * side;
                        id = crate::noise::hash2_u32(i, j, nx, ny, x.seed.wrapping_add(k + 1));
                    }
                }
            }
        }
    }
    // plies twisted round each other inside the yarn
    let twist = ((along_at * 5.5 + side_at * 0.9) * TAU).sin();
    let fibre = strokes(x, u, v, 0.0011, 0.9, 0.00006, PI * 0.5, 0.8, 0.85, 50);
    let flyaway = strokes(x, u, v, 0.0012, 0.6, 0.00004, 0.3, PI * 2.0, 0.9, 60);
    let heather = x.f(u, v, 0.018, 4, 70) - 0.5;
    let micro = grain(x, u, v, 0.0006, 71);
    let inside = sm(0.0, 0.12, top);
    let shade = 0.3 + 0.82 * top;
    let mut c = mix(mul(x.b, 0.55), mul(x.a, shade * (1.0 + 0.035 * twist + 0.14 * (id - 0.5))), inside);
    c = mul(c, 1.0 + heather * 0.28 + micro * 0.34);
    c = mix(c, mul(x.a, 1.15), (fibre * 0.4 + flyaway * (0.55 - 0.5 * top).max(0.0)).min(1.0));
    Px {
        c,
        h: (top * 0.82 + 0.02 * twist * inside + fibre * 0.08 + flyaway * 0.05 + micro * 0.14).clamp(0.0, 1.0),
        r: 0.94,
        m: 0.0,
    }
}

pub(crate) fn skin(x: &Ctx, u: f32, v: f32) -> Px {
    // bent at two scales, so no crease runs straight
    let (wu, wv) = x.warp(u, v, 0.006, 0.002, 1);
    let (su, sv) = x.warp(wu, wv, 0.0009, 0.0011, 17);
    let net = |cell: f32, k: u64| {
        let c = x.cells(su, sv, cell, cell * 0.8, 1.0, k);
        (1.0 - sm(0.0, 0.36, c.edge), c.d1)
    };
    let (fine_line, pad_d) = net(0.0012, 3);
    let (deep_line, _) = net(0.0038, 5);
    let here = sm(0.3, 0.7, x.f(wu, wv, 0.003, 3, 4));
    let line = (fine_line * (0.1 + 0.65 * here)).max(deep_line * 0.45 * here);
    // pores of two sizes, thicker in some places
    let crowd = x.f(u, v, 0.009, 3, 6);
    let pores = x.cells(wu, wv, 0.0016, 0.0016, 1.0, 7);
    let size = 0.07 + 0.2 * (pores.id * 13.0).fract().powi(2);
    let pore = (1.0 - sm(size * 0.35, size, pores.d1)) * sm(0.75 - crowd * 0.9, 0.95 - crowd * 0.9, pores.id);
    let tiny = x.cells(wu, wv, 0.0006, 0.0006, 1.0, 8);
    let speck = (1.0 - sm(0.08, 0.3, tiny.d1)) * sm(0.5, 0.8, tiny.id);
    let micro = grain(x, u, v, 0.0006, 10);
    let flush = x.f(u, v, 0.016, 5, 11) - 0.5;
    let sallow = x.f(u, v, 0.01, 4, 12) - 0.5;
    let fleck = x.f(u, v, 0.0022, 4, 13) - 0.5;
    let freckle = sm(0.72, 0.82, x.f(wu, wv, 0.0035, 4, 14)) * sm(0.52, 0.68, x.f(u, v, 0.02, 3, 15));
    let oil = x.f(u, v, 0.014, 4, 20) - 0.5;
    let dryness = x.f(u, v, 0.0035, 3, 21) - 0.5;
    let mut c = mix(x.a, x.b, (flush * 1.4 + 0.12).clamp(0.0, 1.0) * 0.55);
    c = [c[0] * (1.0 + sallow * 0.04), c[1] * (1.0 + sallow * 0.1), c[2] * (1.0 - sallow * 0.05)];
    c = mul(c, 1.0 + fleck * 0.14 + micro * 0.08 - line * 0.045 - pore * 0.11 - speck * 0.03);
    c = mix(c, mul(x.b, 0.62), freckle * 0.55);
    Px {
        c,
        h: (0.66 + 0.11 * (1.0 - pad_d * 1.3).max(0.0) - 0.2 * line - 0.3 * pore - 0.08 * speck + micro * 0.14)
            .clamp(0.0, 1.0),
        r: (0.48 + oil * 0.55 + dryness * 0.3 + line * 0.12 + pore * 0.2 + micro * 0.2).clamp(0.24, 0.8),
        m: 0.0,
    }
}

pub(crate) fn fur(x: &Ctx, u: f32, v: f32) -> Px {
    // hairs lie downward (+v) and gather into locks
    let (wu, wv) = x.warp(u, v, 0.035, 0.016, 1);
    let (wu, wv) = x.warp(wu, wv, 0.009, 0.004, 3);
    let lock = x.streak(wu, wv, 0.008, 0.035, 5) - 0.5;
    let patch = x.f(u, v, 0.06, 4, 6);
    let base = mix(x.a, x.b, sm(0.4, 0.72, patch) * 0.55);
    let micro = grain(x, u, v, 0.0006, 7);
    // the underfur, then hairs laid over it from dark and deep to pale on top
    let under = x.streak(wu, wv, 0.0009, 0.006, 8) - 0.5;
    let mut c = mul(base, 0.42 + under * 0.5 + lock * 0.4);
    let mut h = 0.15 + under * 0.2;
    let layers = [(0.0036, 0.00028, 0.55, 0.62, 10u64), (0.0033, 0.00022, 0.45, 0.82, 20), (0.0034, 0.00018, 0.38, 1.02, 30), (0.0046, 0.00012, 0.28, 1.3, 40)];
    for (step, (cell, width, spread, tone, k)) in layers.into_iter().enumerate() {
        let s = strokes(x, wu, wv, cell, 2.6, width, PI * 0.5, spread, 0.92, k);
        let cover = (s * 1.9).min(1.0);
        c = mix(c, mul(base, tone * (1.0 + lock * 0.55)), cover);
        h = h + (0.25 + 0.2 * step as f32 + lock * 0.2 - h) * cover;
    }
    Px {
        c: mul(c, 1.0 + micro * 0.2),
        h: h.clamp(0.0, 1.0),
        r: (0.7 - 0.15 * h + micro * 0.1).clamp(0.45, 0.85),
        m: 0.0,
    }
}
