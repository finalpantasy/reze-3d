//! Bilinear samples at the destination texel centers. Two source rows
//! suffice, plus the top and bottom rows for a vertical repeat.
use std::io::Cursor;

use anyhow::{Context, Result};

use super::{png_reader, Wrap};

#[derive(Clone, Copy)]
struct Pair {
    a: usize,
    b: usize,
    t: f32,
}

fn axis(input: usize, output: usize, wrap: Wrap) -> Vec<Pair> {
    (0..output)
        .map(|i| {
            // (i + 1/2) * input / output - 1/2, with an exact integer split.
            let numerator = ((2 * i + 1) * input) as i64 - output as i64;
            let denominator = 2 * output as i64;
            let lo = numerator.div_euclid(denominator) as i32;
            let frac = numerator.rem_euclid(denominator);
            Pair {
                a: wrap.sample(lo, input),
                // The right derivative is well-defined even at a texel center.
                b: wrap.sample(lo + 1, input),
                t: frac as f32 / denominator as f32,
            }
        })
        .collect()
}

/// Exact source repeats can skip interpolation only if the destination
/// divides into the same number of equal runs. Each shift by one run
/// advances a whole number of source texels at the same fractional phase.
pub(super) fn span(bytes: &[u8], mut source: usize, mut target: usize) -> usize {
    let mut size = bytes.len();
    while target >= 16 && target.is_multiple_of(2) && source.is_multiple_of(2) {
        let half = size / 2;
        if bytes[..half] != bytes[half..size] {
            break;
        }
        size = half;
        source /= 2;
        target /= 2;
    }
    target
}

pub(super) fn fill<T: Copy>(row: &mut [T], width: usize, samples: impl Iterator<Item = T>) {
    let (tile, rest) = row.split_at_mut(width);
    for (out, value) in tile.iter_mut().zip(samples) {
        *out = value;
    }
    for block in rest.chunks_exact_mut(width) {
        block.copy_from_slice(tile);
    }
}

pub(super) struct Grid<T> {
    x: Vec<Pair>,
    y: Vec<Pair>,
    next: usize,
    period: usize,
    rows: [Vec<T>; 2],
    edges: Option<[Vec<T>; 2]>,
}

pub(super) struct Sample<T> {
    pub top: [T; 2],
    pub bottom: [T; 2],
    pub u: f32,
    pub v: f32,
}

impl<T: Default + Copy> Grid<T> {
    pub(super) fn new(
        bytes: &[u8],
        source: (u32, u32),
        target: (u32, u32),
        wrap: Wrap,
        unpack: impl Fn(&[u8], &mut [T]),
    ) -> Result<Self> {
        let (w, h) = (source.0 as usize, source.1 as usize);
        let x = axis(w, target.0 as usize, wrap);
        let y = axis(h, target.1 as usize, wrap);
        // Extend and Mirror use exceptional edge samples outside the
        // source, even when the stored image is perfectly periodic.
        let mut period = if wrap == Wrap::Repeat { 0 } else { x.len() };
        let rows = || std::array::from_fn(|_| vec![T::default(); w]);
        let edges = if y.iter().any(|p| p.a > p.b) {
            let mut pre = png_reader(bytes)?;
            let mut edges = rows();
            for i in 0..h {
                let line = pre.next_row()?.context("missing boundary row")?;
                if i == 0 || i == h - 1 {
                    period = period.max(span(line.data(), w, x.len()));
                    unpack(line.data(), &mut edges[usize::from(i == 0)]);
                }
            }
            Some(edges)
        } else {
            None
        };
        Ok(Self {
            x,
            y,
            next: 0,
            rows: rows(),
            period,
            edges,
        })
    }

    pub(super) fn row(
        &mut self,
        reader: &mut png::Reader<Cursor<&[u8]>>,
        y: usize,
        unpack: impl Fn(&[u8], &mut [T]),
    ) -> Result<(usize, impl Iterator<Item = Sample<T>> + '_)> {
        let pair = self.y[y];
        let (top, bottom) = if pair.a > pair.b {
            let [last, first] = self.edges.as_ref().context("missing repeat edges")?;
            (last, first)
        } else {
            while self.next <= pair.b {
                let line = reader.next_row()?.context("missing source row")?;
                let row = &mut self.rows[self.next % 2];
                if self.period < self.x.len() {
                    self.period = self.period.max(span(line.data(), row.len(), self.x.len()));
                }
                unpack(line.data(), row);
                self.next += 1;
            }
            (&self.rows[pair.a % 2], &self.rows[pair.b % 2])
        };
        Ok((
            self.period,
            self.x.iter().map(move |p| Sample {
                top: [top[p.a], top[p.b]],
                bottom: [bottom[p.a], bottom[p.b]],
                u: p.t,
                v: pair.t,
            }),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repetition_must_align_in_source_and_destination_pixels() {
        let mut bytes = [13, 53, 27, 3, 99, 44].repeat(12);
        assert_eq!(span(&bytes, 24, 72), 18);
        assert_eq!(span(&bytes, 24, 50), 25);
        assert_eq!(span(&bytes, 24, 49), 49);
        assert_eq!(span(&bytes, 9, 36), 36);
        bytes[71] += 1;
        assert_eq!(span(&bytes, 24, 72), 72);
    }

    #[test]
    fn repeated_resampling_agrees_with_every_bilinear_lookup() {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 16, 3);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        let mut image = [17, 56, 23, 99].repeat(12);
        image[23] += 1;
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&image)
            .unwrap();
        let unpack = |src: &[u8], out: &mut [u8]| out.copy_from_slice(src);
        for wrap in [
            Wrap::Repeat,
            Wrap::Extend,
            Wrap::Mirror {
                tiles: [1; 2],
                shear: false,
            },
        ] {
            for width in [32, 34, 35] {
                let mut reader = png_reader(&bytes).unwrap();
                let mut grid = Grid::new(&bytes, (16, 3), (width, 6), wrap, unpack).unwrap();
                for y in 0..6 {
                    let (period, samples) = grid.row(&mut reader, y, unpack).unwrap();
                    let expected: Vec<_> = samples.map(|p| (p.top, p.bottom, p.u, p.v)).collect();
                    let mut got = vec![([0; 2], [0; 2], 0., 0.); width as usize];
                    fill(&mut got, period, expected.iter().copied());
                    assert_eq!(got, expected);
                    if wrap != Wrap::Repeat || y != 0 {
                        assert_eq!(period, width as usize);
                    } else if width == 32 {
                        assert_eq!(period, 8);
                    }
                }
                reader.finish().unwrap();
            }
        }
    }
}
