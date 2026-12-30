//! Do two groups pass through each other, and when.
//!
//! Between two moments a point can move no further than speed x time. A pair of boxes further
//! apart than that is done for the whole stretch; anything closer is split into smaller boxes and
//! shorter stretches, until the possible travel is a fraction of the tolerance and the triangles
//! themselves are tested. So a fast crossing between two keyframes cannot slip through.

use std::collections::{BinaryHeap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
struct FastU32Hasher(u64);
impl Hasher for FastU32Hasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x517cc1b727220a95);
        }
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0 ^ i as u64).wrapping_mul(0x517cc1b727220a95);
    }
}
type FastU32Set = HashSet<u32, BuildHasherDefault<FastU32Hasher>>;

const PAIR_STACK_CAP: usize = 128;
const JOINT_STACK_CAP: usize = 8;

use glam::DVec3;

use crate::load::{after, put, undo, Clip, Model, Rigid, STILL};
use crate::solid::{closest, kids, pierce, tris_apart, Node, Pile, Solid, View};
use crate::sweep::Outline;

/// Contact that is allowed near a pin. The numbers are in the rest frame of one of the two groups.
#[derive(Clone, Copy)]
pub struct Allowed {
    pub on_b: bool,
    pub near: DVec3,
    pub axis: Option<DVec3>,
    pub within: f64,
}
impl Allowed {
    pub fn off(&self, p: DVec3) -> f64 {
        let d = p - self.near;
        self.axis.map_or(d, |a| d - a * d.dot(a)).length()
    }
}

pub struct Pair<'a> {
    pub a: &'a Solid,
    pub b: &'a Solid,
    pub allowed: &'a [Allowed],
    pub tol: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub t: f64,
    pub depth: f64,
    /// In the frame of group A.
    pub at: DVec3,
}

struct Touch {
    a: u32,
    b: u32,
    at: DVec3,
    poke: f64,
}

