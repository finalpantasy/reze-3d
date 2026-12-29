//! Outlines as smooth curves over one shared parameter, so that sections blend point by point.

use reze_ops::surface::{Outline, Section};
use reze_types::{RezeError, RezeResult};

pub type P2 = [f64; 2];
type Poly = [P2; 6];

const TAU: f64 = std::f64::consts::TAU;
/// Most a ring may turn between neighboring points.
const TURN: f64 = 5.0 * std::f64::consts::PI / 180.0;

fn mix(a: P2, b: P2, t: f64) -> P2 {
    [a[0] + b[0] * t, a[1] + b[1] * t]
}
fn len(a: P2) -> f64 {
    a[0].hypot(a[1])
}

fn poly_at(c: &Poly, t: f64) -> (P2, P2, P2) {
    let (mut p, mut d, mut dd) = ([0.0; 2], [0.0; 2], [0.0; 2]);
    for k in 0..2 {
        for i in (0..6).rev() {
            dd[k] = dd[k] * t + 2.0 * d[k];
            d[k] = d[k] * t + p[k];
            p[k] = p[k] * t + c[i][k];
        }
    }
    (p, d, dd)
}

/// The quintic with the given position, first and second derivative at both ends.
fn hermite5(a: (P2, P2, P2), b: (P2, P2, P2)) -> Poly {
    let mut c = [[0.0; 2]; 6];
    for k in 0..2 {
        let (p0, v0, a0, p1, v1, a1) = (a.0[k], a.1[k], a.2[k], b.0[k], b.1[k], b.2[k]);
        let d = p1 - p0;
        c[0][k] = p0;
        c[1][k] = v0;
        c[2][k] = a0 / 2.0;
        c[3][k] = 10.0 * d - 6.0 * v0 - 4.0 * v1 - 1.5 * a0 + 0.5 * a1;
        c[4][k] = -15.0 * d + 8.0 * v0 + 7.0 * v1 + 1.5 * a0 - a1;
        c[5][k] = 6.0 * d - 3.0 * v0 - 3.0 * v1 - 0.5 * a0 + 0.5 * a1;
    }
    c
}

/// The stretch of `c` from t0 to t1 as a polynomial of its own.
fn stretch(c: &Poly, t0: f64, t1: f64) -> Poly {
    let h = t1 - t0;
    let end = |t: f64| {
        let (p, d, dd) = poly_at(c, t);
        (p, d.map(|x| x * h), dd.map(|x| x * h * h))
    };
    hermite5(end(t0), end(t1))
}

const CELLS: usize = 12;

/// Polynomial pieces measured by arc length.
struct Path {
    pieces: Vec<(Poly, [f64; CELLS + 1])>,
    /// Arc length at the start of each piece, and the whole.
    starts: Vec<f64>,
    /// Knots shared by all sections (0..1) and this section's arc length there, with its slope.
    map: Vec<(f64, f64, f64)>,
    /// The map is a plain cubic spline; otherwise a stiffer one that can never run backward.
    even: bool,
    /// Arc length where the way round begins, when there is no map.
    begin: f64,
}

fn arc(c: &Poly, t0: f64, t1: f64) -> f64 {
    // five point Gauss
    const G: [(f64, f64); 5] = [
        (0.0, 0.568_888_888_888_889),
        (0.538_469_310_105_683, 0.478_628_670_499_366),
        (-0.538_469_310_105_683, 0.478_628_670_499_366),
        (0.906_179_845_938_664, 0.236_926_885_056_189),
        (-0.906_179_845_938_664, 0.236_926_885_056_189),
    ];
    let (m, h) = ((t0 + t1) / 2.0, (t1 - t0) / 2.0);
    G.iter().map(|(x, w)| w * len(poly_at(c, m + h * x).1)).sum::<f64>() * h
}

