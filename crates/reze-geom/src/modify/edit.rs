//! Edit tools: slice with a cap, wireframe, and push / inset / extrude of picked faces.

use super::topo::Topo;
use super::{bad, len};
use glam::DVec3;
use reze_ops::Edit;
use reze_types::{MeshData, RezeResult};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Chains directed edges into closed loops; open chains are dropped.
fn loops(edges: &[(u32, u32)]) -> Vec<Vec<u32>> {
    // Remember where each vertex was last visited alongside its outgoing edges.
    // A split or a new walk can leave a stale index, so check it against the ring.
    let mut next: BTreeMap<u32, (Vec<u32>, usize)> = BTreeMap::new();
    for &(a, b) in edges {
        next.entry(a).or_default().0.push(b);
    }
    let mut out = Vec::new();
    let starts: Vec<u32> = next.keys().copied().collect();
    for start in starts {
        while next.get(&start).is_some_and(|(to, _)| !to.is_empty()) {
            let mut ring = Vec::new();
            let mut at = start;
            while let Some((to, index)) = next.get_mut(&at) {
                if ring.get(*index) == Some(&at) {
                    // The walk touched itself. Cut that loop off and keep going.
                    out.push(ring.split_off(*index));
                    if ring.is_empty() {
                        break;
                    }
                }
                *index = ring.len();
                ring.push(at);
                let Some(b) = to.pop() else { break };
                at = b;
            }
        }
    }
    out.retain(|r| r.len() > 2);
    out
}

// Search for the first point of each hole within an outline's projected bounds.
// Keep input order for equal-area ties and for Earcut's list of holes.
fn cap_holes(
    rings: &[Vec<u32>],
    areas: &[f64],
    flat: impl Fn(u32) -> [f64; 2],
    mut inside: impl FnMut([f64; 2], &[u32]) -> bool,
) -> Vec<Vec<usize>> {
    let mut xs: Vec<_> = (0..areas.len())
        .filter(|&h| areas[h] < 0.0)
        .map(|h| (flat(rings[h][0]), h))
        .collect();
    if xs.is_empty() {
        return Vec::new();
    }
    // Skip sorting when there are few holes or just one possible owner.
    let mut ys = Vec::new();
    if xs.len() >= 8 && rings.len() > xs.len() + 1 {
        ys = xs.clone();
        xs.sort_unstable_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        ys.sort_unstable_by(|a, b| a.0[1].total_cmp(&b.0[1]));
    }
    let mut owner: Vec<Option<usize>> = vec![None; rings.len()];
    for (o, outline) in rings.iter().enumerate() {
        if areas[o] <= 0.0 {
            continue;
        }
        let candidates = if ys.is_empty() {
            &xs[..]
        } else {
            let mut a = flat(*outline.last().unwrap());
            let (mut lo, mut hi) = (a, a);
            for &i in outline {
                let b = flat(i);
                // Include the rounded end of the same interpolation used by inside.
                let x = a[0] + (b[0] - a[0]);
                lo = [lo[0].min(b[0]).min(x), lo[1].min(b[1])];
                hi = [hi[0].max(b[0]).max(x), hi[1].max(b[1])];
                a = b;
            }
            // Search the narrower interval, whether the parts form rows or columns.
            let [x, y] = [0, 1].map(|k| {
                let points = if k == 0 { &xs } else { &ys };
                let start = points.partition_point(|(p, _)| p[k] < lo[k]);
                let end = points.partition_point(|(p, _)| p[k] < hi[k]);
                &points[start..end]
            });
            if x.len() < y.len() {
                x
            } else {
                y
            }
        };
        for &(p, h) in candidates {
            if areas[o] > -areas[h]
                && owner[h].is_none_or(|prev| areas[o] < areas[prev])
                && inside(p, outline)
            {
                owner[h] = Some(o);
            }
        }
    }
    let mut by_outline = vec![Vec::new(); rings.len()];
    for (h, o) in owner.into_iter().enumerate() {
        if let Some(o) = o {
            by_outline[o].push(h);
        }
    }
    by_outline
}

