//! Fixed-density atlas packing. The UV unwrapper's free scaling and rotations
//! would change baked detail, so only reuse its run masks and grid search.
use super::{mask, runs, Grid, Mask, Vec2};
use crate::charts::{Chart, Spot};

/// Try to place atlas charts at their existing density, without turning them.
///
/// Supply each chart with its requested pixels per meter (including the source
/// multiplier), and its existing `[width, height]` in pixels excluding padding.
/// The returned spots are in input order and use the same origin as
/// [crate::charts::pack]. Boxes may overlap. Only paint occupied pixels.
/// The space between outlines is at least `pad` pixels, including space for
/// the atlas painter's edge sampling and dilation.
///
/// For a strict sheet-count improvement at the same density, pass one fewer
/// sheet than the box layout used. Keep that layout on `None`, including
/// unsupported inputs, a search budget limit, or no fit. A conservative grid
/// can miss valid layouts. No orientation or scale search is performed.
pub fn pack_shapes(
    charts: &[(&Chart, f64)],
    boxes: &[[u32; 2]],
    size: u32,
    sheets: u32,
    pad: u32,
) -> Option<Vec<Spot>> {
    if charts.len() != boxes.len() {
        return None;
    }
    if charts.is_empty() {
        return Some(Vec::new());
    }
    if sheets == 0 || !(1..=16384).contains(&size) || pad >= size || charts.len() > 4096 {
        return None;
    }
    // Round footprints outward to whole cells. Positions stay integral in
    // pixels and an incomplete row or column at the sheet edge stays unused.
    let cell = size.div_ceil(1024);
    let side = (size / cell) as usize;
    let mut order = (0..charts.len()).collect::<Vec<_>>();
    order.sort_by_key(|&i| {
        let [w, h] = boxes[i];
        std::cmp::Reverse((w.max(h), w as u64 * h as u64))
    });
    let mut spots = vec![Spot::default(); charts.len()];
    let mut grids: Vec<Grid> = Vec::new();
    // Bound temporary storage and scan conversion on pathological meshes.
    let mut spans = 4_000_000usize;
    let mut searches = 16_384usize;
    for i in order {
        let (chart, density) = charts[i];
        let [w, h] = boxes[i];
        if w < 2 || h < 2 || w.max(h) > size - pad {
            return None;
        }
        let m = footprint(chart, density, [w, h], pad, cell, &mut spans)?;
        let mut hit = None;
        for (sheet, grid) in grids.iter().enumerate() {
            searches = searches.checked_sub(1)?;
            if let Some((_, x, y)) = grid.find(&m, 0, side) {
                hit = Some((sheet, x, y));
                break;
            }
        }
        let (sheet, x, y) = if let Some(hit) = hit {
            hit
        } else {
            if grids.len() >= sheets.min(16) as usize || m.w > side || m.h > side {
                return None;
            }
            grids.push(Grid::new(side, 1.0));
            (grids.len() - 1, 0, 0)
        };
        grids[sheet].put(&m, x, y, 0);
        spots[i] = Spot {
            sheet: sheet as u32,
            x: x as u32 * cell + pad / 2,
            y: y as u32 * cell + pad / 2,
            turned: false,
        };
    }
    Some(spots)
}

