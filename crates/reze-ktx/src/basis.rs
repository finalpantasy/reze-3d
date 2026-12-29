use crate::container::{
    build_etc1s_dfd, build_uastc_dfd, write_ktx2_container, Ktx2LevelInput,
};
use crate::{internal_err, ColorSpace, EncodeOptions, MapRole, Supercompression};
use basis_universal::{
    BasisTextureFormat, Compressor, CompressorParams, ETC1S_QUALITY_DEFAULT, UASTC_QUALITY_DEFAULT,
};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use reze_types::{RezeError, RezeResult};
use std::io::Write;

const BASIS_HEADER_LEN: usize = 77;
const BASIS_SLICE_LEN: usize = 23;
const BASIS_SIG: u16 = ((b'B' as u16) << 8) | (b's' as u16);

#[derive(Debug)]
struct BasisSlice {
    image_index: u32,
    level_index: u8,
    flags: u8,
    file_ofs: usize,
    file_size: usize,
}

#[derive(Debug)]
struct ParsedBasis<'a> {
    tex_format: u8,
    flags: u16,
    total_endpoints: u16,
    endpoint_cb: &'a [u8],
    total_selectors: u16,
    selector_cb: &'a [u8],
    tables: &'a [u8],
    extended: &'a [u8],
    slices: Vec<BasisSlice>,
}

#[inline]
fn u16_le(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn u24_le(b: &[u8], off: usize) -> u32 {
    (b[off] as u32) | ((b[off + 1] as u32) << 8) | ((b[off + 2] as u32) << 16)
}

#[inline]
fn u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn parse_basis_file(bytes: &[u8]) -> RezeResult<ParsedBasis<'_>> {
    if bytes.len() < BASIS_HEADER_LEN {
        return Err(internal_err("basis output smaller than 77B header"));
    }
    let sig = u16_le(bytes, 0);
    if sig != BASIS_SIG {
        return Err(internal_err(format!(
            "invalid basis signature 0x{sig:04X}"
        )));
    }
    let total_slices = u24_le(bytes, 14) as usize;
    let total_images = u24_le(bytes, 17);
    if total_images != 1 {
        return Err(internal_err(format!(
            "expected 1 basis image, got {total_images}"
        )));
    }
    let tex_format = bytes[20];
    let flags = u16_le(bytes, 21);

    let total_endpoints = u16_le(bytes, 39);
    let ep_ofs = u32_le(bytes, 41) as usize;
    let ep_len = u24_le(bytes, 45) as usize;

    let total_selectors = u16_le(bytes, 48);
    let sel_ofs = u32_le(bytes, 50) as usize;
    let sel_len = u24_le(bytes, 54) as usize;

    let tables_ofs = u32_le(bytes, 57) as usize;
    let tables_len = u32_le(bytes, 61) as usize;

    let slice_desc_ofs = u32_le(bytes, 65) as usize;
    let ext_ofs = u32_le(bytes, 69) as usize;
    let ext_len = u32_le(bytes, 73) as usize;

    let slice_end = slice_desc_ofs + total_slices * BASIS_SLICE_LEN;
    if slice_end > bytes.len() {
        return Err(internal_err("basis slice table out of bounds"));
    }

    let check_slice = |ofs: usize, len: usize, label: &str| -> RezeResult<&[u8]> {
        if len == 0 {
            return Ok(&[]);
        }
        ofs.checked_add(len)
            .and_then(|e| bytes.get(ofs..e))
            .ok_or_else(|| internal_err(format!("basis {label} out of bounds")))
    };

    let endpoint_cb = check_slice(ep_ofs, ep_len, "endpoint_cb")?;
    let selector_cb = check_slice(sel_ofs, sel_len, "selector_cb")?;
    let tables = check_slice(tables_ofs, tables_len, "tables")?;
    let extended = check_slice(ext_ofs, ext_len, "extended")?;

    let mut slices = Vec::with_capacity(total_slices);
    for si in 0..total_slices {
        let base = slice_desc_ofs + si * BASIS_SLICE_LEN;
        let image_index = u24_le(bytes, base);
        let level_index = bytes[base + 3];
        let sflags = bytes[base + 4];
        let file_ofs = u32_le(bytes, base + 13) as usize;
        let file_size = u32_le(bytes, base + 17) as usize;
        if file_ofs.checked_add(file_size).is_none_or(|e| e > bytes.len()) {
            return Err(internal_err("basis slice payload out of bounds"));
        }
        slices.push(BasisSlice {
            image_index,
            level_index,
            flags: sflags,
            file_ofs,
            file_size,
        });
    }

    Ok(ParsedBasis {
        tex_format,
        flags,
        total_endpoints,
        endpoint_cb,
        total_selectors,
        selector_cb,
        tables,
        extended,
        slices,
    })
}

