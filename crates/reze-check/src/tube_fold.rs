//! Proper self-crossings in rigid meshes. GLB does not retain the sweep path.
use crate::solid::{kids, Node, Pile, Solid, MIXED};
use crate::Finding;
use glam::DVec3;

// Match the micrometer precision of the checker's welded corners.
const EPS: f64 = 1e-6;

// Clip one triangle to the plane of the other. Requiring area on both
// sides excludes coplanar faces and contacts along a point or an edge.
fn cut(t: &[DVec3; 3], plane: &[DVec3; 3]) -> Option<[DVec3; 2]> {
    let n = (plane[1] - plane[0]).cross(plane[2] - plane[0]);
    let d0 = (t[0] - plane[0]).dot(n);
    let d1 = (t[1] - plane[0]).dot(n);
    let d2 = (t[2] - plane[0]).dot(n);
    // tol = EPS * n.length() >= 0, so a triangle entirely on one side cannot straddle.
    if (d0 >= 0.0 && d1 >= 0.0 && d2 >= 0.0) || (d0 <= 0.0 && d1 <= 0.0 && d2 <= 0.0) {
        return None;
    }
    let d = [d0, d1, d2];
    let tol = EPS * n.length();
    let i = d.iter().position(|&v| v < -tol)?;
    let j = d.iter().position(|&v| v > tol)?;
    let k = 3 - i - j;
    let cross = |a: usize, b: usize| t[a].lerp(t[b], d[a] / (d[a] - d[b]));
    Some([cross(i, j), cross(if d[k] < 0.0 { j } else { i }, k)])
}

#[inline]
fn shares_edge(a: &[u32; 3], b: &[u32; 3]) -> bool {
    let m0 = (a[0] == b[0]) || (a[0] == b[1]) || (a[0] == b[2]);
    let m1 = (a[1] == b[0]) || (a[1] == b[1]) || (a[1] == b[2]);
    if m0 && m1 {
        return true;
    }
    if !m0 && !m1 {
        return false;
    }
    (a[2] == b[0]) || (a[2] == b[1]) || (a[2] == b[2])
}

/// Overlaps this shallow are let through between parts too (`Options::tol`).
const SHALLOW: f64 = 5e-4;

/// One face only just pokes through the other, as where a simplified stone
/// has a triangle 0.3 mm under its neighbor. In a fine mesh every face is
/// small, so a shallow crossing must also be shallow for the size of the face.
fn grazes(a: &[DVec3; 3], b: &[DVec3; 3]) -> bool {
    let pokes = |t: &[DVec3; 3], plane: &[DVec3; 3]| {
        let n = (plane[1] - plane[0]).cross(plane[2] - plane[0]).normalize_or_zero();
        let d = t.map(|p| (p - plane[0]).dot(n));
        let depth = d.iter().copied().fold(0.0, f64::max).min(-d.iter().copied().fold(0.0, f64::min));
        let longest = (0..3).map(|i| t[i].distance(t[(i + 1) % 3])).fold(0.0, f64::max);
        let height = (t[1] - t[0]).cross(t[2] - t[0]).length() / longest;
        depth < SHALLOW && depth < 0.05 * height
    };
    pokes(a, b) || pokes(b, a)
}

fn crossing(a: &[DVec3; 3], b: &[DVec3; 3]) -> Option<DVec3> {
    // Both cuts lie on the same line. Find the common segment, if any.
    let [p, q] = cut(a, b)?;
    let [r, s] = cut(b, a)?;
    let dir = (q - p).try_normalize()?;
    let (x, y) = ((r - p).dot(dir), (s - p).dot(dir));
    let lo = x.min(y).max(0.0);
    let hi = x.max(y).min(p.distance(q));
    (hi - lo > EPS).then(|| p + dir * ((hi + lo) * 0.5))
}

