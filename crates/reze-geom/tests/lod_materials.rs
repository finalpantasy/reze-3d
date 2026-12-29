use reze_geom::{detail, generate_lod_chain};
use reze_ops::LodConfig;
use reze_types::MeshData;

const LEFT: u16 = 0x8043;
const RIGHT: u16 = 0x0043; // Same paint, different saved selection.
const N: u32 = 10;

fn panel(split: bool) -> MeshData {
    let mut m = MeshData::default();
    let width = 2 * N + 1 + u32::from(split);
    for y in 0..=N {
        for col in 0..width {
            let right = split && col > N;
            let x = (col - u32::from(right)) as f32 - N as f32;
            let x = if right && x == 0.0 { -0.0 } else { x };
            m.positions.push([x, y as f32, 0.0]);
            m.normals.push([0.0, 0.0, 1.0]);
            m.uvs.push([col as f32, y as f32]);
            m.tangents.push([1.0, 0.0, 0.0, 1.0]);
            m.colors.push([0.2, 0.4, 0.7, col as f32 / width as f32]);
        }
    }
    for y in 0..N {
        for x in 0..2 * N {
            let a = y * width + x + u32::from(split && x >= N);
            let b = a + width;
            m.indices.extend([[a, a + 1, b], [a + 1, b + 1, b]]);
            m.mat_slots.extend([if x < N { LEFT } else { RIGHT }; 2]);
        }
    }
    m
}

fn levels(m: &MeshData, ratios: &[f32], lock: bool) -> Vec<MeshData> {
    generate_lod_chain(
        m,
        &LodConfig {
            ratios: ratios.to_vec(),
            target_error: 0.05,
            lock_borders: lock,
        },
    )
    .unwrap()
}

fn faces(m: &MeshData) -> Vec<(u16, [[u32; 2]; 3])> {
    assert_eq!(m.indices.len(), m.mat_slots.len());
    let mut rows: Vec<_> = m
        .indices
        .iter()
        .zip(&m.mat_slots)
        .map(|(t, &slot)| (slot, t.map(|i| m.uvs[i as usize].map(f32::to_bits))))
        .collect();
    rows.sort_unstable();
    rows
}

#[test]
fn cache_reorder_keeps_the_slot_of_each_face_even_for_identical_triangles() {
    let mut m = panel(false);
    m.indices.extend([m.indices[0], m.indices[0]]);
    m.mat_slots.extend([0, u16::MAX]);
    m.uvs1 = m.uvs.clone();
    m.joints = vec![[3, 1, 0, 0]; m.positions.len()];
    m.weights = vec![[0.75, 0.25, 0.0, 0.0]; m.positions.len()];
    let out = detail::optimize(&m).unwrap();
    out.validate().unwrap();
    assert_eq!(out.positions.len(), m.positions.len());
    assert!(
        faces(&m) == faces(&out),
        "reorder changed a triangle or slot"
    );
    assert_eq!(out.uvs1, out.uvs);
    assert_eq!(out.joints, m.joints);
    assert_eq!(out.weights, m.weights);
    assert_eq!(out, levels(&m, &[1.0], true)[0]);
    let err = generate_lod_chain(&m, &LodConfig::default()).unwrap_err();
    assert!(err.to_string().contains("TEXCOORD_1"));
}

fn check_join(m: &MeshData, split: bool) {
    m.validate().unwrap();
    let mut edges = [Vec::new(), Vec::new()];
    let mut used = vec![false; m.positions.len()];
    for (&t, &s) in m.indices.iter().zip(&m.mat_slots) {
        assert!(s == LEFT || s == RIGHT, "unrecognized face slot {s}");
        let right = s == RIGHT;
        let p = t.map(|i| {
            let i = i as usize;
            used[i] = true;
            let p = m.positions[i];
            assert!(if right { p[0] >= 0.0 } else { p[0] <= 0.0 });
            let col = p[0] + N as f32 + u32::from(split && right) as f32;
            assert_eq!(m.uvs[i], [col, p[1]]);
            assert_eq!(m.colors[i][3], col / (2 * N + 1 + u32::from(split)) as f32);
            assert_eq!(m.tangents[i], [1.0, 0.0, 0.0, 1.0]);
            p
        });
        for k in 0..3 {
            let (a, b) = (p[k], p[(k + 1) % 3]);
            if a[0] == 0.0 && b[0] == 0.0 {
                let (a, b) = if right { (b, a) } else { (a, b) };
                edges[right as usize].push((a[1] as u32, b[1] as u32));
            }
        }
    }
    assert!(used.into_iter().all(|u| u));
    for mut side in edges {
        side.sort_unstable();
        assert_eq!(side, (0..N).map(|y| (y, y + 1)).collect::<Vec<_>>());
    }
}

