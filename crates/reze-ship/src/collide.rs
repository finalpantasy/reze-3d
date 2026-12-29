//! Collision shapes for each moving part: a box, a capsule, one hull, or several hulls.
//! The fit error says how far the shape's surface sits from the model's surface.
use crate::lod::Soup;
use glam::Vec3;
use parry3d::math::Vector;
use parry3d::query::PointQuery;
use parry3d::shape::TriMesh;
use parry3d::transformation::try_convex_hull;
use rayon::prelude::*;
use serde_json::{json, Value};

#[derive(Clone)]
pub struct Shape {
    /// "box", "capsule" or "hull"
    pub kind: &'static str,
    pub points: Vec<Vec3>,
    pub tris: Vec<[u32; 3]>,
    pub data: Value,
}

pub struct Fit {
    pub shapes: Vec<Shape>,
    /// the farthest any shape sticks out of the model (world units)
    pub error: f32,
    /// farthest model point left outside every shape
    pub uncovered: f32,
}

fn v(p: Vector) -> Vec3 {
    Vec3::new(p.x, p.y, p.z)
}
fn pv(p: Vec3) -> Vector {
    Vector::new(p.x, p.y, p.z)
}

/// Keep at most ~64 outermost points, which engines can use as they are.
fn thin(points: &[Vector]) -> Vec<Vector> {
    if points.len() <= 64 {
        return points.to_vec();
    }
    // look at each place once: triangles repeat their corners
    let mut seen = std::collections::HashSet::with_capacity(points.len());
    let mut points: Vec<Vector> = points.iter().rev().filter(|p| seen.insert([p.x, p.y, p.z].map(f32::to_bits))).copied().collect();
    points.reverse();
    let mut keep = vec![false; points.len()];
    for i in 0..96 {
        let y = 1.0 - 2.0 * (i as f32 + 0.5) / 96.0;
        let r = (1.0 - y * y).sqrt();
        let a = i as f32 * 2.399_963;
        let dir = Vec3::new(r * a.cos(), y, r * a.sin());
        let best = (0..points.len()).max_by(|&a, &b| v(points[a]).dot(dir).total_cmp(&v(points[b]).dot(dir)));
        if let Some(b) = best {
            keep[b] = true;
        }
    }
    points.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

fn hull(points: &[Vector]) -> Option<Shape> {
    #[cfg(test)]
    tests::HULLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (p, t) = try_convex_hull(points).ok()?;
    let (p, t) = if p.len() > 64 { try_convex_hull(&thin(&p)).ok()? } else { (p, t) };
    let points: Vec<Vec3> = p.into_iter().map(v).collect();
    Some(Shape { kind: "hull", data: json!({"vertices": points.len()}), points, tris: t })
}

fn box_shape(axes: [Vec3; 3], points: &[Vector]) -> (Shape, f32) {
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for &p in points {
        let q = Vec3::new(v(p).dot(axes[0]), v(p).dot(axes[1]), v(p).dot(axes[2]));
        lo = lo.min(q);
        hi = hi.max(q);
    }
    let half = ((hi - lo) / 2.0).max(Vec3::splat(5e-4));
    let mid = (hi + lo) / 2.0;
    let center = axes[0] * mid.x + axes[1] * mid.y + axes[2] * mid.z;
    let corners: Vec<Vec3> = (0..8)
        .map(|i| {
            let s = |bit: usize| if i >> bit & 1 == 1 { 1.0 } else { -1.0 };
            center + axes[0] * half.x * s(0) + axes[1] * half.y * s(1) + axes[2] * half.z * s(2)
        })
        .collect();
    let tris = [[0, 4, 6], [0, 6, 2], [1, 3, 7], [1, 7, 5], [0, 1, 5], [0, 5, 4], [2, 6, 7], [2, 7, 3], [0, 2, 3], [0, 3, 1], [4, 5, 7], [4, 7, 6]];
    let rotation = glam::Quat::from_mat3(&glam::Mat3::from_cols(axes[0], axes[1], axes[2]));
    let data = json!({"center": center.to_array(), "half_extents": half.to_array(), "rotation": rotation.to_array()});
    (Shape { kind: "box", points: corners, tris: tris.to_vec(), data }, half.x * half.y * half.z)
}

/// Principal directions of a point cloud (Jacobi rotations on its covariance).
fn principal_axes(points: &[Vector]) -> [Vec3; 3] {
    let mean = points.iter().fold(Vec3::ZERO, |s, &p| s + v(p)) / points.len().max(1) as f32;
    let mut c = [[0.0f64; 3]; 3];
    for &p in points {
        let d = v(p) - mean;
        for i in 0..3 {
            for j in 0..3 {
                c[i][j] += (d[i] * d[j]) as f64;
            }
        }
    }
    let mut r = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0f64]];
    for _ in 0..24 {
        for (p, q) in [(0, 1), (0, 2), (1, 2)] {
            if c[p][q].abs() < 1e-12 {
                continue;
            }
            let angle = 0.5 * (2.0 * c[p][q]).atan2(c[q][q] - c[p][p]);
            let (s, co) = angle.sin_cos();
            for k in 0..3 {
                let (a, b) = (c[k][p], c[k][q]);
                c[k][p] = co * a - s * b;
                c[k][q] = s * a + co * b;
            }
            for k in 0..3 {
                let (a, b) = (c[p][k], c[q][k]);
                c[p][k] = co * a - s * b;
                c[q][k] = s * a + co * b;
                let (a, b) = (r[k][p], r[k][q]);
                r[k][p] = co * a - s * b;
                r[k][q] = s * a + co * b;
            }
        }
    }
    let x = Vec3::new(r[0][0] as f32, r[1][0] as f32, r[2][0] as f32).normalize();
    let y = Vec3::new(r[0][1] as f32, r[1][1] as f32, r[2][1] as f32).normalize();
    [x, y, x.cross(y)]
}

