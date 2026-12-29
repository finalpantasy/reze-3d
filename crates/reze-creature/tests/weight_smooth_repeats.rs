//! The same smoothing gives the same bits every time.

use reze_creature::weights::{weight_smooth, SmoothKind};

#[test]
fn weight_smooth_gives_the_same_bits_every_time() {
    let side = 12u32;
    let at = |x: u32, y: u32| y * (side + 1) + x;
    let mut positions = Vec::new();
    for y in 0..=side {
        for x in 0..=side {
            positions.push([x as f32 * 0.1, y as f32 * 0.1, ((x * 7 + y * 3) % 5) as f32 * 0.013]);
        }
    }
    let mut tris = Vec::new();
    for y in 0..side {
        for x in 0..side {
            tris.push([at(x, y), at(x + 1, y), at(x + 1, y + 1)]);
            tris.push([at(x, y), at(x + 1, y + 1), at(x, y + 1)]);
        }
    }
    let start: Vec<([u16; 4], [f32; 4])> = positions
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let w = 0.3 + 0.55 * (p[0] / 1.3);
            ([(i % 3) as u16, 3 + (i % 2) as u16, 0, 0], [w, 1.0 - w, 0.0, 0.0])
        })
        .collect();
    for kernel in [SmoothKind::Uniform, SmoothKind::Cotangent] {
        let runs: Vec<Vec<u32>> = (0..8)
            .map(|_| {
                let mut w = start.clone();
                weight_smooth(&positions, &tris, &mut w, 5, 5, 0.7, None, kernel).unwrap();
                w.iter().flat_map(|(j, w)| j.map(u32::from).into_iter().chain(w.map(f32::to_bits))).collect()
            })
            .collect();
        let odd = runs.iter().filter(|r| **r != runs[0]).count();
        assert_eq!(odd, 0, "{odd} of 8 runs differ");
    }
}
