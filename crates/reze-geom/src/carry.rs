//! Shading of a bent shape taken from the shape it was before.
//!
//! Normals worked out from the triangles of a bent face depend on how that face was cut up: thin
//! triangles, and rounded edges beside wide faces, show as facets and blotches. The shading the shape
//! had is right already. Here it goes through the bend, turned the way the formulas turn the surface
//! at that very point.

use glam::DVec3;
use rayon::prelude::*;
use reze_types::MeshData;

/// Step for the slope of the bend, in meters.
const STEP: f64 = 1e-6;
const NONE: u32 = u32::MAX;
/// Cosine of the angle from which an edge is hard: shading that runs smoothly across it was averaged.
const HARD: f64 = 0.788;

fn vec(p: [f32; 3]) -> DVec3 {
    DVec3::from_array(p.map(f64::from))
}

fn flat(m: &MeshData, t: [u32; 3]) -> DVec3 {
    let [a, b, c] = t.map(|i| vec(m.positions[i as usize]));
    (b - a).cross(c - a)
}

/// The triangles whose shading runs smoothly across a hard edge.
fn smeared(m: &MeshData) -> Vec<bool> {
    let same = crate::csg::equal_points(m);
    let faces: Vec<DVec3> =
        m.indices.par_iter().with_min_len(4096).map(|t| flat(m, *t).normalize_or_zero()).collect();
    // the normal a triangle has at a place
    let at = |t: usize, p: u32| {
        let i = m.indices[t].into_iter().find(|i| same[*i as usize] == p);
        i.map_or(DVec3::ZERO, |i| vec(m.normals[i as usize]))
    };
    let beside = crate::flats::neighbors(m, &same);
    (0..m.indices.len())
        .into_par_iter()
        .with_min_len(4096)
        .map(|t| {
            (0..3).any(|e| {
                let u = beside[t][e] as usize;
                beside[t][e] != NONE
                    && faces[t] != DVec3::ZERO
                    && faces[u] != DVec3::ZERO
                    && faces[t].dot(faces[u]) < HARD
                    && [e, (e + 1) % 3].iter().all(|k| {
                        let p = same[m.indices[t][*k] as usize];
                        at(t, p).dot(at(u, p)) > 0.9999
                    })
            })
        })
        .collect()
}

/// Turns normals like the surface they stand on, from how the bend moves three short steps.
pub(crate) struct Turn([DVec3; 3]);

impl Turn {
    fn new([x, y, z]: [DVec3; 3], flip: bool) -> Self {
        let s = if flip { -1.0 } else { 1.0 };
        Self([y.cross(z) * s, z.cross(x) * s, x.cross(y) * s])
    }

    pub(crate) fn normal(&self, n: DVec3) -> DVec3 {
        (self.0[0] * n.x + self.0[1] * n.y + self.0[2] * n.z).normalize_or_zero()
    }
}

/// How the bend turns the surface at `p`, or `None` where it has a kink.
pub(crate) fn turn(bend: &(impl Fn([f64; 3]) -> [f64; 3] + Sync), p: DVec3, flip: bool, kinks: bool) -> Option<Turn> {
    let at = |p: DVec3| DVec3::from_array(bend(p.to_array()));
    let here = at(p);
    let mut out = [DVec3::ZERO; 3];
    for (o, axis) in out.iter_mut().zip([DVec3::X, DVec3::Y, DVec3::Z]) {
        let (ahead, behind) = (at(p + axis * STEP) - here, here - at(p - axis * STEP));
        *o = (ahead + behind) / (2.0 * STEP);
        if !o.is_finite() || kinks && ahead.distance(behind) > 2e-3 * (ahead.length() + behind.length()) {
            return None;
        }
    }
    Some(Turn::new(out, flip))
}

/// Shades `bent` like `rest`, which has the same triangles and is what it was bent from; `flip` when
/// the bend turned them over. `source` tells which vertex of `rest` each one of `bent` came from.
/// Leaves the shading alone where the one before was no good.
pub(crate) fn carry(
    rest: &MeshData,
    bent: &mut MeshData,
    source: &mut Vec<u32>,
    bend: impl Fn([f64; 3]) -> [f64; 3] + Sync,
    flip: bool,
) {
    if rest.normals.len() != rest.positions.len() || rest.indices.len() != bent.indices.len() {
        return;
    }
    let normal = |i: u32| vec(rest.normals[i as usize]);
    let sound = |t: &[u32; 3]| {
        let n = flat(rest, *t).normalize_or_zero();
        n == DVec3::ZERO || t.iter().all(|&i| (normal(i).length() - 1.0).abs() < 0.01 && normal(i).dot(n) > 0.2)
    };
    let smeared = smeared(rest);
    let good: Vec<bool> =
        rest.indices.par_iter().zip(&smeared).with_min_len(4096).map(|(t, s)| !*s && sound(t)).collect();
    if good.iter().filter(|g| !**g).count() * 50 > good.len() {
        return;
    }
    let turns: Vec<Option<Turn>> =
        rest.positions.par_iter().with_min_len(1024).map(|p| turn(&bend, vec(*p), flip, true)).collect();
    let want: Vec<[DVec3; 3]> = (0..rest.indices.len())
        .into_par_iter()
        .with_min_len(1024)
        .map(|t| {
            let (tri, made) = (rest.indices[t], bent.indices[t]);
            let old = made.map(|i| vec(bent.normals[i as usize]));
            if !good[t] {
                return old;
            }
            // the corners of a turned over triangle run the other way
            let mut from = tri;
            if flip {
                from.swap(1, 2);
            }
            let face = flat(bent, made).normalize_or_zero();
            let mid = tri.iter().map(|&i| vec(rest.positions[i as usize])).sum::<DVec3>() / 3.0;
            std::array::from_fn(|k| {
                let i = from[k];
                // at a kink, how it goes on the side this triangle lies
                let own = || {
                    let p = vec(rest.positions[i as usize]);
                    turn(&bend, p + (mid - p) * 0.02, flip, false)
                };
                let n = match &turns[i as usize] {
                    Some(t) => t.normal(normal(i)),
                    None => own().map_or(DVec3::ZERO, |t| t.normal(normal(i))),
                };
                if n == DVec3::ZERO || face != DVec3::ZERO && n.dot(face) <= 0.0 { old[k] } else { n }
            })
        })
        .collect();

    // one vertex for every shading a vertex of `rest` has now
    let mut heads = vec![NONE; rest.positions.len()];
    let mut made: Vec<(u32, u32, [i32; 3], [f32; 3], u32)> = Vec::with_capacity(bent.positions.len());
    for (t, want) in bent.indices.iter_mut().zip(&want) {
        for (i, n) in t.iter_mut().zip(want) {
            let from = source[*i as usize];
            let key = (*n * 1e4).round().to_array().map(|x| x as i32);
            let mut at = heads[from as usize];
            while at != NONE && made[at as usize].2 != key {
                at = made[at as usize].1;
            }
            if at == NONE {
                at = made.len() as u32;
                made.push((from, heads[from as usize], key, n.to_array().map(|x| x as f32), *i));
                heads[from as usize] = at;
            }
            *i = at;
        }
    }
    let old = std::mem::take(&mut bent.positions);
    bent.positions = made.iter().map(|v| old[v.4 as usize]).collect();
    for uvs in [&mut bent.uvs, &mut bent.uvs1] {
        if uvs.len() == old.len() {
            *uvs = made.iter().map(|v| uvs[v.4 as usize]).collect();
        }
    }
    bent.normals = made.iter().map(|v| v.3).collect();
    *source = made.iter().map(|v| v.0).collect();
}
