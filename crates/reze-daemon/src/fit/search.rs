//! Box-constrained least squares in fractions of each allowed range.
//! One evaluation means one distinct set of overrides, including a failed build.

use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

/// Winners are always ranked at the same resolution. Coarse residuals, when
/// requested, steer the first step only. Weights stay fixed for a linear solve.
#[derive(Default)]
pub struct Reading {
    pub loss: f64,
    pub fine: Vec<f64>,
    pub coarse: Option<Vec<f64>>,
    /// One contiguous block of coarse residuals per view.
    pub blocks: Vec<Range<usize>>,
    pub weights: Vec<f64>,
}

struct Sample {
    x: Vec<f64>,
    y: Reading,
}

impl Sample {
    fn moved(&self, delta: &[f64], scale: f64) -> Vec<f64> {
        self.x
            .iter()
            .zip(delta)
            .map(|(a, b)| (a + scale * b).clamp(0., 1.))
            .collect()
    }

    fn residuals(&self, coarse: bool) -> &[f64] {
        if coarse {
            self.y.coarse.as_deref().unwrap()
        } else {
            &self.y.fine
        }
    }
}

pub struct Solution {
    pub values: Vec<f64>,
    pub loss: f64,
    pub evaluations: usize,
    pub invalid: usize,
    pub uncertainty: Vec<&'static str>,
}

struct Search<'a, F> {
    values: &'a dyn Fn(&[f64]) -> Vec<f64>,
    budget: usize,
    evaluate: F,
    seen: HashSet<Vec<u64>>,
    best: Option<Rc<Sample>>,
    invalid: usize,
    first_error: Option<String>,
}

impl<F: FnMut(&[f64], bool, f64) -> Result<Reading, String>> Search<'_, F> {
    fn remaining(&self) -> usize {
        self.budget - self.seen.len()
    }

    fn try_point(&mut self, x: Vec<f64>, coarse: bool) -> Option<Rc<Sample>> {
        if self.remaining() == 0 {
            return None;
        }
        // Different solver coordinates can round to the very same script.
        let dims = (self.values)(&x);
        let key = dims.iter().map(|v| if *v == 0. { 0 } else { v.to_bits() }).collect();
        if !self.seen.insert(key) {
            return None;
        }
        let cutoff = self.best.as_ref().map_or(f64::INFINITY, |p| p.y.loss);
        let y = match (self.evaluate)(&dims, coarse, cutoff) {
            Ok(y) => y,
            Err(e) => {
                self.invalid += 1;
                self.first_error.get_or_insert(e);
                return None;
            }
        };
        let p = Rc::new(Sample { x, y });
        if p.y.loss < cutoff {
            self.best = Some(p.clone());
        }
        Some(p)
    }

    fn probe(&mut self, base: &Sample, i: usize, step: f64, coarse: bool) -> Option<Rc<Sample>> {
        let mut x = base.x.clone();
        x[i] = (x[i] + step).clamp(0., 1.);
        self.try_point(x, coarse)
    }

    /// Try a joint move, then reuse the same derivatives if the first move
    /// worked. On a miss, cut the step before paying for another Jacobian.
    fn refine(&mut self, base: &Sample, columns: &[Vec<f64>], coarse: bool, radius: f64) {
        let mut from = base;
        let mut next;
        for _ in 0..3 {
            let delta = solve(from, columns, coarse, radius, None);
            if delta.iter().all(|v| v.abs() < 1e-6) || self.remaining() == 0 {
                return;
            }
            let candidate = self.try_point(from.moved(&delta, 1.), coarse);
            if !candidate.as_ref().is_some_and(|p| p.y.loss < from.y.loss) {
                self.try_point(from.moved(&delta, 0.5), coarse);
                return;
            }
            next = candidate.unwrap();
            from = &next;
        }
    }

    /// Starting close to a single bad reference can trap robust descent.
    /// Reuse the coarse derivatives, omitting a view only from the proposal.
    /// Evaluate against *all* the views. Reserve a full fine step and cap
    /// this detour even if the user supplied dozens of images.
    fn consensus(&mut self, columns: &[Vec<f64>]) {
        let anchor = self.best.clone().unwrap();
        let reserve = anchor.x.len() + 1;
        if anchor.y.blocks.len() < 3 || self.remaining() <= reserve {
            return;
        }
        for rows in anchor.y.blocks.iter().take(5) {
            if self.best.as_ref().unwrap().y.loss < TRANSITION_SQ / 3. {
                break;
            }
            let mut from = anchor.clone();
            for _ in 0..2 {
                if self.remaining() <= reserve {
                    return;
                }
                let delta = solve(&from, columns, true, 1., Some(rows));
                let Some(next) = self.try_point(from.moved(&delta, 1.), true) else {
                    break;
                };
                if next.y.loss < anchor.y.loss {
                    break;
                }
                from = next;
            }
        }
    }

    /// A detail can be completely inside the silhouette near the seed. If a
    /// bound brings it into view, bisect toward the seed to avoid jumping
    /// past a narrow improvement. Keep a full fine step in reserve.
    fn explore_flat(&mut self, columns: &[Vec<f64>]) {
        let reserve = columns.len() + 1;
        for (i, col) in columns.iter().enumerate() {
            if col.is_empty() || dot(col, col) >= 1e-10 {
                continue;
            }
            let base = self.best.clone().unwrap();
            if base.y.loss < 1e-12 {
                return;
            }
            let first = if base.x[i] <= 0.5 { 1. } else { 0. };
            for end in [first, 1. - first] {
                let (mut lo, mut hi) = (base.x[i], end);
                let mut point = end;
                for _ in 0..5 {
                    if self.remaining() <= reserve {
                        return;
                    }
                    let Some(trial) = self.probe(&base, i, point - base.x[i], false) else {
                        break;
                    };
                    if trial.y.loss < base.y.loss {
                        break;
                    }
                    if trial.y.fine == base.y.fine {
                        if point == end {
                            break;
                        }
                        lo = point;
                    } else {
                        hi = point;
                    }
                    point = (lo + hi) * 0.5;
                }
                if self.best.as_ref().unwrap().y.loss < base.y.loss {
                    break;
                }
            }
        }
    }
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

