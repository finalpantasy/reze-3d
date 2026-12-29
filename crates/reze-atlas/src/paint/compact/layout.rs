//! Keep the source texel grid. Only translate whole connected islands.
use super::Leaf;
use glam::DVec3;
use reze_types::MeshData;
use reze_uv::charts::pack_unturned;

const GRID: i32 = 8;
const MAX: u32 = 4096;

pub(super) struct Tile {
    pub origin: [i32; 2],
    pub wh: [u32; 2],
    pub at: [u32; 2],
    vertices: Vec<usize>,
}

impl Tile {
    pub fn swatch() -> Self {
        Self { origin: [0; 2], wh: [64; 2], at: [0; 2], vertices: Vec::new() }
    }

    fn area(&self) -> u64 { u64::from(self.wh[0]) * u64::from(self.wh[1]) }
}

pub(super) fn regions(d: &MeshData, size: u32) -> Option<Vec<Tile>> {
    if !(64..=MAX).contains(&size) || size % GRID as u32 != 0 || d.uvs.len() != d.positions.len()
        || d.uvs.is_empty() || d.uvs.iter().flatten().any(|v| !(-8.0..=8.0).contains(v))
    {
        return None;
    }
    let tile = |vertices: Vec<usize>| {
        let mut lo = [i32::MAX; 2];
        let mut hi = [i32::MIN; 2];
        for &v in &vertices {
            for k in 0..2 {
                let p = d.uvs[v][k] * size as f32;
                lo[k] = lo[k].min(p.floor() as i32);
                hi[k] = hi[k].max(p.ceil() as i32);
            }
        }
        let origin = lo.map(|v| (v - GRID / 2).div_euclid(GRID) * GRID);
        let wh = [0, 1].map(|k| ((hi[k] + GRID / 2 + GRID - 1).div_euclid(GRID) * GRID - origin[k]) as u32);
        Tile { origin, wh, at: [0; 2], vertices }
    };
    let whole = tile((0..d.uvs.len()).collect());
    if let Some(islands) = super::super::islands(d).filter(|a| (2..=256).contains(&a.len())) {
        let pieces: Vec<_> = islands.into_iter().map(tile).collect();
        if pieces.iter().map(Tile::area).sum::<u64>() * 100 < whole.area() * 95 {
            return Some(pieces);
        }
    }
    (whole.wh.into_iter().max()? <= MAX).then_some(vec![whole])
}

pub(super) fn packable(leaves: &[Leaf]) -> bool {
    let n: usize = leaves.iter().map(|l| l.tiles.len()).sum();
    let area = leaves.iter().flat_map(|l| &l.tiles).map(Tile::area).sum::<u64>();
    let input = leaves.iter().map(|l| u64::from(l.size).pow(2)).sum::<u64>();
    n <= 256 && area <= u64::from(MAX).pow(2) && area < input * 3 / 2
}

pub(super) fn arrange(leaves: &mut [Leaf]) -> Option<[u32; 2]> {
    let grid = GRID as u32;
    let boxes: Vec<_> = leaves.iter().flat_map(|l| &l.tiles).map(|t| t.wh.map(|w| w / grid)).collect();
    let area: u64 = boxes.iter().map(|b| u64::from(b[0]) * u64::from(b[1])).sum();
    let min = ((area as f64).sqrt().ceil() as u32).max(*boxes.iter().flatten().max()?);
    let max = MAX / grid;
    // A larger square bound can yield a much smaller occupied rectangle.
    let (wh, spots) = (min..=max).step_by(4).chain([max]).filter_map(|edge| {
        let spots = pack_unturned(&boxes, edge)?;
        let mut wh = [0u32; 2];
        for (b, p) in boxes.iter().zip(&spots) {
            wh[0] = wh[0].max(p.x + b[0]);
            wh[1] = wh[1].max(p.y + b[1]);
        }
        Some((wh, spots))
    }).min_by_key(|(wh, _)| wh[0] * wh[1])?;
    for (t, p) in leaves.iter_mut().flat_map(|l| &mut l.tiles).zip(spots) {
        t.at = [p.x * grid, p.y * grid];
    }
    Some(wh.map(|d| d * grid))
}

// As in the GLB writer, accumulate the UV derivatives in file order, before
// translating and normalizing UVs. The atlas baker uses angle weights instead.
fn original_frames(d: &MeshData) -> Vec<[f32; 4]> {
    let mut acc = vec![(DVec3::ZERO, DVec3::ZERO); d.positions.len()];
    if d.uvs.len() == d.positions.len() {
        for tri in &d.indices {
            let [a, b, c] = tri.map(|v| v as usize);
            let edge = |v: usize| DVec3::from_array([0, 1, 2].map(|k| (d.positions[v][k] - d.positions[a][k]) as f64));
            let uv = |v: usize| [0, 1].map(|k| (d.uvs[v][k] - d.uvs[a][k]) as f64);
            let ([u1, v1], [u2, v2]) = (uv(b), uv(c));
            let det = u1 * v2 - u2 * v1;
            if !det.is_finite() || det.abs() < 1e-12 { continue; }
            let (x, y) = (edge(b), edge(c));
            let tangent = (v2 * x - v1 * y) * det.recip();
            let bitangent = (u1 * y - u2 * x) * det.recip();
            for i in [a, b, c] {
                acc[i].0 += tangent;
                acc[i].1 += bitangent;
            }
        }
    }
    acc.into_iter().zip(&d.normals).map(|((u, v), &normal)| {
        let n = crate::mesh::d3(normal);
        let len = n.length();
        let n = if len > 1e-8 && len.is_finite() { n / len } else { DVec3::Y };
        let t = u - n * n.dot(u);
        let len = t.length();
        let t = if len < 1e-8 || !len.is_finite() {
            let axis = if n.x.abs() < 0.9 { DVec3::X } else { DVec3::Y };
            n.cross(axis).normalize()
        } else { t / len };
        let w = if n.cross(t).dot(v) > 0.0 { -1.0 } else { 1.0 };
        [t.x as f32, t.y as f32, t.z as f32, w]
    }).collect()
}

pub(super) fn remap(d: &mut MeshData, leaf: &Leaf, wh: [u32; 2]) {
    if d.tangents.is_empty() { d.tangents = original_frames(d); }
    for t in &leaf.tiles {
        if leaf.size == 0 {
            let center = [0, 1].map(|k| (t.at[k] + t.wh[k] / 2) as f32 / wh[k] as f32);
            d.uvs = vec![center; d.positions.len()];
            continue;
        }
        for &i in &t.vertices {
            for k in 0..2 {
                let delta = t.at[k] as i32 - t.origin[k];
                d.uvs[i][k] = (d.uvs[i][k] * leaf.size as f32 + delta as f32) / wh[k] as f32;
            }
        }
    }
}