impl Pair<'_> {
    fn is_allowed(&self, p: DVec3, view: &View) -> bool {
        self.allowed.iter().any(|r| r.off(if r.on_b { put(view.to_b, p) } else { p }) <= r.within)
    }
    /// The whole box stays in an allowed spot even after moving by `slack`.
    fn box_allowed(&self, x: &Node, y: &Node, view: &View, slack: f64) -> bool {
        if self.allowed.is_empty() {
            return false;
        }
        // a contact lies in both boxes, so only their common part has to be in the allowed spot
        let (yl, yh) = if y.count == 1 {
            let t = view.tri(&self.b.tris[y.start as usize]);
            (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]))
        } else {
            let (m, e) = (put(view.to_a, y.mid), view.spread(y.half));
            (m - e, m + e)
        };
        let lo = (x.mid - x.half).max(yl - slack);
        let hi = (x.mid + x.half).min(yh + slack);
        let half_c = (hi - lo).max(DVec3::ZERO) / 2.0;
        let mid = (lo + hi) / 2.0;
        self.allowed.iter().any(|r| {
            let (own, other, to) = if r.on_b { (y, x, view.to_b) } else { (x, y, view.to_a) };
            let common = if r.on_b { r.off(put(to, mid)) + slack } else { r.off(mid) };
            let axis_in_a = if r.on_b { r.axis.map(|a| view.to_a.0 * a) } else { r.axis };
            let axis_other = r.axis.map(|a| to.0.conjugate() * a);
            common + off_radius(half_c, axis_in_a) <= r.within
                || r.off(own.mid) + off_radius(own.half, r.axis) <= r.within
                || r.off(put(to, other.mid)) + off_radius(other.half, axis_other) + slack <= r.within
        })
    }

    /// Every pair of triangles that meets with B standing at `b_in_a`.
    #[inline]
    fn meet(&self, view: &View, limit: usize) -> Vec<Touch> {
        self.meet_limit::<false>(view, limit).0
    }

    // Only the terminal STEP fallback needs the omission bit. Ordinary
    // glance/overlap retain their original early stop and contact order.
    fn meet_limit<const CHECK_OMISSION: bool>(&self, view: &View, limit: usize) -> (Vec<Touch>, bool) {
        let mut out = Vec::new();
        if self.a.is_empty() || self.b.is_empty() {
            return (out, false);
        }
        let mut stack = Pile::<_, PAIR_STACK_CAP>::of(&[(0, 0)]);
        while let Some((i, j)) = stack.pop() {
            let (x, y) = (&self.a.nodes[i as usize], &self.b.nodes[j as usize]);
            if view.apart(x, y, 0.0) || self.box_allowed(x, y, view, 0.0) {
                continue;
            }
            if x.count == 1 && y.count == 1 {
                if CHECK_OMISSION && out.len() >= limit {
                    // This eligible leaf would otherwise be skipped. Mere
                    // capacity (or the final leaf overshooting it) isn't loss.
                    return (out, true);
                }
                self.test(x.start, y.start, view, &mut out);
                if !CHECK_OMISSION && out.len() >= limit {
                    break;
                }
            } else if y.count == 1 || (x.count > 1 && x.radius > y.radius) {
                let (l, r) = kids(&self.a.nodes, i);
                stack.extend([(l, j), (r, j)]);
            } else {
                let (l, r) = kids(&self.b.nodes, j);
                stack.extend([(i, l), (i, r)]);
            }
        }
        (out, false)
    }
    fn test_tri(&self, a: u32, b: u32, tb: &[DVec3; 3], view: &View, out: &mut Vec<Touch>) {
        let ta = &self.a.tris[a as usize];
        if tris_apart(ta, tb, 1e-9) {
            return;
        }
        pierce(ta, tb, |at, poke| {
            if !self.is_allowed(at, view) {
                out.push(Touch { a, b, at, poke });
            }
        });
    }
    fn test(&self, a: u32, b: u32, view: &View, out: &mut Vec<Touch>) {
        let tb = view.tri(&self.b.tris[b as usize]);
        self.test_tri(a, b, &tb, view, out);
    }

    /// The deepest point found of one body in the other, starting from where the surfaces meet.
    /// Stops early once deeper than `enough`.
    fn deepest(&self, view: &View, touch: &[Touch], enough: f64) -> (f64, DVec3) {
        let mut buf = DeepBuf::default();
        self.deepest_with(view, touch, enough, &mut buf)
    }

    fn deepest_with(&self, view: &View, touch: &[Touch], enough: f64, buf: &mut DeepBuf) -> (f64, DVec3) {
        let mut best = (0.0, touch.first().map_or(DVec3::ZERO, |t| t.at));
        let every = touch.len().div_ceil(160).max(1);
        buf.few.clear();
        buf.few.extend(touch.iter().step_by(every).map(|t| (t.a, t.b)));
        // an open sheet has no inside, so take how far it pokes through
        if !(self.a.all_closed && self.b.all_closed) {
            for t in touch {
                let open = |s: &Solid, k: u32| !s.closed[s.piece[k as usize] as usize];
                if t.poke > best.0 && (open(self.a, t.a) || open(self.b, t.b)) {
                    best = (t.poke, t.at);
                }
            }
        }
        // points in the middle of the overlap: they must be inside both
        let few_len = buf.few.len();
        let center = touch.iter().step_by(every).map(|t| t.at).sum::<DVec3>() / few_len.max(1) as f64;
        let mut inner = [center; 13];
        let mut inner_len = 1usize;
        if few_len > 0 {
            for k in 0..few_len.min(12) {
                let a = touch[k * every].at;
                let b = touch[((k * 7 + few_len / 2) % few_len) * every].at;
                inner[inner_len] = (a + b) / 2.0;
                inner_len += 1;
            }
        }
        for &p in &inner[..inner_len] {
            let q = put(view.to_b, p);
            if best.0 <= enough && !self.is_allowed(p, view) && self.a.inside(p) && self.b.inside(q) {
                let d = self.a.distance(p, f64::MAX, |_| false).min(self.b.distance(q, f64::MAX, |_| false));
                if d > best.0 {
                    best = (d, p);
                }
            }
        }
        for flip in [false, true] {
            let (own, other) = if flip { (self.b, self.a) } else { (self.a, self.b) };
            let depth = |p: DVec3| {
                let (pa, there) = if flip { (put(view.to_a, p), put(view.to_a, p)) } else { (p, put(view.to_b, p)) };
                if self.is_allowed(pa, view) || !other.inside(there) {
                    return None;
                }
                Some((other.distance(there, f64::MAX, |_| false), pa))
            };
            buf.seen.clear();
            buf.seen_tris.clear();
            buf.seen_edges.clear();
            buf.heap.clear();
            let mut push = |v: u32, heap: &mut BinaryHeap<(u64, u32)>, best: &mut (f64, DVec3)| {
                if buf.seen.len() < 6000 && buf.seen.insert(v) {
                    if let Some((d, p)) = depth(own.points[v as usize]) {
                        if d > best.0 {
                            *best = (d, p);
                        }
                        heap.push(((d * 1e9) as u64, v));
                    }
                }
            };
            for &(ta, tb) in &buf.few {
                let k = if flip { tb } else { ta };
                if !buf.seen_tris.insert(k) {
                    continue;
                }
                let k = k as usize;
                let c = own.tris[k];
                if let Some((d, p)) = depth((c[0] + c[1] + c[2]) / 3.0).filter(|d| d.0 > best.0) {
                    best = (d, p);
                }
                let corner = own.corner[k];
                for e in 0..3 {
                    let (u, v) = (corner[e], corner[(e + 1) % 3]);
                    let key = if u <= v { (u, v) } else { (v, u) };
                    if buf.seen_edges.insert(key) {
                        if let Some((d, p)) = depth((c[e] + c[(e + 1) % 3]) / 2.0).filter(|d| d.0 > best.0) {
                            best = (d, p);
                        }
                    }
                }
                for v in corner {
                    push(v, &mut buf.heap, &mut best);
                }
                if best.0 > enough {
                    return best;
                }
            }
            // climb along the surface toward deeper points
            let mut steps = 0;
            while let Some((_, v)) = buf.heap.pop() {
                steps += 1;
                if best.0 > enough || steps > if enough < f64::MAX { 60 } else { 1500 } {
                    break;
                }
                for &w in own.neighbors(v) {
                    push(w, &mut buf.heap, &mut best);
                }
            }
        }
        best
    }

    /// A quick look at one placement: deeper than the tolerance, or not seen to be.
    pub fn glance(&self, b_in_a: Rigid, t: f64) -> Option<Hit> {
        let view = View::new(b_in_a);
        let touch = self.meet(&view, 400);
        let (depth, at) = self.deepest(&view, &touch, self.tol);
        (depth > self.tol).then_some(Hit { t, depth, at })
    }

    /// A terminal STEP pose has no following Scan interval to make up for
    /// a capped quick look. Escalate only if an eligible leaf was omitted.
    /// Preserve a quick witness even if the longer heuristic misses it.
    pub(super) fn terminal_step_glance(&self, b_in_a: Rigid, t: f64) -> (Option<Hit>, bool) {
        let view = View::new(b_in_a);
        let (touch, omitted) = self.meet_limit::<true>(&view, 400);
        let (depth, at) = self.deepest(&view, &touch, self.tol);
        let quick = (depth > self.tol).then_some(Hit { t, depth, at });
        if !omitted {
            return (quick, false);
        }
        drop(touch);
        let (touch, omitted) = self.meet_limit::<true>(&view, 40_000);
        let (depth, at) = self.deepest(&view, &touch, f64::MAX);
        let full = (depth > self.tol).then_some(Hit { t, depth, at });
        let hit = full.filter(|h| quick.is_none_or(|q| h.depth > q.depth)).or(quick);
        (hit, omitted)
    }

    /// Overlap at one fixed placement.
    pub fn overlap(&self, b_in_a: Rigid, t: f64) -> Option<Hit> {
        let view = View::new(b_in_a);
        let touch = self.meet(&view, 40_000);
        let (depth, at) = self.deepest(&view, &touch, f64::MAX);
        (depth > self.tol).then_some(Hit { t, depth, at })
    }

    /// Checked full overlap for a zero-length moving clip. Preserve the
    /// original full overlap witness and flag an actual omitted eligible leaf.
    /// Other ordinary overlap callers keep their existing behavior.
    pub(super) fn moving_static_pose_overlap(&self, b_in_a: Rigid, t: f64) -> (Option<Hit>, bool) {
        let view = View::new(b_in_a);
        let (touch, omitted) = self.meet_limit::<true>(&view, 40_000);
        let (depth, at) = self.deepest(&view, &touch, f64::MAX);
        ((depth > self.tol).then_some(Hit { t, depth, at }), omitted)
    }

    /// Bounded representative witness, only at explicit STEP cuts or static clips.
    /// A positive result is a lower bound, not a complete containment classifier.
    pub(super) fn step_swallowed(&self, b_in_a: Rigid, t: f64, work: &mut usize) -> (Option<Hit>, bool) {
        let view = View::new(b_in_a);
        if self.a.is_empty()
            || self.b.is_empty()
            || view.apart(&self.a.nodes[0], &self.b.nodes[0], 0.0)
            || self.box_allowed(&self.a.nodes[0], &self.b.nodes[0], &view, 0.0)
        {
            return (None, false);
        }
        let mut worst: Option<Hit> = None;
        let mut unknown = false;
        for (flip, own, other) in [(false, self.a, self.b), (true, self.b, self.a)] {
            if !other.closed.iter().any(|&x| x) {
                continue;
            }
            for &k in &own.first {
                // One unit per representative, plus a conservative bound of three
                // full winding walks and one distance walk.
                if *work == 0 {
                    return (worst, true);
                }
                *work -= 1;
                let local = own.tris[k as usize][0];
                let (at, there) = if flip {
                    let a = put(view.to_a, local);
                    (a, a)
                } else {
                    (local, put(view.to_b, local))
                };
                if !at.is_finite() || !there.is_finite() {
                    unknown = true;
                    continue;
                }
                if ((there - other.nodes[0].mid).abs() - other.nodes[0].half).max_element() > 0.0 {
                    continue;
                }
                let bound = other.nodes.len().saturating_mul(4);
                if bound > *work {
                    return (worst, true);
                }
                *work -= bound;
                if !other.inside(there) {
                    continue;
                }
                let depth = other.distance(there, f64::MAX, |_| false);
                if depth > self.tol {
                    if self.is_allowed(at, &view) {
                        // A permitted representative alone does not prove the entire
                        // contained piece permitted. Only root-box permission above can.
                        unknown = true;
                    } else if depth > worst.map_or(self.tol, |h| h.depth) {
                        worst = Some(Hit { t, depth, at });
                    }
                }
            }
        }
        (worst, unknown)
    }

    /// A piece of one body that sits wholly inside the other, where no surfaces meet.
    pub fn swallowed(&self) -> Option<Hit> {
        let view = View::new(STILL);
        let mut worst: Option<Hit> = None;
        for (own, other) in [(self.a, self.b), (self.b, self.a)] {
            if own.first.len() > 20_000 {
                continue;
            }
            for &k in &own.first {
                let p = own.tris[k as usize][0];
                if !self.is_allowed(p, &view) && other.inside(p) {
                    let depth = other.distance(p, f64::MAX, |_| false);
                    if depth > worst.map_or(self.tol, |w| w.depth) {
                        worst = Some(Hit { t: 0.0, depth, at: p });
                    }
                }
            }
        }
        worst
    }
}

