//! A glTF metallic-roughness texture has two scalar inputs with one UV lookup.
//! Keep the original picture for G/B. Otherwise pack compatible PNG channels.
use anyhow::{ensure, Context, Result};
use png::{BitDepth, ColorType};
use std::collections::HashMap;
use std::io::{Cursor, Write};

use super::{
    channel,
    color::{png_reader, Border},
    file::At,
    image_source, picture_sampler, sampler, scaled_input, texture_mapping, Inputs, Picture, Reader,
    Space, Transform,
};
use crate::Image;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Component {
    Red,
    Green,
    Blue,
    Luminance,
    Alpha,
}

/// Samples for a Blender scalar socket. A color link uses scene-linear
/// luminance, whereas an explicit channel bypasses the RGB-to-value step.
pub(super) struct Values {
    component: Component,
    samples: usize,
    stride: usize,
    table: Vec<f32>,
}

impl Values {
    pub(super) fn new(
        kind: ColorType,
        depth: BitDepth,
        space: Space,
        component: Component,
    ) -> Result<Self> {
        ensure!(
            component != Component::Alpha
                || matches!(kind, ColorType::Rgba | ColorType::GrayscaleAlpha),
            "missing alpha"
        );
        let (stride, max) = match depth {
            BitDepth::Eight => (1, 255),
            BitDepth::Sixteen => (2, 65535),
            _ => anyhow::bail!("unsupported channel depth"),
        };
        let table = (0..=max)
            .map(|i| {
                let v = i as f64 / max as f64;
                if space == Space::Srgb && component != Component::Alpha {
                    Space::Linear.sample(v) as f32
                } else {
                    v as f32
                }
            })
            .collect();
        Ok(Self {
            component,
            samples: kind.samples(),
            stride,
            table,
        })
    }