// Roughly one pixel on a 330-pixel object. Coarse moves use all views
// without robust weighting, so a poor starting model can still make progress.
const TRANSITION_SQ: f64 = 0.003 * 0.003;

/// Cauchy loss and its derivative with respect to the squared residual.
pub fn robust(error: f64) -> (f64, f64) {
    (
        TRANSITION_SQ * (error / TRANSITION_SQ).ln_1p(),
        TRANSITION_SQ / (TRANSITION_SQ + error),
    )
}

/// Minimize ||r + J d||² with a small diagonal damping term. A bounded
/// coordinate solve lets the other variables compensate for one at a stop.
/// All iterations here use the local model, never another geometry build.
fn solve(base: &Sample, columns: &[Vec<f64>], coarse: bool, radius: f64, skip: Option<&Range<usize>>) -> Vec<f64> {
    let weights = &base.y.weights;
    let mut r = base.residuals(coarse).to_vec();
    let n = base.x.len();
    let mut delta = vec![0.; n];
    let inner = |a: &[f64], b: &[f64]| {
        if a.is_empty() || b.is_empty() {
            0.
        } else if let Some(rows) = skip {
            dot(&a[..rows.start], &b[..rows.start]) + dot(&a[rows.end..], &b[rows.end..])
        } else if coarse {
            dot(a, b)
        } else {
            a.iter().zip(b).zip(weights).map(|((x, y), w)| x * y * w).sum()
        }
    };
    let norm: Vec<f64> = columns.iter().map(|v| inner(v, v)).collect();
    for _ in 0..32 {
        let mut change = 0.0_f64;
        for (i, col) in columns.iter().enumerate() {
            if norm[i] < 1e-10 {
                continue;
            }
            let old = delta[i];
            let lambda = norm[i] * 0.002 + 1e-7;
            let d = (inner(col, &r) + old * lambda) / (norm[i] + lambda);
            delta[i] = (old - d).clamp(-radius.min(base.x[i]), radius.min(1. - base.x[i]));
            let moved = delta[i] - old;
            change = change.max(moved.abs());
            for (y, j) in r.iter_mut().zip(col) {
                *y += j * moved;
            }
        }
        if change < 1e-6 {
            break;
        }
    }
    delta
}