fn boxes(points: &[Vector]) -> Shape {
    let (straight, a) = box_shape([Vec3::X, Vec3::Y, Vec3::Z], points);
    let (turned, b) = box_shape(principal_axes(points), points);
    if b < a * 0.9 {
        turned
    } else {
        straight
    }
}

fn capsule(points: &[Vector]) -> Shape {
    let b = boxes(points);
    let c = Vec3::from_slice(&b.points.iter().fold([0.0; 3], |s, p| [s[0] + p.x / 8.0, s[1] + p.y / 8.0, s[2] + p.z / 8.0]));
    let edges = [b.points[1] - b.points[0], b.points[2] - b.points[0], b.points[4] - b.points[0]];
    let axis = edges.into_iter().max_by(|a, b| a.length().total_cmp(&b.length())).unwrap_or(Vec3::Y).normalize_or(Vec3::Y);
    let radial = |p: Vec3| (p - c).reject_from_normalized(axis).length();
    let r = points.iter().map(|&p| radial(v(p))).fold(5e-4, f32::max);
    let h = points
        .iter()
        .map(|&p| (v(p) - c).dot(axis).abs() - (r * r - radial(v(p)).powi(2)).max(0.0).sqrt())
        .fold(0.0, f32::max);
    let side = axis.any_orthonormal_vector();
    let other = axis.cross(side);
    const SEG: u32 = 16;
    let mut pts = vec![c - axis * (h + r)];
    for (end, ring) in [(-1.0, 1), (-1.0, 2), (-1.0, 3), (1.0, 3), (1.0, 2), (1.0, 1)] {
        let lat = ring as f32 / 3.0 * std::f32::consts::FRAC_PI_2;
        let (up, out) = (lat.cos(), lat.sin());
        for s in 0..SEG {
            let a = s as f32 / SEG as f32 * std::f32::consts::TAU;
            pts.push(c + axis * end * (h + r * up) + (side * a.cos() + other * a.sin()) * r * out);
        }
    }
    pts.push(c + axis * (h + r));
    let mut tris = Vec::new();
    let top = pts.len() as u32 - 1;
    for s in 0..SEG {
        let n = (s + 1) % SEG;
        tris.push([0, 1 + n, 1 + s]);
        for ring in 0..5 {
            let (a, b) = (1 + ring * SEG, 1 + (ring + 1) * SEG);
            tris.push([a + s, a + n, b + n]);
            tris.push([a + s, b + n, b + s]);
        }
        tris.push([top, 1 + 5 * SEG + s, 1 + 5 * SEG + n]);
    }
    let data = json!({"a": (c - axis * h).to_array(), "b": (c + axis * h).to_array(), "radius": r});
    Shape { kind: "capsule", points: pts, tris, data }
}

