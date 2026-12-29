//! From light to a finished picture: glow of the lens, darker corners, and a film curve that lets bright colors fade to white.

use glam::{Mat3, Vec3};
use rayon::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone { /** AgX with some more contrast and color */ Film, /** AgX as it is */ Agx, /** no curve: brighter than white is cut */ Plain }

#[derive(Clone, Copy, Debug)]
pub struct Look { pub tone: Tone, /** part of the light the lens spreads */ pub bloom: f32, /** darkening toward the corners, 1 as a simple lens */ pub vignette: f32, pub grain: f32, /** half the picture's width at distance 1 */ pub half: f32, pub seed: u32 }

fn half(h: u16) -> f32 {
    let (s, e, m) = ((h >> 15) as u32, (h >> 10 & 31) as u32, (h & 1023) as u32);
    if e == 0 { return m as f32 / 16_777_216.0 * if s == 1 { -1.0 } else { 1.0 }; }
    f32::from_bits(s << 31 | if e == 31 { 0x7f80_0000 } else { (e + 112) << 23 } | m << 13)
}

pub fn from_halves(b: &[u8]) -> Vec<Vec3> {
    b.par_chunks_exact(8).with_min_len(4096).map(|p| { let v = |i: usize| half(u16::from_le_bytes([p[i], p[i + 1]])); Vec3::new(v(0), v(2), v(4)).max(Vec3::ZERO) }).collect()
}

/// Half the size, each point the middle of four.
fn smaller(w: usize, h: usize, px: &[Vec3]) -> (usize, usize, Vec<Vec3>) {
    let (sw, sh) = (w.div_ceil(2), h.div_ceil(2));
    let out = (0..sw * sh).into_par_iter().with_min_len(4096).map(|i| {
        let (x, y) = (i % sw * 2, i / sw * 2);
        let (x1, y1) = ((x + 1).min(w - 1), (y + 1).min(h - 1));
        (px[y * w + x] + px[y * w + x1] + px[y1 * w + x] + px[y1 * w + x1]) * 0.25
    }).collect();
    (sw, sh, out)
}

#[cfg(test)]
fn smooth(w: usize, h: usize, px: &[Vec3], x: f32, y: f32) -> Vec3 {
    let (x, y) = (x.clamp(0.0, w as f32 - 1.0), y.clamp(0.0, h as f32 - 1.0));
    let (i, j) = (x as usize, y as usize);
    let (i1, j1) = ((i + 1).min(w - 1), (j + 1).min(h - 1));
    px[j * w + i].lerp(px[j * w + i1], x.fract()).lerp(px[j1 * w + i].lerp(px[j1 * w + i1], x.fract()), y.fract())
}

// Sample coordinates on an axis depend only on the destination column or
// row, not on the pixels. Store row offsets for Y and column indices for X.
#[derive(Clone, Copy)]
struct Sample {
    lo: usize,
    hi: usize,
    frac: f32,
}

fn sample(at: f32, limit: usize, stride: usize) -> Sample {
    let at = at.clamp(0.0, limit as f32 - 1.0);
    let lo = at as usize;
    let hi = (lo + 1).min(limit - 1);
    Sample { lo: lo * stride, hi: hi * stride, frac: at.fract() }
}

fn center_samples(n: usize, limit: usize, stride: usize) -> Vec<Sample> {
    (0..n).map(|i| sample(i as f32 * 0.5 - 0.25, limit, stride)).collect()
}

fn spread_samples(n: usize, limit: usize, stride: usize) -> Vec<[Sample; 2]> {
    (0..n).map(|i| {
        let at = i as f32 * 0.5 - 0.25;
        [sample(at - 0.5, limit, stride), sample(at + 0.5, limit, stride)]
    }).collect()
}

// Keep the scalar sampling order: horizontal lerp for each row, then vertical
// lerp. Do not combine the weights or change the sums of the four taps.
#[inline]
fn sampled(px: &[Vec3], x: Sample, y: Sample) -> Vec3 {
    px[y.lo + x.lo].lerp(px[y.lo + x.hi], x.frac).lerp(px[y.hi + x.lo].lerp(px[y.hi + x.hi], x.frac), y.frac)
}