    pub(super) fn row<'a>(&'a self, bytes: &'a [u8]) -> impl Iterator<Item = f32> + 'a {
        bytes.chunks_exact(self.samples * self.stride).map(|b| {
            let sample = |i: usize| {
                if self.stride == 1 {
                    self.table[b[i] as usize]
                } else {
                    self.table[u16::from_be_bytes([b[2 * i], b[2 * i + 1]]) as usize]
                }
            };
            match self.component {
                Component::Alpha => sample(self.samples - 1),
                _ if self.samples <= 2 => sample(0),
                Component::Red => sample(0),
                Component::Green => sample(1),
                Component::Blue => sample(2),
                Component::Luminance => {
                    0.212674 * sample(0) + 0.715151 * sample(1) + 0.072175 * sample(2)
                }
            }
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Lookup<'a> {
    pub(super) texture: At<'a>,
    pub(super) component: Component,
    pub(super) factor: f32,
}

pub(super) fn lookup<'a>(links: &Inputs<'a>, input: u64) -> Option<Lookup<'a>> {
    let (input, factor) = scaled_input(links, input)?;
    let (texture, component) = if let Some(t) = image_source(links, input, "Color") {
        (t, Component::Luminance)
    } else if let Some(t) = image_source(links, input, "Alpha") {
        if !matches!(t.ptr("id")?.i("alpha_mode"), 0 | 2) {
            return None;
        }
        (t, Component::Alpha)
    } else {
        [
            ("Red", "R", Component::Red),
            ("Green", "G", Component::Green),
            ("Blue", "B", Component::Blue),
        ]
        .into_iter()
        .find_map(|(name, old, c)| channel(links, input, name, old).map(|t| (t, c)))?
    };
    Some(Lookup {
        texture,
        component,
        factor,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Input {
    image: usize,
    space: Space,
    component: Component,
}

pub(super) type Cache = HashMap<([Option<Input>; 2], bool), Result<usize, String>>;

fn sources(inputs: [Option<Input>; 2]) -> impl Iterator<Item = usize> {
    let [a, b] = inputs.map(|i| i.map(|input| input.image));
    a.into_iter().chain(b.filter(|_| a != b))
}

// Clip needs a border even when G/B are already in glTF order. Keep
// unsupported inputs on the existing sampler fallback path.
fn clip_window(
    images: &[Image],
    inputs: [Option<Input>; 2],
    transform: Option<Transform>,
) -> Option<([u32; 2], Transform)> {
    let mut size = None;
    let mut stride = 3;
    for image in sources(inputs) {
        let reader = png_reader(&images[image].data).ok()?;
        let dims = reader.info().size();
        if size.is_some_and(|s| s != dims) {
            return None;
        }
        size = Some(dims);
        if reader.output_color_type().1 == BitDepth::Sixteen {
            stride = 6;
        }
    }
    let (w, h) = size?;
    let border = Border::new((w, h));
    let [x, y] = border.pixels;
    let (w, h) = (w + 2 * x, h + 2 * y);
    if w > 16384 || h > 16384 || w as usize * h as usize * stride > 512 << 20 {
        return None;
    }
    Some((border.pixels, border.transform(transform)?))
}

impl<'a> Reader<'a> {
    pub(super) fn metal_rough(
        &mut self,
        links: &Inputs<'a>,
        maps: [Option<u64>; 2],
        fixed: [f32; 2],
        material: &str,
    ) -> Option<(Picture, [Option<f32>; 2])> {
        let mut slots = [None; 2];
        for (id, slot) in maps.into_iter().zip(&mut slots) {
            if let Some(id) = id {
                *slot = Some(lookup(links, id).filter(|s| (0.0..=1.0).contains(&s.factor))?);
            }
        }
        let first = slots[0].or(slots[1])?.texture;
        let factors = slots.map(|s| s.map(|l| l.factor));
        let (tex_coord, transform) = texture_mapping(links, &first).ok()?;
        let sampling = |t: At| {
            t.ptr("storage")
                .map(|s| (s.i("interpolation"), s.i("extension")))
                .unwrap_or_default()
        };
        if let [Some(a), Some(b)] = slots {
            if texture_mapping(links, &b.texture).ok()? != (tex_coord, transform)
                || sampling(a.texture) != sampling(b.texture)
            {
                self.lost.add(
                    "Roughness and Metallic pictures need matching UVs and samplers",
                    material,
                );
                return None;
            }
        }

        // A zero factor disables its channel entirely. A positive fixed value
        // requires a white channel, even if only the other socket is linked.
        let mut native = fixed.map(|factor| factor == 0.0);
        let mut inputs = [None; 2];
        for (i, slot) in slots.into_iter().enumerate() {
            if let Some(slot) = slot {
                let image = slot.texture.ptr("id")?;
                let alpha = slot.component == Component::Alpha;
                let space = if alpha {
                    Space::Linear
                } else {
                    Space::source(&image)?
                };
                let image = self.image(&image, material)?;
                // A grayscale map has the same value on all three color outputs.
                let data = &self.model.images[image];
                let gray = !alpha
                    && data.mime == "image/png"
                    && png::Decoder::new(Cursor::new(&data.data))
                        .read_header_info()
                        .is_ok_and(|h| {
                            matches!(
                                h.color_type,
                                ColorType::Grayscale | ColorType::GrayscaleAlpha
                            )
                        });
                native[i] = gray
                    || matches!(
                        (i, slot.component),
                        (0, Component::Green) | (1, Component::Blue)
                    );
                let component = if gray {
                    Component::Luminance
                } else {
                    slot.component
                };
                inputs[i] = Some(Input {
                    image,
                    space,
                    component,
                });
            }
        }
        let same = match inputs {
            [Some(a), Some(b)] => a.image == b.image && a.space == b.space,
            _ => true,
        };
        let clip = match sampling(first) {
            (0 | 1, 2) => clip_window(&self.model.images, inputs, transform),
            _ => None,
        };
        if same && native == [true, true] && clip.is_none() {
            return Some((
                self.texture(links, &first, material, Space::Linear)?,
                factors,
            ));
        }
        let cached = self
            .packed_maps
            .entry((inputs, clip.is_some()))
            .or_insert_with(|| {
                let border = clip.map_or([0; 2], |c| c.0);
                let data =
                    pack_border(&self.model.images, inputs, border).map_err(|e| e.to_string())?;
                let name = format!("{material}.metal-rough.png");
                Ok(self.pictures.generated(name, data))
            });
        let index = match cached {
            Ok(id) => *id,
            Err(e) => {
                self.lost
                    .add(format!("could not pack scalar pictures ({e})"), material);
                return None;
            }
        };
        let (transform, sampler) = if let Some((_, adjusted)) = clip {
            (
                Some(adjusted),
                picture_sampler(33071, sampling(first).0, &mut self.lost, material),
            )
        } else {
            (transform, sampler(&first, &mut self.lost, material))
        };
        Some((
            Picture {
                tex_coord,
                transform,
                sampler,
                index,
            },
            factors,
        ))
    }
}

/// Walk each distinct source once. Missing channels remain white so that
/// glTF multiplies the unconnected socket's constant by exactly one.
fn pack_border(images: &[Image], inputs: [Option<Input>; 2], border: [u32; 2]) -> Result<Vec<u8>> {
    let mut streams = Vec::new();
    let mut size = None;
    let mut depth = BitDepth::Eight;
    for image in sources(inputs) {
        let reader = png_reader(&images[image].data)?;
        let dims = reader.info().size();
        ensure!(
            size.is_none_or(|s| s == dims),
            "Roughness and Metallic pictures have different dimensions"
        );
        size = Some(dims);
        let (kind, bits) = reader.output_color_type();
        if bits == BitDepth::Sixteen {
            depth = bits;
        }
        let mut channels = [None, None];
        for (other, channel) in inputs.iter().zip(&mut channels) {
            if let Some(other) = other.filter(|v| v.image == image) {
                // Blender supplies 1 inside an RGB image's coverage,
                // even when the file has no physical alpha channel.
                if border[0] > 0
                    && other.component == Component::Alpha
                    && matches!(kind, ColorType::Rgb | ColorType::Grayscale)
                {
                    continue;
                }
                *channel = Some(Values::new(kind, bits, other.space, other.component)?);
            }
        }
        streams.push((reader, channels));
    }

    let (width, height) = size.context("no scalar picture")?;
    let stride = if depth == BitDepth::Eight { 1 } else { 2 };
    let [x, y] = border;
    let inset = x as usize * 3 * stride;
    let line_size = (width + 2 * x) as usize * 3 * stride;
    ensure!(
        line_size * (height + 2 * y) as usize <= 512 << 20,
        "packed picture too large"
    );
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width + 2 * x, height + 2 * y);
    encoder.set_color(ColorType::Rgb);
    encoder.set_depth(depth);
    encoder.set_deflate_compression(png::DeflateCompression::Level(3));
    encoder.set_filter(png::Filter::Sub);
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer_with_size(64 << 10)?;
    let mut row = vec![255; line_size];
    let edge = scalar_border(&mut row, inputs, stride, inset);
    for _ in 0..y {
        stream.write_all(&edge)?;
    }
    for _ in 0..height {
        for (reader, channels) in &mut streams {
            let source = reader.next_row()?.context("missing scalar row")?;
            for (i, values) in channels.iter().enumerate() {
                let Some(values) = values else { continue };
                let dest = (i + 1) * stride;
                for (p, v) in row[inset..line_size - inset]
                    .chunks_exact_mut(3 * stride)
                    .zip(values.row(source.data()))
                {
                    if stride == 1 {
                        p[dest] = (v * 255. + 0.5) as u8;
                    } else {
                        p[dest..dest + 2]
                            .copy_from_slice(&((v * 65535. + 0.5) as u16).to_be_bytes());
                    }
                }
            }
        }
        stream.write_all(&row)?;
    }
    for _ in 0..y {
        stream.write_all(&edge)?;
    }
    for (mut reader, _) in streams {
        reader.finish()?;
    }
    stream.finish()?;
    writer.finish()?;
    Ok(out)
}

// A missing socket stays white at the edges too. Only mapped channels
// fall to zero outside their image.
fn scalar_border(
    row: &mut [u8],
    inputs: [Option<Input>; 2],
    stride: usize,
    inset: usize,
) -> Vec<u8> {
    if inset == 0 {
        return Vec::new();
    }
    let mut edge = vec![255; row.len()];
    for pixel in edge.chunks_exact_mut(3 * stride) {
        for (i, channel) in inputs.iter().enumerate() {
            if channel.is_some() {
                pixel[(i + 1) * stride..(i + 2) * stride].fill(0);
            }
        }
    }
    let end = row.len() - inset;
    row[..inset].copy_from_slice(&edge[..inset]);
    row[end..].copy_from_slice(&edge[end..]);
    edge
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(images: &[Image], inputs: [Option<Input>; 2]) -> Result<Vec<u8>> {
        pack_border(images, inputs, [0; 2])
    }

    fn image(kind: ColorType, bits: BitDepth, pixels: &[u8]) -> Image {
        let mut data = Vec::new();
        let mut writer = png::Encoder::new(&mut data, 2, 2);
        writer.set_color(kind);
        writer.set_depth(bits);
        writer
            .write_header()
            .unwrap()
            .write_image_data(pixels)
            .unwrap();
        Image {
            name: "Map".into(),
            mime: "image/png",
            data,
        }
    }

    #[test]
    fn clip_preserves_16_bit_metallic_and_constant_roughness() {
        let values = [1u16, 12345, 32768, 65000];
        let map = image(
            ColorType::Grayscale,
            BitDepth::Sixteen,
            &values
                .into_iter()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>(),
        );
        let metallic = Input {
            image: 0,
            space: Space::Linear,
            component: Component::Luminance,
        };
        let packed = pack_border(&[map], [None, Some(metallic)], [1, 1]).unwrap();
        let mut reader = png_reader(&packed).unwrap();
        let mut bytes = [0; 4 * 4 * 6];
        let info = reader.next_frame(&mut bytes).unwrap();
        assert_eq!(
            (info.width, info.height, info.color_type, info.bit_depth),
            (4, 4, ColorType::Rgb, BitDepth::Sixteen)
        );
        for (i, pixel) in bytes.chunks_exact(6).enumerate() {
            let (x, y) = (i % 4, i / 4);
            let metal = if (1..=2).contains(&x) && (1..=2).contains(&y) {
                values[(y - 1) * 2 + x - 1]
            } else {
                0
            };
            assert_eq!(&pixel[..4], &[255; 4]);
            assert_eq!(&pixel[4..], &metal.to_be_bytes());
        }
    }

    #[test]
    fn mixed_depth_images_keep_full_precision_and_linear_alpha() {
        let heights = [1u16, 12345, 32768, 65000];
        let a = image(
            ColorType::Rgba,
            BitDepth::Eight,
            &[
                240, 0, 12, 64, 0, 200, 0, 128, 255, 255, 0, 98, 16, 23, 216, 210,
            ],
        );
        let b = image(
            ColorType::Grayscale,
            BitDepth::Sixteen,
            &heights
                .into_iter()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>(),
        );
        let packed = pack(
            &[a, b],
            [
                Some(Input {
                    image: 0,
                    space: Space::Srgb,
                    component: Component::Alpha,
                }),
                Some(Input {
                    image: 1,
                    space: Space::Linear,
                    component: Component::Luminance,
                }),
            ],
        )
        .unwrap();
        let mut reader = png_reader(&packed).unwrap();
        let mut bytes = [0; 24];
        let info = reader.next_frame(&mut bytes).unwrap();
        assert_eq!(
            (info.width, info.height, info.color_type, info.bit_depth),
            (2, 2, ColorType::Rgb, BitDepth::Sixteen)
        );
        let expected: Vec<_> = [64u16, 128, 98, 210]
            .into_iter()
            .zip(heights)
            .flat_map(|(a, h)| [65535, a * 257, h])
            .flat_map(u16::to_be_bytes)
            .collect();
        assert_eq!(bytes.as_slice(), expected);
    }

    #[test]
    fn color_links_use_scene_linear_luminance_and_explicit_channels_do_not() {
        let pixels = [255, 0, 0, 0, 255, 0, 0, 0, 255, 128, 128, 128];
        let srgb = |component| {
            Values::new(ColorType::Rgb, BitDepth::Eight, Space::Srgb, component)
                .unwrap()
                .row(&pixels)
                .map(|v| (v * 255.).round() as u8)
                .collect::<Vec<_>>()
        };
        assert_eq!(srgb(Component::Luminance), [54, 182, 18, 55]);
        assert_eq!(srgb(Component::Red), [255, 0, 0, 55]);
        assert!(Values::new(
            ColorType::Rgb,
            BitDepth::Eight,
            Space::Linear,
            Component::Alpha
        )
        .is_err());
    }
}
