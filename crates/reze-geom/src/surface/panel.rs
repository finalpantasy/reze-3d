//! `panel` and `opening`: a door, hood or hatch cut out of a surface. The surface itself is only
//! split along the outline, never re-shaded, so reflections run straight across the gap.

use std::collections::HashMap;

use glam::{DVec2, DVec3};
use reze_ops::surface::{Outline, PanelOp, PanelPart};
use reze_types::{MeshData, RezeError, RezeResult};

use super::{cross, fill, section, Build};

/// Points round one quarter of the rounded edge.
const LIP_STEPS: usize = 4;

fn bad(m: impl Into<String>) -> RezeError {
    RezeError::invalid(m.into())
}
fn hangs() -> RezeError {
    bad("panel: the outline hangs over the edge of the body as seen from the outline; move it in or make it smaller")
}

/// The body as seen looking along the outline's -z.
struct View {
    x: DVec3,
    y: DVec3,
    d: DVec3,
    flat: Vec<DVec2>,
    high: Vec<f64>,
}

impl View {
    /// Adds points made since the last look.
    fn catch_up(&mut self, b: &Build) {
        for p in &b.p[self.flat.len()..] {
            self.flat.push(DVec2::new(p.dot(self.x), p.dot(self.y)));
            self.high.push(p.dot(self.d));
        }
    }
}

/// One closed line across the surface: distance along the outline (in outline points) and vertex.
type Line = Vec<(f64, u32)>;

struct Split {
    inside: Vec<[u32; 3]>,
    outside: Vec<[u32; 3]>,
    line: Line,
}

fn within(p: DVec2, poly: &[DVec2]) -> bool {
    let mut odd = false;
    let mut a = poly[poly.len() - 1];
    for &b in poly {
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            odd = !odd;
        }
        a = b;
    }
    odd
}