/// Fills the area inside `rings` (outlines and holes, all in one plane) with triangles that face
/// `normal`. Every ring point is used, so the fill meets its neighbours without cracks.
fn fill(v: &[DVec3], rings: &[Vec<u32>], normal: DVec3) -> Vec<[u32; 3]> {
    let side = if normal.x.abs() < 0.9 { DVec3::X } else { DVec3::Y };
    let u = normal.cross(side).normalize();
    let w = normal.cross(u);
    let flat = |i: u32| [v[i as usize].dot(u), v[i as usize].dot(w)];
    let area = |r: &[u32]| {
        (0..r.len())
            .map(|i| {
                let (a, b) = (flat(r[i]), flat(r[(i + 1) % r.len()]));
                a[0] * b[1] - b[0] * a[1]
            })
            .sum::<f64>()
            / 2.0
    };
    // drop points in the middle of straight runs, and remember them
    let mut between: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
    // (as straight as single-precision positions can say)
    let size = rings.iter().flatten().map(|&i| v[i as usize].abs().max_element()).fold(0.0, f64::max);
    let stray = 2.0 * f32::EPSILON as f64 * size;
    let simple: Vec<Vec<u32>> = rings
        .iter()
        .map(|r| {
            let n = r.len();
            let p = |j: usize| v[r[j % n] as usize];
            // the point farthest from the middle is a corner for sure
            let middle = (0..n).map(p).sum::<DVec3>() / n as f64;
            let far = |i: &usize| p(*i).distance_squared(middle);
            let first = (0..n).max_by(|a, b| far(a).total_cmp(&far(b))).unwrap_or(0);
            // whether the points between `i` and `j` run straight ahead from one to the other
            let straight = |i: usize, j: usize| {
                let way = (p(j) - p(i)).normalize_or_zero();
                let mut last = 0.0;
                (i + 1..=j).all(|k| {
                    let (off, before) = (p(k) - p(i), last);
                    last = off.dot(way);
                    last > before && off.cross(way).length() <= stray
                })
            };
            let mut keep = vec![first];
            let mut from = first;
            for i in first + 1..first + n {
                if !straight(from, i + 1) {
                    keep.push(i);
                    from = i;
                }
            }
            if keep.len() < 3 {
                return r.clone();
            }
            for (k, &i) in keep.iter().enumerate() {
                let j = keep.get(k + 1).copied().unwrap_or(first + n);
                let run: Vec<u32> = (i + 1..j).map(|s| r[s % n]).collect();
                if !run.is_empty() {
                    between.insert((r[i % n], r[j % n]), run);
                }
            }
            keep.iter().map(|&i| r[i % n]).collect::<Vec<u32>>()
        })
        .filter(|r| r.len() > 2)
        .collect();
    let areas: Vec<f64> = simple.iter().map(|r| area(r)).collect();
    let inside = |p: [f64; 2], r: &[u32]| {
        let mut odd = false;
        for i in 0..r.len() {
            let (a, b) = (flat(r[i]), flat(r[(i + 1) % r.len()]));
            if (a[1] > p[1]) != (b[1] > p[1])
                && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
            {
                odd = !odd;
            }
        }
        odd
    };
    let by_outline = cap_holes(&simple, &areas, flat, inside);
    let mut tris = Vec::new();
    for (o, outer) in simple.iter().enumerate() {
        if areas[o] <= 0.0 {
            continue;
        }
        let mut ids = outer.clone();
        let mut holes = Vec::new();
        if let Some(group) = by_outline.get(o) {
            for &h in group {
                holes.push(ids.len());
                ids.extend_from_slice(&simple[h]);
            }
        }
        let data: Vec<f64> = ids.iter().flat_map(|&i| flat(i)).collect();
        for c in earcutr::earcut(&data, &holes, 2).unwrap_or_default().chunks_exact(3) {
            let mut t = [ids[c[0]], ids[c[1]], ids[c[2]]];
            if area(&t) < 0.0 {
                t.swap(1, 2);
            }
            tris.push(t);
        }
    }
    // put the straight-run points back by fanning the triangle that owns each side
    let mut done = Vec::with_capacity(tris.len());
    while let Some(t) = tris.pop() {
        match (0..3).find_map(|k| {
            between
                .remove(&(t[k], t[(k + 1) % 3]))
                .map(|run| (k, run))
        }) {
            Some((k, run)) => {
                let apex = t[(k + 2) % 3];
                let mut chain = vec![t[k]];
                chain.extend(run);
                chain.push(t[(k + 1) % 3]);
                tris.extend(chain.windows(2).map(|w| [w[0], w[1], apex]));
            }
            None => done.push(t),
        }
    }
    done
}

