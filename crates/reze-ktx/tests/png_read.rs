//! Check the pixels that enter KTX compression, including rows with padding bits.
use png::{BitDepth::*, ColorType::*};
use reze_ktx::{decode_png_to_rgba, encode_png_to_ktx2, encode_rgba_to_ktx2, EncodeOptions};
use reze_types::TextureFormat;

fn image(
    size: [u32; 2],
    color: png::ColorType,
    depth: png::BitDepth,
    data: &[u8],
    trns: Option<&[u8]>,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, size[0], size[1]);
    encoder.set_color(color);
    encoder.set_depth(depth);
    if color == Indexed {
        encoder.set_palette(&[1, 2, 3, 7, 9, 11, 13, 15, 17][..]);
    }
    if let Some(t) = trns {
        encoder.set_trns(t);
    }
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(data).unwrap();
    writer.finish().unwrap();
    bytes
}

fn check(bytes: &[u8], w: u32, h: u32, expected: &[[u8; 4]]) {
    let (width, height, rgba) = decode_png_to_rgba(bytes).unwrap();
    assert_eq!((width, height), (w, h));
    assert_eq!(rgba.len(), w as usize * h as usize * 4);
    assert_eq!(rgba, expected.as_flattened());
}

#[test]
fn rgba_keeps_hidden_color_and_partial_alpha() {
    let px = [[1, 2, 3, 0], [4, 5, 6, 127], [42, 0, 17, 255]];
    let png = image([1, 3], Rgba, Eight, px.as_flattened(), None);
    check(&png, 1, 3, &px);
}

#[test]
fn rgb_uses_opaque_alpha_except_for_an_exact_color_key() {
    let rgb = &[1, 2, 3, 1, 2, 4];
    for key in [None, Some(&[0, 1, 0, 2, 0, 3][..])] {
        let png = image([2, 1], Rgb, Eight, rgb, key);
        let a = if key.is_some() { 0 } else { 255 };
        check(&png, 2, 1, &[[1, 2, 3, a], [1, 2, 4, 255]]);
    }
}

#[test]
fn grayscale_and_alpha_maps_are_not_premultiplied() {
    let gray = image([2, 1], Grayscale, Eight, &[19, 250], None);
    check(&gray, 2, 1, &[[19, 19, 19, 255], [250, 250, 250, 255]]);
    let ga = image([2, 1], GrayscaleAlpha, Eight, &[88, 0, 51, 7], None);
    check(&ga, 2, 1, &[[88, 88, 88, 0], [51, 51, 51, 7]]);
}

#[test]
fn low_bit_rows_skip_padding_and_expand_gray_to_eight_bits() {
    for (depth, raw, mid) in [
        (One, [0b0101_1111, 0b1011_1111], 255),
        (Two, [0b0001_0011, 0b1100_1111], 85),
    ] {
        let png = image([3, 2], Grayscale, depth, &raw, None);
        check(
            &png,
            3,
            2,
            &[0, mid, 0, 255, 0, 255].map(|v| [v, v, v, 255]),
        );
    }
    let key = image([3, 1], Grayscale, Four, &[0x07, 0xff], Some(&[0, 7]));
    check(&key, 3, 1, &[[0, 0, 0, 255], [119, 119, 119, 0], [255; 4]]);
}

#[test]
fn palette_uses_opaque_defaults_for_missing_transparency_entries() {
    for alpha in [None, Some(&[0, 128][..])] {
        let png = image([3, 1], Indexed, Two, &[0b0001_1011], alpha);
        let [a, b] = if alpha.is_some() {
            [0, 128]
        } else {
            [255, 255]
        };
        check(
            &png,
            3,
            1,
            &[[1, 2, 3, a], [7, 9, 11, b], [13, 15, 17, 255]],
        );
    }
}

#[test]
fn sixteen_bit_channels_keep_the_high_byte_and_compare_full_keys() {
    let raw = &[0x11, 9, 0x22, 8, 0x33, 7, 0x44, 6];
    for (color, expected) in [
        (Grayscale, [17, 17, 17, 255]),
        (GrayscaleAlpha, [17, 17, 17, 34]),
        (Rgb, [17, 34, 51, 255]),
        (Rgba, [17, 34, 51, 68]),
    ] {
        let png = image([1, 1], color, Sixteen, &raw[..2 * color.samples()], None);
        check(&png, 1, 1, &[expected]);
    }
    let gray = image([2, 1], Grayscale, Sixteen, &[31, 2, 31, 3], Some(&[31, 2]));
    check(&gray, 2, 1, &[[31, 31, 31, 0], [31, 31, 31, 255]]);
}

