//! `skin`: one surface through sections, with continuous curvature both along and around.

use std::sync::{Arc, Mutex, OnceLock};

use glam::{DVec2, DVec3};
use reze_ops::surface::SkinOp;
use reze_types::{MeshData, RezeError, RezeResult};

use super::{fill, section, Build};

/// Most the surface may turn between neighboring rows.
const TURN: f64 = 3.0 * std::f64::consts::PI / 180.0;
/// Shape of a rounded end: a little fuller than a circle, so it starts with the curvature of the
/// body it closes instead of a sudden bend.
const FULL: f64 = 2.3;
const END_ROWS: usize = 14;

fn bad(m: impl Into<String>) -> RezeError {
    RezeError::invalid(m.into())
}

/// Share of every section in one row: for the place, and for its change along the body.
struct Row {
    w: Vec<f64>,
    dw: Vec<f64>,
    v: f64,
}

/// A run of sections without a crease between them.
struct Run {
    from: usize,
    u: Vec<f64>,
    /// First and second derivative at each section, as shares of all sections.
    m: Vec<Vec<f64>>,
    s: Vec<Vec<f64>>,
}

impl Run {
    /// `same[i]`: section i + 1 is section i moved, so the stretch between them stays straight.
    fn new(from: usize, to: usize, u_all: &[f64], same: &[bool]) -> Run {
        let k = u_all.len();
        let n = to - from;
        let u = u_all[from..=to].to_vec();
        let h: Vec<f64> = u.windows(2).map(|w| w[1] - w[0]).collect();
        let slope = |i: usize| {
            let mut d = vec![0.0; k];
            d[from + i] = -1.0 / h[i];
            d[from + i + 1] = 1.0 / h[i];
            d
        };
        let mut m = vec![vec![0.0; k]; n + 1];
        let mut s = vec![vec![0.0; k]; n + 1];
        let mut a = 0;
        while a < n {
            if same[from + a] {
                m[a] = slope(a);
                m[a + 1] = slope(a);
                a += 1;
                continue;
            }
            let mut b = a + 1;
            while b < n && !same[from + b] {
                b += 1;
            }
            // cubic spline from a to b: free ends, or running on from a straight stretch
            let size = b - a + 1;
            let mut diag = vec![1.0; size];
            let mut up = vec![0.0; size];
            let mut rhs: Vec<Vec<f64>> = vec![vec![0.0; k]; size];
            let mut low = vec![0.0; size];
            for i in 0..size {
                let j = a + i;
                if i == 0 {
                    if a > 0 {
                        rhs[0] = slope(a - 1);
                    } else {
                        diag[0] = 2.0;
                        up[0] = 1.0;
                        rhs[0] = slope(0).iter().map(|x| x * 3.0).collect();
                    }
                } else if i == size - 1 {
                    if b < n {
                        rhs[i] = slope(b);
                    } else {
                        diag[i] = 2.0;
                        low[i] = 1.0;
                        rhs[i] = slope(b - 1).iter().map(|x| x * 3.0).collect();
                    }
                } else {
                    let (h0, h1) = (h[j - 1], h[j]);
                    (low[i], diag[i], up[i]) = (h1, 2.0 * (h0 + h1), h0);
                    let (d0, d1) = (slope(j - 1), slope(j));
                    rhs[i] = (0..k).map(|q| 3.0 * (h1 * d0[q] + h0 * d1[q])).collect();
                }
            }
            for i in 1..size {
                let f = low[i] / diag[i - 1];
                diag[i] -= f * up[i - 1];
                let (done, rest) = rhs.split_at_mut(i);
                for q in 0..k {
                    rest[0][q] -= f * done[i - 1][q];
                }
            }
            for i in (0..size).rev() {
                for q in 0..k {
                    let next = if i + 1 < size { up[i] * m[a + i + 1][q] } else { 0.0 };
                    m[a + i][q] = (rhs[i][q] - next) / diag[i];
                }
            }
            for j in a + 1..b {
                let d = slope(j);
                s[j] = (0..k)
                    .map(|q| (6.0 * d[q] - 4.0 * m[j][q] - 2.0 * m[j + 1][q]) / h[j])
                    .collect();
            }
            a = b;
        }
        Run { from, u, m, s }
    }

