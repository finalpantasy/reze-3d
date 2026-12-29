//! Smooth bodies: skins through sections, panels cut out of them, and hollow shells.

mod nearest;
mod panel;
mod section;
mod shell;
mod skin;

pub(crate) use nearest::Ground;
pub use panel::make_panel;
pub use shell::make_shell;
pub use skin::make_skin;

use std::collections::HashMap;

use glam::{DVec2, DVec3};
use reze_types::{MeshData, RezeResult};

/// A mesh in double precision while it is being put together.
#[derive(Default)]
struct Build {
    p: Vec<DVec3>,
    n: Vec<DVec3>,
    uv: Vec<DVec2>,
    tris: Vec<[u32; 3]>,
}

impl Build {
    fn from_mesh(m: &MeshData) -> Build {
        let v = |a: &[f32; 3]| DVec3::from_array(a.map(f64::from));
        Build {
            p: m.positions.iter().map(v).collect(),
            n: m.normals.iter().map(v).collect(),
            uv: m.uvs.iter().map(|u| DVec2::new(u[0].into(), u[1].into())).collect(),
            tris: m.indices.clone(),
        }
    }
    fn push(&mut self, p: DVec3, n: DVec3, uv: DVec2) -> u32 {
        self.p.push(p);
        self.n.push(n);
        self.uv.push(uv);
        self.p.len() as u32 - 1
    }
    fn volume(&self) -> f64 {
        let v = |i: u32| self.p[i as usize];
        self.tris.iter().map(|t| v(t[0]).dot(v(t[1]).cross(v(t[2])))).sum::<f64>() / 6.0
    }
    /// Closes edges too short to matter, which a cut leaves where it passes a hair from a point of
    /// the body. Both ends move to one place, so nothing opens.
    fn tidy(&mut self) {
        let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for i in self.tris.iter().flatten() {
            lo = lo.min(self.p[*i as usize]);
            hi = hi.max(self.p[*i as usize]);
        }
        self.close_edges(lo.distance(hi) * 1.2e-5);
        self.mend_needles();
    }
    fn close_edges(&mut self, short: f64) {
        type Key = [u32; 3];
        fn key(p: DVec3) -> Key {
            p.as_vec3().to_array().map(|x| (x + 0.0).to_bits())
        }
        fn end(to: &HashMap<Key, DVec3>, mut p: DVec3) -> DVec3 {
            while let Some(q) = to.get(&key(p)) {
                p = *q;
            }
            p
        }
        let mut to: HashMap<Key, DVec3> = HashMap::new();
        for t in &self.tris {
            for k in 0..3 {
                let (a, b) = (self.p[t[k] as usize], self.p[t[(k + 1) % 3] as usize]);
                if a.distance_squared(b) > short * short || key(a) == key(b) {
                    continue;
                }
                let (a, b) = (end(&to, a), end(&to, b));
                match key(a).cmp(&key(b)) {
                    std::cmp::Ordering::Less => to.insert(key(b), a),
                    std::cmp::Ordering::Greater => to.insert(key(a), b),
                    std::cmp::Ordering::Equal => None,
                };
            }
        }
        if !to.is_empty() {
            self.p.iter_mut().for_each(|p| *p = end(&to, *p));
        }
    }
    /// A cut leaves triangles whose three corners stand in a line, to within what the stored
    /// numbers can tell apart, and some come out facing backwards or without area. Each such one is
    /// joined with the triangle across its long side and the pair is cut the other way. Nothing
    /// moves, so nothing opens; triangles that face the right way are left alone.
    fn mend_needles(&mut self) {
        type Key = [u32; 3];
        // a row of points in one line takes a turn for each
        for _ in 0..16 {
            let flat: Vec<glam::Vec3> = self.p.iter().map(|p| p.as_vec3()).collect();
            let key = |i: u32| flat[i as usize].to_array().map(|x| (x + 0.0).to_bits());
            // the corner that lies on the long side, for a triangle that needs mending
            let bad = |t: &[u32; 3]| -> Option<usize> {
                let p = t.map(|i| self.p[i as usize].as_vec3().as_dvec3());
                let long = |k: usize| p[(k + 1) % 3].distance_squared(p[(k + 2) % 3]);
                let apex = (0..3).max_by(|a, z| long(*a).total_cmp(&long(*z)))?;
                let face = (p[1] - p[0]).cross(p[2] - p[0]);
                let reach = p[0].abs().max_element().max(1.0);
                // two corners in one place are dropped later
                if key(t[0]) == key(t[1]) || key(t[1]) == key(t[2]) || key(t[2]) == key(t[0]) || face.length() > 5e-7 * reach * long(apex).sqrt() {
                    return None;
                }
                let way = face.normalize_or_zero();
                let backwards = t.iter().all(|i| way.dot(self.n[*i as usize].normalize_or_zero()) < -0.3);
                (backwards || face.length() < 2e-11).then_some(apex)
            };
            let needles: Vec<(usize, usize)> = self.tris.iter().enumerate().filter_map(|(i, t)| Some((i, bad(t)?))).collect();
            if needles.is_empty() {
                return;
            }
            let mut sides: HashMap<(Key, Key), (usize, usize)> = HashMap::new();
            for (i, t) in self.tris.iter().enumerate() {
                for k in 0..3 {
                    sides.insert((key(t[k]), key(t[(k + 1) % 3])), (i, k));
                }
            }
            let mut done = vec![false; self.tris.len()];
            let mut mended = false;
            for (i, apex) in needles {
                if done[i] {
                    continue;
                }
                let t = self.tris[i];
                let (a, b, c) = (t[(apex + 2) % 3], t[apex], t[(apex + 1) % 3]);
                // the neighbor runs the long side the other way: from a to c
                let Some(&(o, k)) = sides.get(&(key(a), key(c))) else { continue };
                if o == i || done[o] {
                    continue;
                }
                let (a2, c2, d) = (self.tris[o][k], self.tris[o][(k + 1) % 3], self.tris[o][(k + 2) % 3]);
                let (from, to) = (self.p[a2 as usize], self.p[c2 as usize]);
                let s = ((self.p[b as usize] - from).dot(to - from) / (to - from).length_squared().max(1e-300)).clamp(0.0, 1.0);
                // the same place as b, with the neighbor's shading and texture there
                let n = self.n[a2 as usize].lerp(self.n[c2 as usize], s);
                let uv = self.uv[a2 as usize].lerp(self.uv[c2 as usize], s);
                let m = self.push(self.p[b as usize], n, uv);
                self.tris[i] = [a2, m, d];
                self.tris[o] = [m, c2, d];
                (done[i], done[o], mended) = (true, true, true);
            }
            if !mended {
                return;
            }
        }
    }
    /// Drops unused points and triangles with two corners in one place.
    fn finish(self) -> RezeResult<MeshData> {
        let mut m = MeshData { closed: true, ..Default::default() };
        let mut map = vec![u32::MAX; self.p.len()];
        let flat: Vec<[f32; 3]> = self.p.iter().map(|p| p.as_vec3().to_array()).collect();
        for t in &self.tris {
            let [a, b, c] = t.map(|i| flat[i as usize]);
            if a == b || b == c || c == a {
                continue;
            }
            m.indices.push(t.map(|i| {
                let i = i as usize;
                if map[i] == u32::MAX {
                    map[i] = m.positions.len() as u32;
                    m.positions.push(flat[i]);
                    let n = self.n[i].try_normalize().unwrap_or(DVec3::Y);
                    m.normals.push(n.as_vec3().normalize().to_array());
                    m.uvs.push(self.uv[i].as_vec2().to_array());
                }
                map[i]
            }));
        }
        m.mat_slots = vec![0; m.indices.len()];
        m.validate()?;
        Ok(m)
    }
}

