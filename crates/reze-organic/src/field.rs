//! Signed distance of a blended body: negative inside, zero on the skin.

use glam::{DMat3, DVec2, DVec3};

use crate::body::{Item, Mode, ShapeSpec, StrokeKind};
use crate::Rng;

/// A smooth curve through points that carries its thickness.
pub struct Limb {
    /// Per span: position and radius as a + b t + c t2 + d t3.
    spans: Vec<[(DVec3, f64); 4]>,
    /// Points along the curve that find the right place to start searching.
    probes: Vec<(DVec3, f64)>,
}
const PROBES: usize = 4;

impl Limb {
    pub fn new(p: &[(DVec3, f64)]) -> Limb {
        let n = p.len();
        let len: Vec<f64> = p.windows(2).map(|w| (w[1].0 - w[0].0).length().max(1e-9)).collect();
        let mut slopes = Vec::with_capacity(n);
        for i in 0..n {
            // slope per meter; ends copy the slope of their span
            let one = |k: usize| ((p[k + 1].0 - p[k].0) / len[k], (p[k + 1].1 - p[k].1) / len[k]);
            slopes.push(if n < 2 {
                (DVec3::ZERO, 0.0)
            } else if i == 0 || i == n - 1 {
                let k = if i == 0 { 0 } else { n - 2 };
                let (s, r) = one(k);
                if n == 2 {
                    (s, r)
                } else {
                    let j = if i == 0 { 1 } else { n - 2 };
                    let (a, b) = (one(j - 1), one(j));
                    let w = len[j] / (len[j - 1] + len[j]);
                    let mid = a.0 * w + b.0 * (1.0 - w);
                    (s * 1.5 - mid * 0.5, r)
                }
            } else {
                let (a, b) = (one(i - 1), one(i));
                let w = len[i] / (len[i - 1] + len[i]);
                // thickness never overshoots its points
                let r = if a.1 * b.1 <= 0.0 { 0.0 } else { 2.0 * a.1 * b.1 / (a.1 + b.1) };
                (a.0 * w + b.0 * (1.0 - w), r)
            });
        }
        let mut spans = Vec::new();
        for i in 0..n.saturating_sub(1) {
            let (p0, p1, l) = (p[i], p[i + 1], len[i]);
            let (m0, m1) = (slopes[i].0 * l, slopes[i + 1].0 * l);
            let (r0, r1) = (slopes[i].1 * l, slopes[i + 1].1 * l);
            spans.push([
                p0,
                (m0, r0),
                (
                    (p1.0 - p0.0) * 3.0 - m0 * 2.0 - m1,
                    (p1.1 - p0.1) * 3.0 - r0 * 2.0 - r1,
                ),
                (
                    (p0.0 - p1.0) * 2.0 + m0 + m1,
                    (p0.1 - p1.1) * 2.0 + r0 + r1,
                ),
            ]);
        }
        let mut limb = Limb { spans, probes: Vec::new() };
        for i in 0..limb.spans.len() {
            for k in 0..PROBES {
                let q = limb.at(i as f64 + k as f64 / PROBES as f64);
                limb.probes.push(q);
            }
        }
        limb.probes.push(p[n - 1]);
        limb
    }
    fn span(&self, t: f64) -> (&[(DVec3, f64); 4], f64) {
        let i = (t.max(0.0) as usize).min(self.spans.len() - 1);
        (&self.spans[i], t - i as f64)
    }
    pub fn at(&self, t: f64) -> (DVec3, f64) {
        let (s, t) = self.span(t);
        (
            s[0].0 + (s[1].0 + (s[2].0 + s[3].0 * t) * t) * t,
            s[0].1 + (s[1].1 + (s[2].1 + s[3].1 * t) * t) * t,
        )
    }
    fn distance(&self, p: DVec3) -> f64 {
        let (mut best, mut k) = (f64::MAX, 0);
        for (i, q) in self.probes.iter().enumerate() {
            let d = (p - q.0).length() - q.1;
            if d < best {
                (best, k) = (d, i);
            }
        }
        let end = self.spans.len() as f64;
        if end == 0.0 {
            return best;
        }
        let step = 1.0 / PROBES as f64;
        let mut t = k as f64 * step;
        let (lo, hi) = ((t - step).max(0.0), (t + step).min(end));
        for _ in 0..5 {
            let (s, u) = self.span(t);
            let c = s[0].0 + (s[1].0 + (s[2].0 + s[3].0 * u) * u) * u;
            let v = s[1].0 + (s[2].0 * 2.0 + s[3].0 * 3.0 * u) * u;
            let a = s[2].0 * 2.0 + s[3].0 * 6.0 * u;
            let dr = s[1].1 + (s[2].1 * 2.0 + s[3].1 * 3.0 * u) * u;
            let ddr = s[2].1 * 2.0 + s[3].1 * 6.0 * u;
            let q = p - c;
            let l = q.length().max(1e-12);
            // where distance minus thickness stops falling; for a straight limb one step lands on it
            let qv = q.dot(v);
            let miss = qv + dr * l;
            let rate = v.length_squared() - q.dot(a) - ddr * l + dr * qv / l;
            let move_by = if rate > 1e-9 {
                (miss / rate).clamp(-step, step)
            } else {
                miss.signum() * step * 0.25
            };
            let next = (t + move_by).clamp(lo, hi);
            let done = (next - t).abs() < 1e-9;
            t = next;
            if done {
                break;
            }
        }
        let c = self.at(t);
        ((p - c.0).length() - c.1).min(best)
    }
}