pub(super) fn slice(base: &MeshData, at: DVec3, normal: DVec3) -> RezeResult<MeshData> {
    let n = normal.normalize_or_zero();
    if n == DVec3::ZERO || !n.is_finite() {
        return Err(bad("slice: the direction must not be zero"));
    }
    let src = Topo::of(base);
    let d: Vec<f64> = src
        .v
        .iter()
        .map(|p| {
            let d = (*p - at).dot(n);
            if d.abs() < 2e-5 {
                0.0
            } else {
                d
            }
        })
        .collect();
    let mut out = Topo {
        v: src.v.clone(),
        ..Default::default()
    };
    let mut on: Vec<bool> = d.iter().map(|&x| x == 0.0).collect();
    let mut cuts: HashMap<(u32, u32), (u32, f64)> = HashMap::new();
    for (ti, t) in src.t.iter().enumerate() {
        if t.iter().all(|&i| d[i as usize] <= 0.0) {
            continue;
        }
        let mut poly: Vec<(u32, [f32; 2])> = Vec::with_capacity(4);
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            let (da, db) = (d[a as usize], d[b as usize]);
            if da >= 0.0 {
                poly.push((a, src.uv[ti][k]));
            }
            if da * db < 0.0 {
                // always measure from the lower number, so both sides agree
                let key = (a.min(b), a.max(b));
                let (i, f) = *cuts.entry(key).or_insert_with(|| {
                    let (x, y) = (d[key.0 as usize], d[key.1 as usize]);
                    let f = x / (x - y);
                    out.v.push(src.v[key.0 as usize].lerp(src.v[key.1 as usize], f));
                    on.push(true);
                    (out.v.len() as u32 - 1, f)
                });
                let s = (if a == key.0 { f } else { 1.0 - f }) as f32;
                let (p, q) = (src.uv[ti][k], src.uv[ti][(k + 1) % 3]);
                poly.push((i, [p[0] + (q[0] - p[0]) * s, p[1] + (q[1] - p[1]) * s]));
            }
        }
        for k in 1..poly.len().saturating_sub(1) {
            out.t.push([poly[0].0, poly[k].0, poly[k + 1].0]);
            out.uv.push([poly[0].1, poly[k].1, poly[k + 1].1]);
            out.slot.push(src.slot[ti]);
        }
    }
    if out.t.is_empty() {
        return Err(bad(super::SLICED_AWAY));
    }
    let edges = out.edges();
    let mut open: Vec<(u32, u32)> = edges
        .keys()
        .filter(|&&(a, b)| on[a as usize] && on[b as usize] && !edges.contains_key(&(b, a)))
        .map(|&(a, b)| (b, a))
        .collect();
    open.sort_unstable();
    let cap = fill(&out.v, &loops(&open), -n);
    let slot = out.slot[0];
    let (u, w) = {
        let u = n.any_orthonormal_vector();
        (u, n.cross(u))
    };
    for t in cap {
        out.uv.push(t.map(|i| {
            let p = out.v[i as usize];
            [p.dot(u) as f32, p.dot(w) as f32]
        }));
        out.t.push(t);
        out.slot.push(slot);
    }
    out.mesh()
}

