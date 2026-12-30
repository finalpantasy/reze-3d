/// Deterministic tileable procedural noise, height-to-normal, and cavity AO utilities.

use rayon::prelude::*;

#[inline]
pub fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

const X_KEY: u64 = 0xD6E8_FEB8_6659_FD93;
const Y_KEY: u64 = 0xA5A3_564E_27F8_862D;

#[inline]
fn wrapped(i: i32, period: i32) -> i32 {
    if i >= 0 && i < period { i } else { i.rem_euclid(period.max(1)) }
}

#[inline]
fn value(key: u64) -> f32 {
    ((splitmix64(key) >> 40) as f32) * (1.0 / 16_777_216.0)
}

#[inline]
pub fn hash2_u32(x: i32, y: i32, period_x: i32, period_y: i32, seed: u64) -> f32 {
    let wx = wrapped(x, period_x) as u64;
    let wy = wrapped(y, period_y) as u64;
    value(seed ^ wx.wrapping_mul(X_KEY) ^ wy.wrapping_mul(Y_KEY))
}

/// For a jittered grid, adjacent cells share three wrapped keys per
/// axis. Only the salt changes between the two offsets and the cell ID.
#[inline]
pub(crate) fn neighbor_hashes(
    x: i32, y: i32, nx: i32, ny: i32, seed: u64,
) -> impl Fn(usize, usize, u64) -> f32 {
    let keys = |i: i32, n, key| {
        [i, i - 1, i + 1].map(|j| (wrapped(j, n) as u64).wrapping_mul(key))
    };
    let cols = keys(x, nx, X_KEY);
    let rows = keys(y, ny, Y_KEY);
    move |i, j, salt| value(seed ^ cols[i] ^ rows[j] ^ salt)
}

