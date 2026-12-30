//! Paint that has seen use and weather. Everything comes from ONE field: how far a place has been
//! attacked. It is high at edges, joints, low down and under hands, and at single knocks of very
//! different sizes. Past a first limit the paint is stained, past a second it has rusted, past a third
//! the metal is bare, so each lies inside the one before. Runs of rust start where the field above
//! them is high and go straight down. Broad faces stay calm.
use super::{add, cross, dot, fbm3, lerp, lerp3, norm, scale, sm, sub, At, Edges, V};
use crate::body::Body;
use crate::noise::splitmix64;
use super::fields::Projection;
use super::grain::grain;
use super::weather::{Run, Scans};
use rayon::prelude::*;
use reze_types::MeshData;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The bit of a face that the unwrap marks on a half density island (`reze_uv::HALF_SLOT`).
pub(super) const HALF_SLOT: u16 = 1 << 15;
/// How far a rubbed edge reaches from the edge itself, and how far rust creeps in from it.
const REACH: f32 = 0.007;
const CREEP: f32 = 0.028;
/// The steepest slope one texel carries without glinting white under a low sun.
const STEEP: f32 = 1.8;
/// Where the field stains the paint and where it has rusted through; bare metal lies further up.
const STAIN: f32 = 0.55;
const RUST: f32 = 1.0;
/// Spacing of the places where knocks may be, in metres; the marks there are up to a third as wide.
const KNOCKS: [f32; 3] = [0.034, 0.014, 0.006];
/// Old spots of rust, a few as wide as a palm and very many pinholes: the same spacing, and the share
/// of those places that is taken on the worst paint.
const OLD: [(f32, f32); 5] = [(0.105, 0.26), (0.046, 0.30), (0.019, 0.44), (0.0075, 0.34), (0.0036, 0.26)];
/// Paint comes off in flakes about this wide.
const FLAKE: f32 = 0.0085;
const SCRATCH: f32 = 0.075;
/// The grain at which the starts of the leaks are looked for, in metres. Not the texel: the same
/// model must get the same streaks at any texture size.
const PLAN: f32 = 0.0005;
/// How thick the film of paint is.

/// Parts that stand together, with how far they reach each way.
struct Group {
    size: f32,
    low: f32,
    high: f32,
    far: Vec<f32>,
}

pub(super) struct Worn {
    /// Which triangles of `body` are on a half density island, and the size of a texel there.
    half: Vec<bool>,
    half_px: f32,
    body: Body,
    /// For each triangle: how much it bulges, 0 to 1, and its group.
    bulge: Vec<f32>,
    group: Vec<u32>,
    groups: Vec<Group>,
    edges: Edges,
    creep: Edges,
    /// Where two parts meet at an angle and water stays.
    joints: Edges,
    /// Both of these, for what runs down.
    wet: Edges,
    ways: Vec<V>,
    px: f32,
    /// The scanned dirt, leaks and scratches; without them the paint is as it was before them.
    scans: Option<Scans>,
    /// Where the leaks of each copy start, by seed and amount.
    leaks: HashMap<(u64, u32), Vec<Run>>,
}

/// What use did at one point.
#[derive(Default)]
pub(super) struct Use {
    /// Discolored paint, then paint gone, each only within the one before.
    pub stain: f32,
    pub gone: f32,
    /// Bare and clean: metal under hands and in a new knock, wood in the middle of an old spot.
    pub bare: f32,
    pub core: f32,
    /// Rust: dark and old, or bright orange, and the pits in it. None of them follows the outline.
    pub deep: f32,
    pub ember: f32,
    pub pit: f32,
    /// The dark line beside the film of paint, and cracks in it.
    pub shade: f32,
    /// How much of the clean part hands keep bright.
    pub polish: f32,
    /// Paint worn thin by hands.
    pub thin: f32,
    /// What ran down from above.
    pub run: f32,
    /// How far the paint beside a break has lifted here: some of the edge lies flat.
    pub lift: f32,
    /// Bruised paint round a knock, in a scratch and where the film lifts.
    pub pale: f32,
    /// Polished by hands.
    pub sheen: f32,
    /// Chalky, sun-bleached paint, 0 to 1, and uneven gloss around zero.
    pub chalk: f32,
    pub cloud: f32,
    /// The one fine pattern, around zero: it colors, dulls and roughens paint, stains and rust alike.
    pub grain: f32,
    /// Specks of dirt on the paint.
    pub speck: f32,
    /// The slope at the rim of a knock, of lifted paint and in pitted rust.
    pub lean: V,
    /// From the scans: a leak and its darker middle, the soft orange round rust, dust (above zero)
    /// and damp (below), and hairline scratches.
    pub leak: f32,
    pub heart: f32,
    pub halo: f32,
    pub dust: f32,
    pub hair: f32,
}

fn rnd(h: u64, k: u64) -> f32 {
    (splitmix64(h ^ k.wrapping_mul(0x9E37_79B9)) >> 40) as f32 / 16_777_216.0
}

fn way(h: u64, k: u64) -> V {
    let z = rnd(h, k) * 2.0 - 1.0;
    let (s, c) = (rnd(h, k + 1) * std::f32::consts::TAU).sin_cos();
    let r = (1.0 - z * z).max(0.0).sqrt();
    [r * c, r * s, z]
}

/// The marks filed in the cells round a point.
fn round(p: V, cell: f32, seed: u64, mut f: impl FnMut(V, u64)) {
    let c = p.map(|x| (x / cell).floor());
    for i in 0..27 {
        let q = [c[0] + (i % 3) as f32 - 1.0, c[1] + (i / 3 % 3) as f32 - 1.0, c[2] + (i / 9) as f32 - 1.0];
        let (at, h) = mark_in(q, cell, seed);
        f(sub(p, at), h);
    }
}

/// How wide the change from paint to rust is at the rim of an old spot, for the whole field.
fn soft(r: f32) -> f32 {
    (r * 0.9).clamp(0.0012, 0.016)
}

/// The mark filed in one cell: its place, and the number everything else about it comes from.
fn mark_in(q: V, cell: f32, seed: u64) -> (V, u64) {
    let h = q.iter().fold(seed, |h, x| splitmix64(h ^ (*x as i64 as u64)));
    ([0, 1, 2].map(|k| (q[k] + rnd(h, 1 + k as u64)) * cell), h)
}

/// An old spot of rust.
struct Spot {
    at: V,
    r: f32,
    /// A chip of this year: dull metal and no rust yet.
    new: bool,
    /// How much water it sends down, 0 to 1.
    wet: f32,
    /// Which way it is drawn out, and how many times longer than wide it is.
    way: V,
    drag: f32,
}

/// A flake of paint: its number, that of the next one, the way there and how far their border is.
struct Flake {
    own: f32,
    next: f32,
    border: f32,
}

fn flake(p: V, seed: u64) -> Flake {
    let mut two = [(f32::MAX, [0.0; 3], 0u64); 2];
    round(p, FLAKE, seed, |d, h| {
        let far = dot(d, d);
        if far < two[0].0 {
            two = [(far, d, h), two[0]];
        } else if far < two[1].0 {
            two[1] = (far, d, h);
        }
    });
    let gap = sub(two[0].1, two[1].1);
    let long = dot(gap, gap).sqrt().max(1e-9);
    Flake { own: rnd(two[0].2, 15), next: rnd(two[1].2, 15), border: (two[1].0 - two[0].0) / (2.0 * long) }
}

fn find(up: &mut [u32], mut i: u32) -> u32 {
    while up[i as usize] != i {
        up[i as usize] = up[up[i as usize] as usize];
        i = up[i as usize];
    }
    i
}

