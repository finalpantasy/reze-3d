//! One picture per UV square. Shrink by actual coverage so a thin printed
//! line can't disappear between sample centers. Enlarge at texel centers
//! with clamped edges. Only base color uses the sRGB transfer function.
use super::{compute_stats, RawMaps};
use crate::picture::Picture;
use rayon::prelude::*;
use reze_types::{RezeResult, TextureRecipe};

// An interval 1/4096 wide in linear light spans less than one sRGB byte
// even in the darkest range (12.92 * 255 / 4096 < 1). Choose that byte
// or its neighbor by the exact half-byte threshold, without powf per texel.
struct Srgb {
    linear: [f64; 256],
    base: [u8; 4096],
    cut: [f64; 256],
}
static COLOR: std::sync::LazyLock<Srgb> = std::sync::LazyLock::new(|| {
    let srgb_to_linear = |c: f64| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let linear = std::array::from_fn(|i| srgb_to_linear(i as f64 / 255.));
    let mut cut = std::array::from_fn(|i| srgb_to_linear((i as f64 + 0.5) / 255.));
    cut[255] = f64::INFINITY;
    let mut code = 0;
    let base = std::array::from_fn(|i| {
        while i as f64 / 4096. >= cut[code] {
            code += 1;
        }
        code as u8
    });
    Srgb { linear, base, cut }
});
impl Srgb {
    fn encode(&self, v: f64) -> u8 {
        let c = self.base[((v * 4096.) as usize).min(4095)];
        c + u8::from(v >= self.cut[c as usize])
    }
}

#[derive(Clone, Copy)]
struct Span {
    first: usize,
    last: usize,
    left: f64,
    middle: f64,
    right: f64,
}

impl Span {
    fn new(i: usize, src: usize, dst: usize) -> Self {
        let (n, d) = (src as u64, dst as u64);
        if n > d {
            // Boundaries in units of 1/d of a source texel.
            let a = i as u64 * n;
            let b = a + n;
            Self {
                first: (a / d) as usize,
                last: ((b - 1) / d) as usize,
                left: (d - a % d) as f64 / n as f64,
                middle: d as f64 / n as f64,
                right: ((b - 1) % d + 1) as f64 / n as f64,
            }
        } else {
            let x = ((i as f64 + 0.5) * src as f64 / dst as f64 - 0.5).clamp(0., (src - 1) as f64);
            let t = x.fract();
            Self {
                first: x as usize,
                last: x.ceil() as usize,
                left: 1. - t,
                middle: 0.,
                right: t,
            }
        }
    }

    #[inline]
    fn sample(self, get: impl Fn(usize) -> [f64; 3]) -> [f64; 3] {
        let start = get(self.first);
        if self.first == self.last {
            return start;
        }
        let end = get(self.last);
        if self.last == self.first + 1 {
            return std::array::from_fn(|c| start[c] * self.left + end[c] * self.right);
        }
        let mut middle = [0.; 3];
        for i in self.first + 1..self.last {
            let value = get(i);
            for c in 0..3 {
                middle[c] += value[c];
            }
        }
        std::array::from_fn(|c| {
            start[c] * self.left + end[c] * self.right + middle[c] * self.middle
        })
    }
}

pub(crate) struct Source<'a> {
    path: &'a str,
    rough: Option<f32>,
    metal: Option<f32>,
}

pub(crate) fn source(recipe: &TextureRecipe) -> Option<Source<'_>> {
    let TextureRecipe::Mat {
        name,
        path,
        rough,
        metal,
        ..
    } = recipe
    else {
        return None;
    };
    (name == "image_uv").then_some(Source {
        path: path.as_deref().unwrap_or(""),
        rough: *rough,
        metal: *metal,
    })
}

impl Source<'_> {
    /// Failed reads must never be encoded as a successful texture set.
    pub(crate) fn load(&self, size: u32) -> RezeResult<RawMaps> {
        let picture = Picture::load(self.path)?;
        Ok(self.maps(size, Some(picture)))
    }

    /// The infallible raw preview uses the same missing-picture color as projection.
    pub(super) fn preview(&self, size: u32) -> RawMaps {
        self.maps(size, Picture::load(self.path).ok())
    }

    /// Fill each UV square once, preserving sRGB bytes at matching size.
    fn maps(&self, size: u32, picture: Option<Picture>) -> RawMaps {
        let s = size as usize;
        let n = s * s;
        let (albedo_rgb, base) = match picture {
            Some(picture) => (resize(&picture, s), 0.6),
            None => ([255, 0, 255].repeat(n), 0.5),
        };
        // Like a projected picture, this has no relief. Skip the height field.
        let r = self.rough.map_or(base, |r| r + (base - 0.55) * 0.4);
        let orm_rgb = [
            255,
            crate::to_u8(r.clamp(0.03, 0.98)),
            crate::to_u8(self.metal.unwrap_or(0.0)),
        ]
        .repeat(n);
        let normal_rgb = [128, 128, 255].repeat(n);
        let stats = compute_stats(&albedo_rgb, &normal_rgb, &orm_rgb);
        RawMaps {
            albedo_rgb,
            normal_rgb,
            orm_rgb,
            stats,
        }
    }
}

