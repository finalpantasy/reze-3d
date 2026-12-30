//! Mesh work around the atlas: tangents, edge splitting and vertex colors.

use crate::bvh::Tree;
use crate::Tint;
use glam::DVec3;
use rayon::prelude::*;
use reze_types::MeshData;
use std::collections::{HashMap, HashSet};

pub fn d3(p: [f32; 3]) -> DVec3 {
    DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64)
}

/// Apply the tangent tolerances from MeshData::validate to the complete
/// stream. Mixing a partial frame with generated tangents can cause seams.
pub(super) fn has_tangent_frame(m: &MeshData) -> bool {
    m.tangents.len() == m.positions.len() && m.tangents.iter().all(|&[x, y, z, w]| {
        (x * x + y * y + z * z - 1.).abs() <= 1e-2 && (w.abs() - 1.).abs() <= 1e-3
    })
}

/// Tangents with the glTF sign: `cross(N, T) * w` points up the image (against +v), which is what
/// MikkTSpace gives for glTF UVs.
pub fn tangents(m: &MeshData) -> Vec<[f32; 4]> {
    let n = m.positions.len();
    let mut acc = vec![(DVec3::ZERO, DVec3::ZERO); n];
    let has_uvs = m.uvs.len() >= n;
    for t in &m.indices {
        let i = t.map(|x| x as usize);
        if i.iter().any(|&k| k >= n) {
            continue;
        }
        if !has_uvs {
            continue;
        }
        let e1 = d3(m.positions[i[1]]) - d3(m.positions[i[0]]);
        let e2 = d3(m.positions[i[2]]) - d3(m.positions[i[0]]);
        let uv = i.map(|k| [m.uvs[k][0] as f64, m.uvs[k][1] as f64]);
        if !e1.is_finite() || !e2.is_finite() || !uv.iter().flatten().all(|x| x.is_finite()) {
            continue;
        }
        let (s1, t1) = (uv[1][0] - uv[0][0], uv[1][1] - uv[0][1]);
        let (s2, t2) = (uv[2][0] - uv[0][0], uv[2][1] - uv[0][1]);
        let det = s1 * t2 - s2 * t1;
        if !det.is_finite() || det.abs() < 1e-14 {
            continue;
        }
        // weighted by the corner angle
        let u = (e1 * t2 - e2 * t1) / det;
        let v = (e2 * s1 - e1 * s2) / det;
        for k in 0..3 {
            let p = d3(m.positions[i[k]]);
            let a = d3(m.positions[i[(k + 1) % 3]]) - p;
            let b = d3(m.positions[i[(k + 2) % 3]]) - p;
            let w = a.angle_between(b);
            if w.is_finite() {
                acc[i[k]].0 += u.normalize_or_zero() * w;
                acc[i[k]].1 += v.normalize_or_zero() * w;
            }
        }
    }
    (0..n)
        .map(|k| {
            let nr = m
                .normals
                .get(k)
                .copied()
                .map(d3)
                .filter(|v| v.is_finite())
                .unwrap_or(DVec3::Y)
                .normalize_or(DVec3::Y);
            let (u, v) = acc[k];
            let t = (u - nr * nr.dot(u)).try_normalize().unwrap_or_else(|| nr.any_orthonormal_vector());
            let w = if nr.cross(t).dot(v) > 0.0 { -1.0 } else { 1.0 };
            [t.x as f32, t.y as f32, t.z as f32, w]
        })
        .collect()
}

/// Whether corner colors alone cannot carry these tints across a triangle. A graphics card blends
/// corners in a straight line, so an even fade needs no extra corners; its start and its end do.
fn bends(t: [DVec3; 3], tints: &[Tint]) -> bool {
    let (lo, hi) = (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]));
    let mut fades = 0;
    for tint in tints {
        match *tint {
            Tint::Hollow { .. } => return true,
            Tint::Height { y0, y1, .. } => {
                let near = 1e-6 * (1.0 + y0.abs().max(y1.abs()));
                if hi.y <= y0 + near || lo.y >= y1 - near {
                    continue;
                }
                if lo.y < y0 - near || hi.y > y1 + near {
                    return true;
                }
                fades += 1;
            }
            Tint::Region { lo: a, hi: b, soft, .. } => {
                let (a, b) = (DVec3::from(a), DVec3::from(b));
                let out = DVec3::splat(soft.max(0.0));
                let clear = lo.cmpgt(b + out).any() || hi.cmplt(a - out).any();
                let inside = lo.cmpge(a).all() && hi.cmple(b).all();
                if !clear && !inside {
                    return true;
                }
            }
        }
    }
    // two fades at once multiply into a curve
    fades > 1
}

