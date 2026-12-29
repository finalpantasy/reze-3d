//! A valid byte range is not enough when its declared decoded size cannot
//! represent the pixels (or blocks) of this mip.
use reze_ktx::{
    encode_rgba_to_ktx2, validate_ktx2_container, EncodeOptions, MapRole, Supercompression,
};
use reze_types::TextureFormat;

fn image(w: u32, h: u32, format: TextureFormat, opts: EncodeOptions) -> Vec<u8> {
    let pixels = vec![151; (w * h * 4) as usize];
    encode_rgba_to_ktx2(&pixels, w, h, format, opts).unwrap()
}

fn set_size(bytes: &mut [u8], mip: usize, size: u64, raw: bool) {
    let base = 80 + mip * 24;
    if raw {
        // The two fields must agree for raw data. A disagreement already failed.
        bytes[base + 8..base + 16].copy_from_slice(&size.to_le_bytes());
    }
    bytes[base + 16..base + 24].copy_from_slice(&size.to_le_bytes());
}

fn reject(bytes: &[u8], mip: usize) {
    let error = validate_ktx2_container(bytes).unwrap_err().to_string();
    assert!(error.contains(&format!("mip {mip}")), "{error}");
}

#[test]
fn odd_dimensions_and_sub_block_mips_must_have_the_right_length() {
    for (format, sizes) in [
        (TextureFormat::Ktx2Bc7, [96, 32, 16, 16]),
        (TextureFormat::Ktx2Rgba8, [308, 60, 8, 4]),
    ] {
        for role in [MapRole::Color, MapRole::Normal] {
            for sc in [
                Supercompression::None,
                Supercompression::Zstd(3),
                Supercompression::Zlib(6),
            ] {
                let opts = EncodeOptions {
                    supercompression: Some(sc),
                    ..EncodeOptions::for_role(role)
                };
                let valid = image(11, 7, format, opts);
                assert_eq!(validate_ktx2_container(&valid).unwrap().level_count, 4);
                for (i, n) in sizes.into_iter().enumerate() {
                    let mut bad = valid.clone();
                    set_size(&mut bad, i, n - 1, sc == Supercompression::None);
                    reject(&bad, i);
                    if sc != Supercompression::None {
                        set_size(&mut bad, i, n + 1, false);
                        reject(&bad, i);
                    }
                }
            }
        }
    }
}

#[test]
fn basis_uastc_counts_blocks_but_basis_lz_requires_zero() {
    for (format, wrong) in [
        (TextureFormat::Ktx2Uastc, 32),
        (TextureFormat::Ktx2Etc1s, 16),
    ] {
        let mut data = image(8, 8, format, EncodeOptions::default());
        validate_ktx2_container(&data).unwrap();
        set_size(&mut data, 1, wrong, false);
        reject(&data, 1);
    }
}

#[test]
fn cube_array_counts_every_face_and_layer() {
    // A single mip of 12 square images can also represent two cubes.
    let opts = EncodeOptions {
        generate_mipmaps: false,
        supercompression: Some(Supercompression::None),
        ..EncodeOptions::default()
    };
    let mut data = image(4, 48, TextureFormat::Ktx2Bc7, opts);
    data[24..28].copy_from_slice(&4u32.to_le_bytes());
    data[32..36].copy_from_slice(&2u32.to_le_bytes());
    data[36..40].copy_from_slice(&6u32.to_le_bytes());
    validate_ktx2_container(&data).unwrap();
    data[32..36].copy_from_slice(&1u32.to_le_bytes());
    reject(&data, 0);
}

#[test]
fn depth_shrinks_with_the_mip_but_never_below_one() {
    let opts = EncodeOptions {
        supercompression: Some(Supercompression::None),
        ..EncodeOptions::default()
    };
    let mut data = image(4, 4, TextureFormat::Ktx2Rgba8, opts);
    // 4x4x3, 2x2x1, 1x1x1. Mip zero is stored last.
    data[28..32].copy_from_slice(&3u32.to_le_bytes());
    data.resize(data.len() + 128, 151);
    set_size(&mut data, 0, 192, true);
    validate_ktx2_container(&data).unwrap();
    data[28..32].copy_from_slice(&4u32.to_le_bytes());
    data.resize(data.len() + 64, 151);
    set_size(&mut data, 0, 256, true);
    reject(&data, 1);
}

#[test]
fn impossible_sizes_fail_without_wrapping_or_allocating_the_declared_pixels() {
    let mut data = image(4, 4, TextureFormat::Ktx2Rgba8, EncodeOptions::default());
    data[20..28].fill(255);
    reject(&data, 0);
}