/// For each triangle its group: parts that share a corner, or whose boxes meet.
fn together(body: &Body, ways: &[V]) -> (Vec<u32>, Vec<Group>) {
    let mut ids: HashMap<[i64; 3], u32> = HashMap::new();
    let weld: Vec<u32> = body.p.iter().map(|p| {
        let next = ids.len() as u32;
        *ids.entry(p.map(|x| (x * 1e5).round() as i64)).or_insert(next)
    }).collect();
    let mut up: Vec<u32> = (0..ids.len() as u32).collect();
    for t in &body.t {
        let a = find(&mut up, weld[t[0] as usize]);
        for k in 1..3 {
            let b = find(&mut up, weld[t[k] as usize]);
            up[b as usize] = a;
        }
    }
    // the box of each part, from the left to the right
    let mut boxes: HashMap<u32, (V, V)> = HashMap::new();
    for i in body.t.iter().flatten() {
        let r = find(&mut up, weld[*i as usize]);
        let b = boxes.entry(r).or_insert(([f32::MAX; 3], [f32::MIN; 3]));
        for k in 0..3 {
            b.0[k] = b.0[k].min(body.p[*i as usize][k]);
            b.1[k] = b.1[k].max(body.p[*i as usize][k]);
        }
    }
    let mut row: Vec<(u32, V, V)> = boxes.into_iter().map(|(r, (lo, hi))| (r, lo, hi)).collect();
    row.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]).then(a.0.cmp(&b.0)));
    const GAP: f32 = 0.002;
    for i in 0..row.len() {
        for j in i + 1..row.len() {
            if row[j].1[0] > row[i].2[0] + GAP {
                break;
            }
            if (1..3).all(|k| row[j].1[k] <= row[i].2[k] + GAP && row[i].1[k] <= row[j].2[k] + GAP) {
                let (a, b) = (find(&mut up, row[i].0), find(&mut up, row[j].0));
                up[b as usize] = a;
            }
        }
    }
    let mut names: HashMap<u32, u32> = HashMap::new();
    let (mut of, mut groups, mut span) = (Vec::with_capacity(body.t.len()), Vec::new(), Vec::new());
    for t in &body.t {
        let r = find(&mut up, weld[t[0] as usize]);
        let g = *names.entry(r).or_insert_with(|| {
            groups.push(Group { size: 0.0, low: f32::MAX, high: f32::MIN, far: vec![f32::MIN; ways.len()] });
            span.push(([f32::MAX; 3], [f32::MIN; 3]));
            groups.len() as u32 - 1
        });
        of.push(g);
        let (g, s): (&mut Group, &mut (V, V)) = (&mut groups[g as usize], &mut span[g as usize]);
        for p in t.map(|i| body.p[i as usize]) {
            for (f, w) in g.far.iter_mut().zip(ways) {
                *f = f.max(dot(p, *w));
            }
            for k in 0..3 {
                s.0[k] = s.0[k].min(p[k]);
                s.1[k] = s.1[k].max(p[k]);
            }
        }
    }
    for (g, (lo, hi)) in groups.iter_mut().zip(span) {
        let d = sub(hi, lo);
        g.size = dot(d, d).sqrt().max(1e-4);
        (g.low, g.high) = (lo[1], hi[1]);
    }
    (of, groups)
}

/// How round each triangle is, from how its corners lean away from each other: a tube or a rounded
/// corner bulges, a flat side does not, however far it runs.
fn bulges(body: &Body) -> Vec<f32> {
    if body.n.len() != body.p.len() {
        return vec![0.0; body.t.len()];
    }
    body.t.iter().map(|t| {
        let (mut most, mut least) = (0.0f32, f32::MAX);
        for k in 0..3 {
            let (i, j) = (t[k] as usize, t[(k + 1) % 3] as usize);
            let d = sub(body.p[j], body.p[i]);
            let bend = dot(sub(body.n[j], body.n[i]), d) / dot(d, d).max(1e-12);
            most = most.max(bend);
            least = least.min(bend);
        }
        // a corner that is round both ways takes more knocks than a straight tube
        sm(7.0, 45.0, most) * (0.6 + 0.4 * sm(1.0, 18.0, least))
    }).collect()
}

/// Outer edges, without the seams between the flat strips of something round, and inner ones.
fn rims(body: &Body) -> [Vec<(V, V)>; 2] {
    let mut inner = Vec::new();
    let size = body.p.iter().flatten().fold(1e-3f32, |m, x| m.max(x.abs()));
    let key = |i: u32| body.p[i as usize].map(|x| (x / (size * 1e-6).max(1e-6)).round() as i64);
    let mut all: Vec<([[i64; 3]; 2], u32, u8)> = Vec::with_capacity(body.t.len() * 3);
    for (t, v) in body.t.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (key(v[k]), key(v[(k + 1) % 3]));
            if a != b {
                all.push((if a < b { [a, b] } else { [b, a] }, t as u32, k as u8));
            }
        }
    }
    all.sort_unstable();
    let flat = |t: u32| {
        let [a, b, c] = body.corners(t as usize);
        cross(sub(b, a), sub(c, a))
    };
    let outer = all.chunk_by(|a, b| a.0 == b.0).filter(|w| w.len() == 2).filter_map(|w| {
        let (x, y) = (flat(w[0].1), flat(w[1].1));
        let (n, m) = (norm(x), norm(y));
        let c = dot(n, m).clamp(-1.0, 1.0);
        if c > 0.94 {
            return None;
        }
        let v = body.corners(w[0].1 as usize);
        let (a, b) = (v[w[0].2 as usize], v[(w[0].2 as usize + 1) % 3]);
        let far = body.corners(w[1].1 as usize).iter().map(|&p| dot(n, sub(p, a))).fold(0.0f32, |m, d| if d.abs() > m.abs() { d } else { m });
        if far >= 0.0 {
            if far > 1e-5 {
                inner.push((a, b));
            }
            return None;
        }
        let d = sub(b, a);
        let long = dot(d, d).sqrt().max(1e-9);
        let wide = dot(x, x).sqrt().min(dot(y, y).sqrt()) / long;
        // strips as wide as this for their turn belong to a round of more than 5 mm
        let smooth = body.n.len() == body.p.len() && {
            let near = |t: u32| body.t[t as usize].into_iter().min_by(|&i, &j| {
                let d = |i: u32| dot(sub(body.p[i as usize], a), sub(body.p[i as usize], a));
                d(i).total_cmp(&d(j))
            }).map_or([0.0; 3], |i| body.n[i as usize]);
            dot(near(w[0].1), near(w[1].1)) > 0.98
        };
        (!(smooth && wide > 0.005 * c.acos())).then_some((a, b))
    }).collect();
    [outer, inner]
}

impl Worn {
    pub fn new(mesh: &MeshData, px: f32) -> Worn {
        let body = Body::new(mesh, None);
        let ways: Vec<V> = (0..27).filter(|&i| i != 13).map(|i| norm([(i % 3) as f32 - 1.0, (i / 3 % 3) as f32 - 1.0, (i / 9) as f32 - 1.0])).collect();
        let (group, groups) = together(&body, &ways);
        let bulge = bulges(&body);
        let [rims, inner] = rims(&body);
        let edges = Edges::new(rims.clone(), REACH.max(px * 2.5));
        let wet = Edges::new(rims.iter().chain(&inner).copied().collect(), CREEP);
        let creep = Edges::new(rims, CREEP);
        let joints = Edges::new(inner, CREEP);
        Worn { body, bulge, group, groups, edges, creep, joints, wet, ways, px, half: Vec::new(), half_px: px, scans: Scans::load(), leaks: HashMap::new() }
    }

    /// The size of a texel, whole and half density.
    pub fn sizes(&self) -> [f32; 2] {
        [self.px, self.half_px]
    }

    /// The unwrap gives some islands half the density and marks their faces. What is measured in texels
    /// takes the size of the texel where it is.
    pub fn texels(&mut self, mesh: &MeshData, size: u32) {
        if mesh.uvs.len() != mesh.positions.len() || !mesh.mat_slots.iter().any(|s| s & HALF_SLOT != 0) {
            return;
        }
        let mut area = [[0.0f64; 2]; 2];
        let mut marked = HashSet::new();
        for (i, t) in mesh.indices.iter().enumerate() {
            let half = mesh.mat_slots.get(i).is_some_and(|s| s & HALF_SLOT != 0);
            let [a, b, c] = t.map(|v| mesh.positions[v as usize].map(f64::from));
            let (u, v): ([f64; 3], [f64; 3]) = (std::array::from_fn(|k| b[k] - a[k]), std::array::from_fn(|k| c[k] - a[k]));
            let x = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            let [a, b, c] = t.map(|i| mesh.uvs[i as usize].map(f64::from));
            area[usize::from(half)][0] += x.iter().map(|x| x * x).sum::<f64>().sqrt();
            area[usize::from(half)][1] += ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs();
            if half {
                marked.insert(*t);
            }
        }
        let [full, half] = area.map(|[real, flat]| ((real / flat.max(1e-30)).sqrt() / f64::from(size.max(1))) as f32);
        // a mark of the maker's own in the same bit leaves the islands as they were
        if full > 0.0 && half.is_finite() && half > 1.5 * full {
            (self.px, self.half_px) = (full, half);
            self.half = self.body.t.iter().map(|t| marked.contains(t)).collect();
        }
    }

    /// The field without its marks and its finest grain. `cause` is how exposed the place is.
    fn attack(cause: f32, a: f32, place: f32, big: f32) -> f32 {
        cause * (0.30 + 1.20 * a) * (0.95 + 4.2 * (place - 0.5)).max(0.05) + 0.25 * a + (big - 0.5) * (0.7 + 1.5 * cause)
    }

    /// The old spot filed in cell `q` of the `k`th size, unless it is farther from here than `off` says.
    /// Whether there is one depends on the spot alone and not on the point asking, or it would be cut off.
    fn old(&self, q: V, k: usize, a: f32, seed: u64, off: impl Fn(V) -> f32) -> Option<Spot> {
        let (cell, share) = OLD[k];
        let (at, h) = mark_in(q, cell, seed ^ (0xA1 + k as u64));
        let (pick, share) = (rnd(h, 5), share * a * a);
        // a third of the smaller ones are long and thin, like the nick of a scratch
        let drag = if k > 0 && rnd(h, 18) < 0.45 { 3.0 + 5.0 * rnd(h, 19) } else { 1.0 + 0.6 * rnd(h, 19) };
        let r = cell * (0.035 + 0.28 * rnd(h, 6).powf(if k < 2 { 2.6 } else { 3.4 })) / drag.powf(0.5);
        if pick >= share * 2.4 || off(at) > r * drag * 1.8 + 0.5 * soft(r) {
            return None;
        }
        // in dense groups with calm between them, and more of them along edges and round bolts
        let group = 0.03 + 2.2 * sm(0.55, 0.67, fbm3(at, 0.07, 3, seed + 12)) + 0.8 * self.wet.near(at).max(0.0);
        let left = 1.0 - pick / (share * group.min(2.4));
        (left > 0.0).then(|| Spot { at, r: r * sm(0.0, 0.3, left), new: k > 0 && rnd(h, 12) < 0.05, wet: rnd(h, 17), way: way(h, 20), drag })
    }