/// A line of points on the skin with the direction the skin faces there.
struct Stroke {
    how: StrokeKind,
    amount: f64,
    width: f64,
    count: f64,
    /// Rounding at the bottom of a fold, as a share of the width: about one triangle.
    soft: f64,
    line: Vec<(DVec3, DVec3, f64)>,
    /// Half the thickness of the body under each point of the line.
    half: Vec<f64>,
    center: DVec3,
    reach: f64,
}

impl Stroke {
    /// How far the skin moves outward here.
    fn height(&self, p: DVec3) -> f64 {
        if (p - self.center).length_squared() > self.reach * self.reach {
            return 0.0;
        }
        let mut best = (f64::MAX, self.line[0].0, self.line[0].1, 0.0, self.half[0]);
        for (i, w) in self.line.windows(2).enumerate() {
            let e = w[1].0 - w[0].0;
            let t = ((p - w[0].0).dot(e) / e.length_squared().max(1e-18)).clamp(0.0, 1.0);
            let c = w[0].0 + e * t;
            let d = (p - c).length_squared();
            if d < best.0 {
                best = (d, c, w[0].1 + (w[1].1 - w[0].1) * t, w[0].2 + (w[1].2 - w[0].2) * t, self.half[i] + (self.half[i + 1] - self.half[i]) * t);
            }
        }
        let q = p - best.1;
        let n = best.2.normalize_or_zero();
        let up = q.dot(n);
        let side = (q - n * up).length();
        let t = side / self.width;
        // the back of a thin fin stays as it is
        let deep = ((-up / best.4 - 0.5) * 2.0).clamp(0.0, 1.0);
        let gate = (1.0 - (up.abs() / (self.width + 2.0 * self.amount)).min(1.0).powi(4)) * (1.0 - deep * deep * (3.0 - 2.0 * deep));
        if t >= 1.0 || gate <= 0.0 {
            return 0.0;
        }
        let total = self.line[self.line.len() - 1].2;
        let fade = {
            let along = best.3.min(total - best.3) / (self.width * 1.5).min(total * 0.45).max(1e-9);
            let s = along.clamp(0.0, 1.0);
            s * s * (3.0 - 2.0 * s)
        };
        let soft = (1.0 - t * t).powi(2);
        // folds are rounded just enough for the triangles to follow
        let rounded = |t: f64, e: f64| (t.hypot(e) - e) / (1f64.hypot(e) - e);
        let h = match self.how {
            StrokeKind::Raise => soft,
            StrokeKind::Press => -soft,
            StrokeKind::Pinch => fade * (1.0 - rounded(t, self.soft)).powi(2),
            StrokeKind::Crease => -fade * (1.0 - rounded(t, self.soft)).powi(2),
            StrokeKind::Wrinkle => {
                let phase = if self.count as u32 % 2 == 1 { 0.0 } else { 0.5 };
                let s = (std::f64::consts::PI * (t * self.count * 0.5 + phase)).sin().abs();
                let s = rounded(s, (self.soft * self.count).clamp(0.15, 0.6));
                -fade * (1.0 - s).powi(2) * (1.0 - t * t)
            }
        };
        self.amount * h * gate
    }
}