/// Splits triangles that face the viewer along `poly`. New points take their place, normal and
/// texture place from the triangle they lie on.
fn split(b: &mut Build, view: &mut View, tris: &[[u32; 3]], poly: &[DVec2]) -> RezeResult<Split> {
    view.catch_up(b);
    let n = poly.len();
    let mut out = Split { inside: Vec::new(), outside: Vec::new(), line: Vec::new() };
    let boxes: Vec<(DVec2, DVec2)> = (0..n)
        .map(|k| (poly[k].min(poly[(k + 1) % n]), poly[k].max(poly[(k + 1) % n])))
        .collect();
    let mut made: HashMap<(u32, u32, usize), u32> = HashMap::new();
    let mut runs: Vec<Line> = Vec::new();
    let mut add = |b: &mut Build, view: &mut View, from: &[(u32, f64)]| -> u32 {
        let (mut p, mut m, mut uv, mut f, mut h) =
            (DVec3::ZERO, DVec3::ZERO, DVec2::ZERO, DVec2::ZERO, 0.0);
        for (i, w) in from {
            let i = *i as usize;
            p += b.p[i] * *w;
            m += b.n[i] * *w;
            uv += b.uv[i] * *w;
            f += view.flat[i] * *w;
            h += view.high[i] * *w;
        }
        view.flat.push(f);
        view.high.push(h);
        b.push(p, m.normalize_or(DVec3::Y), uv)
    };
    for t in tris {
        let q = t.map(|i| view.flat[i as usize]);
        let (lo, hi) = (q[0].min(q[1]).min(q[2]), q[0].max(q[1]).max(q[2]));
        let near: Vec<usize> = (0..n)
            .filter(|k| {
                let (a, c) = boxes[*k];
                a.x <= hi.x && c.x >= lo.x && a.y <= hi.y && c.y >= lo.y
            })
            .collect();
        // places where the outline crosses the rim of this triangle: (along, entering, edge, share, vertex)
        let mut hits: Vec<(f64, bool, usize, f64, u32)> = Vec::new();
        for &k in &near {
            let (p0, p1) = (poly[k], poly[(k + 1) % n]);
            for e in 0..3 {
                let (i, j) = (t[e], t[(e + 1) % 3]);
                // both triangles at an edge must work it out from the same end
                let key = |i: u32| b.p[i as usize].to_array().map(|x| (x + 0.0).to_bits());
                let turned = key(i) > key(j);
                let (i, j) = if turned { (j, i) } else { (i, j) };
                let (u, v) = (view.flat[i as usize], view.flat[j as usize]);
                let (oi, oj) = (cross(p0, p1, u), cross(p0, p1, v));
                let (o0, o1) = (cross(u, v, p0), cross(u, v, p1));
                if (oi >= 0.0) == (oj >= 0.0) || (o0 >= 0.0) == (o1 >= 0.0) {
                    continue;
                }
                let along = k as f64 + (o0 / (o0 - o1)).clamp(0.0, 1.0);
                let share = (oi / (oi - oj)).clamp(0.0, 1.0);
                let id = *made
                    .entry((i, j, k))
                    .or_insert_with(|| add(b, view, &[(i, 1.0 - share), (j, share)]));
                let entering = (o1 >= 0.0) != turned;
                hits.push((along, entering, e, if turned { 1.0 - share } else { share }, id));
            }
        }
        if hits.is_empty() {
            let inner: Vec<usize> = near
                .iter()
                .copied()
                .filter(|k| (0..3).all(|e| cross(q[e], q[(e + 1) % 3], poly[*k]) >= 0.0))
                .collect();
            if inner.len() == n {
                // the whole outline lies in one triangle
                let ring: Vec<u32> = (0..n).map(|k| corner(b, view, &mut add, t, &q, poly[k])).collect();
                fill(&ring, |i| view.flat[i as usize], &mut out.inside);
                let first = (0..n)
                    .min_by(|a, c| poly[*a].distance(q[0]).total_cmp(&poly[*c].distance(q[0])))
                    .unwrap_or(0);
                let mut loop_ = vec![t[0], t[1], t[2], t[0]];
                loop_.extend((0..=n).map(|k| ring[(first + n - k % n) % n]));
                fill(&loop_, |i| view.flat[i as usize], &mut out.outside);
                runs.push(ring.iter().enumerate().map(|(k, i)| (k as f64, *i)).collect());
                out.line = runs.remove(0);
                return finish_rest(out, tris, t, view, poly);
            }
            if within((q[0] + q[1] + q[2]) / 3.0, poly) {
                out.inside.push(*t);
            } else {
                out.outside.push(*t);
            }
            continue;
        }
        hits.sort_by(|a, c| a.0.total_cmp(&c.0).then(c.1.cmp(&a.1)));
        if hits.len() % 2 != 0 {
            return Err(RezeError::geom("panel: the outline runs exactly along an edge of the body; move it by a fraction of a millimeter"));
        }
        // the outline may already be inside at its first point
        if !hits[0].1 {
            hits.rotate_left(1);
            // the last hit is now the first one to leave, one time round later
        }
        let hit_count = hits.len();
        let mut loops: Vec<(Vec<u32>, Option<bool>)> = Vec::new();
        let mut rim: Vec<u32> = Vec::new();
        for e in 0..3 {
            rim.push(t[e]);
            let mut on: Vec<&(f64, bool, usize, f64, u32)> = hits.iter().filter(|h| h.2 == e).collect();
            on.sort_by(|a, c| a.3.total_cmp(&c.3));
            rim.extend(on.iter().map(|h| h.4));
        }
        loops.push((rim, None));
        for h in (0..hit_count).step_by(2) {
            // after a rotation pairs are (enter, leave) with the last pair wrapping past the start
            let (enter, leave) = (hits[h], hits[(h + 1) % hit_count]);
            if !enter.1 || leave.1 {
                return Err(RezeError::geom("panel: the outline crosses itself or runs exactly along an edge of the body; move it by a fraction of a millimeter"));
            }
            let end = if leave.0 < enter.0 { leave.0 + n as f64 } else { leave.0 };
            let mut chain: Line = vec![(enter.0, enter.4)];
            let mut k = enter.0.floor() as usize + 1;
            while (k as f64) <= end && k <= (end.floor() as usize) {
                chain.push((k as f64, corner(b, view, &mut add, t, &q, poly[k % n])));
                k += 1;
            }
            chain.push((end, leave.4));
            let Some(at) = loops
                .iter()
                .position(|l| l.0.contains(&enter.4) && l.0.contains(&leave.4))
            else {
                return Err(RezeError::geom("panel: the outline crosses itself"));
            };
            let (l, _) = loops.swap_remove(at);
            let find = |v: u32| l.iter().position(|i| *i == v).unwrap_or(0);
            let (i, j) = (find(enter.4), find(leave.4));
            let round = |from: usize, to: usize| -> Vec<u32> {
                let mut r = Vec::new();
                let mut k = (from + 1) % l.len();
                while k != to {
                    r.push(l[k]);
                    k = (k + 1) % l.len();
                }
                r
            };
            let mut ins: Vec<u32> = chain.iter().map(|c| c.1).collect();
            ins.extend(round(j, i));
            let mut outs = vec![enter.4];
            outs.extend(round(i, j));
            outs.extend(chain.iter().skip(1).rev().map(|c| c.1));
            loops.push((ins, Some(true)));
            loops.push((outs, Some(false)));
            runs.push(chain);
        }
        for (l, side) in &loops {
            let to = if *side == Some(true) { &mut out.inside } else { &mut out.outside };
            fill(l, |i| view.flat[i as usize], to);
        }
    }
    if runs.is_empty() {
        return Err(hangs());
    }
    runs.sort_by(|a, c| a[0].0.total_cmp(&c[0].0));
    // the run that goes past the start comes last already; the line begins where it ends
    for i in 0..runs.len() {
        let end = runs[i][runs[i].len() - 1];
        let next = if i + 1 < runs.len() { runs[i + 1][0] } else { (runs[0][0].0 + n as f64, runs[0][0].1) };
        if (end.0 - next.0).abs() > 1e-9 || b.p[end.1 as usize].distance(b.p[next.1 as usize]) > 1e-9 {
            return Err(hangs());
        }
    }
    for r in runs {
        for q in r {
            if out.line.last().map(|l: &(f64, u32)| l.1) != Some(q.1) {
                out.line.push(q);
            }
        }
    }
    if out.line.len() > 1 && out.line[0].1 == out.line[out.line.len() - 1].1 {
        out.line.pop();
    }
    Ok(out)
}

