//! One camera model for drawings and photos, a depth/triangle buffer, and the
//! visible edges of a model as exact 3D points.
use crate::scene::{Model, NONE};
use glam::{Mat3, Vec2, Vec3};
use rayon::prelude::*;

/// x = mid + s * (R(p - c).xy + shift) / (1 + k * depth). k = 0 is a drawing
/// without perspective, otherwise 1/k is the camera distance in meters.
#[derive(Clone, Copy, Debug)]
pub struct Cam {
    /// Rows: picture right, picture down, away from the viewer.
    pub r: Mat3,
    /// Extra stretch of the model per axis, for proportion checks. Normally 1.
    pub g: Vec3,
    pub c: Vec3,
    pub shift: Vec2,
    pub s: f32,
    pub k: f32,
    pub mid: Vec2,
}

impl Cam {
    /// Looks at `c` from azimuth (0 = from +z, 90 = from +x) and elevation, in degrees.
    pub fn look(c: Vec3, az: f32, el: f32, s: f32, k: f32, mid: Vec2) -> Cam {
        let (a, e) = (az.to_radians(), el.to_radians());
        let back = Vec3::new(a.sin() * e.cos(), e.sin(), a.cos() * e.cos());
        let right = Vec3::new(a.cos(), 0.0, -a.sin());
        let up = back.cross(right);
        Cam { r: Mat3::from_cols(right, -up, -back).transpose(), g: Vec3::ONE, c, shift: Vec2::ZERO, s, k, mid }
    }
    pub fn view(&self, p: Vec3) -> Vec3 {
        self.r * ((p - self.c) * self.g)
    }
    pub fn w(&self, z: f32) -> f32 {
        (1.0 + self.k * z).max(1e-3)
    }
    pub fn project(&self, p: Vec3) -> (Vec2, f32) {
        let v = self.view(p);
        (self.mid + (Vec2::new(v.x, v.y) + self.shift) * (self.s / self.w(v.z)), v.z)
    }
    /// The 3D point under a picture position at a depth.
    pub fn point(&self, q: Vec2, depth: f32) -> Vec3 {
        let v = (q - self.mid) * (self.w(depth) / self.s) - self.shift;
        self.r.transpose() * Vec3::new(v.x, v.y, depth) / self.g + self.c
    }
    /// Pixels per meter at a point.
    pub fn scale_at(&self, p: Vec3) -> f32 {
        self.s / self.w(self.view(p).z)
    }
    /// How the picture position moves when the point moves by d (pixels).
    pub fn motion(&self, p: Vec3, d: Vec3) -> Vec2 {
        let v = self.view(p);
        let w = self.w(v.z);
        let q = (Vec2::new(v.x, v.y) + self.shift) * (self.s / w);
        let e = self.r * (d * self.g);
        Vec2::new(e.x, e.y) * (self.s / w) - q * (self.k * e.z / w)
    }
    pub fn scaled(&self, f: f32) -> Cam {
        Cam { s: self.s * f, mid: self.mid * f, ..*self }
    }
    pub fn back(&self) -> Vec3 {
        -self.r.row(2)
    }
    /// Direction from a point toward the viewer.
    pub fn to_eye(&self, p: Vec3) -> Vec3 {
        if self.k <= 0.0 {
            return (self.back() / self.g).normalize();
        }
        let v = self.view(p);
        let eye = Vec3::new(-self.shift.x, -self.shift.y, -1.0 / self.k);
        ((self.r.transpose() * (eye - v)) / self.g).normalize_or_zero()
    }
    pub fn angles(&self) -> (f32, f32, f32) {
        let b = self.back();
        let el = b.y.clamp(-1.0, 1.0).asin().to_degrees();
        let up = -self.r.row(1);
        let right = self.r.row(0);
        let az = if b.y.abs() > 0.999 { 0.0 } else { b.x.atan2(b.z).to_degrees() };
        let flat = if b.y.abs() > 0.999 { Vec3::X } else { Vec3::new(b.z, 0.0, -b.x).normalize() };
        let roll = flat.dot(up).atan2(flat.dot(right)).to_degrees();
        (az, el, roll)
    }
    /// Lens opening over the picture height, degrees; 0 for a drawing.
    pub fn fov(&self, h: f32) -> f32 {
        if self.k <= 0.0 { 0.0 } else { 2.0 * (h * 0.5 * self.k / self.s).atan().to_degrees() }
    }
}