/// Half-diagonal of a box `[mid - half, mid + half]` projected perpendicular to `axis`.
#[inline]
fn off_radius(half: DVec3, axis: Option<DVec3>) -> f64 {
    let Some(a) = axis else {
        return half.length();
    };
    let lsq = a.length_squared();
    let a = if (lsq - 1.0).abs() < 1e-12 {
        a
    } else if lsq > 0.0 {
        a / lsq.sqrt()
    } else {
        return half.length();
    };
    let a2 = a * a;
    let xy = (a.x * a.y).abs();
    let xz = (a.x * a.z).abs();
    let yz = (a.y * a.z).abs();
    let cx = (1.0 - a2.x).abs() * half.x + xy * half.y + xz * half.z;
    let cy = xy * half.x + (1.0 - a2.y).abs() * half.y + yz * half.z;
    let cz = xz * half.x + yz * half.y + (1.0 - a2.z).abs() * half.z;
    DVec3::new(cx, cy, cz).length()
}

/// The joints between two groups in one clip.
pub struct Moving<'a> {
    pub model: &'a Model,
    pub clip: &'a Clip,
    pub ma: Option<usize>,
    pub mb: Option<usize>,
    /// Movers that change where B stands seen from A.
    pub path: Vec<usize>,
    /// Movers that change the size of one of the two.
    pub resized: Vec<usize>,
    /// From and to of the stretches that were only looked at in single poses, set by the clip scan.
    pub posed: std::sync::OnceLock<Vec<(f64, f64)>>,
}

#[derive(Clone, Copy)]
struct Joint {
    mover: usize,
    at: DVec3,
    axis: Option<DVec3>,
    slide: f64,
    spin: f64,
}

impl<'a> Moving<'a> {
    pub fn new(model: &'a Model, clip: &'a Clip, ma: Option<usize>, mb: Option<usize>) -> Self {
        let (ca, cb) = (model.chain(ma), model.chain(mb));
        let moves = |m: &usize| {
            clip.travel[*m].as_ref().is_some_and(|t| {
                t.shift.rate.iter().chain(&t.turn.rate).any(|r| *r > 1e-9)
                    || !clip.jumps.is_empty()
                    || t.shift.v.iter().any(|v| v.length() > 1e-9)
                    || t.turn.v.iter().any(|q| q.xyz().length() > 1e-9)
            })
        };
        let path = ca.iter().filter(|m| !cb.contains(m)).chain(cb.iter().filter(|m| !ca.contains(m))).copied().filter(moves).collect();
        // what carries both gives both the same size
        let other_size = |m: &usize| clip.travel[*m].as_ref().is_some_and(|t| t.resized);
        let resized = ca.iter().filter(|m| !cb.contains(m)).chain(cb.iter().filter(|m| !ca.contains(m))).copied().filter(other_size).collect();
        Moving { model, clip, ma, mb, path, resized, posed: Default::default() }
    }
    pub fn names(&self) -> String {
        let name = |m: Option<usize>| m.map_or("body", |m| self.model.movers[m].name.as_str());
        format!("{} / {} in {}", name(self.ma), name(self.mb), self.clip.name)
    }
    /// Whether one of the two is switched off: what is off meets nothing.
    pub fn off(&self, t: f64) -> bool {
        [self.ma, self.mb].iter().any(|m| self.model.is_off(self.clip, *m, t))
    }
    /// The moments inside the clip when either is switched off or on again.
    pub fn switches(&self) -> Vec<f64> {
        let all = [self.ma, self.mb].into_iter().flat_map(|m| self.model.chain(m));
        let off = all.filter_map(|m| self.clip.travel[m].as_ref()).flat_map(|tr| &tr.off);
        off.flat_map(|o| [o.0, o.1]).filter(|t| (0.0..=self.clip.length).contains(t)).collect()
    }
    pub fn b_in_a(&self, t: f64) -> Rigid {
        after(undo(self.model.pose(self.clip, self.ma, t)), self.model.pose(self.clip, self.mb, t))
    }
    pub fn world_of_a(&self, t: f64) -> Rigid {
        self.model.pose(self.clip, self.ma, t)
    }
    /// The part to swap for its outline: one that turns about its own fixed axis.
    pub fn outline(&self, p: &Pair) -> Option<(bool, Outline)> {
        [(true, self.ma, p.a), (false, self.mb, p.b)]
            .into_iter()
            .filter(|(_, _, s)| !s.is_empty())
            .filter_map(|(own_a, m, s)| {
                let m = m.filter(|m| self.path.contains(m))?;
                let tr = self.clip.travel[m].as_ref()?;
                let still = tr.shift.rate.iter().all(|r| *r == 0.0);
                let axis = tr.axis.filter(|_| still)?;
                Some((own_a, s, self.model.movers[m].pivot, axis, tr.turn.rate.iter().fold(0.0, |a: f64, b| a.max(*b))))
            })
            .max_by(|x, y| x.4.total_cmp(&y.4))
            .map(|(own_a, s, at, dir, _)| (own_a, Outline::new(s, at, dir)))
    }
    /// The one direction a sliding mover goes in, seen from A.
    fn slide_way(&self, m: usize, t: f64) -> Option<DVec3> {
        let tr = self.clip.travel[m].as_ref()?;
        let way = tr.way?;
        let up = after(undo(self.world_of_a(t)), self.model.pose(self.clip, self.model.movers[m].parent, t));
        Some(up.0 * way)
    }
    /// Key for the stock zero-joint scan: identical finite relative pose, not approximate equality.
    pub(crate) fn stationary_window_key(&self, t0: f64, t1: f64) -> Option<[u64; 7]> {
        let (tm, h) = ((t0 + t1) / 2.0, (t1 - t0) / 2.0);
        if !t0.is_finite() || !t1.is_finite() || !tm.is_finite() || !h.is_finite() || h <= 0.0 {
            return None;
        }
        if !self.joints(t0, t1).is_empty() {
            return None;
        }
        let (q, t) = self.b_in_a(tm);
        let q = q.to_array();
        let t = t.to_array();
        let v = [q[0], q[1], q[2], q[3], t[0], t[1], t[2]];
        v.iter().all(|x| x.is_finite()).then(|| v.map(f64::to_bits))
    }
    fn joints(&self, t0: f64, t1: f64) -> Vec<Joint> {
        let mut out = Vec::new();
        self.push_joints(t0, t1, |j| out.push(j));
        out
    }
    #[inline]
    fn push_joints(&self, t0: f64, t1: f64, mut emit: impl FnMut(Joint)) {
        let t = (t0 + t1) / 2.0;
        let home = undo(self.world_of_a(t));
        for &m in &self.path {
            let Some(tr) = self.clip.travel[m].as_ref() else { continue };
            let up = after(home, self.model.pose(self.clip, self.model.movers[m].parent, t));
            let (slide, spin) = (tr.shift.top_rate(t0, t1), tr.turn.top_rate(t0, t1));
            if slide > 0.0 || spin > 0.0 {
                emit(Joint {
                    mover: m,
                    at: put(up, self.model.movers[m].pivot + tr.shift_at(t)),
                    axis: tr.axis.map(|a| up.0 * a),
                    slide,
                    spin,
                });
            }
        }
    }
}