    /// The row a share `t` of the way through span `i`.
    fn row(&self, i: usize, t: f64) -> Row {
        let h = self.u[i + 1] - self.u[i];
        let (t2, t3, t4) = (t * t, t * t * t, t * t * t * t);
        let t5 = t4 * t;
        let e = 10.0 * t3 - 15.0 * t4 + 6.0 * t5;
        let de = (30.0 * t2 - 60.0 * t3 + 30.0 * t4) / h;
        let f = [
            (t - 6.0 * t3 + 8.0 * t4 - 3.0 * t5) * h,
            (-4.0 * t3 + 7.0 * t4 - 3.0 * t5) * h,
            (0.5 * t2 - 1.5 * t3 + 1.5 * t4 - 0.5 * t5) * h * h,
            (0.5 * t3 - t4 + 0.5 * t5) * h * h,
        ];
        let g = [
            1.0 - 18.0 * t2 + 32.0 * t3 - 15.0 * t4,
            -12.0 * t2 + 28.0 * t3 - 15.0 * t4,
            (t - 4.5 * t2 + 6.0 * t3 - 2.5 * t4) * h,
            (1.5 * t2 - 4.0 * t3 + 2.5 * t4) * h,
        ];
        let from = [&self.m[i], &self.m[i + 1], &self.s[i], &self.s[i + 1]];
        let k = self.m[0].len();
        let sum = |c: [f64; 4]| -> Vec<f64> {
            (0..k).map(|q| (0..4).map(|j| c[j] * from[j][q]).sum()).collect()
        };
        let (mut w, mut dw) = (sum(f), sum(g));
        w[self.from + i] += 1.0 - e;
        w[self.from + i + 1] += e;
        dw[self.from + i] -= de;
        dw[self.from + i + 1] += de;
        Row { w, dw, v: self.u[i] + t * h }
    }
}

type Made = Arc<OnceLock<RezeResult<MeshData>>>;
/// The last few skins: a car asks for the same body once for every door cut from it.
static RECENT: Mutex<Vec<(SkinOp, Made)>> = Mutex::new(Vec::new());
const KEEP: usize = 8;

pub fn make_skin(op: &SkinOp) -> RezeResult<MeshData> {
    let made = {
        let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
        let at = recent.iter().position(|r| r.0 == *op);
        let one = at.map_or_else(|| (op.clone(), Made::default()), |i| recent.remove(i));
        let made = one.1.clone();
        recent.push(one);
        if recent.len() > KEEP {
            recent.remove(0);
        }
        made
    };
    made.get_or_init(|| build(op)).clone()
}