pub struct Buf {
    pub w: usize,
    pub h: usize,
    pub depth: Vec<f32>,
    pub tri: Vec<u32>,
}

const FAR: f32 = f32::INFINITY;

/// Depth and triangle number per pixel.
pub fn draw(m: &Model, cam: &Cam, w: usize, h: usize) -> Buf {
    draw_soup(&m.pos, &m.tris, cam, w, h)
}

pub fn draw_soup(pos: &[Vec3], tris: &[[u32; 3]], cam: &Cam, w: usize, h: usize) -> Buf {
    let pt: Vec<Vec3> = if pos.len() > 4000 {
        pos.par_iter().with_min_len(2000).map(|p| px(cam, *p)).collect()
    } else {
        pos.iter().map(|p| px(cam, *p)).collect()
    };
    let bands = if w * h < 40000 { 1 } else { 32.min(h) };
    let bh = h.div_ceil(bands);
    let mut bins: Vec<Vec<u32>> = vec![Vec::new(); bands];
    for (i, t) in tris.iter().enumerate() {
        let [a, b, c] = t.map(|v| pt[v as usize]);
        if !(a.z.is_finite() && b.z.is_finite() && c.z.is_finite()) {
            continue;
        }
        let (y0, y1) = (a.y.min(b.y).min(c.y), a.y.max(b.y).max(c.y));
        let (x0, x1) = (a.x.min(b.x).min(c.x), a.x.max(b.x).max(c.x));
        if y1 < 0.0 || x1 < 0.0 || y0 >= h as f32 || x0 >= w as f32 {
            continue;
        }
        for bin in &mut bins[y0.max(0.0) as usize / bh..=(y1 as usize).min(h - 1) / bh] {
            bin.push(i as u32);
        }
    }
    let mut depth = vec![FAR; w * h];
    let mut tri = vec![NONE; w * h];
    let persp = cam.k > 0.0;
    let work = |(bi, (d, t)): (usize, (&mut [f32], &mut [u32]))| {
        let top = bi * bh;
        let rows = d.len() / w;
        for i in &bins[bi] {
            let [a, b, c] = tris[*i as usize].map(|v| pt[v as usize]);
            let area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
            if area.abs() < 1e-9 {
                continue;
            }
            let inv = 1.0 / area;
            let x0 = (a.x.min(b.x).min(c.x) - 0.5).ceil().max(0.0) as usize;
            let x1 = (a.x.max(b.x).max(c.x) - 0.5).floor().min(w as f32 - 1.0);
            let y0 = ((a.y.min(b.y).min(c.y) - 0.5).ceil().max(0.0) as usize).max(top);
            let y1 = (a.y.max(b.y).max(c.y) - 0.5).floor().min((top + rows) as f32 - 1.0);
            if x1 < 0.0 || y1 < 0.0 {
                continue;
            }
            // Depth is linear on screen as z (drawing) or 1/w (photo).
            for y in y0..=y1 as usize {
                let py = y as f32 + 0.5;
                for x in x0..=x1 as usize {
                    let p = Vec2::new(x as f32 + 0.5, py);
                    let wb = ((p.x - a.x) * (c.y - a.y) - (c.x - a.x) * (p.y - a.y)) * inv;
                    let wc = ((b.x - a.x) * (p.y - a.y) - (p.x - a.x) * (b.y - a.y)) * inv;
                    let wa = 1.0 - wb - wc;
                    if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                        continue;
                    }
                    let v = wa * a.z + wb * b.z + wc * c.z;
                    let z = if persp { (1.0 / v - 1.0) / cam.k } else { v };
                    let o = (y - top) * w + x;
                    if z < d[o] {
                        d[o] = z;
                        t[o] = *i;
                    }
                }
            }
        }
    };
    if bands == 1 {
        work((0, (&mut depth[..], &mut tri[..])));
    } else {
        depth.par_chunks_mut(bh * w).zip(tri.par_chunks_mut(bh * w)).enumerate().for_each(work);
    }
    Buf { w, h, depth, tri }
}

fn px(cam: &Cam, p: Vec3) -> Vec3 {
    let v = cam.view(p);
    let w = 1.0 + cam.k * v.z;
    if w < 0.02 {
        return Vec3::NAN;
    }
    let q = cam.mid + (Vec2::new(v.x, v.y) + cam.shift) * (cam.s / w);
    Vec3::new(q.x, q.y, if cam.k > 0.0 { 1.0 / w } else { v.z })
}