/// What one end joint leaves unchanged, in both frames.
#[derive(Clone, Copy)]
struct Lane {
    mover: usize,
    own_a: bool,
    turns: bool,
    at: DVec3,
    dir: DVec3,
    at_b: DVec3,
    dir_b: DVec3,
}
impl Lane {
    fn apart(&self, x: &Node, y: &Node, view: &View, gap: f64) -> bool {
        if !self.turns {
            let d = put(view.to_a, y.mid) - x.mid;
            return DVec3::AXES.iter().any(|e| {
                let n = *e - self.dir * e.dot(self.dir);
                let len = n.length();
                len > 0.3 && d.dot(n).abs() - x.half.dot(n.abs()) - y.half.dot((view.to_b.0 * n).abs()) > gap * len
            });
        }
        let (p, q) = (ring_box(x, self.at, self.dir), ring_box(y, self.at_b, self.dir_b));
        (p.0 - q.0).abs() - p.1 - q.1 > gap || (p.2 - q.2).abs() - p.3 - q.3 > gap
    }
    fn tris_apart(&self, a: &[DVec3; 3], b: &[DVec3; 3], gap: f64) -> bool {
        // a hair of clearance, so that exact contact still counts as contact
        let gap = gap + 1e-7;
        if !self.turns {
            return (0..3).any(|k| {
                [a[(k + 1) % 3] - a[k], b[(k + 1) % 3] - b[k]].iter().any(|e| {
                    let n = e.cross(self.dir);
                    let len = n.length();
                    if len < 1e-9 {
                        return false;
                    }
                    let (p, q) = (a.map(|v| v.dot(n)), b.map(|v| v.dot(n)));
                    let lo = |v: [f64; 3]| v[0].min(v[1]).min(v[2]);
                    let hi = |v: [f64; 3]| v[0].max(v[1]).max(v[2]);
                    (lo(q) - hi(p)).max(lo(p) - hi(q)) > gap * len
                })
            });
        }
        let (p, q) = (ring_tri(a, self.at, self.dir), ring_tri(b, self.at, self.dir));
        (q.0 - p.1).max(p.0 - q.1) > gap || (q.2 - p.3).max(p.2 - q.3) > gap
    }
}
/// Place along an axis, half length along it, distance to it and half width across it.
pub fn ring_box(n: &Node, at: DVec3, dir: DVec3) -> (f64, f64, f64, f64) {
    let v = n.mid - at;
    let along = v.dot(dir);
    let across = (v - dir * along).length();
    let wide = n.half.dot((DVec3::ONE - dir * dir).max(DVec3::ZERO).map(f64::sqrt)).min(n.radius);
    (along, n.half.dot(dir.abs()), across, wide)
}
/// Lowest and highest place along an axis, nearest and farthest distance to it.
pub fn ring_tri(t: &[DVec3; 3], at: DVec3, dir: DVec3) -> (f64, f64, f64, f64) {
    let along = t.map(|p| (p - at).dot(dir));
    let flat = [0, 1, 2].map(|k| t[k] - at - dir * along[k]);
    let far = flat.iter().map(|p| p.length()).fold(0.0, f64::max);
    let n = (flat[1] - flat[0]).cross(flat[2] - flat[0]);
    let near = if n.length() < 1e-12 {
        (0..3).map(|k| line_off(flat[k], flat[(k + 1) % 3])).fold(f64::MAX, f64::min)
    } else {
        closest(DVec3::ZERO, &flat).length()
    };
    (along[0].min(along[1]).min(along[2]), along[0].max(along[1]).max(along[2]), near, far)
}
fn line_off(p: DVec3, q: DVec3) -> f64 {
    let d = q - p;
    let u = (-p.dot(d) / d.length_squared().max(1e-30)).clamp(0.0, 1.0);
    (p + d * u).length()
}

/// How much work one stretch may take before it is reported as not proven.
const BUDGET: u64 = 12_000_000;
/// How much of that every stretch gets, also when its pair can no longer be proven.
pub const FIRST_TRY: u64 = 1_000_000;

