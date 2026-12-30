//! Load flat ETC1S images written by ship. The Rust Basis wrapper accepts
//! ETC1S only in a Basis container. Reuse the KTX2 codebooks and compressed
//! slices verbatim and package just the selected mip levels for that decoder.
use super::{Form, Res, Role, Texture};
use basis_universal::{TranscodeParameters, Transcoder, TranscoderTextureFormat};
use ktx2::{ColorModel, Reader, SupercompressionScheme};

pub(super) fn matches(r: &Reader<&[u8]>) -> bool {
    let h = r.header();
    h.format.is_none()
        && r.color_model() == Some(ColorModel::ETC1S)
        && h.supercompression_scheme == Some(SupercompressionScheme::BasisLZ)
}

// Basis v19 file header and slice descriptors, in bytes.
const HEADER: usize = 77;
const SLICE: usize = 23;
const INVALID: &str = "inconsistent ETC1S slice or codebook in KTX2";

fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = u16::MAX;
    for &byte in bytes {
        let v = (crc >> 8) ^ u16::from(byte);
        let v = v ^ (v >> 4);
        crc = (crc << 8) ^ (v << 12) ^ (v << 5) ^ v;
    }
    !crc
}

fn piece(bytes: &[u8], offset: usize, len: usize) -> Res<&[u8]> {
    bytes
        .get(offset..)
        .and_then(|b| b.get(..len))
        .ok_or_else(|| INVALID.into())
}

fn word(bytes: &[u8], i: usize) -> usize {
    u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as usize
}

fn basis(r: &Reader<&[u8]>, edge: u32) -> Res<(Vec<u8>, u32, u32, u32)> {
    // A flat BasisLZ texture has a 20-byte global header, one 20-byte
    // descriptor per level, then the four shared data sections.
    let h = r.header();
    let global = r.supercompression_global_data();
    let levels = r.levels().len();
    if !(1..=32).contains(&levels) {
        return Err(INVALID.into());
    }
    let header = piece(global, 0, 20)?;
    let descriptors = piece(global, 20, levels * 20)?;
    let first = (0..levels)
        .find(|&k| (h.pixel_width.max(h.pixel_height) >> k).max(1) <= edge)
        .ok_or_else(|| format!("no ETC1S mip fits requested edge {edge}"))?;
    let (w, height) = (
        (h.pixel_width >> first).max(1),
        (h.pixel_height >> first).max(1),
    );
    // The Basis container uses 16-bit dimensions and the RGBA decoder uses
    // a 32-bit output length. Check both before entering the transcoder.
    if w.max(height) > u16::MAX as u32 || u64::from(w) * u64::from(height) * 4 > u32::MAX as u64 {
        return Err("ETC1S mip is too large".into());
    }
    let alpha = word(descriptors, first * 20 + 16) != 0;
    let slices = (levels - first) * if alpha { 2 } else { 1 };
    let mut file = vec![0u8; HEADER + SLICE * slices];
    file[0..2].copy_from_slice(b"sB");
    file[2] = 0x13;
    file[4] = HEADER as u8;
    file[14] = slices as u8;
    file[17] = 1; // one 2D image
    file[21] = if alpha { 5 } else { 1 }; // ETC1S, optional alpha slices
    file[39..41].copy_from_slice(&header[..2]);
    file[48..50].copy_from_slice(&header[2..4]);
    file[65] = HEADER as u8;
    let mut pos = 20 + descriptors.len();
    // Even if two index entries refer to the same byte range, never
    // duplicate a payload beyond the size of the input container.
    let mut remaining = r.data().len();
    let mut append = |at: usize, bytes: &[u8], size_bytes: usize| -> Res<()> {
        remaining = remaining.checked_sub(bytes.len()).ok_or(INVALID)?;
        let end = file.len().checked_add(bytes.len()).ok_or(INVALID)?;
        if end > u32::MAX as usize || (size_bytes == 3 && bytes.len() > 0xffffff) {
            return Err(INVALID.into());
        }
        let offset = file.len() as u32;
        file[at..at + 4].copy_from_slice(&offset.to_le_bytes());
        file[at + 4..at + 4 + size_bytes]
            .copy_from_slice(&(bytes.len() as u32).to_le_bytes()[..size_bytes]);
        file.extend_from_slice(bytes);
        Ok(())
    };
    // Endpoints, selectors, Huffman tables and optional extensions.
    for (at, len, n) in [(41, 4, 3), (50, 8, 3), (57, 12, 4), (69, 16, 4)] {
        let section = piece(global, pos, word(header, len))?;
        if !section.is_empty() {
            append(at, section, n)?;
        }
        pos += section.len();
    }
    if pos != global.len() {
        return Err(INVALID.into());
    }
    let mut meta = Vec::with_capacity(slices);
    for (k, level) in r.levels().enumerate().skip(first) {
        let desc = &descriptors[k * 20..k * 20 + 20];
        let level_alpha = word(desc, 16) != 0;
        if level_alpha != alpha || word(desc, 8) == 0 {
            return Err(INVALID.into());
        }
        let planes = if alpha { 2 } else { 1 };
        for plane in 0..planes {
            let at = 4 + plane * 8;
            let data = piece(level.data, word(desc, at), word(desc, at + 4))?;
            append(HEADER + meta.len() * SLICE + 13, data, 4)?;
            meta.push((k - first, plane, crc16(data)));
        }
    }
    if meta.len() != slices {
        return Err(INVALID.into());
    }
    for (dst, (level, plane, crc)) in file[HEADER..HEADER + slices * SLICE]
        .chunks_exact_mut(SLICE)
        .zip(meta)
    {
        dst[3] = level as u8;
        dst[4] = plane as u8;
        let (x, y) = ((w >> level).max(1) as u16, (height >> level).max(1) as u16);
        for (off, v) in [
            (5, x),
            (7, y),
            (9, x.div_ceil(4)),
            (11, y.div_ceil(4)),
            (21, crc),
        ] {
            dst[off..off + 2].copy_from_slice(&v.to_le_bytes());
        }
    }
    let n = (file.len() - HEADER) as u32;
    file[8..12].copy_from_slice(&n.to_le_bytes());
    let data_crc = crc16(&file[HEADER..]);
    file[12..14].copy_from_slice(&data_crc.to_le_bytes());
    let header_crc = crc16(&file[8..HEADER]);
    file[6..8].copy_from_slice(&header_crc.to_le_bytes());
    Ok((file, w, height, (levels - first) as u32))
}

