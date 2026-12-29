use reze_uv::{unwrap_and_pack_mesh, UvUnwrapConfig};
use std::collections::HashSet;

/// Independent 2D triangle-triangle interior intersection test (SAT with strict interior eps)
/// to verify non-overlap without trusting `stats.overlap_detected`.
fn tris_strictly_overlap_2d(a: [[f32; 2]; 3], b: [[f32; 2]; 3]) -> bool {
    let area = |t: [[f32; 2]; 3]| -> f64 {
        let x1 = (t[1][0] - t[0][0]) as f64;
        let y1 = (t[1][1] - t[0][1]) as f64;
        let x2 = (t[2][0] - t[0][0]) as f64;
        let y2 = (t[2][1] - t[0][1]) as f64;
        0.5 * (x1 * y2 - x2 * y1).abs()
    };
    if area(a) <= 1e-12 || area(b) <= 1e-12 {
        return false;
    }

    let separates = |ax: f64, ay: f64| -> bool {
        let len = (ax * ax + ay * ay).sqrt();
        if len <= 1e-12 {
            return false;
        }
        let mut mn_a = f64::INFINITY;
        let mut mx_a = f64::NEG_INFINITY;
        for p in a {
            let pr = p[0] as f64 * ax + p[1] as f64 * ay;
            mn_a = mn_a.min(pr);
            mx_a = mx_a.max(pr);
        }
        let mut mn_b = f64::INFINITY;
        let mut mx_b = f64::NEG_INFINITY;
        for p in b {
            let pr = p[0] as f64 * ax + p[1] as f64 * ay;
            mn_b = mn_b.min(pr);
            mx_b = mx_b.max(pr);
        }
        let eps = 1e-7 * len;
        mx_a <= mn_b + eps || mx_b <= mn_a + eps
    };

    for t in [a, b] {
        for k in 0..3 {
            let p0 = t[k];
            let p1 = t[(k + 1) % 3];
            let dx = (p1[0] - p0[0]) as f64;
            let dy = (p1[1] - p0[1]) as f64;
            if separates(-dy, dx) {
                return false;
            }
        }
    }
    true
}

fn assert_no_uv_overlaps(uvs: &[[f32; 2]], indices: &[[u32; 3]]) {
    for i in 0..indices.len() {
        let ta = [
            uvs[indices[i][0] as usize],
            uvs[indices[i][1] as usize],
            uvs[indices[i][2] as usize],
        ];
        for j in (i + 1)..indices.len() {
            let tb = [
                uvs[indices[j][0] as usize],
                uvs[indices[j][1] as usize],
                uvs[indices[j][2] as usize],
            ];
            assert!(
                !tris_strictly_overlap_2d(ta, tb),
                "UV triangles {i} ({ta:?}) and {j} ({tb:?}) strictly overlap!"
            );
        }
    }
}

fn cube_mesh(half: f32) -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[u32; 3]>) {
    let faces = [
        ([-half, -half, half], [half, -half, half], [half, half, half], [-half, half, half], [0.0, 0.0, 1.0]),
        ([half, -half, -half], [-half, -half, -half], [-half, half, -half], [half, half, -half], [0.0, 0.0, -1.0]),
        ([half, -half, half], [half, -half, -half], [half, half, -half], [half, half, half], [1.0, 0.0, 0.0]),
        ([-half, -half, -half], [-half, -half, half], [-half, half, half], [-half, half, -half], [-1.0, 0.0, 0.0]),
        ([-half, half, half], [half, half, half], [half, half, -half], [-half, half, -half], [0.0, 1.0, 0.0]),
        ([-half, -half, -half], [half, -half, -half], [half, -half, half], [-half, -half, half], [0.0, -1.0, 0.0]),
    ];
    let mut pos = Vec::with_capacity(24);
    let mut nrm = Vec::with_capacity(24);
    let mut idx = Vec::with_capacity(12);
    for (fi, &(a, b, c, d, n)) in faces.iter().enumerate() {
        let base = (fi * 4) as u32;
        pos.extend_from_slice(&[a, b, c, d]);
        nrm.extend_from_slice(&[n, n, n, n]);
        idx.push([base, base + 1, base + 2]);
        idx.push([base, base + 2, base + 3]);
    }
    (pos, nrm, idx)
}