/// Connected runs of triangles; `join(first of the run, next)` says whether next belongs.
fn regions(
    t: &Topo,
    pick: &[usize],
    edges: &HashMap<(u32, u32), usize>,
    join: impl Fn(usize, usize) -> bool,
) -> Vec<Vec<usize>> {
    let picked: HashSet<usize> = pick.iter().copied().collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for &start in pick {
        if !seen.insert(start) {
            continue;
        }
        let mut region = vec![start];
        let mut i = 0;
        while i < region.len() {
            let a = region[i];
            for k in 0..3 {
                let e = (t.t[a][(k + 1) % 3], t.t[a][k]);
                if let Some(&b) = edges.get(&e) {
                    if picked.contains(&b) && join(start, b) && seen.insert(b) {
                        region.push(b);
                    }
                }
            }
            i += 1;
        }
        out.push(region);
    }
    out
}

/// The edges around a region, running the same way as its triangles.
fn border(t: &Topo, region: &[usize]) -> Vec<(u32, u32)> {
    let run: Vec<(u32, u32)> = region
        .iter()
        .flat_map(|&i| (0..3).map(move |k| (t.t[i][k], t.t[i][(k + 1) % 3])))
        .collect();
    let all: HashSet<(u32, u32)> = run.iter().copied().collect();
    run.into_iter()
        .filter(|&(a, b)| !all.contains(&(b, a)))
        .collect()
}

/// The move that shifts both neighbouring sides by `w`, for a corner with side directions `a`, `b`.
fn miter(a: DVec3, b: DVec3, w: f64) -> DVec3 {
    (a + b) * (w / (1.0 + a.dot(b)).max(1e-4))
}

