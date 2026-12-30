//! glTF decodes base color and emission as sRGB, and data maps as linear.
//! A Blender image declares its encoding independently of its destination.
use std::collections::HashMap;
use std::io::{Cursor, Write};

use anyhow::{ensure, Context, Result};
use png::{BitDepth, ColorType};

use super::file::At;
use super::Transform;
use crate::{Image, Model};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Space {
    Srgb,
    Linear,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Alpha {
    Independent,
    Linked,
    Unlinked,
}

impl Space {
    pub(super) fn source(image: &At) -> Option<Self> {
        match image.str("colorspace_settings.name").as_str() {
            "sRGB" => Some(Self::Srgb),
            "Non-Color" | "Raw" | "Linear" | "Linear Rec.709" => Some(Self::Linear),
            _ => None,
        }
    }

    pub(super) fn sample(self, value: f64) -> f64 {
        match self {
            Self::Srgb if value <= 0.0031308 => value * 12.92,
            Self::Srgb => 1.055 * value.powf(1.0 / 2.4) - 0.055,
            Self::Linear if value <= 0.04045 => value / 12.92,
            Self::Linear => ((value + 0.055) / 1.055).powf(2.4),
        }
    }

    /// Re-encode only an incompatible PNG. Stream rows to avoid a second
    /// full-resolution pixel buffer, retaining both alpha and bit depth.
    fn convert(self, bytes: &[u8]) -> Result<Option<Vec<u8>>> {
        encode(png_reader(bytes)?, Some(self), [0; 2], Alpha::Independent)
    }
}

fn encode(
    mut reader: png::Reader<Cursor<&[u8]>>,
    target: Option<Space>,
    border: [u32; 2],
    alpha: Alpha,
) -> Result<Option<Vec<u8>>> {
    let (width, height) = reader.info().size();
    let (kind, depth) = reader.output_color_type();
    let channels = match kind {
        ColorType::Grayscale | ColorType::GrayscaleAlpha => 1,
        ColorType::Rgb | ColorType::Rgba => 3,
        _ => anyhow::bail!("unsupported PNG channels"),
    };
    let max = match depth {
        BitDepth::Eight => 255,
        BitDepth::Sixteen => 65535,
        _ => anyhow::bail!("unsupported PNG depth"),
    };
    let associate = alpha == Alpha::Unlinked && kind.samples() > channels;
    if !associate && target.is_none() && border == [0; 2] {
        return Ok(None);
    }
    let table = target.filter(|_| !associate).map(|space| {
        (0..=max)
            .map(|i| (space.sample(i as f64 / max as f64) * max as f64).round() as u16)
            .collect::<Vec<u16>>()
    });
    let mut row = vec![0; reader.output_line_size(width).context("invalid PNG row")?];
    // glTF lacks a transparent-black border sampler. Add the missing
    // texels and clamp there, including alpha for clipped RGB inputs.
    let [x, y] = border;
    let padded = x != 0;
    let out_kind = match (kind, padded) {
        (ColorType::Rgb, true) => ColorType::Rgba,
        (ColorType::Grayscale, true) => ColorType::GrayscaleAlpha,
        _ => kind,
    };
    let (width, height) = (width + 2 * x, height + 2 * y);
    let sample_bytes = if depth == BitDepth::Eight { 1 } else { 2 };
    let stride = out_kind.samples() * sample_bytes;
    let line_size = width as usize * stride;
    ensure!(
        width <= 16384 && height <= 16384 && line_size * height as usize <= 512 << 20,
        "oversized padded PNG"
    );
    let mut output = Vec::new();
    let mut encoder = png::Encoder::new(&mut output, width, height);
    encoder.set_color(out_kind);
    encoder.set_depth(depth);
    // Fast stream compression can inflate periodic textures to many times their
    // original size. A low deflate level also handles noisy normal maps.
    encoder.set_deflate_compression(png::DeflateCompression::Level(3));
    encoder.set_filter(png::Filter::Sub);
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer_with_size(64 << 10)?;
    let mut line = vec![0; if padded { line_size } else { 0 }];
    let bleed = alpha == Alpha::Linked;
    let mut edge = vec![0; line.len()];
    let mut first = true;
    let mut changed = padded;
    while reader.read_row(&mut row)?.is_some() {
        if associate {
            changed |= associate_row(&mut row, channels, depth, target.is_none());
        } else if let Some(table) = &table {
            if depth == BitDepth::Eight {
                for pixel in row.chunks_exact_mut(kind.samples()) {
                    for c in &mut pixel[..channels] {
                        let v = table[*c as usize] as u8;
                        changed |= *c != v;
                        *c = v;
                    }
                }
            } else {
                for pixel in row.chunks_exact_mut(2 * kind.samples()) {
                    for c in pixel[..2 * channels].chunks_exact_mut(2) {
                        let old = u16::from_be_bytes([c[0], c[1]]);
                        let v = table[old as usize];
                        changed |= old != v;
                        c.copy_from_slice(&v.to_be_bytes());
                    }
                }
            }
        }
        if padded {
            let inset = x as usize * stride;
            let (left, rest) = line.split_at_mut(inset);
            let (pixels, right) = rest.split_at_mut(line_size - 2 * inset);
            if kind == out_kind {
                pixels.copy_from_slice(&row);
            } else {
                let n = stride - sample_bytes;
                for (pixel, rgb) in pixels.chunks_exact_mut(stride).zip(row.chunks_exact(n)) {
                    pixel[..n].copy_from_slice(rgb);
                    pixel[n..].fill(255);
                }
            }
            if bleed {
                // Linked opacity is interpolated separately. Extend RGB into
                // the transparent texels to avoid a dark fringe.
                let n = stride - sample_bytes;
                for (side, rgb) in [
                    (left, &pixels[..n]),
                    (right, &pixels[pixels.len() - stride..][..n]),
                ] {
                    for pixel in side.chunks_exact_mut(stride) {
                        pixel[..n].copy_from_slice(rgb);
                    }
                }
            }
            if first {
                if bleed {
                    transparent(&line, &mut edge, stride, sample_bytes);
                }
                for _ in 0..y {
                    stream.write_all(&edge)?;
                }
                first = false;
            }
            stream.write_all(&line)?;
        } else {
            stream.write_all(&row)?;
        }
    }
    if bleed {
        transparent(&line, &mut edge, stride, sample_bytes);
    }
    for _ in 0..y {
        stream.write_all(&edge)?;
    }
    reader.finish()?;
    stream.finish()?;
    writer.finish()?;
    Ok(changed.then_some(output))
}

fn transparent(row: &[u8], edge: &mut [u8], stride: usize, sample_bytes: usize) {
    edge.copy_from_slice(row);
    for pixel in edge.chunks_exact_mut(stride) {
        pixel[stride - sample_bytes..].fill(0);
    }
}

// Byte buffers in Cycles are associated before sRGB decoding. Higher
// precision PNGs are loaded as floats and associated in linear light.
// Keep the alpha samples untouched in both cases.
fn associate_row(row: &mut [u8], channels: usize, depth: BitDepth, srgb: bool) -> bool {
    // Color association is pixel-local. Reuse only exact whole-pixel
    // repeats on the current row, without assuming a global tile size.
    let stride = (channels + 1) * if depth == BitDepth::Eight { 1 } else { 2 };
    let mut span = row.len();
    while span >= 16 * stride && span.is_multiple_of(2 * stride) {
        let half = span / 2;
        if row[..half] != row[half..span] {
            break;
        }
        span = half;
    }
    let (row, repeats) = row.split_at_mut(span);
    let mut changed = false;
    if depth == BitDepth::Eight {
        for p in row.chunks_exact_mut(channels + 1) {
            let a = p[channels] as u16;
            for c in &mut p[..channels] {
                let product = *c as u16 * a;
                let v = if srgb {
                    ((product + 127) / 255) as u8
                } else {
                    (Space::Srgb.sample(product as f64 / 65025.) * 255.).round() as u8
                };
                changed |= *c != v;
                *c = v;
            }
        }
    } else {
        let end = 2 * channels;
        for p in row.chunks_exact_mut(end + 2) {
            let a = u16::from_be_bytes([p[end], p[end + 1]]) as f64 / 65535.;
            for c in p[..end].chunks_exact_mut(2) {
                let old = u16::from_be_bytes([c[0], c[1]]);
                let v = old as f64 / 65535.;
                let linear = if srgb { Space::Linear.sample(v) } else { v };
                let new = (Space::Srgb.sample(linear * a) * 65535.).round() as u16;
                changed |= old != new;
                c.copy_from_slice(&new.to_be_bytes());
            }
        }
    }
    if changed {
        for repeat in repeats.chunks_exact_mut(span) {
            repeat.copy_from_slice(row);
        }
    }
    changed
}

#[derive(Clone, Copy)]
pub(super) struct Border {
    pub(super) pixels: [u32; 2],
    size: [u32; 2],
}

impl Border {
    pub(super) fn new((width, height): (u32, u32)) -> Self {
        // Equal fractional borders commute with UV rotation. For arbitrary
        // aspect ratios avoid growing either dimension by more than 25%
        // solely to get that property. Unrotated UVs work in either case.
        let (mut g, mut r) = (width, height);
        while r != 0 {
            (g, r) = (r, g % r);
        }
        let pixels = if g >= 8 {
            [width / g, height / g]
        } else {
            [1; 2]
        };
        Self {
            pixels,
            size: [width, height],
        }
    }

    pub(super) fn transform(self, mapping: Option<Transform>) -> Option<Transform> {
        let mut t = mapping.unwrap_or(Transform {
            offset: [0.; 2],
            scale: [1.; 2],
            rotation: 0.,
            tex_coord: None,
        });
        let [x, y] = self.pixels;
        let [w, h] = self.size;
        // Unequal fractional borders following a rotation would add shear.
        if t.rotation != 0. && x * h != y * w {
            return None;
        }
        for i in 0..2 {
            let edge = self.pixels[i] as f64;
            let size = self.size[i] as f64;
            let total = size + 2. * edge;
            t.offset[i] = ((t.offset[i] as f64 * size + edge) / total) as f32;
            t.scale[i] = (t.scale[i] as f64 * size / total) as f32;
        }
        Some(t)
    }
}

pub(super) fn png_reader(bytes: &[u8]) -> Result<png::Reader<Cursor<&[u8]>>> {
    ensure!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "only PNG transfer is supported"
    );
    let mut decoder =
        png::Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: 16 << 20 });
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::EXPAND);
    let reader = decoder.read_info()?;
    let info = reader.info();
    let (width, height) = (info.width, info.height);
    ensure!(
        !info.interlaced && info.animation_control.is_none(),
        "interlaced or animated PNG"
    );
    ensure!(
        width <= 16384
            && height <= 16384
            && reader
                .output_buffer_size()
                .is_some_and(|size| size <= 512 << 20),
        "oversized PNG"
    );

    Ok(reader)
}

