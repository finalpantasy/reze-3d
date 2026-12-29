//! The light: a soft studio sky with one broad key light, or an open sky with a sun.

use std::f32::consts::{PI, TAU};

use glam::Vec3;
use rayon::prelude::*;

pub const WIDE: usize = 256;
pub const HIGH: usize = 128;
/// Copies of the sky blurred for rougher and rougher surfaces.
pub const LAYERS: usize = 8;
/// Share of light the neutral ground sends back.
pub const GROUND: f32 = 0.18;
pub(crate) const FINE: (usize, usize) = (512, 256);

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Light {
    pub day: bool,
    /// Degrees: around from the front, and up. None: the light's own place.
    pub sun: Option<(f32, f32)>,
    pub strength: f32,
}

impl Default for Light {
    fn default() -> Self {
        Light { day: false, sun: None, strength: 1.0 }
    }
}

pub struct Sky {
    /// Half floats: red, green, blue of the sky and the share of the blurred view that is below the horizon.
    pub texels: Vec<[u16; 4]>,
    /// Light on open flat ground.
    pub up: Vec3,
    picture: Vec<Vec3>,
    /// Running sums for picking directions: per row, then along each row.
    rows: Vec<f32>,
    cells: Vec<f32>,
}

pub struct Ray {
    pub dir: Vec3,
    /// Light from this direction divided by how often it is picked.
    pub light: Vec3,
}

pub fn direction(az: f32, el: f32) -> Vec3 {
    let (a, e) = (az.to_radians(), el.to_radians());
    Vec3::new(a.sin() * e.cos(), e.sin(), a.cos() * e.cos())
}

fn lum(c: Vec3) -> f32 {
    c.dot(Vec3::new(0.2126, 0.7152, 0.0722))
}

fn at(x: f32, y: f32, w: usize, h: usize) -> Vec3 {
    let (th, ph) = (y / h as f32 * PI, (x / w as f32 - 0.5) * TAU);
    Vec3::new(th.sin() * ph.cos(), th.cos(), th.sin() * ph.sin())
}

fn half(v: f32) -> u16 {
    let v = v.clamp(0.0, 60000.0);
    if v < 6.2e-5 {
        return (v * 16_777_216.0 + 0.5) as u16;
    }
    let b = v.to_bits() + 0x1000;
    ((b >> 13) - (112 << 10)) as u16
}

fn open(d: Vec3, l: &Light, to: Vec3) -> Vec3 {
    if d.y < 0.0 {
        return Vec3::ZERO;
    }
    if l.day {
        let sky = Vec3::new(0.95, 1.08, 1.25).lerp(Vec3::new(0.28, 0.46, 0.85), d.y.sqrt()) * 0.42;
        let glow = Vec3::new(1.0, 0.85, 0.65) * 0.5 * d.dot(to).max(0.0).powi(24);
        let k = ((d.dot(to) - 0.9986) / 0.0006).clamp(0.0, 1.0);
        return (sky + glow + Vec3::new(1.0, 0.94, 0.84) * 400.0 * k) * l.strength;
    }
    let k = ((d.dot(to) - 0.93) / 0.04).clamp(0.0, 1.0);
    let sky = Vec3::new(0.75, 0.8, 0.88) * (0.8 + 0.6 * d.y);
    (sky + Vec3::new(1.0, 0.95, 0.88) * 22.0 * k * k * (3.0 - 2.0 * k)) * 0.5 * l.strength
}

impl Sky {
    pub fn new(l: &Light) -> Sky {
        let (w, h) = FINE;
        let to = l.sun.map_or(if l.day { direction(50.0, 48.0) } else { Vec3::new(0.55, 0.65, 0.6).normalize() }, |(a, e)| direction(a, e));
        let picture = (0..w * h).into_par_iter().map(|i| open(at((i % w) as f32 + 0.5, (i / w) as f32 + 0.5, w, h), l, to)).collect();
        Self::from_picture(picture)
    }

    /// Upper hemisphere of a latitude/longitude light, with black below the
    /// horizon. The shader adds the floor separately to the reflection layers.
    pub(crate) fn from_picture(mut picture: Vec<Vec3>) -> Sky {
        let (w, h) = FINE;
        debug_assert_eq!(picture.len(), w * h);
        let area = |y: usize| TAU / w as f32 * ((y as f32 / h as f32 * PI).cos() - ((y + 1) as f32 / h as f32 * PI).cos());
        let up: Vec3 = (0..w * h / 2).map(|i| picture[i] * (((i / w) as f32 + 0.5) / h as f32 * PI).cos() * area(i / w)).sum();
        let texels = blurred(&picture);
        picture[w * h / 2..].fill(up * GROUND / PI);
        let (mut rows, mut cells) = (Vec::with_capacity(h), Vec::with_capacity(w * h));
        let mut total = 0.0;
        for y in 0..h {
            let mut sum = 0.0;
            for x in 0..w {
                sum += lum(picture[y * w + x]) * area(y);
                cells.push(sum);
            }
            total += sum;
            rows.push(total);
        }
        Sky { texels, up, picture, rows, cells }
    }

    /// Directions spread evenly over where the light comes from. Any run of 8, 16 or 32 in order is spread well too.
    pub fn rays(&self, from: usize, count: usize) -> Vec<Ray> {
        let (w, h) = FINE;
        let total = self.rows[h - 1].max(1e-20);
        (from..from + count).map(|i| {
            let (a, b) = pair(i as u32);
            let find = |list: &[f32], v: f32| {
                let k = list.partition_point(|s| *s <= v).min(list.len() - 1);
                let before = if k == 0 { 0.0 } else { list[k - 1] };
                (k, ((v - before) / (list[k] - before).max(1e-20)).clamp(0.0, 1.0))
            };
            let (y, fy) = find(&self.rows, a * total);
            let line = &self.cells[y * w..(y + 1) * w];
            let (x, fx) = find(line, b * line[w - 1]);
            let c = self.picture[y * w + x];
            // Keep directions off the exact horizon, where a shadow would be endless.
            let mut dir = at(x as f32 + fx, y as f32 + fy, w, h);
            if dir.y.abs() < 0.02 {
                dir.y = if dir.y < 0.0 { -0.02 } else { 0.02 };
            }
            Ray { dir: dir.normalize(), light: c * total / lum(c).max(1e-20) }
        }).collect()
    }
}

