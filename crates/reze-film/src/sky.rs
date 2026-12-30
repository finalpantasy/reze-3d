//! What lights the scene: a computed clear sky with its sun, a photo studio, or a light picture (.hdr, .exr).

use std::f32::consts::{PI, TAU};
use std::path::{Path, PathBuf};

use glam::Vec3;
use rayon::prelude::*;

use crate::Res;

#[derive(Clone, Debug, PartialEq)]
pub enum From { Sky, Studio, File(PathBuf) }

#[derive(Clone, Copy, Debug)]
pub struct Sun { pub dir: Vec3, /** half the disk's angle */ pub half: f32, /** on a surface facing it */ pub light: Vec3 }

pub struct Sky {
    pub w: usize,
    pub h: usize,
    pub px: Vec<Vec3>,
    pub sun: Option<Sun>,
    /// Light the upper half puts on level ground.
    pub up: Vec3,
    pub notes: Vec<String>,
}

pub fn lum(c: Vec3) -> f32 { c.dot(Vec3::new(0.2126, 0.7152, 0.0722)) }

/// Degrees around from the front (+Z) and up.
pub fn direction(az: f32, el: f32) -> Vec3 {
    let (a, e) = (az.to_radians(), el.to_radians());
    Vec3::new(a.sin() * e.cos(), e.sin(), a.cos() * e.cos())
}

fn at(x: f32, y: f32, w: usize, h: usize) -> Vec3 {
    let (th, ph) = (y / h as f32 * PI, (x / w as f32 - 0.5) * TAU);
    Vec3::new(th.sin() * ph.cos(), th.cos(), th.sin() * ph.sin())
}

fn paint(w: usize, h: usize, f: impl Fn(Vec3) -> Vec3 + Sync) -> Vec<Vec3> {
    (0..w * h).into_par_iter().with_min_len(1024).map(|i| f(at((i % w) as f32 + 0.5, (i / w) as f32 + 0.5, w, h))).collect()
}

// The air: Rayleigh and Mie scattering and ozone, with light scattered more than once taken from a small table (the method
// of Hillaire 2020, "A Scalable and Production Ready Sky and Atmosphere Rendering Technique"). Kilometers.
const EARTH: f32 = 6360.0;
const TOP: f32 = 6460.0;
const RAYLEIGH: Vec3 = Vec3::new(5.802e-3, 13.558e-3, 33.1e-3);
const OZONE: Vec3 = Vec3::new(0.650e-3, 1.881e-3, 0.085e-3);
const SUNLIGHT: Vec3 = Vec3::new(1.474, 1.8504, 1.91198);

struct Air { haze: f32, many: Vec<Vec3> }
const MANY: usize = 24;

fn exit(r: f32, mu: f32, sphere: f32) -> f32 { let d = r * r * (mu * mu - 1.0) + sphere * sphere; if d < 0.0 { -1.0 } else { -r * mu + d.sqrt() } }
fn blocked(r: f32, mu: f32) -> bool { mu < 0.0 && r * r * (mu * mu - 1.0) + EARTH * EARTH >= 0.0 }

impl Air {
    /// Scattering by air, scattering by haze, and all that is lost, at a height.
    fn thick(&self, h: f32) -> (Vec3, f32, Vec3) {
        let (r, m) = (RAYLEIGH * (-h / 8.0).exp(), self.haze * (-h / 1.2).exp());
        (r, 3.996e-3 * m, r + Vec3::splat(8.396e-3 * m) + OZONE * (1.0 - (h - 25.0).abs() / 15.0).max(0.0))
    }
    fn reach(&self, r: f32, mu: f32) -> Vec3 {
        if blocked(r, mu) { return Vec3::ZERO; }
        let (n, far) = (24, exit(r, mu, TOP));
        let sum: Vec3 = (0..n).map(|i| {
            // Finer steps near the start, where the air is thickest.
            let (a, b) = ((i as f32 / n as f32).powi(2), ((i + 1) as f32 / n as f32).powi(2));
            let t = far * (a + b) * 0.5;
            self.thick((r * r + t * t + 2.0 * r * t * mu).sqrt() - EARTH).2 * (far * (b - a))
        }).sum();
        (-sum).exp()
    }
    fn many_at(&self, h: f32, mu: f32) -> Vec3 {
        if self.many.is_empty() { return Vec3::ZERO; }
        let (x, y) = (((mu * 0.5 + 0.5) * MANY as f32 - 0.5).clamp(0.0, MANY as f32 - 1.001), ((h / (TOP - EARTH)).clamp(0.0, 1.0).sqrt() * MANY as f32 - 0.5).clamp(0.0, MANY as f32 - 1.001));
        let (i, j) = (x as usize, y as usize);
        let g = |i: usize, j: usize| self.many[j * MANY + i];
        g(i, j).lerp(g(i + 1, j), x.fract()).lerp(g(i, j + 1).lerp(g(i + 1, j + 1), x.fract()), y.fract())
    }
    /// Light along a ray from height `r` in direction `d`: from the sun, and the share of an all-over glow of 1.
    fn along(&self, r: f32, d: Vec3, sun: Vec3, steps: usize, even: bool) -> (Vec3, Vec3) {
        let ground = blocked(r, d.y);
        let far = if ground { let q = r * r * (d.y * d.y - 1.0) + EARTH * EARTH; -r * d.y - q.max(0.0).sqrt() } else { exit(r, d.y, TOP) };
        let c = d.dot(sun);
        let rayleigh = 3.0 / (16.0 * PI) * (1.0 + c * c);
        let g = 0.8f32;
        let mie = 3.0 / (8.0 * PI) * (1.0 - g * g) * (1.0 + c * c) / ((2.0 + g * g) * (1.0 + g * g - 2.0 * g * c).powf(1.5));
        let (mut light, mut glow, mut pass) = (Vec3::ZERO, Vec3::ZERO, Vec3::ONE);
        for i in 0..steps {
            let (a, b) = ((i as f32 / steps as f32).powi(2), ((i + 1) as f32 / steps as f32).powi(2));
            let (t, dt) = (far * (a + b) * 0.5, far * (b - a));
            let p = Vec3::new(0.0, r, 0.0) + d * t;
            let (pr, h) = (p.length(), p.length() - EARTH);
            let (ray, haze, lost) = self.thick(h.max(0.0));
            let step = (-lost * dt).exp();
            let whole = (Vec3::ONE - step) / lost.max(Vec3::splat(1e-9));
            let mu = p.dot(sun) / pr;
            let from = self.reach(pr, mu);
            let phase = if even { (ray + haze) / (4.0 * PI) } else { ray * rayleigh + haze * mie };
            light += pass * whole * (from * phase + (ray + haze) * self.many_at(h, mu));
            glow += pass * whole * (ray + haze);
            pass *= step;
        }
        if ground && even {
            let p = (Vec3::new(0.0, r, 0.0) + d * far).normalize();
            light += pass * self.reach(EARTH + 0.01, p.dot(sun)) * p.dot(sun).max(0.0) * 0.3 / PI;
        }
        (light, glow)
    }
    fn new(haze: f32) -> Air {
        let mut air = Air { haze, many: Vec::new() };
        air.many = (0..MANY * MANY).into_par_iter().map(|k| {
            let mu = ((k % MANY) as f32 + 0.5) / MANY as f32 * 2.0 - 1.0;
            let r = EARTH + 0.01 + (((k / MANY) as f32 + 0.5) / MANY as f32).powi(2) * (TOP - EARTH - 0.02);
            let sun = Vec3::new((1.0 - mu * mu).max(0.0).sqrt(), mu, 0.0);
            let (mut l, mut f) = (Vec3::ZERO, Vec3::ZERO);
            let n = 48;
            for i in 0..n {
                let (z, ph) = (1.0 - (2 * i + 1) as f32 / n as f32, i as f32 * 2.399_963);
                let s = (1.0 - z * z).sqrt();
                let (a, b) = air.along(r, Vec3::new(s * ph.cos(), z, s * ph.sin()), sun, 12, true);
                l += a / n as f32;
                f += b / n as f32;
            }
            l / (Vec3::ONE - f).max(Vec3::splat(0.05))
        }).collect();
        air
    }
}

