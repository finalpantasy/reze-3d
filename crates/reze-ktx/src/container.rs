use crate::Supercompression;
use core::num::NonZeroU8;
use ktx2::dfd::{Basic, Block, ChannelTypeQualifiers, DataFormatFlags, SampleInformation};
use ktx2::{ColorModel, ColorPrimaries, TransferFunction};
use reze_types::{RezeError, RezeResult};

pub const KTX2_MAGIC: [u8; 12] = [
    0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ktx2HeaderInfo {
    pub vk_format: u32,
    pub type_size: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub layer_count: u32,
    pub face_count: u32,
    pub level_count: u32,
    pub supercompression_scheme: u32,
    pub color_model: Option<u8>,
    pub transfer_function: Option<u8>,
}

pub fn parse_ktx2_header(bytes: &[u8]) -> RezeResult<Ktx2HeaderInfo> {
    validate_ktx2_container(bytes)
}

/// Validates the full 80-byte KTX2 header, non-zero 2D dimensions, mip level count and level index
/// table bounds, DFD/KVD/SGD section bounds, non-zero in-bounds mip payloads, and pairwise
/// non-overlap across all container sections. Checks declared mip sizes for REZE's output
/// formats without decompressing the payloads.
pub fn validate_ktx2_container(bytes: &[u8]) -> RezeResult<Ktx2HeaderInfo> {
    if bytes.len() < 80 {
        return Err(RezeError::invalid(format!(
            "invalid KTX2 container: smaller than 80-byte header ({} bytes)",
            bytes.len()
        )));
    }
    if bytes[0..12] != KTX2_MAGIC {
        return Err(RezeError::invalid(
            "invalid KTX2 container: bad magic identifier",
        ));
    }

    let u32_at = |off: usize| -> u32 { u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) };
    let u64_at = |off: usize| -> u64 { u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap()) };

    let vk_format = u32_at(12);
    let type_size = u32_at(16);
    let width = u32_at(20);
    let height = u32_at(24);
    let depth = u32_at(28);
    let face_count = u32_at(36);
    let level_count = u32_at(40);
    let supercompression_scheme = u32_at(44);
    let dfd_off = u32_at(48) as usize;
    let dfd_len = u32_at(52) as usize;
    let kvd_off = u32_at(56) as usize;
    let kvd_len = u32_at(60) as usize;
    let sgd_off = usize::try_from(u64_at(64))
        .map_err(|_| RezeError::invalid("invalid KTX2 container: SGD offset overflow"))?;
    let sgd_len = usize::try_from(u64_at(72))
        .map_err(|_| RezeError::invalid("invalid KTX2 container: SGD length overflow"))?;

    if vk_format != 0 && !(1..=264).contains(&vk_format) {
        return Err(RezeError::invalid(format!(
            "invalid KTX2 container: unknown vkFormat {vk_format}"
        )));
    }

    if type_size == 0 || (vk_format == 0 && type_size != 1) {
        return Err(RezeError::invalid(format!(
            "invalid KTX2 container: invalid typeSize {type_size} for vkFormat {vk_format}"
        )));
    }
    if width == 0 || height == 0 {
        return Err(RezeError::invalid(format!(
            "invalid KTX2 container: zero dimensions ({width}x{height})"
        )));
    }
    if face_count != 1 && face_count != 6 {
        return Err(RezeError::invalid(format!(
            "invalid KTX2 container: faceCount {face_count} must be 1 or 6"
        )));
    }
    if level_count == 0 {
        return Err(RezeError::invalid(
            "invalid KTX2 container: levelCount must be >= 1",
        ));
    }
    let max_levels = 32 - width.max(height).max(depth).leading_zeros();
    if level_count > max_levels {
        return Err(RezeError::invalid(format!(
            "invalid KTX2 container: levelCount {level_count} exceeds max {max_levels} for {width}x{height}"
        )));
    }

    let level_index_end = (level_count as usize)
        .checked_mul(24)
        .and_then(|n| 80usize.checked_add(n))
        .ok_or_else(|| RezeError::invalid("invalid KTX2 container: level index overflow"))?;
    if level_index_end > bytes.len() {
        return Err(RezeError::invalid(format!(
            "invalid KTX2 container: level index table ({level_index_end} bytes) exceeds buffer len {}",
            bytes.len()
        )));
    }

    if dfd_len < 28 || dfd_off < level_index_end {
        return Err(RezeError::invalid(
            "invalid KTX2 container: malformed DFD offset or length",
        ));
    }
    let dfd_end = dfd_off
        .checked_add(dfd_len)
        .filter(|&e| e <= bytes.len())
        .ok_or_else(|| RezeError::invalid("invalid KTX2 container: DFD range out of bounds"))?;
    if u32_at(dfd_off) as usize != dfd_len {
        return Err(RezeError::invalid(
            "invalid KTX2 container: DFD totalSize mismatch",
        ));
    }

    let mut ranges = Vec::with_capacity(4 + level_count as usize);
    ranges.push((0usize, level_index_end));
    ranges.push((dfd_off, dfd_end));

    if kvd_len > 0 {
        if kvd_off < level_index_end {
            return Err(RezeError::invalid(
                "invalid KTX2 container: KVD overlaps header/level index",
            ));
        }
        let kvd_end = kvd_off
            .checked_add(kvd_len)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| RezeError::invalid("invalid KTX2 container: KVD range out of bounds"))?;
        ranges.push((kvd_off, kvd_end));
    }

    if sgd_len > 0 {
        if sgd_off < level_index_end {
            return Err(RezeError::invalid(
                "invalid KTX2 container: SGD overlaps header/level index",
            ));
        }
        let sgd_end = sgd_off
            .checked_add(sgd_len)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| RezeError::invalid("invalid KTX2 container: SGD range out of bounds"))?;
        ranges.push((sgd_off, sgd_end));
    } else if supercompression_scheme == 1 {
        return Err(RezeError::invalid(
            "invalid KTX2 container: BasisLZ supercompression requires non-empty SGD",
        ));
    }
    if supercompression_scheme == 1 && (vk_format != 0 || sgd_len < 20) {
        return Err(RezeError::invalid(
            "invalid KTX2 container: invalid BasisLZ vkFormat or SGD header",
        ));
    }

    for li in 0..(level_count as usize) {
        let base = 80 + li * 24;
        let lvl_off = usize::try_from(u64_at(base)).map_err(|_| {
            RezeError::invalid(format!("invalid KTX2 container: mip {li} offset overflow"))
        })?;
        let lvl_len = usize::try_from(u64_at(base + 8)).map_err(|_| {
            RezeError::invalid(format!("invalid KTX2 container: mip {li} length overflow"))
        })?;
        let uncomp_len = u64_at(base + 16);
        if lvl_len == 0 {
            return Err(RezeError::invalid(format!(
                "invalid KTX2 container: mip {li} has zero byteLength"
            )));
        }
        if lvl_off < level_index_end {
            return Err(RezeError::invalid(format!(
                "invalid KTX2 container: mip {li} overlaps header/level index"
            )));
        }
        let lvl_end = lvl_off
            .checked_add(lvl_len)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| {
                RezeError::invalid(format!(
                    "invalid KTX2 container: mip {li} range out of bounds"
                ))
            })?;
        if supercompression_scheme == 0 && uncomp_len != lvl_len as u64 {
            return Err(RezeError::invalid(format!(
                "invalid KTX2 container: uncompressed mip {li} uncompressedByteLength mismatch"
            )));
        }
        if supercompression_scheme == 1 && uncomp_len != 0 {
            return Err(RezeError::invalid(format!(
                "invalid KTX2 container: BasisLZ mip {li} uncompressedByteLength must be zero"
            )));
        }
        if matches!(supercompression_scheme, 2 | 3) && uncomp_len == 0 {
            return Err(RezeError::invalid(format!(
                "invalid KTX2 container: supercompressed mip {li} has zero uncompressedByteLength"
            )));
        }
        ranges.push((lvl_off, lvl_end));
    }

    ranges.sort_unstable_by_key(|&(start, _)| start);
    if ranges.windows(2).any(|w| w[0].1 > w[1].0) {
        return Err(RezeError::invalid(
            "invalid KTX2 container: overlapping section or mip level ranges",
        ));
    }

    let reader = ktx2::Reader::new(bytes)
        .map_err(|e| RezeError::invalid(format!("invalid KTX2 container: {e:?}")))?;
    let h = reader.header();
    let mut found_basic = false;
    let mut color_model = None;
    let mut transfer_function = None;
    for block in reader.dfd_blocks() {
        if let Block::Basic(b) = block {
            found_basic = true;
            color_model = b.color_model.map(|c| c.value());
            transfer_function = b.transfer_function.map(|t| t.value());
            break;
        }
    }
    if !found_basic {
        return Err(RezeError::invalid(
            "invalid KTX2 container: missing basic DFD block",
        ));
    }
    if vk_format == 0 && !matches!(color_model, Some(163 | 166)) {
        return Err(RezeError::invalid(format!(
            "invalid KTX2 container: VK_FORMAT_UNDEFINED requires Basis ETC1S/UASTC DFD colorModel, got {color_model:?}"
        )));
    }
    if matches!(supercompression_scheme, 0 | 2 | 3) {
        validate_mip_sizes(&reader)?;
    }
    Ok(Ktx2HeaderInfo {
        vk_format: h.format.map_or(0, |f| f.value()),
        type_size: h.type_size,
        width: h.pixel_width,
        height: h.pixel_height,
        depth: h.pixel_depth,
        layer_count: h.layer_count,
        face_count: h.face_count,
        level_count: h.level_count,
        supercompression_scheme: h.supercompression_scheme.map_or(0, |s| s.value()),
        color_model,
        transfer_function,
    })
}

