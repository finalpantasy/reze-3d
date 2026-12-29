//! A full circuit is the same sweep with or without explicit endpoints.
use glam::DVec3;
use reze_geom::{
    eval_geom_op,
    modify::{is_watertight, Path},
};
use reze_ops::GeomOp;
use reze_types::{MeshData, RezeResult, ScalarInput};
use std::f64::consts::TAU;

const BEAM: [[f64; 2]; 4] = [[-0.05, 0.], [0.05, 0.], [0.05, 0.2], [-0.05, 0.2]];

struct Route {
    points: Vec<DVec3>,
    degrees: Vec<f64>,
    length: f64,
}

impl Route {
    fn new(points: Vec<DVec3>, degrees: Vec<f64>) -> Self {
        let banks: Vec<_> = degrees.iter().map(|b| b.to_radians()).collect();
        let length = Path::banked(&points, &banks).unwrap().length();
        Self {
            points,
            degrees,
            length,
        }
    }

    fn circuit(roll: bool) -> Self {
        let mut points = Vec::new();
        let mut degrees = Vec::new();
        for i in 0..=12 {
            let a = TAU * (i % 12) as f64 / 12.;
            let height = if roll { (2. * a).sin() } else { 1. };
            points.push(DVec3::new(10. * a.sin(), height, 10. * a.cos()));
            degrees.push(if roll { 30. * i as f64 } else { 30. });
        }
        Self::new(points, degrees)
    }

    fn sweep(&self, ring: &[[f64; 2]], span: Option<[f64; 2]>) -> RezeResult<MeshData> {
        let op = GeomOp::SweepProfile {
            path: self
                .points
                .iter()
                .map(|p| p.to_array().map(ScalarInput::Number))
                .collect(),
            banks: Some(self.degrees.clone()),
            span,
            profile: ring.iter().map(|q| q.map(ScalarInput::Number)).collect(),
            scales: vec![],
            twists_deg: vec![],
            curve_samples: 1,
            cap_ends: true,
            corner_fillet: None,
            fillet_segs: 1,
            closed_curve: false,
        };
        eval_geom_op(&op, true).map(|(mesh, _)| mesh)
    }

    fn check_circuit(&self, profile: &[[f64; 2]], span: [f64; 2]) {
        let implicit = self.sweep(profile, None).unwrap();
        let explicit = self.sweep(profile, Some(span)).unwrap();
        assert!(is_watertight(&implicit));
        assert_eq!(
            explicit.indices.len(),
            implicit.indices.len(),
            "extra end faces"
        );
        assert!(is_watertight(&explicit));
        assert!(explicit == implicit, "full circuit changed at the seam");
    }
}

#[test]
fn explicit_round_rail_has_no_internal_caps() {
    let route = Route::circuit(false);
    let rim: Vec<_> = (0..24)
        .map(|i| {
            let a = TAU * i as f64 / 24.;
            [0.5 + 0.05 * a.cos(), 0.05 * a.sin()]
        })
        .collect();
    route.check_circuit(&rim, [0., route.length]);
}

#[test]
fn rolled_concave_sweep_meets_itself_in_both_orders() {
    let route = Route::circuit(true);
    let mut rim = [
        [0., 0.],
        [0.1, 0.],
        [0.1, 0.1],
        [0.04, 0.1],
        [0.04, 0.2],
        [0., 0.2],
        [0., 0.],
    ];
    for _ in 0..2 {
        route.check_circuit(&rim, [0., route.length]);
        rim.reverse();
    }
}

#[test]
fn clamped_distances_also_cover_the_whole_loop() {
    let route = Route::circuit(false);
    route.check_circuit(&BEAM, [-5e-7, route.length + 5e-7]);
}

#[test]
fn roundoff_in_a_serialized_length_does_not_split_the_loop() {
    let route = Route::circuit(false);
    // A line's points and its span are decoded separately.
    route.check_circuit(&BEAM, [0., f64::from_bits(route.length.to_bits() - 3)]);
}

#[test]
fn actual_cuts_keep_both_caps_even_close_to_the_seam() {
    let route = Route::circuit(false);
    for span in [
        [0., route.length - 5e-7],
        [5e-7, route.length],
        [0., route.length - 2e-9],
        [0.4, 2.1],
    ] {
        let mesh = route.sweep(&BEAM, Some(span)).unwrap();
        // Each pair of rings contributes 8 triangles, plus 2 at each end.
        assert_eq!(mesh.indices.len() % 8, 4);
        assert!(is_watertight(&mesh));
        assert!(mesh.signed_volume() > 0.);
    }
}

#[test]
fn full_open_span_is_still_a_solid_with_two_ends() {
    let route = Route::new(vec![DVec3::ZERO, DVec3::Z * 10.], vec![0.; 2]);
    let mesh = route.sweep(&BEAM, Some([0., route.length])).unwrap();
    assert_eq!(mesh.indices.len(), 12);
    assert!(mesh == route.sweep(&BEAM, None).unwrap());
    assert!(is_watertight(&mesh));
    assert!((mesh.signed_volume() - 0.2).abs() < 1e-6);
}

#[test]
fn invalid_span_is_not_treated_as_a_closed_loop() {
    let route = Route::circuit(false);
    for span in [[1., 1.], [-2e-6, route.length], [0., route.length + 2e-6]] {
        assert!(route.sweep(&BEAM, Some(span)).is_err());
    }
}