/// `sun`: degrees around and up. `haze`: 1 is a clear day, 4 a milky one.
fn speck(x: i32, y: i32, z: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841) ^ (z as u32).wrapping_mul(0xcb1a_b31f);
    h = (h ^ h >> 15).wrapping_mul(0x2c1b_3c6d); h = (h ^ h >> 12).wrapping_mul(0x297a_2d39);
    (h ^ h >> 15) as f32 / u32::MAX as f32
}
/// Smooth noise in space, 0 to 1.
fn puff(p: Vec3) -> f32 {
    #[cfg(test)] tests::PUFFS.with(|n| n.set(n.get() + 1));
    let i = p.floor(); let f = p - i; let f = f * f * (Vec3::splat(3.0) - 2.0 * f);
    let (x, y, z) = (i.x as i32, i.y as i32, i.z as i32);
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let row = |y, z| mix(speck(x, y, z), speck(x + 1, y, z), f.x);
    let z0 = if f.y == 0.0 { row(y, z) } else { mix(row(y, z), row(y + 1, z), f.y) };
    if f.z == 0.0 { return z0; }
    let z1 = if f.y == 0.0 { row(y, z + 1) } else { mix(row(y, z + 1), row(y + 1, z + 1), f.y) };
    mix(z0, z1, f.z)
}
fn puffs(p: Vec3, layers: i32) -> f32 {
    let (mut q, mut k, mut sum, mut all) = (p, 0.5, 0.0, 0.0);
    for _ in 0..layers { sum += puff(q) * k; all += k; q = q * 2.03 + Vec3::splat(11.7); k *= 0.5; }
    sum / all
}
/// `puffs(p, layers)`, or nothing as soon as it is sure to stay under `need`: the layers left can add no more than their weight.
/// The margin is far above what rounding can move, so a value that counts is never lost.
fn puffs_above(p: Vec3, layers: i32, need: f32) -> Option<f32> {
    let total = 1.0 - 0.5f32.powi(layers);
    let (mut q, mut k, mut sum, mut all) = (p, 0.5, 0.0, 0.0);
    for _ in 0..layers {
        sum += puff(q) * k; all += k; q = q * 2.03 + Vec3::splat(11.7); k *= 0.5;
        if sum + (total - all) < need * total - 1e-5 { return None; }
    }
    Some(sum / all)
}
/// Fair-weather clouds between 1.3 and 2.7 km up (all in km). `much`: 0 none, 1 closed.
fn cloud(p: Vec3, much: f32, layers: i32) -> f32 {
    let up = (p.y - 1.3) / 1.4;
    if !(0.0..=1.0).contains(&up) { return 0.0; }
    // Flat below, round above.
    let shape = (up * 9.0).min(1.0) * (1.0 - up).powf(0.7);
    // What the fine part has to reach before there is any cloud. Only for leaving early; the value itself is worked out as ever.
    let broad = puffs(Vec3::new(p.x, 0.0, p.z) * 0.36, 2) * 0.45;
    let need = (0.71 - 0.42 * much + (1.0 - shape) * 0.16 - broad) / 0.55;
    if need > 1.0 + 1e-5 { return 0.0; }
    let Some(fine) = puffs_above(p * 1.25, layers, need) else { return 0.0 };
    let wide = broad + fine * 0.55;
    ((wide - (0.71 - 0.42 * much) - (1.0 - shape) * 0.16) * 6.0).clamp(0.0, 1.0)
}
/// The clouds along a ray, eight points at a time. The same steps in the same order as `cloud` and `puff` above, so the same bits.
#[cfg(target_arch = "x86_64")]
mod wide {
    use std::arch::x86_64::*;
    use super::*;

    #[inline] #[target_feature(enable = "avx2")]
    fn all(v: f32) -> __m256 { _mm256_set1_ps(v) }
    #[inline] #[target_feature(enable = "avx2")]
    fn mix(a: __m256, b: __m256, t: __m256) -> __m256 { _mm256_add_ps(a, _mm256_mul_ps(_mm256_sub_ps(b, a), t)) }
    #[inline] #[target_feature(enable = "avx2")]
    fn list(v: __m256) -> [f32; 8] { unsafe { std::mem::transmute(v) } }
    #[inline] #[target_feature(enable = "avx2")]
    fn load(v: &[f32; 8]) -> __m256 { unsafe { _mm256_loadu_ps(v.as_ptr()) } }

