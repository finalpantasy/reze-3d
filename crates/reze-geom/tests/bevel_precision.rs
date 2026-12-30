//! A width that fits in the source geometry can disappear when stored at a distant location.
use glam::DVec3;
use reze_geom::{bevel::bevel_mesh, primitives::make_box};
use reze_types::MeshData;
use std::collections::HashSet;

fn block(distance: f32) -> MeshData {
    let mut m = make_box(0.16, 0.18, 0.48, [1; 3]).unwrap();
    for p in m.positions.iter_mut().flatten() {
        *p += distance;
    }
    m
}

#[test]
fn a_bevel_must_not_publish_zero_area_faces() {
    for (at, width, steps) in [(64., 0.00002, 4), (1024., 0.002, 12), (0., 1e-10, 2)] {
        let base = block(at);
        let saved = base.clone();
        let err = bevel_mesh(&base, width, steps, 30., &mut vec![])
            .err()
            .unwrap_or_else(|| panic!("invalid bevel accepted at {at} m, width {width}"));
        assert!(
            err.message.contains("bevel") && err.message.contains("precision"),
            "{err}"
        );
        assert_eq!(base, saved);
    }
}

#[test]
fn a_resolvable_bevel_keeps_every_step_and_a_closed_surface() {
    for (at, width, steps, faces) in [(0., 0.00002, 4, 396), (64., 0.002, 12, 3468)] {
        let mut notes = vec![];
        let out = bevel_mesh(&block(at), width, steps, 30., &mut notes).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(out.indices.len(), faces);
        out.validate().unwrap();
        let mut edges = HashSet::new();
        for &tri in &out.indices {
            let points = tri.map(|i| out.positions[i as usize]);
            let [a, b, c] = points.map(|p| DVec3::from_array(p.map(f64::from)));
            assert!((b - a).cross(c - a).length_squared() > 0.);
            let [a, b, c] = points.map(|p| p.map(f32::to_bits));
            for edge in [(a, b), (b, c), (c, a)] {
                assert!(edges.insert(edge), "duplicate directed edge");
            }
        }
        assert!(edges.iter().all(|&(a, b)| edges.contains(&(b, a))));
    }
}
