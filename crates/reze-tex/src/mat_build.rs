//! Close-up building materials: wood, planks, brick, concrete, plaster. Colour `a` is the main
//! colour, `b` the dark grain, the mortar or the stain. Sizes are real.

use crate::mat::{mix, mul, sm, Ctx, Px};
use crate::mat_metal::{grain, strokes};
use std::f32::consts::PI;

/// Thin wandering cracks, 1 on a crack, about `cell` metres apart and `width` metres wide,
/// showing only where a slow noise lets them.
fn cracks(x: &Ctx, u: f32, v: f32, cell: f32, width: f32, share: f32, k: u64) -> f32 {
    let (wu, wv) = x.warp(u, v, cell * 0.45, cell * 0.5, k);
    let (wu, wv) = x.warp(wu, wv, cell * 0.08, cell * 0.07, k + 3);
    let c = x.cells(wu, wv, cell, cell, 1.0, k + 7);
    let w = width.max(x.texel_m * 0.9) / cell;
    let here = sm(1.0 - share - 0.06, 1.0 - share + 0.06, x.f(u, v, cell * 0.9, 3, k + 9));
    (1.0 - sm(w * 0.4, w * 1.6, c.edge)) * here * (width / x.texel_m.max(1e-6)).min(1.0)
}

/// One board's grain at metres `along`, `across` it: (latewood 0..1, pore, knot).
fn figure(x: &Ctx, u: f32, v: f32, across: f32, id: f32, knot: Option<(f32, f32)>) -> (f32, f32, f32) {
    let shift = id * 7.31;
    let su = u + shift.fract();
    let sway = x.streak(su, v, 0.45, 0.09, 101) - 0.5;
    let wave = x.streak(su, v, 0.11, 0.035, 102) - 0.5;
    let tight = x.streak(su, v, 0.03, 0.012, 103) - 0.5;
    let (mut bend, mut core) = (0.0, 0.0);
    if let Some((ku, dy)) = knot {
        let du = u - ku;
        let dx = (du - du.round()) * x.repeat;
        let r = (dx / 0.022).hypot(dy / 0.010) + (x.f(u, v, 0.008, 3, 104) - 0.5) * 0.5;
        // lines part around the knot and ring it
        bend = 0.007 * (-r * r / 6.0).exp() * (dy / 0.004).tanh();
        core = 1.0 - sm(0.75, 1.15, r);
    }
    let at = across + bend + sway * 0.085 + wave * 0.024 + tight * 0.0028 + shift;
    // rings are not evenly spaced: two wavelengths that drift against each other (integer counts per tile)
    let drift = x.streak(0.37, at / x.repeat, 1.0, 0.035, 106) - 0.5;
    let rings = x.n(0.0095);
    let wave_n = (x.repeat * 29.0 / std::f32::consts::TAU).round().max(1.0);
    let phase = (at / x.repeat) * rings as f32 + drift * 9.0 + ((at / x.repeat) * wave_n * std::f32::consts::TAU).sin() * 0.8;
    let calm = sm(0.44, 0.6, x.streak(su, v, 0.5, 0.06, 107));
    let t = phase - phase.floor();
    let ring_idx = (phase.floor() as i32).rem_euclid(rings) as f32;
    let strong = 0.45 + 0.55 * ((ring_idx * 12.9898).sin() * 43758.547).fract().abs();
    let late = sm(0.35, 0.82, t) * (1.0 - sm(0.86, 1.0, t)) * strong * (1.0 - 0.7 * calm);
    let pore = sm(0.6, 0.72, x.streak(su, v, 0.009, 0.00075, 105));
    (late, pore, core)
}

