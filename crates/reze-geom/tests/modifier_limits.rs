//! The weld and displacement grids must tolerate finite points outside their integer cells.
use reze_geom::modify;
use reze_ops::Modifier;
use reze_types::MeshData;

fn sheet(axis: usize, offset: f32) -> MeshData {
    let uvs = vec![[0., 0.], [1., 0.], [1., 1.], [1., 1.], [0., 1.], [0., 0.]];
    let orient = |mut p: [f32; 3]| {
        p.rotate_right(axis);
        p
    };
    MeshData {
        positions: uvs.iter().map(|&[u, v]| orient([offset, u, v])).collect(),
        normals: vec![orient([1., 0., 0.]); 6],
        uvs,
        indices: vec![[0, 1, 2], [3, 4, 5]],
        mat_slots: vec![0, 1],
        ..Default::default()
    }
}

#[test]
fn smoothing_welds_duplicate_corners_at_extreme_translations() {
    for axis in 0..3 {
        for offset in [-1e20, 1e20] {
            let mut m = sheet(axis, offset);
            m.validate().unwrap();
            let smooth = Modifier::Smooth {
                strength: 0.125,
                times: 1,
            };
            m = modify::apply(&m, None, &smooth, &mut vec![]).unwrap();
            m.validate().unwrap();
            assert_eq!(m.indices, [[0, 1, 2], [2, 3, 0]]);
            assert_eq!(m.mat_slots, [0, 1]);
            assert!(m.positions.iter().all(|p| p[axis] == offset));
            assert!(m.positions[0][(axis + 1) % 3] > 0.);
        }
    }
}

#[test]
fn displacing_a_distant_mesh_can_sample_noise_beyond_the_integer_grid() {
    for axis in 0..3 {
        let mut m = sheet(axis, 1e14);
        // A second piece far from the first limits the automatic refinement.
        for mut p in m.positions.clone() {
            p[(axis + 1) % 3] += 1000.;
            m.positions.push(p);
        }
        m.normals.extend_from_within(..);
        m.uvs.extend_from_within(..);
        m.indices.extend([[6, 7, 8], [9, 10, 11]]);
        m.mat_slots.extend([0, 1]);
        m.validate().unwrap();
        let displacement = Modifier::Displace {
            amount: 0.02.into(),
            size: 1e-5.into(),
            seed: 17,
        };
        let out = modify::apply(&m, None, &displacement, &mut vec![]).unwrap();
        out.validate().unwrap();
        assert_eq!(out.indices.len(), 4);
        assert_eq!(out.mat_slots, m.mat_slots);
        assert!(out.positions.iter().all(|p| p[axis] == 1e14));
    }
}
