//! Ropes, cables, fishing line and chains hung between points.

use crate::solid::World;
use crate::{Mesh, Pose, Rotation, Vector};

const FRAME: f32 = 1.0 / 60.0;
const SUB: usize = 40;

pub struct Hang<'a> {
    /// Fixed points in order. With one point the rest hangs free.
    pub points: &'a [Vector],
    pub length: f32,
    /// Distance between simulated points.
    pub spacing: f32,
    /// How far the middle line stays from surfaces.
    pub margin: f32,
    /// 0 for a rope, up to 1 for a stiff cable.
    pub stiffness: f32,
}

struct Line {
    x: Vec<Vector>,
    prev: Vec<Vector>,
    residual: Vec<Vector>,
    w: Vec<f32>,
    rest: f32,
}

impl Line {
    fn new(h: &Hang) -> Result<Line, String> {
        if h.points.is_empty() {
            return Err("give at least one point to hang from".into());
        }
        if !(h.length > 0.0 && h.length < 1000.0) {
            return Err("the length must be more than zero".into());
        }
        let chord: Vec<f32> = h.points.windows(2).map(|p| p[0].distance(p[1])).collect();
        let total: f32 = chord.iter().sum();
        if total > h.length * 1.001 {
            return Err(format!(
                "length {:.3} m is shorter than the {total:.3} m between the points; make it longer",
                h.length
            ));
        }
        let n = (h.length / h.spacing).round().clamp(2.0, 800.0) as usize;
        let rest = h.length / n as f32;
        let mut x = Vec::with_capacity(n + 1);
        let mut w = vec![1.0; n + 1];
        if h.points.len() == 1 {
            // starts level so it swings down to hang
            x.extend((0..=n).map(|i| h.points[0] + Vector::new(rest * i as f32, 0.0, 0.0) * 0.3));
            w[0] = 0.0;
        } else {
            let mut ends = vec![0];
            let mut along = 0.0;
            for c in &chord {
                along += c;
                ends.push((along / total.max(1e-9) * n as f32).round() as usize);
            }
            // Every anchor must own a distinct particle. Otherwise an empty
            // span silently discards its first pin, or leaves only one ring.
            if ends.last() != Some(&n) || ends.windows(2).any(|e| e[0] >= e[1]) {
                return Err("two anchors share a rope point; separate them or use finer spacing".into());
            }
            for (k, e) in ends.windows(2).enumerate() {
                for i in e[0]..e[1] {
                    x.push(h.points[k].lerp(h.points[k + 1], (i - e[0]) as f32 / (e[1] - e[0]) as f32));
                }
            }
            x.push(h.points[h.points.len() - 1]);
            for e in ends {
                w[e] = 0.0;
            }
        }
        Ok(Line { prev: x.clone(), residual: vec![Vector::ZERO; x.len()], x, w, rest })
    }

    fn solve(&mut self, a: usize, b: usize, rest: f32, share: f32) {
        let (wa, wb) = (self.w[a], self.w[b]);
        if wa + wb == 0.0 {
            return;
        }
        let d = self.x[b] - self.x[a];
        let l = d.length();
        if l < 1e-9 {
            return;
        }
        let c = d * (share * (l - rest) / l / (wa + wb));
        self.x[a] += c * wa;
        self.x[b] -= c * wb;
    }

    fn collide(&mut self, world: &World, margin: f32) {
        for i in 0..self.x.len() {
            if self.w[i] == 0.0 {
                continue;
            }
            let (d, n) = world.distance(self.x[i], margin + 0.01);
            if d < margin {
                self.x[i] += n * (margin - d);
                let moved = self.x[i] - self.prev[i];
                let slide = moved - n * moved.dot(n);
                let l = slide.length();
                if l > 0.0 {
                    self.x[i] -= slide * (0.5 * (margin - d) / l).min(1.0);
                }
            }
        }
    }

    /// Keeps the stretches between points out too.
    fn collide_between(&mut self, world: &World, margin: f32) -> f32 {
        let mut worst = 0.0f32;
        for i in 0..self.x.len() - 1 {
            let reach = margin + self.rest;
            if world.distance((self.x[i] + self.x[i + 1]) * 0.5, reach).0 >= reach {
                continue;
            }
            for k in 1..8 {
                let t = k as f32 / 8.0;
                let (d, n) = world.distance(self.x[i].lerp(self.x[i + 1], t), margin + 0.01);
                let (a, b) = (self.w[i] * (1.0 - t), self.w[i + 1] * t);
                let sum = a * (1.0 - t) + b * t;
                if d < margin && sum > 0.0 {
                    worst = worst.max(margin - d);
                    self.x[i] += n * ((margin - d) * a / sum);
                    self.x[i + 1] += n * ((margin - d) * b / sum);
                }
            }
        }
        worst
    }

