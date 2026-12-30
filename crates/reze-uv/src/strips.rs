//! Develop a regular swept wall in path distance and perimeter distance.
//! All decisions are provisional until every wall triangle is accounted for.
use super::{ChartProjection, DVec3, FastHashMap};
use glam::DVec2;

pub(super) fn project(
    pos: &[[f32; 3]],
    tris: &[[u32; 3]],
    weld: &[usize],
    count: usize,
    normals: &[DVec3],
    adj: &[[Option<usize>; 3]],
) -> Option<Vec<ChartProjection>> {
    if tris.len() < 16 || tris.len() % 2 != 0 {
        return None;
    }
    let boundary = adj.iter().flatten().filter(|n| n.is_none()).count();
    let capped = boundary == 0;
    if capped {
        if tris.len() + 4 != 2 * count {
            return None;
        }
    } else if boundary < 8 || boundary % 2 != 0 || tris.len() + boundary != 2 * count {
        return None;
    }

    let welded = |i: usize| tris[i].map(|j| weld[j as usize]);
    let mut points = vec![DVec3::ZERO; count];
    for (&v, &p) in weld.iter().zip(pos) {
        points[v] = DVec3::from_array(p.map(f64::from));
    }

    // Reze tubes have exactly two flat fan centers, even with split cap normals.
    let mut center = vec![false; count];
    if capped {
        let mut first = vec![None; count];
        center.fill(true);
        for (i, &n) in normals.iter().enumerate() {
            for v in welded(i) {
                let base = first[v].get_or_insert(n);
                center[v] &= n.dot(*base) > 0.999999;
            }
        }
        if center.iter().filter(|&&c| c).count() != 2 {
            return None;
        }
    }

    // Each oriented edge must have a unique face. Remove the two cap fans.
    let mut faces = FastHashMap::default();
    let mut caps = 0;
    for i in 0..tris.len() {
        let t = welded(i);
        if t.iter().any(|&v| center[v]) {
            caps += 1;
            continue;
        }
        for k in 0..3 {
            let edge = (t[k], t[(k + 1) % 3]);
            if faces.insert(edge, (t[(k + 2) % 3], i)).is_some() {
                return None;
            }
        }
    }
    let mut rim = FastHashMap::default();
    for &(a, b) in faces.keys() {
        if !faces.contains_key(&(b, a)) && rim.insert(a, b).is_some() {
            return None;
        }
    }
    let sides = rim.len() / 2;
    if sides < 4 || rim.len() != 2 * sides || (capped && caps != rim.len()) {
        return None;
    }
    let start = *rim.keys().min()?;
    let mut row = Vec::with_capacity(sides);
    let mut v = start;
    for _ in 0..sides {
        row.push(v);
        v = rim.remove(&v)?;
    }
    if v != start {
        return None;
    }

    // Advance by one row of consistently triangulated quads. Either diagonal
    // convention works: the shorter correspondence follows the generators.
    let mut visited = center;
    let mut rows = vec![row];
    let mut u = vec![0.0];
    let mut perimeter = vec![0.0; sides + 1];
    let mut used = vec![false; tris.len()];
    let mut bands = Vec::new();
    loop {
        let ring = rows.last()?;
        for (j, &a) in ring.iter().enumerate() {
            if std::mem::replace(&mut visited[a], true) {
                return None;
            }
            perimeter[j + 1] += points[a].distance(points[ring[(j + 1) % sides]]);
        }
        if rim.contains_key(&ring[0]) {
            for j in 0..sides {
                if rim.remove(&ring[(j + 1) % sides])? != ring[j] {
                    return None;
                }
            }
            break;
        }
        let mut next = Vec::with_capacity(sides);
        for j in 0..sides {
            next.push(faces.get(&(ring[j], ring[(j + 1) % sides]))?.0);
        }
        let lengths = |shift: usize| {
            (0..sides)
                .map(|j| points[ring[(j + shift) % sides]].distance(points[next[j]]))
                .sum::<f64>()
                / sides as f64
        };
        let (a, b) = (lengths(0), lengths(1));
        let forward = b < a;
        if forward {
            next.rotate_right(1);
        }
        u.push(u.last()? + a.min(b));
        let mut band = Vec::with_capacity(sides);
        for j in 0..sides {
            let k = (j + 1) % sides;
            let &(c, i) = faces.get(&(ring[j], ring[k]))?;
            let &(d, h) = faces.get(&(next[k], next[j]))?;
            if (c, d)
                != (if forward {
                    (next[k], ring[j])
                } else {
                    (next[j], ring[k])
                })
                || used[i]
                || used[h]
                || i == h
            {
                return None;
            }
            used[i] = true;
            used[h] = true;
            band.push([i, h]);
        }
        rows.push(next);
        bands.push(band);
    }
    if rows.len() < 3 || visited.contains(&false) || used.iter().filter(|&&b| !b).count() != caps {
        return None;
    }
    for j in 1..=sides {
        perimeter[j] = perimeter[j - 1] + perimeter[j] / rows.len() as f64;
    }
    let width = *u.last()?;
    let height = perimeter[sides];
    if width < height || height <= 0.0 {
        return None;
    }
    // Long hoses would leave most of a square sheet empty. Cut only at
    // complete rings, near equal lengths so the stacked bands fit a square.
    let pieces = ((width / height).sqrt().round() as usize).clamp(1, bands.len().min(64));
    let mut result = Vec::new();
    let mut begin = 0;
    for part in 1..=pieces {
        let target = width * part as f64 / pieces as f64;
        let mut end = begin + 1;
        while end < bands.len() && (u[end] + u[end + 1]) * 0.5 < target {
            end += 1;
        }
        let mut chart = ChartProjection {
            follow_u: true,
            half: false,
            tri_indices: Vec::new(),
            local_tris: Vec::new(),
            orig_verts: Vec::new(),
            local_uv_m: Vec::new(),
            width_m: u[end] - u[begin],
            height_m: height,
            world_area_m2: 0.0,
        };
        let mut local = FastHashMap::default();
        for r in begin..end {
            for (j, pair) in bands[r].iter().enumerate() {
                for &i in pair {
                    let mut ids = [0; 3];
                    for (id, &vi) in ids.iter_mut().zip(&tris[i]) {
                        let w = weld[vi as usize];
                        let col = if w == rows[r][j] || w == rows[r + 1][j] {
                            j
                        } else {
                            j + 1
                        };
                        let row = if w == rows[r][col % sides] { r } else { r + 1 };
                        *id = *local.entry((vi, col)).or_insert_with(|| {
                            chart.orig_verts.push(vi);
                            chart
                                .local_uv_m
                                .push([u[row] - u[begin], height - perimeter[col]]);
                            (chart.orig_verts.len() - 1) as u32
                        });
                    }
                    let p = tris[i].map(|v| DVec3::from_array(pos[v as usize].map(f64::from)));
                    let q = ids.map(|id| DVec2::from_array(chart.local_uv_m[id as usize]));
                    let (stretch, area) = distortion(p, q)?;
                    if stretch > 1.5 {
                        return None;
                    }
                    chart.world_area_m2 += area;
                    chart.tri_indices.push(i);
                    chart.local_tris.push(ids);
                }
            }
        }
        result.push(chart);
        begin = end;
        if begin == bands.len() {
            break;
        }
    }
    Some(result)
}