/// An edge by where it lies, so both sides of a hard edge agree about it.
type Side = ([u32; 3], [u32; 3]);

fn side(a: [f32; 3], b: [f32; 3]) -> Side {
    let (a, b) = (a.map(|x| (x + 0.0).to_bits()), b.map(|x| (x + 0.0).to_bits()));
    (a.min(b), a.max(b))
}

/// Splits edges longer than `max` where the tints need more corners than the shape has. Shape and
/// closedness stay. `shift` moves mesh space into scene space.
pub fn refine(m: &mut MeshData, max: f64, tints: &[Tint], shift: DVec3) {
    if !has_tangent_frame(m) {
        m.tangents.clear();
    }
    for _ in 0..8 {
        if m.indices.len() > 400_000 {
            break;
        }
        let mut wanted: HashSet<Side> = HashSet::new();
        for t in &m.indices {
            let p = t.map(|i| m.positions[i as usize]);
            if bends(p.map(|p| d3(p) + shift), tints) {
                wanted.extend([0, 1, 2].map(|k| side(p[k], p[(k + 1) % 3])));
            }
        }
        if wanted.is_empty() {
            break;
        }
        let mut mids: HashMap<(u32, u32), u32> = HashMap::new();
        let mut out = Vec::with_capacity(m.indices.len());
        let mut split = false;
        for t in m.indices.clone() {
            let long = [0, 1, 2].map(|k| {
                let (a, b) = (m.positions[t[k] as usize], m.positions[t[(k + 1) % 3] as usize]);
                (d3(a) - d3(b)).length() > max && wanted.contains(&side(a, b))
            });
            if long == [false; 3] {
                out.push(t);
                continue;
            }
            split = true;
            let mid = [0, 1, 2].map(|k| {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                long[k].then(|| {
                    *mids.entry((a.min(b), a.max(b))).or_insert_with(|| halfway(m, a.min(b), a.max(b)))
                })
            });
            // turn so the split edges come first
            let r = match long {
                [true, true, true] => 0,
                _ => (0..3).find(|&r| long[r] && !long[(r + 2) % 3]).unwrap_or(0),
            };
            let v = [0, 1, 2].map(|k| t[(k + r) % 3]);
            let e = [0, 1, 2].map(|k| mid[(k + r) % 3]);
            match e {
                [Some(a), Some(b), Some(c)] => out.extend([[v[0], a, c], [a, v[1], b], [c, b, v[2]], [a, b, c]]),
                [Some(a), Some(b), None] => out.extend([[a, v[1], b], [v[0], a, b], [v[0], b, v[2]]]),
                [Some(a), None, None] => out.extend([[v[0], a, v[2]], [a, v[1], v[2]]]),
                _ => out.push(t),
            }
        }
        m.indices = out;
        if !split {
            break;
        }
    }
    m.mat_slots.clear();
}

fn halfway(m: &mut MeshData, a: u32, b: u32) -> u32 {
    let (a, b) = (a as usize, b as usize);
    let avg = |x: [f32; 3], y: [f32; 3]| [(x[0] + y[0]) * 0.5, (x[1] + y[1]) * 0.5, (x[2] + y[2]) * 0.5];
    m.positions.push(avg(m.positions[a], m.positions[b]));
    let n = d3(avg(m.normals[a], m.normals[b])).normalize_or(d3(m.normals[a]));
    m.normals.push([n.x as f32, n.y as f32, n.z as f32]);
    if !m.tangents.is_empty() {
        // Midpoints are keyed by vertex indices, so opposite sides of a
        // mirrored seam stay distinct. Handedness is a sign, never a fade.
        let [ta, tb] = [a, b].map(|i| {
            let [x, y, z, _] = m.tangents[i];
            d3([x, y, z])
        });
        let w = m.tangents[a][3];
        let dir = if w * m.tangents[b][3] > 0. { ta + tb } else { ta };
        let project = |v: DVec3| (v - n * n.dot(v)).try_normalize();
        let t = project(dir).or_else(|| project(ta)).unwrap_or_else(|| n.any_orthonormal_vector());
        m.tangents.push([t.x as f32, t.y as f32, t.z as f32, w]);
    }
    m.uvs.push([(m.uvs[a][0] + m.uvs[b][0]) * 0.5, (m.uvs[a][1] + m.uvs[b][1]) * 0.5]);
    if !m.uvs1.is_empty() {
        m.uvs1.push([(m.uvs1[a][0] + m.uvs1[b][0]) * 0.5, (m.uvs1[a][1] + m.uvs1[b][1]) * 0.5]);
    }
    if !m.colors.is_empty() {
        let (x, y) = (m.colors[a], m.colors[b]);
        m.colors.push([0, 1, 2, 3].map(|k| (x[k] + y[k]) * 0.5));
    }
    if !m.joints.is_empty() {
        m.joints.push(m.joints[a]);
        m.weights.push(m.weights[a]);
    }
    m.positions.len() as u32 - 1
}

