//! More texels where they are seen: long strips are cut, hidden and marked islands get half.
use reze_uv::{unwrap_and_pack_halving, unwrap_and_pack_mesh, Halve, Unwrapped, UvUnwrapConfig, HALF_SLOT};

type Mesh = (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[u32; 3]>);

fn cfg() -> UvUnwrapConfig {
    UvUnwrapConfig { tex_size: 2048, padding_px: 4, ..Default::default() }
}

/// A quad with its own corners, facing the way `a`, `b`, `c` turn.
fn quad(m: &mut Mesh, [a, b, c, d]: [[f32; 3]; 4]) {
    let base = m.0.len() as u32;
    let u = [0, 1, 2].map(|k| b[k] - a[k]);
    let v = [0, 1, 2].map(|k| d[k] - a[k]);
    let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
    let long = n.iter().map(|x| x * x).sum::<f32>().sqrt();
    m.0.extend([a, b, c, d]);
    m.1.extend([n.map(|x| x / long); 4]);
    m.2.extend([[base, base + 1, base + 2], [base, base + 2, base + 3]]);
}

/// The six faces of a box, or five without the top; `inward` turns them to look inside.
fn cuboid(m: &mut Mesh, lo: [f32; 3], hi: [f32; 3], top: bool, inward: bool) {
    let p = |i: usize| [0, 1, 2].map(|k| if i >> k & 1 == 1 { hi[k] } else { lo[k] });
    let faces = [[0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4], [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6]];
    for (i, f) in faces.into_iter().enumerate() {
        if i == 3 && !top {
            continue;
        }
        let mut f = f.map(p);
        if inward {
            f.reverse();
        }
        quad(m, f);
    }
}

fn halving(m: &Mesh, halve: Halve, may_cut: bool) -> Unwrapped {
    unwrap_and_pack_halving(&m.0, &m.1, &m.2, &[], &[], &[], &cfg(), halve, may_cut).unwrap()
}

/// Pixels per metre of each triangle, with the middle of the triangle.
fn densities(pos: &[[f32; 3]], tris: &[[u32; 3]], uvs: &[[f32; 2]]) -> Vec<([f32; 3], f32)> {
    tris.iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| pos[i as usize]);
            let u = [0, 1, 2].map(|k| b[k] - a[k]);
            let v = [0, 1, 2].map(|k| c[k] - a[k]);
            let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            let real = n.iter().map(|x| x * x).sum::<f32>().sqrt();
            let [a2, b2, c2] = t.map(|i| uvs[i as usize]);
            let flat = ((b2[0] - a2[0]) * (c2[1] - a2[1]) - (c2[0] - a2[0]) * (b2[1] - a2[1])).abs();
            ([0, 1, 2].map(|k| (a[k] + b[k] + c[k]) / 3.0), (flat / real).sqrt() * 2048.0)
        })
        .collect()
}

fn plain_density(m: &Mesh) -> f32 {
    let r = unwrap_and_pack_mesh(&m.0, &m.1, &m.2, &[], &[], &[], &cfg()).unwrap();
    densities(&r.0, &r.2, &r.3).iter().map(|d| d.1).fold(f32::MAX, f32::min)
}

/// No two triangles share the middle of one of them in the picture.
fn no_overlap(r: &Unwrapped) {
    let tri = |t: &[u32; 3]| t.map(|i| r.uvs[i as usize]);
    let side = |a: [f32; 2], b: [f32; 2], p: [f32; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    for (i, t) in r.indices.iter().enumerate() {
        let [a, b, c] = tri(t);
        let mid = [(a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0];
        for (j, other) in r.indices.iter().enumerate().filter(|x| x.0 != i) {
            let [a, b, c] = tri(other);
            let s = [side(a, b, mid), side(b, c, mid), side(c, a, mid)];
            assert!(!(s.iter().all(|x| *x > 1e-9) || s.iter().all(|x| *x < -1e-9)), "{i} lies on {j}");
        }
    }
}

fn area(pos: &[[f32; 3]], tris: &[[u32; 3]]) -> f64 {
    tris.iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| pos[i as usize].map(f64::from));
            let u = [0, 1, 2].map(|k| b[k] - a[k]);
            let v = [0, 1, 2].map(|k| c[k] - a[k]);
            let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            0.5 * n.iter().map(|x| x * x).sum::<f64>().sqrt()
        })
        .sum()
}