// Every triangle in a fan touches the same point, so ordinary boxes can
// overlap all the way to the leaves. Try a separator through that point.
// The first faces only propose a plane. Every corner must confirm it.
fn fan_separated(s: &Solid, x: &Node, y: &Node) -> bool {
    let faces = |n: &Node| &s.tris[n.start as usize..(n.start + n.count) as usize];
    let (a, b) = (faces(x), faces(y));
    let Some(&hub) = a[0].iter().find(|p| b[0].contains(p)) else {
        return false;
    };
    let ray = |t: &[DVec3; 3]| {
        t.iter()
            .map(|p| *p - hub)
            .sum::<DVec3>()
            .normalize_or_zero()
    };
    let normal = (ray(&a[0]) - ray(&b[0])).normalize_or_zero();
    let positive = |tris: &[[DVec3; 3]], n: DVec3| {
        tris.iter()
            .flatten()
            .all(|&p| p == hub || (p - hub).dot(n) > EPS)
    };
    positive(a, normal) && positive(b, -normal)
}

/// Which closed shell each face belongs to, [`MIXED`] for a surface with a rim.
/// A [`Solid`] piece also joins shells that share only a corner, such as a
/// pipe whose end cap is centered on the middle of its flange, and those are
/// two bodies sunk into each other. Here only an edge between two faces joins.
fn closed_shells(s: &Solid) -> Vec<u32> {
    fn root(up: &mut [u32], mut i: u32) -> u32 {
        while up[i as usize] != i {
            up[i as usize] = up[up[i as usize] as usize];
            i = up[i as usize];
        }
        i
    }
    let mut edges: Vec<(u32, u32, u32, i32)> = Vec::with_capacity(s.corner.len() * 3);
    for (i, c) in s.corner.iter().enumerate() {
        for (a, b) in [(c[0], c[1]), (c[1], c[2]), (c[2], c[0])] {
            if a != b {
                edges.push((a.min(b), a.max(b), i as u32, if a < b { 1 } else { -1 }));
            }
        }
    }
    edges.sort_unstable();
    let same = |a: &(u32, u32, u32, i32), b: &(u32, u32, u32, i32)| (a.0, a.1) == (b.0, b.1);
    let mut up: Vec<u32> = (0..s.corner.len() as u32).collect();
    for e in edges.chunk_by(same).filter(|e| e.len() == 2) {
        let (a, b) = (root(&mut up, e[0].2), root(&mut up, e[1].2));
        up[a.max(b) as usize] = a.min(b);
    }
    // Closed: along every edge a shell runs one way as often as the other.
    let mut open = vec![false; up.len()];
    for e in edges.chunk_by(same) {
        for x in e {
            let r = root(&mut up, x.2);
            let sum: i32 = e.iter().filter(|y| root(&mut up, y.2) == r).map(|y| y.3).sum();
            open[r as usize] |= sum != 0;
        }
    }
    (0..up.len() as u32)
        .map(|i| {
            let r = root(&mut up, i);
            if open[r as usize] { MIXED } else { r }
        })
        .collect()
}

const STACK_CAP: usize = 128;

pub(super) fn check(solids: &[Solid], names: &[String]) -> Vec<Finding> {
    scan_parallel(solids, names)
}

fn build_part_end(s: &Solid, single_part: bool) -> Vec<u32> {
    if single_part {
        return Vec::new();
    }
    // Each node is a contiguous run. Mark the end of each same-part
    // range once so whole branches can be retired after a warning.
    let mut end = vec![s.part.len() as u32; s.part.len()];
    for k in (1..s.part.len()).rev() {
        end[k - 1] = if s.part[k - 1] == s.part[k] {
            end[k]
        } else {
            k as u32
        };
    }
    end
}

#[inline]
fn part_of_node(s: &Solid, end: &[u32], n: &Node, single_part: bool) -> u32 {
    if single_part {
        return 0;
    }
    let k = n.start as usize;
    if n.start + n.count <= end[k] {
        s.part[k]
    } else {
        MIXED
    }
}

