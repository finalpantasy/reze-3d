//! What the scans of a library give worn paint: leaks, dust and hairline scratches. A scan gives
//! the shape; the fine grain laid over it by `worn` stays our own.
use super::{cross, dot, fbm3, norm, sm, sub, V};
use crate::mask::{flat, Gray};
use crate::noise::splitmix64;

/// One leak: where it starts, on which side, how wide and long, how strong.
pub(super) struct Run {
    pub at: V,
    pub n: V,
    pub wide: f32,
    pub long: f32,
    pub ink: f32,
    /// 0 to 1: which part of the streak scan it takes.
    pub turn: f32,
}

pub(super) struct Scans {
    leak: Gray,
    /// For each row of the leak: where its mark begins and ends, and the box it lies in.
    rows: Vec<(f32, f32)>,
    span: (usize, usize),
    streaks: Gray,
    dust: Gray,
    mean: f32,
    spread: f32,
    scratches: [Gray; 2],
}

fn shift(seed: u64, k: u64) -> f32 {
    (splitmix64(seed ^ k.wrapping_mul(0x9E37_79B9)) >> 40) as f32 / 16_777_216.0
}

impl Scans {
    /// Made-up scans, so that a test reaches the leaks on a machine that has no library.
    #[cfg(test)]
    pub fn tiny() -> Scans {
        let g = || Gray { w: 4, h: 4, v: vec![0.5; 16] };
        Scans { leak: g(), rows: vec![(0.0, 1.0); 4], span: (0, 3), streaks: g(), dust: g(), mean: 0.5, spread: 0.1, scratches: [g(), g()] }
    }


    /// All five, or none: half of them would change the look without saying so.
    pub fn load() -> Option<Scans> {
        if crate::worn_scans_missing().is_some() {
            return None;
        }
        let [a, b, c, d, e] = crate::WORN_SCANS;
        let leak = Gray::load(a, "mask").ok()?.halve();
        let rows: Vec<(f32, f32)> = leak.v.chunks(leak.w).map(|row| {
            let first = row.iter().position(|v| *v > 0.2);
            let last = row.iter().rposition(|v| *v > 0.2);
            match (first, last) {
                (Some(a), Some(b)) if b > a + 2 => (a as f32 / leak.w as f32, b as f32 / leak.w as f32),
                _ => (0.0, 0.0),
            }
        }).collect();
        let top = rows.iter().position(|r| r.1 > 0.0)?;
        let low = rows.iter().rposition(|r| r.1 > 0.0)?;
        let mut dust = Gray::load(c, "mask").ok()?.halve().halve().halve();
        dust = dust.halve();
        // the middle value, not the average: as much of a face is to lie under dust as under damp
        let mut sorted = dust.v.clone();
        sorted.sort_unstable_by(f32::total_cmp);
        let mean = sorted[sorted.len() / 2];
        let spread = (dust.v.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / dust.v.len() as f32).sqrt().max(0.01);
        Some(Scans {
            leak,
            rows,
            span: (top, low),
            streaks: Gray::load(b, "rough").ok()?.halve(),
            dust,
            mean,
            spread,
            scratches: [Gray::load(d, "mask").ok()?, Gray::load(e, "mask").ok()?],
        })
    }