#[test]
fn rejects_invalid_uv_configs_and_mismatched_inputs() {
    let (pos, nrm, idx) = cube_mesh(0.5);
    assert!(unwrap_and_pack_mesh(
        &pos,
        &nrm,
        &idx,
        &[],
        &[],
        &[],
        &UvUnwrapConfig {
            angle_threshold_deg: f32::NAN,
            ..Default::default()
        }
    )
    .is_err());

    assert!(unwrap_and_pack_mesh(
        &pos,
        &nrm,
        &idx,
        &[],
        &[],
        &[],
        &UvUnwrapConfig {
            tex_size: 0,
            ..Default::default()
        }
    )
    .is_err());

    // Normals length mismatch
    assert!(unwrap_and_pack_mesh(
        &pos,
        &nrm[..4],
        &idx,
        &[],
        &[],
        &[],
        &UvUnwrapConfig::default()
    )
    .is_err());

    // Empty mesh succeeds cleanly
    let (p_e, n_e, i_e, uv_e, _, _, _, st_e) =
        unwrap_and_pack_mesh(&[], &[], &[], &[], &[], &[], &UvUnwrapConfig::default()).unwrap();
    assert!(p_e.is_empty() && n_e.is_empty() && i_e.is_empty() && uv_e.is_empty());
    assert!(!st_e.overlap_detected);
}

#[test]
fn handles_zero_area_degenerate_triangles_without_nan_or_oob() {
    let (mut pos, mut nrm, mut idx) = cube_mesh(0.4);
    let base = pos.len() as u32;
    // Zero-area collinear triangle + completely collapsed point triangle
    pos.extend_from_slice(&[
        [0.0, 0.0, 0.0],
        [0.5, 0.0, 0.0],
        [0.25, 0.0, 0.0],
        [0.1, 0.1, 0.1],
        [0.1, 0.1, 0.1],
        [0.1, 0.1, 0.1],
    ]);
    nrm.extend_from_slice(&[[0.0, 1.0, 0.0]; 6]);
    idx.push([base, base + 1, base + 2]);
    idx.push([base + 3, base + 4, base + 5]);

    let cfg = UvUnwrapConfig {
        angle_threshold_deg: 45.0,
        tex_size: 512,
        padding_px: 4,
        target_texels_per_m: None,
    };
    let (_, _, out_idx, uvs, _, _, _, stats) =
        unwrap_and_pack_mesh(&pos, &nrm, &idx, &[], &[], &[], &cfg).expect("degenerate tris safe");
    assert_eq!(out_idx.len(), idx.len());
    for uv in &uvs {
        assert!(uv[0].is_finite() && uv[1].is_finite());
        assert!(
            uv[0] >= 0.0 && uv[0] <= 1.0 && uv[1] >= 0.0 && uv[1] <= 1.0,
            "UV out of [0,1]: {uv:?}"
        );
    }
    assert!(!stats.overlap_detected);
    assert_no_uv_overlaps(&uvs, &out_idx);
}

