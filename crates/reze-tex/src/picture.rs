//! PNG and JPEG files as 8-bit RGBA.

use reze_types::{RezeError, RezeResult};

pub struct Picture {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<[u8; 4]>,
}

// Match the decoder's raw byte count (rounded to a pixel), with the same
// lazy zero fill as vec![0; size] but a recoverable allocation failure.
fn png_frame(size: usize) -> Option<Vec<[u8; 4]>> {
    let n = size.div_ceil(4);
    if n == 0 { return None; }
    let layout = std::alloc::Layout::array::<[u8; 4]>(n).ok()?;
    // SAFETY: nonzero layout, global allocator, all-zero pixels are valid.
    // Vec takes sole ownership with precisely this layout and capacity.
    unsafe {
        let p = std::alloc::alloc_zeroed(layout).cast::<[u8; 4]>();
        if p.is_null() { return None; }
        Some(Vec::from_raw_parts(p, n, n))
    }
}

impl Picture {
    /// One picture per authored UV square. Sample texel centers and clamp
    /// the footprint so resizing doesn't mix the opposite edges of a label.
    #[inline]
    pub(crate) fn sample_uv(&self, x: usize, y: usize, side: usize) -> [f32; 4] {
        let coord = |i: usize, len: usize| {
            let edge = 0.5 / len as f32;
            ((i as f32 + 0.5) / side as f32).clamp(edge, 1.0 - edge)
        };
        self.sample(coord(x, self.w), coord(y, self.h))
    }

    pub fn load(path: &str) -> RezeResult<Picture> {
        reze_files::used(path);
        let data = std::fs::read(path).map_err(|e| RezeError::texture(format!("picture '{path}': {e} (use a PNG or JPEG file)")))?;
        Picture::decode(&data, path)
    }