impl Path {
    fn new(polys: Vec<Poly>) -> Path {
        let mut starts = vec![0.0];
        let mut pieces = Vec::new();
        for c in polys {
            let mut table = [0.0; CELLS + 1];
            for i in 0..CELLS {
                table[i + 1] =
                    table[i] + arc(&c, i as f64 / CELLS as f64, (i + 1) as f64 / CELLS as f64);
            }
            starts.push(starts[starts.len() - 1] + table[CELLS]);
            pieces.push((c, table));
        }
        Path { pieces, starts, map: Vec::new(), even: false, begin: 0.0 }
    }
    fn total(&self) -> f64 {
        self.starts[self.starts.len() - 1]
    }
    /// Begins straight below the middle, where ovals begin too, so a blend between them does not
    /// twist.
    fn begin_below(&mut self) {
        const N: usize = 1024;
        let ring: Vec<P2> = (0..N).map(|i| self.at(i as f64 / N as f64).0).collect();
        let x = ring.iter().map(|p| p[0]).sum::<f64>() / N as f64;
        let mut low = (f64::INFINITY, 0.0);
        for i in 0..N {
            let (a, b) = (ring[i], ring[(i + 1) % N]);
            if (a[0] <= x) != (b[0] <= x) {
                let t = (x - a[0]) / (b[0] - a[0]);
                let y = a[1] + (b[1] - a[1]) * t;
                if y < low.0 {
                    low = (y, (i as f64 + t) / N as f64);
                }
            }
        }
        self.begin = low.1 * self.total();
    }
    /// Arc length at the middle of piece `i`.
    fn middle(&self, i: usize) -> f64 {
        self.starts[i] + self.pieces[i].1[CELLS / 2]
    }
    /// Lets arc length run from `s[i]` at `v[i]` to the next, once round. The run is as even as it
    /// can be: a sudden change of pace here would show as a ripple between two sections.
    fn set_knots(&mut self, v: &[f64], s: &[f64]) {
        let n = v.len() - 1;
        let h: Vec<f64> = (0..n).map(|i| v[i + 1] - v[i]).collect();
        let slope: Vec<f64> = (0..n).map(|i| (s[i + 1] - s[i]) / h[i]).collect();
        // periodic cubic spline, solved by sweeping until it settles
        let mut m = vec![s[n]; n];
        for _ in 0..200 {
            for i in 0..n {
                let (b, a) = ((i + n - 1) % n, (i + 1) % n);
                let right = 3.0 * (h[i] * slope[b] + h[b] * slope[i]);
                m[i] = (right - h[i] * m[b] - h[b] * m[a]) / (2.0 * (h[b] + h[i]));
            }
        }
        self.even = (0..n).all(|i| {
            let (a, b, d) = (m[i], m[(i + 1) % n], slope[i]);
            let middle = 1.5 * d - 0.25 * (a + b);
            a.min(b).min(middle) > 0.3 * d && a.max(b) < 3.0 * d
        });
        if !self.even {
            for i in 0..n {
                let (a, b) = (slope[(i + n - 1) % n], slope[i]);
                m[i] = 2.0 * a * b / (a + b).max(1e-300);
            }
        }
        self.map = (0..=n).map(|i| (v[i], s[i], m[i % n])).collect();
    }
    fn at(&self, v: f64) -> (P2, P2) {
        let (s, ds) = if self.map.is_empty() {
            ((v.clamp(0.0, 1.0) * self.total() + self.begin) % self.total(), self.total())
        } else {
            let k = self.map.partition_point(|m| m.0 <= v).clamp(1, self.map.len() - 1) - 1;
            let (a, b) = (self.map[k], self.map[k + 1]);
            let h = b.0 - a.0;
            let (va, vb) = (a.2 * h, b.2 * h);
            // the second derivatives a cubic would have, or none at the knots
            let (ka, kb) = if self.even {
                let d = b.1 - a.1;
                (6.0 * d - 4.0 * va - 2.0 * vb, -6.0 * d + 2.0 * va + 4.0 * vb)
            } else {
                (0.0, 0.0)
            };
            let c = hermite5(([a.1, 0.], [va, 0.], [ka, 0.]), ([b.1, 0.], [vb, 0.], [kb, 0.]));
            let (p, d, _) = poly_at(&c, ((v - a.0) / h).clamp(0.0, 1.0));
            (p[0], d[0] / h)
        };
        let piece = self.starts.partition_point(|x| *x <= s).clamp(1, self.pieces.len()) - 1;
        let (c, table) = &self.pieces[piece];
        let s = (s - self.starts[piece]).clamp(0.0, table[CELLS]);
        let i = table.partition_point(|x| *x <= s).clamp(1, CELLS) - 1;
        let t0 = i as f64 / CELLS as f64;
        let share = (s - table[i]) / (table[i + 1] - table[i]).max(1e-300);
        let mut t = t0 + share / CELLS as f64;
        for _ in 0..4 {
            let speed = len(poly_at(c, t).1).max(1e-300);
            t = (t - (table[i] + arc(c, t0, t) - s) / speed).clamp(0.0, 1.0);
        }
        let (p, d, _) = poly_at(c, t);
        let l = len(d).max(1e-300);
        (p, [d[0] / l * ds, d[1] / l * ds])
    }
}