#[test]
fn handles_non_manifold_edges_and_preserves_skinning_and_mat_slots() {
    // 3 triangles sharing edge (0, 1) -> non-manifold edge!
    let pos = vec![
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.5, 1.0, 0.0],
        [0.5, 0.0, 1.0],
        [0.5, -1.0, 0.0],
    ];
    let nrm = vec![
        [0.0, 0.0, 1.0],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, -1.0],
    ];
    let idx = vec![[0, 1, 2], [0, 1, 3], [0, 1, 4]];
    let mat_slots = vec![0u16, 1u16, 2u16];
    let joints = vec![[0, 1, 0, 0], [1, 2, 0, 0], [2, 0, 0, 0], [3, 0, 0, 0], [4, 0, 0, 0]];
    let weights = vec![[0.6, 0.4, 0.0, 0.0]; 5];

    let cfg = UvUnwrapConfig {
        angle_threshold_deg: 40.0,
        tex_size: 512,
        padding_px: 4,
        target_texels_per_m: None,
    };
    let (op, on, oi, ouv, om, oj, ow, stats) =
        unwrap_and_pack_mesh(&pos, &nrm, &idx, &mat_slots, &joints, &weights, &cfg)
            .expect("non-manifold mesh must not fail or panic");
    assert_eq!(op.len(), on.len());
    assert_eq!(op.len(), ouv.len());
    assert_eq!(op.len(), oj.len());
    assert_eq!(op.len(), ow.len());
    assert_eq!(om, mat_slots);
    assert!(!stats.overlap_detected);
    for uv in &ouv {
        assert!(uv[0] >= 0.0 && uv[0] <= 1.0 && uv[1] >= 0.0 && uv[1] <= 1.0);
    }
    assert_no_uv_overlaps(&ouv, &oi);
}

#[test]
fn enforces_padding_px_margin_gutter_and_zero_chart_overlap() {
    let (pos, nrm, idx) = cube_mesh(0.5);
    for (tex_size, padding_px) in [(256u32, 2u32), (512, 4), (1024, 8)] {
        let cfg = UvUnwrapConfig {
            angle_threshold_deg: 45.0,
            tex_size,
            padding_px,
            target_texels_per_m: None,
        };
        let (_op, _on, oi, ouv, _om, _oj, _ow, stats) =
            unwrap_and_pack_mesh(&pos, &nrm, &idx, &[], &[], &[], &cfg).unwrap();

        assert!(stats.chart_count >= 6, "cube at 45 deg must split into >= 6 charts");
        assert!(!stats.overlap_detected);
        assert!(stats.coverage > 0.0 && stats.coverage <= 1.0);
        assert!(stats.min_density_px_per_m > 0.0);
        assert!(stats.median_density_px_per_m >= stats.min_density_px_per_m);

        // Border margin check: all UVs strictly inside [margin, 1 - margin]
        let margin = (padding_px as f32 / tex_size as f32) - 1e-5;
        for uv in &ouv {
            assert!(
                uv[0] >= margin && uv[0] <= 1.0 - margin && uv[1] >= margin && uv[1] <= 1.0 - margin,
                "tex={tex_size} pad={padding_px}: UV {uv:?} violated border margin {margin}"
            );
        }

        // Group triangles into connected UV components (charts) and verify inter-chart gutter >= padding_px
        let mut vert_to_tris: Vec<Vec<usize>> = vec![Vec::new(); ouv.len()];
        for (ti, tri) in oi.iter().enumerate() {
            for &vi in tri {
                vert_to_tris[vi as usize].push(ti);
            }
        }
        let mut seen = vec![false; oi.len()];
        let mut chart_bboxes = Vec::new();
        for start in 0..oi.len() {
            if seen[start] {
                continue;
            }
            let mut stack = vec![start];
            seen[start] = true;
            let mut mn = [f32::INFINITY; 2];
            let mut mx = [f32::NEG_INFINITY; 2];
            while let Some(ti) = stack.pop() {
                for &vi in &oi[ti] {
                    let uv = ouv[vi as usize];
                    mn[0] = mn[0].min(uv[0]);
                    mn[1] = mn[1].min(uv[1]);
                    mx[0] = mx[0].max(uv[0]);
                    mx[1] = mx[1].max(uv[1]);
                    for &nt in &vert_to_tris[vi as usize] {
                        if !seen[nt] {
                            seen[nt] = true;
                            stack.push(nt);
                        }
                    }
                }
            }
            chart_bboxes.push((mn, mx));
        }

        let min_gutter = (padding_px as f32 / tex_size as f32) * 0.99;
        for i in 0..chart_bboxes.len() {
            for j in (i + 1)..chart_bboxes.len() {
                let (a_mn, a_mx) = chart_bboxes[i];
                let (b_mn, b_mx) = chart_bboxes[j];
                let dx = (a_mn[0] - b_mx[0]).max(b_mn[0] - a_mx[0]);
                let dy = (a_mn[1] - b_mx[1]).max(b_mn[1] - a_mx[1]);
                let sep = dx.max(dy);
                assert!(
                    sep >= min_gutter,
                    "tex={tex_size} pad={padding_px}: charts {i} and {j} gutter {sep} < {min_gutter}"
                );
            }
        }

        assert_no_uv_overlaps(&ouv, &oi);
        let _distinct_verts: HashSet<[u32; 2]> = ouv
            .iter()
            .map(|uv| [(uv[0] * 1e5) as u32, (uv[1] * 1e5) as u32])
            .collect();
    }
}

