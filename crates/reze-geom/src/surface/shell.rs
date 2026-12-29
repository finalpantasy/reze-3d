//! `shell`: hollows a closed body, leaving a wall of even thickness.

use std::collections::HashMap;

use glam::DVec3;
use rayon::prelude::*;
use reze_types::{MeshData, RezeError, RezeResult};

use super::{nearest::Nearest, Build};

pub fn make_shell(m: &MeshData, thickness: f64) -> RezeResult<MeshData> {
    if !(thickness.is_finite() && thickness > 0.0) {
        return Err(RezeError::invalid("shell: the thickness must be more than zero"));
    }
    let mut b = Build::from_mesh(m);
    let count = b.p.len();
    // every direction the surface faces at one place
    let mut places: HashMap<Key, Vec<usize>> = HashMap::new();
    for (i, p) in m.positions.iter().enumerate() {
        places.entry(key(DVec3::from_array(p.map(f64::from)))).or_default().push(i);
    }
    let mut places: Vec<Vec<usize>> = places.into_values().collect();
    places.sort_unstable_by_key(|g| g[0]);
    let rims = rims(&b);
    let mut mouth: HashMap<Key, DVec3> = HashMap::new();
    for r in &rims {
        for e in &r.edges {
            mouth.insert(key(b.p[e[0] as usize]), r.axis);
        }
    }
    let tree = Nearest::of(m);
    let moved: Vec<(DVec3, Option<DVec3>)> = places
        .par_iter()
        .map(|g| {
            let p = b.p[g[0]];
            let mut dirs: Vec<DVec3> = Vec::new();
            for i in g {
                if dirs.iter().all(|d| d.dot(b.n[*i]) < 0.9999) {
                    dirs.push(b.n[*i]);
                }
            }
            let rim = mouth.get(&key(p)).copied().unwrap_or(DVec3::ZERO);
            let mut v = DVec3::ZERO;
            for _ in 0..60 {
                // the wall ends in the plane of the mouth
                v -= rim * rim.dot(v);
                for d in &dirs {
                    v -= *d * (d.dot(v) + thickness);
                }
            }
            let mut q = p + v.clamp_length_max(thickness * 4.0);
            // where the inside folds over itself, slide it back to where the wall is thick enough
            let mut face = None;
            for step in 0..24 {
                let Some(hit) = tree.find(q, thickness * 0.985) else { break };
                let t = tree.tris[hit.tri];
                let out = (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero();
                let away = hit.at - q;
                let way = if hit.far > thickness * 1e-3 && away.dot(out) > 0.0 { away / hit.far } else { out };
                q = hit.at - way * thickness;
                q -= rim * rim.dot(q - p);
                face = Some(-way);
                if step == 23 && tree.find(q, thickness * 0.8).is_some() {
                    return (q, Some(DVec3::ZERO));
                }
            }
            (q, face)
        })
        .collect();
    let stuck = moved.iter().filter(|m| m.1 == Some(DVec3::ZERO)).count();
    let mut to = vec![(DVec3::ZERO, DVec3::ZERO); count];
    for (g, (q, face)) in places.iter().zip(&moved) {
        for i in g {
            to[*i] = (*q, face.unwrap_or(-b.n[*i]));
        }
    }
    let mut inner = Build::default();
    for (i, (q, n)) in to.iter().enumerate() {
        inner.push(*q, *n, b.uv[i]);
    }
    inner.tris = b.tris.clone();
    // where the inside is narrower than the outside its points pile up; one of them is enough
    inner.close_edges(thickness * 0.04);
    for (t, p) in to.iter_mut().zip(&inner.p) {
        t.0 = *p;
    }
    let (whole, hollow) = (b.volume(), inner.volume());
    // an open body has no volume to compare
    let thin = stuck * 20 > places.len()
        || rims.is_empty() && (hollow <= whole * 1e-4 || hollow >= whole);
    if thin {
        return Err(RezeError::invalid(format!(
            "shell: a {:.1} mm wall leaves no room inside this body; use a thinner wall",
            thickness * 1e3
        )));
    }
    let base = count as u32;
    for (q, n) in &to {
        b.push(*q, *n, glam::DVec2::ZERO);
    }
    for i in 0..count {
        b.uv[count + i] = b.uv[i];
    }
    b.tris.extend(inner.tris.iter().map(|t| [t[0] + base, t[2] + base, t[1] + base]));
    for r in &rims {
        let mut at: HashMap<Key, [u32; 2]> = HashMap::new();
        let mut ids = |b: &mut Build, i: u32| {
            let p = b.p[i as usize];
            *at.entry(key(p)).or_insert_with(|| {
                let (q, uv) = (b.p[(i + base) as usize], b.uv[i as usize]);
                [b.push(p, r.axis, uv), b.push(q, r.axis, uv + glam::DVec2::new(0.0, thickness))]
            })
        };
        for e in &r.edges {
            let (p, q) = (ids(&mut b, e[0]), ids(&mut b, e[1]));
            b.tris.extend([[q[0], p[0], p[1]], [q[0], p[1], q[1]]]);
        }
    }
    b.finish()
}

type Key = [u32; 3];
fn key(p: DVec3) -> Key {
    p.as_vec3().to_array().map(|x| (x + 0.0).to_bits())
}

/// The edge of one mouth, in the direction its triangles run, and the way the mouth faces.
struct Rim {
    edges: Vec<[u32; 2]>,
    axis: DVec3,
}

fn rims(b: &Build) -> Vec<Rim> {
    let mut edges: HashMap<[Key; 2], [u32; 2]> = HashMap::new();
    for t in &b.tris {
        for k in 0..3 {
            let e = [t[k], t[(k + 1) % 3]];
            let [p, q] = e.map(|i| key(b.p[i as usize]));
            if p != q && edges.remove(&[q, p]).is_none() {
                edges.insert([p, q], e);
            }
        }
    }
    let mut next: HashMap<Key, (Key, [u32; 2])> = edges.into_iter().map(|([p, q], e)| (p, (q, e))).collect();
    let mut starts: Vec<(u32, Key)> = next.iter().map(|(p, (_, e))| (e[0], *p)).collect();
    starts.sort_unstable();
    let mut out = Vec::new();
    for (_, mut at) in starts {
        let mut edges = Vec::new();
        while let Some((to, e)) = next.remove(&at) {
            edges.push(e);
            at = to;
        }
        if edges.is_empty() {
            continue;
        }
        let p = |i: u32| b.p[i as usize];
        let c = edges.iter().map(|e| p(e[0])).sum::<DVec3>() / edges.len() as f64;
        // the triangles run round the mouth the other way than its lid would
        let area: DVec3 = edges.iter().map(|e| (p(e[1]) - c).cross(p(e[0]) - c)).sum();
        out.push(Rim { axis: area.normalize_or_zero(), edges });
    }
    out
}
