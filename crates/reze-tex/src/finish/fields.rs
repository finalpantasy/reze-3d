//! Shade in the original hit order. The first point asking for a field
//! evaluates it for sixteen positions, without changing any float operations.
//! Nested looks, tails and machines without the vector kernel shade singly.

use super::{fbm3, V};
#[cfg(test)]
use super::lerp;
#[cfg(any(target_arch = "x86_64", test))]
use super::splitmix64;
#[cfg(target_arch = "x86_64")]
mod wide;
use std::cell::OnceCell;

const LANES: usize = 16;
type F = [f32; LANES];
type Kernel = fn(&[F; 3], f32, u32, u64) -> F;

pub(super) fn kernel() -> Option<Kernel> {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx512f") && is_x86_feature_detected!("avx512dq")
            && is_x86_feature_detected!("avx512vl") && is_x86_feature_detected!("avx512bw")
        {
            // SAFETY: every required instruction set was checked above.
            return Some(|p, m, oct, seed| unsafe {
                if m >= 0.05 {
                    wide::sample::<true>(p, m, oct, seed)
                } else {
                    wide::sample::<false>(p, m, oct, seed)
                }
            });
        }
    }
    None
}

const START: u64 = 7000;
const STEP: u64 = 977;

pub(super) fn seed(layer: usize) -> u64 {
    START + layer as u64 * STEP
}

// Each layer assigns a different seed to each of its fields. Also check
// the projection, spacing and octave count so reuse cannot change the
// answer if a new effect uses one seed at two scales.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Projection {
    World,
    Scratch,
    Run(f32),
}

impl Projection {
    fn apply(self, p: V) -> V {
        match self {
            Self::World => p,
            Self::Scratch => [p[0] * 14.0 + p[1] * 6.0, p[1], p[2] * 14.0 - p[1] * 6.0],
            Self::Run(y) => [p[0], p[1] * y, p[2]],
        }
    }
}

type Field = OnceCell<((Projection, f32, u32), F)>;

struct Packet {
    kernel: Kernel,
    xyz: [F; 3],
    fields: [[Field; 6]; 8],
}

#[derive(Clone, Copy)]
pub(super) struct At<'a> {
    pub p: V,
    /// Only where paint is gone is asked for, as past the edge of an island.
    pub mask_only: bool,
    batch: Option<(&'a Packet, usize)>,
}

impl At<'_> {
    pub fn single(p: V) -> Self {
        Self { p, batch: None, mask_only: false }
    }

    pub fn grouped(self) -> bool {
        self.batch.is_some()
    }

    /// Ten positions immediately above this point for the rust run.
    /// All share x and z. Leave the short-circuit scalar loop to machines
    /// without the packet kernel, including the last few hits in a strip.
    pub fn column(self, height: f32, seed: u64) -> Option<[f32; 10]> {
        let (group, _) = self.batch?;
        let [x, y, z] = self.p;
        let mut up = [y; LANES];
        for (i, v) in up[..10].iter_mut().enumerate() {
            *v += height * ((i + 1) as f32 / 10.5);
        }
        let cloud = (group.kernel)(&[[x; LANES], up, [z; LANES]], 0.035, 3, seed);
        Some(std::array::from_fn(|i| cloud[i]))
    }

    #[inline]
    pub fn field(self, m: f32, oct: u32, seed: u64) -> f32 {
        self.project(Projection::World, m, oct, seed)
    }

    #[inline]
    pub fn project(self, plane: Projection, m: f32, oct: u32, seed: u64) -> f32 {
        if let Some((batch, i)) = self.batch {
            let key = seed.wrapping_sub(START);
            if let Some(cell) = batch.fields.get((key / STEP) as usize)
                .and_then(|row| row.get((key % STEP) as usize))
            {
                let spec = (plane, m, oct);
                let (saved, values) = cell.get_or_init(|| {
                    let xyz = &batch.xyz;
                    let result = if plane == Projection::World {
                        (batch.kernel)(xyz, m, oct, seed)
                    } else {
                        let coords: [V; LANES] = std::array::from_fn(|i|
                            plane.apply([xyz[0][i], xyz[1][i], xyz[2][i]]));
                        (batch.kernel)(&[0, 1, 2].map(|axis| coords.map(|p| p[axis])), m, oct, seed)
                    };
                    (spec, result)
                });
                if *saved == spec { return values[i]; }
            }
        }
        fbm3(plane.apply(self.p), m, oct, seed)
    }
}

