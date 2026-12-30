//! A change in the surface direction can turn a tangent even on a flat triangle.
use glam::DVec3;
use reze_geom::ops::{bend_mesh, taper_mesh, twist_mesh, warp_mesh};
use reze_ops::{Axis, WarpMode};
use reze_types::MeshData;

fn patch() -> MeshData {
    MeshData {
        positions: vec![[0., 0.25, 0.], [1., 0.25, 0.], [0., 0.75, 0.]],
        normals: vec![[0., 0., 1.]; 3],
        tangents: vec![[1., 0., 0., -1.]; 3],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
        indices: vec![[0, 1, 2]],
        ..Default::default()
    }
}

fn tracks_u(m: MeshData) {
    m.validate().unwrap();
    assert_eq!(m.positions.len(), 3);
    assert_eq!(m.tangents.len(), 3);
    let [a, b] = [0, 1].map(|i| DVec3::from_array(m.positions[i].map(f64::from)));
    let u = (b - a).normalize();
    for [x, y, z, w] in m.tangents {
        let t = DVec3::from_array([x, y, z].map(f64::from));
        assert!(u.distance(t) < 1e-6, "expected {u:?}, got {t:?}");
        assert_eq!(w, -1.);
    }
}

#[test]
fn a_twisted_panel_keeps_its_frame_aligned_with_the_rotated_uvs() {
    let range = [(-1.).into(), 0.0.into()];
    tracks_u(twist_mesh(&patch(), Axis::Z, std::f64::consts::FRAC_PI_2, Some(&range)).unwrap());
}

#[test]
fn a_wave_turns_the_tangent_in_the_plane_of_the_face() {
    tracks_u(warp_mesh(&patch(), WarpMode::Wave, 0.5, std::f64::consts::FRAC_PI_2).unwrap());
}

#[test]
fn a_taper_moves_the_uv_edge_without_changing_the_shading_normal() {
    tracks_u(taper_mesh(&patch(), Axis::X, 1., None).unwrap());
}

#[test]
fn a_bend_rebuilds_the_frame_even_without_edge_splits() {
    tracks_u(bend_mesh(&patch(), Axis::X, Axis::Y, 0.6).unwrap());
}

#[test]
fn an_idle_deformation_preserves_an_authored_direction() {
    let mut m = patch();
    m.tangents.fill([0., 1., 0., 1.]);
    assert_eq!(
        warp_mesh(&m, WarpMode::Wave, 0., 1.).unwrap().tangents,
        m.tangents
    );
    assert_eq!(
        twist_mesh(&m, Axis::Z, 0., None).unwrap().tangents,
        m.tangents
    );
}

#[test]
fn a_rigid_turn_preserves_an_artists_offset_from_the_uv_axis() {
    let mut m = patch();
    m.tangents.fill([0., 1., 0., 1.]);
    let range = [(-1.).into(), 0.0.into()];
    let out = twist_mesh(&m, Axis::Z, std::f64::consts::FRAC_PI_2, Some(&range)).unwrap();
    for [x, y, z, w] in out.tangents {
        assert!(
            (x + 1.).abs() < 1e-6 && y.abs() < 1e-6 && z.abs() < 1e-6 && w == 1.,
            "{x} {y} {z} {w}"
        );
    }
}

#[test]
fn idle_operations_do_not_smooth_hard_edges() {
    let m = reze_geom::primitives::make_box(1., 1., 1., [1; 3]).unwrap();
    assert_eq!(twist_mesh(&m, Axis::Y, 0., None).unwrap(), m);
    assert_eq!(taper_mesh(&m, Axis::X, 0., None).unwrap(), m);
    assert_eq!(warp_mesh(&m, WarpMode::Wave, 0., 1.).unwrap(), m);
}