fn validate_mip_sizes(reader: &ktx2::Reader<&[u8]>) -> RezeResult<()> {
    use ktx2::Format;

    let h = reader.header();
    let (side, block_bytes) = match h.format {
        Some(Format::R8G8B8A8_UNORM | Format::R8G8B8A8_SRGB) => (1, 4u64),
        Some(Format::BC7_UNORM_BLOCK | Format::BC7_SRGB_BLOCK) => (4, 16),
        None if reader.color_model() == Some(ColorModel::UASTC) => (4, 16),
        _ => return Ok(()),
    };
    // KTX2 levelImages: shrink texel dimensions before rounding to whole
    // blocks. Layers and faces are repeated in full at every level.
    for (i, level) in reader.levels().enumerate() {
        let factors = [
            (h.pixel_width >> i).max(1).div_ceil(side),
            (h.pixel_height >> i).max(1).div_ceil(side),
            (h.pixel_depth >> i).max(1),
            h.layer_count.max(1),
            h.face_count,
        ];
        let expected = factors
            .into_iter()
            .try_fold(block_bytes, |n, x| n.checked_mul(u64::from(x)))
            .ok_or_else(|| {
                RezeError::invalid(format!("invalid KTX2 container: mip {i} size overflow"))
            })?;
        let actual = level.uncompressed_byte_length;
        if actual != expected {
            return Err(RezeError::invalid(format!(
                "invalid KTX2 container: mip {i} uncompressedByteLength {actual}, expected {expected}"
            )));
        }
    }
    Ok(())
}

