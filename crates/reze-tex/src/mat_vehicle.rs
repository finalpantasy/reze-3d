//! Surfaces of real vehicles: lacquer flow, molded plastic, tire rubber, cast and worked metal,
//! seat pile and felt. Each one stacks detail from the texel up to a hand's width, so neither a
//! close-up nor a long panel reads as computer-smooth.

use crate::mat::{mul, sm, Ctx, Px};
use crate::mat_metal::{grain, strokes};
use std::f32::consts::PI;

/// How much steeper the relief is stored than it is. A lacquer ripple bends light by a tenth of a
/// degree, far below one step of an 8-bit normal map, so it is stored steep and scaled back by
/// the material's normal scale. 1 for everything else.
pub(crate) fn steeper(name: &str) -> f32 {
    match name {
        "orange_peel" => 32.0,
        "satin_metal" => 8.0,
        _ => 1.0,
    }
}

/// Looks whose color is one flat value: only gloss and relief need pictures.
pub fn flat(name: &str) -> bool {
    matches!(name, "paint" | "orange_peel" | "satin_metal" | "molded_plastic")
}

/// Grain a fraction of a millimeter to a few millimeters across: shade belongs to its own pits, and it needs more pixels.
pub fn fine(name: &str) -> bool {
    matches!(name, "orange_peel" | "satin_metal" | "molded_plastic" | "dash_skin" | "tire_rubber" | "cast_aluminum" | "velour" | "felt")
}

pub(crate) fn texel(name: &str, x: &Ctx, u: f32, v: f32) -> Px {
    match name {
        "orange_peel" => orange_peel(x, u, v),
        "satin_metal" => satin_metal(x, u, v),
        "molded_plastic" => molded_plastic(x, u, v),
        "dash_skin" => dash_skin(x, u, v),
        "tire_rubber" => tire_rubber(x, u, v),
        "cast_aluminum" => cast_aluminum(x, u, v),
        "velour" => velour(x, u, v),
        _ => felt(x, u, v),
    }
}

/// The long and short waves sprayed lacquer dries with.
fn orange_peel(x: &Ctx, u: f32, v: f32) -> Px {
    let (wu, wv) = x.warp(u, v, 0.02, 0.006, 1);
    let long = x.f(wu, wv, 0.011, 2, 3) - 0.5;
    let short = x.f(wu, wv, 0.0042, 2, 4) - 0.5;
    let haze = x.f(u, v, 0.09, 4, 5) - 0.5;
    Px {
        c: mul(x.a, 1.0 + haze * 0.02),
        h: (0.5 + long * 0.9 + short * 0.35).clamp(0.0, 1.0),
        r: (0.35 + haze * 0.12).clamp(0.2, 0.5),
        m: 0.0,
    }
}

/// Hairlines every way, handling haze and slow waves of worked, polished or plated metal.
fn satin_metal(x: &Ctx, u: f32, v: f32) -> Px {
    let wave = x.f(u, v, 0.03, 3, 1) - 0.5;
    let hair = strokes(x, u, v, 0.012, 1.5, 0.0001, 0.4, PI, 0.7, 2)
        .max(strokes(x, u, v, 0.03, 1.2, 0.00016, 1.3, PI, 0.5, 20));
    let fine = grain(x, u, v, 0.0008, 40);
    let cloud = x.f(u, v, 0.07, 4, 41) - 0.5;
    let smudge = sm(0.56, 0.78, x.f(u, v, 0.035, 5, 42));
    Px {
        c: mul(x.a, 1.0 + cloud * 0.03),
        h: (0.5 + wave * 0.7 + fine * 0.12 - hair * 0.16).clamp(0.0, 1.0),
        r: (0.4 + cloud * 0.22 + smudge * 0.10 + hair * 0.12 + fine * 0.08).clamp(0.15, 0.8),
        m: 1.0,
    }
}

/// The etched grain of an injection mold: small round-topped islands of uneven size.
fn molded_plastic(x: &Ctx, u: f32, v: f32) -> Px {
    let (wu, wv) = x.warp(u, v, 0.0022, 0.0007, 1);
    let isle = x.cells(wu, wv, 0.00125, 0.00125, 1.0, 3);
    let dust = grain(x, u, v, 0.0006, 4);
    let top = sm(0.02, 0.5, isle.edge) * (0.65 + 0.35 * isle.id);
    let flow = x.f(u, v, 0.08, 4, 5) - 0.5;
    let hand = x.f(u, v, 0.022, 4, 6) - 0.5;
    Px {
        c: mul(x.a, 1.0 + flow * 0.05),
        h: (0.18 + 0.62 * top + 0.22 * dust).clamp(0.0, 1.0),
        // tops are rubbed, valleys stay dull
        r: (0.62 - 0.10 * top + flow * 0.24 + hand * 0.14 + dust * 0.05).clamp(0.3, 0.9),
        m: 0.0,
    }
}

/// Soft dash and wheel skin: low rounded pebbles parted by fine creases of uneven depth.
fn dash_skin(x: &Ctx, u: f32, v: f32) -> Px {
    let (wu, wv) = x.warp(u, v, 0.006, 0.0022, 1);
    let (wu, wv) = x.warp(wu, wv, 0.0018, 0.0006, 3);
    let big = x.cells(wu, wv, 0.0023, 0.0020, 1.0, 5);
    let small = x.cells(wu, wv, 0.0013, 0.0013, 1.0, 6);
    let depth = 0.45 + 0.55 * x.f(u, v, 0.012, 3, 7);
    let crease = (1.0 - sm(0.0, 0.26, big.edge)) * depth;
    let fold = (1.0 - sm(0.0, 0.2, small.edge)) * 0.4 * sm(0.4, 0.62, x.f(u, v, 0.009, 3, 8));
    let low = crease.max(fold);
    let dome = (1.0 - 1.5 * big.d1 * big.d1).max(0.0);
    let micro = grain(x, u, v, 0.0006, 9);
    let polish = x.f(u, v, 0.05, 4, 10) - 0.5;
    Px {
        c: mul(x.a, 1.0 - 0.05 * low + micro * 0.03 + polish * 0.04),
        h: (0.34 + 0.5 * dome - 0.24 * low + 0.06 * (big.id - 0.5) + 0.1 * micro).clamp(0.0, 1.0),
        r: (0.6 + 0.16 * low + 0.24 * polish + 0.06 * micro).clamp(0.3, 0.92),
        m: 0.0,
    }
}

