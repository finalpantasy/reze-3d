use reze_ktx::{
    decode_png_to_rgba, encode_png_to_ktx2, encode_rgba_to_ktx2, encode_rgba_to_png,
    parse_ktx2_header, EncodeOptions, MapRole, Supercompression, KTX2_MAGIC,
};
use reze_types::TextureFormat;

#[test]
fn probe_ktx2_1x1_and_npot_across_all_formats_and_supercompressions() {
    let formats = [
        TextureFormat::Ktx2Bc7,
        TextureFormat::Ktx2Uastc,
        TextureFormat::Ktx2Etc1s,
        TextureFormat::Ktx2Rgba8,
    ];
    let dims = [(1u32, 1u32), (3, 5), (7, 11), (1, 5), (5, 1)];
    let roles = [MapRole::Color, MapRole::Normal, MapRole::Data];

    for (w, h) in dims {
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                rgba.push(((x * 53 + y * 97) % 256) as u8);
                rgba.push(((x * 29 + y * 61) % 256) as u8);
                rgba.push(((x * 17 + y * 43) % 256) as u8);
                rgba.push(255);
            }
        }
        let png_bytes = encode_rgba_to_png(&rgba, w, h).expect("encode test png");

        for fmt in formats {
            for role in roles {
                let opts = EncodeOptions::for_role(role);
                let ktx_res = encode_rgba_to_ktx2(&rgba, w, h, fmt, opts);
                assert!(
                    ktx_res.is_ok(),
                    "encode_rgba_to_ktx2 failed on {w}x{h} fmt={fmt:?} role={role:?}: {:?}",
                    ktx_res.err()
                );
                let ktx = ktx_res.unwrap();
                let hdr = parse_ktx2_header(&ktx).expect("parse encoded ktx2 header");
                assert_eq!((hdr.width, hdr.height), (w, h));
                assert!(hdr.level_count >= 1);

                let ktx_from_png = encode_png_to_ktx2(&png_bytes, fmt, opts)
                    .unwrap_or_else(|e| panic!("png->ktx2 failed {w}x{h} {fmt:?}: {e}"));
                assert_eq!(ktx, ktx_from_png, "determinism mismatch {w}x{h} {fmt:?}");
            }
        }
    }

    // Explicit valid supercompression combinations
    let rgba_4x4 = vec![128u8; 4 * 4 * 4];
    for sc in [
        Supercompression::None,
        Supercompression::Zstd(3),
        Supercompression::Zlib(6),
        Supercompression::BasisLz,
    ] {
        for fmt in formats {
            let mut opts = EncodeOptions::for_role(MapRole::Data);
            opts.supercompression = Some(sc);
            let _ = encode_rgba_to_ktx2(&rgba_4x4, 4, 4, fmt, opts);
        }
    }
}

#[test]
fn bug_repro_ktx2_zlib_level_gt_9_panics_instead_of_returning_err() {
    let rgba_4x4 = vec![128u8; 4 * 4 * 4];
    let mut opts = EncodeOptions::for_role(MapRole::Data);
    opts.supercompression = Some(Supercompression::Zlib(99));
    // Expected: Err(InvalidParameter / TextureError) or clamped compression, NOT a panic in miniz_oxide!
    let res = encode_rgba_to_ktx2(&rgba_4x4, 4, 4, TextureFormat::Ktx2Uastc, opts);
    assert!(res.is_ok() || res.is_err());
}

#[test]
fn probe_ktx2_empty_mismatched_overflow_and_corrupted_png_inputs() {
    let opts = EncodeOptions::for_role(MapRole::Color);

    // 1. Zero dimensions & buffer mismatches
    for fmt in [
        TextureFormat::Ktx2Bc7,
        TextureFormat::Ktx2Uastc,
        TextureFormat::Ktx2Etc1s,
        TextureFormat::Ktx2Rgba8,
    ] {
        assert!(encode_rgba_to_ktx2(&[], 0, 0, fmt, opts).is_err());
        assert!(encode_rgba_to_ktx2(&[], 0, 4, fmt, opts).is_err());
        assert!(encode_rgba_to_ktx2(&[], 4, 0, fmt, opts).is_err());
        assert!(encode_rgba_to_ktx2(&[0u8; 16], 4, 4, fmt, opts).is_err());
        assert!(encode_rgba_to_ktx2(&[], 0x4000_0000, 1, fmt, opts).is_err());
    }

    // 2. Corrupted / empty / truncated PNGs must return Err cleanly, never panic
    assert!(decode_png_to_rgba(&[]).is_err());
    assert!(decode_png_to_rgba(b"\x89PNG\r\n\x1a\n").is_err());
    assert!(decode_png_to_rgba(b"not a png at all").is_err());
    assert!(encode_png_to_ktx2(&[], TextureFormat::Ktx2Bc7, opts).is_err());
    assert!(encode_png_to_ktx2(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR", TextureFormat::Ktx2Uastc, opts).is_err());

    // 3. Corrupted KTX2 header parsing must return Err cleanly
    assert!(parse_ktx2_header(&[]).is_err());
    assert!(parse_ktx2_header(&[0u8; 80]).is_err());
    let mut bad_magic = vec![0u8; 128];
    bad_magic[0..12].copy_from_slice(&KTX2_MAGIC);
    // level_count = 0xFFFF_FFFF should not panic/OOM
    bad_magic[40..44].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    let _ = parse_ktx2_header(&bad_magic);
}