pub(crate) fn wood(x: &Ctx, u: f32, v: f32) -> Px {
    let across = v * x.repeat;
    // a couple of knots to the tile
    let bands = x.n(0.33);
    let row = (v * bands as f32).floor() as i32;
    let knot = (x.hash(0, row, bands, 110) > 0.45).then(|| {
        let kv = (row as f32 + 0.3 + 0.4 * x.hash(0, row, bands, 111)) / bands as f32;
        (x.hash(0, row, bands, 112), (v - kv) * x.repeat)
    });
    let (late, pore, core) = figure(x, u, v, across, 0.0, knot);
    let broad = x.f(u, v, 0.3, 4, 1) - 0.5;
    let fleck = x.streak(u, v, 0.05, 0.004, 2) - 0.5;
    let micro = grain(x, u, v, 0.0012, 3);
    let scratch = strokes(x, u, v, 0.045, 1.2, 0.00025, 0.2, PI, 0.4, 4);
    let mut c = mix(x.a, x.b, (late * 0.8 + pore * 0.3).min(1.0));
    c = mul(c, 1.0 + broad * 0.09 + fleck * 0.26 + micro * 0.22);
    c = mix(c, mul(x.b, 0.5), core * 0.85);
    c = mix(c, mul(x.a, 1.35), scratch * 0.45);
    Px {
        c,
        h: (0.6 + late * 0.22 - pore * 0.3 + micro * 0.2 - scratch * 0.25 - core * 0.1).clamp(0.0, 1.0),
        r: (0.5 - late * 0.14 + pore * 0.22 + broad * 0.08 + micro * 0.2 + scratch * 0.15 - core * 0.12)
            .clamp(0.2, 0.9),
        m: 0.0,
    }
}

pub(crate) fn planks(x: &Ctx, u: f32, v: f32) -> Px {
    let n = x.n(0.14);
    let y = v * n as f32;
    let row = y.floor() as i32;
    let b = y - y.floor();
    let w = x.repeat / n as f32;
    let id = |k: u64| x.hash(0, row, n, 120 + k);
    let joint = u - id(1);
    let along = (joint - joint.round()) * x.repeat;
    let from_side = b.min(1.0 - b) * w;
    let edge = from_side.min(along.abs()) + (x.f(u, v, 0.01, 4, 121) - 0.5) * 0.0012;
    let knot = (id(2) > 0.4).then(|| (id(1) + 0.2 + 0.6 * id(3), (b - 0.28 - 0.44 * id(4)) * w));
    let (late, pore, core) = figure(x, u, v, b * w, id(5), knot);
    let gap = 1.0 - sm(0.0006, 0.0022, edge);
    let round = sm(0.0015, 0.009, edge);
    let broad = x.f(u, v, 0.25, 4, 122) - 0.5;
    let fleck = x.streak(u, v, 0.05, 0.004, 123) - 0.5;
    let micro = grain(x, u, v, 0.0012, 124);
    // grime settles beside the joints, feet rub the middle pale
    let grime = (1.0 - sm(0.002, 0.022, edge)) * sm(0.3, 0.7, x.f(u, v, 0.06, 5, 125));
    let rubbed = sm(0.55, 0.75, x.f(u, v, 0.14, 5, 126));
    let scratch = strokes(x, u, v, 0.05, 1.3, 0.0003, 0.1, 1.2, 0.45, 127);
    let nx = (along.abs() - 0.022).abs();
    let ny = ((b - 0.5).abs() - 0.28).abs() * w;
    let d = nx.hypot(ny) + micro * 0.002;
    let nail = 1.0 - sm(0.0024, 0.0034, d);
    let stain = (1.0 - sm(0.003, 0.014, d)) * (1.0 - nail);
    let tone = 0.8 + 0.4 * id(6);
    let warm = (id(7) - 0.5) * 0.12;
    let mut c = mix(x.a, x.b, (late * 0.75 + pore * 0.28).min(1.0));
    c = [c[0] * (tone + warm * 0.4), c[1] * tone, c[2] * (tone - warm)];
    c = mul(c, 1.0 + broad * 0.09 + fleck * 0.24 + micro * 0.2);
    c = mix(c, mul(x.b, 0.45), core * 0.85);
    c = mix(c, mul(x.a, 1.3), (scratch * 0.5 + rubbed * 0.14 * (1.0 - late) * (1.0 - sm(0.004, 0.03, edge))).min(1.0));
    c = mix(c, [0.16, 0.12, 0.08], grime * 0.55);
    c = mix(c, mul(x.b, 0.5), stain * 0.45);
    c = mix(c, [0.13, 0.11, 0.1], nail);
    c = mix(c, [0.07, 0.05, 0.035], gap);
    Px {
        c,
        h: (round * (0.68 + late * 0.14 - pore * 0.2 + micro * 0.14 + (id(8) - 0.5) * 0.18 - scratch * 0.18)
            - nail * 0.2)
            .clamp(0.0, 1.0),
        r: (0.56 - late * 0.12 + pore * 0.2 + broad * 0.07 + micro * 0.18 - rubbed * 0.07 + grime * 0.25
            + gap * 0.3
            - nail * 0.2)
            .clamp(0.2, 0.95),
        m: nail * 0.8,
    }
}

