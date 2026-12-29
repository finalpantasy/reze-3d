//! PNG and JPEG files as 8-bit RGBA.

use reze_types::{RezeError, RezeResult};

pub struct Picture {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<[u8; 4]>,
}

impl Picture {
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
            let mut buf = vec![0; size];
            let info = r.next_frame(&mut buf).map_err(|e| bad(e.to_string()))?;
            let n = info.color_type.samples();
            let rgba = buf[..info.buffer_size()]
                .chunks_exact(n)
                .map(|p| match n {
                    1 => [p[0], p[0], p[0], 255],
                    2 => [p[0], p[0], p[0], p[1]],
                    3 => [p[0], p[1], p[2], 255],
                    _ => [p[0], p[1], p[2], p[3]],
                })
                .collect();
            (info.width as usize, info.height as usize, rgba)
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