pub(super) fn wireframe(
    base: &MeshData,
    thickness: f64,
    warnings: &mut Vec<String>,
) -> RezeResult<MeshData> {
    let src = Topo::of(base);
    let edges = src.edges();
    let normals: Vec<DVec3> = (0..src.t.len()).map(|i| src.normal(i)).collect();
    let all: Vec<usize> = (0..src.t.len()).collect();
    // flat neighbours are one face, so quads keep no diagonal (`a` is the face's first triangle)
    let faces = regions(&src, &all, &edges, |a, b| normals[a].dot(normals[b]) > 0.99999);
    let mut face_of = vec![0; src.t.len()];
    for (f, r) in faces.iter().enumerate() {
        for &t in r {
            face_of[t] = f;
        }
    }
    let face_n: Vec<DVec3> = faces
        .iter()
        .map(|r| r.iter().map(|&t| src.area_normal(t)).sum::<DVec3>().normalize_or_zero())
        .collect();
    let mut around: Vec<Vec<usize>> = vec![Vec::new(); src.v.len()];
    for (f, r) in faces.iter().enumerate() {
        for &t in r {
            for &v in &src.t[t] {
                if !around[v as usize].contains(&f) {
                    around[v as usize].push(f);
                }
            }
        }
    }
    let half = thickness / 2.0;
    let mut out = Topo::default();
    // two points per vertex: outside and inside
    let base_of: Vec<u32> = src
        .v
        .iter()
        .zip(&around)
        .map(|(&p, f)| {
            let n = f.iter().map(|&f| face_n[f]).sum::<DVec3>().normalize_or_zero();
            let lean = f.iter().map(|&f| n.dot(face_n[f])).fold(1.0, f64::min);
            let step = n * (half / lean.max(0.35));
            out.v.extend([p + step, p - step]);
            out.v.len() as u32 - 2
        })
        .collect();
    let mut thin = false;
    let tri = |out: &mut Topo, t: [u32; 3], slot: u16| {
        out.t.push(t);
        out.slot.push(slot);
        out.uv.push([[0.0; 2]; 3]);
    };
    for (f, region) in faces.iter().enumerate() {
        let n = face_n[f];
        let slot = src.slot[region[0]];
        let rim = border(&src, region);
        let rings = loops(&rim);
        let around_len: f64 = rim
            .iter()
            .map(|&(a, b)| src.v[a as usize].distance(src.v[b as usize]))
            .sum();
        let area: f64 = region.iter().map(|&t| src.area_normal(t).length() / 2.0).sum();
        // no wider than most of the face's inner radius
        let want = half * 1.15; // a bit wide, so square corners do not touch themselves
        let width = want.min(1.6 * area / around_len.max(1e-12));
        thin |= width < want;
        for ring in rings {
            let m = ring.len();
            let hole: Vec<[u32; 2]> = (0..m)
                .map(|i| {
                    let p = |j: usize| src.v[ring[j % m] as usize];
                    let inward = |a: DVec3, b: DVec3| n.cross(b - a).normalize_or_zero();
                    let c = p(i)
                        + miter(inward(p(i + m - 1), p(i)), inward(p(i), p(i + 1)), width);
                    out.v.extend([c + n * half, c - n * half]);
                    let k = out.v.len() as u32;
                    [k - 2, k - 1]
                })
                .collect();
            for i in 0..m {
                let j = (i + 1) % m;
                let (a, b) = (ring[i], ring[j]);
                let (vo_i, vi_i) = (base_of[a as usize], base_of[a as usize] + 1);
                let (vo_j, vi_j) = (base_of[b as usize], base_of[b as usize] + 1);
                let ([co_i, ci_i], [co_j, ci_j]) = (hole[i], hole[j]);
                for t in [
                    [vo_i, vo_j, co_j],
                    [vo_i, co_j, co_i],
                    [vi_i, ci_j, vi_j],
                    [vi_i, ci_i, ci_j],
                    [co_i, co_j, ci_j],
                    [co_i, ci_j, ci_i],
                ] {
                    tri(&mut out, t, slot);
                }
                // an open edge of the input gets a side wall
                if !edges.contains_key(&(b, a)) {
                    tri(&mut out, [vo_j, vo_i, vi_i], slot);
                    tri(&mut out, [vo_j, vi_i, vi_j], slot);
                }
            }
        }
    }
    if thin {
        warnings.push("wireframe: some faces are smaller than the thickness; their struts were narrowed".into());
    }
    if out.t.is_empty() {
        return Err(bad("wireframe: this shape has no edges to frame (it is one flat closed face)"));
    }
    super::budget(out.t.len(), "wireframe")?;
    out.mesh_new_uv()
}

pub(super) enum Pick {
    Toward(DVec3, f64),
    Inside(DVec3, DVec3),
}

pub(super) fn faces(base: &MeshData, pick: Pick, edits: &[Edit]) -> RezeResult<MeshData> {
    let mut t = Topo::of(base);
    let mut chosen: Vec<usize> = (0..t.t.len())
        .filter(|&i| match pick {
            Pick::Toward(d, angle) => {
                t.normal(i).dot(d.normalize_or_zero()) >= angle.cos() - 1e-6
            }
            Pick::Inside(lo, hi) => {
                let c = t.t[i].iter().map(|&v| t.v[v as usize]).sum::<DVec3>() / 3.0;
                c.cmpge(lo - 1e-6).all() && c.cmple(hi + 1e-6).all()
            }
        })
        .collect();
    if chosen.is_empty() {
        return Err(bad(
            "faces: nothing was picked; check the direction, or make the box contain face centers",
        ));
    }
    for edit in edits {
        match edit {
            Edit::Push(d) => push(&mut t, &chosen, len(d)?),
            Edit::Extrude(d) => extrude(&mut t, &chosen, len(d)?),
            Edit::Inset(w) => {
                let w = len(w)?;
                if w <= 0.0 {
                    return Err(bad("inset: the width must be more than zero"));
                }
                chosen = inset(&mut t, &chosen, w)?;
            }
        }
    }
    t.mesh()
}