pub(super) fn load(r: &Reader<&[u8]>, role: Role, edge: u32) -> Res<Texture> {
    let (file, width, height, count) = basis(r, edge)?;
    let mut decoder = Transcoder::new();
    decoder
        .prepare_transcoding(&file)
        .map_err(|_| "cannot read the ETC1S codebooks")?;
    let mut levels = Vec::with_capacity(count as usize);
    for level_index in 0..count {
        let params = TranscodeParameters {
            level_index,
            ..Default::default()
        };
        let bytes = decoder
            .transcode_image_level(&file, TranscoderTextureFormat::RGBA32, params)
            .map_err(|e| format!("ETC1S mip {level_index}: {e:?}"))?;
        if bytes.len()
            != ((width >> level_index).max(1) * (height >> level_index).max(1) * 4) as usize
        {
            return Err(INVALID.into());
        }
        levels.push(bytes);
    }
    Ok(Texture {
        width,
        height,
        form: Form::Rgba8,
        role,
        levels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALPHA: &[u8] = include_bytes!("../../tests/fixtures/ship-alpha.ktx2");

    #[test]
    fn repackaged_mips_have_valid_basis_checksums() {
        let reader = Reader::new(ALPHA).unwrap();
        let decoder = Transcoder::new();
        for edge in [8, 4, 2, 1] {
            let (file, w, h, levels) = basis(&reader, edge).unwrap();
            assert_eq!((w, h, levels), (edge, edge, edge.ilog2() + 1));
            assert!(decoder.validate_file_checksums(&file, true));
        }
    }

    #[test]
    fn inconsistent_tables_and_plane_ranges_are_refused() {
        let global = Reader::new(ALPHA).unwrap().header().index.sgd_byte_offset as usize;
        // Missing codebook bytes, missing RGB slice, out-of-range alpha,
        // missing alpha at lower mip and a malformed second mip offset.
        for (offset, value) in [
            (4, u32::MAX),
            (28, 0),
            (32, u32::MAX),
            (56, 0),
            (44, u32::MAX),
        ] {
            let mut bad = ALPHA.to_vec();
            let start = global + offset;
            bad[start..start + 4].copy_from_slice(&value.to_le_bytes());
            let reader = Reader::new(bad.as_slice()).unwrap();
            assert!(basis(&reader, 8).is_err(), "field {offset}");
        }
    }
}
