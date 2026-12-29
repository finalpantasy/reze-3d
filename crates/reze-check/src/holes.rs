//! How many holes go right through a solid, and how many hollows are sealed inside it. Both come
//! from counting: a closed skin with V corners, E edges and F faces has (2 - (V - E + F)) / 2 holes,
//! and the skin of a sealed hollow is turned inside out.
use std::collections::{HashMap, HashSet};

use glam::DVec3;

use crate::load::Soup;
use crate::solid::Solid;

#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Holes {
    /// Holes that go through. Two crossing bores count three: the crossing joins them.
    pub through: usize,
    /// Hollows that no opening reaches.
    pub sealed: usize,
}

fn top(up: &mut [u32], mut i: u32) -> u32 {
    while up[i as usize] != i {
        up[i as usize] = up[up[i as usize] as usize];
        i = up[i as usize];
    }
    i
}

/// Err says why it can't be told.
pub(crate) fn count(s: &Solid) -> Result<Holes, &'static str> {
    let faces: Vec<([u32; 3], [DVec3; 3])> =
        s.corner.iter().copied().zip(s.tris.iter().copied()).filter(|(c, _)| c[0] != c[1] && c[1] != c[2] && c[2] != c[0]).collect();
    let mut edges: HashMap<(u32, u32), (u32, usize)> = HashMap::with_capacity(faces.len() * 3 / 2);
    let mut up: Vec<u32> = (0..faces.len() as u32).collect();
    for (f, (c, _)) in faces.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (c[k], c[(k + 1) % 3]);
            let e = edges.entry((a.min(b), a.max(b))).or_insert((f as u32, 0));
            e.1 += 1;
            let (p, q) = (top(&mut up, e.0), top(&mut up, f as u32));
            up[p as usize] = q;
        }
    }
    if edges.values().any(|e| e.1 != 2) {
        return Err("its faces don't meet edge to edge");
    }
    #[derive(Default)]
    struct Skin {
        faces: i64,
        edges: i64,
        corners: HashSet<u32>,
        volume: f64,
        lo: DVec3,
        hi: DVec3,
    }
    let mut skins: HashMap<u32, Skin> = HashMap::new();
    let from = s.nodes[0].mid;
    for (f, (c, t)) in faces.iter().enumerate() {
        let k = skins.entry(top(&mut up, f as u32)).or_insert_with(|| Skin { lo: DVec3::INFINITY, hi: DVec3::NEG_INFINITY, ..Default::default() });
        k.faces += 1;
        k.corners.extend(c);
        let [a, b, d] = t.map(|p| p - from);
        k.volume += a.dot(b.cross(d)) / 6.0;
        k.lo = t.iter().fold(k.lo, |m, p| m.min(*p));
        k.hi = t.iter().fold(k.hi, |m, p| m.max(*p));
    }
    for e in edges.values() {
        let f = top(&mut up, e.0);
        skins.get_mut(&f).unwrap().edges += 1;
    }
    let mut found = Holes { through: 0, sealed: 0 };
    let mut out: Vec<(DVec3, DVec3)> = Vec::new();
    for k in skins.values() {
        let twice = 2 - (k.corners.len() as i64 - k.edges + k.faces);
        if twice < 0 || twice % 2 != 0 {
            return Err("its skin touches itself at a point");
        }
        if k.volume < 0.0 {
            found.sealed += 1;
        } else {
            found.through += twice as usize / 2;
            out.push((k.lo, k.hi));
        }
    }
    // a ring made of bars that only overlap has a hole no single bar has
    if out.len() > 1 {
        out.sort_by(|a, b| a.0.x.total_cmp(&b.0.x));
        for (i, a) in out.iter().enumerate() {
            let near = out[i + 1..].iter().take_while(|b| b.0.x <= a.1.x + 1e-6);
            if near.into_iter().any(|b| (0..3).all(|k| a.0[k] <= b.1[k] + 1e-6 && b.0[k] <= a.1[k] + 1e-6)) {
                return Err("its pieces overlap or touch, and may form holes together");
            }
        }
    }
    Ok(found)
}

/// The holes of loose triangles, for `# expect`.
pub fn holes(tris: &[[DVec3; 3]]) -> Result<Holes, String> {
    if tris.is_empty() {
        return Err("it has no triangles".into());
    }
    count(&Solid::new(&Soup { tris: tris.to_vec(), part: vec![0; tris.len()] })).map_err(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A square ring round y, or a full plate with `inner` = 0.
    fn ring(at: DVec3, outer: f64, inner: f64, high: f64) -> Vec<[DVec3; 3]> {
        let p = |r: f64, y: f64, i: usize| at + DVec3::new([r, r, -r, -r][i % 4], y, [r, -r, -r, r][i % 4]);
        let h = high / 2.0;
        let row = [(outer, -h), (outer, h), (inner, h), (inner, -h), (outer, -h)];
        let mut out = Vec::new();
        for w in row.windows(2) {
            for i in 0..4 {
                let (a, b, c, d) = (p(w[0].0, w[0].1, i), p(w[0].0, w[0].1, i + 1), p(w[1].0, w[1].1, i + 1), p(w[1].0, w[1].1, i));
                out.extend([[a, b, c], [a, c, d]]);
            }
        }
        out.retain(|t| (t[1] - t[0]).cross(t[2] - t[0]).length() > 1e-14);
        out
    }
    fn is(tris: &[[DVec3; 3]], through: usize, sealed: usize) {
        assert_eq!(holes(tris), Ok(Holes { through, sealed }));
    }

    #[test]
    fn a_ring_has_one_hole_and_a_plate_none() {
        is(&ring(DVec3::ZERO, 0.1, 0.0, 0.02), 0, 0);
        is(&ring(DVec3::ZERO, 0.1, 0.05, 0.02), 1, 0);
        let mut two = ring(DVec3::ZERO, 0.1, 0.05, 0.02);
        two.extend(ring(DVec3::X, 0.1, 0.05, 0.02));
        is(&two, 2, 0);
    }

    #[test]
    fn a_sealed_hollow_is_no_hole() {
        let mut t = ring(DVec3::ZERO, 0.1, 0.0, 0.2);
        t.extend(ring(DVec3::ZERO, 0.05, 0.0, 0.1).into_iter().map(|[a, b, c]| [a, c, b]));
        is(&t, 0, 1);
    }

    #[test]
    fn what_is_not_known_is_not_told() {
        let mut open = ring(DVec3::ZERO, 0.1, 0.0, 0.2);
        open.pop();
        assert!(holes(&open).unwrap_err().contains("edge to edge"));
        let mut over = ring(DVec3::ZERO, 0.1, 0.05, 0.02);
        over.extend(ring(DVec3::X * 0.1, 0.1, 0.0, 0.02));
        assert!(holes(&over).unwrap_err().contains("overlap"));
    }
}