fn run_basis_compressor(
    rgba: &[u8],
    width: u32,
    height: u32,
    format: BasisTextureFormat,
    opts: &EncodeOptions,
) -> RezeResult<(Vec<u8>, bool)> {
    let has_alpha = rgba.chunks_exact(4).any(|p| p[3] != 255);
    let mut params = CompressorParams::new();
    params.set_basis_format(format);
    params.set_generate_mipmaps(opts.generate_mipmaps);
    let cs = if opts.color_space == ColorSpace::Srgb {
        basis_universal::ColorSpace::Srgb
    } else {
        basis_universal::ColorSpace::Linear
    };
    params.set_color_space(cs);
    params.set_mip_color_space(cs);
    params.set_print_status_to_stdout(false);
    params.set_uastc_quality_level(UASTC_QUALITY_DEFAULT);
    params.set_etc1s_quality_level(ETC1S_QUALITY_DEFAULT);
    if opts.role == MapRole::Normal {
        params.set_no_selector_rdo(true);
        params.set_no_endpoint_rdo(true);
    }

    {
        let mut img = params.source_image_mut(0);
        img.init(rgba, width, height, 4);
    }

    // Single worker thread inside Compressor ensures 100% deterministic output.
    let mut comp = Compressor::new(1);
    // SAFETY: source image 0 is initialized with valid width*height*4 RGBA8 pixels.
    unsafe {
        if !comp.init(&params) {
            return Err(internal_err("basis_universal Compressor::init failed"));
        }
        comp.process().map_err(|e| {
            internal_err(format!("basis_universal Compressor::process failed: {e:?}"))
        })?;
    }
    Ok((comp.basis_file().to_vec(), has_alpha))
}

pub fn encode_uastc_ktx2(
    rgba: &[u8],
    width: u32,
    height: u32,
    opts: &EncodeOptions,
) -> RezeResult<Vec<u8>> {
    let (basis_bytes, has_alpha) =
        run_basis_compressor(rgba, width, height, BasisTextureFormat::UASTC4x4, opts)?;
    let parsed = parse_basis_file(&basis_bytes)?;
    if parsed.tex_format != 1 {
        return Err(internal_err("expected UASTC basis stream"));
    }

    let mut level_slices: Vec<&BasisSlice> = parsed.slices.iter().collect();
    level_slices.sort_by_key(|s| s.level_index);

    let sc = opts
        .supercompression
        .unwrap_or(Supercompression::Zstd(3));
    if matches!(sc, Supercompression::BasisLz) {
        return Err(RezeError::invalid(
            "UASTC cannot use BasisLZ supercompression (use None, Zstd, or Zlib)",
        ));
    }
    if let Supercompression::Zlib(lvl) = sc {
        if lvl > 9 {
            return Err(RezeError::invalid(format!(
                "Zlib compression level {lvl} out of range 0..=9"
            )));
        }
    }

    let mut compressed_levels: Vec<(Vec<u8>, u64)> = Vec::with_capacity(level_slices.len());
    for s in &level_slices {
        let raw = &basis_bytes[s.file_ofs..s.file_ofs + s.file_size];
        let payload = match sc {
            Supercompression::None => raw.to_vec(),
            Supercompression::Zstd(lvl) => zstd::bulk::compress(raw, lvl)
                .map_err(|e| internal_err(format!("zstd compress failed: {e}")))?,
            Supercompression::Zlib(lvl) => {
                let mut enc = ZlibEncoder::new(Vec::new(), Compression::new(lvl as u32));
                enc.write_all(raw)
                    .map_err(|e| internal_err(format!("zlib compress failed: {e}")))?;
                enc.finish()
                    .map_err(|e| internal_err(format!("zlib finish failed: {e}")))?
            }
            Supercompression::BasisLz => unreachable!(),
        };
        compressed_levels.push((payload, raw.len() as u64));
    }

    let levels_ref: Vec<Ktx2LevelInput<'_>> = compressed_levels
        .iter()
        .map(|(p, ulen)| Ktx2LevelInput {
            payload: p.as_slice(),
            uncompressed_len: *ulen,
        })
        .collect();

    let dfd = build_uastc_dfd(opts.color_space == ColorSpace::Srgb, has_alpha);
    // KTX 2 mipPadding aligns raw UASTC blocks only. Supercompressed levels are contiguous.
    let align = if sc == Supercompression::None { 16 } else { 1 };
    write_ktx2_container(0, 1, width, height, sc, &dfd, &[], &levels_ref, align)
}