/// Even-thickness move direction of every vertex of the picked triangles.
fn directions(t: &Topo, pick: &[usize]) -> BTreeMap<u32, DVec3> {
    let mut sum: BTreeMap<u32, DVec3> = BTreeMap::new();
    for &i in pick {
        for &v in &t.t[i] {
            *sum.entry(v).or_default() += t.normal(i);
        }
    }
    let mut lean: HashMap<u32, f64> = HashMap::new();
    for n in sum.values_mut() {
        *n = n.normalize_or_zero();
    }
    for &i in pick {
        for &v in &t.t[i] {
            let l = lean.entry(v).or_insert(1.0);
            *l = l.min(sum[&v].dot(t.normal(i)));
        }
    }
    for (v, n) in sum.iter_mut() {
        *n /= lean[v].max(0.35);
    }
    sum
}

fn push(t: &mut Topo, pick: &[usize], d: f64) {
    for (v, n) in directions(t, pick) {
        t.v[v as usize] += n * d;
    }
}

fn wall(t: &mut Topo, a: u32, b: u32, a2: u32, b2: u32, slot: u16) {
    let side = t.v[a as usize].distance(t.v[b as usize]) as f32;
    let high = t.v[a as usize].distance(t.v[a2 as usize]) as f32;
    t.t.extend([[a, b, b2], [a, b2, a2]]);
    t.uv.extend([
        [[0.0, 0.0], [side, 0.0], [side, high]],
        [[0.0, 0.0], [side, high], [0.0, high]],
    ]);
    t.slot.extend([slot, slot]);
}

fn extrude(t: &mut Topo, pick: &[usize], d: f64) {
    if d == 0.0 {
        return;
    }
    let edges = t.edges();
    for region in regions(t, pick, &edges, |_, _| true) {
        let dirs = directions(t, &region);
        let rim = border(t, &region);
        let copy: HashMap<u32, u32> = dirs
            .iter()
            .map(|(&v, &n)| {
                let p = t.v[v as usize] + n * d;
                t.v.push(p);
                (v, t.v.len() as u32 - 1)
            })
            .collect();
        for &i in &region {
            t.t[i] = t.t[i].map(|v| copy[&v]);
        }
        let slot = t.slot[region[0]];
        for (a, b) in rim {
            wall(t, a, b, copy[&a], copy[&b], slot);
        }
    }
}

/// Shrinks each picked region by `w` and rings it with new faces. Returns the new inner picks.
fn inset(t: &mut Topo, pick: &[usize], w: f64) -> RezeResult<Vec<usize>> {
    let too_wide = || {
        bad(format!(
            "inset: {w} m is too wide for these faces; use a smaller width"
        ))
    };
    let edges = t.edges();
    let mut inner = Vec::new();
    let mut dead = HashSet::new();
    for region in regions(t, pick, &edges, |_, _| true) {
        let normal = region.iter().map(|&i| t.area_normal(i)).sum::<DVec3>().normalize_or_zero();
        let flat = region.iter().all(|&i| t.normal(i).dot(normal) > 0.9999);
        let normals = directions(t, &region);
        let rim = border(t, &region);
        let rings = loops(&rim);
        if rings.is_empty() {
            return Err(bad("inset: the picked faces have no border (a whole closed shape is picked)"));
        }
        let slot = t.slot[region[0]];
        let uv = t.uv[region[0]];
        let mut moved: HashMap<u32, u32> = HashMap::new();
        for ring in &rings {
            let m = ring.len();
            for i in 0..m {
                let v = ring[i];
                let p = |j: usize| t.v[ring[j % m] as usize];
                let n = normals[&v].normalize_or_zero();
                let inward = |a: DVec3, b: DVec3| n.cross(b - a).normalize_or_zero();
                let q = p(i) + miter(inward(p(i + m - 1), p(i)), inward(p(i), p(i + 1)), w);
                t.v.push(q);
                moved.insert(v, t.v.len() as u32 - 1);
            }
        }
        // a side of the new outline that runs backwards means the sides crossed
        for &(a, b) in &rim {
            let old = t.v[b as usize] - t.v[a as usize];
            let new = t.v[moved[&b] as usize] - t.v[moved[&a] as usize];
            if old.dot(new) <= 0.0 {
                return Err(too_wide());
            }
        }
        if flat {
            let rings: Vec<Vec<u32>> = rings
                .iter()
                .map(|r| r.iter().map(|v| moved[v]).collect())
                .collect();
            let tris = fill(&t.v, &rings, normal);
            if tris.is_empty() {
                return Err(too_wide());
            }
            dead.extend(region.iter().copied());
            for tri in tris {
                inner.push(t.t.len());
                t.t.push(tri);
                t.uv.push(uv);
                t.slot.push(slot);
            }
        } else {
            for &i in &region {
                let before = t.normal(i);
                t.t[i] = t.t[i].map(|v| moved.get(&v).copied().unwrap_or(v));
                if t.normal(i).dot(before) <= 0.0 {
                    return Err(too_wide());
                }
                inner.push(i);
            }
        }
        for (a, b) in rim {
            wall(t, a, b, moved[&a], moved[&b], slot);
        }
    }
    if dead.is_empty() {
        return Ok(inner);
    }
    // remove the replaced triangles and renumber the new picks
    let mut at = vec![usize::MAX; t.t.len()];
    let mut k = 0;
    for i in 0..t.t.len() {
        if !dead.contains(&i) {
            at[i] = k;
            t.t[k] = t.t[i];
            t.uv[k] = t.uv[i];
            t.slot[k] = t.slot[i];
            k += 1;
        }
    }
    t.t.truncate(k);
    t.uv.truncate(k);
    t.slot.truncate(k);
    Ok(inner.into_iter().map(|i| at[i]).collect())
}

