//! Check pixels after shipping and decoding real PNGs.
use reze_ktx::{decode_png_to_rgba, MapRole};
use reze_ship::texture::{encode, Image};

fn shipped(width: u32, height: u32, rgba: Vec<u8>, size: (u32, u32), role: MapRole) -> Vec<u8> {
    let img = Image {
        index: 0,
        width,
        height,
        rgba,
        jpeg: None,
        role,
        size,
        density: 0.,
    };
    let levels = encode(&[img], 1, "png", "", 1).unwrap();
    let (w, h, pixels) = decode_png_to_rgba(&levels[0][0]).unwrap();
    assert_eq!((w, h), size);
    pixels
}

#[test]
fn base_color_shrinks_in_linear_light_but_alpha_and_packed_data_do_not_use_srgb() {
    let src = [[0, 255, 30, 0], [255, 0, 30, 255]].concat();
    let color = shipped(2, 1, src.clone(), (1, 1), MapRole::Color);
    let data = shipped(2, 1, src, (1, 1), MapRole::Data);
    assert_eq!(data, [128, 128, 30, 128]);
    assert_eq!(color, [188, 188, 30, 128]);
}

#[test]
fn the_center_column_of_a_three_texel_map_contributes_half_its_width_to_each_side() {
    let src = [[0, 255, 0, 255], [255, 0, 0, 255], [255, 0, 0, 255]].concat();
    let expected = [85, 170, 0, 255, 255, 0, 0, 255];
    assert_eq!(shipped(3, 1, src.clone(), (2, 1), MapRole::Data), expected);
    assert_eq!(shipped(1, 3, src, (1, 2), MapRole::Data), expected);
}

#[test]
fn opposite_normals_have_no_preferred_direction() {
    let src = [[255, 127, 127, 255], [0, 128, 128, 255]].concat();
    assert_eq!(
        shipped(2, 1, src, (1, 1), MapRole::Normal),
        [128, 128, 255, 255]
    );
}

#[test]
#[ignore = "8192 square RGBA source, 256 MiB"]
fn white_8k_texture_stays_opaque_white_at_the_smallest_lod() {
    assert_eq!(
        shipped(
            8192,
            8192,
            vec![255; 8192 * 8192 * 4],
            (1, 1),
            MapRole::Data
        ),
        [255; 4]
    );
}

#[test]
fn all_color_pairs_match_the_transfer_function_and_keep_alpha_linear() {
    let decode = |byte: u8| {
        let x = byte as f64 / 255.;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    let encode = |x: f64| {
        let c = if x <= 0.0031308 {
            12.92 * x
        } else {
            1.055 * x.powf(1. / 2.4) - 0.055
        };
        (c * 255.).round() as u8
    };
    let mut src = Vec::new();
    let mut square = Vec::new();
    let mut expected = Vec::new();
    for a in 0..=255u8 {
        let start = src.len();
        for b in 0..=255u8 {
            src.extend([a, b, a, a, b, a, a, b]);
            let color = encode((decode(a) + decode(b)) * 0.5);
            expected.extend([color, color, a, ((a as u16 + b as u16 + 1) / 2) as u8]);
        }
        square.extend_from_slice(&src[start..]);
        square.extend_from_slice(&src[start..]);
    }
    let rows = shipped(512, 256, src, (256, 256), MapRole::Color);
    let both = shipped(512, 512, square, (256, 256), MapRole::Color);
    assert_eq!(rows.len(), expected.len());
    for (i, ((a, b), e)) in rows.iter().zip(&both).zip(&expected).enumerate() {
        assert_eq!(a, b, "axis reduction differs at {i}");
        if i % 4 >= 2 {
            assert_eq!(a, e, "constant and alpha channels must be exact at {i}");
        } else {
            assert!(a.abs_diff(*e) <= 1, "{a} vs {e} at {i}");
        }
    }
}

#[test]
fn a_partial_two_axis_footprint_uses_area_instead_of_counting_overlapping_pixels_twice() {
    let pixels: Vec<u8> = (0..15)
        .flat_map(|i| [i * 15, 0, 255, 255 - i * 15])
        .collect();
    let actual = shipped(5, 3, pixels.clone(), (4, 2), MapRole::Data);
    // A 20x6 lattice divides exactly into source and destination cells.
    for y in 0..2 {
        for x in 0..4 {
            let mut sums = [0u32; 4];
            for dy in 0..3 {
                for dx in 0..5 {
                    let i = (3 * y + dy) / 2 * 5 + (5 * x + dx) / 4;
                    for j in 0..4 {
                        sums[j] += pixels[4 * i + j] as u32;
                    }
                }
            }
            let off = 4 * (4 * y + x);
            assert_eq!(actual[off..off + 4], sums.map(|s| ((s + 7) / 15) as u8));
        }
    }
}