/// Face planes (outward normal, offset) of a closed convex shape.
fn planes(s: &Shape) -> Vec<(Vec3, f32)> {
    let mid = s.points.iter().fold(Vec3::ZERO, |a, &b| a + b) / s.points.len().max(1) as f32;
    s.tris
        .iter()
        .filter_map(|t| {
            let [a, b, c] = t.map(|i| s.points[i as usize]);
            let n = (b - a).cross(c - a).try_normalize()?;
            let n = if n.dot(a - mid) < 0.0 { -n } else { n };
            Some((n, n.dot(a)))
        })
        .collect()
}

fn volume(s: &Shape) -> f32 {
    s.tris
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| s.points[i as usize] - s.points[0]);
            a.dot(b.cross(c))
        })
        .sum::<f32>()
        .abs()
        / 6.0
}

/// The model as something with an inside: a voxel grid flooded from outside.
/// Small cracks are closed first, so a cab with a gap in it stays solid.
struct Solid {
    mesh: TriMesh,
    low: Vec3,
    cell: f32,
    size: [usize; 3],
    outside: Vec<bool>,
}

impl Solid {
    fn new(soup: &Soup, tolerance: f32) -> Option<Solid> {
        let mesh = soup.mesh()?;
        let b = mesh.local_aabb();
        let (min, max) = (v(b.mins), v(b.maxs));
        let cell = (tolerance / 5.0).max((max - min).max_element() / 220.0).max(1e-4);
        let close = (tolerance * 0.2 / cell).round().clamp(1.0, 2.0) as usize;
        let pad = close + 2;
        let low = min - Vec3::splat(pad as f32 * cell);
        let size: [usize; 3] = std::array::from_fn(|k| ((max - min)[k] / cell) as usize + 2 * pad + 1);
        let mut solid = vec![false; size[0] * size[1] * size[2]];
        for t in &soup.tris {
            let [a, b, c] = t.map(|i| v(soup.points[i as usize]));
            let steps = (((b - a).length().max((c - a).length()).max((c - b).length()) / (cell * 0.5)).ceil() as usize).clamp(1, 2000);
            for i in 0..=steps {
                for j in 0..=steps - i {
                    let p = a + (b - a) * (i as f32 / steps as f32) + (c - a) * (j as f32 / steps as f32) - low;
                    let q: [usize; 3] = std::array::from_fn(|k| ((p[k] / cell) as usize).min(size[k] - 1));
                    solid[q[0] + size[0] * (q[1] + size[1] * q[2])] = true;
                }
            }
        }
        let step = [1, size[0], size[0] * size[1]];
        let neighbours = |i: usize| {
            let q = [i % size[0], i / size[0] % size[1], i / step[2]];
            (0..3).flat_map(move |k| [(q[k] > 0).then(|| i - step[k]), (q[k] + 1 < size[k]).then(|| i + step[k])]).flatten()
        };
        let grow = |set: &mut Vec<bool>, times: usize| {
            for _ in 0..times {
                let old = set.clone();
                for i in (0..old.len()).filter(|&i| old[i]) {
                    neighbours(i).for_each(|n| set[n] = true);
                }
            }
        };
        grow(&mut solid, close);
        let mut outside = vec![false; solid.len()];
        let mut todo = vec![0usize];
        outside[0] = true;
        while let Some(i) = todo.pop() {
            for n in neighbours(i) {
                if !solid[n] && !outside[n] {
                    outside[n] = true;
                    todo.push(n);
                }
            }
        }
        grow(&mut outside, close);
        Some(Solid { mesh, low, cell, size, outside })
    }

    fn outside(&self, p: Vec3) -> bool {
        let p = (p - self.low) / self.cell;
        if p.min_element() < 0.0 || (0..3).any(|k| p[k] >= self.size[k] as f32) {
            return true;
        }
        self.outside[p.x as usize + self.size[0] * (p.y as usize + self.size[1] * p.z as usize)]
    }

    /// The farthest any point of the shape's surface gets outside the model.
    fn stick_out(&self, s: &Shape, tolerance: f32) -> f32 {
        self.stick_past(s, tolerance, 0.0, f32::MAX)
    }