pub struct Scan<'a> {
    pub pair: &'a Pair<'a>,
    pub moving: &'a Moving<'a>,
    /// The outline of A (true) or B when that part spins.
    pub outline: Option<(bool, &'a Outline)>,
    pub work: u64,
    /// Set when the budget ran out: the rest is unknown, not clean.
    pub gave_up: Option<f64>,
    /// Another stretch already found an earlier hit.
    pub stop: &'a (dyn Fn() -> bool + Sync),
    /// The pair can no longer be proven: stop after the first try.
    pub late: &'a (dyn Fn() -> bool + Sync),
    /// What the first try found, the same on every run.
    pub soon: Option<Hit>,
}

/// How far a ball can move within `h` when every joint but `skip` moves.
fn drift(joints: &[Joint], skip: usize, mid: DVec3, radius: f64, h: f64) -> f64 {
    let (mut sum, mut spin) = (0.0, 0.0);
    for j in joints.iter().filter(|j| j.mover != skip) {
        let d = mid - j.at;
        let d = j.axis.map_or(d, |a| d - a * d.dot(a)).length() + radius;
        sum += j.slide + j.spin * d;
        spin += j.spin * h;
    }
    if spin < 0.5 { h * sum / (1.0 - spin) } else { f64::INFINITY }
}

#[derive(Default)]
struct DeepBuf {
    few: Vec<(u32, u32)>,
    seen: FastU32Set,
    seen_tris: FastU32Set,
    seen_edges: HashSet<(u32, u32), BuildHasherDefault<FastU32Hasher>>,
    heap: BinaryHeap<(u64, u32)>,
}

#[derive(Default)]
struct LookBuf {
    arena: Vec<(u32, u32)>,
    stack: Vec<(u32, u32)>,
    touch: Vec<Touch>,
    deep: DeepBuf,
}