/// The rest of the triangles once the whole outline was found inside `hit`.
fn finish_rest(mut out: Split, tris: &[[u32; 3]], hit: &[u32; 3], view: &View, poly: &[DVec2]) -> RezeResult<Split> {
    // earlier triangles are sorted already; later ones can only be outside or, never, inside
    let mut after = false;
    for t in tris {
        if after {
            let q = t.map(|i| view.flat[i as usize]);
            if within((q[0] + q[1] + q[2]) / 3.0, poly) {
                out.inside.push(*t);
            } else {
                out.outside.push(*t);
            }
        }
        after |= t == hit;
    }
    Ok(out)
}

fn corner(
    b: &mut Build,
    view: &mut View,
    add: &mut impl FnMut(&mut Build, &mut View, &[(u32, f64)]) -> u32,
    t: &[u32; 3],
    q: &[DVec2; 3],
    p: DVec2,
) -> u32 {
    let whole = cross(q[0], q[1], q[2]);
    let (u, v) = (cross(p, q[1], q[2]) / whole, cross(p, q[2], q[0]) / whole);
    add(b, view, &[(t[0], u), (t[1], v), (t[2], 1.0 - u - v)])
}

/// The triangle over `p` that lies highest, but below `under`, with the height and normal there.
fn over(b: &Build, view: &View, tris: &[[u32; 3]], p: DVec2, under: f64) -> Option<(usize, f64, DVec3)> {
    let mut best: Option<(usize, f64, DVec3)> = None;
    for (k, t) in tris.iter().enumerate() {
        let q = t.map(|i| view.flat[i as usize]);
        let (a, c, d) = (cross(q[1], q[2], p), cross(q[2], q[0], p), cross(q[0], q[1], p));
        if a < 0.0 || c < 0.0 || d < 0.0 || a + c + d <= 0.0 {
            continue;
        }
        let w = [a, c, d].map(|x| x / (a + c + d));
        let h: f64 = (0..3).map(|i| view.high[t[i] as usize] * w[i]).sum();
        if h < under && best.as_ref().is_none_or(|o| h > o.1) {
            let n: DVec3 = (0..3).map(|i| b.n[t[i] as usize] * w[i]).sum();
            best = Some((k, h, n.normalize_or(view.d)));
        }
    }
    best
}