    /// The same, but at least `from` (anything nearer is not measured), and
    /// giving up as soon as `stop` is passed.
    fn stick_past(&self, s: &Shape, tolerance: f32, from: f32, stop: f32) -> f32 {
        let mut worst = from;
        // the last point measured: one close to it cannot be much farther out
        let (mut last, mut far) = (Vec3::ZERO, f32::MAX);
        let mut look = |p: Vec3, worst: &mut f32| {
            if self.outside(p) && far + p.distance(last) > *worst {
                (last, far) = (p, self.mesh.project_local_point(pv(p), true).point.distance(pv(p)));
                *worst = worst.max(far);
            }
        };
        for t in &s.tris {
            let [a, b, c] = t.map(|i| s.points[i as usize]);
            let longest = (b - a).length().max((c - a).length()).max((c - b).length());
            let steps = ((longest / (tolerance * 0.5).max(1e-4)).ceil() as usize).clamp(1, 80);
            for i in 0..=steps {
                for j in 0..=steps - i {
                    look(a + (b - a) * (i as f32 / steps as f32) + (c - a) * (j as f32 / steps as f32), &mut worst);
                }
                if worst > stop {
                    return worst;
                }
            }
        }
        worst
    }
}

/// Farthest model point left outside every shape.
fn uncovered(shapes: &[Shape], samples: &[Vector]) -> f32 {
    let all: Vec<_> = shapes.iter().map(planes).collect();
    samples
        .iter()
        .map(|&p| {
            let p = v(p);
            all.iter().map(|f| f.iter().map(|(n, d)| n.dot(p) - d).fold(0.0, f32::max)).fold(f32::MAX, f32::min)
        })
        .fold(0.0, f32::max)
}

type Face = [Vec3; 3];

/// The part of each triangle on one side of a plane.
fn clip(tris: &[Face], normal: Vec3, at: f32, side: f32) -> Vec<Face> {
    let mut out = Vec::with_capacity(tris.len());
    for t in tris {
        let d = t.map(|p| (p.dot(normal) - at) * side);
        if d.iter().all(|&d| d >= 0.0) {
            out.push(*t);
            continue;
        }
        if d.iter().all(|&d| d <= 0.0) {
            continue;
        }
        let mut poly = Vec::with_capacity(4);
        for i in 0..3 {
            let j = (i + 1) % 3;
            if d[i] >= 0.0 {
                poly.push(t[i]);
            }
            if d[i] * d[j] < 0.0 {
                poly.push(t[i].lerp(t[j], d[i] / (d[i] - d[j])));
            }
        }
        for i in 1..poly.len().saturating_sub(1) {
            out.push([poly[0], poly[i], poly[i + 1]]);
        }
    }
    out
}

fn cloud(tris: &[Face]) -> Vec<Vector> {
    tris.iter().flatten().map(|&p| pv(p)).collect()
}

/// Hull of some points; a flat or tiny set becomes a thin box.
fn wrap(points: &[Vector]) -> Shape {
    let few = thin(points);
    hull(&few).unwrap_or_else(|| boxes(&few))
}

#[derive(Clone)]
struct Piece {
    tris: Vec<Face>,
    shape: Shape,
    stick: f32,
}

fn piece(tris: Vec<Face>, solid: &Solid, tolerance: f32) -> Piece {
    let shape = wrap(&cloud(&tris));
    let stick = solid.stick_past(&shape, tolerance, tolerance, f32::MAX);
    Piece { tris, shape, stick }
}

/// The cut whose two hulls together take the least room. Halving picks the
/// longest way through among those that take about the same: a ring is cut
/// across, not into two flat rings.
fn cut(tris: &[Face], halve: bool) -> Option<(Vec<Face>, Vec<Face>)> {
    let mut found: Vec<_> = places(tris, halve)
        .into_par_iter()
        .filter_map(|(normal, at)| {
            let a = clip(tris, normal, at, -1.0);
            let b = clip(tris, normal, at, 1.0);
            if a.is_empty() || b.is_empty() {
                return None;
            }
            let room = volume(&wrap(&cloud(&a))) + volume(&wrap(&cloud(&b)));
            Some((room, normal, a, b))
        })
        .collect();
    let least = found.iter().map(|c| c.0).fold(f32::MAX, f32::min);
    found.retain(|c| c.0 <= if halve { least * 1.03 } else { least });
    let long = |n: Vec3| {
        let (lo, hi) = tris.iter().flatten().map(|p| p.dot(n)).fold((f32::MAX, f32::MIN), |(lo, hi), d| (lo.min(d), hi.max(d)));
        hi - lo
    };
    if halve {
        found.sort_by(|x, y| long(y.1).total_cmp(&long(x.1)));
    }
    found.into_iter().next().map(|(_, _, a, b)| (a, b))
}

