//! Faces of two solids that lie in one plane.
//!
//! The kernel settles which of two flush faces is on top only when their coordinates are equal to
//! the last bit. On a turned part they are a rounding step apart, and skins with no thickness stay
//! behind. So the two solids go in seen along the normals of their flush faces: there such a face
//! is one number, the same for both. A cut comes out the same through any such change of axes, and
//! corners that were there before get their old place back.

use super::*;
use glam::DMat3;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// So many faces of the smaller solid are compared, the largest ones.
const FACES: usize = 2000;

type Place = (u64, u64, u64);

fn place(p: DVec3) -> Place {
    ((p.x + 0.0).to_bits(), (p.y + 0.0).to_bits(), (p.z + 0.0).to_bits())
}

/// The axes a cut is made along.
pub(super) struct Frame {
    into: DMat3,
    back: DMat3,
    /// By axis, the level and local rounding allowance of each flush face.
    flat: [Vec<(f64, f64)>; 3],
    /// corners of flush faces, seen along the axes
    known: FastMap<Place, DVec3>,
}

fn snap(levels: &[(f64, f64)], x: f64) -> f64 {
    levels.iter().find(|&&(y, near)| (x - y).abs() <= near).map_or(x, |&(y, _)| y)
}

impl Frame {
    pub(super) fn enter(&self, p: DVec3) -> DVec3 {
        if let Some(q) = self.known.get(&place(p)) {
            return *q;
        }
        let mut q = self.into * p;
        for k in 0..3 {
            q[k] = snap(&self.flat[k], q[k]);
        }
        q
    }

    pub(super) fn leave(&self, q: DVec3) -> DVec3 {
        self.back * q
    }
}

/// Where the corners of both solids were, by where they are along the axes.
#[derive(Default)]
pub(super) struct Homes(FastMap<Place, DVec3>);

impl Homes {
    /// Moves the points of a kernel mesh onto the axes.
    pub(super) fn enter(&mut self, frame: &Frame, g: &mut MeshGLP<f64, u32>) {
        for v in g.vert_properties.chunks_exact_mut(g.num_prop as usize) {
            let p = DVec3::new(v[0], v[1], v[2]);
            let q = frame.enter(p);
            self.0.entry(place(q)).or_insert(p);
            [v[0], v[1], v[2]] = q.to_array();
        }
    }

    pub(super) fn leave(&self, frame: &Frame, g: &mut MeshGLP<f64, u32>) {
        for v in g.vert_properties.chunks_exact_mut((g.num_prop as usize).max(3)) {
            let q = DVec3::new(v[0], v[1], v[2]);
            let p = self.0.get(&place(q)).copied().unwrap_or_else(|| frame.leave(q));
            [v[0], v[1], v[2]] = p.to_array();
        }
    }

    pub(super) fn add(&mut self, o: Homes) {
        for (q, p) in o.0 {
            self.0.entry(q).or_insert(p);
        }
    }
}

struct Flat {
    normal: DVec3,
    points: [DVec3; 3],
    area: f64,
    bounds: Aabb,
    /// all triangles of this plane
    tris: Vec<u32>,
}

fn flat(s: &Solid, t: u32) -> Option<Flat> {
    let points = s.points(t);
    let n = cross(points);
    let area = n.length();
    (area > 1e-30).then(|| Flat { normal: n / area, points, area, bounds: Aabb::of(points.into_iter()), tris: vec![t] })
}

/// The planes of a solid, the largest first cut to a sensible number, in order of `normal.x`.
fn planes(s: &Solid, tris: &[u32], near: f64) -> Vec<Flat> {
    let mut all: Vec<Flat> = Vec::new();
    let mut seen: FastMap<(i64, i64, i64, i64), u32> = FastMap::default();
    for f in tris.iter().filter_map(|&t| flat(s, t)) {
        let [x, y, z] = (f.normal * 4096.0).to_array().map(|v| v.round() as i64);
        let key = (x, y, z, (f.normal.dot(f.points[0]) / (4.0 * near)).round() as i64);
        match seen.get(&key) {
            Some(&i) => {
                let g = &mut all[i as usize];
                g.tris.extend(&f.tris);
                g.bounds.min = g.bounds.min.min(f.bounds.min);
                g.bounds.max = g.bounds.max.max(f.bounds.max);
                if f.area > g.area {
                    (g.normal, g.points, g.area) = (f.normal, f.points, f.area);
                }
            }
            None => {
                seen.insert(key, all.len() as u32);
                all.push(f);
            }
        }
    }
    if all.len() > FACES {
        all.sort_by(|a, b| b.area.total_cmp(&a.area));
        all.truncate(FACES);
    }
    all.sort_by(|a, b| a.normal.x.total_cmp(&b.normal.x));
    all
}

/// A distant part can widen the search, but cannot close a real gap here.
/// Project each coordinate's rounding onto the face normal. Translating a
/// face in its own plane need not make the distance to it less precise.
fn local_slack(p: [DVec3; 3], q: [DVec3; 3], normal: DVec3, near: f64) -> f64 {
    if near <= WRITTEN {
        return near;
    }
    let reach = p.into_iter().chain(q).fold(DVec3::ZERO, |v, x| v.max(x.abs()));
    near.min(WRITTEN.max(reach.dot(normal.abs()) * 2.0 * f32::EPSILON as f64))
}

