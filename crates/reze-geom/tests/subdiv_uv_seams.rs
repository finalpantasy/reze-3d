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
fn recovering_a_quad_does_not_join_separate_uv_charts() {
    let mut m = panel();
    for q in &mut m.uvs[3..] {
        q[0] += 10.;
    }
    m.validate().unwrap();
    for levels in [1, 2, 3] {
        let out = eval_subdiv(&m, levels, &[], true).unwrap();
        out.validate().unwrap();
        let mut counts = [0; 2];
        for t in &out.indices {
            let a = t.map(|v| out.uvs[v as usize][0]);
            if a.iter().all(|x| (0.0..=1.0).contains(x)) {
                counts[0] += 1;
            } else {
                assert!(
                    a.iter().all(|x| (10.0..=11.0).contains(x)),
                    "crossed a UV seam: {a:?}"
                );
                counts[1] += 1;
            }
        }
        assert_eq!(counts, [6 * 4usize.pow(levels - 1); 2]);
    }
    let projected = eval_subdiv(&m, 1, &[], false).unwrap();
    assert_eq!(projected.indices.len(), 8);
}

#[test]
fn a_seam_at_one_end_of_a_shared_edge_is_kept() {
    for i in [3, 5] {
        let mut m = panel();
        m.uvs[i][0] += 0.0004;
        let out = eval_subdiv(&m, 1, &[], true).unwrap();
        assert!(out.uvs.contains(&m.uvs[i]));
    }
}

#[test]
fn the_final_vertex_cache_keeps_fine_and_tiled_uv_seams() {
    use reze_ops::SubdivCrease;
    let creases = [SubdivCrease {
        edge: [1, 2],
        weight: 0.5,
    }];
    for (start, gap) in [(0., 2e-6), (65536., 4.)] {
        let mut m = panel();
        for (i, q) in m.uvs.iter_mut().enumerate() {
            q[0] += if i < 3 { start } else { start + gap };
        }
        for levels in [1, 2] {
            let out = eval_subdiv(&m, levels, &creases, true).unwrap();
            for &i in &[1, 2, 3, 5] {
                assert!(out.uvs.contains(&m.uvs[i]), "lost {:?}", m.uvs[i]);
            }
        }
    }
}

#[test]
fn a_continuous_diagonal_can_still_be_removed() {
    let mut m = panel();
    m.uvs[5][0] = -0.;
    for levels in [1, 2, 3] {
        let out = eval_subdiv(&m, levels, &[], true).unwrap();
        let n = 2usize.pow(levels);
        assert_eq!(out.indices.len(), n * n * 2);
        assert_eq!(out.uvs.len(), (n + 1) * (n + 1));
    }
}

#[test]
fn invalid_uvs_cannot_silently_turn_into_new_coordinates() {
    let mut m = panel();
    m.uvs.pop();
    assert!(eval_subdiv(&m, 1, &[], true)
        .unwrap_err()
        .message
        .contains("UV"));
    assert_eq!(eval_subdiv(&m, 1, &[], false).unwrap().indices.len(), 8);
    m.uvs.clear();
    assert_eq!(eval_subdiv(&m, 1, &[], true).unwrap().indices.len(), 8);

    let mut m = panel();
    m.uvs[3][0] = f32::NAN;
    assert!(eval_subdiv(&m, 1, &[], true)
        .unwrap_err()
        .message
        .contains("UV"));
}