    /// `speck`, 2^32 times as large. Both halves of the number are exact floats, so their sum is rounded once, as the plain conversion is.
    #[inline] #[target_feature(enable = "avx2")]
    fn speck(h: __m256i) -> __m256 {
        let h = _mm256_mullo_epi32(_mm256_xor_si256(h, _mm256_srli_epi32::<15>(h)), _mm256_set1_epi32(0x2c1b_3c6d));
        let h = _mm256_mullo_epi32(_mm256_xor_si256(h, _mm256_srli_epi32::<12>(h)), _mm256_set1_epi32(0x297a_2d39));
        let h = _mm256_xor_si256(h, _mm256_srli_epi32::<15>(h));
        let high = _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_srli_epi32::<16>(h)), all(65536.0));
        _mm256_add_ps(high, _mm256_cvtepi32_ps(_mm256_and_si256(h, _mm256_set1_epi32(0xffff))))
    }

    /// `puff` of eight points. `level`: their y is 0, where the upper corners have no part.
    #[inline] #[target_feature(enable = "avx2")]
    fn puff(p: [__m256; 3], level: bool) -> __m256 {
        #[cfg(test)] super::tests::PUFFS.with(|n| n.set(n.get() + 1));
        const BY: [i32; 3] = [0x8da6_b343u32 as i32, 0xd816_3841u32 as i32, 0xcb1a_b31fu32 as i32];
        let (mut f, mut h) = ([all(0.0); 3], [[_mm256_setzero_si256(); 2]; 3]);
        for k in 0..3 {
            let i = _mm256_floor_ps(p[k]);
            let t = _mm256_sub_ps(p[k], i);
            f[k] = _mm256_mul_ps(_mm256_mul_ps(t, t), _mm256_sub_ps(all(3.0), _mm256_mul_ps(all(2.0), t)));
            let low = _mm256_mullo_epi32(_mm256_cvttps_epi32(i), _mm256_set1_epi32(BY[k]));
            h[k] = [low, _mm256_add_epi32(low, _mm256_set1_epi32(BY[k]))];
        }
        let mut side = [all(0.0); 2];
        for z in 0..2 {
            let mut row = [all(0.0); 2];
            for y in 0..if level { 1 } else { 2 } {
                let yz = _mm256_xor_si256(h[1][y], h[2][z]);
                row[y] = mix(speck(_mm256_xor_si256(h[0][0], yz)), speck(_mm256_xor_si256(h[0][1], yz)), f[0]);
            }
            side[z] = if level { row[0] } else { mix(row[0], row[1], f[1]) };
        }
        // A power of two: moves no bit of the number.
        _mm256_mul_ps(mix(side[0], side[1], f[2]), all(1.0 / u32::MAX as f32))
    }

    #[inline] #[target_feature(enable = "avx2")]
    fn next(q: [__m256; 3]) -> [__m256; 3] {
        let f = |v: __m256| -> __m256 { _mm256_add_ps(_mm256_mul_ps(v, all(2.03)), all(11.7)) };
        [f(q[0]), f(q[1]), f(q[2])]
    }

    /// `cloud` at the eight points that are `live`.
    #[target_feature(enable = "avx2")]
    fn cloud(p: [__m256; 3], live: __m256, much: f32, layers: [i32; 8]) -> [f32; 8] {
        let zero = [0f32; 8];
        let up = _mm256_div_ps(_mm256_sub_ps(p[1], all(1.3)), all(1.4));
        let mut live = _mm256_and_ps(live, _mm256_and_ps(_mm256_cmp_ps::<_CMP_GE_OQ>(up, all(0.0)), _mm256_cmp_ps::<_CMP_LE_OQ>(up, all(1.0))));
        // At most this much shape: the curve x^0.7 lies under each of its tangents. Only to see early that there is no cloud.
        let over = _mm256_sub_ps(all(1.0), up);
        let mut most = all(1.0);
        for (slope, from) in [(0.763_1, 0.245_3), (1.004_6, 0.129_2), (1.554_7, 0.046_7)] { most = _mm256_min_ps(most, _mm256_add_ps(_mm256_mul_ps(over, all(slope)), all(from))); }
        let most = _mm256_mul_ps(_mm256_min_ps(_mm256_mul_ps(up, all(9.0)), all(1.0)), most);
        let base = 0.71 - 0.42 * much;
        let need = _mm256_add_ps(all(base - 1e-4), _mm256_mul_ps(_mm256_sub_ps(all(1.0), most), all(0.16)));

        let whole = layers.map(|n| 1.0 - 0.5f32.powi(n));
        let deepest = layers.iter().copied().max().unwrap_or(0);
        let count = unsafe { _mm256_loadu_si256(layers.as_ptr().cast()) };
        let (part, mut left) = (_mm256_div_ps(all(0.55), load(&whole)), load(&whole));
        let (mut broad, mut fine) = (all(0.0), all(0.0));
        let mut broad_left = 0.75;
        let mut b = [_mm256_mul_ps(p[0], all(0.36)), all(0.0), _mm256_mul_ps(p[2], all(0.36))];
        let mut q = [_mm256_mul_ps(p[0], all(1.25)), _mm256_mul_ps(p[1], all(1.25)), _mm256_mul_ps(p[2], all(1.25))];
        let mut k = 0.5;
        for layer in 0..deepest {
            if layer < 2 {
                broad = _mm256_add_ps(broad, _mm256_mul_ps(puff(b, layer == 0), all(k)));
                broad_left -= k;
                b = next(b);
            }
            for step in 0..2 {
                // Once with what the broad part tells, once with the fine layer added.
                if step == 1 {
                    let on = _mm256_castsi256_ps(_mm256_cmpgt_epi32(count, _mm256_set1_epi32(layer)));
                    fine = _mm256_add_ps(fine, _mm256_and_ps(on, _mm256_mul_ps(puff(q, false), all(k))));
                    left = _mm256_sub_ps(left, _mm256_and_ps(on, all(k)));
                    q = next(q);
                }
                let best = _mm256_add_ps(_mm256_mul_ps(_mm256_add_ps(broad, all(broad_left)), all(0.6)), _mm256_mul_ps(_mm256_add_ps(fine, left), part));
                live = _mm256_and_ps(live, _mm256_cmp_ps::<_CMP_GE_OQ>(best, need));
                if _mm256_movemask_ps(live) == 0 { return zero; }
            }
            k *= 0.5;
        }
        let wide = _mm256_add_ps(_mm256_mul_ps(_mm256_div_ps(broad, all(0.75)), all(0.45)), _mm256_mul_ps(_mm256_div_ps(fine, load(&whole)), all(0.55)));
        let (wide, up, here) = (list(wide), list(up), _mm256_movemask_ps(live));
        std::array::from_fn(|i| {
            if here >> i & 1 == 0 { return 0.0; }
            let shape = (up[i] * 9.0).min(1.0) * (1.0 - up[i]).powf(0.7);
            ((wide[i] - base - (1.0 - shape) * 0.16) * 6.0).clamp(0.0, 1.0)
        })
    }

    /// Cloud at the steps `i` to `i + 8` of a ray, and how much of it lies toward the sun of each step that has any.
    #[target_feature(enable = "avx2")]
    pub fn eight(d: Vec3, to: Vec3, (from, till, step): (f32, f32, f32), i: i32, n: i32, much: f32, steps: &[f32; 5]) -> ([f32; 8], [f32; 8]) {
        let t: [f32; 8] = std::array::from_fn(|k| from + ((i + k as i32) as f32 + 0.5) * step);
        let y = t.map(|t| 1.3 + 1.4 * (t - from) / (till - from));
        let p = [load(&t.map(|t| d.x * t)), load(&y), load(&t.map(|t| d.z * t))];
        let live = _mm256_castsi256_ps(_mm256_cmpgt_epi32(_mm256_set1_epi32(n - i), _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7)));
        let own = cloud(p, live, much, t.map(layers));
        let mut deep = [0f32; 8];
        if own.iter().all(|k| *k <= 0.0) { return (own, deep); }
        // Five points toward the sun for each step with cloud, in lots of eight.
        let (mut at, mut whose, mut many) = ([[0f32; 8]; 3], [(0usize, 0f32); 8], 0);
        for k in 0..8 {
            if own[k] <= 0.0 { continue; }
            let p = Vec3::new(d.x * t[k], y[k], d.z * t[k]);
            for s in steps {
                let q = p + to * *s * 1.4;
                (at[0][many], at[1][many], at[2][many], whose[many]) = (q.x, q.y, q.z, (k, *s));
                many += 1;
                if many == 8 { toward(&at, &whose, many, much, &mut deep); many = 0; }
            }
        }
        if many > 0 { toward(&at, &whose, many, much, &mut deep); }
        (own, deep)
    }

    #[inline] #[target_feature(enable = "avx2")]
    fn toward(at: &[[f32; 8]; 3], whose: &[(usize, f32); 8], many: usize, much: f32, deep: &mut [f32; 8]) {
        let live = _mm256_castsi256_ps(_mm256_cmpgt_epi32(_mm256_set1_epi32(many as i32), _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7)));
        let found = cloud([load(&at[0]), load(&at[1]), load(&at[2])], live, much, [3; 8]);
        for (c, (k, s)) in found.iter().zip(whose).take(many) { deep[*k] += c * s; }
    }
}
/// How fine the clouds are drawn this far away. The logarithm only where it decides.
fn layers(t: f32) -> i32 {
    for (n, far) in [(5, 4.924_578), (4, 9.849_155), (3, 19.698_31)] {
        if (t - far).abs() < far * 1e-4 { break; }
        if t < far { return n; }
        if n == 3 { return 2; }
    }
    (6.3 - (t * 0.5).log2()).clamp(2.0, 5.0) as i32
}
/// Light of the clouds along a direction, and what they let through. `sky` is the light behind them there.
fn clouds(d: Vec3, to: Vec3, sun: Vec3, over: Vec3, behind: Vec3, much: f32) -> (Vec3, f32) {
    if d.y < 0.015 { return (Vec3::ZERO, 1.0); }
    // The earth's roundness keeps the far ones above the horizon.
    let hit = |h: f32| h / (d.y + 0.035);
    let (from, till) = (hit(1.3), hit(2.7));
    let n = ((till - from) * 14.0).clamp(36.0, 150.0) as i32; let step = (till - from) / n as f32;
    let c = d.dot(to);
    let lobe = |g: f32| (1.0 - g * g) / (4.0 * PI * (1.0 + g * g - 2.0 * g * c).powf(1.5));
    let mut lobes = None;
    let steps: [f32; 5] = std::array::from_fn(|j| 0.06 * 1.8f32.powi(j as i32));
    let (mut light, mut left) = (Vec3::ZERO, 1f32);
    #[cfg(target_arch = "x86_64")]
    let fast = is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    let fast = false;
    let mut ahead = ([0f32; 8], [0f32; 8]);
    for i in 0..n {
        // SAFETY: only where the processor has AVX2.
        #[cfg(target_arch = "x86_64")]
        if fast && i % 8 == 0 { ahead = unsafe { wide::eight(d, to, (from, till, step), i, n, much, &steps) }; }
        let at = i as usize % 8;
        if fast && ahead.0[at] <= 0.0 { continue; }
        let t = from + (i as f32 + 0.5) * step;
        let p = Vec3::new(d.x * t, 1.3 + 1.4 * (t - from) / (till - from), d.z * t);
        let k = if fast { ahead.0[at] } else { cloud(p, much, layers(t)) };
        if k <= 0.0 { continue; }
        let deep = if fast { ahead.1[at] } else { steps.iter().fold(0.0, |deep, s| deep + cloud(p + to * *s * 1.4, much, 3) * s) };
        let lobes = *lobes.get_or_insert_with(|| [lobe(0.75), lobe(0.4), lobe(0.1)]);
        // Light that has been scattered many times goes deeper and more evenly: a few ever softer copies.
        let mut lit = 0.0;
        for ((a, b), l) in [(1.0, 1.0), (0.5, 0.35), (0.3, 0.1)].into_iter().zip(lobes) { lit += a * (-deep * 22.0 * b).exp() * l; }
        let up = (p.y - 1.3) / 1.4;
        let own = sun * lit * 2.1 + over / PI * (0.32 + 0.5 * up);
        let thin = (-k * 22.0 * step.min(0.25)).exp();
        light += own * left * (1.0 - thin); left *= thin;
        if left < 0.01 { left = 0.0; break; }
    }
    // Far clouds sink into the haze.
    let far = (-from * 0.035).exp();
    ((light * far) + behind * (1.0 - left) * (1.0 - far), left)
}
/// How high far-off hills and trees stand over the horizon, as the sine of the angle.
fn hills(az: f32) -> f32 {
    let round = |f: f32, seed: f32| { let (s, c) = az.sin_cos(); puffs(Vec3::new(c * f, seed, s * f), 4) };
    0.004 + 0.030 * (round(2.2, 3.0) - 0.36).max(0.0) * 2.0 + 0.0035 * round(90.0, 8.0)
}