pub fn build_uastc_dfd(srgb: bool, has_alpha: bool) -> Vec<u8> {
    // Khronos KTX2 DFD specification for UASTC:
    // colorModel = 166 (UASTC), 4x4 block (stored as 3x3), bytesPlane0 = 16,
    // channelType = 3 (RGBA) if alpha else 0 (RGB), bitLength = 127 (128 bits), upper = u32::MAX.
    let block = Block::Basic(Basic {
        color_model: Some(ColorModel::UASTC),
        color_primaries: srgb.then_some(ColorPrimaries::BT709),
        transfer_function: Some(if srgb {
            TransferFunction::SRGB
        } else {
            TransferFunction::Linear
        }),
        flags: DataFormatFlags::empty(),
        texel_block_dimensions: [
            NonZeroU8::new(4).unwrap(),
            NonZeroU8::new(4).unwrap(),
            NonZeroU8::new(1).unwrap(),
            NonZeroU8::new(1).unwrap(),
        ],
        bytes_planes: [16, 0, 0, 0, 0, 0, 0, 0],
        sample_information: vec![SampleInformation {
            bit_offset: 0,
            bit_length: NonZeroU8::new(128).unwrap(),
            channel_type: if has_alpha { 3 } else { 0 },
            channel_type_qualifiers: ChannelTypeQualifiers::empty(),
            sample_positions: [0, 0, 0, 0],
            lower: 0,
            upper: u32::MAX,
        }],
    });
    wrap_dfd_block(&block)
}

pub fn build_etc1s_dfd(srgb: bool, has_alpha: bool) -> Vec<u8> {
    // Khronos KTX2 DFD specification for ETC1S:
    // colorModel = 163 (ETC1S), 4x4 block, bytesPlane0 = 8, bytesPlane1 = 8 if alpha else 0.
    let mut samples = vec![SampleInformation {
        bit_offset: 0,
        bit_length: NonZeroU8::new(64).unwrap(),
        channel_type: 0, // RGB
        channel_type_qualifiers: ChannelTypeQualifiers::empty(),
        sample_positions: [0, 0, 0, 0],
        lower: 0,
        upper: u32::MAX,
    }];
    let bytes_planes = if has_alpha {
        samples.push(SampleInformation {
            bit_offset: 64,
            bit_length: NonZeroU8::new(64).unwrap(),
            channel_type: 15, // AAA
            channel_type_qualifiers: ChannelTypeQualifiers::empty(),
            sample_positions: [0, 0, 0, 0],
            lower: 0,
            upper: u32::MAX,
        });
        [8, 8, 0, 0, 0, 0, 0, 0]
    } else {
        [8, 0, 0, 0, 0, 0, 0, 0]
    };
    let block = Block::Basic(Basic {
        color_model: Some(ColorModel::ETC1S),
        color_primaries: srgb.then_some(ColorPrimaries::BT709),
        transfer_function: Some(if srgb {
            TransferFunction::SRGB
        } else {
            TransferFunction::Linear
        }),
        flags: DataFormatFlags::empty(),
        texel_block_dimensions: [
            NonZeroU8::new(4).unwrap(),
            NonZeroU8::new(4).unwrap(),
            NonZeroU8::new(1).unwrap(),
            NonZeroU8::new(1).unwrap(),
        ],
        bytes_planes,
        sample_information: samples,
    });
    wrap_dfd_block(&block)
}