/// Places to cut at: twelfths of the box along each axis, or, `halve`, only its
/// middle, along the axes and the diagonals between them.
fn places(tris: &[Face], halve: bool) -> Vec<(Vec3, f32)> {
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for &q in tris.iter().flatten() {
        lo = lo.min(q);
        hi = hi.max(q);
    }
    let size = hi - lo;
    let wide: Vec<usize> = (0..3).filter(|&k| size[k] > 0.02 * size.max_element()).collect();
    if !halve {
        return wide.iter().flat_map(|&k| (1..12).map(move |i| (Vec3::AXES[k], lo[k] + size[k] * i as f32 / 12.0))).collect();
    }
    let mut normals: Vec<Vec3> = wide.iter().map(|&k| Vec3::AXES[k]).collect();
    for (i, &a) in wide.iter().enumerate() {
        for &b in &wide[i + 1..] {
            normals.extend([Vec3::AXES[a] + Vec3::AXES[b], Vec3::AXES[a] - Vec3::AXES[b]].map(Vec3::normalize));
        }
    }
    normals.into_iter().map(|n| (n, n.dot((lo + hi) / 2.0))).collect()
}

/// Cut whatever sticks out too far, the worst first, into at most `most` pieces.
fn pieces(mut done: Vec<Piece>, solid: &Solid, most: usize, halve: bool, tolerance: f32) -> Vec<Piece> {
    let mut stuck: Vec<Piece> = Vec::new();
    while done.len() + stuck.len() < most {
        let Some(worst) = (0..done.len()).filter(|&i| done[i].stick > tolerance).max_by(|&a, &b| done[a].stick.total_cmp(&done[b].stick)) else { break };
        let p = done.remove(worst);
        match cut(&p.tris, halve) {
            Some((a, b)) => {
                done.push(piece(a, solid, tolerance));
                done.push(piece(b, solid, tolerance));
            }
            None => stuck.push(p),
        }
    }
    done.append(&mut stuck);
    done
}

/// Split whatever sticks out too far, then join neighbours that can be joined.
/// The fit comes first: more than `max` pieces are only made fewer as long as
/// nothing sticks out farther than it did already.
fn split(tris: Vec<Face>, solid: &Solid, max: usize, tolerance: f32) -> Vec<Shape> {
    if tris.is_empty() {
        return Vec::new();
    }
    let whole = || vec![piece(tris.clone(), solid, tolerance)];
    let worst = |p: &[Piece]| p.iter().map(|p| p.stick).fold(0.0, f32::max);
    let joined = |p: Vec<Piece>| {
        let mut j = Joins::new(p.into_iter().map(|p| p.shape).collect(), tolerance * 0.5);
        j.join(solid, usize::MAX, tolerance, f32::MAX);
        j
    };
    let first = pieces(whole(), solid, max, false, tolerance);
    let reached = worst(&first);
    if reached <= tolerance {
        return joined(first).done();
    }
    // Least room shaves slice after slice off a ring and never opens its hole.
    // Halving opens it at once.
    let halve = || {
        let p = pieces(whole(), solid, max, true, tolerance);
        (worst(&p), p)
    };
    let far = tolerance * 4.0;
    let halved = (reached > far).then(halve);
    if let Some((_, p)) = halved.as_ref().filter(|(limit, _)| *limit * 4.0 <= reached) {
        return joined(p.clone()).done();
    }
    let mut searched = joined(pieces(first, solid, (max * 3).max(150), false, tolerance));
    let missed = searched.shapes.par_iter().flatten().map(|s| solid.stick_past(s, tolerance, tolerance, f32::MAX)).reduce(|| 0.0, f32::max);
    if missed <= tolerance {
        return searched.done();
    }
    let (error, halved) = halved.unwrap_or_else(halve);
    if error <= missed {
        return joined(halved).done();
    }
    searched.join(solid, max, tolerance, missed);
    searched.done()
}

