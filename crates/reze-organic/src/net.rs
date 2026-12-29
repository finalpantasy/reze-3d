//! Edge work on many cores.
//!
//! Space is cut into large boxes. A core only touches triangles and points when every point
//! involved lies in its own box, so no two cores ever meet and the result does not depend on
//! timing. The boxes shift between rounds, so their borders get their turn too.

use glam::DVec3;
use rayon::prelude::*;

use crate::body::Skin;

pub const CAP: usize = 22;
pub const GONE: [u32; 3] = [u32::MAX; 3];

/// The triangles around a point.
#[derive(Clone, Copy)]
pub struct Fan {
    pub len: u8,
    t: [u32; CAP],
}
impl Fan {
    pub fn list(&self) -> &[u32] {
        &self.t[..self.len as usize]
    }
    fn add(&mut self, t: u32) {
        self.t[self.len as usize] = t;
        self.len += 1;
    }
    fn drop(&mut self, t: u32) {
        if let Some(i) = self.list().iter().position(|x| *x == t) {
            self.len -= 1;
            self.t[i] = self.t[self.len as usize];
        }
    }
}

pub fn fans(s: &Skin) -> Option<Vec<Fan>> {
    let mut fans = vec![Fan { len: 0, t: [0; CAP] }; s.p.len()];
    for (i, t) in s.tris.iter().enumerate() {
        for v in t {
            let f = &mut fans[*v as usize];
            if f.len as usize >= CAP {
                return None;
            }
            f.add(i as u32);
        }
    }
    Some(fans)
}

fn other(t: [u32; 3], a: u32, b: u32) -> u32 {
    t.into_iter().find(|v| *v != a && *v != b).unwrap_or(a)
}

/// One box at work. Safety of every access below: `home` never changes during a round, and an
/// element is only read or written once all points it involves are known to be in box `me`.
struct Hands {
    p: *mut DVec3,
    n: *mut DVec3,
    fixed: *const bool,
    tris: *mut [u32; 3],
    fans: *mut Fan,
    want: *mut f64,
    home: *const u32,
}
unsafe impl Sync for Hands {}

struct Desk<'a> {
    h: &'a Hands,
    me: u32,
    na: Vec<u32>,
    nb: Vec<u32>,
}

