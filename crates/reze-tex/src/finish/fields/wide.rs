//! The sixteen positions are separate lanes in the same noise field.
//! Interpolate in exactly the scalar order. Each lattice coordinate needs
//! a 64-bit product, so hash the low and high eight positions separately.

use super::{noise_far, splitmix64, F, K, LANES};

#[target_feature(enable = "avx512f,avx512dq,avx512vl,avx512bw")]
pub(super) fn sample<const SHARED: bool>(p: &[F; 3], m: f32, oct: u32, seed: u64) -> F {
    use std::arch::x86_64::*;
    const { assert!(LANES == 16); }
    // SAFETY: each unaligned load reads all sixteen values of one F.
    let xyz: [__m512; 3] = p.map(|v| unsafe { _mm512_loadu_ps(v.as_ptr()) });
    let (mut sum, mut all, mut amp, mut freq) = (_mm512_setzero_ps(), 0.0f32, 1.0f32, 1.0 / m);
    for o in 0..oct {
        let mut t = [_mm512_setzero_ps(); 3];
        let mut cell = [_mm512_setzero_si512(); 3];
        let mut within = u16::MAX;
        for k in 0..3 {
            let q = _mm512_mul_ps(xyz[k], _mm512_set1_ps(freq));
            within &= _mm512_cmp_ps_mask::<_CMP_LT_OQ>(_mm512_abs_ps(q), _mm512_set1_ps(1e9));
            let f = _mm512_roundscale_ps::<_MM_FROUND_TO_NEG_INF>(q);
            let d = _mm512_sub_ps(q, f);
            t[k] = _mm512_mul_ps(_mm512_mul_ps(d, d), _mm512_sub_ps(_mm512_set1_ps(3.0), _mm512_add_ps(d, d)));
            cell[k] = _mm512_cvttps_epi32(f);
        }
        let key = seed.wrapping_add(o as u64 * 101);
        let value = if within != u16::MAX {
            let n = noise_far(p, freq, key);
            // SAFETY: noise_far returns one complete F.
            unsafe { _mm512_loadu_ps(n.as_ptr()) }
        } else {
            // Nearby hits at coarse scales often share all eight corners.
            let mut single = SHARED;
            if SHARED {
                for v in cell {
                    let first = _mm512_broadcastd_epi32(_mm512_castsi512_si128(v));
                    single &= _mm512_cmpeq_epi32_mask(first, v) == u16::MAX;
                }
            }
            let mut corners = [_mm512_setzero_ps(); 8];
            if single {
                let start = cell.map(|v| _mm_cvtsi128_si32(_mm512_castsi512_si128(v)) as i64 as u64);
                for (j, c) in corners.iter_mut().enumerate() {
                    let mut h = key;
                    for k in 0..3 {
                        h ^= start[k].wrapping_add(((j >> k) & 1) as u64).wrapping_mul(K[k]);
                    }
                    *c = _mm512_set1_ps((splitmix64(h) >> 40) as f32 / 16_777_216.0);
                }
            } else {
                let mut halves = [[_mm256_setzero_si256(); 8]; 2];
                for (h, out) in halves.iter_mut().enumerate() {
                    let mut side = [[_mm512_setzero_si512(); 2]; 3];
                    for k in 0..3 {
                        let i = if h == 0 { _mm512_castsi512_si256(cell[k]) } else {
                            _mm512_extracti64x4_epi64::<1>(cell[k])
                        };
                        let factor = _mm512_set1_epi64(K[k] as i64);
                        let a = _mm512_mullo_epi64(_mm512_cvtepi32_epi64(i), factor);
                        side[k] = [a, _mm512_add_epi64(a, factor)];
                    }
                    for j in 0..8 {
                        let xy = _mm512_xor_si512(side[0][j & 1], side[1][(j >> 1) & 1]);
                        let z = _mm512_xor_si512(side[2][j >> 2], _mm512_set1_epi64(key as i64));
                        let mut x = _mm512_add_epi64(_mm512_xor_si512(xy, z),
                            _mm512_set1_epi64(0x9E37_79B9_7F4A_7C15u64 as i64));
                        x = _mm512_mullo_epi64(_mm512_xor_si512(x, _mm512_srli_epi64::<30>(x)),
                            _mm512_set1_epi64(0xBF58_476D_1CE4_E5B9u64 as i64));
                        x = _mm512_mullo_epi64(_mm512_xor_si512(x, _mm512_srli_epi64::<27>(x)),
                            _mm512_set1_epi64(0x94D0_49BB_1331_11EBu64 as i64));
                        // The last xor with x >> 31 cannot change the upper 24 bits.
                        out[j] = _mm512_cvtepi64_epi32(_mm512_srli_epi64::<40>(x));
                    }
                }
                for (j, c) in corners.iter_mut().enumerate() {
                    let values = _mm512_inserti64x4::<1>(_mm512_castsi256_si512(halves[0][j]), halves[1][j]);
                    *c = _mm512_mul_ps(_mm512_cvtepi32_ps(values), _mm512_set1_ps(1.0 / 16_777_216.0));
                }
            }
            let blend = |a, b, t| _mm512_add_ps(a, _mm512_mul_ps(_mm512_sub_ps(b, a), t));
            let x = |i: usize| blend(corners[i], corners[i + 1], t[0]);
            blend(blend(x(0), x(2), t[1]), blend(x(4), x(6), t[1]), t[2])
        };
        sum = _mm512_add_ps(sum, _mm512_mul_ps(value, _mm512_set1_ps(amp)));
        all += amp;
        amp *= 0.55;
        freq *= 2.03;
    }
    let mut result = [0.0; LANES];
    // SAFETY: result has room for exactly sixteen floats.
    unsafe { _mm512_storeu_ps(result.as_mut_ptr(), _mm512_div_ps(sum, _mm512_set1_ps(all))); }
    result
}
