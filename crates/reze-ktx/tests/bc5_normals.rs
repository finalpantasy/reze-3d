use reze_ktx::{decode_ktx2_level_rgba, encode_normal_to_bc5, parse_ktx2_header};

#[test]
fn a_bc5_normal_picture_keeps_x_and_y_and_its_small_sizes_stay_length_one() {
    // columns lean 37 degrees to +x, then stand straight, in turn
    let lean = |i: u32| if i % 2 == 0 { [204, 128, 230, 255] } else { [128, 128, 255, 255] };
    let picture: Vec<u8> = (0..32 * 32).flat_map(|i| lean(i % 32)).collect();
    let packed = encode_normal_to_bc5(&picture, 32, 32).unwrap();
    let head = parse_ktx2_header(&packed).unwrap();
    assert_eq!((head.vk_format, head.width, head.height, head.level_count), (141, 32, 32, 6));
    let (_, _, full) = decode_ktx2_level_rgba(&packed, 0).unwrap();
    for (a, b) in full.chunks_exact(4).zip(picture.chunks_exact(4)) {
        assert!(a[0].abs_diff(b[0]) <= 1 && a[1].abs_diff(b[1]) <= 1, "{a:?} {b:?}");
    }
    // the mean of the two leans is (0.3, 0, 0.9), which is 0.316 once it is length one: 168, not 166
    for level in 1..6 {
        let (_, _, small) = decode_ktx2_level_rgba(&packed, level).unwrap();
        assert!(small.chunks_exact(4).all(|p| (167..=169).contains(&p[0]) && p[1].abs_diff(128) <= 1), "{level}: {:?}", &small[..4]);
    }
    assert!(encode_normal_to_bc5(&picture, 32, 31).is_err());
}