/// Bright places spread a little of their light, near ones most.
fn bloom(w: usize, h: usize, px: &mut [Vec3], part: f32) {
    let mut levels = vec![smaller(w, h, px)];
    while levels.len() < 7 && levels.last().unwrap().0.min(levels.last().unwrap().1) > 8 { let l = levels.last().unwrap(); levels.push(smaller(l.0, l.1, &l.2)); }
    let n = levels.len();
    for k in (0..n - 1).rev() {
        let (a, b) = levels.split_at_mut(k + 1);
        let ((w, h, to), (sw, sh, from)) = (&mut a[k], &b[0]);
        let w = *w;
        let xs = spread_samples(w, *sw, 1);
        let ys = spread_samples(*h, *sh, *sw);
        to.par_iter_mut().with_min_len(4096).enumerate().for_each(|(i, p)| {
            let ([x0, x1], [y0, y1]) = (xs[i % w], ys[i / w]);
            let far = (sampled(from, x0, y0) + sampled(from, x1, y0) + sampled(from, x0, y1) + sampled(from, x1, y1)) * 0.25;
            *p = p.lerp(far, 0.62);
        });
    }
    let (sw, sh, from) = &levels[0];
    let xs = center_samples(w, *sw, 1);
    // Like the original pixel loop, include every supplied pixel, even any
    // trailing row beyond h; such Y coordinates clamp to the last source row.
    let ys = center_samples(px.len().div_ceil(w), *sh, *sw);
    px.par_iter_mut().with_min_len(4096).enumerate().for_each(|(i, p)| {
        *p = p.lerp(sampled(from, xs[i % w], ys[i / w]), part);
    });
}

fn encode(v: f32) -> f32 { let v = v.clamp(0.0, 1.0); if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 } }

/// AgX by Troy Sobotka, in the short form by Benjamin Wrensch that three.js and Filament use.
fn agx(c: Vec3, film: bool) -> Vec3 {
    let to_2020 = Mat3::from_cols_array(&[0.6274, 0.0691, 0.0164, 0.3293, 0.9195, 0.0880, 0.0433, 0.0113, 0.8956]);
    let from_2020 = Mat3::from_cols_array(&[1.6605, -0.1246, -0.0182, -0.5876, 1.1329, -0.1006, -0.0728, -0.0083, 1.1187]);
    let inset = Mat3::from_cols_array(&[0.856_627_15, 0.137_318_97, 0.111_898_21, 0.095_121_24, 0.761_242, 0.076_799_42, 0.048_251_606, 0.101_439_04, 0.811_302_4]);
    let outset = Mat3::from_cols_array(&[1.127_100_6, -0.141_329_76, -0.141_329_76, -0.110_606_64, 1.157_823_7, -0.110_606_64, -0.016_493_939, -0.016_493_939, 1.251_936_4]);
    let v = inset * (to_2020 * c);
    let x = ((v.max(Vec3::splat(1e-10)).map(f32::log2) + 12.473_93) / (4.026_069 + 12.473_93)).clamp(Vec3::ZERO, Vec3::ONE);
    let (x2, x4) = (x * x, x * x * x * x);
    let mut y = x4 * x2 * 15.5 - x4 * x * 40.14 + x4 * 31.96 - x2 * x * 6.868 + x2 * 0.4298 + x * 0.1191 - Vec3::splat(0.002_32);
    if film {
        // As a print: deeper shadows, a little more color. Middle gray stays.
        y = y.max(Vec3::ZERO).map(|v| v.powf(1.18) * 1.115);
        let l = crate::sky::lum(y);
        y = Vec3::splat(l) + (y - l) * 1.16;
    }
    let lin = (outset * y).max(Vec3::ZERO).map(|v| v.powf(2.2));
    from_2020 * lin
}