impl Scan<'_> {
    /// Whether the budget ran out, and not the room for touching triangles.
    pub fn spent(&self) -> bool {
        self.gave_up.is_some() && self.work > BUDGET
    }
    fn done(&self) -> bool {
        self.gave_up.is_some() || (self.stop)() || (self.work > FIRST_TRY && (self.late)())
    }
    pub fn first_hit(&mut self, t0: f64, t1: f64) -> Option<Hit> {
        if self.pair.a.is_empty() || self.pair.b.is_empty() {
            return None;
        }
        let mut buf = LookBuf::default();
        self.narrow(t0, t1, vec![0], 0, &mut buf)
    }

    /// Clears what it can with the outline of a spinning part, then looks closely at the rest.
    fn narrow(&mut self, t0: f64, t1: f64, left: Vec<u32>, deep: u32, buf: &mut LookBuf) -> Option<Hit> {
        if self.done() {
            return None;
        }
        let Some((own_a, line)) = self.outline else {
            buf.arena.clear();
            buf.arena.push((0, 0));
            return self.look(t0, t1, 0..1, buf);
        };
        let (tm, h) = ((t0 + t1) / 2.0, (t1 - t0) / 2.0);
        let b_in_a = self.moving.b_in_a(tm);
        let (to_own, to_other) = if own_a { (b_in_a, undo(b_in_a)) } else { (undo(b_in_a), b_in_a) };
        let joints = self.moving.joints(t0, t1);
        let own = if own_a { self.moving.ma } else { self.moving.mb };
        let other = if own_a { self.pair.b } else { self.pair.a };
        // the joints stand in the frame of A; the outline only holds while the part turns about its axis
        let in_a = |p: DVec3| if own_a { p } else { put(b_in_a, p) };
        let fits = joints.iter().any(|j| {
            Some(j.mover) == own && j.slide == 0.0 && {
                let (at, dir) = (in_a(line.at), if own_a { line.dir } else { b_in_a.0 * line.dir });
                j.axis.is_some_and(|a| a.cross(dir).length() < 1e-9) && (at - j.at).cross(dir).length() < 1e-7
            }
        });
        if !fits {
            buf.arena.clear();
            buf.arena.extend(left.iter().map(|&k| if own_a { (0, k) } else { (k, 0) }));
            let end = buf.arena.len();
            return self.look(t0, t1, 0..end, buf);
        }
        let most = std::cell::Cell::new(0.0f64);
        let slack = |n: &Node| {
            let mid = if own_a { put(to_own, n.mid) } else { n.mid };
            let d = drift(&joints, own.unwrap_or(usize::MAX), mid, n.radius, h);
            most.set(most.get().max(d));
            // a hair for rounding
            d + 1e-7
        };
        let left = line.sift(other, &left, put(to_other, line.at), to_other.0 * line.dir, slack);
        self.work += left.len() as u64;
        if left.is_empty() {
            return None;
        }
        if deep < 8 && most.get() > 2e-3 {
            return self.narrow(t0, tm, left.clone(), deep + 1, buf).or_else(|| self.narrow(tm, t1, left, deep + 1, buf));
        }
        let own_solid = if own_a { self.pair.a } else { self.pair.b };
        let (at_other, dir_other) = (put(to_other, line.at), to_other.0 * line.dir);
        let mut bounds: Option<(f64, f64, f64, f64)> = Some((f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY));
        for &k in &left {
            let n = &other.nodes[k as usize];
            let gap = slack(n);
            if !gap.is_finite() {
                bounds = None;
                break;
            }
            let r = if n.count == 1 {
                ring_tri(&other.tris[n.start as usize], at_other, dir_other)
            } else {
                let (along, half, across, wide) = ring_box(n, at_other, dir_other);
                (along - half, along + half, (across - wide).max(0.0), across + wide)
            };
            if let Some(b) = &mut bounds {
                b.0 = b.0.min(r.0 - gap);
                b.1 = b.1.max(r.1 + gap);
                b.2 = b.2.min((r.2 - gap).max(0.0));
                b.3 = b.3.max(r.3 + gap);
            }
        }
        let mut own_root = 0u32;
        if let Some((alo, ahi, rlo, rhi)) = bounds {
            let overlaps = |m: u32| {
                let n = &own_solid.nodes[m as usize];
                let (along, half, across, wide) = ring_box(n, line.at, line.dir);
                along + half >= alo && along - half <= ahi && across + wide >= rlo && (across - wide).max(0.0) <= rhi
            };
            if !overlaps(0) {
                return None;
            }
            while own_solid.nodes[own_root as usize].count > 1 {
                let (l, r) = kids(&own_solid.nodes, own_root);
                match (overlaps(l), overlaps(r)) {
                    (true, false) => own_root = l,
                    (false, true) => own_root = r,
                    (false, false) => return None,
                    (true, true) => break,
                }
            }
        }
        buf.arena.clear();
        buf.arena.extend(left.iter().map(|&k| if own_a { (own_root, k) } else { (k, own_root) }));
        let end = buf.arena.len();
        self.look(t0, t1, 0..end, buf)
    }

    fn look(&mut self, t0: f64, t1: f64, front: std::ops::Range<usize>, buf: &mut LookBuf) -> Option<Hit> {
        if self.done() {
            return None;
        }
        let (tm, h) = ((t0 + t1) / 2.0, (t1 - t0) / 2.0);
        let (a, b) = (self.pair.a, self.pair.b);
        let view = View::new(self.moving.b_in_a(tm));
        let mut j_fixed = [Joint { mover: 0, at: DVec3::ZERO, axis: None, slide: 0.0, spin: 0.0 }; JOINT_STACK_CAP];
        let mut j_len = 0usize;
        let mut j_spill: Vec<Joint> = Vec::new();
        self.moving.push_joints(t0, t1, |j| {
            if j_spill.is_empty() && j_len < JOINT_STACK_CAP {
                j_fixed[j_len] = j;
                j_len += 1;
            } else {
                if j_spill.is_empty() {
                    j_spill.extend_from_slice(&j_fixed[..j_len]);
                }
                j_spill.push(j);
            }
        });
        let joints: &[Joint] = if j_spill.is_empty() { &j_fixed[..j_len] } else { &j_spill };
        let turn: f64 = joints.iter().map(|j| j.spin).sum::<f64>() * h;
        let fine = self.pair.tol * 0.2;
        let one = joints.len() == 1;
        let pure_slide = one && joints[0].spin == 0.0;
        let slide_go = if pure_slide { h * joints[0].slide } else { 0.0 };
        let reach = |n: &Node, mid: DVec3| {
            if pure_slide {
                return slide_go;
            }
            let mut sum = 0.0;
            for j in joints {
                let d = mid - j.at;
                let d = j.axis.map_or(d, |a| d - a * d.dot(a)).length() + n.radius;
                sum += j.slide + j.spin * d;
            }
            match joints.len() {
                0 => 0.0,
                1 => h * sum,
                _ if turn < 0.5 => h * sum / (1.0 - turn),
                _ => f64::INFINITY,
            }
        };
        // The last joint of a group leaves something unchanged: a turning point keeps its distance
        // to the axis and its place along it, a sliding point keeps its place across the slide.
        // Only the other joints can bring the two groups together in that sense.
        let blank_lane = Lane { mover: 0, own_a: false, turns: false, at: DVec3::ZERO, dir: DVec3::ZERO, at_b: DVec3::ZERO, dir_b: DVec3::ZERO };
        let mut tracks_buf = [blank_lane; 2];
        let mut tracks_len = 0usize;
        for (j, own_a) in joints.iter().filter_map(|j| {
            (Some(j.mover) == self.moving.ma).then_some((j, true)).or((Some(j.mover) == self.moving.mb).then_some((j, false)))
        }) {
            let (turns, dir) = if j.slide == 0.0 {
                (true, j.axis)
            } else if j.spin == 0.0 {
                (false, self.moving.slide_way(j.mover, tm))
            } else {
                continue;
            };
            if let Some(dir) = dir {
                if tracks_len < 2 {
                    tracks_buf[tracks_len] = Lane { mover: j.mover, own_a, turns, at: j.at, dir, at_b: put(view.to_b, j.at), dir_b: view.to_b.0 * dir };
                    tracks_len += 1;
                }
            }
        }
        let tracks = &tracks_buf[..tracks_len];
        let slack = |l: &Lane, x: &Node, y: &Node| {
            if one {
                return 0.0;
            }
            let (n, mid) = if l.own_a { (y, put(view.to_a, y.mid)) } else { (x, x.mid) };
            drift(joints, l.mover, mid, n.radius, h)
        };
        let last = h < 2e-7;
        let next_start = buf.arena.len();
        buf.stack.clear();
        buf.stack.extend_from_slice(&buf.arena[front]);
        buf.touch.clear();
        let mut omitted_touch = false;
        while let Some((i, j)) = buf.stack.pop() {
            self.work += 1;
            let (x, y) = (&a.nodes[i as usize], &b.nodes[j as usize]);
            // how far any point of these boxes can travel, seen from the other, to either end
            let mut go = reach(y, put(view.to_a, y.mid));
            if one && !pure_slide {
                go = go.min(reach(x, x.mid));
            }
            let min_sep = if go.is_finite() {
                let s = view.sep_or_over(x, y, go);
                if s > go || self.pair.box_allowed(x, y, &view, go) {
                    continue;
                }
                Some(s)
            } else {
                None
            };
            let small = go <= fine || last;
            let is_leaf = x.count == 1 && y.count == 1;
            let mut tb_cache = None;
            let mut pull = go;
            let mut clear = false;
            for l in tracks {
                let s = slack(l, x, y);
                pull = pull.min(s);
                if s.is_finite() {
                    if l.apart(x, y, &view, s) {
                        clear = true;
                        break;
                    }
                    if is_leaf {
                        let tb = tb_cache.get_or_insert_with(|| view.tri(&b.tris[y.start as usize]));
                        if l.tris_apart(&a.tris[x.start as usize], tb, s) {
                            clear = true;
                            break;
                        }
                    }
                }
            }
            if clear {
                continue;
            }
            if is_leaf {
                let tb = tb_cache.get_or_insert_with(|| view.tri(&b.tris[y.start as usize]));
                if small {
                    if buf.touch.len() < 40_000 {
                        self.pair.test_tri(x.start, y.start, tb, &view, &mut buf.touch);
                    } else {
                        // A remaining eligible leaf did not receive the narrow-phase test.
                        // Reaching the cap alone is not proof that any leaf was omitted.
                        omitted_touch = true;
                    }
                } else if !go.is_finite() || !tris_apart(&a.tris[x.start as usize], tb, go) {
                    buf.arena.push((i, j));
                }
            } else if !small
                && go > 0.5 * x.radius.max(y.radius)
                && (pull > 0.5 * x.radius.max(y.radius)
                    || min_sep.map_or_else(|| view.apart(x, y, 0.5 * x.radius.max(y.radius)), |s| s > 0.5 * x.radius.max(y.radius)))
            {
                buf.arena.push((i, j));
            } else if y.count == 1 || (x.count > 1 && x.radius > y.radius) {
                let (l, r) = kids(&a.nodes, i);
                buf.stack.push((l, j));
                buf.stack.push((r, j));
            } else {
                let (l, r) = kids(&b.nodes, j);
                buf.stack.push((i, l));
                buf.stack.push((i, r));
            }
        }
        if self.work > BUDGET {
            self.gave_up = Some(t0);
            buf.touch.clear();
            buf.arena.truncate(next_start);
            return None;
        }
        let mut hit = None;
        if !buf.touch.is_empty() {
            let (depth, at) = self.pair.deepest_with(&view, &buf.touch, self.pair.tol, &mut buf.deep);
            self.work += buf.touch.len() as u64 * 4;
            if depth > self.pair.tol {
                hit = Some(Hit { t: tm, depth, at });
                if self.work <= FIRST_TRY {
                    self.soon = hit;
                }
            }
        }
        buf.touch.clear();
        if omitted_touch {
            // Preserve any confirmed witness from collected contacts; the
            // unvisited eligible leaf(s) prevent certifying the whole stretch.
            self.gave_up = Some(t0);
            buf.arena.truncate(next_start);
            return hit;
        }
        let next_end = buf.arena.len();
        if next_end == next_start {
            return hit;
        }
        let res = self.look(t0, tm, next_start..next_end, buf).or(hit).or_else(|| self.look(tm, t1, next_start..next_end, buf));
        buf.arena.truncate(next_start);
        res
    }
}