pub fn encode_etc1s_ktx2(
    rgba: &[u8],
    width: u32,
    height: u32,
    opts: &EncodeOptions,
) -> RezeResult<Vec<u8>> {
    let (basis_bytes, _) =
        run_basis_compressor(rgba, width, height, BasisTextureFormat::ETC1S, opts)?;
    let parsed = parse_basis_file(&basis_bytes)?;
    if parsed.tex_format != 0 {
        return Err(internal_err("expected ETC1S basis stream"));
    }
    let has_alpha_slices = (parsed.flags & 4) != 0;

    let max_level = parsed
        .slices
        .iter()
        .map(|s| s.level_index as usize)
        .max()
        .unwrap_or(0);
    let nl = max_level + 1;

    let mut rgb_by_lvl: Vec<Option<&BasisSlice>> = vec![None; nl];
    let mut alpha_by_lvl: Vec<Option<&BasisSlice>> = vec![None; nl];
    for s in &parsed.slices {
        let lvl = s.level_index as usize;
        if s.image_index == 0 {
            if has_alpha_slices && (s.flags & 1) != 0 {
                alpha_by_lvl[lvl] = Some(s);
            } else if rgb_by_lvl[lvl].is_none() {
                rgb_by_lvl[lvl] = Some(s);
            } else {
                alpha_by_lvl[lvl] = Some(s);
            }
        }
    }

    let mut level_payloads: Vec<Vec<u8>> = Vec::with_capacity(nl);
    let mut sgd = Vec::with_capacity(
        20 + nl * 20
            + parsed.endpoint_cb.len()
            + parsed.selector_cb.len()
            + parsed.tables.len()
            + parsed.extended.len(),
    );
    sgd.extend_from_slice(&parsed.total_endpoints.to_le_bytes());
    sgd.extend_from_slice(&parsed.total_selectors.to_le_bytes());
    sgd.extend_from_slice(&(parsed.endpoint_cb.len() as u32).to_le_bytes());
    sgd.extend_from_slice(&(parsed.selector_cb.len() as u32).to_le_bytes());
    sgd.extend_from_slice(&(parsed.tables.len() as u32).to_le_bytes());
    sgd.extend_from_slice(&(parsed.extended.len() as u32).to_le_bytes());

    for lvl in 0..nl {
        let rgb = rgb_by_lvl[lvl]
            .ok_or_else(|| internal_err(format!("missing ETC1S RGB slice mip {lvl}")))?;
        let rgb_bytes = &basis_bytes[rgb.file_ofs..rgb.file_ofs + rgb.file_size];
        let mut lvl_buf = Vec::with_capacity(rgb_bytes.len());
        lvl_buf.extend_from_slice(rgb_bytes);

        let (alpha_ofs, alpha_len) = if let Some(a) = alpha_by_lvl[lvl] {
            let a_bytes = &basis_bytes[a.file_ofs..a.file_ofs + a.file_size];
            let ofs = lvl_buf.len() as u32;
            lvl_buf.extend_from_slice(a_bytes);
            (ofs, a_bytes.len() as u32)
        } else {
            (0u32, 0u32)
        };

        let img_flags: u32 = if (rgb.flags & 2) != 0 { 2 } else { 0 };
        sgd.extend_from_slice(&img_flags.to_le_bytes());
        sgd.extend_from_slice(&0u32.to_le_bytes()); // rgbSliceByteOffset relative to mip level
        sgd.extend_from_slice(&(rgb_bytes.len() as u32).to_le_bytes());
        sgd.extend_from_slice(&alpha_ofs.to_le_bytes());
        sgd.extend_from_slice(&alpha_len.to_le_bytes());

        level_payloads.push(lvl_buf);
    }

    sgd.extend_from_slice(parsed.endpoint_cb);
    sgd.extend_from_slice(parsed.selector_cb);
    sgd.extend_from_slice(parsed.tables);
    sgd.extend_from_slice(parsed.extended);

    let levels_ref: Vec<Ktx2LevelInput<'_>> = level_payloads
        .iter()
        .map(|p| Ktx2LevelInput {
            payload: p.as_slice(),
            uncompressed_len: 0, // BasisLZ requires uncompressedByteLength == 0
        })
        .collect();

    let dfd = build_etc1s_dfd(opts.color_space == ColorSpace::Srgb, has_alpha_slices);
    write_ktx2_container(
        0,
        1,
        width,
        height,
        Supercompression::BasisLz,
        &dfd,
        &sgd,
        &levels_ref,
        1,
    )
}