enum Curve {
    Oval { a: f64, b: f64, n: f64, table: Vec<f64> },
    Airfoil { camber: f64, peak: f64, thick: f64, chord: f64 },
    Path(Path),
}

fn oval(a: f64, b: f64, n: f64, th: f64) -> (P2, P2) {
    let (s, c) = th.sin_cos();
    let q = c.abs().powf(n) + s.abs().powf(n);
    let r = q.powf(-1.0 / n);
    let dq = n * (s.abs().powf(n - 1.0) * s.signum() * c - c.abs().powf(n - 1.0) * c.signum() * s);
    let dr = -r / q * dq / n;
    ([a * r * c, b * r * s], [a * (dr * c - r * s), b * (dr * s + r * c)])
}

impl Curve {
    fn at(&self, v: f64) -> (P2, P2) {
        match self {
            Curve::Oval { a, b, n, table } => {
                let start = -TAU / 4.0;
                if table.is_empty() {
                    let (p, d) = oval(*a, *b, *n, start + TAU * v);
                    return (p, d.map(|x| x * TAU));
                }
                // evenly along the outline, to blend with cornered sections
                let cells = table.len() - 1;
                let total = table[cells];
                let s = v.clamp(0.0, 1.0) * total;
                let i = table.partition_point(|x| *x <= s).clamp(1, cells) - 1;
                let step = TAU / cells as f64;
                let mut th = start
                    + step * (i as f64 + (s - table[i]) / (table[i + 1] - table[i]).max(1e-300));
                let t0 = start + step * i as f64;
                for _ in 0..4 {
                    let run = oval_arc(*a, *b, *n, t0, th);
                    th -= (table[i] + run - s) / len(oval(*a, *b, *n, th).1).max(1e-300);
                }
                let (p, d) = oval(*a, *b, *n, th);
                let l = len(d).max(1e-300);
                (p, d.map(|x| x / l * total))
            }
            Curve::Airfoil { camber, peak, thick, chord } => {
                let f = |v: f64| {
                    let beta = v * TAU;
                    let (x, root) = ((1.0 + beta.cos()) / 2.0, (beta / 2.0).cos());
                    let side = if v <= 0.5 { 1.0 } else { -1.0 };
                    let y = 5.0 * thick * (0.2969 * root
                        + side * x * (-0.1260 + x * (-0.3516 + x * (0.2843 - x * 0.1036))));
                    let (yc, dy) = if *camber == 0.0 {
                        (0.0, 0.0)
                    } else {
                        let q = if x < *peak { *peak } else { 1.0 - peak };
                        let (m, p) = (*camber, *peak);
                        let at = if x < p { 0.0 } else { 1.0 - 2.0 * p };
                        (m / (q * q) * (at + 2.0 * p * x - x * x), 2.0 * m / (q * q) * (p - x))
                    };
                    let l = dy.hypot(1.0);
                    [chord * (x - y * dy / l - 0.25), chord * (yc + y / l)]
                };
                let h = 1e-5;
                let (a, b) = ((v - h).max(0.0), (v + h).min(1.0));
                let d = mix(f(b), f(a), -1.0).map(|x| x / (b - a));
                (f(v), d)
            }
            Curve::Path(p) => p.at(v),
        }
    }
}

