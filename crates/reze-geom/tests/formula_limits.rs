//! Edge refinement must preserve a real face or report that it cannot.
use glam::DVec3;
use reze_geom::formula::formula_warp_mesh;
use reze_ops::Modifier;
use reze_types::MeshData;

fn corner(origin: f32, side: f32, axis: usize) -> MeshData {
    let turn = |mut p: [f32; 3]| {
        p.rotate_right(axis);
        p
    };
    MeshData {
        positions: vec![
            turn([origin, 0., 0.]),
            turn([origin + side, 0., 0.]),
            turn([origin, side, 0.]),
        ],
        normals: vec![turn([0., 0., 1.]); 3],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
        indices: vec![[0, 1, 2]],
        ..Default::default()
    }
}

#[test]
fn a_midpoint_cannot_land_on_a_side_or_repeat_an_endpoint() {
    for axis in 0..3 {
        let m = corner(8192., 1. / 1024., axis);
        m.validate().unwrap();
        let saved = m.clone();
        // At 1 mm only the diagonal is long. Its rounded midpoint lies on
        // another side. At 0.5 mm the first edge would repeat forever.
        for edge in [0.001, 0.0005] {
            let error = formula_warp_mesh(&m, [None; 3], Some(edge), 38.)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("max_edge") && error.contains("precision"),
                "{error}"
            );
            assert_eq!(m, saved);
        }
        let coarse = formula_warp_mesh(&m, [None; 3], Some(0.002), 38.).unwrap();
        assert_eq!(coarse.positions, m.positions);
        assert_eq!(coarse.indices, m.indices);
    }
}

#[test]
fn representable_distant_splits_keep_area_winding_and_edge_lengths() {
    for origin in [8192., -8192.] {
        for axis in 0..3 {
            let side = 1. / 128.;
            let m = corner(origin, side, axis);
            let edge = 0.0015;
            let out = formula_warp_mesh(&m, [None; 3], Some(edge), 38.).unwrap();
            out.validate().unwrap();
            assert!(out.indices.len() > 1);
            let mut area = 0.;
            for t in &out.indices {
                let p = t.map(|i| DVec3::from_array(out.positions[i as usize].map(f64::from)));
                for i in 0..3 {
                    assert!(p[i].distance(p[(i + 1) % 3]) <= edge);
                }
                let twice = (p[1] - p[0]).cross(p[2] - p[0])[(axis + 2) % 3];
                assert!(twice > 0.);
                area += twice;
            }
            assert_eq!(area, f64::from(side).powi(2));
        }
    }
}

#[test]
fn displacement_obeys_the_same_coordinate_precision_limit() {
    let m = corner(8192., 1. / 1024., 0);
    let displacement = Modifier::Displace {
        amount: 0.0001.into(),
        size: 0.004.into(),
        seed: 17,
    };
    let error = reze_geom::modify::apply(&m, None, &displacement, &mut vec![])
        .unwrap_err()
        .to_string();
    assert!(error.contains("precision"), "{error}");
}

#[test]
fn a_rounded_split_cannot_move_a_short_edge_out_of_its_face() {
    // This triangle needs several cuts. Checking only that a rounded
    // midpoint is distinct from both endpoints can lose 80% of the area.
    let mut m = corner(0., 1., 0);
    m.positions = [[2., 0.], [1., 2.], [3., 3.]]
        .map(|[x, y]| [8192. + x / 1024., 8192. + y / 1024., 0.])
        .to_vec();
    let error = formula_warp_mesh(&m, [None; 3], Some(0.0015), 38.)
        .unwrap_err()
        .to_string();
    assert!(error.contains("precision"), "{error}");
}

#[test]
fn an_internal_diagonal_can_shift_within_a_flat_face() {
    let mut m = reze_geom::primitives::make_box(0.01, 0.01, 0.01, [1; 3]).unwrap();
    for p in &mut m.positions {
        p[0] += 5.;
        p[1] += 0.013;
    }
    let out = formula_warp_mesh(&m, [None; 3], Some(0.001), 38.).unwrap();
    out.validate().unwrap();
    assert_eq!(out.bounds(), m.bounds());
    assert!(out.indices.len() > m.indices.len());
    assert!(reze_geom::modify::is_watertight(&out));
    let volume = m.signed_volume();
    assert!((out.signed_volume() - volume).abs() < 1e-6 * volume.abs());
}
