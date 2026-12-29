use reze_ktx::{
    encode_rgba_to_ktx2, parse_ktx2_header, EncodeOptions, MapRole, Supercompression, KTX2_MAGIC,
};
use reze_types::TextureFormat;

fn sample_valid_ktx2(fmt: TextureFormat, role: MapRole) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16u32 {
        for x in 0..16u32 {
            rgba.extend_from_slice(&[(x * 17) as u8, (y * 17) as u8, 128, 255]);
        }
    }
    encode_rgba_to_ktx2(&rgba, 16, 16, fmt, EncodeOptions::for_role(role)).unwrap()
}

#[test]
fn parse_ktx2_header_rejects_magic_only_truncated_zero_dim_oob_and_overlapping_containers() {
    // 1. 12-byte magic-only KTX2
    assert!(
        parse_ktx2_header(&KTX2_MAGIC).is_err(),
        "12-byte magic-only KTX2 must fail"
    );

    let valid = sample_valid_ktx2(TextureFormat::Ktx2Bc7, MapRole::Data);

    // 2. 79-byte truncated header
    assert!(
        parse_ktx2_header(&valid[..79]).is_err(),
        "79-byte truncated KTX2 header must fail"
    );

    // 3. Zero dimensions (width = 0, height = 0, both = 0)
    for (w, h) in [(0u32, 16u32), (16, 0), (0, 0)] {
        let mut zero_dim = valid.clone();
        zero_dim[20..24].copy_from_slice(&w.to_le_bytes());
        zero_dim[24..28].copy_from_slice(&h.to_le_bytes());
        assert!(
            parse_ktx2_header(&zero_dim).is_err(),
            "zero-dimension KTX2 ({w}x{h}) must fail"
        );
    }

    // 4. levelCount == 0 and excessive levelCount
    for bad_levels in [0u32, 99, u32::MAX] {
        let mut bad_lvl = valid.clone();
        bad_lvl[40..44].copy_from_slice(&bad_levels.to_le_bytes());
        assert!(
            parse_ktx2_header(&bad_lvl).is_err(),
            "invalid levelCount {bad_levels} must fail"
        );
    }

    // 5. Truncated inside level index table (80 + 5 * 24 = 200)
    assert!(
        parse_ktx2_header(&valid[..96]).is_err(),
        "truncated level index table must fail"
    );

    // 6. Out-of-bounds level byteOffset and byteLength, and zero byteLength
    for (off, len) in [
        (u64::MAX, 16u64),
        (valid.len() as u64, 16),
        ((valid.len() - 4) as u64, 8),
        (240, 0),
    ] {
        let mut bad_mip = valid.clone();
        bad_mip[80..88].copy_from_slice(&off.to_le_bytes());
        bad_mip[88..96].copy_from_slice(&len.to_le_bytes());
        assert!(
            parse_ktx2_header(&bad_mip).is_err(),
            "invalid mip0 range off={off} len={len} must fail"
        );
    }

    // 7. Overlapping mip levels (level 0 pointing to the exact same offset as level 1)
    let mut overlap_mips = valid.clone();
    let lvl1_off = u64::from_le_bytes(valid[104..112].try_into().unwrap());
    overlap_mips[80..88].copy_from_slice(&lvl1_off.to_le_bytes());
    assert!(
        parse_ktx2_header(&overlap_mips).is_err(),
        "overlapping mip level byte ranges must fail"
    );

    // 8. Out-of-bounds DFD and SGD byte ranges
    let mut bad_dfd = valid.clone();
    bad_dfd[52..56].copy_from_slice(&(valid.len() as u32).to_le_bytes());
    assert!(
        parse_ktx2_header(&bad_dfd).is_err(),
        "out-of-bounds DFD range must fail"
    );

    let mut bad_sgd = valid.clone();
    bad_sgd[64..72].copy_from_slice(&(valid.len() as u64 - 2).to_le_bytes());
    bad_sgd[72..80].copy_from_slice(&64u64.to_le_bytes());
    assert!(
        parse_ktx2_header(&bad_sgd).is_err(),
        "out-of-bounds SGD range must fail"
    );

    // 9. Unknown vkFormat and vkFormat == 0 with non-Basis DFD colorModel
    let mut unknown_vk = valid.clone();
    unknown_vk[12..16].copy_from_slice(&999_999u32.to_le_bytes());
    assert!(
        parse_ktx2_header(&unknown_vk).is_err(),
        "unknown vkFormat must fail"
    );

    let mut undefined_vk_non_basis = valid.clone();
    undefined_vk_non_basis[12..16].copy_from_slice(&0u32.to_le_bytes());
    assert!(
        parse_ktx2_header(&undefined_vk_non_basis).is_err(),
        "vkFormat=0 with non-Basis DFD colorModel must fail"
    );
}

#[test]
fn valid_ktx2_positive_controls_pass_across_all_formats_and_supercompressions() {
    for fmt in [
        TextureFormat::Ktx2Bc7,
        TextureFormat::Ktx2Uastc,
        TextureFormat::Ktx2Etc1s,
        TextureFormat::Ktx2Rgba8,
    ] {
        for role in [MapRole::Color, MapRole::Normal, MapRole::Data] {
            let ktx = sample_valid_ktx2(fmt, role);
            let info = parse_ktx2_header(&ktx).expect("valid KTX2 must pass");
            assert_eq!((info.width, info.height, info.level_count), (16, 16, 5));
        }
    }

    let rgba_4x4 = vec![180u8; 4 * 4 * 4];
    for sc in [
        Supercompression::None,
        Supercompression::Zstd(3),
        Supercompression::Zlib(6),
    ] {
        let ktx = encode_rgba_to_ktx2(
            &rgba_4x4,
            4,
            4,
            TextureFormat::Ktx2Bc7,
            EncodeOptions {
                supercompression: Some(sc),
                ..EncodeOptions::for_role(MapRole::Color)
            },
        )
        .unwrap();
        assert!(parse_ktx2_header(&ktx).is_ok(), "valid {sc:?} BC7 KTX2 must pass");
    }
}