/// The sun itself, as it comes through the air.
fn sun_at(sun: (f32, f32), haze: f32) -> Option<Sun> {
    let dir = direction(sun.0, sun.1);
    let light = Air { haze, many: Vec::new() }.reach(EARTH + 0.2, dir.y) * SUNLIGHT;
    (lum(light) > 1e-6).then_some(Sun { dir, half: 0.00465, light })
}

fn clear(sun: (f32, f32), haze: f32, much: f32) -> Sky {
    #[cfg(test)] tests::MADE.with(|n| n.set(n.get() + 1));
    let (w, h) = if much > 0.0 { (4096, 2048) } else { (2048, 1024) };
    let to = direction(sun.0, sun.1);
    let air = Air::new(haze);
    let r = EARTH + 0.2;
    // The sky only depends on the height and the angle round from the sun: a smaller table, read smoothly.
    let (tw, th) = (128usize, 160usize);
    let flat = Vec3::new(to.x, 0.0, to.z).normalize_or(Vec3::Z);
    let table: Vec<Vec3> = (0..tw * th).into_par_iter().map(|k| {
        let a = (k % tw) as f32 / (tw - 1) as f32; let e = (k / tw) as f32 / (th - 1) as f32;
        let (a, e) = (a * a * PI, e * e * PI * 0.5);
        let side = Vec3::new(-flat.z, 0.0, flat.x);
        air.along(r, (flat * a.cos() + side * a.sin()) * e.cos() + Vec3::Y * e.sin().max(1e-4), to, 40, false).0 * SUNLIGHT
    }).collect();
    let own = sun_at(sun, haze);
    let light = air.reach(r, to.y) * SUNLIGHT;
    // The sky as seen from below, roughly even: its middle height stands for all of it.
    let over = (0..tw).map(|i| table[th / 2 * tw + i]).sum::<Vec3>() / tw as f32 * PI;
    let px = paint(w, h, |d| {
        if d.y < 0.0 { return Vec3::ZERO; }
        let a = Vec3::new(d.x, 0.0, d.z).normalize_or(flat).dot(flat).clamp(-1.0, 1.0).acos();
        let (x, y) = (((a / PI).sqrt() * (tw - 1) as f32).min(tw as f32 - 1.001), ((d.y.asin() / (PI * 0.5)).sqrt() * (th - 1) as f32).min(th as f32 - 1.001));
        let (i, j) = (x as usize, y as usize);
        let bare = table[j * tw + i].lerp(table[j * tw + i + 1], x.fract()).lerp(table[(j + 1) * tw + i].lerp(table[(j + 1) * tw + i + 1], x.fract()), y.fract());
        if much <= 0.0 { return bare; }
        // No hill comes near 0.06.
        let high = if d.y > 0.06 { 0.0 } else { hills(d.z.atan2(d.x)) }; let land = ((high - d.y) / 0.0016 + 0.5).clamp(0.0, 1.0);
        let ground = bare.lerp((over + light * to.y.max(0.1)) * Vec3::new(0.055, 0.065, 0.045) / PI, 0.55);
        if land >= 1.0 { return ground; }
        let (own, left) = clouds(d, to, light, over, bare, much);
        (own + bare * left).lerp(ground, land)
    });
    Sky { w, h, px, sun: own, up: Vec3::ZERO, notes: Vec::new() }
}

/// What a kept sky was made from: the numbers, and the text of the formulas themselves, so that a new build finds the old skies but a
/// changed formula never does.
fn sky_key(sun: (f32, f32), haze: f32, much: f32, made_by: &[&str]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for part in made_by { h.update((part.len() as u64).to_le_bytes()); h.update(part); }
    for v in [sun.0, sun.1, haze, much] { h.update(v.to_bits().to_le_bytes()); }
    h.finalize().into()
}
const MADE_BY: &[&str] = &[include_str!("sky.rs"), include_str!("kept.rs"), env!("CARGO_PKG_VERSION")];

/// A sky with clouds takes seconds on a slow or busy processor and is mostly the same one, so it is kept in `folder`.
fn clear_kept(sun: (f32, f32), haze: f32, much: f32, folder: Option<&Path>) -> Sky {
    let Some(folder) = folder.filter(|_| much > 0.0) else { return clear(sun, haze, much) };
    let key = sky_key(sun, haze, much, MADE_BY);
    let (mut kept, had) = crate::kept::Kept::open_as(folder, "sky", key, "rezesky", 4);
    let (w, h) = (4096usize, 2048usize);
    let half = w * h / 2;
    if let Some(all) = had.filter(|d| d.len() == half * 12 + 12) {
        let vec = |b: &[u8]| Vec3::from(bytemuck::pod_read_unaligned::<[f32; 3]>(b));
        let mut px: Vec<Vec3> = all[12..].par_chunks_exact(12).map(vec).collect();
        px.resize(w * h, Vec3::ZERO);
        let light = vec(&all[..12]);
        return Sky { w, h, px, sun: (lum(light) > 1e-6).then_some(Sun { dir: direction(sun.0, sun.1), half: 0.00465, light }), up: Vec3::ZERO, notes: Vec::new() };
    }
    let s = clear(sun, haze, much);
    // Only the upper half: below the horizon there is nothing yet.
    let light = s.sun.map_or(Vec3::ZERO, |s| s.light);
    if (s.w, s.h) == (w, h) { kept.save(&[bytemuck::bytes_of(&light), bytemuck::cast_slice(&s.px[..half])].concat()); }
    s
}

/// Large soft lamps round the model, placed by where the camera stands (`az`): a key from its left, a wide one overhead, a long
/// weak one on the right and two behind for bright edges.
fn studio(az: f32) -> Sky {
    let lamp = |a: f32, e: f32, wide: f32, high: f32, soft: f32, light: Vec3| {
        let n = direction(az + a, e);
        let x = Vec3::Y.cross(n).normalize_or(Vec3::X);
        (n, x, n.cross(x), (wide * 0.5).to_radians().tan(), (high * 0.5).to_radians().tan(), soft, light)
    };
    let warm = Vec3::new(1.0, 0.93, 0.84);
    let cool = Vec3::new(0.84, 0.92, 1.0);
    let lamps = [
        lamp(-48.0, 38.0, 46.0, 40.0, 0.22, warm * 9.0),
        lamp(0.0, 84.0, 80.0, 38.0, 0.3, Vec3::ONE * 3.4),
        lamp(68.0, 18.0, 16.0, 62.0, 0.3, cool * 2.6),
        lamp(152.0, 26.0, 18.0, 46.0, 0.2, cool * 9.0),
        lamp(-140.0, 22.0, 14.0, 50.0, 0.2, warm * 6.0),
    ];
    let px = paint(2048, 1024, |d| {
        let mut c = Vec3::new(0.052, 0.054, 0.06) * (0.6 + 0.8 * d.y.max(0.0));
        for (n, x, y, wide, high, soft, light) in &lamps {
            let k = d.dot(*n);
            if k <= 0.05 { continue; }
            let (u, v) = (d.dot(*x) / k / wide, d.dot(*y) / k / high);
            // A rounded box, brighter in its middle, as a cloth in front of a bulb.
            let r = (u.powi(6) + v.powi(6)).powf(1.0 / 6.0);
            let edge = ((1.0 - r) / soft).clamp(0.0, 1.0);
            c += *light * (edge * edge * (3.0 - 2.0 * edge)) * (1.0 - 0.45 * (u * u + v * v).min(1.0));
        }
        c
    });
    Sky { w: 2048, h: 1024, px, sun: None, up: Vec3::ZERO, notes: Vec::new() }
}

