//! A sector needs two orientable, mappable saw cuts, even with a reversed outline.
use glam::Vec3;
use reze_geom::extrude_lathe::make_lathe;
use reze_types::{MeshData, ScalarInput};
use std::{collections::BTreeMap, f64::consts::PI};

fn sector(p: &[[f64; 2]], a: f64, close: bool) -> reze_types::RezeResult<MeshData> {
    let q: Vec<_> = p.iter().map(|v| v.map(ScalarInput::Number)).collect();
    make_lathe(&q, a, 11, close)
}

const RING: [[f64; 2]; 5] = [
    [0.25, 0.0],
    [0.5, 0.0],
    [0.5, 1.0],
    [0.25, 1.0],
    [0.25, 0.0],
];

fn check_closed(m: &MeshData) {
    assert!(m.closed, "requested solid left open");
    assert!(m.signed_volume() > 0.0);
    assert_eq!(m.mat_slots.len(), m.indices.len());
    assert_eq!(m.positions.len(), m.normals.len());
    assert_eq!(m.positions.len(), m.uvs.len());
    let mut edges = BTreeMap::new();
    for t in &m.indices {
        let [p, q, r] = t.map(|i| Vec3::from(m.positions[i as usize]));
        let face = (q - p).cross(r - p);
        assert!(face.length_squared() > 0.0, "degenerate face {t:?}");
        for i in t {
            let normal = Vec3::from(m.normals[*i as usize]);
            assert!(face.dot(normal) > 0.0, "backwards vertex normal {normal:?}");
        }
        for [a, b] in [[p, q], [q, r], [r, p]] {
            let key = |v: Vec3| v.to_array().map(|x| if x == 0.0 { 0 } else { x.to_bits() });
            let (a, b) = (key(a), key(b));
            let uses: &mut [usize; 2] = edges.entry((a.min(b), a.max(b))).or_default();
            uses[(a < b) as usize] += 1;
        }
    }
    for (e, uses) in edges {
        assert_eq!(uses, [1, 1], "seam has a hole or flipped face at {e:?}");
    }
}

#[test]
fn cut_faces_have_planar_uvs() {
    let m = sector(&RING, 0.78 * PI, true).unwrap();
    check_closed(&m);
    for t in &m.indices {
        let [p, q, r] = t.map(|i| glam::Vec2::from(m.uvs[i as usize]));
        assert!(
            (q - p).perp_dot(r - p) > 1e-8,
            "collapsed or reversed UV triangle {t:?}"
        );
    }
}

#[test]
fn clockwise_and_counterclockwise_seams_are_closed() {
    let mut outline = RING;
    for _ in 0..2 {
        for a in [0.07, PI, 1.65 * PI] {
            let m = sector(&outline, a, true).unwrap();
            check_closed(&m);
            let expected = 0.5 * (0.5f64.powi(2) - 0.25f64.powi(2)) * 11.0 * (a / 11.0).sin();
            assert!((m.signed_volume() - expected).abs() < 1e-6);
        }
        outline.reverse();
    }
}

#[test]
fn sector_from_axis_to_axis_has_no_slit() {
    let mut outline = [[0.0, 0.0], [1.0, 0.0], [1.0, 0.75], [0.75, 1.0], [0.0, 1.0]];
    for _ in 0..2 {
        check_closed(&sector(&outline, PI / 2.0, true).unwrap());
        outline.reverse();
    }
}

#[test]
fn capped_sector_closes_open_radius_profile_like_full_lathe() {
    for outline in [
        [[0.5, 0.0], [0.5, 1.0]],
        [[0.5, 1.0], [0.5, 0.0]],
        [[0.0, 1.0], [0.5, 0.0]],
    ] {
        check_closed(&sector(&outline, PI / 2.0, true).unwrap());
    }
}

#[test]
fn uncapped_sector_stays_open() {
    let m = sector(&RING, PI / 2.0, false).unwrap();
    assert!(!m.closed);
    assert_eq!(m.indices.len(), 4 * 2 * 11);
    let shell = sector(&[[0.5, 0.0], [0.5, 1.0]], PI / 3.0, false).unwrap();
    assert!(!shell.closed);
    assert_eq!(shell.indices.len(), 2 * 11);
}

#[test]
fn rejects_non_finite_angles_and_flat_capped_profiles() {
    assert!(sector(&RING, f64::NAN, true).is_err());
    assert!(sector(&[[0.5, 0.0], [f64::INFINITY, 1.0]], PI, true).is_err());
    assert!(sector(&[[0.5, 0.0], [0.5, f64::NAN]], PI, true).is_err());
    assert!(sector(&[[0.5, 0.0], [0.75, 0.0]], PI / 2.0, true).is_err());
}

#[test]
fn full_turn_needs_no_cut_faces() {
    let ring = sector(&RING, 2.0 * PI, true).unwrap();
    check_closed(&ring);
    assert_eq!(ring.indices.len(), 4 * 2 * 11);
    let solid = sector(&[[0.5, 0.0], [0.5, 1.0]], 2.0 * PI, true).unwrap();
    check_closed(&solid);
    assert_eq!(solid.indices.len(), 4 * 11);
}

#[test]
fn concave_profile_with_repeated_and_collinear_samples_stays_sealed() {
    let mut profile = [
        [0.25, 0.0],
        [1.0, 0.0],
        [1.0, 0.35],
        [1.0, 0.35],
        [0.55, 0.35],
        [0.55, 0.65],
        [1.0, 0.65],
        [1.0, 1.0],
        [0.25, 1.0],
        [0.25, 0.5],
        [0.25, 0.0],
    ];
    for _ in 0..2 {
        check_closed(&sector(&profile, 1.35 * PI, true).unwrap());
        profile.reverse();
    }
}

#[test]
fn near_axis_samples_meet_the_exact_fan_center() {
    let p = [
        [1e-8, 0.0],
        [0.5, 0.0],
        [0.5, 1.0],
        [0.0, 1.0],
        [0.0, 0.5],
        [1e-8, 0.0],
    ];
    check_closed(&sector(&p, 0.75 * PI, true).unwrap());
}

#[test]
fn rejects_a_crossed_outline_even_when_signed_area_is_positive() {
    let p = [[0.1, 0.0], [1.0, 0.0], [0.1, 1.0], [0.6, 1.0], [0.1, 0.0]];
    assert!(sector(&p, PI, true).is_err());
}

#[test]
fn level_endpoints_do_not_fill_the_bore() {
    let mut p = [[0.25, 0.0], [0.25, 1.0], [0.5, 1.0], [0.5, 0.0]];
    for _ in 0..2 {
        let m = sector(&p, PI, true).unwrap();
        check_closed(&m);
        assert!(m.positions.iter().all(|[x, _, z]| x.hypot(*z) > 0.249));
        let ring = sector(&RING, PI, true).unwrap();
        assert!((m.signed_volume() - ring.signed_volume()).abs() < 1e-7);
        p.reverse();
    }
}

#[test]
fn rejects_backtracking_segments_including_across_the_wrap() {
    let mut p = [
        [0.25, 0.0],
        [0.75, 0.0],
        [0.5, 0.0],
        [0.5, 1.0],
        [0.25, 1.0],
    ];
    for _ in 0..p.len() {
        let mut outline = p.to_vec();
        outline.push(p[0]);
        assert!(sector(&outline, PI, true).is_err());
        p.rotate_left(1);
    }
}
