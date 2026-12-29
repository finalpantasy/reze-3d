//! KHR_texture_transform's texCoord overrides the outer textureInfo texCoord.
//! Test channel selection and Khronos rotation independently.
use reze_eyes::scene::from_bytes;
use serde_json::{Value, json};

fn fixture(outer: u32, transform: Option<Value>) -> Vec<u8> {
    let mut bin = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut push_floats = |kind: &str, n: usize, values: &[f32]| {
        let view = views.len();
        let offset = bin.len();
        for x in values {
            bin.extend(x.to_le_bytes());
        }
        views.push(json!({"buffer":0,"byteOffset":offset,"byteLength":bin.len()-offset}));
        let mut accessor =
            json!({"bufferView":view,"componentType":5126,"type":kind,"count":values.len()/n});
        if kind == "VEC3" {
            accessor["min"] = json!([0, 0, 0]);
            accessor["max"] = json!([1, 1, 0]);
        }
        let i = accessors.len();
        accessors.push(accessor);
        i
    };
    let pos = push_floats("VEC3", 3, &[0., 0., 0., 1., 0., 0., 0., 1., 0.]);
    let uv0 = push_floats("VEC2", 2, &[0.25, 0.125, 0.75, 0.125, 0.25, 0.625]);
    let uv1 = push_floats("VEC2", 2, &[0.125, 0.25, 0.375, 0.25, 0.125, 0.75]);
    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png, 2, 2);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .unwrap()
            .write_image_data(&[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
            ])
            .unwrap();
    }
    let image_view = views.len();
    views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":png.len()}));
    bin.extend(png);
    bin.resize(bin.len().next_multiple_of(4), 0);
    let mut tex = json!({"index":0,"texCoord":outer});
    let mut ext = Vec::<String>::new();
    if let Some(t) = transform {
        tex["extensions"] = json!({"KHR_texture_transform":t});
        ext.push("KHR_texture_transform".into());
    }
    let doc = json!({
      "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],
      "meshes":[{"primitives":[{"attributes":{"POSITION":pos,"TEXCOORD_0":uv0,"TEXCOORD_1":uv1},"material":0}]}],
      "materials":[{"pbrMetallicRoughness":{"baseColorTexture":tex}}],
      "textures":[{"source":0}],"images":[{"bufferView":image_view,"mimeType":"image/png"}],
      "buffers":[{"byteLength":bin.len()}],"bufferViews":views,"accessors":accessors,
      "extensionsUsed":ext,"extensionsRequired":ext
    });
    let mut json = doc.to_string().into_bytes();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut out = b"glTF\x02\0\0\0".to_vec();
    out.extend(((28 + json.len() + bin.len()) as u32).to_le_bytes());
    out.extend((json.len() as u32).to_le_bytes());
    out.extend(b"JSON");
    out.extend(json);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(bin);
    out
}
fn uv(outer: u32, transform: Option<Value>) -> Vec<[f32; 2]> {
    let model = from_bytes(&fixture(outer, transform)).expect("valid GLB");
    assert_eq!(model.uv.len(), 3);
    model.uv.iter().map(|x| x.to_array()).collect()
}
fn close(actual: &[[f32; 2]], expected: &[[f32; 2]]) {
    for (actual, expected) in actual.iter().zip(expected) {
        assert!(
            (actual[0] - expected[0]).abs() < 1e-6 && (actual[1] - expected[1]).abs() < 1e-6,
            "actual {actual:?}, expected {expected:?}"
        );
    }
}
#[test]
fn extension_overrides_zero_with_one() {
    close(
        &uv(
            0,
            Some(json!({"texCoord":1,"scale":[2,3],"offset":[0.2,0.4]})),
        ),
        &[[0.45, 1.15], [0.95, 1.15], [0.45, 2.65]],
    );
}
#[test]
fn extension_overrides_one_with_zero() {
    close(
        &uv(1, Some(json!({"texCoord":0}))),
        &[[0.25, 0.125], [0.75, 0.125], [0.25, 0.625]],
    );
}
#[test]
fn no_override_preserves_outer_coordinate_set() {
    let ordinary_one = [[0.125, 0.25], [0.375, 0.25], [0.125, 0.75]];
    close(&uv(1, None), &ordinary_one);
    close(
        &uv(1, Some(json!({"scale":[2,3],"offset":[0.2,0.4]}))),
        &[[0.45, 1.15], [0.95, 1.15], [0.45, 2.65]],
    );
    close(&uv(0, None), &[[0.25, 0.125], [0.75, 0.125], [0.25, 0.625]]);
}

#[test]
fn positive_rotation_is_khr_scale_then_rotate_then_offset() {
    // Khronos KHR_texture_transform: at +pi/2, (sx*u,sy*v)
    // becomes (-sy*v,sx*u) before offset. Independent numeric reference.
    close(
        &uv(
            0,
            Some(
                json!({"texCoord":1,"rotation":std::f64::consts::FRAC_PI_2,"scale":[2,3],"offset":[0.2,0.4]}),
            ),
        ),
        &[[-0.55, 0.65], [-0.55, 1.15], [-2.05, 0.65]],
    );
}
#[test]
fn negative_rotation_and_mirrored_scale() {
    // At -pi/2, (sx*u,sy*v) becomes (sy*v,-sx*u).
    close(
        &uv(
            0,
            Some(
                json!({"rotation":-std::f64::consts::FRAC_PI_2,"scale":[-2,3],"offset":[0.2,0.4]}),
            ),
        ),
        &[[0.575, 0.9], [0.575, 1.9], [2.075, 0.9]],
    );
}