fn build(op: &SkinOp) -> RezeResult<MeshData> {
    let k = op.sections.len();
    if k < 2 {
        return Err(bad("skin needs 2 or more sections"));
    }
    if op.ends.iter().any(|e| !e.is_finite() || *e < 0.0) {
        return Err(bad("skin: a rounded end needs a length of zero or more"));
    }
    let flat = section::rings(&op.sections)?;
    let n = flat.at.len();
    let turn = |m: &[f64; 12], a: [f64; 2]| {
        DVec3::new(
            m[0] * a[0] + m[1] * a[1],
            m[4] * a[0] + m[5] * a[1],
            m[8] * a[0] + m[9] * a[1],
        )
    };
    let place = |i: usize| &op.sections[i].place;
    let shift = |i: usize| DVec3::new(place(i)[3], place(i)[7], place(i)[11]);
    let pts: Vec<Vec<DVec3>> = (0..k)
        .map(|i| flat.rings[i].iter().map(|q| turn(place(i), q.p) + shift(i)).collect())
        .collect();
    let dirs: Vec<Vec<DVec3>> =
        (0..k).map(|i| flat.rings[i].iter().map(|q| turn(place(i), q.d)).collect()).collect();

    // distance from section to section, as the average over the ring
    let mut u = vec![0.0; k];
    let mut same = vec![false; k];
    let mut facing = 0.0;
    for i in 0..k - 1 {
        let step: f64 = (0..n).map(|j| pts[i + 1][j].distance(pts[i][j])).sum::<f64>() / n as f64;
        let size = pts[i].iter().map(|p| p.distance(pts[i][0])).fold(0.0, f64::max);
        if step < 1e-6 * size.max(1e-3) {
            return Err(bad(format!(
                "skin: sections {} and {} are in the same place; move() them apart along the body",
                i + 1,
                i + 2
            )));
        }
        u[i + 1] = u[i] + step;
        let whole = pts[i + 1][0] - pts[i][0];
        same[i] = (0..n).all(|j| (pts[i + 1][j] - pts[i][j]).distance(whole) < 1e-7 * size);
        for q in [i, i + 1] {
            let c = pts[q].iter().sum::<DVec3>() / n as f64;
            let area: DVec3 =
                (0..n - 1).map(|j| (pts[q][j] - c).cross(pts[q][j + 1] - c)).sum::<DVec3>();
            let mid = |q: usize| pts[q].iter().sum::<DVec3>() / n as f64;
            let way = area.dot(mid(i + 1) - mid(i));
            if way == 0.0 || way * facing < 0.0 {
                return Err(bad(format!(
                    "skin: section {} faces the wrong way; sections must follow the body in order, each facing along it (an outline faces +z until you rotate it)",
                    q + 1
                )));
            }
            facing = way;
        }
    }

    let mut b = Build::default();
    // around distance for the texture
    let around: Vec<f64> = {
        let big = (0..k)
            .map(|i| (0..n - 1).map(|j| pts[i][j].distance(pts[i][j + 1])).sum::<f64>())
            .fold(0.0, f64::max);
        flat.at.iter().map(|v| v * big).collect()
    };
    let blend = |w: &[f64], from: &[Vec<DVec3>], j: usize| -> DVec3 {
        w.iter().zip(from).map(|(w, r)| r[j] * *w).sum()
    };
    let mut rows = 0;
    let mut runs = Vec::new();
    let mut from = 0;
    for i in 1..k {
        if i == k - 1 || op.sections[i].crease {
            runs.push(Run::new(from, i, &u, &same));
            from = i;
        }
    }
    let mut skip = Vec::new();
    for run in &runs {
        let spans = run.u.len() - 1;
        for i in 0..spans {
            const LOOK: usize = 12;
            let mut turns = vec![0.0f64; n];
            let mut last: Vec<(DVec3, DVec3)> = Vec::new();
            for q in 0..=LOOK {
                let r = run.row(i, q as f64 / LOOK as f64);
                let now: Vec<(DVec3, DVec3)> = (0..n)
                    .step_by(3)
                    .map(|j| {
                        let a = blend(&r.dw, &pts, j).normalize_or_zero();
                        (a, blend(&r.w, &dirs, j).cross(a).normalize_or_zero())
                    })
                    .collect();
                for (t, (a, b)) in turns.iter_mut().zip(now.iter().zip(&last)) {
                    *t += a.0.cross(b.0).length().max(a.1.cross(b.1).length()).min(1.0).asin();
                }
                last = now;
            }
            let most = turns.iter().copied().fold(0.0, f64::max);
            // a bent stretch also keeps its triangles about as long as they are wide
            let long = if most > 0.01 { (run.u[i + 1] - run.u[i]) / (around[n - 1] / 64.0) } else { 1.0 };
            let steps = ((most / TURN).max(long).ceil() as usize).clamp(1, 160);
            for q in 0..=steps {
                if q == steps && i + 1 < spans {
                    break;
                }
                let r = run.row(i, q as f64 / steps as f64);
                for j in 0..n {
                    let normal = blend(&r.w, &dirs, j).cross(blend(&r.dw, &pts, j));
                    b.push(blend(&r.w, &pts, j), normal, DVec2::new(around[j], r.v));
                }
                rows += 1;
            }
        }
        skip.push(rows - 1);
    }

    // ends
    let mut caps = Vec::new();
    for (e, (&reach, run)) in op.ends.iter().zip([&runs[0], &runs[runs.len() - 1]]).enumerate() {
        let sign = if e == 0 { -1.0 } else { 1.0 };
        let r = if e == 0 { run.row(0, 0.0) } else { run.row(run.u.len() - 2, 1.0) };
        let edge: Vec<DVec3> = (0..n).map(|j| blend(&r.w, &pts, j)).collect();
        let dir: Vec<DVec3> = (0..n).map(|j| blend(&r.w, &dirs, j)).collect();
        let q = if e == 0 { 0 } else { k - 1 };
        let m = place(q);
        let mut axis = DVec3::new(m[2], m[6], m[10]).normalize_or_zero();
        let go: Vec<DVec3> = (0..n).map(|j| blend(&r.dw, &pts, j) * sign).collect();
        let mean = go.iter().sum::<DVec3>() / n as f64;
        if axis.dot(mean) < 0.0 {
            axis = -axis;
        }
        let middle = edge[..n - 1].iter().sum::<DVec3>() / (n - 1) as f64;
        if op.bare && op.open[e] {
            continue;
        }
        if reach == 0.0 {
            caps.push((e, axis, edge));
            continue;
        }
        let speed = mean.dot(axis).max(1e-9);
        let first = if e == 0 { 0 } else { rows - 1 };
        let start = b.p.len() as u32;
        // The slope the body arrives with is carried on into the end by g. Where neighbors along the
        // ring arrive with slopes so unlike that their order would turn round, the end would fold
        // through itself: there g levels off before that, with the same slope where it starts.
        let sides: Vec<DVec3> = go.iter().map(|g| *g / speed - axis).collect();
        let turns_at = (0..n - 1).filter_map(|j| {
            let apart = edge[j + 1] - edge[j];
            let closing = -apart.dot(sides[j + 1] - sides[j]) * reach;
            (apart.length_squared() > 1e-12 && closing > 0.0).then(|| apart.length_squared() / closing)
        });
        // the most g reaches is 2/3
        let most = turns_at.fold(f64::INFINITY, f64::min);
        let level = (most < 2.0 / 3.0).then(|| (0.8 * most).max(0.05));
        for i in 1..END_ROWS {
            let (s, c) = (i as f64 / END_ROWS as f64 * std::f64::consts::FRAC_PI_2).sin_cos();
            let (t, f) = (s.powf(2.0 / FULL), c.powf(2.0 / FULL));
            // steps along the curve t^n + f^n = 1
            let (dt, df) = (f.powf(FULL - 1.0), -t.powf(FULL - 1.0));
            let (g, dg) = (t - t * t * t / 3.0, 1.0 - t * t);
            let (g, dg) = level.map_or((g, dg), |l| (l * (g / l).tanh(), dg / (g / l).cosh().powi(2)));
            for j in 0..n {
                let side = sides[j];
                let arm = edge[j] - middle + side * reach * g;
                let along = (axis * reach + side * reach * dg * f) * dt + arm * df;
                let p = middle + axis * reach * t + arm * f;
                b.push(p, dir[j].cross(along) * sign, DVec2::new(around[j], r.v + sign * reach * t));
            }
        }
        let tip = b.push(middle + axis * reach, axis * facing.signum(), DVec2::new(0.0, r.v + sign * reach));
        let ring = |i: usize, j: usize| {
            if i == 0 { (first * n + j) as u32 } else { start + ((i - 1) * n + j) as u32 }
        };
        for i in 0..END_ROWS {
            for j in 0..n - 1 {
                let (p, q) = (ring(i, j), ring(i, j + 1));
                let mut quad = if i + 1 == END_ROWS {
                    vec![[p, q, tip]]
                } else {
                    vec![[p, q, ring(i + 1, j + 1)], [p, ring(i + 1, j + 1), ring(i + 1, j)]]
                };
                if e == 0 {
                    quad.iter_mut().for_each(|t| t.swap(1, 2));
                }
                b.tris.extend(quad);
            }
        }
    }
    for (e, axis, edge) in caps {
        let x = axis.any_orthonormal_vector();
        let y = axis.cross(x);
        let mut loop_: Vec<u32> = Vec::new();
        for j in 0..n - 1 {
            if j == 0 || edge[j].as_vec3() != edge[j - 1].as_vec3() {
                loop_.push(b.push(edge[j], axis * facing.signum(), DVec2::new(edge[j].dot(x), edge[j].dot(y))));
            }
        }
        let area = |l: &[u32]| -> f64 {
            let q = |i: usize| DVec2::new(b.p[l[i % l.len()] as usize].dot(x), b.p[l[i % l.len()] as usize].dot(y));
            (0..l.len()).map(|i| q(i).perp_dot(q(i + 1))).sum()
        };
        let backwards = area(&loop_) < 0.0;
        if backwards {
            loop_.reverse();
        }
        let mut tris = Vec::new();
        fill(&loop_, |i| DVec2::new(b.p[i as usize].dot(x), b.p[i as usize].dot(y)), &mut tris);
        // facing outward for a body whose sections face forward; others are flipped below
        let _ = e;
        if facing < 0.0 {
            tris.iter_mut().for_each(|t| t.swap(1, 2));
        }
        b.tris.extend(tris);
    }
    for i in 0..rows - 1 {
        if skip.contains(&i) {
            continue;
        }
        for j in 0..n - 1 {
            let q = |i: usize, j: usize| (i * n + j) as u32;
            let (p, a, c, d) = (q(i, j), q(i, j + 1), q(i + 1, j + 1), q(i + 1, j));
            let gap = |a: u32, b_: u32| b.p[a as usize].distance_squared(b.p[b_ as usize]);
            if gap(p, c) <= gap(a, d) * (1.0 + 1e-9) {
                b.tris.extend([[p, a, c], [p, c, d]]);
            } else {
                b.tris.extend([[p, a, d], [a, c, d]]);
            }
        }
    }
    if facing < 0.0 {
        b.tris.iter_mut().for_each(|t| t.swap(1, 2));
        b.n.iter_mut().for_each(|n| *n = -*n);
    }
    b.finish()
}