pub(crate) fn brick(x: &Ctx, u: f32, v: f32) -> Px {
    let (cols, rows) = (x.n(0.225), (x.n(0.075) / 2).max(1) * 2);
    let y = v * rows as f32;
    let row = y.floor() as i32;
    let xx = u * cols as f32 + 0.5 * row.rem_euclid(2) as f32;
    let col = xx.floor() as i32;
    let (a, b) = (xx - xx.floor(), y - y.floor());
    let (w, h) = (x.repeat / cols as f32, x.repeat / rows as f32);
    let id = |k: u64| crate::noise::hash2_u32(col, row, cols, rows, x.seed.wrapping_add(130 + k));
    let micro = grain(x, u, v, 0.0016, 131);
    // edges wander, and here and there a piece has broken off
    let ragged = (x.f(u, v, 0.02, 4, 132) - 0.5) * 0.006 + micro * 0.0022;
    let knocked = sm(0.62, 0.72, x.f(u, v, 0.018, 4, 133)) * 0.008;
    let d = (a.min(1.0 - a) * w).min(b.min(1.0 - b) * h) + ragged - 0.0052;
    let face = sm(-0.0004, 0.0008, d - knocked);
    let broken = sm(-0.0004, 0.0008, d) * (1.0 - face);
    let cloud = x.f(u, v, 0.07, 5, 134) - 0.5;
    let mottle = x.f(u, v, 0.014, 5, 135) - 0.5;
    let sand = x.cells(u, v, 0.0022, 0.0022, 1.0, 136);
    let fleck = sm(0.84, 0.92, sand.id) * (1.0 - sm(0.2, 0.5, sand.d1));
    let dark = sm(0.14, 0.06, sand.id) * (1.0 - sm(0.2, 0.55, sand.d1));
    let pits = x.cells(u, v, 0.006, 0.006, 1.0, 137);
    let pit = sm(0.8, 0.9, pits.id) * (1.0 - sm(0.1, 0.35, pits.d1 + micro));
    let burnt = sm(0.55, 0.85, id(1)) * (0.5 + cloud * 1.2).clamp(0.0, 1.0);
    let warm = id(3) - 0.5;
    let mut clay = mul(x.a, 0.89 + 0.22 * id(2) + cloud * 0.35 + mottle * 0.18 + micro * 0.14);
    clay = [clay[0] * (1.0 + warm * 0.12), clay[1], clay[2] * (1.0 - warm * 0.14)];
    clay = mix(clay, mul(x.a, 0.5), burnt * 0.55);
    clay = mix(clay, [0.85, 0.68, 0.5], fleck * 0.3);
    clay = mix(clay, mul(x.a, 0.35), dark * 0.3 + pit * 0.45);
    // white salt blooms across several bricks
    let salt = sm(0.62, 0.8, x.f(u, v, 0.35, 5, 138)) * sm(0.35, 0.75, x.f(u, v, 0.03, 5, 139));
    clay = mix(clay, [0.82, 0.78, 0.72], salt * 0.35);
    let grit = x.cells(u, v, 0.0028, 0.0028, 1.0, 140);
    let mortar = mul(x.b, 0.86 + 0.34 * (grit.id - 0.5) + micro * 0.35 + (x.f(u, v, 0.09, 4, 141) - 0.5) * 0.3);
    // soot lies in the joint under each brick
    let shade = (1.0 - sm(0.0, 0.006, -d)) * (1.0 - face);
    let mut c = mix(mul(mortar, 1.0 - 0.18 * shade), clay, face);
    c = mix(c, mul(x.a, 1.08 + micro * 0.5), broken);
    let proud = sm(0.0, 0.0045, d - knocked);
    let height = face * (0.6 + 0.18 * proud + cloud * 0.16 + mottle * 0.14 + micro * 0.18 - 0.22 * pit
        + (id(4) - 0.5) * 0.12)
        + broken * (0.36 + micro * 0.4)
        + (1.0 - face - broken) * (0.12 + (1.0 - grit.d1).max(0.0) * 0.14 + micro * 0.12);
    Px {
        c,
        h: height.clamp(0.0, 1.0),
        r: (0.8 + cloud * 0.28 - burnt * 0.3 + micro * 0.25 + (1.0 - face) * 0.14 + salt * 0.1).clamp(0.35, 0.98),
        m: 0.0,
    }
}