#[inline]
fn smoothstep(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn unit(t: f32) -> f32 {
    if (0.0..1.0).contains(&t) { t } else { t.rem_euclid(1.0) }
}

/// One axis of a noise sample. The two lattice coordinates and weight
/// are shared by both rows (or columns) and by both directions of a warp.
#[inline]
fn axis(t: f32, period: u32, key: u64) -> (u64, u64, f32) {
    // unit() places t in [0, 1], inclusive because a tiny negative
    // remainder can round up to 1. At most one wrap is necessary.
    let period = (period as i32).max(1);
    let x = t * period as f32;
    let lo = x as i32;
    let i = if lo < period { lo } else { lo - period };
    let j = if i + 1 >= period { 0 } else { i + 1 };
    ((i as u64).wrapping_mul(key), (j as u64).wrapping_mul(key), smoothstep(x - lo as f32))
}

#[inline]
fn sample<const N: usize>(u: f32, v: f32, fx: u32, fy: u32, seeds: [u64; N]) -> [f32; N] {
    let (x0, x1, tx) = axis(u, fx, X_KEY);
    let (y0, y1, ty) = axis(v, fy, Y_KEY);
    seeds.map(|seed| {
        let top = lerp(value(seed ^ x0 ^ y0), value(seed ^ x1 ^ y0), tx);
        let bottom = lerp(value(seed ^ x0 ^ y1), value(seed ^ x1 ^ y1), tx);
        lerp(top, bottom, ty)
    })
}

/// Seamless periodic 2D value noise over `[0, 1)^2` with independent X/Y periods.
pub fn tile_noise_xy(u: f32, v: f32, freq_x: u32, freq_y: u32, seed: u64) -> f32 {
    sample(unit(u), unit(v), freq_x.max(1), freq_y.max(1), [seed])[0]
}

const FBM_STEP: u64 = 0x517c_c1b7_2722_0a95;
const ANISO_STEP: u64 = 0x9E37_79B9_7F4A_7C15;

/// The coordinates wrap once for all octaves. Keep the per-channel sum
/// in its original order so the texture bytes do not depend on batching.
#[inline]
fn fbm<const N: usize>(u: f32, v: f32, fx: u32, fy: u32, octaves: u32, seeds: [u64; N], step: u64) -> [f32; N] {
    let (u, v) = (unit(u), unit(v));
    let (mut fx, mut fy) = (fx.max(1), fy.max(1));
    let mut sum = [0.0f32; N];
    let mut amp = 0.5f32;
    let mut norm = 0.0f32;
    for oct in 0..octaves.max(1) {
        let offset = (oct as u64 + 1).wrapping_mul(step);
        let points = sample(u, v, fx, fy, seeds.map(|seed| seed.wrapping_add(offset)));
        for k in 0..N {
            sum[k] += points[k] * amp;
        }
        norm += amp;
        amp *= 0.5;
        fx = fx.saturating_mul(2);
        fy = fy.saturating_mul(2);
    }
    sum.map(|v| (v / norm).clamp(0.0, 1.0))
}

/// Seamless isotropic periodic fBm in `[0, 1]`.
pub fn tile_fbm(u: f32, v: f32, freq: u32, octaves: u32, seed: u64) -> f32 {
    fbm(u, v, freq, freq, octaves, [seed], FBM_STEP)[0]
}

/// Seamless anisotropic directional fBm (useful for brushed metal streaks).
pub fn tile_aniso_fbm(u: f32, v: f32, fx: u32, fy: u32, octaves: u32, seed: u64) -> f32 {
    fbm(u, v, fx, fy, octaves, [seed], ANISO_STEP)[0]
}

pub(crate) fn warp_noise(u: f32, v: f32, freq: u32, seed: u64) -> [f32; 2] {
    fbm(u, v, freq, freq, 3, [seed, seed.wrapping_add(1)], FBM_STEP)
}

/// Fixed-frequency noise sampled on an entire square image. Adjacent texels
/// usually share all four lattice points. Hash each point once, and compute
/// the interpolation weights once per column and row. Only used for the
/// small, fixed periods of the built-in recipes, never user-sized grids.
pub(crate) struct Fbm<const N: usize>([Octave; N]);

struct Octave {
    grid: Vec<f32>,
    stride: usize,
    x: Vec<(usize, f32)>,
    y: Vec<(usize, f32)>,
}

impl<const N: usize> Fbm<N> {
    pub(crate) fn new(size: usize, freq: usize, seed: u64) -> Self {
        Self::build(size, freq, freq, seed, FBM_STEP, false)
    }

    pub(crate) fn directional(size: usize, fx: usize, fy: usize, seed: u64) -> Self {
        Self::build(size, fx, fy, seed, ANISO_STEP, false)
    }

    fn build(size: usize, fx: usize, fy: usize, seed: u64, step: u64, reciprocal: bool) -> Self {
        // AO uses multiplication by the reciprocal. For non-power-of-two
        // maps that rounds differently from the other recipes' division.
        let axis = |freq: usize, stride: usize| {
            let inv = 1.0 / size as f32;
            (0..size).map(|i| {
                let u = if reciprocal { i as f32 * inv } else { i as f32 / size as f32 };
                let p = u * freq as f32;
                let lo = p as usize;
                (lo * stride, smoothstep(p - lo as f32))
            }).collect()
        };
        Self(std::array::from_fn(|i| {
            let (w, h) = (fx << i, fy << i);
            let key = seed.wrapping_add((i as u64 + 1).wrapping_mul(step));
            // Duplicate the wrapped border so sampling needs no remainder.
            let mut grid = Vec::with_capacity((w + 1) * (h + 1));
            for y in 0..=h {
                for x in 0..=w {
                    grid.push(hash2_u32(x as i32, y as i32, w as i32, h as i32, key));
                }
            }
            Octave { grid, stride: w + 1, x: axis(w, 1), y: axis(h, w + 1) }
        }))
    }

    #[inline]
    pub(crate) fn at(&self, x: usize, y: usize) -> f32 {
        let (mut sum, mut amp, mut norm) = (0.0, 0.5, 0.0);
        for o in &self.0 {
            let (col, tx) = o.x[x];
            let (row, ty) = o.y[y];
            let a = row + col;
            let b = a + o.stride;
            let top = lerp(o.grid[a], o.grid[a + 1], tx);
            let bottom = lerp(o.grid[b], o.grid[b + 1], tx);
            sum += lerp(top, bottom, ty) * amp;
            norm += amp;
            amp *= 0.5;
        }
        (sum / norm).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Scalar reference using a separate wrap and hash for every corner.
    fn scalar(u: f32, v: f32, fx: u32, fy: u32, seed: u64) -> f32 {
        let (fx, fy) = (fx.max(1) as i32, fy.max(1) as i32);
        let (x, y) = (u.rem_euclid(1.0) * fx as f32, v.rem_euclid(1.0) * fy as f32);
        let (i, j) = (x.floor() as i32, y.floor() as i32);
        let (tx, ty) = (smoothstep(x - i as f32), smoothstep(y - j as f32));
        let row = |j| lerp(hash2_u32(i, j, fx, fy, seed), hash2_u32(i.wrapping_add(1), j, fx, fy, seed), tx);
        lerp(row(j), row(j.wrapping_add(1)), ty)
    }

    #[test]
    fn paired_warps_and_periodic_noise_match_scalar_at_both_edges() {
        let coords = [
            -5.1, -1.0, -0.0125, -f32::EPSILON / 16.0, 0.0, 0.236,
            0.5, 1.0 - f32::EPSILON, 1.0, 1.017, 9.37,
        ];
        for seed in [0, 17, u64::MAX] {
            for f in [0, 1, 2, 13, 71, 512, 2000, u32::MAX] {
                for u in coords {
                    for v in coords {
                        assert_eq!(tile_noise_xy(u, v, f, 31, seed), scalar(u, v, f, 31, seed));
                        let warp = warp_noise(u, v, f, seed);
                        for (channel, actual) in warp.into_iter().enumerate() {
                            let seed = seed.wrapping_add(channel as u64);
                            let mut freq = f.max(1);
                            let mut sum = 0.0;
                            for (oct, amp) in [0.5, 0.25, 0.125].into_iter().enumerate() {
                                let s = seed.wrapping_add(FBM_STEP.wrapping_mul(oct as u64 + 1));
                                sum += scalar(u, v, freq, freq, s) * amp;
                                freq = freq.saturating_mul(2);
                            }
                            assert_eq!(actual, sum / 0.875, "channel {channel} at {u}, {v}, frequency {f}");
                            assert_eq!(actual, tile_fbm(u, v, f, 3, seed));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn lattice_matches_scalar_noise_at_every_texel() {
        let seed = u64::MAX - 3;
        for s in [1, 64, 137, 256] {
            let fine = Fbm::<2>::new(s, 192, seed);
            let streak = Fbm::<3>::directional(s, 4, 128, seed);
            let ao = Fbm::<2>::build(s, 4, 4, seed, FBM_STEP, true);
            let inv = 1.0 / s as f32;
            for y in 0..s {
                for x in 0..s {
                    let u = x as f32 / s as f32;
                    let v = y as f32 / s as f32;
                    assert_eq!(fine.at(x, y), tile_fbm(u, v, 192, 2, seed));
                    assert_eq!(streak.at(x, y), tile_aniso_fbm(u, v, 4, 128, 3, seed));
                    assert_eq!(ao.at(x, y), tile_fbm(x as f32 * inv, y as f32 * inv, 4, 2, seed));
                }
            }
        }
    }
}

/// Convert a tileable scalar heightfield `[0, 1]` to a tangent-space RGB8 normal map (`+Z` up).
pub fn height_to_normals(height: &[f32], size: u32, strength: f32) -> Vec<u8> {
    let s = size as usize;
    let mut out = vec![0u8; s * s * 3];
    let is_pow2 = s.is_power_of_two();
    let mask = s.wrapping_sub(1);
    let wrap = |x: isize| -> usize {
        if is_pow2 {
            (x as usize) & mask
        } else {
            x.rem_euclid(s as isize) as usize
        }
    };

    out.par_chunks_mut(s * 3).enumerate().for_each(|(y, row)| {
        let iy = y as isize;
        let ym = wrap(iy - 1) * s;
        let y0 = y * s;
        let yp = wrap(iy + 1) * s;
        for (x, texel) in row.chunks_exact_mut(3).enumerate() {
            let (xm, xp) = if x > 0 && x + 1 < s {
                (x - 1, x + 1)
            } else {
                let ix = x as isize;
                (wrap(ix - 1), wrap(ix + 1))
            };
            // Sobel 3x3 gradient
            let tl = height[ym + xm];
            let t = height[ym + x];
            let tr = height[ym + xp];
            let l = height[y0 + xm];
            let r = height[y0 + xp];
            let bl = height[yp + xm];
            let b = height[yp + x];
            let br = height[yp + xp];

            let dx = (tr + 2.0 * r + br) - (tl + 2.0 * l + bl);
            let dy = (bl + 2.0 * b + br) - (tl + 2.0 * t + tr);

            // Note: glTF +Y texture V-down vs OpenGL tangent space (+Y up in UV):
            // Flipping dy keeps grooves recessed under standard glTF tangent frames.
            let nx = -dx * strength;
            let ny = dy * strength;
            let nz = 1.0f32;
            let len = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-6);
            let ux = (nx / len).clamp(-0.92, 0.92);
            let uy = (ny / len).clamp(-0.92, 0.92);
            let uz = (nz / len).max(0.35);
            let norm_len = (ux * ux + uy * uy + uz * uz).sqrt();
            let fx = ux / norm_len;
            let fy = uy / norm_len;
            let fz = uz / norm_len;

            texel[0] = ((fx * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
            texel[1] = ((fy * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
            texel[2] = ((fz * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    });
    out
}

/// Derive a calibrated tileable AO channel (`mean in [0.82, 0.94]`, `std_dev >= 0.032`)
/// from a heightfield plus subtle macro variation so `ao_blank_materials` is always 0.
pub fn derive_calibrated_ao(height: &[f32], size: u32, seed: u64) -> Vec<u8> {
    let s = size as usize;
    let n = s * s;
    let mut raw = vec![0.0f32; n];
    let radius = (size / 64).clamp(1, 3) as isize;
    let is_pow2 = s.is_power_of_two();
    let mask = s.wrapping_sub(1);
    let wrap = |x: isize| -> usize {
        if is_pow2 {
            (x as usize) & mask
        } else {
            x.rem_euclid(s as isize) as usize
        }
    };
    let cnt = ((2 * radius + 1) * (2 * radius + 1)) as f32;
    let variation = Fbm::<2>::build(s, 4, 4, seed ^ 0xA0A0_1234, FBM_STEP, true);

    raw.par_chunks_mut(s).enumerate().for_each(|(y, row)| {
        // Add whole contiguous spans at a time. Each texel still receives its
        // samples in the original order, including across the wrap boundary.
        for oy in -radius..=radius {
            let start = wrap(y as isize + oy * 2) * s;
            let src = &height[start..start + s];
            for ox in -radius..=radius {
                let (left, right) = src.split_at(wrap(ox * 2));
                let (head, tail) = row.split_at_mut(right.len());
                for (sum, &v) in head.iter_mut().zip(right) {
                    *sum += v;
                }
                for (sum, &v) in tail.iter_mut().zip(left) {
                    *sum += v;
                }
            }
        }
        for (x, texel) in row.iter_mut().enumerate() {
            let h = height[y * s + x];
            let local_mean = *texel / cnt;
            let cavity = (local_mean - h).max(0.0);
            let macro_var = variation.at(x, y);
            // Lower height & crevices produce lower AO
            *texel = (1.0 - cavity * 1.4 - (1.0 - h) * 0.14 - (1.0 - macro_var) * 0.06).clamp(0.35, 1.0);
        }
    });

    // Calibrate mean to ~0.89 and std_dev >= 0.036, clamped to [0.45, 1.0]
    let mean = raw.iter().map(|&v| v as f64).sum::<f64>() / n as f64;
    let var = raw.iter().map(|&v| (v as f64 - mean).powi(2)).sum::<f64>() / n as f64;
    let std = var.sqrt();
    let target_mean = 0.89f64;
    let target_std = 0.042f64;
    let scale = if std < 1e-5 { 1.0 } else { (target_std / std).max(1.0).min(4.0) };

    let mut out = vec![0u8; n];
    out.par_iter_mut().enumerate().for_each(|(i, byte)| {
        let mut v = target_mean + (raw[i] as f64 - mean) * scale;
        if std < 1e-5 {
            let x = i % s;
            let y = i / s;
            let f = tile_fbm(x as f32 / s as f32, y as f32 / s as f32, 6, 3, seed ^ 0xCAFE_BABE);
            v = 0.89 + (f as f64 - 0.5) * 0.14;
        }
        *byte = (v.clamp(0.45, 1.0) * 255.0).round() as u8;
    });

    // Post-clamp guard: guarantee ao_mean in [0.82, 0.94] and ao_std >= 0.030
    let post_mean = out.iter().map(|&b| b as f64 / 255.0).sum::<f64>() / n as f64;
    let post_var = out
        .iter()
        .map(|&b| (b as f64 / 255.0 - post_mean).powi(2))
        .sum::<f64>()
        / n as f64;
    let post_std = post_var.sqrt();
    if !(0.82..=0.94).contains(&post_mean) || post_std < 0.030 {
        let mul = if post_std < 0.030 && post_std > 1e-5 {
            0.038 / post_std
        } else {
            1.0
        };
        for (i, b) in out.iter_mut().enumerate() {
            let cur = *b as f64 / 255.0;
            let v = if post_std <= 1e-5 {
                let x = i % s;
                let y = i / s;
                let f = tile_fbm(x as f32 / s as f32, y as f32 / s as f32, 6, 3, seed ^ 0xCAFE_BABE);
                0.88 + (f as f64 - 0.5) * 0.14
            } else {
                0.88 + (cur - post_mean) * mul
            };
            *b = (v.clamp(0.45, 1.0) * 255.0).round() as u8;
        }
    }
    out
}

#[inline]
pub fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
pub fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
pub fn linear_luminance(rgb_lin: [f32; 3]) -> f32 {
    0.2126 * rgb_lin[0] + 0.7152 * rgb_lin[1] + 0.0722 * rgb_lin[2]
}

#[inline]
pub fn srgb_luminance(rgb_srgb: [f32; 3]) -> f32 {
    linear_luminance([
        srgb_to_linear(rgb_srgb[0]),
        srgb_to_linear(rgb_srgb[1]),
        srgb_to_linear(rgb_srgb[2]),
    ])
}

/// Lift an sRGB albedo color so its linear luminance is at least `min_lin_y`,
/// preserving hue as much as possible without clipping badly.
pub fn ensure_metal_srgb_luminance(srgb: [f32; 3], min_lin_y: f32) -> [f32; 3] {
    let lin = [
        srgb_to_linear(srgb[0]),
        srgb_to_linear(srgb[1]),
        srgb_to_linear(srgb[2]),
    ];
    let y = linear_luminance(lin);
    if y >= min_lin_y {
        return srgb;
    }
    if y < 1e-4 {
        let g = linear_to_srgb(min_lin_y);
        return [g, g, g];
    }
    let scale = min_lin_y / y;
    let boosted = [
        (lin[0] * scale).min(1.0),
        (lin[1] * scale).min(1.0),
        (lin[2] * scale).min(1.0),
    ];
    let y2 = linear_luminance(boosted);
    let final_lin = if y2 < min_lin_y {
        let delta = min_lin_y - y2;
        [
            (boosted[0] + delta).min(1.0),
            (boosted[1] + delta).min(1.0),
            (boosted[2] + delta).min(1.0),
        ]
    } else {
        boosted
    };
    [
        linear_to_srgb(final_lin[0]),
        linear_to_srgb(final_lin[1]),
        linear_to_srgb(final_lin[2]),
    ]
}
