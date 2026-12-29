//! The score must describe the same image, including odd-sized edge blocks.
use reze_ktx::{
    bc7_psnr, encode_rgba_to_ktx2, encode_rgba_to_png, EncodeOptions, MapRole, Supercompression,
};
use reze_types::TextureFormat;

fn pixels(w: u32, h: u32) -> Vec<u8> {
    (0..w * h)
        .flat_map(|i| [(i * 13) as u8, (i * 23) as u8, (i * 7) as u8, 255])
        .collect()
}

fn packed(w: u32, h: u32, format: TextureFormat, compression: Supercompression) -> Vec<u8> {
    let options = EncodeOptions {
        generate_mipmaps: false,
        supercompression: Some(compression),
        ..EncodeOptions::for_role(MapRole::Color)
    };
    encode_rgba_to_ktx2(&pixels(w, h), w, h, format, options).unwrap()
}

#[test]
fn bc7_decodes_each_supported_supercompression_identically() {
    let (w, h) = (7, 5);
    let png = encode_rgba_to_png(&pixels(w, h), w, h).unwrap();
    let score = |sc| bc7_psnr(&png, &packed(w, h, TextureFormat::Ktx2Bc7, sc)).unwrap();
    let raw = score(Supercompression::None);
    assert!(raw > 10.0 && raw <= 99.0);
    assert_eq!(score(Supercompression::Zstd(3)), raw);
    assert_eq!(score(Supercompression::Zlib(6)), raw);
}

#[test]
fn bc7_rejects_dimensions_even_with_same_number_of_blocks() {
    let png = encode_rgba_to_png(&pixels(7, 5), 7, 5).unwrap();
    let other = packed(8, 5, TextureFormat::Ktx2Bc7, Supercompression::None);
    let result = bc7_psnr(&png, &other);
    assert!(result.is_err(), "scored a different width: {result:?}");
}

#[test]
fn bc7_rejects_rgba8_even_when_lengths_match() {
    let png = encode_rgba_to_png(&pixels(2, 2), 2, 2).unwrap();
    let other = packed(2, 2, TextureFormat::Ktx2Rgba8, Supercompression::None);
    let result = bc7_psnr(&png, &other);
    assert!(result.is_err(), "scored RGBA8 as BC7: {result:?}");
}

#[test]
fn bc7_rejects_mismatched_declared_level_size() {
    let png = encode_rgba_to_png(&pixels(7, 5), 7, 5).unwrap();
    let mut other = packed(7, 5, TextureFormat::Ktx2Bc7, Supercompression::Zstd(3));
    other[96..104].copy_from_slice(&80u64.to_le_bytes());
    let result = bc7_psnr(&png, &other);
    assert!(
        result.is_err(),
        "ignored wrong uncompressed length: {result:?}"
    );
}

#[test]
fn bc7_rejects_excess_blocks() {
    let png = encode_rgba_to_png(&pixels(7, 5), 7, 5).unwrap();
    let mut other = packed(7, 5, TextureFormat::Ktx2Bc7, Supercompression::None);
    other.extend_from_slice(&[0; 16]);
    other[88..96].copy_from_slice(&80u64.to_le_bytes());
    other[96..104].copy_from_slice(&80u64.to_le_bytes());
    let result = bc7_psnr(&png, &other);
    assert!(result.is_err(), "ignored a whole extra block: {result:?}");
}

#[test]
fn linear_bc7_counts_alpha_and_npot_edge_texels() {
    let (w, h) = (5, 3);
    let mut rgba = vec![255u8; w as usize * h as usize * 4];
    let data = encode_rgba_to_ktx2(
        &rgba,
        w,
        h,
        TextureFormat::Ktx2Bc7,
        EncodeOptions::for_role(MapRole::Data),
    )
    .unwrap();
    let png = encode_rgba_to_png(&rgba, w, h).unwrap();
    assert_eq!(bc7_psnr(&png, &data).unwrap(), 99.);
    *rgba.last_mut().unwrap() = 0;
    let changed = encode_rgba_to_png(&rgba, w, h).unwrap();
    let expected = 10. * (rgba.len() as f64).log10();
    assert!((bc7_psnr(&changed, &data).unwrap() - expected).abs() < 1e-9);
}

