//! Every cap edge has to meet its wall, even when triangulation bridges aligned holes.
use glam::{DVec2, DVec3};
use reze_geom::extrude_lathe::{
    fillet_ring_2d, make_extrude, make_extrude_pro, make_profile_fillet,
};
use reze_ops::OriginMode;
use reze_types::{MeshData, ScalarInput};
use std::collections::BTreeMap;
use std::f64::consts::{PI, TAU};

type Ring = Vec<[ScalarInput; 2]>;

fn ring(points: &[[f64; 2]]) -> Ring {
    points.iter().map(|p| p.map(ScalarInput::Number)).collect()
}

fn slot(x: f64, y: f64) -> Ring {
    ring(&[[x, y], [x, y + 1.], [x + 1., y + 1.], [x + 1., y]])
}

// Compare the actual positions across the normal and UV splits. A signed count
// alone could miss coincident faces and a tolerance weld could hide a crack.
fn check(m: &MeshData, area: f64, depth: f64, expected: usize) {
    let mut edges = BTreeMap::new();
    let mut caps = [0.; 2];
    let end = (depth * 0.5) as f32;
    for t in &m.indices {
        let p = t.map(|i| m.positions[i as usize]);
        let [a, b, c] = p.map(|v| DVec3::from(v.map(f64::from)));
        let n = (b - a).cross(c - a);
        assert!(n.length_squared() > 0., "collapsed triangle {p:?}");
        for side in 0..2 {
            let z = if side == 0 { -end } else { end };
            if p.iter().all(|v| v[2] == z) {
                assert!(n.z * f64::from(z) > 0., "inverted cap {p:?}");
                caps[side] += n.z.abs() * 0.5;
            }
        }
        for j in 0..3 {
            let a = p[j].map(f32::to_bits);
            let b = p[(j + 1) % 3].map(f32::to_bits);
            let count = edges.entry((a.min(b), a.max(b))).or_insert([0u32; 2]);
            count[usize::from(a > b)] += 1;
        }
    }
    for cap in caps {
        assert!((cap - area).abs() <= area * 2e-6, "area {cap} vs {area}");
    }
    let unmatched = edges.values().filter(|&&n| n != [1, 1]).count();
    assert_eq!(unmatched, 0, "unpaired or repeated edges");
    assert_eq!(m.indices.len(), expected);
    assert_eq!(m.mat_slots.len(), expected);
    assert!(m.closed);
}

fn sharp(outer: &Ring, holes: &[Ring], area: f64) {
    let m = make_extrude(outer, holes, 0.002).unwrap();
    let n = outer.len() + holes.iter().map(Vec::len).sum::<usize>();
    check(&m, area, 0.002, 4 * (n + holes.len() - 1));
}

fn plate() -> Ring {
    ring(&[[0., 0.], [10., 0.], [10., 3.], [0., 3.]])
}

#[test]
fn three_aligned_slots() {
    sharp(&plate(), &[slot(1., 1.), slot(4., 1.), slot(7., 1.)], 27.);
}

#[test]
fn concave_stencil_bridges_an_outer_notch() {
    let outer = ring(&[
        [0., 0.],
        [8., 0.],
        [8., 5.],
        [0., 5.],
        [0., 4.],
        [2., 4.],
        [2., 2.],
        [0., 2.],
    ]);
    let cut = ring(&[[4., 2.], [4., 3.], [6., 3.], [6., 2.]]);
    sharp(&outer, &[cut], 34.);
}

#[test]
fn collinear_outer_samples_still_meet_the_walls() {
    let outer = ring(&[[0., 0.], [1., 0.], [2., 0.], [3., 0.], [3., 1.], [0., 1.]]);
    sharp(&outer, &[], 3.);
}

#[test]
fn staggered_slots_preserve_their_area() {
    sharp(&plate(), &[slot(1., 1.), slot(4., 1.2), slot(7., 0.9)], 27.);
}

#[test]
fn three_rows_in_shuffled_order_and_reversed_winding() {
    let mut outer = ring(&[[0., 0.], [100., 0.], [100., 10.], [0., 10.]]);
    outer.reverse();
    let holes: Vec<_> = (0..96)
        .map(|i| {
            let j = (i * 19) % 96;
            let mut h = slot((j % 32) as f64 * 3. + 1., (j / 32) as f64 * 3. + 1.);
            h.rotate_left(j % 4);
            if i % 2 == 0 {
                h.reverse();
            }
            h
        })
        .collect();
    sharp(&outer, &holes, 904.);
}

