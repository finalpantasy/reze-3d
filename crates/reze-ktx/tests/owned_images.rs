//! The picture path can transfer a decoded frame to CTT. The raw RGBA path
//! still borrows its input, and both must preserve pixels, roles and mip settings.
use reze_ktx::{
    decode_png_to_rgba, encode_batch_png_to_ktx2, encode_png_to_ktx2, encode_rgba_to_ktx2,
    encode_rgba_to_png, validate_ktx2_container, EncodeOptions, MapRole, Supercompression,
};
use reze_types::TextureFormat;

#[test]
fn mixed_scan_batch_matches_raw_frames_in_input_order() {
    let pixels: Vec<_> = (0u8..35).map(|i| [i, 255 - i, 5 * i, 7 * i]).collect();
    let png = encode_rgba_to_png(pixels.as_flattened(), 7, 5).unwrap();
    let rgb: Vec<_> = pixels.iter().flat_map(|p| p[..3].iter().copied()).collect();
    let jpg = reze_tex::picture::encode_jpeg(5, 7, &rgb).unwrap();
    let jobs = [
        (png.as_slice(), EncodeOptions::for_role(MapRole::Color)),
        (
            jpg.as_slice(),
            EncodeOptions {
                generate_mipmaps: false,
                supercompression: Some(Supercompression::None),
                ..EncodeOptions::for_role(MapRole::Normal)
            },
        ),
        (
            png.as_slice(),
            EncodeOptions {
                supercompression: Some(Supercompression::Zlib(6)),
                ..EncodeOptions::for_role(MapRole::Data)
            },
        ),
    ];
    for format in [TextureFormat::Ktx2Rgba8, TextureFormat::Ktx2Bc7] {
        let packed = encode_batch_png_to_ktx2(&jobs, format).unwrap();
        assert_eq!(packed.len(), jobs.len());
        for ((image, opts), actual) in jobs.iter().copied().zip(packed) {
            let (w, h, rgba) = decode_png_to_rgba(image).unwrap();
            let expected = encode_rgba_to_ktx2(&rgba, w, h, format, opts).unwrap();
            assert_eq!(actual, expected);
            validate_ktx2_container(&actual).unwrap();
        }
    }
}

#[test]
fn borrowed_and_decoded_alpha_images_match_for_basis() {
    let px: Vec<_> = (0u8..64).map(|i| [3 * i, 0, i, 255 - i]).collect();
    let image = encode_rgba_to_png(px.as_flattened(), 8, 8).unwrap();
    for format in [TextureFormat::Ktx2Etc1s, TextureFormat::Ktx2Uastc] {
        let opts = EncodeOptions::default();
        let expected = encode_rgba_to_ktx2(px.as_flattened(), 8, 8, format, opts).unwrap();
        assert_eq!(encode_png_to_ktx2(&image, format, opts).unwrap(), expected);
    }
}