pub(crate) fn concrete(x: &Ctx, u: f32, v: f32) -> Px {
    let (wu, wv) = x.warp(u, v, 0.12, 0.05, 150);
    let cloud = x.f(wu, wv, 0.45, 5, 151) - 0.5;
    let patch = x.f(wu, wv, 0.1, 6, 152) - 0.5;
    let mottle = x.f(u, v, 0.02, 4, 153) - 0.5;
    let micro = grain(x, u, v, 0.0018, 154);
    let sand = x.cells(u, v, 0.0025, 0.0025, 1.0, 155);
    let speck = sm(0.86, 0.94, sand.id) * (1.0 - sm(0.2, 0.55, sand.d1));
    let pale = sm(0.14, 0.06, sand.id) * (1.0 - sm(0.2, 0.55, sand.d1));
    // air holes left against the formwork, two sizes, in drifts
    let drift = 0.45 + x.f(u, v, 0.2, 3, 156);
    let mut hole = 0.0f32;
    for (cell, rare, k) in [(0.011f32, 0.86f32, 157u64), (0.03, 0.83, 158)] {
        let h = x.cells(wu, wv, cell, cell, 1.0, k);
        // most are pinpricks, few are wide
        let r = 0.06 + 0.17 * (h.id * 17.0).fract().powi(2);
        hole = hole.max(sm(rare, rare + 0.02, h.id * drift) * (1.0 - sm(r * 0.6, r, h.d1 + micro * 0.12)));
    }
    let run = sm(0.56, 0.8, x.streak(wu, v, 0.04, 0.6, 159)) * sm(0.4, 0.7, x.f(u, v, 0.3, 3, 160));
    let damp = sm(0.6, 0.78, x.f(wu, wv, 0.25, 6, 161));
    let crack = cracks(x, u, v, 0.22, 0.00045, 0.35, 162);
    // formwork joints and tie holes every 1.2 m, when the tile is that big
    let (mut seam, mut tie) = (0.0, 0.0);
    if x.repeat >= 1.0 {
        let panels = x.n(1.2) as f32;
        let size = x.repeat / panels;
        let wrap = |d: f32| d - d.round();
        seam = 1.0 - sm(0.001, 0.005, wrap(v * panels).abs() * size + micro * 0.004);
        let d = [0.25, 0.75]
            .iter()
            .map(|&at| (wrap(u * panels - at) * size).hypot(wrap(v * panels - 0.5) * size))
            .fold(f32::MAX, f32::min);
        tie = 1.0 - sm(0.011, 0.014, d + micro * 0.003);
    }
    let mut c = mix(x.a, x.b, (0.25 + patch * 1.1 + cloud * 0.6).clamp(0.0, 1.0));
    c = mul(c, 1.0 + cloud * 0.34 + patch * 0.22 + mottle * 0.14 + micro * 0.15);
    c = mix(c, mul(x.b, 0.6), speck * 0.35 * sm(0.4, 0.65, x.f(u, v, 0.05, 3, 163)));
    c = mix(c, mul(x.a, 1.2), pale * 0.45);
    c = mul(c, (1.0 - 0.16 * run) * (1.0 - 0.14 * damp));
    c = mix(c, mul(x.b, 0.45), (hole * 0.5 + crack * 0.7 + tie * 0.45 + seam * 0.3).min(1.0));
    Px {
        c,
        h: (0.7 + mottle * 0.14 + micro * 0.18 + patch * 0.08 - 0.5 * hole - 0.3 * crack - 0.6 * tie - 0.25 * seam)
            .clamp(0.0, 1.0),
        r: (0.72 + patch * 0.4 + mottle * 0.18 + micro * 0.2 - damp * 0.22 + hole * 0.2).clamp(0.3, 0.97),
        m: 0.0,
    }
}