pub fn develop(w: usize, h: usize, px: &mut [Vec3], look: &Look) -> Vec<u8> {
    if look.bloom > 0.0 && w.min(h) > 32 { bloom(w, h, px, look.bloom); }
    let mut out = vec![0u8; w * h * 3];
    out.par_chunks_exact_mut(w * 3).zip(px.par_chunks_exact(w)).enumerate().for_each(|(y, (row, px))| {
        for (x, (to, c)) in row.chunks_exact_mut(3).zip(px).enumerate() {
            let (u, v) = (((x as f32 + 0.5) / w as f32 * 2.0 - 1.0) * look.half, ((y as f32 + 0.5) / h as f32 * 2.0 - 1.0) * look.half * h as f32 / w as f32);
            // The fourth power of the angle's cosine, as light falls off in a lens.
            let c = *c * (1.0 + (u * u + v * v)).powi(2).recip().powf(look.vignette);
            let c = match look.tone { Tone::Film => agx(c, true), Tone::Agx => agx(c, false), Tone::Plain => c };
            let mut s = c.map(encode);
            if look.grain > 0.0 {
                let l = crate::sky::lum(s);
                s += (noise(x, y, look.seed) + noise(x, y, look.seed + 9)) * 0.03 * look.grain * (0.35 + 2.6 * l * (1.0 - l));
            }
            // Half a step of noise hides the steps of 8-bit color.
            let d = noise(x, y, 77) * 0.5;
            for (k, t) in to.iter_mut().enumerate() { *t = (s[k] * 255.0 + 0.5 + d).clamp(0.0, 255.0) as u8; }
        }
    });
    out
}