/// Do the two lie in one plane, as far as single precision can tell?
fn flush(f: &Flat, g: &Flat, near: f64) -> Option<f64> {
    if f.normal.dot(g.normal).abs() < 0.9999 || !f.bounds.overlaps(&g.bounds, near) {
        return None;
    }
    let (wide, other) = if f.area >= g.area { (f, g) } else { (g, f) };
    let near = local_slack(f.points, g.points, wide.normal, near);
    other.points.iter().all(|p| (*p - wide.points[0]).dot(wide.normal).abs() <= near).then_some(near)
}

/// Along which axis of the world do both lie at the very same number?
fn exact(f: &Flat, g: &Flat) -> Option<usize> {
    (0..3).find(|&k| f.points.iter().chain(&g.points).all(|p| p[k] == f.points[0][k]))
}

/// One pair of flush faces.
struct Pair {
    /// a triangle of the finer solid, a plane of the other
    tri: u32,
    plane: u32,
    exact: bool,
    normal: DVec3,
    at: DVec3,
    weight: f64,
    near: f64,
}

/// A frame may move both ends of an edge by up to 16 rounding steps.
/// A detail outside the other solid cannot constrain a join here.
fn frame_slack((s, tris): (&Solid, &[u32]), other: &Aabb, near: f64) -> f64 {
    let mut shortest = (32.0 * near).powi(2);
    for &t in tris {
        let p = s.points(t);
        for k in 0..3 {
            let d = p[k].distance_squared(p[(k + 1) % 3]);
            if d > 0.0 && d < shortest && Aabb::of(p.into_iter()).overlaps(other, near) {
                shortest = d;
            }
        }
    }
    shortest.sqrt() / 32.0
}

fn matches((fine, tris): (&Solid, &[u32]), (other, few): (&Solid, &[u32]), near: f64) -> (Vec<Flat>, Vec<Pair>) {
    let planes = planes(other, few, near);
    let find = |&t: &u32| -> Vec<Pair> {
        let Some(f) = flat(fine, t).filter(|f| f.bounds.overlaps(&other.bounds, near)) else { return Vec::new() };
        let mut out = Vec::new();
        for x in [f.normal.x, -f.normal.x] {
            let from = planes.partition_point(|g| g.normal.x < x - 0.015);
            for (i, g) in planes[from..].iter().enumerate().take_while(|(_, g)| g.normal.x <= x + 0.015) {
                let Some(near) = flush(&f, g, near) else { continue };
                let wide = if f.area >= g.area { &f } else { g };
                let world = exact(&f, g);
                let normal = world.map_or(wide.normal, |k| DVec3::AXES[k]);
                out.push(Pair { tri: t, plane: (from + i) as u32, exact: world.is_some(), normal, at: wide.points[0], weight: f.area.min(g.area), near });
            }
        }
        out
    };
    let pairs = if tris.len() < 4000 { tris.iter().flat_map(find).collect() } else { tris.par_iter().flat_map_iter(find).collect() };
    (planes, pairs)
}

/// The axes that make flush faces of the two solids equal, or None when they already are or there
/// are none.
pub(super) fn frame(a: (&Solid, &[u32]), b: (&Solid, &[u32]), tol: f64) -> Option<Frame> {
    let (a, b) = if a.1.len() >= b.1.len() { (a, b) } else { (b, a) };
    let (mut planes, mut pairs) = matches(a, b, tol);
    if pairs.iter().all(|p| p.exact) {
        return None;
    }
    // Only cuts that move a plane need a check for very short edges.
    let near = frame_slack(a, &b.0.bounds, tol).min(frame_slack(b, &a.0.bounds, tol));
    if near < tol {
        (planes, pairs) = matches(a, b, near);
        if pairs.iter().all(|p| p.exact) {
            return None;
        }
    }
    let (fine, other) = (a.0, b.0);
    // What is equal already must stay so; of the rest the largest faces count most.
    pairs.sort_by(|p, q| q.exact.cmp(&p.exact).then(q.weight.total_cmp(&p.weight)));
    let mut axes: Vec<DVec3> = Vec::new();
    for p in &pairs {
        let free = match axes[..] {
            [] => true,
            [u] => u.cross(p.normal).length() > 0.2,
            [u, v] => u.cross(v).dot(p.normal).abs() > 0.1,
            _ => break,
        };
        if free {
            axes.push(p.normal);
        }
    }
    if axes.len() == 1 {
        axes.push(axes[0].any_orthonormal_vector());
    }
    if axes.len() == 2 {
        axes.push(axes[0].cross(axes[1]).normalize());
    }
    let [u, v, mut w] = axes[..] else { return None };
    if u.cross(v).dot(w) < 0.0 {
        w = -w;
    }
    let into = DMat3::from_cols(u, v, w).transpose();
    let mut f = Frame { into, back: into.inverse(), flat: Default::default(), known: FastMap::default() };
    let mut helps = false;
    let mut seen: FastMap<(u32, usize, u64), ()> = FastMap::default();
    for p in &pairs {
        let Some(k) = (0..3).find(|&k| into.row(k).cross(p.normal).length() < 1e-3) else { continue };
        let x = (into * p.at)[k];
        let near = p.near;
        let x = f.flat[k].iter().copied().find(|&(y, r)| (x - y).abs() <= near + r).map_or_else(|| {
            f.flat[k].push((x, near));
            x
        }, |(y, _)| y);
        helps |= !p.exact;
        // once is enough for all corners of a plane, unless another plane lies so close that its number took over
        let again = seen.insert((p.plane, k, x.to_bits()), ()).is_some();
        let contested = f.flat[k].iter().any(|&(y, _)| y != x && (x - y).abs() <= 32.0 * near);
        let whole: &[u32] = if again && !contested { &[] } else { &planes[p.plane as usize].tris };
        let corners = fine.points(p.tri).into_iter().chain(whole.iter().flat_map(|&t| other.points(t)));
        for c in corners {
            let q = f.known.entry(place(c)).or_insert_with(|| into * c);
            // a plane seen from a small face leans a little when followed far
            if (q[k] - x).abs() <= 16.0 * near {
                q[k] = x;
            }
        }
    }
    if !helps {
        return None;
    }
    let done: Vec<Place> = f.known.keys().copied().collect();
    for c in done {
        let q = f.known.get_mut(&c).expect("just listed");
        for k in 0..3 {
            q[k] = snap(&f.flat[k], q[k]);
        }
    }
    Some(f)
}