fn oval_arc(a: f64, b: f64, n: f64, t0: f64, t1: f64) -> f64 {
    let (m, h) = ((t0 + t1) / 2.0, (t1 - t0) / 2.0);
    let g = 0.774_596_669_241_483;
    let f = |x: f64| len(oval(a, b, n, m + h * x).1);
    h * (5.0 * f(-g) + 8.0 * f(0.0) + 5.0 * f(g)) / 9.0
}

/// One point of a ring: place, and the way the outline runs through it.
#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub p: P2,
    pub d: P2,
}

/// Rings with the same number of points, matched point by point. The last point repeats the first.
/// A crease has two points in the same place with different directions.
pub struct Rings {
    pub rings: Vec<Vec<Point>>,
    /// Around parameter, 0..1.
    pub at: Vec<f64>,
}

fn bad(m: impl Into<String>) -> RezeError {
    RezeError::invalid(m.into())
}

fn check(s: &Section, i: usize) -> RezeResult<()> {
    let who = format!("section {}", i + 1);
    if s.place.iter().any(|x| !x.is_finite()) {
        return Err(bad(format!("{who}: its position is not a number")));
    }
    match &s.shape {
        Outline::Between { .. } => {}
        Outline::Oval { w, h, n } => {
            if !(w.is_finite() && h.is_finite() && *w > 0.0 && *h > 0.0) {
                return Err(bad(format!("{who}: an oval needs a width and height above zero")));
            }
            if !(2.0..=20.0).contains(n) {
                return Err(bad(format!("{who}: oval squareness goes from 2 (ellipse) to 20 (box), not {n}")));
            }
        }
        Outline::Airfoil { code, chord } => {
            if !(chord.is_finite() && *chord > 0.0) {
                return Err(bad(format!("{who}: an airfoil needs a chord above zero")));
            }
            let ok = code.len() == 4 && code.bytes().all(|c| c.is_ascii_digit());
            if !ok || &code[2..] == "00" || (code.as_bytes()[0] == b'0') != (code.as_bytes()[1] == b'0') {
                return Err(bad(format!("{who}: \"{code}\" is not a NACA 4-digit airfoil; try \"2412\" (2% camber at 40%, 12% thick) or \"0010\"")));
            }
        }
        Outline::Corners { corners, bow, half } => {
            if corners.len() < if *half { 2 } else { 3 } {
                return Err(bad(format!("{who}: an outline needs 3 or more corners (half: 2)")));
            }
            if corners.iter().flatten().any(|x| !x.is_finite()) || corners.iter().any(|c| c[2] < 0.0) {
                return Err(bad(format!("{who}: corners need x, y and a radius of zero or more")));
            }
            if !(-0.3..=0.3).contains(bow) {
                return Err(bad(format!("{who}: bow is a share of the side length from -0.3 to 0.3, not {bow}")));
            }
            if *half && corners.iter().any(|c| c[0] < 0.0) {
                return Err(bad(format!("{who}: half() takes the x >= 0 side only, listed from bottom to top")));
            }
        }
    }
    Ok(())
}

/// All corners, with `half` mirrored out.
fn full(corners: &[[f64; 3]], half: bool) -> Vec<[f64; 3]> {
    let mut c = corners.to_vec();
    if half {
        c.extend(corners.iter().rev().filter(|c| c[0] > 0.0).map(|c| [-c[0], c[1], c[2]]));
    }
    c
}

