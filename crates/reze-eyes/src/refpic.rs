//! The reference picture: which pixels are the object, where its edges are.
use crate::image::Img;
use glam::{Vec2, Vec3};
use rayon::prelude::*;
use std::f32::consts::PI;
use std::sync::Arc;

pub const BINS: usize = 6;

#[derive(Clone, Copy)]
pub struct Pt {
    pub q: Vec2,
    /// Across the edge.
    pub n: Vec2,
}

/// Nearest edge point of a similar direction, for every pixel.
pub struct Field {
    pub w: usize,
    pub h: usize,
    pub pts: Vec<Pt>,
    near: Vec<Vec<u32>>,
}

pub fn bin(n: Vec2) -> usize {
    ((n.y.atan2(n.x).rem_euclid(PI) / PI * BINS as f32) as usize).min(BINS - 1)
}

impl Field {
    pub fn new(pts: Vec<Pt>, w: usize, h: usize) -> Field {
        let near = (0..BINS)
            .into_par_iter()
            .map(|b| {
                let mut seed = vec![u32::MAX; w * h];
                for (i, p) in pts.iter().enumerate() {
                    let d = (bin(p.n) + BINS - b) % BINS;
                    if d <= 1 || d == BINS - 1 {
                        let (x, y) = (p.q.x as usize, p.q.y as usize);
                        if p.q.x >= 0.0 && p.q.y >= 0.0 && x < w && y < h {
                            seed[y * w + x] = i as u32;
                        }
                    }
                }
                spread(&seed, w, h)
            })
            .collect();
        Field { w, h, pts, near }
    }
    /// The nearest matching point and its distance.
    pub fn find(&self, q: Vec2, n: Vec2) -> Option<(Pt, f32)> {
        let c = Vec2::new(q.x.clamp(0.0, self.w as f32 - 1.0), q.y.clamp(0.0, self.h as f32 - 1.0));
        let i = self.near[bin(n)][c.y as usize * self.w + c.x as usize];
        self.pts.get(i as usize).map(|p| (*p, p.q.distance(q)))
    }
    pub fn scaled(&self, k: f32) -> Field {
        let (w, h) = (((self.w as f32 * k).ceil() as usize).max(1), ((self.h as f32 * k).ceil() as usize).max(1));
        Field::new(self.pts.iter().map(|p| Pt { q: p.q * k, n: p.n }).collect(), w, h)
    }
}

/// Exact nearest seed per pixel (lower envelope of parabolas, columns then rows).
pub fn spread(seed: &[u32], w: usize, h: usize) -> Vec<u32> {
    let mut row_of = vec![u32::MAX; w * h];
    for x in 0..w {
        let mut last: Option<usize> = None;
        for y in 0..h {
            if seed[y * w + x] != u32::MAX {
                last = Some(y);
            }
            if let Some(l) = last {
                row_of[y * w + x] = l as u32;
            }
        }
        last = None;
        for y in (0..h).rev() {
            if seed[y * w + x] != u32::MAX {
                last = Some(y);
            }
            if let Some(l) = last {
                let c = row_of[y * w + x];
                if c == u32::MAX || l - y < y.abs_diff(c as usize) {
                    row_of[y * w + x] = l as u32;
                }
            }
        }
    }
    let mut out = vec![u32::MAX; w * h];
    let (mut v, mut z) = (vec![0usize; w], vec![0f32; w + 1]);
    for y in 0..h {
        let f = |x: usize| {
            let r = row_of[y * w + x];
            if r == u32::MAX { None } else { Some((r as f32 - y as f32).powi(2)) }
        };
        let mut k = 0usize;
        for q in 0..w {
            let Some(fq) = f(q) else { continue };
            loop {
                if k == 0 {
                    v[0] = q;
                    z[0] = f32::NEG_INFINITY;
                    k = 1;
                    break;
                }
                let p = v[k - 1];
                let s = ((fq + (q * q) as f32) - (f(p).unwrap() + (p * p) as f32)) / (2.0 * (q - p) as f32);
                if s <= z[k - 1] {
                    k -= 1;
                    continue;
                }
                v[k] = q;
                z[k] = s;
                k += 1;
                break;
            }
        }
        if k == 0 {
            continue;
        }
        let mut j = 0;
        for x in 0..w {
            while j + 1 < k && z[j + 1] < x as f32 {
                j += 1;
            }
            out[y * w + x] = seed[row_of[y * w + v[j]] as usize * w + v[j]];
        }
    }
    out
}

