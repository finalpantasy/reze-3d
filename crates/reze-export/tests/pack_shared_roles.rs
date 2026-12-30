use reze_export::{
    export_glb_bytes, pack_glb_ktx2, pack_glb_ktx2_smaller,
};
use reze_ktx::{
    decode_ktx2_level_rgba, encode_png_to_ktx2, encode_rgba_to_png, parse_ktx2_header,
    EncodeOptions, MapRole,
};
use reze_types::{
    AlphaMode, ExportMeshEntry, ExportSceneView, GeneratedTextureMaps, MatId, MaterialDef, MeshData,
    MeshId, NodeDef, PartId, TextureFormat, TextureStats,
};
use serde_json::{json, Value};

fn build_glb(images: &[(&[u8], &str)], textures: Value, materials: Value, samplers: Option<Value>) -> Vec<u8> {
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
    let mut root = json!({
        "asset": {"version": "2.0"},
        "buffers": [{"byteLength": bin.len()}],
        "bufferViews": bvs,
        "images": imgs,
        "textures": textures,
        "materials": materials,
    });
    if let Some(s) = samplers {
        root["samplers"] = s;
    }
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

fn parse_glb_chunks(glb: &[u8]) -> (Value, &[u8]) {
    let jlen = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let root: Value = serde_json::from_slice(&glb[20..20 + jlen]).unwrap();
    let bin_start = 20 + jlen;
    let blen = u32::from_le_bytes(glb[bin_start..bin_start + 4].try_into().unwrap()) as usize;
    (root, &glb[bin_start + 8..bin_start + 8 + blen])
}

fn image_bytes_for_tex<'a>(root: &Value, bin: &'a [u8], tex_idx: usize) -> (usize, &'a [u8]) {
    let tex = &root["textures"][tex_idx];
    let src = tex["extensions"]["KHR_texture_basisu"]["source"]
        .as_u64()
        .or_else(|| tex["source"].as_u64())
        .unwrap() as usize;
    assert_eq!(
        tex["source"].as_u64(),
        Some(src as u64),
        "core texture.source must match KHR_texture_basisu.source"
    );
    let bv_idx = root["images"][src]["bufferView"].as_u64().unwrap() as usize;
    let bv = &root["bufferViews"][bv_idx];
    let off = bv["byteOffset"].as_u64().unwrap_or(0) as usize;
    let len = bv["byteLength"].as_u64().unwrap() as usize;
    (src, &bin[off..off + len])
}

fn rgb_mean(rgba: &[u8]) -> f64 {
    let mut sum = 0u64;
    let px = rgba.len() / 4;
    for p in rgba.chunks_exact(4) {
        sum += p[0] as u64 + p[1] as u64 + p[2] as u64;
    }
    sum as f64 / (px as f64 * 3.0)
}

fn checkerboard_256_png() -> Vec<u8> {
    let mut rgba = Vec::with_capacity(256 * 256 * 4);
    for y in 0..256u32 {
        for x in 0..256u32 {
            let v = if ((x + y) & 1) == 0 { 0u8 } else { 255u8 };
            rgba.extend_from_slice(&[v, v, v, 255]);
        }
    }
    encode_rgba_to_png(&rgba, 256, 256).unwrap()
}

fn deterministic_noise_256_png() -> Vec<u8> {
    // High-entropy 4-channel noise (~225 KB PNG) matching Dot 1610 default pack_smaller repro
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next_u8 = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state & 0xFF) as u8
    };
    let mut rgba = Vec::with_capacity(256 * 256 * 4);
    for _ in 0..(256 * 256) {
        rgba.extend_from_slice(&[next_u8(), next_u8(), next_u8(), 255]);
    }
    encode_rgba_to_png(&rgba, 256, 256).unwrap()
}