/// The triangles that hang together with `seed`.
fn patch(b: &Build, tris: &[[u32; 3]], seed: usize) -> Vec<bool> {
    let key = |i: u32| b.p[i as usize].to_array().map(|x| ((x + 0.0) as f32).to_bits());
    let mut edges: HashMap<([u32; 3], [u32; 3]), Vec<u32>> = HashMap::new();
    let sides = |t: &[u32; 3]| {
        let k = t.map(key);
        [0, 1, 2].map(|e| (k[e].min(k[(e + 1) % 3]), k[e].max(k[(e + 1) % 3])))
    };
    for (i, t) in tris.iter().enumerate() {
        for e in sides(t) {
            edges.entry(e).or_default().push(i as u32);
        }
    }
    let mut mine = vec![false; tris.len()];
    mine[seed] = true;
    let mut todo = vec![seed];
    while let Some(i) = todo.pop() {
        for e in sides(&tris[i]) {
            for o in edges[&e].iter().map(|o| *o as usize) {
                if !mine[o] {
                    mine[o] = true;
                    todo.push(o);
                }
            }
        }
    }
    mine
}

/// Joins two closed lines that run the same way with different points.
fn zip(b: &Build, a: &Line, z: &Line, n: usize, flip: bool, out: &mut Vec<[u32; 3]>) {
    let (la, lz) = (a.len(), z.len());
    let at = |l: &Line, i: usize| {
        let (s, v) = l[i % l.len()];
        (s + (i / l.len() * n) as f64, v)
    };
    let (mut i, mut j) = (0, 0);
    while i < la || j < lz {
        let step_a = j >= lz || (i < la && at(a, i + 1).0 <= at(z, j + 1).0);
        let (p, q) = (at(a, i).1, at(z, j).1);
        let mut t = if step_a {
            i += 1;
            [p, at(a, i).1, q]
        } else {
            j += 1;
            [p, at(z, j).1, q]
        };
        if flip {
            t.swap(1, 2);
        }
        let k = t.map(|v| b.p[v as usize].as_vec3());
        if k[0] != k[1] && k[1] != k[2] && k[2] != k[0] {
            out.push(t);
        }
    }
}

pub fn make_panel(m: &MeshData, op: &PanelOp) -> RezeResult<MeshData> {
    cut_in(m, op, false).or_else(|e| if e.message == hangs().message { cut_in(m, op, true) } else { Err(e) })
}

/// The same complaint under the name of the call that was made.
fn hung(name: &str) -> RezeError {
    bad(format!("{name}: the outline hangs over the edge of the body as seen from the outline; move it in or make it smaller"))
}

/// Why an outline does not lie on the body all the way round: it runs into a hole, or over the edge.
fn off_the_body(b: &Build, view: &View, base: &[(DVec2, DVec2)], grow: f64, reach: f64, name: &str) -> RezeError {
    let facing: Vec<[u32; 3]> = b
        .tris
        .iter()
        .filter(|t| {
            let q = t.map(|i| view.flat[i as usize]);
            cross(q[0], q[1], q[2]) > 0.0
        })
        .copied()
        .collect();
    let line: Vec<DVec2> = base.iter().flat_map(|(p, out)| [*p, *p + *out * reach, *p - *out * reach]).collect();
    let tops = line.iter().filter_map(|p| over(b, view, &facing, *p, f64::INFINITY));
    let Some((seed, high, _)) = tops.max_by(|a, z| a.1.total_cmp(&z.1)) else { return hung(name) };
    let mine = patch(b, &facing, seed);
    let skin: Vec<[u32; 3]> = facing.iter().zip(mine).filter(|(_, mine)| *mine).map(|(t, _)| *t).collect();
    let sides = || {
        skin.iter().flat_map(|t| {
            let q = t.map(|i| view.flat[i as usize]);
            [(q[0], q[1]), (q[1], q[2]), (q[2], q[0])]
        })
    };
    let around = |p: DVec2| {
        (0..16).all(|k| {
            let way = DVec2::from_angle(k as f64 * std::f64::consts::TAU / 16.0 + 0.01);
            sides().any(|(a, c)| {
                let (a, c) = (a - p, c - p);
                let (s, t) = (way.perp_dot(a), way.perp_dot(c));
                (s > 0.0) != (t > 0.0) && (a.dot(way) * t - c.dot(way) * s) / (t - s) > 0.0
            })
        })
    };
    let off = |p: DVec2| over(b, view, &skin, p, f64::INFINITY).is_none();
    let near = |p: DVec2| {
        sides()
            .map(|(a, c)| {
                let way = c - a;
                let t = ((p - a).dot(way) / way.length_squared().max(1e-300)).clamp(0.0, 1.0);
                p.distance(a + way * t)
            })
            .fold(f64::INFINITY, f64::min)
    };
    let place = |p: DVec2| {
        let at = view.x * p.x + view.y * p.y + view.d * high;
        format!("near ({:.3}, {:.3}, {:.3}) m", at.x, at.y, at.z)
    };
    // past the edge: off the skin with nothing of it all round, so not a hole
    let out: Vec<DVec2> = line.iter().copied().filter(|p| off(*p) && !around(*p)).collect();
    if !out.is_empty() {
        let what = if name == "opening" { "hole" } else { "outline" };
        let furthest = |points: &mut dyn Iterator<Item = DVec2>| points.map(|p| (near(p), p)).max_by(|a, z| a.0.total_cmp(&z.0));
        let rim = base.iter().map(|(p, away)| *p + *away * grow).filter(|p| off(*p) && !around(*p));
        if let Some((by, p)) = furthest(&mut { rim }) {
            return bad(format!(
                "{name}: the {what} reaches past the edge of the body by about {:.1} mm {}; move it in or make it smaller",
                by * 1e3,
                place(p)
            ));
        }
        return bad(format!(
            "{name}: the {what} comes too close to the edge of the body {}: its rounded rim needs {:.1} mm there; move it in or make it smaller",
            place(out[0]),
            reach * 1e3
        ));
    }
    // how far the outline is from the skin where it has none under it
    let worst = line.iter().copied().filter(|p| off(*p)).map(|p| (near(p), p)).max_by(|a, z| a.0.total_cmp(&z.0));
    let Some((by, p)) = worst else { return hung(name) };
    bad(format!(
        "{name}: this outline crosses a hole that is already in the body, by {:.1} mm {}; move it, or draw both holes as one outline",
        by * 1e3,
        place(p)
    ))
}