fn picture(file: &Path, turn: f32) -> Res<Sky> {
    reze_files::used(file);
    let mut r = image::ImageReader::open(file).and_then(|r| r.with_guessed_format()).map_err(|e| format!("cannot open light picture {}: {e}", file.display()))?;
    r.no_limits();
    let i = r.decode().map_err(|e| format!("cannot read light picture {}: {e} (.hdr and .exr are read)", file.display()))?.into_rgb32f();
    let (w, h) = (i.width() as usize, i.height() as usize);
    if w < 8 || h < 4 || w > 16384 { return Err(format!("{}: a light picture is 8 to 16384 wide", file.display())); }
    let shift = ((turn / 360.0).rem_euclid(1.0) * w as f32).round() as usize % w;
    let raw = i.into_raw();
    let good = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
    let px = (0..w * h).into_par_iter().with_min_len(4096).map(|k| { let from = (k / w * w + (k % w + w - shift) % w) * 3; Vec3::new(good(raw[from]), good(raw[from + 1]), good(raw[from + 2])) }).collect();
    Ok(Sky { w, h, px, sun: None, up: Vec3::ZERO, notes: Vec::new() })
}

/// Where the sun stands if nobody says: 55 degrees left of the usual camera.
const USUAL: (f32, f32) = (-20.0, 32.0);
/// Its haze and clouds.
const USUAL_AIR: (f32, f32) = (1.0, 0.35);
/// That sky, so that nobody's first picture waits for it: half floats, each guessed from its neighbors, what the guess misses packed as a
/// gray picture. After a change of the formulas make it again: `cargo test -p reze-film --lib -- --ignored make_the_usual_sky`.
const SHIPPED: &[u8] = include_bytes!("sky-usual.png");
const WIDE: usize = 4096;
/// The upper half; below the horizon there is nothing yet.
const HIGH: usize = 1024;

/// The usual sky as `file` has it, or made if that cannot be read. Both in half floats, so that both are the same sky.
fn usual(file: &[u8], keep: Option<&Path>) -> Sky { shipped(file).unwrap_or_else(|| in_halves(clear_kept(USUAL, USUAL_AIR.0, USUAL_AIR.1, keep))) }

fn to_half(v: f32) -> u16 {
    let v = v.clamp(0.0, 65000.0);
    if v < 6.2e-5 { (v * 16_777_216.0 + 0.5) as u16 } else { ((v.to_bits() + 0x1000 >> 13) - (112 << 10)) as u16 }
}
fn from_half(h: u16) -> f32 { if h < 1024 { h as f32 / 16_777_216.0 } else { f32::from_bits((h as u32 + (112 << 10)) << 13) } }

fn in_halves(mut s: Sky) -> Sky { s.px.par_iter_mut().for_each(|p| *p = p.map(|v| from_half(to_half(v)))); s }

/// What stands at `x` if left, above and the corner between them go on evenly.
fn guess(row: &[i32], above: &[i32], x: usize) -> i32 {
    if x == 0 { return above[0]; }
    let (a, b, c) = (row[x - 1], above[x], above[x - 1]);
    if c >= a.max(b) { a.min(b) } else if c <= a.min(b) { a.max(b) } else { a + b - c }
}

/// Six gray pictures under each other: low and high bytes of green, of red less green and of blue less green.
fn shipped(file: &[u8]) -> Option<Sky> {
    let mut r = png::Decoder::new(std::io::Cursor::new(file)).read_info().ok()?;
    let i = r.info();
    if (i.width as usize, i.height as usize, i.color_type, i.bit_depth) != (WIDE, HIGH * 6, png::ColorType::Grayscale, png::BitDepth::Eight) { return None; }
    let n = WIDE * HIGH;
    let mut b = vec![0u8; n * 6];
    r.next_frame(&mut b).ok()?;
    r.finish().ok()?;
    let mut px = vec![Vec3::ZERO; n * 2];
    let mut above = [(); 3].map(|_| vec![0i32; WIDE]);
    let mut row = above.clone();
    for y in 0..HIGH {
        for (c, (row, above)) in row.iter_mut().zip(&above).enumerate() {
            for x in 0..WIDE {
                let at = y * WIDE + x;
                let v = b[c * 2 * n + at] as i32 | (b[(c * 2 + 1) * n + at] as i32) << 8;
                row[x] = guess(row, above, x) + ((v >> 1) ^ -(v & 1));
            }
        }
        for (x, p) in px[y * WIDE..][..WIDE].iter_mut().enumerate() {
            let g = row[0][x];
            let all = [row[1][x] + g, g, row[2][x] + g];
            if all.iter().any(|v| !(0..0x7c00).contains(v)) { return None; }
            *p = Vec3::from(all.map(|v| from_half(v as u16)));
        }
        std::mem::swap(&mut row, &mut above);
    }
    Some(Sky { w: WIDE, h: HIGH * 2, px, sun: sun_at(USUAL, USUAL_AIR.0), up: Vec3::ZERO, notes: Vec::new() })
}


pub struct Wish { pub from: From, pub sun: Option<(f32, f32)>, pub haze: f32, /** 0 none to 1 closed */ pub clouds: f32, /** degrees a light picture is turned */ pub turn: f32, /** stops brighter than metered */ pub stops: f32, /** where the camera stands, for the studio */ pub az: f32, /** keep a light picture's own brightness */ pub raw: bool }

impl Sky {
    /// `keep`: the folder where skies made once are kept.
    pub fn new(w: &Wish, keep: Option<&Path>) -> Res<Sky> {
        let mut s = match &w.from {
            From::Sky => match w.sun {
                Some(sun) => clear_kept(sun, w.haze, w.clouds, keep),
                // No wish: always the same sky, turned with the camera, so that another angle does not wait for another sky.
                None => if (w.haze, w.clouds) == USUAL_AIR { usual(SHIPPED, keep) } else { clear_kept(USUAL, w.haze, w.clouds, keep) }.turned(w.az - 55.0 - USUAL.0),
            },
            From::Studio => studio(w.az),
            From::File(f) => picture(f, w.turn)?,
        };
        s.up = s.light_up();
        if matches!(w.from, From::File(_)) { s.take_sun(); s.up = s.light_up(); }
        // Metered as with a hand-held light meter: a gray card on the ground comes out middle gray.
        let all = |s: &Sky| s.up + s.sun.map_or(Vec3::ZERO, |x| x.light * x.dir.y.max(0.5));
        if w.from == From::Sky {
            // The camera is balanced most of the way to the daylight there is.
            let c = all(&s);
            let gain = Vec3::splat(lum(c)) / c.max(Vec3::splat(1e-9));
            let gain = Vec3::new(gain.x.powf(0.55), gain.y.powf(0.55), gain.z.powf(0.55));
            s.up *= gain;
            if let Some(sun) = &mut s.sun { sun.light *= gain; }
            let k = if w.raw { 1.0 } else { PI / lum(all(&s)).max(1e-9) } * w.stops.exp2();
            let half = s.w * s.h / 2;
            s.px[..half].par_iter_mut().for_each(|p| *p = (*p * gain) * k);
            s.up *= k;
            if let Some(sun) = &mut s.sun { sun.light *= k; }
            // Below the horizon: ground of a fifth gray under that light, for what no floor covers.
            let low = (s.up + s.sun.map_or(Vec3::ZERO, |x| x.light * x.dir.y.max(0.0))) * 0.2 / PI;
            s.px[half..].fill(low);
        } else {
            let k = if w.raw { 1.0 } else { PI / lum(all(&s)).max(1e-9) } * w.stops.exp2();
            s.multiply(Vec3::splat(k));
        }
        Ok(s)
    }

    /// The sky and its sun `by` degrees further round, to the nearest whole column: both by the same angle, and no point worked out anew.
    fn turned(mut self, by: f32) -> Sky {
        let (w, half) = (self.w, self.w * self.h / 2);
        let columns = ((by / 360.0).rem_euclid(1.0) * w as f32).round() as usize % w;
        if columns == 0 { return self; }
        // `at` counts the other way round than `direction`.
        self.px[..half].par_chunks_exact_mut(w).for_each(|row| row.rotate_left(columns));
        if let Some(sun) = &mut self.sun {
            let (s, c) = (columns as f32 / w as f32 * TAU).sin_cos();
            sun.dir = Vec3::new(sun.dir.x * c + sun.dir.z * s, sun.dir.y, sun.dir.z * c - sun.dir.x * s);
        }
        self
    }

    fn multiply(&mut self, k: Vec3) {
        self.px.par_iter_mut().for_each(|p| *p *= k);
        self.up *= k;
        if let Some(s) = &mut self.sun { s.light *= k; }
    }