impl Desk<'_> {
    fn mine(&self, v: u32) -> bool {
        unsafe { *self.h.home.add(v as usize) == self.me }
    }
    fn p(&self, v: u32) -> DVec3 {
        unsafe { *self.h.p.add(v as usize) }
    }
    fn n(&self, v: u32) -> DVec3 {
        unsafe { *self.h.n.add(v as usize) }
    }
    fn fixed(&self, v: u32) -> bool {
        unsafe { *self.h.fixed.add(v as usize) }
    }
    fn want(&self, v: u32) -> f64 {
        unsafe { *self.h.want.add(v as usize) }
    }
    fn tri(&self, t: u32) -> [u32; 3] {
        unsafe { *self.h.tris.add(t as usize) }
    }
    fn set_tri(&self, t: u32, v: [u32; 3]) {
        unsafe { *self.h.tris.add(t as usize) = v }
    }
    fn fan(&self, v: u32) -> Fan {
        unsafe { *self.h.fans.add(v as usize) }
    }
    fn change(&self, v: u32, f: impl FnOnce(&mut Fan)) {
        unsafe { f(&mut *self.h.fans.add(v as usize)) }
    }
    fn cross(&self, t: [u32; 3]) -> DVec3 {
        let p = t.map(|i| self.p(i));
        (p[1] - p[0]).cross(p[2] - p[0])
    }
    fn neighbors(&self, v: u32, out: &mut Vec<u32>) {
        out.clear();
        for t in self.fan(v).list() {
            for u in self.tri(*t) {
                if u != v && !out.contains(&u) {
                    out.push(u);
                }
            }
        }
    }

    /// Merges a point into its nearest neighbor when the edge between them is too short.
    fn merge(&mut self, a: u32, part: f64) -> bool {
        if self.fan(a).len == 0 || self.fixed(a) {
            return false;
        }
        let mut na = std::mem::take(&mut self.na);
        let mut nb = std::mem::take(&mut self.nb);
        self.neighbors(a, &mut na);
        let done = na.iter().all(|v| self.mine(*v)) && self.merge_into(a, part, &na, &mut nb);
        (self.na, self.nb) = (na, nb);
        done
    }

    fn merge_into(&self, a: u32, part: f64, na: &[u32], nb: &mut Vec<u32>) -> bool {
        let p = self.p(a);
        let best = na
            .iter()
            .map(|b| ((self.p(*b) - p).length_squared(), *b))
            .min_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
        let Some((d, b)) = best else { return false };
        let goal = self.want(a).min(self.want(b));
        if d.sqrt() >= part * goal {
            return false;
        }
        self.neighbors(b, nb);
        if !nb.iter().all(|v| self.mine(*v))
            || na.len() + nb.len() > 13
            || na.iter().filter(|v| nb.contains(v)).count() != 2
        {
            return false;
        }
        let keep_b = self.fixed(b);
        let to = if keep_b { self.p(b) } else { (p + self.p(b)) * 0.5 };
        let far = 1.36 * goal;
        if na.iter().chain(nb.iter()).any(|v| *v != a && *v != b && (self.p(*v) - to).length_squared() > far * far) {
            return false;
        }
        let mean = (self.n(a) + self.n(b)).normalize_or(DVec3::Y);
        let lean = if keep_b { 0.1 } else { 0.6 };
        let bad = [(a, b), (b, a)].into_iter().any(|(v, w)| {
            self.fan(v).list().iter().any(|t| {
                let t = self.tri(*t);
                if t.contains(&w) {
                    return false;
                }
                let q = t.map(|i| if i == v { to } else { self.p(i) });
                let new = (q[1] - q[0]).cross(q[2] - q[0]);
                let old = self.cross(t);
                let l = new.length();
                l < 0.08 * goal * goal || new.dot(old) < 0.7 * l * old.length() || new.dot(mean) < lean * l
            })
        });
        if bad {
            return false;
        }
        for t in self.fan(a).list() {
            let tri = self.tri(*t);
            if tri.contains(&b) {
                let c = other(tri, a, b);
                self.change(b, |f| f.drop(*t));
                self.change(c, |f| f.drop(*t));
                self.set_tri(*t, GONE);
            } else {
                self.set_tri(*t, tri.map(|i| if i == a { b } else { i }));
                self.change(b, |f| f.add(*t));
            }
        }
        self.change(a, |f| f.len = 0);
        unsafe {
            *self.h.p.add(b as usize) = to;
            if !keep_b {
                *self.h.n.add(b as usize) = mean;
            }
            *self.h.want.add(b as usize) = goal;
        }
        true
    }

    /// Turns the edge between two triangles when that gives rounder ones.
    fn turn(&mut self, t0: u32) -> bool {
        for e in 0..3 {
            let t = self.tri(t0);
            if t == GONE || !t.iter().all(|v| self.mine(*v)) {
                return false;
            }
            let (a, b, c) = (t[e], t[(e + 1) % 3], t[(e + 2) % 3]);
            if a > b || (self.fixed(a) && self.fixed(b)) {
                continue;
            }
            let twin = self.fan(a).list().iter().copied().find(|x| *x != t0 && self.tri(*x).contains(&b));
            let Some(t1) = twin else { continue };
            let d = other(self.tri(t1), a, b);
            if !self.mine(d) {
                continue;
            }
            let len = |v: u32| self.fan(v).len as i32;
            if d == c || len(a) <= 4 || len(b) <= 4 || len(c) >= 10 || len(d) >= 10 {
                continue;
            }
            let corner = |at: u32| (self.p(a) - self.p(at)).angle_between(self.p(b) - self.p(at));
            let open = corner(c) + corner(d);
            let off = |v: u32, by: i32| (len(v) + by - 6).pow(2);
            let gain = off(a, 0) + off(b, 0) + off(c, 0) + off(d, 0)
                - off(a, -1) - off(b, -1) - off(c, 1) - off(d, 1);
            // wide open corners turn unless it costs neighbors; a better count may bend the rule
            let pi = std::f64::consts::PI;
            if !(open > pi + 0.02 && gain > -4 || gain >= 2 && open > pi - 0.5) {
                continue;
            }
            let mut near = std::mem::take(&mut self.na);
            self.neighbors(c, &mut near);
            let joined = near.contains(&d);
            self.na = near;
            if joined {
                continue;
            }
            let (new0, new1) = ([a, d, c], [d, b, c]);
            let old = self.cross(t).normalize_or_zero() + self.cross(self.tri(t1)).normalize_or_zero();
            let skin = (self.n(a) + self.n(b)).normalize_or_zero();
            let small = 0.05 * (self.p(a) - self.p(b)).length_squared();
            let fine = |t: [u32; 3]| {
                let n = self.cross(t);
                let l = n.length();
                l > small && n.dot(old) > 1.6 * l && n.dot(skin) > 0.5 * l
            };
            if !fine(new0) || !fine(new1) {
                continue;
            }
            self.set_tri(t0, new0);
            self.set_tri(t1, new1);
            self.change(a, |f| f.drop(t1));
            self.change(b, |f| f.drop(t0));
            self.change(c, |f| f.add(t1));
            self.change(d, |f| f.add(t0));
            return true;
        }
        false
    }
}