    /// The leak here, and its darker middle.
    pub fn leak(&self, p: V, n: V, runs: &[Run], seed: u64) -> (f32, f32) {
        let (mut all, mut heart) = (0.0f32, 0.0f32);
        for r in runs {
            let d = sub(p, r.at);
            if dot(n, r.n) < 0.6 || dot(d, r.n).abs() > 0.012 {
                continue;
            }
            let t = (r.at[1] - p[1]) / r.long;
            if !(-0.05..1.0).contains(&t) {
                continue;
            }
            // water sways a little and frays the sides
            let sway = (fbm3([r.turn, p[1], 0.0], 0.05, 2, seed + 61) - 0.5) * 0.016 * sm(0.0, 0.3, t);
            let across = dot(d, norm(cross([0.0, 1.0, 0.0], r.n))) + sway;
            let half = 0.5 * r.wide * (1.1 - 0.85 * sm(0.0, 0.85, t)) * sm(-0.09, 0.05, t).sqrt();
            let u = across / half.max(1e-5);
            if u.abs() > 1.6 {
                continue;
            }
            // the grain of the one scanned leak, row by row, so that its own taper does not show
            let row = self.span.0 + (t.max(0.0) * 0.9 * (self.span.1 - self.span.0) as f32) as usize + (self.span.1 - self.span.0) / 20;
            let (a, b) = self.rows[row.min(self.rows.len() - 1)];
            let grain = self.leak.at((a + b) * 0.5 + u.clamp(-1.0, 1.0) * (b - a) * 0.45, (row as f32 + 0.5) / self.leak.h as f32);
            // the thin dark lines of the streak scan are where more has run
            let line = 1.0 - sm(0.04, 0.12, self.streaks.at(across / 0.45 + r.turn, -p[1] / 0.45 + r.turn * 3.0));
            let soft = 1.0 - sm(0.25, 1.25, u.abs() + (grain - 0.6) * 0.5 - line * 0.25);
            let fade = sm(-0.05, 0.03, t) * (1.0 - t).powf(0.75);
            // faint where it is wide, and further down it breaks up
            let gaps = 1.0 - sm(0.15, 0.8, t) * sm(-0.08, 0.14, fbm3(p, 0.012, 3, seed + 62) - 0.5) * 0.85;
            let ink = r.ink * fade * soft * (0.45 + 0.55 * grain + 0.8 * line) * (0.7 + 0.3 * sm(0.0, 0.4, t)) * gaps;
            all = all.max(ink.min(1.0));
            let middle = 1.0 - sm(0.05, 0.65, u.abs() + (grain - 0.6) * 0.4);
            heart = heart.max(r.ink * r.ink * middle * (1.0 - t.max(0.0)).powf(1.3) * sm(-0.05, 0.02, t) * (0.35 + 0.65 * grain + 0.5 * line).min(1.0));
        }
        (all, heart)
    }

    /// Above zero dust, below damp: patches 10 to 30 cm with smaller ones in them.
    pub fn dust(&self, p: V, n: V, seed: u64) -> f32 {
        let [x, y] = flat(p, n);
        // drawn out up and down, as rain leaves them
        let read = |size: f32, k: u64| (self.dust.at(x / size + shift(seed, k), y / (size * 2.2) + shift(seed, k + 1)) - self.mean) / self.spread;
        (read(1.1, 71) * 0.42 + read(0.55, 73) * 0.24).clamp(-1.0, 1.0)
    }

    /// Hairlines, few and broken.
    pub fn hair(&self, p: V, n: V, seed: u64) -> f32 {
        let [x, y] = flat(p, n);
        let few = sm(0.50, 0.66, fbm3(p, 0.05, 2, seed + 81));
        if few <= 0.0 {
            return 0.0;
        }
        let a = self.scratches[0].at(x / 0.42 + shift(seed, 83), y / 0.42 + shift(seed, 84));
        let (s, c) = (0.7 + shift(seed, 85)).sin_cos();
        let b = self.scratches[1].at((x * c - y * s) / 0.36 + shift(seed, 86), (x * s + y * c) / 0.36 + shift(seed, 87));
        sm(0.10, 0.40, a).max(sm(0.12, 0.45, b) * 0.7) * few
    }
}

#[cfg(test)]
mod loaded {
    /// Says in its output how many scans the tests of this run could read (run with --nocapture).
    #[test]
    fn say_how_many_scans_loaded() {
        let all = crate::WORN_SCANS.len();
        let found = if super::Scans::load().is_some() { all } else { 0 };
        eprintln!("worn scans loaded: {found} of {all}");
        assert_eq!(found == 0, crate::worn_scans_missing().is_some(), "listed but not readable");
    }
}