    /// A PNG or JPEG held in memory; `path` only names it in errors.
    pub fn decode(data: &[u8], path: &str) -> RezeResult<Picture> {
        let bad = |why: String| {
            RezeError::texture(format!("picture '{path}': {why} (use a PNG or JPEG file)"))
        };
        let (w, h, rgba) = if data.starts_with(&[0xff, 0xd8]) {
            let options = zune_jpeg::zune_core::options::DecoderOptions::default()
                .jpeg_set_out_colorspace(zune_jpeg::zune_core::colorspace::ColorSpace::RGBA);
            let mut d = zune_jpeg::JpegDecoder::new_with_options(
                zune_jpeg::zune_core::bytestream::ZCursor::new(data),
                options,
            );
            if jpeg_frame(data).is_some_and(|(_, h, _)| h != 0) {
                // Decode directly into the final array. This saves 64 MiB per
                // 4096-square scan. Size it from the validated decoder header.
                d.decode_headers().map_err(|e| bad(format!("{e:?}")))?;
                let (w, h) = d.dimensions().ok_or_else(|| bad("no size".into()))?;
                // The header reader also accepts 12-bit metadata, but
                // decode_into rejects it. Do that before reserving pixels.
                if d.info().is_none_or(|info| info.pixel_density != 8) {
                    return Err(bad("unsupported JPEG sample precision".into()));
                }
                let mut rgba = Vec::<[u8; 4]>::new();
                let count = w.checked_mul(h).ok_or_else(|| bad("too large".into()))?;
                rgba.try_reserve_exact(count).map_err(|e| bad(e.to_string()))?;
                rgba.resize(count, [0; 4]);
                d.decode_into(rgba.as_flattened_mut()).map_err(|e| bad(format!("{e:?}")))?;
                (w, h, rgba)
            } else {
                // Preserve other encodings and deferred-height JPEGs. With DNL
                // the decoder temporarily reserves its maximum height.
                let out = d.decode().map_err(|e| bad(format!("{e:?}")))?;
                let (w, h) = d.dimensions().ok_or_else(|| bad("no size".into()))?;
                (w, h, out.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).collect::<Vec<_>>())
            }
        } else {
            let mut d = png::Decoder::new(std::io::Cursor::new(data));
            d.set_transformations(png::Transformations::normalize_to_color8());
            let mut r = d.read_info().map_err(|e| bad(e.to_string()))?;
            let size = r.output_buffer_size().ok_or_else(|| bad("too large".into()))?;
            let channels = r.output_color_type().0.samples();
            let append = |out: &mut Vec<[u8; 4]>, bytes: &[u8]| match channels {
                1 => out.extend(bytes.iter().map(|&g| [g, g, g, 255])),
                2 => out.extend(bytes.as_chunks::<2>().0.iter().map(|&[g, a]| [g, g, g, a])),
                _ => out.extend(bytes.as_chunks::<3>().0.iter().map(|&[r, g, b]| [r, g, b, 255])),
            };
            let mut rgba = Vec::<[u8; 4]>::new();
            if channels == 4 || r.info().interlaced || r.info().frame_control.is_some() {
                // RGBA is already in the final layout. Let the decoder assemble
                // Adam7 passes and determine the first animation frame's size.
                let mut raw = png_frame(size).ok_or_else(|| bad("too large".into()))?;
                let info = r.next_frame(&mut raw.as_flattened_mut()[..size]).map_err(|e| bad(e.to_string()))?;
                let pixels = info.buffer_size() / channels;
                if channels == 4 {
                    raw.truncate(pixels);
                    rgba = raw;
                } else {
                    rgba.try_reserve_exact(pixels).map_err(|e| bad(e.to_string()))?;
                    append(&mut rgba, &raw.as_flattened()[..info.buffer_size()]);
                }
                (info.width as usize, info.height as usize, rgba)
            } else {
                // Expand rows straight into the result. Drain through None to
                // validate the end of the image data, including the last CRC.
                let line = r.output_line_size(r.info().width).ok_or_else(|| bad("too large".into()))?;
                let mut scratch = png_frame(line).ok_or_else(|| bad("too large".into()))?;
                let limit = (size / 4).saturating_sub(scratch.len());
                let row = &mut scratch.as_flattened_mut()[..line];
                let width = line / channels;
                let pixels = size / channels;
                let chunk = png::Limits::default().bytes / 4;
                while r.read_row(row).map_err(|e| bad(e.to_string()))?.is_some() {
                    let len = rgba.len();
                    if rgba.capacity() - len < width {
                        // Don't reserve huge images on the strength of a header.
                        // Keep interim pixels plus one row within the old raw
                        // buffer budget, then reserve the rest in one step.
                        let target = if pixels > chunk && len + width <= limit {
                            (2 * len).max(chunk).max(width).min(limit)
                        } else {
                            pixels
                        };
                        rgba.try_reserve_exact(target - len).map_err(|e| bad(e.to_string()))?;
                    }
                    append(&mut rgba, row);
                }
                (r.info().width as usize, r.info().height as usize, rgba)
            }
        };
        if w == 0 || h == 0 || rgba.len() < w * h {
            return Err(bad("empty picture".into()));
        }
        Ok(Picture { w, h, rgba })
    }

    /// Bilinear sample, 0..1 in both directions, wrapping.
    pub fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        let x = u.rem_euclid(1.0) * self.w as f32 - 0.5;
        let y = v.rem_euclid(1.0) * self.h as f32 - 0.5;
        let (x0, y0) = (x.floor(), y.floor());
        let (tx, ty) = (x - x0, y - y0);
        let at = |dx: i64, dy: i64| {
            let i = (x0 as i64 + dx).rem_euclid(self.w as i64) as usize;
            let j = (y0 as i64 + dy).rem_euclid(self.h as i64) as usize;
            self.rgba[j * self.w + i]
        };
        let p = [at(0, 0), at(1, 0), at(0, 1), at(1, 1)];
        [0, 1, 2, 3].map(|k| {
            let top = p[0][k] as f32 * (1.0 - tx) + p[1][k] as f32 * tx;
            let bot = p[2][k] as f32 * (1.0 - tx) + p[3][k] as f32 * tx;
            (top * (1.0 - ty) + bot * ty) / 255.0
        })
    }
}

pub fn is_jpeg(data: &[u8]) -> bool {
    data.starts_with(&[0xff, 0xd8])
}

/// Width, height and channel count from a JPEG's frame header.
pub fn jpeg_frame(data: &[u8]) -> Option<(u32, u32, u8)> {
    if !is_jpeg(data) {
        return None;
    }
    let mut at = 2;
    while at + 4 <= data.len() && data[at] == 0xff {
        let marker = data[at + 1];
        if marker == 0xff {
            at += 1;
            continue;
        }
        let len = u16::from_be_bytes([data[at + 2], data[at + 3]]) as usize;
        if matches!(marker, 0xc0..=0xc2) {
            let f = data.get(at + 4..at + 10)?;
            let n = |i: usize| u32::from(u16::from_be_bytes([f[i], f[i + 1]]));
            return Some((n(3), n(1), f[5]));
        }
        at += 2 + len;
    }
    None
}