#[test]
fn corrupt_frames_and_incomplete_headers_return_errors() {
    let data = image([1, 1], Rgba, Eight, &[1, 2, 3, 4], None);
    let idat = data.windows(4).position(|s| s == b"IDAT").unwrap();
    for n in [0, 2, 8, idat + 5] {
        assert!(decode_png_to_rgba(&data[..n]).is_err());
    }
    let mut broken = data;
    broken[idat + 4] = 0;
    assert!(decode_png_to_rgba(&broken).is_err());
}

#[test]
fn jpeg_scans_still_use_picture_decode() {
    let jpg = reze_tex::picture::encode_jpeg(2, 1, &[0, 23, 41, 255, 120, 13]).unwrap();
    let reference = reze_tex::picture::Picture::decode(&jpg, "reference").unwrap();
    check(&jpg, 2, 1, &reference.rgba);
    assert!(decode_png_to_rgba(&[0xff, 0xd8]).is_err());
}

#[test]
fn packing_png_matches_packing_the_expected_pixels() {
    let px: Vec<[u8; 4]> = (0..35).map(|v| [v, v, v, 255 - v]).collect();
    let ga: Vec<_> = px.iter().flat_map(|p| [p[0], p[3]]).collect();
    let png = image([7, 5], GrayscaleAlpha, Eight, &ga, None);
    for format in [TextureFormat::Ktx2Rgba8, TextureFormat::Ktx2Bc7] {
        let options = EncodeOptions::default();
        let expected = encode_rgba_to_ktx2(px.as_flattened(), 7, 5, format, options).unwrap();
        assert_eq!(encode_png_to_ktx2(&png, format, options).unwrap(), expected);
    }
}

#[test]
fn adam7_passes_land_in_their_display_rows() {
    use flate2::{write::ZlibEncoder, Compression};
    use std::io::Write;

    // A 3x3 gray image uses passes 1, 4, 5, 6 and 7. Each row starts with filter 0.
    let mut z = ZlibEncoder::new(Vec::new(), Compression::fast());
    z.write_all(&[0, 1, 0, 3, 0, 7, 9, 0, 2, 0, 8, 0, 4, 5, 6])
        .unwrap();
    let mut info = png::Info::with_size(3, 3);
    info.interlaced = true;
    info.color_type = Grayscale;
    info.bit_depth = Eight;
    let mut bytes = Vec::new();
    let encoder = png::Encoder::with_info(&mut bytes, info).unwrap();
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_chunk(png::chunk::IDAT, &z.finish().unwrap())
        .unwrap();
    writer.finish().unwrap();
    check(
        &bytes,
        3,
        3,
        &[1, 2, 3, 4, 5, 6, 7, 8, 9].map(|g| [g, g, g, 255]),
    );
}

#[test]
fn animated_png_returns_only_the_default_image() {
    for separate in [false, true] {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
        encoder.set_color(Rgb);
        encoder.set_depth(Eight);
        encoder
            .set_animated(if separate { 1 } else { 2 }, 0)
            .unwrap();
        encoder.set_sep_def_img(separate).unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[1, 2, 3, 4, 5, 6]).unwrap();
        writer.set_frame_dimension(1, 1).unwrap();
        writer.set_frame_position(1, 0).unwrap();
        writer.write_image_data(&[7, 8, 9]).unwrap();
        writer.finish().unwrap();
        check(&bytes, 2, 1, &[[1, 2, 3, 255], [4, 5, 6, 255]]);
    }
}

#[test]
fn rgb_rows_still_check_the_end_of_image_data() {
    let mut data = image([2, 2], Rgb, Eight, &[6; 12], None);
    let idat = data.windows(4).position(|s| s == b"IDAT").unwrap();
    let len = u32::from_be_bytes(data[idat - 4..idat].try_into().unwrap()) as usize;
    data[idat + 4 + len] ^= 1; // first byte of the IDAT CRC
    assert!(decode_png_to_rgba(&data).is_err());
}