/// Cured rubber: a mat skin with pinholes, the gray bloom that wax leaves, and light scuffs.
fn tire_rubber(x: &Ctx, u: f32, v: f32) -> Px {
    let micro = grain(x, u, v, 0.0016, 1);
    let skin = x.f(u, v, 0.006, 4, 2) - 0.5;
    let (wu, wv) = x.warp(u, v, 0.03, 0.02, 3);
    let bloom = sm(0.44, 0.74, x.f(wu, wv, 0.055, 5, 5));
    let pin = x.cells(u, v, 0.0034, 0.0034, 1.0, 6);
    let hole = sm(0.92, 0.97, pin.id) * (1.0 - sm(0.08, 0.3, pin.d1));
    let scuff = strokes(x, u, v, 0.02, 0.9, 0.0004, 0.9, PI, 0.35, 7) * 0.7;
    Px {
        c: mul(x.a, 1.0 + 0.22 * (bloom - 0.35) + micro * 0.22 + scuff * 0.2 - 0.06 * hole),
        h: (0.55 + 0.8 * micro + 0.4 * skin - 0.12 * hole - 0.06 * scuff).clamp(0.0, 1.0),
        r: (0.76 + 0.12 * bloom + 0.12 * micro - 0.12 * skin + 0.08 * scuff).clamp(0.45, 0.97),
        m: 0.0,
    }
}

/// Clean cast aluminum: the skin of the sand or die, without the oxide of iron.
fn cast_aluminum(x: &Ctx, u: f32, v: f32) -> Px {
    let (wu, wv) = x.warp(u, v, 0.004, 0.0014, 1);
    let sand = x.cells(wu, wv, 0.0014, 0.0014, 1.0, 3);
    let lump = x.f(u, v, 0.014, 4, 4) - 0.5;
    let micro = grain(x, u, v, 0.001, 5);
    let pores = x.cells(wu, wv, 0.009, 0.009, 1.0, 6);
    let pore = sm(0.86, 0.92, pores.id) * (1.0 - sm(0.02, 0.12, pores.d1));
    let stain = x.f(wu, wv, 0.07, 5, 7) - 0.5;
    let h = (0.42 + 0.3 * (0.7 - sand.d1) + 0.4 * lump + 0.35 * micro - 0.4 * pore).clamp(0.0, 1.0);
    let rubbed = sm(0.52, 0.74, h);
    Px {
        c: mul(x.a, 0.96 + 0.05 * rubbed + 0.05 * micro + stain * 0.08 - 0.15 * pore),
        h,
        r: (0.54 - 0.10 * rubbed + 0.10 * micro + stain * 0.16).clamp(0.22, 0.85),
        m: 1.0,
    }
}

/// Short cut pile: it leans one way or the other where it was brushed, and looks lighter or darker.
fn velour(x: &Ctx, u: f32, v: f32) -> Px {
    let (wu, wv) = x.warp(u, v, 0.05, 0.03, 1);
    let lean = x.f(wu, wv, 0.045, 3, 3) - 0.5;
    let tuft = x.cells(u, v, 0.0009, 0.0011, 1.0, 5);
    let hair = x.streak(u, v, 0.0006, 0.0016, 6) - 0.5;
    let yarn = x.f(u, v, 0.004, 3, 7) - 0.5;
    let top = (1.0 - tuft.d1).max(0.0);
    Px {
        c: mul(x.a, 0.80 + 0.26 * top + 0.5 * hair + 0.42 * lean + 0.16 * yarn + 0.1 * (tuft.id - 0.5)),
        h: (0.25 + 0.5 * top + 0.4 * hair + 0.15 * yarn).clamp(0.0, 1.0),
        r: (0.9 + lean * 0.12).clamp(0.7, 0.98),
        m: 0.0,
    }
}

/// Needled felt, as on headliners, door cards and cab carpet: fibers lying every way.
fn felt(x: &Ctx, u: f32, v: f32) -> Px {
    let low = strokes(x, u, v, 0.0022, 1.6, 0.00016, 0.3, PI, 0.95, 1);
    let mid = strokes(x, u, v, 0.0028, 1.6, 0.00016, 1.2, PI, 0.9, 20);
    let high = strokes(x, u, v, 0.0024, 1.4, 0.00014, 2.1, PI, 0.75, 40);
    let clump = x.f(u, v, 0.006, 4, 60) - 0.5;
    let cloud = x.f(u, v, 0.08, 4, 61) - 0.5;
    let nap = grain(x, u, v, 0.0009, 70);
    let pile = (0.3 * low).max(0.65 * mid).max(high);
    Px {
        c: mul(x.a, 0.88 + 0.13 * pile + 0.10 * nap + 0.10 * clump + 0.05 * cloud),
        h: (0.2 + 0.4 * pile + 0.3 * nap + 0.2 * clump).clamp(0.0, 1.0),
        r: 0.95,
        m: 0.0,
    }
}
