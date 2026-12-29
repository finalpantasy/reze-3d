//! Rasterize UV triangles in strips. Keep the source order in each
//! strip so equally near triangles always give the original winner.
use reze_types::MeshData;

pub(super) type Hit = (u32, f32, f32, f32);
const EMPTY: Hit = (u32::MAX, 0.0, 0.0, f32::MAX);

fn span([a, b, c]: [f32; 3], side: usize) -> (usize, usize) {
    let lo = a.min(b).min(c) - 1.0;
    let hi = a.max(b).max(c) + 1.0;
    (lo.floor().max(0.0) as usize, (hi.ceil().max(0.0) as usize).min(side))
}

// Keep a bounded index even when thousands of UV faces span the entire
// sheet. In that case use one interval per triangle or consecutive group
// instead of copying the same triangle number into hundreds of bins.
pub(super) enum Index {
    Bands(Vec<Vec<u32>>),
    Intervals { group: usize, ranges: Vec<(u16, u16)> },
}

fn band_range(mesh: &MeshData, tri: [u32; 3], side: usize, rows: usize) -> Option<(usize, usize)> {
    let t = tri.map(|v| mesh.uvs[v as usize].map(|x| x * side as f32));
    let area = (t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[2][0] - t[0][0]) * (t[1][1] - t[0][1]);
    if !area.is_finite() || area.abs() < 1e-9 { return None; }
    let (x0, x1) = span(t.map(|p| p[0]), side);
    let (y0, y1) = span(t.map(|p| p[1]), side);
    (x0 < x1 && y0 < y1).then(|| (y0 / rows, y1.div_ceil(rows)))
}

pub(super) fn bins(mesh: &MeshData, side: usize, rows: usize) -> Index {
    build(mesh, side, rows, 4 * 1024 * 1024)
}

fn build(mesh: &MeshData, side: usize, rows: usize, limit: usize) -> Index {
    let mut left = limit;
    let mut bins = vec![Vec::new(); side.div_ceil(rows)];
    for (ti, &tri) in mesh.indices.iter().enumerate() {
        let Some((lo, hi)) = band_range(mesh, tri, side, rows) else { continue };
        if hi - lo > left {
            drop(bins);
            let group = mesh.indices.len().div_ceil(limit);
            let ranges = mesh.indices.chunks(group).map(|tris| {
                tris.iter().filter_map(|&t| band_range(mesh, t, side, rows))
                    .fold((u16::MAX, 0u16), |(a, b), (l, h)| (a.min(l as u16), b.max(h as u16)))
            }).collect();
            return Index::Intervals { group, ranges };
        }
        left -= hi - lo;
        for band in &mut bins[lo..hi] { band.push(ti as u32); }
    }
    Index::Bands(bins)
}

impl Index {
    pub(super) fn render(
        &self, mesh: &MeshData, side: usize, rows: usize, band: usize, count: usize, hits: &mut Vec<Hit>,
    ) -> bool {
        let top = band * rows;
        match self {
            Self::Bands(bins) => {
                if bins[band].is_empty() { return false; }
                strip(mesh, side, top, count, bins[band].iter().map(|&v| v as usize), hits);
            }
            Self::Intervals { group, ranges } => {
                let ids = ranges.iter().enumerate()
                    .filter(|&(_, &(lo, hi))| (lo as usize..hi as usize).contains(&band))
                    .flat_map(|(i, _)| i * group..((i + 1) * group).min(mesh.indices.len()));
                strip(mesh, side, top, count, ids, hits);
            }
        }
        true
    }
}

fn strip(
    mesh: &MeshData, side: usize, top: usize, count: usize, triangles: impl Iterator<Item = usize>, hits: &mut Vec<Hit>,
) {
    hits.clear();
    hits.resize(count, EMPTY);
    let bottom = top + count / side;
    for ti in triangles {
        let tri = mesh.indices[ti];
        let t = tri.map(|v| mesh.uvs[v as usize].map(|x| x * side as f32));
        let area = (t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[2][0] - t[0][0]) * (t[1][1] - t[0][1]);
        if !area.is_finite() || area.abs() < 1e-9 {
            continue;
        }
        let (x0, x1) = span(t.map(|p| p[0]), side);
        let (y0, y1) = span(t.map(|p| p[1]), side);
        for y in y0.max(top)..y1.min(bottom) {
            let row = &mut hits[(y - top) * side..][..side];
            for x in x0..x1 {
                let p = [x as f32 + 0.5, y as f32 + 0.5];
                let w = |a: [f32; 2], b: [f32; 2]| {
                    ((a[0] - p[0]) * (b[1] - p[1]) - (b[0] - p[0]) * (a[1] - p[1])) / area
                };
                let (b0, b1) = (w(t[1], t[2]), w(t[2], t[0]));
                let b2 = 1.0 - b0 - b1;
                // how far outside, in barycentric terms; texels just outside fill the seams
                let outside = (-b0.min(b1).min(b2)).max(0.0);
                let near = outside * area.abs().sqrt();
                if near < 1.0 && near < row[x].3 {
                    row[x] = (ti as u32, b1, b2, near);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_match_source_order_across_edges_ties_and_empty_rows() {
        let mesh = MeshData {
            uvs: vec![
                [-0.2, 0.1], [0.4, 0.01], [0.5, 0.89], [0.22, 0.4],
                [1.2, -0.5], [1.1, 0.49], [0.75, 0.25], [0.77, 0.31],
                [0.25, 0.265625], [0.25, 0.25], [0.25, 1.5],
            ],
            indices: vec![[0, 1, 2], [2, 3, 0], [0, 1, 2], [4, 5, 6],
                [7, 8, 9], [8, 8, 9], [10, 10, 10]],
            ..Default::default()
        };
        for side in [64, 128, 256] {
            let mut full = Vec::new();
            strip(&mesh, side, 0, side * side, 0..mesh.indices.len(), &mut full);
            assert!(full.iter().any(|h| h.0 == 0));
            assert!(!full.iter().any(|h| h.0 == 2));
            for rows in [1, 4, 7, 16, 64] {
                for index in [bins(&mesh, side, rows), build(&mesh, side, rows, 2)] {
                    let mut hits = Vec::new();
                    for b in 0..side.div_ceil(rows) {
                        let top = b * rows;
                        let len = rows.min(side - top) * side;
                        if !index.render(&mesh, side, rows, b, len, &mut hits) {
                            hits.clear();
                            hits.resize(len, EMPTY);
                        }
                        assert_eq!(hits, full[top * side..][..len]);
                    }
                }
            }
        }
    }

    #[test]
    fn degenerate_and_off_sheet_faces_need_no_storage() {
        let mut mesh = MeshData {
            uvs: vec![[0., 0.], [1., 1.], [2., 0.], [2., 1.], [3., 0.]],
            indices: vec![[0, 0, 1]; 4_097],
            ..Default::default()
        };
        mesh.indices.extend([[2, 3, 4]; 4_097]);
        let Index::Bands(bands) = build(&mesh, 4096, 4, 1) else { panic!("empty faces used bins") };
        assert!(bands.iter().all(Vec::is_empty));
    }
}
