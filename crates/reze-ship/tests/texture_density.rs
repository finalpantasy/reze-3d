use reze_ship::{glb::Doc, profile, scene, texture};
use serde_json::{json, Value};

/// One metre along each leg. UV0 covers the tile and UV1 covers a quarter of each axis.
fn panel() -> Doc {
    let mut d = Doc {
        json: json!({"asset":{"version":"2.0"},"nodes":[{"mesh":0}],"scenes":[{"nodes":[0]}],"scene":0}),
        bin: Vec::new(),
    };
    let p = d.add_floats(&[0., 0., 0., 1., 0., 0., 0., 1., 0.], "VEC3");
    let a = d.add_floats(&[0., 0., 1., 0., 0., 1.], "VEC2");
    let b = d.add_floats(&[0., 0., 0.25, 0., 0., 0.25], "VEC2");
    let png = reze_ktx::encode_rgba_to_png(&[127, 88, 40, 255].repeat(64 * 64), 64, 64).unwrap();
    for i in 0..2 {
        let view = d.add_view(&png);
        d.push("images", json!({"bufferView":view,"mimeType":"image/png"}));
        d.push("textures", json!({"source":i}));
    }
    d.push("meshes",json!({"primitives":[{"attributes":{"POSITION":p,"TEXCOORD_0":a,"TEXCOORD_1":b},"material":0}]}));
    d.push("materials",json!({"pbrMetallicRoughness":{"baseColorTexture":{"index":0}},"normalTexture":{"index":1}}));
    d
}

fn color(d: &mut Doc) -> &mut Value {
    &mut d.json["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]
}

fn sizes(d: &Doc) -> Result<Vec<(u32, u32)>, String> {
    let mut kind = profile::load("engine-a")?.kind.remove("prop").unwrap();
    kind.px_per_m = 8.;
    kind.texture_min = 1;
    kind.texture_max = 64;
    let scene = scene::read(d)?;
    let maps = texture::plan(d, &scene, &kind, 1.)?;
    Ok(maps
        .iter()
        .map(|img| (img.size.0, img.density.round() as u32))
        .collect())
}

#[test]
fn each_binding_uses_its_own_uv_scale() {
    let mut d = panel();
    assert_eq!(sizes(&d).unwrap(), [(8, 8), (8, 8)]);
    color(&mut d)["extensions"]["KHR_texture_transform"] =
        json!({"scale":[-0.0625,0.25],"rotation":0.47,"offset":[0.8,0.2]});
    d.json["materials"][0]["normalTexture"]["extensions"]["KHR_texture_transform"] =
        json!({"scale":[2,2]});
    assert_eq!(sizes(&d).unwrap(), [(64, 8), (4, 8)]);
}

#[test]
fn texcoord_override_beats_the_fallback_set() {
    let mut d = panel();
    color(&mut d)["texCoord"] = json!(1);
    d.json["materials"][0]["normalTexture"]["extensions"]["KHR_texture_transform"] =
        json!({"texCoord":1,"scale":[0.5,0.5]});
    assert_eq!(sizes(&d).unwrap(), [(32, 8), (64, 8)]);
    color(&mut d)["extensions"]["KHR_texture_transform"] = json!({"texCoord":0,"rotation":1.7});
    assert_eq!(sizes(&d).unwrap(), [(8, 8), (64, 8)]);
}

#[test]
fn quantized_uvs_do_not_apply_the_first_scale_to_every_binding() {
    let mut d = panel();
    let acc = d.add_accessor(&[0, 0, 128, 0, 0, 128], 5121, "VEC2", 3);
    d.json["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"] = json!(acc);
    color(&mut d)["extensions"]["KHR_texture_transform"] = json!({"scale":[1./128.,1./128.]});
    d.json["materials"][0]["normalTexture"]["extensions"]["KHR_texture_transform"] =
        json!({"scale":[1./512.,1./512.]});
    assert_eq!(sizes(&d).unwrap(), [(8, 8), (32, 8)]);
}

#[test]
fn a_shared_image_has_enough_pixels_for_its_tightest_binding() {
    let mut d = panel();
    d.json["materials"][0]["emissiveTexture"] = json!({"index":0,"texCoord":1});
    assert_eq!(sizes(&d).unwrap(), [(32, 8), (8, 8)]);
}

#[test]
fn a_missing_requested_uv_set_does_not_silently_use_uv_zero() {
    let mut d = panel();
    color(&mut d)["texCoord"] = json!(3);
    let err = sizes(&d).unwrap_err();
    assert!(err.contains("TEXCOORD_3"), "{err}");
}

#[test]
fn normalized_coordinates_are_decoded_before_the_binding_scale() {
    let mut d = panel();
    let acc = d.add_accessor(&[0, 0, 255, 0, 0, 255], 5121, "VEC2", 3);
    d.json["accessors"][acc]["normalized"] = json!(true);
    d.json["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"] = json!(acc);
    color(&mut d)["extensions"]["KHR_texture_transform"] = json!({"scale":[-0.5,0.5]});
    assert_eq!(sizes(&d).unwrap(), [(16, 8), (8, 8)]);
}

#[test]
fn the_largest_copy_sets_the_required_density_even_far_from_the_origin() {
    let mut d = panel();
    d.push("nodes", json!({"mesh":0,"scale":[-4,4,4],"translation":[1e9,1e9,1e9]}));
    d.json["scenes"][0]["nodes"] = json!([0,1]);
    assert_eq!(sizes(&d).unwrap(), [(32, 8), (32, 8)]);
}
