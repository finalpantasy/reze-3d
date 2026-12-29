//! KTX2 / BC7 / UASTC / ETC1S encoder and `KHR_texture_basisu` integration (Wave 5 Track 3).

mod basis;
mod container;

pub use container::{parse_ktx2_header, validate_ktx2_container, Ktx2HeaderInfo, KTX2_MAGIC};

use ctt::encoders::bc7enc::Bc7encSettings;
use ctt::encoders::Encoder;
use ctt::{AlphaMode, Container, ConvertSettings, Format, Image, PipelineOutput, Surface, TargetFormat, TextureKind};
use reze_types::{ErrorCode, RezeError, RezeResult, TextureFormat};
use sha2::{Digest, Sha256};
use std::borrow::Cow;

pub(crate) fn internal_err(msg: impl Into<String>) -> RezeError {
    RezeError::new(ErrorCode::InternalError, msg)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSpace {
    Srgb,
    Linear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapRole {
    Color,
    Data,
    Normal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Supercompression {
    None,
    BasisLz,
    Zstd(i32),
    Zlib(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodeOptions {
    pub color_space: ColorSpace,
    pub role: MapRole,
    pub generate_mipmaps: bool,
    /// `None` picks the format-appropriate default (`Zstd(3)` for `Ktx2Bc7` / `Ktx2Uastc` / `Ktx2Rgba8`, `BasisLz` for `Ktx2Etc1s`).
    pub supercompression: Option<Supercompression>,
}

impl Default for EncodeOptions {
    fn default() -> Self {
        Self {
            color_space: ColorSpace::Srgb,
            role: MapRole::Color,
            generate_mipmaps: true,
            supercompression: None,
        }
    }
}

impl EncodeOptions {
    pub fn for_role(role: MapRole) -> Self {
        let color_space = match role {
            MapRole::Color => ColorSpace::Srgb,
            MapRole::Data | MapRole::Normal => ColorSpace::Linear,
        };
        Self {
            color_space,
            role,
            generate_mipmaps: true,
            supercompression: None,
        }
    }
}

pub fn crate_ready() -> bool {
    let _ = TextureFormat::Png;
    let _ = core::mem::size_of::<png::BitDepth>();
    let _ = Sha256::new();
    true
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use core::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn encode_rgba_to_png(rgba: &[u8], width: u32, height: u32) -> RezeResult<Vec<u8>> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| RezeError::invalid("PNG dimension overflow"))?;
    if rgba.len() != expected {
        return Err(RezeError::invalid("RGBA buffer size mismatch"));
    }
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc
            .write_header()
            .map_err(|e| internal_err(format!("PNG header write failed: {e}")))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| internal_err(format!("PNG image write failed: {e}")))?;
    }
    Ok(buf)
}

/// A PNG as RGBA; a JPEG (a scan's own map) is read too.
pub fn decode_png_to_rgba(png_bytes: &[u8]) -> RezeResult<(u32, u32, Vec<u8>)> {
    if reze_tex::picture::is_jpeg(png_bytes) {
        let p = reze_tex::picture::Picture::decode(png_bytes, "texture")?;
        return Ok((p.w as u32, p.h as u32, p.rgba.into_flattened()));
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| RezeError::invalid(format!("PNG header decode failed: {e}")))?;
    let buf_len = reader
        .output_buffer_size()
        .ok_or_else(|| RezeError::invalid("PNG output buffer size overflow"))?;
    let image = reader.info();
    let (width, height) = image.size();
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .filter(|&n| n <= isize::MAX as usize / 4)
        .ok_or_else(|| RezeError::invalid("PNG dimensions exceed RGBA buffer limits"))?;
    let (color, _) = reader.output_color_type();
    let frame_error = |e| RezeError::invalid(format!("PNG frame decode failed: {e}"));

    // Expand ordinary RGB and gray maps one row at a time into the final pixels.
    // Read through None so the decoder also checks the last IDAT chunk.
    if color != png::ColorType::Rgba && !image.interlaced && image.frame_control.is_none() {
        let mut rgba = Vec::with_capacity(pixels);
        while let Some(row) = reader.next_row().map_err(frame_error)? {
            expand_png_samples(&mut rgba, color, row.data())?;
        }
        if rgba.len() != pixels {
            return Err(RezeError::invalid("unexpected PNG pixel count"));
        }
        return Ok((width, height, rgba.into_flattened()));
    }

    // Keep the decoder's layout for Adam7 passes and animation subframes.
    // RGBA already has the right format, so return the frame buffer itself.
    let mut buf = vec![0u8; buf_len];
    let info = reader.next_frame(&mut buf).map_err(frame_error)?;
    let frame_len = info.buffer_size();
    let count = info.width as usize * info.height as usize;
    if frame_len != count * info.color_type.samples() || frame_len > buf.len() {
        return Err(RezeError::invalid("unexpected PNG frame length"));
    }
    buf.truncate(frame_len);
    let rgba = if info.color_type == png::ColorType::Rgba {
        buf
    } else {
        let mut out = Vec::with_capacity(count);
        expand_png_samples(&mut out, info.color_type, &buf)?;
        out.into_flattened()
    };
    Ok((info.width, info.height, rgba))
}

fn expand_png_samples(
    dst: &mut Vec<[u8; 4]>,
    color: png::ColorType,
    data: &[u8],
) -> RezeResult<()> {
    match color {
        png::ColorType::Rgb => {
            dst.extend(data.chunks_exact(3).map(|p| [p[0], p[1], p[2], 255]))
        }
        png::ColorType::GrayscaleAlpha => {
            dst.extend(data.chunks_exact(2).map(|p| [p[0], p[0], p[0], p[1]]))
        }
        png::ColorType::Grayscale => dst.extend(data.iter().map(|&g| [g, g, g, 255])),
        _ => {
            return Err(RezeError::invalid(format!(
                "unsupported PNG color type {color:?}"
            )))
        }
    }
    Ok(())
}

fn validate_supercompression(sc: Supercompression) -> RezeResult<()> {
    if let Supercompression::Zlib(level) = sc {
        if level > 9 {
            return Err(RezeError::invalid(format!(
                "Zlib compression level {level} out of range 0..=9"
            )));
        }
    }
    Ok(())
}

fn ctt_container(sc: Supercompression) -> RezeResult<Container> {
    validate_supercompression(sc)?;
    match sc {
        Supercompression::None => Ok(Container::ktx2()),
        Supercompression::Zstd(level) => Ok(Container::ktx2_zstd(level)),
        Supercompression::Zlib(level) => Ok(Container::ktx2_zlib(level)),
        Supercompression::BasisLz => Err(RezeError::invalid(
            "BasisLZ supercompression is only valid for Ktx2Etc1s",
        )),
    }
}

fn encode_with_ctt(
    rgba: Cow<'_, [u8]>,
    width: u32,
    height: u32,
    target: TargetFormat,
    opts: EncodeOptions,
    sc: Supercompression,
) -> RezeResult<Vec<u8>> {
    let has_alpha = rgba.chunks_exact(4).any(|p| p[3] != 255);
    let cs = match opts.color_space {
        ColorSpace::Srgb => ctt::ColorSpace::Srgb,
        ColorSpace::Linear => ctt::ColorSpace::Linear,
    };
    let surface = Surface {
        data: rgba.into_owned(),
        width,
        height,
        depth: 1,
        stride: width * 4,
        slice_stride: 0,
        format: Format::R8G8B8A8_UNORM,
        color_space: cs,
        alpha: if has_alpha {
            AlphaMode::Straight
        } else {
            AlphaMode::Opaque
        },
    };
    let image = Image {
        surfaces: vec![vec![surface]],
        kind: TextureKind::Texture2D,
    };
    let container = ctt_container(sc)?;
    let out = ctt::convert(
        image,
        ConvertSettings {
            format: Some(target),
            container,
            output_color_space: Some(cs),
            mipmap: opts.generate_mipmaps,
            ..Default::default()
        },
    )
    .map_err(|e| internal_err(format!("ctt KTX2 conversion failed: {e}")))?;
    match out {
        PipelineOutput::Encoded(bytes) => Ok(bytes),
        PipelineOutput::Raw(_) => Err(internal_err("ctt returned raw instead of KTX2")),
    }
}

pub fn encode_rgba_to_ktx2(
    rgba: &[u8],
    width: u32,
    height: u32,
    format: TextureFormat,
    opts: EncodeOptions,
) -> RezeResult<Vec<u8>> {
    encode_pixels(Cow::Borrowed(rgba), width, height, format, opts)
}

// CTT takes ownership of its surface. Transfer decoded frames directly and
// copy only when the caller retains the input. Basis borrows either way.
fn encode_pixels(
    rgba: Cow<'_, [u8]>,
    width: u32,
    height: u32,
    format: TextureFormat,
    opts: EncodeOptions,
) -> RezeResult<Vec<u8>> {
    if width == 0 || height == 0 {
        return Err(RezeError::invalid("texture dimensions must be non-zero"));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| RezeError::invalid("texture byte size overflow"))?;
    if rgba.len() != expected {
        return Err(RezeError::invalid(format!(
            "RGBA buffer len {} != expected {} ({}x{}x4)",
            rgba.len(),
            expected,
            width,
            height
        )));
    }

    if let Some(sc) = opts.supercompression {
        validate_supercompression(sc)?;
    }

    match format {
        TextureFormat::Png => Err(RezeError::invalid(
            "TextureFormat::Png cannot be encoded as KTX2",
        )),
        TextureFormat::Ktx2Bc7 => {
            let sc = opts.supercompression.unwrap_or(Supercompression::Zstd(3));
            let encoder = Encoder::Bc7enc(Bc7encSettings {
                perceptual: opts.role == MapRole::Color,
                ..Default::default()
            });
            encode_with_ctt(
                rgba,
                width,
                height,
                TargetFormat::Compressed {
                    format: Format::BC7_UNORM_BLOCK,
                    encoder,
                },
                opts,
                sc,
            )
        }
        TextureFormat::Ktx2Rgba8 => {
            let sc = opts.supercompression.unwrap_or(Supercompression::Zstd(3));
            encode_with_ctt(
                rgba,
                width,
                height,
                TargetFormat::Uncompressed(Format::R8G8B8A8_UNORM),
                opts,
                sc,
            )
        }
        TextureFormat::Ktx2Uastc => basis::encode_uastc_ktx2(&rgba, width, height, &opts),
        TextureFormat::Ktx2Etc1s => basis::encode_etc1s_ktx2(&rgba, width, height, &opts),
    }
}

/// A tangent-space normal picture as BC5: x in red, y (green up, as in glTF) in green, all smaller
/// sizes included. The shader works out z, so every smaller size is brought back to length one.
pub fn encode_normal_to_bc5(rgba: &[u8], width: u32, height: u32) -> RezeResult<Vec<u8>> {
    let pixels = (width as usize).checked_mul(height as usize).filter(|&n| n > 0 && n.checked_mul(4) == Some(rgba.len()));
    if pixels.is_none() {
        return Err(RezeError::invalid(format!("a {width}x{height} normal picture can't have {} bytes", rgba.len())));
    }
    let surface = |data: Vec<u8>, width: u32, height: u32| Surface {
        data,
        width,
        height,
        depth: 1,
        stride: width * 4,
        slice_stride: 0,
        format: Format::R8G8B8A8_UNORM,
        color_space: ctt::ColorSpace::Linear,
        alpha: AlphaMode::Opaque,
    };
    let mut sizes = vec![surface(rgba.to_vec(), width, height)];
    let (mut w, mut h) = (width, height);
    let mut normals: Vec<[f32; 3]> = rgba.chunks_exact(4).map(|p| [0, 1, 2].map(|k| p[k] as f32 / 127.5 - 1.0)).collect();
    while w > 1 || h > 1 {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        normals = (0..nw * nh)
            .map(|i| {
                let (x, y) = (i % nw * 2, i / nw * 2);
                let at = |dx: u32, dy: u32| normals[((y + dy).min(h - 1) * w + (x + dx).min(w - 1)) as usize];
                let four = [at(0, 0), at(1, 0), at(0, 1), at(1, 1)];
                let sum = [0, 1, 2].map(|k| four.iter().map(|n| n[k]).sum::<f32>());
                let length = sum.iter().map(|v| v * v).sum::<f32>().sqrt();
                if length > 1e-6 { sum.map(|v| v / length) } else { [0.0, 0.0, 1.0] }
            })
            .collect();
        (w, h) = (nw, nh);
        let data = normals.iter().flat_map(|n| [n[0], n[1], n[2], 1.0]).map(|v| ((v + 1.0) * 127.5).round() as u8).collect();
        sizes.push(surface(data, w, h));
    }
    let out = ctt::convert(
        Image { surfaces: vec![sizes], kind: TextureKind::Texture2D },
        ConvertSettings {
            format: Some(TargetFormat::Compressed { format: Format::BC5_UNORM_BLOCK, encoder: Encoder::Auto }),
            container: ctt_container(Supercompression::Zstd(3))?,
            output_color_space: Some(ctt::ColorSpace::Linear),
            mipmap: false,
            ..Default::default()
        },
    )
    .map_err(|e| internal_err(format!("ctt BC5 conversion failed: {e}")))?;
    match out {
        PipelineOutput::Encoded(bytes) => Ok(bytes),
        PipelineOutput::Raw(_) => Err(internal_err("ctt returned raw instead of KTX2")),
    }
}

pub fn encode_png_to_ktx2(
    png_bytes: &[u8],
    format: TextureFormat,
    opts: EncodeOptions,
) -> RezeResult<Vec<u8>> {
    let (w, h, rgba) = decode_png_to_rgba(png_bytes)?;
    encode_pixels(Cow::Owned(rgba), w, h, format, opts)
}

/// PSNR in dB between a source picture and the full-size level of a matching 2D
/// BC7 image. Includes all four stored channels and caps identical pictures at 99 dB.
pub fn bc7_psnr(picture: &[u8], packed: &[u8]) -> RezeResult<f64> {
    use ktx2::Format as Vk;

    let info = validate_ktx2_container(packed)?;
    if !matches!(
        Vk::new(info.vk_format),
        Some(Vk::BC7_UNORM_BLOCK | Vk::BC7_SRGB_BLOCK)
    ) || info.color_model != Some(ktx2::ColorModel::BC7.value())
    {
        return Err(RezeError::invalid("BC7 score requires a BC7 texture"));
    }
    if info.type_size != 1 || info.depth != 0 || info.layer_count != 0 || info.face_count != 1 {
        return Err(RezeError::invalid("BC7 score requires a single 2D image"));
    }
    let (w, h, source) = decode_png_to_rgba(picture)?;
    if (info.width, info.height) != (w, h) {
        return Err(RezeError::invalid(format!(
            "BC7 dimensions {}x{} differ from source {w}x{h}",
            info.width, info.height
        )));
    }
    let cols = w.div_ceil(4) as usize;
    let want = cols
        .checked_mul(h.div_ceil(4) as usize)
        .and_then(|n| n.checked_mul(16))
        .ok_or_else(|| RezeError::invalid("BC7 level size overflow"))?;
    let reader = ktx2::Reader::new(packed)
        .map_err(|e| RezeError::invalid(format!("invalid KTX2 for BC7 score: {e:?}")))?;
    let blocks = bc7_score_blocks(&reader, want)?;
    let sum = bc7_squared_error(&source, w as usize, h as usize, &blocks);
    let mse = sum as f64 / source.len() as f64;
    Ok(if mse > 0.0 {
        (10.0 * (255.0f64 * 255.0 / mse).log10()).min(99.0)
    } else {
        99.0
    })
}

fn bc7_score_blocks<'a>(
    reader: &'a ktx2::Reader<&[u8]>,
    want: usize,
) -> RezeResult<std::borrow::Cow<'a, [u8]>> {
    use ktx2::SupercompressionScheme as Scheme;
    use std::borrow::Cow;

    let level = reader
        .levels()
        .next()
        .ok_or_else(|| RezeError::invalid("KTX2 without levels"))?;
    if level.uncompressed_byte_length != want as u64 {
        return Err(RezeError::invalid("incorrect declared BC7 level size"));
    }
    let blocks = match reader.header().supercompression_scheme {
        None => Cow::Borrowed(level.data),
        Some(Scheme::Zstandard) => Cow::Owned(
            zstd::bulk::decompress(level.data, want)
                .map_err(|e| RezeError::invalid(format!("bad BC7 Zstd data: {e}")))?,
        ),
        Some(Scheme::ZLIB) => {
            // Reserve one spare byte so a full output buffer can't hide a missing
            // checksum or an oversized level. Accept exactly one complete stream.
            let mut dec = flate2::Decompress::new(true);
            let mut out = vec![0; want + 1];
            let end = dec
                .decompress(level.data, &mut out, flate2::FlushDecompress::Finish)
                .map_err(|e| RezeError::invalid(format!("bad BC7 Zlib data: {e}")))?;
            if end != flate2::Status::StreamEnd || dec.total_in() != level.data.len() as u64 {
                return Err(RezeError::invalid("invalid BC7 Zlib stream length"));
            }
            out.truncate(dec.total_out() as usize);
            Cow::Owned(out)
        }
        Some(_) => return Err(RezeError::invalid("unsupported BC7 supercompression")),
    };
    if blocks.len() != want {
        return Err(RezeError::invalid("incorrect decoded BC7 level size"));
    }
    Ok(blocks)
}