fn cut_in(m: &MeshData, op: &PanelOp, explain: bool) -> RezeResult<MeshData> {
    let (gap, depth) = (op.gap, op.depth);
    if !(gap.is_finite() && depth.is_finite() && gap > 0.0 && depth > 0.0) {
        return Err(bad("panel: the gap and the depth must be more than zero"));
    }
    let lip = (gap * 0.8).min(depth * 0.35);
    let mut outline = op.outline.clone();
    if let Outline::Corners { corners, .. } = &mut outline.shape {
        // the gap follows the corner on both sides, so a corner needs room to turn
        corners.iter_mut().for_each(|c| c[2] = c[2].max(gap + 2.0 * lip));
    }
    let ring = section::rings(std::slice::from_ref(&outline))?.rings.remove(0);
    let w = &outline.place;
    let place = |a: [f64; 2], one: f64| {
        DVec3::from_array([0, 4, 8].map(|i| w[i] * a[0] + w[i + 1] * a[1] + w[i + 3] * one))
    };
    let d = DVec3::new(w[2], w[6], w[10])
        .try_normalize()
        .ok_or_else(|| bad("panel: the outline has no direction"))?;
    let x = (DVec3::new(w[0], w[4], w[8]) - d * d.dot(DVec3::new(w[0], w[4], w[8])))
        .try_normalize()
        .ok_or_else(|| bad("panel: the outline has no width"))?;
    let y = d.cross(x);
    let mut b = Build::from_mesh(m);
    let mut view = View {
        x,
        y,
        d,
        flat: b.p.iter().map(|p| DVec2::new(p.dot(x), p.dot(y))).collect(),
        high: b.p.iter().map(|p| p.dot(d)).collect(),
    };
    let flat = |v: DVec3| DVec2::new(v.dot(x), v.dot(y));
    // a hair off, so that a centered outline never runs exactly through the points of the body
    let size = view.flat.iter().fold(0.0f64, |s, p| s.max(p.distance(view.flat[0])));
    let hair = DVec2::new(1.37e-7, 0.83e-7) * size.max(1e-3);
    let mut base: Vec<(DVec2, DVec2)> = Vec::new();
    for q in &ring[..ring.len() - 1] {
        let (p, t) = (flat(place(q.p, 1.0)) + hair, flat(place(q.d, 0.0)));
        let out = DVec2::new(t.y, -t.x).normalize_or_zero();
        if base.last().is_none_or(|l| l.0.distance(p) > size * 1e-7) {
            base.push((p, out));
        }
    }
    let n = base.len();
    let area: f64 = (0..n).map(|i| base[i].0.perp_dot(base[(i + 1) % n].0)).sum();
    if area < 0.0 {
        base.reverse();
        base.iter_mut().for_each(|q| q.1 = -q.1);
    }

    if explain {
        let name = if op.part == PanelPart::Panel { "panel" } else { "opening" };
        return Err(off_the_body(&b, &view, &base, if op.part == PanelPart::Panel { 0.0 } else { gap / 2.0 }, gap / 2.0 + lip, name));
    }

    // only what lies near the outline is looked at closely
    let room = DVec2::splat(gap + 3.0 * lip);
    let lo = base.iter().fold(DVec2::INFINITY, |a, q| a.min(q.0)) - room;
    let hi = base.iter().fold(DVec2::NEG_INFINITY, |a, q| a.max(q.0)) + room;
    let (mut front, mut back, mut rest) = (Vec::new(), Vec::new(), Vec::new());
    for t in &b.tris {
        let q = t.map(|i| view.flat[i as usize]);
        let (a, z) = (q[0].min(q[1]).min(q[2]), q[0].max(q[1]).max(q[2]));
        if a.x > hi.x || a.y > hi.y || z.x < lo.x || z.y < lo.y {
            rest.push(*t);
            continue;
        }
        match cross(q[0], q[1], q[2]) {
            a if a > 0.0 => front.push(*t),
            a if a < 0.0 => back.push([t[0], t[2], t[1]]),
            _ => rest.push(*t),
        }
    }
    let seed = over(&b, &view, &front, base[0].0, f64::INFINITY).ok_or_else(hangs)?;
    let mine = patch(&b, &front, seed.0);
    let mut others = Vec::new();
    let mut k = 0;
    front.retain(|t| {
        k += 1;
        if !mine[k - 1] {
            others.push(*t);
        }
        mine[k - 1]
    });
    let loose: Vec<[u32; 3]> = others;

    // offsets in the view that measure right on the slanted surface
    let sign = if op.part == PanelPart::Panel { -1.0 } else { 1.0 };
    let (mut cut, mut wall) = (Vec::new(), Vec::new());
    let (mut heights, mut faces) = (Vec::new(), Vec::new());
    for (p, out) in &base {
        let (_, h, normal) = over(&b, &view, &front, *p, f64::INFINITY).ok_or_else(hangs)?;
        let e = x * out.x + y * out.y;
        let slope = normal.dot(e) / normal.dot(d).max(0.05);
        let half = gap / 2.0 / slope.hypot(1.0);
        let angle = (-sign * normal.dot(e)).clamp(-1.0, 1.0).acos();
        let round = lip * angle.sin() * (angle / 2.0).tan();
        wall.push(*p + *out * sign * half);
        cut.push(*p + *out * sign * (half + round));
        heights.push(h);
        faces.push(normal.dot(d).abs());
    }
    let skin = split(&mut b, &mut view, &front, &cut)?;

    let mut tris: Vec<[u32; 3]> = Vec::new();
    // the rounded edge, then the wall
    let edge = |b: &mut Build, tris: &mut Vec<[u32; 3]>, line: &Line| -> Line {
        let mut last = line.clone();
        let normals: Vec<(DVec3, DVec3, DVec3)> = line
            .iter()
            .map(|(s, v)| {
                let k = (s.floor() as usize) % n;
                let out = base[k].1.lerp(base[(k + 1) % n].1, s.fract()).normalize_or_zero();
                let e = (x * out.x + y * out.y) * -sign;
                (b.p[*v as usize], b.n[*v as usize], e)
            })
            .collect();
        for q in 1..=LIP_STEPS {
            let t = q as f64 / LIP_STEPS as f64;
            let next: Line = line
                .iter()
                .zip(&normals)
                .map(|((s, _), (p, m, e))| {
                    let angle = m.dot(*e).clamp(-1.0, 1.0).acos();
                    let k = if angle.sin() < 1e-6 {
                        m.lerp(*e, t)
                    } else {
                        (*m * ((1.0 - t) * angle).sin() + *e * (t * angle).sin()) / angle.sin()
                    };
                    let k = k.normalize_or(*e);
                    let at = *p - *m * lip + k * lip;
                    (*s, b.push(at, k, flat(at)))
                })
                .collect();
            for i in 0..line.len() {
                let j = (i + 1) % line.len();
                let (p, q, r, s) = (last[i].1, last[j].1, next[j].1, next[i].1);
                let mut two = [[p, r, q], [p, s, r]];
                if sign > 0.0 {
                    two.iter_mut().for_each(|t| t.swap(1, 2));
                }
                let same = |a: u32, c: u32| b.p[a as usize].as_vec3() == b.p[c as usize].as_vec3();
                tris.extend(two.iter().filter(|t| !same(t[0], t[1]) && !same(t[1], t[2]) && !same(t[2], t[0])));
            }
            last = next;
        }
        last
    };
    let rim = edge(&mut b, &mut tris, &skin.line);
    // the wall's far end: same normals as the near end, so it shades flat across
    let close = |b: &mut Build, tris: &mut Vec<[u32; 3]>, far: &Line| {
        let ends: Line = far
            .iter()
            .map(|(s, v)| {
                let k = (s.floor() as usize) % n;
                let out = base[k].1.lerp(base[(k + 1) % n].1, s.fract()).normalize_or_zero();
                let e = (x * out.x + y * out.y) * -sign;
                let p = b.p[*v as usize];
                (*s, b.push(p, e, DVec2::new(flat(p).x, p.dot(d))))
            })
            .collect();
        zip(b, &rim, &ends, n, sign < 0.0, tris);
    };
    if op.part == PanelPart::Panel {
        let floor = split(&mut b, &mut view, &front, &wall)?;
        let (inside, line) = lower(&mut b, &mut view, &floor.inside, &floor.line, depth, true);
        close(&mut b, &mut tris, &line);
        tris.extend(skin.inside);
        tris.extend(inside.iter().map(|t| [t[0], t[2], t[1]]));
        b.tris = tris;
        b.tidy();
        return b.finish();
    }

    // how thick the body is under the outline: the least straight down, and the most as a wall
    // measures, square to its two sides
    let mut thick = (f64::INFINITY, 0.0f64);
    let mut behind = None;
    for ((p, h), face) in wall.iter().zip(&heights).zip(&faces) {
        match over(&b, &view, &back, *p, h - 1e-9 * size) {
            Some((t, low, under)) => {
                thick.1 = thick.1.max((h - low) * face.max(under.dot(d).abs()));
                if h - low < thick.0 {
                    thick.0 = h - low;
                    behind = Some(t);
                }
            }
            None => return Err(hangs()),
        }
    }
    let deep = depth + gap;
    if thick.1 <= deep + gap {
        // a thin wall: go right through
        let mine = patch(&b, &back, behind.ok_or_else(hangs)?);
        let (mut layer, mut kept) = (Vec::new(), Vec::new());
        for (t, mine) in back.iter().zip(mine) {
            if mine { layer.push(*t) } else { kept.push(*t) }
        }
        let far = split(&mut b, &mut view, &layer, &wall)?;
        close(&mut b, &mut tris, &far.line);
        kept.extend(far.outside);
        tris.extend(kept.iter().map(|t| [t[0], t[2], t[1]]));
    } else if thick.0 <= deep + gap {
        return Err(bad(format!(
            "opening: the body is only {:.1} mm thick under part of the outline and the hole is {:.1} mm deep; use a smaller depth, or shell() the body first",
            thick.0 * 1e3,
            deep * 1e3
        )));
    } else {
        let floor = split(&mut b, &mut view, &front, &wall)?;
        let (inside, line) = lower(&mut b, &mut view, &floor.inside, &floor.line, deep, false);
        close(&mut b, &mut tris, &line);
        tris.extend(inside);
        tris.extend(back.iter().map(|t| [t[0], t[2], t[1]]));
    }
    tris.extend(skin.outside);
    tris.extend(loose);
    tris.extend(rest);
    b.tris = tris;
    b.tidy();
    b.finish()
}

/// A copy of a patch moved straight in by `by`.
fn lower(b: &mut Build, view: &mut View, tris: &[[u32; 3]], line: &Line, by: f64, flip: bool) -> (Vec<[u32; 3]>, Line) {
    view.catch_up(b);
    let mut to: HashMap<u32, u32> = HashMap::new();
    let mut go = |v: u32| {
        *to.entry(v).or_insert_with(|| {
            let i = v as usize;
            let n = if flip { -b.n[i] } else { b.n[i] };
            view.flat.push(view.flat[i]);
            view.high.push(view.high[i] - by);
            b.push(b.p[i] - view.d * by, n, b.uv[i])
        })
    };
    let tris = tris.iter().map(|t| t.map(&mut go)).collect();
    (tris, line.iter().map(|(s, v)| (*s, go(*v))).collect())
}
