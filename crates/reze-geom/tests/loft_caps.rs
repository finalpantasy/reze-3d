//! Closed lofts must cap the section outline, including reentrant corners.
use glam::{DVec2, DVec3};
use reze_geom::eval_geom_op;
use reze_ops::GeomOp;
use reze_types::{MeshData, RezeResult, ScalarInput};
use std::collections::BTreeMap;

const SLOT: [[f64; 2]; 8] = [
    [0., 0.],
    [4., 0.],
    [4., 4.],
    [3., 4.],
    [3., 1.],
    [1., 1.],
    [1., 4.],
    [0., 4.],
];
const BOX: [[f64; 2]; 4] = [[0., 0.], [2., 0.], [2., 1.], [0., 1.]];

fn section(ring: &[[f64; 2]], z: f64) -> Vec<DVec3> {
    ring.iter().map(|&[x, y]| DVec3::new(x, y, z)).collect()
}

fn loft(rings: &[Vec<DVec3>], closed: bool) -> RezeResult<MeshData> {
    let sections = rings
        .iter()
        .map(|ring| {
            ring.iter()
                .map(|p| p.to_array().map(ScalarInput::Number))
                .collect()
        })
        .collect();
    eval_geom_op(&GeomOp::Loft { sections, closed }, closed).map(|(mesh, _)| mesh)
}

fn point(m: &MeshData, i: u32) -> DVec3 {
    DVec3::from(m.positions[i as usize].map(f64::from))
}

fn face(m: &MeshData, t: [u32; 3]) -> DVec3 {
    let [a, b, c] = t.map(|i| point(m, i));
    (b - a).cross(c - a)
}

fn check_surface(m: &MeshData, walls: usize) {
    assert!(m.closed);
    m.validate().unwrap();
    assert_eq!(m.mat_slots.len(), m.indices.len());
    let mut edges = BTreeMap::new();
    for (j, &t) in m.indices.iter().enumerate() {
        let n = face(m, t);
        assert!(n.length_squared() > 0., "zero area at {t:?}");
        for i in 0..3 {
            let key = |k: usize| m.positions[t[k % 3] as usize].map(f32::to_bits);
            let (a, b) = (key(i), key(i + 1));
            let count: &mut [u32; 2] = edges.entry((a.min(b), a.max(b))).or_default();
            count[(a < b) as usize] += 1;
        }
        if j >= walls {
            let [a, b, c] = t.map(|i| DVec2::from(m.uvs[i as usize].map(f64::from)));
            assert!(
                (b - a).perp_dot(c - a) > 0.,
                "collapsed or reversed cap UV {t:?}"
            );
            for v in [a, b, c] {
                assert!(v.min_element() >= 0. && v.max_element() <= 1.);
            }
        }
    }
    for (edge, count) in edges {
        assert_eq!(count, [1, 1], "unpaired or reversed edge {edge:?}");
    }
}

#[test]
fn slot_stays_empty_for_both_ring_and_section_orders() {
    // The average of these vertices lies in air. A center fan gives the
    // right signed volume only because its backwards triangles cancel.
    let mut ring = SLOT;
    for _ in 0..2 {
        for order in [[0., 2.], [2., 0.]] {
            let m = loft(&order.map(|z| section(&ring, z)), true).unwrap();
            let mut area = [0.; 2];
            for &t in &m.indices[2 * ring.len()..] {
                let side = (point(&m, t[0]).z > 0.) as usize;
                let f = face(&m, t);
                assert!(f.z * [-1., 1.][side] > 0., "cap folds into slot at {t:?}");
                area[side] += f.length() * 0.5;
            }
            assert_eq!(area, [10., 10.]);
            assert!((m.signed_volume() - 20.).abs() < 1e-9);
            check_surface(&m, 2 * ring.len());
        }
        ring.reverse();
    }
}

#[test]
fn sloped_ends_have_separate_texture_charts_and_no_holes() {
    let mut rings = [section(&SLOT, 0.), section(&SLOT, 1.), section(&SLOT, 2.)];
    for p in &mut rings[2] {
        p.z += p.x * 0.5 - p.y * 0.125;
    }
    for ring in &mut rings {
        for p in ring {
            *p = DVec3::new(p.z, p.x, p.y) * 0.001;
        }
    }
    let m = loft(&rings, true).unwrap();
    check_surface(&m, 4 * SLOT.len());
}

#[test]
fn flat_caps_do_not_round_or_pull_the_wall_normals() {
    let rings = [section(&BOX, 0.), section(&BOX, 1.)];
    let open = loft(&rings, false).unwrap();
    let m = loft(&rings, true).unwrap();
    assert_eq!(&m.normals[..open.normals.len()], &open.normals);
    for &t in &m.indices[open.indices.len()..] {
        for i in t {
            let normal = DVec3::from(m.normals[i as usize].map(f64::from));
            assert!(normal.dot(face(&m, t).normalize()) > 0.99999);
        }
    }
    check_surface(&m, open.indices.len());
}