fn bounds(s: &Shape) -> (Vec3, Vec3) {
    s.points.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), &p| (lo.min(p), hi.max(p)))
}

/// What joining two shapes gives.
struct Pair {
    added: f32,
    shape: Shape,
    /// about how far it sticks out; at least this much when `known` is false
    stick: f32,
    known: bool,
}

/// What joining the two gives, if they are within `near` of each other.
fn pair(a: &Shape, b: &Shape, near: f32) -> Option<Pair> {
    let ((al, ah), (bl, bh)) = (bounds(a), bounds(b));
    if (al - bh).max_element() > near || (bl - ah).max_element() > near {
        return None;
    }
    let shape = wrap(&a.points.iter().chain(&b.points).map(|&p| pv(p)).collect::<Vec<_>>());
    Some(Pair { added: volume(&shape) - volume(a) - volume(b), shape, stick: 0.0, known: false })
}

/// Shapes being joined. Can be taken further later without starting over.
struct Joins {
    shapes: Vec<Option<Shape>>,
    /// how far each one joined past the gate sticks out; whatever takes it in does too
    past: Vec<f32>,
    /// (first, second) -> what joining them gives
    pairs: std::collections::BTreeMap<(usize, usize), Pair>,
    near: f32,
}

impl Joins {
    fn new(shapes: Vec<Shape>, near: f32) -> Joins {
        let mut j = Joins { past: vec![0.0; shapes.len()], shapes: shapes.into_iter().map(Some).collect(), pairs: Default::default(), near };
        j.find();
        j
    }

    fn find(&mut self) {
        let shapes = &self.shapes;
        let all: Vec<(usize, usize)> = (0..shapes.len()).flat_map(|a| (a + 1..shapes.len()).map(move |b| (a, b))).collect();
        let found: Vec<_> = all.par_iter().filter_map(|&(a, b)| Some(((a, b), pair(shapes[a].as_ref()?, shapes[b].as_ref()?, self.near)?))).collect();
        self.pairs = found.into_iter().collect();
    }

    fn left(&self) -> usize {
        self.shapes.iter().flatten().count()
    }

    /// Join touching pairs, least added room first, as long as the result stays
    /// inside the gate. Only while more than `max` are left is the gate passed,
    /// each time by the pair that sticks out least, and never past `limit`.
    fn join(&mut self, solid: &Solid, max: usize, tolerance: f32, limit: f32) {
        loop {
            let fits = self.pairs.iter_mut().filter(|(_, p)| p.stick <= tolerance).min_by(|(_, x), (_, y)| x.added.total_cmp(&y.added));
            let (a, b) = if let Some((&k, p)) = fits {
                p.stick = solid.stick_past(&p.shape, tolerance, tolerance, tolerance);
                p.known = p.stick <= tolerance;
                if !p.known {
                    continue;
                }
                k
            } else if self.left() <= max {
                return;
            } else if let Some((&k, p)) = self.pairs.iter_mut().min_by(|(_, x), (_, y)| x.stick.total_cmp(&y.stick).then(x.added.total_cmp(&y.added))) {
                if p.stick > limit {
                    return;
                }
                if !p.known {
                    // look closer at the most promising pair until its error is the least
                    let stop = if p.stick * 2.0 > limit { limit } else { p.stick * 1.5 };
                    p.stick = solid.stick_past(&p.shape, stop, p.stick, stop);
                    p.known = p.stick <= stop;
                    continue;
                }
                // that was a coarse look: make sure before joining
                if solid.stick_past(&p.shape, tolerance, p.stick, limit) > limit {
                    p.stick = f32::MAX;
                    continue;
                }
                k
            } else if self.near < f32::MAX {
                // nothing touches any more: joining across a gap is all that is left
                self.near = f32::MAX;
                self.find();
                continue;
            } else {
                return;
            };
            let Some(joined) = self.pairs.remove(&(a, b)) else { return };
            if joined.stick > tolerance {
                self.past[a] = joined.stick;
            }
            self.shapes[a] = Some(joined.shape);
            self.shapes[b] = None;
            self.pairs.retain(|&(x, y), _| x != a && y != a && x != b && y != b);
            let (shapes, past, near) = (&self.shapes, &self.past, self.near);
            let found: Vec<_> = (0..shapes.len())
                .into_par_iter()
                .filter(|&o| o != a)
                .filter_map(|o| {
                    let mut p = pair(shapes[a].as_ref()?, shapes[o].as_ref()?, near)?;
                    p.stick = past[a].max(past[o]);
                    Some(((a.min(o), a.max(o)), p))
                })
                .collect();
            self.pairs.extend(found);
        }
    }