// The loader looks up existing pictures by ID or path. Keep generated names
// out of that lookup, and publish only the variants the materials use.
#[derive(Default)]
pub(super) struct Pictures {
    by_role: HashMap<(usize, Variant), usize>,
    clips: HashMap<(usize, Space, Alpha), Option<(usize, Border)>>,
    slots: Vec<Slot>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Variant {
    Original,
    Converted(Space),
    Associated(Space),
}

enum Slot {
    Original(usize),
    Encoded(Image),
}

impl Pictures {
    pub(super) fn original(&mut self, source: usize) -> usize {
        *self
            .by_role
            .entry((source, Variant::Original))
            .or_insert_with(|| {
                self.slots.push(Slot::Original(source));
                self.slots.len() - 1
            })
    }

    pub(super) fn generated(&mut self, name: String, data: Vec<u8>) -> usize {
        self.slots.push(Slot::Encoded(Image {
            name,
            mime: "image/png",
            data,
        }));
        self.slots.len() - 1
    }
    pub(super) fn finish(self, model: &mut Model) {
        let mut original: Vec<_> = model.images.drain(..).map(Some).collect();
        for slot in self.slots {
            model.images.push(match slot {
                Slot::Original(i) => original[i].take().expect("one slot per source"),
                Slot::Encoded(image) => image,
            });
        }
    }
}

impl<'a> super::Reader<'a> {
    pub(super) fn clipped_color(
        &mut self,
        image: &At<'a>,
        material: &str,
        mapping: Option<Transform>,
        alpha: Alpha,
    ) -> Option<(usize, Transform)> {
        let space = Space::source(image)?;
        let source = self.image(image, material)?;
        let key = (source, space, alpha);
        if let Some(&cached) = self.pictures.clips.get(&key) {
            let (index, border) = cached?;
            return Some((index, border.transform(mapping)?));
        }
        let original = &self.model.images[source];
        let reader = png_reader(&original.data).ok()?;
        let border = Border::new(reader.info().size());
        let transform = border.transform(mapping)?;
        let opaque = matches!(
            reader.output_color_type().0,
            ColorType::Rgb | ColorType::Grayscale
        );
        let transfer = (space != Space::Srgb).then_some(Space::Srgb);
        let encoded = encode(reader, transfer, border.pixels, alpha)
            .ok()
            .flatten();
        let result = encoded.map(|data| {
            let label = match alpha {
                Alpha::Linked => "cutout",
                Alpha::Unlinked if !opaque => "clip-associated",
                _ => "clip",
            };
            let name = format!("{}.{label}.png", original.name);
            (self.pictures.generated(name, data), border)
        });
        if opaque && alpha != Alpha::Linked {
            // No opacity to associate, so both uses need the same black border.
            self.pictures
                .clips
                .insert((source, space, Alpha::Independent), result);
            self.pictures
                .clips
                .insert((source, space, Alpha::Unlinked), result);
        } else {
            self.pictures.clips.insert(key, result);
        }
        Some((result?.0, transform))
    }