#[test]
fn bug_repro_uv_normal_drift_self_overlap_and_fallback_and_overflow() {
    // 1. Normal drift within angle_threshold_deg=85 flips a smaller wing tri upside-down
    //    onto a larger wing tri in the same chart, causing strict 2D UV triangle overlap.
    let c40 = 40.0_f32.to_radians().cos();
    let s40 = 40.0_f32.to_radians().sin();
    let c88 = 88.0_f32.to_radians().cos();
    let s88 = 88.0_f32.to_radians().sin();
    let pos = vec![
        [0.0, 0.0, 0.0],                                              // 0: a0
        [1.0, 0.0, 0.0],                                              // 1: a1
        [0.0, 0.0, -0.01],                                            // 2: b0
        [1.0, 0.0, -0.01],                                            // 3: b1
        [0.0, 0.5 * s40, 0.5 * c40],                                  // 4: c0
        [0.0, 0.5 * s40, -0.01 - 0.5 * c40],                          // 5: d0
        [1.0, 0.5 * s40, -0.01 - 0.5 * c40],                          // 6: d1
        [0.0, 0.5 * s40 + 50.0 * s88, -0.01 - 0.5 * c40 - 50.0 * c88], // 7: e0
    ];
    let nrm = vec![[0.0, 1.0, 0.0]; pos.len()];
    let idx = vec![
        [0, 1, 2], // 0: +Y (seed)
        [1, 3, 2], // 1: +Y
        [1, 0, 4], // 2: -40 deg from +Y
        [2, 3, 5], // 3: +40 deg from +Y
        [3, 6, 5], // 4: +40 deg from +Y
        [5, 6, 7], // 5: +88 deg from +Y (huge)
    ];
    let cfg = UvUnwrapConfig {
        angle_threshold_deg: 85.0,
        tex_size: 1024,
        padding_px: 4,
        target_texels_per_m: None,
    };
    let (_op, _on, oi, ouv, _om, _oj, _ow, stats) =
        unwrap_and_pack_mesh(&pos, &nrm, &idx, &[], &[], &[], &cfg).unwrap();
    assert!(!stats.overlap_detected, "overlap_detected must be false");
    assert_no_uv_overlaps(&ouv, &oi);

    // 2. Extreme fallback (>100 charts at tex_size=32) must not overlap due to i32 rounding
    let mut many_pos = Vec::new();
    let mut many_nrm = Vec::new();
    let mut many_idx = Vec::new();
    for i in 0..400u32 {
        let base = i * 3;
        let x = (i % 20) as f32 * 2.0;
        let z = (i / 20) as f32 * 2.0;
        many_pos.extend_from_slice(&[
            [x, 0.0, z],
            [x + 1.0, 0.0, z],
            [x, 0.0, z + 1.0],
        ]);
        many_nrm.extend_from_slice(&[[0.0, 1.0, 0.0]; 3]);
        many_idx.push([base, base + 1, base + 2]);
    }
    let small_cfg = UvUnwrapConfig {
        angle_threshold_deg: 45.0,
        tex_size: 32,
        padding_px: 4,
        target_texels_per_m: None,
    };
    let (_, _, moi, mouv, _, _, _, mstats) =
        unwrap_and_pack_mesh(&many_pos, &many_nrm, &many_idx, &[], &[], &[], &small_cfg).unwrap();
    assert!(!mstats.overlap_detected, "fallback charts overlapped!");
    assert_no_uv_overlaps(&mouv, &moi);

    // 3. Large tex_size / padding_px must return Err cleanly instead of panicking on u32 overflow
    let bad_cfg = UvUnwrapConfig {
        angle_threshold_deg: 45.0,
        tex_size: u32::MAX,
        padding_px: u32::MAX,
        target_texels_per_m: None,
    };
    assert!(unwrap_and_pack_mesh(&pos, &nrm, &idx, &[], &[], &[], &bad_cfg).is_err());

    // 4. Huge finite f32 coordinates (1e20) must not overflow f32 cross/diag into Inf and misclassify valid tris
    let big_pos = vec![
        [0.0, 0.0, 0.0],
        [1e20, 0.0, 0.0],
        [0.0, 1e20, 0.0],
        [2e20, 0.0, 0.0],
        [2e20, 1e20, 0.0],
        [3e20, 0.0, 0.0],
    ];
    let big_nrm = vec![[0.0, 0.0, 1.0]; 6];
    let big_idx = vec![[0, 1, 2], [3, 4, 5]];
    let (_, _, boi, bouv, _, _, _, bstats) =
        unwrap_and_pack_mesh(&big_pos, &big_nrm, &big_idx, &[], &[], &[], &UvUnwrapConfig::default())
            .unwrap();
    assert!(!bstats.overlap_detected);
    assert_no_uv_overlaps(&bouv, &boi);
}