    /// Rust and dirt washed down from what is worn further up. World down is the mesh's own -y.
    /// `rub` is how hard this side of a round part is rubbed.
    fn runs(&self, at: At<'_>, n: V, a: f32, rub: f32, top: f32, seed: u64) -> f32 {
        let upright = 1.0 - sm(0.45, 0.8, n[1].abs());
        if upright <= 0.0 {
            return 0.0;
        }
        // water sways a little on its way down
        let p = at.p;
        let across = norm([n[2], 0.0, -n[0]]);
        let sway = (fbm3([p[0] * 0.3, p[1], p[2] * 0.3], 0.06, 2, seed + 9) - 0.5) * 0.014;
        let p = add(p, scale(across, sway));
        // everything here is the same for the whole column, so nothing can begin in mid-air: it takes
        // the same few ways down, two or three close together, and leaves the rest of the wall dry
        let foot = [p[0], 0.0, p[2]];
        let few = sm(0.41, 0.60, fbm3(foot, 0.030, 2, seed + 10));
        let thread = sm(0.36, 0.72, fbm3(foot, 0.0075, 3, seed + 8));
        let ink = few * (0.12 + 0.88 * thread);
        let far = sm(0.25, 0.78, fbm3(foot, 0.016, 2, seed + 14));
        let long = (0.05 + 0.52 * far) * (0.45 + a);
        let fall = |up: f32| {
            let t = up / long;
            if (0.0..1.0).contains(&t) { (1.0 - t).powf(1.15) } else { 0.0 }
        };
        let (mut best, mut below) = (0.0f32, 0.0f32);
        // old spots straight above: every cell the column goes through, and those round it
        for (k, (cell, _)) in OLD.into_iter().enumerate().take(2) {
            let home = p.map(|x| (x / cell).floor());
            for j in 0..(long / cell) as i32 + 3 {
                for i in 0..9 {
                    let q = [home[0] + (i % 3) as f32 - 1.0, home[1] + (j - 1) as f32, home[2] + (i / 3) as f32 - 1.0];
                    let side = |s: V| ((p[0] - s[0]).powi(2) + (p[2] - s[2]).powi(2)).sqrt();
                    if let Some(s) = self.old(q, k, a, seed, side).filter(|s| s.at[1] <= top) {
                        // about half of them run, each as far as it likes, narrower than the spot and soft at the sides
                        let body = sm(0.0012, 0.006, s.r) * (1.0 - sm(s.r * 0.15, s.r * 0.95 + 0.001, side(s.at)));
                        let up = s.at[1] - p[1];
                        let own = 0.03 + 0.26 * s.wet * s.wet;
                        let t = up / own;
                        if s.wet > 0.35 && (0.0..1.0).contains(&t) {
                            below = below.max((1.0 - t).powf(1.2) * body * (0.7 + 0.7 * s.wet) * (0.45 + 0.55 * thread));
                        }
                    }
                }
            }
        }
        if ink <= 0.02 {
            return below * upright;
        }
        // rims, joints and rubbed places above, at the same few heights for every point of a column, or
        // the steps would show as slanting lines
        const STEP: f32 = 0.012;
        let first = (p[1] / STEP).floor();
        for i in 1..=48i64 {
            let o = [p[0], (first + i as f32) * STEP, p[2]];
            let left = fall(o[1] - p[1]);
            if left <= best || o[1] > top + 0.001 {
                break;
            }
            let rim = self.wet.near(o).max(0.0).powf(1.5);
            // rubbed places are wide, so every third height finds them
            let rub = if (first as i64 + i).rem_euclid(3) == 0 { rub } else { 0.0 };
            if rim <= 0.02 && rub <= 0.05 {
                continue;
            }
            let place = fbm3(o, 0.12, 3, seed);
            if rim > 0.02 {
                let v = Self::attack(rim, a, place, fbm3(o, 0.045, 4, seed + 5));
                best = best.max(sm(RUST - 0.22, RUST + 0.12, v) * left);
            }
            if rub > 0.05 {
                let through = rub * (0.12 + 0.88 * sm(0.40, 0.66, place)) + (fbm3(o, 0.075, 2, seed + 6) - 0.5) * 1.1;
                best = best.max(sm(0.36, 0.52, through) * left);
            }
        }
        (best * ink * 1.9).max(below).min(1.0) * upright
    }
    /// Works out where the leaks of one copy of the layer start. Call it for every copy before the bake:
    /// the bake takes no lock, and this work runs on all threads, so no lock may be held around it.
    pub fn plan(&mut self, amount: f32, seed: u64) {
        if self.scans.is_some() {
            let runs = self.find_leaks(amount, seed);
            self.leaks.insert((seed, amount.to_bits()), runs);
        }
    }