enum Kind {
    Ball(f64),
    Ellipsoid(DVec3),
    Block(DVec3, f64),
    Limb(Limb),
    Fin { origin: DVec3, x: DVec3, y: DVec3, z: DVec3, edge: Vec<DVec2>, half: f64 },
    Rock { size: DVec3, planes: Vec<(DVec3, f64)>, seed: u64, rough: f64 },
}

struct Prim {
    kind: Kind,
    inverse: DMat3,
    origin: DVec3,
    /// Uniform size factor, or None for a stretched shape.
    scale: Option<f64>,
    mode: Mode,
    radius: f64,
    tint: Option<[f32; 3]>,
    /// Has edges of its own, or joins the others without melting.
    crisp: bool,
}

fn ellipse_distance(e: DVec3, p: DVec3) -> f64 {
    // closest point on an ellipsoid by a bracketed root search (after Eberly)
    let p = p.abs();
    let small = e.min_element();
    let z = p / e;
    let g = z.length_squared() - 1.0;
    if g.abs() < 1e-14 {
        return 0.0;
    }
    let r = (e / small).powf(2.0);
    let f = |s: f64| {
        let v = r * z / (r + s);
        v.length_squared() - 1.0
    };
    let mut lo = DVec3::select(e.cmpeq(DVec3::splat(small)), z, DVec3::ZERO).length() - 1.0;
    let mut hi = if g < 0.0 { 0.0 } else { (r * z).length() - 1.0 };
    lo = lo.max(-1.0 + 1e-12);
    if f(lo) <= 0.0 {
        // straight above the flat middle
        let mut best = f64::MAX;
        for k in 0..3 {
            if e[k] <= small * (1.0 + 1e-9) {
                let mut c = DVec3::ZERO;
                let mut rest = 1.0;
                for j in 0..3 {
                    let gap = e[j] * e[j] - small * small;
                    if j != k && gap > 1e-18 {
                        c[j] = (e[j] * e[j] * p[j] / gap).min(e[j]);
                        rest -= (c[j] / e[j]).powi(2);
                    }
                }
                c[k] = e[k] * rest.max(0.0).sqrt();
                best = best.min((p - c).length());
            }
        }
        return if g < 0.0 { -best } else { best };
    }
    let mut s = (lo + hi) * 0.5;
    for _ in 0..60 {
        let v = r * z / (r + s);
        let y = v.length_squared() - 1.0;
        if y > 0.0 {
            lo = s;
        } else {
            hi = s;
        }
        let dy = -2.0 * (v * v / (r + s)).element_sum();
        let newton = s - y / dy;
        let next = if newton > lo && newton < hi { newton } else { (lo + hi) * 0.5 };
        if (next - s).abs() < 1e-13 * (1.0 + s.abs()) {
            s = next;
            break;
        }
        s = next;
    }
    let c = r * p / (r + s);
    let d = (p - c).length();
    if g < 0.0 {
        -d
    } else {
        d
    }
}

fn polygon_distance(edge: &[DVec2], p: DVec2) -> f64 {
    let mut d = f64::MAX;
    let mut inside = false;
    let mut b = edge[edge.len() - 1];
    for &a in edge {
        let e = b - a;
        let w = p - a;
        let c = w - e * (w.dot(e) / e.length_squared().max(1e-20)).clamp(0.0, 1.0);
        d = d.min(c.length_squared());
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
        b = a;
    }
    if inside {
        -d.sqrt()
    } else {
        d.sqrt()
    }
}

