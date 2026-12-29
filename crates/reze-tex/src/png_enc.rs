use reze_types::{ErrorCode, RezeError, RezeResult};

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