fn resize(p: &Picture, side: usize) -> Vec<u8> {
    let mut out = vec![0; side * side * 3];
    if side == 0 || (p.w, p.h) == (side, side) {
        out.as_chunks_mut::<3>()
            .0
            .par_iter_mut()
            .zip(&p.rgba)
            .with_min_len(16384)
            .for_each(|(dst, &[r, g, b, _])| *dst = [r, g, b]);
        return out;
    }
    let color = &*COLOR;
    // A power-of-two reduction is common for authored artwork. Every
    // output pixel owns a whole rectangle, so stream each input once.
    if p.w.is_multiple_of(side) && p.h.is_multiple_of(side) {
        let (w, h) = (p.w / side, p.h / side);
        let linear = &color.linear;
        let scale = 1.0 / (w * h) as f64;
        out.par_chunks_exact_mut(3 * side)
            .zip(p.rgba.par_chunks_exact(p.w * h))
            .for_each_init(
                || vec![[0.; 3]; side],
                |line, (dst, strip)| {
                    line.fill([0.; 3]);
                    for row in strip.chunks_exact(p.w) {
                        for (dst, block) in line.iter_mut().zip(row.chunks_exact(w)) {
                            let [mut dr, mut dg, mut db] = *dst;
                            for &[r, g, b, _] in block {
                                dr += linear[r as usize];
                                dg += linear[g as usize];
                                db += linear[b as usize];
                            }
                            *dst = [dr, dg, db];
                        }
                    }
                    for (pixel, value) in dst.chunks_exact_mut(3).zip(line.iter()) {
                        pixel.copy_from_slice(&value.map(|v| color.encode(v * scale)));
                    }
                },
            );
        return out;
    }

    let read = |x, y| {
        let [r, g, b, _] = p.rgba[y * p.w + x];
        [r, g, b].map(|v| color.linear[v as usize])
    };
    let columns: Vec<_> = (0..side).map(|x| Span::new(x, p.w, side)).collect();
    // When shrinking only one axis, filter it before enlarging the other.
    // Cache at most the two source rows needed for vertical interpolation.
    // This also bounds the work on very tall or wide pictures.
    let batch = 32;
    let put = |dst: &mut [u8], pixel: [f64; 3]| {
        dst.copy_from_slice(&pixel.map(|v| color.encode(v)));
    };
    out.par_chunks_mut(3 * side * batch)
        .enumerate()
        .for_each(|(block, rows)| {
            let mut reduced = Vec::new();
            let mut last = [usize::MAX; 2];
            let mut pair = [Vec::new(), Vec::new()];
            for (i, row) in rows.chunks_exact_mut(side * 3).enumerate() {
                let y = Span::new(block * batch + i, p.h, side);
                let pixels = row.chunks_exact_mut(3);
                if p.w > side && p.h < side {
                    for sy in y.first..=y.last {
                        let slot = sy % 2;
                        if last[slot] != sy {
                            last[slot] = sy;
                            pair[slot].resize(side, [0.; 3]);
                            for (dst, x) in pair[slot].iter_mut().zip(&columns) {
                                *dst = x.sample(|sx| read(sx, sy));
                            }
                        }
                    }
                    for (i, dst) in pixels.enumerate() {
                        put(dst, y.sample(|sy| pair[sy % 2][i]));
                    }
                } else if p.w == side {
                    for (sx, dst) in pixels.enumerate() {
                        put(dst, y.sample(|sy| read(sx, sy)));
                    }
                } else if p.w < side {
                    reduced.resize(p.w, [0.; 3]);
                    for (sx, dst) in reduced.iter_mut().enumerate() {
                        *dst = y.sample(|sy| read(sx, sy));
                    }
                    for (dst, x) in pixels.zip(&columns) {
                        put(dst, x.sample(|sx| reduced[sx]));
                    }
                } else {
                    for (dst, x) in pixels.zip(&columns) {
                        put(dst, y.sample(|sy| x.sample(|sx| read(sx, sy))));
                    }
                }
            }
        });
    out
}

#[cfg(test)]
#[test]
fn encoding_round_trips_every_byte_and_matches_the_srgb_curve() {
    for (i, &v) in COLOR.linear.iter().enumerate() {
        assert_eq!(COLOR.encode(v), i as u8);
    }
    for i in 0..=65_535 {
        let v = f64::from(i) / 65_535.;
        let srgb = if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1. / 2.4) - 0.055
        };
        assert_eq!(COLOR.encode(v), (255. * srgb).round() as u8, "{v}");
    }
}