// Ratio of singular values of d(position)/d(UV), independent of packing scale.
fn distortion([p, a, b]: [DVec3; 3], [q, c, d]: [DVec2; 3]) -> Option<(f64, f64)> {
    let (a, b, c, d) = (a - p, b - p, c - q, d - q);
    let det = c.perp_dot(d);
    let area2 = a.cross(b).length();
    if det <= 0.0 || area2 <= 0.0 {
        return None;
    }
    let sum = (a * d.y - b * c.y).length_squared() + (b * c.x - a * d.x).length_squared();
    let t = sum / (2.0 * det * area2);
    t.is_finite()
        .then_some((t + (t * t - 1.0).max(0.0).sqrt(), area2 * 0.5))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{unwrap_and_pack_mesh, UvUnwrapConfig};

    const N: usize = 16;
    const STEPS: usize = 24;

    // Same seam and cap splits as make_tube, with a 90-degree wooden handrail.
    fn rail(capped: bool) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
        let mut pos = Vec::new();
        let mut idx = Vec::new();
        for r in 0..=STEPS {
            let a = std::f64::consts::FRAC_PI_2 * r as f64 / STEPS as f64;
            let radial = DVec3::new(a.cos(), a.sin(), 0.0);
            for j in 0..=N {
                let b = std::f64::consts::TAU * (j % N) as f64 / N as f64;
                let p = radial * (0.96 + 0.06 * b.cos()) - DVec3::Z * (0.06 * b.sin());
                pos.push(p.as_vec3().to_array());
                if r < STEPS && j < N {
                    let a = (pos.len() - 1) as u32;
                    let d = a + N as u32 + 1;
                    idx.extend([[a, a + 1, d + 1], [a, d + 1, d]]);
                }
            }
        }
        if capped {
            for (r, point) in [(0, [0.96, 0., 0.]), (STEPS, [0., 0.96, 0.])] {
                let c = pos.len() as u32;
                pos.push(point);
                pos.extend_from_within(r * (N + 1)..r * (N + 1) + N);
                for j in 0..N {
                    let (a, b) = (c + 1 + j as u32, c + 1 + ((j + 1) % N) as u32);
                    idx.push(if r == 0 { [c, b, a] } else { [c, a, b] });
                }
            }
        }
        (pos, idx)
    }

    #[test]
    fn bent_wood_rail_stretch_and_fill() {
        for capped in [false, true] {
            let (p, mut t) = rail(capped);
            // Do not depend on consecutive triangles.
            t.reverse();
            let joints = (0..p.len()).map(|i| [i as u16; 4]).collect::<Vec<_>>();
            let (out, _, idx, uv, _, skin, _, stats) = unwrap_and_pack_mesh(
                &p,
                &vec![[0., 0., 1.]; p.len()],
                &t,
                &[],
                &joints,
                &vec![[0.25; 4]; p.len()],
                &UvUnwrapConfig::default(),
            )
            .unwrap();
            assert_eq!(stats.chart_count, if capped { 4 } else { 2 });
            assert!(!stats.overlap_detected);
            let mut worst = 1.0f64;
            let mut fill = 0.0;
            for (src, tri) in t.iter().zip(&idx) {
                assert_eq!(tri.map(|i| skin[i as usize][0] as u32), *src);
                let q = tri.map(|i| DVec2::from_array(uv[i as usize].map(f64::from)));
                let xyz = tri.map(|i| DVec3::from_array(out[i as usize].map(f64::from)));
                let (stretch, _) = distortion(xyz, q).unwrap();
                worst = worst.max(stretch);
                fill += 0.5 * (q[1] - q[0]).perp_dot(q[2] - q[0]);
                if (src[0] as usize) < (STEPS + 1) * (N + 1) {
                    for j in 0..3 {
                        let k = (j + 1) % 3;
                        let stride = (N + 1) as u32;
                        if src[j] / stride == src[k] / stride {
                            assert!((q[j].x - q[k].x).abs() < 1e-6);
                        }
                        if src[j] % stride == src[k] % stride {
                            assert!((q[j].y - q[k].y).abs() < 1e-6);
                        }
                    }
                }
            }
            eprintln!("capped={capped} worst stretch={worst:.5} fill={fill:.5}");
            assert!(worst < 1.08 && fill > 0.65 && fill < 1.0);
            assert!((fill - stats.coverage as f64).abs() < 1e-5);
        }
    }

    #[test]
    fn incomplete_or_badly_tapered_wall_falls_back() {
        for hole in [false, true] {
            let (mut p, mut t) = rail(false);
            if hole {
                t.drain(90..92);
            } else {
                p[8][2] += 0.2;
            }
            let result = unwrap_and_pack_mesh(
                &p,
                &vec![[0., 0., 1.]; p.len()],
                &t,
                &[],
                &[],
                &[],
                &UvUnwrapConfig::default(),
            )
            .unwrap();
            assert!(result.7.chart_count > 2);
            assert_eq!(result.2.len(), t.len());
            assert!(result.3.iter().flatten().all(|x| (0.0..=1.0).contains(x)));
        }
    }
}