pub(super) fn visit(
    kernel: Option<Kernel>, mut points: impl Iterator<Item = (usize, u32, V, V)>,
    mut shade: impl FnMut(usize, u32, At<'_>, V),
) {
    if let Some(kernel) = kernel {
        let mut block = [(0, 0, [0.0; 3], [0.0; 3]); LANES];
        loop {
            for i in 0..LANES {
                let Some(point) = points.next() else {
                    for &(j, tri, p, n) in &block[..i] { shade(j, tri, At::single(p), n); }
                    return;
                };
                block[i] = point;
            }
            let batch = Packet {
                kernel,
                xyz: [0, 1, 2].map(|axis| block.map(|(_, _, p, _)| p[axis])),
                fields: Default::default(),
            };
            for (i, &(j, tri, p, n)) in block.iter().enumerate() {
                shade(j, tri, At { p, batch: Some((&batch, i)), mask_only: false }, n);
            }
        }
    }
    for (j, tri, p, n) in points { shade(j, tri, At::single(p), n); }
}

#[cfg(any(target_arch = "x86_64", test))]
const K: [u64; 3] = [0xD6E8_FEB8_6659_FD93, 0xA5A3_564E_27F8_862D, 0x9E6C_63D0_876A_68E5];

#[cfg(test)]
/// `finish::noise3` for each lane.
#[inline(always)]
fn noise(p: &[F; 3], freq: f32, seed: u64) -> F {
    let mut far = false;
    // the place inside the cell, and the cell's two sides, on each axis
    let mut t = [[0.0f32; LANES]; 3];
    let mut side = [[[0u64; LANES]; 2]; 3];
    for k in 0..3 {
        let mut cell = [0i32; LANES];
        for l in 0..LANES {
            let x = p[k][l] * freq;
            far |= !(x.abs() < 1e9);
            let i = x as i32;
            let i = i.wrapping_sub((i as f32 > x) as i32);
            let r = x - i as f32;
            t[k][l] = r * r * (3.0 - 2.0 * r);
            cell[l] = i;
        }
        for l in 0..LANES {
            let a = (cell[l] as i64 as u64).wrapping_mul(K[k]);
            side[k][0][l] = a;
            side[k][1][l] = a.wrapping_add(K[k]);
        }
    }
    if far {
        return noise_far(p, freq, seed);
    }
    // the eight corners: bit 0 is x, bit 1 is y, bit 2 is z
    let mut c = [[0.0f32; LANES]; 8];
    for (i, c) in c.iter_mut().enumerate() {
        let [x, y, z] = [&side[0][i & 1], &side[1][i >> 1 & 1], &side[2][i >> 2]];
        let mut h = [0u32; LANES];
        for l in 0..LANES {
            h[l] = (splitmix64(seed ^ x[l] ^ y[l] ^ z[l]) >> 40) as u32;
        }
        for l in 0..LANES {
            c[l] = h[l] as i32 as f32 / 16_777_216.0;
        }
    }
    let mut out = [0.0; LANES];
    for l in 0..LANES {
        let x = |i: usize| lerp(c[i][l], c[i + 1][l], t[0][l]);
        out[l] = lerp(lerp(x(0), x(2), t[1][l]), lerp(x(4), x(6), t[1][l]), t[2][l]);
    }
    out
}

#[cfg(any(target_arch = "x86_64", test))]
/// The same for cells whose number does not fit in 32 bits.
#[cold]
#[inline(never)]
fn noise_far(p: &[F; 3], freq: f32, seed: u64) -> F {
    std::array::from_fn(|l| super::noise3([p[0][l], p[1][l], p[2][l]].map(|x| x * freq), seed))
}

#[cfg(test)]
#[inline(always)]
pub(super) fn fbm_any(p: &[F; 3], m: f32, oct: u32, seed: u64) -> F {
    let (mut sum, mut all, mut amp, mut freq) = ([0.0; LANES], 0.0, 1.0, 1.0 / m);
    for o in 0..oct {
        let n = noise(p, freq, seed.wrapping_add(o as u64 * 101));
        for l in 0..LANES {
            sum[l] += n[l] * amp;
        }
        all += amp;
        amp *= 0.55;
        freq *= 2.03;
    }
    sum.map(|s| s / all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_corners_and_cell_crossings_match_for_complete_packets_and_tails() {
        for m in [0.0035_f32, 0.049, 0.05, 0.13, 1.0] {
            for edge in [-2.0 * m, -m, 0.0, m, 2.0 * m] {
                let points = (0..LANES * 3 + 9).map(|i| {
                    let x = match i / LANES {
                        0 => edge,
                        1 => edge + (i % LANES) as f32 * (m * 0.0003),
                        _ => [edge.next_down(), edge, edge.next_up()][i % 3],
                    };
                    (i, 0, [x, -0.25 * m, 0.5 * m], [0.0; 3])
                });
                let mut count = 0;
                visit(Some(kernel().unwrap_or(fbm_any)), points, |i, _, at, _| {
                    assert_eq!(count, i);
                    assert_eq!(at.grouped(), i < LANES * 3);
                    for (oct, s) in [(1, seed(0)), (5, seed(3) + 1)] {
                        let expected = fbm3(at.p, m, oct, s);
                        assert_eq!(at.field(m, oct, s).to_bits(), expected.to_bits());
                    }
                    count += 1;
                });
                assert_eq!(count, LANES * 3 + 9);
            }
        }
    }

    #[test]
    fn same_bits_for_negative_far_and_wrapping_coordinates() {
        let run = kernel().unwrap_or(fbm_any);
        for n in 0..1024 {
            let xyz = [0, 1, 2].map(|k| std::array::from_fn(|i| {
                let v = splitmix64(n * 48 + i as u64 * 3 + k);
                match (n % 64, i) {
                    (0, 8) => -1.25e9,
                    (1, 5) => 40_000_000.0,
                    (_, 0) => 0.0,
                    (_, 3) => -1.0,
                    _ => (v >> 41) as f32 / 8157.0 - 503.0,
                }
            }));
            let (m, oct, seed) = (0.0035 + (n % 11) as f32 * 0.01, (n % 5) as u32 + 1, u64::MAX - n);
            let got = run(&xyz, m, oct, seed);
            for i in 0..LANES {
                let want = fbm3(xyz.map(|a| a[i]), m, oct, seed);
                assert_eq!(got[i].to_bits(), want.to_bits());
            }
        }
    }

    #[test]
    fn rust_runs_match_ten_independent_samples_and_scalar_tails() {
        let points = (0..1051).map(|i| (i, 0,
            [(i as f32 * 0.021).cos(), i as f32 * -0.00037, (i as f32 * 0.01).sin()], [0., 0., 1.]));
        let mut count = 0;
        let out = super::super::Edges::new(vec![([-1., 0., 1.], [1., 0., 1.])], 0.03);
        visit(Some(kernel().unwrap_or(fbm_any)), points, |_, _, at, n| {
            let a = super::super::effects::run_down(&out, at, n, 0.6, seed(2) + 2);
            let b = super::super::effects::run_down(&out, At::single(at.p), n, 0.6, seed(2) + 2);
            assert_eq!(a.to_bits(), b.to_bits());
            if let Some(samples) = at.column(0.517, seed(2)) {
                count += 1;
                for (i, sample) in samples.into_iter().enumerate() {
                    let mut p = at.p;
                    p[1] += 0.517 * ((i + 1) as f32 / 10.5);
                    assert_eq!(sample.to_bits(), fbm3(p, 0.035, 3, seed(2)).to_bits());
                }
            }
        });
        assert_eq!(count, 1040);
    }

    #[test]
    fn spacing_and_projection_are_part_of_the_key() {
        let points = (0..LANES).map(|i| (i, 0, [i as f32 * 0.037, -0.5, 2.4], [0.0; 3]));
        visit(Some(kernel().unwrap_or(fbm_any)), points, |_, _, at, _| {
            for seed in [seed(1), seed(5) + 5, seed(1) + 6, seed(8), 2] {
                for (m, oct, warp) in [(0.01, 4, Projection::World), (0.03, 4, Projection::World),
                    (0.01, 3, Projection::World), (0.01, 4, Projection::Run(0.05))] {
                    assert_eq!(at.project(warp, m, oct, seed).to_bits(),
                        fbm3(warp.apply(at.p), m, oct, seed).to_bits());
                }
            }
        });
    }
}
