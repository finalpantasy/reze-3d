//! Area filtering for smaller LODs, including nonintegral reduction ratios.
use super::{Image, MapRole};
use glam::DVec3;
use rayon::prelude::*;
use reze_tex::noise::srgb_to_linear;
use std::sync::LazyLock;

// 24 fractional bits keep the accumulated light accurate at byte
// boundaries while leaving room in a u64 for more than a trillion texels.
const ONE: u64 = 1 << 24;

struct Light {
    linear: [u64; 256],
    next: [u64; 256],
    start: [u8; 4097],
}

impl Light {
    fn new() -> Self {
        let fixed = |c| (srgb_to_linear(c) * ONE as f32).round() as u64;
        let linear = std::array::from_fn(|i| fixed(i as f32 / 255.));
        let next = std::array::from_fn(|i| {
            if i == 255 {
                u64::MAX
            } else {
                fixed((i as f32 + 0.5) / 255.)
            }
        });
        let start =
            std::array::from_fn(|i| next.partition_point(|&t| t <= i as u64 * (ONE / 4096)) as u8);
        Self {
            linear,
            next,
            start,
        }
    }
    // A 1/4096 interval is narrower than the smallest sRGB byte step.
    // One threshold comparison inside the interval gives nearest rounding.
    fn encode(&self, c: u64) -> u8 {
        let lo = self.start[(c / (ONE / 4096)) as usize];
        lo + u8::from(c >= self.next[lo as usize])
    }
}

static LIGHT: LazyLock<Light> = LazyLock::new(Light::new);

pub(super) fn resize(img: &Image, w: u32, h: u32) -> Vec<u8> {
    let whole = img.width % w == 0 && img.height % h == 0;
    let (w, h) = (w as usize, h as usize);
    if img.role == MapRole::Color && img.width as usize == w * 2 && img.height as usize == h * 2 {
        return color_half(&img.rgba, w, h);
    }
    match (img.role == MapRole::Color, whole) {
        (true, true) => filter::<true, true>(img, w, h),
        (false, true) => filter::<false, true>(img, w, h),
        (true, false) => filter::<true, false>(img, w, h),
        (false, false) => filter::<false, false>(img, w, h),
    }
}

// Halving is the common case. Stream two rows at a time so the inner
// loop needs no row offsets, overlap calculations or variable division.
fn color_half(bytes: &[u8], w: usize, h: usize) -> Vec<u8> {
    let light = &*LIGHT;
    let mut out = vec![0; w * h * 4];
    out.par_chunks_exact_mut(w * 4)
        .zip(bytes.par_chunks_exact(w * 16))
        .for_each(|(row, rows)| {
            let (a, b) = rows.split_at(w * 8);
            for ((dst, p), q) in row
                .chunks_exact_mut(4)
                .zip(a.chunks_exact(8))
                .zip(b.chunks_exact(8))
            {
                let read = |v: u8| light.linear[v as usize];
                for j in 0..3 {
                    let sum = read(p[j]) + read(p[4 + j]) + read(q[j]) + read(q[4 + j]);
                    dst[j] = light.encode(sum / 4);
                }
                dst[3] = ((p[3] as u16 + p[7] as u16 + q[3] as u16 + q[7] as u16 + 2) / 4) as u8;
            }
        });
    out
}

fn filter<const COLOR: bool, const WHOLE: bool>(img: &Image, w: usize, h: usize) -> Vec<u8> {
    let (sw, sh) = (img.width as usize, img.height as usize);
    // Integer overlap lengths in a common coordinate system. The source
    // pixel width is w and each output covers sw units, likewise for y.
    // For exact reductions each covered source pixel has the same weight.
    let (nx, ny) = (sw / w, sh / h);
    let area = if WHOLE { nx * ny } else { sw * sh } as u64;
    let light = &*LIGHT;
    let mut out = vec![0; w * h * 4];
    out.par_chunks_exact_mut(w * 4)
        .enumerate()
        .for_each(|(y, row)| {
            let (top, bottom) = (y * sh, (y + 1) * sh);
            let (y0, y1) = if WHOLE {
                (y * ny, (y + 1) * ny)
            } else {
                (top / h, bottom.div_ceil(h))
            };
            for (x, dst) in row.chunks_exact_mut(4).enumerate() {
                let (left, right) = (x * sw, (x + 1) * sw);
                let (x0, x1) = if WHOLE {
                    (x * nx, (x + 1) * nx)
                } else {
                    (left / w, right.div_ceil(w))
                };
                // The sum of even one 8K channel can exceed a u32.
                let mut data = [0u64; 4];
                for sy in y0..y1 {
                    let dy = bottom.min((sy + 1) * h) - top.max(sy * h);
                    let src = &img.rgba[(sy * sw + x0) * 4..(sy * sw + x1) * 4];
                    for (i, p) in src.chunks_exact(4).enumerate() {
                        let weight = if WHOLE {
                            1
                        } else {
                            let sx = x0 + i;
                            let dx = right.min((sx + 1) * w) - left.max(sx * w);
                            (dx * dy) as u64
                        };
                        for j in 0..3 {
                            let v = p[j] as usize;
                            data[j] += if COLOR { light.linear[v] } else { v as u64 } * weight;
                        }
                        data[3] += p[3] as u64 * weight;
                    }
                }
                let round = |v: u64| ((v + area / 2) / area) as u8;
                let color = if COLOR {
                    [data[0], data[1], data[2]].map(|v| light.encode(v / area))
                } else if img.role == MapRole::Normal {
                    // Normalize before quantizing. A cancelled pair has no slope.
                    let signed = |c: u64| c as f64 - area as f64 * 127.5;
                    let n = DVec3::new(signed(data[0]), signed(data[1]), signed(data[2]))
                        .normalize_or(DVec3::Z);
                    n.to_array().map(|v| ((v + 1.) * 127.5).round() as u8)
                } else {
                    [round(data[0]), round(data[1]), round(data[2])]
                };
                dst[..3].copy_from_slice(&color);
                dst[3] = round(data[3]);
            }
        });
    out
}