pub(crate) fn plaster(x: &Ctx, u: f32, v: f32) -> Px {
    let (wu, wv) = x.warp(u, v, 0.06, 0.035, 170);
    let trowel = x.f(wu, wv, 0.2, 4, 171) - 0.5;
    let drag = x.streak(wu, wv, 0.14, 0.022, 172) - 0.5;
    let peel = x.f(u, v, 0.006, 3, 173) - 0.5;
    let micro = grain(x, u, v, 0.0014, 174);
    let grit = x.cells(u, v, 0.004, 0.004, 1.0, 175);
    let grain_of_sand = sm(0.9, 0.95, grit.id) * (1.0 - sm(0.15, 0.4, grit.d1));
    let crack = cracks(x, u, v, 0.16, 0.0004, 0.3, 176);
    let stain = sm(0.55, 0.8, x.f(wu, wv, 0.3, 6, 177));
    let soil = x.f(u, v, 0.045, 5, 178) - 0.5;
    // small places where the finish coat has flaked off
    let flaw = x.f(wu, wv, 0.05, 6, 179) + (x.f(u, v, 0.3, 3, 180) - 0.5) * 0.6;
    let flake = sm(0.815, 0.821, flaw);
    let lip = sm(0.79, 0.815, flaw) * (1.0 - flake);
    let mut c = mix(x.a, x.b, (stain * 0.5 + soil * 0.2).clamp(0.0, 1.0));
    c = mul(c, 1.0 + trowel * 0.05 + peel * 0.06 + micro * 0.08 - grain_of_sand * 0.08);
    c = mix(c, mul(x.b, 0.45), crack * 0.6);
    c = mix(c, mul(mix(x.a, x.b, 0.6), 0.95 + micro * 0.4 + (grit.id - 0.5) * 0.2), flake);
    c = mul(c, 1.0 + lip * 0.06);
    Px {
        c,
        h: (0.62 + trowel * 0.35 + drag * 0.12 + peel * 0.16 + micro * 0.1 + grain_of_sand * 0.12 - crack * 0.3
            - flake * (0.3 - micro * 0.3)
            + lip * 0.06)
            .clamp(0.0, 1.0),
        r: (0.78 + trowel * 0.3 + soil * 0.25 + micro * 0.15 + flake * 0.15).clamp(0.35, 0.97),
        m: 0.0,
    }
}