fn path(c: &[[f64; 3]], bow: f64, soft: &[bool], at_corner: bool, who: usize) -> RezeResult<Path> {
    let n = c.len();
    let area: f64 = (0..n).map(|i| c[i][0] * c[(i + 1) % n][1] - c[(i + 1) % n][0] * c[i][1]).sum();
    if area <= 0.0 {
        return Err(bad(format!("section {}: list its corners anticlockwise (half: from bottom to top)", who + 1)));
    }
    let xy = |i: usize| [c[i % n][0], c[i % n][1]];
    let side_len: Vec<f64> = (0..n).map(|i| len(mix(xy(i + 1), xy(i), -1.0))).collect();
    if let Some(i) = side_len.iter().position(|l| *l < 1e-7) {
        return Err(bad(format!("section {}: corners {} and {} are in the same place", who + 1, i + 1, (i + 1) % n + 1)));
    }
    let sides: Vec<Poly> = (0..n)
        .map(|i| {
            let (a, b) = (xy(i), xy(i + 1));
            let d = mix(b, a, -1.0);
            let k = 4.0 * bow;
            let out = [d[1] * k, -d[0] * k];
            [a, mix(d, out, 1.0), out.map(|x| -x), [0.; 2], [0.; 2], [0.; 2]]
        })
        .collect();
    // how much of each side a corner uses up; the blend starts early because it eases into its curve
    let reach: Vec<f64> = (0..n)
        .map(|i| {
            if !soft[i] {
                return 0.0;
            }
            let short = side_len[i].min(side_len[(i + n - 1) % n]);
            let (u, v) = (mix(xy(i), xy(i + n - 1), -1.0), mix(xy(i + 1), xy(i), -1.0));
            let turn = (u[0] * v[1] - u[1] * v[0]).atan2(u[0] * v[0] + u[1] * v[1]).abs();
            (1.3 * c[i][2] * (turn / 2.0).tan()).clamp(short * 1e-3, short * 0.46)
        })
        .collect();
    let trimmed: Vec<Poly> = (0..n)
        .map(|i| stretch(&sides[i], reach[i] / side_len[i], 1.0 - reach[(i + 1) % n] / side_len[i]))
        .collect();
    let corner = |i: usize| {
        let (a, b) = (poly_at(&trimmed[(i + n - 1) % n], 1.0), poly_at(&trimmed[i], 0.0));
        let l = (len(mix(b.0, a.0, -1.0)) + 4.0 * reach[i]) / 3.0;
        let end = |e: (P2, P2, P2)| {
            let v = len(e.1);
            let t = e.1.map(|x| x / v);
            // only the part of the second derivative that bends the curve
            let k = (e.1[0] * e.2[1] - e.1[1] * e.2[0]) / (v * v * v);
            (e.0, t.map(|x| x * l), [-t[1] * k * l * l, t[0] * k * l * l])
        };
        hermite5(end(a), end(b))
    };
    let mut out = Vec::new();
    if !at_corner {
        out.push(stretch(&trimmed[n - 1], 0.5, 1.0));
    }
    for i in 0..n {
        if soft[i] {
            let k = corner(i);
            out.push(if at_corner && i == 0 { stretch(&k, 0.5, 1.0) } else { k });
        }
        if i < n - 1 || at_corner {
            out.push(trimmed[i]);
        }
    }
    out.push(if !at_corner {
        stretch(&trimmed[n - 1], 0.0, 0.5)
    } else if soft[0] {
        stretch(&corner(0), 0.0, 0.5)
    } else {
        return Ok(Path::new(out));
    });
    Ok(Path::new(out))
}

/// Turns the outlines into matching rings.
/// Adds the plain outlines `shape` is a mix of, with the share of each.
fn parts(shape: &Outline, share: f64, who: usize, out: &mut Vec<(Outline, f64, usize)>) -> RezeResult<()> {
    let Outline::Between { a, b, share: t } = shape else {
        out.push((shape.clone(), share, who));
        return Ok(());
    };
    if !(0.0..=1.0).contains(t) || out.len() > 4096 {
        return Err(bad(format!("section {}: the share between two outlines goes from 0 to 1", who + 1)));
    }
    parts(a, share * (1.0 - t), who, out)?;
    parts(b, share * t, who, out)
}

