//! Independent sections, cavities and islands cut by the same plane.
use reze_geom::{modify, ops::merge_meshes, primitives::make_box};
use reze_ops::{Edit, Modifier, Select};
use reze_types::MeshData;

fn shell(x: f32, y: f32, half: f64, cavity: bool) -> MeshData {
    let d = 2.0 * half;
    let mut mesh = make_box(d, d, d, [1; 3]).unwrap();
    for p in &mut mesh.positions {
        p[0] += x;
        p[1] += y;
    }
    if cavity {
        for t in &mut mesh.indices {
            t.swap(1, 2);
        }
        for n in &mut mesh.normals {
            *n = n.map(|v| -v);
        }
    }
    mesh
}

fn cut(parts: &[MeshData], side: f64, expected_area: f64) -> MeshData {
    let src = merge_meshes(parts).unwrap();
    src.validate().unwrap();
    let op = Modifier::Slice {
        point: [0.; 3].map(Into::into),
        normal: [0., 0., side],
    };
    let result = modify::apply(&src, None, &op, &mut vec![]).unwrap();
    result.validate().unwrap();
    assert!(modify::is_watertight(&result));
    assert!((result.signed_volume() - src.signed_volume() * 0.5).abs() < 1e-6);
    let mut area = 0.;
    for tri in &result.indices {
        let [a, b, c] = tri.map(|i| result.positions[i as usize].map(f64::from));
        if a[2] == 0. && b[2] == 0. && c[2] == 0. {
            let signed = ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])) * 0.5;
            assert!(signed * side < 0., "backwards or collapsed cap");
            area += signed.abs();
        }
    }
    assert_eq!(area, expected_area);
    result
}

#[test]
fn adjacent_solids_do_not_share_a_cap() {
    let row: Vec<_> = (0..32)
        .map(|i| shell(i as f32 * 3., 0., 1., false))
        .collect();
    let m = cut(&row, 1., 128.);
    for t in &m.indices {
        let [a, b, c] = t.map(|i| (m.positions[i as usize][0] / 3.).round());
        assert!(a == b && b == c);
    }
}

#[test]
fn each_hole_belongs_to_the_smallest_enclosing_outline() {
    // Both the outer body and its island enclose the innermost cavity.
    let mut parts = [
        shell(0., 0., 4., false),
        shell(0., 0., 3., true),
        shell(0., 0., 2., false),
        shell(0., 0., 1., true),
    ];
    for side in [1., -1.] {
        cut(&parts, side, 64. - 36. + 16. - 4.);
        parts.reverse();
    }
}

#[test]
fn several_holes_per_body_work_in_interleaved_order() {
    let mut parts = Vec::new();
    for (dx, half, cavity) in [(2., 1., true), (0., 4., false), (-2., 1., true)] {
        for i in 0..8 {
            parts.push(shell(dx, i as f32 * 10., half, cavity));
        }
    }
    let a = cut(&parts, 1., 8. * (64. - 8.));
    let b = cut(&parts, 1., 8. * (64. - 8.));
    assert!(a == b);
}

#[test]
fn inset_on_a_cut_with_a_hole_stays_closed() {
    let section = cut(
        &[shell(0., 0., 2., false), shell(0., 0., 1., true)],
        1.,
        12.,
    );
    let op = Modifier::Faces {
        select: Select::Inside {
            min: [(-3.).into(), (-3.).into(), (-0.01).into()],
            max: [3.0.into(), 3.0.into(), 0.01.into()],
        },
        edits: vec![Edit::Inset(0.125.into())],
    };
    let out = modify::apply(&section, None, &op, &mut vec![]).unwrap();
    out.validate().unwrap();
    assert!(modify::is_watertight(&out));
    assert!((out.signed_volume() - section.signed_volume()).abs() < 1e-6);
}