#[test]
fn reduction_keeps_a_shared_material_boundary_even_with_outer_borders_free() {
    let m = panel(false);
    for lock in [false, true] {
        for out in levels(&m, &[0.5, 0.2], lock) {
            assert!(out.indices.len() < m.indices.len());
            check_join(&out, false);
        }
    }
}

#[test]
fn uv_split_sides_of_a_join_keep_the_same_edges_at_every_level() {
    let m = panel(true);
    let chain = detail::levels(&m, 3).unwrap();
    assert!(chain.len() >= 2);
    for out in &chain {
        check_join(out, true);
    }
}

#[test]
fn one_nonzero_slot_uses_the_same_geometry_as_implicit_zero() {
    let mut m = panel(false);
    m.mat_slots.clear();
    let cfg = [1.0, 0.5, 0.25];
    let plain = levels(&m, &cfg, false);
    m.mat_slots = vec![u16::MAX; m.indices.len()];
    for (mut painted, base) in levels(&m, &cfg, false).into_iter().zip(plain) {
        assert_eq!(painted.mat_slots.len(), painted.indices.len());
        assert!(painted.mat_slots.iter().all(|&s| s == u16::MAX));
        painted.mat_slots.fill(0);
        assert_eq!(painted, base);
    }
}

#[test]
fn a_small_separate_badge_keeps_its_own_budget() {
    let mut m = panel(false);
    m.mat_slots.fill(2);
    let i = m.positions.len() as u32;
    for p in [[1.0, 1.0, 1.0], [1.01, 1.0, 1.0], [1.0, 1.01, 1.0]] {
        m.positions.push(p);
        m.normals.push([0.0, 0.0, 1.0]);
        m.uvs.push([p[0], p[1]]);
        m.tangents.push([1.0, 0.0, 0.0, 1.0]);
        m.colors.push([1.0; 4]);
    }
    m.indices.push([i, i + 1, i + 2]);
    m.mat_slots.push(15);
    let out = &levels(&m, &[0.01], false)[0];
    assert!(out.indices.len() < 30);
    assert_eq!(out.mat_slots.iter().filter(|&&s| s == 15).count(), 1);
    for (t, &s) in out.indices.iter().zip(&out.mat_slots) {
        let z = if s == 15 { 1.0 } else { 0.0 };
        assert!(t.iter().all(|&i| out.positions[i as usize][2] == z));
    }
}

#[test]
fn missing_or_partial_slots_are_not_mistaken_for_a_uniform_assignment() {
    let mut m = panel(false);
    m.mat_slots.pop();
    assert!(detail::optimize(&m)
        .unwrap_err()
        .to_string()
        .contains("mat_slots"));
    m.mat_slots.clear();
    let plain = detail::optimize(&m).unwrap();
    assert_eq!(plain.mat_slots, vec![0; m.indices.len()]);
}

#[test]
fn an_isolated_corner_of_a_larger_material_keeps_its_side_of_the_join() {
    // Each outer triangle has a free tip. Collapsing one onto its base
    // erases that side of a shared edge even when both endpoints are fixed.
    let mut m = MeshData::default();
    for y in [0., 1.] {
        for x in [0., 1., 2.] {
            m.positions.push([x, y, 0.]);
            m.normals.push([0., 0., 1.]);
            m.uvs.push([x, y]);
        }
    }
    m.indices = vec![[0, 1, 3], [1, 4, 3], [1, 2, 4], [2, 5, 4]];
    m.mat_slots = vec![RIGHT, LEFT, LEFT, RIGHT];
    let out = generate_lod_chain(
        &m,
        &LodConfig {
            ratios: vec![0.25],
            target_error: 1.0,
            lock_borders: false,
        },
    )
    .unwrap()
    .remove(0);
    assert_eq!(faces(&out), faces(&m));
}
