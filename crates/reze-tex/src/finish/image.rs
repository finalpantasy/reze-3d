//! Filter opaque projected images before they become material tiles.

use crate::noise::{linear_to_srgb, srgb_to_linear};
use crate::picture::Picture;
use crate::to_u8;

/// Source pixels overlapping one destination interval. Integer endpoints
/// keep fractional coverage exact, even for a very long strip of artwork.
fn footprint(i: usize, source: usize, dest: usize) -> impl Iterator<Item = (usize, u64)> {
    let step = dest as u64;
    let left = i as u64 * source as u64;
    let right = left + source as u64;
    (left / step..right.div_ceil(step)).map(move |j| {
        (j as usize, right.min((j + 1) * step) - left.max(j * step))
    })
}

/// A center tap sees at most two texels per axis. Wider footprints can
/// miss a whole stripe. Reduce one copy of the picture in linear light,
/// then repeat it at its original rate, including very wide panoramas.
pub(super) fn prepare(mut p: Picture, side: usize) -> (Picture, f32) {
    let tall = (p.w as f32 / p.h as f32).round().max(1.0);
    let w = p.w.min(side.max(1));
    let h = p.h.min(side.max(1).div_ceil(tall as usize));
    if p.w <= 2 * w && p.h <= 2 * h {
        return (p, tall);
    }
    let linear: [f64; 256] = std::array::from_fn(|i| srgb_to_linear(i as f32 / 255.0) as f64);
    let whole = p.w.is_multiple_of(w) && p.h.is_multiple_of(h);
    let (sx, sy) = (p.w / w, p.h / h);
    let area = if whole { sx * sy } else { p.w * p.h } as f64;
    for y in 0..h {
        for x in 0..w {
            let mut rgb = [0.0; 3];
            if whole {
                // E.g. 4096 to 1024. Each texel has the same weight.
                for row in y * sy..(y + 1) * sy {
                    let start = row * p.w + x * sx;
                    for px in &p.rgba[start..start + sx] {
                        for k in 0..3 { rgb[k] += linear[px[k] as usize]; }
                    }
                }
            } else {
                for (row, dy) in footprint(y, p.h, h) {
                    for (col, dx) in footprint(x, p.w, w) {
                        let px = p.rgba[row * p.w + col];
                        let weight = (dx * dy) as f64;
                        for k in 0..3 { rgb[k] += linear[px[k] as usize] * weight; }
                    }
                }
            }
            let [r, g, b] = rgb.map(|v| to_u8(linear_to_srgb((v / area) as f32)));
            // Both axes shrink or stay put. Every later footprint starts
            // past this output index, so no second picture is needed.
            p.rgba[y * w + x] = [r, g, b, 255];
        }
    }
    p.rgba.truncate(w * h);
    p.rgba.shrink_to_fit();
    (p.w, p.h) = (w, h);
    (p, tall)
}
