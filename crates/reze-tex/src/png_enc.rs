use reze_types::{ErrorCode, RezeError, RezeResult};
use std::io::{self, Write};

/// The encoder writes its compressed image as a large chunk and then
/// appends the CRC and end marker. Keep room for that trailer without
/// doubling an entire picture or reserving half an uncompressed frame.
#[derive(Default)]
struct Bytes(Vec<u8>);

impl Write for Bytes {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.0.capacity() - self.0.len() {
            let spare = if data.len() == CHUNK { 1 << 20 } else { 64 };
            self.0.try_reserve_exact(data.len().saturating_add(spare)).map_err(io::Error::other)?;
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

/// A grain's three sRGB values are equal. Stream the original byte from each
/// pixel to the PNG without allocating another full-resolution color plane.
pub(crate) fn encode_grain(size: u32, rgb: &[u8]) -> RezeResult<Vec<u8>> {
    use std::io::Write;
    let side = size as usize;
    if side == 0
        || side.checked_pow(2).and_then(|n| n.checked_mul(3)) != Some(rgb.len())
        || rgb.chunks_exact(3).any(|p| p[0] != p[1] || p[0] != p[2])
    {
        return encode_rgb8_png(size, rgb);
    }

    let mut out = Vec::with_capacity(side * side);
    let mut encoder = png::Encoder::new(&mut out, size, size);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let bad = |e: png::EncodingError| RezeError::texture(format!("grain PNG write failed: {e}"));
    let mut writer = encoder.write_header().map_err(bad)?;
    let mut stream = writer.stream_writer_with_size(64 * 1024).map_err(bad)?;
    let mut row = vec![0; side];
    for line in rgb.chunks_exact(3 * side) {
        for (value, pixel) in row.iter_mut().zip(line.chunks_exact(3)) {
            *value = pixel[0];
        }
        stream.write_all(&row).map_err(|e| bad(e.into()))?;
    }
    stream.finish().map_err(bad)?;
    writer.finish().map_err(bad)?;
    Ok(out)
}

/// Deterministic RGB8 PNG encoder with fixed compression & filter settings and zero ancillary chunks.
pub fn encode_rgb8_png(size: u32, data: &[u8]) -> RezeResult<Vec<u8>> {
    let size_usize = size as usize;
    let expected = size_usize
        .checked_mul(size_usize)
        .and_then(|pixels| pixels.checked_mul(3))
        .ok_or_else(|| {
            RezeError::new(
                ErrorCode::TextureError,
                format!("RGB8 dimensions {size}x{size} overflow the addressable buffer size"),
            )
        })?;
    if data.len() != expected {
        return Err(RezeError::new(
            ErrorCode::TextureError,
            format!("RGB8 buffer len {} != expected {}", data.len(), expected),
        ));
    }
    encode(size, data, png::ColorType::Rgb)
}

pub fn encode_rgba8_png(size: u32, data: &[u8]) -> RezeResult<Vec<u8>> {
    let expected = (size as usize)
        .checked_mul(size as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| RezeError::texture(format!("RGBA8 dimensions {size}x{size} overflow the addressable buffer size")))?;
    if data.len() != expected {
        return Err(RezeError::new(
            ErrorCode::TextureError,
            format!("RGBA8 buffer len {} != expected {}", data.len(), expected),
        ));
    }
    encode(size, data, png::ColorType::Rgba)
}

const CHUNK: usize = 128 << 10;

fn encode(size: u32, data: &[u8], color: png::ColorType) -> RezeResult<Vec<u8>> {
    let large = size >= 4096;
    let write = |stored: bool| -> RezeResult<Vec<u8>> {
        let mut out = Bytes::default();
        let bad = |e| RezeError::texture(format!("png write failed: {e}"));
        let mut encoder = png::Encoder::new(&mut out, size, size);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(if stored { png::Compression::NoCompression } else { png::Compression::Fast });
        encoder.set_filter(png::Filter::Adaptive);
        let mut writer = encoder.write_header().map_err(bad)?;
        if large && !stored {
            // Avoid retaining a whole compressed frame inside the encoder.
            let mut stream = writer.stream_writer_with_size(CHUNK).map_err(bad)?;
            stream.write_all(data).map_err(|e| bad(e.into()))?;
            stream.finish().map_err(bad)?;
        } else {
            writer.write_image_data(data).map_err(bad)?;
        }
        writer.finish().map_err(bad)?;
        Ok(out.0)
    };
    let mut bytes = write(false)?;
    if large && bytes.len() > data.len() {
        // Streaming does not do PNG's normal stored-block fallback.
        // Discard the oversized attempt before allocating its replacement.
        drop(bytes);
        bytes = write(true)?;
    }
    bytes.shrink_to_fit();
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::io::Cursor;

    fn noise(n: usize) -> Vec<u8> {
        let mut state = 135798642u32;
        let mut pixels = vec![0; n];
        for part in pixels.chunks_exact_mut(4) {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            part.copy_from_slice(&state.to_le_bytes());
        }
        pixels
    }

    #[test]
    fn cached_png_capacity_follows_compressed_size() {
        for n in [3, 4] {
            let size = 256;
            let len = n * size * size;
            for input in [vec![128; len], noise(len)] {
                let encode = if n == 3 { encode_rgb8_png } else { encode_rgba8_png };
                let data = encode(size as u32, &input).unwrap();
                assert!(data.capacity() <= data.len() + 64);
                let mut reader = png::Decoder::new(Cursor::new(&data)).read_info().unwrap();
                let mut output = vec![0; len];
                reader.next_frame(&mut output).unwrap();
                assert_eq!(input, output);
            }
        }
    }

    #[test]
    #[ignore = "4K PNG capacity probe, run with one Rayon worker"]
    fn detailed_4k_rgb_and_both_data_maps_round_trip() {
        let size = 4096usize;
        let pixels = size * size;
        let raw = crate::recipes::RawMaps {
            albedo_rgb: noise(pixels * 3),
            normal_rgb: vec![[128, 128, 255]; pixels].into_flattened(),
            orm_rgb: vec![[255, 112, 0]; pixels].into_flattened(),
            stats: Default::default(),
        };
        let hashes = [&raw.albedo_rgb, &raw.normal_rgb, &raw.orm_rgb].map(Sha256::digest);
        let maps = crate::encode_maps(size as u32, raw, false).unwrap();
        for (map, expected) in maps.into_iter().zip(hashes) {
            // Even an incompressible input only needs the scanline filter
            // bytes, stored-block headers and fixed PNG overhead.
            assert!(map.len() < 3 * pixels + 4 * size);
            assert!(map.capacity() <= map.len() + 64);
            let mut reader = png::Decoder::new(Cursor::new(map)).read_info().unwrap();
            let mut hash = Sha256::new();
            while let Some(row) = reader.next_row().unwrap() { hash.update(row.data()); }
            assert_eq!(hash.finalize(), expected);
        }
    }
}

#[cfg(test)]
mod grain_tests {
    use super::*;

    #[test]
    fn even_one_colored_texel_keeps_all_three_channels() {
        let mut data = vec![119; 64 * 64 * 3];
        *data.last_mut().unwrap() = 120;
        assert_eq!(encode_grain(64, &data).unwrap(), encode_rgb8_png(64, &data).unwrap());
        assert!(encode_grain(64, &data[1..]).is_err());
    }
}
