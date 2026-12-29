//! GPU vs exact `f64` CPU parity tests for the batch AO occlusion API (`reze_tex_gpu::ao`).

use reze_tex_gpu::{
    blocked_counts, blocked_counts_cpu_reference, blocked_counts_with_uncertain, AoSample, AoScene,
    GpuBakeContext,
};

fn box_tris(lo: [f64; 3], hi: [f64; 3]) -> Vec<[[f64; 3]; 3]> {
    let v = [
        [lo[0], lo[1], lo[2]],
        [hi[0], lo[1], lo[2]],
        [hi[0], hi[1], lo[2]],
        [lo[0], hi[1], lo[2]],
        [lo[0], lo[1], hi[2]],
        [hi[0], lo[1], hi[2]],
        [hi[0], hi[1], hi[2]],
        [lo[0], hi[1], hi[2]],
    ];
    let f = [
        [0, 2, 1], [0, 3, 2], // -z
        [4, 5, 6], [4, 6, 7], // +z
        [0, 1, 5], [0, 5, 4], // -y
        [3, 7, 6], [3, 6, 2], // +y
        [0, 4, 7], [0, 7, 3], // -x
        [1, 2, 6], [1, 6, 5], // +x
    ];
    f.iter().map(|t| [v[t[0]], v[t[1]], v[t[2]]]).collect()
}

#[test]
#[ignore = "requires Vulkan RTX GPU; run under turn run --vram 2"]
fn ao_exact_parity_corner_shifted_and_chunked() {
    let mut tris = Vec::new();
    // Floor + two walls forming a 3-way concave corner + floating pillar.
    tris.extend(box_tris([-1.0, -0.1, -1.0], [1.0, 0.0, 1.0]));
    tris.extend(box_tris([-1.0, 0.0, -0.6], [1.0, 1.0, -0.5]));
    tris.extend(box_tris([-0.6, 0.0, -1.0], [-0.5, 1.0, 1.0]));
    tris.extend(box_tris([0.15, 0.0, 0.15], [0.35, 0.8, 0.35]));

    // Sample floor points, wall points, corner points, and grazing rays near pillar edges.
    let mut samples = Vec::new();
    for iy in 0..16 {
        for ix in 0..16 {
            let x = -0.45 + (ix as f64 / 15.0) * 1.1;
            let z = -0.45 + (iy as f64 / 15.0) * 1.1;
            let turn = ((ix * 31 + iy * 17) as f64) * 0.13;
            samples.push(AoSample {
                p: [x, 0.0, z],
                n: [0.0, 1.0, 0.0],
                reach: 0.45,
                turn,
            });
        }
    }
    // Wall samples facing +z and +x
    for i in 0..32 {
        let t = i as f64 / 31.0;
        samples.push(AoSample {
            p: [-0.4 + t * 0.9, 0.05 + t * 0.6, -0.5],
            n: [0.0, 0.0, 1.0],
            reach: 0.3,
            turn: t * 6.28,
        });
        samples.push(AoSample {
            p: [-0.5, 0.05 + t * 0.6, -0.4 + t * 0.9],
            n: [1.0, 0.0, 0.0],
            reach: 0.3,
            turn: t * 3.14,
        });
    }

    let rays = 40u32;
    let cpu = blocked_counts_cpu_reference(&tris, &samples, rays);
    let gpu = blocked_counts_with_uncertain(&tris, &samples, rays, 64 * 1024 * 1024).unwrap();

    assert_eq!(gpu.counts.len(), cpu.len());
    let mut unc_flag = vec![false; samples.len()];
    for &ui in &gpu.uncertain {
        unc_flag[ui as usize] = true;
    }
    for i in 0..samples.len() {
        if !unc_flag[i] {
            assert_eq!(
                gpu.counts[i], cpu[i],
                "certain sample {i} disagreed with f64 CPU ref (gpu={}, cpu={})",
                gpu.counts[i], cpu[i]
            );
        }
    }

    // Hybrid GPU + exact f64 CPU refine on uncertain indices must match CPU bit-for-bit.
    let mut hybrid = gpu.counts.clone();
    if !gpu.uncertain.is_empty() {
        let subset: Vec<AoSample> = gpu.uncertain.iter().map(|&i| samples[i as usize]).collect();
        let fixed = blocked_counts_cpu_reference(&tris, &subset, rays);
        for (&idx, val) in gpu.uncertain.iter().zip(fixed) {
            hybrid[idx as usize] = val;
        }
    }
    assert_eq!(hybrid, cpu);

    // Reusable AoScene with forced small max_bytes exercises multi-chunk dispatch cleanly.
    let ctx = GpuBakeContext::shared().unwrap();
    let scene = AoScene::new(ctx, &tris, 64 * 1024 * 1024).unwrap();
    let tight_budget = scene.scene_bytes() + 12_000; // fits ~100 samples/chunk -> multiple chunks!
    let chunked = scene.blocked_counts(&samples, rays, tight_budget).unwrap();
    assert_eq!(chunked, gpu);

    // One-shot convenience API matches AoBatchResult.counts.
    let oneshot = blocked_counts(&tris, &samples, rays, 64 * 1024 * 1024).unwrap();
    assert_eq!(oneshot, gpu.counts);

    // Huge coordinate shift (far from origin) still matches thanks to f64 scene centering.
    let off = [1500.0, -750.0, 2250.0];
    let shift_tris: Vec<[[f64; 3]; 3]> = tris
        .iter()
        .map(|t| t.map(|p| [p[0] + off[0], p[1] + off[1], p[2] + off[2]]))
        .collect();
    let shift_samples: Vec<AoSample> = samples
        .iter()
        .map(|s| AoSample {
            p: [s.p[0] + off[0], s.p[1] + off[1], s.p[2] + off[2]],
            ..*s
        })
        .collect();
    let s_cpu = blocked_counts_cpu_reference(&shift_tris, &shift_samples, rays);
    let s_gpu = blocked_counts_with_uncertain(&shift_tris, &shift_samples, rays, 64 * 1024 * 1024).unwrap();
    let mut s_unc = vec![false; s_cpu.len()];
    for &ui in &s_gpu.uncertain {
        s_unc[ui as usize] = true;
    }
    for i in 0..s_cpu.len() {
        if !s_unc[i] {
            assert_eq!(s_gpu.counts[i], s_cpu[i], "shifted certain sample {i} disagreed");
        }
    }
}

