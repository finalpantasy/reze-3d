//! A seam repair must not turn a collection of open faces into a solid.
use reze_geom::{csg::boolean_csg, modify::is_watertight};
use reze_ops::BooleanOp::{Difference, Union};
use reze_types::MeshData;

fn tetrahedron(x: f32) -> MeshData {
    MeshData {
        positions: vec![[x, 0., 0.], [x + 1., 0., 0.], [x, 1., 0.], [x, 0., 1.]],
        normals: vec![[1., 0., 0.]; 4],
        uvs: vec![[0.; 2]; 4],
        indices: vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]],
        closed: true,
        ..Default::default()
    }
}

fn pair(size: f32, gap: f32) -> MeshData {
    let mut m = MeshData::default();
    for x in [-gap / 2., gap / 2.] {
        m.positions
            .extend([[x, 0., 0.], [x, size, 0.], [x, size, size], [x, 0., size]]);
        m.normals.extend([[x.signum(), 0., 0.]; 4]);
        m.uvs.extend([[0.; 2]; 4]);
    }
    m.indices = vec![[0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7]];
    m
}

#[test]
fn boolean_does_not_weld_two_open_sheets_into_one_solid() {
    for size in [0.1, 10.] {
        let m = pair(size, size * 8e-7);
        assert!(m.signed_volume() > 0.);
        m.validate().unwrap();
        for op in [Difference, Union] {
            let solid = tetrahedron(100.);
            for (a, b, side) in [(&m, &solid, "lhs"), (&solid, &m, "rhs")] {
                let err =
                    boolean_csg(op, a, b).expect_err("open sheets must not be a Boolean operand");
                assert!(
                    err.message.contains(side) && err.message.contains("zero volume"),
                    "{err:?}"
                );
            }
        }
    }
}

#[test]
fn boolean_cannot_close_a_sheet_by_collapsing_its_only_face() {
    let mut m = tetrahedron(1.);
    m.closed = false;
    m.positions = vec![[1., 0., 0.], [1., 10., 0.], [1., 0., 4e-6]];
    m.normals.truncate(3);
    m.uvs.truncate(3);
    m.indices = vec![[0, 1, 2]];
    m.validate().unwrap();
    assert!(m.signed_volume() > 0.);
    let err = boolean_csg(Difference, &m, &tetrahedron(100.)).unwrap_err();
    assert!(err.message.contains("closed 2-manifold"), "{err:?}");
}

#[test]
fn rounded_duplicate_corners_on_a_real_shell_are_accepted() {
    let mut m = tetrahedron(0.);
    m.positions.push([0., 0., 1e-7]);
    m.normals.push([1., 0., 0.]);
    m.uvs.push([0.; 2]);
    m.indices[0][0] = 4;
    m.validate().unwrap();
    let out = boolean_csg(Difference, &m, &tetrahedron(100.)).unwrap();
    assert_eq!(out.indices, m.indices);
}

fn with_closed_neighbor(mut m: MeshData) -> MeshData {
    let other = tetrahedron(10.);
    let first = m.positions.len() as u32;
    m.positions.extend(other.positions);
    m.normals.extend(other.normals);
    m.uvs.extend(other.uvs);
    m.indices
        .extend(other.indices.into_iter().map(|t| t.map(|v| v + first)));
    m
}

#[test]
fn a_closed_neighbor_must_not_disguise_a_pair_of_open_surfaces() {
    let m = with_closed_neighbor(pair(0.1, 8e-8));
    assert!(boolean_csg(Difference, &m, &tetrahedron(100.)).is_err());
}

#[test]
fn watertightness_requires_every_approximately_welded_component_to_enclose_volume() {
    let mut m = pair(0.1, 8e-8);
    m.indices[2] = [4, 5, 7];
    m.indices[3] = [5, 6, 7];
    assert!(!is_watertight(&m));
    let m = with_closed_neighbor(m);
    assert!(!is_watertight(&m));
}

#[test]
fn an_open_seam_at_an_extreme_coordinate_is_not_watertight() {
    let mut m = pair(0.1, 8e-8);
    for p in &mut m.positions {
        p[0] = 1e20 * p[0].signum();
    }
    assert!(!is_watertight(&m));
}

#[test]
fn a_preexisting_degenerate_triangle_is_still_ignored_during_seam_repair() {
    let mut m = tetrahedron(0.);
    m.positions.extend([[0., 0., 1e-7], [2., 0., 0.]]);
    m.normals.extend([[1., 0., 0.]; 2]);
    m.uvs.extend([[0.; 2]; 2]);
    m.indices[0][0] = 4;
    m.indices.push([5, 5, 5]);
    assert!(is_watertight(&m));
    assert!(boolean_csg(Difference, &m, &tetrahedron(100.)).is_ok());
}

#[test]
fn a_thin_solid_with_an_open_seam_is_not_a_zero_volume_sheet() {
    let mut m = tetrahedron(0.);
    m.positions[3][2] = 2e-5;
    m.positions.push([0., 0., 1e-7]);
    m.normals.push([1., 0., 0.]);
    m.uvs.push([0.; 2]);
    m.indices[0][0] = 4;
    assert!(is_watertight(&m));
    assert!(boolean_csg(Difference, &m, &tetrahedron(100.)).is_ok());
}

#[test]
fn an_offset_seam_cannot_make_an_inverted_shell_look_positive() {
    let mut m = tetrahedron(1000.);
    m.positions[1][0] = 1000. + 1. / 8192.;
    m.positions.push([1000., -4e-7, 0.]);
    m.normals.push([1., 0., 0.]);
    m.uvs.push([0.; 2]);
    m.indices[3][1] = 4;
    for t in &mut m.indices {
        t.swap(0, 1);
    }
    assert!(m.signed_volume() > 0.);
    let err = boolean_csg(Difference, &m, &tetrahedron(0.)).unwrap_err();
    assert!(err.message.contains("volume"), "{err:?}");
}
