//! Places just past the edges of the islands, carried on flat from the triangle they are nearest.
use super::raster::Hit;
use rayon::prelude::*;
use reze_types::MeshData;

/// Triangles by the bands of rows they reach, with the margin.
pub(super) fn bins(mesh: &MeshData, side: usize, rows: usize, margin: f32) -> Vec<Vec<u32>> {
    let mut bins = vec![Vec::new(); side.div_ceil(rows)];
    for (ti, tri) in mesh.indices.iter().enumerate() {
        let y = tri.map(|v| mesh.uvs[v as usize][1] * side as f32);
        let lo = (y[0].min(y[1]).min(y[2]) - margin).floor().max(0.0) as usize;
        let hi = ((y[0].max(y[1]).max(y[2]) + margin).ceil().max(0.0) as usize).min(side);
        if lo < hi {
            for bin in &mut bins[lo / rows..hi.div_ceil(rows)] {
                bin.push(ti as u32);
            }
        }
    }
    bins
}

/// For every texel of the rows from `top` that `taken` does not have and that lies within `margin`
/// texels of a triangle: that triangle and the barycentric weights, which go past 0 and 1.
pub(super) fn strip(mesh: &MeshData, side: usize, top: usize, taken: &[[u8; 3]], margin: f32, ids: &[u32], hits: &mut Vec<Hit>) {
    hits.clear();
    hits.resize(taken.len(), (u32::MAX, 0.0, 0.0, f32::MAX));
    let bottom = top + taken.len() / side;
    for &ti in ids {
        let t = mesh.indices[ti as usize].map(|v| mesh.uvs[v as usize].map(|x| x * side as f32));
        let area = (t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[2][0] - t[0][0]) * (t[1][1] - t[0][1]);
        if !area.is_finite() || area.abs() < 1e-9 {
            continue;
        }
        // one over the length of the side across from each corner
        let per: [f32; 3] = std::array::from_fn(|k| {
            let (a, b) = (t[(k + 1) % 3], t[(k + 2) % 3]);
            area.abs() / (a[0] - b[0]).hypot(a[1] - b[1]).max(1e-6)
        });
        let range = |k: usize, lo: usize, hi: usize| {
            let v = [t[0][k], t[1][k], t[2][k]];
            let a = (v[0].min(v[1]).min(v[2]) - margin).floor().max(0.0) as usize;
            let b = (v[0].max(v[1]).max(v[2]) + margin).ceil().max(0.0) as usize;
            a.max(lo)..b.min(hi)
        };
        for y in range(1, top, bottom) {
            for x in range(0, 0, side) {
                let at = (y - top) * side + x;
                if taken[at][2] != 0 {
                    continue;
                }
                let p = [x as f32 + 0.5, y as f32 + 0.5];
                let w = |a: [f32; 2], b: [f32; 2]| ((a[0] - p[0]) * (b[1] - p[1]) - (b[0] - p[0]) * (a[1] - p[1])) / area;
                let (b0, b1) = (w(t[1], t[2]), w(t[2], t[0]));
                let b2 = 1.0 - b0 - b1;
                let far = (-b0 * per[0]).max(-b1 * per[1]).max(-b2 * per[2]).max(0.0);
                if far < margin && far < hits[at].3 {
                    hits[at] = (ti, b1, b2, far);
                }
            }
        }
    }
}

/// Fills the rows' unknown texels near the islands with what `value` says of them.
pub(super) fn fill(mesh: &MeshData, side: usize, edge: &mut [[u8; 3]], margin: f32, value: impl Fn(&[Hit], &mut [[u8; 3]]) + Sync) {
    let rows = 8.min(side);
    let bins = bins(mesh, side, rows, margin);
    edge.par_chunks_mut(rows * side).zip(bins.par_iter()).enumerate().for_each_init(Vec::new, |hits, (band, (edge, ids))| {
        strip(mesh, side, band * rows, edge, margin, ids, hits);
        if hits.iter().any(|h| h.0 != u32::MAX) {
            value(hits, edge);
        }
    });
}