/// Do the two lie against each other, face to face, over some area? Touching along an edge or at a
/// point is not enough.
pub(super) fn face_to_face(a: &MeshData, b: &MeshData) -> bool {
    let [x, y] = [a, b].map(|m| Aabb::of(m.positions.iter().map(|p| dvec(*p))));
    let tol = slack(BooleanOp::Union, rounding(&x, &y));
    if !x.overlaps(&y, tol) {
        return false;
    }
    let pad = (2.0 * tol) as f32;
    let near_b = strip::boxes(a, Some((&strip::reach(&y), pad)));
    let near_a = strip::boxes(b, Some((&strip::reach(&x), pad)));
    let points = |m: &MeshData, t: u32| m.indices[t as usize].map(|i| dvec(m.positions[i as usize]));
    let found = AtomicBool::new(false);
    strip::pairs(&near_b, &near_a, pad, 0, &|s, t| {
        if !found.load(Relaxed) && against(points(a, s), points(b, t), tol) {
            found.store(true, Relaxed);
        }
    });
    found.into_inner()
}

/// Do two triangles of one plane look at each other and share some of their area?
fn against(p: [DVec3; 3], q: [DVec3; 3], tol: f64) -> bool {
    let (m, n) = (cross(p), cross(q));
    let (size_p, size_q) = (m.length(), n.length());
    if size_p.min(size_q) <= 1e-30 || m.dot(n) > -0.9999 * size_p * size_q {
        return false;
    }
    let (wide, other, up) = if size_p >= size_q { (p, q, m / size_p) } else { (q, p, n / size_q) };
    let local = local_slack(p, q, up, tol);
    let offset = other.iter().map(|x| (*x - wide[0]).dot(up).abs()).fold(0.0, f64::max);
    if offset > local {
        return false;
    }
    let long = |t: [DVec3; 3]| (0..3).map(|k| t[k].distance_squared(t[(k + 1) % 3])).fold(0.0, f64::max).sqrt();
    let (a, b) = (long(p), long(q));
    // The written rounding step may itself be wider than a thin face. Use
    // the smaller altitude as an upper bound on the scale of contact.
    let tol = local.min((size_p / a).min(size_q / b) / 32.0);
    if offset > tol {
        return false;
    }
    // what is left of the one inside the three sides of the other
    let mut left = other.to_vec();
    for k in 0..3 {
        let inward = up.cross(wide[(k + 1) % 3] - wide[k]);
        let off = |x: DVec3| (x - wide[k]).dot(inward);
        let mut kept = Vec::with_capacity(left.len() + 1);
        for (i, &x) in left.iter().enumerate() {
            let y = left[(i + 1) % left.len()];
            let (dx, dy) = (off(x), off(y));
            if dx >= 0.0 {
                kept.push(x);
            }
            if (dx > 0.0 && dy < 0.0) || (dx < 0.0 && dy > 0.0) {
                kept.push(x + (y - x) * (dx / (dx - dy)));
            }
        }
        left = kept;
        if left.len() < 3 {
            return false;
        }
    }
    let area = (1..left.len() - 1).map(|i| cross([left[0], left[i], left[i + 1]])).sum::<DVec3>().length();
    // Reject strips along an edge, without masking a substantial fraction
    // of the smaller triangle when the contact itself is microscopic.
    area > (16.0 * tol * a.min(b)).min(size_p.min(size_q) / 256.0)
}