#[test]
fn strip_charts_lie_along_u_without_mirroring() {
    // A strip long in X and one long in Y: both must come out long in u.
    for (w, h) in [(1.0f32, 0.1f32), (0.1, 1.0)] {
        let positions = [[0.0, 0.0, 0.0], [w, 0.0, 0.0], [w, h, 0.0], [0.0, h, 0.0]];
        let normals = [[0.0, 0.0, 1.0]; 4];
        let indices = [[0, 1, 2], [0, 2, 3]];
        let cfg = reze_uv::UvUnwrapConfig {
            angle_threshold_deg: 45.0,
            tex_size: 512,
            padding_px: 4,
            target_texels_per_m: None,
        };
        let (_, _, tris, uvs, ..) =
            reze_uv::unwrap_and_pack_mesh(&positions, &normals, &indices, &[], &[], &[], &cfg)
                .unwrap();
        let span = |k: usize| {
            uvs.iter().map(|u| u[k]).fold(f32::MIN, f32::max)
                - uvs.iter().map(|u| u[k]).fold(f32::MAX, f32::min)
        };
        assert!(span(0) > 5.0 * span(1), "{w}x{h}: u {} v {}", span(0), span(1));
        for t in tris {
            let [a, b, c] = t.map(|i| uvs[i as usize]);
            assert!((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]) > 0.0);
        }
    }
}

#[test]
fn outline_packing_fills_more_of_the_sheet_than_boxes_and_never_overlaps() {
    // Thin triangles: each one's box is half empty, two of them fit one box.
    let (mut pos, mut nrm, mut idx) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..60u32 {
        let x = i as f32 * 3.0;
        let s = 0.5 + (i % 5) as f32 * 0.1;
        pos.extend([[x, 0.0, 0.0], [x + s, 0.0, 0.0], [x, 0.0, -s]]);
        nrm.extend([[0.0, 1.0, 0.0]; 3]);
        idx.push([i * 3, i * 3 + 1, i * 3 + 2]);
    }
    let cfg = UvUnwrapConfig { tex_size: 1024, padding_px: 4, ..Default::default() };
    let r = unwrap_and_pack_mesh(&pos, &nrm, &idx, &[], &[], &[], &cfg).unwrap();
    // boxes can give triangles no more than half the sheet
    assert!(r.7.coverage > 0.55, "coverage {}", r.7.coverage);
    assert_no_uv_overlaps(&r.3, &r.2);
}