#[derive(Clone, Copy)]
pub struct Samp {
    pub p: Vec3,
    pub q: Vec2,
    /// Across the edge in the picture. On the outline it points off the model.
    pub n: Vec2,
    pub piece: u32,
    pub group: u32,
    pub outline: bool,
    /// The surface turns away here, and `n` points off it.
    pub turn: bool,
}

/// Points along every visible sharp edge and every visible turning edge.
pub fn edges(m: &Model, cam: &Cam, b: &Buf, step: f32, inner: bool) -> Vec<Samp> {
    let bias = m.size * 2e-3;
    let front = |t: u32| {
        let i = m.tris[t as usize][0];
        m.tri_n[t as usize].dot(cam.to_eye(m.pos[i as usize]))
    };
    let at = |x: f32, y: f32| -> (f32, u32) {
        if x < 0.0 || y < 0.0 || x >= b.w as f32 || y >= b.h as f32 {
            return (FAR, NONE);
        }
        let o = y as usize * b.w + x as usize;
        (b.depth[o], b.tri[o])
    };
    m.edges
        .par_iter()
        .with_min_len(512)
        .flat_map_iter(|e| {
            let mut out: Vec<Samp> = Vec::new();
            let f0 = front(e.t0);
            let f1 = if e.t1 == NONE { -f0 } else { front(e.t1) };
            let turn = f0 * f1 <= 0.0;
            if !turn && (!e.crease || !inner) || (f0 < 0.0 && f1 < 0.0) {
                return out.into_iter();
            }
            let ((qa, za), (qb, zb)) = (cam.project(e.a), cam.project(e.b));
            let d = qb - qa;
            let len = d.length();
            if !len.is_finite() || len > 1e5 || cam.w(za) < 0.02 || cam.w(zb) < 0.02 {
                return out.into_iter();
            }
            // Short edges get a sample now and then, so that the count follows the length.
            let n = (len / step) as usize;
            let frac = len / step - n as f32;
            let h = (e.a.x.to_bits() ^ e.b.y.to_bits().rotate_left(9) ^ e.b.z.to_bits().rotate_left(17) ^ e.a.z.to_bits().rotate_left(5)).wrapping_mul(0x9E37_79B1);
            let n = n + usize::from((h >> 8) as f32 / (1u32 << 24) as f32 <= frac);
            if len < 1e-3 {
                return out.into_iter();
            }
            let across = Vec2::new(-d.y, d.x) / len;
            for i in 0..n {
                let t = (i as f32 + 0.5) / n as f32;
                let p = e.a.lerp(e.b, t);
                let (q, z) = cam.project(p);
                let (mut near, mut open, mut own) = (0, 0, false);
                for (dx, dy) in [(0., 0.), (1., 0.), (-1., 0.), (0., 1.), (0., -1.), (1., 1.), (-1., -1.), (1., -1.), (-1., 1.)] {
                    let (depth, tri) = at(q.x + dx, q.y + dy);
                    if tri == NONE {
                        open += 1;
                    } else if depth >= z - bias {
                        near += 1;
                    }
                    own |= tri != NONE && [e.t0, e.t1].iter().any(|t| *t != NONE && m.tri_piece[*t as usize] == m.tri_piece[tri as usize]);
                }
                // Empty picture beside it proves nothing when all the rest is another thing in front.
                if near + open < 3 || (near == 0 && open < 9 && !own) || q.x < 0.0 || q.y < 0.0 || q.x >= b.w as f32 || q.y >= b.h as f32 {
                    continue;
                }
                let (mut nn, mut outline) = (across, false);
                if turn && e.t1 != NONE {
                    let v = m.tris[if f0 > 0.0 { e.t0 } else { e.t1 } as usize].map(|i| m.pos[i as usize]);
                    if across.dot(cam.project((v[0] + v[1] + v[2]) / 3.0).0 - q) > 0.0 {
                        nn = -across;
                    }
                }
                for s in [1.0, -1.0] {
                    let o = q + across * (1.8 * s);
                    let i = q - across * (1.8 * s);
                    if at(o.x, o.y).1 == NONE && at(i.x, i.y).1 != NONE {
                        nn = across * s;
                        outline = true;
                    }
                }
                if !inner && !outline {
                    continue;
                }
                out.push(Samp { p, q, n: nn, piece: m.tri_piece[if f0 > 0.0 || e.t1 == NONE { e.t0 } else { e.t1 } as usize], group: e.group, outline, turn: turn && e.t1 != NONE });
            }
            out.into_iter()
        })
        .collect()
}