    pub(super) fn image_for(
        &mut self,
        image: &At<'a>,
        material: &str,
        target: Space,
        alpha: Alpha,
    ) -> Option<usize> {
        let source = self.image(image, material)?;
        let Some(space) = Space::source(image) else {
            self.lost
                .add("unsupported picture color space left unchanged", material);
            return Some(self.pictures.original(source));
        };
        let original = &self.model.images[source];
        let associate = alpha == Alpha::Unlinked && original.mime == "image/png";
        if target == space && !associate {
            return Some(self.pictures.original(source));
        }
        let key = (
            source,
            if associate {
                Variant::Associated(space)
            } else {
                Variant::Converted(target)
            },
        );
        if let Some(&index) = self.pictures.by_role.get(&key) {
            return Some(index);
        }
        let encoded = if associate {
            png_reader(&original.data).and_then(|reader| {
                encode(reader, (space != target).then_some(target), [0; 2], alpha)
            })
        } else {
            target.convert(&original.data)
        };
        let index = match encoded {
            Ok(Some(data)) => {
                let label = if associate {
                    "associated"
                } else if target == Space::Srgb {
                    "srgb"
                } else {
                    "linear"
                };
                let name = format!("{}.{label}.png", original.name);
                self.pictures.generated(name, data)
            }
            Ok(None) => self.pictures.original(source),
            Err(e) => {
                let reason = if associate {
                    "color and alpha"
                } else {
                    "color space"
                };
                self.lost.add(
                    format!(
                        "picture '{}' kept its original {reason} ({e})",
                        original.name
                    ),
                    material,
                );
                self.pictures.original(source)
            }
        };
        self.pictures.by_role.insert(key, index);
        Some(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, kind: ColorType, depth: BitDepth, pixels: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, width, 1);
        encoder.set_color(kind);
        encoder.set_depth(depth);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(pixels)
            .unwrap();
        bytes
    }

