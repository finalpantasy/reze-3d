//! Joins two heavy balls and says how long it took: `union_time [rows] [rounds]`.
use reze_geom::csg::boolean_csg;
use reze_ops::BooleanOp;
use reze_types::MeshData;

fn ball(rows: u32, x: f32) -> MeshData {
    let (cols, tau) = (rows * 2, std::f32::consts::TAU);
    let mut m = MeshData::default();
    for i in 0..=rows {
        let (s, c) = (i as f32 / rows as f32 * tau * 0.5).sin_cos();
        let s = if i == rows { 0.0 } else { s };
        for j in 0..=cols {
            let (t, u) = ((j % cols) as f32 / cols as f32 * tau).sin_cos();
            m.positions.push([s * u + x, c, s * t]);
            m.normals.push([s * u, c, s * t]);
            m.uvs.push([j as f32 / cols as f32, i as f32 / rows as f32]);
        }
    }
    for i in 0..rows {
        for j in 0..cols {
            let (a, b) = (i * (cols + 1) + j, (i + 1) * (cols + 1) + j);
            if i > 0 {
                m.indices.push([a, a + 1, b]);
            }
            if i + 1 < rows {
                m.indices.push([a + 1, b + 1, b]);
            }
        }
    }
    m
}

fn main() {
    let arg = |k: usize, d: u32| std::env::args().nth(k).and_then(|a| a.parse().ok()).unwrap_or(d);
    let (a, b) = (ball(arg(1, 500), 0.0), ball(arg(1, 500), 1.0));
    for op in [BooleanOp::Union, BooleanOp::Difference, BooleanOp::Intersection] {
        for _ in 0..arg(2, 1) {
            let t = std::time::Instant::now();
            let out = boolean_csg(op, &a, &b).unwrap();
            println!("{op:?}: {} + {} triangles, {} left, volume {:.6}, {} ms", a.indices.len(), b.indices.len(), out.indices.len(), out.signed_volume(), t.elapsed().as_millis());
        }
    }
}