    fn row(&self, y: usize) -> f32 { TAU / self.w as f32 * ((y as f32 / self.h as f32 * PI).cos() - ((y + 1) as f32 / self.h as f32 * PI).cos()) }

    fn light_up(&self) -> Vec3 {
        // Row by row, added in their order: the same sky gives the same light, however the threads share the rows.
        (0..self.h / 2).into_par_iter().map(|y| self.px[y * self.w..(y + 1) * self.w].iter().copied().sum::<Vec3>() * self.row(y) * ((y as f32 + 0.5) / self.h as f32 * PI).cos()).collect::<Vec<_>>().into_iter().sum()
    }

    /// A sun in a light picture is a few points thousands of times brighter than the rest. Out of the picture and made a lamp,
    /// it gives the same light without grain.
    fn take_sun(&mut self) {
        let (w, h) = (self.w, self.h);
        let top = self.px.par_iter().map(|p| lum(*p)).reduce(|| 0.0, f32::max);
        let hot: Vec<usize> = (0..w * h).filter(|i| lum(self.px[*i]) > top * 0.12).collect();
        let mean = lum(self.up) / PI;
        if top < mean * 400.0 || hot.is_empty() || hot.len() > (w * h / 4000).max(9) { return; }
        let middle: Vec3 = hot.iter().map(|i| at((i % w) as f32 + 0.5, (i / w) as f32 + 0.5, w, h) * lum(self.px[*i])).sum::<Vec3>();
        let dir = middle.normalize_or(Vec3::Y);
        let wide = hot.iter().map(|i| at((i % w) as f32 + 0.5, (i / w) as f32 + 0.5, w, h).angle_between(dir)).fold(0f32, f32::max);
        if wide > 0.06 { return; }
        // The disk with a border of a few points; what stays behind is the sky just outside.
        let edge = wide + 3.0 * PI / h as f32;
        let (mut inside, mut ring, mut many) = (Vec::new(), Vec3::ZERO, 0.0);
        let y0 = ((dir.y.acos() - 2.0 * edge) / PI * h as f32).max(0.0) as usize;
        let y1 = (((dir.y.acos() + 2.0 * edge) / PI * h as f32) as usize + 1).min(h);
        for y in y0..y1 { for x in 0..w {
            let a = at(x as f32 + 0.5, y as f32 + 0.5, w, h).angle_between(dir);
            if a < edge { inside.push(y * w + x); } else if a < edge * 1.5 { ring += self.px[y * w + x]; many += 1.0; }
        } }
        let back = if many > 0.0 { ring / many } else { Vec3::ZERO };
        let light: Vec3 = inside.iter().map(|i| (self.px[*i] - back).max(Vec3::ZERO) * self.row(i / w)).sum();
        for i in inside { self.px[i] = back; }
        self.sun = Some(Sun { dir, half: wide.clamp(0.00465, 0.03), light });
    }

    /// Choose a latitude, then a longitude within it, preserving the sample stratification.
    pub fn table(&self, floor: bool) -> (u32, u32, Vec<[u32; 3]>) {
        let (pw, ph) = (self.w.min(1024), self.h.min(512));
        let mut weight: Vec<f64> = (0..pw * ph).into_par_iter().map(|k| {
            let (x, y) = (k % pw, k / pw);
            let (x0, x1, y0, y1) = (x * self.w / pw, ((x + 1) * self.w / pw).max(x * self.w / pw + 1), y * self.h / ph, ((y + 1) * self.h / ph).max(y * self.h / ph + 1));
            let mut sum = 0f64;
            for j in y0..y1 { for i in x0..x1 { sum += lum(self.px[j * self.w + i]).min(65000.0) as f64; } }
            sum / ((x1 - x0) * (y1 - y0)) as f64
        }).collect();
        let mean = weight.iter().sum::<f64>() / weight.len() as f64;
        for (i, v) in weight.iter_mut().enumerate() {
            let y = i / pw;
            // Nothing arrives from under a floor.
            let k = if floor && y >= ph / 2 { 0.01 } else { 1.0 };
            *v = (*v + mean * 0.05 + 1e-9) * k * ((y as f64 + 0.5) / ph as f64 * std::f64::consts::PI).sin();
        }
        let cells = pw * ph;
        let mut table = vec![[0; 3]; cells + ph];
        let (rows, marginal) = table.split_at_mut(cells);
        let totals: Vec<f64> = weight.chunks_exact(pw).map(|row| row.iter().sum()).collect();
        distribution(&totals, 0.0, marginal);
        // Sample the cosine of the polar angle, so a cell has constant
        // probability per steradian even in the first and last rows. The
        // marginal stores each southern boundary in its otherwise unused slot.
        let step = std::f64::consts::PI / ph as f64;
        for (y, cell) in marginal.iter_mut().enumerate() {
            cell[2] = (((y + 1) as f64 * step).cos() as f32).to_bits();
        }
        let width = std::f64::consts::TAU / pw as f64;
        rows.par_chunks_mut(pw).enumerate().for_each(|(y, out)| {
            let start = if y == 0 { 0 } else { marginal[y - 1][0] };
            let share = marginal[y][0] - start;
            let area = width * ((y as f64 * step).cos() - ((y + 1) as f64 * step).cos());
            let scale = share as f64 / (f64::from(TICKETS).powi(2) * area);
            distribution(&weight[y * pw..(y + 1) * pw], scale, out);
        });
        (pw as u32, ph as u32, table)
    }
}

// The sampler supplies exactly 24 random bits per dimension. Use that
// same integer domain to assign each direction a positive interval.
// An inverse lookup at coarse boundaries keeps searches local even when
// most of a panorama's energy comes from a single bright window.
const TICKETS: u32 = 1 << 24;

fn distribution(weights: &[f64], per_ticket: f64, entries: &mut [[u32; 3]]) {
    let n = weights.len();
    let total = weights.iter().sum::<f64>();
    let scale = f64::from(TICKETS - n as u32) / total;
    let (mut sum, mut left) = (0.0, 0);
    for (i, (out, &weight)) in entries.iter_mut().zip(weights).enumerate() {
        sum += weight;
        let right = if i + 1 == n { TICKETS } else { (sum * scale).round() as u32 + i as u32 + 1 };
        *out = [right, 0, (((right - left) as f64 * per_ticket) as f32).to_bits()];
        left = right;
    }
    // One search range per power-of-two bucket. Both inclusive bounds fit
    // in 16 bits because each axis has at most 1024 cells.
    let count = 1 << n.ilog2();
    let stride = TICKETS / count;
    let mut lo = 0;
    for bucket in 0..count {
        let end = (bucket + 1) * stride;
        let mut hi = lo;
        while entries[hi][0] < end { hi += 1; }
        entries[bucket as usize][1] = lo as u32 | (hi as u32) << 16;
        lo = hi + usize::from(entries[hi][0] == end);
    }
}

#[cfg(test)]
mod sampling;

#[cfg(test)]
mod tests {
    use super::*;

    // How often the noise was worked out on this thread: the whole price of a new sky.
    thread_local! { pub(super) static PUFFS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }

