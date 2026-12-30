use reze_types::{ErrorCode, RezeError, RezeResult};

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
    let mut out = Vec::with_capacity(expected / 2);
    {
        let mut encoder = png::Encoder::new(&mut out, size, size);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::Filter::Adaptive);
        let mut writer = encoder
            .write_header()
            .map_err(|e| RezeError::texture(format!("png header write failed: {e}")))?;
        writer
            .write_image_data(data)
            .map_err(|e| RezeError::texture(format!("png image write failed: {e}")))?;
    }
    Ok(out)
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
    let mut out = Vec::with_capacity(expected / 2);
    {
        let mut encoder = png::Encoder::new(&mut out, size, size);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::Filter::Adaptive);
        let mut writer = encoder
            .write_header()
            .map_err(|e| RezeError::texture(format!("png header write failed: {e}")))?;
        writer
            .write_image_data(data)
            .map_err(|e| RezeError::texture(format!("png image write failed: {e}")))?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn even_one_colored_texel_keeps_all_three_channels() {
        let mut data = vec![119; 64 * 64 * 3];
        *data.last_mut().unwrap() = 120;
        assert_eq!(encode_grain(64, &data).unwrap(), encode_rgb8_png(64, &data).unwrap());
        assert!(encode_grain(64, &data[1..]).is_err());
    }
}
