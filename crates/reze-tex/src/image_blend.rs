//! Straight-alpha image tiles. Only an explicit "blend" requests a fourth
//! channel. Keep the RGB-only material and mesh baking paths independent.

use crate::{picture::Picture, png_enc, recipes, to_u8};
use rayon::prelude::*;
use reze_types::spent::{on, Work};
use reze_types::{GeneratedTextureMaps, RezeResult};

type Axis = (usize, usize, f32);

// Projection wraps. Authored UVs use pixel centers and clamp at the image edge.
fn taps(i: usize, side: usize, n: usize, native: bool, repeats: f32) -> Axis {
    let u = if native {
        let edge = 0.5 / n as f32;
        ((i as f32 + 0.5) / side as f32).clamp(edge, 1.0 - edge)
    } else {
        (i as f32 / side as f32 * repeats).rem_euclid(1.0)
    };
    let x = u * n as f32 - 0.5;
    let first = (x.floor() as isize).rem_euclid(n as isize) as usize;
    (first, (first + 1) % n, x - x.floor())
}

// Interpolate RGB times opacity, then return straight RGB for glTF.
// Preserve the ordinary color interpolation when coverage is constant.
fn sample(source: &Picture, (x0, x1, tx): Axis, (y0, y1, ty): Axis) -> [u8; 4] {
    let at = |x, y| source.rgba[y * source.w + x];
    let pixels = [at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1)];
    let mix = |[a, b, c, d]: [f32; 4]| {
        (a * (1.0 - tx) + b * tx) * (1.0 - ty) + (c * (1.0 - tx) + d * tx) * ty
    };
    let coverage = pixels.map(|p| p[3] as f32);
    let alpha = mix(coverage);
    let weighted = alpha > 0.0 && coverage.iter().any(|&a| a != coverage[0]);
    let [r, g, b] = [0, 1, 2].map(|c| {
        let color = if weighted {
            mix(pixels.map(|p| p[c] as f32 * p[3] as f32)) / alpha
        } else {
            mix(pixels.map(|p| p[c] as f32))
        };
        to_u8(color / 255.0)
    });
    [r, g, b, to_u8(alpha / 255.0)]
}

pub(super) fn generate(
    size: u32,
    path: &str,
    native: bool,
    rough: Option<f32>,
    metal: Option<f32>,
    content_hash: String,
) -> RezeResult<GeneratedTextureMaps> {
    let side = size as usize;
    let rgba = on(Work::Maps, || -> RezeResult<_> {
        let source = Picture::load(path)?;
        if native && (source.w, source.h) == (side, side) {
            return Ok(source.rgba.into_flattened());
        }
        let tall = (source.w as f32 / source.h as f32).round().max(1.0);
        // Horizontal taps repeat on every row. At most one row of indices
        // is needed, and there is no full-size premultiplied scratch image.
        let varying = source.rgba.iter().any(|p| p[3] != source.rgba[0][3]);
        let columns = varying.then(|| {
            (0..side)
                .map(|x| taps(x, side, source.w, native, 1.0))
                .collect::<Vec<_>>()
        });
        let mut pixels = vec![0; side * side * 4];
        pixels
            .par_chunks_mut(side * 4)
            .enumerate()
            .for_each(|(y, row)| {
                if let Some(columns) = &columns {
                    let v = taps(y, side, source.h, native, tall);
                    for (texel, &u) in row.chunks_exact_mut(4).zip(columns) {
                        texel.copy_from_slice(&sample(&source, u, v));
                    }
                } else {
                    for (x, texel) in row.chunks_exact_mut(4).enumerate() {
                        let value = if native {
                            source.sample_uv(x, y, side)
                        } else {
                            source.sample(x as f32 / side as f32, y as f32 / side as f32 * tall)
                        };
                        texel.copy_from_slice(&value.map(to_u8));
                    }
                }
            });
        Ok(pixels)
    })?;
    // Free the decoded source before allocating the two constant maps.
    let (normal, orm, stats) = on(Work::Maps, || {
        let normal = [128, 128, 255].repeat(side * side);
        let r = rough.map_or(0.6, |r| r + (0.6 - 0.55) * 0.4);
        let orm =
            [255, to_u8(r.clamp(0.03, 0.98)), to_u8(metal.unwrap_or(0.0))].repeat(side * side);
        let stats = recipes::stats_with_channels::<4>(&rgba, &normal, &orm);
        (normal, orm, stats)
    });
    let (albedo_png, (normal_png, orm_png)) = on(Work::Encode, || {
        rayon::join(
            || png_enc::encode_rgba8_png(size, &rgba),
            || {
                rayon::join(
                    || png_enc::encode_rgb8_png(size, &normal),
                    || png_enc::encode_rgb8_png(size, &orm),
                )
            },
        )
    });
    Ok(GeneratedTextureMaps {
        size,
        albedo_png: albedo_png?,
        normal_png: normal_png?,
        orm_png: orm_png?,
        content_hash,
        stats,
    })
}