fn derivative(a: &Sample, b: &Sample, i: usize, coarse: bool) -> Vec<f64> {
    let dx = b.x[i] - a.x[i];
    b.residuals(coarse)
        .iter()
        .zip(a.residuals(coarse))
        .map(|(u, v)| (u - v) / dx)
        .collect()
}

/// Inspect signed changes, not just a scalar loss (opposite deviations can have
/// the same loss). Empty columns mean the budget or constraints blocked a test.
fn uncertainty(columns: &[Vec<f64>]) -> Vec<&'static str> {
    let lengths: Vec<_> = columns.iter().map(|c| dot(c, c).sqrt()).collect();
    // Can the other dimensions reproduce this movement? Project it onto
    // their span by successive least-squares corrections. Pairwise correlation
    // alone misses cases like a view that measures only (x + z, y + z).
    let coupled = |i: usize| {
        let mut left = columns[i].clone();
        for _ in 0..8 {
            for (j, c) in columns.iter().enumerate() {
                if j == i || lengths[j] < 1e-5 {
                    continue;
                }
                let scale = dot(&left, c) / lengths[j].powi(2);
                for (r, y) in left.iter_mut().zip(c) {
                    *r -= scale * y;
                }
            }
            if dot(&left, &left) < 0.03 * lengths[i].powi(2) {
                return true;
            }
        }
        false
    };
    columns
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if c.is_empty() {
                "untested"
            } else if lengths[i] < 1e-5 {
                "unobserved"
            } else if coupled(i) {
                "ambiguous"
            } else if lengths[i] < 0.01 {
                "weak"
            } else {
                "observed"
            }
        })
        .collect()
}

/// The callback can defer expensive validity checks until a point beats the
/// supplied cutoff. Only successfully checked points may become the best.
pub fn minimize(
    start: &[f64],
    budget: usize,
    values: impl Fn(&[f64]) -> Vec<f64>,
    evaluate: impl FnMut(&[f64], bool, f64) -> Result<Reading, String>,
) -> Result<Solution, String> {
    if budget < 2 || start.len() == 1 || budget >= start.len() + 2 {
        return search(start, budget, &values, evaluate);
    }
    // A probe per dimension would leave no budget for a joint step. Spend
    // one probe on the line from the seed through the centre of the box.
    // Test the axes closest to their midpoint separately, since that line
    // barely moves them. Nothing in the shared direction is independently
    // measured. Even a very good joint move cannot establish those sizes.
    let mut axes: Vec<_> = (0..start.len()).collect();
    axes.sort_by(|&a, &b| (start[a] - 0.5).abs().total_cmp(&(start[b] - 0.5).abs()));
    let (solo, shared) = axes.split_at(budget.saturating_sub(3));
    let anchor = start[*shared.last().unwrap()];
    let mut seed: Vec<_> = solo.iter().map(|&i| start[i]).collect();
    seed.push(anchor);
    let expand = |point: &[f64]| {
        let mut full = start.to_vec();
        for (&i, &v) in solo.iter().zip(point) {
            full[i] = v;
        }
        let v = point[solo.len()];
        if v != anchor {
            for &i in shared {
                full[i] = if anchor == 0.5 {
                    v
                } else {
                    (0.5 + (v - 0.5) * ((start[i] - 0.5) / (anchor - 0.5))).clamp(0., 1.)
                };
            }
        }
        values(&full)
    };
    let mut result = search(&seed, budget, &expand, evaluate)?;
    let mut status = vec!["untested"; start.len()];
    for (&i, &label) in solo.iter().zip(&result.uncertainty) {
        status[i] = label;
    }
    result.uncertainty = status;
    Ok(result)
}

