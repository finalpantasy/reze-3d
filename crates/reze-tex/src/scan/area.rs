//! Eight bilinear taps can miss whole threads once a tile shrinks by
//! more than 16:1. Integrate each covered pixel instead of sampling a grid.
use super::Samples;
use rayon::prelude::*;

// Common integer coordinates split partial edge pixels exactly.
fn footprint(i: usize, source: usize, dest: usize) -> impl Iterator<Item = (usize, u64)> {
    let step = dest as u64;
    let left = i as u64 * source as u64;
    let right = left + source as u64;
    (left / step..right.div_ceil(step)).map(move |j| {
        (j as usize, right.min((j + 1) * step) - left.max(j * step))
    })
}

pub(super) fn fit<const N: usize, T: Send>(
    p: &impl Samples, size: usize, pack: impl Fn([f32; N]) -> T + Send + Sync,
) -> Vec<T> {
    let (w, h) = p.dimensions();
    // Each output cell covers w * h common units. Count complete source
    // columns in order, then trim the two parts outside that cell.
    let columns: Vec<_> = (0..size).map(|x| {
        let left = x * w;
        let right = left + w;
        let start = left / size;
        let end = right.div_ceil(size);
        (start, end - start, (left - start * size) as u64, (end * size - right) as u64)
    }).collect();
    let scale = w as f64 * h as f64 * 255.0;
    let pack = &pack;
    (0..size).into_par_iter().flat_map_iter(|y| {
        let mut sums = vec![[0u64; N]; size];
        for (row, dy) in footprint(y, h, size) {
            for (&(offset, len, left, right), sum) in columns.iter().zip(&mut sums) {
                let start = row * w + offset;
                let mut line = [0u64; N];
                for c in p.span(start, len) {
                    for k in 0..N { line[k] += c[k] as u64; }
                }
                for v in &mut line { *v *= size as u64; }
                if left + right > 0 {
                    let first = p.pixel(start);
                    let last = p.pixel(start + len - 1);
                    for k in 0..N {
                        line[k] -= first[k] as u64 * left + last[k] as u64 * right;
                    }
                }
                for k in 0..N { sum[k] += line[k] * dy; }
            }
        }
        sums.into_iter().map(move |sum| pack(sum.map(|v| (v as f64 / scale) as f32)))
    }).collect()
}

#[cfg(test)]
mod tests {
    use crate::picture::Picture;
    use crate::scan::fit_channels;
    use crate::to_u8;

    #[test]
    fn thin_lines_keep_their_share_in_every_channel_at_every_offset() {
        for shift in 0..4 {
            let rgba = (0..256 * 256).map(|i| {
                let x = i % 4 == shift;
                let y = i / 256 % 4 == shift;
                [255 * x as u8, 255 * y as u8, 255 * (x && y) as u8, 255]
            }).collect();
            let p = Picture { w: 256, h: 256, rgba };
            let rgb = fit_channels::<3>(&p, 8, 1.0, 1.0);
            let red = fit_channels::<1>(&p, 8, 1.0, 1.0);
            assert_eq!(rgb.len(), 64);
            assert!(rgb.iter().all(|v| v.map(to_u8) == [64, 64, 16]));
            assert_eq!(red, vec![[0.25]; 64]);
        }
    }

    #[test]
    fn fractional_boundaries_split_one_column_and_one_row_between_neighbors() {
        let rgba = (0..67 * 41).map(|i| [
            255 * (i % 67 == 16) as u8,
            255 * (i / 67 == 10) as u8,
            255,
            255,
        ]).collect();
        let p = Picture { w: 67, h: 41, rgba };
        for (i, [r, g, b]) in fit_channels::<3>(&p, 4, 1.0, 1.0).into_iter().enumerate() {
            assert_eq!(r, [3.0, 1.0, 0.0, 0.0][i % 4] / 67.0);
            assert_eq!(g, [1.0, 3.0, 0.0, 0.0][i / 4] / 41.0);
            assert_eq!(b, 1.0);
        }
    }

    #[test]
    fn asymmetric_reductions_match_explicit_subpixels() {
        for (w, h, size) in [(1, 37, 1), (37, 2, 2), (4, 89, 4), (71, 47, 4), (139, 41, 8)] {
            let rgba = (0..w * h).map(|i| [i as u8, (i * 17) as u8, (i / w) as u8, 255]).collect();
            let p = Picture { w, h, rgba };
            let got = fit_channels::<3>(&p, size, 1.0, 1.0);
            assert_eq!(got.len(), size * size);
            for (i, pixel) in got.into_iter().enumerate() {
                let (x, y) = (i % size, i / size);
                let mut sum = [0u64; 3];
                for row in y * h..(y + 1) * h {
                    for col in x * w..(x + 1) * w {
                        let c = p.rgba[row / size * w + col / size];
                        for k in 0..3 { sum[k] += c[k] as u64; }
                    }
                }
                assert_eq!(pixel, sum.map(|v| (v as f64 / (w * h * 255) as f64) as f32));
            }
        }
    }
}
