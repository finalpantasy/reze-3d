#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Color,
    Normal,
    Arm,
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Color => "color",
            Self::Normal => "normal",
            Self::Arm => "arm",
        }
    }
}

struct Patch {
    jitter: [f32; 2],
    shift: [usize; 2],
}
pub(crate) struct Field {
    patches: Vec<Patch>,
    grid: usize,
    n: usize,
}

impl Field {
    pub(crate) fn new(n: usize, copies: usize, mut seed: u64) -> Self {
        let mut draw = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 32) as usize
        };
        let grid = 2 * copies;
        let jitter = |v: usize| v as f32 / u32::MAX as f32 * 0.4 - 0.2;
        let patches = (0..grid * grid)
            .map(|_| Patch {
                jitter: [jitter(draw()), jitter(draw())],
                shift: [draw() % n, draw() % n],
            })
            .collect();
        Self { patches, grid, n }
    }

    // Periodic patch centers, with compact support. The nearest grid point
    // is at most sqrt(2)*0.7 away even after jitter. Points outside this
    // 3x3 neighborhood are at least 1.3 away, beyond the 1.2 radius.
    fn samples(&self, x: usize, y: usize, mut add: impl FnMut(usize, f32)) {
        let axis = |v: usize| {
            let k = (4 * v + 2 + self.n) / (2 * self.n);
            let offset = (2 * v + 1) as isize - (k * self.n) as isize;
            (k, offset as f32 / self.n as f32)
        };
        let (i, u) = axis(x);
        let (j, v) = axis(y);
        for b in 0..3 {
            for a in 0..3 {
                let col = (i + a + self.grid - 1) % self.grid;
                let row = (j + b + self.grid - 1) % self.grid;
                let p = &self.patches[row * self.grid + col];
                let dx = u + 1. - a as f32 - p.jitter[0];
                let dy = v + 1. - b as f32 - p.jitter[1];
                let t = 1.44 - dx * dx - dy * dy;
                if t > 0. {
                    let source = ((y + p.shift[1]) % self.n) * self.n + (x + p.shift[0]) % self.n;
                    let t2 = t * t;
                    add(source, t2 * t2 * t2);
                }
            }
        }
    }

    pub(crate) fn bake(&self, kind: Kind, input: &[u8]) -> Vec<u8> {
        let side = self.n * self.grid / 2;
        let decode: [f32; 256] = std::array::from_fn(|i| {
            let x = i as f32 / 255.;
            match kind {
                Kind::Color if x <= 0.04045 => x / 12.92,
                Kind::Color => ((x + 0.055) / 1.055).powf(2.4),
                Kind::Normal => x * 2. - 1.,
                Kind::Arm => x,
            }
        });
        let mut out = Vec::with_capacity(side * side * 3);
        for y in 0..side {
            for x in 0..side {
                let mut sum = [0.; 3];
                let mut weight = 0.;
                self.samples(x, y, |index, w| {
                    for c in 0..3 {
                        sum[c] += decode[input[3 * index + c] as usize] * w;
                    }
                    weight += w;
                });
                if kind == Kind::Normal {
                    weight = sum.iter().map(|v| v * v).sum::<f32>().sqrt();
                    if weight < 1e-8 {
                        out.extend([128, 128, 255]);
                        continue;
                    }
                }
                out.extend(sum.map(|v| {
                    let x = v / weight;
                    let encoded = match kind {
                        Kind::Color if x <= 0.0031308 => 12.92 * x,
                        Kind::Color => 1.055 * x.powf(1. / 2.4) - 0.055,
                        Kind::Normal => x * 0.5 + 0.5,
                        Kind::Arm => x,
                    };
                    (encoded * 255.).round() as u8
                }));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Wrap stone footprints over both boundaries of a one-meter source.
    fn gravel(n: usize) -> Vec<u8> {
        let mut pixels = vec![65; n * n * 3];
        let mut s = 7u32;
        let mut draw = || {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            (s >> 8) as usize
        };
        for _ in 0..700 {
            let (x, y, r, tone) = (
                draw() % n,
                draw() % n,
                1 + draw() % 4,
                (85 + draw() % 135) as u8,
            );
            for j in 0..=2 * r {
                for i in 0..=2 * r {
                    if i.abs_diff(r).pow(2) + j.abs_diff(r).pow(2) <= r * r {
                        let k = 3 * (((y + j) % n) * n + (x + i) % n);
                        pixels[k..k + 3].copy_from_slice(&[tone, tone - 5, tone - 14]);
                    }
                }
            }
        }
        pixels
    }

    // Pearson correlation with a cyclic displacement. A plain repeat is 1.
    fn correlation(rgb: &[u8], side: usize, dx: usize, dy: usize) -> f64 {
        let mean = rgb.iter().step_by(3).map(|v| *v as f64).sum::<f64>() / (side * side) as f64;
        let sample = |x: usize, y: usize| rgb[3 * ((y % side) * side + x % side)] as f64 - mean;
        let (mut energy, mut product) = (0., 0.);
        for y in 0..side {
            for x in 0..side {
                let v = sample(x, y);
                energy += v * v;
                product += v * sample(x + dx, y + dy);
            }
        }
        product / energy
    }

    #[test]
    fn gravel_four_meters() {
        let n = 128;
        let side = n * 4;
        let input = gravel(n);
        let mut baseline = Vec::new();
        for y in 0..side {
            let start = 3 * n * (y % n);
            baseline.extend(input[start..start + n * 3].repeat(4));
        }
        let field = Field::new(n, 4, 42);
        let output = field.bake(Kind::Color, &input);
        for (dx, dy) in [(n, 0), (0, n), (n, n), (2 * n, 0), (0, 2 * n)] {
            let before = correlation(&baseline, side, dx, dy);
            let after = correlation(&output, side, dx, dy);
            println!("lag {dx},{dy} px: {before:.4} -> {after:.4}");
            assert!((before - 1.).abs() < 1e-6 && after.abs() < 0.15);
        }
        let sd = |rgb: &[u8]| {
            let values = rgb.iter().step_by(3).map(|v| *v as f64);
            let mean = values.clone().sum::<f64>() / (side * side) as f64;
            (values.map(|v| (v - mean).powi(2)).sum::<f64>() / (side * side) as f64).sqrt()
        };
        println!(
            "red-channel standard deviation {:.2} -> {:.2}",
            sd(&baseline),
            sd(&output)
        );
        assert!(sd(&output) > 0.75 * sd(&baseline));
        // Check periodic continuation of the actual sampler, including odd tile widths.
        for width in [n, 127] {
            let f = Field::new(width, 4, 42);
            let samples = |x, y| {
                let mut v = vec![];
                f.samples(x, y, |i, w| v.push((i, w)));
                v
            };
            for i in 0..width * 4 {
                for (x, y) in [(0, i), (i, 0)] {
                    let a = samples(x, y);
                    let b = samples(x + 4 * width, y + 4 * width);
                    assert!(!a.is_empty());
                    assert_eq!(a.len(), b.len());
                    for ((i, w), (j, z)) in a.into_iter().zip(b) {
                        assert_eq!(i, j);
                        assert!((w - z).abs() < 0.0001);
                    }
                }
            }
        }
    }

    #[test]
    fn registered_maps_and_normals() {
        let field = Field::new(32, 4, 83);
        let normals: Vec<_> = (0..1024)
            .flat_map(|i| {
                if i % 2 == 0 {
                    [201, 80, 218]
                } else {
                    [34, 125, 214]
                }
            })
            .collect();
        let baked = field.bake(Kind::Normal, &normals);
        for p in baked.chunks_exact(3) {
            let length = p
                .iter()
                .map(|v| (*v as f32 / 127.5 - 1.).powi(2))
                .sum::<f32>()
                .sqrt();
            assert!((length - 1.).abs() < 0.007 && p[1] <= 125 && p[2] >= 200);
        }
        assert_eq!(
            field.bake(Kind::Normal, &[128, 128, 255].repeat(1024)),
            [128, 128, 255].repeat(128 * 128)
        );
        let arm = field.bake(Kind::Arm, &[228, 120, 8].repeat(1024));
        assert_eq!(arm, [228, 120, 8].repeat(128 * 128));
        let a = gravel(32);
        assert_eq!(
            field.bake(Kind::Color, &a),
            Field::new(32, 4, 83).bake(Kind::Color, &a)
        );
        assert_ne!(
            field.bake(Kind::Color, &a),
            Field::new(32, 4, 84).bake(Kind::Color, &a)
        );
    }
}
