use reze_export::{pack_glb_ktx2, pack_glb_ktx2_smaller};
use reze_ktx::{
    encode_rgba_to_ktx2, encode_rgba_to_png, parse_ktx2_header, EncodeOptions, MapRole, KTX2_MAGIC,
};
use reze_types::TextureFormat;
use serde_json::{json, Value};

fn glb_with_images(images: &[(&[u8], &str)], textures: Value, materials: Value) -> Vec<u8> {
    let mut bin = Vec::new();
    let mut bvs = Vec::new();
    let mut imgs = Vec::new();
    for &(bytes, mime) in images {
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let off = bin.len();
        bin.extend_from_slice(bytes);
        let bvi = bvs.len();
        bvs.push(json!({"buffer": 0, "byteOffset": off, "byteLength": bytes.len()}));
        imgs.push(json!({"bufferView": bvi, "mimeType": mime}));
    }
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let root = json!({
        "asset": {"version": "2.0"},
        "extensionsUsed": ["KHR_texture_basisu"],
        "buffers": [{"byteLength": bin.len()}],
        "bufferViews": bvs,
        "images": imgs,
        "textures": textures,
        "materials": materials,
    });
    let mut j = serde_json::to_vec(&root).unwrap();
    j.resize(j.len().next_multiple_of(4), b' ');
    let mut out = Vec::with_capacity(28 + j.len() + bin.len());
    for word in [
        0x4654_6C67u32,
        2,
        (28 + j.len() + bin.len()) as u32,
        j.len() as u32,
        0x4E4F_534A,
    ] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.extend_from_slice(&j);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
    out.extend_from_slice(&bin);
    out
}

fn valid_ktx2(fmt: TextureFormat, role: MapRole) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(16 * 16 * 4);
    for i in 0..(16 * 16) {
        rgba.extend_from_slice(&[((i * 37) & 0xFF) as u8, ((i * 73) & 0xFF) as u8, 140, 255]);
    }
    encode_rgba_to_ktx2(&rgba, 16, 16, fmt, EncodeOptions::for_role(role)).unwrap()
}

fn valid_png() -> Vec<u8> {
    let mut rgba = Vec::with_capacity(16 * 16 * 4);
    for i in 0..(16 * 16) {
        rgba.extend_from_slice(&[((i * 53) & 0xFF) as u8, 128, 200, 255]);
    }
    encode_rgba_to_png(&rgba, 16, 16).unwrap()
}

fn assert_pack_rejects(label: &str, bad_ktx: &[u8]) {
    let single_glb = glb_with_images(
        &[(bad_ktx, "image/ktx2")],
        json!([{"source": 0, "extensions": {"KHR_texture_basisu": {"source": 0}}}]),
        json!([{"occlusionTexture": {"index": 0}}]),
    );
    for fmt in [
        TextureFormat::Ktx2Bc7,
        TextureFormat::Ktx2Uastc,
        TextureFormat::Ktx2Etc1s,
        TextureFormat::Ktx2Rgba8,
    ] {
        assert!(
            pack_glb_ktx2(&single_glb, fmt, true).is_err(),
            "explicit pack_glb_ktx2 ({fmt:?}) must reject {label}"
        );
    }
    assert!(
        pack_glb_ktx2_smaller(&single_glb).is_err(),
        "default pack_glb_ktx2_smaller must reject {label}"
    );

    // Also test when mixed alongside a valid PNG (so pack cannot take the canonical-KTX2 early return)
    let png = valid_png();
    let mixed_glb = glb_with_images(
        &[(&png, "image/png"), (bad_ktx, "image/ktx2")],
        json!([
            {"source": 0},
            {"source": 1, "extensions": {"KHR_texture_basisu": {"source": 1}}}
        ]),
        json!([{
            "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}},
            "occlusionTexture": {"index": 1}
        }]),
    );
    assert!(
        pack_glb_ktx2(&mixed_glb, TextureFormat::Ktx2Bc7, true).is_err(),
        "mixed PNG + bad KTX2 must fail explicit pack for {label}"
    );
    assert!(
        pack_glb_ktx2_smaller(&mixed_glb).is_err(),
        "mixed PNG + bad KTX2 must fail default pack_smaller for {label}"
    );
}

#[test]
fn pack_rejects_12_byte_magic_only_ktx2() {
    assert_pack_rejects("12-byte magic-only KTX2", &KTX2_MAGIC);
}

#[test]
fn pack_rejects_79_byte_truncated_ktx2_header() {
    let good = valid_ktx2(TextureFormat::Ktx2Bc7, MapRole::Data);
    assert_pack_rejects("79-byte truncated header", &good[..79]);
}