/// Distance in pixels to the nearest true pixel.
pub fn distance(on: &[bool], w: usize, h: usize) -> Vec<f32> {
    let seed: Vec<u32> = on.iter().enumerate().map(|(i, b)| if *b { i as u32 } else { u32::MAX }).collect();
    let n = spread(&seed, w, h);
    n.iter()
        .enumerate()
        .map(|(i, s)| {
            if *s == u32::MAX {
                1e6
            } else {
                let (s, i) = (*s as usize, i);
                (((s % w) as f32 - (i % w) as f32).powi(2) + ((s / w) as f32 - (i / w) as f32).powi(2)).sqrt()
            }
        })
        .collect()
}

pub struct Reference {
    pub img: Img,
    /// Working pixels per picture pixel.
    pub k: f32,
    pub mask: Option<Vec<bool>>,
    pub outline: Arc<Field>,
    pub all: Arc<Field>,
    /// Edge strength of `all`, same order.
    pub strength: Vec<f32>,
    pub lab: Vec<Vec3>,
    pub line_art: bool,
    /// The outline was picked out of a plain background, so soft shadows may be in it.
    pub guessed: bool,
    /// A real place is behind the object: this came out of a camera, so near things look bigger.
    pub place: bool,
    pub lo: Vec2,
    pub hi: Vec2,
    pub notes: Vec<String>,
}

pub fn lab(p: [u8; 4]) -> Vec3 {
    let l = |v: u8| crate::scene::to_linear(v as f32 / 255.0);
    lab_lin(Vec3::new(l(p[0]), l(p[1]), l(p[2])))
}

pub fn lab_lin(c: Vec3) -> Vec3 {
    let f = |t: f32| if t > 0.008856 { t.cbrt() } else { 7.787 * t + 16.0 / 116.0 };
    let x = f((0.4124 * c.x + 0.3576 * c.y + 0.1805 * c.z) / 0.9505);
    let y = f(0.2126 * c.x + 0.7152 * c.y + 0.0722 * c.z);
    let z = f((0.0193 * c.x + 0.1192 * c.y + 0.9505 * c.z) / 1.089);
    Vec3::new(116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z))
}

fn blur(src: &[Vec3], w: usize, h: usize, sigma: f32) -> Vec<Vec3> {
    let r = (sigma * 2.5).ceil() as i32;
    let k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f32 = k.iter().sum();
    let mut a = vec![Vec3::ZERO; w * h];
    a.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            *o = k.iter().enumerate().map(|(i, g)| src[y * w + (x as i32 + i as i32 - r).clamp(0, w as i32 - 1) as usize] * *g).sum::<Vec3>() / sum;
        }
    });
    let mut b = vec![Vec3::ZERO; w * h];
    b.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            *o = k.iter().enumerate().map(|(i, g)| a[(y as i32 + i as i32 - r).clamp(0, h as i32 - 1) as usize * w + x] * *g).sum::<Vec3>() / sum;
        }
    });
    b
}

/// Areas of connected true pixels, and their label per pixel.
pub fn label(on: &[bool], w: usize, h: usize) -> (Vec<u32>, Vec<usize>) {
    let mut lab = vec![u32::MAX; w * h];
    let mut sizes = Vec::new();
    let mut st = Vec::new();
    for s in 0..w * h {
        if !on[s] || lab[s] != u32::MAX {
            continue;
        }
        let id = sizes.len() as u32;
        let mut n = 0;
        lab[s] = id;
        st.push(s);
        while let Some(i) = st.pop() {
            n += 1;
            let (x, y) = (i % w, i / w);
            for (ok, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w)), (y + 1 < h, i + w)] {
                if ok && on[j] && lab[j] == u32::MAX {
                    lab[j] = id;
                    st.push(j);
                }
            }
        }
        sizes.push(n);
    }
    (lab, sizes)
}

const BUSY: &str = "the background is not plain, so the object cannot be separated from it. Give --mask MASK.png (white = object, same picture size), a picture with a transparent background, or at least 6 --pairs";