    /// Two or three leaks on each upright side, each from a chip or a bolt: where rust is, with
    /// surface below it, away from the outer edges. The heaviest rust sends the strong one.
    fn find_leaks(&self, amount: f32, seed: u64) -> Vec<Run> {
        let side = |n: V| if n[1].abs() > 0.45 { None } else if n[2].abs() >= n[0].abs() { Some(if n[2] > 0.0 { 0 } else { 1 }) } else { Some(if n[0] > 0.0 { 2 } else { 3 }) };
        let mut area = [0.0f32; 4];
        let faces: Vec<([V; 3], V, usize)> = (0..self.body.t.len()).filter_map(|t| {
            let c = self.body.corners(t);
            let x = cross(sub(c[1], c[0]), sub(c[2], c[0]));
            let n = norm(x);
            let s = side(n)?;
            area[s] += dot(x, x).sqrt() * 0.5;
            Some((c, n, s))
        }).collect();
        // spots on a lattice fixed in the world, not in the triangles, or a strip cut in two or filed
        // in another order would start its streaks elsewhere
        let step = (area.iter().sum::<f32>() / 40_000.0).sqrt().max(0.004);
        // in whole quarter powers of two, so that rounding in the sum of the areas moves nothing
        let step = (step.log2() * 4.0).round().exp2().powf(0.25);
        let mut spots = BTreeMap::new();
        for (c, n, s) in faces {
            let (x, z) = if s < 2 { (0, 2) } else { (2, 0) };
            let flat = c.map(|p| [p[x] / step - 0.5, p[1] / step - 0.5]);
            let (e, f) = ([flat[1][0] - flat[0][0], flat[1][1] - flat[0][1]], [flat[2][0] - flat[0][0], flat[2][1] - flat[0][1]]);
            let den = e[0] * f[1] - f[0] * e[1];
            if den.abs() < 1e-9 {
                continue;
            }
            let span = |k: usize| {
                let v = flat.map(|p| p[k]);
                (v[0].min(v[1]).min(v[2]).floor() as i32, v[0].max(v[1]).max(v[2]).ceil() as i32)
            };
            let ((i0, i1), (j0, j1)) = (span(0), span(1));
            for i in i0..=i1 {
                for j in j0..=j1 {
                    let (dx, dy) = (i as f32 - flat[0][0], j as f32 - flat[0][1]);
                    let (u, v) = ((dx * f[1] - f[0] * dy) / den, (e[0] * dy - dx * e[1]) / den);
                    if u < -1e-4 || v < -1e-4 || u + v > 1.0 + 1e-4 {
                        continue;
                    }
                    let p = add(c[0], add(scale(sub(c[1], c[0]), u), scale(sub(c[2], c[0]), v)));
                    spots.entry((s, j, i, (p[z] / step).round() as i32)).or_insert((p, n, s));
                }
            }
        }
        let points: Vec<(V, V, usize)> = spots.into_values().collect();
        let rusty: Vec<(V, V, usize)> = points.into_par_iter().filter(|(p, n, _)| {
            self.edges.near(*p) < 0.05
                && self.used(At::single(*p), *n, amount, amount, 1.0, 0.0, 0.0, seed, None, Some(PLAN)).is_some_and(|u| u.gone > 0.9 && u.bare < 0.5)
        }).collect();
        let cell = |p: V| p.map(|x| (x / 0.012).floor() as i32);
        let mut mass: HashMap<([i32; 3], usize), (u32, V, V)> = HashMap::new();
        for (p, n, s) in rusty {
            let e = mass.entry((cell(p), s)).or_insert((0, p, n));
            e.0 += 1;
            if p[1] < e.1[1] {
                e.1 = p;
            }
        }
        let mut all: Vec<(f32, V, V, usize, f32)> = mass.iter().filter_map(|(&(c, s), &(_, p, n))| {
            let near: u32 = (0..27).filter_map(|i| mass.get(&([c[0] + i % 3 - 1, c[1] + i / 3 % 3 - 1, c[2] + i / 9 - 1], s))).map(|e| e.0).sum();
            // how far the side goes on below
            let room = (1..=20).map(|k| k as f32 * 0.018).take_while(|d| self.body.on([p[0], p[1] - d, p[2]], 0.004, n).is_some()).last()?;
            let wide = [-0.035f32, 0.035].into_iter().all(|x| self.body.on(add(p, scale(norm([n[2], 0.0, -n[0]]), x)), 0.004, n).is_some());
            let high = self.body.on(p, 0.004, n).map_or(f32::MAX, |t| self.groups[self.group[t] as usize].high);
            let score = (near as f32).min(60.0) * room.min(0.3) * (0.6 + 0.8 * rnd(seed ^ ((c[0] as u64) << 40) ^ ((c[1] as u64) << 20) ^ c[2] as u64, 3));
            (room > 0.05 && wide && p[1] < high - 0.04).then_some((score, p, n, s, room))
        }).collect();
        all.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1[0].total_cmp(&b.1[0])).then(a.1[1].total_cmp(&b.1[1])).then(a.1[2].total_cmp(&b.1[2])));
        const KIND: [(f32, f32, f32); 3] = [(0.062, 0.27, 1.0), (0.032, 0.24, 0.75), (0.022, 0.17, 0.62)];
        let mut runs: Vec<Run> = Vec::new();
        for s in 0..4 {
            let count = ((area[s] * 8.0).round() as usize).min(3);
            let mut mine: Vec<Run> = Vec::new();
            for &(_, p, n, _, room) in all.iter().filter(|c| c.3 == s) {
                if mine.len() >= count {
                    break;
                }
                let across = norm([n[2], 0.0, -n[0]]);
                if mine.iter().any(|r| dot(sub(p, r.at), across).abs() < 0.11) {
                    continue;
                }
                let (wide, long, ink) = KIND[mine.len()];
                mine.push(Run { at: p, n, wide, long: long.min(room + 0.02), ink, turn: rnd(seed, 40 + mine.len() as u64) });
            }
            runs.extend(mine);
        }
        runs
    }

    /// `usual` and `touch` say how much this place is used, 0 to 1; `a` is the amount for all,
    /// `amount` the same before what the material takes of it. `joint` is how boxed in it is, 0 to 1.
    pub fn at(&self, at: At<'_>, n: V, amount: f32, a: f32, usual: f32, touch: f32, joint: f32, seed: u64) -> Option<Use> {
        let leaks = self.scans.as_ref().map(|_| {
            let known = self.leaks.get(&(seed, amount.to_bits()));
            debug_assert!(known.is_some(), "leaks not planned");
            known.map_or(&[][..], Vec::as_slice)
        });
        self.used(at, n, amount, a, usual, touch, joint, seed, leaks, None)
    }

    /// Without `leaks` the scans are left out.
    #[allow(clippy::too_many_arguments)]
    fn used(&self, at: At<'_>, n: V, _amount: f32, a: f32, usual: f32, touch: f32, joint: f32, seed: u64, leaks: Option<&[Run]>, texel: Option<f32>) -> Option<Use> {
        let p = at.p;
        let t = self.body.on(p, 0.01, n)?;
        let px = texel.unwrap_or_else(|| if self.half.get(t).copied().unwrap_or(false) { self.half_px } else { self.px });
        let g = &self.groups[self.group[t] as usize];
        // what lies on the outside of the whole thing gets hit, what lies within does not
        let deep = self.ways.iter().zip(&g.far).filter(|(w, _)| dot(n, **w) > 0.55).map(|(w, f)| f - dot(p, *w)).fold(g.size, f32::min);
        let open = 1.0 - sm(0.015, 0.16, deep / g.size);
        // the outermost line is what drags along walls and the ground
        let crest = 1.0 - sm(0.002, 0.02, deep / g.size);
        let low = 1.0 - sm(0.0, 0.3, (p[1] - g.low) / (g.high - g.low).max(1e-4));
        let edge = self.edges.near(p).max(0.0);
        let bulge = self.bulge[t];
        let stands = edge.max(bulge * 0.62);
        // hands find what stands out at the height of a hand, on anything tall enough to have one
        let tall = g.high - g.low;
        let hand_at = (p[1] - g.low - (tall * 0.8).min(1.05)) / (tall * 0.16).clamp(0.05, 0.16);
        let touch = touch.max(0.28 * usual * stands * sm(0.55, 0.9, tall) * (-hand_at * hand_at).exp());

        // use comes in places: one end of a rail is battered, the other is not
        let where_ = at.field(0.12, 3, seed);
        let place = sm(0.40, 0.66, where_);
        let cloud = at.field(0.19, 3, seed + 1) - 0.5;
        let mid = at.field(0.021, 3, seed + 2) - 0.5;
        let fine = at.field(0.0045, 3, seed + 3) - 0.5;
        // the one fine pattern, from 2 mm down to a texel: color, shine, relief and every ragged edge
        let skin = grain(p, 0.0022, 0.70, px, seed + 13);
        let grit = skin.v * 0.106;
        // one blow leaves a few marks close together
        let big = at.field(0.045, 4, seed + 5);
        let blow = 0.04 + 2.1 * sm(0.57, 0.69, big);
        // and use rubs a whole stretch of a rail, not flecks all along it
        let stretch = at.field(0.075, 2, seed + 6) - 0.5;
        let hit = usual * a * (0.25 + 0.75 * open) * (0.12 + 0.88 * place) * (1.0 + 0.6 * low);
        let hand = touch * a;

        // the field: edges, joints and the damp foot, each on its own and together more
        let creep = self.creep.near(p).max(0.0).powf(2.4).max(self.joints.near(p).max(0.0).powi(2) * 0.9);
        let foot = (1.0 - (p[1] - g.low) / (0.3 * tall).clamp(1e-4, 0.35)).max(0.0).powi(2) * 0.42;
        let cause = 1.0 - (1.0 - creep) * (1.0 - joint * 0.85) * (1.0 - foot) * (1.0 - bulge * crest * 0.25);
        let rough_ = mid * 0.85 + fine * 0.55;
        let mut field = (Self::attack(cause, a, where_, big) + rough_) * usual * (1.0 - 0.8 * touch);

        // knocks
        let faces = edge.max(bulge * 0.62 * (0.1 + 0.9 * crest));
        let much = ((faces * hit * 1.9 + hand * 0.3) * blow).min(0.9);
        let mut inside = f32::MIN;
        let mut from = [0.0; 3];
        let mut wide = 0.0f32;
        let mut mark = 0.0f32;
        // how fast the field climbs across the edge of what set it, from its own size, per meter
        let mut rate = 90.0f32;
        let mut steepest = 0.0f32;
        let mut new = 0.0f32;
        let blur = (px * 0.7).max(1e-5);
        for (k, cell) in KNOCKS.into_iter().enumerate() {
            let chance = much * [0.42, 0.36, 0.26][k];
            if cell * 0.3 < px || chance < 0.002 {
                continue;
            }
            round(p, cell, seed ^ (0xC1 + k as u64), |d, h| {
                let left = 1.0 - rnd(h, 5) / chance;
                if left <= 0.0 {
                    return;
                }
                // from a round dent to a drag five times as long as it is wide; it dwindles where fewer
                // are due, and is never cut off
                let drag = 1.2 + 3.8 * rnd(h, 9).powi(2);
                let r = cell * (0.10 + 0.24 * rnd(h, 6).powf(2.2)) / drag.sqrt() * sm(0.0, 0.3, left);
                let along = dot(d, way(h, 7));
                let off = (dot(d, d) - (1.0 - 1.0 / (drag * drag)) * along * along).max(0.0).sqrt();
                if off > r * 1.8 + 0.0075 {
                    return;
                }
                let ragged = 1.0 + (fbm3(p, (r * 0.9).max(1e-4), 3, seed + 11) - 0.5) * 1.9;
                let s = r * ragged - off;
                // a fresh knock is sharp, an old one has a wide stain
                let age = rnd(h, 12);
                let wide_ = lerp(0.0028, 0.016f32.min(cell), age * age);
                if RUST + s / wide_ > mark {
                    (mark, steepest) = (RUST + s / wide_, 1.0 / wide_);
                }
                if age < 0.05 {
                    new = new.max(sm(0.0, blur * 2.0, s));
                }
                if s > inside {
                    inside = s;
                    from = d;
                    wide = r;
                }
            });
        }
        // old spots of all sizes on open faces
        for (k, (cell, _)) in OLD.into_iter().enumerate() {
            if cell * 0.2 < px || a * usual < 0.02 {
                continue;
            }
            let home = p.map(|x| (x / cell).floor());
            for i in 0..27 {
                let q = [home[0] + (i % 3) as f32 - 1.0, home[1] + (i / 3 % 3) as f32 - 1.0, home[2] + (i / 9) as f32 - 1.0];
                let away = |s: V| dot(sub(p, s), sub(p, s)).sqrt();
                if let Some(s) = self.old(q, k, a, seed, away) {
                    let r = s.r * usual * (1.0 - 0.9 * touch);
                    let ragged = 1.0 + (fbm3(p, (s.r * 0.9).max(1e-4), 3, seed + 11) - 0.5) * 1.9;
                    let d = sub(p, s.at);
                    let along = dot(d, s.way);
                    let off = (dot(d, d) - (1.0 - 1.0 / (s.drag * s.drag)) * along * along).max(0.0).sqrt();
                    let deep = r * ragged - off;
                    // a new one is sharp, and has no stain round it yet
                    let wide_ = if s.new { 0.0012 } else { soft(s.r) };
                    if s.new {
                        new = new.max(sm(0.0, blur * 2.0, deep));
                    }
                    if RUST + deep / wide_ > mark {
                        (mark, steepest) = (RUST + deep / wide_, 1.0 / wide_);
                    }
                }
            }
        }
        let knock = sm(-blur, blur, inside);
        if mark > field {
            rate = steepest.max(rate);
        }
        field = field.max(mark.min(RUST + 0.6));
        let bruise = sm(-(wide * 0.45).min(0.0016) - blur, -blur * 0.5, inside) * (1.0 - knock);

        // rubbed through: a broken bright line along edges, and patches under hands
        let line = sm(0.55, 1.0, edge) * (0.35 + 0.65 * open) * (0.3 + 0.7 * place) * usual * a * 2.1;
        let press = line.max(bulge * crest * hit * 1.35);
        let through = press + stretch * 1.1 + mid * 0.2 + fine * 0.6;
        let rubbed = sm(0.52, 0.58, through) * sm(0.04, 0.12, press);
        let thin = sm(0.26, 0.54, through) * sm(0.04, 0.12, press) * (1.0 - rubbed);

        // scratches: where a flat sheet through the mark meets the surface
        let mut scratch = 0.0f32;
        let chance = usual * a * open * (0.34 + 0.12 * stands + 0.10 * low) + hand * 0.4;
        if chance > 0.002 {
            round(p, SCRATCH, seed ^ 0xD7, |d, h| {
                if rnd(h, 5) >= chance {
                    return;
                }
                let half = SCRATCH * (0.10 + 0.32 * rnd(h, 6).powi(2));
                let far = dot(d, d).sqrt();
                if far > half {
                    return;
                }
                let m = way(h, 7);
                let lean = dot(m, n);
                let flat = (1.0 - lean * lean).sqrt();
                if flat < 0.5 {
                    return;
                }
                let wide = 0.0002 + 0.00035 * rnd(h, 9);
                let off = dot(d, m).abs() / flat;
                let ink = (wide / px.max(1e-6)).min(1.0) * (1.0 - sm(wide, wide + px, off));
                scratch = scratch.max(ink * (0.18 + 0.82 * rnd(h, 13).powi(3)) * (1.0 - sm(0.5, 1.0, far / half)));
            });
            scratch *= sm(0.36, 0.52, fine + 0.5);
        }

        // where nothing rubs any more it has gone brown
        field = field.max(rubbed * (RUST + 0.2)).max(thin * 0.8);

        // rust eats in from the real edges, as far as the wear says: wide and uneven, tongues reaching in,
        // islands of paint left behind, and only a thin broken line where the wear is light
        let bite = a * usual.min(1.0) * (1.0 - 0.8 * touch);
        let into = |p: V| (1.0 - self.creep.near(p)) * CREEP;
        let reach = 0.0007 + 0.027 * bite * bite * bite;
        let de = into(p);
        if bite > 0.02 && de < (reach * 2.6 + 0.004).min(CREEP - 0.001) {
            let tongue = at.field(0.012, 3, seed + 32);
            let wide = (0.85 + 1.8 * (at.field(0.055, 2, seed + 31) - 0.5) + 1.9 * sm(0.52, 0.72, tongue) - 1.2 * (0.5 - tongue).max(0.0)).clamp(0.4, 2.6);
            let light = 1.0 - sm(0.2, 0.45, bite);
            let mut s = reach * wide - de + (mid * 0.006 + fine * 0.005 + grit * 0.016) * (reach / 0.004).min(1.0);
            // on the edge itself it does not stop, unless the wear is light
            s = s.max((1.0 - light) * (reach * 0.5).min(0.0022) - de);
            s -= light * reach * 2.5 * sm(-0.04, 0.05, at.field(0.02, 2, seed + 34) - 0.5);
            if de > 0.0025 {
                s = s.min((0.62 - at.field(0.007, 3, seed + 33)) * 0.02);
            }
            let eaten = (RUST + s / 0.006).min(RUST + 0.6);
            if eaten > field {
                field = eaten;
                // the ragged part is about twice as steep as the distance itself
                rate = 2.8 / 0.006;
                // the edge is where rust is oldest: no clean metal there
                new *= 1.0 - sm(-0.001, 0.001, s);
            }
        }

        // the film breaks along the borders of flakes
        let (mut f, mut next, mut lift) = (field, field, None);
        if field > 0.6 && field < 1.5 {
            let bend = [mid + fine, fine + grit, mid - grit].map(|x| x * 0.007);
            let k = flake(add(p, bend), seed ^ 0xE3);
            let loose = 0.42 * sm(0.6, 0.85, field);
            (f, next) = (field + (k.own - 0.5) * loose, field + (k.next - 0.5) * loose);
            // some flakes at the rim of a patch went only lately: paint meets metal with no rust
            new = new.max(sm(0.95, 0.96, k.own) * (1.0 - sm(RUST + 0.02, RUST + 0.16, field)) * sm(0.0, 0.0006, k.border));
            lift = Some(k);
        }
        let f = f + grit * 0.25;
        let relief = scale(skin.relief, 0.064);
        let relief = sub(relief, scale(n, dot(relief, n)));
        // hands wear the side they close round first, thinner and thinner, and leave a few islands
        let (s, c) = (rnd(seed, 21) * std::f32::consts::TAU).sin_cos();
        let grip = 0.5 + 0.5 * (n[0] * s + n[2] * c);
        let worn = hand * (0.62 + 1.0 * grip) + (stretch * 0.9 + mid * 1.0 + fine * 0.8 + grit * 1.1) * (hand * 2.5).min(1.0);
        let polish = sm(0.50, 0.74, worn);
        // where paint is gone, and nothing else: the height and the slopes of the edge come later,
        // from this mask. A flake's border is a jump of the field, softened by the true distance to it
        let w = px.max(1e-4);
        let soft_ = (w * rate).clamp(0.02, 0.25);
        let mut gone = sm(RUST - soft_, RUST + soft_, f);
        if let Some(k) = lift.as_ref().filter(|k| k.border < w && (f > RUST) != (next + grit * 0.25 > RUST)) {
            gone = sm(-w, w, if f > RUST { k.border } else { -k.border });
        }
        let gone = gone.max(polish);
        // longer stretches stand up and others lie flat
        let lift = if gone < 1.0 { 0.05 + 0.95 * sm(-0.035, 0.035, at.field(0.016, 2, seed + 63) - 0.5 + fine * 0.12) } else { 0.0 };
        if at.mask_only {
            return Some(Use { gone, lift, ..Use::default() });
        }
        let mottle = at.field(0.010, 3, seed + 15) - 0.5;
        // the stain round old rust breaks up in the same grain, and is missing along some of the rim
        let along = 0.12 + 0.88 * sm(-0.10, 0.08, mottle + (where_ - 0.5) * 0.6);
        let stain = (sm(STAIN, RUST, f) * (0.74 + mid * 1.2 + fine * 1.8 + grit * 3.4).clamp(0.05, 1.0) * along).max(gone);
        // clean metal only well inside a fresh mark: on its rim, or in a mark a texel or two wide, it
        // would turn up as white single texels
        let inner = sm(RUST + 0.03, RUST + 0.12, f);
        let bare = polish.max(new * inner * gone).min(gone);
        let depth = f - RUST;
        let rub = bulge * crest * usual * a * (0.25 + 0.75 * open) * (1.0 + 0.6 * low) * 1.35 * (1.0 - touch);
        let run = if gone >= 1.0 || self.scans.is_some() { 0.0 } else { self.runs(at, n, a, rub, g.high, seed) * (0.82 + mid * 0.7 + fine * 0.7 + skin.tooth * 0.09 + (at.project(Projection::Run(0.02), 0.0016, 2, seed + 17) - 0.5) * 1.3).clamp(0.08, 1.1) * usual * (1.0 - touch).max(0.0) * a.powf(0.35) };
        let mut shade = 0.0f32;
        // old paint cracks where rust works under it
        let loose = sm(0.45, 0.85, f) * (1.0 - gone);
        if loose > 0.01 {
            // askew and bent, or the grid of the noise would show as straight lines
            let q = [p[0] + p[1] * 0.31 + mid * 0.012, (p[1] - p[0] * 0.27 + p[2] * 0.22) * 0.4 + fine * 0.006, p[2] - p[1] * 0.24 + grit * 0.008];
            let split = (fbm3(q, 0.0052, 3, seed + 16) - 0.5).abs();
            shade = shade.max(0.85 * (1.0 - sm(0.006, 0.020, split)) * loose * sm(-0.02, 0.07, mid + fine * 0.5));
        }
        // one grain, one relief: hardly there on sound paint, blistered where it is stained, pits and
        // crust in rust, nearly smooth again where hands go
        let bumps = if self.scans.is_some() { 0.00009 } else { 0.00022 };
        let height = lerp(bumps * a * usual + 0.0006 * stain * (1.0 - gone), 0.0012 * (1.0 - 0.65 * bare / gone.max(1e-3)), gone) * (1.0 - 0.85 * polish);
        let mut tilt = scale(relief, -height).map(|x| x.clamp(-0.45, 0.45));
        // no steeper than one texel can carry: a steeper one glints as a white block under a low sun
        let steep = dot(tilt, tilt).sqrt();
        if steep > STEEP {
            tilt = scale(tilt, STEEP / steep);
        }
        let lean = tilt;
        let (mut leak, mut heart, mut halo, mut dust, mut hair) = (0.0, 0.0, 0.0, 0.0, 0.0);
        if let (Some(scans), Some(leaks)) = (&self.scans, leaks) {
            let use_ = usual * (1.0 - touch).max(0.0) * sm(0.0, 0.4, a);
            // the fine grain of our own over the shapes of the scans, which would be soft alone
            let tooth = (1.0 + skin.tooth * 0.22 + fine * 0.9 + grit * 1.6).clamp(0.35, 1.45);
            (leak, heart) = scans.leak(p, n, leaks, seed);
            (leak, heart) = (leak * tooth * use_, heart * tooth * use_);
            if gone < 1.0 {
                let wide = 0.0025 + 0.0045 * sm(-0.2, 0.2, mid + cloud);
                let ragged = fine * 0.006 + grit * 0.016;
                let some = sm(-0.05, 0.08, at.field(0.03, 2, seed + 19) - 0.5);
                halo = (1.0 - sm(0.0, wide, ragged - inside * if from[1] < 0.0 { 0.6 } else { 1.0 })) * some;
                for (k, (cell, _)) in OLD.into_iter().enumerate().take(3) {
                    let home = p.map(|x| (x / cell).floor());
                    for i in 0..27 {
                        let q = [home[0] + (i % 3) as f32 - 1.0, home[1] + (i / 3 % 3) as f32 - 1.0, home[2] + (i / 9) as f32 - 1.0];
                        let away = |s: V| dot(sub(p, s), sub(p, s)).sqrt();
                        if let Some(s) = self.old(q, k, a, seed, |s| away(s) - wide).filter(|s| s.wet > 0.45) {
                            // round, and never wider than the cells looked through, or it would be cut square
                            let r = s.r * usual * (1.0 - 0.9 * touch) * 1.2;
                            let wide = wide.min(cell - r).max(1e-4);
                            let mut d = sub(p, s.at);
                            d[1] *= if d[1] < 0.0 { 0.6 } else { 1.0 };
                            let gap = dot(d, d).sqrt() - r + ragged;
                            halo = halo.max((1.0 - sm(0.0, wide, gap)) * sm(0.0006, 0.004, s.r));
                        }
                    }
                }
                halo = (halo.max(sm(0.72, 1.0, field + fine * 0.3 + grit) * 0.8) * (0.8 + mid * 0.9 + fine * 1.1 + grit * 1.5).clamp(0.0, 1.2) * use_).min(1.0);
            }
            let foot = 1.0 - sm(0.0, 0.3, (p[1] - g.low) / tall.max(1e-4));
            dust = (scans.dust(p, n, seed) + fine * 0.6 + grit * 0.6 + foot * 0.28 * (0.5 + place)) * (1.0 + skin.tooth * 0.14 + fine * 0.5) * use_;
            hair = scans.hair(p, n, seed) * use_;
        }
        Some(Use {
            leak: leak.clamp(0.0, 1.0),
            heart: heart.clamp(0.0, 1.0),
            halo,
            dust: dust.clamp(-1.0, 1.0),
            hair,
            stain,
            gone,
            bare,
            core: (sm(0.5, 0.62, depth + mid * 0.7 + fine * 0.9) * gone).max(bare),
            // rust lies in patches of a few millimetres, soft into each other, with the fine grain on
            // top: near black, and orange, on a brown ground
            deep: sm(0.048, 0.118, at.field(0.006, 3, seed + 40) - 0.5 + fine * 0.10 + grit * 0.35 + skin.tooth * 0.012 + depth * 0.02),
            ember: sm(-0.002, 0.068, at.field(0.0075, 3, seed + 41) - 0.5 + fine * 0.10 + grit * 0.35 + skin.tooth * 0.012),
            pit: sm(0.03, 0.17, -grit),
            shade,
            thin: sm(0.16, 0.62, worn) * (0.55 + mid * 1.5 + fine * 2.0 + grit * 4.0).clamp(0.0, 1.0) * (1.0 - polish),
            run,
            polish,
            pale: (bruise * 0.2).max(thin * 0.5).max(scratch).clamp(0.0, 1.0),
            lift,
            sheen: sm(0.02, 0.4, hand + (hit * stands) * 0.4),
            // sun and dust: slow and uneven, more of it near the foot, and no one size that could show
            chalk: a * a * (0.42 + cloud * 2.4 + (where_ - 0.5) * 1.4 + (big - 0.5) * 0.9 + mid * 0.1 + 0.35 * low * sm(0.40, 0.62, big) + skin.tooth * 0.10).clamp(0.0, 1.0) * usual,
            cloud: (cloud * 0.5 + skin.tooth * 0.10 + (at.field(0.065, 3, seed + 7) - 0.5) * 0.6) * usual.max(touch) * a,
            grain: skin.tooth * 0.045 * a * a * usual.max(touch),
            speck: sm(0.17, 0.23, grit * 0.9 + mid * 0.25) * a * usual,
            lean,
        })
    }
}