/// Smooth random hills, -1 to 1.
fn noise(p: DVec3, seed: u64) -> f64 {
    let i = p.floor();
    let f = p - i;
    let w = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let i = i.as_i64vec3();
    let slope = |x: i64, y: i64, z: i64| {
        let mut h = (i.x + x) as u64 ^ ((i.y + y) as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9) ^ ((i.z + z) as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
        h = (h ^ seed.wrapping_mul(0xD6E8_FEB8_6659_FD93)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h ^= h >> 31;
        h = h.wrapping_mul(0x94D0_49BB_1331_11EB);
        let c = |s: u32| ((h >> s) & 0xffff) as f64 / 32767.5 - 1.0;
        let g = DVec3::new(c(8), c(24), c(40));
        g.dot(f - DVec3::new(x as f64, y as f64, z as f64))
    };
    let mix = |a: f64, b: f64, t: f64| a + (b - a) * t;
    let row = |y, z| mix(slope(0, y, z), slope(1, y, z), w.x);
    mix(
        mix(row(0, 0), row(1, 0), w.y),
        mix(row(0, 1), row(1, 1), w.y),
        w.z,
    )
}

impl Kind {
    fn distance(&self, p: DVec3) -> f64 {
        match self {
            Kind::Ball(r) => p.length() - r,
            Kind::Ellipsoid(e) => ellipse_distance(*e, p),
            Kind::Block(half, r) => {
                let q = p.abs() - (*half - *r);
                q.max(DVec3::ZERO).length() + q.max_element().min(0.0) - r
            }
            Kind::Limb(l) => l.distance(p),
            Kind::Fin { origin, x, y, z, edge, half } => {
                let q = p - *origin;
                let flat = polygon_distance(edge, DVec2::new(q.dot(*x), q.dot(*y)));
                flat.max(0.0).hypot(q.dot(*z)) - half
            }
            Kind::Rock { size, planes, seed, rough } => {
                let s = size.min_element();
                let q = p / *size;
                let mut d = q.length() - 1.0;
                for (n, o) in planes {
                    d = smooth_max(d, q.dot(*n) - o, 0.05);
                }
                let hills = noise(q * 1.7, *seed) * 0.16
                    + noise(q * 4.3, seed ^ 7) * 0.05
                    + noise(q * 9.0, seed ^ 11) * 0.022
                    + noise(q * 19.0, seed ^ 13) * 0.010;
                (d + hills * rough) * s
            }
        }
    }
    /// Half extents around a center.
    fn bounds(&self) -> (DVec3, DVec3) {
        match self {
            Kind::Ball(r) => (DVec3::splat(-r), DVec3::splat(*r)),
            Kind::Ellipsoid(e) => (-*e, *e),
            Kind::Block(h, _) => (-*h, *h),
            Kind::Limb(l) => {
                let (mut lo, mut hi) = (DVec3::MAX, DVec3::MIN);
                for (p, r) in &l.probes {
                    lo = lo.min(*p - r.abs() * 1.1);
                    hi = hi.max(*p + r.abs() * 1.1);
                }
                // the curve swings a little between probes
                let extra = (hi - lo).max_element() * 0.02;
                (lo - extra, hi + extra)
            }
            Kind::Fin { origin, x, y, edge, half, .. } => {
                let (mut lo, mut hi) = (DVec3::MAX, DVec3::MIN);
                for q in edge {
                    let p = *origin + *x * q.x + *y * q.y;
                    lo = lo.min(p - *half);
                    hi = hi.max(p + *half);
                }
                (lo, hi)
            }
            Kind::Rock { size, .. } => (-*size * 1.3, *size * 1.3),
        }
    }
}

/// Melts two distances over the width k, with no visible change in curvature.
fn smooth_min(a: f64, b: f64, k: f64) -> f64 {
    let h = k - (a - b).abs();
    if h <= 0.0 {
        return a.min(b);
    }
    a.min(b) - h * h * h / (6.0 * k * k)
}
fn smooth_max(a: f64, b: f64, k: f64) -> f64 {
    -smooth_min(-a, -b, k)
}

impl Prim {
    fn local(&self, p: DVec3) -> f64 {
        self.kind.distance(self.inverse * (p - self.origin))
    }
    fn distance(&self, p: DVec3) -> f64 {
        let d = self.local(p);
        if let Some(s) = self.scale {
            return d * s;
        }
        let e = 1e-5 / self.inverse.x_axis.length().max(1e-9);
        let g = DVec3::new(
            self.local(p + DVec3::X * e) - self.local(p - DVec3::X * e),
            self.local(p + DVec3::Y * e) - self.local(p - DVec3::Y * e),
            self.local(p + DVec3::Z * e) - self.local(p - DVec3::Z * e),
        ) / (2.0 * e);
        d / g.length().max(1e-6)
    }
}

pub struct Field {
    prims: Vec<Prim>,
    strokes: Vec<Stroke>,
    pub lo: DVec3,
    pub hi: DVec3,
    /// Smallest radius or thickness, for picking a triangle size.
    pub thinnest: f64,
    pub sharp: bool,
    pub tinted: bool,
    /// How fast the value can change per meter.
    slope: f64,
    /// The same without strokes.
    bare_slope: f64,
}

/// The parts of the body that matter near one place.
#[derive(Clone, Default)]
pub struct Near {
    prims: Vec<u16>,
    strokes: Vec<u16>,
}

const WHITE: [f32; 3] = [1.0; 3];

impl Field {
    pub fn new(items: &[Item], blend: f64) -> Result<Field, String> {
        let mut f = Field {
            prims: Vec::new(),
            strokes: Vec::new(),
            lo: DVec3::MAX,
            hi: DVec3::MIN,
            thinnest: f64::MAX,
            sharp: false,
            tinted: false,
            slope: 1.0,
            bare_slope: 1.0,
        };
        let mut lines = Vec::new();
        for item in items {
            let m = item.place.unwrap_or([1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.]);
            if m.iter().any(|x| !x.is_finite()) {
                return Err("a placement has a broken number".into());
            }
            let place = DMat3::from_cols(
                DVec3::new(m[0], m[4], m[8]),
                DVec3::new(m[1], m[5], m[9]),
                DVec3::new(m[2], m[6], m[10]),
            );
            let origin = DVec3::new(m[3], m[7], m[11]);
            if place.determinant().abs() < 1e-15 {
                return Err("a shape is scaled to nothing".into());
            }
            let size = place.determinant().abs().cbrt();
            if let ShapeSpec::Stroke { how, amount, width, count, points } = &item.shape {
                if points.is_empty() || !(*width > 0.0 && *amount >= 0.0) {
                    return Err("a stroke needs a width above zero, a depth that is not negative and at least one point".into());
                }
                let points: Vec<DVec3> =
                    points.iter().map(|p| place * DVec3::from_array(*p) + origin).collect();
                lines.push((*how, amount * size, width * size, *count, points));
                continue;
            }
            let v = DVec3::from_array;
            let mut crisp = false;
            let good = |ok: bool, what: &str| if ok { Ok(()) } else { Err(what.to_string()) };
            let kind = match &item.shape {
                ShapeSpec::Ball { r } => {
                    good(r.iter().all(|x| *x > 0.0), "ball: sizes must be more than zero")?;
                    if r[0] == r[1] && r[1] == r[2] {
                        Kind::Ball(r[0])
                    } else {
                        Kind::Ellipsoid(v(*r))
                    }
                }
                ShapeSpec::Block { size, round } => {
                    let half = v(*size) * 0.5;
                    good(half.min_element() > 0.0 && *round >= 0.0, "block: sizes must be more than zero")?;
                    crisp = *round <= 0.0;
                    Kind::Block(half, round.min(half.min_element()))
                }
                ShapeSpec::Limb { points } => {
                    good(points.iter().all(|p| p[3] > 0.0) && !points.is_empty(), "limb: every radius must be more than zero")?;
                    let mut p: Vec<(DVec3, f64)> =
                        points.iter().map(|q| (DVec3::new(q[0], q[1], q[2]), q[3])).collect();
                    p.dedup_by(|a, b| (a.0 - b.0).length() < 1e-7);
                    Kind::Limb(Limb::new(&p))
                }
                ShapeSpec::Fin { thick, round, points } => {
                    good(points.len() >= 3 && *thick > 0.0, "fin: needs a thickness above zero and 3 or more points")?;
                    let p: Vec<DVec3> = points.iter().map(|q| v(*q)).collect();
                    let origin = p.iter().sum::<DVec3>() / p.len() as f64;
                    let normal: DVec3 = (0..p.len())
                        .map(|i| (p[i] - origin).cross(p[(i + 1) % p.len()] - origin))
                        .sum();
                    good(normal.length() > 1e-12, "fin: the points lie on one line")?;
                    let z = normal.normalize();
                    let x = (p[0] - origin).reject_from_normalized(z);
                    let x = if x.length() > 1e-9 { x.normalize() } else { z.any_orthonormal_vector() };
                    let y = z.cross(x);
                    let flat: Vec<DVec2> =
                        p.iter().map(|q| DVec2::new((*q - origin).dot(x), (*q - origin).dot(y))).collect();
                    Kind::Fin { origin, x, y, z, edge: rounded(&flat, *round), half: thick * 0.5 }
                }
                ShapeSpec::Rock { size, seed, rough } => {
                    good(size.iter().all(|x| *x > 0.0), "rock: the size must be more than zero")?;
                    let mut r = Rng::new(*seed);
                    let count = 15;
                    let turn = r.range(0.0, 6.28);
                    let planes = (0..count)
                        .map(|i| {
                            // spread evenly over the ball, then shaken
                            let y = 1.0 - (i as f64 + 0.5) * 2.0 / count as f64;
                            let a = i as f64 * 2.399963 + turn;
                            let s = (1.0 - y * y).sqrt();
                            let n = DVec3::new(s * a.cos(), y, s * a.sin())
                                + DVec3::new(r.range(-0.4, 0.4), r.range(-0.4, 0.4), r.range(-0.4, 0.4));
                            (n.normalize(), r.range(0.6, 0.92))
                        })
                        .collect();
                    f.slope = f.slope.max(1.0 + rough);
                    Kind::Rock { size: v(*size) * 0.5, planes, seed: *seed, rough: rough.clamp(0.0, 3.0) }
                }
                ShapeSpec::Stroke { .. } => unreachable!(),
            };
            let thin = match &kind {
                Kind::Ball(r) => *r,
                Kind::Ellipsoid(e) => e.min_element(),
                Kind::Block(h, _) => h.min_element(),
                Kind::Limb(l) => l.probes.iter().map(|p| p.1).fold(f64::MAX, f64::min),
                Kind::Fin { half, .. } => *half,
                Kind::Rock { size, .. } => size.min_element(),
            };
            // stretched only when the columns are not a rotation times one size
            let t = place.transpose() * place;
            let same = size * size;
            let even = (t - DMat3::from_diagonal(DVec3::splat(same)))
                .to_cols_array()
                .iter()
                .all(|x| x.abs() < 1e-7 * same);
            let radius = item.radius.unwrap_or(if item.mode == Mode::Add { blend } else { 0.0 });
            if radius < 0.0 || !radius.is_finite() {
                return Err("a blend radius can't be negative".into());
            }
            let (lo, hi) = kind.bounds();
            if item.mode == Mode::Add {
                f.thinnest = f.thinnest.min(thin * size);
                for k in 0..8 {
                    let c = DVec3::select(glam::BVec3::new(k & 1 == 0, k & 2 == 0, k & 4 == 0), lo, hi);
                    let c = place * c + origin;
                    f.lo = f.lo.min(c - radius * 0.2);
                    f.hi = f.hi.max(c + radius * 0.2);
                }
            }
            let crisp = item.mode != Mode::Dye && (crisp || (radius < 1e-6 && !f.prims.is_empty()));
            f.sharp |= crisp;
            f.tinted |= item.tint.is_some();
            if !even {
                f.slope = f.slope.max(2.0);
            }
            f.prims.push(Prim {
                kind,
                inverse: place.inverse(),
                origin,
                scale: even.then_some(size),
                mode: item.mode,
                radius: radius.max(1e-9),
                tint: item.tint,
                crisp,
            });
        }
        if f.prims.iter().all(|p| p.mode != Mode::Add) {
            return Err("blend needs at least one ball, limb, fin or block that is not carve or dye".into());
        }
        if f.prims.len() > 60_000 {
            return Err("a blend can hold up to 60000 shapes".into());
        }
        if !(f.lo.is_finite() && f.hi.is_finite()) {
            return Err("a shape has a broken number".into());
        }
        f.bare_slope = f.slope.min(6.0);
        for (how, amount, width, count, points) in lines {
            let stroke = f.stroke(how, amount, width, count, &points)?;
            if matches!(how, StrokeKind::Pinch | StrokeKind::Raise) {
                f.lo -= amount;
                f.hi += amount;
            }
            let folds = if how == StrokeKind::Wrinkle { count.max(1.0) } else { 1.0 };
            let thin = stroke.half.iter().copied().fold(f64::MAX, f64::min);
            f.slope = f.slope.max(1.0 + 3.0 * amount * (folds / width + 1.0 / thin));
            f.strokes.push(stroke);
        }
        f.slope = f.slope.min(6.0);
        Ok(f)
    }

    /// Lays a stroke on the skin: the points only have to be near it.
    fn stroke(&self, how: StrokeKind, amount: f64, width: f64, count: f64, points: &[DVec3]) -> Result<Stroke, String> {
        let all = self.everything();
        let mut path = points.to_vec();
        if points.len() > 1 {
            let curve = Limb::new(&points.iter().map(|p| (*p, 0.0)).collect::<Vec<_>>());
            let steps = (points.len() - 1) * 10;
            path = (0..=steps)
                .map(|i| curve.at(i as f64 * (points.len() - 1) as f64 / steps as f64).0)
                .collect();
        }
        let size = (self.hi - self.lo).max_element();
        let mut line: Vec<(DVec3, DVec3, f64)> = Vec::new();
        for p in path {
            let mut q = p;
            for _ in 0..24 {
                let (d, g) = self.slope_at(q, &all, size * 1e-6);
                q -= g * (d / g.length_squared().max(0.04)).clamp(-size * 0.2, size * 0.2);
                if d.abs() < size * 1e-8 {
                    break;
                }
            }
            let (d, g) = self.slope_at(q, &all, size * 1e-6);
            if !q.is_finite() || d.abs() > size * 0.01 {
                return Err(format!(
                    "a stroke point at {:.3}, {:.3}, {:.3} m does not reach the skin; put it closer to the body",
                    p.x, p.y, p.z
                ));
            }
            let along = line.last().map_or(0.0, |l| l.2 + (q - l.0).length());
            line.push((q, g.normalize_or_zero(), along));
        }
        if line.len() == 1 {
            line.push(line[0]);
        }
        let deep = 2.0 * (width + 2.0 * amount);
        let half = line
            .iter()
            .map(|(p, n, _)| {
                let out = (1..=24).map(|i| deep * i as f64 / 24.0).find(|t| self.value(*p - *n * *t, &all) > 0.0);
                0.5 * out.unwrap_or(deep * 2.0)
            })
            .collect();
        let center = line.iter().map(|l| l.0).sum::<DVec3>() / line.len() as f64;
        let reach = line.iter().map(|l| (l.0 - center).length()).fold(0.0, f64::max);
        Ok(Stroke { how, amount, width, count, soft: 0.3, line, half, center, reach: reach + (width + 2.0 * amount) * 1.5 })
    }

    pub fn everything(&self) -> Near {
        Near {
            prims: (0..self.prims.len() as u16).collect(),
            strokes: (0..self.strokes.len() as u16).collect(),
        }
    }

    /// Keeps what can matter within `r` of `p`, and tells the value at `p`.
    pub fn near(&self, p: DVec3, r: f64, from: &Near) -> (Near, f64) {
        let r = r * if self.slope > 1.0 { 2.0 } else { 1.0 };
        let mut d: Vec<(u16, f64)> = Vec::with_capacity(from.prims.len());
        let mut acc = f64::MAX;
        for &i in &from.prims {
            let q = &self.prims[i as usize];
            let v = q.distance(p);
            if q.mode == Mode::Dye {
                if v < r + q.radius {
                    d.push((i, v));
                }
                continue;
            }
            if q.mode == Mode::Carve {
                if -v + r < acc - r - 2.0 * q.radius {
                    continue;
                }
                acc = smooth_max(acc, -v, q.radius);
            } else {
                if v - r > acc + r + 2.0 * q.radius {
                    continue;
                }
                acc = smooth_min(acc, v, q.radius);
            }
            d.push((i, v));
        }
        // earlier shapes that later ones cover completely
        let mut cover = f64::MAX;
        let mut widest: f64 = 0.0;
        let mut keep = Vec::with_capacity(d.len());
        for &(i, v) in d.iter().rev() {
            let q = &self.prims[i as usize];
            if q.mode == Mode::Dye {
                keep.push(i);
                continue;
            }
            widest = widest.max(q.radius);
            if q.mode == Mode::Carve || v - r <= cover + r + 2.0 * widest {
                keep.push(i);
            }
            if q.mode != Mode::Carve {
                cover = cover.min(v);
            }
        }
        keep.reverse();
        let strokes: Vec<u16> = from
            .strokes
            .iter()
            .copied()
            .filter(|&i| {
                let s = &self.strokes[i as usize];
                (p - s.center).length() < s.reach + r
            })
            .collect();
        for &i in &strokes {
            acc -= self.strokes[i as usize].height(p);
        }
        (Near { prims: keep, strokes }, acc)
    }

    /// Whether the skin can have sharp edges here.
    pub fn sharp_near(&self, near: &Near) -> bool {
        self.sharp && near.prims.iter().any(|i| self.prims[*i as usize].crisp)
    }

    /// Tells the strokes how fine the triangles are.
    pub fn set_size(&mut self, size: f64) {
        for s in &mut self.strokes {
            s.soft = (0.9 * size / s.width).clamp(0.12, 0.6);
        }
    }

    /// The skin is further than `r` away when the value here is larger than this.
    pub fn bound(&self, near: &Near, r: f64) -> f64 {
        // a stroke moves the skin by no more than its own amount
        let shift: f64 = near.strokes.iter().map(|i| self.strokes[*i as usize].amount).sum();
        (r * self.slope).min(r * self.bare_slope + shift)
    }

    pub fn value(&self, p: DVec3, near: &Near) -> f64 {
        let mut acc = f64::MAX;
        for &i in &near.prims {
            let q = &self.prims[i as usize];
            if q.mode == Mode::Dye {
                continue;
            }
            let v = q.distance(p);
            acc = if q.mode == Mode::Carve {
                smooth_max(acc, -v, q.radius)
            } else {
                smooth_min(acc, v, q.radius)
            };
        }
        for &i in &near.strokes {
            acc -= self.strokes[i as usize].height(p);
        }
        acc
    }

    /// The value and the direction it grows, from four nearby samples.
    pub fn slope_at(&self, p: DVec3, near: &Near, e: f64) -> (f64, DVec3) {
        const K: [DVec3; 4] = [
            DVec3::new(1., -1., -1.),
            DVec3::new(-1., -1., 1.),
            DVec3::new(-1., 1., -1.),
            DVec3::new(1., 1., 1.),
        ];
        let v = K.map(|k| self.value(p + k * e, near));
        let g: DVec3 = (0..4).map(|i| K[i] * v[i]).sum::<DVec3>() / (4.0 * e);
        (v.iter().sum::<f64>() * 0.25, g)
    }

    pub fn color(&self, p: DVec3, near: &Near) -> [f32; 3] {
        let mut acc = f64::MAX;
        let mut color = WHITE;
        for &i in &near.prims {
            let q = &self.prims[i as usize];
            let v = q.distance(p);
            if q.mode == Mode::Dye {
                let share = (0.5 - v / q.radius).clamp(0.0, 1.0);
                let share = (share * share * (3.0 - 2.0 * share)) as f32;
                let t = q.tint.unwrap_or(WHITE);
                for c in 0..3 {
                    color[c] += (t[c] - color[c]) * share;
                }
                continue;
            }
            let (v, tint) = if q.mode == Mode::Carve { (v, q.tint) } else { (v, Some(q.tint.unwrap_or(WHITE))) };
            // share of the new shape at this spot, over the width of the melt
            let k = q.radius.max(1e-6);
            let gap = if q.mode == Mode::Carve { -v - acc } else { acc - v };
            let share = (0.5 + 0.5 * gap / k).clamp(0.0, 1.0);
            let share = (share * share * (3.0 - 2.0 * share)) as f32;
            if let Some(t) = tint {
                if acc == f64::MAX {
                    color = t;
                } else {
                    for c in 0..3 {
                        color[c] += (t[c] - color[c]) * share;
                    }
                }
            }
            acc = if q.mode == Mode::Carve {
                smooth_max(acc, -v, q.radius)
            } else {
                smooth_min(acc, v, q.radius)
            };
        }
        color
    }
}

/// Rounds the corners of an outline.
fn rounded(p: &[DVec2], r: f64) -> Vec<DVec2> {
    if r <= 0.0 {
        return p.to_vec();
    }
    let n = p.len();
    let mut out = Vec::new();
    for i in 0..n {
        let (a, b, c) = (p[(i + n - 1) % n], p[i], p[(i + 1) % n]);
        let (u, v) = (a - b, c - b);
        let from = b + u.normalize_or_zero() * r.min(u.length() * 0.49);
        let to = b + v.normalize_or_zero() * r.min(v.length() * 0.49);
        for k in 0..=6 {
            let t = k as f64 / 6.0;
            out.push(from * (1.0 - t) * (1.0 - t) + b * 2.0 * t * (1.0 - t) + to * t * t);
        }
    }
    out
}