pub enum Job {
    /// Merge edges shorter than this share of the wanted length.
    Merge(f64),
    Turn,
}

/// One round of a job over the whole skin; `shift` picks one of two box layouts.
pub fn run(s: &mut Skin, fans: &mut [Fan], want: &mut [f64], size: f64, shift: bool, job: Job) -> usize {
    let mut lo = DVec3::MAX;
    let mut hi = DVec3::MIN;
    for p in &s.p {
        lo = lo.min(*p);
        hi = hi.max(*p);
    }
    let edge = (size * 26.0).max((hi - lo).max_element() / 300.0);
    let lo = lo - if shift { edge * 0.5 } else { 0.0 };
    let dims = ((hi - lo) / edge).floor().as_uvec3() + 1;
    let box_of = |p: DVec3| {
        let c = ((p - lo) / edge).as_uvec3().min(dims - 1);
        c.x + dims.x * (c.y + dims.y * c.z)
    };
    let home: Vec<u32> = s.p.par_iter().with_min_len(4096).map(|p| box_of(*p)).collect();
    // points or triangles sorted by box, in their own order inside each
    let mut work: Vec<(u32, u32)> = match job {
        Job::Merge(_) => (0..s.p.len() as u32).filter(|i| fans[*i as usize].len > 0).map(|i| (home[i as usize], i)).collect(),
        Job::Turn => {
            let live = s.tris.iter().enumerate().filter(|t| *t.1 != GONE);
            live.map(|(i, t)| (home[t[0] as usize], i as u32)).collect()
        }
    };
    work.par_sort_unstable();
    let hands = Hands {
        p: s.p.as_mut_ptr(),
        n: s.n.as_mut_ptr(),
        fixed: s.fixed.as_ptr(),
        tris: s.tris.as_mut_ptr(),
        fans: fans.as_mut_ptr(),
        want: want.as_mut_ptr(),
        home: home.as_ptr(),
    };
    let hands = &hands;
    work.par_chunk_by(|a, b| a.0 == b.0)
        .map(|list| {
            let mut desk = Desk { h: hands, me: list[0].0, na: Vec::new(), nb: Vec::new() };
            let one = |(_, i): &(u32, u32)| match job {
                Job::Merge(part) => desk.merge(*i, part),
                Job::Turn => desk.turn(*i),
            };
            list.iter().map(one).filter(|done| *done).count()
        })
        .sum()
}