/// Background grown in from the picture border: soft changes and soft shadows are followed, edges stop it.
fn plain_background(sm: &[Vec3], w: usize, h: usize) -> Result<Vec<bool>, String> {
    // What the background would be here, read off the borders of this row and column.
    let bg = |x: usize, y: usize| {
        let (t, u) = (x as f32 / (w - 1) as f32, y as f32 / (h - 1) as f32);
        (sm[y * w].lerp(sm[y * w + w - 1], t), sm[x].lerp(sm[(h - 1) * w + x], u))
    };
    let off = |i: usize| {
        let (a, b) = bg(i % w, i / w);
        let c = sm[i];
        let d = |b: Vec3| {
            // A shadow keeps the tint and only gets darker.
            let tint = Vec2::new(c.y - b.y, c.z - b.z).length();
            let dark = b.x - c.x;
            if dark > 0.0 && dark < 24.0 { tint * 1.5 + dark * 0.25 } else { tint * 1.5 + dark.abs() }
        };
        d(a).min(d(b))
    };
    let mut on = vec![false; w * h];
    let mut st = Vec::new();
    let rim: Vec<usize> = (0..w).chain((h - 1) * w..h * w).chain((0..h).map(|y| y * w)).chain((0..h).map(|y| y * w + w - 1)).collect();
    // The border itself has to be calm.
    let mut calm = 0;
    for (a, b) in rim.iter().zip(rim.iter().skip(6)) {
        if sm[*a].distance(sm[*b]) < 7.0 {
            calm += 1;
        }
    }
    if (calm as f32) < rim.len() as f32 * 0.86 {
        return Err(BUSY.into());
    }
    // Where the background may spread, and how far each place is from an edge.
    let open: Vec<bool> = (0..w * h)
        .into_par_iter()
        .map(|j| {
            let (jx, jy) = (j % w, j / w);
            let g = |a: usize, b: usize| sm[a].distance(sm[b]);
            let step = g(jy * w + jx.saturating_sub(1), jy * w + (jx + 1).min(w - 1)).max(g(jy.saturating_sub(1) * w + jx, (jy + 1).min(h - 1) * w + jx));
            let o = off(j);
            o < 2.5 || (step < 2.0 && o < 16.0)
        })
        .collect();
    let shut: Vec<bool> = open.iter().map(|b| !b).collect();
    let room = distance(&shut, w, h);
    // Spread with a brush a few pixels wide, so that a small gap in an edge does not let it in.
    let brush = 3.5;
    for i in rim {
        if room[i] > brush && !on[i] {
            on[i] = true;
            st.push(i);
        }
    }
    let grow = |on: &mut Vec<bool>, st: &mut Vec<usize>, need: f32, most: usize| {
        let mut ring = 0;
        while !st.is_empty() && ring < most {
            ring += 1;
            for i in std::mem::take(st) {
                let (x, y) = (i % w, i / w);
                for (ok, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w)), (y + 1 < h, i + w)] {
                    if ok && !on[j] && room[j] > need {
                        on[j] = true;
                        st.push(j);
                    }
                }
            }
        }
    };
    grow(&mut on, &mut st, brush, usize::MAX);
    st = (0..w * h).filter(|i| on[*i]).collect();
    grow(&mut on, &mut st, 0.0, brush as usize + 2);
    // Background seen through an opening.
    let through: Vec<bool> = (0..w * h).map(|i| !on[i] && off(i) < 2.0).collect();
    let (l, s) = label(&through, w, h);
    // Thin strokes with paper between them are a line drawing: the paper inside is the object.
    let ink: Vec<bool> = (0..w * h).map(|i| on[i] || through[i]).collect();
    let deep = distance(&ink, w, h);
    let mut thick: Vec<f32> = deep.iter().copied().filter(|d| *d > 0.0).collect();
    thick.sort_by(f32::total_cmp);
    let drawn = through.iter().filter(|t| **t).count() > thick.len() && thick.get(thick.len() * 9 / 10).is_some_and(|t| *t < 0.006 * w as f32 + 1.0);
    for i in 0..w * h {
        if !drawn && l[i] != u32::MAX && s[l[i] as usize] > w * h / 2500 {
            on[i] = true;
        }
    }
    Ok(on.iter().map(|b| !b).collect())
}