/// Share of `n`-facing hemisphere around `p` that is blocked within `reach`.
pub fn hidden(tree: &Tree, p: DVec3, n: DVec3, reach: f64, rays: u32, turn: f64) -> f64 {
    let (x, y) = n.any_orthonormal_pair();
    let o = p + n * (reach * 0.004).max(2e-4);
    let directions = (0..rays).map(|i| {
        let r = ((i as f64 + 0.5) / rays as f64).sqrt();
        let a = i as f64 * 2.399963229728653 + turn;
        x * (r * a.cos()) + y * (r * a.sin()) + n * (1.0 - r * r).sqrt()
    });
    tree.count_blocked(o, reach, directions) as f64 / rays as f64
}

fn mix(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

/// Multiplies vertex colors by each tint in turn. `shift` moves mesh space into scene space.
pub fn tint(m: &mut MeshData, tints: &[Tint], shift: DVec3, tree: &Tree) {
    let colors: Vec<[f32; 4]> = (0..m.positions.len())
        .into_par_iter()
        .map(|i| {
            let p = d3(m.positions[i]) + shift;
            let n = d3(m.normals[i]);
            let mut c = [1.0f64; 3];
            for t in tints {
                let (color, share) = match *t {
                    Tint::Region { color, lo, hi, soft } => {
                        let out = (DVec3::from(lo) - p).max(p - DVec3::from(hi)).max(DVec3::ZERO).length();
                        (color, (1.0 - out / soft.max(1e-6)).clamp(0.0, 1.0))
                    }
                    Tint::Height { bottom, top, y0, y1 } => {
                        let s = ((p.y - y0) / (y1 - y0).max(1e-9)).clamp(0.0, 1.0);
                        (mix(bottom, top, s), 1.0)
                    }
                    Tint::Hollow { color, strength, reach } => {
                        let h = hidden(tree, p, n, reach, 48, 0.0);
                        (color, (h * 2.0 * strength).clamp(0.0, 1.0))
                    }
                };
                let tone = mix([1.0; 3], color, share);
                c = [0, 1, 2].map(|k| c[k] * tone[k]);
            }
            [c[0] as f32, c[1] as f32, c[2] as f32, 1.0].map(|x| x.clamp(0.0, 1.0))
        })
        .collect();
    m.colors = colors;
}

#[cfg(test)]
mod split_tests {
    use super::*;

    /// A closed box standing on the ground, corners split per face as a hard-edged shape has them.
    fn block(w: f32, h: f32) -> MeshData {
        let mut m = MeshData::default();
        for axis in 0..3 {
            for far in [false, true] {
                let first = m.positions.len() as u32;
                let mut n = [0.0; 3];
                n[axis] = if far { 1.0 } else { -1.0 };
                for (u, v) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
                    let mut p = [0.0f32; 3];
                    p[axis] = far as u8 as f32;
                    p[(axis + 1) % 3] = u;
                    p[(axis + 2) % 3] = v;
                    m.positions.push([p[0] * w, p[1] * h, p[2] * w]);
                    m.normals.push(n);
                    m.uvs.push([u, v]);
                }
                let [a, b, c, d] = [0, 1, 2, 3].map(|k| first + k);
                m.indices.extend(if far { [[a, b, c], [a, c, d]] } else { [[a, c, b], [a, d, c]] });
            }
        }
        m
    }

    /// Edges that do not have exactly one partner running the other way.
    fn open(m: &MeshData) -> usize {
        let mut seen: HashMap<([u32; 3], [u32; 3]), i32> = HashMap::new();
        for t in &m.indices {
            let p = t.map(|i| m.positions[i as usize].map(|x| (x + 0.0).to_bits()));
            for k in 0..3 {
                *seen.entry((p[k], p[(k + 1) % 3])).or_default() += 1;
                *seen.entry((p[(k + 1) % 3], p[k])).or_default() -= 1;
            }
        }
        seen.values().filter(|n| **n != 0).count()
    }

    const FADE: Tint = Tint::Height { bottom: [0.1, 0.2, 0.3], top: [1.0; 3], y0: 0.0, y1: 0.7 };

    /// Largest difference between the colors a graphics card shows and the tint itself.
    fn worst(m: &mut MeshData, tints: &[Tint]) -> f64 {
        let tree = Tree::new(Vec::new());
        tint(m, tints, DVec3::ZERO, &tree);
        let mut spots = MeshData::default();
        let mut shown = Vec::new();
        for t in &m.indices {
            for w in [[1.0 / 3.0; 3], [0.5, 0.5, 0.0], [0.7, 0.2, 0.1], [0.1, 0.1, 0.8]] {
                let blend = |of: &dyn Fn(usize) -> [f32; 3]| {
                    let c = t.map(|i| d3(of(i as usize)));
                    c[0] * w[0] + c[1] * w[1] + c[2] * w[2]
                };
                spots.positions.push(blend(&|i| m.positions[i]).as_vec3().to_array());
                spots.normals.push([0.0, 1.0, 0.0]);
                shown.push(blend(&|i| [m.colors[i][0], m.colors[i][1], m.colors[i][2]]));
            }
        }
        tint(&mut spots, tints, DVec3::ZERO, &tree);
        let off = |(s, c): (&DVec3, &[f32; 4])| (*s - d3([c[0], c[1], c[2]])).abs().max_element();
        shown.iter().zip(&spots.colors).map(off).fold(0.0, f64::max)
    }

    #[test]
    fn splitting_a_mirrored_seam_keeps_a_frame_on_each_side() {
        let left = [1., 0., 0., -1.];
        let right = [-1., 0., 0., 1.];
        let mut m = MeshData {
            positions: vec![
                [-1., 0., 0.], [0., 0., 0.], [0., 1., 0.],
                [0., 0., 0.], [1., 0., 0.], [0., 1., 0.],
            ],
            normals: vec![[0., 0., 1.]; 6],
            uvs: vec![[0., 0.], [1., 0.], [1., 1.], [1., 0.], [0., 0.], [1., 1.]],
            tangents: vec![left, left, left, right, right, right],
            indices: vec![[0, 1, 2], [3, 4, 5]],
            ..Default::default()
        };
        let original = m.tangents.clone();
        refine(&mut m, 2., &[FADE], DVec3::ZERO);
        assert_eq!(m.tangents, original);
        refine(&mut m, 0.75, &[FADE], DVec3::ZERO);
        m.validate().unwrap();
        assert_eq!(m.tangents[..6], original);
        let seam: Vec<_> = m.positions.iter().zip(&m.tangents)
            .filter_map(|(&p, &t)| (p == [0., 0.5, 0.]).then_some(t))
            .collect();
        assert_eq!(seam, [left, right]);
    }

    #[test]
    fn an_even_fade_over_a_whole_block_adds_no_triangles() {
        let mut m = block(40.0, 0.7);
        refine(&mut m, 0.05, &[FADE], DVec3::ZERO);
        assert_eq!(m.indices.len(), 12);
        assert!(worst(&mut m, &[FADE]) < 1e-5);
    }

    #[test]
    fn a_fade_that_ends_part_way_is_cut_there_only_and_stays_closed() {
        let mut m = block(0.3, 2.0);
        assert_eq!(open(&m), 0);
        refine(&mut m, 0.05, &[FADE], DVec3::ZERO);
        assert_eq!(open(&m), 0);
        // splitting every edge to 5 cm takes over 3000
        assert!(m.indices.len() < 1500, "{}", m.indices.len());
        assert!(worst(&mut m, &[FADE]) < 0.05, "{}", worst(&mut m, &[FADE]));
    }

    #[test]
    fn a_spot_in_the_middle_of_a_large_face_is_not_missed() {
        let spot = Tint::Region { color: [0.0; 3], lo: [0.9, 0.9, 0.9], hi: [1.1, 1.1, 1.1], soft: 0.1 };
        let mut m = block(2.0, 1.0);
        refine(&mut m, 0.05, &[spot], DVec3::ZERO);
        assert_eq!(open(&m), 0);
        tint(&mut m, &[spot], DVec3::ZERO, &Tree::new(Vec::new()));
        assert!(m.colors.iter().any(|c| c[0] < 0.01), "the spot is not there");
        // moved away in the scene, it costs nothing
        let mut far = block(2.0, 1.0);
        refine(&mut far, 0.05, &[spot], DVec3::splat(9.0));
        assert_eq!(far.indices.len(), 12);
    }

    #[test]
    fn two_fades_at_once_still_match() {
        let other = Tint::Height { bottom: [1.0; 3], top: [0.2; 3], y0: 0.0, y1: 0.7 };
        let mut m = block(0.3, 0.7);
        refine(&mut m, 0.05, &[FADE, other], DVec3::ZERO);
        assert_eq!(open(&m), 0);
        assert!(m.indices.len() > 12);
        assert!(worst(&mut m, &[FADE, other]) < 0.01);
    }
}