#[test]
fn reject_non_2d_headers_and_wrong_type_size() {
    let png = encode_rgba_to_png(&pixels(7, 5), 7, 5).unwrap();
    let good = packed(7, 5, TextureFormat::Ktx2Bc7, Supercompression::None);
    for (offset, value) in [(16, 2u32), (28, 1), (32, 1), (36, 6)] {
        let mut other = good.clone();
        other[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert!(
            bc7_psnr(&png, &other).is_err(),
            "accepted header field {offset}"
        );
    }
}

#[test]
fn unsupported_scheme_cannot_masquerade_as_zstd() {
    let png = encode_rgba_to_png(&pixels(7, 5), 7, 5).unwrap();
    let mut other = packed(7, 5, TextureFormat::Ktx2Bc7, Supercompression::Zstd(3));
    other[44..48].copy_from_slice(&1u32.to_le_bytes());
    assert!(bc7_psnr(&png, &other).is_err());
}

#[test]
fn reject_rgba_data_descriptor_even_with_bc7_format_code() {
    let png = encode_rgba_to_png(&pixels(2, 2), 2, 2).unwrap();
    let mut other = packed(2, 2, TextureFormat::Ktx2Rgba8, Supercompression::None);
    other[12..16].copy_from_slice(&ktx2::Format::BC7_SRGB_BLOCK.value().to_le_bytes());
    assert!(bc7_psnr(&png, &other).is_err());
}

fn replace_level(original: &[u8], payload: &[u8]) -> Vec<u8> {
    let start = u64::from_le_bytes(original[80..88].try_into().unwrap()) as usize;
    let mut out = original[..start].to_vec();
    out[88..96].copy_from_slice(&(payload.len() as u64).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

#[test]
fn zlib_needs_a_complete_stream_and_no_trailing_bytes() {
    let png = encode_rgba_to_png(&pixels(7, 5), 7, 5).unwrap();
    let good = packed(7, 5, TextureFormat::Ktx2Bc7, Supercompression::Zlib(6));
    let reader = ktx2::Reader::new(&good[..]).unwrap();
    let original = reader.levels().next().unwrap().data;
    let mut wrong_checksum = original.to_vec();
    *wrong_checksum.last_mut().unwrap() ^= 1;
    for bad in [
        wrong_checksum,
        original[..original.len() - 1].to_vec(),
        [original, &[0]].concat(),
    ] {
        assert!(bc7_psnr(&png, &replace_level(&good, &bad)).is_err());
    }
}

#[test]
fn reject_wrong_actual_block_count_with_correct_declaration() {
    use std::io::Write;
    let png = encode_rgba_to_png(&pixels(7, 5), 7, 5).unwrap();
    for sc in [
        Supercompression::None,
        Supercompression::Zstd(3),
        Supercompression::Zlib(6),
    ] {
        let good = packed(7, 5, TextureFormat::Ktx2Bc7, sc);
        for len in [48, 63, 65, 80] {
            let blocks = vec![0; len];
            let encoded = match sc {
                Supercompression::None => blocks,
                Supercompression::Zstd(_) => zstd::bulk::compress(&blocks, 3).unwrap(),
                Supercompression::Zlib(_) => {
                    let mut writer =
                        flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                    writer.write_all(&blocks).unwrap();
                    writer.finish().unwrap()
                }
                _ => unreachable!(),
            };
            let result = bc7_psnr(&png, &replace_level(&good, &encoded));
            assert!(
                result.is_err(),
                "{sc:?} decoded {len} bytes, wanted 64: {result:?}"
            );
        }
    }
}

#[test]
fn full_level_score_agrees_with_rgba_readback_on_edge_blocks() {
    for (w, h) in [(1, 1), (1, 9), (11, 1), (4, 4), (9, 7), (12, 13)] {
        let mut rgba = pixels(w, h);
        for (i, a) in rgba.iter_mut().skip(3).step_by(4).enumerate() {
            *a = (i * 37) as u8;
        }
        let png = encode_rgba_to_png(&rgba, w, h).unwrap();
        for sc in [
            Supercompression::None,
            Supercompression::Zstd(1),
            Supercompression::Zlib(9),
        ] {
            let opts = EncodeOptions {
                supercompression: Some(sc),
                generate_mipmaps: true,
                ..EncodeOptions::for_role(MapRole::Color)
            };
            let packed = encode_rgba_to_ktx2(&rgba, w, h, TextureFormat::Ktx2Bc7, opts).unwrap();
            let (dw, dh, decoded) = reze_ktx::decode_ktx2_level_rgba(&packed, 0).unwrap();
            assert_eq!((dw, dh, decoded.len()), (w, h, rgba.len()));
            let sse: f64 = rgba
                .iter()
                .zip(&decoded)
                .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
                .sum();
            let expected = (10. * (255_f64.powi(2) * rgba.len() as f64 / sse).log10()).min(99.);
            let actual = bc7_psnr(&png, &packed).unwrap();
            assert!(
                (expected - actual).abs() < 1e-9,
                "{w}x{h} {sc:?} {actual} vs {expected}"
            );
        }
    }
}
