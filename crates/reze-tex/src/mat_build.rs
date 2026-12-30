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
    wood_at(x, u, v)(x)
}

pub(crate) fn wood_at(x: &Ctx, u: f32, v: f32) -> impl Fn(&Ctx) -> Px {
    let across = v * x.repeat;
    // a couple of knots to the tile
    let bands = x.n(0.33);
    let row = (v * bands as f32).floor() as i32;
    let knot = (x.hash(0, row, bands, 110) > 0.45).then(|| {
        let kv = (row as f32 + 0.3 + 0.4 * x.hash(0, row, bands, 111)) / bands as f32;
        (x.hash(0, row, bands, 112), (v - kv) * x.repeat)
    });
    let (late, pore, core) = if let Some((ku, dy)) = knot.filter(|_| bands == 1 && x.repeat <= 0.15) {
        // A small single-band veneer can contain the same knot on both sides
        // of the tile. Unwrapped dy makes the grain jump at the tile boundary;
        // shortest distance alone moves that jump to the opposite point. Blend
        // the two periodic images only near the antipode, where their roles
        // exchange, instead of adding a second knot. Ordinary repeats keep
        // their established grain and the shared plank figure is untouched.
        let d = dy / x.repeat;
        let d = d - d.round();
        let nearest = figure(x, u, v, across, 0.0, Some((ku, d * x.repeat)));
        let blend = 0.5 * sm(0.4, 0.5, d.abs());
        if blend > 0.0 {
            let alternate = figure(x, u, v, across, 0.0, Some((ku, (d - d.signum()) * x.repeat)));
            (nearest.0 * (1.0 - blend) + alternate.0 * blend,
             nearest.1,
             nearest.2 * (1.0 - blend) + alternate.2 * blend)
        } else { nearest }
    } else {
        figure(x, u, v, across, 0.0, knot)
    };
    let broad = x.f(u, v, 0.3, 4, 1) - 0.5;
    let fleck = x.streak(u, v, 0.05, 0.004, 2) - 0.5;
    let micro = grain(x, u, v, 0.0012, 3);
    let scratch = strokes(x, u, v, 0.045, 1.2, 0.00025, 0.2, PI, 0.4, 4);
    let tone = (late * 0.8 + pore * 0.3).min(1.0);
    let light = 1.0 + broad * 0.09 + fleck * 0.26 + micro * 0.22;
    move |dye| Px {
        c: {
            let c = mul(mix(dye.a, dye.b, tone), light);
            let c = mix(c, mul(dye.b, 0.5), core * 0.85);
            mix(c, mul(dye.a, 1.35), scratch * 0.45)
        },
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

#[cfg(test)]
mod wood_seam_tests {
    use super::*;
    use reze_types::TextureRecipe;
    fn context(repeat:f32,seed:u64)->Ctx {
        Ctx {a:[0.70,0.50,0.30],b:[0.30,0.15,0.08],repeat,seed,texel_m:repeat/4096.0}
    }
    fn seed_with_knot(want:bool)->u64 {
        (0..1000).find(|&seed| {
            let x=context(0.05,seed);
            (x.hash(0,0,1,110)>0.45)==want
        }).unwrap()
    }
    fn jump(a:Px,b:Px)->f32 {
        let color=a.c.into_iter().zip(b.c).map(|(a,b)|(a-b).abs()).fold(0.0_f32,f32::max);
        color.max((a.h-b.h).abs()).max((a.r-b.r).abs())
    }
    fn max_jump(x:&Ctx,v1:f32,v2:f32)->f32 {
        (0..128).map(|i| {let u=i as f32/128.;jump(wood(x,u,v1),wood(x,u,v2))}).fold(0.0_f32,f32::max)
    }
    #[test]
    fn one_band_knot_is_continuous_across_repeat_and_opposite_point() {
        let seed=seed_with_knot(true);let absent=seed_with_knot(false);
        let eps=1./65536.;
        let mut max_seam=0.0_f32;let mut max_antipode=0.0_f32;
        for repeat in [0.005,0.05,0.10,0.15] {
            let x=context(repeat,seed);let control=context(repeat,absent);
            assert_eq!(x.n(0.33),1);
            let kv=0.3+0.4*x.hash(0,0,1,111);
            let opposite=(kv+0.5).fract();
            let seam=max_jump(&x,-eps,eps);
            let periodic=max_jump(&x,1.0-eps,1.0+eps);
            let antipode=max_jump(&x,opposite-eps,opposite+eps);
            let control_seam=max_jump(&control,-eps,eps);
            let interior=max_jump(&x,0.25-eps,0.25+eps);
            eprintln!("wood seed={seed} repeat={repeat} kv={kv:.6} seam={seam:.6} periodic={periodic:.6} antipode={antipode:.6} no-knot={control_seam:.6} interior={interior:.6}");
            assert!(control_seam<0.02,"no-knot control is not continuous");
            max_seam=max_seam.max(seam).max(periodic);
            max_antipode=max_antipode.max(antipode);
        }
        assert!(max_seam<0.02,"visible knot seam: {max_seam}");
        assert!(max_antipode<0.02,"fix must not move discontinuity to opposite point: {max_antipode}");
    }
    #[test]
    fn periodic_knot_does_not_move_the_seam_for_other_seeds() {
        let eps=1./262144.;
        let seeds=(0..100).filter(|&seed|context(0.05,seed).hash(0,0,1,110)>0.45).take(8);
        for seed in seeds {
            for repeat in [0.005,0.05,0.10,0.15] {
                let x=context(repeat,seed);
                let kv=0.3+0.4*x.hash(0,0,1,111);
                let opposite=(kv+0.5).fract();
                for center in [0.0,1.0,opposite] {
                    let fine=max_jump(&x,center-eps,center+eps);
                    // The shrinking epsilon must not leave a fixed jump from switching images.
                    assert!(fine<0.02,"seed {seed}, repeat {repeat}, v={center}: jump {fine}");
                }
            }
        }
    }

    fn map_seam_jump(rgb:&[u8],s:usize)->(f64,f64) {
        let row=s*3;
        let pair=|a:usize,b:usize| rgb[a*row..(a+1)*row].iter().zip(&rgb[b*row..(b+1)*row]).map(|(a,b)| a.abs_diff(*b) as f64).sum::<f64>()/row as f64;
        (pair(s-1,0),(pair(0,1)+pair(s-2,s-1))*0.5)
    }
    #[test]
    fn native_wood_maps_do_not_have_a_knot_stripe_at_tile_boundary() {
        use sha2::{Digest,Sha256};
        let seed=seed_with_knot(true);
        let make=|size,repeat,seed| crate::recipes::generate_raw_maps(size,&TextureRecipe::Mat{name:"wood".into(),colors:vec![[0.70,0.50,0.30],[0.30,0.15,0.08]],repeat,rough:None,metal:None,path:None,emissive_strength:None,relief:None,seed});
        let small=make(256,0.05,seed);let regular=make(1024,1.0,seed);let absent=make(256,0.05,seed_with_knot(false));let ordinary_single=make(256,0.3,seed);let high=make(4096,0.05,seed);
        for (label,m) in [("small256",&small),("regular1024",&regular),("no-knot256",&absent),("ordinary-single256",&ordinary_single),("small4096",&high)] {
            eprintln!("wood {label}: albedo={:x} normal={:x} orm={:x}",Sha256::digest(&m.albedo_rgb),Sha256::digest(&m.normal_rgb),Sha256::digest(&m.orm_rgb));
        }
        let (seam,steps)=map_seam_jump(&high.albedo_rgb,4096);
        eprintln!("native 4K albedo seam mean byte jump={seam:.5}, adjacent mean={steps:.5}");
        assert!(seam<=steps*3.0+0.5,"tile boundary creates a visible extra stripe");
    }
}
