use reze_geom::subdiv::eval_subdiv;
use reze_types::MeshData;

fn panel() -> MeshData {
    MeshData {
        positions: vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
        ],
        normals: vec![[0., 0., 1.]; 6],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.], [1., 0.], [1., 1.], [0., 1.]],
        indices: vec![[0, 1, 2], [3, 4, 5]],
        mat_slots: vec![0, 0],
        ..Default::default()
    }
}
#[test]
fn alpha_alone_can_split_a_painted_corner() {
    let mut m = panel();
    m.colors = m
        .uvs
        .iter()
        .enumerate()
        .map(|(i, uv)| {
            [
                uv[0],
                uv[1],
                0.25,
                if i < 3 { 127. / 255. } else { 128. / 255. },
            ]
        })
        .collect();
    for levels in [1, 2, 3] {
        let out = eval_subdiv(&m, levels, &[], true).unwrap();
        out.validate().unwrap();
        assert_eq!(out.colors.len(), out.positions.len());
        let mut counts = [0; 2];
        for t in &out.indices {
            let a = t.map(|v| out.colors[v as usize][3]);
            if a == [127. / 255.; 3] {
                counts[0] += 1;
            } else {
                assert_eq!(a, [128. / 255.; 3]);
                counts[1] += 1;
            }
            for &v in t {
                let c = out.colors[v as usize];
                let uv = out.uvs[v as usize];
                assert!((c[0] - uv[0]).abs() < 1e-6 && (c[1] - uv[1]).abs() < 1e-6)
            }
        }
        assert_eq!(counts, [6 * 4usize.pow(levels - 1); 2]);
    }
}
#[test]
fn colors_follow_refinements_of_a_continuous_quad() {
    let mut m = panel();
    m.colors = m.uvs.iter().map(|uv| [uv[0], uv[1], 0.25, 0.75]).collect();
    let out = eval_subdiv(&m, 3, &[], true).unwrap();
    assert_eq!(out.indices.len(), 128);
    assert_eq!(out.colors.len(), out.positions.len());
    for (&[u, v], &color) in out.uvs.iter().zip(&out.colors) {
        assert_eq!(color, [u, v, 0.25, 0.75]);
    }
}

#[test]
fn paint_seams_survive_regenerated_uvs_and_different_materials() {
    let mut m = panel();
    let blue = [0.02, 0.21, 0.86, 1.];
    let gold = [0.99, 0.47, 0.03, 1.];
    m.colors = vec![blue, blue, blue, gold, gold, gold];
    for slots in [[0, 0], [67, 135]] {
        m.mat_slots = slots.to_vec();
        for levels in [1, 2, 3] {
            let out = eval_subdiv(&m, levels, &[], false).unwrap();
            out.validate().unwrap();
            assert_eq!(out.colors.len(), out.positions.len());
            let mut counts = [0usize; 2];
            for (tri, &slot) in out.indices.iter().zip(&out.mat_slots) {
                let x_plus_y: f32 = tri
                    .iter()
                    .map(|&i| {
                        let p = out.positions[i as usize];
                        p[0] + p[1]
                    })
                    .sum();
                let side = usize::from(x_plus_y > 3.);
                assert_eq!(tri.map(|i| out.colors[i as usize]), [[blue, gold][side]; 3]);
                assert_eq!(slot, slots[side]);
                counts[side] += 1;
            }
            assert_eq!(counts, [6 * 4usize.pow(levels - 1); 2]);
        }
    }
}

#[test]
fn a_one_bit_color_change_at_one_end_is_preserved() {
    let mut m = panel();
    for changed in [3, 5] {
        for channel in 0..4 {
            m.colors = vec![[0.5; 4]; 6];
            m.colors[changed][channel] = f32::from_bits(0.5f32.to_bits() + 1);
            let out = eval_subdiv(&m, 2, &[], true).unwrap();
            assert_eq!(out.indices.len(), 48);
            let seam: Vec<_> = out
                .uvs
                .iter()
                .zip(&out.colors)
                .filter_map(|(&uv, &color)| (uv == m.uvs[changed]).then_some(color))
                .collect();
            assert!(seam.contains(&m.colors[changed]));
            assert!(seam.contains(&[0.5; 4]));
        }
    }
}

#[test]
fn colors_follow_the_selected_diagonal_and_reversed_winding() {
    let mut mesh = MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
        normals: vec![[0., 0., 1.]; 4],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.], [1., 1.]],
        indices: vec![[0, 1, 2], [0, 3, 1], [0, 2, 3], [1, 3, 2]],
        mat_slots: vec![0; 4],
        closed: true,
        ..Default::default()
    };
    mesh.colors = mesh.uvs.iter().map(|p| [p[0], p[1], 0.25, 1.]).collect();
    for winding in [false, true] {
        if winding {
            for tri in &mut mesh.indices {
                tri.swap(1, 2);
            }
        }
        let out = eval_subdiv(&mesh, 3, &[], true).unwrap();
        out.validate().unwrap();
        assert_eq!(out.colors.len(), out.positions.len());
        assert!(out.signed_volume() > 0.);
        for (&[u, v], &[r, g, b, a]) in out.uvs.iter().zip(&out.colors) {
            assert!((r - u).abs() < 1e-6 && (g - v).abs() < 1e-6);
            assert_eq!([b, a], [0.25, 1.]);
        }
    }
}

#[test]
fn invalid_paint_is_reported_and_unpainted_meshes_stay_unpainted() {
    let mut m = panel();
    assert!(eval_subdiv(&m, 1, &[], true).unwrap().colors.is_empty());
    m.colors = vec![[0.; 4]; 5];
    assert!(eval_subdiv(&m, 1, &[], false)
        .unwrap_err()
        .message
        .contains("color"));
    for invalid in [f32::NAN, f32::INFINITY, -0.001, 1.001] {
        m.colors = vec![[0.; 4]; 6];
        m.colors[2][3] = invalid;
        assert!(eval_subdiv(&m, 1, &[], true)
            .unwrap_err()
            .message
            .contains("color"));
    }
}