#[cfg(test)]
mod stationary_window_key_tests{
    use super::*;
    use crate::load::{Course,Travel,Mover,Soup,Notes};
    fn model()->Model{
        Model{notes:Notes::default(),part_names:vec![],movers:vec![Mover{node:0,parent:None,name:"slider".into(),pivot:DVec3::ZERO,note:None}],
            soups:vec![],clips:vec![],skipped:vec![],skins:vec![],flaws:vec![],shown:vec![]}
    }
    fn clip(step:bool, values:Vec<DVec3>,rate:Vec<f64>)->Clip{
        let t=Travel{shift:Course{t:vec![0.,1.,2.],v:values,rate,step},..Travel::default()};
        Clip{name:"hold".into(),length:2.,repeats:false,travel:vec![Some(t)],jumps:if step{vec![1.]}else{vec![]}}
    }
    #[test]
    fn key_exact_zero_joint_finite_static_and_step(){
        let m=model();
        let c=clip(true,vec![DVec3::X*2.,DVec3::X*3.,DVec3::X*3.],vec![0.,0.]);
        let mov=Moving::new(&m,&c,None,Some(0));
        let a=mov.stationary_window_key(0.,0.5).unwrap();
        assert_eq!(Some(a),mov.stationary_window_key(0.5,1.));
        assert_ne!(Some(a),mov.stationary_window_key(1.,1.5));
        assert!(mov.stationary_window_key(1.,1.).is_none());
        assert!(mov.stationary_window_key(f64::NAN,1.).is_none());
        assert!(mov.stationary_window_key(0.,f64::INFINITY).is_none());
        let c=clip(false,vec![DVec3::X*2.,DVec3::X*3.,DVec3::X*3.],vec![1.,0.]);
        let mov=Moving::new(&m,&c,None,Some(0));
        assert!(mov.stationary_window_key(0.,0.5).is_none());
        assert!(mov.stationary_window_key(1.25,1.5).is_some());
    }
    #[test]
    fn stock_stationary_scan_work_and_cap(){
        let m=model();
        let c=clip(true,vec![DVec3::X*2.;3],vec![0.;2]);
        let mov=Moving::new(&m,&c,None,Some(0));
        let a=Solid::new(&Soup{tris:vec![[DVec3::ZERO,DVec3::X,DVec3::Y]],part:vec![0]});
        let b=Solid::new(&Soup{tris:vec![[DVec3::ZERO,DVec3::X,DVec3::Y]],part:vec![0]});
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        let never=||false;let yes=||true;
        for (t0,t1) in [(0.,0.5),(0.5,1.)]{
            let mut scan=Scan{pair:&p,moving:&mov,outline:None,work:0,gave_up:None,stop:&never,late:&never,soon:None};
            assert!(scan.first_hit(t0,t1).is_none());assert!(scan.gave_up.is_none());assert_eq!(scan.work,1);
            let mut cap=Scan{pair:&p,moving:&mov,outline:None,work:BUDGET,gave_up:None,stop:&never,late:&never,soon:None};
            assert!(cap.first_hit(t0,t1).is_none());assert_eq!(cap.gave_up,Some(t0));assert_eq!(cap.work,BUDGET+1);
            let mut stopped=Scan{pair:&p,moving:&mov,outline:None,work:0,gave_up:None,stop:&yes,late:&never,soon:None};
            assert!(stopped.first_hit(t0,t1).is_none());assert!(stopped.gave_up.is_none());assert_eq!(stopped.work,0);
        }
    }
}

#[cfg(test)]
mod dot_touch_cap_tests {
    use super::*;
    use crate::load::{Course, Mover, Notes, Soup, Travel};

    fn fixture(shallow_count: usize, deep: bool, deep_right: bool) -> (Solid, Solid, Solid, Model, Clip) {
        // A large open horizontal triangle, B small open triangles translated
        // from z=10 to its surface by the constant nonzero clip displacement.
        // Every shallow triangle has exactly two interior plane crossings.
        let a = Solid::new(&Soup {
            tris: vec![[DVec3::new(-2., -2., 0.), DVec3::new(2., -2., 0.), DVec3::new(0., 2., 0.)]],
            part: vec![0],
        });
        let tri = |x: f64, d: f64| [
            DVec3::new(x, -0.1, 10. - d),
            DVec3::new(x, 0.1, 10. + d),
            DVec3::new(x + 0.1, 0., 10. + d),
        ];
        let lone = tri(if deep_right {0.85} else {-0.5}, 0.02);
        // Distinct (not identical duplicate) triangles, spaced further than
        // the 1um weld grid; centroids all to the right of the lone deep one.
        let mut tris = (0..shallow_count)
            .map(|i| tri(0.3 + i as f64 * 0.00001, 0.0001))
            .collect::<Vec<_>>();
        if deep { tris.push(lone); }
        let b = Solid::new(&Soup { part: vec![0; tris.len()], tris });
        let witness = Solid::new(&Soup { tris: vec![lone], part: vec![0] });
        assert!(a.closed.iter().all(|c| !c));
        assert!(b.closed.iter().all(|c| !c));
        let model = Model {
            notes: Notes::default(), part_names: vec![],
            movers: vec![Mover { node: 0, parent: None, name: "test slider".into(), pivot: DVec3::ZERO, note: None }],
            soups: vec![], clips: vec![], skipped: vec![], skins: vec![], flaws: vec![], shown: vec![],
        };
        let tr = Travel {
            shift: Course { t: vec![0., 1.], v: vec![-10. * DVec3::Z; 2], rate: vec![0.], step: false },
            ..Travel::default()
        };
        let clip = Clip { name: "held".into(), length: 1., repeats: false, travel: vec![Some(tr)], jumps: vec![] };
        (a, b, witness, model, clip)
    }