#[test]
fn beveled_aligned_slots_keep_the_inset_rim() {
    let mut warnings = Vec::new();
    let holes = [slot(1., 1.), slot(4., 1.), slot(7., 1.)];
    let r = 0.045;
    for segments in [1, 3, 6] {
        let m = make_extrude_pro(
            &plate(),
            &holes,
            0.2,
            Some(r),
            segments,
            OriginMode::Center,
            &mut warnings,
        )
        .unwrap();
        assert!(warnings.is_empty());
        let area = (10. - 2. * r) * (3. - 2. * r) - 3. * (1. + 2. * r).powi(2);
        let n = 16;
        let caps = 2 * (n + 2 * holes.len() - 2);
        check(&m, area, 0.2, caps + 2 * n * (2 * segments as usize + 1));
    }
}

#[test]
fn stamped_plate_with_millimeter_cutouts() {
    let outer = ring(&[[0., 0.], [0.08, 0.], [0.08, 0.018], [0., 0.018]]);
    let holes: Vec<_> = (0..12)
        .map(|j| {
            let x = 0.004 + 0.006 * j as f64;
            ring(&[
                [x, 0.003],
                [x, 0.015],
                [x + 0.002, 0.015],
                [x + 0.002, 0.003],
            ])
        })
        .collect();
    sharp(&outer, &holes, 0.08 * 0.018 - 12. * 0.002 * 0.012);
}

#[test]
fn bevel_ending_at_zero_matches_cap_exactly() {
    let r = 0.001;
    let outer = ring(&[[-r, -r], [0.05, -r], [0.05, 0.02], [-r, 0.02]]);
    let mut warnings = Vec::new();
    let m = make_extrude_pro(
        &outer,
        &[],
        0.005,
        Some(r),
        3,
        OriginMode::Center,
        &mut warnings,
    )
    .unwrap();
    assert!(warnings.is_empty());
    check(&m, (0.05 - r) * (0.02 - r), 0.005, 4 + 8 * 7);
}

#[test]
fn hole_outside_the_outline_cannot_be_a_closed_solid() {
    let holes = [slot(-3., 1.)];
    assert!(make_extrude(&plate(), &holes, 0.002).is_err());
    assert!(make_extrude_pro(
        &plate(),
        &holes,
        0.2,
        Some(0.02),
        3,
        OriginMode::Center,
        &mut Vec::new()
    )
    .is_err());
}

#[test]
fn sloping_row_survives_mesh_precision() {
    // The lower corners line up in f64 but the slope is no longer exact in f32.
    // Some valid ears along that line reverse after writing the vertex buffer.
    let mut outer = ring(&[[0., 0.], [16., 0.], [16., 4.], [0., 4.]]);
    let mut holes: Vec<_> = (0..5)
        .map(|i| slot(1. + 3. * i as f64, 1. + i as f64 / 12.))
        .collect();
    sharp(&outer, &holes, 59.);
    for p in outer.iter_mut().chain(holes.iter_mut().flatten()) {
        if let [ScalarInput::Number(x), ScalarInput::Number(y)] = p {
            (*x, *y) = (-*y, *x);
        }
    }
    sharp(&outer, &holes, 59.);
}

#[test]
fn f32_collapsed_profile_cannot_be_a_closed_solid() {
    let outer = ring(&[[100., 0.], [100.000001, 0.], [100.000001, 1.], [100., 1.]]);
    assert!(make_extrude(&outer, &[], 0.002).is_err());
}

fn polygon(n: usize, radius: f64, x: f64, winding: f64) -> Vec<[f64; 2]> {
    (0..n)
        .map(|i| {
            let t = winding * (i as f64 / n as f64) * TAU;
            [x + radius * t.cos(), radius * t.sin()]
        })
        .collect()
}

// The straight side ends at |z| = depth/2 - bevel, even on a multi-step rim.
fn bevel(m: &MeshData, depth: f64) -> f64 {
    let end = m
        .positions
        .iter()
        .map(|p| p[2].abs())
        .fold(f32::INFINITY, f32::min);
    depth * 0.5 - f64::from(end)
}

