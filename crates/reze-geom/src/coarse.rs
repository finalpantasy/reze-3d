//! Tells when a bend has waves that the triangles are too coarse to show.
//!
//! Splitting looks at how far an edge strays, and small ripples stray little. They then come out as a
//! maze of facets. Here every triangle is held against the way the formulas turn the surface under it.

use glam::DVec3;
use rayon::prelude::*;
use reze_types::{MeshData, RezeResult};
use std::cell::Cell;

use crate::bend_split::automatic;
use crate::carry::turn;
use crate::formula::warp_owned;

/// Triangles looked at, spread over the whole shape.
const LOOK: usize = 4096;
/// Cosine of the angle from which a triangle no longer follows the surface, 15 degrees.
const OFF: f64 = 0.966;
/// Share of the area that has to be off. A kink puts a few triangles off, however fine they are.
const SHARE: f64 = 0.15;

/// Triangles a shape may get to show waves nobody gave a detail for.
const MOST: usize = 40_000;

/// Bends by the formulas. Waves that come out too coarse are tried again with finer triangles, unless
/// the detail was given by hand; `coarse` gets the edge length to ask for if they still are.
pub(crate) fn warp(
    m: MeshData,
    axes: [Option<&str>; 3],
    max_edge: Option<f64>,
    max_bend: Option<f64>,
    enough: Option<usize>,
    crease_deg: f64,
    coarse: &Cell<Option<f64>>,
) -> RezeResult<MeshData> {
    let free = max_edge.is_none() && max_bend.is_none() && enough.is_none() && m.indices.len() < MOST;
    let before = free.then(|| m.clone());
    let out = warp_owned(m, axes, max_edge, max_bend, enough, crease_deg, coarse)?;
    let (Some(before), Some(_)) = (before, coarse.get()) else { return Ok(out) };
    for part in [4.0, 16.0] {
        let told = Cell::new(None);
        let finer = warp_owned(before.clone(), axes, None, Some(automatic(&before) / part), Some(MOST), crease_deg, &told)?;
        if finer.indices.len() > MOST {
            break;
        }
        if told.get().is_none() {
            coarse.set(None);
            return Ok(finer);
        }
    }
    Ok(out)
}

fn corners(m: &MeshData, t: [u32; 3]) -> [DVec3; 3] {
    t.map(|i| DVec3::from_array(m.positions[i as usize].map(f64::from)))
}

/// How long edges may be to show the waves of `bend`, in meters, or `None` if `bent` shows them.
/// `rest` has the same triangles before the bend; `flip` when the bend turned them over.
pub(crate) fn wanted_edge(
    rest: &MeshData,
    bent: &[[f32; 3]],
    bend: impl Fn([f64; 3]) -> [f64; 3] + Sync,
    flip: bool,
) -> Option<f64> {
    let step = rest.indices.len().div_ceil(LOOK).max(1);
    let off: Vec<(f64, Option<f64>)> = rest
        .indices
        .par_iter()
        .step_by(step)
        .filter_map(|t| {
            let p = corners(rest, *t);
            let cross = (p[1] - p[0]).cross(p[2] - p[0]);
            let (n, mid) = (cross.normalize_or_zero(), (p[0] + p[1] + p[2]) / 3.0);
            let far = p.iter().copied().max_by(|a, b| a.distance(mid).total_cmp(&b.distance(mid)))?;
            // the numbers of a needle are too rough to tell which way it faces
            if cross.length() < 2e-3 * far.distance_squared(mid) {
                return None;
            }
            let truth = |p: DVec3| turn(&bend, p, flip, false).map(|t| t.normal(n));
            let q = t.map(|i| DVec3::from_array(bent[i as usize].map(f64::from)));
            let face = (q[1] - q[0]).cross(q[2] - q[0]).normalize_or_zero() * if flip { -1.0 } else { 1.0 };
            let here = truth(mid)?;
            if face == DVec3::ZERO || face.dot(here) > OFF {
                return Some((cross.length(), None));
            }
            // shorter and shorter, until the surface hardly turns along it
            let mut reach = far - mid;
            for _ in 0..12 {
                let same = |k: i32| truth(mid + reach * (f64::from(k) / 4.0)).is_some_and(|n| n.dot(here) > OFF);
                if (1..=4).all(same) {
                    break;
                }
                reach *= 0.5;
            }
            Some((cross.length(), Some(reach.length())))
        })
        .collect();
    let all: f64 = off.iter().map(|o| o.0).sum();
    let mut edges: Vec<(f64, f64)> = off.iter().filter_map(|(area, e)| Some((e.as_ref().copied()?, *area))).collect();
    let bad: f64 = edges.iter().map(|e| e.1).sum();
    if bad <= SHARE * all {
        return None;
    }
    // the middle one by area
    edges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut sum = 0.0;
    edges.iter().find(|e| {
        sum += e.1;
        sum * 2.0 >= bad
    }).map(|e| e.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plate that lies askew, so its edges cross the ripples at an angle.
    fn plate() -> MeshData {
        let mut m = crate::primitives::make_box(0.13, 0.09, 0.003, [1; 3]).unwrap();
        let (s, c) = 0.5f32.sin_cos();
        for v in m.positions.iter_mut().chain(&mut m.normals) {
            *v = [v[0] * c - v[1] * s, v[0] * s + v[1] * c, v[2]];
        }
        m
    }

    fn bent(formula: &str, max_edge: Option<f64>) -> (usize, Option<f64>) {
        let coarse = Cell::new(None);
        let out = warp(plate(), [None, None, Some(formula)], max_edge, None, None, 38.0, &coarse).unwrap();
        (out.indices.len(), coarse.get())
    }

    #[test]
    fn ripples_get_the_triangles_they_need_or_a_message() {
        let ripples = "z + 5*x*x + 0.0007*cos(x/0.0076*2*pi)";
        let first = Cell::new(None);
        warp_owned(plate(), [None, None, Some(ripples)], None, None, None, 38.0, &first).unwrap();
        assert!(first.get().is_some(), "the usual detail should be too coarse here");
        let (count, told) = bent(ripples, None);
        assert!(told.is_none() && count <= MOST, "{count} {told:?}");
        // too fine to do unasked
        let fine = "z + 0.00005*cos(x/0.0005*2*pi)";
        let edge = bent(fine, None).1.expect("a message");
        assert!((0.00002..0.0003).contains(&edge), "{edge}");
        // a detail given by hand is kept, with a message
        assert!(bent(ripples, Some(0.01)).1.is_some());
    }

    #[test]
    fn plain_bends_and_kinks_say_nothing() {
        for f in ["z + 5*x*x", "z + 0.5*abs(x)", "z", "z + 0.01*sin(x*40)"] {
            assert_eq!(bent(f, None).1, None, "{f}");
        }
    }
}