#[test]
fn pack_rejects_out_of_bounds_and_zero_length_ktx2_levels_and_sections() {
    let good = valid_ktx2(TextureFormat::Ktx2Bc7, MapRole::Data);

    let mut oob_offset = good.clone();
    oob_offset[80..88].copy_from_slice(&(good.len() as u64 + 16).to_le_bytes());
    assert_pack_rejects("out-of-bounds level byteOffset", &oob_offset);

    let mut overflow_offset = good.clone();
    overflow_offset[80..88].copy_from_slice(&u64::MAX.to_le_bytes());
    assert_pack_rejects("u64::MAX level byteOffset", &overflow_offset);

    let mut zero_len = good.clone();
    zero_len[88..96].copy_from_slice(&0u64.to_le_bytes());
    assert_pack_rejects("zero-length level payload", &zero_len);

    let mut overlap = good.clone();
    let lvl1_off = u64::from_le_bytes(good[104..112].try_into().unwrap());
    overlap[80..88].copy_from_slice(&lvl1_off.to_le_bytes());
    assert_pack_rejects("overlapping mip level ranges", &overlap);

    let mut bad_dfd = good.clone();
    bad_dfd[52..56].copy_from_slice(&(good.len() as u32).to_le_bytes());
    assert_pack_rejects("out-of-bounds DFD", &bad_dfd);

    let mut bad_sgd = good;
    bad_sgd[64..72].copy_from_slice(&80u64.to_le_bytes());
    bad_sgd[72..80].copy_from_slice(&999_999u64.to_le_bytes());
    assert_pack_rejects("out-of-bounds SGD", &bad_sgd);
}

#[test]
fn pack_rejects_zero_dimension_and_zero_level_ktx2() {
    let good = valid_ktx2(TextureFormat::Ktx2Bc7, MapRole::Data);

    let mut zero_w = good.clone();
    zero_w[20..24].copy_from_slice(&0u32.to_le_bytes());
    assert_pack_rejects("zero pixelWidth", &zero_w);

    let mut zero_h = good.clone();
    zero_h[24..28].copy_from_slice(&0u32.to_le_bytes());
    assert_pack_rejects("zero pixelHeight", &zero_h);

    let mut zero_lvl = good;
    zero_lvl[40..44].copy_from_slice(&0u32.to_le_bytes());
    assert_pack_rejects("zero levelCount", &zero_lvl);
}

#[test]
fn pack_accepts_valid_ktx2_positive_controls_and_preserves_payload_exact() {
    let png = valid_png();
    for fmt in [
        TextureFormat::Ktx2Bc7,
        TextureFormat::Ktx2Uastc,
        TextureFormat::Ktx2Etc1s,
        TextureFormat::Ktx2Rgba8,
    ] {
        let ktx = valid_ktx2(fmt, MapRole::Data);
        let standalone = glb_with_images(
            &[(&ktx, "image/ktx2")],
            json!([{"source": 0, "extensions": {"KHR_texture_basisu": {"source": 0}}}]),
            json!([{"occlusionTexture": {"index": 0}}]),
        );
        let repacked = pack_glb_ktx2(&standalone, fmt, true).expect("valid standalone KTX2 must pass");
        assert_eq!(repacked, standalone, "valid canonical KTX2 GLB must pass idempotently");
        let (smaller_out, note) = pack_glb_ktx2_smaller(&standalone).expect("valid standalone KTX2 smaller");
        assert_eq!((smaller_out, note.packed, note.kept), (standalone, 0, 0));

        // Mixed GLB: valid PNG Color + valid pre-existing KTX2 Data
        let mixed = glb_with_images(
            &[(&png, "image/png"), (&ktx, "image/ktx2")],
            json!([
                {"source": 0},
                {"source": 1, "extensions": {"KHR_texture_basisu": {"source": 1}}}
            ]),
            json!([{
                "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}},
                "occlusionTexture": {"index": 1}
            }]),
        );
        let mixed_packed = pack_glb_ktx2(&mixed, fmt, true).expect("mixed valid PNG + valid KTX2 must pass");
        let jlen = u32::from_le_bytes(mixed_packed[12..16].try_into().unwrap()) as usize;
        let root: Value = serde_json::from_slice(&mixed_packed[20..20 + jlen]).unwrap();
        let bin = &mixed_packed[28 + jlen..];
        for ii in 0..2 {
            let bvi = root["images"][ii]["bufferView"].as_u64().unwrap() as usize;
            let off = root["bufferViews"][bvi]["byteOffset"].as_u64().unwrap_or(0) as usize;
            let len = root["bufferViews"][bvi]["byteLength"].as_u64().unwrap() as usize;
            assert!(parse_ktx2_header(&bin[off..off + len]).is_ok());
            if ii == 1 {
                assert_eq!(&bin[off..off + len], ktx.as_slice(), "pre-existing valid KTX2 payload must stay byte-exact");
            }
        }
    }
}
