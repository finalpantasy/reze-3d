//! Evaluate only the noise that can reach a visible part of the layer.
//! All contributing samples retain their original order and precision.
use super::{fbm3, noise3, scale, sm, At, Edges, Projection, V};

// An interpolated lattice value lies between zero and one. After two
// octaves, bound the rest by their full amplitude. Leave more than 64
// float epsilons for interpolation and summation at the cutoff. The
// bound only decides whether to skip a zero response, never its color.
#[inline]
fn field<const N: u32>(at: At<'_>, m: f32, seed: u64, below: impl FnOnce(f32) -> bool) -> Option<f32> {
    // A full packet already amortizes the last octaves over all sixteen points.
    if at.grouped() { return Some(at.field(m, N, seed)); }
    let p = at.p;
    let (mut sum, mut amp, mut freq) = (0.0, 1.0, 1.0 / m);
    let (mut all, mut remaining, mut weight) = (0.0, 0.0, 1.0);
    for i in 0..N {
        all += weight;
        if i >= 2 { remaining += weight; }
        weight *= 0.55;
    }
    for o in 0..2 {
        sum += noise3(scale(p, freq), seed.wrapping_add(o * 101)) * amp;
        amp *= 0.55;
        freq *= 2.03;
    }
    if below((sum + remaining) / all + 0.00001) { return None; }
    for o in 2..N {
        sum += noise3(scale(p, freq), seed.wrapping_add(o as u64 * 101)) * amp;
        amp *= 0.55;
        freq *= 2.03;
    }
    Some(sum / all)
}

#[inline]
pub(super) fn wear(at: At<'_>, edge: f32, a: f32, seed: u64, solid: bool) -> f32 {
    let edge_term = if edge > 0.0 { edge.powf(1.6) * (0.6 + a) } else { 0.0 };
    let threshold = 0.88 - 0.25 * a;
    // Bare stone, brick and wood chip at the edge only.
    let patch = if solid { None } else {
        field::<5>(at, 0.09, seed + 1, |upper| upper - threshold + 0.12501 <= 0.0)
    };
    let no_chip = |chips: f32| {
        edge_term + (chips - 0.5) * 2.4 <= 0.95 &&
            patch.is_none_or(|v| v - threshold + (chips - 0.5) * 0.25 <= 0.0)
    };
    // The second field contributes at most a half.
    let coarse = field::<4>(at, 0.012, seed, |v| no_chip(v * 0.5 + 0.50001));
    let mut k = 0.0;
    if let Some(c) = coarse.filter(|v| !no_chip(v * 0.5 + 0.50001)) {
        let chips = c * 0.5 + at.field(0.0035, 3, seed + 5) * 0.5;
        k = sm(0.95, 1.05, edge_term + (chips - 0.5) * 2.4);
        if let Some(v) = patch {
            k = k.max(sm(0.0, 0.015, v - threshold + (chips - 0.5) * 0.25));
        }
    }
    if solid || k >= a * 0.7 + 0.00001 { return k; }
    // Long thin scratches. Sample the broken line only on the stroke.
    let st = at.project(Projection::Scratch, 0.05, 2, seed + 2);
    let stroke = 1.0 - sm(0.0, 0.012, (st - 0.5).abs());
    if stroke == 0.0 { return k; }
    let scratch = stroke * sm(0.55, 0.7, at.field(0.1, 2, seed + 3));
    k.max(scratch * a * 0.7)
}

/// Stain opacity and the fine variation in its color. The caller still
/// applies the ambient occlusion change even when no color is deposited.
#[inline]
pub(super) fn dirt(at: At<'_>, n: V, hollow: f32, low: f32, ao: f32, scanned: bool, a: f32, seed: u64) -> (f32, f32) {
    let ao_weight = if scanned { 0.45 } else { 1.4 };
    let bottom = 0.85 - 0.8 * a;
    let base = hollow * 0.9 + low.powi(3) * 0.7;
    let shadow = (1.0 - ao) * ao_weight;
    let underside = (-n[1]).max(0.0) * 0.3;
    let strong = |big: f32| base + (big - 0.5) * 0.7 + shadow;
    let value = |big, fine| strong(big) + (fine - 0.5) * 0.7 + underside;
    let Some(big) = field::<5>(at, 0.16, seed, |v| value(v, 1.00001) <= bottom) else { return (0.0, 0.0) };
    if value(big, 1.00001) <= bottom { return (0.0, 0.0); }
    let fine = at.field(0.008, 3, seed + 1);
    let k = sm(bottom, 1.35 - 0.8 * a, value(big, fine)) * (0.55 + 0.45 * sm(0.3, 0.7, fine));
    (k, fine)
}

