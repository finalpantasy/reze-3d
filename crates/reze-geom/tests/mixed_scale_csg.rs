//! A millimeter detail and a full-size part can belong to the same operand.
use reze_geom::{csg::boolean_csg, eval_geom_op, modify::is_watertight, ops::merge_meshes};
use reze_ops::BooleanOp::{Difference, Intersection, Union};
use reze_types::MeshData;
use serde_json::json;

const MM: f64 = 0.001;

fn cube(side: f64, at: [f64; 3]) -> MeshData {
    let b = json!({"op":"box","w":side,"h":side,"d":side});
    let op = json!({"op":"transform","translation":at,"inner":b});
    eval_geom_op(&serde_json::from_value(op).unwrap(), true)
        .unwrap()
        .0
}

fn small_pair() -> [MeshData; 2] {
    [cube(MM, [0.; 3]), cube(MM, [MM / 2., 0., 0.])]
}

fn check_local(m: &MeshData, want: f64) {
    m.validate().unwrap();
    assert!(is_watertight(m));
    // Do not let a correct large volume hide a missing small one.
    let mut local = m.clone();
    local.indices.retain(|tri| {
        tri.iter()
            .all(|&i| m.positions[i as usize].iter().all(|v| v.abs() < 1.))
    });
    let actual = local.signed_volume();
    assert!((actual - want).abs() <= 1e-5 * want, "{actual} vs {want}");
}

#[test]
fn a_distant_component_on_either_operand_does_not_erase_a_local_cut() {
    for (left, right) in [
        (true, None),
        (false, Some(8192.)),
        (true, Some(-8192.)),
        (true, Some(4096.)),
    ] {
        let [mut a, mut b] = small_pair();
        if left {
            a = merge_meshes(&[a, cube(1., [8192., 0., 0.])]).unwrap();
        }
        if let Some(x) = right {
            b = merge_meshes(&[b, cube(1., [x, 0., 0.])]).unwrap();
        }
        let lhs = if left { 1. } else { 0. };
        let rhs = if right.is_some() { 1. } else { 0. };
        for (op, local, far) in [
            (Union, 1.5, lhs + rhs),
            (Difference, 0.5, lhs),
            (Intersection, 0.5, 0.),
        ] {
            let m = boolean_csg(op, &a, &b).unwrap();
            check_local(&m, local * MM.powi(3));
            assert!((m.signed_volume() - far - local * MM.powi(3)).abs() < 1e-8);
        }
    }
}

#[test]
fn cuts_on_independent_axes_keep_all_three_results() {
    let [a, b] = small_pair();
    let a = merge_meshes(&[a, cube(1., [8192., 0., 0.]), cube(1., [0., 16384., 0.])]).unwrap();
    let b = merge_meshes(&[b, cube(1., [8192.5, 0., 0.]), cube(1., [0., 16384.5, 0.])]).unwrap();
    for (op, factor) in [(Union, 1.5), (Difference, 0.5), (Intersection, 0.5)] {
        let m = boolean_csg(op, &a, &b).unwrap();
        check_local(&m, factor * MM.powi(3));
        assert!((m.signed_volume() - 2. * factor).abs() < 1e-8);
    }
}

#[test]
fn a_thin_intersection_keeps_its_represented_width() {
    let a = merge_meshes(&[cube(MM, [0.; 3]), cube(1., [8192., 0., 0.])]).unwrap();
    for shift in [0.99, 0.999, 0.9999] {
        let b = cube(MM, [shift * MM, 0., 0.]);
        let width = f64::from((MM / 2.) as f32) - f64::from(b.bounds().0[0]);
        let m = boolean_csg(Intersection, &a, &b).unwrap();
        check_local(&m, width * MM.powi(2));
    }
}

#[test]
fn an_untouched_part_keeps_its_look_paint_and_uvs_even_when_the_near_part_is_removed() {
    let mut remote = cube(1., [8192., 0., 0.]);
    remote.mat_slots = vec![7; remote.indices.len()];
    remote.colors = remote
        .uvs
        .iter()
        .map(|uv| [uv[0].fract().abs(), 0.25, 0.5, 0.75])
        .collect();
    let a = merge_meshes(&[cube(MM, [0.; 3]), remote.clone()]).unwrap();
    let m = boolean_csg(Difference, &a, &cube(2. * MM, [0.; 3])).unwrap();
    assert_eq!(m.positions, remote.positions);
    assert_eq!(m.indices, remote.indices);
    assert_eq!(m.mat_slots, remote.mat_slots);
    assert_eq!(m.normals, remote.normals);
    assert_eq!(m.colors, remote.colors);
    assert_eq!(m.uvs, remote.uvs);
}

#[test]
fn a_cavity_is_kept_with_its_enclosing_shell() {
    let mut inner = cube(1., [0.; 3]);
    for t in &mut inner.indices {
        t.swap(0, 1);
    }
    let a = merge_meshes(&[cube(4., [0.; 3]), inner, cube(1., [8192., 0., 0.])]).unwrap();
    let b = cube(MM, [0.; 3]);
    let m = boolean_csg(Difference, &a, &b).unwrap();
    assert!((m.signed_volume() - 64.).abs() < 1e-6);
    assert!(boolean_csg(Intersection, &a, &b).is_err());
}

#[test]
fn one_representable_step_of_thickness_survives_a_cut_along_another_axis() {
    for axis in 0..3 {
        let mut a = cube(MM, [0.; 3]);
        let mut b = a.clone();
        for (mesh, shift) in [(&mut a, 0.), (&mut b, (MM / 2.) as f32)] {
            for p in &mut mesh.positions {
                p[axis] = if p[axis] > 0. {
                    8192. + 1. / 1024.
                } else {
                    8192.
                };
                p[(axis + 1) % 3] += shift;
            }
        }
        let m = boolean_csg(Difference, &a, &b).unwrap();
        let expected = MM.powi(2) / 2048.;
        assert!((m.signed_volume() - expected).abs() < 1e-6 * expected);
        assert!(is_watertight(&m));
    }
}

#[test]
fn the_length_of_a_slab_does_not_set_its_minimum_thickness() {
    let op = json!({"op":"box","w":16384.,"h":1.,"d":MM});
    let a = eval_geom_op(&serde_json::from_value(op).unwrap(), true)
        .unwrap()
        .0;
    let mut b = a.clone();
    for p in &mut b.positions {
        p[1] += 0.5;
    }
    let m = boolean_csg(Difference, &a, &b).unwrap();
    assert!((m.signed_volume() - 8.192).abs() < 1e-5);
    assert!(is_watertight(&m));
}