fn scan_parallel(solids: &[Solid], names: &[String]) -> Vec<Finding> {
    use rayon::prelude::*;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    use std::sync::OnceLock;

    if names.len() <= 1 && solids.iter().all(|s| s.tris.len() < 4096) {
        return scan(solids, names, || {});
    }
    let single_part = names.len() <= 1;
    // The first job that found each part, 0 once an earlier solid did. A job only gives way to
    // those before it, and jobs go in the order one thread would: the finding is always the same.
    let found: Vec<AtomicU32> = (0..names.len().max(1)).map(|_| AtomicU32::new(u32::MAX)).collect();
    let soonest = AtomicU32::new(u32::MAX);
    let mut out = Vec::new();

    for s in solids.iter().filter(|s| !s.is_empty()) {
        if single_part && soonest.load(Relaxed) == 0 {
            break;
        }
        let end = build_part_end(s, single_part);
        let shells: OnceLock<Vec<u32>> = OnceLock::new();

        // Small solids stay sequential with zero rayon overhead.
        let mut jobs: Vec<(u32, u32)> = vec![(0, 0)];
        if s.tris.len() >= 4096 {
            for _ in 0..8 {
                if jobs.len() >= 256 {
                    break;
                }
                let mut next = Vec::with_capacity(jobs.len() * 3);
                let mut split_any = false;
                for (i, j) in jobs {
                    let (x, y) = (&s.nodes[i as usize], &s.nodes[j as usize]);
                    let d = (x.mid - y.mid).abs();
                    let h = x.half + y.half;
                    if (x.piece != MIXED && y.piece != MIXED && x.piece != y.piece)
                        || d.cmpgt(h).any()
                        || (d + h).min_element() == 0.0
                    {
                        continue;
                    }
                    if i == j {
                        if x.count > 1 {
                            let (l, r) = kids(&s.nodes, i);
                            next.extend([(l, l), (l, r), (r, r)]);
                            split_any = true;
                        }
                    } else if x.count.max(y.count) > 64 {
                        if x.count >= y.count {
                            let (l, r) = kids(&s.nodes, i);
                            next.extend([(r, j), (l, j)]);
                        } else {
                            let (l, r) = kids(&s.nodes, j);
                            next.extend([(i, r), (i, l)]);
                        }
                        split_any = true;
                    } else {
                        next.push((i, j));
                    }
                }
                jobs = next;
                if !split_any {
                    break;
                }
            }
        }

        let hits: Vec<(usize, DVec3)> = jobs
            .par_iter()
            .enumerate()
            .flat_map_iter(|(job, &root)| {
                let job = job as u32 + 1;
                let mut local_hits = Vec::new();
                let mut stack = Pile::<_, STACK_CAP>::of(&[root]);
                while let Some((i, j)) = stack.pop() {
                    let (x, y) = (&s.nodes[i as usize], &s.nodes[j as usize]);
                    let check_found = soonest.load(Relaxed) <= job;
                    let (pa, pb) = if single_part {
                        if check_found {
                            break;
                        }
                        (0u32, 0u32)
                    } else {
                        (part_of_node(s, &end, x, false), part_of_node(s, &end, y, false))
                    };
                    if (check_found
                        && ((pa != MIXED && found[pa as usize].load(Relaxed) <= job)
                            || (pb != MIXED && found[pb as usize].load(Relaxed) <= job)))
                        || (!single_part && pa != MIXED && pb != MIXED && pa != pb)
                        || (x.piece != MIXED && y.piece != MIXED && x.piece != y.piece)
                    {
                        continue;
                    }
                    let d = (x.mid - y.mid).abs();
                    let h = x.half + y.half;
                    if d.cmpgt(h).any() || (d + h).min_element() == 0.0 {
                        continue;
                    }
                    if i == j {
                        if x.count > 1 {
                            let (l, r) = kids(&s.nodes, i);
                            stack.extend([(r, r), (l, r), (l, l)]);
                        }
                        continue;
                    }
                    if x.count.min(y.count) >= 8
                        && x.count.abs_diff(y.count) <= 1
                        && fan_separated(s, x, y)
                    {
                        continue;
                    }
                    if x.count > 1 && x.count >= y.count {
                        let (l, r) = kids(&s.nodes, i);
                        stack.extend([(l, j), (r, j)]);
                    } else if y.count > 1 {
                        let (l, r) = kids(&s.nodes, j);
                        stack.extend([(i, l), (i, r)]);
                    } else {
                        let (a, b) = (x.start as usize, y.start as usize);
                        let part = if single_part { 0 } else { s.part[a] as usize };
                        if shares_edge(&s.corner[a], &s.corner[b]) {
                            continue;
                        }
                        if let Some(at) = crossing(&s.tris[a], &s.tris[b]) {
                            if grazes(&s.tris[a], &s.tris[b]) {
                                continue;
                            }
                            let shell = shells.get_or_init(|| closed_shells(s));
                            if shell[a] != shell[b] && shell[a] != MIXED && shell[b] != MIXED {
                                continue;
                            }
                            found[part].fetch_min(job, Relaxed);
                            soonest.fetch_min(job, Relaxed);
                            local_hits.push((part, at));
                        }
                    }
                }
                local_hits
            })
            .collect();

        // In the order of the jobs, so the first of each part is the one a single thread finds.
        for (part, at) in hits {
            if found[part].swap(0, Relaxed) == 0 {
                continue;
            }
            soonest.store(0, Relaxed);
            let name = &names[part];
            out.push(Finding {
                kind: "mesh",
                warning: true,
                a: name.clone(),
                at,
                what: format!("the surface of {name} folds through itself"),
                fix: "separate the crossing surfaces. For a tube, widen the bend or reduce the tube radius".into(),
                ..Finding::default()
            });
        }
    }
    out
}