#[cfg(test)]
mod contour_tests {
    use super::{cap_holes, loops};

    #[test]
    fn revisited_vertices_split_off_in_walk_order() {
        // Pop 1 -> 2 before 1 -> 4. The next walk starts at 2
        // with a fresh path. The loose tail and two-edge cycle stay out.
        let edges = [
            (0, 1),
            (1, 4),
            (1, 2),
            (2, 6),
            (2, 3),
            (3, 1),
            (4, 5),
            (5, 0),
            (6, 7),
            (7, 8),
            (8, 2),
            (9, 10),
            (10, 9),
            (11, 9),
        ];
        assert_eq!(
            loops(&edges),
            [vec![1, 2, 3], vec![0, 1, 4, 5], vec![2, 6, 7, 8]]
        );
    }

    #[test]
    fn holes_require_a_larger_outline_and_keep_the_first_on_ties() {
        let areas = [4., 4., -4., 10., -1., -2., -9., 0., -10.];
        let rings = vec![vec![0, 1, 2]; areas.len()];
        let groups = cap_holes(&rings, &areas, |_| [0., 0.], |_, _| true);
        assert_eq!(groups[0], [4, 5]);
        assert_eq!(groups[3], [2, 6]);
        assert_eq!(groups.iter().map(Vec::len).sum::<usize>(), 4);
    }

    #[test]
    fn disjoint_rows_and_columns_only_probe_their_own_holes() {
        for axis in [0, 1] {
            let mut points = vec![];
            let mut rings = vec![];
            let mut areas = vec![];
            for i in 0..64 {
                for half in [2., 1.] {
                    let mut ring = vec![];
                    for mut p in [[-half, -half], [half, -half], [half, half], [-half, half]] {
                        p[axis] += i as f64 * 6.;
                        ring.push(points.len() as u32);
                        points.push(p);
                    }
                    if half == 1. {
                        ring.reverse();
                    }
                    areas.push(if half == 1. { -4. } else { 16. });
                    rings.push(ring);
                }
            }
            let mut probes = 0;
            let groups = cap_holes(
                &rings,
                &areas,
                |i| points[i as usize],
                |_, _| {
                    probes += 1;
                    true
                },
            );
            assert_eq!(probes, 64);
            for i in 0..64 {
                assert_eq!(groups[2 * i], [2 * i + 1]);
            }
        }
    }
}