#[test]
fn hose_collar_keeps_material_between_hex_flats_and_bore() {
    let c6 = (PI / 6.).cos();
    let c24 = (PI / 24.).cos();
    // Coiled hose with a 3 mm wire. The untrimmed bevel crossed the bore
    // by 55 microns at each flat. The 9 mm routed hose is a clear control.
    for (wire, wall, depth, requested) in [
        (0.003, 0.004, 0.028 * 0.44, 0.0015),
        (0.009, 0.00783, 0.0162 * 0.44, 0.0162 * 0.11),
    ] {
        let inner = (wire + 0.00065) / c24 + 0.0001;
        let outer = inner + wall;
        let limit = (outer * c6 - inner) / (1. + 1. / c24);
        for segments in [1, 3, 6] {
            let mut warnings = Vec::new();
            let m = make_extrude_pro(
                &ring(&polygon(6, outer, 0., 1.)),
                &[ring(&polygon(24, inner, 0., -1.))],
                depth,
                Some(requested),
                segments,
                OriginMode::Center,
                &mut warnings,
            )
            .unwrap();
            let r = bevel(&m, depth);
            if requested > limit {
                assert!(r > 0.9 * limit && r < limit, "{r} vs {limit}");
                assert_eq!(warnings.len(), 1);
                assert!(warnings[0].contains("rim_bevel"));
            } else {
                assert!((r - requested).abs() < 1e-9);
                assert!(warnings.is_empty());
            }
            let area = 3. * (outer - r / c6).powi(2) * (TAU / 6.).sin()
                - 12. * (inner + r / c24).powi(2) * (TAU / 24.).sin();
            check(&m, area, depth, 60 + 60 * (2 * segments as usize + 1));
        }
    }
}

// Signed area of a parallel polygon from its perimeter and corner angles.
// This is independent of the cap triangulation and the offset vertex buffer.
fn parallel_area(points: &[[f64; 2]], r: f64) -> f64 {
    let n = points.len();
    let p = |i: usize| DVec2::from(points[i % n]);
    (0..n)
        .map(|i| {
            let (a, b, c) = (p(i), p(i + 1), p(i + 2));
            let (e, f) = (b - a, c - b);
            let half_tan = e.perp_dot(f) / (e.length() * f.length() + e.dot(f));
            0.5 * a.perp_dot(b) - r * e.length() + r * r * half_tan
        })
        .sum()
}

#[test]
fn routed_clip_bevel_stays_clear_of_the_bolt_hole() {
    for (hose, bend) in [(0.009_f64, 0.05), (0.008, 0.045)] {
        let depth = hose * 1.4;
        let deflection = (depth * 0.5).powi(2) / (2. * bend);
        let inner = (hose + deflection + 0.0002 + 0.00065) / (PI / 24.).cos() + 0.0001;
        let outer = inner + hose * 0.45;
        let x = outer + hose * 1.2;
        let y = outer * 0.55;
        let mut tab: Vec<_> = (0..=20)
            .map(|i| {
                let t = (i as f64 / 20.) * (TAU - 1.16) + 0.58;
                [outer * t.cos(), outer * t.sin()]
            })
            .collect();
        tab.extend([[x, -y], [x, y]]);
        let bore = polygon(24, inner, 0., -1.);
        let bolt = polygon(12, y * 0.42, (outer + x) * 0.5, -1.);
        let fillet = hose * 0.3;
        let mut warnings = Vec::new();
        let m = make_profile_fillet(
            &ring(&tab),
            &[ring(&bore), ring(&bolt)],
            fillet,
            2,
            depth,
            Some(0.0012),
            1,
            OriginMode::Center,
            &mut warnings,
        )
        .unwrap();
        let r = bevel(&m, depth);
        assert!(r > 0.0008 && r < 0.0012);
        assert_eq!(
            warnings.iter().filter(|w| w.contains("rim_bevel")).count(),
            1
        );
        let area = [&tab, &bore, &bolt]
            .into_iter()
            .map(|p| {
                let rounded = fillet_ring_2d(p, fillet, 2).0;
                parallel_area(&rounded, r)
            })
            .sum();
        check(&m, area, depth, 2 * 179 + 6 * 177);
    }
}

#[test]
fn close_cutouts_can_limit_each_other_but_overlapping_outlines_fail() {
    for spacing in [1.1, 1.003, 0.95] {
        let mut warnings = Vec::new();
        let result = make_extrude_pro(
            &plate(),
            &[slot(1., 1.), slot(1. + spacing, 1.)],
            0.4,
            Some(0.15),
            1,
            OriginMode::Center,
            &mut warnings,
        );
        if spacing < 1. {
            assert!(result.is_err());
            continue;
        }
        let m = result.unwrap();
        let r = bevel(&m, 0.4);
        let limit = (spacing - 1.) * 0.5;
        assert!(r > 0.9 * limit && r < limit);
        assert_eq!(warnings.len(), 1);
        let area = (10. - 2. * r) * (3. - 2. * r) - 2. * (1. + 2. * r).powi(2);
        check(&m, area, 0.4, 2 * 14 + 6 * 12);
    }
}