/// Narrow columns under an edge or a rusty spot. A farther spot has a
/// smaller maximum contribution than a nearer one.
pub(super) fn run_down(out: &Edges, at: At<'_>, n: V, a: f32, seed: u64) -> f32 {
    if n[1].abs() > 0.7 { return 0.0; }
    let column = at.project(Projection::Run(0.05), 0.011, 3, seed);
    let thread = sm(0.5, 0.68, column);
    if thread <= 0.0 { return 0.0; }
    let long = 0.08 + 0.45 * at.project(Projection::Run(0.0), 0.05, 2, seed + 1);
    let mut best = 0.0f32;
    let bias = (a - 0.5) * 0.12;
    let column = at.column(long, seed + 2);
    for i in 1..=10 {
        let t = i as f32 / 10.5;
        let weight = 1.0 - t * t;
        if best > weight + 0.00001 { break; }
        let o = [at.p[0], at.p[1] + long * t, at.p[2]];
        let cloud = column.as_ref().map_or_else(|| fbm3(o, 0.035, 3, seed + 2), |v| v[i - 1]);
        // Even a point right on the edge adds at most 0.16.
        if cloud + 0.16 + bias <= 0.66 { continue; }
        let spot = cloud + out.near(o).max(0.0) * 0.16 + bias;
        best = best.max(sm(0.66, 0.76, spot) * weight);
    }
    best * thread
}

#[cfg(test)]
mod tests {
    use super::*;

    // Reference forms evaluate every octave, segment query and downstream sample.
    fn wear_all(p: V, edge: f32, a: f32, seed: u64, solid: bool) -> f32 {
        let chips = fbm3(p, 0.012, 4, seed) * 0.5 + fbm3(p, 0.0035, 3, seed + 5) * 0.5;
        let patch = fbm3(p, 0.09, 5, seed + 1);
        let st = fbm3([p[0] * 14.0 + p[1] * 6.0, p[1], p[2] * 14.0 - p[1] * 6.0], 0.05, 2, seed + 2);
        let scratch = (1.0 - sm(0.0, 0.012, (st - 0.5).abs())) * sm(0.55, 0.7, fbm3(p, 0.1, 2, seed + 3));
        let rim = sm(0.95, 1.05, edge.powf(1.6) * (0.6 + a) + (chips - 0.5) * 2.4);
        let face = sm(0.0, 0.015, patch - (0.88 - 0.25 * a) + (chips - 0.5) * 0.25);
        if solid { rim } else { rim.max(face).max(scratch * a * 0.7) }
    }

    fn run_all(out: &Edges, p: V, n: V, a: f32, seed: u64) -> f32 {
        if n[1].abs() > 0.7 { return 0.0; }
        let column = fbm3([p[0], p[1] * 0.05, p[2]], 0.011, 3, seed);
        let thread = sm(0.5, 0.68, column);
        let long = 0.08 + 0.45 * fbm3([p[0], 0.0, p[2]], 0.05, 2, seed + 1);
        let mut best = 0.0f32;
        for i in 1..=10 {
            let t = i as f32 / 10.5;
            let o = [p[0], p[1] + long * t, p[2]];
            let spot = fbm3(o, 0.035, 3, seed + 2) + out.near(o).max(0.0) * 0.16 + (a - 0.5) * 0.12;
            best = best.max(sm(0.66, 0.76, spot) * (1.0 - t * t));
        }
        best * thread
    }

    #[test]
    fn layer_skips_preserve_every_contributing_sample() {
        let out = Edges::new(vec![([-0.4, 0.25, 0.0], [0.4, 0.25, 0.0]),
            ([0.05, -0.5, 0.1], [0.05, 0.5, 0.1])], 0.04);
        let mut mixed = [0; 3];
        for i in 0..12_000u64 {
            let v = |salt| (crate::noise::splitmix64(i * 13 + salt) >> 40) as f32 / 16_777_216.0;
            let p = [v(0) - 0.5, v(1) - 0.5, if i % 2 == 0 { 0.0 } else { v(2) * 0.2 }];
            let n = [0.0, v(3) * 2.0 - 1.0, v(4)];
            let (low, ao, hollow) = (v(5), v(6), v(7).powi(4));
            let edge = if i % 3 == 0 { 0.0 } else { v(8) };
            let a = [0.0, 0.17, 0.33, 1.0, v(9)][i as usize % 5];
            let seed = 7000 + (i % 12) * 977;
            let scanned = i % 7 < 3;
            let chipped = wear(At::single(p), edge, a, seed, scanned);
            assert_eq!(chipped.to_bits(), wear_all(p, edge, a, seed, scanned).to_bits());
            let (k, fine) = dirt(At::single(p), n, hollow, low, ao, scanned, a, seed);
            let big = fbm3(p, 0.16, 5, seed);
            let reference = fbm3(p, 0.008, 3, seed + 1);
            let value = hollow * 0.9 + low.powi(3) * 0.7 + (big - 0.5) * 0.7
                + (1.0 - ao) * if scanned { 0.45 } else { 1.4 }
                + (reference - 0.5) * 0.7 + (-n[1]).max(0.0) * 0.3;
            let wanted = sm(0.85 - 0.8 * a, 1.35 - 0.8 * a, value) * (0.55 + 0.45 * sm(0.3, 0.7, reference));
            assert_eq!(k.to_bits(), wanted.to_bits());
            if k != 0.0 { assert_eq!(fine.to_bits(), reference.to_bits()); }
            let stain = run_down(&out, At::single(p), n, a, seed);
            assert_eq!(stain.to_bits(), run_all(&out, p, n, a, seed).to_bits());
            for (count, value) in mixed.iter_mut().zip([chipped, k, stain]) {
                if value > 0.0 && value < 1.0 { *count += 1; }
            }
        }
        assert!(mixed.into_iter().all(|n| n > 100), "{mixed:?}");
    }
}
