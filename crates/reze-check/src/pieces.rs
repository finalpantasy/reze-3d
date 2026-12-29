//! How many loose pieces some triangles make, for `# expect PART: pieces N`.

use glam::DVec3;

use crate::load::Soup;
use crate::solid::{corner_key, find, tris_near, Solid};
use std::collections::HashMap;

/// Pieces that share corners, come within the distance that holds what nothing moves apart
/// ([`crate::Options::fixed_gap`], 0.5 mm) or lie one inside another count as one.
pub fn pieces(tris: &[[DVec3; 3]]) -> usize {
    // As on load, a sliver without area has no surface to hold by.
    let real = |t: &[DVec3; 3]| (t[1] - t[0]).cross(t[2] - t[0]).length_squared() > 1e-24;
    // The same hair more as check allows for rounded numbers.
    let gap = crate::Options::default().fixed_gap + 5e-5;
    if !tris.is_empty() && tris.iter().all(real) && connected(tris, gap) {
        return 1;
    }
    let tris: Vec<_> = tris.iter().copied().filter(real).collect();
    if tris.is_empty() {
        return 0;
    }
    let soup = Soup {
        part: vec![0; tris.len()],
        tris,
    };
    crate::loose::count(&Solid::new(&soup), gap)
}

#[derive(Clone, Copy)]
struct Bounds {
    lo: DVec3,
    hi: DVec3,
}

impl Bounds {
    fn apart(self, other: Self, gap: f64) -> bool {
        (self.lo - other.hi).max(other.lo - self.hi).max_element() > gap
    }
}

struct Component<'a> {
    root: u32,
    bounds: Bounds,
    triangles: &'a [usize],
}

impl Component<'_> {
    fn touches(
        &self,
        other: &Self,
        tris: &[[DVec3; 3]],
        boxes: &[Bounds],
        gap: f64,
        work: &mut usize,
    ) -> Option<bool> {
        *work = work.checked_sub(self.triangles.len())?;
        for &t in self.triangles {
            if boxes[t].apart(other.bounds, gap) {
                continue;
            }
            for &u in other.triangles {
                *work = work.checked_sub(1)?;
                // The full tree can visit the pair in either order.
                if !boxes[t].apart(boxes[u], gap)
                    && tris_near(&tris[t], &tris[u], gap)
                    && tris_near(&tris[u], &tris[t], gap)
                {
                    return Some(true);
                }
            }
        }
        Some(false)
    }
}

