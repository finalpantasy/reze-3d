//! KTX 2.0 mip padding and KHR_texture_basisu color metadata for game maps.
use ktx2::{ColorPrimaries, Header, LevelIndex, Reader, TransferFunction};
use reze_ktx::{encode_rgba_to_ktx2, EncodeOptions, MapRole, Supercompression};
use reze_types::TextureFormat;
use std::io::Read;

fn encode(scheme: Supercompression) -> Vec<u8> {
    let data = (0..32 * 20)
        .flat_map(|i| [(i * 73) as u8, (i / 7) as u8, 70, (i % 255) as u8])
        .collect::<Vec<_>>();
    let format = if scheme == Supercompression::BasisLz {
        TextureFormat::Ktx2Etc1s
    } else {
        TextureFormat::Ktx2Uastc
    };
    encode_rgba_to_ktx2(
        &data,
        32,
        20,
        format,
        EncodeOptions {
            supercompression: Some(scheme),
            ..EncodeOptions::for_role(MapRole::Color)
        },
    )
    .unwrap()
}

fn check_layout(scheme: Supercompression) {
    let bytes = encode(scheme);
    let h = Reader::new(&bytes[..]).unwrap().header();
    assert_eq!(h.level_count, 6);
    let i = h.index;
    let mut end = u64::from(i.dfd_byte_offset + i.dfd_byte_length)
        .max(u64::from(i.kvd_byte_offset + i.kvd_byte_length))
        .max(i.sgd_byte_offset + i.sgd_byte_length);
    // The index counts down from full resolution, the file starts at 1x1.
    for mip in (0..h.level_count as usize).rev() {
        let start = Header::LENGTH + mip * LevelIndex::LENGTH;
        let entry =
            LevelIndex::from_bytes(bytes[start..start + LevelIndex::LENGTH].try_into().unwrap());
        if scheme == Supercompression::None {
            let aligned = end.next_multiple_of(16);
            assert!(bytes[end as usize..aligned as usize]
                .iter()
                .all(|&b| b == 0));
            end = aligned;
        }
        assert_eq!(entry.byte_offset, end, "{scheme:?} mip {mip}");
        assert!(entry.byte_length > 0);
        end += entry.byte_length;
    }
    assert_eq!(bytes.len() as u64, end);
}

#[test]
fn zstd_levels_are_dense() {
    check_layout(Supercompression::Zstd(3));
}

#[test]
fn zlib_levels_are_dense() {
    check_layout(Supercompression::Zlib(7));
}

#[test]
fn basislz_levels_are_dense_after_global_data() {
    check_layout(Supercompression::BasisLz);
}

#[test]
fn raw_uastc_is_16_byte_aligned() {
    check_layout(Supercompression::None);
}

#[test]
fn every_compressed_level_inflates_to_the_original_uastc_blocks() {
    let reference = Reader::new(encode(Supercompression::None)).unwrap();
    for scheme in [Supercompression::Zstd(3), Supercompression::Zlib(7)] {
        let packed = Reader::new(encode(scheme)).unwrap();
        assert_eq!(packed.levels().len(), reference.levels().len());
        for (i, (level, raw)) in packed.levels().zip(reference.levels()).enumerate() {
            assert_eq!(level.uncompressed_byte_length, raw.data.len() as u64);
            let blocks = match scheme {
                Supercompression::Zstd(_) => {
                    zstd::bulk::decompress(level.data, raw.data.len()).unwrap()
                }
                Supercompression::Zlib(_) => {
                    let mut blocks = Vec::new();
                    flate2::read::ZlibDecoder::new(level.data)
                        .read_to_end(&mut blocks)
                        .unwrap();
                    blocks
                }
                _ => unreachable!(),
            };
            assert_eq!(blocks, raw.data, "{scheme:?} mip {i}");
        }
    }
}

fn check_colorimetry(format: TextureFormat, role: MapRole) {
    for alpha in [255, 137] {
        let pixels = [56, 88, 224, alpha].repeat(64);
        let encoded =
            encode_rgba_to_ktx2(&pixels, 8, 8, format, EncodeOptions::for_role(role)).unwrap();
        let reader = Reader::new(encoded.as_slice()).unwrap();
        let color = role == MapRole::Color;
        let transfer = if color {
            TransferFunction::SRGB
        } else {
            TransferFunction::Linear
        };
        assert_eq!(
            reader.transfer_function(),
            Some(transfer),
            "{format:?} {role:?} alpha {alpha}"
        );
        assert_eq!(
            reader.color_primaries(),
            color.then_some(ColorPrimaries::BT709),
            "{format:?} {role:?} alpha {alpha}"
        );
    }
}

#[test]
fn color_uses_srgb_and_bt709_in_both_basis_formats() {
    for format in [TextureFormat::Ktx2Uastc, TextureFormat::Ktx2Etc1s] {
        check_colorimetry(format, MapRole::Color);
    }
}

#[test]
fn uastc_linear_maps_have_unspecified_primaries() {
    for role in [MapRole::Data, MapRole::Normal] {
        check_colorimetry(TextureFormat::Ktx2Uastc, role);
    }
}

#[test]
fn etc1s_linear_maps_have_unspecified_primaries() {
    for role in [MapRole::Data, MapRole::Normal] {
        check_colorimetry(TextureFormat::Ktx2Etc1s, role);
    }
}