fn scan(solids: &[Solid], names: &[String], mut visit: impl FnMut()) -> Vec<Finding> {
    let single_part = names.len() <= 1;
    let mut found = vec![false; names.len()];
    let mut any_found = false;
    let mut out = Vec::new();
    for s in solids.iter().filter(|s| !s.is_empty()) {
        if single_part && any_found {
            continue;
        }
        let end = build_part_end(s, single_part);
        // Only worked out once a crossing turns up.
        let mut shells: Option<Vec<u32>> = None;
        let mut stack = Pile::<_, STACK_CAP>::of(&[(0, 0)]);
        while let Some((i, j)) = stack.pop() {
            visit();
            let (x, y) = (&s.nodes[i as usize], &s.nodes[j as usize]);
            let (pa, pb) = (
                part_of_node(s, &end, x, single_part),
                part_of_node(s, &end, y, single_part),
            );
            let d = (x.mid - y.mid).abs();
            let h = x.half + y.half;
            if (any_found
                && ((pa != MIXED && found[pa as usize]) || (pb != MIXED && found[pb as usize])))
                || (!single_part && pa != MIXED && pb != MIXED && pa != pb)
                || (x.piece != MIXED && y.piece != MIXED && x.piece != y.piece)
                || d.cmpgt(h).any()
                // The entire pair lies in a single axis-aligned plane.
                || (d + h).min_element() == 0.0
            {
                continue;
            }
            if i == j {
                // Visit each unordered pair once, without building a pair list.
                if x.count > 1 {
                    let (l, r) = kids(&s.nodes, i);
                    stack.extend([(r, r), (l, r), (l, l)]);
                }
                continue;
            }
            if x.count.min(y.count) >= 8 && x.count.abs_diff(y.count) <= 1 && fan_separated(s, x, y)
            {
                continue;
            }
            if x.count > 1 && x.count >= y.count {
                let (l, r) = kids(&s.nodes, i);
                stack.extend([(l, j), (r, j)]);
            } else if y.count > 1 {
                let (l, r) = kids(&s.nodes, j);
                stack.extend([(i, l), (i, r)]);
            } else {
                let (a, b) = (x.start as usize, y.start as usize);
                let part = if single_part { 0 } else { s.part[a] as usize };
                // A shared vertex can be one end of a proper crossing.
                if shares_edge(&s.corner[a], &s.corner[b]) {
                    continue;
                }
                if let Some(at) = crossing(&s.tris[a], &s.tris[b]) {
                    if grazes(&s.tris[a], &s.tris[b]) {
                        continue;
                    }
                    let shell = shells.get_or_insert_with(|| closed_shells(s));
                    if shell[a] != shell[b] && shell[a] != MIXED && shell[b] != MIXED {
                        continue;
                    }
                    found[part] = true;
                    any_found = true;
                    let name = &names[part];
                    out.push(Finding {
                        kind: "mesh",
                        warning: true,
                        a: name.clone(),
                        at,
                        what: format!("the surface of {name} folds through itself"),
                        fix: "separate the crossing surfaces. For a tube, widen the bend or reduce the tube radius".into(),
                        ..Finding::default()
                    });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::Soup;
    use std::f64::consts::TAU;

    // Send unindexed faces through the public GLB checker without normals,
    // so a flipped-normal heuristic cannot account for the warning.
    fn glb(tris: &[[DVec3; 3]]) -> Vec<u8> {
        let bin: Vec<u8> = tris
            .iter()
            .flatten()
            .flat_map(|p| p.as_vec3().to_array())
            .flat_map(f32::to_le_bytes)
            .collect();
        let mut json = serde_json::json!({
            "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
            "nodes":[{"name":"hose","mesh":0}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
            "buffers":[{"byteLength":bin.len()}],
            "bufferViews":[{"buffer":0,"byteLength":bin.len()}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":tris.len()*3,"type":"VEC3",
                "min":[-1,-1,-1],"max":[1,1,1]}]
        })
        .to_string()
        .into_bytes();
        while json.len() % 4 != 0 {
            json.push(b' ');
        }
        let mut bytes = b"glTF\x02\0\0\0".to_vec();
        bytes.extend(((28 + json.len() + bin.len()) as u32).to_le_bytes());
        for (data, id) in [(json, b"JSON"), (bin, b"BIN\0")] {
            bytes.extend((data.len() as u32).to_le_bytes());
            bytes.extend(id);
            bytes.extend(data);
        }
        bytes
    }

    fn sweep(bend: f64, hairpin: bool) -> Vec<[DVec3; 3]> {
        let ring = |angle: f64, leg: f64| {
            let radial = DVec3::new(angle.cos(), angle.sin(), 0.0);
            std::array::from_fn::<_, 12, _>(|i| {
                let a = TAU * i as f64 / 12.0;
                radial * (bend + 0.02 * a.cos()) + DVec3::Z * (0.02 * a.sin()) - DVec3::Y * leg
            })
        };
        let n = if hairpin { 12 } else { 24 };
        let mut rings: Vec<_> = (0..=n).map(|i| ring(TAU * i as f64 / 24.0, 0.0)).collect();
        if hairpin {
            rings.insert(0, ring(0.0, 0.1));
            rings.push(ring(TAU / 2.0, 0.1));
        }
        let mut tris = vec![];
        for pair in rings.windows(2) {
            for i in 0..12 {
                let j = (i + 1) % 12;
                let [a, b] = [pair[0], pair[1]];
                tris.extend([[a[i], a[j], b[i]], [b[i], a[j], b[j]]]);
            }
        }
        tris
    }

    #[test]
    fn tight_hairpin_warns_once_but_torus_and_tangent_legs_pass() {
        for (bend, hairpin, expected) in [(0.013, true, 1), (0.07, false, 0), (0.02, true, 0)] {
            let report =
                crate::check(&glb(&sweep(bend, hairpin)), &crate::Options::default()).unwrap();
            let folds: Vec<_> = report
                .findings
                .iter()
                .filter(|f| f.what.contains("folds through itself"))
                .collect();
            assert_eq!(folds.len(), expected, "{report:?}");
            for f in folds {
                assert!(f.warning && f.a == "hose" && f.at.is_finite());
            }
        }
    }

    #[test]
    fn big_fans_prune_without_hiding_a_crossing() {
        let n = 10_000;
        for tilt in [0.0, 0.75] {
            let rim = |i: usize| {
                let a = TAU * (i % n) as f64 / n as f64;
                DVec3::new(a.cos(), a.sin(), tilt * a.cos())
            };
            let mut tris: Vec<_> = (0..n).map(|i| [DVec3::ZERO, rim(i), rim(i + 1)]).collect();
            let inspect = |tris: Vec<[DVec3; 3]>| {
                let solid = Solid::new(&Soup {
                    part: vec![0; tris.len()],
                    tris,
                });
                let mut visits = 0;
                let folds = scan(&[solid], &["fan".into()], || visits += 1);
                (folds, visits)
            };
            let (folds, visits) = inspect(tris.clone());
            assert!(folds.is_empty());
            assert!(visits < 200 * n, "{visits} node pairs at tilt {tilt}");
            if tilt == 0.0 {
                assert_eq!(visits, 1);
            }
            let p = (rim(123) + rim(124)) * 0.25;
            tris.push([DVec3::ZERO, p - DVec3::Z, p + DVec3::Z]);
            assert_eq!(inspect(tris).0.len(), 1);
        }
    }

    #[test]
    fn reported_parts_skip_subsequent_trees() {
        let [o, x, y, z] = [DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::Z];
        let make = |part| {
            Solid::new(&Soup {
                tris: vec![[o, x * 2.0 - y, x * 2.0 + y], [o, x - z, x + z]],
                part: vec![part; 2],
            })
        };
        let mut visits = 0;
        let folds = scan(
            &[make(0), make(0), make(1)],
            &["a".into(), "b".into()],
            || visits += 1,
        );
        assert_eq!(folds.len(), 2);
        assert_eq!(visits, 4 + 1 + 4);
    }

    #[test]
    fn crossing_can_start_at_a_shared_vertex() {
        let [o, x, y, z] = [DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::Z];
        let face = [o, x * 2.0 - y, x * 2.0 + y];
        let inspect = |other| {
            let solid = Solid::new(&Soup {
                tris: vec![face, other],
                part: vec![0, 0],
            });
            check(&[solid], &["hose".into()])
        };
        let folds = inspect([o, x - z, x + z]);
        assert_eq!(folds.len(), 1);
        assert!(folds[0].at.distance(x * 0.5) < EPS);
        // Both faces straddle the opposite plane, but meet only at the origin.
        assert!(inspect([o, -x - z, -x + z]).is_empty());
        assert!(inspect([o, face[1], z]).is_empty());
    }

    #[test]
    fn closed_bodies_that_share_a_corner_are_not_a_fold() {
        // a wedge with one corner at the origin, pointing along `to`
        let wedge = |to: DVec3, side: DVec3, up: DVec3| {
            let p = [DVec3::ZERO, to + side, to - side * 0.5 + up, to - side * 0.5 - up];
            vec![[p[0], p[2], p[1]], [p[0], p[3], p[2]], [p[0], p[1], p[3]], [p[1], p[2], p[3]]]
        };
        let folds = |tris: Vec<[DVec3; 3]>| {
            let solid = Solid::new(&Soup { part: vec![0; tris.len()], tris });
            assert!(solid.piece.iter().all(|&p| p == 0), "the corner joins them into one piece");
            check(&[solid], &["body".into()]).len()
        };
        let mut two = wedge(DVec3::X, DVec3::Y * 0.4, DVec3::Z * 0.4);
        two.extend(wedge(DVec3::X * 2.0 + DVec3::Y * 0.1, DVec3::Z * 0.2, DVec3::Y * 0.2));
        assert!(two[..4].iter().any(|a| two[4..].iter().any(|b| crossing(a, b).is_some())));
        assert_eq!(folds(two.clone()), 0);
        // with a side missing the first is an open surface, and is named
        two.remove(0);
        assert_eq!(folds(two), 1);
    }

    #[test]
    fn a_graze_passes_but_a_fold_in_a_fine_mesh_does_not() {
        let [o, x, y, z] = [DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::Z];
        // two faces from one corner; the second dips `deep` under the first
        let folds = |size: f64, deep: f64| {
            let tris = vec![
                [o, (x * 2.0 - y) * size, (x * 2.0 + y) * size],
                [o, x * size - z * deep, x * size + (y * 0.2 + z) * size],
            ];
            check(&[Solid::new(&Soup { part: vec![0; 2], tris })], &["stone".into()]).len()
        };
        assert_eq!(folds(0.1, 3e-4), 0, "0.3 mm on a 100 mm face");
        assert_eq!(folds(0.1, 1e-3), 1, "1 mm on a 100 mm face");
        assert_eq!(folds(1e-3, 3e-4), 1, "0.3 mm on a 1 mm face");
    }

    #[test]
    fn ignores_contact_adjacency_and_separate_shells() {
        let [o, x, y, z] = [DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::Z];
        let face = [o, x, y];
        let p = (x + y) * 0.25;
        for other in [[o, x, z], [p, x, y], [p, p + z, x + z], [p, p + x, p + z]] {
            assert!(crossing(&face, &other).is_none());
        }
        let through = [p - z, p + z, p + x];
        assert!(crossing(&face, &through).is_some());
        let solid = Solid::new(&Soup {
            tris: vec![face, through],
            part: vec![0, 0],
        });
        assert!(check(&[solid], &["hose".into()]).is_empty());
    }

    #[test]
    fn parallel_scan_matches_sequential_on_large_mesh() {
        // 5000 connected triangles: triggers parallel path (>4096 tris), clean + crossing cases.
        let mut tris: Vec<[DVec3; 3]> = (0..5000)
            .map(|i| {
                let x = i as f64 * 0.01;
                if i % 2 == 0 {
                    [DVec3::new(x, 0.0, 0.0), DVec3::new(x + 0.01, 0.0, 0.0), DVec3::new(x, 0.01, 0.0)]
                } else {
                    [DVec3::new(x, 0.0, 0.0), DVec3::new(x + 0.01, 0.0, 0.0), DVec3::new(x + 0.01, 0.01, 0.0)]
                }
            })
            .collect();
        let clean = Solid::new(&Soup { part: vec![0; tris.len()], tris: tris.clone() });
        assert_eq!(scan_parallel(&[clean], &["grid".into()]).len(), 0);

        // Shares one corner with triangle 200 (same connected piece) and pierces across x=2.005.
        tris.push([DVec3::new(2.00, 0.01, 0.0), DVec3::new(2.005, 0.004, -0.02), DVec3::new(2.005, 0.004, 0.02)]);
        let dirty = [Solid::new(&Soup { part: vec![0; tris.len()], tris })];
        let seq = scan(&dirty, &["grid".into()], || {});
        let par = scan_parallel(&dirty, &["grid".into()]);
        assert_eq!(seq.len(), 1);
        assert_eq!(par.len(), 1);
        assert_eq!(par[0].a, seq[0].a);
        assert_eq!(par[0].at, seq[0].at);
    }

    #[test]
    fn many_crossings_are_reported_the_same_on_every_run() {
        // three long strips, each pierced in twenty places: which one is named must not
        // depend on which thread is quickest
        let mut tris = Vec::new();
        let mut part = Vec::new();
        for strip in 0..3u32 {
            let y = f64::from(strip);
            for i in 0..3000 {
                let x = i as f64 * 0.01;
                tris.push([DVec3::new(x, y, 0.0), DVec3::new(x + 0.01, y, 0.0), DVec3::new(x, y + 0.01, 0.0)]);
                part.push(strip);
            }
            for i in 0..20 {
                let x = i as f64 * 1.4 + 0.7;
                tris.push([DVec3::new(x, y + 0.01, 0.0), DVec3::new(x + 0.005, y + 0.004, -0.02), DVec3::new(x + 0.005, y + 0.004, 0.02)]);
                part.push(strip);
            }
        }
        let names: Vec<String> = ["a", "b", "c"].map(String::from).into();
        let one = vec!["all".to_string()];
        let said = |f: Vec<Finding>| f.into_iter().map(|f| (f.a, f.at)).collect::<Vec<_>>();
        let split = [Solid::new(&Soup { part, tris: tris.clone() })];
        let whole = [Solid::new(&Soup { part: vec![0; tris.len()], tris })];
        let (want3, want1) = (said(scan(&split, &names, || {})), said(scan(&whole, &one, || {})));
        assert_eq!((want3.len(), want1.len()), (3, 1));
        for _ in 0..30 {
            assert_eq!(said(scan_parallel(&split, &names)), want3);
            assert_eq!(said(scan_parallel(&whole, &one)), want1);
        }
    }

    #[test]
    fn shares_edge_matches_iterator_reference() {
        let cases = [
            ([0, 1, 2], [0, 1, 3]),
            ([0, 1, 2], [2, 3, 0]),
            ([0, 1, 2], [1, 2, 4]),
            ([0, 1, 2], [0, 3, 4]),
            ([0, 1, 2], [3, 4, 5]),
            ([0, 1, 2], [2, 1, 0]),
        ];
        for (a, b) in cases {
            let want = a.iter().filter(|v| b.contains(v)).count() >= 2;
            assert_eq!(shares_edge(&a, &b), want, "{a:?} vs {b:?}");
        }
    }
}