#[test]
fn keep_collinear_wall_samples_and_nonplanar_fan() {
    let mut ring = BOX.to_vec();
    ring.insert(1, [1., 0.]);
    let mut top = section(&ring, 1.);
    top[3].z += 0.25;
    let m = loft(&[section(&ring, 0.), top], true).unwrap();
    check_surface(&m, 2 * ring.len());
}

#[test]
fn degenerate_and_crossed_ends_are_not_solids() {
    for ring in [
        [[0., 0.], [1., 0.], [2., 0.], [3., 0.]],
        [[0., 0.], [2., 0.], [2., 0.], [0., 1.]],
        [[0., 0.], [3., 0.], [0., 2.], [2., 2.]],
    ] {
        assert!(loft(&[section(&BOX, 0.), section(&ring, 1.)], true).is_err());
    }
}

#[test]
fn open_loft_retains_its_wall_and_split_u_seam() {
    let rings = [section(&SLOT, 0.), section(&SLOT, 1.)];
    let m = loft(&rings, false).unwrap();
    assert!(!m.closed);
    assert_eq!(m.indices.len(), 2 * SLOT.len());
    assert_eq!(m.positions.len(), 2 * (SLOT.len() + 1));
    for i in [0, SLOT.len() + 1] {
        assert_eq!(m.positions[i], m.positions[i + SLOT.len()]);
        assert_eq!(m.normals[i], m.normals[i + SLOT.len()]);
        assert_eq!(m.uvs[i][0], 0.);
        assert_eq!(m.uvs[i + SLOT.len()][0], 1.);
    }
}

#[test]
fn rotated_comb_keeps_every_subdivided_edge_and_area() {
    // Several separated teeth end on one line. After storage the line
    // differs by a few ulps, not enough to treat as extra corners.
    let mut path = vec![[0., 0.], [12., 0.], [12., 4.]];
    for i in (1..=5).rev() {
        let x = 2. * i as f64;
        path.extend([[x + 1., 4.], [x + 1., 1.], [x, 1.], [x, 4.]]);
    }
    path.push([0., 4.]);
    let q = glam::DQuat::from_euler(glam::EulerRot::YXZ, 0.247, 0.153, 0.067);
    for steps in [1, 4] {
        let mut ring = Vec::new();
        for i in 0..path.len() {
            let a = DVec2::from(path[i]);
            let b = DVec2::from(path[(i + 1) % path.len()]);
            for j in 0..steps {
                ring.push(a.lerp(b, j as f64 / steps as f64).to_array());
            }
        }
        let rings = [0., 2.].map(|z| {
            section(&ring, z)
                .into_iter()
                .map(|p| (q * p + DVec3::new(7., -3., 1.)) * 0.001)
                .collect()
        });
        let m = loft(&rings, true).unwrap();
        let walls = 2 * ring.len();
        check_surface(&m, walls);
        let area: f64 = m.indices[walls..]
            .iter()
            .map(|&t| face(&m, t).length() * 0.5)
            .sum();
        assert!((area / 1e-6 - 66.).abs() < 0.001, "wrong cap area {area}");
    }
}

#[test]
fn consistent_explicit_endpoints_do_not_add_a_second_seam() {
    let sections = [0., 1., 2.].map(|z| section(&SLOT, z));
    let expected = loft(&sections, true).unwrap();
    let mut wrapped = sections;
    for ring in &mut wrapped {
        ring.push(ring[0]);
    }
    assert_eq!(loft(&wrapped, true).unwrap(), expected);
    wrapped[1].last_mut().unwrap().y += 0.5;
    assert!(loft(&wrapped, true).is_err());
}

#[test]
fn end_texture_axes_do_not_turn_when_the_outline_reverses() {
    let mut a = [0., 2.].map(|z| section(&SLOT, z));
    let reference = loft(&a, true).unwrap();
    let start = 2 * (SLOT.len() + 1);
    for flip in [true, false] {
        if flip {
            for section in &mut a {
                section.reverse();
            }
        } else {
            a.reverse();
        }
        let m = loft(&a, true).unwrap();
        for i in start..m.positions.len() {
            let j = (start..reference.positions.len())
                .find(|&j| reference.positions[j] == m.positions[i])
                .unwrap();
            let err = (DVec2::from(m.uvs[i].map(f64::from))
                - DVec2::from(reference.uvs[j].map(f64::from)))
            .abs();
            assert!(err.max_element() < 1e-6);
        }
    }
}