fn search(
    start: &[f64],
    budget: usize,
    values: &dyn Fn(&[f64]) -> Vec<f64>,
    evaluate: impl FnMut(&[f64], bool, f64) -> Result<Reading, String>,
) -> Result<Solution, String> {
    let n = start.len();
    let mut search = Search {
        values,
        budget,
        evaluate,
        seen: HashSet::new(),
        best: None,
        invalid: 0,
        first_error: None,
    };
    let wide = budget >= n + 2;
    search.try_point(start.to_vec(), wide);
    // A bound, 'expect' or assembly constraint can invalidate the starting
    // model. Try the box centre, then spread probes through the allowed box.
    if search.best.is_none() {
        search.try_point(vec![0.5; n], wide);
        for k in 1..=budget {
            if search.best.is_some() || search.remaining() == 0 {
                break;
            }
            let x = (0..n)
                .map(|i| (0.5 + k as f64 * (i as f64 + 1.5).sqrt()).fract())
                .collect();
            search.try_point(x, wide);
        }
    }
    if search.best.is_none() {
        return Err(format!(
            "no valid model in {} evaluations. First failure: {}",
            search.seen.len(),
            search.first_error.unwrap_or_default()
        ));
    }

    let mut evidence = vec![Vec::new(); n];
    let mut h = 0.12;
    let mut round = 0;
    while search.remaining() > 0 && h >= 0.0003 {
        let base = search.best.clone().unwrap();
        let coarse = wide && round == 0;
        let central = round > 0 && search.remaining() >= 2 * n + 1;
        let mut columns = vec![Vec::new(); n];
        for (i, col) in columns.iter_mut().enumerate() {
            if search.remaining() == 0 || (i > 0 && search.remaining() == 1) {
                break;
            }
            let positive = (base.x[i] <= 0.5) != (round % 2 == 1);
            let d = if positive { h } else { -h };
            let a = search.probe(&base, i, d, coarse);
            let b = if a.is_none() || central {
                search.probe(&base, i, -d, coarse)
            } else {
                None
            };
            if a.is_none() && b.is_none() {
                continue;
            }
            let a = a.as_deref().unwrap_or(&base);
            let b = b.as_deref().unwrap_or(&base);
            *col = derivative(a, b, i, coarse);
            // Use a resolvable displacement, not the last subpixel trial.
            if h >= 0.01 || evidence[i].is_empty() {
                evidence[i] = derivative(a, b, i, false);
            }
        }
        if base.y.loss < 1e-15 && evidence.iter().all(|col| !col.is_empty()) {
            break;
        }
        search.refine(&base, &columns, coarse, (6.0_f64 * h).min(0.75));
        if coarse {
            search.consensus(&columns);
            search.explore_flat(&evidence);
        }
        round += 1;
        h *= 0.42;
    }
    let best = search.best.unwrap();
    Ok(Solution {
        values: values(&best.x),
        loss: best.y.loss,
        evaluations: search.seen.len(),
        invalid: search.invalid,
        uncertainty: uncertainty(&evidence),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(x: &[f64]) -> Vec<f64> {
        x.to_vec()
    }

    fn reading(fine: Vec<f64>, coarse: bool) -> Reading {
        Reading {
            loss: dot(&fine, &fine),
            weights: vec![1.; fine.len()],
            coarse: coarse.then(|| fine.clone()),
            blocks: vec![],
            fine,
        }
    }

    #[test]
    fn joint_step_and_hard_budget() {
        for n in [1, 2, 3, 4, 5, 8, 32, 90] {
            let mut unique = HashSet::new();
            let s = minimize(&[0.2, 0.7, 0.4], n, identity, |x, coarse, _| {
                assert!(unique.insert(x.iter().map(|p| p.to_bits()).collect::<Vec<_>>()));
                assert!(x.iter().all(|v| (0.0..=1.0).contains(v)));
                Ok(reading(vec![x[0] + x[1] - 1., x[0] - x[1] - 0.6], coarse))
            })
            .unwrap();
            assert_eq!(s.evaluations, unique.len());
            assert!(s.evaluations <= n);
            if n == 2 || n == 3 {
                // All three dimensions moved together. This cannot identify
                // the hidden axis, even when the joint proposal helps.
                assert_eq!(s.uncertainty, ["untested"; 3]);
            } else {
                assert_eq!(s.values[2], 0.4);
            }
            if n >= 5 {
                assert!(s.loss < 0.0001, "budget {n}: {:?}", s.values);
                assert_eq!(s.uncertainty, ["observed", "observed", "unobserved"]);
            }
            if n == 1 {
                assert_eq!(s.uncertainty, ["untested"; 3]);
            }
        }
    }

    #[test]
    fn small_budget_can_move_beyond_the_start_away_from_the_midpoint() {
        let target = [0.05, 0.8, 0.95, 0.38];
        let s = minimize(&[0.2, 0.7, 0.8, 0.49], 4, identity, |x, coarse, _| {
            Ok(reading(x.iter().zip(target).map(|(a, b)| a - b).collect(), coarse))
        })
        .unwrap();
        assert_eq!(s.evaluations, 4);
        assert!(s.loss < 1e-5, "{:?}", s.values);
        assert_eq!(s.uncertainty, ["untested", "untested", "untested", "observed"]);
        let mid = minimize(&[0.5; 4], 3, identity, |x, c, _| Ok(reading(vec![x[3] - 0.7], c))).unwrap();
        assert!(mid.loss < 1e-5);
        assert_eq!(mid.uncertainty, ["untested"; 4]);
    }

    #[test]
    fn a_dimension_can_come_into_view_far_from_the_seed() {
        for (initial, target) in [(0.1, 0.82), (0.2, 0.675), (0.15, 0.98)] {
            let s = minimize(&[initial], 24, identity, |x, c, _| {
                Ok(reading(vec![x[0].max(0.65) - target], c))
            })
            .unwrap();
            assert!((s.values[0] - target).abs() < 0.001, "{initial}: {:?}", s.values);
            assert_eq!(s.uncertainty, ["observed"]);
            assert!(s.evaluations <= 24);
        }
    }

    #[test]
    fn bounds_invalid_start_and_ambiguous_axes() {
        let s = minimize(&[0., 0.], 44, identity, |x, coarse, _| {
            if x[0] < 0.1 {
                return Err("part is missing".into());
            }
            Ok(reading(vec![x[0] + x[1] - 2.1], coarse))
        })
        .unwrap();
        assert_eq!(s.values, [1., 1.]);
        assert!(s.invalid >= 1);
        assert_eq!(s.uncertainty, ["ambiguous", "ambiguous"]);
        let err = minimize(&[0.5], 3, identity, |_, _, _| Err("bad model".into()))
            .err()
            .unwrap();
        assert!(err.contains("3 evaluations") && err.contains("bad model"));
    }

    #[test]
    fn three_variables_can_share_two_measurements() {
        let s = minimize(&[0.5; 5], 12, identity, |x, coarse, _| {
            Ok(reading(vec![x[0] + x[2] - 1., x[1] + x[2] - 1., 0.002 * x[3]], coarse))
        })
        .unwrap();
        assert_eq!(
            s.uncertainty,
            ["ambiguous", "ambiguous", "ambiguous", "weak", "unobserved"]
        );
    }

    #[test]
    fn collisions_and_blocked_probes_do_not_cost_extra_builds_or_break_consensus() {
        let mut visits = Vec::new();
        let solution = minimize(
            &[0.25, 0.5],
            32,
            |x| x.iter().map(|v| (v * 10.).round()).collect(),
            |v, coarse, _| {
                assert!(!visits.iter().any(|x| x == v));
                visits.push(v.to_vec());
                if v[1] != 5.0 {
                    return Err("locked joint".into());
                }
                let mut y = reading(vec![v[0] - 8., v[0] - 8., v[0] - 2.], coarse);
                y.blocks = vec![0..1, 1..2, 2..3];
                Ok(y)
            },
        )
        .unwrap();
        assert_eq!(solution.evaluations, visits.len());
        assert_eq!(solution.values[1], 5.);
        assert!(solution.invalid > 0);
        assert_eq!(solution.uncertainty[1], "untested");
    }

    #[test]
    fn coarse_guidance_cannot_replace_a_better_fine_score() {
        let s = minimize(&[0.4], 9, identity, |x, coarse, _| {
            let mut r = reading(vec![x[0] - 0.4], false);
            r.coarse = coarse.then(|| vec![x[0] - 0.8]);
            Ok(r)
        })
        .unwrap();
        assert_eq!(s.values, [0.4]);
    }
}