fn bc7_squared_error(source: &[u8], width: usize, height: usize, blocks: &[u8]) -> u64 {
    let cols = width.div_ceil(4);
    let mut sum = 0u64;
    let mut texel = [0u8; 64];
    for (k, block) in blocks.chunks_exact(16).enumerate() {
        bcdec_rs::bc7(block, &mut texel, 16);
        // Ignore encoder padding in the final block column and row.
        let (bx, by) = (k % cols * 4, k / cols * 4);
        let row_bytes = (width - bx).min(4) * 4;
        for dy in 0..(height - by).min(4) {
            let row = ((by + dy) * width + bx) * 4;
            let a = &source[row..row + row_bytes];
            let b = &texel[dy * 16..dy * 16 + row_bytes];
            let row_sse = |s: &[u8], t: &[u8]| -> u32 {
                s.iter()
                    .zip(t)
                    .map(|(&x, &y)| {
                        let d = i32::from(x) - i32::from(y);
                        (d * d) as u32
                    })
                    .sum()
            };
            sum += u64::from(if row_bytes == 16 {
                row_sse(&a[..16], &b[..16])
            } else {
                row_sse(a, b)
            });
        }
    }
    sum
}

/// Decodes mip `level_idx` (`0` = base level, `1` = half-res mip1, ...) of a BC7, BC5 or RGBA8 KTX2
/// container into raw `RGBA8` bytes `(mip_width, mip_height, rgba)` without applying sRGB-to-linear
/// conversion (returns exact stored texel values in `0..=255`; BC5 holds red and green only, so blue is 0).
pub fn decode_ktx2_level_rgba(packed: &[u8], level_idx: usize) -> RezeResult<(u32, u32, Vec<u8>)> {
    use std::io::Read;
    let r = ktx2::Reader::new(packed)
        .map_err(|e| RezeError::invalid(format!("invalid KTX2 container: {e:?}")))?;
    let h = r.header();
    if h.pixel_width == 0 || h.pixel_height == 0 {
        return Err(RezeError::invalid("KTX2 has zero dimensions"));
    }
    let level = r
        .levels()
        .nth(level_idx)
        .ok_or_else(|| RezeError::invalid(format!("KTX2 missing mip level {level_idx}")))?;
    let mw = (h.pixel_width >> level_idx).max(1);
    let mh = (h.pixel_height >> level_idx).max(1);
    let vk = h.format.map_or(0, |f| f.value());
    let want = match vk {
        141 | 145 | 146 => (mw.div_ceil(4) * mh.div_ceil(4)) as usize * 16,
        37 | 43 => (mw as usize) * (mh as usize) * 4,
        other => {
            return Err(RezeError::invalid(format!(
                "decode_ktx2_level_rgba supports BC5 (141), BC7 (145/146) and RGBA8 (37/43), got vkFormat {other}"
            )))
        }
    };
    let raw = match h.supercompression_scheme.map_or(0, |s| s.value()) {
        0 => level.data.to_vec(),
        2 => zstd::bulk::decompress(level.data, want)
            .map_err(|e| internal_err(format!("KTX2 zstd decompress failed: {e}")))?,
        3 => {
            let mut dec = flate2::read::ZlibDecoder::new(level.data);
            let mut buf = Vec::with_capacity(want);
            dec.read_to_end(&mut buf)
                .map_err(|e| internal_err(format!("KTX2 zlib decompress failed: {e}")))?;
            buf
        }
        sc => {
            return Err(RezeError::invalid(format!(
                "unsupported supercompression scheme {sc} for BC7/RGBA8 decode"
            )))
        }
    };
    if raw.len() < want {
        return Err(RezeError::invalid("KTX2 mip payload smaller than expected"));
    }
    if matches!(vk, 37 | 43) {
        return Ok((mw, mh, raw[..want].to_vec()));
    }
    let mut out = vec![0u8; (mw as usize) * (mh as usize) * 4];
    let mut texel = [0u8; 64];
    let bw = mw.div_ceil(4);
    let mut pair = [0u8; 32];
    for (k, block) in raw[..want].chunks_exact(16).enumerate() {
        if vk == 141 {
            bcdec_rs::bc5(block, &mut pair, 8, false);
            for (t, p) in texel.chunks_exact_mut(4).zip(pair.chunks_exact(2)) {
                t.copy_from_slice(&[p[0], p[1], 0, 255]);
            }
        } else {
            bcdec_rs::bc7(block, &mut texel, 16);
        }
        let (bx, by) = ((k as u32 % bw) * 4, (k as u32 / bw) * 4);
        for y in by..(by + 4).min(mh) {
            for x in bx..(bx + 4).min(mw) {
                let dst = ((y * mw + x) * 4) as usize;
                let src = (((y - by) * 4 + (x - bx)) * 4) as usize;
                out[dst..dst + 4].copy_from_slice(&texel[src..src + 4]);
            }
        }
    }
    Ok((mw, mh, out))
}