pub struct Look<'a> {
    pub cam: Cam,
    pub w: usize,
    pub h: usize,
    /// Pieces to draw in a warning color.
    pub mark: &'a (dyn Fn(u32) -> bool + Sync),
}

/// The one place where a lit picture of the model is made. Swap this body for
/// the fast viewer when it can take any camera.
pub fn picture(m: &Model, l: &Look) -> crate::image::Img {
    let k = 2;
    let cam = l.cam.scaled(k as f32);
    let b = draw(m, &cam, l.w * k, l.h * k);
    let mut big = crate::image::Img::new(l.w * k, l.h * k, [236, 238, 240, 255]);
    let light = (cam.r.transpose() * Vec3::new(-0.45, -0.75, -0.6)).normalize();
    big.px.par_iter_mut().enumerate().for_each(|(o, px)| {
        let t = b.tri[o];
        if t == NONE {
            return;
        }
        let at = Vec2::new((o % b.w) as f32 + 0.5, (o / b.w) as f32 + 0.5);
        let (n, uv, mat) = surface(m, &cam, t, at, b.depth[o]);
        let eye = cam.back();
        let n = if n.dot(eye) < 0.0 { -n } else { n };
        let c = albedo(m, mat, uv);
        let d = n.dot(light).max(0.0);
        let half = (light + eye).normalize();
        let sky = 0.32 + 0.18 * n.y;
        let g = n.dot(half).max(0.0).powi(40) * 0.12;
        let mut c = c * (sky + 0.75 * d) + Vec3::splat(g);
        if (l.mark)(m.tri_piece[t as usize]) {
            c = c * 0.45 + Vec3::new(0.55, 0.06, 0.03);
        }
        *px = [c.x, c.y, c.z, 1.0].map(|v| (crate::scene::to_srgb(v) * 255.0) as u8);
    });
    let out = big.shrink(l.w.max(l.h)).0;
    out
}

/// Interpolated normal, texture position and material under a pixel.
pub fn surface(m: &Model, cam: &Cam, t: u32, q: Vec2, depth: f32) -> (Vec3, Vec2, u32) {


    let p = cam.point(q, depth);
    let i = m.tris[t as usize].map(|v| v as usize);
    let b = bary(p, i.map(|v| m.pos[v]));
    let n = (m.nrm[i[0]] * b.x + m.nrm[i[1]] * b.y + m.nrm[i[2]] * b.z).normalize_or(m.tri_n[t as usize]);
    let uv = m.uv[i[0]] * b.x + m.uv[i[1]] * b.y + m.uv[i[2]] * b.z;
    (n, uv, m.pieces[m.tri_piece[t as usize] as usize].mat)
}

pub fn bary(p: Vec3, [a, b, c]: [Vec3; 3]) -> Vec3 {
    let (u, v, w) = (b - a, c - a, p - a);
    let (uu, uv, vv, wu, wv) = (u.dot(u), u.dot(v), v.dot(v), w.dot(u), w.dot(v));
    let d = uu * vv - uv * uv;
    if d.abs() < 1e-30 {
        return Vec3::new(1.0, 0.0, 0.0);
    }
    let s = ((vv * wu - uv * wv) / d).clamp(0.0, 1.0);
    let t = ((uu * wv - uv * wu) / d).clamp(0.0, 1.0);
    Vec3::new((1.0 - s - t).max(0.0), s, t)
}

/// Linear color.
pub fn albedo(m: &Model, mat: u32, uv: Vec2) -> Vec3 {
    let mt = &m.mats[mat as usize];
    let f = Vec3::new(mt.base[0], mt.base[1], mt.base[2]);
    match mt.tex {
        Some(t) if mt.linear => f * m.texs[t].linear_rgb(uv, mt.wrap),
        Some(t) => {
            let c = m.texs[t].at_wrapped(uv, mt.wrap);
            f * Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32).map(|v| crate::scene::to_linear(v / 255.0))
        }
        None => f,
    }
}