/// An RGB picture as a JPEG: quality 92, color kept at full resolution.
pub fn encode_jpeg(w: u32, h: u32, rgb: &[u8]) -> RezeResult<Vec<u8>> {
    let bad = |e: String| RezeError::texture(format!("jpeg write failed: {e}"));
    let side = |v: u32| u16::try_from(v).map_err(|_| bad("picture too large".into()));
    let mut out = Vec::new();
    let mut e = jpeg_encoder::Encoder::new(&mut out, 92);
    e.set_sampling_factor(jpeg_encoder::SamplingFactor::F_1_1);
    e.encode(rgb, side(w)?, side(h)?, jpeg_encoder::ColorType::Rgb).map_err(|e| bad(e.to_string()))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_keeps_odd_rows_alpha_and_high_bytes() {
        use png::ColorType::*;
        for color in [Grayscale, GrayscaleAlpha, Rgb, Rgba] {
            for depth in [png::BitDepth::Eight, png::BitDepth::Sixteen] {
                let mut bytes = Vec::new();
                let mut encoder = png::Encoder::new(&mut bytes, 5, 3);
                encoder.set_color(color);
                encoder.set_depth(depth);
                let mut raw = Vec::new();
                let mut expected = Vec::new();
                for x in 0u8..15 {
                    let [r, g, b, a] = [x * 13, 255 - x, 2 * x, x * 17];
                    let pixel = match color {
                        Grayscale => [r, r, r, 255],
                        GrayscaleAlpha => [r, r, r, a],
                        Rgb => [r, g, b, 255],
                        _ => [r, g, b, a],
                    };
                    expected.push(pixel);
                    for &v in &[r, if color == GrayscaleAlpha { a } else { g }, b, a][..color.samples()] {
                        raw.push(v);
                        if depth == png::BitDepth::Sixteen { raw.push(!v); }
                    }
                }
                encoder.write_header().unwrap().write_image_data(&raw).unwrap();
                let pic = Picture::decode(&bytes, "rows").unwrap();
                assert_eq!((pic.w, pic.h), (5, 3));
                assert_eq!(pic.rgba, expected, "{color:?} {depth:?}");

                // The last row may already be available before the IDAT CRC is checked.
                let idat = bytes.windows(4).position(|w| w == b"IDAT").unwrap();
                let len = u32::from_be_bytes(bytes[idat - 4..idat].try_into().unwrap()) as usize;
                let crc = idat + 4 + len;
                assert!(Picture::decode(&bytes[..crc - 1], "truncated").is_err());
                bytes[crc] ^= 1;
                assert!(Picture::decode(&bytes, "corrupt").is_err());
            }
        }
    }

    #[test]
    fn png_expands_packed_gray_without_reading_row_padding() {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 5, 2);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Two);
        encoder.write_header().unwrap().write_image_data(&[0x1b, 0x3f, 0xe4, 0xc0]).unwrap();
        let expected = [0, 85, 170, 255, 0, 255, 170, 85, 0, 255];
        assert_eq!(Picture::decode(&bytes, "gray2").unwrap().rgba, expected.map(|g| [g, g, g, 255]));
    }

    #[test]
    fn png_expands_packed_palette_and_transparency() {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 3, 2);
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_depth(png::BitDepth::One);
        encoder.set_palette(vec![3, 7, 13, 19, 27, 31]);
        encoder.set_trns(vec![45]);
        encoder.write_header().unwrap().write_image_data(&[0b01000000, 0b10100000]).unwrap();
        let (a, b) = ([3, 7, 13, 45], [19, 27, 31, 255]);
        assert_eq!(Picture::decode(&bytes, "palette").unwrap().rgba, [a, b, a, b, a, b]);
    }

    #[test]
    fn png_keeps_adam7_row_order_and_only_the_first_animation_frame() {
        let mut bytes = Vec::new();
        let mut info = png::Info::with_size(1, 3);
        info.interlaced = true;
        info.color_type = png::ColorType::Grayscale;
        info.bit_depth = png::BitDepth::Eight;
        let mut encoder = png::Encoder::with_info(&mut bytes, info).unwrap();
        // At width one the nonempty Adam7 passes visit rows 0, 2, 1.
        encoder.set_filter(png::Filter::NoFilter);
        encoder.write_header().unwrap().write_image_data(&[5, 40, 20]).unwrap();
        let pic = Picture::decode(&bytes, "adam7").unwrap();
        assert_eq!(pic.rgba, [5, 20, 40].map(|g| [g, g, g, 255]));

        bytes.clear();
        let mut encoder = png::Encoder::new(&mut bytes, 2, 2);
        encoder.set_color(png::ColorType::GrayscaleAlpha);
        encoder.set_animated(2, 0).unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        writer.set_frame_dimension(1, 1).unwrap();
        writer.write_image_data(&[9, 10]).unwrap();
        writer.finish().unwrap();
        let pic = Picture::decode(&bytes, "animated").unwrap();
        assert_eq!((pic.w, pic.h), (2, 2));
        assert_eq!(pic.rgba, [1, 3, 5, 7].map(|g| [g, g, g, g + 1]));
    }

    #[test]
    fn png_keeps_the_poster_when_animation_frames_follow_it() {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 3, 1);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_animated(1, 0).unwrap();
        encoder.set_sep_def_img(true).unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[1, 2, 3, 4, 5, 6, 7, 8, 9]).unwrap();
        writer.write_image_data(&[99; 9]).unwrap();
        writer.finish().unwrap();
        let pic = Picture::decode(&bytes, "poster").unwrap();
        assert_eq!((pic.w, pic.h), (3, 1));
        assert_eq!(pic.rgba, [[1, 2, 3, 255], [4, 5, 6, 255], [7, 8, 9, 255]]);
    }

    #[test]
    fn direct_jpeg_decode_keeps_every_pixel_including_partial_blocks() {
        for (w, h) in [(1, 1), (23, 9), (32, 32)] {
            let rgb: Vec<u8> = (0..w * h * 3).map(|x| (37 * x) as u8).collect();
            let bytes = encode_jpeg(w, h, &rgb).unwrap();
            let options = zune_jpeg::zune_core::options::DecoderOptions::default()
                .jpeg_set_out_colorspace(zune_jpeg::zune_core::colorspace::ColorSpace::RGBA);
            let expected = zune_jpeg::JpegDecoder::new_with_options(
                zune_jpeg::zune_core::bytestream::ZCursor::new(bytes.as_slice()), options,
            ).decode().unwrap();
            let picture = Picture::decode(&bytes, "tile").unwrap();
            assert_eq!((picture.w, picture.h), (w as usize, h as usize));
            assert_eq!(picture.rgba.as_flattened(), expected);
        }
        assert!(Picture::decode(&[0xff, 0xd8, 0], "short").is_err());
    }

    #[test]
    fn extended_metadata_is_rejected_before_pixel_allocation() {
        let mut jpg = encode_jpeg(16, 16, &[123; 16 * 16 * 3]).unwrap();
        let i = jpg.windows(2).position(|b| b == [0xff, 0xc0]).unwrap();
        jpg[i + 1] = 0xc1;
        jpg[i + 4] = 12;
        let err = Picture::decode(&jpg, "12-bit").err().expect("unsupported sample depth");
        assert!(err.to_string().contains("precision"), "{err}");
    }

    #[test]
    fn deferred_height_and_progressive_jpegs_stay_compact() {
        let rgb: Vec<u8> = (0..16 * 16 * 3).map(|i| (i * 29) as u8).collect();
        let mut deferred = encode_jpeg(16, 16, &rgb).unwrap();
        let original = Picture::decode(&deferred, "before").unwrap();
        let frame = deferred.windows(2).position(|b| b == [0xff, 0xc0]).unwrap();
        deferred[frame + 5..frame + 7].fill(0);
        let end = deferred.len() - 2;
        deferred.splice(end..end, [0xff, 0xdc, 0, 4, 0, 16]);
        let p = Picture::decode(&deferred, "deferred").unwrap();
        assert_eq!(p.rgba, original.rgba);
        assert!(p.rgba.capacity() <= 2 * 16 * 16);

        let mut bytes = Vec::new();
        let mut e = jpeg_encoder::Encoder::new(&mut bytes, 92);
        e.set_progressive(true);
        e.set_sampling_factor(jpeg_encoder::SamplingFactor::F_1_1);
        e.encode(&rgb, 16, 16, jpeg_encoder::ColorType::Rgb).unwrap();
        let p = Picture::decode(&bytes, "progressive").unwrap();
        let options = zune_jpeg::zune_core::options::DecoderOptions::default()
            .jpeg_set_out_colorspace(zune_jpeg::zune_core::colorspace::ColorSpace::RGBA);
        let expected = zune_jpeg::JpegDecoder::new_with_options(
            zune_jpeg::zune_core::bytestream::ZCursor::new(bytes.as_slice()), options,
        ).decode().unwrap();
        assert_eq!(p.rgba.as_flattened(), expected);
    }
}