    #[test]
    fn a_new_sky_works_out_little_noise() {
        #[cfg(target_arch = "x86_64")]
        if !is_x86_feature_detected!("avx2") { return; }
        let to = direction(20.0, 32.0);
        PUFFS.with(|n| n.set(0));
        let (across, down) = (64, 32);
        for y in 0..down { for x in 0..across { clouds(at(x as f32 + 0.5, y as f32 + 0.5, across, down * 2), to, Vec3::ONE, Vec3::ONE, Vec3::ONE, 0.35); } }
        let each = PUFFS.with(|n| n.get()) as f32 / (across * down) as f32;
        assert!(each < 100.0, "{each} times for each direction");
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn eight_points_at_once_are_the_same_clouds() {
        if !is_x86_feature_detected!("avx2") { return; }
        let steps: [f32; 5] = std::array::from_fn(|j| 0.06 * 1.8f32.powi(j as i32));
        let mut some = 0;
        // All the way round, so on both sides of zero, and from near the horizon to overhead.
        for turn in 0..48 { for up in [0.016, 0.03, 0.08, 0.2, 0.45, 0.8, 0.999] { for (much, high) in [(0.1, 32.0), (0.35, 4.0), (0.9, 71.0)] {
            let d = direction(turn as f32 * 7.5 + 0.3, f32::asin(up).to_degrees());
            let to = direction(-110.0, high);
            let (from, till) = (1.3 / (d.y + 0.035), 2.7 / (d.y + 0.035));
            let n = 45; let step = (till - from) / n as f32;
            for i in (0..n).step_by(8) {
                let (own, deep) = unsafe { wide::eight(d, to, (from, till, step), i, n, much, &steps) };
                for k in 0..8 {
                    if i + k >= n { assert_eq!(own[k as usize], 0.0); continue; }
                    let t = from + ((i + k) as f32 + 0.5) * step;
                    let p = Vec3::new(d.x * t, 1.3 + 1.4 * (t - from) / (till - from), d.z * t);
                    let one = cloud(p, much, layers(t));
                    let toward = if one > 0.0 { steps.iter().fold(0.0, |deep, s| deep + cloud(p + to * *s * 1.4, much, 3) * s) } else { 0.0 };
                    assert_eq!((own[k as usize].to_bits(), deep[k as usize].to_bits()), (one.to_bits(), toward.to_bits()), "{p} {much}");
                    some += (one > 0.0) as u32;
                }
            }
        } } }
        assert!(some > 2000, "only {some} points with cloud");
    }

    #[test]
    fn the_layers_need_no_logarithm() {
        for i in 1..400_000 { let t = i as f32 * 2e-4; assert_eq!(layers(t), (6.3 - (t * 0.5).log2()).clamp(2.0, 5.0) as i32, "{t}"); }
    }

    // Match the shader integer lookup, including the inclusive bucket limits.
    fn pick(table: &[[u32; 3]], ticket: u32) -> usize {
        let cell = ticket >> (24 - table.len().ilog2());
        let bounds = table[cell as usize][1];
        let (mut lo, mut hi) = ((bounds & 65535) as usize, (bounds >> 16) as usize);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if table[mid][0] <= ticket { lo = mid + 1; } else { hi = mid; }
        }
        lo
    }

    #[test]
    fn sky_intervals_cover_every_ticket_even_beside_one_bright_pixel() {
        for n in [1usize, 2, 3, 7, 64, 101, 507, 512, 999, 1024] {
            let mut weights = vec![1e-20; n];
            weights[n / 3] = 65000.0;
            let mut table = vec![[0; 3]; n];
            distribution(&weights, 1.0, &mut table);
            let mut left = 0;
            for (i, &[end, _, width]) in table.iter().enumerate() {
                assert!(end > left);
                assert_eq!(f32::from_bits(width), (end - left) as f32);
                assert_eq!(pick(&table, left), i);
                assert_eq!(pick(&table, end - 1), i);
                left = end;
            }
            assert_eq!(left, TICKETS);
            let stride = TICKETS >> n.ilog2();
            for ticket in (0..TICKETS).step_by(stride as usize) {
                for t in [ticket, ticket + stride - 1] {
                    assert_eq!(pick(&table, t), table.partition_point(|v| v[0] <= t));
                }
            }
        }
    }

