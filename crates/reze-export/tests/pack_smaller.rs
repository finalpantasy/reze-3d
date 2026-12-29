use reze_export::pack_glb_ktx2_smaller;

fn glb(png: &[u8]) -> Vec<u8> {
    let mut json = format!(
        r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"byteLength":{n}}}],"bufferViews":[{{"buffer":0,"byteLength":{n}}}],"images":[{{"bufferView":0,"mimeType":"image/png"}}],"textures":[{{"source":0}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorTexture":{{"index":0}}}}}}]}}"#,
        n = png.len()
    )
    .into_bytes();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut bin = png.to_vec();
    bin.resize(bin.len().next_multiple_of(4), 0);
    let mut out = Vec::new();
    for word in [0x4654_6C67u32, 2, (28 + json.len() + bin.len()) as u32, json.len() as u32, 0x4E4F_534A] {
        out.extend(word.to_le_bytes());
    }
    out.extend(&json);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(0x004E_4942u32.to_le_bytes());
    out.extend(&bin);
    out
}

#[test]
fn the_default_packing_never_grows_a_file() {
    // a tiny flat picture: the PNG is far smaller than a KTX2 header with its smaller copies
    let flat = glb(&reze_ktx::encode_rgba_to_png(&vec![200u8; 4 * 4 * 4], 4, 4).unwrap());
    let (out, note) = pack_glb_ktx2_smaller(&flat).unwrap();
    assert_eq!((out, note.packed, note.kept), (flat, 0, 1));
    // noise does not squeeze as PNG, so it is packed, and says how close it stayed
    let noise: Vec<u8> = (0..256u32 * 256).flat_map(|i| { let v = (i.wrapping_mul(2_654_435_761) >> 24) as u8; [v, v, v, 255] }).collect();
    let rough = glb(&reze_ktx::encode_rgba_to_png(&noise, 256, 256).unwrap());
    let (out, note) = pack_glb_ktx2_smaller(&rough).unwrap();
    assert!(out.len() <= rough.len());
    assert!(note.packed == 0 || (note.worst_db > 20.0 && out.len() < rough.len()), "{note:?}");
}