pub fn rings(sections: &[Section]) -> RezeResult<Rings> {
    if !sections.iter().any(|s| matches!(s.shape, Outline::Between { .. })) {
        return plain(sections);
    }
    let mut from = Vec::new();
    for (i, s) in sections.iter().enumerate() {
        parts(&s.shape, 1.0, i, &mut from)?;
    }
    // the same outline is often used by many sections
    let mut leaves: Vec<Section> = Vec::new();
    let mut use_: Vec<(usize, usize, f64)> = Vec::new();
    for (shape, share, who) in from {
        let at = leaves.iter().position(|l| l.shape == shape).unwrap_or_else(|| {
            leaves.push(Section { shape, ..sections[who].clone() });
            leaves.len() - 1
        });
        use_.push((who, at, share));
    }
    let flat = plain(&leaves)?;
    let none = Point { p: [0.0; 2], d: [0.0; 2] };
    let mut rings = vec![vec![none; flat.at.len()]; sections.len()];
    for (who, at, share) in use_ {
        for (to, q) in rings[who].iter_mut().zip(&flat.rings[at]) {
            for k in 0..2 {
                to.p[k] += q.p[k] * share;
                to.d[k] += q.d[k] * share;
            }
        }
    }
    Ok(Rings { rings, at: flat.at })
}

