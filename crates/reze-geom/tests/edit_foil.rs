//! A face selection on a closed foil must not weld its front to its back.
use reze_geom::{edit, primitives::make_box};
use reze_ops::edit::{Act, EditStep, Pick};
use reze_types::MeshData;

const FOIL: u16 = 0x0805;

fn panel(um: f64, together: bool) -> MeshData {
    let mut foil = make_box(1., 0.5, um * 1e-6, [1; 3]).unwrap();
    foil.mat_slots = vec![FOIL; foil.indices.len()];
    if !together {
        return foil;
    }
    let mut body = make_box(1., 1., 1., [1; 3]).unwrap();
    for v in &mut body.positions {
        v[0] += 2.;
    }
    body.mat_slots = vec![0x401; body.indices.len()];
    let offset = body.positions.len() as u32;
    body.indices
        .extend(foil.indices.into_iter().map(|f| f.map(|i| i + offset)));
    body.positions.extend(foil.positions);
    body.uvs.extend(foil.uvs);
    body.normals.extend(foil.normals);
    body.mat_slots.extend(foil.mat_slots);
    body.validate().unwrap();
    body
}

fn choose_all(m: MeshData) -> reze_types::RezeResult<MeshData> {
    let step = EditStep {
        line: 1,
        file: None,
        act: Act::Faces(Pick::All),
    };
    edit::apply(&[(m, None)], &[step], None)
}

fn check_foil(m: &MeshData, um: f64) {
    m.validate().unwrap();
    assert!(m.closed);
    let f = MeshData {
        positions: m.positions.clone(),
        indices: m
            .indices
            .iter()
            .zip(&m.mat_slots)
            .filter_map(|(&t, &s)| (s == FOIL).then_some(t))
            .collect(),
        ..Default::default()
    };
    assert_eq!(f.indices.len(), 12, "{um} microns");
    let mut edges = std::collections::HashSet::new();
    for face in &f.indices {
        let [a, b, c] = face.map(|i| f.positions[i as usize].map(|x| (x + 0.).to_bits()));
        for (p, q) in [(a, b), (b, c), (c, a)] {
            assert!(p != q && edges.insert((p, q)));
        }
    }
    assert!(edges.iter().all(|&(a, b)| edges.contains(&(b, a))));
    let expected = 0.5 * um * 1e-6;
    assert!(
        (f.signed_volume() - expected).abs() < expected * 1e-6,
        "{} vs {expected}",
        f.signed_volume()
    );
}

#[test]
fn the_larger_solid_cannot_hide_a_collapsed_panel() {
    for um in [4., 8., 12., 50.] {
        for together in [true, false] {
            let m = choose_all(panel(um, together)).unwrap();
            check_foil(&m, um);
        }
    }
}

#[test]
fn duplicated_corners_of_a_closed_panel_keep_their_color_and_both_uvs() {
    let mut m = panel(4., true);
    m.colors = m
        .positions
        .iter()
        .map(|p| {
            if p[2] > 0. {
                [1., 0., 0., 1.]
            } else {
                [0., 0., 1., 1.]
            }
        })
        .collect();
    m.uvs1 = m.uvs.iter().map(|p| [0.2 * p[0], 0.4 * p[1]]).collect();
    let out = choose_all(m).unwrap();
    check_foil(&out, 4.);
    for (i, p) in out.positions.iter().enumerate() {
        assert_eq!(
            out.colors[i],
            if p[2] > 0. {
                [1., 0., 0., 1.]
            } else {
                [0., 0., 1., 1.]
            }
        );
        assert_eq!(out.uvs1[i], [0.2 * out.uvs[i][0], 0.4 * out.uvs[i][1]]);
    }
}

#[test]
fn distance_to_a_companion_does_not_turn_a_foil_into_a_sliver() {
    let mut m = panel(4., true);
    for p in &mut m.positions {
        if p[0] > 1. {
            p[0] += 126.;
        }
    }
    check_foil(&choose_all(m).unwrap(), 4.);
}

#[test]
fn a_malformed_index_on_a_thin_solid_is_reported_before_topology_checks() {
    let mut m = panel(8., false);
    m.indices[2][1] = u32::MAX;
    let err = choose_all(m).unwrap_err();
    assert!(err.message.contains("triangle 2") && err.message.contains("4294967295"));
}