fn cross(a: DVec2, b: DVec2, c: DVec2) -> f64 {
    (b - a).perp_dot(c - a)
}

/// Fills an anticlockwise loop, best shaped triangles first. Points in a straight line are kept,
/// so nothing opens up along the loop.
fn fill(loop_: &[u32], at: impl Fn(u32) -> DVec2, out: &mut Vec<[u32; 3]>) {
    let mut ids = loop_.to_vec();
    let mut pts: Vec<DVec2> = ids.iter().map(|i| at(*i)).collect();
    let score = |pts: &[DVec2], i: usize| -> f64 {
        let n = pts.len();
        let (a, b, c) = (pts[(i + n - 1) % n], pts[i], pts[(i + 1) % n]);
        let area = cross(a, b, c);
        let size = (b - a).length_squared() + (c - b).length_squared() + (a - c).length_squared();
        let quality = if size > 0.0 { area / size } else { 0.0 };
        if quality <= 1e-9 {
            return quality.min(0.0) - 1.0;
        }
        let blocked = pts.iter().any(|p| {
            *p != a && *p != b && *p != c
                && cross(a, b, *p) >= 0.0
                && cross(b, c, *p) >= 0.0
                && cross(c, a, *p) >= 0.0
        });
        if blocked { -2.0 } else { quality }
    };
    let mut scores: Vec<f64> = (0..pts.len()).map(|i| score(&pts, i)).collect();
    while ids.len() > 3 {
        let n = ids.len();
        let mut i = 0;
        for k in 1..n {
            if scores[k] > scores[i] {
                i = k;
            }
        }
        out.push([ids[(i + n - 1) % n], ids[i], ids[(i + 1) % n]]);
        ids.remove(i);
        pts.remove(i);
        scores.remove(i);
        let n = n - 1;
        for k in [(i + n - 1) % n, i % n] {
            scores[k] = score(&pts, k);
        }
        // a removed corner can free one that was blocked by it
        if scores.iter().all(|s| *s <= 0.0) {
            for k in 0..n {
                scores[k] = score(&pts, k);
            }
        }
    }
    if ids.len() == 3 {
        out.push([ids[0], ids[1], ids[2]]);
    }
}