pub fn read(full: &Img, mask: Option<&Img>, max: usize, need_mask: bool) -> Result<Reference, String> {
    let (img, k) = full.shrink(max);
    let (w, h) = (img.w, img.h);
    if w < 32 || h < 32 {
        return Err(format!("the reference picture is too small ({}x{}); 400 pixels or more is good", full.w, full.h));
    }
    let mut notes = Vec::new();
    let alpha = img.px.iter().filter(|p| p[3] < 128).count();
    let has_alpha = alpha > w * h / 100 && alpha < w * h * 99 / 100;
    let guessed = mask.is_none() && !has_alpha;
    let raw: Vec<Vec3> = img
        .px
        .par_iter()
        .map(|p| {
            let a = p[3] as f32 / 255.0;
            lab([0, 1, 2].map(|c| (p[c] as f32 * a + 255.0 * (1.0 - a)) as u8).into_iter().chain([255]).collect::<Vec<_>>().try_into().unwrap())
        })
        .collect();
    let sm = blur(&raw, w, h, 1.0);
    let mut place = false;
    let mut on = if let Some(m) = mask {
        place = !has_alpha && plain_background(&sm, w, h).is_err();
        if m.w.abs_diff(full.w) > 2 || m.h.abs_diff(full.h) > 2 {
            return Err(format!("the mask is {}x{} but the picture is {}x{}; they must match", m.w, m.h, full.w, full.h));
        }
        let (m, _) = m.shrink(max);
        let by_alpha = m.px.iter().any(|p| p[3] < 128);
        Ok(m.px.iter().map(|p| if by_alpha { p[3] >= 128 } else { p[1] >= 128 }).collect::<Vec<_>>())
    } else if has_alpha {
        Ok(img.px.iter().map(|p| p[3] >= 128).collect())
    } else {
        plain_background(&sm, w, h)
    };
    if let (Ok(m), None) = (&on, mask) {
        let n = m.iter().filter(|b| **b).count();
        if n < w * h / 300 {
            on = Err("no object was found on the background; it may have the same color as the background. Give --mask".into());
        } else if n > w * h * 93 / 100 {
            on = Err(BUSY.into());
        }
    }
    place |= mask.is_none() && on.is_err();
    let mut mask = match on {
        Ok(m) => Some(m),
        Err(e) if need_mask => return Err(e),
        Err(_) => {
            notes.push("no clean outline (busy background): only edges and the given pairs are used".into());
            None
        }
    };
    // Line drawing: the inside is mostly paper with thin dark strokes.
    let paper = {
        let mut b: Vec<f32> = (0..w).map(|x| sm[x].x).chain((0..h).map(|y| sm[y * w].x)).collect();
        b.sort_by(f32::total_cmp);
        b[b.len() / 2]
    };
    let mut line_art = false;
    let mut stroke = 0.0;
    if let Some(m) = &mask {
        let n = m.iter().filter(|b| **b).count().max(1);
        let ink: Vec<bool> = raw.iter().map(|c| (c.x - paper).abs() > 25.0).collect();
        let blank = (0..w * h).filter(|i| m[*i] && (raw[*i].x - paper).abs() < 8.0 && Vec2::new(raw[*i].y, raw[*i].z).length() < 8.0).count();
        if paper > 80.0 && blank * 100 > n * 55 {
            let no: Vec<bool> = ink.iter().map(|b| !b).collect();
            let d = distance(&no, w, h);
            let mut t: Vec<f32> = (0..w * h).filter(|i| ink[*i]).map(|i| d[i]).collect();
            t.sort_by(f32::total_cmp);
            stroke = t.get(t.len() * 9 / 10).map_or(1.0, |v| v * 2.0 - 0.5);
            line_art = stroke < 0.02 * w as f32;
        }
    }
    if let Some(m) = &mut mask {
        if line_art {
            // Dimension lines and labels are thinner than the object.
            let r = stroke.max(1.0) * 0.8 + 1.0;
            let not: Vec<bool> = m.iter().map(|b| !b).collect();
            let d = distance(&not, w, h);
            let core: Vec<bool> = d.iter().map(|v| *v > r).collect();
            let back = distance(&core, w, h);
            for (i, b) in m.iter_mut().enumerate() {
                *b = *b && back[i] <= r;
            }
        }
        let (l, s) = label(m, w, h);
        let big = s.iter().copied().max().unwrap_or(0);
        for i in 0..w * h {
            if m[i] && s[l[i] as usize] * 60 < big {
                m[i] = false;
            }
        }
        // Fill specks.
        let not: Vec<bool> = m.iter().map(|b| !b).collect();
        let (l, s) = label(&not, w, h);
        for i in 0..w * h {
            if not[i] && s[l[i] as usize] < w * h / 4000 {
                m[i] = true;
            }
        }
    }
    // Even paint right to the last bit is a drawing, whatever paper it is on; a camera adds grain and shade.
    let painted_flat = mask.as_ref().is_some_and(|m| {
        let pairs = (0..w * h - 1).filter(|i| (i + 1) % w > 0 && m[*i] && m[i + 1]);
        let (n, even) = pairs.fold((0, 0), |(n, e), i| (n + 1, e + usize::from(img.px[i] == img.px[i + 1])));
        even * 10 > n * 9
    });
    let (mut pts, mut strength) = find_edges(&sm, w, h, line_art, stroke);
    if let (Some(m), false) = (&mask, guessed) {
        // The outline is certain, so whatever lies outside it is clutter.
        let away = distance(m, w, h);
        let keep: Vec<bool> = pts.iter().map(|p| away[(p.q.y as usize).min(h - 1) * w + (p.q.x as usize).min(w - 1)] < 2.5).collect();
        let mut k = keep.iter();
        pts.retain(|_| *k.next().unwrap());
        let mut k = keep.iter();
        strength.retain(|_| *k.next().unwrap());
    }
    let all = Arc::new(Field::new(pts, w, h));
    let (mut lo, mut hi) = (Vec2::ZERO, Vec2::new(w as f32, h as f32));
    let mut rim = Vec::new();
    if let Some(m) = &mask {
        lo = Vec2::INFINITY;
        hi = Vec2::NEG_INFINITY;
        let soft = blur(&m.iter().map(|b| Vec3::splat(f32::from(*b))).collect::<Vec<_>>(), w, h, 1.5);
        let reach = 3.5 + stroke;
        let mut cut = 0;
        for y in 0..h {
            for x in 0..w {
                if !m[y * w + x] {
                    continue;
                }
                let v = Vec2::new(x as f32, y as f32);
                lo = lo.min(v);
                hi = hi.max(v + 1.0);
                if x == 0 || y == 0 || x + 1 == w || y + 1 == h {
                    cut += 1;
                    continue;
                }
                let on = |dx: i32, dy: i32| m[(y as i32 + dy) as usize * w + (x as i32 + dx) as usize];
                if on(1, 0) && on(-1, 0) && on(0, 1) && on(0, -1) {
                    continue;
                }
                let g = |a: usize, b: usize| soft[b].x - soft[a].x;
                let n = -Vec2::new(g(y * w + x - 1, y * w + x + 1), g((y - 1) * w + x, (y + 1) * w + x)).normalize_or(Vec2::X);
                let q = v + 0.5 + n * 0.5;
                // The flood stops a little early: sit on the true edge.
                match all.find(q, n) {
                    Some((p, d)) if d < reach => rim.push(Pt { q: p.q, n }),
                    _ => rim.push(Pt { q, n }),
                }
            }
        }
        if cut > (w + h) / 50 {
            notes.push("the object is cut off by the picture border; the cut side is ignored".into());
        }
        let _ = mask.as_ref();
    }
    Ok(Reference {
        outline: Arc::new(Field::new(rim, w, h)),
        all,
        strength,
        lab: raw,
        img,
        k,
        mask,
        line_art,
        guessed,
        place: place && !line_art && !painted_flat,
        lo,
        hi,
        notes,
    })
}