#[test]
fn explicit_pack_splits_shared_color_and_data_preserving_linear_mip1_mean() {
    let png = checkerboard_256_png();

    // Control: Data-only GLB
    let data_only_glb = build_glb(
        &[(&png, "image/png")],
        json!([{"source": 0}]),
        json!([{"pbrMetallicRoughness": {"metallicRoughnessTexture": {"index": 0}}, "occlusionTexture": {"index": 0}}]),
        None,
    );
    let data_only_packed = pack_glb_ktx2(&data_only_glb, TextureFormat::Ktx2Bc7, true).unwrap();
    let (r_ctrl, b_ctrl) = parse_glb_chunks(&data_only_packed);
    let (_, ctrl_ktx) = image_bytes_for_tex(&r_ctrl, b_ctrl, 0);
    let (_, _, ctrl_mip1) = decode_ktx2_level_rgba(ctrl_ktx, 1).unwrap();
    let ctrl_mean = rgb_mean(&ctrl_mip1);
    assert!((ctrl_mean - 128.0).abs() < 1.0, "Data-only control mip1 mean: {ctrl_mean}");

    // Dot 1600 Bug #1: single image[0] referenced by Color (texture 0) AND Data (texture 1)
    let shared_glb = build_glb(
        &[(&png, "image/png")],
        json!([{"source": 0}, {"source": 0}]),
        json!([{
            "pbrMetallicRoughness": {
                "baseColorTexture": {"index": 0},
                "metallicRoughnessTexture": {"index": 1}
            },
            "occlusionTexture": {"index": 1}
        }]),
        None,
    );

    for fmt in [TextureFormat::Ktx2Bc7, TextureFormat::Ktx2Rgba8] {
        let packed = pack_glb_ktx2(&shared_glb, fmt, true).unwrap();
        let (root, bin) = parse_glb_chunks(&packed);
        assert_eq!(
            root["images"].as_array().unwrap().len(),
            2,
            "shared Color+Data PNG must split into 2 role-specific KTX2 images"
        );

        let bc_ti = root["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["index"]
            .as_u64()
            .unwrap() as usize;
        let mr_ti = root["materials"][0]["pbrMetallicRoughness"]["metallicRoughnessTexture"]["index"]
            .as_u64()
            .unwrap() as usize;
        let ao_ti = root["materials"][0]["occlusionTexture"]["index"].as_u64().unwrap() as usize;
        assert_eq!(mr_ti, ao_ti, "metallicRoughness and occlusion can continue sharing the Data texture");

        let (color_img, color_ktx) = image_bytes_for_tex(&root, bin, bc_ti);
        let (data_img, data_ktx) = image_bytes_for_tex(&root, bin, mr_ti);
        assert_ne!(color_img, data_img, "Color and Data must point to distinct packed KTX2 images");

        let color_hdr = parse_ktx2_header(color_ktx).unwrap();
        let data_hdr = parse_ktx2_header(data_ktx).unwrap();
        assert_eq!(color_hdr.transfer_function, Some(2), "Color must keep sRGB transfer function (2)");
        assert_eq!(data_hdr.transfer_function, Some(1), "Data must use Linear transfer function (1)");

        let (mw, mh, color_mip1) = decode_ktx2_level_rgba(color_ktx, 1).unwrap();
        assert_eq!((mw, mh), (128, 128));
        let (_, _, data_mip1) = decode_ktx2_level_rgba(data_ktx, 1).unwrap();

        let color_mean = rgb_mean(&color_mip1);
        let data_mean = rgb_mean(&data_mip1);
        assert!(
            (color_mean - 187.5).abs() < 2.0,
            "sRGB Color mip1 mean of 0/255 checkerboard should be ~187.5..188.0, got {color_mean}"
        );
        assert!(
            (data_mean - 128.0).abs() < 1.0,
            "Linear Data mip1 mean must stay within <1.0 of 128.0 (not gamma-warped ~188), got {data_mean}"
        );

        // Idempotency: repacking the split KTX2 GLB must be byte-for-byte identical.
        let repacked = pack_glb_ktx2(&packed, fmt, true).unwrap();
        assert_eq!(repacked, packed, "repacking split KTX2 GLB must be idempotent for {fmt:?}");
    }
}

#[test]
fn default_pack_smaller_splits_shared_color_and_data_noise_preserving_linear_mip1_mean() {
    let png = deterministic_noise_256_png();
    assert!(png.len() > 200_000, "expected ~225 KB high-entropy PNG, got {}", png.len());

    let shared_glb = build_glb(
        &[(&png, "image/png")],
        json!([{"source": 0}, {"source": 0}]),
        json!([{
            "pbrMetallicRoughness": {
                "baseColorTexture": {"index": 0},
                "metallicRoughnessTexture": {"index": 1}
            },
            "occlusionTexture": {"index": 1}
        }]),
        None,
    );

    let (packed, note) = pack_glb_ktx2_smaller(&shared_glb).unwrap();
    assert!(packed.len() < shared_glb.len(), "256x256 noise GLB must shrink even with 2 split BC7 KTX2s");
    assert!(note.packed >= 2, "both Color and Data KTX2 images should be packed: {note:?}");

    let (root, bin) = parse_glb_chunks(&packed);
    let bc_ti = root["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["index"]
        .as_u64()
        .unwrap() as usize;
    let mr_ti = root["materials"][0]["pbrMetallicRoughness"]["metallicRoughnessTexture"]["index"]
        .as_u64()
        .unwrap() as usize;
    let (color_img, color_ktx) = image_bytes_for_tex(&root, bin, bc_ti);
    let (data_img, data_ktx) = image_bytes_for_tex(&root, bin, mr_ti);
    assert_ne!(color_img, data_img);

    assert_eq!(parse_ktx2_header(color_ktx).unwrap().transfer_function, Some(2));
    assert_eq!(parse_ktx2_header(data_ktx).unwrap().transfer_function, Some(1));

    let (_, _, data_mip1) = decode_ktx2_level_rgba(data_ktx, 1).unwrap();
    let data_mean = rgb_mean(&data_mip1);
    assert!(
        (data_mean - 128.0).abs() < 1.0,
        "default pack_smaller Data mip1 mean must stay ~127.5..128.0 (not ~149.7), got {data_mean}"
    );
}

#[test]
fn shared_single_texture_and_extension_slots_split_cleanly_preserving_samplers_and_transforms() {
    let png = checkerboard_256_png();
    // Even a SINGLE texture[0] shared across baseColor, normal, clearcoatRoughness, and a second material's occlusion!
    let glb = build_glb(
        &[(&png, "image/png")],
        json!([{"source": 0, "sampler": 0}]),
        json!([
            {
                "pbrMetallicRoughness": {
                    "baseColorTexture": {"index": 0, "texCoord": 0}
                },
                "normalTexture": {"index": 0, "scale": 0.5},
                "extensions": {
                    "KHR_materials_clearcoat": {
                        "clearcoatFactor": 1.0,
                        "clearcoatRoughnessTexture": {
                            "index": 0,
                            "texCoord": 1,
                            "extensions": {"KHR_texture_transform": {"scale": [2.0, 2.0]}}
                        }
                    },
                    "KHR_materials_transmission": {
                        "transmissionFactor": 0.5,
                        "transmissionTexture": {"index": 0}
                    }
                }
            },
            {
                "occlusionTexture": {"index": 0, "strength": 0.75}
            }
        ]),
        Some(json!([{"wrapS": 33071, "wrapT": 33648, "minFilter": 9987, "magFilter": 9729}])),
    );

    for fmt in [TextureFormat::Ktx2Bc7, TextureFormat::Ktx2Uastc] {
        let packed = pack_glb_ktx2(&glb, fmt, true).unwrap();
        let (root, bin) = parse_glb_chunks(&packed);
        // Color + Normal + Data => 3 distinct KTX2 images & 3 distinct textures, all preserving sampler 0!
        assert_eq!(root["images"].as_array().unwrap().len(), 3);
        assert_eq!(root["textures"].as_array().unwrap().len(), 3);
        for tex in root["textures"].as_array().unwrap() {
            assert_eq!(tex["sampler"], 0);
        }

        let m0 = &root["materials"][0];
        let m1 = &root["materials"][1];
        let bc_ti = m0["pbrMetallicRoughness"]["baseColorTexture"]["index"].as_u64().unwrap() as usize;
        let nm_ti = m0["normalTexture"]["index"].as_u64().unwrap() as usize;
        let cc_info = &m0["extensions"]["KHR_materials_clearcoat"]["clearcoatRoughnessTexture"];
        let cc_ti = cc_info["index"].as_u64().unwrap() as usize;
        let tr_ti = m0["extensions"]["KHR_materials_transmission"]["transmissionTexture"]["index"]
            .as_u64()
            .unwrap() as usize;
        let ao_ti = m1["occlusionTexture"]["index"].as_u64().unwrap() as usize;

        assert!(bc_ti != nm_ti && bc_ti != cc_ti && nm_ti != cc_ti);
        assert_eq!(cc_ti, tr_ti, "Data extension slots share the cloned Data texture");
        assert_eq!(cc_ti, ao_ti, "Cross-material Data slot shares the cloned Data texture");

        // All non-index fields on textureInfo must remain intact!
        assert_eq!(m0["normalTexture"]["scale"], 0.5);
        assert_eq!(cc_info["texCoord"], 1);
        assert_eq!(cc_info["extensions"]["KHR_texture_transform"]["scale"], json!([2.0, 2.0]));
        assert_eq!(m1["occlusionTexture"]["strength"], 0.75);

        let (_, bc_ktx) = image_bytes_for_tex(&root, bin, bc_ti);
        let (_, nm_ktx) = image_bytes_for_tex(&root, bin, nm_ti);
        let (_, cc_ktx) = image_bytes_for_tex(&root, bin, cc_ti);
        assert_eq!(parse_ktx2_header(bc_ktx).unwrap().transfer_function, Some(2));
        assert_eq!(parse_ktx2_header(nm_ktx).unwrap().transfer_function, Some(1));
        assert_eq!(parse_ktx2_header(cc_ktx).unwrap().transfer_function, Some(1));
    }
}

fn generated_material_glb(maps: &GeneratedTextureMaps, alpha_mode: AlphaMode) -> Vec<u8> {
    let mesh = MeshData {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        indices: vec![[0, 1, 2]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
        mat_slots: vec![0],
        closed: false,
        ..Default::default()
    };
    let mat = MaterialDef {
        id: "mat".into(),
        alpha_mode,
        texture_id: Some("tex".into()),
        ..Default::default()
    };
    let node = NodeDef {
        id: "node".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        mesh_id: Some("mesh".into()),
        material_override: None,
        skin_id: None,
    };
    let scene = ExportSceneView {
        attached: None,
        meshes: vec![ExportMeshEntry {
            id: "mesh",
            handle: MeshId(1),
            data: &mesh,
            material_id: Some("mat"),
        }],
        materials: vec![(MatId(1), &mat)],
        textures: vec![("tex", maps)],
        skeletons: vec![],
        clips: vec![],
        nodes: vec![&node],
    };
    export_glb_bytes(&scene, true).unwrap()
}

fn constant_maps() -> GeneratedTextureMaps {
    let png = |color: [u8; 4]| encode_rgba_to_png(&color.repeat(64 * 64), 64, 64).unwrap();
    GeneratedTextureMaps {
        size: 64,
        albedo_png: png([41, 120, 51, 255]),
        normal_png: png([128, 128, 255, 255]),
        orm_png: png([255, 153, 0, 255]),
        content_hash: "decal".into(),
        stats: TextureStats::default(),
    }
}

#[test]
fn constant_rgb_keeps_cutouts_and_translucency() {
    let mut maps = constant_maps();
    for (mode, name, alpha) in [
        (AlphaMode::Mask { cutoff: 0.5 }, "MASK", [255, 0]),
        (AlphaMode::Blend, "BLEND", [96, 96]),
    ] {
        let mut pixels = [41, 120, 51, alpha[0]].repeat(64 * 64);
        for p in pixels[64 * 32 * 4..].chunks_exact_mut(4) {
            p[3] = alpha[1];
        }
        maps.albedo_png = encode_rgba_to_png(&pixels, 64, 64).unwrap();
        let glb = generated_material_glb(&maps, mode);
        let (doc, bin) = parse_glb_chunks(&glb);
        let mat = &doc["materials"][0];
        assert_eq!(mat["alphaMode"], name);
        let tex = mat["pbrMetallicRoughness"]["baseColorTexture"]["index"].as_u64().expect("opacity map");
        assert_eq!(image_bytes_for_tex(&doc, bin, tex as usize).1, maps.albedo_png);
    }
}

#[test]
fn constant_normal_must_face_out_to_fold_into_factors() {
    let mut maps = constant_maps();
    let plain = generated_material_glb(&maps, AlphaMode::Opaque);
    assert!(parse_glb_chunks(&plain).0.get("images").is_none());
    for z in [0, 128] {
        maps.normal_png = encode_rgba_to_png(&[128, 128, z, 255].repeat(64 * 64), 64, 64).unwrap();
        let glb = generated_material_glb(&maps, AlphaMode::Opaque);
        let (doc, bin) = parse_glb_chunks(&glb);
        let tex = doc["materials"][0]["normalTexture"]["index"].as_u64().expect("normal map");
        assert_eq!(image_bytes_for_tex(&doc, bin, tex as usize).1, maps.normal_png);
        assert!(doc["meshes"][0]["primitives"][0]["attributes"]["TANGENT"].is_u64());
    }
}

#[test]
fn generated_png_export_separates_roles_while_sharing_raw_buffer_view_and_same_role_aliases_stay_single() {
    let png = checkerboard_256_png();
    let maps = GeneratedTextureMaps {
        size: 256,
        albedo_png: png.clone(),
        normal_png: png.clone(),
        orm_png: png.clone(),
        content_hash: "role_sep".into(),
        stats: TextureStats::default(),
    };
    let glb = generated_material_glb(&maps, AlphaMode::Opaque);
    let (j, _) = parse_glb_chunks(&glb);
    let m = &j["materials"][0];
    let src = |v: &Value| j["textures"][v["index"].as_u64().unwrap() as usize]["source"].as_u64().unwrap() as usize;
    let a = src(&m["pbrMetallicRoughness"]["baseColorTexture"]);
    let n = src(&m["normalTexture"]);
    let d = src(&m["pbrMetallicRoughness"]["metallicRoughnessTexture"]);
    assert!(a != n && a != d && n != d, "generated PNG export must give Color, Normal, Data distinct image records");
    assert_eq!(j["images"][a]["bufferView"], j["images"][n]["bufferView"], "identical raw PNG bytes still share one bufferView");
    assert_eq!(j["images"][a]["bufferView"], j["images"][d]["bufferView"]);
    assert_eq!(src(&m["occlusionTexture"]), d);

    // Pre-encoded sRGB KTX2 bound to BOTH Color and Data cannot be re-filtered without lossy decode => fail closed!
    let pre_ktx = encode_png_to_ktx2(&png, TextureFormat::Ktx2Bc7, EncodeOptions::for_role(MapRole::Color)).unwrap();
    let bad_pre_ktx_glb = build_glb(
        &[(&pre_ktx, "image/ktx2")],
        json!([{"source": 0, "extensions": {"KHR_texture_basisu": {"source": 0}}}]),
        json!([{
            "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}},
            "occlusionTexture": {"index": 0}
        }]),
        None,
    );
    assert!(pack_glb_ktx2(&bad_pre_ktx_glb, TextureFormat::Ktx2Bc7, true).is_err());
    assert!(pack_glb_ktx2_smaller(&bad_pre_ktx_glb).is_err());

    // Same-role aliases (Color+Emissive, MR+Occlusion, Normal+Occlusion) do not duplicate images.
    for mat_json in [
        json!([{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}, "emissiveTexture": {"index": 1}}]),
        json!([{"pbrMetallicRoughness": {"metallicRoughnessTexture": {"index": 0}}, "occlusionTexture": {"index": 1}}]),
        json!([{"normalTexture": {"index": 0}, "occlusionTexture": {"index": 1}}]),
    ] {
        let same_glb = build_glb(&[(&png, "image/png")], json!([{"source": 0}, {"source": 0}]), mat_json, None);
        let packed = pack_glb_ktx2(&same_glb, TextureFormat::Ktx2Bc7, true).unwrap();
        let (jr, _) = parse_glb_chunks(&packed);
        assert_eq!(jr["images"].as_array().unwrap().len(), 1);
    }
}