#[test]
fn a_strip_that_sets_the_scale_alone_is_cut_and_the_shape_stays() {
    let mut m = Mesh::default();
    cuboid(&mut m, [0.0, 0.0, 0.0], [0.02, 0.8, 0.02], true, false);
    let before = plain_density(&m);
    let r = halving(&m, Halve::default(), true);
    let after = densities(&r.positions, &r.indices, &r.uvs).iter().map(|d| d.1).fold(f32::MAX, f32::min);
    assert!(after > 1.4 * before, "{before} -> {after}");
    assert!((area(&r.positions, &r.indices) - area(&m.0, &m.2)).abs() < 1e-7);
    no_overlap(&r);
    // new points lie on edges the post had (its corners and diagonals), with the normal of their face
    for (p, n) in r.positions.iter().zip(&r.normals) {
        let on_edge = m.2.iter().any(|t| {
            (0..3).any(|k| {
                let (a, b) = (m.0[t[k] as usize], m.0[t[(k + 1) % 3] as usize]);
                let ab = [0, 1, 2].map(|i| b[i] - a[i]);
                let ap = [0, 1, 2].map(|i| p[i] - a[i]);
                let s = (0..3).map(|i| ab[i] * ap[i]).sum::<f32>() / ab.iter().map(|x| x * x).sum::<f32>();
                (0.0..=1.0).contains(&s) && (0..3).all(|i| (ap[i] - s * ab[i]).abs() < 1e-6)
            })
        });
        assert!(on_edge, "{p:?}");
        assert_eq!(n.iter().filter(|x| x.abs() == 1.0).count(), 1, "{n:?}");
    }
    // every edge still has its two triangles, going opposite ways: no T-junction was made
    let mut edges = std::collections::HashMap::new();
    for t in &r.indices {
        for k in 0..3 {
            let key = [t[k], t[(k + 1) % 3]].map(|i| r.positions[i as usize].map(f32::to_bits));
            *edges.entry(key).or_insert(0) += 1;
        }
    }
    assert!(edges.iter().all(|(k, n)| *n == 1 && edges.contains_key(&[k[1], k[0]])));
    assert!(!r.seams.is_empty());
    // skinned or painted corners: left alone
    assert_eq!(halving(&m, Halve::default(), false).indices.len(), m.2.len());
}

/// A box inside a box that is closed on all sides, or open at the top.
fn nested(lid: bool) -> Mesh {
    let mut m = Mesh::default();
    cuboid(&mut m, [0.0; 3], [0.3, 0.3, 0.3], lid, false);
    cuboid(&mut m, [0.05; 3], [0.25, 0.25, 0.25], true, false);
    m
}

#[test]
fn only_what_nothing_can_see_gets_half() {
    let shut = nested(true);
    let before = plain_density(&shut);
    let r = halving(&shut, Halve { hidden: true, marked: false }, false);
    no_overlap(&r);
    for (i, (mid, d)) in densities(&r.positions, &r.indices, &r.uvs).into_iter().enumerate() {
        let inner = mid.iter().all(|x| (0.049..0.251).contains(x));
        assert_eq!(r.mat_slots[i] & HALF_SLOT != 0, inner, "{mid:?}");
        if inner {
            assert!(d > 0.4 * before, "{d} {before}");
        } else {
            assert!(d > 1.02 * before, "a seen face lost: {d} {before}");
        }
    }
    // with the top off the inner box can be seen, and nothing changes at all
    let open = nested(false);
    let plain = unwrap_and_pack_mesh(&open.0, &open.1, &open.2, &[], &[], &[], &cfg()).unwrap();
    let r = halving(&open, Halve { hidden: true, marked: false }, true);
    assert_eq!((r.positions, r.indices, r.uvs, r.mat_slots), (plain.0, plain.2, plain.3, plain.4));
}

#[test]
fn a_marked_back_gets_half_and_the_rest_gains() {
    let mut m = Mesh::default();
    cuboid(&mut m, [0.0; 3], [0.4, 0.3, 0.01], true, false);
    let before = plain_density(&m);
    // the face looking along -z
    let slots: Vec<u16> = m.2.iter().map(|t| if m.1[t[0] as usize][2] < -0.5 { HALF_SLOT } else { 0 }).collect();
    let halve = Halve { hidden: false, marked: true };
    let r = unwrap_and_pack_halving(&m.0, &m.1, &m.2, &slots, &[], &[], &cfg(), halve, false).unwrap();
    no_overlap(&r);
    for (i, (_, d)) in densities(&r.positions, &r.indices, &r.uvs).into_iter().enumerate() {
        if slots[i] == 0 {
            assert!(d > 1.02 * before, "{d} {before}");
        } else {
            assert!(d < before, "{d} {before}");
        }
    }
    // without the word nothing is guessed
    let same = unwrap_and_pack_halving(&m.0, &m.1, &m.2, &slots, &[], &[], &cfg(), Halve::default(), false).unwrap();
    let plain = unwrap_and_pack_mesh(&m.0, &m.1, &m.2, &slots, &[], &[], &cfg()).unwrap();
    assert_eq!(same.uvs, plain.3);
}