pub fn encode_batch_png_to_ktx2(
    jobs: &[(&[u8], EncodeOptions)],
    format: TextureFormat,
) -> RezeResult<Vec<Vec<u8>>> {
    use rayon::prelude::*;
    jobs.par_iter()
        .map(|(png_bytes, opts)| encode_png_to_ktx2(png_bytes, format, *opts))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_rgba(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 255) / w.max(1)) as u8;
                let g = ((y * 255) / h.max(1)) as u8;
                let b = (((x ^ y) * 17) & 0xFF) as u8;
                out.extend_from_slice(&[r, g, b, 255]);
            }
        }
        out
    }

    #[test]
    fn encodes_all_four_ktx2_formats_deterministically_and_parses_via_ktx2_reader() {
        let (w, h) = (32, 32);
        let rgba = test_rgba(w, h);
        let formats = [
            TextureFormat::Ktx2Bc7,
            TextureFormat::Ktx2Uastc,
            TextureFormat::Ktx2Etc1s,
            TextureFormat::Ktx2Rgba8,
        ];

        for fmt in formats {
            for role in [MapRole::Color, MapRole::Normal, MapRole::Data] {
                let opts = EncodeOptions::for_role(role);
                let a = encode_rgba_to_ktx2(&rgba, w, h, fmt, opts).expect("encode a");
                let b = encode_rgba_to_ktx2(&rgba, w, h, fmt, opts).expect("encode b");
                assert_eq!(a, b, "non-deterministic output for {fmt:?} {role:?}");

                let reader = ktx2::Reader::new(a.as_slice()).expect("ktx2 Reader parse");
                let hdr = reader.header();
                assert_eq!(hdr.pixel_width, w);
                assert_eq!(hdr.pixel_height, h);
                assert_eq!(hdr.level_count, 6, "expected 32->16->8->4->2->1 mip chain");
                let levels: Vec<_> = reader.levels().collect();
                assert_eq!(levels.len(), 6);
                for lvl in &levels {
                    assert!(!lvl.data.is_empty());
                }

                let info = parse_ktx2_header(&a).expect("parse_ktx2_header");
                let expected_tf = if role == MapRole::Color { 2 } else { 1 };
                assert_eq!(info.transfer_function, Some(expected_tf));
                match fmt {
                    TextureFormat::Ktx2Bc7 => {
                        let expected_vk = if role == MapRole::Color { 146 } else { 145 };
                        assert_eq!(info.vk_format, expected_vk);
                        assert_eq!(info.supercompression_scheme, 2);
                    }
                    TextureFormat::Ktx2Rgba8 => {
                        let expected_vk = if role == MapRole::Color { 43 } else { 37 };
                        assert_eq!(info.vk_format, expected_vk);
                        assert_eq!(info.supercompression_scheme, 2);
                    }
                    TextureFormat::Ktx2Uastc => {
                        assert_eq!(info.vk_format, 0);
                        assert_eq!(info.supercompression_scheme, 2);
                        assert_eq!(info.color_model, Some(166));
                    }
                    TextureFormat::Ktx2Etc1s => {
                        assert_eq!(info.vk_format, 0);
                        assert_eq!(info.supercompression_scheme, 1);
                        assert_eq!(info.color_model, Some(163));
                    }
                    TextureFormat::Png => unreachable!(),
                }
            }
        }
    }

    #[test]
    fn bc7_zstd_and_rgba8_zlib_supercompression_parse_cleanly() {
        let rgba = test_rgba(32, 32);
        let bc7_zstd = encode_rgba_to_ktx2(
            &rgba,
            32,
            32,
            TextureFormat::Ktx2Bc7,
            EncodeOptions {
                supercompression: Some(Supercompression::Zstd(3)),
                ..EncodeOptions::for_role(MapRole::Color)
            },
        )
        .unwrap();
        let h1 = parse_ktx2_header(&bc7_zstd).unwrap();
        assert_eq!(h1.vk_format, 146);
        assert_eq!(h1.supercompression_scheme, 2);

        let rgba_zlib = encode_rgba_to_ktx2(
            &rgba,
            32,
            32,
            TextureFormat::Ktx2Rgba8,
            EncodeOptions {
                supercompression: Some(Supercompression::Zlib(6)),
                ..EncodeOptions::for_role(MapRole::Data)
            },
        )
        .unwrap();
        let h2 = parse_ktx2_header(&rgba_zlib).unwrap();
        assert_eq!(h2.vk_format, 37);
        assert_eq!(h2.supercompression_scheme, 3);

        for fmt in [
            TextureFormat::Ktx2Bc7,
            TextureFormat::Ktx2Uastc,
            TextureFormat::Ktx2Rgba8,
        ] {
            let err = encode_rgba_to_ktx2(
                &rgba,
                32,
                32,
                fmt,
                EncodeOptions {
                    supercompression: Some(Supercompression::Zlib(99)),
                    ..EncodeOptions::for_role(MapRole::Data)
                },
            );
            assert!(err.is_err(), "Zlib(99) must return Err for {fmt:?}");
        }
    }

    #[test]
    fn uastc_and_etc1s_level_sizes_and_sgd_are_valid() {
        let rgba = test_rgba(16, 16);
        let ktx_uastc = encode_rgba_to_ktx2(
            &rgba,
            16,
            16,
            TextureFormat::Ktx2Uastc,
            EncodeOptions {
                supercompression: Some(Supercompression::None),
                ..EncodeOptions::for_role(MapRole::Color)
            },
        )
        .unwrap();
        let reader = ktx2::Reader::new(ktx_uastc.as_slice()).unwrap();
        let lvls: Vec<_> = reader.levels().collect();
        assert_eq!(lvls.len(), 5);
        // 16x16=16 blocks, 8x8=4 blocks, 4x4=1 block, 2x2=1 block, 1x1=1 block (16 bytes/block)
        let expected_sizes = [16 * 16, 4 * 16, 16, 16, 16];
        for (lvl, exp) in lvls.iter().zip(expected_sizes) {
            assert_eq!(lvl.data.len(), exp);
            assert_eq!(lvl.uncompressed_byte_length, exp as u64);
        }

        let ktx_etc1s = encode_rgba_to_ktx2(
            &rgba,
            16,
            16,
            TextureFormat::Ktx2Etc1s,
            EncodeOptions::for_role(MapRole::Color),
        )
        .unwrap();
        let reader_e = ktx2::Reader::new(ktx_etc1s.as_slice()).unwrap();
        let lvls_e: Vec<_> = reader_e.levels().collect();
        assert_eq!(lvls_e.len(), 5);
        for lvl in &lvls_e {
            assert!(!lvl.data.is_empty());
            assert_eq!(lvl.uncompressed_byte_length, 0);
        }
        let sgd = reader_e.supercompression_global_data();
        assert!(sgd.len() >= 20 + 5 * 20);

        // Verify batch PNG -> KTX2 parallel encoding determinism
        let png = encode_rgba_to_png(&rgba, 16, 16).unwrap();
        let jobs = [
            (png.as_slice(), EncodeOptions::for_role(MapRole::Color)),
            (png.as_slice(), EncodeOptions::for_role(MapRole::Normal)),
            (png.as_slice(), EncodeOptions::for_role(MapRole::Data)),
        ];
        let b1 = encode_batch_png_to_ktx2(&jobs, TextureFormat::Ktx2Bc7).unwrap();
        let b2 = encode_batch_png_to_ktx2(&jobs, TextureFormat::Ktx2Bc7).unwrap();
        assert_eq!(b1, b2);
        assert_eq!(b1.len(), 3);
    }
}
