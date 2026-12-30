use reze_types::ImportedImage;
use std::io::Write;

fn rgba16(width: u32, height: u32) -> Vec<u8> {
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Sixteen);
        encoder.set_deflate_compression(png::DeflateCompression::Level(1));
        encoder.set_filter(png::Filter::NoFilter);
        let mut writer = encoder.write_header().unwrap();
        let mut stream = writer.stream_writer().unwrap();
        let mut row = [0x13, 0xab, 0x3f, 0xcc, 0x08, 0x41, 0xff, 0xff].repeat(width as usize);
        for y in 0..height {
            row[..2].copy_from_slice(&(y as u16).to_be_bytes());
            stream.write_all(&row).unwrap();
        }
        stream.finish().unwrap();
        writer.finish().unwrap();
    }
    png
}

fn read(bytes: Vec<u8>) -> Result<ImportedImage, String> {
    ImportedImage::new("image/png".into(), bytes)
}

#[test]
fn validate_every_row_and_the_trailer_without_changing_the_encoded_bytes() {
    let source = rgba16(16384, 3);
    let accepted = read(source.clone()).unwrap();
    assert_eq!(accepted.bytes.as_ref(), source);
    accepted.validate().unwrap();

    // Swap in a valid header claiming another row. The IDAT and IEND
    // chunks are complete, but decoding every expected row must fail.
    let mut short = source.clone();
    short[..33].copy_from_slice(&rgba16(16384, 4)[..33]);
    assert!(read(short).is_err());

    let mut bad_tail = source.clone();
    *bad_tail.last_mut().unwrap() ^= 1;
    assert!(read(bad_tail).is_err());
    let mut trailing = source;
    trailing.push(0);
    assert!(read(trailing).is_err());
    assert!(read(rgba16(16385, 1)).is_err());
}

fn declared_rgba16(width: u32, height: u32) -> Vec<u8> {
    let mut source = rgba16(1, 1);
    let mut head = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut head, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Sixteen);
        encoder.write_header().unwrap();
    }
    source[..33].copy_from_slice(&head[..33]);
    source
}

#[test]
fn bound_total_decode_work_and_still_require_complete_rows() {
    // The compressed body holds just one pixel in both cases.
    let message = read(declared_rgba16(16384, 8192)).unwrap_err();
    assert!(message.contains("malformed imported PNG"), "{message}");
    let message = read(declared_rgba16(16384, 8193)).unwrap_err();
    assert!(message.contains("exceeds 1 GiB"), "{message}");
}

#[test]
#[ignore = "stream 512 MiB of 16-bit pixels without allocating the full image"]
fn admit_native_8k_rgba16_and_preserve_the_original_png() {
    let source = rgba16(8192, 8192);
    let image = read(source.clone()).unwrap();
    assert_eq!(image.bytes.as_ref(), source);
    image.validate().unwrap();
}

#[test]
fn a_valid_first_frame_does_not_admit_an_animated_texture() {
    let mut source = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut source, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_animated(2, 0).unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[255, 0, 0, 255]).unwrap();
        writer.write_image_data(&[0, 0, 255, 255]).unwrap();
        writer.finish().unwrap();
    }
    let message = read(source).unwrap_err();
    assert!(message.contains("animated PNG"), "{message}");
}