    fn step(&mut self, world: &World, h: &Hang, rest: f32, wind: Vector, damp: f32) {
        let dt = FRAME / SUB as f32;
        for i in 0..self.x.len() {
            if self.w[i] > 0.0 {
                let v = (self.x[i] - self.prev[i] + self.residual[i]) * damp
                    + (wind + Vector::new(0.0, -9.81, 0.0)) * (dt * dt);
                self.prev[i] = self.x[i];
                self.x[i] += v;
                // Preserve motion smaller than one world-space position increment.
                self.residual[i] = v - (self.x[i] - self.prev[i]);
            }
        }
        let n = self.x.len();
        for i in 0..n - 1 {
            self.solve(i, i + 1, rest, 1.0);
        }
        for i in (0..n - 1).rev() {
            self.solve(i, i + 1, rest, 1.0);
        }
        if h.stiffness > 0.0 {
            for i in 0..n.saturating_sub(2) {
                self.solve(i, i + 2, rest * 2.0, h.stiffness * 0.15);
            }
        }
        self.collide(world, h.margin);
    }

    fn settle(&mut self, world: &World, h: &Hang, seconds: f32) {
        let frames = (seconds / FRAME).round().clamp(1.0, 1800.0) as usize;
        // starts as taut as the straight lines and pays out to its real length
        let taut: f32 = h.points.windows(2).map(|p| p[0].distance(p[1])).sum::<f32>();
        let start = if h.points.len() < 2 { 1.0 } else { taut / h.length };
        let mut still = 0;
        for f in 0..frames {
            let grow = (f as f32 / (frames as f32 * 0.3).min(60.0)).min(1.0);
            let rest = self.rest * (start + (1.0 - start) * grow);
            let before = self.x.clone();
            for sub in 0..SUB {
                self.step(world, h, rest, Vector::ZERO, if f * 3 < frames * 2 { 0.999 } else { 0.99 });
                if sub % 10 == 9 {
                    self.collide_between(world, h.margin);
                }
            }
            let fastest = self.x.iter().zip(&before).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max) / FRAME;
            still = if fastest < 0.01 && grow >= 1.0 { still + 1 } else { 0 };
            if still > 30 {
                break;
            }
        }
        for _ in 0..40 {
            self.collide(world, h.margin);
            if self.collide_between(world, h.margin) < 0.0003 {
                break;
            }
            for i in 0..self.x.len() - 1 {
                self.solve(i, i + 1, self.rest, 1.0);
            }
        }
        self.collide_between(world, h.margin);
        self.collide(world, h.margin);
    }
}

/// The middle line of a rope that has come to rest.
pub fn hang(h: &Hang, world: &World, seconds: f32) -> Result<Vec<Vector>, String> {
    let mut line = Line::new(h)?;
    line.settle(world, h, seconds);
    Ok(line.x)
}

/// A rope swinging in a gusting side wind that repeats every `seconds`. Returns the points at
/// 30 keys per second; the last key is the first.
pub fn swing(h: &Hang, seconds: f32, wind: f32) -> Result<Vec<Vec<Vector>>, String> {
    if !(0.5..=20.0).contains(&seconds) {
        return Err("swing: the time should be between 0.5 and 20 seconds".into());
    }
    let world = World::default();
    let mut line = Line::new(h)?;
    line.settle(&world, h, 3.0);
    // across the line between the ends
    let along = h.points[h.points.len() - 1] - h.points[0];
    let side = along.cross(Vector::Y).try_normalize().unwrap_or(Vector::Z);
    let period = 2 * (seconds * 30.0).round() as usize;
    let warm = ((6.0 / seconds).ceil() as usize) * period;
    let mut frames = Vec::new();
    for f in 0..=warm + period {
        if f >= warm && (f - warm) % 2 == 0 {
            frames.push(line.x.clone());
        }
        let push = side * (wind * (std::f32::consts::TAU * (f % period) as f32 / period as f32).sin());
        for _ in 0..SUB {
            line.step(&world, h, line.rest, push, 0.9995);
        }
    }
    let count = frames.len();
    let gap: Vec<Vector> = frames[count - 1].iter().zip(&frames[0]).map(|(a, b)| *a - *b).collect();
    for (k, f) in frames.iter_mut().enumerate() {
        for (p, g) in f.iter_mut().zip(&gap) {
            *p -= *g * (k as f32 / (count - 1) as f32);
        }
    }
    frames[count - 1] = frames[0].clone();
    Ok(frames)
}

/// A side and up direction at each point, carried along without twisting.
fn frames_along(p: &[Vector]) -> Vec<(Vector, Vector, Vector)> {
    let n = p.len();
    let dir = |i: usize| (p[(i + 1).min(n - 1)] - p[i.saturating_sub(1)]).try_normalize().unwrap_or(Vector::X);
    let mut t0 = dir(0);
    let mut side = t0.cross(Vector::Y).try_normalize().unwrap_or(Vector::Z);
    (0..n)
        .map(|i| {
            let t = dir(i);
            side = Rotation::from_rotation_arc(t0, t) * side;
            side = (side - t * side.dot(t)).try_normalize().unwrap_or(side);
            t0 = t;
            (t, side, side.cross(t))
        })
        .collect()
}

