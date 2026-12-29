//! A spun dome shades smoothly and a sharp rim stays sharp.
use reze_geom::extrude_lathe::make_lathe;
use reze_types::ScalarInput;

fn spin(p: &[[f64; 2]]) -> reze_types::MeshData {
    let p: Vec<[ScalarInput; 2]> = p.iter().map(|q| q.map(ScalarInput::Number)).collect();
    make_lathe(&p, std::f64::consts::TAU, 48, true).unwrap()
}

/// Largest angle in degrees between normals that share the position `(r, y)`.
fn spread(m: &reze_types::MeshData, r: f64, y: f64) -> f32 {
    let at: Vec<_> = m
        .positions
        .iter()
        .zip(&m.normals)
        .filter(|(p, _)| (p[0] as f64 - r).abs() < 1e-6 && (p[1] as f64 - y).abs() < 1e-6 && (p[2] as f64).abs() < 1e-6)
        .map(|(_, n)| *n)
        .collect();
    assert!(at.len() > 1, "no shared point at {r} {y}");
    let mut worst = 0f32;
    for a in &at {
        for b in &at {
            worst = worst.max((a[0] * b[0] + a[1] * b[1] + a[2] * b[2]).clamp(-1.0, 1.0).acos().to_degrees());
        }
    }
    worst
}

#[test]
fn lathe_smooths_shallow_corners_and_keeps_sharp_ones() {
    let dome = spin(&[[0.0, 0.0], [0.19, 0.0], [0.19, 0.10], [0.175, 0.15], [0.125, 0.19], [0.0, 0.21]]);
    assert!(spread(&dome, 0.175, 0.15) < 0.1, "dome is faceted");
    assert!(spread(&dome, 0.0, 0.21) < 0.1, "dome tip is a cone point");
    assert!(spread(&dome, 0.19, 0.0) > 80.0, "sharp base edge was rounded off");
}