    #[test]
    fn sky_pdf_recovers_the_sampled_probability_on_odd_maps_and_with_a_floor() {
        for (w, h) in [(1, 1), (31, 7), (2, 8), (128, 65)] {
            let mut sky = Sky { w, h, px: vec![Vec3::ZERO; w*h], sun: None, up: Vec3::ZERO, notes: vec![] };
            for bright in [false,true] {
                if bright { sky.px[w*h/2] = Vec3::splat(65000.); }
                for floor in [false,true] {
                    let (_, _, table) = sky.table(floor);
                    let (rows, latitudes) = table.split_at(w * h);
                    let mut sum = 0.0;
                    let mut bottom = 0;
                    let mut north = 1.0f64;
                    for (y, (row, lat)) in rows.chunks_exact(w).zip(latitudes).enumerate() {
                        let south = ((y+1) as f64 * std::f64::consts::PI / h as f64).cos();
                        assert_eq!(south as f32, f32::from_bits(lat[2]));
                        let area = (north - south) * std::f64::consts::TAU / w as f64;
                        north = south;
                        let p_y = (lat[0] - bottom) as f64 / TICKETS as f64;
                        let mut start = 0;
                        for &[end, _, bits] in row {
                            let p_x = (end - start) as f64 / TICKETS as f64;
                            let mass = f32::from_bits(bits) as f64 * area;
                            assert!(mass > 0. && (mass - p_x*p_y).abs() < mass * 1e-6);
                            sum += mass;
                            start = end;
                        }
                        bottom = lat[0];
                    }
                    assert!((sum - 1.).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn constant_sky_has_uniform_density_across_every_solid_angle() {
        for (w, h) in [(1, 1), (15, 8), (63, 31), (1024, 512)] {
            let sky = Sky { w, h, px: vec![Vec3::ONE; w * h], sun: None, up: Vec3::ONE, notes: vec![] };
            let (_, _, table) = sky.table(false);
            for cell in &table[..w * h] {
                let relative = f32::from_bits(cell[2]) * (4.0 * PI);
                // The least probable polar row still receives about 158 integer slots at 512 rows.
                assert!((relative - 1.0).abs() < 0.01, "{w}×{h} density relative to uniform was {relative}");
            }
        }
    }

    #[test]
    fn uniform_sky_strata_reach_every_longitude_and_both_hemispheres() {
        let sky = Sky { w:64, h:32, px:vec![Vec3::ONE; 64*32], sun: None, up:Vec3::ONE, notes:vec![] };
        let (_, _, table) = sky.table(false);
        let (rows, latitudes) = table.split_at(64*32);
        // Each stratum has its own angular sector. A 1D alias lookup
        // on a row-major image can send all of them to one longitude.
        for band in 0..8 {
            let y = pick(latitudes, (2*band+1)*TICKETS/16);
            assert_eq!(y < 16, band < 4);
            for sector in 0..32 {
                let x = pick(&rows[y*64..(y+1)*64], (2*sector+1)*TICKETS/64);
                assert_eq!(x/2, sector as usize);
            }
        }
    }

    #[test]
    fn the_sky_is_blue_above_and_the_low_sun_red() {
        let s = clear((0.0, 45.0), 1.0, 0.0);
        let up = s.px[8 * s.w];
        assert!(up.z > up.x * 1.8, "{up}");
        let low = clear((0.0, 3.0), 1.0, 0.0).sun.unwrap().light;
        let high = s.sun.unwrap().light;
        assert!(low.x / low.z > 3.0 * high.x / high.z, "{low} {high}");
        // Open sky gives some 10 to 30 percent of the light on the ground at noon.
        let share = lum(s.light_up()) / (lum(high) * 45f32.to_radians().sin());
        assert!((0.06..0.4).contains(&share), "{share}");
    }

    // How many skies were made on this thread.
    thread_local! { pub(super) static MADE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }

    fn wish(az: f32, clouds: f32) -> Wish { Wish { from: From::Sky, sun: None, haze: 1.0, clouds, turn: 0.0, stops: 0.0, az, raw: false } }

    #[test]
    fn another_camera_angle_makes_no_other_sky() {
        let d = std::env::temp_dir().join(format!("reze-sky-turn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        MADE.with(|n| n.set(0));
        for az in [35.0, 120.0, 215.0, 300.0, -77.3] { Sky::new(&wish(az, 0.5), Some(&d)).unwrap(); }
        let made = MADE.with(|n| n.get());
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(made, 1, "skies made for five angles");
    }

    #[test]
    fn the_shipped_sky_is_the_one_the_formulas_make() {
        MADE.with(|n| n.set(0));
        let ready = Sky::new(&wish(35.0, USUAL_AIR.1), None).unwrap();
        assert_eq!(MADE.with(|n| n.get()), 0, "the usual sky was made, not taken from the file");
        let light = |mut s: Sky| { s.up = s.light_up(); s };
        let (kept, made) = (light(shipped(SHIPPED).unwrap()), light(usual(b"no picture", None)));
        assert_eq!(MADE.with(|n| n.get()), 1);
        // Exact where the file was made. Elsewhere sine, power and exponent may be rounded another way: up to 4 steps of a half float.
        let steps = if cfg!(all(windows, target_arch = "x86_64")) { 0 } else { 4 };
        let far = |a: Vec3, b: Vec3| a.to_array().into_iter().zip(b.to_array()).map(|(a, b)| to_half(a).abs_diff(to_half(b))).max().unwrap();
        let (n, most) = kept.px.iter().zip(&made.px).map(|(a, b)| far(*a, *b)).fold((0, 0), |(n, most), d| (n + (d > steps) as usize, most.max(d)));
        assert!(kept.px.len() == made.px.len() && n == 0, "{n} points are not those of the formulas, by up to {most} steps: make the file again");
        let (a, b) = (kept.sun.unwrap(), made.sun.unwrap());
        assert_eq!((a.dir, a.half, a.light), (b.dir, b.half, b.light));
        if steps == 0 { assert_eq!(kept.up, made.up); } else { assert!((kept.up / made.up - 1.0).abs().max_element() < 4e-3); }
        assert!(ready.px[..WIDE * HIGH].iter().all(|p| p.min_element() > 0.0), "a black sky");
    }

    /// Writes the file of the usual sky.
    #[test]
    #[ignore]
    fn make_the_usual_sky() {
        let s = clear(USUAL, USUAL_AIR.0, USUAL_AIR.1);
        let all: Vec<[i32; 3]> = s.px[..WIDE * HIGH].iter().map(|p| { let [r, g, b] = p.to_array().map(|v| to_half(v) as i32); [g, r - g, b - g] }).collect();
        let mut bytes = Vec::new();
        for c in 0..3 {
            let plane: Vec<i32> = all.iter().map(|p| p[c]).collect();
            let none = vec![0; WIDE];
            let missed: Vec<i32> = (0..plane.len()).map(|i| { let (x, y) = (i % WIDE, i / WIDE); let d = plane[i] - guess(&plane[y * WIDE..][..WIDE], if y > 0 { &plane[(y - 1) * WIDE..][..WIDE] } else { &none }, x); (d << 1) ^ (d >> 31) }).collect();
            bytes.extend(missed.iter().map(|v| *v as u8));
            bytes.extend(missed.iter().map(|v| (*v >> 8) as u8));
        }
        let mut file = Vec::new();
        let mut e = png::Encoder::new(&mut file, WIDE as u32, HIGH as u32 * 6);
        e.set_color(png::ColorType::Grayscale);
        e.set_depth(png::BitDepth::Eight);
        e.set_compression(png::Compression::High);
        e.set_filter(png::Filter::NoFilter);
        e.write_header().unwrap().write_image_data(&bytes).unwrap();
        assert!(shipped(&file).unwrap().px == in_halves(s).px);
        std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/src/sky-usual.png"), file).unwrap();
    }

    #[test]
    fn the_turned_sky_keeps_its_glow_round_its_sun() {
        let home = clear(USUAL, 1.0, 0.0);
        for by in [0.0, 85.0, 180.0, 265.0, -112.3, 0.05] {
            let s = clear(USUAL, 1.0, 0.0).turned(by);
            let sun = s.sun.unwrap();
            let step = 360.0 / s.w as f32;
            assert!(sun.dir.angle_between(direction(USUAL.0 + by, USUAL.1)).to_degrees() < step, "{by}");
            // As much light round the sun as before, and the brightest point of the open sky right above or below it (haze pulls it down).
            let half = s.w * s.h / 2;
            let place = |i: usize| at((i % s.w) as f32 + 0.5, (i / s.w) as f32 + 0.5, s.w, s.h);
            let near = |s: &Sky| (0..half).filter(|i| place(*i).angle_between(s.sun.unwrap().dir) < 0.05).map(|i| lum(s.px[i])).sum::<f32>();
            let (now, before) = (near(&s), near(&home));
            assert!((now / before - 1.0).abs() < 0.02, "{by}: {now} {before}");
            let high = (0..half).filter(|i| place(*i).y > 0.3).max_by(|a, b| lum(s.px[*a]).total_cmp(&lum(s.px[*b]))).unwrap();
            let round = |d: Vec3| Vec3::new(d.x, 0.0, d.z).normalize();
            assert!(round(place(high)).angle_between(round(sun.dir)).to_degrees() < 4.0 * step, "{by}: brightest {} but sun {}", place(high), sun.dir);
        }
    }

    #[test]
    fn a_kept_sky_is_the_same_sky() {
        let d = std::env::temp_dir().join(format!("reze-sky-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let all = |s: Sky| { let x = s.sun.unwrap(); (s.w, s.h, x.dir, x.half, x.light, s.px) };
        let made = all(clear_kept((20.0, 32.0), 1.0, 0.35, Some(&d)));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        assert!(all(clear_kept((20.0, 32.0), 1.0, 0.35, Some(&d))) == made && all(clear((20.0, 32.0), 1.0, 0.35)) == made);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn clouds_and_hills_stand_in_the_sky() {
        let (bare, full) = (clear((0.0, 40.0), 1.0, 0.0), clear((0.0, 40.0), 1.0, 0.5));
        let white = |s: &Sky| { let n = s.w * s.h / 3; s.px[..n].iter().filter(|c| c.z < c.x * 1.35).count() as f32 / n as f32 };
        let part = white(&full) - white(&bare);
        assert!(part > 0.03 && part < 0.9, "{part} of the sky is cloud");
        assert!(full.px.iter().all(|c| c.is_finite() && c.min_element() >= 0.0));
    }

    #[test]
    fn a_sun_in_a_picture_becomes_a_lamp_of_the_same_light() {
        let (w, h) = (512, 256);
        let mut s = Sky { w, h, px: vec![Vec3::ONE; w * h], sun: None, up: Vec3::ZERO, notes: Vec::new() };
        s.px[60 * w + 100] = Vec3::splat(50_000.0);
        s.up = s.light_up();
        let before = s.up;
        s.take_sun();
        let sun = s.sun.unwrap();
        let after = s.light_up() + sun.light * sun.dir.y;
        assert!((after - before).abs().max_element() < 0.02 * before.x, "{before} {after}");
        assert!(sun.dir.angle_between(at(100.5, 60.5, w, h)) < 1e-3);
    }

    #[test]
    fn fast_cloud_and_puff_match_reference_bit_for_bit() {
        let puff_ref = |p: Vec3| {
            let i = p.floor(); let f = p - i; let f = f * f * (Vec3::splat(3.0) - 2.0 * f);
            let (x, y, z) = (i.x as i32, i.y as i32, i.z as i32);
            let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
            let row = |y, z| mix(speck(x, y, z), speck(x + 1, y, z), f.x);
            mix(mix(row(y, z), row(y + 1, z), f.y), mix(row(y, z + 1), row(y + 1, z + 1), f.y), f.z)
        };
        let puffs_ref = |p: Vec3, layers: i32| {
            let (mut q, mut k, mut sum, mut all) = (p, 0.5, 0.0, 0.0);
            for _ in 0..layers { sum += puff_ref(q) * k; all += k; q = q * 2.03 + Vec3::splat(11.7); k *= 0.5; }
            sum / all
        };
        let cloud_ref = |p: Vec3, much: f32, layers: i32| {
            let up = (p.y - 1.3) / 1.4;
            if !(0.0..=1.0).contains(&up) { return 0.0; }
            let shape = (up * 9.0).min(1.0) * (1.0 - up).powf(0.7);
            let wide = puffs_ref(Vec3::new(p.x, 0.0, p.z) * 0.36, 2) * 0.45 + puffs_ref(p * 1.25, layers) * 0.55;
            ((wide - (0.71 - 0.42 * much) - (1.0 - shape) * 0.16) * 6.0).clamp(0.0, 1.0)
        };
        for much in [0.1, 0.35, 0.6, 0.9] {
            for layers in 2..=5 {
                for i in 0..600 {
                    let t = i as f32 * 0.37;
                    let p = Vec3::new((t * 1.3).sin() * 12.0, 1.3 + ((i % 20) as f32 / 19.0) * 1.4, (t * 0.9).cos() * 12.0);
                    assert_eq!(cloud(p, much, layers).to_bits(), cloud_ref(p, much, layers).to_bits(), "much={much} layers={layers} p={p}");
                }
            }
        }
    }

    #[test]
    fn a_kept_sky_belongs_to_its_numbers_and_its_formula() {
        let key = |sun, much, by: &str| sky_key((sun, 32.0), 1.0, much, &[by, "same"]);
        assert_eq!(key(20.0, 0.35, "a * b"), key(20.0, 0.35, "a * b"));
        for other in [key(21.0, 0.35, "a * b"), key(20.0, 0.4, "a * b"), key(20.0, 0.35, "a * c")] { assert_ne!(key(20.0, 0.35, "a * b"), other); }
        assert!(MADE_BY[0].contains("fn clouds("), "the formulas are part of the key");
    }
}
