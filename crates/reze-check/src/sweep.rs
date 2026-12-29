//! A spinning part looks the same all the way round, so its turned outline stands in for it:
//! flat boxes of (place along the axis, distance to the axis). Whatever stays clear of the
//! outline is clear of the part at every angle, and only the rest needs the full test.

use glam::DVec3;

use crate::hit::{ring_box, ring_tri};
use crate::solid::{grow_tree, kids, Node, Solid};

pub struct Outline {
    pub at: DVec3,
    pub dir: DVec3,
    nodes: Vec<Node>,
}

/// Boxes are rounded outward to this, so that copies around the axis fall together.
const STEP: f64 = 5e-4;
// grow_tree halves the leaf count; a valid u32 tree needs at most 33
// pending entries. Keep explicit fallback if a future tree exceeds this.
const NEAR_STACK_CAP: usize = 64;

impl Outline {
    pub fn new(s: &Solid, at: DVec3, dir: DVec3) -> Outline {
        let mut flat: Vec<[i64; 4]> = s
            .tris
            .iter()
            .map(|t| {
                let r = ring_tri(t, at, dir);
                let (lo, hi) = (|v: f64| ((v - 1e-7) / STEP).floor() as i64, |v: f64| ((v + 1e-7) / STEP).ceil() as i64);
                [lo(r.0), hi(r.1), lo(r.2), hi(r.3)]
            })
            .collect();
        flat.sort_unstable();
        flat.dedup();
        let tris: Vec<[DVec3; 3]> = flat
            .iter()
            .map(|c| {
                let c = c.map(|v| v as f64 * STEP);
                let (lo, hi) = (DVec3::new(c[0], c[2], 0.0), DVec3::new(c[1], c[3], 0.0));
                [lo, hi, lo]
            })
            .collect();
        Outline { at, dir, nodes: if tris.is_empty() { Vec::new() } else { grow_tree(&tris).1 } }
    }

    /// Can a box (low along, high along, low across, high across) come within `gap` of the part?
    fn near(&self, r: (f64, f64, f64, f64), gap: f64) -> bool {
        let (mid, half) = (((r.0 + r.1) / 2.0, (r.2 + r.3) / 2.0), ((r.1 - r.0) / 2.0 + gap, (r.3 - r.2) / 2.0 + gap));
        let mut stack = vec![0u32];
        while let Some(k) = stack.pop() {
            let n = &self.nodes[k as usize];
            if (n.mid.x - mid.0).abs() > n.half.x + half.0 || (n.mid.y - mid.1).abs() > n.half.y + half.1 {
                continue;
            }
            if n.count == 1 {
                return true;
            }
            let (l, r) = kids(&self.nodes, k);
            stack.extend([l, r]);
        }
        false
    }

    // One fixed local stack per sift. Every query resets the logical length;
    // early returns leave stale slots but none are read by the next query.
    fn near_fixed(&self, r: (f64, f64, f64, f64), gap: f64, stack: &mut [u32; NEAR_STACK_CAP], cap: usize) -> Option<bool> {
        if cap == 0 || cap > NEAR_STACK_CAP { return None; }
        let (mid, half) = (((r.0 + r.1) / 2.0, (r.2 + r.3) / 2.0), ((r.1 - r.0) / 2.0 + gap, (r.3 - r.2) / 2.0 + gap));
        stack[0] = 0;
        let mut len = 1usize;
        while len > 0 {
            len -= 1;
            let k = stack[len];
            let n = &self.nodes[k as usize];
            if (n.mid.x - mid.0).abs() > n.half.x + half.0 || (n.mid.y - mid.1).abs() > n.half.y + half.1 {
                continue;
            }
            if n.count == 1 {
                return Some(true);
            }
            let (l, r) = kids(&self.nodes, k);
            // len <= NEAR_STACK_CAP by induction. Match extend([l, r])
            // followed by pop: right before left. Overflow is not clear.
            if len + 2 > cap { return None; }
            stack[len] = l;
            stack[len + 1] = r;
            len += 2;
        }
        Some(false)
    }

    fn near_with_stack(&self, r: (f64, f64, f64, f64), gap: f64, stack: &mut [u32; NEAR_STACK_CAP], cap: usize) -> bool {
        self.near_fixed(r, gap, stack, cap).unwrap_or_else(|| self.near(r, gap))
    }