/// Even noise from -1 to 1.
fn noise(x: usize, y: usize, seed: u32) -> f32 {
    let mut v = (x as u32).wrapping_mul(0x9e37_79b9) ^ (y as u32).wrapping_mul(0x85eb_ca6b) ^ seed.wrapping_mul(0xc2b2_ae35);
    v ^= v >> 16; v = v.wrapping_mul(0x21f0_aaad); v ^= v >> 15; v = v.wrapping_mul(0xd35a_2d97); v ^= v >> 15;
    v as f32 / u32::MAX as f32 * 2.0 - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats_read_back() { for (h, v) in [(0x3800u16, 0.5), (0x3c00, 1.0), (0x7bff, 65504.0), (0x0001, 5.960_464_5e-8), (0xc000, -2.0)] { assert_eq!(half(h), v); } }

    #[test]
    fn the_curve_keeps_gray_gray_and_rises() {
        for film in [false, true] {
            let mut last = -1.0;
            for i in 0..40 {
                let c = agx(Vec3::splat(0.001 * 1.4f32.powi(i)), film);
                assert!((c.max_element() - c.min_element()) < 0.01, "{c}");
                assert!(c.y >= last - 1e-4);
                last = c.y;
            }
            let mid = encode(agx(Vec3::splat(0.18), film).y);
            assert!((0.4..0.52).contains(&mid), "{mid}");
        }
    }

    // Unmodified scalar bloom from before the lookup tables.
    fn bloom_scalar(w: usize, h: usize, px: &mut [Vec3], part: f32) {
        let mut levels = vec![smaller(w, h, px)];
        while levels.len() < 7 && levels.last().unwrap().0.min(levels.last().unwrap().1) > 8 { let l = levels.last().unwrap(); levels.push(smaller(l.0, l.1, &l.2)); }
        let n = levels.len();
        for k in (0..n - 1).rev() {
            let (a, b) = levels.split_at_mut(k + 1);
            let ((w, _, to), (sw, sh, from)) = (&mut a[k], &b[0]);
            let w = *w;
            to.par_iter_mut().with_min_len(4096).enumerate().for_each(|(i, p)| {
                let (x, y) = ((i % w) as f32 * 0.5 - 0.25, (i / w) as f32 * 0.5 - 0.25);
                let far = (smooth(*sw, *sh, from, x - 0.5, y - 0.5) + smooth(*sw, *sh, from, x + 0.5, y - 0.5) + smooth(*sw, *sh, from, x - 0.5, y + 0.5) + smooth(*sw, *sh, from, x + 0.5, y + 0.5)) * 0.25;
                *p = p.lerp(far, 0.62);
            });
        }
        let (sw, sh, from) = &levels[0];
        px.par_iter_mut().with_min_len(4096).enumerate().for_each(|(i, p)| {
            let (x, y) = ((i % w) as f32 * 0.5 - 0.25, (i / w) as f32 * 0.5 - 0.25);
            *p = p.lerp(smooth(*sw, *sh, from, x, y), part);
        });
    }

    fn varied_pixels(n: usize) -> Vec<Vec3> {
        let v = [0.0, -0.0, f32::from_bits(1), 0.001, 0.25, 1.0, 12.0, 1000.0, 65504.0];
        (0..n).map(|i| Vec3::new(v[i % v.len()], v[(i / 3 + 2) % v.len()], v[(i / 7 + 4) % v.len()])).collect()
    }

    fn bits(v: Vec3) -> [u32; 3] { v.to_array().map(f32::to_bits) }

    #[test]
    fn bloom_tables_match_scalar_bits() {
        // The original clamp handles left/right/top/bottom, 1-pixel axes and
        // half-size source levels from both odd and even destination sizes.
        for (sw, sh) in [(1, 1), (2, 3), (5, 4), (17, 9)] {
            let from = varied_pixels(sw * sh);
            for (w, h) in [(2 * sw - 1, 2 * sh - 1), (2 * sw, 2 * sh)] {
                let cx = center_samples(w, sw, 1);
                let cy = center_samples(h, sh, sw);
                let sx = spread_samples(w, sw, 1);
                let sy = spread_samples(h, sh, sw);
                for j in 0..h {
                    for i in 0..w {
                        let (x, y) = (i as f32 * 0.5 - 0.25, j as f32 * 0.5 - 0.25);
                        assert_eq!(bits(sampled(&from, cx[i], cy[j])), bits(smooth(sw, sh, &from, x, y)),
                            "center {sw}x{sh} -> {w}x{h} at {i},{j}");
                        for (a, dx) in [-0.5, 0.5].into_iter().enumerate() {
                            for (b, dy) in [-0.5, 0.5].into_iter().enumerate() {
                                assert_eq!(bits(sampled(&from, sx[i][a], sy[j][b])), bits(smooth(sw, sh, &from, x + dx, y + dy)),
                                    "spread {sw}x{sh} -> {w}x{h} at {i},{j} tap {a},{b}");
                            }
                        }
                    }
                }
            }
        }

        // Compare every component bit after the entire multi-level bloom,
        // including odd dimensions, level cutoffs, and trailing pixels.
        for (w, h, extra) in [(1, 1, 0), (1, 9, 0), (3, 5, 0), (17, 18, 0),
                               (32, 33, 0), (33, 32, 0), (35, 33, 71),
                               (64, 63, 0), (129, 257, 0), (128, 128, 0)] {
            for part in [0.05, 0.1, 1.0] {
                let mut expected = varied_pixels(w * h + extra);
                let mut actual = expected.clone();
                bloom_scalar(w, h, &mut expected, part);
                bloom(w, h, &mut actual, part);
                for (i, (&a, &b)) in actual.iter().zip(&expected).enumerate() {
                    assert_eq!(bits(a), bits(b), "{w}x{h} + {extra}, part={part}, pixel {i}");
                }
            }
        }
    }

    #[test]
    fn the_lens_glow_adds_no_light() {
        let (w, h) = (128, 128);
        let mut px = vec![Vec3::ZERO; w * h];
        px[64 * w + 64] = Vec3::splat(1000.0);
        bloom(w, h, &mut px, 0.1);
        let sum: f32 = px.iter().map(|p| p.x).sum();
        assert!((sum - 1000.0).abs() < 60.0, "{sum}");
        assert!(px[64 * w + 64].x > 850.0 && px[60 * w + 60].x > 0.0);
    }
}