/// A round closed tube along the points.
pub fn tube(p: &[Vector], radius: f32, sides: usize) -> Mesh {
    let mut m = Mesh::default();
    for (i, (_, s, u)) in frames_along(p).into_iter().enumerate() {
        for k in 0..sides {
            let a = std::f32::consts::TAU * k as f32 / sides as f32;
            m.v.push(p[i] + (s * a.cos() + u * a.sin()) * radius);
        }
    }
    let n = sides as u32;
    for i in 0..p.len() as u32 - 1 {
        for k in 0..n {
            let (a, b) = (i * n + k, i * n + (k + 1) % n);
            m.t.push([a, b, b + n]);
            m.t.push([a, b + n, a + n]);
        }
    }
    let last = (p.len() as u32 - 1) * n;
    for k in 1..n - 1 {
        m.t.push([0, k + 1, k]);
        m.t.push([last, last + k, last + k + 1]);
    }
    orient(&mut m);
    m
}

/// Makes a closed mesh face outward.
fn orient(m: &mut Mesh) {
    let vol: f32 = m.t.iter().map(|t| {
        let [a, b, c] = t.map(|i| m.v[i as usize]);
        a.dot(b.cross(c))
    }).sum();
    if vol < 0.0 {
        m.t.iter_mut().for_each(|t| t.swap(1, 2));
    }
}

/// Sizes of one chain link for a wire of diameter `d`.
#[derive(Clone, Copy)]
pub struct Link {
    pub wire: f32,
    /// Half length and half width of the wire's middle line.
    pub a: f32,
    pub b: f32,
    /// Distance from one link's middle to the next.
    pub pitch: f32,
}

impl Link {
    pub fn new(d: f32) -> Link {
        let (pitch, gap) = (3.4 * d, 0.45 * d);
        Link { wire: d, a: (pitch + d + gap) / 2.0, b: 1.45 * d, pitch }
    }

    /// Distance the chain's middle keeps from surfaces, with the links lying at 45 degrees.
    pub fn margin(&self) -> f32 {
        self.b * std::f32::consts::FRAC_1_SQRT_2 + self.wire / 2.0 + 0.0005
    }

    /// The wire's middle line, a stadium in the plane of x (along) and y.
    fn path(&self) -> Vec<(f32, f32)> {
        let straight = self.a - self.b;
        let mut out = Vec::new();
        for (end, from) in [(straight, -90.0f32), (-straight, 90.0)] {
            for k in 0..=8 {
                let a = (from + 22.5 * k as f32).to_radians();
                out.push((end + self.b * a.cos(), self.b * a.sin()));
            }
        }
        out
    }

    /// One link, centered, long axis x.
    pub fn mesh(&self, sides: usize) -> Mesh {
        let p = self.path();
        let n = p.len();
        let mut m = Mesh::default();
        for i in 0..n {
            let (a, b) = (p[(i + n - 1) % n], p[(i + 1) % n]);
            let t = Vector::new(b.0 - a.0, b.1 - a.1, 0.0).normalize_or_zero();
            let out = Vector::new(t.y, -t.x, 0.0);
            for k in 0..sides {
                let r = std::f32::consts::TAU * k as f32 / sides as f32;
                m.v.push(Vector::new(p[i].0, p[i].1, 0.0) + (out * r.cos() + Vector::Z * r.sin()) * (self.wire / 2.0));
            }
        }
        let (n, s) = (n as u32, sides as u32);
        for i in 0..n {
            for k in 0..s {
                let at = |i: u32, k: u32| (i % n) * s + k % s;
                m.t.push([at(i, k), at(i + 1, k), at(i + 1, k + 1)]);
                m.t.push([at(i, k), at(i + 1, k + 1), at(i, k + 1)]);
            }
        }
        orient(&mut m);
        m
    }
}

/// Where each link sits: the middle of each stretch of the line, every other one turned over.
pub fn link_poses(p: &[Vector]) -> Vec<Pose> {
    let f = frames_along(p);
    (0..p.len() - 1)
        .map(|i| {
            let t = (p[i + 1] - p[i]).try_normalize().unwrap_or(Vector::X);
            let side = (f[i].1 - t * f[i].1.dot(t)).normalize_or_zero();
            let roll = if i % 2 == 0 { 45.0f32 } else { -45.0 }.to_radians();
            let y = Rotation::from_axis_angle(t, roll) * side;
            let turn = Rotation::from_mat3(&rapier3d::math::Matrix::from_cols(t, y, t.cross(y)));
            Pose { at: (p[i] + p[i + 1]) * 0.5, turn }
        })
        .collect()
}