/// Prove one connected assembly without building the general collision tree.
/// Failure means unknown. A buried object may have no surface contact at all.
fn connected(tris: &[[DVec3; 3]], gap: f64) -> bool {
    let mut up: Vec<_> = (0..tris.len() as u32).collect();
    let mut corners = HashMap::with_capacity(tris.len());
    let mut boxes = Vec::with_capacity(tris.len());
    let mut scale = 1.0f64;
    for (i, tri) in tris.iter().enumerate() {
        let mut bounds = Bounds {
            lo: tri[0],
            hi: tri[0],
        };
        for &p in tri {
            let other = *corners.entry(corner_key(p)).or_insert(i as u32);
            let (a, b) = (find(&mut up, i as u32), find(&mut up, other));
            up[a.max(b) as usize] = a.min(b);
            bounds.lo = bounds.lo.min(p);
            bounds.hi = bounds.hi.max(p);
            scale = scale.max(p.abs().max_element());
        }
        boxes.push(bounds);
    }
    drop(corners);

    // Gather faces connected at shared corners, using the same keys as Solid.
    for i in 0..up.len() {
        up[i] = find(&mut up, i as u32);
    }
    let mut order: Vec<_> = (0..tris.len()).collect();
    order.sort_unstable_by_key(|&i| up[i]);
    let mut parts = Vec::new();
    for triangles in order.chunk_by(|&i, &j| up[i] == up[j]) {
        let root = up[triangles[0]];
        let mut bounds = boxes[triangles[0]];
        for &i in triangles {
            bounds.lo = bounds.lo.min(boxes[i].lo);
            bounds.hi = bounds.hi.max(boxes[i].hi);
        }
        parts.push(Component {
            root,
            bounds,
            triangles,
        });
    }

    // Leave borderline contacts to the original tree, whose center/extent
    // tests may round differently. Bound work on deeply overlapping meshes.
    let gap = gap - 32. * f64::EPSILON * scale;
    if gap <= 0. {
        return false;
    }
    let mut work = tris.len().saturating_mul(64);
    let mut remaining = parts.len();
    parts.sort_unstable_by(|a, b| a.bounds.lo.x.total_cmp(&b.bounds.lo.x));
    for (i, a) in parts.iter().enumerate() {
        for b in &parts[i + 1..] {
            if b.bounds.lo.x - a.bounds.hi.x > gap {
                break;
            }
            if work == 0 {
                return false;
            }
            work -= 1;
            if a.bounds.apart(b.bounds, gap) {
                continue;
            }
            let (x, y) = (find(&mut up, a.root), find(&mut up, b.root));
            if x == y {
                continue;
            }
            let Some(touch) = a.touches(b, tris, &boxes, gap, &mut work) else {
                return false;
            };
            if touch {
                up[x.max(y) as usize] = x.min(y);
                remaining -= 1;
                if remaining == 1 {
                    return true;
                }
            }
        }
    }
    remaining == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(shift: DVec3) -> [DVec3; 3] {
        [shift, shift + DVec3::X, shift + DVec3::Y]
    }

    fn gap() -> f64 {
        crate::Options::default().fixed_gap + 5e-5
    }

    #[test]
    fn connected_by_shared_corners_crossings_and_indirect_contact() {
        let mut tris = vec![sheet(DVec3::ZERO), sheet(DVec3::X)];
        tris.push(sheet(DVec3::Z * 0.0009));
        tris.push(sheet(DVec3::Z * 0.00045));
        tris.push([
            DVec3::new(0.4, 0.2, -1.),
            DVec3::new(0.4, 0.2, 1.),
            DVec3::new(0.4, 2., 0.),
        ]);
        for _ in 0..tris.len() {
            assert!(connected(&tris, gap()));
            assert_eq!(pieces(&tris), 1);
            tris.rotate_left(1);
        }
    }

    #[test]
    fn loose_faces_and_degenerate_geometry_do_not_connect() {
        let mut tris = vec![sheet(DVec3::ZERO), sheet(DVec3::new(0.8, 0.8, 0.))];
        assert!(!connected(&tris, gap()));
        assert_eq!(pieces(&tris), 2);
        let line = [DVec3::ZERO, DVec3::ONE, DVec3::ZERO];
        tris.push(line);
        assert_eq!(pieces(&tris), 2);
        assert_eq!(pieces(&[line]), 0);
        assert_eq!(pieces(&[]), 0);
    }

    #[test]
    fn containment_and_rounding_boundaries_use_the_full_count() {
        let (a, b, c, d) = (DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::Z);
        let mut tris = vec![[a, c, b], [a, b, d], [a, d, c], [b, c, d]];
        tris.push(sheet(DVec3::splat(1.)).map(|p| p * 0.1));
        assert!(!connected(&tris, gap()));
        assert_eq!(pieces(&tris), 1);
        for delta in [-1e-9, 0., 1e-9] {
            let sheets = [sheet(a), sheet(d * (gap() + delta))];
            assert_eq!(pieces(&sheets), if delta > 0. { 2 } else { 1 });
        }
    }

    #[test]
    fn many_disconnected_surfaces_still_count_every_island() {
        let tris: Vec<_> = (0..200)
            .map(|i| sheet(DVec3::Y * (2. * i as f64)))
            .collect();
        assert_eq!(pieces(&tris), 200);
    }

    #[test]
    #[ignore = "set REZE_PIECES_GLB to an absolute path to a static GLB"]
    fn count_paired_timings() {
        use std::time::Instant;
        let path = std::env::var("REZE_PIECES_GLB").unwrap();
        let model = crate::load::load(&std::fs::read(path).unwrap()).unwrap();
        let mut parts = vec![Vec::new(); model.part_names.len()];
        for soup in &model.soups {
            for (&t, &id) in soup.tris.iter().zip(&soup.part) {
                if (t[1] - t[0]).cross(t[2] - t[0]).length_squared() > 1e-24 {
                    parts[id as usize].push(t);
                }
            }
        }
        for (name, tris) in model
            .part_names
            .iter()
            .zip(&parts)
            .filter(|(_, t)| !t.is_empty())
        {
            let mut before = Vec::new();
            let mut after = Vec::new();
            for i in 0..=11 {
                let start = Instant::now();
                let soup = Soup {
                    part: vec![0; tris.len()],
                    tris: tris.clone(),
                };
                let full = 1 + crate::loose::islands(&[&Solid::new(&soup)], gap()).len();
                let old = start.elapsed();
                let start = Instant::now();
                let count = pieces(tris);
                let new = start.elapsed();
                assert_eq!(count, full, "{name}");
                if i > 0 {
                    before.push(old);
                    after.push(new);
                }
            }
            before.sort_unstable();
            after.sort_unstable();
            eprintln!(
                "{name}, {} triangles, median full {:?}, count only {:?}",
                tris.len(),
                before[5],
                after[5]
            );
        }
    }
}