fn wrap_dfd_block(block: &Block) -> Vec<u8> {
    let block_bytes = block.to_vec();
    let total_size = 4 + block_bytes.len();
    let mut out = Vec::with_capacity(total_size);
    out.extend_from_slice(&(total_size as u32).to_le_bytes());
    out.extend_from_slice(&block_bytes);
    out
}

pub struct Ktx2LevelInput<'a> {
    pub payload: &'a [u8],
    pub uncompressed_len: u64,
}

#[allow(clippy::too_many_arguments)]
pub fn write_ktx2_container(
    vk_format: u32,
    type_size: u32,
    width: u32,
    height: u32,
    supercompression: Supercompression,
    dfd_bytes: &[u8],
    sgd_bytes: &[u8],
    levels_largest_first: &[Ktx2LevelInput<'_>],
    level_alignment: usize,
) -> RezeResult<Vec<u8>> {
    if width == 0 || height == 0 || levels_largest_first.is_empty() {
        return Err(RezeError::invalid(
            "KTX2 container requires non-zero dimensions and >= 1 mip level",
        ));
    }

    let nl = levels_largest_first.len();
    let sc_scheme: u32 = match supercompression {
        Supercompression::None => 0,
        Supercompression::BasisLz => 1,
        Supercompression::Zstd(_) => 2,
        Supercompression::Zlib(_) => 3,
    };

    let dfd_off = 80 + 24 * nl;
    let dfd_len = dfd_bytes.len();

    let mut cursor = dfd_off + dfd_len;
    let (sgd_off, sgd_len) = if sgd_bytes.is_empty() {
        (0usize, 0usize)
    } else {
        cursor = (cursor + 7) & !7;
        let off = cursor;
        cursor += sgd_bytes.len();
        (off, sgd_bytes.len())
    };

    let align = level_alignment.max(1);
    let mut level_offsets = vec![0usize; nl];
    // KTX2 stores mip levels smallest-first in the data section
    for i in (0..nl).rev() {
        cursor = (cursor + align - 1) & !(align - 1);
        level_offsets[i] = cursor;
        cursor += levels_largest_first[i].payload.len();
    }

    let mut out = Vec::with_capacity(cursor);
    out.extend_from_slice(&KTX2_MAGIC);
    out.extend_from_slice(&vk_format.to_le_bytes());
    out.extend_from_slice(&type_size.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // pixelDepth
    out.extend_from_slice(&0u32.to_le_bytes()); // layerCount
    out.extend_from_slice(&1u32.to_le_bytes()); // faceCount
    out.extend_from_slice(&(nl as u32).to_le_bytes());
    out.extend_from_slice(&sc_scheme.to_le_bytes());
    out.extend_from_slice(&(dfd_off as u32).to_le_bytes());
    out.extend_from_slice(&(dfd_len as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // kvdByteOffset
    out.extend_from_slice(&0u32.to_le_bytes()); // kvdByteLength
    out.extend_from_slice(&(sgd_off as u64).to_le_bytes());
    out.extend_from_slice(&(sgd_len as u64).to_le_bytes());

    // Level index: largest mip (0) first
    for i in 0..nl {
        out.extend_from_slice(&(level_offsets[i] as u64).to_le_bytes());
        out.extend_from_slice(&(levels_largest_first[i].payload.len() as u64).to_le_bytes());
        out.extend_from_slice(&levels_largest_first[i].uncompressed_len.to_le_bytes());
    }

    out.extend_from_slice(dfd_bytes);
    if !sgd_bytes.is_empty() {
        out.resize(sgd_off, 0);
        out.extend_from_slice(sgd_bytes);
    }

    // Data payloads: smallest mip first
    for i in (0..nl).rev() {
        out.resize(level_offsets[i], 0);
        out.extend_from_slice(levels_largest_first[i].payload);
    }

    Ok(out)
}