    /// The nodes of `other` that may meet the part. `slack` is how far a node can still move
    /// toward the outline; `at` and `dir` are the axis seen from `other`.
    pub fn sift(&self, other: &Solid, from: &[u32], at: DVec3, dir: DVec3, slack: impl Fn(&Node) -> f64) -> Vec<u32> {
        let mut out = Vec::new();
        let mut stack = from.to_vec();
        let mut near_stack = [0u32; NEAR_STACK_CAP];
        while let Some(k) = stack.pop() {
            let n = &other.nodes[k as usize];
            let gap = slack(n);
            let r = if n.count == 1 {
                ring_tri(&other.tris[n.start as usize], at, dir)
            } else {
                let (along, half, across, wide) = ring_box(n, at, dir);
                (along - half, along + half, across - wide, across + wide)
            };
            if !gap.is_finite() {
                out.push(k);
            } else if self.near_with_stack(r, gap, &mut near_stack, NEAR_STACK_CAP) {
                if n.count == 1 || gap > n.radius {
                    out.push(k);
                } else {
                    let (l, r) = kids(&other.nodes, k);
                    stack.extend([l, r]);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod fixed_stack_tests {
    use super::*;

    fn outline() -> Outline {
        let tris = (0..65).map(|i| {
            let x = i as f64 * 0.25;
            let lo = DVec3::new(x, 0.25, 0.0);
            let hi = DVec3::new(x + 0.125, 0.5, 0.0);
            [lo, hi, lo]
        }).collect::<Vec<_>>();
        Outline { at: DVec3::ZERO, dir: DVec3::X, nodes: grow_tree(&tris).1 }
    }

    #[test]
    fn fixed_near_resets_stale_stack_and_falls_back_on_cap() {
        let o = outline();
        let mut stack = [u32::MAX; NEAR_STACK_CAP];
        let hit = (16.0, 16.1, 0.25, 0.5);
        let miss = (-10.0, -9.0, 0.25, 0.5);
        assert_eq!(o.near_fixed(hit, 0.0, &mut stack, NEAR_STACK_CAP), Some(true));
        stack.fill(u32::MAX);
        assert_eq!(o.near_fixed(miss, 0.0, &mut stack, NEAR_STACK_CAP), Some(false));
        for i in -8..280 {
            let x = i as f64 * 0.0625;
            let r = (x, x + 0.07, 0.27, 0.45);
            for gap in [-0.01, -0.0, 0.0, 1e-7, 0.01, 0.3] {
                assert_eq!(o.near_fixed(r, gap, &mut stack, NEAR_STACK_CAP), Some(o.near(r, gap)));
            }
        }
        for cap in [0, 1, NEAR_STACK_CAP + 1] {
            assert_eq!(o.near_fixed(hit, 0.0, &mut stack, cap), None);
            assert_eq!(o.near_with_stack(hit, 0.0, &mut stack, cap), o.near(hit, 0.0));
            assert_eq!(o.near_with_stack(miss, 0.0, &mut stack, cap), o.near(miss, 0.0));
        }
    }

    fn sift_reference(outline: &Outline, other: &Solid, from: &[u32], at: DVec3, dir: DVec3, slack: impl Fn(&Node) -> f64) -> Vec<u32> {
        let mut out = Vec::new();
        let mut stack = from.to_vec();
        while let Some(k) = stack.pop() {
            let n = &other.nodes[k as usize];
            let gap = slack(n);
            let r = if n.count == 1 {
                ring_tri(&other.tris[n.start as usize], at, dir)
            } else {
                let (along, half, across, wide) = ring_box(n, at, dir);
                (along - half, along + half, across - wide, across + wide)
            };
            if !gap.is_finite() {
                out.push(k);
            } else if outline.near(r, gap) {
                if n.count == 1 || gap > n.radius {
                    out.push(k);
                } else {
                    let (l, r) = kids(&other.nodes, k);
                    stack.extend([l, r]);
                }
            }
        }
        out
    }

    #[test]
    fn fixed_sift_preserves_exact_survivor_order_and_slack_calls() {
        let o = outline();
        let tris = (0..129).map(|i| {
            let x = i as f64 * 0.125;
            [DVec3::new(x, 0.25, 0.0), DVec3::new(x + 0.1, 0.3, 0.0), DVec3::new(x + 0.05, 0.4, 0.0)]
        }).collect::<Vec<_>>();
        let solid = crate::solid::surface(tris);
        let roots = [0u32, 1];
        for gap in [0.0, 0.001, 0.1, f64::INFINITY, f64::NAN] {
            let old_calls = std::cell::Cell::new(0usize);
            let new_calls = std::cell::Cell::new(0usize);
            let old = sift_reference(&o, &solid, &roots, DVec3::ZERO, DVec3::X, |_| {
                old_calls.set(old_calls.get() + 1); gap
            });
            let got = o.sift(&solid, &roots, DVec3::ZERO, DVec3::X, |_| {
                new_calls.set(new_calls.get() + 1); gap
            });
            assert_eq!(got, old);
            assert_eq!(new_calls.get(), old_calls.get());
        }
    }
}