// Reserve every pixel the atlas painter may write. Clip the expansion to
// each padded patch, just like the painter. Small patches can flood entirely.
fn footprint(
    chart: &Chart,
    density: f64,
    dims: [u32; 2],
    pad: u32,
    cell: u32,
    spans: &mut usize,
) -> Option<Mask> {
    if !density.is_finite()
        || density <= 0.0
        || chart.uv.is_empty()
        || chart.size.iter().any(|&d| !d.is_finite() || d <= 0.0)
    {
        return None;
    }
    let [w, h] = dims.map(|x| x + pad);
    let (nx, ny) = (w.div_ceil(cell), h.div_ceil(cell));
    let grid = cell as f64;
    let mut rows = vec![Vec::new(); ny as usize];
    let scale = [0, 1].map(|k| density.min((dims[k] - 1) as f64 / chart.size[k].max(1e-9)));
    let tiny = w * h <= 144;
    let radius = (pad.div_ceil(2) + 2) as f64;
    let mut valid = false;
    for tri in &chart.uv {
        let mut t = [[0.0; 2]; 3];
        for (q, p) in t.iter_mut().zip(tri) {
            for k in 0..2 {
                let x = p[k] * scale[k] + 0.5;
                if !x.is_finite() || !(0.5 - 1e-7..=dims[k] as f64 - 0.5 + 1e-7).contains(&x) {
                    return None;
                }
                q[k] = x + (pad / 2) as f64;
            }
        }
        let [a, b, c] = t;
        let det = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        // Translation to the final spot can change rounding at the painter's
        // degeneracy threshold. Reserve slivers too, even if they may be skipped.
        valid |= det.abs() >= 1e-12;
        if tiny {
            continue;
        }
        let low = a[1].min(b[1]).min(c[1]) - radius;
        let high = a[1].max(b[1]).max(c[1]) + radius;
        let first = (low / grid).floor().max(0.0) as usize;
        let end = ((high / grid).ceil() as usize).min(rows.len());
        *spans = spans.checked_sub(end - first)?;
        for (offset, row) in rows[first..end].iter_mut().enumerate() {
            let y = (first + offset) as f64 * grid;
            let (lo, hi) = (y - radius, y + grid + radius);
            let mut left = f64::INFINITY;
            let mut right = f64::NEG_INFINITY;
            for (mut p, mut q) in [(a, b), (b, c), (c, a)] {
                if p[1] > q[1] {
                    std::mem::swap(&mut p, &mut q);
                }
                if p[1] > hi || q[1] < lo {
                    continue;
                }
                let (mut x0, mut x1) = (p[0], q[0]);
                if q[1] > p[1] {
                    let x = |v: f64| p[0] + (v - p[1]) / (q[1] - p[1]) * (q[0] - p[0]);
                    x0 = x(lo.max(p[1]));
                    x1 = x(hi.min(q[1]));
                }
                left = left.min(x0.min(x1));
                right = right.max(x0.max(x1));
            }
            let start = ((left - radius) / grid).floor().max(0.0) as u32;
            let stop = (((right + radius) / grid).ceil() as u32).min(nx);
            if start < stop {
                row.push((start, stop));
            }
        }
    }
    if !valid {
        return None;
    }
    if tiny {
        rows.fill(vec![(0, nx)]);
    }
    let rows = rows.into_iter().map(runs).collect();
    Some(mask(rows, nx as usize, 0.0, Vec2::ZERO, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::charts::pack;
    use glam::DVec2;

    fn wedge(top: bool) -> Chart {
        let mut t = [[0., 0.], [1., 0.], [0., 1.]];
        if top {
            t = t.map(|p| p.map(|x| 1.0 - x));
        }
        Chart {
            tris: vec![0],
            uv: vec![t],
            size: [1., 1.],
        }
    }

    // Independent reference: sample pixel centers, then dilate with the
    // painter's four-neighbor kernel inside the patch.
    fn painted(c: &Chart, spot: Spot, w: u32, pad: u32) -> Vec<(u32, u32)> {
        let s = (w + pad) as usize;
        let origin = (pad / 2) as f64 + 0.5;
        let t = c.uv[0].map(|p| DVec2::from_array(p) * (w - 1) as f64 + DVec2::splat(origin));
        let mut bits = vec![false; s * s];
        for (i, set) in bits.iter_mut().enumerate() {
            let p = DVec2::new((i % s) as f64 + 0.5, (i / s) as f64 + 0.5);
            let mut inside = true;
            for j in 0..3 {
                let d = t[(j + 1) % 3] - t[j];
                let v = p - t[j];
                inside &= d.perp_dot(v) >= 0.0;
                *set |= (v - d * (v.dot(d) / d.length_squared()).clamp(0.0, 1.0)).length() <= 1.0;
            }
            *set |= inside;
        }
        for _ in 0..if s * s <= 144 {
            12
        } else {
            pad.div_ceil(2) + 1
        } {
            let old = bits.clone();
            for (i, v) in bits.iter_mut().enumerate() {
                *v |= (i % s > 0 && old[i - 1])
                    || (i % s + 1 < s && old[i + 1])
                    || (i >= s && old[i - s])
                    || (i + s < s * s && old[i + s]);
            }
        }
        bits.into_iter()
            .enumerate()
            .filter(|(_, set)| *set)
            .map(|(i, _)| {
                (
                    spot.x - pad / 2 + (i % s) as u32,
                    spot.y - pad / 2 + (i / s) as u32,
                )
            })
            .collect()
    }

    #[test]
    fn complementary_outlines_save_a_sheet_without_turning() {
        let (a, b) = (wedge(false), wedge(true));
        for pad in [4, 5] {
            let charts = [(&a, 99.), (&b, 99.)];
            let boxes = [[100, 100]; 2];
            assert!(pack(&boxes, 128, 1, pad).is_none());
            assert!(pack(&boxes, 128, 2, pad).is_some());
            let out = pack_shapes(&charts, &boxes, 128, 1, pad).unwrap();
            assert_eq!(out, pack_shapes(&charts, &boxes, 128, 1, pad).unwrap());
            assert!(out.iter().all(|s| !s.turned && s.sheet == 0));
            let mut pixels = std::collections::HashSet::new();
            for (spot, (c, _)) in out.iter().zip(charts) {
                for (x, y) in painted(c, *spot, 100, pad) {
                    assert!(x < 128 && y < 128 && pixels.insert((x, y)));
                }
            }
            let gap = (out[1].x as f64 + out[1].y as f64 - out[0].x as f64 - out[0].y as f64)
                / 2f64.sqrt();
            assert!(gap >= pad as f64);
            let fill = 99.0f64.powi(2) / 128.0f64.powi(2);
            eprintln!(
                "pad={pad} gap={gap:.2} px, box fill={:.4}, shape fill={:.4}",
                fill / 2.,
                fill
            );
        }
    }

    #[test]
    fn fixed_density_and_budget_are_never_relaxed() {
        let mut a = wedge(false);
        let items = [(&a, 99.); 2];
        let dims = [[100, 100]; 2];
        assert!(pack_shapes(&items, &dims, 128, 1, 4).is_none());
        let out = pack_shapes(&items, &dims, 128, 2, 4).unwrap();
        assert_eq!([out[0].sheet, out[1].sheet], [0, 1]);
        assert!(pack_shapes(&items, &dims, 100, 2, 4).is_none());
        assert!(pack_shapes(&items, &dims, 128, 0, 4).is_none());
        assert!(pack_shapes(&items, &dims[..1], 128, 2, 4).is_none());
        assert!(pack_shapes(&items, &dims, 128, 2, u32::MAX).is_none());
        assert!(pack_shapes(&[(&a, f64::NAN)], &dims[..1], 128, 2, 4).is_none());
        a.uv[0][1][0] = f64::INFINITY;
        assert!(pack_shapes(&[(&a, 99.)], &dims[..1], 128, 2, 4).is_none());
    }

    #[test]
    fn small_patches_reserve_their_whole_dilation_area() {
        let (a, b) = (wedge(false), wedge(true));
        let items = [(&a, 7.), (&b, 7.)];
        assert!(pack_shapes(&items, &[[8, 8]; 2], 23, 1, 4).is_none());
        let out = pack_shapes(&items, &[[8, 8]; 2], 24, 1, 4).unwrap();
        assert!(out[0].x.abs_diff(out[1].x) >= 12 || out[0].y.abs_diff(out[1].y) >= 12);
    }
}
