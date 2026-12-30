//! Grain down to one texel: gradient noise (Perlin 1985, 2002), written from the published math.
//! Every octave is turned another way, so the grid under it never shows as straight steps.
use super::V;
use crate::noise::splitmix64;

pub(super) struct Grain {
    /// Around zero, with a spread of one.
    pub v: f32,
    /// The same pattern with its fine end strongest, spread of one too: the tooth of whole paint,
    /// where the coarse sizes would read as blotches.
    pub tooth: f32,
    /// How fast `v` climbs along each axis, per metre.
    #[cfg_attr(not(test), allow(dead_code))]
    pub slope: V,
    /// The slope of the same pattern as a relief: every size tilts the surface about as much, where
    /// `slope` is ruled by the finest.
    pub relief: V,
}

/// The spread of one octave with directions of length one.
const SPREAD: f32 = 0.19;

fn direction(h: u64) -> V {
    // the twelve edges of a cube, four of them twice
    const D: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let (a, b) = (if h & 1 == 0 { D } else { -D }, if h & 2 == 0 { D } else { -D });
    match (h >> 2) % 3 {
        0 => [a, b, 0.0],
        1 => [a, 0.0, b],
        _ => [0.0, a, b],
    }
}

/// One octave: the value at `p`, in cells, and its slope.
fn octave(p: V, seed: u64) -> (f32, V) {
    let cell = p.map(f32::floor);
    let f = [p[0] - cell[0], p[1] - cell[1], p[2] - cell[2]];
    let ease = f.map(|t| t * t * t * (t * (t * 6.0 - 15.0) + 10.0));
    let rate = f.map(|t| 30.0 * t * t * (t * (t - 2.0) + 1.0));
    let (mut v, mut d) = (0.0, [0.0; 3]);
    for i in 0..8usize {
        let up = [i & 1, i >> 1 & 1, i >> 2];
        let mut h = seed;
        for k in 0..3 {
            h ^= (cell[k] as i64 + up[k] as i64) as u64 ^ (k as u64) << 60;
            h = splitmix64(h);
        }
        let g = direction(h >> 24);
        let to = [f[0] - up[0] as f32, f[1] - up[1] as f32, f[2] - up[2] as f32];
        let along = g[0] * to[0] + g[1] * to[1] + g[2] * to[2];
        let w = [0, 1, 2].map(|k| if up[k] == 1 { ease[k] } else { 1.0 - ease[k] });
        let r = [0, 1, 2].map(|k| if up[k] == 1 { rate[k] } else { -rate[k] });
        let all = w[0] * w[1] * w[2];
        v += all * along;
        d[0] += all * g[0] + r[0] * w[1] * w[2] * along;
        d[1] += all * g[1] + w[0] * r[1] * w[2] * along;
        d[2] += all * g[2] + w[0] * w[1] * r[2] * along;
    }
    (v, d)
}

/// Grain from `m` metres down to texels of `px`, each size half the one before and `gain` as strong.
pub(super) fn grain(p: V, m: f32, gain: f32, px: f32, seed: u64) -> Grain {
    let (mut v, mut slope, mut relief) = (0.0, [0.0; 3], [0.0; 3]);
    let (mut tooth, mut most) = (0.0f32, 0.0f32);
    let (mut size, mut amp, mut high, mut all, mut turn) = (m, 1.0f32, 1.0f32, 0.0f32, 0.65f32);
    for o in 0..7u64 {
        // what is finer than two texels would only flicker
        let fits = ((size / px.max(1e-6) - 1.0) / 1.0).clamp(0.0, 1.0);
        if fits <= 0.0 && o > 0 {
            break;
        }
        let (s, c) = turn.sin_cos();
        // about y, then about the new x
        let q = [p[0] * c - p[2] * s, p[1], p[0] * s + p[2] * c];
        let q = [q[0], q[1] * c - q[2] * s, q[1] * s + q[2] * c];
        let (n, d) = octave(q.map(|x| x / size + o as f32 * 17.3), seed.wrapping_add(o * 101));
        let d = [d[0], d[1] * c + d[2] * s, d[2] * c - d[1] * s];
        let d = [d[0] * c + d[2] * s, d[1], d[2] * c - d[0] * s];
        let w = amp * fits.max(if o == 0 { 1.0 } else { 0.0 });
        let low = high * fits.max(if o == 0 { 1.0 } else { 0.0 });
        v += n * w;
        let t = [0.25, 0.6, 1.0][(o as usize).min(2)] * fits;
        tooth += n * t;
        most += t * t;
        for k in 0..3 {
            slope[k] += d[k] / size * w;
            relief[k] += d[k] / size * low;
        }
        all += w * w;
        (size, amp, high, turn) = (size * 0.5, amp * gain, high * 0.5, turn + 1.1);
    }
    let k = 1.0 / (SPREAD * all.sqrt());
    Grain { v: v * k, tooth: tooth / (SPREAD * most.max(0.06).sqrt()), slope: slope.map(|x| x * k), relief: relief.map(|x| x * k) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spread_is_one_and_the_slope_is_the_slope() {
        let (mut sum, mut two, mut n) = (0.0f64, 0.0f64, 0.0f64);
        for i in 0..40_000u32 {
            let p = [(i % 200) as f32 * 0.00113, (i / 200) as f32 * 0.00171, i as f32 * 0.000007];
            let g = grain(p, 0.0022, 0.7, 0.0002, 5);
            sum += g.v as f64;
            two += (g.v * g.v) as f64;
            n += 1.0;
            if i % 400 == 7 {
                let step = 2e-5;
                for k in 0..3 {
                    let (mut a, mut b) = (p, p);
                    a[k] -= step;
                    b[k] += step;
                    let there = (grain(b, 0.0022, 0.7, 0.0002, 5).v - grain(a, 0.0022, 0.7, 0.0002, 5).v) / (2.0 * step);
                    assert!((there - g.slope[k]).abs() < 250.0 + 0.1 * there.abs(), "axis {k}: {there} {}", g.slope[k]);
                }
            }
        }
        let (mean, spread) = (sum / n, (two / n).sqrt());
        assert!(mean.abs() < 0.05 && (spread - 1.0).abs() < 0.12, "mean {mean} spread {spread}");
    }

    /// Two texels side by side differ as far as the texture can show it, and no finer is asked for.
    #[test]
    fn grain_reaches_one_texel_and_stops_there() {
        let rough = |px: f32, step: f32| {
            let row: Vec<f32> = (0..4000).map(|i| grain([i as f32 * step, 0.013, 0.021], 0.0022, 0.7, px, 5).v).collect();
            row.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f32>() / 3999.0
        };
        let (fine, coarse) = (rough(0.0002, 0.0002), rough(0.0008, 0.0002));
        assert!(fine > 0.35 && fine > 1.6 * coarse, "fine {fine} coarse {coarse}");
    }
}