#[test]
#[ignore = "requires Vulkan RTX GPU; run under turn run --vram 2"]
fn ao_budget_and_empty_inputs_safe() {
    let tris = box_tris([-1.0, -1.0, -1.0], [1.0, 1.0, 1.0]);
    let samples = vec![AoSample {
        p: [0.0, 0.0, 0.0],
        n: [0.0, 1.0, 0.0],
        reach: 2.0,
        turn: 0.0,
    }];
    // Closed box around origin -> all 40 rays blocked!
    let res = blocked_counts_with_uncertain(&tris, &samples, 40, 64 * 1024 * 1024).unwrap();
    assert_eq!(res.counts, vec![40]);
    assert!(res.uncertain.is_empty());

    // Empty triangles -> 0 blocked rays.
    let empty_res = blocked_counts(&[], &samples, 40, 64 * 1024 * 1024).unwrap();
    assert_eq!(empty_res, vec![0]);

    // Zero rays -> 0 blocked rays.
    let zero_res = blocked_counts(&tris, &samples, 0, 64 * 1024 * 1024).unwrap();
    assert_eq!(zero_res, vec![0]);

    // Too-tight budget on AoScene::blocked_counts returns Err cleanly without allocating.
    let ctx = GpuBakeContext::shared().unwrap();
    let scene = AoScene::new(ctx, &tris, 64 * 1024 * 1024).unwrap();
    let err = scene.blocked_counts(&samples, 40, scene.scene_bytes() + 16).unwrap_err();
    assert!(err.contains("budget"), "expected budget err, got: {err}");
}