    fn done(self) -> Vec<Shape> {
        self.shapes.into_iter().flatten().collect()
    }
}

/// Which connected island each triangle belongs to (points closer than `weld` are one).
pub fn islands(points: &[Vec3], tris: &[[u32; 3]], weld: f32) -> Vec<usize> {
    fn root(up: &mut [usize], mut i: usize) -> usize {
        while up[i] != i {
            up[i] = up[up[i]];
            i = up[i];
        }
        i
    }
    let mut at = std::collections::HashMap::new();
    let id: Vec<usize> = points
        .iter()
        .enumerate()
        .map(|(i, p)| *at.entry((*p / weld).round().to_array().map(|x| x as i64)).or_insert(i))
        .collect();
    let mut up: Vec<usize> = (0..points.len()).collect();
    for t in tris {
        let a = root(&mut up, id[t[0] as usize]);
        for k in 1..3 {
            let b = root(&mut up, id[t[k] as usize]);
            up[b] = a;
        }
    }
    tris.iter().map(|t| root(&mut up, id[t[0] as usize])).collect()
}

/// Tall thin things (stacks, masts, posts) get a capsule or box of their own.
/// Returns those shapes and the triangles that are left.
fn poles(soup: &Soup, solid: &Solid, max: usize, tolerance: f32) -> (Vec<Shape>, Vec<Face>) {
    let points: Vec<Vec3> = soup.points.iter().map(|&p| v(p)).collect();
    let label = islands(&points, &soup.tris, tolerance * 0.004);
    let mut groups: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
    for (t, &l) in label.iter().enumerate() {
        groups.entry(l).or_default().push(t);
    }
    let b = solid.mesh.local_aabb();
    let size = (v(b.maxs) - v(b.mins)).max_element();
    let boxed: Vec<(Vec<usize>, Vec3, Vec3)> = groups
        .into_values()
        .map(|tris| {
            let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for &t in &tris {
                for i in soup.tris[t] {
                    lo = lo.min(points[i as usize]);
                    hi = hi.max(points[i as usize]);
                }
            }
            (tris, lo, hi)
        })
        .collect();
    let tall = |lo: Vec3, hi: Vec3| {
        let e = hi - lo;
        e.y >= size * 0.08 && e.y >= 4.0 * e.x.max(e.z)
    };
    let height = |i: usize| boxed[i].2.y - boxed[i].1.y;
    let mut order: Vec<usize> = (0..boxed.len()).filter(|&i| tall(boxed[i].1, boxed[i].2)).collect();
    order.sort_by(|&a, &b| height(b).total_cmp(&height(a)).then(a.cmp(&b)));
    let mut taken = vec![false; boxed.len()];
    let mut shapes = Vec::new();
    let margin = Vec3::splat(tolerance * 0.3);
    for i in order {
        if taken[i] || shapes.len() >= max {
            continue;
        }
        // everything that sits within this pole belongs to it (shields, clamps, caps)
        let (lo, hi) = (boxed[i].1 - margin, boxed[i].2 + margin);
        let members: Vec<usize> = (0..boxed.len()).filter(|&k| !taken[k] && boxed[k].1.cmpge(lo).all() && boxed[k].2.cmple(hi).all()).collect();
        let own: Vec<Vector> = members.iter().flat_map(|&k| &boxed[k].0).flat_map(|&t| soup.tris[t]).map(|i| soup.points[i as usize]).collect();
        let (round, square) = (capsule(&own), boxes(&own));
        let (a, b) = (solid.stick_out(&round, tolerance), solid.stick_out(&square, tolerance));
        let (shape, stick) = if a <= b { (round, a) } else { (square, b) };
        if stick > tolerance {
            continue;
        }
        members.iter().for_each(|&k| taken[k] = true);
        shapes.push(shape);
    }
    let rest = boxed
        .iter()
        .zip(&taken)
        .filter(|(_, used)| !**used)
        .flat_map(|((tris, _, _), _)| tris.iter().map(|&t| soup.tris[t].map(|i| points[i as usize])))
        .collect();
    (shapes, rest)
}