#[cfg(test)]
mod tests {
    use super::Run;

    /// Place, slope and bend run on across every section, also into and out of a straight stretch.
    #[test]
    fn curvature_is_continuous_along_the_body() {
        let u = [0.0, 1.0, 2.7, 5.0, 7.0, 7.8];
        let size = [1.0, 1.6, 1.8, 1.8, 0.8, 0.3];
        let run = Run::new(0, 5, &u, &[false, false, true, false, false]);
        let at = |i: usize, t: f64| {
            let r = run.row(i, t);
            let sum = |w: &[f64]| w.iter().zip(size).map(|(w, s)| w * s).sum::<f64>();
            (sum(&r.w), sum(&r.dw))
        };
        for i in 0..4 {
            let (h0, h1) = (u[i + 1] - u[i], u[i + 2] - u[i + 1]);
            let e = 1e-5;
            let (a, b) = (at(i, 1.0), at(i + 1, 0.0));
            assert!((a.0 - size[i + 1]).abs() < 1e-12 && (b.0 - size[i + 1]).abs() < 1e-12);
            assert!((a.1 - b.1).abs() < 1e-9);
            let bend = [(a.1 - at(i, 1.0 - e / h0).1) / e, (at(i + 1, e / h1).1 - b.1) / e];
            assert!((bend[0] - bend[1]).abs() < 1e-3, "section {}: {bend:?}", i + 2);
        }
        assert!((0..=10).all(|t| (at(2, t as f64 / 10.0).0 - 1.8).abs() < 1e-12));
    }
}
