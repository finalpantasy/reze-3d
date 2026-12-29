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
    let i = p.floor(); let f = p - i; let f = f * f * (Vec3::splat(3.0) - 2.0 * f);
    let (x, y, z) = (i.x as i32, i.y as i32, i.z as i32);
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let row = |y, z| mix(speck(x, y, z), speck(x + 1, y, z), f.x);
    mix(mix(row(y, z), row(y + 1, z), f.y), mix(row(y, z + 1), row(y + 1, z + 1), f.y), f.z)
}
fn puffs(p: Vec3, layers: i32) -> f32 {
    let (mut q, mut k, mut sum, mut all) = (p, 0.5, 0.0, 0.0);
    for _ in 0..layers { sum += puff(q) * k; all += k; q = q * 2.03 + Vec3::splat(11.7); k *= 0.5; }
    sum / all
}
/// Fair-weather clouds between 1.3 and 2.7 km up (all in km). `much`: 0 none, 1 closed.
fn cloud(p: Vec3, much: f32, layers: i32) -> f32 {
    let up = (p.y - 1.3) / 1.4;
    if !(0.0..=1.0).contains(&up) { return 0.0; }
    // Flat below, round above.
    let shape = (up * 9.0).min(1.0) * (1.0 - up).powf(0.7);
    let wide = puffs(Vec3::new(p.x, 0.0, p.z) * 0.36, 2) * 0.45 + puffs(p * 1.25, layers) * 0.55;
    ((wide - (0.71 - 0.42 * much) - (1.0 - shape) * 0.16) * 6.0).clamp(0.0, 1.0)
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
    let (mut light, mut left) = (Vec3::ZERO, 1f32);
    for i in 0..n {
        let t = from + (i as f32 + 0.5) * step;
        let p = Vec3::new(d.x * t, 1.3 + 1.4 * (t - from) / (till - from), d.z * t);
        let k = cloud(p, much, (6.3 - (t * 0.5).log2()).clamp(2.0, 5.0) as i32);
        if k <= 0.0 { continue; }
        let mut deep = 0.0;
        for j in 0..5 { let s = 0.06 * 1.8f32.powi(j); deep += cloud(p + to * s * 1.4, much, 3) * s; }
        // Light that has been scattered many times goes deeper and more evenly: a few ever softer copies.
        let mut lit = 0.0;
        for (a, b, g) in [(1.0, 1.0, 0.75), (0.5, 0.35, 0.4), (0.3, 0.1, 0.1)] { lit += a * (-deep * 22.0 * b).exp() * lobe(g); }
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

fn clear(sun: (f32, f32), haze: f32, much: f32) -> Sky {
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
        let high = hills(d.z.atan2(d.x)); let land = ((high - d.y) / 0.0016 + 0.5).clamp(0.0, 1.0);
        let ground = bare.lerp((over + light * to.y.max(0.1)) * Vec3::new(0.055, 0.065, 0.045) / PI, 0.55);
        if land >= 1.0 { return ground; }
        let (own, left) = clouds(d, to, light, over, bare, much);
        (own + bare * left).lerp(ground, land)
    });
    Sky { w, h, px, sun: (lum(light) > 1e-6).then_some(Sun { dir: to, half: 0.00465, light }), up: Vec3::ZERO, notes: Vec::new() }
}

/// A sky with clouds takes seconds on a slow or busy processor and is mostly the same one, so it is kept in `folder`.
fn clear_kept(sun: (f32, f32), haze: f32, much: f32, folder: Option<&Path>) -> Sky {
    let Some(folder) = folder.filter(|_| much > 0.0) else { return clear(sun, haze, much) };
    let key = crate::kept::key("sky", &format!("{:?}", [sun.0, sun.1, haze, much].map(f32::to_bits)), "");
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

pub struct Wish { pub from: From, pub sun: Option<(f32, f32)>, pub haze: f32, /** 0 none to 1 closed */ pub clouds: f32, /** degrees a light picture is turned */ pub turn: f32, /** stops brighter than metered */ pub stops: f32, /** where the camera stands, for the studio */ pub az: f32, /** keep a light picture's own brightness */ pub raw: bool }

impl Sky {
    /// `keep`: the folder where skies made once are kept.
    pub fn new(w: &Wish, keep: Option<&Path>) -> Res<Sky> {
        let mut s = match &w.from {
            From::Sky => clear_kept(w.sun.unwrap_or((w.az - 55.0, 32.0)), w.haze, w.clouds, keep),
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
            s.multiply(gain);
        }
        let k = if w.raw { 1.0 } else { PI / lum(all(&s)).max(1e-9) } * w.stops.exp2();
        s.multiply(Vec3::splat(k));
        if w.from == From::Sky {
            // Below the horizon: ground of a fifth gray under that light, for what no floor covers.
            let low = (s.up + s.sun.map_or(Vec3::ZERO, |x| x.light * x.dir.y.max(0.0))) * 0.2 / PI;
            let half = s.w * s.h / 2;
            s.px[half..].fill(low);
        }
        Ok(s)
    }

    fn multiply(&mut self, k: Vec3) {
        self.px.par_iter_mut().for_each(|p| *p *= k);
        self.up *= k;
        if let Some(s) = &mut self.sun { s.light *= k; }
    }

    fn row(&self, y: usize) -> f32 { TAU / self.w as f32 * ((y as f32 / self.h as f32 * PI).cos() - ((y + 1) as f32 / self.h as f32 * PI).cos()) }

    fn light_up(&self) -> Vec3 {
        (0..self.h / 2).into_par_iter().map(|y| self.px[y * self.w..(y + 1) * self.w].iter().copied().sum::<Vec3>() * self.row(y) * ((y as f32 + 0.5) / self.h as f32 * PI).cos()).reduce(|| Vec3::ZERO, |a, b| a + b)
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

    /// Alias table that picks bright directions more often: (keep, other, chance per angle).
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
        let (sum, n) = (weight.iter().sum::<f64>(), weight.len());
        let mut q: Vec<f64> = weight.iter().map(|w| w / sum * n as f64).collect();
        let mut table: Vec<[u32; 3]> = q.iter().enumerate().map(|(i, q)| [1f32.to_bits(), i as u32, ((q / (2.0 * std::f64::consts::PI.powi(2))) as f32).to_bits()]).collect();
        let (mut small, mut big): (Vec<usize>, Vec<usize>) = (0..n).partition(|i| q[*i] < 1.0);
        while !small.is_empty() && !big.is_empty() {
            let (s, b) = (small.pop().unwrap(), *big.last().unwrap());
            table[s][0] = (q[s] as f32).to_bits();
            table[s][1] = b as u32;
            q[b] -= 1.0 - q[s];
            if q[b] < 1.0 { big.pop(); small.push(b); }
        }
        (pw as u32, ph as u32, table)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