/// The simplest shapes that stay within `tolerance` of the outside of `model`.
/// `soup` is what gets wrapped (it may be a reduced copy of `model`).
pub fn fit(soup: &Soup, model: &Soup, pieces: u32, tolerance: f32) -> Option<Fit> {
    let solid = Solid::new(model, tolerance)?;
    let samples = soup.samples(1500);
    let finish = |shapes: Vec<Shape>| {
        let error = shapes.par_iter().map(|s| solid.stick_out(s, tolerance)).reduce(|| 0.0, f32::max);
        let uncovered = uncovered(&shapes, &samples);
        Fit { shapes, error, uncovered }
    };
    let mut best = finish(vec![boxes(&soup.points)]);
    let singles: [&dyn Fn() -> Option<Shape>; 2] = [&|| Some(capsule(&soup.points)), &|| hull(&soup.points)];
    for make in singles {
        if best.error <= tolerance {
            return Some(best);
        }
        if let Some(s) = make() {
            let f = finish(vec![s]);
            if f.error < best.error {
                best = f;
            }
        }
    }
    if best.error > tolerance && pieces > 1 {
        let (mut shapes, rest) = poles(soup, &solid, pieces as usize / 4, tolerance);
        let left = (pieces as usize).saturating_sub(shapes.len()).max(1);
        shapes.extend(split(rest, &solid, left, tolerance));
        if !shapes.is_empty() {
            let f = finish(shapes);
            if f.error < best.error {
                best = f;
            }
        }
    }
    Some(best)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    /// How many hulls were built: the work done, whatever the clock says.
    pub static HULLS: AtomicUsize = AtomicUsize::new(0);

    fn torus(ring: f32, tube: f32, around: u32, sides: u32) -> Soup {
        let mut s = Soup::new();
        for i in 0..around {
            let (z, x) = (i as f32 / around as f32 * std::f32::consts::TAU).sin_cos();
            for j in 0..sides {
                let (up, out) = (j as f32 / sides as f32 * std::f32::consts::TAU).sin_cos();
                s.points.push(Vector::new((ring + tube * out) * x, tube * up, (ring + tube * out) * z));
                let at = |i: u32, j: u32| i % around * sides + j % sides;
                s.tris.push([at(i, j), at(i, j + 1), at(i + 1, j + 1)]);
                s.tris.push([at(i, j), at(i + 1, j + 1), at(i + 1, j)]);
            }
        }
        s
    }

    #[test]
    fn holes_stay_open_with_few_pieces_and_little_work() {
        for (ring, tube, around) in [(1.6, 0.56, 32), (1.66, 0.26, 16)] {
            let soup = torus(ring, tube, around, 8);
            let before = HULLS.load(Relaxed);
            let f = fit(&soup, &soup, 8, 0.08).unwrap();
            let work = HULLS.load(Relaxed) - before;
            assert!(f.shapes.len() <= 8, "{} pieces", f.shapes.len());
            assert!(work < 1500, "{work} hulls built");
            // eight chords of a circle: some error, and it is reported
            assert!(f.error < 0.12, "sticks out {} m", f.error);
            assert!(f.shapes.iter().all(|s| planes(s).iter().any(|(_, d)| *d < 0.0)), "the hole is filled");
        }
        // ten blocks with gaps between them: a good fit is kept over the budget
        let mut row = Soup::new();
        for i in 0..10 {
            let (block, _) = box_shape([Vec3::X, Vec3::Y, Vec3::Z], &[Vector::new(i as f32, 0.0, 0.0), Vector::new(i as f32 + 0.3, 0.3, 0.3)]);
            let first = row.points.len() as u32;
            row.points.extend(block.points.iter().map(|&p| pv(p)));
            row.tris.extend(block.tris.iter().map(|t| t.map(|i| i + first)));
        }
        let f = fit(&row, &row, 4, 0.08).unwrap();
        assert!(f.error <= 0.08, "the gaps are filled: {} m", f.error);
        assert_eq!(f.shapes.len(), 10);
    }
}