fn find_edges(sm: &[Vec3], w: usize, h: usize, line_art: bool, stroke: f32) -> (Vec<Pt>, Vec<f32>) {
    // Per pixel: strength and direction across the edge.
    let sm2;
    let src = if line_art {
        sm2 = blur(sm, w, h, (stroke * 0.4).max(0.6));
        &sm2[..]
    } else {
        sm
    };
    let g: Vec<(f32, Vec2)> = (0..w * h)
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i % w, i / w);
            if x < 2 || y < 2 || x + 2 >= w || y + 2 >= h {
                return (0.0, Vec2::X);
            }
            let s = |dx: i32, dy: i32| src[(y as i32 + dy) as usize * w + (x as i32 + dx) as usize];
            if line_art {
                let c = s(0, 0).x;
                let xx = s(1, 0).x + s(-1, 0).x - 2.0 * c;
                let yy = s(0, 1).x + s(0, -1).x - 2.0 * c;
                let xy = (s(1, 1).x + s(-1, -1).x - s(1, -1).x - s(-1, 1).x) * 0.25;
                let t = 0.5 * (2.0 * xy).atan2(xx - yy);
                let n = Vec2::new(t.cos(), t.sin());
                let v = n.x * n.x * xx + 2.0 * n.x * n.y * xy + n.y * n.y * yy;
                return (v.max(0.0), n);
            }
            let gx = (s(1, -1) + s(1, 0) * 2.0 + s(1, 1) - s(-1, -1) - s(-1, 0) * 2.0 - s(-1, 1)) / 8.0;
            let gy = (s(-1, 1) + s(0, 1) * 2.0 + s(1, 1) - s(-1, -1) - s(0, -1) * 2.0 - s(1, -1)) / 8.0;
            let (xx, yy, xy) = (gx.dot(gx), gy.dot(gy), gx.dot(gy));
            let t = 0.5 * (2.0 * xy).atan2(xx - yy);
            let n = Vec2::new(t.cos(), t.sin());
            ((n.x * n.x * xx + 2.0 * n.x * n.y * xy + n.y * n.y * yy).max(0.0).sqrt(), n)
        })
        .collect();
    let (hi, lo) = if line_art { (3.0, 1.2) } else { (2.2, 0.9) };
    let val = |q: Vec2| {
        let (x, y) = (q.x.clamp(0.0, w as f32 - 1.001), q.y.clamp(0.0, h as f32 - 1.001));
        let (i, j) = (x as usize, y as usize);
        let (u, v) = (x - i as f32, y - j as f32);
        let o = j * w + i;
        (g[o].0 * (1.0 - u) + g[o + 1].0 * u) * (1.0 - v) + (g[o + w].0 * (1.0 - u) + g[o + w + 1].0 * u) * v
    };
    let peak: Vec<Option<(Vec2, f32)>> = (0..w * h)
        .into_par_iter()
        .map(|i| {
            let (s, n) = g[i];
            if s < lo || (i % w) + 1 >= w || i / w + 1 >= h {
                return None;
            }
            let c = Vec2::new((i % w) as f32, (i / w) as f32);
            let (a, b) = (val(c - n), val(c + n));
            if s < a || s <= b {
                return None;
            }
            let d = a + b - 2.0 * s;
            let t = if d.abs() > 1e-6 { (0.5 * (a - b) / d).clamp(-0.6, 0.6) } else { 0.0 };
            Some((c + 0.5 + n * t, s))
        })
        .collect();
    // Weak edges stay when they touch strong ones.
    let mut keep = vec![false; w * h];
    let mut st: Vec<usize> = (0..w * h).filter(|i| peak[*i].is_some_and(|p| p.1 >= hi)).collect();
    for i in &st {
        keep[*i] = true;
    }
    while let Some(i) = st.pop() {
        for dy in -1i32..=1 {
            for dx in -1i32..=1 {
                let (x, y) = ((i % w) as i32 + dx, (i / w) as i32 + dy);
                if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
                    continue;
                }
                let j = y as usize * w + x as usize;
                if !keep[j] && peak[j].is_some() {
                    keep[j] = true;
                    st.push(j);
                }
            }
        }
    }
    // Specks are texture and noise.
    let mut lab = vec![u32::MAX; w * h];
    let mut sizes = Vec::new();
    for s in 0..w * h {
        if !keep[s] || lab[s] != u32::MAX {
            continue;
        }
        lab[s] = sizes.len() as u32;
        let mut n = 0;
        let mut st = vec![s];
        while let Some(i) = st.pop() {
            n += 1;
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let (x, y) = ((i % w) as i32 + dx, (i / w) as i32 + dy);
                    if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
                        continue;
                    }
                    let j = y as usize * w + x as usize;
                    if keep[j] && lab[j] == u32::MAX {
                        lab[j] = lab[s];
                        st.push(j);
                    }
                }
            }
        }
        sizes.push(n);
    }
    let mut out = (Vec::new(), Vec::new());
    for i in 0..w * h {
        if keep[i] && sizes[lab[i] as usize] >= 6 {
            let (q, s) = peak[i].unwrap();
            out.0.push(Pt { q, n: g[i].1 });
            out.1.push(s);
        }
    }
    out
}