/// Dull, dark and not metal: rubber, which has no paint to lose. It starts early, since at the rim of a
/// part the last texels are a mix of the rubber and the paint under it.
fn rubber(c: V, rough: f32) -> f32 {
    let most = c[0].max(c[1]).max(c[2]);
    sm(0.56, 0.65, rough) * (1.0 - sm(0.17, 0.22, most))
}

impl Use {
    /// How much of this a place takes: bare metal and rubber none, lettering little.
    pub fn takes(c: V, rough: f32, metal: f32, letters: f32) -> f32 {
        (1.0 - sm(0.3, 0.6, metal)) * (1.0 - rubber(c, rough)) * (1.0 - 0.8 * letters)
    }

    /// Color, roughness and metal share after it. `under` is what lies below the paint; without it
    /// there is steel, which rusts. Wood and plaster only get dirty.
    pub fn show(&self, c: V, rough: f32, metal: f32, under: Option<V>, grain: f32) -> (V, f32, f32) {
        let grain = 0.86 + 0.28 * grain;
        let gray = c[0] * 0.3 + c[1] * 0.5 + c[2] * 0.2;
        let faded = c.map(|x| lerp(x, gray, 0.16) * 0.86 + 0.095);
        let c = lerp3(c, faded, self.chalk * 0.50);
        let light = c.map(|x| (x * 1.28 + 0.075).min(1.0));
        let c = lerp3(c, light, self.pale * 0.75);
        let rough = (rough + self.cloud * 0.42 + self.chalk * 0.16 - 0.10 * self.sheen + 0.12 * self.pale).clamp(0.12, 1.0);
        // paint worn thin lets the dark ground through
        let c = lerp3(c, [0, 1, 2].map(|k| c[k] * 0.50 + [0.20, 0.165, 0.125][k]), self.thin * 0.7);
        let rough = lerp(rough, 0.34, self.thin * 0.6);
        // the same grain in the tint of the paint, and dirt that sits in it
        let c = c.map(|x| (x * (1.0 + 1.3 * self.grain)).clamp(0.0, 1.0));
        let c = lerp3(c, [0, 1, 2].map(|k| c[k] * 0.35 + [0.20, 0.155, 0.11][k]), self.speck * 0.7);
        // of what is bare here, how much is clean
        let clean = self.bare / self.gone.max(1e-3);
        // stained paint is still paint: its own color, darker and browner
        let old = lerp3(lerp3([0.345, 0.202, 0.130], [0.490, 0.295, 0.165], self.ember), [0.215, 0.130, 0.102], self.deep);
        let (tint, wash, below, r) = match under {
            None => ([0.78, 0.62, 0.42], [0.36, 0.215, 0.125], {
                // steel has pits and dark specks too, and shines only where hands go
                let hand = self.polish / self.gone.max(1e-3);
                let steel = lerp3([0.34, 0.33, 0.32], [0.60, 0.58, 0.545], hand).map(|x| x * (1.0 - (0.62 - 0.22 * hand) * self.pit) * (0.82 + 0.3 * (1.0 - self.deep)));
                // and what sits in its pits is brown
                let steel = lerp3(steel, [0.30, 0.225, 0.17], (0.55 * self.pit + 0.35 * sm(0.45, 1.0, self.deep)) * hand);
                lerp3(old.map(|x| x * (1.0 - 0.22 * self.pit)), steel, clean)
            }, lerp(0.79 + 0.10 * self.ember * (1.0 - self.deep) - 0.12 * self.deep + 0.06 * self.pit, lerp(0.52, 0.30, self.polish) + 0.25 * self.pit + 0.08 * self.deep, clean)),
            Some(u) => ([0.80, 0.76, 0.70], u.map(|x| x * 0.32 + 0.03), lerp3([0, 1, 2].map(|k| u[k] * [0.66, 0.62, 0.57][k]), u, self.core), lerp(0.88, 0.72, self.core)),
        };
        let dirty = (self.stain - self.bare).max(0.0);
        let c = lerp3(c, [0, 1, 2].map(|k| c[k] * tint[k] + wash[k] * 0.16), dirty * dirty.sqrt() * 0.95);
        // rust that crept into the paint: ochre, brown and orange by the same grain as the rust itself
        let c = if under.is_some() { c } else {
            let ochre = lerp3(lerp3([0.50, 0.34, 0.18], [0.35, 0.20, 0.12], self.deep), [0.58, 0.32, 0.14], self.ember * 0.7);
            lerp3(c, ochre, (dirty * 0.9).min(0.82))
        };
        // a run tints the paint first and only then covers it, or on pale paint it would turn gray
        let wet = (self.run * if under.is_some() { 0.45 } else { 1.05 }).min(0.86);
        let c = if under.is_some() { c } else { lerp3(c, [c[0] * 0.95, c[1] * 0.66, c[2] * 0.40], (wet * 1.6).min(1.0)) };
        let c = lerp3(c, wash, wet * if under.is_some() { 1.0 } else { 0.7 });
        // dust lies pale and dull on the paint, damp leaves it darker and shinier
        // by the same measure either way, so that over a face it comes to nothing
        let pale_dust = [0.44, 0.47, 0.34];
        let c = [0, 1, 2].map(|k| (c[k] + if self.dust > 0.0 { pale_dust[k] - c[k] } else { (pale_dust[k] - c[k]).abs() } * self.dust * 0.19).clamp(0.0, 1.0));
        let c = c.map(|x| (x * (1.0 + 1.8 * self.grain * self.dust.abs().min(1.0))).clamp(0.0, 1.0));
        let c = lerp3(c, c.map(|x| (x * 1.3 + 0.09).min(1.0)), self.hair * 0.22);
        // the soft orange round rust, and what leaked out of it; wood and plaster have neither
        let iron = if under.is_some() { 0.0 } else { 1.0 };
        let c = lerp3(c, [0.48, 0.28, 0.10], (self.halo * 0.68).min(0.65) * iron);
        let c = lerp3(c, [0.43, 0.32, 0.17], (self.leak * 0.62).min(0.62) * iron);
        let c = lerp3(c, [0.40, 0.28, 0.13], self.heart * 0.28 * iron);
        let c = c.map(|x| x * (1.0 - 0.55 * self.shade * (1.0 - self.gone)));
        // a hairline of the film's own pale side; its thickness is shown by the relief, not by paint
        let rough = lerp(rough, 0.8, dirty.max(self.run) * 0.7);
        let rough = lerp(rough + 0.14 * self.dust, 0.78, self.leak.max(self.halo * 0.5) * iron);
        let rough = (rough - 0.24 * self.hair).clamp(0.08, 1.0);
        let below = scale(below, grain * (1.0 - 0.7 * self.shade));
        let m = if under.is_some() { 0.0 } else { clean * (0.92 - 0.35 * self.pit) };
        // a steep broken edge is matte: glossy, it mirrors the sun as a white block one texel wide
        let tip = sm(0.12, 0.45, dot(self.lean, self.lean).sqrt());
        (lerp3(c, below, self.gone), lerp(lerp(rough, r, self.gone), 0.9, tip), lerp(metal, m, self.gone * (1.0 - tip)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_half_density_island_is_told_its_own_texel_size() {
        let mut m = plate();
        // every triangle one square of the picture, the first of them half as large and marked
        m.uvs = vec![[0.0; 2]; m.positions.len()];
        m.mat_slots = vec![0; m.indices.len()];
        for (i, t) in m.indices.clone().iter().enumerate() {
            let [a, b, c] = t.map(|v| m.positions[v as usize]);
            let x = cross(sub(b, a), sub(c, a));
            let side = dot(x, x).sqrt().sqrt() * if i < 2 { 0.5 } else { 1.0 };
            let base = m.positions.len() as u32;
            for (k, v) in t.iter().enumerate() {
                m.positions.push(m.positions[*v as usize]);
                m.normals.push(m.normals[*v as usize]);
                m.uvs.push([[0.0, 0.0], [side, 0.0], [0.0, side]][k]);
            }
            m.indices[i] = [base, base + 1, base + 2];
            if i < 2 {
                m.mat_slots[i] = HALF_SLOT;
            }
        }
        let mut w = plain(&m, 0.001);
        w.texels(&m, 4096);
        assert_eq!(w.half.iter().filter(|h| **h).count(), 2);
        assert!((w.half_px / w.px - 2.0).abs() < 1e-3, "{} {}", w.px, w.half_px);
    }

    #[test]
    fn metal_and_rubber_take_no_knocks() {
        assert_eq!(Use::takes([0.5; 3], 0.35, 1.0, 0.0), 0.0);
        assert_eq!(Use::takes([0.11; 3], 0.8, 0.0, 0.0), 0.0);
        // rubber over satin paint, half mixed at the rim of a grip
        assert!(Use::takes([0.02; 3], 0.64, 0.0, 0.0) < 0.1);
        // dull paint is still paint
        assert_eq!(Use::takes([0.6, 0.2, 0.1], 0.85, 0.0, 0.0), 1.0);
        assert_eq!(Use::takes([0.15; 3], 0.42, 0.0, 0.0), 1.0);
        assert!(Use::takes([0.9; 3], 0.42, 0.0, 1.0) < 0.25);
    }

    /// Without the scans of whatever library this machine has.
    fn plain(m: &MeshData, px: f32) -> Worn {
        let mut w = Worn::new(m, px);
        w.scans = None;
        w
    }

    fn quad(m: &mut MeshData, p: [V; 4], n: [V; 4]) {
        let i = m.positions.len() as u32;
        m.positions.extend(p);
        m.normals.extend(n);
        m.uvs.extend([[0.0; 2]; 4]);
        m.indices.extend([[i, i + 1, i + 2], [i, i + 2, i + 3]]);
    }

    /// A flat plate 0.6 m wide and 20 mm thick, facing up.
    fn plate() -> MeshData {
        let mut m = MeshData::default();
        for k in 0..3 {
            for s in [-1.0f32, 1.0] {
                let half = [0.3, 0.01, 0.3];
                let at = |a: f32, b: f32| {
                    let mut p = [0.0; 3];
                    (p[k], p[(k + 1) % 3], p[(k + 2) % 3]) = (s * half[k], a * half[(k + 1) % 3], s * b * half[(k + 2) % 3]);
                    p
                };
                let mut n = [0.0; 3];
                n[k] = s;
                quad(&mut m, [at(-1.0, -1.0), at(1.0, -1.0), at(1.0, 1.0), at(-1.0, 1.0)], [n; 4]);
            }
        }
        m
    }

    /// A smooth tube 32 mm across and 0.6 m long.
    fn tube() -> MeshData {
        let mut m = MeshData::default();
        let n = |i: u32| {
            let (s, c) = (i as f32 / 24.0 * std::f32::consts::TAU).sin_cos();
            [0.0, c, s]
        };
        for i in 0..24 {
            let (a, b) = (n(i), n(i + 1));
            let at = |n: V, x: f32| [x, n[1] * 0.016, n[2] * 0.016];
            quad(&mut m, [at(a, -0.3), at(b, -0.3), at(b, 0.3), at(a, 0.3)], [a, b, b, a]);
        }
        m
    }

    /// The share of paint gone over a 0.5 m strip along x, for points given by how far across.
    fn gone(m: &MeshData, usual: f32, touch: f32, spot: impl Fn(f32) -> (f32, f32, V)) -> f32 {
        let w = plain(m, 0.0004);
        let mut sum = 0.0;
        for i in 0..200 {
            for j in 0..100 {
                let (y, z, n) = spot(j as f32 / 100.0);
                let p = [i as f32 * 0.0025 - 0.25, y, z];
                sum += w.at(At::single(p), n, 0.5, 0.5, usual, touch, 0.0, 7).expect("on the surface").gone;
            }
        }
        sum / 20_000.0
    }

    /// The plate again, standing up: 0.6 m wide and high, its front at z = 0.01.
    fn standing() -> MeshData {
        let mut m = plate();
        for p in m.positions.iter_mut().chain(m.normals.iter_mut()) {
            *p = [p[0], p[2], p[1]];
        }
        for t in &mut m.indices {
            t.swap(1, 2);
        }
        m
    }

    #[test]
    fn streaks_do_not_depend_on_texels_or_on_how_the_triangles_lie() {
        let whole = standing();
        // every triangle cut in four, and filed backwards
        let mut cut = MeshData::default();
        for t in whole.indices.iter().rev() {
            let [a, b, c] = t.map(|i| whole.positions[i as usize]);
            let half = |x: V, y: V| [0, 1, 2].map(|k| (x[k] + y[k]) * 0.5);
            let (ab, bc, ca) = (half(a, b), half(b, c), half(c, a));
            for tri in [[ab, bc, ca], [a, ab, ca], [ab, b, bc], [ca, bc, c]] {
                let i = cut.positions.len() as u32;
                cut.positions.extend(tri);
                cut.normals.extend([whole.normals[t[0] as usize]; 3]);
                cut.uvs.extend([[0.0; 2]; 3]);
                cut.indices.push([i, i + 1, i + 2]);
            }
        }
        let starts = |m: &MeshData, size: f32| {
            let runs = plain(m, 0.6 / size).find_leaks(0.8, 7);
            runs.iter().map(|r| r.at.map(|x| (x * 1000.0).round() as i32)).collect::<Vec<_>>()
        };
        let first = starts(&whole, 1024.0);
        assert!(first.len() >= 2, "{first:?}");
        for (m, size) in [(&whole, 2048.0), (&whole, 4096.0), (&cut, 1024.0), (&cut, 4096.0)] {
            assert_eq!(starts(m, size), first, "at {size} texels");
        }
        // as with unseen(): every other face has half the texels
        for size in [1024.0, 2048.0, 4096.0] {
            let mut w = plain(&whole, 0.6 / size);
            w.half = (0..w.body.t.len()).map(|i| i % 2 == 0).collect();
            w.half_px = 1.2 / size;
            let runs = w.find_leaks(0.8, 7);
            let found: Vec<_> = runs.iter().map(|r| r.at.map(|x| (x * 1000.0).round() as i32)).collect();
            assert_eq!(found, first, "half density at {size} texels");
        }
    }

    #[test]
    fn the_edge_of_the_film_is_soft_over_a_few_texels() {
        let px = 0.0004;
        let w = plain(&plate(), px);
        let (mut edges, mut steps) = (0, 0);
        for line in 0..60 {
            let mut last = None;
            for i in 0..6000 {
                let p = [-0.3 + i as f32 * px * 0.25, 0.01, -0.29 + line as f32 * 0.003];
                let used = w.at(At::single(p), [0.0, 1.0, 0.0], 0.8, 0.8, 1.0, 0.0, 0.0, 7).expect("on the surface");
                let now = used.gone;
                if let Some(was) = last {
                    edges += usize::from((was < 0.5) != (now < 0.5));
                    steps += usize::from(f32::abs(now - was) > 0.6);
                }
                last = Some(now);
            }
        }
        assert!(edges > 20, "{edges} edges crossed");
        assert!(steps * 5 < edges, "{steps} hard steps in {edges} edges");
    }

    #[test]
    fn rust_eats_in_from_a_real_edge_as_far_as_the_wear_says() {
        let w = plain(&plate(), 0.0004);
        // the share of paint gone on the line this far in from the edge of the top face
        let gone = |a: f32, inset: f32| {
            let n = 1000;
            (0..n).map(|i| {
                let p = [i as f32 * 0.0005 - 0.25, 0.01, 0.3 - inset];
                w.at(At::single(p), [0.0, 1.0, 0.0], a, a, 1.0, 0.0, 0.0, 7).expect("on the surface").gone
            }).sum::<f32>() / n as f32
        };
        let (light, half, heavy) = (gone(0.2, 0.0002), gone(0.5, 0.0002), gone(0.8, 0.0002));
        let (near, far) = (gone(0.5, 0.008), gone(0.8, 0.008));
        let all = format!("light {light} half {half} heavy {heavy}; 8 mm in: half {near} heavy {far}");
        assert!(half > 0.9 && heavy > 0.95, "{all}");
        assert!(light > 0.05 && light < 0.7, "{all}");
        assert!(far > 0.4 && far > near + 0.2, "{all}");
    }

    #[test]
    fn many_threads_meeting_the_leaks_first_do_not_freeze() {
        // its own threads, so that a freeze here holds up no other test
        let pool = rayon::ThreadPoolBuilder::new().num_threads(8).build().expect("threads");
        let (done, finished) = std::sync::mpsc::channel();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(120);
        for round in 0..50u64 {
            let mut w = Worn::new(&standing(), 0.004);
            w.scans = Some(Scans::tiny());
            w.plan(0.8, 7);
            let w = std::sync::Arc::new(w);
            // one call starts the leak work and the rest come while it runs: a thread that waits for a
            // share of that work may pick one of them up
            for k in 0..65 {
                let (w, done) = (std::sync::Arc::clone(&w), done.clone());
                pool.spawn(move || {
                    w.at(At::single([k as f32 * 0.008 - 0.26, 0.0, 0.01]), [0.0, 0.0, 1.0], 0.8, 0.8, 1.0, 0.0, 0.0, 7);
                    done.send(()).ok();
                });
                if k == 0 {
                    std::thread::sleep(std::time::Duration::from_micros(200 * (round % 10)));
                }
            }
            for _ in 0..65 {
                let left = until.saturating_duration_since(std::time::Instant::now());
                assert!(finished.recv_timeout(left).is_ok(), "the bake froze or failed in round {round}");
            }
        }
    }


    #[test]
    fn metal_lies_in_rust_and_rust_in_a_stain_and_runs_go_down() {
        let w = plain(&standing(), 0.0004);
        let (mut under, mut over, mut seen) = (0.0, 0.0, [0; 3]);
        for i in 0..240 {
            for j in 0..240 {
                let p = [i as f32 * 0.0025 - 0.29875, j as f32 * 0.0025 - 0.29875, 0.01];
                let u = w.at(At::single(p), [0.0, 0.0, 1.0], 0.7, 0.7, 1.0, if p[0] > 0.2 { 1.0 } else { 0.0 }, 0.0, 7).expect("on the surface");
                assert!(u.bare <= u.gone + 1e-6 && u.gone <= u.stain + 1e-6, "at {p:?}: {} {} {}", u.stain, u.gone, u.bare);
                for (n, v) in seen.iter_mut().zip([u.stain, u.gone, u.bare]) {
                    *n += (v > 0.5) as i32;
                }
                // as far from the top rim as from the bottom one
                match p[1] {
                    y if y > 0.2 && y < 0.27 => under += u.run,
                    y if y < -0.2 && y > -0.27 => over += u.run,
                    _ => {}
                }
            }
        }
        assert!(seen[0] > seen[1] && seen[1] > seen[2] && seen[2] > 20, "{seen:?}");
        assert!(under > 50.0 && under > 1.5 * over, "under the top rim {under}, over the bottom one {over}");
    }

    /// Where hands take over from the weather, spots shrink away; they are not sliced off along a line.
    #[test]
    fn no_mark_is_cut_off_where_touch_begins() {
        let w = plain(&standing(), 0.0005);
        let mut longest = 0;
        for seed in 1..5 {
            let row = |y: f32| -> Vec<(f32, f32)> {
                (0..1000).map(|i| {
                    let touch = ((y + 0.06) / 0.12).clamp(0.0, 1.0);
                    let u = w.at(At::single([i as f32 * 0.0005 - 0.25, y, 0.01]), [0.0, 0.0, 1.0], 0.9, 0.9, 1.0, touch, 0.0, seed).expect("on the surface");
                    (u.gone, u.stain)
                }).collect()
            };
            let mut below = row(-0.061);
            for j in 1..240 {
                let here = row(j as f32 * 0.0005 - 0.061);
                let mut run = 0;
                for (a, b) in below.iter().zip(&here) {
                    run = if a.0 > 0.9 && b.1 < 0.1 { run + 1 } else { 0 };
                    longest = longest.max(run);
                }
                below = here;
            }
        }
        // half a millimetre each
        assert!(longest < 14, "a straight cut {longest} points long");
    }

    #[test]
    fn broad_faces_stay_calm_and_what_stands_out_wears() {
        let up = [0.0, 1.0, 0.0];
        let (plate, tube) = (plate(), tube());
        let face = gone(&plate, 1.0, 0.0, |t| (0.01, t * 0.4 - 0.2, up));
        let rim = gone(&plate, 1.0, 0.0, |t| (0.01, 0.2985 + t * 0.0014, up));
        let ring = |t: f32| {
            let (s, c) = (t * std::f32::consts::TAU).sin_cos();
            (c * 0.0159, s * 0.0159, [0.0, c, s])
        };
        let (rail, held, unused) = (gone(&tube, 1.0, 0.0, ring), gone(&tube, 1.0, 1.0, ring), gone(&tube, 0.0, 0.0, ring));
        let all = format!("face {face} rim {rim} rail {rail} held {held} unused {unused}");
        assert!(face < 0.006, "{all}");
        assert!(rim > 0.05 && rim > 10.0 * face, "{all}");
        assert!(rail > 0.004 && rail < 0.15, "{all}");
        assert!(held > 2.0 * rail && held < 0.8, "{all}");
        assert_eq!(unused, 0.0, "{all}");
    }
}