/// Two numbers in 0..1 that fill the square evenly (Sobol).
fn pair(i: u32) -> (f32, f32) {
    let (mut n, mut v, mut r) = (i, 1u32 << 31, 0u32);
    while n != 0 {
        if n & 1 != 0 {
            r ^= v;
        }
        n >>= 1;
        v ^= v >> 1;
    }
    let f = |x: u32| ((x >> 8) as f32 + 0.5) / 16_777_216.0;
    (f(i.reverse_bits() ^ 0x5bd1_e995), f(r ^ 0x9e37_79b9))
}

fn blurred(picture: &[Vec3]) -> Vec<[u16; 4]> {
    let (w, h) = FINE;
    let small = |f: usize, src: &[Vec3], sw: usize, sh: usize| -> Vec<Vec3> {
        (0..sw / f * (sh / f)).into_par_iter().map(|i| {
            let (x, y) = (i % (sw / f) * f, i / (sw / f) * f);
            (0..f * f).map(|k| src[(y + k / f) * sw + x + k % f]).sum::<Vec3>() / (f * f) as f32
        }).collect()
    };
    let mid = small(2, picture, w, h);
    let low = small(4, &mid, w / 2, h / 2);
    let look = |src: &[Vec3], sw: usize, sh: usize, d: Vec3| {
        let x = (((d.z.atan2(d.x) / TAU + 0.5) * sw as f32) as usize) % sw;
        src[((d.y.clamp(-1.0, 1.0).acos() / PI * sh as f32) as usize).min(sh - 1) * sw + x]
    };
    let mut out: Vec<[f32; 4]> = (0..WIDE * HIGH).map(|i| {
        let c = mid[i];
        [c.x, c.y, c.z, (i / WIDE >= HIGH / 2) as u32 as f32]
    }).collect();
    let (cw, ch) = (128usize, 64usize);
    for layer in 1..LAYERS {
        let r = layer as f32 / (LAYERS - 1) as f32;
        let a = (r * r).max(1e-3);
        let coarse: Vec<[f32; 4]> = (0..cw * ch).into_par_iter().map(|i| {
            let n = at((i % cw) as f32 + 0.5, (i / cw) as f32 + 0.5, cw, ch);
            let t = (if n.y.abs() > 0.99 { Vec3::X } else { Vec3::Y }).cross(n).normalize();
            let b = n.cross(t);
            let (mut sum, mut below, mut weight) = (Vec3::ZERO, 0.0, 0.0);
            for k in 0..192u32 {
                let (u, v) = pair(k);
                let c = ((1.0 - u) / (1.0 + (a * a - 1.0) * u)).sqrt();
                let s = (1.0 - c * c).max(0.0).sqrt();
                let m = t * (s * (v * TAU).cos()) + b * (s * (v * TAU).sin()) + n * c;
                let l = m * (2.0 * n.dot(m)) - n;
                let nl = n.dot(l);
                if nl <= 0.0 {
                    continue;
                }
                sum += nl * if r < 0.4 { look(&mid, w / 2, h / 2, l) } else { look(&low, w / 8, h / 8, l) };
                below += if l.y < 0.0 { nl } else { 0.0 };
                weight += nl;
            }
            [sum.x / weight, sum.y / weight, sum.z / weight, below / weight]
        }).collect();
        // Up to the size all layers share.
        out.extend((0..WIDE * HIGH).map(|i| {
            let (x, y) = ((i % WIDE) as f32 / 2.0 - 0.25, ((i / WIDE) as f32 / 2.0 - 0.25).clamp(0.0, ch as f32 - 1.0));
            let (x0, y0) = (x.floor(), y.floor());
            let (fx, fy) = (x - x0, y - y0);
            let g = |dx: i32, dy: usize| coarse[(y0 as usize + dy).min(ch - 1) * cw + (x0 as i32 + dx).rem_euclid(cw as i32) as usize];
            std::array::from_fn(|c| (g(0, 0)[c] * (1.0 - fx) + g(1, 0)[c] * fx) * (1.0 - fy) + (g(0, 1)[c] * (1.0 - fx) + g(1, 1)[c] * fx) * fy)
        }));
    }
    out.into_iter().map(|c| c.map(half)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picked_directions_add_up_to_the_light_on_the_ground() {
        for l in [Light::default(), Light { day: true, ..Default::default() }] {
            let s = Sky::new(&l);
            let rays = s.rays(0, 128);
            let sum: Vec3 = rays.iter().filter(|r| r.dir.y > 0.0).map(|r| r.light * r.dir.y).sum::<Vec3>() / 128.0;
            assert!((sum / s.up - 1.0).abs().max_element() < 0.05, "{sum} {}", s.up);
            // 32 in a row already come close.
            let part: Vec3 = rays[32..64].iter().filter(|r| r.dir.y > 0.0).map(|r| r.light * r.dir.y).sum::<Vec3>() / 32.0;
            assert!((lum(part) / lum(s.up) - 1.0).abs() < 0.12);
        }
    }

    #[test]
    fn half_floats() {
        assert_eq!((half(1.0), half(0.5), half(2.0), half(0.0)), (0x3c00, 0x3800, 0x4000, 0));
    }
}