    #[test]
    fn pixel_association_matches_independent_samples_on_repeated_and_varied_rows() {
        for depth in [BitDepth::Eight, BitDepth::Sixteen] {
            for channels in [1, 3] {
                let stride = (channels + 1) * if depth == BitDepth::Eight { 1 } else { 2 };
                let pattern: Vec<u8> = (0..13 * stride).map(|i| (i * 107 + 3) as u8).collect();
                for width in [13, 26, 52, 104] {
                    for srgb in [false, true] {
                        for mutation in [None, Some(stride * width - 1), Some(stride * width / 2)] {
                            let mut row = pattern.repeat(width / 13);
                            if let Some(j) = mutation {
                                row[j] ^= 99;
                            }
                            let mut expected = row.clone();
                            let mut changed = false;
                            for p in expected.chunks_exact_mut(stride) {
                                changed |= associate_row(p, channels, depth, srgb);
                            }
                            assert_eq!(associate_row(&mut row, channels, depth, srgb), changed);
                            assert_eq!(row, expected);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn unlinked_sixteen_bit_opacity_is_associated_in_linear_light() {
        let samples = [32768u16, 16384];
        let bytes = image(
            1,
            ColorType::GrayscaleAlpha,
            BitDepth::Sixteen,
            &samples
                .into_iter()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>(),
        );
        for (target, gray) in [(None, 16809u16), (Some(Space::Srgb), 25465)] {
            let data = encode(png_reader(&bytes).unwrap(), target, [0; 2], Alpha::Unlinked)
                .unwrap()
                .unwrap();
            let mut reader = png_reader(&data).unwrap();
            let mut pixels = [0; 4];
            assert_eq!(
                reader.next_frame(&mut pixels).unwrap().bit_depth,
                BitDepth::Sixteen
            );
            assert_eq!(
                pixels,
                [gray, 16384]
                    .into_iter()
                    .flat_map(u16::to_be_bytes)
                    .collect::<Vec<_>>()
                    .as_slice()
            );
        }
    }

    #[test]
    fn linked_clip_extends_color_into_transparent_edges_and_corners() {
        let bytes = image(
            2,
            ColorType::Rgb,
            BitDepth::Eight,
            &[222, 10, 31, 50, 91, 143],
        );
        let data = encode(png_reader(&bytes).unwrap(), None, [1, 1], Alpha::Linked)
            .unwrap()
            .unwrap();
        let mut reader = png_reader(&data).unwrap();
        let mut out = [0; 48];
        let info = reader.next_frame(&mut out).unwrap();
        assert_eq!((info.width, info.height), (4, 3));
        for (i, pixel) in out.chunks_exact(4).enumerate() {
            assert_eq!(
                &pixel[..3],
                if i % 4 < 2 {
                    &[222, 10, 31]
                } else {
                    &[50, 91, 143]
                }
            );
            assert_eq!(pixel[3], if i == 5 || i == 6 { 255 } else { 0 });
        }
    }

    #[test]
    fn fully_opaque_png_needs_no_associated_copy() {
        for kind in [ColorType::Rgb, ColorType::Rgba] {
            let bytes = image(
                1,
                kind,
                BitDepth::Eight,
                &[41, 132, 196, 255][..kind.samples()],
            );
            assert!(
                encode(png_reader(&bytes).unwrap(), None, [0; 2], Alpha::Unlinked)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn clipped_grayscale_keeps_depth_and_linear_alpha() {
        let samples = [32768u16, 12345];
        for (kind, count, alpha) in [
            (ColorType::Grayscale, 1, 65535u16),
            (ColorType::GrayscaleAlpha, 2, 12345),
        ] {
            let bytes = image(
                1,
                kind,
                BitDepth::Sixteen,
                &samples[..count]
                    .iter()
                    .flat_map(|v| v.to_be_bytes())
                    .collect::<Vec<_>>(),
            );
            let encoded = encode(
                png_reader(&bytes).unwrap(),
                Some(Space::Srgb),
                [1, 1],
                Alpha::Independent,
            )
            .unwrap()
            .unwrap();
            let mut reader = png_reader(&encoded).unwrap();
            let mut pixels = [0; 36];
            let info = reader.next_frame(&mut pixels).unwrap();
            assert_eq!(info.bit_depth, BitDepth::Sixteen);
            assert_eq!(info.color_type, ColorType::GrayscaleAlpha);
            let mut expected = [0; 36];
            expected[16..18].copy_from_slice(&48192u16.to_be_bytes());
            expected[18..20].copy_from_slice(&alpha.to_be_bytes());
            assert_eq!(pixels, expected);
        }
    }

    #[test]
    fn border_preserves_rotated_rectangular_texel_centers_without_shear() {
        let mapping = Transform {
            offset: [0.25, -1.],
            scale: [-2., 0.5],
            rotation: 0.33,
            tex_coord: Some(1),
        };
        let border = Border::new((1024, 512));
        assert_eq!(border.pixels, [2, 1]);
        let t = border.transform(Some(mapping)).unwrap();
        assert_eq!(t.rotation, mapping.rotation);
        assert_eq!(t.tex_coord, mapping.tex_coord);
        for (axis, (extent, edge)) in [(1024., 2.), (512., 1.)].into_iter().enumerate() {
            let padded = extent + 2. * edge;
            assert!(
                (t.offset[axis] * padded - mapping.offset[axis] * extent - edge).abs() < 0.0002
            );
            assert!((t.scale[axis] * padded - mapping.scale[axis] * extent).abs() < 0.0002);
        }
        let odd = Border::new((1023, 512));
        assert!(odd.transform(Some(mapping)).is_none());
        assert!(odd.transform(None).is_some());
    }

    #[test]
    fn border_respects_png_dimension_limit() {
        let wide = image(16384, ColorType::Grayscale, BitDepth::Eight, &[1; 16384]);
        assert!(encode(png_reader(&wide).unwrap(), None, [1, 1], Alpha::Independent).is_err());
    }

    #[test]
    fn grayscale_keeps_sixteen_bit_samples_and_unmodified_alpha() {
        let samples = [1u16, 12345, 32768, 50000];
        let bytes = image(
            2,
            ColorType::GrayscaleAlpha,
            BitDepth::Sixteen,
            &samples
                .into_iter()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>(),
        );
        for (space, expected) in [
            (Space::Srgb, [13u16, 12345, 48192, 50000]),
            (Space::Linear, [0, 12345, 14028, 50000]),
        ] {
            let data = space.convert(&bytes).unwrap().unwrap();
            let mut reader = png::Decoder::new(Cursor::new(data)).read_info().unwrap();
            let mut pixels = [0; 8];
            let info = reader.next_frame(&mut pixels).unwrap();
            assert_eq!(info.bit_depth, BitDepth::Sixteen);
            assert_eq!(info.color_type, ColorType::GrayscaleAlpha);
            assert_eq!(
                pixels.as_slice(),
                expected
                    .into_iter()
                    .flat_map(u16::to_be_bytes)
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn unchanged_endpoints_reuse_the_original_and_invalid_sources_fail() {
        let bytes = image(1, ColorType::Rgb, BitDepth::Eight, &[0, 255, 0]);
        for space in [Space::Srgb, Space::Linear] {
            assert_eq!(space.convert(&bytes).unwrap(), None);
            assert!(space.convert(&bytes[..bytes.len() / 2]).is_err());
            assert!(space.convert(b"\xff\xd8\xff").is_err());
        }
        let wide = image(
            16385,
            ColorType::Grayscale,
            BitDepth::Eight,
            &vec![12; 16385],
        );
        assert!(Space::Srgb
            .convert(&wide)
            .unwrap_err()
            .to_string()
            .contains("oversized"));
    }
}