fn plain(sections: &[Section]) -> RezeResult<Rings> {
    for (i, s) in sections.iter().enumerate() {
        check(s, i)?;
    }
    let foil = |s: &Section| matches!(s.shape, Outline::Airfoil { .. });
    if sections.iter().any(foil) && !sections.iter().all(foil) {
        return Err(bad("airfoil sections only blend with other airfoils"));
    }
    let cornered: Vec<Option<Vec<[f64; 3]>>> = sections
        .iter()
        .map(|s| match &s.shape {
            Outline::Corners { corners, half, .. } => Some(full(corners, *half)),
            _ => None,
        })
        .collect();
    let count = |c: &Option<Vec<[f64; 3]>>| c.as_ref().map(Vec::len);
    let alike = cornered.iter().all(|c| count(c) == count(&cornered[0]));
    let keel = |s: &Section| matches!(&s.shape, Outline::Corners{corners, half: true, ..} if corners[0][0] == 0.0);
    if alike && sections.iter().any(keel) && !sections.iter().all(keel) {
        return Err(bad("every half() section must begin the same way: either all at x = 0 or none"));
    }

    let mut curves = Vec::new();
    let mut breaks = Vec::new();
    for (i, s) in sections.iter().enumerate() {
        curves.push(match (&s.shape, &cornered[i]) {
            (Outline::Oval { w, h, n }, _) => {
                let (a, b) = (w / 2.0, h / 2.0);
                let mut table = Vec::new();
                if !alike {
                    table.push(0.0);
                    for k in 0..256 {
                        let t = |k: i32| (k as f64 / 256.0 - 0.25) * TAU;
                        table.push(table[k as usize] + oval_arc(a, b, *n, t(k), t(k + 1)));
                    }
                }
                Curve::Oval { a, b, n: *n, table }
            }
            (Outline::Airfoil { code, chord }, _) => {
                let d: Vec<f64> = code.bytes().map(|c| (c - b'0') as f64).collect();
                Curve::Airfoil {
                    camber: d[0] / 100.0,
                    peak: d[1] / 10.0,
                    thick: (d[2] * 10.0 + d[3]) / 100.0,
                    chord: *chord,
                }
            }
            (Outline::Between { .. }, _) => return Err(bad("an outline between two others was not split up")),
            (Outline::Corners { bow, .. }, c) => {
                let c = c.as_ref().expect("cornered");
                let soft: Vec<bool> = (0..c.len())
                    .map(|k| !alike || cornered.iter().flatten().any(|o| o[k][2] > 0.0))
                    .collect();
                let mut p = path(c, *bow, &soft, keel(s), i)?;
                if !alike {
                    p.begin_below();
                }
                Curve::Path(p)
            }
        });
    }
    if alike && cornered[0].is_some() {
        // knots at the middle of every corner, at the average share of the way round
        let paths: Vec<&Path> =
            curves.iter().map(|c| if let Curve::Path(p) = c { p } else { unreachable!() }).collect();
        let c = cornered[0].as_ref().expect("cornered");
        let at_corner = keel(&sections[0]);
        let mut knots: Vec<Vec<f64>> = vec![vec![0.0]; paths.len()];
        let mut sharp = Vec::new();
        let mut piece = if at_corner { 0 } else { 1 };
        for i in 0..c.len() {
            let soft = cornered.iter().flatten().any(|o| o[i][2] > 0.0);
            if i > 0 || !at_corner {
                for (k, p) in knots.iter_mut().zip(&paths) {
                    k.push(if soft { p.middle(piece) } else { p.starts[piece] });
                }
            }
            if !soft {
                sharp.push(knots[0].len() - 1);
            }
            piece += 1 + soft as usize;
        }
        for (k, p) in knots.iter_mut().zip(&paths) {
            k.push(p.total());
        }
        let v: Vec<f64> = (0..knots[0].len())
            .map(|j| knots.iter().map(|k| k[j] / k[k.len() - 1]).sum::<f64>() / knots.len() as f64)
            .collect();
        breaks.extend(sharp.iter().map(|i| v[*i]));
        for (c, k) in curves.iter_mut().zip(&knots) {
            if let Curve::Path(p) = c {
                p.set_knots(&v, k);
            }
        }
    }
    if foil(&sections[0]) {
        breaks.push(0.0);
    }

    // spread points so that no section turns more than TURN per step, with a few on flat sides
    let mut stops = breaks.clone();
    if !stops.contains(&0.0) {
        stops.insert(0, 0.0);
    }
    stops.push(1.0);
    let nudge = if foil(&sections[0]) { 2e-3 } else { 1e-9 };
    let mut at: Vec<(f64, f64)> = Vec::new();
    for w in stops.windows(2) {
        let cells = ((w[1] - w[0]) * 960.0).ceil().max(16.0) as usize;
        let v = |k: usize| w[0] + (w[1] - w[0]) * k as f64 / cells as f64;
        let inner = |x: f64| x.clamp(w[0] + nudge, w[1] - nudge);
        let mut dens = vec![(w[1] - w[0]) * 56.0 / cells as f64; cells];
        for c in &curves {
            let dirs: Vec<f64> = (0..=cells)
                .map(|k| {
                    let d = c.at(inner(v(k))).1;
                    d[1].atan2(d[0])
                })
                .collect();
            for k in 0..cells {
                let turn = (dirs[k + 1] - dirs[k] + TAU * 1.5).rem_euclid(TAU) - TAU / 2.0;
                dens[k] = dens[k].max(turn.abs() / TURN);
            }
        }
        let total: f64 = dens.iter().sum();
        let steps = ((total / 2.0).ceil() as usize * 2).max(2);
        let (mut k, mut run) = (0, 0.0);
        at.push((w[0], 1.0));
        for j in 1..steps {
            let want = total * j as f64 / steps as f64;
            while k < cells - 1 && run + dens[k] < want {
                run += dens[k];
                k += 1;
            }
            let share = ((want - run) / dens[k]).clamp(0.0, 1.0);
            at.push((w[0] + (w[1] - w[0]) * (k as f64 + share) / cells as f64, 0.0));
        }
        if breaks.contains(&w[1]) || w[1] == 1.0 {
            at.push((w[1], -1.0));
        }
    }
    let rings = curves
        .iter()
        .map(|c| {
            let mut ring: Vec<Point> = at
                .iter()
                .map(|(v, side)| Point { p: c.at(*v).0, d: c.at(v + side * nudge).1 })
                .collect();
            for i in 1..ring.len() {
                if at[i].0 == at[i - 1].0 {
                    ring[i].p = ring[i - 1].p;
                }
            }
            let last = ring.len() - 1;
            ring[last].p = ring[0].p;
            if !breaks.contains(&0.0) {
                ring[last].d = ring[0].d;
            }
            ring
        })
        .collect();
    Ok(Rings { rings, at: at.iter().map(|a| a.0).collect() })
}