    fn exact_order(p: &Pair, pose: Rigid, shallow: usize, deep: bool) {
        let view = View::new(pose);
        // Independent native traversal without the shipping touch cap; records
        // every actual crossing in the same fixed DFS order.
        let all = p.meet(&view, usize::MAX);
        assert_eq!(all.len(), 2 * shallow + if deep {2} else {0});
        assert!(all[..2*shallow].iter().all(|t| t.poke > 0. && t.poke < p.tol));
        if deep {
            assert!(all[2*shallow..].iter().all(|t|t.poke > 10.*p.tol));
            // Confirm deepest isn't blocked by an allowed rule, and that the
            // complete set's native witness is strong.
            let (d,_) = p.deepest(&view,&all,p.tol);
            assert!(d > 10.*p.tol);
        }
    }

    #[test]
    fn dot_touch_cap_real_moving_scan_never_certifies_omitted_deep_leaf() {
        let shallow = 20_001;
        let (a,b,witness,model,clip) = fixture(shallow,true,false);
        let moving = Moving::new(&model,&clip,None,Some(0));
        assert_eq!(moving.path,vec![0]);
        let pose=moving.b_in_a(0.5);
        assert!(moving.joints(0.,1.).is_empty()); // stationary relative pose
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        let lone=Pair{b:&witness,..p};
        assert!(View::new(STILL).apart(&a.nodes[0],&b.nodes[0],0.)); // no rest crossing
        assert!(lone.glance(pose,0.5).is_some_and(|h|h.depth>0.01));
        exact_order(&p,pose,shallow,true);
        // Both capped discrete witnesses miss the last leaf in the stock path.
        eprintln!("DOT_TOUCH_CAP capped_glance={:?}",p.glance(pose,0.5));
        let never=||false;
        let mut scan=Scan{pair:&p,moving:&moving,outline:None,work:0,gave_up:None,stop:&never,late:&never,soon:None};
        let hit=scan.first_hit(0.,1.);
        eprintln!("DOT_TOUCH_CAP scan_work={} hit={:?} gave_up={:?}",scan.work,hit,scan.gave_up);
        assert!(scan.work < BUDGET, "fixture should isolate touch cap from work cap");
        assert!(hit.is_some_and(|h|h.depth>0.01) || scan.gave_up==Some(0.),
            "FALSE CLEAR: omitted deep leaf, no hit and no unresolved interval");
        // Entire-clip path (including stationary-run proof reuse) must not
        // recertify this same omitted crossing as a clear clip.
        let (hit,unknown)=crate::through_clip(&clip,&moving,&p);
        assert!(hit.is_some_and(|(_,h)|h.depth>0.01)||unknown==Some(0.));
    }

    #[test]
    fn dot_touch_cap_preserves_existing_positive_witness_when_later_leaf_omitted() {
        let (a,b,_,model,clip)=fixture(20_001,true,true);
        let moving=Moving::new(&model,&clip,None,Some(0));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        let view=View::new(moving.b_in_a(0.5));
        let all=p.meet(&view,usize::MAX);
        assert_eq!(all.len(),40_004);
        assert!(all[..2].iter().all(|t|t.poke>0.01));
        assert!(all[2..].iter().all(|t|t.poke>0.&&t.poke<p.tol));
        let never=||false;
        let mut scan=Scan{pair:&p,moving:&moving,outline:None,work:0,gave_up:None,stop:&never,late:&never,soon:None};
        // Bounded fail-closed repair preserves the actual witnessed collision
        // even while admitting not all later eligible leaf contacts were read.
        assert!(scan.first_hit(0.,1.).is_some_and(|h|h.depth>0.01));
        assert_eq!(scan.gave_up,Some(0.));
    }

    #[test]
    fn dot_touch_cap_clear_at_exact_limit_and_small_crossing() {
        // Reaching capacity alone is NOT omission: exactly 40,000 shallow
        // contacts, each leaf tested, no later candidate. Remains clear.
        let (a,b,_,model,clip)=fixture(20_000,false,false);
        let moving=Moving::new(&model,&clip,None,Some(0));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        exact_order(&p,moving.b_in_a(0.5),20_000,false);
        let never=||false;
        let mut scan=Scan{pair:&p,moving:&moving,outline:None,work:0,gave_up:None,stop:&never,late:&never,soon:None};
        assert!(scan.first_hit(0.,1.).is_none());
        assert!(scan.gave_up.is_none());
        // The identical deep geometry is witnessed when all leaves fit.
        let (a,b,_,model,clip)=fixture(2,true,false);
        let moving=Moving::new(&model,&clip,None,Some(0));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        exact_order(&p,moving.b_in_a(0.5),2,true);
        let mut scan=Scan{pair:&p,moving:&moving,outline:None,work:0,gave_up:None,stop:&never,late:&never,soon:None};
        assert!(scan.first_hit(0.,1.).is_some_and(|h|h.depth>0.01));
        assert!(scan.gave_up.is_none());
    }
}

#[cfg(test)]
mod opt_parity_tests {
    use super::*;

    #[test]
    fn off_radius_bounds_box_corners_along_arbitrary_axis() {
        let half = DVec3::new(0.02, 0.03, 1.6);
        let axes = [
            DVec3::Z,
            DVec3::X,
            DVec3::Y,
            DVec3::new(0.4, -0.7, 0.583).normalize(),
            DVec3::new(-0.3, 0.8, 0.52).normalize(),
        ];
        for axis in axes {
            let bound = off_radius(half, Some(axis));
            for sx in [-1.0, 1.0] {
                for sy in [-1.0, 1.0] {
                    for sz in [-1.0, 1.0] {
                        let d = DVec3::new(sx * half.x, sy * half.y, sz * half.z);
                        let perp = (d - axis * d.dot(axis)).length();
                        assert!(perp <= bound + 1e-12, "perp={perp} bound={bound} axis={axis:?}");
                    }
                }
            }
        }
        // Long axial cylinder triangle inside cylindrical tolerance stays allowed.
        let r = Allowed { on_b: false, near: DVec3::ZERO, axis: Some(DVec3::Z), within: 0.095 };
        let tri = [DVec3::new(0.08, -0.005, -0.8), DVec3::new(0.08, 0.005, -0.8), DVec3::new(0.08, 0.0, 0.8)];
        let lo = tri[0].min(tri[1]).min(tri[2]);
        let hi = tri[0].max(tri[1]).max(tri[2]);
        let node = Node { mid: (lo + hi) / 2.0, half: (hi - lo) / 2.0, radius: ((hi - lo) / 2.0).length(), start: 0, count: 1, piece: 0 };
        let solid = Solid::new(&crate::load::Soup { tris: vec![tri], part: vec![0] });
        let pair = Pair { a: &solid, b: &solid, allowed: &[r], tol: 0.0005 };
        assert!(pair.box_allowed(&node, &node, &View::new(STILL), 0.001));
    }
}
